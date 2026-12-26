//! Heap accounting for the daemon: a counting wrapper over the selected allocator.
//!
//! RSS alone cannot tell a leak from allocator retention from a one-off peak: the system allocator keeps freed pages, so
//! RSS stays at the largest transient the process ever reached. These counters give the live heap (what the program
//! holds now), the peak of it, and the number of allocations, so `status --memory` and the restart log line can say which
//! of the three it is. SQLite (bundled C) allocates through its own malloc and is not counted here.
//!
//! Per call: three const-initialised, non-`Drop` thread-local `Cell`s count the bytes this thread allocated and freed and
//! the high-water mark of its net growth, so [`crate::mem::measure`] can report one call's allocated / peak / retained
//! bytes. They are hand-written, not read from the allocator, for three reasons: one unit (the requested `Layout` size,
//! the same unit as [`heap`]) across jemalloc and the system allocator; jemalloc's `thread.peak` is sampled every 64 KiB
//! of activity and does not exist in system mode; and jemalloc's `thread.allocatedp` counts usable sizes, so it serves only
//! as the oracle of the tests. A thread-local that is const-initialised and has no destructor is a plain TLS slot: no lazy
//! initialisation and no destructor registration, so nothing allocates inside the allocator.
//!
//! Cost: one once-only environment check, then one atomic read and three relaxed atomic operations per allocation, plus
//! (while `diagnostics.check_mem` is on) one relaxed flag read and three thread-local cell updates.
use std::alloc::System;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// The allocator selected for this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Allocator {
    /// jemalloc, where this build supports it.
    Jemalloc,
    /// The platform system allocator.
    System,
}

impl Allocator {
    /// Stable label used in diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Allocator::Jemalloc => "jemalloc",
            Allocator::System => "system",
        }
    }
}

/// jemalloc where the crate supports the target (it returns freed pages to the OS; the system allocators keep them, which left
/// RSS at 2.5x the live heap), plus the system allocator for `AH_ENGINE_ALLOCATOR=system`.
#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
static JEMALLOC: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
static SYSTEM: System = System;

static ACTIVE: OnceLock<Allocator> = OnceLock::new();

fn env_is_system() -> bool {
    let key = c"AH_ENGINE_ALLOCATOR";
    // SAFETY: `key` is a static NUL-terminated C string; `getenv` returns a borrowed pointer or null and allocates nothing.
    let p = unsafe { libc::getenv(key.as_ptr()) };
    if p.is_null() {
        return false;
    }
    let want = b"system";
    for (i, b) in want.iter().enumerate() {
        // SAFETY: `p` points at a NUL-terminated environment value. The loop reads at most `want.len() + 1` bytes.
        if unsafe { *p.add(i) } != *b as libc::c_char {
            return false;
        }
    }
    // SAFETY: as above; this confirms the value is exactly `system`.
    unsafe { *p.add(want.len()) == 0 }
}

fn choose() -> Allocator {
    #[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
    {
        if env_is_system() { Allocator::System } else { Allocator::Jemalloc }
    }
    #[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu"))))]
    {
        Allocator::System
    }
}

/// The process allocator selected once from `AH_ENGINE_ALLOCATOR` (`jemalloc` default, `system` alternative).
pub fn active_allocator() -> Allocator {
    *ACTIVE.get_or_init(choose)
}

static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);

/// The counting allocator; the binary installs it with `#[global_allocator]`.
pub struct Counting;

// Per-thread counters (see the module comment). `const` initialisers and no `Drop`: reading or writing them never allocates.
thread_local! {
    static TL_ALLOC: Cell<u64> = const { Cell::new(0) };
    static TL_FREE: Cell<u64> = const { Cell::new(0) };
    static TL_PEAK: Cell<i64> = const { Cell::new(0) };
}

// `diagnostics.check_mem` and `diagnostics.check_mem_sample_every`, set by [`configure_measure`]. 1 is the identity (every call).
static MEASURE_ON: AtomicBool = AtomicBool::new(true);
static SAMPLE_EVERY: AtomicU64 = AtomicU64::new(1);
static SAMPLE_CALLS: AtomicU64 = AtomicU64::new(0);

fn net(alloc: u64, free: u64) -> i64 {
    alloc.wrapping_sub(free) as i64
}

