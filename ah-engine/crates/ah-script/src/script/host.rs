//! The host API a check script sees (D88): generic, read-only, compiled primitives only. Every rule, text, threshold and
//! decision stays in the plugin's files (the scripts and `engine/defaults`).
//!
//! The raw functions are installed as the global object `ahHost`; the friendly `ah` object scripts use is built from them
//! by the plugin's own `engine/logic/lib/00-core.js (00-ah)`, so even the API's shape is editable.
//!
//! | raw function | what it does |
//! |---|---|
//! | `cfg(key)` | a shipped defaults entry as JSON text (throws for an unknown key) |
//! | `commit()` | lift the call's time limit before the first change to shared state: an interrupt after it would repeat the change in the Node hook |
//! | `cfgGen()` | the defaults snapshot generation (a memo of `cfg` values is valid while it is unchanged) |
//! | `cfgNum(key)` | a numeric defaults entry with its env override and clamps applied |
//! | `settingBool(key)` | the effective value of the boolean setting described by defaults entry `key` (the request's settings chain) |
//! | `skipped(guard)` | whether an unexpired skip is recorded for `guard` |
//! | `isFile(path)` | whether `path` is a regular file |
//! | `readText(path, max)` | the first `min(max, script.read_max_bytes)` bytes of a file as text (lossy UTF-8), or `null` |
//! | `pathIsAbsolute`, `pathBasename`, `pathJoin`, `pathResolveAbs`, `pathRelative` | Node `path` (posix) functions |
//! | `reTest(src, flags, text)` | a linear-time regex test (`flags`: `i` ignore case, `m` multiline (`^`/`$` at line boundaries), `r` engine syntax; else JavaScript syntax) |
//! | `reFind(src, flags, text)` / `reFindAll` | match positions in UTF-16 units: `[start, end]` / `[s0, e0, s1, e1, ...]` |
//! | `env(name)` | a variable of the hook's own environment (the request's, never the daemon's), or `null` |
//! | `settingEnum(key)` / `settingNum(key)` / `settingNumStrict(key)` / `settingStr(key)` | the effective value of the enum / numeric (clamped to the entry's range; strict: a value below its minimum is dropped, as `settings.get` does) / string setting described by defaults entry `key` |
//! | `settingNumOverridden(key)` | whether the numeric setting came from a valid override, including an explicit value equal to its default |
//! | `fileSize(path)` | the size in bytes of a regular file, or `null` |
//! | `diskSpace(path)` | JSON `{free,total}` (bytes) of the volume `path` is on, read now, or `null`: see [`disk_space`] |
//! | `passwdHome()` | the user's home as the passwd database has it, or `null` |
//! | `useHome(path)` | make the absolute `path` the home directory of the rest of the call (settings, skips, scoped state), as a Node hook whose `os.homedir()` fell back to the passwd home sees it; `false` (nothing changed) for a relative path |
//! | `realpath(path)` | the canonical path (links resolved), or `null` when it does not exist |
//! | `pathResolve(base, p)` | Node `path.resolve(base, p)` (posix) |
//! | `writeAtomic(rel, text, leaveTemp?)` | the SCOPED write (`rel` is relative to the home directory, under the state directory; `leaveTemp`: a failed rename keeps the temporary file, as the Node writers do): see [`write_atomic`] |
//! | `appendFile(rel, text)` | the SCOPED append (same path rules as `writeAtomic`; one `O_APPEND` write): see [`append_file`] |
//! | `lstat(path)` | JSON `{kind,size,mtimeMs,mode}` of the path itself (links not followed), or `null`: see [`lstat`] |
//! | `realpathEx(path)` | JSON `{path}` or `{error}`: the canonical path, or why there is none: see [`realpath_ex`] |
//! | `uid()` / `fileSha256(path)` / `readHeadHex(path, n)` | the numeric user id; SHA-256 hex of a regular file; the first bytes of a regular file as hex |
//! | `fsBlocked(path)` | JSON `{place,waiting}` of the guarded place that keeps `path` from being read, or `null`: see [`fs_blocked`] |
//! | `readRangeHex(path, from, n)` | `n` bytes of a regular file from byte `from` as hex (fewer at its end): see [`read_range_hex`] |
//! | `rangeSha1Hex(path, from, n)` | SHA-1 hex of the lowercase-hex text of exactly `n` bytes from byte `from`, `null` when fewer exist: see [`range_sha1_hex`] |
//! | `isDir(path)` | whether `path` is a directory (links followed) |
//! | `readdir(path)` | sorted entry names of a directory, or `null` (not a directory, or over `script.readdir_max`) |
//! | `readlink(path)` | the target text of a symbolic link, or `null` |
//! | `lockAcquire(rel, group, waitMs?)` / `lockRelease(handle)` | the cross-process lock file (Node lock protocol) under the state directory: see [`lock_acquire`] |
//! | `flockAcquire(rel, group, waitMs?)` | a kernel `flock` on a file no Node peer locks (released with `lockRelease`); handle, `0` busy, `null` unavailable: see [`flock_acquire`] |
//! | `fenceSweep(rel, infix)` / `writeFenced(rel, text, handle, infix, guard?)` | the fenced commit of a file guarded by a lock taken in this call, optionally discarded when a watched value moved past its bound: see [`write_fenced`] |
//! | `memory()` | JSON `{available, total}` bytes of the machine: see [`memory`] |
//! | `agents(path)` | the running agents of a transcript (id, description, launching input): see [`agents`] |
//! | `repoContext(dir)` | JSON `{unsure, toplevel, root}` of the checkout around `dir`: see [`repo_context`] |
//! | `cfgLive(key)` | the effective value of a defaults key through the owner's editable layers (`settings.json`, `config.toml`, shipped): see [`cfg_live`] |
//! | `sha1(text)` / `sha256(text)` | lowercase hex SHA-1 / SHA-256 of the UTF-8 text |
//! | `ownerNamed(text)` | whether a `blockedOn` reason names the owner or a human (a word of `dispatch_tier.owner_values`): the one matcher the tracker uses too (the agents tracker's matcher, reached through [`install_up`]) |
//! | `tailLines(path, windowBytes, lineMax)` | the last lines of a file with their byte offsets, bounded: see [`tail_lines`] |
//! | `scanLines(path, each)` | visit lines from byte zero, one bounded UTF-8 line at a time |
//! | `tailEntries(path, windowBytes, lineMax, keep, maxLines)` | the newest lines parsed by the engine, cut down to the paths `keep` names: see [`tail_entries`] |
//! | `rangeEntries(path, from, windowBytes, lineMax, keep, maxLines)` | an incremental forward read from a saved offset, bounded per call and per line: see [`range_entries`] |
//! | `pruneState(prefix, keep)` | the state-file retention sweep of one writer prefix in the state directory (stale files older than the TTL, throttled; `keep` is never removed) |
//! | `metric(name, labels)` | add one to the registered counter `name` (`[metric.<name>]` in a defaults file); `labels` is a flat `[label, value, ...]` array; an unregistered name is ignored |
//! | `log(kind, text)` | one line in the engine's event log (rate-limited by the engine) |
//! | `now()` | milliseconds since the epoch from the engine's one clock (injectable for tests): see [`now_ms`] |
//! | `stateRead(rel)`, `stateRemove(rel)`, `stateSweep(dir, prefix, maxAgeMs, maxRemove)` | scoped read, single-file delete and bounded prefix/age sweep under the state root: see [`state_read`], [`state_remove`], [`state_sweep`] |
//! | `deadlineLeftMs()` | milliseconds left of the request being answered, or `null` |
//! | `execUnanswered()` | whether the last `exec` was tried and gave no answer: see [`exec_unanswered`] |
//! | `exec(prog, args, cwd, envPairs, timeoutMs)` | one allow-listed program, bounded: see [`exec`] |
//! | `turnText(path, maxBytes, hint)` | the current turn's assistant text of a transcript, as JSON text (see [`turn_text`]) |
//!
//! Request state (the settings of the hook's own environment) is set for the duration of one call by [`with_call`].
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable optional file is the same as an absent one (fail-open, as Node's try/catch)
// A failure that must be seen goes through `crate::discard` instead.

use crate::checks::git::util::Settings;
use crate::checks::guardkit::{paths, settings};
use crate::defaults;
use regex::Regex;
use rquickjs::{Ctx, Error, Function, Object};
use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};

