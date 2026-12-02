//! The shipped-byte store keeps the fallback available after non-pinned twins disappear. Every engine process receives a
//! private HOME, plugin root and state directory, so an installed plugin or an earlier test cannot supply a fallback.
#![allow(clippy::unwrap_used, clippy::expect_used)] // test failures report the complete operation that failed

use crate::common::{TempDir, testtmp};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

struct Fixture {
    root: TempDir,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = TempDir::at(testtmp::path(format!("ah-defaults-store-{tag}-{}", std::process::id())));
        let source = crate::common::plugin_root();
        copy_tree(&source.join("engine"), &root.join("plugin/engine"));
        copy_tree(&source.join("hooks"), &root.join("plugin/hooks"));
        std::fs::create_dir_all(root.join("home")).unwrap();
        let manifest = ah_engine::defaults::Manifest::load(&source).unwrap();
        // Simulate step 4 only inside this fixture. The pinned released files, bootstrap index and SHA manifest stay.
        for name in manifest.shipped_files().filter(|name| !manifest.pinned_files().any(|pinned| pinned == *name)) {
            std::fs::remove_file(root.join("plugin/engine/defaults.pristine").join(name)).unwrap();
        }
        Self { root }
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn plugin(&self) -> PathBuf {
        self.root.join("plugin")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        command
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.root.join("home"))
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_PLUGIN_ROOT", self.plugin())
            .env("AH_ENGINE_NOSPAWN", "1")
            .current_dir(&*self.root);
        command
    }

    fn hook(&self) -> Output {
        let mut child = self
            .command(&["hook", "--event", "Notification", "--host", "claude"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"{}").unwrap();
        child.wait_with_output().unwrap()
    }

    fn seed(&self) {
        let out = self.hook();
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(self.object("engine.toml").is_file(), "startup must preserve the verified shipped engine.toml");
        std::fs::remove_dir_all(self.state().join(ah_engine::bootstrap::LKG_DIR)).unwrap();
        std::fs::remove_file(self.state().join(ah_engine::bootstrap::CACHE_FILE)).unwrap();
    }

    fn object(&self, relative: &str) -> PathBuf {
        let text = std::fs::read_to_string(ah_engine::defaults::Manifest::path(&self.plugin())).unwrap();
        let sha = text
            .lines()
            .find_map(|line| {
                let (sha, name) = line.split_once("  ")?;
                (name == relative).then_some(sha)
            })
            .expect("a manifest entry for the tested file");
        self.state().join(ah_engine::bootstrap::PRISTINE_STORE_DIR).join(sha)
    }

    fn break_edited(&self) {
        std::fs::write(self.plugin().join("engine/defaults/engine.toml"), "[[[broken\n").unwrap();
    }

    fn events(&self) -> String {
        std::fs::read_dir(self.state())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".log"))
            .map(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default())
            .collect()
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &target);
        } else {
            std::fs::copy(path, target).unwrap();
        }
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (String, std::time::SystemTime)> {
    fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, (String, std::time::SystemTime)>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    (ah_engine::hex::sha256_hex(&std::fs::read(&path).unwrap()), entry.metadata().unwrap().modified().unwrap()),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

fn assert_unchanged(root: &Path, before: &BTreeMap<PathBuf, (String, std::time::SystemTime)>, reason: &str) {
    let after = snapshot(root);
    let changed: std::collections::BTreeSet<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .map(|path| format!("{} (before {:?}, after {:?})", path.display(), before.get(path), after.get(path)))
        .collect();
    assert!(changed.is_empty(), "{reason}: changed paths {changed:?}");
}

#[test]
fn broken_edited_defaults_without_lkg_load_from_the_store_after_all_non_pinned_twins_are_deleted() {
    let fixture = Fixture::new("fallback");
    fixture.seed();
    fixture.break_edited();
    let out = fixture.hook();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let events = fixture.events();
    assert!(events.contains("engine.toml") && events.contains("using the pristine copy"), "{events}");
}

#[test]
fn a_missing_store_entry_fails_closed_and_doctor_names_the_file() {
    let fixture = Fixture::new("missing");
    fixture.seed();
    std::fs::remove_file(fixture.object("engine.toml")).unwrap();
    fixture.break_edited();
    let out = fixture.hook();
    assert_eq!(out.status.code(), Some(75), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("engine.toml") && err.contains("no pristine copy"), "{err}");
    let events = fixture.events();
    assert!(events.contains("defaults_no_pristine") && events.contains("engine.toml"), "{events}");
    assert!(!fixture.state().join(ah_engine::bootstrap::LKG_DIR).exists(), "an unverified source must never become last-known-good");
    let before = snapshot(&fixture.root);
    let doctor = fixture.command(&["doctor", "--check"]).output().unwrap();
    let diagnosis = format!("{}{}", String::from_utf8_lossy(&doctor.stdout), String::from_utf8_lossy(&doctor.stderr));
    assert!(diagnosis.contains("engine.toml") && diagnosis.contains("no pristine copy"), "{diagnosis}");
    assert_unchanged(&fixture.root, &before, "doctor must only read the plugin, HOME and state directory");
}

#[test]
fn a_tampered_store_entry_is_ignored_even_when_it_is_parseable() {
    let fixture = Fixture::new("tampered");
    fixture.seed();
    let path = fixture.object("engine.toml");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"\n# a parseable modification outside the manifest commitment\n");
    std::fs::write(path, bytes).unwrap();
    fixture.break_edited();
    let out = fixture.hook();
    assert_eq!(out.status.code(), Some(75), "a parseable object with a wrong SHA cannot answer: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!fixture.state().join(ah_engine::bootstrap::LKG_DIR).exists());
}

#[test]
fn read_only_commands_do_not_materialize_missing_store_entries() {
    let fixture = Fixture::new("readonly");
    let before = snapshot(&fixture.root);
    for args in [&["doctor", "--check"][..], &["config"][..], &["harness", "status"][..]] {
        let out = fixture.command(args).output().unwrap();
        assert_unchanged(&fixture.root, &before, &format!("{args:?} wrote files (exit {:?}): {}", out.status.code(), String::from_utf8_lossy(&out.stderr)));
        assert!(!fixture.state().exists(), "{args:?} created the state directory");
    }
}

#[test]
fn a_valid_edit_without_any_verified_source_is_reported_and_excluded_from_lkg() {
    let fixture = Fixture::new("valid-gap");
    let path = fixture.plugin().join("engine/defaults/engine.toml");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"\n# owner edit before the shipped bytes reached the store\n");
    std::fs::write(path, bytes).unwrap();
    let out = fixture.hook();
    assert_eq!(out.status.code(), Some(0), "a complete valid owner edit can load: {}", String::from_utf8_lossy(&out.stderr));
    assert!(!fixture.object("engine.toml").exists(), "owner-edited bytes must never enter the shipped-byte store");
    let lkg = fixture.state().join(ah_engine::bootstrap::LKG_DIR);
    let copies: Vec<_> = std::fs::read_dir(lkg).unwrap().flatten().map(|entry| entry.path()).collect();
    assert!(!copies.is_empty(), "files with verified sources still become last-known-good");
    for copy in copies {
        assert!(!copy.join("engine.toml").exists(), "the unverified edit must never become last-known-good");
        assert!(copy.join("limits.toml").is_file(), "another verified file still gets a last-known-good copy");
    }
    let events = fixture.events();
    assert!(events.contains("defaults_no_pristine") && events.contains("engine.toml"), "{events}");
    let before = snapshot(&fixture.root);
    let doctor = fixture.command(&["doctor", "--check"]).output().unwrap();
    let diagnosis = format!("{}{}", String::from_utf8_lossy(&doctor.stdout), String::from_utf8_lossy(&doctor.stderr));
    assert!(diagnosis.contains("engine.toml") && diagnosis.contains("no pristine copy"), "{diagnosis}");
    assert_unchanged(&fixture.root, &before, "doctor must leave an incomplete store untouched");
}

