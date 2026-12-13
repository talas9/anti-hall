//! The weekly stop (owner 2026-12-13, "stop all work at 80%"): swarm-guard refuses new agents, Workflow runs and workspace creations at
//! or above `spawn_usage.weekly_stop_pct` of the WEEKLY usage, and the `orca-usage` job keeps the Orca snapshot it may read. Both run as the
//! real binary in a scratch HOME (a fake `orca` for the job); nothing here touches the real home or the running engine.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
const STATUSLINE: &str = ".anti-hall/usage-statusline.json";
const ORCA: &str = ".anti-hall/usage-orca.json";
const FAR: &str = "2099-01-02T00:00:00.000Z";

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn scratch(tag: &str) -> PathBuf {
    let d = crate::common::testtmp::path(format!("ah-weekly-{tag}-{}", std::process::id()));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&d)); // keep: an absent dir is the goal state
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    d
}

fn put(home: &Path, rel: &str, body: &str) {
    let p = home.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

/// A usage snapshot `age_ms` old (the statusline and Orca files share the shape).
fn snap(home: &Path, rel: &str, five: Option<f64>, weekly: f64, resets: &str, age_ms: u64) {
    let mut data = json!({"weeklyPercent": weekly, "weeklyResetsAt": resets});
    if let Some(f) = five {
        data["fiveHourPercent"] = json!(f);
        data["fiveHourResetsAt"] = json!("2099-01-01T05:00:00.000Z");
    }
    put(home, rel, &json!({"timestamp": now_ms() - age_ms, "data": data}).to_string());
}

/// One hook call of `check` with `payload` (event, session, scratch home and cwd filled in): (exit code, stdout).
fn run_check(home: &Path, check: &str, mut payload: Value) -> (i32, String) {
    payload["session_id"] = json!("s");
    payload["cwd"] = json!(home);
    payload["transcript_path"] = payload.get("transcript_path").cloned().unwrap_or_else(|| json!(home.join("t.jsonl")));
    let mut c = crate::common::engine_command(BIN);
    c.arg("check")
        .arg(check)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("ANTIHALL_TEST_ISOLATION", "1")
        .env("ANTIHALL_PAIR_RULE", "0")
        .current_dir(home)
        .env("AH_ENGINE_DIR", home.join("engine-state"))
        .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned())
}

fn guard(home: &Path, mut payload: Value) -> (i32, String) {
    payload["hook_event_name"] = json!("PreToolUse");
    run_check(home, "swarm-guard", payload)
}

fn agent() -> Value {
    json!({"tool_name": "Agent", "tool_input": {"subagent_type": "Explore", "prompt": "x"}})
}

fn bash(cmd: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": cmd}})
}

#[test]
fn seventy_nine_passes_and_eighty_refuses_with_the_figure_the_reset_and_what_to_do() {
    let h = scratch("edge");
    snap(&h, STATUSLINE, Some(10.0), 79.0, FAR, 1000);
    assert_eq!(guard(&h, agent()).0, 0, "79% passes");
    snap(&h, STATUSLINE, Some(10.0), 80.0, FAR, 1000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "{out}");
    for want in ["80%", "stop at 80%", "resets at 2099-01-02T00:00Z", "finish the step in hand", "write the handover", "stop"] {
        assert!(out.to_lowercase().contains(&want.to_lowercase()), "the refusal says `{want}`: {out}");
    }
}

#[test]
fn agent_task_workflow_and_workspace_creation_are_all_refused_at_the_stop() {
    let h = scratch("cover");
    snap(&h, STATUSLINE, Some(10.0), 85.0, FAR, 1000);
    let mut task = agent();
    task["tool_name"] = json!("Task");
    let wf = json!({"tool_name": "Workflow", "tool_input": {"script": "1"}});
    for (what, p) in [
        ("Agent", agent()),
        ("Task", task),
        ("Workflow", wf),
        ("orca worktree create", bash("orca worktree create --repo r --name feat-x")),
        ("engine devswarm spawn", bash("ah-engine devswarm spawn feat/x -p 'do it'")),
        ("hivecontrol workspace create", bash("cd /tmp && hivecontrol workspace create feat/x")),
        ("orchestration worker-start", bash("/Applications/Orca.app/Contents/Resources/bin/orca orchestration worker-start --x 1")),
    ] {
        let (code, out) = guard(&h, p);
        assert_eq!(code, 2, "{what} is refused at 85%: {out}");
        assert!(out.contains("85%"), "{what}: {out}");
    }
}

