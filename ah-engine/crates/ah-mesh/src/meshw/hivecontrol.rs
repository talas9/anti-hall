//! The capability gate in front of a `hivecontrol workspace list` call, and ONE bounded call, as Node makes them.
//!
//! Gate (`companion/lib/devswarm-capabilities.js` `gatedRun` / `can` / `probe`): Node finds the binary (an explicit
//! environment path, `PATH`, a saved path file, the DevSwarm app's own copy on macOS), reads the probe it cached for that
//! exact file (`capabilities.json`, keyed by path, mtime and size) and refuses the call when the build's `workspace --help`
//! lacks the verb. A missing or stale cache makes Node probe the binary (spawns) and WRITE the cache with the clock in it,
//! which the engine cannot reproduce, so that case is [`Gate::Probe`] and the verb is Node's. A binary that cannot be found
//! at all passes straight through to the spawn, which then fails exactly as Node's does.
//!
//! The call (`companion/lib/devswarm-pull.js` `defaultRun`; `spawnSync(bin, args, { encoding: 'utf8', timeout, env })`): the child gets the process environment and a closed stdin, its stdout is read to `companion/lib/devswarm-pull.js` `defaultRun` makes it (`spawnSync(bin, args,
//! { encoding: 'utf8', timeout, env })`): the child gets the process environment and a closed stdin, its stdout is read to
//! a limit, and anything but a clean exit 0 is "not ok" (a missing binary, a spawn error, a timeout, a signal, a non-zero
//! exit, output past the buffer limit). Node waits for a child that ignores its termination signal for ever; the engine
//! kills it after a short grace, so a hanging binary is never worse than a missing one.
use crate::checks::guardkit::ojson::OVal;
use crate::checks::guardkit::text::js_trim;
use crate::checks::jsport::num::to_js_string;
use crate::defaults;
use crate::meshw::ident::Env;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

/// What the capability gate says about `workspace list`.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// Node runs the call (the binary may or may not exist: a missing one fails in the spawn).
    Spawn,
    /// Node refuses the call without a spawn and writes nothing: the build lacks the verb and says so already.
    Refused,
    /// Node would probe the binary and write its cache: not reproducible.
    Probe,
}

fn is_file(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file())
}

/// `resolveBin({ env, home })`; `Err(())` when a `PATH` entry joins to a spelling `path.join` would normalise.
pub(crate) fn resolve_bin(env: &Env, home: &Path) -> Result<Option<PathBuf>, ()> {
    let name = defaults::text("mesh_write.hivecontrol_bin");
    if let Some(explicit) = env.get(defaults::text("mesh_write.env_hivecontrol")) {
        let t = js_trim(explicit);
        if t.starts_with('/') && is_file(Path::new(t)) {
            return Ok(Some(PathBuf::from(t)));
        }
    }
    for dir in env.get("PATH").map(String::as_str).unwrap_or("").split(':') {
        if dir.is_empty() {
            continue;
        }
        if dir.contains("//") || dir.split('/').any(|c| c == "." || c == "..") {
            return Err(());
        }
        let p = Path::new(dir).join(name);
        if is_file(&p) {
            return Ok(Some(p));
        }
    }
    let saved = home
        .join(defaults::text("mesh_write.dir_anti_hall"))
        .join(defaults::text("mesh_write.dir_devswarm"))
        .join(defaults::text("mesh_write.hivecontrol_path_file"));
    if let Some(OVal::Obj(o)) = std::fs::read_to_string(saved).ok().and_then(|t| OVal::parse(&t))
        && let Some((_, OVal::Str(p))) = o.iter().rev().find(|(k, _)| k == name)
        && p.starts_with('/')
        && is_file(Path::new(p))
    {
        return Ok(Some(PathBuf::from(p)));
    }
    if cfg!(target_os = "macos") {
        for k in defaults::list("mesh_write.hivecontrol_known_locations") {
            if is_file(Path::new(k)) {
                return Ok(Some(PathBuf::from(k)));
            }
        }
    }
    Ok(None)
}

/// The key `probe` caches under: `bin|mtimeMs|size`, spelled both ways Node's `mtimeMs` has been computed; a cache that
/// matches neither is not trusted.
pub(crate) fn cache_keys(bin: &Path) -> Vec<String> {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(bin) else { return Vec::new() };
    let (sec, nsec) = (m.mtime() as f64, m.mtime_nsec() as f64);
    let fractional = sec * 1000.0 + nsec / 1e6;
    let whole = sec * 1000.0 + (m.mtime_nsec() / 1_000_000) as f64;
    let mut keys: Vec<String> = [fractional, whole].iter().map(|ms| format!("{}|{}|{}", bin.to_string_lossy(), to_js_string(*ms), m.size())).collect();
    keys.dedup();
    keys
}

/// `gatedRun`'s decision for `workspace list`, from the cache alone.
pub fn gate(env: &Env, home: &Path) -> Gate {
    gate_verb(
        env,
        home,
        defaults::text("mesh_write.hivecontrol_list_verb"),
        Some((defaults::text("mesh_write.hivecontrol_list_cap"), defaults::text("mesh_write.hivecontrol_dormant_line"))),
    )
}

/// `gatedRun`'s decision for `hivecontrol workspace <verb>` from the cache alone. `dormant` is the capability name and the line
/// Node records when the build lacks the verb; a caller that has none (every verb but `list`) gets [`Gate::Probe`] for a missing
/// verb, which is a deferral: the engine reproduces neither the refusal text nor the cache line.
pub fn gate_verb(env: &Env, home: &Path, verb: &str, dormant: Option<(&str, &str)>) -> Gate {
    let cached = gate_cached(env, home, verb, dormant);
    if !matches!(cached, Gate::Probe) {
        return cached;
    }
    // the cache holds no entry for this build of hivecontrol: probe it (read-only `--version` / `--help`) and answer again; the
    // daemon's recon fills the same file, and there is no Node to do it for a verb that runs first
    if let Ok(Some(bin)) = resolve_bin(env, home) {
        let runner = crate::dsact::runner::System { hc: bin.to_string_lossy().into_owned() };
        crate::dssup::recon::capprobe::ensure(home, crate::meshw::common::now_ms(), env, &runner, verb);
    }
    gate_cached(env, home, verb, dormant)
}

fn gate_cached(env: &Env, home: &Path, verb: &str, dormant: Option<(&str, &str)>) -> Gate {
    let Ok(found) = resolve_bin(env, home) else { return Gate::Probe };
    let Some(bin) = found else { return Gate::Spawn };
    let cache = home
        .join(defaults::text("mesh_write.dir_anti_hall"))
        .join(defaults::text("mesh_write.dir_devswarm"))
        .join(defaults::text("mesh_write.hivecontrol_cache_file"));
    let Some(c @ OVal::Obj(_)) = std::fs::read_to_string(cache).ok().and_then(|t| OVal::parse(&t)) else { return Gate::Probe };
    let key_ok = matches!(c.get("key"), Some(OVal::Str(k)) if cache_keys(&bin).contains(k));
    let probe = c.get("probe");
    if !key_ok || !probe.is_some_and(|p| matches!(p, OVal::Obj(_)) && p.get("present").is_some_and(OVal::truthy)) {
        return Gate::Probe;
    }
    let has_verb = probe.and_then(|p| p.get("verbs")).and_then(|v| v.get(verb)).is_some_and(OVal::truthy);
    if has_verb {
        return Gate::Spawn;
    }
    let Some((cap, line)) = dormant else { return Gate::Probe };
    // the verb is missing: Node records the dormant line unless the cache already holds exactly it
    let recorded = c.get("dormantLog").and_then(|d| d.get(cap));
    match recorded {
        Some(OVal::Str(l)) if l == line => Gate::Refused,
        _ => Gate::Probe,
    }
}

