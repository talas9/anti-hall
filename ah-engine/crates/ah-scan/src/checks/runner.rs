//! Running one built-in check (scan layer, #848): the lookup by name, the memory-measuring wrapper every caller goes through,
//! and the regex-literal helper. What a check does once started (the script run, the check's own code) and the list of checks
//! are host-layer code the facade's `init()` hands over through [`CheckHost`]; with the slot empty a lookup finds nothing and a
//! run answers a deferral (the Node hook decides), never a silent allow.
use super::{Check, Verdict};
use crate::reqenv::RequestEnv;
use crate::rules::Subject;
use serde_json::Value;
use std::sync::OnceLock;

/// The built-in checks, in their fixed order.
pub type Registry = fn() -> &'static [&'static dyn Check];
/// Run one check for a request, unmeasured: the environment test, the plugin script, then the check itself.
pub type RunEnv = fn(&dyn Check, &Subject<'_>, &Value, &Value, &RequestEnv) -> Option<Verdict>;

/// The two things of the host layer the scan layer needs to run a check.
#[derive(Clone, Copy)]
pub struct CheckHost {
    /// See [`Registry`].
    pub registry: Registry,
    /// See [`RunEnv`].
    pub run_env: RunEnv,
}

static CHECKS_HOST: OnceLock<CheckHost> = OnceLock::new();

/// Fill [`CHECKS_HOST`] (called by `init()`; the first call wins).
pub fn install(h: CheckHost) {
    crate::discard::harmless(CHECKS_HOST.set(h).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("CHECKS_HOST");
}

fn host() -> Option<&'static CheckHost> {
    let h = CHECKS_HOST.get();
    if h.is_none() {
        crate::registry::missing_slot("CHECKS_HOST");
    }
    h
}

/// Look a check up by its rule name. `None` when the slot is empty or there is no such check.
pub fn get(name: &str) -> Option<&'static dyn Check> {
    (host()?.registry)().iter().copied().find(|c| c.name() == name)
}

/// Evaluate `check` for one request: the one place every dispatcher goes through. When the request's environment is
/// incomplete (dropped over the cap, absent, or no usable `HOME`) the check is not evaluated at all and the answer is
/// the check's failure policy decides (`script::failed`). Evaluating with no home and default switches
/// would read a gate that is on as off and allow what Node blocks. With [`CHECKS_HOST`] empty the answer is a deferral.
pub fn run_env_guarded(check: &dyn Check, subject: &Subject<'_>, payload: &Value, opts: &Value, env: &RequestEnv) -> Option<Verdict> {
    let _check = crate::deadline::checking(check.name());
    let Some(h) = host() else { return Some(Verdict::Defer) };
    // the bytes this check (or its script) allocates are measured here, the one place every caller (the dispatcher, the hook path,
    // diagnostics) runs a check through; the observer reads the note when the check finishes
    let (verdict, mem) = crate::mem::measure(|| (h.run_env)(check, subject, payload, opts, env));
    crate::load::note_check_mem(mem);
    if let Some(d) = mem {
        crate::memstat::note_check_mem(check.name(), d.peak, d.alloc);
        crate::burst::note_check(check.name(), d.peak);
    }
    verdict
}

/// Compile a regular expression that is a literal in this source.
///
/// Why this exists instead of `Regex::new(..).unwrap()` at every call site: the pattern is fixed text compiled
/// the first time its code path runs, so a failure is a bug in the source, not a runtime condition. The tests that
/// exercise each code path compile every such pattern, so an invalid one fails the build, not a user.
pub fn lit_re(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).unwrap_or_else(|e| {
        eprintln!("{}: {e}", crate::defaults::text("msg.regex_literal_invalid"));
        std::process::abort();
    })
}
