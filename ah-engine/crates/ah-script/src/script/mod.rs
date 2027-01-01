//! Scripted check logic (D88 spike): a check's DECISION logic lives in an editable plugin JavaScript file and runs in an
//! embedded QuickJS-NG interpreter (`rquickjs`); the engine keeps only the generic, read-only primitives the scripts call
//! ([`host`]).
//!
//! # Where scripts come from
//!
//! `<plugin root>/<script.logic_dir>/<check>.js`, overridden file by file by `<home>/<script.override_dir>/<check>.js`; the
//! shared helpers named by the release inventory and `script.owner_lib_files` in the `<script.lib_dir>` sub-directory (override wins per file name)
//! are evaluated first, in file-name order. Nothing is compiled in: every call stats the files it would load, and a changed fingerprint (path, size,
//! modification time) reloads them, so an edit, a plugin update (a new root) or an owner override takes effect on the next
//! call without a restart.
//!
//! # Runtime, limits and teardown
//!
//! One runtime per worker thread (the daemon's request threads are fixed, so the pool is bounded by `daemon.workers`), and ONE
//! context in it shared by every check: the shared helpers (lib files) are evaluated once, and each check's own files (its
//! includes and its script) are evaluated as the body of a function (`script.check_scope`), so the check's top-level
//! declarations stay private to it and its entry function is kept in a registry object (`script.registry_global`). A
//! context per check cost about 150 KB each (intrinsics, host bindings and the lib files again), times every scripted check
//! times every worker thread, all of it in the C allocator's zone outside the heap counters; see DECISIONS.md, revision
//! 1.111. The runtime allocates through the Rust allocator, so its heap is in `status --memory`'s live heap.
//!
//! Bounds (issue #21): a worker's interpreter reports its size to the memory registry (holder `quickjs`, limits `mem.quickjs_*`,
//! per worker) and holds only as many loaded checks as fit `mem.quickjs_soft_bytes` after a
//! collection; past it the least recently called checks are unloaded (down to the low-water mark (`mem.quickjs_low_water_pct`)) and rebuilt from
//! their files by their next call. The per-call heap ceiling is `script.call_memory_bytes` above the size after loading, never
//! past the absolute `mem.quickjs_hard_bytes`. Measured on a replay, the interpreter's size after a collection equals its size
//! before it (no garbage waits for the collector) and is flat once every check has been loaded, so the bound is on what is kept
//! loaded, not on garbage.
//!
//! A call runs under a CPU-time limit (`script.time_limit_ms`, with a wall-clock backstop of `script.wall_limit_factor` times it, both enforced by the interpreter's interrupt handler), a heap ceiling (`script.call_memory_bytes` above the size measured after loading) and a
//! stack ceiling. Any failure (exception, interrupt, out of memory, a verdict of the wrong shape) is a deferral, never a
//! silent allow (D11).
//!
//! Teardown rule (the "runtime teardown assertion" root cause): `JS_FreeRuntime` asserts that no object is still alive. A
//! `Persistent` handle, or a JS value kept outside `Context::with`, that outlives the runtime aborts the process. So no JS
//! value is ever stored outside a `with` block (the entry function is looked up by name per call in the registry object), a
//! pending exception is always taken with `catch`, and [`Pool`] drops its context before its runtime (field order) and runs
//! a GC in between.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable optional file or directory is the same as an absent one
// A failure that must be seen goes through `crate::discard` instead.

mod install_check;
mod owner_libs;
pub use install_check::install_check;

pub mod evidence_cache;
pub mod evidence_walk;
pub mod host;
pub mod host_git;
mod host_io;
pub mod host_proc;
pub mod host_shell;
pub mod host_spawn;
mod host_tasks;
pub mod host_transcript;
pub mod host_ts;
pub mod hostlib;
pub mod recache;
mod replay;
pub mod shell_runs;
pub mod sysmem;
pub use ah_tasks::script::tasks_cache;
pub mod tool_use_scan;

use crate::checks::git::util::Settings;
use crate::checks::verdict::Exact;
use crate::checks::verdict::RouteMeta;
use crate::checks::verdict::Verdict;
use crate::defaults;
use crate::reqenv::RequestEnv;
use rquickjs::{CatchResultExt, Context, Function, Runtime, Value as JsValue};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, UNIX_EPOCH};

/// The files one check's context was built from, with what identifies their version.
type Fingerprint = Vec<(PathBuf, u64, u128)>;

/// The per-thread interpreter: the context is declared before the runtime so it is dropped first.
pub struct Pool {
    /// The shared context and the lib files it was built from; `None` until the first call (or after a lib file changed).
    ctx: Option<(Fingerprint, Context)>,
    /// Each loaded check's own files (includes, then its script), as they were when its entry was registered.
    checks: HashMap<String, Fingerprint>,
    /// The shared includes (`script.shared_includes`) compiled once into this runtime, by script name, with the file version each
    /// was built from. Every check built on one evaluates its own files inside that module's scope instead of carrying a copy.
    modules: HashMap<String, Fingerprint>,
    /// Entries the memory limit unloaded, so a rebuild of one of them is counted as a reload (`script.toml` telemetry).
    evicted: std::collections::HashSet<String>,
    /// What the memory limit did on this runtime so far (the process-wide counters feed telemetry; this one is for tests and `pool_usage`).
    stats: LimitCounts,
    /// When each loaded entry was last called (a per-pool counter), for least-recently-used unloading.
    used: HashMap<String, u64>,
    tick: u64,
    /// This worker's share of the `quickjs` memory holder.
    inst: crate::mem::Instance,
    /// Calls since the last collection by [`maintain`].
    calls: u64,
    /// Interrupt deadlines of the call in progress.
    deadline: Arc<Deadline>,
    epoch: Instant,
    /// When a script was last called on this interpreter, for `script.idle_free_ms`.
    pub last_call: Instant,
    /// The script runtime.
    pub rt: Runtime,
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.checks.clear();
        self.modules.clear();
        self.used.clear();
        self.ctx = None;
        self.rt.run_gc();
    }
}

/// Counters of the interpreter's memory limit at work, drained by the daemon into telemetry ([`take_limit_counts`]).
static LIMIT_SOFT_TRIPS: AtomicU64 = AtomicU64::new(0);
static LIMIT_HARD_TRIPS: AtomicU64 = AtomicU64::new(0);
static UNLOADS: AtomicU64 = AtomicU64::new(0);
static RELOADS: AtomicU64 = AtomicU64::new(0);
static MODULE_LOADS: AtomicU64 = AtomicU64::new(0);

/// What the interpreter's memory limit did since the last call: soft-limit trips, hard-limit trips (recycles), checks unloaded,
/// checks rebuilt after an unload (the cost of a limit set under the working set), shared includes compiled.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LimitCounts {
    /// Soft-limit trips: the coldest checks were unloaded down to the low-water mark.
    pub soft_trips: u64,
    /// Hard-limit trips: the interpreter was recycled.
    pub hard_trips: u64,
    /// Checks unloaded by the limit.
    pub unloads: u64,
    /// Checks rebuilt from source after an unload.
    pub reloads: u64,
    /// Shared includes compiled.
    pub module_loads: u64,
}

/// Drain the limit counters (the daemon adds them to its metrics after each request).
pub fn take_limit_counts() -> LimitCounts {
    LimitCounts {
        soft_trips: LIMIT_SOFT_TRIPS.swap(0, Ordering::Relaxed),
        hard_trips: LIMIT_HARD_TRIPS.swap(0, Ordering::Relaxed),
        unloads: UNLOADS.swap(0, Ordering::Relaxed),
        reloads: RELOADS.swap(0, Ordering::Relaxed),
        module_loads: MODULE_LOADS.swap(0, Ordering::Relaxed),
    }
}

/// The interrupt limits of one call. `cpu`: the calling thread's CPU time (microseconds on its own clock) the script may reach,
/// so a descheduled thread on a loaded machine is not charged for the time it waited for a core. `wall`: a backstop in
/// nanoseconds since the pool epoch (`script.time_limit_ms` times `script.wall_limit_factor`; moved out by the time a host function
/// spent blocked) for a script that waits without using CPU. 0 = none.
#[derive(Default)]
pub struct Deadline {
    /// The thread CPU time (us) at which the call is interrupted.
    pub cpu: AtomicU64,
    /// The wall-clock backstop (ns since the pool epoch).
    pub wall: AtomicU64,
    /// When the client of the request being answered stops waiting (ns since the pool epoch; 0 = none): past it nobody reads the
    /// answer, so the call is cut and the check takes its failure policy. Never moved by blocked time (the client waits in
    /// real time); lifted with the other limits by `commit()`.
    pub req: AtomicU64,
    /// Which limit interrupted the call in progress ([`Trip`] as a number; 0 = none yet). The first limit to fire stays.
    pub trip: AtomicU64,
    /// The thread CPU time (us) at which the call in progress was armed, for the soft-limit check after it.
    pub start_cpu: AtomicU64,
}

/// Calls that ran past their SOFT limit (and were not cut), since the last [`take_soft_overruns`].
static SOFT_OVERRUNS: AtomicU64 = AtomicU64::new(0);

/// The soft-limit overruns counted since the last call; the daemon adds them to its metrics.
pub fn take_soft_overruns() -> u64 {
    SOFT_OVERRUNS.swap(0, Ordering::Relaxed)
}

/// The HARD CPU limit (ms) of a call whose SOFT limit is `soft_ms`.
fn hard_ms_of(soft_ms: u64) -> u64 {
    // never past `script.time_hard_cap_ms`, except that a soft limit already above the cap (a batch job's) is its own hard limit
    soft_ms.saturating_mul(defaults::num("script.time_hard_factor").max(1)).min(defaults::num("script.time_hard_cap_ms").max(soft_ms))
}

/// The limit that interrupted a script call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trip {
    /// The thread's CPU time reached `script.time_limit_ms`.
    Cpu = 1,
    /// The wall-clock backstop (`script.wall_limit_factor` times the CPU limit) passed.
    Wall = 2,
    /// The request's client stopped waiting.
    Request = 3,
}

impl Trip {
    fn of(n: u64) -> Option<Trip> {
        match n {
            1 => Some(Trip::Cpu),
            2 => Some(Trip::Wall),
            3 => Some(Trip::Request),
            _ => None,
        }
    }

    fn message_key(self) -> &'static str {
        match self {
            Trip::Cpu => "msg.script_limit_cpu",
            Trip::Wall => "msg.script_limit_wall",
            Trip::Request => "msg.script_limit_request",
        }
    }
}

impl Deadline {
    /// The limit the call has run past, given the thread's CPU time and the pool clock now (CPU first, then wall, then the
    /// client's deadline); a limit that is not armed (0) never fires.
    pub fn exceeded(&self, cpu_now: u64, now_ns: u64) -> Option<Trip> {
        let (cpu, wall, req) = (self.cpu.load(Ordering::Relaxed), self.wall.load(Ordering::Relaxed), self.req.load(Ordering::Relaxed));
        if cpu != 0 && cpu_now > cpu {
            Some(Trip::Cpu)
        } else if wall != 0 && now_ns > wall {
            Some(Trip::Wall)
        } else if req != 0 && now_ns > req {
            Some(Trip::Request)
        } else {
            None
        }
    }

    /// `error` with the limit that interrupted the call and its numbers, when one did.
    pub fn explain(&self, error: &str, limit_ms: u64) -> String {
        let Some(trip) = Trip::of(self.trip.load(Ordering::Relaxed)) else { return error.to_string() };
        let limit = defaults::text(trip.message_key());
        let hard_ms = hard_ms_of(limit_ms);
        let wall_ms = hard_ms.saturating_mul(defaults::num("script.wall_limit_factor").max(1));
        defaults::render("msg.script_interrupted", &[("error", &error), ("limit", &limit), ("cpu_ms", &hard_ms), ("wall_ms", &wall_ms)])
    }
}

impl Pool {
    /// Start the limits of a call of `limit_ms` script time; `cut` (the check's grace in ms) also arms the request's client deadline,
    /// that many ms later.
    fn arm(&self, limit_ms: u64, cut: Option<u64>) {
        let cpu_now = crate::limits::thread_cpu_us();
        let hard_ms = hard_ms_of(limit_ms);
        self.deadline.start_cpu.store(cpu_now, Ordering::Relaxed);
        self.deadline.cpu.store(cpu_now.saturating_add(hard_ms.saturating_mul(1000)).max(1), Ordering::Relaxed);
        let now = self.epoch.elapsed();
        let wall = hard_ms.saturating_mul(defaults::num("script.wall_limit_factor").max(1)).saturating_mul(1_000_000);
        self.deadline.wall.store((now.as_nanos() as u64).saturating_add(wall).max(1), Ordering::Relaxed);
        // the request's hard deadline plus the check's grace, or the check's cap when that comes first (#763)
        let req = cut.and_then(crate::deadline::cut_point).map_or(0, |at| {
            let left = at.saturating_duration_since(Instant::now());
            (now.as_nanos() as u64).saturating_add(left.as_nanos() as u64).max(1)
        });
        self.deadline.req.store(req, Ordering::Relaxed);
        self.deadline.trip.store(0, Ordering::Relaxed);
        crate::deadline::set_cut_grace(cut.filter(|_| req != 0)); // the native scans the call runs keep the same grace
    }

