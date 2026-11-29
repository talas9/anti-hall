//! The write spool (D24): nothing a client writes is lost while the engine is down or busy.
//!
//! Client side ([`write()`]): a project write gets a write id, then is sent to the daemon, retried with exponential
//! backoff and jitter while the daemon is absent (the client starts it), busy or failing transiently. If it still has
//! no answer, the write is appended to the spool file in the state directory: framed, checksummed, under an exclusive
//! lock, and fsync'd before the client reports it as spooled. The spool is capped; a full spool refuses the write.
//!
//! Daemon side ([`drain()`]): on start, every `spool.drain_ms` and before every direct project write, the daemon applies
//! the spooled records in file order (so each session's writes keep their order), each with its write id, so a record
//! applied twice (a crash between applying and truncating) changes nothing. A record that cannot be parsed, or that
//! the store refuses for good (a cap), goes to the quarantine file with its reason; nothing is ever dropped. A
//! transient failure stops the drain and keeps the rest for the next one.
//!
//! Record format: `AHS1 <body-len> <crc32-hex>\n<JSON body>\n`, where the body is
//! `{"id", "session", "cwd", "verb", "args", "ts_ms"}`.
use crate::defaults;
use crate::frame::{Kind, crc32};
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Wire magic of a spool record (part of the file format, like the reply frame magic).
const MAGIC: &str = "AHS1";

/// One spooled write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The write id (idempotency key).
    pub id: String,
    /// The session that wrote it (order is kept per session).
    pub session: String,
    /// The cwd the write was made from; the daemon derives the project from it.
    pub cwd: String,
    /// The verb (`put`, `set`, `setex`).
    pub verb: String,
    /// The verb's arguments.
    pub args: String,
    /// When the client spooled it.
    pub ts_ms: u64,
}

impl Record {
    fn to_json(&self) -> String {
        json!({"id": self.id, "session": self.session, "cwd": self.cwd, "verb": self.verb, "args": self.args, "ts_ms": self.ts_ms}).to_string()
    }

    fn from_json(v: &Value) -> Option<Record> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        Some(Record { id: s("id")?, session: s("session")?, cwd: s("cwd")?, verb: s("verb")?, args: s("args")?, ts_ms: v.get("ts_ms")?.as_u64()? })
    }

    /// The framed bytes written to the spool.
    pub fn encode(&self) -> Vec<u8> {
        let body = self.to_json();
        let mut out = format!("{MAGIC} {} {:08x}\n", body.len(), crc32(body.as_bytes())).into_bytes();
        out.extend_from_slice(body.as_bytes());
        out.push(b'\n');
        out
    }
}

/// The spool file.
pub fn path() -> PathBuf {
    crate::paths::dir().join(defaults::text("files.spool"))
}

/// The quarantine file, next to the spool.
pub fn quarantine_path(spool: &Path) -> PathBuf {
    spool.with_file_name(defaults::text("files.spool_quarantine"))
}

/// Verbs a client may spool: writes whose answer the client does not need (a `take` must be answered).
pub fn spoolable(verb: &str) -> bool {
    defaults::list("spool.verbs").contains(&verb)
}

/// A new write id: unique per process and call, sortable by time.
pub fn new_write_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos:x}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst))
}

/// Take the exclusive lock of a spool-side file `p`: a separate lock file beside it (`<p>.lock`), because a drain replaces the
/// spool itself by a rename (review finding 14). Never blocks for longer than `spool.lock_wait_ms` (finding 13): a holder
/// that is stuck makes this caller give up (`WouldBlock`), not hang. The lock is held while the returned file is open.
fn lock(p: &Path) -> std::io::Result<File> {
    let f = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(crate::paths::lock_for(p))?;
    flock_bounded(&f)?;
    Ok(f)
}

/// Take an exclusive flock on `f`, bounded by `spool.lock_wait_ms` (a stuck holder makes this give up with `WouldBlock`).
fn flock_bounded(f: &File) -> std::io::Result<()> {
    let until = std::time::Instant::now() + defaults::millis("spool.lock_wait_ms");
    loop {
        // SAFETY: `f` is an open file owned by this scope, so its descriptor is valid; `flock` takes only the descriptor and a flag.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::WouldBlock || std::time::Instant::now() >= until {
            return Err(e);
        }
        std::thread::sleep(defaults::millis("spool.lock_poll_ms"));
    }
}

