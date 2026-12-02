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
    state: PathBuf,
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
        let state = root.join("state");
        Self { root, state }
    }

    fn state(&self) -> PathBuf {
        self.state.clone()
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
        let materialized = self.command(&["config", "materialize"]).output().unwrap();
        assert_eq!(materialized.status.code(), Some(0), "{}", String::from_utf8_lossy(&materialized.stderr));
        let out = self.hook();
        assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(self.object("engine.toml").is_file(), "explicit materialization must preserve the verified shipped engine.toml");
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

#[test]
fn an_edited_index_cannot_send_a_manifest_file_without_a_verified_source_to_lkg() {
    let fixture = Fixture::new("edited-index-gap");
    let relative = "harness/orca.toml";
    std::fs::write(fixture.plugin().join("engine/defaults").join(relative), "[custom.index_gap]\nvalue = true\ndoc = \"A loaded custom setting.\"\n").unwrap();
    let index = fixture.plugin().join("engine/defaults/index.toml");
    let text = std::fs::read_to_string(&index).unwrap();
    std::fs::write(index, text.replacen("files = [", "files = [\"harness/orca.toml\", ", 1)).unwrap();
    let output = fixture.hook();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    for entry in std::fs::read_dir(fixture.state().join(ah_engine::bootstrap::LKG_DIR)).unwrap().flatten() {
        assert!(!entry.path().join(relative).exists(), "a manifest-listed file without a source entered LKG");
    }
    assert!(fixture.events().contains(relative), "the missing source must be reported");
    let doctor = fixture.command(&["doctor", "--check"]).output().unwrap();
    assert!(String::from_utf8_lossy(&doctor.stdout).contains(relative), "doctor must name the loaded file");
}

#[test]
fn a_cold_no_spawn_hook_never_populates_the_shipped_store() {
    let fixture = Fixture::new("cold-hook-readonly");
    let output = fixture.hook();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!fixture.state().join(ah_engine::bootstrap::PRISTINE_STORE_DIR).exists(), "hook maintenance must not populate the store");
}

#[test]
fn unavailable_defaults_preserve_three_distinct_failures_without_rotation_policy_or_cache() {
    let fixture = Fixture::new("failure-history");
    fixture.break_edited();
    assert_eq!(fixture.hook().status.code(), Some(75));
    let log = fixture.state().join(ah_engine::bootstrap::DEFAULTS_EVENT_FILE);
    let first = std::fs::read_to_string(&log).unwrap();
    std::fs::write(fixture.plugin().join("engine/defaults/engine.toml"), "[engine\n").unwrap();
    assert_eq!(fixture.hook().status.code(), Some(75));
    std::fs::write(fixture.plugin().join("engine/defaults/engine.toml"), "[engine.invalid\n").unwrap();
    assert_eq!(fixture.hook().status.code(), Some(75));
    let all = std::fs::read_to_string(log).unwrap();
    assert!(all.starts_with(&first), "the first failure must survive every append below the configured cap");
    assert_eq!(all.lines().count(), 3);
}

/// Drive the release installer with a local archive containing the actual engine and launcher.
fn install_release(fixture: &Fixture) -> Output {
    let launcher = crate::common::launcher_bin();
    let version = ah_engine::crate_version();
    let triple = "x86_64-unknown-linux-gnu";
    let member = format!("ah-engine-v{version}-{triple}");
    let release = fixture.root.join("releases").join(format!("ah-engine-v{version}"));
    let package = fixture.root.join("package");
    std::fs::create_dir_all(package.join(&member)).unwrap();
    std::fs::create_dir_all(&release).unwrap();
    std::fs::copy(BIN, package.join(&member).join("ah-engine")).unwrap();
    std::fs::copy(&launcher, package.join(&member).join("ah-hook")).unwrap();
    let asset = format!("{member}.tar.gz");
    let archive = release.join(&asset);
    assert!(Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&package).arg(&member).status().unwrap().success());
    let sha = ah_engine::hex::sha256_hex(&std::fs::read(&archive).unwrap());
    let lock = fixture.plugin().join("ah-engine.lock");
    std::fs::write(&lock, serde_json::json!({"schema": 1, "version": version, "assets": {asset: sha}}).to_string()).unwrap();
    Command::new(launcher)
        .arg("--plugin-root")
        .arg(fixture.plugin())
        .args(["install", "--lock"])
        .arg(lock)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fixture.root.join("home"))
        .env("AH_ENGINE_DIR", fixture.state())
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_WRAPPER_TEST", "1")
        .env("AH_BOOTSTRAP_UNAME_S", "Linux")
        .env("AH_BOOTSTRAP_UNAME_M", "x86_64")
        .env("AH_BOOTSTRAP_LIBC", "gnu")
        .env("AH_ENGINE_RELEASE_BASE", format!("file://{}", fixture.root.join("releases").display()))
        .output()
        .unwrap()
}

