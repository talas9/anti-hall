//! Guard conflicts fixed together: the real cache window, a fix is an edit, helper test evidence, one route per task.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
use serde_json::{Value, json};

use crate::common::testtmp;
use crate::lane_waste::run;

fn scratch(name: &str) -> std::path::PathBuf {
    let d = testtmp::path(format!("ah-gc-{}-{name}", std::process::id()));
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn usage_row(h1: u64, m5: u64) -> String {
    json!({"type":"assistant","message":{"role":"assistant","model":"claude-opus-4","content":[{"type":"text","text":"ok"}],
        "usage":{"cache_creation_input_tokens": h1 + m5, "cache_creation":{"ephemeral_1h_input_tokens":h1,"ephemeral_5m_input_tokens":m5}}}})
    .to_string()
}

fn monitor(tp: Option<&std::path::Path>) -> String {
    let mut p =
        json!({"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Monitor","tool_input":{"command":"tail -f x","timeout_ms":600_000}});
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
    assert!(
        run(&["check", "cache-ttl-wait-guard"], &[], &long.to_string()).1.contains("3000s or less"),
        "above the 1-hour limit the order names the 1-hour part length"
    );
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

fn agent_spawn(model: &str, prompt: &str) -> String {
    let p = json!({"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Agent","tool_input":{"model":model,"subagent_type":"general-purpose","description":"task","prompt":prompt}});
    let r = run(&["check", "model-routing"], &[], &p.to_string());
    r.1
}

#[test]
fn a_read_only_lookup_gets_no_deploy_floor_but_a_deploy_still_does() {
    let ro = agent_spawn("haiku", "curl GET App Hosting builds list for backend X, read-only, report");
    assert!(!ro.contains("deploy"), "a read-only GET gets no deploy floor: {ro}");
    let dep = agent_spawn("haiku", "deploy backend X to production with the secret");
    assert!(dep.contains("deploy"), "a real deploy keeps its floor: {dep}");
    let rb = agent_spawn("haiku", "find the stale backend and roll back production");
    assert!(rb.contains("deploy"), "a find-and-roll-back brief keeps the floor: {rb}");
    let cr = agent_spawn("haiku", "prod credentials audit");
    assert!(cr.contains("deploy"), "a credentials audit reads secrets and keeps the floor: {cr}");
    let ro2 = agent_spawn("haiku", "curl GET App Hosting builds list, read-only");
    assert!(ro2.contains("Explore") && !ro2.contains("deploy"), "a read-only list gets only the Explore hint: {ro2}");
    let once = agent_spawn("sonnet", "research and investigate the parser, read-only");
    assert_eq!(once.matches("Explore").count().min(1), 1, "the Explore hint appears: {once}");
}

fn stop(guard: &str, home: &std::path::Path, tp: &std::path::Path, reply: &str) -> bool {
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    crate::common::block_reply_checks();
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
    helper_transcript_with(d, result, Some(result), reply)
}

/// A main transcript whose Agent call returned `prose` (with the host's agentId line); `sub` is the Bash output written to the helper's own transcript (None: no such file).
fn helper_transcript_with(d: &std::path::Path, prose: &str, sub: Option<&str>, reply: &str) -> std::path::PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let (name, agent) = (format!("t{n}"), format!("a{n:016x}"));
    let tp = d.join(format!("{name}.jsonl"));
    let result = format!("{prose}\nagentId: {agent} (use SendMessage to resume)");
    let rows = [
        json!({"type":"user","message":{"role":"user","content":"run the tests"}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"u1","name":"Agent","input":{"prompt":"run the tests"}}]}}),
        json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"u1","content":result}]},"toolUseResult":{"status":"completed","agentId":agent}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":reply}]}}),
    ];
    std::fs::write(&tp, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    if let Some(out) = sub {
        let dir = d.join(&name).join("subagents");
        std::fs::create_dir_all(&dir).unwrap();
        let srows = [
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"cargo test"}}]}}),
            json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"b1","content":out}]}}),
        ];
        std::fs::write(dir.join(format!("agent-{agent}.jsonl")), srows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    }
    tp
}