thread_local! {
    static CALL: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

/// Let the interrupt handler know which deadline belongs to the call in progress (`None` when it ends).
pub fn set_deadline(d: Option<std::sync::Arc<super::Deadline>>) {
    DEADLINE.with(|c| *c.borrow_mut() = d);
}

/// Time a host function spent BLOCKED (a child process, a lock wait, a network consult) is not script time: the call's wall-clock
/// backstop is moved out by that long, so a slow `git` never turns into an interrupted script (the CPU limit does not count it).
pub fn credit_blocking(since: std::time::Instant) {
    let ns = since.elapsed().as_nanos() as u64;
    DEADLINE.with(|c| {
        if let Some(d) = c.borrow().as_ref() {
            // only the wall backstop moves: blocked time uses no CPU, so the CPU limit is not touched
            let cur = d.wall.load(std::sync::atomic::Ordering::Relaxed);
            if cur != 0 {
                d.wall.store(cur.saturating_add(ns), std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
}

/// `commit()`: lift the call's time limit for the rest of the call. A script calls it right before it first changes shared state
/// (a file another process reads): an interrupt after that point would defer the call to the Node hook, which would apply the same
/// change again. What follows is bounded host work (a lock, a write), not script computation.
pub(super) fn lift_deadline() {
    DEADLINE.with(|c| {
        if let Some(d) = c.borrow().as_ref() {
            d.wall.store(0, std::sync::atomic::Ordering::Relaxed);
            d.cpu.store(0, std::sync::atomic::Ordering::Relaxed);
            d.req.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    });
    crate::deadline::set_cut_armed(false);
}

/// `r`, or an exception when the request's client stopped waiting while it ran ([`crate::deadline::cut_due`]): a native scan cut
/// short must not read as an answer, so the script call fails as a cut and its check takes its failure policy.
pub fn unless_cut<T>(r: T) -> rquickjs::Result<T> {
    if crate::deadline::cut_due() {
        return Err(rquickjs::Error::new_from_js_message("scan", "cut", defaults::text("script.msg_scan_cut").to_string()));
    }
    Ok(r)
}

// ---- upward slots (#848): what the host functions call in higher layers, filled by `init()` ----------------------------

/// One host-function installer: sets its functions on the `ahHost` object (the `host_*` modules above this one).
pub type Installer = for<'a> fn(&Ctx<'a>, &Object<'a>) -> rquickjs::Result<()>;

/// The per-call hooks of one host module: `reset` runs when a call starts, `end` when it ends (a cache it holds is released).
#[derive(Clone, Copy)]
pub struct CallHooks {
    /// Runs before the call's script (clears the module's per-call state).
    pub reset: Option<fn()>,
    /// Runs after the call's script (releases what the module held open).
    pub end: Option<fn()>,
}

/// What the host functions need from higher layers that is not an installer.
#[derive(Clone, Copy)]
pub struct HostUp {
    /// One launched agent as JSON (`host_d::rec_json`).
    pub rec_json: fn(&str, &crate::checks::agent_scan::Rec) -> serde_json::Value,
    /// The tracker's liveness rows as JSON text for `(settings, session, transcript, cwd)`.
    pub tracked_agents: fn(&Settings, &str, &str, &str) -> String,
    /// Whether a `blockedOn` reason names the owner or a human.
    pub owner_named: fn(&str) -> bool,
    /// The last `max` bytes of a transcript as lines (`compact_decl::read_tail`).
    pub read_tail: fn(&str, u64) -> Option<Vec<String>>,
    /// ASCII-case-insensitive substring test (`compact_decl::contains_ci`).
    pub contains_ci: fn(&[u8], &[u8]) -> bool,
    /// The assistant text of the current turn (`compact_decl::turn_texts`).
    pub turn_texts: fn(&[String]) -> Option<Vec<String>>,
}

static INSTALLERS: std::sync::RwLock<Vec<Installer>> = std::sync::RwLock::new(Vec::new());
static CALL_HOOKS: std::sync::RwLock<Vec<CallHooks>> = std::sync::RwLock::new(Vec::new());
static HOST_UP: std::sync::OnceLock<HostUp> = std::sync::OnceLock::new();

/// Register a host-function installer (the `HOST_INSTALLERS` slot; called by `init()`, which runs once). An installer that
/// runs after the in-layer ones, in registration order.
pub fn register_host(installer: Installer) {
    INSTALLERS.write().unwrap_or_else(|e| e.into_inner()).push(installer);
    crate::registry::filled("HOST_INSTALLERS");
}

/// Register the per-call hooks of one host module (the `HOST_CALL_HOOKS` slot; called by `init()`).
pub fn register_call_hooks(h: CallHooks) {
    CALL_HOOKS.write().unwrap_or_else(|e| e.into_inner()).push(h);
    crate::registry::filled("HOST_CALL_HOOKS");
}

/// Fill the `HOST_UP` slot (called by `init()`; the first call wins).
pub fn install_up(u: HostUp) {
    crate::discard::harmless(HOST_UP.set(u).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("HOST_UP");
}

fn up() -> Option<HostUp> {
    #[cfg(test)]
    crate::init();
    let u = HOST_UP.get().copied();
    if u.is_none() {
        crate::registry::missing_slot("HOST_UP");
    }
    u
}

fn rec_json(id: &str, r: &crate::checks::agent_scan::Rec) -> serde_json::Value {
    up().map_or(serde_json::Value::Null, |u| (u.rec_json)(id, r))
}

fn owner_named(t: &str) -> bool {
    up().is_some_and(|u| (u.owner_named)(t))
}

/// Run the chosen hook of every registered module, in registration order.
fn call_hooks(pick: impl Fn(&CallHooks) -> Option<fn()>) {
    #[cfg(test)]
    crate::init();
    for h in CALL_HOOKS.read().unwrap_or_else(|e| e.into_inner()).iter() {
        if let Some(f) = pick(h) {
            f();
        }
    }
}

/// Run `f` with `st` as the request state the host functions read.
pub fn with_call<R>(st: Settings, f: impl FnOnce() -> R) -> R {
    CALL.with(|c| *c.borrow_mut() = Some(st));
    EXECS.with(|c| *c.borrow_mut() = 0);
    super::host_proc::reset_call();
    super::host_spawn::reset_call();
    call_hooks(|h| h.reset);
    settings::file_cache_begin();
    // cleared on every exit, a panic included: a stale cache must never reach the next call on this thread
    struct EndCache;
    impl Drop for EndCache {
        fn drop(&mut self) {
            settings::file_cache_end();
        }
    }
    let r = {
        let _end = EndCache;
        f()
    };
    // per-call read caches (open store handles, rosters, the marker index, app states) are released when the call ends, so an idle
    // worker thread holds no file handle or index; the next call's reset clears them too, which also covers a call that unwound
    call_hooks(|h| h.end);
    // a lock a script still holds when its call ends (an exception, an interrupt) is released here, never left to go stale
    for (_, held, _guard) in HELD.with(|h| std::mem::take(&mut *h.borrow_mut())).into_iter().rev() {
        held.release();
    }
    CALL.with(|c| *c.borrow_mut() = None);
    r
}

/// Runs `f` with the settings of the current script call.
pub fn with_settings<R>(f: impl FnOnce(&Settings) -> R) -> rquickjs::Result<R> {
    CALL.with(|c| c.borrow().as_ref().map(f)).ok_or_else(|| err("settings", defaults::text("script.msg_no_request")))
}

/// Builds a script error for `what` with message `msg`.
pub fn err(what: &'static str, msg: impl Into<String>) -> Error {
    Error::new_from_js_message("value", what, msg.into())
}

fn entry(key: &str) -> rquickjs::Result<&'static defaults::Entry> {
    defaults::get(key).ok_or_else(|| err("cfg", defaults::render("script.msg_unknown_key", &[("key", &key)])))
}

/// Patterns the shared regex cache holds (for the memory snapshot).
pub(super) fn regex_cache_len() -> usize {
    super::recache::usage().0
}

/// (programs compiled, estimated bytes, measured bytes, how many were measured) of the shared regex cache.
pub(super) fn regex_totals() -> (u64, u64, u64, u64) {
    super::recache::compiled_totals()
}

/// Run `f` on the compiled pattern for `flags` (shared cache, see [`super::recache`]).
pub(super) fn with_re<R: super::recache::Kept>(src: &str, flags: &str, f: impl FnOnce(&Regex) -> R) -> rquickjs::Result<R> {
    let re = super::recache::get(src, flags)?;
    Ok(re.searched(f))
}

/// UTF-16 length of `s[..byte]`.
fn u16_at(s: &str, byte: usize) -> i64 {
    s[..byte].encode_utf16().count() as i64
}

/// `turnText(path, maxBytes, hint)`: the transcript's last `maxBytes` read as lines (first partial line dropped), then:
/// `null` when the file is missing, empty or unreadable; `{"hint":false}` when `hint` is not empty and no line holds it
/// (ASCII case ignored) or a `\u` escape, so no decoded string can hold it; `{"unsure":true}` when a line could not be read
/// exactly as JavaScript would; else `{"parts":[...]}`, the assistant text blocks of the current turn in order.
pub fn turn_text(path: &str, max: u64, hint: &str) -> String {
    let Some(up) = up() else { return "null".into() };
    let Some(lines) = (up.read_tail)(path, max) else { return "null".into() };
    if !hint.is_empty() && !lines.iter().any(|l| (up.contains_ci)(l.as_bytes(), hint.as_bytes()) || l.contains("\\u")) {
        return r#"{"hint":false}"#.into();
    }
    match (up.turn_texts)(&lines) {
        Some(parts) => serde_json::json!({ "parts": parts }).to_string(),
        None => r#"{"unsure":true}"#.into(),
    }
}

/// Why a scripted write was refused (a policy violation, as opposed to an I/O failure, which only makes the write return
/// `false`).
fn refused(why: &str) -> Error {
    err("writeAtomic", defaults::render("script.msg_write_refused", &[("why", &why)]))
}

/// The scoped write API (D88 condition a): write `text` atomically to `rel`, a path RELATIVE to the home directory that must
/// lie under the script write root (`script.write_root`, the anti-hall state directory), through the engine's atomic helper.
///
/// Refused (the call throws, so the check takes its failure policy): an absolute path, a path whose first part is not the
/// write root, a `..` / `.` / empty / NUL-bearing part, a text over `script.write_max_bytes`, a path longer than
/// `script.write_path_max`, a symlink at ANY existing part below the root (an escape through a link) and a home that is not an absolute
/// path. A file where a directory is needed, or a directory where the file goes, is an I/O failure: the call returns `false`. An I/O failure (disk full, permission) returns `false`. Directories under the root are
/// created as needed. The check and the write are separate steps, so a process that races a link into the tree between
/// them is not excluded; the root is the owner's own state directory, so that is the owner racing themselves.
pub fn write_atomic(home: &str, rel: &str, text: &str) -> rquickjs::Result<bool> {
    write_atomic_with(home, rel, text, false)
}

/// [`write_atomic`] with the choice of what a failed rename leaves behind: `leave_temp` keeps the temporary file, as the Node
/// writers do (a state writer whose parity suite compares the directory asks for it); otherwise it is removed.
pub fn write_atomic_with(home: &str, rel: &str, text: &str, leave_temp: bool) -> rquickjs::Result<bool> {
    let style = crate::atomic::Style {
        skip_sync: defaults::num("script.write_sync") == 0,
        leave_temp_on_rename_failure: leave_temp,
        ..crate::atomic::Style::default()
    };
    let Some(cur) = scoped_target(home, rel, text.len(), false)? else {
        // a directory where the file goes: the Node writers stage their temporary file and fail at the rename, which leaves it behind
        let there = Path::new(home).join(rel);
        if leave_temp && std::fs::symlink_metadata(&there).is_ok_and(|m| m.is_dir()) && !scoped_blocked(home) {
            crate::discard::harmless(crate::atomic::write_styled(&there, text, style)); // keep: the rename is expected to fail
        }
        return Ok(false);
    };
    Ok(crate::atomic::write_styled(&cur, text, style).is_ok())
}

/// The scoped append API: append `text` to `rel` (same path rules as [`write_atomic`]; the file is created when absent). The
/// append is one `O_APPEND` write, so concurrent appenders interleave whole texts, never bytes of one text. `false` on an
/// I/O failure.
pub fn append_file(home: &str, rel: &str, text: &str) -> rquickjs::Result<bool> {
    let Some(cur) = scoped_target(home, rel, text.len(), false)? else { return Ok(false) };
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&cur) else { return Ok(false) };
    Ok(std::io::Write::write_all(&mut f, text.as_bytes()).is_ok())
}

/// What a scoped call does at its target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Atomic replace now.
    Write,
    /// Atomic replace staged until the reply has been delivered (`atomic::write_after_reply`).
    WriteAfterReply,
    /// Append (created when absent).
    Append,
    /// Make the directory (and its parents).
    Mkdir,
    /// Remove a regular file; an absent file is the goal state.
    Remove,
    /// Rename the file to the path named by `text` (also under the write root).
    Rename,
    /// Create the file with `text` only when it does not exist yet (`O_EXCL`): `true` for the one caller that created it.
    Create,
    /// Set the modification and access times of an existing regular file to now (`utimes`), leaving its content alone.
    Touch,
}

/// The scoped file API under any absolute `root` (the home directory, or a project root the script names): `rel` must start with
/// `script.write_root` and obeys every rule of [`write_atomic`]. `true` when the operation took effect (or, for `Remove`, the file
/// is not there); `false` on an I/O failure.
pub fn scoped(root: &str, rel: &str, text: &str, op: Op) -> rquickjs::Result<bool> {
    match op {
        Op::Write => write_atomic(root, rel, text),
        Op::Append => append_file(root, rel, text),
        Op::Remove => state_remove(root, rel),
        Op::Rename => {
            let Some(from) = scoped_existing(root, rel)? else { return Ok(false) };
            let Some(to) = scoped_target(root, text, 0, false)? else { return Ok(false) };
            Ok(std::fs::rename(from, to).is_ok())
        }
        Op::Mkdir => Ok(scoped_target(root, rel, 0, true)?.is_some()),
        Op::Create => {
            let Some(path) = scoped_target(root, rel, text.len(), false)? else { return Ok(false) };
            use std::os::unix::fs::OpenOptionsExt;
            let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) else { return Ok(false) };
            // the file exists now: a failed write still leaves the claim standing, as the Node writer does
            crate::discard::harmless(std::io::Write::write_all(&mut f, text.as_bytes()));
            Ok(true)
        }
        Op::Touch => {
            let Some(path) = scoped_existing(root, rel)? else { return Ok(false) };
            let now = std::time::SystemTime::now();
            let times = std::fs::FileTimes::new().set_accessed(now).set_modified(now);
            Ok(std::fs::File::open(&path).and_then(|f| f.set_times(times)).is_ok())
        }
        Op::WriteAfterReply => {
            let Some(path) = scoped_target(root, rel, text.len(), false)? else { return Ok(false) };
            let style = crate::atomic::Style { skip_sync: defaults::num("script.write_sync") == 0, ..crate::atomic::Style::default() };
            Ok(crate::atomic::write_after_reply(&path, text, style).is_ok())
        }
    }
}

/// Whether state may be written under `root`: the request's home directory (outside a request every root is taken as home), or a
/// directory holding a `.git` entry (a live work tree or project root). A project root whose folder is gone, or has no `.git`
/// (an archived DevSwarm workspace), is never re-created.
fn live_project_root(root: &str) -> bool {
    let Ok(home) = with_settings(|st| st.home.clone()) else { return true };
    let same = |a: &str, b: &str| a == b || std::fs::canonicalize(a).ok().zip(std::fs::canonicalize(b).ok()).is_some_and(|(x, y)| x == y);
    same(root, &home) || std::fs::symlink_metadata(Path::new(root).join(defaults::text("taskkit.git_entry"))).is_ok()
}

/// Whether a scoped call under `home` would reach a guarded place that does not open (T-1181): asked before anything is created,
/// opened or listed there, because a write is never run on a helper (an abandoned one would land later). The write root may be a
/// link the owner set up, so it is asked as well.
fn scoped_blocked(home: &str) -> bool {
    let root = Path::new(home);
    crate::fsgate::blocked(root).is_some() || crate::fsgate::blocked(&root.join(defaults::text("script.write_root"))).is_some()
}

/// Validate a scoped write target and prepare its directory: `Err` for a policy violation, `Ok(None)` for an I/O failure or a
/// blocked place, `Ok(Some(path))` for the file to write.
fn scoped_target(home: &str, rel: &str, len: usize, want_dir: bool) -> rquickjs::Result<Option<PathBuf>> {
    settings::file_cache_clear(); // a write under the state directory may change a settings file this call read
    if !paths::is_absolute(home) {
        return Err(refused(defaults::text("script.write_why_home")));
    }
    if len as u64 > defaults::num("script.write_max_bytes") {
        return Err(refused(defaults::text("script.write_why_size")));
    }
    if rel.len() as u64 > defaults::num("script.write_path_max") || rel.is_empty() || rel.contains('\0') {
        return Err(refused(defaults::text("script.write_why_path")));
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") || parts.len() < 2 || parts[0] != defaults::text("script.write_root") {
        return Err(refused(defaults::text("script.write_why_path")));
    }
    if !live_project_root(home) {
        crate::discard::note("state.dead_root", &defaults::render("script.msg_dead_root", &[("root", &home)]));
        return Ok(None);
    }
    if scoped_blocked(home) {
        return Ok(None);
    }
    let root: PathBuf = Path::new(home).join(parts[0]);
    let mut cur = root.clone();
    let last = parts.len() - 1;
    let mut parent_is_dir = false; // the walk below just saw the directory the file goes in (not a link): no need to make it
    for (i, part) in parts.iter().enumerate().skip(1) {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err(refused(defaults::text("script.write_why_link"))),
            // a file where a directory is needed, or a directory where the file goes: the disk cannot take the write
            Ok(m) if (i < last && !m.is_dir()) || (i == last && (want_dir != m.is_dir() || (!want_dir && !m.is_file()))) => return Ok(None),
            Ok(_) if i + 1 == last && !want_dir => parent_is_dir = true,
            _ => {}
        }
    }
    // the root itself may be a link the owner set up (a state directory on another disk); what is refused is a link BELOW it
    let Some(parent) = (if want_dir { Some(cur.as_path()) } else { cur.parent() }) else { return Ok(None) };
    if !parent_is_dir && std::fs::create_dir_all(parent).is_err() {
        return Ok(None);
    }
    let (Ok(real_root), Ok(real_parent)) = (std::fs::canonicalize(&root), std::fs::canonicalize(parent)) else { return Ok(None) };
    if !real_parent.starts_with(&real_root) {
        return Err(refused(defaults::text("script.write_why_link")));
    }
    Ok(Some(cur))
}

/// `lstat(path)` as JSON text: `{"kind":"file"|"dir"|"link"|"other","size":n,"mtimeMs":n,"mode":n,"nlink":n}` (the link itself, never its
/// target), `null` when the path does not exist, and `{"kind":"error","code":"<io error kind>"}` when it cannot be examined for any
/// other reason (permission, a file where a directory should be, too many links).
pub fn lstat(path: &str) -> String {
    use std::os::unix::fs::MetadataExt;
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return "null".into(),
        Err(e) => return serde_json::json!({"kind": "error", "code": format!("{:?}", e.kind())}).to_string(),
    };
    let t = m.file_type();
    let kind = if t.is_symlink() {
        "link"
    } else if t.is_dir() {
        "dir"
    } else if t.is_file() {
        "file"
    } else {
        "other"
    };
    serde_json::json!({"kind": kind, "size": m.len(), "mtimeMs": m.mtime() as f64 * 1000.0 + (m.mtime_nsec() / 1_000_000) as f64, "mode": m.mode(), "nlink": m.nlink()}).to_string()
}

/// `fileSha256(path)`: lowercase hex SHA-256 of a regular file's bytes (at most `script.read_max_bytes`; links are not followed), or `null`
/// when it is absent, not a regular file, over the cap or unreadable.
pub fn file_sha256(path: &str) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = crate::fsgate::open_with(Path::new(path), std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW)).ok()?;
    let m = f.metadata().ok().filter(std::fs::Metadata::is_file)?;
    if m.len() > defaults::num("script.read_max_bytes") {
        return None;
    }
    let mut b = Vec::new();
    f.read_to_end(&mut b).ok()?;
    Some(ring::digest::digest(&ring::digest::SHA256, &b).as_ref().iter().map(|x| format!("{x:02x}")).collect())
}

