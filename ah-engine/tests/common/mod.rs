//! Shared test support: reaping the daemons a test starts (D7, step 6).
//!
//! Why this exists: a test that starts a real daemon must end it, or daemons pile up across runs (the suite once left
//! one behind per run). `reap` stops the daemon politely, then by its run marker, then with SIGKILL, and fails the
//! test if the process is still alive afterwards, so a leak is a test failure, never silent.
#![allow(dead_code)] // each test binary uses a subset

/// Runs `ah_engine::init()` before `main` of every test process that includes this module (nextest runs each test in its own process,
/// so a per-test or per-file call would be missed by whichever test reaches `defaults::*` / `dispatch::table` first). The defaults'
/// hook validator is a fail-closed registry slot: with `init()` not run, shipped defaults are unavailable by design. `init()` is
/// idempotent, so the explicit calls tests already make stay harmless.
#[used]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(any(target_os = "linux", target_os = "android"), unsafe(link_section = ".init_array"))]
static ENGINE_INIT_BEFORE_MAIN: extern "C" fn() = {
    extern "C" fn run() {
        ah_engine::testkit::isolate(); // #1106: no it test writes the real home's state dir (harness LKG copies, harness events); one that needs its own sets AH_ENGINE_DIR
        ah_engine::init();
    }
    run
};

pub mod scale;
pub mod srcroots;
pub mod testtmp;

/// This checkout's plugin (`plugins/anti-hall`): the one plugin root every test passes to the engine it spawns, explicitly, so no
/// test resolves defaults through $HOME (the installed plugin, a snapshot cache or an install record there). #910
pub fn plugin_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("plugins/anti-hall")
}

/// Exercise the hold paths in the isolated test process, including both speculation paths.
#[allow(dead_code)]
pub fn block_reply_checks() {
    use serde_json::json;
    ah_engine::defaults::set_overlay(&[
        ("claim_evidence.mode", json!("block")),
        ("claim_evidence.mode_pushed", json!("block")),
        ("claim_evidence.mode_push_failed", json!("block")),
        ("speculation_guard.mode", json!("block")),
        ("speculation_guard.mode_jev", json!("block")),
    ]);
}

/// A scratch copy of the plugin whose reply, open-task and task-pair checks hold (host mode `block`): for tests of the hold mechanics, which
/// the shipped default (note, off on Orca) no longer exercises. One copy per test process.
#[allow(dead_code)] // not every test binary uses it
pub fn plugin_root_block() -> std::path::PathBuf {
    use std::sync::LazyLock;
    static ROOT: LazyLock<std::path::PathBuf> = LazyLock::new(|| {
        let dst = testtmp::path(format!("ah-plugin-block-{}", std::process::id()));
        std::fs::create_dir_all(&dst).unwrap();
        let st = std::process::Command::new("cp").arg("-R").arg(format!("{}/.", plugin_root().display())).arg(&dst).status().unwrap();
        assert!(st.success());
        let nd = dst.join("engine/defaults/nudges.toml");
        let t = std::fs::read_to_string(&nd).unwrap();
        assert!(t.contains("idle_open_tasks = { class = \"advisory\""));
        std::fs::write(&nd, t.replace("idle_open_tasks = { class = \"advisory\"", "idle_open_tasks = { class = \"block\"")).unwrap();
        for (f, from) in [("task_guards.toml", "default = \"note\", orca = \"off\""), ("pair_rule.toml", "default = \"note\", orca = \"off\"")] {
            let p = dst.join("engine/defaults").join(f);
            let t = std::fs::read_to_string(&p).unwrap();
            assert!(t.contains(from), "{f}");
            std::fs::write(&p, t.replace(from, "default = \"block\", orca = \"off\"")).unwrap();
        }
        for file in ["claim_evidence.toml", "response_guards.toml"] {
            let path = dst.join("engine/defaults").join(file);
            let config = std::fs::read_to_string(&path).unwrap();
            let from = "value = \"log\"";
            assert_eq!(config.matches(from).count(), 2, "{file}");
            std::fs::write(path, config.replace(from, "value = \"block\"")).unwrap();
        }
        dst
    });
    ROOT.clone()
}

