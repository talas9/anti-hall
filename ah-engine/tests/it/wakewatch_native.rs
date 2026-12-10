//! `ah-engine devswarm wake-watch` never starts a Node process, not even to hand over to a newer installed build: the handoff
//! replaces the engine process with the engine running the newer build's plugin root. Scratch HOME, a PATH that holds no `node`,
//! and plugin roots that only link the real engine defaults, so the user's home and the live engine are never touched.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml

use crate::common::testtmp;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const ID: &str = "w1";

struct Scratch {
    root: PathBuf,
    home: PathBuf,
    cwd: PathBuf,
    own_root: PathBuf,
    nopath: PathBuf,
}

fn real_plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

fn build(root: &Path, version: &str) {
    std::fs::create_dir_all(root.join(".claude-plugin")).unwrap();
    std::fs::write(root.join(".claude-plugin/plugin.json"), format!("{{\"name\":\"anti-hall\",\"version\":\"{version}\"}}")).unwrap();
    std::os::unix::fs::symlink(real_plugin().join("engine"), root.join("engine")).unwrap();
}

/// What a scratch install looks like to the harness.
struct Setup<'a> {
    /// Version of the running build (the marketplace clone of the `live` marketplace).
    own: &'a str,
    /// A newer version in the cache of the same install (`anti-hall@live`).
    live_newer: Option<&'a str>,
    /// A newer version in the cache of the disabled Node-era install `anti-hall@anti-hall` (same plugin name, other marketplace).
    other_newer: Option<&'a str>,
    /// `enabledPlugins` of the user's settings; `None` writes no settings file.
    enabled: Option<&'a str>,
}

/// A scratch HOME: the running build is the source of the directory marketplace `live`, registered like the harness does
/// (`known_marketplaces.json`, `installed_plugins.json`, `settings.json`). The newer builds carry no Node watcher script
/// unless the test adds one.
fn scratch(tag: &str, c: &Setup) -> Scratch {
    let root = testtmp::path(format!("ah-wwnative-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&root).ok();
    let home = root.join("home");
    let cwd = root.join("work");
    let nopath = root.join("emptybin");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&nopath).unwrap();
    let plugins = home.join(".claude/plugins");
    let mk = home.join("mk-live");
    let own_root = mk.join("plugins/anti-hall");
    build(&own_root, c.own);
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(plugins.join("known_marketplaces.json"), format!("{{\"live\":{{\"installLocation\":\"{}\"}}}}", mk.display())).unwrap();
    std::fs::write(plugins.join("installed_plugins.json"), format!("{{\"version\":2,\"plugins\":{{\"anti-hall@live\":[{{\"version\":\"{}\"}}]}}}}", c.own))
        .unwrap();
    if let Some(v) = c.live_newer {
        build(&plugins.join("cache/live/anti-hall").join(v), v);
    }
    if let Some(v) = c.other_newer {
        build(&plugins.join("cache/anti-hall/anti-hall").join(v), v);
    }
    if let Some(e) = c.enabled {
        std::fs::write(home.join(".claude/settings.json"), format!("{{\"enabledPlugins\":{e}}}")).unwrap();
    }
    let inbox = home.join(".anti-hall/devswarm/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{ID}.ndjson")), "").unwrap();
    Scratch { root, home, cwd, own_root, nopath }
}

const LIVE_ON: &str = "{\"anti-hall@live\":true,\"anti-hall@anti-hall\":false}";

