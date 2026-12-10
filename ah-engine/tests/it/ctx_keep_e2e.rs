//! The per-event context budget (plan v3 L12 / C2, `context.injectGateNoSpill`) end to end: real SessionStart and UserPromptSubmit
//! payloads through the dispatcher (`ah-engine hook --event <Event> --host claude|codex`, in-process), the real checks answering, a
//! scratch home and state directory.
//!
//! The shipped budgets (3000 and 9000 characters) are far above what a quiet session sends, so each test runs against a copy of the
//! plugin's `engine/defaults` whose `ctx_keep.toml` budget is small and whose `dispatch.context_pin_priority` is set per test (85 pins the task-tracker
//! reminder and leaves the session-switch notice droppable; 1000 pins nothing); the rest of the plugin is linked, not copied. That is exactly how a shipped TOML is tuned.
//!
//! * Switch on, contexts over the budget: the lowest-priority context is dropped, the highest stays, no pointer line is in the
//!   answer and no file is written to the context-spill directory.
//! * Switch on, contexts within the budget: the answer is the switch-off answer.
//! * Switch off: the answer carries the context the switch on drops.
//!
//! The two per-turn reminders used are the task-tracker one (priority 85) and the session-switch notice (60): `ANTIHALL_AGENT_SPAWN_AVAILABLE=off`
//! makes the notice fire on both hosts. (Verify-first is no longer injected per turn, so it is not part of these fixtures.)
//!
//! The prompt digest (`context.promptDigest`, on by default) is off in every run here (`ANTIHALL_PROMPT_DIGEST=0`): this file tests
//! the budget, not the digest.
//!
//! The counters are unit-tested in `src/dispatch/ctxkeep.rs` (`metrics::bumped_on_this_thread`); this dispatcher runs in a child
//! process, so the end-to-end test reads what it queued for the daemon, the `counter` events in the telemetry inbox
//! (`ctx_keep_counters_reach_the_daemon_through_the_inbox`). Each test has its own HOME, state directory and plugin root.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

struct Rig {
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir)); // keep: a test directory; an absent one is the goal state
    }
}

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = crate::common::testtmp::path(format!("ahd-ctxkeep-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        std::fs::create_dir_all(dir.join("proj")).unwrap();
        Rig { dir }
    }

    /// A plugin root whose `engine/defaults/ctx_keep.toml` carries `budgets` (the `chars_by_event` table body) and whose pin
    /// priority is `pin`: everything else of the shipped plugin is linked.
    fn plugin(&self, budgets: &str, pin: u32) -> PathBuf {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall").canonicalize().unwrap();
        let root = self.dir.join("plugin");
        std::fs::create_dir_all(root.join("engine")).unwrap();
        for e in std::fs::read_dir(&src).unwrap().flatten() {
            if e.file_name() != "engine" {
                std::os::unix::fs::symlink(e.path(), root.join(e.file_name())).unwrap();
            }
        }
        for e in std::fs::read_dir(src.join("engine")).unwrap().flatten() {
            if e.file_name() != "defaults" {
                std::os::unix::fs::symlink(e.path(), root.join("engine").join(e.file_name())).unwrap();
            }
        }
        let defaults = root.join("engine/defaults");
        std::fs::create_dir_all(&defaults).unwrap();
        for e in std::fs::read_dir(src.join("engine/defaults")).unwrap().flatten().filter(|e| e.path().is_file()) {
            // the harness/ subdirectory is not a defaults file
            std::fs::copy(e.path(), defaults.join(e.file_name())).unwrap();
        }
        let edit = |file: &str, from: &str, to: &str| {
            let p = defaults.join(file);
            let t = std::fs::read_to_string(&p).unwrap();
            assert!(t.contains(from), "{file} no longer holds {from}");
            std::fs::write(&p, t.replacen(from, to, 1)).unwrap();
        };
        edit("ctx_keep.toml", "{ SessionStart = 9000, UserPromptSubmit = 3000 }", budgets);
        edit(
            "dispatch.toml",
            "value = 80\nmin = 0\nmax = 1000\n\n[dispatch.context_priority]",
            &format!("value = {pin}\nmin = 0\nmax = 1000\n\n[dispatch.context_priority]"),
        );
        root
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    /// One call through `hook --event <event> --host <host>`: (exit code, stdout, stderr).
    fn run(&self, host: &str, event: &str, plugin: &std::path::Path, on: bool) -> (i32, String, String) {
        let mut payload = json!({"hook_event_name": event, "session_id": "ctxkeep-s1", "cwd": self.dir.join("proj")});
        if event == "SessionStart" {
            payload["source"] = json!("startup");
        } else {
            payload["prompt"] = json!("please fix the failing build");
        }
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["hook", "--event", event, "--host", host])
            .env_clear()
            .env("AH_ENGINE_PLUGIN_ROOT", plugin)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_VERSION", "ctxkeep-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .env("CLAUDE_CODE_ENTRYPOINT", "cli")
            .env("ANTIHALL_INGEST_DRY_RUN", "1")
            .env("ANTIHALL_PROMPT_DIGEST", "0")
            .env("ANTIHALL_AGENT_SPAWN_AVAILABLE", "off")
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if on {
            c.env("ANTIHALL_CTX_NO_SPILL", "1");
        }
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    /// The counts this rig's dispatches queued for the daemon (`counter` events in the telemetry inbox), as `metric/label values=amount`.
    fn counters(&self) -> Vec<String> {
        let inbox = self.state().join(ah_engine::defaults::text("files.telemetry_inbox"));
        std::fs::read_to_string(inbox)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["k"] == "counter")
            .map(|v| format!("{}/{}={}", v["h"].as_str().unwrap(), v["e"].as_str().unwrap(), v["ib"]))
            .collect()
    }

    /// Files in the context-spill directory of this rig's state directory.
    fn spill_files(&self) -> usize {
        std::fs::read_dir(self.state().join(ah_engine::defaults::text("dispatch.spill_dir"))).map_or(0, |d| d.flatten().count())
    }
}

