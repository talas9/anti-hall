//! The edge-case table of THIN-LAUNCHER.md, one test per row (scenario -> behaviour). The test name is the row's key.

mod common;

use common::*;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::time::Duration;

const PAYLOAD: &[u8] = b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\"}";

fn engine(env: &Env, body: &str) -> std::path::PathBuf {
    let args = env.path("args");
    env.script(
        "engine.sh",
        &format!(
            "echo \"$*\" >>{}\ncat >{}\n{body}",
            args.display(),
            env.path("payload").display()
        ),
    )
}

/// A guard-event engine that records start requests and stays cold (never makes a socket).
fn cold_engine(env: &Env) -> std::path::PathBuf {
    env.script(
        "cold.sh",
        &format!(
            "cat >/dev/null\ncase \"$*\" in *ColdStartKick*) echo kick >>{}; exit 0;; esac\nexit 0",
            env.path("kicks").display()
        ),
    )
}

fn quick_cold(env: &Env) {
    std::fs::create_dir_all(&env.state).unwrap();
    env.set("client.cold_guard_wait_ms", "2500");
    env.set("client.cold_guard_poll_ms", "50");
}

// ---- the engine binary ----------------------------------------------------------------------------------------------------

#[test]
fn engine_missing_passes_through_logs_and_tells_the_session_once() {
    let env = Env::new("e-missing");
    let o = env.run("PreToolUse", PAYLOAD, None, &[]);
    assert_eq!((o.code, o.out.len()), (0, 0), "{}", o.err);
    assert!(env.log().contains("engine_missing"), "{}", env.log());
    // #229: an unreachable engine is never silent: the session hears it once (the C9 notice), the call still passes through
    assert!(
        o.err.contains("did not answer this PreToolUse call")
            && o.err.contains("went through unchecked"),
        "{}",
        o.err
    );
    let again = env.run("PreToolUse", PAYLOAD, None, &[]);
    assert_eq!(again.code, 0);
    assert!(
        again.err.is_empty(),
        "the same session is told once: {}",
        again.err
    );
}

#[test]
fn a_fresh_daemon_down_marker_passes_through_and_tells_the_session_once() {
    let env = Env::new("e-down-marker");
    let p = engine(&env, "echo should-not-run");
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.down.until"), until.to_string()).unwrap();
    let o = env.run("PreToolUse", PAYLOAD, Some(&p), &[]);
    assert_eq!((o.code, o.out.len()), (0, 0), "{}", o.err);
    assert!(
        o.err.contains("did not answer this PreToolUse call")
            && o.err.contains("went through unchecked"),
        "{}",
        o.err
    );
    let again = env.run("PreToolUse", PAYLOAD, Some(&p), &[]);
    assert!(
        again.err.is_empty(),
        "the same session is told once: {}",
        again.err
    );
}

/// A crash-loop pause holds risky calls for its whole length: the call that trips the latch also leaves a short down marker (the
/// daemon is gone), and the launcher must not pass the retry on that marker alone. It goes on to the engine, whose client holds it.
#[test]
fn a_down_marker_beside_a_crash_loop_pause_still_asks_the_engine() {
    let env = Env::new("e-down-crashloop");
    let p = engine(&env, "exit 2");
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.down.until"), until.to_string()).unwrap();
    std::fs::write(env.state.join("crashloop.until"), until.to_string()).unwrap();
    let o = env.run("PreToolUse", PAYLOAD, Some(&p), &[]);
    assert_eq!(
        o.code, 2,
        "the retry reaches the engine, which holds it: {}",
        o.err
    );
    assert!(env.path("args").exists(), "the engine ran: {}", o.err);
}

#[test]
fn a_slow_marker_beside_a_crash_loop_pause_still_asks_the_engine() {
    let env = Env::new("e-slow-crashloop");
    env.set("client.risky_wait_ms", "0");
    let p = engine(&env, "exit 2");
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    std::fs::create_dir_all(&env.state).unwrap();
    for marker in ["daemon.slow.until", "crashloop.until"] {
        std::fs::write(env.state.join(marker), until.to_string()).unwrap();
    }
    let o = env.run("PreToolUse", PAYLOAD, Some(&p), &[]);
    assert!(
        env.path("args").exists(),
        "the engine must decide: {}",
        o.err
    );
    assert_eq!(o.code, 2, "{}", o.err);
}

