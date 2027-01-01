//! Reliability e2e: real binary, real daemon, isolated HOME + engine dir under /tmp (short socket paths).
//! The Node fallback is simulated with `/bin/sh <script>` via AH_ENGINE_NODE.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
use crate::common;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
const RULES: &str = r#"{"version":1,"rules":[{"id":"force","events":["PreToolUse"],"tools":["Bash"],"field":"command","pattern":"git push --force","action":"deny","message":"engine-blocked"}]}"#;
const DENY_IN: &str =
    r#"{"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git push --force origin main"}}"#;
/// A read-only guard call: it always passes when no check could decide it for lack of capacity.
const READ_IN: &str =
    r#"{"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git -C /tmp status --porcelain"}}"#;
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for ent in std::fs::read_dir(from).unwrap() {
        let ent = ent.unwrap();
        let dest = to.join(ent.file_name());
        if ent.file_type().unwrap().is_dir() {
            copy_dir(&ent.path(), &dest);
        } else {
            std::fs::copy(ent.path(), dest).unwrap();
        }
    }
}

fn wrapper_timing_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn plugin_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("plugins/anti-hall")
}

struct Env {
    dir: PathBuf,
    extra: Vec<(String, String)>,
}

impl Env {
    fn new(tag: &str, extra: &[(&str, &str)]) -> Env {
        Self::make(tag, extra, true)
    }
    fn new_no_prime(tag: &str, extra: &[(&str, &str)]) -> Env {
        Self::make(tag, extra, false)
    }
    fn make(tag: &str, extra: &[(&str, &str)], prime: bool) -> Env {
        // Integration tests must read this checkout's defaults, not any installed/live plugin.
        // SAFETY: sets the same value (this checkout's plugin root) every time, before any child of this test is spawned; nothing reads it concurrently with a different value.
        unsafe {
            std::env::set_var("AH_ENGINE_PLUGIN_ROOT", plugin_root());
        }
        let dir = PathBuf::from("/tmp").join(format!("ah-r-{}-{}", tag, std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        std::fs::write(dir.join("rules.json"), RULES).unwrap();
        // the stand-in for the Node hook: reads stdin, prints a marker, exits 2 (a "block")
        std::fs::write(dir.join("fb.sh"), "cat >/dev/null\necho NODE-FALLBACK\nexit 2\n").unwrap();
        let bin_wrap = dir.join("ah-engine-bin-wrapper.sh");
        std::fs::write(
            &bin_wrap,
            r#"#!/bin/sh
umask 077
mkdir -p "$AH_ENGINE_DIR"
printf '%s	%s
' "$$" "$*" >> "$AH_ENGINE_DIR/engine-bin-invocations.log"
exec "$REAL_AH_ENGINE_BIN" "$@"
"#,
        )
        .unwrap();
        let mut perms = std::fs::metadata(&bin_wrap).unwrap().permissions();
        perms.set_mode(0o700);
        std::fs::set_permissions(&bin_wrap, perms).unwrap();
        // The first exec of a freshly written executable costs ~260 ms on macOS (measured, 4 of 4 new scripts: 252-268 ms first, 4 ms
        // second), and every wrapper-driven call runs the engine through this script. That is the OS scanning a new file, not the
        // wrapper, so it is paid here, before any timed call; the real engine binary is never a new file per call. The engine dir is
        // a throwaway one so the invocation log the tests read stays empty.
        let warm = crate::common::engine_command(&bin_wrap)
            .env("AH_ENGINE_DIR", dir.join("warm"))
            .env("REAL_AH_ENGINE_BIN", "/usr/bin/true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        assert!(warm.is_ok_and(|s| s.success()), "the engine stand-in script did not run");
        let e = Env { dir, extra: extra.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        if prime {
            e.prime_defaults_cache();
        }
        e
    }
    fn eng(&self) -> PathBuf {
        self.dir.join("eng")
    }
    fn engine_wrapper(&self) -> PathBuf {
        self.dir.join("ah-engine-bin-wrapper.sh")
    }
    fn invocation_log(&self) -> PathBuf {
        self.eng().join("engine-bin-invocations.log")
    }
    fn health_log(&self) -> String {
        std::fs::read_to_string(self.eng().join("ah-engine.log")).unwrap_or_default()
    }
    fn fresh_down_marker(&self) -> bool {
        self.fresh_marker("daemon.down.until")
    }
    /// #901: the slow-streak marker (a loaded daemon, skipped for a while; risky guard calls are held meanwhile)
    fn fresh_slow_marker(&self) -> bool {
        self.fresh_marker("daemon.slow.until")
    }
    fn fresh_marker(&self, name: &str) -> bool {
        std::fs::read_to_string(self.eng().join(name)).ok().and_then(|s| s.trim().parse::<u64>().ok()).is_some_and(|until| until > ah_engine::health::now_ms())
    }
    /// Wait until the down marker has expired (polled, bounded), then a little more: a fixed `down_marker_ttl_ms + 200` sleep is
    /// measured from when the test starts sleeping, but the client can refresh the marker after its call returned, and on a loaded
    /// machine the next call then met a still-fresh marker and failed open without probing (gate3 2026-10-16). A marker still fresh
    /// at the deadline fails the test with the diagnostics instead of letting the next call fail open silently.
    fn wait_down_marker_expired(&self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.fresh_down_marker() || self.fresh_slow_marker() {
            assert!(Instant::now() < deadline, "the daemon-down or slow marker was still fresh after 15 s: {}", self.diag());
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    fn spawn_attempt_count(&self) -> usize {
        self.health_log().lines().filter(|line| line.contains("\tclient_spawn_attempt\t")).count()
    }
    fn invocation_pids_for(&self, needle: &str) -> Vec<u32> {
        std::fs::read_to_string(self.invocation_log())
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(needle))
            .filter_map(|line| line.split('\t').next()?.parse::<u32>().ok())
            .collect()
    }
    fn cmd(&self) -> Command {
        let mut c = crate::common::engine_command(BIN);
        c.env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.eng())
            .env("AH_ENGINE_PLUGIN_ROOT", plugin_root())
            .env("AH_ENGINE_RULES", self.dir.join("rules.json"))
            .env("AH_ENGINE_VERSION", "0.1.0")
            .env("AH_ENGINE_TEST_HOOKS", "1")
            .env_remove("AH_ENGINE_NOSPAWN");
        for (k, v) in &self.extra {
            c.env(k, v);
        }
        c
    }
    fn prime_defaults_cache(&self) {
        let mut c = self.cmd();
        c.env("AH_ENGINE_NOSPAWN", "1").arg("hook").arg("--event").arg("Notification").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(br#"{"hook_event_name":"Notification","message":"prime"}"#).unwrap();
        ah_engine::discard::harmless(ch.wait());
    }
    /// `hook --event <event>` (the dispatcher, the live path): (stdout, stderr, exit code)
    fn dispatch(&self, event: &str, input: &str) -> (String, String, i32) {
        let mut c = self.cmd();
        c.args(["hook", "--event", event]);
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (String::from_utf8_lossy(&o.stdout).trim().to_string(), String::from_utf8_lossy(&o.stderr).trim().to_string(), o.status.code().unwrap_or(-1))
    }
    /// (stdout, exit code, elapsed)
    fn hook(&self, input: &str, fallback: bool) -> (String, String, i32, Duration) {
        let mut c = self.cmd();
        c.arg("hook");
        if fallback {
            c.env("AH_ENGINE_NODE", "/bin/sh").arg("--fallback").arg(self.dir.join("fb.sh"));
        }
        let t = Instant::now();
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (
            String::from_utf8_lossy(&o.stdout).trim().to_string(),
            String::from_utf8_lossy(&o.stderr).trim().to_string(),
            o.status.code().unwrap_or(-1),
            t.elapsed(),
        )
    }
    fn wrapper_cmd(&self) -> Command {
        self.wrapper_cmd_for("PreToolUse")
    }
    fn wrapper_cmd_for(&self, event: &str) -> Command {
        let mut c = crate::common::engine_command(common::launcher_bin());
        c.arg(event)
            .arg("--tool-from-payload")
            .env("AH_WRAPPER_TEST", "1")
            .env("REAL_AH_ENGINE_BIN", BIN)
            .env("AH_ENGINE_PLUGIN_ROOT", plugin_root())
            .env("CLAUDE_PLUGIN_ROOT", plugin_root())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.eng())
            .env("AH_ENGINE_RULES", self.dir.join("rules.json"))
            .env("AH_ENGINE_VERSION", "0.1.0")
            .env("AH_ENGINE_TEST_HOOKS", "1")
            .env("AH_KILL_GRACE_S", "0")
            .arg("--plugin-root")
            .arg(plugin_root());
        c.env("AH_ENGINE_BIN", self.engine_wrapper());
        for (k, v) in &self.extra {
            c.env(k, v);
        }
        c
    }
    fn wrapper_hook(&self, input: &str) -> (String, i32, Duration) {
        self.wrapper_hook_for("PreToolUse", input)
    }
    fn wrapper_hook_for(&self, event: &str, input: &str) -> (String, i32, Duration) {
        let t = Instant::now();
        let mut ch = self.wrapper_cmd_for(event).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (String::from_utf8_lossy(&o.stdout).trim().to_string(), o.status.code().unwrap_or(-1), t.elapsed())
    }

    fn diag(&self) -> String {
        let read = |f: &str| std::fs::read_to_string(self.eng().join(f)).unwrap_or_default();
        format!(
            "\n--- files ---\n{}\n--- ah-engine.log ---\n{}\n--- launcher.log ---\n{}\n--- launcher.spawns ---\n{}\n--- status ---\n{}",
            std::fs::read_dir(self.eng())
                .map(|rd| rd
                    .flatten()
                    .map(|e| format!("{} {:?}", e.file_name().to_string_lossy(), e.metadata().map(|m| m.len()).unwrap_or(0)))
                    .collect::<Vec<_>>()
                    .join("\n"))
                .unwrap_or_default(),
            self.health_log(),
            read("launcher.log"),
            read("launcher.spawns"),
            self.ctl("status").unwrap_or_else(|| "<no status>".to_string())
        )
    }
    fn ctl(&self, verb: &str) -> Option<String> {
        let o = self.cmd().args(["ctl", verb]).output().unwrap();
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }
    fn pid(&self) -> Option<u32> {
        self.ctl("ping")?.split_whitespace().nth(2)?.parse().ok()
    }
    fn clear_down_marker(&self) {
        ah_engine::discard::harmless(std::fs::remove_file(self.eng().join("daemon.down.until")));
        ah_engine::discard::harmless(std::fs::remove_file(self.eng().join("daemon.slow.until")));
        ah_engine::discard::harmless(std::fs::remove_file(self.eng().join("daemon.spawn.lock")));
    }
    fn status(&self) -> serde_json::Value {
        serde_json::from_str(&self.ctl("status").expect("daemon status")).unwrap()
    }
    /// Wait until a hook call is answered by the engine itself (no fallback marker).
    fn warm(&self) {
        let mut last = (String::new(), String::new(), -1);
        assert!(
            wait_for(|| {
                let (out, err, code, _) = self.hook(DENY_IN, false);
                last = (out.clone(), err, code);
                out.contains("engine-blocked")
            }),
            "daemon never came up; last hook={last:?}{}",
            self.diag()
        );
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let state = self.extra.iter().find(|(k, _)| k == "AH_ENGINE_DIR").map(|(_, v)| PathBuf::from(v)).unwrap_or_else(|| self.eng());
        common::reap(&state, || {
            let _ = self.ctl("stop");
        });
        if let Some(p) = std::fs::read_to_string(self.eng().join("e.sock.lock")).ok().and_then(|t| t.trim().parse::<i32>().ok())
            && p > 1
            && common::alive(p)
        {
            // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
            unsafe { libc::kill(p, libc::SIGKILL) };
        }
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

fn wait_for(mut f: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < crate::common::READY_CEILING {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn alive(pid: u32) -> bool {
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

fn raw_exchange(e: &Env, req: &[u8]) -> Vec<u8> {
    let mut s = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap();
    s.set_read_timeout(Some(crate::common::IO_CEILING)).unwrap();
    ah_engine::discard::harmless(s.write_all(req)); // the daemon may reply and close before an oversize body is fully sent
    ah_engine::discard::harmless(s.shutdown(std::net::Shutdown::Write));
    let mut b = Vec::new();
    ah_engine::discard::harmless(s.read_to_end(&mut b));
    b
}

fn set_recv_buf(s: &std::os::unix::net::UnixStream, bytes: libc::c_int) -> libc::c_int {
    // SAFETY: `s` is a live socket; `bytes` is passed by pointer with its exact size.
    let set = unsafe {
        libc::setsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&bytes as *const libc::c_int).cast(),
            std::mem::size_of_val(&bytes) as libc::socklen_t,
        )
    };
    assert_eq!(set, 0, "SO_RCVBUF set failed: {}", std::io::Error::last_os_error());
    let mut got = 0 as libc::c_int;
    let mut len = std::mem::size_of_val(&got) as libc::socklen_t;
    // SAFETY: `got` and `len` are valid output pointers for this socket option.
    let get = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVBUF, (&mut got as *mut libc::c_int).cast(), &mut len) };
    assert_eq!(get, 0, "SO_RCVBUF get failed: {}", std::io::Error::last_os_error());
    got
}

fn config_reply_len(e: &Env) -> usize {
    let mut s = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap();
    ah_engine::discard::harmless(s.write_all(b"CTL config\n"));
    ah_engine::discard::harmless(s.shutdown(std::net::Shutdown::Write));
    let b = read_all_deadline(&mut s, Duration::from_secs(5));
    let (k, body) = ah_engine::frame::decode(&b).expect("config reply");
    assert_eq!(k, ah_engine::frame::Kind::Ok);
    body.len()
}

fn write_fill_reply_len(e: &Env, bytes: usize) -> usize {
    let mut s = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap();
    let req = format!("CTL config\n{}", "x".repeat(bytes));
    ah_engine::discard::harmless(s.write_all(req.as_bytes()));
    ah_engine::discard::harmless(s.shutdown(std::net::Shutdown::Write));
    let b = read_all_deadline(&mut s, Duration::from_secs(5));
    let (k, body) = ah_engine::frame::decode(&b).expect("write-fill reply");
    assert_eq!(k, ah_engine::frame::Kind::Ok);
    body.len()
}

fn ensure_write_fill(e: &Env, larger_than: usize) -> usize {
    let mut bytes = larger_than;
    loop {
        let len = write_fill_reply_len(e, bytes);
        if len > larger_than {
            return bytes;
        }
        bytes *= 2;
    }
}

fn read_all_deadline(s: &mut std::os::unix::net::UnixStream, max: Duration) -> Vec<u8> {
    s.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + max;
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => return out,
            Ok(n) => out.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return out;
                };
                let mut timeout = remaining.as_millis().min(i32::MAX as u128) as i32;
                if timeout == 0 && !remaining.is_zero() {
                    timeout = 1;
                }
                let mut pfd = libc::pollfd { fd: s.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: `pfd` is a live, writable `pollfd` and the count passed is 1.
                if unsafe { libc::poll(&mut pfd, 1, timeout) } <= 0 {
                    return out;
                }
            }
            Err(_) => return out,
        }
    }
}

/// A fake daemon on the engine socket that answers every connection with `reply(request)`.
fn fake_server(e: &Env, reply: impl Fn() -> Option<Vec<u8>> + Send + 'static) {
    std::fs::create_dir_all(e.eng()).unwrap();
    let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut b = Vec::new();
            ah_engine::discard::harmless(s.read_to_end(&mut b));
            match reply() {
                Some(r) => {
                    ah_engine::discard::harmless(s.write_all(&r));
                }
                None => std::thread::sleep(Duration::from_secs(30)), // hang: never reply
            }
        }
    });
}

fn wrapper_child(e: &Env) -> std::process::Child {
    wrapper_child_in(e, DENY_IN)
}

fn wrapper_child_in(e: &Env, input: &str) -> std::process::Child {
    let mut c = e.wrapper_cmd();
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    ch
}

/// A read: the fail-open timing checks of a missing, late or restarting daemon. A late or cold daemon is load, so a call in a hold
/// class (dispatch.capacity_hold, the force push of DENY_IN) is held there by the client and by the ah-hook launcher (#882).
fn wrapper_once(e: &Env) -> (i32, String, Duration) {
    wrapper_once_in(e, READ_IN)
}

fn wrapper_once_in(e: &Env, input: &str) -> (i32, String, Duration) {
    let t = Instant::now();
    let o = wrapper_child_in(e, input).wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), t.elapsed())
}

