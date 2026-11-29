//! The cross-process lock file of `companion/lib/lock.js`, in the one shape the swarm-guard uses it.
//!
//! The Node hook and this check can run against the same lock file at the same moment (the engine is down for one
//! spawn and up for the next, or both run during a restart), so the file format and the takeover protocol are the
//! Node ones: a JSON owner record `{pid, host, ts, token, boot, pidns}` published with a hard link (never visible
//! empty), a stale lock renamed aside and verified before it is discarded, and a `<lock>.reclaim` marker that
//! serializes the takeovers.
//!
//! What is fixed for the swarm-guard (and so not a parameter): holders are judged by age alone. Its Node call passes the
//! same limit for a dead, a live and an unknown holder and never steals a dead one early, so the holder's class never
//! changes the answer for the lock itself. The class does matter for the takeover marker (a dead owner's marker is taken
//! over at once), which is why liveness and the machine identity are implemented.
//!
//! Mirrors `companion/lib/lock.js` `acquire`, `inspect`, `reclaim`, `takeSidecar`, `reclaimGuarded` and `release`.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// - an unreadable optional file is the same as an absent one (fail-open, as Node's try/catch)
// - serializing a string cannot fail
// A failure that must be seen goes through `crate::discard` instead.

use crate::defaults;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long to wait for the lock and how stale one may be before it is taken over.
#[derive(Debug, Clone, Copy)]
pub struct Params {
    /// A lock older than this is taken over.
    pub stale_ms: u64,
    /// How long to keep retrying a lock that is respected.
    pub wait_ms: u64,
    /// The pause between retries.
    pub step_ms: u64,
    /// A takeover marker older than this is taken over.
    pub reclaim_stale_ms: u64,
    /// How many times a release tries to take the takeover marker.
    pub release_tries: u64,
    /// The pause between those tries.
    pub release_step_ms: u64,
    /// Two boot times closer than this many seconds are the same boot.
    pub boot_slop_s: u64,
    /// Take over a lock whose holder is a dead process at once, whatever its age (Node's `stealDead`; the per-workspace
    /// lock of `recovery.js` sets it, the swarm-guard does not).
    pub steal_dead: bool,
}

impl Params {
    /// The swarm-guard's values, from the defaults.
    pub fn swarm() -> Params {
        Params {
            stale_ms: defaults::num("swarm_guard.lock_stale_ms"),
            wait_ms: defaults::num("swarm_guard.lock_wait_ms"),
            step_ms: defaults::num("swarm_guard.lock_step_ms"),
            reclaim_stale_ms: defaults::num("swarm_guard.lock_reclaim_stale_ms"),
            release_tries: defaults::num("swarm_guard.lock_release_tries"),
            release_step_ms: defaults::num("swarm_guard.lock_release_step_ms"),
            boot_slop_s: defaults::num("swarm_guard.lock_boot_slop_s"),
            steal_dead: false,
        }
    }

    /// The values of the defaults group `prefix` (`<prefix>.lock_stale_ms`, `.lock_wait_ms`, `.lock_step_ms`,
    /// `.lock_reclaim_stale_ms`, `.lock_release_tries`, `.lock_release_step_ms`, `.lock_boot_slop_s`, optional `.lock_steal_dead`). `None` when the group
    /// is not shipped.
    pub fn from_group(prefix: &str) -> Option<Params> {
        let num = |k: &str| defaults::get(&format!("{prefix}.{k}")).and_then(|e| e.value.as_integer()).map(|_| defaults::num(&format!("{prefix}.{k}")));
        Some(Params {
            stale_ms: num("lock_stale_ms")?,
            wait_ms: num("lock_wait_ms")?,
            step_ms: num("lock_step_ms")?,
            reclaim_stale_ms: num("lock_reclaim_stale_ms")?,
            release_tries: num("lock_release_tries")?,
            release_step_ms: num("lock_release_step_ms")?,
            boot_slop_s: num("lock_boot_slop_s")?,
            // optional: a group that ships `<prefix>.lock_steal_dead` (the spawn reservation lock) takes over a dead holder at once
            steal_dead: defaults::get(&format!("{prefix}.lock_steal_dead")).and_then(|e| e.value.as_bool()).unwrap_or(false),
        })
    }
}

