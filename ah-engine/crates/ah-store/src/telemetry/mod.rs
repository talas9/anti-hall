//! What the daemon observes about itself: metrics (D51), impact events (D52) and telemetry (D78, D77), behind one handle.
//!
//! The hook path calls [`Telemetry::observe_check_in`], [`Telemetry::observe_rule`], [`Telemetry::observe_hook`] and
//! [`Telemetry::record_hook`]; the `metrics`, `impact`, `telemetry` and `status` commands read the same handle. Every
//! lock is held only for the update itself and never across I/O (D9).
//!
//! Telemetry is a thin layer over the metrics registry and the Store, in the submodules:
//!
//! * [`event`]: the event schema (fixed short fields, typed extras, no free text);
//! * [`recorder`]: the lock-free hot path (sharded counters and a ring of rich events), mirrored into the registry;
//! * [`persist`]: flushes to hot.db through the Store's writer, and the reads the reports use;
//! * [`rollup`]: daily rollups into archive.db;
//! * [`route`]: routing events joined to spawn results, and the NET savings estimate (D77);
//! * [`report`]: the `telemetry` and `impact` report bodies.
pub mod cli;
pub mod cohort;
pub mod emit;
pub mod event;
pub mod persist;
pub mod recorder;
pub mod report;
pub mod rollup;
pub mod route;
pub mod spawn_result;

use crate::defaults;
use crate::metrics::Metrics;
use crate::storage::{ImpactEvent, ImpactFilter, MemStore, Store};
use event::{Event, Extras, Kind, Outcome};
use persist::{Flushed, TelDb};
use recorder::Recorder;
use serde_json::{Value, json};
use std::sync::Mutex;

