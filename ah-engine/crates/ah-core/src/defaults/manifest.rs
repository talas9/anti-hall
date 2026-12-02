//! Verified shipped defaults, pristine twins and a content-addressed store. Reads never write state; explicit materialization
//! only publishes shipped bytes whose SHA-256 matches the manifest.
use crate::bootstrap;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

/// SHA-256 commitments for every shipped defaults file and the released pinned fallback files.
pub struct Manifest {
    root: PathBuf,
    digest: String,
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
        let mut manifest =
            Self { digest: crate::hex::sha256_hex(text.as_bytes()), root: root.to_path_buf(), shipped: BTreeMap::new(), pinned: BTreeMap::new(), store };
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

    /// A missing bootstrap index can be discovered through its exact release-bound twin or stored object.
    pub fn has_release_index(&self) -> bool {
        self.digest == bootstrap::PRISTINE_MANIFEST_SHA256 && self.verified_twin(bootstrap::INDEX_FILE).is_some()
    }

    /// Paths whose metadata can change a verified fallback. Reading this list writes nothing.
    pub fn store_files(&self) -> Vec<PathBuf> {
        let Some(store) = &self.store else { return Vec::new() };
        std::iter::once(store.clone()).chain(self.shipped.values().map(|sha| store.join(sha))).collect()
    }

    /// Preserve the complete shipped set. Every absent or corrupt object must be recoverable from manifest-verified
    /// shipped bytes. An incomplete set or unsafe store path fails installation before a tree can become active.
    pub fn materialize(&self) -> std::io::Result<()> {
        if self.digest != bootstrap::PRISTINE_MANIFEST_SHA256 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, Self::path(&self.root).display().to_string()));
        }
        let store = self.store.as_deref().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, bootstrap::PRISTINE_STORE_DIR))?;
        let dir = StoreDir::open(store, true)?;
        for (relative, sha) in &self.shipped {
            if dir.read(sha)?.is_some_and(|bytes| crate::hex::sha256_hex(&bytes) == *sha) {
                continue;
            }
            let bytes = self
                .read_shipped(relative)
                .or_else(|| self.read_verified(bootstrap::PRISTINE_DIR, relative, sha))
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, relative.clone()))?;
            dir.write(sha, &bytes)?;
        }
        Ok(())
    }

    /// Restore the current engine's store from a release tree whose complete manifest matches this engine release.
    /// Intended for an explicit repair. Source files and owner edits are never changed.
    pub fn repair_store(release_root: &Path) -> std::io::Result<()> {
        Self::load(release_root)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, Self::path(release_root).display().to_string()))?
            .materialize()
    }

    /// Restore the release inventory during an explicit repair, after verifying this engine's complete commitment.
    /// Publication uses the same descriptor-relative, no-follow protocol as the object store.
    pub fn restore_inventory(root: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let path = Self::path(root);
        if crate::hex::sha256_hex(bytes) != bootstrap::PRISTINE_MANIFEST_SHA256 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, path.display().to_string()));
        }
        let parent = path.parent().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let name = path.file_name().and_then(|name| name.to_str()).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let dir = StoreDir::open(parent, true)?;
        if dir.read(name)?.as_deref() != Some(bytes) {
            dir.write(name, bytes)?;
        }
        Ok(())
    }

    fn read_object(&self, sha: &str) -> Option<Vec<u8>> {
        let dir = StoreDir::open(self.store.as_deref()?, false).ok()?;
        let bytes = dir.read(sha).ok()??;
        (crate::hex::sha256_hex(&bytes) == sha).then_some(bytes)
    }

    fn read_verified(&self, dir: &str, relative: &str, sha: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.root.join(dir).join(relative)).ok()?;
        (crate::hex::sha256_hex(&bytes) == sha).then_some(bytes)
    }
}

/// An opened store directory keeps reads, staging and publication relative to the checked directory even if a path
/// component is replaced concurrently. Every component below the trusted filesystem root is opened without following links.
struct StoreDir(File);

