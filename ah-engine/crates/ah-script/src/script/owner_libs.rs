//! Preserve pre-inventory owner modules once without rewriting shared owner configuration.
use super::*;
use std::collections::BTreeSet;

fn names(value: &Value) -> Option<BTreeSet<String>> {
    value.as_array()?.iter().map(|item| item.as_str().map(String::from)).collect()
}

fn from_layers(layers: &crate::cfgstore::Layers) -> Option<BTreeSet<String>> {
    let key = "script.owner_lib_files";
    // Generic settings coercion deliberately falls through on empty arrays. This inventory key gives []
    // an explicit meaning: disable extra owner modules, ahead of both config.toml and migration state.
    if !crate::cfgstore::locked(key) {
        let (section, name) = key.split_once('.')?;
        if let Some(files) = layers.settings.get(section).and_then(|section| section.get(name)).and_then(names) {
            return Some(files);
        }
    }
    let entry = defaults::all().iter().copied().find(|entry| entry.key == key)?;
    let resolved = crate::cfgstore::resolve_one(entry, layers, &|_| None);
    if resolved.source != crate::cfgstore::Source::Default || crate::cfgstore::locked(key) || !defaults::list("script.owner_lib_files").is_empty() {
        names(&resolved.value)
    } else {
        None
    }
}

fn legacy_files(layers: &crate::cfgstore::Layers) -> BTreeSet<String> {
    let fallback = defaults::list("script.lib_files").into_iter().map(String::from).collect();
    let Some(entry) = defaults::all().iter().copied().find(|entry| entry.key == "script.lib_files") else { return fallback };
    let resolved = crate::cfgstore::resolve_one(entry, layers, &|_| None);
    if resolved.source == crate::cfgstore::Source::Default { fallback } else { names(&resolved.value).unwrap_or(fallback) }
}

fn saved(path: &Path) -> std::io::Result<Option<BTreeSet<String>>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
    names(&value["owner_lib_files"]).map(Some).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))
}

fn discover(dir: &Path, ext: &str, legacy: &BTreeSet<String>) -> std::io::Result<BTreeSet<String>> {
    let entries = match std::fs::read_dir(dir.join(defaults::text("script.lib_dir"))) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return match std::fs::symlink_metadata(dir.join(defaults::text("script.lib_dir"))) {
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
                Err(other) => Err(other),
                Ok(_) => Err(error),
            };
        }
        Err(error) => return Err(error),
    };
    let retired = retired_lib_names(ext, std::time::Duration::ZERO);
    let shipped = release_lib_files();
    let mut files = BTreeSet::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(ext) && entry.metadata()?.is_file() && !shipped.contains(&name) && (!retired.contains(&name) || legacy.contains(&name)) {
            files.insert(name);
        }
    }
    Ok(files)
}

fn save_new(path: &Path, files: &BTreeSet<String>) -> std::io::Result<()> {
    use std::io::Write;
    let temporary = path.with_extension(format!("{}{}", defaults::text("atomic.tmp_suffix"), std::process::id()));
    let mut staged = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let result = (|| {
        staged.write_all(&serde_json::to_vec(&serde_json::json!({"owner_lib_files":files})).map_err(std::io::Error::other)?)?;
        staged.sync_all()?;
        // Publish once without replacing a snapshot another writer or the owner created concurrently.
        std::fs::hard_link(&temporary, path)
    })();
    crate::discard::logged("script_owner_lib_temp", std::fs::remove_file(&temporary));
    result
}

fn script_layers(paths: &crate::cfgstore::Paths) -> std::io::Result<crate::cfgstore::Layers> {
    let (layers, errors) = crate::cfgstore::load_layers_cold(paths);
    if let Some(error) = errors.into_iter().find(|e| e.file_error() || e.key().is_some_and(|k| k == "script" || k.starts_with("script."))) {
        // Both inspection and migration log the returned error.
        return Err(std::io::Error::other(error.brief()));
    }
    Ok(layers)
}

