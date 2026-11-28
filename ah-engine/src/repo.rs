//! Where this engine checkout is, for unit tests and developer tools (#848). Code of every engine crate reaches the
//! checkout's files (the plugin beside the engine, test fixtures, the goldens) through [`root`] rather than its own
//! `CARGO_MANIFEST_DIR`, which names the member crate's directory once the engine is a workspace of crates.
use std::path::{Path, PathBuf};

/// The engine checkout (`ah-engine/`): the nearest ancestor of this crate's manifest directory that holds `tests/golden`
/// (the manifest directory itself when none does).
pub fn root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().find(|d| d.join("tests").join("golden").is_dir()).unwrap_or(here).to_path_buf()
}

/// This checkout's plugin (`plugins/anti-hall` beside the engine).
pub fn plugin() -> PathBuf {
    root().join("../plugins/anti-hall")
}
