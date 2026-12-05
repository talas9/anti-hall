//! The engine's install record (`install.json` in the engine state directory): the ONE writer every install path calls (#1282).
//!
//! The engine's `update` routine (install and rollback), the thin client's `ah-hook install` and `ah-hook update` (the release
//! archive and the live kit), `ah-engine install-codex` and the thin client's start (the migration of an install made before the
//! record existed) all record here which plugin root they installed. The command line's role gate and the daemon's Primary proof
//! read that root and nothing a caller names. Shared by the engine and the thin client (which carries no engine crate), so it
//! depends on `serde_json` only.
//!
//! The names below are needed before any defaults exist (the thin client can run with none), like `bootstrap.rs`'s; tests in both
//! crates keep them equal to the shipped `routine.state_file`, `updater.install_record_file` and `atomic.tmp_suffix`.
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The record's file name inside the engine state directory.
pub const FILE: &str = "install.json";
/// The field naming the installed plugin root.
pub const ROOT_FIELD: &str = "plugin_root";
/// The suffix of the temporary file an atomic write renames into place (`<file><suffix>.<pid>`).
pub const TMP_SUFFIX: &str = ".tmp";

/// How [`write`] treats a record already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The fields are the whole record (the engine's routine: what is installed now, nothing left from before).
    Replace,
    /// The fields are set over the record already there (an installer that knows only some of them keeps the rest).
    Merge,
}

/// The record's path in the state directory `state`.
pub fn path(state: &Path) -> PathBuf {
    state.join(FILE)
}

/// The record in `state` as a JSON object, `None` when it is missing or unreadable.
pub fn read(state: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(path(state)).ok()?;
    match serde_json::from_str(&text).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// The plugin root the record in `state` names (as written; empty counts as none).
pub fn root(state: &Path) -> Option<PathBuf> {
    let r = read(state)?.get(ROOT_FIELD)?.as_str()?.to_string();
    (!r.is_empty()).then(|| PathBuf::from(r))
}

/// Write `fields` as the record in `state` (see [`Mode`]), atomically: a temporary file in the same directory renamed over it, so a
/// reader never sees half a record. The state directory is created when missing.
pub fn write(state: &Path, fields: Map<String, Value>, mode: Mode) -> std::io::Result<()> {
    let mut record = match mode {
        Mode::Replace => Map::new(),
        Mode::Merge => read(state).unwrap_or_default(),
    };
    record.extend(fields);
    std::fs::create_dir_all(state)?;
    let text = serde_json::to_string_pretty(&Value::Object(record)).map_err(std::io::Error::other)?;
    let target = path(state);
    let tmp = state.join(format!("{FILE}{TMP_SUFFIX}.{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp); // keep: the rename failed, the temporary file is all that is left to clean
    })
}

/// Record `root` as the installed plugin root in `state`, keeping the record's other fields (an installer that installed a plugin
/// root but builds no version record of its own).
pub fn write_root(state: &Path, root: &Path) -> std::io::Result<()> {
    write(state, Map::from_iter([(ROOT_FIELD.to_string(), Value::String(root.display().to_string()))]), Mode::Merge)
}

/// The migration of an install made before the record (#1282): record `root` (the plugin root this install runs from) only when the
/// record names no usable root (`usable` says whether a root is one: it holds the plugin's defaults). A record that names a usable
/// root is never changed here. `Ok(true)` when it wrote.
pub fn ensure_root(state: &Path, root: &Path, usable: &dyn Fn(&Path) -> bool) -> std::io::Result<bool> {
    if self::root(state).is_some_and(|r| usable(&r)) || !usable(root) {
        return Ok(false);
    }
    write_root(state, root).map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ah-installrec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn replace_merge_and_the_migration() {
        let state = scratch("modes");
        let (a, b) = (state.join("a"), state.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let usable = |p: &Path| p.is_dir();
        // no record: the migration writes one
        assert!(ensure_root(&state, &a, &usable).unwrap());
        assert_eq!(root(&state), Some(a.clone()));
        // a usable root is never changed by the migration
        assert!(!ensure_root(&state, &b, &usable).unwrap());
        assert_eq!(root(&state), Some(a.clone()));
        // merge keeps the other fields; replace drops them
        write(&state, Map::from_iter([("version".to_string(), Value::from("1"))]), Mode::Merge).unwrap();
        write_root(&state, &b).unwrap();
        let rec = read(&state).unwrap();
        assert_eq!((rec.get("version"), root(&state)), (Some(&Value::from("1")), Some(b.clone())));
        write(&state, Map::from_iter([("sha".to_string(), Value::from("x"))]), Mode::Replace).unwrap();
        assert!(read(&state).unwrap().get("version").is_none() && root(&state).is_none());
        // a record whose root is gone counts as none
        write_root(&state, &state.join("gone")).unwrap();
        assert!(ensure_root(&state, &a, &usable).unwrap());
        // an unusable candidate is never recorded
        std::fs::remove_file(path(&state)).unwrap();
        assert!(!ensure_root(&state, &state.join("gone"), &usable).unwrap());
        assert!(read(&state).is_none());
        // no temporary file is left behind
        assert_eq!(std::fs::read_dir(&state).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(TMP_SUFFIX)).count(), 0);
        let _ = std::fs::remove_dir_all(&state);
    }
}