/// Fake host hook settings under the scratch home `home` (#1282): the host's global hooks file (`bootstrap::LIVE_HOOKS`), whose
/// command names `root`'s hook wrapper: the one source of the plugin root an install record may name.
#[allow(dead_code)] // not every test binary that includes this module records an install root
pub fn host_hooks(home: &std::path::Path, root: &std::path::Path) {
    let l = ah_engine::bootstrap::LIVE_HOOKS;
    let f = home.join(l.hook_files[0]);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    let cmd = format!("exec sh \"{}{}\" Stop --host codex", root.display(), l.marker);
    let v = serde_json::json!({"hooks": {"Stop": [{"hooks": [{(l.command_key): cmd}]}]}});
    // atomically: parallel tests may write the same home, and a reader never sees a half-written file
    let tmp = f.with_extension(format!("tmp.{}.{:?}", std::process::id(), std::thread::current().id()));
    std::fs::write(&tmp, v.to_string()).unwrap();
    std::fs::rename(tmp, f).unwrap();
}

/// A fresh usage reading (the statusline's snapshot) under every limit, written into the scratch home `home`: the usage guards
/// can judge and have nothing to say, so the once-per-state usage-source notice (switch-notice) does not fire in a test whose
/// output is asserted byte for byte.
pub fn fresh_usage(home: &std::path::Path) {
    // the snapshot's path and its bucket fields are the plugin's settings, read from the shipped files (the defaults may not be loaded here)
    let file: toml::Value = toml::from_str(include_str!("../../../plugins/anti-hall/engine/defaults/omc_coexist.toml")).unwrap();
    let ctx: toml::Value = toml::from_str(include_str!("../../../plugins/anti-hall/engine/defaults/ctxbudget.toml")).unwrap();
    let rel = file["ctxbudget"]["usage_statusline_file"]["value"].as_str().unwrap();
    let buckets = ctx["ctxbudget"]["lc_bucket_pct"]["value"].as_array().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let data: serde_json::Map<String, serde_json::Value> = buckets.iter().map(|k| (k.as_str().unwrap().to_string(), 1.into())).collect();
    let body = serde_json::json!({"timestamp": now, "data": data});
    let path = home.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body.to_string()).unwrap();
}

