//! `ah-engine orca-usage run`: the scheduled job `orca_usage` that keeps one usage snapshot file current from Orca's own
//! figure (`orca account list --json`). The usage readers (`usage` in logic/lib/73-state.js) use that file when the
//! statusline and cache snapshots are stale or missing, and the weekly stop reads it too.
//!
//! This file holds no decision values: the program, its arguments, the JSON paths, the word that means "ok", the output
//! field names, the file and the timeout are all in `engine/defaults/orca_usage.toml`. The snapshot is written only for a
//! complete, numeric reading Orca itself calls ok; anything else (a missing or failing program, a timeout, odd JSON, a status
//! that is not ok, an error, a non-numeric or out-of-range value) is "unknown" and writes nothing, and an earlier file is
//! left to age into stale by itself, never deleted and never rewritten with a fresher stamp. The snapshot's timestamp is
//! Orca's own `updatedAt`, not the time of this run, so an old Orca figure can never look fresh.
use crate::clidata::Parsed;
use crate::defaults;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

/// The verb's handler.
pub fn run_cmd(p: &Parsed) -> i32 {
    let sub = p.rest.iter().find(|a| !a.starts_with("--")).map_or("", String::as_str);
    if sub != defaults::text("orca_usage.sub_run") {
        eprintln!("{}", defaults::text("orca_usage.msg_usage"));
        return 64;
    }
    let started = Instant::now();
    let (code, answer) = sweep(None);
    crate::telemetry::emit::event(crate::telemetry::emit::command_run(&p.command, sub, code, started.elapsed().as_micros() as u64, 0));
    println!("{answer}");
    code
}

/// The program to run: the variable of the daemon's own environment (the test seam), else the first known location that is
/// an executable file, else the bare name through the path.
fn program() -> String {
    if let Some(v) = defaults::env_var("orca_usage_bin").filter(|v| !v.is_empty()) {
        return v;
    }
    defaults::list("orca_usage.bin_locations").into_iter().find(|p| crate::proc::is_exec(p)).unwrap_or_else(|| defaults::text("orca_usage.bin_name")).to_string()
}

/// Follow `path` (object keys) from `v`.
fn at<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |cur, k| cur.get(*k))
}

/// The snapshot `{timestamp, source, data}` an Orca answer holds, or the reason there is none.
///
/// # Errors
/// The reason, a word from `orca_usage.reason_*`, when the answer is unknown.
pub fn snapshot_of(raw: &str) -> Result<Value, &'static str> {
    let doc: Value = serde_json::from_str(raw).map_err(|_| defaults::text("orca_usage.reason_json"))?;
    let provider_path = defaults::list("orca_usage.provider_path");
    let provider = at(&doc, &provider_path).ok_or(defaults::text("orca_usage.reason_missing"))?;
    if provider.get(defaults::text("orca_usage.status_key")).and_then(Value::as_str) != Some(defaults::text("orca_usage.status_ok")) {
        return Err(defaults::text("orca_usage.reason_status"));
    }
    if provider.get(defaults::text("orca_usage.error_key")).is_some_and(|e| !e.is_null()) {
        return Err(defaults::text("orca_usage.reason_error"));
    }
    let window = provider.get(defaults::text("orca_usage.window_key")).ok_or(defaults::text("orca_usage.reason_missing"))?;
    let number = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|n| n.is_finite());
    let pct = number(window.get(defaults::text("orca_usage.pct_key"))).ok_or(defaults::text("orca_usage.reason_value"))?;
    let resets = number(window.get(defaults::text("orca_usage.resets_key"))).filter(|n| *n > 0.0).ok_or(defaults::text("orca_usage.reason_value"))?;
    let updated = number(provider.get(defaults::text("orca_usage.updated_key"))).filter(|n| *n > 0.0).ok_or(defaults::text("orca_usage.reason_value"))?;
    if !(0.0..=defaults::num("orca_usage.pct_max") as f64).contains(&pct) {
        return Err(defaults::text("orca_usage.reason_value"));
    }
    let mut data = serde_json::Map::new();
    data.insert(defaults::text("orca_usage.out_pct_field").into(), json!(pct));
    data.insert(defaults::text("orca_usage.out_resets_field").into(), json!(crate::isotime::iso(resets as i64)));
    Ok(json!({"timestamp": updated as i64, "source": defaults::text("orca_usage.out_source"), "data": data}))
}

