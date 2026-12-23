//! Host primitives of D88 batch 6 (generic, no rules): facts a check script cannot read for itself because the reading is
//! bounded, shared or exact in a way only the engine can be. Like the rest of `ahHost` they hold no rule, text, threshold or
//! decision: a script decides, these only extract what it asks for.
//!
//! | raw function | what it does |
//! |---|---|
//! | `transcriptTasks(path, variant, window, wide)` | the task list of a transcript tail, rebuilt exactly as the Node hooks rebuild it: see [`transcript_tasks`] |
//! | `agentScan(path, tailBytes, ignoreUnansweredStops)` | every agent a transcript tail shows launched, with its times, output file, the ids with terminal evidence and the teammates with a message not yet answered: see [`agent_scan`] |
//! | `jevRecordOutcome(id, hash, outcome, source, projectFrom)` | report a later observed result against a Jev decision by hash: see [`jev_record_outcome`] |
//! | `jevEnabled()` | whether the Jev master switch is on for this request (an integration can still be off) |
//! | `jevCacheHas(hash)` | whether the shared Jev answer cache holds an answer under `hash` (`null` when the file is one only JavaScript reads) |
//! | `pluginVersions(root)` | the version of the plugin at `root` and the one the host registered: see [`plugin_versions`] |
//! | `homeGuard()` | the home directory state files may live under: `{status: "ok" \| "guarded" \| "unknown", home}`: see [`home_guard`] |
//! | `projectRoot(cwd)` | the project root of a working directory as the handover finder resolves it, or `null`: see [`project_root`] |
//! | `repoRoot(cwd)` | the git work tree around an absolute directory (the directory itself when there is none), or `null`: see [`repo_root`] |
//! | `dateParse(text)` | what V8's `Date.parse` makes of a text under the request's time zone: `{ms}`, `{nan}` or `{unsure}`: see [`date_parse`] |
//! | `newestFile(path, prefix, suffix, depth, excluded)` | newest regular file by mtime in a depth-bounded tree, skipping directory links and JSON-listed paths |
//! | `readEnd(path, bytes, needle?)` | bounded text tail, optionally just the lines containing a substring, shared within this request |
//! | `isExecutable(path)` | a regular file this process may execute |
//! | `uid()` | the process's user id (`process.getuid()`) |
//! | `cores()` | the CPU count as Node's `os.availableParallelism()` reads it, or `null` when the engine cannot read it the same way |
use super::host::with_settings;
use crate::checks::agent_scan::{self, Opts};
use crate::checks::taskstate::{
    Task, Variant,
    backfill::backfill,
    memo,
    parse::reconstruct,
    scanview,
    tail::{lines_of, read_tail},
};
use crate::defaults;
use crate::script::host::bind;
use rquickjs::{Ctx, Object};
use serde_json::{Value, json};

/// A task as JSON: `status` is `null` when unknown, `blockedOn` is absent when it was never set (and `null` when it was set to
/// `null`), `sinceMs` is a number, `null` (unknown) or the string `"unsure"` (a time only JavaScript could read).
fn task_json(t: &Task) -> Value {
    use crate::checks::taskstate::Since;
    let mut o = serde_json::Map::new();
    o.insert("id".into(), json!(t.id));
    o.insert("content".into(), json!(t.content));
    o.insert("description".into(), json!(t.description));
    o.insert("status".into(), json!(t.status));
    o.insert("owner".into(), json!(t.owner));
    o.insert("blockedBy".into(), json!(t.blocked_by));
    if let Some(b) = &t.blocked_on {
        o.insert("blockedOn".into(), b.clone());
    }
    o.insert("priority".into(), json!(t.priority));
    o.insert("subjectUpdated".into(), json!(t.subject_updated));
    o.insert(
        "unknown".into(),
        t.unknown.map_or(Value::Null, |u| json!({"status": u.status, "owner": u.owner, "blockedBy": u.blocked_by, "blockedOn": u.blocked_on})),
    );
    o.insert("blockUnknown".into(), json!(t.block_unknown));
    o.insert(
        "sinceMs".into(),
        match t.since {
            Since::Unknown => Value::Null,
            Since::Ms(ms) => json!(ms),
            Since::Unsure => json!("unsure"),
        },
    );
    o.insert(
        "blockedOnAtMs".into(),
        match t.blocked_on_at {
            Since::Unknown => Value::Null,
            Since::Ms(ms) => json!(ms),
            Since::Unsure => json!("unsure"),
        },
    );
    Value::Object(o)
}

