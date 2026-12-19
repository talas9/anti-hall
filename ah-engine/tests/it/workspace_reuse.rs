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

/// The Primary's project (`repo`, a main checkout) and a workspace checkout (`ws-1`, a linked worktree of it on branch `work`) with one
/// commit of its own; returns the fixture.
fn fixture(tag: &str) -> Fx {
    let h = home(tag);
    let repo = format!("{h}/repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(format!("{repo}/f.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "base"]);
    let ws = format!("{h}/ws-1");
    git(&repo, &["worktree", "add", "-q", "-b", "work", &ws]);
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
    run_in(fx, &fx.repo, cmd, extra)
}

fn run_in(fx: &Fx, cwd: &str, cmd: &str, extra: &[(&str, &str)]) -> String {
    let mut pairs = vec![("HOME".to_string(), fx.h.clone())];
    pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let env = RequestEnv::from_pairs(pairs);
    let p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": cwd, "session_id": "s1", "hook_event_name": "PreToolUse"});
    format!("{:?}", ah_engine::script::run_forced("workspace-reuse-guard", &p, &json!({}), "PreToolUse", &env))
}

fn run(fx: &Fx, cmd: &str) -> String {
    run_env(fx, cmd, &[])
}

/// The hold shows a short line; its full text (the order to close the workspace) is the block-details file under the test home.
fn held(v: &str) -> bool {
    v.contains("workspace reuse guard") && v.contains("Block(")
}

fn block_text(fx: &Fx, v: &str) -> String {
    let dir = format!("{}/.anti-hall/block-details", fx.h);
    let files: String = std::fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| std::fs::read_to_string(e.path()).ok()).collect()).unwrap_or_default();
    format!("{v}\n{files}")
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
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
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
    assert!(v.contains("ah-engine workspace archive --id W1"), "{v}");
    assert!(!v.contains("ask the owner before removing"), "{v}");
    // another destructive verb keeps the generic block
    let t = ask("orca orchestration reset");
    assert!(t.contains("ask the owner before removing"), "{t}");
    std::fs::remove_dir_all(&fx.h).ok();
}

// ---- Orca sends (Point 4 of the T-386 review): no mesh row; the poller's finished-checkout record and two list lookups decide ----

/// The poller's record: the checkout `ws-1` finished at `head` (`<home>/.anti-hall/ah-engine/ghrt/finished.json`).
fn write_finished(fx: &Fx, head: &str) {
    let ws = format!("{}/ws-1", fx.h);
    write_finished_map(fx, &[(ws.as_str(), "work", head)]);
}

/// The record with these `(root, branch, head)` entries.
fn write_finished_map(fx: &Fx, entries: &[(&str, &str, &str)]) {
    let dir = format!("{}/.anti-hall/ah-engine/ghrt", fx.h);
    std::fs::create_dir_all(&dir).unwrap();
    let mut m = serde_json::Map::new();
    for (root, branch, head) in entries {
        m.insert((*root).to_string(), json!({"branch": branch, "head": head, "number": 7, "ts": 1}));
    }
    std::fs::write(format!("{dir}/finished.json"), Value::Object(m).to_string()).unwrap();
}

