//! The context-budget checks through the real dispatcher (`ah-engine hook --event <Event>`), with the Node hooks replaced
//! by shell commands in a `--fallback-map`: a quiet turn is answered by the engine without running any of them, and every
//! case the checks defer reaches the Node stand-in.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = crate::common::testtmp::path(format!("ahd-ctxb-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        // These cases exercise the configured 85% threshold, independently of the shipped default.
        std::fs::write(dir.join("home/.anti-hall/settings.json"), r#"{"autoHandover":{"pct":85}}"#).unwrap();
        Env { dir }
    }

    /// A map that makes every Node hook of `event` silent, except the ones in `loud`, which print their id (stdout) or
    /// block (a Stop hook: stderr and exit 2).
    fn map(&self, event: &str, loud: &[&str], cmd: &str) -> PathBuf {
        let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", event).into_iter().map(|x| x.id).collect();
        let m: serde_json::Map<String, serde_json::Value> =
            ids.iter().map(|id| (id.clone(), if loud.contains(&id.as_str()) { cmd.replace("{id}", id) } else { "true".to_string() }.into())).collect();
        let p = self.dir.join(format!("{event}-map.json"));
        std::fs::write(&p, serde_json::json!({ event: m }).to_string()).unwrap();
        p
    }

    fn run(&self, event: &str, map: &Path, payload: &str, extra: &[(&str, &str)]) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["hook", "--event", event, "--fallback-map", map.to_str().unwrap()])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.dir.join("state"))
            .env("AH_ENGINE_VERSION", "ctxbudget-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            .envs(extra.iter().copied())
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    /// A fresh usage reading (the statusline's snapshot) under every limit: the usage guards can judge and have nothing to say.
    fn fresh_usage(&self) {
        let body = serde_json::json!({"timestamp": now_ms() as u64, "data": {"fiveHourPercent": 1, "weeklyPercent": 1, "sonnetWeeklyPercent": 1}});
        std::fs::write(self.dir.join("home/.anti-hall/usage-statusline.json"), body.to_string()).unwrap();
    }

    fn transcript(&self, tokens: u64) -> String {
        let line = serde_json::json!({"type":"assistant","message":{"usage":{"input_tokens":10,"cache_creation_input_tokens":tokens - 10,"cache_read_input_tokens":0},"content":[{"type":"text","text":"x"}]}});
        let p = self.dir.join("tr.jsonl");
        std::fs::write(&p, format!("{line}\n")).unwrap();
        p.to_string_lossy().to_string()
    }

    /// A transcript whose one assistant message holds server-tool iterations (an advisor call between two main-model iterations):
    /// the top-level usage is the SUM the host reports (billing), each iteration is one real request. `iters` is (type, tokens).
    fn transcript_iters(&self, top_level: u64, iters: &[(&str, u64)]) -> String {
        let its: Vec<serde_json::Value> = iters
            .iter()
            .map(|(ty, n)| serde_json::json!({"input_tokens":2,"output_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":n - 2,"type":ty}))
            .collect();
        let line = serde_json::json!({"type":"assistant","message":{"usage":{"input_tokens":2,"cache_creation_input_tokens":0,"cache_read_input_tokens":top_level - 2,"iterations":its},"content":[{"type":"text","text":"x"}]}});
        let p = self.dir.join("tr.jsonl");
        std::fs::write(&p, format!("{line}\n")).unwrap();
        p.to_string_lossy().to_string()
    }
}

/// A quiet prompt turn says nothing: the context-budget checks print an empty context, which the host skips, so the
/// dispatcher leaves it out instead of printing an empty field (`dispatch::combine::tidy`).
const QUIET_PROMPT: &str = "";

fn prompt(tr: &str) -> String {
    serde_json::json!({"session_id":"e2e","hook_event_name":"UserPromptSubmit","prompt":"x","cwd":"/tmp","transcript_path":tr}).to_string()
}

fn stop(tr: &str) -> String {
    serde_json::json!({"session_id":"e2e","hook_event_name":"Stop","stop_hook_active":false,"cwd":"/tmp","transcript_path":tr}).to_string()
}

const WINDOW: (&str, &str) = ("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000");

#[test]
fn a_quiet_prompt_is_answered_without_running_any_node_hook_and_adds_no_joiner() {
    let e = Env::new("ups-quiet");
    let loud = ["limit-conserve-inject", "auto-handover"];
    let map = e.map("UserPromptSubmit", &loud, "echo NODE-{id}");
    let tr = e.transcript(50_000);
    // a quiet session has a fresh usage reading under every limit: without one the usage guards cannot judge, a state the session
    // is told about once (usage-source, switch-notice; pinned below), which is not a quiet turn
    e.fresh_usage();
    let off = [WINDOW, ("CLAUDE_PLUGIN_OPTION_CONTEXT_VERIFY_FIRST_TURN", "false"), ("CLAUDE_PLUGIN_OPTION_CONTEXT_TASK_TRACKER", "false")];
    // with the verify-first reminder switched off the turn is no output at all
    let (code, out, err) = e.run("UserPromptSubmit", &map, &prompt(&tr), &off);
    assert_eq!((code, out.as_str(), err.as_str()), (0, QUIET_PROMPT, ""));
}

/// The usage-source notice (c31bb452e, 9d74694c2): with no usage source the usage guards cannot judge, and the session is told so
/// ONCE per state; the next quiet prompt says nothing again.
#[test]
fn a_session_without_a_usage_source_is_told_once_then_its_prompts_are_quiet() {
    let e = Env::new("ups-nosource");
    let map = e.map("UserPromptSubmit", &["limit-conserve-inject", "auto-handover"], "echo NODE-{id}");
    let tr = e.transcript(50_000);
    let off = [WINDOW, ("CLAUDE_PLUGIN_OPTION_CONTEXT_VERIFY_FIRST_TURN", "false"), ("CLAUDE_PLUGIN_OPTION_CONTEXT_TASK_TRACKER", "false")];
    let (code, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &off);
    assert!(code == 0 && out.contains("usage-source") && out.contains("no_source_file") && !out.contains("NODE-"), "{out:?}");
    let (code, out, err) = e.run("UserPromptSubmit", &map, &prompt(&tr), &off);
    assert_eq!((code, out.as_str(), err.as_str()), (0, QUIET_PROMPT, ""), "the notice repeated");
}

