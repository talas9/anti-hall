//! Per-session agent digests for the transcript scan. Each refresh reads from the last complete line
//! through a fixed buffer. File replacement or a gap beyond the digest horizon costs one cold build.
//! Oversize offsets and the coverage mark tell the scanner when it needs a fresh walk.
//! One request refreshes each session at a time, subject to a process-wide cold-build limit.
//! The store retires idle or least recently used sessions and saves restart snapshots.

use super::agent_state::AgentState;
use super::persist;
use super::reader::{LineReader, ReadCfg};
use crate::defaults;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Which part of a window a reader keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    /// `readTail`: the first piece after `size - w` is dropped, so a line starting exactly at the window start is dropped too.
    DropFirst,
    /// A line that starts exactly at the window start is kept.
    Exact,
}

impl Cut {
    /// Is a line starting at `off` inside the window that starts at `start`?
    pub fn keeps(self, off: u64, start: u64) -> bool {
        match self {
            Cut::DropFirst => start == 0 || off > start,
            Cut::Exact => off >= start,
        }
    }
}

/// Why a question could not be answered from the store. Every caller already has a defer path for "unsure".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsure {
    /// Another request was refreshing this session, or a cold build was running, for longer than `transcript.wait_ms`.
    Busy,
    /// The transcript is missing or empty.
    Missing,
    /// The file could not be read.
    Io(std::io::ErrorKind),
    /// The window starts before what the store still holds (evicted by a budget or older than the horizon), or covers a
    /// skipped oversize line.
    Partial {
        /// The earliest window start the store can answer.
        covered_from: u64,
    },
}

impl Unsure {
    /// A short stable word for logs and counters.
    pub fn code(&self) -> &'static str {
        match self {
            Unsure::Busy => defaults::text("transcript.unsure_busy"),
            Unsure::Missing => defaults::text("transcript.unsure_missing"),
            Unsure::Io(_) => defaults::text("transcript.unsure_io"),
            Unsure::Partial { .. } => defaults::text("transcript.unsure_partial"),
        }
    }
}

impl std::fmt::Display for Unsure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&defaults::render("transcript.msg_unsure", &[("why", &self.code())]))
    }
}

impl std::error::Error for Unsure {}

/// Every limit of the store, read from `defaults/transcript.toml`.
#[derive(Debug, Clone)]
pub struct Cfg {
    // Capture before the first getter. A reload during the reads or a wait for
    // single flight must leave the old charges eligible for the next recount.
    generation: u64,
    /// The reader's sizes.
    pub read: ReadCfg,
    /// Bytes all sessions may hold.
    pub global_budget: usize,
    /// How long a request waits for a refresh or a cold-build permit.
    pub wait: Duration,
    /// Cold builds that may run at once.
    pub permits: usize,
    /// Minimum charge for one agent digest.
    pub fact_fixed: usize,
    /// Most oversize line offsets remembered.
    pub oversize_kept: usize,
    /// Leading bytes fingerprinted.
    pub fingerprint: usize,
    /// Bytes fingerprinted just before the offset.
    pub tail_probe: usize,
    /// Most sessions held.
    pub max_sessions: usize,
    /// Idle time after which a session is dropped.
    pub idle_ttl_ms: u64,
    /// Largest snapshot written.
    pub snapshot_max: usize,
    /// Age after which a snapshot is removed.
    pub snapshot_ttl_ms: u64,
    /// Most snapshot files kept.
    pub snapshot_max_files: usize,
    /// How far behind the end of the file the agent-scan digests are kept.
    pub agent_horizon: u64,
    /// Bytes of agent-scan digests one session may hold.
    pub agent_budget: usize,
    /// Most open (unanswered) calls remembered for matching results.
    pub agent_open_max: usize,
    /// Most answered calls remembered for matching a further result.
    pub agent_answered_max: usize,
}

impl Cfg {
    /// The shipped limits.
    pub fn from_defaults() -> Cfg {
        use defaults::num;
        Cfg {
            generation: defaults::generation(),
            read: ReadCfg::from_defaults(),
            global_budget: num("transcript.global_budget_bytes") as usize,
            wait: defaults::millis("transcript.wait_ms"),
            permits: num("transcript.cold_build_permits") as usize,
            fact_fixed: num("transcript.fact_fixed_bytes") as usize,
            oversize_kept: num("transcript.oversize_kept") as usize,
            fingerprint: num("transcript.fingerprint_bytes") as usize,
            tail_probe: num("transcript.tail_probe_bytes") as usize,
            max_sessions: num("transcript.max_indexes") as usize,
            idle_ttl_ms: num("transcript.idle_ttl_ms"),
            snapshot_max: num("transcript.snapshot_max_bytes") as usize,
            snapshot_ttl_ms: num("transcript.snapshot_ttl_ms"),
            snapshot_max_files: num("transcript.snapshot_max_files") as usize,
            agent_horizon: num("transcript.agent_horizon_bytes"),
            agent_budget: num("transcript.agent_budget_bytes") as usize,
            agent_open_max: num("transcript.agent_open_calls_max") as usize,
            agent_answered_max: num("transcript.agent_answered_calls_max") as usize,
        }
    }
}