fn grow(by: usize) {
    let live = LIVE.fetch_add(by as u64, Relaxed) + by as u64;
    PEAK.fetch_max(live, Relaxed);
    ALLOCS.fetch_add(1, Relaxed);
    if crate::burst::ON.load(Relaxed) {
        crate::burst::on_alloc(by, live);
    }
    if MEASURE_ON.load(Relaxed) {
        let alloc = TL_ALLOC.with(|c| {
            let a = c.get().wrapping_add(by as u64);
            c.set(a);
            a
        });
        let n = net(alloc, TL_FREE.with(Cell::get));
        TL_PEAK.with(|p| {
            if n > p.get() {
                p.set(n);
            }
        });
    }
}

fn shrink(by: usize) {
    LIVE.fetch_sub(by as u64, Relaxed);
    if MEASURE_ON.load(Relaxed) {
        TL_FREE.with(|c| c.set(c.get().wrapping_add(by as u64)));
    }
}

/// Set the per-call measurement knobs: `enabled` is `diagnostics.check_mem` (off also stops the per-thread counting in the
/// allocator), `every` is `diagnostics.check_mem_sample_every` (every Nth [`crate::mem::measure`] call measures; 0 reads as 1).
pub fn configure_measure(enabled: bool, every: u64) {
    MEASURE_ON.store(enabled, Relaxed);
    SAMPLE_EVERY.store(every.max(1), Relaxed);
    SAMPLE_CALLS.store(0, Relaxed);
}

/// Upward slot: called after the settings are reloaded, to refresh the regex cache's scratch estimate (filled by `init()`).
static MEMSTAT_REFRESH: OnceLock<fn()> = OnceLock::new();

/// Fill [`MEMSTAT_REFRESH`] (called by `init()`; the first call wins).
pub fn install_refresh(f: fn()) {
    crate::discard::harmless(MEMSTAT_REFRESH.set(f).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("MEMSTAT_REFRESH");
}

/// Whether per-call measurement is switched on (`diagnostics.check_mem`, as last applied by [`configure_measure`]).
pub fn measure_enabled() -> bool {
    MEASURE_ON.load(Relaxed)
}

/// [`configure_measure`] from the shipped settings (`diagnostics.check_mem`, `diagnostics.check_mem_sample_every`).
pub fn configure_measure_from_defaults() {
    let on = crate::defaults::raw("diagnostics.check_mem").as_bool().unwrap_or_default();
    configure_measure(on, crate::defaults::num("diagnostics.check_mem_sample_every"));
    crate::burst::configure_from_defaults();
    match MEMSTAT_REFRESH.get() {
        Some(f) => f(), // the regex cache's scratch estimate follows the reloaded defaults
        None => {
            crate::registry::missing_slot("MEMSTAT_REFRESH");
        }
    }
}

/// Whether this `measure` call should measure: the knob is on, the counting allocator is installed (it has counted at least
/// one allocation; under `diag` dhat replaces it and nothing counts), and this is every Nth call.
pub(crate) fn sample_this_call() -> bool {
    if !MEASURE_ON.load(Relaxed) || ALLOCS.load(Relaxed) == 0 {
        return false;
    }
    let every = SAMPLE_EVERY.load(Relaxed);
    every <= 1 || SAMPLE_CALLS.fetch_add(1, Relaxed).is_multiple_of(every)
}

/// This thread's (bytes allocated, net bytes held, high-water mark of the net) since it started.
pub(crate) fn thread_marks() -> (u64, i64, i64) {
    let alloc = TL_ALLOC.with(Cell::get);
    (alloc, net(alloc, TL_FREE.with(Cell::get)), TL_PEAK.with(Cell::get))
}

/// Move this thread's high-water mark (a measurement window starts it at the current net; it ends by restoring the outer one).
pub(crate) fn set_thread_peak(peak: i64) {
    TL_PEAK.with(|p| p.set(peak));
}

// SAFETY: every method forwards to `INNER` unchanged and only adds to atomic counters, so the `GlobalAlloc`
// contract (layout, alignment, pointer validity) is exactly `INNER`'s.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract for `l`.
        let p = match active_allocator() {
            #[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::alloc` call.
                unsafe { JEMALLOC.alloc(l) }
            }
            #[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu"))))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged; targets without jemalloc use the system allocator.
                unsafe { SYSTEM.alloc(l) }
            }
            Allocator::System => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::alloc` call.
                unsafe { SYSTEM.alloc(l) }
            }
        };
        if !p.is_null() {
            grow(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // SAFETY: as for `alloc`.
        let p = match active_allocator() {
            #[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::alloc_zeroed` call.
                unsafe { JEMALLOC.alloc_zeroed(l) }
            }
            #[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu"))))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged; targets without jemalloc use the system allocator.
                unsafe { SYSTEM.alloc_zeroed(l) }
            }
            Allocator::System => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::alloc_zeroed` call.
                unsafe { SYSTEM.alloc_zeroed(l) }
            }
        };
        if !p.is_null() {
            grow(l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: `p` came from this allocator with layout `l` (the caller's contract).
        match active_allocator() {
            #[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::dealloc` call.
                unsafe { JEMALLOC.dealloc(p, l) }
            }
            #[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu"))))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged; targets without jemalloc use the system allocator.
                unsafe { SYSTEM.dealloc(p, l) }
            }
            Allocator::System => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::dealloc` call.
                unsafe { SYSTEM.dealloc(p, l) }
            }
        }
        shrink(l.size());
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // SAFETY: `p`, `l` and `new` satisfy `GlobalAlloc::realloc`'s contract (the caller's).
        let q = match active_allocator() {
            #[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::realloc` call.
                unsafe { JEMALLOC.realloc(p, l, new) }
            }
            #[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu"))))]
            Allocator::Jemalloc => {
                // SAFETY: forwarded unchanged; targets without jemalloc use the system allocator.
                unsafe { SYSTEM.realloc(p, l, new) }
            }
            Allocator::System => {
                // SAFETY: forwarded unchanged from this unsafe `GlobalAlloc::realloc` call.
                unsafe { SYSTEM.realloc(p, l, new) }
            }
        };
        if !q.is_null() {
            shrink(l.size());
            grow(new);
        }
        q
    }
}

