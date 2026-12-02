//! Explicit repair retrieves only content committed by the running engine's release inventory.
use crate::{bootstrap, defaults};
use ring::rand::SecureRandom;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) fn repair_store_from(root: &Path, release_root: Option<&Path>) -> Result<(), String> {
    repair(root, release_root).map_err(|error| format!("{error}; {}", bootstrap::DEFAULTS_REPAIR_SOURCE_HINT))
}

fn source_ref(version: &str) -> &str {
    let sha = version.split_once('+').map(|(_, suffix)| suffix.rsplit('.').next().unwrap_or(suffix));
    sha.filter(|sha| !sha.is_empty() && sha.bytes().all(|byte| byte.is_ascii_hexdigit())).unwrap_or(bootstrap::PRISTINE_RELEASE_TAG)
}

fn repair(root: &Path, release_root: Option<&Path>) -> Result<(), String> {
    if let Some(source) = release_root {
        defaults::Manifest::repair_store(source).map_err(|error| error.to_string())?;
        let bytes = std::fs::read(defaults::Manifest::path(source)).map_err(|error| error.to_string())?;
        return defaults::Manifest::restore_inventory(root, &bytes).map_err(|error| error.to_string());
    }
    if defaults::Manifest::repair_store(root).is_ok() {
        return Ok(());
    }
    let policy = defaults::recovery_policy(root).ok_or_else(|| bootstrap::RELEASE_REPAIR_CONFIG.to_string())?;
    let source = policy.get("source_url").and_then(toml::Value::as_str).ok_or_else(|| "source_url".to_string())?;
    let seconds = policy
        .get("total_timeout_s")
        .and_then(toml::Value::as_integer)
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| "total_timeout_s".to_string())?;
    let max_bytes = policy
        .get("max_bytes")
        .and_then(toml::Value::as_integer)
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| "max_bytes".to_string())?;
    let config = ureq::Agent::config_builder().proxy(None).max_redirects(0).build();
    let agent = ureq::Agent::new_with_config(config);
    let store = bootstrap::state_dir().map(|state| state.join(bootstrap::PRISTINE_STORE_DIR));
    repair_with(root, store, Duration::from_secs(seconds), max_bytes, |relative, timeout, limit| {
        let url = source.replace("{tag}", source_ref(crate::build_version())).replace("{path}", relative);
        let mut response = agent.get(&url).config().timeout_global(Some(timeout)).build().call().map_err(|error| format!("{relative}: {error}"))?;
        response.body_mut().with_config().limit(limit).read_to_vec().map_err(|error| format!("{relative}: {error}"))
    })
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, String> {
        let mut entropy = [0_u8; ring::digest::SHA256_OUTPUT_LEN];
        ring::rand::SystemRandom::new().fill(&mut entropy).map_err(|error| error.to_string())?;
        let path = std::env::temp_dir().join(format!("{}-{}", bootstrap::PRISTINE_STORE_DIR.replace('/', "-"), crate::hex::sha256_hex(&entropy)));
        std::fs::DirBuilder::new().mode(0o700).create(&path).map_err(|error| error.to_string())?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        crate::discard::harmless(std::fs::remove_dir_all(&self.0)); // keep: this private repair scratch directory is disposable
    }
}