    /// Whether the call in progress has run past its request's client deadline.
    fn past_request(&self) -> bool {
        let req = self.deadline.req.load(Ordering::Relaxed);
        req != 0 && self.epoch.elapsed().as_nanos() as u64 > req
    }

    /// A call that finished (or was interrupted) having used more thread CPU than its SOFT limit: logged and counted.
    fn note_soft(&self, name: &str, event: &str, soft_ms: u64) {
        let used = crate::limits::thread_cpu_us().saturating_sub(self.deadline.start_cpu.load(Ordering::Relaxed));
        if self.deadline.start_cpu.load(Ordering::Relaxed) != 0 && used > soft_ms.saturating_mul(1000) {
            SOFT_OVERRUNS.fetch_add(1, Ordering::Relaxed);
            let hard = hard_ms_of(soft_ms);
            crate::discard::note(
                "script_soft",
                &defaults::render(
                    "msg.script_soft_overrun",
                    &[("check", &name), ("event", &event), ("used_us", &used), ("soft_ms", &soft_ms), ("hard_ms", &hard)],
                ),
            );
        }
    }

    fn disarm(&self) {
        self.deadline.cpu.store(0, Ordering::Relaxed);
        self.deadline.wall.store(0, Ordering::Relaxed);
        self.deadline.req.store(0, Ordering::Relaxed);
        crate::deadline::set_cut_armed(false);
        crate::deadline::set_lookup_grace(0);
    }

    fn new() -> Option<Pool> {
        // the interpreter allocates through the Rust allocator (jemalloc where the build has it, which returns freed pages, and
        // counted by `memstat`), not the C library's malloc, whose zone kept freed pages resident (DECISIONS.md 1.111); the heap ceiling is
        // still enforced: QuickJS checks `set_memory_limit` against its own count before it calls any allocator
        let rt = Runtime::new_with_alloc(rquickjs::allocator::RustAllocator).ok()?;
        rt.set_max_stack_size(defaults::num("script.stack_bytes") as usize);
        let deadline = Arc::new(Deadline::default());
        let epoch = Instant::now();
        let d = deadline.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            POLLS.with(|c| c.set(c.get().wrapping_add(1)));
            let (cpu, wall) = (d.cpu.load(Ordering::Relaxed), d.wall.load(Ordering::Relaxed));
            if cpu != 0 || wall != 0 {
                crate::deadline::beat(); // the interpreter is running: a slow call, not a hung worker
            }
            let now = epoch.elapsed().as_nanos() as u64;
            match d.exceeded(crate::limits::thread_cpu_us(), now) {
                Some(trip) => {
                    // the first limit to fire is the one reported
                    crate::discard::harmless(d.trip.compare_exchange(0, trip as u64, Ordering::Relaxed, Ordering::Relaxed)); // keep: a loser means a limit already fired
                    true
                }
                None => false,
            }
        })));
        Some(Pool {
            ctx: None,
            checks: HashMap::new(),
            modules: HashMap::new(),
            evicted: std::collections::HashSet::new(),
            stats: LimitCounts::default(),
            used: HashMap::new(),
            tick: 0,
            inst: budget().instance(),
            calls: 0,
            deadline,
            epoch,
            last_call: Instant::now(),
            rt,
        })
    }
}

/// The `quickjs` holder of the memory registry (one instance per worker thread; the limits apply to each).
fn budget() -> &'static crate::mem::Budget {
    static BUDGET: std::sync::OnceLock<crate::mem::Budget> = std::sync::OnceLock::new();
    BUDGET.get_or_init(|| {
        crate::mem::global().register_instances(crate::mem::Spec::new(
            "quickjs",
            "mem.quickjs_soft_bytes",
            "mem.quickjs_hard_bytes",
            "mem.quickjs_low_water_pct",
        ))
    })
}

thread_local! {
    /// Per-thread interpreter pool (test seam, #848).
    pub static POOL: RefCell<Option<Pool>> = const { RefCell::new(None) };
    /// How many times the interpreter has polled its interrupt handler on this thread. The interpreter polls on a fixed count of
    /// calls and backward jumps, so the number is a measure of the work scripts did that does not depend on the machine's load
    /// (a test that a script does less work cannot use a clock).
    static POLLS: std::cell::Cell<u64> = std::cell::Cell::default();
}

/// The interrupt polls of this thread's interpreter so far (see [`POLLS`]).
#[cfg(any(test, feature = "test-hooks"))]
pub fn interpreter_polls() -> u64 {
    POLLS.with(std::cell::Cell::get)
}

/// The calling thread's interpreter after a collection: (checks loaded, bytes QuickJS holds, allocations outstanding,
/// bytecode functions and their bytes). `None` before its first scripted call. For the memory budget test and measurements
/// (`examples/script_mem.rs`); it walks the whole heap, so never on a request path.
pub fn pool_usage() -> Option<(usize, i64, i64, i64, i64)> {
    POOL.with(|cell| {
        cell.borrow().as_ref().map(|p| {
            p.rt.run_gc();
            let u = p.rt.memory_usage();
            (p.checks.len(), u.malloc_size, u.malloc_count, u.js_func_count, u.js_func_code_size)
        })
    })
}

/// What the memory limit did on this thread's interpreter so far (cumulative; `None` before its first scripted call).
pub fn pool_limit_counts() -> Option<LimitCounts> {
    POOL.with(|cell| cell.borrow().as_ref().map(|p| p.stats))
}

/// The shared regex cache against what its programs measured (`status --memory`): patterns and bytes held under the cache's weights,
/// and the totals of every compile so far, estimated and measured (the calibration of the two `script.regex_*` weights).
pub fn regex_diag() -> serde_json::Value {
    let (patterns, held) = recache::usage();
    let (compiled, est, measured, n) = recache::compiled_totals();
    serde_json::json!({
        "patterns_held": patterns, "bytes_held_program_plus_scratch": held, "scratch_estimate_per_pattern_bytes": recache::scratch_estimate(),
        "measured_search_scratch_bytes_cumulative": recache::search_totals().2, "searches": recache::search_totals().0, "searches_measured": recache::search_totals().1,
        "compiled": {"programs": compiled, "estimated_bytes": est, "measured_programs": n, "measured_bytes": measured},
    })
}

/// This thread's share of the memory picture for the cap-trip snapshot: its interpreter (runtimes, contexts, loaded checks, bytes
/// QuickJS holds) and its regex cache. Runs a collection, so only for a diagnostic, never on a request path.
pub fn thread_diag() -> serde_json::Value {
    let regex_cache = host::regex_cache_len();
    let (compiled, est, measured, n) = host::regex_totals();
    let regex_compiled = serde_json::json!({"programs": compiled, "estimated_bytes": est, "measured_bytes": measured, "measured_programs": n});
    let thread = std::thread::current().name().map(str::to_string);
    // QuickJS bytes before and after one collection: a drop is garbage that waited for the GC threshold, not a leak
    let before = POOL.with(|c| c.borrow().as_ref().map(|p| p.rt.memory_usage().malloc_size));
    match pool_usage() {
        Some((checks, bytes, allocs, funcs, code)) => serde_json::json!({
            "thread": thread, "runtimes": 1, "contexts": 1, "checks_loaded": checks, "quickjs_bytes": bytes, "quickjs_bytes_before_gc": before,
            "quickjs_allocs": allocs, "js_funcs": funcs, "js_func_code_bytes": code, "regex_cache": regex_cache,
            "regex_compiled": regex_compiled,
        }),
        None => serde_json::json!({"thread": thread, "runtimes": 0, "contexts": 0, "regex_cache": regex_cache, "regex_compiled": regex_compiled}),
    }
}

fn mtime_ns(m: &std::fs::Metadata) -> u128 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

fn file_id(p: &Path) -> Option<(PathBuf, u64, u128)> {
    let m = std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file)?;
    Some((p.to_path_buf(), m.len(), mtime_ns(&m)))
}

/// The shipped and the override logic directories (override first).
fn dirs(home: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !home.is_empty() {
        out.push(Path::new(home).join(defaults::text("script.override_dir")));
    }
    if let Some(root) = defaults::root() {
        out.push(root.join(defaults::shipped("script.logic_dir").as_str().unwrap_or_default()));
    }
    out
}

type LibListing = Vec<(String, (PathBuf, u64, u128))>;

/// The `ext` files of the lib directory under logic directory `d` (by file name, each with its size and modification time). Kept per
/// directory for `ttl`: the shipped directory is one entry shared by every call whatever the home, and an override directory (one per
/// home) is its own entry, so calls for different homes never evict each other's listing (one shared slot listed the ~40 shipped
/// files again on every change of home). A directory that is absent is listed once per interval too. `ttl` 0 lists on every call.
fn lib_listing(d: &Path, ext: &str, ttl: std::time::Duration) -> LibListing {
    type Cache = HashMap<PathBuf, (std::time::Instant, LibListing)>;
    static CACHE: std::sync::Mutex<Option<Cache>> = std::sync::Mutex::new(None);
    if let Some((at, l)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(d))
        && at.elapsed() < ttl
    {
        return l.clone();
    }
    let mut out: LibListing = Vec::new();
    let shipped = shipped_logic_dir().as_deref() == Some(d);
    let lib_dir = if shipped { defaults::shipped("script.lib_dir").as_str().unwrap_or_default() } else { defaults::text("script.lib_dir") };
    let ext = if shipped { defaults::shipped("script.ext").as_str().unwrap_or_default() } else { ext };
    if let Ok(rd) = std::fs::read_dir(d.join(lib_dir)) {
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.ends_with(ext)
                && let Some(id) = file_id(&e.path())
            {
                out.push((fname, id));
            }
        }
    }
    // Fresh diagnostic/fallback listings must not flush other directories' cached fingerprints.
    if ttl.is_zero() {
        return out;
    }
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, (at, _)| at.elapsed() < ttl); // what outlived the interval is dead weight
    m.insert(d.to_path_buf(), (std::time::Instant::now(), out.clone()));
    out
}

/// The lib files (by name) of the logic directories `ds`, each with its size and modification time. The listing is the same for every
/// check, so it is taken once per `script.fingerprint_ttl_ms` per directory ([`lib_listing`]) and shared by all worker threads: a check
/// call used to list the library directory and stat every lib file (about 40 file operations per check, 15 checks per tool call). An
/// edited or added lib file is seen within the interval; 0 lists on every call.
fn lib_fingerprint(ds: &[PathBuf], ext: &str, ttl: std::time::Duration) -> Fingerprint {
    lib_fingerprint_with_owner(ds, ext, ttl, owner_libs::files(ds, ext))
}

fn lib_fingerprint_read_only(ds: &[PathBuf], ext: &str) -> Fingerprint {
    lib_fingerprint_with_owner(ds, ext, std::time::Duration::ZERO, owner_libs::inspect(ds, ext))
}

fn lib_fingerprint_with_owner(ds: &[PathBuf], ext: &str, ttl: std::time::Duration, mut owner: std::collections::BTreeSet<String>) -> Fingerprint {
    let mut libs: std::collections::BTreeMap<String, (PathBuf, u64, u128)> = std::collections::BTreeMap::new();
    let shipped = shipped_logic_dir();
    let (allowed, from_inventory) = release_lib_files_with_source();
    owner.extend(allowed.iter().cloned());
    let mut stale: Vec<String> = Vec::new();
    // the shipped directory last, so an override of the same file name wins
    for d in ds.iter().rev() {
        let listing_ttl = if !from_inventory && shipped.as_deref() == Some(d.as_path()) { std::time::Duration::ZERO } else { ttl };
        let mut listing = lib_listing(d, ext, listing_ttl);
        if shipped.as_deref() != Some(d.as_path()) {
            // an override named after a module the plugin merged away would be evaluated in the shared context next to the merged files
            // and redeclare their top-level names: every scripted check would defer. Skip it, say so.
            if !listing.is_empty() {
                let retired = retired_lib_names(ext, ttl);
                listing.retain(|(n, _)| {
                    let stale_name = retired.contains(n) && !owner.contains(n);
                    if stale_name {
                        stale.push(n.clone());
                    }
                    !stale_name
                });
            }
        }
        let names = if shipped.as_deref() == Some(d.as_path()) { &allowed } else { &owner };
        listing.retain(|(name, _)| names.contains(name));
        libs.extend(listing);
    }
    if !stale.is_empty() {
        crate::discard::note(
            "script_stale_lib_override",
            &defaults::render("script.msg_stale_lib", &[("files", &stale.join(", ")), ("shipped", &shipped_lib_names())]),
        );
    }
    libs.into_values().collect()
}

/// The shipped logic directory (`script.logic_dir` under the plugin root), when the plugin root is known.
fn shipped_logic_dir() -> Option<PathBuf> {
    defaults::root().map(|r| r.join(defaults::shipped("script.logic_dir").as_str().unwrap_or_default()))
}

