//! The bounded subprocess every host (harness) call runs through. One call: a wall-clock timeout (only the engine's own child is
//! killed), a stdout cap, an optional stdin body (written on its own thread, so a child that fills its stdout before reading
//! stdin cannot deadlock the call), a missing binary reported as such (never retried here). Behind a trait so the tests use a
//! scripted runner; [`System`] is the real one. Moved here from `ah-mesh` `dsact/runner.rs` (T-119 #1106), which re-exports it.
use crate::defaults;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// What to run. `bin` is the executable; `None` means the configured hivecontrol.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunSpec {
    /// The bin.
    pub bin: Option<String>,
    /// The args.
    pub args: Vec<String>,
    /// The cwd.
    pub cwd: Option<String>,
    /// The timeout ms.
    pub timeout_ms: u64,
    /// Most bytes of stdout kept; 0 is the configured default. A destructive read sets it high, and checks [`RunResult::truncated`].
    pub cap_bytes: u64,
    /// Environment variables whose NAME starts with one of these are removed from the child's environment (so a daemon started from
    /// a workspace never hands its workspace identity to a child that must act as the project).
    pub scrub_env: Vec<String>,
    /// A body written to the child's stdin, then closed (a message body never goes in argv). `None`: stdin is the null device.
    pub stdin: Option<String>,
    /// A read-only lookup: the child runs as its own tracked process group (the daemon kills it at exit), and whatever still holds its
    /// pipes once it ended or timed out is killed with it, so no reader outlives the call.
    pub lookup: bool,
}

/// What came back.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunResult {
    /// The ok.
    pub ok: bool,
    /// The status.
    pub status: Option<i32>,
    /// The stdout.
    pub stdout: String,
    /// The stderr.
    pub stderr: String,
    /// The timed out.
    pub timed_out: bool,
    /// The executable does not exist (or may not be run): DevSwarm is not installed.
    pub missing: bool,
    /// More stdout was written than the cap kept (the rest was read and dropped).
    pub truncated: bool,
    /// More stderr was written than the cap kept.
    pub stderr_truncated: bool,
    /// A stream did not reach its end in time (a holder of the pipe is still alive, or the read failed): what was read is a prefix of
    /// the whole, and the child's own verdict stands. Only a caller that must see the WHOLE output (the version probe) reads it.
    pub unterminated: bool,
    /// The signal that ended the process (none: it exited, or never ran).
    pub signal: Option<i32>,
    /// The error.
    pub error: Option<String>,
}

/// Runs one command.
pub trait Runner {
    /// The run.
    fn run(&self, spec: &RunSpec) -> RunResult;
    /// The run with the child's WHOLE environment given (a harness op's request environment: identity, PATH, HOME, overrides),
    /// replacing the process's own; `scrub_env` still applies to it. A scripted runner has no environment to set: by default the
    /// environment is ignored.
    fn run_env(&self, spec: &RunSpec, env: &std::collections::HashMap<String, String>) -> RunResult {
        let _unused = env; // keep: a runner that starts no process has no environment to give
        self.run(spec)
    }
    /// [`Runner::run`] answering to the absolute `deadline` of the call it belongs to (a runner that starts no process ignores it).
    fn run_by(&self, spec: &RunSpec, deadline: Instant) -> RunResult {
        let _unused = deadline;
        self.run(spec)
    }
    /// [`Runner::run_env`] answering to the absolute `deadline` of the call it belongs to.
    fn run_env_by(&self, spec: &RunSpec, env: &std::collections::HashMap<String, String>, deadline: Instant) -> RunResult {
        let _unused = deadline;
        self.run_env(spec, env)
    }
}

/// The real runner.
pub struct System {
    /// The hivecontrol executable (the configured name, or an absolute path in tests).
    pub hc: String,
}

impl System {
    /// The configured hivecontrol.
    pub fn configured() -> System {
        System { hc: defaults::text("devswarm_act.hc_bin").to_string() }
    }
}

/// A pipe being read on its own thread. What was read so far is always available: a grandchild that keeps the pipe open after the
/// child was killed must not make the output the child already printed disappear (a destructive read cannot be repeated).
struct Drained {
    buf: Arc<Mutex<(Vec<u8>, bool)>>,
    done: mpsc::Receiver<()>,
}

