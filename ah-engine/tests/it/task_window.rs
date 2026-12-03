//! The task window (GH #982): at most guards.taskWindowSize active tasks plus one backlog line, the full list in a per-session store,
//! and the list rules enforced when a task is created or changed (tasklist-hygiene, PreToolUse/PostToolUse on TaskCreate/TaskUpdate).
//! Each test runs the real check in a scratch HOME and project, with a harness task store as the live list.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

    /// The live list: one harness task file per (id, subject, status, owner).
    fn live(&self, tasks: &[(&str, &str, &str, &str)]) {
        let store = self.home().join(".claude/tasks/session-0a1b2c3d");
        std::fs::create_dir_all(&store).unwrap();
        for (id, subject, status, owner) in tasks {
            let rec = json!({"id": id, "subject": subject, "description": "d", "status": status, "owner": owner, "blocks": [], "blockedBy": []});
            std::fs::write(store.join(format!("{id}.json")), rec.to_string()).unwrap();
        }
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

    fn store_path(&self, sid: &str) -> PathBuf {
        self.proj().join(format!(".anti-hall/tasks/store/{sid}.json"))
    }

    fn store(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.store_path(SID)).unwrap()).unwrap()
    }

    /// A store file for session `sid` with (n, p, title, state) items.
    fn seed_store(&self, sid: &str, items: &[(u32, u32, &str, &str)]) {
        let tasks: Vec<Value> = items.iter().map(|(n, p, t, st)| json!({"n": n, "p": p, "title": t, "state": st, "id": "", "owner": "", "blockedOn": "", "at": 1})).collect();
        let v = json!({"format": 1, "session": sid, "from": "", "resumed": false, "tasks": tasks});
        std::fs::create_dir_all(self.store_path(sid).parent().unwrap()).unwrap();
        std::fs::write(self.store_path(sid), v.to_string()).unwrap();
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
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        let mut c = Command::new(env!("CARGO_BIN_EXE_ah-engine"));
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
            let text = format!("Async agent launched successfully. (internal metadata)\nagentId: a00000000000000{i} (internal ID)\nThe agent is working in the background.\noutput_file: /tmp/x/a00000000000000{i}.output\n");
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
            std::fs::write(home.join(&rel), format!("{}\n", json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "working"}]}}))).unwrap();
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
/// Four plain tasks plus one it owns: covered, the owned one is free (4 of 5, a create passes); past the bound, it counts (5 of 5, blocked).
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
        assert_eq!(!blocked(&out), covered, "idle {age_min} min: covered={covered}: {out}");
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
    let out = s.run_check("idle-agent-sweep", &json!({"hook_event_name": "UserPromptSubmit", "session_id": SID, "cwd": s.proj(), "transcript_path": s.transcript(), "prompt": "go"}), &[]);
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
/// missing). Both the unformatted create and a formatted one that skips the saved window are refused.
#[test]
fn a_fresh_rebuild_that_ignores_the_saved_store_is_blocked() {
    let s = Scratch::new("incident");
    s.resumed_from(OLD);
    s.seed_store(OLD, &[(3, 0, "Owner ask: release notes", "window"), (7, 1, "Wire the reaper", "window"), (9, 2, "Old idea", "backlog")]);
    let out = s.create("Fix the login bug");
    assert!(blocked(&out), "unformatted create refused: {out}");
    assert!(out.contains("T-10 [P<0-3>] Fix the login bug"), "names the expected form with the next free number: {out}");
    let out = s.create("T-10 [P1] Fix the login bug");
    assert!(blocked(&out) && out.contains("T-3 [P0] Owner ask: release notes"), "drift: load the saved window first: {out}");
    let st = s.store();
    assert_eq!(st["from"], OLD, "the predecessor's store was adopted");
    assert_eq!(item(&st, 10)["state"], "backlog", "the new request is kept, not lost");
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
    assert!(blocked(&out) && out.contains("tasks-reconcile") && out.contains("TaskCreate its window tasks yourself"), "import ordered, with a path that needs no skill: {out}");
    let d = s.details();
    assert!(d.contains("TaskCreate each window task") && d.contains("state.md"), "the details name the snapshot and the by-hand path: {d}");
    assert!(!s.store_path(SID).exists(), "nothing written before the import");
    // once the session has its own store (the reconcile wrote it), the snapshot no longer blocks
    s.seed_store(SID, &[(1, 0, "Ship it", "window")]);
    assert!(!blocked(&s.create("T-1 [P0] Ship it")), "after the import the saved task loads");
}

