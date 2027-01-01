//! The weekly stop (owner 2026-12-13, "stop all work at 80%", raised to 90% on 2026-12-16): swarm-guard refuses new agents, Workflow runs and workspace creations at
//! or above `spawn_usage.weekly_stop_pct` of the WEEKLY usage, and the `account-usage` job keeps the Orca snapshot it may read. Both run as the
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
fn run_check(home: &Path, check: &str, payload: Value) -> (i32, String) {
    check_env(home, check, payload, &[])
}

fn check_env(home: &Path, check: &str, mut payload: Value, env: &[(&str, &str)]) -> (i32, String) {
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
        .envs(env.iter().copied())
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

const CODEX_START: &str = r#"orca orchestration worker-start --agent codex --model gpt-6-luna --effort low --spec "Read README""#;
const CODEX_UNAVAILABLE: &str = "Active Codex account weekly usage is unavailable";

fn codex_rollout(home: &Path, weekly: Option<u32>) {
    put(home, ".codex/auth.json", r#"{"tokens":{"account_id":"fixture"}}"#);
    let now = now_ms();
    let header = json!({"type":"session_meta","payload":{"creator_account_id":"fixture"}});
    let row = weekly.map_or_else(
        || "{unreadable".to_owned(),
        |pct| {
            json!({
                "timestamp": ah_engine::checks::agent_scan::iso_utc((now - 1000) as f64),
                "type":"event_msg",
                "payload":{"type":"token_count","rate_limits":{"limit_id":"codex","secondary":{
                    "used_percent":pct,"window_minutes":10080,"resets_at":now / 1000 + 3600
                }}}
            })
            .to_string()
        },
    );
    put(home, ".codex/sessions/2027/01/02/rollout-fixture.jsonl", &format!("{header}\n{row}\n"));
}

#[test]
fn codex_rollout_weekly_stop_refuses_at_ninety() {
    let h = scratch("codex-at-stop");
    codex_rollout(&h, Some(90));
    for p in [bash(CODEX_START), json!({"tool_name":"spawn_agent","turn_id":"turn","tool_input":{}})] {
        let (code, out) = guard(&h, p);
        assert_eq!(code, 2, "{out}");
        assert!(out.contains("Codex weekly usage is at 90%"), "{out}");
    }
}

#[test]
fn codex_rollout_weekly_stop_allows_eighty_nine_without_warning() {
    let h = scratch("codex-under-stop");
    codex_rollout(&h, Some(89));
    let (code, out) = guard(&h, bash(CODEX_START));
    assert_eq!(code, 0, "{out}");
    assert!(out.is_empty(), "{out}");
}

#[test]
fn codex_rollout_weekly_stop_warns_and_preserves_model_refusal() {
    let h = scratch("codex-unreadable");
    codex_rollout(&h, None);
    let (code, out) = guard(&h, bash(CODEX_START));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(CODEX_UNAVAILABLE), "{out}");

    let agent = json!({"hook_event_name":"PreToolUse","parent_model":"sonnet","tool_name":"Agent","tool_input":{
        "subagent_type":"anti-hall:ah-worker","model":"opus","prompt":"Implement the fix"
    }});
    let (code, out) = run_check(&h, "model-routing", agent);
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("cannot start on opus"), "{out}");
}

#[test]
fn codex_rollout_weekly_stop_contains_a_reader_exception() {
    let h = scratch("codex-reader-throws");
    let rule = include_str!("../../../plugins/anti-hall/engine/logic/swarm-guard.js");
    put(&h, ".anti-hall/logic/swarm-guard.js", &format!("{rule}\nfunction csCodex() {{ throw new Error('fixture'); }}\n"));
    let (code, out) = guard(&h, bash(CODEX_START));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(CODEX_UNAVAILABLE), "{out}");

    snap(&h, STATUSLINE, Some(10.0), 90.0, FAR, 1000);
    let (code, out) = guard(&h, bash(&format!("{CODEX_START} && orca worktree create --repo r --name fixture")));
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("weekly usage is at 90%"), "{out}");
}

#[test]
fn eighty_nine_passes_and_ninety_refuses_with_the_figure_the_reset_and_what_to_do() {
    let h = scratch("edge");
    snap(&h, STATUSLINE, Some(10.0), 89.0, FAR, 1000);
    assert_eq!(guard(&h, agent()).0, 0, "89% passes");
    snap(&h, STATUSLINE, Some(10.0), 90.0, FAR, 1000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "{out}");
    for want in ["90%", "stop at 90%", "resets at 2099-01-02T00:00Z", "finish the step in hand", "write the handover", "stop"] {
        assert!(out.to_lowercase().contains(&want.to_lowercase()), "the refusal says `{want}`: {out}");
    }
}

