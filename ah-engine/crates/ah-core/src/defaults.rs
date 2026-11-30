//! Shipped defaults (D17, amended): every tunable, table, message text, path, env-var name, limit and timeout lives in the
//! plugin's `engine/defaults/*.toml` and is read through this module AT RUN TIME. Nothing is compiled into the binary.
//!
//! File format: each setting is a table `[section.name]` with `value`, `doc` and optionally `env`, `min`, `max`
//! and `unit` (see the header of `engine.toml`). Why one table per setting: the docs generator, the
//! coverage tests and the config reload all enumerate settings, and a uniform shape makes every one of
//! them self-describing.
//!
//! # Where the data comes from
//!
//! The data is one immutable, validated snapshot behind an `Arc` that is swapped atomically (see `load`). The
//! accessors below keep their signatures (`&'static` values), so call sites do not care that the backend is a snapshot:
//! a value that changed in a reload is leaked once, an unchanged one is reused, and a request that already holds a value
//! sees the old or the new one entirely.
//!
//! * **daemon and tooling** (`serve`, `docs`, `gen-hooks`, tests) read and validate the plugin's files ([`init`]), the
//!   daemon watches them and swaps in a new snapshot on change ([`reload`]); an invalid edit keeps the last good one.
//! * **the thin hook client** reads the daemon's snapshot cache instead (`load::Lazy`), because parsing the 28 files per
//!   call nearly doubled its start-up (3.7 ms against 2.0 ms measured in D17); the measurement of this design is in
//!   DECISIONS.md.
//! * **no files, no cache** is an error ([`DefaultsError`]), never a silent default: the caller answers "unavailable"
//!   and the wrapper falls back to Node.
//!
//! Where the plugin root is found is documented in [`crate::bootstrap`].
mod load;

/// The plugin root the snapshot cache at `path` records, if its defaults index still exists.
pub fn cache_root(path: &std::path::Path) -> Option<std::path::PathBuf> {
    load::cache_root(path)
}
pub use load::{DefaultsError, Fingerprint, Healed, Layer, Note, Report, fingerprint, heal, heal_file, heal_line, in_checkout, load_from, write_lkg};
pub use load::{install_daemon_down, install_hooks_validator};
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// - an unset or non-UTF-8 variable is an unset one
// A failure that must be seen goes through `crate::discard` instead.

use arc_swap::ArcSwapOption;
use serde_json::{Value as Json, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

fn fatal_defaults(msg: String) -> ! {
    eprintln!("{msg}");
    std::process::abort();
}

/// A default's value: the TOML types the defaults use, as static data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum V {
    /// An integer.
    Int(i64),
    /// A boolean.
    Bool(bool),
    /// A string.
    Str(&'static str),
    /// A list.
    List(&'static [V]),
    /// A table, as (key, value) pairs in key order.
    Table(&'static [(&'static str, V)]),
}

impl V {
    /// The string, if this is one.
    pub fn as_str(&self) -> Option<&'static str> {
        match self {
            V::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The integer, if this is one.
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            V::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// The boolean, if this is one.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            V::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The items, if this is a list.
    pub fn as_array(&self) -> Option<&'static [V]> {
        match self {
            V::List(a) => Some(a),
            _ => None,
        }
    }

    /// The pairs, if this is a table.
    pub fn as_table(&self) -> Option<&'static [(&'static str, V)]> {
        match self {
            V::Table(t) => Some(t),
            _ => None,
        }
    }

    /// The field `key` of a table.
    pub fn get(&self, key: &str) -> Option<&'static V> {
        self.as_table()?.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// A string field of a table (empty when missing or not a string).
    pub fn str_field(&self, key: &str) -> &'static str {
        self.get(key).and_then(V::as_str).unwrap_or("")
    }

    /// The strings of a list (non-strings skipped).
    pub fn strings(&self) -> Vec<&'static str> {
        self.as_array().map(|a| a.iter().filter_map(V::as_str).collect()).unwrap_or_default()
    }

    /// The value as JSON, for `--json` output.
    pub fn to_json(&self) -> Json {
        match self {
            V::Int(n) => json!(n),
            V::Bool(b) => json!(b),
            V::Str(s) => json!(s),
            V::List(a) => Json::Array(a.iter().map(V::to_json).collect()),
            V::Table(t) => Json::Object(t.iter().map(|(k, v)| (k.to_string(), v.to_json())).collect()),
        }
    }
}

/// One setting as shipped.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry {
    /// `section.name`.
    pub key: &'static str,
    /// File the entry ships in.
    pub file: &'static str,
    /// The default value.
    pub value: V,
    /// One-sentence description.
    pub doc: &'static str,
    /// Environment variable that overrides a numeric value, if any.
    pub env: Option<&'static str>,
    /// Lower clamp for a numeric value.
    pub min: Option<i64>,
    /// Upper clamp for a numeric value.
    pub max: Option<i64>,
    /// Unit of a numeric value (documentation only).
    pub unit: Option<&'static str>,
}

/// The value type a source read of a setting expects (collected by `build.rs`, see `build_support/keyscan.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Any type: the key must exist.
    Any,
    /// An integer.
    Int,
    /// A string.
    Str,
    /// A list.
    List,
}

/// The keys this build reads, with the type each read expects: a plugin whose defaults lack one, or give it another
/// type, is rejected at load.
pub fn required() -> &'static [(&'static str, Kind)] {
    // the schema `init()` installed (generated from the engine's sources by the facade's build script); empty before `init()`
    SCHEMA.get().copied().unwrap_or(&[])
}

static SCHEMA: std::sync::OnceLock<&'static [(&'static str, Kind)]> = std::sync::OnceLock::new();

