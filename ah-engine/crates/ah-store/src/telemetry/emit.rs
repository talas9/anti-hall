//! Getting a telemetry event from anywhere in the engine to the recorder (coverage telemetry).
//!
//! Inside the daemon the events go straight to the recorder through the sink the daemon installs ([`install`]). A process
//! that is not the daemon (the hook dispatcher, a one-shot command, `jev ask`) has no recorder, so it appends its events
//! to the inbox file in the state directory ([`inbox_path`]) and the daemon reads and empties that file on every flush
//! ([`ingest_from`]). The hook path therefore pays one small append per hook call ([`queue`] collects a call's events and
//! [`flush`] writes them together), never a socket round trip. Appending is best effort and fail-open: telemetry must never
//! change what a hook answers.
//!
//! An event holds identifiers and numbers only (see [`super::event`]); the builders here take names, never text, and
//! sanitise every name that comes from outside. Field names and their types are declared in `telemetry.fields`.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

use super::event::{Event, Extras, Fields, Jev, Kind, Outcome, Token};
use crate::{defaults, paths};
use std::cell::{Cell, RefCell};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

type Sink = Box<dyn Fn(Event) + Send + Sync>;

/// Where events go inside the daemon; unset in every other process.
static SINK: OnceLock<Sink> = OnceLock::new();

thread_local! {
    /// The events of the current call, written together by [`flush`].
    static BATCH: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    /// Items the running command reports as changed ([`add_items`]).
    static ITEMS: Cell<u64> = const { Cell::new(0) };
}

static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Make this process write no telemetry at all (a read-only command such as `doctor --check`): its events are dropped, and the
/// inbox and the state directory are never created on its behalf.
pub fn set_read_only() {
    READ_ONLY.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Whether the CLI marked this process as read-only, including incidental script-library resolution.
pub fn is_read_only() -> bool {
    READ_ONLY.load(std::sync::atomic::Ordering::SeqCst)
}

/// Whether this process is the daemon (its recorder sink is installed): counters kept here stay in memory instead of the shared journal.
pub fn in_daemon() -> bool {
    SINK.get().is_some()
}

/// Send this process's events to `sink` instead of the inbox. Called once by the daemon; a second call changes nothing.
pub fn install(sink: Sink) {
    crate::discard::harmless(SINK.set(sink).map_err(|_| ())); // keep: already installed by an earlier start in this process
}

/// The inbox file.
pub fn inbox_path() -> PathBuf {
    paths::dir().join(defaults::text("files.telemetry_inbox"))
}

/// Record `ev` now: to the daemon's recorder when this is the daemon, else appended to the inbox.
pub fn event(ev: Event) {
    if crate::testkit::isolated() && SINK.get().is_none() {
        // a unit test must not write the real state directory: its events wait in the thread's batch for `take_queued`
        BATCH.with(|b| b.borrow_mut().push(ev));
        return;
    }
    match SINK.get() {
        Some(sink) => sink(ev),
        None => append_to(&inbox_path(), &[ev]),
    }
}

/// Collect `ev` for [`flush`] (in the daemon it is recorded at once). Cheap: no I/O.
pub fn queue(ev: Event) {
    match SINK.get() {
        Some(sink) => sink(ev),
        None => BATCH.with(|b| b.borrow_mut().push(ev)),
    }
}

/// The events collected on this thread and not yet written, emptied (for tests of the code that records them).
pub fn take_queued() -> Vec<Event> {
    BATCH.with(|b| std::mem::take(&mut *b.borrow_mut()))
}

/// Write the events collected by [`queue`] on this thread, in one append.
pub fn flush() {
    if crate::testkit::isolated() {
        BATCH.with(|b| b.borrow_mut().clear()); // a test must not write the real state directory
        return;
    }
    let evs = BATCH.with(|b| std::mem::take(&mut *b.borrow_mut()));
    if !evs.is_empty() {
        append_to(&inbox_path(), &evs);
    }
}

/// Append `evs` to the inbox at `path`. Best effort: a full inbox, a missing directory that cannot be made or an I/O error
/// loses the events and nothing else.
pub fn append_to(path: &Path, evs: &[Event]) {
    if evs.is_empty() || READ_ONLY.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let mut bytes = Vec::new();
    for e in evs {
        bytes.extend_from_slice(e.to_json().to_string().as_bytes());
        bytes.push(b'\n');
    }
    crate::discard::logged("tel_inbox_append", write_locked(path, &bytes));
}

fn flock(f: &std::fs::File) -> std::io::Result<()> {
    // SAFETY: `f` is an open file owned by the caller, so its descriptor is valid; `flock` takes only the descriptor and a flag.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn write_locked(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let open = || std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(path);
    let mut f = match open() {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(d) = path.parent() {
                crate::limits::ensure_private_dir(d).map_err(|e| std::io::Error::other(e.to_string()))?;
            }
            open()?
        }
        Err(e) => return Err(e),
    };
    flock(&f)?;
    if f.metadata()?.len() + bytes.len() as u64 > defaults::num("telemetry.inbox_max_bytes") {
        return Ok(()); // full: the daemon is not reading; drop rather than grow without bound
    }
    f.write_all(bytes)
}

