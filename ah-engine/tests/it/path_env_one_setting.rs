//! One PATH variable: the child gate's own search (script), the harness op's CLI lookup and the script host's direct exec all read the
//! variable named by `devswarm_act.hc_guard_path_env`, so a configured name is honoured identically by all three (and the shipped
//! `PATH` is never consulted then). The settings overlay is process-global: each test sets it up itself, so run them under nextest (one process per test).

use ah_engine::reqenv::RequestEnv;
use serde_json::json;
use std::path::PathBuf;

const VAR: &str = "ANTIHALL_TEST_BIN_PATH"; // a name the request environment lets through

fn world(tag: &str) -> PathBuf {
    let home = ah_engine::tmpsweep::scratch("ah-pathenv-", tag); // removed when the test process exits
    std::fs::create_dir_all(home.join(".anti-hall/devswarm/workspaces")).unwrap();
    std::fs::write(home.join(".anti-hall/devswarm/workspaces/b-1.json"), "{}").unwrap();
    home
}

/// A directory holding a `hivecontrol` that prints a count of `n`.
fn stub(home: &std::path::Path, tag: &str, n: u32) -> String {
    let dir = home.join(format!("stub-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("hivecontrol");
    std::fs::write(&f, format!("#!/bin/sh\nprintf '{{\"count\":{n}}}'\n")).unwrap();
    std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    dir.to_string_lossy().into_owned()
}

/// The child gate's Stop, `fixture` loaded after the shipped library; the verdict is what the native probe made of the CLI it found.
fn verdict(home: &std::path::Path, fixture: &str, vars: &[(&str, &str)]) -> &'static str {
    let lib = home.join(".anti-hall/logic/lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("99-runtime-fixture.js"), fixture).unwrap();
    let mut pairs = vec![("HOME", home.to_str().unwrap()), ("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_AI_AGENT", "claude")];
    pairs.extend_from_slice(vars);
    let env = RequestEnv::from_pairs(pairs.into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>());
    let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":home});
    let out = format!("{:?}", ah_engine::script::run_forced("devswarm-child-gate", &p, &json!({}), "Stop", &env));
    let full = std::fs::read_to_string(home.join(".anti-hall/block-details/devswarm-child-gate-parent.md")).unwrap_or_default();
    std::fs::remove_file(home.join(".anti-hall/block-details/devswarm-child-gate-parent.md")).ok();
    if full.contains("unpulled/unread parent message(s)") {
        "unread"
    } else if full.contains("NATIVE unread count is UNKNOWN") {
        "unknown"
    } else {
        assert!(out.contains("decision\\\":\\\"block"), "the gate still blocks on the missing report: {out}");
        "none"
    }
}

const CHILD: &str = "ANTIHALL_TEST_PATHENV_CHILD";

/// The owner's config.toml names the variable: the effective value `defaults::*` answers (the harness, the direct exec) and the layered
/// read a script does (`ah.cfgLive`, the child gate's search) both come from it. Runs in the child only; its env came from `isolated`.
fn configure() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    ah_engine::cfgstore::install_process_overlay();
    assert_eq!(ah_engine::defaults::text("devswarm_act.hc_guard_path_env"), VAR, "the configured name is the effective value");
}

/// Re-runs test `name` in a child process whose HOME / AH_ENGINE_DIR / config env var are set on the child alone, so the shared `it`
/// binary's other tests never see them. In the child (marker set) it runs `body` directly.
fn isolated(name: &str, body: fn()) {
    if std::env::var_os(CHILD).is_some() {
        return body();
    }
    let dir = ah_engine::tmpsweep::scratch("ah-pathenv-", name);
    let toml = dir.join("config.toml");
    std::fs::write(&toml, format!("[devswarm_act]\nhc_guard_path_env = \"{VAR}\"\n")).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&format!("path_env_one_setting::{name}"), "--exact", "--test-threads=1", "--nocapture"])
        .env(CHILD, "1")
        .env("HOME", &dir)
        .env("AH_ENGINE_DIR", dir.join("state"))
        .env(ah_engine::defaults::env_name("config"), &toml)
        .output()
        .unwrap();
    assert!(out.status.success(), "child {name} failed:\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_configured_path_variable_is_the_one_all_three_lookups_read() {
    isolated("a_configured_path_variable_is_the_one_all_three_lookups_read", || {
    configure();
    // `harness` is the op path (the script's search, then the harness resolver); `direct` forces the script host's own exec
    for (name, fixture) in [("harness", ""), ("direct", "ah.harness.name = function () { return null; };\n")] {
        let home = world(name);
        let (with_cli, empty) = (stub(&home, "cli", 3), home.join("stub-empty"));
        std::fs::create_dir_all(&empty).unwrap();
        let empty = empty.to_string_lossy().into_owned();
        assert_eq!(verdict(&home, fixture, &[("PATH", &empty), (VAR, &with_cli)]), "unread", "{name}: the CLI only the configured variable reaches runs");
        assert_eq!(verdict(&home, fixture, &[("PATH", &with_cli), (VAR, &empty)]), "none", "{name}: PATH is not consulted once another variable is configured");
    }
    });
}

#[test]
fn the_override_is_for_the_probe_only_so_another_exec_still_resolves_through_path() {
    isolated("the_override_is_for_the_probe_only_so_another_exec_still_resolves_through_path", || {
    configure();
    let home = world("nonprobe");
    let with_cli = stub(&home, "cli", 0);
    // the probe's own call also runs `git` (not the probe) and reports 3 only when git ran: PATH holds git alone, the override variable holds the probe alone
    let fx = "ah.harness.name = function () { return null; };\nvar realExec = ah.exec;\nah.exec = function (prog, args, o) { var g = realExec('git', ['--version'], o); return { status: 0, stdout: g !== null && g.status === 0 ? '{\"count\":3}' : '{\"count\":0}', stderr: '', truncated: false }; };\n";
    assert_eq!(verdict(&home, fx, &[("PATH", "/usr/bin:/bin"), (VAR, &with_cli)]), "unread", "git resolves through PATH, not the hivecontrol-only override");
    });
}