/// What the counters say now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Heap {
    /// Bytes allocated and not yet freed.
    pub live: u64,
    /// The most `live` has been since the previous report ([`reset_peak`]).
    pub peak: u64,
    /// Allocations made since start.
    pub allocs: u64,
}

/// The counters (all zero when the counting allocator is not installed, as in the test binaries).
pub fn heap() -> Heap {
    Heap { live: LIVE.load(Relaxed), peak: PEAK.load(Relaxed).max(REPORT_PEAK.load(Relaxed)), allocs: ALLOCS.load(Relaxed) }
}

/// The highest heap of the request windows closed since the previous report.
static REPORT_PEAK: AtomicU64 = AtomicU64::new(0);

/// End the allocator's peak window: its peak is kept for the next report and returned, and the next window starts at the heap now.
fn close_window() -> u64 {
    let peak = PEAK.swap(LIVE.load(Relaxed), Relaxed);
    REPORT_PEAK.fetch_max(peak, Relaxed);
    peak
}

/// A request starts: the burst detector gets the peak up to here once. Were the allocator's window left open, every later look would see
/// the same old peak again and count it as a new burst (T-1212: the crash note used to end it by building the memory report).
pub fn start_request_peak() {
    note_burst(close_window());
}

/// Start a new peak window: the peak becomes the current live size (so a status call can report the peak since the
/// previous one).
pub fn reset_peak() {
    note_burst(close_window());
    REPORT_PEAK.store(0, Relaxed);
}

/// The burst detector's window: when it started (ms since the epoch), the live heap then, the highest heap seen since.
struct BurstWindow {
    start_ms: u64,
    base_live: u64,
    max_peak: u64,
}

static BURST: std::sync::Mutex<BurstWindow> = std::sync::Mutex::new(BurstWindow { start_ms: 0, base_live: 0, max_peak: 0 });
static BURSTS: AtomicU64 = AtomicU64::new(0);

/// Bursts counted so far: times the live heap rose by more than `mem_gate.burst_bytes` within `mem_gate.burst_window_ms`.
pub fn bursts() -> u64 {
    BURSTS.load(Relaxed)
}

/// [`note_burst`] for the request path: looks at the heap at most once per `mem_gate.burst_sample_ms`, so a check pays one
/// atomic compare in between instead of the window lock. The allocator's peak spans the gap, so a spike is not missed while looks come within `mem_gate.burst_window_ms` of each
/// other. Across a longer gap the window restarts at the heap then, so a spike that has already fallen back is not counted
/// (the window has no base to measure its rise from); the memory gate looks on every status poll, which is far shorter.
pub fn note_burst_sampled() {
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let last = LAST_MS.load(Relaxed);
    if now_ms.saturating_sub(last) < crate::defaults::num("mem_gate.burst_sample_ms") || LAST_MS.compare_exchange(last, now_ms, Relaxed, Relaxed).is_err() {
        return;
    }
    note_burst(PEAK.load(Relaxed));
}

