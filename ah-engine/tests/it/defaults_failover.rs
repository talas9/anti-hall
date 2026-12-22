//! The layered defaults failover, end to end through the real binary: a broken edited file falls back to the last-known-good
//! copy the engine kept on an earlier load (also on a cold start, with no snapshot cache), then to the plugin's pristine copy,
//! and only when all three are broken does the hook client answer "unavailable" (exit 75, the wrapper runs Node). Every
//! run uses its own HOME and state directory.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

fn plugin_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_tree(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// Every file below `dir`, by its path relative to `dir` (a subdirectory such as `harness/` holds twinned files too).
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push((p.strip_prefix(base).unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Pristine remains the released fallback. Pin its bytes independently so a
/// compatibility addition cannot silently replace existing policy with editable defaults.
#[test]
fn the_pristine_copy_preserves_the_released_defaults() {
    let edited = plugin_src().join("engine/defaults");
    let a = files(&edited);
    let root = plugin_src();
    let manifest = ah_engine::defaults::Manifest::load(&root).unwrap();
    let pristine = root.join(ah_engine::bootstrap::PRISTINE_DIR);
    let bundles = ah_engine::defaults::bundle::paths(&root);
    let mut logical = ah_engine::defaults::bundle::read(&root);
    for (name, bytes) in files(&pristine) {
        let path = pristine.join(&name);
        if path != ah_engine::defaults::Manifest::path(&root) && !bundles.contains(&path) {
            logical.insert(name, bytes);
        }
    }
    let b: Vec<_> = logical
        .into_iter()
        .map(|(name, bytes)| {
            assert_eq!(manifest.verified_twin(&name), Some(bytes.clone()), "{name}: pristine bytes must be SHA-verified");
            (name, bytes)
        })
        .collect();
    let names = |v: &[(String, Vec<u8>)]| v.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    assert_eq!(names(&a), names(&b), "the two defaults trees must have the same relative paths, excluding the SHA manifest");
    let mut pinned_here: Vec<String> = Vec::new();
    for ((n, x), (_, y)) in a.iter().zip(&b) {
        let released_sha256 = match n.as_str() {
            // Manifest::render pins the bootstrap index independently of doctor.pristine_pinned.
            ah_engine::bootstrap::INDEX_FILE => Some("fa064c13060d5bb672bca964e6e258e5e5a87cec4ff42cfc849ed07d17e67302"),
            "flags.toml" => Some("9abf4808365204cfb9987d5650ad61af92d1c8391627bace7fc9f846261029c4"),
            "roles.toml" => Some("6cbfe1670e6e9427b491ef1e7284462cc58d7472ed041115c1a5fa9b0db9f44c"),
            "script.toml" => Some("4ec63b3872d11b1e0aee30821aa272750d9b7a8bfac452f8bf749ba426e3eb85"),
            "telemetry.toml" => Some("2984f7efd6c620c54e516b9f164ad62dfe3f93ae92219fe8653a35a4daaca6f8"),
            _ => None,
        };
        if let Some(expected) = released_sha256 {
            if n != ah_engine::bootstrap::INDEX_FILE {
                pinned_here.push(n.clone());
            }
            let digest = ring::digest::digest(&ring::digest::SHA256, y);
            let actual: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(actual, expected, "{n}: immutable pristine fallback changed");
        } else {
            assert_eq!(x, y, "{n}: unexpected divergence from the released fallback");
        }
    }
    // doctor.pristine_pinned (the unknown-setting check's skip list) covers settings pins only, excluding the bootstrap index.
    let doctor: toml::Value = toml::from_str(&std::fs::read_to_string(plugin_src().join("engine/defaults/doctor.toml")).unwrap()).unwrap();
    let mut listed: Vec<String> = doctor["doctor"]["pristine_pinned"]["value"]
        .as_array()
        .expect("doctor.pristine_pinned.value is a list")
        .iter()
        .map(|v| v.as_str().expect("a file name").to_string())
        .collect();
    listed.sort();
    pinned_here.sort();
    assert_eq!(listed, pinned_here, "doctor.pristine_pinned must list exactly the SHA-pinned settings files");
}

/// The doctor's pinned list (`doctor.pristine_pinned`) of the repository's plugin.
fn pinned_list() -> Vec<String> {
    let doctor: toml::Value = toml::from_str(&std::fs::read_to_string(plugin_src().join("engine/defaults/doctor.toml")).unwrap()).unwrap();
    doctor["doctor"]["pristine_pinned"]["value"].as_array().unwrap().iter().map(|name| name.as_str().unwrap().to_string()).collect()
}

/// The committed manifest is current (regenerate: `ah-regen`) and covers every shipped defaults file and pinned fallback.
#[test]
fn the_shipped_defaults_sha_manifest_is_current() {
    let root = plugin_src();
    let shipped = files(&root.join(ah_engine::bootstrap::DEFAULTS_DIR));
    let pinned = pinned_list();
    let expected = ah_engine::defaults::Manifest::render(&root, &pinned.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    assert_eq!(std::fs::read_to_string(ah_engine::defaults::Manifest::path(&root)).unwrap(), expected, "stale SHA manifest: run ah-regen");
    let manifest = ah_engine::defaults::Manifest::load(&root).expect("a valid SHA manifest");
    assert_eq!(manifest.shipped_files().collect::<Vec<_>>(), shipped.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>());
    for (name, bytes) in shipped {
        assert!(manifest.matches(&name, &bytes), "{name}: shipped SHA mismatch");
    }
}

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let dir = crate::common::testtmp::path(format!("ah-failover-{tag}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        // the plugin's defaults, pristine copy and fallback lists (no Node hooks: the event used is a thin trigger)
        copy_tree(&plugin_src().join("engine"), &dir.join("plugin/engine"));
        copy_tree(&plugin_src().join("hooks"), &dir.join("plugin/hooks"));
        Env { dir }
    }

    fn state(&self) -> PathBuf {
        self.dir.join("state")
    }

    fn plugin(&self) -> PathBuf {
        self.dir.join("plugin")
    }

    /// A thin-trigger hook call (`Notification`): exit 0 when defaults load, 75 when none can.
    fn hook(&self) -> (i32, String) {
        let mut c = crate::common::engine_command(BIN);
        c.args(["hook", "--event", "Notification", "--host", "claude"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.state())
            .env("AH_ENGINE_PLUGIN_ROOT", self.plugin())
            .env("AH_ENGINE_NOSPAWN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(b"{}").unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stderr).into_owned())
    }

    fn corrupt(&self, path: &Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => {
                let name = path.file_name().unwrap().to_str().unwrap();
                let text = String::from_utf8(crate::common::pristine_bytes(&self.plugin(), name)).unwrap();
                crate::common::remove_pristine_bundles(&self.plugin());
                text
            }
        };
        std::fs::write(path, text.replacen("\n[", "\n[[[", 1)).unwrap();
    }

    fn events(&self) -> String {
        std::fs::read_dir(self.state())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
            .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
            .collect()
    }
}

#[test]
fn a_cold_start_with_a_broken_file_uses_the_last_known_good_copy_and_all_three_broken_defer_to_node() {
    let e = Env::new("cold");
    // a first call loads the plugin's files and keeps them as last-known-good
    let (code, err) = e.hook();
    assert_eq!(code, 0, "{err}");
    let lkg = e.state().join("defaults.lkg");
    let copies: Vec<PathBuf> = std::fs::read_dir(&lkg).unwrap().flatten().map(|d| d.path()).collect();
    assert_eq!(copies.len(), 1, "one last-known-good copy");
    assert!(copies[0].join("engine.toml").is_file() && copies[0].join("STAMP").is_file());
    // cold start: no snapshot cache, a broken edited file, the pristine copy broken too: the last-known-good copy answers
    std::fs::remove_file(e.state().join("defaults.cache")).unwrap();
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    e.corrupt(&e.plugin().join("engine/defaults.pristine/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 0, "the last-known-good copy answers a cold start: {err}");
    let log = e.events();
    assert!(log.contains("defaults_fallback\tparse") && log.contains("using the lkg copy"), "the fallback is logged with its reason: {log}");
    // all three broken: no defaults, the hook client defers to Node (exit 75)
    std::fs::remove_file(e.state().join("defaults.cache")).unwrap();
    for c in &copies {
        e.corrupt(&c.join("engine.toml"));
    }
    let (code, err) = e.hook();
    assert_eq!(code, 75, "no layer validates: the wrapper runs Node: {err}");
    assert!(err.contains("defaults unavailable") && err.contains("parse"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// `ah-engine config heal` writes the settings an edited file lacks, even in a version-controlled checkout where the
/// automatic heal only warns; the hook client's automatic heal leaves the checkout's files alone and logs the command.
#[test]
fn config_heal_writes_missing_settings_into_a_checkout_the_automatic_heal_leaves_alone() {
    let e = Env::new("heal");
    std::fs::create_dir_all(e.plugin().join(".git")).unwrap();
    let p = e.plugin().join("engine/defaults/engine.toml");
    let text = std::fs::read_to_string(&p).unwrap();
    let head = "[daemon.queue]\n";
    let at = text.find(head).unwrap();
    let end = at + head.len() + text[at + head.len()..].find("\n[").unwrap() + 1;
    let cut = format!("{}{}", &text[..at], &text[end..]);
    std::fs::write(&p, &cut).unwrap();
    let (code, err) = e.hook();
    assert_eq!(code, 0, "the pristine copy answers the missing setting: {err}");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), cut, "an automatic heal never writes into a checkout");
    assert!(e.events().contains("ah-engine config heal"), "the warning names the command: {}", e.events());
    let o = crate::common::engine_command(BIN)
        .args(["config", "heal"])
        .env("HOME", e.dir.join("home"))
        .env("AH_ENGINE_DIR", e.state())
        .env("AH_ENGINE_PLUGIN_ROOT", e.plugin())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let healed = std::fs::read_to_string(&p).unwrap();
    assert!(healed.starts_with(&cut) && healed.contains("\n[daemon.queue]\n"), "the setting is appended, the rest kept");
    assert!(String::from_utf8_lossy(&o.stdout).contains("daemon.queue"));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// Review P2 #5: a daemon that cannot start because no defaults layer loads is logged as a crash (`start_fail`), through the
/// last validated snapshot cache, so the crash-loop breaker and the health signal count it.
#[test]
fn a_daemon_that_cannot_load_defaults_logs_a_crash_event() {
    let e = Env::new("startfail");
    let (code, err) = e.hook(); // a good load leaves the snapshot cache
    assert_eq!(code, 0, "{err}");
    for p in ["engine/defaults/engine.toml", "engine/defaults.pristine/engine.toml"] {
        e.corrupt(&e.plugin().join(p));
    }
    for c in std::fs::read_dir(e.state().join("defaults.lkg")).unwrap().flatten() {
        e.corrupt(&c.path().join("engine.toml"));
    }
    let o = crate::common::engine_command(BIN)
        .arg("serve")
        .env("HOME", e.dir.join("home"))
        .env("AH_ENGINE_DIR", e.state())
        .env("AH_ENGINE_PLUGIN_ROOT", e.plugin())
        .output()
        .unwrap();
    assert_ne!(o.status.code(), Some(0), "no defaults: the daemon does not start");
    let log = e.events();
    assert!(log.contains("\tstart_fail\tdefaults_parse\t"), "a crash event the breaker counts: {log}");
    assert!(std::fs::read_to_string(e.state().join("failure.json")).unwrap().contains("start_fail"));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// An unpinned twin whose bytes match the manifest's shipped SHA answers a broken edit (with no last-known-good copy, as after
/// every update): the hook keeps working.
#[test]
fn an_unpinned_twin_answers_when_it_matches_the_shipped_sha() {
    let e = Env::new("current-twin");
    let bytes = crate::common::pristine_bytes(&e.plugin(), "engine.toml");
    std::fs::write(e.plugin().join("engine/defaults.pristine/engine.toml"), bytes).unwrap();
    crate::common::remove_pristine_bundles(&e.plugin());
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 0, "the current engine.toml twin must answer: {err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// Overlay sync leaves old twins on disk: an unpinned twin whose SHA no longer matches the manifest is ignored and the load
/// falls to the next layer (here none: exit 75).
#[test]
fn a_stale_unpinned_twin_is_ignored_and_the_hook_fails_closed() {
    let e = Env::new("stale-twin");
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let twin = e.plugin().join("engine/defaults.pristine/engine.toml");
    let mut text = String::from_utf8(crate::common::pristine_bytes(&e.plugin(), "engine.toml")).unwrap();
    crate::common::remove_pristine_bundles(&e.plugin());
    text.push_str("\n# a twin from another release\n");
    std::fs::write(twin, text).unwrap();
    let (code, err) = e.hook();
    assert_eq!(code, 75, "a stale engine.toml twin must be ignored: {err}");
    assert!(err.contains("parse"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// Exercise the real strict schema against the verified pins. Reading an intact
/// shipped file would mask a missing setting in its older twin (T-1149).
#[test]
fn every_pinned_fallback_supplies_the_required_settings_without_last_known_good() {
    use ah_engine::defaults::{Layer, load_from, required};
    let e = Env::new("required-pins");
    let pins = pinned_list();
    assert!(!pins.is_empty() && !required().is_empty());
    for file in &pins {
        e.corrupt(&e.plugin().join(ah_engine::bootstrap::DEFAULTS_DIR).join(file));
    }
    let data = load_from(&e.plugin(), None, None).unwrap();
    for file in pins {
        assert!(data.report().notes.iter().any(|n| n.file == file && n.layer == Layer::Pristine), "no verified fallback for {file}");
    }
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

#[test]
fn an_older_telemetry_edit_keeps_its_values_and_gets_missing_required_settings() {
    let e = Env::new("old-telemetry");
    let file = "telemetry.toml";
    let path = e.plugin().join(ah_engine::bootstrap::DEFAULTS_DIR).join(file);
    let edit = "[telemetry.block_reason_chars]\ndoc = 'Owner limit.'\nvalue = 731\n";
    std::fs::write(&path, edit).unwrap();
    let data = ah_engine::defaults::load_from(&e.plugin(), None, None).unwrap();
    let missing = &data.report().missing[file];
    assert!(missing.iter().any(|k| k == "telemetry.block_channel_joiner"));
    assert!(!missing.iter().any(|k| k == "telemetry.block_reason_chars"));
    assert!(data.report().clean.iter().any(|(name, text)| name == file && text == edit));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// A pinned file with parseable altered bytes is still ineligible as a fallback.
#[test]
fn a_pinned_pristine_file_requires_its_manifest_sha() {
    let e = Env::new("bad-pin");
    e.corrupt(&e.plugin().join("engine/defaults/flags.toml"));
    let pristine = e.plugin().join("engine/defaults.pristine/flags.toml");
    let mut text = std::fs::read_to_string(&pristine).unwrap();
    text.push_str("\n# altered bytes\n");
    std::fs::write(pristine, text).unwrap();
    let (code, err) = e.hook();
    assert_eq!(code, 75, "a mismatched SHA must reject the pinned fallback: {err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

/// Bundles alone preserve cold-start fallback after all unpacked, non-pinned twins are removed.
#[test]
fn bundles_answer_a_broken_edit_without_loose_twins_or_last_known_good() {
    let e = Env::new("bundle-only");
    let manifest = ah_engine::defaults::Manifest::load(&e.plugin()).unwrap();
    let pins: Vec<_> = manifest.pinned_files().collect();
    assert!(!ah_engine::defaults::bundle::paths(&e.plugin()).is_empty(), "the plugin ships bundles");
    for name in manifest.shipped_files().filter(|name| !pins.contains(name)) {
        assert!(!e.plugin().join(ah_engine::bootstrap::PRISTINE_DIR).join(name).exists(), "{name}: loose non-pinned twin remains");
        assert!(manifest.verified_twin(name).is_some(), "{name}: bundle entry verifies");
    }
    assert!(!e.state().join("defaults.lkg").exists(), "there is no last-known-good copy");
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 0, "the bundled pristine copy answers: {err}");
    assert!(e.events().contains("using the pristine copy"));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

fn engine_bundle(root: &Path) -> (PathBuf, String) {
    ah_engine::defaults::bundle::paths(root)
        .into_iter()
        .find_map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            text.contains("\nengine.toml\t").then_some((path, text))
        })
        .expect("engine.toml is bundled")
}

#[test]
fn a_stale_bundle_entry_is_ignored_and_the_hook_fails_closed() {
    let e = Env::new("stale-bundle");
    let original = String::from_utf8(crate::common::pristine_bytes(&e.plugin(), "engine.toml")).unwrap();
    let mut stale = original.clone().into_bytes();
    *stale.last_mut().unwrap() = b' ';
    let stale = String::from_utf8(stale).unwrap();
    let digest = |text: &str| ring::digest::digest(&ring::digest::SHA256, text.as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>();
    let (path, text) = engine_bundle(&e.plugin());
    let text = text.replacen(&original, &stale, 1).replacen(&digest(&original), &digest(&stale), 1);
    std::fs::write(path, text).unwrap();
    assert!(
        ah_engine::defaults::Manifest::load(&e.plugin()).unwrap().verified_twin("engine.toml").is_none(),
        "the entry's own SHA cannot override the shipped SHA"
    );
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 75, "a stale bundled entry is ignored: {err}");
    assert!(err.contains("parse"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

#[test]
fn a_truncated_bundle_entry_is_ignored_without_a_panic() {
    let e = Env::new("truncated-bundle");
    let (path, text) = engine_bundle(&e.plugin());
    let at = text.find("\nengine.toml\t").unwrap() + 1;
    let end = at + text[at..].find('\n').unwrap() + 1;
    std::fs::write(path, &text[..end]).unwrap();
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 75, "a truncated bundled entry is ignored: {err}");
    assert!(!err.contains("panicked"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}

#[test]
fn a_bad_bundle_entry_header_is_ignored_without_a_panic() {
    let e = Env::new("bad-header-bundle");
    let (path, text) = engine_bundle(&e.plugin());
    let at = text.find("\nengine.toml\t").unwrap() + 1;
    let end = at + text[at..].find('\n').unwrap() + 1;
    std::fs::write(path, format!("{}bad header\n{}", &text[..at], &text[end..])).unwrap();
    e.corrupt(&e.plugin().join("engine/defaults/engine.toml"));
    let (code, err) = e.hook();
    assert_eq!(code, 75, "a malformed bundled entry is ignored: {err}");
    assert!(!err.contains("panicked"), "{err}");
    ah_engine::discard::harmless(std::fs::remove_dir_all(&e.dir));
}
