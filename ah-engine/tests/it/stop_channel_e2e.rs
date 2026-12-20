//! GH #540 / plan v2 C1, end to end: the Stop channel through the real dispatcher (`ah-engine hook --event Stop`), fed Stop payloads
//! of the shape the host sends (`session_id`, `cwd`, `transcript_path`, `permission_mode`, `stop_hook_active`, `background_tasks`) and
//! transcripts of the shapes the host writes (recorded in the plan v2 pilot lab and in live sessions: a `Stop hook feedback:` user
//! entry for a hard block's continuation, a `hook_additional_context` attachment for a Stop `additionalContext` continuation, a
//! typed prompt with `origin.kind` human and `promptSource` typed, a notification turn with `origin.kind` task-notification).
//!
//! The Stop note is the tasklist-guard's plan-mode note: the recorded golden case `tasklist-guard` "plan mode" (a Stop in plan mode
//! answers exit 0 with that note on stderr and nothing on stdout). The channel keeps NO state: the bounds come from the payload and the
//! transcript, so each test only has to put the right payload and transcript in front of the dispatcher.
//!
//! Each test has its own HOME and state directory.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

/// The text of the note, as the check prints it on stderr (the golden `tasklist-guard` plan-mode case).
const PLAN_NOTE: &str = "[tasklist-guard] PLAN MODE \u{2014} Stop not blocked (progress-file writes are not possible in plan mode). Track this work as tasks and refresh the progress file once you leave plan mode.";
const HEALTH: &str = "ENGINE-HEALTH: running on built-in checks";

struct Rig {
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir)); // keep: a test directory; an absent one is the goal state
    }
}

// ---- transcript lines, in the shapes the host writes ----

/// A prompt the human typed.
fn human() -> String {
    json!({"type": "user", "origin": {"kind": "human"}, "promptSource": "typed", "message": {"role": "user", "content": "plan the change"}}).to_string()
}

/// A prompt with `promptSource` typed and no `origin` (an older host).
fn typed_only() -> String {
    json!({"type": "user", "promptSource": "typed", "message": {"role": "user", "content": "plan the change"}}).to_string()
}

/// A background task's notification turn: a user line the human did not type.
fn notification() -> String {
    json!({"type": "user", "origin": {"kind": "task-notification"}, "promptSource": "system", "turnOrigin": "task_notification",
           "message": {"role": "user", "content": "<task-notification>agent done</task-notification>"}})
    .to_string()
}

/// A hard block's continuation, as recorded by the pilot lab.
fn feedback() -> String {
    json!({"type": "user", "isMeta": true, "message": {"role": "user", "content": "Stop hook feedback:\nsay it"}}).to_string()
}

/// A Stop `additionalContext` continuation, as recorded by the pilot lab.
fn attached() -> String {
    json!({"type": "attachment", "attachment": {"type": "hook_additional_context", "content": ["say it"], "hookName": "Stop", "hookEvent": "Stop"}}).to_string()
}

fn tool_call() -> String {
    json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "tu1", "name": "Bash", "input": {"command": "ls"}}]}})
        .to_string()
}

fn tool_result() -> String {
    json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "tu1", "content": "ok"}]}}).to_string()
}

fn reply() -> String {
    json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "Here is the plan."}], "stop_reason": "end_turn"}})
        .to_string()
}

