//! The per-event dispatcher (D58): one `ah-engine hook --event <Event> [--tool <Tool>] [--host <host>]
//! [--fallback-map <file>]` call stands in for every hook `hooks.json` registers for that event.
//!
//! Steps:
//!  1. Pick the entries of the event's table (`defaults/dispatch.toml`, generated from `hooks.json`) whose matcher
//!     selects this payload, in `hooks.json` order. None: say nothing (an event no hook cares about never wakes the
//!     engine).
//!  2. An entry without a built-in check is not launched: it ends as a hook that could not run (`native_unable`).
//!  3. Ask the daemon for the built-in checks (`D` request; or run them here when `dispatch.in_process` is 1). An
//!     entry whose check defers, and every check when the daemon cannot answer, likewise ends as a hook that could not run.
//!  4. Combine the results in table order the way the host combines separate hooks ([`combine`]).
//!
//! A guard event (`dispatch.guard_events`) with a hook that could not run fails CLOSED: exit 2 with
//! `dispatch.msg_fail_closed`, never a silent allow (D74). An infrastructure fault (stdin that cannot be read or spooled, an
//! unreadable `--fallback-map`, a usage error, the event's budget spent, a panic) is no verdict: the event follows the
//! failure mode of its path (`dispatch.failure_mode`, [`infra_answer`]): `closed` blocks, `open` lets the call through loudly, never a silent
//! skip. Any other event runs the hooks it can and logs the ones it cannot. Results one output cannot express are
//! delivered one after another ([`combine::sequential`]); a join over the host's context cap is spilled to a file or left for the host.
//! No hook command is launched by the dispatcher: an entry its check does not answer ends as a hook that could not run.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// - an unreadable optional file is the same as an absent one (fail-open, as Node's try/catch)
// A failure that must be seen goes through `crate::discard` instead.

pub mod combine;
pub mod ctxkeep;
pub mod digest;
pub mod inject;
pub mod ladder;
pub mod native;
pub mod node;
pub mod notice;
pub mod plan;
pub mod prefilter;
pub mod recorders;
pub mod shellwords;
pub mod shrink;
pub mod spill;
pub mod stopmemo;
pub mod stopchan;
pub mod stoploop;
pub mod table;

use crate::client::Outcome;
use crate::discard::Logged;
use crate::error::DispatchError;
use crate::{defaults, health};
use native::{Answer, Meta};
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

/// The dispatcher's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// The host whose table applies.
    pub host: String,
    /// The hook event.
    pub event: String,
    /// The tool the host matched on, when the wiring passes it.
    pub tool: Option<String>,
    /// The `--fallback-map` file.
    pub map: Option<PathBuf>,
}

