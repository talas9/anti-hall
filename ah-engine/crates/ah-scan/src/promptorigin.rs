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

/// Read the store at `db` for `session`: the submissions of that chat in the window ending at `now_ms` whose stored text equals the
/// prompt text of the hook (`owner_force.origin_db_ids`.text; surrounding whitespace aside). The Orca store has no id the hook also
/// carries (a transcript row's uuid is written to it after the hook ran), so the text is the join. Consent only when at least one
/// row matches and EVERY matching row is a person's: an agent's message with the same text in the window refuses.
pub fn query(db: &std::path::Path, session: &str, payload: &Value, now_ms: u64) -> Verdict {
    use rusqlite::{Connection, OpenFlags};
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
    let Some(prompt) = payload.get(fields.str_field("text")).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()) else {
        return Verdict::Unverified("owner_force.origin_db_why_no_row");
    };
    let rows: Result<Vec<(String, Option<i64>)>, _> = conn.prepare(defaults::text("owner_force.origin_db_query")).and_then(|mut q| {
        q.query_map(rusqlite::params![session, from, to], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<i64>>(1)?)))
            .and_then(|m| m.collect())
    });
    let Ok(rows) = rows else {
        return Verdict::Unverified("owner_force.origin_db_why_query");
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
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE journal_submission_attempts (session_id TEXT NOT NULL, current INTEGER NOT NULL, submitted_at INTEGER NOT NULL, admitted_personal INTEGER NOT NULL, admission_body_json TEXT, provider_item_id TEXT);")
            .unwrap();
        for (s, at, cur, personal, by, text, item) in rows {
            c.execute(
                "INSERT INTO journal_submission_attempts VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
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
