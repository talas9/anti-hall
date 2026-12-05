//! Public install entrypoint transactions, using a private HOME, plugin roots, binaries and daemon.
use crate::common;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
const OLD_BINARY: &str = "#!/bin/sh\necho 0.0.1\n";

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn release_repo() -> &'static Path {
    static REPO: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    REPO.get_or_init(|| {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        // actions/checkout can omit tags. Fetch only the historical fixture when it is absent.
        let present = Command::new("git").current_dir(repo).args(["rev-parse", "--verify", "refs/tags/v0.308.0^{commit}"]).output().unwrap();
        if !present.status.success() {
            let fetched = Command::new("git").current_dir(repo).args(["fetch", "--no-tags", "--depth=1", "origin", "tag", "v0.308.0"]).output().unwrap();
            assert!(fetched.status.success(), "historical release tag fetch failed: {}", String::from_utf8_lossy(&fetched.stderr));
        }
        repo.to_path_buf()
    })
    .as_path()
}

fn release_tree(root: &Path, scratch: &Path) {
    let repo = release_repo();
    let archive = scratch.join("v0.308.0.tar");
    assert!(Command::new("git").current_dir(repo).args(["archive", "v0.308.0", "plugins/anti-hall"]).arg("--output").arg(&archive).status().unwrap().success());
    std::fs::create_dir_all(root).unwrap();
    assert!(Command::new("tar").arg("-xf").arg(&archive).arg("-C").arg(root).arg("--strip-components=2").status().unwrap().success());
}

fn release_engine() -> &'static Path {
    static ENGINE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ENGINE
        .get_or_init(|| {
            if let Some(path) = std::env::var_os("AH_TEST_RELEASE_ENGINE") {
                let path = PathBuf::from(path);
                assert!(path.is_file(), "release engine fixture missing: {}", path.display());
                return path;
            }
            // Local validation supplies the queue-built binary. Other callers build the exact archived release once.
            let build = common::testtmp::path(format!("ah-release-engine-{}", std::process::id()));
            std::fs::create_dir_all(&build).unwrap();
            let archive = build.join("source.tar");
            let repo = release_repo();
            assert!(Command::new("git").current_dir(repo).args(["archive", "v0.308.0", "--output"]).arg(&archive).status().unwrap().success());
            assert!(Command::new("tar").arg("-xf").arg(&archive).arg("-C").arg(&build).status().unwrap().success());
            let target = build.join("target");
            let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .current_dir(build.join("ah-engine"))
                .env("CARGO_TARGET_DIR", &target)
                .env("CARGO_INCREMENTAL", "0")
                .env("AH_ENGINE_PLUGIN_ROOT", build.join("plugins/anti-hall"))
                .args(["build", "--profile", "test-fast", "--bin", "ah-engine"])
                .output()
                .unwrap();
            assert!(output.status.success(), "historical engine build failed: {}", String::from_utf8_lossy(&output.stderr));
            target.join("test-fast/ah-engine")
        })
        .as_path()
}

