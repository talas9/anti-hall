//! `ah-engine account-usage run`: the scheduled job `account_usage` that keeps one usage snapshot file current from the host's own figure
//! (the harness op `account_usage.op`, which lists the managed accounts with their rate limits). The usage readers (`usage` in
//! logic/lib/73-state.js) use that file when the statusline and cache snapshots are stale or missing, and the weekly stop reads it too.
//!
//! This file names no host and holds no decision value: the op, its command line and its timeout are in the harness file, the field
//! names, the word that means "ok", the output names and the file in `engine/defaults/account_usage.toml`. The op runs through the
//! harness seam as a read-only lookup on the known-location CLI (never an override variable, a saved path or the path an agent can
//! set), killed with its process group at its timeout. The snapshot is written only for a complete, numeric reading the host itself
//! calls ok; anything else (a missing or failing program, a timeout, odd JSON, a status that is not ok, an error, a non-numeric or
//! out-of-range value) is "unknown" and writes nothing, and an earlier file is left to age into stale by itself, never deleted and
//! never rewritten with a fresher stamp. The snapshot's timestamp is the host's own `updatedAt`, not the time of this run, so an old
//! figure can never look fresh.
use crate::clidata::Parsed;
use crate::defaults;
use crate::harness::{load, op, safety::Table, scriptop::ScriptRunner, tele::FileSink};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Instant;

/// The verb's handler.
pub fn run_cmd(p: &Parsed) -> i32 {
    let sub = p.rest.iter().find(|a| !a.starts_with("--")).map_or("", String::as_str);
    if sub != defaults::text("account_usage.sub_run") {
        eprintln!("{}", defaults::text("account_usage.msg_usage"));
        return 64;
    }
    let started = Instant::now();
    let (code, answer) = sweep(None);
    crate::telemetry::emit::event(crate::telemetry::emit::command_run(&p.command, sub, code, started.elapsed().as_micros() as u64, 0));
    println!("{answer}");
    code
}

/// Normalize a host reset in epoch seconds, epoch milliseconds or ISO text.
pub fn reset_iso(value: &Value) -> Option<String> {
    let ms = if let Some(n) = value.as_f64() {
        if n < defaults::num("account_usage.epoch_ms_floor") as f64 { n * defaults::num("account_usage.ms_per_second") as f64 } else { n }
    } else {
        crate::isotime::iso_ms(value.as_str()?)?
    };
    (ms.is_finite() && ms > 0.0).then(|| crate::isotime::iso(ms as i64))
}

/// Keep a known reset across updates of the same profile, never across profiles or into a new window.
pub fn keep_reset(snap: &mut Value, old: &Value) {
    let id = defaults::text("account_usage.account_field");
    let reset = defaults::text("account_usage.out_resets_field");
    let Some(account) = snap.get(id).and_then(Value::as_str) else { return };
    if old.get(id).and_then(Value::as_str) != Some(account) {
        return;
    }
    let timestamp = |v: &Value| v.get("timestamp").and_then(Value::as_i64);
    if let (Some(prev), Some(next)) = (timestamp(old), timestamp(snap))
        && let Some(at) = old.get("data").and_then(|d| d.get(reset)).and_then(reset_iso)
        && prev > 0
        && prev <= next
        && crate::isotime::iso_ms(&at).is_some_and(|ms| ms >= next as f64)
        && let Some(data) = snap.get_mut("data").and_then(Value::as_object_mut)
        && !data.contains_key(reset)
    {
        data.insert(reset.to_owned(), json!(at));
    }
}

/// The snapshot `{timestamp, source, data}` a rate-limit record holds, or the reason there is none.
///
/// # Errors
/// The reason, a word from `account_usage.reason_*`, when the record is unknown.
pub fn snapshot_of(provider: &Value) -> Result<Value, &'static str> {
    if provider.get(defaults::text("account_usage.status_key")).and_then(Value::as_str) != Some(defaults::text("account_usage.status_ok")) {
        return Err(defaults::text("account_usage.reason_status"));
    }
    if provider.get(defaults::text("account_usage.error_key")).is_some_and(|e| !e.is_null()) {
        return Err(defaults::text("account_usage.reason_error"));
    }
    let window = provider.get(defaults::text("account_usage.window_key")).ok_or(defaults::text("account_usage.reason_missing"))?;
    let number = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|n| n.is_finite());
    let pct = number(window.get(defaults::text("account_usage.pct_key"))).ok_or(defaults::text("account_usage.reason_value"))?;
    let resets = window.get(defaults::text("account_usage.resets_key")).filter(|v| !v.is_null());
    let updated = number(provider.get(defaults::text("account_usage.updated_key"))).filter(|n| *n > 0.0).ok_or(defaults::text("account_usage.reason_value"))?;
    if updated > crate::checks::jsport::date::now_ms() || !(0.0..=defaults::num("account_usage.pct_max") as f64).contains(&pct) {
        return Err(defaults::text("account_usage.reason_value"));
    }
    let mut data = serde_json::Map::new();
    data.insert(defaults::text("account_usage.out_pct_field").into(), json!(pct));
    if let Some(at) = resets {
        data.insert(defaults::text("account_usage.out_resets_field").into(), json!(reset_iso(at).ok_or(defaults::text("account_usage.reason_value"))?));
    }
    let mut snap = json!({"timestamp": updated as i64, "source": defaults::text("account_usage.out_source"), "data": data});
    if let Some(id) = provider.pointer(defaults::text("account_usage.account_pointer")).and_then(Value::as_str)
        && !id.is_empty()
        && !id.contains(['@', '/'])
    {
        snap[defaults::text("account_usage.account_field")] = json!(id);
    }
    Ok(snap)
}