/// Regression for the empty-context rule of `dispatch::combine` (a quiet hook adds no joiner): on a UserPromptSubmit turn every
/// check that answers natively (the context-budget gates print an empty context when quiet, the limit-conservation line and the
/// handover fire print text, the idle-agent sweep and the others print nothing) is combined into ONE context with no stray newline,
/// whichever of them speak (two speakers are joined by one blank line, a quiet one adds none). The per-turn verify-first reminder is gone (#958), so the speakers are varied by the context size and the
/// conservation switch instead of by a rotating reminder line.
#[test]
fn a_quiet_prompt_has_no_stray_newlines_whichever_checks_answer_natively() {
    let e = Env::new("ups-newlines");
    let map = e.map("UserPromptSubmit", &[], "true");
    let mut lines = std::collections::BTreeSet::new();
    let mut spoke = 0;
    for (i, (tokens, conserve)) in
        [(50_000u64, "off"), (50_000, "on"), (170_000, "off"), (170_000, "on"), (180_000, "off"), (180_000, "on")].into_iter().enumerate()
    {
        let tr = e.transcript(tokens);
        let p = serde_json::json!({"session_id": format!("nl{i}"), "hook_event_name": "UserPromptSubmit", "prompt": format!("p{i}"), "cwd": "/tmp", "transcript_path": tr}).to_string();
        let (code, out, err) =
            e.run("UserPromptSubmit", &map, &p, &[WINDOW, ("ANTIHALL_LIMIT_CONSERVE", conserve), ("CLAUDE_PLUGIN_OPTION_CONTEXT_TASK_TRACKER", "false")]);
        assert_eq!((code, err.as_str()), (0, ""), "case {i}: {out:?}");
        if out.is_empty() {
            continue; // every check was quiet: no output at all, never a bare joiner
        }
        spoke += 1;
        let v: serde_json::Value = serde_json::from_str(out.trim_end()).unwrap_or_else(|_| panic!("case {i}: not JSON: {out:?}"));
        let ctx = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or_else(|| panic!("case {i}: no context: {out:?}"));
        // two speaking checks are joined by one blank line; a quiet one adds no joiner (no run of 3 newlines, no leading or trailing one)
        assert!(!ctx.contains("\n\n\n") && ctx == ctx.trim(), "case {i}: stray newline in {ctx:?}");
        assert_eq!(out.matches('\n').count(), 1, "case {i}: one JSON line, got {out:?}");
        lines.insert(ctx.to_string());
    }
    assert!(spoke >= 3 && lines.len() > 1, "the cases must reach more than one native answer: {spoke} spoke, {lines:?}");
}

#[test]
fn a_prompt_fire_and_the_post_handover_gate_are_answered_by_the_scripts() {
    let e = Env::new("ups-defer");
    let loud = ["limit-conserve-inject", "auto-handover"];
    let map = e.map("UserPromptSubmit", &loud, "echo NODE-{id}");
    let tr = e.transcript(180_000); // 90 percent: the fire directive
    let (code, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[WINDOW]);
    assert_eq!(code, 0);
    assert!(!out.contains("NODE-") && out.contains("handover: context is at ~90%"), "{out:?}");
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[WINDOW, ("ANTIHALL_LIMIT_CONSERVE", "on")]);
    assert!(!out.contains("NODE-") && out.contains("limit conservation is active (manual-on)"), "{out:?}");
    // the post-handover gate on a prompt with text (it asks Jev without waiting, as Node does) is answered by the script too
    std::fs::create_dir_all(e.dir.join("home/.anti-hall/auto-handover")).unwrap();
    std::fs::write(e.dir.join("home/.anti-hall/auto-handover/e2e.json"), r#"{"fired":true,"firedPct":85,"lastNagPct":89,"handoverPct":80}"#).unwrap();
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[WINDOW]);
    assert!(!out.contains("NODE-") && out.contains("new work exceeds the post-handover budget"), "{out:?}");
}

#[test]
fn a_quiet_stop_a_stop_fire_and_a_relative_transcript_are_answered_by_the_engine() {
    let e = Env::new("stop");
    let loud = ["auto-handover-pause-nag", "compact-advice-guard"];
    let map = e.map("Stop", &loud, "echo NODEBLOCK-{id} >&2; exit 2");
    let quiet = e.transcript(50_000);
    let (code, out, err) = e.run("Stop", &map, &stop(&quiet), &[WINDOW]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""), "nothing to nag about, no compact recommendation");
    let high = e.transcript(180_000);
    let (_, out, err) = e.run("Stop", &map, &stop(&high), &[WINDOW]);
    assert!(!err.contains("NODEBLOCK-") && format!("{out}{err}").contains("handover: context is at ~90%"), "{out:?} {err:?}");
    // a relative transcript path is opened from the hook's directory (the payload cwd, /tmp, holds no such file): answered natively
    let (code, _, err) = e.run("Stop", &map, &stop("tr.jsonl"), &[WINDOW]);
    assert_eq!(code, 0, "{err:?}");
    assert!(!err.contains("NODEBLOCK-"), "{err:?}");
}

/// #68 C2: what the engine cannot reproduce exactly (a file over the read cap, a line only V8 parses) says nothing this call
/// (counted `native_unable`; there is no Node to answer). A usage cache over the read cap means no conservation notice (dropped on
/// purpose); the pause nag and the Stop fire are decided natively from the big files.
const BIG: usize = 4_300_000; // over script.read_max_bytes
fn deep(d: usize) -> String {
    format!("{}{}", "[".repeat(d), "]".repeat(d))
}
fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()
}

