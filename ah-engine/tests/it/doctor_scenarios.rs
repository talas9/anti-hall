//! `ah-engine doctor` against every documented failure scenario, each simulated in a scratch HOME:
//! stub and fixture binaries (a wrong-OS or wrong-architecture header, a quarantined file), fake sockets and lock holders,
//! read-only and unowned directories, a scratch copy of the plugin with its files broken, stub `node`/`git` programs on a
//! restricted PATH. The thin client's built-in doctor (`ah-hook doctor --builtin`) runs on the same fixtures and must say the same thing for every
//! check both make. Nothing here touches the real HOME.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);
const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

fn real_plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("plugins/anti-hall")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_dir(&p, &q);
        } else {
            fs::copy(&p, &q).unwrap();
        }
    }
}

fn is_root() -> bool {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

fn host_os() -> &'static str {
    std::env::consts::OS
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

/// What one run printed.
struct Out {
    code: i32,
    text: String,
    err: String,
}

impl Out {
    /// Assert a finding of `level` (`ok`, `bad`, `warn`, `info`) containing every needle exists.
    fn has(&self, level: &str, needles: &[&str]) {
        let mark = match level {
            "ok" => "  ✅ ",
            "bad" => "  ❌ ",
            "warn" => "  ⚠️ ",
            _ => "  i ",
        };
        let hit = self.text.lines().any(|l| l.starts_with(mark) && needles.iter().all(|n| l.contains(n)));
        assert!(hit, "no {level} finding with {needles:?}\n--- stdout ---\n{}\n--- stderr ---\n{}", self.text, self.err);
    }

    /// Assert no finding of any level contains `needle`.
    fn lacks(&self, needle: &str) {
        assert!(!self.text.contains(needle), "unexpected {needle:?}\n{}\n--- stderr ---\n{}", self.text, self.err);
    }

    /// The lines of one section (heading line to the next blank line).
    fn section(&self, title: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut inside = false;
        for l in self.text.lines() {
            if l == title {
                inside = true;
            } else if inside && l.is_empty() {
                break;
            } else if inside {
                out.push(l.to_string());
            }
        }
        out
    }
}

/// A scratch HOME, project directory and (on demand) a private copy of the plugin.
struct Sc {
    root: PathBuf,
    home: PathBuf,
    cwd: PathBuf,
    plugin: PathBuf,
    path: String,
}

impl Drop for Sc {
    fn drop(&mut self) {
        // restore write permission so the scratch tree can go
        fn open_up(p: &Path) {
            if let Ok(m) = fs::symlink_metadata(p)
                && m.is_dir()
            {
                fs::set_permissions(p, fs::Permissions::from_mode(0o755)).ok();
                if let Ok(rd) = fs::read_dir(p) {
                    rd.flatten().for_each(|e| open_up(&e.path()));
                }
            }
        }
        open_up(&self.root);
        fs::remove_dir_all(&self.root).ok();
    }
}

impl Sc {
    fn new() -> Sc {
        let root = crate::common::testtmp::path(format!("ah-doctor-sc-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let (home, cwd) = (root.join("home"), root.join("cwd"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        assert!(home.starts_with(std::env::temp_dir()), "a scratch home is always under the temp dir, never the real home");
        Sc { root, home, cwd, plugin: real_plugin(), path: std::env::var("PATH").unwrap_or_default() }
    }

    /// Give this scenario its own copy of the plugin (the files a test breaks), with a lock for this machine.
    fn own_plugin(&mut self) -> &Path {
        let p = self.root.join("plugin");
        let real = real_plugin();
        copy_dir(&real.join("engine"), &p.join("engine"));
        copy_dir(&real.join("hooks"), &p.join("hooks"));
        copy_dir(&real.join(".claude-plugin"), &p.join(".claude-plugin"));
        // the libraries the DevSwarm hook self-tests run through: read-only links to the real ones (a test that edits one copies it first)
        for dir in ["scripts", "skills", "agents", "assets", "monitors", "docs"] {
            symlink(real.join(dir), p.join(dir)).unwrap();
        }
        copy_dir(&real.join("codex/hooks"), &p.join("codex/hooks"));
        // the Node tree sits beside the plugin (`nodeback.node_dir`); a copy, because tests remove and rewrite files in it
        copy_dir(&real.join("../anti-hall-node"), &self.root.join("anti-hall-node"));
        self.plugin = p;
        self.write_lock("0.1.0", &self.triples());
        // the real `claude doctor` is not run from a test: the PATH has only the tools the doctor needs
        self.programs(&[], &["claude"]);
        &self.plugin
    }

    /// Copy precisely the shipped inventory for integrity checks that must distinguish owned extra files.
    fn own_release(&mut self) {
        let plugin = self.root.join("full-plugin");
        let paths: Vec<String> = serde_json::from_slice(&fs::read(real_plugin().join("engine/release-inventory.json")).unwrap()).unwrap();
        for relative in paths {
            let target = plugin.join(&relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(real_plugin().join(relative), target).unwrap();
        }
        self.plugin = plugin;
    }

    /// The asset names a lock for this machine lists.
    fn triples(&self) -> Vec<String> {
        let t = match host_os() {
            "macos" => format!("{}-apple-darwin", host_arch()),
            _ => format!("{}-unknown-linux-gnu", host_arch()),
        };
        vec![t]
    }

    fn write_lock(&self, version: &str, triples: &[String]) {
        let assets: Vec<String> = triples.iter().map(|t| format!("    \"ah-engine-v{version}-{t}.tar.gz\": \"{}\"", "a".repeat(64))).collect();
        let text = format!(
            "{{\n  \"schema\": 1,\n  \"version\": \"{version}\",\n  \"tag\": \"ah-engine-v{version}\",\n  \"fingerprint\": \"x\",\n  \"assets\": {{\n{}\n  }}\n}}\n",
            assets.join(",\n")
        );
        fs::write(self.plugin.join("ah-engine.lock"), text).unwrap();
    }

    fn state(&self) -> PathBuf {
        self.home.join(".anti-hall/ah-engine")
    }

    fn bin(&self) -> PathBuf {
        self.state().join("bin/ah-engine")
    }

    /// Write a file under the home, creating directories.
    fn put(&self, rel: &str, content: &[u8]) -> PathBuf {
        let p = self.home.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        p
    }

    /// Install `content` as the engine binary with the given mode.
    fn install_bin(&self, content: &[u8], mode: u32) -> PathBuf {
        let p = self.bin();
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
        p
    }

    /// A stub engine that answers `version` with `v`.
    fn stub_engine(&self, v: &str) -> PathBuf {
        self.install_bin(format!("#!/bin/sh\n[ \"$1\" = version ] && echo {v}\nexit 0\n").as_bytes(), 0o755)
    }

    /// The bootstrap's marker for the installed binary: version, a fake asset digest, the binary's real digest.
    fn marker(&self, version: &str) {
        let sha = sha256(&self.bin());
        fs::write(self.state().join("bootstrap.installed"), format!("{version} {} {sha}\n", "a".repeat(64))).unwrap();
    }

    /// Put stub programs (`name` -> script body) in a directory placed first on PATH, and hide the named real programs.
    fn programs(&mut self, stubs: &[(&str, &str)], hide: &[&str]) {
        let farm = self.root.join("bin");
        fs::remove_dir_all(&farm).ok();
        fs::create_dir_all(&farm).unwrap();
        for (name, body) in stubs {
            let p = farm.join(name);
            fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // the real tools the doctor and the shell doctor need, minus the hidden ones and the stubbed ones
        let wanted = "sh ps tr sed awk od find tar uname id kill mkdir mv date head tail wc cut grep ls stat dirname mktemp sleep cat rm sysctl xattr git gh node sha256sum shasum openssl";
        for name in wanted.split_whitespace() {
            if hide.contains(&name) || stubs.iter().any(|s| s.0 == name) {
                continue;
            }
            if let Some(real) = which(name) {
                symlink(real, farm.join(name)).ok();
            }
        }
        self.path = farm.display().to_string();
    }

    fn env(&self, c: &mut Command) {
        // AH_ENGINE_PLUGIN_ROOT is what the hook wrapper exports: the engine reads its settings from this plugin; TMPDIR is
        // forwarded so a long scratch path falls back to the same private socket directory the test computes
        c.env_clear()
            .env("PATH", &self.path)
            .env("HOME", &self.home)
            .env("AH_ENGINE_PLUGIN_ROOT", &self.plugin)
            .env("TMPDIR", std::env::temp_dir())
            .current_dir(&self.cwd);
    }

    fn doctor(&self, args: &[&str]) -> Out {
        let mut c = crate::common::engine_command(BIN);
        c.arg("doctor").arg("--check").arg("--plugin-root").arg(&self.plugin).args(args);
        self.env(&mut c);
        self.finish(c)
    }

    /// `doctor` without `--check` and with extra flags (repair runs).
    fn doctor_raw(&self, args: &[&str]) -> Out {
        let mut c = crate::common::engine_command(BIN);
        c.arg("doctor").arg("--plugin-root").arg(&self.plugin).args(args);
        self.env(&mut c);
        self.finish(c)
    }

    fn finish(&self, mut c: Command) -> Out {
        let o = c.output().expect("ah-engine");
        Out { code: o.status.code().unwrap_or(-1), text: String::from_utf8_lossy(&o.stdout).into_owned(), err: String::from_utf8_lossy(&o.stderr).into_owned() }
    }

    /// The built-in doctor of the thin client, on the same plugin.
    fn shell(&self) -> Out {
        let mut c = builtin_doctor(&self.plugin);
        self.env(&mut c);
        c.env("AH_WRAPPER_TEST", "1");
        self.finish(c)
    }
}

/// The built-in doctor of the thin client (`ah-hook --plugin-root <plugin> doctor --builtin`): the launcher of `common::launcher_bin`.
fn builtin_doctor(plugin: &Path) -> Command {
    let mut c = crate::common::engine_command(crate::common::launcher_bin());
    c.arg("--plugin-root").arg(plugin).arg("doctor").arg("--builtin").env("AH_WRAPPER_TEST", "1");
    c
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var("PATH").ok()?.split(':').map(|d| Path::new(d).join(name)).find(|p| p.is_file())
}

fn sha256(p: &Path) -> String {
    let out = Command::new("shasum").args(["-a", "256"]).arg(p).output().expect("shasum");
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap().to_string()
}

fn macho(cpu: u32) -> Vec<u8> {
    let mut b = vec![0xcf, 0xfa, 0xed, 0xfe];
    b.extend(cpu.to_le_bytes());
    b.resize(64, 0);
    b
}

fn elf(machine: u16) -> Vec<u8> {
    let mut b = vec![0x7f, b'E', b'L', b'F', 2, 1, 1];
    b.resize(64, 0);
    b[18..20].copy_from_slice(&machine.to_le_bytes());
    b
}

/// A header of the host's own OS format for an architecture the host cannot run at all.
fn wrong_arch_fixture() -> Vec<u8> {
    match (host_os(), host_arch()) {
        ("macos", "x86_64") => macho(0x0100_000c),
        ("macos", _) => macho(7),
        (_, "x86_64") => elf(0xb7),
        _ => elf(0x3e),
    }
}

/// A header for the other OS.
fn wrong_os_fixture() -> Vec<u8> {
    if host_os() == "macos" { elf(0x3e) } else { macho(0x0100_0007) }
}

/// A header for this machine's own OS and architecture.
fn native_fixture() -> Vec<u8> {
    match (host_os(), host_arch()) {
        ("macos", "aarch64") => macho(0x0100_000c),
        ("macos", _) => macho(0x0100_0007),
        (_, "aarch64") => elf(0xb7),
        _ => elf(0x3e),
    }
}

// ---- BIN: the engine binary ---------------------------------------------------------------------------------------------------

#[test]
fn bin_01_missing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let d = sc.doctor(&[]);
    d.has("warn", &["engine binary not installed at", "bin/ah-engine", "- Fix: sh", "install.sh --download -v"]);
    d.has("bad", &["no working engine: the anti-hall hooks do not run"]);
    assert_eq!(d.code, 1, "Node is no fallback: a missing installed engine is a failure\n{}", d.text);
}

#[test]
fn bin_02_a_directory_and_a_dangling_symlink() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::create_dir_all(sc.bin()).unwrap();
    sc.doctor(&[]).has("bad", &["is not a regular file (a directory)"]);
    fs::remove_dir(sc.bin()).unwrap();
    symlink("/nonexistent/ah-engine", sc.bin()).unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["is not a regular file (a symlink to nothing)"]);
    assert_eq!(d.code, 1);
}

#[test]
fn afk_path_link_report_and_no_clobber_repair() {
    let sc = Sc::new();
    let bin = sc.install_bin(&native_fixture(), 0o755);
    let local = sc.home.join(".local/bin");
    fs::create_dir_all(&local).unwrap();
    let hook = sc.put(".anti-hall/ah-engine/bin/ah-hook", b"installed");
    let foreign = local.join("ah-hook");
    std::os::unix::fs::symlink(hook.with_extension("foreign"), &foreign).unwrap();
    let cmd = format!("ln -s '{}' '{}'/", bin.display(), local.display());
    sc.doctor_raw(&[]).has("warn", &[&cmd]);
    assert!(!local.join("ah-engine").exists());
    sc.doctor_raw(&["--repair", "--only", "path-link"]);
    assert_eq!(fs::read_link(local.join("ah-engine")).unwrap(), bin);
    assert_eq!(fs::read_link(foreign).unwrap(), hook.with_extension("foreign"));
}

#[test]
fn bin_03_not_executable_and_the_repair() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.install_bin(&native_fixture(), 0o644);
    let d = sc.doctor(&[]);
    d.has("bad", &["is not executable (mode 644)", "chmod u+x"]);
    assert_eq!(d.code, 1);
    // a dry run changes nothing and says what it would do
    let dry = sc.doctor_raw(&["--dry-run"]);
    dry.has("info", &["engine-binary-exec", "would have made"]);
    assert_eq!(fs::metadata(sc.bin()).unwrap().permissions().mode() & 0o111, 0);
    // the repair makes it executable, and a second run finds nothing left to do
    let fixed = sc.doctor_raw(&["--repair"]);
    fixed.has("ok", &["engine-binary-exec", "made", "executable"]);
    assert_ne!(fs::metadata(sc.bin()).unwrap().permissions().mode() & 0o100, 0);
    let again = sc.doctor(&[]);
    again.lacks("is not executable");
    assert!(!sc.doctor_raw(&["--repair"]).text.contains("engine-binary-exec"), "idempotent");
}

#[test]
fn bin_04_corrupt_empty_truncated_unrecognised() {
    let mut sc = Sc::new();
    sc.own_plugin();
    for (content, why) in [
        (Vec::new(), "empty file"),
        (vec![0x7f, b'E', b'L', b'F'], "truncated header"),
        (vec![0x41; 200], "unrecognised header"),
        (b"tiny".to_vec(), "truncated header"),
    ] {
        sc.install_bin(&content, 0o755);
        let d = sc.doctor(&[]);
        d.has("bad", &["is not a runnable program", why, "reinstall"]);
        assert_eq!(d.code, 1, "{why}");
        let shell = sc.shell();
        assert_eq!(d.section("Engine install"), shell.section("Engine install"), "{why}: the shell doctor agrees\nengine: {}\nshell: {}", d.text, shell.text);
    }
}

#[test]
fn bin_05_wrong_os() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.install_bin(&wrong_os_fixture(), 0o755);
    let d = sc.doctor(&[]);
    let other = if host_os() == "macos" { "linux" } else { "macos" };
    d.has("bad", &["was built for", other, &format!("this machine runs {}", host_os())]);
    assert_eq!(d.section("Engine install"), sc.shell().section("Engine install"));
}

