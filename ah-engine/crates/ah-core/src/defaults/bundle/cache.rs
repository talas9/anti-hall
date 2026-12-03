//! Share the current plugin's immutable bundle snapshot between manifest and identity lookups.
use super::Index;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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

/// Return the index for this root and its current bundle fingerprint. Only the active snapshot is retained.
pub fn cached(root: &Path) -> Arc<Index> {
    static CURRENT: Mutex<Option<Snapshot>> = Mutex::new(None);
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
    *current = Some(Snapshot { root: root.to_owned(), files, index: Arc::clone(&index) });
    index
}