/// `transcriptTasks(path, variant, window, wide)`: JSON text.
///
/// `variant` is `guard`, `state` or `scan` (the
/// task part of `tasklist-guard.js` `scanTranscript`). `window` is the tail read in bytes; a cut tail is completed from before the
/// window the way `lib/task-subject-backfill.js` does (a bounded, exact scan; where Node's clock would decide, the answer is
/// `unsure`). `wide` is only read by `scan`: the widened window searched for task activity when a cut tail holds none.
///
/// - `guard` and `state`: `{"tasks":[...], "windowReset":bool, "firstCreated":number|null, "deleted":[id], "created":[id],
///   "createdBy":{id: toolUseId}, "truncated":bool}` (`deleted`: the ids a call in the window found "not found"; `created`: the numbers
///   its `TaskCreate` results named; `createdBy`: the tool-use id of the create that made each) in the order a JavaScript `Map` would hold them, or `{"tasks":[],"unreadable":true}` when the file cannot be read;
/// - `scan`: `{"sawTaskActivity", "taskStoreReset", "inProgressCount", "openTaskIds":[...]}`, or `{"quiet":true}` when the Node
///   hook would end silently (a JSON `null` entry makes it throw), or `{"unreadable":true}` when the file cannot be read;
/// - any variant: `{"unsure":true}` when a record or value only JavaScript could read exactly was met.
pub fn transcript_tasks(path: &str, variant: &str, window: f64, wide: f64) -> String {
    tasks_of(path, variant, window, wide, true)
}

/// [`transcript_tasks`] reading the whole window every time: the reference the kept lines are tested against.
pub fn transcript_tasks_uncached(path: &str, variant: &str, window: f64, wide: f64) -> String {
    tasks_of(path, variant, window, wide, false)
}

fn tasks_of(path: &str, variant: &str, window: f64, wide: f64, kept: bool) -> String {
    let unsure = || json!({"unsure": true}).to_string();
    let window = if window.is_finite() && window > 0.0 { window as u64 } else { defaults::num("taskstate.tail_bytes") };
    if variant == "scan" {
        if std::fs::metadata(path).is_err() {
            return json!({"unreadable": true}).to_string();
        }
        let wide = if wide.is_finite() && wide > 0.0 { wide as u64 } else { window };
        // one reconstruction per state of the file, shared by the Stop checks that ask (taskstate::memo)
        let scan = if kept {
            memo::memoized(path, memo::Tag::Scan, window, &wide.to_string(), || scanview::scan_tasks(path, window, wide), |r| r.is_ok())
        } else {
            scanview::scan_tasks_uncached(path, window, wide)
        };
        return match scan {
            Err(_) => unsure(),
            Ok(None) => json!({"quiet": true}).to_string(),
            Ok(Some(s)) => json!({
                "unsure": s.unsure,
                "sawTaskActivity": s.saw_task_activity,
                "taskStoreReset": s.task_store_reset,
                "inProgressCount": s.in_progress_count,
                "openTaskIds": s.open_task_ids,
            })
            .to_string(),
        };
    }
    let v = if variant == "state" { Variant::State } else { Variant::Guard };
    let (facts, truncated) = match task_facts(path, window, v, kept) {
        Ok(f) => f,
        Err(Unreadable::File) => return json!({"tasks": [], "unreadable": true}).to_string(),
        Err(Unreadable::Unsure) => return unsure(),
    };
    json!({
        "unsure": facts.unsure,
        "tasks": facts.tasks.values().map(task_json).collect::<Vec<_>>(),
        "windowReset": facts.window_reset,
        "firstCreated": if facts.first_created.is_finite() { json!(facts.first_created) } else { Value::Null },
        "deleted": facts.deleted,
        "created": facts.created,
        "createdBy": facts.created_by.iter().map(|(n, u)| (n.clone(), json!(u))).collect::<serde_json::Map<String, Value>>(),
        "truncated": truncated,
    })
    .to_string()
}