#[test]
fn work_in_hand_commits_handovers_and_messages_are_never_blocked() {
    let h = scratch("never");
    snap(&h, STATUSLINE, Some(95.0), 97.0, FAR, 1000);
    for cmd in [
        "git commit -m 'worktree create notes'",
        "git push origin feat/x",
        "ah-engine handovers index --registered",
        "ah-engine devswarm send --to ws-1 --message 'worktree create done'",
        "orca orchestration send --to w1 --message hi",
        "echo orca worktree create",
        "grep -rn 'workspace create' docs",
        "cargo test -j4",
        "orca worktree create --agent codex --name x",
        "orca worktree create -a codex --name x",
        "orca worktree create --agent=codex --name x",
    ] {
        let (code, out) = guard(&h, bash(cmd));
        assert_eq!(code, 0, "`{cmd}` is not judged: {out}");
    }
    let (code, out) = guard(&h, bash("orca worktree create --agent claude --name x"));
    assert_eq!(code, 2, "a creation for another agent is still refused: {out}");
}

#[test]
fn an_unknown_or_stale_figure_never_blocks() {
    let h = scratch("unknown");
    assert_eq!(guard(&h, agent()).0, 0, "no snapshot at all");
    snap(&h, STATUSLINE, Some(10.0), 95.0, FAR, 7 * 3_600_000);
    snap(&h, ORCA, None, 95.0, FAR, 7 * 3_600_000);
    assert_eq!(guard(&h, agent()).0, 0, "every source hours old");
    snap(&h, STATUSLINE, Some(10.0), 85.0, FAR, 3 * 3_600_000); // under block_pct, which still trusts a reading up to six hours old
    assert_eq!(guard(&h, agent()).0, 0, "three hours old is fresh for the other readers but too old for the weekly stop");
    put(&h, STATUSLINE, &json!({"timestamp": now_ms(), "data": {"fiveHourPercent": 10}}).to_string());
    assert_eq!(guard(&h, agent()).0, 0, "a snapshot with no weekly figure");
    put(&h, STATUSLINE, "not json");
    assert_eq!(guard(&h, bash("orca worktree create x")).0, 0, "an unreadable snapshot");
}

#[test]
fn the_unknown_figure_is_told_once_not_every_turn() {
    let h = scratch("told");
    snap(&h, STATUSLINE, Some(10.0), 85.0, FAR, 3 * 3_600_000); // fresh for other readers, too old for the weekly stop
    let turn = |sid: &str| {
        let p = json!({"hook_event_name": "UserPromptSubmit", "prompt": "go on", "session_id": sid});
        let mut p2 = p;
        p2["session_id"] = json!(sid);
        run_check(&h, "switch-notice", p2).1
    };
    let first = turn("told-1");
    assert!(first.contains("Usage is") && first.contains("spawn-usage"), "told the first time: {first}");
    assert!(!turn("told-1").contains("Usage is"), "not told again for the same state");
}

#[test]
fn a_codex_host_is_not_judged_by_claudes_figure() {
    let h = scratch("codex");
    snap(&h, STATUSLINE, Some(10.0), 97.0, FAR, 1000);
    let mut a = agent();
    a["turn_id"] = json!("t1");
    assert_eq!(guard(&h, a).0, 0, "a Codex agent spawn");
    let mut b = bash("orca worktree create x");
    b["turn_id"] = json!("t1");
    assert_eq!(guard(&h, b).0, 0, "a Codex workspace creation");
    let mut c = agent();
    c["transcript_path"] = json!(h.join(".codex/sessions/rollout-1.jsonl"));
    assert_eq!(guard(&h, c).0, 0, "a Codex rollout transcript");
}