fn repair_with(
    root: &Path,
    store: Option<PathBuf>,
    budget: Duration,
    mut remaining_bytes: u64,
    mut fetch: impl FnMut(&str, Duration, u64) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let start = Instant::now();
    let mut download = |relative: &str| {
        let timeout = budget.checked_sub(start.elapsed()).filter(|left| !left.is_zero()).ok_or_else(|| relative.to_string())?;
        if remaining_bytes == 0 {
            return Err(relative.to_string());
        }
        let bytes = fetch(relative, timeout, remaining_bytes)?;
        remaining_bytes = remaining_bytes.checked_sub(bytes.len() as u64).ok_or_else(|| relative.to_string())?;
        Ok(bytes)
    };
    let scratch = Scratch::new()?;
    let manifest_path = defaults::Manifest::path(Path::new(""));
    let local_text = std::fs::read(root.join(&manifest_path)).ok().filter(|bytes| crate::hex::sha256_hex(bytes) == bootstrap::PRISTINE_MANIFEST_SHA256);
    let bytes = match local_text {
        Some(bytes) => bytes,
        None => download(&manifest_path.to_string_lossy())?,
    };
    if crate::hex::sha256_hex(&bytes) != bootstrap::PRISTINE_MANIFEST_SHA256 {
        return Err(manifest_path.display().to_string());
    }
    let target = scratch.0.join(&manifest_path);
    std::fs::create_dir_all(target.parent().ok_or_else(|| manifest_path.display().to_string())?).map_err(|error| error.to_string())?;
    crate::atomic::write(target, bytes).map_err(|error| error.to_string())?;
    let manifest = defaults::Manifest::load_with_store(&scratch.0, store).ok_or_else(|| manifest_path.display().to_string())?;
    for relative in manifest.shipped_files() {
        if manifest.read_fallback(relative).is_some() {
            continue;
        }
        let path = Path::new(bootstrap::DEFAULTS_DIR).join(relative);
        let target = scratch.0.join(&path);
        std::fs::create_dir_all(target.parent().ok_or_else(|| relative.to_string())?).map_err(|error| error.to_string())?;
        let source_dirs = [bootstrap::DEFAULTS_DIR, bootstrap::PRISTINE_DIR];
        for directory in source_dirs {
            if let Ok(bytes) = std::fs::read(root.join(directory).join(relative)) {
                crate::atomic::write(&target, bytes).map_err(|error| error.to_string())?;
                if manifest.read_shipped(relative).is_some() {
                    break;
                }
            }
        }
        if manifest.read_shipped(relative).is_none() {
            crate::atomic::write(&target, download(&path.to_string_lossy())?).map_err(|error| error.to_string())?;
            if manifest.read_shipped(relative).is_none() {
                return Err(relative.to_string());
            }
        }
    }
    manifest.materialize().map_err(|error| error.to_string())?;
    let bytes = std::fs::read(scratch.0.join(&manifest_path)).map_err(|error| error.to_string())?;
    defaults::Manifest::restore_inventory(root, &bytes).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Scratch, PathBuf, PathBuf, PathBuf) {
        fn copy_tree(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap().flatten() {
                if entry.path().is_dir() {
                    copy_tree(&entry.path(), &to.join(entry.file_name()));
                } else {
                    std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
                }
            }
        }
        let scratch = Scratch::new().unwrap();
        let source = bootstrap::locate_root(None).unwrap();
        let root = scratch.0.join("plugin");
        copy_tree(&source.join("engine"), &root.join("engine"));
        let store = scratch.0.join("state").join(bootstrap::PRISTINE_STORE_DIR);
        std::fs::write(root.join(bootstrap::DEFAULTS_DIR).join(bootstrap::ENGINE_FILE), "[[[broken\n").unwrap();
        std::fs::remove_file(root.join(bootstrap::PRISTINE_DIR).join(bootstrap::ENGINE_FILE)).unwrap();
        (scratch, source, root, store)
    }

    #[test]
    fn source_revision_uses_clean_build_identity_and_release_tag_for_unpublished_edits() {
        assert_eq!(source_ref("0.3.40+topic.10d5f758"), "10d5f758");
        assert_eq!(source_ref("0.3.40+10d5f758"), "10d5f758");
        assert_eq!(source_ref("0.3.40+topic.10d5f758-dirty"), bootstrap::PRISTINE_RELEASE_TAG);
        assert_eq!(source_ref("0.3.40"), bootstrap::PRISTINE_RELEASE_TAG);
    }

    #[test]
    fn repair_fetches_only_missing_verified_release_bytes_without_changing_owner_files() {
        let (_scratch, source, root, store) = fixture();
        let mut fetched = Vec::new();
        repair_with(&root, Some(store.clone()), Duration::from_secs(10), 1024 * 1024, |path, _, _| {
            fetched.push(path.to_string());
            std::fs::read(source.join(path)).map_err(|error| error.to_string())
        })
        .unwrap();
        assert_eq!(fetched, [format!("{}/{}", bootstrap::DEFAULTS_DIR, bootstrap::ENGINE_FILE)]);
        let manifest = defaults::Manifest::load_with_store(&root, Some(store)).unwrap();
        assert_eq!(manifest.verified_twin(bootstrap::ENGINE_FILE), std::fs::read(source.join(bootstrap::DEFAULTS_DIR).join(bootstrap::ENGINE_FILE)).ok());
        assert_eq!(std::fs::read_to_string(root.join(bootstrap::DEFAULTS_DIR).join(bootstrap::ENGINE_FILE)).unwrap(), "[[[broken\n");
        assert!(!root.join(bootstrap::PRISTINE_DIR).join(bootstrap::ENGINE_FILE).exists());
    }

    #[test]
    fn repair_rejects_downloaded_bytes_outside_the_release_commitment() {
        let (_scratch, _source, root, store) = fixture();
        let error = repair_with(&root, Some(store), Duration::from_secs(10), 1024 * 1024, |_, _, _| Ok(b"unverified release bytes".to_vec())).unwrap_err();
        assert_eq!(error, bootstrap::ENGINE_FILE);
    }

    #[test]
    fn repair_restores_a_damaged_inventory_so_subsequent_loads_can_reach_the_store() {
        let (_scratch, source, root, store) = fixture();
        let path = defaults::Manifest::path(&root);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.lines().next().unwrap()).unwrap();
        let mut fetched = Vec::new();
        repair_with(&root, Some(store.clone()), Duration::from_secs(10), 1024 * 1024, |path, _, _| {
            fetched.push(path.to_string());
            std::fs::read(source.join(path)).map_err(|error| error.to_string())
        })
        .unwrap();
        assert_eq!(fetched.len(), 2, "only the inventory and missing engine bytes need downloading");
        assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes());
        let manifest = defaults::Manifest::load_with_store(&root, Some(store)).unwrap();
        assert!(manifest.verified_twin(bootstrap::ENGINE_FILE).is_some());
    }

    #[test]
    fn repair_bounds_all_downloads_with_one_deadline_and_byte_budget() {
        let (_scratch, source, root, store) = fixture();
        let mut calls = 0;
        let result = repair_with(&root, Some(store.clone()), Duration::ZERO, 1024 * 1024, |_, _, _| {
            calls += 1;
            Ok(Vec::new())
        });
        assert!(result.is_err());
        assert_eq!(calls, 0);
        let result =
            repair_with(&root, Some(store), Duration::from_secs(10), 1, |path, _, _| std::fs::read(source.join(path)).map_err(|error| error.to_string()));
        assert!(result.is_err());
    }
}
