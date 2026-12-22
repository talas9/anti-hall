//! The I/O and connection registry (plan v3 section 8): what the engine reads and writes, and who calls it, as fixed tables of
//! relaxed atomics. No lock, no allocation and no log line per call.
//!
//! * per store (`io.stores`: `id|needle` rows, matched against a file path; a store without a file, such as the database, is named
//!   directly): `reads, writes, bytes_in, bytes_out, errors, last_ms`, and a 16-bucket log2 latency histogram for the operations that
//!   are timed (the atomic file write). Database errors also retain a count and last timestamp per stable code;
//! * per client (a hook session, `io.max_clients` rows, least-recently-used replacement): `calls, timeouts, fail_open, cold_starts,
//!   last_ms` and the same histogram. A cold start is the first call the daemon sees from a client row (a new client, or one that
//!   was evicted and came back).
//!
//! The counters sit at the existing chokepoints (the connection handler, the atomic write, the database layer, the config read, the
//! transcript scan counter); no call site changes. Budget (`io.toml`): memory at most `io.mem_hard_kb`, per-op cost at most
//! `io.op_ns_hard` (measured by `CTL io bench=1`); above a hard limit the registry switches itself off for this daemon run.
use crate::defaults;
use crate::error::{DbError, DbKind};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// How a served call ended, as far as its client is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Served {
    /// Answered in time.
    Ok,
    /// Answered after the client's deadline.
    Timeout,
    /// The engine could not decide (busy or internal error): the client fails open.
    FailOpen,
}

/// The served-call latency histogram: `web.io_buckets` power-of-two buckets, the last taking everything slower.
struct Hist(Vec<AtomicU64>);

impl Default for Hist {
    fn default() -> Self {
        Hist((0..defaults::num("web.io_buckets")).map(|_| AtomicU64::new(0)).collect())
    }
}

impl Hist {
    fn add(&self, us: u64) {
        let b = ((u64::BITS - 1 - us.max(1).leading_zeros()) as usize).min(self.0.len() - 1);
        self.0[b].fetch_add(1, Relaxed);
    }
    fn counts(&self) -> Vec<u64> {
        self.0.iter().map(|c| c.load(Relaxed)).collect()
    }
}

/// The percentile as a bucket bound in microseconds, and whether it fell in the last (overflow) bucket. A histogram has no exact
/// percentile: an ordinary bucket `b` holds `2^b ..< 2^(b+1)` and its UPPER bound is returned (the real value is at most that); the
/// overflow bucket takes everything slower, so it has no upper bound and its LOWER bound is returned (the real value is at least that).
fn quantile_us(counts: &[u64], pct: u64) -> (u64, bool) {
    let total: u64 = counts.iter().sum();
    let want = ((total * pct) as f64 / 100.0).ceil().max(1.0) as u64;
    let mut seen = 0;
    for (b, n) in counts.iter().enumerate() {
        seen += n;
        if total > 0 && seen >= want {
            return if b + 1 == counts.len() { (1u64 << b, true) } else { (1u64 << (b + 1), false) };
        }
    }
    (0, false)
}

#[derive(Default)]
struct ErrorCount {
    count: AtomicU64,
    last_ms: AtomicU64,
}