/// What [`ingest_from`] read.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Ingested {
    /// Events handed on.
    pub events: u64,
    /// Lines the strict reader refused (not an event, an unknown field, text where an identifier belongs).
    pub bad: u64,
}

/// Read every event from the inbox at `path`, empty the file, and hand each event to `take`. Appenders wait on the file
/// lock while it is read, so nothing appended meanwhile is lost. An absent inbox is nothing to read.
pub fn ingest_from(path: &Path, mut take: impl FnMut(Event)) -> Ingested {
    let mut out = Ingested::default();
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).open(path) else { return out };
    if crate::discard::logged_ok("tel_inbox_lock", flock(&f)).is_none() {
        return out;
    }
    let mut text = String::new();
    let read = f.read_to_string(&mut text);
    if crate::discard::logged_ok("tel_inbox_read", read).is_none() {
        return out; // unreadable (not UTF-8): keep the file for a look rather than empty it
    }
    if f.seek(SeekFrom::Start(0)).is_ok() {
        crate::discard::logged("tel_inbox_clear", f.set_len(0));
    }
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<serde_json::Value>(line).ok().and_then(|v| Event::from_json(&v).ok()) {
            Some(ev) => {
                out.events += 1;
                take(ev);
            }
            None => out.bad += 1,
        }
    }
    out
}

// ---- counts of a scheduled child ---------------------------------------------------------------------------------

/// The exit write of a scheduled subprocess action: the counts it bumped ([`crate::metrics::child_counts`] names the file) go to the
/// counts file the daemon made for this run, one `counter` line per series.
///
/// Inert and bounded for every process that is not positively a marked child: it returns at once when the settings are not loaded in this
/// process (it never loads them: the marker's name lives there, so no settings means no marker and nothing to flush), when the process is
/// read-only, or when it has no marker. A panic or error inside is swallowed (this runs after the command's own answer). When it does
/// write it takes no lock and makes no directory, and it touches only a file it has checked ([`open_child_counts`]); nothing is logged.
pub fn write_child_counts() {
    if !defaults::is_loaded() || READ_ONLY.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    crate::discard::harmless(std::panic::catch_unwind(|| {
        let Some(path) = crate::metrics::child_counts() else { return };
        let mut bytes = Vec::new();
        for (name, labels, n) in crate::metrics::take_child() {
            // the values ride in the order the metric registers its labels, as the daemon reads them back positionally
            let registered = defaults::raw(&format!("metric.{name}")).get("labels").map(defaults::V::strings).unwrap_or_default();
            let ordered: Vec<(&str, &str)> =
                registered.iter().filter_map(|l| labels.iter().find(|(k, _)| k == l).map(|(k, v)| (k.as_str(), v.as_str()))).collect();
            if ordered.len() != registered.len() {
                continue;
            }
            bytes.extend_from_slice(counter(&name, &ordered, n).to_json().to_string().as_bytes());
            bytes.push(b'\n');
        }
        if bytes.is_empty() {
            return;
        }
        if let Some(mut f) = open_child_counts(path, bytes.len() as u64) {
            crate::discard::harmless(f.write_all(&bytes)); // keep: exit path, nothing may be logged or waited on
        }
    })); // keep: a panic on the exit path must not change the exit code
}