/// Lock `p` ([`lock`]) and open it for appending (creating it, mode 0600). The spool file itself is flocked too: binaries from
/// before the lock moved to `<p>.lock` serialize on the spool file alone, so during an upgrade (one release) an old appender and
/// a new drain must still exclude each other. The flock lives as long as the returned append handle.
fn open_locked(p: &Path) -> std::io::Result<(File, File)> {
    let l = lock(p)?;
    let f = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(p)?;
    flock_bounded(&f)?;
    Ok((l, f))
}

/// Why a record could not be spooled.
#[derive(Debug, PartialEq, Eq)]
pub enum SpoolError {
    /// The spool already holds `spool.max_bytes`.
    Full,
    /// The file could not be written (the OS error text).
    Io(String),
}

/// Append `rec` to the spool at `p` and fsync it; returns only once the record is on disk.
pub fn append(p: &Path, rec: &Record) -> Result<(), SpoolError> {
    let io = |e: std::io::Error| SpoolError::Io(e.to_string());
    if let Some(d) = p.parent() {
        crate::limits::ensure_private_dir(d).map_err(|e| SpoolError::Io(e.to_string()))?;
    }
    let (_lock, mut f) = open_locked(p).map_err(io)?;
    let bytes = rec.encode();
    let len = f.metadata().map_err(io)?.len();
    if len + bytes.len() as u64 > defaults::num("spool.max_bytes") {
        return Err(SpoolError::Full);
    }
    f.write_all(&bytes).map_err(io)?;
    f.sync_all().map_err(io)
}

/// What applying one record came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    /// Applied (or already applied under its write id).
    Done,
    /// Refused for good (the reason); the record goes to quarantine.
    Refused(String),
    /// Not now (storage busy or failing); stop and keep this record and the rest.
    Later,
}

/// What a drain did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Drained {
    /// Records applied.
    pub applied: usize,
    /// Records moved to quarantine (unparseable or refused).
    pub quarantined: usize,
    /// Records left for a later drain.
    pub left: usize,
}

/// Parse one record at the start of `b`: `Ok((record, bytes used))`, or `Err(bytes to skip)` for damage.
fn parse(b: &[u8]) -> Result<(Record, usize), usize> {
    let skip = || b.iter().skip(1).position(|&c| c == b'\n').map(|i| i + 2).unwrap_or(b.len()).max(1);
    let Some(nl) = b.iter().position(|&c| c == b'\n') else { return Err(b.len()) };
    let head = String::from_utf8_lossy(b.get(..nl).unwrap_or_default());
    let parts: Vec<&str> = head.split(' ').collect();
    let (Some(&MAGIC), Some(len), Some(crc)) = (parts.first(), parts.get(1).and_then(|l| l.parse::<usize>().ok()), parts.get(2)) else {
        return Err(skip());
    };
    let end = nl + 1 + len;
    if b.len() < end + 1 || b[end] != b'\n' {
        return Err(skip());
    }
    let body = &b[nl + 1..end];
    if format!("{:08x}", crc32(body)) != *crc {
        return Err(end + 1);
    }
    let rec = serde_json::from_slice::<Value>(body).ok().and_then(|v| Record::from_json(&v)).ok_or(end + 1)?;
    Ok((rec, end + 1))
}

fn quarantine(spool: &Path, bytes: &[u8], why: &str) {
    let written = open_locked(&quarantine_path(spool)).and_then(|(_lock, mut q)| {
        q.write_all(format!("# {} {why}\n", crate::health::now_ms()).as_bytes())?;
        q.write_all(bytes)?;
        if !bytes.ends_with(b"\n") {
            q.write_all(b"\n")?;
        }
        q.sync_all()
    });
    match written {
        Ok(()) => crate::health::log_event("spool", "quarantine", why),
        // the record could not be kept anywhere: say so, with the reason it was being quarantined for
        Err(e) => crate::health::log_event("spool", "quarantine_write_failed", &format!("{why}: {e}")),
    }
}