/// A held lock; release it with [`Held::release`] (dropping it without releasing leaves the file, which goes stale).
#[derive(Debug)]
pub struct Held {
    path: String,
    token: String,
    p: Params,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// A short random base-36 string (`Math.random().toString(36).slice(2)`).
fn rand() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(now_ms());
    h.write_u32(std::process::id());
    h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
    let mut n = h.finish();
    let mut out = String::new();
    while n > 0 && out.len() < 11 {
        out.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    out
}

fn new_token(ts: u64) -> String {
    format!("{}:{ts}:{}:{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed) + 1, rand())
}

fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length and gethostname nul-terminates within it on success.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    if !ok {
        return String::new();
    }
    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).to_string()
}

/// The boot time of this machine in epoch seconds (`Math.floor(Date.now() / 1000 - os.uptime())`), if known.
fn boot_time() -> Option<i64> {
    let up = uptime_s()?;
    if !(up.is_finite() && up > 0.0) {
        return None;
    }
    Some((now_ms() as f64 / 1000.0 - up).floor() as i64)
}

#[cfg(target_os = "macos")]
fn uptime_s() -> Option<f64> {
    let name = std::ffi::CString::new(defaults::text("swarm_guard.sysctl_boottime")).ok()?;
    let mut tv = libc::timeval { tv_sec: 0, tv_usec: 0 };
    let mut len = std::mem::size_of::<libc::timeval>();
    // SAFETY: `tv` and `len` describe a writable timeval-sized buffer, the name is a valid C string.
    let rc = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut tv).cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 {
        return None;
    }
    let now_s = now_ms() / 1000;
    Some(now_s as f64 - tv.tv_sec as f64)
}

#[cfg(not(target_os = "macos"))]
fn uptime_s() -> Option<f64> {
    std::fs::read_to_string(defaults::text("swarm_guard.proc_uptime")).ok()?.split_whitespace().next()?.parse().ok()
}

fn pid_namespace() -> String {
    if cfg!(target_os = "linux") {
        std::fs::read_link(defaults::text("swarm_guard.proc_pidns")).map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
    } else {
        String::new()
    }
}

/// The owner record, in the key order Node writes it.
fn owner_record(ts: u64, token: &str) -> String {
    owner_record_with(ts, token, &[])
}

/// [`owner_record`] followed by caller fields (`Object.assign(ownerRecord, fields)`; a field Node leaves `undefined` is not passed).
fn owner_record_with(ts: u64, token: &str, fields: &[(String, serde_json::Value)]) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_default();
    let mut out = format!("{{\"pid\":{},\"host\":{},\"ts\":{ts},\"token\":{}", std::process::id(), q(&hostname()), q(token));
    if let Some(b) = boot_time() {
        out.push_str(&format!(",\"boot\":{b}"));
    }
    let ns = pid_namespace();
    if !ns.is_empty() {
        out.push_str(&format!(",\"pidns\":{}", q(&ns)));
    }
    for (k, v) in fields {
        out.push_str(&format!(",{}:{v}", q(k)));
    }
    out.push('}');
    out
}

/// Who held a lock the caller was refused (`onRefused(holder)`).
#[derive(Debug, Clone, Default)]
pub struct Refused {
    /// The holder's pid.
    pub pid: Option<i64>,
    /// How old its record is (`None`: unknown).
    pub age_ms: Option<f64>,
    /// The `version` field it stamped.
    pub version: Option<String>,
    /// The `sessionId` field it stamped.
    pub session_id: Option<String>,
    /// Its `ts`.
    pub ts: Option<f64>,
}

/// Extra owner-record fields and the refusal report of [`acquire_ex`].
#[derive(Debug, Default)]
pub struct Extra {
    /// Fields appended to the owner record.
    pub fields: Vec<(String, serde_json::Value)>,
    /// Filled when the lock is refused.
    pub refused: Option<Refused>,
}

#[derive(Debug)]
struct Holder {
    token: Option<serde_json::Value>,
    record: Option<serde_json::Map<String, serde_json::Value>>,
    ts_from_mtime: bool,
    ts: Option<f64>,
    pid: Option<i64>,
    age_ms: f64,
    dead: bool,
    /// A parsed record with a local pid (the pid can be probed).
    known: bool,
}

