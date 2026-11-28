//! `ah-engine telemetry [summary|events|rollup|actions|funnel]` (D78). `funnel [--by model,project] [--window 7d]` is the per-rule delivery funnel (`crate::funnel`). `actions [feature]` reports what the acting features did and got wrong (`actlog`).
//!
//! `summary` and `events` ask the running daemon (so they include what it has recorded but not flushed yet) and fall back to
//! reading the databases. `rollup` works on the database files directly, like `maintain`: it is idempotent, and SQLite's locks keep them apart from the daemon's own writes.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

use super::persist::TelDb;
use super::report;
use crate::discard::Logged;
use crate::{defaults, paths};
use serde_json::{Value, json};

/// Upward slot: send a control verb that answers with JSON, `None` with no daemon (filled by `init()`).
static TELEMETRY_CTL_JSON: std::sync::OnceLock<fn(&str) -> Option<Value>> = std::sync::OnceLock::new();

/// Fill [`TELEMETRY_CTL_JSON`] (called by `init()`; the first call wins).
pub fn install_ctl_json(f: fn(&str) -> Option<Value>) {
    crate::discard::harmless(TELEMETRY_CTL_JSON.set(f).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("TELEMETRY_CTL_JSON");
}

/// Ask the daemon (an empty slot reads as no daemon, so the command falls back to the files).
fn ctl_json(verb: &str) -> Option<Value> {
    match TELEMETRY_CTL_JSON.get() {
        Some(f) => f(verb),
        None => {
            crate::registry::missing_slot("TELEMETRY_CTL_JSON");
            None
        }
    }
}

/// A flag's value: the word after `--<name>` (empty when absent).
fn flag(rest: &[String], name: &str) -> String {
    let f = format!("--{name}");
    rest.iter().position(|a| *a == f).and_then(|i| rest.get(i + 1)).cloned().unwrap_or_default()
}

fn now_ms() -> u64 {
    crate::health::now_ms()
}

/// Open the databases for reading; `None` when no database exists yet.
pub(crate) fn open_existing() -> Option<TelDb> {
    let dir = paths::dir();
    if !dir.join(defaults::text("storage.hot_file")).exists() {
        return None;
    }
    crate::db::Db::open(&dir).ok_logged("tel_db_open").map(TelDb::new)
}

/// Open (creating if needed) the databases for a command that writes.
fn open_for_write() -> Result<TelDb, String> {
    let dir = paths::dir();
    crate::limits::ensure_private_dir(&dir).map_err(|e| e.to_string())?;
    crate::db::Db::open(&dir).map(TelDb::new).map_err(|e| e.to_string())
}

/// The advisory counters (advisor adherence, availability and every other advisory kind) as `status` shows them: the durable
/// journal plus this process's own table, so `telemetry summary` carries them whether or not a daemon answered.
fn advisory_counts() -> Value {
    crate::obs::counters::snapshot().get("advisory").cloned().unwrap_or_else(|| json!({}))
}

/// Run a telemetry subcommand (`rest` is everything after the command word, without `--json`). Returns the report and the
/// exit code.
pub fn run(rest: &[String]) -> (Value, i32) {
    let sub = rest.first().filter(|w| !w.starts_with("--")).map(String::as_str).unwrap_or("summary");
    let window = flag(rest, "window");
    if let Err(e) = report::check_window(&window) {
        return (json!({"error": e}), 64);
    }
    match sub {
        "summary" | "events" => {
            let (kind, limit) = (flag(rest, "kind"), flag(rest, "limit"));
            let mut verb = format!("telemetry {sub} window={}", window);
            if !kind.is_empty() {
                verb.push_str(&format!(" kind={kind}"));
            }
            if !limit.is_empty() {
                verb.push_str(&format!(" limit={limit}"));
            }
            if let Some(mut v) = ctl_json(&verb) {
                v["from"] = json!("daemon");
                if sub == "summary" {
                    v["advisory"] = advisory_counts();
                }
                return (v, 0);
            }
            let tel = open_existing();
            let days = report::window_days(&window);
            let mut v = if sub == "events" {
                report::events_json(tel.as_ref(), None, &kind, days, limit.parse().unwrap_or(defaults::num("telemetry.recent_default") as usize), now_ms())
            } else {
                report::summary_json(tel.as_ref(), None, days, now_ms())
            };
            if sub == "summary" {
                v["agent_cost"] = super::agent_cost();
                v["advisory"] = advisory_counts();
            }
            v["from"] = json!("files");
            v["running"] = json!(false);
            (v, 0)
        }
        "actions" => crate::actlog::run_cli(rest),
        verb if verb == defaults::text("delivery.report_verb") => {
            // the funnel counters live in the daemon's metrics (a window needs its stored snapshots): no daemon, no report
            let (by, since) = (flag(rest, "by"), Some(flag(rest, "since")).filter(|s| !s.is_empty()).unwrap_or_else(|| window.clone()));
            let mut ask = format!("telemetry {verb}");
            if !by.is_empty() {
                ask.push_str(&format!(" by={by}"));
            }
            if !since.is_empty() {
                ask.push_str(&format!(" window={since}"));
            }
            match ctl_json(&ask) {
                Some(v) => {
                    let code = if v.get("error").is_some() { 64 } else { 0 };
                    (v, code)
                }
                None => (json!({"error": defaults::text("delivery.report_no_daemon")}), 1),
            }
        }
        "rollup" => match open_for_write().and_then(|t| t.rollup(now_ms(), defaults::num("telemetry.retention_days")).map_err(|e| e.to_string())) {
            Ok(v) => (v, 0),
            Err(e) => (json!({"error": e}), 1),
        },
        other => (json!({"error": defaults::render("msg.cli_unknown", &[("command", &format!("telemetry {other}"))])}), 64),
    }
}
