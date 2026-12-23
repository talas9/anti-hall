//! Workspace rows shared by checks of one daemon dispatch and by later calls from the same session.
use super::{Harness, detect::EnvMap, safety};
use crate::{
    defaults,
    mem::{self, BoundedCache, Registry, Spec},
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq)]
struct Context {
    cwd: Option<String>,
    directory: Option<(u64, u64)>,
    worktree: Option<String>,
    checkout: Option<Stamp>,
    // the checked-out branch: a linked worktree switches its HEAD without touching its `.git` pointer file
    head: Option<Stamp>,
    hash: String,
    pristine: bool,
    trust: Option<Stamp>,
    binary: Option<Stamp>,
    generation: u64,
}

type Stamp = (u64, u64, i64, i64);

/// The stamp of the HEAD of the checkout `dir` is in (its `.git` directory, or the git directory a linked worktree's `.git` file names).
fn head_stamp(dir: &Path) -> Option<Stamp> {
    let dot_git = dir.ancestors().map(|d| d.join(defaults::text("gitcache.dot_git"))).find(|g| g.exists())?;
    let git_dir = if dot_git.is_file() {
        // T-1181: the caller's checkout; a blocked one has no stamp
        let text = crate::fsgate::read_to_string(&dot_git).ok()?;
        let named = text.lines().find_map(|l| l.strip_prefix(defaults::text("gitcache.gitdir_prefix")))?.trim();
        dot_git.parent()?.join(named)
    } else {
        dot_git
    };
    git_dir.join(defaults::text("gitcache.file_head")).metadata().ok().map(stamp)
}
fn stamp(m: Metadata) -> Stamp {
    (m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
}

// Keep the source field as well as the value: a terminal handle cannot alias a session id.
pub(super) type Session = (String, String, String);
type Answer = Option<Value>;
struct HookRow {
    session: Option<Session>,
    context: Context,
    answer: Answer,
}

struct Hook {
    cwd: Option<String>,
    row: Option<HookRow>,
}

pub(super) fn hook_cwd() -> Option<String> {
    HOOK.with_borrow(|hook| hook.as_ref()?.cwd.clone())
}

thread_local! {
    static HOOK: RefCell<Option<Hook>> = RefCell::default();
}

/// Share the first workspace row (including absence) among the synchronous checks of this hook only.
pub fn with_hook<T>(cwd: Option<&str>, checks: impl FnOnce() -> T) -> T {
    struct Restore(Option<Hook>);
    impl Drop for Restore {
        fn drop(&mut self) {
            HOOK.set(self.0.take());
        }
    }
    let _restore = Restore(HOOK.replace(Some(Hook { cwd: cwd.map(str::to_owned), row: None })));
    checks()
}

/// A row is one session's answer for one folder: a session that alternates folders keeps both.
type Key = (Session, Option<String>);

struct Sessions {
    rows: BoundedCache<Key, (Context, Instant, Value)>,
    // The last answer a lookup gave that was not kept as a row (a failure, incomplete evidence): what the non-waiting read
    // ([`peek`]) reports until a later lookup replaces it. Never consulted by the waiting path, which retries such answers.
    unkept: Mutex<HashMap<Key, (Context, Instant, Answer)>>,
    flights: Mutex<Flights>,
    available: Condvar,
}

#[derive(Default)]
struct Flights {
    // Only active readers own a key, up to the registry entry cap.
    keys: Vec<Key>,
}

struct Flight<'a>(&'a Sessions, &'a Key);

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut flights = self.0.flights.lock().unwrap_or_else(|e| e.into_inner());
        flights.keys.retain(|key| key != self.1);
        self.0.available.notify_all();
    }
}

impl Sessions {
    fn new(reg: &Registry) -> Self {
        let spec = Spec::new("lookup_cache", "mem.lookup_cache_soft_bytes", "mem.lookup_cache_hard_bytes", "mem.lookup_cache_low_water_pct")
            .with_entries("harness.lookup_cache_max_entries");
        Self { rows: BoundedCache::new(reg, spec), unkept: Mutex::default(), flights: Mutex::default(), available: Condvar::new() }
    }