/// A cold first wrapper run builds the defaults cache (slow in a debug binary) and may be killed by the wrapper watchdog before it
/// reaches the daemon: it must still allow in under a second, but it is not required to leave the down marker. This second,
/// cache-warm run is the one that records the marker and the single spawn attempt, and must also be under a second.
fn settle_after_cold(e: &Env) {
    // a cold client killed mid-parse leaves no cache, so settle it the way a plugin update or any unwatched engine call does
    e.prime_defaults_cache();
    let (code, out, dt) = wrapper_once(e);
    println!("TIMING wrapper warm-cache follow-up wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((code, out.as_str()), (0, ""));
    assert!(dt < common::scaled(Duration::from_secs(1)), "warm follow-up wrapper took {dt:?}");
}

/// [`settle_after_cold`] for a daemon that is late rather than absent: the warm call waits out its window and fails open (a
/// late call never runs a Node hook), or, inside the down marker of the call before, is skipped.
fn settle_after_cold_slow(e: &Env) {
    e.prime_defaults_cache();
    let (code, _, dt) = wrapper_once(e);
    println!("TIMING wrapper warm-cache follow-up wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert!(code == 0 || code == 2, "warm follow-up wrapper exited {code}");
    assert!(dt < common::scaled(Duration::from_secs(4)), "warm follow-up wrapper took {dt:?}");
}

fn clamped_num(key: &str, value: u64) -> u64 {
    let e = *ah_engine::defaults::all().iter().find(|e| e.key == key).unwrap();
    let min = e.min.map(|n| n.max(0) as u64).unwrap_or(0);
    let max = e.max.map(|n| n.max(0) as u64).unwrap_or(u64::MAX);
    value.max(min).min(max)
}

/// The fixed text of `msg.client_no_progress` after its last placeholder: what the client logs, and only then, when it stops
/// waiting for a daemon that shows no progress on the call's request. Read from the config so a reworded message cannot leave a
/// presence check failing or an absence check passing on text that is no longer logged.
fn no_progress_note() -> String {
    let template = ah_engine::defaults::text("msg.client_no_progress");
    let tail = template.rsplit('}').next().unwrap_or_default().trim().to_string();
    assert!(tail.len() >= 10, "msg.client_no_progress has no distinctive fixed tail: {template:?}");
    tail
}

fn assert_twenty_wrappers_exit(e: &Env) {
    let mut children: Vec<_> = (0..20).map(|_| wrapper_child_in(e, READ_IN)).collect();
    std::thread::sleep(Duration::from_secs(2));
    for (i, ch) in children.iter_mut().enumerate() {
        assert!(ch.try_wait().unwrap().is_some(), "wrapper child {i} still alive after 2s");
    }
    let hook_pids = e.invocation_pids_for("hook --event");
    for pid in &hook_pids {
        assert!(!alive(*pid), "ah-engine hook pid {pid} tied to {} still alive after 2s", e.eng().display());
    }
    println!("TIMING wrapper 20-concurrent hook_survivors_after_2s=0 hook_invocations={}", hook_pids.len());
}

#[test]
fn ah_hook_wrapper_failfast_no_daemon_hung_daemon_and_restart_loop() {
    let _timing = wrapper_timing_lock();
    let down = Env::new_no_prime("wrap-down", &[("AH_ENGINE_NOSPAWN", "1")]);
    let (code, out, dt) = wrapper_once(&down);
    println!("TIMING wrapper no-daemon wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((code, out.as_str()), (0, ""));
    assert!(dt < common::scaled(Duration::from_secs(1)), "no-daemon wrapper took {dt:?}");
    settle_after_cold(&down);
    assert!(down.fresh_down_marker(), "no-daemon wrapper did not leave a fresh daemon-down marker");
    assert_eq!(down.spawn_attempt_count(), 1, "no-daemon first client should be the only spawn single-flight holder");
    assert_twenty_wrappers_exit(&down);
    assert_eq!(down.spawn_attempt_count(), 1, "fresh marker should make concurrent no-daemon wrappers skip spawning");

    let hung = Env::new("wrap-hung", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "1")]);
    fake_server(&hung, || None);
    let (code, out, dt) = wrapper_once_in(&hung, READ_IN);
    println!("TIMING wrapper hung-daemon wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    // no reply in the whole wait window: the call fails open and runs no Node hook (the daemon may have processed it already)
    assert_eq!((code, out.as_str()), (0, ""), "{code} {out}");
    // the daemon shows no progress (a server that accepts and never answers has no heartbeat): the call fails open at once,
    // not after the late-reply bound
    assert!(dt < common::scaled(Duration::from_secs(1)), "hung-daemon wrapper took {dt:?}");
    settle_after_cold_slow(&hung);
    assert!(hung.fresh_slow_marker(), "a slow reply (slow_down_n = 1) did not leave a fresh slow marker (#901: load, not down)");
    assert_eq!(hung.spawn_attempt_count(), 0, "a slow daemon is alive: it is never restarted");
    assert_twenty_wrappers_exit(&hung);
    assert_eq!(hung.spawn_attempt_count(), 0, "a slow daemon is never restarted by concurrent wrappers");

    let looping = Env::new_no_prime("wrap-loop", &[("AH_ENGINE_NOSPAWN", "1")]);
    std::fs::create_dir_all(looping.eng()).unwrap();
    let now = ah_engine::health::now_ms();
    let log = (0..4).map(|i| format!("{}\tcrash\tunknown\tloop\n", now.saturating_sub(i))).collect::<String>();
    std::fs::write(looping.eng().join("ah-engine.log"), log).unwrap();
    let (code, out, dt) = wrapper_once(&looping);
    println!("TIMING wrapper restart-loop wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((code, out.as_str()), (0, ""));
    assert!(dt < common::scaled(Duration::from_secs(1)), "restart-loop wrapper took {dt:?}");
    assert_twenty_wrappers_exit(&looping);
    assert!(looping.spawn_attempt_count() <= 1, "restart-loop wrappers should not pile up spawn attempts");
}

// ---- 1. framing + fail-open rule ---------------------------------------------------------------

#[test]
fn bad_replies_fail_open_never_block() {
    use ah_engine::frame::{Kind, encode};
    let good = encode(Kind::Ok, r#"{"decision":"block","reason":"x"}"#);
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("truncated", good[..good.len() - 3].to_vec()),
        ("header only", good[..10].to_vec()),
        ("garbage", b"{\"decision\":\"allow\"}".to_vec()),
        ("corrupt", {
            let mut g = good.clone();
            let n = g.len() - 12;
            g[n] ^= 0x20;
            g
        }),
    ];
    for (name, reply) in cases {
        let e = Env::new("bad", &[("AH_ENGINE_NOSPAWN", "1")]);
        fake_server(&e, move || Some(reply.clone()));
        let (out, _, code, elapsed) = e.hook(DENY_IN, true);
        assert_eq!((out.as_str(), code), ("", 0), "case {name}");
        assert!(elapsed < common::scaled(Duration::from_secs(1)), "case {name} took {elapsed:?}");
    }
}

#[test]
fn healthy_non_ok_replies_follow_the_guard_events_failure_mode() {
    use ah_engine::frame::{Kind, encode};
    // ERR (the engine could not evaluate the request) is no verdict: a guard event follows its infra failure mode (closed: exit 2 with
    // the engine's own line). BUSY (the daemon shed the request under load) is no capacity: the capacity path (open) lets the call
    // through, told once per session, as a daemon that did not answer in time (P0 2026-11-20: closed, it blocked every tool call).
    // A force push is in a hold class (dispatch.capacity_hold): shed, it is held with a retry hint, never let through unchecked.
    for (name, reply, input, want) in
        [("busy", encode(Kind::Busy, ""), READ_IN, 0), ("busy-push", encode(Kind::Busy, ""), DENY_IN, 2), ("err", encode(Kind::Err, "boom"), DENY_IN, 2)]
    {
        let e = Env::new("non-ok", &[("AH_ENGINE_NOSPAWN", "1")]);
        fake_server(&e, move || Some(reply.clone()));
        let (out, err, code, elapsed) = e.hook(input, true);
        assert_eq!((out.as_str(), code), ("", want), "case {name}: {err:?}");
        assert!(!err.contains("NODE-FALLBACK"), "case {name}: {err:?}");
        if name == "busy-push" {
            assert!(
                err.contains("too risky") && err.contains("git-push") && err.contains("Retry"),
                "case {name}: held with the rule and a retry hint: {err:?}"
            );
        } else if want == 2 {
            assert!(err.contains("could not run the guards"), "case {name}: {err:?}");
        } else {
            assert!(err.contains("too busy") && err.contains("went through unchecked"), "case {name}: the session is told: {err:?}");
            let (_, again, code, _) = e.hook(input, true);
            assert_eq!(code, 0, "case {name}");
            assert!(again.is_empty(), "case {name}: told once per session: {again:?}");
            assert!(e.health_log().contains("dispatch_no_node_open"), "case {name}: logged: {}", e.health_log());
        }
        assert!(elapsed < common::scaled(Duration::from_secs(1)), "case {name} took {elapsed:?}");
    }
}

/// P0 2026-11-20, the live path: the dispatcher (`hook --event`) asked a daemon that shed the call (BUSY, a full queue). No check ran,
/// so the guard event follows the capacity path (open): the call passes with one notice, never "BLOCKED" by every fail-closed
/// safety guard's failure policy (before: git, command, merge-gate, api-guard and compact-declaration-guard each refused it). An ERR
/// reply still fails closed.
#[test]
fn the_dispatcher_lets_a_shed_guard_call_through_and_still_fails_closed_on_err() {
    use ah_engine::frame::{Kind, encode};
    for (name, reply, input, want) in
        [("busy", encode(Kind::Busy, ""), READ_IN, 0), ("busy-push", encode(Kind::Busy, ""), DENY_IN, 2), ("err", encode(Kind::Err, "boom"), DENY_IN, 2)]
    {
        let e = Env::new("disp-non-ok", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DISPATCH_IN_PROCESS", "0")]);
        fake_server(&e, move || Some(reply.clone()));
        let (out, err, code) = e.dispatch("PreToolUse", input);
        assert_eq!(code, want, "case {name}: out {out:?} err {err:?}");
        if name == "busy-push" {
            assert!(err.contains("too risky") && err.contains("git-push"), "case {name}: {err:?}");
            assert!(e.health_log().contains("dispatch_capacity_hold"), "case {name}: logged: {}", e.health_log());
        } else if want == 0 {
            assert!(!err.contains("BLOCKED") && err.contains("too busy"), "case {name}: {err:?}");
            assert!(e.health_log().contains("dispatch_no_node_open"), "case {name}: logged: {}", e.health_log());
        } else {
            assert!(!err.contains("too busy") && err.to_lowercase().contains("blocked"), "case {name}: out {out:?} err {err:?}");
        }
    }
}

/// Under load the daemon is there but late (no reply within the wait window): a never-allowed action (a force push) is still held,
/// with a reason and a retry hint, on the dispatcher and the engine-hook path; a read-only call passes.
#[test]
fn a_force_push_is_held_when_the_daemon_is_too_loaded_to_answer_and_a_read_passes() {
    let env = [
        ("AH_ENGINE_NOSPAWN", "1"),
        ("AH_ENGINE_DISPATCH_IN_PROCESS", "0"),
        ("AH_ENGINE_DEADLINE_MS", "150"),
        ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "300"),
        ("AH_ENGINE_SLOW_DOWN_N", "9"),
        ("AH_ENGINE_BREAKER_N", "9"),
    ];
    let e = Env::new("late-push", &env);
    fake_server(&e, || None); // never replies
    let (_, err, code) = e.dispatch("PreToolUse", DENY_IN);
    assert_eq!(code, 2, "dispatcher: a force push is held: {err:?}");
    assert!(err.contains("too risky") && err.contains("git-push"), "{err:?}");
    let (_, err, code) = e.dispatch("PreToolUse", READ_IN);
    assert_eq!(code, 0, "dispatcher: a read passes: {err:?}");
    let (_, err, code, _) = e.hook(DENY_IN, true);
    assert_eq!(code, 2, "engine hook: a force push is held: {err:?}");
    assert_eq!(e.hook(READ_IN, true).2, 0, "engine hook: a read passes");
}

/// #901: after `client.slow_down_n` late replies in a row the client writes the slow marker (a loaded daemon), never the down marker,
/// and while it holds every later call skips the daemon: a force push is still held there (dispatcher and `engine hook`), a read
/// passes. A daemon that is really down (the down marker) keeps passing every call (C9). Before the fix the streak wrote the down
/// marker and the force push sent in its window exited 0.
#[test]
fn a_force_push_in_the_slow_streak_window_is_held_and_a_down_marker_still_passes() {
    let env = [
        ("AH_ENGINE_NOSPAWN", "1"),
        ("AH_ENGINE_DISPATCH_IN_PROCESS", "0"),
        ("AH_ENGINE_DEADLINE_MS", "150"),
        ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "300"),
        ("AH_ENGINE_SLOW_DOWN_N", "2"),
        ("AH_ENGINE_BREAKER_N", "9"),
    ];
    let e = Env::new("slow-marker", &env);
    fake_server(&e, || None); // never replies
    for _ in 0..2 {
        assert_eq!(e.dispatch("PreToolUse", READ_IN).2, 0, "a late read passes");
    }
    assert!(e.eng().join("daemon.slow.until").is_file(), "the streak writes the slow marker");
    assert!(!e.eng().join("daemon.down.until").exists(), "a loaded daemon is not marked down");
    let (_, err, code) = e.dispatch("PreToolUse", DENY_IN);
    assert_eq!(code, 2, "dispatcher: a force push in the slow window is held: {err:?}");
    assert!(err.contains("too risky") && err.contains("git-push"), "{err:?}");
    assert_eq!(e.dispatch("PreToolUse", READ_IN).2, 0, "dispatcher: a read in the slow window passes");
    let (_, err, code, _) = e.hook(DENY_IN, true);
    assert_eq!(code, 2, "engine hook: a force push in the slow window is held: {err:?}");
    assert_eq!(e.hook(READ_IN, true).2, 0, "engine hook: a read in the slow window passes");
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap_or_default();
    assert!(log.contains("skipped_slow"), "the skip is told apart from a down skip: {log:?}");
    // really down: the down marker passes every call, a force push included (C9), and is never weighed as load
    std::fs::remove_file(e.eng().join("daemon.slow.until")).unwrap();
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() + 60_000;
    std::fs::write(e.eng().join("daemon.down.until"), until.to_string()).unwrap();
    assert_eq!(e.dispatch("PreToolUse", DENY_IN).2, 0, "dispatcher: a down daemon passes the call");
    assert_eq!(e.hook(DENY_IN, true).2, 0, "engine hook: a down daemon passes the call");
}

#[test]
fn engine_down_fails_open_quickly_with_or_without_fallback() {
    let e = Env::new("down", &[("AH_ENGINE_NOSPAWN", "1")]);
    // #885: a call in a hold class (a force push) is not let through: no verdict is not an allow, so it is held quickly (exit 2,
    // nothing ran). That first call finds no daemon can start and marks it down; from then on the down marker passes every call,
    // so a broken install never blocks every push (C9)
    let (out, err, code, dt) = e.hook(DENY_IN, false);
    assert_eq!((out.as_str(), code), ("", 2), "a force push is held when no daemon can answer: {err:?}");
    assert!(dt < common::scaled(Duration::from_secs(1)), "held at once, not after a wait: {dt:?}");
    let (out, _, code, dt) = e.hook(READ_IN, true);
    assert_eq!((out.as_str(), code), ("", 0));
    assert!(dt < common::scaled(Duration::from_secs(1)), "took {dt:?}");
    // P0 fail-open: no engine must not block a Claude Code hook, even for a guard event.
    let (out, _, code, _) = e.hook(READ_IN, false);
    assert_eq!((out.as_str(), code), ("", 0), "a guard event fails open when the daemon is unavailable");
    let quiet = r#"{"session_id":"s1","cwd":"/tmp","hook_event_name":"Notification","message":"hi"}"#;
    assert_eq!(e.hook(quiet, false).2, 0, "a non-guard event with no engine and no fallback stays the neutral no-op");
    // fallback unavailable (node missing) is the same plain allow
    let mut c = e.cmd();
    c.env("AH_ENGINE_NODE", "/nonexistent/node").args(["hook", "--fallback"]).arg(e.dir.join("fb.sh"));
    let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    assert!(o.stdout.is_empty() && o.status.success());
}

/// #229: an engine the client cannot reach passes the call through AND tells the session once (the C9 notice, same state file and text
/// as the launcher's), never a silent pass.
#[test]
fn engine_down_passes_through_and_tells_the_session_once() {
    // a read-only guard call: a hold-class call (a force push) is held instead of passed (#885, engine_down_fails_open_quickly_...)
    let e = Env::new("down-notice", &[("AH_ENGINE_NOSPAWN", "1")]);
    let (out, err, code, _) = e.hook(READ_IN, false);
    assert_eq!((out.as_str(), code), ("", 0));
    assert!(err.contains("did not answer this PreToolUse call") && err.contains("went through unchecked"), "the session hears it: {err:?}");
    let (_, again, code, _) = e.hook(READ_IN, false);
    assert_eq!(code, 0);
    assert!(again.is_empty(), "the same session is told once: {again:?}");
    let other = READ_IN.replace("\"s1\"", "\"s2\"");
    let (_, other_err, _, _) = e.hook(&other, false);
    assert!(other_err.contains("went through unchecked"), "a new session hears it again: {other_err:?}");
}

#[cfg(target_os = "macos")] // RLIMIT_NPROC counts processes only here (Linux counts threads too, which the client needs)
#[test]
fn a_daemon_that_cannot_be_forked_is_logged_with_its_errno() {
    // review finding 18: spawn_daemon dropped the fork error (`.spawn().ok()`), so EAGAIN left no trace
    let e = Env::new("nofork", &[]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let c = e.cmd();
    let envs: Vec<(std::ffi::OsString, std::ffi::OsString)> = c.get_envs().filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned()))).collect();
    let mut sh = crate::common::engine_command("/bin/sh");
    // a process limit below what this user already runs: every fork fails with EAGAIN, exec does not fork
    sh.args(["-c", "ulimit -u 1 2>/dev/null; exec \"$0\" hook", BIN]).envs(envs).env_remove("AH_ENGINE_NOSPAWN");
    let mut ch = sh.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
    ah_engine::discard::harmless(ch.wait());
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap_or_default();
    assert!(log.contains("spawn_fail\tos35"), "the failed fork is logged with EAGAIN: {log:?}");
}

#[test]
fn healthy_engine_answers_and_fallback_is_not_run() {
    let e = Env::new("good", &[]);
    e.warm();
    let (out, _, code, _) = e.hook(DENY_IN, true);
    assert_eq!(code, 0);
    assert!(out.contains("engine-blocked") && !out.contains("NODE-FALLBACK"), "{out}");
    // a valid "nothing to say" is an OK frame with an empty body: allowed, no fallback
    let (out, _, code, _) = e.hook(r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}"#, true);
    assert_eq!((out.as_str(), code), ("", 0));
}

// ---- 2. no hangs ------------------------------------------------------------------------------

#[test]
fn hung_engine_times_out_then_falls_back() {
    let requested_deadline_ms = 400;
    let effective_deadline_ms = clamped_num("client.deadline_ms", requested_deadline_ms);
    // the wait window equals the deadline (slow_fallback_max_ms 0): the call gives up at the clamped deadline
    let e = Env::new("hang", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DEADLINE_MS", "400"), ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "0")]);
    fake_server(&e, || None);
    // a read: a held call (a push, dispatch.capacity_hold) is a_force_push_is_held_when_the_daemon_is_too_loaded_to_answer_and_a_read_passes
    let (out, _, code, dt) = e.hook(READ_IN, true);
    println!("TIMING client hung-daemon wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((out.as_str(), code), ("", 0), "no reply in the window fails open; the Node hook does not run (the daemon may have processed the call)");
    // Gave up at the configured, clamped client deadline rather than waiting for the server's 30 s hang.
    assert!(dt >= Duration::from_millis(effective_deadline_ms) && dt < common::scaled(Duration::from_secs(1)), "took {dt:?}");
}

#[test]
fn default_client_deadline_is_under_one_second() {
    // the deadline (300 ms) is what a call waits when no wait window is configured
    let e = Env::new("hang2", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "0")]);
    fake_server(&e, || None);
    let (out, _, code, dt) = e.hook(READ_IN, true);
    assert_eq!((out.as_str(), code), ("", 0));
    assert!(dt >= Duration::from_millis(300) && dt < common::scaled(Duration::from_secs(1)), "took {dt:?}");
}

#[test]
fn wrapper_fails_open_under_one_second_with_no_daemon() {
    let _timing = wrapper_timing_lock();
    let e = Env::new_no_prime("wrapdown", &[("AH_ENGINE_NOSPAWN", "1")]);
    let (out, code, dt) = e.wrapper_hook(READ_IN);
    println!("TIMING wrapper no-daemon separate wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((out.as_str(), code), ("", 0));
    assert!(dt < common::scaled(Duration::from_secs(1)), "wrapper took {dt:?}");
}

#[test]
fn wrapper_fails_open_under_one_second_when_daemon_accepts_and_never_replies() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("wraphung", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "1")]);
    fake_server(&e, || None);
    let (out, code, dt) = e.wrapper_hook(READ_IN);
    println!("TIMING wrapper hung-daemon separate wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((code, out.as_str()), (0, ""), "no reply in the window fails open, no Node hook");
    assert!(dt < common::scaled(Duration::from_secs(1)), "wrapper took {dt:?}");
    settle_after_cold_slow(&e);
    assert!(e.fresh_slow_marker(), "hung wrapper did not write the slow marker");
    assert_eq!(e.spawn_attempt_count(), 0, "a slow daemon is never restarted");
}

