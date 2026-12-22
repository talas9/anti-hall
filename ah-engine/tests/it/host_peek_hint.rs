//! Defect 9be3c57d6d39: the host-command guard's block of a consuming `orca orchestration check` names the safe form, with the wait bound
//! read from the harness op's own default (`[ops."msg.watch"] defaults.timeout_ms` of harness/orca.toml), not a second copy of it.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use std::io::Write;
use std::process::Stdio;

fn command_check(tag: &str, env: &[(&str, &str)], cmd: &str) -> String {
    let home = crate::common::testtmp::path(format!("ah-peek-hint-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&home).ok();
    std::fs::create_dir_all(&home).unwrap();
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(["hook", "--event", "PreToolUse"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("AH_ENGINE_DIR", home.join("state"))
        .env("AH_ENGINE_VERSION", "peek-hint")
        .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
        .env("CLAUDE_PLUGIN_ROOT", crate::common::plugin_root())
        .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
        .envs(env.iter().copied())
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    let p = serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "session_id": "s1", "cwd": home, "tool_input": {"command": cmd}});
    ch.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // the visible line is cut to a pointer; the full block (with the Do-instead step) is the saved details file
    let details = std::fs::read_to_string(home.join(".anti-hall/block-details/host-command-guard-session.md")).unwrap_or_default();
    std::fs::remove_dir_all(&home).ok();
    format!("{out}{details}")
}

#[test]
fn a_consumed_orca_check_names_the_peek_form_with_the_configured_timeout() {
    let want = {
        let t = std::fs::read_to_string(crate::common::plugin_root().join("engine/defaults/harness/orca.toml")).unwrap();
        let line = t.lines().skip_while(|l| !l.starts_with("[ops.\"msg.watch\"]")).find(|l| l.starts_with("defaults = ")).unwrap().to_string();
        let ms: String = line.split("timeout_ms = ").nth(1).unwrap().chars().take_while(char::is_ascii_digit).collect();
        format!("orca orchestration check --peek --wait --timeout-ms {ms} --json")
    };
    // the hint keeps the mailbox the blocked command named, so following it reads the same inbox
    let targeted = want.replace("check --peek", "check --terminal term_other --peek");
    let out = command_check("orca", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal term_other");
    assert!(out.contains("consumes the host") && out.contains(&targeted), "the block names the safe form for the same mailbox: {out}");
    let eq = command_check("orca-eq", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal=term_other");
    assert!(eq.contains(&targeted), "the `--flag=value` form too: {eq}");
    let acked = command_check("orca-ack", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --ack");
    assert!(acked.contains("consumes the host") && acked.contains(&want), "the flagged block names it too, and no mailbox it never named: {acked}");
    // T-1169: only the caller's own bare check clears its native mail (the mesh pull copies it), so both blocks name that form ...
    let own = "orca orchestration check --json --full";
    assert!(out.contains(own) && acked.contains(own) && !out.contains("mesh CLI"), "{out} / {acked}");
    // ... and the guard lets exactly what they name through
    let followed = command_check("orca-own", &[("ORCA_AGENT_SESSION_ID", "orca-s")], own);
    assert!(!followed.contains("consumes the host"), "{followed}");
    let addressed =
        command_check("orca-own-address", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal orca_session_id:orca-s --json --full");
    assert!(!addressed.contains("consumes the host"), "{addressed}");
    // a value that needs quoting is never put into the hint
    let odd = command_check("orca-odd", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal 'a b'");
    assert!(!odd.contains(&want) && !odd.contains("a b --peek"), "{odd}");
    // a mailbox named by a variable cannot be restated: the hint says to keep that option, never the default inbox (review2 P2 3)
    let var = command_check("orca-var", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal \"$T\"");
    assert!(var.contains("<your original --terminal option> --peek") && !var.contains(&want), "{var}");
    let spaced = command_check("orca-spaced", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal 'a b'");
    assert!(spaced.contains("<your original --terminal option> --peek") && !spaced.contains(&want), "{spaced}");
    // a bare peek is allowed, and a host other than Orca never names an Orca command
    let peek = command_check("orca-peek", &[("ORCA_AGENT_SESSION_ID", "orca-s")], "orca orchestration check --terminal term_other --peek");
    assert!(!peek.contains("consumes the host"), "{peek}");
}
