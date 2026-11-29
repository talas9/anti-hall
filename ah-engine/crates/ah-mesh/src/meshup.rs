//! Calls the mesh layer makes into higher layers (#848): the wake of an agent after a message, and the auto-upgrade steps of
//! the migration and the arm check. `init()` fills the two slots; an empty slot is a no-op answer (no wake, nothing upgraded,
//! no limit hold), logged once per process as `registry_missing`.
use crate::clidata::Parsed;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::OnceLock;

/// The native-wake signature: `(home, recipient, session, env, text)` to what was woken.
pub type NativeWakeFn = fn(&Path, &str, &str, &HashMap<String, String>, Option<&str>) -> Option<Value>;
/// The status-line upgrade signature: `(home, cwd, env, dry)` to `(status, report text)` rows.
pub type UpgradeCommandsFn = fn(&str, &str, &BTreeMap<String, String>, bool) -> Vec<(&'static str, String)>;

/// What a mesh send / verb needs to wake an agent.
#[derive(Clone, Copy)]
pub struct MeshWake {
    /// The merged wake verb (`agents::wake::run_merged`); the exit code.
    pub run_merged: fn(&Parsed, bool) -> i32,
    /// The native wake of a recipient (`agents::native_wake::wake`); `None` when nothing was woken.
    pub wake: NativeWakeFn,
}

/// What the migration and the arm check need from the upgrade code.
#[derive(Clone, Copy)]
pub struct MeshUpgrade {
    /// `refresh::devswarm_compat::cached`: the cached compatibility verdict of the installed DevSwarm.
    pub compat_cached: fn(&Path) -> Value,
    /// `ops::codex::conserving_active`: whether a conserve-limit hold is active.
    pub conserving_active: fn(&str, &BTreeMap<String, String>) -> bool,
    /// `hooksgen::upgrade_hooks`: rewrite retired hook commands in a parsed settings value for a host; the number changed.
    pub upgrade_hooks: fn(&mut Value, &str) -> usize,
    /// `operator::install_codex::write_changed`: write a file only when its content changed (or report that it would).
    pub write_changed: fn(&Path, &str, bool) -> Result<bool, String>,
    /// `ops::slcfg::upgrade_commands`: the status-line command upgrades as `(status, report text)` rows.
    pub upgrade_commands: UpgradeCommandsFn,
}

static MESH_WAKE: OnceLock<MeshWake> = OnceLock::new();
static MESH_UPGRADE: OnceLock<MeshUpgrade> = OnceLock::new();

/// Fill [`MESH_WAKE`] (called by `init()`; the first call wins).
pub fn install_wake(w: MeshWake) {
    crate::discard::harmless(MESH_WAKE.set(w).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("MESH_WAKE");
}

/// Fill [`MESH_UPGRADE`] (called by `init()`; the first call wins).
pub fn install_upgrade(u: MeshUpgrade) {
    crate::discard::harmless(MESH_UPGRADE.set(u).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("MESH_UPGRADE");
}

fn wake_slot() -> Option<&'static MeshWake> {
    let s = MESH_WAKE.get();
    if s.is_none() {
        crate::registry::missing_slot("MESH_WAKE");
    }
    s
}

fn upgrade_slot() -> Option<&'static MeshUpgrade> {
    let s = MESH_UPGRADE.get();
    if s.is_none() {
        crate::registry::missing_slot("MESH_UPGRADE");
    }
    s
}

/// The merged wake verb; a failure exit when the slot is empty.
pub fn run_merged(p: &Parsed, alias: bool) -> i32 {
    wake_slot().map_or(1, |w| (w.run_merged)(p, alias))
}

/// The native wake of `who`; `None` when the slot is empty or nothing was woken.
pub fn wake(home: &Path, who: &str, preview: &str, env: &HashMap<String, String>, cwd: Option<&str>) -> Option<Value> {
    (wake_slot()?.wake)(home, who, preview, env, cwd)
}

/// The cached DevSwarm compatibility verdict; `None` when the slot is empty.
pub fn compat_cached(home: &Path) -> Option<Value> {
    Some((upgrade_slot()?.compat_cached)(home))
}

/// Whether a conserve-limit hold is active; `false` when the slot is empty.
pub fn conserving_active(home: &str, env: &BTreeMap<String, String>) -> bool {
    upgrade_slot().is_some_and(|u| (u.conserving_active)(home, env))
}

/// Upgrade retired hook commands in `value`; `0` (nothing changed) when the slot is empty.
pub fn upgrade_hooks(value: &mut Value, host: &str) -> usize {
    upgrade_slot().map_or(0, |u| (u.upgrade_hooks)(value, host))
}

/// Write `content` to `file` only when it changed; an `Err` naming the empty slot when it is empty.
pub fn write_changed(file: &Path, content: &str, dry_run: bool) -> Result<bool, String> {
    match upgrade_slot() {
        Some(u) => (u.write_changed)(file, content, dry_run),
        None => Err("MESH_UPGRADE".to_string()),
    }
}

/// The status-line command upgrades; none when the slot is empty.
pub fn upgrade_commands(home: &str, cwd: &str, env: &BTreeMap<String, String>, dry_run: bool) -> Vec<(&'static str, String)> {
    upgrade_slot().map_or_else(Vec::new, |u| (u.upgrade_commands)(home, cwd, env, dry_run))
}