/// True when the `hook` command line asks for the dispatcher (it names an `--event`).
pub fn requested(args: &[String]) -> bool {
    args.iter().any(|a| a == "--event")
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// Parse the dispatcher's flags.
pub fn parse_args(args: &[String]) -> Result<Args, DispatchError> {
    let host = flag(args, "--host").unwrap_or_else(|| defaults::text("dispatch.default_host").to_string());
    if !table::hosts().contains(&host.as_str()) {
        return Err(DispatchError::Host(host));
    }
    Ok(Args { host, event: flag(args, "--event").unwrap_or_default(), tool: flag(args, "--tool"), map: flag(args, "--fallback-map").map(PathBuf::from) })
}

/// Ask the daemon for the built-in checks; `None` when it cannot answer (the checks then run as Node hooks). `hold_wait` leaves the
/// client's wait marker in place after an OK reply (the caller releases it with `release_wait_marker`: `hook_main` after the
/// answer is written and the done mark made, so the wrapper sees the wait marker or the done mark at every instant; `run` once it
/// has the result).
fn ask_daemon(meta: &Meta, raw: &str, hold_wait: bool) -> Option<Vec<(String, Answer)>> {
    let cfg = crate::config::ClientConfig::from_env();
    let req = request_line(meta, raw)?;
    if request_too_big(&req) {
        return None; // the daemon would refuse it
    }
    crate::client::set_call_event(&meta.event);
    let reply = if hold_wait { crate::client::attempt_holding_wait(req.as_bytes(), &cfg, true) } else { crate::client::attempt(req.as_bytes(), &cfg, true) };
    // ACK(res) now: the daemon's answers are in this process, and what follows (a model call the daemon deferred, Node hooks,
    // combining) is this process's own work, which can outlast `wire.res_wait_ms` by seconds and must not count as an
    // undelivered verdict (live20: every slow Stop did, and the late ACK(res) met the socket the daemon had closed)
    crate::client::finish_ack();
    native::decode(&reply?)
}

/// The `D` request the daemon is sent for one event.
fn request_line(meta: &Meta, raw: &str) -> Option<String> {
    let meta = serde_json::to_string(meta).ok()?;
    Some(format!("D {}\n{meta}\n{raw}", crate::version()))
}

/// True when a request is over `daemon.max_request`. The daemon refuses it, and the in-process checks decline it the same way: the
/// interpreter's per-call heap and CPU budget (`script.call_memory_bytes`, `script.time_limit_ms`) cannot hold a payload that size
/// (an 8 MiB command made the scripts run out of memory or CPU, and the call was refused by their crash, not by a decision).
fn request_too_big(req: &str) -> bool {
    req.len() as u64 > defaults::num("daemon.max_request")
}

/// [`ask_daemon`] for the event's own checks: a guard event's call waits for a daemon that is still starting instead of being
/// answered with nothing (`client::set_guard_call`); the mark covers this one call, so a later request of the same process (an
/// advisory injection) never inherits the wait.
fn ask_daemon_for(meta: &Meta, raw: &str, guard: bool) -> Option<Vec<(String, Answer)>> {
    crate::client::set_guard_call(guard);
    let answers = ask_daemon(meta, raw, true);
    crate::client::set_guard_call(false);
    answers
}

/// True for an event whose hooks can block: a deferral there fails closed.
fn guarded(event: &str) -> bool {
    defaults::list("dispatch.guard_events").contains(&event)
}

struct PayloadInput {
    raw: Vec<u8>,
    file: Option<File>,
}

impl PayloadInput {
    fn read_stdin(max: u64) -> std::io::Result<PayloadInput> {
        let keep = max as usize;
        let chunk_len = defaults::num("io.chunk_bytes") as usize;
        let mut raw = Vec::with_capacity(keep.min(chunk_len));
        let mut file: Option<File> = None;
        let mut stdin = std::io::stdin().lock();
        let mut chunk = vec![0u8; chunk_len];
        loop {
            match stdin.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(f) = file.as_mut() {
                        f.write_all(chunk.get(..n).unwrap_or_default())?;
                    } else if raw.len() + n <= keep {
                        raw.extend_from_slice(chunk.get(..n).unwrap_or_default());
                    } else {
                        let take = keep - raw.len();
                        raw.extend_from_slice(chunk.get(..take).unwrap_or_default());
                        let mut f = create_anonymous_payload()?;
                        f.write_all(&raw)?;
                        f.write_all(&chunk[take..n])?;
                        file = Some(f);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if let Some(f) = file.as_mut() {
            crate::discard::harmless(f.sync_all()); // keep: a spool file on its way out; durability is best effort
        }
        Ok(PayloadInput { raw, file })
    }

    fn over_cap(&self) -> bool {
        self.file.is_some()
    }

    fn bytes_for_engine(&self, max: u64) -> &[u8] {
        let end = self.raw.len().min(max as usize);
        &self.raw[..end]
    }

    fn structural_tool_name(&self) -> Option<String> {
        match &self.file {
            Some(file) => {
                let mut f = file.try_clone().ok_logged("dispatch_spill_clone")?;
                f.seek(SeekFrom::Start(0)).ok_logged("dispatch_spill_seek")?;
                scan_tool_name(&mut f).ok().flatten()
            }
            None => scan_tool_name(&mut self.raw.as_slice()).ok().flatten(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringRole {
    Key,
    ToolValue,
    Other,
}

fn decode_json_string(bytes: &[u8]) -> Result<String, ()> {
    let mut s = Vec::with_capacity(bytes.len() + 2);
    s.push(b'"');
    s.extend_from_slice(bytes);
    s.push(b'"');
    serde_json::from_slice::<String>(&s).map_err(|_| ())
}

fn scan_tool_name(input: &mut impl Read) -> Result<Option<String>, ()> {
    let mut buf = vec![0u8; defaults::num("io.chunk_bytes") as usize];
    let mut depth = 0usize;
    let mut started = false;
    let mut done = false;
    let mut in_string = false;
    let mut escaped = false;
    let mut role = StringRole::Other;
    let mut collected = Vec::new();
    let mut expect_key = false;
    let mut expect_colon = false;
    let mut expect_value = false;
    let mut key: Option<String> = None;
    let mut found: Option<String> = None;
    loop {
        let n = input.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        for &b in buf.get(..n).unwrap_or_default() {
            if in_string {
                if escaped {
                    if role != StringRole::Other {
                        collected.push(b);
                    }
                    escaped = false;
                    continue;
                }
                if b == b'\\' {
                    if role != StringRole::Other {
                        collected.push(b);
                    }
                    escaped = true;
                    continue;
                }
                if b == b'"' {
                    in_string = false;
                    match role {
                        StringRole::Key => {
                            key = Some(decode_json_string(&collected)?);
                            expect_key = false;
                            expect_colon = true;
                        }
                        StringRole::ToolValue => {
                            let value = decode_json_string(&collected)?;
                            if found.as_ref().is_some_and(|old| old != &value) {
                                return Err(());
                            }
                            found = Some(value);
                            key = None;
                            expect_value = false;
                        }
                        StringRole::Other => {
                            expect_value = false;
                        }
                    }
                    collected.clear();
                    role = StringRole::Other;
                    continue;
                }
                if role != StringRole::Other {
                    collected.push(b);
                }
                continue;
            }
            if done {
                if !b.is_ascii_whitespace() {
                    return Err(());
                }
                continue;
            }
            if !started {
                if b.is_ascii_whitespace() {
                    continue;
                }
                if b != b'{' {
                    return Err(());
                }
                started = true;
                depth = 1;
                expect_key = true;
                continue;
            }
            match b {
                b if b.is_ascii_whitespace() => {}
                b'"' => {
                    in_string = true;
                    role = if depth == 1 && expect_key {
                        StringRole::Key
                    } else if depth == 1 && expect_value && key.as_deref() == Some("tool_name") {
                        StringRole::ToolValue
                    } else {
                        StringRole::Other
                    };
                    if role != StringRole::Other {
                        collected.clear();
                    }
                }
                b':' if depth == 1 && expect_colon => {
                    expect_colon = false;
                    expect_value = true;
                }
                b',' if depth == 1 => {
                    key = None;
                    expect_key = true;
                    expect_colon = false;
                    expect_value = false;
                }
                b'{' | b'[' => {
                    if depth == 1 && expect_value && key.as_deref() == Some("tool_name") {
                        return Err(());
                    }
                    depth += 1;
                }
                b'}' | b']' => {
                    if depth == 1 && expect_value && key.as_deref() == Some("tool_name") {
                        return Err(());
                    }
                    depth = depth.checked_sub(1).ok_or(())?;
                    if depth == 0 {
                        done = true;
                    }
                }
                _ if depth == 1 && expect_value && key.as_deref() == Some("tool_name") => return Err(()),
                _ => {}
            }
        }
    }
    if in_string || depth != 0 || !started {
        return Err(());
    }
    Ok(found)
}

fn create_anonymous_payload() -> std::io::Result<File> {
    let dir = crate::paths::dir();
    crate::limits::ensure_private_dir(&dir).map_err(|e| std::io::Error::other(e.to_string()))?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let name = format!("dispatch-stdin-{}-{}-{}.tmp", crate::health::now_ms(), std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
        let path = dir.join(name);
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true).mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW);
        match opts.open(&path) {
            Ok(file) => {
                std::fs::remove_file(&path)?;
                return Ok(file);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not create unique dispatch stdin file"))
}

fn is_dispatch_spool_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("dispatch-stdin-") else { return false };
    let Some(mid) = rest.strip_suffix(".tmp") else { return false };
    !mid.is_empty() && mid.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

/// Remove named raw-payload spool files left by older builds or by an unlink failure. Anonymous in-flight payloads never
/// appear in the directory.
pub fn sweep_stale_spool() {
    let dir = crate::paths::dir();
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let stale = std::time::Duration::from_secs(defaults::num("dispatch.spool_stale_s"));
    let uid = crate::paths::uid();
    let mut removed = 0u64;
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(_) = name.to_str().filter(|n| is_dispatch_spool_name(n)) else { continue };
        let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
        if !m.file_type().is_file() || m.uid() != uid {
            continue;
        }
        let old = m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > stale);
        if old && std::fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        health::log_event("dispatch_spool_sweep", "-", &defaults::render("dispatch.msg_spool_sweep", &[("n", &removed)]));
    }
}

fn log_unanswered(event: &str, why: &str) {
    // the state dir may not exist yet (no daemon ever ran here); the deferral must still be on record
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_defer", event, &defaults::render("dispatch.msg_defer", &[("why", &why)]));
}

/// The answer for a guard event whose Node hooks cannot run: block (exit 2), never a silent allow. See [`closed`] for the
/// Stop events, which must not block forever.
pub fn fail_closed(event: &str, why: &str) -> Outcome {
    closed(event, None, why)
}

/// [`fail_closed`] with the payload at hand. On Stop and SubagentStop the block is bounded ([`stoploop`]): `stop_hook_active`
/// true, or too many consecutive blocks in the session, fails OPEN with a log and a note, because a block there that can
/// never clear keeps the agent from finishing.
pub fn closed(event: &str, payload: Option<&Value>, why: &str) -> Outcome {
    log_unanswered(event, why);
    if stoploop::is_stop_event(event)
        && let stoploop::Verdict::Open(note) = stoploop::judge(event, payload, why)
    {
        health::log_event("dispatch_stop_open", event, &note);
        return Outcome { out: String::new(), code: 0, err: format!("{note}\n") };
    }
    let key = if stoploop::is_stop_event(event) { "dispatch.msg_fail_closed_stop" } else { "dispatch.msg_fail_closed" };
    Outcome { out: String::new(), code: 2, err: format!("{}\n", defaults::render(key, &[("event", &event), ("why", &why)])) }
}

/// The answer when an infrastructure fault keeps the dispatcher from deciding (a hook the OS would not start, stdin that
/// cannot be read or spooled, a usage error, an unreadable `--fallback-map`, the event's budget spent): the event's configured
/// failure mode answers ([`no_node_answer`]), logged with its reason. There is no Node to hand the event to.
pub fn infra_answer(event: &str, why: &str) -> Outcome {
    no_node_answer(event, None, "infra", why).unwrap_or_else(|| Outcome { out: String::new(), code: 0, err: String::new() })
}

/// Whether `dispatch.failure_mode` lets a guard event through on `path` (a path not listed is closed).
fn path_open(path: &str) -> bool {
    defaults::raw("dispatch.failure_mode").get(path).and_then(|v| v.as_str()).unwrap_or("closed") == "open"
}

/// Whether a no-answer caused by load lets a guard event through (`dispatch.failure_mode`, path `capacity`): the daemon shed the
/// request (BUSY), or a script's wall-clock backstop fired while its thread waited for a core. No check failed, so this path decides
/// instead of each check's failure policy.
pub(crate) fn capacity_open() -> bool {
    path_open("capacity")
}

/// What [`capacity_decide`] found: the hold rule (if any), and whether the answer came only through the shell-word normalisation
/// (#907: the raw text alone would have passed it) or whether a gh text value kept a rule from matching (counted by the caller).
pub(crate) struct Decision {
    pub rule: Option<String>,
    pub normalised: bool,
    pub text_exempt: bool,
    /// #920: the class the hold falls in beyond its rule (counted): `inline_code`, `script_read`, `script_unread`, `gh_unknown`,
    /// `unknown_command`.
    pub via: Option<&'static str>,
    /// #928: the exemptions that kept a false hold away (counted): `trusted_script` (a script whose path and content hash are on the
    /// trusted list), `local_tool` (a tool in a project-local tool directory), `wrapper_opt` (a wrapper option's value skipped).
    pub exempt: Vec<&'static str>,
}

/// #907: the word lists of the shell-word normaliser, from `dispatch.capacity_hold` (`normalise` 0 or an absent `text`/`git` table
/// switches that step off, the raw text alone is matched then).
pub(crate) fn capacity_norm_cfg(cfg: &defaults::V) -> Option<shellwords::Cfg> {
    if cfg.get("normalise").and_then(|v| v.as_integer()) == Some(0) {
        return None;
    }
    let strs = |v: Option<&'static defaults::V>| -> Vec<String> {
        v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect()).unwrap_or_default()
    };
    let one = |v: Option<&'static defaults::V>| -> String { v.and_then(|v| v.as_str()).unwrap_or_default().to_string() };
    let count = |k: &str| cfg.get(k).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
    let (text, git) = (cfg.get("text"), cfg.get("git"));
    Some(shellwords::Cfg {
        text_verb: text.and_then(|t| t.get("verb")).and_then(|v| v.as_str()).unwrap_or_default().to_string(),
        text_subs: strs(text.and_then(|t| t.get("subs"))),
        text_opts: strs(text.and_then(|t| t.get("opts"))),
        git_rule: git.and_then(|g| g.get("rule")).and_then(|v| v.as_str()).unwrap_or_default().to_string(),
        git_known: strs(git.and_then(|g| g.get("known"))),
        git_opts_with_arg: strs(git.and_then(|g| g.get("opts_with_arg"))),
        git_wrappers: strs(git.and_then(|g| g.get("wrappers"))),
        passes: count("passes"),
        brace_cap: count("brace_cap"),
        body_depth: count("body_depth"),
        gh_rule: one(cfg.get("gh").and_then(|g| g.get("rule"))),
        gh_known: strs(cfg.get("gh").and_then(|g| g.get("known"))),
        gh_opts_with_arg: strs(cfg.get("gh").and_then(|g| g.get("opts_with_arg"))),
        unknown_known: if one(cfg.get("unknown").and_then(|u| u.get("rule"))).is_empty() {
            Vec::new()
        } else {
            strs(cfg.get("unknown").and_then(|u| u.get("known")))
        },
        script_interps: strs(cfg.get("script").and_then(|s| s.get("interpreters"))),
        script_inline_flags: strs(cfg.get("script").and_then(|s| s.get("inline_flags"))),
        cmd_wrappers: strs(cfg.get("script").and_then(|s| s.get("wrappers"))),
        cmd_markers: strs(cfg.get("script").and_then(|s| s.get("markers"))),
        cd_cmds: strs(cfg.get("script").and_then(|s| s.get("cd_commands"))),
        local_dirs: strs(cfg.get("unknown").and_then(|u| u.get("local_dirs"))),
        repo_marker: one(cfg.get("unknown").and_then(|u| u.get("repo_marker"))),
        wrapper_opts: cfg
            .get("script")
            .and_then(|s| s.get("wrapper_opts"))
            .and_then(|t| t.as_table())
            .map(|t| t.iter().map(|(k, v)| (k.to_string(), strs(Some(v)))).collect())
            .unwrap_or_default(),
        wrapper_split_opts: cfg
            .get("script")
            .and_then(|s| s.get("wrapper_split_opts"))
            .and_then(|t| t.as_table())
            .map(|t| t.iter().map(|(k, v)| (k.to_string(), strs(Some(v)))).collect())
            .unwrap_or_default(),
        ro_seps: strs(cfg.get("parsed").and_then(|p| p.get("seps"))),
        ro_skip: strs(cfg.get("parsed").and_then(|p| p.get("skip"))),
        ro_vars: strs(cfg.get("parsed").and_then(|p| p.get("vars"))),
        ro_placeholder: one(cfg.get("parsed").and_then(|p| p.get("placeholder"))),
        ro_home: one(cfg.get("parsed").and_then(|p| p.get("home_env"))),
        ro_programs: strs(cfg.get("parsed").and_then(|p| p.get("programs"))),
        ro_verbs: strs(cfg.get("parsed").and_then(|p| p.get("verbs"))),
        ro_shells: strs(cfg.get("parsed").and_then(|p| p.get("shells"))),
        ro_assign_deny: strs(cfg.get("parsed").and_then(|p| p.get("assign_deny"))),
        ro_assigners: strs(cfg.get("parsed").and_then(|p| p.get("assigners"))),
        ro_text_opts: strs(cfg.get("parsed").and_then(|p| p.get("text_opts"))),
        ro_bin_dirs: strs(cfg.get("parsed").and_then(|p| p.get("bin_dirs"))),
        ro_inert: strs(cfg.get("parsed").and_then(|p| p.get("inert"))),
    })
}

/// The risk class a guard call falls in when no check could decide it for lack of capacity (`dispatch.capacity_hold`): `Some(rule)`
/// when its shell command matches a hold rule (an irreversible or shared-remote action: a push, a merge, a recursive delete, a deploy,
/// a publish), which is held with a reason and a retry hint; `None` for anything else (read-only or a reversible local change), which
/// passes with the capacity notice. The classes are config, never code; a rule that does not compile is skipped and logged.
pub(crate) fn capacity_hold(payload: &Value, env: &crate::reqenv::RequestEnv) -> Option<String> {
    capacity_decide_in(payload, env).rule
}

/// [`capacity_decide_in`] with the environment of this process, for tests only: the engine answers a request with the request's own
/// environment (D76), never the process's.
#[cfg(test)]
pub(crate) fn capacity_decide(payload: &Value) -> Decision {
    capacity_decide_in(payload, &crate::reqenv::RequestEnv::capture())
}

/// The environment variable `name` of `env` as an OS string: the home and PATH lookups of the hold reader read the request's.
fn env_os<'a>(env: &'a crate::reqenv::RequestEnv, name: &str) -> Option<&'a std::ffi::OsStr> {
    Some(name).filter(|n| !n.is_empty()).and_then(|n| env.get(n)).map(std::ffi::OsStr::new)
}

/// [`capacity_hold`] with how it was decided. The rules match the raw command and the command read the way the shell reads it
/// (#907: in-word quotes and backslashes gone, only an unquoted separator splits, the free text of a gh pr/issue/release command
/// blanked); a git subcommand that is no known one (an alias, an external command) is held under its own rule.
pub(crate) fn capacity_decide_in(payload: &Value, env: &crate::reqenv::RequestEnv) -> Decision {
    let none = Decision { rule: None, normalised: false, text_exempt: false, via: None, exempt: Vec::new() };
    let cfg = defaults::raw("dispatch.capacity_hold");
    let Some(tool) = payload.get("tool_name").and_then(Value::as_str) else { return none };
    let tools = cfg.get("tools").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|t| t.as_str()).collect::<Vec<_>>()).unwrap_or_default();
    if !tools.contains(&tool) {
        return none;
    }
    let field = cfg.get("field").and_then(|v| v.as_str()).unwrap_or_default();
    let Some(command) = payload.get("tool_input").and_then(|i| i.get(field)).and_then(Value::as_str) else { return none };
    let Some(rules) = cfg.get("rules").and_then(|v| v.as_table()) else { return none };
    // an environment that cannot be trusted (no HOME, dropped over the cap) cannot say what the reader's home and PATH lookups
    // would find, so the call is held as one that can not be read, never passed unchecked
    if env.is_incomplete() {
        let rule = cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default();
        if !rule.is_empty() {
            return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: None, exempt: Vec::new() };
        }
    }
    let ncfg = capacity_norm_cfg(cfg);
    let mut exempt: Vec<&'static str> = Vec::new();
    let mut norm = ncfg.as_ref().and_then(|c| shellwords::normalise(command, c));
    if norm.as_ref().is_some_and(|n| n.opt_skips > 0) {
        exempt.push("wrapper_opt");
    }
    if capacity_read_only(cfg, norm.as_ref().map_or(command, |n| n.text.as_str())) {
        return Decision { exempt, ..none };
    }
    // the parsed read exemption: a list of plain reads and engine-local verbs, read word by word (a `cd` in front, an allowed
    // variable in an argument, `E=<the engine binary>; "$E" <local verb>`), each pipeline matched by the same read pattern
    if ncfg.as_ref().is_some_and(|c| capacity_parsed_read(cfg, command, c, env)) {
        exempt.push("parsed_read");
        return Decision { exempt, ..none };
    }
    // #971: a list the exemption could not pass as a whole has its engine-local calls masked out (`parsed.mask`), so the rest of
    // it is decided as it would be without them: an engine-local call is no reason to hold what passes on its own
    let masked = ncfg.as_ref().and_then(|c| capacity_mask(cfg, command, c, env));
    let command = masked.as_deref().unwrap_or(command);
    if masked.is_some() {
        exempt.push("parsed_mask");
        norm = ncfg.as_ref().and_then(|c| shellwords::normalise(command, c));
        if capacity_read_only(cfg, norm.as_ref().map_or(command, |n| n.text.as_str())) || ncfg.as_ref().is_some_and(|c| capacity_parsed_read(cfg, command, c, env)) {
            return Decision { exempt, ..none };
        }
    }
    // #918 review: a command the reading can not balance (a quote or a substitution left open) is matched quote-blind otherwise,
    // so any such tail would switch the reading off: it is held under `unreadable` (empty = off)
    if ncfg.is_some() && norm.is_none() {
        let rule = cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default();
        if !rule.is_empty() {
            return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: None, exempt };
        }
    }
    // a blanked gh text value leaves only the normalised text to match: the raw text still holds the words that were data
    let mut texts: Vec<&str> = match &norm {
        Some(n) if n.stripped => vec![n.text.as_str()],
        Some(n) => vec![command, n.text.as_str()],
        None => vec![command],
    };
    texts.extend(norm.iter().flat_map(|n| n.extra.iter().map(String::as_str)));
    let mut raw_only_hit = false;
    for (name, pat) in rules {
        let Some(pat) = pat.as_str() else { continue };
        match regex::RegexBuilder::new(pat).case_insensitive(true).build() {
            Ok(re) => {
                let hit = texts.iter().position(|t| re.is_match(t));
                if let Some(at) = hit {
                    let inline = cfg.get("inline_rules").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|r| r.as_str() == Some(*name)));
                    return Decision {
                        rule: Some(name.to_string()),
                        normalised: at > 0 && !re.is_match(command),
                        text_exempt: false,
                        via: inline.then_some("inline_code"),
                        exempt,
                    };
                }
                raw_only_hit |= norm.as_ref().is_some_and(|n| n.stripped) && re.is_match(command);
            }
            Err(e) => crate::discard::note("capacity_hold_rule", &format!("{name}: {e}")),
        }
    }
    if let (Some(n), Some(ncfg)) = (&norm, &ncfg) {
        // #969: an engine call the parsed exemption did not pass (a verb off the local list, or a list it can not read); only a
        // command word counts, never an argument that names the engine
        let unlisted = cfg.get("parsed").and_then(|p| p.get("unlisted_rule")).and_then(|v| v.as_str()).unwrap_or_default();
        let home = env_os(env, &ncfg.ro_home);
        if !unlisted.is_empty() && n.cmds.iter().any(|c| shellwords::is_engine_program(c, ncfg, home)) {
            return Decision { rule: Some(unlisted.to_string()), normalised: false, text_exempt: false, via: Some("engine_unlisted"), exempt };
        }
        if n.git_unknown.is_some() {
            let rule = cfg.get("git").and_then(|g| g.get("rule")).and_then(|v| v.as_str()).unwrap_or_default();
            if !rule.is_empty() {
                return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: None, exempt };
            }
        }
        // #920: a gh subcommand no list knows is a gh alias (or an extension); held as an unknown git subcommand is
        if n.gh_unknown.is_some() && !ncfg.gh_rule.is_empty() {
            return Decision { rule: Some(ncfg.gh_rule.clone()), normalised: true, text_exempt: false, via: Some("gh_unknown"), exempt };
        }
        // #920: a command name no list knows that is no binary on PATH: a shell alias or function defined earlier in the session.
        // #928: a tool only in a project-local tool directory (.venv/bin, node_modules/.bin, target/debug) inside the repo is known, and
        // (#929 review) its file is read as a script run by path is, so a planted tool that pushes is held for what it does
        let unknown = cfg.get("unknown");
        let rule = unknown.and_then(|u| u.get("rule")).and_then(|v| v.as_str()).unwrap_or_default();
        let lookup = unknown.and_then(|u| u.get("path_lookup")).and_then(|v| v.as_integer()) != Some(0);
        let path = env_os(env, unknown.and_then(|u| u.get("path_env")).and_then(|v| v.as_str()).unwrap_or_default());
        let dirs = shellwords::dirs(
            payload.get(cfg.get("script").and_then(|s| s.get("cwd_field")).and_then(|v| v.as_str()).unwrap_or_default()).and_then(Value::as_str),
            &n.cds,
            None,
        );
        let mut local: Vec<String> = Vec::new();
        let mut unresolved = false;
        for c in &n.unknown_cmds {
            if lookup && shellwords::on_path(c, path) {
                continue;
            }
            match shellwords::local_tool(c, &dirs, &ncfg.local_dirs, &ncfg.repo_marker).filter(|_| lookup) {
                Some(p) => local.push(p.to_string_lossy().into_owned()),
                None => unresolved = true,
            }
        }
        if !local.is_empty() {
            exempt.push("local_tool");
        }
        if let Some(mut d) = capacity_script(cfg, payload, n, ncfg, rules, &local, &mut exempt, env) {
            exempt.append(&mut d.exempt);
            d.exempt = exempt;
            return d;
        }
        // #969: with `unknown.risky_only` 1 an unknown name is held only when the command also names something risky (`script.risky`)
        let risky_only = unknown.and_then(|u| u.get("risky_only")).and_then(|v| v.as_integer()) == Some(1);
        let risky = || {
            let pat = cfg.get("script").and_then(|s| s.get("risky")).and_then(|v| v.as_str()).unwrap_or_default();
            !pat.is_empty() && regex::RegexBuilder::new(pat).case_insensitive(true).build().is_ok_and(|re| re.is_match(&n.text))
        };
        if !rule.is_empty() && unresolved && (!risky_only || risky()) {
            return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: Some("unknown_command"), exempt };
        }
    }
    Decision { rule: None, normalised: false, text_exempt: raw_only_hit, via: None, exempt }
}