#[test]
fn first_launcher_hook_after_install_uses_the_store_with_no_twins_or_lkg() {
    let mut fixture = Fixture::new("install-first-hook");
    fixture.state = fixture.root.join("home/.anti-hall/ah-engine");
    let installed = install_release(&fixture);
    assert!(installed.status.success(), "{}", String::from_utf8_lossy(&installed.stderr));
    assert!(fixture.object("engine.toml").is_file());
    assert!(!fixture.state().join(ah_engine::bootstrap::LKG_DIR).exists());
    assert!(!fixture.state().join(ah_engine::bootstrap::CACHE_FILE).exists());
    fixture.break_edited();
    let mut child = Command::new(fixture.state().join("bin/ah-hook"))
        .arg("--plugin-root")
        .arg(fixture.plugin())
        .arg("Notification")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fixture.root.join("home"))
        .env("AH_ENGINE_DIR", fixture.state())
        .env("AH_ENGINE_NOSPAWN", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(fixture.events().contains("using the pristine copy"), "the first hook must actually load its verified fallback: {}", fixture.events());
    assert!(!fixture.events().contains("engine_handed_back"));
}

#[test]
fn incomplete_store_rejects_install_before_binaries_or_marker_are_activated() {
    let fixture = Fixture::new("install-incomplete");
    let path = fixture.plugin().join("engine/defaults/engine.toml");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.extend_from_slice(b"\n# complete owner edit without a shipped source\n");
    std::fs::write(path, bytes).unwrap();
    let installed = install_release(&fixture);
    assert!(!installed.status.success(), "an incomplete store must reject installation");
    assert!(!fixture.state().join("bin/ah-engine").exists());
    assert!(!fixture.state().join("bin/ah-hook").exists());
    assert!(!fixture.state().join("bootstrap.installed").exists());
}

