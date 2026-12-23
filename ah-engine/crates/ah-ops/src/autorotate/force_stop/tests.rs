#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

//! The forced stop against a fake Orca: a unix socket and a session store with Orca's own columns in a private scratch folder, and a
//! machine whose processes are a table. The query, the request, the run lock and the audit file are the real ones; no real process, chat
//! or socket is ever touched.

use super::*;
use crate::checks::guardkit::settings;
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

const ID: &str = "chat-aaaa1111";
const TURN: &str = "turn-1";
const KEY: &str = "fake-orca-key-77ab";
const PID: u32 = 4242;
const CHILD: u32 = 4243;
/// The lease holds whole seconds; the process started a little later.
const LEASE_START: u64 = 1_700_000_000_000;
const START: u64 = LEASE_START + 400;

struct Fake {
    root: PathBuf,
    /// Auto-rotate's directory of the scratch home.
    dir: PathBuf,
    requests: Arc<Mutex<Vec<Value>>>,
    now: Cell<u64>,
    who: Cell<Who>,
    above: Cell<Option<bool>>,
    /// pid -> start in ms; a pid that is not here is gone.
    running: RefCell<BTreeMap<u32, u64>>,
    /// One process table per reading; the last one stays.
    tables: RefCell<Vec<Vec<Proc>>>,
    sent: Cell<bool>,
    /// What happens in Orca's store at the first pause after the send, with the process going away or not.
    after: RefCell<Option<(bool, &'static str)>>,
    /// Run once, at the pause between the two CPU readings.
    meanwhile: RefCell<Option<&'static str>>,
    /// The process is another one from the moment the audit row is written.
    swap_after_audit: Cell<bool>,
}

fn proc_of(pid: u32, ppid: u32, cpu_ms: u64, cmd: &str) -> Proc {
    Proc { pid, ppid, pcpu_pm: 0, cpu_ms, cmd: cmd.to_string() }
}

fn quiet_table() -> Vec<Proc> {
    vec![proc_of(PID, 1, 100, "/opt/claude --resume"), proc_of(CHILD, PID, 5, "/usr/bin/tail -f secret-argument"), proc_of(9, 1, 7, "cargo build")]
}

impl Drop for Fake {
    fn drop(&mut self) {
        crate::discard::harmless(std::fs::remove_dir_all(&self.root)); // its own scratch folder
    }
}

impl Fake {
    /// A stuck chat whose Orca answers in `mode`: taken, nothing, bare_nothing, bare_taken (no turn id), silent, refused (an
    /// error that echoes the key).
    fn new(mode: &'static str) -> Fake {
        static N: AtomicU32 = AtomicU32::new(0);
        // a short path: a unix socket path holds about 100 bytes
        let root = crate::testtmp::path(format!("ah-fs-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(root.join("acc/projects/p")).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let now = crate::health::now_ms();
        let old = now - defaults::num("force_stop.quiet_ms") - 60_000;
        let transcript = std::fs::File::create(root.join("acc/projects/p/native-1.jsonl")).unwrap();
        transcript.set_modified(UNIX_EPOCH + Duration::from_millis(old)).unwrap();

        let socket = root.join("s");
        let meta = json!({"runtimeId": "rt1", "authToken": KEY, "transports": [{"kind": "unix", "endpoint": socket}]});
        let runtime = root.join("orca-runtime.json");
        std::fs::write(&runtime, meta.to_string()).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o600)).unwrap();
        let record = json!({
            "provider": "claude", "accountHome": {"path": root.join("acc")}, "location": {"workspaceId": "r1::/work/tree"}, "providerHandleChain": [{}],
            "lease": {"claimStatus": "live", "runtimeFence": 7, "ownerProcess": {"pid": PID, "processStartTimeMs": LEASE_START}},
        });
        let db = rusqlite::Connection::open(root.join("agent-session-domain.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, record_json TEXT NOT NULL, adopted_native_id TEXT);
             CREATE TABLE journal_chat_state (session_id TEXT PRIMARY KEY, epoch TEXT, last_activity_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE journal_items (session_id TEXT, epoch TEXT, hidden INTEGER NOT NULL DEFAULT 0, turn_marker INTEGER NOT NULL DEFAULT 0,
                kind TEXT, turn_id TEXT, lifecycle_state TEXT);",
        )
        .unwrap();
        db.execute("INSERT INTO agent_session_records VALUES (?1, ?2, 'native-1')", (ID, record.to_string())).unwrap();
        db.execute("INSERT INTO journal_chat_state VALUES (?1, 'e2', ?2)", (ID, old as i64)).unwrap();
        db.execute("INSERT INTO journal_items VALUES (?1, 'e2', 0, 1, 'turn', ?2, 'running')", (ID, TURN)).unwrap();
        // a turn an earlier epoch left open is not a running one
        db.execute("INSERT INTO journal_items VALUES (?1, 'e1', 0, 1, 'turn', 'old-turn', 'running')", [ID]).unwrap();
        drop(db);

        let requests = Arc::new(Mutex::new(vec![]));
        let (seen, listener) = (Arc::clone(&requests), std::os::unix::net::UnixListener::bind(&socket).unwrap());
        std::thread::spawn(move || listener.incoming().flatten().for_each(|s| serve(s, mode, &seen)));
        Fake {
            dir: root.join("home/auto-rotate"),
            root,
            requests,
            now: Cell::new(now),
            who: Cell::new(Who::Primary),
            above: Cell::new(Some(false)),
            running: RefCell::new(BTreeMap::from([(PID, START), (CHILD, START)])),
            tables: RefCell::new(vec![quiet_table()]),
            sent: Cell::new(false),
            after: RefCell::new(None),
            meanwhile: RefCell::new(None),
            swap_after_audit: Cell::new(false),
        }
    }

    /// As [`Fake::new`], and after the answer the process goes (or stays) and `sql` changes the store.
    fn then(mode: &'static str, gone: bool, sql: &'static str) -> Fake {
        let f = Fake::new(mode);
        *f.after.borrow_mut() = Some((gone, sql));
        f
    }

    fn sql(&self, sql: &str) {
        rusqlite::Connection::open(self.root.join("agent-session-domain.db")).unwrap().execute_batch(sql).unwrap();
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    fn audit(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.join(defaults::text("force_stop.audit_file"))).unwrap_or_default();
        text.lines().filter(|l| !l.is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn lock_is_free(&self) -> bool {
        if !self.dir.is_dir() {
            return true;
        }
        let path = self.dir.join(defaults::text("auto_rotate.lock_file"));
        nodelock::acquire(&path.to_string_lossy(), Params { wait_ms: 0, ..super::super::lock_params() }).is_some_and(nodelock::Held::release)
    }

    fn force(&self) -> Report {
        run(self, &self.dir, &ask(true))
    }

    /// A forced stop is refused with the text `line`, and Orca hears nothing.
    fn refused(&self, line: &str) {
        let r = self.force();
        assert_eq!((r.outcome, r.lines.join("\n").as_str(), r.code()), (outcome("refused"), line, 1));
        assert!(self.requests().is_empty(), "{:?}", self.requests());
    }
}

fn ask(force: bool) -> Ask {
    Ask { id: ID.into(), force, reason: "hung on a dead socket".into(), enabled: true, by: "caller-1".into(), lock_wait_ms: 0 }
}

fn serve(mut stream: std::os::unix::net::UnixStream, mode: &str, seen: &Mutex<Vec<Value>>) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let v: Value = serde_json::from_str(&line).unwrap();
    seen.lock().unwrap().push(v.clone());
    let reply = match mode {
        "silent" => return,
        "bare_nothing" | "bare_taken" => json!({"id": v["id"], "ok": true, "_meta": {"runtimeId": "rt1"},
                    "result": {"ok": true, "value": {"cancelled": mode == "bare_taken"}}}),
        "refused" => json!({"id": v["id"], "ok": false, "error": {"code": "denied", "message": format!("bad key {KEY}")}}),
        _ => json!({"id": v["id"], "ok": true, "_meta": {"runtimeId": "rt1"},
                    "result": {"ok": true, "value": {"turnId": v["params"]["turnId"], "cancelled": mode == "taken"}}}),
    };
    crate::discard::harmless(stream.write_all(format!("{reply}\n").as_bytes())); // a client that hung up needs no answer
}

impl Host for Fake {
    fn now_ms(&self) -> u64 {
        self.now.get()
    }
    /// No pause of the command may hold the run lock: neither the CPU readings nor the wait for the end.
    fn sleep(&self, ms: u64) {
        assert!(self.lock_is_free(), "the run lock is held during a pause");
        self.now.set(self.now.get() + ms);
        if !self.sent.get() {
            if let Some(sql) = self.meanwhile.borrow_mut().take() {
                self.sql(sql);
            }
        } else if let Some((gone, sql)) = self.after.borrow_mut().take() {
            self.sql(sql);
            if gone {
                self.running.borrow_mut().remove(&PID);
            }
        }
    }
    fn target(&self, id: &str) -> Result<Option<Target>, String> {
        Ok(native::record(&self.root, id, defaults::text("force_stop.target_query"))?.as_ref().map(Target::of))
    }
    fn who(&self, _t: &Target) -> Who {
        self.who.get()
    }
    fn is_ancestor(&self, _pid: u32) -> Option<bool> {
        self.above.get()
    }
    fn start(&self, pid: u32) -> Option<u64> {
        if self.swap_after_audit.get() && pid == PID && !self.audit().is_empty() {
            return Some(START + 1);
        }
        self.running.borrow().get(&pid).copied()
    }
    fn start_ms(&self, pid: u32) -> Option<u64> {
        self.start(pid)
    }
    fn alive(&self, pid: u32) -> bool {
        self.running.borrow().contains_key(&pid)
    }
    fn procs(&self) -> Vec<Proc> {
        let mut t = self.tables.borrow_mut();
        if t.len() > 1 { t.remove(0) } else { t[0].clone() }
    }
    fn transcript_ms(&self, t: &Target) -> Option<u64> {
        transcript_ms(t)
    }
    fn cancel(&self, id: &str, turn: &str, fence: i64, op: &str) -> Cancel {
        assert!(!self.lock_is_free(), "the request is sent under the run lock");
        assert_eq!(self.audit().last().unwrap()["op"], op, "the audit row comes before the request");
        self.sent.set(true);
        native::cancel(&self.root, id, turn, fence, op)
    }
    fn index_lock(&self, _t: &Target) -> Option<PathBuf> {
        Some(self.root.join("index.lock")).filter(|p| p.exists())
    }
}

const RELEASED: &str = "UPDATE agent_session_records SET record_json = json_set(record_json, '$.lease.claimStatus', 'released', '$.lease.ownerProcess', NULL)";
const ADVANCED: &str = "UPDATE agent_session_records SET record_json = json_set(record_json, '$.lease.runtimeFence', 8, '$.lease.ownerProcess.pid', 5555)";

fn text(key: &str) -> String {
    defaults::fill(defaults::text(key), &[("id", &ID), ("pid", &PID)])
}

#[test]
fn a_released_lease_and_a_gone_process_are_a_stop() {
    let f = Fake::then("taken", true, RELEASED);
    std::fs::write(f.root.join("index.lock"), "").unwrap();
    let r = f.force();
    assert_eq!((r.outcome, r.code()), (outcome("stopped"), 0), "{r:?}");
    let sent = f.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!((&sent[0]["method"], &sent[0]["params"]["turnId"]), (&json!("agentSession.cancel"), &json!(TURN)));
    assert_eq!(sent[0]["params"]["envelope"]["expectedRuntimeFence"], 7);
    let said = r.lines.join("\n");
    // what is left is named, by program only, and still there
    assert!(said.contains("4243 tail") && !said.contains("secret-argument"), "{said}");
    assert!(said.contains("index.lock") && f.root.join("index.lock").exists(), "{said}");
    assert!(said.contains(&format!("orca orchestration send --to orca_session_id:{ID} --type handoff")), "{said}");
    let rows = f.audit();
    assert_eq!((&rows[0]["phase"], &rows[0]["reason"], &rows[0]["who"]), (&json!("ask"), &json!("hung on a dead socket"), &json!("primary")));
    assert_eq!(rows[0]["children"], json!([[CHILD, START]]));
    assert_eq!((rows.len(), &rows[1]["outcome"], &rows[1]["op"]), (2, &json!(outcome("stopped")), &rows[0]["op"]));
}

#[test]
fn an_advanced_fence_is_a_stop_too_and_the_owner_gets_his_own_resume_command() {
    let f = Fake::then("taken", true, ADVANCED);
    f.who.set(Who::Owner);
    let r = f.force();
    assert_eq!(r.outcome, outcome("stopped"), "{r:?}");
    assert!(r.lines.join("\n").contains(&format!("orca agent send orca_session_id:{ID}")), "{r:?}");
}

#[test]
fn a_lead_may_stop_the_chat_of_its_workspace() {
    let f = Fake::then("taken", true, RELEASED);
    f.who.set(Who::Lead);
    assert_eq!(f.force().outcome, outcome("stopped"));
}

/// Orca's answer alone is no proof: the process and the lease must both say so.
#[test]
fn an_accepted_cancel_without_both_signs_is_doubt() {
    for (gone, sql) in [(true, "SELECT 1"), (false, RELEASED), (true, "DELETE FROM agent_session_records")] {
        let f = Fake::then("taken", gone, sql);
        let r = f.force();
        assert_eq!((r.outcome, r.code(), f.requests().len()), (outcome("doubt"), 1, 1), "{gone} {sql} {r:?}");
    }
}

#[test]
fn silence_is_settled_by_the_process_and_the_lease_and_never_resent() {
    let f = Fake::then("silent", true, RELEASED);
    assert_eq!((f.force().outcome, f.requests().len()), (outcome("stopped"), 1));
    let g = Fake::new("silent");
    let r = g.force();
    assert_eq!((r.outcome, g.requests().len()), (outcome("doubt"), 1), "{r:?}");
}

#[test]
fn cancelled_false_stopped_nothing() {
    let f = Fake::new("nothing");
    let r = f.force();
    assert_eq!((r.outcome, r.code(), r.lines[0].as_str()), (outcome("nothing"), 1, text("force_stop.msg_nothing").as_str()));
    assert_eq!(f.audit()[1]["outcome"], outcome("nothing"));
    // with no turn id in the answer too; an answer that claims a cancel without one settles nothing
    assert_eq!(Fake::new("bare_nothing").force().outcome, outcome("nothing"));
    assert_eq!(Fake::new("bare_taken").force().outcome, outcome("doubt"));
}

#[test]
fn the_verdict_without_force_stops_nothing_and_writes_nothing() {
    let f = Fake::new("taken");
    f.who.set(Who::Unproven);
    let r = run(&f, &f.dir, &ask(false));
    assert_eq!((r.outcome, r.code(), r.lines[0].as_str()), (outcome("verdict"), 0, text("force_stop.msg_stuck").as_str()), "{r:?}");
    assert!(f.requests().is_empty() && f.audit().is_empty());
}

/// Each sign of life alone makes a chat not stuck; what cannot be read counts as one.
#[test]
fn every_sign_of_life_counts_against_stuck() {
    let why = |f: &Fake| {
        let r = run(f, &f.dir, &ask(false));
        assert_eq!(r.outcome, outcome("verdict"));
        let against = r.against.unwrap();
        assert_eq!(against.len(), 1, "{against:?}");
        against[0].clone()
    };
    let word = |key: &str, what: &str| {
        let min = minutes("force_stop.quiet_ms");
        defaults::fill(defaults::raw("force_stop.why").str_field(key), &[("min", &min), ("what", &what)])
    };
    let f = Fake::new("taken");
    f.sql(&format!("INSERT INTO journal_items VALUES ('{ID}', 'e2', 0, 0, 'approval', NULL, 'pending')"));
    assert_eq!(why(&f), word("waiting", ""));
    let f = Fake::new("taken");
    f.sql(&format!("UPDATE journal_chat_state SET last_activity_at = {}", f.now.get()));
    assert_eq!(why(&f), word("activity", ""));
    let f = Fake::new("taken");
    f.sql("DELETE FROM journal_items WHERE epoch = 'e1'; UPDATE journal_chat_state SET last_activity_at = 0");
    assert_eq!(why(&f), word("activity_unknown", ""));
    // a subagent's transcript is the chat's too
    let f = Fake::new("taken");
    std::fs::create_dir_all(f.root.join("acc/projects/p/native-1/subagents")).unwrap();
    std::fs::write(f.root.join("acc/projects/p/native-1/subagents/a.jsonl"), "{}").unwrap();
    assert_eq!(why(&f), word("transcript", ""));
    let f = Fake::new("taken");
    std::fs::remove_file(f.root.join("acc/projects/p/native-1.jsonl")).unwrap();
    assert_eq!(why(&f), word("transcript_unknown", ""));
    let f = Fake::new("taken");
    *f.tables.borrow_mut() = vec![vec![]];
    assert_eq!(why(&f), word("procs_unknown", ""));
    // CPU use within the slack is an idle process
    let slack = defaults::num("force_stop.cpu_slack_ms");
    let f = Fake::new("taken");
    let mut idle = quiet_table();
    idle[1].cpu_ms += slack;
    *f.tables.borrow_mut() = vec![quiet_table(), idle];
    assert_eq!(run(&f, &f.dir, &ask(false)).against, Some(vec![]));
    // CPU of a child past the slack, and a child that went away
    let mut moved = quiet_table();
    moved[1].cpu_ms += slack + 1;
    for second in [moved, vec![proc_of(PID, 1, 100, "/opt/claude --resume")]] {
        let f = Fake::new("taken");
        *f.tables.borrow_mut() = vec![quiet_table(), second];
        assert_eq!(why(&f), word("cpu", ""));
    }
    for (cmd, name) in [("/bin/zsh -c 'gh run watch 12'", "zsh"), ("/opt/bin/cargo build --release", "cargo"), ("node --test a.js", "node")] {
        let f = Fake::new("taken");
        let mut t = quiet_table();
        t[1].cmd = cmd.into();
        *f.tables.borrow_mut() = vec![t];
        assert_eq!(why(&f), word("busy", name), "{cmd}");
    }
}

/// `--force` overrides the verdict, and says so.
#[test]
fn force_overrides_the_verdict_and_nothing_else() {
    let f = Fake::then("taken", true, RELEASED);
    f.sql(&format!("UPDATE journal_chat_state SET last_activity_at = {}", f.now.get()));
    let r = f.force();
    assert_eq!(r.outcome, outcome("stopped"));
    assert!(r.lines.join("\n").contains("It did not look stuck"), "{r:?}");
    assert_eq!(f.audit()[0]["stuck"], false);
}

#[test]
fn every_caller_who_may_not_stop_the_chat_is_refused() {
    for (who, key) in
        [(Who::MainCheckout, "force_stop.msg_main"), (Who::OtherProject, "force_stop.msg_other_project"), (Who::Unproven, "force_stop.msg_unproven")]
    {
        let f = Fake::new("taken");
        f.who.set(who);
        f.refused(&text(key));
        assert!(f.audit().is_empty());
    }
    // the chat itself, even with the owner's word
    let f = Fake::new("taken");
    f.who.set(Who::Owner);
    f.above.set(Some(true));
    f.refused(&text("force_stop.msg_self"));
    // a chain that cannot be read does not show that the caller is another session
    let f = Fake::new("taken");
    f.above.set(None);
    f.refused(&text("force_stop.msg_unproven"));
}

#[test]
fn a_chat_that_has_nothing_to_stop_is_refused() {
    let f = Fake::new("taken");
    f.sql("DELETE FROM agent_session_records");
    f.refused(&text("force_stop.msg_no_chat"));
    assert!(text("force_stop.msg_no_chat").contains("orca terminal close"));
    let f = Fake::new("taken");
    f.sql(RELEASED);
    f.refused(&text("force_stop.msg_not_running"));
    let f = Fake::new("taken");
    f.sql("UPDATE journal_items SET lifecycle_state = 'completed'");
    f.refused(&text("force_stop.msg_no_turn"));
    let turns = |n: usize| defaults::render("force_stop.msg_turns", &[("id", &ID), ("n", &n)]);
    let f = Fake::new("taken");
    f.sql(&format!("INSERT INTO journal_items VALUES ('{ID}', 'e2', 0, 1, 'turn', 'turn-2', 'running')"));
    f.refused(&turns(2));
    let f = Fake::new("taken");
    f.sql("UPDATE journal_items SET turn_id = NULL");
    f.refused(&turns(1));
}

/// A pid the system gave to another process, before the first look or between the audit row and the request.
#[test]
fn another_process_under_the_leases_pid_is_refused() {
    let f = Fake::new("taken");
    f.running.borrow_mut().insert(PID, LEASE_START + defaults::num("force_stop.start_slack_ms") + 1);
    f.refused(&text("force_stop.msg_pid"));
    let f = Fake::new("taken");
    f.running.borrow_mut().remove(&PID);
    f.refused(&text("force_stop.msg_pid"));
    let f = Fake::new("taken");
    f.swap_after_audit.set(true);
    f.refused(&text("force_stop.msg_pid"));
    assert_eq!(f.audit()[1]["outcome"], outcome("refused"));
}

#[test]
fn a_chat_that_moved_on_before_the_send_is_left_alone() {
    let f = Fake::new("taken");
    *f.meanwhile.borrow_mut() = Some("UPDATE journal_items SET turn_id = 'turn-2'");
    f.refused(&text("force_stop.msg_changed"));
}

/// The switch off, or in no settings file at all: Orca hears nothing.
#[test]
fn with_the_switch_off_or_missing_nothing_is_sent() {
    let f = Fake::new("taken");
    let home = f.root.join("home");
    let file = home.join(defaults::text("guardkit.settings_file"));
    let enabled = || {
        let env = crate::reqenv::RequestEnv::from_pairs([("HOME", home.to_string_lossy().into_owned())]);
        settings::get_bool(&crate::procwatch::shared::Settings::from_env(&env), defaults::raw("force_stop.set_enabled"))
    };
    let stop = |on: bool| run(&f, &f.dir, &Ask { enabled: on, ..ask(true) });
    assert!(!file.exists());
    let missing = stop(enabled());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"agents":{"forceStop":false}}"#).unwrap();
    let off = stop(enabled());
    for r in [missing, off] {
        assert_eq!((r.outcome, r.lines[0].as_str()), (outcome("refused"), defaults::text("force_stop.msg_off")));
    }
    assert!(f.requests().is_empty() && f.audit().is_empty());
    std::fs::write(&file, r#"{"agents":{"forceStop":true}}"#).unwrap();
    assert!(enabled(), "the setting the plugin registers is the one read here");
}

/// Turning the switch on takes the owner's confirmation; turning it off does not.
#[test]
fn the_switch_is_protected_against_being_turned_on() {
    let entry = crate::migrate::settings::find("agents", "forceStop").unwrap();
    assert!(entry.locked);
    assert_eq!(entry.safety_direction.as_deref(), Some("on"));
}

#[test]
fn the_third_stop_in_an_hour_is_refused_and_one_that_stopped_nothing_does_not_count() {
    let f = Fake::new("nothing");
    for _ in 0..3 {
        assert_eq!(f.force().outcome, outcome("nothing"));
    }
    let f = Fake::new("silent");
    for _ in 0..2 {
        assert_eq!(f.force().outcome, outcome("doubt"));
    }
    let r = f.force();
    let line = defaults::render("force_stop.msg_limit", &[("id", &ID), ("n", &2), ("min", &60)]);
    assert_eq!((r.outcome, r.lines[0].as_str(), f.requests().len()), (outcome("refused"), line.as_str(), 2));
    f.now.set(f.now.get() + defaults::num("force_stop.window_ms"));
    assert_eq!((f.force().outcome, f.requests().len()), (outcome("doubt"), 3));
}

#[test]
fn without_an_audit_row_nothing_is_sent() {
    // a folder in the file's place can be neither read nor written
    let f = Fake::new("taken");
    let file = f.dir.join(defaults::text("force_stop.audit_file"));
    std::fs::create_dir_all(&file).unwrap();
    let r = f.force();
    assert_eq!((r.outcome, f.requests().len()), (outcome("refused"), 0), "{r:?}");
    // readable, but not writable: the write itself fails
    let f = Fake::new("taken");
    let file = f.dir.join(defaults::text("force_stop.audit_file"));
    std::fs::create_dir_all(&f.dir).unwrap();
    std::fs::write(&file, "").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
    // SAFETY: geteuid takes no argument and cannot fail
    if unsafe { libc::geteuid() } != 0 {
        let r = f.force();
        assert_eq!((r.outcome, f.requests().len()), (outcome("refused"), 0), "{r:?}");
    }
    assert!(f.lock_is_free(), "a refusal gives the lock back");
}

#[test]
fn a_held_run_lock_refuses_and_is_left_alone() {
    let f = Fake::new("taken");
    std::fs::create_dir_all(&f.dir).unwrap();
    // taken after the CPU readings, whose pause wants it free, would need a second thread: look at the locked part alone
    let look = first_look(&f, &ask(true)).ok().unwrap();
    let path = f.dir.join(defaults::text("auto_rotate.lock_file"));
    let held = nodelock::acquire(&path.to_string_lossy(), super::super::lock_params()).unwrap();
    let refused = send_locked(&f, &f.dir, &ask(true), &look, &[]).err();
    assert_eq!(refused.as_deref(), Some(defaults::text("force_stop.msg_busy")));
    assert!(f.requests().is_empty() && held.release());
}

/// Orca's access key goes into the one request and nowhere else, even when Orca's own error holds it.
#[test]
fn the_key_is_in_no_output_and_no_file() {
    for mode in ["refused", "silent", "nothing"] {
        let f = Fake::new(mode);
        let r = f.force();
        assert_eq!(f.requests()[0]["authToken"], KEY);
        let audit = std::fs::read_to_string(f.dir.join(defaults::text("force_stop.audit_file"))).unwrap();
        let all = format!("{r:?} {} {audit}", r.json());
        assert!(!all.contains(KEY), "{mode}: {all}");
        if mode == "refused" {
            assert_eq!(r.outcome, outcome("failed"));
        }
    }
}

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_string).collect()
}

/// Switch on: only a stop that names a force flag, a reason or an Orca chat comes here; the store is not even asked for any other call.
#[test]
fn every_other_agents_call_goes_the_way_it_always_went() {
    let asked = Cell::new(0);
    let chat = |id: &str| {
        asked.set(asked.get() + 1);
        id == ID
    };
    let to = |line: &str, on: bool| route(&words(line), &|| on, &chat);
    for on in [true, false] {
        for line in ["", "status", "tick", "wake-watch", "spawn --code-mode", "send chat-aaaa1111 --stop", "status --force", "stop"] {
            assert_eq!(to(line, on), Route::Before, "{on} {line}");
        }
    }
    assert_eq!(asked.get(), 0);
    assert_eq!(to("stop cm-worker-1", true), Route::Before);
    for line in ["stop chat-aaaa1111", "stop cm-worker-1 --force", "stop cm-worker-1 --reason x"] {
        assert_eq!(to(line, true), Route::Stop, "{line}");
    }
}

/// Switch off: nothing new is reachable. Only a forced stop of an Orca chat is answered here, to name the switch.
#[test]
fn with_the_switch_off_the_command_answers_as_before() {
    let asked = Cell::new(0);
    let chat = |id: &str| {
        asked.set(asked.get() + 1);
        id == ID
    };
    let to = |line: &str| route(&words(line), &|| false, &chat);
    for line in ["stop chat-aaaa1111", "stop chat-aaaa1111 --reason x"] {
        assert_eq!(to(line), Route::Before, "{line}");
    }
    assert_eq!(asked.get(), 0, "no forced stop, no look at Orca");
    for line in ["stop cm-worker-1 --force", "stop cm-worker-1 --reason x", "stop cm-worker-1 --force --reason x"] {
        assert_eq!(to(line), Route::Before, "{line}");
    }
    for line in ["stop chat-aaaa1111 --force", "stop --reason x chat-aaaa1111 --force"] {
        assert_eq!(to(line), Route::Off(ID.to_string()), "{line}");
    }
}

/// A lease without a runtime fence is not stopped: the end of the stop could not be told from it.
#[test]
fn a_lease_without_a_runtime_fence_is_refused() {
    let f = Fake::new("taken");
    f.sql("UPDATE agent_session_records SET record_json = json_remove(record_json, '$.lease.runtimeFence')");
    f.refused(&defaults::render("force_stop.msg_fence", &[("id", &ID)]));
    assert!(f.audit().is_empty());
    // the same between the first look and the send
    let f = Fake::new("taken");
    *f.meanwhile.borrow_mut() = Some("UPDATE agent_session_records SET record_json = json_remove(record_json, '$.lease.runtimeFence')");
    f.refused(&text("force_stop.msg_changed"));
}

#[test]
fn the_command_line_needs_one_id_and_a_reason_with_force() {
    let ok = parse(&["stop".into(), "--reason".into(), "a long why".into(), "--force".into(), ID.into()]).unwrap();
    assert_eq!((ok.id.as_str(), ok.force, ok.reason.as_str()), (ID, true, "a long why"));
    let usage = defaults::text("force_stop.msg_usage");
    for line in ["stop", "stop --force --reason x", "stop chat-aaaa1111 chat-bbbb2222", "stop chat-aaaa1111 --now", "stop chat-aaaa1111 --reason --force"] {
        assert_eq!(parse(&words(line)).unwrap_err(), usage, "{line}");
    }
    assert_eq!(parse(&words("stop chat-aaaa1111 --force")).unwrap_err(), defaults::text("force_stop.msg_reason"));
    assert_eq!(parse(&["stop".into(), "../../etc/passwd".into()]).unwrap_err(), usage);
}