/// Install the settings schema (the keys this build reads, generated by the root package's build script from every engine source
/// directory). Called by `init()`; the first call wins.
pub fn install_schema(keys: &'static [(&'static str, Kind)]) {
    crate::discard::harmless(SCHEMA.set(keys).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("schema");
}

enum Backend {
    Full(load::Data),
    Lazy(load::Lazy),
}

/// The active snapshot. An `ArcSwapOption`, not a `RwLock`: every settings read loads it, from every daemon thread at once, and a
/// read lock's shared counter made those reads queue on one cache line (#195 A/B, 8 reader threads: 733 ns a read under
/// `RwLock`, 84 ns under arc-swap; equal when uncontended). Writers (init, reload) are serialized by [`CUR_W`].
static CUR: ArcSwapOption<Backend> = ArcSwapOption::const_empty();
static CUR_W: Mutex<()> = Mutex::new(());
static CLIENT: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static CACHE_WRITES: AtomicBool = AtomicBool::new(false);
static AFTER_TO_DAEMON: AtomicBool = AtomicBool::new(false);
static AFTER_IN_BACKGROUND: AtomicBool = AtomicBool::new(false);

/// Make [`init`] read the daemon's snapshot cache (the thin hook client) instead of parsing the plugin's files. Call before
/// the first read.
pub fn use_cache() {
    CLIENT.store(true, Ordering::SeqCst);
}

/// Let loads write the snapshot cache (the daemon, and a client that had to parse the files itself). Off by default so
/// in-process tests and one-off commands never touch the state directory.
pub fn write_cache_on_load() {
    CACHE_WRITES.store(true, Ordering::SeqCst);
}

/// True when a snapshot is already active in this process. Unlike every typed getter it never loads one (and so can never abort on a
/// missing plugin root): code on a process's exit path asks this before it reads any setting.
pub fn is_loaded() -> bool {
    CUR.load().is_some()
}

fn current() -> Option<Arc<Backend>> {
    CUR.load_full()
}

/// Install `b` unless a snapshot is already active (a concurrent `init` won).
fn install_first(b: Backend) {
    let _w = CUR_W.lock().unwrap_or_else(|e| e.into_inner());
    if CUR.load().is_none() {
        CUR.store(Some(Arc::new(b)));
    }
}

fn cache_best_effort(d: &load::Data) {
    if CACHE_WRITES.load(Ordering::SeqCst)
        && let Some(p) = crate::bootstrap::cache_path()
    {
        crate::discard::harmless(load::write_cache(d, &p)); // keep: the cache only speeds up the thin client; the next load rewrites it
    }
}

/// Make a load leave the heal and the last-known-good copy ([`load::after`]) to the daemon the hook client starts: that work
/// writes and syncs every defaults file, over a second on a cold state directory, which ran out the wrapper's deadline before
/// the client reached the daemon, so a cold call never started one. The daemon does it at its own start. A client that may
/// not start a daemon (`env.nospawn`) still does it, as nothing else would.
pub fn leave_after_load_to_daemon() {
    AFTER_TO_DAEMON.store(true, Ordering::SeqCst);
}

/// Let a long-lived process (the daemon) do the work after its FIRST load ([`load::after`]) on a thread of its own when
/// `defaults_load.after_load_background` is 1, so the load returns before it: on a fresh state directory that work writes and
/// syncs every defaults file of the last-known-good copy (about 0.6 s alone, several seconds with many daemons starting at once),
/// and a daemon that is still doing it has not reached its accept loop, so every guard call that waits for it runs out of its cold
/// wait (`client.cold_guard_wait_ms`) and is held as load (#885). Only the first load is moved: a reload does that work inline,
/// except while the first load's work is still running, when it is queued behind it (see [`Handoff`]); two loads never write the
/// last-known-good copy at once. Call before the first read.
pub fn after_load_in_background() {
    AFTER_IN_BACKGROUND.store(true, Ordering::SeqCst);
}

/// One load's after-work ([`load::after`]).
struct AfterJob {
    report: load::Report,
    root: PathBuf,
    generation: u64,
}

/// Serializes the after-work of every load without making a reload wait for the first load's background work: while that work
/// runs (`busy`), a reload's job is queued and the background thread runs it next, in arrival order; otherwise the reload runs its
/// job inline under the same lock. A reload that waited instead (the lock alone) held its caller (`ctl reload`, the rules watcher)
/// for the whole first last-known-good write, which on a loaded machine outlived `client.ctl_timeout_ms`, so the reload was
/// answered with nothing (#885). Jobs are never merged: each load's fallback notes are logged. Only the first load starts a
/// background run, so the queue holds at most the reloads of that window.
struct Handoff<J> {
    busy: bool,
    jobs: std::collections::VecDeque<J>,
}

impl<J> Handoff<J> {
    const fn new() -> Handoff<J> {
        Handoff { busy: false, jobs: std::collections::VecDeque::new() }
    }
}

static AFTER_QUEUE: std::sync::Mutex<Handoff<AfterJob>> = std::sync::Mutex::new(Handoff::new());
/// The layer code a rejection is logged under when the live snapshot answered it (beside `edited`, `lkg`, `pristine`).
const LIVE_LAYER: &str = "live";
/// The generation of the latest load whose after-work (the last-known-good write) was handed off, and of the latest one whose
/// write succeeded. Equal: the copy on disk holds the live snapshot's files; behind: see [`lkg_behind`].
static LKG_OWED: AtomicU64 = AtomicU64::new(0);
static LKG_KEPT: AtomicU64 = AtomicU64::new(0);

fn lock_handoff<J>(q: &std::sync::Mutex<Handoff<J>>) -> std::sync::MutexGuard<'_, Handoff<J>> {
    q.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Run the work now (`inline`), under the queue's lock, unless a background run is in flight: then queue its job (`job`) for that
/// run. True when queued.
fn hand_off<J>(q: &std::sync::Mutex<Handoff<J>>, job: impl FnOnce() -> J, inline: impl FnOnce()) -> bool {
    let mut g = lock_handoff(q);
    if g.busy {
        g.jobs.push_back(job());
        return true;
    }
    inline();
    false
}

/// Mark a background run in flight with `job` as its first job; [`drain`] then runs it.
fn begin_background<J>(q: &std::sync::Mutex<Handoff<J>>, job: J) {
    let mut g = lock_handoff(q);
    g.busy = true;
    g.jobs.push_back(job);
}

/// The background run: every queued job in order, outside the lock; the run ends (`busy` cleared) only under the lock with the
/// queue empty, so a job queued meanwhile is never left behind.
fn drain<J>(q: &std::sync::Mutex<Handoff<J>>, run: impl Fn(&J)) {
    loop {
        let job = {
            let mut g = lock_handoff(q);
            match g.jobs.pop_front() {
                Some(j) => j,
                None => {
                    g.busy = false;
                    return;
                }
            }
        };
        run(&job);
    }
}

/// Whether a load answered a rejected file, setting or whole set from a copy behind the edited files (the last-known-good or
/// pristine copy). A setting the edited files merely lack (`missing_key` answered by the pristine copy) is not a rejection; a whole
/// set rejected for a required setting (`missing_key` answered by the last-known-good copy) is.
fn fell_back(report: &load::Report) -> bool {
    report.notes.iter().any(|n| n.layer != load::Layer::Edited && !(n.code == "missing_key" && n.layer == load::Layer::Pristine))
}

/// Whether the last-known-good copy on disk is behind the live snapshot: the after-work of a load that is already live has not
/// written it yet (queued behind the first load's background run) or failed to (a full disk). A fallback to that copy would then
/// revert an accepted edit.
fn lkg_behind() -> bool {
    LKG_KEPT.load(Ordering::SeqCst) < LKG_OWED.load(Ordering::SeqCst)
}

fn run_after(job: &AfterJob) {
    after_and_keep(&job.report, &job.root, job.generation);
}

/// One load's after-work; a written last-known-good copy marks that load's generation kept.
fn after_and_keep(report: &load::Report, root: &Path, generation: u64) {
    if load::after(report, root) {
        LKG_KEPT.fetch_max(generation, Ordering::SeqCst);
    }
}

/// Whether this load's after-work goes to a thread of its own: only the first load of a process that asked for it
/// ([`after_load_in_background`]) with the switch at 1. The request is consumed by the first load whatever the switch says, so
/// every later load (a reload) is inline.
fn after_in_background(switch: u64) -> bool {
    AFTER_IN_BACKGROUND.swap(false, Ordering::SeqCst) && switch == 1
}

/// What follows a load that may write (the daemon, a client that parsed the files): log its fallbacks, keep the
/// last-known-good copy. In-process tests and one-off commands write nothing.
fn after_load(report: &load::Report, root: &Path) {
    if CACHE_WRITES.load(Ordering::SeqCst) && !(AFTER_TO_DAEMON.load(Ordering::SeqCst) && env_var("nospawn").is_none()) {
        let generation = generation();
        LKG_OWED.fetch_max(generation, Ordering::SeqCst);
        let job = || AfterJob { report: report.clone(), root: root.to_path_buf(), generation };
        if after_in_background(num("defaults_load.after_load_background")) {
            begin_background(&AFTER_QUEUE, job());
            let spawned = std::thread::Builder::new().name("ah-defaults-after".into()).spawn(|| drain(&AFTER_QUEUE, run_after));
            if crate::discard::logged_ok("defaults_after_load_thread", spawned).is_none() {
                // no thread: do the work here, so the run ends and no later reload is queued for a run that never comes
                drain(&AFTER_QUEUE, run_after);
            }
            return;
        }
        // the report is cloned only when the job is queued; an inline run borrows the caller's
        hand_off(&AFTER_QUEUE, job, || after_and_keep(report, root, generation));
    }
}

/// Load the defaults if nothing is loaded yet. Idempotent. In cache mode ([`use_cache`]) this reads the snapshot cache and
/// parses the plugin's files only when the cache is missing or belongs to another plugin root.
pub fn init() -> Result<(), DefaultsError> {
    if current().is_some() {
        return Ok(());
    }
    let cache = crate::bootstrap::cache_path();
    if CLIENT.load(Ordering::SeqCst) {
        let want = crate::bootstrap::env_root();
        if let Some(lazy) = cache.as_deref().and_then(|c| load::Lazy::open(c, want.as_deref())) {
            install_first(Backend::Lazy(lazy));
            return Ok(());
        }
    }
    let cached = cache.as_deref().and_then(load::cache_root);
    let root = crate::bootstrap::locate_root(cached.as_deref()).ok_or_else(|| DefaultsError {
        code: "no_root",
        file: String::new(),
        key: String::new(),
        detail: "no plugin root with engine/defaults/index.toml (see bootstrap)".into(),
    })?;
    let mut data = load::load(&root, None)?;
    cache_best_effort(&data);
    let (report, root) = (data.report.clone(), data.root().to_path_buf());
    data.report.clean = Vec::new(); // the files' text is only for `after_load`; the snapshot keeps the notes, not a second copy of every file
    install_first(Backend::Full(data));
    GENERATION.fetch_add(1, Ordering::SeqCst);
    after_load(&report, &root);
    Ok(())
}

/// A value derived from the defaults (a compiled regex, a parsed table) that stays valid until the defaults change. It is
/// rebuilt on first use after each applied reload; the previous one is dropped when its last user lets go of it, so a reload
/// leaves nothing behind. Reads take a shared lock only.
pub struct Cache<T: 'static> {
    slot: RwLock<Option<(u64, Arc<T>)>>,
}

