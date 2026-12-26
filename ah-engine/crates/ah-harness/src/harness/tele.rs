//! One telemetry event per harness op (the acting-feature rule): harness, op, caller, outcome (`ok` or the error kind), held,
//! warnings, latency, the argv length and an action id, appended as one JSON line to `harness.events_file` in the engine state
//! directory. Behind a trait so tests capture events in memory.
use crate::{bootstrap, defaults};
use serde_json::Value;
use std::io::Write;
use std::sync::Mutex;

/// Where op events go.
pub trait Sink: Send + Sync {
    /// Record one event.
    fn emit(&self, event: &Value);
}

/// Append one event line to `path`, rotating it first once it passes the configured size.
fn append(path: &std::path::Path, event: &Value) {
    if ah_core::clidata::is_read_only() {
        return;
    }
    if let Some(d) = path.parent() {
        crate::discard::harmless(std::fs::create_dir_all(d)); // keep: a lost event never changes the op's result
    }
    ah_core::rotate::rotate_if_over(path, defaults::num("harness.events_max_bytes"), defaults::num("harness.events_keep"));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let line = format!("{event}\n");
        crate::discard::harmless(f.write_all(line.as_bytes())); // keep: as above
    }
}

/// The events file in the engine state directory.
pub struct FileSink;

impl Sink for FileSink {
    fn emit(&self, event: &Value) {
        let Some(path) = bootstrap::state_dir().map(|d| d.join(defaults::text("harness.events_file"))) else { return };
        append(&path, event);
    }
}

/// The events file, for a call whose arguments hold the owner's conversation: a failed program may repeat them, so the event says that it
/// failed (the outcome) and `harness.event_error_withheld` in place of the program's words.
pub struct WithheldSink;

fn withhold(event: &Value) -> Value {
    let mut event = event.clone();
    if let Some(error) = event.get_mut("error") {
        *error = Value::from(defaults::text("harness.event_error_withheld"));
    }
    event
}

impl Sink for WithheldSink {
    fn emit(&self, event: &Value) {
        FileSink.emit(&withhold(event));
    }
}

/// The events file under an explicit engine state directory (the caller's own: the action layer's, a request's).
pub struct DirSink(pub std::path::PathBuf);

impl Sink for DirSink {
    fn emit(&self, event: &Value) {
        let path = self.0.join(defaults::text("harness.events_file"));
        append(&path, event);
    }
}

/// Events kept in memory (tests).
#[derive(Default)]
pub struct MemSink(pub Mutex<Vec<Value>>);

impl Sink for MemSink {
    fn emit(&self, event: &Value) {
        if let Ok(mut g) = self.0.lock() {
            g.push(event.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_appends_preserve_every_json_record() {
        const WRITERS: usize = 8;
        const EVENTS: usize = 32;
        let dir = crate::testkit::TempDir::new("concurrent-harness-events");
        let path = dir.0.join("events.ndjson");
        let start = std::sync::Barrier::new(WRITERS);
        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    start.wait();
                    for seq in 0..EVENTS {
                        append(path, &serde_json::json!([writer, seq]));
                    }
                });
            }
        });
        let mut records: Vec<(usize, usize)> = std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        records.sort_unstable();
        assert_eq!(records, (0..WRITERS).flat_map(|w| (0..EVENTS).map(move |seq| (w, seq))).collect::<Vec<_>>());
    }

    #[test]
    fn dir_sink_rotates_and_stays_bounded() {
        let dir = crate::testtmp::path(format!("ah-tele-rot-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: scratch
        let sink = DirSink(dir.clone());
        let max = defaults::num("harness.events_max_bytes");
        let keep = defaults::num("harness.events_keep");
        let ev = serde_json::json!({"pad": "x".repeat(4096)});
        for _ in 0..(max / 4096) * (keep + 3) {
            sink.emit(&ev);
        }
        let f = dir.join(defaults::text("harness.events_file"));
        assert!(std::fs::metadata(&f).unwrap().len() <= max + 4200, "live file past the cap");
        for n in 1..=keep {
            assert!(std::path::PathBuf::from(format!("{}.{n}", f.display())).exists(), "generation {n} missing");
        }
        assert!(!std::path::PathBuf::from(format!("{}.{}", f.display(), keep + 1)).exists(), "more generations than configured");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: scratch
    }
}