struct Lab {
    top: PathBuf,
    home: PathBuf,
    state: PathBuf,
    root: PathBuf,
    source: PathBuf,
    runtime: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Self {
        let top = common::testtmp::path(format!("ah-public-deploy-{}-{tag}", std::process::id()));
        let home = top.join("home");
        let state = home.join(".anti-hall/ah-engine");
        let root = top.join("live");
        let source = top.join("source");
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        copy_tree(&shipped, &root);
        copy_tree(&shipped, &source);
        std::fs::create_dir_all(state.join("bin")).unwrap();
        for (name, body) in [("ah-engine", OLD_BINARY), ("ah-hook", "#!/bin/sh\ncase \"$1\" in PreToolUse) exit 2;; --version) echo 0.0.1;; esac\nexit 0\n")] {
            let path = state.join("bin").join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(root.join("engine/logic/lib/dropped-by-release.js"), "const stale = true;\n").unwrap();
        let config = root.join("engine/defaults/routine.toml");
        let mut section = String::new();
        let text = std::fs::read_to_string(&config)
            .unwrap()
            .lines()
            .map(|line| {
                if line.starts_with('[') {
                    section = line.to_string();
                }
                if line.starts_with("value = ") {
                    let value = match section.as_str() {
                        "[routine.settle_s]" => Some("0".to_string()),
                        "[routine.start_wait_s]" | "[routine.stop_wait_s]" => Some("5".to_string()),
                        // Isolate installation verification from the source entry-path audit.
                        "[routine.audit_args]" => Some("[\"version\"]".to_string()),
                        _ => None,
                    };
                    if let Some(value) = value {
                        return format!("value = {value}");
                    }
                }
                line.to_string()
            })
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(config, text).unwrap();
        let runtime = top.join("operator-config");
        copy_tree(&root, &runtime);
        Self { top, home, state, root, source, runtime }
    }

    fn command(&self) -> Command {
        self.command_for(BIN)
    }

    /// [`Lab::command`] for another program (the deploy script).
    fn command_for(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = crate::common::engine_command(program);
        cmd.current_dir(&self.top)
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", &self.state)
            .env("AH_ENGINE_PLUGIN_ROOT", &self.runtime)
            .env("AH_DEPLOY_ROOTS", &self.root)
            .env("AH_ENGINE_SCRATCH_IDLE_EXIT_S", "30")
            .env("ANTIHALL_JEV", "1")
            .env("CLAUDE_PLUGIN_OPTION_JEV_VERCEL_API_KEY", "install-check-test-key")
            .env("ANTIHALL_JEV_TEST_ENDPOINT", "http://127.0.0.1:1")
            .env("ANTIHALL_JEV_TEST_ENDPOINT_VERCEL", "http://127.0.0.1:1")
            .env("ANTIHALL_JEV_TEST_ENDPOINT_TYPESAFE", "http://127.0.0.1:1")
            .env_remove("AH_ENGINE_NOSPAWN");
        cmd
    }

    fn install(&self) -> (i32, serde_json::Value, String) {
        self.install_at(&self.top.join("transaction"))
    }

    fn install_at(&self, deploy: &Path) -> (i32, serde_json::Value, String) {
        self.install_with(deploy, &[])
    }

    fn install_with(&self, deploy: &Path, extra: &[(&str, &Path)]) -> (i32, serde_json::Value, String) {
        let output = self
            .command()
            .envs(extra.iter().copied())
            .args(["update", "--from-local"])
            .arg(&self.top)
            .args(["--engine-bin", BIN, "--tree"])
            .arg(&self.source)
            .arg("--deploy-dir")
            .arg(deploy)
            .args(["--yes", "--force", "--json"])
            .output()
            .unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let report = String::from_utf8_lossy(&output.stdout).lines().rev().find_map(|line| serde_json::from_str(line).ok()).unwrap_or_default();
        (output.status.code().unwrap_or(-1), report, text)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        common::reap(&self.state, || {
            drop(self.command().args(["ctl", "stop"]).output());
        });
    }
}

#[test]
fn explicitly_identified_rollback_before_prepare_is_a_noop() {
    let lab = Lab::new("unprepared");
    let dir = lab.top.join("transaction");
    let missing = lab.command().args(["update", "--rollback", "--deploy-dir"]).arg(&dir).args(["--yes", "--json"]).output().unwrap();
    assert!(!missing.status.success(), "missing deploy must fail");
    std::fs::create_dir(&dir).unwrap();
    let routine: toml::Value = toml::from_str(&std::fs::read_to_string(lab.root.join("engine/defaults/routine.toml")).unwrap()).unwrap();
    let name = routine["routine"]["manifest_file"]["value"].as_str().unwrap();
    std::fs::write(dir.join(name), r#"{"prepared":false,"entries":[],"bins":[]}"#).unwrap();
    let output = lab.command().args(["update", "--rollback", "--deploy-dir"]).arg(&dir).args(["--yes", "--json"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["no_mutation"], true);
    assert_eq!(std::fs::read_to_string(lab.state.join("bin/ah-engine")).unwrap(), OLD_BINARY);
    assert!(lab.root.join("engine/logic/lib/dropped-by-release.js").exists());
}

#[test]
fn public_install_retires_a_dropped_lib_and_user_files_while_jev_is_unreachable() {
    let lab = Lab::new("success");
    for (rel, text) in [("skills/my-skill/SKILL.md", "user skill"), ("agents/mine.md", "user agent"), ("engine/logic/lib/80-wip.js", "user lib")] {
        let path = lab.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    std::fs::write(lab.home.join(".anti-hall/settings.json"), r#"{"jev":{"enabled":true}}"#).unwrap();
    let (code, report, text) = lab.install();
    assert_eq!(code, 0, "{text}");
    assert_eq!(report["ok"], true, "{text}");
    assert_eq!(report["installed"]["deploy"].as_str().unwrap(), std::fs::canonicalize(lab.top.join("transaction")).unwrap().to_str().unwrap());
    let routine: toml::Value = toml::from_str(&std::fs::read_to_string(lab.root.join("engine/defaults/routine.toml")).unwrap()).unwrap();
    let name = routine["routine"]["manifest_file"]["value"].as_str().unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(lab.top.join("transaction").join(name)).unwrap()).unwrap();
    assert_eq!(manifest["prepared"], true);
    assert!(!lab.root.join("engine/logic/lib/dropped-by-release.js").exists(), "{text}");
    fn find_retired(dir: &Path, rel: &str) -> Option<PathBuf> {
        std::fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path().join(rel)).find(|path| path.is_file())
    }
    let retired = lab.state.join("retired");
    for (rel, body) in [
        ("skills/my-skill/SKILL.md", "user skill"),
        ("agents/mine.md", "user agent"),
        ("engine/logic/lib/80-wip.js", "user lib"),
        ("engine/logic/lib/dropped-by-release.js", "const stale = true;\n"),
    ] {
        assert!(!lab.root.join(rel).exists());
        assert_eq!(std::fs::read_to_string(find_retired(&retired, rel).unwrap()).unwrap(), body);
    }
    assert_eq!(std::fs::read(lab.state.join("bin/ah-engine")).unwrap(), std::fs::read(BIN).unwrap());
}

/// #1282: the routine's install and its rollback write the install record through the one shared writer, atomically (no temporary
/// file left), naming ONLY the root the host's own hook settings run hooks from (`bootstrap::recorded_root`): no hook settings, no root
/// (whatever `AH_DEPLOY_ROOTS` or a plugin-root variable names); a planted root is replaced by the live one on the next write.
#[test]
fn the_routine_install_and_rollback_record_only_the_live_hook_root() {
    let lab = Lab::new("record");
    let record = || -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(lab.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap_or_default()).unwrap_or_default()
    };
    let root_of = |r: &serde_json::Value| r[ah_engine::bootstrap::INSTALL_ROOT_FIELD].as_str().and_then(|p| std::fs::canonicalize(p).ok());
    let live = std::fs::canonicalize(&lab.root).ok();
    let no_tmp = || {
        !std::fs::read_dir(&lab.state)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(&format!("{}{}", ah_engine::bootstrap::INSTALL_FILE, ah_engine::bootstrap::TMP_SUFFIX)))
    };
    // no host hook settings: the install root AH_DEPLOY_ROOTS and the host variable name is never recorded
    let (code, _, text) = lab.install_with(&lab.top.join("transaction"), &[("CLAUDE_PLUGIN_ROOT", &lab.root)]);
    assert_eq!(code, 0, "{text}");
    let first = record();
    assert_eq!(root_of(&first), None, "no hook settings, no root: {first}");
    assert!(first["sha"].is_string() && first["rolled_back_from"].is_null(), "{first}");
    assert!(no_tmp());
    // the host's hook settings name the live root: recorded, whatever plugin-root variable the call carries
    common::host_hooks(&lab.home, &lab.root);
    let second = lab.top.join("transaction-2");
    let (code, _, text) = lab.install_with(&second, &[("CLAUDE_PLUGIN_ROOT", &lab.source)]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(root_of(&record()), live, "the live hook root is recorded");
    // a planted root is replaced by the rollback's write (the record's own root is never carried over)
    let mut planted = record();
    planted[ah_engine::bootstrap::INSTALL_ROOT_FIELD] = serde_json::json!(lab.source);
    std::fs::write(lab.state.join(ah_engine::bootstrap::INSTALL_FILE), planted.to_string()).unwrap();
    let output = lab.command().args(["update", "--rollback", "--deploy-dir"]).arg(&second).args(["--yes", "--json"]).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{text}");
    let rolled = record();
    assert!(rolled["rolled_back_from"].is_string(), "{rolled}");
    assert_eq!(root_of(&rolled), live, "{rolled}");
    assert!(no_tmp());
}

/// #1282 round 10: a root the Claude plugin registry chose replaces a different recorded root only while exactly ONE `anti-hall@*`
/// entry is enabled. With two enabled entries naming two roots, an install or rollback whose record names neither (or no record) is
/// refused with the owner's message (both roots, how to settle it); a record naming one of them is kept.
#[test]
fn a_registry_root_is_recorded_only_while_one_entry_is_enabled() {
    let lab = Lab::new("registry-one");
    let other = lab.top.join("other-root");
    copy_tree(&lab.runtime, &other);
    let rec_path = lab.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let root_field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    let recorded = || -> Option<std::path::PathBuf> {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&rec_path).ok()?).ok()?;
        std::fs::canonicalize(v[root_field].as_str()?).ok()
    };
    let write = |p: std::path::PathBuf, v: serde_json::Value| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v.to_string()).unwrap();
    };
    let registry = |enabled: &[(&str, &Path, bool)]| {
        let l = ah_engine::bootstrap::LIVE_HOOKS;
        let plugins: serde_json::Map<String, serde_json::Value> =
            enabled.iter().map(|(k, p, _)| (k.to_string(), serde_json::json!([{ (l.registry_path): p }]))).collect();
        let on: serde_json::Map<String, serde_json::Value> = enabled.iter().map(|(k, _, e)| (k.to_string(), serde_json::json!(e))).collect();
        write(lab.home.join(l.registry), serde_json::json!({ (l.registry_plugins): plugins }));
        write(lab.home.join(l.enabled_file), serde_json::json!({ (l.enabled_key): on }));
    };
    let plant = |root: &Path| write(rec_path.clone(), serde_json::json!({ root_field: root, "version": "0" }));
    let live = std::fs::canonicalize(&lab.root).ok();
    // exactly one enabled entry: its root replaces a different recorded root
    registry(&[("anti-hall@a", &lab.root, true), ("anti-hall@b", &other, false)]);
    plant(&lab.source);
    let first = lab.top.join("t-one");
    let (code, _, text) = lab.install_at(&first);
    assert_eq!(code, 0, "{text}");
    assert_eq!(recorded(), live, "one enabled entry: the registry root is recorded");
    // two enabled entries, a record naming neither: refused, both roots printed, the record untouched
    registry(&[("anti-hall@a", &lab.root, true), ("anti-hall@b", &other, true)]);
    plant(&lab.source);
    let (code, _, text) = lab.install_at(&lab.top.join("t-two"));
    assert_ne!(code, 0, "{text}");
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap().display().to_string();
    assert!(text.contains(&canon(&lab.root)) && text.contains(&canon(&other)), "both roots are printed: {text}");
    assert_eq!(recorded(), std::fs::canonicalize(&lab.source).ok(), "the record is untouched");
    // the same for a rollback
    let output = lab.command().args(["update", "--rollback", "--deploy-dir"]).arg(&first).args(["--yes", "--json"]).output().unwrap();
    assert!(!output.status.success(), "a rollback is refused too");
    assert_eq!(recorded(), std::fs::canonicalize(&lab.source).ok(), "the record is untouched by the rollback");
    // a first install (no record) with two enabled entries is refused: no record is written
    std::fs::remove_file(&rec_path).unwrap();
    let (code, _, text) = lab.install_at(&lab.top.join("t-three"));
    assert_ne!(code, 0, "{text}");
    assert!(!rec_path.exists(), "no record is written");
    // a record that names one of the two enabled roots is kept
    plant(&other);
    let (code, _, text) = lab.install_at(&lab.top.join("t-four"));
    assert_eq!(code, 0, "{text}");
    assert_eq!(recorded(), std::fs::canonicalize(&other).ok(), "a record naming an enabled root is kept");
}