#[test]
fn bin_06_wrong_architecture_cannot_run() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.install_bin(&wrong_arch_fixture(), 0o755);
    let d = sc.doctor(&[]);
    d.has("bad", &["was built for", &format!("this {} machine is {}", host_os(), host_arch()), "it cannot run"]);
    assert_eq!(d.code, 1);
    assert_eq!(d.section("Engine install"), sc.shell().section("Engine install"));
}

#[test]
fn bin_06_x86_64_on_apple_silicon_depends_on_rosetta() {
    if !(host_os() == "macos" && host_arch() == "aarch64") {
        return; // the other hosts are covered by the injected-host matrix in src/doctor/install.rs
    }
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.install_bin(&macho(0x0100_0007), 0o755);
    let d = sc.doctor(&[]);
    if Path::new("/Library/Apple/usr/libexec/oah/libRosettaRuntime").exists() {
        d.has("warn", &["x86_64 build running under Rosetta"]);
    } else {
        d.has("bad", &["Rosetta is not installed", "softwareupdate --install-rosetta"]);
    }
    assert_eq!(
        d.section("Engine install").first(),
        sc.shell().section("Engine install").first(),
        "the fixture is not a runnable program, so only the verdict on the file is compared"
    );
}

#[test]
fn bin_07_08_09_marker_digest_and_versions() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    // no marker: a local build
    let d = sc.doctor(&[]);
    d.has("info", &["was not installed by the bootstrap (a local build)"]);
    // a marker that matches: healthy
    sc.marker("0.1.0");
    let d = sc.doctor(&[]);
    d.has("ok", &["engine binary", "runs and reports 0.1.0"]);
    d.lacks("differs from the build the bootstrap installed");
    // the file changes after the bootstrap installed it
    sc.stub_engine("0.1.0 ");
    fs::write(sc.bin(), "#!/bin/sh\n[ \"$1\" = version ] && echo 0.1.0\n# edited\nexit 0\n").unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["differs from the build the bootstrap installed", "sha256", "mv", ".local"]);
    assert_eq!(d.section("Engine install").iter().filter(|l| l.contains("differs from")).count(), 1);
    // the installed version is not the pinned one
    let mut sc2 = Sc::new();
    sc2.own_plugin();
    sc2.stub_engine("0.0.9");
    sc2.marker("0.0.9");
    let d = sc2.doctor(&[]);
    d.has("warn", &["engine 0.0.9 is installed but the plugin pins 0.1.0", "only when the engine.bootstrap setting is on"]);
    assert_eq!(
        d.section("Engine install").into_iter().filter(|l| !l.contains("this doctor is engine")).collect::<Vec<_>>(),
        sc2.shell().section("Engine install")
    );
    // a NEWER engine than the pin (a local or later build) is not a problem, with or without a marker
    let mut sc3 = Sc::new();
    sc3.own_plugin();
    sc3.stub_engine("0.2.0");
    sc3.doctor(&[]).lacks("but the plugin pins");
    sc3.marker("0.2.0");
    let d = sc3.doctor(&[]);
    d.lacks("but the plugin pins");
    d.has("ok", &["runs and reports 0.2.0"]);
}

#[test]
fn bin_10_15_the_lock() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    sc.write_lock("0.1.0", &["riscv64-unknown-linux-gnu".to_string()]);
    let d = sc.doctor(&[]);
    d.has("warn", &["the plugin's ah-engine.lock has no build for", "no engine can be installed here"]);
    fs::remove_file(sc.plugin.join("ah-engine.lock")).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["ah-engine.lock is missing or unreadable at", "No such file or directory (os error 2)"]);
    let shell = sc.shell();
    shell.has("warn", &["ah-engine.lock is missing or unreadable at", "No such file or directory (os error 2)"]);
}

#[test]
fn bin_11_quarantined_by_gatekeeper_and_the_repair() {
    if host_os() != "macos" {
        return; // the attribute exists only on macOS
    }
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    sc.marker("0.1.0");
    let st = Command::new("xattr").args(["-w", "com.apple.quarantine", "0081;5f0;Safari;"]).arg(sc.bin()).status().unwrap();
    assert!(st.success());
    let d = sc.doctor(&[]);
    d.has("bad", &["is quarantined by macOS Gatekeeper", "xattr -d com.apple.quarantine"]);
    assert_eq!(d.code, 1);
    let shell = sc.shell();
    shell.has("bad", &["is quarantined by macOS Gatekeeper", "xattr -d com.apple.quarantine"]);
    // the repair applies only to the build the bootstrap verified
    let fixed = sc.doctor_raw(&["--repair"]);
    fixed.has("ok", &["engine-binary-quarantine", "removed the quarantine attribute"]);
    sc.doctor(&[]).lacks("quarantined by macOS Gatekeeper");
    // a binary the bootstrap did not verify (marker digest differs) is never un-quarantined automatically
    fs::write(sc.state().join("bootstrap.installed"), format!("0.1.0 {} {}\n", "a".repeat(64), "b".repeat(64))).unwrap();
    Command::new("xattr").args(["-w", "com.apple.quarantine", "0081;5f0;Safari;"]).arg(sc.bin()).status().unwrap();
    let kept = sc.doctor_raw(&["--repair"]);
    assert!(!kept.text.contains("engine-binary-quarantine"), "{}", kept.text);
    kept.has("bad", &["quarantined"]);
}

#[test]
fn bin_12_does_not_run() {
    let mut sc = Sc::new();
    sc.own_plugin();
    for (body, want) in [("exit 3", "exit 3"), ("echo boom >&2; exit 9", "boom"), ("kill -9 $$", "killed by signal 9")] {
        sc.install_bin(format!("#!/bin/sh\n{body}\n").as_bytes(), 0o755);
        let d = sc.doctor(&[]);
        d.has("bad", &["does not run:", want, "reinstall"]);
        assert_eq!(d.code, 1);
    }
    // a hang is cut off by the probe timeout, which lives in the plugin's settings
    let mut slow = Sc::new();
    slow.own_plugin();
    let toml = slow.plugin.join("engine/defaults/doctor.toml");
    let text = fs::read_to_string(&toml).unwrap().replace("value = 5000", "value = 300");
    fs::write(&toml, text).unwrap();
    fs::write(slow.plugin.join("engine/defaults.pristine/doctor.toml"), fs::read_to_string(&toml).unwrap()).unwrap();
    slow.install_bin(b"#!/bin/sh\nexec sleep 30\n", 0o755);
    let d = slow.doctor(&[]);
    d.has("bad", &["does not run: timed out"]);
}

#[test]
fn bin_14_healthy_and_the_shell_agrees() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    sc.marker("0.1.0");
    let d = sc.doctor(&[]);
    d.has("ok", &["engine binary", "runs and reports 0.1.0"]);
    let shell = sc.shell();
    assert_eq!(d.section("Engine install").into_iter().filter(|l| !l.contains("this doctor is engine")).collect::<Vec<_>>(), shell.section("Engine install"));
    assert_eq!(shell.code, i32::from(shell.text.contains("  ❌")));
}

// ---- DMN: the daemon ------------------------------------------------------------------------------------------------------------

/// A fake daemon: holds the singleton lock and a socket that accepts and never answers.
struct FakeDaemon {
    _lock: fs::File,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeDaemon {
    fn start(state: &Path) -> FakeDaemon {
        use std::os::unix::io::AsRawFd;
        fs::create_dir_all(state).unwrap();
        let sock = ah_engine::paths::socket_in(state);
        fs::create_dir_all(sock.parent().unwrap()).unwrap();
        let lock_path = ah_engine::paths::lock_for(&sock);
        let lock = fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&lock_path).unwrap();
        // SAFETY: `lock` is an open file owned by this value; `flock` takes the descriptor and a flag only.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        fs::write(&lock_path, std::process::id().to_string()).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut held = Vec::new();
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((s, _)) => held.push(s),
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
        });
        FakeDaemon { _lock: lock, stop, thread: Some(thread) }
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            t.join().ok();
        }
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only probes whether the pid exists and is visible to this user.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}

fn wait_for<F: FnMut() -> bool>(label: &str, timeout: std::time::Duration, mut f: F) {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("timed out waiting for {label}");
}

fn fast_orphan_checks(sc: &Sc) {
    for dir in ["engine/defaults", "engine/defaults.pristine"] {
        let f = sc.plugin.join(dir).join("engine.toml");
        let mut text = crate::common::defaults_text(&sc.plugin, dir, "engine.toml");
        let at = text.find("[daemon.orphan_check_ms]").unwrap();
        let rel = text[at..].find("value = 2000").unwrap();
        text.replace_range(at + rel..at + rel + "value = 2000".len(), "value = 100");
        fs::write(&f, text).unwrap();
    }
}

fn spawn_scratch_serve(sc: &Sc) -> crate::common::Daemon {
    let mut c = crate::common::engine_command(BIN);
    c.arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    sc.env(&mut c);
    crate::common::Daemon::new(c.spawn().unwrap())
}

fn wait_ping(sock: &Path) {
    wait_for("daemon ping", std::time::Duration::from_secs(10), || ah_engine::client::ping(sock).is_some());
}

#[test]
fn dmn_02_down_and_dmn_01_up() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.doctor(&[]).has("info", &["the engine daemon is not running (it starts on the first hook call)"]);
    // a real daemon in the scratch home
    let mut child = crate::common::Daemon::new(
        crate::common::engine_command(BIN)
            .arg("serve")
            .env_clear()
            .env("PATH", &sc.path)
            .env("HOME", &sc.home)
            .env("AH_ENGINE_PLUGIN_ROOT", &sc.plugin)
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let sock = ah_engine::paths::socket_in(&sc.state());
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < 10 && ah_engine::client::ping(&sock).is_none() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let d = sc.doctor(&[]);
    crate::common::stop_child(&sock, &mut child);
    d.has("ok", &["the engine daemon is running (pong"]);
    d.lacks("do not serve");
}

#[test]
fn dmn_11_scratch_daemon_exits_when_parent_dies() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fast_orphan_checks(&sc);
    let pidfile = sc.root.join("serve.pid");
    let mut parent = Command::new("sh");
    parent
        .arg("-c")
        .arg(format!("{} serve >/dev/null 2>&1 & echo $! > {}; wait", BIN, pidfile.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    sc.env(&mut parent);
    let mut parent = parent.spawn().unwrap();
    wait_for("serve pid file", std::time::Duration::from_secs(5), || pidfile.is_file());
    let pid: u32 = fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
    let sock = ah_engine::paths::socket_in(&sc.state());
    wait_ping(&sock);
    parent.kill().unwrap();
    parent.wait().ok();
    wait_for("daemon to exit after parent death", std::time::Duration::from_secs(6), || !pid_alive(pid));
    if pid_alive(pid) {
        // SAFETY: the pid came from the scratch daemon this test started.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
}

#[test]
fn dmn_12_scratch_daemon_exits_when_socket_is_removed_and_doctor_lists_it() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fast_orphan_checks(&sc);
    let sock = ah_engine::paths::socket_in(&sc.state());
    let mut child = spawn_scratch_serve(&sc);
    wait_ping(&sock);
    let d = sc.doctor(&[]);
    d.has("warn", &["non-live ah-engine serve process", &child.id().to_string(), &sock.display().to_string()]);
    fs::remove_file(&sock).unwrap();
    wait_for("daemon to exit after socket removal", std::time::Duration::from_secs(6), || child.try_wait().unwrap().is_some());
    crate::common::stop_child(&sock, &mut child);
}

#[test]
fn dmn_03_hung_daemon_holds_the_lock_and_never_answers() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let _fake = FakeDaemon::start(&sc.state());
    let d = sc.doctor(&[]);
    d.has("bad", &["a daemon holds", ".sock.lock", &format!("(pid {})", std::process::id()), "does not answer on", "it is hung", "ah-engine stop"]);
    assert_eq!(d.code, 1);
}

#[test]
fn dmn_04_stale_socket_and_dmn_05_not_a_socket() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    let state = sc.state();
    fs::create_dir_all(&state).unwrap();
    let sock = ah_engine::paths::socket_in(&state);
    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap()); // the file stays, nobody listens
    let d = sc.doctor(&[]);
    d.has("warn", &["exists but no daemon holds the lock", "the next daemon replaces it"]);
    assert_eq!(d.code, 0);
    fs::remove_file(&sock).unwrap();
    fs::write(&sock, "x").unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["exists but is not a socket (a regular file)", "mv"]);
    sc.shell().has("bad", &["exists but is not a socket (a regular file)"]);
    fs::remove_file(&sock).unwrap();
    fs::create_dir(&sock).unwrap();
    sc.doctor(&[]).has("bad", &["is not a socket (a directory)"]);
}

#[test]
fn dmn_06_07_stale_pid_files() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let state = sc.state();
    fs::create_dir_all(&state).unwrap();
    let lock = ah_engine::paths::lock_for(&ah_engine::paths::socket_in(&state));
    // a pid that is gone
    let mut gone = Command::new("true").spawn().unwrap();
    gone.wait().unwrap();
    fs::write(&lock, gone.id().to_string()).unwrap();
    let d = sc.doctor(&[]);
    d.has("info", &["names pid", &gone.id().to_string(), "which is gone; the next daemon takes it over"]);
    sc.shell().has("info", &["which is gone; the next daemon takes it over"]);
    // a pid reused by another program: reported, never signalled
    let mut other = Command::new("sleep").arg("30").spawn().unwrap();
    fs::write(&lock, other.id().to_string()).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["which is now another program", "sleep", "nothing signals that process", "do NOT kill"]);
    sc.shell().has("warn", &["which is now another program", "do NOT kill"]);
    assert!(other.try_wait().unwrap().is_none(), "the doctor must not signal the stranger");
    other.kill().ok();
    other.wait().ok();
}

#[test]
fn dmn_08_09_crash_loop_and_breaker_with_the_recorded_failure() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    let state = sc.state();
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("crashloop.until"), (now_ms() + 60_000).to_string()).unwrap();
    fs::write(
        state.join("failure.json"),
        format!(
            "{{\"ts\":{},\"class\":\"env\",\"kind\":\"crashloop\",\"code\":\"os28\",\"hint\":\"free disk space\",\"reason\":\"3 crashes in 60s\"}}",
            now_ms()
        ),
    )
    .unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["daemon crash-looping: restarts halted for", "3 crashes in 60s", "ah-engine reset"]);
    d.has("warn", &["last recorded failure (env): 3 crashes in 60s", "free disk space"]);
    assert_eq!(d.code, 1);
    sc.shell().has("bad", &["daemon crash-looping: restarts halted for", "3 crashes in 60s"]);
    fs::remove_file(state.join("crashloop.until")).unwrap();
    fs::write(state.join("breaker.until"), (now_ms() + 60_000).to_string()).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["client circuit breaker open for", "hook calls pass through unchecked meanwhile"]);
    assert_eq!(d.code, 0);
    // an expired cooldown is not reported
    fs::write(state.join("breaker.until"), (now_ms() - 1000).to_string()).unwrap();
    sc.doctor(&[]).lacks("circuit breaker");
}

