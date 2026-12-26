//! The handover and Codex checks answered through the real dispatcher (`ah-engine hook --event <Event>`), in process and
//! through the daemon: the table entry's Node command is replaced by one that prints `NODE-RAN`, so each test proves the
//! built-in check answered (the output holds the check's text, never the marker) and that what it wrote is where Node
//! would have written it. Every test uses its own HOME and state directory and reaps any daemon it starts.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = crate::common::testtmp::path(format!("ahd-hc-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        std::fs::create_dir_all(dir.join("tmp")).unwrap();
        // the verify-first SessionStart texts (a native check of their own) would push the joined context of a `compact`
        // start past the 10000 inline cap; these tests are about the handover and Codex checks only
        std::fs::write(dir.join("home/.anti-hall/settings.json"), r#"{"context":{"verifyFirstSession":false,"verifyFirstOrchestration":false}}"#).unwrap();
        Env { dir }
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// A fallback map for `event`: the entry `id` prints the marker, every other entry succeeds silently.
    fn map(&self, event: &str, id: &str) -> PathBuf {
        let m: serde_json::Map<String, serde_json::Value> = ah_engine::dispatch::table::entries("claude", event)
            .into_iter()
            .map(|e| (e.id.clone(), if e.id == id { "echo NODE-RAN" } else { "true" }.into()))
            .collect();
        let p = self.dir.join(format!("{event}-map.json"));
        std::fs::write(&p, serde_json::json!({ event: m }).to_string()).unwrap();
        p
    }

    fn run(&self, event: &str, id: &str, in_process: bool, payload: &str, extra: &[(&str, &str)]) -> (i32, String, String) {
        let map = self.map(event, id);
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["hook", "--event", event, "--fallback-map", map.to_str().unwrap()])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("TMPDIR", self.dir.join("tmp"))
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_VERSION", "handover-codex-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", if in_process { "1" } else { "0" })
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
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

    /// Run through the daemon until it gives a real answer. A cold absent daemon now fails open as `(0, "", "")`
    /// while it starts, so an empty allow is not readiness.
    fn run_daemon(&self, event: &str, id: &str, payload: &str, extra: &[(&str, &str)]) -> (i32, String, String) {
        let mut last = (0, String::new(), String::new());
        for _ in 0..80 {
            last = self.run(event, id, false, payload, extra);
            // a cold daemon passes the call through with a one-line notice on stderr: that is not readiness either
            if !last.1.contains("NODE-RAN")
                && !last.2.starts_with("anti-hall: the engine did not answer")
                && (last.0 != 0 || !last.1.is_empty() || !last.2.is_empty())
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        last
    }

    fn warm_daemon(&self) {
        self.write("bin/codex", "#!/bin/sh\n");
        std::fs::set_permissions(self.dir.join("bin/codex"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", self.dir.join("bin").display());
        let payload = serde_json::json!({"session_id": "warm", "cwd": self.dir, "hook_event_name": "SessionStart", "source": "startup"}).to_string();
        let (_, out, _) = self.run_daemon("SessionStart", "codex-availability", &payload, &[("PATH", &path)]);
        assert!(out.contains("Codex binary detected on PATH"), "{out}");
    }

    fn stop(&self) {
        let st = self.state();
        common::reap(&st, || {
            ah_engine::discard::harmless(
                crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
                    .arg("stop")
                    .env("AH_ENGINE_DIR", &st)
                    .env("HOME", self.dir.join("home"))
                    .output(),
            );
        });
    }

    fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.stop(); // also on a panic: the daemon a test started never outlives it (its dir goes only afterwards)
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

fn repo(e: &Env) -> PathBuf {
    let r = e.dir.join("repo");
    std::fs::create_dir_all(&r).unwrap();
    git(&r, &["init", "-q", "-b", "main"]);
    std::fs::write(r.join("a.js"), "x").unwrap();
    git(&r, &["add", "-A"]);
    git(&r, &["commit", "-q", "-m", "init"]);
    std::fs::canonicalize(r).unwrap()
}

#[test]
fn codex_quota_detect_answers_a_codex_rescue_result_in_process_and_through_the_daemon() {
    let e = Env::new("quota");
    let p = serde_json::json!({"session_id": "s", "cwd": e.dir, "hook_event_name": "PostToolUse", "tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}, "tool_response": "out of quota until 2030-10-08T12:00:00Z."}).to_string();
    let (code, out, err) = e.run("PostToolUse", "codex-quota-detect", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(
        out.starts_with("{\"hookSpecificOutput\":{\"hookEventName\":\"PostToolUse\",\"additionalContext\":\"\\u26a0")
            || out.contains("codex:codex-rescue reported quota exhaustion"),
        "{out}"
    );
    assert!(!out.contains("NODE-RAN"), "{out}");
    let state = std::fs::read_to_string(e.dir.join("home/.anti-hall/codex-availability.json")).unwrap();
    assert!(state.contains("\"until\":1917691200000"), "{state}");
    // through the daemon
    ah_engine::discard::harmless(std::fs::remove_file(e.dir.join("home/.anti-hall/codex-availability.json")));
    let (code, out, _) = e.run_daemon("PostToolUse", "codex-quota-detect", &p, &[]);
    e.stop();
    assert_eq!(code, 0);
    assert!(out.contains("codex:codex-rescue reported quota exhaustion") && !out.contains("NODE-RAN"), "{out}");
    assert!(e.dir.join("home/.anti-hall/codex-availability.json").exists(), "the daemon wrote the record in the request's home");
}

#[test]
fn codex_availability_answers_a_session_start() {
    let e = Env::new("avail");
    e.write("bin/codex", "#!/bin/sh\n");
    std::fs::set_permissions(e.dir.join("bin/codex"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", e.dir.join("bin").display());
    let p = serde_json::json!({"session_id": "s", "cwd": e.dir, "hook_event_name": "SessionStart", "source": "startup"}).to_string();
    let (code, out, err) = e.run("SessionStart", "codex-availability", true, &p, &[("PATH", &path)]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("Codex binary detected on PATH") && !out.contains("NODE-RAN"), "{out}");
    let state: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.dir.join("home/.anti-hall/codex-availability.json")).unwrap()).unwrap();
    assert_eq!((state["available"].clone(), state["source"].clone()), (serde_json::json!(true), serde_json::json!("path-probe")));
    // told once a session: the daemon run is another session's start
    let p = p.replace(r#""session_id":"s""#, r#""session_id":"s2""#);
    let (_, out, _) = e.run_daemon("SessionStart", "codex-availability", &p, &[("PATH", &path)]);
    e.stop();
    assert!(out.contains("Codex binary detected on PATH") && !out.contains("NODE-RAN"), "{out}");
}

fn quota_fixture(e: &Env) {
    e.write(
        "home/.anti-hall/codex-availability.json",
        &serde_json::json!({
            "keep": "preserved",
            "quota": {"available": false, "until": 4_000_000_000_000u64, "reason": "usage limit", "recordedAt": 1_735_689_600_000u64}
        })
        .to_string(),
    );
}

fn rate_limit_event(timestamp: &str, primary: serde_json::Value, secondary: serde_json::Value) -> String {
    serde_json::json!({
        "timestamp": timestamp,
        "type": "event_msg",
        "payload": {"type": "token_count", "rate_limits": {"limit_id": "codex", "primary": primary, "secondary": secondary}}
    })
    .to_string()
        + "\n"
}

fn quota_session_start(e: &Env, codex: bool) -> String {
    let mut payload = serde_json::json!({"session_id": "quota-clear", "cwd": e.dir, "hook_event_name": "SessionStart", "source": "startup"});
    if codex {
        payload.as_object_mut().unwrap().insert("turn_id".into(), "quota-clear-turn".into());
    }
    let (code, out, err) = e.run("SessionStart", "codex-availability", true, &payload.to_string(), &[("PATH", "/usr/bin:/bin")]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(!out.contains("NODE-RAN"), "{out}");
    out
}

#[test]
fn codex_quota_newer_rollout_headroom_suppresses_notice_for_both_ports() {
    for codex in [false, true] {
        let e = Env::new(if codex { "quota-clear-codex" } else { "quota-clear-claude" });
        quota_fixture(&e);
        e.write(
            "home/.codex/sessions/2025/01/02/rollout-headroom.jsonl",
            &rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": 40})),
        );
        let out = quota_session_start(&e, codex);
        assert!(!out.contains("Codex unavailable until"), "{out}");
        let state: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.dir.join("home/.anti-hall/codex-availability.json")).unwrap()).unwrap();
        assert_eq!(state.get("keep"), Some(&serde_json::json!("preserved")));
        // Another SessionStart must continue to respect the recovery evidence.
        assert!(!quota_session_start(&e, codex).contains("Codex unavailable until"));
    }
}

#[test]
fn codex_quota_stale_rollout_headroom_keeps_notice() {
    let e = Env::new("quota-stale-headroom");
    quota_fixture(&e);
    e.write(
        "home/.codex/sessions/2025/01/01/rollout-stale.jsonl",
        &rate_limit_event("2025-01-01T00:00:00Z", serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": 40})),
    );
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_newest_rate_limit_event_exhausted_keeps_notice() {
    let e = Env::new("quota-latest-exhausted");
    quota_fixture(&e);
    let text = rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": 40}))
        + &rate_limit_event("2025-01-02T00:01:00Z", serde_json::json!({"used_percent": 100}), serde_json::json!({"used_percent": 40}));
    e.write("home/.codex/sessions/2025/01/02/rollout-exhausted.jsonl", &text);
    assert!(quota_session_start(&e, true).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_invalid_rate_limit_window_keeps_notice() {
    let e = Env::new("quota-invalid-window");
    quota_fixture(&e);
    e.write(
        "home/.codex/sessions/2025/01/02/rollout-invalid.jsonl",
        &rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": "unknown"})),
    );
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

fn codex_result(e: &Env, response: serde_json::Value, background: bool) {
    let payload = serde_json::json!({
        "session_id": "quota-result", "cwd": e.dir, "hook_event_name": "PostToolUse", "tool_name": "Agent",
        "tool_input": {"subagent_type": "codex:codex-rescue", "run_in_background": background}, "tool_response": response
    });
    let (code, out, err) = e.run("PostToolUse", "codex-quota-detect", true, &payload.to_string(), &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(!out.contains("NODE-RAN"), "{out}");
}

#[test]
fn codex_quota_completed_run_suppresses_the_next_session_notice() {
    let e = Env::new("quota-completed");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status": 0, "threadId": "thread-success", "rawOutput": "Review finished."}), false);
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_launched_background_run_keeps_notice() {
    let e = Env::new("quota-background");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status": "completed", "output": "Agent launched."}), true);
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_completed_result_with_error_keeps_notice() {
    let e = Env::new("quota-completed-error");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status": "completed", "is_error": true, "output": "Run failed."}), false);
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_newest_rollout_exhaustion_overrides_older_headroom() {
    let e = Env::new("quota-newest-rollout");
    quota_fixture(&e);
    let older = e.write(
        "home/.codex/sessions/2025/01/02/rollout-older.jsonl",
        &rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": 40})),
    );
    std::fs::File::open(&older)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_735_776_000)))
        .unwrap();
    e.write(
        "home/.codex/sessions/2025/01/02/rollout-newer.jsonl",
        &rate_limit_event("2025-01-02T00:01:00Z", serde_json::json!({"used_percent": 100}), serde_json::json!({"used_percent": 40})),
    );
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_completed_job_newer_than_outage_suppresses_notice() {
    let e = Env::new("quota-completed-job");
    quota_fixture(&e);
    e.write(
        "home/.claude/plugins/data/codex-openai-codex/state/repo/jobs/success.json",
        r#"{"status":"completed","completedAt":"2025-01-02T00:00:00Z","phase":"done","result":"Review finished."}"#,
    );
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_completed_job_before_outage_keeps_notice() {
    let e = Env::new("quota-stale-completed-job");
    quota_fixture(&e);
    e.write(
        "home/.claude/plugins/data/codex-openai-codex/state/repo/jobs/success.json",
        r#"{"status":"completed","completedAt":"2024-12-31T23:59:00Z","phase":"done","result":"Review finished."}"#,
    );
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

fn recent_headroom_and_failed_log(e: &Env) {
    let output = Command::new("/bin/date").args(["-u", "+%Y-%m-%dT%H:%M:%SZ"]).output().unwrap();
    assert!(output.status.success());
    let timestamp = String::from_utf8(output.stdout).unwrap();
    e.write(
        "home/.codex/sessions/2025/01/02/rollout-recovered.jsonl",
        &rate_limit_event(timestamp.trim(), serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": 40})),
    );
    let log = e.write("home/.claude/plugins/data/codex-openai-codex/state/repo/jobs/failed.log", "You've hit your usage limit. Try again later.");
    std::fs::File::open(log)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120)))
        .unwrap();
}

#[test]
fn codex_quota_older_completed_job_does_not_replace_newer_recovery() {
    let e = Env::new("quota-recovery-watermark");
    quota_fixture(&e);
    e.write("home/.claude/plugins/data/codex-openai-codex/state/repo/jobs/success.json", r#"{"status":"completed","completedAt":"2025-01-02T00:00:00Z"}"#);
    recent_headroom_and_failed_log(&e);
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_newer_rollout_headroom_overrides_old_log_without_cache() {
    let e = Env::new("quota-recovery-without-cache");
    recent_headroom_and_failed_log(&e);
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_failure_newer_than_headroom_keeps_notice() {
    let e = Env::new("quota-newer-failure");
    quota_fixture(&e);
    recent_headroom_and_failed_log(&e);
    let log = e.dir.join("home/.claude/plugins/data/codex-openai-codex/state/repo/jobs/failed.log");
    std::fs::File::open(log).unwrap().set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now())).unwrap();
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_older_longer_outage_log_preserves_newer_failure_timestamp() {
    let e = Env::new("quota-older-longer-outage");
    recent_headroom_and_failed_log(&e);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    e.write(
        "home/.anti-hall/codex-availability.json",
        &serde_json::json!({"quota": {"available": false, "until": now + 3_600_000, "reason": "new failure", "recordedAt": now}}).to_string(),
    );
    let log = e.write("home/.claude/plugins/data/codex-openai-codex/state/repo/jobs/failed.log", "out of quota until 2096-10-02T07:06:40Z.");
    std::fs::File::open(log)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120)))
        .unwrap();
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_finds_newest_rollout_beyond_many_session_directories() {
    let e = Env::new("quota-many-session-dirs");
    quota_fixture(&e);
    for month in 1..=6 {
        for day in 1..=28 {
            let file = e.write(
                &format!("home/.codex/sessions/2025/{month:02}/{day:02}/rollout-exhausted.jsonl"),
                &rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent": 100}), serde_json::json!({"used_percent": 40})),
            );
            std::fs::File::open(file)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_735_776_000)))
                .unwrap();
        }
    }
    e.write(
        "home/.codex/sessions/2025/01/01/rollout-headroom.jsonl",
        &rate_limit_event("2025-01-02T00:01:00Z", serde_json::json!({"used_percent": 20}), serde_json::json!({"used_percent": 40})),
    );
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_numeric_success_status_suppresses_notice() {
    let e = Env::new("quota-numeric-success");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status": 0, "threadId": "thread-success", "rawOutput": "Review finished."}), false);
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_numeric_failure_status_overrides_zero_exit_code() {
    let e = Env::new("quota-numeric-failure");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status": 1, "exit_code": 0, "rawOutput": "Run failed."}), false);
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_companion_json_stdout_recovers_through_agent_text() {
    let json = serde_json::json!({"status":0,"threadId":"thread-success","rawOutput":"Review finished."}).to_string();
    for result in [
        serde_json::json!(json),
        serde_json::json!({"status":"completed","output":json}),
        serde_json::json!({"status":"completed","content":[{"type":"text","text":json}]}),
    ] {
        let e = Env::new("quota-companion-stdout");
        quota_fixture(&e);
        codex_result(&e, result, false);
        assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
    }
}

#[test]
fn codex_quota_companion_json_prose_does_not_recover() {
    let e = Env::new("quota-companion-prose");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status":"completed","content":[{"type":"text","text":"Example {\"status\":0,\"threadId\":\"example\"}"}]}), false);
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

#[test]
fn codex_quota_completed_wrapper_failure_keeps_notice() {
    for failure in ["Authentication failed", "Network connection failed", "codex: command not found"] {
        let e = Env::new("quota-wrapper-failure");
        quota_fixture(&e);
        codex_result(&e, serde_json::json!({"status": "completed", "output": failure}), false);
        assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
    }
}

#[test]
fn codex_quota_flagged_or_other_bucket_keeps_notice() {
    for patch in
        [serde_json::json!({"rate_limit_reached_type":"primary"}), serde_json::json!({"spend_control_reached":true}), serde_json::json!({"limit_id":"other"})]
    {
        let e = Env::new("quota-flags");
        quota_fixture(&e);
        let mut event: serde_json::Value =
            serde_json::from_str(&rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent":20}), serde_json::json!({"used_percent":40})))
                .unwrap();
        event["payload"]["rate_limits"].as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        e.write("home/.codex/sessions/rollout-flags.jsonl", &event.to_string());
        assert!(quota_session_start(&e, true).contains("Codex unavailable until"));
    }
}

#[test]
fn codex_quota_newest_active_rollout_reading_keeps_outage() {
    let e = Env::new("quota-rollout-fallback");
    quota_fixture(&e);
    let old = e.write(
        "home/.codex/sessions/rollout-older.jsonl",
        &rate_limit_event("2025-01-02T00:00:00Z", serde_json::json!({"used_percent":20}), serde_json::json!({"used_percent":40})),
    );
    std::fs::File::open(old)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_735_776_000)))
        .unwrap();
    e.write("home/.codex/sessions/rollout-empty.jsonl", "{}\n");
    let active = e.write(
        "home/.codex/sessions/rollout-active.jsonl",
        &rate_limit_event("2025-01-02T00:01:00Z", serde_json::json!({"used_percent":100}), serde_json::json!({"used_percent":100})),
    );
    let payload = serde_json::json!({"session_id":"fallback", "cwd":e.dir, "transcript_path":active, "hook_event_name":"SessionStart"});
    let (code, out, err) = e.run("SessionStart", "codex-availability", true, &payload.to_string(), &[("PATH", "/usr/bin:/bin")]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("Codex unavailable until") && !out.contains("NODE-RAN"), "{out}");
}

#[test]
fn codex_quota_foreground_limit_after_recovery_warns_again() {
    let e = Env::new("quota-new-foreground-hit");
    quota_fixture(&e);
    codex_result(&e, serde_json::json!({"status":0,"threadId":"thread-success","rawOutput":"Review finished."}), false);
    assert!(!quota_session_start(&e, false).contains("Codex unavailable until"));
    codex_result(&e, serde_json::json!("You've hit your usage limit. Try again later."), false);
    assert!(quota_session_start(&e, false).contains("Codex unavailable until"));
}

/// A handover of `sid` with the sections the resume injects inline; returns its path.
fn write_handover(r: &Path, sid: &str, body: &str) -> PathBuf {
    let day = {
        let o = Command::new("date").arg("+%F").output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    let h = r.join(format!(".anti-hall/handovers/{day}/{sid}/HANDOVER.md"));
    std::fs::create_dir_all(h.parent().unwrap()).unwrap();
    std::fs::write(&h, body).unwrap();
    h
}

const SECTIONS: &str = "# H\n\n## Situation\nlong story\n\n## Next action\nRUN-THE-NEXT-THING\n\n## Session rules (verbatim)\nRULE-NEVER-FORCE-PUSH\n\n## Done + Verified\nSECRET-DONE-ROW\n";

/// The session's own transcript: one row older than any handover, no work after it (so the handover is fresh), or a counted write after it.
fn resume_transcript(e: &Env, work_after: bool) -> PathBuf {
    let mut rows = vec![
        serde_json::json!({"type": "assistant", "timestamp": "2020-01-01T00:00:00.000Z", "message": {"content": [{"type": "text", "text": "x"}]}}).to_string(),
    ];
    if work_after {
        let input = serde_json::json!({"file_path": e.dir.join("repo/b.js"), "content": "work after the handover"});
        rows.push(serde_json::json!({"type": "assistant", "timestamp": "2099-01-01T00:00:00.000Z", "message": {"content": [{"type": "tool_use", "id": "tu_1", "name": "Write", "input": input}]}}).to_string());
    }
    let t = e.dir.join("tr.jsonl");
    std::fs::write(&t, rows.join("\n") + "\n").unwrap();
    t
}

/// The same session's FRESH handover is injected inline (Next action and Session rules, capped), without the read-back ceremony, without
/// the pre-compaction snapshot line and without any claim to replace the compaction summary.
#[test]
fn a_fresh_handover_of_this_session_is_injected_inline() {
    let e = Env::new("resume-fresh");
    let r = repo(&e);
    let h = write_handover(&r, "sess-1", SECTIONS);
    let pre = h.parent().unwrap().join("PRECOMPACT-1.md");
    std::fs::write(&pre, "# snapshot\n").unwrap();
    let t = resume_transcript(&e, false);
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "hook_event_name": "SessionStart", "source": "compact", "transcript_path": t}).to_string();
    let (code, out, err) = e.run("SessionStart", "handover-resume", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains(&*h.to_string_lossy()) && out.contains("RUN-THE-NEXT-THING") && out.contains("RULE-NEVER-FORCE-PUSH"), "{out}");
    assert!(!out.contains("SECRET-DONE-ROW"), "only Next action and Session rules go inline: {out}");
    assert!(!out.contains("READ-BACK") && !out.contains("supersedes") && !out.contains("PRECOMPACT"), "{out}");
    assert!(e.dir.join("home/.anti-hall/handover-resume-state-sess-1.json").exists());
}

/// A Codex rollout has no `message` rows the freshness scan can read: the scan answers unknown, and the session's own handover still goes
/// inline (before, any unreadable transcript made it stale, so Codex never got the inline resume).
#[test]
fn a_transcript_of_an_unreadable_format_still_resumes_the_own_handover_inline() {
    let e = Env::new("resume-codex-shape");
    let r = repo(&e);
    write_handover(&r, "sess-1", SECTIONS);
    let t = e.dir.join("rollout-2020-01-01T00-00-00-sess-1.jsonl");
    std::fs::write(&t, "{\"timestamp\":\"2020-01-01T00:00:00.000Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"function_call\",\"name\":\"shell\"}}\n")
        .unwrap();
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "hook_event_name": "SessionStart", "source": "compact", "transcript_path": t}).to_string();
    let (code, out, err) = e.run("SessionStart", "handover-resume", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("RUN-THE-NEXT-THING") && out.contains("RULE-NEVER-FORCE-PUSH"), "{out}");
}

/// On Claude a null freshness scan (here: the tail holds no parsable message row, one huge non-message row) is NOT fresh: the same-session
/// handover is one reference line, never the inline sections. Only a Codex payload treats null as fresh.
#[test]
fn a_claude_transcript_with_no_parsable_message_row_stays_a_reference_line() {
    let e = Env::new("resume-claude-null");
    let r = repo(&e);
    let h = write_handover(&r, "sess-1", SECTIONS);
    let t = e.dir.join("transcript.jsonl");
    std::fs::write(&t, format!("{{\"type\":\"system\",\"blob\":\"{}\"}}\n", "x".repeat(200_000))).unwrap();
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "hook_event_name": "SessionStart", "source": "compact", "transcript_path": t}).to_string();
    let (code, out, err) = e.run("SessionStart", "handover-resume", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains(&*h.to_string_lossy()) && out.contains("stale/other session, reference only"), "{out}");
    assert!(!out.contains("RUN-THE-NEXT-THING") && !out.contains("RULE-NEVER-FORCE-PUSH"), "{out}");
}

/// Session rules come first and each section is capped on its own: a long Next action cannot push the rules out, and a cut never ends in
/// half of a surrogate pair (the 1500-char cap falls inside an emoji here).
#[test]
fn inline_sections_are_capped_one_by_one_with_the_rules_first() {
    let e = Env::new("resume-caps");
    let r = repo(&e);
    let long = format!("{}{}", "a".repeat(1499), "\u{1F600}".repeat(5));
    write_handover(&r, "sess-1", &format!("# H\n\n## Next action\n{long}\n\n## Session rules (verbatim)\nRULE-NEVER-FORCE-PUSH\n"));
    let t = resume_transcript(&e, false);
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "hook_event_name": "SessionStart", "source": "compact", "transcript_path": t}).to_string();
    let (code, out, err) = e.run("SessionStart", "handover-resume", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    let (rules, next) = (out.find("RULE-NEVER-FORCE-PUSH").expect(&out), out.find("## Next action").expect(&out));
    assert!(rules < next, "the rules come first: {out}");
    assert!(out.contains("cut; the rest is in") && !out.contains('\u{FFFD}'), "{out}");
}

/// A handover of another session, or of this one with counted work after it, is one reference line: no sections, no supersede claim.
#[test]
fn a_stale_or_foreign_handover_is_one_reference_line() {
    for (name, sid, work_after) in [("resume-foreign", "sess-2", false), ("resume-stale", "sess-1", true)] {
        let e = Env::new(name);
        let r = repo(&e);
        let h = write_handover(&r, "sess-1", SECTIONS);
        let t = resume_transcript(&e, work_after);
        let p = serde_json::json!({"session_id": sid, "cwd": r, "hook_event_name": "SessionStart", "source": "compact", "transcript_path": t}).to_string();
        let (code, out, err) = e.run("SessionStart", "handover-resume", true, &p, &[]);
        assert_eq!((code, err.as_str()), (0, ""), "{name}");
        assert!(out.contains(&*h.to_string_lossy()) && out.contains("stale/other session, reference only"), "{name}: {out}");
        assert!(
            !out.contains("RUN-THE-NEXT-THING") && !out.contains("RULE-NEVER-FORCE-PUSH") && !out.contains("supersedes") && !out.contains("READ-BACK"),
            "{name}: {out}"
        );
        assert!(
            !e.dir.join("home/.anti-hall/handover-resume-state-sess-1.json").exists()
                && !e.dir.join("home/.anti-hall/handover-resume-state-sess-2.json").exists(),
            "{name}: no verification marker"
        );
    }
}

#[test]
fn handover_resume_points_at_the_newest_handover() {
    let e = Env::new("resume");
    let r = repo(&e);
    let h = write_handover(&r, "sess-1", "# H\n");
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "hook_event_name": "SessionStart", "source": "compact"}).to_string();
    let (code, out, err) = e.run("SessionStart", "handover-resume", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("stale/other session, reference only") && out.contains(&*h.to_string_lossy()) && !out.contains("NODE-RAN"), "{out}");
    assert!(!e.dir.join("home/.anti-hall/handover-resume-state-sess-1.json").exists(), "a reference-only line leaves no verification marker");
    let (_, out, _) = e.run_daemon("SessionStart", "handover-resume", &p, &[]);
    e.stop();
    assert!(out.contains("stale/other session, reference only") && !out.contains("NODE-RAN"), "{out}");
}

#[test]
fn precompact_snapshot_writes_its_file_and_prints_nothing() {
    let e = Env::new("precompact");
    let r = repo(&e);
    let tp = e.write("t.jsonl", "{\"type\":\"user\",\"message\":{\"content\":\"keep this rule\"}}\n");
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "transcript_path": tp, "hook_event_name": "PreCompact", "trigger": "manual"}).to_string();
    let (code, out, err) = e.run("PreCompact", "precompact-snapshot", true, &p, &[]);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
    let found = |dir: &Path| -> Vec<PathBuf> { walk(dir).into_iter().filter(|f| f.file_name().is_some_and(|n| n == "PRECOMPACT-1.md")).collect() };
    let files = found(&r.join(".anti-hall/handovers"));
    assert_eq!(files.len(), 1, "{files:?}");
    let text = std::fs::read_to_string(&files[0]).unwrap();
    assert!(text.contains("(trigger: manual)") && text.contains("keep this rule"), "{text}");
    e.warm_daemon();
    let (code, out, err) = e.run("PreCompact", "precompact-snapshot", false, &p, &[]);
    e.stop();
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
    assert_eq!(
        walk(&r.join(".anti-hall/handovers")).into_iter().filter(|f| f.to_string_lossy().contains("PRECOMPACT-")).count(),
        2,
        "the daemon numbered the second snapshot"
    );
}

