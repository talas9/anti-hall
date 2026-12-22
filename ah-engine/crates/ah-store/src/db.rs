//! The embedded SQLite pair (D19, D21, D23, D73): `hot.db` for frequent small writes, `archive.db` for history.
//!
//! One writer thread owns the hot.db write connection. Requests hand it a [`Op`] over a bounded queue and, when they
//! need an acknowledgement, wait for the reply, which is sent only after the transaction holding the write has
//! committed (D23). Whatever is queued while a commit runs goes into the next transaction, so concurrent writers share
//! one sync (group commit). Each write runs inside its own savepoint, so a refused write never undoes its neighbours.
//!
//! Reads use a second connection (WAL lets them run while the writer commits). archive.db is opened on first use.
//! After a commit the writer also updates the in-memory layer ([`Mem`]: active key-value items and pub/sub, D20, D22),
//! so memory always follows the commit order and never holds anything SQLite does not.
//! Every SQLite setting (journal mode, synchronous level, fullfsync, cache, mmap, timeouts) comes from
//! `defaults/storage.toml`; the schema lives in `sql.rs` and is migrated by version on open.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// - a panicked or timed-out helper yields no output; the caller treats that as no answer
// A failure that must be seen goes through `crate::discard` instead.

use crate::defaults;
use crate::error::DbError;
use crate::error::StoreError;
use crate::mem::{Admit, Budget, Owner, Spec};
use crate::sql;
use crate::storage::ImpactEvent;
use crate::tier::{Bus, Tiered};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

impl Op {
    /// The operation's kind for the slow-commit log line: a word, never the write's content.
    pub fn kind(&self) -> &'static str {
        match self {
            Op::Impact(_) => "impact",
            Op::Block(_) => "block",
            Op::Barrier => "barrier",
            Op::Sched(_) => "sched",
            Op::Metrics { .. } => "metrics",
            Op::Telemetry(_) => "telemetry",
            Op::Rt(_) => "rt",
            Op::Proj { .. } => "proj",
        }
    }
}

thread_local! {
    /// The database (by address) whose [`ReadScope`] is open on this thread; none outside one.
    static READ_SCOPE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Returned by [`Db::read_scope`]; dropping it ends the scope.
#[must_use]
pub struct ReadScope {
    id: Option<usize>,
}

impl Drop for ReadScope {
    fn drop(&mut self) {
        if self.id.is_some() {
            READ_SCOPE.with(|s| s.set(None));
        }
    }
}

/// One write the writer thread applies.
#[derive(Debug, Clone)]
pub enum Op {
    /// Record an impact event and count it in its total (D52).
    Impact(ImpactEvent),
    /// Record one guard block and drop the ones older than `telemetry.block_keep_days`.
    Block(crate::storage::BlockRow),
    /// No change: answered once everything queued before it has committed (read-your-writes for a following read).
    Barrier,
    /// A scheduler write (D33): saves a schedule, opens or closes a run record. Answers the new run's id for a start.
    Sched(SchedOp),
    /// Replace the metrics snapshot (D51).
    Metrics {
        /// When it was taken.
        ts_ms: u64,
        /// The exported counters and histograms.
        body: String,
    },
    /// A telemetry write (D78): a flush of counters and events, or a prune.
    Telemetry(crate::telemetry::persist::TelOp),
    /// A realtime-state write (lane B1): the entity rows and change records of one namespace.
    Rt(RtOp),
    /// A project-partition write (D21 pending mailbox and key-value state). A non-empty `write_id` makes it idempotent:
    /// a repeat with the same id returns the first result and changes nothing (D24).
    Proj {
        /// The project key (derived by the daemon from the request's cwd).
        project: String,
        /// Idempotency key, or empty.
        write_id: String,
        /// What to do.
        verb: ProjVerb,
    },
}

/// One persisted realtime entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtRow {
    /// Entity key (a workspace id).
    pub key: String,
    /// The entity as JSON text.
    pub body: String,
    /// Signature of the source state it was derived from.
    pub src_sig: String,
    /// When its sources were last read.
    pub observed_ms: i64,
}

/// One persisted realtime change record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtEdgeRow {
    /// Entity key.
    pub key: String,
    /// What changed.
    pub kind: String,
    /// The value before.
    pub from: String,
    /// The value after.
    pub to: String,
    /// Snapshot generation that produced it.
    pub generation: i64,
    /// When it was found.
    pub at_ms: i64,
    /// Found by the start-up diff, i.e. it happened while the engine was down.
    pub while_down: bool,
}

/// A realtime-state write: one namespace's snapshot and the changes that led to it, in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtOp {
    /// Namespace (the feature).
    pub ns: String,
    /// The complete set of entities: rows of the namespace not listed here are removed.
    pub rows: Vec<RtRow>,
    /// New change records to append.
    pub edges: Vec<RtEdgeRow>,
    /// Keep at most this many change records for the namespace.
    pub edge_cap: i64,
}

/// A scheduler write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedOp {
    /// Save a job's schedule.
    Save {
        /// Job name.
        job: String,
        /// When it runs next (ms since the epoch).
        next_ms: u64,
        /// Failed runs since the last success.
        failures: u32,
        /// No run before this time (ms since the epoch; 0: none).
        cooldown_until_ms: u64,
    },
    /// A run starts.
    Start {
        /// Job name.
        job: String,
        /// When it was due.
        due_ms: u64,
        /// When it started.
        started_ms: u64,
        /// 1 for the first try, 2 for the first retry, ...
        attempt: u32,
    },
    /// A run ends.
    End {
        /// The run id `Start` answered.
        id: i64,
        /// When it ended.
        ended_ms: u64,
        /// ok, failed, timeout, ...
        status: String,
        /// What it reported.
        detail: String,
    },
    /// A finished run, recorded in one go.
    Record {
        /// Job name.
        job: String,
        /// When it was due.
        due_ms: u64,
        /// When it started.
        started_ms: u64,
        /// When it ended.
        ended_ms: u64,
        /// How it ended.
        status: String,
        /// Which try.
        attempt: u32,
        /// What it reported.
        detail: String,
    },
    /// Close the runs a killed daemon left open, with this status.
    Interrupted {
        /// When they are closed.
        now_ms: u64,
        /// The status they get.
        status: String,
        /// The status they still have.
        running: String,
    },
}

/// A state-changing project operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjVerb {
    /// Append a message to the project's mailbox.
    Put(String),
    /// Consume the oldest pending message (it is marked consumed, never deleted, D26).
    Take,
    /// Set a key, optionally expiring at a time (ms since the epoch).
    Set {
        /// The key.
        key: String,
        /// The value.
        value: String,
        /// When the value stops being active, if ever.
        expires_ms: Option<u64>,
    },
}