/// Counters of the store (process-wide, monotonic except the read-buffer maximum).
#[derive(Default)]
pub struct Stats {
    cold_builds: AtomicU64,
    cold_bytes: AtomicU64,
    refresh_bytes: AtomicU64,
    appended_bytes: AtomicU64,
    partial: AtomicU64,
    waits: AtomicU64,
    wait_timeouts: AtomicU64,
    oversize_lines: AtomicU64,
    evictions: AtomicU64,
    rebuilds: AtomicU64,
    snapshot_loads: AtomicU64,
    snapshot_misses: AtomicU64,
    snapshot_writes: AtomicU64,
    snapshot_skipped: AtomicU64,
    read_buf_max: AtomicU64,
}

/// A reading of [`Stats`] plus the live sizes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Sessions built from the file (a first touch with no usable snapshot, or a rebuild).
    pub cold_builds: u64,
    /// Bytes the cold builds read.
    pub cold_bytes: u64,
    /// Bytes the incremental refreshes parsed.
    pub refresh_bytes: u64,
    /// Bytes the files grew by between incremental refreshes.
    pub appended_bytes: u64,
    /// Questions answered unsure because the window was not covered.
    pub partial: u64,
    /// Requests that found a refresh in flight.
    pub waits: u64,
    /// Of those, the ones that gave up.
    pub wait_timeouts: u64,
    /// Lines skipped for being over the cap.
    pub oversize_lines: u64,
    /// Sessions evicted by a budget, the session cap or the idle TTL.
    pub evictions: u64,
    /// Rebuilds because the file was truncated, rotated or rewritten.
    pub rebuilds: u64,
    /// Snapshots loaded.
    pub snapshot_loads: u64,
    /// Snapshots found but not usable.
    pub snapshot_misses: u64,
    /// Snapshots written.
    pub snapshot_writes: u64,
    /// Snapshots not written because they were over the cap.
    pub snapshot_skipped: u64,
    /// The largest memory any reader held at once (buffer plus longest line kept).
    pub read_buf_max_bytes: u64,
    /// Bytes held by all sessions now.
    pub bytes: u64,
    /// Sessions held now.
    pub sessions: u64,
}

impl StatsSnapshot {
    /// The monotonic counters as (metric name, value), for the daemon's telemetry.
    pub fn counters(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("transcript_store_cold_builds", self.cold_builds),
            ("transcript_store_cold_bytes", self.cold_bytes),
            ("transcript_store_refresh_bytes", self.refresh_bytes),
            ("transcript_store_appended_bytes", self.appended_bytes),
            ("transcript_store_partial", self.partial),
            ("transcript_store_waits", self.waits),
            ("transcript_store_wait_timeouts", self.wait_timeouts),
            ("transcript_store_oversize_lines", self.oversize_lines),
            ("transcript_store_evictions", self.evictions),
            ("transcript_store_rebuilds", self.rebuilds),
            ("transcript_store_snapshot_loads", self.snapshot_loads),
            ("transcript_store_snapshot_misses", self.snapshot_misses),
            ("transcript_store_snapshot_writes", self.snapshot_writes),
            ("transcript_store_snapshot_skipped", self.snapshot_skipped),
        ]
    }

    /// The live readings as (metric name, value).
    pub fn gauges(&self) -> Vec<(&'static str, f64)> {
        vec![
            ("transcript_store_bytes", self.bytes as f64),
            ("transcript_store_sessions", self.sessions as f64),
            ("transcript_read_buf_max_bytes", self.read_buf_max_bytes as f64),
        ]
    }
}

/// Why a session was rebuilt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    Unchanged,
    Append,
    Cold,
    Rebuild,
    /// More was appended than the digest horizon holds.
    Gap,
}

/// The digests of one transcript.
#[derive(Debug, Default)]
pub(super) struct Session {
    pub(super) built: bool,
    pub(super) id: Option<(u64, u64)>,
    /// Offset just after the last complete line folded in.
    pub(super) offset: u64,
    /// The file size at the last refresh.
    pub(super) seen_size: u64,
    pub(super) head: Option<(usize, u64)>,
    pub(super) tail: Option<(u64, u64)>,
    pub(super) oversize: VecDeque<u64>,
    /// The agent-scan digests (their own horizon, budget and coverage mark).
    pub(super) agent: AgentState,
    /// Settings used to charge the retained digests. Never serialized.
    pub(super) charged_generation: Option<u64>,
    /// What the snapshot file holds for this session, when this process wrote it or adopted it: a retire whose session still
    /// has this key writes nothing (an evicted session that was reloaded and not appended to rewrote the same bytes each time).
    pub(super) persisted: Option<[u64; 6]>,
}

impl Session {
    // Reprice before any append or eviction subtracts a new charge from an old total.
    // A restored snapshot has no in-memory accounting and takes this path too.
    fn reprice(&mut self, cfg: &Cfg) {
        let generation = cfg.generation;
        if self.charged_generation != Some(generation) {
            self.agent.recount(cfg.fact_fixed);
            self.trim(cfg, self.seen_size);
            self.charged_generation = Some(generation);
        }
    }

    /// What the snapshot of this session depends on: where it stands in the file and the stamps the snapshot is validated by.
    pub(super) fn persist_key(&self) -> [u64; 6] {
        [self.offset, self.seen_size, self.agent.covered_from, self.id.map_or(0, |(d, i)| d ^ i.rotate_left(17)), persist::config_stamp(), self.agent.stamp]
    }