/// `diskSpace(path)`: the free (available to this user) and total bytes of the volume `path` is on, as JSON, or `null`.
pub fn disk_space(path: &str) -> String {
    let space = ah_core::procwatch::host::space_of(Path::new(path));
    space.map_or(serde_json::Value::Null, |s| serde_json::json!({"free": s.free, "total": s.total})).to_string()
}

/// `readHeadHex(path, n)`: the first `n` bytes (at most `script.read_max_bytes`) of a regular file as lowercase hex, or `null`.
pub fn read_head_hex(path: &str, n: f64) -> Option<String> {
    let want = (n.max(0.0) as u64).min(defaults::num("script.read_max_bytes"));
    let f = crate::fsgate::open(Path::new(path)).ok()?;
    f.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let mut b = Vec::new();
    f.take(want).read_to_end(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// `readRangeHex(path, from, n)`: up to `n` bytes (at most `script.read_max_bytes`) of a regular file starting at byte `from`, as
/// lowercase hex (fewer when the file ends first, empty from past its end), or `null` when it cannot be read. A script fingerprints
/// the start and a fixed middle of a transcript with it, one small read each.
pub fn read_range_hex(path: &str, from: f64, n: f64) -> Option<String> {
    use std::os::unix::fs::FileExt;
    let want = (n.max(0.0) as u64).min(defaults::num("script.read_max_bytes"));
    let start = from.max(0.0) as u64;
    let f = crate::fsgate::open(Path::new(path)).ok()?;
    f.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let mut b = vec![0u8; want as usize];
    let mut got = 0usize;
    while got < b.len() {
        let n = f.read_at(b.get_mut(got..)?, start + got as u64).ok()?;
        if n == 0 {
            break;
        }
        got += n;
    }
    b.truncate(got);
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// `rangeSha1Hex(path, from, n)`: the lowercase hex SHA-1 of the lowercase hex TEXT of exactly `n` bytes of a regular file starting at
/// byte `from` - the very digest a script got by hashing `readRangeHex(path, from, n)`, so a stored fingerprint stays valid - without
/// building or returning the hex. `null` when the file cannot be read, holds fewer than `n` bytes from `from`, or `n` is over
/// `script.read_max_bytes`.
pub fn range_sha1_hex(path: &str, from: f64, n: f64) -> Option<String> {
    use std::os::unix::fs::FileExt;
    let want = n.max(0.0) as u64;
    if want > defaults::num("script.read_max_bytes") {
        return None;
    }
    let start = from.max(0.0) as u64;
    let f = crate::fsgate::open(Path::new(path)).ok()?;
    f.metadata().ok().filter(std::fs::Metadata::is_file)?;
    let mut b = vec![0u8; want as usize];
    let mut got = 0usize;
    while got < b.len() {
        let r = f.read_at(b.get_mut(got..)?, start + got as u64).ok()?;
        if r == 0 {
            return None;
        }
        got += r;
    }
    let nib = |x: u8| char::from_digit(u32::from(x), 16).map_or(b'0', |c| c as u8); // a nibble (0..=15) as lowercase hex
    let mut text = Vec::with_capacity(b.len() * 2);
    for x in &b {
        text.push(nib(x >> 4));
        text.push(nib(x & 15));
    }
    let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &text);
    Some(d.as_ref().iter().flat_map(|x| [nib(x >> 4) as char, nib(x & 15) as char]).collect())
}

/// `realpathEx(path)`: the canonical path as `{"path":s}`, or `{"error":"NotFound"}` / `{"error":"<io error kind>"}` when it cannot be
/// resolved, so a script can tell a path that does not exist from one it could not examine.
pub fn realpath_ex(path: &str) -> String {
    match std::fs::canonicalize(path) {
        Ok(p) => serde_json::json!({"path": p.to_string_lossy()}).to_string(),
        Err(e) => serde_json::json!({"error": format!("{:?}", e.kind())}).to_string(),
    }
}

/// `fsBlocked(path)`: what keeps `path` (links followed) from being read ([`crate::fsgate::blocked`]), or `null`: JSON
/// `{"place":s,"waiting":bool}`, `waiting` when the open has not returned (a later try may work), false when the system refused it.
pub fn fs_blocked(path: &str) -> Option<String> {
    let blocked = crate::fsgate::blocked(Path::new(path))?;
    let waiting = matches!(blocked, crate::fsgate::Blocked::Waiting(_));
    Some(serde_json::json!({"place": blocked.place().to_string(), "waiting": waiting}).to_string())
}

/// `readdir(path)`: the entry names of a directory (not `.` and `..`), sorted bytewise, at most `script.readdir_max`; `null`
/// when it is not a readable directory, or holds more entries than the cap (a partial listing is never returned as a whole).
pub fn readdir(path: &str) -> Option<Vec<String>> {
    let cap = defaults::num("script.readdir_max") as usize;
    let mut names = Vec::new();
    for e in crate::fsgate::read_dir(Path::new(path)).ok()? {
        names.push(e.ok()?.file_name().to_string_lossy().into_owned());
        if names.len() > cap {
            return None;
        }
    }
    names.sort();
    Some(names)
}

/// Serializes the lock takers of this process before they reach the lock file, so two threads of the daemon never wait on each
/// other's lock file (processes cannot share a mutex, which is what the file is for).
static IN_PROCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A held lock: the handle number, the lock file, and the in-process guard (only the first lock of a call holds it; the ones taken
/// after it in the same call are covered by it).
type Held = (u64, Kind, Option<std::sync::MutexGuard<'static, ()>>);

/// What a handle holds: a lock file of the Node protocol, or the open file of a kernel `flock` (closing it releases the lock, also
/// when the process dies).
enum Kind {
    Node(crate::checks::guardkit::nodelock::Held),
    Flock(std::fs::File),
}

impl Kind {
    fn release(self) -> bool {
        match self {
            Kind::Node(h) => h.release(),
            Kind::Flock(f) => {
                crate::health::flock(&f, libc::LOCK_UN);
                true
            }
        }
    }
}

thread_local! {
    static CLOCK: RefCell<Option<f64>> = const { RefCell::new(None) };
    /// The interpreter's interrupt deadline of the call in progress (nanoseconds since the pool epoch; 0 = none) and the epoch.
    static DEADLINE: RefCell<Option<std::sync::Arc<super::Deadline>>> = const { RefCell::new(None) };
    static HELD: RefCell<Vec<Held>> = const { RefCell::new(Vec::new()) };
    static EXECS: RefCell<u64> = const { RefCell::new(0) };
}

/// `lockAcquire(rel, group, waitMs?)`: take the cross-process lock file `rel` (the scoped path rules of [`write_atomic`]) with the Node
/// lock protocol of `companion/lib/lock.js`, timings from the defaults group `group` (`<group>.lock_*`), the wait replaced by `waitMs`
/// when given (never past `script.lock_wait_max_ms`). Returns a handle number, or `null` when the lock could not be taken (the script
/// decides what that means; the swarm guard fails open). A lock still held when the script call ends is released by the host. At most
/// `script.lock_max_held` locks are held at once per call (a script that nests two takes them in one fixed order and releases the
/// inner one first); the in-process serialization is taken by the first of them only.
pub fn lock_acquire(home: &str, rel: &str, group: &str, wait_ms: Option<f64>) -> rquickjs::Result<Option<f64>> {
    let Some(mut params) = crate::checks::guardkit::nodelock::Params::from_group(group) else {
        return Err(err("lockAcquire", defaults::render("script.msg_unknown_key", &[("key", &group)])));
    };
    if let Some(w) = wait_ms.filter(|w| w.is_finite() && *w >= 0.0) {
        params.wait_ms = (w as u64).min(defaults::num("script.lock_wait_max_ms"));
    }
    let held_now = HELD.with(|h| h.borrow().len());
    if held_now as u64 >= defaults::num("script.lock_max_held") {
        return Ok(None);
    }
    let Some(path) = scoped_target(home, rel, 0, false)? else { return Ok(None) };
    let started = std::time::Instant::now();
    let guard = (held_now == 0).then(|| IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner()));
    let taken = crate::checks::guardkit::nodelock::acquire(&path.to_string_lossy(), params);
    credit_blocking(started);
    let Some(held) = taken else { return Ok(None) };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    HELD.with(|h| h.borrow_mut().push((id, Kind::Node(held), guard)));
    Ok(Some(id as f64))
}

/// `flockAcquire(rel, group, waitMs?)`: like [`lock_acquire`] with a kernel `flock(LOCK_EX)` on the file `rel` (created if absent,
/// never deleted, never truncated, opened `O_NOFOLLOW` with mode 0600) in place of the Node lock protocol: no owner record, no
/// staleness, no takeover, and a holder that dies drops it. Only for a file no Node peer locks. The step is `<group>.lock_step_ms`.
/// Returns the handle number (the lock is held), `0` when the wait ran out (held elsewhere), `-1` when the lock could not be acquired
/// (the file cannot be opened or is a link, the count of held locks is spent, or flock failed with an errno that is not "unsupported":
/// the script must write nothing), or `null` when, and only when, the filesystem or platform has no flock at all (`ENOTSUP`,
/// `EOPNOTSUPP`, `ENOSYS`): only then may the script fall back to [`lock_acquire`], whose own file lock is a different protocol
/// that does not exclude a holder of this one. Released by [`lock_release`] or at the end of the call.
pub fn flock_acquire(home: &str, rel: &str, group: &str, wait_ms: Option<f64>) -> rquickjs::Result<Option<f64>> {
    let failed = || Ok(Some(-1.0)); // the handle number's "not acquired" answer (see the doc above)
    let Some(mut params) = crate::checks::guardkit::nodelock::Params::from_group(group) else {
        return Err(err("flockAcquire", defaults::render("script.msg_unknown_key", &[("key", &group)])));
    };
    if let Some(w) = wait_ms.filter(|w| w.is_finite() && *w >= 0.0) {
        params.wait_ms = (w as u64).min(defaults::num("script.lock_wait_max_ms"));
    }
    let held_now = HELD.with(|h| h.borrow().len());
    if held_now as u64 >= defaults::num("script.lock_max_held") {
        return failed();
    }
    let Some(path) = scoped_target(home, rel, 0, false)? else { return failed() };
    let Ok(file) = open_flock_file(&path) else { return failed() };
    let started = std::time::Instant::now();
    let guard = (held_now == 0).then(|| IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner()));
    let deadline = started + std::time::Duration::from_millis(params.wait_ms);
    let outcome = loop {
        match try_flock(&file) {
            Ok(()) => break Ok(true),
            Err(e) if e == libc::EWOULDBLOCK || e == libc::EINTR => {}
            Err(e) if e == libc::ENOTSUP || e == libc::EOPNOTSUPP || e == libc::ENOSYS => break Err(true),
            Err(_) => break Err(false), // ENOLCK, EBADF, EIO, ...: the lock was not taken, and no one said flock does not exist here
        }
        if std::time::Instant::now() >= deadline {
            break Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(params.step_ms.max(1)));
    };
    credit_blocking(started);
    match outcome {
        Err(true) => Ok(None),
        Err(false) => failed(),
        Ok(false) => Ok(Some(0.0)),
        Ok(true) => {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000_000);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            HELD.with(|h| h.borrow_mut().push((id, Kind::Flock(file), guard)));
            Ok(Some(id as f64))
        }
    }
}

/// The one open of a flock file: created if absent, never truncated, mode 0600, `O_NOFOLLOW` (a link in the file's place is refused even
/// when it appears after [`scoped_target`] looked).
fn open_flock_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).mode_0600().nofollow().open(path)
}

/// Test seam: the production open of a flock file (see [`open_flock_file`]).
#[cfg(any(test, feature = "test-hooks"))]
pub fn open_flock_file_for_test(path: &Path) -> std::io::Result<std::fs::File> {
    open_flock_file(path)
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    /// Test seam: the errno the next `try_flock` calls of this thread fail with (the kernel's own answers cannot be forced).
    static FLOCK_ERRNO: std::sync::atomic::AtomicI32 = const { std::sync::atomic::AtomicI32::new(0) };
}