impl Rig {
    fn new(name: &str) -> Rig {
        let dir = crate::common::testtmp::path(format!("ahd-stopchan-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        std::fs::create_dir_all(dir.join("proj/.git")).unwrap();
        std::fs::write(dir.join("proj/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        Rig { dir }
    }

    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    fn t(&self) -> PathBuf {
        self.dir.join("t.jsonl")
    }

    fn settings(&self, channel: Option<Value>) {
        let s = channel.map_or_else(|| json!({}), |c| json!({ "context": c }));
        std::fs::write(self.home().join(".anti-hall/settings.json"), s.to_string()).unwrap();
    }

    fn on(&self) {
        self.settings(Some(json!({"stopAdditionalContext": true})));
    }

    /// The transcript: these lines, each ended by a newline.
    fn transcript(&self, lines: &[String]) {
        std::fs::write(self.t(), format!("{}\n", lines.join("\n"))).unwrap();
    }

    /// A transcript the way the host writes one after a typed prompt and a reply.
    fn fresh(&self) {
        self.transcript(&[human(), reply()]);
    }

    /// Append lines to the transcript, as the host does while the session goes on.
    fn append(&self, lines: &[String]) {
        let mut f = std::fs::OpenOptions::new().append(true).open(self.t()).unwrap();
        f.write_all(format!("{}\n", lines.join("\n")).as_bytes()).unwrap();
    }

    /// A Stop payload as the host sends it (plan mode: the recorded case), with the background-tasks array empty.
    fn stop(&self) -> Value {
        json!({"session_id": "sc1", "cwd": self.dir.join("proj"), "hook_event_name": "Stop", "permission_mode": "plan",
               "stop_hook_active": false, "background_tasks": [], "session_crons": [], "transcript_path": self.t()})
    }

    fn run(&self, event: &str, payload: &Value) -> (i32, String, String) {
        self.run_host("claude", event, payload, &[])
    }

    fn run_host(&self, host: &str, event: &str, payload: &Value, env: &[(&str, &str)]) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["hook", "--event", event, "--host", host])
            .env_clear()
            .env("AH_ENGINE_PLUGIN_ROOT", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.home())
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_VERSION", "stopchan-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .envs(env.iter().copied())
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    /// The Stop-channel counters this rig's dispatches queued for the daemon (`stopchan` events in the telemetry inbox), as
    /// `outcome/check` words.
    fn counters(&self) -> Vec<String> {
        let inbox = self.state().join(ah_engine::defaults::text("files.telemetry_inbox"));
        std::fs::read_to_string(inbox)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["k"] == "stopchan")
            .map(|v| format!("{}/{}", v["h"].as_str().unwrap(), v["e"].as_str().unwrap()))
            .collect()
    }

    /// The advisory layer holds a fixed-text note back for N further calls of a session; a directory in its state file's place
    /// leaves every call to the Stop channel (the layer under test is the Stop channel's, not the advisory layer's).
    fn no_advisory_layer(&self) {
        std::fs::create_dir_all(self.home().join(".anti-hall/advisory-state-sc1.json")).unwrap();
    }

    fn stop_with(&self, payload: &Value) -> String {
        let (code, out, err) = self.run("Stop", payload);
        assert_eq!(code, 0, "{out:?} {err:?}");
        assert!(err.contains(PLAN_NOTE), "stderr keeps the note for the user: {err:?}");
        out
    }

    fn stop_out(&self) -> String {
        self.no_advisory_layer();
        self.stop_with(&self.stop())
    }

    /// The count of one word in the counters.
    fn counted(&self, word: &str) -> usize {
        self.counters().iter().filter(|w| *w == word).count()
    }
}

/// The expected soft-block answer: the dispatcher's JSON for the note on Stop `additionalContext`.
fn soft() -> String {
    format!("{}\n", json!({"hookSpecificOutput": {"hookEventName": "Stop", "additionalContext": PLAN_NOTE}}))
}

const EMITTED: &str = "emitted/tasklist-guard";

// ---- OFF, and the happy path ----

#[test]
fn switch_off_the_stop_answer_is_what_the_check_printed() {
    let r = Rig::new("off");
    r.settings(None);
    r.fresh();
    assert_eq!(r.stop_out(), "", "stdout is empty, the note is on stderr only (today's invisible channel)");
    assert!(r.counters().is_empty(), "off: nothing counted: {:?}", r.counters());
    // the same with the other switch value spelled out, and with a payload that would pass every gate and one that would fail them all
    r.settings(Some(json!({"stopAdditionalContext": false})));
    assert_eq!(r.stop_out(), "");
    let mut bare = r.stop();
    bare.as_object_mut().unwrap().remove("background_tasks");
    assert_eq!(r.stop_with(&bare), "");
    assert!(r.counters().is_empty(), "off: no counter for any payload: {:?}", r.counters());
    assert!(!r.state().join("stop-channel").exists(), "and no state of any kind");
}

#[test]
fn switch_on_the_note_is_stop_additional_context() {
    let r = Rig::new("on");
    r.on();
    r.fresh();
    let out = r.stop_out();
    assert_eq!(out, soft());
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(v.get("systemMessage").is_none() && v["hookSpecificOutput"]["additionalContext"] == PLAN_NOTE);
    assert_eq!(r.counters(), vec![EMITTED.to_string()]);
    assert!(!r.state().join("stop-channel").exists(), "no state file is created");
}

#[test]
fn codex_stays_on_its_current_channel() {
    // the Codex Stop hook's additionalContext behaviour is unconfirmed (#559): stop_channel.hosts lists claude only
    let r = Rig::new("codex");
    r.on();
    r.fresh();
    r.no_advisory_layer();
    let (code, out, err) = r.run_host("codex", "Stop", &r.stop(), &[]);
    assert_eq!(code, 0, "{out:?} {err:?}");
    assert!(!out.contains("additionalContext"), "{out:?}");
    assert!(r.counters().is_empty(), "{:?}", r.counters());
}

// ---- the pending-work guard: the payload's own field ----

#[test]
fn without_the_background_tasks_array_the_note_stays_where_it_was() {
    let r = Rig::new("nofield");
    r.on();
    r.fresh();
    assert_eq!(r.stop_out(), soft(), "the same payload with the field emits (the test below removes only the field)");
    for (name, mutate) in [("absent", None), ("null", Some(Value::Null)), ("object", Some(json!({}))), ("string", Some(json!("none")))] {
        let mut p = r.stop();
        let o = p.as_object_mut().unwrap();
        match mutate {
            None => {
                o.remove("background_tasks");
            }
            Some(v) => {
                o.insert("background_tasks".into(), v);
            }
        }
        assert_eq!(r.stop_with(&p), "", "{name}: unknown work is not no work");
    }
    assert_eq!(r.counted("no_background_field/tasklist-guard"), 4, "{:?}", r.counters());
}

#[test]
fn running_background_tasks_keep_the_note_where_it_was() {
    let r = Rig::new("pending");
    r.on();
    r.fresh();
    assert_eq!(r.stop_out(), soft());
    let mut p = r.stop();
    p["background_tasks"] = json!([{"id": "bg1", "type": "shell", "status": "running"}]);
    assert_eq!(r.stop_with(&p), "", "a continuation would only make the turn poll");
    assert_eq!(r.counted("background_pending/tasklist-guard"), 1, "{:?}", r.counters());
}

// ---- the stateless chain bound ----

#[test]
fn the_chain_bound_is_k_continuations_counted_in_the_transcript() {
    let r = Rig::new("k");
    r.on();
    r.transcript(&[human(), reply()]);
    assert_eq!(r.stop_out(), soft(), "0 continuations so far");
    r.transcript(&[human(), reply(), attached()]);
    assert_eq!(r.stop_out(), soft(), "1");
    r.transcript(&[human(), reply(), attached(), reply(), attached()]);
    assert_eq!(r.stop_out(), soft(), "2");
    r.transcript(&[human(), reply(), attached(), reply(), attached(), reply(), attached()]);
    assert_eq!(r.stop_out(), "", "3 = K: the note stays on its old channel");
    assert_eq!(r.stop_out(), "", "and stays there while the transcript does not change");
    assert_eq!(r.counted(EMITTED), 3, "{:?}", r.counters());
    assert_eq!(r.counted("over_k/tasklist-guard"), 2, "{:?}", r.counters());
    // the limit is a setting
    r.settings(Some(json!({"stopAdditionalContext": true, "stopContinuationLimit": 4})));
    assert_eq!(r.stop_out(), soft(), "limit 4: three continuations leave room for one more");
    r.settings(Some(json!({"stopAdditionalContext": true, "stopContinuationLimit": 0})));
    r.fresh();
    assert_eq!(r.stop_out(), "", "limit 0: never");
}

/// The whole chain the way the host lives it: each continuation the channel causes is recorded in the transcript, so the next Stop
/// sees it, whatever `stop_hook_active` says.
#[test]
fn a_chain_of_stops_ends_after_k_continuations_whatever_stop_hook_active_says() {
    let r = Rig::new("chain");
    r.on();
    r.fresh();
    let mut emitted = 0;
    for i in 0..8 {
        let mut p = r.stop();
        p["stop_hook_active"] = json!(i % 2 == 1); // the flag is not relied on: true, false, true, ...
        r.no_advisory_layer();
        let out = r.stop_with(&p);
        if out.is_empty() {
            break;
        }
        assert_eq!(out, soft());
        emitted += 1;
        r.append(&[attached(), reply()]); // what the host records for the continuation
    }
    assert_eq!(emitted, 3, "K = 3 continuations, then the note stays on its old channel");
}

#[test]
fn a_tool_call_between_continuations_does_not_reset_the_count() {
    let r = Rig::new("tools");
    r.on();
    // after each continuation the model calls a tool, then stops again with stop_hook_active false
    let t = [human(), reply(), attached(), tool_call(), tool_result(), reply(), attached(), tool_call(), tool_result(), reply()];
    r.transcript(&t);
    assert_eq!(r.stop_out(), soft(), "2 continuations");
    r.transcript(&[t.as_slice(), &[attached(), tool_call(), tool_result(), reply()]].concat());
    assert_eq!(r.stop_out(), "", "3 continuations, and a tool call after each: still K (the host's own cap would have reset)");
    assert_eq!(r.counted("over_k/tasklist-guard"), 1);
}

#[test]
fn a_human_typed_prompt_restarts_the_count() {
    let r = Rig::new("human");
    r.on();
    r.transcript(&[human(), reply(), attached(), attached(), attached(), reply()]);
    assert_eq!(r.stop_out(), "", "three continuations since the prompt");
    r.append(&[human(), reply()]);
    assert_eq!(r.stop_out(), soft(), "a typed prompt: the count starts again");
    r.transcript(&[attached(), attached(), attached(), typed_only(), reply(), attached()]);
    assert_eq!(r.stop_out(), soft(), "promptSource typed alone is a human prompt too (1 continuation after it)");
}

#[test]
fn a_notification_turn_is_not_a_human_prompt() {
    let r = Rig::new("notif");
    r.on();
    // an unattended run: notification turns only, no typed prompt anywhere; the count runs from the start of the transcript
    r.transcript(&[notification(), reply(), attached(), notification(), reply(), attached(), notification(), reply()]);
    assert_eq!(r.stop_out(), soft(), "2 continuations");
    r.append(&[attached(), notification(), reply()]);
    assert_eq!(r.stop_out(), "", "3: an AFK chain of notification turns cannot go past K either");
    // and a notification after a human prompt does not restart the count
    r.transcript(&[human(), reply(), attached(), attached(), notification(), reply(), attached(), notification(), reply()]);
    assert_eq!(r.stop_out(), "");
    assert_eq!(r.counted("over_k/tasklist-guard"), 2, "{:?}", r.counters());
}

#[test]
fn a_big_transcript_is_read_in_a_growing_window_up_to_the_last_human_prompt() {
    let r = Rig::new("big");
    r.on();
    let filler = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "x".repeat(4000)}]}}).to_string();
    // 3 MB of filler after the typed prompt (past the first window), two continuations in it
    let mut t = vec![human(), attached()];
    t.extend(std::iter::repeat_n(filler.clone(), 400));
    t.push(attached());
    t.extend(std::iter::repeat_n(filler, 400));
    r.transcript(&t);
    assert!(std::fs::metadata(r.t()).unwrap().len() > 3_000_000);
    assert_eq!(r.stop_out(), soft(), "the human prompt is found beyond the first window: 2 continuations");
    r.append(&[attached()]);
    assert_eq!(r.stop_out(), "", "and 3 are counted");
}

