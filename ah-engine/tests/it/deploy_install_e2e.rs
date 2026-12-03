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

struct Lab {
    top: PathBuf,
    home: PathBuf,
    state: PathBuf,
    root: PathBuf,
    source: PathBuf,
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
                        "[routine.doctor_args]" => Some("[\"doctor\", \"--check\"]".to_string()),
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
        Self { top, home, state, root, source }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.current_dir(&self.top)
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", &self.state)
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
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
        let output = self
            .command()
            .args(["update", "--from-local"])
            .arg(&self.top)
            .args(["--engine-bin", BIN, "--tree"])
            .arg(&self.source)
            .arg("--deploy-dir")
            .arg(self.top.join("transaction"))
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
    for bundle in [kit.join("bundle"), previous.clone()] {
        copy_tree(&lab.source, &bundle.join("plugin"));
        std::fs::copy(BIN, bundle.join("ah-engine")).unwrap();
        std::fs::set_permissions(bundle.join("ah-engine"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(kit.join("state")).unwrap();
    std::fs::write(kit.join("state/live.json"), "{}").unwrap();
    std::fs::write(
        kit.join("go-live.sh"),
        "#!/bin/sh\nkit=$(dirname \"$0\")\nbin=$HOME/.anti-hall/ah-engine/bin/ah-engine\ncp \"$kit/bundle/ah-engine\" \"$bin.restored\" && chmod +x \"$bin.restored\" && mv \"$bin.restored\" \"$bin\"\n",
    ).unwrap();
    std::fs::rename(previous.join("plugin/engine/install-check.toml"), lab.top.join("new-release-check.toml")).unwrap();
    // A pre-PR tree declares the full doctor command its binary understands.
    let routine = previous.join("plugin/engine/defaults/routine.toml");
    let text = std::fs::read_to_string(&routine)
        .unwrap()
        .replace("value = [\"doctor\", \"--install-check\", \"--plugin-root\", \"{root}\"]", "value = [\"doctor\", \"--check\"]");
    assert!(text.contains("value = [\"doctor\", \"--check\"]"));
    std::fs::write(routine, text).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let environment = lab.command();
    let mut command = Command::new("sh");
    command
        .envs(environment.get_envs().filter_map(|(key, value)| value.map(|value| (key, value))))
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
    assert_eq!(std::fs::read(lab.state.join("bin/ah-engine")).unwrap(), std::fs::read(BIN).unwrap());
}