/// Test seam: make the `flock` calls of this thread fail with `errno` (`None`: the real call again).
#[cfg(any(test, feature = "test-hooks"))]
pub fn set_flock_errno(errno: Option<i32>) {
    FLOCK_ERRNO.with(|f| f.store(errno.unwrap_or(0), std::sync::atomic::Ordering::Relaxed));
}

/// One non-blocking `flock(LOCK_EX)`: `Ok` when taken, else the errno.
fn try_flock(file: &std::fs::File) -> Result<(), i32> {
    use std::os::unix::io::AsRawFd;
    #[cfg(any(test, feature = "test-hooks"))]
    match FLOCK_ERRNO.with(|f| f.load(std::sync::atomic::Ordering::Relaxed)) {
        0 => {}
        e => return Err(e),
    }
    // SAFETY: `file` is open and owned by the caller, so its descriptor is valid; flock takes only it and flags.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO))
    }
}

trait Mode0600 {
    fn mode_0600(&mut self) -> &mut Self;
    fn nofollow(&mut self) -> &mut Self;
}
impl Mode0600 for std::fs::OpenOptions {
    fn mode_0600(&mut self) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::mode(self, 0o600)
    }
    fn nofollow(&mut self) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::custom_flags(self, libc::O_NOFOLLOW)
    }
}

/// `lockRelease(handle)`: release a lock taken in this call; `false` when it was not held (or no longer ours).
pub fn lock_release(id: f64) -> bool {
    let Some(i) = HELD.with(|h| h.borrow().iter().position(|(n, _, _)| *n as f64 == id)) else { return false };
    let (_, held, _guard) = HELD.with(|h| h.borrow_mut().remove(i));
    held.release()
}

/// `fenceSweep(rel, infix)`: remove every staged copy (`<rel><infix>*`) of the scoped file `rel`; a holder of the lock that guards
/// `rel` runs it right after taking the lock, before reading `rel` (see `nodelock::fence_sweep`). Returns how many were removed.
pub fn fence_sweep(home: &str, rel: &str, infix: &str) -> rquickjs::Result<f64> {
    let Some(path) = scoped_target(home, rel, 0, false)? else { return Ok(0.0) };
    Ok(crate::checks::guardkit::nodelock::fence_sweep(&path, infix) as f64)
}

/// `writeFenced(rel, text, handle, infix)`: the fenced commit of `text` to the scoped file `rel` under the lock `handle` taken in
/// this call (see `nodelock::fenced_write`): `true` when published, `false` when the lock is not held by this call or was taken
/// over before the commit (nothing of ours lands over the new holder's write), or on an I/O failure. `guard` (optional): a JSON
/// array of `[rel, key, max]` triples, re-read after the ownership check immediately before the rename; when the number at `key`
/// of any scoped JSON file `rel` is greater than `max`, the stage is discarded and `false` returned (GH #426: an idle AFK entry
/// loses to an owner presence or `back` newer than its decision). A malformed guard publishes nothing.
pub fn write_fenced(home: &str, rel: &str, text: &str, id: f64, infix: &str, guard: Option<&str>) -> rquickjs::Result<bool> {
    let Some(path) = scoped_target(home, rel, text.len(), false)? else { return Ok(false) };
    let mut watch: Vec<(std::path::PathBuf, String, f64)> = Vec::new();
    if let Some(g) = guard {
        let Ok(serde_json::Value::Array(rows)) = serde_json::from_str::<serde_json::Value>(g) else { return Ok(false) };
        for row in rows {
            let (Some(r), Some(k), Some(max)) =
                (row.get(0).and_then(|v| v.as_str()), row.get(1).and_then(|v| v.as_str()), row.get(2).and_then(serde_json::Value::as_f64))
            else {
                return Ok(false);
            };
            let Some(wp) = scoped_target(home, r, 0, false)? else { return Ok(false) };
            watch.push((wp, k.to_string(), max));
        }
    }
    let still_valid = || {
        watch.iter().all(|(wp, k, max)| {
            let v = std::fs::read_to_string(wp).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
            v.as_ref().and_then(|v| v.get(k.as_str())).and_then(serde_json::Value::as_f64).is_none_or(|n| n <= *max)
        })
    };
    let started = std::time::Instant::now();
    let sync = defaults::num("script.write_sync") != 0;
    let r = HELD.with(|h| {
        h.borrow().iter().find(|(n, _, _)| *n as f64 == id).and_then(|(_, held, _)| match held {
            Kind::Node(held) => Some(crate::checks::guardkit::nodelock::fenced_write_if(held, &path, text, infix, sync, &still_valid)),
            Kind::Flock(_) => None,
        })
    });
    credit_blocking(started);
    Ok(matches!(r, Some(Ok(true))))
}

/// `memory()`: `{"available": bytes|null, "total": bytes}` of this machine (available counts reclaimable cache; `null` when the
/// read failed, `total` 0 when unknown).
pub fn memory() -> String {
    use super::sysmem::{HostMem, MemSource};
    serde_json::json!({"available": HostMem.available(), "total": HostMem.total()}).to_string()
}

/// `agents(path)`: the agents a transcript shows as running, from the engine's streaming transcript scan (widened to a longer
/// window when the default one shows none): `null` (unreadable, or the count cannot be trusted), `{"unsure":true}` (a line JavaScript might read differently, or a relative path), else
/// `{"rows":[{"id","description","spawnInput"}],"truncated":bool}` (`spawnInput`: the input of the launching tool call when it was
/// in the window, else `null`; `truncated`: the rows came from a tail of a longer transcript, so an agent launched before that
/// window is not in them and their absence proves nothing).
pub fn agents(path: &str) -> String {
    use crate::checks::agent_scan;
    let opts = agent_scan::Opts { now_ms: crate::checks::replykit::io::now_ms(), ignore_unanswered_stops: false };
    match agent_scan::agent_count_proof(path, &opts) {
        Err(_) => r#"{"unsure":true}"#.into(),
        Ok(agent_scan::Proof { rows: None, .. }) => "null".into(),
        Ok(agent_scan::Proof { rows: Some(rows), complete, .. }) => {
            let rows: Vec<serde_json::Value> = rows.iter().map(|r| rec_json(&r.id, &r.rec)).collect();
            serde_json::json!({"rows": rows, "truncated": !complete}).to_string()
        }
    }
}

/// The tracker's current liveness facts, reconciled without persisting state.
pub fn tracked_agents(session: &str, transcript: &str, cwd: &str) -> rquickjs::Result<String> {
    let settings = with_settings(Clone::clone)?;
    let Some(up) = up() else { return Ok("[]".into()) };
    Ok((up.tracked_agents)(&settings, session, transcript, cwd))
}

/// `agentsWindow(path)`: the agents a transcript shows as running in its default window only, the way the Node `runningAgents` reads
/// it (no widening to a longer window, and no refusal to count when the window shows none): `null` (unreadable),
/// `{"unsure":true}`, else `{"rows":[...]}` as [`agents`].
pub fn agents_window(path: &str) -> String {
    use crate::checks::agent_scan;
    let opts = agent_scan::Opts { now_ms: crate::checks::replykit::io::now_ms(), ignore_unanswered_stops: false };
    match agent_scan::scan_transcript(path, defaults::num("agent_scan.tail_bytes"), &opts) {
        Err(_) => r#"{"unsure":true}"#.into(),
        Ok(None) => "null".into(),
        Ok(Some(scan)) => {
            let rows: Vec<serde_json::Value> = scan.rows().iter().map(|r| rec_json(&r.id, &r.rec)).collect();
            serde_json::json!({"rows": rows}).to_string()
        }
    }
}

/// `repoContext(dir)`: the checkout around `dir` as the Node `resolveContext(dir, {missingPath: 'ancestor'})` finds it:
/// `{"unsure":bool,"toplevel":s|null,"root":s|null}` (`root`: the outermost superproject checkout).
pub fn repo_context(dir: &str, ancestor: bool) -> rquickjs::Result<String> {
    let env = with_settings(|st| crate::reqenv::RequestEnv::from_pairs(st.env.clone()))?;
    let started = std::time::Instant::now();
    let c = crate::checks::jsport::ident::resolve_context(dir, ancestor, &env);
    credit_blocking(started); // the identity resolver may run `git`: that wait is not script time
    Ok(serde_json::json!({"unsure": c.unsure, "toplevel": c.toplevel, "root": c.worktree_root}).to_string())
}

/// The clock override of the current thread, in milliseconds since the epoch (tests; `None` = the system clock).
pub fn set_clock(ms: Option<f64>) {
    CLOCK.with(|c| *c.borrow_mut() = ms);
}

/// `now()`: milliseconds since the Unix epoch. One clock for every script (`ah.clock.now()`), injectable with [`set_clock`] so a
/// test pins time without touching `Date`.
pub fn now_ms() -> f64 {
    CLOCK.with(|c| *c.borrow()).unwrap_or_else(crate::checks::replykit::io::now_ms)
}

/// `stateRead(rel)`: the text of a file under the state root (the scoped path rules of [`write_atomic`], but nothing is created),
/// at most `script.read_max_bytes`; `null` when absent, unreadable or over the cap.
pub fn state_read(home: &str, rel: &str) -> rquickjs::Result<Option<String>> {
    let Some(path) = scoped_existing(home, rel)? else { return Ok(None) };
    let cap = defaults::num("script.read_max_bytes");
    if std::fs::metadata(&path).map_or(true, |m| !m.is_file() || m.len() > cap) {
        return Ok(None);
    }
    Ok(crate::fsgate::read(&path).ok().map(crate::checks::guardkit::text::lossy_owned))
}

/// `stateRemove(rel)`: delete ONE regular file under the state root (the scoped path rules; a link, a directory or an absent
/// file is left alone). `true` when the file is gone (an absent file is the goal state); `false` in a blocked place.
pub fn state_remove(home: &str, rel: &str) -> rquickjs::Result<bool> {
    // said here: a blocked place must not read as "the file is already gone"
    if scoped_blocked(home) {
        return Ok(false);
    }
    let Some(path) = scoped_existing(home, rel)? else { return Ok(true) };
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_file() => Ok(std::fs::remove_file(&path).is_ok()),
        Ok(_) => Ok(false),
        Err(_) => Ok(true),
    }
}

/// `stateSweep(dirRel, prefix, maxAgeMs, maxRemove)`: delete the regular files directly inside a directory under the state root
/// whose name starts with `prefix` (never empty) and whose modification time is older than `maxAgeMs`, at most
/// `min(maxRemove, script.sweep_max_remove)` of them, oldest first. Returns how many were removed. Links, directories and files
/// of other names are never touched.
pub fn state_sweep(home: &str, dir_rel: &str, prefix: &str, max_age_ms: f64, max_remove: f64) -> rquickjs::Result<f64> {
    settings::file_cache_clear();
    if prefix.is_empty() || prefix.contains('/') || !max_age_ms.is_finite() || max_age_ms < 0.0 {
        return Err(refused(defaults::text("script.write_why_path")));
    }
    let Some(dir) = scoped_existing(home, dir_rel)? else { return Ok(0.0) };
    let Ok(rd) = crate::fsgate::read_dir(&dir) else { return Ok(0.0) };
    let now = now_ms();
    let mut old: Vec<(f64, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
        if !name.starts_with(prefix) || !m.file_type().is_file() {
            continue;
        }
        let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        if now - mtime > max_age_ms {
            old.push((mtime, e.path()));
        }
    }
    old.sort_by(|a, b| a.0.total_cmp(&b.0));
    let cap = (max_remove.max(0.0) as usize).min(defaults::num("script.sweep_max_remove") as usize);
    Ok(old.into_iter().take(cap).filter(|(_, p)| std::fs::remove_file(p).is_ok()).count() as f64)
}

/// The path of an EXISTING-or-not target under the state root, validated like [`scoped_target`] but creating nothing; a link at
/// any existing part below the root is a refusal. `Ok(None)` when the path does not exist or its place is blocked.
fn scoped_existing(home: &str, rel: &str) -> rquickjs::Result<Option<PathBuf>> {
    settings::file_cache_clear();
    if !paths::is_absolute(home) {
        return Err(refused(defaults::text("script.write_why_home")));
    }
    if rel.len() as u64 > defaults::num("script.write_path_max") || rel.is_empty() || rel.contains('\0') {
        return Err(refused(defaults::text("script.write_why_path")));
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") || parts[0] != defaults::text("script.write_root") {
        return Err(refused(defaults::text("script.write_why_path")));
    }
    if scoped_blocked(home) {
        return Ok(None);
    }
    let mut cur = Path::new(home).join(parts[0]);
    for part in parts.iter().skip(1) {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err(refused(defaults::text("script.write_why_link"))),
            Ok(_) => {}
            Err(_) => return Ok(None),
        }
    }
    Ok(Some(cur))
}

/// `cfgLive(key)`: the effective value of a defaults key as JSON text, resolved through the editable layers (the request home's
/// `settings.json`, then the engine's `config.toml`, then the shipped default), so an owner edit applies on the next call.
/// Cache the layers per pair of files (path, size, modification time) and defaults generation,
/// then resolve only the requested key. A cold Stop must not materialize every unrelated setting.
pub fn cfg_live(key: &str) -> rquickjs::Result<String> {
    cfg_live_in(key, "")
}