impl Drained {
    /// Wait up to `grace` for the end of the stream, then take what was read, whether more than the cap was dropped, and whether the
    /// stream reached its end (a holder of the pipe still alive, or a failed read, is not an end).
    fn finish(self, grace: Duration) -> (Vec<u8>, bool, bool) {
        let ended = self.done.recv_timeout(grace).is_ok();
        let (bytes, cut) = self.buf.lock().map(|g| g.clone()).unwrap_or_default();
        (bytes, cut, ended)
    }
}

fn drain(mut r: impl Read + Send + 'static, cap: usize) -> Drained {
    let buf = Arc::new(Mutex::new((Vec::new(), false)));
    let (tx, rx) = mpsc::channel();
    let shared = buf.clone();
    let reader = std::thread::Builder::new().name(defaults::text("devswarm_act.pipe_thread_name").to_string()).spawn(move || {
        let mut chunk: Vec<u8> = std::iter::repeat_n(0, defaults::num("devswarm_act.read_chunk_bytes") as usize).collect();
        loop {
            match r.read(&mut chunk) {
                Ok(0) => break,
                // a read ERROR is not the end of the stream: it leaves without the end signal, so the caller sees the stream unended
                Err(_) => return,
                Ok(n) => {
                    // keep reading past the cap so the child never blocks on a full pipe
                    if let Ok(mut g) = shared.lock() {
                        let room = cap.saturating_sub(g.0.len());
                        g.1 |= n > room;
                        g.0.extend_from_slice(chunk.get(..n.min(room)).unwrap_or_default());
                    }
                }
            }
        }
        let _sent = tx.send(()); // keep: the receiver is gone only after its own timeout
    });
    // a thread the system will not start reads nothing: the stream then ends at once for the caller, who takes what was read (nothing)
    crate::discard::logged_ok("hc_pipe_thread", reader);
    Drained { buf, done: rx }
}

impl Runner for System {
    fn run(&self, spec: &RunSpec) -> RunResult {
        self.spawn(spec, None)
    }

    fn run_env(&self, spec: &RunSpec, env: &std::collections::HashMap<String, String>) -> RunResult {
        self.spawn(spec, Some(env))
    }
}

