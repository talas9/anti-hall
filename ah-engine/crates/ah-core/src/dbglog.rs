//! The debug log's write path and its counters (the core of `debug`): whether debug mode is on, one debug line, one
//! violated invariant. The mode switches, the macros and the watchdog samplers stay in `debug`; they reach this state through
//! `pub(crate)` statics so every layer can log without depending on the daemon layer.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this module is a deliberate keep, for these reasons:
// - a debug log that cannot be written is dropped: debug output never changes what the engine does
use crate::defaults;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Whether debug logging is switched on in this process.
pub static ON: AtomicBool = AtomicBool::new(false);
/// Number of debug lines written by this process.
pub static LINES: AtomicU64 = AtomicU64::new(0);
/// Number of debug-log violations recorded by this process.
pub static VIOLATIONS: AtomicU64 = AtomicU64::new(0);

/// Whether debug mode is on in this process now.
#[inline]
pub fn enabled() -> bool {
    ON.load(Relaxed)
}

/// Whether lines of `module` are written: the module list is empty, or has the name, or a prefix ending in a dot.
pub(crate) fn wanted(module: &str) -> bool {
    listed(&defaults::list("diagnostics.debug_modules"), module)
}

/// Whether `module` is listed: an empty list matches all, a name matches itself, an entry ending in / matches its prefix.
pub fn listed(list: &[&str], module: &str) -> bool {
    list.is_empty() || list.iter().any(|m| *m == module || (m.ends_with('/') && module.starts_with(m)))
}

fn write(module: &str, msg: &str, data: Value) {
    let path = crate::paths::dir().join(defaults::text("files.debug_log"));
    if let Some(dir) = path.parent() {
        crate::discard::harmless(std::fs::create_dir_all(dir)); // keep: a state dir that is not there yet must not swallow the first debug lines
    }
    if std::fs::metadata(&path).map(|m| m.len() > defaults::num("diagnostics.debug_log_max_bytes")).unwrap_or(false) {
        // keep: rotation that raced another writer leaves the log growing one more line, nothing is lost
        crate::discard::harmless(std::fs::rename(&path, path.with_extension("ndjson.1")));
    }
    let cur = std::thread::current();
    let rec = json!({"ts": crate::health::now_ms(), "pid": std::process::id(), "thread": cur.name().unwrap_or(""), "module": module, "msg": msg, "data": data});
    // the daemon and every hook client append to this file: one write call per line, so lines never interleave
    let line = format!("{rec}\n");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        crate::discard::harmless(std::io::Write::write_all(&mut f, line.as_bytes())); // keep: a lost debug line changes nothing
        LINES.fetch_add(1, Relaxed);
    }
}

/// Write one debug line (nothing when debug mode is off or the module is not listed).
pub fn log(module: &str, msg: &str) {
    log_data(module, msg, Value::Null);
}

/// Write one debug line with structured data.
pub fn log_data(module: &str, msg: &str, data: Value) {
    if enabled() && wanted(module) {
        write(module, msg, data);
    }
}

/// A violated invariant: counted, and written to the debug log whatever the module list says. Never panics.
pub fn violated(module: &str, what: &str) {
    VIOLATIONS.fetch_add(1, Relaxed);
    write(module, &defaults::render("msg.inv_violated", &[("what", &what)]), Value::Null);
}

/// `debug_log!(module, text)`: a debug line; `text` is a `String` expression (its wording is a shipped message, so it is built
/// with `defaults::render`) that is only evaluated in debug mode.
#[macro_export]
macro_rules! debug_log {
    ($module:expr, $text:expr) => {
        if $crate::dbglog::enabled() {
            $crate::dbglog::log($module, &$text);
        }
    };
}

/// `invariant!(module, cond, text)`: in debug mode, when `cond` is false, count and log a violation. Neither the condition nor
/// the `String` expression `text` is evaluated when debug mode is off.
#[macro_export]
macro_rules! invariant {
    ($module:expr, $cond:expr, $text:expr) => {
        if $crate::dbglog::enabled() && !($cond) {
            $crate::dbglog::violated($module, &$text);
        }
    };
}