/// `cfgProject(key, cwd)`: [`cfg_live`] with the project layer of `cwd` laid over it, the way `config explain` resolves a setting
/// (`layers.project_settings`: a project file may only tighten a listed key unless the user layer allows loosening it). An empty
/// `cwd`, or one with no project layer, answers as `cfg_live` does.
pub fn cfg_project(key: &str, cwd: &str) -> rquickjs::Result<String> {
    cfg_live_in(key, cwd)
}

fn cfg_live_in(key: &str, cwd: &str) -> rquickjs::Result<String> {
    use crate::cfgstore::{self, Layers, Paths};
    use std::sync::{Arc, Mutex};
    type Stamp = Vec<(PathBuf, Option<(std::time::SystemTime, u64)>)>;
    static CACHE: Mutex<Option<(Stamp, u64, Arc<Layers>)>> = Mutex::new(None);
    let requested = entry(key)?;
    let home = with_settings(|st| st.home.clone())?;
    let base = Path::new(&home).join(defaults::text("paths.base_dir"));
    let paths = Paths { user: Paths::from_env().user, settings: Some(base.join(defaults::text("config.settings_file"))) };
    let one = |p: &PathBuf| (p.clone(), std::fs::metadata(p).ok().map(|m| (m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), m.len())));
    let mut now: Stamp = vec![one(&paths.user)];
    if let Some(s) = &paths.settings {
        now.push(one(s));
    }
    let generation = defaults::generation();
    let layers = {
        let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_ref() {
            Some((s, at, e)) if *s == now && *at == generation => Arc::clone(e),
            _ => {
                let (layers, _problems) = cfgstore::load_layers_cold(&paths);
                let e = Arc::new(layers);
                *g = Some((now, generation, Arc::clone(&e)));
                e
            }
        }
    };
    let project = if cwd.is_empty() { None } else { crate::layers::project(cwd) };
    match project {
        Some(p) => Ok(cfgstore::resolve_for_project(requested, &layers, &|_| None, &p.settings).0.value.to_string()),
        None => Ok(cfgstore::resolve_one(requested, &layers, &|_| None).value.to_string()),
    }
}

/// `metric(name, labels, by)`: add `by` (a finite, non-negative whole number) to the registered counter `name`, labelled by the
/// string members of the JSON object `labels` in the order the metric registers its labels. Goes through [`crate::metrics::bump_by`],
/// so a count made outside the daemon is dropped, and an unregistered name is ignored.
pub fn metric_add(name: &str, labels: &str, by: f64) {
    if !by.is_finite() || by < 0.0 {
        return;
    }
    // A released fallback may predate the script's counter. The label lookup
    // precedes bump_by's registration check, so it too must tolerate absence.
    let Some(metric) = defaults::raw_if_shipped(&format!("metric.{name}")) else { return };
    let obj: serde_json::Map<String, serde_json::Value> = serde_json::from_str(labels).unwrap_or_default();
    let order = metric.get("labels").map(|v| v.strings().into_iter().map(str::to_string).collect::<Vec<_>>()).unwrap_or_default();
    let pairs: Vec<(String, String)> = order.iter().filter_map(|l| obj.get(l).and_then(|v| v.as_str()).map(|v| (l.clone(), v.to_string()))).collect();
    let refs: Vec<(&str, &str)> = pairs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    crate::metrics::bump_by(name, &refs, by as u64);
}

#[test]
fn script_metrics_absent_from_an_older_registry_are_ignored() {
    let name = "unregistered_script_counter";
    assert!(!crate::metrics::is_registered(name));
    metric_add(name, "{}", 1.0);
    assert_eq!(crate::metrics::bumped_on_this_thread(name, &[]), 0);
}

/// `tailLines(path, windowBytes, lineMax)`: the last `windowBytes` (clamped to `script.tail_max_bytes`) of a file as lines, the
/// partial first line dropped when the window starts inside the file: JSON `{"lines":[[offset, text|null], ...]}`, `offset` the
/// byte position of the line in the file; `text` is `null` for a line over `lineMax` bytes (never stored) or not valid UTF-8.
/// `null` when the file cannot be read.
pub fn tail_lines(path: &str, window: f64, line_max: f64) -> Option<String> {
    // the answer is written as the lines are read: no list of values beside the text (the window was held three times over)
    let mut out: Vec<u8> = br#"{"lines":["#.to_vec();
    let mut first = true;
    range_scan(path, None, window, line_max, ReadMode::RawTail, usize::MAX, |at, text| {
        if !std::mem::take(&mut first) {
            out.push(b',');
        }
        crate::discard::harmless(serde_json::to_writer(&mut out, &(at, text))); // keep: a write into a Vec cannot fail
        true
    })?;
    out.extend_from_slice(b"]}");
    String::from_utf8(out).ok()
}

/// `tailEntries(path, windowBytes, lineMax, keep, maxLines)`: the newest `maxLines` conversation rows of [`tail_lines`], each parsed as JSON by the engine and cut down
/// to the parts `keep` names, so a script reads a large transcript window without parsing (or even receiving) the tool output
/// it never looks at. `keep` is JSON text: a list of paths, each a list of object keys, `"*"` standing for every element of an
/// array; a value at the end of a path is kept whole when it is not an object or an array (an object or array there keeps only
/// what longer paths name, else it is empty). JSON `{"lines":[[offset, value], ...], "dropped": n, "droppedUnread": m}` (`n`
/// older lines of the window left out, `m` of them over `lineMax` or not UTF-8), `value`:
/// `null` (over `lineMax` or not UTF-8, as `tailLines`), `0` (a blank line, or JSON that is not an object), the cut-down object,
/// or the line's own TEXT when the engine's parser refused it, so the script parses that line itself and reads exactly what
/// JavaScript reads (a lone surrogate escape, nesting deeper than the parser allows). `null` when the file cannot be read or
/// `keep` is not a list of paths.
pub fn tail_entries(path: &str, window: f64, line_max: f64, keep: &str, max_lines: f64) -> Option<String> {
    let trie = KeepNode::parse(keep)?;
    let max_lines = if max_lines.is_finite() && max_lines >= 1.0 { max_lines as usize } else { usize::MAX };
    // Keep only the newest `max_lines` conversation rows and count older ones (`dropped`, and `droppedUnread`
    // for those that were over `lineMax` or not UTF-8)
    let mut ring: std::collections::VecDeque<(u64, serde_json::Value, bool)> = std::collections::VecDeque::new();
    let (mut dropped, mut dropped_unread) = (0u64, 0u64);
    // each line is cut down to `keep` as it is read (never parsed into a tree, never kept as text), so the window is not held
    range_scan(path, None, window, line_max, ReadMode::TailEntries, usize::MAX, |at, text| {
        let unread = text.is_none();
        let v = project_line(&trie, text);
        if ring.len() == max_lines
            && let Some((_, _, old_unread)) = ring.pop_front()
        {
            dropped += 1;
            dropped_unread += u64::from(old_unread);
        }
        ring.push_back((at, v, unread));
        true
    })?;
    let lines: Vec<serde_json::Value> = ring.into_iter().map(|(at, v, _)| serde_json::json!([at, v])).collect();
    Some(serde_json::json!({ "lines": lines, "dropped": dropped, "droppedUnread": dropped_unread }).to_string())
}

/// The paths of a `tailEntries` projection, as a tree.
#[derive(Default)]
pub struct KeepNode {
    kids: std::collections::BTreeMap<String, KeepNode>,
}

impl KeepNode {
    /// Parse a keep list (test seam, #848).
    pub fn parse(keep: &str) -> Option<KeepNode> {
        let paths: Vec<Vec<String>> = serde_json::from_str(keep).ok()?;
        let mut root = KeepNode::default();
        for p in paths {
            let mut at = &mut root;
            for k in p {
                at = at.kids.entry(k).or_default();
            }
        }
        Some(root)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    /// Projects the kept fields of a map into a JSON object.
    pub fn project_object(&self, m: &serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
        let mut out = serde_json::Map::new();
        for (k, kid) in &self.kids {
            if let Some(v) = m.get(k) {
                out.insert(k.clone(), kid.project(v));
            }
        }
        serde_json::Value::Object(out)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    fn project(&self, v: &serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(m) => self.project_object(m),
            serde_json::Value::Array(a) => match self.kids.get("*") {
                Some(kid) => serde_json::Value::Array(a.iter().map(|x| kid.project(x)).collect()),
                None => serde_json::Value::Array(Vec::new()),
            },
            other => other.clone(),
        }
    }
}

/// Raw-line readers only need the outer type. Outside a candidate row keep the
/// existing raw fast path, including the caller's parser fallback. A JSON escape
/// can hide part of the type, and a nested type or literal mention is not enough.
pub(super) struct ReplayRows {
    types: Vec<&'static str>,
    projection: KeepNode,
}

impl ReplayRows {
    pub(super) fn new() -> Self {
        let mut projection = KeepNode::default();
        projection.kids.insert("type".into(), KeepNode::default());
        Self { types: defaults::list("taskstate.skipped_row_types"), projection }
    }