// ---- transcripts that prove nothing ----

#[test]
fn a_transcript_that_cannot_be_read_or_understood_keeps_the_note_where_it_was() {
    let r = Rig::new("unreadable");
    r.on();
    r.fresh();
    assert_eq!(r.stop_out(), soft(), "the control: a readable transcript emits");
    let bad: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("not json", b"hello\n".to_vec()),
        ("no type", b"{\"a\":1}\n".to_vec()),
        ("not an object", b"[1,2]\n".to_vec()),
        ("non utf-8", [b"{\"type\":\"user\"}\n".as_slice(), &[0xff, 0xfe, 0xfd, b'\n']].concat()),
        ("bad line after the prompt", [human().as_bytes(), b"\n{\"type\":\"user\"\n", feedback().as_bytes(), b"\n"].concat()),
    ];
    for (name, body) in &bad {
        std::fs::write(r.t(), body).unwrap();
        assert_eq!(r.stop_out(), "", "{name}");
    }
    // a missing file, a directory, a relative path, no path
    std::fs::remove_file(r.t()).unwrap();
    assert_eq!(r.stop_out(), "", "missing");
    std::fs::create_dir_all(r.t()).unwrap();
    assert_eq!(r.stop_out(), "", "a directory");
    for p in [json!("t.jsonl"), Value::Null] {
        let mut s = r.stop();
        s["transcript_path"] = p.clone();
        assert_eq!(r.stop_with(&s), "", "{p}");
    }
    assert_eq!(r.counted("transcript_unreadable/tasklist-guard"), bad.len() + 4, "{:?}", r.counters());
}

