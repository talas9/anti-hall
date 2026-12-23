//! Hook client. Contract: NEVER fail the host and NEVER mistake a bad reply for "allow".
//!
//! Order of events for `engine hook`:
//!  1. ask the daemon (short deadline, framed reply, size-capped input);
//!  2. a complete OK frame is the answer (its body may be empty = nothing to say);
//!  3. no daemon, timeout, breaker open, or crash-loop stop fails open: print nothing and exit 0;
//!  4. BUSY, ERR, and malformed verdict bodies are healthy negative replies, so the event's configured failure mode answers.
//!
//! The client launches nothing: there is no hook command to fall back to.
pub mod stoploop;
use crate::config::ClientConfig;
use crate::frame::{self, Kind};
use crate::{defaults, health, paths};
use std::cell::Cell;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

thread_local! {
    static LAST_NON_OK_REPLY: Cell<bool> = const { Cell::new(false) };
    /// The last non-OK reply was BUSY (load shedding: a full queue or a rate limit), not ERR: the daemon had no capacity for the
    /// request, which says nothing about the call, so it follows the capacity failure mode, not the failure policy of each check.
    static LAST_BUSY_REPLY: Cell<bool> = const { Cell::new(false) };
    /// The last call's daemon was there but gave no reply within the whole wait window (`Exch::Slow`): late under load, not down.
    static LAST_SLOW: Cell<bool> = const { Cell::new(false) };
    static LAST_UNAVAILABLE: Cell<bool> = const { Cell::new(false) };
    /// Set by the dispatcher for a guard event (dispatch.guard_events): such a call waits for a starting daemon.
    static GUARD_CALL: Cell<bool> = const { Cell::new(false) };
    /// The hook event of the call this thread makes next (empty = unknown): its late-reply bound is the event's own.
    static CALL_EVENT: std::cell::RefCell<String> = std::cell::RefCell::default();
    /// Set by the caller for a call that would be HELD if no verdict arrives (a hold class of dispatch.capacity_hold): such a call is not
    /// held on the slow marker alone, it waits `client.risky_wait_ms` for a real verdict first.
    static RISKY_CALL: Cell<bool> = const { Cell::new(false) };
    /// Unit tests only: the progress gate is off (a test's fake daemon writes no heartbeat).
    #[cfg(test)]
    static GATE_OFF: Cell<bool> = const { Cell::new(false) };
}

/// Name the hook event of the calls this thread makes next (empty = none): the late-reply bound `client.slow_fallback_max_ms`
/// is per event (`client.slow_fallback_event_ms`), and the launcher's watchdog applies the same one.
pub fn set_call_event(event: &str) {
    CALL_EVENT.with(|e| event.clone_into(&mut e.borrow_mut()));
}

/// Mark the calls this thread makes next as risky (or not): a call the capacity path would hold if no verdict arrives. While the
/// slow-streak marker is up it still asks the daemon and waits up to `client.risky_wait_ms` for a real verdict; it is held only
/// when none arrives.
pub fn set_risky_call(on: bool) {
    RISKY_CALL.set(on);
}

/// `client.risky_wait_ms` 0 is the pre-T-102 behaviour: a call is held on the slow marker alone, never asked.
fn risky_wait_enabled(wait_ms: u64) -> bool {
    wait_ms > 0
}

/// [`set_risky_call`] from the call itself: risky only while the slow marker is up (the only case it matters, and the only one that
/// pays for reading the command), for a guard event the capacity path would hold ([`crate::capcore::capacity_hold`]).
pub fn arm_risky_call(event: Option<&str>, raw: &str) {
    let on = risky_wait_enabled(defaults::num("client.risky_wait_ms"))
        && daemon_slow_marked()
        && event.is_some_and(guarded)
        && crate::capcore::capacity_open()
        && serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .is_some_and(|p| crate::capcore::capacity_hold(&p, &crate::reqenv::RequestEnv::capture()).is_some());
    set_risky_call(on);
}

/// Mark the calls this thread makes next as a guard event's (or not): a guard call that finds no daemon waits for one to start
/// (`client.cold_guard_wait_ms`). The dispatcher can also request this wait without marking a call as a guard.
pub fn set_guard_call(on: bool) {
    GUARD_CALL.set(on);
}

/// Returns and clears the flag recording a non-OK daemon reply.
pub fn take_non_ok_reply() -> bool {
    LAST_NON_OK_REPLY.replace(false)
}

/// Whether the last non-OK reply was BUSY (load shedding), once. Read it before [`take_non_ok_reply`], which it does not clear.
pub fn take_busy_reply() -> bool {
    LAST_BUSY_REPLY.replace(false)
}

/// A complete, valid reply that is not OK: BUSY (load shedding) or ERR.
fn note_non_ok(kind: Kind) {
    LAST_NON_OK_REPLY.set(true);
    LAST_BUSY_REPLY.set(kind == Kind::Busy);
}

/// Whether the last call's daemon answered nothing within the wait window although it was there (load, not down), once.
pub fn take_slow() -> bool {
    LAST_SLOW.replace(false)
}

/// Returns and clears the flag recording that the daemon was unavailable.
pub fn take_unavailable() -> bool {
    LAST_UNAVAILABLE.replace(false)
}

fn note_unavailable() {
    LAST_UNAVAILABLE.set(true);
}

/// Result of one exchange with the daemon.
#[derive(Debug)]
pub enum Exch {
    /// A complete, checksum-valid reply frame.
    Reply(Kind, String),
    /// Nothing is listening (no socket, or connection refused).
    Absent,
    /// A daemon may be there but the exchange failed: unsafe socket, bad or truncated frame, an I/O error.
    Failed(String),
    /// No reply within the whole wait window (the deadline, extended to `client.slow_fallback_max_ms` for a daemon that is alive
    /// but late; on macOS an SO_RCVTIMEO expiry reads as EAGAIN, os error 35). The daemon may already have processed the
    /// request, so this call runs no Node hook (it would count twice): it fails open, and no down marker, spawn or breaker
    /// failure follows unless `client.slow_down_n` such calls come in a row (a wedged daemon).
    Slow(String),
    /// Two fresh idle beats while this request waited. Apply the capacity classifier even after the slow-streak cap.
    QueueIdle(String),
    /// Past the deadline, and the daemon's heartbeat (`files.heartbeat`) is older than `client.heartbeat_stale_ms`: the process is
    /// stopped or wedged, not slow, so the call stops waiting at once (no slow window). #905: a process that is still there is
    /// marked slow (risky calls held), only one that is provably gone is marked down. `true` = confirmed (the same heartbeat
    /// stayed unchanged for `client.heartbeat_confirm_ms` since an earlier call suspected it), and only then is it recovered.
    Hung(String, bool),
}

/// The longest one exchange waits for its reply: the deadline, extended to the event's `client.slow_fallback_max_ms` less `client.slow_wait_margin_ms` (a daemon
/// that is alive answers late rather than never; the wrapper's watchdog waits for the whole `client.slow_fallback_max_ms`).
fn wait_window(deadline: Duration) -> Duration {
    // #969: a loaded machine stretches a guard event's late wait by the factor the launcher fitted; the request carries the same one
    // to the daemon, so its ceiling moves with it
    let max = CALL_EVENT.with(|e| {
        let e = e.borrow();
        let ms = defaults::num_for_event("client.slow_fallback_max_ms", "client.slow_fallback_event_ms", &e);
        Duration::from_millis(crate::loadscale::scale(ms, crate::deadline::client_load_factor(&e)))
    });
    let ends = if max.is_zero() { Duration::ZERO } else { max.saturating_sub(defaults::millis("client.slow_wait_margin_ms")) };
    deadline.max(ends)
}

/// Re-arm the read timeout for the rest of the wait window. macOS refuses SO_RCVTIMEO (EINVAL) once the daemon has replied and
/// closed, while its reply is still buffered: that is no failure, so the refusal is logged and the previous timeout stays; the
/// next read returns the buffered reply (or EOF), and the window check in the caller bounds the wait.
fn rearm_read_timeout(s: &UnixStream, left: Duration, notes: &mut ReplyNotes) {
    if let Err(e) = s.set_read_timeout(Some(left)) {
        notes.rearm = Some(defaults::render("msg.client_io", &[("what", &defaults::text("msg.client_what_timeout")), ("err", &e)]));
    }
}

/// Why the daemon counts as hung, and whether that is confirmed: its heartbeat is older than `client.heartbeat_stale_ms` (0 =
/// never; unknown = alive). One stale sample only raises a suspicion ([`health::weigh_stale`]).
fn stale_heartbeat() -> Option<(String, bool)> {
    hung_if_older_than(defaults::millis("client.heartbeat_stale_ms"))
}

/// [`stale_heartbeat`] with the age limit given (`ZERO` = never).
fn hung_if_older_than(stale: Duration) -> Option<(String, bool)> {
    let hb = health::heartbeat_of_lock_holder().filter(|hb| !stale.is_zero() && hb.age > stale)?;
    let (pid, age) = (hb.pid, hb.age.as_millis());
    Some(match health::weigh_stale(&hb) {
        health::Hang::Suspected => (defaults::render("msg.client_hung", &[("pid", &pid), ("age", &age)]), false),
        health::Hang::Confirmed(held) => (defaults::render("msg.client_hung_confirmed", &[("pid", &pid), ("age", &age), ("held", &held)]), true),
    })
}

/// What a call past its deadline does when the daemon shows no progress.
enum Stall {
    /// The daemon's heartbeat itself stopped (older than `client.progress_stale_ms`): stopped or wedged, handled as [`Exch::Hung`].
    Hung(String, bool),
    /// No usable progress reading. The ordinary late-reply policy decides.
    Idle(String),
    /// Two distinct idle beats. The daemon is still responsive, even if this call is queued.
    QueueIdle(String),
}

impl Stall {
    fn into_exch(self) -> Exch {
        match self {
            Stall::Hung(why, confirmed) => Exch::Hung(why, confirmed),
            Stall::Idle(why) => Exch::Slow(why),
            Stall::QueueIdle(why) => Exch::QueueIdle(why),
        }
    }
}

/// The progress bound of this call: `client.progress_stale_ms` stretched by the load factor the launcher fitted for the call's event
/// (#969). Reads the event of THIS thread, so the exchange thread must carry it ([`exchange_for`]).
fn progress_limit() -> Duration {
    let factor = CALL_EVENT.with(|e| crate::deadline::client_load_factor(&e.borrow()));
    let limit = crate::loadscale::scale(defaults::num("client.progress_stale_ms"), factor);
    #[cfg(test)]
    LAST_PROGRESS_LIMIT_MS.store(limit, std::sync::atomic::Ordering::Relaxed);
    Duration::from_millis(limit)
}

/// Unit tests only: the progress gate is off on every thread (the exchange runs on a thread of its own, which [`GATE_OFF`] never reaches).
#[cfg(test)]
static GATE_OFF_ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
static LAST_PROGRESS_LIMIT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Past the deadline: `Some` when the daemon shows no progress on its work, so the call stops waiting at once instead of waiting out
/// the late-reply bound. Progress is the age its longest-silent busy worker recorded in the heartbeat file (`progress_ms`) plus the
/// heartbeat's own age; it must stay under `client.progress_stale_ms`. A heartbeat that is itself older than that is a stopped
/// daemon ([`Stall::Hung`], so the replacement path sees it as early as the progress gate does); no heartbeat, or none carrying a
/// figure, is no progress. 0 turns the gate off.
fn stalled(idle_seen: &mut Option<u128>) -> Option<Stall> {
    #[cfg(test)]
    if GATE_OFF.get() || GATE_OFF_ALL.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let limit = progress_limit();
    if limit.is_zero() {
        return None;
    }
    if let Some((why, confirmed)) = hung_if_older_than(limit) {
        return Some(Stall::Hung(why, confirmed));
    }
    let hb = health::heartbeat_of_lock_holder();
    // the daemon says no worker is busy. That beat may predate the worker picking this request up, so the first idle beat seen is
    // only remembered (by its modification time); the client applies the hold rules when a NEWER beat is still idle (the daemon looked again
    // after the request arrived and still has no worker on it). No newer beat (a starved watchdog) falls to the stale-heartbeat
    // bound above, never longer.
    if let Some(h) = hb.as_ref().filter(|h| h.idle) {
        match *idle_seen {
            None => {
                *idle_seen = Some(h.mtime_ns);
                return None;
            }
            Some(first) if first == h.mtime_ns => return None,
            Some(_) => {}
        }
        return Some(Stall::QueueIdle(defaults::render("msg.client_no_progress", &[("age", &"idle"), ("limit", &limit.as_millis())])));
    }
    *idle_seen = None;
    // accepted work waits for a worker and none is busy yet: the daemon is responsive and this call is queued load. Keep waiting for
    // the reply inside the window; no worker age exists to judge, and "unknown" would cut the call at once.
    if hb.as_ref().is_some_and(|h| h.queued) {
        return None;
    }
    // #969: the worker serving THIS call's request, when the daemon names it (files.heartbeat_peers); else the longest-silent busy
    // worker's figure (one slow check elsewhere then still fails this call open, as before)
    let age = health::peer_progress(std::process::id()).or_else(|| hb.and_then(|hb| hb.progress_ms.map(|p| Duration::from_millis(p) + hb.age)));
    if age.is_some_and(|a| a < limit) {
        return None;
    }
    let shown = age.map_or_else(|| "unknown".to_string(), |a| a.as_millis().to_string());
    Some(Stall::Idle(defaults::render("msg.client_no_progress", &[("age", &shown), ("limit", &limit.as_millis())])))
}

enum ConnectError {
    Absent,
    Stat(std::io::Error),
    BadSocket,
    Connect(std::io::Error),
}

/// Shared with the owner proof. Keep transport errors independent of hook diagnostics.
fn open_socket(sock: &Path) -> Result<UnixStream, ConnectError> {
    match std::fs::symlink_metadata(sock) {
        // only a missing socket means "no daemon"; any other error (EACCES, ENOTDIR, ELOOP, EIO) is a failed exchange the
        // breaker counts and the log names, never a reason to start a second daemon (review finding 18)
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ConnectError::Absent),
        Err(e) => return Err(ConnectError::Stat(e)),
        Ok(m) if !m.file_type().is_socket() || m.uid() != crate::limits::uid() => return Err(ConnectError::BadSocket),
        Ok(_) => {}
    }
    match UnixStream::connect(sock) {
        Ok(s) => Ok(s),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound) => Err(ConnectError::Absent),
        Err(e) => Err(ConnectError::Connect(e)),
    }
}

fn connect_checked(sock: &Path) -> Result<UnixStream, Exch> {
    open_socket(sock).map_err(|err| match err {
        ConnectError::Absent => Exch::Absent,
        ConnectError::Stat(e) => Exch::Failed(defaults::render("msg.client_io", &[("what", &defaults::text("msg.client_what_stat")), ("err", &e)])),
        ConnectError::BadSocket => Exch::Failed(defaults::text("msg.client_bad_socket").into()),
        ConnectError::Connect(e) => Exch::Failed(defaults::render("msg.client_connect", &[("err", &e)])),
    })
}

/// Arm the read timeout. macOS refuses `SO_RCVTIMEO` with EINVAL on a socket whose peer has already closed (the daemon's BUSY
/// reply is written and the connection dropped at once), so a reply that is already buffered would be read as a failed exchange
/// and mark a healthy daemon down. A closed peer cannot block a read (buffered bytes, then end-of-stream), so that one error
/// is not fatal; every other error still is.
fn set_read_timeout_if_open(s: &UnixStream, t: Duration) -> std::io::Result<()> {
    match s.set_read_timeout(Some(t)) {
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => Ok(()),
        r => r,
    }
}

/// The whole wait window passed with no reply. When the daemon's latest beat says accepted work was queued behind busy workers, the
/// silence is queue depth, not a dead daemon: the exchange ends as [`Exch::QueueIdle`], which keeps the capacity classifier but never
/// lets `client.load_hold_max_ms` mark the daemon down. Any other silence stays [`Exch::Slow`].
///
/// #1257: the `queued` beat counts only while it is fresh (not older than `client.heartbeat_stale_ms`; 0 = no age limit). A beat that
/// stopped being rewritten (a stopped or wedged daemon) says nothing about the queue, whatever it last said; `stalled`'s own age bound
/// is off when `client.progress_stale_ms` is 0, so this one cannot lean on it.
fn window_expired(why: String) -> Exch {
    let stale = defaults::millis("client.heartbeat_stale_ms");
    if health::heartbeat_of_lock_holder().is_some_and(|h| h.queued && (stale.is_zero() || h.age <= stale)) { Exch::QueueIdle(why) } else { Exch::Slow(why) }
}

enum SendError {
    Expired,
    TimeoutOption(std::io::Error),
    Write(std::io::Error),
}

fn write_request(s: &mut UnixStream, bytes: &[u8], start: Instant, deadline: Duration) -> Result<(), Exch> {
    send_until(s, bytes, start, deadline, defaults::millis("client.heartbeat_poll_ms")).map_err(|err| {
        let what = defaults::text("msg.client_what_write");
        match err {
            SendError::Expired => window_expired(defaults::render("msg.client_io", &[("what", &what), ("err", &defaults::text("msg.client_timeout"))])),
            SendError::TimeoutOption(e) => {
                Exch::Failed(defaults::render("msg.client_io", &[("what", &defaults::text("msg.client_what_timeout")), ("err", &e)]))
            }
            SendError::Write(e) => Exch::Failed(defaults::render("msg.client_io", &[("what", &what), ("err", &e)])),
        }
    })
}

/// The client connects in blocking mode. A full send buffer can return EAGAIN
/// (or TimedOut) after SO_SNDTIMEO. Keep the offset and let the kernel wait
/// again, bounded by the original connect/write budget. Only an already sent
/// request may use the longer late-reply window.
fn send_until(s: &mut UnixStream, mut bytes: &[u8], start: Instant, deadline: Duration, poll: Duration) -> Result<(), SendError> {
    while !bytes.is_empty() {
        let left = deadline.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(SendError::Expired);
        }
        s.set_write_timeout(Some(left.min(poll))).map_err(SendError::TimeoutOption)?;
        match s.write(bytes) {
            Ok(0) => return Err(SendError::Write(std::io::ErrorKind::WriteZero.into())),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
            Err(e) => return Err(SendError::Write(e)),
        }
    }
    Ok(())
}

#[cfg(test)]
fn exchange_inner(sock: &Path, payload: &[u8], deadline: Duration, window: Duration) -> Exch {
    let mut notes = ReplyNotes::default();
    let result = legacy_exchange(sock, payload, deadline, window, &mut notes);
    notes.emit(payload);
    result
}