/// File names of lib modules the plugin merged into its shipped lib files: the names in their `script.lib_section_marker` lines, as
/// `<name><ext>`, minus any name a shipped lib file really has. Derived from the shipped files (nothing is listed in the engine), kept
/// until the shipped fingerprint changes.
fn retired_lib_names(ext: &str, ttl: std::time::Duration) -> std::collections::BTreeSet<String> {
    type Memo = Option<(Vec<(String, (PathBuf, u64, u128))>, std::collections::BTreeSet<String>)>;
    static MEMO: std::sync::Mutex<Memo> = std::sync::Mutex::new(None);
    let Some(shipped) = shipped_logic_dir() else { return Default::default() };
    let (allowed, from_inventory) = release_lib_files_with_source();
    let ttl = if from_inventory { ttl } else { std::time::Duration::ZERO };
    let listing: LibListing = lib_listing(&shipped, ext, ttl).into_iter().filter(|(name, _)| allowed.contains(name)).collect();
    if let Some((fp, names)) = MEMO.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *fp == listing
    {
        return names.clone();
    }
    let (open, close) = (defaults::text("script.lib_section_open"), defaults::text("script.lib_section_close"));
    let own: std::collections::BTreeSet<&str> = listing.iter().map(|(n, _)| n.as_str()).collect();
    let mut names = std::collections::BTreeSet::new();
    for (_, (path, ..)) in &listing {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        for line in text.lines() {
            if let Some(name) = line.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
                let file = format!("{}{ext}", name.trim());
                if !own.contains(file.as_str()) {
                    names.insert(file);
                }
            }
        }
    }
    *MEMO.lock().unwrap_or_else(|e| e.into_inner()) = Some((listing, names.clone()));
    names
}

/// The lib files of the owner's override directory under `home` that carry the name of a module the plugin merged away: `(file name,
/// path)`. The loader skips them (see [`lib_fingerprint`]); `doctor` lists them with the fix.
pub fn stale_lib_overrides(home: &str) -> Vec<(String, PathBuf)> {
    let ext = defaults::text("script.ext");
    let ttl = std::time::Duration::from_millis(defaults::num("script.fingerprint_ttl_ms"));
    let retired = retired_lib_names(ext, ttl);
    let shipped = shipped_logic_dir();
    let ds = dirs(home);
    let mut allowed = owner_libs::inspect(&ds, ext);
    allowed.extend(release_lib_files());
    ds.into_iter()
        .filter(|d| shipped.as_deref() != Some(d.as_path()))
        .flat_map(|d| lib_listing(&d, ext, ttl))
        .filter(|(n, _)| retired.contains(n) && !allowed.contains(n))
        .map(|(n, (p, ..))| (n, p))
        .collect()
}

/// Names of shipped libraries committed by the release inventory, independent of editable defaults.
pub fn release_lib_files() -> std::collections::BTreeSet<String> {
    release_lib_files_with_source().0
}

fn release_lib_files_with_source() -> (std::collections::BTreeSet<String>, bool) {
    use crate::mem::{BoundedCache, Spec};
    static CACHE: std::sync::OnceLock<BoundedCache<PathBuf, std::collections::BTreeSet<String>>> = std::sync::OnceLock::new();
    // root() only inspects an active snapshot. This public entry point can run before any typed getter loads it.
    if let Err(error) = defaults::init() {
        defaults::report_unavailable(&error);
        return (Default::default(), false);
    }
    let Some(root) = defaults::root() else { return (Default::default(), false) };
    let cache = CACHE.get_or_init(|| {
        BoundedCache::new(
            crate::mem::global(),
            Spec::new(
                "script_release_libs",
                "script.lib_inventory_cache_soft_bytes",
                "script.lib_inventory_cache_hard_bytes",
                "script.lib_inventory_cache_low_water_pct",
            )
            .with_entries("script.lib_inventory_cache_max_entries"),
        )
    });
    if let Some(files) = cache.get(&root) {
        return cached_release_lib_files_at(&root, files);
    }
    let (files, from_inventory) = release_lib_files_at(&root);
    let ttl = defaults::num("script.fingerprint_ttl_ms");
    if from_inventory && ttl > 0 {
        cache.insert_with_ttl(root.clone(), files.clone(), library_set_bytes(&root, &files), Some(crate::health::now_ms().saturating_add(ttl)));
    }
    (files, from_inventory)
}

fn library_set_bytes(path: &Path, files: &std::collections::BTreeSet<String>) -> usize {
    path.as_os_str().len() + std::mem::size_of_val(files) + files.iter().map(|name| name.capacity() + std::mem::size_of::<(String, PathBuf)>()).sum::<usize>()
}

fn inventory_lib_files(root: &Path) -> std::io::Result<std::collections::BTreeSet<String>> {
    let prefix =
        Path::new(defaults::shipped("script.logic_dir").as_str().unwrap_or_default()).join(defaults::shipped("script.lib_dir").as_str().unwrap_or_default());
    let files: std::collections::BTreeSet<String> = crate::release_inventory::read(root)?
        .into_iter()
        .filter_map(|path| {
            let relative = Path::new(&path).strip_prefix(&prefix).ok()?;
            (relative.components().count() == 1 && path.ends_with(defaults::shipped("script.ext").as_str().unwrap_or_default()))
                .then(|| relative.to_string_lossy().into_owned())
        })
        .collect();
    if !has_shipped_lib(root, &files) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(files)
}

fn has_shipped_lib(root: &Path, files: &std::collections::BTreeSet<String>) -> bool {
    let lib =
        root.join(defaults::shipped("script.logic_dir").as_str().unwrap_or_default()).join(defaults::shipped("script.lib_dir").as_str().unwrap_or_default());
    files.iter().any(|name| lib.join(name).is_file())
}

fn cached_release_lib_files_at(root: &Path, files: std::collections::BTreeSet<String>) -> (std::collections::BTreeSet<String>, bool) {
    if has_shipped_lib(root, &files) {
        return (files, true);
    }
    // A live update can replace every cached name. Refresh both the inventory and the caller's directory listing.
    (release_lib_files_at(root).0, false)
}

/// Fresh inventory failure for the doctor, even when the loader has a cached successful read.
pub fn release_lib_inventory_problem() -> Option<String> {
    defaults::root().and_then(|root| inventory_lib_files(&root).err()).map(|error| error.to_string())
}

fn release_lib_files_at(root: &Path) -> (std::collections::BTreeSet<String>, bool) {
    match inventory_lib_files(root) {
        Ok(files) => (files, true),
        Err(error) => {
            crate::discard::note("script_release_inventory", &error.to_string());
            crate::obs::counters::advisory(defaults::text("script.lib_inventory_fallback_counter"), "fallback");
            let logic = root.join(defaults::shipped("script.logic_dir").as_str().unwrap_or_default());
            let ext = defaults::shipped("script.ext").as_str().unwrap_or_default();
            // A fallback is never cached: an inventory repair is visible on the next call.
            (lib_listing(&logic, ext, std::time::Duration::ZERO).into_iter().map(|(name, _)| name).collect(), false)
        }
    }
}

/// Library files absent from their release or owner inventory. Doctor reads a fresh listing.
pub fn unlisted_lib_files(home: &str) -> Vec<(String, PathBuf)> {
    let ds = dirs(home);
    let shipped = shipped_logic_dir();
    let release = release_lib_files();
    let mut owner = owner_libs::inspect(&ds, defaults::text("script.ext"));
    owner.extend(release.iter().cloned());
    ds.into_iter()
        .flat_map(|dir| {
            let allowed = if shipped.as_deref() == Some(dir.as_path()) { &release } else { &owner };
            lib_listing(&dir, defaults::text("script.ext"), std::time::Duration::ZERO)
                .into_iter()
                .filter(|(name, _)| !allowed.contains(name))
                .collect::<Vec<_>>()
        })
        .map(|(name, (path, ..))| (name, path))
        .collect()
}

/// Listed release and owner libraries absent from their respective directories.
pub fn missing_lib_files(home: &str) -> Vec<(String, PathBuf)> {
    let ds = dirs(home);
    let shipped = shipped_logic_dir();
    let release = release_lib_files();
    let owner = owner_libs::inspect(&ds, defaults::text("script.ext"));
    let mut missing = Vec::new();
    for dir in ds {
        let names = if shipped.as_deref() == Some(dir.as_path()) { &release } else { &owner };
        for name in names {
            let lib_dir = if shipped.as_deref() == Some(dir.as_path()) {
                defaults::shipped("script.lib_dir").as_str().unwrap_or_default()
            } else {
                defaults::text("script.lib_dir")
            };
            let path = dir.join(lib_dir).join(name);
            if !path.is_file() {
                missing.push((name.clone(), path));
            }
        }
    }
    missing
}

/// Shipped library names for diagnostics.
pub fn shipped_lib_names() -> String {
    release_lib_files().into_iter().collect::<Vec<_>>().join(", ")
}

/// `file_id` of `path` in logic directory `d`. The shipped directory (the plugin's own files, replaced only by a plugin update) is
/// answered from a cache for `script.fingerprint_ttl_ms`, like the lib listing: statting the check's shipped script and each include
/// on every call was a fifth of a quiet check's time. The owner's override directory is always stat-ed, so an owner's edit, new
/// script or removal of one takes effect on the next call; a missing file is looked for again on every call.
fn script_id(d: &Path, path: &Path) -> Option<(PathBuf, u64, u128)> {
    static CACHE: std::sync::Mutex<Option<IdCache>> = std::sync::Mutex::new(None);
    let shipped = defaults::root().is_some_and(|r| r.join(defaults::text("script.logic_dir")) == d);
    if !shipped {
        return file_id(path);
    }
    cached_file_id(&CACHE, path, std::time::Duration::from_millis(defaults::num("script.fingerprint_ttl_ms")))
}

type IdCache = HashMap<PathBuf, (std::time::Instant, (PathBuf, u64, u128))>;

/// `file_id` of `path`, reused from `cache` for `ttl`; a missing file is never cached.
fn cached_file_id(cache: &std::sync::Mutex<Option<IdCache>>, path: &Path, ttl: std::time::Duration) -> Option<(PathBuf, u64, u128)> {
    if let Some((at, id)) = cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(path))
        && at.elapsed() < ttl
    {
        return Some(id.clone());
    }
    let id = file_id(path)?;
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    m.retain(|_, (at, _)| at.elapsed() < ttl); // what outlived the interval is dead weight: the map holds one interval's scripts
    m.insert(path.to_path_buf(), (std::time::Instant::now(), id.clone()));
    Some(id)
}

/// The files a check runs from: the lib files (by name), then its own files (its includes, then its script); `None` when no
/// script exists for `name`.
fn resolve(name: &str, home: &str) -> Option<(Fingerprint, Fingerprint)> {
    let own = resolve_own(name, home)?;
    let ttl = std::time::Duration::from_millis(defaults::num("script.fingerprint_ttl_ms"));
    Some((lib_fingerprint(&dirs(home), defaults::text("script.ext"), ttl), own))
}

/// Resolve only a check's sources; install verification reuses one read-only library fingerprint.
fn resolve_own(name: &str, home: &str) -> Option<Fingerprint> {
    let ext = defaults::text("script.ext");
    let ds = dirs(home);
    let script = ds.iter().find_map(|d| script_id(d, &d.join(format!("{name}{ext}"))))?;
    let mut fp: Fingerprint = Vec::new();
    // scripts the owner's configuration says this check builds on (`script.includes`: check name to script names), loaded as
    // libraries after the shared helpers and before the check's own script, which may then redefine the entry
    let includes: Vec<String> = defaults::raw("script.includes").get(name).map(|v| v.strings().into_iter().map(str::to_string).collect()).unwrap_or_default();
    for inc in includes {
        fp.push(ds.iter().find_map(|d| script_id(d, &d.join(format!("{inc}{ext}"))))?);
        push_module_parts(&ds, ext, &inc, &mut fp)?;
    }
    fp.push(script);
    push_module_parts(&ds, ext, name, &mut fp)?;
    Some(fp)
}

/// The extra scripts of shared include `module` (`script.module_parts`), which the engine appends to the module's source: pushed right after
/// the module's own file, so a change to any of them is a change to the check's fingerprint. `None` when one of them does not exist.
fn push_module_parts(ds: &[PathBuf], ext: &str, module: &str, fp: &mut Fingerprint) -> Option<()> {
    for part in module_parts(module) {
        fp.push(ds.iter().find_map(|d| script_id(d, &d.join(format!("{part}{ext}"))))?);
    }
    Some(())
}

/// The script names `script.module_parts` lists for shared include `module`; none for a script that is not a shared include.
fn module_parts(module: &str) -> Vec<String> {
    if !defaults::raw("script.shared_includes").strings().contains(&module) {
        return Vec::new();
    }
    defaults::raw("script.module_parts").get(module).map(|v| v.strings().into_iter().map(str::to_string).collect()).unwrap_or_default()
}