#[test]
fn the_owner_changes_the_limit_in_the_home_settings_and_a_project_file_cannot() {
    let h = scratch("setting");
    snap(&h, STATUSLINE, Some(10.0), 87.0, FAR, 1000);
    assert_eq!(guard(&h, agent()).0, 0, "the default 90 lets 87% pass");
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"weeklyStopPct":85}}"#);
    assert_eq!(guard(&h, agent()).0, 2, "the owner's 85 refuses 87%");
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"weeklyStopPct":0}}"#);
    assert_eq!(guard(&h, agent()).0, 0, "0 turns the weekly stop off (87% is under spawn_usage.block_pct, 90, which stays as it was)");
    put(&h, ".anti-hall/settings.json", "{}");
    put(&h, ".claude/anti-hall.json", r#"{"guards":{"weeklyStopPct":50}}"#);
    assert_eq!(guard(&h, agent()).0, 0, "a project-level 50 is not read: the home setting only");
}

#[test]
fn agent_task_workflow_and_workspace_creation_are_all_refused_at_the_stop() {
    let h = scratch("cover");
    snap(&h, STATUSLINE, Some(10.0), 95.0, FAR, 1000);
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
        assert_eq!(code, 2, "{what} is refused at 95%: {out}");
        assert!(out.contains("95%"), "{what}: {out}");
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
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"weeklyStopPct":80}}"#); // 85% is over this stop but under block_pct, so only the age keeps it passing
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
fn orca_is_the_fallback_and_the_highest_figure_of_the_freshest_window_wins() {
    let h = scratch("orca");
    // the statusline snapshot is hours old, Orca's is current: the old figure must not hide the real one
    snap(&h, STATUSLINE, Some(10.0), 30.0, FAR, 5 * 3_600_000);
    snap(&h, ORCA, None, 95.0, FAR, 60_000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "Orca says 95%: {out}");
    // usage only rises inside a window: a lower figure of the same window, stamped later, is an idle session's old one (T-1194)
    snap(&h, STATUSLINE, Some(10.0), 30.0, FAR, 1000);
    snap(&h, ORCA, None, 95.0, FAR, 600_000);
    assert_eq!(guard(&h, agent()).0, 2, "95% in this window is still 95%");
    // of two windows the fresher figure wins
    snap(&h, ORCA, None, 95.0, "2099-06-01T00:00:00Z", 600_000);
    assert_eq!(guard(&h, agent()).0, 0, "the newest reading is 30%");
    // a fresh statusline file keeps the 5-hour judgement even beside a fresher Orca file that has no 5-hour figure
    snap(&h, STATUSLINE, Some(92.0), 30.0, FAR, 120_000);
    snap(&h, ORCA, None, 31.0, FAR, 1000);
    let (code, out) = guard(&h, agent());
    assert_eq!(code, 2, "the 5-hour figure of the fresh statusline file still blocks: {out}");
    assert!(out.contains("5-hour"), "{out}");
}

// ---- the account-usage job -----------------------------------------------------------------------------------------------------

fn orca_answer(pct: &str, resets: &str, status: &str, error: &str, updated: u64) -> String {
    format!(
        r#"{{"ok":true,"result":{{"rateLimits":{{"claude":{{"status":{status},"error":{error},"updatedAt":{updated},"weekly":{{"usedPercent":{pct},"resetsAt":{resets}}}}}}}}}}}"#
    )
}

/// A scratch plugin copy whose Orca harness file points at a fake CLI (as `harness trust` would record it) and runs the account op for at most
/// `timeout_ms`; the job runs against that copy in a scratch home. The fake prints `body`.
struct World {
    dir: PathBuf,
    root: PathBuf,
}

