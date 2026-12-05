//! The engine's install record (in the engine state directory): the ONE writer every install path calls (#1282).
//!
//! The engine's `update` routine (install and rollback), the thin client's `ah-hook install` and `ah-hook update` (the release
//! archive and the live kit), `ah-engine install-codex` and the thin client's start (the migration of an install made before the
//! record existed) all record here which plugin root they installed. The command line's role gate and the daemon's Primary proof
//! read that root and nothing a caller names. Shared by the engine and the thin client (which carries no engine crate), so it
//! depends on `serde_json` only.
//!
//! This crate names nothing itself: the record's file name, its plugin-root field and the temporary-file suffix come from the
//! caller ([`Names`]), each from its own configuration source (the engine's shipped settings or bootstrap layout, the thin client's
//! settings or built-in copy), so no name is compiled in twice.
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The names the record lives under, supplied by the caller.
#[derive(Debug, Clone, Copy)]
pub struct Names<'a> {
    /// The record's file name inside the engine state directory.
    pub file: &'a str,
    /// The field naming the installed plugin root.
    pub root_field: &'a str,
    /// The suffix of the temporary file an atomic write renames into place (`<file><suffix>.<pid>`).
    pub tmp_suffix: &'a str,
}

impl Names<'_> {
    fn check(&self) -> std::io::Result<()> {
        if self.file.is_empty() || self.root_field.is_empty() || self.tmp_suffix.is_empty() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }
}

/// How [`write`] treats a record already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The fields are the whole record (the engine's routine: what is installed now, nothing left from before).
    Replace,
    /// The fields are set over the record already there (an installer that knows only some of them keeps the rest).
    Merge,
}

/// The record's path in the state directory `state`.
pub fn path(state: &Path, n: &Names) -> PathBuf {
    state.join(n.file)
}

/// What [`load`] found where the record lives.
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    /// No record file (or the names are empty).
    Missing,
    /// A file is there but could not be read (a permission or I/O error): nothing replaces it.
    Unreadable,
    /// A file is there and was read, but it is not a JSON object: broken, and the next installer or migration replaces it (#1282).
    Unparseable,
    /// The record.
    Found(Map<String, Value>),
}

/// The record in `state`, telling a missing file from one that cannot be read and from one that is not a record.
pub fn load(state: &Path, n: &Names) -> Record {
    if n.check().is_err() {
        return Record::Missing;
    }
    let text = match std::fs::read_to_string(path(state, n)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Record::Missing,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Record::Unparseable, // not text: as broken as bad JSON
        Err(_) => return Record::Unreadable,
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(m)) => Record::Found(m),
        _ => Record::Unparseable,
    }
}

/// The record in `state` as a JSON object, `None` when it is missing, unreadable, not a record or the names are empty.
pub fn read(state: &Path, n: &Names) -> Option<Map<String, Value>> {
    match load(state, n) {
        Record::Found(m) => Some(m),
        _ => None,
    }
}

/// The plugin root the record in `state` names (as written; empty counts as none).
pub fn root(state: &Path, n: &Names) -> Option<PathBuf> {
    let r = read(state, n)?.get(n.root_field)?.as_str()?.to_string();
    (!r.is_empty()).then(|| PathBuf::from(r))
}

/// Write `fields` as the record in `state` (see [`Mode`]), atomically: a temporary file in the same directory renamed over it, so a
/// reader never sees half a record. The state directory is created when missing. Empty names are refused (nothing is written).
pub fn write(state: &Path, n: &Names, fields: Map<String, Value>, mode: Mode) -> std::io::Result<()> {
    n.check()?;
    let mut record = match mode {
        Mode::Replace => Map::new(),
        Mode::Merge => read(state, n).unwrap_or_default(),
    };
    record.extend(fields);
    std::fs::create_dir_all(state)?;
    let text = serde_json::to_string_pretty(&Value::Object(record)).map_err(std::io::Error::other)?;
    let target = path(state, n);
    let tmp = state.join(format!("{}{}.{}", n.file, n.tmp_suffix, std::process::id()));
    let written = write_new(&tmp, text.as_bytes()).and_then(|()| std::fs::rename(&tmp, &target));
    written.inspect_err(|_| {
        std::fs::remove_file(&tmp).ok(); // keep: the write or the rename failed, the temporary file is all that is left to clean
    })
}

