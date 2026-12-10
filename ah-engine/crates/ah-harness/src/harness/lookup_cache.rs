//! Workspace rows shared by checks of one daemon dispatch and by later calls from the same session.
use super::{Harness, detect::EnvMap, safety};
use crate::{
    defaults,
    mem::{self, BoundedCache, Registry, Spec},
};
use serde_json::Value;
use std::cell::RefCell;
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
    hash: String,
    pristine: bool,
    trust: Option<Stamp>,
    binary: Option<Stamp>,
    generation: u64,
}

type Stamp = (u64, u64, i64, i64);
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

struct Sessions {
    rows: BoundedCache<Session, (Context, Instant, Value)>,
    flights: Mutex<Flights>,
    available: Condvar,
}

#[derive(Default)]
struct Flights {
    // Only active readers own a key, up to the registry entry cap.
    keys: Vec<Session>,
}

struct Flight<'a>(&'a Sessions, &'a Session);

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
        Self { rows: BoundedCache::new(reg, spec), flights: Mutex::default(), available: Condvar::new() }
    }

    // Evicting a completed row cannot remove the lock for a lookup still in progress.
    fn flight<'a>(&'a self, key: &'a Session) -> Flight<'a> {
        let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        let limit = self.rows.budget().max_entries().max(1);
        while flights.keys.len() >= limit || flights.keys.contains(key) {
            flights = self.available.wait(flights).unwrap_or_else(|e| e.into_inner());
        }
        flights.keys.push(key.clone());
        Flight(self, key)
    }

    fn row(&self, session: Session, context: &Context, ttl: Duration, complete: impl FnOnce(&Value) -> bool, read: impl FnOnce() -> Answer) -> Answer {
        let _flight = self.flight(&session);
        if let Some((key, at, answer)) = self.rows.get(&session)
            && key == *context
            && at.elapsed() < ttl
            && context.directory.is_some()
        {
            crate::metrics::bump("harness_lookup_cache", &[("result", "hit")]);
            return Some(answer);
        }
        self.rows.remove(&session);
        let answer = read()?;
        if context.directory.is_some() && context.binary.is_some() && !ttl.is_zero() && complete(&answer) {
            let key_bytes = session.0.len() + session.1.len() + session.2.len();
            let bytes = key_bytes * 2
                + context.hash.len()
                + context.cwd.as_ref().map_or(0, String::len)
                + context.worktree.as_ref().map_or(0, String::len)
                + answer.to_string().len();
            self.rows.insert(session.clone(), (context.clone(), Instant::now(), answer.clone()), bytes);
        }
        Some(answer)
    }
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
    let directory = cwd.map(Path::new).filter(|p| p.is_absolute());
    let context = Context {
        cwd: cwd.map(str::to_owned),
        directory: directory.and_then(|p| p.metadata().ok()).map(|m| (m.dev(), m.ino())),
        worktree: super::detect::env_identity(&h.file, env, "worktree_id"),
        checkout: directory.and_then(|p| p.ancestors().find_map(|d| d.join(defaults::text("gitcache.dot_git")).metadata().ok().map(stamp))),
        binary: super::op::lookup_env().and_then(|own| super::detect::resolve_known_bin(&h.file.harness.bin, &own)).and_then(|p| p.metadata().ok()).map(stamp),
        hash: h.sha256.clone(),
        pristine: h.pristine_identical,
        trust: safety::trust_path().and_then(|p| p.metadata().ok()).map(stamp),
        generation: defaults::generation(),
    };
    if safety::admit(table, h, op, &safety::Caller::Lookup).is_err() {
        if let Some(key) = session {
            let sessions = sessions();
            let _flight = sessions.flight(key);
            sessions.rows.remove(key);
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

    #[test]
    fn oldest_session_is_evicted_at_the_entry_bound() {
        let reg = Registry::new(Box::new(|key| if key == "harness.lookup_cache_max_entries" { 2 } else { 0 }), Box::new(|_| {}));
        let cache = Sessions::new(&reg);
        let context = Context {
            cwd: None,
            directory: Some((1, 1)),
            worktree: None,
            checkout: None,
            hash: String::new(),
            pristine: true,
            trust: None,
            binary: Some((1, 1, 0, 0)),
            generation: 0,
        };
        let key = |id: &str| (String::new(), String::new(), id.to_owned());
        for id in ["first", "second", "third"] {
            cache.row(key(id), &context, Duration::MAX, |_| true, || Some(Value::Bool(true)));
        }
        assert_eq!(cache.rows.len(), 2);
        assert!(cache.rows.get(&key("first")).is_none());
        assert!(cache.rows.get(&key("second")).is_some());
        assert!(cache.rows.get(&key("third")).is_some());
        let refreshed = cache.row(key("third"), &context, Duration::ZERO, |_| true, || Some(Value::Bool(false)));
        assert_eq!(refreshed, Some(Value::Bool(false)), "zero TTL expires even the newest row");
        assert!(cache.rows.get(&key("third")).is_none());
    }
}