/// Apply the spool at `p` in order with `apply`, then keep only what was not applied. Safe to run concurrently with
/// clients appending (both hold the file lock) and to repeat after a crash (records carry write ids).
pub fn drain(p: &Path, apply: &mut dyn FnMut(&Record) -> Applied) -> Drained {
    let mut out = Drained::default();
    if std::fs::metadata(p).map(|m| m.len() == 0).unwrap_or(true) {
        return out;
    }
    // a drain that cannot take the lock or read the spool keeps every record for the next one, and says why (finding 13)
    let _lock = match lock(p) {
        Ok(l) => l,
        Err(e) => {
            crate::health::log_event("spool", "drain_lock_failed", &e.to_string());
            return out;
        }
    };
    let mut b = Vec::new();
    // the legacy lock (see `open_locked`): held on the spool file's current inode while it is read and replaced
    let mut legacy = match File::open(p).and_then(|f| flock_bounded(&f).map(|()| f)) {
        Ok(f) => f,
        Err(e) => {
            crate::health::log_event("spool", "drain_lock_failed", &e.to_string());
            return out;
        }
    };
    if let Err(e) = legacy.read_to_end(&mut b) {
        crate::health::log_event("spool", "drain_read_failed", &e.to_string());
        return out;
    }
    let mut at = 0;
    while at < b.len() {
        match parse(&b[at..]) {
            Ok((rec, used)) => match apply(&rec) {
                Applied::Done => {
                    out.applied += 1;
                    at += used;
                }
                Applied::Refused(why) => {
                    quarantine(p, &b[at..at + used], &why);
                    out.quarantined += 1;
                    at += used;
                }
                Applied::Later => break,
            },
            Err(skip) => {
                quarantine(p, &b[at..at + skip], defaults::text("msg.spool_damaged"));
                out.quarantined += 1;
                at += skip;
            }
        }
    }
    let rest = &b[at..];
    let mut r = rest;
    while !r.is_empty() {
        let n = match parse(r) {
            Ok((_, n)) => {
                out.left += 1;
                n
            }
            Err(n) => n,
        };
        r = &r[n..];
    }
    // Replace the spool with only the unapplied tail: written to a temporary file and renamed over the spool, under the lock
    // (no client appends in between). A crash leaves the old spool or the new one, never a cut one (review finding 14); the
    // records the old one still holds carry write ids, so applying them again changes nothing.
    if at == 0 {
        return out; // nothing applied or quarantined: the spool is unchanged
    }
    let rewritten = crate::atomic::write_styled(p, rest, crate::atomic::Style { mode: Some(0o600), ..crate::atomic::Style::default() });
    if let Err(e) = rewritten {
        crate::health::log_event("spool", "rewrite_failed", &defaults::render("msg.spool_rewrite_failed", &[("err", &e), ("n", &out.left)]));
    }
    drop(legacy); // keep the old-inode flock until the replacement is in place
    out
}

/// What a client write came to, for the command line.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The daemon answered (the value).
    Answered(String),
    /// The daemon refused it (the reason).
    Refused(String),
    /// The daemon could not be reached in time; the write is in the spool (its id).
    Spooled(String),
    /// Neither the daemon nor the spool took it (why).
    Failed(String),
}

/// What one exchange with the daemon came to, as the spool needs it.
#[derive(Debug)]
pub enum Answer {
    /// A complete reply frame.
    Reply(Kind, String),
    /// Nothing is listening.
    Absent,
    /// Anything else (a failed or late exchange).
    Other,
}

/// Upward slot: one exchange with the daemon over its socket (filled by `init()`).
/// The signature of the exchange slot: socket, payload, deadline.
type ExchangeFn = fn(&Path, &[u8], Duration) -> Answer;
static SPOOL_EXCHANGE: std::sync::OnceLock<ExchangeFn> = std::sync::OnceLock::new();
/// Upward slot: start the daemon for a client that found none, `true` when it was started (filled by `init()`).
static SPOOL_START: std::sync::OnceLock<fn(&str) -> bool> = std::sync::OnceLock::new();