impl System {
    /// The command `spec` describes (or the result of a call that must not start: the test guard refused the CLI). `guard_path` is
    /// the PATH a bare CLI name is looked up on for the guard (`None`: the process's own).
    fn command(&self, spec: &RunSpec, env: Option<&std::collections::HashMap<String, String>>, guard_path: Option<&str>) -> Result<Command, RunResult> {
        let bin = spec.bin.clone().unwrap_or_else(|| self.hc.clone());
        // a test build never reaches the real DevSwarm CLI (src/hcguard.rs): a refused call reads as a missing binary
        if let Err(why) = crate::hcguard::permit(&bin, guard_path) {
            return Err(RunResult { missing: true, error: Some(why), ..RunResult::default() });
        }
        let mut cmd = Command::new(&bin);
        let stdin = if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() };
        cmd.args(&spec.args).stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(env) = env {
            cmd.env_clear().envs(env.iter().filter(|(k, _)| {
                crate::defaults::shipped("request_env.peer_pid_key").as_str() != Some(k.as_str()) && !spec.scrub_env.iter().any(|p| k.starts_with(p.as_str()))
            }));
        } else if !spec.scrub_env.is_empty() {
            for (k, _) in std::env::vars_os() {
                if k.to_str().is_some_and(|k| spec.scrub_env.iter().any(|p| k.starts_with(p.as_str()))) {
                    cmd.env_remove(&k);
                }
            }
        }
        if let Some(peer_key) = crate::defaults::shipped("request_env.peer_pid_key").as_str() {
            cmd.env_remove(peer_key);
        }
        if let Some(c) = &spec.cwd {
            cmd.current_dir(c);
        }
        crate::proc::apply_git_env(&mut cmd);
        Ok(cmd)
    }

    /// The run a script's op gets: through the engine's own bounded child runner ([`crate::proc::run`], the one `ah.exec` uses). The
    /// child is its own process group, killed whole at the deadline and when its output is not complete (a helper that keeps stdout
    /// open makes the run UNREAD: no stdout, no status, never a short answer). `env` is the child's whole environment; no stdin.
    pub fn run_script(&self, spec: &RunSpec, env: &std::collections::HashMap<String, String>) -> RunResult {
        self.run_script_by(Instant::now() + Duration::from_millis(spec.timeout_ms), spec, env)
    }

    /// [`System::run_script`] under the absolute `call_deadline` of the op call it belongs to (never later than the run's own
    /// `timeout_ms` from now), so the time command preparation takes cannot extend the call.
    pub fn run_script_by(&self, call_deadline: Instant, spec: &RunSpec, env: &std::collections::HashMap<String, String>) -> RunResult {
        // the deadline is fixed before anything is prepared: command preparation, spawn, wait and output all answer to this one Instant
        let deadline = call_deadline.min(Instant::now() + Duration::from_millis(spec.timeout_ms));
        let bin = spec.bin.clone().unwrap_or_else(|| self.hc.clone());
        if spec.stdin.is_some() {
            return RunResult { error: Some(defaults::render("harness.err_script_stdin", &[("bin", &bin)])), ..RunResult::default() };
        }
        let cmd = match self.command(spec, Some(env), env.get(defaults::text("devswarm_act.hc_guard_path_env")).map(String::as_str)) {
            Ok(c) => c,
            Err(refused) => return refused,
        };
        let cap = if spec.cap_bytes > 0 { spec.cap_bytes as usize } else { defaults::num("script.exec_output_max_bytes") as usize };
        match crate::proc::run_by_flagged(cmd, &bin, deadline, defaults::millis("script.exec_poll_ms")) {
            Ok(c) => {
                let (o, stdout_cut, stderr_cut) = (c.output, c.stdout_cut, c.stderr_cut);
                let cut = |b: &[u8]| String::from_utf8_lossy(b.get(..b.len().min(cap)).unwrap_or_default()).into_owned();
                RunResult {
                    ok: o.status.success(),
                    status: o.status.code(),
                    signal: std::os::unix::process::ExitStatusExt::signal(&o.status),
                    truncated: stdout_cut || o.stdout.len() > cap,
                    stderr_truncated: stderr_cut || o.stderr.len() > cap,
                    stdout: cut(&o.stdout),
                    stderr: cut(&o.stderr),
                    ..RunResult::default()
                }
            }
            Err(crate::proc::Error::Timeout | crate::proc::Error::Blocked) => {
                RunResult { timed_out: true, error: Some(defaults::render("devswarm_act.msg_timeout", &[("ms", &spec.timeout_ms)])), ..RunResult::default() }
            }
            Err(crate::proc::Error::Spawn(e)) => RunResult {
                missing: matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied),
                error: Some(e.to_string()),
                ..RunResult::default()
            },
            // its output was not complete (a helper kept a pipe open) or its state could not be read: no answer, never a short one
            Err(e) => RunResult { error: Some(e.into_io().to_string()), ..RunResult::default() },
        }
    }

    fn spawn(&self, spec: &RunSpec, env: Option<&std::collections::HashMap<String, String>>) -> RunResult {
        let mut cmd = match self.command(spec, env, None) {
            Ok(c) => c,
            Err(refused) => return refused,
        };
        if spec.lookup {
            std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let missing = matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied);
                return RunResult { missing, error: Some(e.to_string()), ..RunResult::default() };
            }
        };
        let mut tracked = spec.lookup.then(|| crate::proc::track(child.id()));
        if let (Some(body), Some(mut pipe)) = (spec.stdin.clone(), child.stdin.take()) {
            // its own thread: a child that writes a full stdout pipe before reading stdin must not block this call; the pipe
            // closes when the thread drops it (end of input for the child)
            let writer = std::thread::Builder::new().name(defaults::text("devswarm_act.pipe_thread_name").to_string()).spawn(move || {
                crate::discard::harmless(pipe.write_all(body.as_bytes())); // keep: a child that exits without reading its input is its own answer
            });
            crate::discard::logged_ok("hc_stdin_thread", writer);
        }
        let cap = if spec.cap_bytes > 0 { spec.cap_bytes as usize } else { defaults::num("devswarm_act.output_cap_bytes") as usize };
        let out_rx = child.stdout.take().map(|s| drain(s, cap));
        let err_rx = child.stderr.take().map(|s| drain(s, cap));
        let started = Instant::now();
        let limit = Duration::from_millis(spec.timeout_ms);
        let poll = Duration::from_millis(defaults::num("devswarm_act.poll_ms"));
        // a call that outlives `poll_fast_ms` is a long poll (the ingest monitor waits up to 30 s for a message): checking it every
        // `poll_ms` was a hundred wake-ups a second per running drain for the whole wait, so past that window it is checked every `poll_slow_ms`
        let (fast, slow) =
            (Duration::from_millis(defaults::num("devswarm_act.poll_fast_ms")), Duration::from_millis(defaults::num("devswarm_act.poll_slow_ms")));
        let mut timed_out = false;
        let status = loop {
            if let Some(group) = &tracked {
                // try_wait reaps an exited child. Reserve its PID through the
                // pipe grace period so neither shutdown nor a late pipe can
                // signal an unrelated group that reused the number.
                match group.exited() {
                    Ok(true) => break None,
                    Ok(false) => {}
                    Err(_) => {
                        // Unable to prove ownership. Stop targeting the group
                        // before falling back to the ordinary child wait.
                        drop(tracked.take());
                        continue;
                    }
                }
            } else {
                match child.try_wait() {
                    Ok(Some(s)) => break Some(s),
                    Ok(None) => {}
                    Err(_) => break None,
                }
            }
            if started.elapsed() >= limit {
                timed_out = true;
                if let Some(group) = &tracked {
                    group.kill(); // the whole group, before the leader is reaped
                    break None;
                }
                crate::discard::harmless(child.kill()); // keep: the child may have exited between the check and the kill
                break child.wait().ok();
            }
            std::thread::sleep(nap_for(started.elapsed(), limit, poll, fast, slow));
        };
        // a grandchild may hold the pipe open: wait a bounded while for what was written
        let grace = poll.saturating_mul(defaults::num("devswarm_act.poll_ms").max(1) as u32);
        let text = |rx: Option<Drained>| {
            rx.map(|r| r.finish(grace)).map(|(b, d, e)| (String::from_utf8_lossy(&b).into_owned(), d, e)).unwrap_or((String::new(), false, true))
        };
        let ((stdout, truncated, out_ended), (stderr, stderr_truncated, err_ended)) = (text(out_rx), text(err_rx));
        let status = if let Some(group) = tracked {
            if !timed_out && !(out_ended && err_ended) {
                group.kill();
            }
            drop(group); // unregister before releasing the PID
            child.wait().ok()
        } else {
            status
        };
        let code = status.and_then(|s| s.code());
        let signal = status.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s));
        RunResult {
            ok: !timed_out && status.is_some_and(|s| s.success()),
            status: code,
            stdout,
            stderr,
            timed_out,
            missing: false,
            truncated,
            stderr_truncated,
            unterminated: !(out_ended && err_ended),
            signal,
            error: timed_out.then(|| defaults::render("devswarm_act.msg_timeout", &[("ms", &spec.timeout_ms)])),
        }
    }
}

