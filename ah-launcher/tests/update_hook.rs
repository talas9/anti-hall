//! `ah-hook update` with an archive that also ships the thin client: the client is swapped atomically, kept as `.prev`, put back at once
//! when it fails its own self-test, and brought back by `--rollback`. Scratch HOME and plugin root only; the "engines" are shell scripts.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const ENGINE: &str = "#!/bin/sh\n[ \"$1\" = doctor ] && { [ \"$2\" = --install-check ]; exit $?; }\n[ \"$1\" = version ] && echo 3.0.0\nexit 0\n";
const BAD_HOOK: &str = "#!/bin/sh\necho 'self-test refused'\nexit 1\n";

fn exe(p: &Path, body: &[u8]) {
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A release archive `top/ah-engine` + `top/ah-hook`; returns (archive, its sha256).
fn archive(e: &Env, hook: &[u8]) -> (PathBuf, String) {
    let top = "ah-engine-v3.0.0-x86_64-unknown-linux-gnu";
    let pkg = e.path("pkg");
    let _ = std::fs::remove_dir_all(&pkg);
    std::fs::create_dir_all(pkg.join(top)).unwrap();
    exe(&pkg.join(top).join("ah-engine"), ENGINE.as_bytes());
    exe(&pkg.join(top).join("ah-hook"), hook);
    let tgz = e.path("release.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&tgz)
            .arg("-C")
            .arg(&pkg)
            .arg(top)
            .status()
            .unwrap()
            .success()
    );
    let o = Command::new("shasum")
        .args(["-a", "256"])
        .arg(&tgz)
        .output()
        .unwrap();
    (
        tgz,
        String::from_utf8_lossy(&o.stdout)
            .split_whitespace()
            .next()
            .unwrap()
            .to_string(),
    )
}

fn update(e: &Env, args: &[&str]) -> (i32, String) {
    update_env(e, args, &[])
}

/// [`update`] with extra environment variables (a host plugin-root variable, an operator override).
fn update_env(e: &Env, args: &[&str], envs: &[(&str, &Path)]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_ah-hook"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &e.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1")
        .envs(envs.iter().copied())
        .arg("--plugin-root")
        .arg(&e.root)
        .arg("update")
        .args(args)
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

fn setup(tag: &str) -> (Env, PathBuf, PathBuf, Vec<u8>) {
    let e = Env::new(tag);
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("ah-engine"),
        "#!/bin/sh\n[ \"$1\" = version ] && echo 1.0.0\nexit 0\n".as_bytes(),
    );
    // the installed thin client: a copy of the real one, so it passes its own self-test when it is put back
    let real = std::fs::read(env!("CARGO_BIN_EXE_ah-hook")).unwrap();
    exe(&bin.join("ah-hook"), &real);
    (e, bin.join("ah-engine"), bin.join("ah-hook"), real)
}