#[test]
fn a_full_window_saves_the_task_to_the_backlog_and_blocks() {
    let s = Scratch::new("full");
    five_live(&s);
    let out = s.create("T-20 [P2] Later thing");
    assert!(blocked(&out) && out.contains("window full (5/5)"), "{out}");
    assert_eq!(item(&s.store(), 20)["state"], "backlog");
    // a retried identical create saves nothing twice
    assert!(blocked(&s.create("T-20 [P2] Later thing")));
    let n = s.store()["tasks"].as_array().unwrap().iter().filter(|t| t["n"] == 20).count();
    assert_eq!(n, 1, "idempotent save");
    // the backlog line is not a window task: it may always be created
    assert!(!blocked(&s.create("T-∞ Backlog: 1 more (1 P2) · next: T-20 [P2] Later thing · run /anti-hall:tasks-reconcile")));
}

/// GH #1155: ten creates against a 5-slot window put five in the window and five in the store as backlog; each refusal says the task IS
/// SAVED (number and backlog count), the store really holds it, and the details file belongs to that refusal.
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
        assert!(blocked(o) && o.contains(&format!("saved to backlog as T-{n} ({k} in backlog)")), "create {n} answers that it is saved: {o}");
        assert!(o.contains("not lost"), "{o}");
    }
    let st = s.store();
    let count = |state: &str| st["tasks"].as_array().unwrap().iter().filter(|t| t["state"] == state).count();
    assert_eq!((count("window"), count("backlog")), (5, 5), "{st}");
    for n in 6..=10u64 {
        assert_eq!(item(&st, n)["state"], "backlog");
        assert_eq!(item(&st, n)["title"], format!("Task {n}"));
    }
    // the details file describes this refusal: the backlog line, the saved answer, nothing about blocked tasks or deleting
    let d = s.details();
    assert!(d.contains("saved to backlog as T-10 (5 in backlog)") && d.contains("Backlog:"), "{d}");
    assert!(!d.contains("blocked") && !d.contains("delete"), "no text of another refusal: {d}");
}

/// GH #1155: one refusal's details file is never overwritten by another refusal of the same guard and session.
#[test]
fn a_refusal_keeps_its_own_details_file() {
    let s = Scratch::new("own-details");
    five_live(&s);
    assert!(blocked(&s.create("T-20 [P2] Later thing")));
    assert!(blocked(&s.create("Fix the login bug")), "a malformed subject is still refused");
    let dir = s.home().join(".anti-hall/block-details");
    let files: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
    assert!(files.iter().any(|f| f.contains("block_full")), "{files:?}");
    let full = files.iter().find(|f| f.contains("block_full")).unwrap();
    let body = std::fs::read_to_string(s.home().join(".anti-hall/block-details").join(full)).unwrap();
    assert!(body.contains("saved to backlog as T-20"), "{body}");
}

/// GH #1155: the priority rule holds: a new P0 takes a free window slot, a new P2 waits behind a higher-priority backlog task.
#[test]
fn a_higher_priority_new_task_still_takes_the_free_slot() {
    let s = Scratch::new("prio-1155");
    s.live(&[("1", "T-1 [P1] a", "pending", ""), ("2", "T-2 [P1] b", "pending", ""), ("3", "T-3 [P1] c", "pending", ""), ("4", "T-4 [P1] d", "pending", "")]);
    s.seed_store(SID, &[(9, 1, "waiting", "backlog")]);
    assert!(!blocked(&s.create("T-10 [P0] urgent")), "a higher-priority new task is let in");
    let out = s.create("T-11 [P2] low");
    assert!(blocked(&out), "{out}");
}

