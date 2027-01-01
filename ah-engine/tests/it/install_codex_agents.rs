//! `install-codex` installs the AH agents into an isolated Codex home: the files and the `[agents.*]` registrations, the
//! rest of config.toml untouched, a second run changing nothing, and `--uninstall` removing only what it wrote.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::common;

use std::path::Path;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
const SAMPLE: &str = "# my notes\nmodel = \"x\"\n\n[agents]\nmax_threads = 3\n\n[agents.reviewer]\ndescription = \"mine\"\nconfig_file = \"agents/reviewer.toml\"\n\n[projects.\"/a b\"]\ntrust_level = \"trusted\"\n";

fn run(home: &Path, args: &[&str]) -> String {
    let mut c = crate::common::engine_command(BIN);
    c.args(["install-codex", "--root"])
        .arg(common::plugin_root())
        .args(args)
        .env("HOME", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("AH_ENGINE_DIR", home.join("eng"))
        .current_dir(home);
    // the owner's terminal run: `--root` and the home working directory are owner-only forms for an agent (roles.agent_owner_forms)
    let out = crate::common::human_output(&c);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    v.sort();
    v
}

#[test]
fn install_adds_the_agents_keeps_the_rest_and_is_idempotent_then_uninstall_removes_only_ours() {
    let tmp = common::TempDir::at(
        std::env::var_os("AH_ENGINE_IT_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "/tmp".into())
            .join(format!("ah-icagents-{}", std::process::id())),
    );
    let home = tmp.path().to_path_buf();
    let codex = home.join(".codex");
    std::fs::create_dir_all(codex.join("agents")).unwrap();
    std::fs::write(codex.join("config.toml"), SAMPLE).unwrap();
    std::fs::write(codex.join("agents/mine.toml"), "name = \"mine\"\n").unwrap();

    run(&home, &["--global"]);
    let cfg = std::fs::read_to_string(codex.join("config.toml")).unwrap();
    let doc: toml::Table = toml::from_str(&cfg).unwrap();
    let agents = doc["agents"].as_table().unwrap();
    for k in [
        "reviewer",
        "AH-reviewer",
        "AH-critic",
        "AH-auditor",
        "AH-worker",
        "AH-mechanic",
        "AH-pr-babysitter",
        "AH-investigator",
        "AH-deployer",
        "AH-reader",
        "AH-verifier",
        "AH-shipper",
    ] {
        assert!(agents.contains_key(k), "missing agents.{k}");
    }
    assert_eq!(agents["max_threads"].as_integer(), Some(3));
    assert_eq!(agents["AH-critic"]["config_file"].as_str(), Some("agents/ah-critic.toml"));
    assert!(agents["AH-critic"]["description"].as_str().unwrap().starts_with("Read-only design critic"));
    for a in [
        "ah-reviewer",
        "ah-critic",
        "ah-auditor",
        "ah-worker",
        "ah-mechanic",
        "ah-pr-babysitter",
        "ah-investigator",
        "ah-deployer",
        "ah-reader",
        "ah-verifier",
        "ah-shipper",
    ] {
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

fn run_raw(home: &Path, args: &[&str]) -> std::process::Output {
    let mut c = crate::common::engine_command(BIN);
    c.args(["install-codex", "--root"]).arg(common::plugin_root()).args(args).env("HOME", home).env("AH_ENGINE_DIR", home.join("eng")).current_dir(home);
    crate::common::human_output(&c)
}

fn setup(tag: &str, config: &[u8]) -> (common::TempDir, std::path::PathBuf) {
    let root = std::env::var_os("AH_ENGINE_IT_ROOT").map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into());
    let tmp = common::TempDir::at(root.join(format!("ah-ica-{tag}-{}", std::process::id())));
    let codex = tmp.path().join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(codex.join("config.toml"), config).unwrap();
    (tmp, codex)
}

/// A config that already enables hooks, so the only change install makes is the agent region.
fn round_trip(tag: &str, config: &[u8]) {
    let (tmp, codex) = setup(tag, config);
    run(tmp.path(), &["--global"]);
    let installed = std::fs::read(codex.join("config.toml")).unwrap();
    assert_ne!(installed, config, "{tag}: install changed nothing");
    run(tmp.path(), &["--global", "--uninstall"]);
    assert_eq!(std::fs::read(codex.join("config.toml")).unwrap(), config, "{tag}: uninstall did not restore the bytes");
}

#[test]
fn uninstall_gives_back_the_original_bytes_without_a_trailing_newline_and_with_crlf() {
    round_trip("nonl", b"[features]\nhooks = true\n\n[agents.reviewer]\ndescription = \"mine\"\nconfig_file = \"agents/reviewer.toml\"");
    round_trip("crlf", b"[features]\r\nhooks = true\r\n\r\n[agents.reviewer]\r\ndescription = \"mine\"\r\nconfig_file = \"agents/reviewer.toml\"\r\n");
    round_trip("blank", b"[features]\nhooks = true\n\n\n");
    let (tmp, codex) = setup("crlf-region", b"[features]\r\nhooks = true\r\n");
    run(tmp.path(), &["--global"]);
    let cfg = std::fs::read_to_string(codex.join("config.toml")).unwrap();
    assert!(!cfg.replace("\r\n", "").contains('\n'), "the region must use the file's CRLF line ends");
}

#[test]
fn a_broken_marker_pair_is_an_error_that_changes_nothing() {
    let begin = ah_engine::defaults::text("codex_install.agents_begin");
    let end = ah_engine::defaults::text("codex_install.agents_end");
    let lone = format!("[features]\nhooks = true\n{begin}\nmy own text between\n");
    let twice = format!("[features]\nhooks = true\n{begin}\na\n{end}\nmine\n{begin}\nb\n{end}\n");
    let swapped = format!("[features]\nhooks = true\n{end}\nmine\n{begin}\n");
    for (tag, cfg) in [("lone", lone), ("twice", twice), ("swapped", swapped)] {
        for args in [&["--global"][..], &["--global", "--uninstall"][..]] {
            let (tmp, codex) = setup(tag, cfg.as_bytes());
            let hooks = b"{\"hooks\":{\"Stop\":[]}}\n";
            std::fs::write(codex.join("hooks.json"), hooks).unwrap();
            let out = run_raw(tmp.path(), args);
            assert!(!out.status.success(), "{tag} {args:?} should fail");
            assert!(String::from_utf8_lossy(&out.stderr).contains("markers do not pair up"), "{tag}: {}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(std::fs::read_to_string(codex.join("config.toml")).unwrap(), cfg, "{tag} {args:?}: config touched");
            assert_eq!(std::fs::read(codex.join("hooks.json")).unwrap(), hooks, "{tag} {args:?}: hooks.json touched");
            assert!(!codex.join("agents").exists(), "{tag} {args:?}: files were copied");
        }
    }
}

#[test]
fn an_agent_table_outside_the_region_fails_before_any_file_is_copied() {
    let cfg = "[features]\nhooks = true\n\n[agents.AH-critic]\ndescription = \"mine\"\nconfig_file = \"x.toml\"\n";
    let (tmp, codex) = setup("dup", cfg.as_bytes());
    let hooks = b"{\"hooks\":{\"Stop\":[]}}\n";
    std::fs::write(codex.join("hooks.json"), hooks).unwrap();
    let out = run_raw(tmp.path(), &["--global"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("[agents.AH-*]"));
    assert_eq!(std::fs::read_to_string(codex.join("config.toml")).unwrap(), cfg);
    assert_eq!(std::fs::read(codex.join("hooks.json")).unwrap(), hooks, "hooks.json touched");
    assert!(!codex.join("agents").exists());
}

#[test]
fn uninstall_removes_only_the_shipped_names() {
    let (tmp, codex) = setup("exact", b"[features]\nhooks = true\n");
    run(tmp.path(), &["--global"]);
    std::fs::write(codex.join("agents/ah-mine.toml"), "# anti-hall agent: faked\nname = \"x\"\n").unwrap();
    run(tmp.path(), &["--global", "--uninstall"]);
    assert_eq!(names(&codex.join("agents")), vec!["ah-mine.toml".to_string()]);
}

/// #1282: `install-codex` brings the install record in step with the ONE source of truth, the root the host's own global hooks file
/// runs hooks from (`bootstrap::recorded_root`): a dry run records nothing, a global install records the root it just wrote into the global hooks, and a planted root is replaced by it.
#[test]
fn install_records_only_the_live_hook_root() {
    let rec = |home: &Path| home.join("eng").join(ah_engine::bootstrap::INSTALL_FILE);
    let root_of = |home: &Path| -> Option<std::path::PathBuf> {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(rec(home)).ok()?).ok()?;
        std::fs::canonicalize(v[ah_engine::bootstrap::INSTALL_ROOT_FIELD].as_str()?).ok()
    };
    let (tmp, _) = setup("rec-dry", b"[features]\nhooks = true\n");
    run(tmp.path(), &["--global", "--dry-run"]);
    assert!(!rec(tmp.path()).exists(), "a dry run records nothing");
    let (tmp, _) = setup("rec-global", b"[features]\nhooks = true\n");
    let planted = tmp.path().join("planted-plugin");
    std::fs::create_dir_all(planted.join(ah_engine::bootstrap::DEFAULTS_DIR)).unwrap();
    std::fs::write(ah_engine::bootstrap::index_path(&planted), "").unwrap();
    let text = serde_json::json!({ ah_engine::bootstrap::INSTALL_ROOT_FIELD: planted.display().to_string(), "source": "release" }).to_string();
    std::fs::create_dir_all(tmp.path().join("eng")).unwrap();
    std::fs::write(rec(tmp.path()), &text).unwrap();
    run(tmp.path(), &["--global"]);
    assert_eq!(root_of(tmp.path()), std::fs::canonicalize(common::plugin_root()).ok(), "the live hook root replaces a planted one");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(rec(tmp.path())).unwrap()).unwrap();
    assert_eq!(v["source"], "release", "the other fields stay");
    assert_eq!(
        v[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD].as_str(),
        ah_engine::bootstrap::manifest_pin(&common::plugin_root()).as_deref(),
        "the manifest pin of the recorded root is written"
    );
}

/// #1272: only the owner's `--global` form records the plugin root; a project-scope install (the working directory's `.codex`) writes no
/// record, whether or not one exists, and leaves a planted one as it is.
#[test]
fn a_project_scope_install_writes_no_record() {
    let rec = |home: &Path| home.join("eng").join(ah_engine::bootstrap::INSTALL_FILE);
    let (tmp, _) = setup("rec-project", b"[features]\nhooks = true\n");
    run(tmp.path(), &[]);
    assert!(tmp.path().join(".codex/hooks.json").exists(), "the project install ran");
    assert!(!rec(tmp.path()).exists(), "a project-scope install writes no record");
    let planted = r#"{"plugin_root":"/nowhere","source":"release"}"#;
    std::fs::create_dir_all(tmp.path().join("eng")).unwrap();
    std::fs::write(rec(tmp.path()), planted).unwrap();
    run(tmp.path(), &[]);
    assert_eq!(std::fs::read_to_string(rec(tmp.path())).unwrap(), planted, "and leaves an existing record as it is");
}

/// T-1256: the reading seats run on the fast model of this machine's own catalogue; every other agent stays a byte copy, and without a
/// usable catalogue nothing is guessed.
#[test]
fn the_cheap_seats_get_the_fast_model_of_the_catalogue() {
    let tmp = common::TempDir::at(
        std::env::var_os("AH_ENGINE_IT_ROOT").map(std::path::PathBuf::from).unwrap_or_else(|| "/tmp".into()).join(format!("ah-icmodel-{}", std::process::id())),
    );
    let home = tmp.path().to_path_buf();
    let codex = home.join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    let agent = |n: &str| std::fs::read_to_string(codex.join(format!("agents/{n}.toml"))).unwrap();
    let model = |n: &str| toml::from_str::<toml::Table>(&agent(n)).unwrap().get("model").and_then(|m| m.as_str()).map(String::from);
    let catalogue = |models: &str| std::fs::write(codex.join("models_cache.json"), format!("{{\"models\":[{models}]}}")).unwrap();
    let row = |slug: &str, priority: u32, visibility: &str, text: &str| {
        format!("{{\"slug\":\"{slug}\",\"priority\":{priority},\"visibility\":\"{visibility}\",\"description\":\"{text}\"}}")
    };

    run(&home, &["--global"]);
    assert_eq!(model("ah-reader"), None, "no catalogue: no model is guessed");
    catalogue(
        &[
            row("big", 1, "list", "Our most capable model."),
            row("old-small", 9, "list", "Fast and affordable model."),
            row("hidden", 2, "hide", "Fast and affordable model."),
            row("new-small", 4, "list", "Fast and affordable model for everyday tasks."),
        ]
        .join(","),
    );
    run(&home, &["--global"]);
    for n in ["ah-reader", "ah-verifier"] {
        assert_eq!(model(n).as_deref(), Some("new-small"), "{n}");
    }
    for n in ["ah-reviewer", "ah-investigator", "ah-worker"] {
        assert_eq!(agent(n), std::fs::read_to_string(common::plugin_root().join(format!("codex/agents/{n}.toml"))).unwrap(), "{n} is a byte copy");
    }
    let once = agent("ah-reader");
    run(&home, &["--global"]);
    assert_eq!(agent("ah-reader"), once, "a second run changes nothing");
    run(&home, &["--global", "--uninstall"]);
    assert!(!codex.join("agents/ah-reader.toml").exists());
}
