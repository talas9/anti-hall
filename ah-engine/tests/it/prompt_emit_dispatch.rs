//! The prompt-emission checks through the real dispatcher: `ah-engine hook --event UserPromptSubmit` and `SessionStart`
//! with the Node hooks replaced by shell commands (`--fallback-map`), in process and through the daemon. It shows that the
//! payload digest, the request environment and the isolated state reach the checks the way the CLI form
//! (`ah-engine check`, which the Node parity test uses) gives them, and that a deferral runs the Node hook.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The context a UserPromptSubmit answer delivers: the `additionalContext` of its JSON, or the raw text. The context-budget
/// checks answer a quiet turn natively with an empty context, so the stand-in Node hook's plain text arrives wrapped.
fn ctx(out: &str) -> String {
    serde_json::from_str::<serde_json::Value>(out.trim_end())
        .ok()
        .and_then(|v| v["hookSpecificOutput"]["additionalContext"].as_str().map(str::to_string))
        .unwrap_or_else(|| out.to_string())
}

const NODE_MARK: &str = "printf 'NODE-RAN'";

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = crate::common::testtmp::path(format!("ahd-pe-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        Env { dir }
    }

    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// A map that makes every Node hook of `event` print nothing, except `marked`, which prints `NODE-RAN`.
    fn map(&self, event: &str, marked: &str) -> PathBuf {
        let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", event).into_iter().map(|x| x.id).collect();
        let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), if id == marked { NODE_MARK } else { "true" }.into())).collect();
        let p = self.dir.join(format!("{event}-map.json"));
        std::fs::write(&p, serde_json::json!({ event: m }).to_string()).unwrap();
        p
    }

    fn run(&self, args: &[&str], in_process: bool, payload: &str, extra: &[(&str, &str)]) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_VERSION", "prompt-emit-dispatch")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", if in_process { "1" } else { "0" })
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c.envs(extra.iter().copied());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    /// Keep asking until the daemon (not the Node fallback) answers: the first daemon call starts it and answers through Node, or,
    /// since the fail-fast client, prints nothing (exit 0) while the daemon is not up or has not answered within the client deadline.
    fn until_daemon_answers(&self, args: &[&str], payload: &str, extra: &[(&str, &str)]) -> (i32, String, String) {
        let mut last = (0, String::new(), String::new());
        for _ in 0..80 {
            last = self.run(args, false, payload, extra);
            if !last.1.contains("NODE-RAN") && !(last.0 == 0 && last.1.is_empty()) {
                return last;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        last
    }

    fn stop(&self) {
        let st = self.state();
        common::reap(&st, || {
            ah_engine::discard::harmless(
                crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine")).arg("stop").env("AH_ENGINE_DIR", &st).env("HOME", self.home()).output(),
            );
        });
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.stop(); // also on a panic: the daemon a test started never outlives it (its dir goes only afterwards)
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

fn ups(session: &str, prompt: &str, transcript: Option<&Path>) -> String {
    let mut p = serde_json::json!({"session_id": session, "cwd": "/tmp", "hook_event_name": "UserPromptSubmit", "prompt": prompt});
    if let Some(t) = transcript {
        p["transcript_path"] = t.to_string_lossy().to_string().into();
    }
    p.to_string()
}

/// The one-shot form (`ah-engine check`) of the same payload, on a home of its own.
fn check_form(name: &str, check: &str, payload: &str, extra: &[(&str, &str)]) -> String {
    let e = Env::new(name);
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(["check", check])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", e.home())
        .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
        .env("AH_ENGINE_DIR", e.state())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c.envs(extra.iter().copied());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    String::from_utf8_lossy(&ch.wait_with_output().unwrap().stdout).to_string()
}

const RESET_PAYLOAD: &str = r#"{"session_id":"rs","cwd":"/tmp","hook_event_name":"SessionStart","source":"compact"}"#;

fn reset_plugin(e: &Env) -> PathBuf {
    let root = e.dir.join("plugin");
    super::deploy_defaults_gate::copy_dir(&common::plugin_root().join("engine"), &root.join("engine"));
    // As in reliability's cold-wrapper test, a debug daemon can take longer to bind than the release budget.
    let file = root.join("engine/defaults/engine.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let (before, rest) = text.split_once("[client.cold_guard_wait_ms]").unwrap();
    let (doc, value) = rest.split_once("\nvalue = ").unwrap();
    let (_, after) = value.split_once('\n').unwrap();
    std::fs::write(file, format!("{before}[client.cold_guard_wait_ms]{doc}\nvalue = {}\n{after}", common::READY_CEILING.as_millis())).unwrap();
    root
}

fn reset_env(root: &Path) -> [(&'static str, &str); 3] {
    let path = root.to_str().unwrap();
    // The readiness budget is also capped by the overall late-reply window minus its margin.
    [("AH_ENGINE_PLUGIN_ROOT", path), ("CLAUDE_PLUGIN_ROOT", path), ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "30000")]
}

#[test]
fn session_start_marks_the_context_loss_through_the_dispatcher() {
    for in_process in [true, false] {
        let e = Env::new(if in_process { "reset-inproc" } else { "reset-daemon" });
        let map = e.map("SessionStart", "none");
        let args = ["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()];
        let file = e.home().join(".anti-hall/emit-dedupe/dedupe-rs.json");
        let root = if in_process { common::plugin_root() } else { reset_plugin(&e) };
        let start = std::time::Instant::now();
        // The host sends this once. There is no later request to replay a lost reset.
        let (code, out, err) = e.run(&args, in_process, RESET_PAYLOAD, &reset_env(&root));
        let elapsed = start.elapsed();
        let read = std::fs::read_to_string(&file);
        eprintln!("SessionStart in_process={in_process} elapsed={elapsed:?} reset={read:?}");
        assert!(code == 0 && err.is_empty(), "{code} {err} {out}");
        let text = read.unwrap();
        assert!(text.starts_with("{\"__reset\":{\"resetAt\":") && text.contains("\"lastSeenAt\":"), "{text:?}");
        e.stop();
    }
}

fn expect_unanswered_reset(e: &Env, extra: &[(&str, &str)]) {
    let map = e.map("SessionStart", "none");
    let args = ["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()];
    let start = std::time::Instant::now();
    let (code, out, err) = e.run(&args, false, RESET_PAYLOAD, extra);
    let elapsed = start.elapsed();
    assert_eq!(code, 0, "{err} {out}");
    assert!(err.starts_with("anti-hall: the engine did not answer this SessionStart call"), "{err:?}");
    assert!(!e.home().join(".anti-hall/emit-dedupe/dedupe-rs.json").exists());
    assert!(elapsed < common::READY_CEILING / 2, "unexpected cold wait of {elapsed:?}");
}

#[test]
fn session_start_warns_when_no_daemon_can_start() {
    expect_unanswered_reset(&Env::new("reset-nospawn"), &[("AH_ENGINE_NOSPAWN", "1")]);
}

#[test]
fn session_start_returns_immediately_with_an_empty_wait_list() {
    let e = Env::new("reset-empty");
    let root = reset_plugin(&e);
    std::fs::create_dir_all(e.state()).unwrap();
    std::fs::write(e.state().join("config.toml"), "[dispatch]\ncold_wait_events = []\n").unwrap();
    expect_unanswered_reset(&e, &reset_env(&root));
}

#[test]
fn session_start_returns_immediately_with_an_older_plugin() {
    use ah_engine::{defaults, dispatch};
    // The normal hook CLI rejects a mismatched schema before dispatch. Use the older-tree reader in a
    // private process so swapping defaults, HOME and the state directory cannot affect other tests.
    if let Some(root) = std::env::var_os("RESET_OLDER_FIXTURE") {
        defaults::with_root_older(Path::new(&root), None, || {
            assert!(!defaults::has("dispatch.cold_wait_events"));
            let state = ah_engine::paths::dir();
            std::fs::create_dir_all(&state).unwrap();
            // Another client is starting the daemon. Waiting for it would spend the whole cold budget.
            std::fs::write(state.join(defaults::text("files.spawn_lock")), "").unwrap();
            let args = dispatch::Args { host: "claude".into(), event: "SessionStart".into(), tool: None, map: None };
            let start = std::time::Instant::now();
            let result = dispatch::run(RESET_PAYLOAD, &args);
            assert_eq!(result.code, 0);
            assert!(result.err.starts_with("anti-hall: the engine did not answer this SessionStart call"), "{:?}", result.err);
            assert!(start.elapsed() < common::READY_CEILING / 2);
            println!("older dispatch returned without waiting");
        })
        .unwrap();
        return;
    }
    let e = Env::new("reset-older");
    let root = reset_plugin(&e);
    // Remove both copies. A key missing only from the edited file is restored from pristine.
    common::remove_pristine_bundles(&root);
    let file = root.join("engine/defaults/dispatch.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let (before, rest) = text.split_once("[dispatch.cold_wait_events]").unwrap();
    let (_, after) = rest.split_once("\n[").unwrap();
    let older = format!("{before}[{after}");
    std::fs::write(file, &older).unwrap();
    std::fs::write(root.join("engine/defaults.pristine/dispatch.toml"), older).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "prompt_emit_dispatch::session_start_returns_immediately_with_an_older_plugin", "--nocapture"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", e.home())
        .env("AH_ENGINE_DIR", e.state())
        .env("RESET_OLDER_FIXTURE", &root)
        .env("AH_ENGINE_PLUGIN_ROOT", &root)
        .env("CLAUDE_PLUGIN_ROOT", &root)
        .env("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "30000")
        .current_dir(&e.dir)
        .output()
        .unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("older dispatch returned without waiting"), "{out:?}");
    assert!(!e.home().join(".anti-hall/emit-dedupe/dedupe-rs.json").exists());
}

#[test]
fn idle_agent_sweep_through_the_dispatcher_reads_the_request_environment() {
    let e = Env::new("idle");
    let t0 = 1_790_000_000_000u64;
    let iso = |ms: u64| {
        let s = ms / 1000;
        let (days, sod) = (s / 86400, s % 86400);
        // 2026-09-21 is day 20_717 of the epoch for this fixed clock; only the order of the two timestamps matters here
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", 2026, 9, 1 + (days - 20_697), sod / 3600, sod % 3600 / 60, sod % 60)
    };
    let (spawn_at, idle_at) = (t0 - 3_600_000, t0 - 1_800_000);
    let transcript = e.dir.join("t.jsonl");
    let lines = [
        serde_json::json!({"type":"assistant","timestamp":iso(spawn_at - 1000),"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{}}]}}),
        serde_json::json!({"type":"user","timestamp":iso(spawn_at),"toolUseResult":{"status":"teammate_spawned","name":"zed","agent_id":"azed-4e73c1cee12244e6","teammate_id":"zed@team"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"s"}]}}),
        serde_json::json!({"type":"user","timestamp":iso(idle_at),"message":{"content":format!("Another Claude session sent a message:\n<teammate-message teammate_id=\"zed\">\n{{\"type\":\"idle_notification\",\"from\":\"zed\",\"timestamp\":\"{}\",\"idleReason\":\"available\"}}\n</teammate-message>", iso(idle_at))}}),
    ];
    std::fs::write(&transcript, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    let map = e.map("UserPromptSubmit", "idle-agent-sweep");
    let args = ["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()];
    let p = ups("is", "go on", Some(&transcript));
    let now = t0.to_string();
    // the prompt digest (inject_gate) folds the tracker, sweep and verify-first lines into headlines in importance order, and only when it is
    // shorter than the whole (which the rotating verify-first line decides): this test is about the join order and the request clock, so it is off
    // the idle order (GH #744, on by default) owns teammates idle 30 min and more: this test is about the plain advisory
    let extra = [("ANTIHALL_TEST_ISOLATION", "1"), ("ANTIHALL_TEST_NOW_MS", now.as_str()), ("ANTIHALL_PROMPT_DIGEST", "0"), ("ANTIHALL_IDLE_ORDER", "0")];
    let (code, out, err) = e.run(&args, true, &p, &extra);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("1 finished agent is idle and not stopped: zed (30m)") && !out.contains("NODE-RAN"), "{out}");
    // the request environment carries the clock: without it the same transcript is 'long ago' in a different way
    // the dispatcher joins the hooks' lines in table order, as the host joins two hooks: the sweep advisory comes last
    let want = check_form("idle-check", "idle-agent-sweep", &p, &extra);
    let advisory: serde_json::Value = serde_json::from_str(want.trim_end()).unwrap();
    let advisory = advisory["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    let joined: serde_json::Value = serde_json::from_str(out.trim_end()).unwrap();
    let joined = joined["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(joined.ends_with(&format!("\n\n{advisory}")) || joined == advisory, "{joined}");
    // the same prompt again is the same block, still undelivered: both are suppressed
    let (_, again, _) = e.run(&args, true, &p, &extra);
    assert_eq!(ctx(&again), "", "the dedupe state of the first call must hold");
    // two days on, the same agent is stale (long gone), not idle: it drops out of the advisory
    let later = (t0 + 2 * 86_400_000).to_string();
    let extra = [("ANTIHALL_TEST_ISOLATION", "1"), ("ANTIHALL_TEST_NOW_MS", later.as_str()), ("ANTIHALL_PROMPT_DIGEST", "0")];
    let (_, stale, _) = e.run(&args, true, &ups("is-stale", "go on", Some(&transcript)), &extra);
    assert!(!ctx(&stale).contains("finished agent"), "a stale agent must not be listed: {stale}");
}

/// Slice B8 review: the sweep leaves a waiting teammate to the tracker only when the tracker's false_claim wording matches that teammate's
/// last line (`claim` on its row). A teammate the tracker follows with other wording gets no tracker signal, so the sweep still orders it
/// (once: the second prompt is deduped); a teammate whose line matches stays the tracker's.
#[test]
fn a_waiting_teammate_the_tracker_claim_does_not_cover_is_still_ordered_by_the_sweep() {
    for (said, ordered) in [("All finished, standing by for the next task.", true), ("Sent the lead the hand-off: wake me when done.", false)] {
        let e = Env::new(if ordered { "waitorder" } else { "waittracker" });
        let t0 = 1_790_000_000_000u64;
        let iso = |ms: u64| {
            let s = ms / 1000;
            let (days, sod) = (s / 86400, s % 86400);
            format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", 2026, 9, 1 + (days - 20_697), sod / 3600, sod % 3600 / 60, sod % 60)
        };
        let (spawn_at, idle_at) = (t0 - 3_600_000, t0 - 1_800_000);
        let transcript = e.dir.join("t.jsonl");
        let lines = [
            serde_json::json!({"type":"assistant","timestamp":iso(spawn_at - 1000),"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{"description":"d","name":"zed"}}]}}),
            serde_json::json!({"type":"user","timestamp":iso(spawn_at),"toolUseResult":{"status":"teammate_spawned","name":"zed","agent_id":"azed-4e73c1cee12244e6","teammate_id":"zed@team"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"Spawned"}]}}),
            serde_json::json!({"type":"user","timestamp":iso(idle_at),"message":{"content":format!("Another Claude session sent a message:\n<teammate-message teammate_id=\"zed\">\n{{\"type\":\"idle_notification\",\"from\":\"zed\",\"timestamp\":\"{}\"}}\n</teammate-message>", iso(idle_at))}}),
        ];
        std::fs::write(&transcript, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        // the tracker follows zed: a teammate row whose own transcript ends with `said`
        let rel = ".claude/projects/p/ws/subagents/agent-azed-4e73c1cee12244e6.jsonl";
        let agent_path = e.home().join(rel);
        std::fs::create_dir_all(agent_path.parent().unwrap()).unwrap();
        // the tracker reads the real clock: stamp the teammate's own last line a few minutes ago so its row is known and idle
        let real = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 300_000;
        let (rd, rs) = (real / 1000 / 86400, real / 1000 % 86400);
        let (z, y0) = (rd as i64 + 719_468, 0);
        let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let (dd, mm) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
        let real_ts = format!("{:04}-{mm:02}-{dd:02}T{:02}:{:02}:{:02}.000Z", yoe + era * 400 + i64::from(mm <= 2) + y0, rs / 3600, rs % 3600 / 60, rs % 60);
        let said_line =
            serde_json::json!({"type":"assistant","timestamp":real_ts,"message":{"stop_reason":"end_turn","content":[{"type":"text","text":said}]}});
        std::fs::write(&agent_path, format!("{said_line}\n")).unwrap();
        let mut st = ah_engine::agents::State::default();
        st.agents.insert(
            "azed-4e73c1cee12244e6".into(),
            ah_engine::agents::Agent {
                id: "azed-4e73c1cee12244e6".into(),
                kind: "teammate".into(),
                parent: "ws".into(),
                name: "zed".into(),
                cwd: "/tmp".into(),
                path: agent_path.to_string_lossy().into_owned(),
                ..Default::default()
            },
        );
        std::fs::create_dir_all(e.home().join(".anti-hall/agent-tracker")).unwrap();
        std::fs::write(e.home().join(".anti-hall/agent-tracker/state.json"), serde_json::to_string(&st).unwrap()).unwrap();
        let map = e.map("UserPromptSubmit", "idle-agent-sweep");
        let args = ["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()];
        let now = t0.to_string();
        let extra = [("ANTIHALL_TEST_ISOLATION", "1"), ("ANTIHALL_TEST_NOW_MS", now.as_str()), ("ANTIHALL_PROMPT_DIGEST", "0")];
        let (code, out, err) = e.run(&args, true, &ups("ws", "go on", Some(&transcript)), &extra);
        assert_eq!((code, err.as_str()), (0, ""));
        assert_eq!(out.contains("idle after saying they wait on background work"), ordered, "{said}: {out}");
        if ordered {
            let (_, again, _) = e.run(&args, true, &ups("ws", "go on again", Some(&transcript)), &extra);
            assert!(!ctx(&again).contains("idle after saying they wait on background work"), "ordered once, then the schedule holds it: {again}");
        }
    }
}

fn session_start(source: &str) -> String {
    serde_json::json!({"session_id": "os", "cwd": "/tmp", "hook_event_name": "SessionStart", "source": source}).to_string()
}

/// Emit on change, not every start: a DevSwarm Primary gets the whole orchestration rules once; every later compaction or resume
/// gets the short form, within the configured byte budget, and a plain repeated start one line.
#[test]
fn orchestration_rules_are_sent_whole_once_then_short_after_compaction() {
    let e = Env::new("orch-once");
    let map = e.map("SessionStart", "none");
    let args = ["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()];
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/anti-hall"); // an external target dir cannot find the checkout by ancestry
    let env = [("DEVSWARM_REPO_ID", "r1"), ("AH_ENGINE_PLUGIN_ROOT", plugin)];
    let mut sizes = Vec::new();
    let mut outs = Vec::new();
    for source in ["startup", "compact", "compact", "resume", "other"] {
        let (code, out, err) = e.run(&args, true, &session_start(source), &env);
        assert_eq!(code, 0, "{out} {err}");
        let c = ctx(&out);
        sizes.push(c.len());
        outs.push(c);
    }
    println!("orchestration SessionStart chars per start (startup, compact, compact, resume, other): {sizes:?}");
    assert!(outs[0].contains("ORCHESTRATION DISCIPLINE") && outs[0].contains("DEVSWARM PRIMARY"), "the first start carries the whole rules");
    for (i, o) in outs.iter().enumerate().skip(1) {
        assert!(!o.contains("ORCHESTRATION DISCIPLINE"), "start {i} must not re-send the whole rules: {o}");
        assert!(o.contains("PROTOCOL.md#orchestration"), "start {i} keeps the pointer: {o}");
    }
    assert!(outs[1].contains("W. DEVSWARM PRIMARY"), "{}", outs[1]);
    assert!(sizes[1] < sizes[0] && sizes[4] < sizes[1], "short forms are shorter: {sizes:?}");
    // the switch keeps the whole text every time
    let e2 = Env::new("orch-once-off");
    let map2 = e2.map("SessionStart", "none");
    let args2 = ["hook", "--event", "SessionStart", "--fallback-map", map2.to_str().unwrap()];
    let off = [("DEVSWARM_REPO_ID", "r1"), ("ANTIHALL_PROTOCOL_ONCE", "0"), ("AH_ENGINE_PLUGIN_ROOT", plugin)];
    for source in ["startup", "compact"] {
        let (_, out, _) = e2.run(&args2, true, &session_start(source), &off);
        assert!(ctx(&out).contains("ORCHESTRATION DISCIPLINE"), "protocolOnce=false sends the whole rules at {source}");
    }
}

/// Twenty consecutive prompts of one session: the recurring context blocks are sent on the first and not again (the model already
/// holds them); the total injected chars of the sequence are printed against the every-turn baseline (`ANTIHALL_EMIT_DEDUPE=0`).
#[test]
fn twenty_consecutive_prompts_inject_the_recurring_blocks_once() {
    let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/anti-hall");
    let run = |dedupe_off: bool| -> Vec<usize> {
        let e = Env::new(if dedupe_off { "twenty-off" } else { "twenty-on" });
        let map = e.map("UserPromptSubmit", "none");
        let args = ["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()];
        let mut env = vec![("DEVSWARM_REPO_ID", "r1"), ("AH_ENGINE_PLUGIN_ROOT", plugin)];
        if dedupe_off {
            env.push(("ANTIHALL_EMIT_DEDUPE", "0"));
            env.push(("ANTIHALL_INJECT_GATE", "0"));
            env.push(("ANTIHALL_VERIFY_FIRST_REPEAT_EVERY", "0"));
        }
        let mut sizes: Vec<usize> = (0..20)
            .map(|i| {
                let (code, out, err) = e.run(&args, true, &ups("tw", &format!("prompt {i}"), None), &env);
                assert_eq!(code, 0, "{out} {err}");
                ctx(&out).len()
            })
            .collect();
        // a compaction loses the blocks: the next prompt re-sends them
        let smap = e.map("SessionStart", "none");
        let sargs = ["hook", "--event", "SessionStart", "--fallback-map", smap.to_str().unwrap()];
        let sp = serde_json::json!({"session_id": "tw", "cwd": "/tmp", "hook_event_name": "SessionStart", "source": "compact"}).to_string();
        e.run(&sargs, true, &sp, &env);
        let (_, out, _) = e.run(&args, true, &ups("tw", "after compaction", None), &env);
        sizes.push(ctx(&out).len());
        sizes
    };
    let on = run(false);
    let off = run(true);
    println!("twenty prompts, chars per turn with emit-on-change: {on:?} (total {})", on.iter().sum::<usize>());
    println!("twenty prompts, chars per turn every turn:          {off:?} (total {})", off.iter().sum::<usize>());
    assert!(on[0] > 0, "the first prompt carries the blocks");
    assert!(on[1..20].iter().all(|n| *n == 0), "the second to twentieth prompt re-send nothing while the state is unchanged: {on:?}");
    assert!(on[20] > 0, "a compaction (changed state) re-sends the blocks: {on:?}");
    assert!(on.iter().sum::<usize>() < off.iter().sum::<usize>(), "emit-on-change injects less than every turn");
}

/// The ISO form of a Unix time in ms (civil-from-days of the proleptic Gregorian calendar).
fn iso_of(ms: u64) -> String {
    let (days, sod) = ((ms / 86_400_000) as i64, (ms % 86_400_000) / 1000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", sod / 3600, sod % 3600 / 60, sod % 60, ms % 1000)
}

fn real_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// #709: a turn the host's scheduler delivered (a cron tick) does not count toward the keepalive that re-shows an unchanged block
/// (`guards.keepaliveCountsScheduled`, default off). The block here is the idle-agents advisory (one finished agent, never changing),
/// with the repeat interval set to 2 turns. Scheduled turns: no re-send however many pass inside the wall-clock floor; the user's own
/// turns count as before; the floor (`guards.injectionRepeatMinS`) re-sends it once it has passed; the switch on restores the old rule
/// (the third scheduled turn re-sends it). The dedupe store reads the real clock, so the user records carry real times; the sweep's
/// own clock (the idle age of the agent) is the injected one.
#[test]
fn scheduled_turns_do_not_count_toward_the_keepalive_but_the_users_do() {
    let t0 = 1_790_000_000_000u64; // the sweep's injected clock
    let iso = |ms: u64| {
        let s = ms / 1000;
        let (days, sod) = (s / 86400, s % 86400);
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", 2026, 9, 1 + (days - 20_697), sod / 3600, sod % 3600 / 60, sod % 60)
    };
    // runs `scenario` with a `turn(origin)` that makes one turn of that origin and returns the advisory the hook sent ("" = none), and an
    // `age(secs)` that makes the last emit that old
    type Scenario = dyn Fn(&mut dyn FnMut(&str) -> String, &dyn Fn(u64));
    let run = |counts_scheduled: bool, scenario: &Scenario| {
        let e = Env::new(if counts_scheduled { "ka-on" } else { "ka-off" });
        let transcript = e.dir.join("t.jsonl");
        let (spawn_at, idle_at) = (t0 - 40 * 60_000, t0 - 30 * 60_000);
        let lines = std::cell::RefCell::new(vec![
            serde_json::json!({"type":"assistant","timestamp":iso(spawn_at - 1000),"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{}}]}}).to_string(),
            serde_json::json!({"type":"user","timestamp":iso(spawn_at),"toolUseResult":{"status":"teammate_spawned","name":"zed","agent_id":"azed-4e73c1cee12244e6","teammate_id":"zed@team"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"s"}]}}).to_string(),
            serde_json::json!({"type":"user","timestamp":iso(idle_at),"message":{"content":format!("Another Claude session sent a message:\n<teammate-message teammate_id=\"zed\">\n{{\"type\":\"idle_notification\",\"from\":\"zed\",\"timestamp\":\"{}\",\"idleReason\":\"available\"}}\n</teammate-message>", iso(idle_at))}}).to_string(),
        ]);
        let map = e.map("UserPromptSubmit", "idle-agent-sweep");
        let args = ["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()];
        let state_file = e.home().join(".anti-hall/emit-dedupe/dedupe-ka.json");
        let mut turn = |origin: &str| -> String {
            std::thread::sleep(std::time::Duration::from_millis(30)); // strictly increasing real times
            lines.borrow_mut().push(
                serde_json::json!({"type":"user","timestamp":iso_of(real_ms()),"turnOrigin":origin,"message":{"role":"user","content":"go on"}}).to_string(),
            );
            std::fs::write(&transcript, lines.borrow().iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
            let now = t0.to_string();
            let mut extra = vec![
                ("ANTIHALL_TEST_ISOLATION", "1"),
                ("ANTIHALL_TEST_NOW_MS", now.as_str()),
                ("ANTIHALL_PROMPT_DIGEST", "0"),
                ("ANTIHALL_INJECTION_REPEAT_EVERY", "2"),
                ("ANTIHALL_VERIFY_FIRST_REPEAT_EVERY", "0"),
                ("ANTIHALL_IDLE_ORDER", "0"), // the plain advisory is what the keepalive counts here
            ];
            if counts_scheduled {
                extra.push(("ANTIHALL_KEEPALIVE_COUNTS_SCHEDULED", "1"));
            }
            let (code, out, err) = e.run(&args, true, &ups("ka", "go on", Some(&transcript)), &extra);
            assert_eq!((code, err.as_str()), (0, ""));
            let c = ctx(&out);
            let adv = c.split("\n\n").find(|s| s.contains("finished agent")).unwrap_or("").to_string();
            // the delivery the transcript shows: what the hooks sent, or a filler attachment of another hook (there is one each turn)
            let shown = if adv.is_empty() { "other hook text".to_string() } else { adv.clone() };
            lines.borrow_mut().push(serde_json::json!({"type":"attachment","timestamp":iso_of(real_ms()),"attachment":{"type":"hook_additional_context","hookEvent":"UserPromptSubmit","content":[shown]}}).to_string());
            adv
        };
        let age = |secs: u64| {
            let mut st: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&state_file).unwrap()).unwrap();
            let k = &mut st["idle-agent-sweep"]["lastEmittedAt"];
            *k = (k.as_u64().unwrap() - secs * 1000).into();
            std::fs::write(&state_file, st.to_string()).unwrap();
        };
        scenario(&mut turn, &age)
    };
    // switch OFF (the default)
    run(false, &|turn, age| {
        assert!(turn("human").contains("finished agent"), "the first turn sends the advisory");
        for i in 1..=5 {
            assert_eq!(turn("scheduled"), "", "scheduled tick {i} must not re-send an unchanged advisory");
        }
        // the user's own turns count: with an interval of 2, the third one re-sends it
        assert_eq!(turn("human"), "");
        assert_eq!(turn("human"), "");
        assert!(turn("human").contains("finished agent"), "the user's third turn re-sends it");
        // scheduled ticks past the wall-clock floor (2 h since the last emit) re-send it once
        assert_eq!(turn("scheduled"), "");
        age(3 * 3600);
        assert!(turn("scheduled").contains("finished agent"), "the floor re-sends it");
        assert_eq!(turn("scheduled"), "", "and then it is quiet again");
    });
    // switch ON: the old rule, every delivered turn counts: the third tick re-sends it
    run(true, &|turn, _| {
        assert!(turn("human").contains("finished agent"));
        let sent: Vec<bool> = (1..=3).map(|_| turn("scheduled").contains("finished agent")).collect();
        assert_eq!(sent, vec![false, false, true], "with the switch on a scheduled tick counts like any turn");
    });
}

/// #709 (review of PR-A2): a scheduled-only session never moves the keepalive turn counter, so the savings counter must not hang on it:
/// every evaluation that passed over a scheduled turn and suppressed the unchanged block counts once (`waste_events_total`,
/// source `keepalive_scheduled`). The counter lives in the daemon, so this goes through it. Emit behaviour is the one the test above pins.
#[test]
fn each_suppressed_scheduled_evaluation_is_counted_once() {
    let e = Env::new("ka-count");
    let transcript = e.dir.join("t.jsonl");
    let t0 = 1_790_000_000_000u64;
    let iso = |ms: u64| {
        let s = ms / 1000;
        let (days, sod) = (s / 86400, s % 86400);
        format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", 2026, 9, 1 + (days - 20_697), sod / 3600, sod % 3600 / 60, sod % 60)
    };
    let (spawn_at, idle_at) = (t0 - 40 * 60_000, t0 - 30 * 60_000);
    let mut lines = vec![
        serde_json::json!({"type":"assistant","timestamp":iso(spawn_at - 1000),"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{}}]}}).to_string(),
        serde_json::json!({"type":"user","timestamp":iso(spawn_at),"toolUseResult":{"status":"teammate_spawned","name":"zed","agent_id":"azed-4e73c1cee12244e6","teammate_id":"zed@team"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"s"}]}}).to_string(),
        serde_json::json!({"type":"user","timestamp":iso(idle_at),"message":{"content":format!("Another Claude session sent a message:\n<teammate-message teammate_id=\"zed\">\n{{\"type\":\"idle_notification\",\"from\":\"zed\",\"timestamp\":\"{}\",\"idleReason\":\"available\"}}\n</teammate-message>", iso(idle_at))}}).to_string(),
    ];
    let map = e.map("UserPromptSubmit", "idle-agent-sweep");
    let args = ["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()];
    let now = t0.to_string();
    let extra = [
        ("ANTIHALL_TEST_ISOLATION", "1"),
        ("ANTIHALL_TEST_NOW_MS", now.as_str()),
        ("ANTIHALL_PROMPT_DIGEST", "0"),
        ("ANTIHALL_INJECTION_REPEAT_EVERY", "2"),
        ("ANTIHALL_VERIFY_FIRST_REPEAT_EVERY", "0"),
        ("ANTIHALL_IDLE_ORDER", "0"), // the plain advisory is what the keepalive counts here
    ];
    let mut turn = |origin: &str, first: bool| -> String {
        std::thread::sleep(std::time::Duration::from_millis(30));
        lines
            .push(serde_json::json!({"type":"user","timestamp":iso_of(real_ms()),"turnOrigin":origin,"message":{"role":"user","content":"go on"}}).to_string());
        std::fs::write(&transcript, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        let payload = ups("kac", "go on", Some(&transcript));
        // the first call starts the daemon: ask until the daemon, not the stand-in Node hook, answers
        let (code, out, err) = if first { e.until_daemon_answers(&args, &payload, &extra) } else { e.run(&args, false, &payload, &extra) };
        assert_eq!((code, err.as_str()), (0, ""));
        let adv = ctx(&out).split("\n\n").find(|s| s.contains("finished agent")).unwrap_or("").to_string();
        let shown = if adv.is_empty() { "other hook text".to_string() } else { adv.clone() };
        lines.push(serde_json::json!({"type":"attachment","timestamp":iso_of(real_ms()),"attachment":{"type":"hook_additional_context","hookEvent":"UserPromptSubmit","content":[shown]}}).to_string());
        adv
    };
    let count = |e: &Env| -> u64 {
        let o = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
            .args(["ctl", "metrics"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", e.home())
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
            .env("AH_ENGINE_DIR", e.state())
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["metrics"]["counters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["name"] == "waste_events_total" && c["labels"]["source"] == "keepalive_scheduled")
            .map(|c| c["value"].as_u64().unwrap())
            .sum()
    };
    assert!(turn("human", true).contains("finished agent"), "the first turn sends the advisory");
    assert_eq!(count(&e), 0, "nothing is saved yet");
    for i in 1..=10u64 {
        assert_eq!(turn("scheduled", false), "", "scheduled tick {i} stays quiet");
        assert_eq!(count(&e), i, "tick {i}: one more saved repeat");
    }
}

/// GH #744 (review round 2): the teammate idle order is given only from a COMPLETE read of the session's task store. A readable completed
/// sibling must not license a stop when another task file (possibly the teammate's own open task) was dropped as unreadable.
#[test]
fn teammate_idle_order_needs_a_complete_task_store() {
    let order_for = |name: &str, extra_file: Option<&str>, after: &dyn Fn(&std::path::Path)| -> String {
        let e = Env::new(name);
        let t0 = 1_790_000_000_000u64;
        let iso = |ms: u64| {
            let s = ms / 1000;
            let (days, sod) = (s / 86400, s % 86400);
            format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", 2026, 9, 1 + (days - 20_697), sod / 3600, sod % 3600 / 60, sod % 60)
        };
        let (spawn_at, idle_at) = (t0 - 3_600_000, t0 - 1_800_000);
        let transcript = e.dir.join("t.jsonl");
        let lines = [
            serde_json::json!({"type":"assistant","timestamp":iso(spawn_at - 1000),"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{}}]}}),
            serde_json::json!({"type":"user","timestamp":iso(spawn_at),"toolUseResult":{"status":"teammate_spawned","name":"zed","agent_id":"azed-4e73c1cee12244e6","teammate_id":"zed@team"},"message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"s"}]}}),
            serde_json::json!({"type":"user","timestamp":iso(idle_at),"message":{"content":format!("Another Claude session sent a message:\n<teammate-message teammate_id=\"zed\">\n{{\"type\":\"idle_notification\",\"from\":\"zed\",\"timestamp\":\"{}\",\"idleReason\":\"available\"}}\n</teammate-message>", iso(idle_at))}}),
        ];
        std::fs::write(&transcript, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        // the session's task store: one readable completed task, plus (optionally) a file the read cannot use
        let store = e.home().join(".claude/tasks/session-sess0001");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("1.json"), r#"{"id":"1","subject":"done","status":"completed","owner":"other"}"#).unwrap();
        if let Some(body) = extra_file {
            std::fs::write(store.join("2.json"), body).unwrap();
        }
        after(&store);
        let map = e.map("UserPromptSubmit", "none");
        let args = ["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()];
        let plugin = concat!(env!("CARGO_MANIFEST_DIR"), "/../plugins/anti-hall");
        let now = t0.to_string();
        let extra =
            [("ANTIHALL_TEST_ISOLATION", "1"), ("ANTIHALL_TEST_NOW_MS", now.as_str()), ("ANTIHALL_PROMPT_DIGEST", "0"), ("AH_ENGINE_PLUGIN_ROOT", plugin)];
        let (code, out, err) = e.run(&args, true, &ups("sess0001-x", "go on", Some(&transcript)), &extra);
        {
            use std::os::unix::fs::PermissionsExt;
            // so the scratch dir can be removed
            if let Err(e) = std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o755)) {
                eprintln!("restore perms: {e}");
            }
        }
        assert_eq!((code, err.as_str()), (0, ""));
        ctx(&out)
    };
    let control = order_for("idle-store-ok", None, &|_| {});
    assert!(control.contains("TaskStop"), "control: a complete store with no open task owned by the teammate gets the order, got: {control}");
    for (name, body) in [("idle-store-bad-json", "{not json"), ("idle-store-bad-shape", r#"{"id":"2","subject":"mine"}"#)] {
        let out = order_for(name, Some(body), &|_| {});
        assert!(!out.contains("TaskStop"), "{name}: a dropped task file makes the state unknown, no order, got: {out}");
    }
    // a task directory that exists but cannot be listed (permission denied) is an unknown state, not "this session has no store"
    let denied = order_for("idle-store-denied", None, &|d| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o000)).unwrap();
    });
    assert!(!denied.contains("TaskStop"), "an unlistable task directory is an unknown state, no order, got: {denied}");
    // a directory over the host's listing cap (script.readdir_max, 10000) is listed as null: the same unknown state
    let huge = order_for("idle-store-huge", None, &|d| {
        for i in 0..10_001 {
            std::fs::write(d.join(format!("{i}.dat")), "").unwrap();
        }
    });
    assert!(!huge.contains("TaskStop"), "a task directory the host refuses to list is an unknown state, no order, got: {huge}");
}