#[test]
fn dmn_12_doctor_reports_last_crash_breadcrumb() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let state = sc.state();
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("last-crash.json"), r#"{"kind":"crash","code":"unknown","breadcrumb":{"request":"D","event":"Stop","check":"task-guard"}}"#).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["last crash:", "pid ?", "request D", "event Stop", "check task-guard", "last-crash.json"]);
    d.lacks("\"request\":\"D\"");
}

/// A recorded failure whose reason is the whole breadcrumb (older records) is cut at doctor.reason_max and names the file.
#[test]
fn dmn_11_long_failure_reason_is_cut_and_names_the_file() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let state = sc.state();
    fs::create_dir_all(&state).unwrap();
    let reason = format!("daemon pid 1 died without a clean exit; last context {{{}}}", "x".repeat(2000));
    let ts = ah_engine::health::now_ms();
    let record =
        |at| fs::write(state.join("failure.json"), serde_json::json!({"ts": at, "class": "permanent", "reason": reason, "hint": ""}).to_string()).unwrap();
    record(ts);
    let d = sc.doctor(&[]);
    d.has("warn", &[&ah_engine::isotime::iso(ts as i64), "last recorded failure (permanent): daemon pid 1 died", "(cut; full text in", "failure.json"]);
    d.lacks(&"x".repeat(400));
    record(ts - ah_engine::defaults::num("health.advisory_ttl_ms") - 1);
    sc.doctor(&[]).lacks("last recorded failure");
}

/// With no `--plugin-root` and no engine variable, the root the doctor resolves itself names the plugin version.
#[test]
fn the_header_shows_the_plugin_version_from_a_root_found_by_the_host_variable() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check");
    sc.env(&mut c);
    c.env_remove("AH_ENGINE_PLUGIN_ROOT").env("CLAUDE_PLUGIN_ROOT", &sc.plugin);
    let d = sc.finish(c);
    d.lacks("(unknown)");
    d.has("ok", &["anti-hall plugin version 0."]);
}

/// Wait in the shell's own read builtin. A separate sleep would outlive a killed
/// shell and keep the test runner's output pipes open.
struct DoctorProcess(std::process::Child);

impl DoctorProcess {
    fn start(args: &[&str]) -> Self {
        Self(Command::new("sh").args(["-c", "read line"]).args(args).stdin(Stdio::piped()).spawn().unwrap())
    }

    fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for DoctorProcess {
    fn drop(&mut self) {
        // Child::wait closes the only writer to stdin, also on assertion failure.
        ah_engine::discard::harmless(self.0.wait());
    }
}

#[test]
fn dmn_10_two_daemons_in_one_state_directory() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let state = sc.state();
    fs::create_dir_all(&state).unwrap();
    let a = DoctorProcess::start(&["ah-engine", "serve"]);
    let b = DoctorProcess::start(&["ah-engine", "serve"]);
    // the event log of this state directory says both started here
    let log: String = [&a, &b].iter().map(|c| format!("{}\tstart\t-\tv0.1.0 pid {} mem_limit 0\n", now_ms(), c.id())).collect();
    fs::write(state.join("ah-engine.log"), log).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let d = sc.doctor(&[]);
    d.has("warn", &["engine daemons are running", &a.id().to_string(), &b.id().to_string(), "ah-engine stop"]);
    // a logged daemon that has exited, or a pid that is another program, is not a second daemon
    let exited = a.id();
    drop((a, b));
    let stranger = DoctorProcess::start(&["unrelated"]);
    fs::write(
        state.join("ah-engine.log"),
        format!("{}\tstart\t-\tv0.1.0 pid {} mem_limit 0\n{}\tstart\t-\tv0.1.0 pid {} mem_limit 0\n", now_ms(), exited, now_ms(), stranger.id()),
    )
    .unwrap();
    sc.doctor(&[]).lacks("engine daemons are running");
}

// ---- ST: the state directory ---------------------------------------------------------------------------------------------------

#[test]
fn st_01_missing_is_created_by_the_repair_and_a_second_run_finds_nothing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.shell().has("info", &["does not exist yet; it is created on first use"]);
    let d = sc.doctor(&[]);
    d.has("info", &["does not exist yet; it is created on first use"]);
    assert_eq!(d.code, 1, "no installed engine (a stub would create the state directory): the one failure is no working engine");

    let dry = sc.doctor_raw(&["--dry-run"]);
    dry.has("info", &["state-dir-create", "would have created the private state directory"]);
    fs::remove_dir_all(sc.state()).ok(); // (the run's own telemetry line may have created it; the repair below must do so itself)
    sc.doctor_raw(&["--repair"]).has("ok", &["state-dir-create", "created the private state directory"]);
    assert_eq!(fs::metadata(sc.state()).unwrap().permissions().mode() & 0o777, 0o700);
    let again = sc.doctor(&[]);
    again.lacks("does not exist yet");
    again.has("ok", &["is usable"]);
    assert!(!sc.doctor_raw(&["--repair"]).text.contains("state-dir-create"), "idempotent");
}

#[test]
fn st_01b_missing_and_not_creatable() {
    if is_root() {
        return;
    }
    let mut sc = Sc::new();
    sc.own_plugin();
    let ah = sc.home.join(".anti-hall");
    fs::create_dir_all(&ah).unwrap();
    fs::set_permissions(&ah, fs::Permissions::from_mode(0o500)).unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["cannot be created", "is not writable"]);
    assert_eq!(d.code, 1);
    let shell = sc.shell();
    shell.has("bad", &["cannot be created", "is not writable"]);
    assert_eq!(d.section("State directory"), shell.section("State directory"));
}

#[test]
fn st_02_a_file_where_the_directory_should_be() {
    let mut sc = Sc::new();
    sc.own_plugin();
    // the state directory itself is a file
    fs::create_dir_all(sc.home.join(".anti-hall")).unwrap();
    fs::write(sc.state(), "not a directory").unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["is a file where the state directory (or a parent) should be", "mv", ".old"]);
    assert_eq!(d.code, 1);
    assert_eq!(d.section("State directory"), sc.shell().section("State directory"));
    // a parent is a file (ENOTDIR on the way down)
    fs::remove_file(sc.state()).unwrap();
    fs::remove_dir_all(sc.home.join(".anti-hall")).unwrap();
    fs::write(sc.home.join(".anti-hall"), "a file").unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &[&format!("{} is a file where the state directory", sc.home.join(".anti-hall").display())]);
    assert_eq!(d.section("State directory"), sc.shell().section("State directory"));
}

#[test]
fn st_03_read_only_state_directory() {
    if is_root() {
        return;
    }
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::create_dir_all(sc.state()).unwrap();
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o500)).unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["is not writable", "chmod u+w"]);
    assert_eq!(d.code, 1);
    assert_eq!(d.section("State directory"), sc.shell().section("State directory"));
}

#[test]
fn st_04_disk_nearly_full_by_the_plugins_threshold() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    fs::create_dir_all(sc.state()).unwrap();
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o700)).unwrap();
    // the limit is a plugin setting: raise it above any disk and the volume counts as nearly full
    let toml = sc.plugin.join("engine/defaults/doctor.toml");
    let text = fs::read_to_string(&toml).unwrap();
    let a = text.find("[doctor.min_free_mb]").unwrap();
    let patched = format!("{}{}", &text[..a], text[a..].replacen("value = 100", "value = 999999999999", 1));
    fs::write(&toml, patched).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["MB free on the volume of", "(limit 999999999999)", "free disk space"]);
    assert_eq!(d.code, 0, "low space is a warning");
}

#[test]
fn st_05_wrong_owner() {
    if is_root() {
        return;
    }
    let mut sc = Sc::new();
    sc.own_plugin();
    // /usr is owned by root on macOS and Linux
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin);
    sc.env(&mut c);
    c.env("AH_ENGINE_DIR", "/usr");
    let d = sc.finish(c);
    d.has("bad", &["/usr is owned by uid 0, not you", "sudo chown"]);
    assert_eq!(d.code, 1);
}

#[test]
fn st_06_state_directory_open_to_others_and_the_repair() {
    if is_root() {
        return;
    }
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::create_dir_all(sc.state()).unwrap();
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o755)).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["is accessible to others (mode 755)", "chmod 700"]);
    sc.doctor_raw(&["--repair"]).has("ok", &["state-dir-private", "to mode 700"]);
    assert_eq!(fs::metadata(sc.state()).unwrap().permissions().mode() & 0o777, 0o700);
    sc.doctor(&[]).lacks("accessible to others");
}

#[test]
fn st_09_a_database_that_is_not_sqlite() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::create_dir_all(sc.state()).unwrap();
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(sc.state().join("hot.db"), b"this is not a database at all").unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["hot.db is not a SQLite database (bad header)", ".bad"]);
    fs::write(sc.state().join("hot.db"), b"").unwrap();
    sc.doctor(&[]).lacks("not a SQLite database");
}

// ---- CF: configuration ---------------------------------------------------------------------------------------------------------

#[test]
fn cf_01_healthy_configuration() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.doctor(&[]).has("ok", &["configuration:", "settings read from the plugin's defaults"]);
}

#[test]
fn cf_02_a_broken_edit_falls_back_to_the_pristine_copy() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    let f = sc.plugin.join("engine/defaults/limits.toml");
    let mut text = fs::read_to_string(&f).unwrap();
    text.push_str("\n[[[ this is not toml\n");
    fs::write(&f, text).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["limits.toml", "using the pristine copy instead", "restore the file from engine/defaults.pristine/"]);
    assert_eq!(d.code, 0, "the engine keeps working on the pristine copy\n{}", d.text);
}

#[test]
fn cf_03_a_defaults_file_lacks_a_setting_and_the_repair_adds_it() {
    let mut sc = Sc::new();
    sc.own_plugin();
    // an older edited copy: drop one setting from an edited file (the pristine copy still has it)
    let f = sc.plugin.join("engine/defaults/doctor.toml");
    let text = fs::read_to_string(&f).unwrap();
    let a = text.find("[doctor.day_s]").unwrap();
    let b = a + text[a..].find("\n\n").unwrap() + 2;
    fs::write(&f, format!("{}{}", &text[..a], &text[b..])).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["doctor.toml lacks 1 setting(s)", "doctor.day_s", "ah-engine config heal"]);
    sc.doctor_raw(&["--repair"]).has("ok", &["config-heal"]);
    let after = sc.doctor(&[]);
    after.lacks("lacks 1 setting");
    assert!(fs::read_to_string(&f).unwrap().contains("[doctor.day_s]"), "the setting is back in the edited file");
}

#[test]
fn cf_04_pristine_copy_missing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::remove_dir_all(sc.plugin.join("engine/defaults.pristine")).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["engine/defaults.pristine is missing", "no last-resort copy"]);
    sc.shell().has("warn", &["engine/defaults.pristine is missing", "no last-resort copy"]);
}

#[test]
fn cf_04_a_corrupt_pinned_index_is_reported_with_an_intact_edited_index() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let pristine = sc.plugin.join("engine/defaults.pristine/index.toml");
    let mut text = fs::read_to_string(&pristine).unwrap();
    text.push_str("\n# altered pinned index bytes\n");
    fs::write(&pristine, text).unwrap();
    let d = sc.doctor(&[]);
    d.has("warn", &["engine/defaults.pristine", "no last-resort copy"]);
}

#[test]
fn cf_05_unknown_settings_are_reported_not_failed() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    let f = sc.plugin.join("engine/defaults/doctor.toml");
    let mut text = fs::read_to_string(&f).unwrap();
    text.push_str("\n[doctor.not_a_real_key]\ndoc = \"a typo.\"\nvalue = 1\n");
    fs::write(&f, text).unwrap();
    let d = sc.doctor(&[]);
    d.has("info", &["doctor.toml: unknown setting(s) doctor.not_a_real_key", "a typo?"]);
    assert_eq!(d.code, 0);
}

#[test]
fn cf_05_a_stale_twin_is_ignored_as_the_unknown_settings_reference() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let file = sc.plugin.join("engine/defaults/doctor.toml");
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("\n[doctor.not_a_real_key]\ndoc = \"a typo.\"\nvalue = 1\n");
    fs::write(file, text).unwrap();
    // a twin left from another release (SHA mismatch) is no reference: nothing to compare against, nothing reported
    let twin = sc.plugin.join("engine/defaults.pristine/doctor.toml");
    let mut stale = String::from_utf8(crate::common::pristine_bytes(&sc.plugin, "doctor.toml")).unwrap();
    crate::common::remove_pristine_bundles(&sc.plugin);
    stale.push_str("\n# a twin from another release\n");
    fs::write(twin, stale).unwrap();
    let d = sc.doctor(&[]);
    d.lacks("doctor.toml: unknown setting(s)");
}

#[test]
fn cf_06_07_the_users_own_config_and_settings_files() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    fs::create_dir_all(sc.state()).unwrap();
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(sc.state().join("config.toml"), "[daemon\nworkers = ").unwrap();
    sc.put(".anti-hall/settings.json", b"{ not json");
    let d = sc.doctor(&[]);
    d.has("warn", &["config.toml", "ignored, the plugin defaults apply"]);
    d.has("warn", &["settings.json is unreadable", "settings fall back to defaults"]);
    assert_eq!(d.code, 0);
    fs::write(sc.state().join("config.toml"), "[daemon]\nqueue = 77\nremoved_name = 42\n[events.MissingEvent]\nmode = 'off'\n").unwrap();
    let mixed = sc.doctor(&[]);
    mixed.has("warn", &["Skipped owner override", "daemon.removed_name"]);
    mixed.has("warn", &["Skipped owner override", "MissingEvent"]);
    mixed.lacks("ignored, the plugin defaults apply");
}

#[test]
fn cf_08_defaults_cannot_load_at_all_hands_over_to_the_thin_clients_builtin_doctor() {
    let mut sc = Sc::new();
    sc.own_plugin();
    // the installed thin client is what the engine hands over to
    let client = sc.home.join(ah_engine::bootstrap::CLIENT_REL);
    fs::create_dir_all(client.parent().unwrap()).unwrap();
    fs::copy(crate::common::launcher_bin(), &client).unwrap();
    fs::remove_dir_all(sc.plugin.join("engine/defaults.pristine")).unwrap();
    fs::write(sc.plugin.join("engine/defaults/index.toml"), "[[[ garbage").unwrap();
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin);
    sc.env(&mut c);
    let d = sc.finish(c);
    assert_eq!(d.code, 1, "{}\n{}", d.text, d.err);
    assert!(d.err.contains("defaults unavailable"), "the engine says why on stderr: {}", d.err);
    // the thin client's built-in diagnosis answered (it needs neither the engine nor its defaults)
    d.has("bad", &["no working engine"]);
    assert!(d.text.contains("Hooks wiring"), "{}", d.text);
    assert!(d.text.contains("anti-hall doctor v"), "{}", d.text);
    assert!(!sc.state().join("defaults.error").exists(), "the doctor wrote nothing");
    // with no plugin root at all there is nobody to hand over to: a plain failure
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check");
    sc.env(&mut c);
    c.env("AH_ENGINE_PLUGIN_ROOT", sc.root.join("nowhere"));
    let d = sc.finish(c);
    assert_eq!(d.code, 70);
    assert!(d.err.contains("defaults unavailable"));
}

