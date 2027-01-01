//! D58 end to end: the real binary as `ah-engine hook --event PreToolUse`, with the Node hooks replaced by small shell
//! commands through `--fallback-map`, so each property is checked without Node. Every test uses its own HOME and state
//! directory and reaps any daemon it starts.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::common;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = crate::common::testtmp::path(format!("ahd-e2e-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        // a fresh usage reading: without one every turn also carries the once-per-state usage-source notice (which names the home),
        // and these tests assert the dispatcher's own output byte for byte
        crate::common::fresh_usage(&dir.join("home"));
        Env { dir }
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// A map that replaces every Bash PreToolUse Node hook: git-guard says nothing (so only the built-in check can
    /// block), the others print what `outs` gives them, or nothing.
    fn map(&self, outs: &[(&str, &str)]) -> PathBuf {
        let ids = [
            "compact-declaration-guard",
            "git-guard",
            "command-guard",
            "coordinator-work-guard",
            "merge-side-pick",
            "merge-gate",
            "scan-throttle",
            "api-guard",
            "ship-it-guard",
            "procwatch-advisory",
            "engine-role-guard",
            "broad-kill-guard",
            "burn-breaker",
            "queued-wait-guard",
            "lane-test-guard",
        ];
        let m: serde_json::Map<String, serde_json::Value> =
            ids.iter().map(|id| (id.to_string(), outs.iter().find(|(k, _)| k == id).map_or("true".to_string(), |(_, c)| c.to_string()).into())).collect();
        let p = self.dir.join("map.json");
        std::fs::write(&p, serde_json::json!({ "PreToolUse": m }).to_string()).unwrap();
        p
    }

    fn spawn_map(&self) -> PathBuf {
        let m: serde_json::Map<String, serde_json::Value> =
            ["compact-declaration-guard", "swarm-guard", "phase-tracker", "swarm-guard#2", "phase-tracker#2", "orch-on-spawn"]
                .into_iter()
                .map(|id| (id.to_string(), "true".into()))
                .collect();
        let p = self.dir.join("spawn-map.json");
        std::fs::write(&p, serde_json::json!({ "PreToolUse": m }).to_string()).unwrap();
        p
    }

    fn run(&self, args: &[&str], in_process: bool, payload: &str, root: bool) -> (i32, String, String) {
        self.run_with(args, in_process, payload, root, &[])
    }

    /// `run` with extra environment variables for the client (and for a daemon it starts).
    fn run_with(&self, args: &[&str], in_process: bool, payload: &str, root: bool, extra: &[(&str, &str)]) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(args)
            .env_clear()
            // External CARGO_TARGET_DIR builds cannot discover the checkout by walking up from the executable.
            .env("AH_ENGINE_PLUGIN_ROOT", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            // the codex-availability check probes PATH for a `codex` binary and answers with a context line when it finds one;
            // these tests drive the mapped Node commands only
            .env("PATH", path_without_codex())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.state())
            // the state dir lives under the parent's temp dir: the daemon must see the same temp root to count it scratch
            .env("TMPDIR", std::env::temp_dir())
            .env("AH_ENGINE_VERSION", "dispatch-e2e")
            .env("ANTIHALL_JEV_RECOMMEND_NOTICE", "false") // the session gate answers the notice itself; these tests probe the Node fallback
            .env("ANTIHALL_ROLE_NOTE", "0") // the role note is injected at every SessionStart; these tests probe the Node fallback and the exact bytes
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", if in_process { "1" } else { "0" })
            // DevSwarm active, together with a SessionStart payload that names no working directory, makes the native
            // verify-first-orch check defer to its mapped Node command (whether a Primary may be told the workspace tier depends on
            // the repository's own documents), so the SessionStart tests below keep driving Node hooks only (the check itself is
            // covered by spawn_ctx_parity.rs)
            .env("DEVSWARM_REPO_ID", "e2e")
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if root {
            c.env("CLAUDE_PLUGIN_ROOT", &self.dir);
        }
        c.envs(extra.iter().copied());
        let mut ch = c.spawn().unwrap();
        if let Some(mut stdin) = ch.stdin.take() {
            match stdin.write_all(payload.as_bytes()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
                Err(e) => panic!("failed to write hook payload to stdin: {e}"),
            }
        }
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    fn run_with_file_size_limit(
        &self,
        args: &[&str],
        in_process: bool,
        payload: &str,
        root: bool,
        extra: &[(&str, &str)],
        file_size: libc::rlim_t,
    ) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(args)
            .env_clear()
            // External CARGO_TARGET_DIR builds cannot discover the checkout by walking up from the executable.
            .env("AH_ENGINE_PLUGIN_ROOT", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            // the codex-availability check probes PATH for a `codex` binary and answers with a context line when it finds one;
            // these tests drive the mapped Node commands only
            .env("PATH", path_without_codex())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.state())
            // the state dir lives under the parent's temp dir: the daemon must see the same temp root to count it scratch
            .env("TMPDIR", std::env::temp_dir())
            .env("AH_ENGINE_VERSION", "dispatch-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", if in_process { "1" } else { "0" })
            // DevSwarm active, together with a SessionStart payload that names no working directory, makes the native
            // verify-first-orch check defer to its mapped Node command (whether a Primary may be told the workspace tier depends on
            // the repository's own documents), so the SessionStart tests below keep driving Node hooks only (the check itself is
            // covered by spawn_ctx_parity.rs)
            .env("DEVSWARM_REPO_ID", "e2e")
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if root {
            c.env("CLAUDE_PLUGIN_ROOT", &self.dir);
        }
        c.envs(extra.iter().copied());
        // SAFETY: the closure runs between fork and exec and calls only `signal` and `setrlimit`, both async-signal-safe; it allocates nothing.
        unsafe {
            c.pre_exec(move || {
                if libc::signal(libc::SIGXFSZ, libc::SIG_IGN) == libc::SIG_ERR {
                    return Err(std::io::Error::last_os_error());
                }
                let limit = libc::rlimit { rlim_cur: file_size, rlim_max: file_size };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut ch = c.spawn().unwrap();
        if let Some(mut stdin) = ch.stdin.take() {
            match stdin.write_all(payload.as_bytes()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
                Err(e) => panic!("failed to write hook payload to stdin: {e}"),
            }
        }
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    fn dispatch_temp_files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.state())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("dispatch-stdin-")))
            .collect()
    }

    fn dispatch_temp_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.dispatch_temp_files().into_iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).collect();
        names.sort();
        names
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
}

impl Drop for Env {
    fn drop(&mut self) {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

fn bash(cmd: &str, cwd: &Path) -> String {
    serde_json::json!({"session_id": "e2e", "cwd": cwd, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}}).to_string()
}

/// A Bash payload on which the `merge-gate` and `api-guard` entries run their Node hooks, which these tests replace with shell
/// stand-ins. The scripted checks answer almost every payload now (v1.0 lane L07), so the entries are switched to Node the way
/// an operator reverts one check: `mode = "off"` in the state directory's config.toml turns off only the engine's check of a
/// guard entry and leaves the Node hook as its decider.
fn node_only_bash(e: &Env) -> String {
    let home = e.dir.join("home");
    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
    std::fs::write(home.join(".anti-hall/settings.json"), r#"{"guards":{"mergeGate":true}}"#).unwrap();
    std::fs::create_dir_all(e.state()).unwrap();
    std::fs::write(e.state().join("config.toml"), "[entries.\"PreToolUse/merge-gate\"]\nmode = \"off\"\n[entries.\"PreToolUse/api-guard\"]\nmode = \"off\"\n")
        .unwrap();
    let tp = "hedged.jsonl";
    serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "gh pr merge 1 # a.py; echo 'import os' > a.py # \u{e9} $(true)"}, "transcript_path": tp})
        .to_string()
}

fn session_payload_len(len: usize) -> String {
    let prefix = r#"{"session_id":"e2e","cwd":".","hook_event_name":"SessionStart","source":""#;
    let suffix = r#""}"#;
    assert!(len >= prefix.len() + suffix.len());
    let mut p = String::with_capacity(len);
    p.push_str(prefix);
    p.extend(std::iter::repeat_n('x', len - prefix.len() - suffix.len()));
    p.push_str(suffix);
    p
}

/// What a guard that could not answer says, read from the configured text (script.msg_fail_closed with the reason at `why_key`),
/// for the first check every Bash/Edit/Agent PreToolUse row starts with.
fn closed_text(why_key: &str) -> String {
    let why = ah_engine::defaults::text(why_key);
    ah_engine::defaults::render("script.msg_fail_closed", &[("check", &"compact-declaration-guard"), ("why", &why)])
}

fn pretool_payload_len(len: usize) -> String {
    let prefix = r#"{"session_id":"e2e","cwd":".","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":""#;
    let suffix = r#""}}"#;
    assert!(len >= prefix.len() + suffix.len());
    let mut p = String::with_capacity(len);
    p.push_str(prefix);
    p.extend(std::iter::repeat_n('x', len - prefix.len() - suffix.len()));
    p.push_str(suffix);
    p
}

fn stop_payload_len(len: usize) -> String {
    let prefix = r#"{"session_id":"e2e","cwd":".","hook_event_name":"Stop","stop_hook_active":true,"transcript_path":""#;
    let suffix = r#""}"#;
    assert!(len >= prefix.len() + suffix.len());
    let mut p = String::with_capacity(len);
    p.push_str(prefix);
    p.extend(std::iter::repeat_n('x', len - prefix.len() - suffix.len()));
    p.push_str(suffix);
    p
}

/// The test process's PATH minus every directory that holds a `codex` binary.
fn path_without_codex() -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    path.split(':').filter(|d| !d.is_empty() && !std::path::Path::new(d).join("codex").exists()).collect::<Vec<_>>().join(":")
}

fn session_map(e: &Env, first: &str, rest: &str) -> PathBuf {
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "SessionStart").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> = ids.iter().enumerate().map(|(i, id)| (id.clone(), if i == 0 { first } else { rest }.into())).collect();
    let map = e.dir.join("session-map.json");
    std::fs::write(&map, serde_json::json!({ "SessionStart": m }).to_string()).unwrap();
    map
}

fn pretool_map(e: &Env, outs: &[(&str, &str)], rest: &str) -> PathBuf {
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "PreToolUse").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> =
        ids.iter().map(|id| (id.clone(), outs.iter().find(|(k, _)| k == id).map_or(rest.to_string(), |(_, c)| c.to_string()).into())).collect();
    let map = e.dir.join("pretool-map.json");
    std::fs::write(&map, serde_json::json!({ "PreToolUse": m }).to_string()).unwrap();
    map
}

fn event_map(e: &Env, event: &str, first: &str, rest: &str) -> PathBuf {
    // `first` goes to the first entry that always runs its Node hook: an entry a built-in check answers never runs one.
    let entries = ah_engine::dispatch::table::entries("claude", event);
    let first_node = entries.iter().position(|x| x.check.is_none()).unwrap_or(0);
    let ids: Vec<String> = entries.into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> =
        ids.iter().enumerate().map(|(i, id)| (id.clone(), if i == first_node { first } else { rest }.into())).collect();
    let map = e.dir.join(format!("{event}-map.json"));
    let mut events = serde_json::Map::new();
    events.insert(event.to_string(), serde_json::Value::Object(m));
    std::fs::write(&map, serde_json::Value::Object(events).to_string()).unwrap();
    map
}

const CTX_MERGE_GATE: &str = r#"printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"from merge-gate"}}\n'"#;