/// Fill [`SPOOL_EXCHANGE`] and [`SPOOL_START`] (called by `init()`; the first call wins).
pub fn install_client(exchange: ExchangeFn, start: fn(&str) -> bool) {
    crate::discard::harmless(SPOOL_EXCHANGE.set(exchange).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("SPOOL_EXCHANGE");
    crate::discard::harmless(SPOOL_START.set(start).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("SPOOL_START");
}

/// One exchange with the daemon; an empty slot reads as no daemon.
pub fn exchange(sock: &Path, payload: &[u8], deadline: Duration) -> Answer {
    match SPOOL_EXCHANGE.get() {
        Some(f) => f(sock, payload, deadline),
        None => {
            crate::registry::missing_slot("SPOOL_EXCHANGE");
            Answer::Absent
        }
    }
}

fn start_daemon(why: &str) -> bool {
    match SPOOL_START.get() {
        Some(f) => f(why),
        None => {
            crate::registry::missing_slot("SPOOL_START");
            false
        }
    }
}

/// Backoff before retry `n` (0-based): exponential from `spool.backoff_ms`, capped at `spool.backoff_max_ms`, with
/// jitter of up to half the delay so concurrent clients do not retry in step.
fn backoff(n: u32) -> Duration {
    let base = defaults::num("spool.backoff_ms").saturating_mul(1u64 << u64::from(n).min(defaults::num("spool.backoff_shift_max")));
    let capped = base.min(defaults::num("spool.backoff_max_ms"));
    let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0) % (capped / 2 + 1);
    Duration::from_millis(capped / 2 + jitter)
}

/// A project operation from the command line. A spoolable write is retried and then spooled (D24); any other verb
/// is tried the same way but fails when the daemon cannot answer.
pub fn write(cwd: &str, verb: &str, args: &str, session: &str) -> Outcome {
    let id = new_write_id();
    let req = format!("P {cwd}\nW {id}\n{verb} {args}");
    let sock = crate::paths::socket();
    let deadline = defaults::millis("client.ctl_timeout_ms");
    let retries = defaults::num("spool.retries") as u32;
    let mut spawned = false;
    for n in 0..=retries {
        match exchange(&sock, req.as_bytes(), deadline) {
            Answer::Reply(Kind::Ok, body) => return Outcome::Answered(body),
            Answer::Reply(Kind::Err, why) => return Outcome::Refused(why),
            Answer::Absent if !spawned => spawned = start_daemon("spool"),
            _ => {}
        }
        if n < retries {
            std::thread::sleep(backoff(n));
        }
    }
    if !spoolable(verb) {
        // a verb that needs an answer waits for the daemon this client just started: a cold start (defaults, storage) can
        // outlast the retries, and failing then would leave the daemon starting and the caller with nothing
        if spawned {
            let until = std::time::Instant::now() + defaults::millis("spool.read_wait_ms");
            while std::time::Instant::now() < until {
                match exchange(&sock, req.as_bytes(), deadline) {
                    Answer::Reply(Kind::Ok, body) => return Outcome::Answered(body),
                    Answer::Reply(Kind::Err, why) => return Outcome::Refused(why),
                    _ => std::thread::sleep(defaults::millis("spool.read_poll_ms")),
                }
            }
        }
        return Outcome::Failed(defaults::text("msg.cli_no_daemon").to_string());
    }
    let rec = Record {
        id: id.clone(),
        session: session.to_string(),
        cwd: cwd.to_string(),
        verb: verb.to_string(),
        args: args.to_string(),
        ts_ms: crate::health::now_ms(),
    };
    match append(&path(), &rec) {
        Ok(()) => Outcome::Spooled(id),
        Err(SpoolError::Full) => Outcome::Failed(defaults::text("msg.spool_full").to_string()),
        Err(SpoolError::Io(e)) => Outcome::Failed(defaults::render("msg.spool_io", &[("err", &e)])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::TempDir;

    fn rec(i: usize, session: &str) -> Record {
        Record { id: format!("w{i}"), session: session.into(), cwd: "/p".into(), verb: "put".into(), args: format!("m{i}"), ts_ms: 1 }
    }

    #[test]
    fn records_round_trip_and_damage_is_quarantined_not_dropped() {
        let d = TempDir::new("spool");
        let p = d.0.join("spool.log");
        append(&p, &rec(0, "a")).unwrap();
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"garbage line\nAHS1 5 00000000\nhello\n").unwrap();
        append(&p, &rec(1, "a")).unwrap();
        let mut seen = vec![];
        let r = drain(&p, &mut |r| {
            seen.push(r.args.clone());
            Applied::Done
        });
        assert_eq!(seen, vec!["m0", "m1"], "valid records are applied in order around the damage");
        assert_eq!(r.applied, 2);
        assert!(r.quarantined >= 1);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0, "a drained spool is empty");
        let q = std::fs::read_to_string(quarantine_path(&p)).unwrap();
        assert!(q.contains("garbage line") && q.contains("hello"), "damaged bytes are kept: {q}");
    }

    #[test]
    fn a_transient_failure_keeps_the_rest_in_order() {
        let d = TempDir::new("later");
        let p = d.0.join("spool.log");
        for i in 0..5 {
            append(&p, &rec(i, "s")).unwrap();
        }
        let mut n = 0;
        let r = drain(&p, &mut |_| {
            n += 1;
            if n <= 2 { Applied::Done } else { Applied::Later }
        });
        assert_eq!((r.applied, r.left), (2, 3));
        let mut rest = vec![];
        drain(&p, &mut |r| {
            rest.push(r.args.clone());
            Applied::Done
        });
        assert_eq!(rest, vec!["m2", "m3", "m4"]);
    }

    #[test]
    fn a_refused_record_is_quarantined_with_its_reason() {
        let d = TempDir::new("refused");
        let p = d.0.join("spool.log");
        append(&p, &rec(0, "s")).unwrap();
        let r = drain(&p, &mut |_| Applied::Refused("mailbox full".into()));
        assert_eq!(r.quarantined, 1);
        let q = std::fs::read_to_string(quarantine_path(&p)).unwrap();
        assert!(q.contains("mailbox full") && q.contains("\"m0\""));
    }

    #[test]
    fn an_older_binarys_flock_on_the_spool_file_excludes_append_and_drain() {
        // P2-7: the lock moved to <spool>.lock; an older binary still flocks the spool file itself, and neither side saw the other
        let d = TempDir::new("legacy");
        let p = d.0.join("spool.log");
        append(&p, &rec(0, "s")).unwrap();
        let old = File::open(&p).unwrap();
        flock_bounded(&old).unwrap(); // what an older binary holds while it appends
        let t = std::time::Instant::now();
        assert!(matches!(append(&p, &rec(1, "s")), Err(SpoolError::Io(_))), "the append waits out, then gives up");
        assert_eq!(drain(&p, &mut |_| Applied::Done), Drained::default(), "the drain keeps everything");
        assert!(t.elapsed() < defaults::millis("spool.lock_wait_ms") * 4, "{:?}", t.elapsed());
        drop(old);
        assert_eq!(drain(&p, &mut |_| Applied::Done).applied, 1);
    }

    #[test]
    fn a_stuck_lock_holder_makes_append_and_drain_give_up_in_time_not_hang() {
        // review finding 13: flock(LOCK_EX) without a deadline hung behind a stuck holder, and a drain's I/O errors were silent
        let d = TempDir::new("stuck");
        let p = d.0.join("spool.log");
        append(&p, &rec(0, "s")).unwrap();
        let held = lock(&p).unwrap();
        let t = std::time::Instant::now();
        assert!(matches!(append(&p, &rec(1, "s")), Err(SpoolError::Io(_))), "the append gives up");
        let r = drain(&p, &mut |_| Applied::Done);
        assert_eq!(r, Drained::default(), "the drain gives up and keeps everything");
        assert!(t.elapsed() < defaults::millis("spool.lock_wait_ms") * 4, "{:?}", t.elapsed());
        drop(held);
        assert_eq!(drain(&p, &mut |_| Applied::Done).applied, 1, "the record was kept for the next drain");
    }

    #[test]
    fn the_drained_tail_replaces_the_spool_by_a_rename_never_a_cut() {
        // review finding 14: set_len(0) then a rewrite lost every unapplied record if the process died in between; the tail
        // is now a new file renamed over the spool (a different inode), so the old one is whole until the rename
        use std::os::unix::fs::MetadataExt;
        let d = TempDir::new("rename");
        let p = d.0.join("spool.log");
        for i in 0..3 {
            append(&p, &rec(i, "s")).unwrap();
        }
        let before = std::fs::metadata(&p).unwrap().ino();
        let mut n = 0;
        drain(&p, &mut |_| {
            n += 1;
            if n == 1 { Applied::Done } else { Applied::Later }
        });
        assert_ne!(std::fs::metadata(&p).unwrap().ino(), before, "replaced by a rename, not truncated in place");
        let mut rest = vec![];
        drain(&p, &mut |r| {
            rest.push(r.args.clone());
            Applied::Done
        });
        assert_eq!(rest, vec!["m1", "m2"]);
        let names: Vec<String> = std::fs::read_dir(&d.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().all(|n| !n.contains(defaults::text("atomic.tmp_suffix"))), "no temporary file left: {names:?}");
    }

    #[test]
    fn write_ids_are_unique() {
        let a: std::collections::HashSet<String> = (0..1000).map(|_| new_write_id()).collect();
        assert_eq!(a.len(), 1000);
    }

    #[test]
    fn backoff_grows_and_is_capped() {
        let max = defaults::num("spool.backoff_max_ms");
        for n in 0..20 {
            assert!(backoff(n).as_millis() as u64 <= max);
        }
        assert!(backoff(0).as_millis() as u64 <= defaults::num("spool.backoff_ms"));
    }
}