/// Build the shared context: the host bindings, then the lib files of `libs`. `Err` carries the reason.
fn load_libs(pool: &Pool, libs: &Fingerprint) -> Result<Context, String> {
    let ctx = Context::full(&pool.rt).map_err(|e| e.to_string())?;
    ctx.with(|c| -> Result<(), String> {
        host::install(&c).map_err(|e| e.to_string())?;
        for (path, _, _) in libs {
            let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            c.eval::<(), _>(src).catch(&c).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let reg = rquickjs::Object::new(c.clone()).map_err(|e| e.to_string())?;
        c.globals().set(defaults::text("script.registry_global"), reg).map_err(|e| e.to_string())
    })?;
    Ok(ctx)
}

/// Load the current shared libraries and configured checks in a fresh, bounded interpreter for doctor.
/// Reuses one context across checks, enforces the configured hard heap and CPU/wall limits,
/// and reads the current owner overrides and shipped sources.
pub fn check_loads(home: &str) -> Result<(), String> {
    let mut pool = Pool::new().ok_or("runtime")?;
    pool.rt.set_memory_limit(pool.inst.hard_limit());
    pool.arm(limit_ms("", "SessionStart"), None);
    let loaded = load_libs(&pool, &lib_fingerprint_read_only(&dirs(home), defaults::text("script.ext")));
    pool.disarm();
    let ctx = loaded?;
    for name in defaults::list("script.engine_only_checks") {
        let own = resolve_own(name, home).ok_or_else(|| format!("{name}: {}", defaults::text("script.msg_no_script")))?;
        pool.arm(limit_ms(name, "SessionStart"), None);
        let result = load_check(&ctx, &mut pool.modules, name, &own, defaults::text("script.entry"));
        pool.disarm();
        result.map_err(|why| format!("{name}: {why}"))?;
        pool.rt.run_gc();
    }
    Ok(())
}

/// Evaluate check `name`'s own files `own` in the shared context, inside `script.check_scope`, and register the entry it
/// defines. `Err` carries the reason (an unreadable file, an exception, no entry function).
fn load_check(ctx: &Context, modules: &mut HashMap<String, Fingerprint>, name: &str, own: &Fingerprint, entry: &str) -> Result<bool, String> {
    // a check built on a shared include (`script.shared_includes`, the first of its own files) evaluates the rest inside that
    // include's module scope, compiled once per runtime, instead of carrying its own copy of the include
    let shared = own.first().and_then(|(path, ..)| {
        let stem = path.file_stem()?.to_str()?.to_string();
        defaults::raw("script.shared_includes").strings().contains(&stem.as_str()).then_some(stem)
    });
    // the module's own file and its parts (`script.module_parts`) come first; the rest is the check's own
    let module_len = shared.as_deref().map_or(0, |m| 1 + module_parts(m).len()).min(own.len());
    let rest: &[(PathBuf, u64, u128)] = &own[module_len..];
    let mut src = String::new();
    for (path, _, _) in rest {
        src.push_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?);
        src.push('\n');
    }
    let body = if shared.is_some() && rest.is_empty() {
        // the check IS the shared script: its entry is the module's own
        defaults::render("script.module_entry", &[("entry", &entry)])
    } else {
        defaults::render("script.check_scope", &[("entry", &entry), ("source", &src)])
    };
    ctx.with(|c| -> Result<bool, String> {
        let mut compiled = false;
        let f: JsValue = match &shared {
            None => c.eval(body).catch(&c).map_err(|e| format!("{name}: {e}"))?,
            Some(module) => {
                let (eval, fresh) = ensure_module(&c, modules, module, &own[..module_len])?;
                compiled = fresh;
                eval.call((body,)).catch(&c).map_err(|e| format!("{name}: {e}"))?
            }
        };
        if !f.is_function() {
            return Err(defaults::render("script.msg_no_entry", &[("check", &name), ("entry", &entry)]));
        }
        let reg: rquickjs::Object = c.globals().get(defaults::text("script.registry_global")).map_err(|e| e.to_string())?;
        reg.set(name, f).map_err(|e| e.to_string())?;
        Ok(compiled)
    })
}

/// The evaluator of shared include `module` (`script.module_scope`): the include compiled once into this runtime, kept under
/// `script.modules_global`, and rebuilt only when its file changed. A check's body evaluated through it sees every declaration of the
/// include, with live bindings, exactly as if the include were spliced in front of it.
fn ensure_module<'js>(
    c: &rquickjs::Ctx<'js>,
    modules: &mut HashMap<String, Fingerprint>,
    module: &str,
    files: &[(PathBuf, u64, u128)],
) -> Result<(Function<'js>, bool), String> {
    let reg: rquickjs::Object = match c.globals().get(defaults::text("script.modules_global")) {
        Ok(o) => o,
        Err(_) => {
            let o = rquickjs::Object::new(c.clone()).map_err(|e| e.to_string())?;
            c.globals().set(defaults::text("script.modules_global"), o.clone()).map_err(|e| e.to_string())?;
            o
        }
    };
    if modules.get(module).map(Vec::as_slice) == Some(files)
        && let Ok(f) = reg.get::<_, Function>(module)
    {
        return Ok((f, false));
    }
    let mut text = String::new();
    for (path, ..) in files {
        text.push_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?);
        text.push('\n');
    }
    let scope = defaults::render("script.module_scope", &[("source", &text)]);
    let f: JsValue = c.eval(scope).catch(c).map_err(|e| format!("{module}: {e}"))?;
    let f = f.into_function().ok_or_else(|| defaults::render("script.msg_no_evaluator", &[("module", &module)]))?;
    reg.set(module, f.clone()).map_err(|e| e.to_string())?;
    modules.insert(module.to_string(), files.to_vec());
    Ok((f, true))
}

/// Convert what a script returned into a verdict. `Err` for a value of the wrong shape.
fn verdict_of(v: &Value) -> Result<Option<Verdict>, String> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Ok(match v {
        Value::Null => None,
        Value::String(t) if t == "allow" => Some(Verdict::Allow),
        Value::String(t) if t == "defer" => Some(Verdict::Defer),
        // `{dispatcher: true}`: this process cannot wait for the model call the check needs (the daemon); the one-shot dispatcher runs the
        // check itself (`judge.dispatch_blocking_checks`). It is the one hand-over that stays: nothing of it goes to Node.
        Value::Object(o) if o.get("dispatcher") == Some(&Value::Bool(true)) => Some(Verdict::Defer),
        Value::Object(_) if s("block").is_some() => Some(Verdict::Block(s("block").unwrap_or_default())),
        Value::Object(_) if s("advisory").is_some() => Some(Verdict::Advisory(s("advisory").unwrap_or_default())),
        Value::Object(o) if o.get("exact").is_some_and(Value::is_object) => {
            let x = &o["exact"];
            let code = x.get("code").and_then(Value::as_i64).ok_or("exact.code")? as i32;
            let out = x.get("out").and_then(Value::as_str).unwrap_or_default().to_string();
            let err = x.get("err").and_then(Value::as_str).unwrap_or_default().to_string();
            Some(Verdict::Exact(Exact { code, out, err }))
        }
        Value::Object(o) if o.get("routed").is_some_and(Value::is_object) => {
            // a verdict plus the route telemetry a routing check records (`{routed: {verdict, meta: [...]}}`)
            let r = &o["routed"];
            let inner = verdict_of(r.get("verdict").unwrap_or(&Value::Null))?.ok_or_else(|| defaults::render("script.msg_bad_verdict", &[("value", r)]))?;
            let metas = r.get("meta").and_then(Value::as_array).ok_or_else(|| defaults::render("script.msg_bad_verdict", &[("value", r)]))?;
            let mut out = Vec::new();
            for m in metas {
                let t = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
                let b = |k: &str| m.get(k).and_then(Value::as_bool);
                let meta = (|| {
                    Some(RouteMeta {
                        requested_model: t("requested_model")?,
                        parent_model: t("parent_model")?,
                        task_class: t("task_class")?,
                        recommended_tier: t("recommended_tier")?,
                        selected_model: t("selected_model")?,
                        outcome: t("outcome")?,
                        spawn_key: t("spawn_key")?,
                        delegate: b("delegate")?,
                        blocked: b("blocked")?,
                    })
                })();
                out.push(meta.ok_or_else(|| defaults::render("script.msg_bad_verdict", &[("value", m)]))?);
            }
            Some(Verdict::Routed(Box::new(inner), out))
        }
        other => return Err(defaults::render("script.msg_bad_verdict", &[("value", other)])),
    })
}

/// What a check does when its script cannot give an answer (missing file, exception, interrupt, out of memory, a verdict of
/// the wrong shape). No Node hook is launched any more, so there is nothing to defer to: the check's failure mode
/// (`script.failure_mode_by_check`, else `script.failure_mode_default`) decides, for every check:
///
/// - `closed` BLOCKS on a guard event (`dispatch.guard_events`) with `script.msg_fail_closed`, for a security guard whose silent allow
///   would let through what it exists to stop;
/// - `open` (every other check) ALLOWS, because a check's own failure must never block the user's agent. The allow is never silent:
///   the failure is logged, counted, and the user gets one notice per session and check (`script.msg_guard_down`).
///
/// Every other event allows whatever the mode. Every failure is logged (`script_error`, rate-limited) and counted (a telemetry
/// check event with outcome `error`).
pub fn failed(name: &str, event: &str, why: &str) -> Verdict {
    crate::discard::note("script_error", &format!("{name}: {why}"));
    crate::telemetry::emit::queue(crate::telemetry::emit::script_failure(name, event));
    role_hold(name, event).unwrap_or_else(|| with_notice(name, event, why, failure_verdict(name, event, why, failure_mode(name))))
}

/// The decision for a check that ran but could not read what its verdict needs (`{unsure: why}`, T-1213): the failure policy of
/// [`failed`], but it is no failure of the script, so it is not logged or counted as one, and a held call is told to try again.
fn unsure(name: &str, event: &str, why: &str) -> Verdict {
    crate::discard::note("script_unsure", &format!("{name}: {why}"));
    match failure_verdict(name, event, why, failure_mode(name)) {
        Verdict::Block(_) => Verdict::Block(defaults::render("script.msg_unsure_held", &[("check", &name), ("why", &why)])),
        v => with_notice(name, event, why, v),
    }
}

/// The role guard (`roles.guard_check`) could not answer: its failure mode allows, but never a subagent's owner-level engine call
/// (the command line cannot see that the caller is a subagent). Every other check, call and caller: `None`.
fn role_hold(name: &str, event: &str) -> Option<Verdict> {
    // an older plugin has no such key
    if defaults::shipped_if_present("roles.guard_check").and_then(defaults::V::as_str) != Some(name)
        || !defaults::list("dispatch.guard_events").contains(&event)
    {
        return None;
    }
    let command = CALL.with(|c| {
        let c = c.borrow();
        let call = c.as_ref()?;
        call.get("subagent")?.as_bool()?.then(|| call.get("tool_input")?.get("command")?.as_str().map(str::to_string))?
    })?;
    let calls = shell_runs::calls(&command);
    CALL_ENV.with(|e| crate::roles::unanswered_refusal(&calls, &e.borrow())).map(Verdict::Block)
}

/// A script or shared library failed before its decision function could run. Keep the repair/read path available, while
/// retaining the closed policy for writes, unknown tools and calls held by the existing risk classifier. A shared load error
/// is reported and counted once per session, across checks, threads and one-shot dispatcher processes.
fn load_failed(name: &str, event: &str, payload: &Value, env: &RequestEnv, why: &str) -> Verdict {
    let guarded = defaults::list("dispatch.guard_events").contains(&event);
    let held = guarded
        && failure_mode(name) == defaults::text("script.failure_mode_closed")
        && !load_repair_call(name, payload, env)
        && !read_only_call_of(name, payload, env);
    let session = session();
    let first = session.is_empty() || crate::health::first_in_session(&session, &format!("{}|{why}", defaults::text("script.load_failure_tag")));
    if first && (!session.is_empty() || CALL_LOAD_FAILURE_RECORDED.with(|recorded| !recorded.replace(true))) {
        let counter = defaults::text("script.load_error_counter");
        crate::health::log_event(defaults::text("script.load_error_kind"), counter, why);
        crate::telemetry::emit::queue(crate::telemetry::emit::script_failure(counter, event));
        crate::obs::counters::advisory(counter, defaults::text("script.load_error_metric"));
    }
    if let Some(v) = role_hold(name, event) {
        return v;
    }
    let notice = if first {
        let shown: String = why.lines().next().unwrap_or_default().chars().take(defaults::num("script.load_error_max_chars") as usize).collect();
        defaults::render("script.msg_load_failure", &[("why", &shown)])
    } else {
        String::new()
    };
    if held {
        let msg = defaults::render("script.msg_load_held", &[("check", &name)]);
        return Verdict::Block(if notice.is_empty() { msg } else { format!("{notice}\n{msg}") });
    }
    if notice.is_empty() {
        Verdict::Allow
    } else {
        Verdict::Advisory(serde_json::json!({ defaults::text("script.notice_key"): notice, defaults::text("script.load_notice_key"): true }).to_string())
    }
}