/// #901: the slow-streak marker (a loaded daemon) skips the engine as the down marker does, but a force push is held with the
/// reason and retry hint (dispatch.capacity_hold) and counted; a read passes. The down marker (really down) still passes the push.
#[test]
fn a_fresh_slow_marker_holds_a_force_push_and_passes_a_read() {
    const PUSH: &[u8] = b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"cd /x && git push --force origin main\"}}";
    const READ: &[u8] = b"{\"session_id\":\"s-2\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"grep -rn 'git push --force' .\"}}";
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    let env = Env::new("e-slow-marker");
    env.set("client.risky_wait_ms", "0"); // 0 = held on the marker alone, the engine never asked
    let p = engine(&env, "echo should-not-run");
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    let o = env.run("PreToolUse", PUSH, Some(&p), &[]);
    assert_eq!(
        o.code, 2,
        "a force push in the slow window is held: {}",
        o.err
    );
    assert!(
        o.err.contains("too risky") && o.err.contains("git-push"),
        "{}",
        o.err
    );
    assert!(o.out.is_empty(), "the engine is skipped");
    let o = env.run("PreToolUse", READ, Some(&p), &[]);
    assert_eq!(
        (o.code, o.out.len()),
        (0, 0),
        "a read that names the words passes: {}",
        o.err
    );
    let env = Env::new("e-down-push");
    let p = engine(&env, "echo should-not-run");
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.down.until"), until.to_string()).unwrap();
    let o = env.run("PreToolUse", PUSH, Some(&p), &[]);
    assert_eq!(
        o.code, 0,
        "a really-down daemon passes the call (C9): {}",
        o.err
    );
}

/// T-102: with `client.risky_wait_ms` above 0 a force push in the slow window is not held on the marker alone: the engine is asked
/// (its client waits for a real verdict) and its answer stands; a read still passes without asking the engine. The peek that decides
/// this counts nothing.
#[test]
fn a_slow_marker_asks_the_engine_about_a_risky_call_and_passes_a_read_without_it() {
    const PUSH: &[u8] = b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"cd /x && git push --force origin main\"}}";
    const READ: &[u8] = b"{\"session_id\":\"s-2\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"git status\"}}";
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    let env = Env::new("e-slow-ask");
    quick_cold(&env);
    let p = engine(&env, "echo verdict");
    std::fs::create_dir_all(&env.state).unwrap();
    let _daemon = UnixListener::bind(env.state.join("e.sock")).unwrap(); // a daemon is there: the engine is the one that answers
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    let o = env.run("PreToolUse", PUSH, Some(&p), &[]);
    assert_eq!(o.code, 0, "the engine's verdict stands: {}", o.err);
    assert!(
        String::from_utf8_lossy(&o.out).contains("verdict"),
        "the engine was asked: {}",
        o.err
    );
    assert!(
        !env.log().contains("capacity_hold"),
        "the peek counted or logged a hold: {}",
        env.log()
    );
    let o = env.run("PreToolUse", READ, Some(&p), &[]);
    assert_eq!(
        (o.code, o.out.len()),
        (0, 0),
        "a read passes without the engine: {}",
        o.err
    );
}

/// T-102: a risky call in the slow window whose engine gives no verdict in time is still held.
#[test]
fn a_slow_marker_with_a_silent_engine_still_holds_a_risky_call() {
    const PUSH: &[u8] = b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"cd /x && git push --force origin main\"}}";
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 60_000;
    let env = Env::new("e-slow-silent");
    quick_cold(&env);
    let _daemon = UnixListener::bind(env.state.join("e.sock")).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    let e = engine(&env, "exec sleep 60");
    let o = env.run(
        "PreToolUse",
        PUSH,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "800")],
    );
    assert_eq!(o.code, 2, "no verdict: held: {}", o.err);
    assert!(o.err.contains("too risky"), "{}", o.err);
}

/// #901/#904: the launcher's own matcher (ASCII on bytes) runs the shared corpus the engine runs
/// (ah-engine/tests/fixtures/capacity_hold_corpus.txt): in the slow window every risky spelling is held (exit 2), every plain read
/// passes (exit 0). A held case that passes is a fail-open.
#[test]
fn the_capacity_hold_corpus_is_held_and_passed_by_the_launcher_too() {
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 600_000;
    let env = Env::new("e-slow-corpus");
    env.set("client.risky_wait_ms", "0");
    let p = engine(&env, "echo should-not-run");
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    const FIX: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ah-engine/tests/fixtures/capacity_scripts"
    );
    let (mut held, mut passed) = (0, 0);
    for (i, line) in include_str!("../../ah-engine/tests/fixtures/capacity_hold_corpus.txt")
        .lines()
        .enumerate()
    {
        let (want, cmd) = match line.split_once(' ') {
            Some(("H", c)) => (2, c.replace("\\n", "\n").replace("{fix}", FIX)),
            Some(("P" | "R", c)) => (0, c.replace("\\n", "\n").replace("{fix}", FIX)),
            _ => continue,
        };
        let payload = serde_json::json!({"session_id": format!("s-{i}"), "tool_name": "Bash", "tool_input": {"command": cmd}});
        let o = env.run("PreToolUse", payload.to_string().as_bytes(), Some(&p), &[]);
        assert_eq!(o.code, want, "{cmd:?}: {}", o.err);
        assert!(o.out.is_empty(), "the engine is skipped: {cmd:?}");
        if want == 2 { held += 1 } else { passed += 1 }
    }
    assert!(
        held >= 288 && passed >= 149,
        "corpus read: {held} held, {passed} pass"
    );
}

