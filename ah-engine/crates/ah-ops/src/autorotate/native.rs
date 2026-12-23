//! Orca's own clear of one chat (GH #1442): the one request the chat box itself makes for `/clear`. The Orca CLI has no verb for it
//! (stablyai/orca#62332) and the same text sent as a message freezes the chat.
//!
//! Deliberately narrow: this file can make exactly two calls: the clear, `auto_rotate.native.method` with `auto_rotate.native.command`,
//! for the one chat whose rotation request the job is handling, and the cancel of one named running turn (`force_stop.method`) that
//! `agents stop <chat> --force` asks for (T-1174). It is not an RPC client. Orca's local access key is read from
//! its runtime file at the moment of the call, goes into that one request line and nowhere else: no error, log, marker or output names
//! it ([`scrub`]). Anything unexpected (a missing file, another shape, a refusal) sends nothing more and is told to the owner.
use crate::defaults;
use ring::rand::SecureRandom;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How the one call ended. The text is safe to log.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// Orca completed the clear.
    Cleared,
    /// Nothing was cleared: not sent, or Orca refused it.
    Failed(String),
    /// Nothing was sent and nothing ever will be: the chat no longer runs the session that asked.
    Ended(String),
    /// Sent, but no answer that settles it ([`confirmed`] asks Orca's record later).
    Doubt(String),
}

fn cfg(key: &str) -> &'static str {
    defaults::raw("auto_rotate.native").str_field(key)
}

/// Orca's user-data directory: its own variable, else the first configured place under the home directory that exists.
pub fn user_dir(home: &Path, env: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(d) = env.get(cfg("dir_env")).filter(|d| Path::new(d).is_absolute()) {
        return Some(PathBuf::from(d));
    }
    defaults::list("auto_rotate.native_dirs").iter().map(|d| home.join(d)).find(|d| d.is_dir())
}

/// Owned by this user and writable by nobody else.
fn private(path: &Path) -> bool {
    // SAFETY: geteuid takes no argument and cannot fail
    let me = unsafe { libc::geteuid() };
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.file_type().is_symlink() && m.uid() == me && m.mode() & 0o022 == 0)
}

/// One row of a store query: a text column and a number column, either of which may be absent.
type Row = (Option<String>, Option<i64>);

