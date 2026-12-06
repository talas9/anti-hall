//! The bounded subprocess every DevSwarm action runs through, and the entry from the engine's lifecycle callers into the harness
//! seam. The runner moved to `ah-harness` (`harness::runner`, T-119 #1106) and is re-exported here so the existing callers keep
//! compiling. [`host_op`] runs one uniform op (`workspace.archive`, ...) of the harness that serves the call: the engine's safety
//! table and trust gate admit it, the harness file renders its argv (target slots, no dash values, deny-list), the caller's
//! runner runs it, and one telemetry event is written. The caller keeps its own capability gate in front (its refusal lines are
//! user-visible), so the op runs the runner's own configured binary ([`op::Request::own_bin`]).
use crate::defaults;
use crate::harness::detect::{self, EnvMap, Resolution};
use crate::harness::op::{self, Outcome};
pub use crate::harness::runner::*;
use crate::harness::safety::{self, Caller, Table};
use crate::harness::{ErrorKind, Harness, load, render, tele};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// The harness that serves a call with request environment `env`: the one `harness.active` names or detection finds; with `auto`
/// and nothing detected, `harness.fallback` (TODO(#1106): the per-project record of plan §5 replaces the fallback for daemon
/// duties). `Err` says why none does (`none`, a tie, or no file of that name).
pub fn harness_for(env: &EnvMap, state_dir: Option<&std::path::Path>) -> Result<Harness, String> {
    let reg = registry(state_dir);
    let auto = detect::resolve(&reg, env);
    let name = match auto {
        Resolution::Use(n) => n,
        Resolution::Tie(_, why) => return Err(defaults::render("harness.err_none", &[("why", &why)])),
        Resolution::None => {
            let chosen =
                env.get(defaults::text("harness.active_env")).map(String::as_str).filter(|v| !v.trim().is_empty()).unwrap_or(defaults::text("harness.active"));
            let fallback = defaults::text("harness.fallback");
            if chosen != defaults::text("harness.word_auto") || fallback.is_empty() {
                return Err(defaults::render("harness.err_none", &[("why", &chosen)]));
            }
            fallback.to_string()
        }
    };
    // a harness switched off by its own kill variable never serves, the fallback included (as detection and for_request read it)
    let killed = |h: &Harness| h.file.detect.kill_env.as_deref().is_some_and(|k| env.get(k).is_some_and(|v| !v.trim().is_empty()));
    reg.get(&name).filter(|h| h.file.harness.active && !killed(h)).cloned().ok_or_else(|| defaults::render("harness.err_none", &[("why", &name)]))
}

/// The harness files of the running plugin, their last-known-good copies kept under `state_dir` (the caller's own engine state, so a
/// call made for a request, or by a test with its own scratch state, never writes another engine's).
pub fn registry(state_dir: Option<&std::path::Path>) -> std::sync::Arc<crate::harness::Registry> {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(r) = TEST_REGISTRY.with(|c| c.borrow().clone()) {
        return r;
    }
    match defaults::root() {
        Some(root) => load::current_readonly_for(&root, state_dir.map(|d| d.join(crate::bootstrap::LKG_DIR)).as_deref()),
        None => std::sync::Arc::new(crate::harness::Registry::default()),
    }
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static TEST_REGISTRY: RefCell<Option<std::sync::Arc<crate::harness::Registry>>> = Default::default();
}

/// Run `f` with `reg` serving as this thread's harness registry (a test of a held or edited harness file: the shipped files are
/// always trusted, so the trust gate cannot otherwise be reached). Test builds only; the previous registry is restored after.
#[cfg(any(test, feature = "test-hooks"))]
pub fn with_registry<T>(reg: std::sync::Arc<crate::harness::Registry>, f: impl FnOnce() -> T) -> T {
    let prev = TEST_REGISTRY.with(|c| c.borrow_mut().replace(reg));
    let out = f();
    TEST_REGISTRY.with(|c| *c.borrow_mut() = prev);
    out
}

/// The engine state directory of a request: the explicit engine dir, else under the request environment's HOME.
pub fn state_dir_of(env: &EnvMap) -> Option<std::path::PathBuf> {
    crate::bootstrap::state_dir_for_home(env.get(crate::bootstrap::HOME_ENV).map(String::as_str))
}

/// One host call: the uniform op, its placeholder values, the caller's trailing arguments, who started it and where it runs.
#[derive(Debug, Clone)]
pub struct HostCall {
    /// The uniform op.
    pub op: String,
    /// Placeholder values.
    pub args: BTreeMap<String, String>,
    /// The caller's own trailing arguments (only where the safety table allows them).
    pub passthrough: Vec<String>,
    /// Who started it.
    pub caller: Caller,
    /// The working directory.
    pub cwd: Option<String>,
}