/// T-1212: a relative script that can not be found (no folder, a relative or a wrong one) was not looked at, so it is held as unread
/// when the command looks risky, as the engine holds it (T-1207). A harmless name, a module name, an absolute path and a script
/// another one names are not.
#[test]
fn a_relative_script_that_is_not_found_is_held_only_when_risky() {
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 600_000;
    let env = Env::new("e-missing-script");
    env.set("client.risky_wait_ms", "0");
    let p = engine(&env, "echo should-not-run");
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    let check = |cwd: Option<&str>, cmd: &str, want: i32| {
        let mut v = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":cmd}});
        if let Some(dir) = cwd {
            v["cwd"] = dir.into();
        }
        let o = env.run("PreToolUse", v.to_string().as_bytes(), Some(&p), &[]);
        assert_eq!(o.code, want, "{cwd:?}: {cmd}: {}", o.err);
        assert!(o.out.is_empty(), "the engine is skipped: {cmd}");
    };
    for cwd in [None, Some("some/where"), Some("/nonexistent-1212")] {
        for cmd in ["bash tools/deploy.sh", "./tools/deploy.sh"] {
            check(cwd, cmd, 2);
        }
        for cmd in [
            "bash tools/list.sh",
            "python3 -m pytest tests/test_release.py",
            "bash /nonexistent-1212/deploy.sh",
        ] {
            check(cwd, cmd, 0);
        }
    }
    let tools = env.path("work/tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(tools.join("deploy-check.sh"), ". ./no-lib.sh\necho ok\n").unwrap();
    let work = env.path("work");
    check(work.to_str(), "bash tools/deploy-check.sh", 0); // it was read, and does nothing risky
}

#[test]
fn capacity_wrappers_require_every_candidate_and_split_command_to_be_read_only() {
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 600_000;
    let env = Env::new("e-wrapper-candidates");
    env.set("client.risky_wait_ms", "0");
    let p = engine(&env, "echo should-not-run");
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    for (cmd, want) in [
        ("sudo '-u' bob ls", 0),
        ("sudo --mystery ls echo", 0),
        ("sudo --mystery ls touch x", 2),
        ("sudo --a --b --c --d ls", 2),
        ("sudo -u", 2),
        ("env -S 'git' status", 0),
        ("env -S 'sudo' -u bob ls", 0),
        ("env -S 'sudo' -u bob touch x", 2),
        ("flock /tmp/l -c 'sudo ls; echo x'", 0),
        ("flock /tmp/l -c 'sudo ls; touch x'", 2),
    ] {
        let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":cmd}});
        let out = env.run("PreToolUse", payload.to_string().as_bytes(), Some(&p), &[]);
        assert_eq!(out.code, want, "{cmd}: {}", out.err);
        assert!(out.out.is_empty(), "the engine must be skipped: {cmd}");
    }
}

#[test]
fn capacity_split_scripts_reach_the_existing_content_reader() {
    let env = Env::new("e-wrapper-script-reader");
    env.set("client.risky_wait_ms", "0");
    let p = engine(&env, "echo should-not-run");
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 600_000;
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ah-engine/tests/fixtures/capacity_scripts");
    for (command, want) in [
        (
            format!("cd '{}' && env -S ./clean.sh", fixtures.display()),
            0,
        ),
        (
            format!("env -S '{}'", fixtures.join("clean.sh").display()),
            0,
        ),
        (
            format!("env -S 'bash {}'", fixtures.join("clean.sh").display()),
            0,
        ),
        (
            format!("env -S '{}'", fixtures.join("push.sh").display()),
            2,
        ),
        (
            format!(
                "env -S '{}'",
                fixtures.join("missing-wrapper-script.sh").display()
            ),
            2,
        ),
        ("env -S './$WRAPPER_SCRIPT'".to_string(), 2),
        (
            format!("env -S '{}; touch x'", fixtures.join("clean.sh").display()),
            2,
        ),
    ] {
        let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":command}});
        let out = env.run("PreToolUse", payload.to_string().as_bytes(), Some(&p), &[]);
        assert_eq!(out.code, want, "{command}: {}", out.err);
    }
}

#[test]
fn capacity_timeout_uses_owner_merged_wrapper_grammar_and_caps() {
    for (tag, command, settings, user, want) in [
        ("shipped", "sudo --mystery ls echo", "{}", "", 0),
        (
            "settings-cap",
            "sudo --mystery ls echo",
            r#"{"shell":{"wrapper_grammar_max_cands":1}}"#,
            "",
            2,
        ),
        (
            "user-cap",
            "sudo --mystery ls echo",
            "{}",
            "[shell]\nwrapper_grammar_max_cands = 1\n",
            2,
        ),
        (
            "depth-cap",
            "sudo env ls",
            r#"{"shell":{"wrapper_grammar_max_depth":1}}"#,
            "",
            2,
        ),
        (
            "grammar",
            "sudo -n ls",
            r#"{"shell":{"wrapper_grammar":{"sudo":{"short_flag":""}}}}"#,
            "",
            2,
        ),
        // settings.json wins over config.toml. A string integer is coerced and clamped as in the engine.
        (
            "precedence",
            "sudo --mystery ls echo",
            r#"{"shell":{"wrapper_grammar_max_cands":"4"}}"#,
            "[shell]\nwrapper_grammar_max_cands = 1\n",
            0,
        ),
    ] {
        let env = Env::new(&format!("e-wrapper-owner-{tag}"));
        quick_cold(&env);
        let _daemon = UnixListener::bind(env.state.join("e.sock")).unwrap();
        std::fs::write(env.state.join("config.toml"), user).unwrap();
        std::fs::write(env.home.join(".anti-hall/settings.json"), settings).unwrap();
        let engine = engine(&env, "exec sleep 60");
        let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":command}});
        let out = env.run(
            "PreToolUse",
            payload.to_string().as_bytes(),
            Some(&engine),
            &[("AH_HOOK_TIMEOUT_MS", "800")],
        );
        assert_eq!(out.code, want, "{tag}: {command}: {}", out.err);
        assert!(
            env.log().contains("timeout"),
            "fallback must follow an actual engine timeout: {}",
            env.log()
        );
        assert!(out.out.is_empty(), "the silent engine returns no verdict");
    }
}

#[test]
fn capacity_fallback_holds_reads_when_owner_wrapper_layers_are_unreadable() {
    for tag in [
        "settings-directory",
        "settings-root",
        "user-invalid",
        "metadata-invalid",
    ] {
        let env = Env::new(&format!("e-wrapper-owner-bad-{tag}"));
        env.set("client.risky_wait_ms", "0");
        let until = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            + 600_000;
        std::fs::create_dir_all(&env.state).unwrap();
        std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
        match tag {
            "settings-directory" => {
                std::fs::create_dir(env.home.join(".anti-hall/settings.json")).unwrap()
            }
            "settings-root" => {
                std::fs::write(env.home.join(".anti-hall/settings.json"), "[]").unwrap()
            }
            "user-invalid" => std::fs::write(env.state.join("config.toml"), "[invalid").unwrap(),
            "metadata-invalid" => {
                std::fs::write(env.root.join("engine/defaults/config.toml"), "[invalid").unwrap()
            }
            _ => unreachable!(),
        }
        let engine = engine(&env, "echo should-not-run");
        let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":"ls"}});
        let out = env.run(
            "PreToolUse",
            payload.to_string().as_bytes(),
            Some(&engine),
            &[],
        );
        assert_eq!(
            out.code, 2,
            "{tag}: an unreadable owner layer must disable read exemptions: {}",
            out.err
        );
        assert!(out.err.contains("unreadable"), "{tag}: {}", out.err);
        assert!(out.out.is_empty(), "the engine is skipped");
    }
}

#[test]
fn capacity_fallback_reads_owner_wrapper_path_overrides() {
    let env = Env::new("e-wrapper-owner-paths");
    env.set("client.risky_wait_ms", "0");
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 600_000;
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
    let config = env.path("owner.toml");
    let settings = env.path("owner.json");
    std::fs::write(&config, "[shell]\nwrapper_grammar_max_cands = 1\n").unwrap();
    std::fs::write(&settings, "{}").unwrap();
    let engine = engine(&env, "echo should-not-run");
    let payload =
        serde_json::json!({"tool_name":"Bash", "tool_input":{"command":"sudo --mystery ls echo"}});
    let out = env.run(
        "PreToolUse",
        payload.to_string().as_bytes(),
        Some(&engine),
        &[
            ("AH_ENGINE_CONFIG", config.to_str().unwrap()),
            ("AH_ENGINE_SETTINGS", settings.to_str().unwrap()),
        ],
    );
    assert_eq!(
        out.code, 2,
        "the owner cap at the overridden path must govern fallback: {}",
        out.err
    );
}

#[test]
fn capacity_owner_toml_keeps_valid_wrapper_siblings() {
    let long_read = format!("{}ls", "sudo ".repeat(9));
    for (tag, other, want) in [
        (
            "valid-mixed",
            "[client]\ndeadline_ms = 200\n[command]\nmax_depth = 3\n",
            0,
        ),
        ("unknown", "[client]\nunknown_capacity_setting = 1\n", 0),
        ("wrong-type", "[client]\ndeadline_ms = 'bad'\n", 0),
        ("out-of-range", "[client]\ndeadline_ms = 301\n", 0),
        ("locked", "[env]\nconfig = 'other.toml'\n", 0),
        ("bad-sibling", "wrapper_grammar_max_cands = 'bad'\n", 0),
        ("retired", "[devswarm_role]\nengine_cli = 'legacy'\n", 0),
    ] {
        let env = Env::new(&format!("e-wrapper-owner-whole-{tag}"));
        env.set("client.risky_wait_ms", "0");
        let until = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            + 600_000;
        std::fs::create_dir_all(&env.state).unwrap();
        std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
        std::fs::write(
            env.state.join("config.toml"),
            format!("[shell]\nwrapper_grammar_max_depth = 16\n{other}"),
        )
        .unwrap();
        let engine = engine(&env, "echo should-not-run");
        let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":long_read}});
        let out = env.run(
            "PreToolUse",
            payload.to_string().as_bytes(),
            Some(&engine),
            &[],
        );
        assert_eq!(
            out.code, want,
            "{tag}: only the rejected setting is skipped: {}",
            out.err
        );
    }
}

#[test]
fn capacity_owner_hook_rows_do_not_change_wrapper_validation() {
    let long_read = format!("{}ls", "sudo ".repeat(9));
    for user in [
        include_str!("../../ah-engine/tests/fixtures/owner_partial.toml"),
        "[shell]\nwrapper_grammar_max_depth = 16\n[events.PostToolUse]\nbudget_ms = 1\n",
        "events = 'invalid'\n[shell]\nwrapper_grammar_max_depth = 16\n",
    ] {
        for (command, want) in [("ls", 0), (long_read.as_str(), 0)] {
            let env = Env::new("e-wrapper-owner-hook-readings");
            env.set("client.risky_wait_ms", "0");
            let until = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
                + 600_000;
            std::fs::create_dir_all(&env.state).unwrap();
            std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
            std::fs::write(env.state.join("config.toml"), user).unwrap();
            let engine = engine(&env, "echo should-not-run");
            let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":command}});
            let out = env.run(
                "PreToolUse",
                payload.to_string().as_bytes(),
                Some(&engine),
                &[],
            );
            assert_eq!(out.code, want, "{user}: {command}: {}", out.err);
        }
    }
}

#[test]
fn capacity_owner_toml_without_wrapper_inputs_keeps_the_shipped_reading() {
    let long_read = format!("{}ls", "sudo ".repeat(9));
    for user in [
        "unrelated_unknown_setting = 1\n",
        "events = 'invalid'\n",
        "shell = 'bad'",
        "[shell]\nunknown_wrapper_setting = 1",
        "[shell]\nwrapper_grammar_max_depth = 'bad'",
        "[shell]\nwrapper_grammar_max_depth = -1",
    ] {
        let env = Env::new("e-wrapper-owner-irrelevant");
        env.set("client.risky_wait_ms", "0");
        let until = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            + 600_000;
        std::fs::create_dir_all(&env.state).unwrap();
        std::fs::write(env.state.join("daemon.slow.until"), until.to_string()).unwrap();
        std::fs::write(env.state.join("config.toml"), user).unwrap();
        let engine = engine(&env, "echo should-not-run");
        for (command, want) in [("ls", 0), (long_read.as_str(), 2)] {
            let payload = serde_json::json!({"tool_name":"Bash", "tool_input":{"command":command}});
            let out = env.run(
                "PreToolUse",
                payload.to_string().as_bytes(),
                Some(&engine),
                &[],
            );
            assert_eq!(out.code, want, "{user}: {command}: {}", out.err);
        }
    }
}

#[test]
fn engine_not_executable_is_treated_as_missing() {
    let env = Env::new("e-noexec");
    let p = env.path("engine");
    std::fs::write(&p, "#!/bin/sh\nexit 2\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    let o = env.run("PreToolUse", PAYLOAD, Some(&p), &[]);
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(env.log().contains("engine_missing"));
}

#[test]
fn engine_corrupt_cannot_start_fails_open_and_logs_the_errno() {
    let env = Env::new("e-corrupt");
    let p = env.path("engine");
    std::fs::write(&p, format!("touch {}\n", env.path("ran").display())).unwrap(); // would create the file if run as a shell script
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    let o = env.run("PreToolUse", PAYLOAD, Some(&p), &[]);
    assert_eq!((o.code, o.out.len()), (0, 0), "{}", o.err);
    assert!(
        env.log().contains("engine_spawn_failed") && env.log().contains("errno=8"),
        "{}",
        env.log()
    );
}

#[test]
fn engine_hung_is_killed_and_the_hook_fails_open() {
    let env = Env::new("e-hung");
    let e = engine(&env, "exec sleep 60");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "800")],
    );
    assert_eq!(o.code, 0);
    assert!(o.ms < 4000, "ms={}", o.ms);
}

