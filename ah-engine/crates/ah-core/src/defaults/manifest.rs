//! Verified shipped defaults and the explicitly pinned pristine fallbacks. Reads never write state.
use crate::bootstrap;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// SHA-256 commitments for every shipped defaults file and the released pinned fallback files.
pub struct Manifest {
    root: PathBuf,
    shipped: BTreeMap<String, String>,
    pinned: BTreeMap<String, String>,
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

    /// Read a complete manifest. Malformed or duplicate entries reject the manifest in full.
    pub fn load(root: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(root)).ok()?;
        let mut manifest = Self { root: root.to_path_buf(), shipped: BTreeMap::new(), pinned: BTreeMap::new() };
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

    /// Verified shipped bytes, otherwise the verified pinned released fallback.
    pub fn read_fallback(&self, relative: &str) -> Option<Vec<u8>> {
        self.read_shipped(relative).or_else(|| self.read_pristine(relative))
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
