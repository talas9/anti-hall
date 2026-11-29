//! The settings CLI reads and writes the settings the engine itself reads from `settings.json` (afk.*, handover.*, the task window)
//! though the Node schema does not list them: each is built from its plugin defaults descriptor. Isolated HOME, so the real store is
//! never touched.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::process::Command;

fn engine(home: &std::path::Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ah-engine"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
        .env("AH_ENGINE_DIR", home.join("state"))
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

#[test]
fn afk_handover_and_task_window_keys_round_trip_through_the_cli() {
    let d = crate::common::TempDir::at(crate::common::testtmp::path(format!("ah-settings-desc-{}", std::process::id())));
    let home = d.join("home");
    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
    for (key, default, set) in [
        ("afk.idleMinutes", "20", "33"),
        ("guards.taskWindowSize", "5", "7"),
        ("guards.taskWindowBlockedKeep", "2", "4"),
        ("handover.taskListBudget", "12", "15"),
        ("afk.enabled", "true", "false"),
    ] {
        let (code, out) = engine(&home, &["settings", "get", key]);
        assert!(code == 0 && !out.contains("nknown") && out.contains(&format!("= {default} ")), "{key} get: {out}");
        let (code, out) = engine(&home, &["settings", "set", key, set]);
        assert_eq!(code, 0, "{key} set: {out}");
        let (_, out) = engine(&home, &["settings", "get", key]);
        assert!(out.contains(&format!("= {set} ")) && out.contains("file"), "{key} after set: {out}");
        let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(home.join(".anti-hall/settings.json")).unwrap()).unwrap();
        let (sec, k) = key.split_once('.').unwrap();
        assert!(stored[sec][k].to_string().trim_matches('"') == set, "{key} is stored where the engine reads it: {stored}");
        let (code, _) = engine(&home, &["settings", "reset", key]);
        assert_eq!(code, 0, "{key} reset");
    }
    // a bad value is refused by the descriptor's type, not reported as an unknown setting
    let (code, out) = engine(&home, &["settings", "set", "afk.idleMinutes", "abc"]);
    assert!(code != 0 && !out.contains("nknown setting"), "{out}");
}

#[test]
fn safety_descriptors_need_confirmation_and_fractions_are_refused() {
    let d = crate::common::TempDir::at(crate::common::testtmp::path(format!("ah-settings-lock-{}", std::process::id())));
    let home = d.join("home");
    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
    for key in ["guards.gitCommitAudit", "guards.gitCommitExpansionCheck", "guards.transcriptProtect"] {
        let (code, out) = engine(&home, &["settings", "set", key, "false"]);
        assert!(code != 0 || out.to_lowercase().contains("confirm"), "{key} must be refused without --confirmed: {out}");
        let (_, got) = engine(&home, &["settings", "get", key]);
        assert!(got.contains("= true "), "{key} unchanged after the refusal: {got}");
        let (code, out) = engine(&home, &["settings", "set", key, "false", "--confirmed"]);
        assert_eq!(code, 0, "{key} with --confirmed: {out}");
        let (_, got) = engine(&home, &["settings", "get", key]);
        assert!(got.contains("= false "), "{key} after --confirmed: {got}");
    }
    let (code, out) = engine(&home, &["settings", "set", "afk.idleMinutes", "20.5"]);
    assert!(code != 0, "a fractional minute count is refused: {out}");
}