fn load(dir: &Path, ext: &str, adopt: bool) -> std::io::Result<BTreeSet<String>> {
    let home = dir
        .ancestors()
        .nth(Path::new(defaults::text("script.override_dir")).components().count())
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let state = home.join(defaults::text("paths.base_dir"));
    let paths = if defaults::env_var("home").as_deref() == home.to_str() {
        crate::cfgstore::Paths::from_env()
    } else {
        crate::cfgstore::Paths {
            user: state.join(defaults::text("paths.state_dir")).join(defaults::text("config.user_file")),
            settings: Some(state.join(defaults::text("config.settings_file"))),
        }
    };
    let layers = script_layers(&paths)?;
    if let Some(files) = from_layers(&layers) {
        return Ok(files);
    }
    let snapshot = state.join(defaults::text("script.owner_lib_migration_file"));
    if let Some(files) = saved(&snapshot)? {
        return Ok(files);
    }
    // Confirm the directory can be read before creating a marker, including an intentionally empty adoption set.
    let discovered = discover(dir, ext, &legacy_files(&layers))?;
    if !adopt || !home.is_dir() {
        return Ok(discovered);
    }
    std::fs::create_dir_all(&state)?;
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(state.join(defaults::text("script.owner_lib_migration_lock")))?;
    if !crate::health::flock(&lock, libc::LOCK_EX | libc::LOCK_NB) {
        return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
    }
    // Recheck every source under the lock before recording the existing owner set.
    let layers = script_layers(&paths)?;
    if let Some(files) = from_layers(&layers) {
        return Ok(files);
    }
    if let Some(files) = saved(&snapshot)? {
        return Ok(files);
    }
    let discovered = discover(dir, ext, &legacy_files(&layers))?;
    match save_new(&snapshot, &discovered) {
        Ok(()) => Ok(discovered),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => saved(&snapshot)?.ok_or(error),
        Err(error) => Err(error),
    }
}

fn migrate(dir: &Path, ext: &str) -> std::io::Result<BTreeSet<String>> {
    load(dir, ext, true)
}

/// Inspect the same first-run candidates without creating migration state or filling the runtime cache.
pub(super) fn inspect(ds: &[PathBuf], ext: &str) -> BTreeSet<String> {
    let shipped = shipped_logic_dir();
    let Some(dir) = ds.iter().find(|dir| shipped.as_deref() != Some(dir.as_path())) else { return BTreeSet::new() };
    match load(dir, ext, false) {
        Ok(files) => files,
        Err(error) => {
            crate::discard::note("script_owner_lib_migration", &defaults::render("script.msg_owner_lib_migration", &[("error", &error)]));
            BTreeSet::new()
        }
    }
}