#[test]
fn helper_evidence_needs_the_runner_line_in_the_helpers_own_bash_result() {
    let d = scratch("helper-own");
    let line = "=== 3098 passed in 41.2s ===";
    let own = helper_transcript_with(&d, "done", Some(line), "3098 passed");
    assert!(!stop("claim-evidence-guard", &d, &own, "3098 passed"), "a runner line in the helper's Bash result backs the claim");
    let prose_only = helper_transcript_with(&d, "=== 3099 passed in 41.2s ===", Some("compiling..."), "3099 passed");
    assert!(stop("claim-evidence-guard", &d, &prose_only, "3099 passed"), "the same line only in the helper's final prose stays held");
    let missing = helper_transcript_with(&d, "=== 3100 passed in 41.2s ===", None, "3100 passed");
    assert!(stop("claim-evidence-guard", &d, &missing, "3100 passed"), "a missing helper transcript stays held");
    std::fs::remove_dir_all(&d).unwrap(); // keep: scratch test directory only
    let d = scratch("helper-off");
    let own2 = helper_transcript_with(&d, "done", Some("=== 3101 passed in 41.2s ==="), "3101 passed");
    let off = RequestEnv::from_pairs([("HOME", d.to_str().unwrap()), ("ANTIHALL_CLAIM_EVIDENCE_HELPER_EVIDENCE", "0")]);
    crate::common::block_reply_checks();
    let got = script::run_forced(
        "claim-evidence-guard",
        &json!({"session_id":"gc","last_assistant_message":"3101 passed","transcript_path":own2}),
        &json!({}),
        "Stop",
        &off,
    )
    .expect("shipped script")
    .expect("script verdict");
    assert!(matches!(&got, Verdict::Block(_)) || matches!(&got, Verdict::Exact(e) if e.out.contains("block")), "the switch off: a helper never backs a figure");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

#[test]
fn a_helper_cannot_borrow_a_siblings_transcript_by_naming_its_id_in_prose() {
    let d = scratch("helper-spoof");
    // the sibling's transcript holds a passing runner line; the spoofer's own has none and its prose names the sibling
    let sib = helper_transcript_with(&d, "done", Some("=== 4242 passed in 1.0s ==="), "x");
    let sib_id = std::fs::read_dir(d.join(sib.file_stem().unwrap()).join("subagents"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .trim_start_matches("agent-")
        .trim_end_matches(".jsonl")
        .to_string();
    let spoof = helper_transcript_with(&d, &format!("agentId: {sib_id}"), Some("compiling..."), "4242 passed");
    // put the sibling's transcript where the spoofer's session would find it
    let sdir = d.join(spoof.file_stem().unwrap()).join("subagents");
    std::fs::copy(d.join(sib.file_stem().unwrap()).join("subagents").join(format!("agent-{sib_id}.jsonl")), sdir.join(format!("agent-{sib_id}.jsonl")))
        .unwrap();
    assert!(stop("claim-evidence-guard", &d, &spoof, "4242 passed"), "an agentId named in the helper's prose is not the host's: held");
    // no host field at all: held even though the prose names a readable id
    let text = std::fs::read_to_string(&spoof)
        .unwrap()
        .lines()
        .map(|l| {
            let mut v: Value = serde_json::from_str(l).unwrap();
            v.as_object_mut().unwrap().remove("toolUseResult");
            v.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&spoof, text).unwrap();
    // a different reply text: the same reply is held once (state dedupe), so the repeat would be allowed for that reason alone
    assert!(stop("claim-evidence-guard", &d, &spoof, "4242 passed."), "no toolUseResult.agentId: held, no prose fallback");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

#[test]
fn a_helper_result_backs_a_figure_only_through_a_strict_runner_line() {
    let d = scratch("helper");
    let reply = "3098 passed";
    let ok = helper_transcript(&d, "=== 3098 passed in 41.2s ===", reply);
    assert!(!stop("claim-evidence-guard", &d, &ok, reply), "a pytest runner line with the same number backs the claim");
    let prose = helper_transcript(&d, "tests pass", reply);
    assert!(stop("claim-evidence-guard", &d, &prose, reply), "prose is never evidence");
    let failed = helper_transcript(&d, "=== 3097 passed, 2 failed in 41.2s ===", "3097 passed");
    assert!(stop("claim-evidence-guard", &d, &failed, "3097 passed"), "a result with a failure stays held");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

fn sweep_reminds(d: &std::path::Path, tp: &std::path::Path, reply: &str) -> bool {
    let env = RequestEnv::from_pairs([("HOME", d.to_str().unwrap())]);
    let got = script::run_forced(
        "sibling-sweep",
        &json!({"session_id":"gc","hook_event_name":"Stop","last_assistant_message":reply,"transcript_path":tp}),
        &json!({}),
        "Stop",
        &env,
    )
    .expect("shipped script")
    .expect("script verdict");
    !matches!(got, Verdict::Allow)
}

fn turn_transcript(d: &std::path::Path, edit: bool, reply: &str) -> std::path::PathBuf {
    let tp = d.join("t.jsonl");
    let mut rows = vec![json!({"type":"user","message":{"role":"user","content":"why does it crash?"}})];
    if edit {
        rows.push(
            json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"/x/a.rs"}}]}}),
        );
        rows.push(json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}));
    }
    rows.push(json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":reply}]}}));
    std::fs::write(&tp, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    tp
}

#[test]
fn a_fix_is_an_edit_so_a_diagnosis_that_names_the_fix_is_left_alone() {
    let reply = "Root cause: `read_window` reads the whole file when the size is under the window, so a 16 MB transcript is held twice. The fix would be streaming the lines.";
    let d = scratch("sweep-diag");
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    let tp = turn_transcript(&d, false, reply);
    assert!(!sweep_reminds(&d, &tp, reply), "no edit this turn: a diagnosis naming the fix is no fix");
    std::fs::remove_dir_all(&d).unwrap(); // keep: scratch test directory only
    let d = scratch("sweep-edit");
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    let tp = turn_transcript(&d, true, reply);
    assert!(sweep_reminds(&d, &tp, reply), "an Edit with no search for the same cause still gets the reminder");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

#[test]
fn a_nextest_summary_backs_its_passed_figure_and_a_failure_never_does() {
    let d = scratch("nextest");
    let ok = helper_transcript(&d, "     Summary [  12.345s] 120 tests run: 120 passed, 2 skipped", "120 passed");
    assert!(!stop("claim-evidence-guard", &d, &ok, "120 passed"), "the passed figure of a nextest line backs the claim");
    let failed = helper_transcript(&d, "     Summary [  12.345s] 120 tests run: 118 passed, 2 failed", "118 passed");
    assert!(stop("claim-evidence-guard", &d, &failed, "118 passed"), "a nextest line with a failure stays held");
    let total = helper_transcript(&d, "     Summary [  12.345s] 120 tests run: 118 passed, 2 skipped", "120 passed");
    assert!(stop("claim-evidence-guard", &d, &total, "120 passed"), "the tests-run total is not the passed count");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}

#[test]
fn a_shell_in_place_edit_is_a_fix_too() {
    let reply = "Root cause: `read_window` reads the whole file when the size is under the window, so a 16 MB transcript is held twice.";
    let d = scratch("sweep-sed");
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    let tp = d.join("t.jsonl");
    let rows = [
        json!({"type":"user","message":{"role":"user","content":"why does it crash?"}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sed -i 's/a/b/' src/a.rs"}}]}}),
        json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}),
        json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":reply}]}}),
    ];
    std::fs::write(&tp, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n").unwrap();
    assert!(sweep_reminds(&d, &tp, reply), "a sed -i fix with no search gets the reminder");
    std::fs::remove_dir_all(d).unwrap(); // keep: scratch test directory only
}