/// Why a task list could not be rebuilt from a transcript tail.
#[derive(Clone, Copy)]
enum Unreadable {
    /// The file cannot be read.
    File,
    /// A record or value only JavaScript could read exactly was met.
    Unsure,
}

/// The `guard` or `state` reconstruction of the tail of `path`: the task lines kept since the last call when there are any, else the
/// window read afresh; a cut tail is completed from before the window. The one read [`tasks_of`] answers from and [`guard_open_tasks`]
/// reads, so a reader beside task-guard sees the list task-guard sees.
fn task_facts(path: &str, window: u64, v: Variant, kept: bool) -> Result<(crate::checks::taskstate::parse::Facts, bool), Unreadable> {
    if !kept {
        return task_facts_built(path, window, v, false).0;
    }
    // one reconstruction per state of the file and variant, shared by the Stop checks that ask (taskstate::memo)
    let tag = if v == Variant::State { memo::Tag::State } else { memo::Tag::Guard };
    // only a complete answer is kept: an error (a file that cannot be read, a value only JavaScript could read) or a backfill that
    // failed (so the facts were marked unsure) is computed afresh by the next check, never served from the memo
    memo::memoized(path, tag, window, "", || task_facts_built(path, window, v, true), keep_built).0
}

/// Whether a built reconstruction is kept in the memo: only a complete, successful one.
fn keep_built(built: &(Result<(crate::checks::taskstate::parse::Facts, bool), Unreadable>, bool)) -> bool {
    built.1 && built.0.is_ok()
}

/// The reconstruction, and whether it is complete: false when the backfill that completes a cut tail failed.
fn task_facts_built(path: &str, window: u64, v: Variant, kept: bool) -> (Result<(crate::checks::taskstate::parse::Facts, bool), Unreadable>, bool) {
    let mut complete = true;
    let r = task_facts_reconstructed(path, window, v, kept, &mut complete);
    (r, complete)
}

fn task_facts_reconstructed(
    path: &str,
    window: u64,
    v: Variant,
    kept: bool,
    complete: &mut bool,
) -> Result<(crate::checks::taskstate::parse::Facts, bool), Unreadable> {
    let kept_facts = if kept { super::tasks_cache::facts(path, window, v) } else { None };
    let (built, truncated) = match kept_facts {
        Some((facts, truncated)) => (facts, truncated),
        None => {
            let Some((data, truncated)) = read_tail(path, window) else { return Err(Unreadable::File) };
            (reconstruct(&lines_of(&data, truncated), v), truncated)
        }
    };
    let Ok(mut facts) = built else { return Err(Unreadable::Unsure) };
    if truncated && backfill(&mut facts, path, window).is_err() {
        facts.unsure = true;
        *complete = false;
    }
    Ok((facts, truncated))
}

/// Whether the transcript tail at `path` shows an open task, in the list task-guard reconstructs (`guard` variant, `window` bytes):
/// `None` when the file cannot be read, or when the reconstruction is not sure and shows no open task (it could be hiding one).
pub fn guard_open_tasks(path: &str, window: u64) -> Option<bool> {
    let (facts, _) = task_facts(path, window, Variant::Guard, true).ok()?;
    let open = facts.tasks.values().any(Task::is_open);
    (open || !facts.unsure).then_some(open)
}

/// One launched agent as JSON (`NaN` times are `null`).
pub fn rec_json(id: &str, r: &agent_scan::Rec) -> Value {
    json!({
        "id": id,
        "adopted": r.adopted,
        "outputFile": r.output_file,
        "description": r.description,
        "launchedAtMs": r.launched_at_ms,
        "toolUseId": r.tool_use_id,
        "resumedAtMs": r.resumed_at_ms,
        "teammate": r.teammate,
        "lastSeenMs": r.last_seen_ms,
        "pendingMessage": r.pending_message,
        "taskType": r.task_type,
        "shellKind": r.shell_kind,
        "spawnInput": r.spawn_input.as_deref(),
    })
}

