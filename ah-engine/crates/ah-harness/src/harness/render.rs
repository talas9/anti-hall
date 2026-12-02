//! Rendering an op (plan §2.3): every placeholder fills ONE whole argv element, never a shell string. `{x}` needs a value;
//! `{x?}` without one is dropped together with the flag right before it (`--repo {repo?}` disappears as a pair). The checks run on
//! the RESOLVED value (the caller's, else the op's default): an empty one counts as absent, a non-scalar default is refused, and
//! one that starts with `-` is refused (it would read as a flag) unless the op lists the name in `allow_dash`. The body goes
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

/// The text of a scalar default (`None` for an array, a table or a date: never rendered as an element).
pub fn scalar(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(n) => Some(n.to_string()),
        toml::Value::Float(x) => Some(x.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Render `op` (named `name`) with `args` and the caller's `passthrough` tail.
pub fn render(table: &Table, name: &str, op: &Op, args: &BTreeMap<String, String>, passthrough: &[String]) -> Result<Rendered, (ErrorKind, String)> {
    let refuse = |key: &str, extra: &[(&str, &dyn std::fmt::Display)]| {
        let mut a: Vec<(&str, &dyn std::fmt::Display)> = vec![("op", &name)];
        a.extend_from_slice(extra);
        (ErrorKind::Refused, defaults::render(key, &a))
    };
    // the caller's value, else the op's default; an empty result counts as absent
    let value = |k: &str| -> Result<Option<String>, (ErrorKind, String)> {
        let v = match args.get(k).filter(|v| !v.is_empty()) {
            Some(v) => v.clone(),
            None => match op.defaults.get(k) {
                Some(d) => scalar(d).ok_or_else(|| refuse("harness.err_nonscalar", &[("name", &k)]))?,
                None => return Ok(None),
            },
        };
        Ok(Some(v).filter(|v| !v.is_empty()))
    };
    let mut argv: Vec<String> = Vec::with_capacity(op.argv.len() + passthrough.len());
    // whether the element just pushed was a literal flag (so an absent optional value drops it with itself)
    let mut last_flag = false;
    for e in &op.argv {
        let Some((k, optional)) = placeholder(e) else {
            last_flag = e.starts_with('-');
            argv.push(e.clone());
            continue;
        };
        match value(k)? {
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
    let stdin = op.body_via.map(|BodyVia::Stdin| args.get(defaults::text("harness.body_arg")).cloned().unwrap_or_default());
    let mut timeout_ms = op.timeout_ms.unwrap_or_else(|| defaults::num("harness.default_timeout_ms"));
    // a wait op: the host waits as long as its wait argument says, so the call may not be killed before that wait ends
    if let Some(w) = &op.wait
        && let Some(v) = value(&w.arg)?
    {
        let units: u64 = v.trim().parse().map_err(|_| refuse("harness.err_wait_value", &[("name", &w.arg), ("value", &v)]))?;
        let margin = w.margin_ms.unwrap_or_else(|| defaults::num("harness.wait_margin_ms"));
        timeout_ms = timeout_ms.max(units.saturating_mul(w.unit_ms).saturating_add(margin));
    }
    Ok(Rendered { argv, stdin, timeout_ms })
}

/// The inverse of [`render`] for a caller that already holds an argv (the DevSwarm action decisions): bind `argv` to `op`'s
/// template. A literal must match; `{x}` takes the next element; `{x?}` takes it when there is one; a literal flag followed by an
/// absent optional slot is skipped as a pair. What follows the template is the passthrough tail. `None` when `argv` does not fit.
/// The caller renders the bound values again and runs only what the harness rendered.
pub fn bind(op: &Op, argv: &[String]) -> Option<(BTreeMap<String, String>, Vec<String>)> {
    let (t, mut args, mut i, mut j) = (&op.argv, BTreeMap::new(), 0usize, 0usize);
    while let Some(e) = t.get(j) {
        match placeholder(e) {
            None if argv.get(i) == Some(e) => (i, j) = (i + 1, j + 1),
            None if e.starts_with('-') && t.get(j + 1).and_then(|n| placeholder(n)).is_some_and(|(_, opt)| opt) => j += 2,
            None => return None,
            Some((k, optional)) => match argv.get(i) {
                Some(v) => {
                    args.insert(k.to_string(), v.clone());
                    (i, j) = (i + 1, j + 1);
                }
                None if optional => j += 1,
                None => return None,
            },
        }
    }
    Some((args, argv.get(i..).unwrap_or_default().to_vec()))
}
