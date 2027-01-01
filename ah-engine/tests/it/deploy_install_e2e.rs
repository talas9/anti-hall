//! Public install entrypoint transactions, using a private HOME, plugin roots, binaries and daemon.
use crate::common;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
/// The engine version of the v0.308.0 release tag.
const RELEASE_ENGINE_VERSION: &str = "0.3.41";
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
                // a later release takes its record directory from the user database, whatever HOME says: it would write the live one
                let out = common::engine_command(&path).arg("version").output().unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                let version = text.split_whitespace().last().unwrap_or_default();
                assert_eq!(version.split('+').next(), Some(RELEASE_ENGINE_VERSION), "AH_TEST_RELEASE_ENGINE must be the engine of v0.308.0, not {version:?}");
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
        // a shipped engine ignores the lab's HOME for the install record and would write the live one (T-1243)
        let program = program.as_ref();
        assert!(program == "sh" || program == env!("CARGO_BIN_EXE_ah-engine"), "only this test build may run here: {}", program.display());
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
        self.install_as(Who::Plain, deploy, extra, &[])
    }

    /// The install routine run by `who` (see [`Who`]), with more routine flags.
    fn install_as(&self, who: Who, deploy: &Path, extra: &[(&str, &Path)], flags: &[&str]) -> (i32, serde_json::Value, String) {
        let mut args: Vec<std::ffi::OsString> = vec!["update".into(), "--from-local".into(), self.top.clone().into(), "--engine-bin".into(), BIN.into()];
        args.extend(["--tree".into(), self.source.clone().into(), "--deploy-dir".into(), deploy.into(), "--yes".into(), "--force".into(), "--json".into()]);
        args.extend(flags.iter().map(Into::into));
        let (code, stdout, text) = self.run_as(who, extra, &args);
        let report = stdout.lines().rev().find_map(|line| serde_json::from_str(line).ok()).unwrap_or_default();
        (code, report, text)
    }

    /// `update --rollback` of `deploy`, run by `who`.
    fn rollback_as(&self, who: Who, deploy: &Path) -> (i32, String) {
        let args: Vec<std::ffi::OsString> = vec!["update".into(), "--rollback".into(), "--deploy-dir".into(), deploy.into(), "--yes".into(), "--json".into()];
        let (code, _, text) = self.run_as(who, &[], &args);
        (code, text)
    }

    /// Run the engine with `args` as `who`: the exit code, stdout, and stdout plus stderr.
    fn run_as(&self, who: Who, extra: &[(&str, &Path)], args: &[std::ffi::OsString]) -> (i32, String, String) {
        match who {
            Who::Plain | Who::Agent => {
                let mut cmd = self.command();
                cmd.envs(extra.iter().copied());
                if who == Who::Agent {
                    // an agent marker (the walk counts it), with the role guard's switch off so the gate lets the call through unforced
                    cmd.env("CLAUDECODE", "1").env("ANTIHALL_ROLE_GUARD", "0");
                }
                let output = cmd.args(args).output().unwrap();
                let out = String::from_utf8_lossy(&output.stdout).into_owned();
                let text = format!("{out}{}", String::from_utf8_lossy(&output.stderr));
                (output.status.code().unwrap_or(-1), out, text)
            }
            Who::Human => {
                let mut cmd = self.command();
                cmd.envs(extra.iter().copied()).args(args);
                self.detached(cmd, true)
            }
            Who::Daemon => {
                let mut cmd = self.command();
                cmd.envs(extra.iter().copied()).args(args);
                self.detached(cmd, false)
            }
        }
    }

    /// Run `cmd` as a plain terminal user would ([`common::human_output`]: detached, so no agent harness is among its ancestors, whatever
    /// started this test). Returns the exit code, stdout, and stdout plus stderr.
    fn detached(&self, cmd: Command, terminal: bool) -> (i32, String, String) {
        let o = if terminal { common::human_output(&cmd) } else { common::daemon_output(&cmd) };
        let (stdout, stderr) = (String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned());
        (o.status.code().unwrap_or(-1), stdout.clone(), format!("{stdout}{stderr}"))
    }
}

/// Who runs an engine call in a test: `Plain` (whatever starts the test, the walk judges it), `Human` (a detached terminal user: no agent
/// ancestor, and a terminal), `Daemon` (detached with no agent ancestor and NO terminal: the shape of a scheduled job the daemon spawns),
/// `Agent` (a harness marker in the environment, the role guard off so the unforced call is let through).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Who {
    Plain,
    Human,
    Daemon,
    Agent,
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
    // T-360: an install that never created its saved copy changed nothing: nothing to undo, and the rollback succeeds
    assert!(missing.status.success(), "a missing deploy dir is nothing to undo");
    assert_eq!(std::fs::read_to_string(lab.state.join("bin/ah-engine")).unwrap(), OLD_BINARY);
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