impl<T: 'static> Cache<T> {
    /// An empty cache.
    pub const fn new() -> Cache<T> {
        Cache { slot: RwLock::new(None) }
    }

    /// The value built by `build` for the current defaults.
    pub fn get_or_init(&self, build: impl FnOnce() -> T) -> Arc<T> {
        let generation = generation();
        if let Some((g, v)) = &*self.slot.read().unwrap_or_else(|e| e.into_inner())
            && *g == generation
        {
            return Arc::clone(v);
        }
        let mut w = self.slot.write().unwrap_or_else(|e| e.into_inner());
        if let Some((g, v)) = &*w
            && *g == generation
        {
            return Arc::clone(v);
        }
        let v = Arc::new(build());
        *w = Some((generation, Arc::clone(&v)));
        v
    }
}

impl<T: 'static> Default for Cache<T> {
    fn default() -> Self {
        Cache::new()
    }
}

/// What a [`reload`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Reloaded {
    /// A new snapshot is active.
    Applied,
    /// The files read the same as the active snapshot.
    Unchanged,
}

/// Read the plugin at `root` (the active root when `None`) and swap it in when it validates and differs from the active
/// snapshot. On any error the active snapshot stays. Only a full (daemon / tooling) snapshot can be reloaded.
pub fn reload(root: Option<&Path>) -> Result<Reloaded, DefaultsError> {
    let prev = current();
    let prev_data = match prev.as_deref() {
        Some(Backend::Full(d)) => Some(d),
        _ => None,
    };
    let root = root.map(Path::to_path_buf).or_else(|| prev_data.map(|d| d.root().to_path_buf())).ok_or_else(|| DefaultsError {
        code: "no_root",
        file: String::new(),
        key: String::new(),
        detail: "nothing to reload".into(),
    })?;
    let mut data = load::load(&root, prev_data)?;
    // A rejected edit falls back to the last-known-good copy, which the after-work of every accepted load writes. When that write is
    // still queued (behind the first load's background run) or failed (a full disk), the copy on disk predates an edit that is
    // already live, and the fallback would silently revert it: keep the live snapshot instead (it is the newest validated set) and
    // log each rejection as answered by it. Never waits (#885). Its report is not kept as last-known-good: its clean files are not
    // live.
    if fell_back(&data.report)
        && lkg_behind()
        && let Some(p) = prev_data
        && p.root() == data.root()
    {
        load::log_fallbacks(&data.report, Some(LIVE_LAYER));
        return Ok(Reloaded::Unchanged);
    }
    if let Some(p) = prev_data
        && p.root() == data.root()
        && p.entries.len() == data.entries.len()
        && p.entries.iter().zip(data.entries.iter()).all(|(a, b)| std::ptr::eq(*a, *b))
    {
        // the same values, but possibly from another layer (a broken edit answered by its last-known-good copy): say so
        after_load(&data.report, data.root());
        return Ok(Reloaded::Unchanged);
    }
    cache_best_effort(&data);
    let (report, root) = (data.report.clone(), data.root().to_path_buf());
    data.report.clean = Vec::new(); // as in `init`
    {
        let _w = CUR_W.lock().unwrap_or_else(|e| e.into_inner());
        CUR.store(Some(Arc::new(Backend::Full(data))));
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    after_load(&report, &root);
    Ok(Reloaded::Applied)
}

/// Counts up by one per applied snapshot in this process.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

/// The plugin root the active snapshot was read from.
pub fn root() -> Option<PathBuf> {
    match current()?.as_ref() {
        Backend::Full(d) => Some(d.root().to_path_buf()),
        Backend::Lazy(l) => Some(l.root().to_path_buf()),
    }
}

/// What the active (full) snapshot's load did besides producing values: the fallbacks it took and the settings it could heal.
/// `None` for the thin client's cache snapshot, which keeps no report.
pub fn load_report() -> Option<Report> {
    match current()?.as_ref() {
        Backend::Full(d) => Some(d.report.clone()),
        Backend::Lazy(_) => None,
    }
}

/// Note a failed load where it can be found (see `load::report_unavailable`).
pub fn report_unavailable(e: &DefaultsError) {
    load::report_unavailable(e);
}

/// Log a daemon that could not start for want of defaults as a crash (see `load::log_start_failure`).
pub fn log_start_failure(e: &DefaultsError) {
    load::log_start_failure(e);
}

/// The snapshot, loading it on first use. Panics (a bug) when nothing can be loaded: entry points call [`init`] first and
/// answer "unavailable" instead of getting here.
fn backend() -> Arc<Backend> {
    if let Some(b) = current() {
        return b;
    }
    if let Err(e) = init() {
        fatal_defaults(format!("shipped defaults unavailable: {e}"));
    }
    current().unwrap_or_else(|| fatal_defaults("init() installed a snapshot".to_string()))
}

/// The owner's layered values over the shipped ones (#195): the settings `settings.json` and the engine's `config.toml` set, as
/// resolved by `cfgstore` (its precedence, its locked keys, its restart-only hold), sorted by key. The accessors below read
/// through it, so every `defaults::*` read answers the EFFECTIVE value; the environment layer stays where it was (`num` reads
/// the setting's own variable first). Only keys whose value comes from a file are here; a key the files do not set reads the
/// shipped value. Null while the files set nothing (the usual case, and every in-process test).
///
/// Each installed table is leaked, like the values in it, so a read is ONE atomic load and a binary search: no guard, no reference
/// count, no lock (an arc-swap guard here cost about 30 ns a read, measured, on top of the snapshot load every read already does).
/// The leak is one table per applied config change (a few hundred bytes for a large file), recorded with `mem::note_leak`.
/// Writers are serialized by [`OVERLAY_W`].
static OVERLAY: AtomicPtr<Table> = AtomicPtr::new(std::ptr::null_mut());
/// Every value and table ever installed, so a config that goes back to an earlier content (a reload loop, an editor's undo) reuses
/// what it leaked then: the leak is bounded by the number of DISTINCT contents, not by the number of reloads.
type Table = Vec<(&'static str, &'static V)>;
struct Pool {
    values: Vec<(&'static str, &'static V)>,
    tables: Vec<&'static Table>,
}
static OVERLAY_W: Mutex<Pool> = Mutex::new(Pool { values: Vec::new(), tables: Vec::new() });

fn overlay_table() -> Option<&'static [(&'static str, &'static V)]> {
    let p = OVERLAY.load(Ordering::Acquire);
    // SAFETY: a non-null pointer was made by `Box::leak` in `set_overlay` and is never freed, so it is valid for 'static; the
    // table is never written after it is published (the Release store pairs with this Acquire load).
    (!p.is_null()).then(|| unsafe { &*p }.as_slice())
}