/// Open the counts file `path` for appending `add` bytes, or None when it is not what the daemon made. The path comes from the
/// environment, so it is not trusted: it must sit directly in this engine's state directory (`files.telemetry_child_counts`, the daemon
/// builds it as `<state dir>/<name>`), and the descriptor, opened without following a symlink, without creating anything and without
/// blocking (a FIFO would otherwise hold the exit), must be a regular file owned by this user that stays within `telemetry.inbox_max_bytes`.
fn open_child_counts(path: &Path, add: u64) -> Option<std::fs::File> {
    use std::os::unix::fs::MetadataExt;
    if path.parent()? != paths::dir() {
        return None;
    }
    let f = std::fs::OpenOptions::new().append(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY).open(path).ok()?;
    let m = f.metadata().ok()?;
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    let me = unsafe { libc::geteuid() };
    (m.file_type().is_file() && m.uid() == me && m.len().saturating_add(add) <= defaults::num("telemetry.inbox_max_bytes")).then_some(f)
}

/// What the daemon found in a child's counts file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ChildCounts {
    /// Series added to the daemon's table.
    pub series: u64,
    /// Lines that were not valid UTF-8 or not a valid `counter` event for a registered metric.
    pub bad: u64,
    /// Lines past `telemetry.inbox_max_bytes`, which were not read.
    pub overflow: u64,
}

/// Prepare the counts file of one run: create it (or empty it) with mode 0600 and no symlink followed. The daemon calls this before the
/// child starts; the child only appends to it.
pub fn prepare_child_counts(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path).map(drop)
}

/// Read the counts file of a run that has ended (at most `telemetry.inbox_max_bytes`), empty it, and add every `counter` line to this
/// process's table ([`crate::metrics::bump_from_event`]). No lock: the writer is gone. An absent file is nothing to read.
///
/// The file is read as bytes and split at newlines, so a line that is not UTF-8 costs only itself. Everything in the file is consumed
/// by the final empty: the writer has exited (or was killed), nothing will append to it, and the next run starts from an empty file, so
/// there is nothing to keep. What lies past the read limit is counted (`overflow`, in lines) rather than lost silently.
pub fn ingest_child_counts(path: &Path) -> ChildCounts {
    let mut out = ChildCounts::default();
    let Ok(mut f) = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) else { return out };
    let mut bytes = Vec::new();
    let read = Read::by_ref(&mut f).take(defaults::num("telemetry.inbox_max_bytes")).read_to_end(&mut bytes);
    let rest = if read.is_ok() { count_lines(&mut f) } else { 0 };
    crate::discard::logged("tel_child_counts_clear", f.set_len(0));
    if crate::discard::logged_ok("tel_child_counts_read", read).is_none() {
        return out;
    }
    out.overflow = rest;
    // a line the limit cut in two is not parsed: its tail is the first of the lines counted as overflow, so it is counted once
    if rest > 0 && bytes.last().is_some_and(|b| *b != b'\n') {
        bytes.truncate(bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1));
    }
    for line in bytes.split(|b| *b == b'\n').filter(|l| !l.iter().all(u8::is_ascii_whitespace)) {
        let ev = std::str::from_utf8(line).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()).and_then(|v| Event::from_json(&v).ok());
        match ev {
            Some(ev) if ev.kind == Kind::Counter && crate::metrics::bump_from_event(ev.h.as_str(), ev.e.as_str(), ev.ib) => out.series += 1,
            _ => out.bad += 1,
        }
    }
    out
}

/// The lines left in `f` from its current position (a final line without a newline counts).
fn count_lines(f: &mut std::fs::File) -> u64 {
    std::io::BufRead::split(std::io::BufReader::new(f), b'\n').map_while(Result::ok).count() as u64
}

// ---- items changed by a command --------------------------------------------------------------------------------

/// Count `n` more items the running command changed (it is reported in the command's `cmd` event).
pub fn add_items(n: u64) {
    ITEMS.with(|i| i.set(i.get().saturating_add(n)));
}

/// The items counted since the last call, and reset.
pub fn take_items() -> u64 {
    ITEMS.with(|i| i.replace(0))
}

// ---- builders ---------------------------------------------------------------------------------------------------

fn now_ms() -> u64 {
    crate::health::now_ms()
}

/// Milliseconds rounded up (the counters keep the microsecond histogram; the event keeps whole milliseconds).
fn ms_of(micros: u64) -> u32 {
    micros.div_ceil(1000).min(u32::MAX as u64) as u32
}

fn base(kind: Kind, h: &str, e: &str, o: Outcome, micros: u64, ib: u64, extras: Extras) -> Event {
    let e = if e.is_empty() { defaults::text("telemetry.no_event_label") } else { e };
    Event { ts_ms: now_ms(), kind, h: Token::sanitize(h), e: Token::sanitize(e), o, ms: ms_of(micros), ib, extras }
}