// ---- PL: the plugin registry ---------------------------------------------------------------------------------------------------

fn registry(sc: &Sc, entries: &[(&str, &Path, &str)]) {
    let plugins: Vec<String> =
        entries.iter().map(|(k, p, v)| format!("\"{k}\":[{{\"scope\":\"user\",\"installPath\":\"{}\",\"version\":\"{v}\"}}]", p.display())).collect();
    sc.put(".claude/plugins/installed_plugins.json", format!("{{\"version\":2,\"plugins\":{{{}}}}}", plugins.join(",")).as_bytes());
}

fn enabled(sc: &Sc, flags: &[(&str, bool)]) {
    let m: Vec<String> = flags.iter().map(|(k, v)| format!("\"{k}\":{v}")).collect();
    sc.put(".claude/settings.json", format!("{{\"enabledPlugins\":{{{}}}}}", m.join(",")).as_bytes());
}

fn plugin_version(sc: &Sc) -> String {
    let t = fs::read_to_string(sc.plugin.join(".claude-plugin/plugin.json")).unwrap();
    t.split("\"version\"").nth(1).unwrap().split('"').nth(1).unwrap().to_string()
}

#[test]
fn pl_08_registered_and_enabled() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let (p, v) = (sc.plugin.clone(), plugin_version(&sc));
    registry(&sc, &[("anti-hall@anti-hall", &p, &v)]);
    enabled(&sc, &[("anti-hall@anti-hall", true)]);
    sc.doctor(&[]).has("ok", &["plugin anti-hall@anti-hall", "is registered and enabled"]);
}

#[test]
fn pl_02_no_registry_is_info_and_an_empty_one_is_a_warning() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.doctor(&[]).has("info", &["no plugin registry at", "plugin enablement was not checked"]);
    registry(&sc, &[("other@market", Path::new("/x"), "1.0.0")]);
    sc.doctor(&[]).has("warn", &["no anti-hall plugin is registered in", "/plugin install anti-hall@anti-hall"]);
}

#[test]
fn pl_03_installed_but_disabled() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let (p, v) = (sc.plugin.clone(), plugin_version(&sc));
    registry(&sc, &[("anti-hall@anti-hall", &p, &v)]);
    enabled(&sc, &[("anti-hall@anti-hall", false)]);
    let d = sc.doctor(&[]);
    d.has("bad", &["anti-hall (anti-hall@anti-hall) is installed but disabled", "/plugin enable anti-hall@anti-hall"]);
    assert_eq!(d.code, 1);
}

#[test]
fn pl_04_05_two_enabled_and_an_old_node_build() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let old = sc.root.join("old-plugin");
    fs::create_dir_all(old.join("hooks")).unwrap();
    fs::write(
        old.join("hooks/hooks.json"),
        r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"node ${CLAUDE_PLUGIN_ROOT}/hooks/git-guard.js"}]}]}}"#,
    )
    .unwrap();
    let (p, v) = (sc.plugin.clone(), plugin_version(&sc));
    registry(&sc, &[("anti-hall@anti-hall", &p, &v), ("anti-hall@legacy", &old, "0.120.0")]);
    enabled(&sc, &[("anti-hall@anti-hall", true), ("anti-hall@legacy", true)]);
    let d = sc.doctor(&[]);
    d.has("bad", &["2 anti-hall plugins are enabled", "anti-hall@anti-hall", "anti-hall@legacy", "every hook runs twice"]);
    d.has("bad", &["enabled plugin anti-hall@legacy (v0.120.0) still wires Node hooks directly"]);
    assert_eq!(d.code, 1);
    // one of them disabled: no double
    enabled(&sc, &[("anti-hall@anti-hall", true), ("anti-hall@legacy", false)]);
    sc.doctor(&[]).lacks("every hook runs twice");
}

#[test]
fn pl_04_one_key_with_two_install_records_is_one_plugin() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let (p, v) = (sc.plugin.clone(), plugin_version(&sc));
    let record = |scope: &str| format!("{{\"scope\":\"{scope}\",\"installPath\":\"{}\",\"version\":\"{v}\"}}", p.display());
    let reg = format!("{{\"version\":2,\"plugins\":{{\"anti-hall@anti-hall\":[{},{}]}}}}", record("user"), record("project"));
    sc.put(".claude/plugins/installed_plugins.json", reg.as_bytes());
    enabled(&sc, &[("anti-hall@anti-hall", true)]);
    sc.doctor(&[]).lacks("every hook runs twice");
}

#[test]
fn pl_07_the_registered_install_path_is_gone() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let gone = sc.root.join("cache/anti-hall/9.9.9");
    registry(&sc, &[("anti-hall@anti-hall", &gone, "9.9.9")]);
    enabled(&sc, &[("anti-hall@anti-hall", true)]);
    let d = sc.doctor(&[]);
    d.has("bad", &["anti-hall@anti-hall is registered at", "9.9.9", "which does not exist (moved or pruned)", "claude plugin update"]);
    assert_eq!(d.code, 1);
}

#[test]
fn pl_06_registry_and_session_versions_differ() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let p = sc.plugin.clone();
    registry(&sc, &[("anti-hall@anti-hall", &p, "999.0.0")]);
    enabled(&sc, &[("anti-hall@anti-hall", true)]);
    sc.doctor(&[]).has("warn", &["the plugin registry says 999.0.0", "/reload-plugins"]);
    registry(&sc, &[("anti-hall@anti-hall", &p, "0.0.1")]);
    sc.doctor(&[]).has("warn", &["the plugin registry still says 0.0.1", "claude plugin update"]);
}

#[test]
fn pl_09_registry_or_settings_not_json() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    sc.put(".claude/plugins/installed_plugins.json", b"{ nope");
    sc.put(".claude/settings.json", b"also nope");
    let d = sc.doctor(&[]);
    d.has("warn", &["installed_plugins.json is not valid JSON"]);
    d.has("warn", &["settings.json is not valid JSON"]);
    assert_eq!(d.code, 0);
}

// ---- HK: the thin hooks files --------------------------------------------------------------------------------------------------

#[test]
fn hk_01_hooks_json_not_the_thin_form() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.doctor(&[]).has("ok", &["hooks/hooks.json is the thin form"]);
    let f = sc.plugin.join("hooks/hooks.json");
    let text = fs::read_to_string(&f).unwrap().replace("hooks/install.sh\\\" PreToolUse", "hooks/git-guard.js\\\" PreToolUse");
    fs::write(&f, text).unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["hooks/hooks.json is not the thin form: 1 event(s) differ", "PreToolUse", "ah-engine gen-hooks --host claude"]);
    assert_eq!(d.code, 1);
    let shell = sc.shell();
    shell.has("bad", &["hooks/hooks.json is not the thin form", "ah-engine gen-hooks --host claude"]);
    // the codex file is checked too
    let c = sc.plugin.join("codex/hooks/hooks.json");
    fs::write(&c, "{\"hooks\":{}}").unwrap();
    sc.doctor(&[]).has("bad", &["codex/hooks/hooks.json is not the thin form"]);
}

#[test]
fn hk_02_03_hooks_json_missing_or_broken_and_installer_missing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::write(sc.plugin.join("hooks/hooks.json"), "{ nope").unwrap();
    sc.doctor(&[]).has("bad", &["hooks.json"]);
    fs::remove_file(sc.plugin.join("hooks/hooks.json")).unwrap();
    sc.doctor(&[]).has("bad", &["hooks/hooks.json is missing", "reinstall the plugin"]);
    fs::remove_file(sc.plugin.join("hooks/install.sh")).unwrap();
    sc.doctor(&[]).has("bad", &["install.sh is missing; the hook commands cannot install the thin client"]);
}

// ---- ND / EV: Node, tools, HOME, PATH -------------------------------------------------------------------------------------------

#[test]
fn nd_node_is_never_probed_and_no_engine_is_the_failure() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.programs(&[], &["node"]);
    let d = sc.doctor(&[]);
    d.has("bad", &["no working engine: the anti-hall hooks do not run"]);
    d.lacks("Node is not needed");
    assert_eq!(d.code, 1);
    // the engine works: no node is no finding at all
    sc.stub_engine("0.1.0");
    let d = sc.doctor(&[]);
    d.lacks("no working engine");
    d.lacks("node is not on PATH");
    assert_eq!(d.code, 0);
    let shell = sc.shell();
    shell.lacks("no working engine");
    shell.lacks("node is not on PATH");
}

#[test]
fn nd_an_engine_on_path_is_a_working_engine_when_the_home_install_is_not_executable() {
    // the hook wrapper runs ah-engine from PATH when the home install is not executable (the thin client): both doctors count it
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.programs(&[("ah-engine", "[ \"$1\" = version ] && echo 0.1.0\nexit 0")], &[]);
    let d = sc.doctor(&[]);
    d.lacks("no working engine");
    d.has("info", &["the hooks run ah-engine from PATH (", "bin/ah-engine) because the home install is not executable"]);
    let shell = sc.shell();
    shell.lacks("no working engine");
    shell.has("info", &["the hooks run ah-engine from PATH (", "bin/ah-engine) because the home install is not executable"]);
    // an executable home install that does not run is what the wrapper runs: the PATH engine is never tried
    sc.install_bin(b"#!/bin/sh\nexit 3\n", 0o755);
    let d = sc.doctor(&[]);
    d.lacks("from PATH");
    d.has("bad", &["no working engine: the anti-hall hooks do not run"]);
}

#[test]
fn nd_the_doctor_never_starts_node() {
    // a node on PATH that records the first argument of every start: the engine doctor's OWN use of Node (a version probe, a Node
    // twin of a check, a hook script, the statusline render, the DevSwarm hook tests) must never happen. The one start allowed is
    // the api-guard canary rows (`needs = "node"`), where api-guard itself runs `node -e <module probe>` to judge a fabricated
    // API: that is the guard under test using the interpreter, not the doctor requiring Node
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    let log = sc.root.join("node-starts.log");
    sc.programs(&[("node", &format!("echo \"$1\" >> '{}'\necho v22.3.0", log.display()))], &[]);
    let d = sc.doctor(&[]);
    let starts = fs::read_to_string(&log).unwrap_or_default();
    let own: Vec<&str> = starts.lines().filter(|a| *a != "-e").collect();
    assert!(own.is_empty(), "the doctor itself started node (only api-guard's `node -e` module probe is allowed): {own:?}\n{}", d.text);
    d.lacks("Node v22");
}

#[test]
fn lg_logs_flag_lists_the_recent_warn_and_error_entries() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let logs = sc.root.join("central-logs");
    fs::create_dir_all(&logs).unwrap();
    let run = |sc: &Sc| {
        let mut c = crate::common::engine_command(BIN);
        c.arg("doctor").arg("--check").arg("--logs").arg("--plugin-root").arg(&sc.plugin);
        sc.env(&mut c);
        c.env("ANTI_HALL_LOG_DIR", &logs);
        sc.finish(c)
    };
    let d = run(&sc);
    d.has("info", &["no warn/error entries in the central anti-hall log", &logs.display().to_string()]);
    d.lacks("--logs is not handled");
    let mut body = String::from("{\"ts\":\"t0\",\"level\":\"info\",\"component\":\"x\",\"op\":\"y\",\"msg\":\"quiet\"}\n{torn\n");
    for i in 0..12 {
        body.push_str(&format!("{{\"ts\":\"t{i}\",\"level\":\"warn\",\"component\":\"ingest\",\"op\":\"tick\",\"msg\":\"m{i}\\nsecond\"}}\n"));
    }
    body.push_str("{\"ts\":\"tz\",\"level\":\"error\",\"component\":\"cli\",\"op\":\"send\",\"repoKey\":\"r1\",\"err\":{\"message\":\"boom\"}}\n");
    fs::write(logs.join("devswarm.jsonl"), body).unwrap();
    let d = run(&sc);
    d.has("warn", &["13 warn/error entries in the central anti-hall log across 2 component(s) — cli:1, ingest:12"]);
    d.has("info", &["showing the most recent 10 of 13"]);
    d.has("warn", &["[t11] warn ingest/tick: m11"]);
    d.has("warn", &["[tz] error cli/send repoKey=r1: boom"]);
    d.lacks("quiet");
    d.lacks("[t2] warn");
    d.lacks("second");
    // report-only: the entries are warnings, not failures
    assert_eq!(d.code, run(&sc).code);
}

#[test]
fn ev_01_02_03_home_unset_relative_or_not_a_directory() {
    let mut sc = Sc::new();
    sc.own_plugin();
    // unset
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin).env_clear().env("PATH", &sc.path).current_dir(&sc.cwd);
    let d = sc.finish(c);
    d.has("bad", &["HOME is not set; the engine cannot find its state", "export HOME="]);
    assert_eq!(d.code, 1);
    let mut s = builtin_doctor(&sc.plugin);
    s.env_clear().env("PATH", &sc.path).current_dir(&sc.cwd);
    sc.finish(s).has("bad", &["HOME is not set; the engine cannot find its state"]);
    // relative
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin).env_clear().env("PATH", &sc.path).env("HOME", "rel/home").current_dir(&sc.cwd);
    let d = sc.finish(c);
    d.has("bad", &["HOME is \"rel/home\", a relative path"]);
    let mut s = builtin_doctor(&sc.plugin);
    s.env_clear().env("PATH", &sc.path).env("HOME", "rel/home").current_dir(&sc.cwd);
    sc.finish(s).has("bad", &["HOME is \"rel/home\", a relative path"]);
    // not a directory
    let missing = sc.root.join("no-such-home");
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin).env_clear().env("PATH", &sc.path).env("HOME", &missing).current_dir(&sc.cwd);
    sc.finish(c).has("bad", &["is not a directory"]);
}

#[test]
fn ev_05_06_07_git_and_gh() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.programs(&[], &["git", "gh"]);
    let d = sc.doctor(&[]);
    d.has("warn", &["git is not on PATH; git-aware guards and project detection are off"]);
    d.has("info", &["gh is not on PATH; only the optional PR/CI helpers need it"]);
    sc.shell().has("warn", &["git is not on PATH; git-aware guards and project detection are off"]);
    // the macOS shim with no developer tools: present but failing
    sc.programs(&[("git", "echo 'xcode-select: note: no developer tools were found' >&2; exit 1")], &["gh"]);
    let d = sc.doctor(&[]);
    d.has("warn", &["git is on PATH but does not run (exit 1 xcode-select: note: no developer tools were found)", "xcode-select --install"]);
    sc.shell().has("warn", &["git is on PATH but does not run (exit 1 xcode-select: note: no developer tools were found)"]);
}