fn overlaid(key: &str) -> Option<&'static V> {
    let o = overlay_table()?;
    o.binary_search_by(|(k, _)| (*k).cmp(key)).ok().and_then(|i| o.get(i)).map(|e| e.1)
}

/// A JSON value as static data in the shape of the shipped default `d` (the layers have already checked the shape). `None` for a
/// value no setting can hold (a float, a null), which then reads as the shipped value.
fn leak_value(j: &Json) -> Option<V> {
    let leak_str = |s: &str| -> &'static str {
        crate::mem::note_leak(s.len());
        Box::leak(s.to_string().into_boxed_str())
    };
    Some(match j {
        Json::Bool(b) => V::Bool(*b),
        Json::Number(n) => V::Int(n.as_i64()?),
        Json::String(s) => V::Str(leak_str(s)),
        Json::Array(a) => {
            let items: Vec<V> = a.iter().map(leak_value).collect::<Option<_>>()?;
            crate::mem::note_leak(items.len() * std::mem::size_of::<V>());
            V::List(Box::leak(items.into_boxed_slice()))
        }
        Json::Object(o) => {
            let mut pairs: Vec<(&'static str, V)> = o.iter().map(|(k, v)| Some((leak_str(k), leak_value(v)?))).collect::<Option<_>>()?;
            pairs.sort_by(|a, b| a.0.cmp(b.0));
            crate::mem::note_leak(pairs.len() * std::mem::size_of::<(&str, V)>());
            V::Table(Box::leak(pairs.into_boxed_slice()))
        }
        Json::Null => return None,
    })
}

