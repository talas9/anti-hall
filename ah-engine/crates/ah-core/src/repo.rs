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

/// The engine's source directories: `src/` of the root package, then every member crate's `crates/*/src`.
pub fn source_roots() -> Vec<PathBuf> {
    let root = root();
    let mut roots = vec![root.join("src")];
    if let Ok(rd) = std::fs::read_dir(root.join("crates")) {
        let mut c: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("src")).filter(|p| p.is_dir()).collect();
        c.sort();
        roots.extend(c);
    }
    roots
}

/// The source file `src/<rel>` of the engine, in the root package or in whichever member crate holds it now.
pub fn source_file(rel: &str) -> PathBuf {
    source_roots().iter().map(|r| r.join(rel)).find(|p| p.exists()).unwrap_or_else(|| root().join("src").join(rel))
}

/// Every existing source directory `src/<rel>` across the root package and the member crates (a module tree such as `script`
/// may be split over several crates).
pub fn source_dirs(rel: &str) -> Vec<PathBuf> {
    source_roots().iter().map(|r| r.join(rel)).filter(|p| p.is_dir()).collect()
}
