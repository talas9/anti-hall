//! T-360: an engine update never leaves the machine stuck. The release engines here are shell fixtures whose scoped install check
//! (`doctor --install-check`) fails, as a real engine's defaults load does, when the plugin root lacks a key that release needs.
//! Every case ends "updated" or "skipped + a failure record + one session notice"; none ends restore_failed. Scratch HOME only.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The key release 3.0.0 needs and the test plugin does not ship.
const NEEDED: &str = "fixture.needed_by_v3";

fn exe(p: &Path, body: &str) {
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A fixture engine of `version`; with `needs`, its install check fails unless the plugin root ships that key.
fn engine(version: &str, needs: Option<&str>) -> String {
    let check = needs.map_or_else(String::new, |k| {
        format!(
            "grep -q '^\\[{k}\\]' \"$AH_ENGINE_PLUGIN_ROOT/engine/defaults/engine.toml\" 2>/dev/null || {{ echo \"unknown setting {k}\"; exit 70; }}\n"
        )
    });
    format!(
        "#!/bin/sh\nif [ \"$1\" = doctor ]; then\n[ \"$2\" = --install-check ] || exit 0\n{check}exit 0\nfi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"{version}\",\"features\":[]}}' || echo {version}; exit 0; fi\nexit 0\n"
    )
}

fn sha256(p: &Path) -> String {
    let o = Command::new("shasum")
        .args(["-a", "256"])
        .arg(p)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

/// Stable releases 3.0.0 (needs [`NEEDED`]) and 2.0.0 served from files; each fetch is logged to `fetched.log`.
fn serve(e: &Env) {
    serve_bodies(
        e,
        &[
            ("3.0.0", engine("3.0.0", Some(NEEDED))),
            ("2.0.0", engine("2.0.0", None)),
        ],
    );
}

/// Serve the given release engines (version, script body) as stable releases.
fn serve_bodies(e: &Env, bodies: &[(&str, String)]) {
    let files = e.path("downloads");
    std::fs::create_dir_all(&files).unwrap();
    let mut sums = String::new();
    for (v, body) in bodies {
        let top = format!("ah-engine-v{v}-x86_64-unknown-linux-gnu");
        let pkg = e.path(&format!("pkg-{v}"));
        std::fs::create_dir_all(pkg.join(&top)).unwrap();
        exe(&pkg.join(&top).join("ah-engine"), body);
        let tgz = files.join(format!("ah-engine-v{v}.tar.gz"));
        assert!(
            Command::new("tar")
                .arg("-czf")
                .arg(&tgz)
                .arg("-C")
                .arg(&pkg)
                .arg(&top)
                .status()
                .unwrap()
                .success()
        );
        sums.push_str(&format!("{}  ah-engine-v{v}.tar.gz\n", sha256(&tgz)));
    }
    std::fs::write(files.join("SHA256SUMS"), sums).unwrap();
    std::fs::write(
        files.join("releases"),
        r#"[{"tag_name":"ah-engine-v3.0.0"},{"tag_name":"ah-engine-v2.0.0"}]"#,
    )
    .unwrap();
    let fetch = e.script(
        "fetch",
        &format!(
            "echo \"$1\" >> '{}'\ncp '{}/'\"$1\" \"$2\"",
            e.path("fetched.log").display(),
            files.display()
        ),
    );
    e.set(
        "updater.curl_cmd_test",
        &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", fetch.display()),
    );
    e.set("updater.releases_url", "\"releases\"");
    e.set("updater.download_url", "\"{name}\"");
    e.set("updater.asset_name", "\"{tag}.tar.gz\"");
    e.set("updater.attest_cmd", "[\"true\"]");
}

/// A scratch install: engine `installed` in the state's bin, the plugin pinning `pin` (none: no lock file).
fn setup(tag: &str, installed: &str, pin: Option<&str>) -> (Env, PathBuf) {
    let e = Env::new(tag);
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(&bin.join("ah-engine"), &engine(installed, None));
    if let Some(p) = pin {
        std::fs::write(
            e.root.join("ah-engine.lock"),
            format!("{{\"version\":\"{p}\"}}"),
        )
        .unwrap();
    }
    serve(&e);
    (e, bin.join("ah-engine"))
}

/// The update verb with ARGS; `auto` sets the automatic-update setting to stable (else off).
fn update(e: &Env, args: &[&str], auto: bool) -> (i32, String) {
    update_setting(e, args, if auto { "stable" } else { "off" })
}

/// The update verb with ARGS under the automatic-update setting `setting`.
fn update_setting(e: &Env, args: &[&str], setting: &str) -> (i32, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ah-hook"));
    c.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &e.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1");
    c.env("AH_ENGINE_AUTO_UPDATE", setting);
    let o = c
        .arg("--plugin-root")
        .arg(&e.root)
        .arg("update")
        .args(args)
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn version_of(bin: &Path) -> String {
    let o = Command::new(bin).arg("version").output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn record(e: &Env) -> Option<serde_json::Value> {
    std::fs::read_to_string(e.state.join("update-failure.json"))
        .ok()
        .map(|t| serde_json::from_str(&t).unwrap())
}

fn fetches(e: &Env) -> usize {
    std::fs::read_to_string(e.path("fetched.log"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// The session-start stderr of one session (the engine is a fixture that answers nothing).
fn session_start(e: &Env, sid: &str) -> String {
    let payload = format!("{{\"session_id\":\"{sid}\",\"hook_event_name\":\"SessionStart\"}}");
    let fixture = e.script("hook-engine", "cat >/dev/null\nexit 0");
    e.run("SessionStart", payload.as_bytes(), Some(&fixture), &[])
        .err
}

const NOTICE: &str = "the automatic anti-hall engine update failed";
const HELD: &str = "the automatic anti-hall engine update is held at the plugin pin";

/// Normal automatic and manual runs: the newest release needs a key the plugin lacks, the plugin pins 2.0.0, so 2.0.0 goes in and
/// 3.0.0 is never even downloaded. Nothing is recorded.
#[test]
fn the_pin_caps_the_target_and_the_update_lands() {
    for auto in [true, false] {
        let (e, bin) = setup("uns-cap", "1.0.0", Some("2.0.0"));
        let args: &[&str] = if auto {
            &["--auto", "--no-restart"]
        } else {
            &["--channel", "stable", "--no-restart"]
        };
        let (code, out) = update(&e, args, auto);
        assert_eq!(code, 0, "auto={auto}: {out}");
        assert_eq!(version_of(&bin), "2.0.0", "auto={auto}: {out}");
        let log = std::fs::read_to_string(e.path("fetched.log")).unwrap();
        assert!(
            log.contains("ah-engine-v2.0.0.tar.gz") && !log.contains("ah-engine-v3.0.0.tar.gz"),
            "auto={auto}: {log}"
        );
        assert!(record(&e).is_none(), "auto={auto}: {out}");
        assert!(!out.contains("restore"), "auto={auto}: {out}");
    }
}

/// Already at the pin: an automatic run holds, records it without a backoff, and every session start says it once.
#[test]
fn at_the_pin_the_run_holds_records_and_each_session_hears_it_once() {
    let (e, bin) = setup("uns-hold", "2.0.0", Some("2.0.0"));
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0");
    let rec = record(&e).expect("a held run is recorded");
    assert_eq!(rec["reason_code"], "skip_plugin_pin", "{rec}");
    assert_eq!(rec["state"], "unchanged", "{rec}");
    assert_eq!(
        rec["next_try_at"], rec["last_at"],
        "a hold waits for no backoff: {rec}"
    );
    assert_eq!(rec["hold"], true, "{rec}");
    assert_eq!(rec["count"], 0, "a hold is no failure: {rec}");
    // a second hold still counts nothing
    let _ = std::fs::remove_file(e.state.join("update.checked"));
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(record(&e).unwrap()["count"], 0);
    let first = session_start(&e, "s-1");
    assert!(
        !first.contains(NOTICE),
        "a hold is not said as failed: {first}"
    );
    assert_eq!(first.matches(HELD).count(), 1, "{first}");
    assert!(first.contains("update --channel stable"), "{first}");
    assert!(
        first.contains("update the plugin"),
        "the fix is named: {first}"
    );
    let again = session_start(&e, "s-1");
    assert!(!again.contains(HELD), "once per session: {again}");
    let other = session_start(&e, "s-2");
    assert_eq!(other.matches(HELD).count(), 1, "{other}");
}

/// The cap off (a plugin without updater.cap_on behaves so too): the newest release fails the load proof, nothing is swapped, the
/// failure is recorded, and a rerun inside the backoff fetches nothing. An owner's run ignores the backoff and records nothing.
#[test]
fn without_the_cap_the_proof_refuses_records_and_backs_off() {
    let (e, bin) = setup("uns-nocap", "1.0.0", Some("2.0.0"));
    e.set("updater.cap_on", "0");
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_ne!(code, 0, "{out}");
    assert!(
        out.contains("cannot load the installed plugin's settings") && out.contains(NEEDED),
        "{out}"
    );
    assert_eq!(version_of(&bin), "1.0.0", "nothing was swapped: {out}");
    let rec = record(&e).expect("an automatic failure is recorded");
    assert_eq!(rec["reason_code"], "defaults_proof_failed", "{rec}");
    assert_eq!(rec["state"], "unchanged", "{rec}");
    assert_eq!(rec["count"], 1, "{rec}");
    assert!(
        rec["next_try_at"].as_u64().unwrap() > rec["last_at"].as_u64().unwrap(),
        "{rec}"
    );
    let n = fetches(&e);
    // the daily limit would also stop a rerun: clear it so only the backoff can
    let _ = std::fs::remove_file(e.state.join("update.checked"));
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        fetches(&e),
        n,
        "a rerun inside the backoff fetches nothing: {out}"
    );
    let (_, dry) = update(&e, &["--auto", "--dry-run", "--no-restart"], true);
    assert!(dry.contains("next try is in"), "{dry}");
    // an owner's run: tries now, refuses the same way, leaves the record's count alone
    let (code, out) = update(&e, &["--channel", "stable", "--no-restart"], false);
    assert_ne!(code, 0, "{out}");
    assert!(
        !out.contains("restore_failed") && !out.contains("rollback failed"),
        "{out}"
    );
    assert_eq!(version_of(&bin), "1.0.0");
    assert_eq!(record(&e).unwrap()["count"], 1);
    assert_eq!(
        session_start(&e, "s-1").matches(NOTICE).count(),
        1,
        "the recorded failure is said at session start"
    );
}

/// A successful update clears the record, so the notice stops.
#[test]
fn a_successful_update_clears_the_record() {
    let (e, bin) = setup("uns-clear", "1.0.0", Some("2.0.0"));
    e.set("updater.cap_on", "0");
    let (code, _) = update(&e, &["--auto", "--no-restart"], true);
    assert_ne!(code, 0);
    assert!(record(&e).is_some());
    e.set("updater.cap_on", "1");
    let (code, out) = update(&e, &["--channel", "stable", "--no-restart"], false);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0");
    assert!(record(&e).is_none(), "{out}");
    assert!(!session_start(&e, "s-1").contains(NOTICE));
}

/// Remove a whole `[section]` (its header and lines) from a defaults file.
fn drop_section(e: &Env, file: &str, section: &str) {
    e.edit_toml(file, |t| {
        let head = format!("[{section}]");
        let mut out = String::new();
        let mut skip = false;
        for l in t.lines() {
            if l.starts_with('[') {
                skip = l.trim() == head;
            }
            if !skip {
                out.push_str(l);
                out.push('\n');
            }
        }
        out
    });
}

/// T-360 item 9: a rollback reads no network or install-routine key, so a plugin missing one still rolls back.
#[test]
fn a_missing_network_key_does_not_lock_out_the_rollback() {
    let (e, bin) = setup("uns-rb-keys", "2.0.0", None);
    exe(&e.state.join("bin/ah-engine.prev"), &engine("1.0.0", None));
    drop_section(&e, "engine.toml", "updater.repo");
    let (code, out) = update(&e, &["--rollback", "--no-restart"], false);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "1.0.0", "{out}");
    // a network run still says what is missing
    let (code, out) = update(&e, &["--channel", "stable", "--no-restart"], false);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("updater.repo"), "{out}");
}

/// T-360 item 8: the heal keeps a working engine, brings back a kept previous engine that loads the settings, else installs the
/// newest release the pin allows, even below what runs.
#[test]
fn the_heal_restores_a_loading_engine() {
    // healthy: nothing changes, nothing is fetched
    let (e, bin) = setup("uns-heal-ok", "2.0.0", Some("2.0.0"));
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0");
    assert_eq!(fetches(&e), 0, "{out}");
    // broken, with a good previous engine: rolled back
    let (e, bin) = setup("uns-heal-rb", "3.0.0", Some("2.0.0"));
    exe(&bin, &engine("3.0.0", Some(NEEDED)));
    exe(&e.state.join("bin/ah-engine.prev"), &engine("2.0.0", None));
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    assert_eq!(fetches(&e), 0, "{out}");
    // broken, no previous engine: the pinned release goes in, below the running version
    let (e, bin) = setup("uns-heal-dl", "3.0.0", Some("2.0.0"));
    exe(&bin, &engine("3.0.0", Some(NEEDED)));
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    // the automatic setting off: the heal does nothing
    let (e, bin) = setup("uns-heal-off", "3.0.0", Some("2.0.0"));
    exe(&bin, &engine("3.0.0", Some(NEEDED)));
    let (code, out) = update(&e, &["--heal", "--no-restart"], false);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "3.0.0", "{out}");
}

/// A live kit (`state/live.json` + `go-live.sh`) whose release plugin tree comes from a plugin release tag through the git
/// commands; `pin` is that release plugin's engine pin.
fn live_kit(e: &Env, plugin_tag: Option<&str>, pin: &str) {
    let kit = e.home.join(".anti-hall/ah-engine-live");
    std::fs::create_dir_all(kit.join("state")).unwrap();
    std::fs::write(kit.join("state/live.json"), "{}").unwrap();
    std::fs::create_dir_all(kit.join("bundle/plugin/engine/defaults")).unwrap();
    exe(&kit.join("go-live.sh"), "#!/bin/sh\nexit 0\n");
    let mut tags = vec![
        r#"{"tag_name":"ah-engine-v3.0.0"}"#.to_string(),
        r#"{"tag_name":"ah-engine-v2.0.0"}"#.to_string(),
    ];
    if let Some(t) = plugin_tag {
        tags.insert(0, format!("{{\"tag_name\":\"{t}\"}}"));
    }
    std::fs::write(
        e.path("downloads").join("releases"),
        format!("[{}]", tags.join(",")),
    )
    .unwrap();
    let src = e.path("release-source/plugins/anti-hall");
    std::fs::create_dir_all(src.join("engine/defaults")).unwrap();
    for f in ["index.toml", "engine.toml"] {
        std::fs::copy(
            e.root.join("engine/defaults").join(f),
            src.join("engine/defaults").join(f),
        )
        .unwrap();
    }
    std::fs::write(
        src.join("ah-engine.lock"),
        format!("{{\"version\":\"{pin}\"}}"),
    )
    .unwrap();
    let tar = e.path("source.tar");
    assert!(
        Command::new("tar")
            .arg("-cf")
            .arg(&tar)
            .arg("-C")
            .arg(e.path("release-source"))
            .arg("plugins")
            .status()
            .unwrap()
            .success()
    );
    let fetched = e.path("git-refs.log");
    let git_fetch = e.script(
        "git-fetch",
        &format!("echo \"$1\" >> '{}'", fetched.display()),
    );
    e.set("updater.git_init_cmd", "[\"true\"]");
    e.set(
        "updater.git_fetch_cmd",
        &format!("[\"{}\", \"{{commit}}\"]", git_fetch.display()),
    );
    e.set(
        "updater.git_archive_cmd",
        &format!("[\"cp\", \"{}\", \"{{out}}\"]", tar.display()),
    );
}

/// T-360 item 2: a live-kit stable update fetches the newest plugin release first; that tree's pin sets the engine target (here
/// 2.0.0 although the installed plugin pins 3.0.0, the newest). Without a plugin release it changes nothing. (A root with no pin
/// at all fails closed: a_root_without_a_readable_pin_fails_closed.)
#[test]
fn a_live_kit_takes_its_target_from_the_release_plugin_pin() {
    let (e, bin) = setup("uns-live", "1.0.0", Some("3.0.0"));
    live_kit(&e, Some("v0.400.0"), "2.0.0");
    let (code, out) = update(
        &e,
        &["--channel", "stable", "--dry-run", "--no-restart"],
        false,
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("ah-engine-v2.0.0"), "{out}");
    let refs = std::fs::read_to_string(e.path("git-refs.log")).unwrap_or_default();
    assert!(
        refs.contains("v0.400.0"),
        "the plugin release was fetched: {refs}\n{out}"
    );
    let log = std::fs::read_to_string(e.path("fetched.log")).unwrap_or_default();
    assert!(!log.contains("ah-engine-v3.0.0.tar.gz"), "{log}");
    assert_eq!(version_of(&bin), "1.0.0");

    let (e, bin) = setup("uns-live-notag", "1.0.0", None);
    live_kit(&e, None, "2.0.0");
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("no plugin release"), "{out}");
    assert_eq!(version_of(&bin), "1.0.0");
    let rec = record(&e).expect("recorded");
    assert_eq!(rec["reason_code"], "no_plugin_tag", "{rec}");
    assert_eq!(rec["state"], "unchanged", "{rec}");
}

/// The heal never moves a dev-channel install to stable: it keeps or rolls back only; with neither possible it changes nothing,
/// fetches nothing, records the failure and the session start says it.
#[test]
fn the_heal_on_the_dev_channel_never_installs_stable() {
    // a good previous engine: rolled back, as on stable
    let (e, bin) = setup("uns-heal-dev-rb", "3.0.0", Some("2.0.0"));
    exe(&bin, &engine("3.0.0", Some(NEEDED)));
    exe(&e.state.join("bin/ah-engine.prev"), &engine("2.0.0", None));
    let (code, out) = update_setting(&e, &["--heal", "--no-restart"], "dev");
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    // nothing kept that loads: no stable release goes in
    let (e, bin) = setup("uns-heal-dev-none", "3.0.0", Some("2.0.0"));
    exe(&bin, &engine("3.0.0", Some(NEEDED)));
    let (code, out) = update_setting(&e, &["--heal", "--no-restart"], "dev");
    assert_ne!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "3.0.0", "{out}");
    assert_eq!(fetches(&e), 0, "nothing was downloaded: {out}");
    let rec = record(&e).expect("recorded");
    assert_eq!(rec["reason_code"], "heal_dev_none", "{rec}");
    assert_eq!(rec["state"], "unchanged", "{rec}");
    assert_eq!(rec["channel"], "dev", "{rec}");
    assert_eq!(session_start(&e, "s-1").matches(NOTICE).count(), 1);
}

/// The update lock's holder token: a lock whose holder is gone is taken over at once; a living holder's lock is not (before
/// routine.lock_live_holder_max_s).
#[test]
fn a_lock_whose_holder_is_gone_is_taken_over_at_once() {
    for (holder, taken) in [(u32::MAX / 2, true), (std::process::id(), false)] {
        let (e, bin) = setup("uns-lock", "1.0.0", Some("2.0.0"));
        e.ensure_keys(
            "routine.toml",
            &[
                ("routine.lock_token_file", "\"holder\""),
                ("routine.lock_live_holder_max_s", "3600"),
            ],
        );
        let lock = e.state.join("update.lock");
        std::fs::create_dir_all(&lock).unwrap();
        std::fs::write(lock.join("holder"), format!("{holder} 1\n")).unwrap();
        let (code, out) = update(&e, &["--channel", "stable", "--no-restart"], false);
        if taken {
            assert_eq!(code, 0, "{out}");
            assert_eq!(version_of(&bin), "2.0.0", "{out}");
            assert!(!lock.exists(), "released after the run: {out}");
        } else {
            assert_ne!(code, 0, "{out}");
            assert!(out.contains("another update is running"), "{out}");
            assert_eq!(version_of(&bin), "1.0.0");
            assert!(
                lock.join("holder").is_file(),
                "a living holder's lock stays"
            );
        }
    }
    // a living holder past routine.lock_live_holder_max_s (a reused pid): taken over
    let (e, bin) = setup("uns-lock-old", "1.0.0", Some("2.0.0"));
    e.ensure_keys(
        "routine.toml",
        &[
            ("routine.lock_token_file", "\"holder\""),
            ("routine.lock_live_holder_max_s", "3600"),
        ],
    );
    let lock = e.state.join("update.lock");
    std::fs::create_dir_all(&lock).unwrap();
    std::fs::write(lock.join("holder"), format!("{} 1\n", std::process::id())).unwrap();
    assert!(
        Command::new("touch")
            .args(["-t", "202001010000"])
            .arg(&lock)
            .status()
            .unwrap()
            .success()
    );
    let (code, out) = update(&e, &["--channel", "stable", "--no-restart"], false);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
}

/// P1-1: a plugin root without the release-owned install check (no install-check file, no release inventory; the incident's bundle)
/// is never passed unchecked. The candidate's own doctor runs against it; a candidate whose doctor fails there is refused unless
/// it is no newer than that root's pin. Cap off, so only the proof stands between 3.0.0 and the swap.
#[test]
fn a_pre_contract_root_is_proved_not_waved_through() {
    let (e, bin) = setup("uns-precontract", "1.0.0", Some("2.0.0"));
    std::fs::remove_file(e.root.join("engine/install-check.toml")).unwrap();
    e.set("updater.cap_on", "0");
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("predates the install check"), "{out}");
    assert_eq!(version_of(&bin), "1.0.0", "nothing was swapped: {out}");
    let rec = record(&e).expect("recorded");
    assert_eq!(rec["reason_code"], "defaults_proof_failed", "{rec}");
    // the cap on: 2.0.0, whose doctor passes on that root, goes in
    let (e, bin) = setup("uns-precontract-cap", "1.0.0", Some("2.0.0"));
    std::fs::remove_file(e.root.join("engine/install-check.toml")).unwrap();
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
}

