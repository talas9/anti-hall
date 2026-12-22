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
    let ah_engine::operator::routine::UndoWords { verb, rollback, deploy } = ah_engine::operator::routine::undo_words();
    assert_eq!(verb, "update");
    assert_eq!(rollback, ah_engine::defaults::text("routine.flag_rollback"));
    assert_eq!(deploy, ah_engine::defaults::text("routine.flag_deploy"));
    let live: Vec<&str> = ah_engine::defaults::list("updater.live_rollback_cmd");
    assert!(live.contains(&verb) && live.contains(&rollback) && live.contains(&deploy), "the updater's rollback uses these words: {live:?}");
    let ah_engine::operator::routine::HandoffWords { handoff, lock_held, from_local, prefix, env_dir, lock_name: lock, holder } =
        ah_engine::operator::routine::handoff_words();
    let t = ah_engine::defaults::text;
    assert_eq!(handoff, t("routine.flag_handoff"));
    assert_eq!(lock_held, t("routine.flag_lock_held"));
    assert_eq!(from_local, t("routine.flag_from_local"));
    assert_eq!(prefix, t("routine.handoff_stage_prefix"));
    assert_eq!(env_dir, t("env.dir"));
    assert_eq!(lock, t("updater.file_lock"));
    assert_eq!(holder, t("routine.lock_token_file"));
    let line = ah_engine::operator::routine::undo_line_words();
    assert!(t("routine.msg_nothing_to_undo").starts_with(&line.replace('-', " ")), "the fallback word is the shipped message's start");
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
    // the updater's holder text: the hand-off takes it over, and still gives the lock back at its end
    std::fs::write(lock.join(setting("routine.toml", "routine.lock_token_file")), "999999 1\n").unwrap();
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
    routine(&lab.0, &state, &["--from-local", outside.to_str().unwrap(), "--yes", "--auto", "--lock-held", lock.to_str().unwrap(), "--handoff"]);
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(rec["count"], 2);
    assert!(outside.is_dir(), "only the updater's own stage under the state directory is removed");
    assert!(!lock.exists());
}

/// The hand-off of a lock and a stage to an engine that cannot load the plugin's settings: nothing can run, but what it was handed
/// is given back from the words alone (the lock it was named with, and only the updater's stage under the state directory), so the
/// next update does not find the lock held. The exit stays the defaults-unavailable one.
#[test]
fn a_handoff_to_an_engine_without_settings_gives_back_the_lock_and_the_stage() {
    let lab = ah_engine::testkit::TempDir::new("routine-handoff-no-root");
    let (home, root, state) = (lab.0.join("home"), lab.0.join("empty-plugin"), lab.0.join("state"));
    let lock = state.join(setting("engine.toml", "updater.file_lock"));
    let stage = state.join(format!("{}77", setting("routine.toml", "routine.handoff_stage_prefix")));
    for d in [&home, &root, &lock, &stage] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(lock.join(setting("routine.toml", "routine.lock_token_file")), "77 1").unwrap();
    std::fs::write(stage.join("ah-engine"), "x").unwrap();
    let args = ["update", "--from-local", stage.to_str().unwrap(), "--yes", "--auto", "--lock-held", lock.to_str().unwrap(), "--handoff"];
    let out = engine(&home, &root, &state, &args);
    assert_eq!(out.status.code(), Some(70), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!lock.exists(), "the lock was given back");
    assert!(!stage.exists(), "the stage was given back");
    // a stage-shaped directory outside the state directory, and a lock that is not the state's, stay
    let outside = lab.0.join(format!("{}78", setting("routine.toml", "routine.handoff_stage_prefix")));
    let other = lab.0.join("other.lock");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let args = ["update", "--from-local", outside.to_str().unwrap(), "--yes", "--lock-held", other.to_str().unwrap(), "--handoff"];
    assert_eq!(engine(&home, &root, &state, &args).status.code(), Some(70));
    assert!(outside.is_dir() && other.is_dir(), "only the updater's own lock and stage are given back");
}