/// One run: ask Orca, write the snapshot when the answer is a whole reading. Returns (exit code, the JSON answer). `home` is
/// the home directory to write under (the process's own when `None`).
pub fn sweep(home: Option<PathBuf>) -> (i32, Value) {
    let unknown = |why: &str| (0, json!({"written": false, "reason": why}));
    let mut cmd = Command::new(program());
    cmd.args(defaults::list("orca_usage.argv"));
    let timeout = defaults::millis("orca_usage.timeout_ms");
    let ran = crate::proc::run_by_flagged(cmd, defaults::text("orca_usage.what"), Instant::now() + timeout, defaults::millis("script.exec_poll_ms"));
    let out = match ran {
        Ok(c) if !c.stdout_cut && c.output.status.success() => c.output,
        _ => return unknown(defaults::text("orca_usage.reason_run")),
    };
    let snap = match snapshot_of(&String::from_utf8_lossy(&out.stdout)) {
        Ok(s) => s,
        Err(why) => return unknown(why),
    };
    let Some(home) = home.or_else(|| defaults::env_var("home").map(PathBuf::from)) else { return unknown(defaults::text("orca_usage.reason_no_home")) };
    let path = home.join(defaults::text("ctxbudget.usage_orca_file"));
    let body = snap.to_string();
    if std::fs::read_to_string(&path).is_ok_and(|old| old == body) {
        return (0, json!({"written": false, "reason": defaults::text("orca_usage.reason_same")}));
    }
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        return (1, json!({"written": false, "reason": defaults::text("orca_usage.reason_write")}));
    }
    match crate::atomic::write(&path, body.as_bytes()) {
        Ok(()) => (0, json!({"written": true, "timestamp": snap["timestamp"]})),
        Err(_) => (1, json!({"written": false, "reason": defaults::text("orca_usage.reason_write")})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(pct: &str, resets: &str, status: &str, error: &str) -> String {
        format!(
            r#"{{"ok":true,"result":{{"rateLimits":{{"claude":{{"status":{status},"error":{error},"updatedAt":1797150455507,"weekly":{{"usedPercent":{pct},"resetsAt":{resets}}}}}}}}}}}"#
        )
    }

    #[test]
    fn a_whole_ok_reading_becomes_the_snapshot_stamped_with_orcas_own_update_time() {
        ah_core::defaults::init().unwrap();
        let s = snapshot_of(&answer("57", "1797404400351", r#""ok""#, "null")).unwrap();
        assert_eq!(s["timestamp"], 1_797_150_455_507_i64);
        assert_eq!(s["data"]["weeklyPercent"], 57.0);
        assert!(s["data"]["weeklyResetsAt"].as_str().unwrap().starts_with("2026-"));
    }

    #[test]
    fn every_odd_reading_is_unknown() {
        ah_core::defaults::init().unwrap();
        for raw in [
            answer("57", "1797404400351", r#""error""#, "null"),
            answer("57", "1797404400351", r#""ok""#, r#""boom""#),
            answer("null", "1797404400351", r#""ok""#, "null"),
            answer(r#""57""#, "1797404400351", r#""ok""#, "null"),
            answer("57", "null", r#""ok""#, "null"),
            answer("101", "1797404400351", r#""ok""#, "null"),
            answer("-1", "1797404400351", r#""ok""#, "null"),
            "not json".to_string(),
            "{}".to_string(),
        ] {
            assert!(snapshot_of(&raw).is_err(), "{raw}");
        }
    }
}