#[test]
fn update_skips_links_for_an_empty_directory_or_disabled_setting() {
    for disabled in [false, true] {
        let (e, _, _, real) = setup("uh-no-links");
        let local = e.home.join(".local/bin");
        std::fs::create_dir_all(&local).unwrap();
        if disabled {
            std::fs::write(
                e.home.join(".anti-hall/settings.json"),
                r#"{"install":{"pathLinks":false}}"#,
            )
            .unwrap();
        } else {
            e.set("paths.local_bin", r#""""#);
        }
        let (tgz, sha) = archive(&e, &real);
        let (code, out) = update(
            &e,
            &[
                "--from",
                tgz.to_str().unwrap(),
                "--sha256",
                &sha,
                "--no-restart",
            ],
        );
        assert_eq!(code, 0, "{out}");
        for dir in [&e.home, &local] {
            for name in ["ah-hook", "ah-engine"] {
                assert_eq!(
                    dir.join(name).symlink_metadata().unwrap_err().kind(),
                    std::io::ErrorKind::NotFound
                );
            }
        }
    }
}

#[test]
fn a_good_thin_client_in_the_archive_replaces_the_installed_one_and_the_old_is_kept() {
    let (e, engine, hook, real) = setup("uh-good");
    let local = e.home.join(".local/bin");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("ah-engine"), b"owner").unwrap();
    let mut newhook = real.clone();
    newhook.extend_from_slice(b"\n"); // a different file that is still the real program
    let (tgz, sha) = archive(&e, &newhook);
    let (code, out) = update(
        &e,
        &[
            "--from",
            tgz.to_str().unwrap(),
            "--sha256",
            &sha,
            "--no-restart",
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read(local.join("ah-engine")).unwrap(), b"owner");
    assert_eq!(std::fs::read_link(local.join("ah-hook")).unwrap(), hook);
    assert_eq!(
        std::fs::read(&hook).unwrap(),
        newhook,
        "the new thin client is in place\n{out}"
    );
    assert_eq!(
        std::fs::read(hook.with_extension("prev")).unwrap(),
        real,
        "the old one is kept as .prev"
    );
    assert!(out.contains("ah-hook: updated"), "{out}");
    assert_eq!(std::fs::read_to_string(&engine).unwrap(), ENGINE);
}

#[test]
fn a_thin_client_that_fails_its_self_test_is_put_back_at_once() {
    let (e, engine, hook, real) = setup("uh-bad");
    let (tgz, sha) = archive(&e, BAD_HOOK.as_bytes());
    // the candidate launcher is the new (bad) one, so the pre-swap self-test already refuses: nothing at all is replaced
    let (code, out) = update(
        &e,
        &[
            "--from",
            tgz.to_str().unwrap(),
            "--sha256",
            &sha,
            "--no-restart",
        ],
    );
    assert_eq!(code, 1, "{out}");
    assert_eq!(
        std::fs::read(&hook).unwrap(),
        real,
        "the installed thin client is untouched\n{out}"
    );
    assert!(
        std::fs::read_to_string(&engine).unwrap().contains("1.0.0"),
        "so is the engine"
    );
    // the same archive with an explicit good launcher for the pre-swap test: the swap happens, the post-swap self-test refuses the
    // new client, and it is put back at once while the engine update stands
    let good = e.path("good-launcher");
    exe(&good, &real);
    let (code, out) = update(
        &e,
        &[
            "--from",
            tgz.to_str().unwrap(),
            "--sha256",
            &sha,
            "--no-restart",
            "--launcher",
            good.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        std::fs::read(&hook).unwrap(),
        real,
        "the failing client was put back\n{out}"
    );
    assert!(out.contains("put back at once"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&engine).unwrap(),
        ENGINE,
        "the engine update stands"
    );
}

#[test]
fn rollback_brings_back_the_previous_engine_and_thin_client() {
    let (e, engine, hook, real) = setup("uh-rb");
    let mut newhook = real.clone();
    newhook.extend_from_slice(b"\n");
    let (tgz, sha) = archive(&e, &newhook);
    assert_eq!(
        update(
            &e,
            &[
                "--from",
                tgz.to_str().unwrap(),
                "--sha256",
                &sha,
                "--no-restart"
            ]
        )
        .0,
        0
    );
    let (code, out) = update(&e, &["--rollback", "--no-restart"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        std::fs::read_to_string(&engine).unwrap().contains("1.0.0"),
        "{out}"
    );
    assert_eq!(
        std::fs::read(&hook).unwrap(),
        real,
        "the previous thin client is back\n{out}"
    );
    assert!(out.contains("ah-hook: rolled back"), "{out}");
}

/// The install record in the scratch state directory (#1282), parsed.
fn record(e: &Env) -> serde_json::Value {
    std::fs::read_to_string(e.state.join("install.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

#[test]
fn a_successful_update_never_moves_the_install_record() {
    let (e, _, _, real) = setup("uh-record");
    let seeded = r#"{"source":"release","version":"1.0.0"}"#;
    std::fs::write(e.state.join("install.json"), seeded).unwrap();
    let (tgz, sha) = archive(&e, &real);
    let real_run = [
        "--from",
        tgz.to_str().unwrap(),
        "--sha256",
        &sha,
        "--no-restart",
    ];
    // whatever a caller names (a plugin-root variable), and even with host hook settings naming a live root: the thin client's
    // update leaves the record exactly as it was (only an owner-run `ah-engine update` moves the trusted root, #1272)
    let (code, out) = update_env(
        &e,
        &real_run,
        &[
            ("AH_ENGINE_PLUGIN_ROOT", e.root.as_path()),
            ("CLAUDE_PLUGIN_ROOT", e.root.as_path()),
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert!(record(&e)["plugin_root"].is_null(), "{out}");
    let planted = Env::new("uh-record-planted");
    e.host_hooks(&e.root);
    let (code, out) = update_env(
        &e,
        &real_run,
        &[("CLAUDE_PLUGIN_ROOT", planted.root.as_path())],
    );
    assert_eq!(code, 0, "{out}");
    let rec = record(&e);
    assert!(rec["plugin_root"].is_null(), "{rec}\n{out}");
    assert_eq!(rec["source"], "release", "the routine's fields stay");
    assert!(
        !std::fs::read_dir(&e.state)
            .unwrap()
            .flatten()
            .any(|f| f.file_name().to_string_lossy().contains("install.json.tmp"))
    );
}

#[test]
fn ah_hook_install_never_writes_the_install_record() {
    let e = Env::new("ih-record");
    let top = "ah-engine-v3.0.0-x86_64-unknown-linux-gnu";
    let real = std::fs::read(env!("CARGO_BIN_EXE_ah-hook")).unwrap();
    let (tgz, sha) = archive(&e, &real);
    let rel = e.path("rel/ah-engine-v3.0.0");
    std::fs::create_dir_all(&rel).unwrap();
    std::fs::copy(&tgz, rel.join(format!("{top}.tar.gz"))).unwrap();
    std::fs::write(
        e.root.join("ah-engine.lock"),
        format!(r#"{{"schema":1,"version":"3.0.0","assets":{{"{top}.tar.gz":"{sha}"}}}}"#),
    )
    .unwrap();
    let install = |host: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ah-hook"));
        c.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &e.home)
            .env("AH_ENGINE_TEST_HOOKS", "1")
            .env("AH_WRAPPER_TEST", "1")
            .env("AH_BOOTSTRAP_UNAME_S", "Linux")
            .env("AH_BOOTSTRAP_UNAME_M", "x86_64")
            .env("AH_BOOTSTRAP_LIBC", "gnu")
            .env(
                "AH_ENGINE_RELEASE_BASE",
                format!("file://{}", e.path("rel").display()),
            );
        if host {
            c.env("CLAUDE_PLUGIN_ROOT", &e.root);
        }
        let o = c
            .arg("--plugin-root")
            .arg(&e.root)
            .arg("install")
            .output()
            .unwrap();
        let out = format!(
            "{}{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr),
            e.log()
        );
        assert_eq!(o.status.code(), Some(0), "{out}");
        out
    };
    // the caller's `--plugin-root` and plugin-root variable name the plugin: installed, but no record
    let out = install(true);
    assert_eq!(
        std::fs::read_to_string(e.state.join("bin/ah-engine")).unwrap(),
        ENGINE,
        "{out}"
    );
    assert!(!e.state.join("install.json").exists(), "{out}");
    // the host's own hook settings name it: still no record (only an owner-run `ah-engine update` writes one)
    std::fs::remove_file(e.state.join("bin/ah-engine")).unwrap();
    e.host_hooks(&e.root);
    let out = install(false);
    assert_eq!(
        std::fs::read_to_string(e.state.join("bin/ah-engine")).unwrap(),
        ENGINE,
        "{out}"
    );
    assert!(!e.state.join("install.json").exists(), "{out}");
}

#[test]
fn the_launcher_start_never_changes_the_install_record() {
    let start = |e: &Env, host: bool, flag: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ah-hook"));
        c.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &e.home)
            .env("AH_ENGINE_TEST_HOOKS", "1")
            .env("AH_WRAPPER_TEST", "1");
        if host {
            c.env("CLAUDE_PLUGIN_ROOT", &e.root);
        }
        c.arg("install").arg("--print-target");
        if flag {
            c.arg("--plugin-root").arg(&e.root);
        }
        let o = c.output().unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
    };
    // a plugin only a caller names (a plugin-root variable, `--plugin-root`): nothing written
    let e = Env::new("mig-named");
    start(&e, true, true);
    assert!(!e.state.join("install.json").exists());
    // the host's hook settings name the plugin, no record yet: still none (the start no longer heals or creates it)
    let e = Env::new("mig-missing");
    e.host_hooks(&e.root);
    start(&e, false, false);
    assert!(!e.state.join("install.json").exists());
    // a record naming another root (planted, or an older plugin version) stays exactly as it was: stale, which fails closed
    let e = Env::new("mig-existing");
    let other = Env::new("mig-other");
    e.host_hooks(&e.root);
    std::fs::create_dir_all(&e.state).unwrap();
    let text = format!(
        r#"{{"plugin_root":"{}","source":"release"}}"#,
        other.root.display()
    );
    std::fs::write(e.state.join("install.json"), &text).unwrap();
    start(&e, false, false);
    assert_eq!(
        std::fs::read_to_string(e.state.join("install.json")).unwrap(),
        text
    );
}

/// `update --auto --dry-run` says what it decided; before, a switched-off automatic update printed nothing at all (exit 0), which
/// read as "broken" next to `--channel stable --dry-run`. A real automatic run (the session start) stays silent.
#[test]
fn a_dry_automatic_update_names_its_decision_and_a_real_one_stays_silent() {
    let (e, _engine, _hook, _real) = setup("uh-auto-off");
    let run = |extra: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_ah-hook"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &e.home)
            .env("AH_ENGINE_TEST_HOOKS", "1")
            .env("AH_WRAPPER_TEST", "1")
            .env("AH_ENGINE_AUTO_UPDATE", "off")
            .arg("--plugin-root")
            .arg(&e.root)
            .arg("update")
            .arg("--auto")
            .args(extra)
            .output()
            .unwrap();
        (
            o.status.code().unwrap_or(-1),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    };
    let (code, out) = run(&["--dry-run"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("automatic update is off"),
        "the dry run names the decision\n{out}"
    );
    let (code, out) = run(&[]);
    assert_eq!(
        (code, out.trim()),
        (0, ""),
        "a real automatic run is silent"
    );
}

#[test]
fn failed_post_install_doctor_restores_both_binaries() {
    let (e, engine, hook, real) = setup("uh-doctor-fail");
    let previous_engine = std::fs::read(&engine).unwrap();
    let mut newhook = real.clone();
    newhook.extend_from_slice(b"\n");
    let (tgz, _) = archive(&e, &newhook);
    let pkg_engine = e.path("pkg/ah-engine-v3.0.0-x86_64-unknown-linux-gnu/ah-engine");
    exe(&pkg_engine, b"#!/bin/sh\n[ \"$1\" = doctor ] && { echo 'broken plugin tree'; exit 1; }\n[ \"$1\" = version ] && echo 3.0.0\nexit 0\n");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&tgz)
            .arg("-C")
            .arg(e.path("pkg"))
            .arg("ah-engine-v3.0.0-x86_64-unknown-linux-gnu")
            .status()
            .unwrap()
            .success()
    );
    let (code, out) = update(
        &e,
        &["--from", tgz.to_str().unwrap(), "--yes", "--no-restart"],
    );
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("broken plugin tree"), "{out}");
    assert_eq!(std::fs::read(engine).unwrap(), previous_engine);
    assert_eq!(std::fs::read(hook).unwrap(), real);
    assert!(!e.state.join("update.installed").exists());
}

fn live_transaction(e: &Env, actual: &Path, engine: &Path) -> PathBuf {
    let journal = e.path("native-journal");
    let script = e.script(
        "native-install",
        &format!(
            r#"
set -e
journal='{}'
actual='{}'
engine='{}'
printf '%s\n' "$*" >> '{}'
if [ "$1" = install ]; then
  journal="$4"
  mkdir -p "$journal"
  cp "$engine" "$journal/engine"
  mv "$actual" "$journal/plugin"
  cp -RP "$3" "$actual"
  cp "$2/ah-engine" "$engine"
  printf 'native installer warning\n' >&2
  printf '{{"installed":{{"deploy":"%s"}}}}' "$journal"
else
  journal="$2"
  [ -f "$journal/engine" ] || exit 0
  mv "$actual" "$journal/failed"
  mv "$journal/plugin" "$actual"
  cp "$journal/engine" "$engine"
fi
"#,
            journal.display(),
            actual.display(),
            engine.display(),
            e.path("native-argv.log").display()
        ),
    );
    e.set(
        "updater.live_install_cmd",
        &format!(
            "[\"{}\", \"install\", \"{{stage}}\", \"{{tree}}\", \"{{deploy}}\", \"{{auto}}\"]",
            script.display()
        ),
    );
    e.set(
        "updater.live_restore_cmd",
        &format!(
            "[\"{}\", \"install\", \"{{stage}}\", \"{{tree}}\", \"{{deploy}}\", \"{{auto}}\"]",
            script.display()
        ),
    );
    e.set(
        "updater.live_rollback_cmd",
        &format!(
            "[\"{}\", \"rollback\", \"{{deploy}}\", \"{{auto}}\"]",
            script.display()
        ),
    );
    script
}

fn tree_bytes(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn collect(root: &Path, path: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    collect(root, root, &mut out);
    out
}

fn real_previous_release_engine(e: &Env) -> PathBuf {
    if let Some(path) = std::env::var_os("AH_TEST_RELEASE_ENGINE") {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "historical engine fixture missing: {}",
            path.display()
        );
        // a later release takes its record directory from the user database, whatever HOME says: it would write the live one (T-1243)
        let out = Command::new(&path)
            .arg("version")
            .env_clear()
            .env("HOME", &e.home)
            .env("AH_ENGINE_PLUGIN_ROOT", &e.root)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let version = text.split_whitespace().last().unwrap_or_default();
        assert_eq!(
            version.split('+').next(),
            Some("0.3.41"),
            "AH_TEST_RELEASE_ENGINE must be the engine of v0.308.0, not {version:?}"
        );
        return path;
    }
    let build = e.path("release-engine-build");
    std::fs::create_dir_all(&build).unwrap();
    let archive = build.join("source.tar");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        Command::new("git")
            .current_dir(repo)
            .args(["archive", "v0.308.0", "--output"])
            .arg(&archive)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("tar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&build)
            .status()
            .unwrap()
            .success()
    );
    let target = build.join("target");
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .current_dir(build.join("ah-engine"))
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_INCREMENTAL", "0")
        .env("AH_ENGINE_PLUGIN_ROOT", build.join("plugins/anti-hall"))
        .args(["build", "--profile", "test-fast", "--bin", "ah-engine"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "historical engine build failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    target.join("test-fast/ah-engine")
}

#[test]
fn live_rollback_preserves_the_real_old_operator_bundle() {
    let (e, engine, _hook, _) = setup("uh-real-old-operator");
    // Owners can retain older settings across a kit update. Force this new log
    // setting through the launcher's built-in mirror while exercising real rollback.
    let settings_file = e.root.join("engine/defaults/engine.toml");
    let mut settings = std::fs::read_to_string(&settings_file).unwrap();
    let section = settings.find("[updater.rollback_native_skipped]").unwrap();
    let end = settings[section + 1..]
        .find("\n[")
        .map_or(settings.len(), |offset| section + 1 + offset);
    settings.replace_range(section..end, "");
    let parsed: toml::Table = settings.parse().unwrap();
    assert!(parsed["updater"].get("rollback_native_skipped").is_none());
    std::fs::write(&settings_file, settings).unwrap();
    let kit = e.home.join(".anti-hall/ah-engine-live");
    let bundle = kit.join("bundle");
    let previous = kit.join("bundle.pre-update-1");
    let archive = e.path("old-release.tar");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(
        Command::new("git")
            .current_dir(repo)
            .args(["archive", "v0.308.0", "plugins/anti-hall", "--output"])
            .arg(&archive)
            .status()
            .unwrap()
            .success()
    );
    let old_engine = real_previous_release_engine(&e);
    for release in [&bundle, &previous] {
        std::fs::create_dir_all(release.join("plugin")).unwrap();
        assert!(
            Command::new("tar")
                .arg("-xf")
                .arg(&archive)
                .arg("-C")
                .arg(release.join("plugin"))
                .arg("--strip-components=2")
                .status()
                .unwrap()
                .success()
        );
        std::fs::copy(&old_engine, release.join("ah-engine")).unwrap();
    }
    let original_readme = std::fs::read(bundle.join("plugin/README.md")).unwrap();
    let mut restored_readme = original_readme.clone();
    restored_readme.extend_from_slice(b"\nRollback target documentation.\n");
    std::fs::write(previous.join("plugin/README.md"), &restored_readme).unwrap();
    std::fs::copy(&old_engine, &engine).unwrap();
    std::fs::create_dir_all(bundle.join("empty-directory")).unwrap();
    std::os::unix::fs::symlink("missing-owner-target", bundle.join("owner-link")).unwrap();
    fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, (u8, Vec<u8>)> {
        fn collect(
            root: &Path,
            dir: &Path,
            files: &mut std::collections::BTreeMap<PathBuf, (u8, Vec<u8>)>,
        ) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                let value = if kind.is_symlink() {
                    use std::os::unix::ffi::OsStrExt;
                    (
                        b'l',
                        std::fs::read_link(&path)
                            .unwrap()
                            .as_os_str()
                            .as_bytes()
                            .to_vec(),
                    )
                } else if kind.is_dir() {
                    collect(root, &path, files);
                    (b'd', Vec::new())
                } else {
                    (b'f', std::fs::read(&path).unwrap())
                };
                files.insert(path.strip_prefix(root).unwrap().to_path_buf(), value);
            }
        }
        let mut files = std::collections::BTreeMap::new();
        collect(root, root, &mut files);
        files
    }
    let before = snapshot(&bundle);
    std::fs::create_dir_all(kit.join("state")).unwrap();
    std::fs::write(kit.join("state/live.json"), "{}").unwrap();
    exe(&kit.join("go-live.sh"), format!(
        "#!/bin/sh\n[ \"$AH_ENGINE_PLUGIN_ROOT\" = '{}/bundle/plugin' ] || exit 91\ncp '{}/bundle/ah-engine' '{}.restored' && chmod +x '{}.restored' && mv '{}.restored' '{}'\n",
        kit.display(), kit.display(), engine.display(), engine.display(), engine.display(), engine.display()
    ).as_bytes());
    let (code, out) = update(&e, &["--rollback", "--yes", "--no-restart"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        std::fs::read(&engine).unwrap(),
        std::fs::read(&old_engine).unwrap()
    );
    assert!(
        out.contains("event=rollback_native_skipped count=1"),
        "{out}"
    );
    let preserved: Vec<_> = std::fs::read_dir(&kit)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("bundle.pre-rollback-")
                && path.is_dir()
        })
        .collect();
    assert_eq!(preserved.len(), 1, "{out}");
    assert_eq!(
        std::fs::read(bundle.join("plugin/README.md")).unwrap(),
        restored_readme
    );
    assert_eq!(
        std::fs::read(preserved[0].join("plugin/README.md")).unwrap(),
        original_readme
    );
    assert_eq!(
        snapshot(&preserved[0]),
        before,
        "old operator mutated the departing bundle"
    );
    let log = std::fs::read_to_string(e.state.join("update.log")).unwrap();
    assert!(
        log.contains("event=rollback_native_skipped count=1"),
        "{log}"
    );
}

#[test]
fn failed_live_activation_restores_bundle_and_binaries() {
    for mode in [0, 1, 2, 3] {
        let exit_code = i32::from(mode == 1);
        let (e, engine, hook, real) = setup("uh-live-fail");
        let previous_engine = std::fs::read(&engine).unwrap();
        let kit = e.home.join(".anti-hall/ah-engine-live");
        std::fs::create_dir_all(kit.join("state")).unwrap();
        std::fs::write(kit.join("state/live.json"), "{}").unwrap();
        std::fs::create_dir_all(kit.join("bundle/plugin")).unwrap();
        exe(&kit.join("bundle/ah-engine"), &previous_engine);
        std::fs::write(kit.join("bundle/plugin/owner"), "retained").unwrap();
        exe(
        &kit.join("go-live.sh"),
        format!(
            "#!/bin/sh\nif [ '{mode}' = 2 ]; then printf 'changed owner' > '{}/bundle/plugin/owner'; else\nprintf 'changed' > '{}'\nprintf 'changed' > '{}'\nprintf 'corrupt backup' > '{}.prev'\nprintf 'corrupt backup' > '{}.prev'\nprintf 'extra' > '{}/bundle/plugin/extra.js'\nfi\nexit {exit_code}\n",
            kit.display(),
            engine.display(),
            hook.display(),
            engine.display(),
            hook.display(),
            kit.display()
        )
        .as_bytes(),
    );
        let actual = e.path("actual-live-plugin");
        std::fs::create_dir_all(&actual).unwrap();
        std::fs::write(actual.join("prior-file"), "prior tree").unwrap();
        let previous_actual = tree_bytes(&actual);
        let native = live_transaction(&e, &actual, &engine);
        if mode == 3 {
            let script = std::fs::read_to_string(&native).unwrap();
            std::fs::write(
                &native,
                script.replace(
                    "printf '{\"installed\":{\"deploy\":\"%s\"}}'",
                    "printf 'malformed response %s'",
                ),
            )
            .unwrap();
        }
        let previous_tree = tree_bytes(&kit.join("bundle"));
        let (tgz, sha) = archive(&e, &real);
        let (code, out) = update(
            &e,
            &[
                "--from",
                tgz.to_str().unwrap(),
                "--sha256",
                &sha,
                "--no-restart",
            ],
        );
        assert_eq!(code, 1, "{out}");
        if mode == 2 {
            assert!(out.contains("changed installed file: owner"), "{out}");
        } else if mode < 2 {
            assert!(out.contains("extra installed file: extra.js"), "{out}");
        } else {
            assert!(out.contains("malformed response"), "{out}");
        }
        assert_eq!(std::fs::read(engine).unwrap(), previous_engine);
        assert_eq!(std::fs::read(hook).unwrap(), real);
        assert_eq!(tree_bytes(&kit.join("bundle")), previous_tree);
        assert_eq!(tree_bytes(&actual), previous_actual);
        assert_eq!(
            std::fs::read_to_string(kit.join("bundle/plugin/owner")).unwrap(),
            "retained"
        );
    }
}

/// #1272: the live-kit native transaction (install and rollback) gets `--auto` exactly when the update is automatic (a scheduled or
/// session-start run), so the engine routine it runs never moves the install record's plugin root for it; an owner's run passes
/// nothing (its empty `{auto}` element is dropped, not passed as an empty argument).
#[test]
fn a_live_kit_update_passes_auto_to_the_native_transaction_only_when_automatic() {
    for auto in [true, false] {
        let (e, engine, _, real) = setup("uh-live-auto");
        let kit = e.home.join(".anti-hall/ah-engine-live");
        std::fs::create_dir_all(kit.join("state")).unwrap();
        std::fs::write(kit.join("state/live.json"), "{}").unwrap();
        let old = kit.join("bundle/plugin");
        std::fs::create_dir_all(old.join("engine/defaults")).unwrap();
        std::fs::copy(&engine, kit.join("bundle/ah-engine")).unwrap();
        let actual = e.path("actual-live-plugin");
        std::fs::create_dir_all(&actual).unwrap();
        live_transaction(&e, &actual, &engine);
        // the live activation fails, so the transaction is installed and then rolled back: both calls are logged
        exe(&kit.join("go-live.sh"), b"#!/bin/sh\nexit 1\n");
        let (tgz, sha) = archive(&e, &real);
        let files = e.path("downloads");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::copy(&tgz, files.join("release.tar.gz")).unwrap();
        std::fs::write(
            files.join("releases"),
            r#"[{"tag_name":"ah-engine-dev-abc12345"}]"#,
        )
        .unwrap();
        std::fs::write(files.join("SHA256SUMS"), format!("{sha}  release.tar.gz\n")).unwrap();
        std::fs::write(files.join("COMMIT"), "a".repeat(40)).unwrap();
        let fetch = e.script("fetch", &format!("cp '{}/'\"$1\" \"$2\"", files.display()));
        e.set(
            "updater.curl_cmd_test",
            &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", fetch.display()),
        );
        e.set("updater.releases_url", "\"releases\"");
        e.set("updater.download_url", "\"{name}\"");
        e.set("updater.asset_name", "\"release.tar.gz\"");
        e.set("updater.attest_cmd", "[\"true\"]");
        e.set("updater.git_init_cmd", "[\"true\"]");
        e.set("updater.git_fetch_cmd", "[\"true\"]");
        let src = e.path("release-source/plugins/anti-hall");
        std::fs::create_dir_all(src.join("engine/defaults")).unwrap();
        std::fs::write(src.join("engine/defaults/index.toml"), "release index").unwrap();
        let source_tar = e.path("source.tar");
        assert!(
            Command::new("tar")
                .arg("-cf")
                .arg(&source_tar)
                .arg("-C")
                .arg(e.path("release-source"))
                .arg("plugins")
                .status()
                .unwrap()
                .success()
        );
        e.set(
            "updater.git_archive_cmd",
            &format!("[\"cp\", \"{}\", \"{{out}}\"]", source_tar.display()),
        );
        let (code, out) = if auto {
            update_env(
                &e,
                &["--auto", "--no-restart"],
                &[("AH_ENGINE_AUTO_UPDATE", Path::new("dev"))],
            )
        } else {
            update(&e, &["--channel", "dev", "--no-restart"])
        };
        assert_eq!(code, 1, "auto={auto}: {out}");
        let log = std::fs::read_to_string(e.path("native-argv.log")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        assert!(
            lines.iter().any(|l| l.starts_with("install "))
                && lines.iter().any(|l| l.starts_with("rollback ")),
            "auto={auto}: the install and the rollback both ran: {log}\n{out}"
        );
        for l in &lines {
            assert_eq!(l.ends_with(" --auto"), auto, "auto={auto}: {l}");
            assert!(!l.ends_with(' '), "no empty argument is passed: {l:?}");
        }
    }
}

#[test]
fn live_release_drops_old_files_and_preserves_owner_edits() {
    for symlink_ancestor in [false, true] {
        let (e, engine, _, real) = setup("uh-live-tree");
        let kit = e.home.join(".anti-hall/ah-engine-live");
        std::fs::create_dir_all(kit.join("state")).unwrap();
        std::fs::write(kit.join("state/live.json"), "{}").unwrap();
        let old = kit.join("bundle/plugin");
        std::fs::create_dir_all(old.join("engine/logic/lib")).unwrap();
        std::fs::create_dir_all(old.join("engine/defaults")).unwrap();
        std::fs::write(old.join("engine/logic/lib/dropped.js"), "old").unwrap();
        std::fs::create_dir_all(old.join("engine/logic/replaced")).unwrap();
        std::fs::write(old.join("engine/logic/replaced/user.txt"), "user content").unwrap();
        std::fs::write(old.join("engine/logic/expanded"), "owner file").unwrap();
        std::os::unix::fs::symlink("dropped.js", old.join("engine/logic/lib/user-link.js"))
            .unwrap();
        std::fs::write(old.join("engine/defaults/owner.toml"), "owner edit").unwrap();
        std::fs::write(old.join("web.toml"), "owner web").unwrap();
        std::fs::create_dir_all(old.join("engine/defaults.pristine")).unwrap();
        std::fs::write(
            old.join("engine/defaults.pristine/unchanged.toml"),
            "previous",
        )
        .unwrap();
        std::fs::write(old.join("engine/defaults/unchanged.toml"), "previous").unwrap();
        std::fs::write(old.join("local-notes.txt"), "owner notes").unwrap();
        std::fs::write(old.join("engine/logic/local.bak"), "owner backup").unwrap();
        std::fs::copy(&engine, kit.join("bundle/ah-engine")).unwrap();
        let actual = e.path("actual-live-plugin");
        std::fs::create_dir_all(actual.join("engine/logic/lib")).unwrap();
        std::fs::write(actual.join("engine/logic/lib/dropped.js"), "old actual").unwrap();
        live_transaction(&e, &actual, &engine);
        std::os::unix::fs::symlink("owner.toml", old.join("engine/defaults/owner-link.toml"))
            .unwrap();

        exe(
            &kit.join("go-live.sh"),
            format!(
                "#!/bin/sh\ncp '{}/bundle/ah-engine' '{}'\n",
                kit.display(),
                engine.display()
            )
            .as_bytes(),
        );

        // The release and Git commands use local fixtures, under the scratch HOME's test settings.
        let (tgz, sha) = archive(&e, &real);
        let files = e.path("downloads");
        std::fs::create_dir_all(&files).unwrap();
        std::fs::copy(&tgz, files.join("release.tar.gz")).unwrap();
        std::fs::write(
            files.join("releases"),
            r#"[{"tag_name":"ah-engine-dev-abc12345"}]"#,
        )
        .unwrap();
        std::fs::write(files.join("SHA256SUMS"), format!("{sha}  release.tar.gz\n")).unwrap();
        std::fs::write(files.join("COMMIT"), "a".repeat(40)).unwrap();
        let fetch = e.script("fetch", &format!("cp '{}/'\"$1\" \"$2\"", files.display()));
        e.set(
            "updater.curl_cmd_test",
            &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", fetch.display()),
        );
        e.set("updater.releases_url", "\"releases\"");
        e.set("updater.download_url", "\"{name}\"");
        e.set("updater.asset_name", "\"release.tar.gz\"");
        e.set("updater.attest_cmd", "[\"true\"]");
        e.set("updater.git_init_cmd", "[\"true\"]");
        e.set("updater.git_fetch_cmd", "[\"true\"]");
        let src = e.path("release-source/plugins/anti-hall");
        std::fs::create_dir_all(src.join("engine/defaults")).unwrap();
        std::fs::create_dir_all(src.join("engine/logic/lib")).unwrap();
        std::fs::write(src.join("engine/defaults/index.toml"), "release index").unwrap();
        std::fs::write(src.join("engine/defaults/unchanged.toml"), "new release").unwrap();
        std::fs::write(src.join("engine/logic/lib/current.js"), "current").unwrap();
        std::fs::write(src.join("engine/logic/replaced"), "new release file").unwrap();
        std::fs::create_dir_all(src.join("engine/logic/expanded")).unwrap();
        std::fs::write(
            src.join("engine/logic/expanded/new.js"),
            "new release child",
        )
        .unwrap();
        std::fs::write(src.join("web.toml"), "release web").unwrap();
        std::fs::write(src.join("local-notes.txt"), "release placeholder").unwrap();
        std::fs::write(src.join("engine/logic/local.bak"), "release backup").unwrap();
        let outside = e.path("outside-owner");
        if symlink_ancestor {
            std::fs::rename(src.join("engine"), &outside).unwrap();
            std::os::unix::fs::symlink(&outside, src.join("engine")).unwrap();
        }
        let source_tar = e.path("source.tar");
        assert!(
            Command::new("tar")
                .arg("-cf")
                .arg(&source_tar)
                .arg("-C")
                .arg(e.path("release-source"))
                .arg("plugins")
                .status()
                .unwrap()
                .success()
        );
        e.set(
            "updater.git_archive_cmd",
            &format!("[\"cp\", \"{}\", \"{{out}}\"]", source_tar.display()),
        );
        let (code, out) = update(&e, &["--channel", "dev", "--no-restart"]);
        if symlink_ancestor {
            assert_eq!(code, 1, "{out}");
            assert_eq!(
                std::fs::read_to_string(outside.join("defaults/index.toml")).unwrap(),
                "release index"
            );
            assert!(!outside.join("defaults/owner.toml").exists());
            assert!(actual.join("engine/logic/lib/dropped.js").exists());
            continue;
        }
        assert_eq!(code, 0, "{out}");
        assert!(!old.join("engine/logic/lib/dropped.js").exists());
        let retired = e.state.join("retired");
        let saved = std::fs::read_dir(&retired)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("engine/logic/lib/dropped.js"))
            .find(|path| path.exists())
            .expect("dropped bundle file retained outside loadable tree");
        assert_eq!(std::fs::read_to_string(saved).unwrap(), "old");
        let saved_dir = std::fs::read_dir(&retired)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("engine/logic/replaced/user.txt"))
            .find(|path| path.exists())
            .expect("directory replaced by file is retained");
        assert_eq!(std::fs::read_to_string(saved_dir).unwrap(), "user content");
        let saved_file = std::fs::read_dir(&retired)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("engine/logic/expanded"))
            .find(|path| path.is_file())
            .expect("file replaced by directory is retained");
        assert_eq!(std::fs::read_to_string(saved_file).unwrap(), "owner file");
        assert_eq!(
            std::fs::read_to_string(old.join("engine/logic/expanded/new.js")).unwrap(),
            "new release child"
        );
        assert_eq!(std::fs::read_dir(&retired).unwrap().count(), 1);
        assert!(
            out.contains("retained files,") && out.contains("bytes"),
            "{out}"
        );
        let saved_link = std::fs::read_dir(&retired)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("engine/logic/lib/user-link.js"))
            .find(|path| std::fs::symlink_metadata(path).is_ok())
            .expect("removed symlink is retained");
        assert_eq!(
            std::fs::read_link(saved_link).unwrap(),
            PathBuf::from("dropped.js")
        );
        assert_eq!(
            std::fs::read_to_string(old.join("engine/logic/lib/current.js")).unwrap(),
            "current"
        );
        assert_eq!(
            std::fs::read_to_string(old.join("engine/defaults/owner.toml")).unwrap(),
            "owner edit"
        );
        assert_eq!(
            std::fs::read_to_string(old.join("web.toml")).unwrap(),
            "owner web"
        );
        assert_eq!(
            std::fs::read_link(old.join("engine/defaults/owner-link.toml")).unwrap(),
            PathBuf::from("owner.toml")
        );
        assert_eq!(
            std::fs::read_to_string(old.join("engine/defaults/index.toml")).unwrap(),
            "release index"
        );
        assert_eq!(
            std::fs::read_to_string(old.join("local-notes.txt")).unwrap(),
            "owner notes"
        );
        assert_eq!(
            std::fs::read_to_string(old.join("engine/logic/local.bak")).unwrap(),
            "owner backup"
        );
        assert_eq!(
            std::fs::read_to_string(old.join("engine/defaults/unchanged.toml")).unwrap(),
            "new release"
        );
        assert!(!actual.join("engine/logic/lib/dropped.js").exists());
        assert_eq!(
            std::fs::read_to_string(actual.join("engine/logic/lib/current.js")).unwrap(),
            "current"
        );
        assert_eq!(std::fs::read_to_string(&engine).unwrap(), ENGINE);
        // A same-version bundle still has to reconcile an independently stale live root.
        std::fs::write(actual.join("engine/logic/lib/dropped-again.js"), "stray").unwrap();
        // the host's hook settings run the live kit's plugin (#1282): the record names it
        e.host_hooks(&old);
        let (code, out) = update(
            &e,
            &[
                "--from",
                tgz.to_str().unwrap(),
                "--sha256",
                &sha,
                "--no-restart",
            ],
        );
        assert_eq!(code, 0, "{out}");
        assert!(!actual.join("engine/logic/lib/dropped-again.js").exists());
        // the thin client's update never records a plugin root, whatever the host's hook settings name (#1272)
        assert!(record(&e)["plugin_root"].is_null(), "{}", record(&e));
    }
}