fn parse_record(raw: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Object(o)) => Some(o),
        _ => None,
    }
}

fn pid_alive(pid: i64) -> bool {
    if pid <= 0 || pid > i64::from(i32::MAX) {
        return false;
    }
    // SAFETY: signal 0 only probes for the process.
    let rc = unsafe { libc::kill(pid as i32, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// `sameMachine(record)`: written on this boot of this machine, in this pid namespace.
fn same_machine(rec: &serde_json::Map<String, serde_json::Value>, p: &Params) -> bool {
    let Some(boot) = rec.get("boot").and_then(serde_json::Value::as_f64) else { return false };
    let Some(mine) = boot_time() else { return false };
    if (boot - mine as f64).abs() > p.boot_slop_s as f64 {
        return false;
    }
    rec.get("pidns").and_then(serde_json::Value::as_str).unwrap_or("") == pid_namespace()
}

/// `inspect(path)`: `None` when there is no lock file.
fn inspect(path: &str, p: &Params) -> Option<Holder> {
    let raw = match std::fs::read(path) {
        Ok(b) => Some(String::from_utf8_lossy(&b).to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => None,
    };
    let rec = raw.as_deref().and_then(parse_record);
    let pid = rec.as_ref().and_then(|r| r.get("pid")).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite() && *n > 0.0).map(|n| n as i64);
    let host = rec.as_ref().and_then(|r| r.get("host")).and_then(serde_json::Value::as_str).map(str::to_string);
    let token = rec.as_ref().and_then(|r| r.get("token")).cloned();
    let mut ts = rec.as_ref().and_then(|r| r.get("ts")).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite());
    let mut ts_from_mtime = false;
    if ts.is_none() {
        ts = std::fs::metadata(path).ok().map(|m| m.mtime() as f64 * 1000.0 + (m.mtime_nsec() as f64 / 1e6));
        ts_from_mtime = ts.is_some();
    }
    let age_ms = ts.map_or(f64::INFINITY, |t| (now_ms() as f64 - t).max(0.0));
    let known = pid.is_some() && (host.is_none() || host.as_deref() == Some(hostname().as_str()) || rec.as_ref().is_some_and(|r| same_machine(r, p)));
    let dead = known && !pid_alive(pid.unwrap_or(0));
    Some(Holder { token, record: rec, ts_from_mtime, ts, pid, age_ms, dead, known })
}

enum Published {
    Yes,
    Exists,
    Failed,
}

/// `publish(F, p, payload, 'link')`.
fn publish(path: &str, payload: &str) -> Published {
    let tmp = format!("{path}.tmp-{}-{}", std::process::id(), rand());
    if std::fs::write(&tmp, payload).is_err() {
        return Published::Failed;
    }
    let out = match std::fs::hard_link(&tmp, path) {
        Ok(()) => Published::Yes,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Published::Exists,
        Err(_) => match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut f) => {
                crate::discard::logged("lock_payload_write", f.write_all(payload.as_bytes()));
                Published::Yes
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Published::Exists,
            Err(_) => Published::Failed,
        },
    };
    crate::discard::harmless(std::fs::remove_file(&tmp)); // keep: cleanup that raced; an absent file is the goal state
    out
}

#[derive(PartialEq, Eq)]
enum Reclaimed {
    Done,
    Gone,
    Caught,
    Failed,
}

/// `reclaim(F, p, h)`: rename aside, verify against the judged holder, discard.
fn reclaim(path: &str, h: &Holder) -> Reclaimed {
    let reap = format!("{path}.reap-{}-{}", std::process::id(), rand());
    if std::fs::rename(path, &reap).is_err() {
        return Reclaimed::Gone;
    }
    let moved_raw = std::fs::read(&reap).ok().map(|b| String::from_utf8_lossy(&b).to_string());
    let moved = moved_raw.as_deref().and_then(parse_record);
    let moved_token = moved.as_ref().and_then(|m| m.get("token")).cloned();
    let mut same = moved_token == h.token;
    if same && h.token.is_none() {
        let mt = std::fs::metadata(&reap).ok().map(|m| m.mtime() as f64 * 1000.0 + (m.mtime_nsec() as f64 / 1e6));
        same = match &moved {
            None => h.ts_from_mtime && mt.is_some() && mt == h.ts,
            Some(m) => m.get("pid").and_then(serde_json::Value::as_f64).map(|n| n as i64) == h.pid && m.get("ts").and_then(serde_json::Value::as_f64) == h.ts,
        };
    }
    if !same {
        if std::fs::hard_link(&reap, path).is_ok() {
            crate::discard::harmless(std::fs::remove_file(&reap)); // keep: cleanup that raced; an absent file is the goal state
        } else if std::fs::metadata(path).is_err() {
            crate::discard::harmless(std::fs::rename(&reap, path)); // keep: cleanup that raced; an absent file is the goal state
        } else {
            crate::discard::harmless(std::fs::remove_file(&reap)); // keep: cleanup that raced; an absent file is the goal state
        }
        return Reclaimed::Caught;
    }
    match std::fs::remove_file(&reap) {
        Ok(()) => Reclaimed::Done,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Reclaimed::Done,
        Err(_) => {
            if std::fs::metadata(path).is_err() {
                crate::discard::harmless(std::fs::rename(&reap, path)); // keep: cleanup that raced; an absent file is the goal state
            }
            Reclaimed::Failed
        }
    }
}

struct Sidecar {
    path: String,
    token: String,
}

/// `takeSidecar(F, p, 'link')`: `None` when another reclaimer is at work or the marker cannot be created.
fn take_sidecar(path: &str, p: &Params) -> Option<Sidecar> {
    let side = format!("{path}.reclaim");
    for _ in 0..2 {
        let ts = now_ms();
        let token = new_token(ts);
        match publish(&side, &owner_record(ts, &token)) {
            Published::Yes => return Some(Sidecar { path: side, token }),
            Published::Exists => {}
            Published::Failed => return None,
        }
        let Some(h) = inspect(&side, p) else { continue };
        if !(h.dead || h.age_ms > p.reclaim_stale_ms as f64) {
            return None;
        }
        if !matches!(reclaim(&side, &h), Reclaimed::Done | Reclaimed::Gone) {
            return None;
        }
    }
    None
}

/// `releaseUnguarded`: remove the file only while the on-disk token is ours.
fn release_unguarded(path: &str, token: &str) -> bool {
    let Some(cur) = std::fs::read(path).ok().and_then(|b| parse_record(&String::from_utf8_lossy(&b))) else { return false };
    if cur.get("token").and_then(serde_json::Value::as_str) == Some(token) {
        return std::fs::remove_file(path).is_ok();
    }
    false
}

/// `shouldSteal` for the policies in use: the live-holder limit equals `stale_ms` in both callers, so a dead holder
/// (with `steal_dead`) or any holder older than `stale_ms` is taken over.
fn stealable(h: &Holder, p: &Params, policy: Steal) -> bool {
    if policy == Steal::StaleUnlessLive {
        // the central log's rotate lock (`companion/lib/anti-hall-log.js`: staleMs only): taken over only when stale AND
        // not held by a live process, a dead holder included only once it is stale
        return h.age_ms > p.stale_ms as f64 && !(h.known && !h.dead);
    }
    if policy == Steal::RespectLive {
        // the ingest rule: a holder whose pid is known to be dead is taken over
        // at once, an unknown one once it is stale, and a LIVE one never (stealing from a live consumer would split a
        // destructive queue between two readers)
        let live = h.known && !h.dead;
        return h.dead || (h.age_ms > p.stale_ms as f64 && !live);
    }
    (p.steal_dead && h.dead) || h.age_ms > p.stale_ms as f64
}

/// `acquire(path, ...)`: `None` when the lock could not be taken (the caller fails open).
pub fn acquire(path: &str, p: Params) -> Option<Held> {
    acquire_with(path, p, Steal::Default)
}

/// Whether `acquire_stale_unless_live` would find the lock held by someone it must respect: a lock file exists whose holder is
/// alive, or too fresh to take over. Read-only (a lock that could be taken over, or no lock, is not held).
pub fn held_by_other(path: &str, p: Params) -> bool {
    inspect(path, &p).is_some_and(|h| !stealable(&h, &p, Steal::StaleUnlessLive))
}

/// Whether [`acquire_respecting_live`] would be refused: a lock file exists whose holder it must not take over (a live one, or an
/// unknown one that is not stale yet). Read-only.
pub fn held_respecting_live(path: &str, p: Params) -> bool {
    inspect(path, &p).is_some_and(|h| !stealable(&h, &p, Steal::RespectLive))
}

/// Which holders a waiter may take over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Steal {
    /// `lock.js` with `stealDead` per [`Params`] and every holder older than `stale_ms` taken over.
    Default,
    /// The ingest daemon's rule.
    RespectLive,
    /// Only a holder that is stale and not alive.
    StaleUnlessLive,
}