/// #920: the scripts a command runs by path (`./x.sh`, `bash x.sh`, `node x.js`; at most `script.max_refs` read in all), read when at
/// most `script.max_bytes` and matched by the same `rules` the command is (read the way the shell does, comments gone), and the
/// scripts each one runs in turn (`script.depth` levels); a relative path is read from the payload's cwd and each directory the
/// command `cd`s to, a leading `~` from `script.home_env`; the rules in `script.body_skip` are not matched in a script. Held under `script.rule_prefix` + the rule. A text script over
/// `max_bytes` but within `script.scan_bytes` is matched as written by the `script.scan_rules`. A script that is still bigger, binary or
/// unreadable is held under `script.rule_unread` only when the command is otherwise risky-looking (it matches `script.risky`); a
/// path that is no file, or reading off (`max_bytes` 0), holds nothing.
#[allow(clippy::too_many_arguments)] // the request's environment joins the call, the config and the parsed command
fn capacity_script(
    cfg: &defaults::V,
    payload: &Value,
    n: &shellwords::Normalised,
    ncfg: &shellwords::Cfg,
    rules: &[(&str, defaults::V)],
    local: &[String],
    exempt: &mut Vec<&'static str>,
    env: &crate::reqenv::RequestEnv,
) -> Option<Decision> {
    let sc = cfg.get("script")?;
    let int = |k: &str| sc.get(k).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
    let text = |k: &str| sc.get(k).and_then(|v| v.as_str()).unwrap_or_default();
    let skip: Vec<&str> = sc.get("body_skip").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let raw_rules: Vec<&str> = sc.get("raw_rules").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let scan_rules: Vec<&str> = sc.get("scan_rules").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let home = env_os(env, text("home_env"));
    let dirs = shellwords::dirs(payload.get(text("cwd_field")).and_then(Value::as_str), &n.cds, home);
    let ro_home = env_os(env, &ncfg.ro_home);
    let compile = |pat: &str| regex::RegexBuilder::new(pat).case_insensitive(true).build().ok();
    let trusted: Vec<(&str, &str)> = sc
        .get("trusted")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|e| Some((e.get("path")?.as_str()?, e.get("sha256")?.as_str()?))).collect())
        .unwrap_or_default();
    let held = |name: &str| {
        Some(Decision {
            rule: Some(format!("{}{name}", text("rule_prefix"))),
            normalised: true,
            text_exempt: false,
            via: Some("script_read"),
            exempt: Vec::new(),
        })
    };
    let (mut unread, mut seen, mut queue) =
        (false, Vec::new(), n.scripts.iter().chain(local).map(|p| (p.clone(), 0)).collect::<std::collections::VecDeque<_>>());
    while let Some((path, depth)) = queue.pop_front() {
        if seen.contains(&path) {
            continue;
        }
        if seen.len() >= int("max_refs") {
            break;
        }
        seen.push(path.clone());
        // #969: the engine's own binary is no script (far over the read cap: it would be held as unread)
        if shellwords::is_engine_program(&path, ncfg, home) {
            if !exempt.contains(&"engine_program") {
                exempt.push("engine_program");
            }
            continue;
        }
        // #928: a script on the trusted list (its repo-relative path matches an entry's glob AND its content hash is the entry's) is
        // not matched; any edit changes the hash and the script is checked like any other
        if !trusted.is_empty() {
            let id = shellwords::script_identity(&path, &dirs, home, int("trusted_max_bytes"), &ncfg.repo_marker);
            if let Some((rel, bytes)) = id {
                let sha = crate::dssup::recon::view::sha256_hex(&bytes);
                if trusted.iter().any(|(g, h)| shellwords::glob_match(g, &rel) && h.eq_ignore_ascii_case(&sha)) {
                    if !exempt.contains(&"trusted_script") {
                        exempt.push("trusted_script");
                    }
                    continue;
                }
            }
        }
        match shellwords::read_script(&path, &dirs, home, int("max_bytes"), int("scan_bytes")) {
            shellwords::Script::Text(body) => {
                let norm = shellwords::normalise(&body, ncfg);
                let texts: Vec<&str> = match &norm {
                    Some(nb) => std::iter::once(nb.text.as_str()).chain(nb.extra.iter().map(String::as_str)).collect(),
                    None => vec![body.as_str()],
                };
                // a rule for what no reading can tell (`$cmd`) holds nearly every real script: `script.body_skip`
                for (name, pat) in rules.iter().filter(|(name, _)| !skip.contains(name)) {
                    if pat.as_str().and_then(compile).is_some_and(|re| texts.iter().any(|t| re.is_match(t))) {
                        return held(name);
                    }
                }
                // #928: a rule that reads quotes (an argv list: `['git', op]` against `['git', 'status']`) is matched on the script as written
                // too, since the shell reading drops the quotes that tell a name from a variable
                for (name, pat) in rules.iter().filter(|(name, _)| raw_rules.contains(name)) {
                    if pat.as_str().and_then(compile).is_some_and(|re| re.is_match(&body)) {
                        return held(name);
                    }
                }
                // #969 review: an engine call in the script is held as one at the top level is (engine-unlisted): unless the whole body
                // is a list the parsed read exemption passes (`ah-engine status` and plain reads); only a command word counts
                let unlisted = cfg.get("parsed").and_then(|p| p.get("unlisted_rule")).and_then(|v| v.as_str()).unwrap_or_default();
                if !unlisted.is_empty()
                    && !skip.contains(&unlisted)
                    && norm.as_ref().is_some_and(|nb| nb.cmds.iter().any(|c| shellwords::is_engine_program(c, ncfg, ro_home)))
                    && !capacity_parsed_read(cfg, &body, ncfg, env)
                {
                    return held(unlisted);
                }
                // the scripts this one runs (`source ./lib.sh`, `sh other.sh`), read from the same directories the shell reads them from
                if depth < int("depth") {
                    queue.extend(norm.iter().flat_map(|nb| nb.scripts.iter().map(|p| (p.clone(), depth + 1))));
                }
            }
            shellwords::Script::Large(body) => {
                for (name, pat) in rules.iter().filter(|(name, _)| scan_rules.contains(name)) {
                    if pat.as_str().and_then(compile).is_some_and(|re| re.is_match(&body)) {
                        return held(name);
                    }
                }
            }
            shellwords::Script::Unread => unread = true,
            shellwords::Script::Skip => {}
        }
    }
    let risky = compile(text("risky")).filter(|_| !text("risky").is_empty());
    let rule = text("rule_unread");
    (unread && !rule.is_empty() && risky.is_some_and(|re| re.is_match(&n.text))).then(|| Decision {
        rule: Some(rule.to_string()),
        normalised: true,
        text_exempt: false,
        via: Some("script_unread"),
        exempt: Vec::new(),
    })
}

/// #928: `capacity-hashes [<path>...]`: the current sha256 of each file on the trusted-scripts list (`dispatch.capacity_hold` `script.trusted`),
/// found from the repo root of the current directory (the nearest parent holding `unknown.repo_marker`), with its state against the list,
/// and the hash of every path given with the entry to paste. Read-only: the list is only ever refreshed by an owner's edit.
pub(crate) fn cmd_capacity_hashes(p: &crate::cli::Parsed) -> i32 {
    let cfg = defaults::raw("dispatch.capacity_hold");
    let marker = cfg.get("unknown").and_then(|u| u.get("repo_marker")).and_then(|v| v.as_str()).unwrap_or_default();
    let max = cfg.get("script").and_then(|s| s.get("trusted_max_bytes")).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
    let cwd = vec![std::env::current_dir().unwrap_or_default()];
    let root = cwd[0].ancestors().find(|a| !marker.is_empty() && a.join(marker).exists()).map(std::path::Path::to_path_buf);
    let mut rows: Vec<(&'static str, String, String)> = Vec::new();
    let (w_match, w_changed, w_missing, w_current) = (
        defaults::text("dispatch.msg_capacity_hash_match"),
        defaults::text("dispatch.msg_capacity_hash_changed"),
        defaults::text("dispatch.msg_capacity_hash_missing"),
        defaults::text("dispatch.msg_capacity_hash_current"),
    );
    let sha = |bytes: &[u8]| crate::dssup::recon::view::sha256_hex(bytes);
    for e in cfg.get("script").and_then(|s| s.get("trusted")).and_then(|v| v.as_array()).into_iter().flatten() {
        let (Some(path), Some(want)) = (e.get("path").and_then(|v| v.as_str()), e.get("sha256").and_then(|v| v.as_str())) else { continue };
        let found =
            root.as_ref().and_then(|r| shellwords::script_identity(&r.join(path).to_string_lossy(), &[], None, max, marker)).filter(|(rel, _)| rel == path);
        match found {
            Some((_, bytes)) => {
                let now = sha(&bytes);
                let state = if now.eq_ignore_ascii_case(want) { w_match } else { w_changed };
                rows.push((state, path.to_string(), now));
            }
            None => rows.push((w_missing, path.to_string(), String::new())),
        }
    }
    for a in p.rest.iter().filter(|a| !a.starts_with("--")) {
        match shellwords::script_identity(a, &cwd, None, max, marker) {
            Some((rel, bytes)) => rows.push((w_current, rel, sha(&bytes))),
            None => rows.push((w_missing, a.clone(), String::new())),
        }
    }
    let mut out = Vec::new();
    for (state, path, hash) in &rows {
        let word = *state;
        if p.json {
            out.push(serde_json::json!({"state": word, "path": path, "sha256": hash}).to_string());
        } else {
            out.push(defaults::render("dispatch.msg_capacity_hash_line", &[("state", &word), ("path", path), ("sha256", hash)]));
        }
    }
    println!("{}", out.join("\n"));
    0
}

/// #901: whether `command` is a plain read that passes `dispatch.capacity_hold` whatever words it names: the whole command matches
/// `read_only` (a read-only reader first, nothing chained, substituted or redirected) and does not match `read_only_unless` (a reader
/// flag that runs a command). Fails closed: an empty or uncompilable `read_only`, or an uncompilable `read_only_unless`, exempts
/// nothing, so the rules decide. The ah-hook launcher applies the same keys.
pub(crate) fn capacity_read_only(cfg: &defaults::V, command: &str) -> bool {
    let compile = |key: &str| -> Option<Result<regex::Regex, ()>> {
        let pat = cfg.get(key).and_then(|v| v.as_str()).filter(|p| !p.is_empty())?;
        Some(regex::RegexBuilder::new(pat).case_insensitive(true).build().map_err(|e| crate::discard::note("capacity_hold_rule", &format!("{key}: {e}"))))
    };
    let Some(Ok(read_only)) = compile("read_only") else { return false };
    if !read_only.is_match(command) {
        return false;
    }
    match compile("read_only_unless") {
        None => true,
        Some(Ok(unless)) => !unless.is_match(command),
        Some(Err(())) => false,
    }
}

/// The parsed read exemption (`dispatch.capacity_hold` `parsed`): `command` read as a list of pipelines ([`shellwords::read_only_parts`])
/// each of which is a plain read the whole of which matches the read pattern, or an engine-local verb whose pipe tail does or is a
/// `parsed.tail_ok` filter (`| jq ..`) and each of whose redirections matches `parsed.redirs` and not `parsed.redirs_unless` (#971).
/// Fails closed: a list that can not be read, or no pipeline at all, exempts nothing.
pub(crate) fn capacity_parsed_read(cfg: &defaults::V, command: &str, ncfg: &shellwords::Cfg, env: &crate::reqenv::RequestEnv) -> bool {
    let home = env_os(env, &ncfg.ro_home);
    let Some(parts) = shellwords::read_only_parts(command, ncfg, home) else { return false };
    if parts.is_empty() || !parts.iter().all(|p| capacity_part_ok(cfg, p)) {
        return false;
    }
    // #971 review: an engine call that writes a file passes only beside parts that can not run or load what it wrote: another
    // engine-local call that writes nothing, or a read matching `parsed.after_write` (no git: a repo's config can run a pager)
    let writers = parts.iter().filter(|p| capacity_writes(cfg, p)).count();
    writers == 0
        || writers == 1
            && parts.iter().filter(|p| !capacity_writes(cfg, p)).all(|p| match p {
                shellwords::Part::Read(t) => capacity_parsed_regex(cfg, "after_write", t),
                shellwords::Part::Local(..) => true,
            })
}

/// #971 review: whether `text` matches the `parsed.<key>` regular expression, read the way the ah-hook launcher reads it (ASCII,
/// case-insensitive, on bytes). An empty or uncompilable one matches nothing.
fn capacity_parsed_regex(cfg: &defaults::V, key: &str, text: &str) -> bool {
    let pat = cfg.get("parsed").and_then(|p| p.get(key)).and_then(|v| v.as_str()).unwrap_or_default();
    !pat.is_empty() && regex::bytes::RegexBuilder::new(pat).unicode(false).case_insensitive(true).build().is_ok_and(|re| re.is_match(text.as_bytes()))
}

/// #971 review: whether a redirection of an engine-local verb writes a file: it does not match `parsed.redirs_inert` (fd
/// duplication, /dev/null, an input from /dev/null). Fails closed: an empty or uncompilable `redirs_inert` makes every one a write.
fn capacity_redir_writes(cfg: &defaults::V, redir: &str) -> bool {
    !capacity_parsed_regex(cfg, "redirs_inert", redir)
}

/// Whether one part of the parsed read exemption passes: a read the whole of which matches the read pattern, or an engine-local
/// verb whose pipe tail does or is a `parsed.tail_ok` filter and whose redirections are harmless ([`capacity_redir_ok`]).
fn capacity_part_ok(cfg: &defaults::V, part: &shellwords::Part) -> bool {
    match part {
        shellwords::Part::Read(t) => capacity_read_only(cfg, t),
        shellwords::Part::Local(tail, redirs) => {
            (tail.is_empty() || capacity_read_only(cfg, tail) || capacity_tail_ok(cfg, tail)) && redirs.iter().all(|r| capacity_redir_ok(cfg, r))
        }
    }
}

/// #971: `command` with each engine-local call that passes ([`shellwords::local_spans`], [`capacity_part_ok`]) replaced by
/// `parsed.mask` (a no-op command), `None` when there is none (or `mask` is empty: off). A call that writes a file
/// ([`capacity_writes`]) is never masked: what it writes may run. The ah-hook launcher applies the same keys.
fn capacity_mask(cfg: &defaults::V, command: &str, ncfg: &shellwords::Cfg, env: &crate::reqenv::RequestEnv) -> Option<String> {
    let mask = cfg.get("parsed").and_then(|p| p.get("mask")).and_then(|v| v.as_str()).filter(|m| !m.is_empty())?;
    let home = env_os(env, &ncfg.ro_home);
    let spans: Vec<_> = shellwords::local_spans(command, ncfg, home)?
        .into_iter()
        .filter(|(_, p)| capacity_part_ok(cfg, p) && !capacity_writes(cfg, p))
        .collect();
    if spans.is_empty() {
        return None;
    }
    let mut out = command.to_string();
    for (range, _) in spans.iter().rev() {
        out.replace_range(range.clone(), mask);
    }
    Some(out)
}

/// #971: whether a redirection of an engine-local verb (operator and target joined: `2>&1`, `>/dev/null`, `>>/tmp/x`) is harmless:
/// it matches `parsed.redirs` and not `parsed.redirs_unless`. Fails closed: an empty or uncompilable `redirs`, or an uncompilable
/// `redirs_unless`, passes none.
fn capacity_redir_ok(cfg: &defaults::V, redir: &str) -> bool {
    // #971 review: ASCII on bytes, as the ah-hook launcher reads it, so both sides pass the same redirections
    let pat = |k: &str| cfg.get("parsed").and_then(|p| p.get(k)).and_then(|v| v.as_str()).unwrap_or_default();
    let re = |p: &str| regex::bytes::RegexBuilder::new(p).unicode(false).case_insensitive(true).build();
    let (ok, unless) = (pat("redirs"), pat("redirs_unless"));
    !ok.is_empty()
        && re(ok).is_ok_and(|r| r.is_match(redir.as_bytes()))
        && (unless.is_empty() || re(unless).is_ok_and(|r| !r.is_match(redir.as_bytes())))
}

/// #971 review: whether an engine-local call writes a file ([`capacity_redir_writes`]): it is never masked, since what it wrote
/// may be run or loaded by the rest of the list (`> /tmp/x/r.sh; cd /tmp/x; sh < r.sh`), however that is spelled.
fn capacity_writes(cfg: &defaults::V, part: &shellwords::Part) -> bool {
    matches!(part, shellwords::Part::Local(_, redirs) if redirs.iter().any(|r| capacity_redir_writes(cfg, r)))
}

/// Whether the pipe tail of an engine-local verb is one of the filters `parsed.tail_ok` names (`jq`, `python3 -m json.tool`), the
/// whole of it; empty or uncompilable = none (only `read_only` passes a tail then). Code a tail would run (`python3 -c`) is no filter.
fn capacity_tail_ok(cfg: &defaults::V, tail: &str) -> bool {
    let pat = cfg.get("parsed").and_then(|p| p.get("tail_ok")).and_then(|v| v.as_str()).unwrap_or_default();
    !pat.is_empty() && regex::RegexBuilder::new(pat).case_insensitive(true).build().is_ok_and(|re| re.is_match(tail))
}

/// The answer for a guard call no check could decide for lack of capacity: held (exit 2, `dispatch.msg_capacity_hold`, a reason and a
/// retry hint) when [`capacity_hold`] puts it in a hold class, else `None` (it passes).
pub(crate) fn capacity_held(event: &str, payload: &Value) -> Option<Outcome> {
    // the hook client's own call: its process environment IS the host's
    let d = capacity_decide_in(payload, &crate::reqenv::RequestEnv::capture());
    for e in &d.exempt {
        crate::obs::counters::advisory("capacity_hold", e);
    }
    if d.text_exempt {
        crate::obs::counters::advisory("capacity_hold", "text_exempt");
    }
    let rule = d.rule?;
    if d.normalised {
        crate::obs::counters::advisory("capacity_hold", "normalised");
    }
    if let Some(via) = d.via {
        crate::obs::counters::advisory("capacity_hold", via);
    }
    let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or_default();
    crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, "dispatch:capacity_hold", &format!("{event}: {rule}"));
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_capacity_hold", event, &rule);
    let key = if d.via == Some("engine_unlisted") { "dispatch.msg_capacity_hold_engine" } else { "dispatch.msg_capacity_hold" };
    let msg = defaults::render(key, &[("tool", &tool), ("rule", &rule)]);
    Some(Outcome { out: String::new(), code: 2, err: format!("{msg}\n") })
}