/// What `companion/lib/devswarm-pull.js` `defaultRun` reports for one `spawnSync`.
#[derive(Debug, Clone, Default)]
pub struct Call {
    /// A clean exit 0 (`res.ok`).
    pub ok: bool,
    /// The stdout: kept on a non-zero exit or a signal (a failed read can still carry what it popped), empty when the binary
    /// never ran, was stopped at its timeout, or printed past the buffer limit (Node's `r.error` branch).
    pub raw: String,
    /// The call was stopped at its timeout (`timedOut`).
    pub timed_out: bool,
    /// `res.error` of a call that was not ok: `spawnSync hivecontrol ENOENT`, `hivecontrol <args> exited 3: <stderr>`, ...
    /// (empty when the call was ok).
    pub error: String,
}

/// The outcome of one read run as its harness op ([`call_op`], an agent's own call): the stdout of a clean exit 0, else `None`
/// (`res.ok` false).
pub fn run(args: &[&str], env: &Env) -> Option<String> {
    let c = call_op(args, env, None, defaults::millis("mesh_write.hivecontrol_timeout_ms"), crate::harness::safety::Caller::Agent).call;
    c.ok.then_some(c.raw)
}

/// What Node's `spawnSync` error message says of a spawn failure (`r.error.message` is `spawnSync <bin> <CODE>`).
fn spawn_error(code: &str) -> String {
    defaults::render("devswarm_cli.hc_spawn_error", &[("bin", &defaults::text("mesh_write.hivecontrol_bin")), ("code", &code)])
}

/// The code of a failed spawn.
fn spawn_code(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => defaults::text("devswarm_cli.errno_enoent").to_string(),
        std::io::ErrorKind::PermissionDenied => defaults::text("devswarm_cli.errno_eacces").to_string(),
        _ => defaults::text("devswarm_cli.errno_unknown").to_string(),
    }
}

/// The signal name Node prints (`SIGTERM`), else `SIG<n>`.
fn signal_name(n: i32) -> String {
    defaults::raw("devswarm_cli.signal_names")
        .as_table()
        .and_then(|t| t.iter().find(|(k, _)| k.parse::<i32>().ok() == Some(n)))
        .and_then(|(_, v)| v.as_str())
        .map_or_else(|| format!("{}{n}", defaults::text("devswarm_cli.signal_prefix")), str::to_string)
}

/// One call bounded by `timeout` in a working directory (`spawnSync(bin, args, { cwd })`; `None` is the process's own), reporting what `defaultRun` reports (see [`Call`]).
pub fn call_in(args: &[&str], env: &Env, cwd: Option<&str>, timeout: std::time::Duration) -> Call {
    call_full(args, env, cwd, timeout).call
}

/// Everything one `spawnSync` of `defaultRun` tells its caller, enough to build the `error` text it returns.
#[derive(Debug, Clone, Default)]
pub struct Full {
    /// What [`call_in`] reports.
    pub call: Call,
    /// The stderr (decoded as UTF-8, lossily).
    pub stderr: String,
    /// The exit code of a process that exited.
    pub code: Option<i32>,
    /// The signal that ended the process.
    pub signal: Option<i32>,
    /// The process could not be started (the error kind), as `r.error` of a missing binary or working directory.
    pub spawn_failed: Option<std::io::ErrorKind>,
    /// The stdout or stderr passed the buffer limit (`ENOBUFS`).
    pub overflow: bool,
    /// The harness refused the call before any process started (a denied flag, an untrusted or missing harness, a safety-table
    /// hold): nothing ran, `call.error` is the seam's own reason, and no code, signal or spawn error exists to read.
    pub refused: bool,
    /// What a harness op ([`op_full`]) parsed, on the uniform fields (a workspace record, a count); empty for a plain call.
    pub rows: Vec<serde_json::Value>,
    /// The host cut its list short: `rows` is part of the answer, so a row that is missing proves nothing.
    pub truncated: bool,
}