#[test]
fn live_rollback_to_the_real_previous_release_skips_the_host_doctor() {
    let (e, engine, hook, real) = setup("uh-legacy-release");
    let kit = e.home.join(".anti-hall/ah-engine-live");
    let previous = kit.join("bundle.pre-update-1");
    std::fs::create_dir_all(kit.join("bundle/plugin/engine")).unwrap();
    std::fs::copy(
        e.root.join("engine/install-check.toml"),
        kit.join("bundle/plugin/engine/install-check.toml"),
    )
    .unwrap();
    std::fs::create_dir_all(kit.join("state")).unwrap();
    std::fs::write(kit.join("state/live.json"), "{}").unwrap();
    std::fs::copy(&engine, kit.join("bundle/ah-engine")).unwrap();
    std::fs::create_dir_all(previous.join("plugin")).unwrap();
    let release = e.path("v0.308.0.tar");
    assert!(
        Command::new("git")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())
            .args(["archive", "v0.308.0", "plugins/anti-hall"])
            .arg("--output")
            .arg(&release)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("tar")
            .arg("-xf")
            .arg(&release)
            .arg("-C")
            .arg(previous.join("plugin"))
            .arg("--strip-components=2")
            .status()
            .unwrap()
            .success()
    );
    assert!(!previous.join("plugin/engine/install-check.toml").exists());
    let expected_tree = tree_bytes(&previous.join("plugin"));
    let release_messages: toml::Table =
        std::fs::read_to_string(previous.join("plugin/engine/defaults/messages.toml"))
            .unwrap()
            .parse()
            .unwrap();
    let rollback_message = release_messages["msg"]["updater_rolled_back_live"]["value"]
        .as_str()
        .unwrap();
    // The released parser ignores the new flag and runs its full doctor, which fails on this host.
    let old_engine = b"#!/bin/sh\nif [ \"$1\" = doctor ]; then printf '%s\\n' \"$*\" >> \"$AH_ENGINE_DIR/legacy-doctor\"; exit 1; fi\n[ \"$1\" = version ] && echo 0.3.41\nexit 0\n";
    exe(&previous.join("ah-engine"), old_engine);
    exe(&previous.join("ah-hook"), &real);
    exe(
        &kit.join("go-live.sh"),
        format!(
            "#!/bin/sh\ncp '{}/bundle/ah-engine' '{}'\n",
            kit.display(),
            engine.display()
        )
        .as_bytes(),
    );
    std::fs::create_dir_all(kit.join("bundle/plugin/engine/defaults")).unwrap();
    std::fs::copy(
        e.root.join("engine/defaults/routine.toml"),
        kit.join("bundle/plugin/engine/defaults/routine.toml"),
    )
    .unwrap();
    // The capability file belongs to the current release. Keep its release
    // manifest so rollback does not mistake these unchanged defaults for owner edits.
    std::fs::create_dir_all(kit.join("bundle/plugin/engine/defaults.pristine")).unwrap();
    std::fs::copy(
        common::repo_defaults()
            .parent()
            .unwrap()
            .join("defaults.pristine/index.sha256"),
        kit.join("bundle/plugin/engine/defaults.pristine/index.sha256"),
    )
    .unwrap();
    let modern_bundle = tree_bytes(&kit.join("bundle"));
    let actual = e.path("actual-live-plugin");
    std::fs::create_dir_all(&actual).unwrap();
    std::fs::write(actual.join("current"), "current release").unwrap();
    let native = live_transaction(&e, &actual, &engine);
    let script = std::fs::read_to_string(&native).unwrap();
    std::fs::write(&native, script.replace("set -e\n", r#"set -e
[ -f "$AH_ENGINE_PLUGIN_ROOT/engine/install-check.toml" ] || { echo 'operator has old runtime config' >&2; exit 91; }
[ -z "$AH_DEPLOY_ROOTS" ] || exit 92
if [ "$1" = install ]; then
  [ "$AH_DEPLOY_PRIMARY_ROOT" = "$3" ] || { echo 'wrong primary deployment root' >&2; exit 93; }
  [ ! -e "$3/engine/install-check.toml" ] || exit 94
fi
"#)).unwrap();
    let (code, out) = update(&e, &["--rollback", "--yes", "--no-restart"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read(&engine).unwrap(), old_engine);
    assert_eq!(std::fs::read(&hook).unwrap(), real);
    assert_eq!(tree_bytes(&kit.join("bundle/plugin")), expected_tree);
    assert_eq!(tree_bytes(&actual), expected_tree);
    assert!(!previous.exists());
    let preserved = std::fs::read_dir(&kit)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("bundle.pre-rollback-")
                && path.join("plugin").is_dir()
                && path.join("ah-engine").is_file()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        preserved.len(),
        1,
        "expected one preserved current bundle: {preserved:?}"
    );
    assert!(
        out.contains(
            &rollback_message
                .replace("{version}", "0.3.41")
                .replace("{aside}", &preserved[0].display().to_string())
        ),
        "{out}"
    );
    assert_eq!(tree_bytes(&preserved[0]), modern_bundle);
    assert!(!e.state.join("legacy-doctor").exists());
    let log = std::fs::read_to_string(e.state.join("bootstrap.log")).unwrap();
    assert!(
        log.contains("event=install_check_skipped reason=pre_contract_release count=1"),
        "{log}"
    );
}

#[test]
fn live_rollback_uses_go_live_when_the_departing_operator_is_broken() {
    let (e, engine, _hook, real) = setup("uh-broken-operator");
    let kit = e.home.join(".anti-hall/ah-engine-live");
    let bundle = kit.join("bundle");
    let previous = kit.join("bundle.pre-update-1");
    std::fs::create_dir_all(bundle.join("plugin/engine/defaults")).unwrap();
    std::fs::copy(
        e.root.join("engine/defaults/routine.toml"),
        bundle.join("plugin/engine/defaults/routine.toml"),
    )
    .unwrap();
    exe(&engine, b"#!/bin/sh\nexit 1\n");
    std::fs::copy(&engine, bundle.join("ah-engine")).unwrap();
    std::fs::create_dir_all(kit.join("state")).unwrap();
    std::fs::write(kit.join("state/live.json"), "{}").unwrap();
    std::fs::create_dir_all(previous.join("plugin")).unwrap();
    exe(&previous.join("ah-engine"), ENGINE.as_bytes());
    exe(&previous.join("ah-hook"), &real);
    exe(&kit.join("go-live.sh"), format!(
        "#!/bin/sh\n[ \"$AH_ENGINE_PLUGIN_ROOT\" = '{}/bundle/plugin' ] || exit 91\ncp '{}/bundle/ah-engine' '{}'\n",
        kit.display(), kit.display(), engine.display()
    ).as_bytes());
    let current = tree_bytes(&bundle);
    let (code, out) = update(&e, &["--rollback", "--yes", "--no-restart"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read(&engine).unwrap(), ENGINE.as_bytes());
    assert!(
        out.contains("event=rollback_native_skipped count=1"),
        "{out}"
    );
    let saved = std::fs::read_dir(&kit)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("bundle.pre-rollback-")
        })
        .unwrap();
    assert_eq!(tree_bytes(&saved), current);
    let log = std::fs::read_to_string(e.state.join("update.log")).unwrap();
    assert!(
        log.contains("event=rollback_native_skipped count=1"),
        "{log}"
    );
}