/// `acquire` with the central log's rule: a holder is taken over only when it is stale and not a live process.
pub fn acquire_stale_unless_live(path: &str, p: Params) -> Option<Held> {
    acquire_with(path, p, Steal::StaleUnlessLive)
}

/// `acquire` with the ingest daemon's steal rule: a live holder is never taken over, however old its record (see
/// `stealable`). The rest is the same protocol.
pub fn acquire_respecting_live(path: &str, p: Params) -> Option<Held> {
    acquire_with(path, p, Steal::RespectLive)
}

fn acquire_with(path: &str, p: Params, respect_live: Steal) -> Option<Held> {
    acquire_core(path, p, respect_live, &mut Extra::default())
}

/// `acquire` with extra owner-record fields and the holder reported on refusal (`fields`, `onRefused` of `companion/lib/lock.js`);
/// the takeover rule is the age-only one of [`acquire`].
pub fn acquire_ex(path: &str, p: Params, extra: &mut Extra) -> Option<Held> {
    acquire_core(path, p, Steal::Default, extra)
}

fn refused_of(h: &Holder) -> Refused {
    let field = |k: &str| h.record.as_ref().and_then(|r| r.get(k)).and_then(serde_json::Value::as_str).map(str::to_string);
    Refused { pid: h.pid, age_ms: h.ts.map(|_| h.age_ms), version: field("version"), session_id: field("sessionId").filter(|s| !s.is_empty()), ts: h.ts }
}

