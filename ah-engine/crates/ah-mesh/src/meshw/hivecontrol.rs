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
        return Full { call: Call { ok: true, raw, timed_out: false, error: String::new() }, stderr, code, signal, spawn_failed: None, overflow: false };
    }
    let trimmed = js_trim(&stderr);
    let detail = if trimmed.is_empty() { String::new() } else { format!(": {trimmed}") };
    let argv = args.join(" ");
    let bin = defaults::text("mesh_write.hivecontrol_bin");
    let error = match (st.signal(), st.code()) {
        (Some(sig), _) => defaults::render("devswarm_cli.hc_killed", &[("bin", &bin), ("args", &argv), ("signal", &signal_name(sig)), ("detail", &detail)]),
        (None, code) => defaults::render("devswarm_cli.hc_exited", &[("bin", &bin), ("args", &argv), ("status", &code.unwrap_or(0)), ("detail", &detail)]),
    };
    Full { call: Call { ok: false, raw, timed_out: false, error }, stderr, code, signal, spawn_failed: None, overflow: false }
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
    let refused = |error: String| Full { call: Call { error, ..Call::default() }, ..Full::default() };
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