    pub(super) fn bytes(&self) -> usize {
        self.agent.resident_bytes() + self.oversize.capacity() * size_of::<u64>()
    }

    fn clear(&mut self) {
        *self = Session::default();
    }

    fn trim(&mut self, cfg: &Cfg, size: u64) {
        let limit = size.saturating_sub(cfg.agent_horizon);
        while self.oversize.front().is_some_and(|o| *o < limit) {
            self.oversize.pop_front();
        }
        while self.oversize.len() > cfg.oversize_kept.max(1) {
            if let Some(o) = self.oversize.pop_front() {
                self.agent.covered_from = self.agent.covered_from.max(o + 1);
            }
        }
        self.agent.trim(size, cfg.agent_horizon, cfg.agent_budget, cfg.agent_open_max, cfg.agent_answered_max, cfg.fact_fixed);
    }

    fn ingest(&mut self, cfg: &Cfg, off: u64, raw: &[u8], pending: bool) {
        if off >= self.agent.covered_from {
            self.agent.ingest(raw, off, pending, cfg.fact_fixed);
        }
    }
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// A counting semaphore with a timed acquire: the cold-build permits.
struct Permits {
    free: Mutex<Option<usize>>,
    cv: Condvar,
}

struct Permit<'a>(&'a Permits);

impl Permits {
    fn acquire(&self, n: usize, deadline: Instant) -> Option<Permit<'_>> {
        let mut free = lock(&self.free);
        if free.is_none() {
            *free = Some(n.max(1));
        }
        loop {
            if let Some(f) = free.as_mut()
                && *f > 0
            {
                *f -= 1;
                return Some(Permit(self));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            free = self.cv.wait_timeout(free, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Some(f) = lock(&self.0.free).as_mut() {
            *f += 1;
        }
        self.0.cv.notify_one();
    }
}

struct Slot {
    busy: Mutex<bool>,
    cv: Condvar,
    data: Mutex<Session>,
    bytes: AtomicU64,
    last_used_ms: AtomicU64,
    /// Set (under the `busy` lock) when the slot leaves the map. A retired slot never starts another refresh and its
    /// bytes are never counted again, so the map holds at most one slot per path and the total cannot leak.
    retired: AtomicBool,
}

impl Slot {
    /// Take the slot out of service when it is idle (nobody refreshes it). False when a request is in flight.
    fn claim(&self) -> bool {
        let busy = lock(&self.busy);
        if *busy {
            return false;
        }
        self.retired.store(true, SeqCst);
        true
    }

    /// Take the slot out of service even when a request is in flight (the session ended); that request gives its bytes back.
    fn force_retire(&self) {
        let _busy = lock(&self.busy);
        self.retired.store(true, SeqCst);
    }
}

struct BusyGuard<'a>(&'a Slot);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        *lock(&self.0.busy) = false;
        self.0.cv.notify_one();
    }
}

/// What a query is answered from: the digests of one session, after a refresh.
pub struct View<'a> {
    s: &'a Session,
    stats: &'a Stats,
}

impl View<'_> {
    /// The file size at the refresh.
    pub fn size(&self) -> u64 {
        self.s.seen_size
    }

    /// The earliest window start the digests can answer.
    pub fn covered_from(&self) -> u64 {
        self.s.agent.covered_from
    }

    /// Where the window of the last `w` bytes starts.
    pub fn window_start(&self, w: u64) -> u64 {
        self.s.seen_size.saturating_sub(w)
    }

    /// True when the digests cannot answer for this window: it starts before `covered_from`, or covers a skipped line.
    pub fn unsure_in(&self, w: u64, cut: Cut) -> bool {
        let start = self.window_start(w);
        start < self.s.agent.covered_from || self.s.oversize.iter().any(|o| cut.keeps(*o, start))
    }

    /// Ok when the window can be answered; otherwise [`Unsure::Partial`] (counted in `transcript_store_partial`).
    pub fn check(&self, w: u64, cut: Cut) -> Result<(), Unsure> {
        if self.unsure_in(w, cut) {
            self.stats.partial.fetch_add(1, Relaxed);
            return Err(Unsure::Partial { covered_from: self.s.agent.covered_from });
        }
        Ok(())
    }

    /// Bytes this session holds.
    pub fn bytes(&self) -> usize {
        self.s.bytes()
    }

    /// The agent-scan digests.
    pub fn agent_digests(&self) -> &AgentState {
        &self.s.agent
    }

    /// Offsets of the lines skipped as over the line cap (those still remembered).
    pub fn oversize(&self) -> Vec<u64> {
        self.s.oversize.iter().copied().collect()
    }

    /// Device and inode of the file the digests were read from.
    pub fn file_id(&self) -> Option<(u64, u64)> {
        self.s.id
    }
}

/// The registry of session stores.
pub struct Store {
    slots: Mutex<HashMap<PathBuf, Arc<Slot>>>,
    permits: Permits,
    stats: Stats,
    total_bytes: AtomicU64,
    cfg: Option<Cfg>,
    snap_dir: Option<PathBuf>,
    published: Mutex<StatsSnapshot>,
}

impl Default for Store {
    fn default() -> Self {
        Store::new()
    }
}

