//! Share the current plugin's immutable bundle snapshot between manifest and identity lookups.
//!
//! The snapshot holds every pristine payload (several MB) and is only read while defaults or harness files are loaded or
//! checked, so it is a holder of the memory registry (`bundle_index`, `mem.bundle_index_*`): over its soft limit the registry's
//! tick drops it and the next lookup builds it again from the files.
use super::Index;
use crate::mem::{Budget, Owner, Spec};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};

#[derive(PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
}

struct Snapshot {
    root: PathBuf,
    files: Vec<Stamp>,
    index: Arc<Index>,
}

/// The active snapshot (at most one) and the bytes its index holds, as the registry reads them.
static CURRENT: Mutex<Option<Snapshot>> = Mutex::new(None);
static HELD: AtomicUsize = AtomicUsize::new(0);
/// The registry dropped the snapshot and no lookup has built one since.
static DROPPED: AtomicBool = AtomicBool::new(false);
/// The kept snapshot was built after such a drop: its size over the soft limit is a rebuild, not memory pressure.
static REBUILT: AtomicBool = AtomicBool::new(false);

/// Return the index for this root and its current bundle fingerprint. Only the active snapshot is retained.
pub fn cached(root: &Path) -> Arc<Index> {
    // Serialize observation and publication so concurrent first readers build one index.
    let mut current = CURRENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let files = super::paths(root)
        .into_iter()
        .filter_map(|path| {
            let m = std::fs::metadata(&path).ok()?;
            Some(Stamp { path, device: m.dev(), inode: m.ino(), size: m.len(), changed: (m.ctime(), m.ctime_nsec()), modified: (m.mtime(), m.mtime_nsec()) })
        })
        .collect();
    if let Some(snapshot) = current.as_ref()
        && snapshot.root == root
        && snapshot.files == files
    {
        return Arc::clone(&snapshot.index);
    }
    let index = Arc::new(super::index(root));
    HELD.store(index.bytes(), Relaxed);
    REBUILT.store(DROPPED.swap(false, Relaxed), Relaxed);
    *current = Some(Snapshot { root: root.to_owned(), files, index: Arc::clone(&index) });
    index
}

/// Drop the kept snapshot (lookups already holding its index keep it until they finish). A lookup building one right now holds
/// the lock: the registry does not wait for it and tries again at its next tick.
fn release() {
    let mut current = match CURRENT.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    if current.take().is_some() {
        DROPPED.store(true, Relaxed);
    }
    REBUILT.store(false, Relaxed);
    HELD.store(0, Relaxed);
}

/// The registry's view of the kept snapshot.
struct Held;

impl Owner for Held {
    fn bytes(&self) -> usize {
        HELD.load(Relaxed)
    }
    fn shrink(&self, target: usize) {
        // one snapshot, not divisible: keep it under the target, drop it over
        if HELD.load(Relaxed) > target {
            release();
        }
    }
    fn recycle(&self) {
        release();
    }
    fn rebuilt(&self) -> bool {
        REBUILT.load(Relaxed)
    }
}

/// Register the kept snapshot with the memory registry (the daemon does this at start).
pub fn register_mem() -> Budget {
    static ANCHOR: OnceLock<Arc<Held>> = OnceLock::new();
    let owner = ANCHOR.get_or_init(|| Arc::new(Held)).clone();
    let weak: std::sync::Weak<Held> = Arc::downgrade(&owner);
    crate::mem::global()
        .register(Spec::new("bundle_index", "mem.bundle_index_soft_bytes", "mem.bundle_index_hard_bytes", "mem.bundle_index_low_water_pct"), weak)
}

/// Bytes the kept snapshot holds (0: none kept).
pub fn held_bytes() -> usize {
    HELD.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bootstrap;

    /// The index of the SHIPPED pristine bundles must stay well over the shipped soft limit, so the drop-after-use decision never
    /// sits at the edge as the defaults grow or shrink.
    #[test]
    fn the_shipped_index_is_well_over_its_soft_limit() {
        let index = super::super::index(&crate::repo::plugin());
        let soft = crate::defaults::num("mem.bundle_index_soft_bytes") as usize;
        assert!(index.bytes() >= soft + soft / 2, "the shipped index holds {} bytes, under 1.5 x the soft limit {soft}", index.bytes());
    }

    #[test]
    fn the_registry_can_drop_the_kept_index_and_a_lookup_builds_it_again() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "defaults::bundle::cache::tests::holder_child", "--format=terse", "--color=never"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;"), "the holder child did not run");
    }

    // Other tests replace the process-wide snapshot, so drop and rebuild it in a fresh process.
    #[test]
    #[ignore = "run only as the child of the_registry_can_drop_the_kept_index_and_a_lookup_builds_it_again"]
    fn holder_child() {
        let temp = crate::testkit::TempDir::new("defaults-bundle-index-holder");
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(temp.0.join(bootstrap::DEFAULTS_DIR)).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        std::fs::write(temp.0.join(bootstrap::DEFAULTS_DIR).join("engine.toml"), b"payload").unwrap();
        for (name, bytes) in super::super::render(&temp.0, &[], 1024).unwrap() {
            std::fs::write(pristine.join(name), bytes).unwrap();
        }
        let first = cached(&temp.0);
        assert!(first.candidates("engine.toml").next().is_some());
        assert!(held_bytes() >= b"payload".len(), "the kept index reports its payload bytes");
        assert!(!Held.rebuilt(), "the first build is not a rebuild");
        Held.shrink(0);
        assert_eq!(held_bytes(), 0, "over the target the snapshot is dropped");
        assert!(first.candidates("engine.toml").next().is_some(), "a lookup holding the index keeps it");
        let again = cached(&temp.0);
        assert!(!Arc::ptr_eq(&first, &again), "the next lookup builds a new index");
        assert!(held_bytes() > 0);
        assert!(Held.rebuilt(), "a build after the registry's drop is a rebuild");
    }
}