fn acquire_core(path: &str, p: Params, respect_live: Steal, extra: &mut Extra) -> Option<Held> {
    if let Some(i) = path.rfind('/')
        && i > 0
    {
        crate::discard::harmless(std::fs::create_dir_all(&path[..i])); // keep: the write that follows fails too when the directory is missing
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(p.wait_ms);
    let mut retry_now = false;
    let mut first = true;
    let mut last: Option<Refused> = None;
    let refuse = |extra: &mut Extra, last: &Option<Refused>| extra.refused = last.clone();
    loop {
        if !first && !retry_now && std::time::Instant::now() >= deadline {
            refuse(extra, &last);
            return None;
        }
        first = false;
        retry_now = false;
        let ts = now_ms();
        let token = new_token(ts);
        match publish(path, &owner_record_with(ts, &token, &extra.fields)) {
            Published::Yes => return Some(Held { path: path.to_string(), token, p }),
            Published::Exists => {}
            Published::Failed => return None,
        }
        let Some(h) = inspect(path, &p) else { continue };
        last = Some(refused_of(&h));
        if stealable(&h, &p, respect_live) {
            // reclaimGuarded: only a holder of the takeover marker may rename or remove the lock, and it re-judges first.
            let r = match take_sidecar(path, &p) {
                None => None,
                Some(side) => {
                    let out = match inspect(path, &p) {
                        None => Reclaimed::Gone,
                        Some(fresh) if stealable(&fresh, &p, respect_live) => reclaim(path, &fresh),
                        Some(_) => Reclaimed::Caught,
                    };
                    release_unguarded(&side.path, &side.token);
                    Some(out)
                }
            };
            match r {
                Some(Reclaimed::Caught | Reclaimed::Failed) => {
                    refuse(extra, &last);
                    return None;
                }
                Some(other) => {
                    retry_now = other == Reclaimed::Done;
                    continue;
                }
                None => {} // busy: wait like a respected holder
            }
        }
        if std::time::Instant::now() >= deadline {
            refuse(extra, &last);
            return None;
        }
        std::thread::sleep(Duration::from_millis(p.step_ms));
    }
}

/// The three answers of [`Held::refresh`] (Node: `true`, `false`, `'error'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// The lock is still ours and its time was re-stamped.
    Ok,
    /// Definitive loss: the file is gone, or it parsed cleanly with another token.
    Lost,
    /// Not proof of loss (a torn or unreadable file, a failed write, a reclaimer at work): keep going and retry.
    Error,
}

