//! Tests that reach across the crate split: each needs a layer above the crate that owns the code under test (#848), so it runs
//! in the facade, which links every layer.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml

use crate::common::testtmp;
use ah_engine::defaults;
use ah_engine::hookcfg::when::{Ctx, LoadedFacts, When};
use ah_engine::reqenv::RequestEnv;
use serde_json::{Value as Json, json};
use std::path::Path;

fn eval_with(w: &When, payload: &Json, env: &RequestEnv, facts: &dyn ah_engine::hookcfg::when::Facts, sessions: Option<&ah_engine::hookcfg::session::SessionStore>) -> Option<bool> {
    w.eval(&Ctx { payload, tool: None, env, session_id: "s1", sessions, facts })
}

fn home(tag: &str) -> String {
    let d = testtmp::path(format!("ah-gk-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    std::fs::create_dir_all(d.join(".claude")).unwrap();
    d.to_string_lossy().to_string()
}

#[test]
fn transcript_teammates_is_unsure_when_a_line_was_too_long_to_read() {
    let h = home("teammates-long");
    let p = format!("{h}/t.jsonl");
    let cap = defaults::num("agent_scan.max_line_bytes") as usize;
    std::fs::write(&p, format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{}\"}}}}\n", "q".repeat(cap + 10))).unwrap();
    assert_eq!(ah_engine::script::host_ts::teammates(&p, 0.0), r#"{"unsure":true}"#);
    std::fs::write(&p, "{\"type\":\"user\",\"message\":{\"content\":\"short\"}}\n").unwrap();
    assert_eq!(ah_engine::script::host_ts::teammates(&p, 0.0), r#"{"teammates":[]}"#);
}

/// The dispatch fast path keeps real Primary Stop hooks on both hosts, while only the parent gate is skipped for a child.
#[test]
fn shipped_mesh_stop_predicates_keep_active_sessions_on_both_hosts() {
    let loaded = ah_engine::cfgstore::Effective::defaults();
    let settings = json!(null);
    let facts = LoadedFacts { settings: &settings, effective: &loaded, index: None };
    let payload = json!({"hook_event_name": "Stop", "session_id": "s1"});
    for host in ["claude", "codex"] {
        let entries = ah_engine::dispatch::table::entries(host, "Stop");
        let parent = entries.iter().find(|e| e.id == "devswarm-parent-gate").expect("parent gate");
        let child = entries.iter().find(|e| e.id == "devswarm-child-gate").expect("child gate");
        assert!(child.when.is_none(), "{host}: child Stop is never removed by a predicate");
        let predicate = parent.when.as_ref().expect("parent predicate");
        for pairs in [
            vec![("HOME", "/nonexistent-ah-predicate-home"), ("DEVSWARM_REPO_ID", "r1")],
            vec![("HOME", "/nonexistent-ah-predicate-home"), ("ANTIHALL_DEVSWARM_SUPERVISOR", "on")],
        ] {
            let request = RequestEnv::from_pairs(pairs);
            assert_eq!(eval_with(predicate, &payload, &request, &facts, None), Some(true), "{host}: real Primary");
        }
        let request =
            RequestEnv::from_pairs([("HOME", "/nonexistent-ah-predicate-home"), ("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feature")]);
        assert_eq!(eval_with(predicate, &payload, &request, &facts, None), Some(false), "{host}: a child does not run the parent gate");
        assert_ne!(
            eval_with(predicate, &payload, &RequestEnv::incomplete(), &facts, None),
            Some(false),
            "{host}: incomplete requests are never proved inert"
        );
    }
}


/// The mesh verbs' caller identity follows the same DevSwarm submodule layout as the jsport resolver (its twin test lives in ah-scan):
/// a child's submodule cwd never resolves as the Primary checkout.
#[test]
fn a_child_submodule_worktree_never_resolves_as_the_primary_checkout_for_the_mesh_verbs() {
        use std::process::Command;
    let git = |cwd: &Path, args: &[&str]| {
        let o = Command::new("git")
            .current_dir(cwd)
            .args(["-c", "protocol.file.allow=always", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    };
    let base = testtmp::path(format!("ah-meshw-{}", std::process::id()));
    std::fs::remove_dir_all(&base).ok(); // keep: a leftover from an aborted run; an absent dir is the goal state
    std::fs::create_dir_all(&base).unwrap();
    let tmp = std::fs::canonicalize(&base).unwrap();
    let (lib, main) = (tmp.join("lib"), tmp.join("main"));
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&main).unwrap();
    for d in [&lib, &main] {
        git(d, &["init", "-q"]);
        std::fs::write(d.join("a"), "a").unwrap();
        git(d, &["add", "a"]);
        git(d, &["commit", "-qm", "i"]);
    }
    git(&main, &["submodule", "add", "-q", lib.to_str().unwrap(), "sky"]);
    git(&main, &["commit", "-qm", "s"]);
    let child = tmp.join("child");
    git(&main, &["worktree", "add", "-q", child.to_str().unwrap(), "-b", "kid"]);
    let child_sub = child.join("sky");
    git(&main.join("sky"), &["worktree", "add", "-q", "-b", "kid-sky", child_sub.to_str().unwrap()]);
    let s = |p: &Path| p.to_str().unwrap().to_string();
    let (main_s, child_s, sub_s, main_sub_s) = (s(&main), s(&child), s(&child_sub), s(&main.join("sky")));
    // the fixture is the DevSwarm layout: the child's submodule gitdir lives under the MAIN checkout's module repo
    let dotgit = std::fs::read_to_string(child_sub.join(".git")).unwrap();
    assert!(dotgit.contains(&format!("{main_s}/.git/modules/")), "{dotgit}");

    use ah_engine::meshw::ident as mi;
    match mi::resolve_context(&sub_s, true) {
        Ok(m) => assert_eq!(m.worktree_root.as_deref(), Some(child_s.as_str()), "meshw: {m:?}"),
        Err(mi::Defer(code)) => assert!(!code.is_empty()),
    }
    assert_eq!(mi::resolve_context(&child_s, true).unwrap().worktree_root.as_deref(), Some(child_s.as_str()));
    assert_eq!(mi::resolve_context(&main_sub_s, true).unwrap().worktree_root.as_deref(), Some(main_s.as_str()));
    std::fs::remove_dir_all(&base).ok();
}
