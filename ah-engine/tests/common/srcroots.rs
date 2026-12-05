//! The engine's Rust sources for the source-walking gates (#848): the root package's `src/` and, once the crate split has
//! started, every `crates/*/src`. A gate names a file by its logical path `src/<module path>.rs` whichever crate holds it, so
//! baselines and allowlists do not change when a module moves to a member crate, and every walk asserts a floor so a moved
//! tree can never make a gate pass by scanning nothing.
#![allow(dead_code)] // each test binary uses a subset
use std::path::{Path, PathBuf};

/// The engine checkout (`ah-engine/`).
pub fn engine_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `src/` of the root package, then `crates/*/src` in name order.
pub fn source_roots() -> Vec<PathBuf> {
    let root = engine_root();
    let mut v = vec![root.join("src")];
    if let Ok(rd) = std::fs::read_dir(root.join("crates")) {
        let mut c: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("src")).filter(|p| p.is_dir()).collect();
        c.sort();
        v.extend(c);
    }
    v
}

/// The least number of `.rs` files the engine has (551 when this was written); a walk that finds fewer is looking in the wrong place.
pub const MIN_RS_FILES: usize = 500;

fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, base, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            out.push((format!("src/{rel}"), p));
        }
    }
}

/// Every `.rs` file of the engine as `(logical path "src/<rel>", real path)`, sorted by logical path. Panics below [`MIN_RS_FILES`].
pub fn rs_files() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for r in source_roots() {
        walk(&r, &r, &mut out);
    }
    out.sort();
    assert!(out.len() >= MIN_RS_FILES, "found only {} engine .rs files under {:?}", out.len(), source_roots());
    out
}

/// The `.rs` files under the logical directory `src/<dir>` (in whichever crate it lives), as `rs_files` lists them.
pub fn rs_files_in(dir: &str) -> Vec<(String, PathBuf)> {
    let pre = format!("src/{}/", dir.trim_matches('/'));
    rs_files().into_iter().filter(|(l, _)| l.starts_with(&pre)).collect()
}

/// The real path of the logical file `src/<rel>`. Panics when no source root has it.
pub fn src_file(rel: &str) -> PathBuf {
    let rel = rel.trim_start_matches("src/");
    source_roots().into_iter().map(|r| r.join(rel)).find(|p| p.exists()).unwrap_or_else(|| panic!("src/{rel} is in no source root"))
}

/// The logical path (`src/<rel>`) of a real source path, or its display form when it is under no source root.
pub fn logical(p: &Path) -> String {
    for r in source_roots() {
        if let Ok(rel) = p.strip_prefix(&r) {
            return format!("src/{}", rel.to_string_lossy().replace('\\', "/"));
        }
    }
    p.display().to_string()
}

/// Run a gate's own directory walker over every source root (each call gets one root); panics when the walk found fewer than
/// `floor` entries in all.
pub fn walk_roots<T>(out: &mut Vec<T>, floor: usize, mut walker: impl FnMut(&Path, &mut Vec<T>)) {
    for r in source_roots() {
        walker(&r, out);
    }
    assert!(out.len() >= floor, "a source walk found only {} entries (floor {floor}) under {:?}", out.len(), source_roots());
}

/// Every `.rs` file under `dir`, recursively.
pub fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}