/// How long the wait loop sleeps before looking at the child again: `poll` while the call is younger than `fast`, `slow` (never less
/// than `poll`) after, and never past the timeout of the call.
fn nap_for(elapsed: Duration, limit: Duration, poll: Duration, fast: Duration, slow: Duration) -> Duration {
    let nap = if elapsed < fast { poll } else { slow.max(poll) };
    nap.min(limit.saturating_sub(elapsed))
}

/// The first `major.minor.patch` in `text`, as numbers (`hivecontrol 2.5.3` -> [2,5,3]); `None` when there is none.
pub fn parse_version(text: &str) -> Option<Vec<u64>> {
    let need = defaults::num("devswarm_act.version_min_parts") as usize;
    // each run of digits and dots, in order; the first with enough numeric parts is the version
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|run| run.split('.').filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect::<Vec<u64>>())
        .find(|parts| parts.len() >= need)
}

/// `have >= want`, part by part (missing parts count as 0).
pub fn at_least(have: &[u64], want: &[u64]) -> bool {
    for i in 0..have.len().max(want.len()) {
        let (h, w) = (have.get(i).copied().unwrap_or(0), want.get(i).copied().unwrap_or(0));
        if h != w {
            return h > w;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, timeout_ms: u64) -> RunSpec {
        RunSpec {
            bin: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            cwd: None,
            timeout_ms,
            cap_bytes: 0,
            scrub_env: Vec::new(),
            stdin: None,
            lookup: false,
        }
    }

    #[test]
    fn a_script_run_cut_at_the_process_cap_is_truncated_even_when_the_marker_fits_under_the_script_cap() {
        crate::defaults::init().unwrap();
        let proc_cap = defaults::num("mem.proc_output_max_bytes");
        let spec = RunSpec { cap_bytes: proc_cap * 2, ..sh(&format!("head -c {} /dev/zero", proc_cap + 10), 20_000) };
        let r = System::configured().run_script(&spec, &std::collections::HashMap::new());
        assert!(r.ok && (r.stdout.len() as u64) < spec.cap_bytes, "the cut text, marker included, fits under the script cap");
        assert!(r.truncated, "the process-cap cut is carried to the result");
    }

    #[test]
    fn a_pipe_read_error_marks_the_drained_output_truncated_never_a_clean_end() {
        crate::defaults::init().unwrap();
        struct Fails(bool);
        impl Read for Fails {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                if std::mem::replace(&mut self.0, true) {
                    return Err(std::io::Error::other("pipe broke"));
                }
                b[..5].copy_from_slice(b"1.2.3");
                Ok(5)
            }
        }
        let (bytes, cut, ended) = drain(Fails(false), 1024).finish(Duration::from_secs(5));
        assert_eq!(bytes, b"1.2.3", "the prefix read before the error is kept");
        assert!(!cut && !ended, "a read error is an unended stream (never a clean end), not a cap cut");
        // control: a clean end of stream is not cut
        let (bytes, cut, ended) = drain(&b"1.2.3"[..], 1024).finish(Duration::from_secs(5));
        assert_eq!((bytes.as_slice(), cut, ended), (&b"1.2.3"[..], false, true));
    }

    #[test]
    fn a_pipe_drain_timeout_marks_the_run_unterminated_never_truncated() {
        crate::defaults::init().unwrap();
        // the child exits at once but a background helper keeps stdout open: the read never reaches the end of the stream
        let r = System::configured().run(&sh("echo 1.2.3; sleep 3 &", 10_000));
        assert!(r.ok && r.stdout.starts_with("1.2.3"), "{r:?}");
        assert!(r.unterminated && !r.truncated, "an unfinished drain is unterminated, and only the cap sets truncated: {r:?}");
        let r = System::configured().run(&sh("echo 1.2.3", 10_000));
        assert!(r.ok && !r.truncated && !r.stderr_truncated && !r.unterminated, "a finished drain is whole: {r:?}");
    }

    #[test]
    fn the_version_is_the_first_run_of_digits_and_dots_with_enough_parts() {
        crate::defaults::init().unwrap();
        assert_eq!(parse_version("hivecontrol 2.5.3 (build 9)"), Some(vec![2, 5, 3]));
        assert_eq!(parse_version("v1 then 10.20.30-beta"), Some(vec![10, 20, 30]));
        assert_eq!(parse_version("x.1.2.3."), Some(vec![1, 2, 3]));
        assert_eq!(parse_version("nothing 7"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn a_stdin_body_reaches_the_child_whole_and_no_body_reads_as_empty_input() {
        crate::defaults::init().unwrap();
        let body: String = "line of a message body\n".repeat(20_000); // larger than a pipe buffer
        let r = System::configured().run(&RunSpec { stdin: Some(body.clone()), ..sh("wc -c", 10_000) });
        assert_eq!((r.ok, r.stdout.trim().parse::<usize>().ok()), (true, Some(body.len())), "{r:?}");
        let r = System::configured().run(&sh("wc -c", 10_000));
        assert_eq!(r.stdout.trim(), "0", "{r:?}");
        // a child that writes a large stdout before reading its input does not deadlock the call
        let r = System::configured().run(&RunSpec { stdin: Some(body.clone()), ..sh("head -c 200000 /dev/zero | tr '\\0' x; wc -c", 10_000) });
        assert!(r.ok && !r.timed_out, "{:?}", (r.status, r.timed_out, r.stderr));
    }

    #[test]
    fn a_short_call_is_noticed_within_the_fast_poll() {
        crate::defaults::init().unwrap();
        let started = Instant::now();
        let r = System::configured().run(&sh("echo hi; exit 3", 10_000));
        assert_eq!((r.status, r.stdout.as_str(), r.ok, r.timed_out), (Some(3), "hi\n", false, false));
        assert!(started.elapsed() < Duration::from_millis(1500), "{:?}", started.elapsed());
    }

    #[test]
    fn a_long_call_is_noticed_soon_after_it_ends_and_its_output_is_whole() {
        crate::defaults::init().unwrap();
        let started = Instant::now();
        let r = System::configured().run(&sh("sleep 1; echo done", 10_000));
        assert_eq!((r.status, r.stdout.as_str(), r.ok), (Some(0), "done\n", true));
        let slow = Duration::from_millis(defaults::num("devswarm_act.poll_slow_ms"));
        assert!(started.elapsed() < Duration::from_secs(1) + slow + Duration::from_millis(1500), "{:?}", started.elapsed());
    }

    #[test]
    fn the_timeout_still_kills_a_long_call_on_time() {
        crate::defaults::init().unwrap();
        let started = Instant::now();
        let r = System::configured().run(&sh("sleep 30", 800));
        assert!(r.timed_out && !r.ok, "{r:?}");
        assert!(
            started.elapsed() < Duration::from_millis(800) + Duration::from_millis(defaults::num("devswarm_act.poll_slow_ms")) + Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
    }

    /// The wait for a long call costs the waiting thread's CPU in proportion to its wake-ups: checked every 10 ms for the whole wait
    /// it was a hundred wake-ups a second per running drain. The wake-ups are counted off the real schedule ([`nap_for`]) rather than
    /// read from thread CPU, which on a loaded or fast-wake machine is dominated by the fixed cost of starting the child.
    #[test]
    fn waiting_for_a_long_call_wakes_the_thread_far_less_than_polling_it_every_poll_ms() {
        let wakes = |poll_ms: u64, fast_ms: u64, slow_ms: u64| {
            let (limit, poll, fast, slow) =
                (Duration::from_secs(10), Duration::from_millis(poll_ms), Duration::from_millis(fast_ms), Duration::from_millis(slow_ms));
            let (mut at, mut n) = (Duration::ZERO, 0u32);
            while at < Duration::from_secs(3) {
                at += nap_for(at, limit, poll, fast, slow);
                n += 1;
            }
            n
        };
        crate::defaults::init().unwrap();
        let (poll_ms, slow_ms) = (defaults::num("devswarm_act.poll_ms"), defaults::num("devswarm_act.poll_slow_ms"));
        let polled = wakes(poll_ms, 0, poll_ms);
        let backed_off = wakes(poll_ms, 0, slow_ms);
        assert!(backed_off * 10 < polled, "every 10 ms {polled} wake-ups, every 250 ms {backed_off}");
        // the timeout still bounds the last nap
        assert_eq!(
            nap_for(Duration::from_millis(950), Duration::from_secs(1), Duration::from_millis(10), Duration::ZERO, Duration::from_millis(250)),
            Duration::from_millis(50)
        );
    }

    fn gone_soon(pid: i32) -> bool {
        (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            // SAFETY: signal 0 only checks that the process exists.
            unsafe { libc::kill(pid, 0) != 0 }
        })
    }

    /// A lookup whose child leaves a descendant holding its pipes does not leave that descendant (and its reader thread) behind; one
    /// that outlives its timeout is killed with everything it started; and while it runs the daemon tracks its group for shutdown.
    #[test]
    fn a_lookup_leaves_nothing_holding_its_pipes_and_is_tracked_for_shutdown() {
        crate::defaults::init().unwrap();
        let lookup = |script: &str, ms: u64| RunSpec { lookup: true, ..sh(script, ms) };
        // a descendant keeps stdout open after the child ended
        let r = System::configured().run(&lookup("sleep 60 & echo $!", 5_000));
        let pid: i32 = r.stdout.trim().parse().expect("the descendant's pid was read");
        assert!(gone_soon(pid), "the descendant holding the pipes was killed");
        // a child past its timeout takes its descendants with it
        let dir = crate::testtmp::path("lookup-timeout");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pids");
        let script = format!("sleep 60 & echo $! > {f}; echo $$ >> {f}; wait", f = file.display());
        let r = System::configured().run(&lookup(&script, 600));
        assert!(r.timed_out, "{r:?}");
        let pids: Vec<i32> = std::fs::read_to_string(&file).unwrap().lines().map(|l| l.trim().parse().unwrap()).collect();
        assert!(pids.iter().all(|p| gone_soon(*p)), "the whole group ended: {pids:?}");
        // while it runs the group is tracked (kill_all at daemon exit reaches it); after, it is not
        let file = dir.join("leader");
        let script = format!("echo $$ > {}; sleep 2", file.display());
        let runner = std::thread::spawn(move || System::configured().run(&lookup(&script, 10_000)));
        let leader = (0..200)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(20));
                std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse::<u32>().ok())
            })
            .expect("the leader started");
        assert!(crate::proc::is_tracked(leader), "a running lookup is tracked");
        assert!(runner.join().unwrap().ok);
        assert!(!crate::proc::is_tracked(leader), "a finished lookup is not");
    }
}
