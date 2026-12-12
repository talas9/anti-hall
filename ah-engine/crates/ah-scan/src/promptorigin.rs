//! Owner force under Orca (#1259): was this prompt typed by a person, or put into the chat by an agent (`orca agent send`, mail)?
//!
//! The hook payload and the transcript row of an agent-delivered turn look exactly like a typed one, and `orca agent send` text has no
//! header for `notice_turn.kinds` to match. Orca's own session store records, per submitted message, whether it was admitted as a
//! person's and who typed it (live 1.4.299, #1450: `agent send` is admitted like a typed turn and only lacks the typed-by mark; mail is
//! not admitted). This reads that store READ-ONLY against a PRIVATE schema and fails CLOSED:
//! only "a person typed it" is consent. When it cannot answer (no store, a changed schema, an error) the prompt is not consent either and
//! the `owner_force.origin_db_metric` counter (by reason) counts it. Ordinary chat never asks here, and the owner can always run the
//! command from a plain terminal. The switch, the environment names, the file, the query, the window and the labels are
//! all in `defaults/owner_force.toml` (`owner_force.origin_db_*`).
use crate::checks::git::util::Settings;
use crate::checks::guardkit::settings::get_bool;
use crate::defaults;
use crate::reqenv::RequestEnv;
use serde_json::Value;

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