/// [`call_in`] with the stderr, the status and the failure kind kept.
pub fn call_full(args: &[&str], env: &Env, cwd: Option<&str>, timeout: std::time::Duration) -> Full {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    // a test build never reaches the real DevSwarm CLI (src/hcguard.rs): a refused call reads as a missing binary
    if crate::hcguard::permit(defaults::text("mesh_write.hivecontrol_bin"), env.get("PATH").map(String::as_str)).is_err() {
        let kind = std::io::ErrorKind::NotFound;
        return Full {
            call: Call { error: spawn_error(defaults::text("devswarm_cli.errno_enoent")), ..Call::default() },
            spawn_failed: Some(kind),
            ..Full::default()
        };
    }
    let mut cmd = Command::new(defaults::text("mesh_write.hivecontrol_bin"));
    cmd.args(args).env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = cwd.filter(|d| !d.is_empty()) {
        cmd.current_dir(d);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Full { call: Call { error: spawn_error(&spawn_code(&e)), ..Call::default() }, spawn_failed: Some(e.kind()), ..Full::default() },
    };
    let limit = defaults::num("mesh_write.hivecontrol_max_stdout_bytes") as usize;
    // both pipes are drained while the child runs, so a chatty child cannot block on a full pipe; each reader fills a shared
    // buffer chunk by chunk, so a grandchild that keeps a pipe open after the child is gone can never hold the verb up
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    let err = Arc::new(Mutex::new(Vec::<u8>::new()));
    let out_done = Arc::new(AtomicBool::new(false));
    let err_done = Arc::new(AtomicBool::new(false));
    let over = Arc::new(AtomicBool::new(false));
    let drain = |mut pipe: Box<dyn Read + Send>, buf: Arc<Mutex<Vec<u8>>>, done: Arc<AtomicBool>, too_much: Arc<AtomicBool>| {
        std::thread::spawn(move || {
            let mut chunk = vec![0u8; defaults::num("mesh_write.hivecontrol_read_chunk") as usize];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut b) = buf.lock() {
                            b.extend_from_slice(chunk.get(..n).unwrap_or_default());
                            if b.len() > limit {
                                too_much.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                }
            }
            done.store(true, Ordering::SeqCst);
        });
    };
    match child.stdout.take() {
        Some(o) => drain(Box::new(o), Arc::clone(&out), Arc::clone(&out_done), Arc::clone(&over)),
        None => out_done.store(true, Ordering::SeqCst),
    }
    match child.stderr.take() {
        Some(e) => drain(Box::new(e), Arc::clone(&err), Arc::clone(&err_done), Arc::clone(&over)),
        None => err_done.store(true, Ordering::SeqCst),
    }
    let deadline = Instant::now() + timeout;
    let poll = defaults::millis("mesh_write.hivecontrol_poll_ms");
    let grace = defaults::millis("mesh_write.hivecontrol_kill_grace_ms");
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() >= deadline || over.load(Ordering::SeqCst) => {
                timed_out = !over.load(Ordering::SeqCst);
                // SAFETY: terminating our own child by pid.
                unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
                let until = Instant::now() + grace;
                while Instant::now() < until && matches!(child.try_wait(), Ok(None)) {
                    std::thread::sleep(poll);
                }
                crate::discard::harmless(child.kill()); // keep: already gone is fine
                crate::discard::harmless(child.wait()); // keep: reaping
                break None;
            }
            Ok(None) => std::thread::sleep(poll),
            Err(_) => break None,
        }
    };
    let overflow = over.load(Ordering::SeqCst);
    let Some(st) = status else {
        // stopped at the timeout (`ETIMEDOUT`) or past the buffer limit (`ENOBUFS`): Node reports a spawn error and no stdout
        let code = if timed_out { defaults::text("devswarm_cli.errno_etimedout") } else { defaults::text("devswarm_cli.errno_enobufs") };
        return Full { call: Call { ok: false, raw: String::new(), timed_out, error: spawn_error(code) }, overflow, ..Full::default() };
    };
    // the pipes close with the child; give the readers a moment to take the last bytes
    let until = Instant::now() + grace;
    while !(out_done.load(Ordering::SeqCst) && err_done.load(Ordering::SeqCst)) && Instant::now() < until {
        std::thread::sleep(poll);
    }
    let bytes = out.lock().map(|b| b.clone()).unwrap_or_default();
    let ebytes = err.lock().map(|b| b.clone()).unwrap_or_default();
    if bytes.len() > limit || ebytes.len() > limit {
        return Full { call: Call { error: spawn_error(defaults::text("devswarm_cli.errno_enobufs")), ..Call::default() }, overflow: true, ..Full::default() };
    }
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let stderr = String::from_utf8_lossy(&ebytes).into_owned();
    let (code, signal) = (st.code(), st.signal());
    if st.success() {
        return Full {
            call: Call { ok: true, raw, timed_out: false, error: String::new() },
            stderr,
            code,
            signal,
            spawn_failed: None,
            overflow: false,
            refused: false,
            rows: Vec::new(),
            truncated: false,
        };
    }
    let trimmed = js_trim(&stderr);
    let detail = if trimmed.is_empty() { String::new() } else { format!(": {trimmed}") };
    let argv = args.join(" ");
    let bin = defaults::text("mesh_write.hivecontrol_bin");
    let error = match (st.signal(), st.code()) {
        (Some(sig), _) => defaults::render("devswarm_cli.hc_killed", &[("bin", &bin), ("args", &argv), ("signal", &signal_name(sig)), ("detail", &detail)]),
        (None, code) => defaults::render("devswarm_cli.hc_exited", &[("bin", &bin), ("args", &argv), ("status", &code.unwrap_or(0)), ("detail", &detail)]),
    };
    Full {
        call: Call { ok: false, raw, timed_out: false, error },
        stderr,
        code,
        signal,
        spawn_failed: None,
        overflow: false,
        refused: false,
        rows: Vec::new(),
        truncated: false,
    }
}

/// A [`crate::dsact::runner::Runner`] with [`call_full`]'s semantics (the request environment only, Node's error texts, the kill
/// grace): the harness op runs through it and the caller reads the [`Full`] it kept.
struct FullRunner<'a> {
    env: &'a Env,
    timeout: std::time::Duration,
    last: std::cell::RefCell<Option<Full>>,
}

impl crate::dsact::runner::Runner for FullRunner<'_> {
    fn run(&self, spec: &crate::dsact::runner::RunSpec) -> crate::dsact::runner::RunResult {
        let args: Vec<&str> = spec.args.iter().map(String::as_str).collect();
        let f = call_full(&args, self.env, spec.cwd.as_deref(), self.timeout);
        let r = crate::dsact::runner::RunResult {
            ok: f.call.ok,
            status: f.code,
            stdout: f.call.raw.clone(),
            stderr: f.stderr.clone(),
            timed_out: f.call.timed_out,
            missing: f.spawn_failed.is_some(),
            truncated: f.overflow,
            stderr_truncated: false,
            unterminated: false,
            signal: f.signal,
            error: Some(f.call.error.clone()).filter(|e| !e.is_empty()),
        };
        *self.last.borrow_mut() = Some(f);
        r
    }
}

/// [`call_full`] of the hivecontrol argv `argv` run as the harness op `devswarm_act.host_ops` names for its verb (T-119 #1106):
/// the argv is bound to the harness file's template and must render back unchanged, the engine's safety table and trust gate
/// admit it for `caller`, then it runs exactly as [`call_full`] does. A call the harness does not admit starts nothing and reports
/// why in [`Call::error`].
pub fn call_op(argv: &[&str], env: &Env, cwd: Option<&str>, timeout: std::time::Duration, caller: crate::harness::safety::Caller) -> Full {
    use crate::dsact::runner::{HostCall, harness_for, host_op, op_for};
    let owned: Vec<String> = argv.iter().map(|a| (*a).to_string()).collect();
    let refused = |error: String| Full { call: Call { error, ..Call::default() }, refused: true, ..Full::default() };
    let Some(op) = owned.get(1).and_then(|v| op_for(v)) else {
        return refused(defaults::render("devswarm_act.msg_verb", &[("argv", &owned.join(" "))]));
    };
    let state = crate::dsact::runner::state_dir_of(env);
    let h = match harness_for(env, state.as_deref()) {
        Ok(h) => h,
        Err(why) => return refused(why),
    };
    let call = match HostCall::bound(&h, op, &owned, caller, cwd.filter(|d| !d.is_empty()).map(str::to_string)) {
        Ok(c) => c,
        Err((_, why)) => return refused(why),
    };
    let runner = FullRunner { env, timeout, last: std::cell::RefCell::new(None) };
    let sink: Box<dyn crate::harness::tele::Sink> = match state {
        Some(d) => Box::new(crate::harness::tele::DirSink(d)),
        None => Box::new(crate::harness::tele::MemSink::default()),
    };
    let out = host_op(&h, env, &call, &runner, sink.as_ref());
    runner.last.borrow_mut().take().unwrap_or_else(|| refused(out.detail))
}

/// Why a failed call failed, in a line: the exit code (or signal, or spawn error) and the first line it printed, stderr before stdout,
/// cut to `devswarm_recon.failure_detail_max_chars` (`devswarm_recon.failure_detail`).
pub fn failure_detail(f: &Full) -> String {
    let first = |t: &str| t.lines().map(js_trim).find(|l| !l.is_empty()).unwrap_or_default().to_string();
    let said = Some(first(&f.stderr)).filter(|l| !l.is_empty()).unwrap_or_else(|| first(&f.call.raw));
    let how = match (f.code, f.signal) {
        (Some(c), _) => defaults::render("devswarm_recon.failure_how_exit", &[("code", &c)]),
        (None, Some(s)) => defaults::render("devswarm_recon.failure_how_signal", &[("signal", &signal_name(s))]),
        _ => f.call.error.clone(),
    };
    let max = defaults::num("devswarm_recon.failure_detail_max_chars") as usize;
    defaults::render("devswarm_recon.failure_detail", &[("how", &how), ("said", &said.chars().take(max).collect::<String>())])
}