#[test]
fn engine_sigstopped_is_killed_with_sigkill() {
    let env = Env::new("e-stop");
    let e = engine(&env, "kill -STOP $$\nexit 0");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "800")],
    );
    assert_eq!(o.code, 0);
    assert!(o.ms < 4000, "ms={}", o.ms);
}

// ---- the daemon socket ------------------------------------------------------------------------------------------------------

#[test]
fn stale_socket_file_counts_as_cold_and_asks_for_one_start() {
    let env = Env::new("sock-stale");
    quick_cold(&env);
    drop(UnixListener::bind(env.state.join("e.sock")).unwrap()); // the file stays, nobody listens (ECONNREFUSED)
    let e = cold_engine(&env);
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        env.read("kicks").lines().count(),
        1,
        "a stale socket is no daemon: one start request"
    );
    assert!(
        o.err.contains("was not checked"),
        "gave up at the cap with the notice: {}",
        o.err
    );
}

#[test]
fn absent_socket_counts_as_cold_and_asks_for_one_start() {
    let env = Env::new("sock-absent");
    quick_cold(&env);
    let e = cold_engine(&env);
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(env.read("kicks").lines().count(), 1);
}

/// #882: a guard call the engine could not decide for lack of capacity (a cold start not up within the wait, a late engine cut by the
/// wall-clock backstop) is held when it falls in a hold class of dispatch.capacity_hold (a force push), as the engine's client holds
/// it; a read still passes with the notice.
#[test]
fn a_force_push_with_no_engine_answer_under_load_is_held_and_a_read_passes() {
    const PUSH: &[u8] = b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"git -C /x push --force origin main\"}}";
    const READ: &[u8] = b"{\"session_id\":\"s-2\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"git status\"}}";
    // a cold start that never comes up
    let env = Env::new("cap-cold");
    quick_cold(&env);
    let e = cold_engine(&env);
    let o = env.run(
        "PreToolUse",
        PUSH,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 2, "cold: a force push is held: {}", o.err);
    assert!(
        o.err.contains("did not start in time") && o.err.contains("Retry"),
        "{}",
        o.err
    );
    assert!(
        env.log().contains("cold_guard_gave_up event=PreToolUse"),
        "{}",
        env.log()
    );
    assert!(
        o.err.contains("too risky") && o.err.contains("git-push"),
        "{}",
        o.err
    );
    let o = env.run(
        "PreToolUse",
        READ,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 0, "cold: a read passes: {}", o.err);
    assert!(o.err.contains("was not checked"), "{}", o.err);
    let change = br#"{"session_id":"s-3","tool_name":"Bash","tool_input":{"command":"ah-engine config set some.key value"}}"#;
    let o = env.run(
        "PreToolUse",
        change,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 2, "{}", o.err);
    assert!(
        o.err.contains("did not start in time") && o.err.contains("read-only"),
        "{}",
        o.err
    );
    // a live daemon socket, an engine that never answers in time
    let env = Env::new("cap-late");
    quick_cold(&env);
    let _daemon = UnixListener::bind(env.state.join("e.sock")).unwrap();
    let e = engine(&env, "exec sleep 60");
    let o = env.run(
        "PreToolUse",
        PUSH,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "800")],
    );
    assert_eq!(o.code, 2, "late: a force push is held: {}", o.err);
    assert!(o.err.contains("too risky"), "{}", o.err);
    let o = env.run(
        "PreToolUse",
        READ,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "800")],
    );
    assert_eq!(o.code, 0, "late: a read passes: {}", o.err);
}