impl Store {
    /// A store with the shipped limits (re-read at every request, so a config reload takes effect).
    pub fn new() -> Store {
        Store {
            slots: Mutex::new(HashMap::new()),
            permits: Permits { free: Mutex::new(None), cv: Condvar::new() },
            stats: Stats::default(),
            total_bytes: AtomicU64::new(0),
            cfg: None,
            snap_dir: None,
            published: Mutex::new(StatsSnapshot::default()),
        }
    }

    /// A store with explicit limits and snapshot directory (tests).
    pub fn with_cfg(cfg: Cfg, snap_dir: Option<PathBuf>) -> Store {
        Store { cfg: Some(cfg), snap_dir, ..Store::new() }
    }

    fn cfg(&self) -> Cfg {
        self.cfg.clone().unwrap_or_else(Cfg::from_defaults)
    }

    fn snap_dir(&self) -> PathBuf {
        self.snap_dir.clone().unwrap_or_else(|| crate::paths::dir().join(defaults::text("transcript.snapshot_dir")))
    }

    /// The counters and live sizes now.
    pub fn stats(&self) -> StatsSnapshot {
        let s = &self.stats;
        StatsSnapshot {
            cold_builds: s.cold_builds.load(Relaxed),
            cold_bytes: s.cold_bytes.load(Relaxed),
            refresh_bytes: s.refresh_bytes.load(Relaxed),
            appended_bytes: s.appended_bytes.load(Relaxed),
            partial: s.partial.load(Relaxed),
            waits: s.waits.load(Relaxed),
            wait_timeouts: s.wait_timeouts.load(Relaxed),
            oversize_lines: s.oversize_lines.load(Relaxed),
            evictions: s.evictions.load(Relaxed),
            rebuilds: s.rebuilds.load(Relaxed),
            snapshot_loads: s.snapshot_loads.load(Relaxed),
            snapshot_misses: s.snapshot_misses.load(Relaxed),
            snapshot_writes: s.snapshot_writes.load(Relaxed),
            snapshot_skipped: s.snapshot_skipped.load(Relaxed),
            read_buf_max_bytes: s.read_buf_max.load(Relaxed),
            bytes: self.total_bytes.load(Relaxed),
            sessions: lock(&self.slots).len() as u64,
        }
    }

    /// Add what the counters gained since the last call to `m`, and set the gauges (the daemon calls this as each check finishes).
    pub fn publish(&self, m: &mut crate::metrics::Metrics) {
        let now = self.stats();
        let mut last = lock(&self.published);
        for ((name, v), (_, was)) in now.counters().into_iter().zip(last.counters()) {
            if v > was {
                m.add(name, &[], v - was);
            }
        }
        for (name, v) in now.gauges() {
            m.set(name, v);
        }
        *last = now;
    }

    /// Shrink to `target` bytes by evicting the least recently used sessions (the memory registry's soft limit).
    pub fn shrink(&self, target: usize) {
        let cfg = self.cfg();
        while self.bytes() > target {
            match self.take_victim(None) {
                Some((k, s)) => self.retire(&k, &s, &cfg),
                None => break,
            }
        }
    }

    /// Remove the least recently used session nobody is refreshing from the map (never `keep`). None when there is none.
    fn take_victim(&self, keep: Option<&Path>) -> Option<(PathBuf, Arc<Slot>)> {
        let mut map = lock(&self.slots);
        let mut order: Vec<(&PathBuf, u64)> = map.iter().filter(|(k, _)| Some(k.as_path()) != keep).map(|(k, s)| (k, s.last_used_ms.load(Relaxed))).collect();
        order.sort_by_key(|(_, t)| *t);
        let key = order.into_iter().find(|(k, _)| map.get(*k).is_some_and(|s| s.claim())).map(|(k, _)| k.clone())?;
        map.remove(&key).map(|s| (key, s))
    }

    /// Bytes all sessions hold now.
    pub fn bytes(&self) -> usize {
        self.total_bytes.load(Relaxed) as usize
    }