/// The defaults key of the {why} told for a no-answer of the capacity path.
pub(crate) fn capacity_why_key() -> &'static str {
    "msg.engine_unreachable_why_busy"
}

/// A guard event let through on the capacity path: counted (`dispatch:capacity`, a telemetry `dispatcher-capacity` allow) and
/// logged (`dispatch_no_node_open`), as any path the engine could not decide; the caller tells the session once.
pub(crate) fn capacity_pass(event: &str, why: &str) {
    crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, "dispatch:capacity", &format!("{event}: {why}"));
    crate::telemetry::emit::event(crate::telemetry::emit::no_node_path("capacity", event, crate::telemetry::event::Outcome::Allow));
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_no_node_open", event, &defaults::render("dispatch.msg_no_node_event", &[("path", &"capacity"), ("why", &why)]));
}

/// The answer of a path the engine cannot decide (`path`: `budget`, `infra` or `panic`). An event that cannot block skips its
/// hooks (logged, counted, one stderr line); a guard event follows `dispatch.failure_mode` for the path: `closed` blocks
/// ([`closed`], bounded on Stop), `open` lets the call through with a loud stderr line. Every answer is logged and counted
/// in telemetry as the `dispatcher-<path>` hook. Always `Some` (the launcher client still calls it as an `Option`).
pub fn no_node_answer(event: &str, payload: Option<&Value>, path: &str, why: &str) -> Option<Outcome> {
    crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, &format!("dispatch:{path}"), &format!("{event}: {why}"));
    use crate::telemetry::event::Outcome as T;
    let guard = guarded(event);
    let closed_mode = guard && !path_open(path);
    let (kind, outcome, msg) = if !guard {
        ("dispatch_no_node_skipped", T::Skip, "dispatch.msg_no_node_skipped")
    } else if closed_mode {
        ("dispatch_no_node_closed", T::Block, "")
    } else {
        ("dispatch_no_node_open", T::Allow, "dispatch.msg_no_node_open")
    };
    crate::telemetry::emit::event(crate::telemetry::emit::no_node_path(path, event, outcome));
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event(kind, event, &defaults::render("dispatch.msg_no_node_event", &[("path", &path), ("why", &why)]));
    if closed_mode {
        return Some(closed(event, payload, why));
    }
    Some(Outcome { out: String::new(), code: 0, err: format!("{}\n", defaults::render(msg, &[("event", &event), ("why", &why)])) })
}

/// The answer when the event's budget passes before every entry could start. While nothing has happened yet (no hook started and no
/// built-in check answered, `native_answered`) the budget path's configured failure mode answers ([`no_node_answer`]). Otherwise the
/// hooks already started are finished, a genuine block among them decides, and anything else fails closed ([`closed`], bounded on
/// Stop): the entries that never ran may have blocked, so an allow would be weaker (review P1-1).
fn finish_then_fail(
    event: &str,
    payload: Option<&Value>,
    started: Vec<(usize, node::Running)>,
    mut done: Vec<Option<combine::HookResult>>,
    shadow: &[bool],
    native_answered: bool,
    why: &str,
) -> Outcome {
    if !started.iter().any(|(_, r)| r.started()) && !native_answered {
        node::finish(started.into_iter().map(|(_, r)| r).collect()); // only spawn failures: nothing to wait for
        return no_node_answer(event, payload, "budget", why).unwrap_or_else(|| closed(event, payload, why));
    }
    let (slots, running): (Vec<usize>, Vec<node::Running>) = started.into_iter().unzip();
    for (i, f) in slots.iter().zip(node::finish(running)) {
        if f.fate == node::Fate::Ran && !shadow[*i] {
            done[*i] = Some(f.result);
        }
    }
    genuine_block(done).unwrap_or_else(|| closed(event, payload, why))
}

/// The genuine blocks among the results that did run (exit 2, or a JSON block) as one answer: one block verbatim, several as
/// one block that carries every reason ([`combine::combine`]).
fn genuine_block(done: Vec<Option<combine::HookResult>>) -> Option<Outcome> {
    let blockers: Vec<combine::HookResult> = done.into_iter().flatten().filter(combine::blocks).collect();
    if blockers.is_empty() {
        return None;
    }
    match combine::combine(&blockers) {
        combine::Combined::Answer(o) => Some(o),
        _ => None,
    }
}

/// The joined `additionalContext` length and the host's cap, when several hooks contributed context and the join is over
/// the cap: the host spills one over-cap value to a file where separate hooks would each have been inline.
fn over_cap(args: &Args, results: &[combine::HookResult], joined: &str) -> Option<(usize, usize)> {
    let cap = defaults::raw("dispatch.context_cap").get(&args.host).and_then(|v| v.as_integer()).unwrap_or(0) as usize;
    let len = combine::context_of(joined)?.chars().count();
    let contexts = results.iter().filter(|r| combine::context_of(&r.out).is_some()).count();
    (cap > 0 && contexts > 1 && len > cap).then_some((len, cap))
}

/// Dispatch one event; the result is what to print and exit with. A guard event whose Node hooks cannot run answers exit 2
/// ([`fail_closed`]); any other event runs the hooks it can and logs the rest. Output the host would have seen as separate
/// hooks and one process cannot join is delivered one after another, or (over the host's context cap) handed back to the
/// wrapper with `dispatch.defer_exit`.
pub fn run(raw: &str, args: &Args) -> Outcome {
    let o = run_inner(raw, args, None, true);
    crate::client::release_wait_marker(); // nothing is written after this result: the final result is ready
    o
}

/// An entry without a built-in check: its hook command is NOT launched any more. The hook ends as one that could not run,
/// counted `abandoned` at `dispatch:hook:<id>`; a guard event then follows its configured failure mode (`dispatch.failure_mode`),
/// any other event goes on without it. No shipped entry is without a check (a test holds that), so this is reached only by an entry
/// a user configured; an entry WITH a check never gets here: see [`resolve_unanswered`].
fn start_node(e: &table::Entry, _raw: &[u8], _payload: Option<&File>) -> node::Running {
    crate::obs::counters::handback(crate::obs::counters::Handback::Abandoned, &format!("dispatch:hook:{}", e.id));
    node::unavailable(e)
}

/// The decision for an entry whose built-in check gave no answer (a deferral of any origin: a cut call, an incomplete environment,
/// a daemon that could not run it). There is no Node hook to hand it to, so the check's failure policy decides
/// ([`crate::script::unanswered`]): `open` allows (counted `abandoned` and told to the user once per session), `closed` blocks on a
/// guard event. Never a hook that "could not run", which on a guard event would fail the whole event closed.
/// An open check allows quietly here; a guard event's let-through entries tell the one notice of [`fail_open_result`], never one
/// per check (#473: the notice flood).
fn resolve_unanswered(e: &table::Entry, event: &str) -> combine::HookResult {
    // the daemon says why (`answer_dropped` / `guard_answer_dropped` in the event log, `answers_dropped` in status); this side counts the decision
    crate::obs::counters::handback_why(
        crate::obs::counters::Handback::Abandoned,
        &format!("dispatch:hook:{}", e.id),
        &defaults::render("dispatch.msg_unanswered_why", &[("event", &event)]),
    );
    let check = e.check.as_deref().unwrap_or(&e.id);
    let mut v = crate::script::unanswered(check, event);
    if !matches!(v, crate::checks::Verdict::Block(_)) {
        v = crate::checks::Verdict::Allow; // the script's in-memory once-per-session notice forgets by the next call (one process per call)
    }
    match native::answer_of(&e.id, Some(v)) {
        native::Answer::Decided(r, _) => r,
        native::Answer::Defer => combine::HookResult::quiet(&e.id), // unreachable: `unanswered` is never a deferral
    }
}

thread_local! {
    /// The could-not-run notice this dispatcher call owes its session (session, text, whether an entry's stdout already carries it),
    /// told by [`deliver_notice`] after the combine.
    static OWED_NOTICE: std::cell::RefCell<Option<(String, String, bool)>> = const { std::cell::RefCell::new(None) };
}

/// `script.msg_guard_down` for check `check` that gave no answer (`script.msg_unanswered`).
fn guard_down_text(check: &str) -> String {
    defaults::render("script.msg_guard_down", &[("check", &check), ("why", &defaults::text("script.msg_unanswered"))])
}

/// Owe `session` one could-not-run notice; the first owed in a call wins (one line per call, never one per check). A call
/// without a session id owes none (there is no session to tell once).
fn owe_notice(session: &str, text: String, in_out: bool) {
    if session.is_empty() {
        return;
    }
    OWED_NOTICE.with(|o| {
        o.borrow_mut().get_or_insert_with(|| (session.to_string(), text, in_out));
    });
}

/// The once-per-session stamp tag of the dispatcher's could-not-run notice for `event`: `dispatch.fail_open_notice_tag` and the
/// event family (the hook event), so a PreToolUse notice never silences the first one of a later Stop.
fn notice_tag(event: &str) -> String {
    format!("{}|{event}", defaults::text("dispatch.fail_open_notice_tag"))
}

/// Settle the notice this call owes ([`owe_notice`]) on the FINAL outcome, once per session and event family. The stamp is created
/// only here, after the combine: a notice an entry's stdout carried that survived the combine is stamped as told; one the combine
/// dropped (a block wins, Codex P2 on #473) or one owed with no entry to carry it goes to stderr as one line, only if this call creates
/// the stamp (so concurrent first calls tell one line). A deferral to the Node hooks tells nothing.
fn deliver_notice(mut o: Outcome, event: &str) -> Outcome {
    let Some((session, text, in_out)) = OWED_NOTICE.with(|n| n.borrow_mut().take()) else { return o };
    if i64::from(o.code) == defaults::num("dispatch.defer_exit") as i64 {
        return o;
    }
    let escaped = serde_json::to_string(&text).unwrap_or_default();
    let carried = in_out && (o.out.contains(&text) || o.out.contains(escaped.trim_matches('"')));
    if !health::first_in_session(&session, &notice_tag(event)) || carried {
        return o;
    }
    if !o.err.is_empty() && !o.err.ends_with('\n') {
        o.err.push('\n');
    }
    o.err.push_str(text.trim_end());
    o.err.push('\n');
    o
}

/// Whether the user skipped the guard of entry check `check` (`~/.anti-hall/skip.json`, the same rule the scripts apply): its name is
/// the defaults key `client.timeout_skip_name_key_by_check` names for it, else the check's own name. A check the daemon could not
/// answer then passes instead of answering by its failure policy (Codex P1 (b) on #473: the timeout fallback ignored skips).
fn skipped_check(env: &crate::reqenv::RequestEnv, check: &str) -> bool {
    let name = match defaults::raw("client.timeout_skip_name_key_by_check").get(check).and_then(defaults::V::as_str) {
        Some(key) => defaults::text(key),
        None => check,
    };
    crate::checks::guardkit::settings::is_skipped(&crate::checks::git::util::Settings::from_env(env), name)
}

/// `guards.failOpenNonSafety` (default on), read from the request's environment and the loaded settings.
fn fail_open_enabled(env: &crate::reqenv::RequestEnv) -> bool {
    let st = crate::checks::git::util::Settings::from_env(env);
    crate::checks::guardkit::settings::get_bool(&st, defaults::raw("dispatch.fail_open_setting"))
}

/// True when the daemon explicitly deferred a check that this process runs itself (`judge.dispatch_blocking_checks`).
fn defers_to_blocking(answers: &[(String, Answer)], e: &table::Entry, blocking_checks: &[&str]) -> bool {
    matches!(answers.iter().find(|(id, _)| *id == e.id), Some((_, Answer::Defer))) && e.check.as_deref().is_some_and(|c| blocking_checks.contains(&c))
}