/// P1-1: with the cap on, a plugin root whose ah-engine.lock is missing or unreadable fails closed: nothing is downloaded or
/// swapped, the failure is recorded.
#[test]
fn a_root_without_a_readable_pin_fails_closed() {
    for lock in [Some("not json"), None] {
        let (e, bin) = setup("uns-nopin", "1.0.0", Some("2.0.0"));
        let lf = e.root.join("ah-engine.lock");
        match lock {
            Some(t) => std::fs::write(&lf, t).unwrap(),
            None => std::fs::remove_file(&lf).unwrap(),
        }
        let (code, out) = update(&e, &["--auto", "--no-restart"], true);
        assert_ne!(code, 0, "{out}");
        assert!(out.contains("no readable engine pin"), "{out}");
        assert_eq!(version_of(&bin), "1.0.0", "{out}");
        let log = std::fs::read_to_string(e.path("fetched.log")).unwrap_or_default();
        assert!(!log.contains(".tar.gz"), "nothing was downloaded: {log}");
        let rec = record(&e).expect("recorded");
        assert_eq!(rec["reason_code"], "root_no_pin", "{rec}");
    }
}

/// A failure record as the updater writes it.
fn write_record(e: &Env, phase: &str, state: &str, next_try_at: u64) {
    std::fs::write(
        e.state.join("update-failure.json"),
        format!(
            "{{\"schema\":1,\"kind\":\"engine_update_failed\",\"first_at\":1,\"last_at\":1,\"count\":1,\"next_try_at\":{next_try_at},\"channel\":\"stable\",\"target\":\"ah-engine-v3.0.0\",\"running\":\"3.0.0\",\"phase\":\"{phase}\",\"reason_code\":\"x\",\"detail\":\"d\",\"roots\":[],\"state\":\"{state}\",\"log\":\"l\"}}\n"
        ),
    )
    .unwrap();
}

