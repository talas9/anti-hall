//! Owner force under Orca (#1259): was this prompt typed by a person, or put into the chat by an agent (`orca agent send`, mail)?
//!
//! The hook payload and the transcript row of an agent-delivered turn look exactly like a typed one, and `orca agent send` text has no
//! header for `notice_turn.kinds` to match. Orca's own session store records, per submitted message, whether it was admitted as a
//! person's and who typed it (live 1.4.299, #1450: `agent send` is admitted like a typed turn and only lacks the typed-by mark; mail is
//! not admitted). This reads that store READ-ONLY against a PRIVATE schema and fails CLOSED:
//! only "a person typed it" is consent. When it cannot answer (no store, a changed schema, an error) the prompt is not consent either and
//! the `owner_force.origin_db_metric` counter (by reason) counts it. A store that does not answer within
//! `owner_force.origin_db_read_ms` is one that cannot (T-1131). Ordinary chat never asks here, and the owner can always run the
//! command from a plain terminal. The switch, the environment names, the file, the query, the window and the labels are
//! all in `defaults/owner_force.toml` (`owner_force.origin_db_*`).
use crate::checks::git::util::Settings;
use crate::checks::guardkit::settings::get_bool;
use crate::defaults;
use crate::reqenv::RequestEnv;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Instant;

/// What Orca's store says about the prompt being judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Not an Orca chat (no Orca session in the request environment) or the switch is off: nothing to check.
    NotApplicable,
    /// The store says a person typed the message: consent stands.
    Person,
    /// The store says no person typed it (an agent's message): not consent.
    Agent,
    /// The store could not answer; the value is the config key of the reason label. Not consent (fail closed), counted.
    Unverified(&'static str),
}

/// Judge the prompt this request carries, as of `now_ms` (the daemon's receive time).
pub fn verdict(env: &RequestEnv, payload: &Value, now_ms: u64) -> Verdict {
    let on = get_bool(&Settings::from_env(env), defaults::raw("owner_force.origin_db_sw"));
    verdict_for(on, env.get(defaults::text("owner_force.origin_db_session_env")), env.get(defaults::text("owner_force.origin_db_dir_env")), payload, now_ms)
}

/// [`verdict`] with the switch, the Orca session id and Orca's user-data directory given.
pub fn verdict_for(on: bool, session: Option<&str>, dir: Option<&str>, payload: &Value, now_ms: u64) -> Verdict {
    let Some(session) = session.filter(|s| on && !s.trim().is_empty()) else {
        return Verdict::NotApplicable;
    };
    let Some(dir) = dir.filter(|s| !s.trim().is_empty()) else {
        return Verdict::Unverified("owner_force.origin_db_why_no_dir");
    };
    query(&std::path::Path::new(dir).join(defaults::text("owner_force.origin_db_file")), session, payload, now_ms)
}

/// The text of a submission and whether a person admitted it, one per row of `owner_force.origin_db_query`.
type Rows = Vec<(String, Option<i64>)>;