    /// Refresh the session of `path` (creating it on first use), then run `f` on its digests.
    pub fn with<R>(&self, path: &Path, now_ms: u64, f: impl FnOnce(&View) -> R) -> Result<R, Unsure> {
        let cfg = self.cfg();
        let deadline = Instant::now() + cfg.wait;
        let slot = loop {
            let slot = self.slot(path, now_ms, &cfg);
            let mut busy = lock(&slot.busy);
            if *busy {
                self.stats.waits.fetch_add(1, Relaxed);
            }
            while *busy {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    self.stats.wait_timeouts.fetch_add(1, Relaxed);
                    return Err(Unsure::Busy);
                }
                busy = slot.cv.wait_timeout(busy, left).unwrap_or_else(|e| e.into_inner()).0;
            }
            if slot.retired.load(SeqCst) {
                // left the map while this request waited: the map's slot (or a new one) is the one to use. BusyGuard wakes one
                // waiter; pass the wakeup on so every other waiter on this dead slot moves to the map's slot too.
                slot.cv.notify_all();
                continue;
            }
            *busy = true;
            drop(busy);
            break slot;
        };
        let _flight = BusyGuard(&slot);
        let mut sess = lock(&slot.data);
        let refreshed = self.refresh(&mut sess, path, &cfg, deadline);
        let now_bytes = sess.bytes() as u64;
        let before = slot.bytes.swap(now_bytes, SeqCst);
        self.adjust_total(before, now_bytes);
        if slot.retired.load(SeqCst) {
            // the session ended during this refresh: its bytes are no longer anyone's
            self.adjust_total(slot.bytes.swap(0, SeqCst), 0);
        }
        refreshed?;
        let out = f(&View { s: &sess, stats: &self.stats });
        drop(sess);
        self.enforce_global(&cfg, path);
        Ok(out)
    }

    fn adjust_total(&self, before: u64, after: u64) {
        if after >= before {
            self.total_bytes.fetch_add(after - before, Relaxed);
        } else {
            self.total_bytes.try_update(Relaxed, Relaxed, |t| Some(t.saturating_sub(before - after))).ok();
        }
    }

    fn slot(&self, path: &Path, now_ms: u64, cfg: &Cfg) -> Arc<Slot> {
        let mut retired: Vec<(PathBuf, Arc<Slot>)> = Vec::new();
        let slot = {
            let mut map = lock(&self.slots);
            let idle: Vec<PathBuf> = map
                .iter()
                .filter(|(_, s)| now_ms.saturating_sub(s.last_used_ms.load(Relaxed)) > cfg.idle_ttl_ms)
                .filter(|(_, s)| s.claim())
                .map(|(k, _)| k.clone())
                .collect();
            for k in idle {
                if let Some(s) = map.remove(&k) {
                    retired.push((k, s));
                }
            }
            if !map.contains_key(path) && map.len() >= cfg.max_sessions.max(1) {
                let mut order: Vec<(PathBuf, u64)> = map.iter().map(|(k, s)| (k.clone(), s.last_used_ms.load(Relaxed))).collect();
                order.sort_by_key(|(_, t)| *t);
                if let Some(k) = order.into_iter().map(|(k, _)| k).find(|k| map.get(k).is_some_and(|s| s.claim()))
                    && let Some(s) = map.remove(&k)
                {
                    retired.push((k, s));
                }
            }
            map.entry(path.to_path_buf())
                .or_insert_with(|| {
                    Arc::new(Slot {
                        busy: Mutex::new(false),
                        cv: Condvar::new(),
                        data: Mutex::new(Session::default()),
                        bytes: AtomicU64::new(0),
                        last_used_ms: AtomicU64::new(now_ms),
                        retired: AtomicBool::new(false),
                    })
                })
                .clone()
        };
        slot.last_used_ms.store(now_ms, Relaxed);
        for (k, s) in retired {
            self.retire(&k, &s, cfg);
        }
        slot
    }

    /// A session leaves the map: its bytes are released and, when it is idle, its digests are written for the next start.
    fn retire(&self, path: &Path, slot: &Slot, cfg: &Cfg) {
        self.stats.evictions.fetch_add(1, Relaxed);
        self.adjust_total(slot.bytes.swap(0, Relaxed), 0);
        if let Ok(mut sess) = slot.data.try_lock() {
            self.write_snapshot(path, &mut sess, cfg);
        }
    }

    fn enforce_global(&self, cfg: &Cfg, keep: &Path) {
        while self.total_bytes.load(Relaxed) as usize > cfg.global_budget {
            match self.take_victim(Some(keep)) {
                Some((k, s)) => self.retire(&k, &s, cfg),
                None => break,
            }
        }
    }

    /// Drop the session of `path` (the session ended).
    pub fn drop_session(&self, path: &Path) {
        let cfg = self.cfg();
        let gone = lock(&self.slots).remove(path);
        if let Some(s) = gone {
            s.force_retire();
            self.adjust_total(s.bytes.swap(0, SeqCst), 0);
            let _ = cfg;
        }
    }

    /// Write every idle session's digests to the snapshot directory (the idle sweep and shutdown call this).
    pub fn persist_all(&self) -> usize {
        let cfg = self.cfg();
        let slots: Vec<(PathBuf, Arc<Slot>)> = lock(&self.slots).iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut n = 0;
        for (k, s) in slots {
            if let Ok(mut sess) = s.data.try_lock()
                && self.write_snapshot(&k, &mut sess, &cfg)
            {
                n += 1;
            }
        }
        persist::sweep(&self.snap_dir(), cfg.snapshot_ttl_ms, cfg.snapshot_max_files);
        n
    }

    fn write_snapshot(&self, path: &Path, sess: &mut Session, cfg: &Cfg) -> bool {
        if !sess.built {
            return false;
        }
        // the file already holds this very state (the session was loaded from it or written once, and nothing was appended since): the
        // write would only rename the same bytes over it, ~0.2 ms of file work on every eviction of an idle session on the hook path
        let key = sess.persist_key();
        if sess.persisted == Some(key) {
            return false;
        }
        match persist::write(&self.snap_dir(), path, sess, cfg.snapshot_max) {
            persist::Wrote::Yes => {
                sess.persisted = Some(key);
                self.stats.snapshot_writes.fetch_add(1, Relaxed);
                true
            }
            persist::Wrote::TooBig => {
                self.stats.snapshot_skipped.fetch_add(1, Relaxed);
                false
            }
            persist::Wrote::Failed => false,
        }
    }

    // ---- the refresh ----------------------------------------------------------------------------------------

    fn refresh(&self, s: &mut Session, path: &Path, cfg: &Cfg, deadline: Instant) -> Result<(), Unsure> {
        let file = match crate::fsgate::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                s.clear();
                return Err(Unsure::Missing);
            }
            Err(e) => return Err(Unsure::Io(e.kind())),
        };
        let meta = file.metadata().map_err(|e| Unsure::Io(e.kind()))?;
        let size = meta.len();
        if size == 0 {
            s.clear();
            return Err(Unsure::Missing);
        }
        let mut plan = self.plan(s, &file, &meta, cfg).map_err(|e| Unsure::Io(e.kind()))?;
        if plan == Plan::Cold && self.try_snapshot(s, path, &file, &meta, cfg) {
            plan = if size == s.offset { Plan::Unchanged } else { Plan::Append };
        }
        if matches!(plan, Plan::Unchanged | Plan::Append) {
            s.reprice(cfg);
        }
        match plan {
            Plan::Unchanged => {
                s.seen_size = size;
                Ok(())
            }
            Plan::Append => self.append(s, &file, &meta, cfg),
            Plan::Cold | Plan::Rebuild | Plan::Gap => {
                let Some(_permit) = self.permits.acquire(cfg.permits, deadline) else {
                    self.stats.wait_timeouts.fetch_add(1, Relaxed);
                    return Err(Unsure::Busy);
                };
                self.stats.cold_builds.fetch_add(1, Relaxed);
                self.build(s, &file, &meta, cfg)
            }
        }
    }

    fn plan(&self, s: &mut Session, file: &File, meta: &std::fs::Metadata, cfg: &Cfg) -> std::io::Result<Plan> {
        if !s.built {
            return Ok(Plan::Cold);
        }
        let size = meta.len();
        let changed = s.id.is_some_and(|i| i != (meta.dev(), meta.ino()))
            || size < s.offset
            || s.agent.stamp != super::agent_state::config_stamp()
            || !prefix_intact(s, file)?;
        if changed {
            self.stats.rebuilds.fetch_add(1, Relaxed);
            return Ok(Plan::Rebuild);
        }
        if size - s.offset > cfg.agent_horizon {
            return Ok(Plan::Gap);
        }
        Ok(if size == s.seen_size { Plan::Unchanged } else { Plan::Append })
    }

    /// Adopt the snapshot of this transcript when every stamp still matches.
    fn try_snapshot(&self, s: &mut Session, path: &Path, file: &File, meta: &std::fs::Metadata, cfg: &Cfg) -> bool {
        let snap = match persist::read(&self.snap_dir(), path, cfg.snapshot_max) {
            Ok(snap) => snap,
            Err(persist::Miss::Absent) => return false,
            Err(persist::Miss::Unusable) => {
                // there is a snapshot and it is corrupt, over the cap or of another format or configuration
                self.stats.snapshot_misses.fetch_add(1, Relaxed);
                return false;
            }
        };
        let fits = |snap: &persist::Snap| snap.id == (meta.dev(), meta.ino()) && snap.offset <= meta.len() && meta.len() - snap.offset <= cfg.agent_horizon;
        if !fits(&snap) || snap.agent.stamp != super::agent_state::config_stamp() {
            self.stats.snapshot_misses.fetch_add(1, Relaxed);
            return false;
        }
        let mut cand = snap.into_session();
        let ok = prefix_intact(&cand, file).unwrap_or(false);
        if !ok {
            self.stats.snapshot_misses.fetch_add(1, Relaxed);
            return false;
        }
        cand.persisted = Some(cand.persist_key());
        *s = cand;
        self.stats.snapshot_loads.fetch_add(1, Relaxed);
        true
    }

    fn build(&self, s: &mut Session, file: &File, meta: &std::fs::Metadata, cfg: &Cfg) -> Result<(), Unsure> {
        let size = meta.len();
        s.clear();
        let io = |e: std::io::Error| Unsure::Io(e.kind());
        let start = size.saturating_sub(cfg.agent_horizon);
        let mut from = start;
        if start > 0 {
            // a window starting inside a line drops the rest of that line, as readTail does; a window that starts at a line start keeps it
            let mut prev = 0u8;
            file.read_exact_at(std::slice::from_mut(&mut prev), start - 1).map_err(io)?;
            if prev != b'\n' {
                let mut r = LineReader::new(file, cfg.read, start, size);
                match r.next_line().map_err(io)? {
                    Some(l) if l.terminated => from = l.off + l.len,
                    _ => from = size,
                }
                self.stats.read_buf_max.fetch_max(r.peak_bytes() as u64, Relaxed);
                self.stats.cold_bytes.fetch_add(from - start, Relaxed);
            }
        }
        s.agent = AgentState::starting_at(start);
        s.charged_generation = Some(cfg.generation);
        s.offset = from;
        s.id = Some((meta.dev(), meta.ino()));
        s.built = true;
        let read = self.fold(s, file, cfg, from, size)?;
        self.stats.cold_bytes.fetch_add(read, Relaxed);
        s.seen_size = size;
        finish(s, file, cfg).map_err(io)?;
        s.trim(cfg, size);
        Ok(())
    }

    fn append(&self, s: &mut Session, file: &File, meta: &std::fs::Metadata, cfg: &Cfg) -> Result<(), Unsure> {
        let size = meta.len();
        let grew = size.saturating_sub(s.seen_size);
        let from = s.offset;
        let read = self.fold(s, file, cfg, from, size)?;
        self.stats.refresh_bytes.fetch_add(read, Relaxed);
        self.stats.appended_bytes.fetch_add(grew, Relaxed);
        s.seen_size = size;
        finish(s, file, cfg).map_err(|e| Unsure::Io(e.kind()))?;
        s.trim(cfg, size);
        Ok(())
    }

    /// Read `[from, size)` line by line and fold the complete lines into the digests; the unterminated last line becomes the
    /// pending overlay. Returns the bytes consumed.
    fn fold(&self, s: &mut Session, file: &File, cfg: &Cfg, from: u64, size: u64) -> Result<u64, Unsure> {
        let io = |e: std::io::Error| Unsure::Io(e.kind());
        let mut r = LineReader::new(file, cfg.read, from, size);
        s.agent.clear_pending(false);
        let mut consumed = 0u64;
        while let Some(line) = r.next_line().map_err(io)? {
            if !line.terminated {
                let over = line.oversize || line.len as usize > cfg.read.max_line;
                s.agent.clear_pending(over);
                if !over {
                    s.ingest(cfg, line.off, r.bytes(), true);
                }
                break;
            }
            consumed += line.len;
            s.offset = line.off + line.len;
            if line.oversize {
                self.stats.oversize_lines.fetch_add(1, Relaxed);
                s.oversize.push_back(line.off);
                if s.oversize.len() > cfg.oversize_kept {
                    s.trim(cfg, size);
                }
                continue;
            }
            s.ingest(cfg, line.off, r.bytes(), false);
            if s.agent.bytes() > cfg.agent_budget {
                s.trim(cfg, size);
            }
            #[cfg(test)]
            tests::probe(self, s);
        }
        self.stats.read_buf_max.fetch_max(r.peak_bytes() as u64, Relaxed);
        Ok(consumed)
    }
}