#[test]
fn a_usage_cache_or_claude_json_over_the_read_cap_says_nothing() {
    let e = Env::new("lc-big");
    let map = e.map("UserPromptSubmit", &["limit-conserve-inject"], "echo NODE-{id}");
    let tr = e.transcript(50_000);
    let cache = e.dir.join("home/.claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    let fresh = serde_json::json!({"timestamp": now_ms() as u64, "data": {"fiveHourPercent": 99, "weeklyPercent": 1, "sonnetWeeklyPercent": 1}});
    let mut big = fresh.clone();
    big["pad"] = "x".repeat(BIG).into();
    std::fs::write(&cache, big.to_string()).unwrap();
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[WINDOW]);
    assert!(!out.contains("NODE-") && !out.contains("limit conservation is active"), "a cache over the read cap: no conservation: {out:?}");
    // a small cache over the threshold, answered natively; then ~/.claude.json over the cap: the account is assumed unchanged
    std::fs::write(&cache, fresh.to_string()).unwrap();
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[WINDOW]);
    assert!(!out.contains("NODE-") && out.contains("limit conservation is active (5h)"), "{out:?}");
    // a fresh state (the same line is not repeated within a session): ~/.claude.json over the cap changes nothing, the notice stays
    let e = Env::new("lc-bigjson");
    let map = e.map("UserPromptSubmit", &["limit-conserve-inject"], "echo NODE-{id}");
    let tr = e.transcript(50_000);
    let cache = e.dir.join("home/.claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json");
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, fresh.to_string()).unwrap();
    std::fs::write(e.dir.join("home/.claude.json"), serde_json::json!({"userID": "u2", "pad": "x".repeat(BIG)}).to_string()).unwrap();
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[WINDOW]);
    assert!(!out.contains("NODE-") && out.contains("limit conservation is active (5h)"), "{out:?}");
}