/// Feed the burst detector the heap now and `peak` (the highest heap since the last look: [`reset_peak`] passes the peak it is
/// about to forget, so a status poll cannot hide a spike). Called as each request's checks finish.
pub fn note_burst(peak: u64) {
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let live = LIVE.load(Relaxed);
    let (window_ms, burst_bytes) = (crate::defaults::num("mem_gate.burst_window_ms"), crate::defaults::num("mem_gate.burst_bytes"));
    let mut w = BURST.lock().unwrap_or_else(|e| e.into_inner());
    if now_ms.saturating_sub(w.start_ms) > window_ms {
        *w = BurstWindow { start_ms: now_ms, base_live: live, max_peak: live.max(peak) };
        return;
    }
    w.max_peak = w.max_peak.max(peak).max(live);
    if w.max_peak.saturating_sub(w.base_live) > burst_bytes {
        BURSTS.fetch_add(1, Relaxed);
        *w = BurstWindow { start_ms: now_ms, base_live: live, max_peak: live };
    }
}

/// Allocator figures in bytes; `None` where the build has no jemalloc statistics.
#[derive(Debug, Clone, Copy, Default)]
pub struct Alloc {
    /// Bytes the program has allocated (`stats.allocated`).
    pub allocated: u64,
    /// Bytes in pages the allocator holds resident (`stats.resident`).
    pub resident: u64,
}

#[cfg(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu")))]
/// The jemalloc statistics and decay controls (stubs where the build has no jemalloc).
pub mod je {
    use tikv_jemalloc_sys::mallctl;

    fn read(name: &str) -> Option<u64> {
        let key = std::ffi::CString::new(name).ok()?;
        let mut v: usize = 0;
        let mut len = std::mem::size_of::<usize>();
        // SAFETY: `key` is NUL-terminated, `v` is a writable `usize` of `len` bytes, and no value is written (null, 0).
        let rc = unsafe { mallctl(key.as_ptr(), (&mut v as *mut usize).cast(), &mut len, std::ptr::null_mut(), 0) };
        (rc == 0).then_some(v as u64)
    }

    /// Statistics are cached until the epoch is advanced.
    fn advance() {
        let key = c"epoch";
        let mut new: u64 = 1;
        let mut old: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        // SAFETY: `key` is NUL-terminated; `old` and `new` are `u64` as jemalloc's `epoch` expects, `len` is the size of `old`.
        unsafe { mallctl(key.as_ptr(), (&mut old as *mut u64).cast(), &mut len, (&mut new as *mut u64).cast(), std::mem::size_of::<u64>()) };
    }

    /// `arenas.<key>` / `arena.<ALL>.<key>` hold a signed size (`ssize_t`).
    fn read_signed(name: &str) -> Option<i64> {
        let key = std::ffi::CString::new(name).ok()?;
        let mut v: isize = 0;
        let mut len = std::mem::size_of::<isize>();
        // SAFETY: `key` is NUL-terminated, `v` is a writable `isize` of `len` bytes, and no value is written (null, 0).
        let rc = unsafe { mallctl(key.as_ptr(), (&mut v as *mut isize).cast(), &mut len, std::ptr::null_mut(), 0) };
        (rc == 0).then_some(v as i64)
    }

    fn write_signed(name: &str, value: i64) -> Result<(), i32> {
        let key = std::ffi::CString::new(name).map_err(|_| -1)?;
        let mut v = value as isize;
        // SAFETY: `key` is NUL-terminated; `v` is an `isize` of the size passed, as these controls expect; nothing is read back.
        let rc = unsafe { mallctl(key.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), (&mut v as *mut isize).cast(), std::mem::size_of::<isize>()) };
        if rc == 0 { Ok(()) } else { Err(rc) }
    }

    /// `arenas.narenas`, an `unsigned`.
    fn narenas() -> u32 {
        let mut v: u32 = 0;
        let mut len = std::mem::size_of::<u32>();
        // SAFETY: the key is NUL-terminated, `v` is a writable `u32` of `len` bytes, and no value is written (null, 0).
        let rc = unsafe { mallctl(c"arenas.narenas".as_ptr(), (&mut v as *mut u32).cast(), &mut len, std::ptr::null_mut(), 0) };
        if rc == 0 { v } else { 0 }
    }

    /// The default decay of new arenas for `key`, if the control exists.
    pub fn default_decay(key: &str) -> Option<i64> {
        read_signed(&format!("arenas.{key}"))
    }

    /// Set decay `key` for the defaults of new arenas and for every arena that exists. `arena.<i>.<key>` does not accept the
    /// all-arenas index (it indexes past the arena table), so each index below `arenas.narenas` is written; one the allocator has
    /// not created yet refuses (`EFAULT`) and picks up the new default when it is created.
    pub fn set_decay(key: &str, ms: i64) -> Result<(), i32> {
        write_signed(&format!("arenas.{key}"), ms)?;
        for i in 0..narenas() {
            crate::discard::harmless(write_signed(&format!("arena.{i}.{key}"), ms)); // keep: an arena not created yet refuses and takes the default
        }
        Ok(())
    }

    /// The allocator's allocated and resident bytes, `None` when no jemalloc statistics are available.
    pub fn alloc() -> Option<super::Alloc> {
        if crate::memstat::active_allocator() == crate::memstat::Allocator::System {
            return None;
        }
        advance();
        Some(super::Alloc { allocated: read("stats.allocated")?, resident: read("stats.resident")? })
    }

    /// The active allocator and jemalloc statistics, or `jemalloc: "n/a"` when the system allocator is active.
    pub fn detail() -> serde_json::Value {
        if crate::memstat::active_allocator() == crate::memstat::Allocator::System {
            return serde_json::json!({"active": "system", "jemalloc": "n/a"});
        }
        advance();
        let mut m = serde_json::Map::new();
        for k in ["allocated", "active", "metadata", "resident", "mapped", "retained"] {
            m.insert(k.into(), read(&format!("stats.{k}")).map_or(serde_json::Value::Null, Into::into));
        }
        for k in crate::defaults::list("daemon.malloc_decay_keys") {
            m.insert(k.into(), default_decay(k).map_or(serde_json::Value::Null, Into::into));
        }
        serde_json::json!({"active": crate::memstat::active_allocator().as_str(), "jemalloc": serde_json::Value::Object(m)})
    }
}