/// What the capability gate says about one workspace verb, from the cache alone.
#[derive(Debug, PartialEq, Eq)]
pub enum Cap {
    /// The binary cannot be found: Node's `can` answers `hivecontrol-absent` and never spawns or writes.
    Absent,
    /// The build has the verb and is new enough.
    Ok,
    /// The build lacks the verb or is too old and Node already recorded the dormant line: the reason it reports.
    Dormant(String),
    /// Node would probe the binary or record the dormant line in its cache: not reproducible.
    Probe,
}

/// `parseVersion(v)` as numbers; `None` when there is no `x.y.z` in it.
fn version_parts(v: &str) -> Option<[u64; 3]> {
    let re = regex::Regex::new(defaults::text("devswarm_cli.hc_version_re")).ok()?;
    let c = re.captures(v)?;
    Some([c[1].parse().ok()?, c[2].parse().ok()?, c[3].parse().ok()?])
}

/// `can('workspace.<verb>')` from the cache alone: `verb` with its `minVersion` (`None` for any build) and the note the dormant
/// line carries.
pub fn cap_verb(env: &Env, home: &Path, verb: &str, min_version: Option<&str>, note: Option<&str>) -> Cap {
    let Ok(found) = resolve_bin(env, home) else { return Cap::Probe };
    let Some(bin) = found else { return Cap::Absent };
    let cache = home
        .join(defaults::text("mesh_write.dir_anti_hall"))
        .join(defaults::text("mesh_write.dir_devswarm"))
        .join(defaults::text("mesh_write.hivecontrol_cache_file"));
    let Some(c @ OVal::Obj(_)) = std::fs::read_to_string(cache).ok().and_then(|t| OVal::parse(&t)) else { return Cap::Probe };
    let key_ok = matches!(c.get("key"), Some(OVal::Str(k)) if cache_keys(&bin).contains(k));
    let probe = c.get("probe");
    if !key_ok || !probe.is_some_and(|p| matches!(p, OVal::Obj(_)) && p.get("present").is_some_and(OVal::truthy)) {
        return Cap::Probe;
    }
    let name = format!("{}{verb}", defaults::text("devswarm_cli.hc_cap_prefix"));
    let version = match probe.and_then(|p| p.get("version")) {
        Some(OVal::Str(v)) if !v.is_empty() => Some(v.as_str()),
        _ => None,
    };
    let too_old = match (min_version.and_then(version_parts), version.and_then(version_parts)) {
        (Some(min), Some(have)) => have < min,
        _ => false,
    };
    let has_verb = probe.and_then(|p| p.get("verbs")).and_then(|v| v.get(verb)).is_some_and(OVal::truthy);
    if !too_old && has_verb {
        return Cap::Ok;
    }
    let (reason, line) = dormant_line(verb, min_version, note, version, too_old);
    // Node records the dormant line in its cache unless the cache already holds exactly it
    match c.get("dormantLog").and_then(|d| d.get(&name)) {
        Some(OVal::Str(l)) if *l == line => Cap::Dormant(reason),
        _ => Cap::Probe,
    }
}

/// The reason a workspace verb is dormant and the line Node's `recordDormant` writes for it: `verb` with its `minVersion`, the note
/// the line carries, the build's version and whether it is older than the minimum.
pub fn dormant_line(verb: &str, min_version: Option<&str>, note: Option<&str>, version: Option<&str>, too_old: bool) -> (String, String) {
    let tpl = crate::meshw::extverbs::tpl;
    let name = format!("{}{verb}", defaults::text("devswarm_cli.hc_cap_prefix"));
    let min = min_version.unwrap_or_default();
    let have = version.unwrap_or(defaults::text("devswarm_cli.hc_unknown_version"));
    let reason = if too_old {
        tpl("devswarm_cli.hc_reason_old", &[("min", min), ("have", have)])
    } else {
        let lead = if min.is_empty() { String::new() } else { tpl("devswarm_cli.hc_reason_lead", &[("min", min)]) };
        format!("{lead}{}", tpl("devswarm_cli.hc_reason_missing", &[("verb", verb)]))
    };
    let note_part = note.map_or(String::new(), |n| tpl("devswarm_cli.hc_line_note", &[("note", n)]));
    let because = if min.is_empty() { reason.clone() } else { tpl("devswarm_cli.hc_line_needs", &[("min", min), ("have", have)]) };
    let line = tpl("devswarm_cli.hc_line", &[("name", &name), ("note", &note_part), ("because", &because)]);
    (reason, line)
}

/// The harness that serves a call with the request environment `env` (`harness.active`, else detection); `None` when no harness
/// does, or two tie (the resolver's notice says so).
pub fn harness_for(env: &Env) -> Option<crate::harness::Harness> {
    serving(env).ok()
}

/// [`harness_for`], or why no harness serves the call: the resolver's tie notice, or the no-harness notice (both from config).
fn serving(env: &Env) -> Result<crate::harness::Harness, String> {
    use crate::harness::detect::{Resolution, resolve};
    let reg = crate::harness::load::current_readonly();
    let none = || defaults::render("harness.notice_none", &[("env", &defaults::text("harness.active_env"))]);
    match resolve(&reg, env) {
        Resolution::Use(n) => reg.get(&n).cloned().ok_or_else(none),
        Resolution::Tie(_, notice) => Err(notice),
        Resolution::None => Err(none()),
    }
}

/// A nonblank identity field from the caller's resolved harness.
pub fn identity_of<'a>(caller: &'a crate::harness::detect::RequestHarness, field: &str) -> Option<&'a str> {
    caller.identity.get(field)?.as_deref().filter(|v| !v.trim().is_empty())
}

/// Whether any harness identity differs from `asked`, or a shipped harness has no verified identity source.
/// Loaded mappings and verified shipped mappings form a union, independent of harness selection. An edited, missing or
/// disabled shipped harness cannot relax the check: its verified shipped bytes (the unchanged edited file or the pristine twin
/// whose SHA matches the manifest) are read too, and with neither available the check restricts. Without a readable manifest
/// the check is the plain union of the loaded files and, for an edited one, its raw pristine twin (which can only add): a
/// missing manifest never refuses a caller whose environment maps no other identity.
pub fn identity_other_than(env: &Env, field: &str, asked: &str) -> bool {
    let root = defaults::root();
    let manifest = root.as_deref().and_then(defaults::Manifest::load);
    identity_differs(&crate::harness::load::current_readonly(), manifest.as_ref(), root.as_deref(), env, field, asked)
}

fn loose_twin(root: &Path, name: &str) -> Option<crate::harness::schema::File> {
    let file = crate::harness::load::dirs(root).1.join(format!("{name}{}", defaults::text("harness.file_ext")));
    crate::harness::load::read_text(name, &std::fs::read_to_string(file).ok()?).ok()
}