/// True when the file still begins, and continues at the offset, the way it did when the session read it.
fn prefix_intact(s: &Session, file: &File) -> std::io::Result<bool> {
    if let Some((len, h)) = s.head {
        let mut b = vec![0u8; len];
        if file.read_exact_at(&mut b, 0).is_err() || fnv(&b) != h {
            return Ok(false);
        }
    }
    if let Some((len, h)) = s.tail {
        let mut b = vec![0u8; len as usize];
        if s.offset < len || file.read_exact_at(&mut b, s.offset - len).is_err() || fnv(&b) != h {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Record the change detectors for the state just reached.
fn finish(s: &mut Session, file: &File, cfg: &Cfg) -> std::io::Result<()> {
    let want = (cfg.fingerprint as u64).min(s.seen_size) as usize;
    if s.head.is_none_or(|(len, _)| len < want) {
        let mut b = vec![0u8; want];
        file.read_exact_at(&mut b, 0)?;
        s.head = Some((want, fnv(&b)));
    }
    let len = (cfg.tail_probe as u64).min(s.offset);
    s.tail = if len == 0 {
        None
    } else {
        let mut b = vec![0u8; len as usize];
        file.read_exact_at(&mut b, s.offset - len)?;
        Some((len, fnv(&b)))
    };
    Ok(())
}

static GLOBAL: OnceLock<Store> = OnceLock::new();

/// The process-wide store the daemon's checks ask.
pub fn global() -> &'static Store {
    GLOBAL.get_or_init(Store::new)
}

struct MemOwner;

impl crate::mem::Owner for MemOwner {
    // A memory poll never creates the store: until a check asks it a question there is nothing to count or shrink.
    fn bytes(&self) -> usize {
        global_if_started().map_or(0, Store::bytes)
    }
    fn shrink(&self, target: usize) {
        if let Some(st) = global_if_started() {
            st.shrink(target);
        }
    }
    fn recycle(&self) {
        if let Some(st) = global_if_started() {
            st.shrink(0);
        }
    }
}

/// Register the global store as the `transcript_store` memory holder (the daemon calls it at start).
pub fn register_mem() -> crate::mem::Budget {
    static ANCHOR: OnceLock<Arc<MemOwner>> = OnceLock::new();
    let owner = ANCHOR.get_or_init(|| Arc::new(MemOwner)).clone();
    let weak: std::sync::Weak<MemOwner> = Arc::downgrade(&owner);
    crate::mem::global().register(
        crate::mem::Spec::new("transcript_store", "mem.transcript_store_soft_bytes", "mem.transcript_store_hard_bytes", "mem.transcript_store_low_water_pct"),
        weak,
    )
}

/// The global store when something has asked it a question already (the daemon publishes its counters only then).
pub fn global_if_started() -> Option<&'static Store> {
    GLOBAL.get()
}

#[cfg(test)]
mod tests {
    //! Hooks into the middle of a refresh: the probe runs on the refreshing thread after each folded line, so a test can
    //! observe the session while it is being built and end the session while its refresh is running.
    use super::*;
    use std::cell::RefCell;

    type Probe = Box<dyn FnMut(&Store, &Session)>;
    thread_local! { static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) }; }

    pub(super) fn probe(st: &Store, s: &Session) {
        PROBE.with(|p| {
            if let Some(f) = p.borrow_mut().as_mut() {
                f(st, s);
            }
        });
    }

    fn line(i: usize, pad: usize) -> String {
        format!("{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"prompt-{i:05} {}\"}}}}\n", "x".repeat(pad))
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Dir {
            let d = crate::testtmp::path(format!("ah-store-{tag}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn cfg_with_budget(budget: usize) -> Cfg {
        let mut c = Cfg::from_defaults();
        c.wait = Duration::from_millis(500);
        c.agent_budget = budget;
        c
    }

    #[test]
    fn reloading_charges_recounts_live_digests_before_eviction() {
        use super::super::agent_state::ALine;
        let mut cfg = cfg_with_budget(16384);
        let mut s = Session::default();
        s.agent.lines.push_back(ALine::new(0));
        s.agent.lines.push_back(ALine::new(1));
        let spare = (s.agent.lines.capacity() - 2) * size_of::<ALine>();
        for charge in [256, 1024, 512] {
            cfg.fact_fixed = charge;
            cfg.generation += 1;
            s.reprice(&cfg);
            assert_eq!(s.bytes(), 2 * charge + spare);
        }
        cfg.agent_budget = 512;
        cfg.generation += 1;
        s.reprice(&cfg);
        assert_eq!(s.agent.bytes(), 512);
        assert_eq!(s.agent.covered_from, 1);
    }

    fn install_test_ingest() {
        // The real ingest callback lives in ah-tasks. Supply one digest per line for this
        // lower-layer probe. Integration tests exercise the installed callback.
        super::super::agent_state::install_ingest(|a, raw, off, _, fixed| {
            let mut line = super::super::agent_state::ALine::new(off);
            line.sid = Some(String::from_utf8_lossy(raw).into_owned());
            a.kept_bytes += line.bytes(fixed);
            a.lines.push_back(line);
        });
    }

    /// The peak the session reaches while one big append is folded must stay within the budget: the per-line trim, not
    /// only the final trim, keeps it there.
    #[test]
    fn a_big_append_never_exceeds_the_session_budget_at_any_point() {
        install_test_ingest();
        let d = Dir::new("peak");
        let f = d.0.join("s.jsonl");
        std::fs::write(&f, line(0, 100)).unwrap();
        let st = Store::with_cfg(cfg_with_budget(16 * 1024), None);
        st.with(&f, 0, |_| ()).unwrap();
        let more: String = (1..=200).map(|i| line(i, 500)).collect();
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&f).unwrap(), more.as_bytes()).unwrap();
        let peak = Arc::new(AtomicU64::new(0));
        let p2 = peak.clone();
        PROBE.with(|p| {
            *p.borrow_mut() = Some(Box::new(move |_, s| {
                p2.fetch_max(s.agent.bytes() as u64, Relaxed);
            }))
        });
        st.with(&f, 1, |_| ()).unwrap();
        PROBE.with(|p| *p.borrow_mut() = None);
        let peak = peak.load(Relaxed);
        assert!(peak > 0, "the probe never ran");
        assert!(peak <= 16 * 1024, "the session reached {peak} bytes during the append, over its 16384 budget");
    }

    /// The session ends while its refresh is running (not while `f` runs): the refresh's bytes must not be counted.
    #[test]
    fn ending_a_session_in_the_middle_of_its_refresh_leaves_no_bytes() {
        install_test_ingest();
        let d = Dir::new("drop");
        let f = d.0.join("s.jsonl");
        std::fs::write(&f, (0..30).map(|i| line(i, 400)).collect::<String>()).unwrap();
        let st = Store::with_cfg(cfg_with_budget(1 << 20), None);
        let (f2, once) = (f.clone(), std::cell::Cell::new(false));
        PROBE.with(|p| {
            *p.borrow_mut() = Some(Box::new(move |st, session| {
                if !once.replace(true) {
                    assert!(session.bytes() > 0, "the retired refresh must have retained digests");
                    st.drop_session(&f2);
                }
            }))
        });
        st.with(&f, 0, |_| ()).unwrap();
        PROBE.with(|p| *p.borrow_mut() = None);
        let s = st.stats();
        assert_eq!((s.sessions, s.bytes), (0, 0), "{s:?}");
    }

    /// A snapshot is rewritten only when the session changed since it was loaded or written: an unchanged one writes nothing, a
    /// session that grew is written again.
    #[test]
    fn the_snapshot_skip_rewrites_a_changed_session() {
        let d = Dir::new("persist-skip");
        let f = d.0.join("s.jsonl");
        std::fs::write(&f, (0..5).map(|i| line(i, 50)).collect::<String>()).unwrap();
        let snaps = d.0.join("snaps");
        let st = Store::with_cfg(cfg_with_budget(1 << 20), Some(snaps));
        st.with(&f, 0, |_| ()).unwrap();
        assert_eq!(st.persist_all(), 1, "the first write");
        assert_eq!(st.persist_all(), 0, "nothing changed: no rewrite");
        assert_eq!(st.stats().snapshot_writes, 1);
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&f).unwrap(), line(9, 50).as_bytes()).unwrap();
        st.with(&f, 1, |_| ()).unwrap();
        assert_eq!(st.persist_all(), 1, "the session grew: written again");
        assert_eq!(st.stats().snapshot_writes, 2);
    }
}
