//! The failure-mode lookup of a no-answer path and the capacity path's two switches (the core of `dispatch`, whose capacity hold
//! rules, hold answer and pass logging stay there): lower layers ask whether a load shed lets a guard event through without
//! depending on the daemon layer.
use crate::defaults;

/// Whether the configured failure mode of `path` (`budget`, `infra`, `panic`, `capacity`) is `open` (`dispatch.failure_mode`).
pub fn path_open(path: &str) -> bool {
    defaults::raw("dispatch.failure_mode").get(path).and_then(|v| v.as_str()).unwrap_or("closed") == "open"
}

/// Whether a no-answer caused by load lets a guard event through (`dispatch.failure_mode`, path `capacity`): the daemon shed the
/// request (BUSY), or a script's wall-clock backstop fired while its thread waited for a core. No check failed, so this path decides
/// instead of each check's failure policy.
pub(crate) fn capacity_open() -> bool {
    path_open("capacity")
}

/// The defaults key of the {why} told for a no-answer of the capacity path.
pub(crate) fn capacity_why_key() -> &'static str {
    "msg.engine_unreachable_why_busy"
}