/// `agentScan(path, tailBytes, ignoreUnansweredStops)`: JSON text. `{"launched":[...], "terminal":[ids], "pending":[...]}`: every
/// launched, adopted and live teammate agent in launch order; the ids whose terminal evidence stands; the teammates sent a message
/// they have not reported on since (`{"name","agentId","sentAtMs","lastIdleMs","lastSeenMs","live","messaged"}`, a time that is unknown is
/// `null`). With `ignoreUnansweredStops` a `TaskStop` call with no result yet is not counted as stopping. `null` when the transcript
/// cannot be read, `{"unsure":true}` when it holds something only JavaScript could read (or a relative path).
pub fn agent_scan(path: &str, tail: f64, ignore_unanswered_stops: bool) -> String {
    let tail = if tail.is_finite() && tail > 0.0 { tail as u64 } else { defaults::num("agent_scan.tail_bytes") };
    let opts = Opts { now_ms: super::host::now_ms(), ignore_unanswered_stops };
    match agent_scan::scan_transcript(path, tail, &opts) {
        Err(_) => json!({"unsure": true}).to_string(),
        Ok(None) => "null".into(),
        Ok(Some(scan)) => {
            let mut terminal: Vec<&String> = scan.terminal.iter().collect();
            terminal.sort();
            // written straight from the scan: no tree of values (and no second copy of every launch input) beside the text
            let view = ScanView {
                launched: scan.launched.iter().map(|(id, r)| RecView { id, r }).collect(),
                pending: scan.pending.iter().map(|(name, p)| PendingView { name, p }).collect(),
                terminal,
            };
            serde_json::to_string(&view).unwrap_or_else(|_| json!({"unsure": true}).to_string())
        }
    }
}

/// The `agentScan` answer as it is written. The keys are in the order a JSON object map prints them (sorted), so the text is the one
/// the value tree gave.
#[derive(serde::Serialize)]
struct ScanView<'a> {
    launched: Vec<RecView<'a>>,
    pending: Vec<PendingView<'a>>,
    terminal: Vec<&'a String>,
}

/// [`rec_json`], borrowed.
struct RecView<'a> {
    id: &'a str,
    r: &'a agent_scan::Rec,
}

impl serde::Serialize for RecView<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let r = self.r;
        let mut m = s.serialize_map(Some(13))?;
        m.serialize_entry("adopted", &r.adopted)?;
        m.serialize_entry("description", &r.description)?;
        m.serialize_entry("id", self.id)?;
        m.serialize_entry("lastSeenMs", &r.last_seen_ms)?;
        m.serialize_entry("launchedAtMs", &r.launched_at_ms)?;
        m.serialize_entry("outputFile", &r.output_file)?;
        m.serialize_entry("pendingMessage", &r.pending_message)?;
        m.serialize_entry("resumedAtMs", &r.resumed_at_ms)?;
        m.serialize_entry("shellKind", &r.shell_kind)?;
        m.serialize_entry("spawnInput", &r.spawn_input.as_deref())?;
        m.serialize_entry("taskType", &r.task_type)?;
        m.serialize_entry("teammate", &r.teammate)?;
        m.serialize_entry("toolUseId", &r.tool_use_id)?;
        m.end()
    }
}

/// One pending teammate message of the answer (a time that is unknown is `null`: the serializer writes a non-finite number so).
struct PendingView<'a> {
    name: &'a str,
    p: &'a agent_scan::Pending,
}

impl serde::Serialize for PendingView<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let p = self.p;
        let mut m = s.serialize_map(Some(7))?;
        m.serialize_entry("agentId", &p.agent_id)?;
        m.serialize_entry("lastIdleMs", &p.last_idle_ms)?;
        m.serialize_entry("lastSeenMs", &p.last_seen_ms)?;
        m.serialize_entry("live", &p.live)?;
        m.serialize_entry("messaged", &p.messaged)?;
        m.serialize_entry("name", self.name)?;
        m.serialize_entry("sentAtMs", &p.sent_at_ms)?;
        m.end()
    }
}