#[test]
fn live_socket_means_no_start_request_and_the_engine_decides() {
    let env = Env::new("sock-live");
    quick_cold(&env);
    let _daemon = UnixListener::bind(env.state.join("e.sock")).unwrap();
    let e = env.script("block.sh", &format!("cat >/dev/null\ncase \"$*\" in *ColdStartKick*) echo kick >>{}; exit 0;; esac\necho no >&2\nexit 2", env.path("kicks").display()));
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!((o.code, o.err.trim()), (2, "no"));
    assert_eq!(env.read("kicks"), "");
}

#[test]
fn stale_pid_file_is_ignored() {
    let env = Env::new("pid-stale");
    std::fs::create_dir_all(&env.state).unwrap();
    std::fs::write(env.state.join("e.pid"), "999999\n").unwrap();
    std::fs::write(env.state.join("daemon.pid"), "999998\n").unwrap();
    let e = engine(&env, "echo fine");
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!(
        (o.code, String::from_utf8_lossy(&o.out).trim().to_string()),
        (0, "fine".into())
    );
}

#[test]
fn two_daemons_one_live_socket_and_one_stale_pid_start_nothing_more() {
    let env = Env::new("two-daemons");
    quick_cold(&env);
    let _live = UnixListener::bind(env.state.join("e.sock")).unwrap();
    std::fs::write(env.state.join("e.pid"), "999999\n").unwrap(); // a second, dead daemon's pid
    let e = cold_engine(&env);
    for _ in 0..3 {
        let o = env.run(
            "PreToolUse",
            PAYLOAD,
            Some(&e),
            &[("AH_HOOK_TIMEOUT_MS", "1000")],
        );
        assert_eq!(o.code, 0);
    }
    assert_eq!(
        env.read("kicks"),
        "",
        "a live socket is answered by exactly the daemon that owns it; the launcher starts nothing"
    );
}