fn query(dir: &Path, sql: &str, args: &[&str]) -> Result<Option<Row>, String> {
    use rusqlite::OpenFlags;
    let run = || -> rusqlite::Result<Option<Row>> {
        let c = rusqlite::Connection::open_with_flags(dir.join(cfg("db_file")), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        c.busy_timeout(Duration::from_millis(defaults::num("auto_rotate.native_db_wait_ms")))?;
        let mut st = c.prepare(sql)?;
        let mut rows = st.query(rusqlite::params_from_iter(args))?;
        rows.next()?.map(|r| Ok((r.get(0)?, r.get(1)?))).transpose()
    };
    run().map_err(|e| defaults::render("auto_rotate.msg_native_record", &[("error", &e)]))
}

/// Whether Orca's record says that clear `op` of chat `id` was completed.
pub fn confirmed(dir: &Path, id: &str, op: &str) -> bool {
    matches!(query(dir, cfg("confirm_query"), &[id, op]), Ok(Some((Some(state), _))) if state == cfg("done_state"))
}

/// Whether Orca's record says that a clear of chat `id` was completed after `since_ms` (the handover the request names).
fn cleared_since(dir: &Path, id: &str, since_ms: f64) -> bool {
    matches!(query(dir, cfg("cleared_query"), &[id, cfg("command")]), Ok(Some((Some(state), Some(at)))) if state == cfg("done_state") && at as f64 > since_ms)
}

/// A fresh operation id: `<epoch ms>-<32 hex digits>`.
pub fn operation_id(now_ms: u64) -> Option<String> {
    let mut b = u128::MIN.to_ne_bytes();
    ring::rand::SystemRandom::new().fill(&mut b).ok()?;
    Some(format!("{now_ms}-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()))
}

/// Orca's fingerprint of the request: SHA-256 of its key-sorted JSON.
pub fn fingerprint(id: &str) -> String {
    let text = format!("{{\"fields\":{{\"command\":{}}},\"method\":{},\"sessionId\":{}}}", json!(cfg("command")), json!(cfg("method")), json!(id));
    ah_core::hex::sha256_hex(text.as_bytes())
}

/// `text` for a log, or a fixed word when it holds the key.
fn scrub(text: &str, key: &str) -> String {
    if !key.is_empty() && text.contains(key) { defaults::text("auto_rotate.msg_native_shape").to_string() } else { text.to_string() }
}

/// The host has adopted a different thread since the clear.
pub fn replaced(dir: &Path, id: &str, previous: Option<&str>) -> bool {
    matches!(query(dir, cfg("record_query"), &[id]), Ok(Some((Some(owner), Some(_)))) if !owner.is_empty() && previous.is_some_and(|old| !old.is_empty() && old != owner))
}

/// Clear chat `id`, which must still run the native session `native` (Orca's own record says so): the request that names a chat proves
/// with it that it came from that chat. A chat that runs another session ends the request ([`Reply::Ended`]); so does one with no native
/// session at all, but only once Orca completed a clear after `since_ms` (without one the session may simply not be adopted yet).
pub fn clear(dir: &Path, id: &str, native: &str, since_ms: Option<f64>, op: &str) -> Reply {
    let shape = || defaults::text("auto_rotate.msg_native_shape").to_string();
    let record = match query(dir, cfg("record_query"), &[id]) {
        Ok(r) => r,
        Err(e) => return Reply::Failed(e),
    };
    let Some((owner, fence)) = record else { return Reply::Failed(shape()) };
    let other = || defaults::text("auto_rotate.msg_native_owner").to_string();
    match owner.as_deref().filter(|o| !o.is_empty()) {
        Some(o) if !native.is_empty() && o != native => return Reply::Ended(other()),
        Some(_) if native.is_empty() => return Reply::Failed(other()),
        Some(_) => {}
        None if since_ms.is_some_and(|since| cleared_since(dir, id, since)) => return Reply::Ended(other()),
        None => return Reply::Failed(shape()),
    }
    let Some(fence) = fence else { return Reply::Failed(shape()) };
    let params = json!({"envelope": envelope(id, op, fence, &fingerprint(id)), "command": cfg("command")});
    match send(dir, op, cfg("method"), &params, defaults::num("auto_rotate.native_timeout_ms"), &completed) {
        Sent::Done(()) => Reply::Cleared,
        Sent::Refused(why) => Reply::Failed(why),
        Sent::Doubt(why) => Reply::Doubt(why),
    }
}

/// Orca's record of chat `id` as the one JSON object `sql` selects (its first column; ?1 is the chat id). `None`: Orca has no such chat.
pub fn record(dir: &Path, id: &str, sql: &str) -> Result<Option<Value>, String> {
    let Some((Some(text), _)) = query(dir, sql, &[id])? else { return Ok(None) };
    serde_json::from_str(&text).map(Some).map_err(|e| defaults::render("auto_rotate.msg_native_record", &[("error", &e)]))
}

/// How a cancel ended. The text is safe to log.
#[derive(Debug, PartialEq, Eq)]
pub enum Cancel {
    /// Orca took it: the process ends a little later.
    Taken,
    /// Orca answered that it cancelled nothing (the turn is not the running one).
    Nothing,
    /// Not sent, or Orca refused it.
    Failed(String),
    /// Sent, but no answer that settles it: the process and the lease tell.
    Doubt(String),
}

/// The fingerprint of a cancel of `turn` in chat `id`: SHA-256 of its key-sorted JSON, as [`fingerprint`].
pub fn cancel_fingerprint(id: &str, turn: &str) -> String {
    let method = defaults::text("force_stop.method");
    let text = format!("{{\"fields\":{{\"turnId\":{}}},\"method\":{},\"sessionId\":{}}}", json!(turn), json!(method), json!(id));
    ah_core::hex::sha256_hex(text.as_bytes())
}

/// Cancel the running turn `turn` of chat `id` (T-1174), which ends its process and leaves the chat resumable. Orca enforces only the turn
/// id and takes this from anyone: the caller has settled whose chat it is, and that the turn, `fence` and process are current.
pub fn cancel(dir: &Path, id: &str, turn: &str, fence: i64, op: &str) -> Cancel {
    if turn.is_empty() || op.is_empty() {
        return Cancel::Failed(defaults::text("auto_rotate.msg_native_shape").to_string()); // without a turn Orca would cancel whatever runs
    }
    let params = json!({"envelope": envelope(id, op, fence, &cancel_fingerprint(id, turn)), "turnId": turn});
    let settle = |result: &Value| {
        let value = result.get("value")?;
        let cancelled = value.get("cancelled").and_then(Value::as_bool)?;
        // "nothing cancelled" stands on its own; only an answer that claims a cancel must name the turn that was asked for
        let same = value.get("turnId").and_then(Value::as_str) == Some(turn);
        (same || !cancelled).then_some(Ok::<bool, String>(cancelled))
    };
    match send(dir, op, defaults::text("force_stop.method"), &params, defaults::num("force_stop.timeout_ms"), &settle) {
        Sent::Done(true) => Cancel::Taken,
        Sent::Done(false) => Cancel::Nothing,
        Sent::Refused(why) => Cancel::Failed(why),
        Sent::Doubt(why) => Cancel::Doubt(why),
    }
}

fn envelope(id: &str, op: &str, fence: i64, print: &str) -> Value {
    json!({"sessionId": id, "clientOperationId": op, "expectedRuntimeFence": fence, "payloadFingerprint": print})
}

/// What became of the one request [`send`] made. The texts hold no key.
enum Sent<T> {
    Done(T),
    Refused(String),
    Doubt(String),
}

/// What an accepted answer's `result` says: done, refused (why), or `None` when it settles nothing.
type Settle<'a, T> = dyn Fn(&Value) -> Option<Result<T, String>> + 'a;

/// Send one request to Orca's private local socket and read its answer. Used by [`clear`] and [`cancel`] only.
fn send<T>(dir: &Path, op: &str, method: &str, params: &Value, wait_ms: u64, settle: &Settle<'_, T>) -> Sent<T> {
    let shape = || defaults::text("auto_rotate.msg_native_shape").to_string();
    let file = dir.join(cfg("runtime_file"));
    if !private(&file) {
        return Sent::Refused(shape());
    }
    let Some(meta) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return Sent::Refused(shape()) };
    let text = |k: &str| meta.get(k).and_then(Value::as_str).unwrap_or_default();
    let (key, runtime) = (text(cfg("key_field")), text(cfg("runtime_field")));
    let one = meta.get(cfg("transport_field")).cloned().unwrap_or(Value::Null);
    let all = meta.get(cfg("transports_field")).and_then(Value::as_array).cloned().unwrap_or_else(|| vec![one]);
    let socket =
        all.iter().find(|t| t.get("kind").and_then(Value::as_str) == Some(cfg("transport_kind"))).and_then(|t| t.get("endpoint")).and_then(Value::as_str);
    let Some(socket) = socket.map(Path::new).filter(|s| s.is_absolute() && !key.is_empty()) else { return Sent::Refused(shape()) };
    // the key goes only to a socket in a folder nobody else can write to, and that is this user's own
    if !socket.parent().is_some_and(private) {
        return Sent::Refused(defaults::text("auto_rotate.msg_native_socket").to_string());
    }
    let request = json!({"id": op, "authToken": key, "method": method, "params": params});
    let wait = Duration::from_millis(wait_ms);
    let mut stream = match UnixStream::connect(socket) {
        Ok(s) => s,
        Err(e) => return Sent::Refused(scrub(&e.to_string(), key)),
    };
    if let Err(e) = stream.set_write_timeout(Some(wait)).and_then(|()| stream.set_read_timeout(Some(wait))) {
        return Sent::Refused(scrub(&e.to_string(), key));
    }
    if let Err(e) = stream.write_all(format!("{request}\n").as_bytes()) {
        return Sent::Doubt(scrub(&e.to_string(), key));
    }
    match answer(stream, op, runtime, Instant::now() + wait, settle) {
        Some(Ok(done)) => Sent::Done(done),
        Some(Err(why)) => Sent::Refused(scrub(&why, key)),
        None => Sent::Doubt(defaults::text("auto_rotate.msg_native_silent").to_string()),
    }
}

/// The code and message of an error or refusal of Orca's.
fn said(v: Option<&Value>) -> String {
    let f = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_str).unwrap_or_default();
    format!("{} {}", f("code"), f("message")).trim().to_string()
}

/// [`Settle`] of a clear: completed without an error.
fn completed(result: &Value) -> Option<Result<(), String>> {
    let done = result.pointer("/value/state").and_then(Value::as_str) == Some(cfg("done_state"));
    let error = result.pointer("/value/error").filter(|e| !e.is_null());
    match (done, error) {
        (true, None) => Some(Ok(())),
        (true, Some(e)) => Some(Err(e.as_str().map_or_else(|| said(Some(e)), str::to_string))),
        _ => None,
    }
}

/// Read Orca's answer to request `op`: what `settle` makes of an accepted one, refused (why), or `None` when nothing settles it. Keepalive
/// lines are passed over.
fn answer<T>(stream: UnixStream, op: &str, runtime: &str, until: Instant, settle: &Settle<'_, T>) -> Option<Result<T, String>> {
    let mut lines = BufReader::new(stream).lines();
    while Instant::now() < until {
        let line = lines.next()?.ok()?;
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).ok()?;
        if v.get(cfg("keepalive_field")).is_some() {
            continue;
        }
        let other = v.pointer("/_meta/runtimeId").and_then(Value::as_str).is_some_and(|r| r != runtime);
        if v.get("id").and_then(Value::as_str) != Some(op) || other {
            return None;
        }
        if v.get("ok").and_then(Value::as_bool) == Some(false) {
            return Some(Err(said(v.get("error"))));
        }
        let result = v.get("result")?;
        return match result.get("ok").and_then(Value::as_bool)? {
            false => Some(Err(said(result.get("refusal")))),
            true => settle(result),
        };
    }
    None
}