/// `jevRecordOutcome(id, hash, outcome, source, projectFrom)`: a row in the Jev decision log joining a later observed result to
/// the decision with that hash. Nothing is written for an empty id, hash or outcome. `projectFrom` is a working directory the
/// project label is taken from (the current one when empty).
fn jev_record_outcome(id: &str, hash: &str, outcome: &str, source: Option<String>, project_from: Option<String>) -> rquickjs::Result<()> {
    let (home, env) = with_settings(|st| (st.home.clone(), crate::jev::Env::from_pairs(st.env.clone())))?;
    let project = crate::jev::shared::project_for(project_from.as_deref());
    if let Some(lane) = crate::jev::shared::lane(std::path::Path::new(&home), &env) {
        lane.record_outcome(id, hash, outcome, source.as_deref(), project.as_deref());
    }
    Ok(())
}

/// `jevCacheHas(hash)`: whether the shared Jev answer cache (`cache/jev-assist.json`) stores a truthy entry under `hash`.
fn jev_cache_has(hash: &str) -> rquickjs::Result<Option<bool>> {
    let home = with_settings(|st| st.home.clone())?;
    Ok(crate::jev::cache::FileCache::for_home(std::path::Path::new(&home)).contains(hash))
}

/// `jevEnabled()`: the Jev master switch for this request, through the same settings chain the lane reads.
fn jev_enabled() -> rquickjs::Result<bool> {
    let (home, env) = with_settings(|st| (st.home.clone(), crate::jev::Env::from_pairs(st.env.clone())))?;
    let home = std::path::Path::new(&home);
    Ok(crate::jev::JevSettings::resolve(home, crate::jev::settings::Sources::load(home, env)).enabled)
}

/// `pluginVersions(root)`: JSON `{"running": string|null, "registered": string|null, "unsure": bool}`. `running` is the `version`
/// of the plugin manifest under `root` (null when absent, unreadable, not JSON or without a string version); `registered` is
/// the version the host's plugin registry names for anti-hall, found the way `update.js` finds it (null when none). `unsure` is
/// set when the manifest or the registry holds text only JavaScript could read.
fn plugin_versions(root: &str) -> rquickjs::Result<String> {
    use crate::checks::guardkit::paths::join;
    use crate::checks::session::jval::{J, Parsed, parse};
    let (home, env) = with_settings(|st| (st.home.clone(), crate::reqenv::RequestEnv::from_pairs(st.env.clone())))?;
    let mut unsure = false;
    let registered = match crate::checks::session::version_alert::harness_version(&env, &home, root) {
        Ok(v) => v,
        Err(()) => {
            unsure = true;
            None
        }
    };
    let mut running = None;
    if !root.is_empty()
        && let Ok(bytes) = std::fs::read(join(root, defaults::text("session.plugin_json")))
    {
        let text = crate::checks::guardkit::text::lossy_owned(bytes);
        match parse(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
            Parsed::Ok(v) => running = v.get("version").and_then(J::as_str).map(str::to_string),
            Parsed::Bad => {}
            Parsed::Unsure => unsure = true,
        }
    }
    Ok(json!({"running": running, "registered": registered, "unsure": unsure}).to_string())
}

/// `os.availableParallelism()` where the engine reads it the way libuv does: `sysconf(_SC_NPROCESSORS_ONLN)` on macOS, the
/// affinity mask on Linux (only when no CPU quota lowers Rust's answer below it, since libuv versions differ on quotas). `None`
/// when it cannot be read exactly like that.
fn cores() -> Option<f64> {
    let rust = std::thread::available_parallelism().ok()?.get() as f64;
    if cfg!(target_os = "macos") {
        return Some(rust);
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `set` is a zeroed cpu_set_t owned by this frame; sched_getaffinity writes at most its size.
        let affinity = unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            if libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) != 0 {
                return None;
            }
            libc::CPU_COUNT(&set) as f64
        };
        if affinity == rust {
            return Some(rust);
        }
    }
    None
}