/// #1282 round 7: `sh scripts/engine-deploy.sh --deploy` from a checkout (the binary inside it, the script pointing the plugin-root
/// variable at it, the checkout's plugin among the install roots) records the host's live hook root, never the checkout.
#[test]
fn the_deploy_script_never_records_the_checkout() {
    let lab = Lab::new("script");
    // a checkout: its plugin (the lab's tuned copy) and the engine binary inside its build tree, where the engine finds its checkout
    let checkout = lab.top.join("checkout");
    copy_tree(&lab.runtime, &checkout.join("plugins/anti-hall"));
    std::fs::remove_file(checkout.join("plugins/anti-hall/engine/logic/lib/dropped-by-release.js")).unwrap(); // the lab's stray: not shipped
    let bin = checkout.join("target/debug/ah-engine");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(BIN, &bin).unwrap();
    common::host_hooks(&lab.home, &lab.root);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/engine-deploy.sh");
    let output = lab
        .command_for("sh")
        .env_remove("AH_ENGINE_PLUGIN_ROOT")
        .env_remove("AH_DEPLOY_ROOTS")
        .env("AH_DEPLOY_HOME", &lab.home)
        .env("AH_DEPLOY_ENGINE_DIR", &lab.state)
        .arg(&script)
        .arg("--deploy")
        .arg(&bin)
        .arg("--dir")
        .arg(&checkout)
        .args(["--yes", "--force"])
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{text}");
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lab.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap()).unwrap();
    let got = rec[ah_engine::bootstrap::INSTALL_ROOT_FIELD].as_str().and_then(|p| std::fs::canonicalize(p).ok());
    assert_ne!(got, std::fs::canonicalize(checkout.join("plugins/anti-hall")).ok(), "the checkout is never recorded: {rec}");
    assert_eq!(got, std::fs::canonicalize(&lab.root).ok(), "the live hook root is: {rec}\n{text}");
}

