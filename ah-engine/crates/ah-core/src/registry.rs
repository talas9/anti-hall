//! The list of upward registry slots of the engine and which of them `init()` filled (#848, design v2 §2.4.3). Once the engine
//! is a workspace, a lower crate reaches code of a higher one only through a slot the facade's `init()` fills at start-up; this
//! list is what the `every_registry_is_installed` / `init_is_complete` tests compare against, so a slot nothing fills cannot go
//! unnoticed. A new slot is added here in the same change that adds its `install()` call to `init()`.
use std::sync::Mutex;

/// Every registry slot, by name. `schema`: the settings keys this build reads (`defaults::install_schema`). `settings`: the switch resolvers (`procwatch::shared::install_settings`).
pub const SLOTS: &[&str] = &[
    "schema",
    "METRICS_IN_DAEMON",
    "METRICS_EMIT",
    "THREADS_PROBES",
    "MEMSTAT_REFRESH",
    "settings",
    "HEALTH_BINGUARD",
    "HEALTH_STOP_CONTEXT",
    "DEFAULTS_HOOKS_VALIDATOR",
    "DEFAULTS_DAEMON_DOWN",
    "TELEMETRY_DRAIN_STATS",
    "TELEMETRY_AGENT_COST",
    "TELEMETRY_CTL_JSON",
    "SPOOL_EXCHANGE",
    "SPOOL_START",
    "FUNNEL_TAIL",
    "RULES_COMPOSE",
    "DIAG_TRANSCRIPT_PATH",
    "AGENT_INGEST",
    "JEV_SWEEP_HOST",
    "SCRIPT_RUNNER",
    "MESH_WAKE",
    "MESH_UPGRADE",
    "HOST_INSTALLERS",
    "HOST_CALL_HOOKS",
    "HOST_UP",
    "TASKSTATE_GUARD_OPEN",
    "SCRIPT_JEV_REVIEW",
    "CLIENT_KICKSTART",
    "MIGRATION_COMMANDS",
    "DESCRIBE_DOCS",
    "CHECKS_HOST",
    "CAPACITY_NOTE",
    "HARNESS_ENV_NAMES",
];

static FILLED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Record that `slot` was filled (called by the installer that filled it).
pub fn filled(slot: &'static str) {
    let mut f = FILLED.lock().unwrap_or_else(|e| e.into_inner());
    if !f.contains(&slot) {
        f.push(slot);
    }
}

/// The slots of [`SLOTS`] nothing has filled yet in this process.
pub fn missing() -> Vec<&'static str> {
    let f = FILLED.lock().unwrap_or_else(|e| e.into_inner());
    SLOTS.iter().copied().filter(|s| !f.contains(s)).collect()
}

/// The slots filled so far, in fill order (including any not on [`SLOTS`], which `init_is_complete` reports).
pub fn filled_slots() -> Vec<&'static str> {
    FILLED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

static REPORTED_SLOTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A sink/probe slot was read while empty: log one `registry_missing` event-log line per slot per process (the slot goes in the
/// detail, so the kind stays stable) and say whether this call was the first for `slot`. The caller then does its empty-slot
/// fallback (a sink drops, a probe reports nothing).
pub fn missing_slot(slot: &'static str) -> bool {
    let bit = SLOTS.iter().position(|s| *s == slot).map_or(0, |i| 1u64 << (i % 64));
    let first = REPORTED_SLOTS.fetch_or(bit, std::sync::atomic::Ordering::SeqCst) & bit == 0;
    if first {
        crate::health::log_event("registry_missing", "slot_empty", slot);
    }
    first
}
