//! Release-owned paths shipped by the plugin. Inventory reads never enumerate an owner's library directory.

use crate::defaults;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Location of the shipped inventory relative to the plugin root.
pub fn relative_path() -> &'static Path {
    Path::new(defaults::shipped("script.release_inventory_file").as_str().unwrap_or_default())
}

/// Read plugin-relative file names. Reject escaping paths and duplicate entries before any caller uses them.
pub fn read(root: &Path) -> io::Result<Vec<String>> {
    let mut files: Vec<String> = serde_json::from_slice(&fs::read(root.join(relative_path()))?)?;
    files.sort_unstable();
    if files.is_empty()
        || files.windows(2).any(|pair| pair.first() == pair.last())
        || files.iter().any(|file| {
            file.split('/').any(|part| part.is_empty() || part == "." || part == "..")
                || !Path::new(file).components().all(|c| matches!(c, Component::Normal(_)))
        })
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(files)
}

/// Inventory the live release-owned trees without following symlinks. Preserve native names so even
/// an owner file with a non-UTF-8 name can be retired under its original name.
pub fn scan_paths(root: &Path) -> io::Result<Vec<PathBuf>> {
    let skips = defaults::list("routine.tree_skip_substrings");
    let keep = defaults::list("routine.sweep_keep");
    let dirs = defaults::list("routine.tree_skip_dirs");
    let mut files = Vec::new();
    let mut pending: Vec<PathBuf> = defaults::list("routine.release_owned_trees").into_iter().map(PathBuf::from).collect();
    while let Some(rel) = pending.pop() {
        if skips.iter().any(|s| rel.to_string_lossy().contains(s))
            || keep.iter().any(|p| rel.starts_with(p))
            || rel.file_name().is_some_and(|name| dirs.iter().any(|skip| name == *skip))
        {
            continue;
        }
        let path = root.join(&rel);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {
                for child in fs::read_dir(path)? {
                    pending.push(rel.join(child?.file_name()));
                }
            }
            Ok(_) => files.push(rel),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
    }
    files.sort_unstable();
    files.dedup();
    Ok(files)
}

/// UTF-8 inventory for generation and comparison with the JSON release manifest.
pub fn scan(root: &Path) -> io::Result<Vec<String>> {
    scan_paths(root)?.into_iter().map(|p| p.into_os_string().into_string().map_err(|_| io::ErrorKind::InvalidData.into())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_rejects_ambiguous_or_escaping_paths() {
        let root = crate::testtmp::path(format!("release-inventory-{}", std::process::id()));
        let file = root.join(relative_path());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        for invalid in [r#"["../owner.js"]"#, r#"["/outside"]"#, r#"["engine//lib.js"]"#, r#"["engine/./lib.js"]"#, r#"["a","a"]"#, "[]"] {
            fs::write(&file, invalid).unwrap();
            assert_eq!(read(&root).unwrap_err().kind(), io::ErrorKind::InvalidData, "{invalid}");
        }
        fs::write(file, r#"["skills/z","agents/a"]"#).unwrap();
        assert_eq!(read(&root).unwrap(), ["agents/a", "skills/z"]);
    }
}