/// What the reading thread tells the worker that waits for it.
enum Step {
    /// The store is open; the handle ends a query that is still running.
    Opened(rusqlite::InterruptHandle),
    /// The answer: the rows, or the config key of the reason there are none.
    Done(Result<Rows, &'static str>),
}

/// The reads of the store that have not returned, the ones nobody waits for any more included.
static READS: AtomicU64 = AtomicU64::new(0);

/// One read of the store, counted until it returns, however it ends.
struct Read(&'static AtomicU64);

impl Read {
    /// Count one more read; `None` when `max` are already out.
    fn begin(count: &'static AtomicU64, max: u64) -> Option<Read> {
        let before = count.fetch_add(1, Ordering::SeqCst);
        let read = Read(count); // dropped here when it is one too many, which takes it out of the count again
        (before < max).then_some(read)
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Read the store at `db` for `session`: the submissions of that chat in the window ending at `now_ms` whose stored text equals the
/// prompt text of the hook (`owner_force.origin_db_ids`.text; surrounding whitespace aside). The Orca store has no id the hook also
/// carries (a transcript row's uuid is written to it after the hook ran), so the text is the join. Consent only when at least one
/// row matches and EVERY matching row is a person's: an agent's message with the same text in the window refuses.
pub fn query(db: &std::path::Path, session: &str, payload: &Value, now_ms: u64) -> Verdict {
    let from = now_ms.saturating_sub(defaults::num("owner_force.origin_db_window_ms")) as i64;
    let to = now_ms.saturating_add(defaults::num("owner_force.origin_db_skew_ms")) as i64;
    let fields = defaults::raw("owner_force.origin_db_ids");
    let Some(prompt) = payload.get(fields.str_field("text")).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) else {
        return Verdict::Unverified("owner_force.origin_db_why_no_row");
    };
    let (db, session) = (db.to_path_buf(), session.to_string());
    let wait = crate::deadline::clamp(defaults::millis("owner_force.origin_db_read_ms"));
    let until = Instant::now() + wait;
    let read = Read::begin(&READS, defaults::num("owner_force.origin_db_max_reads"));
    let rows = match bounded(read, until, move |tx| read_store(&db, &session, (from, to), until, tx)) {
        Ok(rows) => rows,
        Err(why) => return Verdict::Unverified(why),
    };
    let mut verdict = None;
    for (_, v) in rows.into_iter().filter(|(t, _)| t.trim() == prompt) {
        verdict = match (verdict, v) {
            (Some(Verdict::Agent), _) => Some(Verdict::Agent),
            (_, Some(v)) if num_listed("owner_force.origin_db_agent", v) => Some(Verdict::Agent),
            (_, Some(v)) if num_listed("owner_force.origin_db_person", v) => verdict.or(Some(Verdict::Person)),
            _ => Some(Verdict::Unverified("owner_force.origin_db_why_value")),
        };
    }
    // no submission of this text in the window: nothing says a person typed it (as before the text join: not consent, not counted)
    verdict.unwrap_or(Verdict::Agent)
}

/// Run `op` on a thread of its own and wait for its rows until `until`, not longer (T-1131). A SQLite busy timeout bounds only the
/// wait for a lock, and neither a progress handler nor an interrupt ends a disk read the kernel is blocked in, so the bound is on the
/// waiting side. What it does not bound is that thread: past the time it is interrupted, which ends a query between two steps, and
/// one blocked in a disk read stays until the read returns. `read` counts it until then; without one (too many are out) nothing is
/// started and the answer is the same as for a read that took too long.
fn bounded(read: Option<Read>, until: Instant, op: impl FnOnce(&mpsc::Sender<Step>) + Send + 'static) -> Result<Rows, &'static str> {
    let Some(read) = read else { return Err("owner_force.origin_db_why_timeout") };
    let (tx, rx) = mpsc::channel();
    let spawned = crate::threads::spawn_named("ah-promptorigin".to_string(), move || {
        let _read = read;
        op(&tx);
    });
    if let Err(e) = spawned {
        crate::discard::note("promptorigin_spawn_failed", &e.to_string());
        return Err("owner_force.origin_db_why_open");
    }
    let mut opened = None;
    for label in ["owner_force.origin_db_step_open", "owner_force.origin_db_step_query"] {
        let _step = crate::deadline::waiting(defaults::text(label), "");
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Step::Opened(handle)) => opened = Some(handle),
            Ok(Step::Done(rows)) => return rows,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(handle) = &opened {
                    handle.interrupt();
                }
                return Err("owner_force.origin_db_why_timeout");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Err("owner_force.origin_db_why_query")
}

/// The reading side of [`query`]: open the store, say so, and send the rows of `session` submitted in `window`. The rows are sent
/// before the connection closes, so the worker never waits for the close.
fn read_store(db: &std::path::Path, session: &str, window: (i64, i64), until: Instant, tx: &mpsc::Sender<Step>) {
    use rusqlite::{Connection, OpenFlags};
    let send = |step| crate::discard::harmless(tx.send(step)); // keep: the worker stopped waiting, its answer is already given
    if !db.is_file() {
        return send(Step::Done(Err("owner_force.origin_db_why_missing")));
    }
    // read-only, never created, no mutex; a WAL store is read with its log (an immutable open would miss the newest rows)
    let Ok(conn) = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
        return send(Step::Done(Err("owner_force.origin_db_why_open")));
    };
    let left = until.saturating_duration_since(Instant::now());
    if conn.busy_timeout(defaults::millis("owner_force.origin_db_busy_ms").min(left)).is_err() {
        return send(Step::Done(Err("owner_force.origin_db_why_open")));
    }
    send(Step::Opened(conn.get_interrupt_handle()));
    if left.is_zero() {
        return; // the worker has gone
    }
    let rows: Result<Rows, _> = conn.prepare(defaults::text("owner_force.origin_db_query")).and_then(|mut q| {
        q.query_map(rusqlite::params![session, window.0, window.1], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<i64>>(1)?)))
            .and_then(|m| m.collect())
    });
    send(Step::Done(rows.map_err(|_| "owner_force.origin_db_why_query")));
}

/// Whether the integer list `key` holds `v`.
fn num_listed(key: &str, v: i64) -> bool {
    defaults::raw(key).as_array().is_some_and(|a| a.iter().any(|x| x.as_integer() == Some(v)))
}

/// The daemon's question: is this prompt NOT consent because Orca does not say a person typed it? Counts an unverified answer
/// (the `owner_force.origin_db_metric` counter (by reason)); the caller counts the refusal.
pub fn agent_turn(env: &RequestEnv, payload: &Value, now_ms: u64) -> bool {
    counted(verdict(env, payload, now_ms))
}

/// Count an unverified answer; `true` for an agent's message and for one the store cannot vouch for.
fn counted(v: Verdict) -> bool {
    match v {
        Verdict::Agent => true,
        Verdict::Unverified(why) => {
            crate::metrics::bump(defaults::text("owner_force.origin_db_metric"), &[("reason", defaults::text(why))]);
            true
        }
        Verdict::NotApplicable | Verdict::Person => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_796_390_378_004;
    const SESSION: &str = "91d97d5d-0000-0000-0000-000000000000";
    const WINDOW: u64 = 30_000;

    /// The live hook payload: the prompt text and a prompt id that is NOT what the store keeps (the store's provider item id is a
    /// transcript row's uuid, empty when the hook runs).
    fn prompt(text: &str) -> Value {
        serde_json::json!({"session_id": "claude-session", "prompt_id": "hook-prompt-id", "prompt": text})
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = crate::testtmp::path(format!("ah-promptorigin-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup of a scratch directory
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The stored admission body: one text block (the live shape), typed by `by`; `None`: no typed-by mark.
    fn body(text: &str, by: Option<&str>) -> String {
        let mut b = serde_json::json!({"kind": "message", "role": "user", "blocks": [{"type": "text", "text": text}]});
        if let Some(by) = by {
            b["typedBy"] = serde_json::json!({"by": by});
        }
        b.to_string()
    }

    /// One stored submission: chat, time, current, admitted_personal, typed-by, text, provider item id (empty at hook time in the live store).
    type Row<'a> = (&'a str, u64, i64, i64, Option<&'a str>, &'a str, Option<&'a str>);

    /// A store with the live 1.4.299 columns the shipped query reads (the real table has many more).
    fn store(dir: &std::path::Path, rows: &[Row]) {
        let c = rusqlite::Connection::open(dir.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE journal_submission_attempts (session_id TEXT NOT NULL, current INTEGER NOT NULL, submitted_at INTEGER NOT NULL, admitted_personal INTEGER NOT NULL, admission_body_json TEXT, provider_item_id TEXT, epoch TEXT NOT NULL DEFAULT 'e1');
            CREATE INDEX journal_submission_provider_item ON journal_submission_attempts(session_id, epoch, provider_item_id) WHERE current=1;
            CREATE INDEX journal_submission_order ON journal_submission_attempts(session_id, epoch, submitted_at) WHERE current=1;")
            .unwrap();
        for (s, at, cur, personal, by, text, item) in rows {
            c.execute(
                "INSERT INTO journal_submission_attempts (session_id, current, submitted_at, admitted_personal, admission_body_json, provider_item_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![s, cur, *at as i64, personal, body(text, *by), item],
            )
            .unwrap();
        }
    }

    fn judge(dir: &std::path::Path, text: &str) -> Verdict {
        verdict_for(true, Some(SESSION), dir.to_str(), &prompt(text), NOW)
    }

    fn done(dirs: impl IntoIterator<Item = std::path::PathBuf>) {
        for d in dirs {
            crate::discard::harmless(std::fs::remove_dir_all(d)); // keep: cleanup of a scratch directory
        }
    }

    #[test]
    fn promptorigin_the_owners_prompt_is_found_by_its_text_not_by_an_id() {
        crate::defaults::init().unwrap();
        let dir = scratch("text");
        // live shape: the row has no provider item id yet (or a uuid unrelated to the hook's prompt id)
        store(
            &dir,
            &[
                (SESSION, NOW - 900, 1, 1, Some("host"), "please update the engine", None),
                (SESSION, NOW - 800, 1, 1, Some("host"), "other", Some("claude:s:0b1c")),
            ],
        );
        assert_eq!(judge(&dir, "please update the engine"), Verdict::Person);
        assert_eq!(judge(&dir, "  please update the engine\n"), Verdict::Person, "surrounding whitespace is not part of the text");
        assert_eq!(judge(&dir, "please update the engine now"), Verdict::Agent, "another text");
        assert_eq!(judge(&dir, "other"), Verdict::Person);
        done([dir]);
    }

    #[test]
    fn promptorigin_agent_and_owner_in_either_order_each_get_their_own_answer() {
        crate::defaults::init().unwrap();
        let dir = scratch("order");
        store(
            &dir,
            &[
                (SESSION, NOW - 3_000, 1, 1, None, "queued by an agent", None),
                (SESSION, NOW - 900, 1, 1, Some("host"), "owner words", None),
                (SESSION, NOW - 200, 1, 1, None, "agent after owner", None),
            ],
        );
        assert_eq!(judge(&dir, "owner words"), Verdict::Person, "an agent prompt before or after never refuses the owner");
        assert_eq!(judge(&dir, "queued by an agent"), Verdict::Agent, "an agent prompt before the owner's does not inherit it");
        assert_eq!(judge(&dir, "agent after owner"), Verdict::Agent, "nor one after it");
        done([dir]);
    }

    #[test]
    fn promptorigin_two_quick_owner_messages_both_count() {
        crate::defaults::init().unwrap();
        let dir = scratch("quick");
        store(&dir, &[(SESSION, NOW - 700, 1, 1, Some("host"), "first", None), (SESSION, NOW - 100, 1, 1, Some("device"), "second", None)]);
        assert_eq!(judge(&dir, "first"), Verdict::Person);
        assert_eq!(judge(&dir, "second"), Verdict::Person);
        // the owner sending the same words twice: both rows are a person's
        done([dir]);
        let same = scratch("quick-twice");
        store(&same, &[(SESSION, NOW - 700, 1, 1, Some("host"), "go", None), (SESSION, NOW - 100, 1, 1, Some("device"), "go", None)]);
        assert_eq!(judge(&same, "go"), Verdict::Person);
        done([same]);
    }

    #[test]
    fn promptorigin_the_same_text_from_an_agent_in_the_window_refuses() {
        crate::defaults::init().unwrap();
        let dir = scratch("same");
        store(&dir, &[(SESSION, NOW - 900, 1, 1, Some("host"), "update the engine", None), (SESSION, NOW - 400, 1, 1, None, "update the engine", None)]);
        assert_eq!(judge(&dir, "update the engine"), Verdict::Agent);
        // an agent send with a typed-by mark of its own and mail (admitted 0) are not the owner's either
        let other = scratch("same-marks");
        store(&other, &[(SESSION, NOW - 900, 1, 1, Some("host"), "x", None), (SESSION, NOW - 800, 1, 1, Some("agent"), "x", None)]);
        assert_eq!(judge(&other, "x"), Verdict::Agent);
        let mail = scratch("same-mail");
        store(&mail, &[(SESSION, NOW - 900, 1, 1, Some("host"), "y", None), (SESSION, NOW - 800, 1, 0, None, "y", None)]);
        assert_eq!(judge(&mail, "y"), Verdict::Agent);
        done([dir, other, mail]);
    }

    #[test]
    fn promptorigin_no_matching_row_is_not_consent_and_not_counted() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        let dir = scratch("norow");
        store(
            &dir,
            &[
                (SESSION, NOW - WINDOW - 1, 1, 1, Some("host"), "too old", None),
                ("other-chat", NOW - 300, 1, 1, Some("host"), "elsewhere", None),
                (SESSION, NOW - 300, 0, 1, Some("host"), "not current", None),
                (SESSION, NOW + 5, 1, 1, Some("host"), "later row", None),
            ],
        );
        for text in ["too old", "elsewhere", "not current", "later row", "never sent"] {
            assert_eq!(judge(&dir, text), Verdict::Agent, "{text}");
            assert!(counted(judge(&dir, text)));
        }
        let unverified = |why: &str| crate::metrics::bumped_on_this_thread(defaults::text("owner_force.origin_db_metric"), &[("reason", defaults::text(why))]);
        assert_eq!(unverified("owner_force.origin_db_why_no_row"), 0);
        // a hook without prompt text cannot be matched: unverified and counted
        assert_eq!(
            verdict_for(true, Some(SESSION), dir.to_str(), &serde_json::json!({"prompt": "  "}), NOW),
            Verdict::Unverified("owner_force.origin_db_why_no_row")
        );
        assert_eq!(verdict_for(true, Some(SESSION), dir.to_str(), &Value::Null, NOW), Verdict::Unverified("owner_force.origin_db_why_no_row"));
        done([dir]);
    }

    #[test]
    fn promptorigin_only_host_or_device_typing_is_a_person() {
        crate::defaults::init().unwrap();
        let dir = scratch("typedby");
        let rows = [("sent", None), ("cli", Some("agent")), ("desk", Some("host")), ("phone", Some("device")), ("new-kind", Some("someone"))];
        let rows: Vec<Row> = rows.iter().map(|(t, by)| (SESSION, NOW - 500, 1, 1, *by, *t, None)).collect();
        store(&dir, &rows);
        assert_eq!(judge(&dir, "sent"), Verdict::Agent, "`orca agent send`: admitted, no typed-by mark");
        assert_eq!(judge(&dir, "cli"), Verdict::Agent);
        assert_eq!(judge(&dir, "new-kind"), Verdict::Agent);
        assert_eq!(judge(&dir, "desk"), Verdict::Person);
        assert_eq!(judge(&dir, "phone"), Verdict::Person);
        done([dir]);
    }

    #[test]
    fn promptorigin_an_unanswerable_store_is_not_consent_and_counts_why() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        let unverified = |why: &str| crate::metrics::bumped_on_this_thread(defaults::text("owner_force.origin_db_metric"), &[("reason", defaults::text(why))]);
        let missing = scratch("missing");
        assert_eq!(judge(&missing, "x"), Verdict::Unverified("owner_force.origin_db_why_missing"));
        assert!(counted(judge(&missing, "x")));
        assert_eq!(unverified("owner_force.origin_db_why_missing"), 1);
        assert!(!missing.join(defaults::text("owner_force.origin_db_file")).exists(), "a read-only probe never creates the store");
        // a changed schema: the columns the query reads are gone
        let changed = scratch("schema");
        let c = rusqlite::Connection::open(changed.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("CREATE TABLE journal_submission_attempts (session_id TEXT, submitted_at INTEGER, personal_v2 INTEGER);").unwrap();
        drop(c);
        assert_eq!(judge(&changed, "x"), Verdict::Unverified("owner_force.origin_db_why_query"));
        assert!(counted(judge(&changed, "x")));
        assert_eq!(unverified("owner_force.origin_db_why_query"), 1);
        // an admitted value that is not a person's, and a NULL one
        let odd = scratch("odd");
        store(&odd, &[(SESSION, NOW - 30, 1, 7, Some("host"), "x", None)]);
        assert_eq!(judge(&odd, "x"), Verdict::Agent);
        assert!(counted(verdict_for(true, Some(SESSION), None, &prompt("x"), NOW)));
        assert_eq!(unverified("owner_force.origin_db_why_no_dir"), 1);
        done([missing, changed, odd]);
    }

    /// T-1131: a chat of thousands of messages was walked whole for one prompt (5,481 page reads). The query goes to the window's rows
    /// by an index of the store, in every epoch of the chat.
    #[test]
    fn promptorigin_reads_only_the_rows_of_the_window_in_every_epoch() {
        crate::defaults::init().unwrap();
        let dir = scratch("epochs");
        let texts = ["first epoch", "second epoch", "third epoch"];
        let rows: Vec<Row> = texts.iter().map(|t| (SESSION, NOW - 400, 1, 1, Some("host"), *t, None)).collect();
        store(&dir, &rows);
        let c = rusqlite::Connection::open(dir.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("UPDATE journal_submission_attempts SET epoch = 'e' || rowid;").unwrap();
        let plan: Vec<String> = c
            .prepare(&format!("EXPLAIN QUERY PLAN {}", defaults::text("owner_force.origin_db_query")))
            .unwrap()
            .query_map(rusqlite::params![SESSION, 0, NOW as i64], |r| r.get(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        drop(c);
        assert!(plan.iter().any(|l| l.contains("epoch=? AND submitted_at>? AND submitted_at<?")), "{plan:#?}");
        assert!(!plan.iter().any(|l| l.contains("SCAN journal_submission_attempts") || l.contains("SCAN a")), "{plan:#?}");
        for text in texts {
            assert_eq!(judge(&dir, text), Verdict::Person, "{text}");
        }
        done([dir]);
    }

    /// T-1131: a store whose disk does not answer holds the request for the bound and no longer; the answer is not consent, and
    /// the read that is still out counts against the limit until it returns.
    #[test]
    fn promptorigin_a_read_that_does_not_return_is_given_up_at_the_bound() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        static OUT: AtomicU64 = AtomicU64::new(0);
        let bound = std::time::Duration::from_millis(50);
        let (free, blocked) = mpsc::channel::<()>();
        let (left, gone) = mpsc::channel::<()>();
        let began = Instant::now();
        let got = bounded(Read::begin(&OUT, 1), began + bound, move |_| {
            crate::discard::harmless(blocked.recv()); // keep: stands for the disk read the kernel is blocked in
            drop(left);
        });
        assert_eq!(got, Err("owner_force.origin_db_why_timeout"));
        assert!(began.elapsed() >= bound && began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
        assert!(Read::begin(&OUT, 1).is_none(), "the read is still out");
        let refused = bounded(Read::begin(&OUT, 1), Instant::now() + bound, |_| panic!("one too many is not started"));
        assert_eq!(refused, Err("owner_force.origin_db_why_timeout"));
        drop(free);
        assert!(gone.recv().is_err(), "the read ended");
        let limit = Instant::now() + std::time::Duration::from_secs(5);
        while OUT.load(Ordering::SeqCst) != 0 {
            assert!(Instant::now() < limit, "a read that returned is no longer counted");
            std::thread::yield_now();
        }
        assert!(Read::begin(&OUT, 1).is_some());
        let died = bounded(Read::begin(&OUT, 1), Instant::now() + std::time::Duration::from_secs(5), |_| {});
        assert_eq!(died, Err("owner_force.origin_db_why_query"), "a reader that ends without an answer is not waited for");
        assert!(counted(Verdict::Unverified("owner_force.origin_db_why_timeout")), "not consent");
        let reason = [("reason", defaults::text("owner_force.origin_db_why_timeout"))];
        assert_eq!(crate::metrics::bumped_on_this_thread(defaults::text("owner_force.origin_db_metric"), &reason), 1);
        let (bound, busy) = (defaults::num("owner_force.origin_db_read_ms"), defaults::num("owner_force.origin_db_busy_ms"));
        assert!(bound > busy, "a lock wait that ends in time still leaves time for the query: {bound} and {busy}");
        assert!(defaults::num("owner_force.origin_db_max_reads") > defaults::num("daemon.workers"), "workers never refuse each other");
    }

    #[test]
    fn promptorigin_a_request_outside_orca_is_not_checked_or_counted() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        let plain = RequestEnv::from_pairs([("HOME", "/nonexistent-home")]);
        assert_eq!(verdict(&plain, &Value::Null, NOW), Verdict::NotApplicable);
        assert!(!agent_turn(&plain, &Value::Null, NOW));
        assert!(!counted(verdict_for(true, None, Some("/nonexistent-orca"), &Value::Null, NOW)), "no Orca session: not an Orca chat");
        let dir = scratch("off");
        store(&dir, &[(SESSION, NOW - 3, 1, 0, None, "x", None)]);
        assert_eq!(verdict_for(false, Some(SESSION), dir.to_str(), &prompt("x"), NOW), Verdict::NotApplicable, "the switch off reads nothing");
        assert_eq!(judge(&dir, "x"), Verdict::Agent);
        done([dir]);
        let any = ["no_dir", "missing", "open", "query", "timeout", "no_row", "value"]
            .iter()
            .map(|k| {
                crate::metrics::bumped_on_this_thread(
                    defaults::text("owner_force.origin_db_metric"),
                    &[("reason", defaults::text(&format!("owner_force.origin_db_why_{k}")))],
                )
            })
            .sum::<u64>();
        assert_eq!(any, 0);
    }
}