/// The decision for a NON-safety guard entry whose check gave no answer ([`resolve_unanswered`]: an allow), counted per check
/// (`status.advisory.fail_open.<check>`), logged, and told to the user once per session. Never a block.
fn fail_open_result(e: &table::Entry, event: &str, payload: &Value) -> combine::HookResult {
    let check = e.check.as_deref().unwrap_or(&e.id);
    crate::obs::counters::advisory(defaults::text("dispatch.fail_open_counter"), check);
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_fail_open", event, &defaults::render("dispatch.msg_fail_open_log", &[("check", &check), ("event", &event)]));
    let mut r = resolve_unanswered(e, event);
    let session = payload.get("session_id").and_then(Value::as_str).unwrap_or_default();
    // the notice rides this entry's stdout (a systemMessage) unless the session and event family were already told; the stamp is set
    // after the combine ([`deliver_notice`]), so a block that drops this stdout never consumes it
    let owed = OWED_NOTICE.with(|o| o.borrow().is_some()); // one entry per call carries it: never one line per unanswered check
    if r.out.is_empty() && !owed && !session.is_empty() && !health::told_in_session(session, &notice_tag(event)) {
        let msg = guard_down_text(check);
        r.out = format!("{}\n", serde_json::json!({ defaults::text("script.notice_key"): msg }));
        owe_notice(session, msg, true);
    }
    r
}

/// [`start_node`] for a hook that runs for `event`, so its telemetry event says which.
fn start_node_for(e: &table::Entry, event: &str, raw: &[u8], payload: Option<&File>) -> node::Running {
    start_node(e, raw, payload).for_event(event)
}

fn run_inner(raw: &str, args: &Args, payload: Option<&File>, complete: bool) -> Outcome {
    let mut tele = plan::Tele::default();
    OWED_NOTICE.with(|n| n.borrow_mut().take()); // nothing owed by an earlier call of this thread
    let o = deliver_notice(run_core(raw, args, payload, complete, &mut tele), &args.event);
    crate::telemetry::emit::flush(); // the Node hooks' telemetry events of this call, in one append
    if tele.notable() {
        crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
        health::log_event("dispatch_plan", &args.event, &tele.detail());
    }
    o
}

/// Retain the entries (and their shadow flags) `keep` accepts.
fn retain_both(entries: &mut Vec<table::Entry>, shadow: &mut Vec<bool>, mut keep: impl FnMut(&table::Entry, bool) -> bool) {
    let mask: Vec<bool> = entries.iter().zip(shadow.iter()).map(|(e, s)| keep(e, *s)).collect();
    let mut it = mask.iter();
    entries.retain(|_| *it.next().unwrap_or(&true));
    let mut it = mask.iter();
    shadow.retain(|_| *it.next().unwrap_or(&true));
}

/// The answer for an event without a usable table row: `None` when the row has entries; the neutral no-op when the
/// fallback list marks the event as a thin trigger (exactly what the wrapper would answer); otherwise `dispatch.defer_exit`,
/// so the Node hooks run. Never an allow the wrapper would not give.
fn unlisted(host: &str, event: &str) -> Option<Outcome> {
    match table::row(host, event) {
        table::Row::Entries(e) if !e.is_empty() => None,
        table::Row::Entries(_) | table::Row::Missing if table::trigger_only(host, event) => Some(Outcome { out: String::new(), code: 0, err: String::new() }),
        _ => {
            let why = defaults::render("dispatch.msg_no_row", &[("host", &host), ("event", &event)]);
            no_node_answer(event, None, "infra", &why)
        }
    }
}

/// The wrapper's cold-start kick (`client.cold_guard_kick_event`): an empty request that names no hook. Its only job is to make the
/// client find the daemon absent and start it (single-flight, breaker and crash-loop rules as for any call), so a guard event can
/// wait for a socket. It asks for no check (`only` is empty), decides nothing and prints nothing; the daemon answers it with no work.
fn cold_start_kick(args: &Args) -> Option<Outcome> {
    if args.event != defaults::text("client.cold_guard_kick_event") {
        return None;
    }
    let meta = Meta {
        host: args.host.clone(),
        event: args.event.clone(),
        tool: None,
        root: table::plugin_root(&args.host),
        env: crate::reqenv::RequestEnv::capture(),
        only: Some(Vec::new()),
        plan: Vec::new(),
        cfg: String::new(),
        payload_sha1: None,
        deadline_ms: Some(crate::config::ClientConfig::from_env().deadline.as_millis() as u64),
        load_permille: Some(crate::deadline::client_load_factor(&args.event)).filter(|f| *f > 1000),
        notice: None,
    };
    ask_daemon(&meta, "{}", false); // keep: the answer is empty by construction; the call is for the daemon start
    Some(Outcome { out: String::new(), code: 0, err: String::new() })
}

/// The answer of a dispatcher that is switched off (`dispatch.native` 0, the diagnostic switch): no check and no hook runs, the event
/// is let through, and that is loud: a stderr line, a log line and a `disabled` count. Nothing is silently skipped.
fn switched_off(event: &str) -> Outcome {
    crate::obs::counters::account("verb", "dispatch", crate::obs::counters::Outcome::Disabled, 0, 0);
    health::log_event("dispatch_disabled", event, &defaults::render("dispatch.msg_disabled_event", &[("event", &event)]));
    Outcome { out: String::new(), code: 0, err: format!("{}\n", defaults::render("dispatch.msg_disabled", &[("event", &event)])) }
}