/// Write `bytes` to a NEW file at `tmp` and flush it to disk. The open never follows a link (`create_new` is `O_CREAT|O_EXCL`,
/// which fails on any existing name, a symbolic link included), so a link planted at the temporary name cannot redirect the write;
/// a name left by an earlier crash (the same process id) is removed (the name itself, never what a link points at) and the open
/// tried once more.
fn write_new(tmp: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let open = || std::fs::OpenOptions::new().write(true).create_new(true).open(tmp);
    let mut f = match open() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(tmp)?;
            open()?
        }
        r => r?,
    };
    f.write_all(bytes)?;
    f.sync_all()
}

/// Record `root` as the installed plugin root in `state`, keeping the record's other fields (an installer that installed a plugin
/// root but builds no version record of its own).
pub fn write_root(state: &Path, n: &Names, root: &Path) -> std::io::Result<()> {
    write(state, n, Map::from_iter([(n.root_field.to_string(), Value::String(root.display().to_string()))]), Mode::Merge)
}

/// The migration of an install made before the record (#1282): record `root` (the plugin root this install runs from) only when the
/// record names no usable root (`usable` says whether a root is one: it holds the plugin's defaults). A record that names a usable
/// root is never changed here and an unusable candidate is never recorded. A record file that is there but is not a record (bad
/// JSON, not an object) is broken and is REPLACED; one that cannot be read at all (a permission error) is left as it is. `Ok(true)`
/// when it wrote.
pub fn ensure_root(state: &Path, n: &Names, root: &Path, usable: &dyn Fn(&Path) -> bool) -> std::io::Result<bool> {
    n.check()?;
    let keep = match load(state, n) {
        Record::Unreadable => true,
        Record::Found(m) => m.get(n.root_field).and_then(Value::as_str).filter(|r| !r.is_empty()).is_some_and(|r| usable(Path::new(r))),
        Record::Missing | Record::Unparseable => false,
    };
    if keep || !usable(root) {
        return Ok(false);
    }
    write_root(state, n, root).map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: Names = Names { file: "rec.json", root_field: "root", tmp_suffix: ".part" };

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ah-installrec-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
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
        assert!(ensure_root(&state, &N, &a, &usable).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        // a usable root is never changed by the migration
        assert!(!ensure_root(&state, &N, &b, &usable).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        // merge keeps the other fields; replace drops them
        write(&state, &N, Map::from_iter([("version".to_string(), Value::from("1"))]), Mode::Merge).unwrap();
        write_root(&state, &N, &b).unwrap();
        let rec = read(&state, &N).unwrap();
        assert_eq!((rec.get("version"), root(&state, &N)), (Some(&Value::from("1")), Some(b.clone())));
        write(&state, &N, Map::from_iter([("sha".to_string(), Value::from("x"))]), Mode::Replace).unwrap();
        assert!(read(&state, &N).unwrap().get("version").is_none() && root(&state, &N).is_none());
        // a record whose root is gone counts as none
        write_root(&state, &N, &state.join("gone")).unwrap();
        assert!(ensure_root(&state, &N, &a, &usable).unwrap());
        // an unusable candidate is never recorded
        std::fs::remove_file(path(&state, &N)).unwrap();
        assert!(!ensure_root(&state, &N, &state.join("gone"), &usable).unwrap());
        assert!(read(&state, &N).is_none());
        // a record file that is not a record is broken: the migration replaces it
        std::fs::write(path(&state, &N), "not json").unwrap();
        assert_eq!(load(&state, &N), Record::Unparseable);
        assert!(ensure_root(&state, &N, &a, &usable).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        std::fs::write(path(&state, &N), "[1]").unwrap();
        assert!(ensure_root(&state, &N, &a, &usable).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        // a link planted at the temporary name is never followed: the write replaces the name, the link's target is untouched
        #[cfg(unix)]
        {
            let decoy = state.join("decoy");
            std::fs::write(&decoy, "keep").unwrap();
            let tmp = state.join(format!("{}{}.{}", N.file, N.tmp_suffix, std::process::id()));
            std::os::unix::fs::symlink(&decoy, &tmp).unwrap();
            write_root(&state, &N, &b).unwrap();
            assert_eq!((std::fs::read_to_string(&decoy).unwrap(), root(&state, &N)), ("keep".to_string(), Some(b.clone())));
            std::fs::remove_file(&decoy).unwrap();
        }
        // no temporary file is left behind
        assert_eq!(std::fs::read_dir(&state).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(N.tmp_suffix)).count(), 0);
        std::fs::remove_dir_all(&state).ok();
    }

    #[test]
    fn empty_names_write_nothing() {
        let state = scratch("empty");
        let bad = Names { file: "", ..N };
        assert!(write_root(&state, &bad, &state).is_err());
        assert!(read(&state, &bad).is_none());
        assert!(!state.exists());
    }
}