#[test]
fn eager_materialization_preserves_all_shipped_bytes_even_while_the_twins_are_present() {
    let fixture = Fixture::new("eager");
    copy_tree(&crate::common::plugin_root().join("engine/defaults.pristine"), &fixture.plugin().join("engine/defaults.pristine"));
    let out = fixture.command(&["config", "materialize"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let manifest = ah_engine::defaults::Manifest::load(&fixture.plugin()).unwrap();
    for relative in manifest.shipped_files() {
        let bytes = std::fs::read(fixture.object(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"));
        assert!(manifest.matches(relative, &bytes), "{relative}: the eager store must contain exactly its shipped bytes");
    }
}

#[test]
fn concurrent_materialization_leaves_only_complete_sha_verified_objects() {
    let fixture = Fixture::new("concurrent");
    let mut first = fixture.command(&["config", "materialize"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut second = fixture.command(&["config", "materialize"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    assert!(first.wait().unwrap().success());
    assert!(second.wait().unwrap().success());
    let manifest = ah_engine::defaults::Manifest::load(&fixture.plugin()).unwrap();
    for relative in manifest.shipped_files() {
        let bytes = std::fs::read(fixture.object(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"));
        assert!(manifest.matches(relative, &bytes), "{relative}: concurrent writers must leave complete shipped bytes");
    }
    let entries: Vec<_> = std::fs::read_dir(fixture.state().join(ah_engine::bootstrap::PRISTINE_STORE_DIR)).unwrap().flatten().collect();
    assert!(
        entries.iter().all(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
        }),
        "materialization must leave no temporary files behind"
    );
}

#[test]
fn materialization_keeps_old_objects_that_the_current_manifest_does_not_reference() {
    let fixture = Fixture::new("retention");
    fixture.seed();
    let bytes = b"shipped bytes from a previous release";
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let sha: String = digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    let object = fixture.state().join(ah_engine::bootstrap::PRISTINE_STORE_DIR).join(sha);
    std::fs::write(&object, bytes).unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&object).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH)).unwrap();
    let out = fixture.command(&["config", "materialize"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read(&object).unwrap(), bytes, "old shipped objects must survive subsequent materialization");
    assert_eq!(std::fs::metadata(object).unwrap().modified().unwrap(), std::time::SystemTime::UNIX_EPOCH);
}

#[test]
fn a_broken_harness_without_lkg_loads_its_verified_store_object() {
    let fixture = Fixture::new("harness-fallback");
    fixture.seed();
    std::fs::write(fixture.plugin().join("engine/defaults/harness/orca.toml"), "[[[broken\n").unwrap();
    let before = snapshot(&fixture.root);
    let out = fixture.command(&["harness", "status", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let orca = result["harnesses"].as_array().unwrap().iter().find(|row| row["name"] == "orca").unwrap();
    assert_eq!(orca["layer"], "pristine", "{result}");
    let shipped = std::fs::read(fixture.object("harness/orca.toml")).unwrap();
    let digest = ring::digest::digest(&ring::digest::SHA256, &shipped);
    let sha: String = digest.as_ref().iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(orca["sha256"], sha, "the selected bytes must be exactly the verified shipped harness");
    assert_unchanged(&fixture.root, &before, "read-only harness status must preserve the store and leave no LKG");
}

#[test]
fn a_valid_harness_edit_without_a_verified_source_keeps_the_owner_bytes_in_harness_lkg() {
    let fixture = Fixture::new("harness-gap");
    let path = fixture.plugin().join("engine/defaults/harness/orca.toml");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"\n# owner edit before this harness reached the store\n");
    std::fs::write(path, &bytes).unwrap();
    let out = fixture.command(&["harness", "trust", "orca", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!fixture.object("harness/orca.toml").exists(), "an owner-edited harness cannot enter the shipped-byte store");
    let files = snapshot(&fixture.state());
    let copies: Vec<_> = files.keys().filter(|path| path.file_name().is_some_and(|name| name == "orca.toml")).collect();
    assert_eq!(copies.len(), 1, "the harness registry keeps its own LKG");
    assert!(copies[0].starts_with(ah_engine::bootstrap::LKG_DIR));
    assert_eq!(std::fs::read(fixture.state().join(copies[0])).unwrap(), bytes, "the harness LKG preserves the owner's exact bytes");
    assert!(files.keys().any(|path| path.file_name().is_some_and(|name| name == "devswarm.toml")), "verified harnesses still get LKG copies");
    let out = fixture.hook();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!fixture.events().contains("defaults_no_pristine"), "a missing harness source must not degrade the engine defaults");
}
