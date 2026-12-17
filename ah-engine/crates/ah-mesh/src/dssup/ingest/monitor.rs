//! One native monitor call and what a failure of it means: `defaultMonitorRunAsync`, the circuit breaker (`createMonitorBreaker`)
//! with its backoff ladders.
//!
//! The call is the harness op `msg.watch` (T-119 #1106 L2b, safety class `destructive_read`): the harness file supplies the argv,
//! the long-poll bound (`wait` + its margin: a child that does not honour its own timeout is killed, only the engine's own child),
//! the output cap and the environment scrub, and the harness resolves the CLI. What the child printed before it was killed is
//! KEPT (`Outcome::raw`: the read is destructive, those messages are already off the native queue); the drain writes it to the
//! delivery WAL before parsing and folds it into the mesh with the host message-id dedupe. A non-zero exit is still a successful
//! poll (a success rule of the harness file). A CLI that cannot be found or started, or a call the seam refuses (an untrusted
//! harness file), is a CONFIGURATION fault: the breaker escalates its backoff instead of hammering it every few seconds.
use crate::defaults;
use crate::dsact::runner::Runner;
use crate::harness::detect::{self, BinFrom, EnvMap};
use crate::harness::op::{self, Outcome, Request};
use crate::harness::safety::{Caller, Table};
use crate::harness::tele::Sink;
use crate::harness::{ErrorKind, Harness};
use std::path::Path;

/// The CLI the monitor op runs and where it came from (the heartbeat's `hivecontrolBin` / `hivecontrolSource`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Hc {
    /// The resolved executable, or the harness's bare CLI name when none resolves.
    pub bin: String,
    /// `env` (the override variable), `cache` (the saved path file), `path` (a PATH entry, or nothing resolved) or `known`.
    pub source: String,
}

/// The CLI harness `h` resolves from the monitor child's environment, labelled for the heartbeat.
pub fn resolve_hc(h: &Harness, env: &EnvMap) -> Hc {
    match detect::resolve_bin_from(&h.file, env) {
        Some((p, from)) => {
            let key = match from {
                BinFrom::Override => "devswarm_ingest.src_env",
                BinFrom::Saved => "devswarm_ingest.src_cache",
                BinFrom::Path => "devswarm_ingest.src_path",
                BinFrom::Known => "devswarm_ingest.src_known",
            };
            Hc { bin: p.display().to_string(), source: defaults::text(key).to_string() }
        }
        None => Hc { bin: h.file.harness.bin.name.clone(), source: defaults::text("devswarm_ingest.src_path").to_string() },
    }
}

/// The environment of the monitor child: the daemon's OWN process environment (what the child inherited before the seam: the
/// request-env allowlist would strip what the CLI needs), with `HOME` the drain's home. The op's `scrub_env` still removes the
/// workspace-identity variables from it.
pub fn child_env(home: &Path) -> EnvMap {
    let mut env: EnvMap = ah_core::envsnap::process_vars().collect();
    env.insert(crate::bootstrap::HOME_ENV.to_string(), home.display().to_string());
    env
}

/// The outcome of one monitor call.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Poll {
    /// False for a spawn failure, a refusal or a hard-timeout kill; a non-zero exit is still `true`.
    pub ok: bool,
    /// Everything the child printed (kept even when it was killed).
    pub raw: String,
    /// Why it failed, or the stderr tail of a non-zero exit.
    pub error: Option<String>,
    /// `ENOENT`, `EACCES`, `ENOTDIR`, the refusal code (configuration faults) or `ETIMEDOUT`.
    pub code: Option<String>,
    /// More was printed than could be kept: the excess is unrecoverable.
    pub truncated: bool,
}

/// One monitor call: its harness, the child's environment, where events go, and the bin label of the messages.
pub struct Call<'a> {
    /// The harness that serves the drain.
    pub harness: &'a Harness,
    /// The child's environment ([`child_env`]).
    pub env: &'a EnvMap,
    /// The op's telemetry sink.
    pub sink: &'a dyn Sink,
    /// The CLI label ([`resolve_hc`]).
    pub hc: &'a Hc,
}

