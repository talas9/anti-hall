//! What the dispatcher teaches an agent that keeps hitting the same wall (owner 2026-10-24). Two steps, both run by
//! the dispatcher's `evaluate` and both configured in `session_switches.toml`:
//!
//! * [`annotate`]: a guard that blocks the same session again inside the repeat window appends, once, the guard's own allowed-forms
//!   text and, every time, a line saying how often it was blocked and to change approach. The repeat count is recorded with the
//!   block (`guard_blocks.repeat`) and counted per guard for `status --json` (`repeat_blocks`).
//! * [`upfront_notice`]: the up-front line about the session-wide switches (spawn stop, limit conserve, guard skips) rides on the
//!   first quiet answer of the event; the check that decides it is `engine/logic/switch-notice.js`.
use crate::defaults::{self, V};
use crate::procwatch::shared::{Settings, get_bool};
use crate::reqenv::RequestEnv;
use serde_json::Value;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};

/// What the learner remembers: when each (session, guard) pair was last blocked, which pairs were already shown the allowed forms,
/// how many repeats each guard had, and when each session's up-front check last ran.
#[derive(Default)]
struct Learner {
    seen: HashMap<(String, String), VecDeque<u64>>,
    hinted: HashSet<(String, String)>,
    repeats: BTreeMap<String, u64>,
    last_notice: HashMap<String, u64>,
}

fn learner() -> &'static Mutex<Learner> {
    static L: OnceLock<Mutex<Learner>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Learner::default()))
}

fn lock() -> std::sync::MutexGuard<'static, Learner> {
    learner().lock().unwrap_or_else(|p| p.into_inner())
}

thread_local! {
    /// The repeat count of the block this thread just annotated (0: not a repeat); the telemetry row of that block takes it.
    static LAST_REPEAT: Cell<u64> = const { Cell::new(0) };
}

/// The repeat count of the block just annotated on this thread, and forget it.
pub fn take_repeat() -> u64 {
    LAST_REPEAT.with(|c| c.replace(0))
}

/// Repeated blocks by guard since this daemon started.
pub fn repeat_blocks() -> BTreeMap<String, u64> {
    lock().repeats.clone()
}

fn session_of(p: &Value) -> String {
    crate::telemetry::Who::of(p).session
}

/// Joins a check name and the cause of one of its blocks in the key of `Learner::seen`.
const CAUSE_SEP: char = '\u{1f}';

/// The cause of a block of a guard listed in `repeat.by_cause` (one guard, several unrelated reasons): the headline up to
/// `repeat.cause_end`, digits taken out so a changed count is the same cause.
fn cause_of(code: Option<i32>, out: &str, err: &str) -> String {
    let reason = if code == Some(2) {
        err.to_string()
    } else {
        serde_json::from_str::<Value>(out.trim()).ok().and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_string)).unwrap_or_default()
    };
    let line = reason.lines().next().unwrap_or("");
    line.split(defaults::text("repeat.cause_end")).next().unwrap_or("").chars().filter(|c| !c.is_ascii_digit()).collect()
}