/// Only configured read tools and shell calls the existing risk classifier can judge are eligible. A missing shell command
/// or an incomplete request environment cannot establish the repair exemption.
fn load_repair_call(name: &str, payload: &Value, env: &RequestEnv) -> bool {
    let Some(tool) = payload.get("tool_name").and_then(Value::as_str) else { return false };
    if defaults::list("script.load_read_tools").contains(&tool) {
        return !defaults::list("script.load_read_exempt_checks").contains(&name);
    }
    let cfg = defaults::raw("dispatch.capacity_hold");
    if env.is_incomplete() || !cfg.get("tools").is_some_and(|t| t.strings().contains(&tool)) {
        return false;
    }
    let field = cfg.str_field("field");
    let Some(command) = payload.get("tool_input").and_then(|i| i.get(field)).and_then(Value::as_str) else { return false };
    if crate::capcore::capacity_read_only(cfg, command) {
        return true;
    }
    let Some(mut parsed) = crate::capcore::capacity_norm_cfg(cfg) else { return false };
    parsed.ro_programs.extend(defaults::list("script.load_repair_programs").into_iter().map(str::to_string));
    parsed.ro_verbs = defaults::list("script.load_repair_verbs").into_iter().map(str::to_string).collect();
    crate::capcore::capacity_parsed_read(cfg, command, &parsed, env)
}

/// The decision for a check that gave no answer at all (a deferral of any origin: a cut call, a verdict that says nothing, a daemon
/// that could not run it): the same failure policy as [`failed`], so a deferral never reaches a Node hook that is not launched.
pub fn unanswered(name: &str, event: &str) -> Verdict {
    let why = defaults::text("script.msg_unanswered");
    role_hold(name, event).unwrap_or_else(|| with_notice(name, event, why, failure_verdict(name, event, why, failure_mode(name))))
}

/// The decision for a call ended by its wall-clock backstop (`script.wall_limit_factor`) before its CPU limit: the interpreter thread
/// used little CPU because it waited for a core on a loaded machine (time a host function spends blocked is credited back), so the
/// check had no capacity to answer, which says nothing about the call. Logged and counted as a script failure, as before; with the
/// capacity path open (`dispatch.failure_mode`, `capacity`) it then allows (told once per session) whatever the check's failure mode,
/// closed it takes the check's failure policy ([`failed`]). A CPU-limit trip is the script's own runaway and stays a failure.
/// A call in a hold class of `dispatch.capacity_hold` (a push, merge, delete, deploy) on a guard event is held, never let through
/// unchecked: [`failed`], the check's own failure policy.
pub fn starved_verdict(name: &str, event: &str, payload: &Value, why: &str) -> Verdict {
    if !crate::capcore::capacity_open()
        || (defaults::list("dispatch.guard_events").contains(&event) && CALL_ENV.with(|e| crate::capcore::capacity_hold(payload, &e.borrow()).is_some()))
    {
        return failed(name, event, why);
    }
    crate::discard::note("script_error", &format!("{name}: {why}"));
    crate::telemetry::emit::queue(crate::telemetry::emit::script_failure(name, event));
    role_hold(name, event).unwrap_or_else(|| with_notice(name, event, why, Verdict::Allow))
}

thread_local! {
    /// A sessionless request records load-failure health and telemetry once, across all its failing checks.
    static CALL_LOAD_FAILURE_RECORDED: std::cell::Cell<bool> = std::cell::Cell::default();
    /// The tool call the request on this thread is deciding (its `tool_name` and `tool_input`), set by [`set_call`]; `None` when the
    /// payload is no tool call. Read by [`read_only_call`] so a closed guard that cannot answer is told what the call was.
    static CALL: std::cell::RefCell<Option<Value>> = const { std::cell::RefCell::new(None) };
    /// The working directory carried by this request, independent of the daemon process directory.
    static CALL_CWD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The environment of the request on this thread ([`set_call_env`]): the hold reader's home and PATH lookups read it, never the
    /// daemon's own (D76). Unset it is an incomplete environment, so a call is held as one that cannot be read, never passed unchecked.
    static CALL_ENV: std::cell::RefCell<crate::reqenv::RequestEnv> = std::cell::RefCell::new(crate::reqenv::RequestEnv::incomplete());
}

/// Names the tool call the request on this thread is deciding (a payload without a `tool_name` clears it), so a guard that cannot
/// answer can tell a read-only call from a risky one ([`read_only_call`]).
pub fn set_call(payload: &Value) {
    CALL_LOAD_FAILURE_RECORDED.with(|recorded| recorded.set(false));
    set_check_call(payload);
}

/// Refresh the current check's payload without restarting accounting for its dispatch request.
pub fn set_check_call(payload: &Value) {
    CALL_CWD.with(|c| *c.borrow_mut() = payload.get("cwd").and_then(Value::as_str).map(str::to_string));
    let call = payload.get("tool_name").map(|t| {
        let subagent = crate::roles::subagent_payload(payload);
        let mut call = serde_json::json!({"tool_name": t, "tool_input": payload.get("tool_input").cloned().unwrap_or(Value::Null), "subagent": subagent});
        // T-1207: the hold reader finds a script run by a relative path from this directory; without it a deploy run that way
        // read as a plain read, so its guards were cut at the deadline and the call passed unchecked
        if let Some(dir) = crate::capcore::call_dir(defaults::raw("dispatch.capacity_hold"), payload) {
            call[crate::capcore::shipped_cwd_field()] = dir.into();
        }
        call
    });
    CALL.with(|c| *c.borrow_mut() = call);
}

/// The working directory of the current request, when the caller supplied one.
pub fn call_cwd() -> Option<String> {
    CALL_CWD.with(|c| c.borrow().clone())
}

/// Names the environment of the request on this thread, with [`set_call`]: what the hold reader reads its home and PATH from.
pub fn set_call_env(env: &crate::reqenv::RequestEnv) {
    CALL_ENV.with(|e| *e.borrow_mut() = env.clone());
}

/// The environment [`set_call_env`] last named on this thread (the request the checks of this thread are answering).
pub fn call_env() -> crate::reqenv::RequestEnv {
    CALL_ENV.with(|e| e.borrow().clone())
}

/// Whether `name` is risk-weighted (`script.failure_risk_weighted`) and `payload` is a call outside every hold class of
/// `dispatch.capacity_hold` (a push, a merge, a delete, a deploy ...): a read-only or reversible call. Only a call of a tool the
/// hold rules read (`dispatch.capacity_hold.tools`) is judged; any other stays with the check's failure mode.
pub fn read_only_call_of(name: &str, payload: &Value, env: &crate::reqenv::RequestEnv) -> bool {
    let weighted = defaults::list("script.failure_risk_weighted");
    if !weighted.contains(&name) {
        return false;
    }
    let tools = defaults::raw("dispatch.capacity_hold").get("tools").and_then(|v| v.as_array());
    let judged = payload.get("tool_name").and_then(Value::as_str).is_some_and(|t| tools.into_iter().flatten().any(|x| x.as_str() == Some(t)));
    judged && crate::capcore::capacity_hold(payload, env).is_none()
}

/// [`read_only_call_of`] for the call of the request this thread is deciding ([`set_call`]).
fn read_only_call(name: &str) -> bool {
    CALL.with(|c| c.borrow().as_ref().is_some_and(|p| CALL_ENV.with(|e| read_only_call_of(name, p, &e.borrow()))))
}

/// Whether check `name` on `event` fails closed for the call in hand: its failure mode is `closed`, the event is a guard event, and
/// the call is not a read-only one of a risk-weighted guard (`script.failure_risk_weighted`): a guard that cannot answer holds an
/// irreversible or shared-remote action and lets a read through, counted (`script.risk_open_counter`).
fn closed_for_call(name: &str, event: &str, mode: &str) -> bool {
    if mode != defaults::text("script.failure_mode_closed") || !defaults::list("dispatch.guard_events").contains(&event) {
        return false;
    }
    !read_only_call(name)
}

/// [`failed`]'s decision for a check with failure mode `mode`.
pub fn failure_verdict(name: &str, event: &str, why: &str, mode: &str) -> Verdict {
    if mode == defaults::text("script.failure_mode_closed") && defaults::list("dispatch.guard_events").contains(&event) && !closed_for_call(name, event, mode) {
        crate::obs::counters::advisory(defaults::text("script.risk_open_counter"), name);
    }
    if closed_for_call(name, event, mode) {
        return Verdict::Block(defaults::render("script.msg_fail_closed", &[("check", &name), ("why", &why)]));
    }
    Verdict::Allow
}

/// The session of the request on this thread (moved down to core, #848 step 12-3).
pub use crate::procwatch::shared::session;
pub use crate::procwatch::shared::set_session;

/// The (session, check) pairs already told; bounded by `script.notice_max` (cleared when full: at worst one notice repeats).
fn noticed() -> &'static std::sync::Mutex<std::collections::HashSet<(String, String)>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<(String, String)>>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// A fail-open `Allow` of a check that could not run says so, once per session and check: a guard that is not guarding must not be
/// silent. Any other verdict (a block) already tells the user.
///
/// Only a guard check on a guard event (`dispatch.guard_events`) tells the user (`script.notice_guard_events_only`, default on): an
/// advisory check on any other event has nothing that went through unchecked, so its drop is only logged and counted
/// (`script.notice_suppressed_counter`).
fn with_notice(name: &str, event: &str, why: &str, v: Verdict) -> Verdict {
    if v != Verdict::Allow {
        return v;
    }
    if defaults::num("script.notice_guard_events_only") == 1 && !defaults::list("dispatch.guard_events").contains(&event) {
        crate::obs::counters::advisory(defaults::text("script.notice_suppressed_counter"), name);
        return v;
    }
    let session = session();
    if session.is_empty() {
        return v; // no session to tell (a call outside a hook request)
    }
    let first = {
        let mut seen = noticed().lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() >= defaults::num("script.notice_max") as usize {
            seen.clear();
        }
        seen.insert((session, name.to_string()))
    };
    if !first {
        return v;
    }
    let msg = defaults::render("script.msg_guard_down", &[("check", &name), ("why", &short_why(why))]);
    Verdict::Advisory(serde_json::json!({ defaults::text("script.notice_key"): msg }).to_string())
}

/// The one short line the user is told for a failure `why` (`script.notice_why_rules`: the first rule whose `contains` is in `why`, else
/// `script.notice_why_default`). The full text (a script stack, the limits) goes to the log only.
fn short_why(why: &str) -> String {
    let rules = defaults::raw("script.notice_why_rules").as_array();
    for r in rules.into_iter().flatten() {
        if let (Some(c), Some(t)) = (r.get("contains").and_then(defaults::V::as_str), r.get("text").and_then(defaults::V::as_str))
            && why.contains(c)
        {
            return t.to_string();
        }
    }
    let first = why.lines().next().unwrap_or_default();
    if !first.is_empty() && first.len() <= defaults::num("script.notice_why_max_chars") as usize && !why.contains('\n') {
        return first.to_string();
    }
    defaults::text("script.notice_why_default").to_string()
}

/// The failure mode of check `name`: its entry in `script.failure_mode_by_check`, else `script.failure_mode_default`.
pub fn failure_mode(name: &str) -> &'static str {
    defaults::raw("script.failure_mode_by_check").get(name).and_then(defaults::V::as_str).unwrap_or_else(|| defaults::text("script.failure_mode_default"))
}

/// Run the script of check `name` on one payload. `None`: no script for this check (or scripts are off), so the compiled
/// port decides. `Some(v)`: the script's answer, [`failed`] on any failure.
pub fn run(name: &str, payload: &Value, opts: &Value, event: &str, env: &RequestEnv) -> Option<Option<Verdict>> {
    if defaults::num("script.enabled") == 0 {
        return None;
    }
    let st = Settings::from_env(env);
    let (libs, own) = resolve(name, &st.home)?;
    Some(call(name, &libs, &own, payload, opts, event, env))
}

/// Run the script of `name` regardless of `script.enabled` (parity tests and measurements). `None` when no script exists.
pub fn run_forced(name: &str, payload: &Value, opts: &Value, event: &str, env: &RequestEnv) -> Option<Option<Verdict>> {
    let st = Settings::from_env(env);
    let (libs, own) = resolve(name, &st.home)?;
    Some(call(name, &libs, &own, payload, opts, event, env))
}

/// The answer for a check whose logic is a script (no compiled port) when no script file is found.
pub fn missing(name: &str, event: &str) -> Option<Verdict> {
    Some(failed(name, event, defaults::text("script.msg_no_script")))
}

/// The wall-clock limit of one call: the check's own entry in `script.time_limit_by_check` (`<check>:<event>` first, then
/// `<check>`), else `script.time_limit_ms`.
pub fn limit_ms(name: &str, event: &str) -> u64 {
    let by = defaults::raw("script.time_limit_by_check");
    [format!("{name}:{event}"), name.to_string()]
        .iter()
        .find_map(|k| by.get(k).and_then(defaults::V::as_integer))
        .map_or_else(|| defaults::num("script.time_limit_ms"), |ms| ms.max(1) as u64)
}