fn wait_for_daemon_native_block(e: &Env, args: &[&str], payload: &str, extra: &[(&str, &str)]) {
    for _ in 0..50 {
        let (code, _, err) = e.run_with(args, false, payload, true, extra);
        if code == 2 && !err.contains(&closed_text("script.msg_unanswered")) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("control: the warm daemon did not answer the guard natively");
}

/// #885: on the dispatcher path, an engine that cannot answer (an unwritable state directory: not even the spawn lock can be created,
/// so no daemon can start) is no verdict. A force push (a hold class of dispatch.capacity_hold) is held with the capacity notice,
/// exit 2, never let through with exit 0; a read-only call passes.
#[test]
fn the_dispatcher_holds_a_force_push_when_no_daemon_can_start_and_passes_a_read_only_call() {
    let e = Env::new("nodir");
    let map = e.map(&[]);
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let extra = [("AH_ENGINE_DIR", "/nonexistent/ah-e2e/x")];
    let hold = ah_engine::defaults::text("dispatch.msg_capacity_hold");
    let hold_lead = hold.split('{').next().unwrap_or("").trim().to_string();
    assert!(!hold_lead.is_empty());
    let (code, out, err) = e.run_with(&args, false, &bash("git push --force origin main", &e.dir), true, &extra);
    assert!(code == 2 && out.is_empty() && err.contains(&hold_lead), "a force push is held: {code} {out:?} {err:?}");
    let (code, out, err) = e.run_with(&args, false, &bash("git status", &e.dir), true, &extra);
    assert_eq!(code, 0, "a read-only call passes: {out:?} {err:?}");
}

#[test]
fn the_built_in_check_blocks_in_process_and_through_the_daemon() {
    let e = Env::new("block");
    let map = e.map(&[("merge-gate", CTX_MERGE_GATE)]);
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let p = bash("git push --force origin main", &e.dir);
    let (code, out, err) = e.run(&args, true, &p, true);
    assert_eq!(code, 2, "in-process: the git check blocks although git-guard's Node command says nothing");
    assert!(out.is_empty() && err.contains("force push"), "{out:?} {err:?}");
    // the first daemon call starts the daemon and answers through Node (D5); later calls are answered by the daemon
    // Poll until the daemon answers with the native guard message itself: any exit 2 is not readiness on its own.
    let mut last = (0, String::new(), String::new());
    let until = Instant::now() + common::scaled(Duration::from_secs(30));
    while Instant::now() < until {
        last = e.run(&args, false, &p, true);
        if last.0 == 2 && last.2 == err {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let metrics = e.run(&["metrics", "--json"], false, "", true).1;
    e.stop();
    assert_eq!((last.0, last.2.as_str()), (2, err.as_str()), "daemon: same block, byte for byte");
    assert!(metrics.contains("dispatch_checks") && metrics.contains("decided"), "the daemon counts what it answered: {metrics}");
}

/// B1: a real hook call through the daemon (a force push on a Bash PreToolUse payload that names its model) lands in the funnel
/// as one decided and delivered answer of the git check, labelled with the payload's model family and the project, on the block
/// channel, and `telemetry funnel --by model,project` reads it back.
#[test]
fn a_real_hook_call_is_counted_in_the_funnel_by_model_project_and_channel() {
    let e = Env::new("funnel");
    let map = e.map(&[("merge-gate", CTX_MERGE_GATE)]);
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let p = serde_json::json!({
        "session_id": "e2e-funnel", "cwd": e.dir, "hook_event_name": "PreToolUse", "tool_name": "Bash", "model": "claude-opus-4-8",
        "tool_input": {"command": "git push --force origin main"},
    })
    .to_string();
    let until = Instant::now() + common::scaled(Duration::from_secs(30));
    let mut row = serde_json::Value::Null;
    while Instant::now() < until {
        e.run(&args, false, &p, true);
        let (code, out, _) = e.run(&["telemetry", "funnel", "--by", "model,project", "--json"], false, "", true);
        if code == 0
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&out)
            && let Some(r) = v["funnel"]["rows"].as_array().and_then(|rows| rows.iter().find(|r| r["check"] == "git" && r["delivered"].as_u64() > Some(0)))
        {
            row = r.clone();
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = e.run(&["status", "--json"], false, "", true).1;
    e.stop();
    assert!(!row.is_null(), "the git check's answer reached the funnel: {status}");
    assert_eq!(row["model"], "opus", "the payload's model id is read to its family: {row}");
    assert!(row["decided"].as_u64() >= Some(1) && row["delivered"].as_u64() >= Some(1), "{row}");
    assert!(row["channels"]["block"].as_u64() >= Some(1), "a force push is blocked: {row}");
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["delivery"]["funnel"]["enabled"], true, "status --json carries the funnel block: {status}");
    assert!(status["delivery"]["funnel"]["totals"]["decided"].as_u64() >= Some(1), "{status}");
}

impl Env {
    /// Calls a quiet event until the daemon the hook client starts is running, so the calls after it are all served by it.
    fn warm_daemon(&self) {
        let until = Instant::now() + common::scaled(Duration::from_secs(30));
        while Instant::now() < until {
            let map = self.map(&[]);
            let warm = bash("echo warm", &self.dir).replace("\"e2e\"", "\"warm\"");
            self.run(&["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()], false, &warm, true);
            let (code, out, _) = self.run(&["status", "--json"], false, "", true);
            if code == 0 && serde_json::from_str::<serde_json::Value>(&out).is_ok_and(|v| v["running"] == true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no daemon came up");
    }

    fn funnel(&self) -> serde_json::Value {
        let (code, out, err) = self.run(&["telemetry", "funnel", "--by", "model,project", "--json"], false, "", true);
        assert_eq!(code, 0, "{err}");
        serde_json::from_str(&out).unwrap()
    }

    fn config(&self, text: &str) {
        std::fs::create_dir_all(self.state()).unwrap();
        std::fs::write(self.state().join("config.toml"), text).unwrap();
    }
}

/// Sum of one funnel stage over the rows of `check`.
fn stage_sum(f: &serde_json::Value, check: &str, stage: &str) -> u64 {
    f["funnel"]["rows"].as_array().unwrap().iter().filter(|r| r["check"] == check).map(|r| r[stage].as_u64().unwrap_or(0)).sum()
}

fn channel_sum(f: &serde_json::Value, check: &str) -> u64 {
    f["funnel"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["check"] == check)
        .flat_map(|r| r["channels"].as_object().unwrap().values().map(|n| n.as_u64().unwrap_or(0)))
        .sum()
}

/// Review finding 1 of PR 553: an entry in `shadow` mode runs, but the client drops its answer. Real UserPromptSubmit input,
/// `[events.UserPromptSubmit] mode = "shadow"`: nothing reaches the agent (empty stdout and stderr, exit 0), and the funnel counts
/// the answers as decided and suppressed, never delivered and in no channel.
#[test]
fn a_shadowed_answer_is_decided_and_suppressed_never_delivered() {
    let e = Env::new("funnel-shadow");
    e.config("[events.UserPromptSubmit]\nmode = \"shadow\"\n");
    e.warm_daemon();
    let p = serde_json::json!({"session_id": "shadow", "cwd": e.dir, "hook_event_name": "UserPromptSubmit", "prompt": "hello", "model": "claude-opus-4-8"})
        .to_string();
    let (code, out, err) = e.run(&["hook", "--event", "UserPromptSubmit"], false, &p, true);
    let until = Instant::now() + common::scaled(Duration::from_secs(30));
    let mut f = e.funnel();
    while stage_sum(&f, "task-tracker", "suppressed") == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        f = e.funnel();
    }
    e.stop();
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""), "shadow: nothing reaches the agent");
    let check = "task-tracker";
    assert_eq!(stage_sum(&f, check, "decided"), 1, "{check}: {f}");
    assert_eq!(stage_sum(&f, check, "suppressed"), 1, "{check}: {f}");
    assert_eq!(stage_sum(&f, check, "delivered"), 0, "{check} is not delivered: {f}");
    assert_eq!(channel_sum(&f, check), 0, "{check} is in no channel: {f}");
}

/// GH #894: a quiet UserPromptSubmit check whose reply is an empty `additionalContext` (auto-handover and limit-conserve-inject print
/// that line on every quiet prompt) says nothing: it is never decided or delivered in the funnel, so it can never be counted as ignored.
#[test]
fn an_empty_additional_context_is_never_decided_or_delivered() {
    let e = Env::new("funnel-empty-ctx");
    e.warm_daemon();
    let p = serde_json::json!({"session_id": "empty-ctx", "cwd": e.dir, "hook_event_name": "UserPromptSubmit", "prompt": "hello", "model": "claude-opus-4-8"})
        .to_string();
    let (code, _, err) = e.run(&["hook", "--event", "UserPromptSubmit"], false, &p, true);
    let until = Instant::now() + common::scaled(Duration::from_secs(30));
    let mut f = e.funnel();
    while stage_sum(&f, "task-tracker", "delivered") == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        f = e.funnel();
    }
    std::thread::sleep(Duration::from_millis(500));
    let f = e.funnel();
    e.stop();
    assert_eq!(code, 0, "{err}");
    assert!(stage_sum(&f, "task-tracker", "delivered") >= 1, "a check that says something is delivered: {f}");
    for check in ["auto-handover", "limit-conserve-inject"] {
        assert_eq!((stage_sum(&f, check, "decided"), stage_sum(&f, check, "delivered")), (0, 0), "{check} said nothing: {f}");
    }
}

/// Review finding 4 of PR 553: one block is exactly one decided and one delivered answer, on the block channel, in the funnel and in
/// the unsplit `status` ledger. (The reviewer's "twice" was two force pushes: two calls, two counts.)
#[test]
fn one_block_is_one_decided_and_one_delivered_answer() {
    let e = Env::new("funnel-one-block");
    e.warm_daemon();
    let p = serde_json::json!({
        "session_id": "one-block", "cwd": e.dir, "hook_event_name": "PreToolUse", "tool_name": "Bash", "model": "claude-opus-4-8",
        "tool_input": {"command": "git push --force origin main"},
    })
    .to_string();
    let (code, _, err) = e.run(&["hook", "--event", "PreToolUse"], false, &p, true);
    let until = Instant::now() + common::scaled(Duration::from_secs(30));
    let mut f = e.funnel();
    while stage_sum(&f, "git", "delivered") == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        f = e.funnel();
    }
    std::thread::sleep(Duration::from_millis(500)); // a second count, if one were coming, would be in by now
    let f2 = e.funnel();
    let status: serde_json::Value = serde_json::from_str(&e.run(&["status", "--json"], false, "", true).1).unwrap();
    e.stop();
    assert_eq!(code, 2, "a force push is blocked: {err}");
    assert_eq!((stage_sum(&f2, "git", "decided"), stage_sum(&f2, "git", "delivered")), (1, 1), "{f2}");
    assert_eq!(channel_sum(&f2, "git"), 1, "{f2}");
    assert_eq!(status["delivery"]["per_check"]["git"]["decided"], 1, "{status}");
    assert_eq!(status["delivery"]["per_check"]["git"]["delivered"], 1, "{status}");
}

/// The funnel only counts: with `delivery.funnel_enabled` 1 and 0 the same real hook payloads (a prompt, a force push, a shadowed
/// prompt) give byte-identical stdout, stderr and exit code.
#[test]
fn the_funnel_switch_changes_no_hook_output() {
    let run = |on: u8, shadow: bool| {
        let e = Env::new(&format!("funnel-parity-{on}-{shadow}"));
        let cfg = if shadow { "[events.UserPromptSubmit]\nmode = \"shadow\"\n" } else { "" };
        e.config(&format!("{cfg}[delivery]\nfunnel_enabled = {on}\n"));
        e.warm_daemon();
        let cwd = "/";
        let prompt =
            serde_json::json!({"session_id": "parity", "cwd": cwd, "hook_event_name": "UserPromptSubmit", "prompt": "hello", "model": "claude-opus-4-8"})
                .to_string();
        let push = serde_json::json!({
            "session_id": "parity", "cwd": cwd, "hook_event_name": "PreToolUse", "tool_name": "Bash", "model": "claude-opus-4-8",
            "tool_input": {"command": "git push --force origin main"},
        })
        .to_string();
        let got = (e.run(&["hook", "--event", "UserPromptSubmit"], false, &prompt, true), e.run(&["hook", "--event", "PreToolUse"], false, &push, true));
        e.stop();
        got
    };
    for shadow in [false, true] {
        assert_eq!(run(1, shadow), run(0, shadow), "shadow={shadow}: the switch must not change any output");
    }
}

/// The three agent controls are answered by the dispatcher itself: their Node commands (which would print `NODE-RAN`) are
/// never run, an ask-guard block carries Node's exact bytes (the JSON decision on stdout, exit 2, nothing on stderr), and the
/// answer is the same in process and through the daemon.
#[test]
fn the_agent_controls_are_answered_by_the_dispatcher() {
    let e = Env::new("agent-controls");
    let ran = r#"printf NODE-RAN >&2; exit 0"#;
    let map = pretool_map(&e, &[("ask-guard", ran), ("stale-agent-stop-note", ran)], "true");
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let ask = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {"questions": [{"header": "h", "question": "q"}]}}).to_string();
    let env = [("ANTIHALL_NO_BLOCKING_QUESTIONS", "block")];
    let (code, out, err) = e.run_with(&args, true, &ask, true, &env);
    assert_eq!(code, 2, "in-process: {out:?} {err:?}");
    assert!(out.starts_with("{\"decision\":\"block\",\"reason\":\"") && out.ends_with("\"}\n") && !err.contains("NODE-RAN"), "{out:?} {err:?}");
    let mut last = (0, String::new(), String::new());
    for _ in 0..50 {
        last = e.run_with(&args, false, &ask, true, &env);
        if last.0 == 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!((last.0, last.1.as_str()), (2, out.as_str()), "daemon: the same block, byte for byte: {last:?}");
    assert!(!last.2.contains("NODE-RAN"));
    // TaskStop with nothing in the transcript to say: answered quietly, Node not run
    let stop = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "PreToolUse", "tool_name": "TaskStop", "tool_input": {"task_id": "x"}, "transcript_path": e.dir.join("none.jsonl")}).to_string();
    let (code, out, err) = e.run(&args, true, &stop, true);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""), "the stale-agent-stop-note entry is answered by the check");
    // Stop: a session with no transcript has nothing silent; silent-agent-nudge is answered by the check
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> =
        ids.iter().map(|id| (id.clone(), if id == "silent-agent-nudge" { ran } else { "true" }.into())).collect();
    let map = e.dir.join("stop-map.json");
    std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
    let stop_args = ["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()];
    let stop_payload = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "Stop"}).to_string();
    let (code, out, err) = e.run(&stop_args, true, &stop_payload, true);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""), "silent-agent-nudge is answered by the check, not run as Node");
    // Stop with a background agent silent for 90 minutes: the check nudges itself (the dispatcher hands it the plugin root)
    let ts =
        ah_engine::checks::agent_scan::iso_utc((std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() - 5_400_000) as f64);
    let launch = serde_json::json!({"type": "user", "message": {"role": "user", "content": [{"tool_use_id": "tu_1", "type": "tool_result", "content": [{"type": "text", "text": "Async agent launched successfully.\nagentId: a1b2c3d4e5f601 (x)\noutput_file: /nonexistent/out.txt\n"}]}]}, "timestamp": ts});
    let transcript = e.dir.join("silent.jsonl");
    std::fs::write(&transcript, format!("{launch}\n")).unwrap();
    let silent = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "Stop", "transcript_path": transcript}).to_string();
    let (code, out, err) = e.run(&stop_args, true, &silent, true);
    e.stop();
    assert_eq!(code, 0, "{out:?} {err:?}");
    let shown = ah_engine::defaults::render("silent_nudge.msg_item", &[("label", &"a1b2c3d4e5f601"), ("mins", &90)]);
    let what = ah_engine::defaults::render(
        "silent_nudge.msg_what",
        &[
            ("count", &1),
            ("noun", &ah_engine::defaults::text("silent_nudge.noun_agent")),
            ("min", &ah_engine::defaults::num("silent_nudge.min_default")),
            ("shown", &shown),
            ("more", &""),
        ],
    );
    let reply: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(reply["decision"], "block", "{out:?} {err:?}");
    assert!(reply["reason"].as_str().unwrap().contains(&what) && !err.contains("NODE-RAN"), "{out:?} {err:?}");
}