/// P2-d: a failed undo (restore_failed) does not make the heal wait out the backoff; any other failure still does.
#[test]
fn the_heal_ignores_the_backoff_after_a_failed_undo() {
    for (state, healed) in [("restore_failed", true), ("unchanged", false)] {
        let (e, bin) = setup("uns-heal-rf", "3.0.0", Some("2.0.0"));
        exe(&bin, &engine("3.0.0", Some(NEEDED)));
        exe(&e.state.join("bin/ah-engine.prev"), &engine("2.0.0", None));
        write_record(&e, "rollback", state, u64::MAX / 2);
        let (code, out) = update(&e, &["--heal", "--no-restart"], true);
        assert_eq!(code, 0, "{state}: {out}");
        if healed {
            assert_eq!(version_of(&bin), "2.0.0", "{state}: {out}");
            assert!(record(&e).is_none(), "the healed failure is cleared: {out}");
        } else {
            assert_eq!(version_of(&bin), "3.0.0", "inside the backoff: {out}");
            assert!(record(&e).is_some());
        }
    }
}

/// P2-c: a heal that finds the engine healthy leaves a record of an unrelated failed update alone (its backoff and notice stay);
/// it clears a record of its own phases.
#[test]
fn the_heal_leaves_an_unrelated_record() {
    for (phase, kept) in [("smoke_defaults", true), ("heal", false)] {
        let (e, bin) = setup("uns-heal-keep", "2.0.0", Some("2.0.0"));
        write_record(&e, phase, "unchanged", 0);
        let (code, out) = update(&e, &["--heal", "--no-restart"], true);
        assert_eq!(code, 0, "{phase}: {out}");
        assert_eq!(version_of(&bin), "2.0.0");
        assert_eq!(record(&e).is_some(), kept, "{phase}: {out}");
    }
}

