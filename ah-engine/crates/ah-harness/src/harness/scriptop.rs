//! `ah.harness.run` (#1106 B4): a check script runs one READ op of the serving harness through the same seam every other caller uses
//! ([`op::run`]: safety table, trust gate, rendering, deny-list, bounded runner, parsing). The script is an automatic caller with no
//! authority of its own: it runs as [`Caller::Lookup`], which reaches `read` ops only (a soft write, a destructive read and a delete
//! are refused by the table, never by this module) and is held while the harness file is edited and unreviewed. Nothing is
//! compiled in: the time ceiling and the output cap are config (`harness.script_timeout_max_ms`, `script.exec_output_max_bytes`).
use super::detect::{self, EnvMap};
use super::load::Registry;
use super::op::{self, Request};
use super::runner::Runner;
use super::safety::{Caller, Table};
use super::schema::ErrorKind;
use super::tele::Sink;
use crate::defaults;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn answer(served: bool, error: String) -> Value {
    json!({"served": served, "ok": false, "rows": [], "error": error, "absent": false, "ran": false, "raw": "", "status": null, "truncated": false, "killed": false, "harness": null})
}

/// The args object a script passed: string values only (a placeholder takes text).
fn parse_args(text: &str) -> Option<BTreeMap<String, String>> {
    match serde_json::from_str::<Value>(text).ok()? {
        Value::Object(m) => m.into_iter().map(|(k, v)| v.as_str().map(|s| (k, s.to_string()))).collect(),
        _ => None,
    }
}

/// Run `op_name` of the harness serving a call with `env`. `timeout_ms` is the script's own bound (`None`: the op's); the call
/// runs for the least of it, the op's own `timeout_ms` and the config ceiling, times `script.exec_timeout_scale` like `ah.exec`.
///
/// Returns `{served, ok, rows, error, absent, ran, raw, status, truncated, killed, harness}`:
/// * `served` false: no harness serves the call (nothing ran; the script keeps its own fallback);
/// * `absent`: the harness CLI is not installed;
/// * `ran`: a host process started; `raw`, `status`, `truncated` (more output than the cap) and `killed` (stopped at the timeout)
///   describe it, so a script that must keep a host's own reading of the output can apply it to `raw`;
/// * `ok` false with `ran` false: refused before any process (the table, an untrusted file, a missing placeholder such as Orca's
///   mailbox) or the host CLI could not be started: an unknown answer, never a zero.
pub fn run(reg: &Registry, env: &EnvMap, op_name: &str, args: &str, timeout_ms: Option<u64>, runner: &dyn Runner, sink: &dyn Sink) -> Value {
    let Some(h) = detect::for_request_static(reg, env).name.and_then(|n| reg.get(&n)) else { return answer(false, defaults::text("harness.err_script_none").to_string()) };
    let Some(args) = parse_args(args) else { return answer(true, defaults::render("harness.err_script_args", &[("op", &op_name)])) };
    let table = Table::current();
    // the op's own timeout is the cap the script can only lower, never raise; the ceiling bounds an op that names none
    let ceiling = defaults::num("harness.script_timeout_max_ms");
    let want = timeout_ms.map_or(ceiling, |t| t.min(ceiling));
    let (scale, out_cap) = (defaults::num("script.exec_timeout_scale").max(1), defaults::num("script.exec_output_max_bytes"));
    let mut live = h.clone();
    let mut name = op_name.to_string();
    for _ in 0..=live.file.ops.len() {
        let Some(o) = live.file.ops.get_mut(&name) else { break };
        o.timeout_ms = Some(o.timeout_ms.unwrap_or_else(|| defaults::num("harness.default_timeout_ms")).min(want).saturating_mul(scale));
        o.cap_bytes = Some(o.cap_bytes.filter(|c| *c > 0).map_or(out_cap, |c| c.min(out_cap)));
        match o.derive.as_ref().map(|d| d.op.clone()) {
            Some(next) => name = next,
            None => break,
        }
    }
    let req = Request { op: op_name, args, passthrough: Vec::new(), caller: Caller::Lookup, env, cwd: None, own_bin: false };
    let out = op::run(&live, &table, &req, runner, sink);
    // only the no-CLI path of a declared op answers Unavailable with its argv rendered
    let absent = out.kind == Some(ErrorKind::Unavailable) && !out.argv.is_empty() && detect::resolve_bin(&live.file, env).is_none();
    let ran = out.status.is_some() || out.signal.is_some() || out.killed;
    json!({
        "served": true,
        "ok": out.ok,
        "rows": out.rows,
        "error": if out.ok { String::new() } else { out.detail.clone() },
        "absent": absent,
        "ran": ran,
        "raw": out.raw,
        "status": out.status,
        "truncated": out.capped || out.stderr_capped,
        "killed": out.killed,
        "harness": live.name,
    })
}

#[cfg(test)]
mod tests;