fn identity_differs(reg: &crate::harness::Registry, manifest: Option<&defaults::Manifest>, root: Option<&Path>, env: &Env, field: &str, asked: &str) -> bool {
    let none = |_: &str, _: &str| None;
    let other = |f: &crate::harness::schema::File| {
        crate::harness::detect::identity(f, env, &none).remove(field).flatten().is_some_and(|v| !v.trim().is_empty() && v != asked)
    };
    if reg.harnesses.iter().any(|h| other(&h.file)) {
        return true;
    }
    let Some(manifest) = manifest else {
        let Some(root) = root else { return false };
        let bundles = std::cell::OnceCell::new();
        return reg.harnesses.iter().filter(|h| !h.pristine_identical).any(|h| {
            if loose_twin(root, &h.name).is_some_and(|t| other(&t)) {
                return true;
            }
            // These raw candidates may only add restrictions. A stale loose or bundled copy cannot mask another.
            let rel = format!("{}/{}{}", defaults::text("harness.dir"), h.name, defaults::text("harness.file_ext"));
            bundles
                .get_or_init(|| defaults::bundle::cached(root))
                .candidates(&rel)
                .filter_map(|b| crate::harness::load::read_text(&h.name, std::str::from_utf8(b).ok()?).ok())
                .any(|file| other(&file))
        });
    };
    crate::harness::load::shipped_files(manifest).any(|(name, rel)| {
        if reg.get(name).is_some_and(|h| manifest.matches_sha256(rel, &h.sha256)) {
            return false;
        }
        let reference = manifest.read_fallback(rel).and_then(|bytes| crate::harness::load::read_text(name, &String::from_utf8_lossy(&bytes)).ok());
        match reference {
            Some(file) => other(&file),
            None => true,
        }
    })
}

/// One uniform op (`msg.count`, `msg.peek`, `workspace.info`, `workspace.wake`, ...) of the harness that serves `env` (T-119 #1106
/// L2, plan §2.4): the harness file supplies the argv and the timeout, the engine's safety table admits the call, the CLI is
/// resolved from the REQUEST environment, and the child runs with that environment in `cwd`. The answer is reported as a [`Full`]
/// with the texts the callers have always reported (`spawnSync <bin> ENOENT`, `<bin> <args> exited <n>: <stderr>`), so the delivery
/// log, the pull results and [`failure_detail`] are unchanged. No harness for the call reads as a missing CLI.
pub fn op_full(op: &str, args: &[(&str, &str)], env: &Env, cwd: Option<&str>, caller: crate::harness::safety::Caller) -> Full {
    op_full_to(op, args, env, cwd, caller, &crate::harness::tele::FileSink)
}

/// [`op_full`], its event recorded in `sink`.
pub fn op_full_to(
    op: &str,
    args: &[(&str, &str)],
    env: &Env,
    cwd: Option<&str>,
    caller: crate::harness::safety::Caller,
    sink: &dyn crate::harness::tele::Sink,
) -> Full {
    use crate::harness::{ErrorKind, op, runner::System, safety::Table};
    let enoent = defaults::text("devswarm_cli.errno_enoent");
    // no harness (or a tie) is the resolver's own notice, never a missing binary: the CLI may well be on PATH
    let h = match serving(env) {
        Ok(h) => h,
        Err(notice) => return Full { call: Call { error: notice, ..Call::default() }, refused: true, ..Full::default() },
    };
    let bin = h.file.harness.bin.name.clone();
    let spawn = |code: &str| defaults::render("devswarm_cli.hc_spawn_error", &[("bin", &bin), ("code", &code)]);
    let req = op::Request {
        op,
        args: args.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect(),
        passthrough: Vec::new(),
        caller,
        env,
        cwd: cwd.filter(|d| !d.is_empty()).map(str::to_string),
        own_bin: false,
        known_bin_only: false,
    };
    let out = op::run(&h, &Table::current(), &req, &System::configured(), sink);
    // more than the cap was printed: what was kept is a cut-off document, never a success (Node's `ENOBUFS`, no stdout)
    if out.capped || out.stderr_capped {
        return Full { call: Call { error: spawn(defaults::text("devswarm_cli.errno_enobufs")), ..Call::default() }, overflow: true, ..Full::default() };
    }
    if out.ok {
        return Full {
            call: Call { ok: true, raw: out.raw, ..Call::default() },
            stderr: out.stderr,
            code: out.status,
            rows: out.rows,
            truncated: out.truncated,
            ..Full::default()
        };
    }
    match out.kind {
        // no CLI (or an op this harness does not offer): what a binary that is not there reports
        Some(ErrorKind::Unavailable) if out.status.is_none() => {
            Full { call: Call { error: spawn(enoent), ..Call::default() }, spawn_failed: Some(std::io::ErrorKind::NotFound), ..Full::default() }
        }
        // refused before any process started (the safety table, an untrusted harness file, a host too old): the seam's own line,
        // so the owner sees why (an edited harness file needs `ah-engine harness trust`) instead of a missing binary
        Some(ErrorKind::Refused | ErrorKind::Unsupported) if out.status.is_none() && out.signal.is_none() => {
            Full { call: Call { error: out.detail, ..Call::default() }, refused: true, ..Full::default() }
        }
        // stopped at its timeout: no stdout, as Node reports it
        Some(ErrorKind::Timeout | ErrorKind::InDoubt) if out.status.is_none() => {
            Full { call: Call { timed_out: true, error: spawn(defaults::text("devswarm_cli.errno_etimedout")), ..Call::default() }, ..Full::default() }
        }
        _ if out.capped || out.stderr_capped => {
            Full { call: Call { error: spawn(defaults::text("devswarm_cli.errno_enobufs")), ..Call::default() }, overflow: true, ..Full::default() }
        }
        // the host answered and exited 0 with text the op's parse does not read (a `msg.count` that prints a bare number): the raw
        // text is the answer, and the caller's own reading (`parse_count`) decides, as before the seam
        // (Orca's `--json` output that does not decode is NOT that: it stays an error, so no caller ever treats it as an answer)
        Some(ErrorKind::Parse) if out.status == Some(0) && h.name != defaults::text("mesh_write.native_harness") => {
            Full { call: Call { ok: true, raw: out.raw, ..Call::default() }, stderr: out.stderr, code: out.status, ..Full::default() }
        }
        _ => {
            let trimmed = js_trim(&out.stderr);
            let detail = if trimmed.is_empty() { String::new() } else { format!(": {trimmed}") };
            let argv = out.argv.join(" ");
            let error = match out.signal {
                Some(sig) => defaults::render("devswarm_cli.hc_killed", &[("bin", &bin), ("args", &argv), ("signal", &signal_name(sig)), ("detail", &detail)]),
                None => defaults::render(
                    "devswarm_cli.hc_exited",
                    &[("bin", &bin), ("args", &out.argv.join(" ")), ("status", &out.status.unwrap_or(0)), ("detail", &detail)],
                ),
            };
            Full {
                call: Call { ok: false, raw: out.raw, timed_out: false, error },
                stderr: out.stderr,
                code: out.status,
                signal: out.signal,
                ..Full::default()
            }
        }
    }
}