/// Add the learner's lines to the answer of `check` (exit `code`, stdout `out`, stderr `err`) when `blocked` says it is a block.
/// Anything that is not a block, or is the first block of its guard in the window, is left as it is. The caller (the dispatcher)
/// decides `blocked`, because the rule for a JSON block lives in a higher layer.
pub fn annotate(env: &RequestEnv, p: &Value, check: &str, blocked: bool, code: Option<i32>, out: &mut String, err: &mut String) {
    LAST_REPEAT.with(|c| c.set(0));
    if !blocked {
        return;
    }
    let session = session_of(p);
    if session.is_empty() || !get_bool(&Settings::from_env(env), defaults::raw("repeat.setting")) {
        return;
    }
    let guard = defaults::raw("repeat.guard_names").get(check).and_then(V::as_str).unwrap_or(check);
    let overrides = defaults::raw("repeat.overrides").get(guard).or_else(|| defaults::raw("repeat.overrides").get(check));
    let per_guard = |key: &str, fallback: &str| {
        overrides.and_then(|v| v.get(key)).and_then(V::as_integer).filter(|n| *n > 0).map(|n| n as u64).unwrap_or_else(|| defaults::num(fallback))
    };
    let minutes = per_guard("window_min", "repeat.window_min").max(1);
    let (window_ms, min) = (
        minutes.saturating_mul(defaults::num("repeat.ms_per_minute")),
        per_guard("min_blocks", "repeat.min_blocks").max(defaults::num("repeat.min_blocks_floor")),
    );
    let now = crate::health::now_ms();
    let by_cause = defaults::list("repeat.by_cause").contains(&check);
    let counted = if by_cause { format!("{check}{CAUSE_SEP}{}", cause_of(code, out, err)) } else { check.to_string() };
    let key = (session.clone(), counted);
    let (n, first) = {
        let mut l = lock();
        let q = l.seen.entry(key.clone()).or_default();
        q.push_back(now);
        while q.front().is_some_and(|t| now.saturating_sub(*t) > window_ms) {
            q.pop_front();
        }
        let n = q.len() as u64;
        if l.seen.len() as u64 > defaults::num("repeat.max_keys") {
            let oldest = l.seen.iter().filter(|(k, _)| **k != key).min_by_key(|(_, q)| q.back().copied().unwrap_or(0)).map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                l.seen.remove(&k);
                l.hinted.remove(&(k.0, k.1.split(CAUSE_SEP).next().unwrap_or("").to_string()));
            }
        }
        if n < min {
            return;
        }
        *l.repeats.entry(check.to_string()).or_insert(0) += 1;
        (n, l.hinted.insert((session, check.to_string())))
    };
    LAST_REPEAT.with(|c| c.set(n));
    let mut add = Vec::new();
    if first
        && let Some(forms) = defaults::raw("repeat.allowed_keys").get(guard).or_else(|| defaults::raw("repeat.allowed_keys").get(check)).and_then(V::as_str)
    {
        add.push(defaults::render("repeat.msg_allowed", &[("forms", &defaults::text(forms))]));
    }
    add.push(defaults::render("repeat.msg_changed", &[("n", &n), ("minutes", &minutes)]));
    let add = add.join("\n");
    if code == Some(2) {
        *err = format!("{}\n{add}\n", err.trim_end());
    } else if let Ok(Value::Object(mut o)) = serde_json::from_str::<Value>(out.trim())
        && let Some(Value::String(reason)) = o.get_mut("reason")
    {
        reason.push('\n');
        reason.push_str(&add);
        *out = format!("{}\n", Value::Object(o));
    }
}

/// Whether the up-front switch notice is due for this event: it is an event the notice rides on, the request has a session, the
/// switch is on and the session was not told within the minimum interval. A true answer marks the session as told now. The caller
/// has already found the quiet answer to put it on and that no block hides stdout (it would mark the line as told for nothing),
/// runs the check named by `upfront.check` and puts its line on that answer.
pub fn upfront_due(env: &RequestEnv, event: &str, p: &Value) -> bool {
    if !defaults::list("upfront.events").contains(&event) {
        return false;
    }
    // a subagent shares its parent's session id and is told nothing: it must not use up the parent's interval
    if defaults::list("coordinator_work.agent_markers").iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null())) {
        return false;
    }
    let session = session_of(p);
    if session.is_empty() || !get_bool(&Settings::from_env(env), defaults::raw("upfront.setting")) {
        return false;
    }
    let now = crate::health::now_ms();
    {
        let mut l = lock();
        let gap = defaults::num("upfront.min_interval_ms");
        if l.last_notice.get(&session).is_some_and(|t| now.saturating_sub(*t) < gap) {
            return false;
        }
        if l.last_notice.len() as u64 > defaults::num("repeat.max_keys") {
            l.last_notice.clear();
        }
        l.last_notice.insert(session, now);
    }
    true
}

#[cfg(test)]
mod cause_tests {
    use super::*;

    fn block(session: &str, check: &str, reason: &str) -> String {
        let env = RequestEnv::from_pairs([("HOME", "/nonexistent-learner-home")]);
        let mut out = serde_json::json!({"decision": "block", "reason": reason}).to_string();
        annotate(&env, &serde_json::json!({"session_id": session}), check, true, Some(0), &mut out, &mut String::new());
        out
    }

    #[test]
    fn a_guard_listed_by_cause_counts_each_cause_alone_and_any_other_guard_counts_all_its_blocks() {
        crate::defaults::init().unwrap();
        let again = defaults::render("repeat.msg_changed", &[("n", &2), ("minutes", &defaults::num("repeat.window_min"))]);
        let listed = "tasklist-guard";
        assert!(!block("cause-a", listed, "the resumed handover is not verified.\nx").contains(&again));
        assert!(!block("cause-a", listed, "5 files changed but no tasks tracked.\nx").contains(&again), "another cause");
        assert!(block("cause-a", listed, "9 files changed but no tasks tracked. Counted: a\nx").contains(&again), "the same cause again");
        assert!(!block("cause-b", "git", "first reason.").contains(&again));
        assert!(block("cause-b", "git", "second reason.").contains(&again));
    }
}