impl Held {
    /// `refresh(handle)`: re-stamp `ts` of our own record with a temp file and a rename, under
    /// the reclaim marker so a stealer cannot publish its own lock between our token check and our rename.
    pub fn refresh(&self) -> Refresh {
        let Some(side) = take_sidecar(&self.path, &self.p) else { return Refresh::Error };
        let out = self.refresh_locked();
        release_unguarded(&side.path, &side.token);
        out
    }

    fn refresh_locked(&self) -> Refresh {
        let raw = match std::fs::read(&self.path) {
            Ok(b) => String::from_utf8_lossy(&b).to_string(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Refresh::Lost,
            Err(_) => return Refresh::Error,
        };
        let Some(mut cur) = parse_record(&raw) else { return Refresh::Error };
        if cur.get("token").and_then(serde_json::Value::as_str) != Some(self.token.as_str()) {
            return Refresh::Lost;
        }
        cur.insert("ts".to_string(), serde_json::json!(now_ms()));
        let tmp = format!("{}{}{}-{}", self.path, defaults::text("swarm_guard.lock_hb_infix"), std::process::id(), rand());
        let wrote = std::fs::write(&tmp, serde_json::Value::Object(cur).to_string()).and_then(|()| std::fs::rename(&tmp, &self.path));
        if wrote.is_err() {
            crate::discard::harmless(std::fs::remove_file(&tmp)); // keep: cleanup of our own temp; the failed write is the answer
            return Refresh::Error;
        }
        Refresh::Ok
    }

    /// `release(handle)`: true when our lock was removed; a lock that is no longer ours is left alone.
    pub fn release(self) -> bool {
        if std::fs::metadata(&self.path).is_err() {
            return false;
        }
        let mut side = None;
        for i in 0..self.p.release_tries {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(self.p.release_step_ms));
            }
            side = take_sidecar(&self.path, &self.p);
            if side.is_some() {
                break;
            }
        }
        match side {
            None => release_unguarded(&self.path, &self.token),
            Some(s) => {
                let r = release_unguarded(&self.path, &self.token);
                release_unguarded(&s.path, &s.token);
                r
            }
        }
    }
}

// ---- fenced commit (AFK flag, GH #426): additive, the acquire / steal rules above are unchanged for every other caller ----------

impl Held {
    /// Whether the lock file still carries this holder's token (missing, torn or another token: not ours).
    pub fn owns(&self) -> bool {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| parse_record(&String::from_utf8_lossy(&b)))
            .is_some_and(|r| r.get("token").and_then(serde_json::Value::as_str) == Some(self.token.as_str()))
    }
}

/// Test-only gate inside [`fenced_write`]: between the ownership check and the rename, a writer to a registered target meets the
/// barrier twice (paused, then resumed), so a test can take the lock over while the writer is provably inside its commit.
#[cfg(any(test, feature = "test-hooks"))]
pub static FENCE_GATE: std::sync::Mutex<Vec<(std::path::PathBuf, std::sync::Arc<std::sync::Barrier>)>> = std::sync::Mutex::new(Vec::new());

/// Test-only gates at the other points of [`fenced_write_if`] (GH #426): before the stage is written and after it is written
/// (before the ownership check); same barrier protocol as [`FENCE_GATE`].
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FencePhase {
    /// Before the stage is written.
    BeforeStage,
    /// After the stage is written, before the ownership check.
    AfterStage,
}

