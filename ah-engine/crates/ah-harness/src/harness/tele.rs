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

/// The events file in the engine state directory.
pub struct FileSink;

impl Sink for FileSink {
    fn emit(&self, event: &Value) {
        let Some(path) = bootstrap::state_dir().map(|d| d.join(defaults::text("harness.events_file"))) else { return };
        if let Some(d) = path.parent() {
            crate::discard::harmless(std::fs::create_dir_all(d)); // keep: a lost event never changes the op's result
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            crate::discard::harmless(writeln!(f, "{event}")); // keep: as above
        }
    }
}

/// The events file under an explicit engine state directory (the caller's own: the action layer's, a request's).
pub struct DirSink(pub std::path::PathBuf);

impl Sink for DirSink {
    fn emit(&self, event: &Value) {
        let path = self.0.join(defaults::text("harness.events_file"));
        if let Some(d) = path.parent() {
            crate::discard::harmless(std::fs::create_dir_all(d)); // keep: a lost event never changes the op's result
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            crate::discard::harmless(writeln!(f, "{event}")); // keep: as above
        }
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