#[test]
fn wrapper_deadline_clamps_high_env_override_and_keeps_lower_override() {
    let _timing = wrapper_timing_lock();
    let high = Env::new("wrapenvdeadline-high", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DEADLINE_MS", "5000"), ("AH_ENGINE_SLOW_DOWN_N", "1")]);
    fake_server(&high, || None);
    let (out, code, dt) = high.wrapper_hook(READ_IN);
    println!("TIMING wrapper hung-daemon env-deadline-5000-clamped wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((code, out.as_str()), (0, ""), "{code} {out}");
    assert!(dt < common::scaled(Duration::from_secs(1)), "wrapper took {dt:?}");
    settle_after_cold_slow(&high);
    assert!(high.fresh_slow_marker(), "wrapper killed client before it wrote the slow marker");
    assert_eq!(high.spawn_attempt_count(), 0, "a slow daemon is never restarted");

    let lower = Env::new("wrapenvdeadline-low", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DEADLINE_MS", "200"), ("AH_ENGINE_SLOW_DOWN_N", "1")]);
    fake_server(&lower, || None);
    let (out, code, dt) = lower.wrapper_hook(READ_IN);
    println!("TIMING wrapper hung-daemon env-deadline-200 wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((code, out.as_str()), (0, ""), "{code} {out}");
    assert!(dt < common::scaled(Duration::from_secs(1)), "wrapper took {dt:?}");
    lower.prime_defaults_cache();
    let (_, _, warm) = wrapper_once(&lower);
    assert!(warm < common::scaled(Duration::from_secs(3)), "warm wrapper took {warm:?}");
    assert!(lower.fresh_slow_marker(), "wrapper killed lower-deadline client before it wrote the slow marker");
    assert_eq!(lower.spawn_attempt_count(), 0, "a slow daemon is never restarted");
}

#[test]
fn twenty_parallel_wrappers_leave_no_clients_alive_after_two_seconds() {
    let _timing = wrapper_timing_lock();
    let e = Env::new_no_prime("wrap20", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "1")]);
    fake_server(&e, || None);
    let mut children: Vec<_> = (0..20)
        .map(|_| {
            let mut ch = e.wrapper_cmd().stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
            ch
        })
        .collect();
    // a daemon that shows no progress is failed open at the client deadline: no wrapper outlives two seconds
    let bound = Duration::from_secs(2);
    std::thread::sleep(bound);
    for ch in &mut children {
        assert!(ch.try_wait().unwrap().is_some(), "client pid {} still alive after {bound:?}", ch.id());
    }
    let hook_pids = e.invocation_pids_for("hook --event");
    for pid in &hook_pids {
        assert!(!alive(*pid), "ah-engine hook pid {pid} tied to {} still alive after {bound:?}", e.eng().display());
    }
    assert!(e.spawn_attempt_count() <= 1, "20 hung wrappers should have at most one spawn attempt");
    println!(
        "TIMING wrapper 20-concurrent survivors_after_2s=0 hook_survivors_after_2s=0 hook_invocations={} spawn_attempts={}",
        hook_pids.len(),
        e.spawn_attempt_count()
    );
}

#[test]
fn oversize_input_skips_engine_and_daemon_rejects_oversize_requests() {
    let e = Env::new("big", &[]);
    e.warm();
    let big = format!(r#"{{"hook_event_name":"PreToolUse","tool_input":{{"command":"{}"}}}}"#, "a".repeat(1_100_000));
    // the client never ships > 1 MiB to the engine, so a guard event it cannot send follows its infra failure mode (closed)
    let (out, err, code, _) = e.hook(&big, true);
    assert_eq!((out.as_str(), code), ("", 2), "{err:?}");
    assert!(err.contains("could not run the guards"), "{err:?}");
    let reply = raw_exchange(&e, &vec![b'x'; 1_200_000]);
    let (k, _) = ah_engine::frame::decode(&reply).unwrap();
    assert_eq!(k, ah_engine::frame::Kind::Err, "daemon refuses oversize requests");
    assert!(e.pid().is_some(), "and survives them");
}

#[test]
fn slow_sender_cannot_wedge_the_daemon() {
    let e = Env::new("slow", &[("AH_ENGINE_READ_MS", "300")]);
    e.warm();
    let mut s = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap();
    s.write_all(b"V 0.1.0\n{").unwrap(); // never finishes, never closes
    let t = Instant::now();
    let mut b = Vec::new();
    s.set_read_timeout(Some(common::scaled(Duration::from_secs(3)))).unwrap();
    ah_engine::discard::harmless(s.read_to_end(&mut b));
    // the 300 ms read deadline; if it were not enforced the read above would run to its own 3 s timeout
    assert!(t.elapsed() < common::scaled(Duration::from_millis(2900)), "read deadline not enforced: {:?}", t.elapsed());
    assert!(ah_engine::frame::decode(&b).is_ok(), "slow sender still gets a well-formed ERR frame");
    assert!(e.hook(DENY_IN, false).0.contains("engine-blocked"), "daemon still serves");
}

/// Launcher RCA side finding: the launcher's liveness probe connects and closes without a byte. The daemon used to run it as an
/// empty request on a worker and fail to write the reply (`reply write_failed: Broken pipe`, one log line and 6-40 ms each). A
/// connect-only probe is now recognised: counted in `probes`, never a request, never an error, never logged.
#[test]
fn a_connect_only_probe_is_counted_and_costs_no_request_error_or_log_line() {
    let e = Env::new("probe", &[]);
    e.warm();
    let before = e.status();
    // one at a time, as the launcher probes: each is handled before the next arrives (a burst past the queue is answered BUSY, which
    // is a different path)
    let seen = |e: &Env| {
        let st = e.status();
        st["probes"].as_u64().unwrap_or(0) + st["rejected_peers"].as_u64().unwrap_or(0)
    };
    for i in 1..=10 {
        drop(std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap());
        assert!(wait_for(|| seen(&e) >= i), "probe {i} never handled: {}", e.diag());
    }
    assert!(e.status()["probes"].as_u64() >= Some(1), "a handled probe is counted: {}", e.diag());
    let after = e.status();
    // a peer that closed before the accept may be dropped by the peer check instead (rejected_peers), so only a share is counted
    let calls = after["requests"].as_u64().unwrap() - before["requests"].as_u64().unwrap();
    assert!(calls >= 1, "the status calls count as requests");
    assert_eq!(after["errors"], before["errors"], "a probe is not an error request");
    assert_eq!(after["reply_write_errors"], before["reply_write_errors"], "{}", e.diag());
    assert!(!e.health_log().contains("write_failed"), "{}", e.diag());
}

// ---- 3. watchdog + breaker --------------------------------------------------------------------

/// R0 P0: a daemon killed right after its start was not restarted by the wrapper. The single-flight spawn lock outlived the
/// start it guarded (client.rs SpawnLock kept it for `client.spawn_lock_ttl_ms`), so every client in that window found the lock
/// held and skipped the spawn. The TTL is stretched here so the window covers the whole test: the daemon must free the lock
/// once it listens, and the first or second wrapper call after a `kill -9` must start a new daemon.
#[test]
fn wrapper_respawns_a_daemon_killed_right_after_its_start() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("kill9", &[("AH_ENGINE_SPAWN_LOCK_TTL_MS", "600000")]);
    let (code, _, _) = wrapper_once(&e);
    assert!(code == 0 || code == 2, "the first call waits for the cold daemon and may get its block (cold guard wait): {code}");
    assert!(wait_for(|| e.pid().is_some()), "the first wrapper call did not start a daemon{}", e.diag());
    let old = e.pid().unwrap();
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; the pid is this test's own daemon.
    unsafe { libc::kill(old as i32, libc::SIGKILL) };
    assert!(wait_for(|| !alive(old)), "kill -9 did not end the daemon");
    let mut calls = 0;
    let mut fresh = None;
    while calls < 2 && fresh.is_none() {
        calls += 1;
        let (code, _, dt) = wrapper_once(&e);
        // the engine answers a call itself: a fail-open pass-through (0) or, when a daemon is already back up, its guard verdict
        // (exit 2: the payload is a force push), never a hang or a Node hand-over
        assert!(code == 0 || code == 2, "wrapper call {calls} after kill -9 must pass through or be answered natively, got {code}");
        assert!(dt < common::scaled(Duration::from_secs(1)), "wrapper call {calls} after kill -9 took {dt:?}");
        fresh = wait_for(|| e.pid().is_some_and(|p| p != old)).then(|| e.pid().unwrap());
    }
    assert!(fresh.is_some(), "no new daemon after {calls} wrapper calls following kill -9{}", e.diag());
}

/// R0: after the daemon is killed, twenty wrapper calls at once must leave exactly ONE daemon running (an earlier lane had 56
/// engine processes alive at once). Counted from the process table: every `serve` process whose environment names this state directory.
#[test]
fn twenty_concurrent_wrapper_calls_after_a_kill_leave_exactly_one_daemon() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("storm20", &[("AH_HOOK_TIMEOUT_MS", "5000")]);
    let (code, _, _) = wrapper_once(&e);
    assert!(code == 0 || code == 2, "the first call waits for the cold daemon and may get its block (cold guard wait): {code}");
    assert!(wait_for(|| e.pid().is_some()), "the first wrapper call did not start a daemon{}", e.diag());
    let old = e.pid().unwrap();
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; the pid is this test's own daemon.
    unsafe { libc::kill(old as i32, libc::SIGKILL) };
    assert!(wait_for(|| !alive(old)), "kill -9 did not end the daemon");
    let children: Vec<_> = (0..20).map(|_| wrapper_child(&e)).collect();
    for ch in children {
        let o = ch.wait_with_output().unwrap();
        assert!(matches!(o.status.code(), Some(0) | Some(2)), "a wrapper call after the kill must fail open or fall back, got {:?}", o.status.code());
    }
    // A spawn storm shows up as late extra daemons, so the count is taken over a window, not once. A daemon of a throwaway state
    // directory ends once the client that started it is gone (`daemon.orphan_check_ms`: parent_gone), so the window must stay
    // shorter than that, and the answer is the most daemons seen at once.
    //
    // every `serve` process of THIS state directory (the daemon may fork away from the logged pid, so ask the process table). The
    // engine's own process table reads command lines and environments on both platforms (`ps -E` is BSD-only: procps on Linux
    // rejects it, which left this list empty there).
    let mine = e.eng().display().to_string();
    let mut table = ah_engine::procwatch::table::Table::new();
    let mut seen_at_once = 0;
    let mut daemons: Vec<u32> = Vec::new();
    let window = Instant::now();
    while window.elapsed() < Duration::from_millis(1200) {
        let rows = table.list();
        let mut now: Vec<u32> = rows
            .into_iter()
            .filter(|r| r.cmd.split_whitespace().any(|a| a == "serve"))
            .filter(|r| table.environ(r.pid).iter().any(|(k, v)| k == "AH_ENGINE_DIR" && *v == mine))
            .map(|r| r.pid)
            .collect();
        now.sort_unstable();
        now.dedup();
        if now.len() >= seen_at_once {
            seen_at_once = now.len();
            daemons = now;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(daemons.len(), 1, "exactly one daemon must be running, found {daemons:?}{}", e.diag());
    assert!(!daemons.contains(&old), "the killed daemon is not the one running: new daemon expected after 20 wrapper calls following kill -9{}", e.diag());
}

/// The start-up probe warm-up runs on its own thread after the socket is listening: a slow interpreter probe (a fake `python3` that
/// takes 3 s) must not delay the daemon's first reply, and once it finishes the answer is kept for the guards.
#[test]
fn the_probe_warm_up_never_slows_the_first_reply_and_fills_the_cache() {
    let e0 = Env::new("prewarm-dir", &[]);
    let bindir = e0.dir.join("fakebin");
    std::fs::create_dir_all(&bindir).unwrap();
    std::fs::write(bindir.join("python3"), "#!/bin/sh\nsleep 3\necho 'Python 3.13.0'\n").unwrap();
    std::fs::set_permissions(bindir.join("python3"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    drop(e0);
    let path = format!("{}:/usr/bin:/bin", crate::common::testtmp::path(format!("ah-r-prewarm-dir-{}", std::process::id())).join("fakebin").display());
    let e = Env::new("prewarm", &[("PATH", path.as_str()), ("AH_HOOK_TIMEOUT_MS", "5000")]);
    let fake = PathBuf::from(&path.split(':').next().unwrap());
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::write(fake.join("python3"), "#!/bin/sh\nsleep 3\necho 'Python 3.13.0'\n").unwrap();
    std::fs::set_permissions(fake.join("python3"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let _ = e.hook(DENY_IN, true);
    assert!(wait_for(|| e.pid().is_some()), "no daemon{}", e.diag());
    // the fake interpreter is still running its 3 s: the daemon answers at once
    let t = Instant::now();
    assert!(e.ctl("ping").is_some());
    assert!(t.elapsed() < common::scaled(Duration::from_millis(1500)), "ping took {:?} while the warm-up probe runs", t.elapsed());
    let (_, _, code, dt) = e.hook(DENY_IN, true);
    assert!(code == 0 || code == 2, "{code}");
    assert!(dt < common::scaled(Duration::from_secs(2)), "a guard call took {dt:?} while the warm-up probe runs");
    // after the probe finished, the kept answer shows in the memory registry
    assert!(
        wait_for(|| {
            fn kept(v: &serde_json::Value) -> bool {
                match v {
                    serde_json::Value::Object(m) => {
                        (m.get("name").and_then(|n| n.as_str()) == Some("spawn_probe") && m.get("bytes").and_then(|b| b.as_u64()).unwrap_or(0) > 0)
                            || m.values().any(kept)
                    }
                    serde_json::Value::Array(a) => a.iter().any(kept),
                    _ => false,
                }
            }
            e.ctl("status").and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).is_some_and(|v| kept(&v))
        }),
        "the warm-up kept no probe answer{}",
        e.diag()
    );
    ah_engine::discard::harmless(std::fs::remove_dir_all(fake.parent().unwrap().join("fakebin")));
}

/// The wrapper's cold-start kick (`client.cold_guard_kick_event`) names no hook: the engine answers it with nothing (exit 0, no
/// output, no deferral to Node) and the call starts the daemon.
#[test]
fn the_cold_start_kick_starts_the_daemon_and_decides_nothing() {
    let e = Env::new_no_prime("kick", &[("AH_HOOK_TIMEOUT_MS", "5000")]);
    let o = e
        .cmd()
        .args(["hook", "--event", "ColdStartKick", "--host", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut ch| {
            ch.stdin.take().unwrap().write_all(br#"{"hook_event_name":"ColdStartKick"}"#)?;
            ch.wait_with_output()
        })
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "the kick is a no-op, not a deferral: {}", String::from_utf8_lossy(&o.stderr));
    assert!(o.stdout.is_empty() && o.stderr.is_empty(), "the kick prints nothing: {:?} {:?}", o.stdout, o.stderr);
    assert!(wait_for(|| e.pid().is_some()), "the kick started no daemon{}", e.diag());
    assert!(!e.health_log().contains("dispatch_defer"), "the kick must not be logged as a deferral{}", e.diag());
}

/// R0 P0: on a fresh state directory the first wrapper calls started no daemon. The hook client, finding no snapshot cache,
/// parsed the defaults and then kept the last-known-good copy and healed (one synced write per defaults file) BEFORE it asked
/// the daemon: over a second, so the wrapper's watchdog killed it before the spawn. The client now leaves that copy to the
/// daemon it starts, so the copy is written after the spawn attempt. Timestamps, not timing: this holds on any machine load.
#[test]
fn a_cold_hook_client_starts_the_daemon_before_any_last_known_good_copy_is_written() {
    // a debug daemon on a loaded machine can take longer to start than the shipped slow window this guard call waits within
    let e = Env::new_no_prime("coldorder", &[("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "15000")]);
    let o = e
        .cmd()
        .args(["hook", "--event", "PreToolUse", "--host", "claude"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut ch| {
            ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes())?;
            ch.wait()
        })
        .unwrap();
    // DENY_IN never passes on a cold start: the daemon's block when it answers within client.cold_guard_wait_ms, else the client's hold.
    // Which of the two is not judged here (a debug daemon can start slower than that wait); the wrapper test below pins the daemon's block.
    assert_eq!(o.code(), Some(2), "a cold guard call is blocked or held, never an empty allow{}", e.diag());
    assert!(wait_for(|| e.pid().is_some()), "the cold call started no daemon{}", e.diag());
    let stamp =
        || std::fs::read_dir(e.eng().join("defaults.lkg")).ok()?.flatten().find_map(|d| std::fs::metadata(d.path().join("STAMP")).ok()?.modified().ok());
    assert!(wait_for(|| stamp().is_some()), "the daemon kept no last-known-good copy{}", e.diag());
    let stamp_ms = stamp().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let log = e.health_log();
    let spawn_ms: u64 = log
        .lines()
        .find(|l| l.contains("\tclient_spawn_attempt\t"))
        .and_then(|l| l.split('\t').next()?.parse().ok())
        .unwrap_or_else(|| panic!("no spawn attempt logged{}", e.diag()));
    assert!(stamp_ms >= spawn_ms, "the client wrote the last-known-good copy ({stamp_ms}) before it started the daemon ({spawn_ms})");
}

/// The same through the wrapper: the first call on a fresh state directory leaves a daemon starting. The wrapper deadline is
/// widened (the test-only knob) because this debug build parses the defaults several times slower than a release build, and
/// machine load slows it further; the ordering itself is pinned by the test above.
#[test]
fn a_cold_first_wrapper_call_starts_the_daemon() {
    let _timing = wrapper_timing_lock();
    let mut e = Env::new_no_prime("cold1", &[("AH_HOOK_TIMEOUT_MS", "5000"), ("AH_HOOK_TIMEOUT_S", "30")]);
    // This debug-build daemon needs ~2.7 s from a cold state to bind its socket, longer than the shipped client.cold_guard_wait_ms
    // (2000, sized for a release build's ~0.6 s), so against the shipped value the wait legitimately ends and the wrapper fails open
    // (rc 0). The assertion below stays strict; only the wait cap is widened, in a private copy of the engine config (the shipped
    // file is untouched), so the test measures the kick/wait/decision path and not the debug build's speed. The hook timeout (AH_HOOK_TIMEOUT_S) is
    // widened with it: the wait never exceeds what that timeout leaves after the 5 s engine attempt.
    let root = e.dir.join("plugin");
    copy_dir(&plugin_root().join("engine"), &root.join("engine"));
    let toml = root.join("engine/defaults/engine.toml");
    let src = std::fs::read_to_string(&toml).unwrap();
    let marker = "[client.cold_guard_wait_ms]";
    let at = src.find(marker).expect("client.cold_guard_wait_ms present");
    let rest = &src[at..];
    let val = rest.find("\nvalue = 2000\n").expect("cold_guard_wait_ms value is 2000");
    let patched = format!("{}{}{}", &src[..at], &rest[..val], rest[val..].replacen("value = 2000", "value = 10000", 1));
    std::fs::write(&toml, patched).unwrap();
    for k in ["AH_ENGINE_PLUGIN_ROOT", "CLAUDE_PLUGIN_ROOT"] {
        e.extra.push((k.to_string(), root.display().to_string()));
    }
    let o = wrapper_child(&e).wait_with_output().unwrap();
    let (code, out, err) = (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // a guard event no longer runs against a daemon that is still starting: the wrapper kicks it, waits for the socket
    // (client.cold_guard_wait_ms) and returns the engine's real decision (DENY_IN is a block). The engine answers a Claude
    // PreToolUse block in either host form: a JSON `decision: block` on stdout, or exit 2 with the reason on stderr (the shipped
    // git check, which answers this force push before the test rule, uses the second). The wrapper's own fail-closed exit 2
    // (no engine answer) is not the engine's decision, and neither is a Node fallback answer.
    assert_eq!(code, 2, "a cold first guard call waits for the daemon and gets its decision: stdout={out} stderr={err}");
    let engine_block = out.contains("\"decision\":\"block\"") || (!err.trim().is_empty() && !err.contains("fail closed") && !err.contains("too risky"));
    assert!(engine_block, "a cold first guard call gets the engine's block: stdout={out} stderr={err}");
    let invocations = std::fs::read_to_string(e.invocation_log()).unwrap_or_default();
    assert!(invocations.lines().any(|l| l.contains("--event PreToolUse")), "the engine answered the guard call itself: {invocations}");
    assert_eq!(e.status()["health"]["fallbacks"]["total"], 0, "no Node fallback answered the cold guard call{}", e.diag());
    assert!(wait_for(|| e.pid().is_some()), "no daemon after the first cold wrapper call{}", e.diag());
}

/// T-1181: an engine whose `~/Documents` (of its isolated home) does not open until a pipe gets a writer, which none does: the
/// stand-in for an unanswered macOS privacy prompt. Returns the engine and a project folder in it.
fn blocked_documents(tag: &str) -> (Env, PathBuf) {
    let pipe = PathBuf::from("/tmp").join(format!("ah-r-{tag}-{}.answer", std::process::id()));
    ah_engine::discard::harmless(std::fs::remove_file(&pipe));
    assert!(Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let e = Env::new(tag, &[("AH_ENGINE_TEST_FS_HOLD", pipe.to_str().unwrap())]);
    let project = e.dir.join("home/Documents/proj");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    (e, project)
}

/// A PreToolUse Bash payload for `command` run in `cwd`.
fn bash_in(command: &str, cwd: &Path) -> String {
    bash_as("s-fsg", command, cwd)
}

/// [`bash_in`] in the session `session`.
fn bash_as(session: &str, command: &str, cwd: &Path) -> String {
    serde_json::json!({"hook_event_name": "PreToolUse", "session_id": session, "tool_name": "Bash", "tool_input": {"command": command}, "cwd": cwd}).to_string()
}

#[test]
fn calls_on_a_script_in_a_blocked_folder_leave_the_same_daemon_running() {
    let (e, project) = blocked_documents("fsg");
    e.warm();
    let old = e.pid().unwrap();
    for i in 0..10 {
        // a session each: an advisory told once is not repeated to the same one
        let (out, err, _) = e.dispatch("PreToolUse", &bash_as(&format!("s-fsg-{i}"), "./run.sh", &project));
        assert_eq!(e.pid(), Some(old), "call {i} restarted the daemon: {out} {err}{}", e.diag());
        assert!(format!("{out}{err}").contains("not letting ah-engine read ~/Documents"), "call {i}: {out} {err}{}", e.diag());
    }
}

#[test]
fn a_push_in_a_blocked_repository_is_refused_and_another_project_is_still_checked() {
    let (e, project) = blocked_documents("fsp");
    let other = e.dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git").args(args).current_dir(&other).env("HOME", e.dir.join("home")).status().unwrap().success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q"]);
    let credit = concat!("x\n\nCo-Authored", "-By: Claude <noreply@anthropic.com>");
    git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", credit]);
    e.warm();
    let (out, err, code) = e.dispatch("PreToolUse", &bash_in("git push", &project));
    assert_eq!(code, 2, "{out} {err}{}", e.diag());
    assert!(format!("{out}{err}").contains("could not be read"), "{out} {err}");
    // the common form: a session outside the folder, a `cd` into it
    let (out, err, code) = e.dispatch("PreToolUse", &bash_in("cd ~/Documents/proj && git push", &other));
    assert_eq!(code, 2, "{out} {err}{}", e.diag());
    assert!(format!("{out}{err}").contains("could not be read"), "{out} {err}");
    let (out, err, code) = e.dispatch("PreToolUse", &bash_in("git push", &other));
    assert_eq!(code, 2, "{out} {err}{}", e.diag());
    assert!(!format!("{out}{err}").contains("could not be read"), "{out} {err}");
}

/// T-1213: a folder macOS refuses is no lookup that ran out of time. A call that can reach a remote stays refused with the text that
/// names the folder (T-1181); any other lookup there says nothing, as before, and "try again" is never said.
#[test]
fn a_git_lookup_in_a_blocked_folder_is_not_taken_for_one_without_an_answer() {
    let (e, project) = blocked_documents("fsu");
    e.warm();
    let unsure = ah_engine::defaults::text("git.lookup_cut_error");
    for command in ["git lfs push origin main", "git flow init"] {
        let (out, err, code) = e.dispatch("PreToolUse", &bash_in(command, &project));
        let said = format!("{out}{err}");
        assert_eq!(code, 2, "{command}: {said}{}", e.diag());
        assert!(said.contains("could not be read") && said.contains("~/Documents") && !said.contains(unsure), "{command}: {said}");
    }
    let (out, err, _) = e.dispatch("PreToolUse", &bash_in("git commit --amend --no-edit && rm -rf build", &project));
    assert!(!format!("{out}{err}").contains(unsure), "{out} {err}{}", e.diag());
}

/// Runs git in `dir` with the engine's isolated home.
fn git_in(e: &Env, dir: &Path, args: &[&str]) {
    let ok = Command::new("git").args(args).current_dir(dir).env("HOME", e.dir.join("home")).status().unwrap().success();
    assert!(ok, "git {args:?}");
}

/// A Stop with work in the transcript and a progress file in a blocked project: the session index is not written there (a write
/// never runs on a helper, so it must not be tried), and the same daemon answers. The same Stop in another project writes it.
#[test]
fn a_stop_in_a_blocked_project_appends_nothing_and_keeps_the_daemon() {
    let (e, project) = blocked_documents("fsa");
    let other = e.dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let today = Command::new("date").args(["-u", "+%F"]).output().unwrap();
    let today = String::from_utf8_lossy(&today.stdout).trim().to_string();
    let stop = |sid: &str, cwd: &Path| {
        git_in(&e, cwd, &["init", "-q"]);
        let progress = cwd.join(".anti-hall/progress").join(&today);
        std::fs::create_dir_all(&progress).unwrap();
        std::fs::write(progress.join(format!("{sid}.md")), "- step\n").unwrap();
        let edit = serde_json::json!({"type": "assistant", "timestamp": format!("{today}T00:00:00.000Z"), "message": {"role": "assistant",
            "content": [{"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": cwd.join("a.rs")}}]}});
        let transcript = e.dir.join(format!("{sid}.jsonl"));
        std::fs::write(&transcript, format!("{edit}\n")).unwrap();
        serde_json::json!({"hook_event_name": "Stop", "session_id": sid, "cwd": cwd, "transcript_path": transcript}).to_string()
    };
    let (blocked, open) = (stop("s-blocked", &project), stop("s-open", &other));
    e.warm();
    let old = e.pid().unwrap();
    e.dispatch("Stop", &open);
    assert!(other.join(".anti-hall/progress/INDEX.md").exists(), "the control call did not reach the index write{}", e.diag());
    let (out, err, _) = e.dispatch("Stop", &blocked);
    assert_eq!(e.pid(), Some(old), "{out} {err}{}", e.diag());
    assert!(!project.join(".anti-hall/progress/INDEX.md").exists(), "a write was made in a blocked place: {out} {err}{}", e.diag());
}

/// A project reached through a link is in the folder it leads to.
#[test]
fn a_script_in_a_linked_project_folder_is_held_as_blocked() {
    let (e, project) = blocked_documents("fsl");
    let link = e.dir.join("link");
    std::os::unix::fs::symlink(&project, &link).unwrap();
    e.warm();
    let old = e.pid().unwrap();
    let (out, err, _) = e.dispatch("PreToolUse", &bash_in("./run.sh", &link));
    assert_eq!(e.pid(), Some(old), "{out} {err}{}", e.diag());
    assert!(format!("{out}{err}").contains("not letting ah-engine read ~/Documents"), "{out} {err}{}", e.diag());
}

/// The engine's whole answer to `npm publish` run in `cwd`. Sent as a rules request (`hook` without `--event`): the regex rules,
/// and with them the project layers, are applied to that request only, never to a `--event` dispatch.
fn publish_answer(e: &Env, cwd: &Path) -> String {
    let (out, err, code, _) = e.hook(&bash_in("npm publish", cwd), false);
    format!("{code} {out} {err}")
}

/// Checks that the project rule of `cwd` is not in force and that this is because its folder is blocked, opens the folder, and
/// waits for the rule. Returns the writer that keeps the folder open.
fn rule_applies_after_the_answer(e: &Env, cwd: &Path) -> std::fs::File {
    let first = publish_answer(e, cwd);
    assert!(!first.contains("no publish"), "the layer was read while its folder is blocked: {first}{}", e.diag());
    assert!(wait_for(|| e.health_log().contains("fsgate_blocked")), "the folder was never found blocked: {first}{}", e.diag());
    let writer = approve(e);
    let mut last = String::new();
    let applied = wait_for(|| {
        last = publish_answer(e, cwd);
        last.contains("no publish")
    });
    assert!(applied, "the project rule never applied after the answer; first answer: {first}; last answer: {last}{}", e.diag());
    writer
}

/// The rules of a project in a blocked folder are not remembered as absent: they apply once the folder opens.
#[test]
fn the_project_layer_of_a_blocked_folder_applies_after_the_approval() {
    let (e, project) = blocked_documents("fsr");
    git_in(&e, &project, &["init", "-q"]);
    let rules = project.join(".anti-hall/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("p.toml"), "[[rules]]\nid = \"p-publish\"\npattern = \"npm publish\"\naction = \"deny\"\nmessage = \"no publish\"\n").unwrap();
    e.warm();
    let old = e.pid().unwrap();
    let _writer = rule_applies_after_the_answer(&e, &project);
    assert_eq!(e.pid(), Some(old), "the daemon restarted{}", e.diag());
}

/// One commit in `project` and a linked worktree of it at `at`.
fn linked_worktree(e: &Env, project: &Path, at: &Path) {
    git_in(e, project, &["init", "-q"]);
    git_in(e, project, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "--allow-empty", "-q", "-m", "init"]);
    git_in(e, project, &["worktree", "add", "-q", at.to_str().unwrap()]);
}

/// The pipe of a [`blocked_documents`] engine: a writer on it releases every held open, and dropping it holds the next ones again.
/// Opened for reading too: a write-only open waits for a reader, so with no helper held it would hang the test.
fn approve(e: &Env) -> std::fs::File {
    let answer = e.extra.iter().find(|(k, _)| k == "AH_ENGINE_TEST_FS_HOLD").map(|(_, v)| v.clone()).unwrap();
    std::fs::OpenOptions::new().read(true).write(true).open(answer).unwrap()
}

/// A linked worktree names its repository in a `.git` file. While that file is blocked the rules last read for the worktree stay.
#[test]
fn the_rules_of_a_linked_worktree_stay_while_its_git_file_is_blocked() {
    let (e, project) = blocked_documents("fsk");
    let wt = project.parent().unwrap().join("wt");
    linked_worktree(&e, &project, &wt);
    std::fs::write(wt.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    let rules = wt.join(".anti-hall/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("p.toml"), "[[rules]]\nid = \"p-publish\"\npattern = \"npm publish\"\naction = \"deny\"\nmessage = \"no publish\"\n").unwrap();
    e.warm();
    let old = e.pid().unwrap();
    drop(rule_applies_after_the_answer(&e, &wt));
    // past layers.recheck_ms: the root and the layer are looked at again, against a folder that no longer opens
    std::thread::sleep(Duration::from_millis(1000));
    let (out, err, _) = e.dispatch("PreToolUse", &bash_as("s-fsk-again", "./run.sh", &wt));
    assert!(format!("{out}{err}").contains("not letting ah-engine read ~/Documents"), "the folder is not blocked again: {out} {err}{}", e.diag());
    let kept = publish_answer(&e, &wt);
    assert!(kept.contains("no publish"), "the project rule lapsed while the folder is blocked: {kept}{}", e.diag());
    assert_eq!(e.pid(), Some(old), "the daemon restarted{}", e.diag());
}

/// A linked worktree outside, its git directory in a blocked place: the Primary's identity is not known, so an edit inside a live
/// lane goes through; after the approval the same daemon knows it (nothing was remembered as "not a repository") and holds it.
#[test]
fn an_edit_from_a_linked_worktree_is_held_once_its_blocked_git_dir_opens() {
    let (e, project) = blocked_documents("fsw");
    let home = std::fs::canonicalize(e.dir.join("home")).unwrap();
    let project = std::fs::canonicalize(project).unwrap();
    let (wt, lane) = (home.join("wt"), home.join("ws-1"));
    linked_worktree(&e, &project, &wt);
    std::fs::create_dir_all(&lane).unwrap();
    let key = ah_engine::meshw::ident::repo_key_for_worktree(project.to_str().unwrap()).unwrap().unwrap();
    let summaries = home.join(".anti-hall/devswarm/summaries");
    std::fs::create_dir_all(&summaries).unwrap();
    let summary = serde_json::json!({"workspaces": {"LEAD1": {"id": "LEAD1", "worktreePath": lane, "gates": {}, "working_on": "work"}}});
    std::fs::write(summaries.join(format!("{key}.json")), summary.to_string()).unwrap();
    let edit = serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s-fsw", "tool_name": "Edit", "cwd": wt,
        "tool_input": {"file_path": lane.join("src/a.rs"), "old_string": "a", "new_string": "b"}})
    .to_string();
    e.warm();
    let old = e.pid().unwrap();
    // chain_of_command.msg_edit_what; a long order is cut on the block line and saved whole in the details file
    let held = || {
        let (out, err, _) = e.dispatch("PreToolUse", &edit);
        let details = std::fs::read_dir(home.join(".anti-hall/block-details"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| std::fs::read_to_string(f.path()).ok())
            .collect::<String>();
        format!("{out}{err}{details}").contains("a live lane")
    };
    assert!(!held(), "the identity was answered from a blocked git directory{}", e.diag());
    assert_eq!(e.pid(), Some(old), "{}", e.diag());
    let _writer = approve(&e);
    assert!(wait_for(held), "the edit was never held after the answer{}", e.diag());
    assert_eq!(e.pid(), Some(old), "the daemon restarted{}", e.diag());
}

#[test]
fn stalled_loop_triggers_clean_exit_and_next_client_respawns() {
    let e = Env::new("stall", &[("AH_ENGINE_STALL_MS", "500"), ("AH_ENGINE_WATCHDOG_TICK_MS", "100")]);
    e.warm();
    let old = e.pid().unwrap();
    let _ = e.ctl("stall 3000"); // wedges the accept loop for 3 s
    assert!(wait_for(|| !alive(old)), "watchdog must end the stalled daemon");
    assert!(std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap().contains("watchdog"));
    e.warm(); // next client respawns
    assert_ne!(e.pid().unwrap(), old);
}

#[test]
fn native_sleep_identifies_the_check_and_host_and_does_not_wait_for_a_hung_sampler() {
    let mut e = Env::new_no_prime("wst", &[("AH_ENGINE_STUCK_MS", "600"), ("AH_ENGINE_WATCHDOG_TICK_MS", "100")]);
    let root = e.dir.join("plugin");
    copy_dir(&plugin_root().join("engine"), &root.join("engine"));
    for k in ["AH_ENGINE_PLUGIN_ROOT", "CLAUDE_PLUGIN_ROOT"] {
        e.extra.push((k.into(), root.display().to_string()));
    }
    let check = root.join("engine/logic/command.js");
    let body = std::fs::read_to_string(&check).unwrap();
    let marker = "function decide(p, opts, event) {";
    assert!(body.contains(marker));
    std::fs::write(check, body.replacen(marker, &format!("{marker} ah.sleep(5000);"), 1)).unwrap();
    // The sampler signals that it actually started. It cannot finish before
    // the watchdog's independent forced exit unless its group is killed.
    let settings = root.join("engine/defaults/engine.toml");
    let mut text = std::fs::read_to_string(&settings).unwrap();
    let mark = e.dir.join("sampler-started");
    let from = text.find("[daemon.stack_tool]").unwrap();
    let start = from + text[from..].find("value = ").unwrap();
    let end = start + text[start..].find('\n').unwrap();
    text.replace_range(start..end, &format!(r#"value = ["/bin/sh", "-c", 'touch "$1"; sleep 30', "sampler", "{}"]"#, mark.display()));
    std::fs::write(settings, text).unwrap();
    e.prime_defaults_cache();
    e.warm();
    let old = e.pid().unwrap();
    let input = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"echo private-sentinel"}}"#;
    let _ = e.dispatch("PreToolUse", input);
    assert!(wait_for(|| !alive(old)), "stuck native call must end the daemon{}", e.diag());
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap();
    let line = log.lines().find(|s| s.contains(" stuck ") && s.contains("check=command ")).unwrap_or_else(|| panic!("no command trip{}", e.diag()));
    for field in ["D PreToolUse", "host=sleep ", &format!("request={old}-"), "beat_cpu_us=", "trip_cpu_us=", "stack_target="] {
        assert!(line.contains(field), "{field} absent from {line}");
    }
    assert!(!line.contains("private-sentinel"), "{line}");
    assert!(mark.exists(), "sampler never ran: {line}");
    let duration = mark.metadata().unwrap().modified().unwrap().elapsed().unwrap();
    eprintln!("{line} sampler start to observed exit {duration:?}");
    assert!(duration < common::scaled(Duration::from_secs(4)), "forced exit waited for the sampler");
}

#[test]
fn stuck_worker_triggers_exit() {
    let e = Env::new("stuck", &[("AH_ENGINE_STUCK_MS", "400"), ("AH_ENGINE_WATCHDOG_TICK_MS", "100")]);
    e.warm();
    let old = e.pid().unwrap();
    let h = std::thread::spawn({
        let mut c = e.cmd();
        move || {
            ah_engine::discard::harmless(c.args(["ctl", "sleep 20000"]).output());
        }
    });
    assert!(wait_for(|| !alive(old)), "stuck worker must end the daemon");
    drop(h);
    e.warm();
}

#[test]
fn a_worker_stuck_during_a_drain_still_ends_the_daemon() {
    // review finding 1: once draining, the watchdog skipped its checks and a clean drain had no exit timer, so a worker
    // stuck during a drain kept the daemon alive (holding the lock, its socket already removed) until the request ended
    let e = Env::new("stuckdrain", &[("AH_ENGINE_STUCK_MS", "1500"), ("AH_ENGINE_WATCHDOG_TICK_MS", "100")]);
    e.warm();
    let old = e.pid().unwrap();
    let h = std::thread::spawn({
        let mut c = e.cmd();
        move || {
            ah_engine::discard::harmless(c.args(["ctl", "sleep 30000"]).output());
        }
    });
    std::thread::sleep(Duration::from_millis(300)); // the sleep request is on a worker
    assert_eq!(e.ctl("stop").as_deref(), Some("ok"), "stop begins a clean drain");
    let t = Instant::now();
    while alive(old) && t.elapsed() < common::scaled(Duration::from_secs(12)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(old), "a drain with a stuck worker must still end the daemon (it lived {:?})", t.elapsed());
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap();
    assert!(log.contains("\tstuck\t") && (log.contains("\texit\tforced\t") || log.contains("\texit\torphaned\tsocket_gone")), "{log}");
    h.join().unwrap();
}

#[test]
fn a_start_that_gives_up_on_a_held_lock_with_no_daemon_says_why() {
    // review finding 1: a start that found the lock held and no daemon answering gave up in silence
    let e = Env::new("heldlock", &[]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(e.eng().join("e.sock.lock")).unwrap();
    // SAFETY: `lock` is an open file owned by this test; flock takes only its descriptor and a flag.
    assert_eq!(unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    assert_eq!(e.cmd().arg("serve").status().unwrap().code(), Some(0), "giving up on the lock is not an error exit");
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap_or_default();
    assert!(log.contains("lock_wait\tno_daemon"), "the give-up must be logged: {log:?}");
    drop(lock);
}

/// CPU seconds a process has used, from `ps` (`[[dd-]hh:]mm:ss[.cc]` on both macOS and Linux).
fn cpu_secs(pid: u32) -> f64 {
    let o = Command::new("ps").args(["-o", "time=", "-p", &pid.to_string()]).output().unwrap();
    let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let t = t.rsplit('-').next().unwrap_or("").to_string();
    t.split(':').fold(0.0, |acc, part| acc * 60.0 + part.parse::<f64>().unwrap_or(0.0))
}

#[test]
fn a_full_descriptor_table_backs_the_accept_loop_off_instead_of_spinning() {
    // review finding 5: `while let Ok(..) = accept()` dropped EMFILE and went straight back to poll, which fired again at
    // once for the still-pending connection: the accept loop spun at full CPU until a descriptor freed up
    let e = Env::new("emfile", &[("AH_ENGINE_WORKERS", "1"), ("AH_ENGINE_QUEUE", "1000"), ("AH_ENGINE_NOSPAWN", "1")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    // the daemon under a small descriptor limit (a child-process rlimit, so the test process keeps its own)
    let c = e.cmd();
    let envs: Vec<(std::ffi::OsString, std::ffi::OsString)> = c.get_envs().filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned()))).collect();
    let mut sh = crate::common::engine_command("/bin/sh");
    sh.args(["-c", "ulimit -n 48 && exec \"$0\" serve", BIN]).envs(envs).env_remove("AH_ENGINE_NOSPAWN");
    let mut daemon = sh.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    assert!(wait_for(|| e.pid().is_some()), "daemon never came up under the descriptor limit");
    let pid = e.pid().unwrap();
    let busy = std::thread::spawn({
        let mut c = e.cmd();
        move || {
            ah_engine::discard::harmless(c.args(["ctl", "sleep 4000"]).output());
        }
    });
    std::thread::sleep(Duration::from_millis(300)); // the only worker is asleep: accepted connections stay queued
    let mut held = Vec::new();
    for _ in 0..100 {
        if let Ok(s) = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")) {
            ah_engine::discard::harmless(s.shutdown(std::net::Shutdown::Write));
            held.push(s);
        }
    }
    let before = cpu_secs(pid);
    std::thread::sleep(Duration::from_secs(2));
    let used = cpu_secs(pid) - before;
    assert!(used < 1.0, "the accept loop spun on EMFILE: {used:.2}s of CPU in 2s");
    drop(held);
    ah_engine::discard::harmless(busy.join());
    assert!(
        wait_for(|| e.ctl("status").and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).is_some_and(|v| v["accept_errors"].as_u64() > Some(0))),
        "the failed accepts are counted"
    );
    let log = || std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap_or_default();
    assert!(wait_for(|| log().contains("accept\trecovered")), "the failed accepts are logged once a descriptor frees up: {}", log());
    drop(e.ctl("stop"));
    ah_engine::discard::harmless(daemon.wait());
}

#[test]
fn a_wedged_daemon_is_marked_down_only_after_a_streak_of_slow_replies() {
    // one slow call is not a down daemon (R0 P0); client.slow_down_n in a row are: those calls fail open (no Node hook), then
    // later clients skip the daemon and nothing is respawned.
    let e = Env::new(
        "slowok",
        &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DEADLINE_MS", "150"), ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "700"), ("AH_ENGINE_BREAKER_N", "3")],
    );
    std::fs::create_dir_all(e.eng()).unwrap();
    let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let mut b = Vec::new();
                ah_engine::discard::harmless(s.read_to_end(&mut b));
                if b.starts_with(b"CTL ping") {
                    ah_engine::discard::harmless(s.write_all(&ah_engine::frame::encode(ah_engine::frame::Kind::Ok, "pong 0.1.0 1")));
                } else {
                    std::thread::sleep(Duration::from_secs(5)); // a slow request
                }
            });
        }
    });
    let n = ah_engine::defaults::num("client.slow_down_n");
    for i in 0..n {
        assert_eq!(e.hook(DENY_IN, true).0, "", "slow call {i} fails open without running its Node hook");
        assert_eq!(e.fresh_slow_marker(), i == n - 1, "the slow marker appears with slow reply number {n} (client.slow_down_n), not before (call {i})");
    }
    assert_eq!(e.hook(DENY_IN, true).0, "", "a marked-down daemon is skipped");
    assert_eq!(e.spawn_attempt_count(), 0, "a slow daemon is never restarted");
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap_or_default();
    assert!(log.contains("client_slow") && !log.contains("client_spawn_attempt"), "{log}");
}

#[test]
fn a_non_slow_reply_between_slow_ones_breaks_the_slow_streak() {
    // Codex delta F5: slow, BUSY, slow with slow_down_n = 2 is not two slow replies in a row; the completed BUSY reply clears the streak
    let e = Env::new(
        "slowbusy",
        &[
            ("AH_ENGINE_NOSPAWN", "1"),
            ("AH_ENGINE_DEADLINE_MS", "150"),
            ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "700"),
            ("AH_ENGINE_SLOW_DOWN_N", "2"),
            ("AH_ENGINE_BREAKER_N", "9"),
        ],
    );
    std::fs::create_dir_all(e.eng()).unwrap();
    let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut s = s;
                let mut b = Vec::new();
                ah_engine::discard::harmless(s.read_to_end(&mut b));
                if b.starts_with(b"CTL ping") {
                    ah_engine::discard::harmless(s.write_all(&ah_engine::frame::encode(ah_engine::frame::Kind::Ok, "pong 0.1.0 1")));
                } else if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                    ah_engine::discard::harmless(s.write_all(&ah_engine::frame::encode(ah_engine::frame::Kind::Busy, "busy")));
                } else {
                    std::thread::sleep(Duration::from_secs(5)); // a slow request
                }
            });
        }
    });
    for (i, want_down) in [(0, false), (1, false), (2, false)] {
        let (out, err, code, _) = e.hook(READ_IN, true);
        // a slow call fails open; the completed BUSY reply is load shedding, so its guard call follows the capacity path (open, P0 2026-11-20)
        assert_eq!((out.as_str(), code), ("", 0), "call {i}: {err:?}");
        assert!(!err.contains("could not run the guards"), "call {i}: {err:?}");
        assert_eq!(e.fresh_down_marker(), want_down, "slow, BUSY, slow must not mark the daemon down (call {i})");
    }
    // two slow replies in a row still do (the streak itself works)
    assert_eq!(e.hook(DENY_IN, true).0, "");
    assert!(e.fresh_slow_marker() && !e.fresh_down_marker(), "two consecutive slow replies mark the daemon slow, never down (#901)");
}