/// A fake `orca` answering `agent list` (one chat of the checkout, in `state`) and `terminal list` (one handle of the checkout).
fn fake_orca(fx: &Fx, state: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let ws = format!("{}/ws-1", fx.h);
    let wid = format!("repo-1::{ws}");
    let agents = json!({"ok": true, "result": {"agents": [{"orcaSessionId": "chat-1", "kind": "chat", "state": state, "worktreeId": wid}]}});
    let terms = json!({"ok": true, "result": {"terminals": [{"handle": "term_1", "worktreeId": wid, "worktreePath": ws}]}});
    let p = format!("{}/orca", fx.h);
    let body =
        format!("#!/bin/sh\ncase \"$1\" in\n  agent) cat <<'EOF1'\n{agents}\nEOF1\n;;\n  terminal) cat <<'EOF2'\n{terms}\nEOF2\n;;\n  *) exit 1;;\nesac\n");
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn run_orca(fx: &Fx, cmd: &str, state: &str) -> String {
    let bin = fake_orca(fx, state);
    run_env(fx, cmd, &[("ORCA_CLI_COMMAND", bin.as_str()), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_AGENT_SESSION_ID", "primary-chat")])
}

fn wid(fx: &Fx) -> String {
    format!("repo-1::{}/ws-1", fx.h)
}

#[test]
fn an_orca_send_to_a_finished_workspace_is_held_by_chat_id_terminal_handle_and_worktree_id() {
    let fx = fixture("orca-held");
    write_finished(&fx, &fx.head);
    let w = wid(&fx);
    for cmd in [
        "orca agent send orca_session_id:chat-1 \"do the next task\" --json".to_string(),
        "orca agent send chat-1 \"do the next task\"".to_string(),
        "orca agent send --id chat-1 --text 'do the next task'".to_string(),
        "orca terminal send --terminal term_1 --text 'run the next task' --enter".to_string(),
        "orca orchestration send --to term_1 --subject next --body-file -".to_string(),
        format!("orca orchestration dispatch --to '{w}' --task t2"),
        format!("orca terminal send --terminal '{w}' --text 'more work' --enter"),
    ] {
        let v = run_orca(&fx, &cmd, "done");
        assert!(held(&v), "an Orca send to a finished workspace was not held ({cmd}): {v}");
    }
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn every_allowed_orca_send_goes_through() {
    let fx = fixture("orca-allow");
    let w = wid(&fx);
    let cmd = format!("orca orchestration send --to '{w}' --subject next --body-file -");
    // nothing recorded: the poller has not seen the merge
    assert!(!held(&run_orca(&fx, &cmd, "done")), "a workspace with no finished record was held");
    // finished at another commit than the checkout's: it moved on (review fixes)
    write_finished(&fx, "0000000000000000000000000000000000000001");
    assert!(!held(&run_orca(&fx, &cmd, "done")), "a workspace whose HEAD moved was held");
    // finished, agent waiting or blocked: the send is its answer
    write_finished(&fx, &fx.head);
    assert!(held(&run_orca(&fx, &cmd, "done")), "control: finished and done is held");
    for state in ["waiting", "blocked"] {
        assert!(!held(&run_orca(&fx, &cmd, state)), "a {state} agent's workspace was held");
        assert!(!held(&run_orca(&fx, "orca agent send chat-1 'yes, go ahead'", state)), "an answer to a {state} agent was held");
    }
    // finished, a pending question from it: the send answers it
    let mut primary = json!({"id": "primary-x", "worktreePath": fx.repo, "gates": {}, "pendingQuestions": [{"from": w, "ts": 1}]});
    primary["sessionId"] = json!(null);
    write_summary(&fx, &json!({"workspaces": {"primary-x": primary}}));
    assert!(!held(&run_orca(&fx, &cmd, "done")), "an answer to a pending question was held");
    std::fs::remove_dir_all(format!("{}/.anti-hall/devswarm", fx.h)).ok();
    // a short progress question
    assert!(!held(&run_orca(&fx, "orca agent send chat-1 'are you done with the cleanup?'", "done")), "a short question was held");
    assert!(held(&run_orca(&fx, "orca agent send chat-1 'now start the cleanup.'", "done")), "a statement was taken for a question");
    // anything unknown: no such chat or handle, no Orca at all, a missing checkout
    assert!(!held(&run_orca(&fx, "orca agent send chat-9 'new work'", "done")), "an unknown chat was held");
    assert!(!held(&run_orca(&fx, "orca terminal send --terminal term_9 --text x --enter", "done")), "an unknown handle was held");
    assert!(!held(&run(&fx, "orca agent send chat-1 'new work'")), "a send with no Orca to ask was held");
    std::fs::remove_dir_all(format!("{}/ws-1", fx.h)).unwrap();
    assert!(!held(&run_orca(&fx, &cmd, "done")), "a missing checkout was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn the_orca_hold_reads_the_same_on_both_hosts() {
    use ah_engine::dispatch::table as t;
    for host in ["claude", "codex"] {
        assert!(t::entries(host, "PreToolUse").iter().any(|e| e.id == "workspace-reuse-guard"), "{host}: the guard is wired");
    }
    // the check answers one payload shape for both hosts (a Bash tool call with a `command`), so one run covers each
    let fx = fixture("orca-hosts");
    write_finished(&fx, &fx.head);
    let w = wid(&fx);
    let v = run_orca(&fx, &format!("orca orchestration send --to '{w}' --subject s"), "done");
    assert!(held(&v) && block_text(&fx, &v).contains("close it"), "{v}");
    std::fs::remove_dir_all(&fx.h).ok();
}

// ---- the review of PR 1448 (T-387): findings 3 to 11 ----

/// A fake `orca` whose lists never answer in time; every call is logged to `<home>/orca-calls`.
fn hung_orca(fx: &Fx) -> String {
    use std::os::unix::fs::PermissionsExt;
    let p = format!("{}/orca", fx.h);
    let body = format!("#!/bin/sh\necho \"$1\" >> {}/orca-calls\nsleep 6\n", fx.h);
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn calls(fx: &Fx) -> usize {
    std::fs::read_to_string(format!("{}/orca-calls", fx.h)).map_or(0, |t| t.lines().count())
}

#[test]
fn a_hung_lookup_fails_open_inside_the_hook_clock_and_an_empty_record_asks_nothing() {
    let fx = fixture("orca-hung");
    let bin = hung_orca(&fx);
    let env = [("ORCA_CLI_COMMAND", bin.as_str()), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_AGENT_SESSION_ID", "primary-chat")];
    // an empty record: no lookup is started at all
    write_finished_map(&fx, &[]);
    let t = std::time::Instant::now();
    assert!(!held(&run_env(&fx, "orca terminal send --terminal term_1 --text 'new work'", &env)));
    assert_eq!(calls(&fx), 0, "an empty finished record still started a lookup");
    assert!(t.elapsed().as_millis() < 1500, "{:?}", t.elapsed());
    // a record with the checkout: the first lookup hangs, is cut at op_timeout_ms, and the second is not tried
    write_finished(&fx, &fx.head);
    let t = std::time::Instant::now();
    let v = run_env(&fx, "orca terminal send --terminal term_1 --text 'new work'", &env);
    let ms = t.elapsed().as_millis();
    assert!(!held(&v), "a send whose lookups hang was held: {v}");
    // The hook clock is 2000 ms with the shipped scale of 1 (bound 700 + 1200 = 1900 ms). A test build multiplies every script
    // child-process limit by `script.exec_timeout_scale` (.cargo/config.toml, 5), so the one lookup that is tried is cut at
    // 700 x scale (measured 3506 ms at scale 5, 1.5 s at scale 1): the bound scales with it. A second lookup would add a whole
    // further op_timeout x scale and still fail, and `calls` below pins that it is not tried.
    let scale = ah_engine::defaults::num("script.exec_timeout_scale").max(1);
    let bound = ah_engine::defaults::num("workspace_reuse.op_timeout_ms") * scale + 1200;
    assert!(ms < u128::from(bound), "a hung lookup outlasts its cut ({bound} ms at scale {scale}): {ms} ms");
    assert_eq!(calls(&fx), 1, "the second lookup was tried after the first failed");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_main_checkout_and_the_senders_own_checkout_are_never_finished() {
    let fx = fixture("orca-main");
    let main_id = format!("repo-1::{}", fx.repo);
    // the Primary's own main checkout, on dev after a dev to main merge: its record is real, the hold is not
    write_finished_map(&fx, &[(fx.repo.as_str(), "work", &git(&fx.repo, &["rev-parse", "HEAD"]))]);
    let cmd = format!("orca orchestration send --to '{main_id}' --subject report --body-file -");
    assert!(!held(&run_orca(&fx, &cmd, "done")), "a main checkout was held");
    // a linked checkout is held for the Primary, but not for itself
    write_finished(&fx, &fx.head);
    let ws = format!("{}/ws-1", fx.h);
    let cmd = format!("orca orchestration send --to '{}' --subject next --body-file -", wid(&fx));
    assert!(held(&run_orca(&fx, &cmd, "done")), "control: a linked finished checkout is held");
    let bin = fake_orca(&fx, "done");
    let own = run_in(&fx, &ws, &cmd, &[("ORCA_CLI_COMMAND", bin.as_str()), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_AGENT_SESSION_ID", "x")]);
    assert!(!held(&own), "a send to the sender's own checkout was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_superproject_is_finished_only_when_its_submodule_on_a_branch_is_too() {
    let fx = fixture("orca-sub");
    let ws = format!("{}/ws-1", fx.h);
    std::fs::write(format!("{ws}/.gitmodules"), "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n").unwrap();
    let sub = format!("{ws}/sub");
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    std::fs::write(format!("{sub}/s.txt"), "s\n").unwrap();
    git(&sub, &["add", "."]);
    git(&sub, &["commit", "-qm", "sub"]);
    let sub_head = git(&sub, &["rev-parse", "HEAD"]);
    let cmd = format!("orca orchestration send --to '{}' --subject next --body-file -", wid(&fx));
    let super_only = [(ws.as_str(), "work", fx.head.as_str())];
    write_finished_map(&fx, &super_only);
    assert!(!held(&run_orca(&fx, &cmd, "done")), "a merged superproject with an unfinished submodule on a branch was held");
    write_finished_map(&fx, &[(ws.as_str(), "work", fx.head.as_str()), (sub.as_str(), "main", sub_head.as_str())]);
    assert!(held(&run_orca(&fx, &cmd, "done")), "control: both finished is held");
    // a submodule whose own record is at another commit: not finished
    write_finished_map(&fx, &[(ws.as_str(), "work", fx.head.as_str()), (sub.as_str(), "main", fx.head.as_str())]);
    assert!(!held(&run_orca(&fx, &cmd, "done")), "a submodule record at another commit was taken for the submodule");
    // a detached submodule is not judged
    git(&sub, &["checkout", "-q", "--detach"]);
    write_finished_map(&fx, &super_only);
    assert!(held(&run_orca(&fx, &cmd, "done")), "a detached submodule blocked the hold");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn an_answer_prefix_is_let_through_and_the_hold_names_it() {
    let fx = fixture("orca-answer");
    write_finished(&fx, &fx.head);
    let v = run_orca(&fx, "orca agent send chat-1 'Yes, go ahead and run the whole migration now.'", "done");
    assert!(held(&v) && block_text(&fx, &v).contains("Answer:"), "a plain statement was not held, or the hold does not name the prefix: {v}");
    for cmd in [
        "orca agent send chat-1 'Answer: yes, go ahead and run the whole migration now.'",
        "orca orchestration send --to term_1 --subject s --body 'Answer: use the second option'",
    ] {
        assert!(!held(&run_orca(&fx, cmd, "done")), "an answer was held: {cmd}");
    }
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_correction_to_an_agent_that_is_still_working_is_allowed() {
    let fx = fixture("orca-working");
    write_finished(&fx, &fx.head);
    let cmd = "orca agent send chat-1 'stop, revert the last commit'";
    assert!(held(&run_orca(&fx, cmd, "done")), "control: a done agent is held");
    assert!(!held(&run_orca(&fx, cmd, "working")), "a working agent was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn selector_prefixes_and_the_start_verbs_are_read() {
    let fx = fixture("orca-verbs");
    write_finished(&fx, &fx.head);
    let (w, ws) = (wid(&fx), format!("{}/ws-1", fx.h));
    for cmd in [
        format!("orca orchestration send --to '@worktree:{w}' --subject s --body-file -"),
        format!("orca orchestration send --to=id:{w} --subject s --body-file -"),
        format!("orca orchestration send --to path:{ws} --subject s --body-file -"),
        format!("orca orchestration worker-start --agent claude --worktree id:{w} --spec 'new task'"),
        "orca orchestration worker-start --terminal term_1 --spec-file spec.md".to_string(),
        format!("orca agent launch --agent claude --worktree path:{ws} --prompt 'new task'"),
    ] {
        assert!(held(&run_orca(&fx, &cmd, "done")), "not held: {cmd}");
    }
    // a worker started in a workspace that does not exist yet names no finished one
    assert!(!held(&run_orca(&fx, "orca orchestration worker-start --agent claude --worktree new-child --spec x", "done")));
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn each_send_is_judged_alone_and_the_body_decides() {
    let fx = fixture("orca-each");
    write_finished(&fx, &fx.head);
    let w = wid(&fx);
    // a question as the subject, the work in a body file: held
    assert!(held(&run_orca(&fx, &format!("orca orchestration send --to '{w}' --subject 'status?' --body-file work.md"), "done")));
    assert!(held(&run_orca(&fx, &format!("orca orchestration send --to '{w}' --subject 'status?' --body 'now rewrite the parser.'"), "done")));
    // the subject alone, a real question: allowed
    assert!(!held(&run_orca(&fx, &format!("orca orchestration send --to '{w}' --subject 'status?'"), "done")));
    // one question does not free a second send of work to the same target
    let two = format!("orca orchestration send --to '{w}' --subject 'status?' && orca orchestration send --to '{w}' --subject next --body-file -");
    assert!(held(&run_orca(&fx, &two, "done")), "a question freed the work send of the same command");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_reused_path_on_another_branch_is_not_the_finished_checkout() {
    let fx = fixture("orca-branch");
    write_finished(&fx, &fx.head);
    let cmd = "orca agent send chat-1 'start the next task'";
    assert!(held(&run_orca(&fx, cmd, "done")), "control");
    // a fresh workspace at the same path and commit (a fast-forward merge): another branch
    git(&format!("{}/ws-1", fx.h), &["checkout", "-q", "-b", "fresh"]);
    assert!(!held(&run_orca(&fx, cmd, "done")), "a fresh branch at the same commit was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn an_interrupt_and_a_send_with_no_text_are_never_held() {
    let fx = fixture("orca-interrupt");
    write_finished(&fx, &fx.head);
    assert!(held(&run_orca(&fx, "orca terminal send --terminal term_1 --text 'npm run build' --enter", "done")), "control");
    assert!(!held(&run_orca(&fx, "orca terminal send --terminal term_1 --interrupt", "done")), "an interrupt was held");
    assert!(!held(&run_orca(&fx, "orca orchestration send --to term_1 --subject s --interrupt --body-file -", "done")), "an interrupt send was held");
    assert!(!held(&run_orca(&fx, "orca terminal send --terminal term_1 --enter", "done")), "a bare Enter was held");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_mesh_send_to_the_primary_or_an_answer_is_never_held() {
    let fx = fixture("mesh-way-through");
    let main_head = git(&fx.repo, &["rev-parse", "HEAD"]);
    let mut primary = row(&fx, Some(&main_head), Some(&main_head));
    primary["id"] = json!("P1");
    primary["sessionId"] = json!("sess-p1");
    primary["worktreePath"] = json!(fx.repo);
    write_summary(&fx, &json!({"workspaces": {"P1": primary, "W1": row(&fx, Some(&fx.head), Some(&fx.head))}}));
    let ws = format!("{}/ws-1", fx.h);
    assert!(!held(&run_in(&fx, &ws, "ah-engine mesh send --to P1 --message 'the work is done.'", &[])), "a report to the Primary was held");
    assert!(!held(&run_in(&fx, &ws, "ah-engine mesh send --to W1 --message 'a note.'", &[])), "a send to the sender's own checkout was held");
    // the way through the hold names works on this path too, on the command line and in a file
    assert!(held(&run(&fx, "ah-engine mesh send --to W1 --message 'start the next task.'")), "control");
    assert!(!held(&run(&fx, "ah-engine mesh send --to W1 --message 'Answer: use the second option.'")), "an answer was held");
    std::fs::write(format!("{}/a.md", fx.repo), "Answer: use the second option.\n").unwrap();
    std::fs::write(format!("{}/t.md", fx.repo), "Start the next task.\n").unwrap();
    assert!(!held(&run(&fx, "ah-engine mesh send --to W1 --message-file a.md")), "an answer in a file was held");
    assert!(held(&run(&fx, "ah-engine mesh send --to W1 --message-file t.md")), "work in a file went through");
    // work from stdin is not freed by a question in the subject
    assert!(held(&run(&fx, "orca orchestration send --to W1 --subject 'status?' --body-file -")), "a question subject freed the work on stdin");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn mesh_completion_does_not_follow_a_new_branch_or_recreated_checkout() {
    let fx = fixture("mesh-fresh");
    let ws = format!("{}/ws-1", fx.h);
    write_summary(&fx, &json!({"workspaces":{"W1":row(&fx, Some(&fx.head), Some(&fx.head))}}));
    let cmd = "orca orchestration send --to W1 --body work";
    assert!(held(&run(&fx, cmd)));
    git(&ws, &["checkout", "-q", "-b", "fresh"]);
    assert!(!held(&run(&fx, cmd)));
    git(&fx.repo, &["worktree", "move", &ws, &format!("{}/old", fx.h)]);
    git(&fx.repo, &["worktree", "add", "-q", &ws, "work"]);
    assert!(!held(&run(&fx, cmd)));
}

#[test]
fn a_fifo_body_is_unreadable_without_waiting_for_a_writer() {
    let fx = fixture("fifo");
    write_summary(&fx, &json!({"workspaces":{"W1":row(&fx, Some(&fx.head), Some(&fx.head))}}));
    let path = format!("{}/body", fx.repo);
    assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        tx.send(run(&fx, "orca orchestration send --to W1 --body-file body")).ok();
    });
    let result = rx.recv_timeout(std::time::Duration::from_secs(5));
    if result.is_err() {
        // Unstick a regressed blocking open so the test itself always finishes.
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(path).ok();
    }
    assert!(held(&result.unwrap()));
    reader.join().unwrap();
}
