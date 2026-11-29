//! The JEV sweep tests that need the mesh store (a registry slot `ah-mesh` fills) and the realtime/stray writers: they cross layers, so
//! they run in the facade, which links every crate (#848).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)] // a test crate: a panic is the failure report

use ah_engine::jev::assist::iso_ms;
use ah_engine::jev::cascade::{MODEL_LOCK, TEST_MODEL};
use ah_engine::jev::settings::Env;
use ah_engine::jev::sweep::{Rt, sweep, sweep_rt};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_790_000_000_000;
const MIN: i64 = 60_000;

fn home(tag: &str) -> PathBuf {
    ah_engine::init(); // the mesh store and plan writers are a registry slot
    let h = crate::common::testtmp::path(format!("ah-sweep-{tag}-{}", std::process::id()));
    ah_core::discard::harmless(std::fs::remove_dir_all(&h));
    std::fs::create_dir_all(&h).unwrap();
    h
}

fn env(w: &str, l: &str, s: &str) -> Env {
    Env::from_pairs([
        ("ANTIHALL_JEV", "1"),
        ("CLAUDE_PLUGIN_OPTION_JEV_INTEGRATION_DEVSWARM_WAIT_KIND", w),
        ("CLAUDE_PLUGIN_OPTION_JEV_INTEGRATION_DEVSWARM_LOOP", l),
        ("CLAUDE_PLUGIN_OPTION_JEV_INTEGRATION_DEVSWARM_STEP_MAP", s),
    ])
}

fn lim(k: &str) -> i64 {
    ah_core::defaults::raw("sweep.limits").get(k).and_then(ah_core::defaults::V::as_integer).unwrap_or(0)
}

