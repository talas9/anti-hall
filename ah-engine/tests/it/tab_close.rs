//! tab-open-record (build #1169): the main session's own `terminal create --json` / `agent launch --json`, run by itself with the CLI's own
//! JSON answer, is recorded under the session so it may close that tab once idle. A forged answer (a second command printing JSON), a
//! command without --json, a remote server, a subagent, a failed answer or a session id that is no file name records nothing. (The close
//! decision itself is tested in crates/ah-checks/src/script/host_seat.rs, `tabCloseCases`.)
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]

use crate::common::testtmp;

use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};

fn home(tag: &str) -> String {
    let d = testtmp::path(format!("ah-tc-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    std::fs::canonicalize(&d).unwrap().to_string_lossy().into_owned()
}

fn record(h: &str, session: &str) -> Option<Value> {
    let text = std::fs::read_to_string(format!("{h}/.anti-hall/ah-engine/tab-open/{session}.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn post(h: &str, session: &str, cmd: &str, stdout: &str, extra: Value) {
    let env = RequestEnv::from_pairs(vec![("HOME".to_string(), h.to_string())]);
    let mut p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "tool_response": {"stdout": stdout}, "cwd": h, "session_id": session, "hook_event_name": "PostToolUse"});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        p[k] = v;
    }
    let _ = ah_engine::script::run_forced("tab-open-record", &p, &json!({}), "PostToolUse", &env);
}

const OK: &str = r#"{"id":"x","ok":true,"result":{"terminal":{"handle":"term_h1"}}}"#;

#[test]
fn a_tab_the_main_session_opened_by_itself_is_recorded_with_its_title() {
    let h = home("own");
    post(&h, "s1", "orca terminal create --json --title Runner --command 'npm test'", OK, json!({}));
    let r = record(&h, "s1").expect("a record");
    assert_eq!(r[0]["handle"], "term_h1");
    assert_eq!(r[0]["title"], "Runner");
    // a second open adds to the same session's file, and the same handle is not listed twice
    post(&h, "s1", "orca agent launch --agent codex --json", r#"{"ok":true,"result":{"handle":"term_h2"}}"#, json!({}));
    post(&h, "s1", "orca terminal create --json", OK, json!({}));
    let r = record(&h, "s1").unwrap();
    assert_eq!(r.as_array().unwrap().len(), 2, "{r}");
    assert!(record(&h, "s2").is_none(), "another session has no record");
}

#[test]
fn nothing_is_recorded_for_a_forged_failed_remote_or_subagent_open() {
    let h = home("none");
    for (name, cmd, out, extra) in [
        ("a second command prints the answer", "orca terminal create --help; echo '{\"ok\":true,\"result\":{\"handle\":\"term_x\"}}'", OK, json!({})),
        ("no --json", "orca terminal create", OK, json!({})),
        ("a list of commands", "orca terminal create --json && ls", OK, json!({})),
        ("a substitution", "orca terminal create --json --title $(whoami)", OK, json!({})),
        ("a remote server", "orca terminal create --json --environment other", OK, json!({})),
        ("a failed answer", "orca terminal create --json", r#"{"ok":false,"error":{"code":"x"}}"#, json!({})),
        ("an answer that is not JSON", "orca terminal create --json", "term_h1", json!({})),
        ("an answer with no handle", "orca terminal create --json", r#"{"ok":true,"result":{}}"#, json!({})),
        ("a subagent", "orca terminal create --json", OK, json!({"agent_id": "a1"})),
        ("not an open command", "orca terminal list --json", OK, json!({})),
        ("another program", "mytool terminal create --json", OK, json!({})),
    ] {
        post(&h, "s1", cmd, out, extra);
        assert!(record(&h, "s1").is_none(), "{name}: recorded");
    }
    post(&h, "../x", "orca terminal create --json", OK, json!({}));
    assert!(!std::path::Path::new(&format!("{h}/.anti-hall/ah-engine/x.json")).exists(), "a session id that is no file name");
}