/// Metrics plus the impact ledger.
pub struct Telemetry {
    metrics: Mutex<Metrics>,
    store: Box<dyn Store>,
    /// The lock-free recorder (D78).
    rec: Recorder,
    /// Telemetry's database view, when the store has a database.
    tel: Option<TelDb>,
    /// When the last snapshot was kept (ms since the epoch; 0: none yet).
    snapshot_ms: std::sync::atomic::AtomicU64,
    /// The inbox other processes append events to, when this handle reads one (the daemon sets it).
    inbox: Mutex<Option<std::path::PathBuf>>,
    /// Inbox lines the strict reader refused since start.
    inbox_bad: std::sync::atomic::AtomicU64,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a request recorded while it was being served, held until its reply is written (review finding 4: a reply the
/// client never read must not count as a decision the user saw).
enum Staged {
    Record(Kind, String, String, Outcome, u64, u64),
    Event(Event),
    Impact(ImpactEvent),
    Block(crate::storage::BlockRow),
}

thread_local! {
    /// `Some` while a daemon worker stages what its request records.
    static STAGE: std::cell::RefCell<Option<Vec<Staged>>> = const { std::cell::RefCell::new(None) };
}

/// Hold what this thread records from now on until [`Telemetry::stage_commit`] or [`stage_discard`].
pub fn stage_begin() {
    STAGE.with(|s| *s.borrow_mut() = Some(Vec::new()));
}

/// Drop what this thread staged: its request's reply could not be written.
pub fn stage_discard() {
    STAGE.with(|s| *s.borrow_mut() = None);
}

/// Stage `item` when staging is on for this thread; otherwise hand it back to be recorded now.
fn staged(item: Staged) -> Option<Staged> {
    STAGE.with(|s| match s.borrow_mut().as_mut() {
        Some(v) => {
            v.push(item);
            None
        }
        None => Some(item),
    })
}

/// Hashed project key for impact events: the path is never stored, only a short stable hash of it.
pub fn project_hash(project_key: &str) -> String {
    let h = format!("{:016x}", crate::health::fnv(project_key));
    h[..(defaults::num("telemetry.project_key_len") as usize).min(h.len())].to_string()
}

fn now_ms() -> u64 {
    crate::health::now_ms()
}

/// What a check's answer means to the telemetry, as the answer's own type reports it (the telemetry sits below the checks and cannot
/// name their verdict type; the verdict implements [`Observed`] where it is defined).
pub struct Seen {
    /// The decision name, as used in metric labels and impact reasons.
    pub decision: &'static str,
    /// The outcome the record counts.
    pub outcome: Outcome,
    /// The bytes the answer injected.
    pub injected: u64,
    /// The message of a block (a block, an exit-2 answer, or an exit-0 answer whose JSON blocks), `None` for anything else.
    pub block_text: Option<String>,
    /// The impact the answer leaves in the ledger.
    pub impact: Impact,
}

/// The impact ledger entry an answer leaves.
pub enum Impact {
    /// None.
    None,
    /// An impact of this kind (the check's block or advisory).
    Kind(&'static str),
    /// A deferral: the node hook runs instead, so the ledger records a fallback with the reason the budget kept.
    Fallback,
}

/// An answer a check gave, seen by the telemetry (implemented by the verdict type of the checks).
pub trait Observed {
    /// The decision name, as used in metric labels and impact reasons.
    fn decision(&self) -> &'static str;
    /// Everything the telemetry records about this answer.
    fn seen(&self) -> Seen;
}

/// What a matching rule's action means to the telemetry (implemented by the rules' action type).
pub trait RuleAction {
    /// Whether the action blocks the call.
    fn is_deny(&self) -> bool;
    /// The action's label and the impact kind it counts under.
    fn labels(&self) -> (&'static str, &'static str);
}

/// The decision name of a verdict, as used in metric labels and impact reasons.
pub fn decision_name(v: &dyn Observed) -> &'static str {
    v.decision()
}

/// Upward slot: add the jev lanes' counters to a metrics snapshot (filled by `init()`).
static TELEMETRY_DRAIN_STATS: std::sync::OnceLock<fn(&mut Metrics)> = std::sync::OnceLock::new();
/// Upward slot: the agents' cost report, for the `summary` body (filled by `init()`).
static TELEMETRY_AGENT_COST: std::sync::OnceLock<fn() -> Value> = std::sync::OnceLock::new();

/// Fill [`TELEMETRY_DRAIN_STATS`] and [`TELEMETRY_AGENT_COST`] (called by `init()`; the first call wins).
pub fn install_upward(drain_stats: fn(&mut Metrics), agent_cost: fn() -> Value) {
    crate::discard::harmless(TELEMETRY_DRAIN_STATS.set(drain_stats).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("TELEMETRY_DRAIN_STATS");
    crate::discard::harmless(TELEMETRY_AGENT_COST.set(agent_cost).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("TELEMETRY_AGENT_COST");
}

fn drain_stats(m: &mut Metrics) {
    match TELEMETRY_DRAIN_STATS.get() {
        Some(f) => f(m),
        None => {
            crate::registry::missing_slot("TELEMETRY_DRAIN_STATS");
        }
    }
}

/// The agents' cost report (`null` when the slot is empty).
pub(crate) fn agent_cost() -> Value {
    match TELEMETRY_AGENT_COST.get() {
        Some(f) => f(),
        None => {
            crate::registry::missing_slot("TELEMETRY_AGENT_COST");
            Value::Null
        }
    }
}

/// Whose call a check ran for (the hook payload's session, subagent and tool).
#[derive(Debug, Clone, Default)]
pub struct Who {
    /// The session id.
    pub session: String,
    /// The subagent id (empty for the main thread).
    pub agent: String,
    /// The tool name.
    pub tool: String,
    /// The hook event, when the caller knows it better than the check label does (empty: use the check's own).
    pub event: String,
}

impl Who {
    /// Read the three fields from a hook payload (`hook.session_keys`, `hook.agent_keys`, `hook.tool_keys`).
    pub fn of(p: &Value) -> Who {
        let pick = |list: &str| defaults::list(list).into_iter().find_map(|k| p.get(k).and_then(Value::as_str)).unwrap_or("").to_string();
        Who { session: pick("hook.session_keys"), agent: pick("hook.agent_keys"), tool: pick("hook.tool_keys"), event: String::new() }
    }
}

/// A block's message as the log keeps it: trimmed, at most `cap` characters, cut where it strands no combining mark (a scalar
/// boundary backed off over any combining marks and the base they follow; no grapheme crate is a dependency), and followed by
/// `telemetry.block_truncated_marker` when it was cut.
fn keep_block_text(text: &str, cap: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= cap {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut end = cap;
    while end > 0 && chars.get(end).is_some_and(|c| unicode_normalization::char::is_combining_mark(*c)) {
        end -= 1;
    }
    let mut kept: String = chars.iter().take(end).collect();
    kept.push_str(defaults::text("telemetry.block_truncated_marker"));
    kept
}

/// Whether nothing of what `check` says may be kept: its text is the owner's conversation (`telemetry.block_withheld_checks`).
pub fn text_withheld(check: &str) -> bool {
    defaults::raw_if_shipped("telemetry.block_withheld_checks").is_some_and(|v| v.strings().contains(&check))
}

impl Telemetry {
    fn sink(&self, item: Staged) {
        match staged(item) {
            None => {}
            Some(Staged::Record(k, h, e, o, us, ib)) => self.rec.record(k, &h, &e, o, us, ib),
            Some(Staged::Event(ev)) => self.rec.event(ev),
            Some(Staged::Impact(ev)) => self.store.record_impact(ev),
            Some(Staged::Block(row)) => self.store.record_block(row),
        }
    }

    fn record(&self, kind: Kind, h: &str, e: &str, o: Outcome, micros: u64, ib: u64) {
        if STAGE.with(|s| s.borrow().is_none()) {
            return self.rec.record(kind, h, e, o, micros, ib); // not staging: the lock-free path, no allocation
        }
        self.sink(Staged::Record(kind, h.to_string(), e.to_string(), o, micros, ib));
    }

    /// Record everything this thread staged since [`stage_begin`] (its request's reply was written), and stop staging.
    pub fn stage_commit(&self) {
        let held = STAGE.with(|s| s.borrow_mut().take()).unwrap_or_default();
        for item in held {
            self.sink(item);
        }
    }

    /// A telemetry handle with the in-memory store sized from the defaults.
    pub fn new() -> Telemetry {
        let store = MemStore::new(
            defaults::num("telemetry.max_events") as usize,
            defaults::num("telemetry.max_series") as usize * 4,
            defaults::text("telemetry.overflow_label"),
        );
        Telemetry::with_store(Box::new(store))
    }

    /// A telemetry handle recording impact events in `store` (the daemon passes the SQLite store, D52).
    pub fn with_store(store: Box<dyn Store>) -> Telemetry {
        let tel = store.db().map(TelDb::new);
        Telemetry {
            metrics: Mutex::new(Metrics::default()),
            store,
            rec: Recorder::from_defaults(),
            tel,
            snapshot_ms: std::sync::atomic::AtomicU64::new(0),
            inbox: Mutex::new(None),
            inbox_bad: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Turn recording on or off (`telemetry.enabled`).
    pub fn set_enabled(&self, on: bool) {
        self.rec.set_enabled(on);
    }

    /// Read events other processes append to the inbox at `path` on every flush (the daemon sets this; a handle without an
    /// inbox never touches the state directory).
    pub fn set_inbox(&self, path: std::path::PathBuf) {
        *lk(&self.inbox) = Some(path);
    }

    /// Move the inbox's events into the recorder.
    fn ingest_inbox(&self) {
        let Some(path) = lk(&self.inbox).clone() else { return };
        let r = emit::ingest_from(&path, |ev| {
            if ev.kind == Kind::Spill {
                // #311: spills per event (and the ones that held a pinned context) for `status delivery`
                let pinned = ev.h.as_str() == defaults::text("dispatch.spill_pinned_label");
                lk(&self.metrics).inc("context_spills", &[("event", ev.e.as_str())]);
                if pinned {
                    lk(&self.metrics).inc("context_spill_pinned", &[]);
                }
            }
            if ev.kind == Kind::Counter {
                // a count the hook dispatcher bumped (`metrics::bump_by_shared`): it joins the registry and leaves no event row
                if !crate::metrics::add_from_event(&mut lk(&self.metrics), ev.h.as_str(), ev.e.as_str(), ev.ib) {
                    self.inbox_bad.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                return;
            }
            if ev.kind == Kind::StopChan
                && let Extras::Fields(f) = &ev.extras
            {
                let (model, project) = (f.get_tok("model").unwrap_or(""), f.get_tok("project").unwrap_or(""));
                lk(&self.metrics).inc("stop_channel", &[("counter", ev.h.as_str()), ("check", ev.e.as_str()), ("model", model), ("project", project)]);
            }
            self.rec.event(ev)
        });
        self.inbox_bad.fetch_add(r.bad, std::sync::atomic::Ordering::Relaxed);
    }

    /// The recorder, for callers that record directly (a ported check, the dispatcher, the Jev lane).
    pub fn recorder(&self) -> &Recorder {
        &self.rec
    }

    /// Record one rich event (a routing decision, a spawn result, a Jev call, a spill): counted like an invocation and
    /// kept in the ring for the next flush.
    pub fn event(&self, ev: Event) {
        self.sink(Staged::Event(ev));
    }

    /// Observe launch identities and finished outcomes without guessing models or usage.
    pub fn observe_spawn(&self, event: &str, payload: &Value, now: u64) {
        let launch = spawn_result::event_of(event, payload, now);
        if launch.is_none() && event != defaults::text("telemetry.spawn_stop_event") {
            return;
        }
        let since = now.saturating_sub(defaults::num("telemetry.spawn_link_retention_ms"));
        let mut events = self.tel.as_ref().map(|t| t.impact_events(since)).unwrap_or_default();
        events.extend(self.rec.pending_events());
        if let Some(ev) = launch.and_then(|ev| spawn_result::link_launch(ev, &events)) {
            let complete = spawn_result::launch_completion(payload, &ev, now);
            self.event(complete.unwrap_or(ev));
        }
        if event == defaults::text("telemetry.spawn_stop_event")
            && let Some(ev) = spawn_result::completion(payload, now, &events)
        {
            self.event(ev);
        }
    }

    /// Record a model-routing decision (D77): the event, plus an impact event of kind `route` whose reason is what the
    /// check did, so the ledger counts decisions in both directions.
    pub fn route(&self, ev: Event, project: &str) {
        if let event::Extras::Route(r) = &ev.extras
            && self.rec.enabled()
        {
            self.impact("route", ev.h.as_str(), r.outcome.name(), project);
        }
        self.sink(Staged::Event(ev));
    }

    /// Record one hook request: its event, how it ended, how long it took and how many bytes it injected.
    pub fn record_hook(&self, event: &str, outcome: Outcome, micros: u64, injected: u64) {
        self.record(Kind::Hook, defaults::text("telemetry.hook_label"), event, outcome, micros, injected);
    }

    /// Store what the recorder holds (counters and events since the last flush) in hot.db. Called every
    /// `telemetry.flush_ms` and at shutdown. True when nothing is left unstored; without a database the data stays in
    /// memory (and is lost with the process, as the not-persisted note says).
    pub fn flush(&self) -> bool {
        let _one_at_a_time = self.rec.flush_guard();
        self.ingest_inbox();
        let p = self.rec.drain();
        if p.is_empty() {
            return true;
        }
        let Some(t) = &self.tel else { return false };
        // each delta on the day it was recorded, not the day of this flush (review finding 15)
        match t.flush_days(p.days.iter().copied().zip(p.deltas.iter().cloned()).collect(), p.events.clone()) {
            Flushed::Stored | Flushed::Unknown => {
                self.rec.commit(p);
                true
            }
            Flushed::Failed => false,
        }
    }

    /// The daily rollup (D78): store what the recorder holds, then roll complete days up into archive.db and apply the
    /// retention. Idempotent. The scheduler runs it daily (`telemetry_rollup`, D33); `ah-engine telemetry rollup` runs it by hand.
    pub fn rollup(&self, retention_days: u64) -> Result<Value, String> {
        let Some(t) = &self.tel else { return Err(defaults::text("msg.tel_no_db").to_string()) };
        self.flush();
        t.rollup(now_ms(), retention_days).map_err(|e| e.to_string())
    }

    /// The database view, when there is one.
    pub fn tel_db(&self) -> Option<&TelDb> {
        self.tel.as_ref()
    }

    /// The `telemetry` control verb: `summary` or `events`, with `window=`, `kind=`, `limit=`.
    pub fn telemetry_json(&self, sub: &str, window: &str, kind: &str, limit: usize) -> Value {
        let days = match report::check_window(window) {
            Ok(d) => d,
            Err(e) => return json!({"error": e}),
        };
        let now = now_ms();
        match sub {
            "events" => report::events_json(self.tel.as_ref(), Some(&self.rec), kind, days, limit, now),
            _ => {
                let mut v = report::summary_json(self.tel.as_ref(), Some(&self.rec), days, now);
                v["dropped"]["inbox_refused"] = json!(self.inbox_bad.load(std::sync::atomic::Ordering::Relaxed));
                v["agent_cost"] = agent_cost();
                self.add_check_mem(&mut v);
                v
            }
        }
    }

    /// Per-check heap columns on the `by_hook` rows (`query checks`): the worst peak growth and allocation of one call and the p95 peak,
    /// from the live byte histograms (since the daemon started or the metrics were last restored; not windowed).
    fn add_check_mem(&self, v: &mut Value) {
        let snap = self.with_metrics(|m| m.snapshot(""));
        let find = |name: &str, check: &str| {
            snap["histograms"].as_array().and_then(|a| a.iter().find(|h| h["name"] == name && h["labels"]["check"] == check)).cloned()
        };
        if let Some(rows) = v["by_hook"].as_array_mut() {
            for r in rows {
                let h = r["h"].as_str().unwrap_or_default().to_string();
                if let Some(p) = find("check_mem_peak_bytes", &h) {
                    r["peak_heap_max_bytes"] = p["max_bytes"].clone();
                    r["peak_heap_p95_bytes"] = p["p95_bytes"].clone();
                }
                if let Some(a) = find("check_mem_alloc_bytes", &h) {
                    r["alloc_max_bytes"] = a["max_bytes"].clone();
                }
            }
        }
    }

    /// Count one request of any type.
    pub fn request(&self) {
        lk(&self.metrics).inc("requests", &[]);
    }

    /// Run `f` on the metrics registry.
    pub fn with_metrics<R>(&self, f: impl FnOnce(&mut Metrics) -> R) -> R {
        f(&mut lk(&self.metrics))
    }

    /// Record one impact event.
    pub fn impact(&self, kind: &str, check: &str, reason: &str, project: &str) {
        self.sink(Staged::Impact(ImpactEvent { ts_ms: now_ms(), kind: kind.into(), check: check.into(), reason: reason.into(), project: project.into() }));
    }

    /// A built-in check finished (outside a hook event): see [`Telemetry::observe_check_in`].
    pub fn observe_check(&self, check: &str, rule_id: &str, verdict: &dyn Observed, micros: u64, project: &str) {
        self.observe_check_in(defaults::text("telemetry.no_event_label"), check, rule_id, verdict, micros, project);
    }

    /// A built-in check finished while serving hook event `event`: count the run, time it, record its telemetry (outcome,
    /// latency, bytes injected) and the impact of a block or advisory.
    pub fn observe_check_in(&self, event: &str, check: &str, rule_id: &str, verdict: &dyn Observed, micros: u64, project: &str) {
        self.observe_check_who(event, check, rule_id, verdict, micros, project, &Who::default());
    }

    /// [`Telemetry::observe_check_in`] that also says whose call it was, so a block can be asked about afterwards.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_check_who(&self, event: &str, check: &str, rule_id: &str, verdict: &dyn Observed, micros: u64, project: &str, who: &Who) {
        let Seen { decision, outcome, injected, block_text, impact } = verdict.seen();
        self.record(Kind::Check, check, event, outcome, micros, injected);
        cohort::observe(check, &who.session, outcome);
        {
            let mut m = lk(&self.metrics);
            m.inc("check_calls", &[("check", check)]);
            m.inc("check_decisions", &[("check", check), ("decision", decision)]);
            m.observe("check_latency_us", &[("check", check)], micros);
        }
        if let Some(text) = block_text {
            let cap = defaults::num("telemetry.block_reason_chars") as usize;
            let reason = if text_withheld(check) { defaults::text("telemetry.block_withheld_text").to_string() } else { keep_block_text(&text, cap) };
            self.sink(Staged::Block(crate::storage::BlockRow {
                ts_ms: now_ms(),
                guard: check.into(),
                rule: rule_id.into(),
                event: if who.event.is_empty() { event.into() } else { who.event.clone() },
                session: who.session.clone(),
                agent: who.agent.clone(),
                tool: who.tool.clone(),
                project: project.into(),
                reason,
                repeat: crate::learn::take_repeat(),
            }));
        }
        match impact {
            Impact::Kind(kind) => self.impact(kind, check, rule_id, project),
            Impact::Fallback => {
                let why = crate::budget::take_drop_reason().unwrap_or_else(|| defaults::text("telemetry.no_answer_reason").to_string());
                self.impact("fallback", check, &why, project)
            }
            Impact::None => {}
        }
    }

    /// A regex rule matched (outside a hook event): see [`Telemetry::observe_rule_in`].
    pub fn observe_rule(&self, rule_id: &str, action: impl RuleAction, project: &str) {
        self.observe_rule_in(defaults::text("telemetry.no_event_label"), rule_id, action, project);
    }

    /// A regex rule matched while serving hook event `event`.
    pub fn observe_rule_in(&self, event: &str, rule_id: &str, action: impl RuleAction, project: &str) {
        self.record(Kind::Check, defaults::text("telemetry.rule_label"), event, if action.is_deny() { Outcome::Block } else { Outcome::Advise }, 0, 0);
        let (name, kind) = action.labels();
        lk(&self.metrics).inc("rule_hits", &[("action", name)]);
        self.impact(kind, "", rule_id, project);
    }

    /// A hook request finished: count it by event and time it.
    pub fn observe_hook(&self, event: &str, micros: u64) {
        let mut m = lk(&self.metrics);
        m.inc("hook_calls", &[("event", event)]);
        m.observe("hook_latency_us", &[("event", event)], micros);
    }

    /// The engine could not answer and the client will run the Node hook.
    pub fn fallback(&self, reason: &str, project: &str) {
        self.impact("fallback", "", reason, project);
    }

    /// Keep a snapshot of the counters and histograms in the store (D51); the lock is held only for the export.
    pub fn snapshot_metrics(&self) -> bool {
        let body = {
            let mut m = lk(&self.metrics);
            self.rec.mirror_into(&mut m);
            drain_stats(&mut m);
            crate::metrics::drain_pending(&mut m);
            m.export_persisted()
        };
        let now = now_ms();
        let kept = self.store.save_metrics(now, &body);
        if kept {
            self.snapshot_ms.store(now, std::sync::atomic::Ordering::SeqCst);
        }
        kept
    }

    /// Start from the last snapshot the store kept, so counters and histograms survive a restart.
    pub fn restore_metrics(&self) {
        if let Some((ts, body)) = self.store.load_metrics() {
            lk(&self.metrics).import(&body);
            self.snapshot_ms.store(ts, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// The `metrics` command's body: all series, optionally for one check, with the live gauges refreshed.
    pub fn metrics_json(&self, check: &str, gauges: &[(&str, f64)]) -> Value {
        self.ingest_inbox(); // the counts a hook process queued since the last flush are part of what this reads
        let persisted = self.store.persisted();
        let note = defaults::text(if persisted { "telemetry.metrics_persisted_note" } else { "telemetry.not_persisted_note" });
        let snap = self.snapshot_ms.load(std::sync::atomic::Ordering::SeqCst);
        let mut m = lk(&self.metrics);
        self.rec.mirror_into(&mut m);
        drain_stats(&mut m);
        crate::metrics::drain_pending(&mut m);
        for (n, v) in gauges {
            m.set(n, *v);
        }
        json!({"running": true, "persisted": persisted, "snapshot_ms": snap, "note": note, "metrics": m.snapshot(check)})
    }

    /// The `telemetry funnel` body: the funnel stages and channels per check, split by `by` (a comma list of `delivery.report_dims`),
    /// for the last `window` days (less the metrics snapshot taken at the window start) or, with no window, since the counters began.
    pub fn funnel_json(&self, by: &str, window: &str) -> Value {
        let by = match crate::funnel::parse_by(by) {
            Ok(b) => b,
            Err(e) => return json!({"error": e}),
        };
        let days = if window.trim().is_empty() {
            None
        } else {
            match report::check_window(window) {
                Ok(d) => Some(d),
                Err(e) => return json!({"error": e}),
            }
        };
        let live = {
            let mut m = lk(&self.metrics);
            self.rec.mirror_into(&mut m);
            crate::metrics::drain_pending(&mut m);
            m.export()
        };
        let (baseline, complete) = match days {
            None => (None, true),
            Some(d) => match self.store.rollup_at(defaults::text("delivery.report_rollup"), now_ms().saturating_sub(d * event::DAY_MS)) {
                Some((ts, body, exact)) => (Some((ts, body)), exact),
                None => (None, false),
            },
        };
        let mut v = crate::funnel::report(&live, baseline, complete, &by, days);
        if let Some(o) = v.as_object_mut() {
            o.insert("running".into(), json!(true));
        }
        v
    }

    /// The `metrics --rollup` body: the stored rollups of one resolution since `since_ms`.
    pub fn rollups_json(&self, resolution: &str, since_ms: u64) -> Value {
        let known: Vec<&str> = crate::storage::resolutions().iter().map(|r| r.0).collect();
        json!({"running": true, "resolution": resolution, "resolutions": known, "rollups": self.store.rollups(resolution, since_ms)})
    }

    /// The `impact` command's body for the default window: see [`Telemetry::impact_json_in`].
    pub fn impact_json(&self, filter: &ImpactFilter, recent: usize) -> Value {
        self.impact_json_in(filter, recent, "")
    }

    /// The `impact` command's body, with the NET savings section (D77) for the last `window` (`7d`; empty: the
    /// default). When routing decisions exist, the model-routing saving carries the computed estimate.
    pub fn impact_json_in(&self, filter: &ImpactFilter, recent: usize, window: &str) -> Value {
        let days = match report::check_window(window) {
            Ok(d) => d,
            Err(e) => return json!({"error": e}),
        };
        // one wait for the writer for the whole report (the reads below would each wait on a stalled writer)
        let _one_wait = self.store.db().map(|d| d.read_scope());
        let mut v = crate::impact::summary(&*self.store, filter, recent);
        let net = report::net_json(self.tel.as_ref(), Some(&self.rec), days, now_ms());
        if net["routing"]["decisions"].as_u64().unwrap_or(0) > 0 {
            let r = &mut v["savings"]["model_routing"];
            r["estimated_usd"] = net["routing"]["net_usd"].clone();
            r["status"] = if net["routing"]["net_usd"].is_null() {
                json!(defaults::text("impact.routing_unknown_status"))
            } else {
                json!(defaults::render("msg.tel_net_status", &[("n", &net["routing"]["decisions"]), ("days", &net["window"]["days"])]))
            };
        }
        v["savings"]["avoided_waste"] = report::avoided_waste_json(self.tel.as_ref(), Some(&self.rec), days, now_ms());
        v["net"] = net;
        v
    }

    /// Headline counts for `status`.
    pub fn headline(&self) -> Value {
        let all = self.store.impact_counts(&ImpactFilter::default());
        let total = |kind: &str| all.iter().filter(|c| c.kind == kind).map(|c| c.count).sum::<u64>();
        let m = lk(&self.metrics);
        json!({
            "requests": m.counter_total("requests"),
            "check_runs": m.counter_total("check_calls"),
            "blocks": total("block"),
            "warnings": total("warning"),
            "context_injected": total("context"),
            "advisories": total("advisory"),
            "fallbacks": total("fallback"),
        })
    }
}

impl Default for Telemetry {
    fn default() -> Self {
        Telemetry::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{Duration, Instant};

    /// Stand-in for the checks' verdict (that type lives in a higher crate; the facade's tests cover the real one).
    enum Verdict {
        Allow,
        Block(String),
        Advisory(String),
        Exact(Exact),
    }
    struct Exact {
        code: i32,
        out: String,
        err: String,
    }
    impl Observed for Verdict {
        fn decision(&self) -> &'static str {
            match self {
                Verdict::Allow => "allow",
                Verdict::Block(_) => "block",
                Verdict::Advisory(_) => "advisory",
                Verdict::Exact(x) if x.code == 2 => "block",
                Verdict::Exact(x) if x.code != 0 => "error",
                Verdict::Exact(x) if !x.out.is_empty() => "advisory",
                Verdict::Exact(_) => "allow",
            }
        }
        fn seen(&self) -> Seen {
            let decision = self.decision();
            let (outcome, injected, block_text) = match self {
                Verdict::Allow => (Outcome::Allow, 0, None),
                Verdict::Block(t) => (Outcome::Block, 0, Some(t.clone())),
                Verdict::Advisory(j) => (Outcome::Advise, j.len() as u64, None),
                Verdict::Exact(x) if x.code == 2 => (Outcome::Block, 0, Some(x.err.clone())),
                Verdict::Exact(x) if x.code != 0 => (Outcome::Error, 0, None),
                Verdict::Exact(x) if !x.out.is_empty() => {
                    let v: Value = serde_json::from_str(x.out.trim()).unwrap_or(Value::Null);
                    match (v["decision"].as_str(), v["reason"].as_str()) {
                        (Some("block"), Some(r)) => (Outcome::Block, 0, Some(r.to_string())),
                        _ => (Outcome::Advise, x.out.len() as u64, None),
                    }
                }
                Verdict::Exact(_) => (Outcome::Allow, 0, None),
            };
            let impact = match self {
                Verdict::Block(_) => Impact::Kind("block"),
                Verdict::Advisory(_) => Impact::Kind("advisory"),
                Verdict::Exact(_) if decision == "block" || decision == "advisory" => Impact::Kind(decision),
                _ => Impact::None,
            };
            Seen { decision, outcome, injected, block_text, impact }
        }
    }

    /// Stand-in for the rules' action.
    enum Action {
        Deny,
        Warn,
        Context,
    }
    impl RuleAction for Action {
        fn is_deny(&self) -> bool {
            matches!(self, Action::Deny)
        }
        fn labels(&self) -> (&'static str, &'static str) {
            match self {
                Action::Deny => ("deny", "block"),
                Action::Warn => ("warn", "warning"),
                Action::Context => ("context", "context"),
            }
        }
    }

    #[test]
    fn calls_are_counted_by_the_session_digest_state_and_a_retry_after_a_block_is_scored() {
        // #462: blocks per 100 matching calls with the digest on versus off, and rule.retry_compliant
        let t = Telemetry::new();
        let who = |s: &str| Who { session: s.into(), ..Default::default() };
        let digest = defaults::text("guard_rules.digest_check");
        let calls = |state: &str, outcome: &str| crate::metrics::bumped_on_this_thread("rule_digest_calls", &[("state", state), ("outcome", outcome)]);
        let retry = |result: &str| crate::metrics::bumped_on_this_thread("rule_retry_compliant", &[("check", "git"), ("result", result)]);
        t.observe_check_who("SessionStart", digest, "", &Verdict::Advisory("{}".into()), 1, "p", &who("coh-on"));
        t.observe_check_who("SessionStart", digest, "", &Verdict::Allow, 1, "p", &who("coh-off"));
        t.observe_check_who("PreToolUse", "git", "git", &Verdict::Block("x".into()), 1, "p", &who("coh-on"));
        t.observe_check_who("PreToolUse", "git", "git", &Verdict::Allow, 1, "p", &who("coh-on"));
        t.observe_check_who("PreToolUse", "git", "git", &Verdict::Block("x".into()), 1, "p", &who("coh-off"));
        t.observe_check_who("PreToolUse", "git", "git", &Verdict::Block("x".into()), 1, "p", &who("coh-off"));
        t.observe_check_who("PreToolUse", "git", "git", &Verdict::Allow, 1, "p", &who("coh-unknown"));
        assert_eq!((calls("on", "block"), calls("on", "allow")), (1, 1));
        assert_eq!((calls("off", "block"), calls("off", "allow")), (2, 0));
        assert_eq!((retry("compliant"), retry("repeat")), (1, 1), "coh-on fixed the cause, coh-off was blocked again");
    }

    #[test]
    fn what_a_request_records_counts_only_once_its_reply_is_written() {
        // review finding 4: a reply the client never read was still counted as a block and an impact event
        let t = Telemetry::new();
        stage_begin();
        t.observe_check("git", "git-guard", &Verdict::Block("x".into()), 400, "abc");
        stage_discard();
        assert_eq!(t.impact_json(&ImpactFilter::default(), 10)["total"], 0, "an unwritten reply records nothing");
        assert!(t.recorder().pending_deltas().is_empty());
        stage_begin();
        t.observe_check("git", "git-guard", &Verdict::Block("x".into()), 400, "abc");
        assert_eq!(t.impact_json(&ImpactFilter::default(), 10)["total"], 0, "held until the reply is written");
        t.stage_commit();
        assert_eq!(t.impact_json(&ImpactFilter::default(), 10)["total"], 1);
        assert_eq!(t.recorder().pending_deltas().iter().map(|d| d.n).sum::<u64>(), 1);
    }

    #[test]
    fn a_blocking_check_run_is_counted_timed_and_recorded() {
        let t = Telemetry::new();
        t.observe_check("git", "git-guard", &Verdict::Block("x".into()), 400, "abc");
        t.observe_check("git", "git-guard", &Verdict::Allow, 100, "abc");
        let h = t.headline();
        assert_eq!(h["blocks"], 1);
        assert_eq!(h["check_runs"], 2);
        let imp = t.impact_json(&ImpactFilter::default(), 10);
        assert_eq!(imp["total"], 1);
        assert_eq!(imp["by_kind"]["block"], 1);
        assert_eq!(imp["blocks_by_reason"]["git-guard"], 1);
    }

    #[test]
    fn an_exact_answer_with_a_non_zero_non_block_exit_is_an_error_not_an_allow() {
        let x = |code, out: &str| Verdict::Exact(Exact { code, out: out.into(), err: String::new() });
        assert_eq!(decision_name(&x(1, "")), "error");
        assert_eq!(decision_name(&x(1, "text")), "error");
        assert_eq!(decision_name(&x(2, "")), "block");
        assert_eq!(decision_name(&x(0, "")), "allow");
        assert_eq!(decision_name(&x(0, "{}")), "advisory");
        let t = Telemetry::new();
        t.observe_check("c", "r", &x(1, ""), 10, "abc");
        let h = t.headline();
        assert_eq!((h["blocks"].as_u64(), h["check_runs"].as_u64()), (Some(0), Some(1)));
        assert_eq!(t.impact_json(&ImpactFilter::default(), 10)["total"], 0, "an error is not an impact");
    }

    #[test]
    fn project_keys_are_hashed_and_short() {
        let a = project_hash("/home/someone/secret-project");
        assert_eq!(a.len(), defaults::num("telemetry.project_key_len") as usize);
        assert!(!a.contains("secret"));
        assert_eq!(a, project_hash("/home/someone/secret-project"));
        assert_ne!(a, project_hash("/other"));
    }

    fn durable(tag: &str) -> (crate::db::TempDir, std::sync::Arc<crate::db::Db>, Telemetry) {
        let d = crate::db::TempDir::new(tag);
        let db = crate::db::Db::open(&d.0).unwrap();
        let t = Telemetry::with_store(Box::new(crate::storage::SqliteStore::new(db.clone())));
        (d, db, t)
    }

    /// Keeps hot.db's writer stalled while alive: another connection holds the write lock and a feeder keeps handing the
    /// writer a write that cannot commit. Dropping it releases the lock.
    struct StalledWriter {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        feeder: Option<std::thread::JoinHandle<()>>,
        held: rusqlite::Connection,
    }

    impl StalledWriter {
        fn new(d: &crate::db::TempDir, db: &std::sync::Arc<crate::db::Db>) -> StalledWriter {
            let held = rusqlite::Connection::open(d.0.join("hot.db")).unwrap();
            held.execute_batch("BEGIN IMMEDIATE").unwrap();
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (flag, feed) = (stop.clone(), db.clone());
            let feeder = std::thread::spawn(move || {
                while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                    crate::discard::harmless(feed.submit(crate::db::Op::Metrics { ts_ms: 1, body: "{}".into() })); // keep: a refused write still stalls nothing more
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
            std::thread::sleep(Duration::from_millis(200));
            StalledWriter { stop, feeder: Some(feeder), held }
        }
    }

    impl Drop for StalledWriter {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(f) = self.feeder.take() {
                crate::discard::harmless(f.join()); // keep: the feeder only sleeps and submits
            }
            crate::discard::harmless(self.held.execute_batch("ROLLBACK")); // keep: the lock ends with the connection anyway
        }
    }

    /// One control request waits on a stalled writer once (one ack timeout), not once per read: the daemon's watchdog kills a
    /// worker that makes no progress for `daemon.stuck_ms`, and eight sequential waits outlast it.
    #[test]
    fn a_report_waits_for_the_writer_once() {
        use std::sync::atomic::Ordering::SeqCst;
        let (d, db, t) = durable("tel-one-barrier");
        t.record_hook("Stop", Outcome::Allow, 80, 0);
        let _stalled = StalledWriter::new(&d, &db);
        let ack = defaults::millis("storage.ack_timeout_ms");
        let slack = Duration::from_millis(1500);
        let run = |name: &str, f: &dyn Fn()| {
            let before = db.mem.barriers.load(SeqCst);
            let t0 = Instant::now();
            f();
            let (took, n) = (t0.elapsed(), db.mem.barriers.load(SeqCst) - before);
            assert_eq!(n, 1, "{name} sent {n} write barriers");
            assert!(took < ack + slack, "{name} waited {took:?} on a stalled writer (ack timeout {ack:?})");
        };
        run("telemetry summary", &|| drop(t.telemetry_json("summary", "1d", "", 10)));
        run("telemetry events", &|| drop(t.telemetry_json("events", "1d", "", 10)));
        run("impact", &|| drop(t.impact_json_in(&ImpactFilter::default(), 5, "1d")));
    }

    #[test]
    fn a_flush_survives_a_restart_and_the_loss_window_is_what_was_not_flushed() {
        let (d, db, t) = durable("tel-restart");
        t.record_hook("Stop", Outcome::Allow, 80, 0);
        t.record_hook("Stop", Outcome::Advise, 120, 300);
        assert!(t.flush());
        t.record_hook("Stop", Outcome::Allow, 80, 0); // recorded after the last flush: the crash window
        db.close();
        drop(t); // the process "dies" here without a final flush, like kill -9
        let db2 = crate::db::Db::open(&d.0).unwrap();
        let t2 = Telemetry::with_store(Box::new(crate::storage::SqliteStore::new(db2)));
        let s = t2.telemetry_json("summary", "1d", "", 10);
        assert_eq!(s["invocations"], 2, "everything up to the last flush is there, and the unflushed one is not: {s}");
        assert_eq!(s["injected_bytes"], 0, "hook totals do not duplicate the check injection ledger");
        assert_eq!(s["by_outcome"]["advise"], 1);
        // a clean shutdown flushes first, so nothing is lost
        t2.record_hook("Stop", Outcome::Allow, 10, 0);
        assert!(t2.flush());
        assert_eq!(t2.telemetry_json("summary", "1d", "", 10)["invocations"], 3);
        assert!(t2.flush(), "flushing with nothing new is a no-op");
        assert_eq!(t2.telemetry_json("summary", "1d", "", 10)["invocations"], 3, "and does not count anything twice");
    }

    #[test]
    fn without_a_database_telemetry_stays_in_memory_and_says_so() {
        let t = Telemetry::new();
        t.record_hook("Stop", Outcome::Allow, 80, 0);
        assert!(!t.flush(), "nothing could be stored");
        let s = t.telemetry_json("summary", "1d", "", 10);
        assert_eq!((s["invocations"].as_u64(), s["persisted"].as_bool()), (Some(1), Some(false)), "the live report still sees it");
    }

    #[test]
    fn routing_events_flow_to_the_ledger_the_flush_and_the_net_report() {
        use event::{Extras, Route, RouteOutcome, Spawn, Token, Usage};
        let (_d, _db, t) = durable("tel-route");
        let tk = |s: &str| Token::new(s).unwrap();
        let now = now_ms();
        let route = Event {
            ts_ms: now,
            kind: Kind::Route,
            h: tk("model-routing"),
            e: tk("PreToolUse"),
            o: Outcome::Advise,
            ms: 1,
            ib: 200,
            extras: Extras::Route(Route {
                requested_model: tk("opus"),
                parent_model: tk("opus"),
                task_class: tk("mechanical"),
                recommended_tier: tk("haiku"),
                selected_model: tk("haiku"),
                outcome: RouteOutcome::Down,
                spawn_key: tk("key1"),
            }),
        };
        t.route(route.clone(), "p");
        let spawn = Event {
            kind: Kind::Spawn,
            ts_ms: now + 5,
            extras: Extras::Spawn(Spawn {
                started_ms: None,
                agent_key: None,
                spawn_key: tk("key1"),
                actual_model: tk("haiku"),
                usage: Usage { input: 10, output: 5, cache_read: 0, cache_write: 0 },
            }),
            ..route
        };
        t.event(spawn);
        t.flush();
        let imp = t.impact_json_in(&ImpactFilter::default(), 10, "7d");
        assert_eq!(imp["by_kind"]["route"], 1, "the decision is in the impact ledger: {imp}");
        let r = &imp["net"]["routing"];
        assert_eq!((r["decisions"].as_u64(), r["linked_spawns"].as_u64()), (Some(1), Some(1)), "the spawn result joined by key: {imp}");
        // The shipped table now prices both requested opus and selected haiku.
        assert_eq!(r["unpriced_spawns"], 0);
        assert!(imp["net"]["net_usd"].is_number());
        assert_eq!(imp["net"]["label"], "estimate");
        let ev = t.telemetry_json("events", "7d", "route", 10);
        assert_eq!(ev["count"], 1);
        assert_eq!(ev["events"][0]["requested_model"], "opus");
    }

    fn tk(s: &str) -> event::Token {
        event::Token::new(s).unwrap()
    }

    #[test]
    fn events_from_other_processes_reach_the_recorder_through_the_inbox_on_flush() {
        let (d, _db, t) = durable("tel-inbox");
        let inbox = d.0.join("inbox.jsonl");
        // without an inbox the handle never reads one
        emit::append_to(&inbox, &[emit::command_run("migrate", "-", 0, 2000, 4)]);
        assert!(t.flush());
        assert!(std::fs::metadata(&inbox).unwrap().len() > 0, "no inbox set: nothing read");
        t.set_inbox(inbox.clone());
        emit::append_to(
            &inbox,
            &[
                emit::node_run(&emit::NodeRun {
                    id: "git-guard",
                    event: "PreToolUse",
                    outcome: Outcome::Block,
                    micros: 3000,
                    out_bytes: 9,
                    err_bytes: 0,
                    exit: Some(2),
                    fate: "ran",
                }),
                emit::model_call(&emit::ModelCall {
                    backend: "codex",
                    model: "sonnet",
                    purpose: "judge",
                    outcome: Outcome::Timeout,
                    micros: 8_000_000,
                    tokens_in: Some(50),
                    tokens_out: Some(7),
                }),
            ],
        );
        std::fs::OpenOptions::new().append(true).open(&inbox).unwrap().write_all(b"{\"k\":\"node\",\"prompt\":\"fix the login bug\"}\n").unwrap();
        assert!(t.flush());
        assert_eq!(std::fs::metadata(&inbox).unwrap().len(), 0, "emptied");
        let s = t.telemetry_json("summary", "1d", "", 10);
        assert_eq!(s["by_kind"]["node"], 1, "{s}");
        assert_eq!(s["by_kind"]["cmd"], 1);
        assert_eq!(s["by_kind"]["model"], 1);
        assert_eq!(s["dropped"]["inbox_refused"], 1, "the line with text was refused and counted");
        assert_eq!(s["detail"]["model"]["codex/sonnet"]["tokens_in"], 50);
        assert_eq!(s["detail"]["cmd"]["migrate"]["items"], 4);
        let node = s["by_hook"].as_array().unwrap().iter().find(|h| h["k"] == "node").unwrap();
        assert_eq!((node["h"].as_str(), node["outcomes"]["block"].as_u64(), node["injected_bytes"].as_u64()), (Some("git-guard"), Some(1), Some(9)));
    }

    /// GH #540: the Stop channel's counters, queued by a dispatcher process, reach the daemon's metric and the summary's
    /// `detail.stop_channel` split by check, model and project.
    #[test]
    fn stop_channel_counters_from_the_inbox_reach_the_metric_and_the_summary() {
        let (d, _db, t) = durable("tel-stopchan");
        let inbox = d.0.join("inbox.jsonl");
        t.set_inbox(inbox.clone());
        emit::append_to(
            &inbox,
            &[
                emit::stop_channel("emitted", "tasklist-guard", "opus", "p1"),
                emit::stop_channel("emitted", "tasklist-guard", "opus", "p1"),
                emit::stop_channel("over_k", "tasklist-guard", "sonnet", "p2"),
            ],
        );
        assert!(t.flush());
        let m = t.with_metrics(|m| m.export());
        let series = |counter: &str, check: &str, model: &str, project: &str| {
            m["counters"][format!("stop_channel|counter={counter}|check={check}|model={model}|project={project}")].as_u64()
        };
        assert_eq!(series("emitted", "tasklist-guard", "opus", "p1"), Some(2), "{m}");
        assert_eq!(series("over_k", "tasklist-guard", "sonnet", "p2"), Some(1), "{m}");
        let s = t.telemetry_json("summary", "1d", "", 10);
        let sc = &s["detail"]["stop_channel"];
        assert_eq!(sc["emitted"]["total"], 2, "{s}");
        assert_eq!(sc["emitted"]["by_check"]["tasklist-guard"], 2);
        assert_eq!((sc["emitted"]["by_model"]["opus"].as_u64(), sc["over_k"]["by_project"]["p2"].as_u64()), (Some(2), Some(1)));
        assert_eq!(sc["blocked_kept"]["total"], 0, "a counter nothing used shows 0");
    }

    /// Plan v3 L12 / C2: the hook dispatcher is a process of its own, so a count it bumps (`metrics::bump_by_shared`) is appended to the
    /// inbox as a `counter` event and joins the daemon's registry on the next flush, with no event row of its own. A count whose label
    /// values do not match the metric's labels is refused and counted as a refused inbox line.
    #[test]
    fn counts_the_hook_dispatcher_bumped_reach_the_daemon_metrics_through_the_inbox() {
        let (d, _db, t) = durable("tel-counter");
        let inbox = d.0.join("inbox.jsonl");
        t.set_inbox(inbox.clone());
        let ev = "UserPromptSubmit";
        emit::append_to(
            &inbox,
            &[
                emit::counter("ctx_keep_dropped", &[("event", ev), ("check", "task-tracker")], 1),
                emit::counter("ctx_keep_dropped_chars", &[("event", ev)], 700),
                emit::counter("ctx_keep_dropped_chars", &[("event", ev)], 50),
                emit::counter("ctx_keep_pinned_over", &[("event", ev)], 1),
                emit::counter("ctx_keep_dropped", &[("event", ev)], 1), // one label value short
                emit::counter("no_such_metric_anywhere", &[("event", ev)], 1),
            ],
        );
        // a `metrics` read sees them at once, without waiting for the next flush
        let live = t.metrics_json("", &[]);
        let seen = live["metrics"]["counters"].as_array().map(|c| c.iter().filter(|x| x["name"] == "ctx_keep_pinned_over" && x["value"] == 1).count());
        assert_eq!(seen, Some(1), "{live}");
        assert!(t.flush());
        let m = t.with_metrics(|m| m.export());
        let count = |k: &str| m["counters"][k].as_u64();
        assert_eq!(count("ctx_keep_dropped|event=UserPromptSubmit|check=task-tracker"), Some(1), "{m}");
        assert_eq!(count("ctx_keep_dropped_chars|event=UserPromptSubmit"), Some(750), "{m}");
        assert_eq!(count("ctx_keep_pinned_over|event=UserPromptSubmit"), Some(1), "{m}");
        assert_eq!(
            m["counters"].as_object().map(|c| c.keys().filter(|k| k.starts_with("ctx_keep_dropped|")).count()),
            Some(1),
            "the short one is refused: {m}"
        );
        assert_eq!(t.telemetry_json("summary", "1d", "", 10)["dropped"]["inbox_refused"], 2, "the two refused counts are reported");
    }

    #[test]
    fn the_model_recorder_api_records_backend_alias_latency_tokens_and_outcome() {
        let t = Telemetry::new();
        for (o, ms, tin) in [(Outcome::Allow, 400_000, Some(100)), (Outcome::Error, 1_000, None)] {
            t.event(emit::model_call(&emit::ModelCall {
                backend: "judge",
                model: "haiku",
                purpose: "judge",
                outcome: o,
                micros: ms,
                tokens_in: tin,
                tokens_out: None,
            }));
        }
        let s = t.telemetry_json("summary", "1d", "", 10);
        let m = &s["detail"]["model"]["judge/haiku"];
        assert_eq!((m["calls"].as_u64(), m["errors"].as_u64(), m["tokens_in"].as_u64()), (Some(2), Some(1), Some(100)), "{s}");
        let ev = t.telemetry_json("events", "1d", "model", 10);
        assert_eq!(ev["events"][0]["purpose"], "judge");
        assert_eq!(ev["events"][0]["h"], "judge");
        assert_eq!(ev["events"][0]["e"], "haiku");
        let _ = tk("x");
    }

    #[test]
    fn a_daemon_snapshot_is_reported_as_the_latest_reading() {
        let t = Telemetry::new();
        t.event(emit::daemon_snapshot(false, &[("rss_kb", 90_000), ("rss_cap_kb", 400_000), ("restarts", 1)]));
        t.event(emit::daemon_snapshot(true, &[("rss_kb", 95_000), ("rss_cap_kb", 400_000), ("restarts", 2), ("saturated", 1)]));
        let d = &t.telemetry_json("summary", "1d", "", 10)["detail"]["daemon"];
        assert_eq!(d["snapshots"], 2);
        assert_eq!((d["latest"]["rss_kb"].as_u64(), d["latest"]["degraded"].as_u64(), d["latest"]["saturated"].as_u64()), (Some(95_000), Some(1), Some(1)));
    }

    /// A store that keeps the block rows it is given (the real one writes them to hot.db).
    struct Blocks(MemStore, std::sync::Arc<Mutex<Vec<crate::storage::BlockRow>>>);

    impl Store for Blocks {
        fn record_impact(&self, e: ImpactEvent) {
            self.0.record_impact(e)
        }
        fn record_block(&self, row: crate::storage::BlockRow) {
            self.1.lock().unwrap_or_else(|e| e.into_inner()).push(row);
        }
        fn impact_counts(&self, f: &ImpactFilter) -> Vec<crate::storage::ImpactCount> {
            self.0.impact_counts(f)
        }
        fn recent_impact(&self, f: &ImpactFilter, limit: usize) -> Vec<ImpactEvent> {
            self.0.recent_impact(f, limit)
        }
        fn held_events(&self) -> usize {
            self.0.held_events()
        }
        fn save_metrics(&self, ts: u64, b: &serde_json::Value) -> bool {
            self.0.save_metrics(ts, b)
        }
        fn load_metrics(&self) -> Option<(u64, serde_json::Value)> {
            self.0.load_metrics()
        }
        fn rollups(&self, r: &str, since: u64) -> Vec<serde_json::Value> {
            self.0.rollups(r, since)
        }
    }

    #[test]
    fn a_block_row_keeps_the_whole_message_up_to_the_configured_cap_and_names_its_check() {
        // the labelling run found reasons cut to the first line / 200 chars, so a block could not be judged afterwards
        let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
        let t = Telemetry::with_store(Box::new(Blocks(MemStore::new(8, 8, "other"), kept.clone())));
        let cap = defaults::num("telemetry.block_reason_chars") as usize;
        assert!(cap >= 1024, "the default keeps a whole message, not one line ({cap})");
        let long = format!("first line\nsecond line {}", "x".repeat(cap * 2));
        t.observe_check_who("Stop", "tasklist-guard", "tasklist-guard", &Verdict::Block(long), 1, "p", &Who::default());
        t.observe_check_who("Stop", "edit-guard", "edit-guard", &Verdict::Block("short\nmessage\n".into()), 1, "p", &Who::default());
        let rows = kept.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(rows.len(), 2);
        let (a, b) = (rows.first().cloned().unwrap_or_default(), rows.get(1).cloned().unwrap_or_default());
        assert_eq!((a.guard.as_str(), b.guard.as_str()), ("tasklist-guard", "edit-guard"), "each row names its check");
        assert!(a.reason.starts_with("first line\nsecond line "), "{}", a.reason);
        let marker = defaults::text("telemetry.block_truncated_marker");
        assert!(a.reason.ends_with(marker) && !marker.is_empty(), "a cut message is marked: {}", a.reason);
        assert_eq!(a.reason.chars().count(), cap + marker.chars().count(), "cut at the configured cap, then the marker");
        assert_eq!(b.reason, "short\nmessage", "a short message is kept whole");
    }

    #[test]
    fn a_block_that_shows_the_owners_conversation_is_counted_without_its_text() {
        let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
        let t = Telemetry::with_store(Box::new(Blocks(MemStore::new(8, 8, "other"), kept.clone())));
        let out = "{\"decision\":\"block\",\"reason\":\"the kettle is teal\"}\n";
        for v in [Verdict::Block("the kettle is teal".into()), Verdict::Exact(Exact { code: 0, out: out.into(), err: String::new() })] {
            t.observe_check_who("UserPromptSubmit", "clear-recap", "clear-recap", &v, 1, "p", &Who::default());
        }
        let rows = kept.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(rows.iter().map(|r| r.reason.as_str()).collect::<Vec<_>>(), [defaults::text("telemetry.block_withheld_text"); 2]);
        assert!(!format!("{rows:?}").contains("teal"), "{rows:?}");
    }

    #[test]
    fn the_legacy_path_logs_an_exit_zero_json_block_with_its_full_reason() {
        // `ah-engine hook` without --event goes through hookio::respond_observed, whose observer gets the check's Exact answer: a
        // scripted Stop guard blocks with exit 0, a JSON reason on stdout and an empty stderr, and that used to log no row at all
        let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
        let t = Telemetry::with_store(Box::new(Blocks(MemStore::new(8, 8, "other"), kept.clone())));
        let exact = |code: i32, out: &str, err: &str| Verdict::Exact(Exact { code, out: out.into(), err: err.into() });
        let block = exact(0, "{\"decision\":\"block\",\"reason\":\"first\\nsecond\"}\n", "");
        t.observe_check_who("Stop", "claim-guard", "claim-guard", &block, 1, "p", &Who::default());
        // an exit-0 answer that is only an advisory logs no block
        t.observe_check_who("Stop", "claim-guard", "claim-guard", &exact(0, "{\"systemMessage\":\"fyi\"}\n", ""), 1, "p", &Who::default());
        let rows = kept.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(rows.len(), 1, "one block row, none for the advisory");
        assert_eq!(rows.first().map(|r| (r.guard.as_str(), r.reason.as_str())), Some(("claim-guard", "first\nsecond")));
    }

    #[test]
    fn a_cut_does_not_strand_a_combining_mark_and_the_cap_has_a_maximum() {
        // 'e' + U+0301 repeated: a cut between a base and its mark backs off to before the base
        let text = "e\u{301}".repeat(10);
        let kept = keep_block_text(&text, 5);
        let marker = defaults::text("telemetry.block_truncated_marker");
        let body = kept.strip_suffix(marker).unwrap_or(&kept);
        assert_eq!(body, "e\u{301}e\u{301}", "{kept:?}");
        assert_eq!(keep_block_text("whole", 5), "whole", "a message exactly at the cap is not marked");
        assert!(defaults::num("telemetry.block_reason_chars") <= 16384, "the TOML maximum clamps the cap");
    }

    #[test]
    fn rule_hits_map_to_impact_kinds() {
        let t = Telemetry::new();
        t.observe_rule("r1", Action::Deny, "p");
        t.observe_rule("r2", Action::Warn, "p");
        t.observe_rule("r3", Action::Context, "p");
        let imp = t.impact_json(&ImpactFilter::default(), 10);
        assert_eq!(imp["by_kind"]["block"], 1);
        assert_eq!(imp["by_kind"]["warning"], 1);
        assert_eq!(imp["by_kind"]["context"], 1);
    }
}
