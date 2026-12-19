//! Bounded daemon-exit provenance: one row per daemon exit (kind, detail, uptime, footprint), kept in a small file that survives
//! log rotation. Limits, field names, the kind allowlist and texts live in the plugin defaults (`health.exit_*`).
use crate::{atomic, defaults, health, paths};
use serde_json::{Map, Value};
use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
static RECORDED: AtomicBool = AtomicBool::new(false);
/// The first drain's (kind, detail): later drains of the same process do not replace the cause.
static NOTED: Mutex<Option<(String, String)>> = Mutex::new(None);

fn field(name: &str) -> &'static str {
    defaults::raw("health.exit_fields").str_field(name)
}

fn file(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(defaults::text("health.exit_ring_file"))
}

/// Mark the moment this daemon started; uptime at exit is measured from here.
pub fn mark_start() {
    START.get_or_init(Instant::now);
}

/// A kind outside the configured allowlist is stored as `health.exit_kind_other`, so the kind cardinality stays bounded.
pub fn kind(name: &str) -> &'static str {
    let allowed = defaults::list("health.exit_kinds");
    allowed.iter().find(|k| **k == name).copied().unwrap_or_else(|| defaults::text("health.exit_kind_other"))
}

/// Remember why the drain began (first call wins); the exit that follows records it.
pub fn note(kind_name: &str, detail: &str) {
    let mut n = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    if n.is_none() {
        *n = Some((kind(kind_name).to_string(), detail.to_string()));
    }
}

/// Record the exit once per process: the noted drain cause, or `clean` when the loop ended without one.
pub fn record_exit() {
    if RECORDED.swap(true, Ordering::SeqCst) {
        return;
    }
    let noted = NOTED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let (k, d) = noted.unwrap_or_else(|| (kind("clean").to_string(), defaults::text("health.exit_detail_clean").to_string()));
    append_in(&paths::dir(), &k, &d, START.get().map_or(0, |s| s.elapsed().as_secs()), crate::limits::rss_kb(), std::process::id());
}

/// At the next start: the previous daemon left without recording an exit (SIGKILL, out of memory, a crash). Uptime and pid are unknown.
pub fn record_unclean() {
    append_in(&paths::dir(), "unclean", defaults::text("health.exit_detail_unclean"), 0, 0, 0);
}