/// The nothing-to-undo answer says so (the words alone without settings), and only for a deploy directory whose parent exists: a
/// path under a missing directory is no install's saved copy, so it is not answered early.
#[test]
fn the_early_nothing_to_undo_answer_is_told_and_needs_an_existing_parent() {
    let lab = ah_engine::testkit::TempDir::new("routine-undo-told");
    let (home, root, state) = (lab.0.join("home"), lab.0.join("empty-plugin"), lab.0.join("state"));
    for d in [&home, &root, &state] {
        std::fs::create_dir_all(d).unwrap();
    }
    let missing = lab.0.join("never-created");
    let out = engine(&home, &root, &state, &["update", "--rollback", "--deploy-dir", missing.to_str().unwrap(), "--yes"]);
    assert_eq!(out.status.code(), Some(0));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("nothing-to-undo") && said.contains(missing.to_str().unwrap()), "{said}");
    let orphan = lab.0.join("no-parent").join("never-created");
    let out = engine(&home, &root, &state, &["update", "--rollback", "--deploy-dir", orphan.to_str().unwrap(), "--yes"]);
    assert_eq!(out.status.code(), Some(70), "not answered early: {}", String::from_utf8_lossy(&out.stderr));
}

/// Only an automatic run writes the failure record (a manual failure must not raise the automatic backoff), and its channel is an
/// update channel: `--channel`, else the configured one, never the build's source.
#[test]
fn only_an_automatic_failure_is_recorded_with_its_update_channel() {
    let lab = ah_engine::testkit::TempDir::new("routine-record-auto");
    let state = lab.0.join("state");
    let lock = state.join(setting("engine.toml", "updater.file_lock"));
    let file = state.join(setting("engine.toml", "update_failure.file"));
    let stage = |n: u32| {
        let s = state.join(format!("{}{n}", setting("routine.toml", "routine.handoff_stage_prefix")));
        std::fs::create_dir_all(&s).unwrap();
        std::fs::create_dir_all(&lock).unwrap();
        s
    };
    let manual = stage(1);
    routine(&lab.0, &state, &["--from-local", manual.to_str().unwrap(), "--yes", "--source", "release", "--lock-held", lock.to_str().unwrap(), "--handoff"]);
    assert!(!file.exists(), "a manual failure writes no record");
    assert!(!lock.exists() && !manual.exists(), "and still gives back the lock and the stage");
    let auto = stage(2);
    routine(
        &lab.0,
        &state,
        &["--from-local", auto.to_str().unwrap(), "--yes", "--auto", "--source", "release", "--lock-held", lock.to_str().unwrap(), "--handoff"],
    );
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(rec["channel"], setting("engine.toml", "updater.default_channel"), "the configured channel (none set: the default)");
    let dev = stage(3);
    let ch = setting("engine.toml", "updater.channel_dev");
    routine(&lab.0, &state, &["--from-local", dev.to_str().unwrap(), "--yes", "--auto", "--channel", &ch, "--lock-held", lock.to_str().unwrap(), "--handoff"]);
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(rec["channel"], ch.as_str());
    assert_eq!(rec["count"], 2);
}