/// #1289: `--force` is a real reinstall: with the same sha installed a plain run stops at "already current", a forced one installs.
#[test]
fn force_reinstalls_when_the_installed_sha_equals_the_new_one() {
    let (e, engine, hook, real) = setup("uh-force");
    let (tgz, sha) = archive(&e, &real);
    let args = [
        "--from",
        tgz.to_str().unwrap(),
        "--sha256",
        &sha,
        "--no-restart",
    ];
    let (code, out) = update(&e, &args);
    assert_eq!(code, 0, "{out}");
    assert_eq!(std::fs::read_to_string(&engine).unwrap(), ENGINE);
    let prev = engine.with_extension("prev");
    let _ = std::fs::remove_file(&prev);
    let (code, out) = update(&e, &args);
    assert_eq!(code, 0, "{out}");
    assert!(
        !prev.exists(),
        "an equal sha is not reinstalled without --force\n{out}"
    );
    let mut forced = args.to_vec();
    forced.push("--force");
    let (code, out) = update(&e, &forced);
    assert_eq!(code, 0, "{out}");
    assert!(
        prev.exists(),
        "--force reinstalled (the previous engine is kept again)\n{out}"
    );
    assert_eq!(std::fs::read(&hook).unwrap(), real);
}

/// #1289: `--auto --force` is a usage error (exit 2), also with `--dry-run`; the automatic run never forces.
#[test]
fn auto_and_force_together_are_a_usage_error() {
    let (e, engine, _hook, _real) = setup("uh-auto-force");
    let before = std::fs::read(&engine).unwrap();
    for extra in [
        &["--auto", "--force"][..],
        &["--auto", "--force", "--dry-run"],
    ] {
        let (code, out) = update(&e, extra);
        assert_eq!(code, 2, "{extra:?}: {out}");
        assert!(out.contains("--auto and --force"), "{out}");
    }
    assert_eq!(
        std::fs::read(&engine).unwrap(),
        before,
        "nothing was installed"
    );
}