/// Run ONE monitor call in `cwd` (the project's main worktree) as the harness op `msg.watch`.
pub fn poll(runner: &dyn Runner, call: &Call<'_>, cwd: &str, interval_sec: u64, timeout_sec: u64) -> Poll {
    let req = Request {
        op: defaults::text("devswarm_ingest.op_watch"),
        args: [
            (defaults::text("devswarm_ingest.arg_interval").to_string(), interval_sec.to_string()),
            (defaults::text("devswarm_ingest.arg_timeout").to_string(), timeout_sec.to_string()),
        ]
        .into(),
        passthrough: Vec::new(),
        caller: Caller::Automatic(defaults::text("devswarm_ingest.caller_kind").to_string()),
        env: call.env,
        cwd: Some(cwd.to_string()),
        own_bin: false,
        known_bin_only: false,
    };
    let out = op::run(call.harness, &Table::current(), &req, runner, call.sink);
    of_outcome(&out, &call.hc.bin)
}

/// The [`Poll`] an op outcome reads as (the texts and codes the breaker and the heartbeat have always had).
fn of_outcome(out: &Outcome, bin: &str) -> Poll {
    if out.killed {
        return Poll {
            ok: false,
            raw: out.raw.clone(),
            error: Some(defaults::render("devswarm_ingest.msg_timeout", &[("bin", &bin), ("ms", &out.timeout_ms)])),
            code: Some(defaults::text("devswarm_ingest.code_timeout").to_string()),
            truncated: out.capped,
        };
    }
    if out.status.is_none() && out.signal.is_none() && !out.ok {
        // no process exited: it could not be found or started, or the seam refused it before any process
        let code = defaults::raw("devswarm_ingest.spawn_error_codes")
            .as_array()
            .unwrap_or_default()
            .iter()
            .find(|e| out.detail.contains(e.str_field("text")))
            .map(|e| e.str_field("code").to_string())
            .or_else(|| match out.kind {
                Some(ErrorKind::Unavailable) => Some(defaults::text("devswarm_cli.errno_enoent").to_string()),
                Some(ErrorKind::Refused | ErrorKind::Unsupported) => Some(defaults::text("devswarm_ingest.code_refused").to_string()),
                _ => None,
            });
        let error = match out.kind {
            Some(ErrorKind::Refused | ErrorKind::Unsupported) => defaults::render("devswarm_ingest.msg_watch_refused", &[("detail", &out.detail)]),
            _ => defaults::render("devswarm_ingest.msg_spawn_failed", &[("bin", &bin), ("code", &code.clone().unwrap_or_else(|| out.detail.clone()))]),
        };
        return Poll { ok: false, raw: out.raw.clone(), error: Some(error), code, truncated: out.capped };
    }
    let status = out.status.map_or("?".to_string(), |s| s.to_string());
    let error = (out.status != Some(0)).then(|| {
        let tail = out.stderr.trim();
        let keep: String = tail.chars().rev().take(defaults::num("devswarm_ingest.stderr_tail_chars") as usize).collect::<Vec<_>>().into_iter().rev().collect();
        if keep.is_empty() {
            defaults::render("devswarm_ingest.msg_exit_no_stderr", &[("bin", &bin), ("status", &status)])
        } else {
            defaults::render("devswarm_ingest.msg_exit_stderr", &[("bin", &bin), ("status", &status), ("tail", &keep)])
        }
    });
    // an end the harness file does not declare an answer (no success rule matched) is a failed call, never a success
    if !out.ok {
        return Poll { ok: false, raw: out.raw.clone(), error: error.or_else(|| Some(out.detail.clone())), code: None, truncated: out.capped };
    }
    Poll { ok: true, raw: out.raw.clone(), error, code: None, truncated: out.capped }
}

/// What the breaker decided about a failure.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    /// A configuration fault (retrying cannot fix it).
    pub permanent: bool,
    /// The fault code, for a permanent one.
    pub code: Option<String>,
    /// How long to wait before the next call.
    pub backoff_ms: u64,
    /// Consecutive failures of this kind.
    pub consecutive: u64,
    /// A line for the log, when this failure is one worth logging (a state change or the periodic rollup).
    pub log: Option<String>,
}

/// The circuit breaker of the monitor loop.
#[derive(Debug, Default)]
pub struct Breaker {
    base_ms: u64,
    consecutive: u64,
    signature: Option<String>,
    permanent: bool,
    step: Option<usize>,
    first_at: i64,
    last_log_at: Option<i64>,
    since_log: u64,
    /// When the last successful call completed.
    pub last_ok_ms: Option<i64>,
}