#[test]
fn public_install_restores_old_tree_and_binary_when_the_post_install_doctor_fails() {
    let lab = Lab::new("doctor-failure");
    // A malformed shipped hook registry produces an actual doctor BAD row after the candidate tree is installed.
    std::fs::write(lab.source.join("hooks/hooks.registry.json"), "invalid candidate registry").unwrap();
    let before_registry = std::fs::read(lab.root.join("hooks/hooks.registry.json")).unwrap();
    let (code, report, text) = lab.install();
    assert_ne!(code, 0, "{text}");
    assert_eq!(report["rolled_back"], true, "{text}");
    assert!(text.contains("post-install doctor failed"), "{text}");
    assert_eq!(std::fs::read_to_string(lab.state.join("bin/ah-engine")).unwrap(), OLD_BINARY);
    assert_eq!(std::fs::read(lab.root.join("hooks/hooks.registry.json")).unwrap(), before_registry);
    assert_eq!(std::fs::read_to_string(lab.root.join("engine/logic/lib/dropped-by-release.js")).unwrap(), "const stale = true;\n");
    assert!(report["problems"].as_array().unwrap().iter().any(|p| p.as_str().is_some_and(|s| s.contains("post-install doctor failed"))));
}

#[test]
fn public_install_rolls_back_a_broken_release_lib() {
    let lab = Lab::new("broken-lib");
    let lib = "engine/logic/lib/60-guards.js";
    let before = std::fs::read(lab.root.join(lib)).unwrap();
    std::fs::write(lab.source.join(lib), "throw new Error('broken release lib');\n").unwrap();
    let (code, report, text) = lab.install();
    assert_ne!(code, 0, "{text}");
    assert_eq!(report["rolled_back"], true, "{text}");
    assert_eq!(std::fs::read(lab.root.join(lib)).unwrap(), before);
    assert_eq!(std::fs::read_to_string(lab.state.join("bin/ah-engine")).unwrap(), OLD_BINARY);
}