// A rename publishes a complete snapshot. Distinguish a missing ring from an I/O
// failure so a transient read error cannot replace good history with one row.
fn snapshot(dir: &std::path::Path) -> std::io::Result<Vec<u8>> {
    let cap = defaults::num("health.exit_ring_bytes");
    let f = match std::fs::File::open(file(dir)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    f.take(cap.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Vec<Value> {
    if bytes.len() as u64 > defaults::num("health.exit_ring_bytes") {
        return Vec::new();
    }
    serde_json::from_slice(bytes).unwrap_or_default()
}

fn rows(dir: &std::path::Path) -> Vec<Value> {
    snapshot(dir).map(|bytes| decode(&bytes)).unwrap_or_default()
}

/// Take the ring's exclusive flock, bounded by `health.exit_lock_wait_ms`. On a timeout or an unopenable lock file the caller skips its
/// record (fail open: an exit must never hang behind a stuck holder) and the cause is logged under `health.exit_ring_lock_kind`.
fn lock_ring(dir: &std::path::Path, wait: Duration) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let kind = defaults::text("health.exit_ring_lock_kind");
    let f = match std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(paths::lock_for(&file(dir))) {
        Ok(f) => f,
        Err(e) => {
            crate::discard::note(kind, &e.to_string());
            return None;
        }
    };
    let until = Instant::now() + wait;
    loop {
        // SAFETY: `f` is an open file owned by this scope, so its descriptor is valid; `flock` takes only the descriptor and a flag.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Some(f);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::WouldBlock || Instant::now() >= until {
            crate::discard::note(kind, &e.to_string());
            return None;
        }
        std::thread::sleep(defaults::millis("health.exit_lock_poll_ms").min(until.saturating_duration_since(Instant::now())));
    }
}

/// Append one row and trim the ring to its row and byte bounds (oldest rows first).
pub fn append_in(dir: &std::path::Path, kind_name: &str, detail: &str, uptime_s: u64, rss_kb: u64, pid: u32) {
    let max = defaults::num("health.exit_detail_max") as usize;
    let detail: String = detail.chars().take(max).collect();
    let mut row = Map::new();
    row.insert(field("timestamp").into(), Value::from(health::now_ms()));
    row.insert(field("pid").into(), Value::from(pid));
    row.insert(field("uptime").into(), Value::from(uptime_s));
    row.insert(field("rss").into(), Value::from(rss_kb));
    row.insert(field("kind").into(), Value::from(kind(kind_name)));
    row.insert(field("detail").into(), Value::from(detail));
    let started = Instant::now();
    let result = publish(dir, Value::Object(row), |tmp, bytes| atomic::stage(tmp, bytes, atomic::Style::default()));
    let bytes = match &result {
        Ok(None) => return, // Lock contention was already reported.
        Ok(Some(bytes)) => *bytes,
        Err(_) => 0,
    };
    crate::web::io::path_op(&file(dir), bytes, result.is_ok(), true, Some(started.elapsed().as_micros() as u64));
    crate::discard::logged(defaults::text("health.exit_ring_write_kind"), result);
}

fn encode(mut ring: Vec<Value>, row: &Value) -> std::io::Result<Vec<u8>> {
    ring.push(row.clone());
    let keep = defaults::num("health.exit_ring_rows") as usize;
    if ring.len() > keep {
        ring.drain(..ring.len() - keep);
    }
    let cap = defaults::num("health.exit_ring_bytes") as usize;
    let mut bytes = serde_json::to_vec(&ring)?;
    while bytes.len() > cap && !ring.is_empty() {
        ring.remove(0);
        bytes = serde_json::to_vec(&ring)?;
    }
    Ok(bytes)
}

// Never hold the flock across sync_all. Older engines also publish by rename
// under this same lock, so compare the snapshot while locked before replacing.
// Losing a race costs another sync, but never overwrites the winning append.
fn publish(dir: &std::path::Path, row: Value, mut stage: impl FnMut(&std::path::Path, &[u8]) -> std::io::Result<()>) -> std::io::Result<Option<u64>> {
    enum Attempt {
        Published,
        Retry(Vec<u8>),
        Busy,
    }
    let path = file(dir);
    let style = atomic::Style::default();
    let mut wait = defaults::millis("health.exit_lock_wait_ms");
    let mut prior = snapshot(dir)?;
    // Stop after one ring's worth of conflicts even if the lock is always free.
    for _ in 0..=defaults::num("health.exit_ring_rows") {
        let bytes = encode(decode(&prior), &row)?;
        let tmp = atomic::tmp_path(&path, style);
        let attempt = (|| -> std::io::Result<Attempt> {
            stage(&tmp, &bytes)?;
            let start = Instant::now();
            let Some(_guard) = lock_ring(dir, wait) else { return Ok(Attempt::Busy) };
            wait = wait.saturating_sub(start.elapsed());
            let current = snapshot(dir)?;
            if current != prior {
                return Ok(Attempt::Retry(current));
            }
            atomic::replace(&tmp, &path, style)?;
            Ok(Attempt::Published)
        })();
        if !matches!(attempt, Ok(Attempt::Published)) {
            crate::discard::harmless(std::fs::remove_file(tmp)); // An unpublished candidate, possibly never created.
        }
        match attempt? {
            Attempt::Published => return Ok(Some(bytes.len() as u64)),
            Attempt::Busy => return Ok(None),
            Attempt::Retry(current) => prior = current,
        }
    }
    crate::discard::note(defaults::text("health.exit_ring_lock_kind"), &std::io::ErrorKind::WouldBlock.to_string());
    Ok(None)
}

/// Counts per kind over the retained ring, the last N rows (`health.exit_status_rows`), oldest first.
pub fn add_summary(summary: &mut Value) {
    add_summary_in(&paths::dir(), summary);
}

fn add_summary_in(dir: &std::path::Path, summary: &mut Value) {
    let ring = rows(dir);
    let mut counts = Map::new();
    for row in &ring {
        if let Some(k) = row.get(field("kind")).and_then(Value::as_str) {
            let n = counts.get(k).and_then(Value::as_u64).unwrap_or(0);
            counts.insert(k.into(), Value::from(n.saturating_add(1)));
        }
    }
    let n = defaults::num("health.exit_status_rows") as usize;
    let last: Vec<Value> = ring.iter().skip(ring.len().saturating_sub(n)).cloned().collect();
    summary[field("counts")] = Value::Object(counts);
    summary[field("last")] = Value::Array(last);
}

#[cfg(any(test, feature = "test-hooks"))]
/// Test hook: forget what was recorded.
pub fn reset_for_test() {
    RECORDED.store(false, Ordering::SeqCst);
    *NOTED.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests;