fn legacy_exchange(sock: &Path, payload: &[u8], deadline: Duration, window: Duration, notes: &mut ReplyNotes) -> Exch {
    // Resolve lazy defaults before measuring socket I/O, as tag_request does for ACK calls.
    let timeout = defaults::text("msg.client_what_timeout");
    let start = Instant::now();
    let mut s = match connect_checked(sock) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let io = |r: std::io::Result<()>, what: &str| r.map_err(|e| Exch::Failed(defaults::render("msg.client_io", &[("what", &what), ("err", &e)])));
    if let Err(e) = io(set_read_timeout_if_open(&s, deadline), timeout)
        .and_then(|_| write_request(&mut s, payload, start, deadline))
        .and_then(|_| io(s.shutdown(std::net::Shutdown::Write), "shutdown"))
    {
        return e;
    }
    let mut buf = Vec::new();
    let max_reply = defaults::num("client.max_reply");
    let mut idle_seen = None;
    // read_to_end keeps the bytes read before an error, so a timeout resumes the same reply instead of restarting it
    while let Err(e) = (&mut s).take(max_reply.saturating_sub(buf.len() as u64)).read_to_end(&mut buf) {
        let why = defaults::render("msg.client_io", &[("what", &"read"), ("err", &e)]);
        if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
            return Exch::Failed(why);
        }
        let left = window.saturating_sub(start.elapsed());
        if left.is_zero() {
            // Legacy replies normally end with EOF. At the hard boundary a
            // complete frame suffices even if the peer has not closed yet.
            if frame::total_len(&buf).is_some_and(|n| buf.len() >= n) {
                break;
            }
            let expired = window_expired(why);
            if reply_ready(&s) && s.set_nonblocking(true).is_ok() {
                continue;
            }
            return expired;
        }
        notes.late.get_or_insert(why);
        let stop = stale_heartbeat().map(|(why, confirmed)| Stall::Hung(why, confirmed)).or_else(|| stalled(&mut idle_seen));
        if frame::total_len(&buf).is_some_and(|n| buf.len() >= n) {
            break;
        }
        if let Some(stall) = stop
            && !reply_ready(&s)
        {
            return stall.into_exch();
        }
        rearm_read_timeout(&s, left.min(defaults::millis("client.heartbeat_poll_ms")), notes);
    }
    match frame::decode(&buf) {
        Ok((k, body)) => Exch::Reply(k, body),
        Err(e) => Exch::Failed(defaults::render("msg.client_bad_frame", &[("err", &format!("{e:?}"))])),
    }
}

/// The verdict the client holds, with the socket it came on, until the host has it (see [`finish_ack`]).
struct Pending {
    stream: UnixStream,
    phases: crate::wire::ClientPhases,
}

static PENDING: std::sync::Mutex<Option<Pending>> = std::sync::Mutex::new(None);

/// ACK(res): the daemon's verdict has been handed over: written to the host (a hook call), or taken into the dispatcher, whose
/// own work after it is not the daemon's to wait for (`dispatch::ask_daemon`). A no-op when the call did not use the ack protocol
/// or was already confirmed. Best effort and bounded (`wire.res_wait_ms`): a daemon that cannot take it counts the verdict
/// undelivered, nothing else changes.
pub fn finish_ack() {
    let Some(Pending { mut stream, phases }) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    if let Err(e) = stream.set_write_timeout(Some(defaults::millis("wire.res_wait_ms"))).and_then(|_| stream.write_all(&crate::wire::ack_res(&phases))) {
        health::log_event_if_unlocked("client_ack_res", "write_failed", &e.to_string());
    }
}

/// The daemon said the reply is a fail-open: log it, and hand it to the launcher through the file it named (`env.fail_open_file`).
fn note_reply_fail_open(reason: &str, check: &str, request_id: Option<String>, class: Option<String>, payload: &[u8]) {
    let request_id = request_id.unwrap_or_else(crate::deadline::request_id);
    if let Some(p) = defaults::env_var("fail_open_file").filter(|p| !p.is_empty()) {
        let class = class.unwrap_or_else(|| crate::capcore::request_command_class(payload));
        let mut line =
            defaults::render("fail_open.marker_line", &[("reason", &reason), ("check", &check), ("request_id", &request_id), ("command_class", &class)]);
        line.push('\n');
        let r = std::fs::OpenOptions::new().create(true).append(true).open(&p).and_then(|mut f| f.write_all(line.as_bytes()));
        crate::discard::logged("fail_open_file_write", r);
    }
    health::log_event_if_unlocked(
        "client_fail_open",
        reason,
        &defaults::render("fail_open.msg_log", &[("check", &check), ("request_id", &request_id), ("detail", &"")]),
    );
}

// Keep at most one note of each kind. Neither the log nor the launcher's
// marker file belongs between reading the ACK and decoding the verdict.
#[derive(Clone, Default)]
struct ReplyNotes {
    late: Option<String>,
    rearm: Option<String>,
    fail_open: Option<crate::wire::FoSeen>,
}

impl ReplyNotes {
    fn is_empty(&self) -> bool {
        self.late.is_none() && self.rearm.is_none() && self.fail_open.is_none()
    }

    fn emit(self, payload: &[u8]) {
        if let Some(crate::wire::FoSeen::Fo { reason, check, request_id, command_class, .. }) = self.fail_open {
            note_reply_fail_open(&reason, &check, request_id, command_class, payload);
        }
        if let Some(why) = self.late {
            health::log_event_if_unlocked("client_late", "daemon", &why);
        }
        if let Some(why) = self.rearm {
            health::log_event_if_unlocked("client_rearm", "daemon", &why);
        }
    }
}

/// Only an exceptional exchange survives the handoff to the hook output path.
/// The outer watchdog shares the current attempt with the socket thread.
#[derive(Default)]
struct Sent {
    last: Option<crate::wire::Attempt>,
    // At most wire.max_retries entries, no filesystem operations on the resend path.
    retries: Vec<(crate::wire::Attempt, u128)>,
}

#[derive(Clone)]
struct Trace {
    sent: std::sync::Arc<std::sync::Mutex<Sent>>,
    attempt: crate::wire::Attempt,
    phase: &'static str,
    ack_timeout: bool,
    fail_open: bool,
    notes: ReplyNotes,
}

impl Trace {
    fn new() -> Self {
        Self {
            sent: Default::default(),
            attempt: crate::wire::Attempt::first(),
            phase: "connect",
            ack_timeout: false,
            fail_open: false,
            notes: ReplyNotes::default(),
        }
    }

    fn reason(&self, reply: &Exch) -> &'static str {
        match reply {
            Exch::Reply(Kind::Ok, _) if self.fail_open => "fail_open_reply",
            Exch::Reply(Kind::Ok, _) if self.ack_timeout => "late_ack_reply",
            Exch::Reply(Kind::Ok, _) => "reply",
            Exch::Reply(Kind::Busy, _) => "busy",
            Exch::Reply(Kind::Err, _) => "error_reply",
            Exch::Failed(_) => "exchange_failed",
            Exch::Absent => "absent",
            Exch::Hung(..) => "stale_heartbeat",
            Exch::QueueIdle(_) => "queue_idle",
            Exch::Slow(_) if self.phase == "progress" => "no_progress",
            Exch::Slow(_) => "window_expired",
        }
    }
}

thread_local! {
    static LAST_TRACE: Cell<Option<(Trace, &'static str, u128)>> = const { Cell::new(None) };
}

/// Log only after the reply was handed over. A hook that passes cannot prove the host ran the command.
pub fn record_hook_outcome(o: &Outcome) -> i32 {
    finish_trace(o, |id, reason, phase, elapsed, result| id.log("hook_client", reason, phase, elapsed, result))
}

// The launcher must receive the verdict even when the filesystem stalls.
// Detach the writer after a single short wait for the entire batch.
fn finish_trace(o: &Outcome, emit: impl Fn(crate::wire::Attempt, &str, &str, u128, &str) + Send + 'static) -> i32 {
    let Some((trace, reason, elapsed)) = LAST_TRACE.take() else { return o.code };
    if !defaults::has("wire.trace_wait_ms") {
        return o.code;
    }
    let wait = defaults::millis("wire.trace_wait_ms");
    if wait.is_zero() {
        return o.code;
    }
    let result = if o.code == 2 || crate::hookcfg::combine::json_blocks(&o.out) {
        "block"
    } else if o.code == 0 {
        "pass"
    } else {
        "other_exit"
    };
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let writer = std::thread::Builder::new().spawn(move || {
        let sent = std::mem::take(&mut *trace.sent.lock().unwrap_or_else(|e| e.into_inner()));
        for (id, ms) in sent.retries {
            emit(id, "ack_timeout", "ack", ms, "retry");
        }
        if let Some(id) = sent.last {
            emit(id, reason, trace.phase, elapsed, result);
        }
        crate::discard::harmless(tx.send(())); // keep: the client may already have exited
    });
    if writer.is_ok() {
        crate::discard::harmless(rx.recv_timeout(wait.saturating_sub(start.elapsed()))); // keep: prefer a missing diagnostic to a late refusal
    }
    o.code
}

/// A timeout describes the socket before heartbeat reads or descheduling.
/// Check it again just before abandoning it. Any bytes (including a partial
/// ACK or a BUSY frame) belong to this attempt. Do not consume them here.
fn reply_ready(s: &UnixStream) -> bool {
    let mut fd = libc::pollfd { fd: s.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one initialized pollfd, borrowed live socket, no wait.
    unsafe { libc::poll(&mut fd, 1, 0) > 0 && fd.revents & libc::POLLIN != 0 }
}

/// One attempt of an ack-mode exchange.
enum Once {
    Done(Exch),
    /// The daemon did not acknowledge the request within `wire.ack_timeout_ms`.
    NoAck,
    /// The request does not take part in the protocol (a control verb): use the original exchange.
    Legacy,
}

fn once_ack(sock: &Path, payload: &[u8], deadline: Duration, window: Duration, trace: &mut Trace) -> Once {
    once_ack_with(sock, payload, deadline, window, trace, defaults::millis("wire.ack_timeout_ms"), stale_heartbeat)
}

fn once_ack_with(
    sock: &Path,
    payload: &[u8],
    deadline: Duration,
    window: Duration,
    trace: &mut Trace,
    ack_wait: Duration,
    heartbeat: impl Fn() -> Option<(String, bool)>,
) -> Once {
    let retries = trace.attempt.retry;
    let Some(tagged) = trace.attempt.tag(payload) else { return Once::Legacy };
    let t0 = Instant::now();
    let mut s = match connect_checked(sock) {
        Ok(s) => s,
        Err(e) => return Once::Done(e),
    };
    let connect_us = t0.elapsed().as_micros() as u64;
    let io = |r: std::io::Result<()>, what: &str| r.map_err(|e| Exch::Failed(defaults::render("msg.client_io", &[("what", &what), ("err", &e)])));
    trace.phase = "write";
    if let Err(e) = write_request(&mut s, &tagged, t0, deadline) {
        return Once::Done(e);
    }
    trace.phase = "ack";
    let written = Instant::now();
    // Legacy requests and envelopes too full for the diagnostic suffix have no joinable ID.
    trace.sent.lock().unwrap_or_else(|e| e.into_inner()).last = crate::wire::Attempt::parse(&tagged);
    let (mut buf, mut chunk) = (Vec::new(), vec![0u8; defaults::num("io.small_chunk_bytes") as usize]);
    let mut acked: Option<Instant> = None;
    if let Err(e) = io(set_read_timeout_if_open(&s, ack_wait.min(window)), defaults::text("msg.client_what_timeout")) {
        return Once::Done(e);
    }
    let mut waiting = false;
    let mut idle_seen = None;
    // ACK(req) first (the reply may follow in the same read, or an error frame may come instead of an ack)
    loop {
        // A partial ACK found by a final poll does not buy another read timeout.
        if t0.elapsed() >= window && !reply_ready(&s) {
            let expired = window_expired(defaults::text("msg.client_ack_timeout").into());
            if !reply_ready(&s) {
                return Once::Done(expired);
            }
        }
        match s.read(&mut chunk) {
            Ok(0) => {
                return Once::Done(Exch::Failed(defaults::render(
                    "msg.client_io",
                    &[("what", &"read"), ("err", &defaults::text("msg.client_closed_before_ack"))],
                )));
            }
            Ok(n) => buf.extend_from_slice(chunk.get(..n).unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if !waiting {
                    trace.ack_timeout = true;
                    // Never wait on health.log's trim lock between a timeout and the retry decision.
                }
                let stale = heartbeat();
                let elapsed = t0.elapsed();
                let left = window.saturating_sub(elapsed);
                if reply_ready(&s) {
                    continue;
                }
                if let Some((hung, confirmed)) = stale {
                    return Once::Done(Exch::Hung(hung, confirmed));
                }
                if left.is_zero() {
                    let expired = window_expired(defaults::text("msg.client_ack_timeout").into());
                    if reply_ready(&s) {
                        continue;
                    }
                    return Once::Done(expired);
                }
                if !waiting
                    && buf.is_empty()
                    && elapsed < deadline
                    && retries < defaults::num("wire.max_retries")
                    && left >= defaults::millis("wire.retry_min_ms")
                {
                    return Once::NoAck;
                }
                // No more retries. Keep the final request queued and readable. Dropping the
                // socket here made the worker discard it while we polled only the heartbeat.
                waiting = true;
                if elapsed >= deadline
                    && let Some(stall) = stalled(&mut idle_seen)
                {
                    // stalled() itself reads the heartbeat after the first poll.
                    if reply_ready(&s) {
                        continue;
                    }
                    trace.phase = "progress";
                    return Once::Done(stall.into_exch());
                }
                rearm_read_timeout(&s, left.min(defaults::millis("client.heartbeat_poll_ms")), &mut trace.notes);
                continue;
            }
            Err(e) => return Once::Done(Exch::Failed(defaults::render("msg.client_io", &[("what", &"read"), ("err", &e)]))),
        }
        match crate::wire::parse_ack_req(&buf) {
            crate::wire::AckSeen::Need => continue,
            crate::wire::AckSeen::No => break,
            crate::wire::AckSeen::Req { len, .. } => {
                buf.drain(..len);
                acked = Some(Instant::now());
                break;
            }
        }
    }
    trace.phase = "reply";
    let req_ack_us = acked.map_or(0, |a| a.duration_since(written).as_micros() as u64);
    // ACK consumes the same attempt budget as the reply. A late ACK never
    // restarts the deadline or triggers a resend. Poll for progress until
    // the reply arrives, the stall gate trips or the hard window closes.
    let max_reply = defaults::num("client.max_reply") as usize;
    let left = window.saturating_sub(t0.elapsed());
    // The ACK read may already include the complete frame, even at the
    // window boundary. Drain only readable bytes after that boundary.
    let remaining = deadline.saturating_sub(t0.elapsed());
    let reply_timeout = if remaining.is_zero() { defaults::millis("client.heartbeat_poll_ms") } else { remaining };
    let mut idle_seen = None;
    if !left.is_zero()
        && let Err(e) = io(set_read_timeout_if_open(&s, reply_timeout.min(left)), defaults::text("msg.client_what_timeout"))
    {
        return Once::Done(e);
    }
    let mut fo_checked = false;
    loop {
        if !fo_checked {
            // the daemon reports an engine-level fail-open on its own line just before the reply frame
            match crate::wire::parse_fail_open(&buf) {
                crate::wire::FoSeen::Need => {}
                crate::wire::FoSeen::No => fo_checked = true,
                fo @ crate::wire::FoSeen::Fo { len, .. } => {
                    buf.drain(..len);
                    fo_checked = true;
                    trace.fail_open = true;
                    trace.notes.fail_open = Some(fo);
                }
            }
        }
        if let Some(total) = frame::total_len(&buf)
            && buf.len() >= total
        {
            buf.truncate(total);
            break;
        }
        if buf.len() > max_reply {
            break;
        }
        if t0.elapsed() >= window && !reply_ready(&s) {
            let expired = window_expired(defaults::text("msg.client_timeout").into());
            if !reply_ready(&s) {
                return Once::Done(expired);
            }
        }
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(chunk.get(..n).unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let why = defaults::render("msg.client_io", &[("what", &"read"), ("err", &e)]);
                if !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) {
                    return Once::Done(Exch::Failed(why));
                }
                let left = window.saturating_sub(t0.elapsed());
                if left.is_zero() {
                    let expired = window_expired(why);
                    if reply_ready(&s) {
                        continue;
                    }
                    return Once::Done(expired);
                }
                let remaining = deadline.saturating_sub(t0.elapsed());
                if !remaining.is_zero() {
                    rearm_read_timeout(&s, remaining.min(left), &mut trace.notes);
                    continue;
                }
                trace.notes.late.get_or_insert(why);
                let stop = heartbeat().map(|(why, confirmed)| Stall::Hung(why, confirmed)).or_else(|| stalled(&mut idle_seen));
                if let Some(stall) = stop {
                    // A heartbeat or progress read can race the actual verdict.
                    if reply_ready(&s) {
                        continue;
                    }
                    if !matches!(stall, Stall::Hung(..)) {
                        trace.phase = "progress";
                    }
                    return Once::Done(stall.into_exch());
                }
                rearm_read_timeout(&s, left.min(defaults::millis("client.heartbeat_poll_ms")), &mut trace.notes);
            }
        }
    }
    let ack_response_us = acked.unwrap_or(written).elapsed().as_micros() as u64;
    trace.phase = "frame";
    match frame::decode(&buf) {
        Ok((k, body)) => {
            let launcher = std::env::var(defaults::text("launcher.stats_env")).unwrap_or_default();
            let phases = crate::wire::ClientPhases { connect_us, req_ack_us, ack_response_us, retries, launcher };
            *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = acked.map(|_| Pending { stream: s, phases });
            Once::Done(Exch::Reply(k, body))
        }
        Err(e) => Once::Done(Exch::Failed(defaults::render("msg.client_bad_frame", &[("err", &format!("{e:?}"))]))),
    }
}

/// Retry only before any acknowledgment, within the original budget.
fn traced_ack(sock: &Path, payload: &[u8], deadline: Duration, window: Duration, trace: &mut Trace) -> Exch {
    let began = Instant::now();
    loop {
        let (dl, win) = (deadline.saturating_sub(began.elapsed()), window.saturating_sub(began.elapsed()));
        if dl.is_zero() || win.is_zero() {
            trace.phase = "retry";
            return window_expired(defaults::text("msg.client_ack_timeout").into());
        }
        match once_ack(sock, payload, dl, win, trace) {
            Once::Done(e) => return e,
            Once::Legacy => return legacy_exchange(sock, payload, deadline, window, &mut trace.notes),
            Once::NoAck => {
                let mut sent = trace.sent.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(id) = sent.last.take() {
                    sent.retries.push((id, began.elapsed().as_millis()));
                }
                trace.attempt.retry += 1;
                trace.ack_timeout = false;
                trace.phase = "connect";
            }
        }
    }
}

#[cfg(test)]
fn exchange_ack(sock: &Path, payload: &[u8], deadline: Duration, window: Duration) -> Exch {
    // Real hook clients have loaded the plugin by the time a request
    // starts. A cold parse in this fixture can outlast the whole retry
    // window, leaving a scripted peer waiting for a second connection.
    defaults::millis("wire.ack_timeout_ms");
    let mut trace = Trace::new();
    let result = traced_ack(sock, payload, deadline, window, &mut trace);
    trace.notes.emit(payload);
    result
}

/// One exchange under a hard overall deadline (the work runs on a thread so even a blocking connect
/// cannot outlive it).
pub fn exchange(sock: &Path, payload: &[u8], deadline: Duration) -> Exch {
    exchange_for(sock, payload, deadline, deadline, false)
}