/// Build an engine (or wrapper) command before applying the fixture's own environment.
pub fn engine_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    use std::sync::LazyLock;
    static HOME: LazyLock<std::path::PathBuf> = LazyLock::new(|| {
        let path = testtmp::path(format!("ah-engine-child-home-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    });
    // Read the checkout policy even when a test deliberately breaks or overrides the runtime defaults.
    static ALLOWED: LazyLock<Vec<String>> = LazyLock::new(|| {
        let policy: toml::Value = toml::from_str(include_str!("../../../plugins/anti-hall/engine/defaults/engine.toml")).unwrap();
        policy["test"]["engine_env_allow"]["value"].clone().try_into().unwrap()
    });
    let mut cmd = std::process::Command::new(program);
    cmd.env_clear().env("HOME", &*HOME).env("AH_ENGINE_PLUGIN_ROOT", plugin_root());
    for key in ALLOWED.iter() {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd
}

/// Locate pristine bytes through the same SHA verification as the runtime.
pub fn pristine_bytes(root: &std::path::Path, file: &str) -> Vec<u8> {
    ah_engine::defaults::Manifest::load(root).unwrap().verified_twin(file).unwrap_or_else(|| panic!("no verified pristine {file}"))
}

/// Read one of the two defaults copies, including bundled pristine entries.
pub fn defaults_text(root: &std::path::Path, dir: &str, file: &str) -> String {
    let bytes = if dir.ends_with("defaults.pristine") { pristine_bytes(root, file) } else { std::fs::read(root.join("engine/defaults").join(file)).unwrap() };
    String::from_utf8(bytes).unwrap()
}

/// Keep a fixture's deliberately altered loose twin as its sole fallback source.
pub fn remove_pristine_bundles(root: &std::path::Path) {
    for path in ah_engine::defaults::bundle::paths(root) {
        std::fs::remove_file(path).unwrap();
    }
}

/// The built thin client (`ah-launcher`, binary `ah-hook`): AH_HOOK_BIN, else its release or debug build in this checkout. The
/// hook command of both hosts is this binary (the plugin ships no shell wrapper), so a test that drives "the hook" runs it.
///
/// #908: when none exists it is built here (`cargo build --release` in `ah-launcher/`, by the same cargo that runs the tests) instead of
/// failing the dozen tests that drive the hook: a fresh clone has no launcher build, and those tests were red on it for that alone.
/// Parallel tests and test processes wait on cargo's own build lock, so the build runs once. Only when the build itself fails does a
/// test fail, with cargo's output in the message.
pub fn launcher_bin() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("AH_HOOK_BIN").map(std::path::PathBuf::from).filter(|p| p.is_file()) {
        return p;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("ah-launcher");
    let found = || ["release", "debug"].iter().map(|b| dir.join("target").join(b).join("ah-hook")).find(|p| p.is_file());
    if let Some(p) = found() {
        return p;
    }
    static BUILT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = BUILT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = found() {
        return p;
    }
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = std::process::Command::new(cargo)
        // the target dir is named, not inherited: a CARGO_TARGET_DIR in the developer's or CI's environment would build elsewhere
        .args(["build", "--release", "--quiet", "--target-dir"])
        .arg(dir.join("target"))
        .current_dir(&dir)
        .output()
        .unwrap_or_else(|e| panic!("no ah-hook binary and cargo could not start to build ah-launcher ({e}); set AH_HOOK_BIN"));
    found().unwrap_or_else(|| panic!("no ah-hook binary: building ah-launcher failed ({}): {}", out.status, String::from_utf8_lossy(&out.stderr)))
}
#[allow(unused_imports)] // each test binary uses a subset
pub use scale::{scaled, scaled_ms, time_scale};

/// A scratch directory that is removed when it drops (also on a panic), so a test leaves nothing in the temp dir: leaked
/// scratch dirs once piled up by the hundred thousand there and made anything that lists it (a Python probe) take seconds.
/// `AH_PARITY_KEEP=1` keeps it for a post-mortem.
pub struct TempDir(std::path::PathBuf);

impl TempDir {
    /// Create (fresh) `dir`; it is removed on drop.
    pub fn at(dir: std::path::PathBuf) -> TempDir {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a leftover of an earlier run under this name
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir.canonicalize().unwrap())
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if std::env::var_os("AH_PARITY_KEEP").is_some() {
            eprintln!("kept {}", self.0.display());
        } else {
            ah_engine::discard::harmless(std::fs::remove_dir_all(&self.0)); // keep: cleanup of a scratch directory
        }
    }
}

use std::path::Path;
use std::time::{Duration, Instant};

/// Ceiling for a wait on a daemon or child to become ready or to exit. Waits poll, so a healthy run returns at once; the
/// ceiling only has to outlast a machine under load (a cold start took over 3 s on a busy one).
pub const READY_CEILING: Duration = Duration::from_secs(20);
/// Ceiling for a blocking socket read in a test that is waiting for the other side (mock servers, a daemon's reply).
pub const IO_CEILING: Duration = Duration::from_secs(30);

/// True when a process with this pid exists.
pub fn alive(pid: i32) -> bool {
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
    pid > 1 && unsafe { libc::kill(pid, 0) } == 0
}

/// The pid recorded in a state dir's run marker, if any.
pub fn marker_pid(state_dir: &Path) -> Option<i32> {
    std::fs::read_to_string(state_dir.join("daemon.run")).ok().and_then(|t| t.trim().parse().ok())
}

/// True when `pid` is a live `ah-engine serve` (never signal a pid that was reused by something else).
pub fn is_daemon(pid: i32) -> bool {
    alive(pid)
        && std::process::Command::new("ps")
            .args(["-o", "command=", "-p", &pid.to_string()])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("ah-engine serve"))
}

/// The pid in a state dir's singleton lock file (written by the daemon that holds it), if any.
pub fn lock_pid(state_dir: &Path) -> Option<i32> {
    let lock = ah_engine::paths::lock_for(&ah_engine::paths::socket_in(state_dir));
    std::fs::read_to_string(lock).ok().and_then(|t| t.trim().parse().ok()).filter(|p| *p > 1)
}

fn wait_dead(pid: i32, within: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < within {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    !alive(pid)
}

/// Stop the daemon of `state_dir`: call `stop` (the polite control request), then fall back to its run marker, and
/// panic (outside an unwind) if it is still alive. Call this BEFORE removing the state dir.
pub fn reap(state_dir: &Path, stop: impl Fn()) {
    // the run marker, else the pid the singleton lock file names: a daemon whose marker was never written or already
    // removed (a failed start, a crash-loop test) must still be ended, or it outlives the test with its dir deleted
    let find = || marker_pid(state_dir).or_else(|| lock_pid(state_dir)).filter(|p| is_daemon(*p));
    let mut pid = find();
    stop();
    if pid.is_none() {
        // A daemon a client spawned a moment before the test ended can still be starting (on a loaded CI runner that took
        // seconds), with no marker or lock yet: wait for it to show itself, then stop it, or it outlives the test.
        let t = Instant::now();
        while pid.is_none() && t.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(50));
            pid = find();
        }
        if pid.is_some() {
            stop();
        }
    }
    let Some(pid) = pid else { return };
    if !wait_dead(pid, READY_CEILING / 2) {
        // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        if !wait_dead(pid, READY_CEILING / 2) {
            // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            wait_dead(pid, READY_CEILING / 2);
        }
    }
    if !std::thread::panicking() {
        assert!(!alive(pid), "daemon {pid} of {} survived its test", state_dir.display());
    }
}

