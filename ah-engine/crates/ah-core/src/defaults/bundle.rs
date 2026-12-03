//! Versioned pristine bundles. Length-delimited payloads can contain arbitrary header-like text.
//! Reads retain earlier verified entries when a later entry is malformed or truncated.
use crate::bootstrap;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Existing bundle paths in deterministic order. Missing directories mean no bundles.
pub fn paths(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root.join(bootstrap::PRISTINE_DIR)) else { return Vec::new() };
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(bootstrap::PRISTINE_BUNDLE_PREFIX)))
        .collect();
    paths.sort();
    paths
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(path).components().all(|part| matches!(part, Component::Normal(_)))
}

fn parse(bytes: &[u8], entries: &mut BTreeMap<String, Vec<u8>>, seen: &mut BTreeSet<String>) {
    let Some(mut remaining) = bytes.strip_prefix(bootstrap::PRISTINE_BUNDLE_MAGIC.as_bytes()) else { return };
    while !remaining.is_empty() {
        let Some(end) = remaining.iter().position(|byte| *byte == b'\n') else { return };
        let Ok(header) = std::str::from_utf8(&remaining[..end]) else { return };
        let mut fields = header.split('\t');
        let (Some(path), Some(length)) = (fields.next(), fields.next()) else { return };
        let sha = fields.next();
        let malformed = fields.next().is_some() || !safe_path(path);
        let Ok(length) = length.parse::<usize>() else { return };
        remaining = &remaining[end + 1..];
        let Some(payload) = remaining.get(..length) else { return };
        remaining = &remaining[length..];
        let Some(sha) = sha.filter(|_| !malformed) else { continue };
        if !seen.insert(path.to_string()) {
            entries.remove(path);
        } else if crate::hex::sha256_hex(payload) == sha {
            entries.insert(path.to_string(), payload.to_vec());
        }
    }
}

/// Index every readable bundle once. Invalid entries are absent and never cause a panic.
/// The caller must also compare each entry with the manifest's independent SHA commitment.
pub fn read(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut entries = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for path in paths(root) {
        if let Ok(bytes) = std::fs::read(path) {
            parse(&bytes, &mut entries, &mut seen);
        }
    }
    entries
}