/// What one Node hook did, for [`node_run`].
pub struct NodeRun<'a> {
    /// The hook's table id.
    pub id: &'a str,
    /// The hook event it ran for.
    pub event: &'a str,
    /// How it ended.
    pub outcome: Outcome,
    /// Wall time from start to the end of the wait.
    pub micros: u64,
    /// Bytes it printed on stdout.
    pub out_bytes: u64,
    /// Bytes it printed on stderr.
    pub err_bytes: u64,
    /// Its exit code, when it exited.
    pub exit: Option<i32>,
    /// How it ended apart from what it printed (`ran`, `timeout`, `spawn`, `died`, `incomplete`).
    pub fate: &'a str,
}

/// The event for one Node hook the dispatcher ran.
pub fn node_run(r: &NodeRun<'_>) -> Event {
    let mut f = Fields::new().tok("fate", r.fate).num("err_bytes", r.err_bytes);
    if let Some(c) = r.exit {
        f = f.num("exit", c.max(0) as u64);
    }
    base(Kind::Node, r.id, r.event, r.outcome, r.micros, r.out_bytes, Extras::Fields(f))
}

/// What one Jev call came to, for [`jev_call`].
pub struct JevCall<'a> {
    /// The integration that asked.
    pub integration: &'a str,
    /// Its mode (`on`, `shadow`, `off`).
    pub mode: &'a str,
    /// What the call changed (`added`, `changed`, `would-change`, `none`, `no-answer`).
    pub verdict: &'a str,
    /// How the call ended.
    pub outcome: Outcome,
    /// Confidence in thousandths, when Jev answered.
    pub conf_pm: Option<u64>,
    /// Latency in milliseconds (0 for a cache hit or no call).
    pub ms: u64,
    /// Cost in micro-dollars.
    pub cost_uc: u64,
    /// Where the answer came from (`jev`, `cache`, `baseline-only`).
    pub backend: &'a str,
    /// The circuit breaker of the vendor asked (`open` or `closed`).
    pub breaker: &'a str,
    /// The failure reason, when there was one.
    pub error: Option<&'a str>,
}

/// The event for one Jev call.
pub fn jev_call(c: &JevCall<'_>) -> Event {
    let mut more = Fields::new().tok("backend", c.backend).tok("breaker", c.breaker);
    if let Some(p) = c.conf_pm {
        more = more.num("conf_pm", p);
    }
    if let Some(e) = c.error {
        more = more.tok("error", e);
    }
    let jev = Jev { integration: Token::sanitize(c.integration), mode: Token::sanitize(c.mode), verdict: Token::sanitize(c.verdict), cost_uc: c.cost_uc, more };
    // a failed call is labelled with its failure kind, so the daily counts split errors by kind (#466)
    let label = c.error.filter(|e| !e.is_empty()).unwrap_or(defaults::text("telemetry.no_event_label"));
    base(Kind::Jev, c.integration, label, c.outcome, c.ms.saturating_mul(1000), 0, Extras::Jev(jev))
}

/// The event for one run of a state-writing engine command.
pub fn command_run(command: &str, sub: &str, exit: i32, micros: u64, items: u64) -> Event {
    let o = if exit == 0 { Outcome::Allow } else { Outcome::Error };
    base(Kind::Cmd, command, sub, o, micros, 0, Extras::Fields(Fields::new().num("items", items).num("exit", exit.max(0) as u64)))
}

/// The event counting one failed check script (`check`, the hook `event`): kind `check`, outcome `error`.
pub fn script_failure(check: &str, event: &str) -> Event {
    base(Kind::Check, check, event, Outcome::Error, 0, 0, Extras::None)
}

/// The event for a hook output too large to inject inline, written to a file instead: `bytes` is the size of the file.
pub fn spill(h: &str, event: &str, bytes: u64) -> Event {
    base(Kind::Spill, h, event, Outcome::Advise, 0, bytes, Extras::Spill(bytes))
}

/// The event counting one use of the Stop channel (GH #540): `counter` is one of `stop_channel.counters`, `check` the check it
/// concerns, `model` and `project` the funnel labels of the session.
pub fn stop_channel(counter: &str, check: &str, model: &str, project: &str) -> Event {
    base(Kind::StopChan, counter, check, Outcome::Advise, 0, 0, Extras::Fields(Fields::new().tok("model", model).tok("project", project)))
}