fn spawn(s: &Scratch, auto: bool) -> Child {
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(["devswarm", "wake-watch"]);
    if auto {
        c.arg("--auto");
    }
    c.env_clear()
        .env("PATH", &s.nopath)
        .env("HOME", &s.home)
        .env("AH_ENGINE_PLUGIN_ROOT", &s.own_root)
        .env("ANTIHALL_DEVSWARM_WAKE_WATCH_POLL_MS", "250")
        .current_dir(&s.cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    c.env("DEVSWARM_SOURCE_BRANCH", "main").env("DEVSWARM_BUILDER_ID", ID);
    c.spawn().unwrap()
}

/// A watcher started through `args` (the merged verb or the old alias) with extra environment, stderr piped when asked for.
fn spawn_with(s: &Scratch, args: &[&str], envs: &[(&str, &str)], stderr: bool) -> Child {
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(args)
        .env_clear()
        .env("PATH", &s.nopath)
        .env("HOME", &s.home)
        .env("AH_ENGINE_PLUGIN_ROOT", &s.own_root)
        .env("ANTIHALL_DEVSWARM_WAKE_WATCH_POLL_MS", "250")
        .env("DEVSWARM_SOURCE_BRANCH", "main")
        .env("DEVSWARM_BUILDER_ID", ID)
        .env("ANTIHALL_SESSION_ID", "sessM")
        .env("ANTIHALL_AGENT_WAKE_COALESCE_SECONDS", "0")
        .current_dir(&s.cwd)
        .stdout(Stdio::piped())
        .stderr(if stderr { Stdio::piped() } else { Stdio::null() });
    for (k, v) in envs {
        c.env(k, v);
    }
    c.spawn().unwrap()
}

fn feed(s: &Scratch) -> PathBuf {
    s.home.join(".anti-hall/agent-tracker/wake/sessM.ndjson")
}

fn armed_stamp(s: &Scratch) -> PathBuf {
    s.home.join(".anti-hall/agent-tracker/wake/sessM.armed")
}

fn wait_file(p: &Path, secs: u64) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if p.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn append_row(s: &Scratch) {
    use std::io::Write;
    std::fs::create_dir_all(feed(s).parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(feed(s)).unwrap();
    writeln!(f, "{{\"id\":\"r1\",\"ts\":1,\"signal\":\"hung\",\"agent\":\"a1\",\"text\":\"agent a1 is stuck\"}}").unwrap();
}

fn reap(c: &mut Child) {
    c.kill().unwrap();
    c.wait().unwrap();
}

/// One `agents wake-watch --auto` process streams BOTH sources of a DevSwarm session: the agent tracker's wake rows and the mesh mail,
/// from one process with no child of any kind.
#[test]
fn the_merged_watcher_streams_agent_rows_and_mesh_mail_from_one_process() {
    let s = scratch("merged", &Setup { own: "9.9.9", live_newer: None, other_newer: None, enabled: Some(LIVE_ON) });
    let mut c = spawn_with(&s, &["agents", "wake-watch", "--auto"], &[], false);
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    assert!(wait_file(&armed_stamp(&s), 20), "the agent half armed too");
    append_row(&s);
    assert!(wait_for(&rx, "agent a1 is stuck", 20, &mut seen), "no agent row: {seen:?}");
    std::fs::write(s.home.join(format!(".anti-hall/devswarm/inbox/{ID}.ndjson")), "{\"m\":1}\n").unwrap();
    assert!(wait_for(&rx, "new mesh mail for child w1", 20, &mut seen), "no mesh line: {seen:?}");
    assert_eq!(children_of(c.id()), "", "one process, no child");
    reap(&mut c);
    std::fs::remove_dir_all(&s.root).ok();
}

/// devswarm.wakeWatch off: the merged watcher prints no mesh line at all, and the agent rows still come.
#[test]
fn with_devswarm_wake_watch_off_the_merged_watcher_emits_no_mesh_rows_and_keeps_the_agent_rows() {
    let s = scratch("merged-dsoff", &Setup { own: "9.9.9", live_newer: None, other_newer: None, enabled: Some(LIVE_ON) });
    let mut c = spawn_with(&s, &["agents", "wake-watch", "--auto"], &[("CLAUDE_PLUGIN_OPTION_DEVSWARM_WAKE_WATCH", "false")], false);
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_file(&armed_stamp(&s), 20), "the agent half armed");
    append_row(&s);
    assert!(wait_for(&rx, "agent a1 is stuck", 20, &mut seen), "no agent row: {seen:?}");
    std::fs::write(s.home.join(format!(".anti-hall/devswarm/inbox/{ID}.ndjson")), "{\"m\":1}\n").unwrap();
    assert!(!wait_for(&rx, "mesh", 2, &mut seen), "devswarm off prints no mesh row: {seen:?}");
    assert!(!seen.iter().any(|l| l.contains("armed: watching")), "{seen:?}");
    reap(&mut c);
    std::fs::remove_dir_all(&s.root).ok();
}

/// agents.wakeWatch off: no agent half (no stamp, no agent row), the mesh half still wakes.
#[test]
fn with_the_agent_switch_off_the_merged_watcher_still_wakes_on_mesh_mail() {
    let s = scratch("merged-agoff", &Setup { own: "9.9.9", live_newer: None, other_newer: None, enabled: Some(LIVE_ON) });
    let mut c = spawn_with(&s, &["agents", "wake-watch", "--auto"], &[("ANTIHALL_AGENT_WAKE_WATCH", "false")], false);
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    append_row(&s);
    std::fs::write(s.home.join(format!(".anti-hall/devswarm/inbox/{ID}.ndjson")), "{\"m\":1}\n").unwrap();
    assert!(wait_for(&rx, "new mesh mail for child w1", 20, &mut seen), "{seen:?}");
    assert!(!seen.iter().any(|l| l.contains("agent a1 is stuck")) && !armed_stamp(&s).exists(), "{seen:?}");
    reap(&mut c);
    std::fs::remove_dir_all(&s.root).ok();
}

/// The old verb is an alias of the merged watcher: it works, says on STDERR that it is deprecated (a stdout line would be delivered to
/// the session as an event), and also carries the agent rows now.
#[test]
fn the_old_devswarm_verb_is_a_deprecated_alias_of_the_merged_watcher() {
    use std::io::Read;
    let s = scratch("merged-alias", &Setup { own: "9.9.9", live_newer: None, other_newer: None, enabled: Some(LIVE_ON) });
    let mut c = spawn_with(&s, &["devswarm", "wake-watch", "--auto"], &[], true);
    let mut err = c.stderr.take().unwrap();
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    assert!(wait_file(&armed_stamp(&s), 20), "the alias runs the agent half too");
    append_row(&s);
    assert!(wait_for(&rx, "agent a1 is stuck", 20, &mut seen), "{seen:?}");
    assert!(!seen.iter().any(|l| l.contains("deprecated")), "the note never goes to stdout: {seen:?}");
    reap(&mut c);
    let mut text = String::new();
    err.read_to_string(&mut text).unwrap();
    assert!(text.contains("`devswarm wake-watch` is deprecated") && text.contains("agents wake-watch"), "{text}");
    std::fs::remove_dir_all(&s.root).ok();
}

/// The stdout lines of a child, delivered as they print.
fn lines(child: &mut Child) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                return;
            }
        }
    });
    rx
}

