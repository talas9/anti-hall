//! chain-of-command-guard (GH #1449): a workspace start that is part of a live lane's own job is refused (naming the lead and the mail
//! command), a fresh task or an override with a reason goes through, and the Primary's edits inside a live lane's checkout are held
//! unless the lead is silent. A summary under a scratch home with local Git checkouts.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]

use crate::common::testtmp;

use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};

struct Fx {
    h: String,
    repo: String,
}

fn fixture(tag: &str) -> Fx {
    let d = testtmp::path(format!("ah-coc-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    let h = std::fs::canonicalize(&d).unwrap().to_string_lossy().into_owned();
    let repo = format!("{h}/repo");
    std::fs::create_dir_all(&repo).unwrap();
    let o = std::process::Command::new("git").args(["-C", &repo, "init", "-q"]).env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
    assert!(o.status.success());
    let fx = Fx { h, repo };
    std::fs::create_dir_all(format!("{}/ws-1", fx.h)).unwrap();
    fx
}

fn write_summary(fx: &Fx, summary: &Value) {
    let key = ah_engine::meshw::ident::repo_key_for_worktree(&fx.repo).unwrap().unwrap();
    let dir = format!("{}/.anti-hall/devswarm/summaries", fx.h);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/{key}.json"), summary.to_string()).unwrap();
}

fn lane(fx: &Fx, working_on: &str, extra: Value) -> Value {
    let mut r = json!({"id": "LEAD1", "worktreePath": format!("{}/ws-1", fx.h), "gates": {}, "working_on": working_on});
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    json!({"workspaces": {"LEAD1": r}})
}

fn run(fx: &Fx, tool: &str, input: Value, env: &[(&str, &str)]) -> String {
    run_from(fx, &fx.repo, tool, input, env)
}

fn run_from(fx: &Fx, cwd: &str, tool: &str, input: Value, env: &[(&str, &str)]) -> String {
    let mut pairs = vec![("HOME".to_string(), fx.h.clone())];
    pairs.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let p = json!({"tool_name": tool, "tool_input": input, "cwd": cwd, "session_id": "s1", "hook_event_name": "PreToolUse"});
    let v = format!("{:?}", ah_engine::script::run_forced("chain-of-command-guard", &p, &json!({}), "PreToolUse", &RequestEnv::from_pairs(pairs)));
    // a long order is cut on the block line and saved whole in the details file under the scratch home: read it with the verdict
    let details = format!("{}/.anti-hall/block-details/chain-of-command-guard-s1.md", fx.h);
    let saved = std::fs::read_to_string(&details).unwrap_or_default();
    std::fs::remove_file(&details).ok();
    format!("{v}\n{saved}")
}

fn spawn(fx: &Fx, cmd: &str) -> String {
    run(fx, "Bash", json!({"command": cmd}), &[])
}

/// The same-job refusal of a start: a block, shown under the guard's visible name, saying the matter is a lane's unfinished job.
fn refused(v: &str) -> bool {
    v.contains("Block(") && v.contains("chain of command guard") && v.contains("unfinished job")
}

#[test]
fn a_start_that_is_part_of_a_live_lanes_job_is_refused_naming_the_lead() {
    let fx = fixture("refuse");
    write_summary(&fx, &lane(&fx, "fixing review comments of PR #1450", json!({})));
    // `create` is the other name of `spawn` (same code), so both names are held alike.
    for verb in ["spawn", "create"] {
        let v = spawn(&fx, &format!("ah-engine mesh {verb} fix/other -p \"also fix the thing from PR #1450\""));
        assert!(refused(&v) && v.contains("LEAD1") && v.contains("mesh send --to LEAD1"), "{verb}: {v}");
    }
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_fresh_task_unclear_matter_orca_and_finished_lanes_go_through() {
    let fx = fixture("fresh");
    write_summary(&fx, &lane(&fx, "fixing review comments of PR #1450", json!({})));
    for cmd in [
        "ah-engine mesh spawn fix/other -p \"a new feature, issue #2222\"",
        "ah-engine mesh spawn fix/other -p \"tidy the docs\"",
        "ah-engine mesh spawn fix/other",
        "orca worktree create fix/other -p \"also PR #1450\"",
        "ls -la",
    ] {
        let v = spawn(&fx, cmd);
        assert!(!refused(&v), "{cmd}: {v}");
    }
    write_summary(&fx, &lane(&fx, "fixing PR #1450", json!({"gates": {"done": true}})));
    assert!(!refused(&spawn(&fx, "ah-engine mesh spawn x -p \"PR #1450\"")), "a done lane still counted as live");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn an_override_needs_a_reason() {
    let fx = fixture("override");
    write_summary(&fx, &lane(&fx, "PR #1450", json!({})));
    let v = spawn(&fx, "ah-engine mesh spawn x -p \"PR #1450\" --override");
    assert!(v.contains("needs a reason"), "{v}");
    let v = spawn(&fx, "ah-engine mesh spawn x -p \"PR #1450\" --override \"separate prod incident\"");
    assert!(!refused(&v) && !v.contains("needs a reason"), "{v}");
    std::fs::remove_dir_all(&fx.h).ok();
}

#[test]
fn a_primary_edit_inside_a_live_lane_is_held_unless_the_lead_is_silent() {
    let fx = fixture("edit");
    let f = format!("{}/ws-1/src/a.rs", fx.h);
    write_summary(&fx, &lane(&fx, "work", json!({})));
    let v = run(&fx, "Edit", json!({"file_path": f}), &[]);
    assert!(v.contains("live lane") && v.contains("mesh send --to LEAD1"), "{v}");
    let other = format!("{}/repo/a.rs", fx.h);
    assert!(!run(&fx, "Edit", json!({"file_path": other}), &[]).contains("live lane"), "an edit outside every lane was held");
    assert!(!run(&fx, "Edit", json!({"file_path": f}), &[("DEVSWARM_SOURCE_BRANCH", "b")]).contains("live lane"), "a child was held");
    write_summary(&fx, &lane(&fx, "work", json!({"directUnread": 2, "oldestDirectUnreadTs": 1000})));
    assert!(!run(&fx, "Edit", json!({"file_path": f}), &[]).contains("live lane"), "a silent lead still locked the Primary out");
    std::fs::remove_dir_all(&fx.h).ok();
}

/// Owner order "an agent shouldn't ever be not allowed to submit dogfood report": with a live lane the Primary still files an anti-hall
/// report, as the command or as a write of the dogfood inbox (locks in today's behaviour).
#[test]
fn an_anti_hall_report_is_never_held_by_a_live_lane() {
    let fx = fixture("dogfood");
    write_summary(&fx, &lane(&fx, "fix #12 on branch fix/x", json!({"branch": "fix/x"})));
    for cmd in
        ["ah-engine defect dogfood --check chain-of-command-guard --text 'held: fix #12 on fix/x'", "ah-engine defect report --sym 'fix #12' --repro 'fix/x'"]
    {
        let v = spawn(&fx, cmd);
        assert!(!refused(&v) && !v.contains("live lane"), "{cmd}: {v}");
    }
    let inbox = format!("{}/.anti-hall/dogfood-inbox.ndjson", fx.h);
    for tool in ["Write", "Edit"] {
        let v = run(&fx, tool, json!({"file_path": inbox, "content": "{}"}), &[]);
        assert!(!refused(&v) && !v.contains("live lane"), "{tool}: {v}");
    }
    std::fs::remove_dir_all(&fx.h).ok();
}

/// T-388 B (field report): the Primary's own mesh partitions (every row on its own checkout, e.g. the app's builder row next to its
/// `primary-…` row) and its own session's row are never a lane, for edits and for starts; a real lane is still held.
#[test]
fn the_primarys_own_checkout_and_session_rows_are_never_a_lane() {
    let fx = fixture("self");
    let lane_file = format!("{}/ws-1/src/a.rs", fx.h);
    std::fs::create_dir_all(format!("{}/ws-2", fx.h)).unwrap();
    let mut s = lane(&fx, "work", json!({}));
    s["workspaces"]["76cf862f-4dbd-4a14-904b-b84c8e255743"] =
        json!({"id": "76cf862f-4dbd-4a14-904b-b84c8e255743", "worktreePath": fx.repo, "gates": {}, "working_on": "PR #7777"});
    s["workspaces"]["primary-63f9261d"] = json!({"id": "primary-63f9261d", "worktreePath": format!("{}/", fx.repo), "gates": {}});
    s["workspaces"]["SELFSESSION"] = json!({"id": "SELFSESSION", "worktreePath": format!("{}/ws-2", fx.h), "sessionId": "s1", "gates": {}});
    write_summary(&fx, &s);
    let own = format!("{}/HANDOVER.md", fx.repo);
    let v = run(&fx, "Write", json!({"file_path": own}), &[]);
    assert!(!v.contains("live lane"), "the Primary's own checkout was taken for a lane: {v}");
    let v = run(&fx, "Edit", json!({"file_path": format!("{}/ws-2/x.rs", fx.h)}), &[]);
    assert!(!v.contains("live lane"), "the caller's own session row was taken for a lane: {v}");
    let v = run(&fx, "Edit", json!({"file_path": lane_file}), &[]);
    assert!(v.contains("live lane") && v.contains("LEAD1"), "a real lane is no longer held: {v}");
    assert!(!refused(&spawn(&fx, "ah-engine mesh spawn x -p \"PR #7777\"")), "a start was refused against the Primary's own row");
    std::fs::remove_dir_all(&fx.h).ok();
}

fn fixture_git(fx: &Fx, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-C", &fx.repo, "-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn linked_lane(fx: &Fx, wt: &str) {
    fixture_git(fx, &["commit", "--allow-empty", "-qm", "base"]);
    fixture_git(fx, &["worktree", "add", "-q", "-b", "lane", wt]);
    assert!(std::path::Path::new(&wt).join(".git").is_file());
}

#[test]
fn registered_linked_lane_with_no_session_keeps_its_own_checkout() {
    let fx = fixture("linked-worker");
    let wt = format!("{}/linked", fx.h);
    linked_lane(&fx, &wt);
    let mut sum = json!({"workspaces":{
        "MAIN":{"worktreePath":fx.repo, "working_on":"PR #7777"},
        "WORKER":{"worktreePath":wt, "sessionId":null, "working_on":"PR #8888"},
        "OTHER":{"worktreePath":format!("{}/ws-1",fx.h)}
    }});
    write_summary(&fx, &sum);
    let check = |cwd: &str, env: &[(&str, &str)]| {
        for (root, lead) in [(&wt, None), (&fx.repo, Some("MAIN")), (&format!("{}/ws-1", fx.h), Some("OTHER"))] {
            let v = run_from(&fx, cwd, "Edit", json!({"file_path":format!("{root}/src/x.rs")}), env);
            assert_eq!(v.contains("live lane"), lead.is_some(), "{cwd} {root}: {v}");
            if let Some(id) = lead {
                assert!(v.contains(id), "{v}");
            }
        }
        let start = |issue| run_from(&fx, cwd, "Bash", json!({"command":format!("ah-engine mesh spawn x -p \"PR #{issue}\"")}), env);
        assert!(!refused(&start(8888)));
        let v = start(7777);
        assert!(refused(&v), "{cwd}: {v}");
    };
    check(&wt, &[("CLAUDE_PROJECT_DIR", &wt)]);
    check(&wt, &[]);
    check(&fx.repo, &[("CLAUDE_PROJECT_DIR", &wt)]);
    sum["workspaces"]["WORKER"]["gates"] = json!({"done":true});
    write_summary(&fx, &sum);
    check(&wt, &[]);
    sum["workspaces"]["WORKER"]["gates"] = json!({});
    sum["workspaces"]["WORKER"]["sessionId"] = json!("s1");
    write_summary(&fx, &sum);
    check(&fx.repo, &[]);
}

#[test]
fn codex_primary_in_an_external_clone_uses_the_clone_summary_for_identity() {
    let fx = fixture("external-clone");
    let clone = format!("{}/external", fx.h);
    fixture_git(&fx, &["commit", "--allow-empty", "-qm", "base"]);
    fixture_git(&fx, &["clone", "-q", "--no-hardlinks", &fx.repo, &clone]);
    let own = ah_engine::meshw::ident::primary_workspace_id(&fx.repo).unwrap();
    let context = Fx { h: fx.h.clone(), repo: clone.clone() };
    let mut sum = json!({"workspaces":{
        (own.clone()):{"worktreePath":fx.repo, "sessionId":"s1", "working_on":"PR #7777"},
        "CLONE":{"worktreePath":clone, "sessionId":null, "working_on":"PR #8888"}
    }});
    write_summary(&context, &sum);
    let main = run_from(&fx, &clone, "Write", json!({"file_path":format!("{}/.anti-hall/progress/new.md",fx.repo)}), &[]);
    assert!(!main.contains("live lane"), "{main}");
    let edit = run_from(&fx, &clone, "Edit", json!({"file_path":"src/x.rs"}), &[]);
    assert!(edit.contains("live lane") && edit.contains("CLONE"), "{edit}");
    let start = run_from(&fx, &clone, "Bash", json!({"command":"ah-engine mesh spawn x -p 'PR #8888'"}), &[]);
    assert!(refused(&start), "{start}");

    // No matching session, but the clone is registered to a different session.
    // Only the unique, path-verified main partition can identify the Primary.
    sum["workspaces"][&own]["sessionId"] = Value::Null;
    sum["workspaces"]["CLONE"]["sessionId"] = json!("other");
    write_summary(&context, &sum);
    let start = run_from(&fx, &clone, "Bash", json!({"command":"ah-engine mesh spawn x -p 'PR #8888'"}), &[]);
    assert!(refused(&start), "{start}");

    // Without a session on either row the caller is the registered clone worker.
    sum["workspaces"]["CLONE"]["sessionId"] = Value::Null;
    write_summary(&context, &sum);
    let worker = |path: &str| run_from(&fx, &clone, "Edit", json!({"file_path":path}), &[]);
    assert!(!worker("src/lib.rs").contains("live lane"));
    assert!(worker(&format!("{}/src/lib.rs", fx.repo)).contains("live lane"));
}

#[test]
fn two_possible_primary_partitions_leave_the_external_clone_identity_unknown() {
    let fx = fixture("ambiguous");
    let clone = format!("{}/external", fx.h);
    let other = format!("{}/other", fx.h);
    fixture_git(&fx, &["init", "-q", &clone]);
    fixture_git(&fx, &["init", "-q", &other]);
    let context = Fx { h: fx.h.clone(), repo: clone.clone() };
    let id = |dir| ah_engine::meshw::ident::primary_workspace_id(dir).unwrap();
    write_summary(
        &context,
        &json!({"workspaces":{
            (id(&fx.repo)):{"worktreePath":fx.repo, "sessionId":null},
            (id(&other)):{"worktreePath":other, "sessionId":null},
            "CLONE":{"worktreePath":clone, "sessionId":null}
        }}),
    );
    for root in [&fx.repo, &other] {
        let v = run_from(&fx, &clone, "Write", json!({"file_path":format!("{root}/.anti-hall/progress/new.md")}), &[]);
        assert!(!v.contains("live lane"), "{v}");
    }
}

#[test]
fn duplicate_session_rows_prefer_the_checkout_containing_cwd() {
    let fx = fixture("duplicate-session");
    let wt = format!("{}/linked", fx.h);
    linked_lane(&fx, &wt);
    write_summary(
        &fx,
        &json!({"workspaces":{
            "A":{"worktreePath":fx.repo, "sessionId":"s1", "working_on":"PR #7777"},
            "Z":{"worktreePath":wt, "sessionId":"s1", "working_on":"PR #8888"}
        }}),
    );
    let start = |issue| run_from(&fx, &wt, "Bash", json!({"command":format!("ah-engine mesh spawn x -p 'PR #{issue}'")}), &[]);
    assert!(!refused(&start(8888)));
    let v = start(7777);
    assert!(refused(&v), "{v}");
}

#[test]
fn duplicate_sessions_cannot_turn_a_cd_into_a_nested_lane_identity() {
    let fx = fixture("nested-duplicate");
    // A missing session record would let coSilent bypass the ownership check.
    let sessions = std::path::Path::new(&fx.h).join(".claude/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("s1.json"), json!({"sessionId":"s1","pid":std::process::id()}).to_string()).unwrap();
    let wt = format!("{}/.wt/lane", fx.repo);
    linked_lane(&fx, &wt);
    write_summary(
        &fx,
        &json!({"workspaces":{
            "MAIN":{"worktreePath":fx.repo,"sessionId":"s1","working_on":"PR #7777"},
            "LANE":{"worktreePath":wt,"sessionId":"s1","working_on":"PR #8888"}
        }}),
    );
    let main = run_from(&fx, &wt, "Write", json!({"file_path":format!("{}/.anti-hall/progress/new.md",fx.repo)}), &[]);
    assert!(!main.contains("live lane"), "{main}");
    let lane = run_from(&fx, &wt, "Edit", json!({"file_path":"src/lib.rs"}), &[]);
    assert!(lane.contains("live lane") && lane.contains("LANE"), "{lane}");
    let start = run_from(&fx, &wt, "Bash", json!({"command":"ah-engine mesh spawn x -p 'PR #8888'"}), &[]);
    assert!(refused(&start), "{start}");
}

#[test]
fn duplicate_sessions_without_a_matching_checkout_do_not_pick_a_caller() {
    let fx = fixture("no-match");
    write_summary(
        &fx,
        &json!({"workspaces":{
            "A":{"worktreePath":format!("{}/ws-1", fx.h),"sessionId":"s1","working_on":"PR #7777"},
            "B":{"worktreePath":format!("{}/ws-2", fx.h),"sessionId":"s1","working_on":"PR #8888"}
        }}),
    );
    for issue in [7777, 8888] {
        assert!(!refused(&spawn(&fx, &format!("ah-engine mesh spawn x -p 'PR #{issue}'"))));
    }
}

#[test]
fn nested_lane_with_a_served_workspace_id_keeps_its_checkout() {
    let fx = fixture("nested-served");
    let wt = format!("{}/.wt/lane", fx.repo);
    linked_lane(&fx, &wt);
    let id = "76cf862f-4dbd-4a14-904b-b84c8e255743";
    write_summary(
        &fx,
        &json!({"workspaces":{
            "MAIN":{"worktreePath":fx.repo,"sessionId":null,"working_on":"PR #7777"},
            (id):{"worktreePath":wt,"sessionId":null,"working_on":"PR #8888"}
        }}),
    );
    let env = [("DEVSWARM_BUILDER_ID", id)];
    let edit = |path: &str| run_from(&fx, &wt, "Edit", json!({"file_path":path}), &env);
    assert!(!edit("src/lib.rs").contains("live lane"));
    assert!(edit(&format!("{}/src/lib.rs", fx.repo)).contains("live lane"));
}

#[test]
fn nested_lane_uuid_without_a_session_is_not_the_codex_primary() {
    let fx = fixture("nested-uuid");
    let wt = format!("{}/.wt/lane", fx.repo);
    linked_lane(&fx, &wt);
    let id = "76cf862f-4dbd-4a14-904b-b84c8e255743";
    write_summary(
        &fx,
        &json!({"workspaces":{
            "MAIN":{"worktreePath":fx.repo,"sessionId":null,"working_on":"PR #7777"},
            (id):{"worktreePath":wt,"sessionId":null,"working_on":"PR #8888"}
        }}),
    );
    let edit = |path: &str, env: &[(&str, &str)]| run_from(&fx, &wt, "Edit", json!({"file_path":path}), env);
    assert!(!edit(&format!("{}/src/lib.rs", fx.repo), &[]).contains("live lane"));
    assert!(edit("src/lib.rs", &[]).contains(id));
    let start = run_from(&fx, &wt, "Bash", json!({"command":"ah-engine mesh spawn x -p 'PR #8888'"}), &[]);
    assert!(refused(&start), "{start}");
    assert!(!edit("src/lib.rs", &[("CLAUDE_PROJECT_DIR", &wt)]).contains("live lane"));
    assert!(edit(&format!("{}/src/lib.rs", fx.repo), &[("CLAUDE_PROJECT_DIR", &wt)]).contains("live lane"));
}

/// A cd into a real linked worktree must not exchange the Primary's identity with that lane.
#[test]
fn cd_into_a_nested_worktree_keeps_the_primary_at_the_main_checkout() {
    let fx = fixture("cd");
    let wt = format!("{}/.wt/lane", fx.repo);
    linked_lane(&fx, &wt);
    let clone = format!("{}/.wt/clone", fx.repo);
    fixture_git(&fx, &["clone", "-q", "--no-hardlinks", &fx.repo, &clone]);
    let vendor = format!("{wt}/vendor");
    fixture_git(&fx, &["init", "-q", &vendor]);
    let own = ah_engine::meshw::ident::primary_workspace_id(&wt).unwrap();
    write_summary(
        &fx,
        &json!({"workspaces":{
            "MAIN":{"worktreePath":fx.repo, "working_on":"PR #7777", "gates":{}},
            "CLONE":{"worktreePath":clone, "working_on":"PR #9999", "gates":{}},
            (own.clone()):{"worktreePath":wt,"working_on":"PR #8888","gates":{}}
        }}),
    );
    let vendored_clone = format!("{clone}/vendor");
    fixture_git(&fx, &["init", "-q", &vendored_clone]);
    for cwd in [&clone, &vendored_clone] {
        let main = run_from(&fx, cwd, "Write", json!({"file_path":format!("{}/.anti-hall/progress/day/new.md", fx.repo)}), &[]);
        assert!(!main.contains("live lane"), "{main}");
        let edit = run_from(&fx, cwd, "Edit", json!({"file_path":"src/lib.rs"}), &[]);
        assert!(edit.contains("live lane") && edit.contains("CLONE"), "{cwd}: {edit}");
    }
    for (cwd, env) in [(&wt, vec![]), (&vendor, vec![]), (&vendor, vec![("CLAUDE_PROJECT_DIR", fx.repo.as_str())])] {
        for rel in [".anti-hall/progress/day/new.md", "src/main.rs"] {
            let v = run_from(&fx, cwd, "Write", json!({"file_path":format!("{}/{rel}", fx.repo)}), &env);
            assert!(!v.contains("live lane"), "main checkout was taken for a lane from {cwd}: {v}");
        }
        let v = run_from(&fx, cwd, "Edit", json!({"file_path":"src/lib.rs"}), &env);
        assert!(v.contains("live lane") && v.contains(&own), "lane edit from {cwd} must go to its own lead: {v}");
        let start = |issue| run_from(&fx, cwd, "Bash", json!({"command":format!("ah-engine mesh spawn x -p \"PR #{issue}\"")}), &env);
        assert!(!refused(&start(7777)));
        let v = start(8888);
        assert!(refused(&v), "{cwd}: {v}");
    }
    std::fs::remove_dir_all(&fx.h).ok();
}

/// #1490: an outer lane must not claim a write to the Primary's checkout
/// via a symlink, even when no component under the checkout exists yet.
#[test]
fn a_primary_owns_its_canonical_checkout_but_not_a_nested_lane() {
    let fx = fixture("canonical");
    let alias = format!("{}/alias", fx.h);
    std::os::unix::fs::symlink(&fx.repo, &alias).unwrap();
    let nested = format!("{}/lane", fx.repo);
    std::fs::create_dir_all(&nested).unwrap();
    let status = std::process::Command::new("git").args(["-C", &nested, "init", "-q"]).env("GIT_CONFIG_GLOBAL", "/dev/null").status().unwrap();
    assert!(status.success());
    let summary = json!({"workspaces": {
        "OUTER": {"worktreePath": fx.h, "gates": {}},
        "SELF": {"worktreePath": alias, "gates": {}},
        "NESTED": {"worktreePath": nested, "gates": {}}
    }});
    write_summary(&fx, &summary);
    for path in [format!("{alias}/.anti-hall/progress/day/new.md"), format!("{alias}/src/new.rs"), format!("{}/src/new.rs", fx.repo)] {
        let v = run(&fx, "Write", json!({"file_path": path}), &[]);
        assert!(!v.contains("live lane"), "{path}: {v}");
    }
    let v = run(&fx, "Write", json!({"file_path": format!("{alias}/lane/.anti-hall/progress/new.md")}), &[]);
    assert!(v.contains("live lane") && v.contains("NESTED"), "a distinct nested checkout must keep its lane: {v}");
    let v = run(&fx, "Edit", json!({"file_path": format!("{}/other.txt", fx.h)}), &[]);
    assert!(v.contains("live lane") && v.contains("OUTER"), "the enclosing lane must retain its own files: {v}");
    std::fs::remove_dir_all(&fx.h).ok();
}

/// T-388 C: an edit under the caller's own checkout's `.anti-hall/` (handovers, history, progress, tasks) never goes through the
/// guard. An enclosing row cannot claim any of the Primary's files. The lane retains its own state.
#[test]
fn the_primarys_own_anti_hall_state_is_never_held() {
    let fx = fixture("state");
    let mut s = json!({"workspaces": {}});
    s["workspaces"]["OUTER"] = json!({"id": "OUTER", "worktreePath": fx.h, "gates": {}});
    s["workspaces"]["LEAD1"] = json!({"id": "LEAD1", "worktreePath": format!("{}/ws-1", fx.h), "gates": {}});
    write_summary(&fx, &s);
    let held = |v: &str| v.contains("live lane");
    for f in [".anti-hall/handovers/2026-12-16/x/HANDOVER.md", ".anti-hall/history/INDEX.md", ".anti-hall/progress/a.md"] {
        let v = run(&fx, "Write", json!({"file_path": format!("{}/{f}", fx.repo)}), &[]);
        assert!(!held(&v), "{f}: {v}");
    }
    let patch = "*** Begin Patch\n*** Update File: .anti-hall/tasks/t.md\n*** End Patch";
    assert!(!held(&run(&fx, "apply_patch", json!({"command": patch}), &[])), "a relative patch of own state was held");
    assert!(!held(&run(&fx, "Edit", json!({"file_path": format!("{}/src/a.rs", fx.repo)}), &[])), "an enclosing lane cannot claim the Primary's checkout");
    assert!(held(&run(&fx, "Edit", json!({"file_path": format!("{}/ws-1/.anti-hall/x.md", fx.h)}), &[])), "a lane's own state was exempt");
    let mixed = format!("*** Begin Patch\n*** Update File: .anti-hall/a.md\n*** Update File: {}/ws-1/src/b.rs\n*** End Patch", fx.h);
    assert!(held(&run(&fx, "apply_patch", json!({"command": mixed}), &[])), "an exempt path let a held one through");
    std::fs::remove_dir_all(&fx.h).ok();
}

/// T-388 A: when the Primary's CURRENT turn is the owner's own typed message (the owner-force consent record, still the session's
/// latest turn), both parts let the action through. Any later turn, a subagent's call, no marked turn, or the switch off: held.
#[test]
fn the_owners_own_turn_lifts_both_parts_and_nothing_else_does() {
    use ah_engine::ownerforce;
    let fx = fixture("owner");
    write_summary(&fx, &lane(&fx, "fixing review comments of PR #1450", json!({})));
    ownerforce::arm(None);
    ownerforce::set_anchor_override(Some((6161, 99)));
    ownerforce::set_nested_override(Some(false));
    let sid = format!("coc-owner-{}", std::process::id());
    let call = |tool: &str, input: Value, extra: Value, env: &[(&str, &str)]| {
        let mut pairs = vec![("HOME".to_string(), fx.h.clone())];
        pairs.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let mut p = json!({"tool_name": tool, "tool_input": input, "cwd": fx.repo, "session_id": sid, "hook_event_name": "PreToolUse"});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        let v = format!("{:?}", ah_engine::script::run_forced("chain-of-command-guard", &p, &json!({}), "PreToolUse", &RequestEnv::from_pairs(pairs)));
        std::fs::remove_file(format!("{}/.anti-hall/block-details/chain-of-command-guard-{sid}.md", fx.h)).ok();
        v.contains("Block(")
    };
    let edit = |extra: Value, env: &[(&str, &str)]| call("Edit", json!({"file_path": format!("{}/ws-1/src/a.rs", fx.h)}), extra, env);
    let start = || call("Bash", json!({"command": "ah-engine mesh spawn x -p \"also PR #1450\""}), json!({}), &[]);
    ownerforce::record_prompt(&sid, "fix it in that lane yourself");
    assert!(edit(json!({}), &[]) && start(), "a prompt with no marked turn lifted the guard");
    ownerforce::note_turn(&sid);
    ownerforce::record_prompt(&sid, "fix it in that lane yourself");
    assert!(!edit(json!({}), &[]), "the owner's own turn did not lift the edit hold");
    assert!(!start(), "the owner's own turn did not lift the start refusal");
    assert!(edit(json!({"agent_id": "a1", "agent_type": "general-purpose"}), &[]), "a subagent inherited the owner's lift");
    std::fs::write(format!("{}/.anti-hall/settings.json", fx.h), r#"{"guards":{"chainOfCommandOwnerLift":false}}"#).unwrap();
    assert!(edit(json!({}), &[]), "the switch off still lifted the hold");
    std::fs::remove_file(format!("{}/.anti-hall/settings.json", fx.h)).unwrap();
    assert!(!edit(json!({}), &[]), "the switch back on");
    ownerforce::note_turn(&sid); // any later turn (mail, a notice, a resume, a Stop): no longer the owner's
    assert!(edit(json!({}), &[]) && start(), "a later turn kept the owner's lift");
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
    std::fs::remove_dir_all(&fx.h).ok();
}
