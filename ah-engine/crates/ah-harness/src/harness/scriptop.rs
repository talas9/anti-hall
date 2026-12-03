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
use super::validate::placeholder;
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
/// most what is left of it (a probe's own, shorter bound still applies, scaled like the op's), and with the script's output cap.
struct Bounded<'a> {
    inner: &'a dyn Runner,
    started: Instant,
    budget: Duration,
    out_cap: u64,
    scale: u64,
}

impl Bounded<'_> {
    /// `spec` bounded to the time left after `elapsed` of the budget (`None`: none left, nothing may start). The op's own timeout is
    /// scaled like the budget (`script.exec_timeout_scale`), so a scaled run is never cut shorter than a direct `ah.exec` would be.
    fn bound_at(&self, spec: &RunSpec, elapsed: Duration) -> Option<RunSpec> {
        let left = self.budget.saturating_sub(elapsed);
        if left.is_zero() {
            return None;
        }
        let left_ms = (left.as_millis() as u64).max(1);
        let cap = if spec.cap_bytes == 0 { self.out_cap } else { spec.cap_bytes.min(self.out_cap) };
        Some(RunSpec { timeout_ms: spec.timeout_ms.saturating_mul(self.scale).min(left_ms), cap_bytes: cap, ..spec.clone() })
    }

    /// The call's one absolute deadline.
    fn deadline(&self) -> Instant {
        self.started + self.budget
    }

    fn bound(&self, spec: &RunSpec) -> Option<RunSpec> {
        self.bound_at(spec, self.started.elapsed())
    }

    fn spent() -> RunResult {
        RunResult { timed_out: true, error: Some(defaults::text("harness.err_script_deadline").to_string()), ..RunResult::default() }
    }
}

impl Runner for Bounded<'_> {
    fn run(&self, spec: &RunSpec) -> RunResult {
        self.bound(spec).map_or_else(Self::spent, |s| self.inner.run_by(&s, self.deadline()))
    }
    fn run_env(&self, spec: &RunSpec, env: &EnvMap) -> RunResult {
        self.bound(spec).map_or_else(Self::spent, |s| self.inner.run_env_by(&s, env, self.deadline()))
    }
}

/// The deadline of a call in ms, before scaling: the least of the script's ask (`None`: none), `harness.script_timeout_max_ms` and
/// every `timeout_ms` the op chain names (a derived op runs its base). `Err` names a SQLite-backed op of the chain: it reads rows
/// with no deadline and no byte cap, so a script is refused it.
fn budget_ms(h: &super::load::Harness, op_name: &str, ask: Option<u64>, ceiling: u64) -> Result<u64, String> {
    let mut budget = ask.map_or(ceiling, |t| t.min(ceiling));
    let mut name = op_name.to_string();
    for _ in 0..=h.file.ops.len() {
        let Some(o) = h.file.ops.get(&name) else { break };
        if o.parse.as_ref().is_some_and(|p| p.format == Format::Sqlite) {
            return Err(name);
        }
        budget = o.timeout_ms.map_or(budget, |t| t.min(budget));
        match o.derive.as_ref().map(|d| d.op.clone()) {
            Some(next) => name = next,
            None => break,
        }
    }
    Ok(budget)
}

/// What the PATH search for a CLI found (the child gate's own search gives the same three answers, in the same order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathLookup {
    /// The first entry holding the name is a file this process may execute.
    Found(std::path::PathBuf),
    /// No entry holds the name at all (or there is no PATH): nothing to run, nothing to wait for.
    Absent,
    /// An entry holds the name but it cannot be run (a directory, a dangling link, a file without the execute bit), or an EMPTY or RELATIVE
    /// entry holds it: the CLI may be there but unusable, so the answer is unknown, never absence. Like Node's spawn the search stops at
    /// the first such entry: a runnable one after it never clears it.
    Unknown,
}