#[test]
fn a_last_prompt_beyond_the_read_limit_is_unknown() {
    let r = Rig::new("huge");
    r.on();
    // a typed prompt, then more than stop_channel.tail_max_bytes of notification turns: the chain since the prompt is unknown
    let max = ah_engine::defaults::num("stop_channel.tail_max_bytes") as usize;
    let line =
        json!({"type": "user", "origin": {"kind": "task-notification"}, "promptSource": "system", "message": {"role": "user", "content": "n".repeat(60_000)}})
            .to_string();
    let mut f = std::io::BufWriter::new(std::fs::File::create(r.t()).unwrap());
    writeln!(f, "{}", human()).unwrap();
    for _ in 0..(max / line.len() + 3) {
        writeln!(f, "{line}").unwrap();
    }
    f.flush().unwrap();
    drop(f);
    assert_eq!(r.stop_out(), "");
    assert_eq!(r.counted("transcript_unreadable/tasklist-guard"), 1, "{:?}", r.counters());
}

// ---- a blocker beside advisories ----

/// A Stop that a check blocks (an open task nobody works on). The blocking path must be byte-identical with the channel on. (The
/// block with a note BESIDE it is the unit test `a_note_beside_a_hard_block_stays_and_the_block_is_untouched` in stopchan.rs: no recorded
/// Stop prints both.)
#[test]
fn a_blocker_beside_the_note_still_blocks_and_the_note_stays_put() {
    // two rigs with identical fixtures (the idle-tasks check keeps its own state, so the same rig cannot answer twice alike)
    let run = |name: &str, on: bool| {
        let r = Rig::new(name);
        if on {
            r.on();
        } else {
            r.settings(None);
        }
        let create = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "TaskCreate", "input": {"subject": "one"}}]}}).to_string();
        let result = json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": "Task #1 created successfully: one"}]}}).to_string();
        r.transcript(&[human(), create, result, reply()]);
        r.no_advisory_layer();
        let plugin = crate::common::plugin_root_block();
        let out = r.run_host("claude", "Stop", &r.stop(), &[("AH_ENGINE_PLUGIN_ROOT", plugin.to_str().unwrap())]);
        (out, r.counters())
    };
    let (off, _) = run("blocker-off", false);
    assert!(
        off.0 == 2 || off.1.contains("\"decision\":\"block\""),
        "the control: a blocker (idle-tasks check, open task) blocks with the channel off: {off:?}"
    );
    let (on, counters) = run("blocker-on", true);
    assert_eq!(on, off, "the channel on: the block is untouched, byte for byte (stdout, stderr and exit code)");
    assert!(counters.iter().all(|w| !w.starts_with("emitted/")), "{counters:?}");
}

