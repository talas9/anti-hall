//! End-to-end: real binary, real daemon, isolated HOME + engine dir (never the user's real ~/.anti-hall).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
use crate::common;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");
const RULES: &str = r#"{"version":1,"rules":[{"id":"force","events":["PreToolUse"],"tools":["Bash"],"field":"command","pattern":"git push --force","action":"deny","message":"blocked"}]}"#;
const DENY_IN: &str = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git push --force origin main"}}"#;

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let dir = PathBuf::from("/tmp").join(format!("ah-e2e-{}-{}", tag, std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        std::fs::write(dir.join("rules.json"), RULES).unwrap();
        Env { dir }
    }
    fn cmd(&self, version: &str) -> Command {
        let mut c = crate::common::engine_command(BIN);
        c.env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.dir.join("eng"))
            .env("AH_ENGINE_RULES", self.dir.join("rules.json"))
            .env("AH_ENGINE_VERSION", version)
            .env_remove("AH_ENGINE_NOSPAWN");
        c
    }
    #[track_caller]
    fn hook(&self, version: &str, input: &str) -> (String, i32) {
        self.hook_with(version, input, false)
    }
    /// [`Env::hook`] for a call that polls a daemon still cold-starting: the call may also be held (see below).
    #[track_caller]
    fn hook_cold(&self, version: &str, input: &str) -> (String, i32) {
        self.hook_with(version, input, true)
    }
    #[track_caller]
    fn hook_with(&self, version: &str, input: &str, cold: bool) -> (String, i32) {
        let mut ch = self.cmd(version).arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        // A guard event that cannot be answered because the daemon is unavailable now fails open for this call.
        let code = o.status.code().unwrap_or(-1);
        // the one notice (#229) a call passed through while the daemon is not yet up may print, once per session; and, only for a call
        // that polls a cold start (`cold`), the configured hold notice (#901) for DENY_IN (a force push, a hold class of
        // dispatch.capacity_hold): a daemon still starting past client.cold_guard_wait_ms (an unoptimised build under parallel tests)
        // is load by design, so the risky call is held, never passed, and the caller polls until the daemon answers. Anywhere else a
        // hold is a false load reading and fails the test (#908: a reload on the accept loop once read as an idle daemon). The notice
        // text is the plugin's (dispatch.msg_capacity_hold), not a copy here.
        let err = String::from_utf8_lossy(&o.stderr);
        let hold = ah_engine::defaults::text("dispatch.msg_capacity_hold");
        let hold_lead = hold.split('{').next().unwrap_or("").trim();
        let held = cold && !hold_lead.is_empty() && err.contains(hold_lead);
        assert!(err.is_empty() || held || (err.contains("did not answer this") && err.contains("went through unchecked")), "client wrote to stderr: {err}");
        if held {
            assert_eq!(code, 2, "a held call exits 2, nothing ran: {err}");
            assert!(o.stdout.is_empty(), "a held call prints no verdict");
        }
        (String::from_utf8_lossy(&o.stdout).trim().to_string(), code)
    }
    fn ctl(&self, verb: &str) -> Option<String> {
        let o = self.cmd("0").args(["ctl", verb]).output().unwrap();
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }
    fn pid(&self) -> Option<u32> {
        self.ctl("ping")?.split_whitespace().nth(2)?.parse().ok()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        common::reap(&self.dir.join("eng"), || {
            let _ = self.ctl("stop");
        });
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

fn wait_for(mut f: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(20) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn alive(pid: u32) -> bool {
    Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

#[test]
fn cold_start_denies_and_stays_resident() {
    let e = Env::new("cold");
    // first call may race the cold start: it fails open (exit 0) or, for this force push (a hold class), is held (exit 2; hook_cold
    // checks the hold notice); a retry must be served by the daemon
    let (out, code) = e.hook_cold("0.1.0", DENY_IN);
    let (out, code) = if out.is_empty() {
        assert!(code == 0 || code == 2, "a cold start without a fallback fails open or holds this call: {code}");
        assert!(wait_for(|| e.pid().is_some()));
        e.hook("0.1.0", DENY_IN)
    } else {
        (out, code)
    };
    assert_eq!(code, 0);
    assert!(out.contains(r#""permissionDecision":"deny""#), "{out}");
    assert!(e.pid().is_some());
}

#[test]
fn concurrent_cold_starts_spawn_one_daemon() {
    let e = Env::new("conc");
    let hs: Vec<_> = (0..12)
        .map(|_| {
            let mut c = e.cmd("0.1.0");
            c.arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut ch = c.spawn().unwrap();
            ch.stdin.take().unwrap().write_all(DENY_IN.as_bytes()).unwrap();
            ch
        })
        .collect();
    // every call races the cold start: it is answered or fails open (exit 0), or, DENY_IN being a force push (a hold class of
    // dispatch.capacity_hold), is held with the plugin's notice (exit 2, nothing ran) while the daemon is still starting (#901)
    let hold = ah_engine::defaults::text("dispatch.msg_capacity_hold");
    let hold_lead = hold.split('{').next().unwrap_or("").trim();
    for h in hs {
        let o = h.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        let held = o.status.code() == Some(2) && !hold_lead.is_empty() && err.contains(hold_lead) && o.stdout.is_empty();
        assert!(o.status.code() == Some(0) || held, "{:?} stdout {} stderr {err}", o.status.code(), String::from_utf8_lossy(&o.stdout));
    }
    assert!(wait_for(|| e.pid().is_some()));
    std::thread::sleep(Duration::from_millis(300)); // let losers of the lock race exit
    let n = Command::new("pgrep").args(["-f", &format!("{} serve", BIN)]).output().unwrap();
    let mine: Vec<_> = String::from_utf8_lossy(&n.stdout).lines().filter(|l| !l.is_empty()).filter_map(|l| l.trim().parse::<u32>().ok()).collect();
    // pgrep matches every daemon of every parallel test, so count only this env's lock holder instead
    let lock = e.dir.join("eng").join("e.sock.lock");
    let holders = Command::new("lsof").arg(&lock).output().unwrap();
    let pids: std::collections::HashSet<_> =
        String::from_utf8_lossy(&holders.stdout).lines().skip(1).filter_map(|l| l.split_whitespace().nth(1).map(String::from)).collect();
    assert_eq!(pids.len(), 1, "lock holders: {pids:?} (all engine daemons: {mine:?})");
}

#[test]
fn stale_socket_and_dead_lock_are_recovered() {
    let e = Env::new("stale");
    let eng = e.dir.join("eng");
    std::fs::create_dir_all(&eng).unwrap();
    // a leftover socket FILE from a crashed daemon (nothing listening) + an unlocked lock file
    let _l = std::os::unix::net::UnixListener::bind(eng.join("e.sock")).unwrap();
    drop(_l); // closes the fd; the file stays, connect() now gets ECONNREFUSED
    assert!(Path::new(&eng.join("e.sock")).exists());
    std::fs::write(eng.join("e.sock.lock"), "").unwrap();
    let mut out = String::new();
    assert!(wait_for(|| {
        out = e.hook_cold("0.1.0", DENY_IN).0;
        !out.is_empty()
    }));
    assert!(out.contains("deny"));
}

#[test]
fn newer_client_hands_off_to_new_build() {
    let e = Env::new("handoff");
    assert!(wait_for(|| !e.hook_cold("0.1.0", DENY_IN).0.is_empty()));
    let old = e.pid().unwrap();
    assert!(e.ctl("ping").unwrap().contains(" 0.1.0 ") || e.ctl("ping").unwrap().starts_with("pong 0.1.0"));
    // client at 0.2.0: the in-flight request is still answered by the old daemon
    let (out, code) = e.hook("0.2.0", DENY_IN);
    assert_eq!(code, 0);
    assert!(out.contains("deny"), "in-flight request must still be served: {out:?}");
    assert!(wait_for(|| !alive(old)), "old daemon must exit");
    // next client cold-starts the new build
    let mut ping = String::new();
    assert!(
        wait_for(|| {
            let (out, _) = e.hook_cold("0.2.0", DENY_IN);
            if !out.contains("deny") {
                return false;
            }
            ping = e.ctl("ping").unwrap_or_default();
            ping.starts_with("pong 0.2.0 ")
        }),
        "the new build answers a ping"
    );
    assert!(ping.starts_with("pong 0.2.0 "), "{ping}");
    let new = ping.split_whitespace().nth(2).and_then(|p| p.parse::<u32>().ok()).unwrap();
    assert_ne!(new, old);
}

#[test]
fn older_client_does_not_restart_newer_daemon() {
    let e = Env::new("older");
    assert!(wait_for(|| !e.hook_cold("0.2.0", DENY_IN).0.is_empty()));
    let pid = e.pid().unwrap();
    assert!(e.hook("0.1.0", DENY_IN).0.contains("deny"));
    assert_eq!(e.pid().unwrap(), pid);
}

#[test]
fn rules_reload_on_file_change_and_bad_edit_keeps_old_rules() {
    let e = Env::new("reload");
    assert!(wait_for(|| !e.hook_cold("0.1.0", DENY_IN).0.is_empty()));
    let fingerprint = || -> String {
        let st: serde_json::Value = serde_json::from_str(&e.ctl("status").expect("daemon status")).unwrap();
        st["rules"]["fingerprint"].as_str().expect("the rules fingerprint").to_string()
    };
    let before = fingerprint();
    std::fs::write(e.dir.join("rules.json"), "{ this is not json").unwrap();
    // `ctl reload` re-reads the file before it answers, so the bad edit has been judged when it returns; the watcher may have judged
    // it first, which keeps the same rules. No sleep stands in for "the daemon has looked by now".
    // the call can be refused or time out while the watcher's own reload (from the write above) holds the reload gate on a loaded
    // machine, so it is retried (bounded) until the daemon answers ok; each failed attempt's elapsed time is kept for the message
    let mut failed_ms: Vec<u128> = Vec::new();
    let poll = Instant::now();
    let mut reloaded = None;
    while poll.elapsed() < Duration::from_secs(20) {
        let t = Instant::now();
        reloaded = e.ctl("reload");
        if reloaded.as_deref() == Some("ok") {
            break;
        }
        failed_ms.push(t.elapsed().as_millis());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(reloaded.as_deref(), Some("ok"), "ctl reload never answered ok; failed attempts (ms each): {failed_ms:?}");
    assert_eq!(fingerprint(), before, "bad edit must keep previous rules");
    // and the kept rules still decide (a hook call on a loaded machine may be answered late, so it is awaited, not sampled once)
    assert!(wait_for(|| e.hook("0.1.0", DENY_IN).0.contains("deny")), "bad edit must keep previous rules");
    std::fs::write(e.dir.join("rules.json"), r#"{"version":1,"rules":[]}"#).unwrap();
    assert!(wait_for(|| e.hook("0.1.0", DENY_IN).0.is_empty()), "new (empty) rules must take effect");
    // SIGHUP path
    std::fs::write(e.dir.join("rules.json"), RULES).unwrap();
    let pid = e.pid().unwrap();
    Command::new("kill").args(["-HUP", &pid.to_string()]).status().unwrap();
    assert!(wait_for(|| e.hook("0.1.0", DENY_IN).0.contains("deny")));
}

#[test]
fn fail_open_everywhere() {
    let e = Env::new("failopen");
    // Garbage in, no daemon spawn possible, and an unwritable dir all fail open without Node hand-over: no verdict is no deny.
    for input in ["", "not json", "{}", "\u{0}\u{1}", r#"{"hook_event_name":"PreToolUse"}"#] {
        let (out, code) = e.hook("0.1.0", input);
        assert!(out.is_empty() && code == 0, "{input:?}: {code}");
    }
    // #885: an engine that cannot answer is not a verdict. A call in a hold class of dispatch.capacity_hold (a force push) is HELD
    // with the capacity notice (exit 2, nothing ran), never let through silently; a read-only call still fails open (exit 0).
    let hold = ah_engine::defaults::text("dispatch.msg_capacity_hold");
    let hold_lead = hold.split('{').next().unwrap_or("").trim().to_string();
    assert!(!hold_lead.is_empty());
    let read_only = r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git status"}}"#;
    let run = |envs: &[(&str, &str)], input: &str| {
        let mut c = e.cmd("0.1.0");
        c.envs(envs.iter().copied());
        let mut ch = c.arg("hook").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        ch.wait_with_output().unwrap()
    };
    // no daemon spawn possible (spawning off, a missing engine dir), and an unwritable engine dir WITH spawning enabled (the daemon
    // cannot start, not even the spawn lock can be created)
    for envs in [&[("AH_ENGINE_NOSPAWN", "1"), ("AH_ENGINE_DIR", "/nonexistent/x")][..], &[("AH_ENGINE_DIR", "/proc/none/x"), ("TMPDIR", "/nonexistent")][..]] {
        let o = run(envs, DENY_IN);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.code() == Some(2) && o.stdout.is_empty() && err.contains(&hold_lead), "{envs:?}: a force push is held: {o:?}");
        let o = run(envs, read_only);
        assert!(o.status.code() == Some(0) && o.stdout.is_empty(), "{envs:?}: a read-only call fails open: {o:?}");
    }
}