/// Exercise the legacy rollback entry point with the real native installer and a tree from before the scoped gate.
#[test]
fn legacy_live_rollback_installs_a_tree_without_the_release_check_file() {
    let lab = Lab::new("legacy-rollback");
    let kit = lab.home.join(".anti-hall/ah-engine-live");
    let previous = kit.join("bundle.pre-update-1");
    copy_tree(&lab.source, &kit.join("bundle/plugin"));
    std::fs::copy(BIN, kit.join("bundle/ah-engine")).unwrap();
    let current_bundle = lab.top.join("current-bundle-before");
    copy_tree(&kit.join("bundle"), &current_bundle);
    std::fs::create_dir_all(lab.home.join(".codex")).unwrap();
    std::fs::write(
        lab.home.join(".codex/hooks.json"),
        serde_json::to_vec(&serde_json::json!({
            "hooks": { "PreToolUse": [{ "hooks": [{ "command": format!("sh '{}'", lab.root.join("hooks/install.sh").display()) }] }] }
        }))
        .unwrap(),
    )
    .unwrap();
    release_tree(&previous.join("plugin"), &lab.top);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    assert!(!previous.join("plugin/engine/install-check.toml").exists());
    let previous_binary = std::fs::read(release_engine()).unwrap();
    std::fs::copy(release_engine(), previous.join("ah-engine")).unwrap();
    std::fs::copy(BIN, lab.state.join("bin/ah-engine")).unwrap();
    std::fs::create_dir_all(kit.join("state")).unwrap();
    std::fs::write(kit.join("state/live.json"), "{}").unwrap();
    std::fs::write(
        kit.join("go-live.sh"),
        "#!/bin/sh\nkit=$(dirname \"$0\")\nbin=$HOME/.anti-hall/ah-engine/bin/ah-engine\ncp \"$kit/bundle/ah-engine\" \"$bin.restored\" && chmod +x \"$bin.restored\" && mv \"$bin.restored\" \"$bin\"\n",
    ).unwrap();
    let environment = lab.command();
    let mut command = crate::common::engine_command("sh");
    command
        .envs(environment.get_envs().filter_map(|(key, value)| value.map(|value| (key, value))))
        .env_remove("AH_DEPLOY_ROOTS")
        .env_remove("AH_ENGINE_NOSPAWN")
        .env_remove("ANTIHALL_JEV")
        .env_remove("CLAUDE_PLUGIN_OPTION_JEV_VERCEL_API_KEY")
        .current_dir(&lab.top);
    let output = command
        .arg(repo.join("plugins/anti-hall-node/legacy-sh/ah-update.sh"))
        .arg("--config")
        .arg(repo.join("plugins/anti-hall-node/legacy-sh/ah-update.toml"))
        .args(["--rollback", "--yes", "--no-restart"])
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{text}");
    assert!(!lab.root.join("engine/install-check.toml").exists(), "{text}");
    assert_eq!(std::fs::read(lab.state.join("bin/ah-engine")).unwrap(), previous_binary);
    assert_eq!(
        std::fs::read(lab.root.join(".claude-plugin/plugin.json")).unwrap(),
        std::fs::read(kit.join("bundle/plugin/.claude-plugin/plugin.json")).unwrap()
    );
    assert!(text.contains("1 doctor call skipped"), "{text}");
    let preserved = std::fs::read_dir(&kit)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name().unwrap().to_string_lossy().starts_with("bundle.pre-rollback-") && path.join("plugin").is_dir() && path.join("ah-engine").is_file()
        })
        .collect::<Vec<_>>();
    assert_eq!(preserved.len(), 1, "expected one preserved current bundle: {preserved:?}");
    assert!(Command::new("diff").arg("-qr").arg(&current_bundle).arg(&preserved[0]).status().unwrap().success(), "preserved current bundle changed");
}