/// Stop a daemon a test started as its own child (`ah-engine serve`): ask it to stop over `sock`, then SIGKILL; it is
/// waited for (reaped) either way, so it can never outlive the test.
pub fn stop_child(sock: &Path, child: &mut std::process::Child) {
    ah_engine::client::exchange(sock, b"CTL stop\n", Duration::from_millis(500));
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    ah_engine::discard::harmless(child.kill());
    ah_engine::discard::harmless(child.wait());
}

/// Every daemon a test starts as its own child lives in a `Daemon`: dropping it (also on a failed assertion) stops the
/// daemon and reaps it, and a panic hook kills the daemons the panicking thread still holds, so no `ah-engine serve` ever
/// outlives its test (#895). It derefs to the `Child`; `into_child` hands the child back and ends the guarding.
pub struct Daemon {
    child: Option<std::process::Child>,
    sock: Option<std::path::PathBuf>,
}

type Registry = std::sync::Mutex<Vec<(std::thread::ThreadId, u32)>>;

fn registry() -> &'static Registry {
    static REG: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    REG.get_or_init(|| {
        // The hook only touches the panicking thread's own daemons: tests run in parallel threads, and a failure in one
        // must not kill a daemon another test is still using. The earlier hook still runs (the failure message).
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let me = std::thread::current().id();
            if let Ok(reg) = registry().lock() {
                for (_, pid) in reg.iter().filter(|(t, _)| *t == me) {
                    // Only a child not yet reaped is killed: a test may have waited its daemon through the guard (Deref), and
                    // then the pid is free for reuse by an unrelated process. WNOWAIT leaves a zombie for the guard's own wait.
                    // SAFETY: a zeroed siginfo_t is a valid out-buffer; `waitid` and `kill` take plain integers otherwise.
                    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                    // SAFETY: as above; `info` is the zeroed out-buffer, the pid and options are plain integers.
                    let ours = unsafe { libc::waitid(libc::P_PID, *pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) } == 0;
                    if ours {
                        // SAFETY: see above; the pid is still this process's unreaped child, so it cannot name another process.
                        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
                    }
                }
            }
            prev(info);
        }));
        Registry::default()
    })
}

impl Daemon {
    /// Guard `child` (a freshly spawned `ah-engine serve`); it is killed and waited for on drop.
    pub fn new(child: std::process::Child) -> Daemon {
        if let Ok(mut reg) = registry().lock() {
            reg.push((std::thread::current().id(), child.id()));
        }
        Daemon { child: Some(child), sock: None }
    }
    /// Like `new`, and the drop first asks the daemon to stop over `sock` (the polite way), then kills.
    pub fn with_sock(child: std::process::Child, sock: std::path::PathBuf) -> Daemon {
        let mut d = Daemon::new(child);
        d.sock = Some(sock);
        d
    }
    /// The child back, no longer guarded (the caller owns its end).
    pub fn into_child(mut self) -> std::process::Child {
        self.forget();
        self.child.take().expect("daemon child present until into_child")
    }
    fn forget(&self) {
        if let (Some(c), Ok(mut reg)) = (&self.child, registry().lock()) {
            reg.retain(|(_, pid)| *pid != c.id());
        }
    }
}

impl std::ops::Deref for Daemon {
    type Target = std::process::Child;
    fn deref(&self) -> &std::process::Child {
        self.child.as_ref().expect("daemon child present until into_child")
    }
}

impl std::ops::DerefMut for Daemon {
    fn deref_mut(&mut self) -> &mut std::process::Child {
        self.child.as_mut().expect("daemon child present until into_child")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.forget();
        if let Some(mut c) = self.child.take() {
            match &self.sock {
                Some(sock) => stop_child(sock, &mut c),
                None => {
                    ah_engine::discard::harmless(c.kill()); // keep: already exited is fine
                    ah_engine::discard::harmless(c.wait());
                }
            }
        }
    }
}