/// `exchange` that keeps waiting for the reply up to `window` (>= `deadline`) once the deadline has passed.
fn exchange_for(sock: &Path, payload: &[u8], deadline: Duration, window: Duration, ack: bool) -> Exch {
    let window = window.max(deadline);
    let (tx, rx) = mpsc::channel();
    let (sock, payload) = (sock.to_path_buf(), payload.to_vec());
    // the exchange runs on its own thread, whose thread-local call event starts empty: without this copy stalled() read the unscaled
    // progress bound (factor 1000) on every call, whatever the load (T-102)
    let event = CALL_EVENT.with(|e| e.borrow().clone());
    let started = Instant::now();
    // Supplementary requests such as G (injection) share the hook but have
    // no ACK tag. They must never replace the pending D/V verdict trace.
    let ack = ack && (payload.starts_with(b"D ") || payload.starts_with(b"V "));
    let initial = Trace::new();
    let mut trace = initial.clone();
    std::thread::spawn(move || {
        set_call_event(&event);
        let result =
            if ack { traced_ack(&sock, &payload, deadline, window, &mut trace) } else { legacy_exchange(&sock, &payload, deadline, window, &mut trace.notes) };
        // The caller owns the verdict before any diagnostic I/O. Reuse the
        // exchange thread so a slow filesystem cannot hold up the handoff.
        let notes = std::mem::take(&mut trace.notes);
        if notes.is_empty() {
            crate::discard::harmless(tx.send((result, trace, None))); // keep: the outer timer may have fired
        } else {
            let (done, wait) = mpsc::channel();
            crate::discard::harmless(tx.send((result, trace, Some(wait)))); // keep: still report a fail-open after a timeout
            notes.emit(&payload);
            crate::discard::harmless(done.send(())); // keep: the client may already be gone
        }
    });
    let received = rx.recv_timeout(window + defaults::millis("client.deadline_slack_ms"));
    let elapsed = started.elapsed();
    match received {
        Ok((result, trace, wait)) => {
            if let Some(wait) = wait {
                // Give the launcher marker a chance to land before process exit.
                // Never extend the window or wait longer than the existing slack.
                let budget = defaults::millis("client.deadline_slack_ms").min(window.saturating_sub(started.elapsed()));
                crate::discard::harmless(wait.recv_timeout(budget)); // keep: late diagnostics cannot replace the verdict
            }
            if ack && (trace.attempt.retry > 0 || trace.ack_timeout || trace.fail_open || elapsed >= deadline || !matches!(result, Exch::Reply(Kind::Ok, _))) {
                let reason = trace.reason(&result);
                LAST_TRACE.set(Some((trace, reason, elapsed.as_millis())));
            }
            result
        }
        Err(e) => {
            if ack {
                let mut trace = initial;
                trace.phase = "watchdog";
                let reason = if e == mpsc::RecvTimeoutError::Timeout { "outer_timeout" } else { "worker_disconnected" };
                LAST_TRACE.set(Some((trace, reason, elapsed.as_millis())));
            }
            outer_window_end()
        }
    }
}

/// The class of an exchange whose outer timer (`exchange_for`) ended the window. #1386: the thread's own window starts only after it
/// was scheduled, so under load this timer, not the thread's, usually ends the window. It ends it the same way the
/// thread would (`window_expired`): a bare `Slow` here read a fresh queued beat as a dead daemon, so a call that only waited behind a
/// busy queue marked the daemon down (the #1257 case).
fn outer_window_end() -> Exch {
    window_expired(defaults::text("msg.client_timeout").into())
}

/// The once-per-session notice for a call the engine could not take because its daemon is unreachable (C9): the same text and state
/// file as the launcher's, so a call that went through both is told once. The call itself passes through. Empty when this session
/// already heard it, or when the notice cannot be written (never a second notice for a failed write).
pub(crate) fn unreachable_notice(raw: &str, event: Option<&str>) -> String {
    unreachable_notice_why(raw, event, "msg.engine_unreachable_why_daemon")
}

/// [`unreachable_notice`] with the {why} of the defaults key `why_key` (the same once-per-session state file).
pub(crate) fn unreachable_notice_why(raw: &str, event: Option<&str>, why_key: &str) -> String {
    let sid = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|p| p.get("session_id").and_then(|v| v.as_str().map(str::to_owned)))
        .unwrap_or_else(|| "none".into());
    let file = state_file("unreachable_notice");
    if std::fs::read_to_string(&file).is_ok_and(|t| t.trim_end() == sid) {
        return String::new();
    }
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: the notice is still shown when the marker cannot be written
    crate::discard::logged("unreachable_notice_write", crate::atomic::write(&file, format!("{sid}\n")));
    unreachable_text_why(event, why_key)
}

/// The text of the engine-unreachable notice (`msg.engine_unreachable_notice`) for `event`, without any once-per-session stamp:
/// the dispatcher stamps it per session and event family itself.
pub fn unreachable_text(event: Option<&str>) -> String {
    unreachable_text_why(event, "msg.engine_unreachable_why_daemon")
}

/// [`unreachable_text`] with the {why} of the defaults key `why_key`.
pub fn unreachable_text_why(event: Option<&str>, why_key: &str) -> String {
    defaults::render("msg.engine_unreachable_notice", &[("event", &event.unwrap_or_default()), ("why", &defaults::text(why_key))])
}

fn state_file(key: &str) -> PathBuf {
    paths::dir().join(defaults::text(&format!("files.{key}")))
}

fn fresh_until(p: &Path) -> bool {
    let until = std::fs::read_to_string(p).ok().and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0);
    if until > health::now_ms() {
        return true;
    }
    crate::discard::harmless(std::fs::remove_file(p)); // keep: stale marker cleanup that raced
    false
}

/// Whether the daemon has been marked down.
pub fn daemon_down_marked() -> bool {
    fresh_until(&state_file("daemon_down_marker"))
}

/// The slow-streak marker (`files.daemon_slow_marker`): the daemon is there but loaded, so clients skip it for a while, and a guard
/// call no check could decide then falls under `dispatch.capacity_hold` instead of passing (#901). A really-down daemon writes the down
/// marker instead and removes this one.
pub(crate) fn daemon_slow_marked() -> bool {
    fresh_until(&state_file("daemon_slow_marker"))
}

/// Whether the fail-open path has marked the daemon unavailable.
pub fn fail_open_unavailable() -> bool {
    daemon_down_marked() || health::breaker_remaining().is_some() || health::crashloop_remaining().is_some()
}

/// Time left on the "service manager unhealthy" marker (`files.supervisor_unhealthy_marker`): an ask to the service manager was
/// accepted but no daemon answered, or the command failed. While it holds, clients skip the ask and start the daemon themselves.
pub fn supervisor_unhealthy_remaining() -> Option<Duration> {
    let until: u64 = std::fs::read_to_string(state_file("supervisor_unhealthy_marker")).ok()?.trim().parse().ok()?;
    let now = health::now_ms();
    (until > now).then(|| Duration::from_millis(until - now))
}

/// Whether the supervisor has been marked unhealthy.
pub fn supervisor_unhealthy_marked() -> bool {
    fresh_until(&state_file("supervisor_unhealthy_marker"))
}

/// Marks the supervisor as unhealthy for later checks.
pub fn mark_supervisor_unhealthy() {
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: marker write below reports failure by absence
    let until = health::now_ms().saturating_add(defaults::num("units.unhealthy_ttl_ms"));
    crate::discard::logged("supervisor_unhealthy_marker_write", crate::atomic::write(state_file("supervisor_unhealthy_marker"), until.to_string()));
}

fn clear_supervisor_unhealthy() {
    crate::discard::harmless(std::fs::remove_file(state_file("supervisor_unhealthy_marker"))); // keep: absent marker is the desired state
}

/// Mark the daemon really down (`cause`: why it is provably gone, the counter's reason). Only for a daemon that is gone: no socket,
/// no process, a failed spawn ([`mark_unusable`] decides for a failed exchange or a hung daemon).
fn mark_daemon_down(reason: &str, cause: &str) {
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: marker write below reports failure by absence
    // really down: the load marker goes, so a call in the window passes (C9) instead of being weighed as load
    clear_daemon_slow_marker();
    let until = health::now_ms().saturating_add(defaults::num("client.down_marker_ttl_ms"));
    crate::discard::logged("daemon_down_marker_write", crate::atomic::write(state_file("daemon_down_marker"), until.to_string()));
    crate::obs::counters::marker("down", cause);
    health::log_event("client_down", cause, reason);
}

/// #901: the slow streak tripped. The daemon is there but loaded, not down: later clients skip it as they would a down one, but on
/// the slow marker, never the down marker, so a guard call in a hold class of `dispatch.capacity_hold` is held, never let through.
/// #905: also a failed exchange or a hung daemon whose process is still there (`cause` names which, the counter's reason).
fn mark_daemon_slow(reason: &str, cause: &str) {
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: marker write below reports failure by absence
    let until = health::now_ms().saturating_add(defaults::num("client.down_marker_ttl_ms"));
    crate::discard::logged("daemon_slow_marker_write", crate::atomic::write(state_file("daemon_slow_marker"), until.to_string()));
    crate::obs::counters::marker("slow", cause);
    health::log_event("client_slow_marked", cause, reason);
}

/// #905: why the daemon is provably gone, or `None` while a daemon process may still be there. Gone = no socket file, or the
/// singleton lock names a pid that no longer exists. A lock that names no pid proves nothing (a process that is starting), and a
/// reused pid reads as alive: both err toward "there", where risky calls are held rather than let through.
fn daemon_gone(sock: &Path) -> Option<&'static str> {
    if std::fs::symlink_metadata(sock).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return Some("no_socket");
    }
    let holder = std::fs::read_to_string(paths::lock_for(sock)).ok().and_then(|t| t.trim().parse::<u32>().ok()).filter(|p| *p != 0)?;
    (!health::pid_alive(holder)).then_some("no_process")
}

/// The cooldown time left, read once and never more than the cooldown itself ([`health::crashloop_remaining_within`]).
fn crashloop_left(cooldown: Duration) -> Option<Duration> {
    health::crashloop_remaining_within(cooldown)
}

/// Tell the next hold on this thread that the latch, not load, is the cause: how long until the engine resumes and until the hold
/// lifts (the hold lasts the whole pause, so the two are the same).
fn note_crashloop_hold(left: Duration) {
    crate::capcore::set_crashloop_hold(Some((left, left)));
}

/// The call that trips the crash-loop latch is held as the later ones are: marked as a hold (a guard call in a hold class is held, the
/// rest pass) and worded as the pause, not as load. Without this the tripping call passed unchecked when the daemon was gone.
/// Called only once the latch is known to be set. A stamp that could not be written (a full disk) leaves no time left to read: the
/// call is held for the whole cooldown all the same.
fn hold_tripping_call(cfg: &ClientConfig) {
    if !crashloop_holds() {
        return;
    }
    LAST_SLOW.set(true);
    note_crashloop_hold(crashloop_left(cfg.crash_cooldown).unwrap_or(cfg.crash_cooldown));
}

/// R0 (#969 hardening review): whether a crash-loop cooldown still holds risky calls: any non-zero `client.crashloop_hold_max_ms`
/// holds for the WHOLE cooldown, whatever the value and whatever `client.crash_cooldown_s` is set to (a hold that ended before the
/// cooldown would let a force push pass unchecked meanwhile); 0 = never hold (the cooldown passes everything).
fn crashloop_holds() -> bool {
    !defaults::millis("client.crashloop_hold_max_ms").is_zero()
}

/// #905: while the breaker is open, is a daemon process still there? The same proof as [`mark_unusable`] (`client.down_requires_gone`
/// 0 = never: the open breaker passes everything, as before). A crash loop or the down marker still passes everything.
fn breaker_daemon_there() -> bool {
    defaults::num("client.down_requires_gone") != 0
        && health::crashloop_remaining().is_none()
        && !daemon_down_marked()
        && daemon_gone(&paths::socket()).is_none()
        && !load_hold_expired()
}

/// #905 review: how long the client has been holding risky calls for a daemon that is there but unusable, with no OK reply since
/// (`files.load_hold_since`, written by the first such hold, removed by an OK reply or a new daemon). Past
/// `client.load_hold_max_ms` (0 = no cap) the daemon is treated as down, so a live but broken daemon (one that fails every exchange
/// or is never replaced) cannot hold pushes forever: protective, not disruptive.
/// The run is continuous: the file holds `<start> <last hold>`, every hold refreshes the last one, and a gap longer than
/// `client.load_hold_gap_ms` since the last hold (an idle session, an old run nothing answered after) starts a new run, so a stale
/// run never lets the next risky call through.
fn load_hold_expired() -> bool {
    hold_run_exceeds("client.load_hold_max_ms")
}

/// #1257: [`load_hold_expired`] for a call that waited behind a queue the daemon reported (a `queued` or idle beat, [`Exch::QueueIdle`]):
/// the daemon is answering its beats, so the longer `client.queue_hold_max_ms` bounds the run. Without a bound a stuck queue (accepted
/// work, no busy worker, a live watchdog) held every risky call for as long as it lasted. 0 = no cap.
fn queue_hold_expired() -> bool {
    hold_run_exceeds("client.queue_hold_max_ms")
}

/// Record this hold in the continuous run and say whether the run is now longer than `cap_key` allows (0 = never).
fn hold_run_exceeds(cap_key: &str) -> bool {
    let p = state_file("load_hold_since");
    let now = health::now_ms();
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let mut nums = text.split_whitespace().map(|n| n.parse::<u64>().ok());
    let since = nums.next().flatten();
    let last = nums.next().flatten().or(since);
    let since = match (since, last) {
        (Some(s), Some(l)) if now.saturating_sub(l) <= defaults::num("client.load_hold_gap_ms") => s,
        _ => now, // no run yet, an unreadable stamp, or the last hold too long ago: a new run
    };
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: the write below reports failure by absence
    crate::discard::logged("load_hold_since_write", crate::atomic::write(&p, format!("{since} {now}")));
    let max = defaults::num(cap_key);
    max != 0 && now.saturating_sub(since) > max
}

/// #905: the daemon could not be used (a failed exchange, a hung daemon; `alive` names which for the counter). It is marked down only
/// when it is provably gone ([`daemon_gone`], or `gone`: the caller's own proof); a daemon whose process is still there (loaded,
/// stopped) is load: the slow marker, and this call counts as a late one (`LAST_SLOW`), so a guard call in a hold class of
/// `dispatch.capacity_hold` is held, now and while the marker lasts. `client.down_requires_gone` 0 restores marking it down every
/// time. True when it was marked down.
fn mark_unusable(sock: &Path, why: &str, alive: &str, gone: Option<&str>) -> bool {
    match daemon_gone(sock).or(gone) {
        Some(gone) => mark_daemon_down(why, gone),
        None if defaults::num("client.down_requires_gone") == 0 => mark_daemon_down(why, "unchecked"),
        None if load_hold_expired() => mark_daemon_down(why, "hold_expired"),
        None => {
            LAST_SLOW.set(true);
            mark_daemon_slow(why, alive);
            return false;
        }
    }
    true
}

fn clear_daemon_slow_marker() {
    crate::discard::harmless(std::fs::remove_file(state_file("daemon_slow_marker"))); // keep: absent marker is the desired state
}

/// Count this slow reply into the streak file (`count first_ts_ms`); true once `client.slow_down_n` slow replies came in a
/// row within `client.slow_window_ms`. A normal reply removes the file. Concurrent clients race on it, which only makes the
/// count approximate, so an unreadable or unwritable streak counts as no streak.
fn slow_streak_tripped() -> bool {
    let (now, window) = (health::now_ms(), defaults::num("client.slow_window_ms"));
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: the streak write below reports failure by absence
    let path = state_file("slow_streak");
    let prev = std::fs::read_to_string(&path).ok().and_then(|t| {
        let mut it = t.split_whitespace().filter_map(|x| x.parse::<u64>().ok());
        Some((it.next()?, it.next()?))
    });
    let (count, first) = match prev {
        Some((c, f)) if now.saturating_sub(f) <= window => (c + 1, f),
        _ => (1, now),
    };
    if count >= defaults::num("client.slow_down_n") {
        clear_slow_streak();
        return true;
    }
    crate::discard::logged("slow_streak_write", crate::atomic::write(&path, format!("{count} {first}")));
    false
}

/// Tell the wrapper (`AH_ENGINE_WAIT_FILE`) that this call is waiting on the daemon, or running the Node hooks of a late or
/// refused reply: its watchdog then lets the call run up to `client.slow_fallback_max_ms` instead of killing it at the fail-fast
/// budget (which would turn a delayed block into an allow). Removed once the daemon answered with nothing left to run (a dispatch caller keeps it until its final result is ready, see `attempt_holding_wait`) or none was there.
fn wait_marker(set: bool) {
    if let Some(p) = defaults::env_var("wait_file").filter(|p| !p.is_empty()) {
        if set {
            crate::discard::logged("wait_file_write", create_marker(std::path::Path::new(&p)));
        } else {
            crate::discard::harmless(std::fs::remove_file(p)); // keep: an absent marker is the desired state
        }
    }
}

/// Create the empty wait marker in place. The wrapper only tests that the file exists and a lost marker at a crash costs
/// nothing, so there is no temp file, rename or fsync (the atomic write cost 3-5 ms on every hook).
fn create_marker(p: &std::path::Path) -> std::io::Result<()> {
    std::fs::File::create(p).map(drop)
}

fn clear_slow_streak() {
    crate::discard::harmless(std::fs::remove_file(state_file("slow_streak"))); // keep: absent streak is the desired state
}

fn clear_daemon_down_marker() {
    crate::discard::harmless(std::fs::remove_file(state_file("daemon_down_marker"))); // keep: absent marker is the desired state
    clear_daemon_slow_marker();
    crate::discard::harmless(std::fs::remove_file(state_file("load_hold_since"))); // keep: a daemon that answers ends the hold run
}

struct SpawnLock {
    path: PathBuf,
}

impl Drop for SpawnLock {
    fn drop(&mut self) {
        let _ = &self.path; // keep the single-flight marker until the daemon releases it on start, or its config TTL expires
    }
}

/// The daemon is listening: the start the single-flight lock guarded is over, so a death right after it is restarted by the
/// next client instead of waiting out `client.spawn_lock_ttl_ms`. A daemon that dies before it listens never gets here, so its
/// lock still throttles restarts (and the crash-loop rule still counts them).
pub fn release_spawn_lock() {
    crate::discard::harmless(std::fs::remove_file(state_file("spawn_lock"))); // keep: absent lock is the desired state
}

/// Whether a daemon holds the singleton lock (`paths::lock_for`): one that is starting, serving or draining. It is the daemon's own
/// test for "another daemon owns this socket", and unlike a ping it does not depend on the daemon having a free worker.
fn daemon_lock_held(sock: &Path) -> bool {
    let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(paths::lock_for(sock)) else { return false };
    // SAFETY: `f` is an open file owned by this scope, so its descriptor is valid; `flock` takes only the descriptor and a flag.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) != 0 }
}

/// The single-flight lock, but only for a client that has to start a daemon. The lock is free once a daemon listens (it releases it
/// then), so a client that failed against that daemon a moment earlier (a busy reply, a timeout), or that probed before it listened,
/// can win the lock with a daemon already up. Under the lock it asks whether a daemon holds the singleton lock; one that does is
/// not started a second time (the second `serve` would only be refused by that lock, a process started for nothing).
fn spawn_lock_if_absent(sock: &Path) -> Option<SpawnLock> {
    spawn_lock_try(sock).ok()
}

/// Why [`spawn_lock_try`] got no spawn lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoSpawnLock {
    /// Another call holds it (`AlreadyExists`) or a daemon holds the singleton lock: a daemon is starting, serving or draining.
    Taken,
    /// The lock file could not be created for any other reason (an unwritable or missing state directory, no descriptors, a full
    /// disk): no call can start a daemon here, so nothing is coming to wait for.
    Unusable(std::io::ErrorKind),
}

/// [`spawn_lock_if_absent`] that says why it got none, decided on the create's own error kind (#885).
fn spawn_lock_try(sock: &Path) -> Result<SpawnLock, NoSpawnLock> {
    let lock = match spawn_lock_io() {
        Ok(lock) => lock,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(NoSpawnLock::Taken),
        Err(e) => return Err(NoSpawnLock::Unusable(e.kind())),
    };
    if daemon_lock_held(sock) {
        release_spawn_lock();
        return Err(NoSpawnLock::Taken);
    }
    Ok(lock)
}

