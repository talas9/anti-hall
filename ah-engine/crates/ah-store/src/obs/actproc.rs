//! The store half of the dashboard action verbs: the record of the engine-family processes under `<state>/procs/` ([`register`],
//! [`register_pid`]) and the audit every action leaves ([`finish`]: an action-log line and an `act` telemetry event). The `proc`
//! verb that acts on those records stays in `web::actions`; this part has no dependency above the store layer, so the agents
//! (which register their watchers and audit `agents send`) reach it without a back-edge.
use crate::clidata::Parsed;
use crate::telemetry::{emit, event::Outcome};
use crate::{actlog, defaults, health, paths, procid};
use serde_json::{Value, json};
use std::path::PathBuf;

/// `Err((refused, why))`: refused (nothing attempted) or failed.
pub type Done = Result<Value, (bool, String)>;

fn procs_dir() -> PathBuf {
    paths::dir().join(defaults::text("act.procs_dir"))
}

fn record_path(name: &str) -> PathBuf {
    procs_dir().join(format!("{}.json", actlog::token(name)))
}

/// Appends one action-process record (name, kind, pid, argv) to the store.
pub fn write_record(name: &str, kind: &str, pid: u32, argv: &[String]) {
    let rec = json!({"name": name, "kind": kind, "pid": pid, "start": procid::start(pid), "exe": procid::exe(pid).map(|p| p.display().to_string()), "argv": argv, "ts": health::now_ms()});
    crate::discard::logged("act_proc_record", std::fs::create_dir_all(procs_dir()));
    crate::discard::logged("act_proc_record", crate::atomic::write(record_path(name), rec.to_string()));
}

/// Record the running process as the engine-family process `name` (a watcher, the web server). `argv` starts it again (empty when it
/// can be stopped but not restarted from here). Records of processes that are gone and older than `act.proc_keep_ms` are swept first.
pub fn register(name: &str, kind: &str, argv: &[String]) {
    let (keep, now) = (defaults::num("act.proc_keep_ms"), health::now_ms());
    for rec in records() {
        if now.saturating_sub(rec["ts"].as_u64().unwrap_or(0)) > keep && !running(&rec) {
            crate::discard::logged("act_proc_sweep", std::fs::remove_file(record_path(rec["name"].as_str().unwrap_or(""))));
        }
    }
    write_record(name, kind, std::process::id(), argv);
}

/// Record the process `pid`, started by this one, as the engine-family process `name` (the web server, which cannot write its own
/// record: it is a separate binary). `argv` starts it again.
pub fn register_pid(name: &str, kind: &str, pid: u32, argv: &[String]) {
    write_record(name, kind, pid, argv);
}

/// Returns the action-process records written so far, as JSON values.
pub fn records() -> Vec<Value> {
    let mut v: Vec<Value> = std::fs::read_dir(procs_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str(&t).ok()))
        .collect();
    v.sort_by(|a, b| a["pid"].as_u64().cmp(&b["pid"].as_u64()));
    v
}

/// The recorded process is alive and is the same generation (start stamp and executable unchanged).
pub fn running(rec: &Value) -> bool {
    let Some(pid) = rec["pid"].as_u64().map(|p| p as u32) else { return false };
    let same_start = rec["start"].as_u64().is_some() && procid::start(pid) == rec["start"].as_u64();
    let same_exe = rec["exe"].as_str().is_some_and(|e| procid::exe(pid).is_some_and(|p| p.display().to_string() == e));
    health::pid_alive(pid) && same_start && same_exe
}

/// Audit one finished action (the action log and an `act` telemetry event), print it, and return the exit code.
pub fn finish(p: &Parsed, kind: &str, action: &str, target: &str, confirmed: bool, done: Done) -> i32 {
    audit(kind, action, target, confirmed, &done, 0);
    let body = match done {
        Ok(v) => json!({"ok": true, "result": v}),
        Err((refused, why)) => json!({"ok": false, "outcome": if refused { "refused" } else { "failed" }, "error": why}),
    };
    println!("{}", if p.json { body.to_string() } else { serde_json::to_string_pretty(&body).unwrap_or_default() });
    i32::from(body["ok"] != json!(true))
}

fn audit(kind: &str, action: &str, target: &str, confirmed: bool, done: &Done, ms: u64) {
    let (outcome, label, reason) = match done {
        Ok(_) => (Outcome::Allow, "ok", String::new()),
        Err((true, why)) => (Outcome::Block, "refused", why.clone()),
        Err((false, why)) => (Outcome::Error, "failed", why.clone()),
    };
    let (feature, act) = (defaults::text("act.feature"), actlog::token(&format!("{kind}-{action}")));
    emit::act(&emit::ActRec {
        feature,
        action: &act,
        outcome,
        latency_ms: ms,
        target: &actlog::token(target),
        inputs: "",
        reason: &actlog::token(&reason),
        action_id: "",
    });
    actlog::record(
        &paths::dir(),
        &actlog::Action { feature, action: &act, target, inputs: json!({"confirmed": confirmed}), outcome: label, reason: &reason, latency_ms: ms },
        health::now_ms(),
    );
}