#[test]
fn wrapper_returns_the_guards_block_when_the_daemon_is_slow() {
    // Codex delta F1: a daemon that answers a deny after the client deadline: the client keeps waiting for that reply and the wrapper
    // lets it (client.slow_fallback_max_ms) and returns the block, not kills it at the fail-fast budget and allows
    let _timing = wrapper_timing_lock();
    let diag = format!("/tmp/ah-r-slowblock-{}/wrapper.diag", std::process::id());
    let e = Env::new("slowblock", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9"), ("AH_ENGINE_WRAPPER_DIAG", diag.as_str())]);
    fake_server(&e, || {
        std::thread::sleep(Duration::from_millis(800)); // a deny that arrives after client.deadline_ms
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}late deny", ah_engine::hookio::EXIT2)))
    });
    let max_ms = clamped_num("client.slow_fallback_max_ms", 3000);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), true); // a daemon that is working: its progress age stays under client.progress_stale_ms
    let (out, code, dt) = e.wrapper_hook(DENY_IN);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    println!("TIMING wrapper slow-daemon-delayed-deny wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!(
        code,
        2,
        "a delayed deny through the wrapper must block, not allow: out={out:?} diag={:?} log={}",
        std::fs::read_to_string(&diag),
        e.health_log()
    );
    assert!(dt < common::scaled(Duration::from_millis(max_ms)), "slow-daemon call took {dt:?}, bound is client.slow_fallback_max_ms = {max_ms} ms");
    // a daemon that is merely absent keeps the fail-fast budget: the force push is held at once (#885: no verdict is not an allow)
    let down = Env::new("slowblock-down", &[("AH_ENGINE_NOSPAWN", "1")]);
    let (_, code, dt) = down.wrapper_hook(DENY_IN);
    assert_eq!(code, 2);
    assert!(dt < common::scaled(Duration::from_secs(1)), "an absent daemon still fails fast: {dt:?}");
}

#[test]
fn an_ok_reply_that_decides_nothing_fails_a_guard_event_closed_at_once() {
    // The daemon answers OK with no decided answer for any entry. There is no Node hook to hand the entries to (the dispatcher
    // launches none, so no wait marker is held for one): every entry ends as a hook that could not run, and the guard event follows
    // its configured infra failure mode (closed: exit 2) straight away.
    let _timing = wrapper_timing_lock();
    let e = Env::new("okdefer", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    fake_server(&e, || Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, "[]")));
    let max_ms = clamped_num("client.slow_fallback_max_ms", 3000);
    let (out, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING wrapper ok-defer-fails-closed wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!(code, 2, "a guard event whose entries cannot run must not be let through: out={out:?}{}", e.diag());
    assert!(dt < common::scaled(Duration::from_millis(max_ms)), "answered at once, bounded by client.slow_fallback_max_ms = {max_ms} ms: {dt:?}");
}

#[test]
fn a_late_reply_is_the_daemons_decision_and_no_node_hook_runs() {
    // R0 P0: the daemon may have committed state for a request by the time its reply is late, so a Node hook on top would count
    // the call twice. The client keeps waiting (client.slow_fallback_max_ms) and uses the daemon's own answer.
    let e = Env::new("latewait", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let s2 = served.clone();
    fake_server(&e, move || {
        s2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(800)); // after client.deadline_ms (300), inside the window
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}late deny", ah_engine::hookio::EXIT2)))
    });
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), true); // a daemon that is working
    let (out, err, code, dt) = e.hook(DENY_IN, true);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    assert_eq!((code, out.as_str()), (2, ""), "the daemon's deny, not the Node fallback's: {err:?}");
    assert!(err.contains("late deny") && !err.contains("NODE-FALLBACK"), "{err:?}");
    assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 1, "the daemon processed the call exactly once");
    assert!(dt >= Duration::from_millis(700) && dt < common::scaled(Duration::from_millis(2500)), "{dt:?}");
    let log = e.health_log();
    assert!(log.contains("client_late") && !log.contains("client_slow"), "{log}");
    assert!(!e.fresh_down_marker());
}

/// A crash-looping daemon: it accepts, then dies before any reply byte (`reset` = the connection is reset, else a plain close).
fn dying_server(e: &Env, reset: bool) {
    std::fs::create_dir_all(e.eng()).unwrap();
    let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            if reset {
                let lin = libc::linger { l_onoff: 1, l_linger: 0 };
                // SAFETY: `s` is a live socket fd and `lin` is a valid `linger` of the size passed.
                unsafe {
                    libc::setsockopt(
                        std::os::fd::AsRawFd::as_raw_fd(&s),
                        libc::SOL_SOCKET,
                        libc::SO_LINGER,
                        (&raw const lin).cast(),
                        std::mem::size_of::<libc::linger>() as libc::socklen_t,
                    )
                };
            }
            drop(s);
        }
    });
}

#[test]
fn a_daemon_that_accepts_then_dies_fails_fast_not_after_the_slow_window() {
    // R0: only a slow-but-ALIVE daemon may take the slow window; one that closes or resets the connection before any reply byte
    // (a crash loop) fails the call at once, and counts as a failed exchange, not a slow one
    for reset in [false, true] {
        let e = Env::new(if reset { "dyingrst" } else { "dyingeof" }, &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
        dying_server(&e, reset);
        let (out, err, _code, dt) = e.hook(DENY_IN, true);
        assert!(dt < common::scaled(Duration::from_secs(1)), "reset={reset}: a dying daemon must fail fast: {dt:?} {err:?}");
        assert!(!out.contains("late deny"), "reset={reset}: no reply byte ever arrived: {out:?} {err:?}");
        let log = e.health_log();
        assert!(!log.contains("client_late") && !log.contains("client_slow"), "reset={reset}: not treated as slow: {log}");
    }
}

#[test]
fn a_reply_that_never_comes_fails_open_within_the_window_without_node() {
    let e = Env::new("latenever", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9"), ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "1100")]);
    fake_server(&e, || None);
    // a daemon that keeps showing progress is waited for up to the window (one that does not is failed open at once, see
    // `a_live_daemon_that_shows_no_progress_fails_the_call_open_within_a_second`)
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), true);
    let (out, err, code, dt) = e.hook(READ_IN, true);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    assert_eq!((code, out.as_str()), (0, ""), "{err:?}");
    assert!(!err.contains("NODE-FALLBACK"), "{err:?}");
    assert!(dt >= Duration::from_millis(600) && dt < common::scaled(Duration::from_millis(2000)), "bounded by the window: {dt:?}");
    let log = e.health_log();
    assert!(log.contains("client_slow"), "{log}");
    let streak = std::fs::read_to_string(e.eng().join("daemon.slow.streak")).unwrap_or_default();
    assert!(streak.trim_start().starts_with('1'), "the slow call counts in the streak: {streak:?} {log}");
}

#[test]
fn a_daemon_whose_state_dir_is_removed_exits_by_itself() {
    // coordinator finding: 48 test daemons ran on for hours after their tests deleted the state dir (no idle exit, nothing
    // left that could reach them); a daemon now drains and exits once its state dir, lock file or binary is gone
    let e = Env::new("orphan", &[]);
    e.warm();
    let pid = e.pid().unwrap();
    // the daemon may still be writing into its directory while it is removed (DirectoryNotEmpty): remove again until it is gone
    let gone = Instant::now();
    while std::fs::remove_dir_all(e.eng()).is_err() && gone.elapsed() < common::scaled(Duration::from_secs(5)) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!e.eng().exists(), "the state dir could not be removed");
    let t = Instant::now();
    while alive(pid) && t.elapsed() < common::scaled(Duration::from_secs(15)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(pid), "a daemon with its state dir gone must exit");
}

#[test]
fn a_daemon_whose_run_marker_is_gone_is_still_reaped_by_its_test() {
    // a daemon whose run marker was never written or was removed was skipped by the teardown and outlived its test; the
    // teardown now falls back to the pid in the lock file
    let e = Env::new("nomarker", &[]);
    e.warm();
    let pid = e.pid().unwrap();
    std::fs::remove_file(e.eng().join("daemon.run")).unwrap();
    common::reap(&e.eng(), || {}); // no polite stop: only the lock-file fallback can find it
    assert!(!alive(pid), "the teardown must end the daemon it started");
}

/// CPU-free guard: no `ah-engine serve` of THIS build has been running for longer than any test run takes. A leak from an
/// earlier run (a test that did not reap its daemon) fails here.
#[test]
fn no_daemon_of_this_build_outlives_its_test_run() {
    let o = Command::new("ps").args(["-Ao", "pid=,etime=,command="]).output().unwrap();
    let old: Vec<String> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.contains(&format!("{BIN} serve")))
        .filter(|l| {
            // etime is [[dd-]hh:]mm:ss: anything with an hour field, or over 45 minutes, is a leak
            let et = l.split_whitespace().nth(1).unwrap_or("");
            et.contains('-') || et.matches(':').count() >= 2 || et.split(':').next().and_then(|m| m.parse::<u64>().ok()).is_some_and(|m| m >= 45)
        })
        .map(String::from)
        .collect();
    assert!(old.is_empty(), "daemons of this build left running by earlier tests:\n{}", old.join("\n"));
}