#[test]
fn a_big_spawn_log_or_a_deep_task_line_still_fires_the_pause_nag_natively() {
    let e = Env::new("pn-big");
    let map = e.map("Stop", &["auto-handover-pause-nag"], "echo NODEBLOCK-{id} >&2; exit 2");
    let latch = e.dir.join("home/.anti-hall/auto-handover/e2e.json");
    std::fs::create_dir_all(latch.parent().unwrap()).unwrap();
    let armed = r#"{"fired":true,"firedPct":86,"lastNagPct":89,"lastNagAt":0}"#;
    let high = e.transcript(180_000); // 90 percent, nag due (quiet time elapsed)
    let log = e.dir.join("home/.anti-hall/agent-spawns.log");
    std::fs::write(&log, "0 old\n".repeat(BIG / 6)).unwrap();
    std::fs::write(&latch, armed).unwrap();
    let (code, out, err) = e.run("Stop", &map, &stop(&high), &[WINDOW]);
    assert!(code == 0 && !err.contains("NODEBLOCK-") && out.contains(r#""decision":"block""#) && out.contains("good stopping point"), "{out:?} {err:?}");
    // a small log: the same answer (the nag fires again from the re-armed latch)
    std::fs::write(&log, "0 old\n").unwrap();
    std::fs::write(&latch, armed).unwrap();
    let (_, out, err) = e.run("Stop", &map, &stop(&high), &[WINDOW]);
    assert!(!err.contains("NODEBLOCK-") && format!("{out}{err}").contains("good stopping point"), "{out:?} {err:?}");
    // a task line only V8 parses: deferred
    std::fs::write(&latch, armed).unwrap();
    let usage = std::fs::read_to_string(&high).unwrap();
    std::fs::write(&high, format!("{{\"type\":\"assistant\",\"name\":\"TodoWrite\",\"x\":{}}}\n{usage}", deep(100_000))).unwrap();
    let (code, out, err) = e.run("Stop", &map, &stop(&high), &[WINDOW]);
    assert!(code == 0 && !err.contains("NODEBLOCK-") && out.contains(r#""decision":"block""#) && out.contains("good stopping point"), "{out:?} {err:?}");
}

#[test]
fn a_handover_over_the_read_cap_still_fires_the_stop_fire_natively() {
    let e = Env::new("pn-hbig");
    let map = e.map("Stop", &["auto-handover-pause-nag"], "echo NODEBLOCK-{id} >&2; exit 2");
    let date = String::from_utf8(Command::new("date").arg("+%Y-%m-%d").output().unwrap().stdout).unwrap().trim().to_string();
    let proj = e.dir.join("proj");
    let hdir = proj.join(format!(".anti-hall/handovers/{date}/e2e"));
    std::fs::create_dir_all(&hdir).unwrap();
    std::fs::write(hdir.join("HANDOVER.md"), format!("# H\n## Open items\nnone\n## Pad\n{}\n", "x".repeat(BIG))).unwrap();
    let high = e.transcript(180_000);
    let p = serde_json::json!({"session_id":"e2e","hook_event_name":"Stop","stop_hook_active":false,"cwd":proj,"transcript_path":high}).to_string();
    let (code, out, err) = e.run("Stop", &map, &p, &[WINDOW]);
    assert!(
        code == 0 && !err.contains("NODEBLOCK-") && out.contains(r#""decision":"block""#) && out.contains("Do instead: follow the saved instructions."),
        "{out:?} {err:?}"
    );
}

/// #709 (context size is the last `message` iteration, not the summed top-level usage). One assistant message that holds an advisor
/// call reports the SUM of its main-model iterations at the top level (769K here, real context 385K); with `autoHandover.maxTokens`
/// at 500K the handover fired at about 386K. A real crossing (a single 510K iteration) must still fire, on a prompt and on a stop.
const BIG_WINDOW: (&str, &str) = ("ANTIHALL_CONTEXT_WINDOW_TOKENS", "1000000"); // 77% of it is under the 85% line: only the token ceiling can fire
/// The 500K ceiling this case was written against (the shipped default has since moved, #1345): set it, so the case keeps its numbers.
const CEILING_500K: (&str, &str) = ("ANTIHALL_AUTO_HANDOVER_MAX_TOKENS", "500000");

#[test]
fn an_advisor_iteration_does_not_inflate_the_context_size_but_a_real_crossing_still_fires() {
    let e = Env::new("iterations");
    let stop_map = e.map("Stop", &["auto-handover-pause-nag"], "echo NODEBLOCK-{id} >&2; exit 2");
    let ups_map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
    // [message 384K, advisor_message 386K, message 385K]: the top-level sum is 769K, the context is 385K
    let summed = e.transcript_iters(769_000, &[("message", 384_000), ("advisor_message", 386_000), ("message", 385_000)]);
    let (code, out, err) = e.run("Stop", &stop_map, &stop(&summed), &[BIG_WINDOW, CEILING_500K]);
    assert!(code == 0 && !format!("{out}{err}").contains("handover:"), "no fire at 385K of a 500K ceiling: {out:?} {err:?}");
    // the prompt fire goes by percent: a 600K window puts 385K at 64% (no fire) and 769K at 128% (the old fire), 510K at 85%
    let ups_window = ("ANTIHALL_CONTEXT_WINDOW_TOKENS", "600000");
    let (_, out, _) = e.run("UserPromptSubmit", &ups_map, &prompt(&summed), &[ups_window, CEILING_500K]);
    assert!(!out.contains("handover:"), "no fire on a prompt either: {out:?}");
    // a single 510K iteration crosses the ceiling for real
    let real = e.transcript_iters(510_000, &[("message", 510_000)]);
    let (_, out, err) = e.run("Stop", &stop_map, &stop(&real), &[BIG_WINDOW, CEILING_500K]);
    assert!(format!("{out}{err}").contains("handover:"), "a real 510K crossing fires on a stop: {out:?} {err:?}");
    let (_, out, _) = e.run("UserPromptSubmit", &ups_map, &prompt(&real), &[ups_window, CEILING_500K]);
    assert!(out.contains("handover:"), "a real 510K crossing fires on a prompt: {out:?}");
    // a transcript with no iterations array reads the top-level fields, as before (a new session: the pause nag latches per session)
    let e = Env::new("iterations-flat");
    let stop_map = e.map("Stop", &["auto-handover-pause-nag"], "echo NODEBLOCK-{id} >&2; exit 2");
    let flat = e.transcript(510_000);
    let (_, out, err) = e.run("Stop", &stop_map, &stop(&flat), &[BIG_WINDOW]);
    assert!(format!("{out}{err}").contains("handover:"), "the flat shape still fires: {out:?} {err:?}");
    // Codex: total_token_usage is the session's CUMULATIVE billing total (420M against a 237.5K window in a real rollout), last_token_usage
    // is the last request. The context is the last one.
    let codex = |last: u64| {
        let line = serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":420_000_000u64},"last_token_usage":{"total_tokens":last},"model_context_window":237_500}}});
        let p = e.dir.join("rollout.jsonl");
        std::fs::write(&p, format!("{line}\n")).unwrap();
        p.to_string_lossy().to_string()
    };
    let (code, out, err) = e.run("Stop", &stop_map, &stop(&codex(182_276)), &[]);
    assert!(code == 0 && !format!("{out}{err}").contains("handover:"), "182K of 237.5K is 77%, under the 85% line: {out:?} {err:?}");
    let (_, out, err) = e.run("Stop", &stop_map, &stop(&codex(210_000)), &[]);
    assert!(format!("{out}{err}").contains("handover:"), "210K of 237.5K is 88%: {out:?} {err:?}");
}

/// GH #894: the post-handover new-work gate repeated the same directive on every prompt. It is sent when its state changes (the
/// handover point or the context band) and again only after guards.handoverGateOnChangeRepeatS; off restores every prompt.
#[test]
fn the_post_handover_gate_is_sent_on_a_state_change_not_on_every_prompt() {
    let gate = "new work exceeds the post-handover budget";
    for (name, extra, second) in [("gate-on", None, false), ("gate-off", Some(("ANTIHALL_HANDOVER_GATE_ON_CHANGE", "false")), true)] {
        let e = Env::new(name);
        let map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
        let tr = e.transcript(180_000); // 90 percent
        std::fs::create_dir_all(e.dir.join("home/.anti-hall/auto-handover")).unwrap();
        std::fs::write(e.dir.join("home/.anti-hall/auto-handover/e2e.json"), r#"{"fired":true,"firedPct":85,"lastNagPct":89,"handoverPct":80}"#).unwrap();
        let mut env = vec![WINDOW];
        env.extend(extra);
        let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &env);
        assert!(out.contains(gate), "{name}: the first armed prompt gets the gate: {out:?}");
        let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &env);
        assert_eq!(out.contains(gate), second, "{name}: the same state on the next prompt: {out:?}");
        if !second {
            // the context grows into the next band (autoHandover.nagStepPct, 5 points): the gate speaks again
            let tr = e.transcript(191_000); // 95.5 percent
            let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &env);
            assert!(out.contains(gate), "{name}: a new band is a state change: {out:?}");
        }
    }
}

/// GH #884 item 4: a DevSwarm workspace grew from 74K to 284K with no handover (on a 1M window the percent line is far away and the
/// main token ceiling is 500K). A workspace session past autoHandover.workspaceMaxTokens (150K) is ordered to finish its PR and
/// continue in a fresh session; a main session at the same size is not.
#[test]
fn a_workspace_past_its_context_ceiling_is_ordered_to_finish_and_a_main_session_is_not() {
    let e = Env::new("ws-ceiling");
    let map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
    let tr = e.transcript(160_000); // 16 percent of the 1M window
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[BIG_WINDOW]);
    assert!(!out.contains("handover:"), "a main session at 160K of 1M: nothing: {out:?}");
    let e = Env::new("ws-ceiling-child");
    let map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
    let tr = e.transcript(160_000);
    let child = ("DEVSWARM_SOURCE_BRANCH", "main");
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[BIG_WINDOW, child]);
    assert!(!out.contains("NODE-") && out.contains("over its 150K ceiling") && out.contains("finish this workspace"), "{out:?}");
    // once per session: the next prompt does not repeat the order
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[BIG_WINDOW, child]);
    assert!(!out.contains("150K ceiling"), "fires once: {out:?}");
    // the ceiling is a setting: 0 switches it off
    let e = Env::new("ws-ceiling-off");
    let map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
    let tr = e.transcript(160_000);
    let (_, out, _) = e.run("UserPromptSubmit", &map, &prompt(&tr), &[BIG_WINDOW, child, ("ANTIHALL_AUTO_HANDOVER_WORKSPACE_MAX_TOKENS", "0")]);
    assert!(!out.contains("handover:"), "ceiling off: {out:?}");
}