impl World {
    fn new(tag: &str, body: &str, timeout_ms: u64) -> World {
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let dir = scratch(tag);
        let root = dir.join("plugin");
        assert!(
            std::process::Command::new("cp")
                .arg("-R")
                .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        let w = World { dir, root };
        w.fake(body);
        let (edited, _) = ah_engine::harness::load::dirs(&w.root);
        let file = edited.join("orca.toml");
        let adapter = std::fs::read_to_string(&file).unwrap();
        let known = adapter.lines().find(|l| l.starts_with("known_locations =")).unwrap().to_string();
        let mut text = adapter.replace(&known, &format!("known_locations = [{}]", json!(w.dir.join("orca"))));
        let at = text.find("[ops.\"account.usage\"]").unwrap();
        let slot = text[at..].find("timeout_ms = 10000").unwrap() + at;
        text.replace_range(slot..slot + "timeout_ms = 10000".len(), &format!("timeout_ms = {timeout_ms}"));
        std::fs::write(&file, text).unwrap();
        let reg = ah_engine::harness::load::load_from(&w.root, None);
        let orca = reg.get("orca").unwrap();
        assert!(orca.rejected.is_none(), "{:?}", orca.rejected);
        let trust = w.dir.join("state").join(ah_engine::defaults::text("harness.trust_file"));
        std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
        std::fs::write(trust, json!({"orca": orca.sha256}).to_string()).unwrap();
        w
    }

    /// The fake CLI: `body` runs for `account list`, anything else exits 3.
    fn fake(&self, body: &str) {
        let bin = self.dir.join("orca");
        std::fs::write(&bin, format!("#!/bin/sh\ncase \"$1 $2\" in\n  'account list') {body};;\n  *) exit 3;;\nesac\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn prints(&self, json_text: &str) {
        let ans = self.dir.join("answer.json");
        std::fs::write(&ans, json_text).unwrap();
        self.fake(&format!("cat '{}'", ans.display()));
    }

    fn home(&self) -> PathBuf {
        self.dir.clone()
    }

    fn run(&self) -> (i32, Value, std::time::Duration) {
        let t = std::time::Instant::now();
        let o = crate::common::engine_command(BIN)
            .arg("account-usage")
            .arg("run")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.home())
            .env("TMPDIR", self.home())
            .current_dir(self.home())
            .env("AH_ENGINE_DIR", self.dir.join("state"))
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
            .env("AH_ENGINE_NOSPAWN", "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&o.stdout);
        let v = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("no JSON ({e}): {out:?} / {:?}", String::from_utf8_lossy(&o.stderr)));
        (o.status.code().unwrap_or(-1), v, t.elapsed())
    }
}

#[test]
fn the_job_writes_the_whole_ok_reading_stamped_with_orcas_own_update_time() {
    let w = World::new("job-ok", "exit 3", 10_000);
    w.prints(&orca_answer("57", "1797404400351", r#""ok""#, "null", 1_797_150_455_507));
    let (code, v, _) = w.run();
    assert_eq!((code, v["written"].clone()), (0, json!(true)), "{v}");
    let f: Value = serde_json::from_str(&std::fs::read_to_string(w.home().join(ORCA)).unwrap()).unwrap();
    assert_eq!(f["timestamp"], json!(1_797_150_455_507_u64), "stamped with Orca's updatedAt, not the time of the run");
    assert_eq!(f["data"]["weeklyPercent"], json!(57.0));
    assert!(f["data"]["weeklyResetsAt"].as_str().unwrap().starts_with("2026-12-"), "{f}");
    assert!(f["data"].get("fiveHourPercent").is_none(), "no 5-hour figure is invented");
    let (_, again, _) = w.run();
    assert_eq!(again["written"], json!(false), "the same reading is not rewritten: {again}");
}

#[test]
fn a_failing_or_odd_orca_writes_nothing_and_leaves_an_old_file_alone() {
    let w = World::new("job-bad", "exit 3", 10_000);
    let old = r#"{"timestamp":1,"data":{"weeklyPercent":1}}"#;
    put(&w.home(), ORCA, old);
    let cases = [
        ("exit 1", None),
        ("not json", Some("hello".to_string())),
        ("status not ok", Some(orca_answer("57", "1797404400351", r#""error""#, "null", 1))),
        ("error set", Some(orca_answer("57", "1797404400351", r#""ok""#, r#""x""#, 1))),
        ("non numeric", Some(orca_answer(r#""57""#, "1797404400351", r#""ok""#, "null", 1))),
        ("over 100", Some(orca_answer("140", "1797404400351", r#""ok""#, "null", 1))),
        ("no reset time", Some(orca_answer("57", "null", r#""ok""#, "null", 1))),
    ];
    for (what, answer) in &cases {
        match answer {
            Some(a) => w.prints(a),
            None => w.fake("echo boom >&2; exit 1"),
        }
        let (code, v, _) = w.run();
        assert_eq!((code, v["written"].clone()), (0, json!(false)), "{what}: {v}");
        assert_eq!(std::fs::read_to_string(w.home().join(ORCA)).unwrap(), old, "{what}: the old file is untouched");
    }
    std::fs::remove_file(w.dir.join("orca")).unwrap();
    let (code, v, _) = w.run();
    assert_eq!((code, v["written"].clone()), (0, json!(false)), "a missing program: {v}");
    let fresh = World::new("job-bad-none", "exit 3", 10_000);
    fresh.fake("exit 3");
    let _ = fresh.run();
    assert!(!fresh.home().join(ORCA).exists(), "no file is created by a failed run");
}

#[test]
fn a_hanging_orca_is_cut_at_its_timeout_and_writes_nothing() {
    let w = World::new("job-hang", "exit 1", 500);
    let marker = w.dir.join("child-completed");
    w.fake(&format!("touch started; (sleep 1; echo escaped > '{}') & wait", marker.display()));
    let old = r#"{"timestamp":1,"data":{"weeklyPercent":1}}"#;
    put(&w.home(), ORCA, old);
    let (code, v, took) = w.run();
    assert_eq!((code, v["written"].clone()), (0, json!(false)), "{v}");
    assert!(took < std::time::Duration::from_secs(20), "cut at the op's timeout, not left to hang: {took:?}");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(w.dir.join("started").exists(), "the fake ran");
    assert!(!marker.exists(), "Orca's helper survived the deadline");
    assert_eq!(std::fs::read_to_string(w.home().join(ORCA)).unwrap(), old);
}

#[test]
fn the_job_is_scheduled_as_its_own_subprocess_bounded_below_its_own_timeout() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    assert!(ah_engine::defaults::list("schedule.subprocess_actions").contains(&"account_usage"), "a subprocess job: a hang is killed with its group");
    assert!(ah_engine::defaults::list("schedule.actions").contains(&"account_usage"));
    assert!(ah_engine::defaults::has("job.account_usage"));
    let reg = ah_engine::harness::load::current_readonly();
    let op = reg.get("orca").unwrap().file.ops.get(ah_engine::defaults::text("account_usage.op")).expect("the harness offers the op");
    let job_timeout = ah_engine::defaults::raw("job.account_usage").get("timeout_ms").and_then(|v| v.as_integer()).unwrap();
    assert!((op.timeout_ms.unwrap_or(0) as i64) < job_timeout, "the host call ends before the scheduler gives up on the job");
}

#[test]
fn the_job_keeps_only_the_profile_id_and_the_reset_of_that_account() {
    let w = World::new("profile", "exit 1", 10_000);
    let mut ans: Value = serde_json::from_str(&orca_answer("81", "4070908800", r#""ok""#, "null", now_ms() - 1000)).unwrap();
    let provider = "/result/rateLimits/claude";
    ans.pointer_mut(provider).unwrap()["usageMetadata"] = json!({"readingAccount":{"accountId":"account-a","email":"private@example.org"}});
    w.prints(&ans.to_string());
    assert_eq!(w.run().1["written"], true);
    let read = || serde_json::from_slice::<Value>(&std::fs::read(w.home().join(ORCA)).unwrap()).unwrap();
    let first = read();
    assert_eq!(first["accountId"], "account-a");
    assert!(!first.to_string().contains("private"));
    assert_eq!(first["data"]["weeklyResetsAt"], "2099-01-01T00:00:00.000Z");
    let row = ans.pointer_mut(provider).unwrap();
    row["weekly"]["resetsAt"] = Value::Null;
    row["updatedAt"] = json!(now_ms());
    w.prints(&ans.to_string());
    assert_eq!(w.run().1["written"], true);
    assert_eq!(read()["data"]["weeklyResetsAt"], first["data"]["weeklyResetsAt"]);
    ans.pointer_mut(provider).unwrap()["usageMetadata"]["readingAccount"]["accountId"] = json!("account-b");
    w.prints(&ans.to_string());
    assert_eq!(w.run().1["written"], false);
    ans.pointer_mut(provider).unwrap()["weekly"]["resetsAt"] = json!(FAR);
    w.prints(&ans.to_string());
    assert_eq!(w.run().1["written"], true);
    assert_eq!(read()["data"]["weeklyResetsAt"], FAR);
    ans.pointer_mut(provider).unwrap()["updatedAt"] = json!(now_ms() + 60_000);
    w.prints(&ans.to_string());
    assert_eq!(w.run().1["reason"], "bad_value");
}

#[test]
fn profile_match_beats_newer_shared_readings_and_rotation_discards_the_other_account() {
    let h = scratch("rotate");
    let omc = ".claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json";
    let call = |profile| {
        let mut p = agent();
        p["hook_event_name"] = json!("PreToolUse");
        check_env(&h, "swarm-guard", p, &[("CLAUDE_CONFIG_DIR", profile)]).0
    };
    let a = "/test/orca/claude-profiles/a/home";
    let b = "/test/orca/claude-profiles/b/home";
    let host = |pct: u64, age: u64| put(&h, ORCA, &json!({"timestamp":now_ms()-age,"accountId":"a","data":{"weeklyPercent":pct}}).to_string());
    snap(&h, STATUSLINE, Some(20.0), 99.0, FAR, 1000);
    host(10, 3_500_000);
    assert_eq!(call(a), 0, "ignore even a 99% shared reading");
    assert_eq!(call(b), 2, "fall back to a fresh shared reading");
    snap(&h, STATUSLINE, Some(20.0), 10.0, FAR, 1000);
    host(100, 600_000);
    assert_eq!(call(a), 2);
    assert_eq!(call(b), 0);
    host(100, 3_601_000);
    assert_eq!(call(a), 0);
    snap(&h, STATUSLINE, Some(20.0), 99.0, FAR, 240_000);
    snap(&h, omc, None, 99.0, FAR, 200_000);
    assert_eq!(call(a), 0, "both shared files too old");
    snap(&h, omc, None, 90.0, FAR, 120_000);
    assert_eq!(call(a), 2);
    host(5, 1000);
    snap(&h, STATUSLINE, Some(95.0), 10.0, FAR, 1000);
    assert_eq!(call(a), 2, "the five-hour rule still applies");
}

#[test]
fn dispatch_switches_and_skips_cannot_disable_the_weekly_stop() {
    let h = scratch("dispatch");
    snap(&h, STATUSLINE, None, 90.0, FAR, 1000);
    let call = || {
        let mut p = agent();
        p["hook_event_name"] = json!("PreToolUse");
        check_env(&h, "swarm-guard", p, &[("ANTIHALL_USAGE_AWARE_DISPATCH", "0")]).0
    };
    assert_eq!(call(), 2);
    put(&h, ".anti-hall/skip.json", r#"{"spawn-usage":99999999999999}"#);
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"usageAwareDispatch":false}}"#);
    assert_eq!(call(), 2);
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"weeklyStopPct":0}}"#);
    assert_eq!(call(), 0);
}

#[test]
fn invalid_readings_fall_through_to_the_next_source() {
    let h = scratch("invalid");
    for (ts, pct, fallback, code) in [
        (now_ms(), json!(-1), 90.0, 2),
        (now_ms(), json!(101), 89.9, 0),
        (now_ms(), json!("90"), 90.0, 2),
        (now_ms() + 60_000, json!(99), 1.0, 0),
        (0, json!(99), 1.0, 0),
    ] {
        let mut s = json!({"data":{"weeklyPercent":pct}});
        if ts != 0 {
            s["timestamp"] = json!(ts);
        }
        put(&h, ORCA, &s.to_string());
        snap(&h, STATUSLINE, None, fallback, FAR, 60_000);
        assert_eq!(guard(&h, agent()).0, code, "{s}");
    }
}

#[test]
fn numeric_resets_and_known_resets_only_apply_to_their_account() {
    let h = scratch("num-reset");
    let now = now_ms();
    for at in [now / 1000, now, now + 600_000, now / 1000 + 600] {
        put(&h, STATUSLINE, &json!({"timestamp":now-10000,"accountId":"a","data":{"weeklyPercent":97,"weeklyResetsAt":at}}).to_string());
        assert_eq!(guard(&h, agent()).0, if at == now || at == now / 1000 { 0 } else { 2 }, "{at}");
    }
    put(&h, STATUSLINE, &json!({"timestamp":now-10000,"accountId":"a","data":{"weeklyPercent":97,"weeklyResetsAt":now}}).to_string());
    for (id, code) in [("a", 0), ("b", 2)] {
        put(&h, ORCA, &json!({"timestamp":now-5000,"accountId":id,"data":{"weeklyPercent":97}}).to_string());
        assert_eq!(guard(&h, agent()).0, code, "{id}");
    }
}

#[test]
fn the_notice_keeps_the_five_hour_limit_and_snapshot_reads_are_shared() {
    let h = scratch("read-once");
    put(&h, STATUSLINE, &json!({"timestamp":now_ms(),"data":{"fiveHourPercent":95}}).to_string());
    let turn = || run_check(&h, "switch-notice", json!({"hook_event_name":"UserPromptSubmit","prompt":"continue"})).1;
    let first = turn();
    assert!(first.contains("Other available limits still apply"), "{first}");
    assert!(!turn().contains("Usage is"));
    assert_eq!(guard(&h, agent()).0, 2);
    snap(&h, ORCA, None, 10.0, FAR, 1000);
    put(
        &h,
        ".anti-hall/logic/swarm-guard.js",
        r#"
function decide(p) {
  var count = 0, parse = usage.parse, home = hookProc.home(p);
  usage.parse = function(path) { count++; return parse(path); };
  usage.snapshot(home); usage.weekly(home, null); usage.snapshot(home); usage.weekly(home, null);
  return {exact:{code:0, out:String(count), err:''}};
}"#,
    );
    assert_eq!(guard(&h, agent()).1.trim(), "2", "one read per present file");
}

#[test]
fn launch_verbs_and_actual_option_values_decide() {
    let h = scratch("verbs");
    snap(&h, STATUSLINE, None, 95.0, FAR, 1000);
    for cmd in [
        "orca agent launch --agent claude",
        "env X=1 /usr/local/bin/orca terminal create --command 'claude -p hello'",
        "orca terminal create --command=/bin/claude",
        "ah-engine mesh spawn task",
        "ah-hook mesh spawn task",
        "ah-engine devswarm create task",
        "devswarm create task",
        "devswarm.js create task",
        "orca worktree create -p \"--agent=codex\"",
        "orca worktree create --prompt '--help'",
        "orca orchestration dispatch --dry-run=false",
        "git status && orca agent launch",
    ] {
        assert_eq!(guard(&h, bash(cmd)).0, 2, "{cmd}");
    }
}

#[test]
fn quoted_prose_and_passive_commands_do_not_start_work() {
    let h = scratch("prose");
    snap(&h, STATUSLINE, None, 95.0, FAR, 1000);
    for cmd in [
        "git commit -m \"case 1; orca worktree create\" \\\n --allow-empty",
        "orca orchestration send --body \"case 1; orca agent launch\" \\\n --to t",
        "orca orchestration send --body 'orca worktree create'",
        "orca agent launch --help",
        "orca worktree create -h",
        "orca orchestration dispatch --dry-run",
        "orca terminal create",
        "orca terminal create --command 'echo claude'",
        "orca terminal create --command 'codex exec task'",
        "orca terminal create --command 'claude --resume abc'",
        "orca agent launch --agent=codex",
        "ah-hook mesh spawn -a codex",
    ] {
        assert_eq!(guard(&h, bash(cmd)).0, 0, "{cmd}");
    }
}

#[test]
fn existing_terminal_uses_only_known_provider_evidence() {
    let h = scratch("terminal");
    snap(&h, STATUSLINE, None, 95.0, FAR, 1000);
    let list = json!({"ok":true,"result":{"terminals":[{"handle":"t1","agentIdentity":"claude"},{"handle":"t2","agentIdentity":"codex"}]}});
    let msg = json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"r","content":list.to_string()}]}});
    put(&h, "t.jsonl", &format!("{msg}\n"));
    for (target, code) in [("--terminal t1", 2), ("--terminal=t2", 0), ("--terminal unknown", 0)] {
        assert_eq!(guard(&h, bash(&format!("orca orchestration worker-start {target}"))).0, code, "{target}");
    }
}

#[test]
fn the_switch_notice_is_for_the_main_thread_and_told_once_as_the_figure_moves() {
    let h = scratch("notice-once");
    let turn = |extra: Value| {
        let mut p = json!({"hook_event_name": "UserPromptSubmit", "prompt": "go on"});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        run_check(&h, "switch-notice", p).1
    };
    snap(&h, STATUSLINE, Some(10.0), 92.0, FAR, 1000);
    let sub = turn(json!({"agent_id": "a1", "agent_type": "Explore"}));
    assert!(!sub.contains("spawning"), "a subagent is told nothing: {sub}");
    let first = turn(json!({}));
    assert!(first.contains("Agent spawning is stopped"), "the main thread is told: {first}");
    assert!(!turn(json!({"agent_id": "a1"})).contains("spawning"));
    snap(&h, STATUSLINE, Some(10.0), 93.0, FAR, 1000);
    assert!(!turn(json!({})).contains("spawning"), "the same stop is not told again");
    snap(&h, STATUSLINE, Some(10.0), 10.0, FAR, 1000);
    assert!(turn(json!({})).contains("back to normal"), "the clearing is told");
}
