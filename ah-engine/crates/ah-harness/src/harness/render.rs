//! Rendering an op (plan §2.3): every placeholder fills ONE whole argv element, never a shell string. `{x}` needs a value;
//! `{x?}` without one is dropped together with the flag right before it (`--repo {repo?}` disappears as a pair). A value that is
//! empty or starts with `-` is refused (it would read as a flag) unless the op lists the name in `allow_dash`. The body goes
//! through stdin. Passthrough arguments follow only where the engine's safety table allows them, minus the op's `strip` list,
//! and the deny-list is applied to the whole result.
use super::safety::{self, Table};
use super::schema::{BodyVia, Op};
use super::validate::placeholder;
use super::ErrorKind;
use crate::defaults;
use std::collections::BTreeMap;

/// A rendered op, ready to run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rendered {
    /// The argv after the binary.
    pub argv: Vec<String>,
    /// The stdin body.
    pub stdin: Option<String>,
    /// The timeout.
    pub timeout_ms: u64,
}

fn scalar(v: &toml::Value) -> String {
    match v {
        toml::Value::String(s) => s.clone(),
        toml::Value::Integer(n) => n.to_string(),
        toml::Value::Float(x) => x.to_string(),
        toml::Value::Boolean(b) => b.to_string(),
        _ => String::new(),
    }
}

/// Render `op` (named `name`) with `args` and the caller's `passthrough` tail.
pub fn render(table: &Table, name: &str, op: &Op, args: &BTreeMap<String, String>, passthrough: &[String]) -> Result<Rendered, (ErrorKind, String)> {
    let refuse = |key: &str, extra: &[(&str, &dyn std::fmt::Display)]| {
        let mut a: Vec<(&str, &dyn std::fmt::Display)> = vec![("op", &name)];
        a.extend_from_slice(extra);
        (ErrorKind::Refused, defaults::render(key, &a))
    };
    let value = |k: &str| -> Option<String> { args.get(k).cloned().filter(|v| !v.is_empty()).or_else(|| op.defaults.get(k).map(scalar)) };
    let mut argv: Vec<String> = Vec::with_capacity(op.argv.len() + passthrough.len());
    // whether the element just pushed was a literal flag (so an absent optional value drops it with itself)
    let mut last_flag = false;
    for e in &op.argv {
        let Some((k, optional)) = placeholder(e) else {
            last_flag = e.starts_with('-');
            argv.push(e.clone());
            continue;
        };
        match value(k) {
            Some(v) if v.starts_with('-') && !op.allow_dash.iter().any(|a| a == k) => return Err(refuse("harness.err_dash", &[("name", &k)])),
            Some(v) => argv.push(v),
            None if optional => {
                if last_flag {
                    argv.pop();
                }
            }
            None => return Err(refuse("harness.err_missing_arg", &[("name", &k)])),
        }
        last_flag = false;
    }
    if !passthrough.is_empty() {
        if !safety::passthrough_allowed(table, name) {
            return Err(refuse("harness.err_passthrough", &[]));
        }
        argv.extend(passthrough.iter().filter(|a| !op.strip.iter().any(|s| s == *a)).cloned());
    }
    if let Some(bad) = safety::denied(table, &argv) {
        return Err(refuse("harness.err_denied", &[("arg", &bad)]));
    }
    let stdin = match op.body_via {
        Some(BodyVia::Stdin) => Some(args.get(defaults::text("harness.body_arg")).cloned().unwrap_or_default()),
        None => None,
    };
    Ok(Rendered { argv, stdin, timeout_ms: op.timeout_ms.unwrap_or_else(|| defaults::num("harness.default_timeout_ms")) })
}