#[test]
fn ev_08_path_oddities() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let run = |path: &str| {
        let mut c = crate::common::engine_command(BIN);
        c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin);
        sc.env(&mut c);
        c.env("PATH", path);
        sc.finish(c)
    };
    let sys = sc.path.clone();
    run("").has("bad", &["PATH is empty; no tool can be found"]);
    run(&format!("{sys}:.")).has("warn", &["PATH has . entry, resolved against the current directory"]);
    run(&format!("{sys}::/tmp")).has("warn", &["PATH has an empty entry"]);
    run("/nonexistent").has("warn", &["PATH lacks /usr/bin, /bin"]);
    // the shell doctor says the same
    let mut s = builtin_doctor(&sc.plugin);
    sc.env(&mut s);
    s.env("PATH", format!("{sys}:."));
    sc.finish(s).has("warn", &["PATH has . entry, resolved against the current directory"]);
}

#[test]
fn ev_10_required_tools_missing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.programs(&[], &["awk", "od"]);
    let d = sc.doctor(&[]);
    d.has("warn", &["required tool(s) missing from PATH: awk, od", "install coreutils/procps"]);
    sc.shell().has("warn", &["required tool(s) missing from PATH: awk, od"]);
}

#[test]
fn ev_11_userland_flavour_is_reported() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.doctor(&[]).has("info", &["userland:", "stat"]);
}

// ---- LG: logs and telemetry ----------------------------------------------------------------------------------------------------

#[test]
fn lg_logs_huge_corrupt_and_quarantined_spool() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let st = sc.state();
    fs::create_dir_all(&st).unwrap();
    fs::set_permissions(&st, fs::Permissions::from_mode(0o700)).unwrap();
    sc.doctor(&[]).has("ok", &["event log and telemetry inbox look healthy"]);
    // a log far over its cap (sparse) and with garbage lines
    let log = st.join("ah-engine.log");
    let mut f = fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&log).unwrap();
    f.write_all(format!("{}\tstart\t-\tv0.1.0 pid 1 mem_limit 0\nthis is not an event line\n", now_ms()).as_bytes()).unwrap();
    f.set_len(512 * 1024 * 1024).unwrap();
    drop(f);
    let d = sc.doctor(&[]);
    d.has("warn", &["ah-engine.log is 512 MB", "the engine's trim is not running", "ah-engine maintain"]);
    // the inbox
    fs::remove_file(&log).unwrap();
    fs::write(st.join("telemetry-inbox.jsonl"), "{\"ok\":1}\nnot json\n{broken\n").unwrap();
    sc.doctor(&[]).has("warn", &["2 of the last 3 lines of", "telemetry-inbox.jsonl are not JSON"]);
    fs::write(st.join("ah-engine.log"), "garbage line one\nmore garbage\n").unwrap();
    sc.doctor(&[]).has("warn", &["2 of the last 2 lines of", "are not event lines"]);
    // quarantined spool files
    let q = st.join("spool.quarantine");
    fs::create_dir_all(&q).unwrap();
    fs::write(q.join("a.bad"), "x").unwrap();
    ah_engine::init();
    let name = ah_engine::defaults::init().ok().map(|()| ah_engine::defaults::text("files.spool_quarantine")).unwrap_or("spool.quarantine");
    let q2 = st.join(name);
    fs::create_dir_all(&q2).unwrap();
    fs::write(q2.join("b.bad"), "x").unwrap();
    sc.doctor(&[]).has("warn", &["spool file(s) were quarantined in"]);
}

// ---- SH: the Node witness kit --------------------------------------------------------------------------------------------------

#[test]
fn sh_witness_flags_a_live_hook_running_from_another_plugin_root() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let mine = sc.plugin.display().to_string();
    sc.put(
        ".codex/hooks.json",
        format!("{{\"hooks\":{{\"Stop\":[{{\"hooks\":[{{\"type\":\"command\",\"command\":\"sh \\\"{mine}/hooks/install.sh\\\" Stop\"}}]}}]}}}}").as_bytes(),
    );
    let d = sc.doctor(&[]);
    d.lacks("runs hooks from");
    sc.put(".codex/hooks.json", b"{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"sh '/old plugin/dir/hooks/install.sh' Stop\"}]}]}}");
    sc.doctor(&[]).has("warn", &["runs hooks from", "/old plugin/dir", "Fix:"]);
}

#[test]
fn sh_witness_absent_present_and_every_way_it_goes_wrong() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.doctor(&[]).has("info", &["Node witness not installed (optional)"]);
    let kit = sc.home.join(".anti-hall/ah-node-shadow");
    fs::create_dir_all(&kit).unwrap();
    fs::write(kit.join("node-shadow.sh"), "#!/bin/sh\n").unwrap();
    // no skip list: the worker runs nothing
    sc.doctor(&[]).has("warn", &["has no node-shadow.skip; the witness runs nothing", "node-shadow.sh --install"]);
    fs::write(kit.join("node-shadow.skip"), "# skip\n").unwrap();
    fs::write(kit.join("root"), sc.plugin.display().to_string()).unwrap();
    sc.doctor(&[]).has("ok", &["Node witness installed"]);
    // its root is gone
    fs::write(kit.join("root"), sc.root.join("gone").display().to_string()).unwrap();
    sc.doctor(&[]).has("warn", &["the witness root", "does not exist"]);
    fs::write(kit.join("root"), sc.plugin.display().to_string()).unwrap();
    // a registered hook whose script is gone
    let script = kit.join("node-shadow.sh");
    sc.put(
        ".claude/settings.json",
        format!("{{\"hooks\":{{\"PreToolUse\":[{{\"hooks\":[{{\"type\":\"command\",\"command\":\"sh {} PreToolUse\"}}]}}]}}}}", script.display()).as_bytes(),
    );
    sc.doctor(&[]).has("ok", &["Node witness installed (1 hook entries"]);
    fs::remove_file(&script).unwrap();
    sc.doctor(&[]).has("warn", &["settings.json runs sh", "which does not exist", "node-shadow.sh --install"]);
    fs::write(&script, "#!/bin/sh\n").unwrap();
    // a huge log, and a registered witness whose log went quiet
    let log = kit.join("node-shadow.ndjson");
    let f = fs::OpenOptions::new().create(true).write(true).truncate(true).open(&log).unwrap();
    f.set_len(300 * 1024 * 1024).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(20 * 86400)).unwrap();
    drop(f);
    let d = sc.doctor(&[]);
    d.has("warn", &["node-shadow.ndjson is 300 MB", "rotate it"]);
    d.has("warn", &["the witness log has not changed for 20 days"]);
}

// ---- the report's shape and the repair gate ----------------------------------------------------------------------------------------

#[test]
fn a_read_only_run_writes_no_install_state_and_repair_without_a_cause_does_nothing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    sc.marker("0.1.0");
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o700)).unwrap();
    let before = fs::read(sc.bin()).unwrap();
    let d = sc.doctor(&[]);
    assert_eq!(fs::read(sc.bin()).unwrap(), before);
    assert!(d.text.contains("Engine install") && d.text.contains("State directory") && d.text.contains("Configuration"), "{}", d.text);
    let r = sc.doctor_raw(&["--repair"]);
    for id in ["engine-binary-exec", "engine-binary-quarantine", "state-dir-create", "state-dir-private", "config-heal"] {
        assert!(!r.text.contains(id), "nothing to repair, yet {id} ran:\n{}", r.text);
    }
}

#[test]
fn json_output_carries_the_new_sections() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let d = sc.doctor(&["--json"]);
    let v: serde_json::Value = serde_json::from_str(d.text.trim()).unwrap();
    let titles: Vec<&str> = v["sections"].as_array().unwrap().iter().filter_map(|s| s["title"].as_str()).collect();
    for want in [
        "Engine install",
        "State directory",
        "Configuration",
        "Plugin registration",
        "Hooks wiring (thin form)",
        "Toolchain and environment",
        "Logs and telemetry",
        "Node witness",
    ] {
        assert!(titles.contains(&want), "{want} in {titles:?}");
    }
}

// ---- the optional `claude doctor` sub-check ---------------------------------------------------------------------------------------

#[test]
fn claude_doctor_missing_clean_problems_unsupported_and_hung() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0"); // Node is no fallback: without a working engine the doctor fails
    sc.doctor(&[]).has("info", &["the claude CLI is not on PATH", "skipped"]);
    let script = |body: &str| format!("if [ \"$1\" = --version ]; then echo '9.9.9 (Claude Code)'; exit 0; fi\n{body}");
    sc.programs(&[("claude", &script("echo 'Claude Code doctor'; echo; echo 'No installation issues found.'"))], &[]);
    sc.doctor(&[]).has("ok", &["claude doctor (Claude Code 9.9.9 (Claude Code)): no installation issues found"]);
    sc.programs(&[("claude", &script("echo 'Claude Code doctor'; echo 'Warning: settings.json has an invalid hook'; echo 'Path: /x'"))], &[]);
    let d = sc.doctor(&[]);
    d.has("warn", &["claude doctor: Warning: settings.json has an invalid hook"]);
    d.lacks("Path: /x");
    assert_eq!(d.code, 0, "its findings are warnings here, ours decide the exit");
    // a version without the subcommand: skipped, and remembered per version
    fs::create_dir_all(sc.state()).unwrap();
    fs::set_permissions(sc.state(), fs::Permissions::from_mode(0o700)).unwrap();
    sc.programs(&[("claude", &script("echo 'error: unknown command doctor' >&2; exit 1"))], &[]);
    sc.doctor(&[]).has("info", &["has no usable `claude doctor`; skipped"]);
    assert!(fs::read_to_string(sc.state().join("claude-doctor.version")).unwrap().contains("no"));
    // the cached verdict spares the second probe: even a claude that would now succeed is not run for the same version
    sc.programs(&[("claude", &script("echo 'Claude Code doctor'; echo 'Warning: x'"))], &[]);
    sc.doctor(&[]).has("info", &["has no usable `claude doctor`; skipped"]);
    // a hang is cut off
    fs::remove_file(sc.state().join("claude-doctor.version")).unwrap();
    let toml = sc.plugin.join("engine/defaults/doctor.toml");
    fs::write(&toml, fs::read_to_string(&toml).unwrap().replace("value = 20000", "value = 300")).unwrap();
    fs::write(sc.plugin.join("engine/defaults.pristine/doctor.toml"), fs::read_to_string(&toml).unwrap()).unwrap();
    sc.programs(&[("claude", &script("exec sleep 30"))], &[]);
    sc.doctor(&[]).has("info", &["did not finish in time; skipped"]);
}

// ---- regressions -----------------------------------------------------------------------------------------------------------------

#[test]
fn the_plugin_root_flag_wins_over_the_environment() {
    // the environment names a plugin whose pristine copy is missing and whose limits.toml is broken; the flag names a healthy one
    let mut broken = Sc::new();
    broken.own_plugin();
    fs::write(broken.plugin.join("engine/defaults/limits.toml"), "[[[ nope").unwrap();
    let mut good = Sc::new();
    good.own_plugin();
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&good.plugin);
    good.env(&mut c);
    c.env("AH_ENGINE_PLUGIN_ROOT", &broken.plugin);
    let d = good.finish(c);
    d.lacks("limits.toml:");
    d.has("ok", &["configuration:", "settings read from the plugin's defaults"]);
    // and the other way round: the flag at the broken plugin is what is read, whatever the variable says
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&broken.plugin);
    good.env(&mut c);
    let d = good.finish(c);
    d.has("warn", &["limits.toml", "using the pristine copy instead"]);
}

#[test]
fn doctor_check_leaves_the_state_directory_alone() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let d = sc.doctor(&[]);
    assert_eq!(d.code, 1, "no installed engine (a stub would create the state directory): the one failure is no working engine\n{}", d.text);
    assert!(!sc.home.join(".anti-hall").exists(), "a check created {}", sc.home.join(".anti-hall").display());
    // the repair, which does write, still may
    sc.doctor_raw(&["--repair"]);
    assert!(sc.state().exists());
}

#[test]
fn ds_the_hook_tests_must_pass_and_no_syntax_check_starts_node() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    sc.programs(&[], &[]);
    // the hooks the self-tests run need the companion libraries and the scripts beside them: the staged Node tree has them
    // the engine doctor starts no Node, so it does not syntax-check the supervisor scripts
    let live = sc.plugin.join("../anti-hall-node/companion/lib/liveness.js");
    fs::write(&live, "function (((\n").unwrap();
    let d = sc.doctor(&[]);
    d.lacks("DevSwarm liveness supervisor");
    assert_eq!(d.code, 0);
    // an installed supervisor (a launchd agent or a systemd timer file) makes the section appear
    let unit = if host_os() == "macos" {
        "Library/LaunchAgents/com.anti-hall.devswarm-supervisor.plist"
    } else {
        ".config/systemd/user/anti-hall-devswarm-supervisor.timer"
    };
    sc.put(unit, b"x");
    let d = sc.doctor(&[]);
    d.has("ok", &["supervisor companion INSTALLED (", "background sweep)"]);
    assert_eq!(d.code, 0);
}

// ---- UN: the units heal inside the repair --------------------------------------------------------------------------------------

/// The unit files the heal wrote under a scratch home (launchd plists or systemd user units).
fn unit_files(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for dir in ["Library/LaunchAgents", ".config/systemd/user"] {
        if let Ok(rd) = fs::read_dir(home.join(dir)) {
            found.extend(rd.flatten().map(|e| e.path()));
        }
    }
    found.sort();
    found
}

#[test]
fn un_01_the_repair_heals_the_units_once_never_in_a_check_and_obeys_the_switch() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.0.0");
    // a check and a dry run write nothing
    assert!(!sc.doctor(&[]).text.contains("units-heal"));
    let dry = sc.doctor_raw(&["--dry-run"]);
    assert!(dry.text.contains("units-heal"), "{}", dry.text);
    assert!(unit_files(&sc.home).is_empty(), "a dry run wrote units");
    // the switch off: the repair leaves the units alone
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--plugin-root").arg(&sc.plugin).arg("--repair");
    sc.env(&mut c);
    c.env("ANTIHALL_UNITS_HEAL", "off");
    let off = sc.finish(c);
    assert!(!off.text.contains("units-heal") && unit_files(&sc.home).is_empty(), "{}", off.text);
    // the repair writes the engine unit and says so
    let first = sc.doctor_raw(&["--repair"]);
    first.has("ok", &["units-heal"]);
    let written = unit_files(&sc.home);
    assert!(!written.is_empty(), "the repair wrote no unit: {}", first.text);
    let bytes: Vec<Vec<u8>> = written.iter().map(|p| fs::read(p).unwrap()).collect();
    // a second repair changes nothing and reports nothing
    let again = sc.doctor_raw(&["--repair"]);
    assert!(!again.text.contains("units-heal"), "not idempotent: {}", again.text);
    assert_eq!(unit_files(&sc.home), written);
    assert_eq!(written.iter().map(|p| fs::read(p).unwrap()).collect::<Vec<_>>(), bytes);
}

// ---- STO: legacy DevSwarm stores (journal backend, split store) -----------------------------------------------------------------