// ---- no state, no race ----

fn tree(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                stack.push(e.path());
            } else {
                out.push((e.path().to_string_lossy().to_string(), m.len()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn concurrent_stops_have_no_state_to_race_on() {
    for round in 0..5 {
        let r = Rig::new(&format!("par-{round}"));
        r.on();
        // two continuations in the transcript: the next one is the last allowed; the Stops all read the same facts
        r.transcript(&[human(), reply(), attached(), reply(), attached(), reply()]);
        r.no_advisory_layer();
        let p = r.stop();
        let before = tree(&r.home());
        let gate = std::sync::Barrier::new(6);
        let outs: Vec<(i32, String, String)> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..6)
                .map(|_| {
                    let (gate, r, p) = (&gate, &r, &p);
                    s.spawn(move || {
                        gate.wait();
                        r.run("Stop", p)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(outs.iter().all(|o| o.0 == 0 && o.1 == soft()), "round {round}: every Stop decides the same from the same facts: {outs:?}");
        // the other checks keep their own files (advisor retry, claim ledger); the Stop channel adds none: the files created are the
        // ones a single Stop creates
        let created = |r: &Rig, before: &[(String, u64)]| -> Vec<String> {
            let known: Vec<&String> = before.iter().map(|(n, _)| n).collect();
            let home = r.home().to_string_lossy().to_string();
            tree(&r.home()).into_iter().filter(|(n, _)| !known.contains(&n)).map(|(n, _)| n.replace(&home, "")).collect()
        };
        let many = created(&r, &before);
        let one = Rig::new(&format!("par-one-{round}"));
        one.on();
        one.transcript(&[human(), reply(), attached(), reply(), attached(), reply()]);
        one.no_advisory_layer();
        let base = tree(&one.home());
        assert_eq!(one.stop_with(&one.stop()), soft());
        assert_eq!(many, created(&one, &base), "round {round}: six Stops create what one Stop creates");
        assert!(many.iter().all(|n| !n.contains("stop-channel")), "round {round}: {many:?}");
        assert!(!r.state().join("stop-channel").exists(), "round {round}: no Stop-channel state exists");
        assert_eq!(r.counted(EMITTED), 6, "{:?}", r.counters());
    }
}

// ---- the health advisory ----

fn health_stop(r: &Rig, payload: &Value, notice: &str) -> Value {
    std::fs::create_dir_all(r.state()).unwrap();
    std::fs::write(r.state().join(ah_engine::defaults::text("fail_open.notice_file")), notice).unwrap();
    let (code, out, err) = r.run("Stop", payload);
    assert_eq!(code, 0, "{out:?} {err:?}");
    serde_json::from_str::<Value>(out.trim()).unwrap_or_else(|_| panic!("{out:?} {err:?}"))
}

fn plain_stop(r: &Rig, session: &str) -> Value {
    let mut p = r.stop();
    p["session_id"] = json!(session);
    p["permission_mode"] = json!("default");
    p
}

#[test]
fn the_health_advisory_merged_into_a_stop_answer_follows_the_switch_and_the_gates() {
    let off = Rig::new("health-off");
    off.settings(None);
    off.fresh();
    assert_eq!(health_stop(&off, &plain_stop(&off, "sc1h"), HEALTH), json!({"systemMessage": HEALTH}), "off: the invisible channel, as before");
    assert!(off.counters().is_empty());

    let on = Rig::new("health-on");
    on.on();
    on.fresh();
    assert_eq!(health_stop(&on, &plain_stop(&on, "sc1h"), HEALTH), json!({"hookSpecificOutput": {"hookEventName": "Stop", "additionalContext": HEALTH}}));
    assert_eq!(on.counters(), vec!["emitted/health-advisory".to_string()]);

    // each gate keeps the advisory on systemMessage
    type Mutate = Box<dyn Fn(&Rig, &mut Value)>;
    let gated: Vec<(&str, Mutate, &str)> = vec![
        ("no field", Box::new(|_, p| drop(p.as_object_mut().unwrap().remove("background_tasks"))), "no_background_field"),
        ("pending", Box::new(|_, p| p["background_tasks"] = json!([{"id": "b"}])), "background_pending"),
        ("K reached", Box::new(|r, _| r.transcript(&[human(), attached(), attached(), attached()])), "over_k"),
        ("unreadable", Box::new(|r, _| std::fs::write(r.t(), "garbage\n").unwrap()), "transcript_unreadable"),
    ];
    for (i, (name, f, word)) in gated.iter().enumerate() {
        let r = Rig::new(&format!("health-gate-{i}"));
        r.on();
        r.fresh();
        let mut p = plain_stop(&r, "sc1h");
        f(&r, &mut p);
        assert_eq!(health_stop(&r, &p, HEALTH), json!({"systemMessage": HEALTH}), "{name}");
        assert_eq!(r.counters(), vec![format!("{word}/health-advisory")], "{name}");
    }
    // a combined context over the cap: the advisory stays on systemMessage
    let long = "H".repeat(ah_engine::defaults::num("stop_channel.context_max_chars") as usize + 1);
    let r = Rig::new("health-long");
    r.on();
    r.fresh();
    assert_eq!(health_stop(&r, &plain_stop(&r, "sc1h"), &long), json!({"systemMessage": long}));
    assert_eq!(r.counters(), vec!["over_length/health-advisory".to_string()]);
}

// ---- GH #566: the bounds ----

/// The settings file for a chain test: the switch on, and `extra` context keys.
fn knobs(r: &Rig, extra: Value) {
    let mut c = json!({"stopAdditionalContext": true});
    c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    r.settings(Some(c));
}

/// A chain of `n` own continuations after a typed prompt.
fn chain_of(n: usize) -> Vec<String> {
    let mut t = vec![human(), reply()];
    for _ in 0..n {
        t.push(attached());
        t.push(reply());
    }
    t
}

/// Drive a real chain of Stops under settings `extra` until the channel stops emitting; the number of emitted continuations.
fn emitted_in_a_chain(r: &Rig, extra: Value) -> usize {
    knobs(r, extra);
    r.fresh();
    let mut emitted = 0;
    for _ in 0..30 {
        r.no_advisory_layer();
        if r.stop_with(&r.stop()).is_empty() {
            break;
        }
        emitted += 1;
        r.append(&[attached(), reply()]);
    }
    emitted
}

#[test]
fn a_huge_limit_is_held_to_the_hosts_cap_and_counted() {
    let r = Rig::new("huge-k");
    // whole numbers above the maximum are lowered to it (8); the raw JSON integer 10^18 is one
    assert_eq!(emitted_in_a_chain(&r, json!({"stopContinuationLimit": 1_000_000_000_000_000_000u64, "stopTotalContinuationLimit": 1000})), 8);
    assert!(r.counted("limit_clamped/tasklist-guard") >= 1, "{:?}", r.counters());
    let r = Rig::new("huge-k-env");
    knobs(&r, json!({}));
    r.transcript(&chain_of(8));
    r.no_advisory_layer();
    let (code, out, err) =
        r.run_host("claude", "Stop", &r.stop(), &[("ANTIHALL_STOP_CONTINUATION_LIMIT", "100"), ("ANTIHALL_STOP_TOTAL_CONTINUATION_LIMIT", "100")]);
    assert_eq!(code, 0, "{err:?}");
    assert_eq!(out, "", "the env value 100 is held to 8 too: 8 continuations already, so the 9th is not sent");
    assert_eq!(r.counted("over_k/tasklist-guard"), 1, "{:?}", r.counters());
    assert!(r.counted("limit_clamped/tasklist-guard") >= 1, "{:?}", r.counters());
}

/// A string, a float, a negative or a non-number is not a limit: the DEFAULT stands (3), never a larger value.
#[test]
fn a_limit_that_is_not_a_whole_number_falls_back_to_the_default() {
    for (name, bad) in [
        ("string", json!("100")),
        ("float", json!(100.0)),
        ("fraction", json!(5.5)),
        ("huge float", json!(1e18)),
        ("negative", json!(-1)),
        ("negative huge", json!(-100)),
        ("bool", json!(true)),
        ("null", Value::Null),
        ("list", json!([100])),
    ] {
        let r = Rig::new(&format!("badk-{name}").replace(' ', "-"));
        assert_eq!(emitted_in_a_chain(&r, json!({"stopContinuationLimit": bad})), 3, "{name}: the default K");
        assert_eq!(r.counted("limit_clamped/tasklist-guard"), 0, "{name}: not a clamp, the value was ignored");
    }
    // absent: the default
    let r = Rig::new("absent-k");
    assert_eq!(emitted_in_a_chain(&r, json!({})), 3);
    // the same for the total guard: a bad value leaves its default (8), which here is above K, so K still decides
    let r = Rig::new("bad-total");
    assert_eq!(emitted_in_a_chain(&r, json!({"stopContinuationLimit": 8, "stopTotalContinuationLimit": "2"})), 8, "a string total is ignored (default 8)");
    let r = Rig::new("bad-env");
    knobs(&r, json!({}));
    r.transcript(&chain_of(3));
    r.no_advisory_layer();
    for raw in ["3.5", "-1", "abc"] {
        let (code, out, _) = r.run_host("claude", "Stop", &r.stop(), &[("ANTIHALL_STOP_CONTINUATION_LIMIT", raw)]);
        assert_eq!(code, 0);
        assert_eq!(out, "", "env {raw:?} is ignored: the default K=3 holds at 3 continuations");
    }
    let (_, out, _) = r.run_host("claude", "Stop", &r.stop(), &[("ANTIHALL_STOP_CONTINUATION_LIMIT", "4")]);
    assert_eq!(out, soft(), "a valid env value 4 wins");
}

#[test]
fn limits_inside_the_range_are_kept() {
    for k in [1usize, 2, 5, 8] {
        let r = Rig::new(&format!("k{k}"));
        assert_eq!(emitted_in_a_chain(&r, json!({"stopContinuationLimit": k, "stopTotalContinuationLimit": 8})), k);
        assert_eq!(r.counted("limit_clamped/tasklist-guard"), 0);
    }
}

/// K counts only this channel's own continuations: hard-block feedback does not use it up.
#[test]
fn hard_block_feedback_does_not_count_toward_k() {
    let r = Rig::new("fb-k");
    r.on();
    r.transcript(&[human(), reply(), feedback(), reply(), feedback(), reply(), feedback(), reply(), feedback(), reply()]);
    assert_eq!(r.stop_out(), soft(), "four hard-block continuations, no own one: K=3 is not reached");
    r.append(&[attached(), reply(), attached(), reply()]);
    assert_eq!(r.stop_out(), soft(), "two own ones: still under K");
    r.append(&[attached(), reply()]);
    assert_eq!(r.stop_out(), "", "three own ones: K");
    assert_eq!(r.counted("over_k/tasklist-guard"), 1, "{:?}", r.counters());
}

/// The overall guard: both shapes together reach the total.
#[test]
fn the_total_of_both_shapes_is_bounded_too() {
    let r = Rig::new("total");
    r.on();
    let mut t = vec![human(), reply()];
    for _ in 0..7 {
        t.extend([feedback(), reply()]);
    }
    r.transcript(&t);
    assert_eq!(r.stop_out(), soft(), "7 in all, 0 own: under the total of 8");
    r.append(&[feedback(), reply()]);
    assert_eq!(r.stop_out(), "", "8 in all: nothing is sent");
    assert_eq!(r.counted("over_total/tasklist-guard"), 1, "{:?}", r.counters());
    assert_eq!(r.counted("over_k/tasklist-guard"), 0, "it is the total, not K: {:?}", r.counters());
    // the total is a setting
    knobs(&r, json!({"stopTotalContinuationLimit": 9}));
    assert_eq!(r.stop_out(), "", "a total above the maximum is lowered to 8");
    knobs(&r, json!({"stopTotalContinuationLimit": 0}));
    r.fresh();
    assert_eq!(r.stop_out(), "", "total 0: never");
    assert_eq!(r.counted("over_total/tasklist-guard"), 3, "{:?}", r.counters());
}

/// A mixed chain, driven Stop by Stop: hard blocks and own continuations interleave; the own ones stop at K, the sum at the total.
#[test]
fn a_mixed_chain_stops_at_k_own_continuations_or_the_total() {
    let r = Rig::new("mixed");
    knobs(&r, json!({"stopContinuationLimit": 3, "stopTotalContinuationLimit": 5}));
    r.transcript(&[human(), reply(), feedback(), reply(), attached(), reply(), feedback(), reply()]);
    r.no_advisory_layer();
    assert_eq!(r.stop_with(&r.stop()), soft(), "1 own + 2 feedback = 3 in all");
    r.append(&[attached(), reply()]);
    assert_eq!(r.stop_with(&r.stop()), soft(), "2 own + 2 feedback = 4 in all");
    r.append(&[feedback(), reply()]);
    assert_eq!(r.stop_with(&r.stop()), "", "2 own + 3 feedback = 5 in all: the total");
    assert_eq!(r.counted("over_total/tasklist-guard"), 1, "{:?}", r.counters());
    knobs(&r, json!({"stopContinuationLimit": 2, "stopTotalContinuationLimit": 8}));
    assert_eq!(r.stop_with(&r.stop()), "", "2 own = K=2");
    assert_eq!(r.counted("over_k/tasklist-guard"), 1, "{:?}", r.counters());
}

/// The host's write lag: the newest line is half written when the Stop reads the file. K=3, two complete continuations and a
/// half-written third: it counts (the 4th must not be sent).
#[test]
fn a_half_written_newest_continuation_counts_so_the_chain_never_runs_past_k() {
    let r = Rig::new("lag");
    r.on();
    r.transcript(&chain_of(2));
    let mut f = std::fs::OpenOptions::new().append(true).open(r.t()).unwrap();
    f.write_all(b"{\"type\":\"attachment\",\"attachment\":{\"type\":\"hook_additional_context\",\"content\":[\"say it").unwrap();
    drop(f);
    assert_eq!(r.stop_out(), "", "2 complete + 1 half-written = 3 = K");
    assert_eq!(r.counted("over_k/tasklist-guard"), 1, "{:?}", r.counters());
    // a half-written newest line that does not name the attachment is skipped, as before
    r.transcript(&chain_of(2));
    let mut f = std::fs::OpenOptions::new().append(true).open(r.t()).unwrap();
    f.write_all(b"{\"type\":\"assistant\",\"message\":{\"role\":\"assi").unwrap();
    drop(f);
    assert_eq!(r.stop_out(), soft(), "an unrelated half-written line changes nothing");
}

#[test]
fn an_attachment_without_a_hook_event_is_not_a_continuation() {
    let r = Rig::new("noevent");
    r.on();
    let bare = json!({"type": "attachment", "attachment": {"type": "hook_additional_context", "content": ["x"]}}).to_string();
    r.transcript(&[human(), reply(), bare.clone(), bare.clone(), bare, reply()]);
    assert_eq!(r.stop_out(), soft(), "three attachments with no hookEvent: none counts");
}

// ---- GH #568: the bounds, second pass ----

/// A FINISHED newest line (it ends in a newline) that cannot be parsed is unreadable, never "one more own continuation": the
/// allowance is for a line the host is still writing.
#[test]
fn a_finished_unparsable_newest_line_with_the_marker_keeps_the_note_where_it_was() {
    let r = Rig::new("finished-bad");
    r.on();
    r.transcript(&chain_of(1));
    r.append(&["{\"type\":\"attachment\",\"attachment\":{\"type\":\"hook_additional_context\",\"hookEvent\":\"Stop\",".to_string()]);
    assert_eq!(r.stop_out(), "", "a finished line the reader cannot parse proves nothing: the note stays on its old channel");
    assert_eq!(r.counted("transcript_unreadable/tasklist-guard"), 1, "{:?}", r.counters());
    assert_eq!(r.counted("over_k/tasklist-guard"), 0, "it was not counted as a continuation: {:?}", r.counters());
}

/// A transcript written with CRLF line ends counts like an LF one: K=3 continuations end the chain.
#[test]
fn a_crlf_transcript_counts_like_an_lf_one() {
    let r = Rig::new("crlf");
    r.on();
    let t = chain_of(3);
    std::fs::write(r.t(), format!("{}\r\n", t.join("\r\n"))).unwrap();
    assert_eq!(r.stop_out(), "", "3 continuations in a CRLF file = K");
    assert_eq!(r.counted("over_k/tasklist-guard"), 1, "{:?}", r.counters());
    let t = chain_of(2);
    std::fs::write(r.t(), format!("{}\r\n", t.join("\r\n"))).unwrap();
    assert_eq!(r.stop_out(), soft(), "2 continuations in a CRLF file: still room");
}

/// A slash-command line carries no origin, so it is not a human prompt and does not restart the count.
#[test]
fn a_slash_command_line_does_not_restart_the_count() {
    let r = Rig::new("slash");
    r.on();
    let slash = json!({"type": "user", "message": {"role": "user", "content": "<command-name>/foo</command-name>"}}).to_string();
    r.transcript(&[human(), reply(), attached(), reply(), slash, attached(), reply(), attached(), reply()]);
    assert_eq!(r.stop_out(), "", "3 continuations around a slash-command line = K: it did not restart the count");
}

/// The count is stateless, so a continuation the host has not written yet is invisible: with the host one line behind, a chain
/// runs ONE past K (K+1), and the other limit M=K does not change that. The host's own cap of 8 is the last stop.
#[test]
fn under_a_one_line_write_lag_the_chain_is_bounded_by_k_plus_one() {
    let r = Rig::new("lag-bound");
    knobs(&r, json!({"stopContinuationLimit": 3, "stopTotalContinuationLimit": 3}));
    r.fresh();
    let mut emitted = 0;
    let mut unwritten: Vec<String> = vec![];
    for _ in 0..10 {
        r.no_advisory_layer();
        if r.stop_with(&r.stop()).is_empty() {
            break;
        }
        emitted += 1;
        r.append(&unwritten); // the previous continuation lands only now
        unwritten = vec![attached(), reply()];
    }
    assert_eq!(emitted, 4, "K=3, M=3, host one line behind: K+1");
}

/// `settings set` refuses a fraction for a whole-number key and writes nothing; a whole number is stored.
#[test]
fn settings_set_rejects_a_fraction_for_a_whole_number_limit() {
    let r = Rig::new("set-frac");
    let file = r.home().join(".anti-hall/settings.json");
    let set = |v: &str| {
        let o = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
            .args(["settings", "set", "context.stopContinuationLimit", v])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", r.home())
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
            .env("AH_ENGINE_DIR", r.state())
            .output()
            .unwrap();
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
    };
    let out = set("3.5");
    assert!(out.contains("expected a whole number, got \"3.5\""), "{out}");
    assert!(!file.exists() || !std::fs::read_to_string(&file).unwrap().contains("stopContinuationLimit"), "nothing written");
    let out = set("3");
    assert!(!out.contains("expected a whole number"), "{out}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("\"stopContinuationLimit\""), "a whole number is stored");
}

/// A STORED string for a whole-number limit is ignored (the runtime reader ignores it), so `settings get` shows the default and
/// does not claim a value from the file; the env tiers still accept a string.
#[test]
fn a_stored_string_limit_is_ignored_by_settings_get() {
    let r = Rig::new("stored-str");
    r.settings(Some(json!({"stopContinuationLimit": "100"})));
    let get = |env: &[(&str, &str)]| {
        let o = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
            .args(["settings", "get", "context.stopContinuationLimit"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", r.home())
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root())
            .env("AH_ENGINE_DIR", r.state())
            .envs(env.iter().copied())
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let out = get(&[]);
    assert!(out.contains("= 3 (source: default"), "{out}");
    let out = get(&[("ANTIHALL_STOP_CONTINUATION_LIMIT", "5")]);
    assert!(out.contains("= 5 (source: env"), "{out}");
}