/// P2-e: the heal and `install --auto` (both started by the session start) never swap at once: a heal that finds the installer's
/// lock held skips; otherwise it holds that lock while it acts and releases it.
#[test]
fn the_heal_skips_while_the_installer_runs() {
    let (e, bin) = setup("uns-heal-boot", "3.0.0", Some("2.0.0"));
    exe(&bin, &engine("3.0.0", Some(NEEDED)));
    let boot = e.state.join("bootstrap.lock");
    std::fs::create_dir_all(&boot).unwrap();
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "3.0.0", "{out}");
    assert_eq!(fetches(&e), 0, "{out}");
    assert!(boot.is_dir(), "the installer's lock is not ours to remove");
    std::fs::remove_dir(&boot).unwrap();
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    assert!(!boot.exists(), "released after the heal: {out}");
}

/// P2-b: the heal never forces. Below the running version it asks the install routine only for the narrow downgrade permission
/// (`--allow-downgrade <pin>`), and only of a routine that advertises it; otherwise it records the failure and installs nothing.
#[test]
fn the_heal_downgrades_only_to_the_pin_and_never_forces() {
    for allow in [false, true] {
        let (e, bin) = setup("uns-heal-down", "3.0.0", Some("2.0.0"));
        e.ensure_keys(
            "routine.toml",
            &[("routine.flag_allow_downgrade", "\"--allow-downgrade\"")],
        );
        let args = e.path("routine-args");
        let features = if allow {
            r#""install-routine","routine_allow_downgrade""#
        } else {
            r#""install-routine""#
        };
        // the installed 3.0.0 cannot load the settings; it runs the install routine (it logs its arguments)
        exe(
            &bin,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = doctor ]; then echo \"unknown setting {NEEDED}\"; exit 70; fi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"3.0.0\",\"features\":[{features}]}}' || echo 3.0.0; exit 0; fi\nif [ \"$1\" = update ]; then echo \"$*\" > '{}.tmp'; mv '{}.tmp' '{}'; fi\nexit 0\n",
                args.display(),
                args.display(),
                args.display()
            ),
        );
        let (code, out) = update(&e, &["--heal", "--no-restart"], true);
        if allow {
            assert_eq!(code, 0, "{out}");
            assert!(
                common::wait_until(std::time::Duration::from_secs(20), || args.is_file()),
                "{out}"
            );
            let a = std::fs::read_to_string(&args).unwrap();
            assert!(a.contains("--allow-downgrade 2.0.0"), "{a}");
            assert!(!a.contains("--force"), "the heal never forces: {a}");
        } else {
            assert_ne!(code, 0, "{out}");
            assert!(out.contains("without forcing"), "{out}");
            assert!(!args.exists(), "no routine was started: {out}");
            assert_eq!(version_of(&bin), "3.0.0");
            let rec = record(&e).expect("recorded");
            assert_eq!(rec["reason_code"], "heal_no_downgrade", "{rec}");
            assert_eq!(rec["origin"], "heal", "{rec}");
        }
    }
}