/// The rate-limit record of the first active harness that offers the op and answers it, or the reason there is none.
fn ask() -> Result<Value, &'static str> {
    let name = defaults::text("account_usage.op");
    let reg = load::current_readonly();
    let env = op::lookup_env().ok_or(defaults::text("account_usage.reason_run"))?;
    for h in reg.harnesses.iter().filter(|h| h.file.harness.active && h.file.ops.contains_key(name)) {
        if let Some(rows) = op::lookup_rows(h, &Table::current(), name, None, &ScriptRunner { env: &env }, &FileSink)
            && let [row] = rows.as_slice()
        {
            return Ok(row.clone());
        }
    }
    Err(defaults::text("account_usage.reason_run"))
}

/// One run: ask the host, write the snapshot when the answer is a whole reading. Returns (exit code, the JSON answer). `home` is the
/// home directory to write under (the process's own when `None`).
pub fn sweep(home: Option<PathBuf>) -> (i32, Value) {
    let unknown = |why: &str| (0, json!({"written": false, "reason": why}));
    let mut snap = match ask().and_then(|row| snapshot_of(&row)) {
        Ok(s) => s,
        Err(why) => return unknown(why),
    };
    let Some(home) = home.or_else(|| defaults::env_var("home").map(PathBuf::from)) else { return unknown(defaults::text("account_usage.reason_no_home")) };
    let path = home.join(defaults::text("ctxbudget.usage_host_file"));
    let old = std::fs::read_to_string(&path).ok();
    if let Some(previous) = old.as_deref().and_then(|s| serde_json::from_str(s).ok()) {
        keep_reset(&mut snap, &previous);
    }
    if snap.get("data").and_then(|data| data.get(defaults::text("account_usage.out_resets_field"))).is_none() {
        return unknown(defaults::text("account_usage.reason_missing"));
    }
    let body = snap.to_string();
    if old.as_ref() == Some(&body) {
        return (0, json!({"written": false, "reason": defaults::text("account_usage.reason_same")}));
    }
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        return (1, json!({"written": false, "reason": defaults::text("account_usage.reason_write")}));
    }
    match crate::atomic::write(&path, body.as_bytes()) {
        Ok(()) => (0, json!({"written": true, "timestamp": snap.get("timestamp")})),
        Err(_) => (1, json!({"written": false, "reason": defaults::text("account_usage.reason_write")})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(pct: &str, resets: &str, status: &str, error: &str) -> Value {
        serde_json::from_str(&format!(
            r#"{{"status":{status},"error":{error},"updatedAt":1797150455507,"weekly":{{"usedPercent":{pct},"resetsAt":{resets}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn a_whole_ok_reading_becomes_the_snapshot_stamped_with_the_hosts_own_update_time() {
        ah_core::defaults::init().unwrap();
        let s = snapshot_of(&record("57", "1797404400351", r#""ok""#, "null")).unwrap();
        assert_eq!(s["timestamp"], 1_797_150_455_507_i64);
        assert_eq!(s["data"]["weeklyPercent"], 57.0);
        assert!(s["data"]["weeklyResetsAt"].as_str().unwrap().starts_with("2026-"));
    }

    #[test]
    fn every_odd_reading_is_unknown() {
        ah_core::defaults::init().unwrap();
        for r in [
            record("57", "1797404400351", r#""error""#, "null"),
            record("57", "1797404400351", r#""ok""#, r#""boom""#),
            record("null", "1797404400351", r#""ok""#, "null"),
            record(r#""57""#, "1797404400351", r#""ok""#, "null"),
            record("57", r#""bad reset""#, r#""ok""#, "null"),
            record("101", "1797404400351", r#""ok""#, "null"),
            record("-1", "1797404400351", r#""ok""#, "null"),
            json!({}),
            json!("text"),
        ] {
            assert!(snapshot_of(&r).is_err(), "{r}");
        }
    }
}