fn context(out: &str) -> String {
    let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out}"));
    v.pointer("/hookSpecificOutput/additionalContext").and_then(Value::as_str).unwrap_or("").to_string()
}

const TIGHT: &str = "{ SessionStart = 1, UserPromptSubmit = 1 }";
const WIDE: &str = "{ SessionStart = 100000, UserPromptSubmit = 100000 }";

/// One UserPromptSubmit through the real checks: over the budget the lower-priority session-switch notice (60) goes and the
/// pinned task-tracker reminder (85) stays; nothing is filed and no pointer is left. The switch off delivers both.
fn prompt_over_budget(host: &str) {
    let (off_rig, r) = (Rig::new(&format!("prompt-off-{host}")), Rig::new(&format!("prompt-{host}")));
    let plugin = r.plugin(TIGHT, 85);
    let (_, off, _) = off_rig.run(host, "UserPromptSubmit", &off_rig.plugin(TIGHT, 85), false);
    assert!(
        context(&off).contains("task tracker") && context(&off).contains("session switches"),
        "{host}: both reminders are delivered with the switch off: {off}"
    );
    let (code, out, err) = r.run(host, "UserPromptSubmit", &plugin, true);
    assert_eq!((code, err.as_str()), (0, ""), "{host}: {out}");
    let ctx = context(&out);
    assert!(ctx.contains("task tracker") && !ctx.contains("session switches"), "{host}: the lower priority goes, the higher stays: {ctx}");
    assert!(!ctx.contains("full text:") && !ctx.contains(ah_engine::defaults::text("dispatch.spill_dir")), "{host}: no pointer line: {ctx}");
    assert_eq!(r.spill_files(), 0, "{host}: no context file is written");
}

#[test]
fn ctx_keep_claude_user_prompt_submit_over_budget_drops_the_lower_priority_and_files_nothing() {
    prompt_over_budget("claude");
}

#[test]
fn ctx_keep_codex_user_prompt_submit_over_budget_drops_the_lower_priority_and_files_nothing() {
    prompt_over_budget("codex");
}

#[test]
fn ctx_keep_session_start_over_budget_drops_the_lower_priorities_and_files_nothing() {
    let (off_rig, r) = (Rig::new("start-off"), Rig::new("start"));
    let plugin = r.plugin(TIGHT, 1000);
    let (_, off, _) = off_rig.run("claude", "SessionStart", &off_rig.plugin(TIGHT, 1000), false);
    assert!(context(&off).len() > 1, "the switch off delivers a SessionStart context (else this proves nothing): {off}");
    let (code, out, err) = r.run("claude", "SessionStart", &plugin, true);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!out.contains(ah_engine::defaults::text("dispatch.spill_dir")) && !out.contains("full text:"), "no pointer line: {out}");
    assert_eq!(context(&out), "", "a 1 character budget leaves no context: {out}");
    assert_eq!(r.spill_files(), 0, "no context file is written");
}

#[test]
fn ctx_keep_within_budget_the_answer_is_the_switch_off_answer() {
    for (host, event) in [("claude", "UserPromptSubmit"), ("codex", "UserPromptSubmit")] {
        let off = Rig::new(&format!("within-off-{host}-{event}"));
        let on = Rig::new(&format!("within-on-{host}-{event}"));
        // a fresh usage reading in each home: without one each turn carries the usage-source notice, which names its own home
        crate::common::fresh_usage(&off.dir.join("home"));
        crate::common::fresh_usage(&on.dir.join("home"));
        let (c0, out_off, e0) = off.run(host, event, &off.plugin(WIDE, 90), false);
        let (c1, out_on, e1) = on.run(host, event, &on.plugin(WIDE, 90), true);
        assert_eq!((c0, c1, e0.as_str(), e1.as_str()), (0, 0, "", ""), "{host} {event}");
        let rest = |o: &str| context(o).split("\n\n").map(str::to_string).collect::<Vec<_>>();
        assert_eq!(rest(&out_on), rest(&out_off), "{host} {event}: within the budget the switch changes nothing");
        assert!(!context(&out_on).is_empty(), "{host} {event}: there is a context to compare");
        assert_eq!(on.spill_files(), 0);
    }
}

/// The counters the lane is measured by are bumped by the hook dispatcher, a process of its own: its in-memory table dies with it,
/// so they must be queued for the daemon (a `counter` event in the telemetry inbox) or the daemon's metrics never show them.
#[test]
fn ctx_keep_counters_reach_the_daemon_through_the_inbox() {
    let r = Rig::new("counters");
    let plugin = r.plugin(TIGHT, 85);
    let (code, out, err) = r.run("claude", "UserPromptSubmit", &plugin, true);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(!context(&out).contains("session switches"), "the switch notice was dropped: {out}");
    let c = r.counters();
    assert!(c.iter().any(|x| x == "ctx_keep_dropped/UserPromptSubmit/switch-notice=1"), "{c:?}");
    assert!(c.iter().any(|x| x.starts_with("ctx_keep_dropped_chars/UserPromptSubmit=")), "{c:?}");
    assert!(c.iter().any(|x| x == "ctx_keep_pinned_over/UserPromptSubmit=1"), "the pinned task-tracker reminder alone is over a 1 character budget: {c:?}");
    let off = Rig::new("counters-off");
    off.run("claude", "UserPromptSubmit", &off.plugin(TIGHT, 85), false);
    assert!(off.counters().is_empty(), "the switch off counts nothing: {:?}", off.counters());
}
