//! The script runner seen from below the script layer (#848, design v2 §2.2): code that asks a plugin script for a rule (the
//! GitHub poller, the devswarm decision and wire checks, the Jev report) calls [`call_fn`] / [`run_forced`] here, and `init()`
//! fills the slot with `script::call_fn` / `script::run_forced`. An empty slot answers `None` ("no script answer"), which every
//! caller already reads as "nothing known / do not act"; the first empty read per process is logged as `registry_missing`.
use crate::checks::verdict::Verdict;
use crate::reqenv::RequestEnv;
use serde_json::Value;
use std::sync::OnceLock;

/// `script::run_forced`: run the script of a check regardless of `script.enabled`; `None` when no script exists.
pub type RunForced = fn(&str, &Value, &Value, &str, &RequestEnv) -> Option<Option<Verdict>>;
/// `script::call_fn`: call one top-level function of a script (JSON in, JSON out); `None` when no answer.
pub type CallFn = fn(&str, &str, &Value) -> Option<Value>;

/// The two entry points of the script layer.
#[derive(Clone, Copy)]
pub struct ScriptRunner {
    /// See [`RunForced`].
    pub run_forced: RunForced,
    /// See [`CallFn`].
    pub call_fn: CallFn,
}

static SCRIPT_RUNNER: OnceLock<ScriptRunner> = OnceLock::new();

/// Fill [`SCRIPT_RUNNER`] (called by `init()`; the first call wins).
pub fn install(r: ScriptRunner) {
    crate::discard::harmless(SCRIPT_RUNNER.set(r).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("SCRIPT_RUNNER");
}

fn runner() -> Option<&'static ScriptRunner> {
    let r = SCRIPT_RUNNER.get();
    if r.is_none() {
        crate::registry::missing_slot("SCRIPT_RUNNER");
    }
    r
}

/// Run the script of `name` regardless of `script.enabled`. `None` when the slot is empty or no script exists.
pub fn run_forced(name: &str, payload: &Value, opts: &Value, event: &str, env: &RequestEnv) -> Option<Option<Verdict>> {
    (runner()?.run_forced)(name, payload, opts, event, env)
}

/// Ask the plugin script `name` to apply one of its rules (see `script::call_fn`). `None` when the slot is empty or there is no answer.
pub fn call_fn(name: &str, func: &str, args: &Value) -> Option<Value> {
    (runner()?.call_fn)(name, func, args)
}
