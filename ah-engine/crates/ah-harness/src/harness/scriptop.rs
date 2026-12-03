//! `ah.harness.run` (#1106 B4): a check script runs one READ op of the serving harness through the same seam every other caller uses
//! ([`op::run`]: safety table, trust gate, rendering, deny-list, bounded runner, parsing). The script is an automatic caller with no
//! authority of its own: it runs as [`Caller::Lookup`], which reaches `read` ops only (a soft write, a destructive read and a delete
//! are refused by the table, never by this module) and is held while the harness file is edited and unreviewed. Nothing is
//! compiled in: the time ceiling and the output cap are config (`harness.script_timeout_max_ms`, `script.exec_output_max_bytes`).
use super::detect::{self, EnvMap};
use super::load::Registry;
use super::op::{self, Request};
use super::runner::{RunResult, RunSpec, Runner};
use super::safety::{Caller, Table};
use super::schema::{ErrorKind, Format};
use super::tele::Sink;
use crate::defaults;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use std::time::{Duration, Instant};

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

/// The one deadline of a script's op call: every process the call starts (the op, a derived base op, a capability probe) runs for at
/// most what is left of it, and with the script's output cap; the harness CLI the script named (`bin`) is the one that runs.
struct Bounded<'a> {
    inner: &'a dyn Runner,
    started: Instant,
    budget: Duration,
    out_cap: u64,
    bin: Option<String>,
}

impl Bounded<'_> {
    /// `spec` bounded to the time left (`None`: none left, nothing may start).
    fn bound(&self, spec: &RunSpec) -> Option<RunSpec> {
        let left = self.budget.saturating_sub(self.started.elapsed());
        if left.is_zero() {
            return None;
        }
        let left_ms = (left.as_millis() as u64).max(1);
        let cap = if spec.cap_bytes == 0 { self.out_cap } else { spec.cap_bytes.min(self.out_cap) };
        Some(RunSpec { timeout_ms: spec.timeout_ms.min(left_ms), cap_bytes: cap, bin: spec.bin.clone().or_else(|| self.bin.clone()), ..spec.clone() })
    }

    fn spent() -> RunResult {
        RunResult { timed_out: true, error: Some(defaults::text("harness.err_script_deadline").to_string()), ..RunResult::default() }
    }
}

impl Runner for Bounded<'_> {
    fn run(&self, spec: &RunSpec) -> RunResult {
        self.bound(spec).map_or_else(Self::spent, |s| self.inner.run(&s))
    }
    fn run_env(&self, spec: &RunSpec, env: &EnvMap) -> RunResult {
        self.bound(spec).map_or_else(Self::spent, |s| self.inner.run_env(&s, env))
    }
}

/// The runner a script's op runs on: [`super::runner::System::run_script`] with the request's environment as the child's whole one.
pub struct ScriptRunner<'a> {
    /// The request environment.
    pub env: &'a EnvMap,
}

impl Runner for ScriptRunner<'_> {
    fn run(&self, spec: &RunSpec) -> RunResult {
        super::runner::System::configured().run_script(spec, self.env)
    }
    fn run_env(&self, spec: &RunSpec, _env: &EnvMap) -> RunResult {
        super::runner::System::configured().run_script(spec, self.env)
    }
}

/// One script op call: the op, its arguments (a JSON object of text values), the script's own time bound and the CLI it chose.
#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    /// The uniform op.
    pub op: &'a str,
    /// The placeholder values, as a JSON object of text values.
    pub args: &'a str,
    /// The script's own bound in ms (`None`: the op's).
    pub timeout_ms: Option<u64>,
    /// The harness's declared CLI by name (`None`: the harness resolver's own choice).
    pub bin: Option<&'a str>,
}

/// Run `op_name` of the harness serving a call with `env`, on `runner` (the engine's own is [`ScriptRunner`]). `timeout_ms` is the
/// script's own bound (`None`: the op's). ONE deadline covers the whole call, derived ops and capability probes included: the
/// least of the script's ask, `harness.script_timeout_max_ms` and every `timeout_ms` the op chain names, times
/// `script.exec_timeout_scale` like `ah.exec`; each process runs for at most what is left. `bin` names the harness CLI to run by
/// its declared name, resolved through the request PATH exactly as a direct `ah.exec` of it would (a script that has already chosen
/// its CLI; any other name is refused).
///
/// Returns `{served, ok, rows, error, absent, ran, raw, status, truncated, killed, harness}`:
/// * `served` false: no harness serves the call (nothing ran; the script keeps its own fallback);
/// * `absent`: the harness CLI is not installed;
/// * `ran`: a host process ran to a clean end or was stopped at the deadline; `raw`, `status`, `truncated` (more output than the
///   cap) and `killed` (stopped at the deadline) describe it. A process whose output was not complete did not "run": no answer;
/// * `ok` false with `ran` false: refused before any process (the table, an untrusted file, a SQLite-backed op, a missing
///   placeholder such as Orca's mailbox), the CLI could not be started or its output was cut short: an unknown answer, never a zero.
pub fn run(reg: &Registry, env: &EnvMap, call: &Call<'_>, runner: &dyn Runner, sink: &dyn Sink) -> Value {
    let Call { op: op_name, args, timeout_ms, bin } = *call;
    let Some(h) = detect::for_request_static(reg, env).name.and_then(|n| reg.get(&n)) else { return answer(false, defaults::text("harness.err_script_none").to_string()) };
    let Some(args) = parse_args(args) else { return answer(true, defaults::render("harness.err_script_args", &[("op", &op_name)])) };
    if bin.is_some_and(|b| b != h.file.harness.bin.name) {
        return answer(true, defaults::render("harness.err_script_bin", &[("op", &op_name), ("name", &h.name)]));
    }
    let table = Table::current();
    // the op chain (a derived op runs its base): one deadline for all of it, bounded by every timeout the chain names; a SQLite-backed
    // read bypasses the runner (no deadline, no byte cap), so it is refused here
    let ceiling = defaults::num("harness.script_timeout_max_ms");
    let mut budget = timeout_ms.map_or(ceiling, |t| t.min(ceiling));
    let mut name = op_name.to_string();
    for _ in 0..=h.file.ops.len() {
        let Some(o) = h.file.ops.get(&name) else { break };
        if o.parse.as_ref().is_some_and(|p| p.format == Format::Sqlite) {
            return answer(true, defaults::render("harness.err_script_sqlite", &[("op", &name)]));
        }
        budget = o.timeout_ms.map_or(budget, |t| t.min(budget));
        match o.derive.as_ref().map(|d| d.op.clone()) {
            Some(next) => name = next,
            None => break,
        }
    }
    let scale = defaults::num("script.exec_timeout_scale").max(1);
    let bounded = Bounded {
        inner: runner,
        started: Instant::now(),
        budget: Duration::from_millis(budget.saturating_mul(scale)),
        out_cap: defaults::num("script.exec_output_max_bytes"),
        bin: bin.map(str::to_string),
    };
    let req = Request { op: op_name, args, passthrough: Vec::new(), caller: Caller::Lookup, env, cwd: None, own_bin: bin.is_some() };
    let out = op::run(h, &table, &req, &bounded, sink);
    // only the no-CLI path of a declared op answers Unavailable with its argv rendered
    let absent = out.kind == Some(ErrorKind::Unavailable) && !out.argv.is_empty() && detect::resolve_bin(&h.file, env).is_none();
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
        "harness": h.name,
    })
}

#[cfg(test)]
mod tests;