/// The in-memory layer: active key-value items (budgeted, D25) and the pub/sub channels (D20).
pub struct Mem {
    /// Active key-value items, keyed by (project, key).
    pub kv: Mutex<Tiered<(String, String), String>>,
    budget: Mutex<Option<Budget>>,
    /// Pub/sub channels; a committed mailbox put or key set is announced on `project:<hash>`.
    pub bus: Bus,
    /// Bumped by every write that touches `kv`, so a read that raced a write does not promote a stale value.
    seq: std::sync::atomic::AtomicU64,
    /// Transactions the writer committed since open (group commit puts several writes in one).
    pub commits: std::sync::atomic::AtomicU64,
    /// Writes those transactions carried.
    pub writes: std::sync::atomic::AtomicU64,
    /// Write barriers a caller actually sent to the writer (a barrier answered by a [`ReadScope`] is not counted).
    pub barriers: std::sync::atomic::AtomicU64,
    /// When the commit now in progress began (`health::now_ms`), 0 while the writer is not committing: the watchdog reads it to
    /// log a commit that never returns.
    commit_started: std::sync::atomic::AtomicU64,
    /// The `commit_started` value already reported as overdue, so one stall is logged once.
    commit_reported: std::sync::atomic::AtomicU64,
}

impl Mem {
    fn new() -> Mem {
        Mem {
            kv: Mutex::new(Tiered::new(defaults::num("tier.budget_kb") as usize * 1024)),
            budget: Mutex::new(None),
            bus: Bus::new(defaults::num("tier.bus_queue") as usize, defaults::num("tier.bus_channels") as usize),
            seq: std::sync::atomic::AtomicU64::new(0),
            commits: std::sync::atomic::AtomicU64::new(0),
            writes: std::sync::atomic::AtomicU64::new(0),
            barriers: std::sync::atomic::AtomicU64::new(0),
            commit_started: std::sync::atomic::AtomicU64::new(0),
            commit_reported: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// How long the commit now in progress has run when that is past `limit_ms`, once per stalled commit (the next call for the same
    /// commit answers `None`); `None` when no commit runs, it is within the limit, or `limit_ms` is 0. The watchdog logs it and never acts.
    pub fn overdue_commit(&self, now_ms: u64, limit_ms: u64) -> Option<u64> {
        use std::sync::atomic::Ordering::SeqCst;
        let began = self.commit_started.load(SeqCst);
        let age = now_ms.saturating_sub(began);
        if limit_ms == 0 || began == 0 || age < limit_ms || self.commit_reported.swap(began, SeqCst) == began {
            return None;
        }
        Some(age)
    }

    fn install_budget(self: &Arc<Self>) {
        let owner: Arc<dyn Owner> = self.clone();
        let budget = crate::mem::global()
            .register(Spec::new("db_kv", "mem.db_kv_soft_bytes", "mem.db_kv_hard_bytes", "mem.db_kv_low_water_pct"), Arc::downgrade(&owner));
        *lk(&self.budget) = Some(budget);
    }

    fn admit(&self, size: usize) -> bool {
        lk(&self.budget).as_ref().is_none_or(|b| b.admit(size) == Admit::Ok)
    }

    fn observe_budget(&self) {
        if let Some(b) = lk(&self.budget).as_ref() {
            b.observe();
        }
    }

    /// The write sequence now; pass it to [`Mem::promote`] after reading SQLite.
    pub fn seq(&self) -> u64 {
        self.seq.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Make a value read from SQLite active, unless a write happened since `seq` was taken (then the next read
    /// promotes the newer value instead).
    pub fn promote(&self, seq: u64, k: (String, String), v: String, expires_ms: Option<u64>) {
        self.promote_with(seq, k, v, expires_ms, || {});
    }

    /// [`Mem::promote`], running `between` after the first checks and before the insert (a test pause point).
    fn promote_with(&self, seq: u64, k: (String, String), v: String, expires_ms: Option<u64>, between: impl FnOnce()) {
        if self.seq() != seq {
            return;
        }
        {
            let kv = lk(&self.kv);
            if kv.contains(&k) {
                return;
            }
        }
        between();
        let size = item_size(&k, &v);
        if !self.admit(size) {
            return; // admission reads the cache size, so it runs before the final lock
        }
        {
            // A write that committed since the checks above bumped the sequence (before caching its value):
            // recheck both under the lock that inserts, so a stale read never replaces an acknowledged write.
            let mut kv = lk(&self.kv);
            if self.seq() != seq || kv.contains(&k) {
                return;
            }
            kv.insert(k, v, size, expires_ms);
        }
        self.observe_budget();
    }

    /// After a commit: make written items active and announce them.
    fn committed(&self, op: &Op) {
        let Op::Proj { project, verb, .. } = op else { return };
        let channel = format!("{}{}", defaults::text("tier.project_channel_prefix"), crate::telemetry::project_hash(project));
        match verb {
            ProjVerb::Set { key, value, expires_ms } => {
                self.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let k = (project.clone(), key.clone());
                let size = item_size(&k, value);
                lk(&self.kv).remove(&k);
                if self.admit(size) {
                    lk(&self.kv).insert(k, value.clone(), size, *expires_ms);
                    self.observe_budget();
                }
                self.bus.publish(&channel, &serde_json::json!({"kind": "kv", "key": key}).to_string());
            }
            ProjVerb::Put(_) => self.bus.publish(&channel, &serde_json::json!({"kind": "mail"}).to_string()),
            ProjVerb::Take => {}
        }
    }
}

impl Owner for Mem {
    fn bytes(&self) -> usize {
        lk(&self.kv).retained_bytes()
    }
    fn shrink(&self, target: usize) {
        lk(&self.kv).evict_retained_to(target);
    }
    fn recycle(&self) {
        lk(&self.kv).clear();
    }
}

/// Bytes an item is charged against the budget: its text plus a fixed per-item overhead.
fn item_size(k: &(String, String), v: &str) -> usize {
    k.0.len() + k.1.len() + v.len() + defaults::num("tier.item_overhead") as usize
}

struct Job {
    op: Op,
    reply: Option<SyncSender<Result<String, DbError>>>,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type PanicRestart = Arc<dyn Fn(&str) + Send + Sync>;

static PANIC_RESTART: Mutex<Option<PanicRestart>> = Mutex::new(None);

/// Install the daemon's clean-restart callback for capped DB-writer panics.
pub fn set_panic_restart(callback: Option<PanicRestart>) {
    *lk(&PANIC_RESTART) = callback;
}

/// The open databases and the writer thread.
pub struct Db {
    tx: Mutex<Option<SyncSender<Job>>>,
    read: Mutex<Connection>,
    archive: Mutex<Option<Connection>>,
    dir: PathBuf,
    writer: Mutex<Option<JoinHandle<()>>>,
    /// The in-memory layer over hot.db.
    pub mem: Arc<Mem>,
}

/// Apply the shipped SQLite settings to a connection; `sync_key` names its synchronous level.
fn configure(c: &Connection, sync_key: &str) -> Result<(), DbError> {
    c.busy_timeout(defaults::millis("storage.busy_timeout_ms"))?;
    let want = defaults::text("storage.journal_mode");
    let got: String = c.pragma_update_and_check(None, "journal_mode", want, |r| r.get(0))?;
    if !got.eq_ignore_ascii_case(want) {
        return Err(DbError::JournalMode(got));
    }
    c.pragma_update(None, "synchronous", defaults::text(sync_key))?;
    c.pragma_update(None, "fullfsync", defaults::num("storage.fullfsync") as i64)?;
    c.pragma_update(None, "checkpoint_fullfsync", defaults::num("storage.fullfsync") as i64)?;
    // a negative cache_size is in KiB rather than pages (SQLite convention)
    c.pragma_update(None, "cache_size", -(defaults::num("storage.cache_kb") as i64))?;
    c.pragma_update(None, "mmap_size", defaults::num("storage.mmap_kb") as i64 * 1024)?;
    c.pragma_update(None, "wal_autocheckpoint", defaults::num("storage.wal_autocheckpoint") as i64)?;
    Ok(())
}

/// Run every migration `c` has not seen yet, each in its own transaction with its version bump. Re-running is a no-op.
pub fn migrate(c: &mut Connection, name: &str, migrations: &[&str]) -> Result<(), DbError> {
    let have: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if have > migrations.len() as i64 {
        return Err(DbError::Schema { db: name.to_string(), found: have, known: migrations.len() });
    }
    for (i, m) in migrations.iter().enumerate().skip(have.max(0) as usize) {
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(m)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

/// Open one database file with the shipped settings and its migrations applied.
pub(crate) fn open_file(path: &Path, sync_key: &str, migrations: &[&str]) -> Result<Connection, DbError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut c = Connection::open_with_flags(path, flags)?;
    configure(&c, sync_key)?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    migrate(&mut c, &name, migrations)?;
    Ok(c)
}

impl Db {
    /// Open (creating and migrating as needed) hot.db in `dir` and start the writer. archive.db opens on first use.
    pub fn open(dir: &Path) -> Result<Arc<Db>, DbError> {
        Db::open_with_window(dir, defaults::millis("storage.group_commit_ms"))
    }

    /// [`Db::open`] with an explicit group-commit window (`storage.group_commit_ms` is the configured one).
    pub fn open_with_window(dir: &Path, window: Duration) -> Result<Arc<Db>, DbError> {
        let hot = dir.join(defaults::text("storage.hot_file"));
        let write = open_file(&hot, "storage.hot_synchronous", sql::HOT_MIGRATIONS)?;
        let read = open_file(&hot, "storage.hot_synchronous", sql::HOT_MIGRATIONS)?;
        let (tx, rx) = mpsc::sync_channel(defaults::num("storage.write_queue") as usize);
        let mem = Arc::new(Mem::new());
        mem.install_budget();
        let m = mem.clone();
        let handle = std::thread::Builder::new().name("ah-db-writer".into()).spawn(move || writer_supervised(write, rx, m, window)).map_err(|e| {
            crate::discard::note("db_writer_spawn", &e.to_string());
            DbError::Unavailable
        })?;
        Ok(Arc::new(Db {
            tx: Mutex::new(Some(tx)),
            read: Mutex::new(read),
            archive: Mutex::new(None),
            dir: dir.to_path_buf(),
            writer: Mutex::new(Some(handle)),
            mem,
        }))
    }

    /// The directory holding both database files.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn enqueue(&self, job: Job) -> Result<(), DbError> {
        let tx = lk(&self.tx).clone().ok_or(DbError::Unavailable)?;
        tx.try_send(job).map_err(|e| match e {
            TrySendError::Full(_) => DbError::Busy,
            TrySendError::Disconnected(_) => DbError::Unavailable,
        })
    }

    /// Apply `op` and wait for its commit: `Ok` means it is on disk (D23). A timeout leaves the write queued.
    pub fn write(&self, op: Op) -> Result<String, DbError> {
        let (tx, rx) = mpsc::sync_channel(1);
        let _wait = crate::deadline::waiting(defaults::text("storage.wait_label"), op.kind());
        let queued = self.enqueue(Job { op, reply: Some(tx) });
        let done = match queued {
            Err(e) => Err(e),
            Ok(()) => match rx.recv_timeout(defaults::millis("storage.ack_timeout_ms")) {
                Ok(result) => result,
                Err(mpsc::RecvTimeoutError::Timeout) => Err(DbError::Timeout),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // The writer may have committed before losing its reply. Report
                    // its absence, but preserve the caller's unknown outcome (D23).
                    crate::web::io::hot_db_op(Some(&DbError::Unavailable), true);
                    return Err(DbError::Timeout);
                }
            },
        };
        crate::web::io::hot_db_op(done.as_ref().err(), true);
        done
    }

    /// Queue `op` without waiting (telemetry from the hook path, which must never wait on storage, D9).
    pub fn submit(&self, op: Op) -> Result<(), DbError> {
        let r = self.enqueue(Job { op, reply: None });
        crate::web::io::hot_db_op(r.as_ref().err(), true);
        r
    }

    /// Wait until every write queued before this call has committed. Inside a [`ReadScope`] on this thread the scope's own
    /// barrier already covered it, so this returns at once.
    pub fn barrier(&self) -> Result<(), DbError> {
        if READ_SCOPE.with(|s| s.get()) == Some(self.scope_id()) {
            return Ok(());
        }
        self.mem.barriers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.write(Op::Barrier).map(|_| ())
    }

    fn scope_id(&self) -> usize {
        self as *const Db as usize
    }

    /// Open a read scope for a report that makes several reads: wait for the writer once now (one ack timeout at most,
    /// never one per read), then let every [`Db::barrier`] on this thread return at once until the guard is dropped. The
    /// writer is not hidden: a stalled writer still costs the one wait, and the reads that follow see what was queued at
    /// this call. Scopes do not nest (an inner call joins the outer one).
    pub fn read_scope(&self) -> ReadScope {
        if READ_SCOPE.with(|s| s.get()) == Some(self.scope_id()) {
            return ReadScope { id: None };
        }
        crate::discard::logged("db_barrier", self.barrier());
        READ_SCOPE.with(|s| s.set(Some(self.scope_id())));
        ReadScope { id: Some(self.scope_id()) }
    }

    /// Run `f` on the hot.db read connection.
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R, DbError> {
        let r = f(&lk(&self.read));
        // an empty answer (no row for the key) is a normal read, not a storage error
        let empty = matches!(r, Err(rusqlite::Error::QueryReturnedNoRows));
        let result = r.map_err(DbError::from);
        crate::web::io::hot_db_op(result.as_ref().err().filter(|_| !empty), false);
        result
    }

    /// Run `f` on archive.db, opening (and migrating) it on first use.
    pub fn archive<R>(&self, f: impl FnOnce(&mut Connection) -> Result<R, DbError>) -> Result<R, DbError> {
        let mut g = lk(&self.archive);
        if g.is_none() {
            let path = self.dir.join(defaults::text("storage.archive_file"));
            *g = Some(open_file(&path, "storage.archive_synchronous", sql::ARCHIVE_MIGRATIONS)?);
        }
        match g.as_mut() {
            Some(c) => f(c),
            None => Err(DbError::Unavailable),
        }
    }

    /// Stop taking writes, commit everything queued, and stop the writer. Idempotent.
    pub fn close(&self) {
        drop(lk(&self.tx).take());
        if let Some(h) = lk(&self.writer).take() {
            crate::discard::harmless(h.join()); // keep: reaping or draining a child or thread that already ended
        }
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        self.close();
    }
}

/// The writer thread (group commit, D23): take one job, then gather more for up to `window` (with a zero window,
/// only what is already queued), at most `storage.batch_max`; commit them as one transaction, then answer each. A
/// longer window trades the first write's latency for fewer syncs under load. Ends when every sender is gone and the
/// queue is empty.
fn writer_supervised(mut conn: Connection, rx: Receiver<Job>, mem: Arc<Mem>, window: Duration) {
    let mut panics = 0_u64;
    let mut gate = CommitGates::default(); // kept across a restart, so a panic loop cannot reset the limit
    loop {
        if run_writer_guarded(&mem, || writer(&mut conn, &rx, &mem, window, &mut gate)) {
            return;
        }
        panics += 1;
        let max = defaults::num("daemon.thread_restart_max");
        crate::health::log_event(
            "thread_panic",
            "db_writer",
            &defaults::render("msg.thread_panic", &[("thread", &"db_writer"), ("n", &panics), ("max", &max)]),
        );
        crate::health::record_failure(
            "panic",
            "thread_panic",
            &defaults::render("msg.thread_panic", &[("thread", &"db_writer"), ("n", &panics), ("max", &max)]),
        );
        if panics > max {
            if let Some(cb) = lk(&PANIC_RESTART).clone() {
                cb("db_writer");
            }
            return;
        }
        std::thread::sleep(defaults::millis("daemon.thread_restart_backoff_ms"));
    }
}

/// Run the writer body; true when it ended normally. A panic ends the commit it was in the middle of, so `commit_started` is cleared:
/// left set, the watchdog would report that commit as overdue for as long as the restarted writer is idle.
fn run_writer_guarded(mem: &Mem, body: impl FnOnce()) -> bool {
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).is_ok();
    if !ended {
        mem.commit_started.store(0, std::sync::atomic::Ordering::SeqCst);
    }
    ended
}

fn writer(conn: &mut Connection, rx: &Receiver<Job>, mem: &Mem, window: Duration, gate: &mut CommitGates) {
    let max = defaults::num("storage.batch_max") as usize;
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        let deadline = Instant::now() + window;
        while batch.len() < max {
            let left = deadline.saturating_duration_since(Instant::now());
            let next = if left.is_zero() { rx.try_recv().ok() } else { rx.recv_timeout(left).ok() };
            match next {
                Some(j) => batch.push(j),
                None => break,
            }
        }
        commit_batch(conn, batch, mem, gate);
    }
}

/// Where one commit's time went: taking the write lock (`BEGIN IMMEDIATE`, which waits on another writer), running the jobs, and the
/// commit itself (the sync).
#[derive(Default)]
struct Phases {
    begin: Duration,
    apply: Duration,
    commit: Duration,
}

/// Lets one slow-or-failed-commit line through per `storage.slow_commit_log_interval_ms` and counts the ones it held back, so a
/// failing disk cannot fill the event log and push out the lines the crash-loop rule counts.
#[derive(Default)]
struct LogGate {
    last: Option<Instant>,
    held_back: u64,
}

/// The two kinds of commit line, each with its own gate: a flood of slow commits must not hold back the line for a failed one (the
/// failure is the line the crash-loop rule and the owner need), nor the other way round.
#[derive(Default)]
struct CommitGates {
    slow: LogGate,
    failed: LogGate,
}

impl LogGate {
    /// `Some(held back since the last line)` when a line may be written now, `None` when it is held back.
    fn admit(&mut self, now: Instant, interval: Duration) -> Option<u64> {
        if self.last.is_some_and(|t| now.duration_since(t) < interval) {
            self.held_back += 1;
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.held_back))
    }
}

/// The slow-commit and failed-commit log line (`storage.slow_commit_ms`): the operation kinds and their counts, the batch size, the
/// phase times and the error codes. Kinds and codes only, never a write's content. At most one line per
/// `storage.slow_commit_log_interval_ms`; the line says how many it held back.
fn log_commit(batch: &[Job], results: &[Result<String, DbError>], outcome: &Result<(), DbError>, ph: &Phases, total: Duration, gates: &mut CommitGates) {
    let slow = defaults::millis("storage.slow_commit_ms");
    // a write a store rule refuses (a cap, an unknown verb) is a normal answer; only an error of the database itself is a failure
    let broke = |r: &&Result<String, DbError>| r.as_ref().is_err_and(|e| !matches!(e, DbError::Rejected(_)));
    let failed = results.iter().filter(broke).count();
    if (slow.is_zero() || total < slow) && outcome.is_ok() && failed == 0 {
        return;
    }
    let gate = if outcome.is_err() || failed > 0 { &mut gates.failed } else { &mut gates.slow };
    let Some(held_back) = gate.admit(Instant::now(), defaults::millis("storage.slow_commit_log_interval_ms")) else { return };
    let mut kinds: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for j in batch {
        *kinds.entry(j.op.kind()).or_default() += 1;
    }
    let kinds = kinds.iter().map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(",");
    let none = || defaults::text("storage.commit_no_error").to_string();
    let code = |r: &Result<(), DbError>| r.as_ref().err().map_or_else(none, |e| e.code().to_string());
    // the first write that failed for a database reason: the same filter as `failed`
    let first = results.iter().filter(broke).find_map(|r| r.as_ref().err());
    let first_job = first.map_or_else(none, |e| e.code().to_string());
    let sqlite = outcome.as_ref().err().or(first).and_then(DbError::sqlite_code).map_or_else(none, |c| c.to_string());
    crate::health::log_event(
        defaults::text("storage.slow_commit_kind"),
        &code(outcome),
        &defaults::render(
            "msg.log_slow_commit",
            &[
                ("ms", &total.as_millis()),
                ("n", &batch.len()),
                ("kinds", &kinds),
                ("begin_ms", &ph.begin.as_millis()),
                ("apply_ms", &ph.apply.as_millis()),
                ("commit_ms", &ph.commit.as_millis()),
                ("failed", &failed),
                ("job_error", &first_job),
                ("sqlite", &sqlite),
                ("held_back", &held_back),
            ],
        ),
    );
}

/// Apply a batch in one transaction, each job in its own savepoint; a failed commit fails every job in it.
fn commit_batch(conn: &mut Connection, batch: Vec<Job>, mem: &Mem, gate: &mut CommitGates) {
    let started = Instant::now();
    mem.commit_started.store(crate::health::now_ms().max(1), std::sync::atomic::Ordering::SeqCst);
    let mut phases = Phases::default();
    let mut results: Vec<Result<String, DbError>> = Vec::with_capacity(batch.len());
    let outcome = if batch.iter().all(|j| matches!(j.op, Op::Barrier)) {
        batch.iter().for_each(|_| results.push(Ok(String::new())));
        Ok(())
    } else {
        let r = run_tx(conn, &batch, &mut results, &mut phases);
        if r.is_ok() {
            mem.commits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            mem.writes.fetch_add(batch.len() as u64, std::sync::atomic::Ordering::SeqCst);
        }
        r
    };
    if let Err(e) = &outcome {
        results = batch.iter().map(|_| Err(e.clone())).collect();
    }
    let total = started.elapsed();
    mem.commit_started.store(0, std::sync::atomic::Ordering::SeqCst);
    let mut batch = batch;
    for (j, r) in batch.iter_mut().zip(&results) {
        if r.is_ok() {
            mem.committed(&j.op);
        } else if let Err(error) = r {
            crate::web::io::hot_db_writer_error(error);
        }
        if let Some(tx) = j.reply.take() {
            crate::discard::harmless(tx.send(r.clone())); // keep: the receiver is gone; nobody is waiting for the result
        }
    }
    // after the answers: a slow log write must not hold up a caller that is waiting
    log_commit(&batch, &results, &outcome, &phases, total, gate);
}

fn run_tx(conn: &mut Connection, batch: &[Job], results: &mut Vec<Result<String, DbError>>, ph: &mut Phases) -> Result<(), DbError> {
    let t = Instant::now();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate);
    ph.begin = t.elapsed();
    let mut tx = tx?;
    let t = Instant::now();
    for j in batch {
        let sp = tx.savepoint()?;
        match apply(&sp, &j.op) {
            Ok(v) => {
                sp.commit()?;
                results.push(Ok(v));
            }
            Err(e) => {
                drop(sp); // rolls back this job only
                results.push(Err(e));
            }
        }
    }
    ph.apply = t.elapsed();
    let t = Instant::now();
    let done = tx.commit();
    ph.commit = t.elapsed();
    Ok(done?)
}