fn permanent_steps() -> Vec<f64> {
    defaults::list("devswarm_ingest.permanent_steps").iter().filter_map(|s| s.parse().ok()).collect()
}

impl Breaker {
    /// A breaker whose backoffs scale from `base_ms`.
    pub fn new(base_ms: u64) -> Breaker {
        Breaker { base_ms, ..Breaker::default() }
    }

    fn transient_backoff(&self) -> u64 {
        let n = self.consecutive.max(1).min(defaults::num("devswarm_ingest.backoff_shift_max") + 1);
        self.base_ms.saturating_mul(1u64 << (n - 1)).min(defaults::num("devswarm_ingest.transient_cap_ms"))
    }

    fn permanent_backoff(&self) -> u64 {
        let steps = permanent_steps();
        let idx = (self.consecutive.max(1) as usize - 1).min(steps.len().saturating_sub(1));
        ((self.base_ms as f64 * steps.get(idx).copied().unwrap_or(1.0)).round() as u64).min(defaults::num("devswarm_ingest.permanent_cap_ms"))
    }

    /// A failed call at `now`.
    pub fn on_failure(&mut self, poll: &Poll, now: i64) -> Verdict {
        let permanent_codes = defaults::list("devswarm_ingest.permanent_codes");
        let code = poll.code.clone().filter(|c| permanent_codes.contains(&c.as_str()));
        let message = poll.error.clone().unwrap_or_else(|| defaults::text("devswarm_ingest.msg_no_detail").to_string());
        let permanent = code.is_some();
        let signature = format!("{}\u{0}{}", code.clone().unwrap_or_default(), if permanent { String::new() } else { message.clone() });
        if !permanent {
            // transient: one log line per occurrence, exponential backoff; it also resets any permanent run
            self.consecutive = if self.signature.as_deref() == Some(&signature) { self.consecutive + 1 } else { 1 };
            if self.consecutive == 1 {
                self.first_at = now;
            }
            self.signature = Some(signature);
            self.permanent = false;
            self.step = None;
            return Verdict {
                permanent: false,
                code: None,
                backoff_ms: self.transient_backoff(),
                consecutive: self.consecutive,
                log: Some(defaults::render("devswarm_ingest.msg_log_transient", &[("error", &message)])),
            };
        }
        let same_run = self.permanent && self.signature.as_deref() == Some(&signature);
        self.consecutive = if same_run { self.consecutive + 1 } else { 1 };
        self.signature = Some(signature);
        self.permanent = true;
        if !same_run {
            self.first_at = now;
            self.last_log_at = None;
            self.step = None;
            self.since_log = 0;
        }
        self.since_log += 1;
        let backoff_ms = self.permanent_backoff();
        let step = (self.consecutive as usize - 1).min(permanent_steps().len().saturating_sub(1));
        let transitioned = self.step != Some(step);
        let rollup_due = !transitioned && self.last_log_at.is_some_and(|t| now - t >= defaults::num("devswarm_ingest.rollup_ms") as i64);
        self.step = Some(step);
        let log = (transitioned || rollup_due).then(|| {
            self.last_log_at = Some(now);
            let n = std::mem::take(&mut self.since_log);
            let c = code.clone().unwrap_or_default();
            let hint = defaults::raw("devswarm_ingest.permanent_hints")
                .as_array()
                .unwrap_or_default()
                .iter()
                .find(|e| e.str_field("code") == c)
                .map_or_else(|| defaults::text("devswarm_ingest.permanent_hint_default").to_string(), |e| e.str_field("hint").to_string());
            defaults::render(
                "devswarm_ingest.msg_log_permanent",
                &[("code", &c), ("n", &self.consecutive), ("since", &n), ("backoff", &backoff_ms), ("error", &message), ("hint", &hint)],
            )
        });
        Verdict { permanent: true, code, backoff_ms, consecutive: self.consecutive, log }
    }

