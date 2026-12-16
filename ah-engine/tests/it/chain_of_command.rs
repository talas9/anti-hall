//! chain-of-command-guard (GH #1449): a workspace start that is part of a live lane's own job is refused (naming the lead and the mail
//! command), a fresh task or an override with a reason goes through, and the Primary's edits inside a live lane's checkout are held
//! unless the lead is silent. A summary under a scratch home; no git needed (the lane's branch is only read when it has git files).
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
    let mut pairs = vec![("HOME".to_string(), fx.h.clone())];
    pairs.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    let p = json!({"tool_name": tool, "tool_input": input, "cwd": fx.repo, "session_id": "s1", "hook_event_name": "PreToolUse"});
    format!("{:?}", ah_engine::script::run_forced("chain-of-command-guard", &p, &json!({}), "PreToolUse", &RequestEnv::from_pairs(pairs)))
}

fn spawn(fx: &Fx, cmd: &str) -> String {
    run(fx, "Bash", json!({"command": cmd}), &[])
}

fn refused(v: &str) -> bool {
    v.contains("chain-of-command") && v.contains("unfinished job")
}

#[test]
fn a_start_that_is_part_of_a_live_lanes_job_is_refused_naming_the_lead() {
    let fx = fixture("refuse");
    write_summary(&fx, &lane(&fx, "fixing review comments of PR #1450", json!({})));
    let v = spawn(&fx, "ah-engine mesh spawn fix/other -p \"also fix the thing from PR #1450\"");
    assert!(refused(&v) && v.contains("LEAD1") && v.contains("mesh send --to LEAD1"), "{v}");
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
    for cmd in [
        "ah-engine defect dogfood --check chain-of-command-guard --text 'held: fix #12 on fix/x'",
        "ah-engine defect report --sym 'fix #12' --repro 'fix/x'",
    ] {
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