/// `homeGuard()`: JSON `{status, home}` for the request's home directory, as `companion/lib/test-home-guard.js` `resolveHome` decides
/// it. `ok` (an absolute home): state files live under `home`; `guarded` (a test run whose home is the real user home): Node's
/// `resolveHome` throws and its callers catch it, so no state is read or written; `unknown` (no usable `HOME`): Node would ask the
/// system or resolve against its own working directory, which the engine cannot see.
fn home_guard() -> rquickjs::Result<String> {
    use crate::checks::spawnctx::{Home, state_home};
    let env = with_settings(|st| st.env.clone())?;
    Ok(match state_home(&env) {
        Home::Ok(h) => json!({"status": "ok", "home": h}),
        Home::Guarded => json!({"status": "guarded"}),
        Home::Unknown => json!({"status": "unknown"}),
    }
    .to_string())
}

/// `projectRoot(cwd)`: the outermost superproject's work tree around an absolute `cwd` (`sessionProjectRoot` of
/// `hooks/lib/handover-find.js`), `cwd` itself when no checkout encloses it or it is gone; `null` when the answer would depend on
/// the Node process's own working directory, on git, or on a `core.worktree` setting.
fn project_root(cwd: &str) -> rquickjs::Result<Option<String>> {
    let home = with_settings(|st| st.home.clone())?;
    Ok(crate::checks::taskkit::root::session_project_root(cwd, &home))
}

/// `repoRoot(cwd)`: the git work tree around an absolute directory, or `cwd` itself when there is none, when the directory does not exist,
/// when it lies inside the git directory, or when the work tree found is the home directory; `null` for a relative `cwd` (Node would
/// resolve it against its own directory) or a request with no home. Facts only: which file a check writes there is the script's.
fn repo_root(cwd: &str) -> rquickjs::Result<Option<String>> {
    let home = with_settings(|st| st.home.clone())?;
    Ok(crate::checks::taskkit::root::repo_root(cwd, &home))
}

/// `dateParse(text)`: what V8's `Date.parse` makes of `text` under the request's time zone, as JSON: `{"ms": n}`, `{"nan": true}`, or
/// `{"unsure": true}` for a string whose V8 reading the engine does not reproduce (or a zone-less one when the request's `TZ` is not
/// the engine's own). Facts only: what a date means to a rule is the script's.
fn date_parse(text: &str) -> rquickjs::Result<String> {
    use crate::checks::jsport::date::{Parsed, ZoneGuard, parse};
    let env = with_settings(|st| crate::reqenv::RequestEnv::from_pairs(st.env.clone()))?;
    let _zone = ZoneGuard::new(&env);
    Ok(match parse(text) {
        Parsed::Ms(ms) => json!({"ms": ms}),
        Parsed::Nan => json!({"nan": true}),
        Parsed::Unknown => json!({"unsure": true}),
    }
    .to_string())
}

/// `readEnd(path, bytes)`: the last `bytes` bytes of a file (all of it when smaller; at most `script.tail_max_bytes`) as text, the bytes
/// that are not UTF-8 replaced; no line handling at all. `null` when the file cannot be read.
fn read_end(path: &str, bytes: f64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let cap = defaults::num("script.tail_max_bytes");
    let want = if bytes.is_finite() && bytes > 0.0 { (bytes as u64).min(cap) } else { cap };
    // T-1181: a script names any path here; a blocked one answers null like any unreadable file
    let mut f = crate::fsgate::open(std::path::Path::new(path)).ok()?;
    let size = f.metadata().ok()?.len();
    let len = size.min(want);
    f.seek(SeekFrom::Start(size - len)).ok()?;
    crate::load::note_scan(len);
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf).ok()?;
    Some(crate::checks::guardkit::text::lossy_owned(buf))
}

// Only the latest opt-in projection is held. The configured read cap bounds
// its input. Ordinary readEnd users always see the current file.
struct MatchingTail {
    path: String,
    bytes: f64,
    needle: String,
    lines: Option<String>,
}

#[derive(Default)]
struct Request {
    tail: Option<MatchingTail>,
}