/// #1282, #1272: the routine's install and its rollback write the install record through the one shared writer, atomically (no
/// temporary file left), naming ONLY the root the host's own hook settings run hooks from (`bootstrap::recorded_root`) and only for an
/// owner-run call (here a detached terminal user): no hook settings, no root (whatever `AH_DEPLOY_ROOTS` or a plugin-root variable
/// names); a planted root is replaced by the live one on the owner's next write, which also pins the root's manifest.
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
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("transaction"), &[("CLAUDE_PLUGIN_ROOT", &lab.root)], &[]);
    assert_eq!(code, 0, "{text}");
    let first = record();
    assert_eq!(root_of(&first), None, "no hook settings, no root: {first}");
    assert!(first["sha"].is_string() && first["rolled_back_from"].is_null(), "{first}");
    assert!(no_tmp());
    // the host's hook settings name the live root: recorded and pinned, whatever plugin-root variable the call carries
    common::host_hooks(&lab.home, &lab.root);
    let second = lab.top.join("transaction-2");
    let (code, _, text) = lab.install_as(Who::Human, &second, &[("CLAUDE_PLUGIN_ROOT", &lab.source)], &[]);
    assert_eq!(code, 0, "{text}");
    let rec = record();
    assert_eq!(root_of(&rec), live, "the live hook root is recorded");
    assert_eq!(
        rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD].as_str(),
        ah_engine::bootstrap::manifest_pin(&lab.root).as_deref(),
        "the manifest pin of the recorded root is written: {rec}"
    );
    // a planted root is replaced by the owner's rollback write (the record's own root is never carried over)
    let mut planted = record();
    planted[ah_engine::bootstrap::INSTALL_ROOT_FIELD] = serde_json::json!(lab.source);
    std::fs::write(lab.state.join(ah_engine::bootstrap::INSTALL_FILE), planted.to_string()).unwrap();
    let (code, text) = lab.rollback_as(Who::Human, &second);
    assert_eq!(code, 0, "{text}");
    let rolled = record();
    assert!(rolled["rolled_back_from"].is_string(), "{rolled}");
    assert_eq!(root_of(&rolled), live, "{rolled}");
    assert!(no_tmp());
}