/// The event for `by` counts of the metric `name` bumped in a process that is not the daemon (the hook dispatcher): the label values
/// ride in `e`, in the order the metric registers its labels, joined by `/` (a `/` inside a value becomes `_`). The daemon adds them to
/// its own registry when it reads the inbox ([`crate::metrics::add_from_event`]).
pub fn counter(name: &str, labels: &[(&str, &str)], by: u64) -> Event {
    let values: Vec<String> = labels.iter().map(|(_, v)| v.replace('/', "_")).collect();
    base(Kind::Counter, name, &values.join("/"), Outcome::Advise, 0, by, Extras::None)
}

/// The event for a dispatcher path that would have handed the event to the Node hooks and answered without them
/// (`path` is `budget`, `infra` or `panic`; `outcome` is Skip for an advisory event, Block or Allow for a guard event).
pub fn no_node_path(path: &str, event: &str, outcome: Outcome) -> Event {
    base(Kind::Hook, &format!("dispatcher-{path}"), event, outcome, 0, 0, Extras::None)
}

/// One step of the nudge escalation ladder (GH #516): hook `nudges.telemetry_prefix` + `kind`, event the step word (fired,
/// repeated, escalated, blocked, acted, ignored); a step that blocked has outcome block, every other one advise.
pub fn nudge_step(kind: &str, step: &str, blocked: bool) -> Event {
    let o = if blocked { Outcome::Block } else { Outcome::Advise };
    base(Kind::Check, &format!("{}{kind}", defaults::text("nudges.telemetry_prefix")), step, o, 0, 0, Extras::None)
}

/// The event for a daemon health snapshot: `readings` are the numbers the `daemon` schema lists.
pub fn daemon_snapshot(degraded: bool, readings: &[(&str, u64)]) -> Event {
    let mut f = Fields::new().num("degraded", u64::from(degraded));
    for (k, v) in readings {
        f = f.num(k, *v);
    }
    let o = if degraded { Outcome::Advise } else { Outcome::Allow };
    base(Kind::Daemon, defaults::text("telemetry.daemon_label"), defaults::text("telemetry.daemon_event_label"), o, 0, 0, Extras::Fields(f))
}

/// One model call, for [`model`] (see `telemetry.model_api`).
pub struct ModelCall<'a> {
    /// The backend that served it (`jev`, `codex`, `claude`, ...): an identifier.
    pub backend: &'a str,
    /// The model ALIAS (`haiku`, `sonnet`, ...) or, for Jev, the id sent (`jev-1.14.0`): an identifier, never prompt text.
    pub model: &'a str,
    /// What the call was for (`judge`, ...): an identifier.
    pub purpose: &'a str,
    /// `Allow` when it answered, `Error` when it failed, `Timeout` when it ran out of time.
    pub outcome: Outcome,
    /// Wall time of the call.
    pub micros: u64,
    /// Input tokens, when the backend reported them.
    pub tokens_in: Option<u64>,
    /// Output tokens, when the backend reported them.
    pub tokens_out: Option<u64>,
}

/// The event for one model call.
pub fn model_call(c: &ModelCall<'_>) -> Event {
    let mut f = Fields::new().tok("purpose", c.purpose);
    if let Some(t) = c.tokens_in {
        f = f.num("tokens_in", t);
    }
    if let Some(t) = c.tokens_out {
        f = f.num("tokens_out", t);
    }
    base(Kind::Model, c.backend, c.model, c.outcome, c.micros, 0, Extras::Fields(f))
}

/// Record one model call (the API other lanes call; see `telemetry.model_api`). Any process may call it.
pub fn model(c: &ModelCall<'_>) {
    event(model_call(c));
}

/// One agent-tracker record, for [`agent_call`]: `class` is `series`, `signal`, `reminder` or `outcome`, `name` the signal, the
/// channel or the outcome kind. Numbers and identifiers only (the `agent` schema in `telemetry.fields`).
pub struct AgentRec<'a> {
    /// `series`, `signal`, `reminder` or `outcome`.
    pub class: &'a str,
    /// The signal name, the channel or the outcome kind.
    pub name: &'a str,
    /// How it ended: `Advise` for a raised signal or a delivered reminder, `Skip` for one held back, `Allow` otherwise.
    pub outcome: Outcome,
    /// The extra fields, in the order the schema lists them.
    pub fields: Fields,
}

/// The event for one agent-tracker record.
pub fn agent_call(r: AgentRec<'_>) -> Event {
    base(Kind::Agent, r.class, r.name, r.outcome, 0, 0, Extras::Fields(r.fields))
}