#[test]
fn legacy_live_rollback_preserves_the_real_old_operator_bundle() {
    let lab = Lab::new("legacy-old-operator");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let kit = lab.home.join(".anti-hall/ah-engine-live");
    let bundle = kit.join("bundle");
    let previous = kit.join("bundle.pre-update-1");
    release_tree(&bundle.join("plugin"), &lab.top);
    release_tree(&previous.join("plugin"), &lab.top);
    for target in [bundle.join("ah-engine"), previous.join("ah-engine"), lab.state.join("bin/ah-engine")] {
        std::fs::copy(release_engine(), target).unwrap();
    }
    let original_readme = std::fs::read(bundle.join("plugin/README.md")).unwrap();
    let mut restored_readme = original_readme.clone();
    restored_readme.extend_from_slice(b"\nRollback target documentation.\n");
    std::fs::write(previous.join("plugin/README.md"), &restored_readme).unwrap();
    std::fs::create_dir_all(bundle.join("empty-directory")).unwrap();
    std::os::unix::fs::symlink("missing-owner-target", bundle.join("owner-link")).unwrap();
    fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, (u8, Vec<u8>)> {
        fn collect(root: &Path, dir: &Path, files: &mut std::collections::BTreeMap<PathBuf, (u8, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = entry.file_type().unwrap();
                let value = if kind.is_symlink() {
                    use std::os::unix::ffi::OsStrExt;
                    (b'l', std::fs::read_link(&path).unwrap().as_os_str().as_bytes().to_vec())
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
    std::fs::write(
        kit.join("go-live.sh"),
        "#!/bin/sh\nkit=$(dirname \"$0\")\nbin=$HOME/.anti-hall/ah-engine/bin/ah-engine\ncp \"$kit/bundle/ah-engine\" \"$bin.restored\" && chmod +x \"$bin.restored\" && mv \"$bin.restored\" \"$bin\"\n",
    ).unwrap();
    let output = crate::common::engine_command("sh")
        .arg(repo.join("plugins/anti-hall-node/legacy-sh/ah-update.sh"))
        .arg("--config")
        .arg(repo.join("plugins/anti-hall-node/legacy-sh/ah-update.toml"))
        .args(["--rollback", "--yes", "--no-restart"])
        .env("HOME", &lab.home)
        .env("AH_ENGINE_DIR", &lab.state)
        .env("AH_ENGINE_PLUGIN_ROOT", bundle.join("plugin"))
        .env_remove("AH_DEPLOY_ROOTS")
        .env_remove("AH_DEPLOY_PRIMARY_ROOT")
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{text}");
    let preserved: Vec<_> = std::fs::read_dir(&kit)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with("bundle.pre-rollback-") && path.is_dir())
        .collect();
    assert_eq!(preserved.len(), 1, "{text}");
    assert_eq!(std::fs::read(bundle.join("plugin/README.md")).unwrap(), restored_readme);
    assert_eq!(std::fs::read(preserved[0].join("plugin/README.md")).unwrap(), original_readme);
    assert_eq!(snapshot(&preserved[0]), before, "old operator mutated the departing bundle");
    assert_eq!(std::fs::read(lab.state.join("bin/ah-engine")).unwrap(), std::fs::read(release_engine()).unwrap());
    let log = std::fs::read_to_string(lab.state.join("update.log")).unwrap();
    assert!(text.contains("event=rollback_native_skipped count=1 contract=go-live reason=unsupported_or_unusable_operator"), "{text}");
    assert!(log.contains("event=rollback_native_skipped count=1 contract=go-live reason=unsupported_or_unusable_operator"), "{log}");
}

#[test]
fn native_rollback_restores_the_real_release_and_validates_without_doctor() {
    let lab = Lab::new("native-release-rollback");
    std::fs::rename(&lab.root, lab.top.join("initial-current-tree")).unwrap();
    release_tree(&lab.root, &lab.top);
    let release_manifest = std::fs::read(lab.root.join(".claude-plugin/plugin.json")).unwrap();
    assert!(!lab.root.join("engine/install-check.toml").exists());
    // Keep the release's actual engine so daemon identity, schema and SHA validation exercise its runtime.
    std::fs::copy(release_engine(), lab.state.join("bin/ah-engine")).unwrap();
    let hook = lab.state.join("bin/ah-hook");
    std::fs::write(&hook, "#!/bin/sh\nif [ \"$1\" = PreToolUse ]; then printf '%s\\n' probe >> \"$AH_ENGINE_DIR/native-probes\"; exit 2; fi\nexit 0\n")
        .unwrap();
    std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, report, text) = lab.install();
    assert_eq!(code, 0, "{text}");
    assert_eq!(report["ok"], true, "{text}");
    assert!(lab.root.join("engine/install-check.toml").exists());
    let probes_before = std::fs::read_to_string(lab.state.join("native-probes")).unwrap().lines().count();
    let output = lab.command().args(["update", "--rollback", "--deploy-dir"]).arg(lab.top.join("transaction")).args(["--yes", "--json"]).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{text}");
    assert_eq!(report["ok"], true, "{text}");
    assert_eq!(report["action"], "rollback", "{text}");
    assert_eq!(report["doctor_skipped"], 1, "{text}");
    assert!(report["problems"].as_array().unwrap().is_empty(), "{text}");
    assert_eq!(std::fs::read(lab.root.join(".claude-plugin/plugin.json")).unwrap(), release_manifest);
    assert!(!lab.root.join("engine/install-check.toml").exists());
    assert_eq!(std::fs::read(lab.state.join("bin/ah-engine")).unwrap(), std::fs::read(release_engine()).unwrap());
    let probes_after = std::fs::read_to_string(lab.state.join("native-probes")).unwrap().lines().count();
    assert!(probes_after > probes_before, "rollback must run its guard probes");
}