#[test]
fn after_the_reset_time_an_old_snapshot_no_longer_blocks() {
    let h = scratch("reset");
    snap(&h, STATUSLINE, Some(10.0), 95.0, "2020-01-01T00:00:00.000Z", 1000);
    assert_eq!(guard(&h, agent()).0, 0, "the window it describes has reset");
    snap(&h, STATUSLINE, Some(10.0), 95.0, FAR, 1000);
    assert_eq!(guard(&h, agent()).0, 2, "the same figure with the reset ahead blocks");
}

#[test]
fn the_five_hour_figure_behaves_as_before() {
    let h = scratch("five");
    snap(&h, STATUSLINE, Some(85.0), 50.0, FAR, 1000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 0, "5-hour 85 with weekly 50 is only the soft advice: {out}");
    assert!(out.contains("85%") && out.contains("5-hour"), "{out}");
    snap(&h, STATUSLINE, Some(92.0), 50.0, FAR, 1000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "5-hour 92 is the existing hard block: {out}");
    assert!(out.contains("5-hour") && out.contains("stop at 90%"), "{out}");
}

#[test]
fn orca_is_the_fallback_and_the_freshest_weekly_figure_wins() {
    let h = scratch("orca");
    // the statusline snapshot is hours old, Orca's is current: the old figure must not hide the real one
    snap(&h, STATUSLINE, Some(10.0), 30.0, FAR, 5 * 3_600_000);
    snap(&h, ORCA, None, 85.0, FAR, 60_000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "Orca says 85%: {out}");
    // a fresher statusline figure beats an older Orca one for the weekly figure
    snap(&h, STATUSLINE, Some(10.0), 30.0, FAR, 1000);
    snap(&h, ORCA, None, 85.0, FAR, 600_000);
    assert_eq!(guard(&h, agent()).0, 0, "the newest reading is 30%");
    // a fresh statusline file keeps the 5-hour judgement even beside a fresher Orca file that has no 5-hour figure
    snap(&h, STATUSLINE, Some(92.0), 30.0, FAR, 120_000);
    snap(&h, ORCA, None, 31.0, FAR, 1000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "the 5-hour figure of the fresh statusline file still blocks: {out}");
    assert!(out.contains("5-hour"), "{out}");
}

// ---- the orca-usage job -----------------------------------------------------------------------------------------------------