// ---- the payload ------------------------------------------------------------------------------------------------------------

#[test]
fn stdin_closed_early_by_the_host_passes_what_arrived() {
    let env = Env::new("early");
    let e = engine(&env, "exit 0");
    let o = env.run("UserPromptSubmit", b"{\"truncated\":\"", Some(&e), &[]);
    assert_eq!(o.code, 0);
    assert_eq!(env.read("payload"), "{\"truncated\":\"");
}

#[test]
fn stdin_fd_closed_entirely_is_an_empty_payload() {
    let env = Env::new("nofd0");
    let e = engine(&env, "exit 0");
    let c0 = env.command("UserPromptSubmit", &[], Some(&e), &[]);
    let mut c = std::process::Command::new("sh");
    let line: Vec<String> = std::iter::once(c0.get_program().to_string_lossy().into_owned())
        .chain(c0.get_args().map(|a| a.to_string_lossy().into_owned()))
        .map(|w| format!("'{w}'"))
        .collect();
    c.arg("-c")
        .arg(format!("exec {} <&-", line.join(" ")))
        .env_clear();
    for (k, v) in c0.get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        }
    }
    let o = env.run_with(c, |_| {});
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        std::fs::metadata(env.path("payload"))
            .map(|m| m.len())
            .unwrap_or(0),
        0
    );
}

