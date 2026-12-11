//! `ah-hook update --auto` hands the verified build to the new engine's install routine, which finishes DETACHED (the job runs under
//! the daemon being replaced). The stage and the update lock must outlive the updater process until the routine is done with them
//! (T-360 item 6). Scratch HOME and plugin root only; the engine is a shell script that waits for the test's go-file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn exe(p: &Path, body: &str) {
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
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

/// The routine contract keys Lane B ships in routine.toml. Only the ones the shipped file does not already hold are appended
/// (a duplicate table would make the whole file unparseable); against an older plugin they are what adds the hand-off.
pub fn add_handoff_keys(e: &Env) {
    e.ensure_keys(
        "routine.toml",
        &[
            ("routine.flag_lock_held", "\"--lock-held\""),
            ("routine.flag_handoff", "\"--handoff\""),
            ("routine.handoff_stage_prefix", "\"stage.\""),
            ("routine.lock_token_file", "\"holder\""),
            ("routine.flag_channel", "\"--channel\""),
        ],
    );
}

/// A stable release `ah-engine-v3.0.0` served from files: its archive holds `engine_body` as `ah-engine`.
fn serve_release(e: &Env, engine_body: &str) -> PathBuf {
    let top = "ah-engine-v3.0.0-x86_64-unknown-linux-gnu";
    let pkg = e.path("pkg");
    std::fs::create_dir_all(pkg.join(top)).unwrap();
    exe(&pkg.join(top).join("ah-engine"), engine_body);
    let files = e.path("downloads");
    std::fs::create_dir_all(&files).unwrap();
    let tgz = files.join("release.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&tgz)
            .arg("-C")
            .arg(&pkg)
            .arg(top)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        files.join("releases"),
        r#"[{"tag_name":"ah-engine-v3.0.0"}]"#,
    )
    .unwrap();
    std::fs::write(
        files.join("SHA256SUMS"),
        format!("{}  release.tar.gz\n", sha256(&tgz)),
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
    e.set("updater.asset_name", "\"release.tar.gz\"");
    e.set("updater.attest_cmd", "[\"true\"]");
    files
}

fn auto_update(e: &Env) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_ah-hook"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &e.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1")
        .env("AH_ENGINE_AUTO_UPDATE", "stable")
        .arg("--plugin-root")
        .arg(&e.root)
        .arg("update")
        .args(["--auto", "--no-restart"])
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

/// The detached routine reads the stage and holds the update lock after `ah-hook update --auto` has exited. Before T-360 the
/// updater's Drop removed its scratch directory (with the stage in it) and the lock the moment it returned, so the routine found
/// no stage, and a second update could start under it.
/// A release engine whose install routine waits for the go-file, then writes what it saw (args, stage, lock, holder) to `seen`.
fn routine_engine(e: &Env, features: &str) -> (PathBuf, PathBuf, PathBuf, String) {
    let go = e.path("go");
    let seen = e.path("routine-saw");
    let lock = e.state.join("update.lock");
    let engine = format!(
        r#"#!/bin/sh
if [ "$1" = version ] && [ "$2" = --json ]; then echo '{{"version":"3.0.0","features":[{features}]}}'; exit 0; fi
[ "$1" = version ] && {{ echo 3.0.0; exit 0; }}
[ "$1" = doctor ] && exit 0
if [ "$1" = update ] && [ "$2" = --from-local ]; then
  stage="$3"
  i=0
  while [ ! -f '{go}' ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done
  {{
    echo "args=$*"
    [ -d "$stage" ] && [ -f "$stage/ah-engine" ] && echo stage=present || echo stage=missing
    [ -d '{lock}' ] && echo lock=held || echo lock=free
    [ -f '{lock}/holder' ] && echo "holder=$(cat '{lock}/holder')" || echo holder=none
  }} > '{seen}.tmp'
  mv '{seen}.tmp' '{seen}'
  exit 0
fi
exit 0
"#,
        go = go.display(),
        lock = lock.display(),
        seen = seen.display()
    );
    (go, seen, lock, engine)
}

#[test]
fn the_detached_routine_still_has_its_stage_and_the_lock_after_the_updater_exits() {
    let e = Env::new("uh-handoff-race");
    add_handoff_keys(&e);
    std::fs::write(e.root.join("ah-engine.lock"), r#"{"version":"3.0.0"}"#).unwrap();
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("ah-engine"),
        "#!/bin/sh\n[ \"$1\" = version ] && echo 1.0.0\nexit 0\n",
    );
    let (go, seen, lock, engine) = routine_engine(&e, r#""install-routine","routine_handoff""#);
    serve_release(&e, &engine);
    let (code, out) = auto_update(&e);
    assert_eq!(code, 0, "{out}");
    // the updater has exited: only now may the routine look at what it was handed
    std::fs::write(&go, "").unwrap();
    assert!(
        common::wait_until(Duration::from_secs(40), || seen.is_file()),
        "the detached routine never reported: {out}"
    );
    let saw = std::fs::read_to_string(&seen).unwrap();
    assert!(
        saw.contains("stage=present"),
        "the routine lost its stage: {saw}\n{out}"
    );
    assert!(
        saw.contains("lock=held"),
        "the update lock was released under the routine: {saw}\n{out}"
    );
    assert!(
        saw.contains("--handoff") && saw.contains(&format!("--lock-held {}", lock.display())),
        "the routine was not told it owns the hand-off: {saw}"
    );
    assert!(
        saw.contains("--channel stable"),
        "the routine was not told the channel: {saw}"
    );
    assert!(
        saw.lines().any(|l| l.starts_with("holder=")
            && l.split_whitespace().count() == 2
            && l != "holder=none"),
        "the lock carries no holder token: {saw}"
    );
}

/// P1-2/P2-a: an install routine without the hand-off feature (an older engine) is passed none of the hand-off flags (no --channel,
/// --lock-held or --handoff, which it would refuse), the stage is not moved out, and the scratch directory holding it outlives the
/// updater so the detached routine still finds it.
#[test]
fn a_routine_without_the_handoff_feature_gets_no_handoff_flags() {
    let e = Env::new("uh-handoff-legacy");
    add_handoff_keys(&e);
    std::fs::write(e.root.join("ah-engine.lock"), r#"{"version":"3.0.0"}"#).unwrap();
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("ah-engine"),
        "#!/bin/sh\n[ \"$1\" = version ] && echo 1.0.0\nexit 0\n",
    );
    let (go, seen, _lock, engine) = routine_engine(&e, r#""install-routine""#);
    serve_release(&e, &engine);
    let (code, out) = auto_update(&e);
    assert_eq!(code, 0, "{out}");
    std::fs::write(&go, "").unwrap();
    assert!(
        common::wait_until(Duration::from_secs(40), || seen.is_file()),
        "the detached routine never reported: {out}"
    );
    let saw = std::fs::read_to_string(&seen).unwrap();
    let args = saw
        .lines()
        .find(|l| l.starts_with("args="))
        .unwrap_or_default();
    for flag in ["--channel", "--lock-held", "--handoff"] {
        assert!(
            !args.contains(flag),
            "{flag} passed to an older routine: {saw}"
        );
    }
    assert!(args.contains("--auto"), "{saw}");
    assert!(
        saw.contains("stage=present"),
        "the routine lost its stage: {saw}\n{out}"
    );
    let moved = std::fs::read_dir(&e.state)
        .unwrap()
        .filter_map(Result::ok)
        .any(|d| d.file_name().to_string_lossy().starts_with("stage."));
    assert!(!moved, "no hand-off, so no stage is moved out: {saw}");
}