thread_local! {
    static REQUEST: std::cell::RefCell<Option<Request>> = const { std::cell::RefCell::new(None) };
}

/// Share matching tail lines across synchronous checks, including the late
/// notice. Drop the projection on return or unwind, even on a reused worker.
pub fn request_tail_scope() -> impl Drop {
    struct Restore(Option<Request>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REQUEST.set(self.0.take());
        }
    }
    Restore(REQUEST.replace(Some(Request::default())))
}

fn matching_end(path: &str, bytes: f64, needle: &str) -> Option<String> {
    // A cached miss is distinct from a projection we have not read yet.
    if let Some(hit) = REQUEST.with_borrow(|slot| {
        let t = slot.as_ref()?.tail.as_ref()?;
        (t.path == path && t.bytes == bytes && t.needle == needle).then(|| t.lines.clone())
    }) {
        return hit;
    }
    let lines = read_end(path, bytes).map(|text| {
        let mut out = String::new();
        for line in text.split('\n').filter(|line| line.contains(needle)) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(line);
        }
        out
    });
    REQUEST.with_borrow_mut(|slot| {
        if let Some(request) = slot {
            request.tail = Some(MatchingTail { path: path.into(), bytes, needle: needle.into(), lines: lines.clone() });
        }
    });
    lines
}

/// Newest regular file by modification time in a depth-bounded tree. Directory links are skipped so the search stays in its root.
fn newest_file(path: &str, prefix: &str, suffix: &str, depth: f64, excluded: &str) -> Option<String> {
    fn visit(
        dir: &std::path::Path,
        prefix: &str,
        suffix: &str,
        depth: usize,
        newest: &mut Option<(std::time::SystemTime, std::path::PathBuf)>,
        excluded: &[String],
    ) -> std::io::Result<()> {
        for entry in crate::fsgate::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() && depth > 0 {
                visit(&entry.path(), prefix, suffix, depth - 1, newest, excluded)?;
            } else if kind.is_file() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with(prefix) && name.ends_with(suffix) && !excluded.iter().any(|p| std::path::Path::new(p) == entry.path()) {
                    let candidate = (entry.metadata()?.modified()?, entry.path());
                    if newest.as_ref().is_none_or(|current| candidate > *current) {
                        *newest = Some(candidate);
                    }
                }
            }
        }
        Ok(())
    }
    if !std::path::Path::new(path).is_absolute() || !depth.is_finite() || depth < 0.0 {
        return None;
    }
    let excluded: Vec<String> = serde_json::from_str(excluded).ok()?;
    let mut newest = None;
    // Any unreadable directory makes the newest candidate unknown, so the caller preserves its cached state.
    visit(std::path::Path::new(path), prefix, suffix, depth as usize, &mut newest, &excluded).ok()?;
    newest.map(|(_, path)| path.to_string_lossy().into_owned())
}