impl HostCall {
    /// The call that runs exactly `argv` as harness op `op`: `argv` is bound to the op's template (see [`render::bind`]), and the
    /// harness must render it back to the same argv, so the call can never run something else. `Err` says why not.
    pub fn bound(h: &Harness, op: &str, argv: &[String], caller: Caller, cwd: Option<String>) -> Result<HostCall, (ErrorKind, String)> {
        let unavailable = || (ErrorKind::Unavailable, defaults::render("harness.err_undeclared", &[("op", &op), ("name", &h.name)]));
        let decl = h.file.ops.get(op).filter(|d| d.derive.is_none() && !d.unavailable).ok_or_else(unavailable)?;
        let (args, passthrough) =
            render::bind(decl, argv).ok_or_else(|| (ErrorKind::Refused, defaults::render("harness.err_bind", &[("op", &op), ("argv", &argv.join(" "))])))?;
        let call = HostCall { op: op.to_string(), args, passthrough, caller, cwd };
        let rendered = call.admit(h)?;
        if rendered != argv {
            return Err((ErrorKind::Refused, defaults::render("harness.err_bind", &[("op", &op), ("argv", &argv.join(" "))])));
        }
        Ok(call)
    }

    /// Whether the call may run (safety table, trust gate) and the argv it would run, without running anything: callers that claim
    /// a ledger key check this first, so a refusal never leaves a claimed key behind.
    pub fn admit(&self, h: &Harness) -> Result<Vec<String>, (ErrorKind, String)> {
        let table = Table::current();
        safety::admit(&table, h, &self.op, &self.caller)?;
        let decl = h
            .file
            .ops
            .get(&self.op)
            .ok_or_else(|| (ErrorKind::Unavailable, defaults::render("harness.err_undeclared", &[("op", &self.op), ("name", &h.name)])))?;
        render::render(&table, &self.op, decl, &self.args, &self.passthrough).map(|r| r.argv)
    }
}

/// Run `call` against harness `h` with `runner` (its own configured binary), writing one telemetry event to `sink`.
pub fn host_op(h: &Harness, env: &EnvMap, call: &HostCall, runner: &dyn Runner, sink: &dyn tele::Sink) -> Outcome {
    let req = op::Request {
        op: &call.op,
        args: call.args.clone(),
        passthrough: call.passthrough.clone(),
        caller: call.caller.clone(),
        env,
        cwd: call.cwd.clone(),
        own_bin: true,
        known_bin_only: false,
    };
    op::run(h, &Table::current(), &req, runner, sink)
}

/// The admission of an argv the ENGINE built (the poke template `devswarm_act.argv_poke`, not a harness op yet): the safety table
/// row of `op` for `caller` (and its trust gate) and the deny-list on the whole argv. Orca declares `workspace.poke` with a
/// read-only session lookup. The engine poke template remains empty until the owner-consent delivery issue is resolved.
pub fn admit_engine_argv(env: &EnvMap, state_dir: Option<&std::path::Path>, op: &str, argv: &[String], caller: &Caller) -> Result<(), String> {
    let h = harness_for(env, state_dir)?;
    let table = Table::current();
    safety::admit(&table, &h, op, caller).map_err(|(_, why)| why)?;
    match safety::denied(&table, argv) {
        Some(bad) => Err(defaults::render("harness.err_denied", &[("op", &op), ("arg", &bad)])),
        None => Ok(()),
    }
}

/// The op `devswarm_act.host_ops` names for `key` (a hivecontrol verb, or the poke kind).
pub fn op_for(key: &str) -> Option<&'static str> {
    Some(defaults::raw("devswarm_act.host_ops").str_field(key)).filter(|o| !o.is_empty())
}

/// A runner that keeps the last raw result of the runner it wraps: the action layer's checks read the process's own stdout, exit
/// and stderr, which the op's [`Outcome`] does not carry.
pub struct Recorder<'a> {
    inner: &'a dyn Runner,
    last: RefCell<Option<RunResult>>,
    timeout_ms: Option<u64>,
}

impl<'a> Recorder<'a> {
    /// Wrap `inner`.
    pub fn new(inner: &'a dyn Runner) -> Recorder<'a> {
        Recorder { inner, last: RefCell::new(None), timeout_ms: None }
    }

    /// Bound every call by the caller's own `timeout_ms` (a user setting) instead of the op's.
    pub fn bounded(mut self, timeout_ms: u64) -> Recorder<'a> {
        self.timeout_ms = Some(timeout_ms);
        self
    }

    /// The last result (taken), or one built from `out` when nothing ran (the op was refused before a process started).
    pub fn take(&self, out: &Outcome) -> RunResult {
        self.last.borrow_mut().take().unwrap_or_else(|| RunResult { error: Some(out.detail.clone()), ..RunResult::default() })
    }
}

impl Runner for Recorder<'_> {
    fn run(&self, spec: &RunSpec) -> RunResult {
        let r = match self.timeout_ms {
            Some(t) => self.inner.run(&RunSpec { timeout_ms: t, ..spec.clone() }),
            None => self.inner.run(spec),
        };
        *self.last.borrow_mut() = Some(r.clone());
        r
    }
}