    fn candidate(&self, line: &str) -> bool {
        if self.types.iter().any(|ty| line.contains(ty)) {
            return true;
        }
        // JSON also permits short escapes for these characters.
        if self.types.iter().any(|ty| {
            ty.chars().any(|c| match c {
                '"' => line.contains(r#"\""#),
                '\\' => line.contains(r"\\"),
                '/' => line.contains(r"\/"),
                '\n' => line.contains(r"\n"),
                '\r' => line.contains(r"\r"),
                '\t' => line.contains(r"\t"),
                '\u{0008}' => line.contains(r"\b"),
                '\u{000c}' => line.contains(r"\f"),
                _ => false,
            })
        }) {
            return true;
        }
        // A Unicode escape can hide a UTF-16 unit of a skipped type. ANSI
        // output (\u001b) alone needs no second JSON pass.
        line.split(r"\u")
            .skip(1)
            .filter_map(|rest| u16::from_str_radix(rest.get(..4)?, 16).ok())
            .any(|unit| self.types.iter().any(|ty| ty.encode_utf16().any(|u| u == unit)))
    }

    pub(super) fn contains(&self, line: &str) -> bool {
        if !self.candidate(line) {
            return false;
        }
        self.projection.project_str(line).is_ok_and(|row| row.is_some_and(|v| !crate::transcript::jsonl::is_conversation_row(&v)))
    }
}

#[cfg(test)]
#[test]
fn replay_rows_only_probe_escapes_that_can_spell_the_skipped_type() {
    let rows = ReplayRows::new();
    assert!(!rows.candidate(r#"{"type":"assistant","output":"\u001b[33mtext\u001B[0m"}"#));
    assert!(rows.contains(r#"{"type":"api\u002Drequest-blob"}"#));
    assert!(rows.contains(r#"{"\u0074ype":"\u0061pi-request-blob"}"#));
    assert!(!rows.contains(r#"{"output":{"type":"\u0061pi-request-blob"}}"#));
}

/// One line of a `tailEntries` / `rangeEntries` answer: `null` for a line the reader skipped, `0` for a blank line or JSON that is not
/// an object, the cut-down object, or the line's own text when the parser refused it.
fn project_line(trie: &KeepNode, text: Option<String>) -> serde_json::Value {
    match text {
        None => serde_json::Value::Null,
        Some(t) if t.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')) => serde_json::json!(0),
        Some(t) => match trie.project_str(&t) {
            Ok(Some(v)) => v,
            Ok(None) => serde_json::json!(0),
            Err(_) => serde_json::Value::String(t),
        },
    }
}

impl KeepNode {
    /// The line's object cut down to this tree, read straight from the text: the parts the tree does not name are skipped with
    /// `IgnoredAny` (never built, never copied), so a multi-megabyte tool result costs the line text and nothing beside it.
    /// `Ok(None)` when the JSON is not an object; `Err` when the parser refuses the text (as a full parse would).
    pub fn project_str(&self, text: &str) -> Result<Option<serde_json::Value>, serde_json::Error> {
        use serde::de::DeserializeSeed;
        // only an object is cut down; any other JSON reads as nothing, and is rare enough to take the plain parse
        if !text.trim_start_matches([' ', '\t', '\n', '\r']).starts_with('{') {
            return serde_json::from_str::<serde_json::Value>(text).map(|_| None);
        }
        let mut de = serde_json::Deserializer::from_str(text);
        let v = Cut { node: self }.deserialize(&mut de)?;
        de.end()?;
        Ok(Some(v))
    }
}

/// A value read through a `keep` tree: [`KeepNode::project`] without the tree of values.
struct Cut<'a> {
    node: &'a KeepNode,
}

impl<'de> serde::de::DeserializeSeed<'de> for Cut<'_> {
    type Value = serde_json::Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Cut<'_> {
    type Value = serde_json::Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any JSON value")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
        Ok(v.into())
    }
    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> {
        Ok(serde_json::Number::from_f64(v).map_or(serde_json::Value::Null, serde_json::Value::Number))
    }
    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
        Ok(serde_json::Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }
    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(serde_json::Value::Null)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        match self.node.kids.get("*") {
            Some(kid) => {
                let mut out = Vec::new();
                while let Some(v) = seq.next_element_seed(Cut { node: kid })? {
                    out.push(v);
                }
                Ok(serde_json::Value::Array(out))
            }
            None => {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(serde_json::Value::Array(Vec::new()))
            }
        }
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out = serde_json::Map::new();
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            match self.node.kids.get(key.as_ref()) {
                // a repeated key keeps its last value, as the full parse does
                Some(kid) => {
                    let v = map.next_value_seed(Cut { node: kid })?;
                    out.insert(key.into_owned(), v);
                }
                None => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        Ok(serde_json::Value::Object(out))
    }
}

/// `rangeEntries(path, from, windowBytes, lineMax, keep, maxLines)`: an incremental forward read. The whole lines from byte `from`
/// (a line start a previous call returned as `next`) on, at most `windowBytes` (clamped to `script.tail_max_bytes`) and `maxLines`
/// of them, each parsed and cut down to `keep` as [`tail_entries`] does; a line over `lineMax` bytes is never buffered (`null`).
/// When more than the window was appended since `from`, the read jumps to the last window (`jumped`, its partial first line
/// dropped), so one call never reads more than the window. A last line with no newline yet is left for the next call. `from`
/// below 0 reads the last window (as `tailEntries`). JSON `{"lines":[[offset, value], ...], "start", "next", "size", "jumped",
/// "shrunk", "read", "peak"}`: `next` the offset to pass next time, `shrunk` true (nothing read) when `from` is past the end of
/// the file (rewritten: start again), `read` the bytes consumed excluding replays, `peak` the largest line buffer held. `null` when the file cannot
/// be read or `keep` is not a list of paths.
pub fn range_entries(path: &str, from: f64, window: f64, line_max: f64, keep: &str, max_lines: f64) -> Option<String> {
    let trie = KeepNode::parse(keep)?;
    let max_lines = if max_lines.is_finite() && max_lines >= 1.0 { max_lines as usize } else { usize::MAX };
    let from = if from.is_finite() && from >= 0.0 { Some(from as u64) } else { None };
    let mut lines: Vec<serde_json::Value> = Vec::new();
    let info = range_scan(path, from, window, line_max, ReadMode::RangeEntries, max_lines, |at, text| {
        let v = project_line(&trie, text);
        lines.push(serde_json::json!([at, v]));
        true
    })?;
    Some(
        serde_json::json!({ "lines": lines, "start": info.start, "next": info.next, "size": info.size, "jumped": info.jumped,
            "shrunk": info.shrunk, "read": info.next.saturating_sub(info.start) - info.replay_bytes, "peak": info.peak })
        .to_string(),
    )
}

/// Where a [`range_scan`] read: its first byte, the offset after its last whole line, the file size, whether it jumped past
/// unread bytes or found the file shorter than `from`, and the largest line buffer it held (bytes).
struct ScanInfo {
    replay_bytes: u64,
    start: u64,
    next: u64,
    size: u64,
    jumped: bool,
    shrunk: bool,
    peak: usize,
}

enum ReadMode {
    RawTail,
    TailEntries,
    RangeEntries,
    FullLines,
}

/// The bounded line reader: from `from` (else the last window), at most `window` bytes and `max_lines` lines; a line over
/// `line_max` is never buffered in full. Entry reads skip configured replays, raw reads keep all lines.
/// Tail reads include the last line without a newline. A forward read leaves it for the next call.
fn range_scan(
    path: &str,
    from: Option<u64>,
    window: f64,
    line_max: f64,
    mode: ReadMode,
    max_lines: usize,
    mut each: impl FnMut(u64, Option<String>) -> bool,
) -> Option<ScanInfo> {
    use std::io::{Read, Seek, SeekFrom};
    let cap = defaults::num("script.tail_max_bytes");
    let window = if window.is_finite() && window > 0.0 { (window as u64).min(cap) } else { cap };
    let line_max = if line_max.is_finite() && line_max > 0.0 { line_max as usize } else { usize::MAX / 2 };
    let _turn = crate::transcript::scan::permit();
    let mut f = crate::fsgate::open(Path::new(path)).ok()?;
    let size = f.metadata().ok()?.len();
    if let Some(at) = from
        && at > size
    {
        return Some(ScanInfo { replay_bytes: 0, start: at, next: at, size, jumped: false, shrunk: true, peak: 0 });
    }
    let (start, jumped) = match from {
        _ if matches!(mode, ReadMode::FullLines) => (0, false),
        Some(at) if size - at > window => (size - window, true),
        Some(at) => (at, false),
        None => (size.saturating_sub(window), false),
    };
    // a forward read starting on a line boundary keeps its first line; a tail window or a jump drops the partial one
    let mut first = match from {
        None => start > 0,
        Some(_) if start == 0 => false,
        Some(_) => {
            let mut b = [0u8];
            f.seek(SeekFrom::Start(start - 1)).ok()?;
            f.read_exact(&mut b).ok()?;
            b[0] != b'\n'
        }
    };
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut replay_bytes = 0u64;
    let mut r = std::io::BufReader::with_capacity(defaults::num("script.tail_buf_bytes") as usize, f.take(size - start));
    let mut offset = start;
    let mut buf: Vec<u8> = Vec::new();
    let partial_last = !matches!(mode, ReadMode::RangeEntries);
    let replays = matches!(mode, ReadMode::TailEntries | ReadMode::RangeEntries).then(ReplayRows::new);
    let (mut peak, mut emitted) = (0usize, 0usize);
    loop {
        if emitted >= max_lines {
            break;
        }
        buf.clear();
        let mut total = 0usize;
        let (mut over, mut replay, mut ended) = (false, false, false);
        let mut projected = None;
        loop {
            let chunk = std::io::BufRead::fill_buf(&mut r).ok()?;
            if chunk.is_empty() {
                break;
            }
            let (take, found) = match chunk.iter().position(|b| *b == b'\n') {
                Some(i) => (i + 1, true),
                None => (chunk.len(), false),
            };
            if !over && buf.len() + take > line_max.saturating_add(1) {
                over = true;
                if !first && let Some(filter) = &replays {
                    let mut tail = super::replay::RowTail { reader: &mut r, bytes: 0, ended: false };
                    replay = super::replay::oversized(&filter.types, &buf, &mut tail, line_max)?;
                    total += tail.bytes;
                    ended = tail.ended;
                    break;
                }
                if matches!(mode, ReadMode::FullLines) {
                    let mut tail = super::replay::RowTail { reader: &mut r, bytes: 0, ended: false };
                    projected = super::replay::oversized_rollout(&buf, &mut tail, line_max)?;
                    total += tail.bytes;
                    ended = tail.ended;
                    break;
                }
                buf.clear();
            }
            total += take;
            ended = found;
            if !over {
                buf.extend_from_slice(chunk.get(..take).unwrap_or_default());
                peak = peak.max(buf.capacity());
            }
            std::io::BufRead::consume(&mut r, take);
            if found {
                break;
            }
        }
        if total == 0 {
            break;
        }
        let at = offset;
        if !partial_last && !ended && at + total as u64 >= size {
            break; // a line still being written: the next read starts at it
        }
        offset += total as u64;
        if replay {
            replay_bytes += total as u64;
            continue;
        }
        if first {
            first = false; // the window starts inside a line: that partial line is not a line
            continue;
        }
        if !over && buf.last() == Some(&b'\n') {
            buf.pop();
        }
        let text = if over { projected } else { String::from_utf8(std::mem::take(&mut buf)).ok() };
        // Advance the physical cursor even for a replay, but spend no output
        // slot and never evict a real entry from the tail ring.
        if let (Some(filter), Some(line)) = (&replays, &text)
            && filter.contains(line)
        {
            replay_bytes += total as u64;
            continue;
        }
        emitted += 1;
        if !each(at, text) {
            break;
        }
    }
    // Count bytes actually fetched, including buffered read-ahead and the boundary probe.
    // The logical cursor still advances over replays without charging them to the caller.
    let fetched = size - start - r.get_ref().limit() + u64::from(from.is_some() && start > 0);
    if fetched > 0 {
        crate::load::note_scan(fetched);
    }
    Some(ScanInfo { replay_bytes, start, next: offset, size, jumped, shrunk: false, peak })
}

/// `deadlineLeftMs()`: milliseconds left of the request the engine is answering (the caller is not waiting past it), or `null`
/// outside a daemon request. A script that would start a slow step checks it first.
pub fn deadline_left_ms() -> Option<f64> {
    crate::deadline::remaining().map(|d| d.as_millis() as f64)
}

thread_local! {
    /// The last program `exec` tried on this thread gave no answer.
    static EXEC_UNANSWERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `execUnanswered()`: whether the last `exec` was tried and gave no answer (out of time, not started, or its output not
/// complete), which says nothing about what it would have found. A place macOS keeps the engine from is not one: a retry changes
/// nothing there, and the git check names that place itself (`git.msg_repo_blocked`).
pub fn exec_unanswered() -> bool {
    EXEC_UNANSWERED.with(std::cell::Cell::get)
}

/// Take one of the `script.exec_max_calls` host runs this script call may start (`ah.exec` and `ah.harness.run` share it): false when spent.
pub fn take_exec_budget() -> bool {
    EXECS.with(|c| {
        let mut c = c.borrow_mut();
        *c += 1;
        *c <= defaults::num("script.exec_max_calls")
    })
}

/// `exec(prog, args, cwd, envPairs, timeoutMs)`: run one allow-listed program (`script.exec_programs`, a bare name, or the absolute
/// path of the native probe, see the admission below) with the
/// request's environment (never the daemon's) plus `envPairs` (`[k, v, k, v, ...]`) on top, in `cwd` when given, through the
/// engine's bounded runner (own process group, killed at the timeout, output drained while it runs, no stdin). The timeout is
/// clamped to `script.exec_timeout_max_ms` and the request/check host-call share; one absolute deadline covers spawn, wait
/// and output collection. At most `script.exec_max_calls` runs per script call, each stream is cut at
/// `script.exec_output_max_bytes` (`truncated`). Result as JSON text: `{"status":n|null,"stdout":s,"stderr":s,"truncated":b}`;
/// `null` when the program is not allowed, the budget is spent, or it could not be started, ran past its timeout or its output
/// could not be collected (no answer is better than a partial one).
pub fn exec(prog: &str, args: &[String], cwd: Option<&str>, env_pairs: &[String], timeout_ms: f64) -> rquickjs::Result<String> {
    // an ABSOLUTE program is the native probe the child gate's own PATH search found: admitted only when it is named like
    // `devswarm_gates.cg_probe_program` (itself allow-listed) and is an executable regular file; it runs as is, never searched again
    EXEC_UNANSWERED.with(|c| c.set(false)); // a run refused below was not tried
    let absolute = prog.starts_with('/');
    let allowed = if absolute {
        let probe = defaults::text("devswarm_gates.cg_probe_program");
        defaults::list("script.exec_programs").contains(&probe)
            && std::path::Path::new(prog).file_name().is_some_and(|n| n == probe)
            && crate::proc::is_exec(prog)
    } else {
        defaults::list("script.exec_programs").contains(&prog)
    };
    if !allowed {
        return Ok("null".into());
    }
    if !take_exec_budget() {
        return Ok("null".into());
    }
    let base = with_settings(|st| st.env.clone())?;
    let path = env_pairs
        .as_chunks::<2>()
        .0
        .iter()
        .rev()
        .find(|kv| kv.first().is_some_and(|k| k == "PATH"))
        .and_then(|kv| kv.get(1))
        .map(String::as_str)
        .or(base.get("PATH").map(String::as_str));
    let program = if absolute { prog.to_string() } else { crate::proc::resolve_git(prog, path) };
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).env_clear();
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    for (k, v) in &base {
        cmd.env(k, v);
    }
    for kv in env_pairs.as_chunks::<2>().0 {
        cmd.env(&kv[0], &kv[1]);
    }
    let started = std::time::Instant::now();
    let cap_ms = defaults::num("script.exec_timeout_max_ms");
    let scale = defaults::num("script.exec_timeout_scale").max(1);
    let asked = if timeout_ms.is_finite() && timeout_ms > 0.0 { (timeout_ms as u64).min(cap_ms) } else { cap_ms };
    let ms = asked.saturating_mul(scale);
    let until = started + crate::deadline::lookup_share(std::time::Duration::from_millis(ms));
    let ran = crate::proc::run_by(cmd, prog, until, defaults::millis("script.exec_poll_ms"));
    credit_blocking(started);
    EXEC_UNANSWERED.with(|c| c.set(ran.as_ref().is_err_and(|e| !matches!(e, crate::proc::Error::Blocked))));
    let Ok(o) = ran else { return Ok("null".into()) };
    let cap = defaults::num("script.exec_output_max_bytes") as usize;
    let truncated = o.stdout.len() > cap || o.stderr.len() > cap;
    let cut = |b: &[u8]| crate::checks::guardkit::text::lossy_owned(b[..b.len().min(cap)].to_vec());
    Ok(serde_json::json!({"status": o.status.code(), "stdout": cut(&o.stdout), "stderr": cut(&o.stderr), "truncated": truncated}).to_string())
}

/// `realpath(p)`: the canonical path, or `null`; a path with a lone surrogate is looked up as Node would encode it.
fn realpath_js<'js>(ctx: Ctx<'js>, p: rquickjs::String<'js>) -> rquickjs::Result<Option<String>> {
    let p = well_formed(&ctx, &p)?;
    Ok(std::fs::canonicalize(p).ok().map(|r| r.to_string_lossy().into_owned()))
}

/// `pathRelative(from, to)` over strings that may hold a lone surrogate (see [`well_formed`]).
fn path_relative_js<'js>(ctx: Ctx<'js>, a: rquickjs::String<'js>, b: rquickjs::String<'js>) -> rquickjs::Result<String> {
    Ok(paths::relative(&well_formed(&ctx, &a)?, &well_formed(&ctx, &b)?))
}

/// `pathResolve(base, rel)` over strings that may hold a lone surrogate (see [`well_formed`]).
fn path_resolve_js<'js>(ctx: Ctx<'js>, a: rquickjs::String<'js>, b: rquickjs::String<'js>) -> rquickjs::Result<String> {
    Ok(paths::resolve(&well_formed(&ctx, &a)?, &well_formed(&ctx, &b)?))
}

/// The text of a JavaScript string as Rust sees it: a lone surrogate (which no UTF-8 string can hold) becomes U+FFFD, which is
/// what Node writes when it encodes such a string into a path.
fn well_formed<'js>(ctx: &Ctx<'js>, s: &rquickjs::String<'js>) -> rquickjs::Result<String> {
    if let Ok(t) = s.to_string() {
        return Ok(t);
    }
    let proto: Object = ctx.globals().get::<_, Object>("String")?.get("prototype")?;
    let fix: Function = proto.get("toWellFormed")?;
    let fixed: rquickjs::String = fix.call((rquickjs::function::This(s.clone()),))?;
    fixed.to_string()
}

/// The user's home as the passwd database has it.
fn passwd_home() -> Option<String> {
    crate::checks::spawnctx::passwd_home()
}

// Keep the native registration name, never the JS caller's function name or arguments.
// Forward the original conversion and arity checks without a second JS call.
struct Named<F>(&'static str, F);

impl<'js, P, F: rquickjs::function::IntoJsFunc<'js, P>> rquickjs::function::IntoJsFunc<'js, P> for Named<F> {
    fn param_requirements() -> rquickjs::function::ParamRequirement {
        F::param_requirements()
    }

    fn call<'a>(&self, params: rquickjs::function::Params<'a, 'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
        let _host = crate::deadline::host_call(self.0);
        self.1.call(params)
    }
}

/// Register an ahHost callback and publish its static name while it runs.
pub fn bind<'js, P, F>(ctx: &Ctx<'js>, host: &Object<'js>, name: &'static str, f: F) -> rquickjs::Result<()>
where
    F: rquickjs::function::IntoJsFunc<'js, P> + 'js,
{
    host.set(name, Function::new::<P, _>(ctx.clone(), Named(name, f))?)
}

/// Install `ahHost` in a fresh context.
pub fn install(c: &Ctx<'_>) -> rquickjs::Result<()> {
    let h = Object::new(c.clone())?;
    bind(c, &h, "cfg", |key: String| -> rquickjs::Result<String> { Ok(entry(&key)?.value.to_json().to_string()) })?;
    // `cfgGen(hits, misses)`: the generation; the optional counts are the previous check call's `ah.cfg` / `ah.settings` memo hits and
    // misses, folded into `cfg_cache{result}` here so counting them costs no host call of its own
    bind(c, &h, "cfgGen", |hits: rquickjs::function::Opt<f64>, misses: rquickjs::function::Opt<f64>| {
        for (n, key) in [(hits.0, "recent_tel.cfg_hit"), (misses.0, "recent_tel.cfg_miss")] {
            if let Some(n) = n.filter(|n| *n >= 1.0 && crate::metrics::recent_on()) {
                crate::metrics::bump_by("cfg_cache", &[("result", defaults::text(key))], n as u64);
            }
        }
        defaults::generation() as f64
    })?;
    bind(c, &h, "now", now_ms)?;
    bind(c, &h, "commit", lift_deadline)?;
    bind(c, &h, "cfgNum", |key: String| -> rquickjs::Result<f64> {
        entry(&key)?.value.as_integer().ok_or_else(|| err("cfgNum", defaults::render("script.msg_not_number", &[("key", &key)])))?;
        Ok(defaults::num(&key) as f64)
    })?;
    bind(c, &h, "settingBool", |key: String| -> rquickjs::Result<bool> {
        let e = entry(&key)?;
        with_settings(|st| settings::get_bool(st, &e.value))
    })?;
    bind(c, &h, "skipped", |guard: String| -> rquickjs::Result<bool> { with_settings(|st| settings::is_skipped(st, &guard)) })?;
    bind(c, &h, "isFile", |p: String| std::fs::metadata(p).is_ok_and(|m| m.is_file()))?;
    bind(c, &h, "readText", |p: String, max: f64| -> Option<String> {
        let cap = defaults::num("script.read_max_bytes");
        let n = if max.is_finite() && max > 0.0 { (max as u64).min(cap) } else { cap };
        use std::os::unix::fs::OpenOptionsExt;
        let flags = libc::O_NONBLOCK | libc::O_NOCTTY;
        let f = crate::fsgate::open_with(Path::new(&p), std::fs::OpenOptions::new().read(true).custom_flags(flags)).ok()?;
        f.metadata().ok().filter(std::fs::Metadata::is_file)?;
        let mut buf = Vec::new();
        f.take(n).read_to_end(&mut buf).ok()?;
        Some(crate::checks::guardkit::text::lossy_owned(buf))
    })?;
    bind(c, &h, "env", |name: String| -> rquickjs::Result<Option<String>> { with_settings(|st| st.env.get(&name).cloned()) })?;
    bind(c, &h, "settingEnum", |key: String| -> rquickjs::Result<String> {
        let e = entry(&key)?;
        with_settings(|st| settings::get_enum(st, &e.value))
    })?;
    bind(c, &h, "settingNumStrict", |key: String| -> rquickjs::Result<f64> {
        let e = entry(&key)?;
        with_settings(|st| settings::get_num(st, &e.value))
    })?;
    bind(c, &h, "settingStr", |key: String| -> rquickjs::Result<String> {
        let e = entry(&key)?;
        with_settings(|st| settings::get_string(st, &e.value))
    })?;
    bind(c, &h, "settingNumOverridden", |key: String| -> rquickjs::Result<bool> {
        let e = entry(&key)?;
        with_settings(|st| settings::number_overridden(st, &e.value))
    })?;
    bind(c, &h, "settingNum", |key: String| -> rquickjs::Result<f64> {
        let e = entry(&key)?;
        with_settings(|st| settings::get_number(st, &e.value))
    })?;
    bind(c, &h, "fileSize", |p: String| std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file).map(|m| m.len() as f64))?;
    bind(c, &h, "diskSpace", |p: String| disk_space(&p))?;
    bind(c, &h, "passwdHome", passwd_home)?;
    bind(c, &h, "useHome", |home: String| -> rquickjs::Result<bool> {
        if !paths::is_absolute(&home) {
            return Ok(false);
        }
        CALL.with(|c| c.borrow_mut().as_mut().map(|st| st.home = home)).ok_or_else(|| err("useHome", defaults::text("script.msg_no_request")))?;
        Ok(true)
    })?;
    bind(c, &h, "realpath", realpath_js)?;
    bind(c, &h, "pathResolve", path_resolve_js)?;
    bind(c, &h, "writeAtomic", |rel: String, text: String, leave_temp: Option<bool>| -> rquickjs::Result<bool> {
        let home = with_settings(|st| st.home.clone())?;
        write_atomic_with(&home, &rel, &text, leave_temp.unwrap_or(false))
    })?;
    bind(c, &h, "stateRead", |rel: String| -> rquickjs::Result<Option<String>> {
        let home = with_settings(|st| st.home.clone())?;
        state_read(&home, &rel)
    })?;
    bind(c, &h, "stateRemove", |rel: String| -> rquickjs::Result<bool> {
        let home = with_settings(|st| st.home.clone())?;
        state_remove(&home, &rel)
    })?;
    bind(c, &h, "stateSweep", |dir: String, prefix: String, age: f64, max: f64| -> rquickjs::Result<f64> {
        let home = with_settings(|st| st.home.clone())?;
        state_sweep(&home, &dir, &prefix, age, max)
    })?;
    bind(c, &h, "appendFile", |rel: String, text: String| -> rquickjs::Result<bool> {
        let home = with_settings(|st| st.home.clone())?;
        append_file(&home, &rel, &text)
    })?;
    // documented in the table above but not installed by the host API commit
    bind(c, &h, "stateRead", |rel: String| -> rquickjs::Result<Option<String>> {
        let home = with_settings(|st| st.home.clone())?;
        state_read(&home, &rel)
    })?;
    bind(c, &h, "stateRemove", |rel: String| -> rquickjs::Result<bool> {
        let home = with_settings(|st| st.home.clone())?;
        state_remove(&home, &rel)
    })?;
    bind(c, &h, "stateSweep", |dir: String, prefix: String, age: f64, max: f64| -> rquickjs::Result<f64> {
        let home = with_settings(|st| st.home.clone())?;
        state_sweep(&home, &dir, &prefix, age, max)
    })?;
    bind(c, &h, "lockAcquire", |rel: String, group: String, wait: Option<f64>| -> rquickjs::Result<Option<f64>> {
        let home = with_settings(|st| st.home.clone())?;
        lock_acquire(&home, &rel, &group, wait)
    })?;
    bind(c, &h, "flockAcquire", |rel: String, group: String, wait: Option<f64>| -> rquickjs::Result<Option<f64>> {
        let home = with_settings(|st| st.home.clone())?;
        flock_acquire(&home, &rel, &group, wait)
    })?;
    bind(c, &h, "lockRelease", |id: f64| lock_release(id))?;
    bind(c, &h, "fenceSweep", |rel: String, infix: String| -> rquickjs::Result<f64> {
        let home = with_settings(|st| st.home.clone())?;
        fence_sweep(&home, &rel, &infix)
    })?;
    bind(c, &h, "writeFenced", |rel: String, text: String, id: f64, infix: String, guard: Option<String>| -> rquickjs::Result<bool> {
        let home = with_settings(|st| st.home.clone())?;
        write_fenced(&home, &rel, &text, id, &infix, guard.as_deref())
    })?;
    bind(c, &h, "memory", memory)?;
    bind(c, &h, "agents", |p: String| agents(&p))?;
    bind(c, &h, "trackedAgents", |s: String, p: String, d: String| tracked_agents(&s, &p, &d))?;
    bind(c, &h, "agentsWindow", |p: String| agents_window(&p))?;
    bind(c, &h, "repoContext", |d: String, anc: Option<bool>| -> rquickjs::Result<String> { repo_context(&d, anc.unwrap_or(true)) })?;
    bind(c, &h, "scrubSecrets", |t: String| crate::jev::scrub::scrub_secrets(&t))?;
    bind(c, &h, "cfgLive", |k: String| -> rquickjs::Result<String> { cfg_live(&k) })?;
    bind(c, &h, "cfgProject", |k: String, cwd: String| -> rquickjs::Result<String> { cfg_project(&k, &cwd) })?;
    bind(c, &h, "now", now_ms)?; // documented (`ah.clock.now()`) but not installed by the host API commit
    bind(c, &h, "sha1", |t: String| crate::checks::replykit::io::sha1_hex(&t))?;
    bind(c, &h, "sha256", |t: String| {
        ring::digest::digest(&ring::digest::SHA256, t.as_bytes()).as_ref().iter().map(|x| format!("{x:02x}")).collect::<String>()
    })?;
    bind(c, &h, "ownerNamed", |t: String| owner_named(&t))?;
    bind(c, &h, "tailLines", |p: String, w: f64, l: f64| unless_cut(tail_lines(&p, w, l)))?;
    bind(c, &h, "scanLines", |p: String, each: Function<'_>| -> rquickjs::Result<bool> {
        let mut accepted = Ok(true);
        let limit = defaults::num("script.read_max_bytes") as f64;
        let info = range_scan(&p, None, 0.0, limit, ReadMode::FullLines, usize::MAX, |_, text| {
            accepted = match text {
                Some(line) => each.call::<_, bool>((line,)),
                None => Ok(false),
            };
            matches!(accepted, Ok(true))
        });
        Ok(accepted? && info.is_some_and(|scan| scan.next == scan.size))
    })?;
    bind(c, &h, "tailEntries", |p: String, w: f64, l: f64, k: String, m: f64| tail_entries(&p, w, l, &k, m))?;
    bind(c, &h, "rangeEntries", |p: String, from: f64, w: f64, l: f64, k: String, m: f64| range_entries(&p, from, w, l, &k, m))?;
    bind(c, &h, "pruneState", |prefix: String, keep: Option<String>| -> rquickjs::Result<()> {
        let home = with_settings(|st| st.home.clone())?;
        crate::checks::replykit::io::prune_stale(&Path::new(&home).join(defaults::text("replykit.state_dir")), &prefix, keep.as_deref());
        Ok(())
    })?;
    // a case the script could not model exactly: counted per site as a stand-in (it went on with a stand-in value), or, with the second
    // argument `script.unable_abandoned`, as abandoned (it dropped the decision)
    bind(c, &h, "unable", |site: String, kind: rquickjs::function::Opt<String>| {
        let counter = if kind.0.as_deref() == Some(defaults::text("script.unable_abandoned")) {
            crate::obs::counters::Handback::Abandoned
        } else {
            crate::obs::counters::Handback::StandIn
        };
        crate::obs::counters::handback(counter, &format!("{}{site}", defaults::text("script.unable_prefix")))
    })?;
    // one advisory event for advisory kind `kind` (flagged, asked, confirmed, injected, suppressed, jev_error)
    bind(c, &h, "advisory", |kind: String, metric: String| crate::obs::counters::advisory(&kind, &metric))?;
    // add `by` to the registered counter `name` with the labels of the JSON object `labels` (an unregistered name is ignored)
    bind(c, &h, "metric", |name: String, labels: String, by: f64| metric_add(&name, &labels, by))?;
    // the recorded guard blocks of one session and of the latest other session, as JSON (`ui.banner`, `ui.sessionSummary`)
    bind(c, &h, "sessionBlocks", |session: String| session_blocks(&session))?;
    bind(c, &h, "log", |kind: String, text: String| crate::discard::note("script_log", &format!("{kind}: {text}")))?;
    bind(c, &h, "deadlineLeftMs", deadline_left_ms)?;
    bind(c, &h, "execUnanswered", exec_unanswered)?;
    bind(c, &h, "realpathEx", |p: String| realpath_ex(&p))?;
    bind(c, &h, "isDir", |p: String| std::fs::metadata(p).is_ok_and(|m| m.is_dir()))?;
    bind(c, &h, "lstat", |p: String| lstat(&p))?;
    bind(c, &h, "readdir", |p: String| readdir(&p))?;
    bind(c, &h, "fsBlocked", |p: String| fs_blocked(&p))?;
    bind(c, &h, "uid", || crate::checks::jsport::home::uid() as f64)?;
    bind(c, &h, "fileSha256", |p: String| file_sha256(&p))?;
    bind(c, &h, "readHeadHex", |p: String, n: f64| read_head_hex(&p, n))?;
    bind(c, &h, "readRangeHex", |p: String, from: f64, n: f64| read_range_hex(&p, from, n))?;
    bind(c, &h, "rangeSha1Hex", |p: String, from: f64, n: f64| range_sha1_hex(&p, from, n))?;
    bind(c, &h, "readlink", |p: String| std::fs::read_link(p).ok().map(|r| r.to_string_lossy().into_owned()))?;
    bind(c, &h, "exec", |prog: String, args: Vec<String>, cwd: Option<String>, env: Vec<String>, timeout: f64| -> rquickjs::Result<String> {
        exec(&prog, &args, cwd.as_deref(), &env, timeout)
    })?;
    bind(c, &h, "pathIsAbsolute", |p: String| paths::is_absolute(&p))?;
    bind(c, &h, "pathBasename", |p: String| paths::basename(&p).to_string())?;
    bind(c, &h, "pathJoin", |a: String, b: String| paths::join(&a, &b))?;
    bind(c, &h, "pathResolveAbs", |p: String| paths::resolve_abs(&p))?;
    bind(c, &h, "pathRelative", path_relative_js)?;
    bind(c, &h, "reTest", |src: String, flags: String, text: String| -> rquickjs::Result<bool> { with_re(&src, &flags, |re| re.is_match(&text)) })?;
    bind(c, &h, "reFind", |src: String, flags: String, text: String| -> rquickjs::Result<Option<Vec<i64>>> {
        with_re(&src, &flags, |re| re.find(&text).map(|m| vec![u16_at(&text, m.start()), u16_at(&text, m.end())]))
    })?;
    bind(c, &h, "reFindAll", |src: String, flags: String, text: String| -> rquickjs::Result<Vec<i64>> {
        with_re(&src, &flags, |re| {
            // offsets converted incrementally: one pass over the text, not one per match
            let (mut out, mut byte, mut unit) = (Vec::new(), 0usize, 0i64);
            for m in re.find_iter(&text) {
                unit += u16_at(&text[byte..], m.start() - byte);
                let start = unit;
                unit += u16_at(&text[m.start()..], m.end() - m.start());
                byte = m.end();
                out.extend([start, unit]);
            }
            out
        })
    })?;
    bind(c, &h, "turnText", |p: String, max: f64, hint: String| turn_text(&p, max.max(0.0) as u64, &hint))?;
    super::host_io::install(c, &h)?;
    super::host_tasks::install(c, &h)?;
    super::host_shell::install(c, &h)?;
    super::host_git::install(c, &h)?;
    super::host_proc::install(c, &h)?;
    super::host_spawn::install(c, &h)?;
    super::host_ts::install(c, &h)?;
    super::host_transcript::install(c, &h)?;
    for install in INSTALLERS.read().unwrap_or_else(|e| e.into_inner()).iter() {
        install(c, &h)?;
    }
    c.globals().set("ahHost", h)?;
    Ok(())
}

