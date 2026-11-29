//! #857 R7: asynchronous recorders. A check listed in `recorders.by_event` only records state and never returns a verdict, so the
//! daemon answers the hook without waiting for it: [`native::evaluate`](super::native) answers it quiet at once and leaves its run
//! here ([`defer`]); the worker keeps the run until the reply is delivered ([`settle`]) and then makes it ([`run_pending`]), before
//! it releases the session's barrier (`overload::Queue::finish`). The next request of the session therefore never starts before its
//! recorders ran, and a Stop never judges before the PostToolUse recorders of its session.
//!
//! A recorder can not block or change an answer: its answer is always quiet, and anything it says when it runs is dropped and
//! counted. A reply that was not delivered in time (the client falls back to the Node hooks, which record) drops the runs, as the
//! staged state writes of a request are dropped (`deadline::settle_staged`). Without a session barrier (the queue is off, or the
//! request named no session) nothing is deferred. Every value is in `defaults/recorders.toml`.
use super::native::{Answer, Meta};
use super::table::Entry;
use crate::defaults;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

/// One recorder run left behind a reply.
#[derive(Debug, Clone)]
pub struct Pending {
    /// The entry whose check it is.
    pub entry: Entry,
    /// The request's meta (event, environment, plugin root).
    pub meta: Meta,
    /// The hook payload.
    pub payload: Value,
}

/// What one made run did, for the daemon's counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The check.
    pub check: String,
    /// The event.
    pub event: String,
    /// How long the run took (microseconds).
    pub micros: u64,
    /// Whether it produced output or a non-zero code (dropped).
    pub said: bool,
}

/// Runs waiting or running, in the whole daemon (the gauge `recorder_queue_depth`).
static DEPTH: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The worker is serving a request that holds a session barrier: deferral is allowed.
    static BARRIER: Cell<bool> = const { Cell::new(false) };
    /// The runs this request left, in the order its entries come.
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
    /// The runs of a delivered reply, ready for [`run_pending`].
    static READY: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
}

/// Runs waiting or running now.
pub fn depth() -> u64 {
    DEPTH.load(SeqCst)
}

/// The worker starts a request: `barrier` says whether the request holds a session barrier (the queue is on and it named a
/// session). Anything an earlier request left on this thread is dropped.
pub fn begin(barrier: bool) {
    BARRIER.with(|b| b.set(barrier));
    drop_all(PENDING.with(|p| std::mem::take(&mut *p.borrow_mut())).len());
    drop_all(READY.with(|p| std::mem::take(&mut *p.borrow_mut())).len());
}

fn drop_all(n: usize) {
    DEPTH.fetch_sub(n as u64, SeqCst);
}

fn count(event: &str, key: &str) {
    crate::metrics::bump("recorder_async_dropped", &[("event", event), ("reason", defaults::text(key))]);
}

/// Whether `check` on `event` is a listed recorder and recorders are on.
pub fn listed(event: &str, check: &str) -> bool {
    defaults::num("recorders.enabled") == 1 && defaults::raw("recorders.by_event").get(event).is_some_and(|l| l.strings().contains(&check))
}

/// Leave `e`'s run for after the reply when the request holds a barrier, the check is a listed recorder and the request has room;
/// `true` = deferred (the caller answers quiet), `false` = run it now.
pub fn defer(e: &Entry, check: &str, meta: &Meta, p: &Value) -> bool {
    if !BARRIER.with(Cell::get) || !listed(&meta.event, check) {
        return false;
    }
    let full = PENDING.with(|v| v.borrow().len() >= defaults::num("recorders.max_pending") as usize);
    if full {
        count(&meta.event, "recorders.outcome_inline_full");
        return false;
    }
    PENDING.with(|v| v.borrow_mut().push(Pending { entry: e.clone(), meta: meta.clone(), payload: p.clone() }));
    DEPTH.fetch_add(1, SeqCst);
    true
}

/// The reply was written: `ok` = it reached the client in time. The runs are kept for [`run_pending`], or dropped.
pub fn settle(ok: bool) {
    let all = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    if ok {
        READY.with(|r| r.borrow_mut().extend(all));
        return;
    }
    for p in &all {
        count(&p.meta.event, "recorders.outcome_undelivered");
    }
    drop_all(all.len());
}

/// Make the runs of a delivered reply, in order, with `run` (the check's answer). Whatever a run says is dropped and counted.
pub fn run_pending(run: &dyn Fn(&Pending) -> Answer) -> Vec<Ran> {
    let all = READY.with(|r| std::mem::take(&mut *r.borrow_mut()));
    let mut out = Vec::with_capacity(all.len());
    for p in all {
        let started = std::time::Instant::now();
        let a = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&p))).unwrap_or(Answer::Defer);
        let said = matches!(&a, Answer::Decided(r, _) if !matches!(r.code, None | Some(0)) || !r.out.is_empty() || !r.err.is_empty());
        let check = p.entry.check.clone().unwrap_or_default();
        crate::metrics::bump("recorder_async_count", &[("event", &p.meta.event), ("check", &check)]);
        if said {
            count(&p.meta.event, "recorders.outcome_said");
        }
        out.push(Ran { check, event: p.meta.event.clone(), micros: started.elapsed().as_micros() as u64, said });
        DEPTH.fetch_sub(1, SeqCst);
    }
    out
}

#[cfg(test)]
mod tests;