/// P3: a live-kit automatic run whose newest engine release is not newer than the local build that runs stops before it fetches
/// the plugin release (the capped target could not be newer either).
#[test]
fn a_live_kit_auto_run_that_cannot_go_on_fetches_no_plugin() {
    let (e, bin) = setup("uns-live-notnewer", "3.0.0+local.1", Some("3.0.0"));
    live_kit(&e, Some("v0.400.0"), "2.0.0");
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    let refs = std::fs::read_to_string(e.path("git-refs.log")).unwrap_or_default();
    assert!(
        refs.is_empty(),
        "no plugin release was fetched: {refs}\n{out}"
    );
    assert!(out.contains("automatic update skipped"), "{out}");
    assert_eq!(version_of(&bin), "3.0.0+local.1");
}

/// The incident core (T-360 item 4): a live-kit go-live whose new engine cannot load the settings mid-transaction (after it created
/// its deploy directory). The undo runs on the SAVED old engine against the set-aside tree, not on the new engine (which fails the
/// same way and turned the incident into a false restore_failed); the old engine and tree are back, the record says restored.
#[test]
fn a_failed_live_go_live_is_undone_by_the_saved_old_engine() {
    let (e, bin) = setup("uns-live-undo", "1.0.0", Some("3.0.0"));
    let calls = e.path("calls.log");
    let log = |who: &str| {
        format!(
            "echo \"{who} $* root=$AH_ENGINE_PLUGIN_ROOT\" >> '{}'",
            calls.display()
        )
    };
    exe(
        &bin,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"1.0.0\",\"features\":[]}}' || echo 1.0.0; exit 0; fi\nif [ \"$1\" = update ]; then {}; fi\nexit 0\n",
            log("old")
        ),
    );
    let new = format!(
        "#!/bin/sh\nif [ \"$1\" = doctor ]; then exit 0; fi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"2.0.0\",\"features\":[]}}' || echo 2.0.0; exit 0; fi\nif [ \"$1\" = update ]; then\n{}\n[ \"$2\" = --rollback ] && {{ echo 'defaults unavailable: missing_key act.feature'; exit 70; }}\nwhile [ $# -gt 0 ]; do [ \"$1\" = --deploy-dir ] && mkdir -p \"$2\"; shift; done\necho 'defaults unavailable: missing_key act.feature'; exit 70\nfi\nexit 0\n",
        log("new")
    );
    serve_bodies(
        &e,
        &[("3.0.0", engine("3.0.0", Some(NEEDED))), ("2.0.0", new)],
    );
    live_kit(&e, Some("v0.400.0"), "2.0.0");
    let (code, out) = update(&e, &["--auto", "--no-restart"], true);
    assert_ne!(code, 0, "{out}");
    let c = std::fs::read_to_string(&calls).unwrap_or_default();
    assert!(
        c.contains("new update --from-local"),
        "the transaction ran: {c}\n{out}"
    );
    let undo = c
        .lines()
        .find(|l| l.contains("--rollback"))
        .unwrap_or_else(|| panic!("no undo ran: {c}\n{out}"));
    assert!(
        undo.starts_with("old "),
        "the undo used the new engine: {c}"
    );
    assert!(
        undo.contains(".pre-update-"),
        "the undo loads the set-aside tree: {undo}"
    );
    assert!(!out.contains("rollback failed"), "{out}");
    assert_eq!(version_of(&bin), "1.0.0", "the old engine is back: {out}");
    let rec = record(&e).expect("recorded");
    assert_eq!(
        rec["state"], "restored",
        "never restore_failed: {rec}\n{out}"
    );
}

