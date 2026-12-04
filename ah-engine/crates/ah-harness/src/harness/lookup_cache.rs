//! Workspace rows shared by checks of one daemon dispatch and by later calls from the same session.
use super::{Harness, detect::EnvMap, safety};
use crate::defaults;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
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
type Session = (String, String, String);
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

type Slot = Arc<Mutex<Option<(Context, Instant, Value)>>>;
static SESSIONS: LazyLock<Mutex<HashMap<Session, Slot>>> = LazyLock::new(Default::default);

fn session_row(session: Session, context: &Context, complete: impl FnOnce(&Value) -> bool, read: impl FnOnce() -> Answer) -> Answer {
    let ttl = Duration::from_millis(defaults::num("harness.lookup_cache_ttl_ms"));
    let row = {
        let mut sessions = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, slot| {
            Arc::strong_count(slot) > 1 || slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|(_, at, _)| at.elapsed() < ttl)
        });
        sessions.entry(session).or_default().clone()
    };
    // Serialize misses for this session without holding up a lookup for a different session.
    let mut cached = row.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((key, at, answer)) = cached.as_ref()
        && key == context
        && at.elapsed() < ttl
        && context.directory.is_some()
    {
        return Some(answer.clone());
    }
    *cached = None;
    let answer = read()?;
    if context.directory.is_some() && context.binary.is_some() && !ttl.is_zero() && complete(&answer) {
        *cached = Some((context.clone(), Instant::now(), answer.clone()));
    }
    Some(answer)
}

pub(super) fn workspace_row(h: &Harness, env: &EnvMap, cwd: Option<&str>, table: &safety::Table, op: &str, read: impl FnOnce() -> Answer) -> Answer {
    if op != "self.workspace" || !HOOK.with_borrow(Option::is_some) {
        return read();
    }
    let field = |name| super::detect::env_identity(&h.file, env, name);
    let session = ["session_id", defaults::text("harness.field_terminal_handle")]
        .into_iter()
        .find_map(|name| field(name).map(|id| (h.name.clone(), name.to_string(), id)));
    let directory = cwd.map(Path::new).filter(|p| p.is_absolute());
    let context = Context {
        cwd: cwd.map(str::to_owned),
        directory: directory.and_then(|p| p.metadata().ok()).map(|m| (m.dev(), m.ino())),
        worktree: field("worktree_id"),
        checkout: directory.and_then(|p| p.ancestors().find_map(|d| d.join(defaults::text("gitcache.dot_git")).metadata().ok().map(stamp))),
        binary: super::op::lookup_env().and_then(|own| super::detect::resolve_known_bin(&h.file.harness.bin, &own)).and_then(|p| p.metadata().ok()).map(stamp),
        hash: h.sha256.clone(),
        pristine: h.pristine_identical,
        trust: safety::trust_path().and_then(|p| p.metadata().ok()).map(stamp),
        generation: defaults::generation(),
    };
    if safety::admit(table, h, op, &safety::Caller::Lookup).is_err() {
        if let Some(key) = &session {
            SESSIONS.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
        }
        HOOK.with_borrow_mut(|h| {
            if let Some(h) = h {
                h.row = None;
            }
        });
        return read(); // keep the ordinary refusal and telemetry
    }
    if let Some(hit) = HOOK.with_borrow(|hook| hook.as_ref()?.row.as_ref().filter(|r| r.session == session && r.context == context).map(|r| r.answer.clone())) {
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
    let answer = match session.clone() {
        Some(key) => session_row(key, &context, complete, read),
        None => read(),
    };
    HOOK.with_borrow_mut(|h| {
        if let Some(h) = h {
            h.row = Some(HookRow { session, context, answer: answer.clone() });
        }
    });
    answer
}
