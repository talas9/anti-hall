//! The layered defaults failover, end to end through the real binary: a broken edited file falls back to the last-known-good
//! copy the engine kept on an earlier load (also on a cold start, with no snapshot cache), then to the plugin's pristine copy,
//! and only when all three are broken does the hook client answer "unavailable" (exit 75, the wrapper runs Node). Every
//! run uses its own HOME and state directory.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

fn plugin_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_tree(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// Every file below `dir`, by its path relative to `dir` (a subdirectory such as `harness/` holds twinned files too).
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push((p.strip_prefix(base).unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Pristine remains the released fallback. Editable metadata and optional warm-up settings
/// may advance independently; pin the historical bytes for those files.
#[test]
fn the_pristine_copy_preserves_the_released_defaults() {
    let (edited, pristine) = (plugin_src().join("engine/defaults"), plugin_src().join("engine/defaults.pristine"));
    let a = files(&edited);
    let manifest = ah_engine::defaults::Manifest::path(&plugin_src());
    let b: Vec<_> = files(&pristine).into_iter().filter(|(name, _)| pristine.join(name) != manifest).collect();
    let names = |v: &[(String, Vec<u8>)]| v.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    assert_eq!(
        names(&a),
        names(&b),
        "the two defaults trees must have the same relative paths, excluding the SHA manifest"
    );
    let mut pinned_here: Vec<String> = Vec::new();
    for ((n, x), (_, y)) in a.iter().zip(&b) {
        let released_sha256 = match n.as_str() {
            "flags.toml" => Some("9abf4808365204cfb9987d5650ad61af92d1c8391627bace7fc9f846261029c4"),
            "roles.toml" => Some("33c0f96414e5e87ffe0a63194fba41f6ffbf8aab301117b69061ab7ed88ddb33"),
            "script.toml" => Some("4ec63b3872d11b1e0aee30821aa272750d9b7a8bfac452f8bf749ba426e3eb85"),
            "telemetry.toml" => Some("c0655b1891cf01804378dafdb39505c819934dd7c6eaa8330abe557c6388b952"),
            _ => None,
        };
        if let Some(expected) = released_sha256 {
            pinned_here.push(n.clone());
            let digest = ring::digest::digest(&ring::digest::SHA256, y);
            let actual: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(actual, expected, "{n}: immutable pristine fallback changed");
        } else {
            assert_eq!(x, y, "{n}: unexpected divergence from the released fallback");
        }
    }
    // doctor.pristine_pinned (the unknown-setting check's skip list) must name exactly the SHA-pinned files above.
    let doctor: toml::Value = toml::from_str(&std::fs::read_to_string(plugin_src().join("engine/defaults/doctor.toml")).unwrap()).unwrap();
    let mut listed: Vec<String> = doctor["doctor"]["pristine_pinned"]["value"]
        .as_array()
        .expect("doctor.pristine_pinned.value is a list")
        .iter()
        .map(|v| v.as_str().expect("a file name").to_string())
        .collect();
    listed.sort();
    pinned_here.sort();
    assert_eq!(listed, pinned_here, "doctor.pristine_pinned must list exactly the SHA-pinned pristine files");
}

/// Generate manifest text from the supplied file bytes, with no filesystem writes or external tools.
fn manifest_text(shipped: &[(String, Vec<u8>)], pristine: &[(String, Vec<u8>)]) -> String {
    let doctor_bytes = &shipped.iter().find(|(name, _)| name == "doctor.toml").unwrap().1;
    let doctor: toml::Value = toml::from_str(std::str::from_utf8(doctor_bytes).unwrap()).unwrap();
    let mut pinned: Vec<&str> = doctor["doctor"]["pristine_pinned"]["value"].as_array().unwrap().iter().map(|name| name.as_str().unwrap()).collect();
    pinned.push(ah_engine::bootstrap::INDEX_FILE);
    pinned.sort_unstable();
    pinned.dedup();
    let mut text = String::new();
    for (name, bytes) in shipped {
        text.push_str(&format!("{}  {name}\n", ah_engine::hex::sha256_hex(bytes)));
    }
    for name in pinned {
        let bytes = &pristine.iter().find(|(path, _)| path == name).unwrap().1;
        text.push_str(&format!("{}  pristine/{name}\n", ah_engine::hex::sha256_hex(bytes)));
    }
    text
}

/// The committed manifest is deterministic and covers every shipped defaults file and pinned fallback.
#[test]
fn the_shipped_defaults_sha_manifest_is_current() {
    let root = plugin_src();
    let shipped = files(&root.join(ah_engine::bootstrap::DEFAULTS_DIR));
    let pristine = files(&root.join(ah_engine::bootstrap::PRISTINE_DIR));
    let expected = manifest_text(&shipped, &pristine);
    assert_eq!(std::fs::read_to_string(ah_engine::defaults::Manifest::path(&root)).unwrap(), expected, "regenerate the shipped defaults manifest");
    let manifest = ah_engine::defaults::Manifest::load(&root).expect("a valid SHA manifest");
    assert_eq!(manifest.shipped_files().collect::<Vec<_>>(), shipped.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>());
    for (name, bytes) in shipped {
        assert!(manifest.matches(&name, &bytes), "{name}: shipped SHA mismatch");
    }
}

/// From the engine workspace, pass the following arguments to the repository's Cargo runner:
/// `test --release --test it defaults_failover::regenerate_shipped_defaults_sha_manifest -- --ignored --exact`.
#[test]
#[ignore = "explicitly rewrites the shipped SHA manifest"]
fn regenerate_shipped_defaults_sha_manifest() {
    let root = plugin_src();
    let shipped = files(&root.join(ah_engine::bootstrap::DEFAULTS_DIR));
    let pristine = files(&root.join(ah_engine::bootstrap::PRISTINE_DIR));
    std::fs::write(ah_engine::defaults::Manifest::path(&root), manifest_text(&shipped, &pristine)).unwrap();
}

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let dir = crate::common::testtmp::path(format!("ah-failover-{tag}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        // the plugin's defaults, pristine copy and fallback lists (no Node hooks: the event used is a thin trigger)
        copy_tree(&plugin_src().join("engine"), &dir.join("plugin/engine"));
        copy_tree(&plugin_src().join("hooks"), &dir.join("plugin/hooks"));
        Env { dir }
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    fn plugin(&self) -> PathBuf {
        self.dir.join("plugin")
    }

    /// A thin-trigger hook call (`Notification`): exit 0 when defaults load, 75 when none can.
    fn hook(&self) -> (i32, String) {
        let mut c = Command::new(BIN);
        c.args(["hook", "--event", "Notification", "--host", "claude"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_PLUGIN_ROOT", self.plugin())
            .env("AH_ENGINE_NOSPAWN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(b"{}").unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stderr).into_owned())
    }

    fn corrupt(&self, path: &Path) {
        let text = std::fs::read_to_string(path).unwrap();
        std::fs::write(path, text.replacen("\n[", "\n[[[", 1)).unwrap();
    }

    fn events(&self) -> String {
        std::fs::read_dir(self.state())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
            .collect()
    }
}

#[test]
fn a_cold_start_with_a_broken_file_uses_the_last_known_good_copy_and_all_three_broken_defer_to_node() {
    let e = Env::new("cold");
    // a first call loads the plugin's files and keeps them as last-known-good
    let (code, err) = e.hook();
    assert_eq!(code, 0, "{err}");
    let lkg = e.state().join("defaults.lkg");
    let copies: Vec<PathBuf> = std::fs::read_dir(&lkg).unwrap().flatten().map(|d| d.path()).collect();
    assert_eq!(copies.len(), 1, "one last-known-good copy");
    assert!(copies[0].join("engine.toml").is_file() && copies[0].join("STAMP").is_file());
    // cold start: no snapshot cache, a broken edited file, the pristine copy broken too: the last-known-good copy answers
    std::fs::remove_file(e.state().join("defaults.cache")).unwrap();
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    e.corrupt(&e.plugin().join("engine/defaults.pristine/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 0, "the last-known-good copy answers a cold start: {err}");
    let log = e.events();
    assert!(log.contains("defaults_fallback\tparse") && log.contains("using the lkg copy"), "the fallback is logged with its reason: {log}");
    // all three broken: no defaults, the hook client defers to Node (exit 75)
    std::fs::remove_file(e.state().join("defaults.cache")).unwrap();
    for c in &copies {
        e.corrupt(&c.join("engine.toml"));
    }
    let (code, err) = e.hook();
    assert_eq!(code, 75, "no layer validates: the wrapper runs Node: {err}");
    assert!(err.contains("defaults unavailable") && err.contains("parse"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// `ah-engine config heal` writes the settings an edited file lacks, even in a version-controlled checkout where the
/// automatic heal only warns; the hook client's automatic heal leaves the checkout's files alone and logs the command.
#[test]
fn config_heal_writes_missing_settings_into_a_checkout_the_automatic_heal_leaves_alone() {
    let e = Env::new("heal");
    std::fs::create_dir_all(e.plugin().join(".git")).unwrap();
    let p = e.plugin().join("engine/defaults/flags.toml");
    let text = std::fs::read_to_string(&p).unwrap();
    let head = "[flag.active]\n";
    let at = text.find(head).unwrap();
    let end = at + head.len() + text[at + head.len()..].find("\n[").unwrap() + 1;
    let cut = format!("{}{}", &text[..at], &text[end..]);
    std::fs::write(&p, &cut).unwrap();
    let (code, err) = e.hook();
    assert_eq!(code, 0, "the pristine copy answers the missing setting: {err}");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), cut, "an automatic heal never writes into a checkout");
    assert!(e.events().contains("ah-engine config heal"), "the warning names the command: {}", e.events());
    let o = Command::new(BIN)
        .args(["config", "heal"])
        .env("HOME", e.dir.join("home"))
        .env("AH_ENGINE_DIR", e.state())
        .env("AH_ENGINE_PLUGIN_ROOT", e.plugin())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let healed = std::fs::read_to_string(&p).unwrap();
    assert!(healed.starts_with(&cut) && healed.contains("\n[flag.active]\n"), "the setting is appended, the rest kept");
    assert!(String::from_utf8_lossy(&o.stdout).contains("flag.active"));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// Review P2 #5: a daemon that cannot start because no defaults layer loads is logged as a crash (`start_fail`), through the
/// last validated snapshot cache, so the crash-loop breaker and the health signal count it.
#[test]
fn a_daemon_that_cannot_load_defaults_logs_a_crash_event() {
    let e = Env::new("startfail");
    let (code, err) = e.hook(); // a good load leaves the snapshot cache
    assert_eq!(code, 0, "{err}");
    for p in ["engine/defaults/engine.toml", "engine/defaults.pristine/engine.toml"] {
        e.corrupt(&e.plugin().join(p));
    }
    for c in std::fs::read_dir(e.state().join("defaults.lkg")).unwrap().flatten() {
        e.corrupt(&c.path().join("engine.toml"));
    }
    let o = Command::new(BIN)
        .arg("serve")
        .env("HOME", e.dir.join("home"))
        .env("AH_ENGINE_DIR", e.state())
        .env("AH_ENGINE_PLUGIN_ROOT", e.plugin())
        .output()
        .unwrap();
    assert_ne!(o.status.code(), Some(0), "no defaults: the daemon does not start");
    let log = e.events();
    assert!(log.contains("\tstart_fail\tdefaults_parse\t"), "a crash event the breaker counts: {log}");
    assert!(std::fs::read_to_string(e.state().join("failure.json")).unwrap().contains("start_fail"));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// Overlay sync leaves old twins on disk. An unpinned twin cannot answer a broken edit.
#[test]
fn an_unpinned_twin_is_ignored_even_when_it_matches_the_shipped_sha() {
    let e = Env::new("stale-twin");
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 75, "the unpinned engine.toml twin must be ignored: {err}");
    assert!(err.contains("parse"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// A pinned file with parseable altered bytes is still ineligible as a fallback.
#[test]
fn a_pinned_pristine_file_requires_its_manifest_sha() {
    let e = Env::new("bad-pin");
    e.corrupt(&e.plugin().join("engine/defaults/flags.toml"));
    let pristine = e.plugin().join("engine/defaults.pristine/flags.toml");
    let mut text = std::fs::read_to_string(&pristine).unwrap();
    text.push_str("\n# altered bytes\n");
    std::fs::write(pristine, text).unwrap();
    let (code, err) = e.hook();
    assert_eq!(code, 75, "a mismatched SHA must reject the pinned fallback: {err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}