fn put(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn tool(t: i64, cmd: &str) -> String {
    json!({"type": "assistant", "timestamp": iso_ms(t as u64), "message": {"content": [{"type": "tool_use", "name": "Bash", "input": {"command": cmd}}]}})
        .to_string()
}

fn said(t: i64, text: &str) -> String {
    json!({"type": "assistant", "timestamp": iso_ms(t as u64), "message": {"content": [{"type": "text", "text": text}]}}).to_string()
}

/// A child `kid` whose plan has been quiet for `quiet_min`, with `tools` transcript lines, in a scratch home.
fn fixture(h: &Path, plan: Value, transcript: &[String]) {
    let base = h.join(".anti-hall/devswarm");
    put(base.join("plans/kid.json"), &plan.to_string());
    put(base.join("workspaces/kid.json"), &json!({"id": "kid", "worktreePath": "/nonexistent/wt/kid", "sessionId": "sess-1"}).to_string());
    put(h.join(".claude/projects/-nonexistent-wt-kid/sess-1.jsonl"), &(transcript.join("\n") + "\n"));
}

fn plan(quiet_min: i64) -> Value {
    let t = NOW - quiet_min * MIN;
    json!({"v": 1, "key": "kid", "id": "kid", "created_at": t - 5 * MIN, "step_ts": t, "steps": [
        {"n": 1, "text": "write the parser", "status": "done", "ts": t - MIN, "started_at": t - 5 * MIN},
        {"n": 2, "text": "wire the cache", "status": "doing", "ts": t, "started_at": t}], "summaries": []})
}

fn six_tools(from: i64) -> Vec<String> {
    let mut v: Vec<String> = (0..6).map(|i| tool(from + i * MIN, &format!("cargo test {i}"))).collect();
    v.push(said(from + 7 * MIN, "waiting for the next step"));
    v
}

fn mesh_store(h: &Path, rows: &[(&str, i64, &str, bool)]) {
    let dir = h.join(".anti-hall/devswarm/store");
    std::fs::create_dir_all(&dir).unwrap();
    let c = rusqlite::Connection::open(dir.join("devswarm.db")).unwrap();
    c.execute_batch("CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, workspace_id TEXT NOT NULL, ts INTEGER NOT NULL, hash TEXT, body TEXT, sender TEXT, recipient TEXT, mtype TEXT, urgency TEXT, is_heartbeat INTEGER, needs_reply INTEGER, orig_hash TEXT, instance_nonce TEXT, seq INTEGER, UNIQUE(hash));").unwrap();
    for (i, (partition, ts, sender, ask)) in rows.iter().enumerate() {
        c.execute(
            "INSERT INTO messages (workspace_id, ts, hash, body, sender, recipient, mtype, needs_reply, seq) VALUES (?1, ?2, ?3, 'hello', ?4, ?1, 'direct', ?5, ?6)",
            rusqlite::params![partition, ts, format!("h{i}"), sender, i32::from(*ask), i as i64 + 1],
        )
        .unwrap();
    }
}

fn rows(h: &Path) -> Vec<Value> {
    std::fs::read_to_string(h.join(".anti-hall/logs/jev-evidence.ndjson")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn model_says(reply: &'static str, seen: Arc<Mutex<Vec<String>>>) {
    *TEST_MODEL.lock().unwrap() = Some(Box::new(move |c| {
        seen.lock().unwrap().push(c.input.to_string());
        ah_engine::judge::cli::CliOutcome { result: Ok(reply.to_string()), ms: 9 }
    }));
}

fn stray_file(h: &Path) -> PathBuf {
    h.join(".anti-hall/devswarm/stray/kid.json")
}

/// The straying state the supervisor wrote for `kid`: one warned `signal` on step 2 (stall or burn), as Node's `evaluateChild` leaves it.
fn stray_with(h: &Path, signal: &str) {
    let key = format!("{signal}:2:1");
    let st = json!({"v": 1, "key": "kid", "id": "kid", "worktreePath": null, "warned": {key.clone(): {"at": NOW, "n": 1, "signal": signal, "step": 2}},
        "perStep": {format!("{signal}:2"): 1}, "active": [{"key": key, "signal": signal, "step": 2, "reason": "no step progress 40m", "at": NOW, "n": 1}], "updated_at": NOW});
    put(stray_file(h), &st.to_string());
}

fn stray(h: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(stray_file(h)).unwrap()).unwrap()
}

fn sup_log(h: &Path) -> Vec<Value> {
    std::fs::read_to_string(h.join(".anti-hall/logs/devswarm-supervision.ndjson"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn loop_fixture(h: &Path, tail_min: i64) {
    let start = NOW - tail_min * MIN;
    let mut p = plan(80);
    p["steps"][1]["started_at"] = json!(start);
    p["step_ts"] = json!(NOW - 100 * MIN);
    let mut t: Vec<String> = (0..11).map(|i| tool(NOW - 50 * MIN + i * MIN, "cargo test -p x")).collect();
    t.push(tool(NOW - 30 * MIN, "git reset --hard HEAD"));
    fixture(h, p, &t);
}

/// The realtime facts a snapshot would map to (the snapshot-to-`Rt` mapping lives in the dswire layer).
fn rt_snap(finished: bool, paused: bool, ci: Option<(bool, &str)>) -> Rt {
    Rt { finished, paused, ci: ci.map(|(r, w)| (r, w.to_string())), pr: ci.map(|_| 12) }
}

#[test]
fn a_quiet_child_with_a_question_unanswered_by_its_parent_is_decided_by_rule_and_logged() {
    let _g = MODEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("unanswered");
    fixture(&h, plan(40), &six_tools(NOW - 45 * MIN));
    mesh_store(&h, &[("kid", NOW - 90 * MIN, "parent", false), ("parent", NOW - 50 * MIN, "kid", true)]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    model_says(r#"{"answer":true,"confidence":0.9,"evidence_ref":"tool_calls.1"}"#, seen.clone());
    let r = sweep(&h, &env("on", "off", "off"), NOW);
    *TEST_MODEL.lock().unwrap() = None;
    assert!(seen.lock().unwrap().is_empty(), "a rule decided; no model was called");
    assert_eq!(r["children"], 1);
    let d = &r["decided"][0];
    assert_eq!(
        (d["integration"].as_str(), d["phase"].as_str(), d["label"].as_str(), d["rule"].as_str()),
        (Some("devswarmWaitKind"), Some("rule"), Some("waiting"), Some("unanswered_question_to_parent"))
    );
    let log = rows(&h);
    assert_eq!((log.len(), log[0]["child"].as_str()), (1, Some("kid")));
    let present: Vec<&str> = log[0]["present"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(present.contains(&"mesh_coverage") && present.contains(&"unanswered_q_to_parent") && present.contains(&"tool_calls"), "{present:?}");
}

#[test]
fn a_quiet_child_with_no_outside_reason_is_asked_with_a_pack_of_its_own_transcript_and_mesh() {
    let _g = MODEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("ask");
    fixture(&h, plan(40), &six_tools(NOW - 45 * MIN));
    mesh_store(&h, &[("kid", NOW - 90 * MIN, "parent", false)]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    model_says(r#"{"answer":true,"confidence":0.9,"evidence_ref":"tool_calls.2"}"#, seen.clone());
    let r = sweep(&h, &env("on", "off", "off"), NOW);
    *TEST_MODEL.lock().unwrap() = None;
    let d = &r["decided"][0];
    assert_eq!(
        (d["phase"].as_str(), d["source"].as_str(), d["label"].as_str(), d["actionable"].as_bool()),
        (Some("asked"), Some("haiku"), Some("stuck"), Some(true))
    );
    let input = seen.lock().unwrap()[0].clone();
    assert!(
        input.contains("No step progress for 40m")
            && input.contains("cargo test 1")
            && input.contains("waiting for the next step")
            && input.contains("mesh_coverage = 1"),
        "{input}"
    );
    // the same subject is not asked again until the re-ask window passes
    let again = sweep(&h, &env("on", "off", "off"), NOW + MIN);
    assert_eq!(again["decided"].as_array().unwrap().len(), 0);
    let later = sweep(&h, &env("on", "off", "off"), NOW + lim("reask_ms") + MIN);
    assert_eq!(later["decided"].as_array().unwrap().len(), 1);
}

#[test]
fn a_waiting_rule_answer_says_so_with_full_confidence_and_a_shadow_integration_changes_nothing() {
    let h = home("act-rule");
    fixture(&h, plan(40), &six_tools(NOW - 45 * MIN));
    mesh_store(&h, &[("kid", NOW - 90 * MIN, "parent", false), ("parent", NOW - 50 * MIN, "kid", true)]);
    stray_with(&h, "idle");
    sweep(&h, &env("on", "off", "off"), NOW);
    assert_eq!(
        stray(&h)["active"][0]["jev"],
        json!([{"integration": "devswarmWaitKind", "verdict": "waiting on CI/owner/peer, not stuck", "confidence": 1.0, "supports": false}])
    );
    let sh = home("act-shadow");
    fixture(&sh, plan(40), &six_tools(NOW - 45 * MIN));
    mesh_store(&sh, &[("kid", NOW - 90 * MIN, "parent", false), ("parent", NOW - 50 * MIN, "kid", true)]);
    stray_with(&sh, "idle");
    let before = std::fs::read_to_string(stray_file(&sh)).unwrap();
    let r = sweep(&sh, &env("shadow", "off", "off"), NOW);
    assert_eq!(r["decided"][0]["acted"], Value::Null);
    assert_eq!(std::fs::read_to_string(stray_file(&sh)).unwrap(), before, "shadow writes nothing");
    assert!(sup_log(&sh).is_empty());
}

#[test]
fn a_looping_answer_joins_the_stall_warning_and_a_lower_confidence_than_the_floor_is_not_acted_on() {
    let _g = MODEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("act-loop-host");
    loop_fixture(&h, 100);
    stray_with(&h, "stall");
    model_says(r#"{"answer":true,"confidence":0.87,"evidence_ref":"repeats.1"}"#, Arc::new(Mutex::new(Vec::new())));
    let r = sweep(&h, &env("off", "on", "off"), NOW);
    assert_eq!(
        (r["decided"][0]["actionable"].as_bool(), r["decided"][0]["acted"].clone()),
        (Some(true), Value::Null),
        "0.87 clears the gate but not Loop's 0.9 floor"
    );
    assert!(stray(&h)["active"][0]["jev"].is_null());
    ah_core::discard::harmless(std::fs::remove_file(h.join(".anti-hall/devswarm/jev-sweep-state.json")));
    model_says(r#"{"answer":true,"confidence":0.93,"evidence_ref":"repeats.1"}"#, Arc::new(Mutex::new(Vec::new())));
    let r = sweep(&h, &env("off", "on", "off"), NOW);
    *TEST_MODEL.lock().unwrap() = None;
    assert_eq!(r["decided"][0]["acted"], "annotated");
    assert_eq!(stray(&h)["active"][0]["jev"], json!([{"integration": "devswarmLoop", "verdict": "looping", "confidence": 0.93, "supports": true}]));
    assert_eq!(stray(&h)["active"].as_array().unwrap().len(), 1, "no advisory warning when a warning exists");
    // agree is Node's: a looping verdict disagrees with Loop's baseline (not looping)
    assert_eq!(sup_log(&h).iter().find(|e| e["type"] == "jev").unwrap()["agree"], false);
}

#[test]
fn the_realtime_state_answers_archived_paused_and_ci_without_the_sweep_deriving_them_again() {
    let run = |tag: &str, snap: Rt| {
        let h = home(tag);
        fixture(&h, plan(40), &six_tools(NOW - 45 * MIN));
        mesh_store(&h, &[("kid", NOW - 90 * MIN, "parent", false)]);
        let r = sweep_rt(&h, &env("on", "off", "off"), NOW, None, Some(&|_id, _wt| Some(snap.clone())));
        (r["decided"][0]["rule"].clone(), r["decided"][0]["label"].clone())
    };
    assert_eq!(run("rt-archived", rt_snap(true, false, None)).0, "child_archived");
    assert_eq!(run("rt-paused", rt_snap(false, true, None)), (json!("workspace_paused"), json!("waiting")));
    assert_eq!(run("rt-ci", rt_snap(false, false, Some((true, "running")))).0, "ci_running");
    // a finished CI run is a fact too, and decides nothing: the model is the one asked
    let _g = MODEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    model_says(r#"{"answer":true,"confidence":0.9,"evidence_ref":"tool_calls.1"}"#, Arc::new(Mutex::new(Vec::new())));
    let (rule, label) = run("rt-ci-pass", rt_snap(false, false, Some((false, "passing"))));
    *TEST_MODEL.lock().unwrap() = None;
    assert_eq!((rule, label), (Value::Null, json!("stuck")));
}