#[test]
fn sto_01_journal_and_split_stores_are_reported_as_unsupported_legacy() {
    let sc = Sc::new();
    let stores = sc.home.join(".anti-hall/devswarm/store");
    // a pure journal store (pinned), a journal store found by its segments, a split store, a healthy sqlite store, an empty journal dir
    for (hash, marker, db, seg) in [
        ("aaaa1111", Some("journal"), false, true),
        ("bbbb2222", None, false, true),
        ("cccc3333", Some("sqlite"), true, true),
        ("dddd4444", Some("sqlite"), true, false),
        ("eeee5555", None, false, false),
    ] {
        let d = stores.join(hash);
        fs::create_dir_all(d.join("journal")).unwrap();
        if let Some(m) = marker {
            fs::write(d.join("BACKEND"), m).unwrap();
        }
        if db {
            fs::write(d.join("devswarm.db"), b"x").unwrap();
        }
        if seg {
            fs::write(d.join("journal/messages.ndjson"), b"{}\n").unwrap();
        }
        fs::write(d.join("journal/.lock"), b"").unwrap();
    }
    let r = sc.doctor(&[]);
    r.has("warn", &["2 DevSwarm store(s) use the legacy journal backend", "aaaa1111, bbbb2222", "No anti-hall command converts a journal store to SQLite"]);
    r.has("warn", &["1 DevSwarm store(s) are split", "cccc3333", "merge-split-backend-stores", "folds the journal side into SQLite"]);
    r.lacks("dddd4444");
    r.lacks("eeee5555");
    // read-only: nothing moved or written
    assert!(stores.join("aaaa1111/journal/messages.ndjson").exists() && stores.join("cccc3333/devswarm.db").exists());
    // the report is switchable off
    let mut c = crate::common::engine_command(BIN);
    c.arg("doctor").arg("--check").arg("--plugin-root").arg(&sc.plugin);
    sc.env(&mut c);
    // the key has no env override: the owner's settings.json switches it off
    sc.put(".anti-hall/settings.json", br#"{"doctor":{"legacy_stores_report":0}}"#);
    let off = sc.finish(c);
    off.lacks("legacy journal backend");
}

// ---- FW-3: an upgrade from the Node era ------------------------------------------------------------------------------------------

#[test]
fn fw3_no_statusline_is_info_and_nothing_points_into_the_unpublished_node_tree() {
    let mut sc = Sc::new();
    sc.own_plugin();
    // the published layout has no Node tree beside the plugin
    fs::remove_dir_all(sc.root.join("anti-hall-node")).ok();
    let d = sc.doctor(&[]);
    d.lacks("dispatcher missing");
    d.lacks("statusline-rich");
    d.has("info", &["no anti-hall statusLine is configured"]);
}

#[test]
fn fw3_the_retired_node_statusline_is_named_with_the_command_that_clears_it() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.put(".claude/settings.json", br#"{"statusLine":{"type":"command","command":"node \"/x/plugins/anti-hall/statusline/statusline.js\""}}"#);
    let d = sc.doctor(&[]);
    d.has("warn", &["retired Node form", "status line is blank", "uninstall-statusline"]);
    d.lacks("dispatcher missing");
}

#[test]
fn fw3_codex_hooks_that_still_run_node_era_scripts_are_named_not_called_absent() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let node = |p: &str| format!("node \\\"{p}\\\"");
    let file = format!(
        "{{\"hooks\":{{\"Stop\":[{{\"hooks\":[{{\"type\":\"command\",\"command\":\"{}\"}}]}}],\"PreToolUse\":[{{\"hooks\":[{{\"type\":\"command\",\"command\":\"{}\"}}]}}]}}}}",
        node("/h/.claude/plugins/cache/anti-hall/anti-hall/0.203.3/hooks/stop-guard.js"),
        node("/repo/plugins/anti-hall/hooks/git-guard.js"),
    );
    sc.put(".codex/hooks.json", file.as_bytes());
    let d = sc.doctor(&[]);
    d.has("bad", &["still runs 2 Node-era anti-hall hook(s)", "install-codex --global", "stop-guard.js"]);
    d.lacks("no anti-hall hooks found");
    // a hooks file with no anti-hall entries at all keeps the old finding; the thin client entry is not a Node-era entry
    sc.put(".codex/hooks.json", br#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"/usr/bin/true"}]}]}}"#);
    let d = sc.doctor(&[]);
    d.lacks("Node-era anti-hall hook");
    d.has("warn", &["no anti-hall hooks found"]);
}

#[test]
fn codex_project_node_entries_name_the_project_installer() {
    let mut sc = Sc::new();
    sc.own_plugin();
    fs::create_dir_all(sc.cwd.join(".codex")).unwrap();
    let file = br#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"node \"/repo/plugins/anti-hall/hooks/stop-guard.js\""}]}]}}"#;
    fs::write(sc.cwd.join(".codex/hooks.json"), file).unwrap();
    let d = sc.doctor(&[]);
    d.has("bad", &["still runs 1 Node-era anti-hall hook", "ah-engine install-codex", "project root"]);
    d.lacks("install-codex --global");
}

/// T-1180: with current global Codex hooks a project's Node-era entries are to be removed, and only the repair run removes those that
/// are anti-hall's and whose script is missing; a foreign entry, a chained command, a script still on disk and a `$` path stay.
#[test]
fn t1180_repair_removes_only_dead_anti_hall_entries_of_a_project_codex_file() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let hooks_dir = sc.home.join(".claude/plugins/marketplaces/anti-hall/plugins/anti-hall/hooks");
    let (dead, alive) = (hooks_dir.join("gone.js"), hooks_dir.join("kept.js"));
    fs::create_dir_all(&hooks_dir).unwrap();
    fs::write(&alive, "").unwrap();
    sc.put(".claude/plugins/marketplaces/anti-hall/.claude-plugin/marketplace.json", b"{}");
    // the whole old marketplace folder is gone: dead. A version directory with no manifest (half-swapped), a script whose
    // directory's parent is absent (an unmounted volume) and a second line are not.
    fs::create_dir_all(sc.home.join(".codex/plugins/marketplaces")).unwrap();
    let removed = sc.home.join(".codex/plugins/marketplaces/anti-hall/plugins/anti-hall/hooks/gone.js");
    let swapping = sc.home.join(".claude/plugins/cache/mp/anti-hall/1.0.0");
    fs::create_dir_all(&swapping).unwrap();
    let unmounted = sc.home.join("unmounted/volume/plugins/anti-hall/hooks/gone.js");
    let kept = [
        format!("node \"{}\"", swapping.join("hooks/gone.js").display()),
        format!("node \"{}\"", unmounted.display()),
        format!("node \"{}\"\n/usr/bin/true", dead.display()),
        format!("node \"{}\"", alive.display()),
        format!("node \"{}\" && /usr/bin/true", dead.display()),
        "node /x/anti-hall/tools/mine.js".to_string(),
        "node \"$REPO/plugins/anti-hall/hooks/gone.js\"".to_string(),
        "/usr/bin/true".to_string(),
    ];
    let hooks: Vec<serde_json::Value> = [format!("node \"{}\"", dead.display()), format!("node '{}'", removed.display())]
        .into_iter()
        .chain(kept.iter().cloned())
        .map(|c| serde_json::json!({"type": "command", "command": c}))
        .collect();
    let file = sc.cwd.join(".codex/hooks.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text = serde_json::json!({"hooks": {"Stop": [{"hooks": hooks}]}}).to_string();
    fs::write(&file, &text).unwrap();
    // current global hooks: the shipped registration with the hooks feature on
    sc.put(".codex/hooks.json", &fs::read(sc.plugin.join("codex/hooks/hooks.json")).unwrap());
    sc.put(".codex/config.toml", b"[features]\nhooks = true\n");
    let d = sc.doctor(&[]);
    d.has("bad", &["Node-era anti-hall hook", "remove these entries"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), text, "a plain run changes nothing");
    // `doctor` adds --check, which mutates nothing: the repair runs without it
    sc.doctor_raw(&["--repair", "--only", "codex-dead-hooks"]);
    let after: serde_json::Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let left: Vec<&str> = after["hooks"]["Stop"][0]["hooks"].as_array().unwrap().iter().map(|h| h["command"].as_str().unwrap()).collect();
    assert_eq!(left, kept.iter().map(String::as_str).collect::<Vec<_>>());
    let backups = fs::read_dir(file.parent().unwrap()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".bak-")).count();
    assert_eq!(backups, 1, "the old file is kept");
}

/// T-1180: the repair never writes through a link: a symlinked hooks file stays a link with its target unchanged, and is reported.
#[test]
fn t1180_repair_leaves_a_symlinked_project_codex_file_alone() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.put(".claude/plugins/marketplaces/anti-hall/.claude-plugin/marketplace.json", b"{}");
    let dead = sc.home.join(".claude/plugins/marketplaces/anti-hall/plugins/anti-hall/hooks/gone.js");
    let command = format!("node \"{}\"", dead.display());
    let text = serde_json::json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": command}]}]}}).to_string();
    let target = sc.home.join("shared-hooks.json");
    fs::write(&target, &text).unwrap();
    let file = sc.cwd.join(".codex/hooks.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    symlink(&target, &file).unwrap();
    sc.put(".codex/hooks.json", &fs::read(sc.plugin.join("codex/hooks/hooks.json")).unwrap());
    sc.put(".codex/config.toml", b"[features]\nhooks = true\n");
    let d = sc.doctor_raw(&["--repair", "--only", "codex-dead-hooks"]);
    d.has("bad", &["codex-dead-hooks", "symbolic link"]);
    assert!(fs::symlink_metadata(&file).unwrap().file_type().is_symlink(), "the link is still a link");
    assert_eq!(fs::read_to_string(&target).unwrap(), text, "its target is unchanged");
}

#[test]
fn codex_same_hooks_file_is_only_reported_as_global() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let file = fs::read_to_string(sc.plugin.join("codex/hooks/hooks.json")).unwrap();
    sc.put(".codex/hooks.json", file.replace("${PLUGIN_ROOT}", "/global").as_bytes());
    let check = |sc: &Sc| {
        let d = sc.doctor(&[]);
        d.lacks("can run twice");
        d.lacks("Codex config.toml (project)");
        assert_eq!(d.text.matches("Codex config.toml (global)").count(), 1, "{}", d.text);
    };
    let project = sc.cwd.clone();
    sc.cwd = sc.home.clone();
    check(&sc);
    let alias = sc.root.join("home-alias");
    symlink(&sc.home, &alias).unwrap();
    sc.home = alias;
    check(&sc);
    sc.cwd = project;
    fs::create_dir_all(sc.cwd.join(".codex")).unwrap();
    symlink(sc.home.join(".codex/hooks.json"), sc.cwd.join(".codex/hooks.json")).unwrap();
    check(&sc);

    // Sharing the hook file does not make separate feature settings identical.
    sc.put(".codex/config.toml", b"[features]\nhooks = true\n");
    fs::write(sc.cwd.join(".codex/config.toml"), b"[features]\nhooks = false\n").unwrap();
    let d = sc.doctor(&[]);
    d.lacks("can run twice");
    d.has("warn", &["Codex config.toml (project)", "not enabled"]);
    d.has("ok", &["Codex config.toml (global)", "has the hooks feature enabled"]);
    d.lacks("Codex hooks.json (project)");
}

#[test]
fn codex_duplicate_thin_hooks_warn_only_for_shared_registrations() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let file = fs::read_to_string(sc.plugin.join("codex/hooks/hooks.json")).unwrap();
    sc.put(".codex/hooks.json", file.replace("${PLUGIN_ROOT}", "/global").as_bytes());
    fs::create_dir_all(sc.cwd.join(".codex")).unwrap();
    let project = sc.cwd.join(".codex/hooks.json");
    fs::write(&project, file.replace("${PLUGIN_ROOT}", "/project")).unwrap();
    sc.doctor(&[]).has("warn", &["can run twice", "PreToolUse", "SessionStart"]);
    fs::write(&project, br#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo other"}]}]}}"#).unwrap();
    sc.doctor(&[]).lacks("can run twice");
    let direct = |event: &str, matcher: &str| {
        let cmd = format!("\"$HOME/.anti-hall/ah-engine/bin/ah-hook\" {event} --host codex");
        serde_json::json!({"hooks":{(event):[{"matcher":matcher,"hooks":[{"type":"command","command":cmd}]}]}}).to_string()
    };
    sc.put(".codex/hooks.json", direct("PreToolUse", "Bash").as_bytes());
    fs::write(&project, direct("PreToolUse", "Edit")).unwrap();
    sc.doctor(&[]).lacks("can run twice");
    fs::write(&project, direct("PostToolUse", "Bash")).unwrap();
    sc.doctor(&[]).lacks("can run twice");
    fs::write(&project, direct("PreToolUse", "Bash")).unwrap();
    sc.doctor(&[]).has("warn", &["can run twice", "PreToolUse"]);
}

#[test]
fn fw3_the_codex_installer_pattern_covers_both_node_era_command_shapes() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let re = regex::Regex::new(ah_engine::defaults::text("codex_install.hook_group_re")).unwrap();
    // `install-codex.js` run from a repo clone, and from a plugin-cache version directory (the form that was not matched before)
    assert!(re.is_match("node \"/h/.claude/plugins/marketplaces/anti-hall/plugins/anti-hall/hooks/verify-first-full.js\""));
    assert!(re.is_match("node \"/h/.claude/plugins/cache/anti-hall/anti-hall/0.203.3/hooks/verify-first-full.js\""));
    // the thin client and an unrelated hook
    assert!(re.is_match("\"/h/.anti-hall/ah-engine/bin/ah-hook\" Stop --host codex"));
    assert!(!re.is_match("node \"/h/other-tool/hooks/lint.js\""));
}

/// `--only <id>` limits a repair run to one step; an id with nothing pending names the step ids and changes nothing.
#[test]
fn repair_only_an_unknown_step_lists_the_ids_and_runs_no_other_repair() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let d = sc.doctor_raw(&["--dry-run", "--only", "nonesuch"]);
    d.has("info", &["no pending repair step 'nonesuch'", "units-heal", "config-heal", "engine-binary-exec", "nothing was changed"]);
    // no migration row and no sweep ran for it
    assert!(!d.text.contains("skipped ["), "no migration rows with --only\n{}", d.text);
    assert!(!d.text.contains("heal-registry-rows"), "{}", d.text);
}

/// Only a named step runs: on a legacy interval-only unit `--only units-heal` rewrites the unit and nothing else.
#[cfg(target_os = "macos")]
#[test]
fn repair_only_units_heal_rewrites_just_the_unit() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.stub_engine("0.1.0");
    let unit = sc.put("Library/LaunchAgents/com.anti-hall.engine.plist", b"<plist><dict><key>StartInterval</key><integer>300</integer></dict></plist>");
    let d = sc.doctor_raw(&["--dry-run", "--only", "units-heal"]);
    d.has("info", &["units-heal", "would have write"]);
    assert!(!d.text.contains("skipped ["), "no migration rows with --only\n{}", d.text);
    assert!(fs::read_to_string(&unit).unwrap().contains("StartInterval"), "a dry run leaves the unit alone");
}

