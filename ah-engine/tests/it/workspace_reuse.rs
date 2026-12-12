//! workspace-reuse-guard (GH #1129): a send of new work to a workspace whose task is done and merged at its current HEAD, or that is
//! archived, is held; a live workspace, a workspace that resumed (HEAD moved), a reply to a question it asked, a child session, a send with
//! no workspace target and every unknown done state are allowed. Real git repositories and a summary under a scratch home.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]

use crate::common::testtmp;

use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};

fn home(tag: &str) -> String {
    let d = testtmp::path(format!("ah-wr-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    std::fs::canonicalize(&d).unwrap().to_string_lossy().into_owned()
}

fn git(dir: &str, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", "-C", dir])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

struct Fx {
    h: String,
    repo: String,
    key: String,
    head: String,
}

/// The Primary's project (`repo`) and a workspace checkout (`ws`, also a repository) with one commit; returns the fixture.
fn fixture(tag: &str) -> Fx {
    let h = home(tag);
    let repo = format!("{h}/repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(format!("{repo}/f.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    let ws = format!("{h}/ws-1");
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q"]);
    std::fs::write(format!("{ws}/g.txt"), "work\n").unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "work"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let key = ah_engine::meshw::ident::repo_key_for_worktree(&repo).unwrap().unwrap();
    Fx { h, repo, key, head }
}

fn write_summary(fx: &Fx, summary: &Value) {
    let dir = format!("{}/.anti-hall/devswarm/summaries", fx.h);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/{}.json", fx.key), summary.to_string()).unwrap();
}

/// A workspace row: done at `done_head`, merge verified at `merged_head` (both optional).
fn row(fx: &Fx, done_head: Option<&str>, merged_head: Option<&str>) -> Value {
    let mut r = json!({"id": "W1", "worktreePath": format!("{}/ws-1", fx.h), "sessionId": "sess-w1", "gates": {}, "pendingQuestions": []});
    if let Some(d) = done_head {
        r["gates"]["done"] = json!(true);
        r["doneHead"] = json!(d);
    }
    if let Some(m) = merged_head {
        r["mergedVerified"] = json!(true);
        r["mergedVerifiedHead"] = json!(m);
    }
    r
}

fn run_env(fx: &Fx, cmd: &str, extra: &[(&str, &str)]) -> String {
    let mut pairs = vec![("HOME".to_string(), fx.h.clone())];
    pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let env = RequestEnv::from_pairs(pairs);
    let p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": fx.repo, "session_id": "s1", "hook_event_name": "PreToolUse"});
    format!("{:?}", ah_engine::script::run_forced("workspace-reuse-guard", &p, &json!({}), "PreToolUse", &env))
}

fn run(fx: &Fx, cmd: &str) -> String {
    run_env(fx, cmd, &[])
}

fn held(v: &str) -> bool {
    v.contains("workspace reuse guard") && v.contains("finished workspace")
}

#[test]
fn a_send_to_a_done_and_merged_workspace_is_held_with_the_close_and_respawn_order() {
    let fx = fixture("held");
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, Some(&fx.head), Some(&fx.head))}}));
    for cmd in [
        "ah-engine mesh send --to W1 --message-file m.md",
        "node devswarm.js send --to W1 --message-file m.md",
        "orca orchestration send --to W1 --subject x --body-file -",
        "orca orchestration dispatch --to=W1 --task t1",
        "cd /x && echo hi | orca orchestration send --to sess-w1 --subject y",
    ] {
        let v = run(&fx, cmd);
        assert!(held(&v), "a send to a done and merged workspace was not held ({cmd}): {v}");
    }
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn an_archived_workspace_is_held() {
    let fx = fixture("archived");
    write_summary(&fx, &json!({"workspaces": {}, "archivedRegistryRows": [{"id": "W1", "worktreePath": null, "sessionId": null}]}));
    let v = run(&fx, "ah-engine mesh send --to W1 --message-file m.md");
    assert!(held(&v) && v.contains("archived"), "{v}");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn live_resumed_and_unproven_workspaces_are_allowed() {
    let fx = fixture("allowed");
    let cmd = "ah-engine mesh send --to W1 --message-file m.md";
    // not done: related tasks consolidated before done
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, None, None)}}));
    assert!(!held(&run(&fx, cmd)), "a live workspace was held");
    // done but the merge is not verified at that commit
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, Some(&fx.head), None)}}));
    assert!(!held(&run(&fx, cmd)), "a done workspace with no verified merge was held");
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, Some(&fx.head), Some("0000000000000000000000000000000000000001"))}}));
    assert!(!held(&run(&fx, cmd)), "a merge verified at another commit was taken for this one");
    // done and merged, then the child resumed: HEAD moved
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, Some(&fx.head), Some(&fx.head))}}));
    let ws = format!("{}/ws-1", fx.h);
    std::fs::write(format!("{ws}/g.txt"), "more\n").unwrap();
    git(&ws, &["commit", "-qam", "review fix"]);
    assert!(!held(&run(&fx, cmd)), "a workspace that resumed after its done report was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_reply_to_a_question_the_workspace_asked_is_allowed() {
    let fx = fixture("reply");
    let mut primary = json!({"id": "primary-x", "worktreePath": fx.repo, "gates": {}, "pendingQuestions": [{"from": "W1", "ts": 1}]});
    primary["sessionId"] = json!(null);
    write_summary(&fx, &json!({"workspaces": {"primary-x": primary, "W1": row(&fx, Some(&fx.head), Some(&fx.head))}}));
    let v = run(&fx, "ah-engine mesh send --to W1 --message-file m.md");
    assert!(!held(&v), "a reply to a question of a done workspace was held: {v}");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn every_unknown_state_fails_open() {
    let fx = fixture("unknown");
    // no summary at all
    assert!(!held(&run(&fx, "ah-engine mesh send --to W1 --message-file m.md")), "no summary: held");
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, Some(&fx.head), Some(&fx.head))}}));
    // a target no row names
    assert!(!held(&run(&fx, "ah-engine mesh send --to W9 --message-file m.md")), "an unknown target was held");
    // a send with no workspace target, and a command that is no send
    assert!(!held(&run(&fx, "ah-engine mesh send --to-primary --message-file m.md")), "a send to the Primary was held");
    assert!(!held(&run(&fx, "ah-engine mesh inbox --to W1")), "a read was held");
    assert!(!held(&run(&fx, "git log --to W1")), "an unrelated command was held");
    // a child session never sends work to a workspace
    assert!(!held(&run_env(&fx, "ah-engine mesh send --to W1 --message-file m.md", &[("DEVSWARM_SOURCE_BRANCH", "main")])), "a child session was held");
    // the checkout is gone: HEAD cannot be read
    std::fs::remove_dir_all(format!("{}/ws-1", fx.h)).unwrap();
    assert!(!held(&run(&fx, "ah-engine mesh send --to W1 --message-file m.md")), "an unreadable HEAD was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn the_switch_turns_the_block_off() {
    let fx = fixture("switch");
    write_summary(&fx, &json!({"workspaces": {"W1": row(&fx, Some(&fx.head), Some(&fx.head))}}));
    assert!(held(&run(&fx, "ah-engine mesh send --to W1 --message-file m.md")));
    let v = run_env(&fx, "ah-engine mesh send --to W1 --message-file m.md", &[("ANTIHALL_WORKSPACE_NO_REUSE", "0")]);
    assert!(!held(&v), "guards.workspaceNoReuse off still held: {v}");
    std::fs::remove_dir_all(&fx.h).ok();
}

/// A raw `worktree rm` stays blocked, but the block is an order: close it with the engine's workspace archive verb, never "ask the owner".
#[test]
fn the_raw_worktree_removal_block_orders_the_engine_close_and_never_asks_the_owner() {
    let fx = fixture("rawrm");
    let env = RequestEnv::from_pairs(vec![
        ("HOME".to_string(), fx.h.clone()),
        ("ORCA_AGENT_SESSION_ID".to_string(), "s-1".to_string()),
        ("ORCA_WORKTREE_ID".to_string(), "repo::/main".to_string()),
    ]);
    let ask = |cmd: &str| {
        let p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": fx.repo, "session_id": "s1", "hook_event_name": "PreToolUse"});
        format!("{:?}", ah_engine::script::run_forced("command", &p, &json!({}), "PreToolUse", &env))
    };
    let v = ask("orca worktree rm --worktree W1");
    assert!(v.contains("workspace archive") && v.contains("Do now"), "{v}");
    assert!(!v.contains("ask the owner before removing"), "{v}");
    // another destructive verb keeps the generic block
    let t = ask("orca terminal close --terminal x");
    assert!(t.contains("ask the owner before removing"), "{t}");
    std::fs::remove_dir_all(&fx.h).ok();
}
