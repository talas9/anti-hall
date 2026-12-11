//! T-360: the record of the last failed automatic engine update (`<state>/<update_failure.file>`), shared with the thin client's
//! updater. One JSON object, written atomically by whoever owns the update lock at the time: the updater for its own runs, the install
//! routine for a detached hand-off. A successful install deletes it. Engine health reports it as one degraded reason whose kind is
//! always `update_failure.kind` (never a per-run id: the run, target and phase are in the details), with the record's own count and
//! first/last times as the bounded occurrence summary.
use crate::{defaults, paths};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// Where the record lives: the engine state directory (the updater's `env.dir`).
pub fn path() -> PathBuf {
    path_in(&paths::dir())
}

fn path_in(dir: &Path) -> PathBuf {
    dir.join(defaults::text("update_failure.file"))
}

/// The record, when there is one this build can read (same schema and kind); anything else is ignored, never an error.
pub fn read() -> Option<Value> {
    read_in(&paths::dir())
}

fn read_in(dir: &Path) -> Option<Value> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path_in(dir)).ok()?).ok()?;
    (v.is_object() && v["schema"].as_u64() == Some(defaults::num("update_failure.schema")) && v["kind"] == defaults::text("update_failure.kind")).then_some(v)
}

/// When the automatic update may try again (epoch seconds): `last_at + min(base * 2^(count-1), max)`, saturating.
pub fn next_try_at(last_at: u64, count: u64) -> u64 {
    let (base, max) = (defaults::num("update_failure.backoff_base_s"), defaults::num("update_failure.backoff_max_s"));
    let shift = u32::try_from(count.saturating_sub(1)).unwrap_or(u32::MAX);
    let wait = 2u64.checked_pow(shift).and_then(|m| base.checked_mul(m)).unwrap_or(u64::MAX).min(max);
    last_at.saturating_add(wait)
}

/// Record one more failure at `now` (epoch seconds) with `subject` (channel, target, running, phase, reason_code, detail, roots,
/// state, log): the count and the first time carry over from a readable earlier record. Returns what was written.
pub fn record(subject: &Map<String, Value>, now: u64) -> std::io::Result<Value> {
    record_in(&paths::dir(), subject, now)
}

fn record_in(dir: &Path, subject: &Map<String, Value>, now: u64) -> std::io::Result<Value> {
    let before = read_in(dir);
    let count = before.as_ref().and_then(|b| b["count"].as_u64()).unwrap_or(0).saturating_add(1);
    let first_at = before.as_ref().and_then(|b| b["first_at"].as_u64()).unwrap_or(now);
    let mut v = Value::Object(subject.clone());
    v["schema"] = json!(defaults::num("update_failure.schema"));
    v["kind"] = json!(defaults::text("update_failure.kind"));
    v["first_at"] = json!(first_at);
    v["last_at"] = json!(now);
    v["count"] = json!(count);
    v["next_try_at"] = json!(next_try_at(now, count));
    std::fs::create_dir_all(dir)?;
    crate::atomic::write(path_in(dir), v.to_string())?;
    Ok(v)
}

/// Forget the record after a successful install. `Ok(true)` when there was one.
pub fn clear() -> std::io::Result<bool> {
    clear_in(&paths::dir())
}