/// T-360: a successful install answers an earlier failed automatic update: the failure record is deleted, and the update lock the
/// run took is released.
#[test]
fn a_successful_install_clears_the_update_failure_record() {
    let lab = Lab::new("failure-cleared");
    let engine: toml::Value = toml::from_str(&std::fs::read_to_string(lab.root.join("engine/defaults/engine.toml")).unwrap()).unwrap();
    let value = |k: &str| engine["update_failure"][k]["value"].clone();
    let file = lab.state.join(value("file").as_str().unwrap());
    let rec = serde_json::json!({"schema": value("schema").as_integer().unwrap(), "kind": value("kind").as_str().unwrap(), "count": 2, "first_at": 1, "last_at": 2, "next_try_at": 3});
    std::fs::write(&file, rec.to_string()).unwrap();
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("transaction"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert!(!file.exists(), "the record of the earlier failure is gone after a good install");
    let lock = lab.state.join(engine["updater"]["file_lock"]["value"].as_str().unwrap());
    assert!(!lock.exists(), "the lock the run took is released");
}

#[test]
fn a_removed_owner_setting_does_not_roll_back_the_install() {
    let lab = Lab::new("skipped-owner");
    let path = lab.state.join("config.toml");
    let owner = "[daemon]\nqueue = 77\nremoved_setting = 1\n";
    std::fs::write(&path, owner).unwrap();
    let (code, report, text) = lab.install_as(Who::Human, &lab.top.join("transaction"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert!(report.get("rolled_back").is_none(), "{report}");
    assert_eq!(std::fs::read_to_string(path).unwrap(), owner);
    let log = std::fs::read_to_string(lab.state.join(ah_engine::defaults::text("files.log"))).unwrap();
    assert!(log.lines().any(|l| l.contains("\tconfig_skipped\t") && l.contains("daemon.removed_setting")), "{log}");
    assert!(!log.contains("\tconfig_invalid\t"), "{log}");
}

/// The fixture's existing blocking launcher changes settings.json during the
/// first post-start probe. Wait for the watcher before validating log events.
fn install_with_cold_skip(tag: &str, row: &str, key: &str) {
    let lab = Lab::new(tag);
    let probe = lab.state.join("bin/ah-hook");
    let launcher = std::fs::read_to_string(&probe).unwrap();
    let trigger = r#"
if [ "$1" = PreToolUse ] && mkdir "$AH_ENGINE_DIR/reload-once" 2>/dev/null; then
    echo '{"daemon":{"queue":77}}' > "$HOME/.anti-hall/settings.json"
    for i in $(seq 1 100); do
        grep -Eq 'config_(applied|invalid)' "$AH_ENGINE_DIR/LOG_NAME" && break
        sleep 0.1
    done
fi
"#
    .replace("LOG_NAME", ah_engine::defaults::text("files.log"));
    std::fs::write(&probe, launcher.replacen("case ", &format!("{trigger}\ncase "), 1)).unwrap();
    std::fs::write(lab.state.join("config.toml"), row).unwrap();
    let (code, report, text) = lab.install_as(Who::Human, &lab.top.join("transaction"), &[], &[]);
    let log = std::fs::read_to_string(lab.state.join(ah_engine::defaults::text("files.log"))).unwrap();
    assert!(log.lines().any(|line| line.contains("\tconfig_skipped\t") && line.contains(key)), "{log}");
    assert!(log.contains("\tconfig_applied\t") || log.contains("\tconfig_invalid\t"), "no watcher result: {log}");
    assert_eq!(code, 0, "{text}");
    assert!(report.get("rolled_back").is_none(), "{report}");
    assert!(!log.contains("\tconfig_invalid\t"), "{log}");
}

#[test]
fn install_reload_keeps_a_cold_locked_skip() {
    install_with_cold_skip("reload-locked", "env.home = 'old'\n", "env.home");
}

#[test]
fn install_reload_keeps_a_cold_range_skip() {
    install_with_cold_skip("reload-range", "daemon.queue = -1\n", "daemon.queue");
}

/// The install routine run from inside an agent session (its identity variables in the caller's environment) starts and validates
/// the daemon: the daemon it starts carries none of the session's identity, so its `serve` role gate is not judged on the caller's
/// session, and the result says nothing about a role refusal. (The process-ancestry side of the live failure is covered by the
/// routine's unit tests: a test build reads no real ancestry.)
#[test]
fn an_install_run_inside_an_agent_session_validates_its_daemon() {
    let lab = Lab::new("agent-session-env");
    let one = Path::new("1");
    let sid = Path::new("test-session-id");
    // the Orca harness's kill switch only lets the unforced `update` itself through its gate (an Orca agent runs it with --owner-force,
    // which needs a live grant); ORCA_AGENT_SESSION_ID stays in the environment the routine and its daemon start from
    let extra: [(&str, &Path); 6] = [
        ("CLAUDECODE", one),
        ("CLAUDE_CODE_SESSION_ID", sid),
        ("CLAUDE_CODE_ENTRYPOINT", Path::new("cli")),
        ("ORCA_AGENT_SESSION_ID", sid),
        ("CLAUDE_CODE_CHILD_SESSION", one),
        ("DISABLE_ANTIHALL_ORCA", one),
    ];
    let (code, report, text) = lab.install_as(Who::Agent, &lab.top.join("transaction"), &extra, &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(report["daemon"]["refused"], serde_json::json!(false), "{report}");
    assert!(report.get("rolled_back").is_none(), "{report}");
    assert!(!text.contains("role gate") && !text.contains("not available to"), "{text}");
}

/// #1272: an owner-run update moves the root, prints `recorded root: X (was Y)` and pins the manifest; the same update run by an agent
/// (unforced) or by an `--auto` run keeps the recorded root and the pin, still writes the version fields, and prints the conflict.
#[test]
fn only_an_owner_run_update_moves_the_recorded_root() {
    let lab = Lab::new("owner-moves");
    let rec_path = lab.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let record = || -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap_or_default()).unwrap_or_default() };
    let field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    let root_of = |r: &serde_json::Value| r[field].as_str().and_then(|p| std::fs::canonicalize(p).ok());
    let (live, old) = (std::fs::canonicalize(&lab.root).unwrap(), lab.top.join("old-root"));
    copy_tree(&lab.runtime, &old);
    common::host_hooks(&lab.home, &lab.root);
    let plant = |pin: &str| {
        std::fs::write(&rec_path, serde_json::json!({ field: old, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: pin, "version": "0" }).to_string()).unwrap()
    };
    let kept = old.display().to_string(); // the record names it as planted
    // an agent (unforced): the root and the pin stay, the version fields are written, the conflict is printed
    plant("pin-before");
    let (code, _, text) = lab.install_as(Who::Agent, &lab.top.join("t-agent"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    let rec = record();
    assert_eq!(root_of(&rec), std::fs::canonicalize(&old).ok(), "an agent run keeps the root: {rec}");
    assert_eq!(rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD], "pin-before", "and the pin: {rec}");
    assert!(rec["sha"].is_string(), "the version fields are still written: {rec}");
    assert!(text.contains(&kept) && text.contains(&live.display().to_string()) && text.contains("keeps its plugin root"), "the conflict is printed: {text}");
    // an `--auto` run, even by a terminal user: the same
    plant("pin-before");
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-auto"), &[], &["--auto"]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(root_of(&record()), std::fs::canonicalize(&old).ok(), "an --auto run keeps the root");
    // the owner (a terminal user): the root moves, the line is printed, the manifest is pinned
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-owner"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    let rec = record();
    assert_eq!(root_of(&rec), Some(live.clone()), "{rec}");
    assert!(text.contains("recorded root: ") && text.contains(&format!("(was {kept})")), "the line is printed: {text}");
    assert_eq!(rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD].as_str(), ah_engine::bootstrap::manifest_pin(&lab.root).as_deref(), "{rec}");
    // an agent on a host with no record: no root is invented
    std::fs::remove_file(&rec_path).unwrap();
    let (code, _, text) = lab.install_as(Who::Agent, &lab.top.join("t-first"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(root_of(&record()), None, "a first install by an agent records no root");
}

/// #1272 round 12: the mere ABSENCE of agent evidence and of `--auto` never makes a caller the owner. A call the daemon spawns (a
/// scheduled job: no agent ancestor, no controlling terminal) keeps the recorded root and pin, writes the version fields and prints the
/// conflict, with no `--auto` on its command line; the same call with a terminal moves the root.
#[test]
fn a_daemon_shaped_update_never_moves_the_recorded_root_even_without_auto() {
    let lab = Lab::new("daemon-shaped");
    let rec_path = lab.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let record = || -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap_or_default()).unwrap_or_default() };
    let field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    let old = lab.top.join("old-root");
    copy_tree(&lab.runtime, &old);
    common::host_hooks(&lab.home, &lab.root);
    let plant = || {
        std::fs::write(&rec_path, serde_json::json!({ field: old, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: "pin-before", "version": "0" }).to_string())
            .unwrap()
    };
    plant();
    let (code, _, text) = lab.install_as(Who::Daemon, &lab.top.join("t-daemon"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    let rec = record();
    assert_eq!(rec[field].as_str().and_then(|p| std::fs::canonicalize(p).ok()), std::fs::canonicalize(&old).ok(), "the root stays: {rec}");
    assert_eq!(rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD], "pin-before", "and the pin: {rec}");
    assert!(rec["sha"].is_string(), "the version fields are still written: {rec}");
    assert!(text.contains("keeps its plugin root"), "the conflict is printed: {text}");
    // the same shape with a terminal behind it is the owner
    plant();
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-terminal"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(record()[field].as_str().and_then(|p| std::fs::canonicalize(p).ok()), std::fs::canonicalize(&lab.root).ok());
}

/// #1272 round 12: every re-pin says what changed, not only a root move. A record naming the live root with an old pin prints
/// `manifest pin: NEW (was OLD)` and no root line; a second run with nothing to change prints neither.
#[test]
fn a_re_pin_prints_what_changed_even_when_the_root_did_not_move() {
    let lab = Lab::new("repin-line");
    let rec_path = lab.state.join(ah_engine::bootstrap::INSTALL_FILE);
    common::host_hooks(&lab.home, &lab.root);
    let field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    std::fs::write(
        &rec_path,
        serde_json::json!({ field: lab.root, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: "0123456789abcdef", "version": "0" }).to_string(),
    )
    .unwrap();
    let pin = ah_engine::bootstrap::manifest_pin(&lab.root).unwrap();
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-repin"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    let n = ah_engine::defaults::num("post_update.sha_chars") as usize;
    assert!(text.contains(&format!("manifest pin: {} (was {})", &pin[..n], "0123456789abcdef".get(..n).unwrap())), "the pin change is printed: {text}");
    assert!(!text.contains("recorded root: "), "the root did not move: {text}");
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-repin-2"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("manifest pin: ") && !text.contains("recorded root: "), "nothing changed, nothing printed: {text}");
}

/// #1272 round 12, machine check (a): an owner's `update --from-local <clone> --tree <clone>/plugins/anti-hall` with the plugin-root
/// variable pointing at a work clone records the INSTALLED live hook root, never the clone's path from the environment.
#[test]
fn an_owner_update_from_a_work_clone_records_the_installed_root_never_the_clone() {
    let lab = Lab::new("from-clone");
    let clone = lab.top.join("work-clone");
    let clone_plugin = clone.join("plugins/anti-hall");
    copy_tree(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"), &clone_plugin);
    common::host_hooks(&lab.home, &lab.root);
    let args: Vec<std::ffi::OsString> = vec![
        "update".into(),
        "--from-local".into(),
        clone.clone().into(),
        "--engine-bin".into(),
        BIN.into(),
        "--tree".into(),
        clone_plugin.clone().into(),
        "--deploy-dir".into(),
        lab.top.join("t-clone").into(),
        "--yes".into(),
        "--force".into(),
        "--json".into(),
    ];
    let (code, _, text) = lab.run_as(Who::Human, &[("AH_ENGINE_PLUGIN_ROOT", &clone_plugin)], &args);
    assert_eq!(code, 0, "{text}");
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lab.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap()).unwrap();
    let recorded = rec[ah_engine::bootstrap::INSTALL_ROOT_FIELD].as_str().and_then(|p| std::fs::canonicalize(p).ok());
    assert_eq!(recorded, std::fs::canonicalize(&lab.root).ok(), "the installed live root is recorded: {rec}");
    assert_ne!(recorded, std::fs::canonicalize(&clone_plugin).ok(), "never the work clone: {rec}");
    assert!(!rec.to_string().contains(&clone.display().to_string()) || rec["deploy"].is_string(), "{rec}");
}

/// #1272 round 12, machine check (b): a deploy turns a record written before the pin existed (no manifest pin: the doctor warns it is
/// stale and the role gate fails closed) into a pinned, trusted one, so the Primary is not locked out right after deploying.
#[test]
fn a_deploy_turns_a_pre_pin_record_into_a_pinned_trusted_one() {
    let lab = Lab::new("pre-pin");
    common::host_hooks(&lab.home, &lab.root);
    let rec_path = lab.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    let nopin = ah_engine::defaults::text("doctor_msg.install_record_nopin");
    std::fs::write(&rec_path, serde_json::json!({ field: lab.root, "version": "0" }).to_string()).unwrap();
    let doctor = |lab: &Lab| {
        let args: Vec<std::ffi::OsString> = vec!["doctor".into()];
        lab.run_as(Who::Human, &[], &args).2
    };
    assert!(doctor(&lab).contains(nopin), "before the deploy the record reads as pre-pin");
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-prepin"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap()).unwrap();
    assert_eq!(rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD].as_str(), ah_engine::bootstrap::manifest_pin(&lab.root).as_deref(), "{rec}");
    let after = doctor(&lab);
    for key in ["doctor_msg.install_record_nopin", "doctor_msg.install_record_manifest", "doctor_msg.install_record_stale", "doctor_msg.install_record_missing"]
    {
        assert!(!after.contains(ah_engine::defaults::text(key)), "after the deploy the record is trusted ({key}): {after}");
    }
}

/// #1272 round 12: a plain owner `update` refreshes the record and says what changed (`refresh_record_for_owner`); under a root conflict
/// it prints the conflict and keeps the record's root; an unforced agent's plain update changes nothing.
#[test]
fn a_plain_update_refreshes_the_record_prints_the_change_and_the_conflict() {
    let lab = Lab::new("plain-update");
    let rec_path = lab.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let record = || -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap_or_default()).unwrap_or_default() };
    let field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    let old = lab.top.join("old-root");
    copy_tree(&lab.runtime, &old);
    common::host_hooks(&lab.home, &lab.root);
    let plant = || {
        std::fs::write(&rec_path, serde_json::json!({ field: old, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: "pin-before", "version": "0" }).to_string())
            .unwrap()
    };
    let plain = |who: Who| lab.run_as(who, &[], &["update".into()]).2;
    // an agent (unforced), and a daemon-shaped caller: nothing moves
    plant();
    let _ = plain(Who::Agent);
    assert_eq!(record()[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD], "pin-before");
    let _ = plain(Who::Daemon);
    assert_eq!(record()[field].as_str().and_then(|p| std::fs::canonicalize(p).ok()), std::fs::canonicalize(&old).ok());
    // the owner: the root and the pin move and both are printed
    let text = plain(Who::Human);
    let rec = record();
    assert_eq!(rec[field].as_str().and_then(|p| std::fs::canonicalize(p).ok()), std::fs::canonicalize(&lab.root).ok(), "{text}");
    assert_eq!(rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD].as_str(), ah_engine::bootstrap::manifest_pin(&lab.root).as_deref());
    assert!(text.contains("recorded root: ") && text.contains("manifest pin: "), "{text}");
    // two enabled registry roots, the record naming neither: the plain update prints the conflict and keeps the root
    let other = lab.top.join("other-root");
    copy_tree(&lab.runtime, &other);
    let l = ah_engine::bootstrap::LIVE_HOOKS;
    let write = |p: std::path::PathBuf, v: serde_json::Value| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v.to_string()).unwrap();
    };
    let plugins = serde_json::json!({ "anti-hall@a": [{ (l.registry_path): lab.root }], "anti-hall@b": [{ (l.registry_path): other }] });
    write(lab.home.join(l.registry), serde_json::json!({ (l.registry_plugins): plugins }));
    write(lab.home.join(l.enabled_file), serde_json::json!({ (l.enabled_key): { "anti-hall@a": true, "anti-hall@b": true } }));
    std::fs::remove_file(lab.home.join(l.hook_files[0])).unwrap();
    plant();
    let text = plain(Who::Human);
    assert!(text.contains("two enabled") && text.contains(&std::fs::canonicalize(&other).unwrap().display().to_string()), "the conflict is printed: {text}");
    assert_eq!(record()[field].as_str().and_then(|p| std::fs::canonicalize(p).ok()), std::fs::canonicalize(&old).ok(), "the record keeps its root");
}