#[test]
fn breaker_opens_after_repeated_failures_and_skips_engine() {
    let e =
        Env::new("brk", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DEADLINE_MS", "150"), ("AH_ENGINE_BREAKER_N", "3"), ("AH_ENGINE_DOWN_MARKER_TTL_MS", "1")]);
    // a late reply is not an engine failure (R0 P0); a reply that is not a frame is
    fake_server(&e, || Some(b"not a frame".to_vec()));
    for _ in 0..3 {
        let (out, _, _, _) = e.hook(DENY_IN, true);
        assert_eq!(out, "");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(e.eng().join("breaker.until").exists(), "breaker should be open");
    let fails = || e.health_log().lines().filter(|l| l.contains("\tclient_fail\t")).count();
    let before = fails();
    let (out, _, _, _) = e.hook(DENY_IN, true);
    assert_eq!(out, "");
    assert_eq!(fails(), before, "an open breaker skips the engine: no new failure is counted");
    let st: serde_json::Value =
        serde_json::from_str(&e.cmd().args(["status", "--json"]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap()).unwrap();
    assert!(st["breaker"].as_str().unwrap().starts_with("open"), "{st}");
}

// ---- 4. crash-loop ----------------------------------------------------------------------------

#[test]
fn crash_loop_stops_respawning_records_reason_and_advises_once() {
    let e = Env::new("loop", &[("AH_ENGINE_CRASH_N", "3")]);
    for i in 0..3 {
        // Exactly one daemon per round, started directly and awaited with `ctl ping` (which never spawns). `warm()` would
        // retry the hook, and every retry that still finds no daemon spawns another one; on a loaded machine such a surplus
        // daemon is still starting when the round's daemon is killed, takes the free lock, and answers after the crash loop
        // tripped although no client respawned anything.
        let mut d = crate::common::Daemon::new(e.cmd().arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        assert!(wait_for(|| e.pid().is_some()), "no daemon on round {i}");
        assert_eq!(e.pid(), Some(d.id()), "round {i}: the daemon answering is the one this round started");
        // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; a dead pid just fails with ESRCH.
        unsafe { libc::kill(d.id() as i32, libc::SIGKILL) };
        d.wait().unwrap(); // reaped: a zombie would still count as alive
    }
    // the next call finds the daemon dead 3 times: no respawn, and the hook fails open.
    let (out, _, _, _) = e.hook(DENY_IN, true);
    assert!(out.is_empty(), "{out}");
    assert!(e.eng().join("crashloop.until").exists());
    assert!(std::fs::read_to_string(e.eng().join("failure.json")).unwrap().contains("crashloop"));
    assert!(e.ctl("ping").is_none(), "no daemon was respawned");
    assert!(e.cmd().arg("status").output().unwrap().stdout.windows(7).any(|w| w == b"stopped"), "status shows the stop");
}

#[test]
fn wrapper_restart_loop_fails_open_under_one_second() {
    let e = Env::new_no_prime("wraploop", &[("AH_ENGINE_CRASH_N", "3")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let now = ah_engine::health::now_ms();
    let log = (0..3).map(|_| format!("{now}\tcrash\tunknown\ttest\n")).collect::<String>();
    std::fs::write(e.eng().join("ah-engine.log"), log).unwrap();
    // the first exec of a freshly linked binary is slow on macOS (~0.4 s, measured: 0.9-1.0 s on the first run after a rebuild, 0.52 s on
    // every later one, identical before and after the slow-wait change); that is the OS, not the call, so it is paid before the timing
    let _ = e.ctl("ping");
    // R0 (#969 hardening): a fresh crash-loop cooldown holds a risky call (a_fresh_crash_loop_cooldown_holds_a_force_push...), so the
    // fail-open timing is measured on a call that is not held
    let (out, code, dt) = e.wrapper_hook(READ_IN);
    println!("TIMING wrapper restart-loop wall_ms={:.1}", dt.as_secs_f64() * 1000.0);
    assert_eq!((out.as_str(), code), ("", 0));
    assert!(dt < common::scaled(Duration::from_secs(1)), "wrapper took {dt:?}");
}

#[test]
fn environment_failure_gets_a_plain_hint_not_an_issue_request() {
    // the engine dir is a regular file => the daemon cannot make it a private dir (an environment problem)
    let e = Env::new_no_prime("envf", &[]);
    std::fs::write(e.eng(), "not a dir").unwrap();
    std::fs::write(e.dir.join("fb.sh"), "cat >/dev/null\necho '{}'\n").unwrap();
    // spawn the daemon directly so its start failure is recorded, then read the advisory path
    let st = e.cmd().arg("serve").status().unwrap();
    assert_eq!(st.code(), Some(78), "start failure exit code");
    // state dir itself is unusable, so record in a sibling dir the client can read: use a fresh good dir
    let f = Env::new("envg", &[]);
    f.clear_down_marker();
    std::fs::create_dir_all(f.eng()).unwrap();
    std::fs::write(f.eng().join("failure.json"), format!(r#"{{"ts":{},"class":"env","kind":"start_fail","code":"os28","hint":"the disk is full (no space left); free some space, then it recovers by itself","reason":"x"}}"#, ah_engine::health::now_ms())).unwrap();
    std::fs::write(f.dir.join("fb.sh"), "cat >/dev/null\necho '{}'\n").unwrap();
    let mut c = f.cmd();
    c.env("AH_ENGINE_NOSPAWN", "1").env("AH_ENGINE_NODE", "/bin/sh").args(["hook", "--fallback"]).arg(f.dir.join("fb.sh"));
    let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // a call that passes (a hold-class call is held with no daemon, #885), so the advisory is appended to its answer
    ch.stdin.take().unwrap().write_all(READ_IN.as_bytes()).unwrap();
    let got = ch.wait_with_output().unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&got.stdout), String::from_utf8_lossy(&got.stderr));
    assert!(out.contains("the disk is full") && !out.contains("issues/new"), "{out}");
}

// ---- 5. single instance -----------------------------------------------------------------------

#[test]
fn twenty_parallel_cold_clients_yield_exactly_one_daemon() {
    let e = Env::new("twenty", &[]);
    let hs: Vec<_> = (0..20)
        .map(|_| {
            let mut c = e.cmd();
            c.arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut ch = c.spawn().unwrap();
            ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
            ch
        })
        .collect();
    let hold = ah_engine::defaults::text("dispatch.msg_capacity_hold");
    let hold_lead = hold.split('{').next().unwrap_or("").trim().to_string();
    for h in hs {
        // #885: each cold guard call waits for the one daemon a peer starts (single flight) and gets its deny; a call the daemon
        // could not answer within the cold wait (a loaded machine) is held as load. A cold force push is never let through.
        let o = h.wait_with_output().unwrap();
        let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        let denied = o.status.code() == Some(0) && out.contains("engine-blocked");
        let held = o.status.code() == Some(2) && !hold_lead.is_empty() && err.contains(&hold_lead);
        assert!(denied || held, "a cold force push must be denied or held: code {:?}, stdout {out:?}, stderr {err:?}", o.status.code());
    }
    assert!(wait_for(|| e.pid().is_some()));
    std::thread::sleep(Duration::from_millis(400)); // losers of the lock race exit
    let eng_dir = e.eng().to_string_lossy().to_string();
    let out = Command::new("ps").args(["-axo", "pid=,command="]).output().unwrap();
    let n = String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains(BIN) && l.trim_end().ends_with(" serve")).count();
    // ps shows no env, so count via the lock holder instead (lsof) plus the recorded pid
    let holders = Command::new("lsof").arg(e.eng().join("e.sock.lock")).output().unwrap();
    let pids: std::collections::HashSet<_> =
        String::from_utf8_lossy(&holders.stdout).lines().skip(1).filter_map(|l| l.split_whitespace().nth(1).map(String::from)).collect();
    assert_eq!(pids.len(), 1, "lock holders {pids:?} (engine procs overall {n}, dir {eng_dir})");
    assert_eq!(std::fs::read_to_string(e.eng().join("starts")).unwrap().trim(), "1", "exactly one daemon ever finished starting");
}

#[test]
fn stale_lock_from_dead_pid_is_recovered_but_live_engine_pid_is_not_stolen() {
    let e = Env::new("stale", &[]);
    std::fs::create_dir_all(e.eng()).unwrap();
    // a dead pid (spawn + reap a child, use its pid) in the lock file, plus a stale socket file
    let mut ch = Command::new("true").spawn().unwrap();
    let dead = ch.id();
    ch.wait().unwrap();
    std::fs::write(e.eng().join("e.sock.lock"), dead.to_string()).unwrap();
    drop(UnixListener::bind(e.eng().join("e.sock")).unwrap());
    e.warm();
    let pid = e.pid().unwrap();
    assert_eq!(std::fs::read_to_string(e.eng().join("e.sock.lock")).unwrap().trim(), pid.to_string());
    // a second daemon started by hand must not steal from the live one
    ah_engine::discard::harmless(e.cmd().arg("serve").status());
    assert_eq!(e.pid().unwrap(), pid);
}

#[test]
fn non_socket_at_socket_path_is_never_deleted() {
    let e = Env::new("nonsock", &[]);
    std::fs::create_dir_all(e.eng()).unwrap();
    std::fs::write(e.eng().join("e.sock"), "precious").unwrap();
    assert_eq!(e.cmd().arg("serve").status().unwrap().code(), Some(78));
    assert_eq!(std::fs::read_to_string(e.eng().join("e.sock")).unwrap(), "precious");
}

// ---- 6. cpu / memory protection ---------------------------------------------------------------

#[test]
fn queue_overflow_answers_busy_and_the_guard_event_follows_its_failure_mode() {
    let e = Env::new("busy", &[("AH_ENGINE_WORKERS", "1"), ("AH_ENGINE_QUEUE", "1"), ("AH_ENGINE_STUCK_MS", "60000")]);
    e.warm();
    let sleepers: Vec<_> = (0..3)
        .map(|_| {
            let mut c = e.cmd();
            std::thread::spawn(move || {
                ah_engine::discard::harmless(c.args(["ctl", "sleep 8000"]).output());
            })
        })
        .collect();
    // 1 running, 1 queued, 1 refused: poll until a hook is refused (the sleepers may take a while to connect on a loaded
    // machine; until they have, the engine simply answers the hook with its verdict), instead of guessing how long that takes.
    // A refused hook is a healthy BUSY: a guard event follows its configured infra failure mode (closed: exit 2 with the engine's
    // own line), at once. A merely queued hook waits out its window and fails open (exit 0), which is not a refusal.
    let t = Instant::now();
    let (mut out, mut err, mut code, mut dt) = (String::new(), String::new(), 0, Duration::ZERO);
    while t.elapsed() < common::scaled(Duration::from_secs(6)) {
        (out, err, code, dt) = e.hook(DENY_IN, true);
        // a shed force push is held (dispatch.capacity_hold, P0 2026-11-20): a read would pass, see healthy_non_ok_replies_*
        if code == 2 && out.is_empty() && err.contains("too risky") && dt < common::scaled(Duration::from_secs(1)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!((out.as_str(), code), ("", 2), "overflow must be refused at once and follow the failure mode: {err:?}");
    assert!(err.contains("too risky") && err.contains("git-push"), "held with its rule: {err:?}");
    // a refused hook is answered at once: far below the sleepers' 8 s, with an allowance for a loaded machine
    assert!(dt < common::scaled(Duration::from_secs(3)), "took {dt:?}");
    for s in sleepers {
        s.join().unwrap();
    }
    // the clients above gave up after their own deadline, so the daemon may still be sleeping in its worker: wait for it
    let t = Instant::now();
    while e.ctl("status").is_none() && t.elapsed() < common::scaled(Duration::from_secs(15)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(e.status()["busy_replies"].as_u64().unwrap() >= 1);
}

/// One client exchange the way the ack-protocol client does it: write the whole request (no half-close), then read one frame.
/// `Ok(true)` = a clean BUSY frame, `Ok(false)` = some other complete frame, `Err` = a transport error (reset, broken pipe).
fn shed_probe(sock: &Path, req: &[u8]) -> Result<bool, String> {
    let mut s = std::os::unix::net::UnixStream::connect(sock).map_err(|e| format!("connect: {e}"))?;
    s.set_read_timeout(Some(crate::common::IO_CEILING)).unwrap();
    s.set_write_timeout(Some(crate::common::IO_CEILING)).unwrap();
    s.write_all(req).map_err(|e| format!("write: {e}"))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(total) = ah_engine::frame::total_len(&buf)
            && buf.len() >= total
        {
            break;
        }
        match s.read(&mut chunk) {
            Ok(0) => return Err("read: closed before a frame".into()),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(format!("read: {e}")),
        }
    }
    let (k, _) = ah_engine::frame::decode(&buf).map_err(|e| format!("frame: {e:?}"))?;
    Ok(k == ah_engine::frame::Kind::Busy)
}

/// A test-hook `sleep` request that holds the worker (or a queue slot) for 20 s, its connection kept open by the caller.
fn sleep_holder(sock: &Path) -> std::os::unix::net::UnixStream {
    sleep_holder_for(sock, 20_000)
}

/// The same, holding the worker for `ms`.
fn sleep_holder_for(sock: &Path, ms: u64) -> std::os::unix::net::UnixStream {
    let mut s = std::os::unix::net::UnixStream::connect(sock).expect("connect");
    s.set_write_timeout(Some(crate::common::IO_CEILING)).unwrap();
    s.write_all(format!("CTL sleep {ms}\n").as_bytes()).expect("write");
    s.shutdown(std::net::Shutdown::Write).expect("half-close");
    s
}

/// Whether a BUSY frame is already buffered on `s` (non-blocking): the accept loop writes it before it takes the next connection.
fn busy_buffered(s: &mut std::os::unix::net::UnixStream) -> bool {
    s.set_nonblocking(true).unwrap();
    let mut buf = [0u8; 64];
    let got = match s.read(&mut buf) {
        Ok(n) => Some(n),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => None,
        Err(e) => panic!("holder read: {e}"),
    };
    s.set_nonblocking(false).unwrap();
    match got {
        None => false,
        Some(n) => {
            let (k, _) = ah_engine::frame::decode(&buf[..n]).expect("a whole frame");
            assert_eq!(k, ah_engine::frame::Kind::Busy, "a holder is answered only when shed");
            true
        }
    }
}

fn shed_requests_get_a_clean_busy(tag: &str, body_bytes: usize) {
    let mut req = b"V 0\n".to_vec(); // a hook request of a realistic size: the daemon never reads it on the shed path
    req.extend_from_slice(
        format!(r#"{{"session_id":"s1","hook_event_name":"PreToolUse","tool_name":"Write","tool_input":{{"content":"{}"}}}}"#, "x".repeat(body_bytes))
            .as_bytes(),
    );
    let e = Env::new(tag, &[("AH_ENGINE_WORKERS", "1"), ("AH_ENGINE_QUEUE", "1"), ("AH_ENGINE_STUCK_MS", "60000")]);
    e.warm();
    let sock = e.eng().join("e.sock");
    // Saturate by construction: one sleep in the worker and one queued behind it, both held open by this test (a queued
    // request whose client hung up is skipped, so the holders must stay connected). Three spawned `ctl` clients raced the
    // worker: the accept loop sheds a request while the one before it still sits in the queue, before the worker popped it
    // (seen in 9 of 10 local bursts), and when it took both the second and the third that way the queue stood empty for the
    // whole sleep and no probe was ever shed (macOS CI). The accept loop answers in arrival order and writes BUSY before
    // it takes the next connection, so once the newest holder has its BUSY every older holder is decided: one without a
    // BUSY is in the worker or the queue. Two of those can only mean one was popped (the worker sleeps) and one is queued.
    let mut held: Vec<std::os::unix::net::UnixStream> = Vec::new();
    let (mut shed_early, t) = (0u32, Instant::now());
    let saturated = loop {
        let before = held.len();
        let mut i = 0;
        let mut newest_busy = false;
        held.retain_mut(|s| {
            i += 1;
            let busy = busy_buffered(s);
            newest_busy |= busy && i == before;
            !busy // a shed holder carries nothing: drop it
        });
        shed_early += (before - held.len()) as u32;
        if newest_busy && held.len() == 2 {
            break true;
        }
        if t.elapsed() > common::scaled(Duration::from_secs(8)) {
            break false;
        }
        // at most two holders are ever taken: a third one still without a BUSY is undecided, so wait for it
        if held.len() < 3 {
            held.push(sleep_holder(&sock));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    eprintln!("saturated={saturated} with {} held after {:?} ({shed_early} holders shed on the way)", held.len(), t.elapsed());
    assert!(saturated, "the queue never saturated");
    let (mut busy, mut other, mut failed) = (0, 0, Vec::new());
    for _ in 0..200 {
        match shed_probe(&sock, &req) {
            Ok(true) => busy += 1,
            Ok(false) => other += 1,
            Err(why) => failed.push(why),
        }
    }
    eprintln!("shed probe {} B: busy={busy} other={other} transport_failures={} sample={:?}", req.len(), failed.len(), failed.first());
    assert!(failed.is_empty() && other == 0, "busy={busy} other={other} transport failures={}: {:?}", failed.len(), failed.first());
    drop(held);
}

#[test]
fn shed_requests_are_answered_with_a_clean_busy_every_time() {
    shed_requests_get_a_clean_busy("shedclean", 6_000);
}

#[test]
fn shed_large_requests_are_answered_with_a_clean_busy_every_time() {
    shed_requests_get_a_clean_busy("shedbig", 60_000);
}

#[test]
fn accept_loop_survives_a_hundred_client_flood_with_silent_peers() {
    let e = Env::new(
        "flood",
        &[
            ("AH_ENGINE_WORKERS", "4"),
            ("AH_ENGINE_QUEUE", "64"),
            ("AH_ENGINE_READ_MS", "250"),
            ("AH_ENGINE_WRITE_MS", "250"),
            ("AH_ENGINE_STALL_MS", "1000"),
            ("AH_ENGINE_WATCHDOG_TICK_MS", "100"),
            ("AH_ENGINE_SESSION_RPS", "0"),
            ("AH_ENGINE_PROJECT_RPS", "0"),
        ],
    );
    e.warm();
    let old = e.pid().unwrap();
    let cfg_reply_len = config_reply_len(&e);
    let mut silent = Vec::new();
    for _ in 0..20 {
        silent.push(std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap());
    }
    let probe = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap();
    let effective_recv = set_recv_buf(&probe, 1024) as usize;
    let fill = ensure_write_fill(&e, effective_recv);
    assert!(write_fill_reply_len(&e, fill) > effective_recv);
    assert!(cfg_reply_len > 0);
    drop(probe);
    let oversized_config = format!("CTL config\n{}", "x".repeat(fill));
    let mut no_read = Vec::new();
    for _ in 0..10 {
        let mut s = std::os::unix::net::UnixStream::connect(e.eng().join("e.sock")).unwrap();
        assert_eq!(set_recv_buf(&s, 1024) as usize, effective_recv);
        ah_engine::discard::harmless(s.write_all(oversized_config.as_bytes()));
        ah_engine::discard::harmless(s.shutdown(std::net::Shutdown::Write));
        no_read.push(s);
    }
    let mut hs = Vec::new();
    for i in 0..70 {
        let sock = e.eng().join("e.sock");
        hs.push(std::thread::spawn(move || {
            let mut s = std::os::unix::net::UnixStream::connect(sock).unwrap();
            let req = if i % 2 == 0 { format!("V 0.1.0\n{}", DENY_IN) } else { "CTL status\n".to_string() };
            ah_engine::discard::harmless(s.write_all(req.as_bytes()));
            ah_engine::discard::harmless(s.shutdown(std::net::Shutdown::Write));
            let b = read_all_deadline(&mut s, Duration::from_secs(5));
            ah_engine::frame::decode(&b).map(|(k, _)| k).ok()
        }));
    }
    let mut answered = 0;
    for h in hs {
        match h.join().unwrap() {
            Some(ah_engine::frame::Kind::Ok | ah_engine::frame::Kind::Busy) => answered += 1,
            other => panic!("well-behaved client got no usable reply: {other:?}"),
        }
    }
    assert_eq!(answered, 70);
    for mut s in silent {
        let b = read_all_deadline(&mut s, Duration::from_secs(3));
        let (k, body) = ah_engine::frame::decode(&b).expect("silent peer gets framed timeout");
        assert_eq!(k, ah_engine::frame::Kind::Err);
        assert_eq!(body, ah_engine::defaults::text("msg.reply_read_deadline"));
    }
    drop(no_read);
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(e.pid(), Some(old), "watchdog must not restart a healthy accept loop");
    assert!(e.status()["reply_write_errors"].as_u64().unwrap_or(0) > 0, "no-read peers should trip the write deadline");
    let log = std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap_or_default();
    assert!(!log.contains("watchdog\tstall"), "{log}");
}

#[test]
fn rate_limited_session_gets_busy_so_it_follows_the_failure_mode() {
    let e = Env::new("rate", &[("AH_ENGINE_SESSION_RPS", "1"), ("AH_ENGINE_SESSION_BURST", "2")]);
    e.warm(); // consumes some of s1's burst
    let mut fell_back = false;
    for _ in 0..6 {
        let (out, err, code, _) = e.hook(DENY_IN, true);
        // a shed force push is held with its rule (dispatch.capacity_hold)
        if code == 2 && out.is_empty() && err.contains("too risky") {
            fell_back = true;
        }
    }
    assert!(fell_back, "per-session limit never produced a healthy BUSY/ERR (a guard call that follows the failure mode)");
    let other = DENY_IN.replace("s1", "fresh-session");
    assert!(e.hook(&other, true).0.contains("engine-blocked"), "other sessions are unaffected");
}

#[test]
fn cpu_budget_trip_follows_the_failure_mode() {
    let e = Env::new("cpu", &[("AH_ENGINE_EVAL_BUDGET_US", "1")]);
    // a heavy-ish rule set so evaluation takes > 1 us of thread CPU
    let rules: Vec<String> = (0..200).map(|i| format!(r#"{{"pattern":"zzz{i}[a-z]+q","action":"warn","message":"m"}}"#)).collect();
    std::fs::write(e.dir.join("rules.json"), format!(r#"{{"version":1,"rules":[{}]}}"#, rules.join(","))).unwrap();
    let mut daemon = crate::common::Daemon::new(e.cmd().arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    assert!(wait_for(|| e.pid().is_some()));
    e.clear_down_marker();
    let (out, err, code, _) = e.hook(DENY_IN, true);
    assert_eq!((out.as_str(), code), ("", 2), "budget exceeded => healthy ERR => the guard event follows its failure mode: {err:?}");
    assert!(err.contains("could not run the guards"), "{err:?}");
    e.warm_status_budget();
    drop(e.ctl("stop"));
    ah_engine::discard::harmless(daemon.wait());
}

impl Env {
    fn warm_status_budget(&self) {
        assert!(wait_for(|| self
            .ctl("status")
            .is_some_and(|s| serde_json::from_str::<serde_json::Value>(&s).unwrap()["budget_trips"].as_u64().unwrap_or(0) >= 1)));
    }
}

#[test]
fn rss_over_cap_restarts_cleanly_and_next_client_respawns() {
    let probe = Env::new_no_prime("rssprobe", &[("AH_ENGINE_RSS_CHECK_MS", "200"), ("AH_ENGINE_WATCHDOG_TICK_MS", "100")]);
    let rules: Vec<String> = (0..8000).map(|i| format!(r#"{{"pattern":"rss{i}[a-z]{{20}}","action":"warn","message":"m{i}"}}"#)).collect();
    let rules_text = format!(r#"{{"version":1,"rules":[{}]}}"#, rules.join(","));
    std::fs::write(probe.dir.join("rules.json"), &rules_text).unwrap();
    let mut probe_daemon =
        crate::common::Daemon::new(probe.cmd().arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    assert!(wait_for(|| probe.pid().is_some()));
    let startup_mem = probe.status()["mem_kb"].as_u64().unwrap();
    drop(probe.ctl("stop"));
    ah_engine::discard::harmless(probe_daemon.wait());

    // #344: a fixed margin flaked on CI (the second daemon started 5.4 MB above the probe; local runs vary -0.4..+1.8 MB). Startup
    // RSS variance scales with the footprint, so the margin is half the probe's own startup memory. The cap stays far below
    // the scenario's allocation (cap - before + 64 MB), so a wider margin does not weaken what the test proves.
    let cap_num = startup_mem + startup_mem / 2;
    let cap = cap_num.to_string();
    let e = Env::new_no_prime("rss", &[("AH_ENGINE_RSS_CAP_KB", cap.as_str()), ("AH_ENGINE_RSS_CHECK_MS", "200"), ("AH_ENGINE_WATCHDOG_TICK_MS", "100")]);
    std::fs::write(e.dir.join("rules.json"), rules_text).unwrap();
    let mut daemon = crate::common::Daemon::new(e.cmd().arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    assert!(wait_for(|| e.pid().is_some()));
    let before = e.status()["mem_kb"].as_u64().unwrap();
    println!("TIMING rss cap startup_probe_kb={startup_mem} before_kb={before} cap_kb={cap_num}");
    assert!(before <= cap_num, "test cap must exceed startup footprint: before={before} cap={cap_num}");
    let old = e.pid().unwrap();
    e.clear_down_marker();
    let alloc_kb = cap_num.saturating_sub(before) + 65536;
    assert_eq!(e.ctl(&format!("alloc {alloc_kb}")).as_deref(), Some("ok"));
    if let Some(after) = e.ctl("status").and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
        println!(
            "TIMING rss cap after_alloc_kb={} mem_kb={} alloc_kb={alloc_kb}",
            after["rss_kb"].as_u64().unwrap_or(0),
            after["mem_kb"].as_u64().unwrap_or(0)
        );
        assert_eq!(after["rss_cap_kb"].as_u64(), Some(cap_num), "RSS cap env override not applied: {after}");
    }
    assert!(wait_for(|| daemon.try_wait().unwrap().is_some() || !alive(old)), "daemon above its RSS cap must exit");
    assert!(std::fs::read_to_string(e.eng().join("ah-engine.log")).unwrap().contains("rss"));
    // a harmless call: a risky one (DENY_IN) is held with exit 2 while the restarting daemon cannot answer
    let (out, _, code, _) = e.hook(READ_IN, true);
    assert_eq!(code, 0, "first post-rss hook fails open while it restarts: {out}");
    assert!(wait_for(|| e.pid().is_some_and(|p| p != old)), "next client must respawn the daemon after RSS exit; log:\n{}", e.health_log());
    drop(e.ctl("stop"));
    ah_engine::discard::harmless(daemon.wait());
}

#[test]
fn memory_limit_and_nice_are_applied_and_reported() {
    let e = Env::new("mem", &[("AH_ENGINE_MEM_MB", "512"), ("AH_ENGINE_NICE", "7")]);
    e.warm();
    let st = e.status();
    if cfg!(target_os = "linux") {
        assert_eq!(st["mem_limit"], "ok:512");
    } else if cfg!(target_os = "macos") {
        assert_eq!(st["mem_limit"], "unsupported:rlimit_data");
    } else {
        assert!(st["mem_limit"].as_str().unwrap().starts_with("ok:512") || st["mem_limit"].as_str().unwrap().starts_with("err:"), "{st}");
    }
    let pid = e.pid().unwrap();
    let nice = Command::new("ps").args(["-o", "nice=", "-p", &pid.to_string()]).output().unwrap();
    // an unprivileged process can only raise its niceness, so a test runner already niced above 7 keeps its own value
    // SAFETY: `getpriority` takes plain integers and has no memory-safety preconditions.
    let inherited = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    assert_eq!(String::from_utf8_lossy(&nice.stdout).trim(), inherited.max(7).to_string());
}

// ---- 7. safety --------------------------------------------------------------------------------

#[test]
fn socket_is_0600_and_state_dir_0700() {
    let e = Env::new("perm", &[]);
    e.warm();
    let m = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(m(e.eng().join("e.sock")), 0o600);
    assert_eq!(m(e.eng()), 0o700);
}

#[test]
fn long_path_socket_dir_is_private_and_owner_checked() {
    let long = format!("/tmp/ah-r-long-{}/{}", std::process::id(), "d".repeat(100));
    let e = Env::new("longp", &[("AH_ENGINE_DIR", &long)]);
    e.warm();
    let sock = engine_socket_for(&long);
    let d = sock.parent().unwrap();
    assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700, "{d:?}");
    assert!(sock.as_os_str().len() < 100);
    // stop the daemon while its state dir and socket still exist, then clean up
    common::reap(Path::new(&long), || {
        let _ = e.ctl("stop");
    });
    ah_engine::discard::harmless(std::fs::remove_dir_all(format!("/tmp/ah-r-long-{}", std::process::id())));
    ah_engine::discard::harmless(std::fs::remove_file(&sock));
}

fn engine_socket_for(dir: &str) -> PathBuf {
    // mirror of paths::socket for a given dir, computed in-process (TMPDIR is inherited by the daemon)
    let name = format!("{:012x}.sock", ah_engine::health::fnv(dir) & 0xffff_ffff_ffff);
    let private = format!("anti-hall-{}", ah_engine::limits::uid());
    if let Some(t) = std::env::var_os("TMPDIR") {
        let p = PathBuf::from(t).join(&private).join(&name);
        if p.as_os_str().len() <= 100 {
            return p;
        }
    }
    PathBuf::from("/tmp").join(private).join(name)
}

#[test]
fn symlinked_state_dir_is_refused() {
    let e = Env::new_no_prime("symd", &[]);
    std::fs::create_dir_all(e.dir.join("real")).unwrap();
    std::os::unix::fs::symlink(e.dir.join("real"), e.eng()).unwrap();
    assert_eq!(e.cmd().arg("serve").status().unwrap().code(), Some(78));
}

#[test]
fn payload_text_is_never_executed() {
    let e = Env::new("noexec", &[]);
    e.warm();
    let mark = e.dir.join("pwned");
    let evil = format!(
        r#"{{"session_id":"s","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","fallback":"touch {m}","command":"touch {m}","tool_input":{{"command":"touch {m}; git push --force"}}}}"#,
        m = mark.display()
    );
    let _ = e.hook(&evil, true);
    let _ = raw_exchange(&e, format!("CTL touch {}\n", mark.display()).as_bytes());
    assert!(!mark.exists());
}

#[test]
fn projects_are_isolated_through_the_daemon() {
    let e = Env::new("iso", &[]);
    e.warm();
    for p in ["pa/.git", "pb/.git"] {
        std::fs::create_dir_all(e.dir.join(p)).unwrap();
    }
    let (a, b) = (e.dir.join("pa").to_string_lossy().to_string(), e.dir.join("pb").to_string_lossy().to_string());
    let proj = |cwd: &str, v: &str, args: &str| {
        let o = e.cmd().args(["proj", cwd, v, args]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    };
    assert_eq!(proj(&a, "put", "A-secret"), "ok");
    assert_eq!(proj(&b, "len", ""), "0");
    assert_eq!(proj(&b, "take", ""), "");
    assert_eq!(proj(&format!("{a}/sub/../../pb"), "take", ""), "", "path tricks resolve to B, not A");
    assert_eq!(proj(&a, "take", ""), "A-secret");
}

// ---- 9. status --------------------------------------------------------------------------------

#[test]
fn status_reports_all_required_fields() {
    let e = Env::new("stat", &[]);
    e.warm();
    let st = e.status();
    for k in ["uptime_s", "rss_kb", "cpu_s", "queue_depth", "restarts", "breaker", "rules"] {
        assert!(st.get(k).is_some(), "missing {k}: {st}");
    }
    assert!(st["rules"]["version"] == 1 && st["rules"]["fingerprint"].as_str().unwrap().len() == 16);
    assert!(st["rss_kb"].as_u64().unwrap() > 0);
    assert_eq!(st["breaker"], "closed");
    let down = Env::new("stat2", &[("AH_ENGINE_NOSPAWN", "1")]);
    let o = down.cmd().args(["status", "--json"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains(r#""running":false"#));
}

#[test]
fn abort_breadcrumb_is_reaped_on_next_start_and_reported_by_status() {
    let e = Env::new("abortbc", &[]);
    std::fs::create_dir_all(e.eng()).unwrap();
    std::fs::write(e.eng().join("daemon.run"), "0").unwrap();
    std::fs::write(e.eng().join("crash-breadcrumb.json"), r#"{"request":"D","event":"Stop","check":"task-guard","uptime_s":7,"memory":{"rss_kb":12}}"#)
        .unwrap();
    e.warm();
    let st = e.status();
    assert_eq!(st["health"]["last_crash"]["kind"], "crash", "{st}");
    assert_eq!(st["health"]["last_crash"]["breadcrumb"]["request"], "D", "{st}");
    assert_eq!(st["health"]["last_crash"]["breadcrumb"]["event"], "Stop", "{st}");
    assert_eq!(st["health"]["last_crash"]["breadcrumb"]["check"], "task-guard", "{st}");
}

// ---- R0 P0: a hung (SIGSTOPped / wedged) daemon -------------------------------------------------------------------------

fn signal(pid: u32, sig: libc::c_int) {
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; the pid is this test's own daemon or child.
    unsafe { libc::kill(pid as i32, sig) };
}

/// A daemon frozen by SIGSTOP (alive, holding its socket and singleton lock, making no progress) costs at most one slow call:
/// every later hook call is under a second, also after the marker's TTL has run out. #905: its process is still there, so it is
/// load, never down: the slow marker, never the down marker, so a force push is held (dispatch.capacity_hold) and a read passes.
#[test]
fn a_stopped_daemon_costs_at_most_one_slow_call() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbstop", &[]);
    e.warm();
    let old = e.pid().unwrap();
    signal(old, libc::SIGSTOP);
    // the stopped daemon stops beating: its progress age passes client.progress_stale_ms and the call fails open there (a poll and a
    // little slack later at most), not at the late-reply bound
    // the first gate to trip bounds the call: the progress age or the heartbeat age; the later of the two is the safe ceiling
    let stale = ah_engine::defaults::num("client.progress_stale_ms").max(ah_engine::defaults::num("client.heartbeat_stale_ms"));
    let max_ms = stale + ah_engine::defaults::num("client.heartbeat_poll_ms") + 500;
    let (_, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING hung-daemon call 0 wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    assert_eq!(code, 2, "#905: a force push against a stopped (present) daemon is held, never passed: {}", e.health_log());
    assert!(
        dt <= common::scaled(Duration::from_millis(max_ms)),
        "the one slow call is bounded by client.progress_stale_ms / heartbeat_stale_ms + slack = {max_ms} ms: {dt:?}"
    );
    assert!(e.fresh_slow_marker() && !e.fresh_down_marker(), "#905: a stopped daemon's process exists: slow marker, never down{}", e.diag());
    let (_, read, _) = e.wrapper_hook(READ_IN);
    assert_eq!(read, 0, "#905: a read still passes on the slow marker{}", e.diag());
    let (_, held, _) = e.wrapper_hook(DENY_IN);
    assert_eq!(held, 2, "#905: a force push is held on the slow marker{}", e.diag());
    let mut times = Vec::new();
    for phase in 0..2 {
        if phase == 1 {
            e.wait_down_marker_expired(); // past the down marker: the hang must not cost again
        }
        for i in 0..5 {
            let (_, code, dt) = e.wrapper_hook(DENY_IN);
            println!("TIMING hung-daemon phase {phase} call {} wall_ms={:.1} rc={code}", i + 1, dt.as_secs_f64() * 1000.0);
            assert!(code == 0 || code == 2, "phase {phase} call {} exited {code}", i + 1);
            times.push(dt);
        }
    }
    signal(old, libc::SIGKILL);
    assert!(times.iter().all(|t| *t < common::scaled(Duration::from_secs(1))), "every call after the first must be under 1 s: {times:?}{}", e.diag());
}

/// A permanently wedged daemon is recovered: the client that finds it hung ends it (by the pid it verified as this daemon) and
/// a new daemon answers within a few calls.
#[test]
fn a_permanently_wedged_daemon_is_replaced_by_a_new_one() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbwedge", &[]);
    e.warm();
    let old = e.pid().unwrap();
    signal(old, libc::SIGSTOP);
    let mut fresh = None;
    for i in 0..10 {
        let (_, code, dt) = e.wrapper_hook(DENY_IN);
        println!("TIMING wedged-daemon call {i} wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
        fresh = e.pid().filter(|p| *p != old);
        if fresh.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let old_alive = alive(old);
    signal(old, libc::SIGKILL);
    assert!(fresh.is_some(), "no new daemon answered within 10 calls after the old one wedged{}", e.diag());
    assert!(!old_alive, "the wedged daemon must have been ended");
    e.warm();
    assert!(e.health_log().contains("\tclient_hung_kill\t"), "the recovery is logged: {}", e.health_log());
}

/// The heartbeat a fake daemon keeps (the file the real daemon's watchdog touches): `fresh` touches it every 100 ms, else it is
/// written once and aged past the stale threshold. `pid` is what the file names (never this test process), with its real start
/// time and executable and this instance's state dir, so only "is it this engine's daemon" can stop a signal.
fn fake_heartbeat(e: &Env, pid: u32, fresh: bool) {
    fake_heartbeat_with(e, pid, fresh, fresh.then_some(0));
}

/// [`fake_heartbeat`] with the progress age (ms, the fifth line the real daemon writes) it records: `Some(0)` = a worker making
/// progress right now, a large figure = a worker silent for that long, `None` = no progress line (a build from before it).
fn fake_heartbeat_with(e: &Env, pid: u32, fresh: bool, progress_ms: Option<u64>) {
    fake_heartbeat_line(e, pid, fresh, &progress_ms.map_or(String::new(), |ms| format!("{ms:010}\n")));
}

/// [`fake_heartbeat_with`] with the raw progress line: the idle marker (`iiiiiiiiii\n`) is what the real daemon writes with no worker busy.
fn fake_heartbeat_line(e: &Env, pid: u32, fresh: bool, progress: &str) {
    let p = e.eng().join("daemon.heartbeat");
    std::fs::create_dir_all(e.eng()).unwrap();
    let (start, exe) = (ah_engine::procid::start(pid).unwrap(), ah_engine::procid::exe(pid).unwrap());
    let dir = std::fs::canonicalize(e.eng()).unwrap();
    std::fs::write(&p, format!("{pid}\n{start}\n{}\n{}\n{progress}", exe.display(), dir.display())).unwrap();
    std::fs::write(e.eng().join("e.sock.lock"), pid.to_string()).unwrap(); // the singleton lock holder the heartbeat must name
    let old = std::time::SystemTime::now() - Duration::from_secs(60);
    std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
    if fresh {
        std::thread::spawn(move || {
            let mut last = Instant::now();
            while let Ok(f) = std::fs::File::options().write(true).open(&p) {
                ah_engine::discard::harmless(f.set_modified(std::time::SystemTime::now()));
                let gap = last.elapsed().as_millis() as u64;
                last = Instant::now();
                let mut touches = lk_touch();
                let t = touches.entry(p.clone()).or_default();
                t.0 = t.0.max(gap);
                drop(touches);
                std::thread::sleep(Duration::from_millis(100));
            }
            lk_touch().entry(p.clone()).or_default().1 = true;
        });
    }
}

/// Per fresh fake heartbeat file: the longest gap in ms between two of its stand-in's touches, and whether the stand-in stopped. A
/// heartbeat older than `client.heartbeat_stale_ms` at a read reads as not fresh; this tells a starved stand-in from a client fault.
static TOUCHES: Mutex<std::collections::BTreeMap<PathBuf, (u64, bool)>> = Mutex::new(std::collections::BTreeMap::new());

fn lk_touch() -> MutexGuard<'static, std::collections::BTreeMap<PathBuf, (u64, bool)>> {
    TOUCHES.lock().unwrap_or_else(|e| e.into_inner())
}

/// The stand-in heartbeat's touch record for `e` (see [`TOUCHES`]), for a failure message.
fn touch_report(e: &Env) -> String {
    let p = e.eng().join("daemon.heartbeat");
    let (gap, stopped) = lk_touch().get(&p).copied().unwrap_or_default();
    format!(
        "stand-in heartbeat: longest touch gap {gap} ms, stopped {stopped}, client.heartbeat_stale_ms {}",
        ah_engine::defaults::num("client.heartbeat_stale_ms")
    )
}

/// A slow-but-ALIVE daemon (its heartbeat fresh) still gets the slow window: a deny 1.5 s late blocks (rc 2).
#[test]
fn a_late_deny_from_a_daemon_with_a_fresh_heartbeat_still_blocks() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbfresh", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), true);
    fake_server(&e, || {
        std::thread::sleep(Duration::from_millis(1500));
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}late deny", ah_engine::hookio::EXIT2)))
    });
    let (out, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING fresh-heartbeat late deny wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    assert_eq!(code, 2, "a delayed deny from a live daemon must block: out={out:?} {}", e.health_log());
    assert!(dt >= Duration::from_millis(1500) && dt < common::scaled(Duration::from_millis(clamped_num("client.slow_fallback_max_ms", 3000))), "{dt:?}");
}

/// #684 (review of #690): a daemon that is alive (its heartbeat fresh) but shows no progress on its work is not waited for. A worker
/// silent for longer than `client.progress_stale_ms` (here 5 s), or a heartbeat with no progress figure at all, fails the call open
/// within a second, not at the late-reply bound.
#[test]
fn a_live_daemon_that_shows_no_progress_fails_the_call_open_within_a_second() {
    let _timing = wrapper_timing_lock();
    for (name, progress) in [("hbsilent", Some(5000)), ("hbnofigure", None)] {
        let e = Env::new(name, &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
        let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
        fake_heartbeat_with(&e, stand_in.id(), true, progress);
        fake_server(&e, || None); // accepts and never replies
        let (out, code, dt) = e.wrapper_hook(READ_IN);
        println!("TIMING no-progress ({name}) wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
        // the same late daemon on the ah-hook path holds a force push (dispatch.capacity_hold), never lets it through unchecked
        let (_, held, _) = e.wrapper_hook(DENY_IN);
        ah_engine::discard::harmless(stand_in.kill());
        ah_engine::discard::harmless(stand_in.wait());
        assert_eq!((code, out.as_str()), (0, ""), "{name}: no verdict, no block: {}", e.health_log());
        assert_eq!(held, 2, "{name}: a force push is held on the ah-hook path: {}", e.health_log());
        assert!(dt < common::scaled(Duration::from_secs(1)), "{name}: failed open after {dt:?}");
        let log = e.health_log();
        assert!(log.contains("client_slow") && log.contains(&no_progress_note()), "{name}: the client counted a slow call by itself: {log}");
    }
}

/// #969: the progress gate judges the worker on the call's OWN request. Another worker silent for 5 s (the daemon-wide figure) no
/// longer fails a call open whose own worker is making progress (`files.heartbeat_peers` names its pid with a fresh figure): the
/// call waits and gets the late deny. Before, one slow check failed every waiting client open (423 of 484 client gives-ups live).
#[test]
fn a_call_whose_own_worker_progresses_is_not_failed_open_by_another_silent_worker() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbpeer", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat_with(&e, stand_in.id(), true, Some(5000)); // the longest-silent worker: silent for 5 s
    std::fs::create_dir_all(e.eng()).unwrap();
    let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
    let peers = e.eng().join(ah_engine::defaults::text("files.heartbeat_peers"));
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let pid = ah_engine::limits::peer_pid(&s).unwrap_or(0);
            let mut b = Vec::new();
            ah_engine::discard::harmless(s.read_to_end(&mut b));
            // the worker serving this request beats while it works, then answers late
            let until = std::time::Instant::now() + Duration::from_millis(1500);
            while std::time::Instant::now() < until {
                ah_engine::discard::harmless(std::fs::write(&peers, format!("{pid} 0\n")));
                std::thread::sleep(Duration::from_millis(100));
            }
            let r = ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}late deny", ah_engine::hookio::EXIT2));
            ah_engine::discard::harmless(s.write_all(&r));
        }
    });
    let (out, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING own-worker progress late deny wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    assert_eq!(code, 2, "the call's own worker progressed, so its late deny blocks: out={out:?} {}", e.health_log());
    assert!(!e.health_log().contains(&no_progress_note()), "no progress-gate give-up: {}", e.health_log());
}

/// #684 (review of #690): the long wait is for Stop and SubagentStop only. SessionEnd (5 s hook timeout) with a daemon that shows
/// progress forever still ends by itself: the CLIENT gives up at the short bound (`client.slow_fallback_max_ms` less its margin) and
/// logs the slow call, before the launcher's watchdog could kill it.
#[test]
fn session_end_fails_open_by_itself_at_the_short_bound() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbsessionend", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat_with(&e, stand_in.id(), true, Some(0)); // a worker making progress, for ever
    fake_server(&e, || None);
    let (out, code, dt) = e.wrapper_hook_for("SessionEnd", r#"{"session_id":"s1","cwd":"/tmp","hook_event_name":"SessionEnd","reason":"other"}"#);
    println!("TIMING session-end busy-forever wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    let short = clamped_num("client.slow_fallback_max_ms", 3000);
    assert_eq!((code, out.as_str()), (0, ""), "{}", e.health_log());
    assert!(dt < common::scaled(Duration::from_millis(short + 1000)), "SessionEnd took {dt:?}, the short bound is {short} ms");
    assert!(dt < Duration::from_secs(5), "inside SessionEnd's own 5 s timeout: {dt:?}");
    assert!(e.health_log().contains("client_slow"), "the client failed open itself, not the launcher's watchdog: {}", e.health_log());
}

/// A daemon whose heartbeat is stale fails the call fast (no slow window), and a pid the heartbeat names that is not this
/// engine's daemon is never signalled.
#[test]
fn a_stale_heartbeat_fails_fast_and_never_kills_a_process_that_is_not_the_daemon() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbstale", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), false);
    fake_server(&e, || {
        std::thread::sleep(Duration::from_millis(1500));
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}late deny", ah_engine::hookio::EXIT2)))
    });
    let (_, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING stale-heartbeat wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    // #905: the process the heartbeat names is still there, so this is load: the slow marker, never the down marker
    let marked = e.fresh_slow_marker() && !e.fresh_down_marker();
    let (_, read, _) = e.wrapper_hook(READ_IN);
    // past the down marker, the same unchanged heartbeat confirms the hang: the replacement path runs and must spare it
    e.wait_down_marker_expired();
    let (_, code2, dt2) = e.wrapper_hook(DENY_IN);
    println!("TIMING stale-heartbeat confirming call wall_ms={:.1} rc={code2}", dt2.as_secs_f64() * 1000.0);
    let survived = stand_in.try_wait().unwrap().is_none();
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    let log = e.health_log();
    assert_eq!((code, code2), (2, 2), "#905: a hung daemon whose process is there holds a force push, never passes it: {log}");
    assert_eq!(read, 0, "#905: a read passes on the slow marker: {log}");
    assert!(dt < common::scaled(Duration::from_secs(1)) && dt2 < common::scaled(Duration::from_secs(1)), "a stale heartbeat must fail fast: {dt:?} {dt2:?}");
    assert!(marked, "a hung daemon whose process is there is marked slow at once, never down: {log}");
    assert!(log.contains("\tclient_hung_spared\t"), "the confirming call reached the replacement path: {log}");
    assert!(survived, "a pid that is not the engine's daemon must never be signalled");
}

/// #905: a hung daemon (stale heartbeat) whose process is provably gone (the singleton lock names a pid that no longer exists) is
/// really down: the down marker, never the slow one, so every call keeps passing (C9), a force push included.
#[test]
fn a_hung_daemon_whose_process_is_gone_is_marked_down_and_passes_every_call() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbgone", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), false);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait()); // reaped: the pid the lock and heartbeat name is gone
    fake_server(&e, || {
        std::thread::sleep(Duration::from_millis(1500));
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}late deny", ah_engine::hookio::EXIT2)))
    });
    let (_, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING gone-daemon stale-heartbeat wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    let (down, slow) = (e.fresh_down_marker(), e.fresh_slow_marker());
    let (_, again, _) = e.wrapper_hook(DENY_IN);
    let log = e.health_log();
    assert_eq!((code, again), (0, 0), "a daemon whose process is gone passes every call: {log}");
    assert!(down && !slow, "a gone daemon is marked down, never slow (down={down} slow={slow}): {log}");
    let journal = std::fs::read_to_string(e.eng().join(ah_engine::defaults::text("diagnostics.counters_file"))).unwrap_or_default();
    assert!(journal.contains("client_marker\tdown\tno_process\t"), "the down marker write is counted with its reason: {journal}");
}

/// #905, the connect/exchange failure site: a failed exchange (a bad reply frame) while a daemon process is still there (it holds the
/// singleton lock, a live pid) is load, not down: the slow marker, a force push held now and while it lasts, a read passing. With
/// client.down_requires_gone 0 the old behaviour comes back (the down marker, every call passes). Each marker write is counted.
#[test]
fn a_failed_exchange_with_a_live_daemon_marks_it_slow_and_holds_a_force_push() {
    use std::os::fd::AsRawFd;
    let _timing = wrapper_timing_lock();
    for (name, switch) in [("failalive", "1"), ("failalive0", "0")] {
        let e = Env::new(name, &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9"), ("AH_ENGINE_DOWN_REQUIRES_GONE", switch)]);
        let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
        std::fs::create_dir_all(e.eng()).unwrap();
        // the daemon's singleton lock: held (flock) by this test for the whole case, naming a live pid
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(e.eng().join("e.sock.lock")).unwrap();
        // SAFETY: `lock` is an open file owned by this scope; `flock` takes only its descriptor and a flag.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        std::fs::write(e.eng().join("e.sock.lock"), stand_in.id().to_string()).unwrap();
        fake_server(&e, || Some(b"{\"decision\":\"allow\"}".to_vec())); // a reply that is no frame: a failed exchange
        let (_, code, _) = e.wrapper_hook(DENY_IN);
        let (down, slow) = (e.fresh_down_marker(), e.fresh_slow_marker());
        let (_, read, _) = e.wrapper_hook(READ_IN);
        let (_, again, _) = e.wrapper_hook(DENY_IN);
        ah_engine::discard::harmless(stand_in.kill());
        ah_engine::discard::harmless(stand_in.wait());
        drop(lock);
        let log = e.health_log();
        let journal = std::fs::read_to_string(e.eng().join(ah_engine::defaults::text("diagnostics.counters_file"))).unwrap_or_default();
        assert_eq!(read, 0, "{name}: a read passes: {log}");
        if switch == "1" {
            assert_eq!((code, again), (2, 2), "{name}: a force push against a live daemon is held, now and on the marker: {log}");
            assert!(slow && !down, "{name}: a live daemon is marked slow, never down (down={down} slow={slow}): {log}");
            assert!(journal.contains("client_marker\tslow\tfailed\t"), "{name}: the slow marker write is counted with its reason: {journal}");
        } else {
            assert_eq!((code, again), (0, 0), "{name}: switch off: the old down marker passes every call: {log}");
            assert!(down && !slow, "{name}: switch off marks it down (down={down} slow={slow}): {log}");
            assert!(journal.contains("client_marker\tdown\tunchecked\t"), "{name}: the down marker write is counted with its reason: {journal}");
        }
    }
}

/// #905: an open client breaker (files.breaker_until) with a daemon process still there (it holds the singleton lock, a live pid) is
/// load: a force push is held, a read passes. Once the daemon is provably gone (its pid dead) the open breaker passes everything.
#[test]
fn an_open_breaker_holds_a_force_push_while_the_daemon_is_there_and_passes_all_once_it_is_gone() {
    use std::os::fd::AsRawFd;
    let _timing = wrapper_timing_lock();
    let e = Env::new("breakerload", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    std::fs::create_dir_all(e.eng()).unwrap();
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(e.eng().join("e.sock.lock")).unwrap();
    // SAFETY: `lock` is an open file owned by this scope; `flock` takes only its descriptor and a flag.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    std::fs::write(e.eng().join("e.sock.lock"), stand_in.id().to_string()).unwrap();
    fake_server(&e, || Some(b"{\"decision\":\"allow\"}".to_vec()));
    let until = ah_engine::health::now_ms() + 60_000;
    std::fs::write(e.eng().join("breaker.until"), until.to_string()).unwrap();
    let (_, held, _) = e.wrapper_hook(DENY_IN);
    let (_, read, _) = e.wrapper_hook(READ_IN);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait()); // now the lock names a dead pid: provably gone
    let (_, gone, _) = e.wrapper_hook(DENY_IN);
    drop(lock);
    let log = e.health_log();
    assert_eq!(held, 2, "an open breaker with the daemon there holds a force push: {log}");
    assert_eq!(read, 0, "an open breaker with the daemon there passes a read: {log}");
    assert_eq!(gone, 0, "an open breaker with the daemon gone passes everything: {log}");
    assert!(log.contains("skipped_breaker_load"), "the breaker-load skip is logged: {log}");
}

/// A crash-loop cooldown holds a risky call for ALL of it, not only its first minutes: 20 minutes in (past the old 10-minute backstop)
/// a force push is still held, while reads, ordinary local commands and the engine's own recovery verbs (status, doctor, reset) pass.
#[test]
fn a_crash_loop_cooldown_holds_a_force_push_to_its_end_and_passes_reads_and_recovery() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("crashhold", &[("AH_ENGINE_NOSPAWN", "1")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let cooldown = ah_engine::config::ClientConfig::from_env().crash_cooldown.as_millis() as u64;
    let now = ah_engine::health::now_ms();
    let bash =
        |cmd: &str| format!(r#"{{"session_id":"s1","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{{"command":"{cmd}"}}}}"#);
    let mut codes = Vec::new();
    // tripped just now, 20 min ago (past the old backstop), and with 1 min left
    for left in [cooldown, cooldown - 1_200_000, 60_000] {
        std::fs::write(e.eng().join("crashloop.until"), (now + left).to_string()).unwrap();
        let row: Vec<i32> =
            [DENY_IN.to_string(), READ_IN.to_string(), bash("ls -la /tmp"), bash("ah-engine status"), bash("ah-engine doctor"), bash("ah-engine reset")]
                .iter()
                .map(|i| e.wrapper_hook(i).1)
                .collect();
        codes.push((left, row));
    }
    let log = e.health_log();
    for (left, row) in codes {
        assert_eq!(
            row,
            [2, 0, 0, 0, 0, 0],
            "with {left} ms of the cooldown left: a force push is held; a read, a local command, status, doctor and reset pass: {log}"
        );
    }
    assert!(log.contains("skipped_crashloop_hold"), "the hold is logged: {log}");
}

/// The cooldown also ends at once when the engine binary is replaced (a new binary gets its own chance): the latch is cleared and the
/// call is no longer held for it. (With spawning off, the test's own no-daemon rule may still hold a force push, so what is asserted
/// is the latch: the stamp is gone, the reset is logged, and no further call is skipped as a crash-loop hold.)
#[test]
fn a_replaced_engine_binary_ends_the_crash_loop_hold() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("crashbin", &[("AH_ENGINE_NOSPAWN", "1")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let cooldown = ah_engine::config::ClientConfig::from_env().crash_cooldown.as_millis() as u64;
    std::fs::write(e.eng().join("crashloop.until"), (ah_engine::health::now_ms() + cooldown).to_string()).unwrap();
    let (_, held, _) = e.wrapper_hook(DENY_IN);
    let holds = |log: &str| log.lines().filter(|l| l.contains("skipped_crashloop_hold")).count();
    let before = holds(&e.health_log());
    // the recorded binary is not the one that runs now
    std::fs::write(e.eng().join("crashloop.bin"), format!("1 1 {}\n", "0".repeat(64))).unwrap();
    let (_, read, _) = e.wrapper_hook(READ_IN);
    let _ = e.wrapper_hook(DENY_IN);
    let log = e.health_log();
    assert_eq!(held, 2, "held while the cooldown runs: {log}");
    assert!(before > 0, "the first call was held as a crash-loop hold: {log}");
    assert_eq!(read, 0, "a read passes: {log}");
    assert!(log.contains("crashloop_reset"), "the reset is logged: {log}");
    assert!(!e.eng().join("crashloop.until").exists(), "the stamp is gone");
    assert_eq!(holds(&log), before, "no call after the reset is held as a crash-loop hold: {log}");
}

/// A guard call held by the crash-loop latch is told the engine is paused after repeated restarts and when it resumes, not that the
/// engine was too busy (the latch used to ride the load path, so its hold borrowed the load text).
#[test]
fn a_crash_loop_hold_tells_the_engine_is_paused_not_busy() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("crashtext", &[("AH_ENGINE_NOSPAWN", "1")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let cooldown = ah_engine::config::ClientConfig::from_env().crash_cooldown.as_millis() as u64;
    std::fs::write(e.eng().join("crashloop.until"), (ah_engine::health::now_ms() + cooldown).to_string()).unwrap(); // tripped just now
    let mut c = e.cmd();
    c.arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "a force push is held: {err}");
    assert!(err.contains("paused after repeated restarts") && err.contains("resumes in about"), "the hold names the pause and when it ends: {err}");
    assert!(!err.contains("too busy"), "and does not blame load: {err}");
}

/// #905 review: a live daemon that fails every exchange (it holds the singleton lock, a live pid, and answers no frame) holds a force
/// push only for client.load_hold_max_ms with no OK reply; past it the daemon is treated as down (counted hold_expired) and every
/// call passes, so a broken install cannot hold pushes forever. An open breaker with an expired hold run passes everything too.
#[test]
fn a_live_daemon_that_fails_every_exchange_holds_risky_calls_only_for_load_hold_max_ms() {
    use std::os::fd::AsRawFd;
    let _timing = wrapper_timing_lock();
    let e = Env::new(
        "holdcap",
        &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9"), ("AH_ENGINE_LOAD_HOLD_MAX_MS", "400"), ("AH_ENGINE_DOWN_MARKER_TTL_MS", "200")],
    );
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    std::fs::create_dir_all(e.eng()).unwrap();
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(e.eng().join("e.sock.lock")).unwrap();
    // SAFETY: `lock` is an open file owned by this scope; `flock` takes only its descriptor and a flag.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    std::fs::write(e.eng().join("e.sock.lock"), stand_in.id().to_string()).unwrap();
    fake_server(&e, || Some(b"{\"decision\":\"allow\"}".to_vec())); // a reply that is no frame: a failed exchange
    let (_, first, _) = e.wrapper_hook(DENY_IN);
    std::thread::sleep(Duration::from_millis(700)); // past client.load_hold_max_ms and the slow marker's TTL
    let (_, capped, _) = e.wrapper_hook(DENY_IN);
    let down = e.fresh_down_marker();
    // the open breaker with the daemon there, but the hold run already past its cap: everything passes
    std::thread::sleep(Duration::from_millis(300)); // the down marker's TTL
    std::fs::write(e.eng().join("breaker.until"), (ah_engine::health::now_ms() + 60_000).to_string()).unwrap();
    let (_, breaker, _) = e.wrapper_hook(DENY_IN);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    drop(lock);
    let log = e.health_log();
    let journal = std::fs::read_to_string(e.eng().join(ah_engine::defaults::text("diagnostics.counters_file"))).unwrap_or_default();
    assert_eq!(first, 2, "the first failed exchange with the daemon there holds a force push: {log}");
    assert_eq!(capped, 0, "past client.load_hold_max_ms a live but broken daemon no longer holds a force push: {log}");
    assert!(down, "past the cap the daemon is marked down: {log}");
    assert!(journal.contains("client_marker\tdown\thold_expired\t"), "the capped hold is counted with its reason: {journal}");
    assert_eq!(breaker, 0, "an open breaker whose hold run is past the cap passes a force push: {log}");
}

/// #905 review: the hold cap counts a continuous run of holds only. A hold run that ended long ago (an idle gap past
/// client.load_hold_gap_ms) never lets the next failed exchange with a live daemon pass a force push: a new run starts and it is held.
#[test]
fn an_old_hold_run_after_an_idle_gap_never_lets_a_force_push_through() {
    use std::os::fd::AsRawFd;
    let _timing = wrapper_timing_lock();
    let e = Env::new("holdgap", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    std::fs::create_dir_all(e.eng()).unwrap();
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(e.eng().join("e.sock.lock")).unwrap();
    // SAFETY: `lock` is an open file owned by this scope; `flock` takes only its descriptor and a flag.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    std::fs::write(e.eng().join("e.sock.lock"), stand_in.id().to_string()).unwrap();
    fake_server(&e, || Some(b"{\"decision\":\"allow\"}".to_vec())); // a reply that is no frame: a failed exchange
    let old = ah_engine::health::now_ms().saturating_sub(600_000); // a hold run ten minutes ago, nothing since
    let stamp = e.eng().join(ah_engine::defaults::text("files.load_hold_since"));
    std::fs::write(&stamp, old.to_string()).unwrap(); // a run start alone: its last hold is the start
    let (_, code, _) = e.wrapper_hook(DENY_IN);
    let (down, slow) = (e.fresh_down_marker(), e.fresh_slow_marker());
    let run = std::fs::read_to_string(&stamp).unwrap_or_default();
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    drop(lock);
    let log = e.health_log();
    assert_eq!(code, 2, "an old hold run never lets a force push through: {log}");
    assert!(slow && !down, "a new hold run: slow marker, never down (down={down} slow={slow}): {log}");
    let since = run.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    assert!(since > old, "a new hold run starts after the idle gap: {run:?}");
}

/// The call whose failed exchange trips the crash-loop latch is held with the paused text, as the calls after it are, not with the text
/// that blames load.
#[test]
fn the_call_that_trips_the_crash_loop_latch_is_held_with_the_paused_text() {
    use std::os::fd::AsRawFd;
    let _timing = wrapper_timing_lock();
    let e = Env::new("tripcall", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9"), ("AH_ENGINE_CRASH_N", "3")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    std::fs::create_dir_all(e.eng()).unwrap();
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(e.eng().join("e.sock.lock")).unwrap();
    // SAFETY: `lock` is an open file owned by this scope; `flock` takes only its descriptor and a flag.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    std::fs::write(e.eng().join("e.sock.lock"), stand_in.id().to_string()).unwrap();
    fake_server(&e, || Some(b"{\"decision\":\"allow\"}".to_vec())); // a reply that is no frame: a failed exchange
    let now = ah_engine::health::now_ms();
    let crashes: String = (0..3).map(|i| format!("{}\tcrash\tseeded\tdeath {i}\n", now - 1000 + i)).collect();
    std::fs::write(e.eng().join("ah-engine.log"), crashes).unwrap(); // three deaths inside the window: this call trips the latch
    assert!(!e.eng().join("crashloop.until").exists(), "not tripped before the call");
    let mut ch = e.wrapper_cmd_for("PreToolUse").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    drop(lock);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(e.eng().join("crashloop.until").exists(), "this call tripped the latch: {}", e.health_log());
    assert_eq!(o.status.code(), Some(2), "a force push is held: {err}");
    assert!(err.contains("paused after repeated restarts"), "the tripping call names the pause: {err}");
    assert!(!err.contains("too busy"), "and does not blame load: {err}");
}

/// Three deaths within the window make the next call trip the crash-loop latch.
fn seed_deaths(e: &Env) {
    let now = ah_engine::health::now_ms();
    let crashes: String = (0..3).map(|i| format!("{}\tcrash\tseeded\tdeath {i}\n", now - 1000 + i)).collect();
    std::fs::write(e.eng().join("ah-engine.log"), crashes).unwrap();
}

fn tripping_call(e: &Env) -> (Option<i32>, String) {
    seed_deaths(e);
    assert!(!e.eng().join("crashloop.until").exists(), "not tripped before the call");
    let mut ch = e.wrapper_cmd_for("PreToolUse").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// #1441: a failed stamp must leave the deaths eligible for the next decision, even with a writable down marker.
#[test]
fn a_failed_crash_loop_stamp_still_holds_the_retry() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("tripwrite", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_CRASH_N", "3")]);
    std::fs::create_dir_all(e.eng().join("crashloop.until")).unwrap(); // atomic rename cannot replace a directory
    let mut dead = Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    std::fs::write(e.eng().join("e.sock.lock"), dead.id().to_string()).unwrap();
    fake_server(&e, || Some(b"bad frame".to_vec()));
    seed_deaths(&e);
    // Exercise the client directly. A launcher's own deadline can produce a different hold.
    for attempt in 1..=2 {
        let (_, err, code) = e.dispatch("PreToolUse", DENY_IN);
        assert_eq!(code, 2, "attempt {attempt}: {err} {}", e.health_log());
        assert!(err.contains("paused after repeated restarts"), "{err} {}", e.health_log());
        assert!(e.health_log().contains("halt_write_failed"), "{}", e.health_log());
        assert!(!e.eng().join("daemon.down.until").exists(), "{}", e.health_log());
    }
    // A new binary still resets the old deaths, even without a readable pause stamp.
    std::fs::write(e.eng().join("crashloop.bin"), format!("1 1 {}\n", "0".repeat(64))).unwrap();
    let (_, _, code) = e.dispatch("PreToolUse", DENY_IN);
    assert_eq!(code, 0, "{}", e.health_log());
    assert!(e.health_log().contains("crashloop_reset"), "{}", e.health_log());
}

/// A failed launch leaves rollback.request behind. Once that request has aged
/// past the restart interval it must not suppress recovery for the same binary.
#[test]
fn a_failed_crash_loop_stamp_retries_an_expired_rollback_request() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("tripretry", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_CRASH_N", "3"), ("AH_ENGINE_DOWN_MARKER_TTL_MS", "60000")]);
    std::fs::create_dir_all(e.eng().join("crashloop.until")).unwrap();
    std::fs::create_dir_all(e.eng().join("bin")).unwrap();
    let launcher = e.eng().join("bin/ah-hook");
    std::fs::write(&launcher, "#!/bin/sh\necho checked >> \"$AH_ENGINE_DIR/checks\"\n").unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o600)).unwrap();
    seed_deaths(&e);
    assert_eq!(e.dispatch("PreToolUse", DENY_IN).2, 2, "{}", e.health_log());
    assert!(e.health_log().contains("spawn_fail"), "{}", e.health_log());
    let request = e.eng().join("rollback.request");
    let digest = std::fs::read_to_string(&request).unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::File::options().write(true).open(&request).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(e.dispatch("PreToolUse", DENY_IN).2, 2, "{}", e.health_log());
    assert_eq!(e.health_log().matches("\trollback_request\tcrashloop\t").count(), 2, "{}", e.health_log());
    assert!(wait_for(|| std::fs::read_to_string(e.eng().join("checks")).is_ok_and(|s| s == "checked\n")), "{}", e.health_log());
    assert_eq!(std::fs::read_to_string(&request).unwrap(), digest);
    assert_eq!(e.dispatch("PreToolUse", DENY_IN).2, 2, "{}", e.health_log());
    assert_eq!(e.health_log().matches("\trollback_request\tcrashloop\t").count(), 2, "{}", e.health_log());

    // An expired regular file is no more proof of a live pause than a missing stamp.
    std::fs::rename(e.eng().join("crashloop.until"), e.eng().join("old-directory")).unwrap();
    std::fs::write(e.eng().join("crashloop.until"), "0").unwrap();
    std::fs::write(e.eng().join("crashloop.bin"), format!("1 1 {}\n", "0".repeat(64))).unwrap();
    // With spawning disabled and no daemon, the ordinary capacity guard still
    // holds this risky call. It must no longer be a crash-loop hold.
    let holds = e.health_log().matches("\tdispatch_capacity_hold\t").count();
    let (_, err, code) = e.dispatch("PreToolUse", DENY_IN);
    assert_eq!(code, 2, "{err} {}", e.health_log());
    assert_eq!(e.health_log().matches("\tdispatch_capacity_hold\t").count(), holds + 1, "{}", e.health_log());
    assert!(!err.contains("paused after repeated restarts"), "{err}");
    assert!(e.health_log().contains("crashloop_reset"), "{}", e.health_log());
    assert!(!request.exists() && !e.eng().join("crashloop.until").exists());
}

/// A confirmed hang marks a gone process down before checking the crash latch.
/// A failed pause write must retract that marker so the retry reaches the latch.
#[test]
fn a_failed_crash_loop_stamp_after_a_confirmed_hang_holds_the_retry() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("triphung", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_CRASH_N", "3")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), false);
    stand_in.kill().unwrap();
    stand_in.wait().unwrap();
    fake_server(&e, || None);
    let _ = e.dispatch("PreToolUse", DENY_IN); // first observation records suspicion
    assert!(e.health_log().contains("client_hung"), "{}", e.health_log());
    e.wait_down_marker_expired();
    std::fs::create_dir_all(e.eng().join("crashloop.until")).unwrap();
    seed_deaths(&e);
    for attempt in 1..=2 {
        let (_, err, code) = e.dispatch("PreToolUse", DENY_IN);
        assert_eq!(code, 2, "attempt {attempt}: {err} {}", e.health_log());
        assert!(err.contains("paused after repeated restarts"), "{err} {}", e.health_log());
        assert!(!e.eng().join("daemon.down.until").exists(), "{}", e.health_log());
    }
    assert!(e.health_log().contains("halt_write_failed"), "{}", e.health_log());
}

/// The call that trips the latch is held even when the daemon is provably gone (no socket at all): it used to pass, because only the
/// calls after it were held.
#[test]
fn the_call_that_trips_the_crash_loop_latch_is_held_when_the_socket_is_gone() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("tripabsent", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_CRASH_N", "3")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let (code, err) = tripping_call(&e);
    assert!(e.eng().join("crashloop.until").exists(), "this call tripped the latch: {}", e.health_log());
    assert_eq!(code, Some(2), "a force push is held: {err}");
    assert!(err.contains("paused after repeated restarts"), "the tripping call names the pause: {err}");
}

/// The same when a socket file is there but its daemon is gone (a failed exchange, the lock names a dead pid).
#[test]
fn the_call_that_trips_the_crash_loop_latch_is_held_when_the_daemon_is_gone() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("tripgone", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9"), ("AH_ENGINE_CRASH_N", "3")]);
    std::fs::create_dir_all(e.eng()).unwrap();
    let mut dead = Command::new("true").spawn().unwrap();
    ah_engine::discard::harmless(dead.wait());
    std::fs::write(e.eng().join("e.sock.lock"), dead.id().to_string()).unwrap(); // a pid that no longer exists, and no flock held
    fake_server(&e, || Some(b"{\"decision\":\"allow\"}".to_vec())); // a reply that is no frame: a failed exchange
    let (code, err) = tripping_call(&e);
    assert!(e.eng().join("crashloop.until").exists(), "this call tripped the latch: {}", e.health_log());
    assert_eq!(code, Some(2), "a force push is held: {err}");
    assert!(err.contains("paused after repeated restarts"), "the tripping call names the pause: {err}");
}

/// #910: the slow-streak hold has the same continuous-run cap as the failed-exchange hold. A daemon that stays slow (never replies) holds a
/// force push while the run is young; once the run is older than client.load_hold_max_ms with no OK reply the streak marks it down
/// (counted hold_expired) and the force push passes, so a daemon that stays slow cannot hold risky calls forever.
#[test]
fn a_daemon_that_stays_slow_holds_risky_calls_only_for_load_hold_max_ms() {
    let _timing = wrapper_timing_lock();
    let e = Env::new(
        "slowcap",
        &[
            ("AH_ENGINE_NOSPAWN", "1"),
            ("AH_ENGINE_DISPATCH_IN_PROCESS", "0"),
            ("AH_ENGINE_DEADLINE_MS", "150"),
            ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "300"),
            ("AH_ENGINE_SLOW_DOWN_N", "2"),
            ("AH_ENGINE_BREAKER_N", "9"),
            ("AH_ENGINE_LOAD_HOLD_MAX_MS", "2000"), // three late calls come first (610 ms measured)
            ("AH_ENGINE_DOWN_MARKER_TTL_MS", "200"),
        ],
    );
    fake_server(&e, || None); // never replies: every call is a late one
    for _ in 0..2 {
        assert_eq!(e.dispatch("PreToolUse", READ_IN).2, 0, "a late read passes");
    }
    assert!(e.fresh_slow_marker(), "the first streak writes the slow marker: {}", e.health_log());
    // the run as the client timed it: `<start> <last hold>`; past the cap a pass is the rule, not a lost hold
    let run_ms = || {
        let text = std::fs::read_to_string(e.eng().join(ah_engine::defaults::text("files.load_hold_since"))).unwrap_or_default();
        let at: Vec<u64> = text.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        at.last().zip(at.first()).map(|(last, start)| last - start)
    };
    let (_, young, held) = e.dispatch("PreToolUse", DENY_IN);
    println!("TIMING slow run young run_ms={:?} cap_ms=2000 code={held}", run_ms());
    assert_eq!(held, 2, "a force push in a young slow run is held (the run was {:?} ms old, its cap is 2000): {young:?}", run_ms());
    e.wait_down_marker_expired();
    std::thread::sleep(Duration::from_millis(2100)); // the run is now older than client.load_hold_max_ms, with no OK reply in it
    for _ in 0..2 {
        assert_eq!(e.dispatch("PreToolUse", READ_IN).2, 0, "a late read passes");
    }
    let (down, slow) = (e.fresh_down_marker(), e.fresh_slow_marker());
    println!("TIMING slow run old run_ms={:?} cap_ms=2000", run_ms());
    let (_, _, capped) = e.dispatch("PreToolUse", DENY_IN);
    let log = e.health_log();
    let journal = std::fs::read_to_string(e.eng().join(ah_engine::defaults::text("diagnostics.counters_file"))).unwrap_or_default();
    assert!(down && !slow, "past the cap the slow streak marks the daemon down, not slow (down={down} slow={slow}): {log}");
    assert_eq!(capped, 0, "past client.load_hold_max_ms a daemon that stays slow no longer holds a force push: {log}");
    assert!(journal.contains("client_marker\tdown\thold_expired\t"), "the capped hold is counted with its reason: {journal}");
}

/// #910 review: the cap covers the hold of every slow reply, not only a tripped streak. With the default timing a single session
/// never trips the streak (client.slow_down_n slow replies take longer than client.slow_window_ms), yet each late reply holds a
/// force push (LAST_SLOW); past client.load_hold_max_ms with no OK reply the late reply marks the daemon down and the call passes.
#[test]
fn a_slow_daemon_that_never_trips_the_streak_holds_risky_calls_only_for_load_hold_max_ms() {
    let _timing = wrapper_timing_lock();
    let e = Env::new(
        "slowcap1",
        &[
            ("AH_ENGINE_NOSPAWN", "1"),
            ("AH_ENGINE_DISPATCH_IN_PROCESS", "0"),
            ("AH_ENGINE_DEADLINE_MS", "150"),
            ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "300"),
            ("AH_ENGINE_SLOW_DOWN_N", "50"),
            ("AH_ENGINE_BREAKER_N", "50"),
            ("AH_ENGINE_LOAD_HOLD_MAX_MS", "600"),
            ("AH_ENGINE_DOWN_MARKER_TTL_MS", "200"),
        ],
    );
    fake_server(&e, || None); // never replies: every call is a late one, and the streak never trips
    let (_, young, held) = e.dispatch("PreToolUse", DENY_IN);
    assert_eq!(held, 2, "a force push answered late in a young run is held: {young:?}");
    assert!(!e.fresh_slow_marker() && !e.fresh_down_marker(), "one late reply marks nothing: {}", e.health_log());
    std::thread::sleep(Duration::from_millis(700)); // the run is now older than client.load_hold_max_ms, with no OK reply in it
    let (_, _, capped) = e.dispatch("PreToolUse", DENY_IN);
    // read the marker first: it lives only down_marker_ttl_ms (200), and the first `defaults::text` below loads the whole config in
    // this test process (measured ~590 ms under load 11), which outlived the marker when it was checked after
    let marked_down = e.fresh_down_marker();
    let log = e.health_log();
    let journal = std::fs::read_to_string(e.eng().join(ah_engine::defaults::text("diagnostics.counters_file"))).unwrap_or_default();
    assert_eq!(capped, 0, "past client.load_hold_max_ms a late reply no longer holds a force push: {log}");
    assert!(marked_down, "the capped late reply marks the daemon down: {log}");
    assert!(journal.contains("client_marker\tdown\thold_expired\t"), "the capped hold is counted with its reason: {journal}");
}

/// Codex P1 on the merge: in ack mode a daemon that acknowledged the request and then stopped beating must reach the hung path
/// (fail fast, replacement), not wait out the slow window.
#[test]
fn an_acked_request_whose_daemon_stops_beating_is_hung_not_slow() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hback", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat(&e, stand_in.id(), false);
    std::fs::write(e.eng().join(ah_engine::defaults::text("wire.caps_file")), "1").unwrap(); // the daemon announces the ack protocol
    std::fs::create_dir_all(e.eng()).unwrap();
    let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let mut chunk = [0u8; 4096];
            ah_engine::discard::harmless(s.read(&mut chunk)); // the tagged request
            ah_engine::discard::harmless(s.write_all(&ah_engine::wire::ack_req(0))); // acknowledged ...
            std::thread::sleep(Duration::from_millis(2500)); // ... and then nothing, and no heartbeat
        }
    });
    let (_, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING acked-then-silent wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    let log = e.health_log();
    assert_eq!(code, 2, "#905: a hung daemon whose process is there holds a force push: {log}");
    assert!(e.fresh_slow_marker() && !e.fresh_down_marker(), "#905: slow marker, never down: {log}");
    assert!(log.contains("\tclient_hung\t"), "the stale heartbeat must be seen in ack mode: {log}");
    assert!(dt < common::scaled(Duration::from_secs(2)), "an acked-then-silent daemon must fail fast, not wait the slow window: {dt:?} {log}");
}

/// A stale heartbeat seen once only raises suspicion: the call fails open at once, and nothing is signalled until a later call finds
/// the same heartbeat still unchanged (`client.heartbeat_confirm_ms`). A daemon stopped for a while and resumed inside that window
/// beats again, which clears the suspicion: it is never killed and answers the next call itself.
#[test]
fn a_stopped_daemon_that_resumes_before_confirmation_is_not_killed() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbresume", &[]);
    e.warm();
    let old = e.pid().unwrap();
    signal(old, libc::SIGSTOP);
    let (_, code, dt) = e.wrapper_hook(DENY_IN);
    println!("TIMING resumed-daemon suspect call wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    signal(old, libc::SIGCONT);
    e.wait_down_marker_expired();
    let (_, after, _) = e.wrapper_hook(DENY_IN);
    let (survived, same) = (alive(old), e.pid() == Some(old));
    let log = e.health_log();
    assert!(code == 0 || code == 2, "the suspect call exited {code}");
    assert!(log.contains("\tclient_hung\t"), "the stale heartbeat must have been seen: {log}");
    assert!(!log.contains("\tclient_hung_kill\t"), "a daemon that resumed must not be killed: {log}");
    assert!(survived && same, "the resumed daemon must still be the one serving{}", e.diag());
    assert_eq!(after, 2, "the resumed daemon answers the next call itself{}", e.diag());
}

/// A heartbeat that reads old on every sample but keeps moving (the wall clock jumped forward past it, or the beat lands late) is
/// progress, not a hang: the suspicion resets on every change, so the daemon is never signalled however many calls see it stale.
#[test]
fn a_heartbeat_that_reads_old_but_keeps_moving_is_never_killed() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _timing = wrapper_timing_lock();
    let e = Env::new("hbjump", &[]);
    e.warm();
    let old = e.pid().unwrap();
    signal(old, libc::SIGSTOP); // late replies; the heartbeat below stands in for its beat
    let (p, stop) = (e.eng().join("daemon.heartbeat"), Arc::new(AtomicBool::new(false)));
    let toucher = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                if let Ok(f) = std::fs::File::options().write(true).open(&p) {
                    ah_engine::discard::harmless(f.set_modified(std::time::SystemTime::now() - Duration::from_secs(60)));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    for i in 0..3 {
        let (_, code, dt) = e.wrapper_hook(DENY_IN);
        println!("TIMING moving-old-heartbeat call {i} wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
        e.wait_down_marker_expired();
    }
    stop.store(true, Ordering::SeqCst);
    ah_engine::discard::harmless(toucher.join());
    let survived = alive(old);
    signal(old, libc::SIGCONT);
    let log = e.health_log();
    assert!(log.contains("\tclient_hung\t"), "every sample read stale: {log}");
    assert!(!log.contains("\tclient_hung_kill\t"), "a moving heartbeat must never be killed: {log}");
    assert!(survived, "the daemon must still be alive");
}

/// The heartbeat a real daemon of another instance (`other`) wrote, as `(pid, lines)`.
fn heartbeat_lines(other: &Env) -> (u32, Vec<String>) {
    let text = std::fs::read_to_string(other.eng().join("daemon.heartbeat")).unwrap();
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    (lines[0].parse().unwrap(), lines)
}

/// Plant `content` as a long-stale heartbeat in `e`, naming `pid` as the singleton lock holder, behind a slow fake daemon; run a
/// suspect call and, past the down marker, the confirming one.
fn stale_planted_heartbeat_two_calls(e: &Env, pid: u32, content: &str) {
    std::fs::create_dir_all(e.eng()).unwrap();
    let p = e.eng().join("daemon.heartbeat");
    std::fs::write(&p, content).unwrap();
    std::fs::write(e.eng().join("e.sock.lock"), pid.to_string()).unwrap();
    std::fs::File::options().write(true).open(&p).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(60)).unwrap();
    fake_server(e, || {
        std::thread::sleep(Duration::from_millis(1500));
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, "{}"))
    });
    for i in 0..2 {
        if i == 1 {
            e.wait_down_marker_expired();
        }
        let (_, code, dt) = e.wrapper_hook(DENY_IN);
        println!("TIMING planted-heartbeat call {i} wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    }
}

/// P1-2: a heartbeat whose pid now belongs to another process generation (a reused pid: same number, another start time) is
/// never signalled, even when that process is a live engine daemon.
#[test]
fn a_heartbeat_naming_a_reused_pid_is_never_signalled() {
    let _timing = wrapper_timing_lock();
    let other = Env::new("hbreuse-b", &[]);
    other.warm();
    let (pid, mut lines) = heartbeat_lines(&other);
    let e = Env::new("hbreuse-a", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    lines[1] = (lines[1].parse::<u64>().unwrap() + 1).to_string(); // an earlier process that had this pid
    std::fs::create_dir_all(e.eng()).unwrap();
    lines[3] = std::fs::canonicalize(e.eng()).unwrap().to_string_lossy().into_owned(); // this instance
    stale_planted_heartbeat_two_calls(&e, pid, &(lines.join("\n") + "\n"));
    let (survived, log) = (alive(pid) && other.pid() == Some(pid), e.health_log());
    assert!(log.contains("\tclient_hung_spared\t"), "the confirmed hang must reach the identity check and decline: {log}");
    assert!(!log.contains("\tclient_hung_kill\t"), "{log}");
    assert!(survived, "a reused pid must never be signalled");
}

/// P1-2: a heartbeat a daemon of another instance (another state dir) wrote is never acted on here, even with its pid, start time
/// and executable all matching that live daemon.
#[test]
fn a_heartbeat_from_another_instance_is_never_signalled() {
    let _timing = wrapper_timing_lock();
    let other = Env::new("hbinst-b", &[]);
    other.warm();
    let (pid, lines) = heartbeat_lines(&other);
    let e = Env::new("hbinst-a", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    stale_planted_heartbeat_two_calls(&e, pid, &(lines.join("\n") + "\n"));
    let (survived, log) = (alive(pid) && other.pid() == Some(pid), e.health_log());
    assert!(log.contains("\tclient_hung_spared\t"), "the confirmed hang must reach the identity check and decline: {log}");
    assert!(!log.contains("\tclient_hung_kill\t"), "{log}");
    assert!(survived, "another instance's daemon must never be signalled");
}

// ---- ack protocol (GitHub #199/#201): client <-> daemon, phases, undelivered verdicts ----

fn wire_ctl_status(e: &Env) -> serde_json::Value {
    e.status()
}

/// A raw ack-mode exchange the way the client does it: tagged request, ACK(req), reply frame; the caller decides about ACK(res).
fn raw_ack_exchange(e: &Env, send_res: Option<&str>) -> (String, ah_engine::frame::Kind) {
    use std::os::unix::net::UnixStream;
    let sock = ah_engine::paths::socket_in(&e.eng());
    let body = format!("V 0.1.0\n{}\n{DENY_IN}", ah_engine::reqenv::RequestEnv::from_pairs([("HOME", e.dir.join("home").display().to_string())]).to_line());
    let tagged = ah_engine::wire::tag_request(body.as_bytes()).unwrap();
    let mut s = UnixStream::connect(&sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(&tagged).unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let ack_len = loop {
        let n = s.read(&mut chunk).unwrap();
        assert!(n > 0, "closed before ACK(req)");
        buf.extend_from_slice(&chunk[..n]);
        match ah_engine::wire::parse_ack_req(&buf) {
            ah_engine::wire::AckSeen::Need => continue,
            ah_engine::wire::AckSeen::Req { len, .. } => break len,
            ah_engine::wire::AckSeen::No => panic!("no ACK(req): {}", String::from_utf8_lossy(&buf)),
        }
    };
    buf.drain(..ack_len);
    while ah_engine::frame::total_len(&buf).is_none_or(|t| buf.len() < t) {
        let n = s.read(&mut chunk).unwrap();
        assert!(n > 0, "closed before the reply");
        buf.extend_from_slice(&chunk[..n]);
    }
    let (kind, reply) = ah_engine::frame::decode(&buf).unwrap();
    if let Some(stats) = send_res {
        let p = ah_engine::wire::ClientPhases { connect_us: 11, req_ack_us: 22, ack_response_us: 33, retries: 0, launcher: stats.to_string() };
        s.write_all(&ah_engine::wire::ack_res(&p)).unwrap();
    }
    (reply, kind)
}

#[test]
fn ack_protocol_reports_phases_delivery_and_launcher_counters() {
    let e = Env::new("ackphase", &[]);
    e.warm();
    let sock_caps = e.eng().join(ah_engine::defaults::text("wire.caps_file"));
    assert!(sock_caps.exists(), "the daemon announces the ack protocol");
    // a real client call goes through the ack protocol and is blocked as before
    let (out, _, _, _) = e.hook(DENY_IN, false);
    assert!(out.contains("engine-blocked"), "{out}");
    // a raw ack-mode call with ACK(res) carrying launcher counters
    let (reply, kind) = raw_ack_exchange(&e, Some("v=1;startup_us=321;prefix=9;host=claude;soft_wall=2"));
    assert_eq!(kind, ah_engine::frame::Kind::Ok);
    assert!(reply.contains("engine-blocked"), "{reply}");
    assert!(wait_for(|| wire_ctl_status(&e)["wire"]["delivered"].as_u64().unwrap_or(0) >= 2), "{}", wire_ctl_status(&e));
    let st = wire_ctl_status(&e);
    let phases = &st["phases"]["PreToolUse"];
    for ph in ["connect", "req_ack", "ack_response", "delivery", "queue_wait", "judge", "launcher_startup"] {
        assert!(phases[ph]["count"].as_u64().unwrap_or(0) >= 1, "phase {ph} missing: {phases}");
        for q in ["p50_us", "p95_us", "max_us"] {
            assert!(phases[ph][q].is_u64(), "{ph}.{q}: {phases}");
        }
    }
    assert_eq!(st["fail_open"]["in_window"].as_u64(), Some(0), "{}", st["fail_open"]);
    let counters = e.ctl("metrics").unwrap();
    assert!(counters.contains("launcher_counter") && counters.contains("soft_wall"), "the launcher counters reach telemetry: {counters}");
}

#[test]
fn an_unconfirmed_verdict_is_an_undelivered_verdict_fail_open() {
    let e = Env::new("ackundel", &[]);
    e.warm();
    let (_, kind) = raw_ack_exchange(&e, None); // the client reads the verdict and goes away without ACK(res)
    assert_eq!(kind, ah_engine::frame::Kind::Ok);
    assert!(
        wait_for(|| wire_ctl_status(&e)["fail_open"]["totals"].as_array().is_some_and(|t| t.iter().any(|r| r["reason"] == "undelivered_verdict"))),
        "{}",
        wire_ctl_status(&e)["fail_open"]
    );
    assert!(e.health_log().contains("\tundelivered_verdict\t"), "one health-log line per fail-open");
}

#[test]
fn a_client_that_is_gone_before_the_ack_is_not_judged() {
    use std::os::unix::net::UnixStream;
    // One worker, held by a test-hook sleep: the request below is read by a worker only after the sleep, by when its client has long
    // hung up. Without the hold the daemon could read and ACK the request in the instants before the client's close (a race, seen on
    // macOS CI: the request was acked and delivered, nothing was abandoned). The accept loop queues connections in arrival order and
    // reads no request itself, so the single worker meets the holder first and the request second, and a status call third.
    let e = Env::new("ackgone", &[("AH_ENGINE_WORKERS", "1"), ("AH_ENGINE_QUEUE", "8")]);
    e.warm();
    let baseline = wire_ctl_status(&e);
    let before = baseline["requests"].as_u64().unwrap();
    let sock = ah_engine::paths::socket_in(&e.eng());
    let mut holder = sleep_holder_for(&sock, 2_000);
    let body = format!("V 0.1.0\n{}\n{DENY_IN}", ah_engine::reqenv::RequestEnv::from_pairs([("HOME", "/h")]).to_line());
    let mut s = UnixStream::connect(&sock).unwrap();
    s.write_all(&ah_engine::wire::tag_request(body.as_bytes()).unwrap()).unwrap();
    drop(s); // closed with the request still unread
    // not judged either way: where the peer's hang-up is visible when a worker pops the connection (Linux) the worker skips it before
    // reading (gone_skipped); where it is not (macOS) the ACK(req) write is refused (wire.abandoned)
    let dropped = |st: &serde_json::Value| st["wire"]["abandoned"].as_u64().unwrap_or(0) + st["gone_skipped"].as_u64().unwrap_or(0);
    // the holder's reply is the worker's release; the abandoned request is next in the queue and the status call behind it, so the
    // status is answered only once that request has been decided (no polling: every poll would be a request of its own)
    holder.set_read_timeout(Some(common::scaled(Duration::from_secs(30)))).unwrap();
    let mut released = [0u8; 64];
    assert!(holder.read(&mut released).unwrap() > 0, "the sleep holder is answered when its sleep ends");
    let st = wire_ctl_status(&e);
    // against the baseline: on a slow daemon start a warm-up call gives up and is counted as dropped too
    assert_eq!(dropped(&st) - dropped(&baseline), 1, "{}", st);
    // the sleep holder and this status call are the only requests counted; the abandoned one added none
    assert_eq!(st["requests"].as_u64().unwrap(), before + 2, "only the holder and the status call were counted");
}

#[test]
fn an_original_client_still_gets_a_plain_frame_from_the_new_daemon() {
    use std::os::unix::net::UnixStream;
    let e = Env::new("ackold", &[]);
    e.warm();
    let acked_before = wire_ctl_status(&e)["wire"]["acked"].as_u64().unwrap();
    let sock = ah_engine::paths::socket_in(&e.eng());
    let body = format!("V 0.1.0\n{}\n{DENY_IN}", ah_engine::reqenv::RequestEnv::from_pairs([("HOME", e.dir.join("home").display().to_string())]).to_line());
    let mut s = UnixStream::connect(&sock).unwrap();
    s.write_all(body.as_bytes()).unwrap();
    s.shutdown(std::net::Shutdown::Write).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let (kind, reply) = ah_engine::frame::decode(&buf).expect("a bare frame, no ack lines");
    assert_eq!(kind, ah_engine::frame::Kind::Ok);
    assert!(reply.contains("engine-blocked"), "{reply}");
    assert_eq!(wire_ctl_status(&e)["wire"]["acked"].as_u64(), Some(acked_before), "an original request is never acked");
}

#[test]
fn a_client_that_finds_no_ack_announcement_uses_the_original_exchange_with_any_daemon() {
    // the state an older daemon leaves: it never writes the announcement, so the new client must not opt in
    let e = Env::new("ackcaps", &[]);
    e.warm();
    ah_engine::discard::harmless(std::fs::remove_file(e.eng().join(ah_engine::defaults::text("wire.caps_file")))); // keep: simulating a daemon that predates the protocol
    let before = wire_ctl_status(&e)["wire"]["acked"].as_u64().unwrap();
    let (out, _, _, _) = e.hook(DENY_IN, false);
    assert!(out.contains("engine-blocked"), "{out}");
    assert_eq!(wire_ctl_status(&e)["wire"]["acked"].as_u64(), Some(before), "no opt-in without the announcement");
}

#[test]
fn an_engine_fail_open_reaches_the_ack_client_the_counters_and_the_degraded_state() {
    use std::os::unix::net::UnixStream;
    let e = Env::new("ackfo", &[]);
    e.warm();
    let soft = ah_engine::defaults::num("fail_open.soft_per_window");
    let sock = ah_engine::paths::socket_in(&e.eng());
    for i in 0..soft {
        // a request the engine cannot evaluate is answered ERR: a fail-open on the engine's side
        let body = format!("V 0.1.0\n{}\nthis is not json", ah_engine::reqenv::RequestEnv::from_pairs([("HOME", "/h")]).to_line());
        let mut s = UnixStream::connect(&sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.write_all(&ah_engine::wire::tag_request(body.as_bytes()).unwrap()).unwrap();
        let (mut buf, mut chunk) = (Vec::new(), [0u8; 4096]);
        let mut seen = None;
        loop {
            let n = s.read(&mut chunk).unwrap();
            assert!(n > 0, "closed early on round {i}");
            buf.extend_from_slice(&chunk[..n]);
            if let ah_engine::wire::AckSeen::Req { len, .. } = ah_engine::wire::parse_ack_req(&buf) {
                buf.drain(..len);
            }
            if let ah_engine::wire::FoSeen::Fo { len, reason, check, request_id, command_class } = ah_engine::wire::parse_fail_open(&buf) {
                buf.drain(..len);
                assert!(request_id.is_some_and(|id| !id.is_empty()));
                assert_eq!(command_class.as_deref(), Some("none"));
                seen = Some((reason, check));
            }
            if ah_engine::frame::total_len(&buf).is_some_and(|t| buf.len() >= t) {
                break;
            }
        }
        let (kind, _) = ah_engine::frame::decode(&buf).unwrap();
        assert_eq!(kind, ah_engine::frame::Kind::Err);
        assert_eq!(seen.map(|(r, _)| r), Some("internal_error".to_string()), "the reply carries the fail-open");
        let p = ah_engine::wire::ClientPhases::default();
        s.write_all(&ah_engine::wire::ack_res(&p)).unwrap();
    }
    assert!(
        wait_for(|| wire_ctl_status(&e)["fail_open"]["totals"].as_array().is_some_and(|t| t.iter().any(|r| r["reason"] == "internal_error"))),
        "{}",
        wire_ctl_status(&e)["fail_open"]
    );
    let st = wire_ctl_status(&e);
    assert_eq!(st["degraded"], true, "{}", st["fail_open"]);
    assert_eq!(st["fail_open"]["state"], "degraded");
    assert!(e.health_log().contains("\tfail_open\tinternal_error\t"), "one health-log line per fail-open: {}", e.health_log());
}

/// #204: SIGINT starts the same graceful drain as SIGTERM (it used to be ignored) and the daemon exits cleanly.
#[test]
fn sigint_drains_and_exits_like_sigterm() {
    let e = Env::new("sigint", &[]);
    e.warm();
    let pid = e.pid().unwrap();
    signal(pid, libc::SIGINT);
    let gone = wait_for(|| !alive(pid));
    if !gone {
        signal(pid, libc::SIGKILL);
    }
    assert!(gone, "SIGINT must end the daemon{}", e.diag());
    assert!(e.health_log().contains("\texit\tclean\t"), "the drain ends in a clean exit: {}", e.health_log());
}

const STOP_IN: &str = r#"{"session_id":"s1","cwd":"/tmp","hook_event_name":"Stop","stop_hook_active":false}"#;

/// #684 (review of #690, P1-1): a daemon whose heartbeat is fresh but reports NO busy worker (idle marker) is not working on a waiting
/// Stop call. Two triggers: the accept loop is wedged (the connection sits in the backlog, never accepted), and the request is accepted
/// but never picked up (no reply, no worker busy). Both fail the call open within `client.progress_stale_ms` + one poll, not at the
/// 8.6 s Stop window.
#[test]
fn a_stop_call_to_a_daemon_with_no_busy_worker_fails_open_within_the_progress_bound() {
    let _timing = wrapper_timing_lock();
    for name in ["idleaccept", "idlewedged"] {
        let e = Env::new(name, &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
        let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
        fake_heartbeat_line(&e, stand_in.id(), true, "iiiiiiiiii\n");
        if name == "idleaccept" {
            fake_server(&e, || None); // accepts, never picked up
        } else {
            std::fs::create_dir_all(e.eng()).unwrap();
            let l = UnixListener::bind(e.eng().join("e.sock")).unwrap();
            std::mem::forget(l); // bound and listening, never accepts: a wedged accept loop
        }
        let (out, code, dt) = e.wrapper_hook_for("Stop", STOP_IN);
        println!("TIMING idle-heartbeat Stop ({name}) wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
        ah_engine::discard::harmless(stand_in.kill());
        ah_engine::discard::harmless(stand_in.wait());
        assert_eq!((code, out.as_str()), (0, ""), "{name}: fail open: {}", e.health_log());
        let bound = ah_engine::defaults::num("client.progress_stale_ms") + ah_engine::defaults::num("client.heartbeat_poll_ms") + 300;
        assert!(dt < common::scaled(Duration::from_millis(bound)), "{name}: Stop waited {dt:?}, the bound is {bound} ms");
    }
}

/// Fresh idle beats can mean the request is queued. Both client entry points must
/// still apply the configured hold rules, even after the continuous slow timer.
#[test]
fn idle_queue_applies_the_hold_class_in_both_clients() {
    let _timing = wrapper_timing_lock();
    for dispatch in [false, true] {
        let e = Env::new(if dispatch { "idled" } else { "idlev" }, &[("AH_ENGINE_NOSPAWN", "1")]);
        let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
        fake_heartbeat_line(&e, stand_in.id(), true, "iiiiiiiiii\n");
        fake_server(&e, || None);
        for (cmd, want) in [("git stash clear", 2), ("git stash show", 0)] {
            let now = ah_engine::health::now_ms();
            let max = ah_engine::defaults::num("client.load_hold_max_ms");
            std::fs::write(e.eng().join(ah_engine::defaults::text("files.load_hold_since")), format!("{} {now}", now - max - 1)).unwrap();
            let input = serde_json::json!({"hook_event_name":"PreToolUse", "tool_name":"Bash","session_id":"idle", "tool_input":{"command":cmd}}).to_string();
            let code = if dispatch { e.dispatch("PreToolUse", &input).2 } else { e.hook(&input, false).2 };
            assert_eq!(code, want, "{cmd}: {}", e.health_log());
            assert!(e.health_log().contains("progress age idle"), "{}", e.health_log());
        }
        ah_engine::discard::harmless(stand_in.kill());
        ah_engine::discard::harmless(stand_in.wait());
    }
}

/// A heartbeat that is busy only because accepted work is queued (the queued marker, no worker age) is queue depth, not a dead daemon:
/// a request left unanswered for the whole window, past `client.load_hold_max_ms`, still applies the hold class (a destructive call
/// is held, a read passes) and never writes the down marker, so later calls are not passed unchecked for `down_marker_ttl_ms`.
#[test]
fn a_queue_only_busy_heartbeat_never_marks_the_daemon_down() {
    let _timing = wrapper_timing_lock();
    for dispatch in [false, true] {
        let e = Env::new(if dispatch { "queuedd" } else { "queuedv" }, &[("AH_ENGINE_NOSPAWN", "1")]);
        let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
        fake_heartbeat_line(&e, stand_in.id(), true, "qqqqqqqqqq\n");
        fake_server(&e, || None); // accepts, never answers: the request sits in the queue
        for (cmd, want) in [("git stash clear", 2), ("git stash show", 0)] {
            let now = ah_engine::health::now_ms();
            let max = ah_engine::defaults::num("client.load_hold_max_ms");
            std::fs::write(e.eng().join(ah_engine::defaults::text("files.load_hold_since")), format!("{} {now}", now - max - 1)).unwrap();
            let input = serde_json::json!({"hook_event_name":"PreToolUse", "tool_name":"Bash","session_id":"queued", "tool_input":{"command":cmd}}).to_string();
            let code = if dispatch { e.dispatch("PreToolUse", &input).2 } else { e.hook(&input, false).2 };
            assert_eq!(code, want, "{cmd} (dispatch {dispatch}): {}\n{}", e.health_log(), touch_report(&e));
            assert!(
                !e.eng().join(ah_engine::defaults::text("files.daemon_down_marker")).exists() && !e.health_log().contains("hold_expired"),
                "queue depth marked the daemon down: {}",
                e.health_log()
            );
        }
        ah_engine::discard::harmless(stand_in.kill());
        ah_engine::discard::harmless(stand_in.wait());
    }
}

/// #1257: a stuck queue (a live daemon that answers its beats, accepted work, no reply) holds risky calls only for
/// `client.queue_hold_max_ms`: past it the run marks the daemon down (counted hold_expired) and the call passes, in both clients. Under
/// the cap a queued request is still held (the test above).
#[test]
fn a_queue_that_outlasts_queue_hold_max_ms_stops_holding_risky_calls() {
    let _timing = wrapper_timing_lock();
    for dispatch in [false, true] {
        let e = Env::new(if dispatch { "stuckqd" } else { "stuckqv" }, &[("AH_ENGINE_NOSPAWN", "1")]);
        let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
        fake_heartbeat_line(&e, stand_in.id(), true, "qqqqqqqqqq\n");
        fake_server(&e, || None); // accepts, never answers
        let now = ah_engine::health::now_ms();
        let max = ah_engine::defaults::num("client.queue_hold_max_ms");
        std::fs::write(e.eng().join(ah_engine::defaults::text("files.load_hold_since")), format!("{} {now}", now - max - 1)).unwrap();
        let input = serde_json::json!({"hook_event_name":"PreToolUse", "tool_name":"Bash","session_id":"stuck", "tool_input":{"command":"git stash clear"}})
            .to_string();
        let code = if dispatch { e.dispatch("PreToolUse", &input).2 } else { e.hook(&input, false).2 };
        assert_eq!(code, 0, "a queue past client.queue_hold_max_ms no longer holds the call: {}", e.health_log());
        assert!(e.health_log().contains("hold_expired") || e.eng().join(ah_engine::defaults::text("files.daemon_down_marker")).exists(), "{}", e.health_log());
        ah_engine::discard::harmless(stand_in.kill());
        ah_engine::discard::harmless(stand_in.wait());
    }
}

/// #1257: a `queued` beat counts as queue depth only while it is fresh. One older than `client.heartbeat_stale_ms` (a stopped or
/// wedged daemon that stopped rewriting it) says nothing about the queue, so a call whose whole window passes unanswered is
/// `Exch::Slow` (the load cap, which marks the daemon down), never `Exch::QueueIdle` (the longer queue cap that holds risky calls).
/// `exchange` gives the window the deadline's length, so the window ends on the first read timeout and the stale-beat check in
/// `window_expired` is what decides the class; the control run with a fresh beat must still be `QueueIdle`.
#[test]
fn a_stale_queued_heartbeat_is_slow_not_queue_idle() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("stalequeued", &[("AH_ENGINE_NOSPAWN", "1")]);
    let stale = ah_engine::defaults::num("client.heartbeat_stale_ms");
    assert!(stale != 0 && stale < 60_000, "the fixture beat (60 s old) must be older than client.heartbeat_stale_ms ({stale} ms)");
    /// Points AH_ENGINE_DIR at the test's state dir and restores the old value on drop, also when an assertion fails.
    struct DirGuard(Option<std::ffi::OsString>);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            // SAFETY: serialised by the reliability env lock, which the test holds for the guard's whole life.
            unsafe {
                match self.0.take() {
                    Some(d) => std::env::set_var("AH_ENGINE_DIR", d),
                    None => std::env::remove_var("AH_ENGINE_DIR"),
                }
            }
        }
    }
    let _dir_guard = DirGuard(std::env::var_os("AH_ENGINE_DIR"));
    // SAFETY: serialised by the reliability env lock; restored by the guard, and the daemon-facing calls here read the variable per call.
    unsafe { std::env::set_var("AH_ENGINE_DIR", e.eng()) };
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    fake_heartbeat_line(&e, stand_in.id(), false, "qqqqqqqqqq\n"); // queued marker, mtime 60 s old, never rewritten
    fake_server(&e, || None); // accepts, never answers
    let sock = e.eng().join("e.sock");
    let stale_class = ah_engine::client::exchange(&sock, b"x", Duration::from_millis(400));
    // control: the same beat made fresh is queue depth
    let hb = e.eng().join("daemon.heartbeat");
    std::fs::File::options().write(true).open(&hb).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
    let fresh_class = ah_engine::client::exchange(&sock, b"x", Duration::from_millis(400));
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    assert!(matches!(stale_class, ah_engine::client::Exch::Slow(_)), "a stale queued beat is not queue depth: {stale_class:?}");
    assert!(matches!(fresh_class, ah_engine::client::Exch::QueueIdle(_)), "a fresh queued beat is queue depth: {fresh_class:?}");
}

/// #684 (review of #690, P1-1): an idle beat written BEFORE a worker picked the request up must not fail the call open. The beat is
/// fresh and idle when the call is sent, a worker takes the request at once and serves it for 600 ms, and the watchdog's next beat
/// (now busy) comes 700 ms after the idle one, late as under load. The call waits for the real reply: one idle beat is not progress
/// evidence against a request picked up after it.
#[test]
fn an_idle_beat_written_before_the_request_was_picked_up_does_not_fail_a_served_stop_open() {
    let _timing = wrapper_timing_lock();
    let e = Env::new("idlestale", &[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_SLOW_DOWN_N", "9")]);
    let mut stand_in = Command::new("sleep").arg("60").spawn().unwrap();
    let pid = stand_in.id();
    let p = e.eng().join("daemon.heartbeat");
    std::fs::create_dir_all(e.eng()).unwrap();
    let (start, exe) = (ah_engine::procid::start(pid).unwrap(), ah_engine::procid::exe(pid).unwrap());
    let dir = std::fs::canonicalize(e.eng()).unwrap();
    let head = format!("{pid}\n{start}\n{}\n{}\n", exe.display(), dir.display());
    std::fs::write(&p, format!("{head}iiiiiiiiii\n")).unwrap(); // the idle beat, written now (before the send)
    std::fs::write(e.eng().join("e.sock.lock"), pid.to_string()).unwrap();
    let beats = p.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700)); // the starved watchdog's next beat
        while std::fs::write(&beats, format!("{head}{:010}\n", 0)).is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    fake_server(&e, || {
        std::thread::sleep(Duration::from_millis(600)); // a worker actively serving it
        Some(ah_engine::frame::encode(ah_engine::frame::Kind::Ok, &format!("{}served deny", ah_engine::hookio::EXIT2)))
    });
    let (out, code, dt) = e.wrapper_hook_for("Stop", STOP_IN);
    println!("TIMING idle-beat-then-served Stop wall_ms={:.1} rc={code}", dt.as_secs_f64() * 1000.0);
    ah_engine::discard::harmless(stand_in.kill());
    ah_engine::discard::harmless(stand_in.wait());
    // the fake's reply is not a dispatch verdict, so the call ends open either way; what matters is WHEN and WHY: it waited for the
    // worker's reply (600 ms), and never gave up on "no worker busy"
    let log = e.health_log();
    assert!(!log.contains(&no_progress_note()), "gave up on a stale idle beat: {out:?} {log}");
    assert!(dt >= Duration::from_millis(600), "the call returned before the served reply ({dt:?}): {log}");
    assert_eq!(code, 0, "{out}");
}
