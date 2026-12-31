//! The task window (GH #982): at most guards.taskWindowSize active tasks plus one backlog line, the full list in a per-session store,
//! and the list rules enforced when a task is created or changed (tasklist-hygiene, PreToolUse/PostToolUse on TaskCreate/TaskUpdate).
//! Each test runs the real check in a scratch HOME and project, with a harness task store as the live list.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const SID: &str = "0a1b2c3d-1111-2222-3333-444455556666";
const OLD: &str = "9f8e7d6c-aaaa-bbbb-cccc-ddddeeeeffff";

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("tw-{tag}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        std::fs::create_dir_all(dir.join("proj/.git")).unwrap();
        let s = Scratch { dir };
        std::fs::write(s.transcript(), format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": "go"}}))).unwrap();
        s
    }

    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn proj(&self) -> PathBuf {
        self.dir.join("proj")
    }

    fn transcript(&self) -> PathBuf {
        self.dir.join("t.jsonl")
    }

    /// Native tasks created by this session, with durable creation provenance.
    fn live(&self, tasks: &[(&str, &str, &str, &str)]) {
        self.foreign_live(tasks);
        self.claim_live();
    }

    /// Native records without evidence that this session created them.
    fn foreign_live(&self, tasks: &[(&str, &str, &str, &str)]) {
        let store = self.home().join(".claude/tasks/session-0a1b2c3d");
        std::fs::create_dir_all(&store).unwrap();
        for (id, subject, status, owner) in tasks {
            let rec = json!({"id": id, "subject": subject, "description": "d", "status": status, "owner": owner, "blocks": [], "blockedBy": []});
            std::fs::write(store.join(format!("{id}.json")), rec.to_string()).unwrap();
        }
    }

    fn claim_live(&self) {
        let mut store =
            if self.store_path(SID).exists() { self.store() } else { json!({"format": 1, "session": SID, "from": "", "resumed": false, "tasks": []}) };
        for native in self.native_tasks() {
            let subject = native["subject"].as_str().unwrap_or("");
            let Some((number, rest)) = subject.strip_prefix("T-").and_then(|s| s.split_once(" [P")) else { continue };
            let Some((priority, title)) = rest.split_once("] ") else { continue };
            let (Ok(number), Ok(priority)) = (number.parse::<u64>(), priority.parse::<u64>()) else { continue };
            let rows = store["tasks"].as_array_mut().unwrap();
            if rows.iter().any(|row| row["id"] == native["id"] && row["n"] != number && row["archived"] != true) {
                continue;
            }
            if let Some(row) = rows.iter_mut().find(|row| row["n"] == number && row["archived"] != true) {
                if row["title"] == title || row["id"] == native["id"] {
                    row["createdBy"] = json!(SID);
                    row["id"] = native["id"].clone();
                }
            } else {
                rows.push(json!({"n":number,"p":priority,"title":title,"state":"window","id":native["id"],"owner":native["owner"],"blockedOn":"","at":1,"createdBy":SID}));
            }
        }
        std::fs::create_dir_all(self.store_path(SID).parent().unwrap()).unwrap();
        std::fs::write(self.store_path(SID), store.to_string()).unwrap();
    }

    /// Everything the guard saved as block details (the visible line is cut; the rest is kept here).
    fn details(&self) -> String {
        let dir = self.home().join(".anti-hall/block-details");
        let mut all = String::new();
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            all.push_str(&std::fs::read_to_string(f.path()).unwrap_or_default());
        }
        all
    }

    fn native_tasks(&self) -> Vec<Value> {
        std::fs::read_dir(self.home().join(".claude/tasks/session-0a1b2c3d"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| serde_json::from_str::<Value>(&std::fs::read_to_string(e.path()).unwrap()).unwrap())
            .collect()
    }

    fn store_path(&self, sid: &str) -> PathBuf {
        self.proj().join(format!(".anti-hall/tasks/store/{sid}.json"))
    }

    fn store(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.store_path(SID)).unwrap()).unwrap()
    }

    /// A store file for session `sid` with (n, p, title, state) items.
    fn seed_store(&self, sid: &str, items: &[(u32, u32, &str, &str)]) {
        let tasks: Vec<Value> = items
            .iter()
            .map(|(n, p, t, st)| json!({"n": n, "p": p, "title": t, "state": st, "id": "", "owner": "", "blockedOn": "", "at": 1, "createdBy": sid}))
            .collect();
        let v = json!({"format": 1, "session": sid, "from": "", "resumed": false, "tasks": tasks});
        std::fs::create_dir_all(self.store_path(sid).parent().unwrap()).unwrap();
        std::fs::write(self.store_path(sid), v.to_string()).unwrap();
        if sid == SID && self.home().join(".claude/tasks/session-0a1b2c3d").exists() {
            self.claim_live();
        }
    }

    /// A recoverable backlog fixture contains an actual native record and a confirmed native ID.
    fn archive_backlog(&self, n: u64) {
        let mut store = self.store();
        let row = store["tasks"].as_array_mut().unwrap().iter_mut().find(|row| row["n"] == n).unwrap();
        let id = (n * 10).to_string();
        row["id"] = json!(id);
        row["createdBy"] = json!(SID);
        let record = json!({"id":id,"subject":format!("T-{n} [P{}] {}", row["p"], row["title"].as_str().unwrap()),"description":"recoverable details","status":"pending","owner":"","blocks":[],"blockedBy":[]});
        let directory = self.proj().join(format!(".anti-hall/tasks/native/{SID}/{id}"));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("record.json"), record.to_string()).unwrap();
        std::fs::write(directory.join(".active"), "record.json").unwrap();
        std::fs::write(self.store_path(SID), store.to_string()).unwrap();
    }

    /// The SessionStart resume marker of this session, pointing at the predecessor's handover.
    fn resumed_from(&self, old: &str) -> PathBuf {
        let dir = self.proj().join(format!(".anti-hall/handovers/2026-11-27/{old}"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("HANDOVER.md");
        std::fs::write(&file, "# Handover\n").unwrap();
        let marker = json!({"handoverFile": file, "ts": 1});
        std::fs::write(self.home().join(format!(".anti-hall/handover-resume-state-{SID}.json")), marker.to_string()).unwrap();
        dir
    }

    fn run(&self, payload: &Value, env: &[(&str, &str)]) -> String {
        self.run_check("tasklist-hygiene", payload, env)
    }

    fn run_check(&self, check: &str, payload: &Value, env: &[(&str, &str)]) -> String {
        // The pairing loops exercise a Stop hold until the task is paired.
        let plugin = if check == "task-pair-guard" { crate::common::plugin_root_block() } else { crate::common::plugin_root() };
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", check])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("ANTIHALL_INGEST_DRY_RUN", "1")
            .env("AH_ENGINE_DIR", self.dir.join("state"))
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &plugin)
            .env("CLAUDE_PLUGIN_ROOT", &plugin)
            .envs(env.iter().copied())
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
    }

    fn payload(&self, event: &str, tool: &str, input: Value) -> Value {
        json!({"hook_event_name": event, "tool_name": tool, "session_id": SID, "cwd": self.proj(), "transcript_path": self.transcript(), "tool_input": input})
    }

    fn create(&self, subject: &str) -> String {
        self.run(&self.payload("PreToolUse", "TaskCreate", json!({"subject": subject, "description": "d"})), &[])
    }

    fn post_create(&self, subject: &str, id: &str, env: &[(&str, &str)]) -> String {
        let mut payload = self.payload("PostToolUse", "TaskCreate", json!({"subject": subject}));
        payload["tool_response"] = json!({"task":{"id":id,"subject":subject}});
        self.run(&payload, env)
    }

    fn update(&self, input: Value) -> String {
        self.run(&self.payload("PreToolUse", "TaskUpdate", input), &[])
    }

    fn post_update(&self, input: Value) -> String {
        self.run(&self.payload("PostToolUse", "TaskUpdate", input), &[])
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

impl Scratch {
    /// The transcript lines of background agents named `names` (agent `i` has the id `a00000000000000{i}`), launched by this session.
    fn launch(&self, names: &[&str]) {
        let ts = "2999-01-01T00:00:00.000Z";
        let mut t = std::fs::read_to_string(self.transcript()).unwrap();
        for (i, n) in names.iter().enumerate() {
            let launch = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": format!("toolu_ag{i}"), "name": "Agent", "input": {"description": format!("{n} work"), "name": n, "prompt": "p", "run_in_background": true}}]}, "timestamp": ts});
            let text = format!(
                "Async agent launched successfully. (internal metadata)\nagentId: a00000000000000{i} (internal ID)\nThe agent is working in the background.\noutput_file: /tmp/x/a00000000000000{i}.output\n"
            );
            let res = json!({"type": "user", "message": {"role": "user", "content": [{"tool_use_id": format!("toolu_ag{i}"), "type": "tool_result", "content": [{"type": "text", "text": text}]}]}, "timestamp": ts});
            t.push_str(&format!("{launch}\n{res}\n"));
        }
        std::fs::write(self.transcript(), t).unwrap();
    }

    /// The tracker's proof that the agents of `launch` are live: a fresh subagent transcript and a tracker row each. Without it their
    /// liveness is unknown and they free no window slot.
    fn track(&self, names: &[&str]) {
        let home = self.home();
        let mut st = ah_engine::agents::State::default();
        for (i, n) in names.iter().enumerate() {
            let id = format!("a00000000000000{i}");
            let rel = format!(".claude/projects/p/{SID}/subagents/agent-{id}.jsonl");
            std::fs::create_dir_all(home.join(&rel).parent().unwrap()).unwrap();
            std::fs::write(home.join(&rel), format!("{}\n", json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "working"}]}})))
                .unwrap();
            let a = ah_engine::agents::Agent {
                id: id.clone(),
                kind: "subagent".into(),
                parent: SID.into(),
                name: format!("{n} work"),
                cwd: home.to_string_lossy().into_owned(),
                path: home.join(&rel).to_string_lossy().into_owned(),
                ..Default::default()
            };
            st.agents.insert(id, a);
        }
        std::fs::create_dir_all(home.join(".anti-hall/agent-tracker")).unwrap();
        std::fs::write(home.join(".anti-hall/agent-tracker/state.json"), serde_json::to_string(&st).unwrap()).unwrap();
    }
}

impl Scratch {
    /// A teammate `name` that ended its turn `age_min` minutes ago (idle between turns): a tracker row and a transcript whose last line is
    /// an end_turn assistant message stamped then.
    fn track_idle_teammate(&self, name: &str, age_min: u64) {
        let home = self.home();
        let at_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - age_min * 60_000;
        let (days, rem) = ((at_ms / 86_400_000) as i64, at_ms % 86_400_000);
        let z = days + 719_468;
        let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let (doy, y) = (doe - (365 * yoe + yoe / 4 - yoe / 100), yoe + era * 400);
        let mp = (5 * doy + 2) / 153;
        let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
        let ts = format!("{:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", y + i64::from(m <= 2), rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60);
        let id = format!("mate-{name}");
        let rel = format!(".claude/projects/p/{SID}/subagents/agent-{id}.jsonl");
        std::fs::create_dir_all(home.join(&rel).parent().unwrap()).unwrap();
        let line = json!({"type": "assistant", "timestamp": ts, "message": {"stop_reason": "end_turn", "content": [{"type": "text", "text": "done"}]}});
        std::fs::write(home.join(&rel), format!("{line}\n")).unwrap();
        let a = ah_engine::agents::Agent {
            id: id.clone(),
            kind: "teammate".into(),
            parent: SID.into(),
            name: name.into(),
            cwd: home.to_string_lossy().into_owned(),
            path: home.join(&rel).to_string_lossy().into_owned(),
            ..Default::default()
        };
        let mut st = ah_engine::agents::State::default();
        st.agents.insert(id, a);
        std::fs::create_dir_all(home.join(".anti-hall/agent-tracker")).unwrap();
        std::fs::write(home.join(".anti-hall/agent-tracker/state.json"), serde_json::to_string(&st).unwrap()).unwrap();
    }
}

/// Slice B1 review: an idle teammate covers the task it owns only `agent_tracker.limits.idle_cover_ms` (45 min) after its last output.
/// Four plain tasks plus one it owns: covered, the owned one is free; past the bound, the new task goes to backlog.
#[test]
fn an_idle_teammate_covers_its_task_only_up_to_the_idle_cover_bound() {
    for (age_min, covered) in [(30_u64, true), (50, false)] {
        let s = Scratch::new(&format!("idlecover{age_min}"));
        s.live(&[
            ("1", "T-1 [P1] Owned", "in_progress", "mate-a"),
            ("2", "T-2 [P1] Plain", "pending", ""),
            ("3", "T-3 [P1] Plain two", "pending", ""),
            ("4", "T-4 [P1] Plain three", "pending", ""),
            ("5", "T-5 [P1] Plain four", "pending", ""),
        ]);
        s.track_idle_teammate("mate-a", age_min);
        let out = s.create("T-6 [P1] More");
        assert!(!blocked(&out), "every valid create is accepted: {out}");
        assert_eq!(item(&s.store(), 6)["state"] == "window", covered, "idle {age_min} min: covered={covered}: {out}");
        assert_eq!(out.contains("saved to backlog as T-6"), !covered, "{out}");
    }
}