/// Install the owner's layered values (`cfgstore` calls this with every setting a file supplies; see [`OVERLAY`]). A value equal to
/// the one already installed for its key is reused, so the leak is bounded by the number of distinct edits. A change bumps
/// [`generation`], so values derived from settings ([`Cache`]) are rebuilt. Keys that are not shipped are ignored.
pub fn set_overlay(values: &[(&str, Json)]) {
    let mut pool = OVERLAY_W.lock().unwrap_or_else(|e| e.into_inner());
    let mut next: Table = Vec::with_capacity(values.len());
    for (key, j) in values {
        let Some(e) = find(key) else { continue };
        let reuse = pool.values.iter().find(|(k, v)| *k == e.key && v.to_json() == *j).map(|(_, v)| *v);
        let v = match reuse {
            Some(v) => v,
            None => match leak_value(j) {
                Some(v) => {
                    crate::mem::note_leak(std::mem::size_of::<V>());
                    let v: &'static V = Box::leak(Box::new(v));
                    pool.values.push((e.key, v));
                    v
                }
                None => continue,
            },
        };
        next.push((e.key, v));
    }
    next.sort_by(|a, b| a.0.cmp(b.0));
    next.dedup_by(|a, b| a.0 == b.0);
    let same = |t: &Table| t.len() == next.len() && t.iter().zip(&next).all(|(a, b)| a.0 == b.0 && std::ptr::eq(a.1, b.1));
    let cur = OVERLAY.load(Ordering::Acquire);
    // SAFETY: as in `overlay_table`: a non-null pointer is a leaked, never-written table
    let unchanged = if cur.is_null() { next.is_empty() } else { same(unsafe { &*cur }) };
    if unchanged {
        return;
    }
    let table: *mut Table = if next.is_empty() {
        std::ptr::null_mut()
    } else if let Some(t) = pool.tables.iter().find(|t| same(t)) {
        std::ptr::from_ref::<Table>(t).cast_mut()
    } else {
        crate::mem::note_leak(next.len() * std::mem::size_of::<(&str, &V)>());
        let t: &'static mut Table = Box::leak(Box::new(next));
        let p = std::ptr::from_mut(t);
        // SAFETY: `p` is the just-leaked table, valid for 'static and never written again
        pool.tables.push(unsafe { &*p });
        p
    };
    OVERLAY.store(table, Ordering::Release);
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// The keys the overlay sets now, with their values (`config --json` tooling and tests).
pub fn overlay() -> Vec<(&'static str, &'static V)> {
    overlay_table().map(<[_]>::to_vec).unwrap_or_default()
}

/// The entry for `key`, if shipped. The hot path of every settings read: a guard load of the snapshot, no reference count.
fn find(key: &str) -> Option<&'static Entry> {
    let g = CUR.load();
    match g.as_deref() {
        Some(Backend::Full(d)) => d.find(key),
        Some(Backend::Lazy(l)) => l.find(key),
        None => {
            drop(g);
            match backend().as_ref() {
                Backend::Full(d) => d.find(key),
                Backend::Lazy(l) => l.find(key),
            }
        }
    }
}