/// Search `path` (a `PATH` value) for `name`, entry by entry in order. An empty or RELATIVE entry (read against `cwd`, only to see whether
/// it holds the name) is never run: when it holds the name the answer is [`PathLookup::Unknown`] (fail closed), else it is skipped.
pub fn lookup_on_path(name: &str, path: &str, cwd: &std::path::Path) -> PathLookup {
    if path.is_empty() {
        return PathLookup::Absent;
    }
    for d in path.split(':') {
        let anchored = d.starts_with('/');
        let cand = if anchored { std::path::Path::new(d).join(name) } else { cwd.join(d).join(name) };
        if std::fs::symlink_metadata(&cand).is_err() {
            continue;
        }
        return if anchored && ah_core::proc::is_exec_file(&cand) { PathLookup::Found(cand) } else { PathLookup::Unknown };
    }
    PathLookup::Absent
}

/// The lookup for a request: its `PATH` variable (none: absent), relative entries read against the daemon's directory.
fn find_on_path(name: &str, env: &EnvMap) -> PathLookup {
    let Some(path) = env.get(defaults::text("devswarm_act.hc_guard_path_env")) else { return PathLookup::Absent };
    lookup_on_path(name, path, &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/")))
}

/// Whether the rows of a derived count are a real answer: the base op's `rows` path must resolve to an actual array in the host's
/// document (only an explicit empty array is zero; a missing path, `null` or another shape is no answer).
fn rows_are_an_array(h: &super::load::Harness, op_name: &str, raw: &str) -> bool {
    let mut name = op_name.to_string();
    let mut counted = false;
    for _ in 0..=h.file.ops.len() {
        let Some(o) = h.file.ops.get(&name) else { return true };
        match o.derive.as_ref() {
            Some(d) => {
                counted |= d.count_rows;
                name = d.op.clone();
            }
            None => {
                let Some(path) = o.parse.as_ref().and_then(|p| p.rows.as_deref()).filter(|_| counted) else { return true };
                let Ok(doc) = serde_json::from_str::<Value>(raw.trim()) else { return false };
                return path.split('|').any(|alt| {
                    let alt = alt.trim();
                    matches!(super::parse::at(&doc, alt.strip_suffix("[]").unwrap_or(alt)).first(), Some(Value::Array(_)))
                });
            }
        }
    }
    false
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
    fn run_by(&self, spec: &RunSpec, deadline: Instant) -> RunResult {
        super::runner::System::configured().run_script_by(deadline, spec, self.env)
    }
    fn run_env_by(&self, spec: &RunSpec, _env: &EnvMap, deadline: Instant) -> RunResult {
        super::runner::System::configured().run_script_by(deadline, spec, self.env)
    }
}

/// Whether the serving harness's declared op IS this probe: its argv is exactly `args` and its CLI is `program`. `args` must be
/// literals: an element shaped like a placeholder (`{x}`, `{x?}`) is rendered by the op (replaced, or dropped), so the op would run
/// a different command than the configured probe; such a probe keeps its own direct run. A script whose configured probe differs keeps its own direct run; static, no process.
pub fn op_runs(reg: &Registry, env: &EnvMap, op_name: &str, program: &str, args: &[String]) -> bool {
    detect::for_request_static(reg, env).name.and_then(|n| reg.get(&n)).is_some_and(|h| h.file.harness.bin.name == program && h.file.ops.get(op_name).is_some_and(|o| o.derive.is_none() && o.argv == args && !args.iter().any(|a| placeholder(a).is_some())))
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
    // `timeout_ms` rule, the same on both sides (`ah.harness.run` in 60-guards.js, `harnessRun`): ABSENT means the op's own bound; an
    // explicit 0, a negative or a non-finite ask means no time at all, so nothing starts
    if timeout_ms == Some(0) {
        return answer(true, defaults::text("harness.err_script_deadline").to_string());
    }
    let table = Table::current();
    // ONE deadline for the whole call, scaled like `ah.exec`'s; a SQLite-backed read bypasses the runner (no deadline, no byte cap)
    let budget = match budget_ms(h, op_name, timeout_ms, defaults::num("harness.script_timeout_max_ms")) {
        Ok(b) => b,
        Err(sql_op) => return answer(true, defaults::render("harness.err_script_sqlite", &[("op", &sql_op)])),
    };
    let scale = defaults::num("script.exec_timeout_scale").max(1);
    let bounded = Bounded {
        inner: runner,
        started: Instant::now(),
        budget: Duration::from_millis(budget.saturating_mul(scale)),
        out_cap: defaults::num("script.exec_output_max_bytes"),
        scale,
    };
    // every process this call starts answers to the one absolute deadline (`Bounded::deadline`), whatever its preparation costs
    // the CLI the script named: the first one the request PATH finds, handed to the seam as the harness's own override, so the
    // version check, the capability probe and the run all use that one executable
    let mut env = env.clone();
    if bin.is_some() {
        let Some(var) = h.file.harness.bin.env_override.clone() else { return answer(true, defaults::render("harness.err_script_bin", &[("op", &op_name), ("name", &h.name)])) };
        let found = match find_on_path(&h.file.harness.bin.name, &env) {
            PathLookup::Found(f) => f,
            // the PATH search is the one that establishes 'absent' for a script that named its CLI
            PathLookup::Absent => {
                return json!({"served": true, "ok": false, "rows": [], "error": defaults::render("harness.err_no_bin", &[("name", &h.file.harness.bin.name)]), "absent": true, "ran": false, "raw": "", "status": null, "truncated": false, "killed": false, "harness": null});
            }
            // an entry holds the name but nothing runnable was found first: an unknown answer (not absent, nothing ran)
            PathLookup::Unknown => return answer(true, defaults::render("harness.err_bin_unusable", &[("name", &h.file.harness.bin.name)])),
        };
        env.insert(var, found.display().to_string());
    }
    let env = &env;
    // a version-gated read needs a SUCCESSFUL version check of this executable: an unknown version is refused, never assumed
    let mut name = op_name.to_string();
    for _ in 0..=h.file.ops.len() {
        let Some(o) = h.file.ops.get(&name) else { break };
        // a hop marked unavailable is rejected by the run before it looks at its base: no version probe of anything behind it
        if o.unavailable {
            break;
        }
        // only an op the table admits for a script reaches a process, the version check included: a hop that is refused ends the chain
        // here (the run refuses it), so a gated base behind a refused parent is never probed
        if super::safety::admit(&table, h, &name, &Caller::Lookup).is_err() {
            break;
        }
        // no CLI is the op's own 'absent'; the executable is the one the run uses (same env, same resolver)
        if let Some(want) = o.min_version.as_deref().and_then(super::runner::parse_version)
            && let Some(bin_path) = detect::resolve_bin(&h.file, env)
        {
            let have = super::probe::probe(h, &bin_path, &bounded).and_then(|p| p.version);
            if !have.is_some_and(|v| super::runner::at_least(&v, &want)) {
                return answer(true, defaults::render("harness.err_script_version", &[("op", &name)]));
            }
        }
        match o.derive.as_ref().map(|d| d.op.clone()) {
            Some(next) => name = next,
            None => break,
        }
    }
    let req = Request { op: op_name, args, passthrough: Vec::new(), caller: Caller::Lookup, env, cwd: None, own_bin: false };
    let mut out = op::run(h, &table, &req, &bounded, sink);
    let truncated = out.capped || out.stderr_capped;
    // an answer cut short at the output cap, or rows that are not a real array, are no answer: normalized rows are never handed out first
    if out.ok && (truncated || !rows_are_an_array(h, op_name, &out.raw)) {
        out.detail = defaults::render("harness.err_script_incomplete", &[("op", &op_name)]);
        out.ok = false;
        out.rows.clear();
    }
    // only the no-CLI path of a declared op answers Unavailable with its argv rendered; a script that named its CLI has already had
    // the PATH search decide, so a later failure to start it is an unknown answer, never "absent"
    let absent = bin.is_none() && out.kind == Some(ErrorKind::Unavailable) && !out.argv.is_empty() && detect::resolve_bin(&h.file, env).is_none();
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
        "truncated": truncated,
        "killed": out.killed,
        "harness": h.name,
    })
}

#[cfg(test)]
mod tests;
