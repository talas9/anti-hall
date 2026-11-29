//! Guard conflicts fixed together: the real cache window, a fix is an edit, helper test evidence, one route per task.
//! Written without a cargo run on a loaded machine: not yet executed.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
use serde_json::{Value, json};

use crate::common::testtmp;
use crate::lane_waste::run;

fn scratch(name: &str) -> std::path::PathBuf {
    let d = testtmp::path(format!("ah-gc-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn usage_row(h1: u64, m5: u64) -> String {
    json!({"type":"assistant","message":{"role":"assistant","model":"claude-opus-4","content":[{"type":"text","text":"ok"}],
        "usage":{"cache_creation_input_tokens": h1 + m5, "cache_creation":{"ephemeral_1h_input_tokens":h1,"ephemeral_5m_input_tokens":m5}}}}).to_string()
}

fn monitor(tp: Option<&std::path::Path>) -> String {
    let mut p = json!({"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Monitor","tool_input":{"command":"tail -f x","timeout_ms":600_000}});
    if let Some(t) = tp {
        p["transcript_path"] = json!(t);
    }
    run(&["check", "cache-ttl-wait-guard"], &[], &p.to_string()).1
}

#[test]
fn the_cache_wait_limit_follows_the_sessions_real_cache_window() {
    let d = scratch("ttl");
    let one = d.join("one.jsonl");
    std::fs::write(&one, format!("{}\n", usage_row(5000, 0))).unwrap();
    assert!(monitor(Some(&one)).trim().is_empty(), "a 600 s wait is inside a 1-hour window");
    let five = d.join("five.jsonl");
    std::fs::write(&five, format!("{}\n", usage_row(0, 5000))).unwrap();
    assert!(monitor(Some(&five)).contains("240s or less"), "a 5-minute row keeps the order");
    assert!(monitor(None).contains("240s or less"), "no transcript keeps the order");
    let mixed = d.join("mixed.jsonl");
    std::fs::write(&mixed, format!("{}\n", usage_row(5000, 10))).unwrap();
    assert!(monitor(Some(&mixed)).contains("240s or less"), "a row with 5-minute entries is not a 1-hour session");
    let long = json!({"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Monitor","transcript_path":one,"tool_input":{"command":"tail -f x","timeout_ms":4_000_000}});
    assert!(run(&["check", "cache-ttl-wait-guard"], &[], &long.to_string()).1.contains("3000s or less"), "above the 1-hour limit the order names the 1-hour part length");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

fn agent_spawn(model: &str, prompt: &str) -> String {
    let p = json!({"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Agent","tool_input":{"model":model,"subagent_type":"general-purpose","description":"task","prompt":prompt}});
    run(&["check", "model-routing-guard"], &[], &p.to_string()).1
}

#[test]
fn a_read_only_lookup_gets_no_deploy_floor_but_a_deploy_still_does() {
    let ro = agent_spawn("haiku", "curl GET App Hosting builds list for backend X, read-only, report");
    assert!(!ro.contains("deploy"), "a read-only GET gets no deploy floor: {ro}");
    let dep = agent_spawn("haiku", "deploy backend X to production with the secret");
    assert!(dep.contains("deploy"), "a real deploy keeps its floor: {dep}");
    let once = agent_spawn("sonnet", "research and investigate the parser, read-only");
    assert_eq!(once.matches("Explore").count().min(1), 1, "the Explore hint appears: {once}");
}

fn stop(guard: &str, home: &std::path::Path, tp: &std::path::Path, reply: &str) -> bool {
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    let got = script::run_forced(guard, &json!({"session_id":"gc","last_assistant_message":reply,"transcript_path":tp}), &json!({}), "Stop", &env)
        .expect("shipped script")
        .expect("script verdict");
    match &got {
        Verdict::Block(_) => true,
        Verdict::Exact(e) => serde_json::from_str::<Value>(&e.out).is_ok_and(|v| v["decision"] == "block"),
        _ => false,
    }
}

fn helper_transcript(d: &std::path::Path, result: &str, reply: &str) -> std::path::PathBuf {
    let tp = d.join("t.jsonl");
    let rows = [
        json!({"type":"user","message":{"role":"user","content":"run the tests"}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"u1","name":"Agent","input":{"prompt":"run the tests"}}]}}),
        json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"u1","content":result}]}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":reply}]}}),
    ];
    std::fs::write(&tp, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    tp
}

#[test]
fn a_helper_result_backs_a_figure_only_through_a_strict_runner_line() {
    let d = scratch("helper");
    let reply = "3098 passed";
    let ok = helper_transcript(&d, "=== 3098 passed in 41.2s ===", reply);
    assert!(!stop("claim-evidence-guard", &d, &ok, reply), "a pytest runner line with the same number backs the claim");
    let prose = helper_transcript(&d, "tests pass", reply);
    assert!(stop("claim-evidence-guard", &d, &prose, reply), "prose is never evidence");
    let failed = helper_transcript(&d, "=== 3098 passed, 2 failed in 41.2s ===", reply);
    assert!(stop("claim-evidence-guard", &d, &failed, reply), "a result with a failure stays held");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}