fn clear_in(dir: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path_in(dir)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Add the record, when there is one, to the health summary as one more degraded reason (group `health.group_update`).
pub fn add_reason(summary: &mut Value) {
    add_reason_from(summary, read());
}

fn add_reason_from(summary: &mut Value, rec: Option<Value>) {
    // a hold (`"hold": true`: the updater kept the pinned engine on purpose) is no failure: the record stays for the backoff only
    let Some(r) = rec.filter(|r| r["hold"] != true) else { return };
    let kind = defaults::text("update_failure.kind");
    let count = r["count"].as_u64().unwrap_or(1);
    let ms = |k: &str| r[k].as_u64().map(|s| s.saturating_mul(1000));
    let detail = defaults::render(
        "health.update_failed_detail",
        &[
            ("target", &r["target"].as_str().unwrap_or_default()),
            ("phase", &r["phase"].as_str().unwrap_or_default()),
            ("state", &r["state"].as_str().unwrap_or_default()),
            ("detail", &r["detail"].as_str().unwrap_or_default()),
        ],
    );
    let code = r["reason_code"].as_str().unwrap_or_default();
    let row = json!({"group": defaults::text("health.group_update"), "kind": kind, "code": code, "count": count, "first_ts": ms("first_at"), "last_ts": ms("last_at"), "detail": detail});
    let mut reasons = summary["reasons"].as_array().cloned().unwrap_or_default();
    reasons.push(row);
    let rendered = format!("{kind}:{code} x{count}");
    match summary["degraded_reason"].as_str() {
        Some(prev) => summary["degraded_reason"] = json!(format!("{prev} +{kind}")),
        None => summary["degraded_reason"] = json!(rendered),
    }
    summary["evidence"] = json!(summary["evidence"].as_u64().unwrap_or(0).saturating_add(count));
    summary["reasons"] = Value::Array(reasons);
    summary["degraded"] = json!(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject(target: &str) -> Map<String, Value> {
        json!({"channel": "release", "target": target, "running": "0.3.1", "phase": "routine", "reason_code": "routine_failed", "detail": "x", "roots": [], "state": "restored", "log": "l"})
            .as_object()
            .cloned()
            .unwrap()
    }

    /// The record is written, counted with a stable kind (no run id in it) and a doubling backoff, and cleared on success.
    #[test]
    fn a_failure_record_is_written_counted_and_cleared() {
        crate::defaults::init().unwrap();
        let dir = crate::testtmp::path(format!("ah-update-failure-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a leftover from an earlier run of this test
        let base = defaults::num("update_failure.backoff_base_s");
        let one = record_in(&dir, &subject("0.3.9"), 1000).unwrap();
        assert_eq!((one["count"].as_u64(), one["first_at"].as_u64(), one["next_try_at"].as_u64()), (Some(1), Some(1000), Some(1000 + base)));
        assert_eq!(one["kind"], defaults::text("update_failure.kind"));
        let two = record_in(&dir, &subject("0.3.9"), 2000).unwrap();
        assert_eq!((two["count"].as_u64(), two["first_at"].as_u64(), two["last_at"].as_u64()), (Some(2), Some(1000), Some(2000)));
        assert_eq!(two["next_try_at"].as_u64(), Some(2000 + (2 * base).min(defaults::num("update_failure.backoff_max_s"))));
        assert_eq!(read_in(&dir).unwrap()["count"], 2);
        assert!(clear_in(&dir).unwrap());
        assert!(read_in(&dir).is_none() && !clear_in(&dir).unwrap(), "cleared, and a second clear finds nothing");
        // an unreadable or foreign record is ignored, never an error
        std::fs::write(path_in(&dir), r#"{"schema": 999, "kind": "engine_update_failed"}"#).unwrap();
        assert!(read_in(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_backoff_saturates_at_the_maximum() {
        crate::defaults::init().unwrap();
        let max = defaults::num("update_failure.backoff_max_s");
        assert_eq!(next_try_at(10, 200), 10 + max);
        assert_eq!(next_try_at(u64::MAX, 3), u64::MAX);
    }

    /// Health shows the record as ONE reason under the stable kind, the subject in the detail, the count as the occurrences.
    #[test]
    fn health_raises_the_stable_kind_with_the_subject_in_the_details() {
        crate::defaults::init().unwrap();
        let mut s = json!({"degraded": false, "degraded_reason": null, "reasons": [], "evidence": 0});
        let mut rec = Value::Object(subject("0.3.9"));
        rec["count"] = json!(3);
        rec["first_at"] = json!(5);
        rec["last_at"] = json!(9);
        add_reason_from(&mut s, Some(rec));
        let row = &s["reasons"][0];
        assert_eq!(row["kind"], defaults::text("update_failure.kind"));
        assert_eq!((row["count"].as_u64(), row["first_ts"].as_u64(), row["last_ts"].as_u64()), (Some(3), Some(5000), Some(9000)));
        assert!(row["detail"].as_str().unwrap().contains("0.3.9"), "{row}");
        assert_eq!(s["degraded"], true);
        let mut none = json!({"degraded": false, "reasons": []});
        add_reason_from(&mut none, None);
        assert_eq!(none["degraded"], false);
        let mut held = Value::Object(subject("0.3.9"));
        held["hold"] = json!(true);
        add_reason_from(&mut none, Some(held));
        assert_eq!(none["degraded"], false, "a hold record is no failure");
    }
}