#[test]
fn explicit_materialization_needs_no_parseable_engine_defaults() {
    let fixture = Fixture::new("materialize-before-load");
    fixture.break_edited();
    let out = fixture.command(&["config", "materialize"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "missing shipped bytes must fail even before defaults can parse");
    assert!(fixture.object("actions.toml").exists(), "materialization must run before defaults initialization");
}

#[test]
fn launcher_holds_risky_commands_with_missing_verified_defaults_without_seeding() {
    for broken_engine in [true, false] {
        let tag = if broken_engine { "launcher-no-source" } else { "launcher-edited-wire" };
        let fixture = Fixture::new(tag);
        let engine = fixture.plugin().join("engine/defaults/engine.toml");
        let text = std::fs::read_to_string(&engine).unwrap();
        let table: toml::Table = text.parse().unwrap();
        assert_eq!(table["launcher"]["defaults_unavailable_marker"]["value"].as_str(), Some(ah_engine::bootstrap::DEFAULTS_UNAVAILABLE_MARKER));
        if broken_engine {
            fixture.break_edited();
        } else {
            std::fs::write(engine, text.replace("value = \"defaults_no_pristine\"", "value = \"owner_marker\"")).unwrap();
            std::fs::write(fixture.plugin().join("engine/defaults/limits.toml"), "[[[broken\n").unwrap();
        }
        let mut child = Command::new(crate::common::launcher_bin())
            .arg("--plugin-root")
            .arg(fixture.plugin())
            .arg("PreToolUse")
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", fixture.root.join("home"))
            .env("AH_ENGINE_DIR", fixture.state())
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_WRAPPER_TEST", "1")
            .env("AH_ENGINE_BIN", BIN)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"git push origin review-fixture\"}}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(2), "the launcher must block a known unavailable verified source: {}", String::from_utf8_lossy(&out.stderr));
        assert!(!fixture.object("engine.toml").exists());
        assert!(!fixture.events().contains("engine_handed_back"));
    }
}

#[test]
fn unavailable_defaults_rotate_failure_history_with_verified_health_limits() {
    let fixture = Fixture::new("failure-policy");
    let engine: toml::Table = std::fs::read_to_string(fixture.plugin().join("engine/defaults/engine.toml")).unwrap().parse().unwrap();
    let cap = engine["health"]["log_cap"]["value"].as_integer().unwrap() as usize;
    let keep = engine["health"]["log_keep_lines"]["value"].as_integer().unwrap() as usize;
    std::fs::create_dir_all(fixture.state()).unwrap();
    let log = fixture.state().join(ah_engine::bootstrap::DEFAULTS_EVENT_FILE);
    std::fs::write(&log, format!("{}\nretained failure\n", "x".repeat(cap))).unwrap();
    std::fs::write(fixture.plugin().join("engine/defaults/actions.toml"), "[[[broken\n").unwrap();
    assert_eq!(fixture.hook().status.code(), Some(75));
    let history = std::fs::read_to_string(log).unwrap();
    assert!(history.contains("retained failure"), "rotation must retain the old tail before appending");
    assert!(history.contains("defaults_no_pristine"));
    assert!(history.lines().count() <= keep + 1);
}

#[test]
fn startup_maintenance_help_leaves_an_empty_store_and_state_untouched() {
    let fixture = Fixture::new("startup-help");
    let before = snapshot(&fixture.root);
    for args in [&["config", "materialize", "--help"][..], &["serve", "--help"][..]] {
        let out = fixture.command(args).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert_unchanged(&fixture.root, &before, "usage must leave the empty state directory untouched");
    }
}

fn launcher_call(fixture: &Fixture, host: &str, event: &str, payload: &str) -> Output {
    let mut child = Command::new(crate::common::launcher_bin())
        .arg("--plugin-root")
        .arg(fixture.plugin())
        .args([event, "--host", host])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fixture.root.join("home"))
        .env("AH_ENGINE_DIR", fixture.state())
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_WRAPPER_TEST", "1")
        .env("AH_ENGINE_BIN", BIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn unavailable_defaults_use_risk_weighting_and_one_recovery_notice_per_session_for_both_hosts() {
    for host in ["claude", "codex"] {
        let fixture = Fixture::new(&format!("risk-{host}"));
        fixture.break_edited();
        for (event, tool, input, expected) in [
            ("PreToolUse", "Read", r#"{"file_path":"README.md"}"#, 0),
            ("PreToolUse", "Bash", r#"{"command":"ls"}"#, 0),
            ("PreToolUse", "Bash", r#"{"command":"true; uname -s"}"#, 0),
            ("PreToolUse", "Bash", r#"{"command":"printf '%s' 'a>b'"}"#, 0),
            ("PreToolUse", "Bash", r#"{"command":"printf fixture > fixture.txt"}"#, 2),
            ("PreToolUse", "Bash", r#"{"command":"cp source.txt fixture.txt"}"#, 2),
            ("PreToolUse", "Bash", r#"{"command":"ah-engine doctor --fix --only defaults-store-restore"}"#, 0),
            ("Notification", "Write", r#"{"file_path":"example.txt","content":"fixture"}"#, 0),
            ("PostToolUse", "Bash", r#"{"command":"git push origin review-fixture"}"#, 0),
            ("PreToolUse", "Write", r#"{"file_path":"example.txt","content":"fixture"}"#, 2),
            ("PreToolUse", "apply_patch", r#"{"patch":"fixture"}"#, 2),
            ("PreToolUse", "Bash", r#"{"command":"git push origin review-fixture"}"#, 2),
            ("PreToolUse", "Bash", r#"{"command":"ah-engine doctor --fix --only defaults-store-restore; git push origin review-fixture"}"#, 2),
            ("PreToolUse", "Bash", r#"{"command":"ah-engine doctor --fix --apply"}"#, 2),
        ] {
            let payload = format!(r#"{{"session_id":"risk-session","tool_name":"{tool}","tool_input":{input}}}"#);
            let out = launcher_call(&fixture, host, event, &payload);
            assert_eq!(out.status.code(), Some(expected), "{host} {event} {tool}: {}\nlauncher trace:\n{}", String::from_utf8_lossy(&out.stderr), std::fs::read_to_string(fixture.state().join("launcher.log")).unwrap_or_default());
            if expected == 2 {
                assert!(String::from_utf8_lossy(&out.stderr).contains("ah-engine doctor --fix"), "held calls must name recovery");
            } else if tool == "Read" {
                assert!(String::from_utf8_lossy(&out.stderr).contains("ah-engine doctor --fix"), "the first benign call must name recovery");
            }
        }
        let again = launcher_call(&fixture, host, "PreToolUse", r#"{"session_id":"risk-session","tool_name":"Read","tool_input":{}}"#);
        assert!(again.stderr.is_empty(), "a session already warned must not repeat diagnostics: {}", String::from_utf8_lossy(&again.stderr));
        let new_session = launcher_call(&fixture, host, "Notification", r#"{"session_id":"next-session"}"#);
        assert!(String::from_utf8_lossy(&new_session.stderr).contains("ah-engine doctor --fix"));
        assert!(!fixture.object("engine.toml").exists(), "hooks cannot repair inline");
    }
}

#[test]
fn doctor_explicit_store_repair_populates_objects_and_read_only_previews_write_nothing() {
    for repair in ["--fix", "--repair"] {
        let fixture = Fixture::new(&format!("repair-{}", repair.trim_start_matches('-')));
        let source = crate::common::plugin_root().join("engine/defaults/engine.toml");
        // Restore the exact verified twin in this fixture, then break the editable copy for the degraded path.
        std::fs::copy(&source, fixture.plugin().join("engine/defaults.pristine/engine.toml")).unwrap();
        let before = snapshot(&fixture.root);
        for args in [&["doctor", "--check"][..], &["doctor", repair, "--dry-run", "--only", "defaults-store-restore"][..]] {
            let out = fixture.command(args).output().unwrap();
            assert_unchanged(&fixture.root, &before, &format!("read-only doctor {args:?}: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let out = fixture.command(&["doctor", repair, "--only", "defaults-store-restore"]).output().unwrap();
        assert!(
            fixture.object("engine.toml").is_file(),
            "healthy explicit repair must populate objects: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn degraded_doctor_restores_missing_release_bytes_only_on_explicit_repair() {
    for repair in ["--fix", "--repair"] {
        let fixture = Fixture::new(&format!("degraded-repair-{}", repair.trim_start_matches('-')));
        let release = fixture.root.join("verified-release");
        copy_tree(&crate::common::plugin_root().join("engine"), &release.join("engine"));
        let inventory_path = ah_engine::defaults::Manifest::path(&fixture.plugin());
        let inventory = std::fs::read_to_string(&inventory_path).unwrap();
        std::fs::write(inventory_path, inventory.lines().next().unwrap().to_string() + "\n").unwrap();
        fixture.break_edited();
        assert_eq!(fixture.hook().status.code(), Some(75), "fixture must enter the degraded path");
        let before = snapshot(&fixture.root);
        for args in [
            vec!["doctor", "--check", "--release-root", release.to_str().unwrap()],
            vec!["doctor", repair, "--dry-run", "--release-root", release.to_str().unwrap()],
        ] {
            let out = fixture.command(&args).output().unwrap();
            assert_unchanged(&fixture.root, &before, &format!("degraded read-only doctor {args:?}: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let out = fixture.command(&["doctor", repair, "--only", "defaults-store-restore", "--release-root", release.to_str().unwrap()]).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(fixture.object("engine.toml").is_file(), "repair must preserve the missing verified release bytes");
        assert_eq!(fixture.hook().status.code(), Some(0), "the next hook must load the repaired store");
        assert_eq!(std::fs::read_to_string(fixture.plugin().join("engine/defaults/engine.toml")).unwrap(), "[[[broken\n", "repair preserves the owner's edited file");
    }
}

#[test]
fn advertised_store_repair_discovers_the_installed_root_without_root_environment() {
    for missing_index in [false, true] {
        let mut fixture = Fixture::new(&format!("installed-root-{missing_index}"));
        fixture.state = fixture.root.join("home/.anti-hall/ah-engine");
        std::fs::create_dir_all(fixture.state()).unwrap();
        std::fs::write(fixture.state().join(ah_engine::bootstrap::INSTALL_FILE), format!(r#"{{"plugin_root":{:?}}}"#, fixture.plugin().to_str().unwrap())).unwrap();
        let release = fixture.root.join("verified-release");
        copy_tree(&crate::common::plugin_root().join("engine"), &release.join("engine"));
        if missing_index {
            std::fs::copy(release.join("engine/defaults/index.toml"), fixture.plugin().join("engine/defaults.pristine/index.toml")).unwrap();
            std::fs::remove_file(fixture.plugin().join("engine/defaults/index.toml")).unwrap();
        } else {
            fixture.break_edited();
        }
        // An installed binary outside the checkout cannot silently fall back to the development tree.
        let binary = fixture.root.join("installed-engine");
        std::fs::copy(BIN, &binary).unwrap();
        let command = |args: &[&str]| {
            let mut command = Command::new(&binary);
            command.args(args).env_clear()
                // Rootless recovery must discover only this private HOME's install record.
                .env_remove("AH_ENGINE_PLUGIN_ROOT").env_remove("CLAUDE_PLUGIN_ROOT").env_remove("PLUGIN_ROOT")
                .env("HOME", fixture.root.join("home")).env("PATH", "/usr/bin:/bin").current_dir(&*fixture.root);
            command
        };
        let before = snapshot(&fixture.root);
        for args in [&["doctor", "--check"][..], &["doctor", "--fix", "--dry-run", "--only", "defaults-store-restore"][..]] {
            let out = command(args).output().unwrap();
            assert_unchanged(&fixture.root, &before, &format!("rootless read-only doctor: {}", String::from_utf8_lossy(&out.stderr)));
        }
        let wrong = fixture.root.join("wrong-root");
        std::fs::create_dir_all(&wrong).unwrap();
        let out = command(&["doctor", "--fix", "--only", "defaults-store-restore", "--plugin-root", wrong.to_str().unwrap()]).output().unwrap();
        assert_ne!(out.status.code(), Some(0), "an incorrect explicit root cannot select install metadata");
        assert!(!fixture.object("engine.toml").exists(), "an incorrect explicit root cannot repair the installed store");
        let mut args = vec!["doctor", "--fix", "--only", "defaults-store-restore"];
        if !missing_index {
            // Offline release supply exercises the degraded path without changing the advertised rootless command.
            args.extend(["--release-root", release.to_str().unwrap()]);
        }
        let out = command(&args).output().unwrap();
        assert!(fixture.object("engine.toml").is_file(), "the advertised repair must find install metadata: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        if !missing_index {
            assert_eq!(out.status.code(), Some(0), "degraded rootless repair succeeds");
        } else {
            assert!(!fixture.plugin().join("engine/defaults/index.toml").exists(), "repair must preserve the absent owner index");
            std::fs::remove_file(fixture.plugin().join("engine/defaults.pristine/index.toml")).unwrap();
        }
        let mut child = command(&["hook", "--event", "Notification", "--host", "codex"])
            .env("AH_ENGINE_NOSPAWN", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"{}").unwrap();
        let hook = child.wait_with_output().unwrap();
        assert_eq!(hook.status.code(), Some(0), "rootless startup must find the repaired verified store: {}", String::from_utf8_lossy(&hook.stderr));
        if missing_index {
            let inventory = ah_engine::defaults::Manifest::path(&fixture.plugin());
            let text = std::fs::read_to_string(&inventory).unwrap();
            std::fs::write(inventory, text.lines().next().unwrap().to_string() + "\n").unwrap();
            let mut child = command(&["hook", "--event", "Notification", "--host", "claude"])
                .env("AH_ENGINE_NOSPAWN", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(b"{}").unwrap();
            let rejected = child.wait_with_output().unwrap();
            assert_eq!(rejected.status.code(), Some(75), "a truncated inventory cannot authorize missing-index discovery");
        }
    }
}

#[test]
fn automatic_store_seeding_reports_failure_without_blocking_hooks() {
    use std::time::{Duration, Instant};
    let fixture = Fixture::new("background-seed-failure");
    std::fs::create_dir_all(fixture.object("actions.toml")).unwrap();
    let _daemon = crate::common::Daemon::with_sock(
        fixture.command(&["serve"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap(),
        fixture.state().join("e.sock"),
    );
    let start = Instant::now();
    loop {
        let ready = fixture.command(&["ctl", "ping"]).output().unwrap().status.success();
        if ready && fixture.events().contains("defaults_store_materialize") {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "the daemon must answer and diagnose the failed store seed");
        std::thread::sleep(Duration::from_millis(20));
    }
    let hook = fixture.hook();
    assert_eq!(hook.status.code(), Some(0), "a healthy benign hook still runs: {}", String::from_utf8_lossy(&hook.stderr));
    assert!(fixture.object("actions.toml").is_dir(), "the invalid object must remain untouched");
}