fn entry(key: &str) -> &'static Entry {
    find(key).unwrap_or_else(|| fatal_defaults(format!("defaults key {key:?} is not shipped (a source reference the `defaults` tests should have caught)")))
}

/// The entry for `key`, if shipped (without panicking).
pub fn get(key: &str) -> Option<&'static Entry> {
    find(key)
}

/// True when `key` is shipped (without panicking, unlike the typed getters).
pub fn has(key: &str) -> bool {
    find(key).is_some()
}

/// The effective value of `key`: the owner's file layers ([`set_overlay`]) over the shipped default. The environment layer
/// applies to numeric settings only and is read by [`num`].
pub fn raw(key: &str) -> &'static V {
    overlaid(key).unwrap_or_else(|| &entry(key).value)
}

/// The value of `key` as shipped, ignoring the owner's files (the schema: what the layers resolve over).
pub fn shipped(key: &str) -> &'static V {
    &entry(key).value
}

/// A numeric setting, resolved in the documented order (`cfgstore`, D18): its `env` variable when that holds a number, else the
/// owner's files ([`set_overlay`]), else the shipped default; then clamped to its `min`/`max`.
pub fn num(key: &str) -> u64 {
    let e = entry(key);
    let value = overlaid(key).unwrap_or(&e.value);
    let default = value.as_integer().unwrap_or_else(|| fatal_defaults(format!("defaults key {key:?} is not an integer"))).max(0) as u64;
    let mut v = e.env.and_then(|n| std::env::var(n).ok()).and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(default);
    if let Some(min) = e.min {
        v = v.max(min.max(0) as u64);
    }
    if let Some(max) = e.max {
        v = v.min(max.max(0) as u64);
    }
    v
}

/// A numeric setting with a per-event override: the `event` row of the table setting `table_key` when it has one, else `key`
/// (resolved by [`num`]). A set environment variable of `key` wins over the table for every event.
pub fn num_for_event(key: &str, table_key: &str, event: &str) -> u64 {
    let base = num(key);
    if entry(key).env.and_then(|n| std::env::var(n).ok()).is_some_and(|s| s.trim().parse::<u64>().is_ok()) {
        return base;
    }
    raw(table_key).get(event).and_then(V::as_integer).map_or(base, |v| v.max(0) as u64)
}

/// A numeric setting expressed in milliseconds, as a `Duration`.
pub fn millis(key: &str) -> std::time::Duration {
    std::time::Duration::from_millis(num(key))
}

/// A numeric setting expressed in seconds, as a `Duration`.
pub fn secs(key: &str) -> std::time::Duration {
    std::time::Duration::from_secs(num(key))
}

/// A string setting.
pub fn text(key: &str) -> &'static str {
    raw(key).as_str().unwrap_or_else(|| fatal_defaults(format!("defaults key {key:?} is not a string")))
}

/// A list-of-strings setting.
pub fn list(key: &str) -> Vec<&'static str> {
    raw(key).as_array().unwrap_or_else(|| fatal_defaults(format!("defaults key {key:?} is not a list"))).iter().filter_map(V::as_str).collect()
}

/// A string setting split on whitespace (compact option-name sets).
pub fn words(key: &str) -> Vec<&'static str> {
    text(key).split_whitespace().collect()
}

/// A message with `{name}` placeholders replaced by `args`. Unknown placeholders are left as written.
pub fn render(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    fill(text(key), args)
}