    // Evicting a completed row cannot remove the lock for a lookup still in progress.
    fn flight<'a>(&'a self, key: &'a Key) -> Option<Flight<'a>> {
        let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        let limit = self.rows.budget().max_entries().max(1);
        let busy = |f: &mut Flights| f.keys.len() >= limit || f.keys.contains(key);
        if busy(&mut flights) {
            let _wait = defaults::text_if_shipped("harness.lookup_wait_label").map(|label| crate::deadline::waiting(label, ""));
            let key_ms = if defaults::has("harness.lookup_wait_ms") { "harness.lookup_wait_ms" } else { "daemon.request_hard_ms" };
            let timeout = crate::deadline::clamp(defaults::millis(key_ms));
            // One budget across all notifications, including unrelated lookups. Never take over a live flight.
            (flights, _) = self.available.wait_timeout_while(flights, timeout, busy).unwrap_or_else(|e| e.into_inner());
            if busy(&mut flights) {
                return None;
            }
        }
        flights.keys.push(key.clone());
        Some(Flight(self, key))
    }

    fn row(&self, session: Session, context: &Context, ttl: Duration, complete: impl FnOnce(&Value) -> bool, read: impl FnOnce() -> Answer) -> Answer {
        let slot: Key = (session, context.cwd.clone());
        let _flight = self.flight(&slot)?;
        if let Some((key, at, answer)) = self.rows.get(&slot)
            && key == *context
            && at.elapsed() < ttl
            && context.directory.is_some()
        {
            crate::metrics::bump("harness_lookup_cache", &[("result", "hit")]);
            return Some(answer);
        }
        // the expired row stays readable to the non-waiting read until this lookup replaces it
        let answer = read();
        let kept = match &answer {
            Some(answer) if context.directory.is_some() && context.binary.is_some() && !ttl.is_zero() && complete(answer) => {
                let key_bytes = slot.0.0.len() + slot.0.1.len() + slot.0.2.len();
                let bytes = key_bytes * 2
                    + context.hash.len()
                    + context.cwd.as_ref().map_or(0, String::len)
                    + context.worktree.as_ref().map_or(0, String::len)
                    + answer.to_string().len();
                self.rows.insert(slot.clone(), (context.clone(), Instant::now(), answer.clone()), bytes)
            }
            _ => false,
        };
        let mut unkept = self.unkept.lock().unwrap_or_else(|e| e.into_inner());
        if kept {
            unkept.remove(&slot);
        } else {
            self.rows.remove(&slot);
            let cap = self.rows.budget().max_entries().max(1);
            if unkept.len() >= cap && !unkept.contains_key(&slot) {
                // bounded like the rows: the oldest unkept answer goes first
                if let Some(oldest) = unkept.iter().min_by_key(|(_, (_, at, _))| *at).map(|(k, _)| k.clone()) {
                    unkept.remove(&oldest);
                }
            }
            unkept.insert(slot.clone(), (context.clone(), Instant::now(), answer.clone()));
        }
        answer
    }

    /// What this session's last lookup for `context` left, without waiting on a lookup in flight.
    fn last(&self, session: &Session, context: &Context) -> Last {
        let slot: Key = (session.clone(), context.cwd.clone());
        if let Some((key, at, answer)) = self.rows.get(&slot)
            && key == *context
        {
            return Last::Row(at.elapsed(), answer);
        }
        let unkept = self.unkept.lock().unwrap_or_else(|e| e.into_inner());
        match unkept.get(&slot).filter(|(key, _, _)| key == context) {
            Some((_, at, _)) => Last::Failed(at.elapsed()),
            None => Last::None,
        }
    }
}

/// What [`Sessions::last`] found.
enum Last {
    /// A completed answer and its age.
    Row(Duration, Value),
    /// The last lookup failed or came back without the evidence the role needs, this long ago: no answer, never a role.
    Failed(Duration),
    None,
}

fn sessions() -> &'static Sessions {
    static SESSIONS: OnceLock<Sessions> = OnceLock::new();
    SESSIONS.get_or_init(|| Sessions::new(mem::global()))
}

pub(super) fn session_key(h: &Harness, env: &EnvMap) -> Option<Session> {
    ["session_id", defaults::text("harness.field_terminal_handle")]
        .into_iter()
        .find_map(|name| super::detect::env_identity(&h.file, env, name).map(|id| (h.name.clone(), name.to_string(), id)))
}

/// What a lookup's answer depends on besides the session: a change to any of it is a different question.
fn context_of(h: &Harness, env: &EnvMap, cwd: Option<&str>) -> Context {
    let directory = cwd.map(Path::new).filter(|p| p.is_absolute());
    Context {
        cwd: cwd.map(str::to_owned),
        directory: directory.and_then(|p| p.metadata().ok()).map(|m| (m.dev(), m.ino())),
        worktree: super::detect::env_identity(&h.file, env, "worktree_id"),
        checkout: directory.and_then(|p| p.ancestors().find_map(|d| d.join(defaults::text("gitcache.dot_git")).metadata().ok().map(stamp))),
        head: directory.and_then(head_stamp),
        binary: super::op::lookup_env().and_then(|own| super::detect::resolve_known_bin(&h.file.harness.bin, &own)).and_then(|p| p.metadata().ok()).map(stamp),
        hash: h.sha256.clone(),
        pristine: h.pristine_identical,
        trust: safety::trust_path().and_then(|p| p.metadata().ok()).map(stamp),
        generation: defaults::generation(),
    }
}

