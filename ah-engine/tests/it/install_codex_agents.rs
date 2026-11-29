//! `install-codex` installs the AH agents into an isolated Codex home: the files and the `[agents.*]` registrations, the
//! rest of config.toml untouched, a second run changing nothing, and `--uninstall` removing only what it wrote.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::common;

use std::path::Path;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
const SAMPLE: &str = "# my notes\nmodel = \"x\"\n\n[agents]\nmax_threads = 3\n\n[agents.reviewer]\ndescription = \"mine\"\nconfig_file = \"agents/reviewer.toml\"\n\n[projects.\"/a b\"]\ntrust_level = \"trusted\"\n";

fn run(home: &Path, args: &[&str]) -> String {
    let out = Command::new(BIN)
        .args(["install-codex", "--root"])
        .arg(common::plugin_root())
        .args(args)
        .env("HOME", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("AH_ENGINE_DIR", home.join("eng"))
        .env_remove("AH_ENGINE_NOSPAWN")
        .current_dir(home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

#[test]
fn install_adds_the_agents_keeps_the_rest_and_is_idempotent_then_uninstall_removes_only_ours() {
    let tmp = common::TempDir::at(std::env::var_os("AH_ENGINE_IT_ROOT").map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into()).join(format!("ah-icagents-{}", std::process::id())));
    let home = tmp.path().to_path_buf();
    let codex = home.join(".codex");
    std::fs::create_dir_all(codex.join("agents")).unwrap();
    std::fs::write(codex.join("config.toml"), SAMPLE).unwrap();
    std::fs::write(codex.join("agents/mine.toml"), "name = \"mine\"\n").unwrap();

    run(&home, &["--global"]);
    let cfg = std::fs::read_to_string(codex.join("config.toml")).unwrap();
    let doc: toml::Table = toml::from_str(&cfg).unwrap();
    let agents = doc["agents"].as_table().unwrap();
    for k in ["reviewer", "AH-reviewer", "AH-critic", "AH-auditor", "AH-worker", "AH-mechanic", "AH-pr-babysitter"] {
        assert!(agents.contains_key(k), "missing agents.{k}");
    }
    assert_eq!(agents["max_threads"].as_integer(), Some(3));
    assert_eq!(agents["AH-critic"]["config_file"].as_str(), Some("agents/ah-critic.toml"));
    assert!(agents["AH-critic"]["description"].as_str().unwrap().starts_with("Read-only design critic"));
    for a in ["ah-reviewer", "ah-critic", "ah-auditor", "ah-worker", "ah-mechanic", "ah-pr-babysitter"] {
        let shipped = std::fs::read(common::plugin_root().join(format!("codex/agents/{a}.toml"))).unwrap();
        assert_eq!(std::fs::read(codex.join(format!("agents/{a}.toml"))).unwrap(), shipped, "{a} is a byte copy");
    }
    // everything that was there before is still there, byte for byte (the hooks feature is the one expected addition)
    assert!(cfg.starts_with(SAMPLE.trim_end_matches('\n')) || cfg.contains(SAMPLE.trim_end_matches('\n')), "{cfg}");

    let before = (cfg.clone(), names(&codex.join("agents")));
    let baks = names(&codex).into_iter().filter(|n| n.contains(".bak-")).count();
    let again = run(&home, &["--global"]);
    assert_eq!(std::fs::read_to_string(codex.join("config.toml")).unwrap(), before.0);
    assert_eq!(names(&codex.join("agents")), before.1);
    assert_eq!(names(&codex).into_iter().filter(|n| n.contains(".bak-")).count(), baks, "a no-op rewrote a file: {again}");

    run(&home, &["--global", "--uninstall"]);
    let after = std::fs::read_to_string(codex.join("config.toml")).unwrap();
    assert!(!after.contains("anti-hall agents") && !after.contains("AH-critic"), "{after}");
    assert!(after.contains(SAMPLE.trim_end_matches('\n')));
    assert_eq!(names(&codex.join("agents")), vec!["mine.toml".to_string()]);
}