/// #443 review P1: a Stop must not block on an incomplete agent scan. A small successful Agent launch (90 minutes silent), then a
/// completion notice for that agent padded past `agent_scan.max_line_bytes`: the scan skips the notice, so it is unknown and the
/// nudge judges no transcript agent. The same launch with a normal-size completion is complete (nothing running), and the launch
/// alone is a genuinely silent agent that still blocks (the existing test above). Any oversize line, noise included, does the same.
#[test]
fn a_stop_does_not_block_on_an_agent_scan_that_skipped_an_oversize_line() {
    let e = Env::new("oversize-stop");
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
    let map = e.dir.join("stop-map.json");
    std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
    let stop_args = ["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()];
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let ts = ah_engine::checks::agent_scan::iso_utc((now - 5_400_000) as f64);
    let launch = serde_json::json!({"type": "user", "message": {"role": "user", "content": [{"tool_use_id": "tu_1", "type": "tool_result", "content": [{"type": "text", "text": "Async agent launched successfully.\nagentId: a1b2c3d4e5f601 (x)\noutput_file: /nonexistent/out.txt\n"}]}]}, "timestamp": ts});
    let big = 5 * 1024 * 1024;
    let note = |pad: usize| {
        let text = format!(
            "<task-notification>\n<task-id>a1b2c3d4e5f601</task-id>\n<status>completed</status>\n<summary>{}</summary>\n</task-notification>",
            "p".repeat(pad)
        );
        serde_json::json!({"type": "user", "message": {"role": "user", "content": text}, "timestamp": ts}).to_string()
    };
    let noise =
        serde_json::json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "n".repeat(big)}]}, "timestamp": ts})
            .to_string();
    let run = |name: &str, body: String| {
        let t = e.dir.join(name);
        std::fs::write(&t, body).unwrap();
        let p = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "Stop", "transcript_path": t}).to_string();
        e.run(&stop_args, true, &p, true)
    };
    // Codex's input: the completion is padded past the bound, so it is skipped; the scan is unknown, the Stop is not blocked
    let got = run("padded.jsonl", format!("{launch}\n{}\n", note(big)));
    assert_eq!((got.0, got.1.as_str()), (0, ""), "padded completion: {got:?}");
    // the same completion at a normal size: complete scan, the agent is done, nothing to block
    let got = run("small.jsonl", format!("{launch}\n{}\n", note(10)));
    assert_eq!((got.0, got.1.as_str()), (0, ""), "small completion: {got:?}");
    // an unrelated oversize line also makes the scan unknown (the safe side): a silent launch is not judged
    let got = run("noise.jsonl", format!("{launch}\n{noise}\n"));
    assert_eq!((got.0, got.1.as_str()), (0, ""), "unrelated oversize line: {got:?}");
    // a complete scan with a genuinely silent agent still blocks
    let got = run("silent.jsonl", format!("{launch}\n"));
    e.stop();
    assert!(got.1.contains("\"decision\":\"block\""), "complete scan, silent agent: {got:?}");
}

#[test]
fn an_event_no_entry_matches_says_nothing_and_starts_no_daemon() {
    let e = Env::new("nomatch");
    let p = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "Notification", "tool_name": "Glob", "tool_input": {}}).to_string();
    assert_eq!(e.run(&["hook", "--event", "Notification"], false, &p, true), (0, String::new(), String::new()));
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
    assert!(!e.state().join("failure.json").exists(), "nothing matched, so the daemon was not woken");
}

/// D74: a guard event the dispatcher cannot decide blocks (exit 2) with the fail-closed message; it is never a silent allow.
/// There is no Node hook to run, so the faults left are the dispatcher's own: an unreadable fallback map and a usage error are
/// install faults, and the configured `infra` failure mode (closed) answers them.
#[test]
fn a_guard_event_the_dispatcher_cannot_decide_fails_closed() {
    let e = Env::new("closed");
    // a broken fallback map, plugin root set
    let bad = e.dir.join("bad-map.json");
    std::fs::write(&bad, "not json").unwrap();
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", bad.to_str().unwrap()];
    let (code, out, err) = e.run(&args, true, &bash("ls", &e.dir), true);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.contains("could not run the guards for PreToolUse") && err.contains("cannot read the fallback map"), "{err}");
    // a usage error on a guard event does not exit 64 (a non-blocking error the host reads as an allow)
    let (code, out, err) = e.run(&["hook", "--event", "PreToolUse", "--host", "nope"], true, &bash("ls", &e.dir), true);
    assert_eq!((code, out.as_str()), (2, ""), "{err}");
    assert!(err.contains("could not run the guards for PreToolUse") && err.contains("unknown host nope"), "{err}");
    let log = std::fs::read_to_string(e.state().join("ah-engine.log")).unwrap_or_default();
    assert_eq!(log.matches("dispatch_no_node_closed").count(), 2, "{log}");
    // no plugin root: the built-in checks do not need one, so a benign call is answered (and allowed) natively
    let (code, out, err) = e.run(&["hook", "--event", "PreToolUse"], true, &bash("ls", &e.dir), false);
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
}

#[test]
fn unparsable_spawn_payload_blocks_only_when_node_cannot_run_model_routing() {
    let e = Env::new("mr-malformed");
    let map = e.spawn_map();
    for tool in ["Agent", "Task"] {
        let args = ["hook", "--event", "PreToolUse", "--tool", tool, "--fallback-map", map.to_str().unwrap()];
        let (code, out, err) = e.run(&args, true, "{bad", false);
        assert_eq!((code, out.as_str()), (2, ""), "{tool}: {out:?} {err:?}");
        assert!(err.contains(&closed_text("script.msg_unanswered")), "{tool}: {err}");
    }
}

/// A payload JS parses but serde_json rejects (a lone surrogate escape) used to be left to Node. With no Node hook to leave it
/// to, a guard event cannot be decided and follows its configured infra failure mode: closed (stricter than Node, which allowed
/// it). Recorded in the open notes for the owner.
#[test]
fn a_payload_only_js_can_parse_fails_closed_on_a_guard_event() {
    let e = Env::new("mr-surrogate");
    let agent = r#"{"hook_event_name":"PreToolUse","tool_name":"Agent","session_id":"s","cwd":"/tmp","tool_input":{"model":"sonnet","subagent_type":"general-purpose","prompt":"implement the parser \ud83d"}}"#;
    let bash_p = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","session_id":"s","cwd":"/tmp","tool_input":{"command":"echo hi \ud83d"}}"#;
    for (tool, payload) in [("Agent", agent), ("Bash", bash_p)] {
        let args = ["hook", "--event", "PreToolUse", "--tool", tool];
        let (code, out, err) = e.run(&args, true, payload, true);
        assert_eq!((code, out.as_str()), (2, ""), "{tool}: {err:?}");
        assert!(err.contains("could not run the guards for PreToolUse"), "{tool}: {err}");
    }
}

/// A payload serde_json cannot read on a guard event cannot be decided: it follows the infra failure mode (closed) and the
/// fallback is on record, one `dispatch_defer` health line (the fallback counter) per call.
#[test]
fn an_unreadable_payload_on_a_guard_event_fails_closed_and_is_logged() {
    let e = Env::new("unparsed-logged");
    let args = ["hook", "--event", "PreToolUse", "--tool", "Bash"];
    for (label, payload) in [("not JSON", "{bad"), ("empty", "")] {
        let (code, out, err) = e.run(&args, true, payload, true);
        assert_eq!((code, out.as_str()), (2, ""), "{label}: {err:?}");
        assert!(err.contains("could not run the guards for PreToolUse"), "{label}: {err}");
    }
    let log = std::fs::read_to_string(e.state().join(ah_engine::health::log_name())).unwrap_or_default();
    let lines: Vec<&str> = log.lines().filter(|l| l.contains("dispatch_defer") && l.contains("not readable as JSON")).collect();
    assert_eq!(lines.len(), 2, "one fallback line per unreadable payload: {log}");
}

/// Any other event goes on with what it can run, and a usage error there stays the host's non-blocking 64.
#[test]
fn an_event_that_is_not_a_guard_runs_what_it_can() {
    let e = Env::new("open");
    let p = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "SessionStart"}).to_string();
    let (code, _, err) = e.run(&["hook", "--event", "SessionStart"], true, &p, false);
    assert_eq!(code, 0, "no runnable hook, none blocks: {err}");
    let bad = e.dir.join("bad-map.json");
    std::fs::write(&bad, "not json").unwrap();
    let (code, _, _) = e.run(&["hook", "--event", "SessionStart", "--fallback-map", bad.to_str().unwrap()], true, &p, false);
    assert_ne!(code, 2, "a broken map does not block a non-guard event");
    assert_eq!(e.run(&["hook", "--event", "SessionStart", "--host", "nope"], true, &p, true).0, 64);
}

/// A path that used to hand the event to Node answers by itself: a guard event follows its failure mode (an unreadable map:
/// `infra`, closed), never exit 75.
#[test]
fn an_infra_fault_follows_the_failure_mode_and_never_exits_75() {
    let e = Env::new("no-node-infra");
    let missing = e.dir.join("missing-map.json");
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", missing.to_str().unwrap()];
    let (code, out, err) = e.run_with(&args, true, &node_only_bash(&e), true, &[]);
    assert_eq!((code, out.as_str()), (2, ""), "infra is closed: {err}");
    assert!(err.contains("blocked rather than allowed"), "{err}");
    let log = std::fs::read_to_string(e.state().join("ah-engine.log")).unwrap_or_default();
    assert!(log.contains("dispatch_no_node_closed"), "{log}");
}