/// The pristine fallback of the pinned files lags the edited copy on purpose: their extra settings are not reported as unknown, while any
/// other file's still are.
#[test]
fn pinned_pristine_files_do_not_report_unknown_settings() {
    let mut sc = Sc::new();
    sc.own_plugin();
    for (f, key) in [("telemetry.toml", "zz_probe_a"), ("doctor.toml", "zz_probe_b")] {
        let p = sc.plugin.join("engine/defaults").join(f);
        let mut t = fs::read_to_string(&p).unwrap();
        t.push_str(&format!("\n[{key}.extra]\ndoc = \"A setting only the edited copy has.\"\nvalue = 1\n"));
        fs::write(&p, t).unwrap();
    }
    let d = sc.doctor(&[]);
    d.lacks("telemetry.toml: unknown setting");
    d.has("info", &["doctor.toml: unknown setting(s)", "zz_probe_b.extra"]);
}

/// The doctor only advises about the AI credit line: it names the line to add when `~/.claude/settings.json` lacks it, says nothing
/// when it is set, and never edits the file.
#[test]
fn attribution_advice_appears_only_when_the_setting_is_missing_and_never_edits() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let path = sc.put(".claude/settings.json", b"{\"theme\":\"dark\"}");
    sc.doctor(&[]).has("info", &["AI credit line", "\"attribution\": {\"commit\": \"\", \"pr\": \"\"}", "older Claude Code", "never edits your settings"]);
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"theme\":\"dark\"}", "the settings file is untouched");
    // satisfied: the boolean form and the object form with both bylines empty
    for ok in ["{\"attribution\":false}", "{\"attribution\":{\"commit\":\"\",\"pr\":\"\"}}"] {
        fs::write(&path, ok).unwrap();
        sc.doctor(&[]).lacks("AI credit line");
    }
    // still advised: only one of the two bylines is empty, or one is not empty, or the value is true
    for bad in ["{\"attribution\":{\"commit\":\"\"}}", "{\"attribution\":{\"commit\":\"\",\"pr\":\"x\"}}", "{\"attribution\":true}"] {
        fs::write(&path, bad).unwrap();
        sc.doctor(&[]).has("info", &["AI credit line"]);
    }
}

/// A foreign hook that only records events (`doctor.foreign_observers`) is information; a foreign Stop gate that can block still warns.
#[test]
fn foreign_observer_hooks_are_info_and_a_blocking_gate_still_warns() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let hooks = |script: &str| {
        let cmd = format!("node ${{CLAUDE_PLUGIN_ROOT}}/hooks/{script}");
        format!(
            r#"{{"hooks":{{"PreToolUse":[{{"matcher":"*","hooks":[{{"type":"command","command":"{cmd}"}}]}}],"Stop":[{{"hooks":[{{"type":"command","command":"{cmd}"}}]}}]}}}}"#
        )
    };
    let (obs, gate, rival) = (sc.root.join("observer"), sc.root.join("gate"), sc.root.join("rival"));
    for (dir, script) in [(&obs, "emit-event.cjs"), (&gate, "stop-review-gate-hook.mjs"), (&rival, "rival-stop-guard.mjs")] {
        fs::create_dir_all(dir.join("hooks")).unwrap();
        fs::write(dir.join("hooks/hooks.json"), hooks(script)).unwrap();
    }
    let p = sc.plugin.clone();
    let v = plugin_version(&sc);
    registry(&sc, &[("anti-hall@anti-hall", &p, &v), ("claude-session-driver@m", &obs, "1.0.0"), ("codex@m", &gate, "1.0.0"), ("rival@m", &rival, "1.0.0")]);
    enabled(&sc, &[("anti-hall@anti-hall", true), ("claude-session-driver@m", true), ("codex@m", true), ("rival@m", true)]);
    let d = sc.doctor(&[]);
    d.has("info", &["PreToolUse observer", "claude-session-driver", "emit-event.cjs", "never blocks"]);
    d.has("info", &["Stop observer", "claude-session-driver", "emit-event.cjs"]);
    d.has("info", &["Stop gate", "codex", "stop-review-gate-hook.mjs", "only while its own review gate"]);
    d.has("warn", &["foreign Stop hook", "rival", "rival-stop-guard.mjs"]);
    assert!(
        !d.text.lines().any(|l| l.starts_with("  ⚠️ ") && l.contains("foreign Stop hook") && l.contains("stop-review-gate-hook.mjs")),
        "a gate that is off by default is information\n{}",
        d.text
    );
    d.has("warn", &["foreign PreToolUse hook on Bash", "codex", "stop-review-gate-hook.mjs"]);
    assert!(!d.text.lines().any(|l| l.starts_with("  ⚠️ ") && l.contains("emit-event.cjs")), "the observer is never a warning\n{}", d.text);
}

/// A dropped release module is diagnosed while its throwing body is excluded from guard self-tests.
#[test]
fn unlisted_installed_lib_is_reported_and_never_evaluated() {
    let mut sc = Sc::new();
    let plugin = sc.own_plugin().to_path_buf();
    let stray = plugin.join("engine/logic/lib/99-dropped.js");
    fs::write(&stray, "throw new Error('dropped module was loaded');").unwrap();
    let out = sc.doctor(&[]);
    out.has("warn", &["99-dropped.js", "unlisted lib file", "skipped"]);
    out.lacks("dropped module was loaded");
    assert!(stray.is_file(), "doctor preserves the installed file for review");
}

/// Scoped integrity verification stays available to repair an unhealthy, offline machine.
#[test]
fn install_check_loads_guards_while_jev_is_unreachable_and_daemon_is_crashlooping() {
    let sc = Sc::new();
    sc.put(".anti-hall/ah-engine/crashloop.until", (now_ms() + 60_000).to_string().as_bytes());
    let mut command = crate::common::engine_command(BIN);
    command.args(["doctor", "--install-check", "--plugin-root"]).arg(&sc.plugin);
    sc.env(&mut command);
    command
        .env("ANTIHALL_JEV", "1")
        .env("CLAUDE_PLUGIN_OPTION_JEV_VERCEL_API_KEY", "offline-test-key")
        .env("ANTIHALL_JEV_TEST_ENDPOINT", "http://127.0.0.1:1")
        .env("ANTIHALL_JEV_TEST_ENDPOINT_VERCEL", "http://127.0.0.1:1")
        .env("ANTIHALL_JEV_TEST_ENDPOINT_TYPESAFE", "http://127.0.0.1:1");
    let out = sc.finish(command);
    assert_eq!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("ok", &["Release inventory matches"]);
    out.has("ok", &["Loaded shared libraries"]);
    out.has("ok", &["Loaded git"]);
    out.has("ok", &["Loaded command"]);
    out.has("ok", &["Loaded verify-first-orch-codex"]);
    out.lacks("crashloop");
    out.lacks("offline-test-key");
    out.lacks("Jev");
}

/// A scoped check compares against the release's inventory even when an owner edited the lib allowlist.
#[test]
fn install_check_rejects_missing_release_lib_and_extra_live_file() {
    let mut sc = Sc::new();
    sc.own_release();
    let initial = sc.doctor_raw(&["--install-check"]);
    assert_eq!(initial.code, 0, "{}\n{}", initial.text, initial.err);
    let lib = sc.plugin.join("engine/logic/lib/60-guards.js");
    fs::rename(&lib, sc.root.join("saved-lib.js")).unwrap();
    let extra = sc.plugin.join("skills/mine/SKILL.md");
    fs::create_dir_all(extra.parent().unwrap()).unwrap();
    fs::write(&extra, "owner skill").unwrap();
    let out = sc.doctor_raw(&["--install-check"]);
    assert_ne!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("bad", &["Missing release file", "60-guards.js"]);
    out.has("bad", &["listed lib file", "missing", "60-guards.js"]);
    out.has("bad", &["Unshipped live file", "skills/mine/SKILL.md"]);
    let full = sc.doctor(&[]);
    full.has("bad", &["listed lib file", "missing", "60-guards.js"]);
    assert_eq!(fs::read_to_string(extra).unwrap(), "owner skill");
}

#[test]
fn install_check_rejects_a_broken_shared_lib_before_any_guard_runs() {
    let mut sc = Sc::new();
    sc.own_release();
    fs::write(sc.plugin.join("engine/logic/lib/60-guards.js"), "throw new Error('broken install library');").unwrap();
    let out = sc.doctor_raw(&["--install-check"]);
    assert_ne!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("bad", &["Cannot load shared libraries", "broken install library"]);
    out.lacks("Loaded git");
}

#[test]
fn install_check_checks_shipped_lib_even_when_owner_override_loads() {
    let mut sc = Sc::new();
    sc.own_release();
    let lib = sc.plugin.join("engine/logic/lib/60-guards.js");
    sc.put(".anti-hall/logic/lib/60-guards.js", &fs::read(&lib).unwrap());
    fs::write(lib, "throw new Error('masked broken release library');").unwrap();
    let out = sc.doctor_raw(&["--install-check"]);
    assert_ne!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("bad", &["Cannot load shipped libraries", "masked broken release library"]);
    out.has("ok", &["Loaded shared libraries"]);
    out.has("ok", &["Loaded git"]);
}

#[test]
fn install_check_defaults_failure_cannot_be_hidden_by_successful_builtin_diagnostics() {
    let mut sc = Sc::new();
    sc.own_release();
    fs::rename(sc.plugin.join("engine/defaults.pristine"), sc.root.join("saved-pristine")).unwrap();
    fs::write(sc.plugin.join("engine/defaults/index.toml"), "invalid defaults [ [ [").unwrap();
    let client = sc.home.join(ah_engine::bootstrap::CLIENT_REL);
    fs::create_dir_all(client.parent().unwrap()).unwrap();
    fs::write(&client, "#!/bin/sh\necho builtin-diagnostics-ran\nexit 0\n").unwrap();
    fs::set_permissions(client, fs::Permissions::from_mode(0o755)).unwrap();
    let out = sc.doctor_raw(&["--install-check"]);
    assert_eq!(out.code, 70, "{}\n{}", out.text, out.err);
    assert!(out.text.contains("builtin-diagnostics-ran"));
    assert!(out.err.contains("defaults unavailable"));
}

