//! Tests of the agent tracker on fixture transcripts: a normal agent, a hung one, a looping one, a token burner with no commits, a
//! drifting one, a subagent, DevSwarm workspaces (and none), the cooldowns, the outcomes and the hook-side delivery.
use super::*;
use crate::reqenv::RequestEnv;
use crate::telemetry::emit;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

const MIN: u64 = 60_000;

fn home(tag: &str) -> PathBuf {
    let d = crate::testtmp::child("ah-test-agents", format!("{tag}-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent dir is the goal state
    std::fs::create_dir_all(d.join(".claude/projects/p")).unwrap();
    d
}

fn now0() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn env(h: &Path, now: u64) -> Env {
    Env {
        home: h.to_path_buf(),
        now_ms: now,
        plugin_root: None,
        use_cli: false,
        // These are plain reminder routing cases; the nudge loop has its own tests. The ladder's signal switches (stall, idle wake,
        // parallel) are set here as the signal tests need them (stall defaults to on, GH #518; the others are off by default, #515 #517).
        settings: Settings {
            home: h.to_string_lossy().to_string(),
            env: HashMap::from([
                ("ANTIHALL_AGENT_NUDGE".into(), "false".into()),
                ("ANTIHALL_NUDGES_STALL".into(), "true".into()),
                ("ANTIHALL_NUDGES_IDLE_WAKE".into(), "true".into()),
                ("ANTIHALL_NUDGES_PARALLEL".into(), "true".into()),
            ]),
        },
        act: true,
        spawn_env: std::sync::Arc::new(|_, _| crate::procid::SpawnRead::Unset), // hermetic: a session's host is whatever a test sets, never the test runner's own environment
        hosts: Default::default(),
    }
}

fn iso(ms: u64) -> String {
    crate::checks::agent_scan::iso_utc(ms as f64)
}

fn sess(h: &Path, id: &str) -> PathBuf {
    h.join(".claude/projects/p").join(format!("{id}.jsonl"))
}

fn write(p: &Path, lines: &[String]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, lines.join("\n") + "\n").unwrap();
}

fn append(p: &Path, lines: &[String]) {
    let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
    writeln!(f, "{}", lines.join("\n")).unwrap();
}

fn prompt(ts: u64, cwd: &str) -> String {
    json!({"type": "user", "timestamp": iso(ts), "cwd": cwd, "message": {"role": "user", "content": "go"}}).to_string()
}

/// An assistant line. `stop` is the stop_reason (None while the turn goes on).
fn asst(ts: u64, mid: &str, tin: u64, tout: u64, blocks: Value, stop: Option<&str>) -> String {
    json!({"type": "assistant", "timestamp": iso(ts), "message": {"id": mid, "role": "assistant", "stop_reason": stop, "content": blocks,
        "usage": {"input_tokens": tin, "output_tokens": tout, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}})
    .to_string()
}

fn tool(ts: u64, mid: &str, tin: u64, id: &str, name: &str, input: Value) -> String {
    asst(ts, mid, tin, 10, json!([{"type": "tool_use", "id": id, "name": name, "input": input}]), None)
}

fn result(ts: u64, id: &str, text: &str, err: bool) -> String {
    json!({"type": "user", "timestamp": iso(ts), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": text, "is_error": err}]}}).to_string()
}

fn agent<'a>(st: &'a State, id: &str) -> &'a Agent {
    st.agents.get(id).unwrap_or_else(|| panic!("no agent {id}; have {:?}", st.agents.keys().collect::<Vec<_>>()))
}

fn queue(h: &Path, key: &str) -> Vec<Value> {
    let p = h.join(".anti-hall/agent-tracker/reminders").join(format!("{key}.ndjson"));
    std::fs::read_to_string(p).map(|t| t.lines().map(|l| serde_json::from_str(l).unwrap()).collect()).unwrap_or_default()
}

/// The prompt that takes a session's queued reminders: the queue's cursor moves to the end of the file.
fn take_queue(h: &Path, key: &str) {
    let q = h.join(".anti-hall/agent-tracker/reminders").join(format!("{key}.ndjson"));
    let mut cur = q.clone().into_os_string();
    cur.push(super::pth("cursor_ext"));
    std::fs::write(cur, queue(h, key).len().to_string()).unwrap();
}

/// Every session on disk has a live wake-watch (its stamp renewed as of the clock), so the re-arm line stays out of tests about other
/// signals; `ticks_unarmed` leaves the stamps dead for the tests about that line.
fn arm_all(e: &Env) {
    if let Ok(dir) = std::fs::read_dir(e.home.join(".claude/projects/p")) {
        for f in dir.flatten() {
            let p = f.path();
            if p.extension().is_some_and(|x| x == "jsonl")
                && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
            {
                arm_wake(e, stem);
            }
        }
    }
}

fn ticks(h: &Path, st: &mut State, at: &[u64]) {
    for n in at {
        let e = env(h, *n);
        arm_all(&e);
        tick(&e, st);
    }
}

/// Like `ticks`, with the wake stamps left dead.
fn ticks_unarmed(h: &Path, st: &mut State, at: &[u64]) {
    for n in at {
        tick(&env(h, *n), st);
    }
}

// ---- a normal agent -----------------------------------------------------------------------------------------

#[test]
fn a_normal_agent_is_counted_once_and_raises_nothing() {
    let h = home("normal");
    let w = work_repo("normal");
    let n = now0();
    let commit = landed_commit(&w, 1, n - 6 * MIN);
    let p = sess(&h, "s1");
    let dup = asst(n - 2 * MIN, "m3", 7, 3, json!([{"type": "text", "text": "done"}]), Some("end_turn"));
    write(
        &p,
        &[
            prompt(n - 9 * MIN, "/w"),
            tool(n - 8 * MIN, "m1", 100, "u1", "Edit", json!({"file_path": "/w/a.rs"})),
            result(n - 7 * MIN, "u1", "ok", false),
            tool(n - 6 * MIN, "m2", 200, "u2", "Bash", json!({"command": commit})),
            result(n - 5 * MIN, "u2", "ok", false),
            dup.clone(),
            dup,
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "s1");
    assert_eq!((a.tin, a.tout, a.tools, a.edits, a.commits), (307, 23, 2, 1, 1), "the repeated message is counted once");
    assert_eq!(a.progress, weight("file") + weight("commit"));
    assert!(a.flags.is_empty(), "{:?}", a.flags);
    assert_eq!(state::of(a), state_name("waiting"));
    assert!(queue(&h, "s1").is_empty());
    assert_eq!(a.samples.len(), 2, "a series sample per tick");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// The cost report (GH #270): tokens, commits, pushes and guard fires per agent, and tokens per outcome.
#[test]
fn the_cost_report_counts_commits_pushes_and_guard_fires_per_agent() {
    let h = home("cost");
    let n = now0();
    let block = "\u{26d4} anti-hall \u{b7} lane-test-guard: `cargo test` is blocked: a subagent does not run suite-scale tests (cargo test).";
    write(
        &sess(&h, "s1"),
        &[
            prompt(n - 9 * MIN, "/w"),
            tool(n - 8 * MIN, "m1", 100, "u1", "Bash", json!({"command": "cargo test"})),
            result(n - 7 * MIN, "u1", block, true),
            tool(n - 6 * MIN, "m2", 200, "u2", "Bash", json!({"command": "git commit -m x && git push origin b"})),
            result(n - 5 * MIN, "u2", "ok", false),
            tool(n - 4 * MIN, "m3", 300, "u3", "Bash", json!({"command": "git push origin c"})),
            result(n - 3 * MIN, "u3", "ok", false),
            tool(n - 2 * MIN, "m4", 400, "u4", "Bash", json!({"command": "git push origin d"})),
            result(n - MIN, "u4", "rejected", true),
        ],
    );
    write(
        &sess(&h, "s2"),
        &[prompt(n - 9 * MIN, "/w"), tool(n - 8 * MIN, "k1", 5000, "v1", "Read", json!({"file_path": "/w/a.rs"})), result(n - 7 * MIN, "v1", "ok", false)],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "s1");
    assert_eq!((a.commits, a.pushes, a.guard_fires, a.errors), (1, 2, 1, 2), "a failed push is no push; the block text is one guard fire");
    let r = status::cost_json(&st);
    assert_eq!(r["outcome_units"], defaults::text("agent_tracker.cost_outcome_units"));
    let rows = r["agents"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["agent"], "s2", "the agent that spent most tokens comes first");
    assert_eq!((rows[0]["outcomes"].as_u64(), rows[0]["tokens_per_outcome"].is_null()), (Some(0), true), "no outcome: no ratio");
    let s1 = &rows[1];
    assert_eq!((s1["commits"].as_u64(), s1["pushes"].as_u64(), s1["guard_fires"].as_u64(), s1["outcomes"].as_u64()), (Some(1), Some(2), Some(1), Some(3)));
    assert_eq!(s1["tokens_per_outcome"].as_u64(), Some(s1["tokens"].as_u64().unwrap() / 3));
    assert_eq!(r["totals"]["agents"], 2);
    assert_eq!(r["totals"]["pushes"], 2);
}

/// 2026-10-23 burn-breaker false blocks: a commit or push in another clone (git -C / cd), and a finished cargo build or check, are outcomes
/// that restart the waste window; a failed build and a failed push are not.
#[test]
fn a_commit_a_push_or_a_finished_build_in_any_repo_restarts_the_waste_window() {
    let h = home("restart");
    let n = now0();
    write(
        &sess(&h, "s1"),
        &[
            prompt(n - 9 * MIN, "/w"),
            tool(n - 8 * MIN, "m1", 100, "u1", "Bash", json!({"command": "cargo check -j4"})),
            result(n - 7 * MIN, "u1", "error[E0425]: cannot find value\nerror: could not compile `x`", false),
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n - 6 * MIN]);
    let a = agent(&st, "s1");
    assert_eq!((a.builds_ok, a.waste.reset_at, a.progress), (0, 0, 0), "a build that did not compile is no outcome");
    append(
        &sess(&h, "s1"),
        &[
            tool(n - 5 * MIN, "m2", 200, "u2", "Bash", json!({"command": "lockf /x/cargo-heavy.lock nice -n 10 cargo build --release -j4 2>&1 | tail -3"})),
            result(n - 4 * MIN, "u2", "Finished `release` profile in 1m", false),
        ],
    );
    ticks(&h, &mut st, &[n - 3 * MIN]);
    let a = agent(&st, "s1");
    assert_eq!((a.builds_ok, a.progress), (1, crate::agents::weight("build")));
    assert!(a.waste.reset_at > 0, "a finished build restarts the window");
    let after_build = a.waste.reset_at;
    append(
        &sess(&h, "s1"),
        &[
            tool(
                n - 2 * MIN,
                "m3",
                300,
                "u3",
                "Bash",
                json!({"command": "git -C /home/x/.anti-hall/work/wt-eng commit -m done && git -C /home/x/.anti-hall/work/wt-eng push origin b"}),
            ),
            result(n - MIN, "u3", "ok", false),
        ],
    );
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "s1");
    assert_eq!((a.commits, a.pushes), (1, 1), "git -C <other clone> counts");
    assert!(a.waste.reset_at > after_build, "a commit and push in another clone restart the window");
}

mod state {
    pub fn of(a: &super::Agent) -> &'static str {
        super::signals::state_of(a)
    }
}

// ---- hung ---------------------------------------------------------------------------------------------------

#[test]
fn a_silent_running_agent_is_hung_and_reminded_after_it_stays_hung() {
    let h = home("hung");
    let n = now0();
    write(&sess(&h, "s1"), &[prompt(n - 30 * MIN, "/w"), asst(n - 25 * MIN, "m1", 5, 5, json!([{"type": "text", "text": "working"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let f = agent(&st, "s1").flags.get("hung").expect("hung after 25 silent minutes");
    assert!(f.evidence >= 25 * 60, "idle seconds in the evidence: {}", f.evidence);
    assert!(queue(&h, "s1").is_empty(), "confirm_ticks: not on the first tick");
    ticks(&h, &mut st, &[n + MIN]);
    let q = queue(&h, "s1");
    assert_eq!(q.len(), 1, "queued once the flag held for confirm_ticks");
    assert!(q[0]["text"].as_str().unwrap().contains("no output"), "{q:?}");
    assert_eq!(q[0]["signal"], "hung");
}

#[test]
fn a_long_unanswered_tool_call_is_not_hung_until_the_pending_limit() {
    let h = home("pending");
    let n = now0();
    write(&sess(&h, "s1"), &[prompt(n - 31 * MIN, "/w"), tool(n - 30 * MIN, "m1", 5, "u1", "Bash", json!({"command": "cargo build"}))]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(agent(&st, "s1").flags.is_empty(), "30 minutes with a build running is legitimate");
    ticks(&h, &mut st, &[n + 20 * MIN]);
    let f = agent(&st, "s1").flags.get("hung").expect("hung past hung_pending_ms");
    assert!(f.text.contains("cargo build"), "the evidence names the call: {}", f.text);
}

#[test]
fn a_finished_turn_waits_and_is_never_hung() {
    let h = home("waiting");
    let n = now0();
    write(&sess(&h, "s1"), &[prompt(n - 200 * MIN, "/w"), asst(n - 199 * MIN, "m1", 5, 5, json!([{"type": "text", "text": "done"}]), Some("end_turn"))]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(agent(&st, "s1").flags.is_empty());
}

// ---- looping ------------------------------------------------------------------------------------------------

#[test]
fn the_same_failing_command_over_and_over_is_a_loop() {
    let h = home("loop");
    let n = now0();
    let mut l = vec![prompt(n - 20 * MIN, "/w")];
    for i in 0..6u64 {
        let id = format!("u{i}");
        l.push(tool(n - (19 - i) * MIN, &format!("m{i}"), 50, &id, "Bash", json!({"command": "cargo test -p demo"})));
        l.push(result(n - (19 - i) * MIN + 1000, &id, "error[E0308]: mismatched types", true));
    }
    write(&sess(&h, "s1"), &l);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let f = agent(&st, "s1").flags.get("looping").expect("looping");
    assert!(f.evidence >= lim("loop_repeats"), "{}", f.evidence);
    assert!(f.text.contains("cargo test"), "{}", f.text);
}

#[test]
fn varied_commands_are_not_a_loop() {
    let h = home("noloop");
    let n = now0();
    let mut l = vec![prompt(n - 20 * MIN, "/w")];
    for i in 0..8u64 {
        l.push(tool(n - (19 - i) * MIN, &format!("m{i}"), 50, &format!("u{i}"), "Bash", json!({"command": format!("ls dir{i}")})));
    }
    write(&sess(&h, "s1"), &l);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(!agent(&st, "s1").flags.contains_key("looping"));
}

/// Six equal calls of `command` one minute apart after the `head` rows: whether the loop signal is up.
fn loops_after(tag: &str, head: impl Fn(u64) -> Vec<String>, name: &str, input: Value, error: Option<&str>) -> bool {
    let h = home(tag);
    let n = now0();
    let mut l = vec![prompt(n - 30 * MIN, "/w")];
    l.extend(head(n));
    for i in 0..6u64 {
        let (id, at) = (format!("u{i}"), n - (7 - i) * MIN);
        l.push(tool(at, &format!("m{i}"), 5, &id, name, input.clone()));
        l.push(result(at + 1000, &id, error.unwrap_or("nothing new"), error.is_some()));
    }
    write(&sess(&h, "s1"), &l);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let up = agent(&st, "s1").flags.contains_key("looping");
    crate::discard::harmless(std::fs::remove_dir_all(&h)); // keep: cleanup
    up
}

/// The rows of a background job started `ago` minutes before `n`.
fn bg_job(n: u64, ago: u64) -> Vec<String> {
    vec![
        tool(n - ago * MIN, "mbg", 5, "bg", "Bash", json!({"command": "./gate.sh", "run_in_background": true})),
        result(n - ago * MIN + 500, "bg", "Command running in background with ID: bg1", false),
    ]
}

/// T-1170: looking at one's own running job is no loop. Without a job, with one that ended or started later than the calls, and for an
/// equal error, the repeats still are.
#[test]
fn t1170_polling_a_live_background_job_is_not_a_loop() {
    let poll = || json!({"command": "tail -3 /tmp/gate.log"});
    let ended = |n: u64| {
        let mut l = bg_job(n, 9);
        let note = "<task-notification>\n<task-id>bg1</task-id>\n<status>completed</status>\n</task-notification>";
        l.push(json!({"type": "user", "timestamp": iso(n - 8 * MIN), "message": {"role": "user", "content": note}}).to_string());
        l
    };
    assert!(!loops_after("t1170-bg", |n| bg_job(n, 9), "Bash", poll(), None), "the job runs");
    assert!(loops_after("t1170-nobg", |_| vec![], "Bash", poll(), None), "no job");
    assert!(loops_after("t1170-bgdone", ended, "Bash", poll(), None), "the job has ended");
    assert!(loops_after("t1170-bgerr", |n| bg_job(n, 9), "Bash", poll(), Some("tail: no such file")), "the same error over and over");
}

/// T-1170: a timed wait for mail repeats by design; a plain mailbox check and a wait chained to work do not.
#[test]
fn t1170_a_timed_wait_for_mail_is_not_a_loop() {
    let sh = |c: &str| loops_after("t1170-mail", |_| vec![], "Bash", json!({"command": c}), None);
    assert!(!sh("orca orchestration check --wait --timeout-ms 60000 --json 2>&1 | tail -5"));
    assert!(!sh("cd /w && orca orchestration check --timeout-ms 60000 --peek --wait"));
    assert!(sh("orca orchestration check --peek --json"), "no wait");
    assert!(sh("orca orchestration check --wait"), "not timed");
    assert!(sh("orca orchestration check --wait --timeout-ms 5; cat a.log"), "chained to work");
}

/// T-1170: only calls after the last outcome make a loop, by the time of the transcript row that earned it.
#[test]
fn t1170_repeats_before_the_last_outcome_are_no_loop() {
    let h = home("t1170-outcome");
    let n = now0();
    let run = |from: u64, k: u64| {
        let id = format!("u{from}-{k}");
        let at = n - (from - k) * MIN;
        [tool(at, &format!("m{id}"), 5, &id, "Bash", json!({"command": "cat plan.txt"})), result(at + 1000, &id, "text", false)]
    };
    let mut l = vec![prompt(n - 30 * MIN, "/w")];
    l.extend((0..4).flat_map(|k| run(9, k)));
    let edit_at = n - 5 * MIN;
    l.extend([tool(edit_at, "me", 5, "e1", "Edit", json!({"file_path": "/w/new.rs"})), result(edit_at + 1000, "e1", "ok", false)]);
    l.extend((0..3).flat_map(|k| run(4, k)));
    write(&sess(&h, "s1"), &l);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert_eq!(agent(&st, "s1").outcome_ms / 1000, edit_at / 1000, "the row's time, not the tick's");
    assert!(!agent(&st, "s1").flags.contains_key("looping"), "seven equal calls, three since the new file");
    append(&sess(&h, "s1"), &(0..3).flat_map(|k| run(1, 0).map(|r| r.replace("u1-0", &format!("v{k}")))).collect::<Vec<_>>());
    ticks(&h, &mut st, &[n + MIN]);
    assert!(agent(&st, "s1").flags.contains_key("looping"), "six since the last outcome");
    crate::discard::harmless(std::fs::remove_dir_all(&h)); // keep: cleanup
}

// ---- token waste --------------------------------------------------------------------------------------------

#[test]
fn heavy_spend_with_no_progress_is_token_waste_and_a_commit_clears_it() {
    let h = home("waste");
    let n = now0();
    let p = sess(&h, "s1");
    write(&p, &[prompt(n - 90 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "thinking"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    append(&p, &[asst(n + 19 * MIN, "m1", 700_000, 10, json!([{"type": "text", "text": "still thinking"}]), None)]);
    ticks(&h, &mut st, &[n + 20 * MIN]);
    let f = agent(&st, "s1").flags.get("token_waste").expect("token_waste");
    assert!(f.evidence >= lim("waste_min_tokens"), "{}", f.evidence);
    // the same spend with a commit in the window is progress, not waste
    let h2 = home("waste-ok");
    let p2 = sess(&h2, "s1");
    write(&p2, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "thinking"}]), None)]);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n]);
    append(&p2, &[tool(n + 18 * MIN, "m1", 700_000, "u1", "Bash", json!({"command": "git commit -m done"})), result(n + 19 * MIN, "u1", "ok", false)]);
    ticks(&h2, &mut st2, &[n + 20 * MIN]);
    assert!(!agent(&st2, "s1").flags.contains_key("token_waste"));
}

// ---- burn breaker (GH #270) ---------------------------------------------------------------------------------

#[test]
fn burn_without_outcome_warns_at_the_soft_line_blocks_at_the_hard_line_and_a_commit_resets_it() {
    let h = home("burn");
    let n = now0();
    let p = sess(&h, "s1");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "thinking"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    // between the soft and the hard line: soft flag only, no marker
    append(&p, &[asst(n + 19 * MIN, "m1", 2_000_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    ticks(&h, &mut st, &[n + 20 * MIN]);
    assert!(agent(&st, "s1").flags.contains_key("burn_soft") && !agent(&st, "s1").flags.contains_key("burn_hard"));
    assert!(!marker.exists());
    // past the hard line: the hard flag and the marker the burn-breaker check reads
    append(&p, &[asst(n + 24 * MIN, "m2", 2_000_000, 10, json!([{"type": "text", "text": "reading more"}]), None)]);
    ticks(&h, &mut st, &[n + 25 * MIN]);
    assert!(agent(&st, "s1").flags.contains_key("burn_hard"), "{:?}", agent(&st, "s1").flags.keys().collect::<Vec<_>>());
    assert!(marker.exists());
    // a commit is an outcome: the count restarts and the marker goes
    let w = work_repo("burn");
    let commit = landed_commit(&w, 1, n + 26 * MIN);
    append(&p, &[tool(n + 26 * MIN, "m3", 10, "u1", "Bash", json!({"command": commit})), result(n + 27 * MIN, "u1", "ok", false)]);
    ticks(&h, &mut st, &[n + 28 * MIN]);
    assert!(!agent(&st, "s1").flags.contains_key("burn_hard") && !agent(&st, "s1").flags.contains_key("burn_soft"));
    assert!(!marker.exists());
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// A git work tree OUTSIDE every temp directory (a commit in a scratch repository under agent_tracker.repo_state.tmp_prefixes is no
/// outcome, PR #1533): under this crate's target directory, one tracked file committed.
fn work_repo(tag: &str) -> PathBuf {
    let w = PathBuf::from(format!("{}/target/ah-test-repos/{tag}-{}", env!("CARGO_MANIFEST_DIR"), std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: a leftover of an earlier run
    std::fs::create_dir_all(&w).unwrap();
    std::fs::write(w.join("tracked.txt"), "v0\n").unwrap();
    git_in(&w, &["init", "-q"]);
    git_in(&w, &["add", "-A"]);
    git_in(&w, &["commit", "-qm", "init"]);
    w
}

/// A real change committed in the work tree `w` at `at` (ms, as the agent's call at that time did), and the command the transcript shows
/// for it: a commit earns credit only when it changed HEAD's tree while its call ran (PR #1533).
fn landed_commit(w: &Path, k: u64, at: u64) -> String {
    std::fs::write(w.join("tracked.txt"), format!("change {k}\n")).unwrap();
    git_at(w, at, &["commit", "-qam", "step"]);
    format!("git -C {} commit -am step", w.display())
}

/// PR #1533 review (P1): the tracker credits a commit only when it changed HEAD's tree in a real work tree outside the temp directories
/// (script::host_git, the judge the burn-breaker PostToolUse lift shares). An empty commit, an amend that changes nothing and a commit
/// in a scratch repository under a temp directory keep the burn count and the pause; a commit with a change resets both.
#[test]
fn a_commit_that_changes_nothing_earns_no_credit_1533() {
    let w = work_repo("burn1533");
    let calls = std::cell::Cell::new(0);
    let run = |tag: &str, cwd: &Path, setup: &dyn Fn(u64), cmd: &str| -> bool {
        let h = home(tag);
        calls.set(calls.get() + 1);
        let n = now0() + calls.get() * 2 * MIN; // each call in its own minutes: a commit of the call before is outside its window
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        write(&p, &[prompt(n - 2 * MIN, &cwd.to_string_lossy()), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        ticks(&h, &mut st, &[n]);
        append(&p, &[asst(n + 19 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
        ticks(&h, &mut st, &[n + 20 * MIN]);
        assert!(marker.exists(), "{tag}: paused before the commit");
        setup(n + 26 * MIN);
        append(&p, &[tool(n + 26 * MIN, "m3", 10, "u1", "Bash", json!({"command": cmd})), result(n + 27 * MIN, "u1", "[main 1a2b3c] x", false)]);
        ticks(&h, &mut st, &[n + 28 * MIN]);
        !marker.exists()
    };
    let change = |k: usize, at: u64| {
        std::fs::write(w.join("tracked.txt"), format!("v{k}\n")).unwrap();
        git_at(&w, at, &["commit", "-qam", "work"]);
    };
    assert!(run("c1533-real", &w, &|at| change(1, at), "git commit -am 'work'"), "a commit with a change resets the burn and lifts the pause");
    assert!(
        !run("c1533-empty", &w, &|at| git_at(&w, at, &["commit", "-q", "--allow-empty", "-m", "e"]), "git commit --allow-empty -m e"),
        "an empty commit earns nothing"
    );
    change(2, now0());
    assert!(
        !run("c1533-amend", &w, &|at| git_at(&w, at, &["commit", "-q", "--amend", "--no-edit"]), "git commit --amend --no-edit"),
        "an amend that changes nothing earns nothing"
    );
    assert!(run("c1533-cd", Path::new("/"), &|at| change(3, at), &format!("cd {} && git commit -am 'work'", w.display())), "the `cd` is followed");
    assert!(run("c1533-dash-c", Path::new("/"), &|at| change(4, at), &format!("git -C {} commit -am 'work'", w.display())), "`git -C` is followed");
    let t = home("c1533-scratch").join("x");
    git_repo(&t);
    let scratch_change = |at: u64| {
        std::fs::write(t.join("tracked.txt"), "v1\n").unwrap();
        git_at(&t, at, &["commit", "-qam", "work"]);
    };
    assert!(!run("c1533-tmp", &t, &scratch_change, "git commit -am 'work'"), "a commit in a scratch repository under a temp directory earns nothing");
    assert!(!run("c1533-nowhere", Path::new("/w"), &|at| change(5, at), "git commit -am 'work'"), "no repository: nothing");
    // behind the wrappers of shell.wrapper_grammar (one helper reads them for the commit and the test class)
    let at_w = format!("git -C {} commit -am 'work'", w.display());
    for (k, wrap) in ["lockf /x/F", "nice", "env A=1", "taskpolicy -c utility nice -n 19"].iter().enumerate() {
        assert!(run(&format!("c1533-wrap{k}"), Path::new("/"), &|at| change(20 + k, at), &format!("{wrap} {at_w}")), "`{wrap}` keeps the credit");
    }
    // a directory that cannot be resolved earns nothing by itself: a commit found in the call's own directory may be another agent's.
    // The HEAD watch still sees it when it moved the agent's own work tree.
    assert!(!run("c1533-var", Path::new("/"), &|at| change(30, at), "cd \"$W\" && git commit -am 'work'"), "an unknown directory earns nothing");
    assert!(run("c1533-var-own", &w, &|at| change(31, at), "cd \"$W\" && git commit -am 'work'"), "the agent's own work tree moved: the HEAD watch credits it");
    // the first commit of a new repository
    let fresh = w.join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    git_in(&fresh, &["init", "-q"]);
    let first = |at: u64| {
        std::fs::write(fresh.join("f.txt"), "v0\n").unwrap();
        git_in(&fresh, &["add", "-A"]);
        git_at(&fresh, at, &["commit", "-qm", "init"]);
    };
    assert!(run("c1533-first", Path::new("/"), &first, &format!("git -C {} commit -m init", fresh.display())), "a first commit is credited");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// PR #1533 review (P1, round 2): a commit call that did not move HEAD earns nothing, even right after a real commit (the last HEAD move
/// changed the tree, but not this call's): `git commit -m x; git status` with nothing staged ends in success. A commit is credited only
/// for a commit HEAD's reflog holds within the call's own time. Such a call is not counted as a commit either (commits, last_ship_ms),
/// and agent_waste's HEAD watch, which credits a commit someone else made, reads none in a HEAD moved by a reset, an empty commit or a
/// no-op amend.
#[test]
fn a_commit_call_that_did_not_move_head_earns_nothing_1533() {
    let w = work_repo("burn1533-nomove");
    let h = home("c1533-nomove");
    let n = now0();
    landed_commit(&w, 9, n - 5 * MIN); // the newest commit is a real one, made before the agent was ever judged here
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, &w.to_string_lossy()), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let burn = |st: &mut State, at: u64, id: &str| {
        append(&p, &[asst(at, id, 3_500_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
        ticks(&h, st, &[at + MIN]);
    };
    let call = |st: &mut State, at: u64, id: &str, cmd: &str| {
        append(&p, &[tool(at, &format!("m{id}"), 10, id, "Bash", json!({"command": cmd})), result(at + 1000, id, "ok", false)]);
        ticks(&h, st, &[at + MIN]);
    };
    burn(&mut st, n + 19 * MIN, "b1");
    assert!(marker.exists(), "paused before the first commit");
    let noop = format!("git -C {} commit -m 'x'; git -C {} status", w.display(), w.display());
    call(&mut st, n + 20 * MIN + 1, "u0", &noop);
    assert!(marker.exists(), "the first commit call seen in a repository takes no credit for a commit made before it");
    let real = landed_commit(&w, 1, n + 21 * MIN + 1);
    call(&mut st, n + 21 * MIN + 1, "u1", &real);
    assert!(!marker.exists(), "a real commit lifts the pause");
    let (commits, ship) = (agent(&st, "s1").commits, agent(&st, "s1").last_ship_ms);
    assert_eq!(commits, 1);
    burn(&mut st, n + 23 * MIN, "b2");
    assert!(marker.exists(), "paused again after more burn");
    // nothing staged: the commit fails, the chain ends in success, HEAD stays where the real commit left it
    call(&mut st, n + 25 * MIN, "u2", &noop);
    assert!(marker.exists(), "a commit call that did not move HEAD earns nothing");
    assert_eq!((agent(&st, "s1").commits, agent(&st, "s1").last_ship_ms), (commits, ship), "and is no commit");
    // an empty commit moves HEAD but not the tree: no commit either
    git_at(&w, n + 27 * MIN, &["commit", "-q", "--allow-empty", "-m", "e"]);
    call(&mut st, n + 27 * MIN, "u3", &format!("git -C {} commit --allow-empty -m e", w.display()));
    assert!(marker.exists(), "an empty commit earns nothing");
    assert_eq!(agent(&st, "s1").commits, commits, "and is no commit");
    // a no-op amend in a call that ends in failure is seen by the HEAD watch only: nobody's commit
    git_at(&w, n + 29 * MIN, &["commit", "-q", "--amend", "--no-edit", "--allow-empty"]);
    let amend = format!("git -C {} commit --amend --no-edit; git -C {} show nothing", w.display(), w.display());
    append(&p, &[tool(n + 29 * MIN, "mu5", 10, "u5", "Bash", json!({"command": amend})), result(n + 29 * MIN + 1000, "u5", "fatal: x", true)]);
    ticks(&h, &mut st, &[n + 30 * MIN]);
    assert!(marker.exists(), "a HEAD moved by a no-op amend is no outcome");
    // a reset changes HEAD's tree and is no commit, alone and with a no-op amend after it in the same call
    git_at(&w, n + 31 * MIN, &["reset", "-q", "--hard", "HEAD~2"]);
    call(&mut st, n + 31 * MIN, "u6", &format!("git -C {} reset --hard HEAD~2", w.display()));
    assert!(marker.exists(), "a reset is no outcome");
    git_at(&w, n + 33 * MIN, &["reset", "-q", "--hard", "HEAD~1"]);
    git_at(&w, n + 33 * MIN, &["commit", "-q", "--amend", "--no-edit"]);
    call(&mut st, n + 33 * MIN, "u7", &format!("cd {} && git reset --hard HEAD~1 && git commit --amend --no-edit", w.display()));
    assert!(marker.exists(), "a reset before a no-op amend is no outcome");
    assert_eq!(agent(&st, "s1").commits, commits, "and no commit");
    let real = landed_commit(&w, 2, n + 35 * MIN);
    call(&mut st, n + 35 * MIN, "u4", &real);
    assert!(!marker.exists(), "the next real commit lifts it");
    assert_eq!(agent(&st, "s1").commits, commits + 1);
    // a real commit someone else makes in the agent's work tree is still its outcome
    burn(&mut st, n + 37 * MIN, "b3");
    assert!(marker.exists(), "paused once more");
    landed_commit(&w, 3, n + 39 * MIN);
    ticks(&h, &mut st, &[n + 40 * MIN]);
    assert!(!marker.exists(), "a commit made for the agent lifts it");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// GH #458 / PR #472 soft outcomes. Threat model: an ACCIDENTAL runaway (a loop, polling, waiting), not deliberate spoofing. A live probe
/// is a SOFT outcome: it never resets the burn accounting, it only holds off the pause for burn.soft_hold.hold_ms inside a burn episode
/// that has not spent its cap, so a polling loop is paused after the cap (a shell-file write and a passing check are HARD: tests a1/a2).
/// A build still in flight holds off the pause too (bounded by burn.doubt.max_ms) and the hard reminder says so.
#[test]
fn soft_outcomes_never_reset_burn_hold_off_the_pause_up_to_the_cap_and_a_build_in_flight_holds_it_gh458() {
    let h = home("burn458");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 7 * MIN, "/w"), asst(n - 6 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n - 5 * MIN]);
    // past the hard line while a build waits on the cargo lock: hard flag (the nudge) stands, the pause is held off and not claimed
    append(
        &p,
        &[
            asst(n + MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None),
            tool(n + 2 * MIN, "m2", 10, "u2", "Bash", json!({"command": "lockf -t 3600 /x/cargo-heavy.lock nice -n 10 cargo build -j4"})),
        ],
    );
    ticks(&h, &mut st, &[n + 3 * MIN]);
    assert!(agent(&st, "s1").flags.contains_key("burn_hard"), "{:?}", agent(&st, "s1").flags.keys().collect::<Vec<_>>());
    assert!(!marker.exists(), "a running build holds off the pause");
    let note = queue(&h, "s1").iter().map(|r| r.to_string()).collect::<Vec<_>>().join(" ");
    assert!(!note.contains("are paused"), "the hard reminder does not claim a pause it held off: {note}");
    // the build fails: nothing holds the pause off any more
    append(&p, &[result(n + 4 * MIN, "u2", "error: could not compile `x`", false)]);
    ticks(&h, &mut st, &[n + 5 * MIN]);
    assert!(marker.exists(), "no build in flight: the pause stands");
    // a few live probes are soft outcomes: no progress, the burn count stands, but a recent one inside the episode holds off the pause
    let mut lines = Vec::new();
    for k in 0..2 {
        let id = format!("s{k}");
        lines.push(tool(n + 6 * MIN, &format!("ms{k}"), 10, &id, "Bash", json!({"command": format!("curl --version #{k}")})));
        lines.push(result(n + 6 * MIN, &id, "ok", false));
    }
    append(&p, &lines);
    ticks(&h, &mut st, &[n + 7 * MIN]);
    let a = agent(&st, "s1");
    assert_eq!(a.progress, 0, "soft outcomes never add progress");
    assert!(crate::agents::signals::tokens_since_outcome(a, n + 7 * MIN) >= 3_000_000, "the burn count is not reset");
    assert!(a.flags.contains_key("burn_hard"));
    assert!(!marker.exists(), "a few recent soft outcomes hold off the pause");
    // a polling loop: past burn.soft_hold.cap soft outcomes in the window the pause comes back
    let mut lines = Vec::new();
    for k in 2..10 {
        let id = format!("p{k}");
        lines.push(tool(n + 8 * MIN, &format!("mp{k}"), 10, &id, "Bash", json!({"command": format!("curl -s http://dev/status?t={k}")})));
        lines.push(result(n + 8 * MIN, &id, "{\"mode\":\"test\"}", false));
    }
    append(&p, &lines);
    ticks(&h, &mut st, &[n + 9 * MIN]);
    assert_eq!(agent(&st, "s1").progress, 0);
    assert!(marker.exists(), "a polling loop is paused once it passes the soft cap");
}

/// Issue #1531: a long-running TEST command in flight holds off the pause the way a build does (burn.doubt.classes holds `test`; the runners
/// are agent_tracker.patterns.test). A call that ends (here: failed) holds nothing, and a polling chain of test launches spends the
/// burn episode's cap like a chain of builds, so it is still paused.
#[test]
fn a_test_run_in_flight_holds_off_the_pause_like_a_build_1531() {
    let h = home("burn1531");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 7 * MIN, "/w"), asst(n - 6 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n - 5 * MIN]);
    append(&p, &[asst(n + MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None)]);
    ticks(&h, &mut st, &[n + 2 * MIN]);
    assert!(agent(&st, "s1").flags.contains_key("burn_hard"));
    assert!(marker.exists(), "no call in flight: the pause stands");
    for (k, cmd) in
        ["lockf -t 3600 /x/cargo-heavy.lock nice -n 10 cargo test -j4", "cargo nextest run", "node --test", "pytest -x", "npm test"].iter().enumerate()
    {
        let t = n + (3 + 2 * k as u64) * MIN;
        let id = format!("t{k}");
        append(&p, &[tool(t, &format!("mt{k}"), 10, &id, "Bash", json!({"command": cmd}))]);
        ticks(&h, &mut st, &[t + MIN / 2]);
        assert!(!marker.exists(), "a running `{cmd}` holds off the pause");
        append(&p, &[result(t + MIN, &id, "error: test run aborted", false)]);
        ticks(&h, &mut st, &[t + MIN + MIN / 2]);
        assert!(marker.exists(), "`{cmd}` ended with no outcome: the pause stands");
    }
    // a command that is no test runner holds nothing
    let t = n + 20 * MIN;
    append(&p, &[tool(t, "mx", 10, "x1", "Bash", json!({"command": "ls tests/"}))]);
    ticks(&h, &mut st, &[t + MIN]);
    assert!(marker.exists(), "a command that is no test runner holds nothing off");
}

/// T-1180: a subagent waiting on a running background command is not paused, also after the soft episode's clock ran out; spending
/// heavily while the job runs, the job ending, or the switch off pauses it.
#[test]
fn t1180_waiting_on_a_background_command_holds_the_pause_and_working_beside_it_does_not() {
    for (tag, spend, ended, off, paused) in [
        ("t1180-wait", 10_000u64, false, false, false),
        ("t1180-busy", 2_000_000, false, false, true),
        ("t1180-ended", 10_000, true, false, true),
        ("t1180-off", 10_000, false, true, true),
    ] {
        let h = home(tag);
        let n = now0();
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        write(&p, &[prompt(n - 40 * MIN, "/w"), asst(n - 39 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        // the second sample is inside the waste window at the last tick, so the spend after it is counted
        ticks(&h, &mut st, &[n - 39 * MIN, n - 14 * MIN]);
        append(
            &p,
            &[
                asst(n - 12 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None),
                tool(n - 11 * MIN, "m2", 10, "u2", "Bash", json!({"command": "./scripts/throttled-tests.sh", "run_in_background": true})),
                result(n - 11 * MIN, "u2", "Command running in background with ID: bgt", false),
                asst(n - MIN, "m3", spend, 10, json!([{"type": "text", "text": "still running"}]), None),
            ],
        );
        if ended {
            append(&p, &[notice(n - MIN, "bgt", "failed")]);
        }
        let mut e = env(&h, n);
        if off {
            e.settings.env.insert("ANTIHALL_BURN_HOLD_BACKGROUND".into(), "false".into());
        }
        arm_all(&e);
        tick(&e, &mut st);
        assert!(agent(&st, "s1").flags.contains_key("burn_hard"), "{tag}: the hard flag stands either way");
        assert_eq!(marker.exists(), paused, "{tag}");
    }
}

/// T-1208: the text the host puts at the end of a foreground command's result when it moved it to the background.
fn moved_text(id: &str) -> String {
    format!(
        "Command did not complete within its 120s timeout and was moved to the background (ID: {id}). Output is being written to: /tmp/x.\nLater commands start afresh."
    )
}

/// T-1208: a command the host moved to the background is a background job: waiting on it is no reason to pause. Heavy spend beside it,
/// its end, and a notice only quoted in some output still pause.
#[test]
fn t1208_waiting_on_a_command_the_host_moved_to_the_background_holds_the_pause() {
    let by_user = "Command was manually backgrounded by user with ID: bgm. Output is being written to: /tmp/x".to_string();
    for (tag, said, spend, ended, paused) in [
        ("t1208-wait", format!("compiling\n{}", moved_text("bgm")), 10_000u64, false, false),
        ("t1208-user", by_user, 10_000, false, false),
        ("t1208-busy", moved_text("bgm"), 2_000_000, false, true),
        ("t1208-ended", moved_text("bgm"), 10_000, true, true),
        ("t1208-quoted", format!("{}\nnext line\nlast line", moved_text("bgm")), 10_000, false, true),
        ("t1208-inline", format!("log: {}", moved_text("bgm")), 10_000, false, true),
    ] {
        let h = home(tag);
        let n = now0();
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        write(&p, &[prompt(n - 40 * MIN, "/w"), asst(n - 39 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        ticks(&h, &mut st, &[n - 39 * MIN, n - 14 * MIN]);
        append(
            &p,
            &[
                asst(n - 12 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None),
                tool(n - 11 * MIN, "m2", 10, "u2", "Bash", json!({"command": "bash gate.sh"})),
                result(n - 9 * MIN, "u2", &said, false),
                asst(n - MIN, "m3", spend, 10, json!([{"type": "text", "text": "still running"}]), None),
            ],
        );
        if ended {
            append(&p, &[notice(n - MIN, "bgm", "failed")]);
        }
        let e = env(&h, n);
        arm_all(&e);
        tick(&e, &mut st);
        assert!(agent(&st, "s1").flags.contains_key("burn_hard"), "{tag}: the hard flag stands either way");
        assert_eq!(marker.exists(), paused, "{tag}");
    }
}

/// T-1208: a moved job began when it was called, so it counts no longer than a launched one (burn.doubt.max_ms), and the test lines it
/// printed before the move are no passed run.
#[test]
fn t1208_a_moved_test_run_is_dated_from_its_call_and_its_partial_output_earns_nothing() {
    let h = home("t1208-partial");
    let n = now0();
    let p = sess(&h, "s1");
    let said = format!("test result: ok. 5 passed; 0 failed\n{}", moved_text("bgm"));
    write(
        &p,
        &[prompt(n - 5 * MIN, "/w"), tool(n - 4 * MIN, "m1", 10, "u1", "Bash", json!({"command": "cargo test"})), result(n - 2 * MIN, "u1", &said, false)],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "s1");
    assert_eq!((a.progress, a.tests_pass), (0, 0), "the run has not ended");
    let max = defaults::raw("burn.doubt").get("max_ms").and_then(defaults::V::as_integer).unwrap() as u64;
    let end = n - 4 * MIN + max;
    assert!(crate::agents::signals::building(a, end), "a running test within the limit");
    assert!(!crate::agents::signals::building(a, end + 1000), "older than the limit, counted from the call");
}

/// T-1208: an endless chain of commands the host moved to the background is paused like a chain of launched ones.
#[test]
fn t1208_endless_moved_commands_are_paused() {
    let h = home("t1208-chain");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    for k in 0..24u64 {
        let t = n + (5 * k + 1) * MIN;
        let id = format!("j{k}");
        append(
            &p,
            &[
                tool(t, &format!("mj{k}"), 700_000, &id, "Bash", json!({"command": "bash gate.sh"})),
                result(t + 1000, &id, &moved_text(&format!("bgj{k}")), false),
            ],
        );
        ticks(&h, &mut st, &[t + MIN]);
    }
    assert_eq!(agent(&st, "s1").progress, 0, "a job that never ends is no outcome");
    assert!(marker.exists(), "the chain is paused");
}

/// A background launch and its acknowledgment: the two rows of task `bg{id}`.
fn bg_launch(ts: u64, id: &str, cmd: &str) -> [String; 2] {
    let call = format!("u{id}");
    [
        tool(ts, &format!("m{id}"), 10, &call, "Bash", json!({"command": cmd, "run_in_background": true})),
        result(ts, &call, &format!("Command running in background with ID: bg{id}"), false),
    ]
}

/// T-1180: a background test run is under the background spend limit too, inside the burn episode's clock and past it, so a test in
/// watch mode hides no unlimited spending; a worker that only waits on it is not paused.
#[test]
fn t1180_heavy_spend_beside_a_background_test_run_is_paused() {
    for (tag, first_min, spend, off, paused) in [
        ("t1180-bgt-wait", 39u64, 10_000u64, false, false),
        ("t1180-bgt-busy-late", 39, 2_000_000, false, true),
        ("t1180-bgt-wait-early", 20, 10_000, true, false),
        ("t1180-bgt-busy-early", 20, 2_000_000, true, true),
    ] {
        let h = home(tag);
        let n = now0();
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        let first = n - first_min * MIN;
        write(&p, &[prompt(first - MIN, "/w"), asst(first, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        // the second sample is inside the waste window at the last tick, so the spend after it is counted
        ticks(&h, &mut st, &[first, n - 14 * MIN]);
        append(&p, &[asst(n - 12 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None)]);
        append(&p, &bg_launch(n - 11 * MIN, "t", "cargo test -j4"));
        append(&p, &[asst(n - MIN, "m3", spend, 10, json!([{"type": "text", "text": "still running"}]), None)]);
        let mut e = env(&h, n);
        if off {
            e.settings.env.insert("ANTIHALL_BURN_HOLD_BACKGROUND".into(), "false".into());
        }
        arm_all(&e);
        tick(&e, &mut st);
        assert!(agent(&st, "s1").flags.contains_key("burn_hard"), "{tag}: the hard flag stands either way");
        assert_eq!(marker.exists(), paused, "{tag}");
    }
}

/// T-1180: chained background jobs share one allowance in an episode: each stays under burn.wait_hold_max_spend on its own, together
/// they pass it and the pause fires.
#[test]
fn t1180_chained_background_jobs_share_one_allowance() {
    let h = home("t1180-chain");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 26 * MIN, "/w"), asst(n - 25 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n - 25 * MIN]);
    append(&p, &[asst(n - 20 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None)]);
    for (k, paused) in [false, false, true].into_iter().enumerate() {
        let t = n - (18 - 5 * k as u64) * MIN;
        let id = format!("c{k}");
        append(&p, &bg_launch(t, &id, "sleep 600"));
        append(&p, &[asst(t + MIN, &format!("w{k}"), 900_000, 10, json!([{"type": "text", "text": "waiting"}]), None)]);
        ticks(&h, &mut st, &[t + 2 * MIN]);
        assert_eq!(marker.exists(), paused, "job {k}");
        append(&p, &[notice(t + 3 * MIN, &format!("bg{id}"), "failed")]);
    }
}

/// T-1180: quick background jobs spend their own cap, not the one a test run is held under; on their own, past that cap, they hold
/// nothing.
#[test]
fn t1180_quick_background_jobs_do_not_cancel_the_hold_of_a_test_run() {
    for (tag, test_run, paused) in [("t1180-quick-test", true, false), ("t1180-quick-only", false, true)] {
        let h = home(tag);
        let n = now0();
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        write(&p, &[prompt(n - 40 * MIN, "/w"), asst(n - 39 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        ticks(&h, &mut st, &[n - 39 * MIN, n - 21 * MIN]);
        append(&p, &[asst(n - 20 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None)]);
        for k in 0..7u64 {
            let t = n - (19 - k) * MIN;
            let id = format!("q{k}");
            append(&p, &bg_launch(t, &id, "sleep 1"));
            // the jobs stay running when there is no test run: the cap alone must end their hold
            if test_run {
                append(&p, &[notice(t, &format!("bg{id}"), "failed")]);
            }
        }
        if test_run {
            append(&p, &bg_launch(n - 11 * MIN, "t", "cargo test -j4"));
        }
        ticks(&h, &mut st, &[n]);
        assert!(agent(&st, "s1").flags.contains_key("burn_hard"), "{tag}");
        assert_eq!(marker.exists(), paused, "{tag}");
    }
}

/// T-1180: after a landed commit the waste sensor's hard mark pauses nothing for burn.recent_commit_setting minutes; a subagent that
/// goes on spending with no outcome is paused after that.
#[test]
fn t1180_a_recent_commit_holds_off_the_waste_pause_only_for_its_window() {
    let h = home("t1180-commit");
    let w = work_repo("t1180-commit");
    let n = now0();
    // a working child has a live launching session; without one it counts as dead and its action is cleared
    register(&h, std::process::id(), "parent", "busy", n);
    write(&sess(&h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - 29 * MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), None)]);
    let child = h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl");
    let commit = landed_commit(&w, 1, n);
    write(&child, &[prompt(n - MIN, "/w"), tool(n, "c1", 10, "u1", "Bash", json!({"command": commit})), result(n, "u1", "ok", false)]);
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("abc.json");
    let mut st = State::default();
    ticks(&h, &mut st, &[n + MIN]);
    append(&child, &[asst(n + 11 * MIN, "c2", 900_000, 10, json!([{"type": "text", "text": "waiting on the tests"}]), None)]);
    ticks(&h, &mut st, &[n + 12 * MIN]);
    assert_eq!(agent(&st, "abc").waste.action, "hard", "the sensor marks it either way");
    assert!(!marker.exists(), "a commit 12 minutes old holds off the pause");
    append(&child, &[asst(n + 24 * MIN, "c3", 900_000, 10, json!([{"type": "text", "text": "still nothing"}]), None)]);
    ticks(&h, &mut st, &[n + 25 * MIN]);
    assert!(marker.exists(), "past the window the runaway is paused");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// A subagent `abc` in `cwd` past the hard line of the token count (T-1180), launched with the meta file `meta`: its transcript, its pause
/// marker, the state and the time of the last tick.
fn burned_child(h: &Path, cwd: &str, meta: &Value) -> (PathBuf, PathBuf, State, u64) {
    let n = now0();
    // a working child has a live launching session; without one it counts as dead
    register(h, std::process::id(), "parent", "busy", n);
    write(&sess(h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - 29 * MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), None)]);
    let child = h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl");
    write(&child, &[prompt(n - 2 * MIN, cwd), asst(n - MIN, "c0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    std::fs::write(child.with_file_name("agent-abc.meta.json"), meta.to_string()).unwrap();
    let mut st = State::default();
    ticks(h, &mut st, &[n]);
    // a sample just before the spend: the burn count looks back one agent_tracker.limits.waste_window_ms from its tick, so the spend stays
    // in view of the ticks a test makes after `at` (without it the pause ends by the clock alone, whatever the agent reported)
    ticks(h, &mut st, &[n + 15 * MIN]);
    // past the hard line of a read-only role too (agent_waste.relief widens it)
    append(&child, &[asst(n + 19 * MIN, "c1", 9_000_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    ticks(h, &mut st, &[n + 20 * MIN]);
    (child, h.join(".anti-hall/agent-tracker/breaker/abc.json"), st, n + 20 * MIN)
}

/// What the pause marker says about the agent: `None` with no marker.
fn marked_report_only(marker: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(marker).ok()?;
    serde_json::from_str::<Value>(&text).unwrap()["report_only"].as_bool()
}

/// T-1180: a paused agent with nothing to commit (a read-only launch type, or a clean repository) is marked report-only and told to
/// report; one with uncommitted work, or in a place git cannot judge, keeps the commit order.
#[test]
fn t1180_a_pause_asks_for_a_report_only_when_nothing_is_left_to_commit() {
    let w = work_repo("t1180-clean");
    let clean = w.to_string_lossy().into_owned();
    let plain = json!({"description": "worker one"});
    let cases = [
        ("clean", clean.as_str(), plain.clone(), false, true),
        ("dirty", clean.as_str(), plain.clone(), true, false),
        ("nowhere", "/w", plain, false, false),
        ("explore", "/w", json!({"description": "worker one", "agentType": "Explore"}), false, true),
        ("critic", "/w", json!({"description": "worker one", "agentType": "anti-hall:AH-critic"}), false, true),
    ];
    for (tag, cwd, meta, dirty, want) in cases {
        std::fs::write(w.join("tracked.txt"), if dirty { "uncommitted\n" } else { "v0\n" }).unwrap();
        let h = home(&format!("t1180-ro-{tag}"));
        let (_, marker, st, n) = burned_child(&h, cwd, &meta);
        assert_eq!(marked_report_only(&marker), Some(want), "{tag}");
        let a = agent(&st, "abc");
        let f = a.flags.get("burn_hard").expect("the hard flag");
        let said = signals::text_for_tests(a, "burn_hard", f, n);
        assert_eq!(said.contains("commit what works"), !want, "{tag}: {said}");
        // a role with no send or write tool (burn.final_reply_types) is told to end instead
        let order = if tag == "critic" { "the final reply is the report" } else { "report findings so far" };
        assert_eq!(said.contains(order), want, "{tag}: {said}");
        // the soft line reads no repository: only the role decides its text
        let soft = signals::text_for_tests(a, "burn_soft", f, n);
        assert_eq!(soft.contains("Commit what works"), cwd == clean || tag == "nowhere", "{tag}: {soft}");
    }
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// A role with no send or write tool (burn.final_reply_types) is marked so and told to end; a general worker with a clean repository,
/// whatever its name, is not.
#[test]
fn rv8_a_paused_role_with_no_send_tool_is_told_to_end() {
    let w = work_repo("rv8-final");
    let clean = w.to_string_lossy().into_owned();
    for (tag, meta, want) in [
        ("critic", json!({"description": "worker one", "agentType": "anti-hall:AH-critic"}), true),
        ("verifier", json!({"description": "worker one", "agentType": "AH-verifier"}), true),
        ("worker", json!({"description": "review the fixes"}), false),
    ] {
        let h = home(&format!("rv8-{tag}"));
        let (_, marker, st, n) = burned_child(&h, &clean, &meta);
        let body: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(body["final_reply"].as_bool(), Some(want), "{tag}");
        let a = agent(&st, "abc");
        let said = signals::text_for_tests(a, "burn_hard", a.flags.get("burn_hard").expect("the hard flag"), n);
        assert_eq!(said.contains("the final reply is the report"), want, "{tag}: {said}");
        let waste = signals::text_for_tests(a, "agent_waste", &Flag::default(), n);
        assert_eq!(waste.contains("the final reply is the report"), want, "{tag}: {waste}");
        assert_eq!(waste.contains("hand the work over"), !want, "{tag}: {waste}");
    }
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// A report long enough to count (agent_tracker.report_to.min_chars).
const FOUND: &str = "The cause is the marker that the tracker writes again at every tick, whatever the agent has reported to its lead.";

/// T-1180: the report a report-only agent was paused for (rewritten, written by the shell, or in its own repository, which it makes
/// dirty) ends the pause for good; new spend past the line with no further report pauses it again.
#[test]
fn t1180_a_report_ends_the_pause_of_a_report_only_agent_until_new_spend() {
    for how in ["rewrite", "shell", "inside"] {
        let h = home(&format!("t1180-report-{how}"));
        let w = work_repo(&format!("t1180-report-{how}"));
        let (child, marker, mut st, at) = burned_child(&h, &w.to_string_lossy(), &json!({"description": "worker one"}));
        assert_eq!(marked_report_only(&marker), Some(true), "{how}: precondition");
        let file = if how == "inside" { w.join("reports/r.md") } else { h.join("scratchpad/r.md") };
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        written(&file, FOUND, at + MIN + 1000);
        let path = file.to_string_lossy().into_owned();
        if how == "rewrite" {
            // the file was written before, so a second write of it is no new file
            st.agents.get_mut("abc").unwrap().files.push(path.clone());
        }
        let call = if how == "shell" {
            tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": format!("echo '{FOUND}' > {path}")}))
        } else {
            tool(at + MIN, "c2", 10, "r1", "Write", json!({"file_path": path, "content": FOUND}))
        };
        append(&child, &[call, result(at + MIN, "r1", "ok", false)]);
        ticks(&h, &mut st, &[at + 2 * MIN, at + 3 * MIN]);
        let a = agent(&st, "abc");
        assert!(a.progress > 0 && a.waste.reset_at > 0, "{how}: the report is credited");
        assert!(!a.flags.contains_key("burn_hard") && !marker.exists(), "{how}: the pause stays lifted");
        append(&child, &[asst(at + 23 * MIN, "c3", 9_000_000, 10, json!([{"type": "text", "text": "still reading"}]), None)]);
        ticks(&h, &mut st, &[at + 24 * MIN]);
        assert!(marker.exists(), "{how}: new spend with no report is paused again");
        crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
    }
}

/// T-1180: a report sent to the lead ends the pause of a report-only agent for good, and so does the same text sent again after new
/// spend paused it again (the tracker otherwise credits a text once, #972).
#[test]
fn t1180_a_report_sent_to_the_lead_ends_the_pause_each_time_it_is_asked_for() {
    let h = home("t1180-send");
    let (child, marker, mut st, mut at) = burned_child(&h, "/w", &json!({"description": "worker one", "agentType": "Explore"}));
    let text = "The cause is the marker that the tracker writes again at every tick, whatever the agent has already reported to its lead.";
    for id in ["m1", "m2"] {
        assert_eq!(marked_report_only(&marker), Some(true), "{id}: paused");
        append(&child, &[tool(at + MIN, id, 10, id, "SendMessage", json!({"to": "main", "message": text})), result(at + MIN, id, "sent", false)]);
        ticks(&h, &mut st, &[at + 2 * MIN, at + 3 * MIN]);
        let a = agent(&st, "abc");
        assert!(a.waste.reset_at > at, "{id}: the report restarts the waste window");
        assert!(!a.flags.contains_key("burn_hard") && !marker.exists(), "{id}: the pause stays lifted");
        append(&child, &[asst(at + 23 * MIN, &format!("s{id}"), 9_000_000, 10, json!([{"type": "text", "text": "still reading"}]), None)]);
        at += 24 * MIN;
        ticks(&h, &mut st, &[at]);
    }
    assert!(marker.exists(), "new spend with no report is paused again");
}

/// T-1180: a report-only agent that goes on with no report stays paused, a failed report write is none, and a report by an agent with
/// uncommitted work does not restart its waste window.
#[test]
fn t1180_the_pause_stays_without_a_report_and_uncommitted_work_still_counts() {
    let w = work_repo("t1180-stays");
    let cwd = w.to_string_lossy().into_owned();
    let path = "/nowhere/scratchpad/r.md";
    let meta = json!({"description": "worker one"});
    let put = |at: u64, id: &str, input: Value| tool(at, id, 10, id, "Write", input);
    let h = home("t1180-stays");
    let (child, marker, mut st, at) = burned_child(&h, &cwd, &meta);
    st.agents.get_mut("abc").unwrap().files.push(path.to_string());
    append(&child, &[put(at + MIN, "w1", json!({"file_path": path, "content": "x"})), result(at + MIN, "w1", "refused", true)]);
    append(&child, &[tool(at + 2 * MIN, "c3", 1000, "r2", "Read", json!({"file_path": "/w/a"})), result(at + 2 * MIN, "r2", "text", false)]);
    ticks(&h, &mut st, &[at + 3 * MIN]);
    assert_eq!((agent(&st, "abc").progress, agent(&st, "abc").waste.reset_at), (0, 0));
    assert_eq!(marked_report_only(&marker), Some(true), "no report: still paused");
    std::fs::write(w.join("tracked.txt"), "uncommitted\n").unwrap();
    let h = home("t1180-dirty");
    let (child, marker, mut st, at) = burned_child(&h, &cwd, &meta);
    st.agents.get_mut("abc").unwrap().files.push(path.to_string());
    append(&child, &[put(at + MIN, "w2", json!({"file_path": path, "content": FOUND})), result(at + MIN, "w2", "ok", false)]);
    ticks(&h, &mut st, &[at + 2 * MIN]);
    assert_eq!((agent(&st, "abc").progress, agent(&st, "abc").waste.reset_at), (0, 0), "a rewritten report earns a worker nothing");
    assert_eq!(marked_report_only(&marker), Some(false), "the commit order stands");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// Review P1: a work tree in a folder that does not answer (T-1181) is "not clean", within the gate's wait; one beside it that answers
/// is judged as before.
#[test]
fn rv1_a_place_that_does_not_answer_is_not_clean() {
    let held = std::fs::canonicalize(work_repo("rv1-held")).unwrap();
    let free = std::fs::canonicalize(work_repo("rv1-free")).unwrap();
    let pipe = held.with_extension("answer");
    crate::discard::harmless(std::fs::remove_file(&pipe)); // keep: a leftover of an earlier run
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    crate::fsgate::test_place(&held, &pipe);
    let file = |w: &Path| [w.join("tracked.txt").to_string_lossy().into_owned()];
    let began = std::time::Instant::now();
    assert!(!repo::all_clean(file(&held).iter(), None, "/w", repo::clean_budget()), "no answer is not clean");
    assert!(!repo::all_clean([].iter(), None, &held.to_string_lossy(), repo::clean_budget()), "nor for the directory the agent runs in");
    assert!(began.elapsed() < std::time::Duration::from_secs(10), "the gate bounds the wait");
    assert!(repo::all_clean(file(&free).iter(), None, "/w", repo::clean_budget()), "a work tree that answers is judged");
    // the answer: the held helper returns
    drop(std::fs::OpenOptions::new().read(true).write(true).open(&pipe).unwrap());
    for w in [&held, &free] {
        crate::discard::harmless(std::fs::remove_dir_all(w)); // keep: cleanup
    }
    crate::discard::harmless(std::fs::remove_file(&pipe)); // keep: cleanup
}

/// The repository the agent runs in counts beside another one it worked in when a command or a write of the agent was there, or when
/// nothing recorded can tell; a dirty one it never touched does not.
#[test]
fn rv2_uncommitted_work_in_the_agents_own_repository_counts_beside_a_clean_one() {
    let own = work_repo("rv2-own");
    let other = work_repo("rv2-other");
    let touched = [other.join("tracked.txt").to_string_lossy().into_owned()];
    let cwd = own.to_string_lossy().into_owned();
    let there = [other.to_string_lossy().into_owned()];
    let here = [cwd.clone()];
    let wrote = [own.join("out.txt").to_string_lossy().into_owned()];
    let clean = |ran: Option<&[String]>| repo::all_clean(touched.iter(), ran, &cwd, repo::clean_budget());
    assert!(clean(None) && clean(Some(&here)), "both clean");
    std::fs::write(own.join("tracked.txt"), "uncommitted\n").unwrap();
    assert!(!clean(None), "nothing recorded can tell");
    assert!(!clean(Some(&here)), "a command ran there");
    assert!(!clean(Some(&wrote)), "a write landed there");
    assert!(clean(Some(&there)) && clean(Some(&[])), "a dirty directory the agent never touched");
    assert!(!repo::all_clean([].iter(), Some(&there), &cwd, repo::clean_budget()), "nothing touched: its own directory is all there is");
    assert!(repo::all_clean(touched.iter(), None, "/w", repo::clean_budget()), "a directory in no repository adds nothing");
    for w in [&own, &other] {
        crate::discard::harmless(std::fs::remove_dir_all(w)); // keep: cleanup
    }
}

/// A worker started in a dirty main checkout that committed all its work in a clone is asked for its report; one whose shell command
/// ran or wrote in the checkout keeps the commit order.
#[test]
fn rv9_the_start_directory_counts_only_when_the_agent_worked_there() {
    let own = work_repo("rv9-own");
    let other = work_repo("rv9-other");
    std::fs::write(own.join("tracked.txt"), "uncommitted\n").unwrap();
    let (cwd, there) = (own.to_string_lossy().into_owned(), other.to_string_lossy().into_owned());
    for (tag, command, want) in [
        ("clone", format!("cd {there} && git status"), true),
        ("clone-semi", format!("cd {there}; git status"), true),
        ("edit-here", "sed -i s/v0/v1/ tracked.txt".to_string(), false),
        ("write-here", format!("echo x > f && cd {there} && git status"), false),
        ("git-dir", format!("git -C {there} status"), true),
        ("git-dir-and-here", format!("git -C {there} status && sed -i s/v0/v1/ tracked.txt"), false),
        ("write-there-to-here", format!("cd {there} && echo x > {cwd}/f"), false),
    ] {
        let h = home(&format!("rv9-{tag}"));
        let (child, marker, mut st, at) = burned_child(&h, &cwd, &json!({"description": "worker one"}));
        st.agents.get_mut("abc").unwrap().files.push(other.join("tracked.txt").to_string_lossy().into_owned());
        append(&child, &[tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": command})), result(at + MIN, "r1", "ok", false)]);
        // past burn.soft_hold.hold_ms: a shell write is a soft outcome, which holds the pause off for a while
        ticks(&h, &mut st, &[at + 2 * MIN, at + 15 * MIN]);
        assert_eq!(marked_report_only(&marker), Some(want), "{tag}");
    }
    for w in [&own, &other] {
        crate::discard::harmless(std::fs::remove_dir_all(w)); // keep: cleanup
    }
}

/// The pause, not the report-only mark, decides: a short report written into the agent's own repository makes it dirty (the mark turns to
/// the commit order), and a second new file, or a background write that ends ticks later, still earns nothing. A long report keeps its
/// credit under the commit order.
#[test]
fn rv11_a_short_report_earns_nothing_under_the_commit_order_either() {
    for (how, lifts) in
        [("second", false), ("background-later", false), ("append", false), ("ordered-write", true), ("ordered-shell", true), ("ordered-background", true)]
    {
        let h = home(&format!("rv11-{how}"));
        let w = work_repo(&format!("rv11-{how}"));
        if lifts || how == "append" {
            std::fs::write(w.join("tracked.txt"), "uncommitted\n").unwrap();
        }
        let (child, marker, mut st, at) = burned_child(&h, &w.to_string_lossy(), &json!({"description": "worker one"}));
        assert_eq!(marked_report_only(&marker), Some(!(lifts || how == "append")), "{how}: precondition");
        std::fs::create_dir_all(w.join("reports")).unwrap();
        let put = |name: &str, text: &str, ms: u64| {
            let file = w.join("reports").join(name);
            written(&file, text, ms);
            file.to_string_lossy().into_owned()
        };
        let write = |t: u64, id: &str, path: &str, text: &str| {
            [tool(t, &format!("m{id}"), 10, id, "Write", json!({"file_path": path, "content": text})), result(t, id, "ok", false)]
        };
        let shell = |t: u64, command: String, bg: bool| {
            let said = if bg { "Command running in background with ID: bg1" } else { "ok" };
            [tool(t, "c2", 10, "r1", "Bash", json!({"command": command, "run_in_background": bg})), result(t, "r1", said, false)]
        };
        match how {
            "second" => {
                append(&child, &write(at + MIN, "r1", &put("r.md", "x", at + MIN + 1000), "x"));
                ticks(&h, &mut st, &[at + 2 * MIN]);
                assert_eq!(marked_report_only(&marker), Some(false), "{how}: the repository is dirty now");
                append(&child, &write(at + 3 * MIN, "r2", &put("r2.md", "x", at + 3 * MIN + 1000), "x"));
            }
            "background-later" => {
                let path = put("r.md", "x", at + MIN + 1000);
                append(&child, &shell(at + MIN, format!("echo x > {path}"), true));
                ticks(&h, &mut st, &[at + 2 * MIN]);
                append(&child, &[notice(at + 3 * MIN, "bg1", "completed")]);
            }
            "append" => {
                let path = put("r.md", FOUND, at + MIN + 1000);
                append(&child, &shell(at + MIN, format!("echo x >> {path}"), false));
            }
            "ordered-write" => append(&child, &write(at + MIN, "r1", &put("r.md", FOUND, at + MIN + 1000), FOUND)),
            _ => {
                let path = put("r.md", FOUND, at + MIN + 1000);
                append(&child, &shell(at + MIN, format!("echo '{FOUND}' > {path}"), how == "ordered-background"));
                if how == "ordered-background" {
                    append(&child, &[notice(at + 2 * MIN, "bg1", "completed")]);
                }
            }
        }
        ticks(&h, &mut st, &[at + 4 * MIN, at + 15 * MIN]);
        assert_eq!(agent(&st, "abc").progress > 0, lifts, "{how}: outcome");
        // a new file is no report under the commit order: it restarts the token line, and the waste sensor's mark stays
        let source = std::fs::read_to_string(&marker).ok().map(|t| serde_json::from_str::<Value>(&t).unwrap()["source"].clone());
        assert_eq!(source == Some(json!("burn")), !lifts, "{how}: token line, marker {source:?}");
        crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
    }
}

/// A file holding `text`, last written at `ms`.
fn written(p: &Path, text: &str, ms: u64) {
    std::fs::write(p, text).unwrap();
    std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms)).unwrap();
}

/// Review P2: a report file has the least length of a sent report: a one-byte rewrite, shell write or append lifts nothing.
#[test]
fn rv3_a_report_file_shorter_than_a_report_lifts_nothing() {
    for how in ["write", "shell", "append"] {
        let h = home(&format!("rv3-{how}"));
        let (child, marker, mut st, at) = burned_child(&h, "/w", &json!({"description": "worker one", "agentType": "Explore"}));
        let file = h.join("scratchpad/r.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        // an append meets a long report already there; the others leave one byte
        written(&file, if how == "append" { FOUND } else { "x" }, at + MIN + 1000);
        let path = file.to_string_lossy().into_owned();
        st.agents.get_mut("abc").unwrap().files.push(path.clone());
        let call = match how {
            "write" => tool(at + MIN, "c2", 10, "r1", "Write", json!({"file_path": path, "content": "x"})),
            "shell" => tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": format!("echo x > {path}")})),
            _ => tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": format!("echo x >> {path}")})),
        };
        append(&child, &[call, result(at + MIN, "r1", "ok", false)]);
        // past burn.soft_hold.hold_ms: a shell write is a soft outcome, which holds the pause off for a while
        ticks(&h, &mut st, &[at + 2 * MIN, at + 15 * MIN]);
        assert_eq!(agent(&st, "abc").waste.reset_at, 0, "{how}: the waste window goes on");
        assert_eq!(agent(&st, "abc").progress, 0, "{how}: no outcome");
        assert_eq!(marked_report_only(&marker), Some(true), "{how}: still paused");
    }
}

/// The same for a report file the agent never touched before: a one-byte Write (refused or not) or shell write of a NEW report path is
/// no new-file outcome for a paused report-only agent; a long one is its report.
#[test]
fn rv10_a_new_report_file_shorter_than_a_report_lifts_nothing() {
    for (how, lifts) in [("write", false), ("refused", false), ("shell", false), ("background", false), ("write-long", true), ("shell-long", true)] {
        let h = home(&format!("rv10-{how}"));
        let w = work_repo(&format!("rv10-{how}"));
        let (child, marker, mut st, at) = burned_child(&h, &w.to_string_lossy(), &json!({"description": "worker one"}));
        assert_eq!(marked_report_only(&marker), Some(true), "{how}: precondition");
        let file = w.join("reports/r.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let text = if lifts { FOUND } else { "x" };
        written(&file, text, at + MIN + 1000);
        let path = file.to_string_lossy().into_owned();
        let calls = match how {
            "write" | "write-long" => {
                vec![tool(at + MIN, "c2", 10, "r1", "Write", json!({"file_path": path, "content": text})), result(at + MIN, "r1", "ok", false)]
            }
            "refused" => vec![tool(at + MIN, "c2", 10, "r1", "Write", json!({"file_path": path, "content": text})), result(at + MIN, "r1", "refused", true)],
            "background" => vec![
                tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": format!("echo x > {path}"), "run_in_background": true})),
                result(at + MIN, "r1", "Command running in background with ID: bg1", false),
                notice(at + MIN, "bg1", "completed"),
            ],
            _ => vec![tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": format!("echo '{text}' > {path}")})), result(at + MIN, "r1", "ok", false)],
        };
        append(&child, &calls);
        // past burn.soft_hold.hold_ms: a shell write is a soft outcome, which holds the pause off for a while
        ticks(&h, &mut st, &[at + 2 * MIN, at + 15 * MIN]);
        assert_eq!(agent(&st, "abc").progress > 0, lifts, "{how}: outcome");
        assert_eq!(marker.exists(), !lifts, "{how}: pause");
        // the token line itself holds on: a credited write restarts it and leaves at most the waste sensor's mark
        if !lifts {
            let held: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
            assert_eq!(held["source"], "burn", "{how}: token line");
        }
        crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
    }
}

/// An append is measured by the words it redirects, never by the path or what follows it: a long path to a long report lifts nothing,
/// and long words appended to it do.
#[test]
fn rv7_an_append_is_measured_without_its_path() {
    for (how, lifts) in [("plain", false), ("stderr", false), ("cd", false), ("long", true)] {
        let h = home(&format!("rv7-{how}"));
        let (child, marker, mut st, at) = burned_child(&h, "/w", &json!({"description": "worker one", "agentType": "Explore"}));
        let name = format!("{}.md", "r".repeat(100));
        let dir = h.join("scratchpad");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(&name);
        written(&file, FOUND, at + MIN + 1000);
        let path = file.to_string_lossy().into_owned();
        st.agents.get_mut("abc").unwrap().files.push(path.clone());
        let command = match how {
            "plain" => format!("echo x >> {path}"),
            "stderr" => format!("echo x >> {path} 2>&1"),
            "cd" => format!("cd {} && echo x >> {name}", dir.display()),
            _ => format!("echo '{FOUND}' >> {path}"),
        };
        append(&child, &[tool(at + MIN, "c2", 10, "r1", "Bash", json!({"command": command})), result(at + MIN, "r1", "ok", false)]);
        ticks(&h, &mut st, &[at + 2 * MIN, at + 15 * MIN]);
        assert_eq!(agent(&st, "abc").progress > 0, lifts, "{how}: outcome");
        assert_eq!(agent(&st, "abc").waste.reset_at > 0, lifts, "{how}: credit");
        assert_eq!(marker.exists(), !lifts, "{how}: pause");
    }
}

/// Review P2: the agents of one tick share one time limit for git, so a git that hangs is run once, not once for every agent over the
/// line; with a git that answers each of them is judged.
#[test]
fn rv4_one_tick_asks_a_hanging_git_once_for_all_paused_agents() {
    let w = work_repo("rv4-budget");
    let h = home("rv4-budget");
    let cwd = w.to_string_lossy().into_owned();
    let meta = json!({"description": "worker one"});
    let (first, marker, mut st, at) = burned_child(&h, &cwd, &meta);
    let second = first.with_file_name("agent-abd.jsonl");
    write(&second, &[prompt(at - MIN, &cwd), asst(at, "d0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    std::fs::write(second.with_file_name("agent-abd.meta.json"), meta.to_string()).unwrap();
    ticks(&h, &mut st, &[at + MIN]);
    append(&second, &[asst(at + 2 * MIN, "d1", 9_000_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    ticks(&h, &mut st, &[at + 3 * MIN]);
    let other = marker.with_file_name("abd.json");
    assert_eq!((marked_report_only(&marker), marked_report_only(&other)), (Some(true), Some(true)), "git answers: both judged");
    let (log, hang) = (h.join("git.log"), h.join("hang-git.sh"));
    std::fs::write(&hang, format!("#!/bin/sh\necho \"$@\" >> '{}'\nsleep 5\n", log.display())).unwrap();
    std::fs::set_permissions(&hang, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    repo::GIT_OVERRIDE.with(|g| *g.borrow_mut() = Some((hang.to_string_lossy().into_owned(), 2000)));
    ticks(&h, &mut st, &[at + 4 * MIN]);
    repo::GIT_OVERRIDE.with(|g| *g.borrow_mut() = None);
    let asked = std::fs::read_to_string(&log).unwrap().lines().filter(|l| l.contains(" status ")).count();
    assert_eq!(asked, 1, "one status run for the whole tick");
    assert_eq!((marked_report_only(&marker), marked_report_only(&other)), (Some(false), Some(false)), "no answer in time is not clean");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

/// Review P2: a session's chat titles are no launch name, so a title naming a review makes no read-only role of it; a child's is.
#[test]
fn rv6_only_a_childs_other_name_marks_a_read_only_role() {
    let said = |kind: &str| {
        let a = Agent { id: "s".into(), kind: kind_name(kind).into(), alias: "Code review lane".into(), ..Default::default() };
        let f = Flag { since: 1, evidence: 5_000_000, ..Default::default() };
        signals::text_for_tests(&a, "burn_soft", &f, 2)
    };
    for kind in ["main", "workspace"] {
        assert!(said(kind).contains("Commit what works"), "{kind}: {}", said(kind));
    }
    assert!(!said("subagent").contains("Commit what works"), "{}", said("subagent"));
}

/// PR #1533 review (P3): a test run is matched per top-level segment with its quoted strings blanked, at the program the segment runs
/// (agent_tracker.patterns.test), like a check: a word in an argument (`echo jest`, `rg 'cargo test' src`) is no test run and holds
/// nothing off, while a runner behind a `cd`, an assignment or a lock/nice wrapper still does.
#[test]
fn a_test_word_in_an_argument_holds_nothing_off_1533() {
    let h = home("burn1533-test");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 7 * MIN, "/w"), asst(n - 6 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n - 5 * MIN]);
    append(&p, &[asst(n + MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None)]);
    ticks(&h, &mut st, &[n + 2 * MIN]);
    assert!(marker.exists(), "no call in flight: the pause stands");
    let mut t = n + 3 * MIN;
    for (k, (cmd, holds)) in [
        ("sleep 600 && echo jest", false),
        ("long_job && echo jest", false),
        ("rg 'cargo test' src", false),
        ("echo \"npm test\"", false),
        ("grep -rn pytest docs", false),
        ("cat notes/go test.md", false),
        ("HOME=/x lockf -k /tmp/l cargo test -j 4", true),
        ("cd w && cargo test", true),
        ("npx jest --ci", true),
        ("python3 -m pytest -x", true),
        ("timeout 600 go test ./...", true),
    ]
    .iter()
    .enumerate()
    {
        let id = format!("u{k}");
        append(&p, &[tool(t, &format!("mu{k}"), 10, &id, "Bash", json!({"command": cmd}))]);
        ticks(&h, &mut st, &[t + MIN / 2]);
        assert_eq!(!marker.exists(), *holds, "`{cmd}` in flight holds the pause off: {holds}");
        append(&p, &[result(t + MIN, &id, "error: aborted", false)]);
        ticks(&h, &mut st, &[t + MIN + MIN / 2]);
        assert!(marker.exists(), "`{cmd}` ended with no outcome: the pause stands");
        t += 2 * MIN;
    }
}

/// PR #1533, third review: a test run is seen behind the wrappers, runners, keywords and `bash -c` it was credited behind before, and a path
/// or a word that only contains a test name is still none. Each command is in flight in a scenario of its own (a burn episode bounds how
/// many test runs hold the pause off).
#[test]
fn a_test_run_is_seen_behind_its_wrappers_1533() {
    let mut wrong = Vec::new();
    for (k, (cmd, holds)) in [
        ("uv run pytest", true),
        ("uv run --with pytest-cov pytest -x", true),
        (".venv/bin/pytest", true),
        (".venv/bin/python -m pytest", true),
        ("env A=1 cargo test", true),
        ("taskpolicy -c utility nice -n 19 cargo test", true),
        ("lockf -k /tmp/l cargo nextest run", true),
        ("cargo +nightly test", true),
        ("bash -c \"cargo test\"", true),
        ("bash -lc 'cd w && nice cargo test'", true),
        ("for i in 1 2; do cargo test; done", true),
        ("if ! npm run test:unit; then echo no; fi", true),
        ("ls .venv/bin/pytest", false),
        ("cat pytest.ini", false),
        ("./pytest/setup.sh", false),
        ("./run-pytest-later", false),
        ("pytest-watch-config --print", false),
        ("echo ';' cargo test", false),
        ("bash -c \"echo cargo test\"", false),
        ("bash cargo test", false),
        ("uv run python tools/pytest.py", false),
        ("uv add --dev pytest", false),
        ("nice rg pytest", false),
        ("command -v pytest", false),
        ("for t in cargo test; do echo $t; done", false),
    ]
    .iter()
    .enumerate()
    {
        let h = home(&format!("burn1533-wrap{k}"));
        let n = now0();
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        write(&p, &[prompt(n - 7 * MIN, "/w"), asst(n - 6 * MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        ticks(&h, &mut st, &[n - 5 * MIN]);
        append(&p, &[asst(n + MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "planning"}]), None)]);
        ticks(&h, &mut st, &[n + 2 * MIN]);
        assert!(marker.exists(), "no call in flight: the pause stands");
        append(&p, &[tool(n + 3 * MIN, "mu", 10, "u", "Bash", json!({"command": cmd}))]);
        ticks(&h, &mut st, &[n + 3 * MIN + MIN / 2]);
        if marker.exists() == *holds {
            wrong.push(format!("`{cmd}` is {} test run", if *holds { "a" } else { "no" }));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Issue #1531: `cd ~`, `cd ~/dir`, `cd $HOME/dir` and `cd ${HOME}/dir` are followed to the account's home directory, so repo state is
/// read from the clone the agent changed into; any other expansion stays unresolved.
#[test]
fn cd_follow_expands_the_home_forms_and_nothing_else_1531() {
    use crate::defaults::V;
    let cf = crate::defaults::raw("agent_tracker.cd_follow");
    let (deny, homes) = (cf.str_field("non_literal"), cf.get("home").map(V::strings).unwrap_or_default());
    assert_eq!(homes, ["~", "$HOME", "${HOME}"], "the home words are configuration");
    let home = Path::new("/h/u");
    let go = |c: &str, dir: Option<&str>, home: Option<&Path>| {
        let toks: Vec<String> = c.split(' ').map(String::from).collect();
        facts::follow_cd(&toks, dir.map(PathBuf::from), deny, &homes, home).map(|d| d.to_string_lossy().into_owned())
    };
    let at = |c: &str| go(c, Some("/w"), Some(home));
    assert_eq!(at("cd ~/work/clone").as_deref(), Some("/h/u/work/clone"));
    assert_eq!(at("cd ~").as_deref(), Some("/h/u"));
    assert_eq!(at("cd ~/").as_deref(), Some("/h/u"));
    assert_eq!(at("cd $HOME/x").as_deref(), Some("/h/u/x"));
    assert_eq!(at("cd ${HOME}/x").as_deref(), Some("/h/u/x"));
    assert_eq!(at("pushd ~/a/b").as_deref(), Some("/h/u/a/b"));
    // what stays as before
    assert_eq!(at("cd sub").as_deref(), Some("/w/sub"));
    assert_eq!(at("cd /abs/x").as_deref(), Some("/abs/x"));
    for unresolved in ["cd ~other/x", "cd $X/x", "cd $HOMEX", "cd ~/a*", "cd ~/$X", "cd ~/a${B}", "cd -x", "cd", "cd a b", "cd `pwd`", "cd a*"] {
        assert_eq!(at(unresolved), None, "{unresolved} is not literal");
    }
    assert_eq!(go("cd ~/x", Some("/w"), None), None, "no known home: unresolved");
    assert_eq!(go("cd ~/x", Some("/w"), Some(Path::new("rel"))), None, "a relative home is no home");
    assert_eq!(go("cd sub", None, Some(home)), None, "a relative directory with no known base is unresolved");
}

/// GH #458 review: the soft hold-off is bounded per burn episode, not per sliding window. A polling loop every 6 minutes for 2 hours (each
/// poll a soft outcome, each spending tokens) is paused once the episode's budget (burn.soft_hold cap / episode_ms) is spent.
#[test]
fn a_six_minute_polling_loop_is_paused_once_the_soft_episode_budget_is_spent_gh458() {
    let h = home("poll458");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let mut paused_at = None;
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        let id = format!("p{k}");
        append(
            &p,
            &[tool(t, &format!("mp{k}"), 700_000, &id, "Bash", json!({"command": format!("curl -s http://dev/status?t={k}")})), result(t, &id, "{}", false)],
        );
        ticks(&h, &mut st, &[t + MIN]);
        if marker.exists() && paused_at.is_none() {
            paused_at = Some(k);
        }
    }
    assert_eq!(agent(&st, "s1").progress, 0, "polling is no hard outcome");
    assert!(paused_at.is_some(), "a 6-minute polling loop is paused within 2 hours");
    assert!(marker.exists(), "and stays paused while it keeps polling");
}

/// An agent past the hard burn line with its pause marker written (the start of the A1/A2 acceptance tests).
fn burned(tag: &str) -> (PathBuf, PathBuf, PathBuf, State, u64) {
    burned_in(tag, "/w")
}

/// `burned`, the session working in `cwd` (an empty `cwd`: a directory `w` in the scratch home, created with its `out` folder).
fn burned_in(tag: &str, cwd: &str) -> (PathBuf, PathBuf, PathBuf, State, u64) {
    let h = home(tag);
    let w = h.join("w");
    std::fs::create_dir_all(w.join("out")).unwrap();
    // the directory is a project (its work-tree marker, no readable repository): a file in it is work though the scratch home is a temp dir
    std::fs::create_dir_all(w.join(".git")).unwrap();
    let cwd = if cwd.is_empty() { w.to_string_lossy().into_owned() } else { cwd.to_string() };
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, &cwd), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    append(&p, &[asst(n + 19 * MIN, "m1", 3_500_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    ticks(&h, &mut st, &[n + 20 * MIN]);
    assert!(marker.exists(), "precondition: paused");
    (h, p, marker, st, n)
}

/// PR #472 acceptance A1: a successful shell-file write is a HARD outcome: it adds progress and resets the burn episode.
#[test]
fn a1_a_shell_file_write_is_a_hard_outcome_and_resets_the_burn_pr472() {
    let (h, p, marker, mut st, n) = burned_in("a1-472", "");
    // the write happened: the file exists and was modified at or after the call began
    touch(&h.join("w/out/result1.txt"), n + 21 * MIN + 1000);
    append(&p, &[tool(n + 21 * MIN, "m2", 10, "w1", "Bash", json!({"command": "printf 'x\\n' > out/result1.txt"})), result(n + 21 * MIN, "w1", "", false)]);
    ticks(&h, &mut st, &[n + 22 * MIN]);
    let a = agent(&st, "s1");
    assert!(a.progress > 0, "a shell-file write adds progress");
    assert!(crate::agents::signals::tokens_since_outcome(a, n + 22 * MIN) < 1_000_000, "the burn count restarts");
    assert!(!a.flags.contains_key("burn_hard") && !marker.exists(), "the pause is lifted");
}

/// Create `p` with its modification time at `ms` (milliseconds since the epoch).
fn touch(p: &Path, ms: u64) {
    let f = std::fs::File::create(p).unwrap();
    f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms)).unwrap();
}

/// PR #472 round 3: a redirect inside a comment or a heredoc body is no write (the engine shell splitter drops both), so it earns no
/// HARD credit even when the command ends with success.
#[test]
fn w1_a_redirect_in_a_comment_or_heredoc_body_is_no_write_pr472() {
    let (h, p, _marker, mut st, n) = burned_in("w1-472", "");
    for (k, c) in ["printf ok # example > out/comment-file", "cat <<'EOF'\n> out/heredoc-file\nEOF", "echo 'a > out/quoted-file'"].iter().enumerate() {
        let t = n + (21 + k as u64) * MIN;
        let id = format!("w{k}");
        append(&p, &[tool(t, &format!("mw{k}"), 10, &id, "Bash", json!({"command": c})), result(t, &id, "", false)]);
        ticks(&h, &mut st, &[t + 30_000]);
        assert_eq!(agent(&st, "s1").progress, 0, "no HARD credit for {c:?}");
    }
}

/// PR #472 round 3: a shell write earns HARD credit only when its target exists after the call and was modified at or after the call
/// began; a missing target, a stale one or a device is at most SOFT.
#[test]
fn w2_a_write_is_hard_only_when_the_target_exists_and_is_fresh_pr472() {
    let (h, p, marker, mut st, n) = burned_in("w2-472", "");
    touch(&h.join("w/out/stale.txt"), n - 60 * MIN);
    for (k, c) in
        ["printf x > out/missing.txt", "printf x >> out/stale.txt", "printf x > /dev/stderr", "printf x > ../../../../../../dev/null"].iter().enumerate()
    {
        let t = n + (21 + k as u64) * MIN;
        let id = format!("s{k}");
        append(&p, &[tool(t, &format!("ms{k}"), 10, &id, "Bash", json!({"command": c})), result(t, &id, "", false)]);
        ticks(&h, &mut st, &[t + 30_000]);
        assert_eq!(agent(&st, "s1").progress, 0, "no HARD credit for {c:?}");
    }
    let t = n + 30 * MIN;
    touch(&h.join("w/out/real.txt"), t + 1000);
    append(&p, &[tool(t, "mr", 10, "r1", "Bash", json!({"command": "printf x > out/real.txt"})), result(t, "r1", "", false)]);
    ticks(&h, &mut st, &[t + 30_000]);
    assert!(agent(&st, "s1").progress > 0, "a real fresh write is HARD");
    assert!(!marker.exists(), "and lifts the pause");
}

/// PR #472 round 3: an agent that names a new file each call but never writes one is not held off forever: it is paused.
#[test]
fn w3_a_new_apparent_path_each_call_still_pauses_pr472() {
    let h = home("w3-472");
    let w = h.join("w");
    std::fs::create_dir_all(&w).unwrap();
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, &w.to_string_lossy()), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    for k in 0..24u64 {
        let t = n + (5 * k + 1) * MIN;
        let id = format!("f{k}");
        let c = format!("printf ok # > out/f{k}.txt");
        append(&p, &[tool(t, &format!("mf{k}"), 700_000, &id, "Bash", json!({"command": c})), result(t, &id, "", false)]);
        ticks(&h, &mut st, &[t + MIN]);
    }
    assert_eq!(agent(&st, "s1").progress, 0, "no write ever happened");
    assert!(marker.exists(), "a changed apparent path each call does not hold off the pause");
}

/// PR #472 round 3: a check backgrounded with a top-level `&` has not run when its launching shell exits 0: at most SOFT.
#[test]
fn bg1_a_check_backgrounded_with_an_ampersand_is_at_most_soft_pr472() {
    let (h, p, _marker, mut st, n) = burned_in("bg1-472", "");
    append(&p, &[tool(n + 21 * MIN, "m2", 10, "c1", "Bash", json!({"command": "npx tsc --noEmit >/dev/null 2>&1 &"})), result(n + 21 * MIN, "c1", "", false)]);
    ticks(&h, &mut st, &[n + 22 * MIN]);
    let a = agent(&st, "s1");
    assert_eq!(a.progress, 0, "a `&` check is no HARD outcome");
    assert_eq!(a.soft_ts.len(), 1, "it is exactly one SOFT outcome (which may hold the pause off within burn.soft_hold)");
}

/// PR #472 round 3: a commit or push backgrounded with a top-level `&` earns no credit from its launching shell's exit status.
#[test]
fn bg2_a_commit_or_push_backgrounded_with_an_ampersand_earns_no_credit_pr472() {
    let (h, p, _marker, mut st, n) = burned_in("bg2-472", "");
    for (k, c) in ["git commit -m x >/dev/null 2>&1 &", "git push &"].iter().enumerate() {
        let t = n + (21 + k as u64) * MIN;
        let id = format!("g{k}");
        append(&p, &[tool(t, &format!("mg{k}"), 10, &id, "Bash", json!({"command": c})), result(t, &id, "", false)]);
        ticks(&h, &mut st, &[t + 30_000]);
        let a = agent(&st, "s1");
        assert_eq!((a.progress, a.commits, a.pushes), (0, 0, 0), "no credit for {c:?}");
    }
}

/// PR #472 round 3: run_in_background plus a top-level `&` inside the task: the task's completion notice is only the launching shell's,
/// so the check earns nothing from it.
#[test]
fn bg3_run_in_background_with_an_inner_ampersand_is_no_hard_outcome_pr472() {
    let (h, p, _marker, mut st, n) = burned_in("bg3-472", "");
    let t = n + 21 * MIN;
    append(
        &p,
        &[
            tool(t, "m2", 10, "c1", "Bash", json!({"command": "npx tsc --noEmit &", "run_in_background": true})),
            result(t, "c1", "Command running in background with ID: bgx", false),
        ],
    );
    ticks(&h, &mut st, &[t + 30_000]);
    let done = "<task-notification>\n<task-id>bgx</task-id>\n<status>completed</status>\n</task-notification>";
    append(&p, &[user_text(t + MIN, done)]);
    ticks(&h, &mut st, &[t + 2 * MIN]);
    assert_eq!(agent(&st, "s1").progress, 0, "an inner `&` check is never HARD");
}

/// PR #472 acceptance A2: a passing check is a HARD outcome: it adds progress and resets the burn episode.
#[test]
fn a2_a_passing_check_is_a_hard_outcome_and_resets_the_burn_pr472() {
    let (h, p, marker, mut st, n) = burned("a2-472");
    // a failing check (non-zero exit: the tool result is an error) is no outcome
    append(
        &p,
        &[tool(n + 20 * MIN, "m1f", 10, "c0", "Bash", json!({"command": "cargo fmt --all -- --check"})), result(n + 20 * MIN, "c0", "Exit code 1", true)],
    );
    ticks(&h, &mut st, &[n + 21 * MIN]);
    assert_eq!(agent(&st, "s1").progress, 0, "a failing check adds nothing");
    append(&p, &[tool(n + 21 * MIN, "m2", 10, "c1", "Bash", json!({"command": "cargo fmt --all -- --check"})), result(n + 21 * MIN, "c1", "", false)]);
    ticks(&h, &mut st, &[n + 22 * MIN]);
    let a = agent(&st, "s1");
    assert!(a.progress > 0, "a passing check adds progress");
    assert!(crate::agents::signals::tokens_since_outcome(a, n + 22 * MIN) < 1_000_000, "the burn count restarts");
    assert!(!a.flags.contains_key("burn_hard") && !marker.exists(), "the pause is lifted");
}

/// PR #472 acceptance A3: the soft hold-off cap (burn.soft_hold cap / episode_ms) applies to every soft kind, a running build too: an
/// endless chain of overlapping background builds with no outcome still reaches the cap and is paused.
#[test]
fn a3_overlapping_background_builds_without_outcomes_still_hit_the_cap_and_pause_pr472() {
    let h = home("a3-472");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let mut paused_at = None;
    for k in 0..24u64 {
        let t = n + (5 * k + 1) * MIN;
        let id = format!("b{k}");
        append(
            &p,
            &[
                tool(t, &format!("mb{k}"), 700_000, &id, "Bash", json!({"command": "cargo build -j4", "run_in_background": true})),
                result(t, &id, &format!("Command running in background with ID: bg{k}"), false),
            ],
        );
        ticks(&h, &mut st, &[t + MIN]);
        if marker.exists() && paused_at.is_none() {
            paused_at = Some(k);
        }
    }
    assert_eq!(agent(&st, "s1").progress, 0, "a build that never ends is no outcome");
    assert!(paused_at.is_some(), "an endless chain of overlapping background builds is paused within 2 hours");
    assert!(marker.exists(), "and stays paused while it keeps launching builds");
}

/// PR #472 acceptance A4: the soft-hold episode clock starts at the last HARD outcome, not at the first soft one: a soft outcome that comes
/// more than burn.soft_hold.episode_ms after the last hard outcome holds nothing off.
#[test]
fn a4_the_episode_clock_starts_at_the_last_hard_outcome_not_the_first_soft_one_pr472() {
    let h = home("a4-472");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    // the last hard outcome: a commit at n+1
    let w = work_repo("a4-472");
    let commit = landed_commit(&w, 1, n + MIN);
    append(&p, &[tool(n + MIN, "m1", 10, "u1", "Bash", json!({"command": commit})), result(n + MIN, "u1", "ok", false)]);
    ticks(&h, &mut st, &[n + 2 * MIN]);
    let base = agent(&st, "s1").progress;
    assert!(base > 0);
    // 40 minutes of burn with no outcome at all (past the hard line inside the waste window)
    ticks(&h, &mut st, &[n + 10 * MIN, n + 19 * MIN]);
    append(&p, &[asst(n + 20 * MIN, "m2", 1_800_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    ticks(&h, &mut st, &[n + 21 * MIN]);
    append(&p, &[asst(n + 38 * MIN, "m3", 1_800_000, 10, json!([{"type": "text", "text": "reading more"}]), None)]);
    ticks(&h, &mut st, &[n + 39 * MIN]);
    assert!(marker.exists(), "precondition: paused");
    // the first soft outcome of this episode comes 40 minutes after the hard one: past episode_ms, it holds nothing off
    append(&p, &[tool(n + 41 * MIN, "m4", 10, "q1", "Bash", json!({"command": "curl -s http://dev/status"})), result(n + 41 * MIN, "q1", "{}", false)]);
    ticks(&h, &mut st, &[n + 42 * MIN]);
    assert_eq!(agent(&st, "s1").progress, base, "a probe is no hard outcome");
    assert!(marker.exists(), "the episode began at the commit 40 minutes ago: its hold-off budget is spent");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

// ---- drift --------------------------------------------------------------------------------------------------

fn drift_lines(n: u64, path: &str) -> Vec<String> {
    let mut l = vec![
        prompt(n - 30 * MIN, "/w"),
        tool(
            n - 29 * MIN,
            "t0",
            5,
            "td",
            "TodoWrite",
            json!({"todos": [{"content": "x", "activeForm": "Implementing battery gauge widget rendering", "status": "in_progress"}]}),
        ),
    ];
    for i in 0..9u64 {
        l.push(tool(n - (28 - i) * MIN, &format!("m{i}"), 5, &format!("u{i}"), "Edit", json!({"file_path": format!("{path}{i}.rs")})));
    }
    l
}

#[test]
fn work_unrelated_to_the_declared_step_is_drift_and_names_the_step() {
    let h = home("drift");
    let n = now0();
    write(&sess(&h, "s1"), &drift_lines(n, "/w/src/billing/invoice_export_"));
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "s1");
    assert!(a.flags.contains_key("drift"), "{:?} step={:?}", a.flags, a.step);
    let q = queue(&h, "s1");
    assert!(q[0]["text"].as_str().unwrap().contains("Implementing battery gauge widget rendering"), "the correction names the step: {q:?}");
}

#[test]
fn work_that_matches_the_step_is_not_drift() {
    let h = home("ondrift");
    let n = now0();
    write(&sess(&h, "s1"), &drift_lines(n, "/w/src/battery/gauge_widget_"));
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(!agent(&st, "s1").flags.contains_key("drift"));
}

// ---- subagents ----------------------------------------------------------------------------------------------

#[test]
fn a_hung_subagent_is_reported_to_the_session_that_launched_it() {
    let h = home("sub");
    let n = now0();
    write(&sess(&h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    let dir = h.join(".claude/projects/p/parent/subagents");
    write(&dir.join("agent-abc.jsonl"), &[prompt(n - 40 * MIN, "/w"), asst(n - 35 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), None)]);
    std::fs::write(dir.join("agent-abc.meta.json"), r#"{"description":"Identify skipped tests"}"#).unwrap();
    // A child doing work has a live launching session.
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "abc");
    assert_eq!((a.kind.as_str(), a.parent.as_str(), a.name.as_str()), ("subagent", "parent", "Identify skipped tests"));
    let q: Vec<Value> = queue(&h, "parent").into_iter().filter(|r| r["signal"] == "hung").collect();
    assert_eq!(q.len(), 1, "the advisory goes to the coordinator, naming the agent with its evidence");
    assert!(q[0]["text"].as_str().unwrap().contains("Identify skipped tests"), "{q:?}");
    assert!(queue(&h, "abc").is_empty(), "hung is not routed to the hung agent itself");
}

fn notice(ts: u64, id: &str, status: &str) -> String {
    let body = format!("<task-notification>\n<task-id>{id}</task-id>\n<status>{status}</status>\n</task-notification>");
    json!({"type": "user", "timestamp": iso(ts), "message": {"role": "user", "content": body}}).to_string()
}

#[test]
fn a_stopped_subagent_is_done_not_hung_and_a_live_one_still_is() {
    let h = home("stopped");
    let n = now0();
    write(&sess(&h, "parent"), &[prompt(n - 60 * MIN, "/w"), notice(n - 30 * MIN, "abc", "killed")]);
    let dir = h.join(".claude/projects/p/parent/subagents");
    for id in ["abc", "def"] {
        write(
            &dir.join(format!("agent-{id}.jsonl")),
            &[prompt(n - 70 * MIN, "/w"), asst(n - 65 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), None)],
        );
    }
    // A child doing work has a live launching session.
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    assert_eq!(signals::state_of(agent(&st, "abc")), "done", "a killed agent is done");
    assert_eq!(signals::state_of(agent(&st, "def")), "running", "an agent nothing ended is still tracked as running");
    let hung: Vec<Value> = queue(&h, "parent").into_iter().filter(|r| r["signal"] == "hung").collect();
    assert!(hung.iter().all(|r| !r["text"].as_str().unwrap().contains("abc")), "no hung reminder about the stopped agent: {hung:?}");
    assert!(hung.iter().any(|r| r["text"].as_str().unwrap().contains("def")), "the true positive still fires: {hung:?}");
}

/// #177: a subagent the coordinator stopped with `TaskStop` (a tool call answered by its result, no completion notice) is done,
/// not hung; an unanswered stop does not end it, and a stop naming another task leaves it running.
#[test]
fn a_subagent_stopped_with_task_stop_is_done_not_hung() {
    let h = home("taskstop");
    let n = now0();
    write(
        &sess(&h, "parent"),
        &[
            prompt(n - 60 * MIN, "/w"),
            tool(n - 30 * MIN, "p1", 5, "toolu_stop1", "TaskStop", json!({"task_id": "abc"})),
            result(n - 30 * MIN + 1000, "toolu_stop1", "Successfully stopped task: abc (Docs-drift review)", false),
            tool(n - 29 * MIN, "p2", 5, "toolu_stop2", "TaskStop", json!({"task_id": "ghi"})),
        ],
    );
    let dir = h.join(".claude/projects/p/parent/subagents");
    for id in ["abc", "def", "ghi"] {
        write(
            &dir.join(format!("agent-{id}.jsonl")),
            &[prompt(n - 70 * MIN, "/w"), asst(n - 65 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), None)],
        );
    }
    // A child doing work has a live launching session.
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    assert_eq!(signals::state_of(agent(&st, "abc")), "done", "an answered TaskStop ends the agent");
    assert_eq!(signals::state_of(agent(&st, "def")), "running", "nothing ended it");
    assert_eq!(signals::state_of(agent(&st, "ghi")), "running", "a stop with no result yet is not a kill");
    let hung: Vec<Value> = queue(&h, "parent").into_iter().filter(|r| r["signal"] == "hung").collect();
    assert!(hung.iter().all(|r| !r["text"].as_str().unwrap().contains("abc")), "no hung reminder about the stopped agent: {hung:?}");
}

/// A teammate is stopped by NAME (`TaskStop {"task_id":"W3"}`); the tool answers with another task id, or "No task found" when it was
/// already gone. The tracked subagent is the transcript `agent-<agent_id>`: both stops must end it; a stop issued before a respawn
/// of the same name must not end the new agent.
#[test]
fn a_teammate_stopped_by_name_is_done_not_hung() {
    let h = home("stopname");
    let n = now0();
    let spawn = |ts: u64, tuid: &str, name: &str, aid: &str| {
        json!({"type": "user", "timestamp": iso(ts), "toolUseResult": {"status": "teammate_spawned", "name": name, "agent_id": aid},
               "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tuid, "content": "Spawned successfully."}]}})
        .to_string()
    };
    write(
        &sess(&h, "parent"),
        &[
            prompt(n - 80 * MIN, "/w"),
            tool(n - 70 * MIN, "p0", 5, "toolu_a1", "Agent", json!({"name": "W3"})),
            spawn(n - 70 * MIN + 1000, "toolu_a1", "W3", "aw3-1111"),
            tool(n - 69 * MIN, "p1", 5, "toolu_a2", "Agent", json!({"name": "live31"})),
            spawn(n - 69 * MIN + 1000, "toolu_a2", "live31", "alive31-2222"),
            tool(n - 68 * MIN, "p2", 5, "toolu_a3", "Agent", json!({"name": "W4"})),
            spawn(n - 68 * MIN + 1000, "toolu_a3", "W4", "aw4-3333"),
            tool(n - 30 * MIN, "p3", 5, "toolu_s1", "TaskStop", json!({"task_id": "W3"})),
            result(n - 30 * MIN + 1000, "toolu_s1", "{\"message\":\"Successfully stopped task: t9xu321q2 (x)\",\"task_id\":\"t9xu321q2\"}", false),
            tool(n - 29 * MIN, "p4", 5, "toolu_s2", "TaskStop", json!({"task_id": "live31"})),
            result(n - 29 * MIN + 1000, "toolu_s2", "<tool_use_error>No task found with ID: live31</tool_use_error>", true),
        ],
    );
    let dir = h.join(".claude/projects/p/parent/subagents");
    for id in ["aw3-1111", "alive31-2222", "aw4-3333"] {
        write(
            &dir.join(format!("agent-{id}.jsonl")),
            &[prompt(n - 70 * MIN, "/w"), asst(n - 65 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), None)],
        );
    }
    // A child doing work has a live launching session.
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    assert_eq!(signals::state_of(agent(&st, "aw3-1111")), "done", "stopped by name, answered with another task id");
    assert_eq!(signals::state_of(agent(&st, "alive31-2222")), "done", "stopped by name, task already gone");
    assert_eq!(signals::state_of(agent(&st, "aw4-3333")), "running", "never stopped");
}

// ---- wake paths ---------------------------------------------------------------------------------------------

fn parent_with_bg(h: &Path, n: u64, arm: Option<Value>) {
    let mut l = vec![prompt(n - 10 * MIN, "/w"), asst(n - 9 * MIN, "p0", 5, 5, json!([{"type": "text", "text": "launching"}]), None)];
    if let Some(input) = arm {
        l.push(tool(n - 8 * MIN, "p1", 5, "mon", "Monitor", input));
    }
    write(&sess(h, "parent"), &l);
    write(
        &h.join(".claude/projects/p/parent/subagents/agent-bg1.jsonl"),
        &[prompt(n - 5 * MIN, "/w"), asst(n - MIN, "b1", 5, 5, json!([{"type": "text", "text": "running"}]), None)],
    );
}

#[test]
fn background_work_with_no_wake_path_gets_an_arm_reminder() {
    let h = home("unarmed");
    let n = now0();
    parent_with_bg(&h, n, None);
    // A child doing work has a live launching session.
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks_unarmed(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    let f = agent(&st, "parent").flags.get("monitor_unarmed").expect("monitor_unarmed");
    assert_eq!(f.evidence, 1);
    let q = queue(&h, "parent");
    assert!(q.iter().any(|r| r["text"].as_str().unwrap().contains("Monitor")), "{q:?}");
}

#[test]
fn an_armed_monitor_keeps_the_reminder_quiet() {
    let h = home("armed");
    let n = now0();
    parent_with_bg(&h, n, Some(json!({"command": "tail -f out", "persistent": true})));
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(!agent(&st, "parent").flags.contains_key("monitor_unarmed"));
}

// ---- wake-watch auto re-arm (T-0e) --------------------------------------------------------------------------

/// A main session with no child and no background task at all.
fn idle_main_alone(tag: &str, n: u64) -> PathBuf {
    let h = home(tag);
    write(&sess(&h, "s1"), &[prompt(n - 5 * MIN, "/w"), asst(n - MIN, "m1", 5, 5, json!([{"type": "text", "text": "done"}]), Some("end_turn"))]);
    register(&h, std::process::id(), "s1", "busy", n);
    h
}

/// A main session with one running subagent: something for a wake-watch to watch.
fn idle_main(tag: &str, n: u64) -> PathBuf {
    let h = idle_main_alone(tag, n);
    write(
        &h.join(".claude/projects/p/s1/subagents/agent-bg1.jsonl"),
        &[prompt(n - 5 * MIN, "/w"), asst(n - MIN, "b1", 5, 5, json!([{"type": "text", "text": "running"}]), None)],
    );
    h
}

fn arm_reminders(h: &Path) -> Vec<Value> {
    queue(h, "s1").into_iter().filter(|r| r["signal"] == "monitor_unarmed").collect()
}

#[test]
fn a_dead_watcher_with_a_live_child_gets_one_exact_rearm_line_and_is_then_rate_limited() {
    let n = now0();
    let h = idle_main("rearm-dead", n);
    let mut st = State::default();
    ticks_unarmed(&h, &mut st, &[n, n + MIN, n + 2 * MIN, n + 3 * MIN, n + 4 * MIN]);
    let rows = arm_reminders(&h);
    assert_eq!(rows.len(), 1, "one prompt, then the cooldown holds: {rows:?}");
    let t = rows[0]["text"].as_str().unwrap();
    assert!(
        t.contains("~/.anti-hall/ah-engine/bin/ah-engine agents wake-watch --auto 2>&1")
            && t.contains("1800000")
            && t.contains("wake-watch coverage")
            && t.contains("agents.wakeWatch=true governs it")
            && !t.contains("Re-arm")
            && !t.contains("Only re-arm"),
        "{t}"
    );
    // once the cooldown has passed (and the first line was taken) it is asked again
    take_queue(&h, "s1");
    ticks_unarmed(&h, &mut st, &[n + 30 * MIN]);
    assert_eq!(arm_reminders(&h).len(), 2);
}

/// A main whose only child is idle with an open task is exactly the session an idle-open wake row is for: it is told to re-arm.
/// Fails on the old code (only `running` children were counted).
#[test]
fn a_dead_watcher_with_an_idle_child_holding_an_open_task_is_asked_to_rearm() {
    let h = home("rearm-idle-child");
    let n = now0();
    idle_subagent(&h, n, 30);
    let mut st = State::default();
    ticks_unarmed(&h, &mut st, &[n, n + MIN, n + 2 * MIN, n + 3 * MIN]);
    assert!(agent(&st, "w1").open && !agent(&st, "w1").running);
    let rows: Vec<Value> = queue(&h, "parent").into_iter().filter(|r| r["signal"] == "monitor_unarmed").collect();
    assert_eq!(rows.len(), 1, "{:?}", queue(&h, "parent"));
}

/// A panic of the agent half of the merged watcher is not silent: one stdout line names the half, the counter moves, and the half
/// counts as never armed (the other half keeps the process).
#[test]
fn a_panic_of_the_agent_half_prints_one_line_naming_it_and_is_counted() {
    crate::metrics::reset_this_thread();
    let mut lines: Vec<String> = Vec::new();
    let code = wake::guarded(|| -> Option<i32> { panic!("boom") }, &mut |l| lines.push(l.to_string()));
    assert_eq!(code, None);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("[agent-wake]") && lines[0].contains("agent half") && lines[0].contains("crashed"), "{lines:?}");
    assert_eq!(crate::metrics::bumped_on_this_thread("merged_watch_failed", &[("half", "agent")]), 1);
    // a half that returns normally prints nothing and keeps its code
    let mut quiet: Vec<String> = Vec::new();
    assert_eq!(wake::guarded(|| Some(0), &mut |l| quiet.push(l.to_string())), Some(0));
    assert!(quiet.is_empty());
}

/// #614: the re-arm line asked for an action the session had no use for: with no live child and no background task there is nothing to
/// wake it for. Fails on the old code (monitor_min_bg = 0 raised the flag for any live main session).
#[test]
fn a_dead_watcher_with_no_live_child_is_not_asked_to_rearm_and_the_suppression_is_counted() {
    let n = now0();
    let h = idle_main_alone("rearm-nochild", n);
    let mut st = State::default();
    crate::metrics::reset_this_thread();
    ticks_unarmed(&h, &mut st, &[n, n + MIN, n + 2 * MIN, n + 3 * MIN]);
    assert!(arm_reminders(&h).is_empty() && !agent(&st, "s1").flags.contains_key("monitor_unarmed"), "{:?}", queue(&h, "s1"));
    assert!(crate::metrics::bumped_on_this_thread("monitor_nag_suppressed", &[("reason", "no_live_child")]) >= 1);
    // the moment a child runs, the same dead watcher is asked for
    write(
        &h.join(".claude/projects/p/s1/subagents/agent-bg1.jsonl"),
        &[prompt(n + 4 * MIN, "/w"), asst(n + 5 * MIN - 1000, "b1", 5, 5, json!([{"type": "text", "text": "running"}]), None)],
    );
    ticks_unarmed(&h, &mut st, &[n + 5 * MIN, n + 6 * MIN, n + 7 * MIN]);
    assert_eq!(arm_reminders(&h).len(), 1, "{:?}", queue(&h, "s1"));
}

#[test]
fn a_session_inside_the_start_up_grace_is_not_asked_to_rearm() {
    let n = now0();
    let h = idle_main("rearm-grace", n);
    let mut st = State::default();
    ticks_unarmed(&h, &mut st, &[n, n + MIN / 4]);
    assert!(!agent(&st, "s1").flags.contains_key("monitor_unarmed"));
}

#[test]
fn a_live_watcher_keeps_the_rearm_line_silent_and_a_recovery_is_counted() {
    let n = now0();
    let h = idle_main("rearm-live", n);
    let mut st = State::default();
    for t in [n, n + MIN, n + 2 * MIN] {
        let e = env(&h, t);
        arm_wake(&e, "s1");
        tick(&e, &mut st);
    }
    assert!(arm_reminders(&h).is_empty() && !agent(&st, "s1").flags.contains_key("monitor_unarmed"));
    // the watcher dies: asked once; it comes back: the flag clears as recovered
    ticks_unarmed(&h, &mut st, &[n + 10 * MIN, n + 11 * MIN, n + 12 * MIN]);
    assert_eq!(arm_reminders(&h).len(), 1);
    let e = env(&h, n + 13 * MIN);
    arm_wake(&e, "s1");
    tick(&e, &mut st);
    assert!(!agent(&st, "s1").flags.contains_key("monitor_unarmed"));
    assert_eq!(st.day(&e).recovered, 1);
}

#[test]
fn a_switched_off_watcher_is_said_once_and_never_asked_for() {
    let n = now0();
    let h = idle_main("rearm-off", n);
    let mut st = State::default();
    for t in [n, n + MIN, n + 2 * MIN, n + 40 * MIN, n + 90 * MIN] {
        let mut e = env(&h, t);
        e.settings.env.insert("ANTIHALL_AGENT_WAKE_WATCH".into(), "false".into());
        tick(&e, &mut st);
    }
    assert!(arm_reminders(&h).is_empty());
    let off: Vec<Value> = queue(&h, "s1").into_iter().filter(|r| r["signal"] == "monitor_off").collect();
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(off[0]["text"].as_str().unwrap().contains("agents.wakeWatch=false"));
}

/// The spawn-environment reader of a host where exactly the processes `pids` run under Orca (they carry its session marker) and every
/// other process runs under no harness at all.
fn orca_for(pids: &[u32]) -> crate::agents::SpawnEnv {
    let pids = pids.to_vec();
    use crate::procid::SpawnRead;
    std::sync::Arc::new(
        move |pid, name| if pids.contains(&pid) && name == "ORCA_AGENT_SESSION_ID" { SpawnRead::Value("orca-s".to_string()) } else { SpawnRead::Unset },
    )
}

/// A second main session `sid` of process `pid`, with one running subagent: the same shape as `idle_main`.
fn idle_main_of(h: &Path, sid: &str, pid: u32, n: u64) {
    register(h, pid, sid, "busy", n);
    write(&sess(h, sid), &[prompt(n - 5 * MIN, "/w"), asst(n - MIN, "m1", 5, 5, json!([{"type": "text", "text": "done"}]), Some("end_turn"))]);
    write(
        &h.join(format!(".claude/projects/p/{sid}/subagents/agent-bg-{sid}.jsonl")),
        &[prompt(n - 5 * MIN, "/w"), asst(n - MIN, "b1", 5, 5, json!([{"type": "text", "text": "running"}]), None)],
    );
}

/// The wake-watch switch follows the host of the session a reminder is about, not the host that runs the tick (defect eeec9f70024f, P1 2):
/// one tick over an Orca session and a plain one speaks for each by its own host, whichever host the observer is.
#[test]
fn one_tick_over_two_hosts_follows_each_target_sessions_own_host() {
    let n = now0();
    let (orca_pid, plain_pid) = (std::process::id(), std::os::unix::process::parent_id());
    for observer_on_orca in [false, true] {
        let h = home(if observer_on_orca { "two-hosts-orca-observer" } else { "two-hosts-plain-observer" });
        idle_main_of(&h, "s1", orca_pid, n);
        idle_main_of(&h, "s2", plain_pid, n);
        let mut st = State::default();
        for t in [n, n + MIN, n + 2 * MIN, n + 40 * MIN] {
            let mut e = env(&h, t);
            e.spawn_env = orca_for(&[orca_pid]);
            if observer_on_orca {
                e.settings.env.insert("ORCA_AGENT_SESSION_ID".into(), "observer-orca".into());
            }
            tick(&e, &mut st);
        }
        let sig = |sid: &str, name: &str| queue(&h, sid).into_iter().filter(|r| r["signal"] == name).count();
        assert_eq!(
            (sig("s1", "monitor_unarmed"), sig("s1", "monitor_off")),
            (0, 1),
            "orca session, observer_on_orca={observer_on_orca}: {:?}",
            queue(&h, "s1")
        );
        assert_eq!(
            (sig("s2", "monitor_off"), sig("s2", "monitor_unarmed") > 0),
            (0, true),
            "plain session, observer_on_orca={observer_on_orca}: {:?}",
            queue(&h, "s2")
        );
    }
}

/// Orca delivers its own idle reminders: the tracker raises neither idle_open_task nor idle_no_agents for a session on Orca, while the
/// same sessions elsewhere still get them and the parallel-dispatch reminder is untouched.
#[test]
fn on_orca_the_idle_task_reminders_are_silent_and_parallel_dispatch_still_speaks() {
    let n = now0();
    for on_orca in [false, true] {
        let tag = format!("idle-silent-{on_orca}");
        let pids: &[u32] = if on_orca { &[std::process::id()] } else { &[] };
        // idle_open_task: an idle subagent with an open task
        let h = home(&tag);
        idle_subagent(&h, n, 30);
        let mut st = State::default();
        for t in [n, n + MIN] {
            let mut e = env(&h, t);
            e.spawn_env = orca_for(pids);
            arm_all(&e);
            tick(&e, &mut st);
        }
        let open_rows = queue(&h, "parent").iter().filter(|r| r["signal"] == "idle_open_task").count()
            + wake_rows(&h, "parent").iter().filter(|r| r["text"].as_str().is_some_and(|t| t.contains("gauge worker"))).count();
        assert_eq!(open_rows > 0, !on_orca, "idle_open_task, on_orca={on_orca}: {:?}", queue(&h, "parent"));
        assert_eq!(agent(&st, "w1").flags.contains_key("idle_open_task"), !on_orca, "idle_open_task flag, on_orca={on_orca}");
        // idle_no_agents: an idle main with a dispatchable task and nothing running; underparallel: gaps in the reply under the cap
        let h2 = home(&format!("{tag}-main"));
        let task = json!({"id": "1", "subject": "Orphaned work", "status": "in_progress", "owner": "ghost", "blockedBy": []});
        task_file(&h2, SID, task);
        main_session(&h2, SID, n, 15, "done for now");
        let mut st2 = State::default();
        for t in [n, n + MIN] {
            let mut e = env(&h2, t);
            e.spawn_env = orca_for(pids);
            arm_all(&e);
            tick(&e, &mut st2);
        }
        let idle = queue(&h2, SID).iter().filter(|r| r["signal"] == "idle_no_agents").count();
        assert_eq!(idle > 0, !on_orca, "idle_no_agents, on_orca={on_orca}: {:?}", queue(&h2, SID));
        let h3 = home(&format!("{tag}-parallel"));
        main_session(&h3, "s1", n, 5, "Status.\nKnown gaps:\n- wire the codex port\n- add the docs page\nThat is all.");
        task_file(&h3, "s1", json!({"id": "1", "subject": "Add the docs page", "status": "in_progress", "owner": "w1", "blockedBy": []}));
        running_sub(&h3, "s1", n, 1);
        let mut st3 = State::default();
        for t in [n, n + MIN] {
            let mut e = env(&h3, t);
            e.spawn_env = orca_for(pids);
            arm_all(&e);
            tick(&e, &mut st3);
        }
        assert_eq!(
            queue(&h3, "s1").iter().filter(|r| r["signal"] == "underparallel").count(),
            1,
            "parallel dispatch is never silenced, on_orca={on_orca}: {:?}",
            queue(&h3, "s1")
        );
    }
}

/// Review2 P2 1: a session's environment is read once per Env (one tick), however many signals and gates ask for its host.
#[test]
fn a_session_environment_is_read_once_per_tick() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let h = home("host-read-once");
    let reads = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let mut e = env(&h, now0());
    e.spawn_env = std::sync::Arc::new(move |_, _| {
        counter.fetch_add(1, Ordering::Relaxed);
        crate::procid::SpawnRead::Unset
    });
    let first = e.host_of(77);
    let after_first = reads.load(Ordering::Relaxed);
    assert!(after_first > 0, "the first resolution reads the process");
    for _ in 0..5 {
        assert_eq!(e.host_of(77), first);
    }
    assert_eq!(reads.load(Ordering::Relaxed), after_first, "later asks for the same process read nothing");
    e.host_of(78);
    assert!(reads.load(Ordering::Relaxed) > after_first, "another process is read on its own");
}

/// Review2 P1 2: both arming gates of the merged watcher (the agent half and the mesh half) take ONE host, the watched session's own, from
/// its process, whatever markers the watcher process carries. The same resolved host gives the agent switch and the mesh switch.
#[test]
fn the_merged_watcher_resolves_one_host_from_the_watched_session_for_both_halves() {
    let n = now0();
    let pid = std::process::id();
    for (tag, caller_orca, target_orca) in [("c-plain-t-orca", false, true), ("c-orca-t-plain", true, false)] {
        let h = home(&format!("one-host-{tag}"));
        register(&h, pid, "watched", "busy", n);
        let mut e = env(&h, n);
        let pids: Vec<u32> = if target_orca { vec![pid] } else { vec![] };
        e.spawn_env = orca_for(&pids);
        e.settings.env.insert("CLAUDE_SESSION_ID".into(), "watched".into());
        if caller_orca {
            e.settings.env.insert("ORCA_AGENT_SESSION_ID".into(), "caller-orca".into());
        }
        let host = wake::serving_host(&e);
        assert_eq!(host.as_deref(), target_orca.then_some("orca"), "{tag}: the watched session's host, not the caller's");
        // the agent half's switch from that host: off on Orca while unset, on elsewhere
        assert_eq!(e.switch_for_host("agent_tracker.wake_setting", host.as_deref()), !target_orca, "{tag}: agent switch");
        // and the same answer is what the mesh half is handed (see ah-mesh wakew::who: switched_off_for_host takes exactly this value)
    }
}

/// Review2 P1 3: the host of a target session when its environment cannot be read. A missing process, an unreadable environment and pid 0
/// resolve to no host (the `default` row: nothing silenced or switched off), never to the observer's own markers; a readable session
/// without markers is plain; the observer's per-call override and markers never decide for another session.
#[test]
fn the_target_host_falls_back_to_unknown_and_never_takes_the_observers_overrides() {
    use crate::procid::SpawnRead;
    let h = home("target-host");
    let n = now0();
    let host_with = |reader: crate::agents::SpawnEnv, observer: &[(&str, &str)], pid: u32| {
        let mut e = env(&h, n);
        e.spawn_env = reader;
        for (k, v) in observer {
            e.settings.env.insert((*k).into(), (*v).into());
        }
        e.host_of(pid)
    };
    let observer_orca = [("ORCA_AGENT_SESSION_ID", "observer-orca")];
    let gone: crate::agents::SpawnEnv = std::sync::Arc::new(|_, _| SpawnRead::Unreadable);
    // missing / exited process and unreadable environment: Unknown, even when the observer itself is on Orca
    assert_eq!(host_with(gone.clone(), &observer_orca, 4242), crate::agents::TargetHost::Unknown);
    assert_eq!(host_with(gone, &[], 4242), crate::agents::TargetHost::Unknown);
    // a pid of 0 names no target: Unknown, not the observer's environment
    assert_eq!(host_with(orca_for(&[0]), &observer_orca, 0), crate::agents::TargetHost::Unknown);
    // unreadable halfway (a variable of a later harness cannot be read): still Unknown, never a partial answer
    let half: crate::agents::SpawnEnv =
        std::sync::Arc::new(|_, name| if name == "ORCA_AGENT_SESSION_ID" { SpawnRead::Value("o".into()) } else { SpawnRead::Unreadable });
    assert_eq!(host_with(half, &[], 77), crate::agents::TargetHost::Unknown);
    // a readable session with no marker is plain, whatever the observer carries
    assert_eq!(host_with(orca_for(&[]), &observer_orca, 77), crate::agents::TargetHost::Plain);
    // the observer's per-call override does not leak: "none" does not hide a readable Orca target, "orca" does not turn a plain one Orca
    assert_eq!(host_with(orca_for(&[77]), &[("ANTIHALL_HARNESS", "none")], 77), crate::agents::TargetHost::Host("orca".into()));
    assert_eq!(host_with(orca_for(&[]), &[("ANTIHALL_HARNESS", "orca")], 77), crate::agents::TargetHost::Plain);
    // the target's own per-call choice applies to that target
    let own_none: crate::agents::SpawnEnv = std::sync::Arc::new(|_, name| match name {
        "ORCA_AGENT_SESSION_ID" => SpawnRead::Value("o".into()),
        "ANTIHALL_HARNESS" => SpawnRead::Value("none".into()),
        _ => SpawnRead::Unset,
    });
    assert_eq!(host_with(own_none, &[], 77), crate::agents::TargetHost::Plain);
}

/// Owner decision 2026-12-18 (defect eeec9f70024f): on Orca the wake-watch is off while the owner set no switch, so nothing asks the
/// session to arm a Monitor; the owner's own value wins over the host default.
#[test]
fn on_orca_the_watcher_is_off_by_default_and_never_asked_for_but_an_owner_value_wins() {
    let n = now0();
    let h = idle_main("rearm-orca", n);
    let mut st = State::default();
    for t in [n, n + MIN, n + 2 * MIN, n + 40 * MIN, n + 90 * MIN] {
        let mut e = env(&h, t);
        e.spawn_env = orca_for(&[std::process::id()]);
        tick(&e, &mut st);
    }
    assert!(arm_reminders(&h).is_empty(), "{:?}", queue(&h, "s1"));
    let off: Vec<Value> = queue(&h, "s1").into_iter().filter(|r| r["signal"] == "monitor_off").collect();
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(off[0]["text"].as_str().unwrap().contains("agents.wakeWatch=false"));
    // the owner turned it on: the host default no longer applies
    let h2 = idle_main("rearm-orca-on", n);
    let mut st2 = State::default();
    for t in [n, n + MIN, n + 2 * MIN, n + 40 * MIN, n + 90 * MIN] {
        let mut e = env(&h2, t);
        e.spawn_env = orca_for(&[std::process::id()]);
        e.settings.env.insert("ANTIHALL_AGENT_WAKE_WATCH".into(), "true".into());
        tick(&e, &mut st2);
    }
    assert!(queue(&h2, "s1").iter().all(|r| r["signal"] != "monitor_off"), "{:?}", queue(&h2, "s1"));
    assert!(!arm_reminders(&h2).is_empty(), "an owner-enabled watcher is asked for again");
}

/// Switch the watcher off through the plugin option the DevSwarm setting reads (`devswarm.wakeWatch`).
fn devswarm_watch_off(e: &mut Env) {
    let key = format!("{}{}", defaults::text("guardkit.plugin_option_prefix"), "devswarm_wake_watch".to_ascii_uppercase());
    e.settings.env.insert(key, "false".into());
}

#[test]
fn a_workspace_with_an_unarmed_lock_and_the_switch_off_gets_the_off_notice_not_the_arm_command() {
    let h = home("ws-off");
    let n = now0();
    devswarm(&h, n, Some(n - 10 * MIN));
    let mut st = State::default();
    for t in [n, n + MIN, n + 2 * MIN] {
        let mut e = env(&h, t);
        e.settings.env.insert("ANTIHALL_AGENT_WAKE_WATCH".into(), "false".into());
        devswarm_watch_off(&mut e);
        tick(&e, &mut st);
    }
    assert_eq!(agent(&st, "sessW").ws.as_ref().unwrap().armed, Some(false));
    assert!(!agent(&st, "sessW").flags.contains_key("monitor_unarmed"));
    let q = queue(&h, "sessW");
    assert!(q.iter().all(|r| r["signal"] != "monitor_unarmed"), "{q:?}");
    let off: Vec<&Value> = q.iter().filter(|r| r["signal"] == "monitor_off").collect();
    assert_eq!(off.len(), 1, "{q:?}");
    let t = off[0]["text"].as_str().unwrap();
    assert!(t.contains("devswarm.wakeWatch=false") && !t.contains("--auto"), "{t}");
}

/// #969 (live, a DevSwarm Primary at load 50-100): the merged watcher (`agents wake-watch --auto`) was live and itself delivered
/// "no live wake-watch covers this workspace" (the wake row's own delivery proves the process ran) while the tracker read the
/// workspace's lock as not live. The agent half's fresh stamp is the same live process: the workspace is covered, and the order to
/// arm a second watcher (which would only be refused as held) is not sent.
#[test]
fn a_workspace_whose_merged_watcher_stamp_is_fresh_is_covered_even_when_its_lock_reads_stale() {
    let h = home("ws-stamp");
    let n = now0();
    devswarm(&h, n, Some(n - 10 * MIN)); // the DevSwarm half's lock reads stale
    let mut st = State::default();
    for t in [n, n + MIN, n + 2 * MIN] {
        let e = env(&h, t);
        arm_wake(&e, "sessW"); // the agent half of the same process renews its stamp
        tick(&e, &mut st);
    }
    assert_eq!(agent(&st, "sessW").ws.as_ref().unwrap().armed, Some(false), "the lock alone reads unarmed");
    assert!(!agent(&st, "sessW").flags.contains_key("monitor_unarmed"), "the live merged watcher covers the workspace");
    assert!(queue(&h, "sessW").iter().all(|r| r["signal"] != "monitor_unarmed"));
}

#[test]
fn a_workspace_follows_devswarm_wake_watch_not_agents_wake_watch() {
    let h = home("ws-own-switch");
    let n = now0();
    devswarm(&h, n, Some(n - 10 * MIN));
    let mut st = State::default();
    // agents.wakeWatch off must not silence a workspace whose own switch is on
    for t in [n, n + MIN, n + 2 * MIN] {
        let mut e = env(&h, t);
        e.settings.env.insert("ANTIHALL_AGENT_WAKE_WATCH".into(), "false".into());
        tick(&e, &mut st);
    }
    assert!(agent(&st, "sessW").flags.contains_key("monitor_unarmed"));
    assert!(queue(&h, "sessW").iter().all(|r| r["signal"] != "monitor_off"));
}

#[test]
fn codex_is_never_asked_to_arm_a_monitor() {
    let h = home("rearm-codex");
    let n = now0();
    let day = h.join(".codex/sessions/2026/10/22");
    std::fs::create_dir_all(&day).unwrap();
    let meta = json!({"type": "session_meta", "payload": {"id": "01a16132-cccc", "cwd": "/cx"}}).to_string();
    write(&day.join("rollout-2026-10-22T05-21-20-01a16132-cccc.jsonl"), &[meta, json!({"type": "response_item", "payload": {}}).to_string()]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "01a16132-cccc");
    assert_eq!(a.kind, "codex");
    assert!(a.flags.is_empty(), "{:?}", a.flags.keys().collect::<Vec<_>>());
}

// ---- DevSwarm -----------------------------------------------------------------------------------------------

fn devswarm(h: &Path, n: u64, lock_ts: Option<u64>) {
    let d = h.join(".anti-hall/devswarm");
    write(
        &h.join(".claude/projects/p/sessW.jsonl"),
        &[prompt(n - 5 * MIN, "/wt/x"), asst(n - MIN, "w1", 5, 5, json!([{"type": "text", "text": "on it"}]), Some("end_turn"))],
    );
    std::fs::create_dir_all(d.join("workspaces")).unwrap();
    std::fs::create_dir_all(d.join("plans")).unwrap();
    std::fs::create_dir_all(d.join("locks")).unwrap();
    std::fs::write(d.join("workspaces/ws1.json"), r#"{"id":"ws1","sessionId":"sessW","worktreePath":"/wt/x"}"#).unwrap();
    std::fs::write(
        d.join("plans/primary-1.json"),
        r#"{"worktreePath":"/wt/x","steps":[{"n":1,"text":"Add the gauge","status":"done"},{"n":2,"text":"Wire telemetry export","status":"doing","ts":5}]}"#,
    )
    .unwrap();
    if let Some(ts) = lock_ts {
        std::fs::write(d.join("locks/wake-watch-ws1.lock"), json!({"ts": ts, "pid": std::process::id()}).to_string()).unwrap();
    }
}

fn outbox(h: &Path) -> Vec<Value> {
    std::fs::read_to_string(h.join(".anti-hall/agent-tracker/mesh-outbox.ndjson"))
        .map(|t| t.lines().map(|l| serde_json::from_str(l).unwrap()).collect())
        .unwrap_or_default()
}

#[test]
fn a_workspace_without_a_live_wake_watch_is_told_the_exact_arm_command_in_its_session_queue_and_the_mesh() {
    let h = home("ws-stale");
    let n = now0();
    devswarm(&h, n, Some(n - 10 * MIN));
    let mut st = State::default();
    let mut e = env(&h, n);
    e.plugin_root = Some(PathBuf::from("/plug"));
    tick(&e, &mut st);
    assert_eq!(agent(&st, "sessW").progress, 0, "steps done before the first look are history, not progress");
    std::fs::write(
        h.join(".anti-hall/devswarm/plans/primary-1.json"),
        r#"{"worktreePath":"/wt/x","steps":[{"n":1,"text":"Add the gauge","status":"done"},{"n":2,"text":"Wire telemetry export","status":"done","ts":5}]}"#,
    )
    .unwrap();
    e.now_ms = n + MIN;
    tick(&e, &mut st);
    e.now_ms = n + 2 * MIN;
    tick(&e, &mut st);
    let a = agent(&st, "sessW");
    assert_eq!(a.kind, kind_name("workspace"));
    assert_eq!(a.step, "Wire telemetry export", "the plan step is the declared step");
    assert_eq!(a.progress, weight("step"), "a plan step finished while tracked is progress");
    assert!(a.flags.contains_key("monitor_unarmed"));
    let rows = outbox(&h);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0]["workspace"].as_str(), rows[0]["to_parent"].as_bool()), (Some("ws1"), Some(false)));
    assert!(
        rows[0]["text"].as_str().unwrap().contains("exec \"$HOME/.anti-hall/ah-engine/bin/ah-engine\"")
            && !rows[0]["text"].as_str().unwrap().contains("AH_ENGINE_PLUGIN_ROOT")
            && !rows[0]["text"].as_str().unwrap().contains("node "),
        "{rows:?}"
    );
    assert!(rows[0]["text"].as_str().unwrap().contains("agents wake-watch --auto"), "{rows:?}");
    // root cause of a Primary never being told (2026-10-22): the mesh outbox has no reader, so the workspace's own session queue is the
    // delivery that reaches it; it is a session, and its hook delivers the queue
    let q = queue(&h, "sessW");
    assert_eq!(q.len(), 1, "{q:?}");
    assert!(q[0]["text"].as_str().unwrap().contains("agents wake-watch --auto") && !q[0]["text"].as_str().unwrap().contains("node "), "{q:?}");
}

#[test]
fn a_workspace_with_a_fresh_live_wake_watch_is_quiet() {
    let h = home("ws-armed");
    let n = now0();
    devswarm(&h, n, Some(n));
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert_eq!(agent(&st, "sessW").ws.as_ref().unwrap().armed, Some(true));
    assert!(agent(&st, "sessW").flags.is_empty());
    assert!(outbox(&h).is_empty());
}

#[test]
fn a_workspace_is_armed_by_a_live_lock_of_another_row_on_its_checkout() {
    // #181: the Monitor armed under a sibling row id of the same checkout still covers ws1 (the check `inbox tick` makes)
    let h = home("ws-armed-by-checkout");
    let n = now0();
    devswarm(&h, n, None);
    let d = h.join(".anti-hall/devswarm");
    std::fs::write(d.join("workspaces/ws2.json"), r#"{"id":"ws2","sessionId":"sessW2","worktreePath":"/wt/x"}"#).unwrap();
    std::fs::write(d.join("locks/wake-watch-ws2.lock"), json!({"ts": n, "pid": std::process::id()}).to_string()).unwrap();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert_eq!(agent(&st, "sessW").ws.as_ref().unwrap().armed, Some(true));
    assert!(!agent(&st, "sessW").flags.contains_key("monitor_unarmed"));
}

#[test]
fn without_devswarm_nothing_devswarm_happens() {
    let h = home("no-ds");
    let n = now0();
    write(&sess(&h, "sessW"), &[prompt(n - 5 * MIN, "/wt/x"), asst(n - MIN, "w1", 5, 5, json!([{"type": "text", "text": "on it"}]), Some("end_turn"))]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "sessW");
    assert!(a.ws.is_none() && a.kind == kind_name("main"));
    assert!(outbox(&h).is_empty());
}

// ---- heartbeat ----------------------------------------------------------------------------------------------

#[test]
fn a_stale_running_heartbeat_of_no_followed_session_reaches_nobody_and_a_finished_one_is_ignored() {
    // GH #430: a heartbeat row goes only to the session that wrote it; an unowned job's row used to go to the newest main session
    let h = home("hb");
    let n = now0();
    write(&sess(&h, "main1"), &[prompt(n - 3 * MIN, "/w"), asst(n - MIN, "m1", 5, 5, json!([{"type": "text", "text": "ok"}]), Some("end_turn"))]);
    let hb = h.join(".anti-hall/agents");
    std::fs::create_dir_all(&hb).unwrap();
    std::fs::write(hb.join("job1.json"), json!({"id": "job1", "ts": n - 30 * MIN, "status": "running", "step": "compiling"}).to_string()).unwrap();
    std::fs::write(hb.join("job2.json"), json!({"id": "job2", "ts": n - 30 * MIN, "status": "done"}).to_string()).unwrap();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(st.agents.contains_key("heartbeatjob1") && !st.agents.contains_key("heartbeatjob2"));
    let q = queue(&h, "main1");
    assert!(!q.iter().any(|r| r["text"].as_str().unwrap().contains("compiling")), "{q:?}");
}

// ---- cooldowns, caps, outcomes ------------------------------------------------------------------------------

/// The injected clock of the cooldown, cap and outcome tests: noon UTC of a fixed day, so the day bucket (`now_ms / day_ms`) of the
/// later ticks never depends on the time of day the suite runs at (it used to split within 40 minutes before 00:00 UTC).
const HUNG_CLOCK_MS: u64 = 1_768_478_400_000;

fn hung_home(tag: &str) -> (PathBuf, u64, PathBuf) {
    let h = home(tag);
    let n = HUNG_CLOCK_MS;
    let p = sess(&h, "s1");
    write(&p, &[prompt(n - 60 * MIN, "/w"), asst(n - 55 * MIN, "m1", 5, 5, json!([{"type": "text", "text": "working"}]), None)]);
    (h, n, p)
}

#[test]
fn a_cooldown_holds_the_next_reminder_back_and_says_so_once() {
    let (h, n, _) = hung_home("cool");
    let mut st = State::default();
    emit::take_queued();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN, n + 3 * MIN]);
    assert_eq!(queue(&h, "s1").len(), 1, "inside the cooldown nothing more is queued");
    let evs = emit::take_queued();
    let held = evs.iter().filter(|e| e.h.as_str() == "reminder" && e.o == crate::telemetry::event::Outcome::Skip).count();
    assert_eq!(held, 1, "the suppression is recorded once per cooldown, not once per tick");
    take_queue(&h, "s1"); // a reminder still waiting for its prompt is never queued twice, so the first one is taken before the cooldown ends
    ticks(&h, &mut st, &[n + 40 * MIN]);
    assert_eq!(queue(&h, "s1").len(), 2, "after the cooldown it is queued again");
    assert_eq!(st.today(&env(&h, n)).queued, 2);
    assert_eq!(st.today(&env(&h, n)).suppressed, 1);
}

#[test]
fn an_agent_with_an_undelivered_reminder_is_not_flooded() {
    let (h, n, _) = hung_home("pending-cap");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 35 * MIN, n + 70 * MIN, n + 105 * MIN, n + 140 * MIN]);
    assert_eq!(queue(&h, "s1").len(), 1, "the same reminder about the same agent waits for its prompt instead of stacking");
}

#[test]
fn recovery_after_a_reminder_is_recorded_with_how_long_it_took() {
    let (h, n, p) = hung_home("recover");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    emit::take_queued();
    append(&p, &[asst(n + 6 * MIN, "m2", 5, 5, json!([{"type": "text", "text": "back"}]), Some("end_turn"))]);
    ticks(&h, &mut st, &[n + 7 * MIN]);
    assert!(agent(&st, "s1").flags.is_empty());
    let evs = emit::take_queued();
    let rec = evs.iter().find(|e| e.h.as_str() == "outcome" && e.e.as_str() == "recovered").expect("a recovered outcome");
    let crate::telemetry::event::Extras::Fields(f) = &rec.extras else { panic!("fields") };
    assert_eq!(f.get_num("lat_s"), Some(6 * 60), "six minutes after the reminder");
    assert_eq!(st.today(&env(&h, n)).recovered, 1);
}

#[test]
fn a_flag_that_clears_on_its_own_with_progress_is_a_false_positive() {
    let (h, n, p) = hung_home("fp");
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(agent(&st, "s1").flags.contains_key("hung"));
    append(
        &p,
        &[
            tool(n + 30_000, "m2", 5, "u1", "Edit", json!({"file_path": "/w/new.rs"})),
            result(n + 31_000, "u1", "ok", false),
            asst(n + 32_000, "m3", 5, 5, json!([{"type": "text", "text": "done"}]), Some("end_turn")),
        ],
    );
    ticks(&h, &mut st, &[n + MIN]);
    assert!(agent(&st, "s1").flags.is_empty());
    let day = st.today(&env(&h, n));
    assert_eq!((day.false_positives, day.recovered), (1, 0));
    assert!(queue(&h, "s1").is_empty(), "it was never reminded");
}

#[test]
fn every_signal_and_series_sample_is_telemetry_and_the_report_totals_them() {
    let (h, n, _) = hung_home("tel");
    let mut st = State::default();
    emit::take_queued();
    ticks(&h, &mut st, &[n, n + MIN]);
    let evs = emit::take_queued();
    assert!(evs.iter().any(|e| e.h.as_str() == "signal" && e.e.as_str() == "hung"));
    assert!(evs.iter().any(|e| e.h.as_str() == "series"));
    assert!(evs.iter().any(|e| e.h.as_str() == "reminder" && e.e.as_str() == "hung"));
    for e in &evs {
        let back = crate::telemetry::event::Event::from_json(&e.to_json()).expect("an agent event reads back under the schema");
        assert_eq!(&back, e);
    }
    let sec = crate::telemetry::report::agent_section(evs);
    assert_eq!(sec["signals"]["hung"], 1);
    assert_eq!(sec["reminders_sent"][chan("session")], 1);
}

// ---- the hook side, the state file, the status table --------------------------------------------------------

#[test]
fn the_hook_check_delivers_queued_reminders_once_and_the_tick_sees_the_delivery() {
    let (h, n, _) = hung_home("deliver");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let renv = RequestEnv::from_pairs([("HOME", h.to_str().unwrap())]);
    let payload = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1"});
    let first = crate::script::run_forced("agent-reminders", &payload, &Value::Null, "UserPromptSubmit", &renv).expect("a shipped script").expect("a verdict");
    match first {
        crate::checks::Verdict::Advisory(j) => {
            // the advisory is the hook's stdout line: a JSON object the dispatcher can combine with other hooks' answers, not plain text
            let v = crate::dispatch::combine::parse_object(&j).unwrap_or_else(|| panic!("an advisory is a JSON object: {j}"));
            let ctx = crate::dispatch::combine::context_of(&j).expect("the reminders ride in additionalContext");
            assert!(ctx.contains("no output"), "{ctx}");
            assert!(v.to_json().contains("\"hookEventName\":\"UserPromptSubmit\""), "{j}");
        }
        other => panic!("expected an advisory, got {other:?}"),
    }
    let second = crate::script::run_forced("agent-reminders", &payload, &Value::Null, "PostToolUse", &renv).expect("a shipped script").expect("a verdict");
    assert!(matches!(second, crate::checks::Verdict::Allow), "a delivered reminder is not repeated");
    let other = json!({"hook_event_name": "Stop", "session_id": "s1"});
    assert!(matches!(crate::script::run_forced("agent-reminders", &other, &Value::Null, "Stop", &renv).unwrap().unwrap(), crate::checks::Verdict::Allow));
    ticks(&h, &mut st, &[n + 2 * MIN]);
    assert_eq!(st.today(&env(&h, n)).delivered, 1);
    assert!(agent(&st, "s1").flags["hung"].delivered_at > 0);
}

/// T-1170: a nag about a child is dropped in the prompt that carries the child's completion notice; one about another child is delivered.
#[test]
fn t1170_a_nag_about_a_child_whose_completion_is_in_the_prompt_is_dropped() {
    let h = home("done-child");
    let e = env(&h, now0());
    for (id, agent) in [("1", "abc"), ("2", "def")] {
        let r = sinks::Reminder { id: id.into(), ts: e.now_ms, signal: "nudge".into(), agent: agent.into(), text: format!("{agent} looks unhealthy") };
        sinks::Sink::deliver(&sinks::SessionQueue, &e, "s1", &r).unwrap();
    }
    let renv = RequestEnv::from_pairs([("HOME", h.to_str().unwrap())]);
    let prompt = "<task-notification>\n<task-id>abc</task-id>\n<status>completed</status>\n<result>ok</result>\n</task-notification>";
    let payload = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "prompt": prompt});
    let ask = || crate::script::run_forced("agent-reminders", &payload, &Value::Null, "UserPromptSubmit", &renv).expect("a shipped script").expect("a verdict");
    let first = ask();
    let second = ask();
    crate::discard::harmless(std::fs::remove_dir_all(&h)); // keep: cleanup
    let crate::checks::Verdict::Advisory(j) = first else { panic!("the other child's nag is delivered") };
    assert!(j.contains("def looks unhealthy") && !j.contains("abc looks unhealthy"), "{j}");
    assert!(matches!(second, crate::checks::Verdict::Allow), "the dropped nag does not come back");
}

#[test]
fn state_round_trips_and_a_damaged_file_is_discarded() {
    let h = home("state");
    let n = now0();
    write(&sess(&h, "s1"), &[prompt(n - MIN, "/w"), tool(n - 30_000, "m1", 9, "u1", "Edit", json!({"file_path": "/w/a.rs"}))]);
    let e = env(&h, n);
    let mut st = State::default();
    tick(&e, &mut st);
    save_state(&e, &st);
    let back = load_state(&e);
    assert_eq!(back.agents["s1"].tin, 9);
    assert_eq!(back.agents["s1"].offset, st.agents["s1"].offset);
    std::fs::write(e.dir().join(pth("state")), "{not json").unwrap();
    assert!(load_state(&e).agents.is_empty());
}

#[test]
fn the_status_table_lists_every_agent_with_tokens_progress_and_flags() {
    let (h, n, _) = hung_home("status");
    write(&sess(&h, "s2"), &[prompt(n - MIN, "/w"), asst(n - 30_000, "x1", 11, 22, json!([{"type": "text", "text": "ok"}]), Some("end_turn"))]);
    let mut st = State::default();
    let mut e = env(&h, n);
    e.act = false;
    let l = tick(&e, &mut st);
    let doc = status::document(&e, &st, &l);
    assert_eq!(doc["agents"].as_array().unwrap().len(), 2);
    assert_eq!(doc["agents"][0]["agent"], "s1", "flagged agents first");
    assert_eq!(doc["agents"][0]["flags"][0]["signal"], "hung");
    let text = status::render(&doc);
    for col in defaults::raw("agent_tracker.fmt").get("columns").unwrap().strings() {
        assert!(text.contains(col), "{col} in\n{text}");
    }
    assert!(text.contains("s2") && text.contains("hung"), "{text}");
    assert!(!h.join(".anti-hall/agent-tracker/reminders").exists(), "a status read queues nothing");
    assert!(emit::take_queued().is_empty(), "a status read records nothing");
}

#[test]
fn the_tracker_never_acts_on_an_agent_it_only_flags() {
    let (h, n, p) = hung_home("noact");
    let before = std::fs::read(&p).unwrap();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 40 * MIN]);
    assert_eq!(std::fs::read(&p).unwrap(), before, "a transcript is only ever read");
}

// ---- polling is not a loop; the Claude Code CLI as a source ---------------------------------------------------

#[test]
fn the_same_poll_every_few_minutes_is_not_a_loop() {
    let h = home("poll");
    let n = now0();
    let mut l = vec![prompt(n - 60 * MIN, "/w")];
    for i in 0..7u64 {
        l.push(tool(n - (30 - i * 5) * MIN, &format!("m{i}"), 5, &format!("u{i}"), "Bash", json!({"command": "sleep 298; echo t"})));
        l.push(result(n - (30 - i * 5) * MIN + 1000, &format!("u{i}"), "t", false));
    }
    write(&sess(&h, "s1"), &l);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(!agent(&st, "s1").flags.contains_key("looping"), "seven polls five minutes apart are not a tight loop");
}

fn fake_claude(h: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = h.join("fake-claude");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[test]
fn the_cli_listing_settles_busy_waiting_and_gone_and_a_broken_cli_falls_back_to_the_transcripts() {
    let h = home("cli");
    let n = now0();
    for id in ["s1", "s2"] {
        write(&sess(&h, id), &[prompt(n - 60 * MIN, "/w"), asst(n - 50 * MIN, "m1", 5, 5, json!([{"type": "text", "text": "x"}]), None)]);
    }
    let var = defaults::env_name("claude_bin");
    let good = fake_claude(
        &h,
        "case \"$1\" in --version) echo '2.1.295 (Claude Code)';; agents) echo x >> \"$0.count\"; echo '[{\"sessionId\":\"s1\",\"kind\":\"interactive\",\"status\":\"waiting\"}]';; esac",
    );
    let listings = || std::fs::read_to_string(format!("{}.count", good.display())).map_or(0, |t| t.lines().count());
    // SAFETY: only this test sets the variable; the other tests run with the CLI source off and never read it.
    unsafe { std::env::set_var(var, &good) };
    let mut e = env(&h, n);
    e.use_cli = true;
    let mut st = State::default();
    let l = tick(&e, &mut st);
    assert!(l.cli_used && st.cli_ok == Some(true) && st.cli_version == "2.1.295");
    assert!(agent(&st, "s1").flags.is_empty(), "the host says s1 waits for input: silent is not hung");
    assert_eq!(state::of(agent(&st, "s1")), state_name("waiting"));
    assert!(agent(&st, "s2").gone && agent(&st, "s2").flags.is_empty(), "a session the host no longer lists has no process");
    // between listings the host's answer is kept, not asked for again at every tick (one heavy process a minute otherwise)
    let base = listings(); // the first tick asks twice: once to probe the capability, once to list
    let ttl = lim("cli_list_ttl_ms");
    let mut e2 = env(&h, n + ttl / 5);
    e2.use_cli = true;
    let l = tick(&e2, &mut st);
    assert_eq!(listings(), base, "inside the listing ttl the CLI is not asked");
    assert!(l.cli_used, "the kept listing still counts as used");
    assert!(agent(&st, "s2").gone && agent(&st, "s1").host == "waiting", "gone and the host state are kept, not cleared");
    let mut e3 = env(&h, n + ttl + 1);
    e3.use_cli = true;
    tick(&e3, &mut st);
    assert_eq!(listings(), base + 1, "past the ttl it is asked again");
    write(&sess(&h, "s3"), &[prompt(n + ttl, "/w"), asst(n + ttl, "m3", 5, 5, json!([{"type": "text", "text": "x"}]), None)]);
    let mut e4 = env(&h, n + ttl + 2);
    e4.use_cli = true;
    tick(&e4, &mut st);
    assert_eq!(listings(), base + 2, "a session the last listing did not cover is listed at once");
    let bad = fake_claude(&h, "exit 1");
    // SAFETY: as above; this test is the only one that touches the variable.
    unsafe { std::env::set_var(var, &bad) };
    let mut st2 = State::default();
    let l2 = tick(&e, &mut st2);
    assert!(!l2.cli_used && st2.cli_ok == Some(false));
    assert!(agent(&st2, "s1").flags.contains_key("hung"), "without the CLI the transcript decides");
    // SAFETY: as above.
    unsafe { std::env::remove_var(var) };
}

#[test]
fn a_state_file_written_before_the_listing_cache_still_loads() {
    // the seeded old shape: a state of the previous version has neither cli_listed nor cli_seen
    let mut v = serde_json::to_value(State::default()).unwrap();
    let o = v.as_object_mut().unwrap();
    assert!(o.remove("cli_listed").is_some() && o.remove("cli_seen").is_some());
    let st: State = serde_json::from_value(v).unwrap();
    assert_eq!((st.cli_listed, st.cli_seen.len()), (0, 0), "defaults: the first tick lists");
}

// ---- the wake channel (#256) --------------------------------------------------------------------------------

fn wake_rows(h: &Path, key: &str) -> Vec<Value> {
    let p = h.join(".anti-hall/agent-tracker/wake").join(format!("{key}.ndjson"));
    std::fs::read_to_string(p).map(|t| t.lines().map(|l| serde_json::from_str(l).unwrap()).collect()).unwrap_or_default()
}

/// A coordinating main session and one subagent that finished its turn `idle_min` minutes ago with a task still open.
fn idle_subagent(h: &Path, n: u64, idle_min: u64) {
    register(h, std::process::id(), "parent", "idle", n);
    write(&sess(h, "parent"), &[prompt(n - 90 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    let todo = json!({"todos": [{"content": "Port the gauge", "status": "in_progress", "activeForm": "Porting the gauge"}]});
    write(
        &h.join(".claude/projects/p/parent/subagents/agent-w1.jsonl"),
        &[
            prompt(n - 80 * MIN, "/w"),
            tool(n - 70 * MIN, "s1", 5, "t1", "TodoWrite", todo),
            result(n - 70 * MIN + 1000, "t1", "ok", false),
            asst(n - idle_min * MIN, "s2", 5, 5, json!([{"type": "text", "text": "done for now"}]), Some("end_turn")),
        ],
    );
    std::fs::write(h.join(".claude/projects/p/parent/subagents/agent-w1.meta.json"), r#"{"description":"gauge worker"}"#).unwrap();
}

#[test]
fn every_route_names_a_configured_target() {
    let routes = defaults::raw("agent_tracker.routes");
    let targets = defaults::raw("agent_tracker.targets");
    for sig in defaults_signals() {
        let names = routes.get(sig).map(V::strings).unwrap_or_default();
        assert!(!names.is_empty() || sig == "never", "signal {sig} has a route");
        for r in names {
            assert!(targets.get(r).is_some(), "route {r} of {sig} is a row of agent_tracker.targets");
        }
    }
}

#[test]
fn an_agent_idle_with_an_open_task_wakes_its_coordinator_once() {
    let h = home("idle-open");
    let n = now0();
    idle_subagent(&h, n, 30);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "w1");
    assert!(a.open && a.flags.contains_key("idle_open_task"), "open={} flags={:?}", a.open, a.flags.keys().collect::<Vec<_>>());
    let wake = wake_rows(&h, "parent");
    assert_eq!(wake.len(), 1, "{wake:?}");
    let text = wake[0]["text"].as_str().unwrap();
    assert!(text.contains("gauge worker") && text.contains("Porting the gauge") && text.contains("idle for"), "{text}");
    assert_eq!(queue(&h, "parent").iter().filter(|r| r["signal"] == "idle_open_task").count(), 1, "the queue carries it too");
    // an unchanged state repeats nothing, however long it lasts
    ticks(&h, &mut st, &[n + 2 * MIN, n + 3 * MIN, n + 90 * MIN, n + 91 * MIN]);
    assert_eq!(wake_rows(&h, "parent").len(), 1, "no repeat for an unchanged state");
}

#[test]
fn an_agent_idle_for_less_than_the_window_or_with_no_open_task_wakes_nobody() {
    let h = home("idle-short");
    let n = now0();
    idle_subagent(&h, n, 3);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(wake_rows(&h, "parent").is_empty(), "idle for 3 minutes is inside idle_open_ms");
    let h2 = home("idle-closed");
    idle_subagent(&h2, n, 30);
    let done = json!({"todos": [{"content": "Port the gauge", "status": "completed", "activeForm": "Porting the gauge"}]});
    append(
        &h2.join(".claude/projects/p/parent/subagents/agent-w1.jsonl"),
        &[
            tool(n - 29 * MIN, "s3", 5, "t2", "TodoWrite", done),
            result(n - 29 * MIN + 1000, "t2", "ok", false),
            asst(n - 28 * MIN, "s4", 5, 5, json!([{"type": "text", "text": "all done"}]), Some("end_turn")),
        ],
    );
    let mut st = State::default();
    ticks(&h2, &mut st, &[n, n + MIN]);
    assert!(!agent(&st, "w1").open);
    assert!(wake_rows(&h2, "parent").is_empty(), "a finished task list is not open work");
}

fn user_text(ts: u64, body: &str) -> String {
    json!({"type": "user", "timestamp": iso(ts), "message": {"role": "user", "content": body}}).to_string()
}

#[test]
fn a_watched_background_process_that_ends_wakes_the_session_once() {
    let h = home("watched");
    let n = now0();
    let bg = json!({"command": "cargo test", "run_in_background": true});
    write(
        &sess(&h, "s1"),
        &[
            prompt(n - 30 * MIN, "/w"),
            tool(n - 20 * MIN, "m1", 5, "u1", "Bash", bg),
            result(n - 20 * MIN + 1000, "u1", "Command running in background with ID: bq1. Output is being written to: /tmp/x", false),
            asst(n - 19 * MIN, "m2", 5, 5, json!([{"type": "text", "text": "waiting for the run"}]), Some("end_turn")),
            user_text(n - 5 * MIN, "<task-notification>\n<task-id>bq1</task-id>\n<status>completed</status>\n</task-notification>"),
            asst(n - 4 * MIN, "m3", 5, 5, json!([{"type": "text", "text": "idle again"}]), Some("end_turn")),
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let wake = wake_rows(&h, "s1");
    assert_eq!(wake.len(), 1, "{wake:?}");
    assert!(wake[0]["text"].as_str().unwrap().contains("bq1"), "{wake:?}");
    ticks(&h, &mut st, &[n + 2 * MIN, n + 3 * MIN, n + 4 * MIN]);
    assert_eq!(wake_rows(&h, "s1").len(), 1, "no repeat for an unchanged state");
}

#[test]
fn a_notice_for_a_task_the_agent_did_not_start_is_not_a_watched_exit() {
    let h = home("watched-other");
    let n = now0();
    write(
        &sess(&h, "s1"),
        &[prompt(n - 30 * MIN, "/w"), user_text(n - 5 * MIN, "<task-notification>\n<task-id>zz9</task-id>\n<status>completed</status>\n</task-notification>")],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(wake_rows(&h, "s1").is_empty());
}

/// A main session with a running subagent and nothing to wake it is told so; a live wake-watch stamp is a wake path.
#[test]
fn a_main_session_with_running_agents_and_no_wake_path_is_told_and_a_live_watcher_silences_it() {
    let run = |tag: &str, armed: bool| {
        let h = home(tag);
        let n = now0();
        register(&h, std::process::id(), "m1", "busy", n);
        write(&sess(&h, "m1"), &[prompt(n - 30 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "working"}]), None)]);
        write(
            &h.join(".claude/projects/p/m1/subagents/agent-r1.jsonl"),
            &[prompt(n - 20 * MIN, "/w"), asst(n - MIN, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), None)],
        );
        if armed {
            std::fs::create_dir_all(h.join(".anti-hall/agent-tracker/wake")).unwrap();
            let stamp = h.join(".anti-hall/agent-tracker/wake/m1.armed");
            std::fs::write(&stamp, "{}").unwrap();
            // The last tick is exactly stale_lock_ms after n. Linux's coarse filesystem clock can stamp
            // a new file before n, so pin the fixture to the simulated clock instead of wall-clock mtime.
            std::fs::File::options().write(true).open(&stamp).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(n)).unwrap();
        }
        let mut st = State::default();
        ticks_unarmed(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
        (agent(&st, "m1").flags.contains_key("monitor_unarmed"), queue(&h, "m1"))
    };
    let (flagged, q) = run("unarmed-main", false);
    assert!(flagged);
    let line = q.iter().find(|r| r["signal"] == "monitor_unarmed").expect("the reminder is queued")["text"].as_str().unwrap().to_string();
    assert!(!line.contains('\n') && line.len() < 320, "one short line: {line}");
    assert!(!run("armed-main", true).0, "a live wake-watch is a wake path");
}

/// Waits until the wake watcher has read its starting offset and stamped itself armed (the stamp is written after the offset is read). A fixed
/// sleep here raced a slow thread start: rows appended before the offset was read are, by design, not replayed.
fn wait_armed(e: &Env, session: &str) {
    for _ in 0..500 {
        if sinks::wake_armed(e, session) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_wake_watch_prints_each_row_once_and_marks_the_session_armed() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    let h = home("pump");
    let n = now0();
    let e = env(&h, n);
    let (seen, stop) = (Arc::new(Mutex::new(Vec::<String>::new())), Arc::new(AtomicBool::new(false)));
    let t = {
        let (seen, stop, e2) = (Arc::clone(&seen), Arc::clone(&stop), env(&h, n));
        std::thread::spawn(move || {
            wake::pump(&e2, "parent", std::time::Duration::from_millis(20), &mut |l| seen.lock().unwrap().push(l.to_string()), &|| stop.load(Ordering::Relaxed))
        })
    };
    let wait = |want: usize| {
        for _ in 0..200 {
            if seen.lock().unwrap().len() >= want {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    wait_armed(&e, "parent");
    assert!(sinks::wake_armed(&e, "parent"), "the stamp says the session can be woken");
    idle_subagent(&h, n, 30);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    wait(1);
    ticks(&h, &mut st, &[n + 2 * MIN, n + 3 * MIN]);
    std::thread::sleep(std::time::Duration::from_millis(200));
    stop.store(true, Ordering::Relaxed);
    t.join().unwrap();
    let lines = seen.lock().unwrap().clone();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("[agent-wake] ") && lines[0].contains("gauge worker"), "{lines:?}");
    assert!(!sinks::wake_armed(&e, "parent"), "a stopped watcher removes its stamp");
}

// ---- every kind of agent (process liveness, teammates, Codex, the tree) -----------------------------------

/// A registry file of the host: one live (or dead) session process.
fn register(h: &Path, pid: u32, sid: &str, status: &str, started: u64) {
    register_in(h, pid, sid, status, started, "/w");
}

fn register_in(h: &Path, pid: u32, sid: &str, status: &str, started: u64, cwd: &str) {
    let dir = h.join(".claude/sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let rec = json!({"pid": pid, "sessionId": sid, "cwd": cwd, "startedAt": started, "kind": "interactive", "status": status});
    std::fs::write(dir.join(format!("{pid}.json")), rec.to_string()).unwrap();
}

/// Make a file look last written `ago_ms` ago.
fn age_file(p: &Path, ago_ms: u64) {
    let t = std::time::SystemTime::now() - std::time::Duration::from_millis(ago_ms);
    std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
}

fn dead_pid() -> u32 {
    let mut c = std::process::Command::new("true").spawn().unwrap();
    let pid = c.id();
    c.wait().unwrap();
    pid
}

#[test]
fn a_live_process_is_running_or_waiting_whatever_its_transcript_says_and_a_dead_one_is_done() {
    let h = home("liveproc");
    let n = now0();
    let quiet = |id: &str| {
        let p = sess(&h, id);
        write(&p, &[prompt(n - 9 * 3_600_000, "/w"), asst(n - 8 * 3_600_000, "m1", 5, 5, json!([{"type": "text", "text": "done"}]), Some("end_turn"))]);
        age_file(&p, 8 * 3_600_000); // older than limits.active_window_ms: only the process keeps it in view
    };
    quiet("busy1");
    quiet("idle1");
    write(&sess(&h, "dead1"), &[prompt(n - 5 * MIN, "/w"), asst(n - 4 * MIN, "m2", 5, 5, json!([{"type": "text", "text": "x"}]), None)]);
    let me = std::process::id();
    register(&h, me, "busy1", "busy", n);
    register(&h, dead_pid(), "dead1", "busy", n);
    // a second live process (this test's parent shell is not guaranteed, so reuse our own pid under another session id)
    let dir = h.join(".claude/sessions");
    std::fs::write(dir.join("other.json"), json!({"pid": me, "sessionId": "idle1", "cwd": "/w", "startedAt": n, "status": "idle"}).to_string()).unwrap();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let (b, i, d) = (agent(&st, "busy1"), agent(&st, "idle1"), agent(&st, "dead1"));
    assert_eq!((b.kind.as_str(), state::of(b), b.pid), ("main", "waiting", me), "a busy shell does not reopen a completed assistant turn");
    assert_eq!((state::of(i), i.pid), ("waiting", me), "an idle process waits");
    assert_eq!(state::of(d), "dead", "a gone process with a missing cwd is dead, even with an unfinished turn");
}

fn teammate(h: &Path, n: u64) {
    idle_subagent(h, n, 20);
    std::fs::write(
        h.join(".claude/projects/p/parent/subagents/agent-w1.meta.json"),
        r#"{"agentType":"gauge","description":"gauge worker","name":"gauger","taskKind":"in_process_teammate","teamName":"team-7"}"#,
    )
    .unwrap();
}

#[test]
fn an_in_process_teammate_is_its_own_kind_with_its_parent_and_team() {
    let h = home("mate");
    let n = now0();
    teammate(&h, n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "w1");
    assert_eq!((a.kind.as_str(), a.parent.as_str(), a.name.as_str(), a.team.as_str()), ("teammate", "parent", "gauger", "team-7"));
    // the tree: the parent lists it and is a primary; the teammate shows its parent, project and transcript
    let doc = status::document(&env(&h, n + MIN), &st, &sources::Listing::default());
    let row = |id: &str| doc["agents"].as_array().unwrap().iter().find(|r| r["agent"] == id).unwrap().clone();
    assert_eq!((row("parent")["role"].as_str(), row("parent")["children"][0].as_str()), (Some("primary"), Some("w1")));
    let r = row("w1");
    assert_eq!((r["parent"].as_str(), r["project"].as_str(), r["team"].as_str()), (Some("parent"), Some("/w"), Some("team-7")));
    assert!(r["transcript"].as_str().unwrap().ends_with("agent-w1.jsonl"));
}

#[test]
fn an_idle_teammate_with_an_open_task_wakes_its_parent_not_itself() {
    let h = home("mate-wake");
    let n = now0();
    teammate(&h, n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(agent(&st, "w1").flags.contains_key("idle_open_task"));
    let wake = wake_rows(&h, "parent");
    assert_eq!(wake.len(), 1, "{wake:?}");
    assert!(wake[0]["text"].as_str().unwrap().contains("gauger"), "{wake:?}");
    assert!(wake_rows(&h, "w1").is_empty(), "the teammate's own feed is not the target");
}

#[test]
fn a_solo_session_outside_devswarm_is_main_running_and_solo() {
    let h = home("solo");
    let n = now0();
    write(&sess(&h, "solo1"), &[prompt(n - 5 * MIN, "/proj"), asst(n - 4 * MIN, "m1", 5, 5, json!([{"type": "text", "text": "ok"}]), Some("end_turn"))]);
    register(&h, std::process::id(), "solo1", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "solo1");
    assert_eq!((a.kind.as_str(), state::of(a)), ("main", "waiting"));
    let doc = status::document(&env(&h, n + MIN), &st, &sources::Listing::default());
    let r = &doc["agents"][0];
    assert_eq!((r["role"].as_str(), r["project"].as_str(), r["pid"].as_u64()), (Some("solo"), Some("/proj"), Some(std::process::id() as u64)));
}

#[test]
fn a_codex_rollout_is_a_codex_agent_running_while_it_is_written() {
    let h = home("codex");
    let n = now0();
    let day = h.join(".codex/sessions/2026/10/22");
    std::fs::create_dir_all(&day).unwrap();
    let rollout = |stamp: &str, id: &str| {
        let p = day.join(format!("rollout-{stamp}-{id}.jsonl"));
        let meta = json!({"type": "session_meta", "payload": {"id": id, "cwd": "/cx"}}).to_string();
        write(&p, &[meta, json!({"type": "response_item", "payload": {}}).to_string()]);
        p
    };
    rollout("2026-10-22T05-21-20", "01a16132-aaaa");
    let old = rollout("2026-10-22T01-00-00", "01a16132-bbbb");
    age_file(&old, 30 * MIN);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let (live, quiet) = (agent(&st, "01a16132-aaaa"), agent(&st, "01a16132-bbbb"));
    assert_eq!((live.kind.as_str(), state::of(live), live.cwd.as_str(), live.source.as_str()), ("codex", "running", "/cx", "codex"));
    assert_eq!((quiet.kind.as_str(), state::of(quiet)), ("codex", "waiting"));
}

#[test]
fn headless_one_shot_runs_are_not_agents_and_are_not_counted() {
    let h = home("headless");
    let n = now0();
    let line = |ts: u64| {
        json!({"type": "user", "timestamp": iso(ts), "cwd": "/w", "entrypoint": "sdk-cli", "message": {"role": "user", "content": "judge"}}).to_string()
    };
    write(
        &sess(&h, "judge1"),
        &[
            json!({"type": "queue-operation", "timestamp": iso(n)}).to_string(),
            line(n - MIN),
            asst(n - MIN, "j1", 5, 5, json!([{"type": "text", "text": "{}"}]), Some("end_turn")),
        ],
    );
    write(&h.join(".claude/projects/-x-double-shot-latte/judge2.jsonl"), &[prompt(n - MIN, "/w")]);
    write(&sess(&h, "real1"), &[prompt(n - MIN, "/w"), asst(n - MIN, "m1", 5, 5, json!([{"type": "text", "text": "ok"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert_eq!(st.agents.keys().collect::<Vec<_>>(), vec!["real1"], "only the interactive session is an agent");
    let doc = status::document(&env(&h, n + MIN), &st, &sources::Listing::default());
    assert_eq!((doc["summary"]["headless_skipped"].as_u64(), doc["agents"].as_array().unwrap().len()), (Some(2), 1));
}

#[test]
fn the_list_is_live_agents_plus_a_short_recently_finished_window_and_the_summary_counts_live_ones() {
    let h = home("window");
    let n = now0();
    write(
        &sess(&h, "parent"),
        &[prompt(n - 3 * 3_600_000, "/w"), asst(n - 2 * 3_600_000, "p1", 5, 5, json!([{"type": "text", "text": "x"}]), Some("end_turn"))],
    );
    register(&h, std::process::id(), "parent", "busy", n);
    let dir = h.join(".claude/projects/p/parent/subagents");
    for (id, ago) in [("old", 2 * 3_600_000), ("fresh", 5 * MIN)] {
        write(
            &dir.join(format!("agent-{id}.jsonl")),
            &[prompt(n - ago - MIN, "/w"), asst(n - ago, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), Some("end_turn"))],
        );
        std::fs::write(dir.join(format!("agent-{id}.meta.json")), r#"{"finished":true}"#).unwrap();
    }
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let doc = status::document(&env(&h, n + MIN), &st, &sources::Listing::default());
    let ids: Vec<&str> = doc["agents"].as_array().unwrap().iter().map(|r| r["agent"].as_str().unwrap()).collect();
    assert!(ids.contains(&"parent") && ids.contains(&"fresh") && !ids.contains(&"old"), "{ids:?}");
    let s = &doc["summary"];
    assert_eq!((s["sessions_live"].as_u64(), s["subagents_live"].as_u64(), s["done_hidden"].as_u64()), (Some(1), Some(0), Some(1)), "{s}");
}

#[test]
fn the_wake_watch_finds_its_session_from_the_process_tree_when_no_variable_is_set() {
    let h = home("wake-tree");
    let n = now0();
    assert_eq!(wake::session_from_tree(&env(&h, n), std::process::id()), None, "no registry, no session");
    // the registered process is this one: a watcher started under it (here: itself) resolves the session
    register(&h, std::process::id(), "sess-tree", "busy", n);
    assert_eq!(wake::session_from_tree(&env(&h, n), std::process::id()).as_deref(), Some("sess-tree"));
    // a registered ancestor is found by walking up
    let parent = crate::procid::parent(std::process::id()).unwrap();
    std::fs::remove_dir_all(h.join(".claude/sessions")).unwrap();
    register(&h, parent, "sess-up", "busy", n);
    assert_eq!(wake::session_from_tree(&env(&h, n), std::process::id()).as_deref(), Some("sess-up"));
}

#[test]
fn a_primary_is_not_told_to_arm_the_devswarm_watcher_it_declines_while_idle() {
    let h = home("primary-ws");
    let n = now0();
    devswarm(&h, n, None);
    let checkout = h.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&checkout).status().unwrap().success());
    std::fs::rename(h.join(".anti-hall/devswarm/workspaces/ws1.json"), h.join(".anti-hall/devswarm/workspaces/primary-1.json")).unwrap();
    std::fs::write(h.join(".anti-hall/devswarm/workspaces/primary-1.json"), json!({"id":"primary-1","sessionId":"sessW","worktreePath":checkout}).to_string())
        .unwrap();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessW");
    assert!(a.ws.as_ref().is_some_and(|w| w.armed == Some(true)), "an idle Primary is covered by the watcher idle-skip decision");
    assert!(outbox(&h).is_empty() && queue(&h, "sessW").iter().all(|r| !r["text"].as_str().unwrap().contains("wake-watch --auto")), "nobody is told to arm it");
}

/// #614: the re-arm line must be judged by the very predicate `wake-watch --auto` arms by (`resolve_identity`). A Primary session
/// whose recorded directory is a subdirectory of its checkout is a Primary to the watcher (it declines on idle-skip), so the nag may
/// not ask for the arming the watcher refuses.
#[test]
fn a_primary_the_watcher_declines_is_not_nagged_whatever_directory_form_it_is_recorded_under() {
    let h = home("primary-ws-subdir");
    let n = now0();
    devswarm(&h, n, None);
    let checkout = h.join("checkout");
    std::fs::create_dir_all(checkout.join("sub")).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&checkout).status().unwrap().success());
    let sub = checkout.join("sub");
    let pid = crate::meshw::ident::primary_workspace_id(checkout.to_str().unwrap()).unwrap();
    std::fs::remove_file(h.join(".anti-hall/devswarm/workspaces/ws1.json")).unwrap();
    std::fs::write(h.join(format!(".anti-hall/devswarm/workspaces/{pid}.json")), json!({"id": pid, "sessionId": "sessW", "worktreePath": sub}).to_string())
        .unwrap();
    // the premise: the watcher itself reads this session as a Primary with no live child, and declines
    let e = env(&h, n);
    let proc = crate::wakew::who::Proc {
        home: h.clone(),
        cwd: sub.to_string_lossy().into_owned(),
        env: e.settings.env.clone(),
        st: e.settings.clone(),
        root: String::new(),
    };
    assert!(crate::wakew::who::resolve_identity(&proc).unwrap().unwrap().primary);
    assert!(matches!(crate::wakew::arch::idle_skip(&proc), Ok(crate::wakew::arch::IdleSkip::Applies)));
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessW");
    assert!(a.ws.as_ref().is_some_and(|w| w.armed == Some(true)), "the nag and the watcher decide alike: {:?}", a.ws);
    assert!(!a.flags.contains_key("monitor_unarmed") && queue(&h, "sessW").iter().all(|r| r["signal"] != "monitor_unarmed"), "{:?}", queue(&h, "sessW"));
}

// ---- teammates the host no longer lists (#15) -----------------------------------------------------------------

/// The host's team roster (`<home>/.claude/teams/<team>/config.json`): the lead plus the members that are still alive.
fn roster(h: &Path, team: &str, members: &[&str]) {
    let m: Vec<Value> = std::iter::once("team-lead").chain(members.iter().copied()).map(|n| json!({"name": n, "agentId": format!("{n}@{team}")})).collect();
    let p = h.join(".claude/teams").join(team).join("config.json");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, json!({"name": team, "members": m}).to_string()).unwrap();
}

/// A teammate transcript `agent-<id>` of session `parent` with its meta file; `lines` is its transcript.
fn mate(h: &Path, id: &str, name: &str, team: &str, lines: &[String]) {
    let dir = h.join(".claude/projects/p/parent/subagents");
    write(&dir.join(format!("agent-{id}.jsonl")), lines);
    let meta = json!({"agentType": name, "name": name, "taskKind": "in_process_teammate", "teamName": team});
    std::fs::write(dir.join(format!("agent-{id}.meta.json")), meta.to_string()).unwrap();
}

/// The shapes of the real session (2026-10-22): the lead spawned the teammates ~45 min ago, stopped some by name with `TaskStop`
/// (answered with the task's own id), and kept working; its transcript then grew far past the scan window (`agent_scan.tail_bytes`),
/// so neither the spawn nor the stop is in the window any more. Stopped teammates write no closing line.
#[test]
fn a_stopped_teammate_stays_done_after_the_stop_left_the_scan_window() {
    let h = home("rosterstop");
    let n = now0();
    let spawn = |ts: u64, tuid: &str, name: &str, aid: &str| {
        json!({"type": "user", "timestamp": iso(ts), "toolUseResult": {"status": "teammate_spawned", "name": name, "agent_id": aid},
               "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tuid, "content": "Spawned successfully."}]}})
        .to_string()
    };
    let mut parent = vec![prompt(n - 80 * MIN, "/w")];
    for (i, (name, aid)) in [("gone", "agone-1"), ("quiet", "aquiet-2")].iter().enumerate() {
        parent.push(tool(n - 70 * MIN + i as u64, "p0", 5, &format!("toolu_a{i}"), "Agent", json!({"name": name})));
        parent.push(spawn(n - 70 * MIN + 1000 + i as u64, &format!("toolu_a{i}"), name, aid));
    }
    parent.push(tool(n - 50 * MIN, "p3", 5, "toolu_s1", "TaskStop", json!({"task_id": "gone"})));
    parent.push(result(n - 50 * MIN + 1000, "toolu_s1", "{\"message\":\"Successfully stopped task: tdrz6qcoo (x)\",\"task_id\":\"tdrz6qcoo\"}", false));
    // the lead goes on for several MiB: the stop is now far outside the window of the default scan
    let filler = "x".repeat(1000);
    for i in 0..3500u64 {
        parent.push(json!({"type": "system", "timestamp": iso(n - 49 * MIN + i), "content": filler}).to_string());
    }
    write(&sess(&h, "parent"), &parent);
    let silent = |tail: Option<&str>| vec![prompt(n - 70 * MIN, "/w"), asst(n - 46 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "working"}]), tail)];
    mate(&h, "agone-1", "gone", "team-r", &silent(None));
    mate(&h, "aquiet-2", "quiet", "team-r", &silent(None));
    // an idle teammate that is alive and mid-task, and a subagent that finished its turn
    mate(&h, "aidle-3", "idle", "team-r", &silent(Some("end_turn")));
    roster(&h, "team-r", &["quiet", "idle"]);
    write(
        &h.join(".claude/projects/p/parent/subagents/agent-sub9.jsonl"),
        &[prompt(n - 70 * MIN, "/w"), asst(n - 46 * MIN, "s9", 5, 5, json!([{"type": "text", "text": "done"}]), Some("end_turn"))],
    );
    // A child doing work has a live launching session.
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 5 * MIN]);
    assert_eq!(signals::state_of(agent(&st, "agone-1")), "done", "stopped by name, no longer on the roster");
    assert!(!agent(&st, "agone-1").flags.contains_key("hung"), "a stopped teammate is never reported hung");
    assert_eq!(signals::state_of(agent(&st, "aquiet-2")), "running", "alive on the roster, silent: still running");
    assert!(agent(&st, "aquiet-2").flags.contains_key("hung"), "an alive teammate that is truly silent still alerts");
    assert!(!agent(&st, "aidle-3").finished, "an idle teammate on the roster is not finished");
    assert_eq!(signals::state_of(agent(&st, "sub9")), "done", "a subagent that ended its turn");
}

/// The real answer to a `TaskStop` of an in-process teammate (session 44895798, 2026-10-22): the host's own task id plus the task's
/// description, nothing that names the agent. The teammate is still on the roster at that moment, so only the answer ends it.
#[test]
fn a_taskstop_answer_names_the_teammate_by_its_launch_description() {
    let h = home("stopanswer");
    let n = now0();
    let cwd = h.to_string_lossy().to_string(); // a missing working directory reads as dead
    let launch = |ts: u64, tuid: &str, name: &str, desc: &str| {
        asst(ts, &format!("m{tuid}"), 5, 5, json!([{"type": "tool_use", "id": tuid, "name": "Agent", "input": {"name": name, "description": desc}}]), None)
    };
    let stop_answer = |ts: u64, tuid: &str, desc: &str| {
        json!({"type": "user", "timestamp": iso(ts),
               "toolUseResult": {"message": "Successfully stopped task", "task_id": "tzzz", "task_type": "in_process_teammate", "command": desc},
               "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tuid, "content": "ok"}]}})
        .to_string()
    };
    let parent = vec![
        prompt(n - 80 * MIN, &cwd),
        launch(n - 70 * MIN, "toolu_a0", "stopped", "Fix the stopped thing"),
        launch(n - 70 * MIN + 1, "toolu_a1", "kept", "Fix the kept thing"),
        tool(n - 50 * MIN, "p3", 5, "toolu_s1", "TaskStop", json!({"task_id": "tzzz"})),
        stop_answer(n - 50 * MIN + 1000, "toolu_s1", "Fix the stopped thing"),
    ];
    write(&sess(&h, "parent"), &parent);
    let silent = vec![prompt(n - 70 * MIN, &cwd), asst(n - 46 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "working"}]), None)];
    mate(&h, "astopped-1", "stopped", "team-r", &silent);
    mate(&h, "akept-2", "kept", "team-r", &[prompt(n - 70 * MIN, &cwd), asst(n - MIN, "s2", 5, 5, json!([{"type": "text", "text": "working"}]), None)]);
    // The host records the launch description in the teammate metadata used to match stop answers.
    for (id, name, desc) in [("astopped-1", "stopped", "Fix the stopped thing"), ("akept-2", "kept", "Fix the kept thing")] {
        let p = h.join(format!(".claude/projects/p/parent/subagents/agent-{id}.meta.json"));
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        v["description"] = json!(desc);
        assert_eq!(v["name"], name);
        std::fs::write(&p, v.to_string()).unwrap();
        age_file(&p, 70 * MIN);
    }
    roster(&h, "team-r", &["stopped", "kept"]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 5 * MIN]);
    assert_eq!(signals::state_of(agent(&st, "astopped-1")), "done", "the stop answer carries the launch description");
    {
        let k = agent(&st, "akept-2");
        assert_eq!(
            signals::state_of(k),
            "running",
            "a teammate no stop names stays running; cwd={:?} last={} now={} run={} fin={} pend={}",
            k.cwd,
            k.last_output_ms,
            n,
            k.running,
            k.finished,
            k.pending.len()
        );
    }
}

/// Prevention: every way the host says an agent has ended must end an agent whose own transcript still reads "running and silent".
/// A liveness source that is added later and ignores these fails here.
#[test]
fn every_end_signal_ends_a_silent_running_agent() {
    let n = now0();
    let silent = vec![prompt(n - 70 * MIN, "/w"), asst(n - 46 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "working"}]), None)];
    // (case, how the host records the end)
    for case in ["meta_finished", "off_roster", "stop_in_window", "rejoined_name", "not_rediscovered"] {
        let h = home(&format!("endsig-{case}"));
        write(&sess(&h, "parent"), &[prompt(n - 80 * MIN, "/w")]);
        let dir = h.join(".claude/projects/p/parent/subagents");
        write(&dir.join("agent-ax-1.jsonl"), &silent);
        let mut meta = json!({"agentType": "ax", "name": "ax", "taskKind": "in_process_teammate", "teamName": "team-e"});
        match case {
            "meta_finished" => {
                meta["finished"] = json!(true);
                roster(&h, "team-e", &["ax"]);
            }
            "off_roster" | "not_rediscovered" => roster(&h, "team-e", if case == "off_roster" { &[] } else { &["ax"] }),
            // the same name was spawned again later: the roster lists it, joined after this agent started
            "rejoined_name" => {
                roster(&h, "team-e", &["ax"]);
                let p = h.join(".claude/teams/team-e/config.json");
                let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
                v["members"][1]["joinedAt"] = json!(n + 60 * MIN);
                std::fs::write(&p, v.to_string()).unwrap();
                age_file(&p, 70 * MIN);
            }
            _ => {
                roster(&h, "team-e", &["ax"]);
                let p = sess(&h, "parent");
                append(&p, &[
                    json!({"type": "user", "timestamp": iso(n - 60 * MIN), "toolUseResult": {"status": "teammate_spawned", "name": "ax", "agent_id": "ax-1"},
                           "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_a", "content": "Spawned successfully."}]}}).to_string(),
                    tool(n - 50 * MIN, "p3", 5, "toolu_s", "TaskStop", json!({"task_id": "ax"})),
                    result(n - 50 * MIN + 1000, "toolu_s", "{\"message\":\"Successfully stopped task: t1 (x)\",\"task_id\":\"t1\"}", false),
                ]);
            }
        }
        std::fs::write(dir.join("agent-ax-1.meta.json"), meta.to_string()).unwrap();
        // A child doing work has a live launching session.
        register(&h, std::process::id(), "parent", "busy", n);
        let mut st = State::default();
        if case == "not_rediscovered" {
            // followed first, then left out of the tick (the cap) while the host drops it from the roster
            ticks(&h, &mut st, &[n]);
            assert_eq!(signals::state_of(agent(&st, "ax-1")), "running");
            roster(&h, "team-e", &[]);
            let moved = h.join("moved.jsonl");
            std::fs::rename(dir.join("agent-ax-1.jsonl"), moved).unwrap();
        }
        ticks(&h, &mut st, &[n, n + MIN, n + 5 * MIN]);
        assert_eq!(signals::state_of(agent(&st, "ax-1")), "done", "end signal {case} must end the agent");
    }
}

/// Measurement (b), issue #338 item 8: six completion wake rows arrive back to back. Lines the watcher prints for them: before (window 0,
/// the old behaviour) one each; after (`agents.wakeCoalesceSeconds`) ONE line that counts rows per agent. The tracker rows are the
/// engine's own; the host's task-notification messages are not printed by this process and are not touched.
fn wake_burst_lines(window_secs: &str) -> Vec<String> {
    use std::cell::{Cell, RefCell};
    use std::time::{Duration, Instant};
    let h = home(&format!("burst-{window_secs}"));
    let n = now0();
    let mut e = env(&h, n);
    e.settings.env.insert("ANTIHALL_AGENT_WAKE_COALESCE_SECONDS".into(), window_secs.into());
    let feed = sinks::WakeFeed::file(&e, "parent");
    let seen = RefCell::new(Vec::new());
    let supplied = Cell::new(false);
    let before_stop = Cell::new(0);
    let start = Instant::now();
    // The poll callback runs after the starting offset is read. Queue the entire burst there so even a descheduled
    // producer cannot split it across windows. Wait for a normal timed flush before asking the pump to stop.
    let stop = || {
        if !supplied.replace(true) {
            let rows =
                [("w1", "watched_exit"), ("w1", "idle_open_task"), ("w2", "watched_exit"), ("w2", "watched_exit"), ("w3", "no_work"), ("w1", "watched_exit")];
            for (i, (agent, signal)) in rows.into_iter().enumerate() {
                let row = json!({"id": format!("r{i}"), "ts": n, "signal": signal, "agent": agent, "text": format!("{agent} {signal}")});
                sinks::append(&feed, &row).unwrap();
            }
        }
        before_stop.set(seen.borrow().len());
        assert!(start.elapsed() < Duration::from_secs(10), "wake rows never flushed");
        before_stop.get() > 0
    };
    wake::pump(&e, "parent", Duration::from_millis(20), &mut |line| seen.borrow_mut().push(line.to_string()), &stop);
    let lines = seen.into_inner();
    assert_eq!(before_stop.get(), lines.len(), "nothing more is printed at stop once the window has passed");
    lines
}

#[test]
fn six_wake_rows_in_a_burst_print_six_lines_before_and_one_coalesced_line_after() {
    let before = wake_burst_lines("0");
    let after = wake_burst_lines("1");
    eprintln!("MEASURE b: before (window 0) {} lines: {before:?}", before.len());
    eprintln!("MEASURE b: after  (window 1s) {} line(s): {after:?}", after.len());
    assert_eq!(before.len(), 6, "{before:?}");
    assert_eq!(after.len(), 1, "{after:?}");
    assert!(after[0].starts_with("[agent-wake] 6 wake rows in "), "{after:?}");
    assert!(
        after[0].contains("w1 x3 (watched_exit, idle_open_task)") && after[0].contains("w2 x2 (watched_exit)") && after[0].contains("w3 x1 (no_work)"),
        "{after:?}"
    );
}

// ---- nudge loop: snoozes, delivery count (GH #333) --------------------------------------------------------------

/// A nudge-on environment (the shared `env()` turns the loop off); `extra` are settings overrides.
fn nudge_env(h: &Path, now: u64, extra: &[(&str, &str)]) -> Env {
    let mut e = env(h, now);
    e.settings.env.clear();
    // the runtime steps (GH #687) are off unless a test asks for them: the older nudge scenarios run past 45 minutes
    e.settings.env.insert("ANTIHALL_AGENT_NUDGE_RUNTIME".into(), "false".into());
    for (k, v) in extra {
        e.settings.env.insert((*k).into(), (*v).into());
    }
    e
}

/// Renew the parent's wake stamp as of the env's clock (a live `agents wake-watch` renews it every few seconds).
fn arm_wake(e: &Env, session: &str) {
    let stamp = sinks::WakeFeed::stamp(e, session);
    std::fs::create_dir_all(stamp.parent().unwrap()).unwrap();
    std::fs::write(&stamp, "{}").unwrap();
    std::fs::OpenOptions::new().write(true).open(&stamp).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(e.now_ms)).unwrap();
}

/// #862: the agent committed since the nudge (a snooze needs that evidence). Only the commit count moves: the sampler's outcome clock
/// (`progress_at`) stays where the scenario put it.
fn grant_progress(st: &mut State, child: &str) {
    st.agents.get_mut(child).expect("the agent is tracked").commits += 1;
}

/// Append the verb's row: `agents nudge <child> snooze <min>`.
fn answer_snooze(e: &Env, child: &str, min: u64) {
    let row = json!({"ts": e.now_ms, "child": child, "answer": "snooze", "text": "", "min": min});
    sinks::append(&e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers")), &row).unwrap();
}

/// The scripted session of the issue: a live, wake-armed parent, one subagent that spends 700k tokens per cycle with no outcome until
/// a commit clears the flag, and an owner that snoozes every nudge that shows up. Returns (nudges opened, delivery rows written for the
/// nudge signal over the queue and the wake feed, distinct reminder ids among them, snooze answers sent).
/// The parent session (live, wake-armed through `arm_wake`) and its subagent `abc`; returns (home, start time, the child's transcript).
fn nudge_home(tag: &str) -> (PathBuf, u64, PathBuf) {
    let h = home(tag);
    let n = now0();
    register(&h, std::process::id(), "parent", "busy", n);
    write(&sess(&h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    let child = h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl");
    write(&child, &[prompt(n - 5 * MIN, "/w"), asst(n - 4 * MIN, "c0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    std::fs::write(child.with_file_name("agent-abc.meta.json"), r#"{"description":"Research the billing export"}"#).unwrap();
    (h, n, child)
}

/// One cycle's first half at `b`: a commit (progress), then 700k tokens with no outcome.
fn spend_cycle(child: &Path, k: u64, b: u64) -> (Vec<String>, Vec<String>) {
    let _ = child;
    (
        vec![
            tool(b, &format!("k{k}"), 10, &format!("g{k}"), "Bash", json!({"command": "git commit -m step"})),
            result(b + 1000, &format!("g{k}"), "ok", false),
        ],
        vec![asst(b + 2 * MIN, &format!("w{k}"), 700_000, 10, json!([{"type": "text", "text": "reading"}]), None)],
    )
}

/// [`spend_cycle`] whose commit lands a real change in the work tree `w` (a commit earns credit only when it changed HEAD's tree, PR #1533).
fn spend_cycle_in(w: &Path, k: u64, b: u64) -> (Vec<String>, Vec<String>) {
    let commit = landed_commit(w, k, b);
    (
        vec![tool(b, &format!("k{k}"), 10, &format!("g{k}"), "Bash", json!({"command": commit})), result(b + 1000, &format!("g{k}"), "ok", false)],
        vec![asst(b + 2 * MIN, &format!("w{k}"), 700_000, 10, json!([{"type": "text", "text": "reading"}]), None)],
    )
}

fn snooze_scenario(tag: &str, extra: &[(&str, &str)], cycles: u64, snooze_min: u64) -> (usize, usize, usize, u64, u64) {
    let (h, n, child) = nudge_home(tag);
    let mut st = State::default();
    let mut answers = 0;
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, extra);
        arm_wake(&e, "parent");
        tick(&e, st);
        e
    };
    for k in 0..cycles {
        let b = n + k * 45 * MIN;
        let (commit, spend) = spend_cycle(&child, k, b);
        append(&child, &commit);
        tick_at(&mut st, b + MIN);
        append(&child, &spend);
        let e = tick_at(&mut st, b + 18 * MIN);
        if st.nudges.get("abc").is_some_and(|n| n.first_answer_at == 0) {
            grant_progress(&mut st, "abc");
            answer_snooze(&e, "abc", snooze_min);
            answers += 1;
        }
        tick_at(&mut st, b + 19 * MIN);
    }
    let sig = defaults::raw("agent_nudge.words").str_field("signal");
    let rows: Vec<Value> = queue(&h, "parent")
        .into_iter()
        .chain(wake_rows(&h, "parent"))
        .filter(|r| r["signal"] == sig && !r["text"].as_str().is_some_and(|t| t.contains("snooze refused")))
        .collect();
    let ids: std::collections::BTreeSet<String> = rows.iter().map(|r| r["id"].as_str().unwrap_or("").to_string()).collect();
    let opened = st.nudges.len() + st.nudge_log.iter().filter(|n| n.trigger != "dead").count();
    let most = st.nudges.values().chain(st.nudge_log.iter()).map(|n| n.snoozes).max().unwrap_or(0);
    println!(
        "MEASURE {tag}: nudges_opened={opened} delivery_rows={} distinct_reminders={} snooze_answers={answers} snoozes_counted={most}",
        rows.len(),
        ids.len()
    );
    (opened, rows.len(), ids.len(), answers, most)
}

/// The legacy loop, as it was before #333: a snooze lives and dies with its nudge, and a nudge goes to both the queue and the wake feed.
const LEGACY: [(&str, &str); 2] = [("ANTIHALL_AGENT_NUDGE_SNOOZE_HOLD", "false"), ("ANTIHALL_AGENT_NUDGE_DELIVER_ONCE", "false")];

#[test]
fn a_session_with_four_snoozes_gets_one_nudge_delivered_once_not_four_delivered_twice() {
    // 4 cycles of "spend 700k with no outcome, then a commit clears it", 45 minutes apart, the owner snoozing every nudge that shows up
    let (opened, rows, ids, answers, _) = snooze_scenario("nudge-after", &[], 4, 240);
    let (l_opened, l_rows, l_ids, l_answers, _) = snooze_scenario("nudge-before", &LEGACY, 4, 240);
    println!("MEASURE before (legacy): nudges={l_opened} deliveries={l_rows} answers={l_answers}; after: nudges={opened} deliveries={rows} answers={answers}");
    assert_eq!((l_opened, l_rows, l_ids, l_answers), (4, 8, 4, 4), "the legacy loop: a new nudge per re-raise, each on two paths");
    assert_eq!((opened, rows, ids, answers), (1, 1, 1, 1), "one nudge, held by its snooze, delivered once");
}

#[test]
fn a_snooze_that_ran_out_lets_the_next_nudge_in_and_its_count_carries_over() {
    // 60 minute snoozes: the re-raises at +18 and +63 min are held then the one at +108 min (snooze ended at +78) opens a new nudge
    let (opened, _, _, answers, counted) = snooze_scenario("nudge-expiry", &[], 3, 60);
    assert_eq!((opened, answers, counted), (2, 2, 2), "the second nudge started from the first one's snooze");
}

#[test]
fn a_snooze_outside_the_configured_range_is_clamped_and_the_answer_names_the_limit() {
    let (hi, lo) = (lim_n("snooze_max_min"), lim_n("snooze_min_min"));
    assert_eq!(nudge::clamp_snooze(360), (hi, Some("msg.agent_nudge_snooze_clamped")));
    assert_eq!(nudge::clamp_snooze(1), (lo, Some("msg.agent_nudge_snooze_floor")));
    assert_eq!(nudge::clamp_snooze(60), (60, None));
    let said = defaults::render("msg.agent_nudge_snooze_clamped", &[("child", &"abc"), ("min", &hi), ("max", &hi), ("asked", &360)]);
    assert!(said.contains("240") && said.contains("maximum") && said.contains("360"), "{said}");
}

fn lim_n(k: &str) -> u64 {
    defaults::raw("agent_nudge.limits").get(k).and_then(crate::defaults::V::as_integer).unwrap_or(0) as u64
}

/// A nudge that went to the wake feed alone is put in the reminder queue once when no wake delivery is recorded in time, and never
/// when one was.
fn wake_only_run(tag: &str, delivered: bool) -> (usize, usize) {
    let (h, n, child) = nudge_home(tag);
    let mut st = State::default();
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
    };
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    tick_at(&mut st, n + 18 * MIN);
    assert!(st.nudges.contains_key("abc"), "the waste nudge opened");
    assert_eq!((queue(&h, "parent").len(), wake_rows(&h, "parent").len()), (0, 1), "the first delivery is the wake line alone");
    if delivered {
        let row = json!({"id": "x", "key": "parent", "signal": "nudge", "agent": "abc", "ts": n + 19 * MIN, "channel": "wake"});
        sinks::append(&nudge_env(&h, n, &[]).dir().join(pth("delivered")), &row).unwrap();
    }
    for m in [19, 20, 22, 23, 24] {
        tick_at(&mut st, n + m * MIN);
    }
    (queue(&h, "parent").len(), wake_rows(&h, "parent").len())
}

#[test]
fn a_wake_only_nudge_reaches_the_queue_once_when_no_delivery_is_recorded_and_never_after_one() {
    assert_eq!(wake_only_run("nudge-fb", false), (1, 1), "no wake line was seen: the queue gets it once");
    assert_eq!(wake_only_run("nudge-fb-seen", true), (0, 1), "the wake line was delivered: the queue never gets it");
}

#[test]
fn a_session_registered_on_the_primary_checkout_is_exempt_whatever_id_the_app_gave_it() {
    let h = home("primary-id");
    let n = now0();
    devswarm(&h, n, None);
    let checkout = h.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&checkout).status().unwrap().success());
    std::fs::write(h.join(".anti-hall/devswarm/workspaces/ws1.json"), json!({"id":"ws-main-7","sessionId":"sessW","worktreePath":checkout}).to_string())
        .unwrap();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let a = agent(&st, "sessW");
    let w = a.ws.as_ref().expect("a workspace");
    assert!(!w.id.starts_with(defaults::text("agent_tracker.primary_prefix")), "its id does not say Primary");
    assert!(w.primary && escalate::primary(a), "its checkout does: it is never nudged about or acted on");
}

#[test]
fn subagent_results_report_files_and_owner_messages_are_outcomes_and_an_active_owner_means_healthy() {
    let h = home("outcomes");
    let n = now0();
    let notice_line = |ts: u64, id: &str| {
        let body = format!("<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n<result>done</result>\n</task-notification>");
        json!({"type": "user", "timestamp": iso(ts), "origin": {"kind": "task-notification"}, "message": {"role": "user", "content": body}}).to_string()
    };
    let owner = |ts: u64, kind: Option<&str>| {
        let mut v = json!({"type": "user", "timestamp": iso(ts), "message": {"role": "user", "content": "how is the billing export going?"}});
        if let Some(k) = kind {
            v["origin"] = json!({"kind": k});
        }
        v.to_string()
    };
    let p = sess(&h, "s1");
    write(
        &p,
        &[
            prompt(n - 90 * MIN, "/w"),
            tool(n - 80 * MIN, "m1", 5, "a1", "Agent", json!({"description": "research", "prompt": "go"})),
            result(n - 70 * MIN, "a1", "the report", false),
            tool(n - 69 * MIN, "m2", 5, "a2", "Agent", json!({"description": "bg research", "prompt": "go", "run_in_background": true})),
            result(n - 68 * MIN, "a2", "Async agent launched successfully", false),
            notice_line(n - 60 * MIN, "t9"),
            notice_line(n - 59 * MIN, "t9"),
            tool(n - 58 * MIN, "m3", 5, "w1", "Write", json!({"file_path": "/private/tmp/c/scratchpad/findings.md", "content": "x"})),
            result(n - 57 * MIN, "w1", "ok", false),
            owner(n - 56 * MIN, Some("task-notification")),
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n - 50 * MIN]);
    let a = agent(&st, "s1");
    assert_eq!(a.reports, 2, "a foreground result and one completed task notice (counted once); the background launch's acknowledgement is not a result");
    assert_eq!(a.progress, 2 * weight("agent_result") + weight("report_file"), "results and the report file are progress");
    assert_eq!(a.owner_ms, n - 90 * MIN, "a task notice is not the owner talking");
    append(&p, &[owner(n - 10 * MIN, Some("human"))]);
    ticks(&h, &mut st, &[n - 9 * MIN]);
    assert_eq!(agent(&st, "s1").owner_ms, n - 10 * MIN);
    // heavy spend with no outcome since the last unit: a session whose owner spoke inside the window is healthy; one whose owner did not is wasting
    for (tag, owner_line) in [("outcomes-owner", true), ("outcomes-quiet", false)] {
        let h2 = home(tag);
        let p2 = sess(&h2, "s1");
        write(&p2, &[prompt(n - 90 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "thinking"}]), None)]);
        let mut st2 = State::default();
        ticks(&h2, &mut st2, &[n]);
        let mut more = vec![asst(n + 19 * MIN, "m1", 700_000, 10, json!([{"type": "text", "text": "still thinking"}]), None)];
        if owner_line {
            more.insert(0, owner(n + 10 * MIN, Some("human")));
        }
        append(&p2, &more);
        ticks(&h2, &mut st2, &[n + 20 * MIN]);
        assert_eq!(agent(&st2, "s1").flags.contains_key("token_waste"), !owner_line, "{tag}");
    }
}

#[test]
fn drift_is_not_raised_while_the_work_matches_the_task_description_and_is_reminded_once_per_step() {
    // a subagent whose step text is stale but whose edits belong to the task it was given
    let h = home("drift-name");
    let n = now0();
    write(&sess(&h, "parent"), &[prompt(n - 60 * MIN, "/w")]);
    let dir = h.join(".claude/projects/p/parent/subagents");
    write(&dir.join("agent-ds.jsonl"), &drift_lines(n, "/w/src/billing/invoice_export_"));
    std::fs::write(dir.join("agent-ds.meta.json"), r#"{"description":"Fix the billing invoice export totals"}"#).unwrap();
    register(&h, std::process::id(), "parent", "busy", n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(!agent(&st, "ds").flags.contains_key("drift"), "the work belongs to the agent's own task");
    // a session with no such description still drifts, is reminded once, and a re-raised flag on the same step is not reminded again
    let h2 = home("drift-once");
    write(&sess(&h2, "s1"), &drift_lines(n, "/w/src/billing/invoice_export_"));
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n, n + MIN]);
    assert_eq!(queue(&h2, "s1").len(), 1);
    if let Some(a) = st2.agents.get_mut("s1") {
        a.flags.remove("drift");
        a.last_sent.clear();
        a.sent_log.clear();
    }
    ticks(&h2, &mut st2, &[n + 2 * MIN, n + 3 * MIN, n + 4 * MIN]);
    assert!(agent(&st2, "s1").flags.contains_key("drift"), "raised again");
    assert_eq!(queue(&h2, "s1").len(), 1, "but the same step is not reminded twice");
}

// ---- GH #430: answered nudges, judge-done holds, wake rows scoped to the owning session ---------------------------------------

/// A snooze answer moves the nudge's send clock; the wake fallback read that as "sent, never delivered" and queued the reminder the
/// parent had already seen (`<id>-<n>-q`) a few minutes after the snooze. After the answer, nothing reaches the parent for an hour.
#[test]
fn n430_a_snoozed_nudge_is_not_requeued_by_the_wake_fallback() {
    let (h, n, child) = nudge_home("n430-snooze");
    let mut st = State::default();
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
        e
    };
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    let e = tick_at(&mut st, n + 18 * MIN);
    let sig = defaults::raw("agent_nudge.words").str_field("signal");
    let id = st.nudges.get("abc").expect("a nudge is open about the child").id.clone();
    // the parent's wake-watch delivered the nudge line
    let seen = json!({"signal": sig, "agent": "abc", "key": "parent", "id": format!("{id}-1")});
    assert!(nudge::delivered(&mut st, &seen, n + 18 * MIN + 1000));
    grant_progress(&mut st, "abc");
    answer_snooze(&e, "abc", 180);
    for m in [19, 23, 30, 45, 60, 78] {
        tick_at(&mut st, n + m * MIN);
    }
    let rows: Vec<Value> = queue(&h, "parent").into_iter().chain(wake_rows(&h, "parent")).filter(|r| r["signal"] == sig).collect();
    let requeued = rows.iter().filter(|r| r["id"].as_str().is_some_and(|i| i.ends_with("-q"))).count();
    println!("MEASURE n430 snooze: delivery_rows={} requeued_after_answer={requeued}", rows.len());
    assert_eq!(requeued, 0, "the snooze answer re-queued an already delivered reminder: {rows:?}");
    assert_eq!(rows.len(), 1, "one delivery (the first wake line), nothing within the 180 min snooze: {rows:?}");
}

/// Two sessions on one machine: session B was active last, session A wrote the heartbeat. A's stale heartbeat goes to A, never B.
#[test]
fn n430_a_heartbeat_reminder_goes_to_the_session_that_wrote_it_not_the_newest_one() {
    let h = home("n430-hb");
    let n = now0();
    let e = nudge_env(&h, n, &[]);
    let mut st = State::default();
    for (id, at) in [("sess-a", n - 20 * MIN), ("sess-b", n - MIN)] {
        st.agents.insert(id.into(), Agent { id: id.into(), kind: kind_name("main").into(), parent: id.into(), last_output_ms: at, ..Agent::default() });
    }
    let hb = Agent {
        id: format!("{}{}", kind_name("heartbeat"), "x"),
        kind: kind_name("heartbeat").into(),
        name: sinks::key_of("sess-a"),
        hb_step: "build".into(),
        ..Agent::default()
    };
    let to = signals::targets(&e, &st, &hb, "heartbeat_stale");
    println!("MEASURE n430 heartbeat: targets={to:?}");
    assert!(!to.is_empty(), "the writer's own session is told");
    for t in &to {
        assert!(matches!(t, signals::Target::Wake(k) | signals::Target::Session(k) if k == "sess-a"), "session B got A's heartbeat row: {to:?}");
    }
}

/// Two sessions on one machine: session A started the cargo that holds the shared lock, session B was active last. Only A hears of it;
/// a holder no followed session started reaches nobody (never "stop it by pid" to a session that did not start it).
#[test]
fn n430_a_lock_holder_event_goes_only_to_the_session_that_started_it() {
    let mut st = State::default();
    for (id, pid, at) in [("sess-a", 100u32, 1u64), ("sess-b", 200, 2)] {
        st.agents.insert(id.into(), Agent { id: id.into(), kind: kind_name("main").into(), pid, last_output_ms: at, ..Agent::default() });
    }
    // holder 300 (cargo) <- 250 (the lock wrapper) <- 100 (session A's process)
    let ppid = |p: u32| match p {
        300 => 250,
        250 => 100,
        _ => 1,
    };
    assert_eq!(lockwatch::lock_owner(&st, 300, &ppid).as_deref(), Some("sess-a"));
    assert_eq!(lockwatch::lock_owner(&st, 400, &ppid), None, "a holder no followed session started reaches nobody");
}

/// A stale heartbeat that names no step, or whose writer the tracker does not follow, is dropped, not sent to the newest session.
#[test]
fn n430_a_stale_heartbeat_with_no_step_or_no_owner_reaches_nobody() {
    let h = home("n430-hb-drop");
    let n = now0();
    let e = nudge_env(&h, n, &[]);
    let mut st = State::default();
    st.agents
        .insert("sess-b".into(), Agent { id: "sess-b".into(), kind: kind_name("main").into(), parent: "sess-b".into(), last_output_ms: n, ..Agent::default() });
    let foreign = Agent { kind: kind_name("heartbeat").into(), name: "not-followed".into(), hb_step: "build".into(), ..Agent::default() };
    assert_eq!(signals::heartbeat_owner(&st, &foreign.name), None);
    assert!(signals::targets(&e, &st, &foreign, "heartbeat_stale").is_empty(), "a foreign heartbeat goes to no session");
}

// ---- GH #430 P1: a judge-done hold is released by new activity and bypassed with agents.nudgeScope off ---------------------------

/// A child discovered and spending (waste trigger raised once a tick sees it), with a judge-done hold recorded at `n + 3 min`.
fn n430_done_held(tag: &str) -> (PathBuf, u64, PathBuf, State) {
    let (h, n, child) = nudge_home(tag);
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&nudge_env(&h, n + MIN, &[]), &mut st);
    append(&child, &spend);
    tick(&nudge_env(&h, n + 3 * MIN, &[]), &mut st);
    let a = st.agents.get("abc").expect("the child is followed").clone();
    nudge::hold_done(&mut st, &a, n + 3 * MIN);
    (h, n, child, st)
}

/// A done child that stays idle stays held: no nudge for the whole hold.
#[test]
fn n430_a_done_child_that_stays_idle_stays_held() {
    let (h, n, _child, mut st) = n430_done_held("n430-done-idle");
    for m in [18, 40, 90, 200] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
        assert!(!st.nudges.contains_key("abc"), "an idle done child was nudged at +{m} min");
    }
}

/// Sequence: health said done (hold recorded) -> the child resumes work -> it hangs again. The hold no longer covers it.
#[test]
fn n430_a_done_hold_is_released_when_the_child_shows_new_activity() {
    let (h, n, child, mut st) = n430_done_held("n430-done-resume");
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    assert!(!st.nudges.contains_key("abc"), "held while idle");
    // the child resumes: another 700k tokens with no outcome, then nothing
    let b = n + 20 * MIN;
    append(&child, &[asst(b, "w-resume", 700_000, 10, json!([{"type": "text", "text": "reading again"}]), None)]);
    for m in [1, 18, 40] {
        tick(&nudge_env(&h, b + m * MIN, &[]), &mut st);
    }
    println!("MEASURE n430 done-resume: nudge_open={}", st.nudges.contains_key("abc"));
    assert!(st.nudges.contains_key("abc"), "a child that worked again after the done verdict and then went bad was not nudged");
}

/// With agents.nudgeScope off the done hold is bypassed completely: the child is nudged exactly as without the scope rules.
#[test]
fn n430_nudge_scope_off_bypasses_a_recorded_done_hold() {
    let (h, n, _child, mut st) = n430_done_held("n430-done-off");
    let off = [("ANTIHALL_AGENT_NUDGE_SCOPE", "false")];
    tick(&nudge_env(&h, n + 18 * MIN, &off), &mut st);
    println!("MEASURE n430 done-off: nudge_open={}", st.nudges.contains_key("abc"));
    assert!(st.nudges.contains_key("abc"), "agents.nudgeScope=false still honoured the done hold");
}

// ---- GH #430 Codex P1: done holds written by an older version (old field, no activity time) ---------------------------------------

/// A child judged done at `n + 3 min` by a version that stored done holds in the old busy-hold field, saved to the state file the
/// way that version wrote it (no new-format done hold), and read back as an upgraded engine does at start-up.
fn n430_legacy_done_held(tag: &str) -> (PathBuf, u64, PathBuf, State) {
    let (h, n, child, st) = n430_done_held(tag);
    let mut v = serde_json::to_value(&st).unwrap();
    let o = v.as_object_mut().unwrap();
    o.remove("nudge_done_hold");
    let until = n + 3 * MIN + nudge_lim("health_done_hold_ms");
    o.insert("nudge_hold".into(), json!({ "abc": until }));
    let e = nudge_env(&h, n + 3 * MIN, &[]);
    let p = e.dir().join(pth("state"));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
    let st = load_state(&e);
    assert_eq!(st.nudge_hold.get("abc"), Some(&until), "the seeded old-shape state file was not read back");
    assert!(st.nudge_done_hold.is_empty(), "the seeded old-shape state file already had a new-format hold");
    (h, n, child, st)
}

fn nudge_lim(k: &str) -> u64 {
    crate::defaults::raw("agent_nudge.limits").get(k).and_then(crate::defaults::V::as_integer).and_then(|i| u64::try_from(i).ok()).unwrap()
}

/// (a) old version records a done hold -> upgrade -> the child resumes, then hangs: the legacy hold no longer covers it.
#[test]
fn n430_legacy_done_hold_is_released_when_the_child_resumes_after_the_upgrade() {
    let (h, n, child, mut st) = n430_legacy_done_held("n430-legacy-resume");
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    assert!(!st.nudges.contains_key("abc"), "held while idle");
    let b = n + 20 * MIN;
    append(&child, &[asst(b, "w-resume", 700_000, 10, json!([{"type": "text", "text": "reading again"}]), None)]);
    for m in [1, 18, 40] {
        tick(&nudge_env(&h, b + m * MIN, &[]), &mut st);
    }
    println!("MEASURE n430 legacy-resume: nudge_open={} legacy_left={}", st.nudges.contains_key("abc"), st.nudge_hold.contains_key("abc"));
    assert!(st.nudges.contains_key("abc"), "a legacy done hold still suppressed a child that worked again and went bad");
}

/// (a) the child resumed while the old version still ran (output newer than the hold's verdict time, before the first upgraded tick).
#[test]
fn n430_legacy_done_hold_is_released_by_output_written_before_the_upgrade() {
    let (h, n, child, mut st) = n430_legacy_done_held("n430-legacy-pre");
    let b = n + 10 * MIN;
    append(&child, &[asst(b, "w-resume", 700_000, 10, json!([{"type": "text", "text": "reading again"}]), None)]);
    for m in [1, 18, 40] {
        tick(&nudge_env(&h, b + m * MIN, &[]), &mut st);
    }
    println!("MEASURE n430 legacy-pre: nudge_open={}", st.nudges.contains_key("abc"));
    assert!(st.nudges.contains_key("abc"), "a legacy done hold ignored output the child wrote after the verdict");
}

/// (b) agents.nudgeScope=false: the legacy field is honoured exactly as before (held to its expiry even after new output).
#[test]
fn n430_legacy_done_hold_is_honoured_as_before_with_nudge_scope_off() {
    let (h, n, child, mut st) = n430_legacy_done_held("n430-legacy-off");
    let until = *st.nudge_hold.get("abc").unwrap();
    let off = [("ANTIHALL_AGENT_NUDGE_SCOPE", "false")];
    let b = n + 20 * MIN;
    append(&child, &[asst(b, "w-resume", 700_000, 10, json!([{"type": "text", "text": "reading again"}]), None)]);
    for m in [1, 18, 40, 90] {
        tick(&nudge_env(&h, b + m * MIN, &off), &mut st);
        assert!(!st.nudges.contains_key("abc"), "nudgeScope off: the legacy hold was not honoured at +{m} min");
    }
    assert_eq!(st.nudge_hold.get("abc"), Some(&until), "nudgeScope off: the legacy hold was changed");
    assert!(st.nudge_done_hold.is_empty(), "nudgeScope off: the legacy hold was migrated");
}

/// (c) a legacy hold on a done child that stays idle keeps it held until the hold's own expiry.
#[test]
fn n430_legacy_done_hold_keeps_an_idle_done_child_held() {
    let (h, n, _child, mut st) = n430_legacy_done_held("n430-legacy-idle");
    let until = *st.nudge_hold.get("abc").unwrap();
    for m in [18, 40, 90, 200] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
        assert!(!st.nudges.contains_key("abc"), "an idle legacy-held done child was nudged at +{m} min");
    }
    let held_until = st.nudge_done_hold.get("abc").map(|d| d.until).or_else(|| st.nudge_hold.get("abc").copied());
    println!("MEASURE n430 legacy-idle: held_until={held_until:?} until={until}");
    assert_eq!(held_until, Some(until), "the legacy hold's expiry was not kept");
    tick(&nudge_env(&h, until + MIN, &[]), &mut st);
    println!("MEASURE n430 legacy-idle expiry: nudge_open={}", st.nudges.contains_key("abc"));
    assert!(st.nudges.contains_key("abc"), "the idle child was still held after the legacy hold's expiry");
}

// ---- telemetry of the nudge scope rules (counters declared in agent_nudge.toml) -------------------------------------------------

/// The pending-count table is process-wide; the tests below take turns so one never drains what another bumped. Other tests only add,
/// so each asserts "at least" on the series its own path bumps.
static NUDGE_COUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn drained() -> crate::metrics::Metrics {
    let mut m = crate::metrics::Metrics::default();
    crate::metrics::drain_pending(&mut m);
    m
}

#[test]
fn nudge_counters_are_declared() {
    for m in [
        "agent_nudge_sent",
        "agent_nudge_suppressed",
        "agent_nudge_done_hold_released",
        "agent_nudge_legacy_hold_adopted",
        "agent_nudge_to_owner",
        "agent_nudge_delivery_failed",
        "agent_wake_dropped",
    ] {
        assert!(crate::metrics::is_registered(m), "{m} is not declared in agent_nudge.toml");
    }
}

/// A nudge opened (sent), then answered by a snooze: the wake fallback does not queue it again (suppressed, answered).
#[test]
fn nudge_sent_and_answered_suppression_are_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("tel-sent");
    drained();
    let mut st = State::default();
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
        e
    };
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    let e = tick_at(&mut st, n + 18 * MIN);
    let sent = drained();
    assert!(sent.counter("agent_nudge_sent", &[("trigger", "waste")]) >= 1, "an opened nudge is counted by trigger");
    let sig = defaults::raw("agent_nudge.words").str_field("signal");
    let id = st.nudges.get("abc").expect("a nudge is open").id.clone();
    nudge::delivered(&mut st, &json!({"signal": sig, "agent": "abc", "key": "parent", "id": format!("{id}-1")}), n + 18 * MIN + 1000);
    grant_progress(&mut st, "abc");
    answer_snooze(&e, "abc", 180);
    for m in [19, 23, 30] {
        tick_at(&mut st, n + m * MIN);
    }
    assert!(drained().counter("agent_nudge_suppressed", &[("reason", "answered")]) >= 1, "an answered nudge kept out of the queue is counted");
}

/// A done hold released by the held child's new output is counted; one that simply runs out is not.
#[test]
fn done_hold_release_by_output_is_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = n430_done_held("tel-release");
    drained();
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    assert_eq!(drained().counter("agent_nudge_done_hold_released", &[]), 0, "idle: still held, nothing released");
    append(&child, &[asst(n + 20 * MIN, "w-resume", 700_000, 10, json!([{"type": "text", "text": "reading again"}]), None)]);
    tick(&nudge_env(&h, n + 21 * MIN, &[]), &mut st);
    assert!(drained().counter("agent_nudge_done_hold_released", &[]) >= 1, "output after the verdict released the hold");
}

/// A done hold an older version kept in the busy-hold field is adopted once (idempotent).
#[test]
fn legacy_hold_adoption_is_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, _child, mut st) = n430_legacy_done_held("tel-legacy");
    drained();
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    assert!(drained().counter("agent_nudge_legacy_hold_adopted", &[]) >= 1, "the old-field hold was moved and counted");
}

/// A child whose parent is not live escalates at once: the notice goes to the owner's channel (no armed session of the project: the file).
#[test]
fn nudge_to_owner_is_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("tel-owner");
    let n = now0();
    register(&h, dead_pid(), "parent", "busy", n);
    write(&sess(&h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    let child = h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl");
    write(&child, &[prompt(n - 5 * MIN, "/w"), asst(n - 4 * MIN, "c0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    drained();
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&nudge_env(&h, n + MIN, &[]), &mut st);
    append(&child, &spend);
    for m in [18, 19] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
    }
    let got = drained();
    println!("MEASURE tel-owner: nudge_open={} to_owner_file={}", st.nudges.contains_key("abc"), got.counter("agent_nudge_to_owner", &[("where", "file")]));
    assert!(got.counter("agent_nudge_to_owner", &[("where", "file")]) >= 1, "an escalation to the owner file is counted");
}

/// Parent live with no wake-watch and an unwritable reminder queue: the delivery fails, so the nudge is not counted as sent.
#[test]
fn failed_delivery_is_not_counted_as_sent() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("tel-fail");
    drained();
    let mut st = State::default();
    let e0 = nudge_env(&h, n + MIN, &[]);
    std::fs::create_dir_all(sinks::SessionQueue::file(&e0, "parent")).unwrap(); // a directory where the queue file goes: append fails
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&e0, &mut st);
    append(&child, &spend);
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    let got = drained();
    assert!(st.nudges.contains_key("abc"), "the nudge opened");
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_sent", &[("trigger", "waste")]), 0, "a failed delivery is not a sent nudge");
    assert!(got.counter("agent_nudge_delivery_failed", &[("where", "queue")]) >= 1, "the failed queue write is counted");
    assert!(crate::metrics::bumped_on_this_thread("agent_nudge_delivery_failed", &[("where", "queue")]) >= 1);
}

/// A wake-only delivery that no wake line confirmed falls back to the reminder queue; an unwritable queue makes that fallback fail, and the failure is counted.
#[test]
fn failed_wake_fallback_queue_write_is_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("tel-fallback-fail");
    drained();
    let mut st = State::default();
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
        e
    };
    let e0 = nudge_env(&h, n + MIN, &[]);
    std::fs::create_dir_all(sinks::SessionQueue::file(&e0, "parent")).unwrap(); // the queue file cannot be written
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    tick_at(&mut st, n + 18 * MIN);
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_delivery_failed", &[("where", "queue")]), 0, "wake-only: the queue is not written at open");
    for m in [19, 23, 30, 45, 60, 78] {
        tick_at(&mut st, n + m * MIN);
    }
    assert!(crate::metrics::bumped_on_this_thread("agent_nudge_delivery_failed", &[("where", "queue")]) >= 1, "a failed wake-fallback queue write is counted");
}

/// The first delivery fails (nothing sent), the queue recovers, a later reminder lands: that success is counted as sent once.
#[test]
fn a_reminder_that_lands_after_a_failed_first_delivery_is_counted_as_sent() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("tel-recover");
    drained();
    let mut st = State::default();
    let e0 = nudge_env(&h, n + MIN, &[]);
    let q = sinks::SessionQueue::file(&e0, "parent");
    std::fs::create_dir_all(&q).unwrap();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&e0, &mut st);
    append(&child, &spend);
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    let sent = || crate::metrics::bumped_on_this_thread("agent_nudge_sent", &[("trigger", "waste")]);
    assert_eq!(sent(), 0, "the first delivery failed");
    assert!(st.nudges.contains_key("abc"), "the nudge is open");
    std::fs::remove_dir(&q).unwrap(); // the queue works again
    for m in [19, 23, 30, 45, 60, 78, 100, 130, 160] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
    }
    let reminded = st.nudges.get("abc").map_or(0, |x| x.reminders);
    assert!(reminded >= 1, "a reminder went out");
    assert_eq!(sent(), 1, "the reminder that landed is counted once as sent");
}

/// The same scene with a writable queue: delivered, counted once as sent, no failure.
#[test]
fn successful_delivery_is_counted_as_sent() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("tel-ok");
    drained();
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&nudge_env(&h, n + MIN, &[]), &mut st);
    append(&child, &spend);
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    let got = drained();
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_sent", &[("trigger", "waste")]), 1);
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_delivery_failed", &[("where", "queue")]), 0);
    let _ = got;
}

/// An unwritable owner notices file: the escalation is not counted as sent to the owner, the failure is.
#[test]
fn failed_owner_file_is_not_counted_as_to_owner() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("tel-owner-fail");
    let n = now0();
    register(&h, dead_pid(), "parent", "busy", n);
    write(&sess(&h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    let child = h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl");
    write(&child, &[prompt(n - 5 * MIN, "/w"), asst(n - 4 * MIN, "c0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    drained();
    let mut st = State::default();
    let e0 = nudge_env(&h, n + MIN, &[]);
    std::fs::create_dir_all(e0.dir().join(defaults::raw("agent_tracker.paths").str_field("notices"))).unwrap();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&e0, &mut st);
    append(&child, &spend);
    for m in [18, 19] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
    }
    let got = drained();
    let _ = got;
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_to_owner", &[("where", "file")]), 0);
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_sent", &[("trigger", "waste")]), 0);
    assert!(crate::metrics::bumped_on_this_thread("agent_nudge_delivery_failed", &[("where", "owner_file")]) >= 1);
}

/// A stale heartbeat of no followed session is dropped and counted by reason.
#[test]
fn unowned_heartbeat_drop_is_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("tel-hb");
    let n = now0();
    write(&sess(&h, "main1"), &[prompt(n - 3 * MIN, "/w"), asst(n - MIN, "m1", 5, 5, json!([{"type": "text", "text": "ok"}]), Some("end_turn"))]);
    let hb = h.join(".anti-hall/agents");
    std::fs::create_dir_all(&hb).unwrap();
    std::fs::write(hb.join("job1.json"), json!({"id": "job1", "ts": n - 30 * MIN, "status": "running", "step": "compiling"}).to_string()).unwrap();
    drained();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(drained().counter("agent_wake_dropped", &[("reason", "foreign_agent")]) >= 1, "the dropped row is counted with its reason");
}

/// PR #472 review P1: a BACKGROUND check's launch acknowledgment is no outcome: the check has not run yet. The launch is at most SOFT (an
/// event of the burn episode); HARD credit comes only when its completion notice says it ended with success. An agent that keeps
/// launching background checks never resets the burn.
#[test]
fn p1_a_background_check_is_hard_only_once_its_successful_completion_is_seen_pr472() {
    let h = home("p1-472");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    // an agent that keeps launching background checks (each launch acknowledged, none seen to end) is paused once the soft cap is spent
    let mut paused_at = None;
    let mut t = n;
    for k in 0..24u64 {
        t = n + (5 * k + 1) * MIN;
        let id = format!("c{k}");
        append(
            &p,
            &[
                tool(t, &format!("mc{k}"), 700_000, &id, "Bash", json!({"command": "npx tsc --noEmit", "run_in_background": true})),
                result(t, &id, &format!("Command running in background with ID: bgc{k}"), false),
            ],
        );
        ticks(&h, &mut st, &[t + MIN]);
        assert_eq!(agent(&st, "s1").progress, 0, "a background check launch is no hard outcome (launch {k})");
        if marker.exists() && paused_at.is_none() {
            paused_at = Some(k);
        }
    }
    assert!(paused_at.is_some() && marker.exists(), "endless background check launches are paused");
    // a failed completion adds nothing
    append(&p, &[user_text(t + 2 * MIN, "<task-notification>\n<task-id>bgc22</task-id>\n<status>failed</status>\n</task-notification>")]);
    ticks(&h, &mut st, &[t + 3 * MIN]);
    assert_eq!(agent(&st, "s1").progress, 0, "a failed background check is no outcome");
    assert!(marker.exists(), "and lifts no pause");
    // a successful completion is the HARD outcome
    append(&p, &[user_text(t + 4 * MIN, "<task-notification>\n<task-id>bgc23</task-id>\n<status>completed</status>\n</task-notification>")]);
    ticks(&h, &mut st, &[t + 5 * MIN]);
    let a = agent(&st, "s1");
    assert!(a.progress > 0, "a background check that completed with success adds progress");
    assert_eq!(a.reports, 0, "a background check's end is no subagent result");
    assert!(crate::agents::signals::tokens_since_outcome(a, t + 5 * MIN) < 1_000_000, "the burn count restarts");
    assert!(!marker.exists(), "the pause is lifted");
}

/// PR #472 review P2: shell writes to distinct quoted paths are distinct files: each first write is a HARD outcome (A1).
#[test]
fn p2_writes_to_distinct_quoted_paths_are_distinct_hard_outcomes_pr472() {
    let (h, p, _marker, mut st, n) = burned_in("p2-472", "");
    touch(&h.join("w/out/first.txt"), n + 21 * MIN + 1000);
    touch(&h.join("w/out/second.txt"), n + 23 * MIN + 1000);
    append(&p, &[tool(n + 21 * MIN, "m2", 10, "w1", "Bash", json!({"command": "printf 'x\\n' > \"out/first.txt\""})), result(n + 21 * MIN, "w1", "", false)]);
    ticks(&h, &mut st, &[n + 22 * MIN]);
    let first = agent(&st, "s1").progress;
    assert!(first > 0, "the first quoted write is an outcome");
    append(&p, &[tool(n + 23 * MIN, "m3", 10, "w2", "Bash", json!({"command": "printf 'y\\n' > 'out/second.txt'"})), result(n + 23 * MIN, "w2", "", false)]);
    ticks(&h, &mut st, &[n + 24 * MIN]);
    let a = agent(&st, "s1");
    assert!(a.progress > first, "a write to a second distinct quoted path is a new hard outcome");
    assert!(
        a.files.iter().any(|f| f.ends_with("/w/out/first.txt")) && a.files.iter().any(|f| f.ends_with("/w/out/second.txt")),
        "the real paths are kept: {:?}",
        a.files
    );
    // quoted text that is no redirect target still names no file
    append(&p, &[tool(n + 25 * MIN, "m4", 10, "w3", "Bash", json!({"command": "echo \"a > b.txt\""})), result(n + 25 * MIN, "w3", "", false)]);
    ticks(&h, &mut st, &[n + 26 * MIN]);
    assert!(!agent(&st, "s1").files.iter().any(|f| f.contains("b.txt")), "a `>` inside quotes is no write");
}

/// One Bash call of `c` at `t` that ended with success, as a tool call and its result.
fn ok_bash(p: &Path, t: u64, k: &str, tin: u64, c: &str) {
    append(p, &[tool(t, &format!("m{k}"), tin, k, "Bash", json!({"command": c})), result(t, k, "", false)]);
}

/// PR #472 round 4 P1: a passing check repeated with nothing changed in between (no edit, no fresh shell write, no commit since its last
/// HARD pass) is SOFT, so a polling `git diff --check` every 6 minutes is paused like any other poll.
#[test]
fn d1_a_repeated_passing_check_with_no_change_in_between_is_soft_and_pauses_pr472() {
    let h = home("d1-472");
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let mut paused_at = None;
    let mut first = 0;
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        ok_bash(&p, t, &format!("d{k}"), 700_000, "git diff --check");
        ticks(&h, &mut st, &[t + MIN]);
        if k == 0 {
            first = agent(&st, "s1").progress;
        }
        if marker.exists() && paused_at.is_none() {
            paused_at = Some(k);
        }
    }
    assert!(first > 0, "the first pass is HARD (A2)");
    assert_eq!(agent(&st, "s1").progress, first, "a repeat with no change since earns nothing");
    assert!(paused_at.is_some() && marker.exists(), "a 6-minute `git diff --check` poll is paused within 2 hours");
}

/// PR #472 round 4 P1 (regression guard): check, edit, check: every pass after a real change is HARD again, even when the same file is
/// edited each time (the change counter re-arms the check, not first-edit progress).
#[test]
fn d2_check_edit_check_keeps_earning_hard_pr472() {
    let (h, p, marker, mut st, n) = burned_in("d2-472", "");
    let f = h.join("w/out/a.txt").to_string_lossy().into_owned();
    for k in 0..5u64 {
        let t = n + (21 + 2 * k) * MIN;
        append(
            &p,
            &[
                tool(t, &format!("me{k}"), 10, &format!("e{k}"), "Edit", json!({"file_path": f, "old_string": "a", "new_string": "b"})),
                result(t, &format!("e{k}"), "ok", false),
            ],
        );
        ticks(&h, &mut st, &[t + 10_000]);
        let before = agent(&st, "s1").progress;
        ok_bash(&p, t + 20_000, &format!("c{k}"), 10, "git diff --check");
        ticks(&h, &mut st, &[t + MIN]);
        assert!(agent(&st, "s1").progress > before, "check {k} after an edit is HARD");
    }
    assert!(!marker.exists(), "legit work is not paused");
}

/// PR #472 round 4 P2: a leading `cd <literal dir>` in the same call is followed when resolving a relative write; a cd that cannot be
/// resolved (an expansion) leaves the relative write at most SOFT.
#[test]
fn c1_a_leading_cd_is_followed_when_resolving_a_relative_write_pr472() {
    let (h, p, marker, mut st, n) = burned_in("c1-472", "");
    std::fs::create_dir_all(h.join("w/sub")).unwrap();
    touch(&h.join("w/other.txt"), n + 21 * MIN + 1000);
    ok_bash(&p, n + 21 * MIN, "x1", 10, "cd $SUBDIR && printf x > other.txt");
    ticks(&h, &mut st, &[n + 22 * MIN]);
    assert_eq!(agent(&st, "s1").progress, 0, "an unresolvable cd: the relative write is no HARD outcome");
    assert_eq!(agent(&st, "s1").soft_ts.len(), 1, "but still a SOFT one");
    touch(&h.join("w/sub/new.txt"), n + 23 * MIN + 1000);
    ok_bash(&p, n + 23 * MIN, "x2", 10, "cd sub && printf x > new.txt");
    ticks(&h, &mut st, &[n + 24 * MIN]);
    let a = agent(&st, "s1");
    assert!(a.progress > 0, "a write after `cd sub` is resolved in sub/ and is HARD");
    assert!(a.files.iter().any(|f| f.ends_with("/w/sub/new.txt")), "the real path is kept: {:?}", a.files);
    assert!(!marker.exists(), "and lifts the pause");
}

/// PR #472 round 4 P2: commit and push credit come from the command run (command position), never from quoted argument text.
#[test]
fn q1_quoted_git_commit_text_earns_no_commit_credit_pr472() {
    let (h, p, _marker, mut st, n) = burned_in("q1-472", "");
    for (k, c) in ["rg 'git commit' src", "echo \"git commit\"", "echo 'git push'"].iter().enumerate() {
        let t = n + (21 + k as u64) * MIN;
        ok_bash(&p, t, &format!("q{k}"), 10, c);
        ticks(&h, &mut st, &[t + 30_000]);
        let a = agent(&st, "s1");
        assert_eq!((a.progress, a.commits, a.pushes), (0, 0, 0), "no credit for {c:?}");
    }
    for (k, c) in ["git commit -m x", "cd repo && git commit -m 'y'", "git -C \"my repo\" commit -m z"].iter().enumerate() {
        let t = n + (30 + k as u64) * MIN;
        ok_bash(&p, t, &format!("r{k}"), 10, c);
        ticks(&h, &mut st, &[t + 30_000]);
        assert_eq!(agent(&st, "s1").commits, k as u64 + 1, "a real commit counts: {c:?}");
    }
}

/// PR #472 round 4: a polling loop at the lowest spend that reaches the hard burn line (burn.hard_tokens_no_outcome within one waste
/// window, at a 6-minute cadence) is paused; below that line nothing pauses by design, but the soft episode is spent all the same, so
/// nothing holds the pause off once the spend does reach the line.
#[test]
fn l1_low_spend_polling_spends_the_episode_and_pauses_at_the_burn_line_pr472() {
    let hard = crate::defaults::num("burn.hard_tokens_no_outcome");
    let polls = lim("waste_window_ms") / (6 * MIN);
    for (tag, per, pauses) in [("l1lo-472", hard / polls / 2, false), ("l1hi-472", hard / polls + hard / 50, true)] {
        let h = home(tag);
        let n = now0();
        let p = sess(&h, "s1");
        let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
        write(&p, &[prompt(n - 2 * MIN, "/w"), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
        let mut st = State::default();
        ticks(&h, &mut st, &[n]);
        let mut t = n;
        for k in 0..20u64 {
            t = n + (6 * k + 1) * MIN;
            ok_bash(&p, t, &format!("p{k}"), per, &format!("curl -s http://dev/status?t={k}"));
            ticks(&h, &mut st, &[t + MIN]);
        }
        assert_eq!(crate::agents::signals::hold_reason(agent(&st, "s1"), t + MIN), None, "{tag}: the soft episode is spent at {per} tokens per poll");
        assert_eq!(marker.exists(), pauses, "{tag}: {per} tokens per 6-minute poll (hard line {hard} per {polls} polls)");
    }
}

// ---- PR #472 round 5: full credit comes from a change in repo state, not from the command text -------------------------------

/// Run git in `w` with an isolated configuration (no system or user config).
fn git_in(w: &Path, args: &[&str]) {
    git_at(w, now0(), args);
}

/// [`git_in`] run at the scenario's time `at` (ms): the time the HEAD reflog records, which ties a commit to the call that made it.
fn git_at(w: &Path, at: u64, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .current_dir(w)
        .env("GIT_COMMITTER_DATE", format!("@{} +0000", at / 1000))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.email=t@example.invalid", "-c", "user.name=t", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
}

/// A scratch git repo at `w`: one tracked file (`tracked.txt`) committed, `ignored/` gitignored, `out/` present.
fn git_repo(w: &Path) {
    std::fs::create_dir_all(w.join("out")).unwrap();
    std::fs::create_dir_all(w.join("ignored")).unwrap();
    std::fs::write(w.join("tracked.txt"), "v0\n").unwrap();
    std::fs::write(w.join(".gitignore"), "ignored/\n").unwrap();
    git_in(w, &["init", "-q"]);
    git_in(w, &["add", "-A"]);
    git_in(w, &["commit", "-qm", "init"]);
}

/// Write `body` to `p` and set its modification time to `ms` (a transcript call at `ms` wrote it).
fn put(p: &Path, body: &str, ms: u64) {
    std::fs::write(p, body).unwrap();
    std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms)).unwrap();
}

/// A fresh agent working in a scratch git repo `h/w` (not yet burned).
fn fresh_in_repo(tag: &str) -> (PathBuf, PathBuf, PathBuf, State, u64) {
    let h = home(tag);
    let w = h.join("w");
    git_repo(&w);
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, &w.to_string_lossy()), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    (h, p, marker, st, n)
}

/// One Bash call of `c` at `t` that ended with success and printed `out`.
fn ok_bash_out(p: &Path, t: u64, k: &str, tin: u64, c: &str, out: &str) {
    append(p, &[tool(t, &format!("m{k}"), tin, k, "Bash", json!({"command": c})), result(t, k, out, false)]);
}

/// Spec (a): an unchanged `cargo test`, or a cached `cargo build`, repeated 20x at 6-minute intervals in a repo whose state never
/// changes earns HARD at most once and is paused.
#[test]
fn r5a_an_unchanged_test_or_cached_build_repeated_pauses_pr472r5() {
    for (tag, cmd, out) in [
        ("r5a-test", "cargo test", "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"),
        ("r5a-build", "cargo build", "    Finished `dev` profile [unoptimized] target(s) in 0.31s"),
    ] {
        let (h, p, marker, mut st, n) = fresh_in_repo(tag);
        let mut first = 0;
        let mut paused_at = None;
        for k in 0..20u64 {
            let t = n + (6 * k + 1) * MIN;
            ok_bash_out(&p, t, &format!("t{k}"), 700_000, cmd, out);
            ticks(&h, &mut st, &[t + MIN]);
            if k == 0 {
                first = agent(&st, "s1").progress;
            }
            if marker.exists() && paused_at.is_none() {
                paused_at = Some(k);
            }
        }
        assert_eq!(agent(&st, "s1").progress, first, "{tag}: a repeat with the repo unchanged earns nothing");
        assert!(paused_at.is_some() && marker.exists(), "{tag}: a 6-minute unchanged `{cmd}` loop is paused");
    }
}

/// Spec (b): `RUN_AT=<ts> npm run lint` repeated with a changing ts (a fresh command text each run) earns nothing new and pauses.
#[test]
fn r5b_a_check_with_a_changing_env_value_pauses_pr472r5() {
    let (h, p, marker, mut st, n) = fresh_in_repo("r5b");
    let mut first = 0;
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        ok_bash_out(&p, t, &format!("l{k}"), 700_000, &format!("RUN_AT={t} npm run lint"), "");
        ticks(&h, &mut st, &[t + MIN]);
        if k == 0 {
            first = agent(&st, "s1").progress;
        }
    }
    assert_eq!(agent(&st, "s1").progress, first, "a changing env value is no change in the repo");
    assert!(marker.exists(), "the lint loop is paused");
}

/// Spec (c): a loop `curl ... > /tmp/out-<ts>.json` (a fresh real file each run, under the temp dir and outside the repo) pauses, in a
/// repo and outside one.
#[test]
fn r5c_a_curl_to_a_fresh_tmp_file_each_run_pauses_pr472r5() {
    for repo in [true, false] {
        let tag = if repo { "r5c-repo" } else { "r5c-plain" };
        let (h, p, marker, mut st, n) = fresh_in_repo(tag);
        if !repo {
            std::fs::remove_dir_all(h.join("w/.git")).unwrap();
        }
        let tmp = crate::testtmp::child("ah-test-agents", format!("{tag}-out-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        for k in 0..20u64 {
            let t = n + (6 * k + 1) * MIN;
            let out = tmp.join(format!("out-{t}.json"));
            put(&out, "{}", t + 500);
            ok_bash_out(&p, t, &format!("c{k}"), 700_000, &format!("curl -s http://dev/status > {}", out.display()), "");
            ok_bash_out(&p, t + 1000, &format!("d{k}"), 10, "curl -s http://dev/status > /tmp/out-$(date +%s).json", "");
            ticks(&h, &mut st, &[t + MIN]);
        }
        assert_eq!(agent(&st, "s1").progress, 0, "{tag}: a temp-file write is no work");
        assert!(marker.exists(), "{tag}: the curl loop is paused");
    }
}

/// A fresh agent whose transcript cwd is `cwd` (not yet burned).
fn fresh_at(tag: &str, cwd: &str) -> (PathBuf, PathBuf, PathBuf, State, u64) {
    let h = home(tag);
    let n = now0();
    let p = sess(&h, "s1");
    let marker = h.join(".anti-hall").join("agent-tracker").join("breaker").join("s1.json");
    write(&p, &[prompt(n - 2 * MIN, cwd), asst(n - MIN, "m0", 1000, 10, json!([{"type": "text", "text": "start"}]), None)]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    (h, p, marker, st, n)
}

/// Round 6 (a): `cd /tmp && curl URL -o out-<ts>.json` from a repo: the output is a fresh real file under the temp dir, the cwd the
/// call cd-ed into; a probe loop of it pauses (the cwd never exempts a temp path).
#[test]
fn r6a_cd_tmp_curl_to_a_fresh_relative_output_pauses_pr472r6() {
    let (h, p, marker, mut st, n) = fresh_in_repo("r6a");
    let tag = std::process::id();
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        let name = format!("ah-r6a-{tag}-out-{t}.json");
        put(&Path::new("/tmp").join(&name), "{}", t + 500);
        ok_bash_out(&p, t, &format!("c{k}"), 700_000, &format!("cd /tmp && curl -s http://dev/status -o {name}"), "");
        ticks(&h, &mut st, &[t + MIN]);
        crate::discard::harmless(std::fs::remove_file(Path::new("/tmp").join(&name))); // keep: the probe file is disposable
    }
    assert_eq!(agent(&st, "s1").progress, 0, "a temp-dir output is no work");
    assert!(marker.exists(), "the cd /tmp curl loop is paused");
}

/// Round 6 (b): a relative `-o out.json` with the transcript cwd /tmp pauses too.
#[test]
fn r6b_relative_output_with_cwd_tmp_pauses_pr472r6() {
    let (h, p, marker, mut st, n) = fresh_at("r6b", "/tmp");
    let name = format!("ah-r6b-{}-out.json", std::process::id());
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        put(&Path::new("/tmp").join(&name), "{}", t + 500);
        ok_bash_out(&p, t, &format!("c{k}"), 700_000, &format!("curl -s http://dev/status -o {name}"), "");
        ticks(&h, &mut st, &[t + MIN]);
    }
    crate::discard::harmless(std::fs::remove_file(Path::new("/tmp").join(&name))); // keep: the probe file is disposable
    assert_eq!(agent(&st, "s1").progress, 0, "a temp-dir output is no work");
    assert!(marker.exists(), "the relative-output loop in /tmp is paused");
}

/// Spec (d), regression guard: Edit tool -> `cargo test` -> Edit tool -> `cargo test` on the SAME tracked file: every edit changes the
/// tree, so every passing test after it earns HARD and legit work is never paused.
#[test]
fn r5d_edit_then_test_keeps_earning_hard_pr472r5() {
    let (h, p, marker, mut st, n) = fresh_in_repo("r5d");
    let f = h.join("w/tracked.txt");
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        put(&f, &format!("v{}\n", k + 1), t);
        append(
            &p,
            &[
                tool(t, &format!("me{k}"), 350_000, &format!("e{k}"), "Edit", json!({"file_path": f.to_string_lossy(), "old_string": "v", "new_string": "v"})),
                result(t, &format!("e{k}"), "ok", false),
            ],
        );
        ticks(&h, &mut st, &[t + 10_000]);
        let before = agent(&st, "s1").progress;
        ok_bash_out(
            &p,
            t + 20_000,
            &format!("t{k}"),
            350_000,
            "cargo test",
            "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
        );
        ticks(&h, &mut st, &[t + MIN]);
        assert!(agent(&st, "s1").progress > before, "test {k} after an edit earns HARD");
        assert!(!marker.exists(), "edit/test work is never paused (round {k})");
    }
}

/// Spec (e): a real shell write of a tracked file and of an untracked non-ignored file earns HARD once; the identical write repeated
/// with no content change earns none; a write that really changes the content again is work again; a gitignored write earns none.
#[test]
fn r5e_a_shell_write_earns_hard_only_when_it_changes_the_repo_pr472r5() {
    let (h, p, _marker, mut st, n) = fresh_in_repo("r5e");
    let w = h.join("w");
    let mut t = n + MIN;
    let mut step = |file: &str, body: &str, k: &str| -> u64 {
        t += 6 * MIN;
        put(&w.join(file), body, t + 500);
        let before = agent(&st, "s1").progress;
        ok_bash_out(&p, t, k, 10, &format!("printf '{}' > {file}", body.trim_end()), "");
        ticks(&h, &mut st, &[t + MIN]);
        agent(&st, "s1").progress - before
    };
    assert!(step("tracked.txt", "v1\n", "w1") > 0, "a tracked write that changes the file is HARD");
    assert_eq!(step("tracked.txt", "v1\n", "w2"), 0, "the identical write again is none");
    assert!(step("tracked.txt", "v2\n", "w3") > 0, "a write that changes the content again is work");
    assert!(step("out/new.txt", "n1\n", "w4") > 0, "an untracked non-ignored new file is HARD");
    assert_eq!(step("out/new.txt", "n1\n", "w5"), 0, "the identical untracked write again is none");
    assert_eq!(step("ignored/x.txt", "i1\n", "w6"), 0, "a gitignored write is none");
}

/// T-1208: one Bash call of `cmd` at `t` whose result came ten seconds later, `err` when it failed.
fn timed_bash(p: &Path, t: u64, k: &str, tin: u64, cmd: &str, out: &str, err: bool) {
    append(p, &[tool(t, &format!("m{k}"), tin, k, "Bash", json!({"command": cmd})), result(t + 10_000, k, out, err)]);
}

/// T-1208: a script that edits a file its command does not name earns HARD when the repository changed while it ran. One that only read
/// earns nothing, as the first call in a clean repository and beside changes that are not its own; neither does an unchanged rewrite, an
/// ignored or temp file, a file written after the result, a failed script, or a command that is no script.
#[test]
fn t1208_a_script_edit_is_an_outcome_only_when_the_repository_changed() {
    let (h, p, _marker, mut st, n) = fresh_in_repo("t1208-script");
    let w = h.join("w");
    let read = "python3 - <<'EOF'\nprint(open('tracked.txt').read())\nEOF";
    let edit = "python3 - <<'EOF'\nopen('tracked.txt', 'w').write('v')\nEOF";
    let tmp = crate::testtmp::child("ah-test-agents", format!("t1208-script-out-{}.txt", std::process::id()));
    std::fs::create_dir_all(tmp.parent().unwrap()).unwrap();
    let (there, tmp) = (format!("cd {} && node fix.js", w.display()), tmp.to_string_lossy().into_owned());
    let mut wrong = Vec::new();
    // command, the file written, its text, when it was written (ms after the call), whether the call failed, whether it is an outcome
    for (k, (cmd, file, text, at, failed, earns)) in [
        (read, "", "", 0, false, false),
        (edit, "tracked.txt", "v1", 5000i64, false, true),
        (read, "", "", 0, false, false),
        (edit, "tracked.txt", "v1", 5000, false, false),
        (read, "tracked.txt", "v2", -60_000, false, false),
        (read, "tracked.txt", "v3", 60_000, false, false),
        ("sed -i '' 's/a/b/' tracked.txt", "tracked.txt", "v4", 5000, false, true),
        ("sed -n '/a -i/p' tracked.txt", "tracked.txt", "v5", 5000, false, false),
        ("git apply fix.patch", "tracked.txt", "v6", 5000, false, true),
        (there.as_str(), "out/new.txt", "v7", 5000, false, true),
        (edit, "tracked.txt", "v8", 5000, true, false),
        (edit, "ignored/x.txt", "v9", 5000, false, false),
        (edit, tmp.as_str(), "v10", 5000, false, false),
        ("rg -n v tracked.txt", "tracked.txt", "v11", 5000, false, false),
    ]
    .into_iter()
    .enumerate()
    {
        let t = n + (6 * k as u64 + 7) * MIN;
        if !file.is_empty() {
            put(&w.join(file), text, t.saturating_add_signed(at));
        }
        let before = agent(&st, "s1").progress;
        timed_bash(&p, t, &format!("s{k}"), 10, cmd, "done", failed);
        ticks(&h, &mut st, &[t + 2 * MIN]);
        if (agent(&st, "s1").progress > before) != earns {
            wrong.push(format!("{k}: `{cmd}` writing {file:?} {} an outcome", if earns { "must be" } else { "is no" }));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A git that writes one line per run to `log` and then runs the real one, for this thread until the guard is dropped.
struct LoggedGit(PathBuf);

impl LoggedGit {
    fn new(h: &Path) -> LoggedGit {
        let (log, bin) = (h.join("git-runs.log"), h.join("logged-git.sh"));
        std::fs::write(&log, "").unwrap();
        std::fs::write(&bin, format!("#!/bin/sh\necho run >> '{}'\nexec git \"$@\"\n", log.display())).unwrap();
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        repo::GIT_OVERRIDE.with(|g| *g.borrow_mut() = Some((bin.to_string_lossy().into_owned(), 10_000)));
        LoggedGit(log)
    }
    fn runs(&self) -> usize {
        std::fs::read_to_string(&self.0).unwrap().lines().count()
    }
}

impl Drop for LoggedGit {
    fn drop(&mut self) {
        repo::GIT_OVERRIDE.with(|g| *g.borrow_mut() = None);
    }
}

/// T-1208: a guard's read of the rows starts no git for a script's result (it runs inside a hook and uses no outcome); the tick that comes
/// after it still finds the edit and counts it.
#[test]
fn t1208_a_guards_read_starts_no_git_for_a_script_and_the_tick_still_counts_it() {
    let (h, p, _marker, st, n) = fresh_in_repo("t1208-guard");
    let t = n + 7 * MIN;
    let e = env(&h, t + MIN);
    save_state(&e, &st);
    let before = agent(&st, "s1").progress;
    put(&h.join("w/tracked.txt"), "changed\n", t + 5000);
    timed_bash(&p, t, "g1", 10, "python3 fix.py", "done", false);
    let git = LoggedGit::new(&h);
    for _ in 0..2 {
        let rows = guard_rows(&e, "s1", "", "");
        assert_eq!(rows[0]["lastSeenMs"], json!(t + 10_000), "the result was read: {rows:?}");
    }
    assert_eq!(git.runs(), 0, "a hook's read starts no git");
    let mut st = load_state(&e);
    ticks(&h, &mut st, &[t + 2 * MIN]);
    assert!(git.runs() > 0);
    assert!(agent(&st, "s1").progress > before, "the tick counts the edit");
}

/// T-1208: in a checkout another running agent works in, a file that changed while a script ran may be the other's: the call is a soft
/// outcome, never a hard one, and a stuck script loop beside a working agent is paused. An agent that ended, one in another repository
/// (also one below this checkout) and the agent's own rows take nothing away; a write the command names stays hard.
#[test]
fn t1208_a_script_edit_beside_another_running_agent_is_at_most_soft() {
    let script = "python3 tools/step.py";
    // the place of the other agent below the scratch home, whether it is running, the command, whether it earns HARD
    for (k, (place, running, cmd, hard)) in [
        ("w", true, script, false),
        ("w/out", true, script, false),
        ("w", false, script, true),
        ("elsewhere", true, script, true),
        ("w/ignored/clone", true, script, true),
        ("w", true, "printf x > tracked.txt", true),
    ]
    .into_iter()
    .enumerate()
    {
        let (h, p, _marker, mut st, n) = fresh_in_repo(&format!("t1208-beside{k}"));
        if !place.starts_with("w") || place.ends_with("clone") {
            git_repo(&h.join(place));
        }
        let t = n + 7 * MIN;
        let mut lines = vec![prompt(t - 2 * MIN, &h.join(place).to_string_lossy())];
        lines.push(asst(t - MIN, "o1", 10, 10, json!([{"type": "text", "text": "on it"}]), if running { None } else { Some("end_turn") }));
        write(&sess(&h, "s2"), &lines);
        ticks(&h, &mut st, &[t - 1]);
        assert_eq!(signals::running(agent(&st, "s2")), running, "case {k}");
        let before = agent(&st, "s1").clone();
        put(&h.join("w/tracked.txt"), "changed\n", t + 5000);
        timed_bash(&p, t, "b1", 10, cmd, "done", false);
        ticks(&h, &mut st, &[t + MIN]);
        let after = agent(&st, "s1");
        assert_eq!(after.progress > before.progress, hard, "case {k}");
        assert_eq!(after.soft_ts.len() > before.soft_ts.len(), !hard, "case {k}: soft instead");
    }
    let (h, p, marker, mut st, n) = fresh_in_repo("t1208-stuck");
    let other = sess(&h, "s2");
    write(&other, &[prompt(n, &h.join("w").to_string_lossy())]);
    for k in 0..20u64 {
        let t = n + (6 * k + 1) * MIN;
        append(&other, &[asst(t, &format!("o{k}"), 10, 10, json!([{"type": "text", "text": "editing"}]), None)]);
        put(&h.join("w/tracked.txt"), &format!("round {k}\n"), t + 5000);
        timed_bash(&p, t, &format!("l{k}"), 700_000, script, "", false);
        ticks(&h, &mut st, &[t + MIN]);
    }
    assert!(marker.exists(), "the other agent's saves do not keep a stuck script loop going");
}

/// T-1208: a file in a tool's own state folder that changed while a script ran is no edit of the script.
#[test]
fn t1208_a_tool_state_file_is_no_script_edit() {
    let (h, p, _marker, mut st, n) = fresh_in_repo("t1208-state");
    for (k, dir) in defaults::raw("agent_tracker.repo_state").get("tool_dirs").unwrap().strings().into_iter().enumerate() {
        let t = n + (6 * k as u64 + 7) * MIN;
        std::fs::create_dir_all(h.join("w/out").join(dir)).unwrap();
        put(&h.join("w/out").join(dir).join("state.json"), "{}", t + 5000);
        let before = agent(&st, "s1").progress;
        timed_bash(&p, t, &format!("d{k}"), 10, "python3 look.py", "done", false);
        ticks(&h, &mut st, &[t + MIN]);
        assert_eq!(agent(&st, "s1").progress, before, "{dir}");
    }
}

/// T-1208: a read-only script repeated for two hours is paused like any other poll; one that changes a file each time never is.
#[test]
fn t1208_a_read_only_script_loop_is_paused_and_an_editing_one_is_not() {
    for edits in [false, true] {
        let (h, p, marker, mut st, n) = fresh_in_repo(if edits { "t1208-edits" } else { "t1208-reads" });
        for k in 0..20u64 {
            let t = n + (6 * k + 1) * MIN;
            if edits {
                put(&h.join("w/tracked.txt"), &format!("round {k}\n"), t + 5000);
            }
            timed_bash(&p, t, &format!("l{k}"), 700_000, "python3 tools/step.py", "", false);
            ticks(&h, &mut st, &[t + MIN]);
            assert!(!(edits && marker.exists()), "an editing script is work (round {k})");
        }
        assert_eq!(agent(&st, "s1").progress > 0, edits);
        assert_eq!(marker.exists(), !edits, "edits: {edits}");
    }
}

/// T-1208: a test wrapper script is a passed test run when its output holds a runner's summary line. Without one, with a failure in it,
/// repeated on an unchanged repository, moved to the background halfway, or for a printed old log it is none.
#[test]
fn t1208_a_test_wrapper_counts_when_its_output_holds_a_runners_pass_line() {
    let (h, p, _marker, mut st, n) = fresh_in_repo("t1208-wrapper");
    let cargo = "running 5 tests\ntest result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s";
    let moved = format!("{cargo}\n{}", moved_text("bgw"));
    let mut wrong = Vec::new();
    // command, its output, whether the repository changed before it, whether it is a passed run
    for (k, (cmd, out, change, earns)) in [
        ("bash t.sh", cargo, true, true),
        ("bash t.sh", cargo, false, false),
        ("./scripts/run-tests.sh", "==== 12 passed, 1 skipped in 0.42s ====", true, true),
        ("nice sh ci/test_all.sh", "Tests:       1 skipped, 12 passed, 13 total", true, true),
        ("python3 tools/suite.py", "12 passed in 0.42s", true, true),
        ("node tests/run.test.js", "\u{2139} tests 7\n\u{2139} pass 7\n\u{2139} fail 0", true, true),
        ("bash unit-test.sh", "ok  \texample.com/pkg\t0.012s", true, true),
        ("bash nextest-suite.sh", "     Summary [   0.420s] 12 tests run: 12 passed, 0 skipped", true, true),
        ("bash widget.spec.sh", "00:03 +12: All tests passed!", true, true),
        ("cat old-test.log", cargo, true, false),
        ("tail -5 test.log", cargo, true, false),
        ("bash latest.sh", cargo, true, false),
        ("test -f old.log", cargo, true, false),
        ("bash t.sh", "ok", true, false),
        ("bash t.sh", "the notes say 12 passed", true, false),
        ("bash t.sh", "test result: ok. 0 passed; 0 failed", true, false),
        ("bash t.sh", "Tests:       2 failed, 12 passed, 14 total", true, false),
        ("bash t.sh", "test result: ok. 5 passed; 0 failed\ntest result: FAILED. 1 passed; 2 failed", true, false),
        ("bash t.sh", moved.as_str(), true, false),
    ]
    .into_iter()
    .enumerate()
    {
        let t = n + (6 * k as u64 + 7) * MIN;
        if change {
            // well before the call, so the change is not the script's own
            put(&h.join("w/tracked.txt"), &format!("change {k}\n"), t - MIN);
        }
        let before = agent(&st, "s1").tests_pass;
        let progress = agent(&st, "s1").progress;
        timed_bash(&p, t, &format!("w{k}"), 10, cmd, out, false);
        ticks(&h, &mut st, &[t + 2 * MIN]);
        let a = agent(&st, "s1");
        if (a.progress > progress) != earns || (earns && a.tests_pass == before) {
            wrong.push(format!("{k}: `{cmd}` {} a passed run: {out}", if earns { "must be" } else { "is no" }));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// T-1208: a wrapper in flight holds no pause off by its name alone, unlike a runner the tracker knows.
#[test]
fn t1208_a_test_wrappers_name_alone_holds_no_pause_off() {
    let (h, p, marker, mut st, n) = burned("t1208-name");
    append(&p, &[tool(n + 21 * MIN, "m2", 10, "u2", "Bash", json!({"command": "bash run-tests.sh"}))]);
    ticks(&h, &mut st, &[n + 22 * MIN]);
    assert!(marker.exists());
}

/// Spec (f): git missing, or git hanging past agent_tracker.repo_state.timeout_ms, falls back to the verified-write rule: a fresh write
/// still earns HARD once, an edit re-arms a passing test, an unchanged repeat earns none, every call stays bounded (no wedge).
#[test]
fn r5f_git_unavailable_or_timing_out_falls_back_to_the_verified_write_rule_pr472r5() {
    let hang = crate::testtmp::child("ah-test-agents", format!("r5f-hang-git-{}.sh", std::process::id()));
    std::fs::create_dir_all(hang.parent().unwrap()).unwrap();
    std::fs::write(&hang, "#!/bin/sh\nsleep 5\n").unwrap();
    std::fs::set_permissions(&hang, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    for (tag, git, ms) in [("r5f-missing", "/nonexistent/ah-no-git".to_string(), 2000), ("r5f-hang", hang.to_string_lossy().into_owned(), 200)] {
        let (h, p, marker, mut st, n) = fresh_in_repo(tag);
        repo::GIT_OVERRIDE.with(|g| *g.borrow_mut() = Some((git, ms)));
        let began = std::time::Instant::now();
        let w = h.join("w");
        let t = n + MIN;
        put(&w.join("out/f.txt"), "x", t + 500);
        ok_bash_out(&p, t, "w1", 10, "printf x > out/f.txt", "");
        ticks(&h, &mut st, &[t + MIN]);
        let p1 = agent(&st, "s1").progress;
        assert!(p1 > 0, "{tag}: a verified write earns HARD without git");
        put(&w.join("out/f.txt"), "x", t + 2 * MIN);
        ok_bash_out(&p, t + 2 * MIN - 500, "w2", 10, "printf x > out/f.txt", "");
        ticks(&h, &mut st, &[t + 3 * MIN]);
        assert_eq!(agent(&st, "s1").progress, p1, "{tag}: the same file written again earns none");
        for k in 0..3u64 {
            let tk = t + (6 * k + 4) * MIN;
            let f = w.join("tracked.txt").to_string_lossy().into_owned();
            append(
                &p,
                &[
                    tool(tk, &format!("me{k}"), 10, &format!("e{k}"), "Edit", json!({"file_path": f, "old_string": "v", "new_string": "v"})),
                    result(tk, &format!("e{k}"), "ok", false),
                ],
            );
            ticks(&h, &mut st, &[tk + 10_000]);
            let before = agent(&st, "s1").progress;
            ok_bash_out(
                &p,
                tk + 20_000,
                &format!("t{k}"),
                10,
                "cargo test",
                "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
            );
            ok_bash_out(
                &p,
                tk + 30_000,
                &format!("u{k}"),
                10,
                "cargo test",
                "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s",
            );
            ticks(&h, &mut st, &[tk + MIN]);
            assert_eq!(agent(&st, "s1").progress, before + weight("test"), "{tag}: an edit re-arms one test credit, the repeat earns none ({k})");
        }
        assert!(!marker.exists(), "{tag}: legit work is not paused without git");
        assert!(began.elapsed() < std::time::Duration::from_secs(30), "{tag}: every git read is bounded by the timeout");
        repo::GIT_OVERRIDE.with(|g| *g.borrow_mut() = None);
    }
}

/// GH #484 T5/T6: a child whose nudge reaches `agent_nudge.runtime_escalation.after_reminders` reminders without finishing or being stopped
/// is escalated once (counted), and the open escalation is published for the Stop check; a finished child leaves the file.
#[test]
fn repeated_nudges_escalate_a_still_running_child_once() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt-escalate");
    drained();
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&nudge_env(&h, n + MIN, &[]), &mut st);
    append(&child, &spend);
    tick(&nudge_env(&h, n + 18 * MIN, &[]), &mut st);
    let esc = || crate::metrics::bumped_on_this_thread("runtime_escalations", &[]);
    assert_eq!(esc(), 0, "one nudge is not an escalation");
    for m in [34, 50, 66, 82, 98] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
    }
    assert!(st.nudges.get("abc").map_or(0, |x| x.reminders) >= 3, "the reminders went out");
    assert_eq!(esc(), 1, "counted once, however many reminders follow");
    let f = h.join(".anti-hall/agent-tracker/runtime-escalations.json");
    let body = std::fs::read_to_string(&f).unwrap_or_default();
    assert!(body.contains("\"reminders\""), "the open escalation is published for the Stop check: {body}");
}

/// #430: while a recorded snooze holds a runtime-escalated child, the loop does not publish it for the Stop check; once the hold
/// ends, the row is published again.
#[test]
fn issue_430_a_snoozed_escalation_is_not_published_until_the_hold_ends() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt-escalate-snooze");
    drained();
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&nudge_env(&h, n + MIN, &[]), &mut st);
    append(&child, &spend);
    for m in [18, 34, 50, 66, 82, 98] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
    }
    assert!(st.nudges.get("abc").is_some_and(|x| x.runtime_escalated), "the loop escalated the child");
    let published = |e: &Env| rt_escalation_rows(e).iter().any(|r| r["child"] == "abc");
    assert!(published(&nudge_env(&h, n + 98 * MIN, &[])), "the open escalation is published before the answer");
    st.agents.get_mut("abc").expect("tracked").progress += 1; // progress since the nudge, so the snooze is not refused
    let e = nudge_env(&h, n + 99 * MIN, &[]);
    answer_snooze_reason(&e, 30, "waiting on a long build");
    tick(&e, &mut st);
    let nd = st.nudges.get("abc").expect("still open");
    assert_eq!(nd.snooze_until, e.now_ms + 30 * MIN, "the snooze stands from the answer");
    assert!(!published(&e), "a held escalation is not published while the hold runs");
    let after = nudge_env(&h, e.now_ms + 31 * MIN, &[]);
    tick(&after, &mut st);
    assert!(published(&after), "the escalation is published again once the hold ends");
}

/// Drive the nudge loop until child `abc` of session `parent` is runtime-escalated, so the escalation file is the one the loop wrote.
fn escalated_home(tag: &str) -> PathBuf {
    let (h, n, child) = nudge_home(tag);
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick(&nudge_env(&h, n + MIN, &[]), &mut st);
    append(&child, &spend);
    for m in [18, 34, 50, 66, 82, 98] {
        tick(&nudge_env(&h, n + m * MIN, &[]), &mut st);
    }
    assert!(st.nudges.get("abc").is_some_and(|x| x.runtime_escalated), "the loop escalated the child");
    h
}

/// One coordinator Stop of session `parent` through the silent-agent check: its stdout ('' when it said nothing).
fn rt_stop(h: &Path) -> String {
    let p = json!({"hook_event_name": "Stop", "tool_name": "", "session_id": "parent", "cwd": h, "transcript_path": sess(h, "parent")});
    let env = RequestEnv::from_pairs([("HOME", h.to_str().unwrap())]);
    match crate::script::run_forced("silent-agent-nudge", &p, &json!({}), "Stop", &env) {
        Some(Some(crate::checks::Verdict::Exact(x))) => x.out,
        _ => String::new(),
    }
}

/// GH #484 T5: the escalation the nudge loop published blocks the coordinator's Stop once (rt_stop_cap 1), naming the child; the
/// next Stop passes.
#[test]
fn a_generated_runtime_escalation_blocks_one_stop_then_passes() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = escalated_home("rt-stop");
    let first = rt_stop(&h);
    assert!(first.contains("\"decision\":\"block\""), "the open escalation blocks once: {first}");
    assert!(!rt_stop(&h).contains("decision"), "capped: the second Stop passes");
}

/// GH #494 P2: when the block count cannot be recorded (the state file's path is a directory, so every write fails), the Stop is
/// never blocked: an unrecorded block could repeat past the cap. The failure is counted.
#[test]
fn an_unrecordable_escalation_stop_never_blocks() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = escalated_home("rt-nowrite");
    let rel = format!("{}/{}/{}", defaults::text("paths.base_dir"), defaults::text("paths.state_dir"), defaults::text("silent_nudge.rt_state_file"));
    std::fs::create_dir_all(h.join(rel)).unwrap();
    drained();
    let blocks = (0..3).filter(|_| rt_stop(&h).contains("decision")).count();
    assert_eq!(blocks, 0, "a failed write gives no block");
    assert!(drained().counter("runtime_escalation_stop_unrecorded", &[]) >= 1, "the failed write is counted");
}

/// GH #494: a child's launch type is the meta's explicit type when it names one; the Codex-rescue type is inferred only when none is named.
#[test]
fn launch_type_prefers_explicit_metadata_over_the_codex_rescue_inference() {
    let h = home("launchtype");
    let dir = h.join(".claude/projects/p/parent/subagents");
    std::fs::create_dir_all(&dir).unwrap();
    for (meta, rescue, want) in [
        (json!({"agentType": "general-purpose", "toolUseId": "toolu_1"}), true, "general-purpose"),
        (json!({"toolUseId": "toolu_2"}), true, "codex:codex-rescue"),
        (json!({"agentType": "codex:codex-rescue"}), false, "codex:codex-rescue"),
    ] {
        let path = dir.join(format!("agent-lt{want}{rescue}.jsonl").replace(':', "_"));
        std::fs::write(&path, "").unwrap();
        std::fs::write(facts::meta_path(&path.to_string_lossy()), meta.to_string()).unwrap();
        let a =
            Agent { id: "lt".into(), kind: kind_name("subagent").into(), path: path.to_string_lossy().to_string(), codex_rescue: rescue, ..Agent::default() };
        assert_eq!(launch_of(&a).1, want, "{meta}");
    }
}

// ---- nudge signals: stalled (GH #518), idle wake (GH #515), parallelism (GH #517) ----------------------------------------------

fn sub_path(h: &Path, parent: &str) -> PathBuf {
    h.join(format!(".claude/projects/p/{parent}/subagents/agent-w1.jsonl"))
}

/// A subagent of `parent` that said two progress lines and ran one answered tool call `last_min` minutes ago, its turn still open.
fn running_sub(h: &Path, parent: &str, n: u64, last_min: u64) {
    write(
        &sub_path(h, parent),
        &[
            prompt(n - 40 * MIN, "/w"),
            asst(n - 30 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "step one: reading the code"}]), None),
            asst(n - 20 * MIN, "s2", 5, 5, json!([{"type": "text", "text": "step two: building the gate"}]), None),
            tool(n - last_min * MIN, "s3", 5, "t1", "Read", json!({"file_path": "/w/a"})),
            result(n - last_min * MIN + 1000, "t1", "ok", false),
        ],
    );
    std::fs::write(h.join(format!(".claude/projects/p/{parent}/subagents/agent-w1.meta.json")), r#"{"description":"gate worker"}"#).unwrap();
}

fn main_session(h: &Path, sid: &str, n: u64, idle_min: u64, reply: &str) {
    register(h, std::process::id(), sid, "idle", n);
    write(&sess(h, sid), &[prompt(n - 90 * MIN, "/w"), asst(n - idle_min * MIN, "p1", 5, 5, json!([{"type": "text", "text": reply}]), Some("end_turn"))]);
}

/// A task of the session's list at the layout Claude Code really writes: `~/.claude/tasks/session-<first 8 of the session id>/`.
fn task_file(h: &Path, sid: &str, t: Value) {
    let sid8: String = sid.chars().take(8).collect();
    task_file_in(h, &format!("session-{sid8}"), t);
}

/// A task in the list directory `dir` (a named list when the session ran with `CLAUDE_CODE_TASK_LIST_ID`).
fn task_file_in(h: &Path, dir: &str, t: Value) {
    let d = h.join(".claude/tasks").join(dir);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(format!("{}.json", t["id"].as_str().unwrap())), t.to_string()).unwrap();
}

#[test]
fn a_running_subagent_with_no_observable_change_is_stalled_naming_its_age_and_last_two_progress_lines() {
    let h = home("stalled");
    let n = now0();
    main_session(&h, "parent", n, 1, "waiting");
    running_sub(&h, "parent", n, 2);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(!agent(&st, "w1").flags.contains_key("stalled"), "a fresh sample is no stall");
    ticks(&h, &mut st, &[n + 16 * MIN, n + 17 * MIN]);
    let a = agent(&st, "w1");
    assert!(a.flags.contains_key("stalled") && !a.flags.contains_key("hung"), "flags={:?}", a.flags.keys().collect::<Vec<_>>());
    let q: Vec<Value> = queue(&h, "parent").into_iter().filter(|r| r["signal"] == "stalled").collect();
    assert_eq!(q.len(), 1, "{q:?}");
    let t = q[0]["text"].as_str().unwrap();
    assert!(t.contains("is STALLED") && t.contains("step one: reading the code") && t.contains("step two: building the gate") && t.contains("running "), "{t}");
    assert_eq!(wake_rows(&h, "parent").iter().filter(|r| r["text"].as_str().unwrap_or("").contains("is STALLED")).count(), 1, "the coordinator is woken");
}

#[test]
fn a_subagent_that_keeps_working_is_never_stalled_and_the_off_switch_holds_it() {
    let h = home("not-stalled");
    let n = now0();
    main_session(&h, "parent", n, 1, "waiting");
    running_sub(&h, "parent", n, 2);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    append(&sub_path(&h, "parent"), &[tool(n + 10 * MIN, "s4", 5, "t2", "Bash", json!({"command": "ls"})), result(n + 10 * MIN + 500, "t2", "ok", false)]);
    ticks(&h, &mut st, &[n + 16 * MIN, n + 17 * MIN]);
    assert!(!agent(&st, "w1").flags.contains_key("stalled"), "a new tool call is a change");
    let h2 = home("stall-off");
    main_session(&h2, "parent", n, 1, "waiting");
    running_sub(&h2, "parent", n, 2);
    let mut st2 = State::default();
    for at in [n, n + 16 * MIN, n + 17 * MIN] {
        let mut off = env(&h2, at);
        off.settings.env.insert("ANTIHALL_NUDGES_STALL".into(), "false".into()); // forced off: the shipped default is on
        tick(&off, &mut st2);
    }
    assert!(!agent(&st2, "w1").flags.contains_key("stalled"), "nudges.stall off holds the signal");
}

#[test]
fn an_idle_session_with_open_unblocked_tasks_and_no_agent_gets_a_wake_row_that_reaches_it() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    let h = home("idle-wake");
    let n = now0();
    main_session(&h, "s1", n, 15, "done for now");
    task_file(&h, "s1", json!({"id": "1", "subject": "Port the gauge", "status": "pending", "owner": "", "blockedBy": []}));
    task_file(&h, "s1", json!({"id": "2", "subject": "Ship the gauge", "status": "pending", "owner": "", "blockedBy": ["1"]}));
    task_file(&h, "s1", json!({"id": "3", "subject": "Old work", "status": "completed", "owner": "", "blockedBy": []}));
    let (seen, stop) = (Arc::new(Mutex::new(Vec::<String>::new())), Arc::new(AtomicBool::new(false)));
    let t = {
        let (seen, stop, e2) = (Arc::clone(&seen), Arc::clone(&stop), env(&h, n));
        std::thread::spawn(move || {
            wake::pump(&e2, "s1", std::time::Duration::from_millis(20), &mut |l| seen.lock().unwrap().push(l.to_string()), &|| stop.load(Ordering::Relaxed))
        })
    };
    wait_armed(&env(&h, n), "s1"); // the pump starts its offset at the feed's current length: tick only once it is armed
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let rows = wake_rows(&h, "s1");
    assert_eq!(rows.len(), 1, "{rows:?}");
    let text = rows[0]["text"].as_str().unwrap();
    assert!(text.contains("1 open unblocked task(s)") && text.contains("Port the gauge") && !text.contains("Ship the gauge"), "{text}");
    for _ in 0..200 {
        if seen.lock().unwrap().iter().any(|l| l.contains("Port the gauge")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);
    t.join().unwrap();
    assert!(seen.lock().unwrap().iter().any(|l| l.contains("Port the gauge")), "the wake-watch delivers it: {:?}", seen.lock().unwrap());
    let h2 = home("idle-wake-agent");
    main_session(&h2, "s1", n, 15, "done for now");
    task_file(&h2, "s1", json!({"id": "1", "subject": "Port the gauge", "status": "pending", "owner": "", "blockedBy": []}));
    running_sub(&h2, "s1", n, 1);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n, n + MIN]);
    assert!(wake_rows(&h2, "s1").iter().all(|r| !r["text"].as_str().unwrap_or("").contains("open unblocked")), "an agent runs: no idle wake");
}

#[test]
fn an_idle_teammate_claiming_running_work_with_nothing_running_wakes_the_coordinator() {
    let n = now0();
    for (tag, line, want) in [("claim", "The gate is still running in the background, I will report.", true), ("no-claim", "All done, report sent.", false)] {
        let h = home(tag);
        main_session(&h, "parent", n, 1, "waiting");
        write(
            &sub_path(&h, "parent"),
            &[
                prompt(n - 30 * MIN, "/w"),
                tool(n - 20 * MIN, "s1", 5, "t1", "Read", json!({"file_path": "/w/a"})),
                result(n - 20 * MIN + 500, "t1", "ok", false),
                asst(n - 10 * MIN, "s2", 5, 5, json!([{"type": "text", "text": line}]), Some("end_turn")),
            ],
        );
        let mut st = State::default();
        ticks(&h, &mut st, &[n, n + MIN]);
        let q: Vec<Value> = queue(&h, "parent").into_iter().filter(|r| r["signal"] == "false_claim").collect();
        assert_eq!(q.len(), usize::from(want), "{tag}: {q:?}");
        if want {
            assert!(q[0]["text"].as_str().unwrap().contains("claims running work but nothing is running"), "{q:?}");
        }
    }
}

#[test]
fn an_idle_coordinator_under_the_cap_with_reply_gaps_not_in_the_task_list_is_told_to_dispatch_in_parallel() {
    let h = home("parallel");
    let n = now0();
    main_session(&h, "s1", n, 5, "Status.\nKnown gaps:\n- wire the codex port\n- add the docs page\nThat is all.");
    task_file(&h, "s1", json!({"id": "1", "subject": "Add the docs page", "status": "in_progress", "owner": "w1", "blockedBy": []}));
    running_sub(&h, "s1", n, 1);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let q: Vec<Value> = queue(&h, "s1").into_iter().filter(|r| r["signal"] == "underparallel").collect();
    assert_eq!(q.len(), 1, "{:?}", queue(&h, "s1"));
    let t = q[0]["text"].as_str().unwrap();
    assert!(t.contains("wire the codex port") && !t.contains("add the docs page") && t.contains("only 1 agent(s) running") && t.contains("in parallel"), "{t}");
}

/// Items set aside (parked, deferred, waiting for the owner) are no work to dispatch, from the reply or from the task list; work that
/// only mentions such a word still counts.
#[test]
fn set_aside_items_are_not_offered_for_parallel_dispatch() {
    let n = now0();
    let run = |tag: &str, reply: &str, subject: &str| {
        let h = home(tag);
        main_session(&h, "s1", n, 5, reply);
        if !subject.is_empty() {
            task_file(&h, "s1", json!({"id": "1", "subject": subject, "status": "pending", "owner": "", "blockedBy": []}));
        }
        running_sub(&h, "s1", n, 1);
        let mut st = State::default();
        ticks(&h, &mut st, &[n, n + MIN]);
        queue(&h, "s1").into_iter().filter(|r| r["signal"] == "underparallel").filter_map(|r| r["text"].as_str().map(str::to_string)).collect::<Vec<_>>()
    };
    for (i, item) in [
        "Parked: the codex port",
        "**Deferred** - the codex port",
        "the codex port (parked until the demo)",
        "the codex port: on hold",
        "the codex port is deferred",
        "the codex port, waiting for the owner",
        "the codex port waits: needs your approval",
        "the codex port for the next session",
    ]
    .iter()
    .enumerate()
    {
        assert!(run(&format!("aside-{i}"), &format!("Still open:\n- {item}"), "").is_empty(), "{item}");
    }
    assert!(run("aside-head", "Still open (your call):\n- the codex port", "").is_empty(), "a set-aside heading opens no list");
    for (i, head) in ["Still open, and I recommend yes:", "Both yeses are still open:", "Still open, your decisions:"].iter().enumerate() {
        assert!(run(&format!("aside-ask-{i}"), &format!("{head}\n1. Reset the old devices."), "").is_empty(), "{head}");
    }
    assert!(run("aside-task", "done", "Parked: the codex port").is_empty(), "a parked task");
    for (i, item) in ["port the deferred hook events", "drop the parked-workspace sweep", "show the owner name in the roster"].iter().enumerate() {
        let q = run(&format!("live-{i}"), &format!("Still open:\n- Parked: something else\n- {item}"), "");
        assert_eq!(q.len(), 1, "{item}");
        assert!(q[0].contains(item) && !q[0].contains("something else"), "{q:?}");
    }
    assert_eq!(run("live-task", "done", "Port the deferred hook events").len(), 1, "a task about deferred things still counts");
}

/// T-1189: a gap line that opens with the number of a listed task is about that task, whatever its words; another number, or one that
/// only starts alike, is still offered.
#[test]
fn a_gap_line_opening_with_a_listed_task_number_is_not_offered_for_dispatch() {
    let n = now0();
    let run = |tag: &str, reply: &str| {
        let h = home(tag);
        main_session(&h, "s1", n, 5, reply);
        task_file(
            &h,
            "s1",
            json!({"id": "1", "subject": "T-409 [P1] port the hook", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "owner approval of the release"}}),
        );
        running_sub(&h, "s1", n, 1);
        let mut st = State::default();
        ticks(&h, &mut st, &[n, n + MIN]);
        queue(&h, "s1").into_iter().filter(|r| r["signal"] == "underparallel").filter_map(|r| r["text"].as_str().map(str::to_string)).collect::<Vec<_>>()
    };
    assert!(run("numbered", "Still open:\n- **T-409** waits for the review lane").is_empty());
    let q = run("other-number", "Still open:\n- T-409 waits for the review lane\n- T-40 write the notes");
    assert_eq!(q.len(), 1, "{q:?}");
    assert!(q[0].contains("T-40 write the notes") && !q[0].contains("review lane"), "{q:?}");
}

/// T-385: an armed Monitor is no work in progress for the underparallel reminder (a lead told to keep a wake cron or Monitor would never
/// hear it otherwise); a running background job still is, and leaves the lead alone.
#[test]
fn an_armed_monitor_does_not_silence_the_parallel_reminder_but_a_running_background_job_does() {
    let n = now0();
    let reply = "Status.\nKnown gaps:\n- wire the codex port\n- add the docs page\nThat is all.";
    let run = |tag: &str, extra: Vec<String>| {
        let h = home(tag);
        register(&h, std::process::id(), "s1", "idle", n);
        let mut l = vec![prompt(n - 90 * MIN, "/w")];
        l.extend(extra);
        l.push(asst(n - 5 * MIN, "p1", 5, 5, json!([{"type": "text", "text": reply}]), Some("end_turn")));
        write(&sess(&h, "s1"), &l);
        let mut st = State::default();
        ticks(&h, &mut st, &[n, n + MIN]);
        queue(&h, "s1").into_iter().filter(|r| r["signal"] == "underparallel").count()
    };
    let mon = vec![
        tool(n - 8 * MIN, "mmon", 5, "mon", "Monitor", json!({"command": "tail -f x", "persistent": true})),
        result(n - 8 * MIN + 500, "mon", "started", false),
    ];
    assert_eq!(run("up-monitor", mon), 1, "an armed Monitor is not work in progress");
    let bg = vec![
        tool(n - 8 * MIN, "mbg", 5, "bg", "Bash", json!({"command": "cargo build", "run_in_background": true, "background": true})),
        result(n - 8 * MIN + 500, "bg", "Command running in background with ID: bg1", false),
    ];
    assert_eq!(run("up-bg", bg), 0, "a running background job leaves the lead alone");
}

// ---- task-list compliance (GH #958) ----

const SID: &str = "a1b2c3d4-0000-4000-8000-000000000001";

/// `count` answered Read calls from `from` on, a minute apart.
fn reads(from: u64, count: u64, tag: &str) -> Vec<String> {
    (0..count)
        .flat_map(|i| {
            let id = format!("{tag}{i}");
            [
                tool(from + i * 1000, &format!("m{id}"), 5, &id, "Read", json!({"file_path": format!("/w/{id}")})),
                result(from + i * 1000 + 500, &id, "ok", false),
            ]
        })
        .collect()
}

fn task_create(ts: u64, tag: &str) -> Vec<String> {
    vec![
        tool(ts, &format!("m{tag}"), 5, tag, "TaskCreate", json!({"subject": "Port the gauge"})),
        result(ts + 500, tag, "Task #1 created successfully: Port the gauge", false),
    ]
}

/// A busy main session whose transcript is `lines` after the owner's prompt.
fn working_session(h: &Path, n: u64, lines: Vec<String>) {
    register(h, std::process::id(), SID, "busy", n);
    let mut all = vec![prompt(n - 60 * MIN, "/w")];
    all.extend(lines);
    write(&sess(h, SID), &all);
}

fn compliance_rows(h: &Path, sig: &str) -> Vec<Value> {
    queue(h, SID).into_iter().filter(|r| r["signal"] == sig).collect()
}

#[test]
fn the_backlog_line_of_the_task_window_is_never_a_task_the_nudges_count() {
    // GH #982: `T-∞ Backlog: …` indexes the backlog store; it is not work, so no idle or dispatch nudge may name it
    let h = home("backlog-line");
    let e = env(&h, now0());
    task_file(&h, SID, json!({"id": "1", "subject": "T-1 [P0] Real work", "status": "pending", "owner": "", "blockedBy": []}));
    task_file(
        &h,
        SID,
        json!({"id": "2", "subject": "T-∞ Backlog: 3 more (1 P0, 2 P1) · next: T-7 [P0] x · run /anti-hall:tasks-reconcile", "status": "pending", "owner": "", "blockedBy": []}),
    );
    let ts = compliance::session_tasks(&e, SID);
    assert_eq!(ts.len(), 1, "only the real task is read");
    assert_eq!(ts[0].subject, "T-1 [P0] Real work");
}

#[test]
fn the_task_list_is_read_from_the_session_dir_a_named_list_and_a_pointer_not_the_uuid_dir() {
    let h = home("list-layout");
    let e = env(&h, now0());
    let t = |s: &str| json!({"id": "1", "subject": s, "status": "pending", "owner": "", "blockedBy": []});
    assert!(compliance::session_tasks(&e, SID).is_empty(), "no list on disk");
    task_file_in(&h, SID, t("full-id dir: the hook side's last candidate"));
    assert_eq!(compliance::session_tasks(&e, SID)[0].subject, "full-id dir: the hook side's last candidate");
    task_file(&h, SID, t("session dir"));
    // every store directory of the session is read and merged (9451a5b07): the same id with another subject is another task, and the
    // earlier name of `taskstate.store_dir_names` (the full id) sorts first
    let subjects: Vec<String> = compliance::session_tasks(&e, SID).into_iter().map(|t| t.subject).collect();
    assert_eq!(subjects, ["full-id dir: the hook side's last candidate", "session dir"], "both directories are read, merged");
    // the hook side saves the named list the session ran with; the tick reads that list instead
    task_file_in(&h, "named-list", t("named list"));
    let req = crate::reqenv::RequestEnv::from_pairs([("HOME", h.to_string_lossy().to_string()), ("CLAUDE_CODE_TASK_LIST_ID", "named-list".to_string())]);
    compliance::note_task_list(&req, &json!({"session_id": SID}));
    assert_eq!(compliance::session_tasks(&e, SID)[0].subject, "named list", "the named list wins");
    // a pointer file in the session dir moves the list one hop (a resumed session)
    let h2 = home("list-pointer");
    let e2 = env(&h2, now0());
    task_file(&h2, SID, t("own"));
    task_file_in(&h2, "shared", t("shared"));
    std::fs::write(h2.join(".claude/tasks/session-a1b2c3d4/.session-list"), "shared").unwrap();
    assert_eq!(compliance::session_tasks(&e2, SID)[0].subject, "shared");
}

#[test]
fn stale_list_fires_after_many_work_calls_with_no_task_call_and_stays_silent_on_a_fresh_list() {
    let n = now0();
    let h = home("stale-list");
    task_file(&h, SID, json!({"id": "1", "subject": "Port the gauge", "status": "pending", "owner": "", "blockedBy": []}));
    let mut lines = task_create(n - 40 * MIN, "tc");
    lines.extend(reads(n - 30 * MIN, 30, "r"));
    working_session(&h, n, lines);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    assert!(compliance_rows(&h, "stale_list").is_empty(), "confirm_ticks: one tick is not enough");
    ticks(&h, &mut st, &[n + MIN]);
    let q = compliance_rows(&h, "stale_list");
    assert_eq!(q.len(), 1, "{:?}", queue(&h, SID));
    let t = q[0]["text"].as_str().unwrap();
    assert!(t.contains("Do now:") && t.contains("30 work calls") && t.contains("Port the gauge"), "{t}");
    assert!(wake_rows(&h, SID).iter().any(|r| r["text"].as_str().unwrap_or("").contains("30 work calls")), "the tick alone writes the wake row");
    ticks(&h, &mut st, &[n + 2 * MIN, n + 3 * MIN]);
    assert_eq!(compliance_rows(&h, "stale_list").len(), 1, "the cooldown holds the repeat");
    // compliant: the list was updated in the last calls
    let h2 = home("stale-list-ok");
    task_file(&h2, SID, json!({"id": "1", "subject": "Port the gauge", "status": "pending", "owner": "", "blockedBy": []}));
    let mut ok = reads(n - 40 * MIN, 30, "r");
    ok.extend(task_create(n - 5 * MIN, "tc"));
    ok.extend(reads(n - 4 * MIN, 5, "q"));
    working_session(&h2, n, ok);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n, n + MIN, n + 2 * MIN]);
    assert!(!agent(&st2, SID).flags.contains_key("stale_list") && compliance_rows(&h2, "stale_list").is_empty());
}

#[test]
fn untracked_request_fires_after_a_prompt_with_many_calls_and_no_task_and_clears_when_a_task_is_made() {
    let n = now0();
    let h = home("untracked");
    working_session(&h, n, reads(n - 30 * MIN, 20, "r"));
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let q = compliance_rows(&h, "untracked_request");
    assert_eq!(q.len(), 1, "{:?}", queue(&h, SID));
    assert!(q[0]["text"].as_str().unwrap().contains("Do now:") && q[0]["text"].as_str().unwrap().contains("20 tool calls"), "{q:?}");
    // the session answers the nudge with a TaskCreate: the flag clears
    append(&sess(&h, SID), &task_create(n + 2 * MIN, "tc"));
    ticks(&h, &mut st, &[n + 3 * MIN]);
    assert!(!agent(&st, SID).flags.contains_key("untracked_request"), "a task call answers the prompt");
    // compliant: the task came first
    let h2 = home("untracked-ok");
    let mut ok = task_create(n - 40 * MIN, "tc");
    ok.extend(reads(n - 30 * MIN, 20, "r"));
    working_session(&h2, n, ok);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n, n + MIN, n + 2 * MIN]);
    assert!(compliance_rows(&h2, "untracked_request").is_empty() && !agent(&st2, SID).flags.contains_key("untracked_request"));
}

#[test]
fn inprogress_waiting_fires_with_nothing_running_and_stays_silent_under_lanes_a_background_job_or_a_monitor() {
    let n = now0();
    let task = json!({"id": "1", "subject": "Ship the gauge", "status": "in_progress", "owner": "", "blockedBy": []});
    let late = [n, n + 16 * MIN, n + 17 * MIN];
    let h = home("ipw");
    task_file(&h, SID, task.clone());
    working_session(&h, n, reads(n - 5 * MIN, 2, "r"));
    let mut st = State::default();
    ticks(&h, &mut st, &late[..2]);
    assert!(compliance_rows(&h, "inprogress_waiting").is_empty(), "the clock starts at the first tick that saw nothing on it");
    ticks(&h, &mut st, &late[2..]);
    let q = compliance_rows(&h, "inprogress_waiting");
    assert_eq!(q.len(), 1, "{:?}", queue(&h, SID));
    assert!(q[0]["text"].as_str().unwrap().contains("Ship the gauge") && q[0]["text"].as_str().unwrap().contains("no agent and no background job"), "{q:?}");
    assert!(!wake_rows(&h, SID).is_empty(), "an idle session is reached by the wake row");
    // lanes running
    let h1 = home("ipw-lanes");
    task_file(&h1, SID, task.clone());
    working_session(&h1, n, reads(n - 5 * MIN, 2, "r"));
    running_sub(&h1, SID, n + 16 * MIN, 1);
    let mut st1 = State::default();
    ticks(&h1, &mut st1, &late);
    assert!(compliance_rows(&h1, "inprogress_waiting").is_empty(), "a lane runs");
    // a background job
    let h2 = home("ipw-bg");
    task_file(&h2, SID, task.clone());
    let mut bg = reads(n - 5 * MIN, 2, "r");
    bg.push(tool(n - 2 * MIN, "mbg", 5, "bg", "Bash", json!({"command": "cargo build", "run_in_background": true, "background": true})));
    bg.push(result(n - 2 * MIN + 500, "bg", "Command running in background with ID: bg1", false));
    working_session(&h2, n, bg);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &late);
    assert!(compliance_rows(&h2, "inprogress_waiting").is_empty(), "a background job covers: {:?}", agent(&st2, SID).bg_ids);
    // a Monitor
    let h3 = home("ipw-monitor");
    task_file(&h3, SID, task);
    let mut mon = reads(n - 5 * MIN, 2, "r");
    mon.push(tool(n - 2 * MIN, "mmon", 5, "mon", "Monitor", json!({"command": "tail -f x", "persistent": true})));
    mon.push(result(n - 2 * MIN + 500, "mon", "started", false));
    working_session(&h3, n, mon);
    let mut st3 = State::default();
    ticks(&h3, &mut st3, &late);
    assert!(compliance_rows(&h3, "inprogress_waiting").is_empty(), "a Monitor covers");
}

/// A subagent is shown by its description; a task's owner may use the name its launch gave it, alone, annotated or in a list. Free text
/// naming no agent, or only part of a name, still leaves the task unattended.
#[test]
fn a_task_owned_by_a_running_agents_launch_name_is_not_unattended() {
    let n = now0();
    let run = |tag: &str, owner: &str| {
        let h = home(tag);
        task_file(&h, SID, json!({"id": "1", "subject": "Ship the gauge", "status": "in_progress", "owner": owner, "blockedBy": []}));
        working_session(&h, n, reads(n - 5 * MIN, 2, "r"));
        running_sub(&h, SID, n + 16 * MIN, 1);
        std::fs::write(h.join(format!(".claude/projects/p/{SID}/subagents/agent-w1.meta.json")), r#"{"description":"gate worker","name":"fixer-a"}"#).unwrap();
        let mut st = State::default();
        ticks(&h, &mut st, &[n, n + 16 * MIN, n + 17 * MIN]);
        assert_eq!((agent(&st, "w1").name.as_str(), agent(&st, "w1").alias.as_str()), ("gate worker", "fixer-a"));
        compliance_rows(&h, "inprogress_waiting").len()
    };
    for (i, owner) in ["fixer-a", "gate worker", "fixer-a (delta check)", "reader-b, fixer-a", "reader-b + fixer-a"].iter().enumerate() {
        assert_eq!(run(&format!("owner-named-{i}"), owner), 0, "{owner}");
    }
    for (i, owner) in ["4 fix workers", "fixer", "fixer-a2", "reader-b (with fixer-a)"].iter().enumerate() {
        assert_eq!(run(&format!("owner-unknown-{i}"), owner), 1, "{owner}");
    }
}

/// T-1189: a task owned by another Orca lane, named by its chat title or chat id, is attended while that lane works. A lane that is
/// idle (whatever the host's "busy" says) or closed, and a name nobody carries, leave it unattended.
#[test]
fn a_task_owned_by_a_working_orca_lane_is_not_unattended() {
    let n = now0();
    let late = [n, n + 16 * MIN, n + 17 * MIN];
    let text = |ts: u64, stop: Option<&str>| asst(ts, "l9", 5, 5, json!([{"type": "text", "text": "on it"}]), stop);
    let open = || vec![prompt(n - 10 * MIN, "/w"), text(n - 5 * MIN, None)];
    let ended = || vec![prompt(n - 10 * MIN, "/w"), text(n - 5 * MIN, Some("end_turn"))];
    let job = || {
        vec![
            prompt(n - 10 * MIN, "/w"),
            tool(n - 6 * MIN, "l1", 5, "bg", "Bash", json!({"command": "cargo build", "run_in_background": true})),
            result(n - 6 * MIN + 500, "bg", "Command running in background with ID: bg1", false),
            text(n - 5 * MIN, Some("end_turn")),
        ]
    };
    // `status`: the host's word for the lane, None when its process is gone
    let run_twin = |tag: &str, owner: &str, lines: Vec<String>, status: Option<&str>, twin: bool| {
        let h = home(tag);
        let store = h.join("Library/Application Support/orca");
        std::fs::create_dir_all(&store).unwrap();
        let store = store.join("agent-session-domain.db");
        let db = rusqlite::Connection::open(&store).unwrap();
        db.execute_batch(
            r#"CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, record_json TEXT NOT NULL, adopted_native_id TEXT);
            INSERT INTO agent_session_records VALUES ('chat-7', '{"conversationName":"Gauge lane, part 2"}', 'lane7'), ('chat-8', '{}', 'lane8');"#,
        )
        .unwrap();
        if twin {
            db.execute_batch(r#"INSERT INTO agent_session_records VALUES ('chat-9', '{"conversationName":"Gauge lane, part 2"}', 'lane9');"#).unwrap();
        }
        drop(db);
        task_file(&h, SID, json!({"id": "1", "subject": "Ship the gauge", "status": "in_progress", "owner": owner, "blockedBy": []}));
        working_session(&h, n, reads(n - 5 * MIN, 2, "r"));
        write(&sess(&h, "lane7"), &lines);
        if twin {
            write(&sess(&h, "lane9"), &ended());
            let pid = std::os::unix::process::parent_id();
            let rec = json!({"pid": pid, "sessionId": "lane9", "cwd": "/w", "startedAt": n, "status": "idle"});
            std::fs::write(h.join(".claude/sessions/twin.json"), rec.to_string()).unwrap();
        }
        if let Some(status) = status {
            // not register(): it names the file by pid, and this pid is the coordinator's
            let rec = json!({"pid": std::process::id(), "sessionId": "lane7", "cwd": "/w", "startedAt": n, "status": status});
            std::fs::write(h.join(".claude/sessions/other.json"), rec.to_string()).unwrap();
        }
        let mut st = State::default();
        ticks(&h, &mut st, &late);
        if status.is_some() && !twin {
            assert_eq!(agent(&st, "lane7").alias, "Gauge lane, part 2\nchat-7", "{tag}");
            std::fs::remove_file(&store).unwrap();
            ticks(&h, &mut st, &[n + 18 * MIN]);
            assert_eq!(agent(&st, "lane7").alias, "Gauge lane, part 2\nchat-7", "{tag}: a failed read keeps the names");
        }
        if twin {
            assert_eq!(agent(&st, "lane7").alias, "chat-7", "{tag}: a title two lanes carry names neither");
            assert_eq!(agent(&st, "lane9").alias, "chat-9", "{tag}");
        }
        compliance_rows(&h, "inprogress_waiting").len()
    };
    let run = |tag: &str, owner: &str, lines: Vec<String>, status: Option<&str>| run_twin(tag, owner, lines, status, false);
    let title = "Gauge lane, part 2";
    assert_eq!(run("orca-title", title, open(), Some("busy")), 0, "a working lane named by its title");
    assert_eq!(run("orca-chat", "chat-7", open(), Some("busy")), 0, "a working lane named by its chat id");
    assert_eq!(run("orca-open", title, open(), Some("idle")), 0, "its turn is open, whatever the host says");
    assert_eq!(run("orca-job", title, job(), Some("busy")), 0, "its background job runs");
    assert_eq!(run("orca-idle", title, ended(), Some("busy")), 1, "busy alone is no work");
    assert_eq!(run("orca-closed", title, open(), None), 1, "a closed lane");
    assert_eq!(run("orca-unknown", "Gauge lane", open(), Some("busy")), 1, "a name nobody carries");
    // review P2: a turn left open by a lane that went silent is stuck, not work
    let stuck = vec![prompt(n - 70 * MIN, "/w"), text(n - 60 * MIN, None)];
    assert_eq!(run("orca-stuck", title, stuck, Some("busy")), 1, "silent past owner_quiet_ms");
    assert_eq!(run_twin("orca-twin-title", title, open(), Some("busy"), true), 1, "a title two lanes carry");
    assert_eq!(run_twin("orca-twin-chat", "chat-7", open(), Some("busy"), true), 0, "the chat id still names one");
}

/// T-1189: a child that completed and was then sent a new message works again, so the task it owns by its launch name is attended.
#[test]
fn a_task_owned_by_a_child_a_message_resumed_is_not_unattended() {
    let n = now0();
    let run = |tag: &str, resumed: bool| {
        let h = home(tag);
        task_file(&h, SID, json!({"id": "1", "subject": "Ship the gauge", "status": "in_progress", "owner": "fixer-a", "blockedBy": []}));
        let mut lines = reads(n - 20 * MIN, 2, "r");
        lines.push(user_text(n - 10 * MIN, "<task-notification>\n<task-id>w1</task-id>\n<status>completed</status>\n</task-notification>"));
        working_session(&h, n, lines);
        running_sub(&h, SID, n, 11);
        std::fs::write(sub_path(&h, SID).with_file_name("agent-w1.meta.json"), r#"{"description":"gate worker","name":"fixer-a"}"#).unwrap();
        let mut st = State::default();
        ticks(&h, &mut st, &[n]);
        assert_eq!(signals::state_of(agent(&st, "w1")), "done", "the notice ended it");
        if resumed {
            append(
                &sub_path(&h, SID),
                &[
                    user_text(n + MIN, "one more thing"),
                    tool(n + 2 * MIN, "s4", 5, "t2", "Read", json!({"file_path": "/w/b"})),
                    result(n + 2 * MIN + 1000, "t2", "ok", false),
                ],
            );
        }
        ticks(&h, &mut st, &[n + 3 * MIN, n + 19 * MIN, n + 20 * MIN]);
        compliance_rows(&h, "inprogress_waiting").len()
    };
    assert_eq!(run("child-resumed", true), 0, "resumed by the message");
    assert_eq!(run("child-done", false), 1, "still finished");
}

/// An agent started again under the name of a finished one is at work: the task is not up for dispatch until that one ends too.
#[test]
fn a_running_agent_beats_a_finished_one_of_the_same_name() {
    let lead = Agent { id: "lead".into(), kind: kind_name("main").into(), ..Default::default() };
    let child = |id: &str, finished: bool| Agent {
        id: id.into(),
        kind: kind_name("subagent").into(),
        parent: "lead".into(),
        alias: "fixer-a".into(),
        running: !finished,
        finished,
        ..Default::default()
    };
    let mut st = State::default();
    st.agents.insert("old".into(), child("old", true));
    assert!(compliance::owner_done(&st, &lead, "fixer-a"), "only the finished one: nobody is on the task");
    st.agents.insert("new".into(), child("new", false));
    assert!(!compliance::owner_done(&st, &lead, "fixer-a"), "the second one runs");
}

#[test]
fn an_idle_workspace_primary_and_an_orphaned_in_progress_task_count_as_dispatchable() {
    let n = now0();
    let h = home("workspace-idle");
    task_file(&h, SID, json!({"id": "1", "subject": "Orphaned work", "status": "in_progress", "owner": "ghost", "blockedBy": []}));
    main_session(&h, SID, n, 15, "done for now");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    let q: Vec<Value> = queue(&h, SID).into_iter().filter(|r| r["signal"] == "idle_no_agents").collect();
    assert_eq!(q.len(), 1, "an in-progress task whose owner is not running is dispatchable: {:?}", queue(&h, SID));
    assert!(q[0]["text"].as_str().unwrap().contains("Orphaned work"));
    let mut ws = agent(&st, SID).clone();
    ws.kind = "workspace".into();
    ws.flags.clear();
    ws.last_sent.clear();
    ws.sent_log.clear();
    let mut st2 = State::default();
    st2.agents.insert(ws.id.clone(), ws);
    let e = env(&h, n + 2 * MIN);
    assert!(compliance::dispatchable(&compliance::session_tasks(&e, SID), &st2, &st2.agents[SID], e.now_ms).len() == 1);
}

/// A transcript is read after the tick takes its time, so a session writing right then has output newer than `seen`: it is working,
/// not stuck, and keeps its task. One silent past limits.owner_quiet_ms does not.
#[test]
fn a_session_writing_while_the_tick_reads_it_keeps_its_task() {
    let h = home("owner-ahead");
    let e = env(&h, now0());
    let quiet = lim("owner_quiet_ms");
    let dispatched = |last_output_ms: u64| {
        let mut st = State::default();
        let main = Agent { id: SID.into(), kind: "main".into(), ..Default::default() };
        let owner = Agent { id: "s2".into(), name: "w".into(), kind: "main".into(), running: true, seen: e.now_ms, last_output_ms, ..Default::default() };
        for a in [main, owner] {
            st.agents.insert(a.id.clone(), a);
        }
        let t = compliance::Task { id: "1".into(), subject: "Ship".into(), status: "in_progress".into(), owner: "w".into(), ..Default::default() };
        !compliance::dispatchable(&[t], &st, &st.agents[SID], e.now_ms).is_empty()
    };
    assert!(!dispatched(e.now_ms + 1000), "output newer than the tick's time");
    assert!(dispatched(e.now_ms - quiet - 1), "silent past the limit");
}

/// T-1170: an in-progress task owned by "main" (the session itself) is worked on while a child of the session runs. A finished agent as
/// owner, an unknown owner, a child that really carries the name, and "main" with nothing running stay reported.
#[test]
fn t1170_a_task_owned_by_the_session_itself_is_not_orphaned_while_its_children_run() {
    let h = home("owner-main");
    let e = env(&h, now0());
    let found = |owner: &str, kids: Vec<Agent>| {
        let mut st = State::default();
        let main = Agent { id: SID.into(), kind: "main".into(), ..Default::default() };
        for a in kids.into_iter().chain([main]) {
            st.agents.insert(a.id.clone(), a);
        }
        let t = compliance::Task { id: "1".into(), subject: "Ship".into(), status: "in_progress".into(), owner: owner.into(), ..Default::default() };
        !compliance::dispatchable(&[t], &st, &st.agents[SID], e.now_ms).is_empty()
    };
    let kid = |id: &str, name: &str, running: bool| {
        let mut a = agent_with(id, SID, &[]);
        (a.name, a.running) = (name.into(), running);
        a
    };
    for owner in ["main", "Main", "team-lead", ""] {
        assert!(!found(owner, vec![kid("k1", "builder", true)]), "a child runs: {owner:?}");
        assert!(found(owner, vec![kid("k1", "builder", false)]), "nothing runs: {owner:?}");
        assert!(found(owner, vec![]), "no child at all: {owner:?}");
    }
    assert!(found("ghost", vec![kid("k1", "builder", true)]), "an owner nobody knows");
    assert!(found("old", vec![kid("k1", "builder", true), kid("k2", "old", false)]), "a finished agent as owner");
    assert!(found("lead", vec![kid("k1", "builder", true), kid("k2", "lead", false)]), "a finished child that is really named lead");
    let mut other = kid("k1", "builder", true);
    other.parent = "another-session".into();
    assert!(found("main", vec![other]), "a child of another session covers nothing");
    crate::discard::harmless(std::fs::remove_dir_all(&h)); // keep: cleanup
}

// ---- the signals up now on one session's agents (the nudge ladder's fact check) ----

fn put_state(h: &Path, agents: Vec<Agent>, raw: Option<&str>) {
    let mut st = State::default();
    for a in agents {
        st.agents.insert(a.id.clone(), a);
    }
    let dir = h.join(".anti-hall/agent-tracker");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("state.json"), raw.map_or_else(|| serde_json::to_string(&st).unwrap(), str::to_string)).unwrap();
}

fn agent_with(id: &str, parent: &str, flags: &[&str]) -> Agent {
    let mut a = Agent { id: id.into(), parent: parent.into(), kind: "subagent".into(), ..Default::default() };
    for f in flags {
        a.flags.insert((*f).to_string(), Flag::default());
    }
    a
}

#[test]
fn live_flags_names_the_signals_up_on_the_session_and_its_descendants_only() {
    let h = home("live-flags");
    let mut gone = agent_with("g1", "s1", &["stalled"]);
    gone.gone = true;
    let mut finished = agent_with("f1", "s1", &["hung"]);
    finished.finished = true;
    let mut dead = agent_with("d1", "s1", &["looping"]);
    dead.dead = true;
    put_state(
        &h,
        vec![
            agent_with("w1", "s1", &["stalled"]),
            agent_with("w2", "w1", &["underparallel"]),  // a child of a child
            agent_with("x1", "other", &["false_claim"]), // another session's agent
            gone,
            finished,
            dead,
        ],
        None,
    );
    let flags = live_flags(&h, "s1", "").expect("readable");
    let by_agent: Vec<(&str, Vec<&str>)> = flags.iter().map(|(a, f)| (a.as_str(), f.iter().map(String::as_str).collect())).collect();
    assert_eq!(by_agent, vec![("w1", vec!["stalled"]), ("w2", vec!["underparallel"])], "each signal is listed under the agent it is up on: {flags:?}");
    let other = live_flags(&h, "other", "").unwrap();
    assert!(other.get("x1").is_some_and(|f| f.contains("false_claim")) && !other.contains_key("w1"));
    assert!(live_flags(&h, "nobody", "").unwrap().is_empty(), "a session with no agents has no signals up");
}

#[test]
fn live_flags_finds_the_session_by_its_transcript_and_says_nothing_it_cannot_read() {
    let h = home("live-flags-path");
    let mut main = agent_with("m1", "", &[]);
    main.path = "/x/t.jsonl".into();
    put_state(&h, vec![main, agent_with("w1", "m1", &["stalled"])], None);
    assert!(live_flags(&h, "unrelated-id", "/x/t.jsonl").unwrap().get("w1").is_some_and(|f| f.contains("stalled")), "the transcript names the session's agent");
    assert!(live_flags(&h, "unrelated-id", "/x/other.jsonl").unwrap().is_empty());
    put_state(&h, vec![], Some("{not json"));
    assert!(live_flags(&h, "s1", "").is_none(), "state that is not valid is unreadable, not empty");
    let big = format!("{{\"cli_version\":\"{}\"}}", "y".repeat(lim("state_max_bytes") as usize));
    put_state(&h, vec![], Some(&big));
    assert!(live_flags(&h, "s1", "").is_none(), "state over its size cap is unreadable");
    std::fs::remove_file(h.join(".anti-hall/agent-tracker/state.json")).unwrap();
    assert!(live_flags(&h, "s1", "").is_none(), "no state file: nothing can be said");
}

fn put_queue(h: &std::path::Path, key: &str, lines: &[&str], cursor: Option<&str>) {
    let dir = h.join(".anti-hall/agent-tracker/reminders");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{key}.ndjson")), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    if let Some(c) = cursor {
        std::fs::write(dir.join(format!("{key}.ndjson.cursor")), c).unwrap();
    }
}

fn qrow(agent: &str, signal: &str) -> String {
    serde_json::json!({"id": "r", "signal": signal, "agent": agent, "text": format!("{agent} {signal}")}).to_string()
}

#[test]
fn delivered_since_returns_the_rows_before_the_cursor_that_the_caller_has_not_seen() {
    let h = home("delivered-since");
    let (a, b, c, d) = (qrow("w1", "stalled"), qrow("w2", "stalled"), qrow("w3", "hung"), qrow("w4", "stalled"));
    put_queue(&h, "s1", &[&a, &b, &c, &d], Some("3"));
    let agents = |prev: Option<u64>, first: u64, most: u64| {
        delivered_since(&h, "s1", prev, first, most, 1 << 20).map(|(cur, rows)| (cur, rows.into_iter().map(|r| r.agent).collect::<Vec<_>>()))
    };
    assert_eq!(agents(Some(1), 8, 8), Some((3, vec!["w2".into(), "w3".into()])), "rows 1..3: the fourth line is not delivered yet");
    assert_eq!(agents(None, 2, 8), Some((3, vec!["w2".into(), "w3".into()])), "no earlier look: the last `first` delivered rows");
    assert_eq!(agents(Some(0), 8, 2), Some((3, vec!["w2".into(), "w3".into()])), "and never more than `most` rows");
    assert_eq!(agents(Some(3), 8, 8), Some((3, vec![])), "nothing new since the last look");
    assert_eq!(
        agents(Some(9), 8, 8),
        Some((3, vec!["w1".into(), "w2".into(), "w3".into()])),
        "a cursor that moved back (the queue was rebuilt) is read as no earlier look"
    );
    let row = delivered_since(&h, "s1", Some(0), 8, 8, 1 << 20).unwrap().1.remove(0);
    assert_eq!((row.signal.as_str(), row.text.as_str()), ("stalled", "w1 stalled"));
}

#[test]
fn delivered_since_says_nothing_it_cannot_read_and_nothing_for_a_queue_that_does_not_exist() {
    let h = home("delivered-since-unreadable");
    assert_eq!(delivered_since(&h, "s1", None, 4, 8, 1 << 20), Some((0, vec![])), "no queue: nothing was delivered");
    put_queue(&h, "s1", &[&qrow("w1", "stalled"), "{not json", &qrow("w2", "stalled")], Some("3"));
    let rows = delivered_since(&h, "s1", Some(0), 8, 8, 1 << 20).unwrap().1;
    assert_eq!(rows.iter().map(|r| r.agent.as_str()).collect::<Vec<_>>(), vec!["w1", "w2"], "a line that is not a row is skipped, as the check skips it");
    assert!(delivered_since(&h, "s1", Some(0), 8, 8, 10).is_none(), "a queue over the size cap cannot be attributed");
    put_queue(&h, "s1", &[&qrow("w1", "stalled")], Some("garbage"));
    assert_eq!(
        delivered_since(&h, "s1", None, 4, 8, 1 << 20).map(|(c, r)| (c, r.len())),
        Some((0, 0)),
        "a cursor that is no number is zero, as the check reads it"
    );
}

// ---- R-stuck (GH #518, #535): the stalled signal counts CPU and leaves builds and CI waits alone -----------------------------------

fn stall_cfg(k: &str) -> u64 {
    crate::defaults::raw("nudges.stall_limits").get(k).and_then(crate::defaults::V::as_integer).unwrap_or(0).max(0) as u64
}

/// A session registered with `pid` and one subagent that has been quiet since `n - 2 min`.
fn stall_home(tag: &str, pid: u32, n: u64) -> PathBuf {
    let h = home(tag);
    register(&h, pid, "parent", "idle", n);
    write(&sess(&h, "parent"), &[prompt(n - 90 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    running_sub(&h, "parent", n, 2);
    h
}

/// The ticks of the stalled case: a first sample, then two ticks past `quiet_ms`.
fn stall_ticks(h: &Path, st: &mut State, n: u64) {
    ticks(h, st, &[n, n + 16 * MIN, n + 17 * MIN]);
}

fn stalled_flag(st: &State) -> bool {
    agent(st, "w1").flags.contains_key("stalled")
}

fn exempt_count(reason: &str) -> u64 {
    crate::metrics::bumped_on_this_thread("stall_exempt", &[("reason", reason)])
}

/// A process tree for the CPU case: a root shell with `busy` spinning children (finite loops, so a leak ends by itself). Dropping it
/// kills exactly the pids found below the root.
struct Tree {
    root: std::process::Child,
}

impl Tree {
    fn spawn(busy: usize) -> Tree {
        let spin = "(i=0; while [ $i -lt 40000000 ]; do i=$((i+1)); done) &";
        let script = format!("{} wait", spin.repeat(busy));
        Tree {
            root: std::process::Command::new("sh")
                .arg("-c")
                .arg(script)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        }
    }

    fn kids_cpu(&self) -> u64 {
        let t = procs::snapshot();
        let kids: Vec<_> = procs::tree(&t, self.root.id()).into_iter().filter(|p| p.pid != self.root.id()).collect();
        procs::cpu_of(&kids).0
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let t = procs::snapshot();
        let pids: Vec<u32> = procs::tree(&t, self.root.id()).into_iter().map(|p| p.pid).collect();
        for pid in pids {
            crate::discard::harmless(std::process::Command::new("kill").arg(pid.to_string()).output()); // keep: only the pids this test started
        }
        crate::discard::harmless(self.root.kill()); // keep: already gone is the goal state
        crate::discard::harmless(self.root.wait()); // keep: reaped either way
    }
}

#[test]
fn stalled_cpu_rising_is_not_stalled() {
    let tree = Tree::spawn(4);
    let n = now0();
    let h = stall_home("stall-cpu", tree.root.id(), n);
    let step = stall_cfg("cpu_step_ms");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + 8 * MIN]); // past cpu_probe_pct of quiet_ms: the first read seeds the baseline
    let seeded = tree.kids_cpu();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while tree.kids_cpu() < seeded + step + step / 5 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(tree.kids_cpu() >= seeded + step + step / 5, "the children used cpu_step_ms of CPU");
    ticks(&h, &mut st, &[n + 16 * MIN, n + 17 * MIN]);
    assert!(!stalled_flag(&st), "the process tree below the session used CPU: the agent works, whatever its transcript shows");
    assert!(agent(&st, "w1").stall_cpu_at > 0, "the rise restarted the quiet window");
    assert!(exempt_count("cpu") >= 1, "and the move is counted");
}

/// Progress clears the CPU baseline: the CPU an agent used while it worked must not restart the next quiet stretch at its probe point.
/// An idle `sleep` used as a session root, killed and reaped when dropped (also when an assertion or a helper panics first).
struct IdleRoot(std::process::Child);

impl IdleRoot {
    fn spawn() -> IdleRoot {
        IdleRoot(std::process::Command::new("sleep").arg("120").spawn().unwrap())
    }
}

impl Drop for IdleRoot {
    fn drop(&mut self) {
        crate::discard::harmless(self.0.kill()); // keep: the sleep this test started
        crate::discard::harmless(self.0.wait()); // keep: reaped either way
    }
}

#[test]
fn progress_clears_the_cpu_baseline_so_a_later_stall_is_not_delayed() {
    // The session root is an idle `sleep`, not this test process: the probe's own `ps` runs as a child of the test process, and on a
    // slow runner it had used 10 ms of CPU by the time it listed itself, so a root of `std::process::id()` seeded Some(10), not Some(0).
    let idle = IdleRoot::spawn();
    let n = now0();
    let h = stall_home("stall-progress", idle.0.id(), n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + 8 * MIN]);
    let seeded = agent(&st, "w1").stall_cpu;
    append(&sub_path(&h, "parent"), &[tool(n + 9 * MIN, "sp1", 5, "pp1", "Bash", json!({"command": "ls"})), result(n + 9 * MIN + 500, "pp1", "ok", false)]);
    ticks(&h, &mut st, &[n + 10 * MIN]);
    drop(idle);
    assert_eq!(seeded, Some(0), "the probe seeded the baseline");
    let a = agent(&st, "w1");
    assert_eq!((a.stall_cpu, a.stall_cpu_at), (None, 0), "progress dropped the baseline");
}

#[test]
fn stalled_without_cpu_is_still_stalled_so_the_cpu_term_is_no_blanket_exemption() {
    let mut idle = std::process::Command::new("sleep").arg("120").spawn().unwrap();
    let n = now0();
    let h = stall_home("stall-nocpu", idle.id(), n);
    let mut st = State::default();
    stall_ticks(&h, &mut st, n);
    crate::discard::harmless(idle.kill()); // keep: the sleep this test started
    crate::discard::harmless(idle.wait()); // keep: reaped either way
    assert!(stalled_flag(&st), "a quiet process tree is no work");
    assert_eq!(agent(&st, "w1").stall_cpu_at, 0);
}

fn build_lines(n: u64, ago_min: u64, cmd: &str) -> Vec<String> {
    let t = n - ago_min * MIN;
    vec![
        tool(t, "sb1", 5, "bb1", "Bash", json!({"command": cmd, "run_in_background": true})),
        result(t + 500, "bb1", "Command running in background with ID: bgx1. Output is being written to: /tmp/x", false),
    ]
}

#[test]
fn stalled_building_is_exempt() {
    let n = now0();
    let h = stall_home("stall-build", std::process::id(), n);
    append(&sub_path(&h, "parent"), &build_lines(n, 1, "cargo build --release -j4"));
    let mut st = State::default();
    stall_ticks(&h, &mut st, n);
    assert!(!stalled_flag(&st), "a background build is in flight: the quiet transcript is the build");
    assert!(exempt_count("building") >= 1, "and the exemption is counted");
}

#[test]
fn stalled_ci_wait_is_exempt() {
    // a CI watch handed to the background and not ended: the wait is outstanding, whatever the transcript shows
    let n = now0();
    let h = stall_home("stall-ci", std::process::id(), n);
    append(&sub_path(&h, "parent"), &build_lines(n, 1, "gh run watch 12345 --exit-status"));
    let mut st = State::default();
    stall_ticks(&h, &mut st, n);
    assert!(!stalled_flag(&st), "the agent waits on CI");
    assert!(agent(&st, "w1").bg_ci.iter().any(|id| id == "bgx1"), "the background CI task is remembered until its end notice");
    assert!(exempt_count("ci_wait") >= 1);
}

#[test]
fn a_ci_command_in_the_history_of_a_quiet_agent_exempts_nothing() {
    // the same command, foreground, answered 1 minute before the quiet stretch: it is a query that ended, not a wait
    let n = now0();
    let h = stall_home("stall-ci-hist", std::process::id(), n);
    append(
        &sub_path(&h, "parent"),
        &[tool(n - MIN, "sc1", 5, "cc1", "Bash", json!({"command": "gh run watch 12345 --exit-status"})), result(n - MIN + 500, "cc1", "queued", false)],
    );
    let mut st = State::default();
    stall_ticks(&h, &mut st, n);
    assert!(stalled_flag(&st), "the watch returned 18 minutes ago and nothing waits now");
}

#[test]
fn the_stall_signal_is_on_by_default_and_its_kill_switch_holds() {
    let n = now0();
    let h = stall_home("stall-default", std::process::id(), n);
    let mut st = State::default();
    for at in [n, n + 16 * MIN, n + 17 * MIN] {
        let mut shipped = env(&h, at);
        shipped.settings.env.remove("ANTIHALL_NUDGES_STALL"); // the shipped default
        tick(&shipped, &mut st);
    }
    assert!(stalled_flag(&st), "nudges.stall defaults to on");
    let h2 = stall_home("stall-killed", std::process::id(), n);
    let mut st2 = State::default();
    for at in [n, n + 16 * MIN, n + 17 * MIN] {
        let mut off = env(&h2, at);
        off.settings.env.insert("ANTIHALL_NUDGES_STALL".into(), "false".into());
        tick(&off, &mut st2);
    }
    assert!(!stalled_flag(&st2), "the kill switch holds it");
    assert_eq!(agent(&st2, "w1").stall_since, 0, "and no sample is kept");
}

// ---- class: the CPU term over every shape of process table (a table of inputs, no real process) --------------------------------------

fn proc_row(pid: u32, ppid: u32, cpu_ms: u64) -> procs::Proc {
    procs::Proc { pid, ppid, pcpu_pm: 0, cpu_ms, cmd: format!("p{pid}") }
}

fn probe_agent(kind: &str, since: u64) -> Agent {
    Agent { kind: kind_name(kind).to_string(), stall_since: since, ..Agent::default() }
}

/// One probe of a fresh subagent quiet since `since`, at `now`, over `table`; returns the agent and whether the table was read.
fn probe(a: &mut Agent, root: u32, table: Option<Vec<procs::Proc>>, now: u64) -> bool {
    let mut t = table;
    let e = env(&home("probe"), now);
    signals::cpu_probe(&e, a, root, false, &mut t, now);
    t.is_some()
}

#[test]
fn the_cpu_term_decides_on_every_shape_of_process_table() {
    let (quiet, step) = (stall_cfg("quiet_ms"), stall_cfg("cpu_step_ms"));
    let after = quiet * stall_cfg("cpu_probe_pct") / 100;
    let (t0, now) = (1_000_000u64, 1_000_000 + after);
    let tree = |cpu: u64| vec![proc_row(10, 1, 999_999), proc_row(11, 10, cpu), proc_row(12, 11, 0)];
    // 1. before the probe point the table is never read (`ps` is not spawned for a healthy agent)
    let mut a = probe_agent("subagent", t0);
    let mut t = None;
    signals::cpu_probe(&env(&home("probe1"), now), &mut a, 10, false, &mut t, now - 1);
    assert!(t.is_none() && a.stall_cpu.is_none(), "too early: nothing read");
    // 2. no root (the pid is unknown): nothing read
    let mut a = probe_agent("subagent", t0);
    let mut t = None;
    signals::cpu_probe(&env(&home("probe2"), now), &mut a, 0, false, &mut t, now);
    assert!(t.is_none(), "no root pid");
    // 3. a main session is not a candidate for the stalled signal: no read
    let mut a = probe_agent("main", t0);
    let mut t = None;
    signals::cpu_probe(&env(&home("probe3"), now), &mut a, 10, false, &mut t, now);
    assert!(t.is_none(), "only children and workspaces are probed");
    // 4. a workspace is probed
    let mut a = probe_agent("workspace", t0);
    assert!(probe(&mut a, 10, Some(tree(100)), now));
    assert_eq!(a.stall_cpu, Some(100));
    // 5. the first read seeds the baseline and restarts nothing
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(tree(40_000)), now);
    assert_eq!((a.stall_cpu, a.stall_since, a.stall_cpu_at), (Some(40_000), t0, 0));
    // 6. the same CPU on the next read: no move
    probe(&mut a, 10, Some(tree(40_000)), now + 1000);
    assert_eq!((a.stall_since, a.stall_cpu_at), (t0, 0));
    // 7. one ms short of a step: no move, and the baseline stays (a trickle adds up)
    probe(&mut a, 10, Some(tree(40_000 + step - 1)), now + 2000);
    assert_eq!((a.stall_cpu, a.stall_since), (Some(40_000), t0));
    // 8. the trickle reaches a step: moved, the quiet window restarts at this tick
    probe(&mut a, 10, Some(tree(40_000 + step)), now + 3000);
    assert_eq!((a.stall_cpu, a.stall_since, a.stall_cpu_at), (Some(40_000 + step), now + 3000, now + 3000));
    // 9. a child that ended (the tree shrank by a step or more) is activity too
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(tree(90_000)), now);
    probe(&mut a, 10, Some(tree(90_000 - step)), now + 1000);
    assert_eq!(a.stall_since, now + 1000, "a drop of a step moves the window");
    // 10. a smaller drop does not
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(tree(90_000)), now);
    probe(&mut a, 10, Some(tree(90_000 - step + 1)), now + 1000);
    assert_eq!(a.stall_since, t0);
    // 11. the root's own CPU (the session process) is not the agent's work
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 5), proc_row(11, 10, 7)]), now);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 5_000_000), proc_row(11, 10, 7)]), now + 1000);
    assert_eq!((a.stall_cpu, a.stall_since), (Some(7), t0), "the root burned CPU, its children did not");
    // 12. a process outside the tree is not the agent's work
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0), proc_row(50, 1, 0)]), now);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0), proc_row(50, 1, 9_999_999)]), now + 1000);
    assert_eq!(a.stall_since, t0, "an unrelated process");
    // 13. grandchildren count
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0), proc_row(11, 10, 0), proc_row(12, 11, 0)]), now);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0), proc_row(11, 10, 0), proc_row(12, 11, step)]), now + 1000);
    assert_eq!(a.stall_since, now + 1000);
    // 14. a table with a process that is its own parent, and a cycle: no hang, no panic
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(vec![proc_row(10, 10, 0), proc_row(11, 12, 3), proc_row(12, 11, 4)]), now);
    assert_eq!(a.stall_cpu, Some(0), "the cycle hangs below no root");
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0), proc_row(11, 10, 3), proc_row(12, 11, 4), proc_row(11, 12, 3)]), now);
    assert_eq!(a.stall_cpu, Some(7), "duplicate pid rows and a cycle below the root are counted once each, never forever");
    // 15. enormous CPU figures: no overflow
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0), proc_row(11, 10, u64::MAX / 2), proc_row(12, 10, u64::MAX / 2)]), now);
    probe(&mut a, 10, Some(vec![proc_row(10, 1, 0)]), now + 1000);
    assert_eq!(a.stall_since, now + 1000, "the figure fell to zero");
    // 16. an unreadable table (empty): counted, the window stands, the baseline is untouched
    let mut a = probe_agent("subagent", t0);
    a.stall_cpu = Some(123);
    let before = exempt_count("cpu_unread");
    probe(&mut a, 10, Some(Vec::new()), now);
    assert_eq!((a.stall_cpu, a.stall_since), (Some(123), t0));
    assert_eq!(exempt_count("cpu_unread"), before + 1);
    // 17. two agents in one tick read the table once: the second reuses what the first read
    let (mut a, mut b) = (probe_agent("subagent", t0), probe_agent("subagent", t0));
    let mut t = Some(tree(5));
    let e = env(&home("probe17"), now);
    signals::cpu_probe(&e, &mut a, 10, false, &mut t, now);
    let first = t.clone().unwrap().len();
    signals::cpu_probe(&e, &mut b, 10, false, &mut t, now);
    assert_eq!((a.stall_cpu, b.stall_cpu, t.unwrap().len()), (Some(5), Some(5), first));
}

#[test]
fn cpu_moved_is_exact_at_its_edges() {
    for (base, cur, step, want) in [
        (None, 0, 5000, false),
        (None, 9_999_999, 5000, false),
        (Some(0), 4999, 5000, false),
        (Some(0), 5000, 5000, true),
        (Some(5000), 0, 5000, true),
        (Some(5000), 1, 5000, false),
        (Some(7), 7, 5000, false),
        (Some(0), u64::MAX, 5000, true),
        (Some(u64::MAX), 0, 5000, true),
        (Some(0), 1_000_000, 0, false), // a step of 0 turns the term off
        (Some(1), 1, 0, false),
        (Some(0), 1, 1, true),
    ] {
        assert_eq!(signals::cpu_moved(base, cur, step), want, "base {base:?} cur {cur} step {step}");
    }
}

// ---- R-stuck review round: an exemption needs a CURRENT wait, never command history (CI waits, background builds) -------------------

/// An idle process to register as the session pid: its tree uses no CPU, so the CPU term never exempts these cases.
struct Sleeper(std::process::Child);

impl Sleeper {
    fn spawn() -> Sleeper {
        Sleeper(std::process::Command::new("sleep").arg("300").spawn().unwrap())
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        crate::discard::harmless(self.0.kill()); // keep: the sleep this test started
        crate::discard::harmless(self.0.wait()); // keep: reaped either way
    }
}

/// Stall the quiet subagent (the control: the plain case flags it), then judge it once more at +18 min after `shape` changed what the
/// tracker remembers about its calls. Returns whether it is flagged stalled.
fn stalled_after(tag: &str, shape: impl Fn(&mut Agent, u64)) -> bool {
    let sleeper = Sleeper::spawn();
    let n = now0();
    let h = stall_home(tag, sleeper.0.id(), n);
    let mut st = State::default();
    stall_ticks(&h, &mut st, n);
    assert!(stalled_flag(&st), "{tag}: the quiet agent is stalled before the exemption is tried");
    let at = n + 18 * MIN;
    {
        let a = st.agents.get_mut("w1").unwrap();
        assert!(a.pending.is_empty());
        a.flags.clear();
        shape(a, at);
    }
    tick(&env(&h, at), &mut st);
    stalled_flag(&st)
}

fn call(cmd: &str, ago_ms: u64, at: u64) -> (String, String, bool, u64) {
    (format!("Bash:{ago_ms}"), format!("Bash {cmd}"), false, at - ago_ms)
}

#[test]
fn a_ci_wait_exempts_only_while_it_is_current() {
    let fresh = stall_cfg("ci_wait_fresh_ms");
    let max = stall_cfg("ci_wait_max_ms");
    assert!(fresh > 0 && max > fresh, "the freshness window and the longest wait are configured");
    let q = "gh pr view 123 --json state";
    let w = "gh run watch 777 --exit-status";
    // (shape, stalled?, why)
    fn recent_only(calls: Vec<(&'static str, u64)>) -> impl Fn(&mut Agent, u64) {
        move |a, at| a.recent = calls.iter().map(|(c, ago)| call(c, *ago, at)).collect()
    }
    // 1. the reviewed repro: a CI query 70 min ago, nothing in flight
    assert!(stalled_after("ci1", recent_only(vec![(q, 70 * MIN)])), "a 70 min old query is history");
    // 2. a watch just past the freshness window
    assert!(stalled_after("ci2", recent_only(vec![(w, fresh + MIN)])), "a call older than the window is history");
    // 3. the same watch inside the window is a wait that is current
    assert!(!stalled_after("ci3", recent_only(vec![(w, fresh - MIN)])), "a call inside the window is a current wait");
    // 4. a poll this very tick
    assert!(!stalled_after("ci4", recent_only(vec![(q, 0)])), "a poll now");
    // 5. a polling chain of 5 min gaps that began inside the longest wait
    let chain = |span: u64| {
        let mut v = Vec::new();
        let mut ago = 0;
        while ago <= span {
            v.push((q, ago));
            ago += 5 * MIN;
        }
        v.reverse();
        v
    };
    assert!(!stalled_after("ci5", recent_only(chain(max - 10 * MIN))), "a chain younger than ci_wait_max_ms exempts");
    // 6. the same chain once it is older than the longest wait
    assert!(stalled_after("ci6", recent_only(chain(max + 20 * MIN))), "a wait that persists past ci_wait_max_ms stops exempting");
    // 7. an old chain, a silence, then one fresh poll: the chain is a new one that began just now
    assert!(
        !stalled_after("ci7", |a, at| {
            a.recent = (0..6).map(|i| call(q, 100 * MIN - i * 5 * MIN, at)).chain([call(q, 2 * MIN, at)]).collect();
        }),
        "a gap longer than the window starts a new wait"
    );
    // 8. a non-CI command inside the window is no wait
    assert!(stalled_after("ci8", recent_only(vec![("echo completed", MIN)])), "the control command");
    // 9. a full ring of CI polls: the start of the chain was cut off, so its age is unknown and it errs toward flagging
    assert!(
        stalled_after("ci9", |a, at| {
            a.recent = (0..lim("loop_window")).rev().map(|i| call(q, i * MIN, at)).collect();
        }),
        "a ring that holds nothing but CI polls cannot prove the wait began inside the longest wait"
    );
    // 10. a background watch still outstanding (no end notice) is a wait that is current ...
    assert!(
        !stalled_after("ci10", |a, at| {
            a.recent = vec![call(w, 20 * MIN, at)];
            a.bg_ids.insert("bgci".into(), at - 20 * MIN);
            a.bg_ci.push("bgci".into());
        }),
        "an outstanding background CI watch exempts"
    );
    // 11. ... until it has run past the longest wait
    assert!(
        stalled_after("ci11", |a, at| {
            a.recent = vec![call(w, max + 10 * MIN, at)];
            a.bg_ids.insert("bgci".into(), at - max - 10 * MIN);
            a.bg_ci.push("bgci".into());
        }),
        "an outstanding background watch older than ci_wait_max_ms stops exempting"
    );
    // 12. a background watch that ended is history, whatever the ring still holds
    assert!(
        stalled_after("ci12", |a, at| {
            a.recent = vec![call(w, 20 * MIN, at)];
            a.bg_ci.push("bgci".into()); // its end notice removed it from bg_ids
        }),
        "an ended background watch is no wait"
    );
    // 13. an outstanding background task that is no CI command exempts nothing
    assert!(
        stalled_after("ci13", |a, at| {
            a.bg_ids.insert("bgsh".into(), at - 5 * MIN);
        }),
        "a background shell that is not CI"
    );
}

#[test]
fn a_build_exempts_only_while_its_background_task_is_outstanding() {
    let max = crate::defaults::raw("burn.doubt").get("max_ms").and_then(crate::defaults::V::as_integer).unwrap_or(0).max(0) as u64;
    assert!(max > 0);
    let build = "cargo build --release";
    // 1. a build in the call history, none outstanding: history never exempts
    assert!(stalled_after("b1", |a, at| a.recent = vec![call(build, 5 * MIN, at)]), "a finished foreground build");
    // 2. an outstanding background build
    assert!(
        !stalled_after("b2", |a, at| {
            a.bg_ids.insert("bgb".into(), at - 10 * MIN);
            a.bg_builds.push("bgb".into());
        }),
        "an outstanding background build exempts"
    );
    // 3. one that has run to just inside the longest wait
    assert!(
        !stalled_after("b3", move |a, at| {
            a.bg_ids.insert("bgb".into(), at - max + MIN);
            a.bg_builds.push("bgb".into());
        }),
        "inside burn.doubt.max_ms"
    );
    // 4. one past it
    assert!(
        stalled_after("b4", move |a, at| {
            a.bg_ids.insert("bgb".into(), at - max - MIN);
            a.bg_builds.push("bgb".into());
        }),
        "a build older than burn.doubt.max_ms stops exempting"
    );
    // 5. a build that ended (its end notice removed the task) is history
    assert!(
        stalled_after("b5", |a, at| {
            a.recent = vec![call(build, 2 * MIN, at)];
            a.bg_builds.push("bgb".into());
        }),
        "an ended background build"
    );
    // 6. an outstanding background task that is no build
    assert!(
        stalled_after("b6", |a, at| {
            a.bg_ids.insert("bgsh".into(), at - 5 * MIN);
        }),
        "a background shell that is not a build"
    );
    // 7. a build call that stands in a stale pending entry cannot stall the signal either: the agent has a call in flight
    //    (hung() judges it), so the stall rule leaves it to that signal
    assert!(
        !stalled_after("b7", |a, at| {
            a.pending.insert(
                "p".into(),
                crate::agents::Pending {
                    name: "Bash".into(),
                    ts: at - 10 * MIN,
                    label: build.into(),
                    class: "build".into(),
                    bg: false,
                    push: false,
                    ack: false,
                    writes: Vec::new(),
                    amp: false,
                    cwd: String::new(),
                    commit_dir: String::new(),
                    script_dir: String::new(),
                    test_script: false,
                    blocker_task: String::new(),
                    short_append: false,
                },
            );
        }),
        "a call in flight is not a stall"
    );
}

// ---- R-stuck review round: CPU figures never overflow; one agent's CPU never restarts two quiet windows ----------------------------

#[test]
fn the_cpu_term_saturates_on_every_figure_instead_of_wrapping() {
    let max = u64::MAX;
    let rows = |figs: &[u64]| {
        figs.iter().enumerate().map(|(i, c)| procs::Proc { pid: 11 + i as u32, ppid: 10, pcpu_pm: *c, cpu_ms: *c, cmd: String::new() }).collect::<Vec<_>>()
    };
    for (figs, want) in [
        (vec![max, 1], max),
        (vec![1, max], max),
        (vec![max, max], max),
        (vec![max - 1, 1], max),
        (vec![max - 1, 2], max),
        (vec![max / 2 + 1, max / 2 + 1], max),
        (vec![max; 5], max),
        (vec![7, 8], 15),
        (vec![], 0),
    ] {
        let t = rows(&figs);
        let refs: Vec<&procs::Proc> = t.iter().collect();
        assert_eq!(procs::cpu_of(&refs), (want, want), "{figs:?}: accumulated and instantaneous");
    }
    // the figure `ps` prints: an absurd day count must not wrap either
    assert_eq!(procs::parse_time("18446744073709551615-23:59:59"), Some(max));
    assert_eq!(procs::parse_time("999999999999999999-00:00:01"), Some(max));
    assert_eq!(procs::parse_time("1-00:00:01"), Some(86_400_000 + 1000));
    assert_eq!(procs::parse_time("01:02:03.5"), Some(3_723_500));
    // the rate: a huge accumulated rise is not idle
    assert_eq!(procs::idle_since((0, 0), (max, 0), 120_000, 60_000, 20), Some(false));
    // and the probe: a tree summing past u64 keeps its baseline at the top, it does not restart from a wrapped 0
    let after = stall_cfg("quiet_ms") * stall_cfg("cpu_probe_pct") / 100;
    let (t0, now) = (1_000_000u64, 1_000_000 + after);
    let tree = |a: u64, b: u64| vec![proc_row(10, 1, 0), proc_row(11, 10, a), proc_row(12, 10, b)];
    let mut a = probe_agent("subagent", t0);
    probe(&mut a, 10, Some(tree(max, 1)), now);
    assert_eq!(a.stall_cpu, Some(max), "[u64::MAX, 1] aggregates to the top, not to 0");
    probe(&mut a, 10, Some(tree(max, 1)), now + 1000);
    assert_eq!(a.stall_since, t0, "the same reading is no move");
    probe(&mut a, 10, Some(tree(5, 1)), now + 2000);
    assert_eq!(a.stall_since, now + 2000, "a tree that fell from the top is a move");
}

fn sibling(id: &str, parent: &str, pid: u32) -> Agent {
    Agent { id: id.into(), parent: parent.into(), pid, kind: kind_name("subagent").into(), running: true, ..Agent::default() }
}

#[test]
fn agents_below_one_parent_never_share_one_cpu_reading() {
    let main = || Agent { id: "parent".into(), pid: 4242, kind: kind_name("main").into(), running: true, ..Agent::default() };
    let roots = |agents: Vec<Agent>| {
        let mut st = State::default();
        for a in agents {
            st.agents.insert(a.id.clone(), a);
        }
        signals::probe_roots(&st)
    };
    // 1. one pid-less child: the parent's tree is its alone
    let r = roots(vec![main(), sibling("w1", "parent", 0)]);
    assert_eq!(r["w1"], (4242, false));
    // 2. two pid-less children: the same tree, credited to neither
    let r = roots(vec![main(), sibling("w1", "parent", 0), sibling("w2", "parent", 0)]);
    assert_eq!((r["w1"], r["w2"]), ((4242, true), (4242, true)));
    // 3. three of them
    let r = roots(vec![main(), sibling("w1", "parent", 0), sibling("w2", "parent", 0), sibling("w3", "parent", 0)]);
    assert!(["w1", "w2", "w3"].iter().all(|k| r[*k] == (4242, true)));
    // 4. a sibling with a pid of its own sits inside the parent's tree: the pid-less one cannot claim the tree, the pid-ful one keeps its own
    let r = roots(vec![main(), sibling("w1", "parent", 0), sibling("w2", "parent", 777)]);
    assert_eq!((r["w1"], r["w2"]), ((4242, true), (777, false)));
    // 5. a sibling that stopped running does not share
    let mut done = sibling("w2", "parent", 0);
    done.running = false;
    let r = roots(vec![main(), sibling("w1", "parent", 0), done]);
    assert_eq!(r["w1"], (4242, false));
    // 6. a sibling below another parent does not share
    let mut other = main();
    other.id = "parent2".into();
    other.pid = 5555;
    let r = roots(vec![main(), other, sibling("w1", "parent", 0), sibling("w2", "parent2", 0)]);
    assert_eq!((r["w1"], r["w2"]), ((4242, false), (5555, false)));
    // 7. a parent with no pid: nothing to read
    let mut nopid = main();
    nopid.pid = 0;
    let r = roots(vec![nopid, sibling("w1", "parent", 0), sibling("w2", "parent", 0)]);
    assert_eq!((r["w1"], r["w2"]), ((0, false), (0, false)));
    // 8. a parent that is not in the table
    let r = roots(vec![sibling("w1", "ghost", 0)]);
    assert_eq!(r["w1"], (0, false));
    // 9. a workspace beside a subagent
    let mut ws = sibling("w2", "parent", 0);
    ws.kind = kind_name("workspace").into();
    let r = roots(vec![main(), sibling("w1", "parent", 0), ws]);
    assert_eq!((r["w1"], r["w2"]), ((4242, true), (4242, true)));
    // 10. the answer does not depend on the order of the ids
    let a = roots(vec![sibling("a", "parent", 0), main(), sibling("z", "parent", 0)]);
    let b = roots(vec![sibling("z", "parent", 0), main(), sibling("a", "parent", 0)]);
    assert_eq!(a, b);
}

#[test]
fn a_shared_tree_is_not_read_and_restarts_no_window() {
    let (quiet, step) = (stall_cfg("quiet_ms"), stall_cfg("cpu_step_ms"));
    let after = quiet * stall_cfg("cpu_probe_pct") / 100;
    let (t0, now) = (1_000_000u64, 1_000_000 + after);
    let busy = |cpu: u64| vec![proc_row(10, 1, 0), proc_row(11, 10, cpu)];
    // both siblings see the same tree rise by two steps in one tick: neither window moves and the table is never read
    let (mut a, mut b) = (probe_agent("subagent", t0), probe_agent("subagent", t0));
    a.stall_cpu = Some(100);
    b.stall_cpu = Some(100);
    let (mut ta, mut tb): (Option<Vec<procs::Proc>>, Option<Vec<procs::Proc>>) = (None, None);
    let e = env(&home("shared"), now);
    let before = crate::metrics::bumped_on_this_thread("nudge_signal", &[("step", "cpu_shared")]);
    signals::cpu_probe(&e, &mut a, 10, true, &mut ta, now);
    signals::cpu_probe(&e, &mut b, 10, true, &mut tb, now);
    assert!(ta.is_none() && tb.is_none(), "a shared tree is not read");
    assert_eq!((a.stall_since, a.stall_cpu_at, b.stall_since, b.stall_cpu_at), (t0, 0, t0, 0), "neither window moved");
    assert_eq!((a.stall_cpu, b.stall_cpu), (None, None), "and the stale baselines are dropped");
    assert_eq!(crate::metrics::bumped_on_this_thread("nudge_signal", &[("step", "cpu_shared")]), before + 2, "both ticks are counted");
    // before the probe point nothing is counted
    let mut c = probe_agent("subagent", t0);
    signals::cpu_probe(&e, &mut c, 10, true, &mut ta, now - 1);
    assert_eq!(crate::metrics::bumped_on_this_thread("nudge_signal", &[("step", "cpu_shared")]), before + 2);
    // the same agent alone afterwards seeds a fresh baseline and a later rise moves its window
    let mut d = probe_agent("subagent", t0);
    probe(&mut d, 10, Some(busy(100)), now);
    probe(&mut d, 10, Some(busy(100 + 2 * step)), now + 1000);
    assert_eq!(d.stall_since, now + 1000, "unshared, the same rise moves the window");
}

/// End to end, over a real process tree: two pid-less subagents below one busy session are both still stalled, because one tree cannot
/// say whose work the CPU is.
#[test]
fn two_quiet_subagents_below_one_busy_session_are_both_stalled() {
    let tree = Tree::spawn(4);
    let n = now0();
    let h = stall_home("stall-shared", tree.root.id(), n);
    std::fs::copy(sub_path(&h, "parent"), h.join(".claude/projects/p/parent/subagents/agent-w2.jsonl")).unwrap();
    std::fs::write(h.join(".claude/projects/p/parent/subagents/agent-w2.meta.json"), r#"{"description":"second worker"}"#).unwrap();
    let step = stall_cfg("cpu_step_ms");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + 8 * MIN]);
    let seeded = tree.kids_cpu();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while tree.kids_cpu() < seeded + step + step / 5 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(tree.kids_cpu() >= seeded + step + step / 5, "the children used cpu_step_ms of CPU");
    ticks(&h, &mut st, &[n + 16 * MIN, n + 17 * MIN]);
    assert!(stalled_flag(&st), "w1: the CPU below the shared session is not its work");
    assert!(agent(&st, "w2").flags.contains_key("stalled"), "w2: nor its work");
    assert_eq!((agent(&st, "w1").stall_cpu_at, agent(&st, "w2").stall_cpu_at), (0, 0));
}

// ---- R-stuck review round 2: a stamp from the future has no age and is never evidence ---------------------------------------------

#[test]
fn a_stamp_from_the_future_is_never_evidence_of_a_current_wait() {
    let q = "gh pr view 123 --json state";
    let w = "gh run watch 5 --exit-status";
    let before = exempt_count("future_ts_ignored");
    for off in [1, 65 * MIN, 120 * MIN] {
        // 1. a CI command stamped later than now
        assert!(
            stalled_after(&format!("fut-ci-{off}"), move |a, at| a.recent = vec![("k".into(), format!("Bash {q}"), false, at + off)]),
            "a CI call +{off} ms ahead is history of nothing, not a wait"
        );
        // 2. the same as the watch the agent started
        assert!(stalled_after(&format!("fut-w-{off}"), move |a, at| a.recent = vec![("k".into(), format!("Bash {w}"), false, at + off)]), "+{off}: watch");
        // 3. a background CI task stamped later than now
        assert!(
            stalled_after(&format!("fut-bg-{off}"), move |a, at| {
                a.bg_ids.insert("bgci".into(), at + off);
                a.bg_ci.push("bgci".into());
            }),
            "a background CI task +{off} ms ahead"
        );
        // 4. a background build stamped later than now
        assert!(
            stalled_after(&format!("fut-build-{off}"), move |a, at| {
                a.bg_ids.insert("bgb".into(), at + off);
                a.bg_builds.push("bgb".into());
            }),
            "a background build +{off} ms ahead"
        );
        // 5. a CPU credit stamped later than now
        assert!(
            stalled_after(&format!("fut-cpu-{off}"), move |a, at| {
                a.stall_cpu = Some(1);
                a.stall_cpu_at = at + off;
            }),
            "a CPU move +{off} ms ahead"
        );
        // 6. a future CI stamp beside a real, current one: only the real one counts
        assert!(
            !stalled_after(&format!("fut-mix-{off}"), move |a, at| {
                a.recent = vec![call(q, 2 * MIN, at), ("k".into(), format!("Bash {q}"), false, at + off)];
            }),
            "a current poll still exempts beside a future-stamped one"
        );
        // 7. a future stamp on an old chain does not extend it
        assert!(
            stalled_after(&format!("fut-old-{off}"), move |a, at| {
                a.recent = vec![call(q, 70 * MIN, at), ("k".into(), format!("Bash {q}"), false, at + off)];
            }),
            "an old query plus a future one"
        );
    }
    assert!(exempt_count("future_ts_ignored") > before, "and the ignored stamps are counted");
    // the boundary: a stamp equal to now is a call this very tick, so it still exempts; one millisecond later does not
    assert!(!stalled_after("fut-eq-ci", move |a, at| a.recent = vec![("k".into(), format!("Bash {q}"), false, at)]), "now == ts: a poll this tick");
    assert!(
        !stalled_after("fut-eq-bg", |a, at| {
            a.bg_ids.insert("bgci".into(), at);
            a.bg_ci.push("bgci".into());
        }),
        "now == ts: a background CI task started this tick"
    );
    assert!(
        !stalled_after("fut-eq-build", |a, at| {
            a.bg_ids.insert("bgb".into(), at);
            a.bg_builds.push("bgb".into());
        }),
        "now == ts: a background build started this tick"
    );
}

#[test]
fn a_rewound_clock_restarts_the_windows_and_the_stall_comes_back() {
    let n = now0();
    let sleeper = Sleeper::spawn();
    let h = stall_home("rewound", sleeper.0.id(), n);
    let mut st = State::default();
    stall_ticks(&h, &mut st, n);
    assert!(stalled_flag(&st));
    // the clock steps back 16 minutes: the stamps the tracker kept from the later time stand in the future
    st.agents.get_mut("w1").unwrap().flags.clear();
    let back = n + MIN;
    st.agents.get_mut("w1").unwrap().said_since = n + 17 * MIN;
    let before = exempt_count("future_ts_ignored");
    ticks(&h, &mut st, &[back]);
    let a = agent(&st, "w1");
    assert!(!stalled_flag(&st), "a window that began 'in the future' is not a stall");
    assert!(a.stall_since <= back && a.said_since <= back, "both windows restart at the rewound now: {} {}", a.stall_since, a.said_since);
    assert!(exempt_count("future_ts_ignored") > before, "and it is counted");
    // the quiet stretch then runs from there: a full window later the agent is flagged again
    ticks(&h, &mut st, &[back + 16 * MIN, back + 16 * MIN + 30_000]);
    assert!(stalled_flag(&st), "a rewound clock does not hide a stall for ever");
}

// ---- the streaming transcript read (L4) ---------------------------------------------------------------------------------

fn fresh_agent(path: &Path) -> Agent {
    Agent { id: "a".into(), path: path.to_string_lossy().to_string(), ..Agent::default() }
}

#[test]
fn ingest_reads_complete_lines_only_and_resumes_at_the_half_written_one() {
    let h = home("ingest-resume");
    let p = sess(&h, "a");
    let t0 = now0();
    let whole = [tool(t0, "m1", 5, "t1", "Edit", json!({"file_path": "/x"})), result(t0 + 1, "t1", "ok", false)];
    let half = tool(t0 + 2, "m2", 5, "t2", "Edit", json!({"file_path": "/y"}));
    std::fs::write(&p, format!("{}\n{}", whole.join("\n"), &half[..half.len() / 2])).unwrap();
    let mut a = fresh_agent(&p);
    facts::ingest(&mut a, t0 + 10);
    let consumed = whole.iter().map(|l| l.len() as u64 + 1).sum::<u64>();
    assert_eq!(a.offset, consumed, "the offset stops after the last newline");
    assert!(!a.partial && !a.transcript_complete, "a half-written line is not a partial read, and the transcript is not complete");
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    writeln!(f, "{}", &half[half.len() / 2..]).unwrap();
    facts::ingest(&mut a, t0 + 20);
    assert_eq!(a.offset, std::fs::metadata(&p).unwrap().len());
    assert!(a.transcript_complete, "every line read from the start: complete");
}

#[test]
fn ingest_reads_past_an_oversize_line_without_holding_it_and_marks_the_read_partial() {
    let h = home("ingest-oversize");
    let p = sess(&h, "a");
    let t0 = now0();
    let cap = crate::defaults::num("agent_scan.max_line_bytes") as usize;
    let huge = result(t0 + 1, "t1", &"x".repeat(cap + 1024), false);
    let after = tool(t0 + 2, "m2", 5, "t2", "Edit", json!({"file_path": "/y"}));
    write(&p, &[prompt(t0, "/w"), huge, after]);
    let mut a = fresh_agent(&p);
    facts::ingest(&mut a, t0 + 10);
    assert_eq!(a.offset, std::fs::metadata(&p).unwrap().len(), "the line was read past, not stopped at");
    assert!(a.partial && !a.transcript_complete, "a skipped line makes the read partial");
    assert!(a.last_output_ms >= t0 + 2, "the line after it was still read");
}

#[test]
fn ingest_cutting_a_window_inside_a_multibyte_character_still_reads_the_whole_lines_after_it() {
    let h = home("ingest-cut");
    let p = sess(&h, "a");
    let t0 = now0();
    let first_read = crate::defaults::raw("agent_tracker.limits").get("first_read_bytes").and_then(crate::defaults::V::as_integer).unwrap() as usize;
    let last = tool(t0 + 1, "m1", 5, "t1", "Edit", json!({"file_path": "/x"}));
    // a first line of two-byte characters, long enough that the first-read window starts inside one of them
    for pad in 0..2 {
        let first = json!({"type": "user", "timestamp": iso(t0), "cwd": "/w", "message": {"role": "user", "content": format!("{}{}", "ö".repeat(first_read), "x".repeat(pad))}}).to_string();
        write(&p, &[first, last.clone()]);
        let bytes = std::fs::read(&p).unwrap();
        let at = bytes.len() - first_read;
        if bytes[at] & 0xC0 == 0x80 {
            let mut a = fresh_agent(&p);
            facts::ingest(&mut a, t0 + 10);
            assert!(a.partial, "the read began mid-line");
            assert!(a.last_output_ms > t0, "the whole line after the cut one was read");
            return;
        }
    }
    panic!("no padding put the window start inside a character");
}

// ---- GH #687: escalating runtime steps ----------------------------------------------------------------------

/// One tick of the nudge loop at `t`, the child having written a small reply a minute before (so it stays running and its spend stays tiny).
fn rt_tick(h: &Path, child: &Path, st: &mut State, t: u64, k: u64) -> Env {
    append(child, &[asst(t - MIN, &format!("rt{k}"), 100, 10, json!([{"type": "text", "text": "working"}]), None)]);
    let e = nudge_env(h, t, &[("ANTIHALL_AGENT_NUDGE_RUNTIME", "true")]);
    arm_wake(&e, "parent");
    tick(&e, st);
    e
}

/// The texts of the runtime nudges delivered to the parent so far (queue and wake feed).
fn rt_texts(h: &Path) -> Vec<String> {
    queue(h, "parent")
        .into_iter()
        .chain(wake_rows(h, "parent"))
        .filter_map(|r| r["text"].as_str().map(String::from))
        .filter(|t| t.contains("agent runtime"))
        .collect()
}

fn rt_fired(step: &str) -> u64 {
    crate::metrics::bumped_on_this_thread("agent_runtime_step_fired", &[("step", step)])
}

/// Dogfood 2026-11-20: a Primary's own session row (a workspace-kind row the owner is talking to) got "your next Stop is blocked"
/// about its own runtime. A session whose owner is active is steered by that owner and is never a runtime-nudge target, at any
/// step.
#[test]
fn rt_never_targets_a_session_row_whose_owner_is_active() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("rt-owner-active");
    let n = now0();
    devswarm(&h, n, None);
    let sess_w = h.join(".claude/projects/p/sessW.jsonl");
    for (k, t) in [(1u64, n + 100 * MIN), (2, n + 125 * MIN)] {
        append(&sess_w, &[prompt(t - 2 * MIN, "/wt/x"), asst(t - MIN, &format!("o{k}"), 100, 10, json!([{"type": "text", "text": "on it"}]), None)]);
        let e = nudge_env(&h, t, &[("ANTIHALL_AGENT_NUDGE_RUNTIME", "true")]);
        arm_wake(&e, "sessW");
        drained();
        let mut st = State::default();
        tick(&e, &mut st);
        tick(&e, &mut st);
        let a = agent(&st, "sessW");
        assert!(a.owner_ms >= t - 2 * MIN, "premise: the owner talked to the session lately: {}", a.owner_ms);
        assert_eq!(rt_fired("advise") + rt_fired("order") + rt_fired("block"), 0, "no runtime step for an owner-active session at t={t}");
        assert!(!st.nudges.contains_key("sessW"), "no nudge opened about the session's own row");
    }
}

/// A child WITH outcomes (a commit) and tiny spend: nothing before the first step's minutes, then step 1 (advise) at 45 minutes, in the
/// house format (fact line, then `Do now:`), with no question. The old loop only ever nudged on tokens with no outcome.
#[test]
fn rt_step_1_advise_fires_at_45_minutes_for_an_agent_with_outcomes() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt687-s1");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    rt_tick(&h, &child, &mut st, n + 38 * MIN, 2);
    assert!(
        rt_texts(&h).is_empty() && rt_fired("advise") == 0,
        "nothing before 45 minutes of running (a runtime is measured from the transcript's creation, about n)"
    );
    rt_tick(&h, &child, &mut st, n + 46 * MIN, 3);
    assert_eq!(rt_fired("advise"), 1, "step 1 fired once");
    let t = rt_texts(&h);
    assert_eq!(t.len(), 1, "one delivery: {t:?}");
    assert!(
        t[0].starts_with("⚠️ agent runtime:") && t[0].contains("last outcome") && t[0].contains("\nDo now: get its status and ETA"),
        "house format: {}",
        t[0]
    );
    assert!(!t[0].contains('?') && !t[0].to_lowercase().contains("advisory only"), "no question: {}", t[0]);
    assert!(st.nudges.get("abc").is_some_and(|x| x.trigger == "runtime"), "the nudge is a runtime nudge");
}

/// T-1189: a resumed child's running time and silence are counted from the resume, not from its first launch. Only a message to a
/// child whose turn had ended is a resume: a message into a running turn and the host's own stop-hook line are not.
#[test]
fn rt_a_resumed_child_is_timed_from_its_last_resume() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let line = |ts: u64, meta: bool, origin: &str| {
        let mut v = json!({"type": "user", "timestamp": iso(ts), "isMeta": meta, "message": {"role": "user", "content": "carry on"}});
        if !origin.is_empty() {
            v["origin"] = json!({"kind": origin});
        }
        v.to_string()
    };
    let (h, n, child) = nudge_home("rt-resume");
    drained();
    let mut st = State::default();
    let done = |ts: u64, id: &str| asst(ts, id, 100, 10, json!([{"type": "text", "text": "done"}]), Some("end_turn"));
    append(&child, &[done(n, "e0"), line(n + 1000, true, ""), done(n + 2000, "e1")]);
    rt_tick(&h, &child, &mut st, n + 2 * MIN, 1);
    assert_eq!(agent(&st, "abc").resumed_at, 0, "stop-hook feedback resumes nobody");
    append(&child, &[done(n + 3 * MIN, "e2"), line(n + 100 * MIN, true, "coordinator")]);
    rt_tick(&h, &child, &mut st, n + 102 * MIN, 2);
    assert_eq!(agent(&st, "abc").resumed_at / 1000, (n + 100 * MIN) / 1000);
    assert!(rt_texts(&h).is_empty(), "nothing right after the resume: {:?}", rt_texts(&h));
    append(&child, &[line(n + 120 * MIN, true, "coordinator")]);
    rt_tick(&h, &child, &mut st, n + 121 * MIN, 3);
    assert_eq!(agent(&st, "abc").resumed_at / 1000, (n + 100 * MIN) / 1000, "a message into a running turn is no resume");
    rt_tick(&h, &child, &mut st, n + 146 * MIN, 4);
    let t = rt_texts(&h);
    assert_eq!(t.len(), 1, "the first step, 46 minutes after the resume: {t:?}");
    assert!(t[0].starts_with("⚠️ agent runtime:") && t[0].contains("running 46m"), "{t:?}");
}

/// The token side of a step: 1.0 x the budget (1M) spent SINCE THE LAST OUTCOME fires step 1 long before 45 minutes.
#[test]
fn rt_step_1_fires_on_one_budget_of_tokens_before_45_minutes() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt687-tok");
    drained();
    let mut st = State::default();
    append(&child, &[tool(n + 3 * MIN, "kc", 10, "gc", "Bash", json!({"command": "git commit -m done"})), result(n + 3 * MIN + 1000, "gc", "ok", false)]);
    rt_tick(&h, &child, &mut st, n + 4 * MIN, 1);
    append(&child, &[asst(n + 5 * MIN, "big", 1_100_000, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    rt_tick(&h, &child, &mut st, n + 10 * MIN, 2);
    assert_eq!(rt_fired("advise"), 1, "1.1M tokens since the last outcome >= 1.0 x budget fires step 1 at 10 minutes after it");
}

/// A productive agent (a fresh outcome every 30 minutes) is not nudged on its total runtime or a spend under `token_soft` (#958); past
/// the total token budget it is (#862, `n862_past_the_hard_token_budget_the_nudge_blocks_the_stop`).
#[test]
fn rt_a_productive_long_running_agent_is_not_nudged() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt958-productive");
    drained();
    let mut st = State::default();
    for k in 0..2u64 {
        let (commit, spend) = spend_cycle(&child, k, n + k * 30 * MIN);
        append(&child, &commit);
        append(&child, &spend);
        rt_tick(&h, &child, &mut st, n + k * 30 * MIN + 5 * MIN, k);
    }
    assert_eq!(rt_fired("advise") + rt_fired("order") + rt_fired("block"), 0, "an outcome every 30 minutes and a spend under the soft token budget");
    assert!(rt_texts(&h).is_empty(), "no runtime nudge: {:?}", rt_texts(&h));
}

/// Steps climb: advise, then order (90 min), then block (120 min). An extension moves the agent on to the next step (never back to
/// zero): the extended step does not repeat, the next one fires on its own thresholds even while the extension runs. The block step
/// publishes the escalation the coordinator's Stop reads; an extension with a stated reason lifts it and the reason is recorded.
#[test]
fn rt_steps_climb_extend_moves_on_and_block_gates_the_stop() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt687-climb");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    let mut k = 0;
    let mut at = |st: &mut State, m: u64| {
        k += 1;
        rt_tick(&h, &child, st, n + m * MIN, k)
    };
    at(&mut st, 1); // the tracker sees the commit (the last outcome) a minute after it
    let e = at(&mut st, 46);
    assert_eq!(rt_fired("advise"), 1);
    let ans = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    grant_progress(&mut st, "abc");
    sinks::append(&ans, &json!({"ts": e.now_ms, "child": "abc", "answer": "other", "text": "waiting on a long CI job", "min": 0})).unwrap();
    at(&mut st, 47);
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_runtime_step_acted", &[("step", "advise"), ("action", "extend")]), 1, "acted_on extend counted");
    assert_eq!(st.nudges.get("abc").map(|x| x.reason.clone()).as_deref(), Some("waiting on a long CI job"), "the extend reason is recorded");
    at(&mut st, 80);
    assert_eq!(rt_texts(&h).len(), 1, "an extended step does not repeat, even past its refire time");
    at(&mut st, 92);
    assert_eq!(rt_fired("order"), 1, "step 2 fires on its own threshold, not reset by the extension");
    assert!(rt_texts(&h).last().is_some_and(|t| t.contains("Do now: message it for a status, or request stop")), "{:?}", rt_texts(&h));
    assert!(
        std::fs::read_to_string(h.join(".anti-hall/agent-tracker/runtime-escalations.json")).map_or(true, |b| !b.contains("abc")),
        "no block before step 3"
    );
    let block_env = at(&mut st, 123);
    assert!(rt_escalation_rows(&block_env).iter().any(|r| r["child"] == "abc" && r["last_sent"] == block_env.now_ms));
    assert_eq!(rt_fired("block"), 1, "step 3 fires at 120 minutes");
    let last = rt_texts(&h).last().cloned().unwrap_or_default();
    assert!(last.starts_with("⛔") && last.contains("Do now: request stop: ") && last.contains("or extend it with a stated reason"), "{last}");
    let first = rt_stop(&h);
    assert!(first.contains("\"decision\":\"block\""), "step 3 blocks the coordinator's Stop: {first}");
    grant_progress(&mut st, "abc");
    sinks::append(&ans, &json!({"ts": e.now_ms + 124 * MIN, "child": "abc", "answer": "other", "text": "final integration run", "min": 60})).unwrap();
    at(&mut st, 125);
    let body = std::fs::read_to_string(h.join(".anti-hall/agent-tracker/runtime-escalations.json")).unwrap_or_default();
    assert!(!body.contains("abc"), "an extended block step leaves the Stop check: {body}");
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_runtime_step_acted", &[("step", "block"), ("action", "extend")]), 1);
}

/// GH #689 review P1-1/P1-2: the block step keeps blocking every Stop until the owner acts (stop or extend), on its own count so a
/// repeated-reminder escalation cannot use it up, and the block reads as an order in the house format, never "advisory".
#[test]
fn rt_block_step_blocks_every_stop_until_extended_and_never_says_advisory() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt689-block");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    let mut k = 0;
    let mut at = |st: &mut State, m: u64| {
        k += 1;
        rt_tick(&h, &child, st, n + m * MIN, k)
    };
    at(&mut st, 1); // the tracker sees the commit (the last outcome) a minute after it
    let e = at(&mut st, 123);
    assert_eq!(rt_fired("block"), 1, "the block step fired");
    at(&mut st, 124); // the escalation is published by the next follow
    let stops: Vec<String> = (0..3).map(|_| rt_stop(&h)).collect();
    for (i, s) in stops.iter().enumerate() {
        assert!(s.contains("\"decision\":\"block\""), "Stop {i} is still blocked until the owner acts: {s}");
        assert!(!s.to_lowercase().contains("advisory") && !s.contains("auto-killed"), "an order, not advisory: {s}");
        assert!(s.contains("Stop stays blocked until you act") && s.contains("stop it, or extend it"), "the fact and the action in view: {s}");
    }
    let ans = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    grant_progress(&mut st, "abc");
    sinks::append(&ans, &json!({"ts": e.now_ms, "child": "abc", "answer": "other", "text": "final integration run", "min": 60})).unwrap();
    at(&mut st, 126);
    assert!(!rt_stop(&h).contains("decision"), "an extended block step lets the Stop pass");
}

/// GH #689 review P2: a runtime extension with no stated reason holds only the shortest time even when an earlier `wrong` report left
/// text in the nudge's reason.
#[test]
fn rt_snooze_without_a_reason_ignores_a_stale_reason() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt689-stale");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    let e = rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "wrong", "text": "an old explanation", "min": 0})).unwrap();
    grant_progress(&mut st, "abc");
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "snooze", "text": "", "min": 60})).unwrap();
    rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let nd = st.nudges.get("abc").expect("the nudge stays open");
    assert!(nd.reason.is_empty(), "the stale reason is dropped: {:?}", nd.reason);
    assert_eq!(nd.snooze_min, 10, "no reason = the shortest hold (snooze_min_min), not the asked 60");
}

/// #828: a snooze given to a runtime nudge holds across the nudge closing (the child leaving "running" for a moment) and reopening: no
/// new nudge (and no new ref) about that child until the snooze runs out.
#[test]
fn rt_snooze_holds_a_reopened_runtime_nudge_until_it_runs_out() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt784-reopen");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    let e = rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    let first = st.nudges.get("abc").expect("step 1 opens").ref_id.clone();
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    grant_progress(&mut st, "abc");
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "snooze", "text": "the export is still running", "min": 60})).unwrap();
    rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    assert!(st.nudge_snooze.keys().any(|k| k.starts_with("abc|")), "the snooze is kept per child and trigger");
    // the nudge closes as finished (the child left "running" for a moment); the snooze must survive it
    nudge::close_finished(&e, &mut st, "abc");
    assert!(st.nudges.is_empty());
    assert!(st.nudge_snooze.keys().any(|k| k.starts_with("abc|")), "a momentary finish keeps the snooze");
    // the child runs again: inside the snooze no new nudge opens, so no new ref
    rt_tick(&h, &child, &mut st, n + 50 * MIN, 4);
    rt_tick(&h, &child, &mut st, n + 90 * MIN, 5);
    assert!(!st.nudges.contains_key("abc"), "held for the snooze period; first ref was {first}");
    // after the snooze ran out the next step opens a new nudge
    rt_tick(&h, &child, &mut st, n + 120 * MIN, 6);
    assert!(st.nudges.get("abc").is_some_and(|nd| nd.ref_id != first), "a new nudge once the snooze is over");
}

/// A nudge that carries Jev decisions reports its final outcome against each when it closes (the Jev report joins on the hash).
#[test]
fn a_closed_nudge_reports_its_outcome_against_the_jev_decisions_behind_it() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("nudge-jev-outcome");
    let _lane = crate::jev::testkit::install_scripted(&h, &[("ANTIHALL_JEV", "1")], vec![]);
    let e = env(&h, now0());
    let mut st = State::default();
    let jev = vec![("agentWaste".to_string(), "hw".to_string()), ("nudgeReply".to_string(), "hr".to_string())];
    st.nudges.insert("abc".into(), nudge::Nudge { child: "abc".into(), jev, said_not_done: 1, ..nudge::Nudge::default() });
    nudge::close_finished(&e, &mut st, "abc");
    let rows: Vec<Value> = crate::jev::testkit::log_rows(&h).into_iter().filter(|r| r["type"] == "outcome").collect();
    let got: Vec<(String, String, String, String)> = rows
        .iter()
        .map(|r| {
            (r["id"].as_str().unwrap().into(), r["h"].as_str().unwrap().into(), r["outcome"].as_str().unwrap().into(), r["source"].as_str().unwrap().into())
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("agentWaste".into(), "hw".into(), "said_not_done".into(), "nudge".into()),
            ("nudgeReply".into(), "hr".into(), "said_not_done".into(), "nudge".into())
        ]
    );
}

/// #828: a snooze given to a health nudge holds across that nudge closing as finished (the child not running for a tick, as a workspace
/// or a main session between two turns) and the flag re-raising on the next turn: no new nudge (and no new ref) inside the snooze.
#[test]
fn health_snooze_holds_across_a_finished_close() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("h828-finished");
    let mut st = State::default();
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
        e
    };
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    let e = tick_at(&mut st, n + 18 * MIN);
    let first = st.nudges.get("abc").expect("the waste flag opens a health nudge").clone();
    // nudge_env turns the runtime steps off, so this is a health trigger (waste), opened by open_new
    grant_progress(&mut st, "abc");
    answer_snooze(&e, "abc", 240);
    let e = tick_at(&mut st, n + 19 * MIN);
    assert!(st.nudge_snooze.contains_key(&format!("abc|{}", first.trigger)), "the snooze is kept per child and trigger");
    nudge::close_finished(&e, &mut st, "abc");
    assert!(st.nudges.is_empty());
    assert!(st.nudge_snooze.contains_key(&format!("abc|{}", first.trigger)), "a finished close keeps the health snooze");
    // the next turn re-raises the same flag inside the 240 min snooze: held, no new nudge
    let b = n + 45 * MIN;
    let (commit, spend) = spend_cycle(&child, 1, b);
    append(&child, &commit);
    tick_at(&mut st, b + MIN);
    append(&child, &spend);
    tick_at(&mut st, b + 18 * MIN);
    assert!(!st.nudges.contains_key("abc"), "held by the snooze; first ref was {}", first.ref_id);
}

/// #972 wave 2 (item 6): a snooze the parent gave a HEALTH nudge (`agents nudge <child> snooze 45`) holds every nag about the child, the
/// runtime step too: no runtime nudge opens, and no open one refires or climbs, while it runs. Once it runs out the runtime step fires
/// again (true positive).
#[test]
fn n972_a_health_snooze_holds_the_runtime_nudge_until_it_runs_out() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("n972-health-snooze-rt");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    // a 45-minute snooze recorded on a health nudge (waste), which has since closed
    st.nudge_snooze.insert("abc|waste".into(), nudge::Snooze { until: n + 60 * MIN, snoozes: 1, min: 45, held: 0 });
    rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    assert_eq!(rt_fired("advise"), 0, "the health snooze holds the runtime step: {:?}", rt_texts(&h));
    assert!(!st.nudges.contains_key("abc"), "no runtime nudge opens inside the snooze");
    // an open runtime nudge does not climb a step inside a snooze the parent gave a health nudge either
    rt_tick(&h, &child, &mut st, n + 61 * MIN, 3);
    assert_eq!(rt_fired("advise"), 1, "the snooze ran out: the runtime step fires (true positive)");
    let delivered = rt_texts(&h).len();
    st.nudge_snooze.insert("abc|waste".into(), nudge::Snooze { until: n + 200 * MIN, snoozes: 2, min: 120, held: 0 });
    rt_tick(&h, &child, &mut st, n + 95 * MIN, 4);
    rt_tick(&h, &child, &mut st, n + 125 * MIN, 5);
    assert_eq!(rt_fired("order") + rt_fired("block"), 0, "no step climbs inside the snooze: {:?}", rt_texts(&h));
    assert_eq!(rt_texts(&h).len(), delivered, "no refire inside the snooze: {:?}", rt_texts(&h));
}

/// #972: an open health nudge's reminder is held by a snooze the parent gave the same child under ANOTHER trigger, and fires again
/// once that snooze runs out.
#[test]
fn n972_a_snooze_on_another_trigger_holds_the_health_reminder() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("n972-two-triggers");
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
    };
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    tick_at(&mut st, n + 18 * MIN);
    let open = st.nudges.get("abc").expect("the waste nudge opens");
    assert_eq!(open.trigger, "waste");
    let before = open.reminders;
    // the parent snoozed a different trigger of the same child
    st.nudge_snooze.insert("abc|stuck".into(), nudge::Snooze { until: n + 60 * MIN, snoozes: 1, min: 45, held: 0 });
    for m in [35, 50] {
        tick_at(&mut st, n + m * MIN);
    }
    assert_eq!(st.nudges.get("abc").map_or(0, |x| x.reminders), before, "no reminder inside the snooze");
    tick_at(&mut st, n + 65 * MIN);
    assert!(
        st.nudges.get("abc").map_or(0, |x| x.reminders) > before,
        "the snooze ran out: the reminder fires again: {:?}",
        st.nudges.get("abc").map(|x| (x.reminders, x.last_sent, x.answer_class.clone(), x.snooze_until))
    );
}

/// #972: a parent that answered by snoozing another trigger is not counted as ignoring: the first reminder after that snooze runs out
/// leaves `ignored` alone; a later unanswered one counts.
#[test]
fn n972_a_reminder_after_another_trigger_snooze_is_not_an_ignored_one() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("n972-ignored");
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    let tick_at = |st: &mut State, t: u64| {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        tick(&e, st);
    };
    tick_at(&mut st, n + MIN);
    append(&child, &spend);
    tick_at(&mut st, n + 18 * MIN);
    let before = st.nudges.get("abc").expect("the waste nudge opens").reminders;
    let ignored0 = st.nudges.get("abc").map_or(0, |x| x.ignored);
    st.nudge_snooze.insert("abc|stuck".into(), nudge::Snooze { until: n + 60 * MIN, snoozes: 1, min: 45, held: 0 });
    for m in [35, 50] {
        tick_at(&mut st, n + m * MIN);
    }
    tick_at(&mut st, n + 65 * MIN);
    let x = st.nudges.get("abc").expect("still open");
    assert!(x.reminders > before, "the reminder fired after the snooze");
    assert_eq!(x.ignored, ignored0, "the first reminder after a snooze is not an ignored one");
    tick_at(&mut st, n + 85 * MIN);
    let x = st.nudges.get("abc").expect("still open");
    assert_eq!(x.ignored, ignored0 + 1, "a later unanswered reminder counts");
}

/// Message answers are counted per step, and a `wrong` report is counted without closing or changing the nudge.
#[test]
fn rt_msg_and_wrong_are_counted_per_step() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt687-acts");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    let e = rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "wrong", "text": "it is waiting on CI", "min": 0})).unwrap();
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "msg", "text": "status", "min": 0})).unwrap();
    rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let c = |a: &str| crate::metrics::bumped_on_this_thread("agent_runtime_step_acted", &[("step", "advise"), ("action", a)]);
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_runtime_step_reported_wrong", &[("step", "advise")]), 1);
    assert_eq!((c("msg"), c("stop"), c("extend")), (1, 0, 0));
    assert!(st.nudges.contains_key("abc"), "the report left the nudge open");
}

/// The existing 0-outcome rule keeps firing but is worded in the house format: a fact line, then `Do now:`, and no question.
#[test]
fn zero_outcome_nudge_uses_the_house_format_without_a_question() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("rt687-zero");
    let mut st = State::default();
    let (commit, spend) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    let e = nudge_env(&h, n + MIN, &[]);
    arm_wake(&e, "parent");
    tick(&e, &mut st);
    append(&child, &spend);
    let e = nudge_env(&h, n + 18 * MIN, &[]);
    arm_wake(&e, "parent");
    tick(&e, &mut st);
    let nd = st.nudges.get("abc").expect("the 0-outcome nudge still opens");
    assert_eq!(nd.trigger, "waste");
    assert!(
        nd.last_text.starts_with("⚠️ agent health:") && nd.last_text.contains("looks unhealthy") && nd.last_text.contains("\nDo now: "),
        "{}",
        nd.last_text
    );
    assert!(!nd.last_text.contains("Do you want"), "no question: {}", nd.last_text);
}

// ---- spent-token waste categories (GH #884): cache expiry and poke turns -----------------------------------------------------------

/// An assistant line with the full cache usage. `usage` = (new input, output, cache read, cache creation).
fn asst_cache(ts: u64, mid: &str, usage: (u64, u64, u64, u64), blocks: Value, stop: Option<&str>) -> String {
    json!({"type": "assistant", "timestamp": iso(ts), "message": {"id": mid, "role": "assistant", "stop_reason": stop, "content": blocks,
        "usage": {"input_tokens": usage.0, "output_tokens": usage.1, "cache_read_input_tokens": usage.2, "cache_creation_input_tokens": usage.3}}})
    .to_string()
}

/// A user line the host sent on its own (a finished background task).
fn wake(ts: u64, kind: &str) -> String {
    json!({"type": "user", "timestamp": iso(ts), "origin": {"kind": kind}, "message": {"role": "user", "content": "<task-notification>done</task-notification>"}}).to_string()
}

fn waste_count(category: &str) -> (u64, u64) {
    let l = [("category", category), ("source", "transcript")];
    (crate::metrics::bumped_on_this_thread("waste_events_total", &l), crate::metrics::bumped_on_this_thread("waste_tokens_total", &l))
}

fn run_waste(tag: &str, lines: Vec<String>, now_shift: u64) {
    let h = home(tag);
    let n = now0();
    write(&sess(&h, "s1"), &lines);
    crate::metrics::reset_this_thread();
    let mut st = State::default();
    ticks(&h, &mut st, &[n + now_shift, n + now_shift + MIN]);
}

#[test]
fn a_turn_that_rebuilds_its_cache_after_an_idle_gap_is_cache_expiry_waste() {
    let n = now0();
    let text = json!([{"type": "text", "text": "ok"}]);
    let call =
        |ts, mid: &str, usage| asst_cache(ts, mid, usage, json!([{"type": "tool_use", "id": "u1", "name": "Bash", "input": {"command": "sleep 400"}}]), None);
    let dup = asst_cache(n - 10 * MIN, "m2", (10, 50, 2_000, 60_000), text.clone(), Some("end_turn"));
    run_waste(
        "cacheexp",
        vec![
            prompt(n - 30 * MIN, "/w"),
            call(n - 20 * MIN, "m1", (10, 30, 60_000, 500)),
            result(n - 13 * MIN, "u1", "ok", false),
            // 10 minutes after the previous line: the cache expired and the whole context was written again
            dup.clone(),
            dup, // the transcript repeats a message's usage on every line: counted once
            // 1 minute later, big cache creation but no gap: no expiry
            asst_cache(n - 9 * MIN, "m3", (10, 50, 2_000, 60_000), text.clone(), None),
            // a 6 minute gap but the context was read from the cache, not rebuilt: no expiry
            asst_cache(n - 3 * MIN, "m4", (10, 50, 60_000, 900), text, Some("end_turn")),
        ],
        0,
    );
    assert_eq!(waste_count("cache_expiry"), (1, 60_000), "one expiry, counted in cache-creation tokens, the repeated line once");
    assert_eq!(waste_count("poke_turn"), (0, 0));
}

#[test]
fn a_gap_inside_the_ttl_and_the_first_turn_of_a_transcript_are_not_cache_expiry() {
    let n = now0();
    let t = json!([{"type": "text", "text": "ok"}]);
    run_waste(
        "cachefresh",
        vec![
            prompt(n - 30 * MIN, "/w"),
            // the first message has nothing before it: its cache creation is the session start, not an expiry
            asst_cache(n - 20 * MIN, "m1", (10, 30, 0, 90_000), t.clone(), None),
            asst_cache(n - 17 * MIN, "m2", (10, 30, 0, 90_000), t, Some("end_turn")),
        ],
        0,
    );
    assert_eq!(waste_count("cache_expiry"), (0, 0));
}

#[test]
fn a_transcript_read_long_after_it_was_written_is_not_counted() {
    let n = now0();
    let t = json!([{"type": "text", "text": "ok"}]);
    // the engine reads it 3 hours later (agent_waste.limits.count_max_age_ms is 1 hour): history is not news
    run_waste(
        "cacheold",
        vec![
            prompt(n - 30 * MIN, "/w"),
            asst_cache(n - 20 * MIN, "m1", (10, 30, 60_000, 500), t.clone(), None),
            asst_cache(n - 10 * MIN, "m2", (10, 50, 2_000, 60_000), t, Some("end_turn")),
        ],
        180 * MIN,
    );
    assert_eq!(waste_count("cache_expiry"), (0, 0));
}

#[test]
fn a_woken_turn_with_no_tool_call_is_a_poke_turn_and_other_turns_are_not() {
    let n = now0();
    let t = json!([{"type": "text", "text": "noted"}]);
    let tool_call = json!([{"type": "tool_use", "id": "u9", "name": "Bash", "input": {"command": "ls"}}]);
    run_waste(
        "poke",
        vec![
            prompt(n - 40 * MIN, "/w"),
            asst_cache(n - 39 * MIN, "a1", (10, 20, 1_000, 0), t.clone(), Some("end_turn")),
            // a wake, answered with text only: a poke (weighted tokens: 100 in + 40 out + 0 created + 10% of 20000 read)
            wake(n - 30 * MIN, "task-notification"),
            asst_cache(n - 29 * MIN, "a2", (100, 40, 20_000, 0), t.clone(), Some("end_turn")),
            // a wake answered with a tool call: it did work, no poke
            wake(n - 20 * MIN, "task-notification"),
            asst_cache(n - 19 * MIN, "a3", (100, 40, 20_000, 0), tool_call, None),
            result(n - 18 * MIN, "u9", "ok", false),
            asst_cache(n - 17 * MIN, "a4", (100, 40, 20_000, 0), t.clone(), Some("end_turn")),
            // the owner's own prompt answered with text only: not a wake
            json!({"type": "user", "timestamp": iso(n - 10 * MIN), "origin": {"kind": "human"}, "message": {"role": "user", "content": "status?"}}).to_string(),
            asst_cache(n - 9 * MIN, "a5", (100, 40, 20_000, 0), t.clone(), Some("end_turn")),
            // an automatic continuation answered with text only: a second poke
            wake(n - 5 * MIN, "auto-continuation"),
            asst_cache(n - 4 * MIN, "a6", (50, 10, 0, 0), t, Some("end_turn")),
        ],
        0,
    );
    assert_eq!(waste_count("poke_turn"), (2, (100 + 40 + 2_000) + (50 + 10)), "two pokes, counted in weighted tokens");
}

/// GH #884: a tool-less woken turn is counted against whoever woke it, by a bounded sender word (never an id): the wake-watch line for
/// new mesh mail is the Primary's (or a peer's) message, a native wake prompt is anti-hall's own wake, anything else is the host.
#[test]
fn a_poke_turn_is_counted_against_the_sender_of_its_wake() {
    let n = now0();
    let t = json!([{"type": "text", "text": "noted"}]);
    let note = |ts: u64, body: &str| {
        json!({"type": "user", "timestamp": iso(ts), "origin": {"kind": "task-notification"}, "message": {"role": "user", "content": body}}).to_string()
    };
    run_waste(
        "pokesender",
        vec![
            prompt(n - 40 * MIN, "/w"),
            asst_cache(n - 39 * MIN, "a1", (10, 20, 1_000, 0), t.clone(), Some("end_turn")),
            note(n - 30 * MIN, "<task-notification><event>[wake-watch] new mesh mail for child w1: mesh-direct direct total 4 -> 5 (+1). Drain your own inbox on your next turn.</event></task-notification>"),
            asst_cache(n - 29 * MIN, "a2", (100, 40, 0, 0), t.clone(), Some("end_turn")),
            // a native wake prompt carries no origin: it is still a wake
            json!({"type": "user", "timestamp": iso(n - 20 * MIN), "message": {"role": "user", "content": "anti-hall wake: a mesh message is waiting for workspace w1."}}).to_string(),
            asst_cache(n - 19 * MIN, "a3", (50, 10, 0, 0), t.clone(), Some("end_turn")),
            wake(n - 10 * MIN, "task-notification"),
            asst_cache(n - 9 * MIN, "a4", (30, 10, 0, 0), t, Some("end_turn")),
        ],
        0,
    );
    let by = |s: &str| {
        (
            crate::metrics::bumped_on_this_thread("poke_turns_by_sender", &[("sender", s)]),
            crate::metrics::bumped_on_this_thread("poke_tokens_by_sender", &[("sender", s)]),
        )
    };
    assert_eq!(by("mesh_mail"), (1, 140), "the wake-watch mail line");
    assert_eq!(by("native_wake"), (1, 60), "the native wake prompt");
    assert_eq!(by("host"), (1, 40), "a finished background task");
    assert_eq!(waste_count("poke_turn"), (3, 240), "every one is still a poke_turn");
}

#[test]
fn the_waste_categories_are_registered_and_listed_in_the_status_words() {
    assert!(crate::metrics::is_registered("waste_events_total") && crate::metrics::is_registered("waste_tokens_total"));
    let words = defaults::raw("agent_waste.categories");
    assert_eq!((words.str_field("cache_expiry"), words.str_field("poke_turn")), ("cache_expiry", "poke_turn"));
    assert_eq!(defaults::raw("agent_waste.status_words").str_field("key"), "waste");
}

// ---- GH #923: health and runtime nudges no longer misfire on fresh, snoozed or stopped children ------------------------------------

/// Tick the tracker once at `t` (so the child is seen), then raise `sig` on child `abc` by hand and run the nudge loop at `t2`.
fn raise_and_nudge(h: &Path, st: &mut State, sig: &str, t: u64, t2: u64) {
    let e = nudge_env(h, t, &[]);
    arm_wake(&e, "parent");
    tick(&e, st);
    let a = st.agents.get_mut("abc").expect("the child is tracked");
    a.flags.insert(sig.into(), Flag { since: t, text: "Bash mkdir out".into(), ..Flag::default() });
    let e2 = nudge_env(h, t2, &[]);
    arm_wake(&e2, "parent");
    nudge::tick(&e2, st);
}

fn supp(reason: &str) -> u64 {
    crate::metrics::bumped_on_this_thread("agent_nudge_suppressed", &[("reason", reason)])
}

/// #923 item 1: a child a couple of minutes old is never called unhealthy for a quiet-type signal; the same signal on an older child
/// still nudges (a true positive), and so does a loop at any age.
#[test]
fn n923_a_fresh_child_gets_no_health_nudge_but_an_old_one_and_a_loop_do() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, _child) = nudge_home("n923-young");
    drained();
    let mut st = State::default();
    raise_and_nudge(&h, &mut st, "idle_open_task", n + MIN, n + 2 * MIN);
    assert!(!st.nudges.contains_key("abc"), "a 2 minute old child was nudged");
    assert_eq!(supp("young"), 1, "the young suppression is counted once");
    nudge::tick(&nudge_env(&h, n + 3 * MIN, &[]), &mut st);
    assert_eq!(supp("young"), 1, "and not again per tick");
    st.agents.remove("abc");
    nudge::tick(&nudge_env(&h, n + 4 * MIN, &[]), &mut st);
    assert!(st.nudge_supp_seen.is_empty(), "a counted suppression is forgotten with its child: {:?}", st.nudge_supp_seen);
    // a loop is a true positive at any age
    let (h2, n2, _c2) = nudge_home("n923-young-loop");
    let mut st2 = State::default();
    raise_and_nudge(&h2, &mut st2, "looping", n2 + MIN, n2 + 2 * MIN);
    assert!(st2.nudges.contains_key("abc"), "a looping child must be nudged at any age");
    // an old child with an open task and a long idle is a true positive
    let (h3, n3, _c3) = nudge_home("n923-old-idle");
    let mut st3 = State::default();
    raise_and_nudge(&h3, &mut st3, "idle_open_task", n3 + 30 * MIN, n3 + 31 * MIN);
    assert!(st3.nudges.contains_key("abc"), "a long-idle child with an open task must be nudged");
}

/// T-1170: a nudge always says why. A loop is named by its call and count even while the child keeps writing output; with nothing to say
/// no nudge opens, and that is counted once.
#[test]
fn t1170_a_loop_nudge_names_the_loop_and_a_nudge_with_no_reason_is_not_sent() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let run = |tag: &str, text: &str| {
        let (h, n, _child) = nudge_home(tag);
        drained();
        let mut st = State::default();
        let e = nudge_env(&h, n + MIN, &[]);
        arm_wake(&e, "parent");
        tick(&e, &mut st);
        let a = st.agents.get_mut("abc").expect("the child is tracked");
        a.last_output_ms = n + 2 * MIN; // it writes all the time: neither idle nor stuck
        a.flags.insert("looping".into(), Flag { since: n + MIN, evidence: 6, text: text.into(), ..Flag::default() });
        let e = nudge_env(&h, n + 2 * MIN, &[]);
        arm_wake(&e, "parent");
        nudge::tick(&e, &mut st);
        nudge::tick(&nudge_env(&h, n + 3 * MIN, &[]), &mut st);
        let ev = st.nudges.get("abc").map(|x| x.ev_text.clone());
        crate::discard::harmless(std::fs::remove_dir_all(&h)); // keep: cleanup
        ev
    };
    let ev = run("t1170-loop", "Bash cargo test -p demo").expect("a loop is nudged");
    assert!(ev.contains("6 times") && ev.contains("cargo test -p demo"), "{ev}");
    let before = supp("no_evidence");
    assert_eq!(run("t1170-empty", ""), None, "no reason, no nudge");
    assert_eq!(supp("no_evidence"), before + 1, "counted once");
}

/// #923 item 1: past the minimum age a child with no outcome yet still gets the first-outcome grace.
#[test]
fn n923_a_child_with_no_outcome_yet_waits_out_the_first_outcome_grace() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, _child) = nudge_home("n923-first");
    drained();
    let mut st = State::default();
    raise_and_nudge(&h, &mut st, "idle_open_task", n + 11 * MIN, n + 12 * MIN);
    assert!(!st.nudges.contains_key("abc"), "no outcome yet, inside the first-outcome grace");
    assert_eq!(supp("first_outcome"), 1);
    nudge::tick(&nudge_env(&h, n + 20 * MIN, &[]), &mut st);
    assert!(st.nudges.contains_key("abc"), "the grace is over: nudged");
}

/// #923 item 5: the evidence names a call as stuck only once it has run past the configured time.
#[test]
fn n923_stuck_on_names_only_a_call_that_ran_past_the_configured_time() {
    let (h, n, _child) = nudge_home("n923-stuck");
    let mut st = State::default();
    ticks(&h, &mut st, &[n + MIN]);
    let mut a = st.agents.get("abc").cloned().unwrap();
    let f = Flag { text: "Bash mkdir out".into(), ..Flag::default() };
    let stuck_ms = defaults::raw("agent_nudge.grace").get("stuck_ms").and_then(crate::defaults::V::as_integer).unwrap() as u64;
    a.last_output_ms = n;
    let (young, ..) = nudge::evidence_for_tests(&a, "hung", &f, n + stuck_ms / 2);
    assert!(!young.contains("stuck on"), "a short quiet is not stuck: {young}");
    let (old, ..) = nudge::evidence_for_tests(&a, "hung", &f, n + stuck_ms + MIN);
    assert!(old.contains("stuck on: Bash mkdir out"), "a call quiet past the time is: {old}");
}

/// #958: a merge run with an env assignment, a timeout and nice in front counts like a bare `gh pr merge` (the commit and push patterns
/// already allowed that prefix; the merge pattern did not, so a merging agent showed no outcome).
#[test]
fn a_merge_behind_an_env_timeout_and_nice_prefix_is_a_shipped_outcome() {
    for (i, cmd) in
        ["gh pr merge 5 --squash", "GH_TOKEN=x gh pr merge 5 --squash", "GH_TOKEN=x timeout 60 nice -n 10 gh pr merge 5 --squash"].into_iter().enumerate()
    {
        let h = home(&format!("merge-prefix-{i}"));
        let n = now0();
        write(
            &sess(&h, "s1"),
            &[
                prompt(n - 9 * MIN, "/w"),
                tool(n - 8 * MIN, "m1", 100, "u1", "Bash", json!({"command": cmd})),
                result(n - 7 * MIN, "u1", "Merged pull request #5", false),
            ],
        );
        let mut st = State::default();
        ticks(&h, &mut st, &[n - 6 * MIN]);
        assert_eq!(agent(&st, "s1").shipped, 1, "`{cmd}` is one shipped merge");
    }
}

/// #951 (#958), T-1189: a waste nudge about an agent that HAS outcomes says "no new outcome" with the age of the last one (never the
/// age of the flag, and no age under a minute), never "0 outcomes", and shows the
/// lifetime count, so the figure cannot be read as the agent's total.
#[test]
fn p951_the_waste_evidence_says_no_new_outcome_and_shows_the_lifetime_outcomes() {
    let (h, n, _child) = nudge_home("p951-waste");
    let mut st = State::default();
    ticks(&h, &mut st, &[n + MIN]);
    let mut a = st.agents.get("abc").cloned().unwrap();
    let s = |t: u64, tin: u64| Sample { t, tin, tout: 0, tcr: 0, tcw: 0, tools: 0, progress: 3 };
    a.samples = vec![s(n, 0), s(n + 10 * MIN, 400_000)];
    a.progress = 3;
    // an outcome after the agent's start (one before it counts from the start), 12 minutes before the reading
    a.progress_at = n + 2 * MIN;
    let f = Flag { since: n + 14 * MIN, base_progress: 3, text: "waste".into(), ..Flag::default() };
    let (ev, ..) = nudge::evidence_for_tests(&a, "waste", &f, n + 14 * MIN);
    assert!(ev.contains("no new outcome (last one 12m ago)") && ev.contains("3 outcomes in its lifetime"), "{ev}");
    assert!(!ev.contains("0s ago"), "{ev}");
    assert!(!ev.contains("0 outcomes"), "{ev}");
}

/// #923 item 3: a snooze recorded for a runtime nudge holds the next step until it runs out, then the step fires.
#[test]
fn n923_a_runtime_snooze_holds_the_next_step_until_it_runs_out() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("n923-snooze");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    let e = rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    assert_eq!(rt_fired("advise"), 1);
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    grant_progress(&mut st, "abc");
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "snooze", "text": "waiting on CI", "min": 60})).unwrap();
    rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    rt_tick(&h, &child, &mut st, n + 92 * MIN, 4); // the order step's own threshold (90 min) is inside the snooze (until ~107 min)
    assert_eq!(rt_fired("order"), 0, "a step must not fire inside a recorded snooze");
    assert!(supp("snoozed") >= 1, "the held step is counted");
    rt_tick(&h, &child, &mut st, n + 110 * MIN, 5);
    assert_eq!(rt_fired("order"), 1, "once the snooze ran out the step fires on its own threshold");
}

/// #923 item 4: a child its launching session just stopped (the stop not answered yet) is not nudged; one nobody stopped is.
#[test]
fn n923_a_child_with_a_pending_stop_gets_no_nudge() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, _child) = nudge_home("n923-stop");
    drained();
    append(&sess(&h, "parent"), &[tool(n + 29 * MIN, "ps", 5, "toolu_stop", "TaskStop", json!({"task_id": "abc"}))]);
    let mut st = State::default();
    raise_and_nudge(&h, &mut st, "idle_open_task", n + 30 * MIN, n + 31 * MIN);
    assert!(!st.nudges.contains_key("abc"), "a child with a TaskStop in flight was nudged");
    assert_eq!(supp("stop_pending"), 1);
    // bounded: a stop that never gets an answer holds the child once only, then it is nudged as before
    let stop_hold = defaults::raw("agent_nudge.grace").get("stop_hold_ms").and_then(crate::defaults::V::as_integer).unwrap() as u64;
    let e = nudge_env(&h, n + 31 * MIN + stop_hold + MIN, &[]);
    arm_wake(&e, "parent");
    nudge::tick(&e, &mut st);
    assert!(st.nudges.contains_key("abc"), "an unanswered stop silenced the child past stop_hold_ms");
    assert_eq!(supp("stop_pending"), 1, "held once only");
}

/// #923 review: the stop hold is its own map, so a busy verdict of the health judge (nudge_hold) never holds a runtime step; and the
/// runtime text labels its token figure as weighted (cache reads count agent_tracker.limits.cache_read_pct percent), not raw.
#[test]
fn n923_a_busy_health_hold_does_not_hold_a_runtime_step_and_the_tokens_are_labelled() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("n923-busy-rt");
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1); // the tracker sees the commit (the last outcome) a minute after it
    st.nudge_hold.insert("abc".into(), n + 46 * MIN + 30_000); // a busy hold (within health_recheck_ms, so not read as a legacy done hold)
    rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    assert_eq!(rt_fired("advise"), 1, "a busy health hold must not hold the runtime step");
    let pct = crate::agents::lim("cache_read_pct");
    let texts = rt_texts(&h);
    assert!(texts.iter().any(|t| t.contains(&format!("tokens (cache reads count {pct}%)"))), "the token figure is not labelled: {texts:?}");
}

#[test]
fn a_task_with_a_stated_blocked_on_reason_is_held_not_negligence_in_every_tick_signal() {
    let n = now0();
    let late = [n, n + 16 * MIN, n + 17 * MIN];
    let task = |m: Value| json!({"id": "1", "subject": "Choose disk items", "status": "in_progress", "owner": "", "blockedBy": [], "metadata": m});
    // in progress with a reason: silent in inprogress_waiting and idle_no_agents
    let h = home("ipw-held");
    task_file(&h, SID, task(json!({"blockedOn": "owner: choose which disk items to delete"})));
    working_session(&h, n, reads(n - 5 * MIN, 2, "r"));
    let mut st = State::default();
    ticks(&h, &mut st, &late);
    assert!(compliance_rows(&h, "inprogress_waiting").is_empty(), "held: {:?}", queue(&h, SID));
    // the same task with null / empty / blank blockedOn still fires
    for (i, m) in [json!({"blockedOn": null}), json!({"blockedOn": ""}), json!({"blockedOn": "  "}), json!({})].into_iter().enumerate() {
        let h = home(&format!("ipw-open-{i}"));
        task_file(&h, SID, task(m.clone()));
        working_session(&h, n, reads(n - 5 * MIN, 2, "r"));
        let mut st = State::default();
        ticks(&h, &mut st, &late);
        assert_eq!(compliance_rows(&h, "inprogress_waiting").len(), 1, "{m}: {:?}", queue(&h, SID));
    }
    // idle main session: a held in-progress or pending task is not dispatchable, an unheld one is
    let h = home("held-dispatch");
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "Held pending", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "owner decision"}}),
    );
    task_file(&h, SID, task(json!({"blockedOn": "owner: pick"})));
    main_session(&h, SID, n, 15, "done for now");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(queue(&h, SID).iter().all(|r| r["signal"] != "idle_no_agents" && r["signal"] != "underparallel"), "{:?}", queue(&h, SID));
    let e = env(&h, n + 2 * MIN);
    let ts = compliance::session_tasks(&e, SID);
    assert!(ts.iter().all(|t| t.held));
    assert!(compliance::dispatchable(&ts, &st, &st.agents[SID], e.now_ms).is_empty());
    let h = home("unheld-dispatch");
    task_file(&h, SID, json!({"id": "1", "subject": "Free pending", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": null}}));
    let e = env(&h, n);
    let ts = compliance::session_tasks(&e, SID);
    assert!(!ts[0].held);
}

// ---- lead waiting on finished teammates (GH #958, 2026-11-23 incident) ----

/// A teammate of `parent` that finished its turn `done_min` minutes ago.
fn finished_sub(h: &Path, parent: &str, n: u64, done_min: u64) {
    write(
        &sub_path(h, parent),
        &[prompt(n - 80 * MIN, "/w"), asst(n - done_min * MIN, "s1", 5, 5, json!([{"type": "text", "text": "report: all green"}]), Some("end_turn"))],
    );
    std::fs::write(h.join(format!(".claude/projects/p/{parent}/subagents/agent-w1.meta.json")), r#"{"description":"gate worker"}"#).unwrap();
}

fn lead_rows(h: &Path, key: &str) -> Vec<Value> {
    wake_rows(h, key).into_iter().filter(|r| r["signal"] == "lead_waiting_on_done").collect()
}

#[test]
fn an_idle_lead_with_finished_teammates_and_blocked_on_tasks_is_woken_by_the_tick_alone_and_escalates_when_ignored() {
    let n = now0();
    let h = home("lead-wait");
    // every open task carries a stated blockedOn reason and is owned by the finished teammate (the incident shape)
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "Release pipeline", "status": "in_progress", "owner": "w1", "blockedBy": [], "metadata": {"blockedOn": "EXECUTING merge via the land flow"}}),
    );
    task_file(
        &h,
        SID,
        json!({"id": "2", "subject": "Final verify", "status": "pending", "owner": "w1", "blockedBy": [], "metadata": {"blockedOn": "waits on the release"}}),
    );
    main_session(&h, SID, n, 20, "waiting on the lanes");
    finished_sub(&h, SID, n, 15);
    let mut st = State::default();
    // N = min_ms 10 min idle + confirm_ticks 2: the wake row is there within 4 minutes of ticks, with no prompt
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    let first = lead_rows(&h, SID);
    assert_eq!(first.len(), 1, "{:?}", wake_rows(&h, SID));
    let t = first[0]["text"].as_str().unwrap();
    assert!(t.contains("Do now:") && t.contains("gate worker") && t.contains("read their results"), "{t}");
    // ignored: the same signal repeats every cooldown and turns into an order, never 8 hours of silence
    let mut at = n + 2 * MIN;
    for _ in 0..4 {
        at += 21 * MIN;
        ticks(&h, &mut st, &[at]);
    }
    let all = lead_rows(&h, SID);
    assert!(all.len() >= 4, "{} rows", all.len());
    assert!(all.last().unwrap()["text"].as_str().unwrap().contains("reminders unanswered"), "{:?}", all.last());
    // tasks owned by a finished teammate are negligence even with a blockedOn reason
    let e = env(&h, at);
    let ts = compliance::session_tasks(&e, SID);
    assert!(ts.iter().all(|t| t.held));
    assert_eq!(compliance::dispatchable(&ts, &st, &st.agents[SID], e.now_ms).len(), 2);
}

#[test]
fn a_lead_whose_teammates_still_run_is_not_told_to_stop_waiting() {
    let n = now0();
    let h = home("lead-wait-compliant");
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "Release pipeline", "status": "in_progress", "owner": "w1", "blockedBy": [], "metadata": {"blockedOn": "EXECUTING merge"}}),
    );
    main_session(&h, SID, n, 30, "waiting on the lanes");
    running_sub(&h, SID, n, 1);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN, n + 2 * MIN, n + 40 * MIN]);
    assert!(lead_rows(&h, SID).is_empty(), "{:?}", wake_rows(&h, SID));
    let e = env(&h, n + 40 * MIN);
    assert!(compliance::dispatchable(&compliance::session_tasks(&e, SID), &st, &st.agents[SID], e.now_ms).is_empty());
}

// ---- GH #958: no flag goes undelivered, no exemption lasts for ever ----

fn compliance_count(sig: &str, outcome: &str) -> u64 {
    crate::metrics::bumped_on_this_thread("compliance", &[("signal", sig), ("outcome", outcome)])
}

fn ticks_nudge(h: &Path, st: &mut State, sessions: &[&str], at: &[u64]) {
    for n in at {
        let e = nudge_env(h, *n, &[]);
        for s in sessions {
            arm_wake(&e, s);
        }
        tick(&e, st);
    }
}

/// 2026-11-23 live incident: with the nudge loop on, an idle agent holding an open task raised idle_open_task, the loop "owned" it,
/// and the loop only opens nudges for RUNNING children: the flag sat 6 hours and reached nobody.
#[test]
fn an_idle_open_task_flag_is_delivered_with_the_nudge_loop_on_never_left_to_sit() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("idle-open-nudge-on");
    let n = now0();
    idle_subagent(&h, n, 30);
    let mut st = State::default();
    ticks_nudge(&h, &mut st, &["parent"], &[n, n + MIN, n + 2 * MIN]);
    assert!(agent(&st, "w1").flags.contains_key("idle_open_task"));
    let rows: Vec<Value> = wake_rows(&h, "parent").into_iter().chain(queue(&h, "parent")).filter(|r| r["signal"] == "idle_open_task").collect();
    assert!(!rows.is_empty(), "the flag was raised and delivered nowhere: {:?}", wake_rows(&h, "parent"));
    assert!(compliance_count("idle_open_task", "undeliverable") == 0, "it was delivered, not undeliverable");
}

/// A workspace's own idle_open_task reaches the workspace itself through its wake feed.
#[test]
fn a_workspace_idle_on_an_open_task_hears_it_on_its_own_wake_feed() {
    let h = home("ws-idle-open");
    let n = now0();
    devswarm(&h, n, Some(n));
    let todo = json!({"todos": [{"content": "Port the gauge", "status": "in_progress", "activeForm": "Porting the gauge"}]});
    write(
        &h.join(".claude/projects/p/sessW.jsonl"),
        &[
            prompt(n - 80 * MIN, "/wt/x"),
            tool(n - 70 * MIN, "s1", 5, "t1", "TodoWrite", todo),
            result(n - 70 * MIN + 1000, "t1", "ok", false),
            asst(n - 30 * MIN, "s2", 5, 5, json!([{"type": "text", "text": "done for now"}]), Some("end_turn")),
        ],
    );
    let mut st = State::default();
    ticks_nudge(&h, &mut st, &["sessW"], &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessW");
    assert_eq!(a.kind, kind_name("workspace"));
    assert!(a.flags.contains_key("idle_open_task"), "open={} flags={:?}", a.open, a.flags.keys().collect::<Vec<_>>());
    let own: Vec<Value> = wake_rows(&h, "sessW").into_iter().filter(|r| r["signal"] == "idle_open_task").collect();
    assert_eq!(own.len(), 1, "{:?}", wake_rows(&h, "sessW"));
}

/// A rewritten blockedOn is the answer: the flag clears, the unanswered count restarts at zero (it was a 24 h sum across tasks before),
/// and a second task keeps its own count.
#[test]
fn a_rewritten_blocked_on_resets_the_unanswered_count_per_task() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("hold-rewrite");
    let max = defaults::raw("nudges.hold").get("hold_max_ms").and_then(V::as_integer).unwrap() as u64;
    let task =
        |id: &str, m: &str| json!({"id": id, "subject": format!("Task {id}"), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("1", "waiting on the CI run one"));
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    let rows = |h: &Path| -> Vec<Value> { queue(h, SID).into_iter().chain(wake_rows(h, SID)).filter(|r| r["signal"] == "hold_expired").collect() };
    ticks(&h, &mut st, &[n, n + max + MIN]);
    let mut at = n + max + MIN;
    for _ in 0..5 {
        at += 31 * MIN;
        ticks(&h, &mut st, &[at]);
    }
    assert!(rows(&h).last().unwrap()["text"].as_str().unwrap().contains("reminders unanswered"));
    assert!(agent(&st, SID).hold_n.values().any(|c| *c >= 3));
    // rewrite: count gone, flag cleared, silent for a fresh hold_max, then advice again (not the order)
    task_file(&h, SID, task("1", "waiting on the CI run two"));
    at += MIN;
    ticks(&h, &mut st, &[at]);
    assert!(!agent(&st, SID).flags.contains_key("hold_expired"));
    assert!(agent(&st, SID).hold_n.is_empty(), "{:?}", agent(&st, SID).hold_n);
    let before = rows(&h).len();
    ticks(&h, &mut st, &[at + max - MIN]);
    assert_eq!(rows(&h).len(), before, "silent inside the restarted hold");
    ticks(&h, &mut st, &[at + max + MIN]);
    let all = rows(&h);
    assert!(all.len() > before, "reminds again after the restarted hold");
    assert!(!all.last().unwrap()["text"].as_str().unwrap().contains("reminders unanswered"), "{:?}", all.last());
}

/// A blocker that names the owner: the session is asked to confirm it once, then never again; the owner gets one notice per day per task.
#[test]
fn an_owner_held_blocker_notifies_the_owner_once_a_day_and_never_renags_the_session() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("hold-owner");
    let hold = defaults::raw("nudges.hold");
    let max = hold.get("hold_max_ms").and_then(V::as_integer).unwrap() as u64;
    let every = hold.get("owner_notice_ms").and_then(V::as_integer).unwrap() as u64;
    let task = |m: &str| json!({"id": "1", "subject": "Ruleset change", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("owner: GitHub release ruleset change only the owner can make"));
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    // one reminder lands on both the queue and the wake feed with one id: count distinct ids
    let agent_rows = |h: &Path| -> Vec<Value> {
        let mut seen = std::collections::BTreeSet::new();
        queue(h, SID).into_iter().chain(wake_rows(h, SID)).filter(|r| r["signal"] == "hold_expired" && seen.insert(r["id"].to_string())).collect()
    };
    let owner_rows = |h: &Path| -> Vec<String> {
        let d = env(h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
        std::fs::read_to_string(d).unwrap_or_default().lines().filter(|l| l.contains("hold_owner")).map(str::to_string).collect()
    };
    ticks(&h, &mut st, &[n, n + max + MIN]);
    assert_eq!(agent_rows(&h).len(), 1, "the session confirms it once: {:?}", agent_rows(&h));
    let mut at = n + max + MIN;
    // 20 more hours of ticks with the reason rewritten each time (fresh text): the session hears nothing, the owner one notice
    for i in 0..20 {
        at += 61 * MIN;
        task_file(&h, SID, task(&format!("owner: GitHub release ruleset change only the owner can make (checked {i})")));
        ticks(&h, &mut st, &[at]);
    }
    assert_eq!(agent_rows(&h).len(), 1, "no re-nag: {:?}", agent_rows(&h));
    assert_eq!(owner_rows(&h).len(), 1, "one owner notice a day: {:?}", owner_rows(&h));
    assert!(owner_rows(&h)[0].contains("Ruleset change"));
    at += every;
    ticks(&h, &mut st, &[at]);
    assert_eq!(owner_rows(&h).len(), 2, "the next day: another owner notice");
    assert_eq!(agent_rows(&h).len(), 1);
}

/// A task held by a blockedOn reason is silent until nudges.hold.hold_max_ms, then told to confirm or clear it, and the reminder turns
/// into an order when ignored (never silent for ever). Clearing it is counted with its reason.
#[test]
fn a_blocked_on_hold_is_silent_until_hold_max_then_nudges_and_escalates() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("hold-bound");
    let max = defaults::raw("nudges.hold").get("hold_max_ms").and_then(V::as_integer).unwrap() as u64;
    let task = |m: Value| json!({"id": "1", "subject": "Choose disk items", "status": "pending", "owner": "", "blockedBy": [], "metadata": m});
    task_file(&h, SID, task(json!({"blockedOn": "waiting on the CI run of the disk report"})));
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    let rows = |h: &Path| -> Vec<Value> { queue(h, SID).into_iter().chain(wake_rows(h, SID)).filter(|r| r["signal"] == "hold_expired").collect() };
    ticks(&h, &mut st, &[n, n + MIN, n + max - MIN]);
    assert!(rows(&h).is_empty(), "silent while the hold is inside hold_max_ms: {:?}", rows(&h));
    ticks(&h, &mut st, &[n + max + MIN]);
    let first = rows(&h);
    assert!(!first.is_empty(), "the expired hold said nothing");
    let t = first[0]["text"].as_str().unwrap();
    assert!(t.contains("Do now: confirm or clear the blocker on Choose disk items"), "{t}");
    let mut at = n + max + MIN;
    for _ in 0..5 {
        at += 31 * MIN;
        ticks(&h, &mut st, &[at]);
    }
    let all = rows(&h);
    assert!(all.len() >= 4, "{} rows", all.len());
    assert!(all.last().unwrap()["text"].as_str().unwrap().contains("reminders unanswered"), "{:?}", all.last());
    // a changed reason is a confirmed blocker: the clock restarts and the flag clears, counted with its reason
    task_file(&h, SID, task(json!({"blockedOn": "CI replied, waiting on the second disk report"})));
    at += MIN;
    ticks(&h, &mut st, &[at]);
    assert!(!agent(&st, SID).flags.contains_key("hold_expired"));
    let cleared: u64 =
        ["acted_on", "condition_gone", "expired", "undelivered", "unexplained"].iter().map(|w| compliance_count("hold_expired", &format!("cleared:{w}"))).sum();
    assert_eq!(cleared, 1, "an unexplained or explained clear is always counted");
}

/// Owner rule: every main session keeps a wake Monitor armed, even one with nothing running (monitor_unarmed stays silent there).
/// After nudges.watcher.missing_ms with no live watcher the session is told the exact command and it is counted; an armed one is not.
#[test]
fn watcher_missing_fires_for_an_unarmed_session_and_stays_silent_for_an_armed_one() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let max = defaults::raw("nudges.watcher").get("missing_ms").and_then(V::as_integer).unwrap() as u64;
    let n = now0();
    let rows = |h: &Path| -> Vec<Value> { queue(h, "s1").into_iter().filter(|r| r["signal"] == "watcher_missing").collect() };
    // unarmed, nothing running: silent inside missing_ms, then ordered to arm with the exact command, escalating when ignored
    let h = idle_main_alone("watcher-missing", n);
    let mut st = State::default();
    ticks_unarmed(&h, &mut st, &[n, n + MIN, n + max - MIN]);
    assert!(rows(&h).is_empty(), "{:?}", queue(&h, "s1"));
    ticks_unarmed(&h, &mut st, &[n + max + MIN, n + max + 2 * MIN]);
    let r = rows(&h);
    assert_eq!(r.len(), 1, "{:?}", queue(&h, "s1"));
    let t = r[0]["text"].as_str().unwrap();
    assert!(t.contains("Do now: arm the wake Monitor") && t.contains("ah-engine agents wake-watch --auto"), "{t}");
    assert!(compliance_count("watcher_missing", "fired") >= 1);
    let mut at = n + max + 2 * MIN;
    for _ in 0..4 {
        take_queue(&h, "s1");
        at += 21 * MIN;
        ticks_unarmed(&h, &mut st, &[at]);
    }
    assert!(rows(&h).iter().any(|r| r["text"].as_str().unwrap().contains("reminders unanswered")), "{:?}", queue(&h, "s1"));
    // armed (fresh stamp every tick): never flagged
    let h2 = idle_main_alone("watcher-armed", n);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n, n + max + MIN, n + 2 * max]);
    assert!(!agent(&st2, "s1").flags.contains_key("watcher_missing") && rows(&h2).is_empty());
}

/// A flag the nudge loop owns but never opens a nudge for (here: a standing busy hold) is delivered by the plain route once it has sat
/// for limits.undelivered_ms, and counted undeliverable: no exemption silences a raised flag for ever.
#[test]
fn a_flag_the_nudge_loop_never_opens_is_delivered_after_undelivered_ms_and_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("undelivered-watchdog");
    let n = now0();
    write(&sess(&h, "parent"), &[prompt(n - 30 * MIN, "/w"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "waiting"}]), Some("end_turn"))]);
    let dir = h.join(".claude/projects/p/parent/subagents");
    write(&dir.join("agent-abc.jsonl"), &[prompt(n - 40 * MIN, "/w"), asst(n - 35 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "x"}]), None)]);
    std::fs::write(dir.join("agent-abc.meta.json"), r#"{"description":"Identify skipped tests"}"#).unwrap();
    register(&h, std::process::id(), "parent", "busy", n);
    let limit = lim("undelivered_ms");
    let hung = |h: &Path| -> Vec<Value> { queue(h, "parent").into_iter().chain(wake_rows(h, "parent")).filter(|r| r["signal"] == "hung").collect() };
    let mut st = State::default();
    let mut t = n;
    while t <= n + limit + 20 * MIN {
        let e = nudge_env(&h, t, &[]);
        arm_wake(&e, "parent");
        st.nudge_hold.insert("abc".into(), t + 10 * MIN); // the judge keeps calling it busy
        tick(&e, &mut st);
        if t < n + limit {
            assert!(hung(&h).is_empty(), "the nudge loop owns it and it is on hold: nothing yet at +{} min: {:?}", (t - n) / MIN, hung(&h));
        }
        t += 10 * MIN;
    }
    assert!(agent(&st, "abc").flags.contains_key("hung"));
    assert!(!hung(&h).is_empty(), "the flag sat past undelivered_ms and was never delivered");
    assert_eq!(compliance_count("hung", "undeliverable"), 1, "counted once");
}

/// Owner rule (2026-11-23): a signal about a workspace session reaches its OWN wake feed while its watcher is armed, whatever the
/// route table says (hung routes to the coordinator only); the parent's copy is additional.
#[test]
fn every_signal_about_a_workspace_reaches_its_own_wake_feed_when_armed() {
    let h = home("ws-own-feed");
    let n = now0();
    devswarm(&h, n, Some(n));
    write(
        &h.join(".claude/projects/p/sessW.jsonl"),
        &[prompt(n - 60 * MIN, "/wt/x"), asst(n - 40 * MIN, "w1", 5, 5, json!([{"type": "text", "text": "working"}]), None)],
    );
    let mut st = State::default();
    ticks_nudge(&h, &mut st, &["sessW"], &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessW");
    assert_eq!(a.kind, kind_name("workspace"));
    assert!(a.flags.contains_key("hung"), "{:?}", a.flags.keys().collect::<Vec<_>>());
    assert!(wake_rows(&h, "sessW").iter().any(|r| r["signal"] == "hung"), "{:?}", wake_rows(&h, "sessW"));
}

// ---- GH #959: hold bookkeeping (per-task unanswered count, idle_open_task inside a live hold, one owner matcher, total blocked time) ----

fn hold_max() -> u64 {
    defaults::raw("nudges.hold").get("hold_max_ms").and_then(V::as_integer).unwrap() as u64
}

/// #959 item 1 (live: a task's very first reminder read "7 reminders unanswered"): a confirmed owner-held task kept gaining a count on
/// every reminder about OTHER tasks, and the text took the max over the whole session. A fresh task's first reminder carries no count,
/// and the owner-held task's count stays at its one confirmation.
#[test]
fn n959_another_tasks_reminders_never_leak_into_a_fresh_tasks_unanswered_count() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-leak");
    let max = hold_max();
    let task =
        |id: &str, m: &str| json!({"id": id, "subject": format!("Task {id}"), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("1", "NEEDS OWNER: the release ruleset"));
    task_file(&h, SID, task("2", "waiting on the CI run of the disk report"));
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    let rows = |h: &Path| -> Vec<Value> {
        let mut seen = std::collections::BTreeSet::new();
        queue(h, SID).into_iter().chain(wake_rows(h, SID)).filter(|r| r["signal"] == "hold_expired" && seen.insert(r["id"].to_string())).collect()
    };
    ticks(&h, &mut st, &[n, n + max + MIN]);
    assert_eq!(rows(&h).len(), 1, "both holds expired together: one reminder {:?}", rows(&h));
    // task 2's reason is rewritten (a confirmed blocker), task 1 stays owner-held and confirmed; the session is reminded about task 2 only
    task_file(&h, SID, task("2", "CI replied, waiting on the second disk report"));
    let mut at = n + max + 2 * MIN;
    ticks(&h, &mut st, &[at]);
    let k1 = |st: &State| agent(st, SID).hold_n.iter().filter(|(k, _)| k.starts_with("1#")).map(|(_, c)| *c).sum::<u64>();
    assert_eq!(k1(&st), 1, "{:?}", agent(&st, SID).hold_n);
    at += max;
    ticks(&h, &mut st, &[at]);
    let r = rows(&h);
    assert_eq!(r.len(), 2, "{r:?}");
    let t = r[1]["text"].as_str().unwrap();
    assert!(t.contains("Task 2") && !t.contains("Task 1"), "{t}");
    assert!(!t.contains("reminders unanswered"), "task 2's first reminder after its rewrite carried another task's count: {t}");
    for _ in 0..3 {
        at += 31 * MIN;
        ticks(&h, &mut st, &[at]);
    }
    assert_eq!(k1(&st), 1, "the confirmed owner-held task gained counts from reminders about task 2: {:?}", agent(&st, SID).hold_n);
    let k2: u64 = agent(&st, SID).hold_n.iter().filter(|(k, _)| k.starts_with("2#")).map(|(_, c)| *c).sum();
    assert_eq!(k2, rows(&h).len() as u64 - 1, "task 2 counts exactly its own reminders");
    let last = rows(&h).last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(last.contains(&format!("Task 2 ({} reminders unanswered)", k2 - 1)), "the order names task 2's own count: {last}");
}

/// #959 P1.3, several tasks named in ONE order: each carries its OWN unanswered count (one shared number misreported all but one).
#[test]
fn n959_tasks_named_together_each_show_their_own_unanswered_count() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-together");
    let max = hold_max();
    let task =
        |id: &str, m: &str| json!({"id": id, "subject": format!("Task {id}"), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("1", "waiting on the CI run one"));
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN, n + max + 32 * MIN, n + max + 63 * MIN]);
    task_file(&h, SID, task("2", "waiting on the CI run two"));
    let mut at = n + max + 64 * MIN;
    ticks(&h, &mut st, &[at]);
    at += max + MIN;
    ticks(&h, &mut st, &[at]);
    let a = agent(&st, SID);
    let c = |p: &str| a.hold_n.iter().filter(|(k, _)| k.starts_with(p)).map(|(_, c)| *c).sum::<u64>();
    assert!(c("1#") >= 3 && c("2#") == 1, "{:?}", a.hold_n);
    assert_eq!(a.hold_due.len(), 2, "{:?}", a.hold_due);
    let shown = super::compliance::hold_render(a, at).0;
    assert!(shown.contains(&format!("Task 1 ({} reminders unanswered)", c("1#"))) && shown.contains("Task 2 (1 reminders unanswered)"), "{shown}");
}

/// #959 P1.2: a reminder names at most nudges.compliance_cfg.tasks_shown tasks, and only those are counted (the rest are not advanced
/// for a reminder they never saw); the least reminded go first, so the next reminder names the others.
#[test]
fn n959_only_the_tasks_a_reminder_names_are_counted_and_the_rest_rotate_in() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-cap");
    let max = hold_max();
    let shown = defaults::raw("nudges.compliance_cfg").get("tasks_shown").and_then(V::as_integer).unwrap() as usize;
    let total = shown + 2;
    for i in 1..=total {
        task_file(
            &h,
            SID,
            json!({"id": i.to_string(), "subject": format!("Task {i}"), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": format!("waiting on CI run {i}")}}),
        );
    }
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    let counted = |st: &State| agent(st, SID).hold_n.values().filter(|c| **c > 0).count();
    assert_eq!(counted(&st), shown, "only the named tasks count the reminder: {:?}", agent(&st, SID).hold_n);
    ticks(&h, &mut st, &[n + max + 32 * MIN]);
    assert_eq!(counted(&st), total, "the next reminder names the ones left out: {:?}", agent(&st, SID).hold_n);
}

/// #959 item 2: a workspace idle on an open task whose blockedOn sits inside a live bounded hold is waiting, not idle: idle_open_task
/// stays down; past nudges.hold.hold_max_ms the exemption ends and it speaks.
#[test]
fn n959_idle_open_task_stays_silent_inside_a_live_hold_and_speaks_after_it() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("n959-idle-hold");
    let n = now0();
    devswarm(&h, n, Some(n));
    let todo = json!({"todos": [{"content": "Port the gauge", "status": "in_progress", "activeForm": "Porting the gauge"}]});
    write(
        &h.join(".claude/projects/p/sessW.jsonl"),
        &[
            prompt(n - 80 * MIN, "/wt/x"),
            tool(n - 70 * MIN, "s1", 5, "t1", "TodoWrite", todo),
            result(n - 70 * MIN + 1000, "t1", "ok", false),
            asst(n - 30 * MIN, "s2", 5, 5, json!([{"type": "text", "text": "done for now"}]), Some("end_turn")),
        ],
    );
    task_file(
        &h,
        "sessW",
        json!({"id": "1", "subject": "Port the gauge", "status": "in_progress", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the CI run of the gauge PR"}}),
    );
    let mut st = State::default();
    ticks_nudge(&h, &mut st, &["sessW"], &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessW");
    assert!(a.open && !a.flags.contains_key("idle_open_task"), "open={} flags={:?}", a.open, a.flags.keys().collect::<Vec<_>>());
    assert!(!wake_rows(&h, "sessW").iter().any(|r| r["signal"] == "idle_open_task"));
    // the hold runs out (its clock moved back past hold_max): the exemption is bounded
    for v in st.agents.get_mut("sessW").unwrap().held_since.values_mut() {
        *v = n + 3 * MIN - hold_max() - MIN;
    }
    ticks_nudge(&h, &mut st, &["sessW"], &[n + 3 * MIN]);
    assert!(agent(&st, "sessW").flags.contains_key("idle_open_task"), "{:?}", agent(&st, "sessW").flags.keys().collect::<Vec<_>>());
}

/// #959 item 2, a subagent: an idle child is in state done, and a finished owner's blockedOn holds nothing (the 2026-11-23 rule), so a
/// child owning a held task in its parent's list is still reported idle with its task open.
#[test]
fn n959_a_subagent_owning_a_held_task_is_still_idle_open_its_finished_hold_holds_nothing() {
    let h = home("n959-child-hold");
    let n = now0();
    idle_subagent(&h, n, 30);
    task_file(
        &h,
        "parent",
        json!({"id": "7", "subject": "Port the gauge", "status": "in_progress", "owner": "w1", "blockedBy": [], "metadata": {"blockedOn": "waiting on the CI run of the gauge PR"}}),
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(agent(&st, "w1").flags.contains_key("idle_open_task"));
}

/// #959 item 3: one owner matcher, a word of dispatch_tier.owner_values anywhere in the reason; no partial word, no other word.
#[test]
fn n959_the_owner_matcher_takes_an_owner_word_anywhere_and_nothing_else() {
    for yes in ["owner", "NEEDS OWNER: the ruleset", "owner: deferred until the release", "waiting on the user to log in", "human review"] {
        assert!(super::owner_named(yes), "{yes}");
    }
    for no in [
        "",
        "waiting on the CI run",
        "ownership of the lane",
        "co-owners table",
        "the users table migration",
        "waiting on user-facing release build",
        "owner_tools refactor",
        "the human-readable log",
    ] {
        assert!(!super::owner_named(no), "{no}");
    }
}

/// #959 item 4: the owner notice says how long the task has been blocked in total, from the first blockedOn on it, not since the
/// latest rewrite ("blocked 0s").
#[test]
fn n959_the_owner_notice_shows_the_total_blocked_time_after_a_rewrite() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-owner-total");
    let max = hold_max();
    let task = |m: &str| json!({"id": "1", "subject": "Ruleset change", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("waiting on the CI run of the ruleset PR"));
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + 30 * MIN]);
    task_file(&h, SID, task("owner: GitHub release ruleset change"));
    let r = n + 31 * MIN;
    let at = n + max + MIN;
    ticks(&h, &mut st, &[r, at, at + MIN]);
    let d = env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
    let notices: Vec<String> = std::fs::read_to_string(d).unwrap_or_default().lines().filter(|l| l.contains("hold_owner")).map(str::to_string).collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    let want = format!("(blocked {})", super::sinks::age(at - n));
    assert!(notices[0].contains(&want), "want {want}: {}", notices[0]);
}

/// #959 P2.3: state from before blocked_since (a held_since clock but no blocked_since entry) starts the total at the oldest clock.
#[test]
fn n959_blocked_since_is_seeded_from_old_held_clocks() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-migrate");
    task_file(&h, SID, json!({"id": "1", "subject": "T", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on CI"}}));
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = st.agents.get_mut(SID).unwrap();
    let key = a.held_since.keys().next().unwrap().clone();
    a.held_since.insert(key, n - 50 * MIN);
    a.blocked_since.clear();
    ticks(&h, &mut st, &[n + MIN]);
    assert_eq!(agent(&st, SID).blocked_since.get("1"), Some(&(n - 50 * MIN)));
}

/// #959 P1.5: the hold clocks run whatever the compliance switch says, so with compliance off the idle exemption still ends at hold_max.
#[test]
fn n959_with_compliance_off_the_idle_exemption_still_ends_at_hold_max() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("n959-idle-compliance-off");
    let n = now0();
    devswarm(&h, n, Some(n));
    let todo = json!({"todos": [{"content": "Port the gauge", "status": "in_progress", "activeForm": "Porting the gauge"}]});
    write(
        &h.join(".claude/projects/p/sessW.jsonl"),
        &[
            prompt(n - 80 * MIN, "/wt/x"),
            tool(n - 70 * MIN, "s1", 5, "t1", "TodoWrite", todo),
            result(n - 70 * MIN + 1000, "t1", "ok", false),
            asst(n - 30 * MIN, "s2", 5, 5, json!([{"type": "text", "text": "done for now"}]), Some("end_turn")),
        ],
    );
    task_file(
        &h,
        "sessW",
        json!({"id": "1", "subject": "Port the gauge", "status": "in_progress", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the CI run of the gauge PR"}}),
    );
    let mut st = State::default();
    let off = |t: u64, st: &mut State| {
        let e = nudge_env(&h, t, &[("ANTIHALL_NUDGES_COMPLIANCE", "false"), ("ANTIHALL_NUDGES_IDLE_WAKE", "true")]);
        arm_wake(&e, "sessW");
        tick(&e, st);
    };
    off(n, &mut st);
    off(n + MIN, &mut st);
    assert!(!agent(&st, "sessW").flags.contains_key("idle_open_task"), "inside the hold");
    assert!(!agent(&st, "sessW").held_since.is_empty(), "the clock runs with compliance off");
    for v in st.agents.get_mut("sessW").unwrap().held_since.values_mut() {
        *v = n + 2 * MIN - hold_max() - MIN;
    }
    off(n + 2 * MIN, &mut st);
    assert!(agent(&st, "sessW").flags.contains_key("idle_open_task"), "{:?}", agent(&st, "sessW").flags.keys().collect::<Vec<_>>());
}

/// #959 (Codex 2a, review round 2): the reminder text is capped (agent_tracker.spam.max_text). The renderer lists tasks one by one,
/// shortening the one that does not fit whole, and stops before the cap: exactly the listed tasks are counted, the text it returns is
/// the text delivered (the cap leaves it unchanged), and a task left out is not counted.
#[test]
fn n959_a_task_the_text_cap_cut_is_not_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-textcap");
    let max = hold_max();
    let cap = spam_cap();
    let long = |i: usize| format!("Task {i} {}", "x".repeat(cap * 2 / 5));
    for i in 1..=3 {
        task_file(
            &h,
            SID,
            json!({"id": i.to_string(), "subject": long(i), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": format!("waiting on CI run {i}")}}),
        );
    }
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max]);
    // the render as of the reminder's tick, before it was counted
    let (want, listed) = super::compliance::hold_render(agent(&st, SID), n + max + MIN);
    ticks(&h, &mut st, &[n + max + MIN]);
    let text = queue(&h, SID).into_iter().find(|r| r["signal"] == "hold_expired").expect("reminded")["text"].as_str().unwrap().to_string();
    assert_eq!(text, want, "the delivered text is the rendered text, unchanged by the cap");
    assert!(text.chars().count() <= cap, "{}", text.chars().count());
    let ids: Vec<&str> = listed.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, ["1", "2"], "task 1 whole, task 2 shortened, task 3 left out: {text}");
    assert!(text.contains(&long(1)) && !text.contains(&long(2)) && text.contains("Task 2 xxx") && !text.contains("Task 3"), "{text}");
    let a = agent(&st, SID);
    for i in 1..=3 {
        let c = a.hold_n.iter().filter(|(k, _)| k.starts_with(&format!("{i}#"))).map(|(_, c)| *c).sum::<u64>();
        assert_eq!(c, u64::from(i < 3), "task {i}: {:?}", a.hold_n);
    }
}

/// #959 (Codex 2b): when the session's own routes fail and only the owner fallback receives the reminder, the session was told nothing:
/// no count, no confirmation.
#[test]
fn n959_an_owner_fallback_only_delivery_does_not_count_for_the_session() {
    use std::os::unix::fs::PermissionsExt;
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-fallback");
    let max = hold_max();
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "T", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the CI run"}}),
    );
    main_session(&h, SID, n, 15, "waiting");
    // the session's own channels (its queue and its wake feed) cannot be written
    let dirs: Vec<PathBuf> = ["reminders", "wake"].iter().map(|k| env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field(k))).collect();
    for q in &dirs {
        std::fs::create_dir_all(q).unwrap();
        std::fs::set_permissions(q, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    let mut st = State::default();
    for t in [n, n + max + MIN] {
        let mut e = env(&h, t);
        e.settings.env.insert("ANTIHALL_AGENT_OWNER_NOTIFY".into(), "true".into());
        tick(&e, &mut st);
    }
    for q in &dirs {
        std::fs::set_permissions(q, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let d = env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
    assert!(
        std::fs::read_to_string(&d).unwrap_or_default().contains("hold_expired"),
        "the owner fallback got it: notices={:?} queue={:?} wake={:?} flags={:?}",
        std::fs::read_to_string(&d).ok(),
        queue(&h, SID),
        wake_rows(&h, SID),
        agent(&st, SID).flags.keys().collect::<Vec<_>>()
    );
    assert!(agent(&st, SID).hold_n.values().all(|c| *c == 0), "the session was told nothing: {:?}", agent(&st, SID).hold_n);
}

/// #959 (Codex 2c): a session that rewrites an owner-named reason every hour never lets its per-reason clock lapse; the owner notice
/// keys on the total blocked time, so the owner is still told.
#[test]
fn n959_rewriting_an_owner_reason_never_starves_the_owner_notice() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-owner-rewrite");
    let max = hold_max();
    let task = |m: &str| json!({"id": "1", "subject": "Ruleset change", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    let mut at = n;
    for i in 0..6 {
        task_file(&h, SID, task(&format!("owner: release ruleset change (checked {i})")));
        ticks(&h, &mut st, &[at]);
        at += 61 * MIN;
    }
    assert!(at - 61 * MIN - n >= max, "the test spans hold_max");
    let d = env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
    let notices = std::fs::read_to_string(d).unwrap_or_default().lines().filter(|l| l.contains("hold_owner")).count();
    assert_eq!(notices, 1, "the owner is told once despite the rewrites");
}

/// #959 (Codex 2d): the hold clocks are kept while every signal that reads the task list is off, so switching one back on finds the
/// hold already old and speaks at once (no fresh interval).
#[test]
fn n959_switching_a_reader_back_on_grants_no_fresh_hold() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-readers-off");
    let max = hold_max();
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "T", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the CI run"}}),
    );
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    let run = |t: u64, on: &str, st: &mut State| {
        let e = nudge_env(&h, t, &[("ANTIHALL_NUDGES_COMPLIANCE", on), ("ANTIHALL_NUDGES_IDLE_WAKE", "false"), ("ANTIHALL_NUDGES_PARALLEL", "false")]);
        arm_all(&e);
        tick(&e, st);
    };
    run(n, "false", &mut st);
    run(n + max + MIN, "false", &mut st);
    assert!(!agent(&st, SID).held_since.is_empty(), "the clock is kept with every reader off");
    run(n + max + 2 * MIN, "true", &mut st);
    assert!(agent(&st, SID).flags.contains_key("hold_expired"), "back on: the hold is already past hold_max");
}

/// #959 (Codex 2e): the Node fallback reads the owner values and subject pattern from the engine's TOML with a real TOML value parser
/// (single-quoted literals and arrays included), never a hardcoded copy, and matches only an EXACT owner value: an owner word elsewhere
/// in the reason is not exempt in Node (the fallback may nag more than the engine, never less).
#[test]
fn n959_node_reads_the_owner_matcher_config_from_the_engine_toml() {
    if !std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return;
    }
    let dd = crate::repo::root().join("../plugins/anti-hall-node/hooks/lib/dispatch-demand.js");
    let script = format!(
        "const DD=require({dd:?});const q=(t)=>DD.isOwnerBlocked(Object.assign({{content:'t'}},t));\
         console.log(JSON.stringify([DD.parseTomlValue(\"['reviewer']\"),q({{blockedOn:' Owner '}}),q({{blockedOn:'NEEDS OWNER: x'}}),q({{blockedOn:'waiting on user-facing release build'}}),q({{content:'OWNER: decide'}}),q({{content:'ownership refactor'}})]))",
        dd = dd.to_string_lossy()
    );
    let h = home("n959-node-config");
    let out = std::process::Command::new("node").arg("-e").arg(script).env("HOME", &h).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), r#"[["reviewer"],true,false,false,true,false]"#);
    // the subject pattern Node uses is the engine's own value
    let src = std::fs::read_to_string(crate::repo::root().join("../plugins/anti-hall-node/hooks/lib/dispatch-demand.js")).unwrap();
    assert!(!src.contains("OWNER_SUBJECT_RE") && !src.contains("'owner', 'user'"), "no hardcoded owner words or subject pattern");
}

// ---- GH #959 review round 2: forward rendering of the hold reminder, own-target counting, owner notice interval, Node TOML layouts ----

fn hold_rows(h: &Path) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    queue(h, SID).into_iter().chain(wake_rows(h, SID)).filter(|r| r["signal"] == "hold_expired" && seen.insert(r["id"].to_string())).collect()
}

fn counted(st: &State, id: &str) -> u64 {
    agent(st, SID).hold_n.iter().filter(|(k, _)| k.starts_with(&format!("{id}#"))).map(|(_, c)| *c).sum()
}

fn spam_cap() -> usize {
    defaults::raw("agent_tracker.spam").get("max_text").and_then(V::as_integer).unwrap() as usize
}

/// #959 P1-1: a short subject that sits inside a longer one ("API" in "Deploy API") must not count as shown when the reminder cut it.
#[test]
fn n959_a_cut_subject_is_not_counted_because_a_longer_shown_subject_contains_it() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-substring");
    let max = hold_max();
    let filler = format!("Filler {}", "y".repeat(spam_cap()));
    for (id, subject) in [("1", "Deploy API".to_string()), ("2", filler), ("3", "API".to_string())] {
        task_file(
            &h,
            SID,
            json!({"id": id, "subject": subject, "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": format!("waiting on CI run {id}")}}),
        );
    }
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    let r = hold_rows(&h);
    assert_eq!(r.len(), 1, "{r:?}");
    let text = r[0]["text"].as_str().unwrap();
    assert!(text.contains("Deploy API"), "{text}");
    assert_eq!(counted(&st, "1"), 1, "{:?}", agent(&st, SID).hold_n);
    assert_eq!(counted(&st, "3"), 0, "task 3 (API) was never listed, only matched inside 'Deploy API': {text} {:?}", agent(&st, SID).hold_n);
}

/// #959 P1-1: a subject longer than the text cap is listed shortened and counted; it never holds a slot for ever, and the other tasks
/// rotate in on the next reminders.
#[test]
fn n959_a_subject_longer_than_the_cap_is_listed_shortened_and_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-longsubject");
    let max = hold_max();
    let cap = spam_cap();
    let long = format!("Huge {}", "z".repeat(cap * 2));
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": long, "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on CI run 1"}}),
    );
    for id in ["2", "3"] {
        task_file(
            &h,
            SID,
            json!({"id": id, "subject": format!("Task {id}"), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": format!("waiting on CI run {id}")}}),
        );
    }
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    let mut at = n + max + MIN;
    ticks(&h, &mut st, &[n, at]);
    let r = hold_rows(&h);
    assert_eq!(r.len(), 1, "{r:?}");
    let text = r[0]["text"].as_str().unwrap();
    assert!(text.chars().count() <= cap && text.contains("Huge zzz"), "{text}");
    assert_eq!(counted(&st, "1"), 1, "the shortened long subject was shown: {:?}", agent(&st, SID).hold_n);
    for _ in 0..3 {
        at += 31 * MIN;
        ticks(&h, &mut st, &[at]);
    }
    for id in ["1", "2", "3"] {
        assert!(counted(&st, id) >= 1, "task {id} starved: {:?}", agent(&st, SID).hold_n);
    }
}

/// #959 P1-1: a subject with runs of whitespace (the text cap collapses them) is still counted when it is shown.
#[test]
fn n959_a_subject_with_runs_of_whitespace_is_counted() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-whitespace");
    let max = hold_max();
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "Fix  the\tgauge", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on CI run 1"}}),
    );
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    let r = hold_rows(&h);
    assert_eq!(r.len(), 1, "{r:?}");
    assert!(r[0]["text"].as_str().unwrap().contains("Fix the gauge"));
    assert_eq!(counted(&st, "1"), 1, "{:?}", agent(&st, SID).hold_n);
}

/// #959 P1-2: among tasks with the same reminder count, the one reminded longest ago is named first, whatever its id.
#[test]
fn n959_equal_counts_rotate_by_the_oldest_last_reminder_not_by_id() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-rotate");
    let max = hold_max();
    let shown = defaults::raw("nudges.compliance_cfg").get("tasks_shown").and_then(V::as_integer).unwrap() as usize;
    for i in 1..=shown + 1 {
        task_file(
            &h,
            SID,
            json!({"id": i.to_string(), "subject": format!("Task {i}"), "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": format!("waiting on CI run {i}")}}),
        );
    }
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    // every task has one reminder; the highest id had it longest ago
    let last = shown + 1;
    {
        let a = st.agents.get_mut(SID).unwrap();
        let keys: Vec<String> = a.held_since.keys().cloned().collect();
        for k in keys {
            a.hold_n.insert(k.clone(), 1);
            let id: u64 = k.split('#').next().unwrap().parse().unwrap();
            a.hold_last.insert(k, if id as usize == last { n + MIN } else { n + 2 * MIN });
        }
    }
    ticks(&h, &mut st, &[n + max + MIN]);
    let due: Vec<String> = agent(&st, SID).hold_due.iter().map(|d| d.id.clone()).collect();
    assert_eq!(due.first(), Some(&last.to_string()), "{due:?}");
}

/// #959 P1-3: only a delivery to the session's own queue, wake feed or own mesh row reached it; the Primary/parent fallback and the
/// owner notices did not.
#[test]
fn n959_only_the_sessions_own_targets_count_as_reaching_it() {
    use super::signals::{Target, own_target};
    let mut a = Agent { id: "sessA".into(), kind: kind_name("workspace").into(), ..Default::default() };
    a.ws = Some(Ws { id: "ws1".into(), ..Default::default() });
    assert!(own_target(&a, &Target::Session("sessA".into())));
    assert!(own_target(&a, &Target::Wake("sessA".into())));
    assert!(own_target(&a, &Target::Mesh { ws: "ws1".into(), to_parent: false }));
    assert!(!own_target(&a, &Target::Session("primary".into())), "the fallback to the Primary's queue");
    assert!(!own_target(&a, &Target::Wake("primary".into())), "the fallback to the Primary's wake feed");
    assert!(!own_target(&a, &Target::Mesh { ws: "ws1".into(), to_parent: true }));
    assert!(!own_target(&a, &Target::Owner));
}

/// #959 P2-4: a short detour of the reason to a non-owner blocker does not restart the owner-notice interval.
#[test]
fn n959_a_detour_to_a_non_owner_reason_does_not_restart_the_owner_notice_interval() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-owner-detour");
    let max = hold_max();
    let task = |m: &str| json!({"id": "1", "subject": "Ruleset change", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("owner: release ruleset change"));
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    let at = n + max + MIN;
    ticks(&h, &mut st, &[n, at]);
    task_file(&h, SID, task("waiting on the CI run of the ruleset PR"));
    ticks(&h, &mut st, &[at + MIN]);
    task_file(&h, SID, task("owner: release ruleset change"));
    ticks(&h, &mut st, &[at + 2 * MIN, at + 3 * 60 * MIN]);
    let d = env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
    let notices: Vec<String> = std::fs::read_to_string(d).unwrap_or_default().lines().filter(|l| l.contains("hold_owner")).map(str::to_string).collect();
    assert_eq!(notices.len(), 1, "the detour restarted the 24 h interval: {notices:?}");
}

/// #959 P2-6: after a detour to a non-owner reason the session IS reminded again, so the owner notice must not promise it never will be.
#[test]
fn n959_the_owner_notice_does_not_promise_the_session_is_never_reminded_again() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-owner-wording");
    let max = hold_max();
    let task = |m: &str| json!({"id": "1", "subject": "Ruleset change", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("owner: release ruleset change"));
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    let at = n + max + MIN;
    ticks(&h, &mut st, &[n, at, at + MIN, at + 40 * MIN]);
    let before = hold_rows(&h).len();
    assert_eq!(before, 1, "the tracker reminds the session once to confirm, then not while the reason names the owner");
    task_file(&h, SID, task("waiting on the CI run of the ruleset PR"));
    ticks(&h, &mut st, &[at + 41 * MIN, at + 41 * MIN + max + MIN]);
    assert!(hold_rows(&h).len() > before, "the session is reminded again once the reason no longer names the owner");
    let d = env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
    let notice = std::fs::read_to_string(d).unwrap_or_default().lines().find(|l| l.contains("hold_owner")).map(str::to_string).expect("owner notice");
    assert!(!notice.contains("will not be reminded again"), "{notice}");
    // GH #964: confirm-once is the tracker's only; the Stop check still lists the task each time the hold runs out (one rule for both
    // is later work), so the notice must not promise the session goes quiet
    assert!(!notice.contains("then none while"), "the notice promises silence the Stop check does not keep: {notice}");
    assert!(notice.contains("Stop check"), "the notice says what the Stop check still does: {notice}");
}

/// #959 P2-5: the Node fallback reads `value=[...]` without spaces, a multiline array (trailing comma, comments) and a trailing comment;
/// an exact blockedOn "owner" is owner-blocked under each layout.
#[test]
fn n959_node_reads_every_toml_value_layout_of_the_owner_values() {
    if !std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return;
    }
    let dd = crate::repo::root().join("../plugins/anti-hall-node/hooks/lib/dispatch-demand.js");
    let layouts = [
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue=[\"owner\",\"user\"]\n",
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue = [\n  \"owner\", # the owner\n  \"user\",\n]\n\n[next]\nvalue = 1\n",
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue = [\"owner\", \"user\"] # trailing comment\n",
    ];
    let script = format!(
        "const DD=require({dd:?});const L={layouts};console.log(JSON.stringify(L.map((t)=>[DD.isOwnerBlocked({{content:'t',blockedOn:'owner'}},t),DD.isOwnerBlocked({{content:'t',blockedOn:'waiting on CI'}},t)])))",
        dd = dd.to_string_lossy(),
        layouts = serde_json::to_string(&layouts).unwrap()
    );
    let h = home("n959-node-layouts");
    let out = std::process::Command::new("node").arg("-e").arg(script).env("HOME", &h).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[[true,false],[true,false],[true,false]]");
}

// ---- GH #959 review round 3 (Codex P2s on db5fb8e8a) ----

fn hold_cfg() -> (usize, String) {
    let h = defaults::raw("nudges.hold");
    (h.get("subject_min").and_then(V::as_integer).unwrap() as usize, h.str_field("subject_cut").to_string())
}

/// #959 r3 item 1: a task that cannot fit even at its shortest is skipped, and a later task that fits is still listed.
#[test]
fn n959_fit_skips_a_task_that_cannot_fit_and_lists_the_next() {
    let cap = spam_cap();
    let names = vec!["p".repeat(cap - 8), "c".repeat(30), "API".to_string()];
    let (text, listed) = super::compliance::fit(&names, |shown| shown.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("|"));
    assert_eq!(listed, [0, 2], "{text}");
    assert!(text.ends_with("|API"));
}

/// #959 r3 item 3: a shortened subject keeps at least subject_min visible characters after trimming.
#[test]
fn n959_a_cut_subject_keeps_subject_min_visible_chars_after_trimming() {
    let cap = spam_cap();
    let (min, cut) = hold_cfg();
    let names = vec!["p".repeat(cap - 1 - (min + cut.chars().count())), format!("{} {}", "a".repeat(min - 1), "b".repeat(20))];
    let (text, listed) = super::compliance::fit(&names, |shown| shown.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("|"));
    assert_eq!(listed, [0], "a cut with fewer than {min} visible chars was listed: {text}");
}

/// #959 r3 item 2: a whitespace-only subject is shown by its task id, and a subject holding a template placeholder is shown as written.
#[test]
fn n959_an_empty_or_placeholder_subject_is_shown_visibly_and_literally() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-subject-shapes");
    let max = hold_max();
    task_file(
        &h,
        SID,
        json!({"id": "1", "subject": "   ", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on CI run 1"}}),
    );
    task_file(
        &h,
        SID,
        json!({"id": "2", "subject": "{held} later {tasks}", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on CI run 2"}}),
    );
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    let r = hold_rows(&h);
    assert_eq!(r.len(), 1, "{r:?}");
    let text = r[0]["text"].as_str().unwrap();
    let by_id = defaults::render("msg.agent_hold_task_ref", &[("id", &"1")]);
    assert!(text.contains(&by_id), "the empty subject is shown by its id ({by_id}): {text}");
    assert!(text.contains("{held} later {tasks}"), "the subject's placeholders were expanded: {text}");
    assert_eq!((counted(&st, "1"), counted(&st, "2")), (1, 1));
}

/// #959 r3 item 5: on the first tick after an upgrade, an old hold_owner notice time is carried into owner_noticed before any pruning,
/// so a non-owner detour on that tick does not lead to a second owner notice within owner_notice_ms.
#[test]
fn n959_an_old_owner_notice_time_survives_a_detour_on_the_upgrade_tick() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n959-upgrade-detour");
    let max = hold_max();
    let task = |m: &str| json!({"id": "1", "subject": "Ruleset change", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file(&h, SID, task("owner: release ruleset change"));
    main_session(&h, SID, n, 15, "waiting on the owner");
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    {
        // state as an older engine left it: the last owner notice in hold_owner, no owner_noticed
        let a = st.agents.get_mut(SID).unwrap();
        a.owner_noticed.clear();
        a.hold_owner.insert("1".into(), n + MIN);
    }
    task_file(&h, SID, task("waiting on the CI run of the ruleset PR"));
    ticks(&h, &mut st, &[n + 2 * MIN]);
    task_file(&h, SID, task("owner: release ruleset change"));
    ticks(&h, &mut st, &[n + max + 3 * MIN, n + max + 60 * MIN]);
    let d = env(&h, n).dir().join(defaults::raw("agent_tracker.paths").str_field("notices"));
    let notices = std::fs::read_to_string(d).unwrap_or_default().lines().filter(|l| l.contains("hold_owner")).count();
    assert_eq!(notices, 0, "the owner was told again within owner_notice_ms of the old notice");
}

/// #959 r3 item 4 / r4: a raw newline inside a quoted string (escapes included) or a malformed \\u escape is malformed (no owner
/// exemption); only a column-0 `value =` line is the key's value, so an indented example inside a doc string is never read.
#[test]
fn n959_node_rejects_malformed_strings_and_never_reads_an_indented_value() {
    if !std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return;
    }
    let dd = crate::repo::root().join("../plugins/anti-hall-node/hooks/lib/dispatch-demand.js");
    let layouts = [
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue = [\"owner\", \"bad\n  more\"]\n",
        // an example `value =` inside a multiline doc string is not the key's own value (indented lines are not read)
        "[dispatch_tier.owner_values]\ndoc = \"\"\"x\n  value = [\"owner\"]\n\"\"\"\nvalue = [\"user\"]\n",
        "[dispatch_tier.owner_values]\ndoc = \"x\"\n  value = [\"owner\"]\n",
        // a \\u escape that runs over a raw newline, and one whose digits are not hex
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue = [\"owner\", \"\\u12\n34\"]\n",
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue = [\"owner\", \"\\u4x41\"]\n",
        "[dispatch_tier.owner_values]\ndoc = \"x\"\nvalue = [\"owner\", \"\\u0041\"]\n",
    ];
    let script = format!(
        "const DD=require({dd:?});const L={layouts};console.log(JSON.stringify(L.map((t)=>DD.isOwnerBlocked({{content:'t',blockedOn:'owner'}},t))))",
        dd = dd.to_string_lossy(),
        layouts = serde_json::to_string(&layouts).unwrap()
    );
    let h = home("n959-node-strict");
    let out = std::process::Command::new("node").arg("-e").arg(script).env("HOME", &h).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[false,false,false,false,false,true]");
}

// ---- GH #962: tracker misfires on stopped agents and valid waits -----------------------------------------------------------

/// A running workspace-kind row quiet past quiet_ms: no call in flight, not hung (it spoke a minute ago), stall window long open.
fn quiet_workspace(n: u64, primary: bool) -> Agent {
    Agent {
        id: "ws962".into(),
        kind: "workspace".into(),
        running: true,
        last_output_ms: n - MIN,
        stall_since: n - stall_cfg("quiet_ms") - 5 * MIN,
        ws: Some(Ws { id: if primary { "primary-962".into() } else { "ws-962".into() }, armed: Some(true), step: String::new(), done: 0, primary }),
        ..Agent::default()
    }
}

/// GH #962 item 5: the owner's own session (a Primary read as a workspace-kind row) waited on its own scheduled check and was told it
/// is STALLED and should be re-dispatched; a Primary is never STALLED.
#[test]
fn n962_primary_session_is_never_stalled() {
    let n = now0();
    let h = home("n962-primary-stall");
    let e = env(&h, n);
    assert!(signals::stalled_for_tests(&e, &quiet_workspace(n, true), n).is_none(), "the Primary is the owner's session, nobody re-dispatches it");
}

/// The true positive stays: a quiet child workspace (not the Primary) is still STALLED.
#[test]
fn n962_child_workspace_still_stalls() {
    let n = now0();
    let h = home("n962-child-stall");
    let e = env(&h, n);
    assert!(signals::stalled_for_tests(&e, &quiet_workspace(n, false), n).is_some(), "a dispatched workspace quiet past quiet_ms is STALLED");
}
// ---- GH #962 review round --------------------------------------------------------------------------------------------------

/// Review P2: the stall check exempts only a Primary checkout, not the escalation's exempt kinds: with `teammate` added to
/// exempt_kinds (so the escalation leaves teammates alone), a quiet teammate still stalls.
#[test]
fn n962r_a_quiet_teammate_still_stalls() {
    let n = now0();
    let h = home("n962r-mate-stall");
    let e = env(&h, n);
    let mut a = quiet_workspace(n, false);
    a.kind = "teammate".into();
    a.ws = None;
    a.parent = "lead".into();
    let mut esc = escalate::cfg().to_json();
    esc["exempt_kinds"] = json!(["main", "teammate"]);
    defaults::set_overlay(&[("agent_tracker.escalate", esc)]);
    let exempt = escalate::primary(&a);
    let stalled = signals::stalled_for_tests(&e, &a, n).is_some();
    defaults::set_overlay(&[]);
    assert!(exempt, "the overlay makes teammates escalation-exempt");
    assert!(stalled, "a quiet teammate is STALLED whatever exempt_kinds says");
}

/// GH #962 review: a child that kept a legacy `primary-<hash>` id after migration, but which the watcher classifies as no Primary
/// (ws.primary = false), still stalls; only the classification exempts (n962_primary_session_is_never_stalled keeps the real Primary
/// exempt).
#[test]
fn n962r_a_child_with_a_legacy_primary_id_still_stalls() {
    let n = now0();
    let h = home("n962r-legacy-id");
    let e = env(&h, n);
    let mut a = quiet_workspace(n, false);
    if let Some(w) = a.ws.as_mut() {
        w.id = "primary-abc".into();
    }
    assert!(signals::stalled_for_tests(&e, &a, n).is_some(), "a primary- prefix alone does not exempt");
}

// ---- GH #964: a deleted declared step ends the step ----

/// A workspace whose transcript started task 30 ("UA ladder for the gauge") and then sent `then` (more transcript lines) before going
/// idle 30 minutes; its DevSwarm plan has no open step, so the declared step comes from the task list calls only.
fn ws_step_then(h: &Path, n: u64, then: &[String]) {
    devswarm(h, n, Some(n));
    std::fs::write(h.join(".anti-hall/devswarm/plans/primary-1.json"), r#"{"worktreePath":"/wt/x","steps":[{"n":1,"text":"Add the gauge","status":"done"}]}"#)
        .unwrap();
    let start = json!({"taskId": "30", "subject": "UA ladder for the gauge", "status": "in_progress"});
    let mut lines = vec![prompt(n - 80 * MIN, "/wt/x"), tool(n - 70 * MIN, "s1", 5, "t1", "TaskUpdate", start), result(n - 70 * MIN + 1000, "t1", "ok", false)];
    lines.extend_from_slice(then);
    lines.push(asst(n - 30 * MIN, "s9", 5, 5, json!([{"type": "text", "text": "waiting on the lanes"}]), Some("end_turn")));
    write(&h.join(".claude/projects/p/sessW.jsonl"), &lines);
}

fn idle_rows(h: &Path, sid: &str) -> Vec<Value> {
    wake_rows(h, sid).into_iter().chain(queue(h, sid)).filter(|r| r["signal"] == "idle_open_task").collect()
}

/// #964 (live: "idle ... with its task still open (<task>)" named a task deleted 10 minutes earlier): a TaskUpdate that deletes the
/// declared step task ends the step as completing it does, so the idle workspace is not reported with that task open. True positives:
/// the same step still open fires naming it, and deleting ANOTHER task leaves the step open and the signal firing.
#[test]
fn n964_a_deleted_declared_step_is_never_reported_open_a_live_step_still_is() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let del = |id: &str| {
        [tool(n - 60 * MIN, "s2", 5, "t2", "TaskUpdate", json!({"taskId": id, "status": "deleted"})), result(n - 60 * MIN + 1000, "t2", "ok", false)]
    };
    let h = home("n964-deleted-step");
    ws_step_then(&h, n, &del("30"));
    let mut st = State::default();
    ticks_nudge(&h, &mut st, &["sessW"], &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessW");
    assert!(!a.open && a.step.is_empty() && a.step_task.is_empty(), "open={} step={:?} task={:?}", a.open, a.step, a.step_task);
    assert!(!a.flags.contains_key("idle_open_task") && idle_rows(&h, "sessW").is_empty(), "{:?}", idle_rows(&h, "sessW"));
    assert_eq!(a.steps_done, 0, "a deleted task is no finished step");
    for (tag, then) in [("n964-live-step", Vec::new()), ("n964-other-deleted", del("31").to_vec())] {
        let h = home(tag);
        ws_step_then(&h, n, &then);
        let mut st = State::default();
        ticks_nudge(&h, &mut st, &["sessW"], &[n, n + MIN, n + 2 * MIN]);
        let t = idle_rows(&h, "sessW").first().and_then(|r| r["text"].as_str().map(str::to_string)).unwrap_or_default();
        assert!(t.contains("UA ladder for the gauge"), "{tag}: the open idle step still fires: {t:?}");
    }
}

/// #964 (Codex P1 on the minimal fix): completion is the transcript's own word, never a member of nudges.idle_wake.closed_statuses;
/// with that list emptied by an override, completing the declared step still counts the step and ends it.
#[test]
fn n964_completing_the_step_counts_and_ends_it_even_with_closed_statuses_emptied() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n964-closed-empty");
    let done =
        [tool(n - 60 * MIN, "s2", 5, "t2", "TaskUpdate", json!({"taskId": "30", "status": "completed"})), result(n - 60 * MIN + 1000, "t2", "ok", false)];
    ws_step_then(&h, n, &done);
    let mut iw = defaults::raw("nudges.idle_wake").to_json();
    iw["closed_statuses"] = json!([]);
    defaults::set_overlay(&[("nudges.idle_wake", iw)]);
    let mut st = State::default();
    ticks_nudge(&h, &mut st, &["sessW"], &[n, n + MIN]);
    let (steps, open, step) = {
        let a = agent(&st, "sessW");
        (a.steps_done, a.open, a.step.clone())
    };
    defaults::set_overlay(&[]);
    assert_eq!(steps, 1, "the completion counted");
    assert!(!open && step.is_empty(), "the completed step ended: open={open} step={step:?}");
}

// ---- #972 class 7: the tracker's wake-watch coverage follows the live lock, every tick -------------------------------

/// The 2026-11-27 workspace layout: the session's own descriptor `primary-p1` (with an archive twin written long ago), the app's
/// sessionless row `app-row` on the same checkout, and the watcher's live lock under `primary-p1` naming the session.
fn sky_layout(h: &Path, n: u64, lock: bool) {
    let d = h.join(".anti-hall/devswarm");
    write(
        &h.join(".claude/projects/p/sessP.jsonl"),
        &[prompt(n - 5 * MIN, "/wt/sky"), asst(n - MIN, "p1", 5, 5, json!([{"type": "text", "text": "on it"}]), Some("end_turn"))],
    );
    for sub in ["workspaces", "plans", "locks", "archived"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(d.join("archived/primary-p1.json"), r#"{"id":"primary-p1","sessionId":"sessP","worktreePath":"/wt/sky"}"#).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(90 * 24 * 3600);
    std::fs::File::options().write(true).open(d.join("archived/primary-p1.json")).unwrap().set_modified(old).unwrap();
    std::fs::write(d.join("workspaces/app-row.json"), r#"{"id":"app-row","sessionId":null,"worktreePath":"/wt/sky"}"#).unwrap();
    std::fs::write(d.join("workspaces/primary-p1.json"), r#"{"id":"primary-p1","sessionId":"sessP","worktreePath":"/wt/sky"}"#).unwrap();
    if lock {
        sky_lock(h, n);
    }
}

fn sky_lock(h: &Path, ts: u64) {
    let d = h.join(".anti-hall/devswarm/locks/wake-watch-primary-p1.lock");
    std::fs::write(d, json!({"ts": ts, "pid": std::process::id(), "sessionId": "sessP"}).to_string()).unwrap();
}

/// Ticks without arming the session wake stamp (the workspace path decides by the DevSwarm lock alone).
fn ticks_bare(h: &Path, st: &mut State, at: &[u64]) {
    for t in at {
        tick(&env(h, *t), st);
    }
}

#[test]
fn n972_a_live_lock_under_the_sessions_own_descriptor_covers_it_despite_a_stale_archive_twin() {
    let h = home("n972-sky");
    let n = now0();
    sky_layout(&h, n, true);
    let mut st = State::default();
    ticks_bare(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    let a = agent(&st, "sessP");
    let w = a.ws.as_ref().expect("the session is a workspace");
    assert_eq!((w.id.as_str(), w.armed), ("primary-p1", Some(true)), "bound to its own descriptor and covered: {w:?}");
    assert!(escalate::primary(a), "its own descriptor says Primary");
    assert!(!a.flags.contains_key("monitor_unarmed"), "{:?}", a.flags.keys().collect::<Vec<_>>());
    assert!(queue(&h, "sessP").iter().all(|r| r["signal"] != "monitor_unarmed"), "{:?}", queue(&h, "sessP"));
}

#[test]
fn n972_coverage_is_judged_again_every_tick_not_frozen_at_first_sight() {
    // the row was first seen with no watcher (the flag went up); the watcher armed later and its lock is live: the next tick must see it
    let h = home("n972-refresh");
    let n = now0();
    sky_layout(&h, n, false);
    let mut st = State::default();
    ticks_bare(&h, &mut st, &[n, n + 2 * MIN, n + 4 * MIN]);
    assert_eq!(agent(&st, "sessP").ws.as_ref().and_then(|w| w.armed), Some(false), "no lock yet: not covered");
    assert!(agent(&st, "sessP").flags.contains_key("monitor_unarmed"), "the true positive still fires");
    sky_lock(&h, n + 5 * MIN);
    ticks_bare(&h, &mut st, &[n + 5 * MIN, n + 6 * MIN]);
    let a = agent(&st, "sessP");
    assert_eq!(a.ws.as_ref().and_then(|w| w.armed), Some(true), "{:?}", a.ws);
    assert!(!a.flags.contains_key("monitor_unarmed"), "the flag clears once the live lock covers it");
}

#[test]
fn n972_a_sessionless_app_row_never_displaces_the_sessions_own_descriptor() {
    // no archive twin, no lock: whichever order the rows are read in, the session-id match wins over the checkout match
    let h = home("n972-order");
    let n = now0();
    sky_layout(&h, n, false);
    std::fs::remove_file(h.join(".anti-hall/devswarm/archived/primary-p1.json")).unwrap();
    let mut st = State::default();
    ticks_bare(&h, &mut st, &[n, n + MIN, n + 2 * MIN]);
    assert_eq!(agent(&st, "sessP").ws.as_ref().map(|w| w.id.as_str()), Some("primary-p1"));
}

// ---- #972 class 27: STALLED, drift and idle-open on waiting or Primary rows ------------------------------------------------

/// Every compliant workspace keeps a wake-watch Monitor armed (owner rule), so an armed wake is no evidence of a stated wait: a quiet
/// child workspace with its Monitor armed still stalls (the Primary is exempt by n962_primary_session_is_never_stalled).
#[test]
fn n972_an_armed_wake_watch_does_not_exempt_a_quiet_child_workspace_from_stalled() {
    let n = now0();
    let h = home("n972-stall-armed");
    let e = env(&h, n);
    let mut a = quiet_workspace(n, false);
    a.armed_until = n + 20 * MIN;
    assert!(signals::stalled_for_tests(&e, &a, n).is_some());
}

fn drifting(n: u64) -> Agent {
    Agent {
        id: "lead972".into(),
        kind: "main".into(),
        step: "T-53 stall on scheduled wait".into(),
        step_task: "53".into(),
        step_events: 50,
        work: ["disk", "cleanup", "cargo", "target"].iter().map(|w| (*w).to_string()).collect(),
        last_output_ms: n,
        ..Agent::default()
    }
}

#[test]
fn n972_drift_skips_a_step_task_another_agent_owns_and_quotes_the_current_subject() {
    let n = now0();
    let a = drifting(n);
    let mut st = State::default();
    let task = |owner: &str| compliance::Task {
        id: "53".into(),
        subject: "T-53 tracker guard misfires on waits".into(),
        status: "in_progress".into(),
        owner: owner.into(),
        ..compliance::Task::default()
    };
    // the true positive: the session's own step, renamed; the reminder names the current subject, not the old text
    let own = signals::drift_for_tests(&a, &st, &[task("")]).expect("its own step still drifts");
    assert_eq!(own.1, "T-53 tracker guard misfires on waits");
    // the reported case: a live lane owns the task, so the coordinator's work elsewhere is no drift from it
    st.agents.insert(
        "lane962".into(),
        Agent { id: "lane962".into(), name: "lane-962".into(), kind: "teammate".into(), parent: "lead972".into(), ..Agent::default() },
    );
    assert!(signals::drift_for_tests(&a, &st, &[task("lane-962")]).is_none());
    // an owner nobody tracks (a stale name) decides nothing
    assert!(signals::drift_for_tests(&a, &st, &[task("ghost")]).is_some());
}

/// T-1189: with two tasks in progress the declared step is the newer one; work on the older one is no drift from it.
#[test]
fn drift_is_silent_when_the_work_belongs_to_another_task_in_progress() {
    let a = drifting(now0());
    let st = State::default();
    let task = |id: &str, subject: &str, status: &str| compliance::Task {
        id: id.into(),
        subject: subject.into(),
        status: status.into(),
        ..compliance::Task::default()
    };
    let step = task("53", "T-53 tracker guard misfires on waits", "in_progress");
    let older = "T-40 reclaim cargo target space";
    let run = |other: compliance::Task| signals::drift_for_tests(&a, &st, &[other, step.clone()]);
    assert!(run(task("40", older, "in_progress")).is_none(), "the work is on the older task");
    assert!(run(task("40", older, "pending")).is_some(), "a task nobody started explains no work");
    assert!(run(task("40", "T-40 translate the welcome mail", "in_progress")).is_some(), "the work matches neither task");
    assert!(run(task("40", "", "in_progress")).is_some(), "a task with no words matches nothing");
}

#[test]
fn n972_idle_open_task_never_fires_on_a_primary_row() {
    let n = now0();
    let st = State::default();
    let mut a = quiet_workspace(n, true);
    a.running = false;
    a.open = true;
    a.last_output_ms = n - 30 * MIN;
    assert!(signals::idle_open_task_for_tests(&a, &st, n).is_none(), "the Primary is the owner's session");
    a.ws.as_mut().unwrap().primary = false;
    assert!(signals::idle_open_task_for_tests(&a, &st, n).is_some(), "the true positive: an idle child workspace with its task open");
}

// ---- #972 class 2 / #961: a hold the session answered (wrote the task after a reminder named it) is confirmed -----------------

fn confirm_ms() -> u64 {
    defaults::raw("nudges.hold").get("confirm_ms").and_then(V::as_integer).unwrap() as u64
}

/// Set a task file's mtime to the simulated clock `at` (a real write's mtime is the time of the write).
fn touch_task_at(h: &Path, sid: &str, id: &str, at: u64) {
    let sid8: String = sid.chars().take(8).collect();
    let p = h.join(".claude/tasks").join(format!("session-{sid8}")).join(format!("{id}.json"));
    std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(at)).unwrap();
}

/// Write a task file and, as the session would, the TaskUpdate call that saved its blocker (`metadata.blockedOn`) at the simulated
/// clock `at` (the tracker compares the call's time with the tick time of the reminder).
fn task_file_at(h: &Path, sid: &str, t: Value, at: u64) {
    task_file(h, sid, t.clone());
    let id = format!("tu{at}");
    let input = json!({"taskId": t["id"], "metadata": t["metadata"]});
    touch_task_at(h, sid, t["id"].as_str().unwrap(), at);
    let p = sess(h, sid);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p).unwrap();
    writeln!(f, "{}\n{}", tool(at, &format!("m{at}"), 5, &id, "TaskUpdate", input), result(at + 500, &id, "Updated task", false)).unwrap();
}

fn n972_hold_rows(h: &Path) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    queue(h, SID).into_iter().chain(wake_rows(h, SID)).filter(|r| r["signal"] == "hold_expired" && seen.insert(r["id"].to_string())).collect()
}

#[test]
fn n972_a_hold_saved_again_after_its_reminder_is_confirmed_and_silent_for_confirm_ms() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n972-confirm");
    let (max, conf) = (hold_max(), confirm_ms());
    let task =
        json!({"id": "28", "subject": "Task 28", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the store review"}});
    task_file_at(&h, SID, task.clone(), n - MIN);
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    assert_eq!(n972_hold_rows(&h).len(), 1, "the true positive: an expired hold is reminded");
    // the session answers: the same reason saved again, minutes after the reminder (the 2FA "refreshed minutes earlier" case)
    task_file_at(&h, SID, task.clone(), n + max + 5 * MIN);
    let mut at = n + max + 6 * MIN;
    while at < n + max + conf {
        ticks(&h, &mut st, &[at]);
        at += 31 * MIN;
    }
    assert_eq!(n972_hold_rows(&h).len(), 1, "confirmed: silent for confirm_ms, not every cooldown {:?}", n972_hold_rows(&h));
    // bounded: past confirm_ms it speaks again
    ticks(&h, &mut st, &[n + max + 6 * MIN + conf + MIN]);
    assert_eq!(n972_hold_rows(&h).len(), 2, "the confirmation runs out");
}

#[test]
fn n972_an_unanswered_hold_keeps_its_cooldown_and_a_new_reason_runs_the_plain_clock() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n972-unanswered");
    let max = hold_max();
    let task = |m: &str| json!({"id": "69", "subject": "Task 69", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": m}});
    task_file_at(&h, SID, task("waiting on the CI run"), n - MIN);
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN, n + max + 32 * MIN]);
    assert_eq!(n972_hold_rows(&h).len(), 2, "no answer: reminded again after the cooldown");
    // answered with a new reason: confirmed, tied to that reason
    task_file_at(&h, SID, task("CI green, waiting on the reviewer"), n + max + 40 * MIN);
    ticks(&h, &mut st, &[n + max + 41 * MIN]);
    let k = agent(&st, SID).hold_confirmed.get("69").map(|c| c.0.clone()).expect("confirmed");
    // a later reason no reminder named is a fresh hold on the plain clock, not covered by the old confirmation
    task_file_at(&h, SID, task("reviewer replied, waiting on the deploy window"), n + max + 50 * MIN);
    ticks(&h, &mut st, &[n + max + 51 * MIN]);
    let before = n972_hold_rows(&h).len();
    ticks(&h, &mut st, &[n + max + 51 * MIN + max + MIN]);
    assert_eq!(agent(&st, SID).hold_confirmed.get("69").map(|c| c.0.clone()), Some(k), "the confirmation stays tied to the reason it confirmed");
    assert_eq!(n972_hold_rows(&h).len(), before + 1, "the new reason expired on the plain clock and was reminded");
}

// ---- #972 class 1: a stopped or snoozed child stays stopped or snoozed --------------------------------------------------------

/// A parent that stopped subagent `abc` 30 min ago (answered TaskStop) and a child transcript that ended mid-turn.
fn stopped_child(h: &Path, n: u64) {
    write(
        &sess(h, "parent"),
        &[
            prompt(n - 60 * MIN, "/w"),
            tool(n - 30 * MIN, "p1", 5, "toolu_stop1", "TaskStop", json!({"task_id": "abc"})),
            result(n - 30 * MIN + 1000, "toolu_stop1", "Successfully stopped task: abc (Docs-drift review)", false),
        ],
    );
    write(
        &h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl"),
        &[
            prompt(n - 70 * MIN, "/w"),
            asst(n - 65 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "The gate is still running in the background, I will report."}]), None),
        ],
    );
    register(h, std::process::id(), "parent", "busy", n);
}

#[test]
fn n972_a_stop_outlives_the_launching_transcripts_tail_window() {
    let h = home("n972-sticky-stop");
    let n = now0();
    stopped_child(&h, n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert_eq!(signals::state_of(agent(&st, "abc")), "done", "the answered stop ends it");
    // the parent keeps working: its transcript grows far past the scan's tail window, so the stop is no longer visible there
    let filler: Vec<String> =
        (0..400).map(|i| asst(n + 2 * MIN + i, &format!("f{i}"), 5, 5, json!([{"type": "text", "text": "x".repeat(2000)}]), None)).collect();
    let mut tb = defaults::raw("agent_scan.tail_bytes").to_json();
    tb = json!(tb.as_u64().unwrap().min(200_000));
    defaults::set_overlay(&[("agent_scan.tail_bytes", tb)]);
    append(&sess(&h, "parent"), &filler);
    ticks(&h, &mut st, &[n + 10 * MIN, n + 40 * MIN, n + 80 * MIN]);
    let (state, flags) = (signals::state_of(agent(&st, "abc")), agent(&st, "abc").flags.keys().cloned().collect::<Vec<_>>());
    defaults::set_overlay(&[]);
    assert_eq!(state, "done", "the stop is kept after it left the window");
    assert!(
        flags.iter().all(|f| !["hung", "false_claim", "idle_open_task", "stalled"].contains(&f.as_str())),
        "no live-agent row about a stopped child: {flags:?}"
    );
}

#[test]
fn n972_a_stopped_child_that_writes_again_is_tracked_again() {
    let h = home("n972-resume");
    let n = now0();
    stopped_child(&h, n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert!(agent(&st, "abc").stopped_at > 0);
    append(
        &h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl"),
        &[asst(n + 5 * MIN, "s2", 5, 5, json!([{"type": "text", "text": "resumed"}]), None)],
    );
    ticks(&h, &mut st, &[n + 6 * MIN]);
    assert_eq!(agent(&st, "abc").stopped_at, 0, "output written well after the stop resumes it");
}

#[test]
fn n972_a_snoozed_teammate_gets_no_false_claim_until_the_snooze_runs_out() {
    let n = now0();
    let h = home("n972-snooze-claim");
    main_session(&h, "parent", n, 1, "waiting");
    write(
        &sub_path(&h, "parent"),
        &[
            prompt(n - 30 * MIN, "/w"),
            tool(n - 20 * MIN, "s1", 5, "t1", "Read", json!({"file_path": "/w/a"})),
            result(n - 20 * MIN + 500, "t1", "ok", false),
            asst(n - 10 * MIN, "s2", 5, 5, json!([{"type": "text", "text": "The gate is still running in the background, I will report."}]), Some("end_turn")),
        ],
    );
    let mut st = State::default();
    st.nudge_snooze.insert("w1|false_claim".into(), nudge::Snooze { until: n + 240 * MIN, snoozes: 1, min: 240, held: 0 });
    let claims = |h: &Path| queue(h, "parent").into_iter().filter(|r| r["signal"] == "false_claim").count();
    ticks(&h, &mut st, &[n, n + MIN, n + 60 * MIN]);
    assert_eq!(claims(&h), 0, "snoozed by its parent");
    ticks(&h, &mut st, &[n + 241 * MIN, n + 242 * MIN]);
    assert_eq!(claims(&h), 1, "bounded: once the snooze runs out the claim is reported");
}

// ---- #972 class 3: outcomes the health nudge missed ---------------------------------------------------------------------------

/// A subagent of `parent` that ran `calls` (each answered ok) and is still in its turn.
fn sub_with_calls(h: &Path, n: u64, calls: &[(&str, Value)]) {
    main_session(h, "parent", n, 1, "waiting");
    let mut lines = vec![prompt(n - 30 * MIN, "/w")];
    for (i, (name, input)) in calls.iter().enumerate() {
        let id = format!("t{i}");
        lines.push(tool(n - 20 * MIN + i as u64 * 1000, &format!("s{i}"), 5, &id, name, input.clone()));
        lines.push(result(n - 20 * MIN + i as u64 * 1000 + 500, &id, "ok", false));
    }
    write(&sub_path(h, "parent"), &lines);
}

#[test]
fn n972_a_merge_after_a_cd_is_an_outcome() {
    let n = now0();
    let h = home("n972-merge");
    sub_with_calls(
        &h,
        n,
        &[("Bash", json!({"command": "cd /w/repo && gh pr merge 840 --squash"})), ("Bash", json!({"command": "cd /w/repo && echo gh pr merge 841"}))],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "w1");
    assert_eq!((a.shipped, a.progress), (1, weight("merge")), "the merge in the second segment counts, the quoted one in an echo does not");
}

#[test]
fn n972_a_childs_report_to_its_lead_is_an_outcome_a_message_to_a_peer_is_not() {
    let n = now0();
    let h = home("n972-report");
    let report = "Findings, round 3: P1 the hold clock restarts on a same-text save; P2 the owner notice shows 0s; P2 drift quotes old text.";
    sub_with_calls(
        &h,
        n,
        &[
            ("SendMessage", json!({"to": "main", "message": report})),
            ("SendMessage", json!({"to": "lane-x", "message": report})),
            ("SendMessage", json!({"to": "main", "message": "still working"})),
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "w1");
    assert_eq!((a.reports, a.progress), (1, weight("report")), "one report to the lead; the peer message and the short ping are no outcome");
}

#[test]
fn n972_a_session_whose_descriptor_is_gone_is_a_main_session_again_covered_by_its_own_stamp() {
    let h = home("n972-unbind");
    let n = now0();
    sky_layout(&h, n, true);
    std::fs::remove_file(h.join(".anti-hall/devswarm/archived/primary-p1.json")).unwrap();
    let mut st = State::default();
    ticks_bare(&h, &mut st, &[n, n + MIN]);
    assert_eq!(agent(&st, "sessP").kind, kind_name("workspace"));
    // the app archived both rows: the session is no workspace any more; its own session wake stamp is armed and a child runs
    let d = h.join(".anti-hall/devswarm/workspaces");
    std::fs::remove_file(d.join("primary-p1.json")).unwrap();
    std::fs::remove_file(d.join("app-row.json")).unwrap();
    running_sub(&h, "sessP", n + 5 * MIN, 1);
    ticks(&h, &mut st, &[n + 5 * MIN, n + 6 * MIN, n + 7 * MIN]);
    let a = agent(&st, "sessP");
    assert!(a.ws.is_none() && a.kind == kind_name("main"), "kind={} ws={:?}", a.kind, a.ws);
    assert!(escalate::primary(a), "the main session is exempt from the runtime ladder");
    assert!(!a.flags.contains_key("monitor_unarmed"), "its own armed stamp covers it: {:?}", a.flags.keys().collect::<Vec<_>>());
}

/// Codex #838 P1.1: the old stop notice stays in the parent's tail while the resumed child keeps working; over several ticks the old
/// notice must never re-latch the stop.
#[test]
fn n972r_a_resumed_child_is_not_re_latched_by_its_old_stop_notice_over_several_ticks() {
    let h = home("n972r-relatch");
    let n = now0();
    stopped_child(&h, n);
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert_eq!(signals::state_of(agent(&st, "abc")), "done", "the true positive: the answered stop ends it");
    let child = h.join(".claude/projects/p/parent/subagents/agent-abc.jsonl");
    for (i, t) in [5u64, 6, 7, 8].iter().enumerate() {
        append(&child, &[tool(n + t * MIN, &format!("r{i}"), 5, &format!("rt{i}"), "Read", json!({"file_path": "/w/a"}))]);
        ticks(&h, &mut st, &[n + t * MIN + 1000]);
        let a = agent(&st, "abc");
        assert!(a.stopped_at == 0 && !a.finished, "tick {i}: re-latched by the stop at n-30min: stopped_at={} finished={}", a.stopped_at, a.finished);
    }
}

/// Codex #838 P1.2: a live lock that names the session but belongs to another workspace (another checkout, another inbox) does not
/// cover the workspace the session is bound to.
#[test]
fn n972r_a_lock_naming_the_session_under_another_checkout_does_not_cover_it() {
    let h = home("n972r-other-inbox");
    let n = now0();
    devswarm(&h, n, None);
    let d = h.join(".anti-hall/devswarm");
    std::fs::write(d.join("workspaces/wsB.json"), r#"{"id":"wsB","sessionId":"other","worktreePath":"/wt/b"}"#).unwrap();
    std::fs::write(d.join("locks/wake-watch-wsB.lock"), json!({"ts": n, "pid": std::process::id(), "sessionId": "sessW"}).to_string()).unwrap();
    let mut st = State::default();
    ticks_bare(&h, &mut st, &[n, n + MIN]);
    assert_eq!(agent(&st, "sessW").ws.as_ref().map(|w| (w.id.as_str(), w.armed)), Some(("ws1", Some(false))), "B's watcher reads B's inbox");
    // the true positive of coverage: a lock under its own row
    std::fs::write(d.join("locks/wake-watch-ws1.lock"), json!({"ts": n + 2 * MIN, "pid": std::process::id(), "sessionId": "sessW"}).to_string()).unwrap();
    ticks_bare(&h, &mut st, &[n + 2 * MIN]);
    assert_eq!(agent(&st, "sessW").ws.as_ref().and_then(|w| w.armed), Some(true));
}

/// Codex #838 P1.3: the same status message sent again earns nothing; only distinct reports are outcomes.
#[test]
fn n972r_a_repeated_report_earns_no_fresh_progress() {
    let n = now0();
    let h = home("n972r-repeat-report");
    let status = "Status: still working on the hold bookkeeping, tests pending, ETA about thirty minutes from now, no blockers so far.";
    let other = "Findings, round 4: P1 the stop notice re-latches; P2 the drift dedupe keys the old text; P2 an unrelated write confirms.";
    sub_with_calls(
        &h,
        n,
        &[
            ("SendMessage", json!({"to": "main", "message": status})),
            ("SendMessage", json!({"to": "main", "message": status})),
            ("SendMessage", json!({"to": "main", "message": format!("  {status}  ")})),
            ("SendMessage", json!({"to": "main", "message": other})),
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "w1");
    assert_eq!((a.reports, a.progress), (2, 2 * weight("report")), "two distinct reports, the repeats earn nothing");
}

/// Codex #838 P1.3 (merge): a merge segment the shell may skip (after `||`), or whose failure the call's success does not rule out (a
/// `;` or `|` after it), earns no shipping credit; one the whole call's success proves ran does.
#[test]
fn n972r_a_merge_credits_only_when_the_calls_success_proves_it_ran() {
    let n = now0();
    for (tag, cmd, want) in [
        ("or", "true || gh pr merge 42", 0),
        ("semi-after", "gh pr merge 42 ; true", 0),
        ("pipe", "gh pr merge 42 | tee /dev/null", 0),
        ("and", "cd /w/repo && gh pr merge 42 && echo merged", 1),
        ("semi-before", "cd /w/repo ; gh pr merge 42", 1),
    ] {
        let h = home(&format!("n972r-merge-{tag}"));
        sub_with_calls(&h, n, &[("Bash", json!({"command": cmd}))]);
        let mut st = State::default();
        ticks(&h, &mut st, &[n]);
        assert_eq!(agent(&st, "w1").shipped, want, "{tag}: {cmd}");
    }
}

/// Codex #838 P2.4: a write of the task that does not touch its blocker (a subject fix) is no answer to the hold reminder.
#[test]
fn n972r_an_unrelated_task_write_does_not_confirm_the_hold() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n972r-subject-write");
    let max = hold_max();
    let task = |subj: &str| json!({"id": "75", "subject": subj, "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the store review"}});
    task_file_at(&h, SID, task("Task 75"), n - MIN);
    main_session(&h, SID, n, 15, "waiting");
    append(
        &sess(&h, SID),
        &[
            tool(n - MIN, "m0", 5, "tu0", "TaskUpdate", json!({"taskId": "75", "metadata": {"blockedOn": "waiting on the store review"}})),
            result(n - MIN + 500, "tu0", "Updated task", false),
        ],
    );
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    assert_eq!(n972_hold_rows(&h).len(), 1);
    // a subject fix after the reminder: the file changes, the blocker does not
    task_file(&h, SID, task("Task 75 (renamed)"));
    touch_task_at(&h, SID, "75", n + max + 5 * MIN);
    append(
        &sess(&h, SID),
        &[
            tool(n + max + 5 * MIN, "m1", 5, "tu1", "TaskUpdate", json!({"taskId": "75", "subject": "Task 75 (renamed)"})),
            result(n + max + 5 * MIN + 500, "tu1", "Updated task", false),
        ],
    );
    ticks(&h, &mut st, &[n + max + 6 * MIN, n + max + 32 * MIN]);
    assert!(!agent(&st, SID).hold_confirmed.contains_key("75"), "no blocker field was written");
    assert_eq!(n972_hold_rows(&h).len(), 2, "unanswered: reminded again after the cooldown");
}

/// Codex #838 P2.5: the once-per-step dedupe of drift keys on the step the reminder is about (the task's current subject), so a rename
/// is a new step that may be reminded again.
#[test]
fn n972r_a_renamed_step_is_a_new_step_for_the_drift_dedupe() {
    let n = now0();
    let h = home("n972r-drift-rename");
    let task = |subj: &str| json!({"id": "53", "subject": subj, "status": "in_progress", "owner": "", "blockedBy": []});
    task_file(&h, SID, task("T-53 stall on scheduled wait"));
    let mut lines = vec![
        prompt(n - 60 * MIN, "/w"),
        tool(n - 50 * MIN, "u0", 5, "tu", "TaskUpdate", json!({"taskId": "53", "status": "in_progress", "subject": "T-53 stall on scheduled wait"})),
        result(n - 50 * MIN + 500, "tu", "Updated task", false),
    ];
    for i in 0..12u64 {
        let id = format!("b{i}");
        lines.push(tool(
            n - 40 * MIN + i * 1000,
            &format!("c{i}"),
            5,
            &id,
            "Bash",
            json!({"command": format!("du -sh /cache/derived/data{i} && rm -rf /cache/derived/data{i}")}),
        ));
        lines.push(result(n - 40 * MIN + i * 1000 + 500, &id, "ok", false));
    }
    lines.push(asst(n - 30 * MIN, "e", 5, 5, json!([{"type": "text", "text": "cleaned"}]), Some("end_turn")));
    write(&sess(&h, SID), &lines);
    let drifts = |h: &Path| queue(h, SID).into_iter().filter(|r| r["signal"] == "drift").count();
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + MIN]);
    assert_eq!(drifts(&h), 1, "the true positive: drift from the declared step");
    take_queue(&h, SID);
    task_file(&h, SID, task("T-53 tracker guard misfires on waits"));
    ticks(&h, &mut st, &[n + 70 * MIN, n + 71 * MIN]);
    assert_eq!(drifts(&h), 2, "the renamed step is a new step: reminded again after the cooldown");
}

// ---- #972 round 3 (Codex #839) ----------------------------------------------------------------------------------------

/// A teammate stopped by name (answered TaskStop at n-50, still in the parent's tail) with `extra` appended to its transcript.
fn stopped_mate(h: &Path, n: u64, extra: &[String]) {
    write(&sess(h, "parent"), &[prompt(n - 80 * MIN, "/w")]);
    append(
        &sess(h, "parent"),
        &[
            json!({"type": "user", "timestamp": iso(n - 60 * MIN), "toolUseResult": {"status": "teammate_spawned", "name": "ax", "agent_id": "ax-1"},
               "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_a", "content": "Spawned successfully."}]}})
            .to_string(),
            tool(n - 50 * MIN, "p3", 5, "toolu_s", "TaskStop", json!({"task_id": "ax"})),
            result(n - 50 * MIN + 1000, "toolu_s", "{\"message\":\"Successfully stopped task: t1 (x)\",\"task_id\":\"t1\"}", false),
        ],
    );
    let mut lines = vec![prompt(n - 70 * MIN, "/w"), asst(n - 46 * MIN, "s1", 5, 5, json!([{"type": "text", "text": "working"}]), None)];
    lines.extend_from_slice(extra);
    mate(h, "ax-1", "ax", "team-e", &lines);
    roster(h, "team-e", &["ax"]);
    register(h, std::process::id(), "parent", "busy", n);
}

/// Codex #839 P1.1: a teammate the lead resumes after an answered TaskStop (a new inbound message after the stop opens a new turn) is
/// running again on every tick; the killed turn's late tail (output with no inbound message after the stop) stays done.
#[test]
fn n972r3_a_teammate_resumed_by_a_new_message_after_its_stop_is_running_again() {
    let n = now0();
    let h = home("n972r3-mate-resume");
    stopped_mate(&h, n, &[
        json!({"type": "user", "timestamp": iso(n - 10 * MIN), "message": {"role": "user", "content": "<teammate-message teammate_id=\"team-lead\">continue with item 2</teammate-message>"}}).to_string(),
        tool(n - 9 * MIN, "s2", 5, "r1", "Read", json!({"file_path": "/w/a"})),
    ]);
    let mut st = State::default();
    for t in [n, n + MIN, n + 2 * MIN] {
        ticks(&h, &mut st, &[t]);
        let a = agent(&st, "ax-1");
        assert!(
            !a.finished && signals::state_of(a) == "running",
            "resumed by the lead's message after the stop: {} finished={}",
            signals::state_of(a),
            a.finished
        );
    }
    // the killed turn's tail (no inbound message after the stop) stays done
    let h2 = home("n972r3-mate-tail");
    stopped_mate(&h2, n, &[asst(n - 45 * MIN, "s3", 5, 5, json!([{"type": "text", "text": "late line"}]), None)]);
    let mut st2 = State::default();
    ticks(&h2, &mut st2, &[n, n + MIN, n + 2 * MIN]);
    assert_eq!(signals::state_of(agent(&st2, "ax-1")), "done");
}

/// Codex #839 P1.2: a TaskUpdate of the blocker whose result is an error did not write anything and confirms nothing.
#[test]
fn n972r3_a_failed_blocker_update_does_not_confirm_the_hold() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let n = now0();
    let h = home("n972r3-failed-update");
    let max = hold_max();
    task_file(
        &h,
        SID,
        json!({"id": "81", "subject": "Task 81", "status": "pending", "owner": "", "blockedBy": [], "metadata": {"blockedOn": "waiting on the store review"}}),
    );
    main_session(&h, SID, n, 15, "waiting");
    let mut st = State::default();
    ticks(&h, &mut st, &[n, n + max + MIN]);
    assert_eq!(n972_hold_rows(&h).len(), 1);
    let at = n + max + 5 * MIN;
    append(
        &sess(&h, SID),
        &[
            tool(at, "mf", 5, "tuf", "TaskUpdate", json!({"taskId": "81", "metadata": {"blockedOn": "waiting on the store review"}})),
            result(at + 500, "tuf", "Error: task list is locked", true),
        ],
    );
    ticks(&h, &mut st, &[n + max + 6 * MIN, n + max + 32 * MIN]);
    assert!(!agent(&st, SID).hold_confirmed.contains_key("81"), "an errored update confirms nothing");
    assert_eq!(n972_hold_rows(&h).len(), 2, "still unanswered: reminded again after the cooldown");
}

// ---- #862: no free snoozes on runtime nudges ------------------------------------------------------------------

/// Append a `snooze` answer row for child `abc` with a stated reason.
fn answer_snooze_reason(e: &Env, min: u64, reason: &str) {
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "snooze", "text": reason, "min": min})).unwrap();
}

/// The block rows the loop published for the coordinator's Stop check.
fn rt_escalation_rows(e: &Env) -> Vec<Value> {
    let p = e.dir().join(defaults::raw("agent_nudge.runtime_escalation").str_field("file"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap_or_else(|_| "{\"rows\":[]}".into())).unwrap();
    v["rows"].as_array().cloned().unwrap_or_default()
}

/// A runtime nudge open on `abc` (step 1, 46 min after its last outcome); returns (home, base time, child file, state).
fn rt_open_nudge(tag: &str) -> (PathBuf, u64, PathBuf, State) {
    let (h, n, child) = nudge_home(tag);
    drained();
    let mut st = State::default();
    let (commit, _) = spend_cycle(&child, 0, n);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + MIN, 1);
    rt_tick(&h, &child, &mut st, n + 46 * MIN, 2);
    assert!(st.nudges.contains_key("abc"), "step 1 opened");
    (h, n, child, st)
}

/// #862 item 1: a snooze with no outcome and no commit since the nudge was raised is refused (nothing held), and the coordinator is told
/// to narrow, re-dispatch fresh or stop; one new commit makes the next snooze stand.
#[test]
fn n862_a_snooze_without_progress_is_refused_with_a_commit_it_stands() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n862-progress");
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let before = wake_rows(&h, "parent");
    answer_snooze_reason(&e, 30, "");
    rt_tick(&h, &child, &mut st, n + 48 * MIN, 4);
    assert!(rt_texts(&h).iter().any(|text| text.contains("request stop") && !text.contains("stop ends it")), "the nudge describes a host stop request");
    // the refusal itself reached the parent's session queue (the assertion above also passes on the nudge's own text)
    assert!(queue(&h, "parent").iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains("snooze refused"))), "the refusal reminder is in the queue");
    assert_eq!(wake_rows(&h, "parent"), before, "a refused answer must not wake the coordinator");
    let nd = st.nudges.get("abc").expect("still open");
    assert_eq!((nd.snoozes, nd.snooze_until), (0, 0), "no progress since the nudge: the snooze is refused");
    assert!(st.nudge_snooze.is_empty(), "nothing kept per child and trigger");
    let said = rt_texts(&h).join("\n") + &queue(&h, "parent").iter().filter_map(|r| r["text"].as_str()).collect::<Vec<_>>().join("\n");
    assert!(said.contains("narrow") && said.contains("re-dispatch"), "the coordinator is told what to do: {said}");
    // a commit after the nudge: progress; the next snooze stands
    let (commit, _) = spend_cycle(&child, 1, n + 49 * MIN);
    append(&child, &commit);
    rt_tick(&h, &child, &mut st, n + 50 * MIN, 5);
    let e = rt_tick(&h, &child, &mut st, n + 51 * MIN, 6);
    let before = wake_rows(&h, "parent");
    answer_snooze_reason(&e, 30, "second attempt after a commit");
    rt_tick(&h, &child, &mut st, n + 52 * MIN, 7);
    let nd = st.nudges.get("abc").expect("still open");
    assert_eq!(wake_rows(&h, "parent"), before, "an accepted answer must not wake the coordinator");
    assert_eq!(nd.snoozes, 1, "progress since the nudge: the snooze stands");
    assert_eq!(nd.snooze_until, e.now_ms + 30 * MIN, "the hold starts when the answer is recorded");
}

/// #862 item 2: at most `snooze_max` snoozes per agent; past the cap the nudge is a coordinator Stop block naming the agent, and a
/// further snooze answer neither holds it nor releases the block.
#[test]
fn n862_past_the_snooze_cap_the_nudge_blocks_the_stop() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n862-cap");
    let cap = defaults::raw("agent_nudge.budget").get("snooze_max").and_then(V::as_integer).expect("snooze_max configured") as u64;
    assert_eq!(cap, 2);
    let mut t = n + 46 * MIN;
    let mut e = rt_tick(&h, &child, &mut st, t, 10);
    for i in 0..cap {
        let (commit, _) = spend_cycle(&child, 1 + i, t + MIN);
        append(&child, &commit);
        t += 2 * MIN;
        rt_tick(&h, &child, &mut st, t, 11 + i * 3);
        e = rt_tick(&h, &child, &mut st, t + MIN, 12 + i * 3);
        answer_snooze_reason(&e, 10, "progress made, continuing");
        t += 2 * MIN;
        rt_tick(&h, &child, &mut st, t, 13 + i * 3);
        assert_eq!(st.nudges.get("abc").map(|x| x.snoozes), Some(i + 1), "snooze {} stands", i + 1);
        t += 11 * MIN; // the 10 minute hold runs out
    }
    assert!(rt_escalation_rows(&e).iter().all(|r| r["block"] != true), "within the cap nothing blocks");
    // a third attempt, even after another commit, is past the cap
    let (commit, _) = spend_cycle(&child, 9, t);
    append(&child, &commit);
    t += MIN;
    rt_tick(&h, &child, &mut st, t, 40);
    e = rt_tick(&h, &child, &mut st, t + MIN, 41);
    answer_snooze_reason(&e, 10, "one more please");
    rt_tick(&h, &child, &mut st, t + 2 * MIN, 42);
    assert_eq!(st.nudges.get("abc").map(|x| x.snoozes), Some(cap), "the third snooze is refused");
    let rows = rt_escalation_rows(&e);
    assert!(rows.iter().any(|r| r["child"] == "abc" && r["block"] == true && r["hard"] == true), "a hard block row names the agent: {rows:?}");
    assert!(rt_stop(&h).contains("\"decision\":\"block\""), "the coordinator's Stop is blocked");
}

/// #862 item 3: past the hard token threshold (cache reads weighted as everywhere) the agent is a coordinator Stop block even though it
/// keeps producing outcomes; under the soft threshold nothing fires for a productive agent.
#[test]
fn n862_past_the_hard_token_budget_the_nudge_blocks_the_stop() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child) = nudge_home("n862-tokens");
    drained();
    let mut st = State::default();
    let w = work_repo("n862");
    let b = defaults::raw("agent_nudge.budget");
    let (soft, hard) = (b.get("token_soft").and_then(V::as_integer).unwrap() as u64, b.get("token_hard").and_then(V::as_integer).unwrap() as u64);
    assert!(soft < hard);
    // a commit every few minutes (always fresh progress) while the spend climbs past soft, then hard
    let mut t = n;
    let mut k = 0;
    let mut spent = 0u64;
    rt_tick(&h, &child, &mut st, t + MIN, 0);
    while spent < soft - 700_000 {
        let (commit, spend) = spend_cycle_in(&w, k, t);
        append(&child, &commit);
        append(&child, &spend);
        spent += 700_000;
        k += 1;
        t += 4 * MIN;
        rt_tick(&h, &child, &mut st, t, 100 + k);
    }
    assert!(!st.nudges.contains_key("abc"), "under soft nothing fires for a productive agent");
    while spent < hard {
        let (commit, spend) = spend_cycle_in(&w, k, t);
        append(&child, &commit);
        append(&child, &spend);
        spent += 700_000;
        k += 1;
        t += 4 * MIN;
        rt_tick(&h, &child, &mut st, t, 100 + k);
    }
    t += 4 * MIN;
    let e = rt_tick(&h, &child, &mut st, t, 300);
    assert!(st.nudges.contains_key("abc"), "soft was passed: the advisory fired");
    let rows = rt_escalation_rows(&e);
    assert!(rows.iter().any(|r| r["child"] == "abc" && r["block"] == true && r["hard"] == true), "hard budget: block row: {rows:?}");
    crate::discard::harmless(std::fs::remove_dir_all(&w)); // keep: cleanup
}

// ---- slice B4: a lock-queued wait is not a stall and not waste ----------------------------------------------------------------

fn waiting_call(label: &str, class: &str, n: u64, age: u64) -> Agent {
    let mut a = Agent { id: "w4".into(), kind: "subagent".into(), running: true, last_output_ms: n - age, ..Agent::default() };
    a.pending.insert("c1".into(), Pending { name: "Bash".into(), ts: n - age, label: label.into(), class: class.into(), ..Pending::default() });
    a
}

/// The lane rules order "foreground under the lock", so an agent parked 25 minutes in `lockf ... cargo-q.sh` (near-zero CPU) is neither
/// a `stalled_call` nor scored as waiting waste; the same age on an ordinary call still is a stall, and a build class is exempt too.
#[test]
fn a_lock_queued_call_is_not_a_stalled_call_and_adds_no_wait_to_the_waste_score() {
    let n = now0();
    let h = home("b4-lock");
    let e = env(&h, n);
    let age = 25 * MIN;
    let mut plain = waiting_call("Bash sleep 1500", "", n, age);
    assert!(waste::stall_check_for_tests(&e, &mut plain).0.contains("Bash sleep"), "control: an ordinary 25 min call is a stalled_call");
    for (label, class) in [("Bash lockf /tmp/cargo-heavy.lock cargo-q.sh nextest run", ""), ("Bash cargo-q.sh test", ""), ("Bash cargo build", "build")] {
        let mut a = waiting_call(label, class, n, age);
        let (why, level) = waste::stall_check_for_tests(&e, &mut a);
        assert!(why.is_empty() && level == 0, "{label}: {why}");
        a.samples = vec![Sample { t: n - lim("waste_window_ms"), ..Sample::default() }, Sample { t: n, tin: 2_000_000, ..Sample::default() }];
        let w = waste::input_of(&a, n).map(|i| i.wait).unwrap_or(0.0);
        assert_eq!(w, 0.0, "{label}: the queued wait adds nothing to the wait share");
    }
    let mut p2 = waiting_call("Bash sleep 1500", "", n, age);
    p2.samples = vec![Sample { t: n - lim("waste_window_ms"), ..Sample::default() }, Sample { t: n, tin: 2_000_000, ..Sample::default() }];
    assert!(waste::input_of(&p2, n).map(|i| i.wait).unwrap_or(0.0) > 0.5, "control: an ordinary long call still counts as waiting");
}

// ---- slice B5: a claim of background work is true while a background job has not ended ----------------------------------------

/// The launch of a background job always precedes the claim about it, so a running background cargo is not "nothing is running"; the
/// same claim with no job (or one past bg_bash_ms) still is a false claim.
#[test]
fn a_claim_of_running_background_work_is_true_while_a_background_job_has_not_ended() {
    let n = now0();
    let h = home("b5-claim");
    let e = env(&h, n);
    let mut a = Agent { id: "w5".into(), kind: "subagent".into(), running: false, last_output_ms: n - 10 * MIN, ..Agent::default() };
    a.said = vec!["The cargo build is still running in the background, I will report.".into()];
    assert!(signals::false_claim_for_tests(&e, &a, n).is_some(), "control: no job running, the claim is false");
    a.bg_bash = vec![n - 20 * MIN];
    a.bg_ids.insert("bwxyz".into(), n - 20 * MIN);
    assert!(signals::false_claim_for_tests(&e, &a, n).is_none(), "a background job launched before the claim and not ended is the work claimed");
    a.bg_ids.insert("bwxyz".into(), n - lim("bg_bash_ms") - MIN);
    assert!(signals::false_claim_for_tests(&e, &a, n).is_some(), "a job past bg_bash_ms no longer counts");
}

// ---- slice B7: a snooze offered during a build is not refused for want of an outcome ------------------------------------------

/// #862 refuses a snooze with no outcome and no commit since the nudge, but the runtime order offers "extend: snooze" exactly while a
/// long build or test is running: with a build call in flight (no result yet) the snooze stands; the same answer without one is refused.
#[test]
fn n862_a_snooze_stands_while_the_agent_is_inside_a_build_but_not_otherwise() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("b7-build");
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    answer_snooze_reason(&e, 30, "");
    rt_tick(&h, &child, &mut st, n + 48 * MIN, 4);
    assert_eq!(st.nudges.get("abc").expect("still open").snoozes, 0, "control: no outcome and no build: refused");
    append(&child, &[tool(n + 48 * MIN + 1000, "bk", 10, "gb", "Bash", json!({"command": "cargo build --release"}))]);
    let e = rt_tick(&h, &child, &mut st, n + 50 * MIN, 5);
    answer_snooze_reason(&e, 30, "release build running, no outcome until it ends");
    rt_tick(&h, &child, &mut st, n + 51 * MIN, 6);
    let nd = st.nudges.get("abc").expect("still open");
    assert_eq!(nd.snoozes, 1, "a build in flight is work: the snooze stands");
    assert!(nd.snooze_until > n + 51 * MIN);
}

// ---- #1235: snooze refusals are visible, owner notices line up, dropped answers are told -------------------------------------

/// The answers ledger rows.
fn ledger_rows(e: &Env) -> Vec<Value> {
    let p = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// #1235 P2-4: a snooze the verb recorded and the engine then refused is noted in the ledger the Stop check reads (`refused_at` = the
/// refused row's ts), and the engine does not read that note back as an answer.
#[test]
fn n1235_a_refused_snooze_leaves_a_refused_note_in_the_ledger() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1235-ledger");
    let mut e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    e.now_ms = n + 48 * MIN + 1; // the verb appended after the tick sampled its clock
    answer_snooze_reason(&e, 30, "");
    rt_tick(&h, &child, &mut st, n + 48 * MIN, 4);
    assert_eq!(st.nudges.get("abc").expect("open").snoozes, 0, "no progress: refused");
    let rows = ledger_rows(&e);
    assert!(rows.iter().any(|r| r["refused_at"] == e.now_ms && r["child"] == "abc"), "the refusal is in the ledger: {rows:?}");
    let lines = st.nudge_answer_lines;
    rt_tick(&h, &child, &mut st, n + 49 * MIN, 5);
    assert_eq!(st.nudges.get("abc").expect("open").snoozes, 0, "the note is never taken as an answer");
    assert!(st.nudge_answer_lines >= lines);
}

/// #1235 P3: past the hard token budget the engine refuses a snooze from any source (here the verb row the tick reads), with the hard
/// text, and counts it (`why = hard`), instead of counting a snooze the CLI alone refused.
#[test]
fn n1235_a_snooze_past_the_hard_token_budget_is_refused_by_the_engine_too() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1235-hard");
    drained();
    let hard = defaults::raw("agent_nudge.budget").get("token_hard").and_then(V::as_integer).unwrap() as u64;
    let (commit, _) = spend_cycle(&child, 7, n + 47 * MIN);
    append(&child, &commit); // progress, so only the hard budget refuses
    append(&child, &[asst(n + 48 * MIN, "big", hard + 1, 10, json!([{"type": "text", "text": "reading"}]), None)]);
    let e = rt_tick(&h, &child, &mut st, n + 50 * MIN, 8);
    answer_snooze_reason(&e, 30, "one more");
    rt_tick(&h, &child, &mut st, n + 51 * MIN, 9);
    assert_eq!(st.nudges.get("abc").expect("open").snoozes, 0, "past the hard budget no snooze stands");
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_snooze_refused", &[("why", "hard")]), 1);
    assert!(queue(&h, "parent").iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains("hard token budget"))));
}

/// #1235 P3: an answer row for a nudge the child no longer has is counted and the session that answered is told it was not applied.
#[test]
fn n1235_an_answer_for_a_replaced_nudge_is_counted_and_the_parent_is_told() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1235-dropped");
    drained();
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let sent_at = st.nudges.get("abc").expect("open").sent_at;
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    let row = json!({"ts": e.now_ms, "child": "abc", "answer": "stop", "text": "", "min": 0, "session": "parent", "nudge_at": sent_at + 1});
    sinks::append(&path, &row).unwrap();
    rt_tick(&h, &child, &mut st, n + 48 * MIN, 4);
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_nudge_answer_dropped", &[]), 1, "the dropped answer is counted");
    assert!(queue(&h, "parent").iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains("was not applied"))), "the parent is told");
    assert!(st.nudges.get("abc").expect("open").answer_class.is_empty(), "nothing was applied");
    let nudge = st.nudges.get_mut("abc").unwrap();
    nudge.parent = "another-parent".into();
    let row = json!({"ts": e.now_ms, "child": "abc", "answer": "stop", "session": "parent", "nudge_at": nudge.sent_at});
    sinks::append(&path, &row).unwrap();
    rt_tick(&h, &child, &mut st, n + 49 * MIN, 5);
    assert!(queue(&h, "parent").iter().any(|r| r["text"].as_str().is_some_and(|t| t.contains("belongs to another session"))));
    assert!(st.nudges.get("abc").expect("open").answer_class.is_empty());
}

/// #1235 P2-1: the owner notice after the last allowed snooze can fire: the shipped `snoozes_escalate` is not above `snooze_max`, and
/// with no cap at all (`snooze_max` 0) two snoozes whose hold ran out still tell the owner's channel.
#[test]
fn n1235_the_snooze_owner_notice_fires_when_the_second_hold_runs_out() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let budget = defaults::raw("agent_nudge.budget").get("snooze_max").and_then(V::as_integer).unwrap() as u64;
    assert!(lim_n("snoozes_escalate") <= budget, "the notice must be reachable under the shipped cap");
    snooze_until_notice("n1235-escalate");
    // The overlay is process-wide. Exercise the uncapped configuration in a separate process.
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "agents::tests::n1235_uncapped_snooze_notice_fixture"])
        .output()
        .unwrap();
    assert!(run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"), "{run:?}");
}

#[test]
#[ignore = "runs in isolation from the owner-notice test"]
fn n1235_uncapped_snooze_notice_fixture() {
    let mut budget = defaults::raw("agent_nudge.budget").to_json();
    budget["snooze_max"] = json!(0);
    defaults::set_overlay(&[("agent_nudge.budget", budget)]);
    snooze_until_notice("n1235-uncapped");
}

fn snooze_until_notice(tag: &str) {
    let (h, n, child, mut st) = rt_open_nudge(tag);
    let mut t = n + 46 * MIN;
    let mut e = rt_tick(&h, &child, &mut st, t, 10);
    for i in 0..lim_n("snoozes_escalate") {
        let (commit, _) = spend_cycle(&child, 1 + i, t + MIN);
        append(&child, &commit);
        t += 2 * MIN;
        rt_tick(&h, &child, &mut st, t, 11 + i * 3);
        e = rt_tick(&h, &child, &mut st, t + MIN, 12 + i * 3);
        answer_snooze_reason(&e, 10, "progress made, continuing");
        t += 2 * MIN;
        rt_tick(&h, &child, &mut st, t, 13 + i * 3);
        assert_eq!(st.nudges.get("abc").map(|x| x.snoozes), Some(i + 1));
        assert_eq!(st.nudges.get("abc").map(|x| x.escalated_at), Some(0), "not before the hold runs out");
        t += 11 * MIN;
    }
    rt_tick(&h, &child, &mut st, t, 60);
    assert!(st.nudges.get("abc").is_some_and(|x| x.escalated_at > 0), "the owner's channel was told when the last hold ran out");
    drop(e);
}

// ---- slice B8: the hand-off of a wait to the lead is one signal (false_claim), and it stands down while the job runs ------------

#[test]
fn a_waiting_on_hand_off_is_a_claim_only_while_no_background_job_runs() {
    let n = now0();
    let h = home("b8-claim");
    let e = env(&h, n);
    let mut a = Agent { id: "w8".into(), kind: "teammate".into(), running: false, last_output_ms: n - 10 * MIN, ..Agent::default() };
    a.said = vec!["Sent the lead: waiting on the release pipeline; wake me when done.".into()];
    assert!(signals::false_claim_for_tests(&e, &a, n).is_some(), "the hand-off line is a claim of work: with nothing running it is false");
    a.bg_ids.insert("bpipe".into(), n - 20 * MIN);
    assert!(signals::false_claim_for_tests(&e, &a, n).is_none(), "its background job still runs: the hand-off is true");
}

// ---- slice B10: the hard burn advisory and line are role-aware ----------------------------------------------------------------

/// A read-only role has nothing to commit: its hard advisory says "report findings, stop" (never "commit what works"), and the relief the
/// waste score gives it widens the hard line, so a reviewer past the implementer's line is not yet paused.
#[test]
fn the_hard_burn_advice_and_line_are_role_aware() {
    let n = now0();
    let h = home("b10-burn");
    let e = env(&h, n);
    let hi = defaults::num("burn.hard_tokens_no_outcome");
    let spent = |name: &str| {
        let mut a = Agent { id: format!("b10-{name}"), name: name.into(), kind: "subagent".into(), running: true, ..Agent::default() };
        a.samples = vec![Sample { t: n - 10 * MIN, ..Sample::default() }, Sample { t: n, tin: hi + 1, ..Sample::default() }];
        a
    };
    let (implementer, reviewer) = (spent("fix the bug"), spent("security reviewer"));
    assert!(signals::burn_hard_for_tests(&e, &implementer, n).is_some(), "an implementer is over the hard line");
    assert!(signals::burn_hard_for_tests(&e, &reviewer, n).is_none(), "a reviewer gets the read-only relief");
    let f = Flag { since: n, evidence: hi + 1, ..Flag::default() };
    let (code, read) = (signals::text_for_tests(&implementer, "burn_hard", &f, n), signals::text_for_tests(&reviewer, "burn_hard", &f, n));
    assert!(code.contains("commit what works"), "{code}");
    assert!(read.contains("report findings") && !read.contains("commit"), "{read}");
}

// ---- GH #1323: nudges of ghost and compiling agents can be cleared -------------------------------------------------------------

/// `other` with a stated reason through the CLI verb path: the row the verb appends.
fn answer_other_reason(e: &Env, reason: &str) {
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "other", "text": reason, "min": 0})).unwrap();
}

/// #1323 (a): a snooze or `other` hold with a stated reason is accepted with no outcome and no commit since the nudge, and holds for its
/// TTL; the same snooze with no reason stays refused.
#[test]
fn n1323_a_snooze_or_other_with_a_reason_is_accepted_without_progress() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1323-reason");
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    answer_snooze_reason(&e, 30, "");
    rt_tick(&h, &child, &mut st, n + 48 * MIN, 4);
    assert_eq!(st.nudges.get("abc").expect("open").snoozes, 0, "control: no reason and no progress is refused");
    let e = rt_tick(&h, &child, &mut st, n + 49 * MIN, 5);
    answer_other_reason(&e, "cargo test is running in a scratch clone");
    rt_tick(&h, &child, &mut st, n + 50 * MIN, 6);
    let nd = st.nudges.get("abc").expect("open");
    assert_eq!(nd.snoozes, 1, "other with a reason stands");
    assert!(nd.snooze_until > n + 50 * MIN, "and holds for its TTL");
    let e = rt_tick(&h, &child, &mut st, n + 51 * MIN, 7);
    answer_snooze_reason(&e, 30, "waiting on the integrator");
    rt_tick(&h, &child, &mut st, n + 52 * MIN, 8);
    assert_eq!(st.nudges.get("abc").expect("open").snoozes, 2, "a snooze with a reason stands too");
}

/// A tick at `t` where the child writes nothing (a ghost: the host no longer runs it).
fn quiet_tick(h: &Path, st: &mut State, t: u64) -> Env {
    let e = nudge_env(h, t, &[("ANTIHALL_AGENT_NUDGE_RUNTIME", "true")]);
    arm_wake(&e, "parent");
    tick(&e, st);
    e
}

fn ghost_num(k: &str) -> u64 {
    defaults::raw("agent_nudge.ghost").get(k).and_then(V::as_integer).unwrap() as u64
}

/// #1323 (b)+(c): a ghost child (running in the tracker, no live transcript writer) that was answered `stop` is retired once its
/// transcript stayed silent past `ghost.stop_silent_ms`: its nudge closes and no further reminder is sent.
#[test]
fn n1323_a_stopped_ghost_is_retired_and_its_reminders_end() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1323-ghost");
    let _ = child;
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    let sent_at = st.nudges.get("abc").expect("open").sent_at;
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "stop", "text": "", "min": 0, "session": "parent", "nudge_at": sent_at})).unwrap();
    quiet_tick(&h, &mut st, n + 48 * MIN);
    assert!(st.nudges.contains_key("abc"), "the stop is recorded and the agent is still read as running");
    let t = n + 46 * MIN + ghost_num("stop_silent_ms") + MIN; // the last output was at n + 46 min
    quiet_tick(&h, &mut st, t);
    quiet_tick(&h, &mut st, t + MIN);
    assert!(!st.nudges.contains_key("abc"), "the ghost's nudge is closed");
    let a = st.agents.get("abc").expect("tracked");
    assert!(a.finished && a.stopped_at > 0, "retired through the tracker's kept stop");
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_ghost_retired", &[("how", "stopped")]), 1);
    let sig = defaults::raw("agent_nudge.words").str_field("signal");
    let nudges = |h: &Path| queue(h, "parent").into_iter().chain(wake_rows(h, "parent")).filter(|r| r["signal"] == sig).count();
    let before = nudges(&h);
    quiet_tick(&h, &mut st, t + 120 * MIN);
    let after: Vec<usize> = (nudges(&h) > before).then_some(nudges(&h)).into_iter().collect();
    assert!(after.is_empty(), "no reminder after retirement: {after:?}");
}

/// #1323 (c): a child silent past `ghost.silent_ms` is retired without any stop; one with a build in flight is not.
#[test]
fn n1323_a_silent_child_is_retired_but_a_building_one_is_not() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1323-silent");
    let silent = ghost_num("silent_ms");
    let max = defaults::raw("burn.doubt").get("max_ms").and_then(V::as_integer).unwrap() as u64;
    append(&child, &[tool(n + 48 * MIN, "bk", 10, "gb", "Bash", json!({"command": "cargo build --release"}))]);
    quiet_tick(&h, &mut st, n + 49 * MIN);
    quiet_tick(&h, &mut st, n + 48 * MIN + silent.min(max) / 2);
    assert!(!st.agents.get("abc").expect("tracked").finished, "a build in flight is work, not silence");
    quiet_tick(&h, &mut st, n + 48 * MIN + silent.max(max) + 5 * MIN);
    assert!(st.agents.get("abc").expect("tracked").finished, "silent past the TTL with no build in flight: retired");
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_ghost_retired", &[("how", "silent")]), 1);
}

/// #1323 (P2): a stopped subagent whose host no longer runs it is retired only when it is truly silent. A long tool call that is not a
/// build (a `sleep`, a watch) writes nothing while it runs: it is an open call, not a ghost's silence.
#[test]
fn n1323_a_stopped_child_silently_running_a_non_build_call_is_not_retired() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1323-opencall");
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    let sent_at = st.nudges.get("abc").expect("open").sent_at;
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "stop", "text": "", "min": 0, "session": "parent", "nudge_at": sent_at})).unwrap();
    append(&child, &[tool(n + 46 * MIN + 10_000, "sl", 10, "gsl", "Bash", json!({"command": "sleep 3000"}))]); // no result: still open
    quiet_tick(&h, &mut st, n + 48 * MIN);
    let t = n + 46 * MIN + ghost_num("stop_silent_ms") + MIN;
    quiet_tick(&h, &mut st, t);
    quiet_tick(&h, &mut st, t + MIN);
    let a = st.agents.get("abc").expect("tracked");
    assert!(!a.pending.is_empty(), "control: the call is open");
    assert!(!a.finished && a.stopped_at == 0, "silent past stop_silent_ms but inside an open call: not a ghost");
    assert_eq!(crate::metrics::bumped_on_this_thread("agent_ghost_retired", &[("how", "stopped")]), 0);
}

fn ghost_agent(id: &str, kind: &str, first_seen: u64) -> Agent {
    Agent { id: id.into(), kind: kind_name(kind).into(), running: true, first_seen, ..Default::default() }
}

/// #1323 (P2): only a subagent is retired; a teammate revives on inbound mail alone, so its silence is no proof the host dropped it.
#[test]
fn n1323_a_silent_teammate_is_never_retired_a_silent_subagent_is() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("n1323-teammate");
    let n = now0();
    let e = nudge_env(&h, n, &[]);
    let old = n - ghost_num("silent_ms") - MIN;
    let mut st = State::default();
    for (id, kind) in [("tm", "teammate"), ("sa", "subagent")] {
        let mut a = ghost_agent(id, kind, old);
        a.last_output_ms = old;
        st.agents.insert(id.into(), a);
    }
    nudge::retire_ghosts(&e, &mut st);
    assert!(!st.agents["tm"].finished && st.agents["tm"].stopped_at == 0, "the teammate stays");
    assert!(st.agents["sa"].finished && st.agents["sa"].stopped_at > 0, "the subagent is retired");
}

/// #1323 (P3): a subagent that never wrote a line is aged from its start time, and an open call still spares it.
#[test]
fn n1323_a_child_with_no_output_is_retired_from_its_start_time_unless_a_call_is_open() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let h = home("n1323-nooutput");
    let n = now0();
    let e = nudge_env(&h, n, &[]);
    let old = n - ghost_num("silent_ms") - MIN;
    let mut st = State::default();
    st.agents.insert("young".into(), ghost_agent("young", "subagent", n - MIN));
    st.agents.insert("old".into(), ghost_agent("old", "subagent", old));
    let mut busy = ghost_agent("busy", "subagent", old);
    busy.pending.insert("c1".into(), Pending { name: "Bash".into(), ts: n - MIN, label: "sleep 3000".into(), ..Default::default() });
    st.agents.insert("busy".into(), busy);
    nudge::retire_ghosts(&e, &mut st);
    assert!(!st.agents["young"].finished, "started a minute ago");
    assert!(st.agents["old"].finished, "no output past silent_ms since its start");
    assert!(!st.agents["busy"].finished, "an open call is not silence");
}

/// #1323 (P2): a retired subagent revives on later output written past `limits.stop_resume_ms` after the retirement.
#[test]
fn n1323_a_retired_subagent_revives_on_later_output() {
    let _g = NUDGE_COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (h, n, child, mut st) = rt_open_nudge("n1323-revive");
    let e = rt_tick(&h, &child, &mut st, n + 47 * MIN, 3);
    let path = e.dir().join(defaults::raw("agent_nudge.paths").str_field("answers"));
    let sent_at = st.nudges.get("abc").expect("open").sent_at;
    sinks::append(&path, &json!({"ts": e.now_ms, "child": "abc", "answer": "stop", "text": "", "min": 0, "session": "parent", "nudge_at": sent_at})).unwrap();
    quiet_tick(&h, &mut st, n + 48 * MIN);
    let t = n + 46 * MIN + ghost_num("stop_silent_ms") + MIN;
    quiet_tick(&h, &mut st, t);
    quiet_tick(&h, &mut st, t + MIN);
    assert!(st.agents["abc"].stopped_at > 0, "control: retired");
    let resume = defaults::raw("agent_tracker.limits").get("stop_resume_ms").and_then(V::as_integer).unwrap() as u64;
    let at = t + MIN + resume + 2 * MIN;
    append(&child, &[asst(at, "rv1", 100, 10, json!([{"type": "text", "text": "back at it"}]), None)]);
    quiet_tick(&h, &mut st, at + MIN);
    let a = st.agents.get("abc").expect("tracked");
    assert!(a.stopped_at == 0 && !a.finished, "output past stop_resume_ms revives it");
}

/// #1323 (P2): `primary` is a lead name in `agent_tracker.report_to.names`: a report to it is an outcome, like one to `main`.
#[test]
fn n1323_a_report_to_the_primary_is_an_outcome() {
    let n = now0();
    let h = home("n1323-primary");
    let report = "Findings, round 3: P1 the hold clock restarts on a same-text save; P2 the owner notice shows 0s; P2 drift quotes old text.";
    sub_with_calls(&h, n, &[("SendMessage", json!({"to": "Primary", "message": report}))]);
    let mut st = State::default();
    ticks(&h, &mut st, &[n]);
    let a = agent(&st, "w1");
    assert_eq!((a.reports, a.progress), (1, weight("report")), "a report to the primary counts (case-insensitive)");
}

fn warm_worker(tag: &str) -> (Env, State, PathBuf) {
    let h = home(tag);
    let e = env(&h, now0());
    let path = sess(&h, "w");
    write(&path, &[prompt(e.now_ms, "")]);
    let mut st = State::default();
    st.agents.insert(
        "w".into(),
        Agent { id: "w".into(), parent: "s".into(), kind: kind_name("subagent").into(), path: path.to_string_lossy().into_owned(), ..Default::default() },
    );
    save_state(&e, &st);
    (e, st, path)
}

#[test]
fn guard_projection_hits_across_unrelated_registry_changes_and_reuses_only_matching_seeds_on_save() {
    let (e, mut st, _) = warm_worker("guard-hit");
    register(&e.home, std::process::id(), "other", "busy", e.now_ms);
    let read = || guard_rows(&e, "s", "", "");
    let expected = read();
    let first = guard_probe::snapshot(&e, "s", "", "").unwrap();
    assert_eq!(first.tails(), 1);
    register(&e.home, std::process::id(), "other", "idle", e.now_ms);
    assert_eq!(read(), expected);
    assert!(first.same_projection(&guard_probe::snapshot(&e, "s", "", "").unwrap()));
    st.agents.get_mut("w").unwrap().seen = e.now_ms + MIN;
    save_state(&e, &st);
    assert_eq!(read(), expected);
    let next = guard_probe::snapshot(&e, "s", "", "").unwrap();
    assert!(!first.same_projection(&next));
    assert!(first.same_tail(&next, "w"));
    st.agents.get_mut("w").unwrap().finished = true;
    save_state(&e, &st);
    assert_eq!(read()[0]["state"], state_name("done"));
    assert!(!next.same_tail(&guard_probe::snapshot(&e, "s", "", "").unwrap(), "w"));
}

#[test]
fn guard_projection_joins_current_registry_status_without_reparsing_the_tracker() {
    let (e, mut st, _) = warm_worker("guard-live");
    st.agents.get_mut("w").unwrap().kind = kind_name("main").into();
    save_state(&e, &st);
    let read = || guard_rows(&e, "w", "", "");
    register(&e.home, std::process::id(), "w", "busy", e.now_ms);
    assert_eq!(read()[0]["state"], state_name("running"));
    let first = guard_probe::snapshot(&e, "w", "", "").unwrap();
    register(&e.home, std::process::id(), "w", "idle", e.now_ms);
    assert_eq!(read()[0]["state"], state_name("waiting"));
    let next = guard_probe::snapshot(&e, "w", "", "").unwrap();
    assert!(first.same_seeds(&next));
    assert!(!first.same_tail(&next, "w"));
}

#[test]
fn guard_projection_sees_a_session_end_while_the_registry_stays_live() {
    let (e, mut st, _) = warm_worker("guard-ended");
    st.agents.get_mut("w").unwrap().kind = kind_name("main").into();
    save_state(&e, &st);
    let pid = std::process::id();
    register(&e.home, pid, "w", "busy", e.now_ms);
    assert_eq!(guard_rows(&e, "w", "", "")[0]["state"], state_name("running"));
    let live = guard_probe::snapshot(&e, "w", "", "").unwrap();
    assert_eq!(live.agent("w").unwrap().pid, pid);

    // The process now belongs to a different session. The transcript is unchanged.
    register(&e.home, pid, "other", "busy", e.now_ms);
    assert_eq!(guard_rows(&e, "w", "", "")[0]["state"], state_name("done"));
    let ended = guard_probe::snapshot(&e, "w", "", "").unwrap();
    assert!(live.same_seeds(&ended));
    assert!(!live.same_tail(&ended, "w"));
    let row = ended.agent("w").unwrap();
    assert!(row.gone);
    assert_eq!(row.pid, 0);
}

#[test]
fn guard_projection_rejoins_a_session_registered_in_a_different_directory() {
    let (e, mut st, _) = warm_worker("guard-reregistered");
    st.agents.get_mut("w").unwrap().kind = kind_name("main").into();
    save_state(&e, &st);
    let pid = std::process::id();
    let read = || guard_rows(&e, "w", "", "");
    register(&e.home, pid, "w", "busy", e.now_ms);
    let expected = read();
    let first = guard_probe::snapshot(&e, "w", "", "").unwrap();
    assert_eq!(first.agent("w").unwrap().cwd, "/w");

    // Only the registered directory changes, even the host status is identical.
    let cwd = e.home.to_string_lossy();
    register_in(&e.home, pid, "w", "busy", e.now_ms, &cwd);
    assert_eq!(read(), expected);
    let next = guard_probe::snapshot(&e, "w", "", "").unwrap();
    assert!(first.same_seeds(&next));
    assert!(!first.same_tail(&next, "w"));
    assert_eq!(next.agent("w").unwrap().cwd, cwd.as_ref());
}

#[test]
fn guard_projection_is_shared_by_warm_threads() {
    let (e, _, _) = warm_worker("guard-share");
    let expected = guard_rows(&e, "s", "", "");
    let first = guard_probe::snapshot(&e, "s", "", "").unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let read = || {
            barrier.wait();
            assert_eq!(guard_rows(&e, "s", "", ""), expected);
            assert!(first.same_projection(&guard_probe::snapshot(&e, "s", "", "").unwrap()));
        };
        let other = scope.spawn(read);
        read();
        other.join().unwrap();
    });
}

#[test]
fn guard_projection_generation_change_discards_seeds_and_tails() {
    let (e, _, _) = warm_worker("guard-generation");
    let expected = guard_rows(&e, "s", "", "");
    let first = guard_probe::snapshot(&e, "s", "", "").unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    defaults::with_root(&root, None, || {
        assert_eq!(guard_rows(&e, "s", "", ""), expected);
        let next = guard_probe::snapshot(&e, "s", "", "").unwrap();
        assert!(!first.same_seeds(&next));
        assert!(!first.same_tail(&next, "w"));
    })
    .unwrap();
}

#[test]
fn guard_projection_over_the_entry_cap_still_gives_the_whole_answer() {
    let (e, mut st, path) = warm_worker("guard-cap");
    let cap = defaults::num("agent_tracker.guard_cache_entry_bytes") as usize;
    st.agents.get_mut("w").unwrap().work.push("w".repeat(cap));
    save_state(&e, &st);
    assert_eq!(guard_rows(&e, "s", "", "")[0]["state"], state_name("running"));
    assert!(guard_probe::snapshot(&e, "s", "", "").is_none());
    append(&path, &[asst(e.now_ms + 1, "last", 0, 0, json!([]), Some("end_turn"))]);
    assert_eq!(guard_rows(&e, "s", "", "")[0]["state"], state_name("done"));
    assert!(guard_probe::snapshot(&e, "s", "", "").is_none());
}

#[test]
fn guard_projection_incremental_tail_matches_a_full_replay() {
    let (e, _, path) = warm_worker("guard-replay");
    append(&path, &[tool(e.now_ms, "a", 10, "t", "Read", json!({"file_path":"foo"}))]);
    let read = || guard_rows(&e, "s", "", "");
    assert_eq!(read()[0]["state"], state_name("running"));
    let pos = std::fs::metadata(&path).unwrap().len();
    append(&path, &[result(e.now_ms + 1, "t", "ok", false), asst(e.now_ms + 2, "b", 10, 2, json!([]), Some("end_turn"))]);
    let advanced = read();
    let hit = guard_probe::snapshot(&e, "s", "", "").unwrap();
    assert_eq!(hit.read_from("w"), Some(pos));
    guard_probe::evict(&e, "s", "", "");
    assert_eq!(read(), advanced);
    let cold = guard_probe::snapshot(&e, "s", "", "").unwrap();
    assert_eq!(cold.read_from("w"), Some(0));
    assert_eq!(hit.agent("w"), cold.agent("w"));
}

#[test]
fn guard_projection_tracks_appends_rotations_truncations_and_registry_changes() {
    let h = home("guard-projection");
    let mut e = env(&h, now0());
    let p = sess(&h, "worker");
    let read = |e: &Env| guard_rows(e, "s", "parent.jsonl", "");
    let mut st = State::default();
    save_state(&e, &st);
    assert!(read(&e).is_empty());
    let worker =
        Agent { id: "worker".into(), parent: "s".into(), kind: kind_name("subagent").into(), path: p.to_string_lossy().into_owned(), ..Default::default() };
    st.agents.insert(worker.id.clone(), worker);
    let running = prompt(e.now_ms, "");
    let done = asst(e.now_ms, "a", 0, 0, json!([]), Some("end_turn"));
    write(&p, std::slice::from_ref(&running));
    save_state(&e, &st);
    assert_eq!(read(&e)[0]["state"], state_name("running"));
    append(&p, std::slice::from_ref(&done));
    assert_eq!(read(&e)[0]["state"], state_name("done"));
    write(&p, std::slice::from_ref(&running));
    assert_eq!(read(&e)[0]["state"], state_name("running"));
    let next = sess(&h, "next");
    write(&next, &[done]);
    std::fs::rename(next, &p).unwrap();
    assert_eq!(read(&e)[0]["state"], state_name("done"));
    assert_eq!(read(&e)[0]["known"], true);
    e.now_ms += lim("active_window_ms") + 1;
    assert_eq!(read(&e)[0]["known"], false);
    st.agents.clear();
    st.agents.insert("s".into(), Agent { id: "s".into(), kind: kind_name("main").into(), path: p.to_string_lossy().into_owned(), ..Default::default() });
    save_state(&e, &st);
    assert_eq!(read(&e)[0]["state"], state_name("waiting"));
    std::fs::create_dir_all(h.join(pth("sessions"))).unwrap();
    assert_eq!(read(&e)[0]["state"], state_name("dead"));
}

#[test]
fn guard_projection_keeps_partial_lines_pending_and_recomputes_undated_activity() {
    let h = home("guard-partial");
    let mut e = env(&h, now0());
    let p = sess(&h, "s");
    let mut st = State::default();
    st.agents.insert("s".into(), Agent { id: "s".into(), kind: kind_name("main").into(), path: p.to_string_lossy().into_owned(), ..Default::default() });
    save_state(&e, &st);
    let read = |e: &Env| guard_rows(e, "s", "", "");
    std::fs::write(&p, format!("{}\n{{\"type\":", prompt(e.now_ms, ""))).unwrap();
    assert_eq!(read(&e)[0]["known"], false);
    append(&p, &["\"assistant\"}".into()]);
    assert_eq!(read(&e)[0]["known"], true);
    e.now_ms += lim("active_window_ms") + 1;
    assert_eq!(read(&e)[0]["lastSeenMs"], e.now_ms);
}

#[test]
#[ignore = "matched cold, warm, registry change, tracker save and two-folder CPU measurement"]
fn guard_projection_live_size_cpu() {
    // Synthetic fixture only. Match the observed serialized sizes while keeping
    // the cost of the nested strings and their Vec storage in both copies.
    const ROWS: usize = 1098;
    const SELECTED: usize = 65;
    const ROUNDS: u64 = 10;
    let h = home("guard-cpu");
    let e = env(&h, now0());
    let folders = [h.join("a"), h.join("b")].map(|path| {
        std::fs::create_dir_all(&path).unwrap();
        path.to_string_lossy().into_owned()
    });
    let [folder, peer] = &folders;
    let scoped = folders.len() * SELECTED;
    let mut st = State::default();
    for i in 0..ROWS {
        let id = format!("agent-{i}");
        let path = sess(&h, &id);
        if i < scoped {
            // Keep tail sizes independent of the scratch directory name.
            write(&path, &vec![prompt(e.now_ms, ""); if i % SELECTED < 3 { 8000 } else { 25 }]);
        }
        let mut a = Agent {
            id: id.clone(),
            parent: "other".into(),
            cwd: folders.get(i / SELECTED).cloned().unwrap_or_default(),
            kind: kind_name("subagent").into(),
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        a.recent = (0..30).map(|j| (format!("Read:{j:016x}"), String::new(), false, e.now_ms)).collect();
        let labels = 3_600_000 / ROWS - serde_json::to_vec(&a.recent).unwrap().len();
        let n = a.recent.len();
        for (j, (_, label, _, _)) in a.recent.iter_mut().enumerate() {
            *label = "r".repeat(labels / n + usize::from(j < labels % n));
        }
        a.work = vec![String::new(); 256];
        let words = 3_100_000 / ROWS - serde_json::to_vec(&a.work).unwrap().len();
        let n = a.work.len();
        for (j, word) in a.work.iter_mut().enumerate() {
            *word = "w".repeat(words / n + usize::from(j < words % n));
        }
        st.agents.insert(id, a);
    }
    let selected_bytes = |st: &State, folder: &str| {
        let rows: BTreeMap<_, _> = st.agents.iter().filter(|(_, a)| a.cwd == folder).collect();
        serde_json::to_vec(&rows).unwrap().len()
    };
    // Fill the remaining volume with retained file paths. Neither set of
    // rows relies on last_reply, which the guard projection discards.
    let pad = |a: &mut Agent, extra: usize| {
        a.files = vec!["f".repeat((extra + 1) / 32 - 3); 32];
    };
    for scope in &folders {
        let extra = (1_150_000 - selected_bytes(&st, scope)) / SELECTED;
        for a in st.agents.values_mut().filter(|a| a.cwd == *scope) {
            pad(a, extra);
        }
        assert!(selected_bytes(&st, scope).abs_diff(1_150_000) < SELECTED * 32);
    }
    let extra = (17_100_000 - serde_json::to_vec(&st).unwrap().len()) / (ROWS - scoped);
    for a in st.agents.values_mut().filter(|a| a.cwd.is_empty()) {
        pad(a, extra);
    }
    let bytes = serde_json::to_vec(&st).unwrap().len();
    let selected = selected_bytes(&st, folder);
    assert!(bytes.abs_diff(17_100_000) < ROWS * 32);
    let cap = defaults::num("agent_tracker.guard_cache_entry_bytes") as usize;
    let read = |folder: &str| {
        let start = crate::limits::thread_cpu_us();
        let rows = guard_rows(&e, "s", "", folder);
        (crate::limits::thread_cpu_us() - start, rows)
    };
    let snapshot = |folder: &str| guard_probe::snapshot(&e, "s", "", folder).expect("the selected rows must fit");
    let (mut cold, mut warm, mut registry, mut save, mut advanced) = (0, 0, 0, 0, 0);
    let mut peak = 0;
    for _ in 0..ROUNDS {
        register(&h, std::process::id(), "other-session", "busy", e.now_ms);
        save_state(&e, &st);
        guard_probe::evict(&e, "s", "", folder);
        let (us, expected) = read(folder);
        cold += us;
        assert_eq!(expected.len(), SELECTED);
        let first = snapshot(folder);
        peak = peak.max(first.bytes());
        assert_eq!(first.tails(), SELECTED, "entry {} of {cap} bytes", first.bytes());
        let (us, rows) = read(folder);
        warm += us;
        assert_eq!(rows, expected);
        register(&h, std::process::id(), "other-session", "idle", e.now_ms);
        let (us, rows) = read(folder);
        registry += us;
        assert_eq!(rows, expected);
        assert!(first.same_projection(&snapshot(folder)));
        let a = st.agents.get_mut("agent-0").unwrap();
        a.seen += MIN;
        save_state(&e, &st);
        let (us, rows) = read(folder);
        save += us;
        assert_eq!(rows, expected);
        assert!(first.same_tail(&snapshot(folder), "agent-0"));
        // A tick that actually consumed one transcript changes its seed.
        // The other large tail must still survive this save.
        let mut tick = st.clone();
        facts::ingest(tick.agents.get_mut("agent-0").unwrap(), e.now_ms);
        save_state(&e, &tick);
        let (us, rows) = read(folder);
        advanced += us;
        assert_eq!(rows, expected);
        let next = snapshot(folder);
        peak = peak.max(next.bytes());
        assert_eq!(next.tails(), SELECTED);
        assert!(!first.same_tail(&next, "agent-0"));
        assert!(first.same_tail(&next, "agent-1"));
    }
    // Both scopes fit together. Counting the old and new A at once would
    // cross soft and evict B. Check identity as well as the returned rows.
    save_state(&e, &st);
    let (_, expected) = read(folder);
    let (_, expected_peer) = read(peer);
    assert_eq!(expected_peer.len(), SELECTED);
    let second = snapshot(peer);
    assert_eq!(second.tails(), SELECTED);
    let soft = defaults::num("mem.guard_rows_soft_bytes") as usize;
    let path = sess(&h, "agent-3");
    let (mut refresh, mut untouched) = (0, 0);
    for _ in 0..ROUNDS {
        let first = snapshot(folder);
        let pos = std::fs::metadata(&path).unwrap().len();
        append(&path, &[prompt(e.now_ms, "")]);
        let (us, rows) = read(folder);
        refresh += us;
        assert_eq!(rows, expected);
        let updated = snapshot(folder);
        let pair = updated.bytes() + second.bytes();
        assert!(pair < soft && pair + first.bytes() >= soft, "pair {pair}, replaced {}, soft {soft}", first.bytes());
        assert!(first.same_seeds(&updated));
        assert_eq!(updated.read_from("agent-3"), Some(pos));
        assert!(!first.same_tail(&updated, "agent-3"));
        let (us, rows) = read(peer);
        untouched += us;
        assert_eq!(rows, expected_peer);
        assert!(second.same_projection(&snapshot(peer)), "refreshing one folder evicted its peer");
        peak = peak.max(updated.bytes()).max(second.bytes());
    }
    assert!(peak <= cap);
    eprintln!("two-folder CPU us/call append={} unchanged={} peer_bytes={}", refresh / ROUNDS, untouched / ROUNDS, second.bytes());
    eprintln!("{bytes} bytes, {ROWS} agents, {selected} selected bytes, {SELECTED} transcripts, peak entry {peak}/{cap} bytes, {ROUNDS} rounds");
    eprintln!(
        "CPU us/call cold={} warm={} unrelated_registry={} tracker_save={} advanced_offset={}",
        cold / ROUNDS,
        warm / ROUNDS,
        registry / ROUNDS,
        save / ROUNDS,
        advanced / ROUNDS
    );
}

#[test]
fn guard_projection_codex_tail_and_quiet_time_follow_the_current_call() {
    let h = home("guard-codex");
    let mut e = env(&h, now0());
    let p = sess(&h, "cx");
    let mut st = State::default();
    st.agents.insert("cx".into(), Agent { id: "cx".into(), kind: kind_name("codex").into(), path: p.to_string_lossy().into_owned(), ..Default::default() });
    save_state(&e, &st);
    write(&p, &[r#"{"type":"session_meta","payload":{"originator":"codex_exec"}}"#.into(), r#"{"type":"task_started"}"#.into()]);
    let read = |e: &Env| guard_rows(e, "cx", "", "");
    let source_time = crate::checks::agent_scan::mtime_ms(&p).unwrap() as u64;
    e.now_ms = source_time;
    assert_eq!(read(&e)[0]["state"], state_name("running"));
    e.now_ms += lim("codex_done_after_ms") + 1;
    assert_eq!(read(&e)[0]["state"], state_name("done"));
    e.now_ms = source_time;
    assert_eq!(read(&e)[0]["state"], state_name("running"));
    append(&p, &[r#"{"type":"task_complete"}"#.into()]);
    assert_eq!(read(&e)[0]["state"], state_name("done"));
    append(&p, &[r#"{"type":"task_started"}"#.into()]);
    assert_eq!(read(&e)[0]["state"], state_name("running"));
}

#[test]
fn guard_projection_rejects_a_regrown_transcript_with_the_same_last_row() {
    let h = home("guard-regrow");
    let e = env(&h, now0());
    let p = sess(&h, "worker");
    let mut st = State::default();
    st.agents.insert(
        "w".into(),
        Agent { id: "w".into(), parent: "s".into(), kind: kind_name("subagent").into(), path: p.to_string_lossy().into_owned(), ..Default::default() },
    );
    save_state(&e, &st);
    let guard = || guard_rows(&e, "s", "", "");
    let filler = json!({"padding":"x".repeat(defaults::num("agent_scan.cache_fingerprint_bytes") as usize)}).to_string();
    let done = asst(e.now_ms, "a", 0, 0, json!([]), Some("end_turn"));
    let running = format!("{:width$}", prompt(e.now_ms, ""), width = done.len());
    assert_eq!(running.len(), done.len());
    write(&p, &[running, filler.clone()]);
    assert_eq!(guard()[0]["state"], state_name("running"));
    write(&p, &[done, filler, "{}".into()]);
    assert_eq!(guard()[0]["state"], state_name("done"));
}