#[test]
fn parallel_creates_cannot_overfill_the_window() {
    let s = Scratch::new("race");
    let outs: Vec<String> = std::thread::scope(|sc| {
        let hs: Vec<_> = (1..=7).map(|n| { let s = &s; sc.spawn(move || s.create(&format!("T-{n} [P1] Task {n}"))) }).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let refused = outs.iter().filter(|o| blocked(o)).count();
    assert_eq!(refused, 2, "5 slots, 7 parallel creates: {outs:?}");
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
    let out = s.create("T-30 [P2] Nice to have");
    assert!(blocked(&out) && out.contains("T-7 [P0] Urgent ask"), "{out}");
    assert!(!blocked(&s.create("T-7 [P0] Urgent ask")));
}

#[test]
fn an_in_progress_task_needs_an_owner() {
    let s = Scratch::new("owner");
    s.live(&[("1", "T-1 [P1] One", "pending", "")]);
    let out = s.update(json!({"taskId": "1", "status": "in_progress"}));
    assert!(blocked(&out) && out.contains("owner="), "{out}");
    assert!(!blocked(&s.update(json!({"taskId": "1", "status": "in_progress", "owner": "lane-a"}))));
}

#[test]
fn a_blocked_task_stays_visible_up_to_the_cap_and_is_ordered_out_past_it() {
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
    // past the cap: saved, and ordered out of the window
    let out = upd(&s, "2", "waiting on the vendor");
    assert!(blocked(&out) && out.contains("taskId=2 status=deleted"), "{out}");
    assert_eq!(item(&s.store(), 2)["state"], "blocked");
    // the delete it orders is never refused, and keeps the saved task in the backlog
    assert!(!blocked(&s.update(json!({"taskId": "2", "status": "deleted"}))));
    s.post_update(json!({"taskId": "2", "status": "deleted"}));
    assert_eq!(item(&s.store(), 2)["state"], "blocked");
    // cap 0 restores the old answer for every blocked task
    let out = s.run(&s.payload("PreToolUse", "TaskUpdate", json!({"taskId": "3", "metadata": {"blockedOn": "waiting on legal"}})), &[("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "0")]);
    assert!(blocked(&out) && out.contains("taskId=3 status=deleted"), "{out}");
}

/// The live non-archived rows of a number in the store.
fn rows(store: &Value, n: u64) -> Vec<Value> {
    store["tasks"].as_array().unwrap().iter().filter(|t| t["n"] == n && t["archived"] != true).cloned().collect()
}

fn titles(store: &Value) -> Vec<String> {
    store["tasks"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap_or("").to_string()).collect()
}

/// T-100 (P0 task loss): a blocked task renamed in the same call is saved under its NEW number, and another task renamed to its old number
/// in the same batch never overwrites it. Both tasks survive in the store with the right titles; the delete order comes only with the saved row.
#[test]
fn a_renamed_blocked_task_and_a_task_renamed_into_its_old_number_both_survive() {
    let s = Scratch::new("lossless");
    s.live(&[("86", "T-10 [P1] Rotate VIN fails", "pending", "rotate-rereview"), ("108", "T-9 [P2] Android online mode", "pending", "")]);
    let keep0 = [("ANTIHALL_TASK_WINDOW_BLOCKED_KEEP", "0")];
    let call = json!({"taskId": "86", "subject": "T-8 [P1] Rotate VIN fails", "status": "pending", "metadata": {"blockedOn": "needs field verification"}});
    let out = s.run(&s.payload("PreToolUse", "TaskUpdate", call), &keep0);
    assert!(blocked(&out) && out.contains("taskId=86 status=deleted") && out.contains("T-8"), "{out}");
    let st = s.store();
    let row = rows(&st, 8);
    assert_eq!(row.len(), 1, "saved under the NEW number: {st}");
    assert_eq!((row[0]["title"].as_str(), row[0]["state"].as_str(), row[0]["id"].as_str()), (Some("Rotate VIN fails"), Some("blocked"), Some("86")));
    // the intermediate sync: #108 renamed to T-10 while #86 is still live as T-10 (both live at once): both survive, Rotate stays blocked
    s.live(&[("108", "T-10 [P2] Android online mode", "pending", "")]);
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P2] Android online mode"}));
    let mid = s.store();
    let mt = titles(&mid);
    assert!(mt.iter().any(|t| t == "Rotate VIN fails") && mt.iter().any(|t| t == "Android online mode"), "both survive while both are live: {mid}");
    let rot_mid = rows(&mid, 8);
    assert_eq!((rot_mid.len(), rot_mid[0]["title"].as_str(), rot_mid[0]["state"].as_str()), (1, Some("Rotate VIN fails"), Some("blocked")), "{mid}");
    // the same batch: #108 takes T-10 and the ordered delete of #86 lands
    s.live(&[("108", "T-10 [P2] Android online mode", "pending", "")]);
    std::fs::remove_file(s.home().join(".claude/tasks/session-0a1b2c3d/86.json")).unwrap();
    s.post_update(json!({"taskId": "108", "subject": "T-10 [P2] Android online mode"}));
    s.post_update(json!({"taskId": "86", "status": "deleted"}));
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
    assert!(blocked(&out) && out.contains("window full (5/5)") && out.contains("saved to backlog as T-20 (1 in backlog)"), "{out}");
    let st = s.store();
    let live_rows = rows(&st, 20);
    assert_eq!((live_rows.len(), live_rows[0]["title"].as_str(), live_rows[0]["state"].as_str()), (1, Some("Tier system"), Some("backlog")), "{st}");
    let old: Vec<Value> = st["tasks"].as_array().unwrap().iter().filter(|t| t["title"] == "Groups re-formation").cloned().collect();
    assert_eq!((old.len(), old[0]["state"].as_str(), old[0]["archived"].as_bool()), (1, Some("done"), Some(true)), "kept, archived: {st}");
    // the freed slot names the NEW task, never the archived P0 one
    s.live(&[("1", "T-1 [P0] Ship the release", "in_progress", "main"), ("2", "T-2 [P0] Fix the deploy", "pending", ""), ("3", "T-3 [P1] Review the plan", "pending", ""), ("4", "T-4 [P1] Docs sweep", "pending", ""), ("5", "T-5 [P2] CPU profile", "completed", "")]);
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
    s.live(&[("108", "T-10 [P1] Rotate VIN fails (field check)", "pending", "")]);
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
/// ordered deleted, and it does not count against the cap. A pending blocked task past the cap, and an in-progress task whose owner is
/// a dead/unknown agent or the coordinator, are still ordered out (the true positives).
/// Slice B3: the pair rule orders one task per live agent, so with six live agents (more than the window size) the window must not
/// count the agents' own tasks, or the pairing TaskCreate deadlocks. A task no live agent owns still counts, and the switch off restores
/// the old count.
#[test]
fn tasks_owned_by_live_agents_take_no_window_slot() {
    let s = Scratch::new("agents6");
    let names = ["lane-a", "lane-b", "lane-c", "lane-d", "lane-e", "lane-f"];
    let tasks: Vec<(String, String, String, String)> = names.iter().enumerate().map(|(i, n)| ((i + 1).to_string(), format!("T-{} [P1] Work {n}", i + 1), "in_progress".to_string(), n.to_string())).collect();
    let refs: Vec<(&str, &str, &str, &str)> = tasks.iter().map(|(a, b, c, d)| (a.as_str(), b.as_str(), c.as_str(), d.as_str())).collect();
    s.live(&refs);
    s.launch(&names);
    s.track(&names);
    let out = s.create("T-7 [P1] Pairing task");
    assert!(!blocked(&out), "six live agents own six tasks: the seventh create is not refused: {out}");
    let off = s.run(&s.payload("PreToolUse", "TaskCreate", json!({"subject": "T-8 [P1] Another", "description": "d"})), &[("ANTIHALL_TASK_WINDOW_AGENT_OWNED_FREE", "0")]);
    assert!(blocked(&off) && off.contains("window full"), "switch off: the old count: {off}");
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
    assert!(blocked(&out) && out.contains("window full (5/5)"), "four tasks of one live owner free exactly one: {out}");
    let s2 = Scratch::new("unknownlive");
    s2.live(&[("1", "T-1 [P1] A one", "in_progress", "lane-a"), ("2", "T-2 [P1] B", "pending", ""), ("3", "T-3 [P1] C", "pending", ""), ("4", "T-4 [P1] D", "pending", ""), ("5", "T-5 [P1] E", "pending", "")]);
    s2.launch(&["lane-a"]);
    let out2 = s2.create("T-6 [P1] More");
    assert!(blocked(&out2), "a transcript-only (unknown liveness) owner frees nothing: {out2}");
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
    assert!(blocked(&out) && out.contains("taskId=3 status=deleted"), "a pending unowned task past the cap is still ordered out: {out}");
    let out = upd("4", "waiting on lane-dead");
    assert!(blocked(&out) && out.contains("taskId=4 status=deleted"), "a dead/unknown owner still counts against the cap: {out}");
    let out = upd("5", "waiting on me");
    assert!(blocked(&out) && out.contains("taskId=5 status=deleted"), "the coordinator as owner earns no exemption: {out}");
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
    assert!(blocked(&out) && s.details().contains("1 blocked"), "the backlog line names the blocked count: {out}");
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
    assert!(blocked(&out) && out.contains("saved to backlog as T-16"), "{out}");
}

#[test]
fn a_freed_slot_with_a_waiting_backlog_orders_reconcile() {
    let s = Scratch::new("slot");
    s.live(&[("1", "T-1 [P1] One", "pending", "")]);
    s.seed_store(SID, &[(9, 0, "Next up", "backlog")]);
    s.post_update(json!({"taskId": "1", "status": "pending"})); // syncs T-1 into the store with its id
    std::fs::remove_file(s.home().join(".claude/tasks/session-0a1b2c3d/1.json")).unwrap();
    let out = s.post_update(json!({"taskId": "1", "status": "deleted"}));
    assert!(out.contains("tasks-reconcile") && out.contains("T-9 [P0] Next up"), "{out}");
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
    for f in ["skills/tasks-reconcile/SKILL.md", "skills/handover/SKILL.md", "codex/skills/anti-hall-tasks-reconcile/SKILL.md", "codex/skills/anti-hall-handover/SKILL.md"] {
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