/// The prompt that starts a cleared session can hold the clear recap: the snapshot, a file of the project, copies none of it.
#[test]
fn the_snapshot_copies_no_resume_prompt_and_so_no_recap() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    use ah_engine::defaults;
    let mut resumes = vec![defaults::text("auto_rotate.resume_prompt").to_string()];
    resumes.extend(defaults::raw("auto_rotate.resume_prompts").as_table().unwrap().iter().map(|(_, v)| v.as_str().unwrap().to_string()));
    let recap = defaults::fill_once(defaults::text("clear_recap.resume_appendix"), &[("recap", &"the zirconiumkettle is teal")]);
    for codex in [false, true] {
        let e = Env::new(if codex { "recap-snap-codex" } else { "recap-snap-claude" });
        let r = repo(&e);
        let row = |text: &str| {
            if codex {
                serde_json::json!({"type": "event_msg", "payload": {"type": "user_message", "message": text}})
            } else {
                serde_json::json!({"type": "user", "message": {"content": [{"type": "text", "text": text}]}})
            }
        };
        let mut rows = vec![row("keep this rule")];
        rows.extend(resumes.iter().map(|p| row(&(p.clone() + &recap))));
        let tp = e.write("t.jsonl", &rows.iter().map(|v| format!("{v}\n")).collect::<String>());
        let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "transcript_path": tp, "hook_event_name": "PreCompact", "trigger": "manual"}).to_string();
        let (code, _, err) = e.run("PreCompact", "precompact-snapshot", true, &p, &[]);
        assert_eq!((code, err.as_str()), (0, ""));
        let file = walk(&r.join(".anti-hall/handovers")).into_iter().find(|f| f.ends_with("PRECOMPACT-1.md")).unwrap();
        let text = std::fs::read_to_string(file).unwrap();
        assert!(text.contains("keep this rule") && !text.contains("zirconiumkettle") && !text.contains("this session was cleared"), "codex {codex}: {text}");
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[test]
fn codex_nudge_blocks_a_stop_once_with_the_decision_json() {
    let e = Env::new("nudge");
    let r = repo(&e);
    let enc: String = r.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let lines: Vec<String> = (0..4).map(|i| serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Edit", "input": {"file_path": r.join(format!("f{i}.js"))}}]}}).to_string()).collect();
    let tp = e.write(&format!("home/.claude/projects/{enc}/sess-1.jsonl"), &(lines.join("\n") + "\n"));
    let p = serde_json::json!({"session_id": "sess-1", "cwd": r, "transcript_path": tp, "hook_event_name": "Stop", "stop_hook_active": false}).to_string();
    let (code, out, err) = e.run("Stop", "codex-nudge", true, &p, &[]);
    assert_eq!((code, err.as_str()), (0, ""));
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_else(|_| panic!("{out}"));
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("codex nudge: 4 edits across 4 files have no Codex review."), "{out}");
    // the same file set is not nudged again
    let (code, out, _) = e.run("Stop", "codex-nudge", true, &p, &[]);
    assert_eq!((code, out.as_str()), (0, ""));
    e.stop();
}