// ---- GH #1310: the hook writer keeps the context reading current without the statusline ----

fn pct_file(e: &Env) -> PathBuf {
    e.dir.join("home/.anti-hall/context-pct/e2e.json")
}

fn read_pct(e: &Env) -> Option<serde_json::Value> {
    std::fs::read_to_string(pct_file(e)).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn write_pct(e: &Env, v: serde_json::Value) {
    std::fs::create_dir_all(pct_file(e).parent().unwrap()).unwrap();
    std::fs::write(pct_file(e), v.to_string()).unwrap();
}

fn post_tool(tr: &str) -> String {
    serde_json::json!({"session_id":"e2e","hook_event_name":"PostToolUse","tool_name":"Read","tool_input":{},"tool_response":{},"cwd":"/tmp","transcript_path":tr}).to_string()
}

fn ms_ago(ms: u128) -> u128 {
    now_ms() - ms
}

/// A fake transcript gives the expected percent on each of the three events, with the writer's source marker and window flags.
#[test]
fn the_hook_writer_stores_the_transcript_estimate_on_every_event() {
    for (event, payload) in [("UserPromptSubmit", prompt as fn(&str) -> String), ("Stop", stop), ("PostToolUse", post_tool)] {
        let e = Env::new(&format!("pctw-{event}"));
        let map = e.map(event, &[], "true");
        let tr = e.transcript(100_000);
        let (code, out, err) = e.run(event, &map, &payload(&tr), &[WINDOW]);
        assert_eq!(code, 0, "{event}: {out:?} {err:?}");
        let v = read_pct(&e).unwrap_or_else(|| panic!("{event}: no reading written: {out:?} {err:?}"));
        assert!((v["pct"].as_f64().unwrap() - 50.0).abs() < 1e-9, "{event}: {v}");
        assert_eq!((v["usedTokens"].as_u64(), v["maxTokens"].as_u64()), (Some(100_000), Some(200_000)), "{event}: {v}");
        assert_eq!((v["source"].as_str(), v["windowKnown"].as_bool(), v["windowLabel"].as_str()), (Some("hook"), Some(true), Some("env")), "{event}: {v}");
    }
}

/// A Codex rollout carries its own window, so the same writer covers Codex: the last request's tokens over the model's window.
#[test]
fn the_hook_writer_reads_a_codex_rollout() {
    let e = Env::new("pctw-codex");
    let map = e.map("Stop", &[], "true");
    let line = serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":9_000_000u64},"last_token_usage":{"total_tokens":50_000},"model_context_window":200_000}}});
    let p = e.dir.join("rollout-x.jsonl");
    std::fs::write(&p, format!("{line}\n")).unwrap();
    e.run("Stop", &map, &stop(&p.to_string_lossy()), &[]);
    let v = read_pct(&e).expect("a reading");
    assert!((v["pct"].as_f64().unwrap() - 25.0).abs() < 1e-9, "{v}");
    assert_eq!(v["source"].as_str(), Some("hook"));
}

/// The statusline reading is exact: a fresh one is left untouched, byte for byte.
#[test]
fn a_fresh_statusline_reading_is_not_overwritten() {
    let e = Env::new("pctw-fresh");
    let map = e.map("PostToolUse", &[], "true");
    write_pct(&e, serde_json::json!({"pct": 12.0, "usedTokens": 120_000, "maxTokens": 1_000_000, "ts": ms_ago(60_000)}));
    let before = std::fs::read(pct_file(&e)).unwrap();
    e.run("PostToolUse", &map, &post_tool(&e.transcript(180_000)), &[]);
    assert_eq!(std::fs::read(pct_file(&e)).unwrap(), before);
}

/// A stale statusline reading is replaced, and the exact window it stated stays the session's window (a 1M session is not shrunk to 200k).
#[test]
fn a_stale_statusline_reading_is_replaced_and_keeps_its_window() {
    let e = Env::new("pctw-stale");
    let map = e.map("PostToolUse", &[], "true");
    write_pct(&e, serde_json::json!({"pct": 12.0, "usedTokens": 120_000, "maxTokens": 1_000_000, "ts": ms_ago(1_200_000)}));
    e.run("PostToolUse", &map, &post_tool(&e.transcript(250_000)), &[]);
    let v = read_pct(&e).unwrap();
    assert!((v["pct"].as_f64().unwrap() - 25.0).abs() < 1e-9, "{v}");
    assert_eq!((v["source"].as_str(), v["maxTokens"].as_u64(), v["windowLabel"].as_str()), (Some("hook"), Some(1_000_000), Some("sticky")), "{v}");
    // a later pass, past the throttle, still uses that window
    let mut again = v.clone();
    again["ts"] = serde_json::json!(ms_ago(60_000));
    write_pct(&e, again);
    e.run("PostToolUse", &map, &post_tool(&e.transcript(300_000)), &[]);
    let v = read_pct(&e).unwrap();
    assert!((v["pct"].as_f64().unwrap() - 30.0).abs() < 1e-9, "{v}");
}

/// At most one write per interval and session: inside it the file is not even rewritten; past it the figure follows the transcript.
#[test]
fn the_hook_writer_is_throttled_per_session() {
    let e = Env::new("pctw-throttle");
    let map = e.map("PostToolUse", &[], "true");
    e.run("PostToolUse", &map, &post_tool(&e.transcript(100_000)), &[WINDOW]);
    let first = read_pct(&e).unwrap();
    e.run("PostToolUse", &map, &post_tool(&e.transcript(150_000)), &[WINDOW]);
    assert_eq!(read_pct(&e).unwrap(), first, "inside the interval nothing is written");
    let mut aged = first.clone();
    aged["ts"] = serde_json::json!(ms_ago(60_000));
    write_pct(&e, aged);
    e.run("PostToolUse", &map, &post_tool(&e.transcript(150_000)), &[WINDOW]);
    let v = read_pct(&e).unwrap();
    assert!((v["pct"].as_f64().unwrap() - 75.0).abs() < 1e-9, "{v}");
}

/// The guess the writer stores for a session of unknown window (200k) is never taken as that session's stated window: past 200k tokens
/// the session is inferred to hold 1M, as before, instead of sticking at 200k and clamping at 100 percent.
#[test]
fn a_hook_written_default_window_never_becomes_a_stored_window() {
    let e = Env::new("pctw-trap");
    let map = e.map("PostToolUse", &[], "true");
    e.run("PostToolUse", &map, &post_tool(&e.transcript(100_000)), &[]);
    let first = read_pct(&e).unwrap();
    // an unknown window stores no percent (a 1M session at 100k would read 50 of a 200k guess), but keeps the tokens and says it is a guess
    assert_eq!(
        (first["pct"].is_null(), first["usedTokens"].as_u64(), first["maxTokens"].is_null(), first["windowKnown"].as_bool(), first["windowLabel"].as_str()),
        (true, Some(100_000), true, Some(false), Some("default")),
        "{first}"
    );
    let mut aged = first.clone();
    aged["ts"] = serde_json::json!(ms_ago(60_000));
    write_pct(&e, aged);
    e.run("PostToolUse", &map, &post_tool(&e.transcript(250_000)), &[]);
    let v = read_pct(&e).unwrap();
    assert_eq!((v["maxTokens"].as_u64(), v["windowLabel"].as_str()), (Some(1_000_000), Some("inferred-1m")), "{v}");
    assert!((v["pct"].as_f64().unwrap() - 25.0).abs() < 1e-9, "{v}");
}

/// autoHandover.contextPctFromHooks = false: no reading is written.
#[test]
fn the_hook_writer_can_be_switched_off() {
    let e = Env::new("pctw-off");
    std::fs::write(e.dir.join("home/.anti-hall/settings.json"), r#"{"autoHandover":{"pct":85,"contextPctFromHooks":false}}"#).unwrap();
    let map = e.map("PostToolUse", &[], "true");
    e.run("PostToolUse", &map, &post_tool(&e.transcript(100_000)), &[WINDOW]);
    assert!(read_pct(&e).is_none());
}

/// The statusline writer replaces a hook reading at once (the hook record never throttles it), and its record carries no hook marker.
#[test]
fn the_statusline_writer_replaces_a_hook_reading_at_once() {
    let e = Env::new("pctw-sl");
    write_pct(
        &e,
        serde_json::json!({"pct": 50.0, "usedTokens": 100_000, "maxTokens": 200_000, "ts": now_ms(), "source": "hook", "windowKnown": true, "windowLabel": "env"}),
    );
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.arg("statusline")
        .env("HOME", e.dir.join("home"))
        .env("AH_ENGINE_DIR", e.dir.join("state"))
        .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
        .current_dir(&e.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    let input = serde_json::json!({"session_id":"e2e","context_window":{"used_percentage":50.5,"used_tokens":505_000,"max_tokens":1_000_000}}).to_string();
    ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    assert!(out.status.success(), "the statusline child failed ({:?}): {}", out.status.code(), String::from_utf8_lossy(&out.stderr));
    let v = read_pct(&e).unwrap();
    assert_eq!((v["pct"].as_f64(), v["maxTokens"].as_u64(), v.get("source")), (Some(50.5), Some(1_000_000), None), "{v}");
}

fn run_post_tool(e: &Env, payload: &str, extra: &[(&str, &str)]) {
    let map = e.map("PostToolUse", &[], "true");
    let (code, out, err) = e.run("PostToolUse", &map, payload, extra);
    assert_eq!(code, 0, "{out:?} {err:?}");
}

/// A subagent's payload (it carries `agent_id`) is not the main session's turn: nothing is written.
#[test]
fn a_subagent_payload_writes_no_reading() {
    let e = Env::new("pctw-agent");
    let mut v: serde_json::Value = serde_json::from_str(&post_tool(&e.transcript(100_000))).unwrap();
    v["agent_id"] = serde_json::json!("sub-1");
    run_post_tool(&e, &v.to_string(), &[WINDOW]);
    assert!(read_pct(&e).is_none());
}

/// The judge child's environment turns every hook into a no-op, this writer included.
#[test]
fn the_judge_child_environment_writes_no_reading() {
    let e = Env::new("pctw-judge");
    run_post_tool(&e, &post_tool(&e.transcript(100_000)), &[WINDOW, ("ANTIHALL_JUDGE_CHILD", "1")]);
    assert!(read_pct(&e).is_none());
}

/// The newest usage row belongs to a sidechain (a subagent's own context): the figure stored is the earlier main-chain one.
#[test]
fn a_newer_sidechain_usage_row_is_not_the_stored_figure() {
    let e = Env::new("pctw-side");
    let main = serde_json::json!({"type":"assistant","message":{"usage":{"input_tokens":10,"cache_creation_input_tokens":99_990,"cache_read_input_tokens":0},"content":[{"type":"text","text":"x"}]}});
    let side = serde_json::json!({"type":"assistant","isSidechain":true,"message":{"usage":{"input_tokens":10,"cache_creation_input_tokens":179_990,"cache_read_input_tokens":0},"content":[{"type":"text","text":"x"}]}});
    let p = e.dir.join("tr.jsonl");
    std::fs::write(&p, format!("{main}\n{side}\n")).unwrap();
    run_post_tool(&e, &post_tool(&p.to_string_lossy()), &[WINDOW]);
    let v = read_pct(&e).expect("a reading");
    assert_eq!((v["usedTokens"].as_u64(), v["pct"].as_f64()), (Some(100_000), Some(50.0)), "{v}");
}

/// After a compaction the stored figure is dropped (the transcript's newest usage is still the pre-compact one), and nothing republishes it
/// until the throttle allows a fresh estimate.
#[test]
fn a_compaction_drops_the_stored_figure() {
    let e = Env::new("pctw-compact");
    run_post_tool(&e, &post_tool(&e.transcript(100_000)), &[WINDOW]);
    assert!((read_pct(&e).unwrap()["pct"].as_f64().unwrap() - 50.0).abs() < 1e-9);
    let map = e.map("PostCompact", &[], "true");
    let payload = serde_json::json!({"session_id":"e2e","hook_event_name":"PostCompact","trigger":"auto","cwd":"/tmp","transcript_path":e.transcript(100_000)})
        .to_string();
    let (code, out, err) = e.run("PostCompact", &map, &payload, &[WINDOW]);
    assert_eq!(code, 0, "{out:?} {err:?}");
    let v = read_pct(&e).unwrap();
    assert!(v["pct"].is_null() && v["usedTokens"].is_null(), "{v}");
    assert_eq!(v["source"].as_str(), Some("hook"), "{v}");
    // the next turn inside the throttle does not bring the pre-compact figure back
    run_post_tool(&e, &post_tool(&e.transcript(100_000)), &[WINDOW]);
    assert!(read_pct(&e).unwrap()["pct"].is_null());
}

/// No figure yet (a transcript without a usage row): a marker with no percent is written, so the throttle covers the next try too.
#[test]
fn no_estimate_still_writes_a_throttle_marker() {
    let e = Env::new("pctw-marker");
    let p = e.dir.join("empty.jsonl");
    std::fs::write(&p, "{\"type\":\"user\"}\n").unwrap();
    run_post_tool(&e, &post_tool(&p.to_string_lossy()), &[WINDOW]);
    let first = read_pct(&e).expect("a marker");
    assert!(first["pct"].is_null() && first["ts"].is_number(), "{first}");
    // inside the interval the real transcript is not even read: the marker stands
    run_post_tool(&e, &post_tool(&e.transcript(100_000)), &[WINDOW]);
    assert_eq!(read_pct(&e).unwrap(), first);
}

/// A Codex row with only the cumulative `total_token_usage` (no last request) is skipped, never read as the context.
#[test]
fn a_codex_row_without_a_last_request_is_skipped() {
    let e = Env::new("pctw-codex-total");
    let map = e.map("Stop", &[], "true");
    let line = serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":9_000_000u64},"model_context_window":200_000}}});
    let p = e.dir.join("rollout-y.jsonl");
    std::fs::write(&p, format!("{line}\n")).unwrap();
    e.run("Stop", &map, &stop(&p.to_string_lossy()), &[]);
    let v = read_pct(&e).expect("a marker");
    assert!(v["pct"].is_null(), "{v}");
}

// ---- the post-handover budgets follow the compaction point (CLAUDE_CODE_AUTO_COMPACT_WINDOW) ----

/// Run one prompt past a saved handover (`handoverPct`) at `tokens` of context and return the context the hook added.
fn armed_gate(name: &str, window: (&str, &str), handover_pct: u32, tokens: u64, extra: &[(&str, &str)]) -> String {
    let e = Env::new(name);
    let map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
    let tr = e.transcript(tokens);
    std::fs::create_dir_all(e.dir.join("home/.anti-hall/auto-handover")).unwrap();
    std::fs::write(
        e.dir.join("home/.anti-hall/auto-handover/e2e.json"),
        format!(r#"{{"fired":true,"firedPct":{handover_pct},"lastNagPct":{handover_pct},"handoverPct":{handover_pct}}}"#),
    )
    .unwrap();
    let mut env = vec![window];
    env.extend(extra);
    e.run("UserPromptSubmit", &map, &prompt(&tr), &env).1
}

const BACKSTOP: &str = "past the post-handover budget";
const COMPACT_300K: (&str, &str) = ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "300000");

/// A 1M model with CLAUDE_CODE_AUTO_COMPACT_WINDOW=300000: the host compacts at window minus its reserve (ctxbudget.compact_reserve_tokens,
/// 32500: measured median 267630), NOT at 300000 or at 98% of it. The handover fired at 250000 (25%); the budget (5 points of the 267.5K
/// point = about 13K) puts the backstop 3% before the compaction, at 259475. Before the fix the point was 300000 and the backstop 285000.
#[test]
fn a_1m_model_with_a_300k_compact_window_backstops_before_the_real_compaction() {
    let out = armed_gate("cw-1m-300k", BIG_WINDOW, 25, 262_000, &[COMPACT_300K]);
    assert!(out.contains(BACKSTOP), "262K is past the backstop of a window that compacts at 267.5K: {out:?}");
    assert!(out.contains("~5% of the 268K compact window (~13K tokens)"), "the budget is stated against the real compaction point: {out:?}");
    let out = armed_gate("cw-1m-300k-early", BIG_WINDOW, 25, 255_000, &[COMPACT_300K]);
    assert!(!out.contains(BACKSTOP), "255K is inside the budget: {out:?}");
}

/// CLAUDE_AUTOCOMPACT_PCT_OVERRIDE only counts when it gives a LOWER point: 98 of 300000 is 294000 (above the real 267.5K), 50 is 150000.
#[test]
fn the_percent_override_counts_only_when_it_gives_a_lower_point() {
    let out = armed_gate("cw-ovr-98", BIG_WINDOW, 25, 262_000, &[COMPACT_300K, ("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", "98")]);
    assert!(out.contains("268K compact window"), "98% (294K) is above window minus reserve: {out:?}");
    let out = armed_gate("cw-ovr-50", BIG_WINDOW, 10, 150_000, &[COMPACT_300K, ("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", "50")]);
    assert!(out.contains("150K compact window"), "50% (150K) is lower: {out:?}");
}

/// A 200k model with the window variable set: the reserve applies to the clamped window too (compaction at 167.5K); without the variable
/// nothing changes (the compaction point is unknown).
#[test]
fn a_200k_model_keeps_its_budgets_without_a_compact_window_and_follows_the_reserve_with_one() {
    let out = armed_gate("cw-200k-none", WINDOW, 90, 192_000, &[]); // 96%: past 90 + 5
    assert!(out.contains(BACKSTOP) && out.contains("~5% of the context window (~10K tokens)"), "{out:?}");
    let out = armed_gate("cw-200k-before", WINDOW, 90, 188_000, &[]); // 94%: inside the budget
    assert!(!out.contains(BACKSTOP), "{out:?}");
    // handover at 75%: the backstop is 75 + 5 points of the 167.5K point (4.2 points of the model window) = 79.2%
    let out = armed_gate("cw-200k-env", WINDOW, 75, 155_000, &[COMPACT_300K]); // 77.5%
    assert!(!out.contains(BACKSTOP), "{out:?}");
    let out = armed_gate("cw-200k-env-late", WINDOW, 75, 162_000, &[COMPACT_300K]); // 81%
    assert!(out.contains(BACKSTOP) && out.contains("~5% of the 168K compact window (~8K tokens)"), "{out:?}");
}

/// The token trigger follows the compaction point: with autoHandover.maxTokens 0 it is the point minus the gap (267.5K - 45K = 222.5K),
/// and an absolute setting above that (the 285K a user saved) is cut to it, with ONE notice per session. Nothing edits the saved value.
#[test]
fn the_token_trigger_sits_a_gap_below_the_compaction_point_and_clamps_a_higher_setting() {
    let fire = |name: &str, tokens: u64, setting: &str| {
        let e = Env::new(name);
        let map = e.map("UserPromptSubmit", &["auto-handover"], "echo NODE-{id}");
        let tr = e.transcript(tokens);
        let out = e.run("UserPromptSubmit", &map, &prompt(&tr), &[BIG_WINDOW, COMPACT_300K, ("ANTIHALL_AUTO_HANDOVER_MAX_TOKENS", setting)]).1;
        let again = e.run("UserPromptSubmit", &map, &prompt(&tr), &[BIG_WINDOW, COMPACT_300K, ("ANTIHALL_AUTO_HANDOVER_MAX_TOKENS", setting)]).1;
        (out, again)
    };
    let ceiling = "past your autoHandover.maxTokens ceiling";
    let derived = "at this session's handover point";
    // 0 and the shipped default 270000 are derived triggers with no notice (the default is not the owner's choice); 285000 is a saved value cut to it
    for setting in ["0", "270000", "285000"] {
        let (under, _) = fire(&format!("gap-under-{setting}"), 215_000, setting);
        assert!(!under.contains(derived), "215K is under the 222.5K trigger (setting {setting}): {under:?}");
        let (over, again) = fire(&format!("gap-over-{setting}"), 230_000, setting);
        assert!(over.contains(derived) && over.contains("223K") && !over.contains(ceiling), "230K crosses the 222.5K trigger (setting {setting}): {over:?}");
        assert_eq!(over.contains("is above the handover point"), setting == "285000", "the notice names a saved, cut setting only: {over:?}");
        assert!(!over.contains("Lower the setting"), "{over:?}");
        assert!(!again.contains("is above the handover point"), "the notice comes once per session: {again:?}");
    }
    // a setting already below the point is the owner's ceiling: its own text, no notice
    let (out, _) = fire("gap-lower", 230_000, "200000");
    assert!(out.contains(ceiling) && !out.contains(derived) && !out.contains("is above the handover point"), "{out:?}");
}

/// The compact window unknown: the 1M model keeps the old numbers (backstop at 32%, a 50K budget); and Codex ignores the variable.
#[test]
fn an_unknown_compact_window_keeps_the_old_budgets() {
    let out = armed_gate("cw-1m-none", BIG_WINDOW, 27, 290_000, &[]);
    assert!(!out.contains(BACKSTOP), "29% is inside 27% + 5%: {out:?}");
    assert!(out.contains("~5% of the context window (~50K tokens)"), "{out:?}");
    let out = armed_gate("cw-1m-none-late", BIG_WINDOW, 27, 330_000, &[]);
    assert!(out.contains(BACKSTOP), "33% is past 27% + 5%: {out:?}");
}

/// The percent override alone also names the compaction point: 1M model at 30% compacts at 300000.
#[test]
fn the_compact_percent_override_alone_sizes_the_budgets() {
    let out = armed_gate("cw-pct", BIG_WINDOW, 27, 290_000, &[("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE", "30")]);
    assert!(out.contains(BACKSTOP) && out.contains("300K compact window"), "{out:?}");
}