/// Render non-pinned shipped twins in path order, greedily packed below `max_bytes`.
/// Pinned released fallbacks and the bootstrap index retain their loose representation.
pub fn render(root: &Path, pinned: &[&str], max_bytes: usize) -> io::Result<BTreeMap<String, Vec<u8>>> {
    fn walk(base: &Path, dir: &Path, entries: &mut BTreeMap<String, Vec<u8>>) -> io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                walk(base, &path, entries)?;
            } else if let Ok(relative) = path.strip_prefix(base) {
                let name = relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
                if !safe_path(&name) {
                    return Err(io::Error::other(crate::defaults::render("doctor_msg.pristine_bundle_invalid_path", &[("path", &name)])));
                }
                entries.insert(name, std::fs::read(path)?);
            }
        }
        Ok(())
    }
    let base = root.join(bootstrap::DEFAULTS_DIR);
    let mut entries = BTreeMap::new();
    walk(&base, &base, &mut entries)?;
    let magic = bootstrap::PRISTINE_BUNDLE_MAGIC.as_bytes();
    let mut bundles = BTreeMap::new();
    let mut chunk = magic.to_vec();
    for (name, bytes) in entries {
        if name == bootstrap::INDEX_FILE || pinned.contains(&name.as_str()) {
            continue;
        }
        let header = format!("{name}\t{}\t{}\n", bytes.len(), crate::hex::sha256_hex(&bytes));
        let entry_bytes = header
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other(crate::defaults::render("doctor_msg.pristine_bundle_overflow", &[("path", &name)])))?;
        if magic.len().checked_add(entry_bytes).is_none_or(|size| size > max_bytes) {
            return Err(io::Error::other(crate::defaults::render("doctor_msg.pristine_bundle_too_large", &[("path", &name), ("bytes", &max_bytes)])));
        }
        if chunk.len().checked_add(entry_bytes).is_none_or(|size| size > max_bytes) {
            bundles.insert(format!("{}{:0width$}", bootstrap::PRISTINE_BUNDLE_PREFIX, bundles.len(), width = bootstrap::PRISTINE_BUNDLE_NUMBER_WIDTH), chunk);
            chunk = magic.to_vec();
        }
        chunk.extend_from_slice(header.as_bytes());
        chunk.extend_from_slice(&bytes);
    }
    if chunk.len() > magic.len() {
        bundles.insert(format!("{}{:0width$}", bootstrap::PRISTINE_BUNDLE_PREFIX, bundles.len(), width = bootstrap::PRISTINE_BUNDLE_NUMBER_WIDTH), chunk);
    }
    Ok(bundles)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn entry(path: &str, bytes: &[u8]) -> Vec<u8> {
        let mut entry = format!("{path}\t{}\t{}\n", bytes.len(), crate::hex::sha256_hex(bytes)).into_bytes();
        entry.extend_from_slice(bytes);
        entry
    }

    #[test]
    fn generation_is_deterministic_greedy_and_round_trips_exact_bytes() {
        let temp = crate::testkit::TempDir::new("defaults-bundle-render");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        for (name, bytes) in [("c.toml", b"c\n".as_slice()), ("b.toml", b"b\n"), ("a.toml", b"a\n"), (bootstrap::INDEX_FILE, b"index"), ("pinned.toml", b"pinned")] {
            std::fs::write(edited.join(name), bytes).unwrap();
        }
        let max = bootstrap::PRISTINE_BUNDLE_MAGIC.len() + entry("a.toml", b"a\n").len() + entry("b.toml", b"b\n").len();
        let bundles = render(&temp.0, &["pinned.toml"], max).unwrap();
        assert_eq!(bundles, render(&temp.0, &["pinned.toml"], max).unwrap());
        assert_eq!(bundles.len(), 2);
        assert!(bundles.values().all(|bytes| bytes.len() <= max));
        assert_eq!(bundles.values().next().unwrap().len(), max, "greedy chunk fits both first entries");
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&pristine).unwrap();
        for (name, bytes) in bundles {
            std::fs::write(pristine.join(name), bytes).unwrap();
        }
        assert_eq!(read(&temp.0), BTreeMap::from([("a.toml".into(), b"a\n".to_vec()), ("b.toml".into(), b"b\n".to_vec()), ("c.toml".into(), b"c\n".to_vec())]));
        assert!(render(&temp.0, &["pinned.toml"], bootstrap::PRISTINE_BUNDLE_MAGIC.len()).is_err());
    }

    #[test]
    fn malformed_entries_preserve_independent_verified_entries_without_panicking() {
        let first = entry("first.toml", b"first\nAH-PRISTINE\t1\n");
        for tail in [
            b"bad header\n".to_vec(),
            b"second.toml\t999999999999999999999999999999\tsha\n".to_vec(),
            entry("second.toml", b"second")[..20].to_vec(),
            b"second.toml\t100\tsha\nshort".to_vec(),
        ] {
            let mut bytes = bootstrap::PRISTINE_BUNDLE_MAGIC.as_bytes().to_vec();
            bytes.extend_from_slice(&first);
            bytes.extend_from_slice(&tail);
            let mut entries = BTreeMap::new();
            parse(&bytes, &mut entries, &mut BTreeSet::new());
            assert_eq!(entries.len(), 1);
            assert_eq!(entries["first.toml"], b"first\nAH-PRISTINE\t1\n");
        }
    }

    #[test]
    fn bad_hashes_and_duplicates_are_ignored_but_other_entries_survive() {
        let mut bytes = bootstrap::PRISTINE_BUNDLE_MAGIC.as_bytes().to_vec();
        bytes.extend_from_slice(&entry("duplicate.toml", b"one"));
        bytes.extend_from_slice(&entry("duplicate.toml", b"two"));
        bytes.extend_from_slice(b"bad.toml\t3\tinvalid\nbad");
        bytes.extend_from_slice(b"../unsafe.toml\t3\tinvalid\nbad");
        bytes.extend_from_slice(b"extra.toml\t3\tinvalid\textra\nbad");
        bytes.extend_from_slice(b"missing.toml\t3\nbad");
        bytes.extend_from_slice(&entry("good.toml", b"good"));
        let mut entries = BTreeMap::new();
        parse(&bytes, &mut entries, &mut BTreeSet::new());
        assert_eq!(entries, BTreeMap::from([("good.toml".to_string(), b"good".to_vec())]));
    }
}