/// P2-b: the heal's narrow downgrade also applies when the newest release IS the pin (the cap did not lower the target), here a
/// broken 4.0.0 build above a plugin that pins the newest release, 3.0.0.
#[test]
fn the_heal_downgrades_to_a_pin_that_is_the_newest_release() {
    let (e, bin) = setup("uns-heal-down-eq", "4.0.0", Some("3.0.0"));
    serve_bodies(
        &e,
        &[
            ("3.0.0", engine("3.0.0", None)),
            ("2.0.0", engine("2.0.0", None)),
        ],
    );
    e.ensure_keys(
        "routine.toml",
        &[("routine.flag_allow_downgrade", "\"--allow-downgrade\"")],
    );
    let args = e.path("routine-args");
    exe(
        &bin,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = doctor ]; then echo \"unknown setting {NEEDED}\"; exit 70; fi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"4.0.0\",\"features\":[\"install-routine\",\"routine_allow_downgrade\"]}}' || echo 4.0.0; exit 0; fi\nif [ \"$1\" = update ]; then echo \"$*\" > '{0}.tmp'; mv '{0}.tmp' '{0}'; fi\nexit 0\n",
            args.display()
        ),
    );
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert!(
        common::wait_until(std::time::Duration::from_secs(20), || args.is_file()),
        "{out}"
    );
    let a = std::fs::read_to_string(&args).unwrap();
    assert!(a.contains("--allow-downgrade 3.0.0"), "{a}");
    assert!(!a.contains("--force"), "{a}");
}