fn spawn_lock() -> Option<SpawnLock> {
    spawn_lock_io().ok()
}

fn spawn_lock_io() -> std::io::Result<SpawnLock> {
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: create_new below is the real gate
    let p = state_file("spawn_lock");
    if std::fs::metadata(&p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > defaults::millis("client.spawn_lock_ttl_ms"))
    {
        crate::discard::harmless(std::fs::remove_file(&p)); // keep: stale lock from a dead client
    }
    let f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p)?;
    let _ = f.as_raw_fd();
    Ok(SpawnLock { path: p })
}

fn ctl_body(sock: &Path, req: &str) -> Option<String> {
    match exchange(sock, req.as_bytes(), defaults::millis("client.ctl_timeout_ms")) {
        Exch::Reply(Kind::Ok, b) => Some(b),
        _ => None,
    }
}

/// `Some("pong <version> <pid>")` when a daemon answers on `sock`.
pub fn ping(sock: &Path) -> Option<String> {
    ctl_body(sock, "CTL ping\n").filter(|r| r.starts_with("pong "))
}

/// Send a control verb (`reload`, `stop`, `ping`, `status`).
pub fn ctl(verb: &str) -> Option<String> {
    ctl_body(&paths::socket(), &format!("CTL {verb}\n"))
}

/// Send a control verb to the daemon of the account's own state directory only ([`paths::owner_socket`]), never one an override names.
pub fn ctl_owner(verb: &str) -> Option<String> {
    ctl_owner_within(verb, defaults::millis("client.ctl_timeout_ms"))
}

/// The role gate runs on the trusted installed plugin, even when the caller names a new tree. That plugin
/// can predate any hook client diagnostic, heartbeat or retry setting. Resolve only the established
/// control limits here. The worker must never read defaults, even if connect outlives the gate's root swap.
pub fn ctl_owner_within(verb: &str, timeout: Duration) -> Option<String> {
    let sock = paths::owner_socket()?;
    let request = format!("CTL {verb}\n");
    let max = defaults::num("client.max_reply");
    let wait = timeout.saturating_add(defaults::millis("client.deadline_slack_ms"));
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    std::thread::spawn(move || {
        let reply = owner_reply(&sock, request.as_bytes(), start, timeout, max);
        crate::discard::harmless(tx.send(reply)); // keep: the caller may already have timed out
    });
    rx.recv_timeout(wait.saturating_sub(start.elapsed())).ok().flatten()
}

fn owner_reply(sock: &Path, request: &[u8], start: Instant, timeout: Duration, max: u64) -> Option<String> {
    let mut s = open_socket(sock).ok()?;
    send_until(&mut s, request, start, timeout, timeout).ok()?;
    s.shutdown(std::net::Shutdown::Write).ok()?;
    let left = timeout.checked_sub(start.elapsed()).filter(|d| !d.is_zero())?;
    read_owner_reply(s, left, max)
}

/// SO_RCVTIMEO bounds each read. The caller's recv_timeout bounds the entire exchange
/// even when a peer trickles bytes, and no late reply can authorize the caller.
fn read_owner_reply(s: UnixStream, left: Duration, max: u64) -> Option<String> {
    set_read_timeout_if_open(&s, left).ok()?;
    let mut buf = Vec::new();
    s.take(max.saturating_add(1)).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > max {
        return None;
    }
    let (Kind::Ok, body) = frame::decode(&buf).ok()? else { return None };
    Some(body)
}

/// The daemon's own status JSON, or what the state dir says when it is down.
pub fn status_value() -> serde_json::Value {
    if let Some(v) = ctl("status").and_then(|s| serde_json::from_str(&s).ok()) {
        return v;
    }
    let ev = health::events();
    serde_json::json!({
        "running": false,
        "breaker": health::breaker_remaining().map_or("closed".to_string(), |d| defaults::render("msg.state_open", &[("secs", &(d.as_secs() + 1))])),
        "crashloop": health::crashloop_remaining().map_or("clear".to_string(), |d| defaults::render("msg.state_stopped", &[("secs", &(d.as_secs() + 1))])),
        "health": health::summary(),
        "last_event": ev.last().map(|e| format!("{} {}", e.kind, e.code)),
    })
}

/// `ah-engine status` as one JSON line.
pub fn status() -> String {
    status_value().to_string()
}

/// Send a control verb that answers with JSON (`metrics`, `impact`); `None` when there is no daemon or the reply is not JSON.
pub fn ctl_json(verb: &str) -> Option<serde_json::Value> {
    ctl(verb).and_then(|s| serde_json::from_str(&s).ok())
}

/// Start the daemon for a client that found none: through the service manager when the supervised unit is installed and matches
/// this client (the daemon is then the unit's child and its supervisor starts it again after a kill), else detached by the client.
/// `None` = it could not be started; `Some(None)` = the service manager was asked and accepted (the daemon is on its way, not yet
/// known to answer: the caller waits for it itself); `Some(Some(child))` = started here. `wait` is for the callers that need the
/// daemon now (a guard event, the spool writer) and wait for it themselves; a call that never waits (a prompt, an advisory,
/// `answer_now`) passes false, and the ask to the service manager is then held to the shorter `units.kickstart_unguarded_ms`.
///
/// Only a start the client makes itself is a `client_spawn_attempt` (what the crash-loop rule's spawn-rate half counts): an ask to the
/// service manager says nothing about the binary and is logged on its own (`unit_kickstart`). `why` is the spawn attempt's detail.
pub fn start_daemon(wait: bool, why: &str) -> Option<Option<std::process::Child>> {
    start_daemon_with(wait, why, &Starter::real())
}

/// The two ways a client starts a daemon, replaceable in tests (the real ones ask launchd/systemd and fork the engine).
pub(crate) struct Starter<'a> {
    ask: &'a dyn Fn(bool) -> bool,
    spawn: &'a dyn Fn() -> Option<std::process::Child>,
}

impl Starter<'static> {
    fn real() -> Starter<'static> {
        Starter { ask: &kickstart, spawn: &spawn_daemon }
    }
}

/// Upward slot: ask the service manager to start the supervised daemon, `true` when it accepted (filled by `init()`).
static CLIENT_KICKSTART: std::sync::OnceLock<fn(bool) -> bool> = std::sync::OnceLock::new();

/// Fill [`CLIENT_KICKSTART`] (called by `init()`; the first call wins).
pub fn install_kickstart(ask: fn(bool) -> bool) {
    crate::discard::harmless(CLIENT_KICKSTART.set(ask).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("CLIENT_KICKSTART");
}

/// The ask to the service manager; an empty slot reads as "nothing was asked", so the client starts the daemon itself.
fn kickstart(guarded: bool) -> bool {
    match CLIENT_KICKSTART.get() {
        Some(f) => f(guarded),
        None => {
            crate::registry::missing_slot("CLIENT_KICKSTART");
            false
        }
    }
}

fn start_daemon_with(wait: bool, why: &str, s: &Starter) -> Option<Option<std::process::Child>> {
    if (s.ask)(wait) {
        return Some(None);
    }
    health::log_event("client_spawn_attempt", "singleflight", why);
    (s.spawn)().map(Some)
}

/// Start a detached daemon (unless the `nospawn` env var is set); `None` when it could not be started, logged with the OS
/// error (review finding 18: a fork that failed with EAGAIN or ENOMEM was not on record).
pub fn spawn_daemon() -> Option<std::process::Child> {
    spawn_daemon_from(std::env::current_exe(), None)
}

/// Start a detached daemon from `exe` (the installer starts the binary it just installed, not itself). `plugin_root`, when given,
/// is the plugin root the daemon loads: the installer may itself run against a different tree than the live one.
pub fn spawn_daemon_from(exe: std::io::Result<PathBuf>, plugin_root: Option<&Path>) -> Option<std::process::Child> {
    spawn_daemon_from_reason(exe, plugin_root, health::starts::reason("hook"))
}

/// Start with explicit provenance from the actual launcher (hooks and the install routine share the spawn machinery).
pub fn spawn_daemon_from_reason(exe: std::io::Result<PathBuf>, plugin_root: Option<&Path>, reason: &str) -> Option<std::process::Child> {
    spawn_daemon_capture(exe, plugin_root, reason, None)
}

/// [`spawn_daemon_from_reason`] with the daemon's stderr written to `stderr` (a file: the daemon outlives its starter, so a pipe
/// would break under it once the starter is gone) instead of discarded. The install routine keeps the returned child and this
/// file, so a daemon that dies at once shows its exit status and its last words (T-355), not only a ping that never answered.
pub fn spawn_daemon_capture(
    exe: std::io::Result<PathBuf>,
    plugin_root: Option<&Path>,
    reason: &str,
    stderr: Option<std::fs::File>,
) -> Option<std::process::Child> {
    if defaults::env_var("nospawn").is_some() {
        return None;
    }
    let spawn_failed = |e: std::io::Error| {
        log_fallback("spawn_fail", &format!("os{}", e.raw_os_error().unwrap_or(0)), &defaults::render("msg.log_daemon_spawn_failed", &[("err", &e)]));
    };
    let exe = match exe {
        Ok(p) => p,
        Err(e) => {
            spawn_failed(e);
            return None;
        }
    };
    let mut cmd = Command::new(exe);
    // Keep session variables out of the process image. The serve role gate
    // needs the caller's actual directory for workspace lookup. Only after
    // authorization does cmd_serve switch to HOME, before any daemon work.
    cmd.env_clear().envs(ah_core::envsnap::process_vars().filter(|(k, _)| crate::daemonenv::kept(k)));
    if let Some(root) = plugin_root {
        cmd.env(defaults::env_name("plugin_root"), root);
    }
    // The allocator is chosen before the daemon's first allocation, so the configured one travels in its environment.
    let alloc_env = defaults::text("diagnostics.allocator_env");
    if std::env::var_os(alloc_env).is_none() {
        let want = defaults::text("diagnostics.allocator");
        if defaults::list("diagnostics.allocator_choices").contains(&want) {
            cmd.env(alloc_env, want);
        } else {
            log_fallback("alloc_invalid", "config", &defaults::render("msg.log_allocator_invalid", &[("value", &want)]));
            cmd.env(alloc_env, "jemalloc");
        }
    }
    // The allocator's purge tuning is read by jemalloc at its first allocation, so it has to be in the environment the daemon starts with.
    let conf = defaults::text("daemon.malloc_conf");
    if !conf.is_empty() {
        for var in defaults::list("daemon.malloc_conf_vars") {
            if std::env::var_os(var).is_none() {
                cmd.env(var, conf);
            }
        }
    }
    cmd.arg(defaults::text("health.serve_arg"))
        .arg(defaults::text("health.start_reason_flag"))
        .arg(reason)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr.map_or_else(Stdio::null, Stdio::from));
    // A daemon outlives its starter: its own session (`setsid`, which is also its own process group) so it never keeps the starter's
    // controlling terminal, and neither do its children (the owner-call check counts a terminal as a human).
    // SAFETY: the closure only calls setsid (async-signal-safe).
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(child) => Some(child),
        Err(e) => {
            spawn_failed(e);
            None
        }
    }
}

pub use crate::hookcfg::combine::Outcome;

/// Ask the engine. `None` = no daemon verdict within the deadline.
fn engine_attempt(raw: &str, cfg: &ClientConfig) -> Option<String> {
    // the breaker, the crash loop and the markers are weighed by attempt_with, so an open breaker with the daemon there holds a
    // risky call on this path too (#905)
    if raw.len() as u64 > crate::defaults::num("daemon.max_request") {
        return None;
    }
    let payload = format!("V {}\n{}\n{}", crate::version(), crate::reqenv::RequestEnv::capture().to_line(), raw);
    attempt(payload.as_bytes(), cfg, false)
}

enum ColdStart {
    Immediate,
    Brief,
    WaitForReady,
}

/// Send one request (a hook `V` or a dispatch `D` request) to the daemon, starting it when none answers. `None` =
/// fail open for hook callers. Outside guard calls, wait briefly for our own spawn unless `answer_now`.
pub fn attempt(payload: &[u8], cfg: &ClientConfig, answer_now: bool) -> Option<String> {
    attempt_with(payload, cfg, if answer_now { ColdStart::Immediate } else { ColdStart::Brief }, false)
}

/// [`attempt`] for a caller that may still run Node hooks after an OK reply (its answers can contain a deferral): the wait marker
/// stays in place after the reply, so the wrapper's watchdog keeps its extended window while that work is unresolved. The caller
/// ends it with [`release_wait_marker`] once its final result is ready. With `answer_now` false, wait for readiness
/// even when another client started the daemon. Poll only the control socket so a stateful request is sent once.
pub fn attempt_holding_wait(payload: &[u8], cfg: &ClientConfig, answer_now: bool) -> Option<String> {
    attempt_with(payload, cfg, if answer_now { ColdStart::Immediate } else { ColdStart::WaitForReady }, true)
}

/// Remove the wait marker: the call's final result is ready.
pub fn release_wait_marker() {
    wait_marker(false);
}

fn attempt_with(payload: &[u8], cfg: &ClientConfig, cold: ColdStart, hold_wait_on_ok: bool) -> Option<String> {
    // T-102: a RISKY call is not held on the slow marker alone (the marker is a machine-wide streak any session can trip): it asks
    // the daemon and waits `client.risky_wait_ms` for a real verdict. Every other branch keeps its own outcome (the down marker, the
    // #910 hold cap, the crash-loop backstop, an absent daemon with spawning off); a daemon that is late again ends as load (held).
    attempt_core(payload, cfg, cold, hold_wait_on_ok, RISKY_CALL.get() && daemon_slow_marked())
}

/// [`wait_window`] for a risky call: the event's `client.risky_wait_ms` (stretched by the load factor, less the same margin).
fn risky_window(deadline: Duration) -> Duration {
    let ms = CALL_EVENT.with(|e| crate::loadscale::scale(defaults::num("client.risky_wait_ms"), crate::deadline::client_load_factor(&e.borrow())));
    let ends = Duration::from_millis(ms).saturating_sub(defaults::millis("client.slow_wait_margin_ms"));
    deadline.max(ends)
}

fn attempt_core(payload: &[u8], cfg: &ClientConfig, cold: ColdStart, hold_wait_on_ok: bool, bypass: bool) -> Option<String> {
    if payload.starts_with(b"D ") || payload.starts_with(b"V ") {
        LAST_TRACE.set(None);
    }
    LAST_NON_OK_REPLY.set(false);
    LAST_BUSY_REPLY.set(false);
    LAST_SLOW.set(false);
    LAST_UNAVAILABLE.set(false);
    crate::capcore::set_crashloop_hold(None);
    // #905: an open breaker with a daemon process still there (loaded, stopped) is load, as the slow marker is: risky calls are
    // held below; it passes everything only once the daemon is provably gone (a broken install must not block every push)
    let breaker_load = health::breaker_remaining().is_some() && breaker_daemon_there();
    // R0 (#969 hardening review): a crash-loop cooldown used to pass every call for client.crash_cooldown_s, so a latch was a silent
    // guard outage. Any nonzero client.crashloop_hold_max_ms holds for the entire cooldown: a guard call
    // in a dispatch.capacity_hold class (a push, merge, delete, deploy) is held and anything else passes. A replaced engine binary or an
    // operator reset ends the cooldown at once, so a broken install never blocks pushes for longer than that.
    let latch_left = if breaker_load { None } else { crashloop_left(cfg.crash_cooldown) };
    if let Some(left) = latch_left.filter(|_| crashloop_holds()) {
        note_unavailable();
        LAST_SLOW.set(true);
        // a hold made now is the latch's, not load's: its text says the engine is paused and when it resumes
        note_crashloop_hold(left);
        health::log_event("client_skip", "daemon", defaults::text("msg.client_skip_crashloop_hold"));
        crate::obs::counters::handback_why(
            crate::obs::counters::Handback::Abandoned,
            "client:crashloop_hold",
            defaults::text("msg.client_skip_crashloop_hold"),
        );
        return None;
    }
    if !breaker_load && (health::breaker_remaining().is_some() || health::crashloop_remaining().is_some() || daemon_down_marked()) {
        note_unavailable();
        health::log_event("client_skip", "daemon", defaults::text("msg.client_skip"));
        return None;
    }
    if breaker_load {
        note_unavailable();
        LAST_SLOW.set(true);
        health::log_event("client_skip", "daemon", defaults::text("msg.client_skip_breaker_load"));
        crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, "client:breaker_load", defaults::text("msg.client_skip_breaker_load"));
        return None;
    }
    if !bypass && daemon_slow_marked() {
        // #901: a loaded daemon, skipped for a while: this call is load, as a late reply is (LAST_SLOW), so a guard call in a hold
        // class (dispatch.capacity_hold) is held and anything else passes; never the down marker's unconditional pass
        note_unavailable();
        LAST_SLOW.set(true);
        health::log_event("client_skip", "daemon", defaults::text("msg.client_skip_slow"));
        crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, "client:slow_marker", defaults::text("msg.client_skip_slow"));
        return None;
    }
    let sock = paths::socket();
    wait_marker(true);
    // the ack protocol only with a daemon that announced it (an older one would wait for an end-of-stream that never comes)
    let ack = defaults::num("wire.ack") == 1 && crate::wire::caps_path().exists();
    let exchange = exchange_for(&sock, payload, cfg.deadline, if bypass { risky_window(cfg.deadline) } else { wait_window(cfg.deadline) }, ack);
    let queue_idle = matches!(exchange, Exch::QueueIdle(_));
    match exchange {
        Exch::Reply(Kind::Ok, body) => {
            if !hold_wait_on_ok {
                wait_marker(false);
            }
            clear_daemon_down_marker();
            clear_slow_streak();
            Some(body)
        }
        Exch::Reply(kind, _) => {
            // a completed valid reply (BUSY / ERR) is not a slow one: the streak counts consecutive slow replies only
            clear_slow_streak();
            note_non_ok(kind);
            None
        }
        Exch::Failed(why) => {
            wait_marker(false);
            note_unavailable();
            // the spawn lock is taken only when no daemon holds the singleton lock: no daemon process is there, provably gone
            let tripped = health::crashloop_tripped(cfg);
            let spawn = if tripped { None } else { spawn_lock_if_absent(&sock) };
            // the call that trips the latch is held as the later ones are, whether or not the daemon is provably gone
            if tripped {
                hold_tripping_call(cfg);
                // Without a durable pause, a down marker or open breaker would
                // pass the retry before it could reconsider the crash evidence.
                health::crashloop_remaining()?;
            }
            let down = mark_unusable(&sock, &why, "failed", spawn.is_some().then_some("no_lock_holder"));
            if let Some(_spawn_lock) = spawn
                && start_daemon(false, &why).is_none()
                && !down
            {
                mark_daemon_down(&why, "spawn"); // no daemon is coming: really down
            }
            health::breaker_failure(cfg, &why);
            None
        }
        Exch::QueueIdle(why) | Exch::Slow(why) => {
            // nothing came within the whole window, but the daemon may have processed the request already: running the Node
            // hooks too would count the call twice, so this call fails open (the unavailable path), never to Node
            wait_marker(false);
            note_unavailable();
            health::log_event("client_slow", "daemon", &why);
            // #910: the same continuous-run cap as a failed exchange, on every late reply (each one holds a risky guard call, and a
            // single session's late replies may never trip the streak): a daemon that stays slow past client.load_hold_max_ms with
            // no OK reply is treated as down and this call passes, so it cannot hold risky calls forever
            // Fresh idle beats are also consistent with a queued request: a deep queue is no reason to mark the daemon down at the usual cap,
            // but a queue that outlasts client.queue_hold_max_ms is stuck, and the call passes (#1257). Keep the slow-streak backoff meanwhile.
            let capped = if queue_idle { queue_hold_expired() } else { load_hold_expired() };
            if capped {
                clear_slow_streak();
                mark_daemon_down(&why, "hold_expired");
            } else {
                LAST_SLOW.set(true);
                if slow_streak_tripped() {
                    mark_daemon_slow(&why, "slow_streak"); // loaded: later clients skip it, a risky guard call is held meanwhile (#901)
                }
            }
            None
        }
        Exch::Hung(why, confirmed) => {
            // stopped or wedged, not slow: this call gets no verdict and the daemon is skipped until the marker expires (#905: the
            // slow marker while its process is there, so risky calls are held; the down marker only once it is gone). A first
            // stale sample only raises a suspicion; the first call after the marker that finds the same heartbeat still
            // unchanged confirms it, and the daemon is replaced (the new one clears the marker). The marker comes first,
            // so a client cut off mid-way still leaves it; the wait marker stays until the replacement is done, so the
            // wrapper's watchdog does not cut it off (single-flight: one call pays it).
            note_unavailable();
            clear_slow_streak();
            health::log_event("client_hung", "daemon", &why);
            mark_unusable(&sock, &why, "hung", None);
            match confirmed.then(|| replace_hung_daemon(cfg, &why)) {
                Some(Some(true)) => clear_daemon_down_marker(),
                // the replacement tripped (or met) the crash-loop latch: this call is held as the later ones are, not passed
                Some(None) => {
                    hold_tripping_call(cfg);
                    if health::crashloop_remaining().is_none() {
                        clear_daemon_down_marker();
                    }
                }
                _ => {}
            }
            wait_marker(false);
            None
        }
        Exch::Absent => {
            if health::crashloop_tripped(cfg) {
                wait_marker(false);
                note_unavailable();
                hold_tripping_call(cfg);
                return None;
            }
            // a guard call waits only for a daemon that is really starting; with spawning disabled (no daemon will come) it keeps
            // the unavailable contract: fail open, run no hooks
            let wait = GUARD_CALL.get() || matches!(cold, ColdStart::WaitForReady);
            if !wait || defaults::env_var("nospawn").is_some() {
                let r = absent_unguarded(&sock, payload, cfg, !matches!(cold, ColdStart::Brief));
                // no daemon will come for a guard call: the engine cannot answer, so a hold-class call is held, the rest pass (#885)
                if r.is_none() && GUARD_CALL.get() {
                    LAST_SLOW.set(true);
                }
                return r;
            }
            absent_guarded(&sock, payload, cfg, hold_wait_on_ok, &Starter::real())
        }
    }
}