// ---- the host's output side -------------------------------------------------------------------------------------------------

#[test]
fn stdout_epipe_keeps_the_engines_exit_code_a_block_still_blocks() {
    let env = Env::new("epipe");
    for (code, body) in [
        (
            0,
            "sleep 0.4\nhead -c 200000 /dev/zero | tr '\\0' x\nexit 0",
        ),
        (
            2,
            "sleep 0.4\nhead -c 200000 /dev/zero | tr '\\0' x\necho why >&2\nexit 2",
        ),
    ] {
        let e = engine(&env, body);
        let mut cmd = env.command("UserPromptSubmit", &[], Some(&e), &[]);
        let mut child = env.spawn(&mut cmd);
        child.stdin.take().unwrap().write_all(PAYLOAD).unwrap();
        drop(child.stdout.take()); // the host closed its end of the pipe: the launcher's write gets EPIPE
        let st = child.wait().unwrap();
        assert_eq!(
            st.code(),
            Some(code),
            "exit {code} survives a broken stdout"
        );
    }
}

// ---- the environment --------------------------------------------------------------------------------------------------------

#[test]
fn home_unset_still_runs_the_engine_and_passes_its_block() {
    let env = Env::new("nohome");
    let e = engine(&env, "echo no >&2\nexit 2");
    let mut c = env.command("PreToolUse", &[], Some(&e), &[]);
    c.env_remove("HOME");
    let o = env.run_with(c, |mut si| {
        let _ = si.write_all(PAYLOAD);
    });
    assert_eq!((o.code, o.err.trim()), (2, "no"));
}

#[test]
fn home_unwritable_still_runs_the_engine() {
    let env = Env::new("rohome");
    std::fs::set_permissions(&env.home, std::fs::Permissions::from_mode(0o500)).unwrap();
    let e = engine(&env, "echo no >&2\nexit 2");
    let o = env.run("PreToolUse", PAYLOAD, Some(&e), &[]);
    std::fs::set_permissions(&env.home, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        (o.code, o.err.trim()),
        (2, "no"),
        "an unwritable home removes the markers, not the guard"
    );
}

#[test]
fn log_write_failure_never_changes_the_outcome() {
    let env = Env::new("logfail");
    std::fs::create_dir_all(env.state.join("launcher.log")).unwrap(); // opening the log for append fails (a directory)
    if std::path::Path::new("/dev/full").exists() {
        let _ = std::fs::remove_dir_all(env.state.join("launcher.log"));
        std::os::unix::fs::symlink("/dev/full", env.state.join("launcher.log")).unwrap(); // every write fails with ENOSPC
    }
    let e = env.script("silent.sh", "cat >/dev/null\nexit 1"); // an engine failure: the failure path tries to log
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!((o.code, o.out.len()), (0, 0), "{}", o.err);
    // only the engine-unreachable notice reaches the host: a log that cannot be written adds nothing
    assert_eq!(o.err.lines().count(), 1, "{}", o.err);
    assert!(o.err.contains("did not answer"), "{}", o.err);
}

#[test]
fn test_knobs_are_ignored_without_the_test_flag() {
    let env = Env::new("noflag");
    let e = engine(&env, "echo from-test-engine\nexit 2");
    let mut c = env.command("PreToolUse", &[], Some(&e), &[]);
    c.env_remove("AH_WRAPPER_TEST");
    let o = env.run_with(c, |mut si| {
        let _ = si.write_all(PAYLOAD);
    });
    assert_eq!(o.code, 0, "the replaced engine was not honoured");
    assert!(
        o.err.contains("ignoring test-only variables") && o.err.contains("AH_ENGINE_BIN"),
        "{}",
        o.err
    );
}

// ---- events and hosts -------------------------------------------------------------------------------------------------------

#[test]
fn unknown_event_is_passed_to_the_engine_which_decides() {
    let env = Env::new("unknown-ev");
    let e = engine(&env, "echo handled\nexit 0");
    let o = env.run("SomeEventFromTheFuture", PAYLOAD, Some(&e), &[]);
    assert_eq!(
        (o.code, String::from_utf8_lossy(&o.out).trim().to_string()),
        (0, "handled".into())
    );
    assert!(
        env.read("args").contains("--event SomeEventFromTheFuture"),
        "{}",
        env.read("args")
    );
}

#[test]
fn codex_and_claude_hosts_reach_the_engine_with_their_own_host_word() {
    let env = Env::new("hosts");
    let e = engine(&env, "exit 0");
    env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    env.run_args(
        "UserPromptSubmit",
        &["--host", "codex"],
        PAYLOAD,
        Some(&e),
        &[],
    );
    let o = env.run_args(
        "UserPromptSubmit",
        &["--host", "weird"],
        PAYLOAD,
        Some(&e),
        &[],
    );
    assert!(o.err.contains("unknown --host"), "{}", o.err);
    let lines: Vec<String> = env.read("args").lines().map(String::from).collect();
    assert!(
        lines[0].contains("--host claude") && !lines[0].contains("fallback"),
        "{}",
        lines[0]
    );
    assert!(
        lines[1].contains("--host codex") && !lines[1].contains("fallback"),
        "{}",
        lines[1]
    );
    assert!(
        lines[2].contains("--host claude"),
        "an unknown host falls back to the default: {}",
        lines[2]
    );
}