/// Read the store at `db` for `session`: the unique matching row of `owner_force.origin_db_query` in the window ending at `now_ms`.
pub fn query(db: &std::path::Path, session: &str, payload: &Value, now_ms: u64) -> Verdict {
    use rusqlite::{Connection, OpenFlags, OptionalExtension};
    if !db.is_file() {
        return Verdict::Unverified("owner_force.origin_db_why_missing");
    }
    // read-only, never created, no mutex; a WAL store is read with its log (an immutable open would miss the newest rows)
    let Ok(conn) = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
        return Verdict::Unverified("owner_force.origin_db_why_open");
    };
    let busy = std::time::Duration::from_millis(defaults::num("owner_force.origin_db_busy_ms"));
    if conn.busy_timeout(busy).is_err() {
        return Verdict::Unverified("owner_force.origin_db_why_open");
    }
    let from = now_ms.saturating_sub(defaults::num("owner_force.origin_db_window_ms")) as i64;
    let to = now_ms.saturating_add(defaults::num("owner_force.origin_db_skew_ms")) as i64;
    let fields = defaults::raw("owner_force.origin_db_ids");
    let field = |key| payload.get(fields.str_field(key)).and_then(Value::as_str).filter(|v| !v.trim().is_empty());
    let (submission, message, provider, prompt, turn) = (field("submission"), field("message"), field("session"), field("prompt"), field("turn"));
    let id = submission.or(message);
    if (submission.is_some() && message.is_some() && submission != message)
        || (id.is_none() && prompt.is_none() && turn.is_none())
        || (prompt.is_some() && [provider, prompt].into_iter().flatten().any(|v| v.contains(':')))
    {
        return Verdict::Unverified("owner_force.origin_db_why_no_row");
    }
    let row = conn
        .query_row(defaults::text("owner_force.origin_db_query"), rusqlite::params![session, from, to, id, provider, prompt, turn], |r| {
            r.get::<_, Option<i64>>(0)
        })
        .optional();
    match row {
        Err(_) => Verdict::Unverified("owner_force.origin_db_why_query"),
        Ok(None) => Verdict::Unverified("owner_force.origin_db_why_no_row"),
        // a row whose admitted_personal is NULL answers nothing: a value the config does not know, not a query failure
        Ok(Some(None)) => Verdict::Unverified("owner_force.origin_db_why_value"),
        Ok(Some(Some(v))) if num_listed("owner_force.origin_db_person", v) => Verdict::Person,
        Ok(Some(Some(v))) if num_listed("owner_force.origin_db_agent", v) => Verdict::Agent,
        Ok(Some(Some(_))) => Verdict::Unverified("owner_force.origin_db_why_value"),
    }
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

    fn submission(at: u64) -> Value {
        serde_json::json!({"submission_id": at.to_string()})
    }

    const NOW: u64 = 1_796_390_378_004;
    const SESSION: &str = "91d97d5d-0000-0000-0000-000000000000";

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = crate::testtmp::path(format!("ah-promptorigin-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup of a scratch directory
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The stored body of a message typed by `by`; `None`: no typed-by mark (the live shape of an `orca agent send`).
    fn body(by: Option<&str>) -> String {
        match by {
            Some(by) => serde_json::json!({"kind": "message", "role": "user", "blocks": [], "typedBy": {"by": by}}).to_string(),
            None => serde_json::json!({"kind": "message", "role": "user", "blocks": []}).to_string(),
        }
    }

    /// [`store_by`] with a person's typed-by mark on every admitted row, as a typed turn has.
    fn store(dir: &std::path::Path, rows: &[(&str, u64, i64, i64)]) {
        let rows: Vec<_> = rows.iter().map(|(s, at, cur, personal)| (*s, *at, *cur, *personal, (*personal == 1).then_some("host"))).collect();
        store_by(dir, &rows);
    }

    /// A store with the live 1.4.299 columns the shipped query reads (the real table has many more).
    fn store_by(dir: &std::path::Path, rows: &[(&str, u64, i64, i64, Option<&str>)]) {
        let c = rusqlite::Connection::open(dir.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE journal_submission_attempts (session_id TEXT NOT NULL, current INTEGER NOT NULL, submitted_at INTEGER NOT NULL, admitted_personal INTEGER NOT NULL, admission_body_json TEXT, message_id TEXT, provider_item_id TEXT, codex_thread_id TEXT, codex_turn_id TEXT);")
            .unwrap();
        for (s, at, cur, personal, by) in rows {
            c.execute(
                "INSERT INTO journal_submission_attempts VALUES (?1, ?2, ?3, ?4, ?5, ?3, NULL, NULL, NULL)",
                rusqlite::params![s, cur, *at as i64, personal, body(*by)],
            )
            .unwrap();
        }
    }

    fn at(dir: &std::path::Path, now: u64) -> Verdict {
        verdict_for(true, Some(SESSION), dir.to_str(), &submission(NOW - 30), now)
    }

    #[test]
    fn promptorigin_a_person_admitted_prompt_is_consent_and_an_agent_one_is_not() {
        crate::defaults::init().unwrap();
        let dir = scratch("verdicts");
        // the live shapes: typed = 1 a few ms before the hook, mail = 0; an older row and another chat's row never decide
        store(&dir, &[(SESSION, NOW - 31, 1, 0), (SESSION, NOW - 1_742, 1, 1), ("other", NOW - 5, 1, 1), (SESSION, NOW - 20, 0, 1), (SESSION, NOW - 10, 1, 1)]);
        let judge = |at| verdict_for(true, Some(SESSION), dir.to_str(), &submission(at), NOW);
        assert_eq!(judge(NOW - 31), Verdict::Agent);
        assert_eq!(judge(NOW - 1_742), Verdict::Person);
        assert_eq!(judge(NOW - 20), Verdict::Agent);
        assert_eq!(judge(NOW - 5), Verdict::Agent);
        assert_eq!(judge(NOW - 10), Verdict::Person);
        assert!(counted(verdict_for(true, Some(SESSION), dir.to_str(), &Value::Null, NOW)));
    }

    #[test]
    fn promptorigin_ambiguous_submission_never_grants_consent() {
        crate::defaults::init().unwrap();
        let dir = scratch("ambiguous");
        store(&dir, &[(SESSION, NOW - 30, 1, 1), (SESSION, NOW - 30, 1, 0)]);
        assert_eq!(at(&dir, NOW), Verdict::Agent);
        // An older agent submission sharing a provider turn must still make that turn ambiguous.
        let c = rusqlite::Connection::open(dir.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute("UPDATE journal_submission_attempts SET codex_thread_id = 't', codex_turn_id = 'shared'", []).unwrap();
        c.execute("UPDATE journal_submission_attempts SET submitted_at = 0, message_id = 'agent' WHERE admitted_personal = 0", []).unwrap();
        let payload = serde_json::json!({"session_id":"t", "turn_id":"shared"});
        assert_eq!(verdict_for(true, Some(SESSION), dir.to_str(), &payload, NOW), Verdict::Agent);
        assert_eq!(at(&dir, NOW), Verdict::Person);
    }

    #[test]
    fn promptorigin_an_agent_send_admitted_like_a_typed_turn_is_not_consent() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        // #1450, the live 1.4.299 shapes: every row below is admitted_personal = 1; only the typed-by mark differs
        let dir = scratch("typedby");
        let rows = [("sent", None), ("cli", Some("agent")), ("desk", Some("host")), ("phone", Some("device")), ("new-kind", Some("someone"))];
        store_by(&dir, &rows.map(|(s, by)| (s, NOW - 30, 1, 1, by)));
        let of = |s: &str| verdict_for(true, Some(s), dir.to_str(), &submission(NOW - 30), NOW);
        assert_eq!(of("sent"), Verdict::Agent, "`orca agent send`: admitted, no typed-by mark");
        assert_eq!(of("cli"), Verdict::Agent, "marked as the command line's");
        assert_eq!(of("new-kind"), Verdict::Agent, "a mark that is neither host nor device is not the owner's keyboard");
        assert_eq!(of("desk"), Verdict::Person);
        assert_eq!(of("phone"), Verdict::Person);
        // an Orca that stamps no message at all: nothing says a person typed it, so it is not consent
        let old = scratch("unstamped");
        store_by(&old, &[(SESSION, NOW - 30, 1, 1, None), ("other", NOW - 60, 1, 1, None)]);
        assert_eq!(at(&old, NOW), Verdict::Agent);
        for d in [dir, old] {
            crate::discard::harmless(std::fs::remove_dir_all(d)); // keep: cleanup of a scratch directory
        }
    }

    #[test]
    fn promptorigin_an_unanswerable_store_is_not_consent_and_counts_why() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        let unverified = |why: &str| crate::metrics::bumped_on_this_thread(defaults::text("owner_force.origin_db_metric"), &[("reason", defaults::text(why))]);
        // no store at all
        let missing = scratch("missing");
        assert_eq!(at(&missing, NOW), Verdict::Unverified("owner_force.origin_db_why_missing"));
        assert!(counted(at(&missing, NOW)));
        assert_eq!(unverified("owner_force.origin_db_why_missing"), 1);
        assert!(!missing.join(defaults::text("owner_force.origin_db_file")).exists(), "a read-only probe never creates the store");
        // a changed schema: the column the query reads is gone
        let changed = scratch("schema");
        let c = rusqlite::Connection::open(changed.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("CREATE TABLE journal_submission_attempts (session_id TEXT, submitted_at INTEGER, personal_v2 INTEGER);").unwrap();
        drop(c);
        assert_eq!(at(&changed, NOW), Verdict::Unverified("owner_force.origin_db_why_query"));
        assert!(counted(at(&changed, NOW)));
        assert_eq!(unverified("owner_force.origin_db_why_query"), 1);
        // no row in the window (the agent row is older than the window)
        let old = scratch("old");
        store(&old, &[(SESSION, NOW - defaults::num("owner_force.origin_db_window_ms") - 1, 1, 0)]);
        assert_eq!(
            verdict_for(true, Some(SESSION), old.to_str(), &submission(NOW - defaults::num("owner_force.origin_db_window_ms") - 1), NOW),
            Verdict::Agent
        );
        // an admitted value that is not a person's
        let odd = scratch("odd");
        store(&odd, &[(SESSION, NOW - 30, 1, 7)]);
        assert_eq!(at(&odd, NOW), Verdict::Agent);
        // an Orca session with no data directory named
        assert!(counted(verdict_for(true, Some(SESSION), None, &submission(NOW), NOW)));
        assert_eq!(unverified("owner_force.origin_db_why_no_dir"), 1);
        for d in [missing, changed, old, odd] {
            crate::discard::harmless(std::fs::remove_dir_all(d)); // keep: cleanup of a scratch directory
        }
    }

    #[test]
    fn promptorigin_a_null_admitted_personal_is_not_consent() {
        crate::defaults::init().unwrap();
        let dir = scratch("null");
        let c = rusqlite::Connection::open(dir.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("CREATE TABLE journal_submission_attempts (session_id TEXT, current INTEGER, submitted_at INTEGER, admitted_personal INTEGER, admission_body_json TEXT, message_id TEXT, provider_item_id TEXT, codex_thread_id TEXT, codex_turn_id TEXT);")
            .unwrap();
        c.execute(
            "INSERT INTO journal_submission_attempts VALUES (?1, 1, ?2, NULL, NULL, ?2, NULL, NULL, NULL)",
            rusqlite::params![SESSION, (NOW - 30) as i64],
        )
        .unwrap();
        drop(c);
        assert_eq!(at(&dir, NOW), Verdict::Agent);
        crate::discard::harmless(std::fs::remove_dir_all(dir)); // keep: cleanup of a scratch directory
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
        store(&dir, &[(SESSION, NOW - 3, 1, 0)]);
        assert_eq!(verdict_for(false, Some(SESSION), dir.to_str(), &submission(NOW - 30), NOW), Verdict::NotApplicable, "the switch off reads nothing");
        assert_eq!(at(&dir, NOW), Verdict::Agent);
        crate::discard::harmless(std::fs::remove_dir_all(dir)); // keep: cleanup of a scratch directory
        let any = ["no_dir", "missing", "open", "query", "no_row", "value"]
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