    /// A successful call at `now`. Returns a log line when it ends a run of configuration failures.
    pub fn on_success(&mut self, now: i64) -> Option<String> {
        let (was_permanent, count) = (self.permanent, self.consecutive);
        *self = Breaker { base_ms: self.base_ms, last_ok_ms: Some(now), ..Breaker::default() };
        (was_permanent && count > 0).then(|| defaults::render("devswarm_ingest.msg_log_recovered", &[("n", &count)]))
    }
}

#[cfg(test)]
mod tests {
    //! Parity goldens of one monitor call (T-119 #1106 L2b): the exact spec the call runs with and the [`Poll`] each child result
    //! reads as, recorded against the pre-harness path and kept unchanged through the move onto `msg.watch`.
    #![allow(clippy::unwrap_used)] // a test module: a panic is the failure report
    use super::*;
    use crate::dsact::runner::{RunResult, RunSpec};
    use std::sync::Mutex;

    struct Scripted {
        reply: RunResult,
        seen: Mutex<Vec<RunSpec>>,
    }

    impl Runner for Scripted {
        fn run(&self, spec: &RunSpec) -> RunResult {
            self.seen.lock().unwrap().push(spec.clone());
            self.reply.clone()
        }
    }

    /// A scratch directory holding the golden CLI (a file the harness resolves; never run: the runner is scripted).
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = crate::testtmp::path(format!("ah-monitor-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn devswarm() -> Harness {
        defaults::init().unwrap();
        crate::dsact::runner::registry(None).get(defaults::text("harness.fallback")).cloned().unwrap()
    }

    /// The child environment of the goldens: HOME is the scratch directory, the override variable names `bin` (when given).
    fn env_of(h: &Harness, dir: &std::path::Path, bin: Option<&str>) -> EnvMap {
        let mut env: EnvMap = [(crate::bootstrap::HOME_ENV.to_string(), dir.display().to_string())].into();
        if let (Some(b), Some(var)) = (bin, h.file.harness.bin.env_override.clone()) {
            env.insert(var, b.to_string());
        }
        env
    }

    fn call_in(runner: &dyn Runner, h: &Harness, env: &EnvMap, cwd: &str) -> Poll {
        let hc = resolve_hc(h, env);
        let sink = crate::harness::tele::MemSink::default();
        poll(runner, &Call { harness: h, env, sink: &sink, hc: &hc }, cwd, 30, 30)
    }

    fn call(runner: &dyn Runner, h: &Harness, env: &EnvMap) -> Poll {
        call_in(runner, h, env, "/w/main")
    }

    /// One monitor call with interval 30 s and timeout 30 s, answered by `reply`: the spec it ran with and its poll.
    fn run_case(tag: &str, reply: RunResult) -> (String, Vec<RunSpec>, Poll) {
        let h = devswarm();
        let dir = scratch(tag);
        let bin = dir.join("hivecontrol");
        std::fs::write(&bin, "").unwrap();
        let bin = bin.display().to_string();
        let env = env_of(&h, &dir, Some(&bin));
        assert_eq!(resolve_hc(&h, &env), Hc { bin: bin.clone(), source: "env".into() });
        let r = Scripted { reply, seen: Mutex::new(Vec::new()) };
        let p = call(&r, &h, &env);
        (bin, r.seen.into_inner().unwrap(), p)
    }

    fn exited(status: i32, stdout: &str, stderr: &str) -> RunResult {
        RunResult { ok: status == 0, status: Some(status), stdout: stdout.into(), stderr: stderr.into(), ..RunResult::default() }
    }

    #[test]
    fn the_monitor_call_runs_the_same_argv_bound_cap_and_scrub() {
        let (bin, seen, _) = run_case("spec", exited(0, "", ""));
        let want = RunSpec {
            bin: Some(bin),
            args: ["workspace", "monitor", "-i", "30", "-t", "30"].map(String::from).to_vec(),
            cwd: Some("/w/main".into()),
            timeout_ms: 40_000,
            cap_bytes: 67_108_864,
            scrub_env: vec!["DEVSWARM_".into()],
            stdin: None,
            lookup: false,
        };
        assert_eq!(seen, vec![want]);
    }

    #[test]
    fn a_clean_exit_and_a_non_zero_exit_are_both_successful_polls() {
        let (_, _, p) = run_case("ok", exited(0, "m1\n", ""));
        assert_eq!(p, Poll { ok: true, raw: "m1\n".into(), ..Poll::default() });
        let (bin, _, p) = run_case("exit-stderr", exited(2, "m2\n", "  bad thing \n"));
        assert_eq!(p, Poll { ok: true, raw: "m2\n".into(), error: Some(format!("monitor {bin} exited 2 - stderr: bad thing")), ..Poll::default() });
        let (bin, _, p) = run_case("exit-bare", exited(1, "", ""));
        assert_eq!(p, Poll { ok: true, error: Some(format!("monitor {bin} exited 1 (no stderr output)")), ..Poll::default() });
    }

    #[test]
    fn a_killed_child_keeps_what_it_printed_and_reads_as_a_timeout() {
        let killed =
            RunResult { timed_out: true, signal: Some(9), stdout: "{\"partial\":1}\n".into(), error: Some("timed out".into()), ..RunResult::default() };
        let (bin, _, p) = run_case("killed", killed);
        let want = Poll {
            ok: false,
            raw: "{\"partial\":1}\n".into(),
            error: Some(format!("monitor {bin} ETIMEDOUT after 40000ms")),
            code: Some("ETIMEDOUT".into()),
            truncated: false,
        };
        assert_eq!(p, want);
    }

    #[test]
    fn an_over_cap_output_is_kept_and_flagged() {
        let (_, _, p) = run_case("cap", RunResult { truncated: true, ..exited(0, "big", "") });
        assert_eq!(p, Poll { ok: true, raw: "big".into(), truncated: true, ..Poll::default() });
    }

    #[test]
    fn a_failed_spawn_is_a_configuration_fault() {
        let gone = RunResult { missing: true, error: Some("No such file or directory (os error 2)".into()), ..RunResult::default() };
        let (bin, _, p) = run_case("enoent", gone);
        assert_eq!(p, Poll { ok: false, error: Some(format!("spawn {bin} ENOENT")), code: Some("ENOENT".into()), ..Poll::default() });
        let denied = RunResult { missing: true, error: Some("Permission denied (os error 13)".into()), ..RunResult::default() };
        let (_, _, p) = run_case("eacces", denied);
        assert_eq!(p.code.as_deref(), Some("EACCES"));
        // a spawn error the OS does not report as missing (`ENOTDIR`) reads the same way
        let notdir = RunResult { error: Some("Not a directory (os error 20)".into()), ..RunResult::default() };
        let (_, _, p) = run_case("enotdir", notdir);
        assert_eq!((p.ok, p.code.as_deref()), (false, Some("ENOTDIR")));
    }

    #[test]
    fn a_child_ended_by_a_signal_it_was_not_sent_by_the_engine_is_still_a_poll() {
        // the pre-harness path read a status-less, error-less end as an exit with status `?` (no spawn error, no kill)
        let (bin, _, p) = run_case("signal", RunResult { signal: Some(15), stdout: "m3\n".into(), ..RunResult::default() });
        assert_eq!(p, Poll { ok: true, raw: "m3\n".into(), error: Some(format!("monitor {bin} exited ? (no stderr output)")), ..Poll::default() });
    }

    #[test]
    fn no_cli_and_an_untrusted_harness_file_are_configuration_faults_and_run_nothing() {
        let h = devswarm();
        let dir = scratch("nocli");
        let r = Scripted { reply: exited(0, "", ""), seen: Mutex::new(Vec::new()) };
        let p = call(&r, &h, &env_of(&h, &dir, None));
        let name = h.file.harness.bin.name.clone();
        assert_eq!(p, Poll { ok: false, error: Some(format!("spawn {name} ENOENT")), code: Some("ENOENT".into()), ..Poll::default() });
        // an edited harness file nobody trusted: the destructive read is held, never run
        let bin = dir.join("hivecontrol");
        std::fs::write(&bin, "").unwrap();
        let edited = Harness { name: format!("edited-{}", std::process::id()), pristine_identical: false, sha256: "unreviewed".into(), ..h.clone() };
        let p = call(&r, &edited, &env_of(&h, &dir, Some(&bin.display().to_string())));
        assert_eq!((p.ok, p.code.as_deref()), (false, Some(defaults::text("devswarm_ingest.code_refused"))), "{p:?}");
        assert!(p.error.as_deref().unwrap_or_default().contains("trust"), "{p:?}");
        assert!(defaults::list("devswarm_ingest.permanent_codes").contains(&defaults::text("devswarm_ingest.code_refused")));
        assert!(r.seen.lock().unwrap().is_empty(), "nothing ran");
    }

    /// The drain names its harness: another host's markers in the daemon's environment, or a detection tie, never move it off
    /// DevSwarm's `msg.watch`; `harness.active = none` and the kill variable still switch it off.
    #[test]
    fn the_drain_harness_is_named_never_detected() {
        let h = devswarm();
        let dir = scratch("named");
        let bin = dir.join("hivecontrol");
        std::fs::write(&bin, "").unwrap();
        let base = env_of(&h, &dir, Some(&bin.display().to_string()));
        let with = |pairs: &[(&str, &str)]| {
            let mut e = base.clone();
            e.extend(pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())));
            e
        };
        let state = Some(dir.join("state"));
        for env in [with(&[("ORCA_AGENT_SESSION_ID", "s1")]), with(&[("ORCA_AGENT_SESSION_ID", "s1"), ("DEVSWARM_REPO_ID", "r1")])] {
            let named = super::super::drain::drain_harness(&env, state.as_deref()).unwrap();
            assert_eq!(named.name, h.name);
            let r = Scripted { reply: exited(0, "", ""), seen: Mutex::new(Vec::new()) };
            assert!(call(&r, &named, &env).ok);
            assert_eq!(r.seen.lock().unwrap()[0].args, ["workspace", "monitor", "-i", "30", "-t", "30"]);
        }
        let active = defaults::text("harness.active_env");
        assert!(super::super::drain::drain_harness(&with(&[(active, "none")]), state.as_deref()).is_err());
        let kill = h.file.detect.kill_env.clone().unwrap();
        assert!(super::super::drain::drain_harness(&with(&[(&kill, "1")]), state.as_deref()).is_err());
    }

    #[test]
    fn a_refused_call_logs_the_trust_hint_and_a_missing_cli_the_path_hint() {
        defaults::init().unwrap();
        let mut b = Breaker::new(1000);
        let refused = Poll {
            ok: false,
            error: Some("monitor call refused: x".into()),
            code: Some(defaults::text("devswarm_ingest.code_refused").to_string()),
            ..Poll::default()
        };
        let v = b.on_failure(&refused, 1);
        assert!(v.permanent && v.log.as_deref().unwrap_or_default().contains("harness trust"), "{v:?}");
        let gone = Poll { ok: false, error: Some("spawn hivecontrol ENOENT".into()), code: Some("ENOENT".into()), ..Poll::default() };
        let v = Breaker::new(1000).on_failure(&gone, 1);
        assert!(v.log.as_deref().unwrap_or_default().contains(defaults::text("devswarm_ingest.permanent_hint_default")), "{v:?}");
    }

    /// The real runner: the child gets the daemon's environment minus the workspace identity, with HOME the drain's home.
    #[test]
    fn the_real_child_gets_the_process_environment_without_the_workspace_identity() {
        use std::os::unix::fs::PermissionsExt;
        let h = devswarm();
        let dir = scratch("real");
        let bin = dir.join("hivecontrol");
        std::fs::write(&bin, "#!/bin/sh\nenv\necho \"args=$*\"\nexit 4\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = child_env(&dir);
        env.insert("DEVSWARM_REPO_ID".into(), "leaked".into());
        env.insert(h.file.harness.bin.env_override.clone().unwrap(), bin.display().to_string());
        // the working directory must exist for a real child (the project's main worktree)
        let p = call_in(&crate::dsact::runner::System::configured(), &h, &env, &dir.display().to_string());
        assert!(p.ok, "a non-zero exit is a poll: {p:?}");
        assert!(p.raw.contains("args=workspace monitor -i 30 -t 30"), "{}", p.raw);
        assert!(!p.raw.lines().any(|l| l.starts_with("DEVSWARM_")), "the workspace identity was scrubbed: {}", p.raw);
        assert!(p.raw.lines().any(|l| l == format!("HOME={}", dir.display())), "{}", p.raw);
        assert!(p.raw.lines().any(|l| l.starts_with("PATH=")), "the CLI keeps the daemon's PATH: {}", p.raw);
    }
}