// ---- the settings files -----------------------------------------------------------------------------------------------------

#[test]
fn toml_missing_runs_on_the_builtin_copy() {
    let env = Env::new("toml-missing");
    let _ = std::fs::remove_dir_all(env.root.join("engine"));
    let e = engine(&env, "echo no >&2\nexit 2");
    let o = env.run("PreToolUse", PAYLOAD, Some(&e), &[]);
    assert_eq!(
        (o.code, o.err.trim()),
        (2, "no"),
        "the guard still works with no settings files"
    );
    assert!(env.diag().contains("config_fallback=1"), "{}", env.diag());
    // and a guard event still fails closed on a bad budget knob, from the built-in guard list
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_S", "junk")],
    );
    assert_eq!(o.code, 2, "{}", o.err);
    assert!(o.err.contains("fail closed"), "{}", o.err);
}

#[test]
fn toml_invalid_uses_the_builtin_values_for_that_file_only() {
    let env = Env::new("toml-invalid");
    env.edit_toml("dispatch.toml", |_| "[[[ this is not toml".into());
    env.set("launcher.stdin_hard_bytes", "2097152"); // engine.toml is fine and still honoured
    let e = engine(&env, "exit 0");
    let o = env.run(
        "UserPromptSubmit",
        &pattern(4 << 20),
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "5000")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        std::fs::metadata(env.path("payload")).unwrap().len(),
        2 << 20,
        "the valid file's value is used"
    );
    assert!(
        env.log().contains("defaults file unusable") && env.log().contains("dispatch.toml"),
        "{}",
        env.log()
    );
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_S", "junk")],
    );
    assert_eq!(
        o.code, 2,
        "the guard list comes from the built-in copy: {}",
        o.err
    );
}

#[test]
fn toml_value_of_the_wrong_type_falls_back_for_that_key_only() {
    let env = Env::new("toml-type");
    env.set("launcher.payload_prefix_bytes", "\"lots\"");
    env.set("launcher.stdin_hard_bytes", "1048576");
    let e = engine(&env, "exit 0");
    let o = env.run(
        "UserPromptSubmit",
        &pattern(3 << 20),
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "5000")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        std::fs::metadata(env.path("payload")).unwrap().len(),
        1 << 20
    );
}

#[test]
fn many_launchers_at_once_do_not_corrupt_each_other() {
    let env = Env::new("parallel");
    let e = env.script("ok.sh", "cat >/dev/null\necho ok\nexit 0");
    let mut hs = Vec::new();
    for i in 0..12 {
        let (home, root, e) = (env.home.clone(), env.root.clone(), e.clone());
        hs.push(std::thread::spawn(move || {
            let o = std::process::Command::new(env!("CARGO_BIN_EXE_ah-hook"))
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", home)
                .env("AH_ENGINE_TEST_HOOKS", "1")
                .env("AH_WRAPPER_TEST", "1")
                .env("AH_ENGINE_BIN", e)
                .env("AH_HOOK_TIMEOUT_MS", "8000")
                .args(["UserPromptSubmit", "--plugin-root"])
                .arg(root)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .map(|mut c| {
                    let mut si = c.stdin.take().unwrap();
                    let _ = si.write_all(format!("{{\"n\":{i}}}").as_bytes());
                    drop(si);
                    c.wait_with_output().unwrap()
                })
                .unwrap();
            (
                o.status.code(),
                String::from_utf8_lossy(&o.stdout).trim().to_string(),
            )
        }));
    }
    for h in hs {
        assert_eq!(h.join().unwrap(), (Some(0), "ok".to_string()));
    }
    std::thread::sleep(Duration::from_millis(100));
}

/// #231: interleaved sessions each hear the unreachable notice once; B no longer overwrites A's record.
#[test]
fn interleaved_sessions_each_hear_the_unreachable_notice_once() {
    let env = Env::new("e-interleave");
    let pay = |s: &str| {
        format!(
            "{{\"session_id\":\"{s}\",\"tool_name\":\"Bash\",\"tool_input\":{{\"command\":\"ls\"}}}}"
        )
    };
    let says = |s: &str| {
        env.run("PreToolUse", pay(s).as_bytes(), None, &[])
            .err
            .contains("went through unchecked")
    };
    assert!(says("sess-a"), "A first failure is told");
    assert!(says("sess-b"), "B first failure is told");
    assert!(
        !says("sess-a"),
        "A second failure stays silent after B interleaved"
    );
    assert!(!says("sess-b"), "B second failure stays silent");
    // the set is bounded: with a cap of 2, a third session pushes the oldest out
    env.set("launcher.notice_sessions_max", "2");
    assert!(says("sess-c"), "C is told");
    assert!(
        says("sess-a"),
        "A was evicted by the cap, so it hears the notice again"
    );
    assert!(!says("sess-c"), "C is still remembered");
}