/// Whether a daemon dispatch shares workspace rows on this thread ([`with_hook`]): only then can a row outlive the call.
pub fn hook_active() -> bool {
    HOOK.with_borrow(Option::is_some)
}

/// What the non-waiting read ([`peek`]) found for one op.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Peek {
    /// The answer the daemon already holds; `refresh`: it is older than `harness.lookup_cache_ttl_ms`, so a background lookup
    /// should replace it.
    Known { answer: Answer, refresh: bool },
    /// No answer is held yet. `refresh`: a background lookup can supply one; false when nothing could ever be held for this
    /// question (no dispatch, session or directory, no reuse configured, an op the cache does not keep): only the waiting path
    /// answers it.
    Cold { refresh: bool },
    /// A completed lookup produced no usable row. Keep that evidence while
    /// a replacement is due, even for callers spaced farther apart than the TTL.
    Retry { refresh: bool },
}

/// The workspace row the daemon already holds for this session and context, read without waiting on a lookup in flight and
/// without starting one. The last answer is served for up to `harness.lookup_cache_stale_ms` while its context (directory,
/// checkout, binary, trust file, harness file) is unchanged; past `harness.lookup_cache_ttl_ms` it asks for a background refresh.
pub(super) fn peek(h: &Harness, env: &EnvMap, cwd: Option<&str>, table: &safety::Table, op: &str, session: Option<&Session>) -> Peek {
    if op != "self.workspace" || !hook_active() {
        return Peek::Cold { refresh: false };
    }
    if safety::admit(table, h, op, &safety::Caller::Lookup).is_err() {
        // the waiting path refuses it without a process too
        return Peek::Known { answer: None, refresh: false };
    }
    let context = context_of(h, env, cwd);
    if let Some(hit) =
        HOOK.with_borrow(|hook| hook.as_ref()?.row.as_ref().filter(|r| r.session.as_ref() == session && r.context == context).map(|r| r.answer.clone()))
    {
        crate::metrics::bump("harness_lookup_cache", &[("result", "hit")]);
        return Peek::Known { answer: hit, refresh: false };
    }
    let ttl = Duration::from_millis(defaults::num("harness.lookup_cache_ttl_ms"));
    let (Some(session), Some(_)) = (session, context.directory) else { return Peek::Cold { refresh: false } };
    if ttl.is_zero() {
        return Peek::Cold { refresh: false };
    }
    let stale = Duration::from_millis(defaults::num("harness.lookup_cache_stale_ms")).max(ttl);
    match sessions().last(session, &context) {
        Last::Row(age, answer) if age < stale => {
            let refresh = age >= ttl;
            crate::metrics::bump("harness_lookup_cache", &[("result", if refresh { "stale" } else { "hit" })]);
            Peek::Known { answer: Some(answer), refresh }
        }
        Last::Failed(age) => {
            crate::metrics::bump("harness_lookup_cache", &[("result", "failed")]);
            Peek::Retry { refresh: age >= ttl }
        }
        _ => {
            crate::metrics::bump("harness_lookup_cache", &[("result", "cold")]);
            Peek::Cold { refresh: true }
        }
    }
}

/// One background refresh in flight per session and directory; dropping it lets the next one start.
pub struct Refreshing(Session, Option<String>);

/// The refreshes in flight: a session and the directory it asked about.
type InFlight = Vec<(Session, Option<String>)>;

fn refreshing() -> &'static Mutex<InFlight> {
    static REFRESHING: OnceLock<Mutex<InFlight>> = OnceLock::new();
    REFRESHING.get_or_init(Mutex::default)
}

impl Drop for Refreshing {
    fn drop(&mut self) {
        let mut all = refreshing().lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(s, c)| !(*s == self.0 && *c == self.1));
    }
}

/// Claim the background refresh of `session` at `cwd`: `None` when one is already in flight (the requests coalesce) or as many
/// as `harness.lookup_cache_max_entries` are.
pub(super) fn begin_refresh(session: Session, cwd: Option<String>) -> Option<Refreshing> {
    let mut all = refreshing().lock().unwrap_or_else(|e| e.into_inner());
    let cap = (defaults::num("harness.lookup_cache_max_entries") as usize).max(1);
    if all.len() >= cap || all.iter().any(|(s, c)| *s == session && *c == cwd) {
        crate::metrics::bump("harness_lookup_refresh", &[("result", "coalesced")]);
        return None;
    }
    all.push((session.clone(), cwd.clone()));
    crate::metrics::bump("harness_lookup_refresh", &[("result", "started")]);
    Some(Refreshing(session, cwd))
}

