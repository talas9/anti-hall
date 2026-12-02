//! Verified shipped defaults, pristine twins and a content-addressed store. Reads never write state; explicit materialization
//! only publishes shipped bytes whose SHA-256 matches the manifest.
use crate::bootstrap;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// SHA-256 commitments for every shipped defaults file and the released pinned fallback files.
pub struct Manifest {
    root: PathBuf,
    shipped: BTreeMap<String, String>,
    pinned: BTreeMap<String, String>,
    store: Option<PathBuf>,
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
}

impl Manifest {
    /// The SHA-256 companion to the pristine bootstrap index.
    pub fn path(root: &Path) -> PathBuf {
        root.join(bootstrap::PRISTINE_DIR).join(bootstrap::INDEX_FILE).with_extension("sha256")
    }

    /// The manifest text for the plugin at `root`: one `<sha256>  <path>` line per file below the defaults directory (by
    /// relative path), then one `<sha256>  pristine/<path>` line per pinned pristine file (`pinned` plus the bootstrap index,
    /// sorted). The one generator: `ah-regen` writes it and the drift test compares against it. Reads only.
    pub fn render(root: &Path, pinned: &[&str]) -> std::io::Result<String> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
            for e in std::fs::read_dir(dir)? {
                let p = e?.path();
                if p.is_dir() {
                    walk(base, &p, out)?;
                } else if let Ok(rel) = p.strip_prefix(base) {
                    out.push(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
                }
            }
            Ok(())
        }
        let (shipped_dir, pristine_dir) = (root.join(bootstrap::DEFAULTS_DIR), root.join(bootstrap::PRISTINE_DIR));
        let mut shipped = Vec::new();
        walk(&shipped_dir, &shipped_dir, &mut shipped)?;
        shipped.sort();
        let mut pins: Vec<&str> = pinned.iter().copied().chain([bootstrap::INDEX_FILE]).collect();
        pins.sort_unstable();
        pins.dedup();
        let mut text = String::new();
        for name in &shipped {
            text.push_str(&format!("{}  {name}\n", crate::hex::sha256_hex(&std::fs::read(shipped_dir.join(name))?)));
        }
        for name in pins {
            text.push_str(&format!("{}  pristine/{name}\n", crate::hex::sha256_hex(&std::fs::read(pristine_dir.join(name))?)));
        }
        Ok(text)
    }

    /// Read a complete manifest. Malformed or duplicate entries reject the manifest in full.
    pub fn load(root: &Path) -> Option<Self> {
        Self::load_with_store(root, bootstrap::state_dir().map(|d| d.join(bootstrap::PRISTINE_STORE_DIR)))
    }

    /// Read with an explicitly chosen objects directory, for an install target or an isolated caller. `None` disables the store.
    pub fn load_with_store(root: &Path, store: Option<PathBuf>) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(root)).ok()?;
        let mut manifest = Self { root: root.to_path_buf(), shipped: BTreeMap::new(), pinned: BTreeMap::new(), store };
        for line in text.lines() {
            let (sha, path) = line.split_once("  ")?;
            if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) || !safe_path(path) {
                return None;
            }
            let (entries, relative) = match path.strip_prefix("pristine/") {
                Some(relative) if safe_path(relative) => (&mut manifest.pinned, relative),
                Some(_) => return None,
                None => (&mut manifest.shipped, path),
            };
            if entries.insert(relative.to_string(), sha.to_string()).is_some() {
                return None;
            }
        }
        if manifest.shipped.is_empty() || manifest.pinned.keys().any(|path| !manifest.shipped.contains_key(path)) {
            return None;
        }
        Some(manifest)
    }

    /// Every path committed as shipped defaults, relative to the defaults directory.
    pub fn shipped_files(&self) -> impl Iterator<Item = &str> {
        self.shipped.keys().map(String::as_str)
    }

    /// Every explicitly pinned path relative to the pristine defaults directory.
    pub fn pinned_files(&self) -> impl Iterator<Item = &str> {
        self.pinned.keys().map(String::as_str)
    }

    /// Whether these bytes equal the manifest's shipped bytes for this file.
    pub fn matches(&self, relative: &str, bytes: &[u8]) -> bool {
        self.matches_sha256(relative, &crate::hex::sha256_hex(bytes))
    }

    /// Whether a digest computed from loaded bytes equals this file's committed shipped SHA.
    pub fn matches_sha256(&self, relative: &str, sha256: &str) -> bool {
        self.shipped.get(relative).is_some_and(|sha| sha == sha256)
    }

    /// Read the editable file only when it still equals its shipped SHA.
    pub fn read_shipped(&self, relative: &str) -> Option<Vec<u8>> {
        let sha = self.shipped.get(relative)?;
        self.read_verified(bootstrap::DEFAULTS_DIR, relative, sha)
    }

    /// Read a pristine file only when explicitly pinned and equal to its pinned SHA.
    pub fn read_pristine(&self, relative: &str) -> Option<Vec<u8>> {
        let sha = self.pinned.get(relative)?;
        self.read_verified(bootstrap::PRISTINE_DIR, relative, sha)
    }

    /// The pristine twin of a file, only when its bytes are the ones this manifest commits to: the pinned SHA for a pinned file,
    /// the shipped SHA for any other. A twin an overlay sync left behind from another release fails the check and is ignored.
    /// When the twin cannot answer, read the verified shipped object from the store.
    pub fn verified_twin(&self, relative: &str) -> Option<Vec<u8>> {
        let sha = self.pinned.get(relative).or_else(|| self.shipped.get(relative))?;
        self.read_verified(bootstrap::PRISTINE_DIR, relative, sha).or_else(|| self.read_object(self.shipped.get(relative)?))
    }

    /// Verified shipped bytes, otherwise the verified pristine twin.
    pub fn read_fallback(&self, relative: &str) -> Option<Vec<u8>> {
        self.read_shipped(relative).or_else(|| self.verified_twin(relative))
    }

    /// Paths whose metadata can change a verified fallback. Reading this list writes nothing.
    pub fn store_files(&self) -> Vec<PathBuf> {
        let Some(store) = &self.store else { return Vec::new() };
        std::iter::once(store.clone()).chain(self.shipped.values().map(|sha| store.join(sha))).collect()
    }

    /// Keep only manifest-verified shipped bytes. Existing objects are verified too, so a corrupt object can be repaired from
    /// intact shipped bytes. No object is removed, and concurrent writers publish identical bytes atomically.
    pub fn materialize(&self) -> std::io::Result<()> {
        self.materialize_files(false)
    }

    /// On a thin-client load, fill only sources whose shipped pristine twin is absent or invalid. Install, update and daemon
    /// startup use [`Self::materialize`] eagerly for the complete shipped set.
    pub fn materialize_missing_twins(&self) -> std::io::Result<()> {
        self.materialize_files(true)
    }

    fn materialize_files(&self, missing_twins_only: bool) -> std::io::Result<()> {
        let Some(store) = &self.store else { return Ok(()) };
        for (relative, sha) in &self.shipped {
            let twin_sha = self.pinned.get(relative).unwrap_or(sha);
            if (missing_twins_only && self.read_verified(bootstrap::PRISTINE_DIR, relative, twin_sha).is_some()) || self.read_object(sha).is_some() {
                continue;
            }
            let Some(bytes) = self.read_shipped(relative) else { continue };
            std::fs::create_dir_all(store)?;
            crate::atomic::write_styled(store.join(sha), bytes, crate::atomic::Style { bootstrap: true, ..crate::atomic::Style::default() })?;
        }
        Ok(())
    }

    fn read_object(&self, sha: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.store.as_ref()?.join(sha)).ok()?;
        (crate::hex::sha256_hex(&bytes) == sha).then_some(bytes)
    }

    fn read_verified(&self, dir: &str, relative: &str, sha: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.root.join(dir).join(relative)).ok()?;
        (crate::hex::sha256_hex(&bytes) == sha).then_some(bytes)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn malformed_manifests_fail_closed() {
        let temp = crate::testkit::TempDir::new("defaults-manifest-malformed");
        let manifest = Manifest::path(&temp.0);
        std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        let sha = crate::hex::sha256_hex(b"shipped");
        let valid = format!("{sha}  engine.toml\n{sha}  pristine/engine.toml\n");
        std::fs::write(&manifest, &valid).unwrap();
        assert!(Manifest::load(&temp.0).is_some());
        let mut invalid =
            vec![String::new(), "invalid  engine.toml\n".to_string(), format!("{valid}{sha}  engine.toml\n"), format!("{sha}  pristine/engine.toml\n")];
        for path in ["../engine.toml", "/engine.toml", "harness//orca.toml", "harness/./orca.toml", "harness/../orca.toml", "pristine/../engine.toml"] {
            invalid.push(format!("{valid}{sha}  {path}\n"));
        }
        for text in invalid {
            std::fs::write(&manifest, &text).unwrap();
            assert!(Manifest::load(&temp.0).is_none(), "accepted malformed manifest {text:?}");
        }
    }
}