/// One acting-feature action (the shared `act` schema: see `telemetry.fields`). Identifiers and numbers only.
pub struct ActRec<'a> {
    /// The feature (`h`), for example `auto-archive`.
    pub feature: &'a str,
    /// The action (`e`), for example `archive`.
    pub action: &'a str,
    /// How it ended: Allow = done, Block = refused or stale, Skip = not applicable, Error, Timeout.
    pub outcome: Outcome,
    /// Latency in milliseconds.
    pub latency_ms: u64,
    /// What it acted on (a workspace id, a PR number, ...).
    pub target: &'a str,
    /// A short digest of the inputs (never text).
    pub inputs: &'a str,
    /// Why it was refused or failed; empty when it ran.
    pub reason: &'a str,
    /// The id a mistake signal refers back to (normally the idempotency key).
    pub action_id: &'a str,
}

fn act_fields(r: &ActRec<'_>) -> Fields {
    let mut f = Fields::new().tok("target", r.target).tok("action_id", r.action_id);
    if !r.inputs.is_empty() {
        f = f.tok("inputs", r.inputs);
    }
    if !r.reason.is_empty() {
        f = f.tok("reason", r.reason);
    }
    f
}

/// The event for one action.
pub fn act_call(r: &ActRec<'_>) -> Event {
    base(Kind::Act, r.feature, r.action, r.outcome, r.latency_ms.saturating_mul(1000), 0, Extras::Fields(act_fields(r)))
}

/// The event for a mistake signal about an earlier action (`r.action_id`); the outcome is always Advise.
pub fn mistake_call(r: &ActRec<'_>) -> Event {
    base(Kind::Mistake, r.feature, r.action, Outcome::Advise, 0, 0, Extras::Fields(act_fields(r)))
}

/// Record one action now (any process).
pub fn act(r: &ActRec<'_>) {
    event(act_call(r));
}