/// One job's statements.
fn apply(c: &Connection, op: &Op) -> Result<String, DbError> {
    match op {
        Op::Barrier => Ok(String::new()),
        Op::Impact(e) => {
            c.prepare_cached(sql::IMPACT_INSERT)?.execute(params![e.ts_ms as i64, e.kind, e.check, e.reason, e.project])?;
            c.prepare_cached(sql::IMPACT_COUNT)?.execute(params![e.kind, e.check, e.reason, e.project])?;
            Ok(String::new())
        }
        Op::Block(b) => {
            c.prepare_cached(sql::BLOCK_INSERT)?.execute(params![
                b.ts_ms as i64,
                b.guard,
                b.rule,
                b.event,
                b.session,
                b.agent,
                b.tool,
                b.project,
                b.reason,
                b.repeat as i64
            ])?;
            let keep = defaults::num("telemetry.block_keep_days").saturating_mul(86_400_000);
            c.prepare_cached(sql::BLOCK_PRUNE)?.execute(params![b.ts_ms.saturating_sub(keep) as i64])?;
            Ok(String::new())
        }
        Op::Sched(op) => sched_apply(c, op),
        Op::Metrics { ts_ms, body } => {
            c.prepare_cached(sql::METRICS_SAVE)?.execute(params![*ts_ms as i64, body])?;
            Ok(String::new())
        }
        Op::Telemetry(t) => crate::telemetry::persist::apply(c, t),
        Op::Rt(r) => rt_apply(c, r),
        Op::Proj { project, write_id, verb } => {
            if !write_id.is_empty()
                && let Some(r) = c.prepare_cached(sql::APPLIED_GET)?.query_row(params![write_id], |r| r.get::<_, String>(0)).optional()?
            {
                return Ok(r); // already applied: same answer, no change
            }
            let now = crate::health::now_ms() as i64;
            let r = proj_apply(c, project, verb, now)?;
            if !write_id.is_empty() {
                c.prepare_cached(sql::APPLIED_PUT)?.execute(params![write_id, now, r])?;
            }
            Ok(r)
        }
    }
}