/// P1-1 on a live kit: the bundle's plugin tree ships without ah-engine.lock (a live install sets it aside as
/// updater.lock_not_shipped beside the tree). That set-aside pin counts; only a root with no readable pin anywhere fails closed.
#[test]
fn a_live_bundle_pins_through_its_set_aside_lock() {
    for aside in [true, false] {
        let (e, bin) = setup("uns-live-aside", "1.0.0", Some("3.0.0"));
        live_kit(&e, None, "2.0.0");
        let bundle = e.home.join(".anti-hall/ah-engine-live/bundle");
        for f in ["index.toml", "engine.toml"] {
            std::fs::copy(
                e.root.join("engine/defaults").join(f),
                bundle.join("plugin/engine/defaults").join(f),
            )
            .unwrap();
        }
        if aside {
            std::fs::write(
                bundle.join("ah-engine.lock.not-shipped"),
                "{\"version\":\"2.0.0\"}",
            )
            .unwrap();
        }
        let (code, out) = update(
            &e,
            &[
                "--channel",
                "stable",
                "--no-plugin",
                "--dry-run",
                "--no-restart",
            ],
            false,
        );
        if aside {
            assert_eq!(code, 0, "{out}");
            assert!(out.contains("ah-engine-v2.0.0"), "{out}");
        } else {
            assert_ne!(code, 0, "{out}");
            assert!(out.contains("no readable engine pin"), "{out}");
        }
        assert_eq!(version_of(&bin), "1.0.0");
    }
}

/// An installed 3.0.0 that cannot load the settings and whose install routine (it takes the narrow downgrade permission) exits
/// `code` after logging its arguments to `args`.
fn broken_runner(bin: &Path, args: &Path, code: i32) {
    exe(
        bin,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = doctor ]; then echo \"unknown setting {NEEDED}\"; exit 70; fi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"3.0.0\",\"features\":[\"install-routine\",\"routine_allow_downgrade\"]}}' || echo 3.0.0; exit 0; fi\nif [ \"$1\" = update ]; then echo \"$*\" > '{0}.tmp'; mv '{0}.tmp' '{0}'; exit {code}; fi\nexit 0\n",
            args.display()
        ),
    );
}

/// #1423 P2-b: the heal's routine runs attached, so a heal that returns has finished; a routine that fails leaves a record the
/// heal speaks for (origin heal), and the next heal waits out its backoff: no fetch, no install, no loop on every session start.
#[test]
fn a_failed_heal_routine_is_recorded_and_the_next_heal_waits() {
    let (e, bin) = setup("uns-heal-attached", "3.0.0", Some("2.0.0"));
    e.ensure_keys(
        "routine.toml",
        &[("routine.flag_allow_downgrade", "\"--allow-downgrade\"")],
    );
    let args = e.path("routine-args");
    broken_runner(&bin, &args, 1);
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_ne!(code, 0, "{out}");
    assert!(
        args.is_file(),
        "attached: the routine ran before the heal returned: {out}"
    );
    assert!(
        !e.state.join("bootstrap.lock").exists(),
        "released after the heal: {out}"
    );
    let rec = record(&e).expect("recorded");
    assert_eq!(rec["origin"], "heal", "{rec}");
    assert!(
        rec["next_try_at"].as_u64().unwrap() > rec["last_at"].as_u64().unwrap(),
        "{rec}"
    );
    let fetched = fetches(&e);
    assert!(fetched > 0, "{out}");
    std::fs::remove_file(&args).unwrap();
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        fetches(&e),
        fetched,
        "inside the heal's own backoff nothing is fetched: {out}"
    );
    assert!(!args.exists(), "no routine ran: {out}");
}