/// Prepare the configured cold entries on their owning worker, without calling their decision functions.
/// File fingerprints still invalidate these entries normally after an owner edit or plugin update.
pub fn prewarm() {
    if defaults::num("script.enabled") == 0 {
        return;
    }
    let st = Settings::from_env(&RequestEnv::capture());
    // Optional warm-up settings may be absent in the immutable pristine fallback.
    for name in defaults::with_prefix("script.prewarm_").iter().flat_map(|e| e.value.strings()) {
        let Some((libs, own)) = resolve(name, &st.home) else { continue };
        let result = host::with_call(st.clone(), || {
            POOL.with(|cell| -> Result<(), String> {
                let mut slot = cell.borrow_mut();
                if slot.is_none() {
                    *slot = Some(Pool::new().ok_or("runtime")?);
                }
                let pool = slot.as_mut().ok_or("runtime")?;
                ensure_entry(pool, name, &libs, &own, defaults::text("script.entry")).map_err(|e| e.why)?;
                Ok(())
            })
        });
        crate::discard::logged("script_prewarm", result);
    }
}

/// Compile shared patterns before workers accept their first Stop. No decision or state write runs here.
pub fn prewarm_patterns() {
    crate::checks::guardkit::mask::mask_quoted_text("");
    for row in defaults::with_prefix("script.prewarm_").iter().flat_map(|e| e.value.as_array().unwrap_or_default()) {
        if row.get("key").is_none() {
            continue;
        }
        let value = defaults::raw(row.str_field("key"));
        let patterns = value.as_str().map(|s| vec![s]).unwrap_or_else(|| value.strings());
        for pattern in patterns {
            crate::discard::logged("script_pattern_prewarm", recache::get(pattern, row.str_field("flags")));
        }
    }
}

#[derive(Debug)]
struct EntryError {
    why: String,
    load: bool,
}

impl From<&str> for EntryError {
    fn from(why: &str) -> Self {
        Self { why: why.to_string(), load: false }
    }
}

/// The shared context with the entry `entry` of `own` registered under `key`, built (and the memory ceiling set) when the lib
/// files or the entry's files changed since.
fn ensure_entry(pool: &mut Pool, key: &str, libs: &Fingerprint, own: &Fingerprint, entry: &str) -> Result<Context, EntryError> {
    pool.tick += 1;
    pool.calls += 1;
    pool.last_call = Instant::now();
    pool.used.insert(key.to_string(), pool.tick);
    let libs_stale = pool.ctx.as_ref().is_none_or(|(fp, _)| fp != libs);
    if libs_stale || pool.checks.get(key).is_none_or(|fp| fp != own) {
        // a replaced context or entry goes before the new one is built, and its cycles are collected
        pool.checks.remove(key);
        if libs_stale {
            pool.checks.clear();
            pool.modules.clear();
            pool.evicted.clear();
            pool.used.clear();
            pool.used.insert(key.to_string(), pool.tick);
            pool.ctx = None;
        }
        pool.rt.set_memory_limit(0);
        pool.rt.run_gc();
        if pool.ctx.is_none() {
            pool.ctx = Some((libs.clone(), load_libs(pool, libs).map_err(|why| EntryError { why, load: true })?));
        }
        let ctx = pool.ctx.as_ref().map(|(_, c)| c.clone()).ok_or("context")?;
        if load_check(&ctx, &mut pool.modules, key, own, entry).map_err(|why| EntryError { why, load: true })? {
            MODULE_LOADS.fetch_add(1, Ordering::Relaxed);
            pool.stats.module_loads += 1;
        }
        if pool.evicted.remove(key) {
            RELOADS.fetch_add(1, Ordering::Relaxed);
            pool.stats.reloads += 1;
        }
        pool.checks.insert(key.to_string(), own.clone());
        pool.rt.run_gc();
        let base = pool.rt.memory_usage().malloc_size.max(0) as usize;
        let base = fit(pool, &ctx, key, base).ok_or("memory")?;
        // the ceiling is relative to what the scripts hold now, but never past the absolute per-runtime one
        let limit = base.saturating_add(defaults::num("script.call_memory_bytes") as usize).min(pool.inst.hard_limit());
        pool.rt.set_memory_limit(limit);
    }
    pool.ctx.as_ref().map(|(_, c)| c.clone()).ok_or_else(|| EntryError::from("context"))
}

/// Report the interpreter's `size` (just after a collection) to the registry and act on its answer: at the soft limit unload the
/// coldest checks (never `keep`) down to the low-water mark; over the hard limit unload everything but `keep` and, if that is not
/// enough, recycle the interpreter (`None`: the call that needed it fails open). Returns the size it ends at.
fn fit(pool: &mut Pool, ctx: &Context, keep: &str, mut size: usize) -> Option<usize> {
    match pool.inst.report(size) {
        crate::mem::Action::None => {}
        crate::mem::Action::Shrink(target) => {
            LIMIT_SOFT_TRIPS.fetch_add(1, Ordering::Relaxed);
            pool.stats.soft_trips += 1;
            size = unload_cold(pool, ctx, keep, target);
            pool.inst.report(size);
        }
        crate::mem::Action::Recycle => {
            size = unload_cold(pool, ctx, keep, 0);
            if matches!(pool.inst.report(size), crate::mem::Action::Recycle) {
                LIMIT_HARD_TRIPS.fetch_add(1, Ordering::Relaxed);
                pool.stats.hard_trips += 1;
                pool.evicted.extend(pool.checks.keys().cloned());
                pool.modules.clear();
                pool.checks.clear();
                pool.used.clear();
                pool.ctx = None;
                pool.rt.run_gc();
                pool.inst.report(pool.rt.memory_usage().malloc_size.max(0) as usize);
                return None;
            }
        }
    }
    Some(size)
}

/// Between requests (the worker loop, after the reply went out; `idle`: no request is waiting): every `script.gc_every_calls`
/// calls, and once when the worker goes idle after any call, collect this worker's interpreter, report its size to the memory
/// registry and act on it ([`fit`]). QuickJS frees acyclic garbage at once but leaves cycles (closures, objects that point at
/// each other) to a collector that otherwise runs only at 1.5 times its size after the previous run, and the `quickjs` holder was
/// measured only when a check loaded: with every check loaded (about 5.7 MB a worker) up to about 2.8 MB of garbage per worker
/// waited, unseen by the registry (the 30-minute soak's footprint rise). Its own collector stays the backstop within a call.
pub fn maintain(idle: bool) {
    POOL.with(|cell| {
        let mut slot = cell.borrow_mut();
        if idle && slot.as_ref().is_some_and(idle_expired) {
            *slot = None; // dropping the pool frees the interpreter; the next scripted call on this thread builds a new one
            return;
        }
        let Some(pool) = slot.as_mut() else { return };
        if pool.calls == 0 || (!idle && pool.calls < defaults::num("script.gc_every_calls").max(1)) {
            return;
        }
        pool.calls = 0;
        pool.rt.run_gc();
        let size = pool.rt.memory_usage().malloc_size.max(0) as usize;
        match pool.ctx.as_ref().map(|(_, c)| c.clone()) {
            Some(ctx) => {
                crate::discard::harmless(fit(pool, &ctx, "", size).ok_or(())); // keep: a recycled interpreter is rebuilt by its next call
            }
            None => {
                pool.inst.report(size);
            }
        }
    })
}

/// Whether `pool` has gone unused for `script.idle_free_ms` (0 = never).
fn idle_expired(pool: &Pool) -> bool {
    let ms = defaults::num("script.idle_free_ms");
    ms > 0 && pool.last_call.elapsed() >= std::time::Duration::from_millis(ms)
}

/// Unload the least recently called entries (never `keep`) until the runtime holds at most `target` bytes (the registry's low-water mark), `script.unload_batch` entries per collection; returns the size it ends at. An unloaded
/// entry is rebuilt from its files by its next call (`ensure_entry` finds it missing from `checks`).
fn unload_cold(pool: &mut Pool, ctx: &Context, keep: &str, target: usize) -> usize {
    let batch = (defaults::num("script.unload_batch") as usize).max(1);
    let mut size = pool.rt.memory_usage().malloc_size.max(0) as usize;
    while size > target {
        let mut cold: Vec<(u64, String)> =
            pool.checks.keys().filter(|k| k.as_str() != keep).map(|k| (pool.used.get(k).copied().unwrap_or(0), k.clone())).collect();
        if cold.is_empty() {
            break;
        }
        cold.sort();
        let names: Vec<String> = cold.into_iter().take(batch).map(|(_, k)| k).collect();
        ctx.with(|c| {
            if let Ok(reg) = c.globals().get::<_, rquickjs::Object>(defaults::text("script.registry_global")) {
                for n in &names {
                    // a failed removal leaves the entry registered but unlisted in `checks`: it is rebuilt (replaced) on its next call
                    crate::discard::logged("script_unload", reg.remove(n.as_str()));
                }
            }
        });
        for n in &names {
            pool.checks.remove(n);
            pool.used.remove(n);
            pool.evicted.insert(n.clone());
        }
        UNLOADS.fetch_add(names.len() as u64, Ordering::Relaxed);
        pool.stats.unloads += names.len() as u64;
        pool.rt.run_gc();
        size = pool.rt.memory_usage().malloc_size.max(0) as usize;
    }
    size
}

/// Ask the plugin script `name` (`engine/logic/<name>.js`, owner override first) to apply one of its rules: call its top-level
/// function `func` with `args` (JSON in, JSON out). This is how engine code that is not a hook (the GitHub poller, a statusline
/// segment) reads a rule from the plugin instead of holding it: the script is the rule. `None` when scripts are off, the script
/// is missing, or the call failed (an exception, the time or heap limit, a result that is not JSON); the reason is logged, and the
/// caller decides what no answer means. The same bounds as a hook's script apply.
pub fn call_fn(name: &str, func: &str, args: &Value) -> Option<Value> {
    if defaults::num("script.enabled") == 0 {
        return None;
    }
    let env = RequestEnv::from_pairs(ah_core::envsnap::process_vars());
    let st = Settings::from_env(&env);
    let (libs, own) = resolve(name, &st.home)?;
    let key = format!("{name}#{func}");
    let event = args.get("event").or_else(|| args.get("hookEventName")).or_else(|| args.pointer("/subject/event")).and_then(Value::as_str).unwrap_or("");
    let check = args.get("checkId").or_else(|| args.get("check")).or_else(|| args.pointer("/check/id")).and_then(Value::as_str).unwrap_or(name);
    let _boundary = crate::crash::enter("check", "", event, check, "");
    let r = POOL.with(|cell| -> Result<Value, String> {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(Pool::new().ok_or("runtime")?);
        }
        let pool = slot.as_mut().ok_or("runtime")?;
        let ctx = ensure_entry(pool, &key, &libs, &own, func).map_err(|e| e.why)?;
        let raw = serde_json::to_string(args).map_err(|e| e.to_string())?;
        let limit = limit_ms(name, func);
        // a rules script with its own heap allowance (`script.call_memory_by_check`): the ceiling is raised for this call only
        let own_heap = defaults::raw("script.call_memory_by_check").get(name).and_then(defaults::V::as_integer).map(|b| b.max(1) as usize);
        if let Some(extra) = own_heap {
            pool.rt.run_gc();
            pool.rt.set_memory_limit(pool.rt.memory_usage().malloc_size.max(0) as usize + extra);
        }
        let reset_heap = |pool: &Pool| {
            if own_heap.is_some() {
                pool.rt.run_gc();
                pool.rt.set_memory_limit(pool.rt.memory_usage().malloc_size.max(0) as usize + defaults::num("script.call_memory_bytes") as usize);
            }
        };
        host::with_call(st, || {
            host::set_deadline(Some(pool.deadline.clone()));
            pool.arm(limit, None);
            let out = ctx.with(|c| -> Result<String, String> {
                let reg: rquickjs::Object = c.globals().get(defaults::text("script.registry_global")).catch(&c).map_err(|e| e.to_string())?;
                let f: Function = reg.get(key.as_str()).catch(&c).map_err(|e| e.to_string())?;
                let a: JsValue = c.json_parse(raw).catch(&c).map_err(|e| e.to_string())?;
                let v: JsValue = f.call((a,)).catch(&c).map_err(|e| e.to_string())?;
                let s = c.json_stringify(v).catch(&c).map_err(|e| e.to_string())?;
                Ok(s.and_then(|s| s.to_string().ok()).unwrap_or_else(|| "null".into()))
            });
            pool.note_soft(name, func, limit);
            pool.disarm();
            host::set_deadline(None);
            reset_heap(pool);
            serde_json::from_str(&out?).map_err(|e| e.to_string())
        })
    });
    match r {
        Ok(v) => Some(v),
        Err(e) => {
            let args: [(&str, &dyn std::fmt::Display); 5] = [("name", &name), ("func", &func), ("check", &check), ("event", &event), ("error", &e)];
            crate::discard::note("script_error", &defaults::render("script.msg_call_error", &args));
            None
        }
    }
}