/// #1272 round 12: an agent whose forced call CONSUMED an owner-force grant is an owner for the install record, end to end through the
/// gate's own pieces (`forced_gate`, `is_owner_call`) and the plain-update refresh; an unforced agent, and a forced one whose grant
/// was not found, are not. (The grant store itself is covered by the owner-force tests; the closure stands for a found grant.)
#[test]
#[allow(clippy::undocumented_unsafe_blocks)] // test-only env mutation, as the layering test does
fn a_consumed_owner_force_grant_moves_the_record_end_to_end() {
    let top = common::testtmp::path(format!("ah-grant-record-{}", std::process::id()));
    let (home, state, live, old) = (top.join("home"), top.join("home/.anti-hall/ah-engine"), top.join("live"), top.join("old"));
    for d in [&live, &old] {
        copy_tree(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"), d);
    }
    std::fs::create_dir_all(&state).unwrap();
    common::host_hooks(&home, &live);
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("AH_ENGINE_DIR", &state);
    }
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let (rec_path, field) = (state.join(ah_engine::bootstrap::INSTALL_FILE), ah_engine::bootstrap::INSTALL_ROOT_FIELD);
    let plant = || {
        std::fs::write(&rec_path, serde_json::json!({ field: old, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: "pin-before", "version": "0" }).to_string())
            .unwrap()
    };
    let root_now = || {
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&rec_path).unwrap()).unwrap()[field]
            .as_str()
            .and_then(|p| std::fs::canonicalize(p).ok())
    };
    let refused = || Err((1, "refused".to_string()));
    // the gate's decision for an agent (`walked`): forced, with the grant found or not, or unforced
    let decide = |forced: bool, found: bool| {
        let granted = std::cell::Cell::new(false);
        let verdict = ah_engine::roles::forced_gate("update", &[], forced, false, refused(), &|_, _| {
            granted.set(found);
            found
        });
        ah_engine::roles::is_owner_call(verdict.is_ok(), true, granted.get(), false)
    };
    for (forced, found, moves) in [(false, false, false), (true, false, false), (true, true, true)] {
        plant();
        ah_engine::bootstrap::set_owner_call(decide(forced, found));
        ah_engine::operator::routine::refresh_record_for_owner(true);
        let expect = if moves { std::fs::canonicalize(&live).ok() } else { std::fs::canonicalize(&old).ok() };
        assert_eq!(root_now(), expect, "forced={forced} found={found}");
    }
    // the Primary's forced update: the role gates ALLOW it (proven `main`, `update` listed), so the verdict is Ok and the grant must still
    // be consumed, else the deploy's rewritten manifest strands the record (#1272 round 13). Agent-run (walked), Trusted record, the
    // deployed manifest differs from the pin.
    let decide_ok = |forced: bool, found: bool| {
        let granted = std::cell::Cell::new(false);
        let verdict = ah_engine::roles::forced_gate("update", &[], forced, false, Ok(()), &|_, _| {
            granted.set(found);
            found
        });
        ah_engine::roles::is_owner_call(verdict.is_ok(), true, granted.get(), false)
    };
    let manifest = ah_engine::defaults::Manifest::path(&live);
    let pin_now = || {
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&rec_path).unwrap()).unwrap()[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD]
            .as_str()
            .map(str::to_string)
    };
    let original = std::fs::read(&manifest).unwrap();
    for (found, repins) in [(true, true), (false, false)] {
        std::fs::write(&manifest, &original).unwrap();
        let before = ah_engine::bootstrap::manifest_pin(&live).unwrap();
        std::fs::write(&rec_path, serde_json::json!({ field: live, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: before, "version": "0" }).to_string())
            .unwrap();
        assert!(matches!(ah_engine::bootstrap::owner_installed(), ah_engine::bootstrap::Installed::Trusted(_)), "the record starts Trusted");
        // the deploy rewrites the manifest
        let mut changed = original.clone();
        changed.extend_from_slice(b"\n# deployed\n");
        std::fs::write(&manifest, &changed).unwrap();
        let after = ah_engine::bootstrap::manifest_pin(&live).unwrap();
        assert_ne!(before, after);
        ah_engine::bootstrap::set_owner_call(decide_ok(true, found));
        ah_engine::operator::routine::refresh_record_for_owner(true);
        let trusted = matches!(ah_engine::bootstrap::owner_installed(), ah_engine::bootstrap::Installed::Trusted(_));
        if repins {
            assert_eq!(pin_now().as_deref(), Some(after.as_str()), "a forced call with a grant re-pins");
            assert!(trusted, "and leaves the record Trusted");
        } else {
            assert_eq!(pin_now().as_deref(), Some(before.as_str()), "no grant: the old pin stays (fail closed)");
            assert!(!trusted, "and the record goes stale");
        }
    }
    std::fs::write(&manifest, &original).unwrap();
    ah_engine::bootstrap::set_owner_call(false);
    unsafe {
        std::env::remove_var("AH_ENGINE_DIR");
    }
}