#[cfg(test)]
mod op_tests {
    use super::*;
    use crate::harness::safety::Caller;
    use std::os::unix::fs::PermissionsExt;

    /// A stub host CLI in a scratch directory (the host-CLI guard lets a test reach only such a stub): it answers the DevSwarm
    /// verbs the way hivecontrol 2.5.7 does, and echoes the request environment's repo id to prove the child got THAT environment.
    fn stub(tag: &str) -> (PathBuf, Env) {
        let dir = crate::testtmp::path(format!("hc-op-{tag}-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = "#!/bin/sh\ncase \"$2\" in\n  message-count) echo '{\"count\":2}' ;;\n  read-messages) echo line1; echo boom >&2; exit 3 ;;\n  info) echo \"{\\\"branchName\\\":\\\"$DEVSWARM_REPO_ID-$3\\\"}\" ;;\n  archive) if [ \"$3\" = bad ]; then echo nope >&2; exit 4; fi; echo '{\"archived\":true}' ;;\nesac\n";
        let f = bin.join("hivecontrol");
        std::fs::write(&f, script).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env: Env = [
            ("PATH".to_string(), format!("{}:/usr/bin:/bin", bin.display())),
            ("HOME".to_string(), dir.display().to_string()),
            ("DEVSWARM_REPO_ID".to_string(), "repo9".to_string()),
        ]
        .into();
        (dir, env)
    }

    /// T-119 L2: a harness op reports what the old direct call reported (the texts the pull log and the recon results carry), with
    /// the argv from the harness file, the request environment in the child and the uniform record fields parsed.
    #[test]
    fn a_harness_op_keeps_the_call_texts_and_runs_in_the_request_environment() {
        crate::defaults::init().unwrap();
        let (dir, env) = stub("texts");
        let cwd = dir.display().to_string();
        let count_op = defaults::text("mesh_write.op_msg_count");
        let count = op_full(count_op, &[], &env, Some(&cwd), Caller::Agent);
        assert!(count.call.ok, "{}", count.call.error);
        assert_eq!(count.rows.first().and_then(|r| r.get("count")).and_then(serde_json::Value::as_u64), Some(2));
        let read = op_full(defaults::text("mesh_write.op_msg_peek"), &[], &env, Some(&cwd), Caller::Agent);
        assert!(!read.call.ok);
        assert_eq!(read.call.raw, "line1\n", "the stdout of a failed read is kept");
        assert_eq!(read.call.error, "hivecontrol workspace read-messages exited 3: boom");
        assert_eq!((read.code, failure_detail(&read).contains("boom")), (Some(3), true));
        let info = op_full(defaults::text("agent_tracker.native_wake_op_info"), &[("id", "ws1")], &env, Some(&cwd), Caller::Agent);
        assert_eq!(info.rows.first().and_then(|r| r.get("branch")).and_then(serde_json::Value::as_str), Some("repo9-ws1"), "{}", info.call.error);
        // no harness serves a call with no host marker (no DevSwarm variable, no app database): the resolver's notice, not a missing CLI
        let bare: Env = env.iter().filter(|(k, _)| !k.starts_with("DEVSWARM_")).map(|(k, v)| (k.clone(), v.clone())).collect();
        let none = op_full(count_op, &[], &bare, Some(&cwd), Caller::Agent);
        assert_eq!((none.call.ok, none.spawn_failed), (false, None));
        assert!(none.call.error.starts_with("no harness serves this call"), "{}", none.call.error);
    }

    /// The recon sweep reads a drain that resolved no harness as "hivecontrol missing" (an environment fact), through the config
    /// regex; a tie notice needs the owner's choice and stays an error.
    #[test]
    fn the_no_harness_notice_counts_as_hivecontrol_missing_and_the_tie_notice_does_not() {
        crate::defaults::init().unwrap();
        let re = regex::Regex::new(defaults::text("devswarm_recon.re_hc_missing")).unwrap();
        let env = defaults::text("harness.active_env");
        assert!(re.is_match(&defaults::render("harness.notice_none", &[("env", &env)])));
        assert!(!re.is_match(&defaults::render("harness.notice_tie", &[("names", &"a, b"), ("env", &env)])));
        assert!(re.is_match("spawnSync hivecontrol ENOENT"), "the old missing-binary text still matches");
        assert!(!re.is_match("hivecontrol workspace read-messages exited 3: boom"));
    }

    /// B7: the caller's workspace and repository come from the harness file's `[identity]`, never from a host variable named in the
    /// engine; a caller no harness serves has none.
    #[test]
    fn identity_comes_from_the_harness_file() {
        crate::defaults::init().unwrap();
        let (dir, mut env) = stub("ident");
        env.insert(defaults::text("mesh_write.env_builder_id").to_string(), "child-1".into());
        let caller = crate::harness::detect::for_request_current_in(&env, dir.to_str());
        assert_eq!(identity_of(&caller, defaults::text("mesh_write.identity_workspace")), Some("child-1"));
        assert_eq!(identity_of(&caller, defaults::text("mesh_write.identity_repo")), Some("repo9"));
        let bare: Env = env.iter().filter(|(k, _)| !k.starts_with("DEVSWARM_")).map(|(k, v)| (k.clone(), v.clone())).collect();
        assert_eq!(identity_of(&crate::harness::detect::for_request_current_in(&bare, dir.to_str()), defaults::text("mesh_write.identity_workspace")), None);
    }

    /// A read that prints past the output cap is never a success (its raw bytes are a cut-off document), and an op the safety
    /// table refuses says why instead of reading as a missing CLI.
    #[test]
    fn a_capped_read_fails_and_a_refusal_keeps_its_reason() {
        crate::defaults::init().unwrap();
        let (dir, env) = stub("cap");
        let f = dir.join("bin").join("hivecontrol");
        let big = defaults::num("devswarm_act.output_cap_bytes") + 1024;
        std::fs::write(
            &f,
            format!(
                "#!/bin/sh
head -c {big} /dev/zero | tr '\\0' x
exit 0
"
            ),
        )
        .unwrap();
        let r = op_full(defaults::text("mesh_write.op_msg_peek"), &[], &env, None, Caller::Agent);
        assert_eq!((r.call.ok, r.overflow, r.call.raw.is_empty()), (false, true, true), "{}", r.call.error);
        assert_eq!(r.call.error, "spawnSync hivecontrol ENOBUFS");
        // a lookup may run read ops only: the wake is refused before any process starts, with the seam's reason
        let w = op_full(defaults::text("agent_tracker.native_wake_op_wake"), &[("branch", "b"), ("prompt", "p")], &env, None, Caller::Lookup);
        assert_eq!((w.call.ok, w.spawn_failed), (false, None));
        assert!(!w.call.error.is_empty() && !w.call.error.contains("ENOENT"), "{}", w.call.error);
    }

    /// End to end through `call_op` on a scripted host: a clean answer, a host exit (code, stderr and no refusal flag), and a call the
    /// harness refuses before any process starts (a caller that may only read, a denied flag), which keeps its
    /// reason in `call.error`, carries no code, signal or spawn error, and is marked `refused`.
    #[test]
    fn call_op_runs_a_scripted_host_and_marks_a_refusal_before_any_process() {
        crate::defaults::init().unwrap();
        let (dir, env) = stub("callop");
        let cwd = dir.display().to_string();
        let t = std::time::Duration::from_secs(10);
        let ok = call_op(&["workspace", "archive", "ws1"], &env, Some(&cwd), t, Caller::Agent);
        assert!(ok.call.ok && !ok.refused && ok.code == Some(0), "{:?}", ok.call);
        assert_eq!(js_trim(&ok.call.raw), "{\"archived\":true}");
        let bad = call_op(&["workspace", "archive", "bad"], &env, Some(&cwd), t, Caller::Agent);
        assert!(!bad.call.ok && !bad.refused && bad.code == Some(4) && bad.stderr.contains("nope"), "{:?}", bad.call);
        // a lookup may run read ops only: the archive is refused with the seam's reason and nothing runs
        let held = call_op(&["workspace", "archive", "ws1"], &env, Some(&cwd), t, Caller::Lookup);
        assert!(held.refused && !held.call.ok && !held.call.error.is_empty(), "{:?}", held.call);
        assert_eq!((held.code, held.signal, held.spawn_failed), (None, None, None));
        // a denied flag renders into the argv and is refused before a process starts
        let denied = call_op(&["workspace", "archive", "ws1", "--force"], &env, Some(&cwd), t, Caller::Agent);
        assert!(denied.refused && !denied.call.error.is_empty() && denied.code.is_none(), "{:?}", denied.call);
        // failure_detail reads the refusal's own reason, never an empty cause
        assert!(failure_detail(&held).contains(&held.call.error), "{}", failure_detail(&held));
    }

    /// The agent check reads every loaded harness's identity: switching the harness off for the call does not switch it off.
    #[test]
    fn the_any_harness_identity_ignores_the_harness_choice() {
        crate::defaults::init().unwrap();
        let (dir, mut env) = stub("any");
        env.insert(defaults::text("mesh_write.env_builder_id").to_string(), "child-1".into());
        env.insert(defaults::text("harness.active_env").to_string(), defaults::text("harness.word_none").to_string());
        let field = defaults::text("mesh_write.identity_workspace");
        assert_eq!(identity_of(&crate::harness::detect::for_request_current_in(&env, dir.to_str()), field), None, "no harness serves the call");
        assert!(identity_other_than(&env, field, "admin"));
        assert!(!identity_other_than(&env, field, "child-1"), "the caller's own declared id is not another identity");
    }

    #[test]
    fn manifest_identity_guard_preserves_restrictions_through_real_loader_failures_and_owner_additions() {
        crate::defaults::init().unwrap();
        let shipped = crate::repo::root().join("../plugins/anti-hall");
        let root = crate::testtmp::path(format!("identity-manifest-{}", std::process::id()));
        let (edited, pristine) = crate::harness::load::dirs(&root);
        std::fs::create_dir_all(&edited).unwrap();
        std::fs::create_dir_all(&pristine).unwrap();
        std::fs::copy(defaults::Manifest::path(&shipped), defaults::Manifest::path(&root)).unwrap();
        let shipped_dir = crate::harness::load::dirs(&shipped).0;
        for name in ["devswarm", "orca"] {
            std::fs::copy(shipped_dir.join(format!("{name}.toml")), edited.join(format!("{name}.toml"))).unwrap();
        }
        let good = std::fs::read_to_string(edited.join("devswarm.toml")).unwrap();
        let mut env: Env = [("DEVSWARM_BUILDER_ID".to_string(), "child-1".to_string())].into();
        let check = |env: &Env, asked: &str| {
            let reg = crate::harness::load::load_readonly(&root, None);
            let manifest = defaults::Manifest::load(&root);
            identity_differs(&reg, manifest.as_ref(), Some(&root), env, "workspace_id", asked)
        };
        assert!(check(&env, "admin"));
        assert!(!check(&env, "child-1"));
        let lkg = root.join("lkg");
        crate::harness::load::load_from(&root, Some(&lkg));
        std::fs::write(edited.join("devswarm.toml"), "[harness").unwrap();
        let recovered = crate::harness::load::load_readonly(&root, Some(&lkg));
        assert_eq!(recovered.get("devswarm").unwrap().layer, crate::harness::Layer::Lkg);
        assert!(
            !identity_differs(&recovered, defaults::Manifest::load(&root).as_ref(), Some(&root), &env, "workspace_id", "child-1"),
            "a shipped LKG digest is still a verified source"
        );
        std::fs::write(edited.join("devswarm.toml"), &good).unwrap();
        let manifest_path = defaults::Manifest::path(&root);
        let manifest_text = std::fs::read_to_string(&manifest_path).unwrap();
        let changed_manifest = manifest_text.replace(&crate::harness::load::sha256_hex(good.as_bytes()), &crate::harness::load::sha256_hex(b"changed release"));
        std::fs::write(&manifest_path, changed_manifest).unwrap();
        assert!(
            identity_differs(&recovered, defaults::Manifest::load(&root).as_ref(), Some(&root), &env, "workspace_id", "child-1"),
            "a changed manifest invalidates a previously verified loaded digest"
        );
        std::fs::write(&manifest_path, &manifest_text).unwrap();
        let (before_identity, identity_and_after) = good.split_once("[identity]\n").unwrap();
        let next_table = identity_and_after.find("\n[").unwrap();
        let dropped = format!("{before_identity}{}", &identity_and_after[next_table + 1..]);
        std::fs::write(edited.join("devswarm.toml"), &dropped).unwrap();
        assert!(crate::harness::load::load_readonly(&root, None).get("devswarm").unwrap().file.identity.is_empty());
        let human = Env::new();
        assert!(check(&env, "child-1"), "no verified shipped reference (no twin): the check restricts");
        std::fs::write(pristine.join("devswarm.toml"), format!("{good}\n# a twin from another release\n")).unwrap();
        assert!(check(&env, "child-1"), "a stale twin (SHA mismatch) cannot supply the reference");
        std::fs::write(pristine.join("devswarm.toml"), &good).unwrap();
        assert!(check(&env, "admin"), "the current twin supplies the dropped mapping: an agent still cannot send as admin");
        assert!(!check(&env, "child-1"), "the current twin supplies the reference: the caller's own id is not another identity");
        assert!(!check(&human, "admin"), "an edited devswarm with a current twin never refuses a human");
        std::fs::write(edited.join("devswarm.toml"), good.replace("DEVSWARM_BUILDER_ID", "NOT_SET")).unwrap();
        assert!(check(&env, "admin"), "repointing identity cannot relax the check");
        assert!(!check(&human, "admin"));
        std::fs::write(edited.join("devswarm.toml"), "[harness").unwrap();
        assert_eq!(crate::harness::load::load_readonly(&root, None).get("devswarm").unwrap().layer, crate::harness::Layer::Pristine);
        assert!(check(&env, "admin") && !check(&env, "child-1") && !check(&human, "admin"), "a broken edit falls back to the current twin");
        std::fs::remove_file(edited.join("devswarm.toml")).unwrap();
        assert!(check(&env, "admin") && !check(&env, "child-1") && !check(&human, "admin"), "a missing edit is answered by the current twin");
        std::fs::remove_file(pristine.join("devswarm.toml")).unwrap();
        assert!(check(&env, "child-1"), "a missing shipped harness with no verified source restricts");
        std::fs::write(pristine.join("devswarm.toml"), &good).unwrap();
        std::fs::write(edited.join("devswarm.toml"), &good).unwrap();
        env.clear();
        let added = "[harness]\nname = \"mine\"\nschema_version = 1\n[harness.bin]\nname = \"minecli\"\n[identity]\nworkspace_id = { env = \"MINE_WS\" }\n";
        std::fs::write(edited.join("mine.toml"), added).unwrap();
        env.insert("MINE_WS".into(), "mine-1".into());
        assert!(check(&env, "admin"), "an owner-added identity still adds a restriction");
        assert!(!check(&env, "mine-1"), "an owner-added harness has no missing shipped reference");
        // the union case: one harness mapping a var EQUAL to the asked id must not hide a second harness whose id differs
        let union: Env = [("MINE_WS".to_string(), "admin".to_string()), ("DEVSWARM_BUILDER_ID".to_string(), "child-1".to_string())].into();
        assert!(check(&union, "admin"), "the identity check is a union: a harness equal to the asked id cannot hide another that differs");
        std::fs::write(edited.join("mine.toml"), added.split_once("[identity]").unwrap().0).unwrap();
        assert!(crate::harness::load::load_readonly(&root, None).get("mine").unwrap().file.identity.is_empty());
        assert!(!check(&env, "admin"), "an owner-added harness without an identity preserves existing behavior");
        // without a readable manifest: the plain union of the loaded files and, for an edited one, its raw twin
        std::fs::write(defaults::Manifest::path(&root), "invalid").unwrap();
        assert!(!check(&env, "admin"), "a malformed manifest never refuses a caller that maps no other identity");
        std::fs::remove_file(defaults::Manifest::path(&root)).unwrap();
        assert!(!check(&human, "admin"), "an absent manifest never refuses a human");
        let agent: Env = [("DEVSWARM_BUILDER_ID".to_string(), "child-1".to_string())].into();
        assert!(check(&agent, "admin"), "an absent manifest still counts the loaded mapping");
        std::fs::write(edited.join("devswarm.toml"), &dropped).unwrap();
        assert!(check(&agent, "admin"), "an absent manifest: the raw twin of an edited file still adds its mapping");
        assert!(!check(&agent, "child-1"));
        // Repeat the same assertions with the exact shipped layout: only bundles supply harness twins.
        std::fs::remove_file(pristine.join("devswarm.toml")).unwrap();
        for bundle in defaults::bundle::paths(&shipped) {
            std::fs::copy(&bundle, root.join(crate::bootstrap::PRISTINE_DIR).join(bundle.file_name().unwrap())).unwrap();
        }
        assert!(check(&agent, "admin"), "the bundled twin still adds its identity mapping");
        assert!(!check(&agent, "child-1"));
        assert!(!check(&human, "admin"));
    }

    /// An exit-0 answer the op's JSON parse does not read is still the host's answer (the caller reads it), a signal kill keeps the
    /// "killed by signal" text, and stderr over the cap is as much an ENOBUFS as stdout.
    #[test]
    fn op_full_keeps_the_old_texts_for_a_bare_answer_a_signal_and_an_overflow() {
        crate::defaults::init().unwrap();
        let (dir, env) = stub("old");
        let f = dir.join("bin").join("hivecontrol");
        let count = defaults::text("mesh_write.op_msg_count");
        std::fs::write(&f, "#!/bin/sh\necho 3\n").unwrap();
        let r = op_full(count, &[], &env, None, Caller::Agent);
        assert_eq!((r.call.ok, r.call.raw.as_str(), r.code), (true, "3\n", Some(0)), "{}", r.call.error);
        std::fs::write(&f, "#!/bin/sh\necho partial\nkill -9 $$\n").unwrap();
        let r = op_full(count, &[], &env, None, Caller::Agent);
        assert!(!r.call.ok && r.call.error.contains("killed by signal") && r.signal == Some(9) && !r.refused, "{:?}", (r.call.error, r.signal));
        let big = defaults::num("devswarm_act.output_cap_bytes") + 1024;
        std::fs::write(&f, format!("#!/bin/sh\nhead -c {big} /dev/zero | tr '\\0' x >&2\necho '{{\"count\":1}}'\n")).unwrap();
        let r = op_full(count, &[], &env, None, Caller::Agent);
        assert_eq!((r.call.ok, r.overflow), (false, true));
        assert_eq!(r.call.error, "spawnSync hivecontrol ENOBUFS");
    }

    /// A host that answers and exits 0 while a helper it left behind keeps stderr open past the drain grace: the answer is a success
    /// with its stdout intact, never an overflow (a retried send would be a duplicate).
    #[test]
    fn an_op_whose_child_exits_zero_with_a_pipe_left_open_is_a_success_with_its_stdout() {
        crate::defaults::init().unwrap();
        let (dir, env) = stub("open");
        let f = dir.join("bin").join("hivecontrol");
        std::fs::write(&f, "#!/bin/sh\necho 3\nsleep 2 >/dev/null &\n").unwrap();
        let r = op_full(defaults::text("mesh_write.op_msg_count"), &[], &env, None, Caller::Agent);
        assert_eq!((r.call.ok, r.overflow, r.call.raw.as_str(), r.code), (true, false, "3\n", Some(0)), "{}", r.call.error);
    }

    /// No harness (or a tie) reads as the resolver's notice, never a fake missing binary.
    #[test]
    fn no_harness_surfaces_the_resolver_notice_not_enoent() {
        crate::defaults::init().unwrap();
        let (_dir, mut env) = stub("none");
        env.insert(defaults::text("harness.active_env").to_string(), defaults::text("harness.word_none").to_string());
        let r = op_full(defaults::text("mesh_write.op_msg_count"), &[], &env, None, Caller::Agent);
        assert!(!r.call.ok && r.spawn_failed.is_none() && !r.call.error.contains("ENOENT"), "{}", r.call.error);
        assert!(r.call.error.starts_with("no harness serves this call"), "{}", r.call.error);
        // the app-database override alone detects DevSwarm
        let ds = crate::harness::load::current().get("devswarm").map(|h| h.file.clone()).unwrap();
        let var = defaults::text("mesh_write.env_app_db");
        let with = |v: &str| -> Env { [(var.to_string(), v.to_string())].into() };
        assert!(crate::harness::detect::detected(&ds, &with("/x/devswarm.db")));
        // `off` disables the app database: it is no marker (the harness file's word is the engine's own `app_db_off`)
        let off = defaults::text("mesh_write.app_db_off");
        assert_eq!(ds.detect.env_set_unless.iter().map(|e| (e.var.as_str(), e.value.as_str())).collect::<Vec<_>>(), vec![(var, off)]);
        for v in [off, "OFF", " off ", ""] {
            assert!(!crate::harness::detect::detected(&ds, &with(v)), "{v:?}");
        }
    }
}