/// The deadline policy of check `name`: its entry in `diagnostics.deadline_policy_by_check`, else `diagnostics.deadline_policy_default`.
/// `cut` (the default): a call still running at its request's client deadline (plus its grace, [`deadline_grace_ms`]) is interrupted
/// and the check answers by its failure policy ([`cut`]); `finish`: the call is never cut at the request deadline and runs to its own
/// script limits, for a cheap check that carries a rule and is late only because its request waited in the queue (#463).
pub fn deadline_policy(name: &str) -> &'static str {
    defaults::raw("diagnostics.deadline_policy_by_check")
        .get(name)
        .and_then(defaults::V::as_str)
        .unwrap_or_else(|| defaults::text("diagnostics.deadline_policy_default"))
}

/// Whether a call of check `name` on `event` is cut at its request's client deadline (`script.cut_at_request_deadline`). A cut call
/// ends as [`cut`] (its failure policy); a check whose failure mode is `closed` on a guard event would allow what its failure blocks,
/// so that one keeps only its own limit, and so does a check whose deadline policy is `finish` ([`deadline_policy`]); a risk-weighted
/// guard ([`closed_for_call`]) is cut for a read-only call, which a failure lets through.
pub fn cut_at_deadline(name: &str, event: &str) -> bool {
    defaults::num("script.cut_at_request_deadline") == 1
        && deadline_policy(name) != defaults::text("diagnostics.deadline_policy_finish")
        && !closed_for_call(name, event, failure_mode(name))
}

/// How long past the hard request deadline `check` may still start, and a running call of it is still not cut
/// (`diagnostics.deadline_grace_ms`, capped by `diagnostics.deadline_grace_cap_ms` so the reply stays inside the time the client waits
/// for a late one). 0 for a check without a row.
pub fn deadline_grace_ms(check: &str) -> u64 {
    let grace = defaults::raw("diagnostics.deadline_grace_ms").get(check).and_then(defaults::V::as_integer).unwrap_or(0).max(0) as u64;
    grace.min(defaults::num("diagnostics.deadline_grace_cap_ms"))
}

/// A call cut at its request's client deadline (or not started past it): no failure of the script (nothing is counted as an error).
/// There is no Node hook to defer to any more (#463), so the check answers here by its own failure policy ([`unanswered`]: `open`
/// allows and tells the user once per session, `closed` blocks on a guard event), never a deferral. Counted per check and outcome
/// (`status` advisory `<diagnostics.deadline_cut_counter>.<check>.<outcome>`).
///
/// A call cut at its check's cap (#763: the time the checks after it are reserved, [`crate::deadline::cap_check`]) is no answer of the
/// check either: its outcome is counted `diagnostics.deadline_cut_outcome_unsure`, never as an allow, and the dispatcher records the
/// entry as a drop (`diagnostics.drop_reason_check_cut`), so an open guard's allow here cannot hide the block it might have given.
pub fn cut(name: &str, event: &str) -> Verdict {
    let at_cap = crate::deadline::cap_passed(deadline_grace_ms(name));
    crate::discard::note("script_deadline", &defaults::render("script.msg_deadline_cut", &[("check", &name), ("event", &event)]));
    let v = unanswered(name, event);
    if !matches!(v, Verdict::Block(_)) {
        crate::failopen::note(defaults::text("fail_open.reason_deadline"), name, event);
    }
    let outcome = if at_cap {
        crate::deadline::note_cap_cut();
        defaults::text("diagnostics.deadline_cut_outcome_unsure")
    } else {
        cut_outcome(&v)
    };
    crate::obs::counters::advisory(defaults::text("diagnostics.deadline_cut_counter"), &format!("{name}.{outcome}"));
    v
}

/// The outcome word a deadline cut that answered `v` is counted under (`diagnostics.deadline_cut_outcome_*`).
pub fn cut_outcome(v: &Verdict) -> &'static str {
    match v {
        Verdict::Block(_) => defaults::text("diagnostics.deadline_cut_outcome_block"),
        Verdict::Advisory(_) => defaults::text("diagnostics.deadline_cut_outcome_notice"),
        _ => defaults::text("diagnostics.deadline_cut_outcome_allow"),
    }
}

/// Direct `ah-hook <Event>` calls need not carry a plugin-root argument. Resolve the script's root from the
/// request first, then the actual defaults snapshot (including its cached install root), never the daemon's environment.
/// Keep an explicit nonempty option and every other option intact.
pub fn script_options(opts: &Value, st: &Settings) -> Value {
    if opts.get("plugin_root").and_then(Value::as_str).is_some_and(|r| !r.is_empty()) {
        return opts.clone();
    }
    let root =
        st.env.get(defaults::env_name("plugin_root")).filter(|r| !r.is_empty()).cloned().or_else(|| defaults::root().map(|r| r.to_string_lossy().into_owned()));
    let Some(root) = root else { return opts.clone() };
    let mut resolved = match opts {
        Value::Null => serde_json::Map::new(),
        Value::Object(o) => o.clone(),
        _ => return opts.clone(),
    };
    resolved.insert("plugin_root".into(), Value::String(root));
    Value::Object(resolved)
}

fn call(name: &str, libs: &Fingerprint, own: &Fingerprint, payload: &Value, opts: &Value, event: &str, env: &RequestEnv) -> Option<Verdict> {
    let st = Settings::from_env(env);
    let mut load_error = false;
    let mut was_cut = false;
    let mut timed_out = false;
    let mut starved = false;
    let mut unread = None;
    let r = POOL.with(|cell| -> Result<Option<Verdict>, String> {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Some(Pool::new().ok_or("runtime")?);
        }
        let pool = slot.as_mut().ok_or("runtime")?;
        let ctx = ensure_entry(pool, name, libs, own, defaults::text("script.entry")).map_err(|e| {
            load_error = e.load;
            e.why
        })?;
        let raw = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let opts_raw = serde_json::to_string(&script_options(opts, &st)).map_err(|e| e.to_string())?;
        let limit = limit_ms(name, event);
        host::with_call(st, || {
            host::set_deadline(Some(pool.deadline.clone()));
            let grace = deadline_grace_ms(name);
            pool.arm(limit, cut_at_deadline(name, event).then_some(grace));
            crate::deadline::set_lookup_grace(grace); // also for a call that is never cut: a git lookup it makes ends there
            let js = || {
                ctx.with(|c| -> Result<String, String> {
                    let reg: rquickjs::Object = c.globals().get(defaults::text("script.registry_global")).catch(&c).map_err(|e| e.to_string())?;
                    let f: Function = reg.get(name).catch(&c).map_err(|e| e.to_string())?;
                    let p: JsValue = c.json_parse(raw).catch(&c).map_err(|e| e.to_string())?;
                    let o: JsValue = c.json_parse(opts_raw).catch(&c).map_err(|e| e.to_string())?;
                    // Shared decision helpers need the authoritative --host metadata, even on Bash/Edit payloads.
                    let api: rquickjs::Object = c.globals().get("ah").catch(&c).map_err(|e| e.to_string())?;
                    api.set("request", o.clone()).catch(&c).map_err(|e| e.to_string())?;
                    let v: JsValue = f.call((p, o, event)).catch(&c).map_err(|e| e.to_string())?;
                    if v.is_undefined() || v.is_null() {
                        return Ok("null".into());
                    }
                    let s = c.json_stringify(v).catch(&c).map_err(|e| e.to_string())?;
                    Ok(s.and_then(|s| s.to_string().ok()).unwrap_or_else(|| "null".into()))
                })
            };
            let out = held_or(name, js);
            // a check asks its evidence walk questions inside its own call: the walk dies with the call instead of staying on this
            // worker until its next walk (unaccounted once the cache entry's idle time ends)
            evidence_walk::release_thread_walk();
            was_cut = out.is_err() && pool.past_request();
            timed_out = out.is_err() && matches!(Trip::of(pool.deadline.trip.load(Ordering::Relaxed)), Some(Trip::Cpu | Trip::Wall)); // a limit of its own, not the client's deadline
            starved = out.is_err() && Trip::of(pool.deadline.trip.load(Ordering::Relaxed)) == Some(Trip::Wall); // waited for a core, used no CPU
            pool.note_soft(name, event, limit);
            let out = out.map_err(|e| pool.deadline.explain(&e, limit));
            pool.disarm();
            host::set_deadline(None);
            let text = out?;
            let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            unread = v.get("unsure").and_then(Value::as_str).map(str::to_string);
            if unread.is_some() { Ok(None) } else { verdict_of(&v) }
        })
    });
    if let Some(why) = unread {
        return Some(unsure(name, event, &why));
    }
    match r {
        Ok(v) => v,
        Err(e) if load_error => Some(load_failed(name, event, payload, env, &e)),
        Err(_) if was_cut => Some(cut(name, event)),
        Err(e) if starved => {
            crate::failopen::note(defaults::text("fail_open.reason_script_timeout"), name, &e);
            Some(starved_verdict(name, event, payload, &e))
        }
        Err(e) if timed_out => {
            crate::failopen::note(defaults::text("fail_open.reason_script_timeout"), name, &e);
            Some(failed(name, event, &e))
        }
        Err(e) => Some(failed(name, event, &e)),
    }
}

/// The script's answer `js` gives, or (in an isolated test process, `testkit::isolated`) what a held call ([`hold`]) gives first.
/// In production the hold table is never consulted: one relaxed atomic load.
fn held_or(name: &str, js: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    if crate::testkit::isolated() {
        match hold::run(name) {
            Ok(None) => {}
            Ok(Some(answer)) => return Ok(answer),
            Err(e) => return Err(e),
        }
    }
    js()
}

/// Test only: a call of a held check first runs as a slow native scan, inside the armed call (after [`Pool::arm`]), so the real deadline
/// policy decides whether and when it is cut: the scan looks at its cut the way the transcript scans do ([`host::unless_cut`]), and a cut
/// fails the call exactly as a cut scan does (the call's `was_cut`, then [`cut`]). A check that may not be cut (fails closed on a guard
/// event, or `finish`) is never armed, so it runs the whole hold.
#[doc(hidden)]
pub mod hold {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    thread_local! {
        static HELD: RefCell<Vec<(String, Duration, Option<String>)>> = const { RefCell::new(Vec::new()) };
    }

    /// Hold the calls of these checks on this thread: (check, how long its scan runs, the verdict JSON it answers when the scan is not
    /// cut; `None` runs the real script after it). An empty list ends every hold.
    pub fn set(rows: &[(&str, Duration, Option<&str>)]) {
        HELD.with(|h| *h.borrow_mut() = rows.iter().map(|(n, d, v)| (n.to_string(), *d, v.map(str::to_string))).collect());
    }