/// #1423 P2-a: a failed undo lets the heal skip the backoff once per record. A heal whose own undo failed again (same record) waits.
#[test]
fn the_heal_skips_a_failed_undos_backoff_only_once() {
    let (e, bin) = setup("uns-heal-once", "3.0.0", Some("2.0.0"));
    e.ensure_keys(
        "routine.toml",
        &[("routine.flag_allow_downgrade", "\"--allow-downgrade\"")],
    );
    let args = e.path("routine-args");
    broken_runner(&bin, &args, 1);
    write_record(&e, "rollback", "restore_failed", u64::MAX / 2);
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_ne!(code, 0, "{out}");
    assert!(args.is_file(), "the first heal acted: {out}");
    let fetched = fetches(&e);
    // the same record (same first_at) says the undo failed again
    write_record(&e, "heal", "restore_failed", u64::MAX / 2);
    std::fs::remove_file(&args).unwrap();
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    assert!(!args.exists(), "the second heal waits: {out}");
    assert_eq!(fetches(&e), fetched, "{out}");
}

/// #1423 P2-d: the backoff of an unrelated failed update (not the heal's phases, not its origin) does not keep a broken engine
/// unhealed; the heal's own record still makes it wait.
#[test]
fn the_heal_waits_only_for_its_own_backoff() {
    for (phase, healed) in [("smoke_defaults", true), ("heal", false)] {
        let (e, bin) = setup("uns-heal-own", "3.0.0", Some("2.0.0"));
        exe(&bin, &engine("3.0.0", Some(NEEDED)));
        exe(&e.state.join("bin/ah-engine.prev"), &engine("2.0.0", None));
        write_record(&e, phase, "unchanged", u64::MAX / 2);
        let (code, out) = update(&e, &["--heal", "--no-restart"], true);
        assert_eq!(code, 0, "{phase}: {out}");
        let want = if healed { "2.0.0" } else { "3.0.0" };
        assert_eq!(version_of(&bin), want, "{phase}: {out}");
    }
}

/// #1423 P2-c: a release whose routine predates the downgrade permission (every release before it shipped) does not block the
/// heal: the installed engine, which takes it, runs the routine on the staged release.
#[test]
fn the_heal_runs_the_installed_routine_when_the_release_lacks_the_downgrade() {
    let (e, bin) = setup("uns-heal-runner", "3.0.0", Some("2.0.0"));
    let staged_args = e.path("staged-args");
    serve_bodies(
        &e,
        &[
            ("3.0.0", engine("3.0.0", Some(NEEDED))),
            (
                "2.0.0",
                format!(
                    "#!/bin/sh\nif [ \"$1\" = doctor ]; then exit 0; fi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"2.0.0\",\"features\":[\"install-routine\"]}}' || echo 2.0.0; exit 0; fi\nif [ \"$1\" = update ]; then echo \"$*\" > '{}'; fi\nexit 0\n",
                    staged_args.display()
                ),
            ),
        ],
    );
    e.ensure_keys(
        "routine.toml",
        &[("routine.flag_allow_downgrade", "\"--allow-downgrade\"")],
    );
    let args = e.path("routine-args");
    broken_runner(&bin, &args, 0);
    let (code, out) = update(&e, &["--heal", "--no-restart"], true);
    assert_eq!(code, 0, "{out}");
    let a = std::fs::read_to_string(&args).expect("the installed engine ran the routine");
    assert!(a.contains("--allow-downgrade 2.0.0"), "{a}");
    assert!(!a.contains("--force"), "{a}");
    assert!(
        !staged_args.exists(),
        "the release's own routine cannot go down: {out}"
    );
}

/// #1423 P2-e: the session start itself starts the heal, on both of its triggers: the daemon-down marker, and an engine that hands
/// the call back (dispatch.defer_exit). The installed engine cannot load the settings; the kept previous one can and comes back.
#[test]
fn the_session_start_starts_the_heal() {
    for trigger in ["down", "handed_back"] {
        let (e, bin) = setup(&format!("uns-heal-ss-{trigger}"), "3.0.0", Some("2.0.0"));
        // only the heal acts: the session start's `install --auto` finds no engine lock to install from
        e.set("launcher.engine_lock_file", "\"absent.lock\"");
        let body = engine("3.0.0", Some(NEEDED));
        let body = if trigger == "handed_back" {
            body.strip_suffix("exit 0\n").unwrap().to_string() + "cat >/dev/null\nexit 75\n"
        } else {
            let until = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
                + 600_000;
            std::fs::write(e.state.join("daemon.down.until"), until.to_string()).unwrap();
            body
        };
        exe(&bin, &body);
        exe(&e.state.join("bin/ah-engine.prev"), &engine("2.0.0", None));
        let payload =
            format!("{{\"session_id\":\"s-{trigger}\",\"hook_event_name\":\"SessionStart\"}}");
        let o = e.run(
            "SessionStart",
            payload.as_bytes(),
            None,
            &[("AH_ENGINE_AUTO_UPDATE", "stable")],
        );
        assert!(
            common::wait_until(std::time::Duration::from_secs(30), || version_of(&bin)
                == "2.0.0"),
            "{trigger}: {}\n{}",
            o.err,
            e.log()
        );
        assert_eq!(
            fetches(&e),
            0,
            "{trigger}: the kept engine came back, nothing fetched"
        );
    }
}