/// #1272: a rollback under a root conflict (two enabled registry entries, the record naming neither) warns and proceeds.
#[test]
fn a_rollback_under_a_root_conflict_warns_and_proceeds() {
    let lab = Lab::new("rollback-conflict");
    let other = lab.top.join("other-root");
    copy_tree(&lab.runtime, &other);
    let first = lab.top.join("t-one");
    let (code, _, text) = lab.install_as(Who::Human, &first, &[], &[]);
    assert_eq!(code, 0, "{text}");
    let second = lab.top.join("t-two");
    let (code, _, text) = lab.install_as(Who::Human, &second, &[], &[]);
    assert_eq!(code, 0, "{text}");
    let l = ah_engine::bootstrap::LIVE_HOOKS;
    let write = |p: std::path::PathBuf, v: serde_json::Value| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v.to_string()).unwrap();
    };
    let plugins = serde_json::json!({ "anti-hall@a": [{ (l.registry_path): lab.root }], "anti-hall@b": [{ (l.registry_path): other }] });
    write(lab.home.join(l.registry), serde_json::json!({ (l.registry_plugins): plugins }));
    write(lab.home.join(l.enabled_file), serde_json::json!({ (l.enabled_key): { "anti-hall@a": true, "anti-hall@b": true } }));
    let planted = lab.source.display().to_string();
    write(lab.state.join(ah_engine::bootstrap::INSTALL_FILE), serde_json::json!({ ah_engine::bootstrap::INSTALL_ROOT_FIELD: planted, "version": "0" }));
    let (code, text) = lab.rollback_as(Who::Human, &second);
    assert_eq!(code, 0, "a rollback warns and proceeds: {text}");
    assert!(text.contains("warning") && text.contains(&std::fs::canonicalize(&other).unwrap().display().to_string()), "{text}");
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lab.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap()).unwrap();
    assert!(rec["rolled_back_from"].is_string(), "the rollback ran: {rec}");
    assert_eq!(rec[ah_engine::bootstrap::INSTALL_ROOT_FIELD].as_str(), Some(planted.as_str()), "the record keeps its root: {rec}");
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
    let (code, _, text) = lab.install_as(Who::Human, &first, &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(recorded(), live, "one enabled entry: the registry root is recorded");
    // two enabled entries, a record naming neither: refused, both roots printed, the record untouched
    registry(&[("anti-hall@a", &lab.root, true), ("anti-hall@b", &other, true)]);
    plant(&lab.source);
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-two"), &[], &[]);
    assert_ne!(code, 0, "{text}");
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap().display().to_string();
    assert!(text.contains(&canon(&lab.root)) && text.contains(&canon(&other)), "both roots are printed: {text}");
    assert_eq!(recorded(), std::fs::canonicalize(&lab.source).ok(), "the record is untouched");
    // a rollback only warns about the same conflict (#1272) and proceeds; the record keeps the root it names
    let (_, text) = lab.rollback_as(Who::Human, &first); // (it restores the lab's stub engine, so its own daemon check fails: not what is judged)
    assert!(text.contains("warning") && text.contains("restored"), "a rollback warns and proceeds: {text}");
    assert_eq!(recorded(), std::fs::canonicalize(&lab.source).ok(), "the record keeps its root through the rollback");
    // a first install (no record) with two enabled entries is refused: no record is written
    std::fs::remove_file(&rec_path).unwrap();
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-three"), &[], &[]);
    assert_ne!(code, 0, "{text}");
    assert!(!rec_path.exists(), "no record is written");
    // a record that names one of the two enabled roots is kept
    plant(&other);
    let (code, _, text) = lab.install_as(Who::Human, &lab.top.join("t-four"), &[], &[]);
    assert_eq!(code, 0, "{text}");
    assert_eq!(recorded(), std::fs::canonicalize(&other).ok(), "a record naming an enabled root is kept");
}

