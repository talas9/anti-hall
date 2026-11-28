//! Size-triggered rotation of an append-only log (core: the mesh triage log and the Jev triage log share it).
use std::path::{Path, PathBuf};

/// `shiftRotated(p, keep)` once `p` is over `max` bytes: `p.(keep-1)` onto `p.keep`, ..., `p` onto `p.1`.
pub fn rotate_if_over(p: &Path, max: u64, keep: u64) {
    if std::fs::metadata(p).map_or(true, |m| m.len() <= max) {
        return;
    }
    let gen_path = |n: u64| PathBuf::from(format!("{}.{n}", p.display()));
    for i in (1..keep.max(1)).rev() {
        crate::discard::harmless(std::fs::rename(gen_path(i), gen_path(i + 1))); // keep: a gap in the chain is fine
    }
    crate::discard::harmless(std::fs::rename(p, gen_path(1))); // keep: on failure the row lands in the oversized file
}
