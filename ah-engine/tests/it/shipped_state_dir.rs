//! The positive half of run-time test isolation (#848, design v2 §2.5, gate 7): the binary the integration tests run is the
//! shipped build, so with no AH_ENGINE_DIR it resolves its state directory from HOME and writes its real event log there. A test
//! switch compiled into it (a cargo feature, a `cfg(test)` that leaked) would send the log to a scratch dir instead.
use std::io::Write;
use std::process::Stdio;

#[test]
fn the_binary_under_test_keeps_its_state_under_home() {
    let root = crate::common::TempDir::at(crate::common::testtmp::path(format!("ah-shipped-state-{}", std::process::id())));
    let home = root.path().join("home");
    std::fs::create_dir_all(home.join("proj")).unwrap();
    let mut ch = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
        .arg("hook")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
        .env("AH_ENGINE_NOSPAWN", "1")
        .current_dir(home.join("proj"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let payload =
        serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s", "cwd": home.join("proj"), "tool_name": "Bash", "tool_input": {"command": "ls"}});
    ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "a call with no daemon fails open: {}", String::from_utf8_lossy(&out.stderr));
    let state = home.join(".anti-hall").join("ah-engine");
    let log = state.join("ah-engine.log");
    assert!(
        log.is_file(),
        "the shipped binary wrote no event log under HOME ({}): {:?}",
        log.display(),
        std::fs::read_dir(&state).map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
    );
    assert!(std::fs::read_to_string(&log).unwrap().lines().count() > 0, "the event log under HOME is empty");
}