pub(super) fn workspace_row(
    h: &Harness,
    env: &EnvMap,
    cwd: Option<&str>,
    table: &safety::Table,
    op: &str,
    session: Option<&Session>,
    read: impl FnOnce(&str) -> Answer,
) -> Answer {
    if op != "self.workspace" || !HOOK.with_borrow(Option::is_some) {
        return read("bypass");
    }
    let context = context_of(h, env, cwd);
    if safety::admit(table, h, op, &safety::Caller::Lookup).is_err() {
        if let Some(key) = session {
            let sessions = sessions();
            let slot: Key = (key.clone(), context.cwd.clone());
            let _flight = sessions.flight(&slot);
            sessions.rows.remove(&slot);
        }
        HOOK.with_borrow_mut(|h| {
            if let Some(h) = h {
                h.row = None;
            }
        });
        return read("bypass"); // keep the ordinary refusal and telemetry
    }
    if let Some(hit) =
        HOOK.with_borrow(|hook| hook.as_ref()?.row.as_ref().filter(|r| r.session.as_ref() == session && r.context == context).map(|r| r.answer.clone()))
    {
        crate::metrics::bump("harness_lookup_cache", &[("result", "hit")]);
        return hit;
    }
    // A successful envelope can still lack the fields needed to resolve the role.
    // Share that row within this hook, then let the next hook obtain fresh evidence.
    let complete = |row: &Value| {
        h.file
            .role
            .child_when_any
            .iter()
            .filter(|c| c.op.as_deref() == Some(op))
            .filter_map(|c| c.field.as_deref())
            .all(|f| super::parse::first(row, f).is_some())
    };
    let read = || {
        crate::metrics::bump("harness_lookup_cache", &[("result", "miss")]);
        read("miss")
    };
    let answer = match session.cloned() {
        Some(key) => sessions().row(key, &context, Duration::from_millis(defaults::num("harness.lookup_cache_ttl_ms")), complete, read),
        None => read(),
    };
    HOOK.with_borrow_mut(|h| {
        if let Some(h) = h {
            h.row = Some(HookRow { session: session.cloned(), context, answer: answer.clone() });
        }
    });
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_context() -> Context {
        Context {
            cwd: None,
            directory: Some((1, 1)),
            worktree: None,
            checkout: None,
            head: None,
            hash: String::new(),
            pristine: true,
            trust: None,
            binary: Some((1, 1, 0, 0)),
            generation: 0,
        }
    }

    #[test]
    fn busy_flight_times_out_without_a_second_lookup_or_removing_the_owner() {
        let reg = Registry::new(Box::new(|_| 1), Box::new(|_| {}));
        let cache = Sessions::new(&reg);
        let session = (String::new(), String::new(), "held".to_owned());
        let slot = (session.clone(), None);
        let first = cache.flight(&slot).unwrap();
        crate::deadline::begin(Instant::now());
        let window = crate::deadline::cap_check(Duration::from_millis(10));
        let start = Instant::now();
        let answer = cache.row(session, &fixture_context(), Duration::ZERO, |_| true, || panic!("second reader ran"));
        assert!(answer.is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(cache.flight(&slot).is_none());
        drop(window);
        crate::deadline::end();
        drop(first);
        assert!(cache.flight(&slot).is_some());
    }

    #[test]
    fn oldest_session_is_evicted_at_the_entry_bound() {
        let reg = Registry::new(Box::new(|key| if key == "harness.lookup_cache_max_entries" { 2 } else { 0 }), Box::new(|_| {}));
        let cache = Sessions::new(&reg);
        let context = fixture_context();
        let key = |id: &str| (String::new(), String::new(), id.to_owned());
        let slot = |id: &str| (key(id), None);
        for id in ["first", "second", "third"] {
            cache.row(key(id), &context, Duration::MAX, |_| true, || Some(Value::Bool(true)));
        }
        assert_eq!(cache.rows.len(), 2);
        assert!(cache.rows.get(&slot("first")).is_none());
        assert!(cache.rows.get(&slot("second")).is_some());
        assert!(cache.rows.get(&slot("third")).is_some());
        let refreshed = cache.row(key("third"), &context, Duration::ZERO, |_| true, || Some(Value::Bool(false)));
        assert_eq!(refreshed, Some(Value::Bool(false)), "zero TTL expires even the newest row");
        assert!(cache.rows.get(&slot("third")).is_none());
    }
}