/// A new release library remains active when the owner configured an independent, nonempty library list.
#[test]
fn a_new_release_lib_loads_with_an_explicit_owner_list() {
    let mut sc = Sc::new();
    sc.own_release();
    let relative = "engine/logic/lib/80-new.js";
    fs::write(sc.plugin.join(relative), "var releaseNewMarker = 'new release library loaded';").unwrap();
    let inventory = sc.plugin.join("engine/release-inventory.json");
    let mut paths: Vec<String> = serde_json::from_slice(&fs::read(&inventory).unwrap()).unwrap();
    paths.push(relative.to_string());
    fs::write(inventory, serde_json::to_vec(&paths).unwrap()).unwrap();
    sc.put(".anti-hall/settings.json", br#"{"script":{"owner_lib_files":["owner-extra.js"]}}"#);
    sc.put(".anti-hall/logic/lib/owner-extra.js", b"var ownerFromConfiguredList = 'configured owner library loaded';");
    fs::write(sc.plugin.join("engine/logic/ship-it-guard.js"), "function decide() { return { block: releaseNewMarker + '; ' + ownerFromConfiguredList }; }")
        .unwrap();
    let mut command = crate::common::engine_command(BIN);
    command.args(["check", "ship-it-guard"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    sc.env(&mut command);
    command.env("AH_ENGINE_NOSPAWN", "1");
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Write","session_id":"new-release-lib","cwd":sc.cwd,"tool_input":{"file_path":"example.rs","content":"example"}})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let result = child.wait_with_output().unwrap();
    let output = format!("{}\n{}", String::from_utf8_lossy(&result.stdout), String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.status.code(), Some(2), "{output}");
    assert!(output.contains("new release library loaded; configured owner library loaded"), "{output}");
    let integrity = sc.doctor_raw(&["--install-check"]);
    assert_eq!(integrity.code, 0, "{}\n{}", integrity.text, integrity.err);
}

#[test]
fn missing_configured_owner_lib_is_named_by_both_doctor_modes() {
    let mut sc = Sc::new();
    sc.own_release();
    sc.put(".anti-hall/settings.json", br#"{"script":{"owner_lib_files":["99-missing-owner.js"]}}"#);
    let scoped = sc.doctor_raw(&["--install-check"]);
    assert_eq!(scoped.code, 0, "{}\n{}", scoped.text, scoped.err);
    scoped.has("warn", &["99-missing-owner.js", "missing", "not loaded"]);
    let full = sc.doctor(&[]);
    full.has("warn", &["99-missing-owner.js", "missing", "not loaded"]);
}

#[test]
fn install_check_leaves_state_and_unmigrated_owner_libs_alone() {
    let sc = Sc::new();
    let initial = sc.doctor_raw(&["--install-check"]);
    assert_eq!(initial.code, 0, "{}\n{}", initial.text, initial.err);
    assert!(!sc.home.join(".anti-hall").exists(), "scoped verification created owner state");
    let owner = sc.put(".anti-hall/logic/lib/owner-readonly.js", b"var readonlyModule = true;");
    let before = fs::read(&owner).unwrap();
    let preview = sc.doctor_raw(&["--install-check"]);
    assert_eq!(preview.code, 0, "{}\n{}", preview.text, preview.err);
    assert_eq!(fs::read(owner).unwrap(), before);
    let entries: Vec<_> = fs::read_dir(sc.home.join(".anti-hall")).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(entries, ["logic"], "scoped verification persisted migration or engine state");
}

/// Inventory loss keeps shared libraries available to a real guard call and remains visible in doctor.
#[test]
fn a_missing_release_inventory_still_loads_libraries_and_decides_a_guard() {
    let mut sc = Sc::new();
    sc.own_release();
    let inventory = sc.plugin.join("engine/release-inventory.json");
    fs::remove_file(inventory).unwrap();
    let marker = sc.plugin.join("engine/logic/lib/80-fallback.js");
    fs::write(marker, "var fallbackReleaseMarker = 'release fallback loaded';").unwrap();
    fs::write(sc.plugin.join("engine/logic/ship-it-guard.js"), "function decide() { return { block: fallbackReleaseMarker + '; ' + typeof ahNull }; }")
        .unwrap();
    let mut command = crate::common::engine_command(BIN);
    command.args(["check", "ship-it-guard"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    sc.env(&mut command);
    command.env("AH_ENGINE_NOSPAWN", "1");
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Write","session_id":"inventory-fallback","cwd":sc.cwd,"tool_input":{"file_path":"example.rs","content":"example"}})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let text = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("release fallback loaded; function"), "{text}");
    let mut command = crate::common::engine_command(BIN);
    command.args(["check", "git"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    sc.env(&mut command);
    command.env("AH_ENGINE_NOSPAWN", "1");
    let mut child = command.spawn().unwrap();
    child.stdin.take().unwrap().write_all(
        serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Bash","session_id":"inventory-fallback-git","cwd":sc.cwd,"tool_input":{"command":"git push --force origin main"}})
            .to_string().as_bytes(),
    ).unwrap();
    let output = child.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{error}");
    assert!(error.contains("git safety: a force push was stopped."), "{error}");
    let doctor = sc.doctor(&[]);
    doctor.has("warn", &["Release library inventory unavailable", "loading every shipped library", "without caching"]);
}

#[test]
fn install_check_warns_for_missing_migrated_owner_lib() {
    let mut sc = Sc::new();
    sc.own_release();
    sc.put(".anti-hall/owner-lib-files.json", br#"{"owner_lib_files":["99-missing-migrated.js"]}"#);
    let scoped = sc.doctor_raw(&["--install-check"]);
    assert_eq!(scoped.code, 0, "{}\n{}", scoped.text, scoped.err);
    scoped.has("warn", &["99-missing-migrated.js", "missing", "not loaded"]);
}

#[test]
fn install_check_rejects_a_library_that_throws_only_when_a_guard_calls_it() {
    let mut sc = Sc::new();
    sc.own_release();
    let path = sc.plugin.join("engine/logic/lib/60-guards.js");
    let mut library = fs::read_to_string(&path).unwrap();
    library.push_str("\nfunction installHandlerFailure() { throw new Error('install handler library failed'); }\n");
    fs::write(path, library).unwrap();
    fs::write(sc.plugin.join("engine/logic/git.js"), "function decide() { return installHandlerFailure(); }").unwrap();
    let out = sc.doctor_raw(&["--install-check"]);
    assert_ne!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("ok", &["Loaded shared libraries"]);
    out.has("ok", &["Loaded git"]);
    out.has("bad", &["guard handler probe", "install handler library failed"]);
}

#[test]
fn install_handler_probe_accepts_a_quoted_and_backslash_home() {
    let mut sc = Sc::new();
    sc.own_release();
    sc.home = sc.home.join("quoted\"home\\directory");
    fs::create_dir_all(&sc.home).unwrap();
    let out = sc.doctor_raw(&["--install-check"]);
    assert_eq!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("ok", &["guard handler probe"]);
}

#[test]
fn install_handler_probe_preserves_an_absolute_engine_state_override() {
    let mut sc = Sc::new();
    sc.own_release();
    let state = sc.root.join("absolute-engine-state");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("sentinel"), "owner state").unwrap();
    let mut command = crate::common::engine_command(BIN);
    command.args(["doctor", "--install-check"]);
    sc.env(&mut command);
    command.env("AH_ENGINE_DIR", &state);
    let out = sc.finish(command);
    assert_eq!(out.code, 0, "{}\n{}", out.text, out.err);
    out.has("ok", &["guard handler probe"]);
    assert!(!sc.home.join(".anti-hall").exists());
    let entries: Vec<_> = fs::read_dir(&state).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(entries, ["sentinel"]);
    assert_eq!(fs::read_to_string(state.join("sentinel")).unwrap(), "owner state");
}

/// GH #1152: a shared-library load failure leaves a usable repair path on both hosts and keeps risky calls held.
#[test]
fn broken_shared_library_keeps_repair_and_reads_available_once_per_session() {
    for host in ["claude", "codex"] {
        let mut sc = Sc::new();
        sc.own_plugin();
        sc.stub_engine("0.1.0");
        symlink(crate::common::launcher_bin(), sc.state().join("bin/ah-hook")).unwrap();
        let core = sc.plugin.join("engine/logic/lib/00-core.js");
        let original_core = fs::read(&core).unwrap();
        fs::write(&core, "function (((\n").unwrap();
        let hook = |tool: &str, input: serde_json::Value, session: &str| {
            let payload = serde_json::json!({"session_id": session, "cwd": sc.cwd, "tool_name": tool, "tool_input": input});
            let mut c = crate::common::engine_command(BIN);
            c.args(["hook", "--event", "PreToolUse", "--host", host, "--tool", tool]);
            sc.env(&mut c);
            c.env("AH_ENGINE_DISPATCH_IN_PROCESS", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = c.spawn().unwrap();
            child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            Out {
                code: out.status.code().unwrap_or(-1),
                text: String::from_utf8_lossy(&out.stdout).into_owned(),
                err: String::from_utf8_lossy(&out.stderr).into_owned(),
            }
        };
        let first = hook("Grep", serde_json::json!({"file_path": sc.cwd.join("AGENTS.md")}), "broken-lib");
        assert_eq!(first.code, 0, "{host}: {} {}", first.text, first.err);
        let notice = format!("{}{}", first.text, first.err);
        assert_eq!(notice.matches("guard scripts failed to load").count(), 1, "{host}: {notice}");
        assert!(notice.contains("00-core.js") && notice.contains("ah-engine doctor --repair"), "{notice}");
        // Claude routes Read to inbox-read-guard; Codex intentionally has no read hook. Keep both dispatch contracts
        // explicit, then exercise the read guard itself on each broken-library fixture through the public check CLI.
        let read = hook("Read", serde_json::json!({"file_path": sc.cwd.join("AGENTS.md")}), "broken-lib");
        match host {
            "claude" => assert_eq!(read.code, 2, "Claude's routed read guard stays closed: {} {}", read.text, read.err),
            "codex" => assert_eq!(read.code, 0, "Codex has no native read hook: {} {}", read.text, read.err),
            _ => unreachable!(),
        }
        let mut check = crate::common::engine_command(BIN);
        check.args(["check", "inbox-read-guard"]);
        sc.env(&mut check);
        check.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = check.spawn().unwrap();
        let payload =
            serde_json::json!({"session_id": "broken-lib", "cwd": sc.cwd, "tool_name": "Read", "tool_input": {"file_path": sc.cwd.join("AGENTS.md")}});
        child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let guarded_read = child.wait_with_output().unwrap();
        assert_eq!(
            guarded_read.status.code(),
            Some(2),
            "{host} fixture: the read guard stays closed: {} {}",
            String::from_utf8_lossy(&guarded_read.stdout),
            String::from_utf8_lossy(&guarded_read.stderr)
        );
        assert!(!format!("{}{}", read.text, read.err).contains("guard scripts failed to load"));
        for (tool, input) in [
            ("Grep", serde_json::json!({"pattern": "guard"})),
            ("Glob", serde_json::json!({"pattern": "*.md"})),
            ("Bash", serde_json::json!({"command": "git status --short"})),
            ("Bash", serde_json::json!({"command": "ah-engine doctor --repair"})),
            ("Bash", serde_json::json!({"command": "ah-hook doctor --repair"})),
            ("Bash", serde_json::json!({"command": "ah-hook doctor --check"})),
        ] {
            let shown = input.to_string();
            let out = hook(tool, input, "broken-lib");
            assert_eq!(out.code, 0, "{host} {tool} {shown}: {} {}", out.text, out.err);
            assert!(!format!("{}{}", out.text, out.err).contains("guard scripts failed to load"));
        }
        for command in ["git push --force origin dev", "rm -rf /tmp/example", "ah-engine doctor --repair; git push --force origin dev"] {
            let out = hook("Bash", serde_json::json!({"command": command}), "broken-lib");
            assert_eq!(out.code, 2, "{host} {command}: {} {}", out.text, out.err);
            assert!(!format!("{}{}", out.text, out.err).contains("guard scripts failed to load"));
        }
        let events = fs::read_to_string(sc.state().join(ah_engine::defaults::text("files.log"))).unwrap();
        assert_eq!(events.lines().filter(|l| l.contains("\tscript_load_error\t")).count(), 1, "{events}");
        let diagnostic = sc.doctor(&[]);
        assert_eq!(diagnostic.code, 1, "the doctor runs and diagnoses the broken guards: {} {}", diagnostic.text, diagnostic.err);
        assert_eq!(diagnostic.text.matches("guard scripts failed to load").count(), 1, "{}", diagnostic.text);
        assert_eq!(diagnostic.text.matches("00-core.js").count(), 1, "the load error is aggregated across the doctor's self-tests: {}", diagnostic.text);
        diagnostic.has("warn", &["guard scripts failed to load", "00-core.js", "ah-engine doctor --repair"]);
        let shell = sc.shell();
        assert_eq!(shell.code, 0, "{} {}", shell.text, shell.err);
        let next = hook("Grep", serde_json::json!({"file_path": "AGENTS.md"}), "another-session");
        assert_eq!(next.code, 0, "{} {}", next.text, next.err);
        assert_eq!(format!("{}{}", next.text, next.err).matches("guard scripts failed to load").count(), 1);
        let risky_first = hook("Bash", serde_json::json!({"command": "git push --force origin dev"}), "risky-first-session");
        assert_eq!(risky_first.code, 2, "{} {}", risky_first.text, risky_first.err);
        assert_eq!(format!("{}{}", risky_first.text, risky_first.err).matches("guard scripts failed to load").count(), 1);
        // The first failing guard is configured open, while a later one still holds the call. Its sole notice must survive
        // the dispatcher's blocked-output combination, which normally drops ordinary advisories.
        let config = sc.plugin.join("engine/defaults/script.toml");
        let original = fs::read_to_string(&config).unwrap();
        let open_first =
            original.replace("git = \"closed\"", "git = \"open\"").replace("compact-declaration-guard = \"closed\"", "compact-declaration-guard = \"open\"");
        assert_ne!(open_first, original);
        fs::write(config, open_first).unwrap();
        for (attempt, expected_notices) in [(0, 1), (1, 0)] {
            let out = hook("Bash", serde_json::json!({"command": "git push --force origin dev"}), "open-first-session");
            assert_eq!(out.code, 2, "{host}, attempt {attempt}: {} {}", out.text, out.err);
            assert_eq!(
                format!("{}{}", out.text, out.err).matches("guard scripts failed to load").count(),
                expected_notices,
                "{host}, attempt {attempt}: {} {}",
                out.text,
                out.err
            );
        }
        // A sessionless call keeps its visible notice, but each dispatch records the shared failure once.
        let before = fs::read_to_string(sc.state().join(ah_engine::defaults::text("files.log"))).unwrap();
        let before = before.lines().filter(|line| line.contains("\tscript_load_error\t")).count();
        for attempt in 1..=2 {
            let out = hook("Bash", serde_json::json!({"command": "git status --short"}), "");
            assert_eq!(out.code, 0, "{host}: {} {}", out.text, out.err);
            assert!(format!("{}{}", out.text, out.err).contains("guard scripts failed to load"));
            let events = fs::read_to_string(sc.state().join(ah_engine::defaults::text("files.log"))).unwrap();
            assert_eq!(
                events.lines().filter(|line| line.contains("\tscript_load_error\t")).count(),
                before + attempt,
                "{host}: each sessionless dispatch logs once across its failing checks: {events}"
            );
        }
        fs::write(&core, original_core).unwrap();
        let repaired = hook("Grep", serde_json::json!({"pattern": "guard"}), "repaired-session");
        assert_eq!(repaired.code, 0, "{} {}", repaired.text, repaired.err);
        let diagnostic = sc.doctor(&["--check"]);
        assert!(!diagnostic.text.contains("guard scripts failed to load"), "a repaired library clears the historical warning: {}", diagnostic.text);
    }
}

#[test]
fn launcher_doctor_check_forwards_the_exact_command_to_the_engine() {
    let mut sc = Sc::new();
    sc.own_plugin();
    sc.install_bin(b"#!/bin/sh\ncase \"$1\" in\nversion) echo 0.1.0;;\nconfig) exit 0;;\ndoctor) printf 'forwarded'; printf '<%s>' \"$@\"; printf '\\n';;\n*) exit 1;;\nesac\n", 0o755);
    symlink(crate::common::launcher_bin(), sc.state().join("bin/ah-hook")).unwrap();
    let mut command = crate::common::engine_command(crate::common::launcher_bin());
    command.args(["doctor", "--check"]);
    sc.env(&mut command);
    command.env("AH_WRAPPER_TEST", "1");
    let output = sc.finish(command);
    assert_eq!(output.code, 0, "{} {}", output.text, output.err);
    assert!(output.text.contains("forwarded<doctor><--check>"), "the launcher dispatched doctor with --check: {} {}", output.text, output.err);
}

#[test]
fn doctor_names_a_configured_check_whose_script_is_missing() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let name = ah_engine::defaults::list("script.engine_only_checks")[0];
    let script = sc.plugin.join(ah_engine::defaults::text("script.logic_dir")).join(format!("{name}{}", ah_engine::defaults::text("script.ext")));
    fs::rename(&script, script.with_extension("missing")).unwrap();
    let diagnostic = sc.doctor(&[]);
    diagnostic.has("warn", &["guard scripts failed to load", &format!("{name}: {}", ah_engine::defaults::text("script.msg_no_script"))]);
}

/// #1282 round 10, #1272: a record naming a plugin folder the host no longer runs hooks from (a plugin update moved it), a record whose
/// manifest pin is missing or wrong, and no record at all each get their own doctor warning telling the owner to run the update in a
/// terminal; a pinned record naming the live root gets none. Nothing is repaired.
#[test]
fn install_record_stale_after_a_plugin_update_is_reported() {
    let mut sc = Sc::new();
    sc.own_plugin();
    let live = sc.plugin.clone();
    crate::common::host_hooks(&sc.home, &live);
    let state = sc.home.join(".anti-hall/ah-engine");
    fs::create_dir_all(&state).unwrap();
    let rec = state.join(ah_engine::bootstrap::INSTALL_FILE);
    let (root, pin) = (ah_engine::bootstrap::INSTALL_ROOT_FIELD, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD);
    let (stale, manifest, missing, nopin) = ("no longer runs hooks from", "release manifest", "install record is missing", "no manifest pin");
    for key in ["doctor_msg.install_record_stale", "doctor_msg.install_record_manifest", "doctor_msg.install_record_nopin", "doctor_msg.install_record_missing"]
    {
        assert!(ah_engine::defaults::text(key).contains("ah-engine update"), "{key} tells the owner what to run");
    }
    assert!(ah_engine::defaults::text("doctor_msg.install_record_nopin").contains("before the pin existed"), "old records are named");
    // the manifest message makes no claim about edits it cannot see (the pin covers the one manifest file, not the editable defaults)
    assert!(!ah_engine::defaults::text("doctor_msg.install_record_manifest").contains("edited"));
    let canon = fs::canonicalize(&live).unwrap();
    // a pinned record naming the live root: no warning
    fs::write(&rec, serde_json::json!({ root: canon, pin: ah_engine::bootstrap::manifest_pin(&live) }).to_string()).unwrap();
    let report = sc.doctor(&[]);
    report.lacks(stale);
    report.lacks(manifest);
    report.lacks(nopin);
    report.lacks(missing);
    // a record naming the previous version's folder: the stale warning, and the record is left as it was
    let old = sc.root.join("old-version");
    fs::create_dir_all(&old).unwrap();
    let body = serde_json::json!({ root: old }).to_string();
    fs::write(&rec, &body).unwrap();
    sc.doctor(&[]).has("warn", &[stale, "ah-engine update"]);
    assert_eq!(fs::read_to_string(&rec).unwrap(), body, "nothing is repaired automatically");
    // a record with no pin (written before the pin existed), and one whose pin no longer matches
    fs::write(&rec, serde_json::json!({ root: canon }).to_string()).unwrap();
    let old_record = sc.doctor(&[]);
    old_record.has("warn", &[nopin, "ah-engine update"]);
    old_record.lacks(manifest);
    fs::write(&rec, serde_json::json!({ root: canon, pin: "0".repeat(64) }).to_string()).unwrap();
    let changed = sc.doctor(&[]);
    changed.has("warn", &[manifest, "ah-engine update"]);
    changed.lacks(nopin);
    // no record at all: its own warning
    fs::remove_file(&rec).unwrap();
    sc.doctor(&[]).has("warn", &[missing, "ah-engine update"]);
}
