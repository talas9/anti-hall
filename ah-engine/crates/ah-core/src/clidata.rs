//! The command line's parsed form and the human rendering of JSON (the core of `cli`, which keeps the registry and
//! the handlers): every layer's command handlers take a [`Parsed`] without depending on the daemon layer.
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

static READ_ONLY: AtomicBool = AtomicBool::new(false);

/// Mark the current command read-only so its diagnostics and telemetry leave no state.
pub fn set_read_only() {
    READ_ONLY.store(true, Ordering::SeqCst);
}

/// Whether the current CLI process was marked read-only.
pub fn is_read_only() -> bool {
    READ_ONLY.load(Ordering::SeqCst)
}

/// A parsed command line: the command, whether `--json` was given, and the remaining arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    /// The command word (empty when none was given).
    pub command: String,
    /// `--json` was present anywhere.
    pub json: bool,
    /// Everything after the command except `--json`.
    pub rest: Vec<String>,
    /// Everything after the command exactly as typed, `--json` included and in place (the operator commands read their own flag grammar).
    pub raw: Vec<String>,
}

/// Render JSON as indented `key: value` lines for people.
pub fn human(v: &Value) -> String {
    fn walk(v: &Value, indent: usize, out: &mut String) {
        let pad = "  ".repeat(indent);
        match v {
            Value::Object(m) => {
                for (k, x) in m {
                    if x.is_object() || x.as_array().is_some_and(|a| a.iter().any(|y| y.is_object())) {
                        out.push_str(&format!("{pad}{k}:\n"));
                        walk(x, indent + 1, out);
                    } else {
                        out.push_str(&format!("{pad}{k}: {}\n", scalar(x)));
                    }
                }
            }
            Value::Array(a) => {
                for x in a {
                    if x.is_object() {
                        out.push_str(&format!("{pad}-\n"));
                        walk(x, indent + 1, out);
                    } else {
                        out.push_str(&format!("{pad}- {}\n", scalar(x)));
                    }
                }
            }
            other => out.push_str(&format!("{pad}{}\n", scalar(other))),
        }
    }
    fn scalar(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Array(a) => a.iter().map(scalar).collect::<Vec<_>>().join(", "),
            other => other.to_string(),
        }
    }
    let mut out = String::new();
    walk(v, 0, &mut out);
    out.trim_end().to_string()
}