/// `{"current": n, "top": [[rule, n], ..], "last": n}`: blocks recorded for `session`, its most frequent rules, and the block
/// count of the session that started before it (0 when it had none, or none is known). Sessions are known from their own
/// start records (`guard_rules.sessions_key`, written here on the first call for a session), not from block rows, so a
/// session without a block is still the previous one. Empty counts when the telemetry store cannot be opened.
fn session_blocks(session: &str) -> String {
    let days = defaults::num("guard_rules.blocks_window_days");
    let since = crate::health::now_ms().saturating_sub(days.saturating_mul(defaults::num("web.query_day_ms")));
    let rows = crate::telemetry::cli::open_existing().map(|t| t.blocks(since, defaults::num("guard_rules.blocks_limit") as usize)).unwrap_or_default();
    let marks = with_settings(|st| crate::checks::guardkit::state::FileState::new(&st.home))
        .ok()
        .flatten()
        .map(|s| touch_session(&s, session, crate::health::now_ms()))
        .unwrap_or_default();
    session_counts(&rows, &marks, session)
}

/// Record `session`'s start (first sight wins) in the bounded session list and answer the list as `(session, start_ms)`.
fn touch_session(store: &dyn crate::checks::guardkit::state::SessionState, session: &str, now: u64) -> Vec<(String, u64)> {
    let (ns, key) = (defaults::text("guard_rules.sessions_ns"), defaults::text("guard_rules.sessions_key"));
    let keep = defaults::num("guard_rules.sessions_keep") as usize;
    let mut out = Vec::new();
    store.update(ns, key, &mut |cur| {
        let mut list: Vec<(String, u64)> = cur.and_then(|c| serde_json::from_str(c).ok()).unwrap_or_default();
        if !session.is_empty() && !list.iter().any(|(s, _)| s == session) {
            list.push((session.to_string(), now));
        }
        if list.len() > keep {
            list.sort_by_key(|(_, t)| std::cmp::Reverse(*t));
            list.truncate(keep);
        }
        out = list.clone();
        serde_json::to_string(&list).ok()
    });
    out
}

