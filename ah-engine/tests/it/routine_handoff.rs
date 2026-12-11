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

/// A routine run with the real plugin settings, the given state directory and a scratch HOME.
fn routine(lab: &Path, state: &Path, args: &[&str]) -> std::process::Output {
    let home = lab.join("home");
    std::fs::create_dir_all(&home).unwrap();
    crate::common::engine_command(BIN)
        .arg("update")
        .args(args)
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("AH_ENGINE_DIR", state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_DEPLOY_ROOTS", lab.join("no-roots"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn setting(file: &str, key: &str) -> String {
    let text = std::fs::read_to_string(crate::common::plugin_root().join("engine/defaults").join(file)).unwrap();
    let v: toml::Value = toml::from_str(&text).unwrap();
    let (sec, k) = key.split_once('.').unwrap();
    v[sec][k]["value"].as_str().unwrap().to_string()
}

/// The shared update lock (`<state>/<updater.file_lock>`): a changing routine run refuses while another update holds it, changes
/// nothing and leaves the other run's lock alone; a `--lock-held` naming any other directory is refused too.
#[test]
fn a_second_update_is_refused_while_the_update_lock_is_held() {
    let lab = ah_engine::testkit::TempDir::new("routine-lock-busy");
    let state = lab.0.join("state");
    let lock = state.join(setting("engine.toml", "updater.file_lock"));
    std::fs::create_dir_all(&lock).unwrap();
    let from = lab.0.join("build");
    std::fs::create_dir_all(&from).unwrap();
    let out = routine(&lab.0, &state, &["--from-local", from.to_str().unwrap(), "--yes"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "refused: {err}");
    assert!(err.contains("another update is running"), "{err}");
    assert!(lock.is_dir(), "the other run's lock stays");
    let wrong = lab.0.join("not-the-lock");
    std::fs::create_dir_all(&wrong).unwrap();
    let out = routine(&lab.0, &state, &["--from-local", from.to_str().unwrap(), "--yes", "--lock-held", wrong.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(lock.is_dir() && wrong.is_dir(), "a refused run removes nothing");
}

/// A run takes the free lock itself and gives it back at the end, failed or not.
#[test]
fn a_routine_run_takes_the_free_lock_and_releases_it() {
    let lab = ah_engine::testkit::TempDir::new("routine-lock-free");
    let state = lab.0.join("state");
    let lock = state.join(setting("engine.toml", "updater.file_lock"));
    let from = lab.0.join("empty-build");
    std::fs::create_dir_all(&from).unwrap();
    let out = routine(&lab.0, &state, &["--from-local", from.to_str().unwrap(), "--yes"]);
    assert_ne!(out.status.code(), Some(3), "not refused: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!lock.exists(), "the lock was released");
    assert!(!state.join(setting("engine.toml", "update_failure.file")).exists(), "only a hand-off writes the failure record");
}

/// `--handoff --lock-held <lock>`: a failed hand-off records the failure under the stable kind (no run id in it), then releases
/// the updater's stage and the lock; a stage-shaped directory that is not under the state directory is never removed.
#[test]
fn a_failed_handoff_records_the_failure_and_releases_the_stage_and_the_lock() {
    let lab = ah_engine::testkit::TempDir::new("routine-handoff");
    let state = lab.0.join("state");
    let lock = state.join(setting("engine.toml", "updater.file_lock"));
    let stage = state.join(format!("{}4242", setting("routine.toml", "routine.handoff_stage_prefix")));
    std::fs::create_dir_all(&lock).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(stage.join("not-an-engine"), "x").unwrap();
    let out = routine(&lab.0, &state, &["--from-local", stage.to_str().unwrap(), "--yes", "--auto", "--lock-held", lock.to_str().unwrap(), "--handoff"]);
    assert!(!out.status.success(), "an empty stage cannot install");
    let file = state.join(setting("engine.toml", "update_failure.file"));
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(rec["kind"], setting("engine.toml", "update_failure.kind"));
    assert_eq!(rec["count"], 1);
    assert_eq!(rec["phase"], setting("routine.toml", "routine.failure_phase"));
    assert_eq!(rec["state"], setting("routine.toml", "routine.failure_state_unchanged"));
    assert!(rec["next_try_at"].as_u64() > rec["last_at"].as_u64(), "{rec}");
    assert!(!stage.exists(), "the stage was released");
    assert!(!lock.exists(), "the lock was released");
    // a second failed hand-off counts on the same record; a stage outside the state directory stays
    let outside = lab.0.join(format!("{}7", setting("routine.toml", "routine.handoff_stage_prefix")));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&lock).unwrap();
    routine(&lab.0, &state, &["--from-local", outside.to_str().unwrap(), "--yes", "--lock-held", lock.to_str().unwrap(), "--handoff"]);
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(rec["count"], 2);
    assert!(outside.is_dir(), "only the updater's own stage under the state directory is removed");
    assert!(!lock.exists());
}