/// A guard or a dispatch.cold_wait_events call found no listener and spawning is allowed. Only the transport is shared:
/// dispatch still applies the event's own failure policy. The call that takes the
/// spawn lock starts it; a call that finds the lock held finds it being started by another call. Both wait for it to answer within
/// `client.cold_guard_wait_ms` (the wait marker stays, so the wrapper's watchdog grants the slow window), then send the request once,
/// on one connection, for what is left of the slow window (`wait_window`): one absolute budget, so the call never outlives the
/// wrapper's watchdog. A call that gave up at once answered nothing, so every guard hook arriving while a daemon (re)started was an
/// allow, a lost block. A start that fails (the spawn fails, or the daemon never answers in time) ends the call on the unavailable
/// path exactly as before: fail open, the spawn failure also marks the daemon down. The request is not
/// sent under the ack protocol: the new daemon queues the whole burst of calls that waited with it, so a request can sit
/// unacknowledged past `wire.ack_timeout_ms`, and the ack protocol would resend it and then give up; one connection is never resent,
/// so never judged twice.
fn absent_guarded(sock: &Path, payload: &[u8], cfg: &ClientConfig, hold_wait_on_ok: bool, starter: &Starter) -> Option<String> {
    let start = Instant::now();
    // the spawn lock is held until this call's wait ends, so the calls arriving meanwhile wait instead of spawning again
    let mut asked = false;
    let (spawn_guard, mut child) = match spawn_lock_try(sock) {
        Ok(lock) => {
            let Some(child) = start_daemon_with(true, "absent", starter) else {
                wait_marker(false);
                note_unavailable();
                // a daemon that cannot start gives no verdict: this guard call in a hold class is held (#885); later calls see the
                // down marker, which passes them, so a broken install never blocks every push
                LAST_SLOW.set(true);
                mark_daemon_down("spawn", "spawn");
                return None;
            };
            // `Some(None)`: the service manager accepted the ask, so the supervised daemon is on its way; this call waits for it
            // below instead of starting a second, unsupervised one
            asked = child.is_none();
            (Some(lock), child)
        }
        // the lock file cannot be created (an unwritable state directory, no descriptors, a full disk): no call can start a daemon
        // here, so nothing is coming to wait for. The engine cannot answer, which is not a verdict: a guard call in a hold class
        // (dispatch.capacity_hold) is held, anything else passes, on the plain hook verb and the dispatcher alike (#885)
        Err(NoSpawnLock::Unusable(kind)) => {
            wait_marker(false);
            note_unavailable();
            LAST_SLOW.set(true);
            health::log_event("client_down", "daemon", &format!("spawn_lock:{kind:?}"));
            return None;
        }
        // another call is starting a daemon, or one holds the singleton lock: wait for it below
        Err(NoSpawnLock::Taken) => (None, None),
    };
    let window = wait_window(cfg.deadline);
    let cold_wait = defaults::millis("client.cold_guard_wait_ms").min(window);
    let ctl = defaults::millis("client.ctl_timeout_ms");
    let grace = defaults::millis("units.kickstart_grace_ms").min(cold_wait);
    while start.elapsed() < cold_wait {
        if let Some(Ok(Some(st))) = child.as_mut().map(|c| c.try_wait()) {
            use std::os::unix::process::ExitStatusExt;
            if let Some(sig) = st.signal() {
                health::log_event("start_fail", &format!("sig{sig}"), defaults::text("msg.log_daemon_killed"));
                health::record_failure("start_fail", &format!("sig{sig}"), defaults::text("msg.log_daemon_killed"));
            }
            child = None; // it exited (another daemon holds the singleton, or it died): keep asking the socket
        }
        // only readiness is polled here, never longer than the budget left
        let probe = ctl.min(cold_wait.saturating_sub(start.elapsed()));
        let up = !probe.is_zero() && matches!(exchange(sock, b"CTL ping\n", probe), Exch::Reply(Kind::Ok, ref b) if b.starts_with("pong "));
        if up {
            drop(spawn_guard);
            if asked {
                health::log_event(defaults::text("units.kickstart_log_kind"), defaults::text("units.kickstart_ok"), "");
                clear_supervisor_unhealthy();
            }
            let left = window.saturating_sub(start.elapsed());
            return match exchange_for(sock, payload, cfg.deadline.min(left), left, false) {
                Exch::Reply(Kind::Ok, body) => {
                    if !hold_wait_on_ok {
                        wait_marker(false);
                    }
                    clear_daemon_down_marker();
                    Some(body)
                }
                Exch::Reply(kind, _) => {
                    wait_marker(false);
                    note_non_ok(kind);
                    None
                }
                _ => {
                    wait_marker(false);
                    note_unavailable();
                    // A successful readiness probe proves no guard decision. Keep the
                    // capacity policy for a dropped or late first request too.
                    LAST_SLOW.set(true);
                    health::log_event("client_down", "daemon", "cold_start");
                    None
                }
            };
        }
        if asked && start.elapsed() >= grace {
            // the service manager accepted the ask and nothing answered within the grace: it is not bringing the daemon up. This
            // call starts one itself within what is left of the window, and later calls do the same until the marker expires. The
            // singleton lock keeps it to one daemon: whichever starts second finds the lock held, says so and exits 0 (the unit's
            // KeepAlive leaves a clean exit alone). The miss is its own count; it is never a daemon start or a crash.
            asked = false;
            health::log_event(defaults::text("units.kickstart_log_kind"), defaults::text("units.kickstart_miss"), "");
            mark_supervisor_unhealthy();
            if child.is_none() {
                health::log_event(defaults::text("units.kickstart_log_kind"), defaults::text("units.kickstart_fallback"), "");
                health::log_event("client_spawn_attempt", "singleflight", "kickstart_miss");
                child = (starter.spawn)();
            }
        }
        std::thread::sleep(defaults::millis("client.cold_guard_poll_ms").min(cold_wait.saturating_sub(start.elapsed())));
    }
    if asked {
        // grace as long as the whole wait: no time was left to start one; same miss
        health::log_event(defaults::text("units.kickstart_log_kind"), defaults::text("units.kickstart_miss"), "");
        mark_supervisor_unhealthy();
    }
    wait_marker(false);
    note_unavailable();
    // a daemon that is starting but not up within the wait is load (a loaded machine starts it slowly), not a broken install (a
    // failed spawn returned above): a guard call in a hold class (dispatch.capacity_hold) is held, as for a late reply
    LAST_SLOW.set(true);
    health::log_event("client_down", "daemon", "cold_start");
    None
}

/// No daemon listens and the call is not a guard event's: start one and answer at once (prompts and advisories never wait; with `answer_now`
/// the call gets no answer). Otherwise the call waits `client.cold_start_wait_ms` for the new daemon.
fn absent_unguarded(sock: &Path, payload: &[u8], cfg: &ClientConfig, answer_now: bool) -> Option<String> {
    wait_marker(false);
    note_unavailable();
    let _spawn_lock = spawn_lock_if_absent(sock)?;
    let Some(mut child) = start_daemon(false, "absent") else {
        mark_daemon_down("spawn", "spawn");
        return None;
    };
    if answer_now {
        return None; // no answer for this call (the caller lets it through); the daemon is up for the next one
    }
    let start = Instant::now();
    let cold_wait = defaults::millis("client.cold_start_wait_ms");
    while start.elapsed() < cold_wait {
        if let Some(Ok(Some(st))) = child.as_mut().map(|c| c.try_wait()) {
            use std::os::unix::process::ExitStatusExt;
            if let Some(sig) = st.signal() {
                health::log_event("start_fail", &format!("sig{sig}"), defaults::text("msg.log_daemon_killed"));
                health::record_failure("start_fail", &format!("sig{sig}"), defaults::text("msg.log_daemon_killed"));
            }
            ping(sock)?;
        }
        if let Exch::Reply(Kind::Ok, body) = exchange(sock, payload, cfg.deadline) {
            return Some(body);
        }
        std::thread::sleep(defaults::millis("client.cold_start_poll_ms"));
    }
    health::log_event("client_down", "daemon", "cold_start");
    None
}

/// End a hung daemon and start a new one; true once the new one is started. Single-flight (the spawn lock) and gated by the
/// crash-loop rule. Signalled only when every check holds: the heartbeat still names the singleton lock holder, is still stale,
/// and is still the exact one a confirmed suspicion held unchanged for `client.heartbeat_confirm_ms`; it belongs to this
/// instance (state dir); the pid is this engine's daemon process; and the operating system still reports the start time and
/// executable the heartbeat recorded (the same process generation, not a reused pid). The heartbeat and the generation are
/// read again after the process probe, immediately before the signal ([`crate::procid::signal_verified`]: a pidfd on Linux).
/// Anything else is spared and logged. SIGKILL, because a stopped process acts on nothing else.
fn replace_hung_daemon(cfg: &ClientConfig, why: &str) -> Option<bool> {
    if health::crashloop_tripped(cfg) {
        return None;
    }
    Some(replace_hung_daemon_inner(why))
}

fn replace_hung_daemon_inner(why: &str) -> bool {
    let Some(_spawn_lock) = spawn_lock() else { return false };
    // R0 second path: a starved machine makes a working daemon's heartbeat old too; the kill bound stretches with the load as the
    // watchdog's do, and the kill leaves a tombstone so the reap does not log it as a crash when the load caused it
    let load = crate::loadscale::per_core();
    let stale = Duration::from_millis(crate::loadscale::scale(defaults::num("client.heartbeat_stale_ms"), health::watchdog_factor(load)));
    let still_hung = |hb: &health::Heartbeat| hb.age > stale && health::hang_confirmed(hb);
    let Some(hb) = health::heartbeat_of_lock_holder().filter(|hb| still_hung(hb)) else { return false };
    let pid = hb.pid;
    health::note_hung_kill(pid, load);
    let unchanged = || health::heartbeat_of_lock_holder().is_some_and(|now| now.ident == hb.ident && now.mtime_ns == hb.mtime_ns && still_hung(&now));
    let killed = pid != std::process::id()
        && hb.generation().is_some()
        && health::pid_is_engine(pid)
        // The slow OS reads (`names_running`) go first and the heartbeat re-read is the LAST step before the signal. Read-then-signal
        // cannot be made atomic (no handle ties a heartbeat read to a delivery); the residual is acceptable because a live daemon
        // that recovers from a confirmed stall of at least `client.heartbeat_confirm_ms` must beat again within microseconds of
        // running, and the client must be descheduled exactly across that moment.
        && crate::procid::signal_verified(pid, libc::SIGKILL, || hb.names_running() && unchanged());
    if !killed {
        health::clear_hung_kill(); // the daemon lives on: a later death of its own must not be read as this kill
        health::log_event("client_hung_spared", "daemon", &defaults::render("msg.log_hung_spared", &[("pid", &pid), ("why", &why)]));
        return false;
    }
    health::clear_hang_suspicion();
    health::log_event("client_hung_kill", "daemon", &defaults::render("msg.log_hung_kill", &[("pid", &pid), ("why", &why)]));
    start_daemon(false, why).is_some()
}

