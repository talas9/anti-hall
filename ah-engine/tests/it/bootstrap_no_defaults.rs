//! Finding the plugin root must never read a setting: the settings are what it is looking for. A settings read on that path
//! re-enters `defaults::init` and recurses until the stack overflows (`ah-engine version` with an empty HOME and no plugin-root
//! variable aborted that way: `init` -> `locate_root` -> `installed_root` -> `owner_state_dir` -> `passwd_home` -> `defaults::num`
//! -> `init`).
//!
//! The built binary of a test run carries the `test-hooks` feature, whose `owner_state_dir` uses the scratch state directory and
//! never reaches the passwd lookup, so the subprocess `version` test alone cannot see that bug. The probe test runs the real lookup
//! (`account_state_dir`, the shipped `owner_state_dir`) in a child process whose defaults were never loaded, and fails when the lookup
//! loads them.
use std::process::{Command, Stdio};

const PROBE_ENV: &str = "AH_TEST_BOOTSTRAP_PROBE";
const PROBE_DONE: &str = "bootstrap-probe: no defaults read";

#[test]
fn version_answers_with_an_empty_home_and_no_plugin_root() {
    let home = ah_engine::testkit::TempDir::new("bootstrap-version-home");
    // a cleared environment: no plugin-root variable (`bootstrap::ROOT_ENVS`), no `AH_ENGINE_DIR`, no cache under the empty HOME
    let out = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
        .arg("version")
        .env_clear()
        .env("HOME", &home.0)
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "version failed ({:?}): {}", out.status, String::from_utf8_lossy(&out.stderr));
    assert_eq!(stdout.trim(), env!("AH_BUILD_VERSION"), "version printed {stdout:?}");
}

#[test]
fn the_account_state_dir_lookup_reads_no_defaults() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "bootstrap_no_defaults::probe", "--test-threads", "1", "--nocapture"])
        .env(PROBE_ENV, "1")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && all.contains(PROBE_DONE), "the probe failed ({:?}):\n{all}", out.status);
}

/// The child of [`the_account_state_dir_lookup_reads_no_defaults`]: a fresh process, so nothing has loaded the defaults yet.
#[test]
#[ignore = "child process of the_account_state_dir_lookup_reads_no_defaults"]
fn probe() {
    if std::env::var_os(PROBE_ENV).is_none() {
        return;
    }
    assert!(!ah_engine::defaults::is_loaded(), "the probe process loaded the defaults before the lookup");
    let dir = ah_engine::bootstrap::account_state_dir();
    assert!(dir.is_some(), "the user database has no home for this account");
    assert!(!ah_engine::defaults::is_loaded(), "the account state dir lookup read the defaults");
    println!("{PROBE_DONE}");
}
