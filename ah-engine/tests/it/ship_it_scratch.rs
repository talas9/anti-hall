//! T-1168: the ship-it gate drops scratch and temp targets outside the repository on edit and patch calls, as it does for shell
//! writes. A file inside the repository counts even when the repository lies under a temp root.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common::testtmp;

use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
use serde_json::{Value, json};
use std::path::Path;

fn blocked(home: &Path, repo: &Path, tool: &str, input: Value) -> bool {
    let tmp = std::env::temp_dir().to_string_lossy().into_owned();
    let env = RequestEnv::from_pairs([("HOME".to_string(), home.to_string_lossy().into_owned()), ("TMPDIR".to_string(), tmp)]);
    let payload = json!({"hook_event_name": "PreToolUse", "session_id": "s1168", "cwd": repo, "tool_name": tool, "tool_input": input});
    let got = script::run_forced("ship-it-guard", &payload, &json!({}), "PreToolUse", &env).expect("shipped script").expect("script verdict");
    got != Verdict::Allow
}

#[test]
fn only_scratch_outside_the_repository_is_dropped() {
    let base = testtmp::path(format!("ah-shipit-scratch-{}", std::process::id()));
    let (home, repo) = (base.join("home"), base.join("repo"));
    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(home.join(".anti-hall/settings.json"), r#"{"guards":{"shipitGate":true}}"#).unwrap();
    let write = |f: &str| blocked(&home, &repo, "Write", json!({"file_path": f, "content": "x"}));
    let patch = |f: &str| blocked(&home, &repo, "apply_patch", json!({"command": format!("*** Begin Patch\n*** Add File: {f}\n+x\n*** End Patch\n")}));
    let inside = repo.join("find_token.py").to_string_lossy().into_owned();
    let bracketed = repo.join("app/api/auth/[...nextauth]/route.ts").to_string_lossy().into_owned();
    assert!(!write("/tmp/find_token.py"), "a temp file outside the repository");
    assert!(!patch("/tmp/find_token.py"), "the same through a patch");
    assert!(write(&inside), "a file inside a repository under a temp root still counts");
    assert!(patch("find_token.py"), "the same through a patch");
    assert!(write(&bracketed), "a bracketed route inside the repository counts");
    // keep: scratch test directory only
    std::fs::remove_dir_all(base).unwrap();
}