impl ErrorCount {
    fn record(&self) {
        self.last_ms.fetch_max(crate::health::now_ms(), Relaxed);
        self.count.fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    fn count(&self) -> u64 {
        self.count.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// SQLite returns nonzero result codes on failure. Zero denotes a free slot.
/// A slot is claimed once and never recycled, so a snapshot cannot mislabel counts.
#[derive(Default)]
struct SqliteRow {
    code: AtomicI32,
    reads: ErrorCount,
    writer_jobs: ErrorCount,
}

#[derive(Default)]
struct StoreRow {
    reads: AtomicU64,
    writes: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    errors: AtomicU64,
    last_ms: AtomicU64,
    hist: Hist,
}

#[derive(Default)]
struct ClientRow {
    key: AtomicU64,
    calls: AtomicU64,
    timeouts: AtomicU64,
    fail_open: AtomicU64,
    cold_starts: AtomicU64,
    last_ms: AtomicU64,
    hist: Hist,
}

type DbErrors = [ErrorCount; DbKind::all().len()];

struct Reg {
    db_errors: DbErrors,
    sqlite: Vec<SqliteRow>,
    sqlite_overflow: ErrorCount,
    uncoded_writer: ErrorCount,
    ids: Vec<&'static str>,
    needles: Vec<(usize, &'static str)>,
    stores: Vec<StoreRow>,
    clients: Vec<ClientRow>,
    names: Mutex<Vec<String>>,
    mem_bytes: usize,
}

static REG: OnceLock<Option<Reg>> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(true);

fn reg() -> Option<&'static Reg> {
    if !ON.load(Relaxed) || !defaults::has("io.enabled") || defaults::num("io.enabled") == 0 {
        return None;
    }
    REG.get_or_init(build).as_ref()
}

fn build() -> Option<Reg> {
    let (mut ids, mut needles) = (Vec::new(), Vec::new());
    for row in defaults::list("io.stores") {
        let (id, needle) = row.split_once('|').unwrap_or((row, ""));
        if ids.len() < (defaults::num("io.max_stores") as usize).saturating_sub(1) && !ids.contains(&id) {
            ids.push(id);
        }
        if !needle.is_empty()
            && let Some(i) = ids.iter().position(|x| *x == id)
        {
            needles.push((i, needle));
        }
    }
    ids.push(defaults::text("io.other_id"));
    let nclients = defaults::num("io.max_clients") as usize;
    let codes = if defaults::has("io.max_sqlite_codes") { defaults::num("io.max_sqlite_codes") as usize } else { 0 };
    let mem_bytes = std::mem::size_of::<DbErrors>()
        + std::mem::size_of::<[ErrorCount; 2]>()
        + codes * std::mem::size_of::<SqliteRow>()
        + ids.len() * std::mem::size_of::<StoreRow>()
        + nclients * (std::mem::size_of::<ClientRow>() + defaults::num("io.client_name_max") as usize);
    if mem_bytes as u64 > defaults::num("io.mem_hard_kb") * 1024 {
        crate::health::log_event("io", "disabled", &defaults::render("io.msg_mem_hard", &[("bytes", &mem_bytes)]));
        return None;
    }
    Some(Reg {
        db_errors: DbErrors::default(),
        sqlite: (0..codes).map(|_| SqliteRow::default()).collect(),
        sqlite_overflow: ErrorCount::default(),
        uncoded_writer: ErrorCount::default(),
        stores: ids.iter().map(|_| StoreRow::default()).collect(),
        clients: (0..nclients).map(|_| ClientRow::default()).collect(),
        names: Mutex::new(vec![String::new(); nclients]),
        ids,
        needles,
        mem_bytes,
    })
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3)).max(1)
}

impl Reg {
    fn sqlite_error(&self, code: i32, writer: bool) {
        for row in &self.sqlite {
            if !row.code.compare_exchange(0, code, Relaxed, Relaxed).is_err_and(|taken| taken != code) {
                if writer { &row.writer_jobs } else { &row.reads }.record();
                return;
            }
        }
        self.sqlite_overflow.record();
    }