fn wait_for(rx: &mpsc::Receiver<String>, needle: &str, secs: u64, seen: &mut Vec<String>) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(l) => {
                let hit = l.contains(needle);
                seen.push(l);
                if hit {
                    return true;
                }
            }
            Err(_) => break,
        }
    }
    false
}

fn children_of(pid: u32) -> String {
    let o = Command::new("/usr/bin/pgrep").args(["-P", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn a_newer_build_of_the_same_enabled_install_is_taken_over_in_place_with_no_node_and_mail_still_wakes() {
    let s = scratch("handoff", &Setup { own: "0.0.1", live_newer: Some("9.9.9"), other_newer: None, enabled: Some(LIVE_ON) });
    // the Node watcher of the newer build is present, as in a real install: it must be ignored
    let js = s.home.join(".claude/plugins/cache/live/anti-hall/9.9.9/companion/lib/devswarm-wake-watch.js");
    std::fs::create_dir_all(js.parent().unwrap()).unwrap();
    std::fs::write(&js, "// stub\n").unwrap();
    let mut c = spawn(&s, true);
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "handed off to 9.9.9", 20, &mut seen), "no handoff line: {seen:?}");
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "the successor did not arm: {seen:?}");
    // the same process, no child of any kind (a Node child was the defect)
    assert_eq!(children_of(c.id()), "", "the watcher must have no child process");
    // new direct mail wakes the session with a PATH that holds no node
    std::fs::write(s.home.join(format!(".anti-hall/devswarm/inbox/{ID}.ndjson")), "{\"m\":1}\n").unwrap();
    assert!(wait_for(&rx, "new mesh mail for child w1", 20, &mut seen), "no wake line: {seen:?}");
    c.kill().unwrap();
    c.wait().unwrap();
    std::fs::remove_dir_all(&s.root).ok();
}

/// Arms, never hands over, has no child; returns the lines seen.
fn arms_without_handoff(tag: &str, c: &Setup) {
    let s = scratch(tag, c);
    // even with a Node watcher in every cache directory, nothing may be run
    for d in ["live", "anti-hall"] {
        for e in std::fs::read_dir(s.home.join(".claude/plugins/cache").join(d).join("anti-hall")).into_iter().flatten().flatten() {
            let js = e.path().join("companion/lib/devswarm-wake-watch.js");
            std::fs::create_dir_all(js.parent().unwrap()).unwrap();
            std::fs::write(&js, "// stub\n").unwrap();
        }
    }
    let mut child = spawn(&s, true);
    let rx = lines(&mut child);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    assert!(!wait_for(&rx, "STALE", 1, &mut seen), "{seen:?}");
    assert!(!seen.iter().any(|l| l.contains("handed off")), "{seen:?}");
    assert_eq!(children_of(child.id()), "");
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_dir_all(&s.root).ok();
}

#[test]
fn a_newer_build_in_another_marketplaces_disabled_install_is_never_a_handoff_target() {
    arms_without_handoff("othermkt", &Setup { own: "0.0.1", live_newer: None, other_newer: Some("9.9.9"), enabled: Some(LIVE_ON) });
}

#[test]
fn an_install_that_is_not_enabled_runs_on_even_with_a_newer_version_of_itself() {
    arms_without_handoff("disabled", &Setup { own: "0.0.1", live_newer: Some("9.9.9"), other_newer: None, enabled: Some("{\"anti-hall@live\":false}") });
}