#[test]
fn dispatcher_stdin_temp_file_is_removed_after_hook_timeout() {
    let e = Env::new("stdin-timeout");
    let map = session_map(&e, "sleep 30", "true");
    let args = ["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()];
    let payload = session_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 1);
    let (code, _, err) = e.run_with(&args, true, &payload, true, &[("AH_ENGINE_DISPATCH_MAX_TIMEOUT_S", "1")]);
    assert_eq!(code, 0, "{err}");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

#[test]
fn over_cap_guard_with_unrunnable_node_hooks_fails_closed() {
    let e = Env::new("stdin-pretool-unrunnable");
    let payload = pretool_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let (code, out, err) = e.run(&["hook", "--event", "PreToolUse"], true, &payload, false);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("could not run the guards") && err.contains("no runnable Node command"), "{err:?}");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

/// An over-cap Stop cannot be sent to the engine, so its guards give no answer. Under the default `guards.failOpenNonSafety` (e1851674)
/// no Stop guard is a safety guard (script.failure_mode_by_check lists none; a test holds that), so each unanswered entry is let through
/// (exit 0, never holding the agent), on record as `dispatch_fail_open`.
#[test]
fn over_cap_stop_active_fails_open_by_default_and_is_logged() {
    let e = Env::new("stdin-stop-active");
    let payload = stop_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let cap = ah_engine::defaults::num("dispatch.stop_block_cap") as usize;
    let codes: Vec<i32> = (0..cap + 2).map(|_| e.run(&["hook", "--event", "Stop"], true, &payload, true).0).collect();
    assert_eq!(codes, vec![0; cap + 2], "an over-cap Stop is never held while the setting is on");
    let log = std::fs::read_to_string(e.state().join("ah-engine.log")).unwrap_or_default();
    assert!(log.contains("dispatch_fail_open"), "the pass is on record: {log}");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

/// With `guards.failOpenNonSafety` off the old contract holds: the engine's own fail-closed block is bounded by the stop-loop cap (the
/// agent is held `dispatch.stop_block_cap` times, then let go), never an endless loop. No Stop guard is a safety guard, so this is the
/// only way an unanswered Stop guard blocks.
#[test]
fn over_cap_stop_active_fails_closed_up_to_the_cap_when_fail_open_is_off() {
    let e = Env::new("stdin-stop-active-off");
    let payload = stop_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let cap = ah_engine::defaults::num("dispatch.stop_block_cap") as usize;
    let off = [("ANTIHALL_FAIL_OPEN_NON_SAFETY", "0")];
    let codes: Vec<i32> = (0..cap + 2).map(|_| e.run_with(&["hook", "--event", "Stop"], true, &payload, true, &off).0).collect();
    let want: Vec<i32> = (0..cap + 2).map(|i| if i < cap { 2 } else { 0 }).collect();
    assert_eq!(codes, want, "an over-cap Stop is held up to the cap, then let go");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

#[test]
fn over_cap_guard_payload_is_closed_not_allowed_even_with_the_plugin_root_set() {
    let e = Env::new("stdin-pretool-closed");
    let payload = pretool_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let (code, out, err) = e.run(&["hook", "--event", "PreToolUse"], true, &payload, true);
    assert_eq!((code, out.as_str()), (2, ""), "{err:?}");
    assert!(err.contains("could not run the guards for PreToolUse"), "{err:?}");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

#[test]
fn small_payloads_do_not_need_a_usable_spool_dir() {
    let e = Env::new("stdin-small-state-file");
    let state_file = e.dir.join("not-a-state-dir");
    std::fs::write(&state_file, "not a dir").unwrap();
    // a payload under the cap never touches the spool: the unusable state dir only sends the event log to stderr
    let payload = bash("ls", &e.dir);
    let (code, out, err) = e.run_with(&["hook", "--event", "PreToolUse"], true, &payload, true, &[("AH_ENGINE_DIR", state_file.to_str().unwrap())]);
    assert_eq!((code, out.as_str()), (0, ""));
    assert!(only_event_lines(&err), "{err:?}");
    let payload = serde_json::json!({"session_id": "e2e", "hook_event_name": "SessionStart", "source": "startup"}).to_string();
    let (code, _, err) = e.run_with(&["hook", "--event", "SessionStart"], true, &payload, true, &[("AH_ENGINE_DIR", state_file.to_str().unwrap())]);
    assert_eq!(code, 0, "{err:?}");
    // the entries without a built-in check are skipped with a note (no hook command exists); nothing mentions a spool
    assert!(!err.contains("spool") && err.lines().all(|l| l.starts_with("anti-hall: skipped SessionStart") || l.split('\t').count() == 4), "{err:?}");
}

/// Stderr holds nothing but event-log lines (`ts<TAB>kind<TAB>code<TAB>detail`): with the state dir unusable, the log
/// falls back to stderr (review finding 9) instead of losing the line.
fn only_event_lines(err: &str) -> bool {
    err.lines().all(|l| l.split('\t').count() == 4 && l.split('\t').next().is_some_and(|ts| ts.parse::<u64>().is_ok()))
}

#[test]
fn over_cap_payload_with_regular_file_spool_dir_follows_event_fail_mode() {
    let e = Env::new("stdin-overcap-state-file");
    let state = e.dir.join("not-a-state-dir");
    std::fs::write(&state, "not a dir").unwrap();
    assert_over_cap_spool_failure_modes(&e, &state, "regular file");
}

#[test]
fn over_cap_payload_with_uncreatable_spool_dir_follows_event_fail_mode() {
    let e = Env::new("stdin-overcap-uncreatable-state");
    let parent = e.dir.join("no-write-parent");
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();
    let state = parent.join("state");
    assert_over_cap_spool_failure_modes(&e, &state, "uncreatable dir");
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn assert_over_cap_spool_failure_modes(e: &Env, state: &Path, ctx: &str) {
    // review finding 3: a payload that cannot be spooled is an infrastructure fault. Nothing can read it back, so the event follows
    // its configured infra failure mode: a guard event is closed (exit 2), any other event skips its hooks with a loud line.
    let payload = pretool_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let (code, out, err) = e.run_with(&["hook", "--event", "PreToolUse"], true, &payload, true, &[("AH_ENGINE_DIR", state.to_str().unwrap())]);
    assert_eq!((code, out.as_str()), (2, ""), "{ctx}: {err:?}");
    assert!(err.contains("could not run the guards for PreToolUse") && err.contains("payload"), "{ctx}: {err:?}");

    let payload = session_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let (code, out, err) = e.run_with(&["hook", "--event", "SessionStart"], true, &payload, true, &[("AH_ENGINE_DIR", state.to_str().unwrap())]);
    assert_eq!((code, out.as_str()), (0, ""), "{ctx}: {err:?}");
    assert!(err.contains("dispatch_spool_unavailable"), "{ctx}: {err:?}");
}

#[test]
fn over_cap_guard_payload_fails_closed_when_anonymous_spool_write_fails() {
    let e = Env::new("stdin-spool-write-guard");
    let payload = pretool_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let (code, out, err) = e.run_with_file_size_limit(&["hook", "--event", "PreToolUse"], true, &payload, true, &[], 1024 * 1024);

    assert_eq!((code, out.as_str()), (2, ""), "{err:?}");
    assert!(err.contains("could not run the guards for PreToolUse") && err.contains("spooled"), "{err:?}");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

#[test]
fn over_cap_non_guard_payload_reports_when_anonymous_spool_write_fails() {
    let e = Env::new("stdin-spool-write-session");
    let payload = session_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let (code, out, err) = e.run_with_file_size_limit(&["hook", "--event", "SessionStart"], true, &payload, true, &[], 1024 * 1024);

    // a SessionStart cannot block: its hooks are skipped with a loud line, never a block
    assert_eq!((code, out.as_str()), (0, ""), "{err:?}");
    assert!(err.contains("spooled"), "{err:?}");
    let log = std::fs::read_to_string(e.state().join(ah_engine::health::log_name())).unwrap();
    assert!(log.contains("dispatch_spool_unavailable"), "{log}");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
}

fn killed_dispatcher_leaves_no_spool_file(signal: i32, tag: &str) {
    let e = Env::new(tag);
    let payload = session_payload_len(ah_engine::defaults::num("client.max_stdin") as usize + 4097);
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(["hook", "--event", "SessionStart"])
        .env_clear()
        // External CARGO_TARGET_DIR builds cannot discover the checkout by walking up from the executable.
        .env("AH_ENGINE_PLUGIN_ROOT", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", e.dir.join("home"))
        .env("AH_ENGINE_DIR", e.state())
        .env("AH_ENGINE_VERSION", "dispatch-e2e")
        .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
        .env("CLAUDE_PLUGIN_ROOT", &e.dir)
        .current_dir(&e.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    // the dispatcher spools everything past the cap and keeps reading until stdin closes: send more than the cap, hold the pipe open
    // so the dispatcher sits in its read with the spool file open, then kill it there
    let writer = std::thread::spawn(move || {
        let sent = stdin.write_all(payload.as_bytes());
        std::thread::sleep(Duration::from_millis(1500)); // the pipe stays open while the signal arrives
        drop(stdin);
        sent
    });
    let spooled = Instant::now();
    while spooled.elapsed() < Duration::from_secs(10)
        && !std::fs::read_to_string(e.state().join(ah_engine::health::log_name())).is_ok_and(|l| l.contains("dispatch_stdin_spooled"))
    {
        // the spool exists once the dispatcher has read past the cap; the log line is written after the read ends, so the wait is bounded
        if writer.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
    unsafe {
        libc::kill(child.id() as libc::pid_t, signal);
    }
    ah_engine::discard::harmless(child.wait());
    ah_engine::discard::harmless(writer.join());
    assert!(e.dispatch_temp_files().is_empty(), "{tag}: temp payload files left behind: {:?}", e.dispatch_temp_names());
}

#[test]
fn anonymous_stdin_spool_disappears_after_sigterm() {
    killed_dispatcher_leaves_no_spool_file(libc::SIGTERM, "stdin-sigterm");
}

#[test]
fn anonymous_stdin_spool_disappears_after_sigkill() {
    killed_dispatcher_leaves_no_spool_file(libc::SIGKILL, "stdin-sigkill");
}

#[test]
fn startup_sweep_removes_only_stale_dispatch_stdin_files() {
    let e = Env::new("stdin-sweep");
    std::fs::create_dir_all(e.state()).unwrap();
    let stale = e.state().join("dispatch-stdin-1000-2000-0.tmp");
    let fresh = e.state().join("dispatch-stdin-1000-2000-1.tmp");
    let other = e.state().join("other.tmp");
    std::fs::write(&stale, "old").unwrap();
    std::fs::write(&fresh, "new").unwrap();
    std::fs::write(&other, "other").unwrap();
    let stale_age = Duration::from_secs(ah_engine::defaults::num("dispatch.spool_stale_s") + 1);
    std::fs::File::options().write(true).open(&stale).unwrap().set_modified(std::time::SystemTime::now() - stale_age).unwrap();
    #[cfg(unix)]
    {
        let link = e.state().join("dispatch-stdin-1000-2000-2.tmp");
        std::os::unix::fs::symlink(&stale, &link).unwrap();
    }

    let map = session_map(&e, "true", "true");
    let args = ["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()];
    let payload = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "SessionStart", "source": "startup"}).to_string();
    assert_eq!(e.run(&args, true, &payload, true).0, 0);
    assert!(!stale.exists(), "stale dispatch stdin file was not swept");
    assert!(fresh.exists(), "fresh dispatch stdin file should be kept");
    assert!(other.exists(), "non-matching file should be kept");
    #[cfg(unix)]
    assert!(std::fs::symlink_metadata(e.state().join("dispatch-stdin-1000-2000-2.tmp")).is_ok(), "symlink should be kept");
}

#[test]
fn dispatcher_stdin_cap_boundaries_are_exact() {
    let e = Env::new("stdin-boundaries");
    let max = ah_engine::defaults::num("client.max_stdin") as usize;
    let spooled =
        |e: &Env| std::fs::read_to_string(e.state().join(ah_engine::health::log_name())).unwrap_or_default().matches("dispatch_stdin_spooled").count();
    // a SessionStart cannot block: at the cap it is read whole in memory, one byte more goes to the spool and is said so
    let args = ["hook", "--event", "SessionStart"];
    let (code, _, err) = e.run(&args, true, &session_payload_len(max), true);
    assert_eq!(code, 0, "{err}");
    assert_eq!(spooled(&e), 0, "a payload of exactly the cap stays in memory");
    let (code, _, err) = e.run(&args, true, &session_payload_len(max + 1), true);
    assert_eq!(code, 0, "{err}");
    assert_eq!(spooled(&e), 1, "one byte more is over the cap");
    assert!(e.dispatch_temp_files().is_empty(), "temp payload files left behind: {:?}", e.dispatch_temp_files());
    // a guard event at the cap is read whole but is too big for the checks to decide (their request limit is far below the stdin
    // cap), and one byte more is spooled: both follow the infra failure mode (closed, stricter than Node, which ran its hooks)
    let args = ["hook", "--event", "PreToolUse"];
    for len in [max, max + 1] {
        let (code, out, err) = e.run(&args, true, &pretool_payload_len(len), true);
        assert_eq!((code, out.as_str()), (2, ""), "{len}: {err}");
        assert!(err.contains("could not run the guards for PreToolUse"), "{len}: {err}");
    }
}

#[test]
fn a_bad_host_is_a_usage_error() {
    let e = Env::new("host");
    let p = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "SessionStart"}).to_string();
    let (code, out, err) = e.run(&["hook", "--event", "SessionStart", "--host", "nope"], true, &p, true);
    assert_eq!((code, out.as_str()), (64, ""));
    assert!(err.contains("nope"));
}

/// D76: the daemon is started by a client whose environment turns the git guard off; a second client without that
/// variable must still be blocked by the same daemon, and a third with it must not be.
#[test]
fn two_clients_with_different_environments_get_answers_for_their_own() {
    let e = Env::new("env");
    let map = e.map(&[]);
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let p = bash(&["git push", "--force origin main"].join(" "), &e.dir);
    let off = [("ANTIHALL_GIT_GUARD", "0")];
    let stable_text = [("ANTIHALL_REPEAT_HINT", "0")];
    // the first call starts the daemon (with the switch off in ITS environment). It is a read-only call: a busy engine (daemon still
    // starting, machine loaded) holds a risky one such as the push below, and this call is only here to give the daemon its environment
    let warm = bash("echo warm", &e.dir);
    let first = e.run_with(&args, false, &warm, true, &off);
    assert_eq!(first.0, 0, "the first call, switch off in its environment: {first:?}");
    // wait until the daemon answers (bounded polling; not an assertion about speed). `metrics` is a read verb every role may run.
    // `ctl` is owner-level: this test's DevSwarm marker selects a harness and its scratch state has no install record, so the role
    // gate fails closed and refuses `ctl ping` whenever the suite itself runs under an agent
    let mut up = false;
    for _ in 0..200 {
        if e.run(&["metrics", "--json"], false, "", true).1.contains("\"requests\"") {
            up = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(up, "the daemon did not come up");
    let guarded = e.run_with(&args, false, &p, true, &stable_text);
    let unguarded = e.run_with(&args, false, &p, true, &off);
    let guarded_again = e.run_with(&args, false, &p, true, &stable_text);
    e.stop();
    assert_eq!(guarded.0, 2, "client without the switch: blocked although the daemon's own environment has it off: {guarded:?}");
    assert_eq!(unguarded, (0, String::new(), String::new()), "client with the switch: allowed");
    assert_eq!(guarded_again, guarded, "the switch of one client does not stick to the daemon");
}

/// The real engine and a payload serde_json rejects (a lone surrogate escape, `{bad`, invalid UTF-8): the engine cannot decide a guard
/// event it cannot read, and no Node hook exists to leave it to, so it fails closed (stricter than Node, which allowed the first two).
/// (With the engine absent the thin client passes the call through: ah-launcher/tests/behaviour.rs.)
#[test]
fn the_engine_fails_closed_on_unparsable_guard_payloads() {
    let e = Env::new("engine-unparsable");
    let surrogate = br#"{"hook_event_name":"PreToolUse","tool_name":"Bash","session_id":"s","cwd":"/tmp","tool_input":{"command":"echo hi \ud83d"}}"#.to_vec();
    let invalid_utf8 =
        b"{\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Bash\",\"session_id\":\"s\",\"cwd\":\"/tmp\",\"tool_input\":{\"command\":\"echo \xffhi\"}}"
            .to_vec();
    let run = |payload: &[u8]| -> (i32, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["hook", "--event", "PreToolUse"])
            .env_clear()
            // External CARGO_TARGET_DIR builds cannot discover the checkout by walking up from the executable.
            .env("AH_ENGINE_PLUGIN_ROOT", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", e.dir.join("home"))
            .env("AH_ENGINE_DIR", e.state())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap(), String::from_utf8_lossy(&o.stderr).to_string())
    };
    for (name, payload) in [("lone surrogate", surrogate), ("not JSON", b"{bad".to_vec())] {
        let r = run(&payload);
        assert_eq!(r.0, 2, "{name}: the engine cannot read the payload, so the guard event is closed: {}", r.1);
        assert!(r.1.contains("could not run the guards for PreToolUse"), "{name}: {}", r.1);
    }
    let (code, err) = run(&invalid_utf8);
    assert_eq!(code, 2, "invalid UTF-8: the engine fails closed (D74), stricter than Node: {err}");
    assert!(err.contains("not valid UTF-8"), "{err}");
}

const NODE_SHIPIT: &str = "echo NODE-RAN >&2; exit 2";

fn shipit_edit(e: &Env) -> String {
    serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "PreToolUse", "tool_name": "Edit", "tool_input": {"file_path": "migrations/a.sql"}}).to_string()
}

/// Review P1: when the forwarded environment cannot stand for the client's (dropped over the cap, or no usable HOME),
/// the checks that read it must defer to Node, never evaluate with no home and default switches (a gate that is on
/// would read as off and the engine would allow what Node blocks).
fn assert_env_incomplete_defers(name: &str, in_process: bool) {
    let e = Env::new(name);
    let map = pretool_map(&e, &[("ship-it-guard", NODE_SHIPIT)], "true");
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let p = shipit_edit(&e);
    let gate = [("ANTIHALL_SHIPIT_GATE", "1")];
    let pad = "x".repeat(70_000);
    let broken = |env: &Env| env.run_with(&args, in_process, &p, true, &[("ANTIHALL_SHIPIT_GATE", "1"), ("ANTIHALL_PAD", pad.as_str())]);
    if in_process {
        let (code, _, err) = e.run_with(&args, true, &p, true, &gate);
        assert!(
            code == 2 && !err.contains(&closed_text("script.msg_env_incomplete")),
            "control: with a whole environment the engine answers itself: {code} {err:?}"
        );
        let (code, _, err) = broken(&e);
        e.stop();
        assert_eq!((code, err.contains(&closed_text("script.msg_env_incomplete"))), (2, true), "an incomplete environment cannot be checked: closed: {err:?}");
        return;
    }
    // warm the daemon: the first call goes through Node, later ones are answered by the daemon
    let mut native = false;
    for _ in 0..50 {
        let (code, _, err) = e.run_with(&args, false, &p, true, &gate);
        if code == 2 && !err.contains(&closed_text("script.msg_unanswered")) {
            native = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(native, "control: the warm daemon answers the gated Edit natively");
    let (code, _, err) = broken(&e);
    e.stop();
    assert_eq!(
        (code, err.contains(&closed_text("script.msg_env_incomplete"))),
        (2, true),
        "daemon: an incomplete environment cannot be checked: closed: {err:?}"
    );
}

#[test]
fn an_environment_dropped_over_the_cap_defers_the_env_reading_checks_in_process() {
    assert_env_incomplete_defers("capdrop-ip", true);
}

#[test]
fn an_environment_dropped_over_the_cap_defers_the_env_reading_checks_through_the_daemon() {
    assert_env_incomplete_defers("capdrop-d", false);
}

#[test]
fn an_empty_home_defers_the_env_reading_checks_in_process_and_through_the_daemon() {
    for in_process in [true, false] {
        let e = Env::new(if in_process { "emptyhome-ip" } else { "emptyhome-d" });
        let map = pretool_map(&e, &[("ship-it-guard", NODE_SHIPIT)], "true");
        let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
        let p = shipit_edit(&e);
        if in_process {
            let extra = [("ANTIHALL_SHIPIT_GATE", "1"), ("HOME", "")];
            let (code, _, err) = e.run_with(&args, true, &p, true, &extra);
            assert_eq!(
                (code, err.contains(&closed_text("script.msg_env_incomplete"))),
                (2, true),
                "an empty HOME cannot be checked in-process: closed: {err:?}"
            );
        } else {
            let gate = [("ANTIHALL_SHIPIT_GATE", "1")];
            wait_for_daemon_native_block(&e, &args, &p, &gate);
            let extra = [("ANTIHALL_SHIPIT_GATE", "1"), ("HOME", "")];
            let (code, _, err) = e.run_with(&args, false, &p, true, &extra);
            assert_eq!(
                (code, err.contains(&closed_text("script.msg_env_incomplete"))),
                (2, true),
                "an empty HOME with a healthy daemon cannot be checked: closed: {err:?}"
            );
        }
        e.stop();
    }
}

// ---- token cuts: the injection gate, through the real daemon -------------------------------------------------------------

fn ups_payload(session: &str) -> String {
    // no working directory: a DevSwarm Primary's tier gate cannot be settled without it, so the native checks hand the prompt to Node
    serde_json::json!({"session_id": session, "hook_event_name": "UserPromptSubmit", "prompt": "hi"}).to_string()
}

/// The additionalContext a UserPromptSubmit dispatch handed the host (empty when it said nothing).
fn context_of(out: &str) -> String {
    serde_json::from_str::<serde_json::Value>(out.trim())
        .ok()
        .and_then(|v| v["hookSpecificOutput"]["additionalContext"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// A daemon that answers (the first call only starts it and is answered by Node, D5): ping until it does.
fn warm(e: &Env, args: &[&str], extra: &[(&str, &str)]) {
    for _ in 0..100 {
        let metrics = e.run(&["metrics", "--json"], false, "", true).1;
        if metrics.contains("\"requests\"") {
            return;
        }
        let _ = e.run_with(args, false, &ups_payload("warm"), true, extra);
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the daemon never came up");
}

/// A UserPromptSubmit payload with a transcript the check can measure growth against.
fn ups_payload_tr(session: &str, transcript: &Path) -> String {
    serde_json::json!({"session_id": session, "hook_event_name": "UserPromptSubmit", "prompt": "hi", "cwd": "/tmp", "transcript_path": transcript}).to_string()
}

#[test]
fn a_repeated_task_reminder_is_cut_through_the_daemon_and_a_new_session_starts_whole() {
    let e = Env::new("inject-gate");
    // The task tracker is native and rations its own reminder (the Node text the gate used to cut no longer exists): the first turn
    // of a session carries the directive, the turns after it say nothing while nothing changed, and a new session starts whole again.
    let tr = e.dir.join("tr.jsonl");
    std::fs::write(&tr, format!("{}\n", serde_json::json!({"type": "user", "message": {"role": "user", "content": "hello"}}))).unwrap();
    let args = ["hook", "--event", "UserPromptSubmit"];
    let on = [("ANTIHALL_INJECT_GATE_TASK_EVERY", "3"), ("ANTIHALL_TASK_TRACKER_TERSE", "0")]; // the full wording the marker reads: the terse wording ships on
    warm(&e, &args, &on);
    let marker = ah_engine::defaults::text("task_tracker.what_full");
    let seen: Vec<String> = (0..5).map(|_| context_of(&e.run_with(&args, false, &ups_payload_tr("sess-on", &tr), true, &on).1)).collect();
    e.stop();
    assert!(seen[0].contains(marker), "the first turn of the session carries the directive: {seen:?}");
    assert!(seen[1..].iter().all(|c| !c.contains(marker)), "the turns after it repeat nothing: {seen:?}");
    // a new session starts whole again
    let e = Env::new("inject-gate-new");
    let tr = e.dir.join("tr.jsonl");
    std::fs::write(&tr, format!("{}\n", serde_json::json!({"type": "user", "message": {"role": "user", "content": "hello"}}))).unwrap();
    warm(&e, &args, &on);
    let first = context_of(&e.run_with(&args, false, &ups_payload_tr("sess-a", &tr), true, &on).1);
    let other = context_of(&e.run_with(&args, false, &ups_payload_tr("sess-b", &tr), true, &on).1);
    e.stop();
    assert!(first.contains(marker) && other.contains(marker), "{first:?} {other:?}");
}

/// The value of the counter `name` in a `metrics --json` document whose labels hold every `want` pair (summed), 0 when absent.
fn counter_in(metrics: &str, name: &str, want: &[(&str, &str)]) -> u64 {
    let v: serde_json::Value = serde_json::from_str(metrics.trim()).unwrap_or_else(|e| panic!("metrics --json is not JSON ({e}): {metrics}"));
    v["metrics"]["counters"]
        .as_array()
        .map(|rows| {
            rows.iter().filter(|r| r["name"] == name && want.iter().all(|(l, x)| r["labels"][*l] == *x)).map(|r| r["value"].as_u64().unwrap_or(0)).sum()
        })
        .unwrap_or(0)
}

/// Plan v3 L05 C3 review P1: the notice-turn counters are bumped where the plan is made (the hook client), so they must reach the
/// DAEMON's metrics, the only ones `ah-engine metrics --json` and the snapshots show. Every notice kind is counted
/// (`notice_turn_matched{kind}`) with the switch off and on; the skipped reminders (`notice_turn_skipped{kind,check}`) only with it on.
#[test]
fn notice_turn_counters_reach_the_daemons_metrics_with_the_switch_off_and_on() {
    let notices = [
        ("notification", "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>"),
        ("mesh_tick", "/Users/someone/.anti-hall/ah-engine/bin/ah-engine mesh inbox tick primary-xxxx --quiet"),
        ("goal_checkin", "Goal check-in: how is the goal going?"),
        ("peer", "<cross-session-message from=\"abc\">hello</cross-session-message>"),
        ("teammate", "<teammate-message teammate_id=\"w1\">done</teammate-message>"),
    ];
    let args = ["hook", "--event", "UserPromptSubmit", "--host", "claude"];
    let e = Env::new("notice-counters");
    warm(&e, &args, &[]);
    let send = |kind: &str, prompt: &str, on: bool| {
        let payload = serde_json::json!({"session_id": format!("notice-{kind}"), "hook_event_name": "UserPromptSubmit", "prompt": prompt}).to_string();
        let extra: &[(&str, &str)] = if on { &[("ANTIHALL_NOTICE_TURNS", "1")] } else { &[] };
        let (code, _, err) = e.run_with(&args, false, &payload, true, extra);
        assert_eq!((code, err.as_str()), (0, ""), "{kind}");
    };
    let metrics = || e.run(&["metrics", "--json"], false, "", true).1;
    for (kind, prompt) in notices {
        send(kind, prompt, false);
    }
    let m = metrics();
    for (kind, _) in notices {
        assert_eq!(counter_in(&m, "notice_turn_matched", &[("kind", kind)]), 1, "{kind}: counted with the switch off: {m}");
    }
    assert_eq!(counter_in(&m, "notice_turn_skipped", &[]), 0, "nothing is skipped with the switch off: {m}");
    for (kind, prompt) in notices {
        send(kind, prompt, true);
    }
    let m = metrics();
    e.stop();
    for (kind, _) in notices {
        assert_eq!(counter_in(&m, "notice_turn_matched", &[("kind", kind)]), 2, "{kind}: counted again with the switch on: {m}");
        for check in ["task-tracker", "procwatch-advisory", "gh-rt-advisory", "switch-notice"] {
            assert_eq!(counter_in(&m, "notice_turn_skipped", &[("kind", kind), ("check", check)]), 1, "{kind}/{check}: skipped once: {m}");
        }
    }
}

/// Copy `from` into `to`, recursively.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_tree(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// `text` without the TOML table `[name]` (up to the next table header).
fn drop_table(text: &str, name: &str) -> String {
    let head = format!("[{name}]\n");
    let at = text.find(&head).unwrap_or_else(|| panic!("{name} not in file"));
    let end = text[at + head.len()..].find("\n[").map_or(text.len(), |n| at + head.len() + n + 1);
    format!("{}{}", &text[..at], &text[end..])
}

/// Review P1 #1: an event whose table row is gone (and whose fallback list is not there for the load check to compare
/// against) is never answered with the neutral no-op: with no Node to hand it to, the guard event follows its configured
/// failure mode (the Stop block is bounded by the stop-loop cap). A thin trigger the fallback list marks empty stays the neutral
/// no-op.
#[test]
fn a_missing_table_row_is_closed_instead_of_allowing() {
    let e = Env::new("norow");
    let plugin = e.dir.join("plugin");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    copy_tree(&src.join("engine"), &plugin.join("engine"));
    let dispatch = plugin.join("engine/defaults/dispatch.toml");
    let text = std::fs::read_to_string(&dispatch).unwrap();
    std::fs::write(&dispatch, drop_table(&text, "dispatch.hooks_claude_Stop")).unwrap();
    // the pristine copy too: a row only the edited copy lost is otherwise taken from it
    crate::common::remove_pristine_bundles(&plugin);
    std::fs::write(plugin.join("engine/defaults.pristine/dispatch.toml"), drop_table(&text, "dispatch.hooks_claude_Stop")).unwrap();
    let done = e.dir.join("done");
    let root = plugin.to_string_lossy().to_string();
    let env = [("AH_ENGINE_PLUGIN_ROOT", root.as_str()), ("AH_ENGINE_DONE_FILE", done.to_str().unwrap()), ("AH_ENGINE_NOSPAWN", "1")];
    let (code, out, err) = e.run_with(&["hook", "--event", "Stop", "--host", "claude"], true, "{}", false, &env);
    assert_eq!(code, 2, "a lost Stop row must not allow: out={out} err={err}");
    assert!(err.contains("no well-formed row for claude Stop"), "{err}");
    // with the plugin's fallback lists present, an event they mark as a thin trigger is the neutral no-op, as in the wrapper
    copy_tree(&src.join("hooks"), &plugin.join("hooks"));
    std::fs::write(&dispatch, &text).unwrap();
    let (code, out, err) = e.run_with(&["hook", "--event", "Notification", "--host", "claude"], true, "{}", false, &env);
    assert_eq!((code, out.as_str()), (0, ""), "a thin trigger stays the neutral no-op: err={err}");
    assert_eq!(std::fs::read_to_string(&done).unwrap(), "0", "the neutral no-op is the answer, so the dispatch is marked done with its code");
}

// ---- several blocks in one dispatch: every block reason reaches the host, in table order --------------------------------------

#[test]
fn two_built_in_blocks_both_reach_the_host_in_table_order() {
    let e = Env::new("two-blocks-pre");
    // git-guard's check and command-guard's check block a force push followed by heavy work in the main thread: the host, running both hooks,
    // would show both reasons, git-guard's first (table order)
    let p = bash(&["git push", "--force origin main && npm test"].join(" "), &e.dir);
    let done = e.dir.join("done");
    let env = [("CLAUDE_CODE_ENTRYPOINT", "cli"), ("AH_ENGINE_DONE_FILE", done.to_str().unwrap())];
    let (code, out, err) = e.run_with(&["hook", "--event", "PreToolUse"], true, &p, true, &env);
    assert_eq!(code, 2, "{out:?} {err:?}");
    // T-1236: the client takes the code from the mark when it has to cut the engine before it leaves
    assert_eq!(std::fs::read_to_string(&done).unwrap(), "2", "the done mark holds the exit code of a block");
    let (git_at, command_at) = (
        err.find(ah_engine::defaults::raw("git.msg_force_push").str_field("what")),
        // the command guard's reason opens with its plain name (guardkit.plain_names): since #857 its rule note outranks the generic
        // headline (guardkit.brief_what) when both do not fit one line, so the headline is not a marker of this reason
        err.find(&format!("{}:", ah_engine::defaults::raw("guardkit.plain_names").str_field("command-guard"))),
    );
    assert!(git_at.is_some() && command_at.is_some() && git_at < command_at, "both reasons, in table order: {err:?}");
}

#[test]
fn a_reminder_that_is_cut_is_no_output_not_an_empty_context() {
    let e = Env::new("inject-gate-empty");
    let tr = e.dir.join("tr.jsonl");
    std::fs::write(&tr, format!("{}\n", serde_json::json!({"type": "user", "message": {"role": "user", "content": "hello"}}))).unwrap();
    let args = ["hook", "--event", "UserPromptSubmit"];
    let on = [("ANTIHALL_INJECT_GATE_TASK_EVERY", "3"), ("ANTIHALL_TASK_TRACKER_TERSE", "0")]; // the full wording the marker reads: the terse wording ships on
    warm(&e, &args, &on);
    let first = e.run_with(&args, false, &ups_payload_tr("sess-empty", &tr), true, &on);
    let second = e.run_with(&args, false, &ups_payload_tr("sess-empty", &tr), true, &on);
    e.stop();
    assert!(context_of(&first.1).contains(ah_engine::defaults::text("task_tracker.what_full")), "{first:?}");
    assert_eq!(second, (0, String::new(), String::new()), "a suppressed reminder prints nothing, not an empty additionalContext");
}

/// L11 (#69): the speculation judge's model call. The daemon cannot wait seconds for a model, so it defers the check; the
/// dispatcher process, which can, runs it itself before any Node hook, in process and through the daemon alike. The Node hook
/// mapped here must never run, the fake `claude` must be called once, and the block is the check's own.
#[test]
fn the_dispatcher_makes_the_speculation_judge_call_itself_after_the_daemon_deferred_it() {
    let e = Env::new("judgecall");
    let home = e.dir.join("home");
    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
    std::fs::write(home.join(".anti-hall/settings.json"), r#"{"jev":{"semanticJudge":true,"judgeBackend":"cli"}}"#).unwrap();
    let bin = e.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    std::fs::write(&claude, "#!/bin/sh\nd=\"$FAKE_CLAUDE_LOG/call-$$\"\nmkdir -p \"$d\"\ncat > \"$d/stdin\"\ncat \"$FAKE_CLAUDE_REPLY\"\n").unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let reply = e.dir.join("reply.txt");
    let answer = serde_json::json!({"is_error": false, "result": r#"{"decision":"block","claim":"the cache is stale"}"#}).to_string();
    std::fs::write(&reply, answer).unwrap();
    let transcript = e.dir.join("t.jsonl");
    std::fs::write(&transcript, format!("{}\n", serde_json::json!({"type": "user", "message": {"role": "user", "content": "why is it slow?"}}))).unwrap();
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> =
        ids.iter().map(|id| (id.clone(), if id == "speculation-judge" { "printf NODE-RAN >&2; exit 0" } else { "true" }.into())).collect();
    let map = e.dir.join("stop-map.json");
    std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
    let args = ["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()];
    let path = format!("{}:{}", bin.display(), path_without_codex());
    let log = e.dir.join("calls");
    let calls = || std::fs::read_dir(&log).map(|d| d.count()).unwrap_or(0);
    let env = [("PATH", path.as_str()), ("FAKE_CLAUDE_LOG", log.to_str().unwrap()), ("FAKE_CLAUDE_REPLY", reply.to_str().unwrap())];
    let payload = |session: &str| {
        serde_json::json!({"session_id": session, "cwd": e.dir, "hook_event_name": "Stop", "transcript_path": transcript, "last_assistant_message": "The cause is the stale cache."})
            .to_string()
    };
    // in process
    let (code, out, err) = e.run_with(&args, true, &payload("jc-1"), true, &env);
    assert_eq!(code, 0, "{out:?} {err:?}");
    assert!(out.contains("\"decision\":\"block\"") && out.contains(ah_engine::defaults::text("speculation_judge.msg_what")), "{out:?} {err:?}");
    assert!(!err.contains("NODE-RAN"), "the Node hook must not run: {err:?}");
    assert_eq!(calls(), 1);
    // through the daemon: the first call may fail open while the daemon starts; a later call is answered by the daemon,
    // which defers this slow check back to the dispatcher without running the Node hook.
    let mut last = (0, String::new(), String::new());
    for i in 0..50 {
        last = e.run_with(&args, false, &payload(&format!("jc-d{i}")), true, &env);
        if last.1.contains("\"decision\":\"block\"") && !last.2.contains("NODE-RAN") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    e.stop();
    assert!(
        last.1.contains("\"decision\":\"block\"") && last.1.contains(ah_engine::defaults::text("speculation_judge.msg_what")) && !last.2.contains("NODE-RAN"),
        "{last:?}"
    );
    assert!(calls() >= 2, "the dispatcher made the call for the daemon-deferred check: {}", calls());
    let tel = std::fs::read_to_string(home.join(".anti-hall/logs/judge-calls.ndjson")).unwrap();
    assert!(tel.lines().all(|l| l.contains("\"integration\":\"speculation\"") && l.contains("\"decision\":\"block\"")) && tel.lines().count() >= 2, "{tel}");
}

/// The daemon's ACK(res) wait (`wire.res_wait_ms`) covers the hand-over of its answers, not the dispatcher's own work after them
/// (a model call it makes itself, Node hooks, combining). Live20: every Stop whose deferred speculation-judge call outlasted the
/// wait was logged as an `undelivered_verdict` fail-open (and flipped the engine to degraded) although the block reached stdout;
/// the late ACK(res) then hit the socket the daemon had already closed (`client_ack_res write_failed: Invalid argument`, macOS).
#[test]
fn a_dispatcher_that_works_on_after_the_reply_still_confirms_the_daemon_verdict() {
    let e = Env::new("resafter");
    let home = e.dir.join("home");
    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
    std::fs::write(home.join(".anti-hall/settings.json"), r#"{"jev":{"semanticJudge":true,"judgeBackend":"cli"}}"#).unwrap();
    let bin = e.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    // the model call outlasts the daemon's ACK(res) wait by a wide margin
    let slow = ah_engine::defaults::millis("wire.res_wait_ms") * 3;
    std::fs::write(&claude, format!("#!/bin/sh\ncat >/dev/null\nsleep {:.3}\ncat \"$FAKE_CLAUDE_REPLY\"\n", slow.as_secs_f64())).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let reply = e.dir.join("reply.txt");
    let answer = serde_json::json!({"is_error": false, "result": r#"{"decision":"block","claim":"the cache is stale"}"#}).to_string();
    std::fs::write(&reply, answer).unwrap();
    let transcript = e.dir.join("t.jsonl");
    std::fs::write(&transcript, format!("{}\n", serde_json::json!({"type": "user", "message": {"role": "user", "content": "why is it slow?"}}))).unwrap();
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
    let map = e.dir.join("stop-map.json");
    std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
    let args = ["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()];
    let path = format!("{}:{}", bin.display(), path_without_codex());
    let env = [("PATH", path.as_str()), ("FAKE_CLAUDE_REPLY", reply.to_str().unwrap())];
    let payload = |session: &str| {
        serde_json::json!({"session_id": session, "cwd": e.dir, "hook_event_name": "Stop", "transcript_path": transcript, "last_assistant_message": "The cause is the stale cache."})
            .to_string()
    };
    let log = || std::fs::read_to_string(e.state().join("ah-engine.log")).unwrap_or_default();
    let caps = e.state().join(ah_engine::defaults::text("wire.caps_file"));
    // the first calls may fail open while the daemon starts; a call made once it announced the ack protocol is the one under test
    let mut last = (0, String::new(), String::new());
    for i in 0..50 {
        let ack_mode = caps.exists();
        last = e.run_with(&args, false, &payload(&format!("ra-{i}")), true, &env);
        if ack_mode && last.1.contains("\"decision\":\"block\"") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // the daemon decides about the ACK(res) within its wait; give it that and a margin before reading its log
    std::thread::sleep(ah_engine::defaults::millis("wire.res_wait_ms") * 2);
    let health = log();
    e.stop();
    assert!(last.1.contains("\"decision\":\"block\"") && last.1.contains(ah_engine::defaults::text("speculation_judge.msg_what")), "{last:?}");
    assert!(!health.contains("\tundelivered_verdict\t"), "a verdict that reached stdout is not undelivered:\n{health}");
    assert!(!health.contains("\tclient_ack_res\t"), "the ACK(res) reaches the daemon:\n{health}");
}

// ---- a slow daemon reply is late, not down (R0 P0: guards failed open for 3 s after one reply past the deadline) ---------

/// A stub daemon that answers connection `i` after `script[i].0` ms with `script[i].1` (the last step repeats); every
/// connection is handled on its own thread and counted when its request has been read.
struct ScriptedDaemon {
    alive: Arc<AtomicBool>,
    seen: Arc<std::sync::atomic::AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScriptedDaemon {
    fn seen(&self) -> usize {
        self.seen.load(Ordering::Acquire)
    }
}

impl Drop for ScriptedDaemon {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _join_result = t.join();
        }
    }
}

fn scripted_daemon(e: &Env, script: Vec<(u64, ah_engine::frame::Kind, &'static str)>) -> ScriptedDaemon {
    scripted_daemon_gated(e, script, false)
}

fn scripted_daemon_gated(e: &Env, script: Vec<(u64, ah_engine::frame::Kind, &'static str)>, wait_for_late: bool) -> ScriptedDaemon {
    std::fs::create_dir_all(e.state()).unwrap();
    // The late note is now written after the exchange. Synchronize with
    // the client's progress read instead. A FIFO writer can open only when
    // stalled() has reached peer_progress after the read timeout.
    let peers = e.state().join(ah_engine::defaults::text("files.heartbeat_peers"));
    if wait_for_late {
        let path = std::ffi::CString::new(peers.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a live, NUL-terminated path in this fixture's private state.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    }
    let sock = ah_engine::paths::socket_in(&e.state());
    ah_engine::discard::harmless(std::fs::remove_file(&sock));
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    listener.set_nonblocking(true).unwrap();
    let alive = Arc::new(AtomicBool::new(true));
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (a, s) = (Arc::clone(&alive), Arc::clone(&seen));
    // a daemon that is working: a fresh heartbeat naming the singleton lock holder, with a progress age of 0 (the file a real daemon's
    // watchdog rewrites each tick). A client past its deadline waits for a late reply only while the daemon shows progress. The pid is
    // this test process with no recorded start time, so nothing can ever signal it.
    let (hb, pid) = (e.state().join("daemon.heartbeat"), std::process::id());
    std::fs::write(&hb, format!("{pid}\n\n\n{}\n{:010}\n", e.state().display(), 0)).unwrap();
    std::fs::write(ah_engine::paths::lock_for(&sock), pid.to_string()).unwrap();
    let thread = std::thread::spawn(move || {
        let mut last_beat = Instant::now();
        while a.load(Ordering::Acquire) {
            if last_beat.elapsed() >= Duration::from_millis(100) {
                last_beat = Instant::now();
                if let Ok(f) = std::fs::File::options().write(true).open(&hb) {
                    ah_engine::discard::harmless(f.set_modified(std::time::SystemTime::now()));
                }
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let i = s.fetch_add(1, Ordering::AcqRel);
                    let (delay, kind, body) = script[i.min(script.len() - 1)];
                    let peers = peers.clone();
                    std::thread::spawn(move || {
                        stream.set_nonblocking(false).unwrap();
                        let mut req = Vec::new();
                        ah_engine::discard::harmless(stream.read_to_end(&mut req));
                        let progress = if wait_for_late {
                            use std::os::unix::fs::OpenOptionsExt;
                            let until = Instant::now() + common::scaled(Duration::from_secs(5));
                            loop {
                                match std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(&peers) {
                                    Ok(writer) => break Some(writer),
                                    Err(err) if err.raw_os_error() == Some(libc::ENXIO) && Instant::now() < until => {
                                        std::thread::sleep(Duration::from_millis(1));
                                    }
                                    Err(err) => panic!("waiting for the client progress read: {err}"),
                                }
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(delay));
                            None
                        };
                        ah_engine::discard::harmless(stream.write_all(&ah_engine::frame::encode(kind, body)));
                        // Release the reader only after the verdict is buffered.
                        drop(progress);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
    });
    ScriptedDaemon { alive, seen, thread: Some(thread) }
}

const FAST_OK: (u64, ah_engine::frame::Kind, &str) = (0, ah_engine::frame::Kind::Ok, "[]");
/// A reply that comes after the whole wait window (`AH_ENGINE_SLOW_FALLBACK_MAX_MS` 700 less the 400 ms margin = 300 ms in these tests).
const NEVER: (u64, ah_engine::frame::Kind, &str) = (9000, ah_engine::frame::Kind::Ok, "[]");
const WINDOW: (&str, &str) = ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "700");

/// One blocking-guard dispatch against the stub with a 100 ms client deadline.
fn slow_call(e: &Env, map: &Path, extra: &[(&str, &str)]) -> (i32, String, String) {
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let mut env = vec![("AH_ENGINE_DEADLINE_MS", "100"), ("AH_ENGINE_NOSPAWN", "1")];
    env.extend_from_slice(extra);
    e.run_with(&args, false, &bash("ls", &e.dir), true, &env)
}

fn engine_log(e: &Env) -> String {
    std::fs::read_to_string(e.state().join("ah-engine.log")).unwrap_or_default()
}

#[test]
fn a_late_reply_is_waited_for_and_never_runs_the_node_hooks_twice() {
    let e = Env::new("slow-not-down");
    let marker = e.dir.join("node-ran");
    let map = event_map(&e, "PreToolUse", &format!("touch {}; echo NODEBLOCK >&2; exit 2", marker.display()), "true");
    // Reply only after the client has entered its late-reply wait, independent of scheduler timing.
    let d = scripted_daemon_gated(&e, vec![FAST_OK], true);
    let (code, _, _) = slow_call(&e, &map, &[("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "1500")]); // window 1100 ms
    assert_eq!(d.seen(), 1, "the call reaches the daemon exactly once");
    assert!(engine_log(&e).contains("\tclient_late\t"), "{}", engine_log(&e));
    assert!(!engine_log(&e).contains("\tclient_slow\t"), "a reply inside the window is not a slow call: {}", engine_log(&e));
    assert!(!marker.exists(), "the late daemon reply must not run the Node hook");
    let _ = code; // the dispatch decision on a "[]" answer is not what this test pins
}

#[test]
fn a_reply_that_never_comes_fails_open_without_node_and_counts_in_the_slow_streak() {
    let e = Env::new("slow-never");
    let marker = e.dir.join("node-ran");
    let map = event_map(&e, "PreToolUse", &format!("touch {}; echo NODEBLOCK >&2; exit 2", marker.display()), "true");
    let d = scripted_daemon(&e, vec![NEVER, NEVER]);
    let t = Instant::now();
    let (code, out, err) = slow_call(&e, &map, &[WINDOW, ("AH_ENGINE_SLOW_DOWN_N", "2")]);
    assert_eq!((code, out.as_str()), (0, ""), "no reply in the window: fail open");
    assert!(err.contains("went through unchecked"), "the session is told once (#229): {err:?}");
    assert!(t.elapsed() < common::scaled(Duration::from_millis(7000)), "bounded by the window, not the daemon: {:?} {}", t.elapsed(), engine_log(&e));
    assert!(!marker.exists(), "the Node hook must not run for a call the daemon may have processed");
    assert!(engine_log(&e).contains("\tclient_slow\t"), "{}", engine_log(&e));
    assert!(!e.state().join("daemon.slow.until").exists(), "one slow call must not mark the daemon slow");
    let (code, _, err) = slow_call(&e, &map, &[WINDOW, ("AH_ENGINE_SLOW_DOWN_N", "2")]);
    assert_eq!((code, err.as_str()), (0, ""), "the same session is not told twice");
    assert!(!marker.exists());
    assert!(e.state().join("daemon.slow.until").exists(), "two slow calls in a row mark the daemon slow (#901): {}", engine_log(&e));
    assert!(!e.state().join("daemon.down.until").exists(), "a loaded daemon is never marked down (#901)");
    assert_eq!(d.seen(), 2);
}

/// Codex P2 on #473: every fail-closed check the dispatch table can time out on resolves (client.timeout_skip_name_key_by_check, else
/// its own id) to a name that some guard really answers to in skip.json, so a valid skip always unblocks a timed-out check. The
/// `command` check once fell back to `command` while its guard's name is `command-guard`. (Fail-open checks pass on a timeout anyway.)
#[test]
fn every_timeout_failing_closed_check_resolves_to_a_known_skip_name() {
    let known: std::collections::BTreeSet<&str> =
        ah_engine::defaults::all().iter().filter(|e| e.key.ends_with("guard_name") || e.key.ends_with("skip_name")).filter_map(|e| e.value.as_str()).collect();
    let names = ah_engine::defaults::raw("client.timeout_skip_name_key_by_check");
    let mut checks = std::collections::BTreeSet::new();
    for host in ah_engine::dispatch::table::hosts() {
        for ev in ah_engine::dispatch::table::events(host) {
            checks.extend(ah_engine::dispatch::table::entries(host, ev).into_iter().filter_map(|x| x.check));
        }
    }
    let closed = ah_engine::defaults::text("script.failure_mode_closed");
    let bad: Vec<String> = checks
        .iter()
        .filter(|c| ah_engine::script::failure_mode(c) == closed)
        .filter_map(|c| {
            let name = names.get(c.as_str()).and_then(|v| v.as_str()).map_or(c.clone(), |k| ah_engine::defaults::text(k).to_string());
            (!known.contains(name.as_str())).then(|| format!("{c} -> {name}"))
        })
        .collect();
    assert!(bad.is_empty(), "fail-closed checks whose resolved skip name no guard answers to: {bad:?}");
    for (check, key) in names.as_table().unwrap() {
        let key = key.as_str().unwrap();
        assert!(ah_engine::defaults::has(key) && known.contains(ah_engine::defaults::text(key)), "mapping {check} -> {key} names no known skip name");
    }
}

/// The older `ah-engine hook` path without `--event` (no dispatch table: the daemon dispatches) knows no entries, so no check policy
/// can apply; a timeout there passes, and only the dispatcher path (`--event`, what ah-hook runs) answers by policy. Pinned so a change
/// of either is deliberate. A call in no hold class passes (#901: a call in one is held, see the next test).
#[test]
fn the_legacy_hook_path_without_event_passes_a_timeout() {
    let e = Env::new("slow-legacy");
    let _d = scripted_daemon(&e, vec![NEVER]);
    let (code, _, err) = e.run_with(&["hook"], false, &bash("ls", &e.dir), true, &[("AH_ENGINE_DEADLINE_MS", "100"), ("AH_ENGINE_NOSPAWN", "1"), WINDOW]);
    assert_eq!(code, 0, "{err:?}");
}

/// #901/#908: the same timeout on the legacy path holds a call in a hold class of `dispatch.capacity_hold` (a force push), exit 2 with the
/// configured notice, never a pass: blocks protect without disrupting, so only the risky call is held.
#[test]
fn the_legacy_hook_path_without_event_holds_a_risky_call_on_a_timeout() {
    let e = Env::new("slow-legacy-hold");
    let _d = scripted_daemon(&e, vec![NEVER]);
    let (code, _, err) = e.run_with(
        &["hook"],
        false,
        &bash("git push --force origin main", &e.dir),
        true,
        &[("AH_ENGINE_DEADLINE_MS", "100"), ("AH_ENGINE_NOSPAWN", "1"), WINDOW],
    );
    assert_eq!(code, 2, "{err:?}");
    let fixed = ah_engine::defaults::text("dispatch.msg_capacity_hold");
    let lead = fixed.split('{').next().unwrap_or("");
    assert!(err.contains(lead.trim()), "the configured hold notice: {err:?}");
}

/// A daemon reply for a Bash PreToolUse call of `cmd` that answers each built-in check `decide` gives a code for (2 blocks with
/// DAEMONBLOCK) and gives no answer at all for the rest: a partial reply.
fn partial_reply(e: &Env, cmd: &str, decide: impl Fn(&str) -> Option<i32>) -> &'static str {
    use ah_engine::dispatch::native::{Answer, encode};
    let valid: serde_json::Value = serde_json::from_str(&bash(cmd, &e.dir)).unwrap();
    let answers: Vec<(String, Answer)> = ah_engine::dispatch::table::select("claude", "PreToolUse", &valid, Some("Bash"))
        .into_iter()
        .filter_map(|x| {
            let code = decide(x.check.as_deref()?)?;
            let err = if code == 2 { "DAEMONBLOCK\n" } else { "" };
            let r = ah_engine::dispatch::combine::HookResult { id: x.id.clone(), code: Some(code), out: String::new(), err: err.into() };
            Some((x.id, Answer::Decided(r, Vec::new())))
        })
        .collect();
    Box::leak(encode(&answers).into_boxed_str())
}

fn is_closed(check: &str) -> bool {
    ah_engine::script::failure_mode(check) == ah_engine::defaults::text("script.failure_mode_closed")
}

/// The fixed middle of the could-not-run notice (`script.msg_guard_down` between its first two placeholders).
fn guard_down_mid() -> String {
    let tmpl = ah_engine::defaults::text("script.msg_guard_down");
    tmpl.split('{').nth(1).and_then(|s| s.split('}').nth(1)).unwrap().to_string()
}

/// Codex P2 on #473: a partial reply (git denies, the open checks such as coordinator-work-guard give no answer) blocks with the
/// git denial AND tells the could-not-run notice beside it, once (never one line per unanswered check); the stamp is keyed by
/// session and event family, so the same session's first unanswered Stop check still gets its own first notice.
#[test]
fn a_partial_reply_tells_one_notice_beside_the_block_and_a_later_stop_still_gets_its_first() {
    let e = Env::new("partial-notice");
    assert!(!is_closed("coordinator-work-guard"), "the unanswered check of this test is an open one");
    let body = partial_reply(&e, "git push --force origin main", |c| {
        if !is_closed(c) {
            None
        } else if c == "git" {
            Some(2)
        } else {
            Some(0)
        }
    });
    assert!(!body.contains("coordinator-work-guard"), "coordinator-work-guard gets no answer: {body}");
    let ok = ah_engine::frame::Kind::Ok;
    let _d = scripted_daemon(&e, vec![(0, ok, body), (0, ok, body), (0, ok, "[]"), (0, ok, "[]")]);
    let pre = ["hook", "--event", "PreToolUse"];
    let env = [("AH_ENGINE_NOSPAWN", "1")];
    let mid = guard_down_mid();
    let (code, out, err) = e.run_with(&pre, false, &bash("git push --force origin main", &e.dir), true, &env);
    assert_eq!(code, 2, "the git denial still blocks: out={out:?} err={err:?}");
    assert!(err.contains("DAEMONBLOCK"), "{err:?}");
    assert_eq!(err.matches(&mid).count(), 1, "ONE could-not-run notice beside the block, not one per unanswered check: {err:?}");
    let (code, _, err) = e.run_with(&pre, false, &bash("git push --force origin main", &e.dir), true, &env);
    assert_eq!(code, 2, "{err:?}");
    assert!(!err.contains(&mid), "once per session and event family: {err:?}");
    let stop = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "Stop", "stop_hook_active": false}).to_string();
    // an exit-0 Stop carries it as its systemMessage (stdout), the channel the host shows on a pass
    let (_, out, err) = e.run_with(&["hook", "--event", "Stop"], false, &stop, true, &env);
    assert_eq!(format!("{out}{err}").matches(&mid).count(), 1, "the Stop family's first unanswered check is told once: out={out:?} err={err:?}");
    let (_, out, err) = e.run_with(&["hook", "--event", "Stop"], false, &stop, true, &env);
    assert!(!out.contains(&mid) && !err.contains(&mid), "and not again: out={out:?} err={err:?}");
}

/// The owner contract (roadmap C9): a timed-out call passes with ONE notice per session and event family, so a timeout on
/// PreToolUse never silences the first notice of a timed-out Stop of the same session.
#[test]
fn a_timeout_notice_is_once_per_session_and_event_family() {
    let e = Env::new("slow-family");
    let _d = scripted_daemon(&e, vec![NEVER]);
    let env = [("AH_ENGINE_DEADLINE_MS", "100"), ("AH_ENGINE_NOSPAWN", "1"), WINDOW, ("AH_ENGINE_SLOW_DOWN_N", "9")];
    let unchecked = "went through unchecked";
    let stop = serde_json::json!({"session_id": "e2e", "cwd": e.dir, "hook_event_name": "Stop", "stop_hook_active": false}).to_string();
    let calls: Vec<(i32, bool)> = [("PreToolUse", bash("ls -la", &e.dir)), ("PreToolUse", bash("ls", &e.dir)), ("Stop", stop.clone()), ("Stop", stop)]
        .iter()
        .map(|(ev, p)| {
            let (code, out, err) = e.run_with(&["hook", "--event", ev], false, p, true, &env);
            assert!(out.is_empty(), "{ev}: {out:?}");
            (code, err.matches(unchecked).count() == 1)
        })
        .collect();
    assert_eq!(calls, [(0, true), (0, false), (0, true), (0, false)], "each call passes; each family is told once");
}

#[test]
fn consecutive_slow_calls_mark_a_wedged_daemon_down_and_a_normal_reply_resets_the_count() {
    let e = Env::new("slow-streak");
    let map = event_map(&e, "PreToolUse", "echo NODEBLOCK >&2; exit 2", "true");
    let n = [WINDOW, ("AH_ENGINE_SLOW_DOWN_N", "2")];
    // slow, normal, slow: the normal reply in between resets the count, so nothing is marked
    let d = scripted_daemon(&e, vec![NEVER, FAST_OK, NEVER, NEVER]);
    for _ in 0..3 {
        slow_call(&e, &map, &n);
    }
    assert!(!e.state().join("daemon.slow.until").exists(), "{}", engine_log(&e));
    // the second slow in a row trips it
    let (code, _, err) = slow_call(&e, &map, &n);
    assert_eq!((code, err.as_str()), (0, ""), "a slow call fails open");
    assert!(e.state().join("daemon.slow.until").exists(), "two slow calls in a row mark the daemon slow (#901): {}", engine_log(&e));
    // marked slow: the next call does not reach the daemon
    let before = d.seen();
    slow_call(&e, &map, &n);
    assert_eq!(d.seen(), before);
}

/// The git check's inline-shell nesting cap is the plugin's `git.inline_depth`, not a number in the script: the same force push
/// one `bash -c` deep is blocked under the shipped value and is no longer followed into once the setting is lowered to 0.
#[test]
fn the_git_inline_depth_comes_from_the_plugin_config() {
    let e = Env::new("git-inline-depth");
    let plugin = e.dir.join("plugin");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    copy_tree(&src.join("engine"), &plugin.join("engine"));
    let map = e.map(&[("merge-gate", CTX_MERGE_GATE)]);
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let root = plugin.to_string_lossy().to_string();
    let env = [("AH_ENGINE_PLUGIN_ROOT", root.as_str()), ("AH_ENGINE_NOSPAWN", "1")];
    let p = bash("bash -c 'git push --force origin main'", &e.dir);
    let (code, out, err) = e.run_with(&args, true, &p, true, &env);
    assert_eq!(code, 2, "shipped git.inline_depth follows the inline shell: out={out} err={err}");
    assert!(err.contains("force push"), "{err}");
    // the setting is read from the plugin file: raising it there is honoured (a four-shell-deep push is followed only then)
    let deep = bash(INLINE_PUSH_DEEP, &e.dir);
    let (code, _, err) = e.run_with(&args, true, &deep, true, &env);
    assert_eq!(code, 0, "shipped depth does not follow four shells down: {err}");
    for dir in ["engine/defaults", "engine/defaults.pristine"] {
        let f = plugin.join(dir).join("git.toml");
        let text = crate::common::defaults_text(&plugin, dir, "git.toml");
        let at = text.find("[git.inline_depth]").unwrap();
        let v = at + text[at..].find("value = 3").unwrap();
        std::fs::write(&f, format!("{}value = 5{}", &text[..v], &text[v + "value = 3".len()..])).unwrap();
    }
    let (code, out, err) = e.run_with(&args, true, &deep, true, &env);
    assert_eq!(code, 2, "git.inline_depth = 5 in the plugin follows it: out={out} err={err}");
}

const INLINE_PUSH: &str = "bash -c 'git push --force origin main'";
const INLINE_PUSH_DEEP: &str = r#"bash -c "bash -c \"bash -c 'bash -c \\\"git push --force origin main\\\"'\"""#;
const LAUNCHER_WRITE: &str = r#"A="$HOME/.anti-hall/bin/ah-hook"; B="$A"; printf x > "$B""#;
const LAUNCHER_WRITE_LONG: &str = r#"A="$HOME/.anti-hall/bin/ah-hook"; B="$A"; C="$B"; D="$C"; E="$D"; F="$E"; printf x > "$F""#;

/// One Bash command through the merge-gate context with the plugin's `git.<key>` rewritten to `value` in both default sets (the
/// in-process hook reads the plugin files, not the user layer): (exit code, stderr). `key = None` leaves the plugin as shipped.
fn git_cfg_run(name: &str, set: Option<(&str, i64)>, cmd: &str) -> (i32, String) {
    let e = Env::new(name);
    let plugin = e.dir.join("plugin");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    copy_tree(&src.join("engine"), &plugin.join("engine"));
    if let Some((key, value)) = set {
        for dir in ["engine/defaults", "engine/defaults.pristine"] {
            let f = plugin.join(dir).join("git.toml");
            let text = crate::common::defaults_text(&plugin, dir, "git.toml");
            let at = text.find(&format!("[git.{key}]")).unwrap();
            let v = at + text[at..].find("\nvalue = ").unwrap() + "\nvalue = ".len();
            let end = v + text[v..].find('\n').unwrap();
            std::fs::write(&f, format!("{}{value}{}", &text[..v], &text[end..])).unwrap();
        }
        crate::common::remove_pristine_bundles(&plugin);
    }
    let map = e.map(&[("merge-gate", CTX_MERGE_GATE)]);
    let args = ["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()];
    let root = plugin.to_string_lossy().to_string();
    let env = [("AH_ENGINE_PLUGIN_ROOT", root.as_str()), ("AH_ENGINE_NOSPAWN", "1")];
    let (code, _out, err) = e.run_with(&args, true, &bash(cmd, &e.dir), true, &env);
    (code, err)
}

/// A security scan's depth is bounded below by the plugin's own `min` (the pre-config literal): a value under it is clamped up to
/// it or rejected, so it never loosens the scan.
#[test]
fn a_git_scan_depth_below_its_minimum_never_loosens_the_scan() {
    for (key, cmd) in [("inline_depth", INLINE_PUSH), ("var_hops", LAUNCHER_WRITE), ("heredoc_levels", INLINE_PUSH)] {
        let (code, err) = git_cfg_run(&format!("git-min-base-{key}"), None, cmd);
        assert_eq!(code, 2, "{key}: shipped value blocks: {err}");
        let (code, err) = git_cfg_run(&format!("git-min-zero-{key}"), Some((key, 0)), cmd);
        // a plugin file whose value is under its own minimum is invalid: the hook is unavailable (75), never an allow
        assert!(code != 0 && err.contains("outside min"), "{key} = 0 in the plugin file is rejected, not followed: code={code} {err}");
    }
}

/// Raising above the minimum is honoured: a five-hop variable chain and a four-shell push are followed only once the value is raised.
#[test]
fn a_larger_valid_git_scan_depth_is_accepted_and_follows_deeper() {
    let (code, _) = git_cfg_run("git-long-default", None, LAUNCHER_WRITE_LONG);
    assert_eq!(code, 0, "the shipped hop cap does not follow a five-hop chain");
    let (code, err) = git_cfg_run("git-long-8", Some(("var_hops", 8)), LAUNCHER_WRITE_LONG);
    assert_eq!(code, 2, "var_hops = 8 follows it: {err}");
    let (code, _) = git_cfg_run("git-deep-default", None, INLINE_PUSH_DEEP);
    assert_eq!(code, 0, "the shipped depth does not follow four shells down");
    let (code, err) = git_cfg_run("git-deep-5", Some(("inline_depth", 5)), INLINE_PUSH_DEEP);
    assert_eq!(code, 2, "inline_depth = 5 follows it: {err}");
}

/// Every file below `dir` that holds `word`.
fn files_holding(dir: &Path, word: &str, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files_holding(&p, word, out);
        } else if std::fs::read(&p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(word)) {
            out.push(p);
        }
    }
}

/// The recap a chat shows after a clear is the owner's conversation: through a real daemon the answer holds it, and nothing the engine
/// keeps or serves does (the guard_blocks rows the web page and `query` read, the databases, the logs).
#[test]
fn the_shown_recap_reaches_the_chat_and_no_store_or_log() {
    const WORD: &str = "zirconiumkettle";
    let args = ["hook", "--event", "UserPromptSubmit", "--host", "claude"];
    let (chat, nonce) = ("chat-aaaa1111", "0123456789abcdef");
    let extra = [("ORCA_AGENT_SESSION_ID", chat), ("ORCA_STRUCTURED_SESSION", "1"), ("CLAUDE_CODE_ENTRYPOINT", "orca"), ("DEVSWARM_REPO_ID", "")]; // no DevSwarm here: the chat is Orca's
    let e = Env::new("recap-store");
    let recap = e.dir.join(format!("home/.anti-hall/auto-rotate/recap-{chat}.json"));
    std::fs::create_dir_all(recap.parent().unwrap()).unwrap();
    std::fs::write(&recap, serde_json::json!({"key": chat, "sessionId": "s0", "nonce": nonce, "text": format!("the {WORD} is teal")}).to_string()).unwrap();
    warm(&e, &args, &extra);
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let prompt = ah_engine::defaults::render("clear_recap.trigger", &[("chat", &chat), ("nonce", &nonce)]);
    let payload = serde_json::json!({"session_id": "s1", "hook_event_name": "UserPromptSubmit", "cwd": e.dir, "prompt": prompt}).to_string();
    let (code, out, err) = e.run_with(&args, false, &payload, true, &extra);
    let answer: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|x| panic!("{x}: {code} {out} {err}"));
    assert_eq!((answer["decision"].as_str(), answer["reason"].as_str()), (Some("block"), Some(format!("the {WORD} is teal").as_str())), "{out}");
    let kept = std::cell::RefCell::new(String::new());
    let until = Instant::now() + Duration::from_secs(20);
    while !kept.borrow().contains("clear-recap") && Instant::now() < until {
        *kept.borrow_mut() = e.run(&["query", "guard_blocks", "--json"], false, "", true).1;
        std::thread::sleep(Duration::from_millis(200));
    }
    e.stop();
    let kept = kept.into_inner();
    assert!(kept.contains("clear-recap") && kept.contains(ah_engine::defaults::text("telemetry.block_withheld_text")) && !kept.contains(WORD), "{kept}");
    let mut held = vec![];
    files_holding(&e.dir, WORD, &mut held);
    assert_eq!(held, [recap]);
}

/// The daily `maintain` job removes the recap files past their age.
#[test]
fn maintain_removes_an_old_recap_file() {
    let e = Env::new("recap-maintain");
    let dir = e.dir.join("home/.anti-hall/auto-rotate");
    std::fs::create_dir_all(&dir).unwrap();
    let (old, young) = (dir.join("recap-chat-aaaa1111.json"), dir.join("recap-chat-bbbb2222.json"));
    for f in [&old, &young] {
        std::fs::write(f, "{}").unwrap();
    }
    let month = Duration::from_secs(30 * 24 * 3600);
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - month).unwrap();
    // as the scheduler runs it: under no harness
    let (_, out, err) = e.run_with(&["maintain"], true, "", true, &[("DEVSWARM_REPO_ID", "")]);
    assert!(!old.exists() && young.exists(), "{out} {err}");
}