fn orca_answer(pct: &str, resets: &str, status: &str, error: &str, updated: u64) -> String {
    format!(r#"{{"ok":true,"result":{{"rateLimits":{{"claude":{{"status":{status},"error":{error},"updatedAt":{updated},"weekly":{{"usedPercent":{pct},"resetsAt":{resets}}}}}}}}}}}"#)
}

fn fake_orca(home: &Path, name: &str, script_body: &str) -> PathBuf {
    let p = home.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{script_body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn printing(home: &Path, name: &str, json_text: &str) -> PathBuf {
    let ans = home.join(format!("{name}.json"));
    std::fs::write(&ans, json_text).unwrap();
    fake_orca(home, name, &format!("cat '{}'", ans.display()))
}

fn job(home: &Path, orca: &Path, timeout_ms: &str) -> (i32, Value, std::time::Duration) {
    let t = std::time::Instant::now();
    let o = crate::common::engine_command(BIN)
        .arg("orca-usage")
        .arg("run")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("AH_ENGINE_DIR", home.join("eng"))
        .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_ENGINE_ORCA_USAGE_BIN", orca)
        .env("AH_ENGINE_ORCA_USAGE_TIMEOUT_MS", timeout_ms)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    let v = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("no JSON ({e}): {out:?} / {:?}", String::from_utf8_lossy(&o.stderr)));
    (o.status.code().unwrap_or(-1), v, t.elapsed())
}

#[test]
fn the_job_writes_the_whole_ok_reading_stamped_with_orcas_own_update_time() {
    let h = scratch("job-ok");
    let orca = printing(&h, "orca-ok", &orca_answer("57", "1797404400351", r#""ok""#, "null", 1_797_150_455_507));
    let (code, v, _) = job(&h, &orca, "15000");
    assert_eq!((code, v["written"].clone()), (0, json!(true)), "{v}");
    let f: Value = serde_json::from_str(&std::fs::read_to_string(h.join(ORCA)).unwrap()).unwrap();
    assert_eq!(f["timestamp"], json!(1_797_150_455_507_u64), "stamped with Orca's updatedAt, not the time of the run");
    assert_eq!(f["data"]["weeklyPercent"], json!(57.0));
    assert!(f["data"]["weeklyResetsAt"].as_str().unwrap().starts_with("2026-12-"), "{f}");
    assert!(f["data"].get("fiveHourPercent").is_none(), "no 5-hour figure is invented");
    let (_, again, _) = job(&h, &orca, "15000");
    assert_eq!(again["written"], json!(false), "the same reading is not rewritten: {again}");
}

#[test]
fn a_failing_hanging_or_odd_orca_writes_nothing_and_leaves_an_old_file_alone() {
    let h = scratch("job-bad");
    let old = r#"{"timestamp":1,"data":{"weeklyPercent":1}}"#;
    put(&h, ORCA, old);
    let cases: Vec<(&str, PathBuf)> = vec![
        ("exit 1", fake_orca(&h, "orca-fail", "echo boom >&2; exit 1")),
        ("not json", printing(&h, "orca-text", "hello")),
        ("status not ok", printing(&h, "orca-status", &orca_answer("57", "1797404400351", r#""error""#, "null", 1))),
        ("error set", printing(&h, "orca-err", &orca_answer("57", "1797404400351", r#""ok""#, r#""x""#, 1))),
        ("non numeric", printing(&h, "orca-num", &orca_answer(r#""57""#, "1797404400351", r#""ok""#, "null", 1))),
        ("over 100", printing(&h, "orca-over", &orca_answer("140", "1797404400351", r#""ok""#, "null", 1))),
        ("missing program", h.join("no-such-orca")),
    ];
    for (what, orca) in &cases {
        let (code, v, _) = job(&h, orca, "15000");
        assert_eq!((code, v["written"].clone()), (0, json!(false)), "{what}: {v}");
        assert_eq!(std::fs::read_to_string(h.join(ORCA)).unwrap(), old, "{what}: the old file is untouched");
    }
    let hang = fake_orca(&h, "orca-hang", "sleep 60");
    let (code, v, took) = job(&h, &hang, "400");
    assert_eq!((code, v["written"].clone()), (0, json!(false)), "{v}");
    assert!(took < std::time::Duration::from_secs(10), "a hanging orca is cut at the timeout: {took:?}");
    assert_eq!(std::fs::read_to_string(h.join(ORCA)).unwrap(), old);
    let fresh = scratch("job-bad-none");
    let failing = fake_orca(&fresh, "orca-fail", "exit 3");
    let _ = job(&fresh, &failing, "15000");
    assert!(!fresh.join(ORCA).exists(), "no file is created by a failed run");
}

#[test]
fn the_job_is_scheduled_as_its_own_subprocess_bounded_below_its_own_timeout() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    assert!(ah_engine::defaults::list("schedule.subprocess_actions").contains(&"orca_usage"), "a subprocess job: a hang is killed with its group");
    assert!(ah_engine::defaults::list("schedule.actions").contains(&"orca_usage"));
    assert!(ah_engine::defaults::has("job.orca_usage"));
    let job_timeout = ah_engine::defaults::raw("job.orca_usage").get("timeout_ms").and_then(|v| v.as_integer()).unwrap();
    assert!((ah_engine::defaults::num("orca_usage.timeout_ms") as i64) < job_timeout, "the Orca call ends before the scheduler gives up on the job");
}