fn rt_apply(c: &Connection, op: &RtOp) -> Result<String, DbError> {
    let mut have: Vec<String> = Vec::new();
    {
        let mut st = c.prepare_cached(sql::RT_ENTITY_KEYS)?;
        for k in st.query_map(params![op.ns], |r| r.get::<_, String>(0))? {
            have.push(k?);
        }
    }
    for k in have.iter().filter(|k| !op.rows.iter().any(|r| &r.key == *k)) {
        c.prepare_cached(sql::RT_ENTITY_DROP)?.execute(params![op.ns, k])?;
    }
    for r in &op.rows {
        c.prepare_cached(sql::RT_ENTITY_PUT)?.execute(params![op.ns, r.key, r.body, r.src_sig, r.observed_ms])?;
    }
    for e in &op.edges {
        c.prepare_cached(sql::RT_EDGE_PUT)?.execute(params![op.ns, e.key, e.kind, e.from, e.to, e.generation, e.at_ms, e.while_down as i64])?;
    }
    c.prepare_cached(sql::RT_EDGE_TRIM)?.execute(params![op.ns, op.edge_cap])?;
    Ok(String::new())
}

fn sched_apply(c: &Connection, op: &SchedOp) -> Result<String, DbError> {
    let now = crate::health::now_ms() as i64;
    match op {
        SchedOp::Save { job, next_ms, failures, cooldown_until_ms } => {
            c.prepare_cached(sql::SCHED_SAVE)?.execute(params![job, *next_ms as i64, *failures as i64, *cooldown_until_ms as i64, now])?;
        }
        SchedOp::Start { job, due_ms, started_ms, attempt } => {
            c.prepare_cached(sql::RUN_START)?.execute(params![job, *due_ms as i64, *started_ms as i64, "running", *attempt as i64])?;
            return Ok(c.last_insert_rowid().to_string());
        }
        SchedOp::End { id, ended_ms, status, detail } => {
            c.prepare_cached(sql::RUN_END)?.execute(params![id, *ended_ms as i64, status, detail])?;
        }
        SchedOp::Record { job, due_ms, started_ms, ended_ms, status, attempt, detail } => {
            c.prepare_cached(sql::RUN_INSERT)?.execute(params![job, *due_ms as i64, *started_ms as i64, *ended_ms as i64, status, *attempt as i64, detail])?;
        }
        SchedOp::Interrupted { now_ms, status, running } => {
            c.prepare_cached(sql::RUN_INTERRUPTED)?.execute(params![*now_ms as i64, status, running])?;
        }
    }
    Ok(String::new())
}