/// Log a client-side failure; the state dir may not exist yet (no daemon ever ran here), and the event must still be on record.
fn log_fallback(kind: &str, code: &str, detail: &str) {
    crate::discard::harmless(crate::limits::ensure_private_dir(&paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event(kind, code, detail);
}

/// What an OK reply body means: exact bytes, an exit-2 block, or plain stdout. `None` when the body claims to be exact
/// bytes but does not parse as such: a damaged verdict must never reach the host as plain stdout (an allow), so the caller
/// treats the call as one without a verdict.
fn reply_outcome(body: String) -> Option<Outcome> {
    if let Some(j) = body.strip_prefix(crate::hookio::EXACT) {
        let x = serde_json::from_str::<(i32, String, String)>(j).ok()?;
        return Some(Outcome { out: x.1, code: x.0, err: x.2 });
    }
    if let Some(reason) = body.strip_prefix(crate::hookio::EXIT2) {
        return Some(Outcome { out: String::new(), code: 2, err: reason.to_string() });
    }
    Some(Outcome { out: body, code: 0, err: String::new() })
}

fn event_from_lossy(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    if let Ok(p) = serde_json::from_str::<serde_json::Value>(&text) {
        return crate::hookio::event_of(&p).map(str::to_owned);
    }
    event_from_prefix(&text)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    i
}

fn string_end(bytes: &[u8], i: usize) -> Option<usize> {
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    let mut esc = false;
    for (off, b) in bytes[i + 1..].iter().enumerate() {
        if esc {
            esc = false;
        } else if *b == b'\\' {
            esc = true;
        } else if *b == b'"' {
            return Some(i + 1 + off + 1);
        }
    }
    None
}

fn skip_value(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    loop {
        match bytes.get(i).copied() {
            Some(b'"') => i = string_end(bytes, i)?,
            Some(b'{' | b'[') => {
                depth += 1;
                i += 1;
            }
            Some(b'}' | b']') if depth > 0 => {
                depth -= 1;
                i += 1;
            }
            Some(b',' | b'}') if depth == 0 => return Some(i),
            Some(_) => i += 1,
            None => return None,
        }
    }
}

fn best_event(keys: &[&str], found: &[(String, String)]) -> Option<String> {
    keys.iter().find_map(|want| found.iter().find(|(key, _)| key == want).map(|(_, value)| value.clone()))
}

fn event_from_prefix(text: &str) -> Option<String> {
    let keys = defaults::list("hook.event_keys");
    let bytes = text.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut found: Vec<(String, String)> = Vec::new();
    loop {
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b'}') {
            break;
        }
        let key_end = match string_end(bytes, i) {
            Some(key_end) => key_end,
            None => return best_event(&keys, &found),
        };
        let key: String = match serde_json::from_str(&text[i..key_end]).ok() {
            Some(key) => key,
            None => return best_event(&keys, &found),
        };
        i = skip_ws(bytes, key_end);
        if bytes.get(i) != Some(&b':') {
            return best_event(&keys, &found);
        }
        i = skip_ws(bytes, i + 1);
        if keys.iter().any(|k| k == &key) {
            let value_end = match string_end(bytes, i) {
                Some(value_end) => value_end,
                None => return best_event(&keys, &found),
            };
            let value = match serde_json::from_str(&text[i..value_end]).ok() {
                Some(value) => value,
                None => return best_event(&keys, &found),
            };
            found.push((key, value));
            i = value_end;
        } else {
            i = match skip_value(bytes, i) {
                Some(i) => i,
                None => return best_event(&keys, &found),
            };
        }
        if bytes.get(i) == Some(&b',') {
            i += 1;
        }
    }
    best_event(&keys, &found)
}

/// Core of `engine hook`. Pure of process exit.
pub fn run(raw: &str) -> Outcome {
    run_bytes(raw.as_bytes().to_vec(), false, false)
}

/// Core of `engine hook` for raw stdin bytes. `unaskable` means the client cannot safely ask the engine (invalid UTF-8, a capped
/// read, or a stdin read error); `fail_closed_unavailable` then blocks (exit 2) instead of letting the call through.
fn run_bytes(raw: Vec<u8>, unaskable: bool, fail_closed_unavailable: bool) -> Outcome {
    if raw.is_empty() && !unaskable {
        return Outcome { out: String::new(), code: 0, err: String::new() };
    }
    let cfg = ClientConfig::from_env();
    // Fail fast: an engine that cannot answer is no verdict, so hook callers fail open instead of waiting.
    let event_name = event_from_lossy(&raw);
    set_call_event(event_name.as_deref().unwrap_or_default());
    arm_risky_call(event_name.as_deref(), std::str::from_utf8(&raw).unwrap_or_default());
    let text = std::str::from_utf8(&raw).ok();
    if !unaskable && let Some(raw) = text {
        // a guard event's call waits for a daemon that is still starting (client.cold_guard_wait_ms) instead of being answered with
        // nothing, as the dispatcher's own ask does (ask_daemon_for): unmarked, a cold start passed every guard call, a force push too,
        // with one notice per session and silently after it (#885)
        set_guard_call(event_name.as_deref().is_some_and(guarded));
        let body = engine_attempt(raw, &cfg);
        set_guard_call(false);
        if let Some(body) = body
            && let Some(o) = reply_outcome(body)
        {
            return o;
        }
        // read before take_non_ok_reply, which does not clear it
        let busy = take_busy_reply();
        let non_ok_reply = take_non_ok_reply();
        let unavailable = take_unavailable() || fail_open_unavailable();
        // a BUSY reply (the daemon shed the request: a full queue or a rate limit) is no capacity, not a failed check: a guard event
        // follows the capacity failure mode, as a daemon that did not answer in time does, never each check's failure policy
        if busy
            && let Some(ev) = event_name.as_deref().filter(|ev| guarded(ev))
            && crate::capcore::capacity_open()
        {
            if let Some(held) = serde_json::from_str::<serde_json::Value>(raw).ok().and_then(|p| crate::capcore::capacity_held(ev, &p)) {
                return held;
            }
            let why_key = crate::capcore::capacity_why_key();
            crate::capcore::capacity_pass(ev, defaults::text(why_key));
            return Outcome { out: env_advisory_output(raw, "").unwrap_or_default(), code: 0, err: unreachable_notice_why(raw, Some(ev), why_key) };
        }
        // a daemon that was there but late (load) passes a guard call like a BUSY one: a call in a hold class is held, never let through
        if take_slow()
            && let Some(ev) = event_name.as_deref().filter(|ev| guarded(ev))
            && (crate::capcore::capacity_open() || crate::capcore::crashloop_paused())
            && let Some(held) = serde_json::from_str::<serde_json::Value>(raw).ok().and_then(|p| crate::capcore::capacity_held(ev, &p))
        {
            return held;
        }
        if !non_ok_reply && unavailable && raw.len() as u64 <= defaults::num("daemon.max_request") {
            return Outcome { out: env_advisory_output(raw, "").unwrap_or_default(), code: 0, err: unreachable_notice(raw, event_name.as_deref()) };
        }
    }
    let advisory_raw = if unaskable { None } else { text.map(str::to_owned) };
    let mut o = if unaskable && fail_closed_unavailable {
        Outcome { out: String::new(), code: 2, err: defaults::text("msg.client_unavailable").into() }
    } else if unaskable {
        Outcome { out: String::new(), code: 0, err: defaults::text("msg.client_unavailable").into() }
    } else if let Some(ev) = event_name.as_deref().filter(|ev| guarded(ev)) {
        // the engine answered with no verdict (a healthy negative reply): the event's configured failure mode answers
        let why = defaults::text("msg.client_no_verdict");
        log_fallback("no_verdict", "none", why);
        no_node_answer(ev, None, "infra", why).unwrap_or(Outcome { out: String::new(), code: 0, err: String::new() })
    } else {
        Outcome { out: String::new(), code: 0, err: String::new() }
    };
    // We are running on the built-in checks: tell the agent once per session if the engine is in a known-bad state.
    if o.code == 0
        && paths::dir().join(defaults::text("files.failure")).exists()
        && let Some(raw) = advisory_raw
        && let Some(m) = advisory_output(&raw, o.out.trim())
    {
        o.out = m;
    }
    o
}

fn advisory_output(raw: &str, existing: &str) -> Option<String> {
    if !paths::dir().join(defaults::text("files.failure")).exists() {
        return None;
    }
    let p: serde_json::Value = serde_json::from_str(raw).ok()?;
    let session = p["session_id"].as_str().unwrap_or("-");
    let event = crate::hookio::event_of(&p).unwrap_or("");
    health::advisory(session).and_then(|text| health::merge_advisory(event, existing, &text))
}

fn env_advisory_output(raw: &str, existing: &str) -> Option<String> {
    let f: serde_json::Value = std::fs::read_to_string(state_file("failure")).ok().and_then(|s| serde_json::from_str(&s).ok())?;
    if f["class"] != "env" || health::now_ms().saturating_sub(f["ts"].as_u64().unwrap_or(0)) > defaults::num("health.advisory_ttl_ms") {
        return None;
    }
    advisory_output(raw, existing)
}

/// `engine hook`: read stdin, print the result and exit with its code (0 when the engine answered or could not).
pub fn hook_main(args: &[String]) -> i32 {
    // #969: the hook call waits on the daemon's answer; on a loaded machine it runs in the daemon's QoS class (daemon.qos)
    crate::qos::apply_self("client");
    let res = std::panic::catch_unwind(|| {
        let max = defaults::num("client.max_stdin");
        let mut raw = Vec::new();
        let mut stdin = std::io::stdin();
        let read = stdin.by_ref().take(max + 1).read_to_end(&mut raw);
        let cap_hit = raw.len() as u64 > max;
        let unaskable = read.is_err() || cap_hit || std::str::from_utf8(&raw).is_err();
        // a stdin I/O error is an internal fault and fails open; an oversize or non-UTF-8 payload is deliberate and stays fail-closed on guards
        let fail_closed_unavailable = unaskable && read.is_ok() && event_from_lossy(&raw).is_none_or(|event| guarded(&event));
        let started = std::time::Instant::now();
        let o = run_bytes(raw, unaskable, fail_closed_unavailable);
        ah_core::debug_log!(
            "client/hook",
            defaults::render("msg.dbg_hook", &[("code", &o.code), ("out", &o.out.len()), ("err", &o.err.len()), ("us", &started.elapsed().as_micros())])
        );
        if !o.err.is_empty() {
            let mut se = std::io::stderr();
            crate::discard::harmless(se.write_all(o.err.as_bytes())); // keep: a closed pipe leaves nobody to tell
            crate::discard::harmless(se.flush()); // keep: best effort, fail-open
        }
        if !o.out.is_empty() {
            let mut so = std::io::stdout();
            crate::discard::harmless(so.write_all(o.out.as_bytes())); // keep: a closed pipe leaves nobody to tell
            if !o.out.ends_with('\n') {
                crate::discard::harmless(so.write_all(b"\n")); // keep: a closed pipe leaves nobody to tell
            }
            crate::discard::harmless(so.flush()); // keep: a closed pipe leaves nobody to tell
        }
        finish_ack();
        record_hook_outcome(&o)
    });
    res.unwrap_or_else(|_| panic_code(args))
}

/// The exit code after a panic in [`hook_main`]: an internal client error fails open (exit 0) and says why in the health log;
/// it never blocks the session and never starts the Node hooks (their run is not bounded by the client deadline). Every read
/// is guarded: the panic may have come from the defaults or the log itself.
fn panic_code(_args: &[String]) -> i32 {
    crate::discard::harmless(std::panic::catch_unwind(|| {
        health::log_event("client_panic", "panic", defaults::text("msg.log_client_panic"));
    })); // keep: a failing log must not turn the fail-open into a second panic
    0
}

// ---- the answer of a path the engine cannot decide (moved down from `dispatch` so the thin client reaches it without a back-edge) ----

/// True for an event whose hooks can block: a deferral there fails closed.
pub fn guarded(event: &str) -> bool {
    defaults::list("dispatch.guard_events").contains(&event)
}

/// Log a deferral (no answer, with its reason) in the event log; the state dir may not exist yet.
pub fn log_unanswered(event: &str, why: &str) {
    // the state dir may not exist yet (no daemon ever ran here); the deferral must still be on record
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_defer", event, &defaults::render("dispatch.msg_defer", &[("why", &why)]));
}

/// `dispatch::fail_closed` with the payload at hand. On Stop and SubagentStop the block is bounded ([`stoploop`]): `stop_hook_active`
/// true, or too many consecutive blocks in the session, fails OPEN with a log and a note, because a block there that can
/// never clear keeps the agent from finishing.
pub fn closed(event: &str, payload: Option<&serde_json::Value>, why: &str) -> Outcome {
    log_unanswered(event, why);
    if stoploop::is_stop_event(event)
        && let stoploop::Verdict::Open(note) = stoploop::judge(event, payload, why)
    {
        health::log_event("dispatch_stop_open", event, &note);
        return Outcome { out: String::new(), code: 0, err: format!("{note}\n") };
    }
    let key = if stoploop::is_stop_event(event) { "dispatch.msg_fail_closed_stop" } else { "dispatch.msg_fail_closed" };
    Outcome { out: String::new(), code: 2, err: format!("{}\n", defaults::render(key, &[("event", &event), ("why", &why)])) }
}

pub use crate::capcore::path_open;

/// The answer of a path the engine cannot decide (`path`: `budget`, `infra` or `panic`). An event that cannot block skips its
/// hooks (logged, counted, one stderr line); a guard event follows `dispatch.failure_mode` for the path: `closed` blocks
/// ([`closed`], bounded on Stop), `open` lets the call through with a loud stderr line. Every answer is logged and counted
/// in telemetry as the `dispatcher-<path>` hook. Always `Some` (the launcher client still calls it as an `Option`).
pub fn no_node_answer(event: &str, payload: Option<&serde_json::Value>, path: &str, why: &str) -> Option<Outcome> {
    crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, &format!("dispatch:{path}"), &format!("{event}: {why}"));
    use crate::telemetry::event::Outcome as T;
    let guard = guarded(event);
    let closed_mode = guard && !path_open(path);
    let (kind, outcome, msg) = if !guard {
        ("dispatch_no_node_skipped", T::Skip, "dispatch.msg_no_node_skipped")
    } else if closed_mode {
        ("dispatch_no_node_closed", T::Block, "")
    } else {
        ("dispatch_no_node_open", T::Allow, "dispatch.msg_no_node_open")
    };
    crate::telemetry::emit::event(crate::telemetry::emit::no_node_path(path, event, outcome));
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event(kind, event, &defaults::render("dispatch.msg_no_node_event", &[("path", &path), ("why", &why)]));
    if closed_mode {
        return Some(closed(event, payload, why));
    }
    Some(Outcome { out: String::new(), code: 0, err: format!("{}\n", defaults::render(msg, &[("event", &event), ("why", &why)])) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::Exact;

    /// T-355: a started daemon's stderr goes to the file the starter hands over (not the null device), and the child is returned,
    /// so a start that dies at once shows its exit code and its last words.
    #[test]
    fn a_captured_spawn_writes_the_childs_stderr_to_the_given_file_and_returns_the_child() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::testtmp::path(format!("ah-client-capture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("dies");
        std::fs::write(&exe, "#!/bin/sh\necho \"boom: $*\" >&2\npwd -P >&2\nexit 3\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = dir.join("stderr.log");
        let file = std::fs::File::create(&log).unwrap();
        let child = spawn_daemon_capture(Ok(exe), None, "routine", Some(file));
        if defaults::env_var("nospawn").is_some() {
            assert!(child.is_none(), "the no-spawn switch still wins");
            return;
        }
        let status = child.expect("the child is returned").wait().unwrap();
        assert_eq!(status.code(), Some(3));
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.contains("boom:") && text.contains(defaults::text("health.serve_arg")) && text.contains("routine"), "{text}");
        // This stand-in sees the pre-gate cwd. schedule.rs checks that the
        // authorized daemon subsequently runs in its own home.
        let caller = std::env::current_dir().unwrap().canonicalize().unwrap();
        assert_eq!(text.lines().last(), caller.to_str(), "serve must resolve the initiating workspace");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent dir is the goal state
    }

    #[test]
    fn the_wait_marker_is_one_plain_empty_file_with_no_temp_file_left() {
        let dir = crate::testtmp::path(format!("ah-client-marker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("wait");
        create_marker(&marker).unwrap();
        create_marker(&marker).unwrap(); // a second call over an existing marker is fine
        assert_eq!(std::fs::metadata(&marker).unwrap().len(), 0);
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "no temp file next to the marker: {names:?}");
        assert!(create_marker(&dir.join("no-such-dir").join("wait")).is_err(), "a failure is reported to the caller, which logs it");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn only_a_missing_socket_means_no_daemon() {
        // review finding 18: any stat error read as "no daemon" (and started a second one); only ENOENT does now
        let dir = crate::testtmp::path(format!("ah-client-stat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        assert!(matches!(exchange_inner(&dir.join("absent.sock"), b"CTL ping\n", Duration::from_millis(200), Duration::from_millis(200)), Exch::Absent));
        // a path through a regular file: ENOTDIR, a broken install, not an absent daemon
        let r = exchange_inner(&file.join("e.sock"), b"CTL ping\n", Duration::from_millis(200), Duration::from_millis(200));
        assert!(matches!(r, Exch::Failed(_)), "{r:?}");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn a_reply_written_and_closed_after_the_first_read_timeout_is_still_delivered() {
        // macOS: re-arming SO_RCVTIMEO on a socket the daemon already closed is EINVAL; that must not drop the readable reply
        let dir = crate::testtmp::path(format!("ah-client-late-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut req = Vec::new();
            c.read_to_end(&mut req).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            std::io::Write::write_all(&mut c, &frame::encode(Kind::Ok, "late-ok")).unwrap();
        }); // dropping `c` closes the socket right after the write
        GATE_OFF.set(true); // this fake daemon writes no heartbeat; the gate has its own tests
        let r = exchange_inner(&sock, b"CTL ping\n", Duration::from_millis(150), Duration::from_secs(5));
        GATE_OFF.set(false);
        h.join().unwrap();
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
        assert!(matches!(&r, Exch::Reply(Kind::Ok, b) if b == "late-ok"), "{r:?}");
    }

    // A full request socket on a live connection is capacity pressure. It must not
    // report a broken daemon, in either wire format, or restart the write budget.
    #[test]
    fn request_backpressure_expires_as_slow_in_both_protocols() {
        let _st = KickState::new("pressure");
        let dir = scratch("full");
        let mut payload = b"V 0.1.0\nE {}\n".to_vec();
        payload.resize(4 * 1024 * 1024, b'x');
        for ack in [false, true] {
            let sock = dir.join(format!("{ack}.sock"));
            let _listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
            let limit = Duration::from_millis(250);
            let start = Instant::now();
            let window = Duration::from_secs(5);
            let r = if ack { exchange_ack(&sock, &payload, limit, window) } else { exchange_inner(&sock, &payload, limit, window) };
            assert!(matches!(r, Exch::Slow(_)), "ack={ack}: {r:?}");
            assert!(start.elapsed() >= limit && start.elapsed() < Duration::from_secs(3));
        }
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: scratch sockets
    }

    #[test]
    fn request_backpressure_resumes_partial_writes_without_replaying_bytes() {
        let dir = scratch("drain");
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let payload: Vec<_> = (0..=250u8).cycle().take(4 * 1024 * 1024).collect();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            // Keep the send buffer full for more than one write timeout.
            std::thread::sleep(defaults::millis("client.heartbeat_poll_ms") * 3);
            let mut req = Vec::new();
            c.read_to_end(&mut req).unwrap();
            c.write_all(&frame::encode(Kind::Ok, "received")).unwrap();
            req
        });
        let limit = Duration::from_secs(5);
        let r = exchange_inner(&sock, &payload, limit, limit);
        assert!(matches!(&r, Exch::Reply(Kind::Ok, body) if body == "received"), "{r:?}");
        assert!(h.join().unwrap() == payload, "request changed under backpressure");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: scratch sockets
    }

    /// The tests below share the process-wide pending ack.
    static ACK_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn scratch(tag: &str) -> PathBuf {
        let dir = crate::testtmp::path(format!("ah-ack-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Read a tagged request off `c` the way the daemon does (head line, then the announced body length); the head line is returned.
    fn read_tagged(c: &mut UnixStream) -> String {
        let mut buf = Vec::new();
        let mut one = [0u8; 1];
        while !buf.ends_with(b"\n") {
            c.read_exact(&mut one).unwrap();
            buf.push(one[0]);
        }
        let head = String::from_utf8(buf).unwrap();
        let mut body = vec![0u8; crate::wire::announced_len(head.trim_end()).expect("an ack-mode head announces its length")];
        c.read_exact(&mut body).unwrap();
        head
    }

    fn read_res(c: &mut UnixStream) -> crate::wire::ClientPhases {
        let mut line = Vec::new();
        let mut one = [0u8; 1];
        while !line.ends_with(b"\n") {
            c.read_exact(&mut one).unwrap();
            line.push(one[0]);
        }
        crate::wire::parse_ack_res(&String::from_utf8(line).unwrap()).expect("ACK(res)")
    }

    // Re-exec this test to hold the same exclusive lock as a trim. A thread
    // in the client process is not an independent flock owner on every host.
    #[test]
    fn a_log_trim_cannot_cost_an_acked_block() {
        if let Some(lock) = std::env::var_os("AH_TEST_TRIM_LOCK") {
            let f = std::fs::File::create(lock).unwrap();
            assert!(health::flock(&f, libc::LOCK_EX));
            std::fs::write(std::env::var_os("AH_TEST_TRIM_READY").unwrap(), b"locked").unwrap();
            crate::discard::harmless(std::io::stdin().read(&mut [0])); // keep: only waits for the parent to close stdin
            return;
        }
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let state = KickState::new("trim");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let lock = paths::lock_for(&paths::dir().join(health::log_name()));
        let ready = state.dir.join("ready");
        let mut trim = Command::new(std::env::current_exe().unwrap())
            .arg("a_log_trim_cannot_cost_an_acked_block")
            .env("AH_TEST_TRIM_LOCK", &lock)
            .env("AH_TEST_TRIM_READY", &ready)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !ready.exists() {
            assert!(trim.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        let pid = std::process::id();
        std::fs::write(paths::lock_for(&sock), pid.to_string()).unwrap();
        crate::atomic::write(state_file("heartbeat"), format!("{pid}\nstart\nexe\ndir\n0000000000\n")).unwrap();
        assert!(health::heartbeat_of_lock_holder().is_some());
        let deadline = Duration::from_millis(200);
        let window = Duration::from_millis(1400);
        let peer = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            c.set_read_timeout(Some(window * 2)).unwrap();
            read_tagged(&mut c);
            c.write_all(&crate::wire::ack_req(1)).unwrap();
            std::thread::sleep(deadline * 2);
            let mut data = crate::wire::fail_open_line("deadline_cut", "advice", "123-4", "other");
            data.extend(frame::encode(Kind::Ok, &format!("{}held", crate::hookio::EXIT2)));
            c.write_all(&data).unwrap();
            c
        });
        let begin = Instant::now();
        let result = exchange_for(&sock, b"D 0.1.0\n{}\n{}", deadline, window, true);
        let took = begin.elapsed();
        drop(trim.stdin.take());
        assert!(trim.wait().unwrap().success());
        let mut conn = peer.join().unwrap();
        assert!(
            matches!(&result,Exch::Reply(Kind::Ok,body) if reply_outcome(body.clone()).is_some_and(|o| o.code==2 && o.err=="held")),
            "lost block after {took:?}: {result:?}"
        );
        assert!(took < window, "late block: {took:?}");
        eprintln!("delivered exit 2 in {took:?} while trim held the lock");
        finish_ack();
        assert_eq!(read_res(&mut conn).retries, 0);
    }

    #[test]
    fn an_acked_exchange_returns_the_reply_and_confirms_it_after_the_verdict_is_handed_over() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _state = KickState::new("ack-marker");
        let dir = scratch("ok");
        let marker = dir.join("failopen");
        let key = defaults::env_name("fail_open_file");
        // SAFETY: nextest runs each case in a separate process; set before starting the peer.
        unsafe { std::env::set_var(key, &marker) };
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let head = read_tagged(&mut c);
            std::io::Write::write_all(&mut c, &crate::wire::ack_req(7)).unwrap();
            c.write_all(&crate::wire::fail_open_line("deadline_cut", "command", "123-4", "git-destroy")).unwrap();
            std::io::Write::write_all(&mut c, &frame::encode(Kind::Ok, "verdict")).unwrap();
            (head, read_res(&mut c))
        });
        let r = exchange_ack(&sock, b"V 0.1.0\nE {}\n{}", Duration::from_secs(2), Duration::from_secs(2));
        assert!(matches!(&r, Exch::Reply(Kind::Ok, b) if b == "verdict"), "{r:?}");
        finish_ack();
        let (head, phases) = h.join().unwrap();
        assert_eq!(crate::wire::Attempt::parse(head.as_bytes()).unwrap().retry, 0);
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "reason=deadline_cut check=command request_id=123-4 command_class=git-destroy\n");
        assert!(health::events().iter().any(|e| e.kind == "client_fail_open" && e.detail.contains("request_id=123-4")));
        // SAFETY: the peer was joined and the test owns this environment.
        unsafe { std::env::remove_var(key) };
        assert_eq!(phases.retries, 0);
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    fn attempts() -> Vec<serde_json::Value> {
        std::fs::read_to_string(paths::dir().join(defaults::text("wire.trace_file"))).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn giving_up_after_ack_is_a_pass_without_a_reply_and_not_a_resend() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _state = KickState::new("ack-then-silent");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let peer = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            read_tagged(&mut c);
            c.write_all(&crate::wire::ack_req(0)).unwrap();
            assert_eq!(c.read(&mut [0]).unwrap(), 0);
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err());
        });
        let window = Duration::from_secs(2);
        let mut trace = Trace::new();
        let result = once_ack_with(&sock, b"D 0.1.0\n{}\n{}", window, window, &mut trace, window, stale_heartbeat);
        let Once::Done(reply @ Exch::Slow(_)) = result else { panic!("expected silence after ACK") };
        assert_eq!(trace.phase, "reply");
        let reason = trace.reason(&reply);
        LAST_TRACE.set(Some((trace, reason, window.as_millis())));
        record_hook_outcome(&Outcome { code: 0, out: String::new(), err: String::new() });
        peer.join().unwrap();
        let events = attempts();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0]["reason"].as_str(), Some("window_expired" | "outer_timeout")));
        assert!(events[0]["retry"] == 0 && events[0]["result"] == "pass");
    }

    #[test]
    fn a_blocked_trace_writer_cannot_hold_an_exit_two_refusal() {
        // A real request has already loaded defaults before it gets a verdict.
        // Measure only the post-verdict path against the launcher's margin.
        let init = Instant::now();
        let margin = defaults::millis("client.wrapper_extra_ms");
        assert!(defaults::millis("wire.trace_wait_ms") < margin);
        eprintln!("load defaults: {:?}", init.elapsed());
        for retry in [false, true] {
            let trace = Trace::new();
            let mut sent = trace.sent.lock().unwrap();
            if retry {
                sent.retries.push((trace.attempt, 100));
            }
            let mut last = trace.attempt;
            last.retry = u64::from(retry);
            sent.last = Some(last);
            drop(sent);
            LAST_TRACE.set(Some((trace, "reply", 150)));
            let (release, hold) = mpsc::channel();
            let (started, observe) = mpsc::channel();
            let outcome = reply_outcome(format!("{}refused", crate::hookio::EXIT2)).unwrap();
            let start = Instant::now();
            let code = finish_trace(&outcome, move |_, _, _, _, result| {
                if result == if retry { "retry" } else { "block" } {
                    started.send(()).unwrap();
                    hold.recv_timeout(Duration::from_secs(5)).unwrap();
                }
            });
            assert_eq!(code, 2);
            let elapsed = start.elapsed();
            eprintln!("retry={retry}, blocked trace return: {elapsed:?}");
            assert!(elapsed < margin, "return took {elapsed:?}, margin {margin:?}");
            observe.recv_timeout(Duration::from_secs(2)).unwrap();
            release.send(()).unwrap();
        }
    }

    #[test]
    fn an_ack_arriving_during_the_heartbeat_read_prevents_resend() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _state = KickState::new("ack-in-gap");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let mut trace = Trace::new();
        let window = Duration::from_secs(3);
        let (tx, rx) = mpsc::channel();
        let result = once_ack_with(&sock, b"D 0.1.0\n{}\n{}", window, window, &mut trace, defaults::millis("wire.ack_timeout_ms"), || {
            // The first read already timed out. Queue both frames before the socket recheck.
            let (mut c, _) = listener.accept().unwrap();
            read_tagged(&mut c);
            c.write_all(&crate::wire::ack_req(0)).unwrap();
            c.write_all(&frame::encode(Kind::Ok, "original")).unwrap();
            tx.send(c).unwrap();
            None
        });
        assert!(trace.ack_timeout);
        assert!(matches!(result, Once::Done(Exch::Reply(Kind::Ok, body)) if body == "original"));
        finish_ack();
        assert_eq!(read_res(&mut rx.recv().unwrap()).retries, 0);
    }

    #[test]
    fn a_block_arriving_during_the_post_ack_heartbeat_read_wins_over_stale() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _state = KickState::new("reply-in-gap");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let mut trace = Trace::new();
        let peer = std::cell::RefCell::new(None::<UnixStream>);
        let poll = Duration::from_millis(100);
        let result = once_ack_with(&sock, b"D 0.1.0\n{}\n{}", poll, Duration::from_secs(3), &mut trace, poll, || {
            let mut peer = peer.borrow_mut();
            if let Some(c) = peer.as_mut() {
                c.write_all(&frame::encode(Kind::Ok, &format!("{}held", crate::hookio::EXIT2))).unwrap();
                return Some(("stale".into(), true));
            }
            let (mut c, _) = listener.accept().unwrap();
            read_tagged(&mut c);
            c.write_all(&crate::wire::ack_req(0)).unwrap();
            *peer = Some(c);
            None
        });
        assert!(matches!(result,Once::Done(Exch::Reply(Kind::Ok,body)) if body==format!("{}held",crate::hookio::EXIT2)));
        finish_ack();
        assert_eq!(read_res(&mut peer.into_inner().unwrap()).retries, 0);
    }

    #[test]
    fn a_buffered_ack_prefix_is_readable_without_consuming_it() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        assert!(!reply_ready(&client));
        server.write_all(b"A").unwrap();
        assert!(reply_ready(&client));
        let mut byte = [0];
        client.read_exact(&mut byte).unwrap();
        assert_eq!(byte, *b"A");
    }

    #[test]
    fn a_missing_ack_closes_the_connection_and_resends_on_a_fresh_one() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _state = KickState::new("trace-retry");
        // An exclusive health-log trim must not delay either the resend or a refusal.
        let lock = std::fs::File::create(paths::lock_for(&paths::dir().join(health::log_name()))).unwrap();
        assert!(health::flock(&lock, libc::LOCK_EX));
        let (release, done) = mpsc::channel();
        let trim = std::thread::spawn(move || {
            let released = done.recv_timeout(Duration::from_secs(5)).is_ok();
            drop(lock);
            released
        });
        let dir = scratch("retry");
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let h = std::thread::spawn(move || {
            let (mut first, _) = l.accept().unwrap();
            let mut id = crate::wire::Attempt::parse(read_tagged(&mut first).as_bytes()).unwrap();
            assert_eq!(id.retry, 0);
            let (mut second, _) = l.accept().unwrap();
            id.retry += 1;
            assert_eq!(crate::wire::Attempt::parse(read_tagged(&mut second).as_bytes()), Some(id));
            std::io::Write::write_all(&mut second, &crate::wire::ack_req(1)).unwrap();
            std::io::Write::write_all(&mut second, &frame::encode(Kind::Ok, &format!("{}second", crate::hookio::EXIT2))).unwrap();
            let res = read_res(&mut second);
            // the first connection was closed by the client before the resend: a read sees the end of the stream
            let mut rest = Vec::new();
            first.read_to_end(&mut rest).unwrap();
            (res, rest)
        });
        let r = exchange_for(&sock, b"D 0.1.0\n{}\n{}", Duration::from_secs(3), Duration::from_secs(3), true);
        let Exch::Reply(Kind::Ok, body) = r else { panic!("retry lost the refusal: {r:?}") };
        let outcome = reply_outcome(body).unwrap();
        assert_eq!((outcome.code, outcome.err.as_str()), (2, "second"));
        finish_ack();
        // No disk trace on the retry path, and a subsequent untagged
        // injection request cannot consume or replace the D request's ID.
        assert!(!paths::dir().join(defaults::text("wire.trace_file")).exists());
        let listener = std::os::unix::net::UnixListener::bind(paths::socket()).unwrap();
        crate::wire::announce();
        let inject = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            c.read_to_end(&mut raw).unwrap();
            assert_eq!(raw, b"G 0.1.0\n{}");
            c.write_all(&frame::encode(Kind::Err, "no injection")).unwrap();
        });
        assert!(attempt(b"G 0.1.0\n{}", &ClientConfig::from_env(), true).is_none());
        inject.join().unwrap();
        assert_eq!(record_hook_outcome(&outcome), 2);
        release.send(()).unwrap();
        assert!(trim.join().unwrap(), "logging waited for the health log");
        let events = attempts();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0]["request_id"], events[1]["request_id"]);
        assert!(events[0]["retry"] == 0 && events[0]["result"] == "retry");
        assert!(events[1]["retry"] == 1 && events[1]["result"] == "block");
        let (res, rest) = h.join().unwrap();
        assert_eq!(res.retries, 1, "the resend is reported");
        assert!(rest.is_empty());
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn owner_control_requires_a_complete_ok_frame_inside_the_limit() {
        let ok = frame::encode(Kind::Ok, "answer");
        let max = ok.len() as u64;
        let read = |bytes: &[u8]| {
            let (client, mut peer) = UnixStream::pair().unwrap();
            peer.write_all(bytes).unwrap();
            drop(peer);
            read_owner_reply(client, Duration::from_secs(1), max)
        };
        assert_eq!(read(&ok).as_deref(), Some("answer"));
        assert_eq!(read(&[]), None);
        assert_eq!(read(&frame::encode(Kind::Busy, "")), None);
        assert_eq!(read(&frame::encode(Kind::Err, "")), None);
        assert_eq!(read(&frame::encode(Kind::Ok, "answer!")), None);
        let mut trailing = ok;
        trailing.push(0);
        assert_eq!(read(&trailing), None);
    }

    #[test]
    fn a_silent_owner_socket_never_supplies_a_grant() {
        let (client, _peer) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let timeout = Duration::from_millis(100);
        assert_eq!(read_owner_reply(client, timeout, 1024), None);
        assert!(start.elapsed() >= timeout);
    }

    #[test]
    fn the_last_unacked_socket_stays_open_until_the_no_heartbeat_hold() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let _st = KickState::new("no-beat");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let deadline = defaults::millis("wire.ack_timeout_ms") * 3;
        let window = deadline * 10;
        let peer = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            c.set_read_timeout(Some(window)).unwrap();
            read_tagged(&mut c);
            assert_eq!(c.read(&mut [0]).unwrap(), 0, "the client closed without resending");
            Instant::now()
        });
        assert!(health::heartbeat_of_lock_holder().is_none());
        let start = Instant::now();
        let mut trace = Trace::new();
        trace.attempt.retry = defaults::num("wire.max_retries");
        let result = once_ack(&sock, b"V 0.1.0\nE {}\n{}", deadline, window, &mut trace);
        let closed = peer.join().unwrap();
        assert!(closed.duration_since(start) >= deadline, "the final request was dropped before the stall gate");
        assert_eq!(trace.phase, "progress");
        let Once::Done(Exch::Slow(reason)) = result else { panic!("missing heartbeat must yield a capacity hold") };
        assert!(reason.contains("unknown"), "the progress gate, not the outer window, ended the wait: {reason}");
    }

    #[test]
    fn an_ack_past_the_deadline_can_still_deliver_a_progressing_reply() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        // The peer must refresh progress before client.heartbeat_stale_ms and
        // client.progress_stale_ms expire, including any delay scheduling it.
        let st = KickState::new("past-deadline");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let deadline = defaults::millis("wire.ack_timeout_ms");
        let poll = defaults::millis("client.heartbeat_poll_ms");
        let window = defaults::millis("client.progress_stale_ms") * 2;
        let pid = std::process::id();
        std::fs::write(paths::lock_for(&sock), pid.to_string()).unwrap();
        let beat = |progress: &str| crate::atomic::write(state_file("heartbeat"), format!("{pid}\nstart\nexe\ndir\n{progress}\n")).unwrap();
        beat("iiiiiiiiii");
        assert!(health::heartbeat_of_lock_holder().unwrap().idle);
        let phases = std::thread::scope(|scope| {
            let peer = scope.spawn(|| {
                let (mut c, _) = listener.accept().unwrap();
                c.set_read_timeout(Some(window)).unwrap();
                read_tagged(&mut c);
                std::thread::sleep(deadline + poll);
                c.write_all(&crate::wire::ack_req(1)).unwrap();
                // The first idle sample can predate the worker taking this call.
                // Publish progress while the client waits for the late verdict.
                std::thread::sleep(poll * 2);
                beat("0000000000");
                std::thread::sleep(poll * 2);
                c.write_all(&frame::encode(Kind::Ok, "guard verdict")).unwrap();
                read_res(&mut c)
            });
            let mut trace = Trace::new();
            trace.attempt.retry = defaults::num("wire.max_retries");
            let result = once_ack(&sock, b"V 0.1.0\nE {}\n{}", deadline, window, &mut trace);
            trace.notes.emit(&[]);
            finish_ack();
            assert!(matches!(result, Once::Done(Exch::Reply(Kind::Ok, body)) if body == "guard verdict"));
            peer.join().unwrap()
        });
        assert!(u128::from(phases.req_ack_us) >= deadline.as_micros());
        assert_eq!(st.count("client_late", None), 1, "the reply crossed the original deadline");
    }

    #[test]
    fn a_late_ack_on_the_final_connection_still_delivers_the_verdict() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("late-ack");
        let sock = dir.join("d.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let peer = std::thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            read_tagged(&mut first);
            let (mut last, _) = listener.accept().unwrap();
            read_tagged(&mut last);
            // Simulate a worker taking the queued request after both ACK timeouts.
            std::thread::sleep(defaults::millis("wire.ack_timeout_ms") * 2);
            last.write_all(&crate::wire::ack_req(1)).ok()?;
            // The ACK missed the retry timer, but the original attempt
            // deadline still has room for the verdict without a heartbeat.
            std::thread::sleep(defaults::millis("client.heartbeat_poll_ms") * 2);
            last.write_all(&frame::encode(Kind::Ok, "guard verdict")).ok()?;
            Some(read_res(&mut last))
        });
        let reply = exchange_ack(&sock, b"V 0.1.0\nE {}\n{}", Duration::from_secs(2), Duration::from_secs(3));
        finish_ack();
        let phases = peer.join().unwrap();
        assert!(matches!(&reply, Exch::Reply(Kind::Ok, body) if body == "guard verdict"), "{reply:?}");
        assert_eq!(phases.unwrap().retries, 1);
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn an_acked_request_is_never_resent_however_long_the_judging_takes() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("noresend");
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let ack_ms = defaults::millis("wire.ack_timeout_ms");
        let h = std::thread::spawn(move || {
            // Polling for the first connection with a sleep can delay
            // the ACK past its own deadline under background scheduling.
            let (mut c, _) = l.accept().unwrap();
            l.set_nonblocking(true).unwrap();
            read_tagged(&mut c);
            std::io::Write::write_all(&mut c, &crate::wire::ack_req(1)).unwrap();
            std::thread::sleep(ack_ms * 2); // judging takes longer than the ack timeout: still no resend
            std::io::Write::write_all(&mut c, &frame::encode(Kind::Ok, "slow")).unwrap();
            let res = read_res(&mut c);
            std::thread::sleep(Duration::from_millis(50));
            (res, l.accept().is_err())
        });
        let r = exchange_ack(&sock, b"V 0.1.0\nE {}\n{}", Duration::from_secs(5), Duration::from_secs(5));
        assert!(matches!(&r, Exch::Reply(Kind::Ok, b) if b == "slow"), "{r:?}");
        finish_ack();
        let (res, no_second_connection) = h.join().unwrap();
        assert_eq!(res.retries, 0);
        assert!(no_second_connection, "an acked request must not be sent again");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn a_daemon_that_never_acks_ends_as_slow_after_the_bounded_resends() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("old");
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let h = std::thread::spawn(move || {
            // an original daemon: reads to end-of-stream, which an ack-mode client never sends before giving up
            let mut seen = 0;
            while seen < 1 + defaults::num("wire.max_retries") {
                let (mut c, _) = l.accept().unwrap();
                let mut req = Vec::new();
                c.read_to_end(&mut req).unwrap();
                seen += 1;
            }
            seen
        });
        let r = exchange_ack(&sock, b"V 0.1.0\nE {}\n{}", Duration::from_secs(3), Duration::from_secs(3));
        assert!(matches!(r, Exch::Slow(_)), "{r:?}");
        assert_eq!(h.join().unwrap(), 1 + defaults::num("wire.max_retries"));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn control_verbs_never_take_part_in_the_protocol() {
        let _g = ACK_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("legacy");
        let sock = dir.join("d.sock");
        let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut req = Vec::new();
            c.read_to_end(&mut req).unwrap();
            std::io::Write::write_all(&mut c, &frame::encode(Kind::Ok, "pong")).unwrap();
            req
        });
        let r = exchange_ack(&sock, b"CTL ping\n", Duration::from_secs(2), Duration::from_secs(2));
        assert!(matches!(&r, Exch::Reply(Kind::Ok, b) if b == "pong"), "{r:?}");
        assert_eq!(h.join().unwrap(), b"CTL ping\n", "sent untouched, ended with end-of-stream");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn a_refused_rearm_on_a_closed_socket_leaves_the_buffered_reply_readable() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        a.shutdown(std::net::Shutdown::Write).unwrap();
        std::io::Write::write_all(&mut b, b"reply").unwrap();
        drop(b);
        std::thread::sleep(Duration::from_millis(50));
        rearm_read_timeout(&a, Duration::from_millis(100), &mut ReplyNotes::default()); // EINVAL on macOS here; must neither panic nor fail the exchange
        let mut got = Vec::new();
        a.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"reply");
    }

    #[test]
    fn a_panic_fails_open_whatever_the_arguments() {
        assert_eq!(panic_code(&["whatever".into(), "/x/hook.sh".into()]), 0);
        assert_eq!(panic_code(&[]), 0);
    }

    #[test]
    fn an_exact_verdict_reaches_the_host_byte_for_byte() {
        let x = Exact::json_block("no \"way\"\n");
        let body = crate::hookio::EXACT.to_string() + &serde_json::json!([x.code, x.out, x.err]).to_string();
        assert_eq!(reply_outcome(body), Some(Outcome { out: x.out, code: 2, err: x.err }));
    }

    #[test]
    fn the_other_reply_shapes_keep_their_meaning() {
        assert_eq!(reply_outcome(format!("{}why\n", crate::hookio::EXIT2)), Some(Outcome { out: String::new(), code: 2, err: "why\n".into() }));
        assert_eq!(reply_outcome("{\"a\":1}".into()), Some(Outcome { out: "{\"a\":1}".into(), code: 0, err: String::new() }));
        assert_eq!(reply_outcome(String::new()).unwrap().code, 0);
    }

    #[test]
    fn a_damaged_exact_verdict_is_no_answer() {
        for body in [
            format!("{}not json", crate::hookio::EXACT),
            format!("{}[2,\"out\"]", crate::hookio::EXACT),
            format!("{}[\"2\",\"o\",\"e\"]", crate::hookio::EXACT),
            crate::hookio::EXACT.to_string(),
        ] {
            assert_eq!(reply_outcome(body.clone()), None, "{body}");
        }
    }

    // ---- a kickstart that is accepted but never answered (SE-A3 miss fallback) ----

    /// The tests use the crate's scratch state directory (never the real home); they count the events they add, and take turns.
    struct KickState {
        dir: PathBuf,
        _turn: std::sync::MutexGuard<'static, ()>,
    }

    impl KickState {
        fn new(tag: &str) -> KickState {
            let turn = health::STATE_TURN.lock().unwrap_or_else(|e| e.into_inner());
            let dir = crate::testtmp::path(format!("ah-kick-{tag}-{}", std::process::id()));
            crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a leftover of an earlier run of this test
            std::fs::create_dir_all(&dir).unwrap();
            // SAFETY: a test-only env mutation; the tests that read AH_ENGINE_DIR in this process take `STATE_TURN` first. A state directory of its
            // own, because a test per process (nextest) is not serialised by the turn: they would otherwise count each other's events in the shared one.
            unsafe { std::env::set_var("AH_ENGINE_DIR", &dir) };
            crate::limits::ensure_private_dir(&paths::dir()).unwrap();
            clear_supervisor_unhealthy();
            release_spawn_lock();
            KickState { dir, _turn: turn }
        }

        fn count(&self, kind: &str, code: Option<&str>) -> usize {
            health::flush_log();
            health::events().iter().filter(|e| e.kind == kind && code.is_none_or(|c| e.code == c) && e.ts >= self.since()).count()
        }

        fn since(&self) -> u64 {
            std::fs::metadata(&self.dir)
                .and_then(|m| m.created())
                .ok()
                .and_then(|c| c.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64)
        }
    }

    impl Drop for KickState {
        fn drop(&mut self) {
            clear_supervisor_unhealthy();
            // SAFETY: as in `new`.
            unsafe { std::env::remove_var("AH_ENGINE_DIR") };
            crate::discard::harmless(std::fs::remove_dir_all(&self.dir)); // keep: cleanup that raced; an absent dir is the goal state
        }
    }

    /// A daemon stand-in: answers `CTL ping` with a pong and anything else with `verdict`.
    fn serve_stub(sock: &Path) {
        let l = std::os::unix::net::UnixListener::bind(sock).unwrap();
        std::thread::spawn(move || {
            while let Ok((mut c, _)) = l.accept() {
                let mut line = Vec::new();
                let mut one = [0u8; 1];
                while !line.ends_with(b"\n") && c.read_exact(&mut one).is_ok() {
                    line.push(one[0]);
                }
                let reply = if line.starts_with(b"CTL ping") { "pong 1 1" } else { "verdict" };
                crate::discard::harmless(std::io::Write::write_all(&mut c, &frame::encode(Kind::Ok, reply))); // keep: the client may have gone
            }
        });
    }

    #[test]
    fn a_cold_daemon_that_pongs_then_drops_the_guard_request_is_capacity_limited() {
        let _st = KickState::new("drop-guard");
        let sock = paths::socket();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let peer = std::thread::spawn(move || {
            let (mut ping, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            ping.read_to_end(&mut request).unwrap();
            assert_eq!(request, b"CTL ping\n");
            ping.write_all(&frame::encode(Kind::Ok, "pong 1 1")).unwrap();
            drop(ping);
            let (mut guard, _) = listener.accept().unwrap();
            request.clear();
            guard.read_to_end(&mut request).unwrap();
            assert_eq!(request, b"E {}\n");
        });
        LAST_SLOW.set(false);
        let starter = Starter { ask: &|_| true, spawn: &|| None };
        assert!(absent_guarded(&sock, b"E {}\n", &ClientConfig::from_env(), false, &starter).is_none());
        peer.join().unwrap();
        assert!(take_slow(), "a pong is no verdict, so risky calls must still be held");
    }

    #[test]
    fn an_accepted_ask_with_no_answer_falls_back_to_a_spawn_that_gives_an_engine_within_the_window() {
        let st = KickState::new("fallback");
        let sock = paths::socket();
        let sock2 = sock.clone();
        let spawned = std::cell::Cell::new(0);
        let ask = |_wait: bool| true; // the service manager accepts and never starts anything
        let spawn = || {
            spawned.set(spawned.get() + 1);
            serve_stub(&sock2);
            // The socket is served by the thread above. Model a starter that
            // exits after handing off, and reap it before passing on the handle.
            let mut starter = std::process::Command::new("true").spawn().unwrap();
            assert!(starter.wait().unwrap().success());
            Some(starter)
        };
        let t = Instant::now();
        let r = absent_guarded(&sock, b"E {}\n", &ClientConfig::from_env(), false, &Starter { ask: &ask, spawn: &spawn });
        let took = t.elapsed();
        assert_eq!(r.as_deref(), Some("verdict"), "the fallback daemon answered the guard call");
        assert!(took < defaults::millis("client.cold_guard_wait_ms") + defaults::millis("client.ctl_timeout_ms"), "inside the guard window: {took:?}");
        assert_eq!(spawned.get(), 1, "one fallback spawn");
        let kind = defaults::text("units.kickstart_log_kind");
        assert_eq!(st.count(kind, Some(defaults::text("units.kickstart_miss"))), 1);
        assert_eq!(st.count(kind, Some(defaults::text("units.kickstart_fallback"))), 1);
        assert!(supervisor_unhealthy_marked(), "later calls skip the ask");
    }

    /// The crash-loop hold must never end before the cooldown does: from the hold's end to the cooldown's end a force push would
    /// pass unchecked. Any non-zero hold covers the whole cooldown whatever either value is overridden to (an old 10-minute hold, a
    /// cooldown above the shipped hold); zero switches it off.
    #[test]
    fn a_crash_loop_cooldown_holds_for_all_of_it() {
        let st = KickState::new("holdall");
        assert!(crashloop_holds(), "the shipped hold is on");
        let var = "AH_ENGINE_CRASHLOOP_HOLD_MAX_MS";
        for (max, on) in [("600000", true), ("1", true), ("0", false)] {
            // SAFETY: a test-only env mutation under STATE_TURN (KickState), restored below.
            unsafe { std::env::set_var(var, max) };
            assert_eq!(crashloop_holds(), on, "a hold of {max} ms");
        }
        // SAFETY: as above.
        unsafe { std::env::set_var(var, "600000") };
        let cfg = ClientConfig { crash_cooldown: Duration::from_secs(3600), ..ClientConfig::from_env() };
        std::fs::write(st.dir.join("crashloop.until"), (health::now_ms() + 3_000_000).to_string()).unwrap();
        crate::capcore::set_crashloop_hold(None);
        LAST_SLOW.set(false);
        hold_tripping_call(&cfg);
        assert!(take_slow(), "a cooldown of 3600 s under a 600 s hold override is still held");
        // SAFETY: as above.
        unsafe { std::env::set_var(var, "0") };
        hold_tripping_call(&cfg);
        assert!(!take_slow(), "0 switches the hold off");
        // SAFETY: as above.
        unsafe { std::env::remove_var(var) };
        crate::capcore::set_crashloop_hold(None);
    }

    /// The call that trips the latch is held even when the stamp could not be written (a full disk): nothing to read, the whole cooldown.
    #[test]
    fn the_tripping_call_is_held_when_the_stamp_was_not_written() {
        let st = KickState::new("nostamp");
        crate::discard::harmless(std::fs::remove_file(st.dir.join("crashloop.until"))); // keep: absent is the case under test
        let cfg = ClientConfig::from_env();
        LAST_SLOW.set(false);
        hold_tripping_call(&cfg);
        assert!(take_slow(), "held without a stamp");
        crate::capcore::set_crashloop_hold(None);
    }

    /// A stamp further out than a cooldown can run is cut back to the cooldown (and written back), so it cannot hold risky calls longer.
    #[test]
    fn a_far_future_crash_loop_stamp_is_cut_back_to_the_cooldown() {
        let st = KickState::new("clamp");
        let cooldown = defaults::secs("client.crash_cooldown_s");
        std::fs::write(st.dir.join("crashloop.until"), (health::now_ms() + 100 * 86_400_000).to_string()).unwrap();
        let left = crashloop_left(cooldown).expect("a stamp in the future is a latch");
        assert!(left <= cooldown, "{left:?}");
        let stamped: u64 = std::fs::read_to_string(st.dir.join("crashloop.until")).unwrap().trim().parse().unwrap();
        assert!(stamped <= health::now_ms() + cooldown.as_millis() as u64, "written back: {stamped}");
        assert!(health::crashloop_remaining().is_some_and(|l| l <= cooldown));
    }

    /// A stamp too far out that cannot be cut back (the state directory refuses writes) still gives the bounded cooldown, and the event
    /// log says the stamp could not be repaired.
    #[test]
    fn a_far_future_crash_loop_stamp_that_cannot_be_written_back_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let st = KickState::new("unrepaired");
        let cooldown = defaults::secs("client.crash_cooldown_s");
        health::log_event("test", "seed", "creates the log and its lock before the directory is closed");
        let far = (health::now_ms() + 100 * 86_400_000).to_string();
        std::fs::write(st.dir.join("crashloop.until"), &far).unwrap();
        std::fs::set_permissions(&st.dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let left = crashloop_left(cooldown);
        std::fs::set_permissions(&st.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(left, Some(cooldown), "the call is bounded by the cooldown");
        assert_eq!(std::fs::read_to_string(st.dir.join("crashloop.until")).unwrap(), far, "the stamp could not be written back");
        assert!(health::events().iter().any(|e| e.code == "crashloop_stamp_unrepaired"), "the unrepaired stamp is logged: {:?}", health::events());
    }

    #[test]
    fn repeated_accepted_asks_are_never_spawn_attempts_so_they_never_trip_the_crash_loop_or_a_rollback() {
        let st = KickState::new("rate");
        let ask = |_wait: bool| true;
        let spawn = || -> Option<std::process::Child> { panic!("an accepted ask never spawns") };
        let s = Starter { ask: &ask, spawn: &spawn };
        let n = defaults::num("client.spawn_n") as usize * 3;
        for _ in 0..n {
            health::log_event(defaults::text("units.kickstart_log_kind"), defaults::text("units.kickstart_miss"), "");
            assert!(matches!(start_daemon_with(true, "absent", &s), Some(None)));
        }
        assert_eq!(st.count("client_spawn_attempt", None), 0, "an ask is not a daemon start");
        let cfg = ClientConfig::from_env();
        assert!(!health::crashloop_tripped(&cfg), "misses and asks are not the binary failing");
        assert!(health::crashloop_remaining().is_none());
        assert_eq!(st.count("rollback_request", None), 0);
    }

    #[test]
    fn the_unhealthy_marker_holds_for_its_ttl_and_is_then_gone() {
        let st = KickState::new("marker");
        assert!(!supervisor_unhealthy_marked());
        mark_supervisor_unhealthy();
        let left = supervisor_unhealthy_remaining().expect("marked");
        assert!(left <= defaults::millis("units.unhealthy_ttl_ms") && left > Duration::ZERO, "{left:?}");
        assert!(supervisor_unhealthy_marked());
        // an expired stamp reads as no marker and is removed
        std::fs::write(state_file("supervisor_unhealthy_marker"), (health::now_ms() - 1).to_string()).unwrap();
        assert!(supervisor_unhealthy_remaining().is_none());
        assert!(!supervisor_unhealthy_marked());
        assert!(!state_file("supervisor_unhealthy_marker").exists());
        // a daemon answering after an ask clears it at once
        mark_supervisor_unhealthy();
        clear_supervisor_unhealthy();
        assert!(!supervisor_unhealthy_marked());
        drop(st);
    }

    // ---- #1386: a window that ends unanswered is classed by the daemon's beat, whichever timer ends it ----

    /// A heartbeat naming this process as the singleton lock holder, with the `queued` marker, `age_s` seconds old.
    fn queued_beat(age_s: u64) {
        let pid = std::process::id();
        let hb = state_file("heartbeat");
        std::fs::write(&hb, format!("{pid}\nstart\nexe\ndir\nqqqqqqqqqq\n")).unwrap();
        std::fs::write(paths::lock_for(&paths::socket()), pid.to_string()).unwrap();
        let at = std::time::SystemTime::now() - Duration::from_secs(age_s);
        std::fs::File::options().write(true).open(&hb).unwrap().set_modified(at).unwrap();
    }

    /// A daemon stand-in that accepts every request and never answers (held open until the test ends).
    fn silent_daemon(sock: &Path) {
        let l = std::os::unix::net::UnixListener::bind(sock).unwrap();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            while let Ok((c, _)) = l.accept() {
                held.push(c);
            }
        });
    }

    #[test]
    fn an_unanswered_window_is_queue_depth_only_while_the_queued_beat_is_fresh() {
        let _st = KickState::new("queued-beat");
        let stale_ms = defaults::num("client.heartbeat_stale_ms");
        assert!(stale_ms != 0 && stale_ms < 60_000, "the stale fixture (60 s) must be older than client.heartbeat_stale_ms ({stale_ms} ms)");
        let sock = paths::socket();
        silent_daemon(&sock);
        let window = Duration::from_millis(200);
        // the outer timer's end, which under load usually comes first (the case the CI run hit)
        queued_beat(0);
        assert!(matches!(outer_window_end(), Exch::QueueIdle(_)), "outer timer, fresh queued beat: {:?}", outer_window_end());
        queued_beat(60);
        assert!(matches!(outer_window_end(), Exch::Slow(_)), "outer timer, stale queued beat: {:?}", outer_window_end());
        // a whole exchange with a daemon that never replies, whichever timer ends it
        queued_beat(0);
        let fresh = exchange_for(&sock, b"x", window, window, false);
        assert!(matches!(fresh, Exch::QueueIdle(_)), "fresh queued beat: {fresh:?}");
        queued_beat(60);
        let stale = exchange_for(&sock, b"x", window, window, false);
        // the thread may also see the stale beat before the window ends (Hung); either way it is never queue depth
        assert!(matches!(stale, Exch::Slow(_) | Exch::Hung(..)), "stale queued beat: {stale:?}");
    }

    // ---- T-102: late replies scale with load; a risky call waits for a real verdict ----

    /// A daemon that takes the request and holds it silent for `hold`, then answers `body` (never, when `body` is none).
    fn slow_daemon(sock: &Path, hold: Duration, body: Option<&'static str>) -> std::thread::JoinHandle<()> {
        let l = std::os::unix::net::UnixListener::bind(sock).unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut req = Vec::new();
            c.read_to_end(&mut req).unwrap();
            std::thread::sleep(hold);
            if let Some(b) = body {
                crate::discard::harmless(std::io::Write::write_all(&mut c, &frame::encode(Kind::Ok, b))); // keep: the client may have given up
            }
        })
    }

    /// (a) The progress bound the exchange thread reads carries the launcher's load factor. The exchange runs on its own thread, whose
    /// call event started empty, so `stalled()` always scaled by 1000 (the live "limit 1000 ms" at 2.2 load per core).
    #[test]
    fn the_progress_bound_of_an_exchange_scales_with_the_launchers_load_factor() {
        let _st = KickState::new("scale");
        // SAFETY: a test-only env mutation, read back by client_load_factor on this and the exchange thread; one test per process (nextest).
        unsafe { std::env::set_var(defaults::text("daemon.load_scale_env"), "2000") };
        set_call_event("PreToolUse");
        let sock = paths::socket();
        let h = slow_daemon(&sock, Duration::from_millis(600), None);
        let r = exchange_for(&sock, b"CTL ping\n", Duration::from_millis(100), Duration::from_millis(500), false);
        h.join().unwrap();
        let base = defaults::num("client.progress_stale_ms");
        let seen = LAST_PROGRESS_LIMIT_MS.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(seen, crate::loadscale::scale(base, 2000), "the exchange thread must scale the bound by the launcher's factor ({r:?})");
        assert!(seen > base);
    }

    /// (c) A risky call under the slow marker waits for the daemon's real verdict; a plain call is still skipped by the marker.
    #[test]
    fn a_risky_call_under_the_slow_marker_gets_the_real_verdict_of_a_slow_daemon() {
        let _st = KickState::new("risky-ok");
        GATE_OFF_ALL.store(true, std::sync::atomic::Ordering::Relaxed); // the fake daemon writes no heartbeat
        let cfg = ClientConfig::from_env();
        mark_daemon_slow("test", "test");
        set_call_event("PreToolUse");
        set_risky_call(false);
        assert_eq!(attempt(b"V x\n", &cfg, true), None, "a call that is not risky is skipped while the marker is up");
        assert!(take_slow());
        mark_daemon_slow("test", "test");
        set_risky_call(true);
        let h = slow_daemon(&paths::socket(), cfg.deadline + Duration::from_millis(400), Some("verdict"));
        let got = attempt(b"V x\n", &cfg, true);
        h.join().unwrap();
        set_risky_call(false);
        assert_eq!(got.as_deref(), Some("verdict"), "a slow daemon that answers gives a verdict, not a hold");
        assert!(!take_slow());
    }

    /// (c) A risky call under the marker whose daemon gives no verdict inside `client.risky_wait_ms` still ends as load (held).
    #[test]
    fn a_risky_call_under_the_slow_marker_with_no_verdict_is_still_load() {
        let _st = KickState::new("risky-none");
        GATE_OFF_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
        let cfg = ClientConfig::from_env();
        mark_daemon_slow("test", "test");
        set_call_event("PreToolUse");
        set_risky_call(true);
        let wait = Duration::from_millis(defaults::num("client.risky_wait_ms"));
        let h = slow_daemon(&paths::socket(), wait + Duration::from_millis(500), None);
        let t = Instant::now();
        let got = attempt(b"V x\n", &cfg, true);
        h.join().unwrap();
        set_risky_call(false);
        assert_eq!(got, None);
        assert!(take_slow(), "no verdict: the capacity path holds it");
        assert!(t.elapsed() >= wait.saturating_sub(defaults::millis("client.slow_wait_margin_ms")), "it waited for the verdict first: {:?}", t.elapsed());
    }

    /// A risky call whose request meets the down marker keeps the down marker's outcome (passes: no hold, no ask), whatever the slow marker says.
    #[test]
    fn a_risky_call_keeps_the_down_marker_outcome() {
        let _st = KickState::new("risky-down");
        GATE_OFF_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
        let cfg = ClientConfig::from_env();
        mark_daemon_down("test", "test");
        mark_daemon_slow("test", "test");
        set_call_event("PreToolUse");
        set_risky_call(true);
        let got = attempt(b"V x\n", &cfg, true);
        set_risky_call(false);
        assert_eq!(got, None);
        assert!(!take_slow(), "the down marker passes the call; the risky bypass must not turn it into a hold");
    }

    /// The #910 cap holds for a risky call too: a daemon that stayed slow past `client.load_hold_max_ms` is down and the call passes.
    #[test]
    fn a_risky_call_keeps_the_load_hold_cap() {
        let _st = KickState::new("risky-cap");
        GATE_OFF_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
        let cfg = ClientConfig::from_env();
        mark_daemon_slow("test", "test");
        set_call_event("PreToolUse");
        set_risky_call(true);
        let max = defaults::num("client.load_hold_max_ms");
        let now = health::now_ms();
        std::fs::write(state_file("load_hold_since"), format!("{} {}", now.saturating_sub(max + 1000), now)).unwrap();
        let wait = Duration::from_millis(defaults::num("client.risky_wait_ms"));
        let h = slow_daemon(&paths::socket(), wait + Duration::from_millis(500), None);
        let got = attempt(b"V x\n", &cfg, true);
        h.join().unwrap();
        set_risky_call(false);
        assert_eq!(got, None);
        assert!(!take_slow(), "past the hold cap the call passes (daemon marked down), it is not held");
        assert!(daemon_down_marked());
    }

    /// `client.risky_wait_ms` 0 restores the old behaviour: nothing is armed, the slow marker holds on its own.
    #[test]
    fn a_zero_risky_wait_arms_nothing() {
        assert!(!risky_wait_enabled(0));
        assert!(risky_wait_enabled(1));
    }

    /// The risky wait is within the late-reply bound the wrapper's watchdog waits for.
    #[test]
    fn the_risky_wait_fits_the_late_reply_bound() {
        assert!(defaults::num("client.risky_wait_ms") <= defaults::num("client.slow_fallback_max_ms"));
    }
}