fn run_core(raw: &str, args: &Args, payload: Option<&File>, complete: bool, tele: &mut plan::Tele) -> Outcome {
    if let Some(o) = cold_start_kick(args) {
        return o;
    }
    if defaults::num("dispatch.native") == 0 {
        return switched_off(&args.event);
    }
    if let Some(o) = unlisted(&args.host, &args.event) {
        return o;
    }
    let guard = guarded(&args.event);
    let parsed = complete.then(|| serde_json::from_str::<Value>(raw).ok()).flatten();
    let p = parsed.clone().unwrap_or(Value::Null);
    crate::script::set_call(&p);
    crate::script::set_call_env(&crate::reqenv::RequestEnv::capture());
    let mut pre_err = String::new();
    let entries = if guard {
        table::select_guarded(&args.host, &args.event, &p, args.tool.as_deref())
    } else if !complete && parsed.is_none() && args.tool.is_none() {
        table::entries(&args.host, &args.event)
    } else {
        table::select(&args.host, &args.event, &p, args.tool.as_deref())
    };
    if entries.is_empty() {
        // no guard ran for this payload (another agent's SubagentStop, say), so it proves nothing about a block run
        return Outcome { out: String::new(), code: 0, err: String::new() };
    }
    // D87: the hook configuration and the entries' predicates decide which of the matched entries run, and how
    let req_env = crate::reqenv::RequestEnv::capture();
    let facts = plan::LiveFacts::default();
    let cfg = plan::load_config(p.get("cwd").and_then(Value::as_str).unwrap_or(""));
    let occurrence = plan::Occurrence { payload: &p, tool: args.tool.as_deref(), env: &req_env, sessions: None, facts: &facts, payload_ok: parsed.is_some() };
    let dplan = plan::build(&args.event, entries, &cfg, &occurrence);
    tele.cfg_hash = dplan.cfg_hash.clone();
    tele.outcomes = dplan.outcomes();
    tele.notice = dplan.notice.clone();
    let budget = dplan.budget;
    if dplan.event_off || dplan.items.is_empty() {
        return Outcome { out: String::new(), code: 0, err: String::new() };
    }
    let (mut entries, mut shadow): (Vec<table::Entry>, Vec<bool>) = dplan.items.into_iter().map(|i| (i.entry, i.shadow)).unzip();
    if let Some(path) = &args.map {
        match table::FallbackMap::load(path) {
            Ok(m) => m.apply(&args.event, &mut entries),
            // an unreadable map is an install or disk fault: the wrapper's own Node hooks decide (review finding 16)
            Err(e) if guard => return infra_answer(&args.event, &e.to_string()),
            Err(e) => log_unanswered(&args.event, &e.to_string()),
        }
    }
    let no_command = |id: &str| defaults::render("dispatch.msg_no_fallback", &[("id", &id)]);
    if guard {
        if let Some(e) = entries.iter().zip(&shadow).find(|(e, sh)| !**sh && e.check.is_none() && !table::runnable(&e.command)).map(|(e, _)| e) {
            return closed(&args.event, parsed.as_ref(), &no_command(&e.id));
        }
    } else {
        retain_both(&mut entries, &mut shadow, |e, sh| {
            let ok = e.check.is_some() || table::runnable(&e.command);
            if !ok && sh {
                return false; // a shadowed entry that cannot run is only not measured
            }
            if !ok {
                let note = defaults::render("dispatch.msg_skipped_entry", &[("id", &e.id)]);
                let stderr = defaults::render("dispatch.msg_skipped_entry_stderr", &[("event", &args.event), ("id", &e.id)]);
                crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
                health::log_event("dispatch_defer", &args.event, &note);
                pre_err.push_str(&stderr);
                pre_err.push('\n');
            }
            ok
        });
        if entries.is_empty() {
            return Outcome { out: String::new(), code: 0, err: pre_err };
        }
    }
    // a guard entry's shadowed check runs beside the Node hook of the same id that decides: it is only measured
    let sibling: Vec<bool> =
        entries.iter().enumerate().map(|(i, e)| shadow[i] && entries.iter().enumerate().any(|(j, r)| j != i && !shadow[j] && r.id == e.id)).collect();
    // the Node hooks start first, so they run while the built-in checks are answered; once the event's budget has passed no
    // further entry starts (a guard event then fails closed after the ones already running have finished)
    let mut started: Vec<(usize, node::Running)> = Vec::new();
    for (i, e) in entries.iter().enumerate().filter(|(_, e)| e.check.is_none()) {
        if budget.exceeded() {
            if guard {
                // a spent budget is a slow machine, not a verdict: the Node hooks decide (review finding 17)
                let why = defaults::render("hooks.msg_budget", &[("id", &e.id)]);
                return finish_then_fail(&args.event, parsed.as_ref(), started, vec![None; entries.len()], &shadow, false, &why);
            }
            tele.mark(&e.id, plan::Outcome::SkippedBudget);
            continue;
        }
        started.push((i, start_node_for(e, &args.event, raw.as_bytes(), payload)));
    }
    let meta = Meta {
        host: args.host.clone(),
        event: args.event.clone(),
        tool: args.tool.clone(),
        root: table::plugin_root(&args.host),
        env: req_env.clone(),
        only: Some(entries.iter().filter(|e| e.check.is_some()).map(|e| e.id.clone()).collect()),
        plan: tele.outcomes.iter().map(|(id, o)| (id.clone(), o.word().to_string())).collect(),
        cfg: tele.cfg_hash.clone(),
        payload_sha1: {
            let wants = defaults::list("dispatch.payload_hash_checks");
            entries.iter().any(|e| e.check.as_deref().is_some_and(|c| wants.contains(&c))).then(|| crate::checks::emit_dedupe::sha1_hex(raw.as_bytes()))
        },
        // the daemon clamps its inner budgets (git, Jev) to what this client still waits (review finding 4)
        deadline_ms: Some(crate::config::ClientConfig::from_env().deadline.as_millis() as u64),
        load_permille: Some(crate::deadline::client_load_factor(&args.event)).filter(|f| *f > 1000),
        notice: tele.notice.clone(),
    };
    let session_id = parsed.as_ref().and_then(|p| p.get("session_id")).and_then(Value::as_str).unwrap_or_default().to_string();
    let answers = match (&parsed, complete) {
        // A payload serde_json cannot read falls back to Node (JS may still parse it, e.g. a lone surrogate escape): the
        // engine must not be a worse guard than Node (D74). Only a guard entry with no runnable Node command blocks.
        (_, false) | (None, _) => {
            log_unanswered(&args.event, &defaults::render("dispatch.msg_unparsed", &[("len", &raw.len())]));
            Vec::new()
        }
        (Some(_), _) if entries.iter().all(|e| e.check.is_none()) => Vec::new(),
        // Apply the daemon's request cap before entering QuickJS in process too. Oversized requests take the existing
        // unanswered/infra policy instead of exhausting the interpreter while parsing or scanning the command.
        (Some(_), _) if request_line(&meta, raw).is_none_or(|req| request_too_big(&req)) => Vec::new(),
        (Some(p), _) if defaults::num("dispatch.in_process") == 1 => native::evaluate(&meta, p, &|_| false, &|_, _, _| {}),
        (Some(_), _) => match ask_daemon_for(&meta, raw, guard) {
            Some(a) => a,
            // a BUSY reply: the daemon shed the request (a full queue or a rate limit), so no check ran. That is no capacity, not a
            // failed check: the guard event follows the capacity failure mode (open by default, as a daemon that did not answer in
            // time), never each check's failure policy, which turned every safety guard into a block under load (P0 2026-11-20)
            None if guard && crate::client::take_busy_reply() && capacity_open() => {
                crate::client::take_non_ok_reply();
                if let Some(held) = serde_json::from_str::<Value>(raw).ok().and_then(|p| capacity_held(&args.event, &p)) {
                    return held;
                }
                capacity_pass(&args.event, defaults::text(capacity_why_key()));
                owe_notice(
                    if session_id.is_empty() { "none" } else { &session_id },
                    crate::client::unreachable_text_why(Some(&args.event), capacity_why_key()),
                    false,
                );
                return Outcome { out: String::new(), code: 0, err: String::new() };
            }
            None if crate::client::take_non_ok_reply() => Vec::new(),
            // no reply (an unreachable daemon, or none within the whole wait window): a missing answer is never a deny, so the call
            // passes with ONE notice per session and event family (roadmap C9; a check that DID answer deny still blocks)
            None if crate::client::take_unavailable() || crate::client::fail_open_unavailable() => {
                // a daemon that was there but gave no reply in time is load, as BUSY: a guard call in a hold class is held
                if crate::client::take_slow()
                    && guard
                    && capacity_open()
                    && let Some(held) = serde_json::from_str::<Value>(raw).ok().and_then(|p| capacity_held(&args.event, &p))
                {
                    return held;
                }
                // a payload without a session id is still told once, under the session `none` (as the unreachable notice always was)
                owe_notice(if session_id.is_empty() { "none" } else { &session_id }, crate::client::unreachable_text(Some(&args.event)), false);
                return Outcome { out: String::new(), code: 0, err: String::new() };
            }
            None => Vec::new(),
        },
    };
    let blocking_checks = defaults::list("judge.dispatch_blocking_checks");
    let fail_open_on = std::cell::OnceCell::new();
    let fails_open = |e: &table::Entry| {
        *fail_open_on.get_or_init(|| fail_open_enabled(&req_env))
            && e.check.as_deref().is_some_and(|c| crate::script::failure_mode(c) != defaults::text("script.failure_mode_closed"))
    };
    // a closed guard of a risk-weighted kind (`script.failure_risk_weighted`) lets a read-only call through when it gave no answer,
    // whatever `guards.failOpenNonSafety` says: only an irreversible or shared-remote action is held
    let fails_open = |e: &table::Entry| fails_open(e) || e.check.as_deref().is_some_and(|c| crate::script::read_only_call_of(c, &p, &crate::reqenv::RequestEnv::capture()));
    let mut blocking: Vec<usize> = Vec::new();
    let mut results: Vec<Option<combine::HookResult>> = vec![None; entries.len()];
    let mut shadow_results: Vec<Option<combine::HookResult>> = vec![None; entries.len()];
    for (i, e) in entries.iter().enumerate().filter(|(_, e)| e.check.is_some()) {
        match answers.iter().find(|(id, _)| *id == e.id) {
            Some((_, Answer::Decided(r, _))) if shadow[i] => shadow_results[i] = Some(r.clone()),
            Some((_, Answer::Decided(r, _))) => results[i] = Some(r.clone()),
            _ if sibling[i] => {} // the Node hook of the same id decides; the shadowed check just goes unmeasured
            // a skipped guard the daemon gave no answer for passes, as its script would have (the skip file is the user's command)
            _ if !shadow[i] && e.check.as_deref().is_some_and(|c| skipped_check(&req_env, c)) => results[i] = Some(combine::HookResult::quiet(&e.id)),
            // a non-safety guard entry that gave no answer (a late or missing daemon reply, a spent budget) is let through, counted per
            // check and told once per session (guards.failOpenNonSafety); a safety guard (script.failure_mode_by_check) keeps failing closed
            _ if guard && fails_open(e) && (budget.exceeded() || (!table::runnable(&e.command) && !defers_to_blocking(&answers, e, &blocking_checks))) => {
                results[i] = Some(fail_open_result(e, &args.event, &p));
            }
            _ if budget.exceeded() => {
                // the event's budget has passed: start nothing further (a guard event fails closed, as for a hook that cannot run)
                if guard {
                    let why = defaults::render("hooks.msg_budget", &[("id", &e.id)]);
                    return finish_then_fail(&args.event, parsed.as_ref(), started, results.clone(), &shadow, !answers.is_empty(), &why);
                }
                tele.mark(&e.id, plan::Outcome::SkippedBudget);
            }
            // a guard entry whose check gave no answer and that has no hook to fall back to fails closed
            _ if guard && !table::runnable(&e.command) && !fails_open(e) => {
                // the hooks already started are finished first: one that ran and blocked still decides, as below
                let (slots, running): (Vec<usize>, Vec<node::Running>) = started.into_iter().unzip();
                let mut done = results.clone();
                for (i, f) in slots.iter().zip(node::finish(running)) {
                    if f.fate == node::Fate::Ran && !shadow[*i] {
                        done[*i] = Some(f.result);
                    }
                }
                if let Some(o) = genuine_block(done) {
                    return o;
                }
                return closed(&args.event, parsed.as_ref(), &no_command(&e.id));
            }
            // a check whose answer needs a model call of seconds (the daemon explicitly deferred it: its deadline cannot wait; no answer at all
            // means the daemon was down or unusable and every entry runs its Node hook): this process runs it
            // below, once the other hooks are running beside it; the Node hook only if it still defers
            Some((_, Answer::Defer)) if parsed.is_some() && e.check.as_deref().is_some_and(|c| blocking_checks.contains(&c)) => blocking.push(i),
            _ if shadow[i] => {} // measured only: nothing decides in its place
            _ => results[i] = Some(resolve_unanswered(e, &args.event)),
        }
    }
    if !blocking.is_empty() {
        crate::judge::allow_blocking_calls(); // this is the one-shot dispatcher process, under the hook's own timeout, never the daemon
        for i in blocking {
            let e = &entries[i];
            match parsed.as_ref().map(|p| native::run_entry(e, &meta, p)) {
                Some(Answer::Decided(r, _)) if shadow[i] => shadow_results[i] = Some(r),
                Some(Answer::Decided(r, _)) => results[i] = Some(r),
                _ if shadow[i] => {}
                _ => results[i] = Some(resolve_unanswered(e, &args.event)),
            }
        }
    }
    let (slots, running): (Vec<usize>, Vec<node::Running>) = started.into_iter().unzip();
    let finished = node::finish(running);
    if guard {
        // a hook that could not run says nothing, and on a guard event nothing must not read as an allow (a timeout is
        // the host's own discard, so it stays one; it is logged by `node`). A hook that DID finish and block still
        // decides: its block is handed back verbatim, and the fail-closed counter is not touched.
        // a hook that started and then failed outranks one that never started (a Died always fails closed)
        if let Some(bad) = finished
            .iter()
            .filter(|f| {
                matches!(f.fate, node::Fate::Spawn | node::Fate::Died | node::Fate::Incomplete)
                    || (f.fate == node::Fate::Ran && node::module_resolution_error(&f.result))
            })
            .min_by_key(|f| f.fate == node::Fate::Spawn)
        {
            let mut done: Vec<Option<combine::HookResult>> = results.clone();
            for (i, f) in slots.iter().zip(&finished) {
                if f.fate == node::Fate::Ran && !shadow[*i] {
                    done[*i] = Some(f.result.clone());
                }
            }
            if let Some(o) = genuine_block(done) {
                return o;
            }
            if node::module_resolution_error(&bad.result) {
                return closed(&args.event, parsed.as_ref(), &no_command(&bad.result.id));
            }
            // the hook could not be started (it is no longer launched at all, or the OS refused): while nothing else ran or answered,
            // the infra failure mode answers (review P1-1)
            let nothing_ran = finished.iter().all(|f| f.fate == node::Fate::Spawn) && answers.is_empty();
            if bad.fate == node::Fate::Spawn && nothing_ran {
                return infra_answer(&args.event, &defaults::render("dispatch.msg_why_spawn", &[("id", &bad.result.id)]));
            }
            // Fate::Died (a hook killed by a signal) still fails closed, by design (D74)
            let key = match bad.fate {
                node::Fate::Spawn => "dispatch.msg_why_spawn",
                node::Fate::Died => "dispatch.msg_why_died",
                _ => "dispatch.msg_why_incomplete",
            };
            return closed(&args.event, parsed.as_ref(), &defaults::render(key, &[("id", &bad.result.id)]));
        }
    }
    for (i, f) in slots.into_iter().zip(finished) {
        if shadow[i] {
            shadow_results[i] = Some(f.result);
        } else {
            results[i] = Some(f.result);
        }
    }
    // a shadowed check is compared with the Node hook of the same id that decided; nothing shadowed is combined
    for (i, e) in entries.iter().enumerate().filter(|(i, _)| sibling[*i]) {
        let node_result = entries.iter().enumerate().find(|(j, r)| *j != i && !shadow[*j] && r.id == e.id).and_then(|(j, _)| results[j].as_ref());
        if let (Some(a), Some(b)) = (shadow_results[i].as_ref(), node_result) {
            let agree = a.code == b.code && a.out == b.out;
            let (engine, node) = (a.code.map_or(-1, i64::from), b.code.map_or(-1, i64::from));
            health::log_event(
                "dispatch_shadow",
                &args.event,
                &defaults::render("hooks.msg_shadow_event", &[("id", &e.id), ("agree", &agree), ("engine", &engine), ("node", &node)]),
            );
        }
    }
    crate::nodeback::shadow::note(&entries, &results, &shadow); // what the engine decided per check (a no-op unless the shadow follows this call)
    let mut results: Vec<combine::HookResult> = results.into_iter().flatten().collect();
    // #516: the ladder reads the advisories before the token cuts below blank the repeated ones; its block is added after them
    if parsed.is_some() {
        crate::agents::note_task_list(&req_env, &p); // the named task list the session writes (GH #958): the tracker reads it back
    }
    let ladder_block = parsed.as_ref().and_then(|_| ladder::apply(&args.event, &p, &req_env, &results));
    if parsed.is_some() {
        inject::apply(&args.event, &p, &req_env, &mut results); // token cuts: pass on only what the model does not already hold
    }
    if parsed.is_some() {
        digest::apply(&args.event, &req_env, &mut results); // several advisories of one prompt become one short digest
    }
    shrink::apply(&args.event, &req_env, &mut results); // per-hook inline caps: a long context becomes a summary line and a file
    ctxkeep::apply(&args.event, &req_env, &mut results); // context.injectGateNoSpill: over the event budget the lowest-priority contexts are dropped, never filed
    if let Some(pl) = parsed.as_ref() {
        stopchan::apply(&args.host, &args.event, pl, &req_env, &mut results); // GH #540: the Stop note's channel (stateless bounds)
    }
    results.extend(ladder_block);
    stoploop::reset(&args.event, parsed.as_ref()); // every hook ran: a run of fail-closed blocks is over
    let keep_advisories = defaults::list("dispatch.stop_events").iter().any(|e| *e == args.event);
    if !guard {
        spill::order_by_priority(&mut results); // #311: blocks and decisions are never reordered below advisories; context is highest priority first
    }
    let fold = keep_advisories && ladder::enabled(&req_env); // #516: a Stop block also carries the other hooks' advisories, only with the ladder on
    match combine::combine_with(&results, keep_advisories, fold) {
        combine::Combined::Answer(mut o) => {
            o.err = format!("{}{}", pre_err, o.err);
            // Only a plain answer can be handed back: an exit code, a block or a decision cannot be re-run by a wrapper
            // that does not exist yet, and exit 75 would lose it. A guard event therefore never gets 75 (its decisions
            // are delivered, the host spills the over-cap context itself).
            // a guard event with a block is delivered one hook after another (below); any other event keeps its block fields and only
            // the context is trimmed (#311: a block next to an over-cap context used to leave the whole spill to the host)
            let plain = o.code == 0 && (!guard || !results.iter().any(|r| r.code.is_some() && combine::json_blocks(&r.out)));
            let Some((len, cap)) = over_cap(args, &results, &o.out).filter(|_| plain) else { return o };
            crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
            health::log_event("dispatch_context_over_cap", &args.event, &defaults::render("dispatch.msg_context_over_cap", &[("len", &len), ("cap", &cap)]));
            if guard {
                return combine::sequential(&results, &args.event);
            }
            if defaults::num("dispatch.spill_over_cap") == 1
                && !ctxkeep::covers(&args.event, &req_env)
                && let Some(s) = spill::apply(&args.event, &results, &o.out, cap)
            {
                o.out = s.out;
                return o;
            }
            o // nothing runs the hooks separately: the host spills the over-cap context itself
        }
        combine::Combined::Conflict { ids, why } => {
            crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
            health::log_event("dispatch_conflict", &args.event, &defaults::render("dispatch.msg_conflict", &[("ids", &ids.join(",")), ("why", &why)]));
            let mut o = combine::sequential(&results, &args.event);
            o.err = format!("{}{}", pre_err, o.err);
            o
        }
    }
}

/// Tell the wrapper (`AH_ENGINE_DONE_FILE`) that the event was dispatched and the exit code that follows is the answer, not an
/// engine failure: a hook's own non-zero exit (1, 3, ...) passes through, and must not be answered by running the hooks again.
fn mark_done() {
    if let Some(p) = defaults::env_var("done_file").filter(|p| !p.is_empty()) {
        crate::discard::logged("done_file_write", std::fs::write(p, b""));
    }
}

