//! Verified shipped defaults and their pristine twins: a loose or bundled twin is a fallback only while its SHA-256 matches the manifest. Reads
//! never write state.
use crate::bootstrap;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// SHA-256 commitments for every shipped defaults file and the released pinned fallback files.
pub struct Manifest {
    root: PathBuf,
    shipped: BTreeMap<String, String>,
    pinned: BTreeMap<String, String>,
    bundles: OnceLock<Arc<super::bundle::Index>>,
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
std::thread_local! {
    pub(super) static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
        #[cfg(test)]
        LOADS.update(|n| n + 1);
        let text = std::fs::read_to_string(Self::path(root)).ok()?;
        let mut manifest = Self { root: root.to_path_buf(), shipped: BTreeMap::new(), pinned: BTreeMap::new(), bundles: OnceLock::new() };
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
    /// the shipped SHA for any other. Verified loose twins take precedence over bundle entries. The bundle index is read once
    /// for this manifest, on its first bundle lookup. A twin from another release fails the check and is ignored.
    pub fn verified_twin(&self, relative: &str) -> Option<Vec<u8>> {
        let sha = self.pinned.get(relative).or_else(|| self.shipped.get(relative))?;
        self.read_verified(bootstrap::PRISTINE_DIR, relative, sha)
            .or_else(|| self.bundles.get_or_init(|| super::bundle::cached(&self.root)).verified(relative, sha).map(<[u8]>::to_vec))
    }

    /// Verified shipped bytes, otherwise the verified pristine twin.
    pub fn read_fallback(&self, relative: &str) -> Option<Vec<u8>> {
        self.read_shipped(relative).or_else(|| self.verified_twin(relative))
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

    #[test]
    fn fresh_manifests_share_one_bundle_index_per_fingerprint() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "defaults::manifest::tests::shared_bundle_index_child", "--format=terse", "--color=never"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;"),
            "the cache-count child did not run:\n{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    // Other tests replace the process-wide single-root cache, so measure it in a fresh process.
    #[test]
    #[ignore = "run only as the child of fresh_manifests_share_one_bundle_index_per_fingerprint"]
    fn shared_bundle_index_child() {
        let temp = crate::testkit::TempDir::new("shared-bundle-index");
        let edited = temp.0.join(bootstrap::DEFAULTS_DIR);
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&edited).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        std::fs::write(edited.join("engine.toml"), b"payload").unwrap();
        let sha = crate::hex::sha256_hex(b"payload");
        std::fs::write(Manifest::path(&temp.0), format!("{sha}  engine.toml\n")).unwrap();
        let bundles = super::super::bundle::render(&temp.0, &[], 1024).unwrap();
        let (name, bytes) = bundles.into_iter().next().unwrap();
        let path = pristine.join(name);
        std::fs::write(&path, bytes).unwrap();
        let before = super::super::bundle::INDEX_BUILDS.get();
        for _ in 0..3 {
            assert_eq!(Manifest::load(&temp.0).unwrap().verified_twin("engine.toml").as_deref(), Some(&b"payload"[..]));
        }
        assert_eq!(super::super::bundle::INDEX_BUILDS.get() - before, 1);
        std::fs::write(path, "incomplete").unwrap();
        assert!(Manifest::load(&temp.0).unwrap().verified_twin("engine.toml").is_none());
        assert_eq!(super::super::bundle::INDEX_BUILDS.get() - before, 2);
    }

    #[test]
    fn bundled_entries_are_indexed_once_per_manifest_load() {
        let temp = crate::testkit::TempDir::new("defaults-manifest-bundle-cache");
        let pristine = temp.0.join(bootstrap::PRISTINE_DIR);
        std::fs::create_dir_all(&pristine).unwrap();
        let bytes = b"verified payload";
        let sha = crate::hex::sha256_hex(bytes);
        std::fs::write(Manifest::path(&temp.0), format!("{sha}  engine.toml\n")).unwrap();
        let path = pristine.join(format!("{}0001", bootstrap::PRISTINE_BUNDLE_PREFIX));
        let marker = format!("{}0\n", bootstrap::PRISTINE_BUNDLE_ENTRY_PREFIX);
        let mut bundle = format!("{}{marker}{marker}engine.toml\t{}\t{sha}\n", bootstrap::PRISTINE_BUNDLE_MAGIC, bytes.len()).into_bytes();
        bundle.extend_from_slice(bytes);
        bundle.extend_from_slice(bootstrap::PRISTINE_BUNDLE_ENTRY_END.as_bytes());
        std::fs::write(&path, bundle).unwrap();
        let manifest = Manifest::load(&temp.0).unwrap();
        assert_eq!(manifest.verified_twin("engine.toml"), Some(bytes.to_vec()));
        std::fs::write(path, "truncated bundle").unwrap();
        assert_eq!(manifest.verified_twin("engine.toml"), Some(bytes.to_vec()), "the same load keeps its verified bundle index");
        assert!(Manifest::load(&temp.0).unwrap().verified_twin("engine.toml").is_none(), "a new load observes changed bundle bytes");
    }
}