/// Review P1: the idle-cover bound belongs to task coverage only. A teammate idle 50 min (past the 45 min cover bound) is still an idle
/// tracker row, so the idle-agent sweep still names it; it never drops out as `not_idle`.
#[test]
fn a_teammate_idle_past_the_cover_bound_is_still_named_by_the_idle_sweep() {
    let s = Scratch::new("sweepidle");
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 50 * 60_000;
    let iso = |ms: u64| {
        let (days, rem) = ((ms / 86_400_000) as i64, ms % 86_400_000);
        let z = days + 719_468;
        let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let (doy, y) = (doe - (365 * yoe + yoe / 4 - yoe / 100), yoe + era * 400);
        let mp = (5 * doy + 2) / 153;
        let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
        format!("{:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", y + i64::from(m <= 2), rem / 3_600_000, rem / 60_000 % 60, rem / 1000 % 60)
    };
    let body = json!({"type": "idle_notification", "from": "mate-a", "timestamp": iso(ms)});
    let lines = [
        json!({"type": "assistant", "timestamp": iso(ms - 60_000), "message": {"content": [{"type": "tool_use", "id": "tu1", "name": "Agent", "input": {}}]}}),
        json!({"type": "user", "timestamp": iso(ms - 50_000), "toolUseResult": {"status": "teammate_spawned", "name": "mate-a", "agent_id": "amate-a-4e73c1cee12244e6", "teammate_id": "mate-a@t"}, "message": {"content": [{"type": "tool_result", "tool_use_id": "tu1", "content": "s"}]}}),
        json!({"type": "user", "timestamp": iso(ms), "message": {"role": "user", "content": format!("<teammate-message teammate_id=\"mate-a\">\n{body}\n</teammate-message>")}}),
    ];
    std::fs::write(s.transcript(), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    s.track_idle_teammate("mate-a", 50);
    let out = s.run_check(
        "idle-agent-sweep",
        &json!({"hook_event_name": "UserPromptSubmit", "session_id": SID, "cwd": s.proj(), "transcript_path": s.transcript(), "prompt": "go"}),
        &[],
    );
    assert!(out.contains("mate-a"), "the sweep names the long-idle teammate: {out}");
}

fn blocked(out: &str) -> bool {
    out.contains("\"decision\":\"block\"")
}

fn item(store: &Value, n: u64) -> Value {
    store["tasks"].as_array().unwrap().iter().find(|t| t["n"] == n).cloned().unwrap_or(Value::Null)
}

fn five_live(s: &Scratch) {
    s.live(&[
        ("1", "T-1 [P0] Ship the release", "in_progress", "main"),
        ("2", "T-2 [P0] Fix the deploy", "pending", ""),
        ("3", "T-3 [P1] Review the plan", "pending", ""),
        ("4", "T-4 [P1] Docs sweep", "pending", ""),
        ("5", "T-5 [P2] CPU profile", "pending", ""),
    ]);
}

/// The incident: a fresh session resumed from a handover rebuilt its list from memory (unformatted, unsorted, the saved window
/// missing). The unformatted create is refused; a well-formed new task is accepted at once (T-1206) and the saved rows wait in the backlog,
/// named once.
#[test]
fn a_new_task_after_a_resume_is_accepted_and_keeps_the_saved_rows() {
    let s = Scratch::new("incident");
    s.resumed_from(OLD);
    s.seed_store(OLD, &[(3, 0, "Owner ask: release notes", "window"), (7, 1, "Wire the reaper", "window"), (9, 2, "Old idea", "backlog")]);
    // the window rows were loaded by the predecessor: they carry a native id
    let mut prev: Value = serde_json::from_slice(&std::fs::read(s.store_path(OLD)).unwrap()).unwrap();
    for row in prev["tasks"].as_array_mut().unwrap().iter_mut().filter(|r| r["state"] == "window") {
        row["id"] = json!(row["n"].to_string());
    }
    std::fs::write(s.store_path(OLD), prev.to_string()).unwrap();
    let out = s.create("Fix the login bug");
    assert!(blocked(&out), "unformatted create refused: {out}");
    assert!(out.contains("T-10 [P1] Fix the login bug") && !out.contains("not loaded yet"), "told the form with a free number: {out}");
    assert!(!s.store_path(SID).exists(), "a refused create saves nothing");
    let out = s.create("T-10 [P1] Fix the login bug");
    assert!(!blocked(&out) && out.contains("not loaded yet") && out.contains("T-3 [P0] Owner ask: release notes"), "accepted, the saved rows named: {out}");
    let st = s.store();
    assert_eq!(st["from"], OLD, "the predecessor's store was adopted");
    assert_eq!((item(&st, 10)["state"].clone(), item(&st, 3)["state"].clone()), (json!("window"), json!("backlog")), "{st}");
    let twin = s.create("T-11 [P1] Wire the reaper");
    assert!(blocked(&twin) && twin.contains("T-7 [P1] Wire the reaper"), "a saved task is never doubled: {twin}");
    assert!(!blocked(&s.create("T-3 [P0] Owner ask: release notes")), "loading a saved window task passes");
}

/// The incident as it really was: the predecessor left only a markdown snapshot in its state file. Creates are refused until
/// tasks-reconcile imports it.
#[test]
fn a_resumed_markdown_snapshot_blocks_creates_until_reconciled() {
    let s = Scratch::new("import");
    let dir = s.resumed_from(OLD);
    std::fs::write(dir.join("state.md"), "# State\n\n## Task list snapshot\n| id | subject | status | priority | blocked-by |\n|---|---|---|---|---|\n| 1 | Ship it | pending | P0 | |\n\n## Commands\n").unwrap();
    let out = s.create("T-1 [P0] Ship it");
    assert!(
        blocked(&out) && out.contains("tasks-reconcile") && out.contains("TaskCreate its window tasks yourself"),
        "import ordered, with a path that needs no skill: {out}"
    );
    let d = s.details();
    assert!(d.contains("TaskCreate each window task") && d.contains("state.md"), "the details name the snapshot and the by-hand path: {d}");
    assert!(!s.store_path(SID).exists(), "nothing written before the import");
    // once the session has its own store (the reconcile wrote it), the snapshot no longer blocks
    s.seed_store(SID, &[(1, 0, "Ship it", "window")]);
    assert!(!blocked(&s.create("T-1 [P0] Ship it")), "after the import the saved task loads");
}

#[test]
fn a_full_window_saves_the_task_to_the_backlog_without_refusing() {
    let s = Scratch::new("full");
    five_live(&s);
    let out = s.create("T-20 [P2] Later thing");
    assert!(!blocked(&out) && out.contains("saved to backlog as T-20 (1 in backlog)"), "{out}");
    assert_eq!(item(&s.store(), 20)["state"], "backlog");
    // a retried identical create saves nothing twice
    assert!(!blocked(&s.create("T-20 [P2] Later thing")));
    let n = s.store()["tasks"].as_array().unwrap().iter().filter(|t| t["n"] == 20).count();
    assert_eq!(n, 1, "idempotent save");
    // PostToolUse projects the saved backlog after a confirmed tool event.
    s.post_update(json!({"taskId":"2","status":"pending"}));
    // The index subject can still be updated without taking an active slot.
    let native = s.native_tasks();
    let index = native.iter().find(|t| t["subject"].as_str().unwrap_or("").starts_with("T-∞ Backlog:")).unwrap();
    assert!(!blocked(
        &s.update(json!({"taskId":index["id"],"subject":"T-∞ Backlog: 1 more (1 P2) · next: T-20 [P2] Later thing · run /anti-hall:tasks-reconcile"}))
    ));
}

/// GH #1155: every create succeeds, with five active rows and five saved backlog rows and a numbered notice.
#[test]
fn ten_creates_fill_the_window_and_save_the_rest_to_the_backlog() {
    let s = Scratch::new("ten");
    let outs: Vec<String> = (1..=10).map(|n| s.create(&format!("T-{n} [P1] Task {n}"))).collect();
    for (i, o) in outs.iter().enumerate().take(5) {
        assert!(!blocked(o), "create {} fits the window: {o}", i + 1);
    }
    for (i, o) in outs.iter().enumerate().skip(5) {
        let n = i + 1;
        let k = n - 5;
        assert!(!blocked(o) && o.contains(&format!("saved to backlog as T-{n} ({k} in backlog)")), "create {n} answers that it is saved: {o}");
        assert!(o.contains("Backlog:") && o.contains("Do not retry"), "{o}");
    }
    let st = s.store();
    let count = |state: &str| st["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == state).count();
    assert_eq!((count("window"), count("backlog")), (5, 5), "{st}");
    for n in 6..=10u64 {
        assert_eq!(item(&st, n)["state"], "backlog");
        assert_eq!(item(&st, n)["title"], format!("Task {n}"));
    }
    assert!(outs[9].contains("T-∞ Backlog: 5 more (5 P1)"), "{}", outs[9]);
}

/// Exercise both hook events around native task creation, with native IDs distinct from stable T-n numbers.
#[test]
fn ten_native_creates_keep_five_active_and_one_current_backlog_index() {
    let s = Scratch::new("native-ten");
    for n in 1..=10 {
        let subject = format!("T-{n} [P1] Task {n}");
        let out = s.create(&subject);
        assert!(!blocked(&out), "{out}");
        if n > 5 {
            assert!(out.contains(&format!("saved to backlog as T-{n} ({} in backlog)", n - 5)), "{out}");
        }
        s.foreign_live(&[(&(n * 10).to_string(), &subject, "pending", "")]);
        s.post_create(&subject, &(n * 10).to_string(), &[]);
    }
    let tasks = s.native_tasks();
    assert_eq!(tasks.len(), 6, "five active tasks and one index: {tasks:?}");
    let summary = tasks.iter().find(|t| t["subject"].as_str().unwrap_or("").starts_with("T-∞ Backlog:")).unwrap();
    assert!(summary["subject"].as_str().unwrap().contains("5 more (5 P1)"), "{summary}");
    let st = s.store();
    assert_eq!(st["tasks"].as_array().unwrap().len(), 10, "one durable row per request: {st}");
    assert_eq!(st["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == "window").count(), 5);
    assert_eq!(st["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == "backlog").count(), 5);
    let subject = "T-11 [P0] Urgent request";
    assert!(!blocked(&s.create(subject)));
    s.foreign_live(&[("110", subject, "pending", "")]);
    s.post_create(subject, "110", &[]);
    let tasks = s.native_tasks();
    assert_eq!(tasks.len(), 6, "priority displacement keeps the native cap: {tasks:?}");
    assert!(tasks.iter().any(|t| t["subject"] == subject), "the P0 is visible: {tasks:?}");
    assert!(!tasks.iter().any(|t| t["subject"] == "T-5 [P1] Task 5"), "the lower-priority task is archived: {tasks:?}");
    let st = s.store();
    assert_eq!(item(&st, 11)["state"], "window");
    assert_eq!(item(&st, 5)["state"], "backlog");
    assert_eq!(st["tasks"].as_array().unwrap().len(), 11);
}

/// Sessions sharing a native task list share its durable store and window lock as well.
#[test]
fn shared_native_sessions_keep_one_store_without_mutating_another_sessions_index() {
    let s = Scratch::new("shared-window");
    five_live(&s);
    let shared = s.home().join(".claude/tasks/shared-team");
    std::fs::rename(s.home().join(".claude/tasks/session-0a1b2c3d"), &shared).unwrap();
    let mut initial = s.store();
    initial["session"] = json!("shared-team");
    std::fs::write(s.store_path("shared-team"), initial.to_string()).unwrap();
    let env = [("CLAUDE_CODE_TASK_LIST_ID", "shared-team")];
    let create = |sid: &str, subject: &str, id: &str| {
        let mut payload = s.payload("PreToolUse", "TaskCreate", json!({"subject":subject}));
        payload["session_id"] = json!(sid);
        let out = s.run(&payload, &env);
        assert!(!blocked(&out), "{out}");
        std::fs::write(
            shared.join(format!("{id}.json")),
            json!({"id":id,"subject":subject,"status":"pending","description":"preserve","blocks":[],"blockedBy":[]}).to_string(),
        )
        .unwrap();
        payload["hook_event_name"] = json!("PostToolUse");
        payload["tool_response"] = json!({"task":{"id":id,"subject":subject}});
        s.run(&payload, &env);
        out
    };
    assert!(create(SID, "T-20 [P2] Later", "60").contains("saved to backlog as T-20"));
    let first_index: Value = std::fs::read_dir(&shared)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .map(|entry| serde_json::from_str::<Value>(&std::fs::read_to_string(entry.path()).unwrap()).unwrap())
        .find(|record| record["subject"].as_str().unwrap_or("").starts_with("T-∞ Backlog:"))
        .unwrap();
    create(OLD, "T-21 [P0] Urgent", "210");
    let st: Value = serde_json::from_str(&std::fs::read_to_string(s.store_path("shared-team")).unwrap()).unwrap();
    assert_eq!(item(&st, 20)["state"], "backlog", "session B preserves session A's backlog: {st}");
    assert_eq!(item(&st, 21)["state"], "backlog", "another session cannot displace the first session's native work: {st}");
    assert_eq!(st["tasks"].as_array().unwrap().len(), 7);
    assert!(s.store_path(SID).exists(), "the joining session's legacy source is preserved");
    assert!(!s.store_path(OLD).exists());
    let records: Vec<Value> = std::fs::read_dir(shared)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap())
        .collect();
    assert_eq!(records.len(), 6, "the second session archives its own overflow while preserving the first session's tasks: {records:?}");
    let indexes: Vec<_> = records.iter().filter(|t| t["subject"].as_str().unwrap_or("").starts_with("T-∞ Backlog:")).collect();
    assert_eq!(indexes.len(), 1);
    assert_eq!(indexes[0], &first_index, "another session's index is immutable");
    assert!(
        s.proj().join(".anti-hall/tasks/native/shared-team/210/.active").exists(),
        "the second session's displaced task remains recoverable from its own archive"
    );
    for id in ["1", "2", "3", "4", "5"] {
        assert!(records.iter().any(|record| record["id"] == id), "session A's native task {id} is preserved");
    }
}

#[test]
fn shared_native_store_adopts_and_preserves_the_sessions_legacy_store() {
    let s = Scratch::new("shared-legacy");
    five_live(&s);
    let shared = s.home().join(".claude/tasks/shared-team");
    std::fs::rename(s.home().join(".claude/tasks/session-0a1b2c3d"), shared).unwrap();
    s.seed_store(SID, &[(9, 0, "Previous coordinator", "backlog")]);
    let previous = std::fs::read_to_string(s.store_path(SID)).unwrap();
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-20 [P2] Later"})), &[("CLAUDE_CODE_TASK_LIST_ID", "shared-team")]);
    assert!(!blocked(&out), "{out}");
    let st: Value = serde_json::from_str(&std::fs::read_to_string(s.store_path("shared-team")).unwrap()).unwrap();
    assert_eq!(item(&st, 9)["state"], "backlog", "a legacy row without confirmed native identity stays recoverable without claiming live tasks: {st}");
    assert_eq!(item(&st, 9)["recoveryStore"], s.store_path(SID).to_string_lossy().as_ref());
    assert_eq!(std::fs::read_to_string(s.store_path(SID)).unwrap(), previous, "legacy source remains intact");
}

#[test]
fn priority_displacement_and_restoration_preserve_current_native_task_details() {
    let s = Scratch::new("native-restore");
    let env = [("ANTIHALL_TASK_WINDOW_SIZE", "1")];
    s.live(&[("1", "T-1 [P1] Original", "pending", "")]);
    s.run(&s.payload("PostToolUse", "TaskUpdate", json!({"taskId":"1","status":"pending"})), &env);
    let path = s.home().join(".claude/tasks/session-0a1b2c3d/1.json");
    let original = json!({"id":"1","subject":"T-1 [P1] Original","description":"complete details","status":"pending","owner":"","metadata":{"custom":"preserve"},"blocks":["99"],"blockedBy":[]});
    std::fs::write(&path, original.to_string()).unwrap();
    let urgent = "T-2 [P0] Urgent";
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":urgent})), &env);
    assert!(!blocked(&out), "{out}");
    assert!(path.exists(), "an unconfirmed create must not displace a native task");
    s.foreign_live(&[("3", urgent, "pending", "")]);
    s.post_create(urgent, "3", &env);
    assert!(!path.exists(), "the confirmed P0 displaces the lower-priority task");
    s.live(&[("3", urgent, "completed", "")]);
    s.run(&s.payload("PostToolUse", "TaskUpdate", json!({"taskId":"3","status":"completed"})), &env);
    let restored: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(restored, original, "the complete current native record survives displacement and restoration");
    assert_eq!(item(&s.store(), 1)["owner"], "");
    assert_eq!(item(&s.store(), 1)["state"], "window");
}

/// GH #1155: a refusal's details identify its own action and task.
#[test]
fn a_refusal_keeps_its_own_details_file() {
    let s = Scratch::new("own-details");
    five_live(&s);
    assert!(blocked(&s.create("T-2 [P0] Different task")));
    assert!(blocked(&s.create("Fix the login bug")), "a malformed subject is still refused");
    let dir = s.home().join(".anti-hall/block-details");
    let files: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
    let duplicate = files.iter().find(|f| std::fs::read_to_string(dir.join(f)).unwrap().contains("Different task")).unwrap();
    let malformed = files.iter().find(|f| std::fs::read_to_string(dir.join(f)).unwrap().contains("Fix the login bug")).unwrap();
    let dup_body = std::fs::read_to_string(dir.join(duplicate)).unwrap();
    let malformed_body = std::fs::read_to_string(dir.join(malformed)).unwrap();
    assert!(dup_body.contains("Different task") && !dup_body.contains("Fix the login bug"), "{dup_body}");
    assert!(malformed_body.contains("Fix the login bug") && !malformed_body.contains("Different task"), "{malformed_body}");
    assert!(blocked(&s.create("T-2 [P0] Another duplicate")));
    assert_eq!(std::fs::read_to_string(dir.join(duplicate)).unwrap(), dup_body, "a later refusal of the same action keeps the earlier details intact");
}

/// GH #1155: the priority rule holds: a new P0 takes a free window slot, a new P2 waits behind a higher-priority backlog task.
#[test]
fn a_higher_priority_new_task_still_takes_the_free_slot() {
    let s = Scratch::new("prio-1155");
    s.live(&[("1", "T-1 [P1] a", "pending", ""), ("2", "T-2 [P1] b", "pending", ""), ("3", "T-3 [P1] c", "pending", ""), ("4", "T-4 [P1] d", "pending", "")]);
    s.seed_store(SID, &[(9, 1, "waiting", "backlog")]);
    assert!(!blocked(&s.create("T-10 [P0] urgent")), "a higher-priority new task is let in");
    let out = s.create("T-11 [P2] low");
    assert!(!blocked(&out) && out.contains("saved to backlog as T-11"), "{out}");
}

/// A new P0 enters a full window before P1/P2 tasks, and PostToolUse preserves that ranking.
#[test]
fn a_new_p0_displaces_the_lowest_priority_window_task() {
    let s = Scratch::new("p0-displace");
    five_live(&s);
    let out = s.create("T-9 [P0] Urgent request");
    assert!(!blocked(&out), "{out}");
    let st = s.store();
    assert_eq!(item(&st, 9)["state"], "backlog", "an unconfirmed create cannot displace native work: {st}");
    assert_eq!(item(&st, 5)["state"], "window", "{st}");
    assert_eq!(item(&st, 1)["state"], "window", "the P0 coordinator stays active: {st}");
    s.foreign_live(&[("9", "T-9 [P0] Urgent request", "pending", "")]);
    s.post_create("T-9 [P0] Urgent request", "9", &[]);
    let st = s.store();
    assert_eq!(item(&st, 9)["state"], "window");
    assert_eq!(item(&st, 5)["state"], "backlog");
    assert_eq!(st["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == "window").count(), 5);
}

/// Repair a legacy overfull list by priority, including the P0 coordinator with a higher stable number.
#[test]
fn an_existing_p0_coordinator_outranks_lower_priority_live_tasks() {
    let s = Scratch::new("p0-existing");
    s.live(&[
        ("1", "T-1 [P1] First", "pending", ""),
        ("2", "T-2 [P1] Second", "pending", ""),
        ("3", "T-3 [P1] Third", "pending", ""),
        ("4", "T-4 [P1] Fourth", "pending", ""),
        ("5", "T-5 [P1] Fifth", "pending", ""),
        ("9", "T-9 [P0] Coordinate", "in_progress", "main"),
    ]);
    let out = s.create("T-10 [P2] Later");
    assert!(!blocked(&out) && out.contains("saved to backlog as T-10"), "{out}");
    let st = s.store();
    assert_eq!(item(&st, 9)["state"], "window", "{st}");
    assert_eq!(item(&st, 5)["state"], "backlog", "{st}");
}

#[test]
fn an_existing_p0_backlog_task_replaces_a_lower_priority_native_task() {
    let s = Scratch::new("stored-p0");
    s.live(&[
        ("1", "T-1 [P1] First", "pending", ""),
        ("2", "T-2 [P1] Second", "pending", ""),
        ("3", "T-3 [P1] Third", "pending", ""),
        ("4", "T-4 [P1] Fourth", "pending", ""),
        ("5", "T-5 [P1] Fifth", "pending", ""),
    ]);
    s.seed_store(SID, &[(9, 0, "Coordinate", "backlog")]);
    s.archive_backlog(9);
    let out = s.create("T-10 [P2] Later");
    assert!(!blocked(&out) && out.contains("saved to backlog as T-10"), "{out}");
    s.post_update(json!({"taskId":"1","status":"pending"}));
    let st = s.store();
    assert_eq!(item(&st, 9)["state"], "window", "{st}");
    assert_eq!(item(&st, 5)["state"], "backlog", "{st}");
    let native = s.native_tasks();
    assert!(native.iter().any(|t| t["subject"] == "T-9 [P0] Coordinate"), "{native:?}");
    assert!(!native.iter().any(|t| t["subject"] == "T-5 [P1] Fifth"), "{native:?}");
    assert_eq!(native.len(), 6, "five active rows plus index");
}

#[test]
fn priority_ranking_and_window_size_follow_configuration() {
    let s = Scratch::new("configured");
    let env = [("ANTIHALL_TASK_WINDOW_SIZE", "1"), ("ANTIHALL_TASK_WINDOW_PRIORITY", "0")];
    for subject in ["T-1 [P2] First", "T-2 [P0] Urgent"] {
        let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject": subject})), &env);
        assert!(!blocked(&out), "{out}");
    }
    let st = s.store();
    assert_eq!(item(&st, 1)["state"], "window", "priority off keeps the first task: {st}");
    assert_eq!(item(&st, 2)["state"], "backlog", "configured one-slot hard cap: {st}");
}

#[test]
fn parallel_creates_cannot_overfill_the_window() {
    let s = Scratch::new("race");
    let outs: Vec<String> = std::thread::scope(|sc| {
        let hs: Vec<_> = (1..=7)
            .map(|n| {
                let s = &s;
                sc.spawn(move || s.create(&format!("T-{n} [P1] Task {n}")))
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let refused = outs.iter().filter(|o| blocked(o)).count();
    assert_eq!(refused, 0, "every parallel create is accepted: {outs:?}");
    assert_eq!(s.store()["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == "backlog").count(), 2);
    let reserved = s.store()["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == "window").count();
    assert_eq!(reserved, 5);
}

#[test]
fn a_taken_number_is_refused_with_the_next_free_one() {
    let s = Scratch::new("dup");
    s.live(&[("1", "T-3 [P1] Review the plan", "pending", "")]);
    let out = s.create("T-3 [P1] Something else");
    let out = format!("{out}{}", s.details());
    // a LIVE holder: the next free number AND renaming the holder are both offered
    assert!(blocked(&out) && out.contains("taskId=1 to rename") && out.contains("T-4 [P1] Something else"), "{out}");
    // a store-only holder (no live task) keeps the free-number step
    let s2 = Scratch::new("dup2");
    s2.live(&[("9", "T-1 [P1] Unrelated", "pending", "")]);
    s2.seed_store(SID, &[(3, 1, "Review the plan", "backlog")]);
    let out = s2.create("T-3 [P1] Something else");
    assert!(blocked(&out) && out.contains("T-4 [P1] Something else"), "{out}");
}

#[test]
fn a_backlog_task_of_higher_priority_is_pulled_first() {
    let s = Scratch::new("order");
    s.live(&[("1", "T-1 [P1] One", "pending", "")]);
    s.seed_store(SID, &[(1, 1, "One", "window"), (7, 0, "Urgent ask", "backlog")]);
    s.archive_backlog(7);
    let out = s.create("T-30 [P2] Nice to have");
    assert!(!blocked(&out), "{out}");
    s.post_update(json!({"taskId":"1","status":"pending"}));
    assert_eq!(item(&s.store(), 7)["state"], "window", "the stored P0 takes an active slot automatically");
    assert!(s.native_tasks().iter().any(|t| t["subject"] == "T-7 [P0] Urgent ask"), "the P0 is restored to the native list");
    assert!(!blocked(&s.create("T-7 [P0] Urgent ask")), "replaying the restored task is idempotent");
    assert_eq!(s.native_tasks().iter().filter(|t| t["subject"] == "T-7 [P0] Urgent ask").count(), 1);
}

#[test]
fn an_in_progress_task_without_an_owner_gets_actionable_advice() {
    let s = Scratch::new("owner");
    s.live(&[("1", "T-1 [P1] One", "pending", "")]);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let out = s.update(json!({"taskId": "1", "status": "in_progress"}));
    assert!(!blocked(&out) && out.contains("additionalContext") && out.contains("TaskUpdate taskId=1 status=in_progress owner="), "{out}");
    let owned = s.update(json!({"taskId": "1", "status": "in_progress", "owner": "lane-a"}));
    assert!(!blocked(&owned) && !owned.contains("no owner"), "{owned}");
}

/// With no agent running there is nobody else to name: the advice is silent, and no owner is stored for the task.
#[test]
fn an_in_progress_task_without_an_owner_is_silent_with_no_agent_running() {
    let s = Scratch::new("owner-alone");
    s.live(&[("1", "T-1 [P1] One", "pending", "")]);
    let out = s.update(json!({"taskId": "1", "status": "in_progress"}));
    assert!(!blocked(&out) && !out.contains("no owner"), "{out}");
    assert_eq!(s.native_tasks()[0]["owner"], "");
}

#[test]
fn blocked_updates_keep_native_records_visible_even_past_the_configured_threshold() {
    let s = Scratch::new("blocked");
    s.live(&[("1", "T-1 [P1] One", "pending", ""), ("2", "T-2 [P0] Two", "pending", ""), ("3", "T-3 [P2] Three", "pending", "")]);
    // within the cap (guards.taskWindowBlockedKeep = 1): saved as blocked and left in the window, no delete order
    let keep1 = [("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "1")];
    let upd = |s: &Scratch, id: &str, why: &str| s.run(&s.payload("PreToolUse", "TaskUpdate", json!({"taskId": id, "metadata": {"blockedOn": why}})), &keep1);
    let out = upd(&s, "1", "owner decision on the API");
    assert!(!blocked(&out), "within the cap the blocked task stays visible: {out}");
    let it = item(&s.store(), 1);
    assert_eq!(it["state"], "blocked");
    assert_eq!(it["blockedOn"], "owner decision on the API");
    // Past the threshold, the store retains the blocked task while its full native record stays visible.
    let path = s.home().join(".claude/tasks/session-0a1b2c3d/2.json");
    let original = json!({"id":"2","subject":"T-2 [P0] Two","description":"complete blocked details","status":"pending","owner":"","metadata":{"custom":"preserve"},"blocks":["99"],"blockedBy":[]}).to_string();
    std::fs::write(&path, &original).unwrap();
    let out = upd(&s, "2", "waiting on the vendor");
    assert!(!blocked(&out) && !out.contains("status=deleted"), "{out}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original, "overflow preserves the complete native record byte-for-byte");
    assert_eq!(item(&s.store(), 2)["state"], "blocked");
    // An explicit user deletion is allowed and retires the saved row while retaining its history.
    assert!(!blocked(&s.update(json!({"taskId": "2", "status": "deleted"}))));
    std::fs::remove_file(&path).unwrap();
    s.post_update(json!({"taskId": "2", "status": "deleted"}));
    assert_eq!(item(&s.store(), 2)["state"], "dropped");
    s.post_update(json!({"taskId":"1","status":"pending"}));
    assert!(!path.exists(), "the explicitly deleted blocked task never reappears");
    // A zero threshold also preserves the native task and allows the requested blocked update.
    let out = s.run(
        &s.payload("PreToolUse", "TaskUpdate", json!({"taskId": "3", "metadata": {"blockedOn": "waiting on legal"}})),
        &[("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "0")],
    );
    assert!(!blocked(&out) && !out.contains("status=deleted"), "{out}");
    assert!(s.home().join(".claude/tasks/session-0a1b2c3d/3.json").exists());
}

/// The live non-archived rows of a number in the store.
fn rows(store: &Value, n: u64) -> Vec<Value> {
    store["tasks"].as_array().unwrap().iter().filter(|t| t["n"] == n && t["archived"] != true).cloned().collect()
}

fn titles(store: &Value) -> Vec<String> {
    store["tasks"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap_or("").to_string()).collect()
}

/// T-100 (P0 task loss): a blocked task renamed in the same call is saved under its NEW number, and another task renamed to its old number
/// in the same batch never overwrites it. Both tasks survive in native records and the store with their full details.
#[test]
fn a_renamed_blocked_task_and_a_task_renamed_into_its_old_number_both_survive() {
    let s = Scratch::new("lossless");
    s.live(&[("86", "T-10 [P1] Rotate VIN fails", "pending", ""), ("108", "T-9 [P2] Android online mode", "pending", "")]);
    let keep0 = [("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "0")];
    let call = json!({"taskId": "86", "subject": "T-8 [P1] Rotate VIN fails", "status": "pending", "metadata": {"blockedOn": "needs field verification"}});
    let native = s.home().join(".claude/tasks/session-0a1b2c3d/86.json");
    let before = std::fs::read_to_string(&native).unwrap();
    let out = s.run(&s.payload("PreToolUse", "TaskUpdate", call), &keep0);
    assert!(!blocked(&out) && !out.contains("status=deleted") && out.contains("T-8"), "{out}");
    assert_eq!(std::fs::read_to_string(&native).unwrap(), before, "the guard preserves native details before the harness applies the rename");
    let st = s.store();
    let row = rows(&st, 8);
    assert_eq!(row.len(), 1, "saved under the NEW number: {st}");
    assert_eq!((row[0]["title"].as_str(), row[0]["state"].as_str(), row[0]["id"].as_str()), (Some("Rotate VIN fails"), Some("blocked"), Some("86")));
    // The harness applies the accepted rename while preserving the native record's other fields.
    let mut renamed: Value = serde_json::from_str(&before).unwrap();
    renamed["subject"] = json!("T-8 [P1] Rotate VIN fails");
    renamed["metadata"] = json!({"blockedOn":"needs field verification"});
    std::fs::write(&native, renamed.to_string()).unwrap();
    s.post_update(json!({"taskId":"86","subject":"T-8 [P1] Rotate VIN fails"}));
    // #108 now takes the free T-10 number. Both native tasks and their durable rows survive.
    s.live(&[("108", "T-10 [P2] Android online mode", "pending", "")]);
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P2] Android online mode"}));
    let mid = s.store();
    let mt = titles(&mid);
    assert!(mt.iter().any(|t| t == "Rotate VIN fails") && mt.iter().any(|t| t == "Android online mode"), "both survive while both are live: {mid}");
    let rot_mid = rows(&mid, 8);
    assert_eq!((rot_mid.len(), rot_mid[0]["title"].as_str(), rot_mid[0]["state"].as_str()), (1, Some("Rotate VIN fails"), Some("blocked")), "{mid}");
    // Replaying the new number preserves both tasks and the saved blocked state.
    s.live(&[("108", "T-10 [P2] Android online mode", "pending", "")]);
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P2] Android online mode"}));
    assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&native).unwrap()).unwrap(), renamed);
    let st = s.store();
    let all = titles(&st);
    assert!(all.iter().any(|t| t == "Rotate VIN fails") && all.iter().any(|t| t == "Android online mode"), "both survive: {st}");
    let rot = rows(&st, 8);
    assert_eq!(rot.len(), 1);
    assert_eq!((rot[0]["title"].as_str(), rot[0]["state"].as_str()), (Some("Rotate VIN fails"), Some("blocked")));
    let and = rows(&st, 10);
    assert_eq!((and.len(), and[0]["title"].as_str(), and[0]["id"].as_str()), (1, Some("Android online mode"), Some("108")));
}

/// A waiting row is never retitled or re-id'd by a live task that takes its number: both are kept, the live one under a free number.
#[test]
fn a_live_task_taking_a_waiting_rows_number_never_overwrites_it() {
    let s = Scratch::new("collide");
    s.seed_store(SID, &[(10, 1, "Rotate VIN fails", "blocked")]);
    s.live(&[("108", "T-10 [P2] Android online mode", "pending", "")]);
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P2] Android online mode"}));
    let st = s.store();
    let waiting = rows(&st, 10);
    assert_eq!((waiting.len(), waiting[0]["title"].as_str(), waiting[0]["state"].as_str()), (1, Some("Rotate VIN fails"), Some("blocked")), "{st}");
    let android: Vec<Value> = st["tasks"].as_array().unwrap().iter().filter(|t| t["title"] == "Android online mode").cloned().collect();
    assert_eq!((android.len(), android[0]["id"].as_str()), (1, Some("108")), "{st}");
    // a second sync is stable (no duplicate rows)
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P2] Android online mode"}));
    assert_eq!(s.store()["tasks"].as_array().unwrap().len(), 2);
}

/// A save onto a number whose row is finished (done) writes a NEW row with the incoming task and archives the old one: the claim "saved to
/// the backlog" is true, and the old finished task never outranks the new ones.
#[test]
fn a_save_onto_a_done_rows_number_archives_it_and_writes_a_new_row() {
    let s = Scratch::new("donerow");
    five_live(&s);
    s.seed_store(SID, &[(20, 0, "Groups re-formation", "done")]);
    let out = s.create("T-20 [P2] Tier system");
    assert!(!blocked(&out) && out.contains("active window 5/5") && out.contains("saved to backlog as T-20 (1 in backlog)"), "{out}");
    let st = s.store();
    let live_rows = rows(&st, 20);
    assert_eq!((live_rows.len(), live_rows[0]["title"].as_str(), live_rows[0]["state"].as_str()), (1, Some("Tier system"), Some("backlog")), "{st}");
    let old: Vec<Value> = st["tasks"].as_array().unwrap().iter().filter(|t| t["title"] == "Groups re-formation").cloned().collect();
    assert_eq!((old.len(), old[0]["state"].as_str(), old[0]["archived"].as_bool()), (1, Some("done"), Some(true)), "kept, archived: {st}");
    // the freed slot names the NEW task, never the archived P0 one
    s.live(&[
        ("1", "T-1 [P0] Ship the release", "in_progress", "main"),
        ("2", "T-2 [P0] Fix the deploy", "pending", ""),
        ("3", "T-3 [P1] Review the plan", "pending", ""),
        ("4", "T-4 [P1] Docs sweep", "pending", ""),
        ("5", "T-5 [P2] CPU profile", "completed", ""),
    ]);
    let out = s.post_update(json!({"taskId": "5", "status": "deleted"}));
    assert!(!out.contains("Groups re-formation"), "{out}");
}

/// A backlog row pulled live (its create passes and reserves the row, state window) and then retitled is that same row: matched by its
/// number, never stranded as a backlog twin that outranks new tasks.
#[test]
fn a_backlog_row_pulled_live_and_retitled_is_not_stranded() {
    let s = Scratch::new("pulled");
    s.seed_store(SID, &[(10, 1, "Rotate VIN fails", "backlog")]);
    let out = s.create("T-10 [P1] Rotate VIN fails");
    assert!(!blocked(&out), "{out}");
    s.foreign_live(&[("108", "T-10 [P1] Rotate VIN fails", "pending", "")]);
    s.post_create("T-10 [P1] Rotate VIN fails", "108", &[]);
    s.foreign_live(&[("108", "T-10 [P1] Rotate VIN fails (field check)", "pending", "")]);
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P1] Rotate VIN fails (field check)"}));
    let st = s.store();
    let r10 = rows(&st, 10);
    assert_eq!((r10.len(), r10[0]["id"].as_str(), r10[0]["state"].as_str()), (1, Some("108"), Some("window")), "{st}");
    assert_eq!(st["tasks"].as_array().unwrap().len(), 1, "no stranded backlog twin: {st}");
}

/// A failed or unverified store save tells the agent: the task stays live, never ordered deleted.
#[test]
fn a_failed_store_save_tells_the_agent_and_never_orders_the_delete() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("savefail");
    s.live(&[("86", "T-10 [P1] Rotate VIN fails", "pending", "")]);
    let dir = s.store_path(SID).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let call = json!({"taskId": "86", "status": "pending", "metadata": {"blockedOn": "needs field verification"}});
    let out = s.run(&s.payload("PreToolUse", "TaskUpdate", call), &[("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "0")]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(blocked(&out) && out.contains("could not be saved") && out.contains("do not delete it") && !out.contains("status=deleted"), "{out}");
}

/// A dup block on a number a LIVE task holds orders renaming that holder (its id), not a new number.
#[test]
fn a_taken_number_orders_renaming_the_live_holder() {
    let s = Scratch::new("holder");
    five_live(&s);
    let out = s.create("T-2 [P0] Something else");
    let out = format!("{out}{}", s.details());
    assert!(blocked(&out) && out.contains("taskId=2 to rename") && out.contains("TaskCreate subject=\"T-6 [P0] Something else\""), "{out}");
}

/// A task a LIVE agent works (in progress, its owner names a running agent) is covered, not parked: its blockedOn is never refused or
/// ordered deleted, and it does not count against the cap. Overflow blocked tasks and tasks owned by unknown agents or the coordinator
/// remain visible with their native details intact.
/// Slice B3: the pair rule orders one task per live agent, so with six live agents (more than the window size) the window must not
/// count the agents' own tasks, or the pairing TaskCreate deadlocks. A task no live agent owns still counts, and the switch off restores
/// the old count.
#[test]
fn tasks_owned_by_live_agents_take_no_window_slot() {
    let s = Scratch::new("agents6");
    let names = ["lane-a", "lane-b", "lane-c", "lane-d", "lane-e", "lane-f"];
    let tasks: Vec<(String, String, String, String)> =
        names.iter().enumerate().map(|(i, n)| ((i + 1).to_string(), format!("T-{} [P1] Work {n}", i + 1), "in_progress".to_string(), n.to_string())).collect();
    let refs: Vec<(&str, &str, &str, &str)> = tasks.iter().map(|(a, b, c, d)| (a.as_str(), b.as_str(), c.as_str(), d.as_str())).collect();
    s.live(&refs);
    s.launch(&names);
    s.track(&names);
    let out = s.create("T-7 [P1] Pairing task");
    assert!(!blocked(&out), "six live agents own six tasks: the seventh create is not refused: {out}");
    let off = s.run(
        &s.payload("PreToolUse", "TaskCreate", json!({"subject": "T-8 [P1] Another", "description": "d"})),
        &[("ANTIHALL_TASK_WINDOW_AGENT_OWNED_FREE", "0")],
    );
    assert!(!blocked(&off) && off.contains("saved to backlog as T-8"), "switch off: the old count: {off}");
}

/// Slice B3 review: one live owner frees at most `task_window.agent_owned_free_per_owner` (1) task, and an owner whose liveness is only
/// the transcript's (no tracker row) frees none. Four tasks of one live agent plus two plain ones count 1 + 2 + ... = 5 of 5: full.
#[test]
fn one_owner_frees_one_task_and_unknown_liveness_frees_none() {
    let s = Scratch::new("perowner");
    s.live(&[
        ("1", "T-1 [P1] A one", "in_progress", "lane-a"),
        ("2", "T-2 [P1] A two", "in_progress", "lane-a"),
        ("3", "T-3 [P1] A three", "in_progress", "lane-a"),
        ("4", "T-4 [P1] A four", "in_progress", "lane-a"),
        ("5", "T-5 [P1] Plain", "pending", ""),
        ("6", "T-6 [P1] Plain two", "pending", ""),
    ]);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let out = s.create("T-7 [P1] More");
    assert!(
        !blocked(&out) && out.contains("saved to backlog as T-7") && out.contains("active window 5/5"),
        "four tasks of one live owner free exactly one: {out}"
    );
    let s2 = Scratch::new("unknownlive");
    s2.live(&[
        ("1", "T-1 [P1] A one", "in_progress", "lane-a"),
        ("2", "T-2 [P1] B", "pending", ""),
        ("3", "T-3 [P1] C", "pending", ""),
        ("4", "T-4 [P1] D", "pending", ""),
        ("5", "T-5 [P1] E", "pending", ""),
    ]);
    s2.launch(&["lane-a"]);
    let out2 = s2.create("T-6 [P1] More");
    assert!(!blocked(&out2) && out2.contains("saved to backlog as T-6"), "a transcript-only owner frees nothing: {out2}");
}

#[test]
fn a_running_agents_task_may_always_set_blocked_on() {
    let s = Scratch::new("running");
    s.live(&[
        ("1", "T-1 [P1] One", "pending", ""),
        ("2", "T-2 [P0] Two", "in_progress", "lane-a"),
        ("3", "T-3 [P2] Three", "pending", ""),
        ("4", "T-4 [P2] Four", "in_progress", "lane-dead"),
        ("5", "T-5 [P2] Five", "in_progress", "main"),
    ]);
    // lane-a is launched in the background and still running; lane-dead never was
    let ts = "2999-01-01T00:00:00.000Z";
    let launch = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_ag0", "name": "Agent", "input": {"description": "lane a work", "name": "lane-a", "prompt": "p", "run_in_background": true}}]}, "timestamp": ts});
    let text = "Async agent launched successfully. (internal metadata)\nagentId: a000000000000001 (internal ID)\nThe agent is working in the background.\noutput_file: /tmp/x/a000000000000001.output\n";
    let res = json!({"type": "user", "message": {"role": "user", "content": [{"tool_use_id": "toolu_ag0", "type": "tool_result", "content": [{"type": "text", "text": text}]}]}, "timestamp": ts});
    let mut t = std::fs::read_to_string(s.transcript()).unwrap();
    t.push_str(&format!("{launch}\n{res}\n"));
    std::fs::write(s.transcript(), t).unwrap();
    let keep0 = [("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "0")];
    let upd = |id: &str, why: &str| s.run(&s.payload("PreToolUse", "TaskUpdate", json!({"taskId": id, "metadata": {"blockedOn": why}})), &keep0);
    let out = upd("2", "waiting on lane-a");
    assert!(!blocked(&out), "an in-progress task owned by a live agent is never refused: {out}");
    let out = upd("3", "waiting on legal");
    assert!(!blocked(&out) && !out.contains("status=deleted"), "an overflow blocked task stays visible: {out}");
    assert_eq!(item(&s.store(), 3)["state"], "blocked");
    assert!(s.home().join(".claude/tasks/session-0a1b2c3d/3.json").exists());
    let out = upd("4", "waiting on lane-dead");
    assert!(!blocked(&out) && !out.contains("status=deleted"), "an owned task remains visible even when its owner is unknown: {out}");
    let out = upd("5", "waiting on me");
    assert!(!blocked(&out) && !out.contains("status=deleted"), "the coordinator's owned task remains visible: {out}");
}

#[test]
fn kept_blocked_tasks_take_no_active_slot_and_show_in_the_backlog_line() {
    let s = Scratch::new("blockedslot");
    // five live tasks, one of them kept blocked: a sixth create still fits (the blocked one takes no active slot)
    five_live(&s);
    assert!(!blocked(&s.update(json!({"taskId": "5", "metadata": {"blockedOn": "owner decision"}}))));
    let out = s.create("T-6 [P2] One more");
    assert!(!blocked(&out), "a kept blocked task takes no active slot: {out}");
    // and the backlog line counts it
    let out = s.create("T-7 [P2] And another");
    assert!(!blocked(&out) && out.contains("1 blocked") && out.contains("saved to backlog as T-7"), "the backlog line names the blocked count: {out}");
    // worked again: it is a window task once more
    s.post_update(json!({"taskId": "5", "status": "in_progress", "owner": "main"}));
    assert_eq!(item(&s.store(), 5)["state"], "window");
}

/// An existing list (legacy subjects, over the window) never deadlocks: finishing, deleting and status changes pass; only creates
/// are refused, with the order to reconcile.
#[test]
fn a_legacy_list_over_the_window_never_deadlocks() {
    let s = Scratch::new("legacy");
    let tasks: Vec<(String, String)> = (1..=15).map(|i| (i.to_string(), format!("Legacy task number {i}"))).collect();
    let rows: Vec<(&str, &str, &str, &str)> = tasks.iter().map(|(i, t)| (i.as_str(), t.as_str(), "pending", "")).collect();
    s.live(&rows);
    assert!(!blocked(&s.update(json!({"taskId": "1", "status": "completed"}))));
    assert!(!blocked(&s.update(json!({"taskId": "2", "status": "deleted"}))));
    assert!(!blocked(&s.update(json!({"taskId": "3", "status": "pending"}))));
    let out = s.create("T-16 [P1] New ask");
    assert!(!blocked(&out) && out.contains("saved to backlog as T-16"), "{out}");
}

#[test]
fn a_free_slot_restores_the_highest_priority_backlog_task_automatically() {
    let s = Scratch::new("slot");
    s.live(&[("1", "T-1 [P1] One", "pending", "")]);
    s.seed_store(SID, &[(9, 0, "Next up", "backlog")]);
    s.archive_backlog(9);
    s.post_update(json!({"taskId": "1", "status": "pending"})); // syncs T-1 into the store with its id
    std::fs::remove_file(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap();
    let out = s.post_update(json!({"taskId": "1", "status": "deleted"}));
    assert!(!blocked(&out), "{out}");
    assert_eq!(item(&s.store(), 9)["state"], "window");
    assert!(s.native_tasks().iter().any(|t| t["subject"] == "T-9 [P0] Next up"), "the backlog task is restored without a manual reconcile");
    assert_eq!(item(&s.store(), 1)["state"], "dropped", "kept, never deleted");
}

#[test]
fn the_switch_off_restores_the_old_answers() {
    let s = Scratch::new("off");
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject": "anything goes"})), &[("ANTIHALL_TASK_WINDOW", "0")]);
    assert!(!blocked(&out), "{out}");
}

/// The skills state the rules exactly as the config does (both ports), so the guard and the skills cannot drift.
#[test]
fn the_skills_hold_the_configured_rules_text() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    let cfg: toml::Value = toml::from_str(&std::fs::read_to_string(root.join("engine/defaults/task_guards.toml")).unwrap()).unwrap();
    let rules = cfg["task_window"]["skill_rules"]["value"].as_str().unwrap();
    for f in [
        "skills/tasks-reconcile/SKILL.md",
        "skills/handover/SKILL.md",
        "codex/skills/anti-hall-tasks-reconcile/SKILL.md",
        "codex/skills/anti-hall-handover/SKILL.md",
    ] {
        let body = std::fs::read_to_string(root.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
        assert!(body.contains(rules), "{f} must hold task_window.skill_rules verbatim");
    }
}

/// A blocking update whose store cannot be read is told to the agent (keep it live, do not delete it), never silently allowed.
#[test]
fn an_unreadable_store_on_a_blocking_update_tells_the_agent() {
    let s = Scratch::new("unreadable");
    s.live(&[("2", "T-2 [P1] Wait on legal", "pending", "")]);
    std::fs::create_dir_all(s.store_path(SID).parent().unwrap()).unwrap();
    std::fs::write(s.store_path(SID), "{not json").unwrap();
    let out = s.update(json!({"taskId": "2", "metadata": {"blockedOn": "waiting on legal"}}));
    assert!(blocked(&out) && out.contains("could not be saved to the backlog store") && out.contains("keep task 2 live and do not delete it"), "{out}");
}

/// A blocking update whose store lock cannot be taken in time is told to the agent too, never silently allowed.
#[test]
fn a_busy_store_lock_on_a_blocking_update_tells_the_agent() {
    use std::os::unix::io::AsRawFd;
    let s = Scratch::new("lockbusy");
    s.live(&[("2", "T-2 [P1] Wait on legal", "pending", "")]);
    let lock_dir = s.home().join(".anti-hall/task-window");
    std::fs::create_dir_all(&lock_dir).unwrap();
    let held = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(lock_dir.join(format!("{SID}.flock"))).unwrap();
    // SAFETY: `flock` takes a valid open fd owned by `held` and has no memory-safety preconditions.
    assert_eq!(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0, "the test holds the store lock");
    let out = s.update(json!({"taskId": "2", "metadata": {"blockedOn": "waiting on legal"}}));
    assert!(blocked(&out) && out.contains("could not be saved to the backlog store") && out.contains("keep task 2 live and do not delete it"), "{out}");
}

/// The visible line of the live-holder duplicate block offers both options (rename first) and stays within 115 chars even for a long
/// new subject; the exact subject for the free number is in the saved details.
#[test]
fn the_dup_holder_line_offers_both_options_rename_first() {
    let s = Scratch::new("dupline");
    s.live(&[("1", "T-3 [P1] Review the plan", "pending", "")]);
    let long = "T-3 [P1] Something else with a rather long subject that would overflow the visible line of the block message";
    let out = s.create(long);
    assert!(blocked(&out), "{out}");
    let line = out.split("\\n").find(|l| l.contains("to rename")).unwrap_or("");
    let line = line.split(" (details:").next().unwrap_or(line); // the pointer to the saved details is added after the text
    let (r, c) = (line.find("taskId=1 to rename"), line.find("TaskCreate"));
    assert!(r.is_some() && c.is_some() && r < c, "both options, rename first: {line}");
    assert!(line.chars().count() <= 115, "the visible line stays within 115 chars ({}): {line}", line.chars().count());
    assert!(s.details().contains("TaskCreate subject=\"T-4 [P1] Something else with a rather long subject"), "details hold the exact subject: {}", s.details());
}

/// A replay of the same create retains the existing row and native ID.
#[test]
fn identical_live_create_replays_do_not_direct_the_agent_to_duplicate_the_task() {
    let s = Scratch::new("live-replay");
    s.live(&[("10", "T-1 [P1] Identical title", "pending", "")]);
    let replay = s.create("T-1 [P1] Identical title");
    assert!(!blocked(&replay), "{replay}");
    assert!(!s.details().contains("T-2 [P1] Identical title"));
    assert_eq!(s.store()["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(item(&s.store(), 1)["id"], "10");
    assert_eq!(s.native_tasks().len(), 1);
}

/// A foreign project's shared backlog index is never rewritten by this project's projection.
#[test]
fn foreign_project_native_index_is_preserved_and_local_save_is_reported() {
    let s = Scratch::new("foreign-index");
    five_live(&s);
    let dir = s.home().join(".claude/tasks/session-0a1b2c3d");
    let foreign = json!({"id":"100","subject":"T-∞ Backlog: 1 more (1 P0, 0 P1) · next: T-99 [P0] Foreign","status":"pending","metadata":{"antiHallTaskStore":"/other/project/.anti-hall/tasks/store/shared.json"}}).to_string();
    std::fs::write(dir.join("100.json"), &foreign).unwrap();
    let before: Vec<_> = s.native_tasks();
    let pre = s.create("T-20 [P2] Local overflow");
    assert!(!blocked(&pre), "{pre}");
    let post = s.post_update(json!({"taskId":"2","status":"pending"}));
    assert!(pre.contains("saved to backlog as T-20") && post.contains("belongs to another project store"), "{pre}{post}");
    assert_eq!(item(&s.store(), 20)["state"], "backlog");
    assert_eq!(s.native_tasks(), before);
    assert_eq!(std::fs::read_to_string(dir.join("100.json")).unwrap(), foreign);
}

#[test]
fn a_shared_list_without_an_index_preserves_another_projects_native_tasks() {
    let s = Scratch::new("foreign-no-index");
    s.foreign_live(&[("1", "T-1 [P2] Another project", "pending", "")]);
    let native = s.home().join(".claude/tasks/session-0a1b2c3d");
    let shared = s.home().join(".claude/tasks/shared-team");
    std::fs::rename(native, &shared).unwrap();
    let before = std::fs::read_to_string(shared.join("1.json")).unwrap();
    let env = [("CLAUDE_CODE_TASK_LIST_ID", "shared-team"), ("ANTIHALL_TASK_WINDOW_SIZE", "1")];
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-2 [P0] Local urgent"})), &env);
    assert_eq!(std::fs::read_to_string(shared.join("1.json")).unwrap(), before, "{out}");
    assert_eq!(
        std::fs::read_dir(&shared).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|ext| ext == "json")).count(),
        1,
        "projection must refuse to claim a foreign list: {out}"
    );
    let st: Value = serde_json::from_str(&std::fs::read_to_string(s.store_path("shared-team")).unwrap()).unwrap();
    assert_eq!(item(&st, 1)["state"], "window", "the foreign task must remain visible: {st}");
}

#[test]
fn ranking_keeps_another_sessions_task_visible_in_the_same_project() {
    let s = Scratch::new("other-session");
    s.live(&[("1", "T-1 [P2] Session A work", "pending", "")]);
    let path = s.store_path(SID);
    let mut st = s.store();
    st["tasks"][0]["createdBy"] = json!(OLD);
    std::fs::write(path, st.to_string()).unwrap();
    let before = std::fs::read_to_string(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap();
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-2 [P0] Urgent"})), &[("ANTIHALL_TASK_WINDOW_SIZE", "1")]);
    assert_eq!(std::fs::read_to_string(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap(), before, "{out}");
    assert_eq!(item(&s.store(), 1)["state"], "window");
    assert_eq!(item(&s.store(), 2)["state"], "backlog");
}

#[test]
fn ranking_never_displaces_an_owned_or_in_progress_native_task() {
    for (tag, status, owner) in [("owned", "pending", "unknown-owner"), ("working", "in_progress", ""), ("main", "in_progress", "main")] {
        let s = Scratch::new(tag);
        s.live(&[("1", "T-1 [P2] Protected work", status, owner)]);
        let before = std::fs::read_to_string(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap();
        let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-2 [P0] Urgent"})), &[("ANTIHALL_TASK_WINDOW_SIZE", "1")]);
        assert_eq!(std::fs::read_to_string(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap(), before, "{tag}: {out}");
        assert_eq!(item(&s.store(), 1)["state"], "window", "{tag}");
        assert_eq!(item(&s.store(), 2)["state"], "backlog", "{tag}");
    }
}

#[test]
fn expired_unconfirmed_reservations_free_the_slot_without_creating_a_native_task() {
    let s = Scratch::new("expired-reservation");
    s.foreign_live(&[]);
    s.seed_store(SID, &[(1, 0, "Refused create", "window")]);
    let mut store = s.store();
    store["tasks"][0]["reservedAt"] = json!(1);
    std::fs::write(s.store_path(SID), store.to_string()).unwrap();
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-2 [P1] Confirmable"})), &[("ANTIHALL_TASK_WINDOW_SIZE", "1")]);
    assert!(!blocked(&out), "{out}");
    assert_eq!(item(&s.store(), 2)["state"], "window", "expired reservation cannot consume capacity");
    assert!(s.native_tasks().iter().all(|task| task["subject"] != "T-1 [P0] Refused create"));
}

#[test]
fn a_missing_native_task_without_an_archive_is_never_recreated() {
    let s = Scratch::new("missed-delete");
    s.live(&[("1", "T-1 [P1] Deleted task", "pending", "")]);
    std::fs::remove_file(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap();
    s.post_update(json!({"taskId":"999","status":"pending"}));
    assert!(!s.native_tasks().iter().any(|task| task["id"] == "1"), "a missing task is not evidence of an archived task");
}

#[test]
fn a_deleted_previously_restored_task_does_not_reappear_from_a_stale_archive() {
    let s = Scratch::new("restored-then-deleted");
    let env = [("ANTIHALL_TASK_WINDOW_SIZE", "1")];
    s.live(&[("1", "T-1 [P2] Original", "pending", "")]);
    let path = s.home().join(".claude/tasks/session-0a1b2c3d/1.json");
    let original = json!({"id":"1","subject":"T-1 [P2] Original","description":"complete description","status":"pending","owner":"","metadata":{"custom":"value"},"blocks":["99"],"blockedBy":[]});
    std::fs::write(&path, original.to_string()).unwrap();
    s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-2 [P0] Urgent"})), &env);
    assert!(path.exists(), "a refused or unconfirmed create cannot displace the original");
    s.foreign_live(&[("3", "T-2 [P0] Urgent", "pending", "")]);
    s.post_create("T-2 [P0] Urgent", "3", &env);
    assert!(!path.exists(), "the confirmed P0 must first displace the original");
    s.foreign_live(&[("3", "T-2 [P0] Urgent", "completed", "")]);
    s.run(&s.payload("PostToolUse", "TaskUpdate", json!({"taskId":"3","status":"completed"})), &env);
    assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap(), original);
    std::fs::remove_file(&path).unwrap(); // the harness deleted it, but its PostToolUse hook was missed
    s.run(&s.payload("PostToolUse", "TaskUpdate", json!({"taskId":"999","status":"pending"})), &env);
    assert!(!path.exists(), "a consumed archive cannot resurrect a user-deleted task");
}

#[test]
fn a_joining_shared_session_merges_its_legacy_backlog_without_losing_collisions() {
    let s = Scratch::new("shared-join");
    s.foreign_live(&[]);
    std::fs::rename(s.home().join(".claude/tasks/session-0a1b2c3d"), s.home().join(".claude/tasks/shared-team")).unwrap();
    s.seed_store("shared-team", &[(9, 1, "Existing backlog", "backlog")]);
    s.seed_store(SID, &[(9, 2, "Joining backlog", "backlog"), (10, 2, "Another joining task", "backlog")]);
    let legacy = std::fs::read_to_string(s.store_path(SID)).unwrap();
    let env = [("CLAUDE_CODE_TASK_LIST_ID", "shared-team")];
    s.run(&s.payload("PostToolUse", "TaskUpdate", json!({"taskId":"999","status":"pending"})), &env);
    s.run(&s.payload("PostToolUse", "TaskUpdate", json!({"taskId":"999","status":"pending"})), &env);
    let st: Value = serde_json::from_str(&std::fs::read_to_string(s.store_path("shared-team")).unwrap()).unwrap();
    for title in ["Existing backlog", "Joining backlog", "Another joining task"] {
        assert_eq!(st["tasks"].as_array().unwrap().iter().filter(|row| row["title"] == title).count(), 1, "{st}");
    }
    let numbers: std::collections::HashSet<_> = st["tasks"].as_array().unwrap().iter().map(|row| row["n"].as_u64().unwrap()).collect();
    assert_eq!(numbers.len(), 3, "colliding numbers are assigned distinct durable rows: {st}");
    assert_eq!(std::fs::read_to_string(s.store_path(SID)).unwrap(), legacy);
}

#[test]
fn shared_list_ranking_is_stable_when_sessions_see_different_live_agents() {
    let s = Scratch::new("shared-agents");
    s.live(&[("1", "T-1 [P2] Working", "in_progress", "lane-a"), ("2", "T-2 [P1] Waiting", "pending", "")]);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let shared = s.home().join(".claude/tasks/shared-team");
    std::fs::rename(s.home().join(".claude/tasks/session-0a1b2c3d"), shared).unwrap();
    let mut initial = s.store();
    initial["session"] = json!("shared-team");
    std::fs::write(s.store_path("shared-team"), initial.to_string()).unwrap();
    let env = [("CLAUDE_CODE_TASK_LIST_ID", "shared-team"), ("ANTIHALL_TASK_WINDOW_SIZE", "2")];
    let mut payload = s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-3 [P0] Urgent"}));
    s.run(&payload, &env);
    let first: Value = serde_json::from_str(&std::fs::read_to_string(s.store_path("shared-team")).unwrap()).unwrap();
    payload["session_id"] = json!(OLD);
    payload["hook_event_name"] = json!("PostToolUse");
    payload["tool_name"] = json!("TaskUpdate");
    payload["tool_input"] = json!({"taskId":"1","status":"in_progress"});
    payload["transcript_path"] = json!(s.dir.join("other.jsonl"));
    std::fs::write(s.dir.join("other.jsonl"), "").unwrap();
    s.run(&payload, &env);
    let second: Value = serde_json::from_str(&std::fs::read_to_string(s.store_path("shared-team")).unwrap()).unwrap();
    for n in 1..=3 {
        assert_eq!(item(&first, n)["state"], item(&second, n)["state"], "session-local liveness cannot change the shared window");
    }
    assert_eq!(item(&second, 1)["state"], "window");
    assert_eq!(item(&second, 3)["state"], "backlog");
}

#[test]
fn a_subject_length_refusal_also_applies_to_a_backlog_advisory() {
    let s = Scratch::new("long-overflow");
    five_live(&s);
    std::fs::write(s.home().join(".anti-hall/settings.json"), json!({"handover":{"taskListEnforce":"block","taskSubjectMax":20}}).to_string()).unwrap();
    let subject = "T-20 [P2] This subject is longer than the configured limit";
    let out = s.create(subject);
    assert!(blocked(&out), "the ranked advisory cannot bypass the subject-length block: {out}");
    assert!(!s.native_tasks().iter().any(|task| task["subject"] == subject));
}

#[test]
fn syncing_a_matching_reservation_never_claims_another_sessions_native_task() {
    let s = Scratch::new("reservation-provenance");
    s.foreign_live(&[]);
    let env = [("ANTIHALL_TASK_WINDOW_SIZE", "1")];
    s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-1 [P2] Shared subject"})), &env);
    s.foreign_live(&[("10", "T-1 [P2] Shared subject", "pending", "")]);
    s.run(&s.payload("PostToolUse", "TaskCreate", json!({"subject":"T-1 [P2] Shared subject"})), &env);
    assert!(item(&s.store(), 1)["createdBy"].is_null(), "matching subject and reservation cannot establish creation ownership");
    let native = s.home().join(".claude/tasks/session-0a1b2c3d/10.json");
    let before = std::fs::read_to_string(&native).unwrap();
    s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":"T-2 [P0] Urgent"})), &env);
    s.foreign_live(&[("20", "T-2 [P0] Urgent", "pending", "")]);
    s.post_create("T-2 [P0] Urgent", "20", &env);
    assert_eq!(std::fs::read_to_string(native).unwrap(), before);
    assert_eq!(item(&s.store(), 1)["state"], "window");
    assert_eq!(item(&s.store(), 2)["state"], "backlog");
}

#[test]
fn an_explicitly_deleted_backlog_task_never_restores_its_active_archive() {
    let s = Scratch::new("delete-backlog");
    s.foreign_live(&[]);
    s.seed_store(SID, &[(9, 0, "Deleted backlog", "backlog")]);
    s.archive_backlog(9);
    let mut store = s.store();
    store["tasks"][0]["reservedAt"] = json!(1);
    store["tasks"].as_array_mut().unwrap().push(json!({"n":10,"p":1,"title":"Imported recovery","state":"backlog","id":"90","owner":"","blockedOn":"","at":1,"recoveryStore":"/original/project/.anti-hall/tasks/store/old.json"}));
    store["tasks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"n":11,"p":1,"title":"Archived history","state":"blocked","id":"90","owner":"","blockedOn":"history","at":1,"archived":true}));
    std::fs::write(s.store_path(SID), store.to_string()).unwrap();
    s.post_update(json!({"taskId":"90","status":"deleted"}));
    assert_eq!(item(&s.store(), 10)["state"], "backlog", "an unrelated recovery row with the same native ID is preserved");
    let history = s.store()["tasks"].as_array().unwrap().iter().find(|row| row["title"] == "Archived history").unwrap().clone();
    assert_eq!(history["state"], "blocked", "historical rows are immutable");
    assert_eq!(item(&s.store(), 9)["state"], "dropped");
    s.post_update(json!({"taskId":"999","status":"pending"}));
    assert!(!s.native_tasks().iter().any(|record| record["id"] == "90"));
    assert!(s.proj().join(format!(".anti-hall/tasks/native/{SID}/90/record.json")).exists(), "the archived bytes remain available as history");
}

#[test]
fn reused_native_id_after_deletion_cannot_authorize_displacing_another_sessions_task() {
    let s = Scratch::new("reused-deleted-id");
    let original = ("1", "T-1 [P2] Shared subject", "pending", "");
    s.live(&[original]);
    let path = s.home().join(".claude/tasks/session-0a1b2c3d/1.json");
    std::fs::remove_file(&path).unwrap();
    s.post_update(json!({"taskId":"1","status":"deleted"}));
    assert_eq!(item(&s.store(), 1)["state"], "dropped");

    s.foreign_live(&[original]);
    let before = std::fs::read(&path).unwrap();
    let env = [("ANTIHALL_TASK_WINDOW_SIZE", "1")];
    let urgent = "T-2 [P0] Urgent";
    s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject":urgent})), &env);
    s.foreign_live(&[("2", urgent, "pending", "")]);
    s.post_create(urgent, "2", &env);
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert!(item(&s.store(), 1)["createdBy"].is_null());
    assert_eq!(item(&s.store(), 2)["state"], "backlog");
}

#[test]
fn handover_never_requests_recreation_of_an_unconfirmed_create() {
    let s = Scratch::new("resume-unconfirmed");
    let subject = "T-1 [P1] Refused task";
    s.foreign_live(&[]);
    std::fs::create_dir_all(s.home().join(".claude/tasks/session-9f8e7d6c")).unwrap();
    let mut pre = s.payload("PreToolUse", "TaskCreate", json!({"subject":subject}));
    pre["session_id"] = json!(OLD);
    assert!(!blocked(&s.run(&pre, &[])));
    let predecessor: Value = serde_json::from_slice(&std::fs::read(s.store_path(OLD)).unwrap()).unwrap();
    assert!(item(&predecessor, 1)["reservedAt"].is_number());
    // No successful PostToolUse. The next session resumes from this store.
    s.resumed_from(OLD);
    let out = s.create("T-2 [P1] New task");
    assert!(!blocked(&out), "{out}");
    let store = s.store();
    assert_eq!(store["from"], OLD);
    assert!(item(&store, 1).is_null());
    assert_eq!(item(&store, 2)["state"], "window");
}

impl Scratch {
    /// A Stop payload for the task-pair guard.
    fn pair_stop(&self) -> String {
        let p = json!({"hook_event_name": "Stop", "session_id": SID, "cwd": self.proj(), "transcript_path": self.transcript()});
        self.run_check("task-pair-guard", &p, &[])
    }
}

/// GH #1277: the pair guard orders "TaskCreate a task per agent, owner = its name"; with a full window the create used to be saved to
/// the backlog (its native record projected away), so the owner update found no task and the pair guard fired again. A create made while a
/// live agent owns no task now enters the window and displaces the lowest pending unowned task; the owner update lands and Stop is clean.
#[test]
fn a_pair_create_into_a_full_window_displaces_an_unowned_task_and_reaches_a_clean_stop() {
    let s = Scratch::new("pairloop");
    s.live(&[
        ("1", "T-1 [P0] One", "pending", ""),
        ("2", "T-2 [P1] Two", "pending", ""),
        ("3", "T-3 [P1] Three", "pending", ""),
        ("4", "T-4 [P2] Four", "pending", ""),
        ("5", "T-5 [P2] Five", "pending", ""),
    ]);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let first = s.pair_stop();
    assert!(blocked(&first) && first.contains("lane-a"), "the pair guard orders a task for the new agent: {first}");
    // the ordered create: lower priority than everything in the window, yet it must enter the window
    let subject = "T-6 [P3] Pair lane-a";
    let out = s.create(subject);
    assert!(!blocked(&out) && !out.contains("saved to backlog as T-6"), "a pair create is not parked in the backlog: {out}");
    s.foreign_live(&[("60", subject, "pending", "")]);
    s.post_create(subject, "60", &[]);
    let tasks = s.native_tasks();
    assert!(tasks.iter().any(|t| t["subject"] == subject), "the pair task stays a native task: {tasks:?}");
    let st = s.store();
    assert_eq!(item(&st, 6)["state"], "window", "{st}");
    assert_eq!(item(&st, 5)["state"], "backlog", "the lowest pending unowned task made room: {st}");
    // the owner update lands on the native task, then Stop is clean
    assert!(!blocked(&s.update(json!({"taskId": "60", "owner": "lane-a"}))));
    s.foreign_live(&[("60", subject, "pending", "lane-a")]);
    s.post_update(json!({"taskId": "60", "owner": "lane-a"}));
    let last = s.pair_stop();
    assert!(!blocked(&last), "no contradictory order: {last}");
    // in-progress and owned tasks are never the ones displaced
    for n in 1..=4u64 {
        assert_eq!(item(&s.store(), n)["state"], "window");
    }
}

/// GH #1277 (b): a task the window parked in the backlog store under an agent's name pairs that agent, so the pair guard does not order
/// a second one; the switch off restores the old count.
#[test]
fn a_backlog_task_owned_by_the_agent_pairs_it_at_stop() {
    let s = Scratch::new("pairbacklog");
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    s.seed_store(SID, &[(7, 1, "Parked work", "backlog")]);
    let mut store = s.store();
    store["tasks"][0]["owner"] = json!("lane-a");
    std::fs::write(s.store_path(SID), store.to_string()).unwrap();
    let p = json!({"hook_event_name": "Stop", "session_id": SID, "cwd": s.proj(), "transcript_path": s.transcript()});
    let on = s.run_check("task-pair-guard", &p, &[]);
    assert!(!blocked(&on), "the parked task pairs lane-a: {on}");
    let off = s.run_check("task-pair-guard", &p, &[("ANTIHALL_PAIR_RULE_BACKLOG", "0")]);
    assert!(blocked(&off) && off.contains("lane-a"), "switch off: only the native list counts: {off}");
}

fn pending_five(s: &Scratch) {
    s.live(&[
        ("1", "T-1 [P0] One", "pending", ""),
        ("2", "T-2 [P1] Two", "pending", ""),
        ("3", "T-3 [P1] Three", "pending", ""),
        ("4", "T-4 [P2] Four", "pending", ""),
        ("5", "T-5 [P2] Five", "pending", ""),
    ]);
}

/// The create step: Pre, the harness creating the native record, then Post.
fn do_create(s: &Scratch, subject: &str, id: &str, env: &[(&str, &str)]) -> String {
    let out = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject": subject, "description": "d"})), env);
    s.foreign_live(&[(id, subject, "pending", "")]);
    s.post_create(subject, id, env);
    out
}

/// GH #1277: an unrelated create never takes the pair boost, so the real pair create that follows still gets it: spawn, unrelated create
/// (parked), Stop (blocked), pair create, owner update, clean Stop.
#[test]
fn an_unrelated_create_does_not_take_the_pair_boost_and_the_loop_still_ends() {
    let s = Scratch::new("pairunrel");
    pending_five(&s);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let out = do_create(&s, "T-6 [P3] Unrelated chore", "60", &[]);
    assert!(out.contains("saved to backlog as T-6"), "no evidence of a pair task: parked as before: {out}");
    assert!(blocked(&s.pair_stop()), "the pair guard still orders a task for the agent");
    let pair = do_create(&s, "T-7 [P3] Pair lane-a", "70", &[]);
    assert!(!pair.contains("saved to backlog as T-7"), "{pair}");
    assert_eq!(item(&s.store(), 7)["state"], "window");
    assert!(s.native_tasks().iter().any(|t| t["subject"] == "T-7 [P3] Pair lane-a"));
    s.foreign_live(&[("70", "T-7 [P3] Pair lane-a", "pending", "lane-a")]);
    s.post_update(json!({"taskId": "70", "owner": "lane-a"}));
    assert!(!blocked(&s.pair_stop()), "clean stop");
}

/// Owned, in-progress and another session's tasks are never the ones displaced by a pair create.
#[test]
fn a_pair_create_never_displaces_owned_in_progress_or_foreign_tasks() {
    let s = Scratch::new("pairprot");
    s.live(&[
        ("1", "T-1 [P2] Working", "in_progress", "main"),
        ("2", "T-2 [P2] Owned", "pending", "someone"),
        ("4", "T-4 [P2] Plain four", "pending", ""),
        ("5", "T-5 [P2] Plain five", "pending", ""),
    ]);
    s.foreign_live(&[("3", "T-3 [P2] Other session", "pending", "")]);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    do_create(&s, "T-6 [P3] Pair lane-a", "60", &[]);
    let st = s.store();
    for n in [1u64, 2, 3, 6] {
        assert_eq!(item(&st, n)["state"], "window", "T-{n} keeps its slot: {st}");
    }
    assert_eq!(item(&st, 5)["state"], "backlog", "{st}");
    assert!(s.native_tasks().iter().any(|t| t["subject"] == "T-3 [P2] Other session"));
}

/// The hold ends after task_window.pair_hold_ms: an unowned pair task then ranks by priority like any other.
#[test]
fn an_expired_pair_hold_ranks_the_task_by_priority_again() {
    let s = Scratch::new("pairexpire");
    pending_five(&s);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    do_create(&s, "T-6 [P3] Pair lane-a", "60", &[]);
    assert_eq!(item(&s.store(), 6)["state"], "window");
    let mut st = s.store();
    for row in st["tasks"].as_array_mut().unwrap() {
        if row["n"] == 6 {
            row["pairAt"] = json!(1);
        }
    }
    std::fs::write(s.store_path(SID), st.to_string()).unwrap();
    s.post_update(json!({"taskId": "1", "status": "pending"}));
    assert_eq!(item(&s.store(), 6)["state"], "backlog", "{}", s.store());
}

/// The switch off: the pair create is parked like any other.
#[test]
fn the_pair_boost_switch_off_parks_the_create() {
    let s = Scratch::new("pairoff");
    pending_five(&s);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let out = do_create(&s, "T-6 [P3] Pair lane-a", "60", &[("ANTIHALL_TASK_WINDOW_PAIR_BOOST", "0")]);
    assert!(out.contains("saved to backlog as T-6"), "{out}");
}

/// The overflow: every slot protected (in progress, owned), the pair create still enters (one over), never parked.
#[test]
fn a_pair_create_enters_a_window_whose_slots_are_all_protected() {
    let s = Scratch::new("pairover");
    s.live(&[
        ("1", "T-1 [P1] A", "in_progress", "main"),
        ("2", "T-2 [P1] B", "in_progress", "main"),
        ("3", "T-3 [P1] C", "in_progress", "main"),
        ("4", "T-4 [P1] D", "in_progress", "main"),
        ("5", "T-5 [P1] E", "in_progress", "main"),
    ]);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let out = do_create(&s, "T-6 [P3] Pair lane-a", "60", &[]);
    assert!(!out.contains("saved to backlog"), "{out}");
    assert_eq!(item(&s.store(), 6)["state"], "window");
}

impl Scratch {
    /// Like `launch`, with the description of agent `i` given (`names[i]` launched with `descriptions[i]`).
    fn launch_described(&self, names: &[&str], descriptions: &[&str]) {
        self.launch(names);
        let mut t = std::fs::read_to_string(self.transcript()).unwrap();
        for (n, d) in names.iter().zip(descriptions) {
            t = t.replace(&format!("{n} work"), d);
        }
        std::fs::write(self.transcript(), t).unwrap();
    }
}

/// A create whose subject is `subject` and whose description is `description`: Pre only, returning its answer.
fn pre_create(s: &Scratch, subject: &str, description: &str) -> String {
    s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject": subject, "description": description})), &[])
}

/// GH #1277: the agent's name must stand in the subject as a whole token: `worker-1` is not in `worker-10`.
#[test]
fn a_pair_boost_matches_whole_name_tokens_and_the_longest_name() {
    let s = Scratch::new("pairtoken");
    pending_five(&s);
    s.foreign_live(&[("9", "T-9 [P1] Owned by worker-1", "in_progress", "worker-1")]);
    s.claim_live();
    s.launch(&["worker-1", "worker-10"]);
    s.track(&["worker-1", "worker-10"]);
    let out = pre_create(&s, "T-6 [P3] Pair worker-1", "d");
    assert!(out.contains("saved to backlog as T-6"), "worker-1 owns a task: its name does not take worker-10's boost: {out}");
    let out = pre_create(&s, "T-7 [P3] Pair worker-10", "d");
    assert!(!out.contains("saved to backlog as T-7"), "worker-10 owns none: {out}");
    assert_eq!(item(&s.store(), 7)["state"], "window");
}

#[test]
fn a_two_character_agent_name_inside_a_common_word_takes_no_boost() {
    let s = Scratch::new("pairshort");
    pending_five(&s);
    s.launch(&["ui"]);
    s.track(&["ui"]);
    let out = pre_create(&s, "T-6 [P3] Fix the build step", "d");
    assert!(out.contains("saved to backlog as T-6"), "`ui` inside `build`: {out}");
    let out = pre_create(&s, "T-7 [P3] Pair ui", "d");
    assert!(!out.contains("saved to backlog as T-7"), "{out}");
}

#[test]
fn a_description_naming_the_agent_takes_no_boost() {
    let s = Scratch::new("pairdesc");
    pending_five(&s);
    s.launch(&["lane-a"]);
    s.track(&["lane-a"]);
    let out = pre_create(&s, "T-6 [P3] Chore", "after lane-a lands");
    assert!(out.contains("saved to backlog as T-6"), "{out}");
}

/// Two unpaired agents: one boost each (the window is two over at most), and a repeat create for an agent already holding one is parked.
#[test]
fn each_unpaired_agent_gets_one_boost_and_a_repeat_for_it_is_parked() {
    let s = Scratch::new("pairtwo");
    pending_five(&s);
    s.launch(&["lane-a", "lane-b"]);
    s.track(&["lane-a", "lane-b"]);
    assert!(!pre_create(&s, "T-6 [P3] Pair lane-a", "d").contains("saved to backlog as T-6"));
    let repeat = pre_create(&s, "T-7 [P3] Pair lane-a again", "d");
    assert!(repeat.contains("saved to backlog as T-7"), "lane-a already holds its boost: {repeat}");
    assert!(!pre_create(&s, "T-8 [P3] Pair lane-b", "d").contains("saved to backlog as T-8"));
    let st = s.store();
    let held = |n: u64| item(&st, n)["state"].clone();
    assert_eq!((held(6), held(7), held(8)), (json!("window"), json!("backlog"), json!("window")), "{st}");
}

/// The `#<id>` adoption the pair guard applies at Stop applies to the boost too: an agent whose description names an unowned task is
/// already paired, so a create naming it takes no boost.
#[test]
fn an_agent_adopted_by_task_id_takes_no_boost() {
    let s = Scratch::new("pairadopt");
    pending_five(&s);
    s.launch_described(&["lane-a"], &["#4 port the wake"]);
    s.track(&["lane-a"]);
    assert!(!blocked(&s.pair_stop()), "the pair guard reads lane-a as paired by #4");
    let out = pre_create(&s, "T-6 [P3] Pair lane-a", "d");
    assert!(out.contains("saved to backlog as T-6"), "{out}");
}

/// Both `worker-1` and `worker-10` unpaired: "Pair worker-10" boosts worker-10 only, and a later "Pair worker-1" still gets its own boost.
#[test]
fn two_unpaired_agents_with_a_shared_prefix_each_keep_their_own_boost() {
    let s = Scratch::new("pairprefix");
    pending_five(&s);
    s.launch(&["worker-1", "worker-10"]);
    s.track(&["worker-1", "worker-10"]);
    assert!(!pre_create(&s, "T-6 [P3] Pair worker-10", "d").contains("saved to backlog as T-6"));
    assert_eq!(item(&s.store(), 6)["pairFor"], "worker-10", "{}", s.store());
    let out = pre_create(&s, "T-7 [P3] Pair worker-1", "d");
    assert!(!out.contains("saved to backlog as T-7"), "worker-1 still gets its boost: {out}");
    assert_eq!(item(&s.store(), 7)["pairFor"], "worker-1", "{}", s.store());
}

/// `lane` (unpaired) must not take a create that names `lane.b` (paired): the longest whole-token name among all live agents wins.
#[test]
fn a_shorter_unpaired_name_never_steals_a_create_naming_a_longer_paired_one() {
    let s = Scratch::new("pairlane");
    pending_five(&s);
    s.foreign_live(&[("9", "T-9 [P1] Owned by lane.b", "in_progress", "lane.b")]);
    s.claim_live();
    s.launch(&["lane", "lane.b"]);
    s.track(&["lane", "lane.b"]);
    let out = pre_create(&s, "T-6 [P3] Pair lane.b", "d");
    assert!(out.contains("saved to backlog as T-6"), "{out}");
}

/// GH #1331: a working folder with no git entry has no store (the host refuses every write there), so the window fails open there
/// instead of blocking every create on a save that can never happen.
#[test]
fn a_working_folder_without_git_has_no_store_and_fails_open() {
    let s = Scratch::new("nogit");
    let bare = s.dir.join("bare");
    std::fs::create_dir_all(&bare).unwrap();
    for n in 1..=7 {
        let mut payload = s.payload("PreToolUse", "TaskCreate", json!({"subject": format!("T-{n} [P1] Task {n}"), "description": "d"}));
        payload["cwd"] = json!(bare);
        let out = s.run(&payload, &[]);
        assert!(!blocked(&out) && !out.contains("window full"), "create {n} passes without a store: {out}");
    }
    assert!(!bare.join(".anti-hall").exists(), "nothing is written under a root with no git entry");
}

/// GH #1331: a create that has a free window slot is let through with a notice naming the failed save, never blocked as `window full`.
/// A create headed for the backlog is still held, and its text names the failed save.
#[test]
fn a_failed_save_with_a_free_slot_allows_the_create_and_names_the_cause() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("freeslot");
    let dir = s.store_path(SID).parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = s.create("T-1 [P1] First task");
    assert!(!blocked(&out), "0/5 window: the create goes through: {out}");
    assert!(out.contains("was not saved to the task store") && !out.contains("window full"), "the cause is named: {out}");
    // a full window: the row is headed for the backlog and cannot be saved
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    s.live(&[
        ("1", "T-1 [P0] a", "pending", ""),
        ("2", "T-2 [P0] b", "pending", ""),
        ("3", "T-3 [P1] c", "pending", ""),
        ("4", "T-4 [P1] d", "pending", ""),
        ("5", "T-5 [P2] e", "pending", ""),
    ]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let full = s.create("T-9 [P3] Later thing");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(blocked(&full) && full.contains("could not be saved to the backlog store") && !full.contains("window full"), "{full}");
}

/// GH #1331: only a create refused because its task could not be saved leaves the stamp the pair guard reads (naming the agent in the
/// create's owner); a refusal for the subject form never does, and any later create clears it.
#[test]
fn only_a_save_failure_refusal_leaves_a_stamp_and_a_later_create_clears_it() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scratch::new("stamp");
    let stamp = s.home().join(format!(".anti-hall/task-window/{SID}.refused"));
    let out = s.create("Fix the login bug");
    assert!(blocked(&out), "an unformatted subject is refused: {out}");
    assert!(!stamp.exists(), "a block_format refusal never buys the pair guard's exemption");
    // a full window whose backlog save fails is refused as unsaved and stamps the agent the create names
    s.live(&[
        ("1", "T-1 [P0] a", "pending", ""),
        ("2", "T-2 [P0] b", "pending", ""),
        ("3", "T-3 [P1] c", "pending", ""),
        ("4", "T-4 [P1] d", "pending", ""),
        ("5", "T-5 [P2] e", "pending", ""),
    ]);
    let dir = s.store_path(SID).parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let full = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject": "T-9 [P3] Later thing", "description": "d", "owner": "Wake-Worker"})), &[]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(blocked(&full) && full.contains("could not be saved to the backlog store"), "{full}");
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&stamp).expect("an unsaved refusal is stamped")).unwrap();
    assert_eq!(rec["agent"], "wake-worker", "{rec}");
    let bad = s.create("Fix the login bug");
    assert!(blocked(&bad) && !stamp.exists(), "any later create clears the stamp: {bad}");
}

/// T-331: a store written as-is (`resumed` set), with (n, title, state, id) rows in array order, so the identity rules see the exact
/// rows of the incident (a phantom row after the real one, both bound to the same native id).
fn raw_store(s: &Scratch, resumed: bool, rows: &[(u64, &str, &str, &str)]) {
    let tasks: Vec<Value> = rows
        .iter()
        .map(|(n, t, st, id)| json!({"n": n, "p": 1, "title": t, "state": st, "id": id, "owner": "", "blockedOn": "", "at": 1, "createdBy": SID}))
        .collect();
    let v = json!({"format": 1, "session": SID, "from": OLD, "resumed": resumed, "tasks": tasks});
    std::fs::create_dir_all(s.store_path(SID).parent().unwrap()).unwrap();
    std::fs::write(s.store_path(SID), v.to_string()).unwrap();
}

/// T-331 (loop 1): a window row whose native id is live under ANOTHER number never makes the drift check demand a create (the drift
/// demand and the refusal of what it demands were a closed loop). Creating that row's own subject would make a second native task of the
/// live one, so it is refused with the live number to update, and the row keeps its native id.
#[test]
fn a_row_whose_native_id_is_live_under_another_number_never_deadlocks_creates() {
    let s = Scratch::new("id-live-elsewhere");
    s.foreign_live(&[("9", "T-378 [P1] Cabin LAN research", "pending", "")]);
    raw_store(&s, true, &[(378, "Cabin LAN research", "window", "9"), (394, "Cabin LAN research", "window", "9")]);
    let other = s.create("T-400 [P1] Unrelated new work");
    assert!(!blocked(&other) && !other.contains("not loaded yet"), "no drift demand for a row whose id is live: {other}");
    let same = s.create("T-394 [P1] Cabin LAN research");
    assert!(blocked(&same) && same.contains("T-394 is live as T-378") && !same.contains("not loaded yet"), "update the live task: {same}");
    let st = s.store();
    assert_eq!(rows(&st, 378).len(), 1, "{st}");
    assert_eq!((item(&st, 378)["state"].clone(), item(&st, 378)["id"].clone()), (json!("window"), json!("9")), "{st}");
    assert_eq!(item(&st, 394)["id"], "9", "the refused create never clears the row's native id: {st}");
    assert!(st["tasks"].as_array().unwrap().iter().filter(|r| r["n"] == 394).count() == 1, "never a second row for 394: {st}");
    assert!(!blocked(&s.create("T-401 [P1] More work")), "the refusal leaves no drift loop behind");
}

/// T-331 review P2-2: a copy row bound to the native id of a task under another number is retired (dropped and archived, kept) once the
/// task's own row holds it, so it takes no window slot and no projection trips over its occupied id.
#[test]
fn a_phantom_copy_of_a_live_task_is_retired_and_kept() {
    let s = Scratch::new("phantom-retired");
    s.foreign_live(&[("9", "T-378 [P1] Cabin LAN research", "completed", "")]);
    raw_store(&s, false, &[(378, "Cabin LAN research", "window", "9"), (394, "Cabin LAN research", "window", "9")]);
    s.post_update(json!({"taskId": "9", "status": "completed"}));
    let st = s.store();
    assert_eq!(item(&st, 378)["state"], "done", "{st}");
    let copy = item(&st, 394);
    assert_eq!((copy["state"].clone(), copy["archived"].clone(), copy["id"].clone()), (json!("dropped"), json!(true), json!("9")), "{st}");
    assert_eq!(st["tasks"].as_array().unwrap().len(), 2, "kept, never deleted: {st}");
}

/// T-331 review P3-2: a row bound to a native id follows its task onto a free number (renumbered natively), one row, no copy.
#[test]
fn a_bound_row_follows_its_task_onto_a_free_number() {
    let s = Scratch::new("bound-moves");
    s.foreign_live(&[("9", "T-7 [P1] Moved task", "pending", "")]);
    raw_store(&s, false, &[(5, "Moved task", "window", "9")]);
    s.post_update(json!({"taskId": "9", "status": "pending"}));
    let st = s.store();
    assert_eq!(st["tasks"].as_array().unwrap().len(), 1, "{st}");
    assert_eq!((item(&st, 7)["id"].clone(), item(&st, 7)["state"].clone()), (json!("9"), json!("window")), "{st}");
}

/// T-331 review P3-2: a dropped row bound to a native id now live under a free number is never reopened; the task gets its own row at
/// its own number and the dropped row is kept as it was.
#[test]
fn a_dropped_bound_row_is_not_reopened_onto_a_free_number() {
    let s = Scratch::new("dropped-free");
    s.foreign_live(&[("9", "T-7 [P1] Reused id", "pending", "")]);
    raw_store(&s, false, &[(5, "Old task", "dropped", "9")]);
    s.post_update(json!({"taskId": "9", "status": "pending"}));
    let st = s.store();
    assert_eq!((item(&st, 5)["state"].clone(), item(&st, 5)["title"].clone()), (json!("dropped"), json!("Old task")), "{st}");
    assert_eq!((item(&st, 7)["id"].clone(), item(&st, 7)["state"].clone()), (json!("9"), json!("window")), "{st}");
    assert_eq!(st["tasks"].as_array().unwrap().len(), 2, "{st}");
}

/// T-331: the saved-record refusal stays for what its doc names, a saved record whose native id is missing from the live list.
#[test]
fn a_row_whose_native_id_is_missing_is_still_refused_as_existing() {
    let s = Scratch::new("id-missing");
    s.foreign_live(&[("1", "T-1 [P1] Something live", "pending", "")]);
    raw_store(&s, false, &[(1, "Something live", "window", "1"), (2, "Saved elsewhere", "window", "77")]);
    let out = s.create("T-2 [P1] Saved elsewhere");
    assert!(blocked(&out) && out.contains("already has a saved native task record"), "{out}");
}

/// T-331 (loop 2): a dropped row whose native id is live under another number is never reopened by the sync, and no row is minted for an
/// id already bound to a row of its own number (the row whose n matches the native subject wins, not the last one).
#[test]
fn a_dropped_row_whose_id_is_live_under_another_number_stays_dropped() {
    let s = Scratch::new("dropped-stays");
    s.foreign_live(&[("9", "T-378 [P1] Cabin LAN research", "pending", "")]);
    raw_store(&s, false, &[(378, "Cabin LAN research", "window", "9"), (394, "Cabin LAN research", "dropped", "9")]);
    let pre = s.create("T-400 [P1] Unrelated new work");
    assert!(!blocked(&pre), "{pre}");
    s.post_update(json!({"taskId": "9", "status": "pending"}));
    let st = s.store();
    assert_eq!((item(&st, 394)["state"].clone(), item(&st, 394)["id"].clone()), (json!("dropped"), json!("9")), "stays dropped: {st}");
    assert_eq!((item(&st, 378)["state"].clone(), item(&st, 378)["id"].clone()), (json!("window"), json!("9")), "{st}");
    assert_eq!(st["tasks"].as_array().unwrap().len(), 3, "only the new task's row was added: {st}");
}

/// T-331: a live task whose own-number row keeps a stale native id (its archive restores by it) gets at most one preserved copy row,
/// never a new one per sync (the rows 391-394 of the incident), and that copy never blocks a create of a resumed list.
#[test]
fn a_stale_native_id_on_the_numbered_row_mints_one_copy_that_never_blocks() {
    let s = Scratch::new("stale-id");
    s.foreign_live(&[("9", "T-378 [P1] Cabin LAN research", "pending", "")]);
    raw_store(&s, true, &[(378, "Cabin LAN research", "window", "4")]);
    let out = s.create("T-400 [P1] Unrelated new work");
    assert!(!blocked(&out), "{out}");
    s.post_update(json!({"taskId": "9", "status": "pending"}));
    s.post_update(json!({"taskId": "9", "status": "pending"}));
    let st = s.store();
    let bound = st["tasks"].as_array().unwrap().iter().filter(|r| r["id"] == "9").count();
    assert_eq!(bound, 1, "one row for the live id, never one per sync: {st}");
    assert_eq!(item(&st, 378)["id"], "4", "the original row keeps its own native id: {st}");
    assert!(!blocked(&s.create("T-401 [P1] More work")), "the copy never blocks a later create");
}

/// T-331: the drift check demands only a create the saved-record refusal lets through. A window row whose saved native id is missing is
/// refused as existing (recovered by tasks-reconcile or its archive), so the drift check never demands it and never blocks other creates.
#[test]
fn a_window_row_with_a_missing_native_id_is_never_demanded_by_the_drift_check() {
    let s = Scratch::new("missing-no-drift");
    s.foreign_live(&[("1", "T-1 [P1] Something live", "pending", "")]);
    raw_store(&s, true, &[(1, "Something live", "window", "1"), (5, "Gone", "window", "77")]);
    let other = s.create("T-6 [P1] Unrelated new work");
    assert!(!blocked(&other) && !other.contains("not loaded yet"), "no drift demand for a create that would be refused: {other}");
    let own = s.create("T-5 [P1] Gone");
    assert!(blocked(&own) && own.contains("already has a saved native task record"), "{own}");
}

/// Time the real ranker on one thread. Setup and script loading are outside
/// the measurement. Duplicate live ids protect if any copy is in use, while
/// the last ordinary store row wins over archived and recovery copies.
#[test]
fn rank_large_task_store_within_the_script_cpu_limit() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();
    let src = std::fs::read_to_string(crate::common::plugin_root().join("engine/logic/tasklist-hygiene.js")).unwrap();
    // Cargo raises the runtime limit for debug builds. Measure against the shipped CPU budget.
    let soft = ah_engine::defaults::shipped("script.time_limit_ms").as_integer().unwrap() as u64;
    let hard = (soft * ah_engine::defaults::num("script.time_hard_factor")).min(ah_engine::defaults::num("script.time_hard_cap_ms").max(soft));
    ctx.with(|c| {
        c.eval::<(), _>(src.as_str()).unwrap();
        c.eval::<(), _>(
            r#"
            var ah = {cfg: k => k === 'task_window.states' ? {window:'w',backlog:'b'} : ['doing'],
              settings:{num:()=>3,bool:()=>true}, clock:{now:()=>1}};
            ah.cfgNum = () => 1;
            var jx = {re:()=>/^T-(\d+) (\d+) (.*)$/};
            var tk = {statusLc:t=>t.status};
            var st = {tasks:[]}, open = [], reads = 0;
            function row(id, n, extra) {
                var r = Object.assign({id:id, n:n, p:1, createdBy:'me', state:'b'}, extra);
                st.tasks.push(r); return r;
            }
            for(var i=1; i<=2048; i++) {
                let id = String(i);
                row(id,i);
                open.push({get id(){reads++;return id;}, content:'T-'+id+' 1 example', status:'pending'});
            }
            row('__proto__',2050,{createdBy:'other'});
            var last = row('__proto__',2051);
            row('__proto__',2052,{archived:true,createdBy:'other'});
            row('__proto__',2053,{recoveryStore:true,createdBy:'other'});
            open.push({id:'__proto__'}, {id:2048,status:'doing'});
        "#,
        )
        .unwrap();
        let start = ah_engine::limits::thread_cpu_us();
        let changed = c.eval::<bool, _>("twRank(st, open, [], 'me', false)").unwrap();
        let elapsed = ah_engine::limits::thread_cpu_us() - start;
        let reads = c.eval::<u32, _>("reads").unwrap();
        eprintln!("twRank cpu_us={elapsed} id_reads={reads} hard_ms={hard}");
        assert!(elapsed < hard * 1000, "rank used {elapsed} us of a {hard} ms CPU budget");
        assert!(reads <= 2048 * 4, "ranking repeatedly scanned live ids: {reads}");
        assert!(changed);
        let states = c.eval::<String, _>("[st.tasks[0],st.tasks[1],st.tasks[2047],last].map(r=>r.state).join('')").unwrap();
        assert_eq!(states, "wbwb");
    });
}

#[test]
fn a_bare_leading_priority_is_kept_in_the_suggested_subject() {
    let s = Scratch::new("bareprio");
    let out = s.create("P0 Confidential duties");
    assert!(blocked(&out) && out.contains("[P0] Confidential duties") && !out.contains("] P0 Confidential"), "{out}");
    let out = s.create("Fix the login bug");
    assert!(blocked(&out) && out.contains("[P1] Fix the login bug"), "{out}");
}

#[test]
fn the_suggested_subject_fits_the_limit_and_keeps_a_task_id_that_stands_behind_the_priority() {
    let s = Scratch::new("suggest");
    let long = "Investigate why the nightly import job writes duplicate rows into the ledger table";
    let out = s.create(long);
    assert!(blocked(&out) && out.contains("rest in description") && !out.contains("ledger table\""), "cut, and where the rest goes: {out}");
    assert!(s.details().contains(long), "the whole title is kept");
    let out = s.create("[P0] T-54 Confidential duties");
    assert!(blocked(&out) && out.contains("T-54 [P0] Confidential duties"), "{out}");
}

/// T-1184: after a resume the agent reworded a saved title: the refusal names this number's row, its subject whole in the line, then a free
/// number. A live holder keeps the old answer.
#[test]
fn a_reworded_saved_task_is_told_to_load_the_saved_subject_whole() {
    let s = Scratch::new("reworded");
    s.resumed_from(OLD);
    let title = "Fix the `release` pipeline so the signed bundle reaches every platform before the marketplace entry moves";
    s.seed_store(OLD, &[(6, 2, title, "window"), (8, 1, "Wire the reaper", "window")]);
    let mut prev: Value = serde_json::from_slice(&std::fs::read(s.store_path(OLD)).unwrap()).unwrap();
    for row in prev["tasks"].as_array_mut().unwrap() {
        row["id"] = json!(row["n"].to_string());
    }
    std::fs::write(s.store_path(OLD), prev.to_string()).unwrap();
    let want = format!("T-6 [P2] {title}");
    let order = |subject: &str| format!("TaskCreate subject=\\\"{subject}\\\"");

    let out = s.create("T-6 [P2] Repair the release pipeline");
    assert!(blocked(&out) && out.contains("is already") && out.contains(&order(&want)), "{out}");
    assert!(out.contains(&order("T-9 [P2] Repair the release pipeline")), "and the free number for a different task: {out}");
    assert_eq!(item(&s.store(), 6)["title"], title, "a refused create never retitles the saved row");
    let out = s.create("T-8 [P1] Reaper wiring");
    assert!(blocked(&out) && out.contains(&order("T-8 [P1] Wire the reaper")), "the number's own row comes first: {out}");
    let out = s.create("T-10 [P1] A new task");
    assert!(!blocked(&out) && out.contains(title), "a new task goes through and T-6 is named: {out}");
    assert!(!blocked(&s.create(&want)), "the saved subject passes");

    s.live(&[("1", &want, "pending", "")]);
    let out = s.create("T-6 [P2] Something else");
    assert!(blocked(&out) && out.contains("taskId=1 to rename"), "a live holder keeps the duplicate answer: {out}");
}

#[test]
fn a_predecessor_row_that_was_never_loaded_is_backlog_and_not_demanded() {
    let s = Scratch::new("never-loaded");
    s.resumed_from(OLD);
    s.seed_store(OLD, &[(3, 0, "Never loaded", "window")]);
    let out = s.create("T-10 [P1] Fix the login bug");
    assert!(!blocked(&out), "nothing to load first: {out}");
    assert_eq!(item(&s.store(), 3)["state"], "backlog");
}