/// The counts for `session`: its blocks and top rules, and the blocks of the latest session that started before it.
fn session_counts(rows: &[crate::storage::BlockRow], marks: &[(String, u64)], session: &str) -> String {
    let own_start = marks.iter().find(|(s, _)| s == session).map(|(_, t)| *t);
    let previous = marks.iter().filter(|(s, t)| s != session && own_start.is_none_or(|o| *t <= o)).max_by_key(|(_, t)| *t).map(|(s, _)| s.as_str());
    let mut per_rule: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    let (mut current, mut last) = (0u64, 0u64);
    for b in rows.iter().filter(|b| !b.session.is_empty()) {
        if b.session == session {
            current += 1;
            *per_rule.entry(b.rule.clone()).or_insert(0) += 1;
        } else if Some(b.session.as_str()) == previous {
            last += 1;
        }
    }
    let mut top: Vec<(String, u64)> = per_rule.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    serde_json::json!({"current": current, "top": top, "last": last}).to_string()
}

#[cfg(test)]
mod session_blocks_tests {
    use super::*;
    use crate::checks::guardkit::state::MemoryState;

    pub fn row(session: &str, rule: &str) -> crate::storage::BlockRow {
        crate::storage::BlockRow { session: session.into(), rule: rule.into(), ..Default::default() }
    }

    pub fn last(rows: &[crate::storage::BlockRow], marks: &[(String, u64)], me: &str) -> u64 {
        serde_json::from_str::<serde_json::Value>(&session_counts(rows, marks, me)).unwrap()["last"].as_u64().unwrap()
    }

    pub fn marks(v: &[(&str, u64)]) -> Vec<(String, u64)> {
        v.iter().map(|(s, t)| (s.to_string(), *t)).collect()
    }

    #[test]
    fn the_previous_session_is_the_one_that_started_last_even_with_no_block_rows() {
        // old = 3 blocks, mid = started later and had none, me = now: the banner says 0, not old's 3
        let rows = [row("old", "a"), row("old", "a"), row("old", "b")];
        assert_eq!(last(&rows, &marks(&[("old", 10), ("mid", 20), ("me", 30)]), "me"), 0);
        // when mid did block, its count is reported
        let rows = [row("mid", "a"), row("old", "a"), row("old", "a")];
        assert_eq!(last(&rows, &marks(&[("old", 10), ("mid", 20), ("me", 30)]), "me"), 1);
        // no other known session: nothing to report
        assert_eq!(last(&rows, &marks(&[("me", 30)]), "me"), 0);
    }

    #[test]
    fn a_session_started_after_this_one_is_not_its_previous() {
        let rows = [row("later", "a"), row("old", "a")];
        assert_eq!(last(&rows, &marks(&[("old", 10), ("me", 20), ("later", 30)]), "me"), 1);
    }

    #[test]
    fn the_first_call_for_a_session_records_its_start_and_a_second_call_keeps_it() {
        let st = MemoryState::new();
        assert_eq!(touch_session(&st, "a", 5), marks(&[("a", 5)]));
        assert_eq!(touch_session(&st, "b", 9), marks(&[("a", 5), ("b", 9)]));
        assert_eq!(touch_session(&st, "a", 99), marks(&[("a", 5), ("b", 9)]));
    }
}

#[cfg(test)]
mod full_line_tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn oversized_codex_tool_inputs_keep_time_and_unjudged_work() {
        let path = crate::testtmp::path("codex-oversized-input.jsonl");
        let limit = defaults::num("script.read_max_bytes") as usize;
        let big = "x".repeat(limit + 16);
        let times = ["2027-01-02T00:00:01Z", "2027-01-02T00:00:03Z"];
        let lines = times.map(|time| format!(r#"{{"timestamp":"{time}","type":"response_item","payload":{{"type":"custom_tool_call","name":"apply_patch","input":"{big}"}}}}"#));
        std::fs::write(&path, lines.join("\n")).unwrap();
        let mut rows = Vec::new();
        let info = range_scan(path.to_str().unwrap(), None, 0.0, limit as f64, ReadMode::FullLines, usize::MAX, |_, line| {
            rows.push(line.map(|line| serde_json::from_str::<Value>(&line).unwrap()));
            true
        }).unwrap();
        assert_eq!(info.next, info.size);
        assert_eq!(rows, times.map(|time| Some(json!({ "timestamp": time, "type": "response_item",
            "payload": { "type": "custom_tool_call", "name": "apply_patch", "work_not_judged": true }
        }))));
    }

    #[test]
    fn oversized_codex_rows_keep_proof_fields_and_hold_on_bad_input() {
        let path = crate::testtmp::path("codex-oversized-rollout.jsonl");
        let limit = defaults::num("script.read_max_bytes") as usize;
        let big = "x".repeat(limit + 16);
        let scan_bytes = |line: &[u8]| {
            std::fs::write(&path, [line, b"\n{}\n"].concat()).unwrap();
            let mut rows = Vec::new();
            let info = range_scan(path.to_str().unwrap(), None, 0.0, limit as f64, ReadMode::FullLines, usize::MAX, |_, line| {
                rows.push(line.map(|line| serde_json::from_str::<Value>(&line).unwrap()));
                true
            }).unwrap();
            assert_eq!(info.next, info.size);
            assert_eq!(rows.pop(), Some(Some(json!({}))));
            assert_eq!(rows.len(), 1);
            rows.pop().unwrap()
        };
        let scan = |line: &str| scan_bytes(line.as_bytes());
        assert_eq!(
            scan(&format!(r#"{{"type":"event_msg","payload":{{"output":"{big}","type":"token_count"}}}}"#)),
            Some(json!({ "type": "event_msg", "payload": { "type": "token_count" } })),
        );
        assert_eq!(
            scan(&format!(r#"{{"timestamp":"2027-01-02T00:00:00Z","type":"event_msg","payload":{{"type":"item_completed","item":{{"type":"FileChange","changes":{{"src.rs":{{"diff":"{big}","move_path":"new.rs"}}}}}}}}}}"#)),
            Some(json!({ "timestamp": "2027-01-02T00:00:00Z", "type": "event_msg", "payload": {
                "type": "item_completed", "item": { "type": "FileChange", "changes": { "src.rs": { "move_path": "new.rs" } } }
            }})),
        );
        assert_eq!(
            scan(&format!(r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"spawn","discard":"{big}","output":"{{\"task_name\":null,\"task_name\":\"worker\"}}"}}}}"#)),
            Some(json!({ "type": "response_item", "payload": {
                "type": "function_call_output", "call_id": "spawn", "output": r#"{"task_name":null,"task_name":"worker"}"#
            }})),
        );
        assert_eq!(scan(&format!(r#"{{"type":"unknown","payload":{{"output":"{big}"}}}}"#)), None);
        assert_eq!(scan(&format!(r#"{{"type":"event_msg","payload":{{"type":"token_count","output":"{big}"}}"#)), None);
        let invalid = format!(r#"{{"type":"event_msg","payload":{{"type":"token_count","discard":"{big}!"}}}}"#);
        let mut invalid = invalid.into_bytes();
        let last = invalid.iter().position(|b| *b == b'!').unwrap();
        invalid[last] = 255;
        assert_eq!(scan_bytes(&invalid), None);
    }
}

#[cfg(test)]
mod exec_deadline_tests {
    use super::*;

    #[test]
    fn an_expired_request_does_not_start_a_host_exec() {
        crate::defaults::set_overlay(&[("script.exec_programs", serde_json::json!(["sh"]))]);
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::client_deadline(0);
        let marker = crate::testtmp::path(format!("ah-exec-expired-{}", std::process::id()));
        let args = vec!["-c".into(), format!("echo ran > '{}'", marker.display())];
        let answer = with_call(crate::checks::git::util::Settings { home: String::new(), env: std::collections::HashMap::new() }, || {
            exec("sh", &args, None, &[], 5000.0).unwrap()
        });
        crate::deadline::end();
        crate::defaults::set_overlay(&[]);
        assert_eq!(answer, "null");
        assert!(!marker.exists(), "an expired request spawned a process");
    }
}