impl StoreDir {
    fn open(path: &Path, create: bool) -> std::io::Result<Self> {
        let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
        // The filesystem root is the trust anchor. macOS exposes root-owned aliases such as /tmp and /var.
        // Resolve only a root-owned first component, then open every descendant through no-follow descriptors.
        let mut components = absolute.components();
        let _ = components.next();
        let first = components.next().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let root_component = Path::new("/").join(first.as_os_str());
        let absolute = match std::fs::symlink_metadata(&root_component) {
            Ok(metadata) if metadata.file_type().is_symlink() && metadata.uid() == 0 => Path::new("/").join(std::fs::read_link(root_component)?).join(components.as_path()),
            _ => absolute,
        };
        let path = absolute.as_path();
        let mut dir = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW).open("/")?;
        let relative = path.strip_prefix("/").map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, path.display().to_string()));
            };
            let name = CString::new(name.as_bytes())?;
            match Self::open_at(&dir, &name, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW) {
                Ok(next) => dir = next,
                Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                    // SAFETY: dir is live and name is NUL-terminated, with no interior NUL.
                    let made = unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) };
                    if made < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists {
                        return Err(std::io::Error::last_os_error());
                    }
                    dir = Self::open_at(&dir, &name, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW)?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Self(dir))
    }

    fn open_at(dir: &File, name: &CStr, flags: libc::c_int) -> std::io::Result<File> {
        // SAFETY: dir is live and name is NUL-terminated. The returned descriptor is newly owned by this call.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags | libc::O_CLOEXEC, 0o600) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: openat returned this valid descriptor and no other owner was constructed.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn read(&self, sha: &str) -> std::io::Result<Option<Vec<u8>>> {
        let name = CString::new(sha)?;
        let mut file = match Self::open_at(&self.0, &name, libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, sha.to_string()));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn write(&self, sha: &str, bytes: &[u8]) -> std::io::Result<()> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let stage = CString::new(format!("{sha}.{}.{sequence}{}", std::process::id(), bootstrap::TMP_SUFFIX))?;
        self.write_staged(sha, bytes, &stage)
    }

    fn write_staged(&self, sha: &str, bytes: &[u8], stage: &CStr) -> std::io::Result<()> {
        let target = CString::new(sha)?;
        // O_EXCL is create_new: a pre-existing file or link is an error and is left untouched.
        let mut file = Self::open_at(&self.0, stage, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW)?;
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            // SAFETY: both names are NUL-terminated and relative to the same live directory descriptor.
            if unsafe { libc::renameat(self.0.as_raw_fd(), stage.as_ptr(), self.0.as_raw_fd(), target.as_ptr()) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
            self.0.sync_all()
        })();
        if result.is_err() {
            // SAFETY: only our successfully created staging name is removed, relative to the same live descriptor.
            let _ = unsafe { libc::unlinkat(self.0.as_raw_fd(), stage.as_ptr(), 0) };
        }
        result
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

    fn released_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall")
    }

    fn engine_bytes() -> Vec<u8> {
        std::fs::read(released_root().join(bootstrap::DEFAULTS_DIR).join("engine.toml")).unwrap()
    }

    fn store_fixture(tag: &str) -> (crate::testkit::TempDir, Manifest, PathBuf) {
        fn copy_tree(source: &Path, target: &Path) {
            std::fs::create_dir_all(target).unwrap();
            for entry in std::fs::read_dir(source).unwrap() {
                let entry = entry.unwrap();
                if entry.path().is_dir() {
                    copy_tree(&entry.path(), &target.join(entry.file_name()));
                } else {
                    std::fs::copy(entry.path(), target.join(entry.file_name())).unwrap();
                }
            }
        }
        let temp = crate::testkit::TempDir::new(tag);
        let source = released_root();
        copy_tree(&source.join(bootstrap::DEFAULTS_DIR), &temp.0.join(bootstrap::DEFAULTS_DIR));
        let path = Manifest::path(&temp.0);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(Manifest::path(&source), path).unwrap();
        let store = temp.0.join("parent/state").join(bootstrap::PRISTINE_STORE_DIR);
        let manifest = Manifest::load_with_store(&temp.0, Some(store.clone())).unwrap();
        (temp, manifest, store)
    }

    #[test]
    fn materialization_creates_missing_state_parents_and_reuses_verified_objects() {
        let (temp, mut manifest, _) = store_fixture("defaults-store-nested");
        let store = temp.0.join("missing/parents/state").join(bootstrap::PRISTINE_STORE_DIR);
        manifest.store = Some(store.clone());
        manifest.materialize().unwrap();
        let sha = crate::hex::sha256_hex(&engine_bytes());
        assert_eq!(std::fs::read(store.join(&sha)).unwrap(), engine_bytes());
        std::fs::write(manifest.root.join(bootstrap::DEFAULTS_DIR).join("engine.toml"), b"owner edit").unwrap();
        manifest.materialize().unwrap();
        assert_eq!(manifest.read_object(&sha).unwrap(), engine_bytes());
    }

    #[test]
    fn materialization_requires_every_shipped_object() {
        let (_temp, manifest, store) = store_fixture("defaults-store-complete");
        std::fs::write(manifest.root.join(bootstrap::DEFAULTS_DIR).join("engine.toml"), b"edited").unwrap();
        assert_eq!(manifest.materialize().unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert!(!store.join(crate::hex::sha256_hex(&engine_bytes())).exists());
    }

    #[test]
    fn materialization_accepts_only_shipped_digest_verified_twins() {
        let (_temp, manifest, store) = store_fixture("defaults-store-twin-source");
        let edited = manifest.root.join(bootstrap::DEFAULTS_DIR).join("engine.toml");
        let twin = manifest.root.join(bootstrap::PRISTINE_DIR).join("engine.toml");
        std::fs::write(&edited, b"owner edit").unwrap();
        std::fs::write(&twin, engine_bytes()).unwrap();
        manifest.materialize().unwrap();
        assert_eq!(std::fs::read(store.join(crate::hex::sha256_hex(&engine_bytes()))).unwrap(), engine_bytes());
        assert_eq!(std::fs::read(edited).unwrap(), b"owner edit");
    }

    #[test]
    fn materialization_rejects_a_truncated_release_manifest() {
        let temp = crate::testkit::TempDir::new("defaults-store-truncated-inventory");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall");
        let text = std::fs::read_to_string(Manifest::path(&source)).unwrap();
        let first = text.lines().next().unwrap();
        let (_, relative) = first.split_once("  ").unwrap();
        let path = Manifest::path(&temp.0);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("{first}\n")).unwrap();
        let shipped = temp.0.join(bootstrap::DEFAULTS_DIR).join(relative);
        std::fs::create_dir_all(shipped.parent().unwrap()).unwrap();
        std::fs::copy(source.join(bootstrap::DEFAULTS_DIR).join(relative), shipped).unwrap();
        let store = temp.0.join("parent/state").join(bootstrap::PRISTINE_STORE_DIR);
        let manifest = Manifest::load_with_store(&temp.0, Some(store.clone())).unwrap();
        assert_eq!(manifest.materialize().unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert!(!store.exists(), "inventory rejection must precede store writes");
    }

    #[test]
    fn explicit_inventory_repair_accepts_only_the_complete_release_commitment() {
        let (_temp, manifest, _store) = store_fixture("defaults-inventory-repair");
        let bytes = std::fs::read(Manifest::path(&released_root())).unwrap();
        let path = Manifest::path(&manifest.root);
        let truncated = format!("{}\n", std::str::from_utf8(&bytes).unwrap().lines().next().unwrap());
        std::fs::write(&path, &truncated).unwrap();
        assert!(Manifest::restore_inventory(&manifest.root, truncated.as_bytes()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), truncated);
        Manifest::restore_inventory(&manifest.root, &bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        Manifest::load_with_store(&manifest.root, manifest.store.clone()).unwrap().materialize().unwrap();
    }

    #[test]
    fn store_directory_parent_components_are_never_followed() {
        let temp = crate::testkit::TempDir::new("defaults-store-parent-descriptor");
        let target = crate::testkit::TempDir::new("defaults-store-parent-target");
        let existing = target.0.join("state").join(bootstrap::PRISTINE_STORE_DIR);
        std::fs::create_dir_all(&existing).unwrap();
        let parent = temp.0.join("parent-link");
        std::os::unix::fs::symlink(&target.0, &parent).unwrap();
        let path = parent.join("state").join(bootstrap::PRISTINE_STORE_DIR);
        assert!(StoreDir::open(&path, false).is_err(), "opening an existing store must reject a symlink in its parent path");
        assert!(std::fs::read_dir(existing).unwrap().next().is_none(), "a read-only directory check never writes objects");
    }

    #[test]
    fn materialization_refuses_symlinked_store_directories() {
        for ancestor in 0..=Path::new(bootstrap::PRISTINE_STORE_DIR).components().count() + 1 {
            let (_temp, manifest, store) = store_fixture("defaults-store-symlink-dir");
            let outside_dir = crate::testkit::TempDir::new("defaults-store-private-sibling");
            let outside = outside_dir.0.clone();
            let link = store.ancestors().nth(ancestor).unwrap();
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, link).unwrap();
            let error = manifest.materialize().unwrap_err();
            assert!(matches!(error.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)));
            assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
            assert!(manifest.read_object(&crate::hex::sha256_hex(&engine_bytes())).is_none());
        }
    }

    #[test]
    fn materialization_and_reads_refuse_symlinked_objects() {
        let (temp, manifest, store) = store_fixture("defaults-store-symlink-object");
        std::fs::create_dir_all(&store).unwrap();
        let target = temp.0.join("private-target");
        std::fs::write(&target, engine_bytes()).unwrap();
        let sha = crate::hex::sha256_hex(&engine_bytes());
        std::os::unix::fs::symlink(&target, store.join(&sha)).unwrap();
        assert_eq!(manifest.materialize().unwrap_err().raw_os_error(), Some(libc::ELOOP));
        assert!(manifest.read_object(&sha).is_none());
        assert_eq!(std::fs::read(target).unwrap(), engine_bytes());
    }

    #[test]
    fn materialization_refuses_existing_staging_symlinks() {
        let (temp, _manifest, store) = store_fixture("defaults-store-symlink-stage");
        std::fs::create_dir_all(&store).unwrap();
        let target = temp.0.join("private-stage-target");
        std::fs::write(&target, b"keep private bytes").unwrap();
        let sha = crate::hex::sha256_hex(&engine_bytes());
        let stage = CString::new(format!("{sha}.private-stage{}", bootstrap::TMP_SUFFIX)).unwrap();
        std::os::unix::fs::symlink(&target, store.join(std::ffi::OsStr::from_bytes(stage.to_bytes()))).unwrap();
        let dir = StoreDir::open(&store, false).unwrap();
        assert_eq!(dir.write_staged(&sha, &engine_bytes(), &stage).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(target).unwrap(), b"keep private bytes");
        assert!(!store.join(sha).exists());
    }
}