/// #1282 round 7: `sh scripts/engine-deploy.sh --deploy` from a checkout records the host's live hook root, never the checkout. Every
/// install stays inside the lab: this repository's own plugin is never a target. The binary is named explicitly from OUTSIDE the
/// checkout, so the engine's own ancestry fallback (`bootstrap::dev_checkout`) cannot find the checkout's plugin: the script's
/// `--dir` root selection (pointing the plugin-root variable at the checkout because the caller sets none) is the only way the new
/// engine finds its defaults, and without it the deploy fails with no plugin root (#1380 review).
#[test]
fn the_deploy_script_never_records_the_checkout() {
    let lab = Lab::new("script");
    // a checkout: its plugin (the lab's tuned copy); the engine binary outside it, where no ancestor holds a plugin
    let checkout = lab.top.join("checkout");
    copy_tree(&lab.runtime, &checkout.join("plugins/anti-hall"));
    std::fs::remove_file(checkout.join("plugins/anti-hall/engine/logic/lib/dropped-by-release.js")).unwrap(); // the lab's stray: not shipped
    let bin = lab.top.join("engine-build/ah-engine");
    assert!(bin.ancestors().skip(1).all(|a| !a.join("plugins/anti-hall").exists()), "the binary's ancestry names no plugin");
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(BIN, &bin).unwrap();
    common::host_hooks(&lab.home, &lab.root);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/engine-deploy.sh");
    // the lab's tuned routine.toml differs from the shipped one: an install into this repository's plugin would change it
    let shipped_routine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/defaults/routine.toml");
    let shipped_before = std::fs::read(&shipped_routine).unwrap();
    let mut deploy = lab.command_for("sh");
    deploy
        // empty, not removed: after `engine_command`'s env_clear a removal only drops the key, and the script must see no root of its
        // own so it points the variable at the checkout itself (its `--dir` root selection). A root inherited here (once the detached
        // runner's injected repository plugin) made the routine install into this repository's shipped tree mid-suite
        .env("AH_ENGINE_PLUGIN_ROOT", "")
        .env_remove("AH_DEPLOY_ROOTS")
        .env("AH_DEPLOY_HOME", &lab.home)
        .env("AH_DEPLOY_ENGINE_DIR", &lab.state)
        .arg(&script)
        .arg("--deploy")
        .arg(&bin)
        .arg("--dir")
        .arg(&checkout)
        .args(["--yes", "--force"]);
    // the owner's terminal: only an owner-run update records the root
    let (code, _, text) = lab.detached(deploy, true);
    assert_eq!(code, 0, "{text}");
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lab.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap()).unwrap();
    let got = rec[ah_engine::bootstrap::INSTALL_ROOT_FIELD].as_str().and_then(|p| std::fs::canonicalize(p).ok());
    assert_ne!(got, std::fs::canonicalize(checkout.join("plugins/anti-hall")).ok(), "the checkout is never recorded: {rec}");
    assert_eq!(got, std::fs::canonicalize(&lab.root).ok(), "the live hook root is: {rec}\n{text}");
    assert!(std::fs::read(&shipped_routine).unwrap() == shipped_before, "the deploy wrote into this repository's plugin: {text}");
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
    // #1428: capture the real updater's bounded native call before its exit trap removes update.tmp.$PPID.
    // Neither the rollback bundle nor its journal names the updater PID, so the scratch proof is required.
    std::fs::write(
        kit.join("go-live.sh"),
        r#"#!/bin/sh
set -e
kit=$(dirname "$0")
test -d "$AH_ENGINE_DIR/update.lock"
cp "$AH_ENGINE_DIR/update.tmp.$PPID/native-deploy.out" "$AH_ENGINE_DIR/native-proof"
bin=$HOME/.anti-hall/ah-engine/bin/ah-engine
cp "$kit/bundle/ah-engine" "$bin.restored"
chmod +x "$bin.restored"
mv "$bin.restored" "$bin"
"#,
    )
    .unwrap();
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
    let proof = std::fs::read_to_string(lab.state.join("native-proof")).unwrap();
    assert!(proof.contains(&super::routine_handoff::legacy_scratch_proof(&lab.state)), "{proof}");
    assert!(!lab.state.join("update.lock").exists(), "no update lock should remain after rollback exits");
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

