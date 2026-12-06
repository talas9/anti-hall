//! Versioned pristine bundles. Length-delimited payloads can contain arbitrary header-like text.
//! A delimiter absent from every payload keeps adjacent records independent after damage.
use crate::bootstrap;
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Existing bundle paths in deterministic order. Missing directories mean no bundles.
pub fn paths(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root.join(bootstrap::PRISTINE_DIR)) else { return Vec::new() };
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
                name.strip_prefix(bootstrap::PRISTINE_BUNDLE_PREFIX)
                    .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()))
            })
        })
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

/// All self-verified candidates for each path, including entries left by older overlays.
#[derive(Default)]
pub struct Index(BTreeMap<String, Vec<Candidate>>);

struct Candidate {
    sha: String,
    bytes: Vec<u8>,
}

impl Index {
    /// Bytes the index holds: every path, SHA and payload buffer, with the vectors and records around them.
    pub fn bytes(&self) -> usize {
        self.0
            .iter()
            .map(|(path, entries)| {
                path.capacity()
                    + entries.capacity() * std::mem::size_of::<Candidate>()
                    + entries.iter().map(|c| c.sha.capacity() + c.bytes.capacity()).sum::<usize>()
                    + std::mem::size_of::<(String, Vec<Candidate>)>()
            })
            .sum()
    }

    /// Every payload whose framing, length and header SHA are valid.
    pub fn candidates(&self, path: &str) -> impl Iterator<Item = &[u8]> {
        self.0.get(path).into_iter().flatten().map(|entry| entry.bytes.as_slice())
    }

    /// A candidate must also match the manifest commitment, independent of file order.
    pub(super) fn verified(&self, path: &str, sha: &str) -> Option<&[u8]> {
        self.0.get(path)?.iter().find(|entry| entry.sha == sha).map(|entry| entry.bytes.as_slice())
    }

    fn into_unique(self) -> BTreeMap<String, Vec<u8>> {
        self.0
            .into_iter()
            .filter_map(|(path, entries)| {
                let [only] = <[_; 1]>::try_from(entries).ok()?;
                Some((path, only.bytes))
            })
            .collect()
    }
}

/// Parse each frame in isolation. The renderer chooses a separator absent from every payload.
fn parse(bytes: &[u8], index: &mut Index) {
    let Some(bytes) = bytes.strip_prefix(bootstrap::PRISTINE_BUNDLE_MAGIC.as_bytes()) else { return };
    let Some(end) = bytes.iter().position(|b| *b == b'\n') else { return };
    let Some((marker, records)) = bytes.split_at_checked(end + 1) else { return };
    let Some(id) = marker.strip_prefix(bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX.as_bytes()).and_then(|id| id.strip_suffix(b"\n")) else { return };
    if id.is_empty() || id.len() > usize::MAX.ilog10() as usize + 1 || !id.iter().all(u8::is_ascii_digit) {
        return;
    }
    let Some(mut remaining) = find_marker(records, marker).and_then(|first| records.get(first..)?.strip_prefix(marker)) else { return };
    while !remaining.is_empty() {
        let next = find_marker(remaining, marker);
        let (frame, rest) = remaining.split_at(next.unwrap_or(remaining.len()));
        if let Some((path, sha, payload)) = verified_frame(frame) {
            index.0.entry(path.to_string()).or_default().push(Candidate { sha: sha.to_string(), bytes: payload.to_vec() });
        }
        remaining = rest.strip_prefix(marker).unwrap_or_default();
    }
}

fn find_marker(bytes: &[u8], marker: &[u8]) -> Option<usize> {
    let first = marker.first()?;
    let mut tail = bytes;
    while let Some(start) = tail.iter().position(|byte| byte == first) {
        tail = tail.get(start..)?;
        if tail.starts_with(marker) {
            return Some(bytes.len() - tail.len());
        }
        (_, tail) = tail.split_first()?;
    }
    None
}