#[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(target_os = "linux", target_env = "gnu"))))]
/// The jemalloc statistics and decay controls (stubs where the build has no jemalloc).
pub mod je {
    /// The default decay of new arenas for `key`; `None` without jemalloc.
    pub fn default_decay(_: &str) -> Option<i64> {
        None
    }
    /// Set decay `key`; refused without jemalloc.
    pub fn set_decay(_: &str, _: i64) -> Result<(), i32> {
        Err(-1)
    }
    /// The allocator's allocated and resident bytes, `None` when no jemalloc statistics are available.
    pub fn alloc() -> Option<super::Alloc> {
        None
    }
    /// The active allocator and jemalloc statistics, or `jemalloc: "n/a"` when the system allocator is active.
    pub fn detail() -> serde_json::Value {
        serde_json::Value::Null
    }
}

/// The active allocator and jemalloc statistics, or `jemalloc: "n/a"` when the system allocator is active.
pub fn allocator_stats() -> serde_json::Value {
    je::detail()
}

/// What a request in progress has noted for its per-request log line.
#[derive(Default)]
pub struct Note {
    /// The checks that ran in the request.
    pub checks: Vec<String>,
    /// Per check call: its name, the most it grew the heap and the bytes it allocated (`diagnostics.check_mem`).
    pub check_mem: Vec<(String, u64, u64)>,
    /// The transcript path the request noted.
    pub transcript: Option<String>,
}

thread_local! {
    /// Whether the per-request log is on for the request in progress on this thread.
    pub static ON: Cell<bool> = const { Cell::new(false) };
    /// What the request in progress on this thread has noted so far.
    pub static NOTE: RefCell<Note> = RefCell::new(Note::default());
}

/// A check of the request in progress on this thread allocated `alloc` bytes and grew the heap by at most `peak`.
pub fn note_check_mem(id: &str, peak: u64, alloc: u64) {
    if ON.with(Cell::get) {
        NOTE.with(|n| {
            let mut n = n.borrow_mut();
            if n.check_mem.len() < crate::defaults::num("diagnostics.mem_log_checks_cap") as usize {
                n.check_mem.push((id.to_string(), peak, alloc));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_stable() {
        assert_eq!(Allocator::Jemalloc.as_str(), "jemalloc");
        assert_eq!(Allocator::System.as_str(), "system");
    }

    /// T-1212: a request's start ends the burst detector's window but not the report's, so `heap_peak_kb` is the peak since the previous
    /// report whatever was served in between, and one spike is one burst. (No allocator counts here: the test sets the counters.)
    #[test]
    fn a_spike_is_counted_once_and_stays_in_the_peak_until_it_is_reported() {
        crate::defaults::init().unwrap();
        let spike = crate::defaults::num("mem_gate.burst_bytes") + 1;
        reset_peak();
        let before = bursts();
        PEAK.store(spike, Relaxed);
        for _ in 0..3 {
            start_request_peak();
        }
        assert_eq!(bursts(), before + 1);
        assert_eq!(heap().peak, spike);
        reset_peak();
        assert_eq!(heap().peak, heap().live, "the next report starts over");
    }
}