/// A routine that takes the free lock writes its holder text into it, and an automatic run that took it itself (an updater that
/// detaches without a hand-off) records its failure too.
#[test]
fn an_automatic_run_that_took_the_lock_itself_records_its_failure() {
    let lab = ah_engine::testkit::TempDir::new("routine-record-own");
    let state = lab.0.join("state");
    let from = lab.0.join("empty-build");
    std::fs::create_dir_all(&from).unwrap();
    let out = routine(&lab.0, &state, &["--from-local", from.to_str().unwrap(), "--yes", "--auto"]);
    assert!(!out.status.success());
    assert!(state.join(setting("engine.toml", "update_failure.file")).is_file(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!state.join(setting("engine.toml", "updater.file_lock")).exists(), "the lock was given back");
}

/// The updater gates the routine's flags on the engine's feature words: this build advertises the hand-off (with `--channel`) and
/// the exact-version downgrade allowance.
#[test]
fn the_engine_advertises_the_routine_feature_words() {
    let lab = ah_engine::testkit::TempDir::new("routine-features");
    let (home, state) = (lab.0.join("home"), lab.0.join("state"));
    let out = engine(&home, &crate::common::plugin_root(), &state, &["version", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let features: Vec<&str> = v["features"].as_array().unwrap().iter().filter_map(|f| f.as_str()).collect();
    assert!(features.contains(&"routine_handoff") && features.contains(&"routine_allow_downgrade"), "{features:?}");
}

pub(super) fn legacy_scratch_proof(state: &Path) -> String {
    let lock = state.join(setting("engine.toml", "updater.file_lock"));
    setting("routine.toml", "routine.msg_lock_legacy_scratch").replace("{lock}", &lock.display().to_string())
}

/// The legacy shell updater (`ah-update.sh`) takes `<state>/update.lock` and makes `<state>/update.tmp.<its pid>` under it, then runs the
/// routine as its child: that scratch directory (and only one made under the lock) is its proof of holding the lock (#1423, #1428).
/// `legacy` is the shell steps before the engine call; `$1` is the state directory, `$2` the engine, `$3` an empty build dir.
fn legacy_updater(lab: &Path, steps: &str) -> (i32, String) {
    let state = lab.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let from = lab.join("empty-build");
    std::fs::create_dir_all(&from).unwrap();
    let home = lab.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // the engine is a CHILD of the shell, as the script's bounded runner makes it: its parent pid is the one the scratch name carries
    let script = format!("{steps}\n\"$2\" update --from-local \"$3\" --yes\necho \"rc=$?\"");
    let out = crate::common::engine_command("sh")
        .args(["-c", &script, "legacy-updater"])
        .arg(&state)
        .arg(BIN)
        .arg(&from)
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .env("AH_ENGINE_DIR", &state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_DEPLOY_ROOTS", lab.join("no-roots"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let rc = all.lines().find_map(|l| l.strip_prefix("rc=")).and_then(|c| c.trim().parse().ok()).unwrap_or(-1);
    (rc, all)
}

#[test]
fn a_legacy_shell_updater_holds_the_lock_only_with_a_scratch_directory_made_under_it() {
    let lock = setting("engine.toml", "updater.file_lock");
    let tmp = setting("engine.toml", "updater.tmp_prefix");
    // the lock first, then the scratch directory: the script's own order
    let lab = ah_engine::testkit::TempDir::new("legacy-lock-ok");
    let (rc, out) = legacy_updater(&lab.0, &format!("mkdir \"$1/{lock}\" && sleep 0.05 && mkdir \"$1/{tmp}$$\""));
    assert!(rc >= 0 && rc != 3 && out.contains(&legacy_scratch_proof(&lab.0.join("state"))), "expected scratch proof: {out}");
    assert!(!out.contains("another update is running"), "{out}");
    // a second updater took the first one's lock as stale: the first one's scratch directory predates the new lock, and its late
    // writes into it move the directory's modification time past the lock's, which is no proof
    let lab = ah_engine::testkit::TempDir::new("legacy-lock-taken-over");
    let steps = format!("mkdir -p \"$1\" && mkdir \"$1/{tmp}$$\" && sleep 0.1 && mkdir \"$1/{lock}\" && sleep 0.1 && echo late > \"$1/{tmp}$$/late.out\"");
    let (rc, out) = legacy_updater(&lab.0, &steps);
    let born = std::fs::metadata(lab.0.join("state")).and_then(|m| m.created()).is_ok();
    if born {
        assert_eq!(rc, 3, "a scratch directory made before the lock proves nothing: {out}");
        assert!(out.contains("another update is running"), "{out}");
    } else {
        // Without birth times the documented mtime fallback cannot distinguish a late write from a new scratch directory.
        assert!(out.contains(&legacy_scratch_proof(&lab.0.join("state"))), "expected mtime fallback: {out}");
    }
}