pub(super) fn files(ds: &[PathBuf], ext: &str) -> BTreeSet<String> {
    // Rule evaluation is also used by read-only CLI verbs. Preview legacy modules without publishing adoption state.
    if crate::telemetry::emit::is_read_only() {
        return inspect(ds, ext);
    }
    use crate::mem::{BoundedCache, Spec};
    static CACHE: std::sync::OnceLock<BoundedCache<PathBuf, BTreeSet<String>>> = std::sync::OnceLock::new();
    let shipped = shipped_logic_dir();
    let Some(dir) = ds.iter().find(|dir| shipped.as_deref() != Some(dir.as_path())) else { return BTreeSet::new() };
    let cache = CACHE.get_or_init(|| {
        BoundedCache::new(
            crate::mem::global(),
            Spec::new(
                "script_owner_libs",
                "script.lib_inventory_cache_soft_bytes",
                "script.lib_inventory_cache_hard_bytes",
                "script.lib_inventory_cache_low_water_pct",
            )
            .with_entries("script.lib_inventory_cache_max_entries"),
        )
    });
    if let Some(files) = cache.get(dir) {
        return files;
    }
    let files = match migrate(dir, ext) {
        Ok(files) => files,
        Err(error) => {
            crate::discard::note("script_owner_lib_migration", &defaults::render("script.msg_owner_lib_migration", &[("error", &error)]));
            // A failed or concurrent config read cannot authorize a module excluded by an owner choice.
            return BTreeSet::new();
        }
    };
    let ttl = defaults::num("script.fingerprint_ttl_ms");
    if ttl > 0 {
        cache.insert_with_ttl(dir.clone(), files.clone(), library_set_bytes(dir, &files), Some(crate::health::now_ms().saturating_add(ttl)));
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let home = crate::tmpsweep::scratch("ah-owner-libs-", tag);
        let state = home.join(defaults::text("paths.base_dir"));
        let logic = home.join(defaults::text("script.override_dir"));
        std::fs::create_dir_all(logic.join(defaults::text("script.lib_dir"))).unwrap();
        (home, state, logic)
    }

    #[test]
    fn unrelated_skips_preserve_owner_libraries_but_script_or_file_errors_refuse_them() {
        let (_, state, logic) = setup("skips");
        let user = state.join(defaults::text("paths.state_dir")).join(defaults::text("config.user_file"));
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        let ext = defaults::text("script.ext");
        std::fs::write(&user, "daemon.removed = 1\nscript.owner_lib_files = ['99-config.js']").unwrap();
        assert_eq!(migrate(&logic, ext).unwrap(), BTreeSet::from(["99-config.js".to_owned()]));
        for bad in ["script.removed = 1", "script.owner_lib_files = true", "script = 3", "[broken"] {
            std::fs::write(&user, bad).unwrap();
            assert!(migrate(&logic, ext).is_err(), "{bad}");
        }
    }

    #[test]
    fn migration_preserves_existing_files_and_explicit_owner_choices_take_precedence() {
        let (_, state, logic) = setup("preserve");
        let lib = logic.join(defaults::text("script.lib_dir"));
        let source = "var owner = true;";
        std::fs::write(lib.join("99-owner.js"), source).unwrap();
        let user = state.join(defaults::text("paths.state_dir")).join(defaults::text("config.user_file"));
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        let original = "# owner comment\n[daemon]\nidle_exit_s = 12\n";
        std::fs::write(&user, original).unwrap();
        assert_eq!(migrate(&logic, defaults::text("script.ext")).unwrap(), BTreeSet::from(["99-owner.js".to_string()]));
        assert_eq!(std::fs::read_to_string(&user).unwrap(), original);
        assert_eq!(std::fs::read_to_string(lib.join("99-owner.js")).unwrap(), source);
        std::fs::write(state.join(defaults::text("config.settings_file")), r#"{"script":{"owner_lib_files":[]}}"#).unwrap();
        assert!(migrate(&logic, defaults::text("script.ext")).unwrap().is_empty());
        assert!(saved(&state.join(defaults::text("script.owner_lib_migration_file"))).unwrap().unwrap().contains("99-owner.js"));
    }

    #[test]
    fn an_explicit_empty_settings_list_overrides_owner_config_and_migration_state() {
        let (_, state, logic) = setup("empty-settings");
        std::fs::write(logic.join(defaults::text("script.lib_dir")).join("99-owner.js"), "var owner = true;").unwrap();
        assert!(migrate(&logic, defaults::text("script.ext")).unwrap().contains("99-owner.js"));
        let user = state.join(defaults::text("paths.state_dir")).join(defaults::text("config.user_file"));
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::fs::write(&user, "[script]\nowner_lib_files = [\"99-config.js\"]\n").unwrap();
        std::fs::write(state.join(defaults::text("config.settings_file")), r#"{"script":{"owner_lib_files":[]}}"#).unwrap();
        assert!(inspect(std::slice::from_ref(&logic), defaults::text("script.ext")).is_empty());
        assert!(files(&[logic], defaults::text("script.ext")).is_empty());
        assert!(saved(&state.join(defaults::text("script.owner_lib_migration_file"))).unwrap().unwrap().contains("99-owner.js"));
    }

    #[test]
    fn migration_never_overwrites_an_existing_invalid_snapshot() {
        let (_, state, logic) = setup("invalid");
        std::fs::write(logic.join(defaults::text("script.lib_dir")).join("99-owner.js"), "var owner = true;").unwrap();
        let snapshot = state.join(defaults::text("script.owner_lib_migration_file"));
        std::fs::write(&snapshot, "owner content").unwrap();
        assert!(migrate(&logic, defaults::text("script.ext")).is_err());
        assert_eq!(std::fs::read_to_string(snapshot).unwrap(), "owner content");
    }

    #[test]
    fn publishing_a_snapshot_never_replaces_an_owner_file_created_concurrently() {
        let (_, state, _) = setup("publish");
        let snapshot = state.join(defaults::text("script.owner_lib_migration_file"));
        std::fs::write(&snapshot, "owner content").unwrap();
        assert_eq!(save_new(&snapshot, &BTreeSet::new()).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(snapshot).unwrap(), "owner content");
    }

    #[test]
    fn read_only_inspection_previews_owner_files_and_runtime_still_adopts_them() {
        let (_, state, logic) = setup("read-only");
        std::fs::write(logic.join(defaults::text("script.lib_dir")).join("99-owner.js"), "var owner = true;").unwrap();
        let ds = [logic];
        let preview = inspect(&ds, defaults::text("script.ext"));
        assert!(preview.contains("99-owner.js"));
        assert!(!state.join(defaults::text("script.owner_lib_migration_file")).exists());
        assert!(!state.join(defaults::text("script.owner_lib_migration_lock")).exists());
        assert_eq!(files(&ds, defaults::text("script.ext")), preview);
        assert!(saved(&state.join(defaults::text("script.owner_lib_migration_file"))).unwrap().unwrap().contains("99-owner.js"));
    }

    #[test]
    fn a_clean_first_run_does_not_adopt_a_later_unlisted_library() {
        let (_, state, logic) = setup("empty");
        assert!(migrate(&logic, defaults::text("script.ext")).unwrap().is_empty());
        assert!(saved(&state.join(defaults::text("script.owner_lib_migration_file"))).unwrap().unwrap().is_empty());
        std::fs::write(logic.join(defaults::text("script.lib_dir")).join("99-later.js"), "throw new Error('unlisted');").unwrap();
        assert!(migrate(&logic, defaults::text("script.ext")).unwrap().is_empty());
    }
}