    fn by_id(&self, id: &str) -> usize {
        self.ids.iter().position(|x| *x == id).unwrap_or(self.ids.len() - 1)
    }
    fn by_path(&self, path: &str) -> usize {
        self.needles.iter().find(|(_, n)| path.contains(n)).map_or(self.ids.len() - 1, |(i, _)| *i)
    }
    fn store(&self, i: usize, bytes: u64, ok: bool, write: bool, us: Option<u64>) {
        let s = &self.stores[i];
        if write {
            s.writes.fetch_add(1, Relaxed);
            s.bytes_out.fetch_add(bytes, Relaxed);
        } else {
            s.reads.fetch_add(1, Relaxed);
            s.bytes_in.fetch_add(bytes, Relaxed);
        }
        s.errors.fetch_add(u64::from(!ok), Relaxed);
        s.last_ms.store(crate::health::now_ms(), Relaxed);
        if let Some(us) = us {
            s.hist.add(us);
        }
    }
}

/// An operation on the store named `id` (an `io.stores` id; an unknown one counts as `other`).
pub fn store_op(id: &str, bytes: u64, ok: bool, write: bool) {
    if let Some(r) = reg() {
        r.store(r.by_id(id), bytes, ok, write, None);
    }
}

/// A hot.db operation. Only a failure updates the per-kind timestamps, so subsequent
/// successes cannot hide when the problem occurred. Async submission measures enqueue only.
pub fn hot_db_op(error: Option<&DbError>, write: bool) {
    let Some(r) = reg() else { return };
    let i = r.by_id(defaults::text("io.id_hot_db"));
    // As in log_commit, refusing an operation at a store cap is a normal response.
    r.store(i, 0, matches!(error, None | Some(DbError::Rejected(_))), write, None);
    if let Some(error) = error {
        if let Some(row) = r.db_errors.get(error.kind() as usize) {
            row.record();
        }
        if !write && let Some(code) = error.sqlite_code() {
            r.sqlite_error(code, false);
        }
    }
}

/// Record the actual writer result once per failed job, including asynchronous
/// submissions and writes whose callers have already timed out. This is a
/// separate dimension from request errors, never another request or write.
pub fn hot_db_writer_error(error: &DbError) {
    let Some(r) = reg() else { return };
    if let Some(code) = error.sqlite_code() {
        r.sqlite_error(code, true);
    } else if !matches!(error, DbError::Rejected(_)) {
        r.uncoded_writer.record();
    }
}

/// An operation on a file, classified by its path (an unmatched path counts as `other`); `us` is its time when it was measured.
pub fn path_op(path: &Path, bytes: u64, ok: bool, write: bool, us: Option<u64>) {
    if let Some(r) = reg() {
        r.store(r.by_path(&path.to_string_lossy()), bytes, ok, write, us);
    }
}

/// The transcript scan counter: `bytes` read by a check.
pub fn transcript_read(bytes: u64) {
    store_op(defaults::text("io.id_transcripts"), bytes, true, false);
}

/// One call served for `client` (a session id; `None` when the call named none).
pub fn client(client: Option<&str>, how: Served, proc_us: u64) {
    let Some(r) = reg() else { return };
    let key = fnv(client.filter(|c| !c.is_empty()).unwrap_or(defaults::text("io.unknown_client")));
    let now = crate::health::now_ms();
    let slot = match r.clients.iter().position(|c| c.key.load(Relaxed) == key) {
        Some(i) => i,
        None => {
            // claim the least recently used row (an empty row has last_ms 0)
            let i = r.clients.iter().enumerate().min_by_key(|(_, c)| c.last_ms.load(Relaxed)).map_or(0, |(i, _)| i);
            let c = &r.clients[i];
            c.key.store(key, Relaxed);
            for a in [&c.calls, &c.timeouts, &c.fail_open] {
                a.store(0, Relaxed);
            }
            c.cold_starts.fetch_add(1, Relaxed);
            c.hist.0.iter().for_each(|h| h.store(0, Relaxed));
            let max = defaults::num("io.client_name_max") as usize;
            if let Ok(mut n) = r.names.lock() {
                n[i] = client.unwrap_or(defaults::text("io.unknown_client")).chars().take(max).collect();
            }
            i
        }
    };
    let c = &r.clients[slot];
    c.calls.fetch_add(1, Relaxed);
    match how {
        Served::Ok => {}
        Served::Timeout => {
            c.timeouts.fetch_add(1, Relaxed);
        }
        Served::FailOpen => {
            c.fail_open.fetch_add(1, Relaxed);
        }
    }
    c.last_ms.store(now, Relaxed);
    c.hist.add(proc_us);
}

/// Time `io.bench_ops` counter updates on a scratch row and switch the registry off when the cost per op passes the hard limit.
fn bench() -> Value {
    let (soft, hard) = (defaults::num("io.op_ns_soft"), defaults::num("io.op_ns_hard"));
    let (n, row) = (defaults::num("io.bench_ops").max(1), StoreRow::default());
    let t = Instant::now();
    for i in 0..n {
        row.reads.fetch_add(1, Relaxed);
        row.bytes_in.fetch_add(std::hint::black_box(i), Relaxed);
        row.last_ms.store(i, Relaxed);
    }
    let ns = t.elapsed().as_nanos() as u64 / n;
    let over_hard = ns > hard;
    if over_hard {
        ON.store(false, Relaxed);
        crate::health::log_event("io", "disabled", &defaults::render("io.msg_op_hard", &[("ns", &ns), ("hard", &hard)]));
    }
    json!({"ops": n, "ns_per_op": ns, "soft": soft, "hard": hard, "over_soft": ns > soft, "disabled": over_hard})
}

/// `CTL io [store=<id>] [client=<name>] [bench=1]`.
pub fn snapshot(args: &str) -> Value {
    let want = |k: &str| args.split_whitespace().find_map(|a| a.strip_prefix(k).map(str::to_string));
    let bench = want("bench=").is_some_and(|b| b != "0").then(bench);
    let Some(r) = reg() else { return json!({"enabled": false, "bench": bench}) };
    let hot = r.by_id(defaults::text("io.id_hot_db"));
    let stores: Vec<Value> = r.stores.iter().enumerate().filter(|(i, _)| want("store=").is_none_or(|w| r.ids[*i] == w)).map(|(i, s)| {
        let h = s.hist.counts();
        let mut store = json!({"id": r.ids[i], "reads": s.reads.load(Relaxed), "writes": s.writes.load(Relaxed), "bytes_in": s.bytes_in.load(Relaxed), "bytes_out": s.bytes_out.load(Relaxed),
            "errors": s.errors.load(Relaxed), "last_ms": s.last_ms.load(Relaxed), "p50_us": quantile_us(&h, 50).0, "p50_over": quantile_us(&h, 50).1, "p95_us": quantile_us(&h, 95).0, "p95_over": quantile_us(&h, 95).1});
        if i == hot && let Some(fields) = store.as_object_mut() {
            let kinds = DbKind::all().into_iter().zip(&r.db_errors).filter_map(|(kind, entry)| {
                let count = entry.count();
                (count != 0 && !matches!(kind, DbKind::Rejected)).then(|| json!({"kind": kind.code(), "count": count, "last_ms": entry.last_ms.load(Relaxed)}))
            }).collect();
            fields.insert("errors_by_kind".into(), Value::Array(kinds));
            fields.insert("refusals".into(), json!(r.db_errors.get(DbKind::Rejected as usize).map(ErrorCount::count)));
            let codes = r.sqlite.iter().filter_map(|row| {
                let reads = row.reads.count();
                let writer_jobs = row.writer_jobs.count();
                (reads + writer_jobs != 0).then(|| json!({"code": row.code.load(Relaxed), "reads": reads, "writer_jobs": writer_jobs,
                    "last_ms": row.reads.last_ms.load(Relaxed).max(row.writer_jobs.last_ms.load(Relaxed))}))
            }).collect();
            fields.insert("sqlite_errors".into(), Value::Array(codes));
            fields.insert("uncoded_writer_errors".into(), json!({"count": r.uncoded_writer.count(), "last_ms": r.uncoded_writer.last_ms.load(Relaxed)}));
            fields.insert("sqlite_overflow".into(), json!(r.sqlite_overflow.count()));
        }
        store
    }).collect();
    let names = r.names.lock().map(|n| n.clone()).unwrap_or_default();
    let clients: Vec<Value> = r.clients.iter().enumerate().filter(|(i, c)| c.key.load(Relaxed) != 0 && want("client=").is_none_or(|w| names[*i] == w)).map(|(i, c)| {
        let h = c.hist.counts();
        json!({"id": names[i], "calls": c.calls.load(Relaxed), "timeouts": c.timeouts.load(Relaxed), "fail_open": c.fail_open.load(Relaxed),
            "cold_starts": c.cold_starts.load(Relaxed), "last_ms": c.last_ms.load(Relaxed), "p50_us": quantile_us(&h, 50).0, "p50_over": quantile_us(&h, 50).1, "p95_us": quantile_us(&h, 95).0, "p95_over": quantile_us(&h, 95).1, "hist": h})
    }).collect();
    json!({"enabled": true, "at_ms": crate::health::now_ms(), "mem_bytes": r.mem_bytes, "budget": {"mem_soft_kb": defaults::num("io.mem_soft_kb"), "mem_hard_kb": defaults::num("io.mem_hard_kb"),
        "op_ns_soft": defaults::num("io.op_ns_soft"), "op_ns_hard": defaults::num("io.op_ns_hard")}, "bench": bench, "stores": stores, "clients": clients})
}

#[cfg(test)]
#[test]
#[allow(clippy::panic)] // Missing registry slots are a fixture failure.
fn sqlite_overflow_preserves_existing_codes() {
    let Some(mut r) = build() else { panic!("registry disabled") };
    r.sqlite.truncate(1);
    r.sqlite_error(rusqlite::ffi::SQLITE_BUSY, true);
    r.sqlite_error(rusqlite::ffi::SQLITE_FULL, true);
    r.sqlite_error(rusqlite::ffi::SQLITE_BUSY, false);
    assert_eq!(r.sqlite_overflow.count(), 1);
    let Some(row) = r.sqlite.first() else { panic!("no slot") };
    assert_eq!(row.code.load(Relaxed), rusqlite::ffi::SQLITE_BUSY);
    assert_eq!((row.reads.count(), row.writer_jobs.count()), (1, 1));
}