/// `ah-engine hook --event ...`: read stdin, dispatch, print, exit with the combined code. Never panics out, and never
/// turns a failure into an allow for a guard event: a usage error there, an unreadable payload and a panic hand the event
/// to the Node hooks ([`infra_answer`], `on_panic`).
pub fn hook_main(args: &[String]) -> i32 {
    let event = flag(args, "--event").unwrap_or_default();
    let guard = guarded(&event);
    let res = std::panic::catch_unwind(|| {
        sweep_stale_spool();
        spill::sweep();
        let mut a = match parse_args(args) {
            Ok(a) => a,
            Err(e) if guard => {
                // a usage error is a wiring fault, not a verdict: the wrapper's Node hooks decide (review finding 16)
                let o = infra_answer(&event, &e.to_string());
                crate::discard::harmless(std::io::stderr().write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
                return o.code;
            }
            Err(e) => {
                crate::discard::harmless(writeln!(std::io::stderr(), "{e}")); // keep: a closed pipe leaves nobody to tell
                return 64; // a usage error: the host reports it as a non-blocking hook error
            }
        };
        // D87: an event the table has no entry for (a thin trigger only) has nothing to run and nothing to guard, whatever its
        // payload looks like, even invalid UTF-8 or over the cap: answer the neutral no-op after letting the host finish writing
        // A missing or malformed row is a neutral no-op only when the wrapper's own list agrees; otherwise the Node hooks decide
        // (a lost row must never turn into an allow where the wrapper would run hooks).
        if let Some(o) = cold_start_kick(&a) {
            crate::discard::harmless(std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink())); // keep: a closed pipe leaves nobody to tell
            mark_done();
            return o.code;
        }
        if let Some(o) = unlisted(&a.host, &a.event) {
            crate::discard::harmless(std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink())); // keep: a closed pipe leaves nobody to tell
            crate::discard::harmless(std::io::stderr().write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
            if o.code == 0 {
                mark_done();
            }
            return o.code;
        }
        let max = defaults::num("client.max_stdin");
        let payload = match PayloadInput::read_stdin(max) {
            Ok(p) => p,
            Err(e) => {
                // stdin could not be read, or an over-cap payload could not be spooled (a full disk, EMFILE): the wrapper
                // holds the payload and runs the Node hooks; never a block, and never a silent skip of a non-guard event
                // (review finding 3)
                let why = defaults::render("msg.dispatch_stdin_spool", &[("err", &e)]);
                health::log_event_or_stderr("dispatch_spool_unavailable", &event, &why);
                let o = infra_answer(&event, &why);
                crate::discard::harmless(std::io::stderr().write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
                return o.code;
            }
        };
        let over_cap = payload.over_cap();
        let raw_bytes = payload.bytes_for_engine(max);
        let utf8 = std::str::from_utf8(raw_bytes);
        if guard && !over_cap && utf8.is_err() {
            let lossy_stop = stoploop::is_stop_event(&a.event).then(|| serde_json::from_str::<Value>(&String::from_utf8_lossy(raw_bytes)).ok()).flatten();
            let o = closed(&a.event, lossy_stop.as_ref(), defaults::text("msg.dispatch_stdin_utf8"));
            crate::discard::harmless(std::io::stderr().write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
            return o.code;
        }
        if over_cap {
            health::log_event("dispatch_stdin_spooled", &a.event, &defaults::render("dispatch.msg_stdin_over_cap", &[("max", &max)]));
        }
        if over_cap
            && a.tool.is_none()
            && guarded(&a.event)
            && defaults::raw("dispatch.matcher_field").get(&a.event).and_then(|v| v.as_str()) == Some("tool_name")
            && let Some(tool) = payload.structural_tool_name()
        {
            a.tool = Some(tool);
        }
        // Non-guard events cannot block; keep matching Node's replacement-character decode there.
        let raw = String::from_utf8_lossy(raw_bytes).to_string();
        let followed = crate::nodeback::shadow::begin(&a);
        let o = crate::failopen::with_notice(&raw, &a.host, &a.event, run_inner(&raw, &a, payload.file.as_ref(), !over_cap && utf8.is_ok()));
        crate::telemetry::emit::flush(); // the health notice's Stop-channel count (GH #540) is queued after the dispatch's own flush
        crate::discard::harmless(std::io::stderr().write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
        let mut so = std::io::stdout();
        crate::discard::harmless(so.write_all(o.out.as_bytes())); // keep: a closed pipe leaves nobody to tell
        crate::discard::harmless(so.flush()); // keep: a closed pipe leaves nobody to tell
        mark_done();
        // Last step: until here the wrapper finds the wait marker (the answer is still being delivered) and from here the done mark
        // (launcher RCA: releasing it when `run_core` returned left a window with neither, in which a finished answer was killed).
        crate::client::release_wait_marker();
        crate::nodeback::shadow::finish(followed, &raw, &o); // after the answer is out: the Node shadow can no longer touch it
        o.code
    });
    res.unwrap_or_else(|_| {
        crate::client::release_wait_marker(); // a panic after the daemon was asked must not leave the marker behind
        let o = on_panic(&event, guard);
        crate::discard::harmless(std::io::stderr().write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
        o.code
    })
}

/// The answer after a panic in [`hook_main`]: the engine cannot say what the hooks decide, so a guard event follows the `panic` failure
/// mode (every read guarded: the panic may have come from the defaults). `open` by default, so a bug of the engine's own never locks
/// the user out of tools; never a silent allow (a loud stderr line, counted).
fn on_panic(event: &str, guard: bool) -> Outcome {
    if !guard {
        return Outcome { out: String::new(), code: 0, err: String::new() };
    }
    if let Ok(Some(o)) = std::panic::catch_unwind(|| no_node_answer(event, None, "panic", defaults::text("dispatch.msg_panic"))) {
        return o;
    }
    let code = std::panic::catch_unwind(|| defaults::num("dispatch.defer_exit") as i32).unwrap_or(crate::bootstrap::UNAVAILABLE_EXIT);
    Outcome { out: String::new(), code, err: String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D76: the hold reader's home lookup reads the request's environment, never the process's; an incomplete one holds.
    #[test]
    fn capacity_decide_reads_the_request_home_not_the_process_home() {
        let tmp = crate::testtmp::path(format!("ah-d76-home-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&tmp)); // keep: this test's own scratch dir, named by pid
        let (with_script, without) = (tmp.join("a"), tmp.join("b"));
        std::fs::create_dir_all(&with_script).unwrap();
        std::fs::create_dir_all(&without).unwrap();
        std::fs::write(with_script.join("risky.sh"), "git push origin main\n").unwrap();
        let call = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "bash ~/risky.sh"}});
        let at = |dir: &std::path::Path| capacity_decide_in(&call, &crate::reqenv::RequestEnv::from_pairs([("HOME", dir.to_string_lossy().to_string())]));
        let held = at(&with_script);
        assert!(held.rule.is_some(), "the script under the REQUEST's home is read and held: {:?}", held.exempt);
        assert!(at(&without).rule != held.rule, "another request home has no such script, so the answer differs");
        let incomplete = capacity_decide_in(&call, &crate::reqenv::RequestEnv::incomplete());
        assert!(incomplete.rule.is_some(), "an incomplete request environment is held, never passed");
    }

    /// #882: a guard call no check could decide for lack of capacity is held only when it falls in a hold class
    /// (dispatch.capacity_hold): never-allowed actions in their usual spellings (a force push behind `git -C`/env prefixes/`+ref`,
    /// a merge through `gh -R` or `gh api` with an implicit POST, a gh text that could carry an AI credit, a money call, deleted
    /// rows) are held; reads and local changes pass.
    #[test]
    fn capacity_hold_catches_risky_spellings_and_passes_reads() {
        let class = |c: &str| capacity_decide(&serde_json::json!({"tool_name": "Bash", "tool_input": {"command": c}})).rule;
        for held in [
            "git push --force origin main",
            "git -C /x push -f",
            "GIT_DIR=x git push origin +main",
            "git push --force-with-lease",
            "gh -R o/r pr merge 1",
            "gh api repos/o/r/pulls/1/merge -f merge_method=merge",
            "gh api --method=PUT repos/o/r/pulls/1/merge",
            "gh pr create --title t --body x",
            "gh issue comment 1 -b x",
            "rm -v -rf build",
            "gsutil rm gs://b/o",
            "stripe refunds create --charge ch_1",
            "curl -X POST https://api.stripe.com/v1/refunds",
            "psql -c \"DELETE FROM users\"",
            "espefuse.py --port /dev/x burn_key K",
            "espefuse --port /dev/x write-protect-efuse X",
            "idf.py -p /dev/x efuse-burn-key K",
            // #901: command position in its usual spellings
            "cd x && git push -f",
            "bash -c \"git push -f\"",
            "sh -lc 'git push origin +main'",
            "sudo rm -rf /x",
            "timeout 30 git push",
            "(git push)",
            "echo ok; git push",
            "git status\ngit push",
            "/usr/bin/git push --force",
            "env A=1 B=2 git push",
            "taskpolicy -c utility nice -n 19 git push",
            "find . -name x | xargs rm -rf",
            "npx firebase deploy --only functions",
            "python3 -m espefuse burn_key K",
            "git --git-dir=.git push",
            "git branch -D feature",
            "if git push -f origin main; then :; fi",
            "while ! git push; do sleep 1; done",
            "until git push; do sleep 1; done",
            "GIT_SSH_COMMAND=\"ssh -i k\" git push -f",
            "git -C \"/a b\" push -f",
            "ssh host 'git push -f'",
            "ssh -p 22 host git push --force",
        ] {
            assert!(class(held).is_some(), "held: {held}");
        }
        for pass in [
            "git status --porcelain",
            "git log --oneline",
            "gh pr view 1",
            "gh pr checks 1",
            "gh api repos/o/r/pulls",
            "rm a.txt",
            "espefuse summary",
            "cargo build",
            "ls -rf",
            // #901: a read that merely names the trigger words passes
            "grep -rn \"git push\" .",
            "rg 'rm -rf' src",
            "echo \"git push --force\"",
            "git log --grep push",
            "git log --oneline -- push.rs",
            "grep -n \"firebase deploy\" README.md",
            "rg 'npm publish' docs",
        ] {
            assert_eq!(class(pass), None, "passes: {pass}");
        }
        let write = serde_json::json!({"tool_name": "Read", "tool_input": {"file_path": "/x"}});
        assert_eq!(capacity_decide(&write).rule, None, "a tool outside dispatch.capacity_hold.tools passes");
    }

    /// #901/#904: the shared corpus (tests/fixtures/capacity_hold_corpus.txt, also run through the ah-hook launcher): every spelling
    /// the security review of #904 found an allowed-prefix anchor let through, and every edge of the read exemption, is held; a
    /// plain read that only names the words passes. A held case that passes is a fail-open.
    #[test]
    fn capacity_hold_corpus_holds_every_risky_spelling_and_passes_plain_reads() {
        let class = |c: &str| capacity_decide(&serde_json::json!({"tool_name": "Bash", "tool_input": {"command": c}})).rule;
        let (mut held, mut passed, mut wrong) = (0, 0, Vec::<String>::new());
        let fix = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/capacity_scripts");
        for line in include_str!("../../tests/fixtures/capacity_hold_corpus.txt").lines() {
            let (want, cmd) = match line.split_once(' ') {
                Some(("H", c)) => (true, c.replace("\\n", "\n").replace("{fix}", fix)),
                Some(("P" | "R", c)) => (false, c.replace("\\n", "\n").replace("{fix}", fix)),
                _ => continue,
            };
            if class(&cmd).is_some() != want {
                wrong.push(format!("{}: {cmd:?} (rule {:?})", if want { "must be held" } else { "must pass" }, class(&cmd)));
            }
            if want { held += 1 } else { passed += 1 }
        }
        assert!(wrong.is_empty(), "{} of the corpus cases are wrong:\n{}", wrong.len(), wrong.join("\n"));
        assert!(held >= 288 && passed >= 149, "corpus read: {held} held, {passed} pass");
    }

    /// #928: the exemptions that kept a false hold away are counted (wrapper_opt, local_tool, trusted_script) and the commands pass.
    #[test]
    fn capacity_hold_counts_the_false_hold_exemptions() {
        let d = |c: &str, cwd: Option<&str>| {
            let mut p = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": c}});
            if let Some(w) = cwd {
                p["cwd"] = w.into();
            }
            capacity_decide(&p)
        };
        let sudo = d("sudo -u deploy ls /var/log", None);
        assert_eq!((sudo.rule, sudo.exempt), (None, vec!["wrapper_opt"]));
        let fix = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/capacity_scripts");
        let local = d("tool --ci", Some(fix));
        assert_eq!((local.rule, local.exempt), (None, vec!["local_tool"]));
        // outside the repo's tool directories the same name is an unknown command: #969 holds it only when the command names
        // something risky (unknown.risky_only)
        assert_eq!(d("tool --ci", Some("/")).rule, None);
        assert_eq!(d("tool --ci push", Some("/")).rule.as_deref(), Some("unknown-command"));
        // the cleanup of a variable is never exempt, whatever made it (the own-temp exemption is gone)
        let own = d(r#"t=$(mktemp -d); rm -rf "$t""#, None);
        assert_eq!((own.rule.as_deref(), own.exempt), (Some("recursive-delete"), Vec::<&str>::new()));
    }

    /// #928 (#929 rework): a script on `script.trusted` (repo-relative path glob + sha256 of its content) is not matched; the same bytes
    /// at another path, or any edit of it, are checked like any other script. The seeded entries are the repo's own test scripts.
    #[test]
    fn capacity_hold_trusts_a_script_by_path_and_content_hash_only() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let real = std::fs::read(repo.join("ah-engine/test.sh")).unwrap();
        let d = |c: &str, cwd: &std::path::Path| {
            capacity_decide(&serde_json::json!({"tool_name": "Bash", "tool_input": {"command": c}, "cwd": cwd.to_str().unwrap()}))
        };
        // the unchanged file, from the checkout and from a copy at the same relative path in another repo
        let at = d("bash ah-engine/test.sh", repo);
        assert_eq!((at.rule, at.exempt), (None, vec!["trusted_script"]), "the seeded test script is trusted at its current hash");
        let tmp = crate::testtmp::path(format!("ah-928-trust-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&tmp)); // keep: this test's own scratch dir, named by pid
        std::fs::create_dir_all(tmp.join("ah-engine")).unwrap();
        std::fs::create_dir_all(tmp.join("other")).unwrap();
        std::fs::write(tmp.join(".git"), "gitdir: x").unwrap();
        std::fs::write(tmp.join("ah-engine/test.sh"), &real).unwrap();
        std::fs::write(tmp.join("other/test.sh"), &real).unwrap();
        let copy = d("bash ah-engine/test.sh", &tmp);
        assert_eq!((copy.rule, copy.exempt), (None, vec!["trusted_script"]), "path and hash decide, not the checkout");
        // the same bytes at a path no entry names are checked like any other script
        let other = capacity_decide(&serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "bash other/test.sh"}, "cwd": tmp.to_str().unwrap()}));
        assert!(other.exempt.is_empty(), "no entry names other/test.sh: {:?}", other.exempt);
        // a modified copy is checked normally: what it adds is matched
        let mut edited = real.clone();
        edited.extend_from_slice(b"\ngit push origin main\n");
        std::fs::write(tmp.join("ah-engine/test.sh"), &edited).unwrap();
        let bad = d("bash ah-engine/test.sh", &tmp);
        assert_eq!(bad.rule.as_deref(), Some("script:git-push"), "an edit changes the hash: {:?}", bad.exempt);
        assert!(bad.exempt.is_empty());
        // the command text itself is still matched around a trusted script
        assert_eq!(d("bash ah-engine/test.sh; git push", repo).rule.as_deref(), Some("git-push"));
        std::fs::remove_dir_all(&tmp).unwrap(); // keep: this test's own scratch dir
    }

    /// #920: the gaps #918 left: a script run by path is read (and held only for what it does), an interpreter one-liner's code is matched,
    /// a gh alias and a shell alias or function are held, each counted by its class (`via`); a script too big to read is held only
    /// when the command looks risky, and plain reads and local work pass.
    #[test]
    fn capacity_hold_reads_scripts_inline_code_and_unknown_names_and_counts_the_class() {
        let dir = crate::testtmp::path(format!("ah-920-hold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cap = defaults::raw("dispatch.capacity_hold").get("script").and_then(|s| s.get("max_bytes")).and_then(|v| v.as_integer()).unwrap() as usize;
        std::fs::write(dir.join("push.sh"), "#!/bin/sh\ngit push origin main\n").unwrap();
        std::fs::write(dir.join("ok.sh"), "#!/bin/sh\n# git push later\nls\n").unwrap();
        std::fs::write(dir.join("deploy-all.sh"), "x\0".repeat(cap)).unwrap();
        std::fs::write(dir.join("build.sh"), "x\0".repeat(cap)).unwrap();
        std::fs::write(dir.join("large.sh"), format!("{}git push\n", "#\n".repeat(cap / 2 + 1))).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/lib.sh"), "git push origin HEAD\n").unwrap();
        std::fs::write(dir.join("run.sh"), ". ./sub/lib.sh\n").unwrap();
        std::fs::write(dir.join("sub/run2.sh"), "sh lib.sh\n").unwrap();
        let cwd = dir.to_str().unwrap();
        let decide = |c: &str| capacity_decide(&serde_json::json!({"tool_name": "Bash", "cwd": cwd, "tool_input": {"command": c}}));
        let got = |c: &str| {
            let d = decide(c);
            (d.rule, d.via)
        };
        let want = |rule: &str, via: &'static str| (Some(rule.to_string()), Some(via));
        assert_eq!(got("bash push.sh"), want("script:git-push", "script_read"), "a relative script is read from the payload's cwd");
        assert_eq!(got("./push.sh --now"), want("script:git-push", "script_read"));
        assert_eq!(got("bash deploy-all.sh"), want("script-unread", "script_unread"), "binary and risky-looking");
        assert_eq!(got("bash build.sh"), (None, None), "binary and nothing risky about it");
        assert_eq!(got("bash large.sh"), want("script:git-push", "script_read"), "over the read cap, within the scan cap: matched as written");
        assert_eq!(got("bash run.sh"), want("script:git-push", "script_read"), "a script another one sources");
        assert_eq!(got("cd sub && sh run2.sh"), want("script:git-push", "script_read"), "read from the cd target, and what it runs from there");
        assert_eq!(got("/bin/sh run.sh"), want("script:git-push", "script_read"), "an interpreter named by its path");
        assert_eq!(got("bash ok.sh"), (None, None), "a comment is no command");
        assert_eq!(got("bash missing.sh"), (None, None));
        assert_eq!(got("cat push.sh"), (None, None), "a plain read of a script");
        assert_eq!(got("python3 -c \"import shutil; shutil.rmtree(p)\""), want("inline-delete-api", "inline_code"));
        assert_eq!(got("node -e \"require('child_process').execSync('gi'+'t push')\""), want("inline-exec-dynamic", "inline_code"));
        assert_eq!(got("python3 -c \"print(1)\""), (None, None));
        assert_eq!(got("gh co 12"), want("gh-unknown-subcommand", "gh_unknown"));
        assert_eq!(got("zzalias920 push"), want("unknown-command", "unknown_command"));
        assert_eq!(got("zzalias920 --list"), (None, None), "#969: an unknown name that names nothing risky passes");
        // #969: an engine call the exemption can not pass (here a redirection into a file outside /tmp; #971: /dev/null passes) is
        // held as engine-unlisted, never as an unread script; #971 review: a write into a config file is held as config-write
        let e = decide("~/.anti-hall/ah-engine/bin/ah-engine mesh send --to a --message \"deploy now\" > ./out.json");
        assert_eq!(e.rule.as_deref(), Some("engine-unlisted"));
        let e = decide("~/.anti-hall/ah-engine/bin/ah-engine mesh send --to a --message \"deploy now\" > ~/.claude/settings.json");
        assert_eq!(e.rule.as_deref(), Some("config-write"));
        assert_eq!(decide("~/.anti-hall/ah-engine/bin/ah-engine mesh send --to a --message \"deploy now\" > /dev/null").rule, None);
        // a script whose whole body the parsed read exemption passes (a local engine verb, a plain read) is no engine-unlisted call
        std::fs::write(dir.join("eng.sh"), "ah-engine status\nls\n").unwrap();
        assert_eq!(got("bash eng.sh"), (None, None));
        // #969 review: a script's engine call off the local list is held as engine-unlisted, as the same call at the top level is
        std::fs::write(dir.join("engw.sh"), "ah-engine agents stop x\n").unwrap();
        assert_eq!(got("bash engw.sh"), want("script:engine-unlisted", "script_read"));
        std::fs::write(dir.join("engw2.sh"), "ls\nenv -S 'ah-engine config set daemon.nice 0'\n").unwrap();
        assert_eq!(got("bash engw2.sh"), want("script:engine-unlisted", "script_read"), "through a split option too");
        assert_eq!(got("ls -la && cd /tmp"), (None, None));
        assert_eq!(got("git push -f").1, None, "an ordinary rule is no extra class");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// #901/#904: the read exemption fails closed: an empty or uncompilable `read_only`, or an uncompilable `read_only_unless`,
    /// exempts nothing, so a read that names the words is held by the rules again.
    #[test]
    fn a_broken_read_exemption_exempts_nothing() {
        let shipped = defaults::raw("dispatch.capacity_hold");
        let read = "grep -rn \"git push\" .";
        assert!(capacity_read_only(shipped, read));
        let ro = shipped.get("read_only").copied().unwrap();
        let with = |pairs: Vec<(&'static str, defaults::V)>| defaults::V::Table(Box::leak(pairs.into_boxed_slice()));
        assert!(
            !capacity_read_only(&with(vec![("read_only", ro), ("read_only_unless", defaults::V::Str("("))]), read),
            "an uncompilable read_only_unless exempts nothing"
        );
        assert!(!capacity_read_only(&with(vec![("read_only", defaults::V::Str("("))]), read), "an uncompilable read_only exempts nothing");
        assert!(!capacity_read_only(&with(vec![("read_only", defaults::V::Str(""))]), read), "an empty read_only exempts nothing");
        assert!(capacity_read_only(&with(vec![("read_only", ro)]), read), "no read_only_unless: the read passes");
    }

    /// #907: the rule each bypass is held under, and what the normalisation changes: a gh text value is data (the command words are not),
    /// a quoted separator hides nothing, an alias is held without reading git config, and the switch `normalise` 0 restores raw matching.
    #[test]
    fn capacity_hold_reads_the_command_the_way_the_shell_does() {
        let decide = |c: &str| capacity_decide(&serde_json::json!({"tool_name": "Bash", "tool_input": {"command": c}}));
        let rule = |c: &str| decide(c).rule;
        // in-word quoting and a quoted separator: held by the rule they always meant, found only through the normalised text
        for (cmd, want, via_norm) in [
            ("g\"it\" pu\"sh\" -f", "git-push", true),
            ("git -C \"a;b\" push -f", "git-push", true),
            ("git pf", "git-unknown-subcommand", true),
            ("git -C /r -c a=b pf", "git-unknown-subcommand", true),
            ("r\\m -rf /x", "recursive-delete", true),
        ] {
            let d = decide(cmd);
            assert_eq!(d.rule.as_deref(), Some(want), "{cmd:?}");
            assert_eq!(d.normalised, via_norm, "{cmd:?}: counted as found by the normalised text only");
        }
        // 0.3.31 (owner's live edit): pipe-to-interpreter and interpreter-heredoc are removed, so these pass
        for cmd in ["cat f | python3 -", "cat f | node", "python3 <<'EOF'\nx\nEOF"] {
            assert_eq!(rule(cmd), None, "{cmd:?}");
        }
        // a gh text value is data; the command words still decide
        assert_eq!(rule("gh issue create --title t --body \"x; git push -f\"").as_deref(), Some("gh-remote-change"));
        assert_eq!(rule("gh pr merge 1 --body \"x\"").as_deref(), Some("gh-remote-change"));
        assert!(decide("gh pr view 1 --json title --jq .title").rule.is_none());
        // a value that runs something is not data
        assert!(rule("gh pr view 1 --title \"$(git push -f)\"").is_some());
        // reads and known subcommands pass
        for c in ["git status", "git -C \"a;b\" log", "echo \"a; git push\"", "cat f | python3 script.py", "cat f | python3 -c 'print(1)'"] {
            assert_eq!(rule(c), None, "{c:?}");
        }
    }

    /// #907: `normalise` 0 turns the shell-word reading off (raw matching, as before): the in-word spelling passes again.
    #[test]
    fn normalise_zero_restores_raw_matching() {
        let shipped = defaults::raw("dispatch.capacity_hold");
        let off = defaults::V::Table(Box::leak(
            shipped
                .as_table()
                .unwrap()
                .iter()
                .map(|(k, v)| (*k, if *k == "normalise" { defaults::V::Int(0) } else { *v }))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        ));
        assert!(capacity_norm_cfg(&off).is_none());
        assert!(capacity_norm_cfg(shipped).is_some());
    }

    /// The two copies of the shell-word module (the engine's and the launcher's) are one file up to the test module (the engine's
    /// tests take scratch dirs from `testtmp`, which the launcher does not have).
    #[test]
    fn the_launcher_carries_the_same_shellwords_module() {
        let code = |s: &'static str| s.split("\n#[cfg(test)]\n").next().unwrap_or(s);
        assert_eq!(code(include_str!("shellwords.rs")), code(include_str!("../../../ah-launcher/src/shellwords.rs")));
    }

    /// #901: a hold rule that does not compile is skipped, which fails open silently. Every shipped rule and both read-exemption keys
    /// compile both in the engine (Unicode) and in the ah-hook launcher (ASCII on bytes).
    #[test]
    fn every_capacity_hold_rule_compiles_in_the_engine_and_the_launcher() {
        let cfg = defaults::raw("dispatch.capacity_hold");
        let rules = cfg.get("rules").and_then(|v| v.as_table()).unwrap();
        assert!(!rules.is_empty());
        let keys = ["read_only", "read_only_unless"].map(|k| (k, *cfg.get(k).unwrap_or_else(|| panic!("{k} is shipped"))));
        for (name, pat) in rules.iter().copied().chain(keys) {
            let pat = pat.as_str().unwrap();
            regex::RegexBuilder::new(pat).case_insensitive(true).build().unwrap_or_else(|e| panic!("{name}: {e}"));
            regex::bytes::RegexBuilder::new(pat).unicode(false).case_insensitive(true).build().unwrap_or_else(|e| panic!("{name} (ascii): {e}"));
        }
    }

    /// The over-cap tool-name scan (a payload past the stdin cap is spooled and its top-level `tool_name` found structurally, so the
    /// right entries are selected): only the top-level key counts, wherever it sits, whatever text elsewhere looks like one.
    fn scanned(json: &str) -> Result<Option<String>, ()> {
        scan_tool_name(&mut json.as_bytes())
    }

    /// Standing guarantee: no production deferral reaches `start_node`. Every shipped row has a built-in check (so only a
    /// user-configured row can reach it), and an entry whose check gave no answer is resolved by the check's failure policy into
    /// a decision (never "a hook that could not run", which fails a guard event closed), on every host, event and registered check.
    #[test]
    fn no_shipped_entry_can_defer_to_a_node_hook_that_is_not_launched() {
        let mut rows = 0;
        for host in table::hosts() {
            for event in table::events(host) {
                for e in table::entries(host, event) {
                    rows += 1;
                    let check = e.check.as_deref().unwrap_or_else(|| panic!("{host}/{event}/{}: a shipped row without a built-in check", e.id));
                    assert!(crate::checks::get(check).is_some(), "{host}/{event}/{}: unknown check {check}", e.id);
                    crate::script::set_call(&Value::Null);
                    let r = resolve_unanswered(&e, event);
                    assert_eq!(r.id, e.id);
                    let closed = crate::script::failure_mode(check) == defaults::text("script.failure_mode_closed");
                    let guard = defaults::list("dispatch.guard_events").contains(&event);
                    assert_eq!(r.code, Some(if closed && guard { 2 } else { 0 }), "{host}/{event}/{}: an unanswered check is a decision", e.id);
                }
            }
        }
        assert!(rows > 50, "the shipped table was not read ({rows} rows)");
    }

    #[test]
    fn an_unanswered_stop_guard_and_session_start_role_allow_instead_of_failing_the_event_closed() {
        for (host, event, check) in [("claude", "Stop", "devswarm-parent-gate"), ("claude", "SessionStart", "devswarm-child-role")] {
            let e = table::entries(host, event).into_iter().find(|e| e.check.as_deref() == Some(check)).unwrap_or_else(|| panic!("{check} on {event}"));
            let r = resolve_unanswered(&e, event);
            assert_eq!(r.code, Some(0), "{check}");
            assert!(!r.err.contains("BLOCKED"), "{check}: {}", r.err);
        }
    }

    #[test]
    fn the_scan_finds_the_top_level_tool_name_and_ignores_decoys() {
        let pad = "x".repeat(70_000);
        let decoys = [
            format!(r#"{{"session_id":"e","tool_name":"Bash","tool_input":{{"command":"true","tool_name":"Agent"}},"padding":"{pad}"}}"#),
            format!(r#"{{"tool_name":"Bash","tool_input":{{"command":"true","prompt":"literal \"tool_name\":\"Agent\" text"}},"padding":"{pad}"}}"#),
            format!(r#"{{"tool_name":"Bash","tool_input":{{"command":"printf '\\\"tool_name\\\":\\\"Agent\\\"'"}},"padding":"{pad}"}}"#),
            format!(r#"{{"tool_input":{{"command":"true","nested":{{"tool_name":"Agent"}}}},"padding":"{pad}","tool_name":"Bash"}}"#),
        ];
        for d in decoys {
            assert_eq!(scanned(&d), Ok(Some("Bash".to_string())), "{}", &d[..60]);
        }
    }

    #[test]
    fn a_scan_that_cannot_settle_on_one_tool_name_selects_nothing() {
        // two differing top-level keys and a non-string value leave the tool unknown, so every entry of the event is selected
        let duplicate = r#"{"tool_name":"Bash","padding":"x","tool_name":"Agent","tool_input":{"command":"true"}}"#;
        let non_string = r#"{"tool_name":123,"padding":"x","tool_input":{"command":"true"}}"#;
        for (what, payload) in [("duplicate differing", duplicate), ("non-string", non_string)] {
            assert!(!matches!(scanned(payload), Ok(Some(_))), "{what}: no tool name may be picked ({:?})", scanned(payload));
        }
    }

    #[test]
    fn a_panic_in_a_guard_event_follows_the_panic_failure_mode_and_never_locks_the_user_out() {
        // review P1 #2: a panic went to fail_closed (exit 2), locking the user out of tools on a bug of the engine's own
        let o = on_panic("PreToolUse", true);
        assert!(o.code == 0 && o.err.contains("UNGUARDED") && o.out.is_empty(), "a guard-event panic is open, loudly: {o:?}");
        assert_eq!(on_panic("Notification", false).code, 0, "a non-guard event stays the neutral no-op");
    }

    #[test]
    fn the_paths_answer_by_their_failure_mode() {
        let closed = no_node_answer("PreToolUse", None, "infra", "disk gone").expect("answered");
        assert_eq!(closed.code, 2, "{closed:?}");
        let open = no_node_answer("PreToolUse", None, "panic", "boom").expect("answered");
        assert!(open.code == 0 && open.err.contains("UNGUARDED") && open.out.is_empty(), "{open:?}");
        let skip = no_node_answer("SessionStart", None, "infra", "disk gone").expect("answered");
        assert!(skip.code == 0 && skip.err.contains("skipped") && skip.out.is_empty(), "{skip:?}");
        let o = finish_then_fail("PreToolUse", None, Vec::new(), vec![None], &[false], false, "slow");
        assert_eq!(o.code, 2, "a spent budget is closed by default: {o:?}");
    }

    #[test]
    fn a_hook_that_is_not_launched_ends_as_one_that_could_not_run() {
        let e = entry("a", "echo never");
        let r = node::unavailable(&e);
        assert!(!r.started());
        let f = node::finish(vec![r]);
        assert_eq!(f[0].fate, node::Fate::Spawn, "no child, no decision");
    }

    fn entry(id: &str, command: &str) -> table::Entry {
        table::Entry { id: id.into(), matcher: String::new(), command: command.into(), timeout_s: 10, check: None, when: None }
    }

    #[test]
    fn a_spent_budget_answers_by_its_failure_mode_only_while_nothing_has_run() {
        // review P1-1: what ran decides, or the event fails closed (never a second run of a hook's side effects)
        let none = vec![None, None];
        let shadow = [false, false];
        assert_eq!(finish_then_fail("PreToolUse", None, Vec::new(), none.clone(), &shadow, false, "slow").code, 2, "nothing ran yet: the budget mode answers");
        let o = finish_then_fail("PreToolUse", None, Vec::new(), none.clone(), &shadow, true, "slow");
        assert_eq!(o.code, 2, "a built-in check already answered: fail closed: {o:?}");
        let dir = crate::testtmp::path(format!("ah-p1-1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join("ran");
        let started = vec![(0, node::start(&entry("a", &format!("echo x >> '{}'", mark.display())), b"{}"))];
        let o = finish_then_fail("PreToolUse", None, started, none.clone(), &shadow, false, "slow");
        assert_eq!(o.code, 2, "a hook already ran: fail closed: {o:?}");
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "x\n", "the hook ran exactly once");
        let started = vec![(1, node::start(&entry("b", "echo says-no >&2; exit 2"), b"{}"))];
        let o = finish_then_fail("PreToolUse", None, started, none.clone(), &shadow, false, "slow");
        assert!(o.code == 2 && o.err.contains("says-no"), "a genuine block among the started hooks decides: {o:?}");
        let started = vec![(0, node::start(&entry("c", "a\0b"), b"{}"))];
        assert_eq!(
            finish_then_fail("PreToolUse", None, started, none, &shadow, false, "slow").code,
            2,
            "a spawn failure started nothing: the budget mode answers"
        );
        crate::discard::harmless(std::fs::remove_dir_all(&dir));
    }
}