/// The registered gates of [`FencePhase`] points (target, phase, barrier).
#[cfg(any(test, feature = "test-hooks"))]
pub static FENCE_GATE_AT: std::sync::Mutex<Vec<(std::path::PathBuf, FencePhase, std::sync::Arc<std::sync::Barrier>)>> = std::sync::Mutex::new(Vec::new());

#[cfg(any(test, feature = "test-hooks"))]
fn gate_at(target: &std::path::Path, phase: FencePhase) {
    let gate = FENCE_GATE_AT.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(p, ph, _)| p == target && *ph == phase).map(|(_, _, b)| b.clone());
    if let Some(b) = gate {
        b.wait();
        b.wait();
    }
}

/// The staged copies of `target` (`<target><infix><token>`) live in its directory.
fn stage_prefix(target: &std::path::Path, infix: &str) -> Option<(std::path::PathBuf, String)> {
    if infix.is_empty() {
        return None; // an empty infix would make the target its own stage
    }
    let dir = target.parent()?.to_path_buf();
    let name = target.file_name()?.to_string_lossy().to_string();
    Some((dir, name + infix))
}

/// The fenced commit of `text` to `target` by the holder of `held`: stage `<target><infix><token>`, re-check that the lock is
/// still ours, then rename. `Ok(false)` = ownership was lost (nothing published, or the stage was swept by the new holder, so the
/// rename found nothing). With [`fence_sweep`] run by EVERY holder right after it takes the lock (before it reads `target`), a
/// holder whose lock was taken over can never publish over the new holder's write: its check passed only while it still owned
/// the lock, so its stage existed before the new holder's sweep; it either renamed before that sweep (the new holder then reads
/// it) or its rename finds no stage. The order stage, check, rename is load-bearing.
pub fn fenced_write(held: &Held, target: &std::path::Path, text: &str, infix: &str, sync: bool) -> std::io::Result<bool> {
    fenced_write_if(held, target, text, infix, sync, &|| true)
}

/// [`fenced_write`] with a precondition `still_valid`, evaluated under the lock after the ownership check, immediately before the
/// rename: when it is false the stage is discarded and nothing is published (`Ok(false)`). The AFK idle entry uses it to re-check
/// that no owner presence or `back` newer than its idle decision landed while it was committing (GH #426).
pub fn fenced_write_if(held: &Held, target: &std::path::Path, text: &str, infix: &str, sync: bool, still_valid: &dyn Fn() -> bool) -> std::io::Result<bool> {
    let Some((dir, prefix)) = stage_prefix(target, infix) else { return Ok(false) };
    let stage = dir.join(format!("{prefix}{}", held.token));
    #[cfg(any(test, feature = "test-hooks"))]
    gate_at(target, FencePhase::BeforeStage);
    let staged = std::fs::File::create(&stage).and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| if sync { f.sync_all() } else { Ok(()) }));
    if let Err(e) = staged {
        crate::discard::harmless(std::fs::remove_file(&stage)); // keep: cleanup of our own stage; the failed write is the answer
        return Err(e);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    gate_at(target, FencePhase::AfterStage);
    if !held.owns() {
        crate::discard::harmless(std::fs::remove_file(&stage)); // keep: the lock is not ours; the stage must never land
        return Ok(false);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    {
        let gate = FENCE_GATE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(p, _)| p == target).map(|(_, b)| b.clone());
        if let Some(b) = gate {
            b.wait();
            b.wait();
        }
    }
    if !still_valid() {
        crate::discard::harmless(std::fs::remove_file(&stage)); // keep: the decision is stale; the stage must never land
        return Ok(false);
    }
    match std::fs::rename(&stage, target) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => {
            crate::discard::harmless(std::fs::remove_file(&stage)); // keep: cleanup of our own stage; the failed rename is the answer
            Err(e)
        }
    }
}

/// Remove every staged copy of `target` (`<target><infix>*`): run by each holder right after it takes the lock, before it reads
/// `target`, so no earlier holder's pending commit can land after this holder's write. Returns how many were removed.
pub fn fence_sweep(target: &std::path::Path, infix: &str) -> u64 {
    let Some((dir, prefix)) = stage_prefix(target, infix) else { return 0 };
    let Ok(rd) = std::fs::read_dir(&dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}