fn verified_frame(frame: &[u8]) -> Option<(&str, &str, &[u8])> {
    let end = frame.iter().position(|byte| *byte == b'\n')?;
    let (header, rest) = frame.split_at_checked(end)?;
    let mut fields = std::str::from_utf8(header).ok()?.split('\t');
    let (path, length, sha) = (fields.next()?, fields.next()?.parse::<usize>().ok()?, fields.next()?);
    let (payload, tail) = rest.strip_prefix(b"\n")?.split_at_checked(length)?;
    // Bytes after the closing marker may belong to a damaged following record.
    tail.strip_prefix(bootstrap::PRISTINE_BUNDLE_ENTRY_END.as_bytes())?;
    (fields.next().is_none() && safe_path(path) && crate::hex::sha256_hex(payload) == sha).then_some((path, sha, payload))
}

#[cfg(test)]
thread_local! {
    pub(super) static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Index every readable bundle. Invalid entries are absent, and framing damage is local to each entry.
pub fn index(root: &Path) -> Index {
    #[cfg(test)]
    INDEX_BUILDS.set(INDEX_BUILDS.get() + 1);
    let mut entries = Index::default();
    for path in paths(root) {
        if let Ok(bytes) = std::fs::read(path) {
            parse(&bytes, &mut entries);
        }
    }
    entries
}

/// Read unambiguous entries when an independent manifest is unavailable.
pub fn read(root: &Path) -> BTreeMap<String, Vec<u8>> {
    index(root).into_unique()
}

mod cache;
pub use cache::{cached, held_bytes, register_mem};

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
    entries.retain(|path, _| path != bootstrap::INDEX_FILE && !pinned.contains(&path.as_str()));
    // Keep payloads byte-identical, even when a file contains a delimiter used by a different bundle.
    let mut ordinal = 0usize;
    let marker = loop {
        let marker = format!("{}{ordinal}\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX);
        if entries.values().all(|payload| find_marker(payload, marker.as_bytes()).is_none()) {
            break marker;
        }
        ordinal += 1;
    };
    let preamble = format!("{}{marker}", bootstrap::PRISTINE_BUNDLE_MAGIC);
    let closing = bootstrap::PRISTINE_BUNDLE_ENTRY_END.as_bytes();
    let mut bundles = BTreeMap::new();
    let mut chunk = preamble.as_bytes().to_vec();
    for (name, bytes) in entries {
        let header = format!("{marker}{name}\t{}\t{}\n", bytes.len(), crate::hex::sha256_hex(&bytes));
        let entry_bytes = header
            .len()
            .checked_add(bytes.len())
            .and_then(|size| size.checked_add(closing.len()))
            .ok_or_else(|| io::Error::other(crate::defaults::render("doctor_msg.pristine_bundle_overflow", &[("path", &name)])))?;
        if preamble.len().checked_add(entry_bytes).is_none_or(|size| size > max_bytes) {
            return Err(io::Error::other(crate::defaults::render("doctor_msg.pristine_bundle_too_large", &[("path", &name), ("bytes", &max_bytes)])));
        }
        if chunk.len().checked_add(entry_bytes).is_none_or(|size| size > max_bytes) {
            bundles.insert(format!("{}{:0width$}", bootstrap::PRISTINE_BUNDLE_PREFIX, bundles.len(), width = bootstrap::PRISTINE_BUNDLE_NUMBER_WIDTH), chunk);
            chunk = preamble.as_bytes().to_vec();
        }
        chunk.extend_from_slice(header.as_bytes());
        chunk.extend_from_slice(&bytes);
        chunk.extend_from_slice(closing);
    }
    if chunk.len() > preamble.len() {
        bundles.insert(format!("{}{:0width$}", bootstrap::PRISTINE_BUNDLE_PREFIX, bundles.len(), width = bootstrap::PRISTINE_BUNDLE_NUMBER_WIDTH), chunk);
    }
    Ok(bundles)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn entry(path: &str, bytes: &[u8]) -> Vec<u8> {
        let mut entry = format!("{}0\n{path}\t{}\t{}\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX, bytes.len(), crate::hex::sha256_hex(bytes)).into_bytes();
        entry.extend_from_slice(bytes);
        entry.extend_from_slice(bootstrap::PRISTINE_BUNDLE_ENTRY_END.as_bytes());
        entry
    }

    fn preamble() -> Vec<u8> {
        format!("{}{}0\n", bootstrap::PRISTINE_BUNDLE_MAGIC, bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX).into_bytes()
    }

    #[test]
    fn backup_files_are_not_bundle_sources() {
        let temp = crate::testkit::TempDir::new("bundle-discovery");
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&pristine).unwrap();
        let name = format!("{}0001", bootstrap::PRISTINE_BUNDLE_PREFIX);
        let numbered = pristine.join(&name);
        std::fs::write(&numbered, []).unwrap();
        std::fs::write(pristine.join(format!("{name}.bak")), []).unwrap();
        assert_eq!(paths(&temp.0), vec![numbered]);
    }

    #[test]
    fn regression_middle_record_damage_keeps_neighbors() {
        let temp = crate::testkit::TempDir::new("bundle-damaged-middle");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        for (name, bytes) in [("a.toml", b"first".as_slice()), ("b.toml", b"middle"), ("c.toml", b"last")] {
            std::fs::write(edited.join(name), bytes).unwrap();
        }
        let (name, chunk) = render(&temp.0, &[], 1024).unwrap().pop_first().unwrap();
        let chunk = String::from_utf8(chunk).unwrap();
        for (old, replacement) in
            [("b.toml\t6\t", "bad header "), ("b.toml\t6\t", "b.toml\t500\t"), ("b.toml\t6\t", "b.toml\t1\t"), ("b.toml\t6\t", "b.toml\t10\t")]
        {
            assert!(chunk.contains(old));
            std::fs::write(pristine.join(&name), chunk.replacen(old, replacement, 1)).unwrap();
            let expected = BTreeMap::from([("a.toml".into(), b"first".to_vec()), ("c.toml".into(), b"last".to_vec())]);
            assert_eq!(read(&temp.0), expected, "middle header {replacement:?}");
        }
    }

    #[test]
    fn damaged_entry_delimiters_preserve_intact_neighbors() {
        let temp = crate::testkit::TempDir::new("bundle-damaged-delimiter");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        let original =
            BTreeMap::from([("a.toml".to_owned(), b"first".to_vec()), ("b.toml".to_owned(), b"middle".to_vec()), ("c.toml".to_owned(), b"last".to_vec())]);
        for (name, bytes) in &original {
            std::fs::write(edited.join(name), bytes).unwrap();
        }
        let (name, chunk) = render(&temp.0, &[], 1024).unwrap().pop_first().unwrap();
        let marker = format!("{}0\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX);
        let pristine_chunk = String::from_utf8(chunk).unwrap();
        for damaged in ["b.toml", "a.toml"] {
            let before = format!("{marker}{damaged}\t");
            assert!(pristine_chunk.contains(&before));
            let altered = pristine_chunk.replacen(&before, &format!("damaged delimiter\n{damaged}\t"), 1);
            std::fs::write(pristine.join(&name), altered).unwrap();
            let mut expected = original.clone();
            expected.remove(damaged);
            assert_eq!(read(&temp.0), expected, "damaged delimiter for {damaged}");
        }
    }

    #[test]
    fn regression_overlay_preserves_manifest_matching_candidate() {
        let temp = crate::testkit::TempDir::new("bundle-stale-overlay");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        let chunks: Vec<Vec<u8>> = [b"released".as_slice(), b"obsolete"]
            .into_iter()
            .map(|bytes| {
                std::fs::write(edited.join("engine.toml"), bytes).unwrap();
                render(&temp.0, &[], 1024).unwrap().pop_first().unwrap().1
            })
            .collect();
        let current = crate::hex::sha256_hex(b"released");
        let stale = crate::hex::sha256_hex(b"obsolete");
        for (first, second) in [(0, 1), (1, 0)] {
            for (slot, chunk) in [first, second].into_iter().enumerate() {
                let name = format!("{}{slot:0width$}", bootstrap::PRISTINE_BUNDLE_PREFIX, width = bootstrap::PRISTINE_BUNDLE_NUMBER_WIDTH);
                std::fs::write(pristine.join(name), &chunks[chunk]).unwrap();
            }
            for manifest in [format!("{current}  engine.toml\n"), format!("{stale}  engine.toml\n{current}  pristine/engine.toml\n")] {
                std::fs::write(crate::defaults::Manifest::path(&temp.0), manifest).unwrap();
                let manifest = crate::defaults::Manifest::load(&temp.0).unwrap();
                assert_eq!(manifest.verified_twin("engine.toml"), Some(b"released".to_vec()));
            }
        }
    }

    #[test]
    fn delimiter_like_payload_bytes_round_trip_unchanged() {
        let temp = crate::testkit::TempDir::new("bundle-embedded-delimiters");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        let mut payload = vec![0xff, 0];
        payload.extend_from_slice(bootstrap::PRISTINE_BUNDLE_ENTRY_END.as_bytes());
        for n in 0..3 {
            payload.extend_from_slice(format!("{}{n}\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX).as_bytes());
            payload.extend_from_slice(&entry("embedded.toml", b"header-like content"));
        }
        std::fs::write(edited.join("a.toml"), &payload).unwrap();
        std::fs::write(edited.join("b.toml"), b"independent").unwrap();
        for (name, chunk) in render(&temp.0, &[], 4096).unwrap() {
            std::fs::write(pristine.join(name), chunk).unwrap();
        }
        assert_eq!(read(&temp.0), BTreeMap::from([("a.toml".into(), payload), ("b.toml".into(), b"independent".to_vec())]));
    }

    #[test]
    fn generation_is_deterministic_greedy_and_round_trips_exact_bytes() {
        let temp = crate::testkit::TempDir::new("defaults-bundle-render");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        for (name, bytes) in
            [("c.toml", b"c\n".as_slice()), ("b.toml", b"b\n"), ("a.toml", b"a\n"), (bootstrap::INDEX_FILE, b"index"), ("pinned.toml", b"pinned")]
        {
            std::fs::write(edited.join(name), bytes).unwrap();
        }
        let max = preamble().len() + entry("a.toml", b"a\n").len() + entry("b.toml", b"b\n").len();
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
            let mut bytes = preamble();
            bytes.extend_from_slice(&first);
            bytes.extend_from_slice(format!("{}0\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX).as_bytes());
            bytes.extend_from_slice(&tail);
            let mut index = Index::default();
            parse(&bytes, &mut index);
            let entries = index.into_unique();
            assert_eq!(entries.len(), 1);
            assert_eq!(entries["first.toml"], b"first\nAH-PRISTINE\t1\n");
        }
    }

    #[test]
    fn bad_hashes_and_duplicates_are_ignored_but_other_entries_survive() {
        let mut bytes = preamble();
        bytes.extend_from_slice(&entry("duplicate.toml", b"one"));
        bytes.extend_from_slice(&entry("duplicate.toml", b"two"));
        for malformed in
            [b"bad.toml\t3\tinvalid\nbad".as_slice(), b"../unsafe.toml\t3\tinvalid\nbad", b"extra.toml\t3\tinvalid\textra\nbad", b"missing.toml\t3\nbad"]
        {
            bytes.extend_from_slice(format!("{}0\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX).as_bytes());
            bytes.extend_from_slice(malformed);
            bytes.extend_from_slice(bootstrap::PRISTINE_BUNDLE_ENTRY_END.as_bytes());
        }
        bytes.extend_from_slice(&entry("good.toml", b"good"));
        let mut index = Index::default();
        parse(&bytes, &mut index);
        let entries = index.into_unique();
        assert_eq!(entries, BTreeMap::from([("good.toml".to_string(), b"good".to_vec())]));
    }
}