/// T-355: with no root named on the call (no plugin-root variable, no `--plugin-root`: the role guard refuses both on an agent's
/// update), the install runs on the settings of the tree it installs, so a value only that tree has shows in its lines; a named
/// root still wins. The result carries what became of the daemon it started and the service-unit refresh after the binary swap.
#[test]
fn an_install_with_no_named_root_runs_on_the_trees_settings_and_reports_its_daemon() {
    let lab = Lab::new("tree-settings");
    let quick = std::fs::read_to_string(lab.runtime.join("engine/defaults/routine.toml")).unwrap();
    let marked = quick.replace("value = \"running now: ", "value = \"TREE-ONLY running now: ");
    assert_ne!(marked, quick, "the running line is in the shipped routine settings");
    std::fs::write(lab.source.join("engine/defaults/routine.toml"), marked).unwrap();
    let run = |named: bool, deploy: &str, yes: bool| -> (serde_json::Value, String) {
        let mut cmd = lab.command();
        if !named {
            cmd.env_remove("AH_ENGINE_PLUGIN_ROOT");
        }
        cmd.args(["update", "--from-local"]).arg(&lab.top).args(["--engine-bin", BIN, "--tree"]).arg(&lab.source);
        cmd.args(["--deploy-dir"]).arg(lab.top.join(deploy)).args(["--force", "--json"]);
        if yes {
            cmd.arg("--yes");
        }
        let output = cmd.output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        (String::from_utf8_lossy(&output.stdout).lines().rev().find_map(|l| serde_json::from_str(l).ok()).unwrap_or_default(), text)
    };
    let marked_line = |r: &serde_json::Value| r["lines"].as_array().unwrap().iter().filter_map(|l| l.as_str()).any(|l| l.starts_with("TREE-ONLY running now:"));
    // a named root wins (a dry run: nothing changes)
    let (report, text) = run(true, "transaction-dry", false);
    assert_eq!(report["ok"], true, "{text}");
    assert!(!marked_line(&report), "the named root's settings ran the call: {text}");
    let (report, text) = run(false, "transaction", true);
    assert_eq!(report["ok"], true, "{text}");
    assert!(marked_line(&report), "the tree's settings ran the install: {text}");
    assert!(report["daemon"]["state"].is_string() && report["daemon"]["stderr_file"].is_string(), "{report}");
    assert!(report["unit_refresh"].is_object(), "the binary changed, so the unit refresh ran: {report}");
}