/// Run `cmd` as a human at a plain terminal would (#1282 R7): detached from this test's own process chain, so the engine's ancestry
/// walk never meets the agent harness that may be running the test suite (an owner-only form for every agent,
/// `roles.agent_owner_forms`, is refused under one). A shell starts the command in an orphaned background subshell and exits, so the
/// command's chain ends at init; its output and status come back through files. Only the program, arguments, environment changes
/// and working directory of `cmd` are carried over.
#[allow(dead_code)] // not every test binary that includes this module runs a command as a human
pub fn human_output(cmd: &std::process::Command) -> std::process::Output {
    detached_output(cmd, true)
}

/// [`human_output`] for a caller no agent harness is above AND no terminal is behind: the shape of a command the daemon (or a scheduled
/// job) spawns. It has no agent ancestor, and it is not the owner for the install record (#1272).
#[allow(dead_code)] // only the install-record tests run a command as the daemon would
pub fn daemon_output(cmd: &std::process::Command) -> std::process::Output {
    detached_output(cmd, false)
}

fn detached_output(cmd: &std::process::Command, terminal: bool) -> std::process::Output {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("human-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (out, err, code) = (dir.join("out"), dir.join("err"), dir.join("code"));
    let script = "o=$1; e=$2; c=$3; shift 3; ( while kill -0 $$ 2>/dev/null; do sleep 0.05; done; \"$@\" >\"$o\" 2>\"$e\"; echo $? >\"$c.part\"; mv \"$c.part\" \"$c\" ) </dev/null >/dev/null 2>&1 & exit 0";
    // the command's own environment is exactly what `get_envs` lists: `Command` does not report an `env_clear` (the shared
    // `engine_command` clears and then sets only the allowed host variables), so start the shell empty and carry those over, or an agent
    // harness running this suite would leak its variables into a "human" or "daemon" call
    let mut sh = std::process::Command::new("sh");
    // the plugin root is the wrapped command's own value when it set one (an empty value included: a test passes "" on purpose and it
    // must reach the child), else this checkout's plugin
    let own_root = cmd.get_envs().find(|(k, _)| *k == "AH_ENGINE_PLUGIN_ROOT").and_then(|(_, v)| v.map(std::ffi::OsStr::to_os_string));
    sh.env_clear()
        .env("AH_ENGINE_PLUGIN_ROOT", own_root.unwrap_or_else(|| plugin_root().into_os_string()))
        .arg("-c")
        .arg(script)
        .arg("sh")
        .arg(&out)
        .arg(&err)
        .arg(&code)
        .arg(cmd.get_program())
        .args(cmd.get_args());
    // a human at a terminal holds a controlling terminal; the detached shell cannot, so the test-build seam stands for it (a daemon-shaped
    // call, which has none, is run through `Command` directly and never sets this)
    if terminal {
        sh.env("AH_ENGINE_TEST_TERMINAL", "1");
    } else {
        sh.env_remove("AH_ENGINE_TEST_TERMINAL");
    }
    for (k, v) in cmd.get_envs() {
        match v {
            Some(v) => sh.env(k, v),
            None => sh.env_remove(k),
        };
    }
    if let Some(d) = cmd.get_current_dir() {
        sh.current_dir(d);
    }
    assert!(sh.status().unwrap().success());
    let start = Instant::now();
    while !code.exists() {
        assert!(start.elapsed() < Duration::from_secs(300), "the detached command never finished");
        std::thread::sleep(Duration::from_millis(50));
    }
    let status: i32 = std::fs::read_to_string(&code).unwrap().trim().parse().unwrap();
    let output = std::process::Output {
        status: std::os::unix::process::ExitStatusExt::from_raw(status << 8),
        stdout: std::fs::read(&out).unwrap_or_default(),
        stderr: std::fs::read(&err).unwrap_or_default(),
    };
    std::fs::remove_dir_all(&dir).ok(); // keep: scratch test directory only
    output
}

/// The `script_error` lines (the engine's event log: a scripted check that threw, ran out of time or answered the wrong shape) under
/// `roots` (a test's state directory and scratch home). A check whose failure mode is open ALLOWS on such an error, so a test that only
/// asserts "nothing fired" passes vacuously while its check is broken: tests assert this is empty (GH #1356).
#[allow(dead_code)] // not every test binary that includes this module drives a scripted check
pub fn script_errors(roots: &[&Path]) -> Vec<String> {
    fn walk(d: &Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut files = vec![];
    for r in roots {
        walk(r, &mut files);
    }
    files
        .iter()
        .filter_map(|f| std::fs::read(f).ok())
        .flat_map(|b| String::from_utf8_lossy(&b).lines().filter(|l| l.contains("script_error")).map(str::to_string).collect::<Vec<_>>())
        .collect()
}