/// Replace `{name}` in `template` with the matching value of `args`.
pub fn fill(template: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = template.to_string();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

/// Like [`fill`], in one pass: a value is inserted as written, so a `{name}` inside a value (a task subject) is never expanded.
pub fn fill_once(template: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let hit = tail.find('}').and_then(|close| args.iter().find(|(name, _)| tail[1..close] == **name).map(|(_, v)| (close, v)));
        match hit {
            Some((close, v)) => {
                out.push_str(&v.to_string());
                rest = &tail[close + 1..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The environment variable that overrides the numeric setting `key`, if it has one.
pub fn env_of(key: &str) -> Option<&'static str> {
    entry(key).env
}

/// The name of the environment variable shipped as `env.<name>`.
pub fn env_name(name: &str) -> &'static str {
    text(&format!("env.{name}"))
}

/// Read the environment variable shipped as `env.<name>`.
pub fn env_var(name: &str) -> Option<String> {
    std::env::var(env_name(name)).ok()
}

/// The settings whose key starts with `prefix`, without reading the rest (the thin client asks for `cmd.` and `dispatch.hooks_`).
pub fn with_prefix(prefix: &str) -> Vec<&'static Entry> {
    match backend().as_ref() {
        Backend::Full(d) => d.entries.iter().copied().filter(|e| e.key.starts_with(prefix)).collect(),
        Backend::Lazy(l) => l.with_prefix(prefix),
    }
}

/// Descriptors for one settings.json switch or enum, without loading unrelated defaults in a hook client.
pub fn setting_entries(section: &str, name: &str) -> Vec<&'static Entry> {
    match backend().as_ref() {
        Backend::Full(d) => d.entries.iter().copied().filter(|e| e.value.str_field("section") == section && e.value.str_field("key") == name).collect(),
        Backend::Lazy(l) => l.setting_entries(section, name),
    }
}

/// Every shipped setting, in file order (sorted by key within a file). A cache-backed snapshot has no docs and lists by key.
pub fn all() -> Arc<[&'static Entry]> {
    match backend().as_ref() {
        Backend::Full(d) => d.entries.clone(),
        Backend::Lazy(l) => l.all().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #885 P2: `defaults_load.after_load_background` 0 keeps the first load's after-work (the last-known-good write) inline, and
    /// with it at 1 only the first load goes to a thread: a reload is always inline.
    #[test]
    fn only_the_first_load_writes_in_the_background_and_the_switch_at_zero_keeps_it_inline() {
        after_load_in_background();
        assert!(!after_in_background(0), "the switch at 0: the first load writes inline");
        assert!(!after_in_background(1), "the request was consumed by the first load: a reload writes inline");
        after_load_in_background();
        assert!(after_in_background(1), "the switch at 1: the first load writes in the background");
        assert!(!after_in_background(1), "a reload after it writes inline");
    }

    /// #885: a reload that arrives while the first load's background after-work runs is queued behind it and returns at once (it
    /// never waits for that work: `ctl reload` answered nothing past client.ctl_timeout_ms); the run then does both jobs in order,
    /// ends, and the next reload runs inline.
    #[test]
    fn a_reload_during_the_background_first_load_is_queued_not_waited_for_and_runs_after_it_in_order() {
        use std::sync::{Arc, Mutex, mpsc};
        static Q: Mutex<Handoff<u32>> = Mutex::new(Handoff::new());
        let done: Arc<Mutex<Vec<u32>>> = Arc::default();
        let (release, gate) = mpsc::channel::<()>();
        let (started_tx, started) = mpsc::channel::<()>();
        begin_background(&Q, 1);
        let worker = {
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                drain(&Q, |j| {
                    if *j == 1 {
                        started_tx.send(()).unwrap();
                        gate.recv().unwrap(); // the first load's work is still running until released
                    }
                    done.lock().unwrap().push(*j);
                })
            })
        };
        started.recv().unwrap();
        let ran_inline = Arc::new(Mutex::new(false));
        let r = Arc::clone(&ran_inline);
        // returns while job 1 is still blocked: had it waited, this line would deadlock before `release` is sent
        assert!(hand_off(&Q, || 2, move || *r.lock().unwrap() = true), "queued behind the background run");
        assert!(!*ran_inline.lock().unwrap(), "a queued reload does not run inline");
        assert!(done.lock().unwrap().is_empty(), "nothing finished yet: the reload did not wait");
        release.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(*done.lock().unwrap(), vec![1, 2], "both jobs, in arrival order");
        assert!(!lock_handoff(&Q).busy, "the run ended with the queue empty");
        let d = Arc::clone(&done);
        assert!(!hand_off(&Q, || 3, move || d.lock().unwrap().push(3)), "after the run a reload is inline");
        assert_eq!(*done.lock().unwrap(), vec![1, 2, 3]);
    }

    /// A rejection answered by a later layer counts as a fallback, a whole set rejected for a required setting too; a setting the
    /// edited files merely lack (answered by the pristine copy) does not.
    #[test]
    fn only_a_rejection_answered_behind_the_edited_files_counts_as_a_fallback() {
        let note = |code: &'static str, layer| load::Note { code, file: "engine.toml".into(), key: String::new(), layer, detail: String::new() };
        let rep = |notes| load::Report { notes, ..load::Report::default() };
        assert!(fell_back(&rep(vec![note("parse", load::Layer::Lkg)])));
        assert!(fell_back(&rep(vec![note("doc", load::Layer::Pristine)])));
        assert!(fell_back(&rep(vec![note("missing_key", load::Layer::Lkg)])), "the whole set rejected for a required setting");
        assert!(!fell_back(&rep(vec![note("missing_key", load::Layer::Pristine)])), "a merely missing setting is no rejection");
        assert!(!fell_back(&rep(vec![note("parse", load::Layer::Edited)])));
        assert!(!fell_back(&rep(vec![])));
    }

    /// A plugin copy (with its pristine copy) read by this process as a daemon would: its own state directory, loads that write the
    /// cache and the last-known-good copy, and a first load whose last-known-good copy is on disk.
    #[allow(clippy::undocumented_unsafe_blocks)] // test-only env mutation: nextest runs each test in a process of its own
    fn daemon_like(tag: &str) -> PathBuf {
        let root = load::plugin_with_pristine(tag);
        let state = root.parent().unwrap().join("state");
        std::fs::create_dir_all(&state).unwrap();
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("AH_ENGINE_DIR", &state) };
        write_cache_on_load();
        assert_eq!(reload(Some(&root)).unwrap(), Reloaded::Applied);
        assert!(!lkg_behind(), "the first load's last-known-good copy is on disk");
        root
    }

    fn live_answered() -> bool {
        crate::health::events().iter().any(|e| e.kind == "defaults_fallback" && e.detail.contains(&format!("the {LIVE_LAYER} copy")))
    }

    /// #885 G5: an accepted edit is live but its last-known-good write is still queued (the first load's background run is in
    /// flight); a broken edit then must not revert it to the older copy on disk. Once the write lands, the normal fallback answers
    /// the same value.
    #[test]
    fn a_broken_edit_while_the_accepted_edits_write_is_queued_keeps_the_accepted_value() {
        let root = daemon_like("g5-queued");
        let edited = root.join(crate::bootstrap::DEFAULTS_DIR);
        lock_handoff(&AFTER_QUEUE).busy = true; // a background run in flight that has not reached this load's write
        load::set_int(&root, "engine.toml", "daemon.queue", 47);
        assert_eq!(reload(None).unwrap(), Reloaded::Applied);
        assert_eq!(num("daemon.queue"), 47);
        assert!(lkg_behind(), "the accepted edit's write is queued");
        load::corrupt(&edited, "engine.toml");
        assert_eq!(reload(None).unwrap(), Reloaded::Unchanged, "the live snapshot answers, not the older copy on disk");
        assert_eq!(num("daemon.queue"), 47, "the accepted edit stays live");
        assert!(live_answered(), "the rejection is logged as answered by the live snapshot");
        drain(&AFTER_QUEUE, run_after); // the queued write lands
        assert!(!lkg_behind());
        assert_eq!(reload(None).unwrap(), Reloaded::Unchanged);
        assert_eq!(num("daemon.queue"), 47, "now the last-known-good copy on disk holds it");
        crate::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
    }

    /// #885 G5: the same when the accepted edit's last-known-good write FAILED (here: an unwritable copy, as on a full disk): the
    /// older copy stays on disk, and a broken edit still keeps the accepted value.
    #[test]
    fn a_broken_edit_after_the_accepted_edits_write_failed_keeps_the_accepted_value() {
        use std::os::unix::fs::PermissionsExt;
        let root = daemon_like("g5-failed");
        let lkg = crate::bootstrap::lkg_dir().unwrap();
        let dirs: Vec<PathBuf> = std::fs::read_dir(&lkg).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        assert!(!dirs.is_empty(), "the first load wrote a last-known-good copy");
        struct Restore(Vec<PathBuf>);
        impl Drop for Restore {
            fn drop(&mut self) {
                for d in &self.0 {
                    crate::discard::harmless(std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)));
                }
            }
        }
        for d in &dirs {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        let restore = Restore(dirs);
        load::set_int(&root, "engine.toml", "daemon.queue", 47);
        assert_eq!(reload(None).unwrap(), Reloaded::Applied);
        assert!(crate::health::events().iter().any(|e| e.kind == "defaults_lkg_failed"), "the write failed");
        assert!(lkg_behind(), "a failed write leaves the copy on disk behind the live snapshot");
        load::corrupt(&root.join(crate::bootstrap::DEFAULTS_DIR), "engine.toml");
        assert_eq!(reload(None).unwrap(), Reloaded::Unchanged);
        assert_eq!(num("daemon.queue"), 47, "the accepted edit stays live");
        assert!(live_answered());
        drop(restore);
        crate::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
    }

    #[test]
    fn cache_drops_the_previous_generation_when_the_defaults_change() {
        use std::sync::Weak;
        let cache: Cache<u8> = Cache::new();
        let first = cache.get_or_init(|| 1);
        let weak: Weak<u8> = Arc::downgrade(&first);
        assert!(Arc::ptr_eq(&first, &cache.get_or_init(|| 2)), "same generation: the built value is reused");
        drop(first);
        assert!(weak.upgrade().is_some(), "the cache still holds the current generation");
        GENERATION.fetch_add(1, Ordering::SeqCst);
        let second = cache.get_or_init(|| 3);
        assert_eq!(*second, 3, "rebuilt after the generation moved");
        assert!(weak.upgrade().is_none(), "the previous generation is released, not kept beside the new one");
    }

    #[test]
    fn every_setting_has_a_value_and_a_sentence_doc() {
        assert!(all().len() > 100, "defaults are not being enumerated: {}", all().len());
        for e in all().iter().copied() {
            assert!(e.doc.trim().ends_with('.'), "{} doc should be a sentence ending in a period: {:?}", e.key, e.doc);
            assert!(has(e.key));
        }
    }

    #[test]
    fn keys_are_unique_and_the_index_is_sorted() {
        let mut seen = std::collections::HashSet::new();
        for e in all().iter().copied() {
            assert!(seen.insert(e.key), "duplicate setting {}", e.key);
        }
        for e in all().iter().copied() {
            assert!(find(e.key).is_some_and(|f| std::ptr::eq(f, find(e.key).unwrap())), "{} is not findable by key", e.key);
        }
    }

    #[test]
    fn env_names_are_unique_and_prefixed() {
        let mut seen = std::collections::HashSet::new();
        for e in all().iter().copied() {
            if let Some(n) = e.env {
                assert!(n.starts_with("AH_ENGINE_"), "{} env {n} lacks the AH_ENGINE_ prefix", e.key);
                assert!(seen.insert(n), "env var {n} is used twice");
            }
        }
    }

    #[test]
    #[allow(clippy::undocumented_unsafe_blocks)] // test-only env mutation; the single-thread audit is the FIXME beside each call
    fn numeric_clamps_hold_and_env_overrides_apply() {
        assert_eq!(num("daemon.workers"), 4);
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("AH_ENGINE_QUEUE", "999999") };
        assert_eq!(num("daemon.queue"), 1024, "clamped to max");
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("AH_ENGINE_QUEUE", "junk") };
        assert_eq!(num("daemon.queue"), 16, "unparseable falls back to the default");
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("AH_ENGINE_QUEUE") };
    }

    #[test]
    fn render_fills_placeholders() {
        assert_eq!(fill("a {x} b {y}", &[("x", &"1"), ("y", &"2")]), "a 1 b 2");
        assert_eq!(fill("{missing}", &[("x", &"1")]), "{missing}");
    }

    #[test]
    fn values_convert_to_json() {
        assert_eq!(raw("health.crashy_kinds").to_json()[0], "crash");
        assert_eq!(raw("impact.block").get("counted").and_then(V::as_str), Some("exact"));
    }
}