/// Record a mistake signal now (any process).
pub fn mistake(r: &ActRec<'_>) {
    event(mistake_call(r));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_reads_a_counts_file_adds_the_counters_counts_the_bad_lines_and_empties_it() {
        let p = scratch("childcounts").with_file_name("counts.jsonl");
        prepare_child_counts(&p).unwrap();
        let good = counter("delivery_funnel", &[("check", "c"), ("model", "m"), ("project", "p"), ("stage", "sent")], 3).to_json().to_string();
        let plain = counter("tel_child_counts", &[("result", "bad")], 2).to_json().to_string();
        let unregistered = counter("no_such_metric_416", &[], 1).to_json().to_string();
        let not_counter = nudge_step("k", "fired", false).to_json().to_string();
        std::fs::write(&p, format!("{good}\n{plain}\n{unregistered}\n{not_counter}\n{{\"k\":\"coun\n\n")).unwrap();
        let got = ingest_child_counts(&p);
        assert_eq!(got, ChildCounts { series: 2, bad: 3, overflow: 0 });
        // the values are stored in the metric's registered label order
        assert_eq!(crate::metrics::bumped_on_this_thread("delivery_funnel", &[("check", "c"), ("model", "m"), ("project", "p"), ("stage", "sent")]), 3);
        assert_eq!(crate::metrics::bumped_on_this_thread("tel_child_counts", &[("result", "bad")]), 2);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0, "the file is emptied, not deleted");
        assert_eq!(ingest_child_counts(&p), ChildCounts::default());
        assert_eq!(ingest_child_counts(&p.with_file_name("absent.jsonl")), ChildCounts::default(), "an absent file is nothing to read");
    }

    #[test]
    fn a_line_that_is_not_utf8_costs_only_itself_and_the_valid_records_around_it_are_kept() {
        let p = scratch("childcounts_utf8").with_file_name("counts-utf8.jsonl");
        prepare_child_counts(&p).unwrap();
        let line = |n: u64| counter("tel_child_counts", &[("result", "series")], n).to_json().to_string();
        let mut bytes = format!("{}\n", line(5)).into_bytes();
        bytes.extend_from_slice(b"{\"k\":\"\xff\xfe\"}\n");
        bytes.extend_from_slice(format!("{}\n", line(7)).as_bytes());
        std::fs::write(&p, bytes).unwrap();
        assert_eq!(ingest_child_counts(&p), ChildCounts { series: 2, bad: 1, overflow: 0 });
        assert_eq!(crate::metrics::bumped_on_this_thread("tel_child_counts", &[("result", "series")]), 12);
    }

    #[test]
    fn lines_past_the_read_limit_are_counted_not_lost_silently() {
        let p = scratch("childcounts_overflow").with_file_name("counts-overflow.jsonl");
        prepare_child_counts(&p).unwrap();
        let cap = defaults::num("telemetry.inbox_max_bytes") as usize;
        let line = format!("{}\n", counter("tel_child_counts", &[("result", "series")], 1).to_json());
        let total = cap / line.len() + 40;
        std::fs::write(&p, line.repeat(total)).unwrap();
        let got = ingest_child_counts(&p);
        // every whole line before the limit is a series; the line the limit cuts and everything after it is overflow
        assert_eq!(got.series + got.bad + got.overflow, total as u64, "{got:?}");
        assert!(got.overflow >= 39 && got.series > 0, "{got:?}");
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
    }

    /// A counts file as the daemon would make it, in the state directory the exit write is bound to.
    fn state_file(tag: &str) -> PathBuf {
        let p = paths::dir().join(format!("counts-{tag}-{}.jsonl", std::process::id()));
        std::fs::create_dir_all(paths::dir()).unwrap();
        crate::discard::harmless(std::fs::remove_file(&p));
        p
    }

    #[test]
    fn the_exit_write_opens_only_a_regular_file_the_daemon_made_in_the_state_dir() {
        let p = state_file("ok");
        prepare_child_counts(&p).unwrap();
        assert!(open_child_counts(&p, 10).is_some());
        // a file elsewhere than the state dir is refused, the way a path a parent made up would be
        let other = crate::testtmp::path(format!("ah-416-elsewhere-{}.jsonl", std::process::id()));
        std::fs::write(&other, "").unwrap();
        assert!(open_child_counts(&other, 10).is_none(), "outside the state dir");
        crate::discard::harmless(std::fs::remove_file(&other));
        // a dotdot path that resolves into the state dir is not the state dir either
        let dotdot = paths::dir().join("..").join(paths::dir().file_name().unwrap()).join(p.file_name().unwrap());
        assert!(open_child_counts(&dotdot, 10).is_none(), "{dotdot:?}");
        // absent: nothing is created
        let absent = state_file("absent");
        assert!(open_child_counts(&absent, 10).is_none() && !absent.exists());
        crate::discard::harmless(std::fs::remove_file(&p));
    }

    #[test]
    fn the_exit_write_refuses_a_symlink_a_directory_and_a_fifo_without_waiting() {
        let target = state_file("target");
        prepare_child_counts(&target).unwrap();
        let link = state_file("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_child_counts(&link, 10).is_none(), "a symlink is not followed");
        let dir = state_file("dir");
        std::fs::create_dir(&dir).unwrap();
        assert!(open_child_counts(&dir, 10).is_none(), "a directory");
        // a FIFO with a reader attached: a blocking open would succeed or hang; the checked open must refuse it at once
        let fifo = state_file("fifo");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: `c` is a NUL-terminated path that lives through the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let reader = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&fifo).unwrap();
        let t = std::time::Instant::now();
        assert!(open_child_counts(&fifo, 10).is_none(), "a FIFO is not a regular file");
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        drop(reader);
        // and with no reader at all, a write open of a FIFO must not block either
        let t = std::time::Instant::now();
        assert!(open_child_counts(&fifo, 10).is_none());
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        for f in [&target, &link, &fifo] {
            crate::discard::harmless(std::fs::remove_file(f));
        }
        crate::discard::harmless(std::fs::remove_dir(&dir));
    }

    #[test]
    fn the_exit_write_refuses_a_file_already_at_the_size_cap() {
        let p = state_file("big");
        prepare_child_counts(&p).unwrap();
        let cap = defaults::num("telemetry.inbox_max_bytes");
        std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(cap - 5).unwrap();
        assert!(open_child_counts(&p, 5).is_some(), "exactly at the cap is allowed");
        assert!(open_child_counts(&p, 6).is_none(), "one byte over the cap");
        crate::discard::harmless(std::fs::remove_file(&p));
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = crate::testtmp::path(format!("ah-tel-emit-{tag}-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(defaults::text("files.telemetry_inbox"))
    }

    fn node(id: &str, o: Outcome) -> Event {
        node_run(&NodeRun { id, event: "PreToolUse", outcome: o, micros: 4200, out_bytes: 17, err_bytes: 3, exit: Some(2), fate: "ran" })
    }

    #[test]
    fn events_appended_by_another_process_are_read_back_whole_and_the_inbox_is_emptied() {
        let p = scratch("roundtrip");
        let evs = [
            node("git-guard", Outcome::Block),
            command_run("migrate", "-", 0, 1500, 3),
            model_call(&ModelCall {
                backend: "codex",
                model: "sonnet",
                purpose: "judge",
                outcome: Outcome::Allow,
                micros: 900_000,
                tokens_in: Some(120),
                tokens_out: None,
            }),
        ];
        append_to(&p, &evs);
        append_to(&p, &evs[..1]);
        let mut got = Vec::new();
        let r = ingest_from(&p, |e| got.push(e));
        assert_eq!(r, Ingested { events: 4, bad: 0 });
        assert_eq!(got[0], evs[0]);
        assert_eq!(got[1], evs[1]);
        assert_eq!(got[2], evs[2]);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0, "emptied");
        assert_eq!(ingest_from(&p, |_| panic!("nothing left")), Ingested::default());
        assert_eq!(ingest_from(&p.with_file_name("absent"), |_| panic!("no file")), Ingested::default());
    }

    #[test]
    fn a_line_with_text_in_it_is_refused_and_counted_not_stored() {
        let p = scratch("bad");
        std::fs::write(
            &p,
            "{\"ts\":1,\"k\":\"node\",\"h\":\"x\",\"e\":\"Stop\",\"o\":\"allow\",\"ms\":1,\"ib\":0,\"prompt\":\"fix the login bug\"}\nnot json\n{\"ts\":1,\"k\":\"node\",\"h\":\"x\",\"e\":\"Stop\",\"o\":\"allow\",\"ms\":1,\"ib\":0,\"fate\":\"ran it all\"}\n",
        )
        .unwrap();
        assert_eq!(ingest_from(&p, |_| panic!("none is valid")), Ingested { events: 0, bad: 3 });
    }

    #[test]
    fn the_inbox_stops_growing_at_its_cap() {
        let p = scratch("cap");
        let one = node("a", Outcome::Allow);
        let line = one.to_json().to_string().len() as u64 + 1;
        let cap = defaults::num("telemetry.inbox_max_bytes");
        for _ in 0..(cap / line + 50) {
            append_to(&p, std::slice::from_ref(&one));
        }
        assert!(std::fs::metadata(&p).unwrap().len() <= cap);
    }

    #[test]
    fn names_from_outside_are_sanitised_and_never_keep_prose() {
        let e = node("fix the login bug; rm -rf /", Outcome::Allow);
        assert_eq!(e.h.as_str(), "fix_the_login_bug__rm_-rf_/");
        let j = jev_call(&JevCall {
            integration: "speculation",
            mode: "on",
            verdict: "none",
            outcome: Outcome::Error,
            conf_pm: None,
            ms: 12,
            cost_uc: 0,
            backend: "baseline-only",
            breaker: "closed",
            error: Some("http 500 secret-key=abc"),
        });
        let json = j.to_json().to_string();
        assert!(!json.contains(' '), "{json}");
        assert_eq!(Event::from_json(&j.to_json()).unwrap(), j);
    }

    /// #466: a failed Jev call carries its failure kind in the event label, so the daily counts (`tel_counts`, keyed by
    /// k/h/e/o) split errors by kind (`no-key`, `timeout`, `http-529`, ...) instead of one `error` bucket; an answered call keeps
    /// the shared no-event label.
    #[test]
    fn a_failed_jev_call_is_labelled_with_its_failure_kind() {
        let call = |error| {
            jev_call(&JevCall {
                integration: "modelRouting",
                mode: "on",
                verdict: "no-answer",
                outcome: Outcome::Error,
                conf_pm: None,
                ms: 0,
                cost_uc: 0,
                backend: "baseline-only",
                breaker: "closed",
                error,
            })
        };
        assert_eq!(call(Some("no-key")).e.as_str(), "no-key");
        assert_eq!(call(Some("http-529")).e.as_str(), "http-529");
        assert_eq!(call(None).e.as_str(), defaults::text("telemetry.no_event_label"));
    }

    #[test]
    fn items_count_up_and_reset() {
        take_items();
        add_items(2);
        add_items(3);
        assert_eq!(take_items(), 5);
        assert_eq!(take_items(), 0);
    }
}