#[test]
fn no_readable_settings_means_no_handoff() {
    arms_without_handoff("nosettings", &Setup { own: "0.0.1", live_newer: Some("9.9.9"), other_newer: None, enabled: None });
}

#[test]
fn without_a_newer_build_it_arms_wakes_and_has_no_child() {
    let s = scratch("plain", &Setup { own: "9.9.9", live_newer: None, other_newer: None, enabled: Some(LIVE_ON) });
    let mut c = spawn(&s, true);
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    assert!(!seen.iter().any(|l| l.contains("handed off")), "{seen:?}");
    assert_eq!(children_of(c.id()), "");
    // no mail: nothing but the arm line
    assert!(!wait_for(&rx, "new mesh mail", 1, &mut seen), "{seen:?}");
    std::fs::write(s.home.join(format!(".anti-hall/devswarm/inbox/{ID}.ndjson")), "{\"m\":1}\n{\"m\":2}\n").unwrap();
    assert!(wait_for(&rx, "(+2)", 20, &mut seen), "{seen:?}");
    c.kill().unwrap();
    c.wait().unwrap();
    std::fs::remove_dir_all(&s.root).ok();
}

#[test]
fn a_missing_build_manifest_is_no_handoff_target() {
    let s = scratch("nomanifest", &Setup { own: "0.0.1", live_newer: Some("9.9.9"), other_newer: None, enabled: Some(LIVE_ON) });
    std::fs::remove_file(s.home.join(".claude/plugins/cache/live/anti-hall/9.9.9/.claude-plugin/plugin.json")).unwrap();
    let mut c = spawn(&s, true);
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    assert!(!seen.iter().any(|l| l.contains("handed off")), "{seen:?}");
    assert_eq!(children_of(c.id()), "");
    c.kill().unwrap();
    c.wait().unwrap();
    std::fs::remove_dir_all(&s.root).ok();
}

/// #968: a watcher restart caused by a binary replace (a redeploy) re-arms SILENTLY: neither the restart notice nor the successor's
/// arm line reaches the Monitor stream (each line wakes an idle session with nothing to act on); both go to the engine log, and real
/// mail still wakes the restarted watcher.
#[test]
fn a_binary_replace_restart_re_arms_silently_and_mail_still_wakes() {
    let s = scratch("rebin", &Setup { own: "9.9.9", live_newer: None, other_newer: None, enabled: Some(LIVE_ON) });
    let bin_dir = s.root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("ah-engine");
    std::fs::copy(env!("CARGO_BIN_EXE_ah-engine"), &bin).unwrap();
    let mut c = crate::common::engine_command(&bin);
    c.args(["agents", "wake-watch", "--auto"])
        .env_clear()
        .env("PATH", &s.nopath)
        .env("HOME", &s.home)
        .env("AH_ENGINE_PLUGIN_ROOT", &s.own_root)
        .env("ANTIHALL_DEVSWARM_WAKE_WATCH_POLL_MS", "250")
        .env("DEVSWARM_SOURCE_BRANCH", "main")
        .env("DEVSWARM_BUILDER_ID", ID)
        .env("ANTIHALL_SESSION_ID", "sessM")
        .current_dir(&s.cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut c = c.spawn().unwrap();
    let rx = lines(&mut c);
    let mut seen = Vec::new();
    assert!(wait_for(&rx, "armed: watching child w1", 20, &mut seen), "{seen:?}");
    // a deploy: a new file (new inode) renamed over the one the watcher started from
    let next = bin_dir.join("next");
    std::fs::copy(env!("CARGO_BIN_EXE_ah-engine"), &next).unwrap();
    std::fs::rename(&next, &bin).unwrap();
    let log = s.home.join(".anti-hall/ah-engine/ah-engine.log");
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end && !std::fs::read_to_string(&log).unwrap_or_default().contains("rebin_rearmed") {
        std::thread::sleep(Duration::from_millis(100));
    }
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(logged.contains("\trebin\t") && logged.contains("rebin_rearmed"), "the restart and the re-arm went to the engine log: {logged}");
    std::fs::write(s.home.join(format!(".anti-hall/devswarm/inbox/{ID}.ndjson")), "{\"m\":1}\n").unwrap();
    assert!(wait_for(&rx, "new mesh mail for child w1", 20, &mut seen), "the restarted watcher still wakes on mail: {seen:?}");
    let noisy: Vec<&String> = seen.iter().filter(|l| l.contains("binary replaced") || l.contains("armed: watching")).collect();
    assert_eq!(noisy.len(), 1, "only the first arm line reached the stream: {seen:?}");
    reap(&mut c);
    std::fs::remove_dir_all(&s.root).ok();
}