fn cap(name: &str) -> i64 {
    defaults::num(&format!("store.{name}")) as i64
}

/// Refuse a write that would start a new project partition past `store.max_projects`.
fn check_project(c: &Connection, project: &str) -> Result<(), DbError> {
    let known: bool = c.prepare_cached(sql::PROJECT_KNOWN)?.query_row(params![project], |r| r.get(0))?;
    if !known && c.prepare_cached(sql::PROJECT_COUNT)?.query_row([], |r| r.get::<_, i64>(0))? >= cap("max_projects") {
        return Err(DbError::Rejected(StoreError::TooManyProjects));
    }
    Ok(())
}

fn proj_apply(c: &Connection, project: &str, verb: &ProjVerb, now: i64) -> Result<String, DbError> {
    match verb {
        ProjVerb::Put(body) => {
            check_project(c, project)?;
            if c.prepare_cached(sql::MAIL_PENDING)?.query_row(params![project], |r| r.get::<_, i64>(0))? >= cap("mailbox_cap") {
                return Err(DbError::Rejected(StoreError::MailboxFull));
            }
            c.prepare_cached(sql::MAIL_PUT)?.execute(params![project, body, now])?;
            Ok("ok".to_string())
        }
        ProjVerb::Take => {
            let next = c.prepare_cached(sql::MAIL_NEXT)?.query_row(params![project], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).optional()?;
            match next {
                Some((id, body)) => {
                    c.prepare_cached(sql::MAIL_CONSUME)?.execute(params![id, now])?;
                    Ok(body)
                }
                None => Ok(String::new()),
            }
        }
        ProjVerb::Set { key, value, expires_ms } => {
            check_project(c, project)?;
            let active: bool = c.prepare_cached(sql::KV_ACTIVE)?.query_row(params![project, key, now], |r| r.get(0))?;
            if !active && c.prepare_cached(sql::KV_COUNT)?.query_row(params![project, now], |r| r.get::<_, i64>(0))? >= cap("kv_cap") {
                return Err(DbError::Rejected(StoreError::TooManyKeys));
            }
            c.prepare_cached(sql::KV_SET)?.execute(params![project, key, value, expires_ms.map(|e| e as i64), now])?;
            Ok("ok".to_string())
        }
    }
}