    /// `Ok(None)`: not held. `Ok(Some(json))`: the held call's answer. `Err`: its scan was cut.
    pub(super) fn run(name: &str) -> Result<Option<String>, String> {
        let Some((span, then)) = HELD.with(|h| h.borrow().iter().find(|(n, _, _)| n == name).map(|(_, d, v)| (*d, v.clone()))) else {
            return Ok(None);
        };
        let end = Instant::now() + span;
        while Instant::now() < end {
            super::host::unless_cut(()).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(then)
    }
}

/// The latency budget of one scripted check call at the 95th percentile (`script.p95_budget_us`), for the go/no-go gate.
pub fn p95_budget_us() -> u64 {
    defaults::num("script.p95_budget_us")
}

/// The latency budget of one scripted check: its own entry in `script.p95_budget_by_check` (a check that waits on a child
/// process or a disk sync has that wait in its p95, as the compiled port did), else `script.p95_budget_us`.
pub fn p95_budget_for(check: &str) -> u64 {
    defaults::raw("script.p95_budget_by_check").get(check).and_then(defaults::V::as_integer).map_or_else(p95_budget_us, |b| b.max(0) as u64)
}

/// `{NOW}`, `{NOW-<ms>}` and `{NOW+<ms>}` become the current time in milliseconds since the epoch, `{ISO}`, `{ISO-<ms>}` and
/// `{ISO+<ms>}` the same instant as an ISO-8601 UTC text, `{DATE}` its UTC calendar day (`YYYY-MM-DD`): a case can place an event a fixed distance from the moment it is
/// replayed, so a check that compares times against the clock answers the same today and in a year.
pub fn expand_now(s: &str, now_ms: f64) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let placeholder = tail.find('}').and_then(|close| {
            let body = &tail[1..close];
            let (kind, delta) = match body.find(['-', '+']) {
                Some(i) => (&body[..i], body[i..].parse::<f64>().ok()),
                None => (body, Some(0.0)),
            };
            match (kind, delta) {
                ("NOW", Some(d)) => Some((close, format!("{}", (now_ms + d) as i64))),
                ("ISO", Some(d)) => Some((close, crate::checks::agent_scan::iso_utc(now_ms + d))),
                ("DATE", Some(d)) => Some((close, crate::checks::agent_scan::iso_utc(now_ms + d).get(..10).unwrap_or("").to_string())),
                _ => None,
            }
        });
        match placeholder {
            Some((close, text)) => {
                out.push_str(&text);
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

#[cfg(any(test, feature = "test-hooks"))]
pub mod golden;
#[cfg(test)]
#[path = "home_unset_tests/tests.rs"]
mod tests_home_unset;
#[cfg(test)]
#[path = "host_tests_ts/tests.rs"]
mod tests_host_ts;

#[cfg(test)]
/// Temporary debug helper (not committed).
pub fn golden_debug_cases(check: &str) -> Vec<(String, String)> {
    golden::load(check)
        .into_iter()
        .filter(|c| c["n"].as_str().is_some_and(|n| n.contains("W2") || n == "903"))
        .map(|c| {
            let l = golden::lay(&c);
            (c["n"].as_str().unwrap_or("").to_string(), format!("{}/t/session.jsonl", l.home))
        })
        .collect()
}

#[cfg(test)]
mod stat_cache_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn sessionless_load_failure_records_once_per_call_and_keeps_each_notice() {
        std::thread::spawn(|| {
            let _turn = crate::health::STATE_TURN.lock().unwrap_or_else(|e| e.into_inner());
            set_session("");
            let payload = serde_json::json!({"tool_name": "Grep", "tool_input": {"pattern": "guard"}});
            let env = RequestEnv::from_pairs([("HOME", "/tmp")]);
            std::fs::create_dir_all(crate::paths::dir()).unwrap();
            let counter = defaults::text("script.load_error_counter");
            let metric = defaults::text("script.load_error_metric");
            let count = || crate::obs::counters::snapshot()["advisory"][counter][metric].as_u64().unwrap_or(0);
            let before = count();
            crate::telemetry::emit::take_queued();
            for attempt in 1..=2 {
                set_call(&payload);
                for name in ["git", "command", "api-guard"] {
                    let verdict = load_failed(name, "PreToolUse", &payload, &env, "broken shared library");
                    assert!(matches!(verdict, Verdict::Advisory(ref text) if text.contains(defaults::text("script.notice_key"))), "{verdict:?}");
                }
                assert_eq!(count(), before + attempt);
                assert_eq!(crate::telemetry::emit::take_queued().len(), 1, "one telemetry event per call");
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn context_build_memory_trip_keeps_the_runtime_failure_policy() {
        std::thread::spawn(|| {
            let _turn = crate::health::STATE_TURN.lock().unwrap_or_else(|e| e.into_inner());
            let path = crate::testtmp::path(format!("ah-build-memory-{}.js", std::process::id()));
            std::fs::write(&path, "function decide() { return 'allow'; }").unwrap();
            let own = vec![file_id(&path).unwrap()];
            let reg = crate::mem::Registry::new(Box::new(|_| 1), Box::new(|_| {}));
            let budget = reg.register_instances(crate::mem::Spec::new("test-build", "soft", "hard", "low"));
            set_session("context-build-memory-trip");
            let before = crate::health::events().iter().filter(|e| e.kind == defaults::text("script.load_error_kind")).count();
            for payload in [
                serde_json::json!({"tool_name": "Read", "tool_input": {"file_path": "guard.js"}}),
                serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "ah-engine doctor --repair"}}),
            ] {
                POOL.with(|cell| {
                    let mut pool = Pool::new().unwrap();
                    pool.inst = budget.instance();
                    *cell.borrow_mut() = Some(pool);
                });
                set_call(&payload);
                let result =
                    call("compact-declaration-guard", &Vec::new(), &own, &payload, &Value::Null, "PreToolUse", &RequestEnv::from_pairs([("HOME", "/tmp")]));
                assert!(
                    matches!(result, Some(Verdict::Block(ref text)) if text.contains("memory") && !text.contains("guard scripts failed to load")),
                    "{result:?}"
                );
            }
            let after = crate::health::events().iter().filter(|e| e.kind == defaults::text("script.load_error_kind")).count();
            assert_eq!(after, before, "a memory trip emits no load-failure event");
            POOL.with(|cell| *cell.borrow_mut() = None);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn the_shipped_script_stat_cache_hides_an_edit_until_the_ttl_then_shows_it() {
        let d = crate::testtmp::path(format!("ah-statcache-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("x.js");
        std::fs::write(&f, "a").unwrap();
        let cache = std::sync::Mutex::new(None);
        let ttl = Duration::from_millis(300);
        let first = cached_file_id(&cache, &f, ttl).unwrap();
        std::fs::write(&f, "a longer script").unwrap();
        assert_eq!(cached_file_id(&cache, &f, ttl).unwrap(), first, "inside the interval the cached stat answers");
        std::thread::sleep(ttl + Duration::from_millis(50));
        let after = cached_file_id(&cache, &f, ttl).unwrap();
        assert_ne!(after, first, "after the interval the edit is seen");
        assert_eq!(after.1, "a longer script".len() as u64);
        // ttl 0 stats on every call
        std::fs::write(&f, "x").unwrap();
        assert_eq!(cached_file_id(&cache, &f, Duration::ZERO).unwrap().1, 1);
        // a missing file is never cached
        std::fs::remove_file(&f).unwrap();
        assert!(cached_file_id(&cache, &f, ttl).is_none() || cached_file_id(&cache, &f, Duration::ZERO).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_lib_allowlist_matches_the_release_and_filters_strays_in_any_directory() {
        defaults::init().expect("the shipped plugin defaults initialize before root lookup");
        let allowed = release_lib_files();
        let shipped = shipped_logic_dir().unwrap();
        let actual: std::collections::BTreeSet<_> =
            lib_listing(&shipped, defaults::text("script.ext"), Duration::ZERO).into_iter().map(|(name, _)| name).collect();
        assert_eq!(actual, allowed);
        let home = crate::tmpsweep::scratch("ah-listed-libs-", "shipped");
        let logic = home.join(defaults::text("script.override_dir"));
        let lib = logic.join(defaults::text("script.lib_dir"));
        std::fs::create_dir_all(&lib).unwrap();
        let name = allowed.first().unwrap();
        let listed = lib.join(name);
        std::fs::write(&listed, "var declared = true;").unwrap();
        std::fs::write(lib.join("99-dropped.js"), "throw new Error('stray loaded');").unwrap();
        let settings = home.join(defaults::text("paths.base_dir")).join(defaults::text("config.settings_file"));
        std::fs::write(settings, serde_json::json!({"script":{"owner_lib_files":[]}}).to_string()).unwrap();
        let fingerprint = lib_fingerprint(&[logic], defaults::text("script.ext"), std::time::Duration::ZERO);
        assert_eq!(fingerprint.iter().map(|(path, ..)| path).collect::<Vec<_>>(), vec![&listed]);
    }

    #[test]
    fn bad_release_inventories_use_uncached_shipped_libraries_and_recover_immediately() {
        let root = crate::tmpsweep::scratch("ah-inventory-fallback-", "release");
        let prefix = Path::new(defaults::shipped("script.logic_dir").as_str().unwrap()).join(defaults::shipped("script.lib_dir").as_str().unwrap());
        let lib = root.join(&prefix);
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("fallback.js"), "var fallbackLoaded = true;").unwrap();
        std::fs::write(lib.join("ignored.txt"), "not a library").unwrap();
        let inventory = root.join(crate::release_inventory::relative_path());
        std::fs::create_dir_all(inventory.parent().unwrap()).unwrap();
        let expected = std::collections::BTreeSet::from(["fallback.js".to_string()]);
        assert_eq!(release_lib_files_at(&root), (expected.clone(), false), "missing inventory falls back");
        std::fs::create_dir(&inventory).unwrap();
        assert_eq!(release_lib_files_at(&root), (expected.clone(), false), "unreadable inventory falls back");
        std::fs::remove_dir(&inventory).unwrap();
        for content in ["invalid json", "[]", r#"["skills/example.md"]"#] {
            std::fs::write(&inventory, content).unwrap();
            assert_eq!(release_lib_files_at(&root), (expected.clone(), false), "{content}");
        }
        let absent = prefix.join("absent.js").to_string_lossy().into_owned();
        std::fs::write(&inventory, serde_json::to_vec(&[absent]).unwrap()).unwrap();
        assert_eq!(release_lib_files_at(&root), (expected.clone(), false), "an inventory matching no shipped library falls back");
        let relative = prefix.join("fallback.js").to_string_lossy().into_owned();
        std::fs::write(&inventory, serde_json::to_vec(&[relative]).unwrap()).unwrap();
        assert_eq!(release_lib_files_at(&root), (expected, true), "a repaired inventory can be cached immediately");
    }

    #[test]
    fn replacing_every_cached_release_library_refreshes_the_inventory_and_listing() {
        let root = crate::tmpsweep::scratch("ah-inventory-replaced-", "release");
        let logic = root.join(defaults::shipped("script.logic_dir").as_str().unwrap());
        let prefix = Path::new(defaults::shipped("script.logic_dir").as_str().unwrap()).join(defaults::shipped("script.lib_dir").as_str().unwrap());
        let lib = root.join(&prefix);
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("old.js"), "var oldRelease = true;").unwrap();
        let inventory = root.join(crate::release_inventory::relative_path());
        std::fs::write(&inventory, serde_json::to_vec(&[prefix.join("old.js")]).unwrap()).unwrap();
        let (cached, from_inventory) = release_lib_files_at(&root);
        assert!(from_inventory);
        let ttl = Duration::from_secs(60);
        let old_listing = lib_listing(&logic, defaults::text("script.ext"), ttl);
        std::fs::rename(lib.join("old.js"), lib.join("new.js")).unwrap();
        std::fs::write(&inventory, serde_json::to_vec(&[prefix.join("new.js")]).unwrap()).unwrap();
        assert_eq!(lib_listing(&logic, defaults::text("script.ext"), ttl), old_listing, "the listing is still warm");
        let (allowed, from_inventory) = cached_release_lib_files_at(&root, cached.clone());
        assert!(!from_inventory, "the loader must bypass its old directory listing");
        assert_eq!(allowed, std::collections::BTreeSet::from(["new.js".to_string()]));
        let fresh = lib_listing(&logic, defaults::text("script.ext"), Duration::ZERO);
        assert_eq!(fresh.iter().map(|(name, _)| name).collect::<Vec<_>>(), allowed.iter().collect::<Vec<_>>());
        // The replacement can also arrive before its inventory does.
        std::fs::write(&inventory, serde_json::to_vec(&[prefix.join("old.js")]).unwrap()).unwrap();
        assert_eq!(cached_release_lib_files_at(&root, cached), (allowed, false));
    }

    #[test]
    fn lib_listings_of_two_homes_do_not_evict_each_other() {
        let ext = defaults::text("script.ext");
        let (a, b) = (crate::testtmp::path(format!("ah-liba-{}", std::process::id())), crate::testtmp::path(format!("ah-libb-{}", std::process::id())));
        for (d, n) in [(&a, "one"), (&b, "two")] {
            let lib = d.join(defaults::text("script.lib_dir"));
            std::fs::create_dir_all(&lib).unwrap();
            std::fs::write(lib.join(format!("{n}{ext}")), "x").unwrap();
        }
        let ttl = Duration::from_secs(60);
        let la = lib_listing(&a, ext, ttl);
        let lb = lib_listing(&b, ext, ttl);
        // a file added to the first directory is hidden while its listing is fresh: the second directory's call did not replace it
        std::fs::write(a.join(defaults::text("script.lib_dir")).join(format!("added{ext}")), "y").unwrap();
        assert_eq!(lib_listing(&b, ext, Duration::ZERO), lb, "a fresh listing must preserve other directories' TTLs");
        assert_eq!(lib_listing(&a, ext, ttl), la);
        assert_eq!(lib_listing(&b, ext, ttl), lb);
        assert_eq!(lib_listing(&a, ext, Duration::ZERO).len(), 2, "ttl 0 lists again and sees it");
        std::fs::remove_dir_all(&a).unwrap();
        std::fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn a_panic_in_a_call_still_clears_the_per_call_settings_cache() {
        let home = crate::testtmp::path(format!("ah-panicclr-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        let rel = defaults::text("guardkit.settings_file");
        let file = format!("{}/{rel}", home.display());
        std::fs::write(&file, r#"{"v":1}"#).unwrap();
        let h = home.to_str().unwrap().to_string();
        let st = crate::checks::git::util::Settings { home: h.clone(), env: Default::default() };
        let (st2, file2) = (st.clone(), file.clone());
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            host::with_call(st2.clone(), || {
                assert!(crate::checks::guardkit::settings::read_object(&st2, rel).is_some());
                std::fs::write(&file2, r#"{"v":2}"#).unwrap();
                panic!("the script call unwinds");
            })
        }));
        assert!(r.is_err());
        assert_eq!(crate::checks::guardkit::settings::read_object(&st, rel).unwrap()["v"], 2, "no stale cache outlives the unwound call");
        std::fs::remove_dir_all(&home).unwrap();
    }
}

#[cfg(test)]
mod request_cwd_tests {
    #[test]
    fn the_request_cwd_is_kept_and_cleared_when_the_next_request_has_none() {
        super::set_call(&serde_json::json!({"cwd": "/request/checkout"}));
        assert_eq!(super::call_cwd().as_deref(), Some("/request/checkout"));
        super::set_call(&serde_json::json!({}));
        assert_eq!(super::call_cwd(), None);
        super::set_call(&serde_json::Value::Null);
        assert_eq!(super::call_cwd(), None);
    }
}