/// Add the batch-6 functions to `ahHost`.
pub fn install<'a>(c: &Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    bind(c, h, "transcriptTasks", |p: String, v: String, w: f64, wide: f64| super::host::unless_cut(transcript_tasks(&p, &v, w, wide)))?;
    bind(c, h, "agentScan", |p: String, t: f64, ignore: Option<bool>| super::host::unless_cut(agent_scan(&p, t, ignore.unwrap_or(false))))?;
    bind(c, h, "jevRecordOutcome", |id: String, hash: String, outcome: String, source: Option<String>, project: Option<String>| {
        jev_record_outcome(&id, &hash, &outcome, source, project)
    })?;
    // documented with the batch-5 host API (ah.state.readText / remove / sweep) but never installed
    bind(c, h, "stateRead", |rel: String| -> rquickjs::Result<Option<String>> {
        let home = with_settings(|st| st.home.clone())?;
        super::host::state_read(&home, &rel)
    })?;
    bind(c, h, "stateRemove", |rel: String| -> rquickjs::Result<bool> {
        let home = with_settings(|st| st.home.clone())?;
        super::host::state_remove(&home, &rel)
    })?;
    bind(c, h, "stateSweep", |dir: String, prefix: String, age: f64, max: f64| -> rquickjs::Result<f64> {
        let home = with_settings(|st| st.home.clone())?;
        super::host::state_sweep(&home, &dir, &prefix, age, max)
    })?;
    bind(c, h, "jevEnabled", jev_enabled)?;
    bind(c, h, "jevCacheHas", |hash: String| jev_cache_has(&hash))?;
    bind(c, h, "pluginVersions", |root: String| plugin_versions(&root))?;
    bind(c, h, "cores", cores)?;
    // the engine's one clock (`ah.clock.now()`): documented with the batch-5 host API, which shaped it but never installed it
    bind(c, h, "now", super::host::now_ms)?;
    bind(c, h, "homeGuard", home_guard)?;
    bind(c, h, "projectRoot", |cwd: String| project_root(&cwd))?;
    bind(c, h, "repoRoot", |cwd: String| repo_root(&cwd))?;
    bind(c, h, "dateParse", |text: String| date_parse(&text))?;
    bind(c, h, "readEnd", |path: String, bytes: f64, needle: rquickjs::function::Opt<String>| match needle.0 {
        Some(s) if !s.is_empty() => matching_end(&path, bytes, &s),
        _ => read_end(&path, bytes),
    })?;
    bind(c, h, "newestFile", |path: String, prefix: String, suffix: String, depth: f64, excluded: String| {
        newest_file(&path, &prefix, &suffix, depth, &excluded)
    })?;
    bind(c, h, "isExecutable", |path: String| crate::checks::jsport::fsx::is_file(&path) && crate::checks::jsport::fsx::is_executable(&path))?;
    bind(c, h, "uid", || f64::from(crate::checks::jsport::home::uid()))?;
    Ok(())
}

#[cfg(test)]
mod keep_tests {
    use super::*;
    use crate::checks::taskstate::parse::Facts;

    #[test]
    fn shared_tail_reads_once_per_dispatch_and_discards_misses_between_requests() {
        let home = crate::testkit::TempDir::new("shared-tail");
        let file = home.0.join("rollout");
        let path = file.to_str().unwrap();
        let first = "other\nlimits one\nignore\nlimits two";
        std::fs::write(&file, first).unwrap();
        let read = || matching_end(path, 1024.0, "limits");
        {
            let _request = request_tail_scope();
            crate::load::take_check_scan();
            assert_eq!(read().as_deref(), Some("limits one\nlimits two"));
            assert_eq!(crate::load::take_check_scan(), first.len() as u64);
            std::fs::write(&file, "limits three").unwrap();
            assert_eq!(read().as_deref(), Some("limits one\nlimits two"));
            assert_eq!(crate::load::take_check_scan(), 0);
            assert_eq!(read_end(path, 1024.0).as_deref(), Some("limits three"));
            assert_eq!(matching_end(path, 5.0, "limits").as_deref(), Some(""));
            assert_eq!(matching_end(path, 1024.0, "absent").as_deref(), Some(""));
        }
        let missing = home.0.join("missing");
        let other = missing.to_str().unwrap();
        {
            let _request = request_tail_scope();
            assert_eq!(read().as_deref(), Some("limits three"));
            assert_eq!(matching_end(other, 1024.0, "limits"), None);
            std::fs::write(&missing, "limits available").unwrap();
            assert_eq!(matching_end(other, 1024.0, "limits"), None);
        }
        let _request = request_tail_scope();
        assert_eq!(matching_end(other, 1024.0, "limits").as_deref(), Some("limits available"));
    }

    #[test]
    fn only_a_complete_successful_reconstruction_is_kept_in_the_memo() {
        let ok = || {
            Ok((
                Facts {
                    unsure: false,
                    tasks: Default::default(),
                    window_reset: false,
                    first_created: f64::INFINITY,
                    deleted: Vec::new(),
                    created: Vec::new(),
                    created_by: Vec::new(),
                },
                false,
            ))
        };
        assert!(keep_built(&(ok(), true)));
        assert!(!keep_built(&(ok(), false)));
        assert!(!keep_built(&(Err(Unreadable::Unsure), true)));
        assert!(!keep_built(&(Err(Unreadable::File), true)));
    }
}