#[doc(hidden)]
pub use ah_core::testkit::TempDir;

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str) -> ImpactEvent {
        ImpactEvent { ts_ms: 7, kind: kind.into(), check: "git".into(), reason: "r".into(), project: "p".into() }
    }

    fn hot_snapshot() -> serde_json::Value {
        crate::web::io::snapshot(&format!("store={}", defaults::text("io.id_hot_db")))["stores"][0].clone()
    }

    #[test]
    fn a_full_mailbox_refuses_writes_without_a_database_failure() {
        let d = TempDir::new("refused-writes");
        let db = Db::open(&d.0).unwrap();
        let mut c = Connection::open(d.0.join("hot.db")).unwrap();
        let tx = c.transaction().unwrap();
        for _ in 0..cap("mailbox_cap") {
            tx.execute(sql::MAIL_PUT, params!["full", "value", 1]).unwrap();
        }
        tx.commit().unwrap();
        let before = hot_snapshot();
        for _ in 0..4 {
            let op = Op::Proj { project: "full".into(), write_id: String::new(), verb: ProjVerb::Put("refused".into()) };
            assert_eq!(db.write(op), Err(DbError::Rejected(StoreError::MailboxFull)));
        }
        let after = hot_snapshot();
        assert_eq!(after["writes"], before["writes"].as_u64().unwrap() + 4);
        assert_eq!(after["errors"], before["errors"]);
        assert_eq!(after["refusals"], before["refusals"].as_u64().unwrap() + 4);
        assert_eq!(after["sqlite_errors"], before["sqlite_errors"]);
    }

    #[test]
    fn a_disconnected_ack_records_unavailable_but_keeps_the_commit_unknown() {
        let d = TempDir::new("lost-ack");
        let db = Db::open(&d.0).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        let original = lk(&db.tx).replace(tx);
        let lost = std::thread::spawn(move || drop(rx.recv().unwrap()));
        assert_eq!(db.write(Op::Barrier), Err(DbError::Timeout));
        lost.join().unwrap();
        *lk(&db.tx) = original;
        let stats = hot_snapshot();
        assert_eq!(stats["errors"], 1);
        assert_eq!(stats["errors_by_kind"][0]["kind"], DbError::Unavailable.code());
    }

    #[test]
    fn a_failed_submit_job_retains_the_extended_code_without_an_ack() {
        let d = TempDir::new("failed-submit");
        let db = Db::open(&d.0).unwrap();
        let c = Connection::open(d.0.join("hot.db")).unwrap();
        c.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON mailbox BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
        db.submit(Op::Proj { project: "p".into(), write_id: String::new(), verb: ProjVerb::Put("value".into()) }).unwrap();
        db.barrier().unwrap();
        let stats = hot_snapshot();
        assert_eq!(stats["errors"], 0);
        assert_eq!(stats["sqlite_errors"][0]["code"], rusqlite::ffi::SQLITE_CONSTRAINT_TRIGGER);
        assert_eq!(stats["sqlite_errors"][0]["writer_jobs"], 1);
        assert_eq!(stats["uncoded_writer_errors"]["count"], 0);
        crate::web::io::hot_db_writer_error(&DbError::Sql("private".into()));
        assert_eq!(hot_snapshot()["uncoded_writer_errors"]["count"], 1);
    }

    #[test]
    fn a_missing_column_preserves_the_sql_input_error_code() {
        let d = TempDir::new("input");
        let db = Db::open(&d.0).unwrap();
        let err = db.read(|c| c.execute_batch("SELECT private_missing_column FROM mailbox")).unwrap_err();
        assert_eq!(err.sqlite_code(), Some(rusqlite::ffi::SQLITE_ERROR));
        let stats = hot_snapshot();
        assert_eq!(stats["sqlite_errors"][0]["reads"], 1);
        assert!(!stats.to_string().contains("private_missing_column"));
    }

    #[test]
    fn hot_db_errors_retain_kind_count_and_time_across_successful_operations() {
        let d = TempDir::new("io-errors");
        let db = Db::open(&d.0).unwrap();
        let snapshot = hot_snapshot;
        let before = snapshot();
        let start = crate::health::now_ms();
        let sql = db.read(|c| c.execute_batch("SELECT * FROM private_missing_table")).unwrap_err();
        let failed = snapshot();
        assert_eq!(failed["errors"].as_u64().unwrap(), before["errors"].as_u64().unwrap() + 1);
        let row = &failed["errors_by_kind"][0];
        assert_eq!(row["kind"], sql.code());
        assert_eq!(row["count"], 1);
        assert!((start..=crate::health::now_ms()).contains(&row["last_ms"].as_u64().unwrap()));
        assert!(!failed.to_string().contains("private_missing_table"));
        let sqlite = &failed["sqlite_errors"][0];
        assert_eq!(sqlite["code"], rusqlite::ffi::SQLITE_ERROR);
        assert_eq!(sqlite["reads"], 1);
        assert_eq!(sqlite["writer_jobs"], 0);
        assert!((start..=crate::health::now_ms()).contains(&sqlite["last_ms"].as_u64().unwrap()));

        assert!(db.read::<()>(|_| Err(rusqlite::Error::QueryReturnedNoRows)).is_err());
        db.read(|_| Ok(())).unwrap();
        db.barrier().unwrap();
        assert_eq!(snapshot()["errors_by_kind"], failed["errors_by_kind"]);
        db.close();
        assert_eq!(db.submit(Op::Barrier), Err(DbError::Unavailable));
        assert_eq!(db.write(Op::Barrier), Err(DbError::Unavailable));
        let after = snapshot();
        assert_eq!(after["errors"].as_u64().unwrap(), before["errors"].as_u64().unwrap() + 3);
        let kinds = after["errors_by_kind"].as_array().unwrap();
        assert_eq!(kinds.len(), 2);
        assert_eq!(kinds[0], *row);
        assert_eq!(kinds[1]["kind"], DbError::Unavailable.code());
        assert_eq!(kinds[1]["count"], 2);
        assert!(kinds[1]["last_ms"].as_u64().unwrap() >= start);
    }

    #[test]
    fn hot_db_uses_wal_and_the_configured_durability() {
        let d = TempDir::new("pragma");
        let db = Db::open(&d.0).unwrap();
        let (mode, sync, full): (String, i64, i64) = db
            .read(|c| {
                Ok((
                    c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?,
                    c.query_row("PRAGMA synchronous", [], |r| r.get(0))?,
                    c.query_row("PRAGMA fullfsync", [], |r| r.get(0))?,
                ))
            })
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        assert_eq!(sync, 2, "FULL is level 2");
        assert_eq!(full, 0, "fullfsync defaults to off (D73)");
        let arch: i64 = db.archive(|c| Ok(c.query_row("PRAGMA synchronous", [], |r| r.get(0))?)).unwrap();
        assert_eq!(arch, 1, "archive.db uses NORMAL (1)");
        assert!(d.0.join("archive.db").exists(), "archive.db is created on first use");
    }

    #[test]
    fn migrations_are_versioned_and_idempotent() {
        let d = TempDir::new("migrate");
        let p = d.0.join("hot.db");
        {
            let db = Db::open(&d.0).unwrap();
            db.write(Op::Impact(ev("block"))).unwrap();
        }
        let mut c = Connection::open(&p).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, sql::HOT_MIGRATIONS.len() as i64);
        migrate(&mut c, "hot.db", sql::HOT_MIGRATIONS).unwrap();
        migrate(&mut c, "hot.db", sql::HOT_MIGRATIONS).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM impact", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "re-running migrations keeps the data");
        c.pragma_update(None, "user_version", 99).unwrap();
        drop(c);
        assert!(matches!(Db::open(&d.0).err(), Some(DbError::Schema { found: 99, .. })), "a newer schema is refused, not rewritten");
    }

    #[test]
    fn a_write_is_acknowledged_only_after_it_is_visible_to_a_new_connection() {
        let d = TempDir::new("ack");
        let db = Db::open(&d.0).unwrap();
        db.write(Op::Impact(ev("block"))).unwrap();
        let other = Connection::open(d.0.join("hot.db")).unwrap();
        let n: i64 = other.query_row("SELECT count FROM impact_totals", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn concurrent_writes_share_commits_within_the_window() {
        use std::sync::atomic::Ordering::SeqCst;
        let d = TempDir::new("group");
        let db = Db::open_with_window(&d.0, Duration::from_millis(100)).unwrap();
        let threads: Vec<_> = (0..20)
            .map(|_| {
                let db = db.clone();
                std::thread::spawn(move || db.write(Op::Impact(ev("block"))).unwrap())
            })
            .collect();
        threads.into_iter().for_each(|t| {
            t.join().unwrap();
        });
        let (commits, writes) = (db.mem.commits.load(SeqCst), db.mem.writes.load(SeqCst));
        assert_eq!(writes, 20);
        assert!(commits < 20, "20 concurrent writes inside one window share commits: {commits}");
        let solo = TempDir::new("solo");
        let db = Db::open_with_window(&solo.0, Duration::ZERO).unwrap();
        for _ in 0..5 {
            db.write(Op::Impact(ev("block"))).unwrap();
        }
        assert_eq!(db.mem.commits.load(SeqCst), 5, "sequential writes with no window commit one by one");
    }

    #[test]
    fn queued_writes_commit_before_close_returns() {
        let d = TempDir::new("close");
        let db = Db::open(&d.0).unwrap();
        for _ in 0..500 {
            db.submit(Op::Impact(ev("fallback"))).unwrap();
        }
        db.close();
        assert_eq!(db.write(Op::Barrier), Err(DbError::Unavailable), "a closed store takes no writes");
        let c = Connection::open(d.0.join("hot.db")).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM impact", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 500);
    }

    #[test]
    fn refused_kv_replacement_drops_the_old_active_value() {
        let mem = Arc::new(Mem::new());
        let key = ("/p".to_string(), "k".to_string());
        lk(&mem.kv).insert(key.clone(), "old".to_string(), item_size(&key, "old"), None);
        let reg = crate::mem::Registry::new(
            Box::new(|k| match k {
                "mem.db_kv_soft_bytes" => 8,
                "mem.db_kv_hard_bytes" => 16,
                "mem.db_kv_low_water_pct" => 50,
                _ => 0,
            }),
            Box::new(|_| {}),
        );
        let owner: Arc<dyn Owner> = mem.clone();
        *lk(&mem.budget) =
            Some(reg.register(Spec::new("db_kv", "mem.db_kv_soft_bytes", "mem.db_kv_hard_bytes", "mem.db_kv_low_water_pct"), Arc::downgrade(&owner)));
        mem.committed(&Op::Proj {
            project: "/p".to_string(),
            write_id: String::new(),
            verb: ProjVerb::Set { key: "k".to_string(), value: "new-value-too-large".to_string(), expires_ms: None },
        });
        assert!(lk(&mem.kv).get(&key, crate::health::now_ms()).is_none(), "refused replacement must not leave stale memory");
    }

    #[test]
    fn stale_promoter_never_overwrites_an_acknowledged_write() {
        let mem = Arc::new(Mem::new());
        let key = ("/p".to_string(), "k".to_string());
        let seq = mem.seq(); // the reader takes its sequence, then reads the old row from SQLite
        mem.promote_with(seq, key.clone(), "old".to_string(), None, || {
            // a write commits and is cached after the promoter's first checks
            mem.committed(&Op::Proj {
                project: "/p".to_string(),
                write_id: String::new(),
                verb: ProjVerb::Set { key: "k".to_string(), value: "new".to_string(), expires_ms: None },
            });
        });
        assert_eq!(lk(&mem.kv).get(&key, crate::health::now_ms()).as_deref(), Some("new"), "the acknowledged value stays active");
    }

    /// The event log's directory must exist for a line to be kept; returns the time to read lines from.
    fn start_log() -> u64 {
        crate::discard::harmless(std::fs::create_dir_all(crate::paths::dir())); // keep: the assertion that reads the log fails with the missing line
        crate::health::now_ms()
    }

    fn commit_lines(since: u64) -> Vec<crate::health::Event> {
        crate::health::events().into_iter().filter(|e| e.ts >= since && e.kind == defaults::text("storage.slow_commit_kind")).collect()
    }

    /// A commit that waited for the write lock past `storage.slow_commit_ms` says so: kinds, batch size, and where the time went.
    #[test]
    fn a_slow_commit_is_logged_with_its_kinds_size_and_phases() {
        let d = TempDir::new("slow-commit");
        let db = Db::open(&d.0).unwrap();
        let since = start_log();
        let held = Connection::open(d.0.join("hot.db")).unwrap();
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        let hold = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            held.execute_batch("ROLLBACK").unwrap();
        });
        db.write(Op::Impact(ev("block"))).unwrap();
        hold.join().unwrap();
        // other tests in this process stall their own writers, so pick the line by its lock wait
        let lock_of = |d: &str| d.split("lock ").nth(1).and_then(|r| r.split(' ').next()).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        let find = |lines: &[crate::health::Event]| {
            lines
                .iter()
                .find(|l| l.code == defaults::text("storage.commit_no_error") && l.detail.contains("(impact=1)") && (250..2000).contains(&lock_of(&l.detail)))
                .cloned()
        };
        // the line is written after the writer answered, so wait for it
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut lines = commit_lines(since);
        while find(&lines).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            lines = commit_lines(since);
        }
        let line = find(&lines).unwrap_or_else(|| panic!("no slow commit line: {lines:?}"));
        assert_eq!(line.code, defaults::text("storage.commit_no_error"));
        assert!(line.detail.contains("1 writes (impact=1)"), "kinds and batch size: {}", line.detail);
        assert!(line.detail.contains("apply ") && line.detail.contains("sync "), "phases: {}", line.detail);
        assert!(!line.detail.contains("block"), "kinds only, never the write's content: {}", line.detail);
    }

    /// A failed commit is logged with its error code even when it is fast.
    #[test]
    fn a_failed_commit_is_logged_with_its_error_code() {
        let d = TempDir::new("failed-commit");
        let db = Db::open(&d.0).unwrap();
        let since = start_log();
        let held = Connection::open(d.0.join("hot.db")).unwrap();
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        let r = db.write(Op::Impact(ev("block")));
        assert!(r.is_err(), "the write could not take the lock");
        // the writer gives up on the lock after `storage.busy_timeout_ms`, after the acknowledgement already timed out
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut lines = commit_lines(since);
        let named = |l: &crate::health::Event| l.code == "db_sql" && l.detail.contains("(impact=1)");
        while !lines.iter().any(named) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            lines = commit_lines(since);
        }
        held.execute_batch("ROLLBACK").unwrap();
        assert!(lines.iter().any(named), "the failure names its code and kinds: {lines:?}");
        let stats = hot_snapshot();
        assert_eq!(stats["errors"], 1, "do not count the commit failure twice");
        assert_eq!(stats["errors_by_kind"][0]["kind"], r.unwrap_err().code());
        let sqlite = &stats["sqlite_errors"][0];
        assert_eq!(sqlite["code"], rusqlite::ffi::SQLITE_BUSY);
        assert_eq!(sqlite["reads"], 0);
        assert_eq!(sqlite["writer_jobs"], 1);
        assert!(sqlite["last_ms"].as_u64().unwrap() >= since);
        eprintln!("writer lock: {stats}");
    }

    fn some_batch() -> Vec<Job> {
        vec![Job { op: Op::Impact(ev("block")), reply: None }]
    }

    /// A failing disk fails every batch: one line per interval, carrying the count of the ones held back, and an older watchdog line
    /// (which the crash-loop rule counts) is not pushed out of the trimmed log.
    #[test]
    fn failed_commits_log_one_line_per_interval_and_keep_older_lines() {
        let _d = TempDir::new("flood");
        let since = start_log();
        crate::health::log_event("watchdog", "stuck", "older line the crash-loop rule counts");
        let batch = some_batch();
        let results = vec![Err(DbError::Busy)];
        let outcome = Err(DbError::Busy);
        let mut gates = CommitGates::default();
        for _ in 0..1500 {
            log_commit(&batch, &results, &outcome, &Phases::default(), Duration::from_millis(900), &mut gates);
        }
        let mine: Vec<_> = commit_lines(since).into_iter().filter(|l| l.code == "db_busy").collect();
        assert_eq!(mine.len(), 1, "one line for the whole flood: {mine:?}");
        assert!(crate::health::events().iter().any(|e| e.ts >= since && e.kind == "watchdog" && e.detail.contains("older line")), "the watchdog line survives");
        assert_eq!(gates.failed.held_back, 1499, "the rest are counted");
        // the next line after the interval carries that count
        let mut g = LogGate { last: gates.failed.last.map(|t| t - Duration::from_secs(3600)), held_back: gates.failed.held_back };
        assert_eq!(g.admit(Instant::now(), defaults::millis("storage.slow_commit_log_interval_ms")), Some(1499));
    }

    /// A flood of slow commits must not hold back the line for a failed one: each kind has its own gate.
    #[test]
    fn a_slow_commit_flood_does_not_hold_back_a_failed_commit_line() {
        let _d = TempDir::new("gates");
        let since = start_log();
        let batch = some_batch();
        let mut gates = CommitGates::default();
        for _ in 0..50 {
            log_commit(&batch, &[Ok(String::new())], &Ok(()), &Phases::default(), Duration::from_secs(60), &mut gates);
        }
        log_commit(&batch, &[Err(DbError::Busy)], &Err(DbError::Busy), &Phases::default(), Duration::ZERO, &mut gates);
        let lines = commit_lines(since);
        assert!(lines.iter().any(|l| l.code == "db_busy"), "the failed commit is logged after a slow flood: {lines:?}");
        assert_eq!(gates.slow.held_back, 49, "the slow flood is gated on its own");
        assert_eq!(gates.failed.held_back, 0);
    }

    /// A panic in the writer ends the commit it was in: the overdue-commit stamp is cleared, and a normal end leaves it alone.
    #[test]
    fn a_writer_panic_clears_the_commit_stamp() {
        let mem = Mem::new();
        mem.commit_started.store(5_000, std::sync::atomic::Ordering::SeqCst);
        assert!(run_writer_guarded(&mem, || {}), "a normal end");
        assert_eq!(mem.commit_started.load(std::sync::atomic::Ordering::SeqCst), 5_000, "a normal end leaves the stamp");
        assert!(!run_writer_guarded(&mem, || panic!("writer died")), "a panic");
        assert_eq!(mem.commit_started.load(std::sync::atomic::Ordering::SeqCst), 0, "the stamp is cleared");
        assert_eq!(mem.overdue_commit(1_000_000, 10), None, "no commit is reported overdue");
    }

    /// The first failed write named in the line is chosen by the rule that counts failures: a refused write is not one.
    #[test]
    fn the_logged_job_error_skips_a_refused_write() {
        let _d = TempDir::new("job-error");
        let since = start_log();
        let batch = vec![Job { op: Op::Impact(ev("block")), reply: None }, Job { op: Op::Impact(ev("block")), reply: None }];
        let results = vec![Err(DbError::Rejected(StoreError::TooManyKeys)), Err(DbError::Sql("x".into()))];
        let mut gates = CommitGates::default();
        log_commit(&batch, &results, &Ok(()), &Phases::default(), Duration::ZERO, &mut gates);
        let l = commit_lines(since).into_iter().find(|l| l.detail.contains("1 failed")).expect("the line");
        assert!(l.detail.contains("(db_sql, sqlite none)"), "{}", l.detail);
    }

    /// The commit in progress is overdue once, and only past the limit.
    #[test]
    fn an_overdue_commit_is_reported_once_per_stall() {
        let m = Mem::new();
        assert_eq!(m.overdue_commit(10_000, 5_000), None, "no commit running");
        m.commit_started.store(1_000, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(m.overdue_commit(3_000, 5_000), None, "within the limit");
        assert_eq!(m.overdue_commit(7_000, 0), None, "0 turns it off");
        assert_eq!(m.overdue_commit(7_000, 5_000), Some(6_000));
        assert_eq!(m.overdue_commit(8_000, 5_000), None, "once per stalled commit");
        m.commit_started.store(9_000, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(m.overdue_commit(15_000, 5_000), Some(6_000), "the next stall reports again");
    }

    /// A worker waiting on the writer publishes the wait, so a stuck-worker exit can name it.
    #[test]
    fn a_write_publishes_the_wait_the_worker_is_in() {
        let d = TempDir::new("wait-label");
        let db = Db::open(&d.0).unwrap();
        let slot = Arc::new(Mutex::new(crate::deadline::Doing::default()));
        let held = Connection::open(d.0.join("hot.db")).unwrap();
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (s2, db2) = (slot.clone(), db.clone());
        let t = std::thread::spawn(move || {
            crate::deadline::set_doing(s2);
            crate::deadline::serving("CTL", "telemetry");
            crate::discard::harmless(db2.write(Op::Impact(ev("block")))); // keep: the test reads the wait, not the result
        });
        std::thread::sleep(Duration::from_millis(300));
        let seen = lk(&slot).clone();
        held.execute_batch("ROLLBACK").unwrap();
        t.join().unwrap();
        assert_eq!((seen.kind.as_str(), seen.what.as_str()), ("CTL", "telemetry"));
        assert_eq!(seen.wait, Some((defaults::text("storage.wait_label"), "impact")), "the wait names the database write and its kind");
        assert_eq!(lk(&slot).wait, None, "the wait ends with the write");
    }
}
