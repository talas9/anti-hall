//! T-360 (never-stuck engine update), the engine routine's side: the nothing-to-undo rollback answered before the settings load,
//! the shared update lock (`<state>/<updater.file_lock>`), the hand-off release and the failure record.
use std::path::Path;
use std::process::Stdio;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

/// The engine with a cleared environment (no real HOME): `root` as the plugin root and `state` as the state directory.
fn engine(home: &Path, root: &Path, state: &Path, args: &[&str]) -> std::process::Output {
    crate::common::engine_command(BIN)
        .args(args)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("AH_ENGINE_PLUGIN_ROOT", root)
        .env("AH_ENGINE_DIR", state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// `update --rollback --deploy-dir <missing>`: that install never saved its copy, so there is nothing to undo, and the answer is
/// exit 0 even when the plugin root has no settings at all. The control run (a deploy directory that exists) needs the settings
/// and fails with the defaults-unavailable exit in the same environment, which proves the settings really could not load.
#[test]
fn a_rollback_of_a_missing_deploy_dir_succeeds_without_any_plugin_settings() {
    let lab = ah_engine::testkit::TempDir::new("routine-undo-no-root");
    let (home, root, state) = (lab.0.join("home"), lab.0.join("empty-plugin"), lab.0.join("state"));
    for d in [&home, &root, &state] {
        std::fs::create_dir_all(d).unwrap();
    }
    let missing = lab.0.join("never-created");
    let out = engine(&home, &root, &state, &["update", "--rollback", "--deploy-dir", missing.to_str().unwrap(), "--yes"]);
    assert_eq!(out.status.code(), Some(0), "nothing to undo must succeed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!missing.exists(), "the answer created nothing");
    let present = lab.0.join("present");
    std::fs::create_dir_all(&present).unwrap();
    let control = engine(&home, &root, &state, &["update", "--rollback", "--deploy-dir", present.to_str().unwrap(), "--yes"]);
    assert_eq!(control.status.code(), Some(70), "the control must fail on unavailable defaults: {}", String::from_utf8_lossy(&control.stderr));
}

/// The words the early answer matches are the shipped flag values (they cannot be read there: no settings are loaded yet).
#[test]
fn the_early_undo_words_are_the_shipped_flags() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let [verb, rollback, deploy] = ah_engine::operator::routine::undo_words();
    assert_eq!(verb, "update");
    assert_eq!(rollback, ah_engine::defaults::text("routine.flag_rollback"));
    assert_eq!(deploy, ah_engine::defaults::text("routine.flag_deploy"));
    let live: Vec<&str> = ah_engine::defaults::list("updater.live_rollback_cmd");
    assert!(live.contains(&verb) && live.contains(&rollback) && live.contains(&deploy), "the updater's rollback uses these words: {live:?}");
}
