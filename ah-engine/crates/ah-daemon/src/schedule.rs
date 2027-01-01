//! The scheduler and ticker (D33): the engine runs its own jobs; nothing outside it has to trigger them.
//!
//! Jobs come from a [`ScheduleSource`]. Today that is [`FileSource`]: the shipped `defaults/schedules.toml` plus the
//! user's `schedules.json` in the state directory (the config lane's layered, versioned config replaces it later, D18).
//! A job is either an **engine** job (`maintain`, `backup`, `metrics_snapshot`, `spool_drain`, `noop`) that runs
//! inside the engine, or an **agent** job delivered to a session's mailbox through [`AgentDelivery`] (planned, D45:
//! until the mailbox lane lands, such a run is recorded as `planned` and is not a failure).
//!
//! The ticker sleeps until the next job is due (at most `schedule.tick_ms`), then starts every due job on its own
//! thread; a job never overlaps itself. Before a run starts, the job's next time is computed (interval plus jitter) and,
//! for a persisted job, committed to hot.db, so a daemon restart never runs it twice. A missed window (the machine
//! slept, the engine was down) is caught up **once** (or skipped, per job), never once per missed window. A run is
//! bounded by its timeout: a subprocess job is killed with its whole process group; an in-process job is recorded as
//! timed out and the job waits for it before its next run. Failures retry with exponential backoff, then the job cools
//! down. Every run of a persisted job (and every failed run of the others) is kept in hot.db's run history.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable optional file is the same as an absent one (fail-open, as Node's try/catch)
// - serializing a string cannot fail
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

use crate::db::{Db, Op, SchedOp};
use crate::defaults;
use crate::discard::Logged;
use crate::sql;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// One job as configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSpec {
    /// Job name.
    pub name: String,
    /// `engine` or `agent`.
    pub kind: String,
    /// What it does.
    pub action: String,
    /// Interval (as resolved when the job was read; the scheduler re-reads `every_key` through the live config).
    pub every_ms: u64,
    /// Minimum spacing in periods under CPU pressure. Zero holds the job until recovery.
    pub cpu_periods: u64,
    /// The setting that holds the interval, or empty when the job gives `every_ms` itself.
    pub every_key: String,
    /// Up to this much random delay is added to each next run.
    pub jitter_ms: u64,
    /// A run longer than this is stopped and counted as failed.
    pub timeout_ms: u64,
    /// Failed runs retried before the job cools down.
    pub retries: u32,
    /// First retry delay (doubles per retry).
    pub backoff_ms: u64,
    /// Longest retry delay.
    pub backoff_max_ms: u64,
    /// Pause after the retries run out.
    pub cooldown_ms: u64,
    /// After a missed window: run once (`true`) or wait for the next window (`false`).
    pub catch_up_once: bool,
    /// Keep the schedule and every run in hot.db (`false`: schedule in memory, failed runs only).
    pub persist: bool,
}

/// Where the jobs come from.
pub trait ScheduleSource: Send + Sync {
    /// The enabled jobs (a job whose interval is 0 is disabled and not listed).
    fn jobs(&self) -> Vec<JobSpec>;
}

/// Shipped jobs (`job.*` in the defaults) overlaid by the user's `schedules.json`.
pub struct FileSource {
    /// The override file.
    pub override_path: PathBuf,
    /// Accept the test-only `test_sleep` action.
    pub test_hooks: bool,
}

fn int(v: Option<i64>) -> u64 {
    v.unwrap_or(0).max(0) as u64
}

impl FileSource {
    /// The source the daemon uses: `schedules.json` in the state directory.
    pub fn standard(test_hooks: bool) -> FileSource {
        FileSource { override_path: crate::paths::dir().join(defaults::text("files.schedules_override")), test_hooks }
    }

    fn shipped() -> Vec<(String, Value)> {
        defaults::all().iter().filter(|e| e.key.starts_with("job.")).map(|e| (e.key["job.".len()..].to_string(), e.value.to_json())).collect()
    }

    /// A job from its JSON form (shipped values with any override fields merged over them).
    fn spec(name: &str, v: &Value, test_hooks: bool) -> Option<JobSpec> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let n = |k: &str| int(v.get(k).and_then(Value::as_i64));
        let (every_ms, every_key) = match v.get("every_ms").and_then(Value::as_i64) {
            Some(ms) => (int(Some(ms)), String::new()),
            None => match v.get("every_key").and_then(Value::as_str) {
                Some(k) if defaults::has(k) => (defaults::num(k), k.to_string()),
                _ => (0, String::new()),
            },
        };
        let action = s("action");
        let known = defaults::list("schedule.actions").contains(&action.as_str()) || (test_hooks && matches!(action.as_str(), "test_sleep" | "test_panic"));
        if !known || (every_ms == 0 && every_key.is_empty()) {
            if !known {
                crate::health::log_event(
                    "schedule",
                    "unknown_action",
                    &defaults::render("msg.schedule_unknown_action", &[("job", &name), ("action", &action)]),
                );
            }
            return None;
        }
        Some(JobSpec {
            name: name.to_string(),
            kind: s("kind"),
            action,
            every_ms,
            cpu_periods: v.get("cpu_periods").and_then(Value::as_u64).unwrap_or(1),
            every_key,
            jitter_ms: n("jitter_ms"),
            timeout_ms: n("timeout_ms").max(1),
            retries: n("retries") as u32,
            backoff_ms: n("backoff_ms").max(1),
            backoff_max_ms: n("backoff_max_ms").max(1),
            cooldown_ms: n("cooldown_ms"),
            catch_up_once: s("catch_up") != "skip",
            persist: v.get("persist").and_then(Value::as_bool).unwrap_or(false),
        })
    }
}

impl ScheduleSource for FileSource {
    fn jobs(&self) -> Vec<JobSpec> {
        let mut all: Vec<(String, Value)> = FileSource::shipped();
        let user: Value = std::fs::read_to_string(&self.override_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        if let Some(jobs) = user.get("jobs").and_then(Value::as_object) {
            let fixed = defaults::list("schedule.fixed_jobs");
            for (name, o) in jobs.iter().filter(|(n, _)| !fixed.contains(&n.as_str())) {
                match all.iter_mut().find(|(n, _)| n == name) {
                    Some((_, base)) => {
                        if let (Some(b), Some(o)) = (base.as_object_mut(), o.as_object()) {
                            b.extend(o.clone());
                        }
                    }
                    None => all.push((name.clone(), o.clone())),
                }
            }
        }
        all.iter().filter_map(|(n, v)| FileSource::spec(n, v, self.test_hooks)).collect()
    }
}

/// Delivers an agent-targeted job to a session's mailbox (D33). The mailbox and its Monitor push are a later lane
/// (D45); until then [`PlannedDelivery`] answers that delivery is planned.
pub trait AgentDelivery: Send + Sync {
    /// Deliver `job`; `Ok` with a detail, or `Err` with why not.
    fn deliver(&self, job: &JobSpec) -> Result<String, String>;
    /// True when delivery really exists (false: runs are recorded as planned, never as failures).
    fn available(&self) -> bool;
}

/// The stand-in until the mailbox lane lands (D45).
pub struct PlannedDelivery;

impl AgentDelivery for PlannedDelivery {
    fn deliver(&self, _: &JobSpec) -> Result<String, String> {
        Err(defaults::text("msg.schedule_agent_planned").to_string())
    }
    fn available(&self) -> bool {
        false
    }
}

/// A job's schedule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobState {
    /// When it runs next (ms since the epoch).
    pub next_ms: u64,
    /// Failed runs since the last success.
    pub failures: u32,
    /// No run before this (ms since the epoch; 0: none).
    pub cooldown_until_ms: u64,
    /// A run is in progress.
    pub running: bool,
}

/// What the ticker should do with a job now.
#[derive(Debug, PartialEq, Eq)]
pub enum Due {
    /// Not yet (or it is running, or cooling down).
    No,
    /// Run it; it was due at `due_ms` (a catch-up when that is a whole interval or more ago).
    Run {
        /// When it was due.
        due_ms: u64,
        /// At least one whole window was missed.
        catch_up: bool,
    },
    /// A window was missed and the job does not catch up: move on to the next window.
    Skip,
}

/// Whether `spec` should run at `now`.
pub fn decide(spec: &JobSpec, st: &JobState, now: u64) -> Due {
    if st.running || now < st.next_ms || now < st.cooldown_until_ms {
        return Due::No;
    }
    let missed = now >= st.next_ms.saturating_add(spec.every_ms);
    if missed && !spec.catch_up_once {
        return Due::Skip;
    }
    Due::Run { due_ms: st.next_ms, catch_up: missed }
}

/// A random value below `n` (0 when `n` is 0); jitter only, so the clock's nanoseconds are random enough.
fn jitter(n: u64) -> u64 {
    if n == 0 {
        return 0;
    }
    let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0);
    (ns ^ (ns >> 7)).wrapping_mul(0x9E37_79B9_7F4A_7C15) % n
}

/// The next run after one that starts at `now`: one interval later plus jitter. Computed from `now`, not from the
/// missed due time, which is what makes a catch-up run once rather than once per missed window.
pub fn next_after(spec: &JobSpec, now: u64) -> u64 {
    now.saturating_add(spec.every_ms).saturating_add(jitter(spec.jitter_ms))
}

/// The schedule after a failed run at `now` whose normal next time is already `st.next_ms`: retry sooner with
/// exponential backoff while retries remain, else cool down (and start counting afresh).
pub fn after_failure(spec: &JobSpec, st: &JobState, now: u64) -> JobState {
    let failures = st.failures + 1;
    if failures <= spec.retries {
        let delay = spec.backoff_ms.saturating_mul(1u64 << u64::from(failures - 1).min(defaults::num("schedule.backoff_shift_max"))).min(spec.backoff_max_ms);
        JobState { next_ms: st.next_ms.min(now + delay), failures, cooldown_until_ms: 0, running: st.running }
    } else {
        let until = now.saturating_add(spec.cooldown_ms);
        JobState { next_ms: st.next_ms.max(until), failures: 0, cooldown_until_ms: until, running: st.running }
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It did its work.
    Ok(String),
    /// It failed.
    Failed(String),
    /// It ran past its timeout.
    Timeout,
    /// The job's delivery does not exist yet (agent jobs, D45); not a failure.
    Planned(String),
    /// There is no relevant session/request work for this tick.
    Skipped(String),
}

impl Outcome {
    fn status(&self) -> &'static str {
        match self {
            Outcome::Ok(_) => "ok",
            Outcome::Failed(_) => "failed",
            Outcome::Timeout => "timeout",
            Outcome::Planned(_) => "planned",
            Outcome::Skipped(_) => "skipped",
        }
    }
    fn detail(&self) -> String {
        let d = match self {
            // a failure always says something: an empty reason left the history and the log with "job X failed: "
            Outcome::Failed(d) if d.trim().is_empty() => defaults::text("msg.schedule_failed_no_detail").to_string(),
            Outcome::Ok(d) | Outcome::Failed(d) | Outcome::Planned(d) | Outcome::Skipped(d) => d.clone(),
            Outcome::Timeout => defaults::text("msg.schedule_timeout").to_string(),
        };
        d.chars().take(defaults::num("schedule.detail_max") as usize).collect()
    }
    fn failed(&self) -> bool {
        matches!(self, Outcome::Failed(_) | Outcome::Timeout)
    }
}

/// Runs an in-process action (`metrics_snapshot`, `spool_drain`, `noop`) inside the daemon.
pub type InProc = Box<dyn Fn(&str) -> Result<String, String> + Send + Sync>;
/// Told about every finished run: (job, status, it was a catch-up).
pub type Observer = Box<dyn Fn(&str, &str, bool) + Send + Sync>;
/// Reads a numeric setting through the live (layered, hot-swapped) config, for intervals named by `every_key` (D18).
pub type Setting = Box<dyn Fn(&str) -> u64 + Send + Sync>;
/// Told the CPU time a finished run used: (job, microseconds on the threads that ran it; a subprocess's own CPU is not in it).
pub type CpuObserver = Box<dyn Fn(&str, u64) + Send + Sync>;
/// Whether an action has anything to do now (the cheap check an idle-gated action is run behind).
pub type WorkProbe = Box<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
struct Last {
    finished: u64,
    result: Value,
}

#[derive(Clone, Copy, Default)]
struct CpuPressure {
    since_ms: u64,
    until_ms: u64,
}

/// The scheduler: the jobs, their schedules, and the ticker's wake-up.
pub struct Scheduler {
    jobs: Vec<JobSpec>,
    state: Mutex<HashMap<String, JobState>>,
    last: Mutex<HashMap<String, Last>>,
    wake: (Mutex<bool>, Condvar),
    db: Option<Arc<Db>>,
    inproc: InProc,
    agents: Box<dyn AgentDelivery>,
    observe: Observer,
    setting: Setting,
    pressure: Mutex<CpuPressure>,
    cpu: std::sync::OnceLock<CpuObserver>,
    work: std::sync::OnceLock<WorkProbe>,
    /// Jobs `schedule run` asked for: their next window runs even when the idle gate finds no work.
    forced: Mutex<std::collections::HashSet<String>>,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `schedule.log_repeat_skips`: every skip goes to the event log, not only the first of a run of equal ones.
fn log_repeat_skips() -> bool {
    defaults::raw("schedule.log_repeat_skips").as_bool().unwrap_or(false)
}

fn now_ms() -> u64 {
    crate::health::now_ms()
}

impl Scheduler {
    /// A scheduler for `source`'s jobs, with schedules loaded from `db` where kept (and runs a killed daemon left
    /// open marked interrupted). A job without a kept schedule first runs one interval from now.
    pub fn new(
        source: &dyn ScheduleSource,
        db: Option<Arc<Db>>,
        inproc: InProc,
        agents: Box<dyn AgentDelivery>,
        observe: Observer,
        setting: Setting,
    ) -> Scheduler {
        let jobs = source.jobs();
        let now = now_ms();
        let mut saved: HashMap<String, JobState> = HashMap::new();
        if let Some(db) = &db {
            crate::discard::logged(
                "sched_write",
                db.write(Op::Sched(SchedOp::Interrupted { now_ms: now, status: "interrupted".into(), running: "running".into() })),
            );
            if let Ok(rows) = db.read(|c| {
                let mut st = c.prepare_cached(sql::SCHED_LOAD)?;
                let it = st.query_map([], |r| {
                    let n = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
                    Ok((r.get::<_, String>(0)?, JobState { next_ms: n(1)?, failures: n(2)? as u32, cooldown_until_ms: n(3)?, running: false }))
                })?;
                it.collect::<rusqlite::Result<Vec<_>>>()
            }) {
                saved.extend(rows);
            }
        }
        let mut state = HashMap::new();
        let mut fresh_ones = vec![];
        for j in &jobs {
            let fresh = JobState { next_ms: next_after(j, now), ..Default::default() };
            let st = match saved.remove(&j.name) {
                // a schedule further out than one interval plus jitter and cooldown means the clock went back: reset
                Some(s) if j.persist && s.next_ms <= now + j.every_ms + j.jitter_ms + j.cooldown_ms => s,
                _ => {
                    fresh_ones.push(j.clone());
                    fresh
                }
            };
            state.insert(j.name.clone(), st);
        }
        let s = Scheduler {
            jobs,
            state: Mutex::new(state),
            last: Mutex::new(HashMap::new()),
            wake: (Mutex::new(false), Condvar::new()),
            db,
            inproc,
            agents,
            observe,
            setting,
            pressure: Mutex::default(),
            cpu: std::sync::OnceLock::new(),
            work: std::sync::OnceLock::new(),
            forced: Mutex::new(Default::default()),
        };
        for j in &fresh_ones {
            let st = lk(&s.state).get(&j.name).cloned().unwrap_or_default();
            s.save(j, &st); // a new schedule is kept at once, so a window missed before its first run is still known
        }
        s
    }

    /// Report the CPU time of every finished run to `f` (the daemon feeds it into the metrics). Set once.
    pub fn set_cpu_observer(&self, f: CpuObserver) {
        crate::discard::harmless(self.cpu.set(f)); // keep: the first observer stays
    }

    /// Decide with `f` whether an idle-gated action has work (tests; the default is [`has_work`]). Set once.
    pub fn set_work_probe(&self, f: WorkProbe) {
        crate::discard::harmless(self.work.set(f)); // keep: the first probe stays
    }

    /// Whether `spec` is gated on having work and has none now: the ticker then skips the window without starting a thread.
    fn idle(&self, spec: &JobSpec) -> bool {
        if !defaults::list("schedule.idle_gate_actions").contains(&spec.action.as_str()) {
            return false;
        }
        if lk(&self.forced).remove(&spec.name) {
            return false; // asked for by name (`schedule run`): it runs whatever the gate would say
        }
        match self.work.get() {
            Some(probe) => !probe(&spec.action),
            None => !has_work(&spec.action),
        }
    }

    /// The configured jobs.
    pub fn jobs(&self) -> &[JobSpec] {
        &self.jobs
    }

    /// `spec` with its interval read now from the live config (a changed `schedule.maintain_ms` applies to the next
    /// planning without a restart; 0 pauses the job).
    fn effective(&self, spec: &JobSpec) -> JobSpec {
        let mut s = spec.clone();
        if !s.every_key.is_empty() {
            s.every_ms = (self.setting)(&s.every_key);
        }
        s
    }

    fn save(&self, spec: &JobSpec, st: &JobState) {
        if let (true, Some(db)) = (spec.persist, &self.db) {
            crate::discard::harmless(db.write(Op::Sched(SchedOp::Save {
                job: spec.name.clone(),
                next_ms: st.next_ms,
                failures: st.failures,
                cooldown_until_ms: st.cooldown_until_ms,
            }))); // keep: formatting into a String cannot fail
        }
    }

    fn poke(&self) {
        *lk(&self.wake.0) = true;
        self.wake.1.notify_all();
    }

    /// Renew the same pressure window for sustained warnings and hard shedding.
    pub fn backoff_for(&self, ms: u64) {
        if ms == 0 {
            return;
        }
        let mut pressure = lk(&self.pressure);
        let now = now_ms();
        if now >= pressure.until_ms {
            pressure.since_ms = now;
        }
        pressure.until_ms = pressure.until_ms.max(now.saturating_add(ms));
        drop(pressure);
        self.poke();
    }

    pub(crate) fn cpu_pressure(&self) -> Option<Value> {
        let pressure = *lk(&self.pressure);
        if now_ms() >= pressure.until_ms {
            return None;
        }
        let mut held = Vec::new();
        let mut slowed = Vec::new();
        for job in &self.jobs {
            if job.cpu_periods == 1 || self.effective(job).every_ms == 0 {
                continue;
            }
            if job.cpu_periods == 0 {
                held.push(&job.name);
            } else {
                slowed.push(&job.name);
            }
        }
        Some(json!({"since_ms":pressure.since_ms, "until_ms":pressure.until_ms, "held_jobs":held, "slowed_jobs":slowed}))
    }

    // Overlay the extra spacing on the last actual start. Neither warning renewals
    // nor ticks slide the due time, and the extra delay never enters persisted state.
    fn spaced_due(&self, spec: &JobSpec, due: u64) -> u64 {
        let last = lk(&self.last);
        match last.get(&spec.name).and_then(|l| l.result.get("started_ms")?.as_u64()) {
            Some(start) => due.max(start.saturating_add(spec.every_ms.saturating_mul(spec.cpu_periods))),
            None => due,
        }
    }

    /// The ticker: until `stop` says so, start every due job, then sleep until the next one is due (at most
    /// `schedule.tick_ms`, and less when `run` asks).
    pub fn run_ticker(self: &Arc<Self>, stop: &dyn Fn() -> bool) {
        while !stop() {
            let now = now_ms();
            let until = lk(&self.pressure).until_ms;
            let pressured = now < until;
            let mut soonest = now + defaults::num("schedule.tick_ms");
            if pressured {
                soonest = soonest.min(until);
            }
            for spec in &self.jobs {
                if pressured && spec.cpu_periods == 0 {
                    continue;
                }
                let spec = &self.effective(spec);
                if spec.every_ms == 0 {
                    continue; // paused through the config
                }
                let mut state = lk(&self.state);
                let Some(st) = state.get_mut(&spec.name) else { continue };
                let mut plan = st.clone();
                if pressured && spec.cpu_periods > 1 {
                    plan.next_ms = self.spaced_due(spec, st.next_ms);
                }
                match decide(spec, &plan, now) {
                    Due::No => {}
                    Due::Skip => {
                        st.next_ms = next_after(spec, now);
                        soonest = soonest.min(st.next_ms); // else a job shorter than the tick sleeps through its next window and skips it again
                        let snapshot = st.clone();
                        drop(state);
                        self.save(spec, &snapshot);
                        (self.observe)(&spec.name, "skipped", true);
                        continue;
                    }
                    Due::Run { .. } if self.idle(spec) => {
                        // nothing to do (the check is a stat): the window passes without a thread, a record or a metric
                        st.next_ms = next_after(spec, now);
                        soonest = soonest.min(st.next_ms);
                        let snapshot = st.clone();
                        drop(state);
                        self.save(spec, &snapshot);
                        continue;
                    }
                    Due::Run { due_ms, catch_up } => {
                        st.next_ms = next_after(spec, now);
                        st.running = true;
                        let (snapshot, attempt) = (st.clone(), st.failures + 1);
                        drop(state);
                        self.save(spec, &snapshot); // committed before the run: a restart cannot run it again
                        let (me, spec) = (self.clone(), spec.clone());
                        let run_spec = spec.clone();
                        if let Err(e) =
                            crate::threads::spawn_named(format!("ah-schedule-{}", spec.name), move || me.execute(&run_spec, due_ms, attempt, catch_up))
                        {
                            crate::discard::note("schedule_spawn", &e.to_string());
                            let snapshot = {
                                let mut state = lk(&self.state);
                                let st = state.entry(spec.name.clone()).or_default();
                                st.running = false;
                                st.clone()
                            };
                            self.save(&spec, &snapshot);
                            (self.observe)(&spec.name, "failed", catch_up);
                            self.poke();
                        }
                        continue;
                    }
                }
                let wait_until = plan.next_ms.max(st.cooldown_until_ms);
                if !st.running {
                    soonest = soonest.min(wait_until);
                }
            }
            let wait = Duration::from_millis(soonest.saturating_sub(now_ms()).max(1));
            let mut woke = lk(&self.wake.0);
            if !*woke {
                woke = self.wake.1.wait_timeout(woke, wait).map(|(g, _)| g).unwrap_or_else(|e| e.into_inner().0);
            }
            *woke = false;
        }
    }

    /// One run of `spec`, on its own thread: record it, run it within its timeout, then reschedule.
    fn execute(&self, spec: &JobSpec, due_ms: u64, attempt: u32, catch_up: bool) {
        let started = now_ms();
        let _boundary = crate::crash::enter("job", "", "", "", &spec.name);
        if !defaults::list("schedule.unnoted_actions").contains(&spec.action.as_str()) {
            crate::health::write_crash_breadcrumb(&crate::crashnote::Note { request: "job", check: &spec.name, ..Default::default() });
        }
        let id = match (&self.db, spec.persist) {
            (Some(db), true) => db
                .write(Op::Sched(SchedOp::Start { job: spec.name.clone(), due_ms, started_ms: started, attempt }))
                .ok_logged("sched_write")
                .and_then(|s| s.parse::<i64>().ok()),
            _ => None,
        };
        let cpu0 = crate::limits::thread_cpu_us();
        let helper_cpu = AtomicU64::new(0);
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.perform(spec, &helper_cpu))) {
            Ok(outcome) => outcome,
            Err(_) => Outcome::Failed(defaults::text("msg.schedule_panic").to_string()),
        };
        let cpu_us = crate::limits::thread_cpu_us().saturating_sub(cpu0).saturating_add(helper_cpu.load(SeqCst));
        if let Some(f) = self.cpu.get() {
            f(&spec.name, cpu_us);
        }
        let ended = now_ms();
        let st = {
            let mut state = lk(&self.state);
            let st = state.entry(spec.name.clone()).or_default();
            if outcome.failed() {
                *st = after_failure(spec, st, ended);
            } else {
                st.failures = 0;
                st.cooldown_until_ms = 0;
            }
            st.running = false;
            st.clone()
        };
        self.save(spec, &st);
        let (status, detail) = (outcome.status(), outcome.detail());
        if let Some(db) = &self.db {
            let op = match id {
                Some(id) => Some(SchedOp::End { id, ended_ms: ended, status: status.into(), detail: detail.clone() }),
                None if outcome.failed() => Some(SchedOp::Record {
                    job: spec.name.clone(),
                    due_ms,
                    started_ms: started,
                    ended_ms: ended,
                    status: status.into(),
                    attempt,
                    detail: detail.clone(),
                }),
                None => None,
            };
            if let Some(op) = op {
                crate::discard::logged("sched_write", db.write(Op::Sched(op)));
            }
        }
        if outcome.failed() {
            crate::health::log_event("schedule", status, &defaults::render("msg.schedule_failed", &[("job", &spec.name), ("detail", &detail)]));
        } else if matches!(outcome, Outcome::Skipped(_)) && (self.skip_changed(&spec.name, status, &detail) || log_repeat_skips()) {
            crate::health::log_event("schedule", status, &defaults::render("msg.schedule_skipped", &[("job", &spec.name), ("detail", &detail)]));
        }
        (self.observe)(&spec.name, status, catch_up);
        let mut last = lk(&self.last);
        let l = last.entry(spec.name.clone()).or_default();
        l.finished += 1;
        l.result = json!({"job": spec.name, "status": status, "detail": detail, "due_ms": due_ms, "started_ms": started, "ended_ms": ended, "attempt": attempt, "catch_up": catch_up,
            "cpu_us": cpu_us, "cpu_ms": cpu_us / 1000});
        drop(last);
        self.poke(); // the ticker re-plans with the new schedule
    }

    /// Whether a skip of `job` with this `status` and `detail` differs from the job's last recorded result. A job with no work
    /// skips every window with the same reason; the event log takes the first of a run of equal skips and the change back, not
    /// every window (`schedule.log_repeat_skips`).
    fn skip_changed(&self, job: &str, status: &str, detail: &str) -> bool {
        lk(&self.last).get(job).is_none_or(|l| l.result["status"] != status || l.result["detail"] != detail)
    }

    /// Do the job's work within its timeout. `helper_cpu` receives the microseconds of CPU the in-process helper thread used.
    fn perform(&self, spec: &JobSpec, helper_cpu: &AtomicU64) -> Outcome {
        let timeout = Duration::from_millis(spec.timeout_ms);
        if spec.kind == "agent" {
            return match self.agents.deliver(spec) {
                Ok(d) => Outcome::Ok(d),
                Err(e) if !self.agents.available() => Outcome::Planned(e),
                Err(e) => Outcome::Failed(e),
            };
        }
        if spec.action == "test_sleep" {
            let argv: Vec<String> = defaults::list("schedule.test_sleep_argv").iter().map(|s| s.to_string()).collect();
            return subprocess(&argv, timeout);
        }
        if defaults::list("schedule.subprocess_actions").contains(&spec.action.as_str()) {
            if defaults::list("schedule.skip_without_work").contains(&spec.action.as_str()) && !has_work(&spec.action) {
                return Outcome::Skipped(defaults::text("msg.schedule_no_work").to_string());
            }
            let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).or_default_logged("current_exe");
            let mut argv = vec![exe];
            match defaults::raw("schedule.action_args").get(&spec.action) {
                Some(v) => argv.extend(v.strings().into_iter().map(str::to_string)),
                None => argv.push(spec.action.clone()),
            }
            argv.push("--json".into());
            return subprocess_counted(&argv, timeout, &spec.name);
        }
        // in-process: a helper thread does the work; if it overruns, the run is a timeout, and this thread still waits
        // for the helper so the job never overlaps itself
        let (tx, rx) = std::sync::mpsc::channel();
        let action = spec.action.clone();
        let work: &InProc = &self.inproc;
        std::thread::scope(|s| {
            s.spawn(move || {
                let _boundary = crate::crash::enter("job-action", "", "", "", &action);
                let cpu0 = crate::limits::thread_cpu_us();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&action)))
                    .unwrap_or_else(|_| Err(defaults::text("msg.schedule_panic").to_string()));
                helper_cpu.store(crate::limits::thread_cpu_us().saturating_sub(cpu0), SeqCst);
                crate::discard::harmless(tx.send(r)); // keep: the receiver is gone; nobody is waiting for the result
            });
            match rx.recv_timeout(timeout) {
                Ok(Ok(d)) => Outcome::Ok(d),
                Ok(Err(e)) => Outcome::Failed(e),
                Err(_) => Outcome::Timeout,
            }
        })
    }

    /// Run `job` now (outside its schedule) and wait up to `schedule.run_wait_ms` for the result.
    pub fn run_now(&self, job: &str) -> Value {
        let Some(spec) = self.jobs.iter().find(|j| j.name == job) else {
            return json!({"error": defaults::render("msg.schedule_unknown_job", &[("job", &job)])});
        };
        {
            let mut state = lk(&self.state);
            let st = state.entry(spec.name.clone()).or_default();
            if st.running {
                return json!({"job": job, "already_running": true});
            }
            st.next_ms = now_ms();
            st.cooldown_until_ms = 0;
        }
        lk(&self.forced).insert(spec.name.clone());
        let before = lk(&self.last).get(job).map(|l| l.finished).unwrap_or(0);
        self.poke();
        let t = Instant::now();
        while t.elapsed() < defaults::millis("schedule.run_wait_ms") {
            if let Some(l) = lk(&self.last).get(job).filter(|l| l.finished > before) {
                return l.result.clone();
            }
            std::thread::sleep(Duration::from_millis(defaults::num("daemon.lock_poll_ms")));
        }
        json!({"job": job, "started": true, "finished": false})
    }

    /// Whether any job is running right now (the daemon does not idle-exit under it: its shutdown would kill the job's process group).
    pub fn any_running(&self) -> bool {
        lk(&self.state).values().any(|st| st.running)
    }

    /// Every job with its configuration, schedule and last result.
    pub fn list(&self) -> Value {
        let state = lk(&self.state);
        let last = lk(&self.last);
        let jobs: Vec<Value> = self
            .jobs
            .iter()
            .map(|j| {
                let st = state.get(&j.name).cloned().unwrap_or_default();
                let j = &self.effective(j);
                json!({
                    "name": j.name, "kind": j.kind, "action": j.action, "every_ms": j.every_ms, "cpu_periods": j.cpu_periods, "jitter_ms": j.jitter_ms,
                    "timeout_ms": j.timeout_ms, "retries": j.retries, "catch_up": if j.catch_up_once { "once" } else { "skip" }, "persist": j.persist,
                    "next_ms": st.next_ms, "failures": st.failures, "cooldown_until_ms": st.cooldown_until_ms, "running": st.running,
                    "last": last.get(&j.name).map(|l| l.result.clone()),
                })
            })
            .collect();
        json!({"running": true, "jobs": jobs, "schedule_pressure": self.cpu_pressure()})
    }
}

/// Build a configured command. Scheduled jobs and the watchdog set their own environment policies.
pub(crate) fn configured_command(program: &str, args: &[String]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args);
    cmd
}

/// The command of a subprocess job. A job is the engine's own work, not the session's whose hook happened to start the daemon,
/// so the variables the role detection reads are removed: a daemon inherits its spawner's environment, and from a workspace child
/// or a subagent every main-only job was refused by the role gate (exit 77, live 2026-10-16).
fn job_command(argv: &[String]) -> Option<Command> {
    let (prog, args) = argv.split_first()?;
    let mut cmd = configured_command(prog, args);
    for key in ["roles.declared_env", "roles.branch_env"] {
        cmd.env_remove(defaults::text(key));
    }
    Some(cmd)
}

/// Run `argv` in its own process group; past `timeout` the whole group is killed. Both pipes are drained while it runs
/// (review finding 12: reading them only after exit deadlocked a job that wrote more than a pipe buffer).
fn subprocess(argv: &[String], timeout: Duration) -> Outcome {
    run_job(argv, timeout, None)
}

/// [`subprocess`] for a scheduled action: the daemon makes a private counts file for this run and names it to the child in
/// `schedule.child_counts_env` (`<daemon pid>:<path>`); the child appends the counts it bumped there at exit (it has no other way to reach the
/// daemon's registry), and the daemon adds them to its own once the child is gone, however the run ended. A job never overlaps itself,
/// so one file per job is enough.
fn subprocess_counted(argv: &[String], timeout: Duration, job: &str) -> Outcome {
    let path = crate::paths::dir().join(defaults::render("files.telemetry_child_counts", &[("job", &job)]));
    if let Err(e) = crate::telemetry::emit::prepare_child_counts(&path) {
        crate::discard::note("child_counts_prepare", &e.to_string()); // the run goes on without a counts file: its counts are lost
        return run_job(argv, timeout, None);
    }
    let out = run_job(argv, timeout, Some(&path));
    let got = crate::telemetry::emit::ingest_child_counts(&path);
    crate::metrics::bump_by("tel_child_counts", &[("result", "series")], got.series);
    crate::metrics::bump_by("tel_child_counts", &[("result", "bad")], got.bad);
    crate::metrics::bump_by("tel_child_counts", &[("result", "overflow")], got.overflow);
    out
}

fn run_job(argv: &[String], timeout: Duration, counts: Option<&std::path::Path>) -> Outcome {
    let (Some(mut cmd), Some(prog)) = (job_command(argv), argv.first()) else {
        return Outcome::Failed(defaults::text("msg.schedule_no_command").to_string());
    };
    if let Some(path) = counts {
        cmd.env(defaults::text("schedule.child_counts_env"), format!("{}:{}", std::process::id(), path.display()));
    }
    match crate::proc::run(cmd, prog, timeout, Duration::from_millis(defaults::num("client.fallback_poll_ms"))) {
        Ok(o) if o.status.success() => Outcome::Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => Outcome::Failed(exit_detail(&o)),
        Err(crate::proc::Error::Timeout | crate::proc::Error::Blocked) => Outcome::Timeout,
        Err(e) => Outcome::Failed(defaults::render("msg.schedule_spawn_failed", &[("program", prog), ("err", &e.into_io())])),
    }
}

/// Why a subprocess job failed: its exit status (or signal) and the tail of what it said, stderr first, else stdout (a `--json`
/// command reports its error there).
fn exit_detail(o: &crate::proc::Output) -> String {
    use std::os::unix::process::ExitStatusExt;
    let status = match (o.status.code(), o.status.signal()) {
        (Some(code), _) => defaults::render("msg.schedule_exit_code", &[("code", &code)]),
        (None, Some(signal)) => defaults::render("msg.schedule_exit_signal", &[("signal", &signal)]),
        (None, None) => o.status.to_string(),
    };
    let (stderr, stdout) = (String::from_utf8_lossy(&o.stderr), String::from_utf8_lossy(&o.stdout));
    match [stderr.trim(), stdout.trim()].into_iter().find(|s| !s.is_empty()) {
        Some(said) => {
            // keep the end (where the error is), so the whole detail still fits `schedule.detail_max` after the status
            let frame = defaults::render("msg.schedule_exit_output", &[("status", &status), ("output", &"")]).chars().count();
            let room = (defaults::num("schedule.detail_max") as usize).saturating_sub(frame);
            let tail: String = said.chars().rev().take(room).collect::<Vec<_>>().into_iter().rev().collect();
            defaults::render("msg.schedule_exit_output", &[("status", &status), ("output", &tail)])
        }
        None => defaults::render("msg.schedule_exit_silent", &[("status", &status)]),
    }
}

fn has_work(action: &str) -> bool {
    match action {
        "gh_poll" => {
            let cfg = crate::ghrt::cfg::Cfg::load();
            crate::ghrt::tick_needed(&cfg, crate::health::now_ms())
        }
        "auto_rotate" => defaults::env_var("home").is_some_and(|h| crate::autorotate::has_pending(std::path::Path::new(&h))),
        "workspace_orders" => crate::agents::closing::has_work(),
        "refresh" => defaults::env_var("home").is_some_and(|h| crate::refresh::has_pending(std::path::Path::new(&h))),
        "jev_arrival" => defaults::env_var("home").is_some_and(|h| crate::jev::arrival::has_pending(std::path::Path::new(&h))),
        "folder_size" => {
            defaults::env_var("home").is_some_and(|h| crate::procwatch::folder::due(&crate::paths::dir(), std::path::Path::new(&h), now_ms() / 1000))
        }
        // the spool file: absent or empty means no client spooled a write (clients append under the lock and fsync)
        "spool_drain" => std::fs::metadata(crate::spool::path()).map(|m| m.len() > 0).unwrap_or(false),
        _ => true,
    }
}

/// The run history from hot.db, newest first, optionally for one job.
pub fn history(db: &rusqlite::Connection, job: &str, limit: usize) -> rusqlite::Result<Vec<Value>> {
    let mut st = db.prepare_cached(sql::RUN_HISTORY)?;
    let rows = st.query_map(rusqlite::params![job, limit as i64], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?, "job": r.get::<_, String>(1)?, "due_ms": r.get::<_, i64>(2)?, "started_ms": r.get::<_, i64>(3)?,
            "ended_ms": r.get::<_, Option<i64>>(4)?, "status": r.get::<_, String>(5)?, "attempt": r.get::<_, i64>(6)?, "detail": r.get::<_, String>(7)?,
        }))
    })?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_job_that_writes_more_than_a_pipe_buffer_finishes() {
        // review finding 12: stdout and stderr were read only after exit, so a job writing over 64 KiB never exited
        let argv: Vec<String> =
            ["/bin/sh", "-c", "head -c 300000 /dev/zero | tr '\\0' a; head -c 200000 /dev/zero >&2"].iter().map(|s| s.to_string()).collect();
        match super::subprocess(&argv, std::time::Duration::from_secs(10)) {
            super::Outcome::Ok(out) => assert_eq!(out.len(), 300_000),
            other => panic!("{other:?}"),
        }
    }

    fn sh(script: &str) -> Vec<String> {
        ["/bin/sh", "-c", script].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_failed_run_that_wrote_nothing_to_stderr_still_says_why() {
        // live 2026-10-16: the role gate refused every main-only job with exit 77 and its reason on stdout (--json), so the
        // history and the log said only "job mcp_reaper failed: "
        match super::subprocess(&sh(r#"echo '{"error":"refused for this role"}'; exit 77"#), std::time::Duration::from_secs(10)) {
            super::Outcome::Failed(d) => {
                assert!(d.contains("77"), "exit status in the detail: {d}");
                assert!(d.contains("refused for this role"), "stdout tail in the detail: {d}");
            }
            other => panic!("{other:?}"),
        }
        match super::subprocess(&sh("echo out; echo 'the real cause' >&2; exit 3"), std::time::Duration::from_secs(10)) {
            super::Outcome::Failed(d) => assert!(d.contains('3') && d.contains("the real cause"), "{d}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_run_killed_by_a_signal_names_the_signal() {
        match super::subprocess(&sh("kill -9 $$"), std::time::Duration::from_secs(10)) {
            super::Outcome::Failed(d) => assert!(d.contains('9') && !d.trim().is_empty(), "{d}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_failure_detail_is_never_empty() {
        for o in [super::Outcome::Failed(String::new()), super::Outcome::Failed("  \n".into())] {
            assert!(!o.detail().trim().is_empty(), "{o:?}");
        }
        assert!(!super::subprocess(&[], std::time::Duration::from_secs(1)).detail().trim().is_empty());
    }

    #[test]
    fn a_job_subprocess_does_not_inherit_the_spawning_sessions_role() {
        // the daemon inherits the environment of whichever hook started it; a job is the engine's own work, so the variables
        // the role detection reads are removed from its command (else a workspace child or subagent start refuses them all)
        let cmd = super::job_command(&sh("true")).unwrap();
        let removed: Vec<String> = cmd.get_envs().filter(|(_, v)| v.is_none()).map(|(k, _)| k.to_string_lossy().to_string()).collect();
        for key in ["roles.declared_env", "roles.branch_env"] {
            let name = defaults::text(key);
            assert!(removed.iter().any(|r| r == name), "{name} removed: {removed:?}");
        }
    }

    use super::*;

    fn spec(every: u64, catch_up_once: bool) -> JobSpec {
        JobSpec {
            name: "j".into(),
            kind: "engine".into(),
            action: "noop".into(),
            every_ms: every,
            cpu_periods: 1,
            every_key: String::new(),
            jitter_ms: 0,
            timeout_ms: 1000,
            retries: 2,
            backoff_ms: 100,
            backoff_max_ms: 150,
            cooldown_ms: 5000,
            catch_up_once,
            persist: true,
        }
    }

    #[test]
    fn a_job_is_due_at_its_time_and_not_before() {
        let s = spec(1000, true);
        let st = JobState { next_ms: 10_000, ..Default::default() };
        assert_eq!(decide(&s, &st, 9_999), Due::No);
        assert_eq!(decide(&s, &st, 10_000), Due::Run { due_ms: 10_000, catch_up: false });
        assert_eq!(decide(&s, &JobState { running: true, ..st.clone() }, 10_000), Due::No, "never overlaps itself");
        assert_eq!(decide(&s, &JobState { cooldown_until_ms: 20_000, ..st }, 15_000), Due::No, "cooling down");
    }

    #[test]
    fn many_missed_windows_catch_up_once_or_are_skipped() {
        let st = JobState { next_ms: 1_000, ..Default::default() };
        let once = spec(1000, true);
        let now = 1_000 + 50 * 1000; // fifty windows missed (the machine slept)
        assert_eq!(decide(&once, &st, now), Due::Run { due_ms: 1_000, catch_up: true });
        let next = next_after(&once, now);
        assert_eq!(next, now + 1000, "the next run is one interval after the catch-up, not after the missed time");
        assert_eq!(decide(&once, &JobState { next_ms: next, ..Default::default() }, now + 1), Due::No, "so it runs once, not fifty times");
        assert_eq!(decide(&spec(1000, false), &st, now), Due::Skip);
    }

    #[test]
    fn failures_back_off_then_cool_down() {
        let s = spec(10_000, true);
        let st = JobState { next_ms: 20_000, ..Default::default() };
        let a = after_failure(&s, &st, 10_000);
        assert_eq!((a.next_ms, a.failures), (10_100, 1), "first retry after backoff_ms");
        let b = after_failure(&s, &a, 10_100);
        assert_eq!((b.next_ms, b.failures), (10_100, 2), "keeps the earlier time when it is sooner");
        let b = after_failure(&s, &JobState { next_ms: 20_000, ..b }, 11_000);
        assert_eq!(b.failures, 0, "retries exhausted: counting starts afresh after the cooldown");
        assert_eq!((b.cooldown_until_ms, b.next_ms), (16_000, 20_000), "the cooldown never brings the next run forward");
    }

    #[test]
    fn jitter_stays_within_its_bound() {
        let mut s = spec(1000, true);
        s.jitter_ms = 50;
        for _ in 0..200 {
            let n = next_after(&s, 0);
            assert!((1000..1050).contains(&n), "{n}");
        }
    }

    #[test]
    fn shipped_jobs_parse_and_overrides_apply() {
        let d = crate::db::TempDir::new("sched-src");
        let p = d.0.join("schedules.json");
        std::fs::write(&p, r#"{"jobs": {"maintain": {"every_ms": 5000}, "probe": {"kind": "engine", "action": "noop", "every_ms": 100, "timeout_ms": 2000, "persist": true}, "evil": {"kind": "engine", "action": "rm -rf /", "every_ms": 1}, "backup": {"every_ms": 0}}}"#).unwrap();
        let jobs = FileSource { override_path: p, test_hooks: false }.jobs();
        let get = |n: &str| jobs.iter().find(|j| j.name == n).cloned();
        assert_eq!(get("maintain").unwrap().every_ms, 5000, "an override changes a shipped job");
        assert!(get("maintain").unwrap().persist && get("maintain").unwrap().catch_up_once, "and keeps its other fields");
        assert!(get("probe").is_some(), "a new job with a known action is added");
        assert!(get("evil").is_none(), "an unknown action is refused");
        assert!(get("backup").is_none(), "an explicit every_ms of 0 disables a job");
        assert!(get("spool_drain").is_some() && get("metrics_snapshot").is_some());
        let none = FileSource { override_path: d.0.join("missing.json"), test_hooks: false }.jobs();
        let backup = none.iter().find(|j| j.name == "backup").expect("listed, so the config can turn it on");
        assert_eq!(backup.every_ms, 0, "backups are off by default (schedule.backup_ms = 0)");
    }

    #[test]
    fn a_hung_subprocess_is_killed_at_its_timeout() {
        let t = Instant::now();
        let o = subprocess(&["sleep".to_string(), "30".to_string()], Duration::from_millis(150));
        assert_eq!(o, Outcome::Timeout);
        assert!(t.elapsed() < Duration::from_secs(5));
        assert_eq!(subprocess(&["true".to_string()], Duration::from_secs(5)), Outcome::Ok(String::new()));
        assert!(matches!(subprocess(&["false".to_string()], Duration::from_secs(5)), Outcome::Failed(_)));
    }

    #[test]
    fn agent_jobs_are_planned_not_failed() {
        let d = crate::db::TempDir::new("sched-agent");
        let p = d.0.join("schedules.json");
        std::fs::write(&p, r#"{"jobs": {"remind": {"kind": "agent", "action": "noop", "every_ms": 1000}}}"#).unwrap();
        let src = FileSource { override_path: p, test_hooks: false };
        let s = Scheduler::new(&src, None, Box::new(|_| Ok(String::new())), Box::new(PlannedDelivery), Box::new(|_, _, _| {}), Box::new(defaults::num));
        let spec = s.jobs().iter().find(|j| j.name == "remind").unwrap().clone();
        assert!(matches!(s.perform(&spec, &AtomicU64::new(0)), Outcome::Planned(_)));
    }

    #[test]
    fn a_panicking_job_clears_running_and_records_failure() {
        let d = crate::db::TempDir::new("sched-panic");
        let p = d.0.join("schedules.json");
        std::fs::write(&p, r#"{"jobs": {"probe": {"kind": "engine", "action": "noop", "every_ms": 1000, "timeout_ms": 2000, "retries": 1, "backoff_ms": 10, "backoff_max_ms": 10, "persist": false}}}"#).unwrap();
        let src = FileSource { override_path: p, test_hooks: false };
        let s = Scheduler::new(
            &src,
            None,
            Box::new(|_| std::panic::resume_unwind(Box::new("job panic"))),
            Box::new(PlannedDelivery),
            Box::new(|_, _, _| {}),
            Box::new(defaults::num),
        );
        let spec = s.jobs().iter().find(|j| j.name == "probe").unwrap().clone();
        lk(&s.state).insert(spec.name.clone(), JobState { next_ms: now_ms(), running: true, ..Default::default() });
        s.execute(&spec, now_ms(), 1, false);
        let st = lk(&s.state).get("probe").cloned().unwrap();
        assert!(!st.running, "panic boundary clears running");
        assert_eq!(st.failures, 1, "panic is recorded as a failed run with backoff");
        let last = lk(&s.last).get("probe").unwrap().result.clone();
        assert_eq!(last["status"], "failed");
        assert_eq!(last["detail"], defaults::text("msg.schedule_panic"));
    }

    #[test]
    fn only_the_first_of_a_run_of_equal_skips_is_new() {
        let src = FileSource { override_path: crate::db::TempDir::new("sched-skiplog").0.join("missing.json"), test_hooks: false };
        let s = Scheduler::new(&src, None, Box::new(|_| Ok(String::new())), Box::new(PlannedDelivery), Box::new(|_, _, _| {}), Box::new(defaults::num));
        let no_work = defaults::text("msg.schedule_no_work");
        assert!(s.skip_changed("j", "skipped", no_work), "a job with no recorded result logs its first skip");
        lk(&s.last).insert("j".into(), Last { finished: 1, result: json!({"status": "skipped", "detail": no_work}) });
        assert!(!s.skip_changed("j", "skipped", no_work), "the same skip again is a repeat");
        assert!(s.skip_changed("j", "skipped", "another reason"), "a new reason is logged");
        lk(&s.last).insert("j".into(), Last { finished: 2, result: json!({"status": "ok", "detail": ""}) });
        assert!(s.skip_changed("j", "skipped", no_work), "the first skip after a run is logged again");
        assert!(!log_repeat_skips(), "repeats stay out of the event log by default");
    }

    #[test]
    fn cpu_pressure_keeps_auto_rotate_running_and_releases_optional_work() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut s = probe_scheduler(
            "pressure",
            "{}",
            Box::new(move |action| {
                tx.send(action.to_owned()).unwrap();
                Ok(String::new())
            }),
        );
        // Exercise the shipped policies on the actual ticker, replacing only the external clear
        // with an in-process action. This must never address a real session.
        let jobs = &mut Arc::get_mut(&mut s).unwrap().jobs;
        jobs.retain(|j| matches!(j.name.as_str(), "auto_rotate" | "metrics_snapshot" | "devswarm_supervisor"));
        assert_eq!(jobs.len(), 3);
        jobs.iter_mut().find(|j| j.name == "auto_rotate").unwrap().action = "noop".into();
        let tick = || {
            let done = std::sync::atomic::AtomicBool::new(false);
            s.poke();
            s.run_ticker(&|| done.swap(true, SeqCst));
        };
        let due = || {
            for st in lk(&s.state).values_mut() {
                st.next_ms = now_ms();
            }
        };
        let supervisor = s.jobs.iter().find(|j| j.name == "devswarm_supervisor").unwrap();
        let previous = |age| {
            lk(&s.last).entry(supervisor.name.clone()).or_default().result = json!({"started_ms": now_ms() - age});
        };
        previous(supervisor.every_ms);
        due();
        s.backoff_for(60_000);
        tick();
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).as_deref(), Ok("noop"), "the clear cannot wait for CPU recovery");
        assert!(!lk(&s.state)["metrics_snapshot"].running);
        assert!(!lk(&s.state)[&supervisor.name].running);
        previous(supervisor.every_ms * supervisor.cpu_periods);
        s.backoff_for(60_000);
        tick();
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).as_deref(), Ok("devswarm_supervisor"));
        assert!(!lk(&s.last).contains_key("metrics_snapshot"));
        let start = Instant::now();
        while s.any_running() && start.elapsed() < Duration::from_secs(3) {
            std::thread::yield_now();
        }
        assert!(!s.any_running());
        lk(&s.pressure).until_ms = now_ms();
        assert!(s.cpu_pressure().is_none());
        due();
        tick();
        let mut actions: [String; 3] = std::array::from_fn(|_| rx.recv_timeout(Duration::from_secs(3)).unwrap());
        actions.sort();
        assert_eq!(actions, ["devswarm_supervisor", "metrics_snapshot", "noop"]);
    }

    #[test]
    fn cpu_backoff_renews_without_sliding_the_start_or_the_slower_jobs_due_time() {
        let src = FileSource { override_path: crate::db::TempDir::new("sched-backoff").0.join("missing.json"), test_hooks: false };
        let s = Scheduler::new(&src, None, Box::new(|_| Ok(String::new())), Box::new(PlannedDelivery), Box::new(|_, _, _| {}), Box::new(defaults::num));
        for (name, row) in FileSource::shipped() {
            assert!(row["cpu_periods"].is_u64(), "{name} needs an explicit pressure policy");
        }
        let before = now_ms();
        s.backoff_for(60_000);
        let first = s.list()["schedule_pressure"].clone();
        s.backoff_for(120_000);
        let renewed = s.cpu_pressure().unwrap();
        assert_eq!(first["since_ms"], renewed["since_ms"]);
        assert!(renewed["until_ms"].as_u64().unwrap() >= before + 120_000);
        let held = renewed["held_jobs"].as_array().unwrap();
        assert!(held.iter().any(|j| j == "metrics_snapshot"));
        assert!(!held.iter().any(|j| j == "backup" || j == "auto_rotate"));
        assert!(renewed["slowed_jobs"].as_array().unwrap().iter().any(|j| j == "devswarm_supervisor"));
        let job = s.jobs.iter().find(|j| j.name == "devswarm_supervisor").unwrap();
        assert!(job.cpu_periods > 1);
        assert_eq!(s.spaced_due(job, before), before);
        lk(&s.last).entry(job.name.clone()).or_default().result = json!({"started_ms":before});
        let due = before + job.every_ms * job.cpu_periods;
        assert_eq!(s.spaced_due(job, before), due);
        s.backoff_for(60_000);
        assert_eq!(s.spaced_due(job, before), due);
        assert_eq!(s.spaced_due(job, due + 1), due + 1);
    }

    #[test]
    fn a_skipped_window_does_not_make_a_short_job_sleep_through_the_next() {
        let d = crate::db::TempDir::new("sched-skip");
        let p = d.0.join("schedules.json");
        std::fs::write(&p, r#"{"jobs": {"spool_drain": {"every_ms": 0}, "metrics_snapshot": {"every_ms": 0}, "probe": {"kind": "engine", "action": "noop", "every_ms": 200, "timeout_ms": 2000, "catch_up": "skip", "persist": false}}}"#).unwrap();
        let src = FileSource { override_path: p, test_hooks: false };
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let r = runs.clone();
        let inproc: InProc = Box::new(move |action| {
            if action == "noop" {
                r.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(String::new())
        });
        let s = Arc::new(Scheduler::new(&src, None, inproc, Box::new(PlannedDelivery), Box::new(|_, _, _| {}), Box::new(defaults::num)));
        // the ticker was held up for longer than a whole interval: that window is missed and, with catch_up = skip, skipped
        lk(&s.state).get_mut("probe").unwrap().next_ms = now_ms().saturating_sub(2000);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (s2, stop2) = (s.clone(), stop.clone());
        let h = std::thread::spawn(move || s2.run_ticker(&|| stop2.load(std::sync::atomic::Ordering::SeqCst)));
        let t = Instant::now();
        while runs.load(std::sync::atomic::Ordering::SeqCst) == 0 && t.elapsed() < Duration::from_millis(3000) {
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        s.poke();
        h.join().unwrap();
        assert!(runs.load(std::sync::atomic::Ordering::SeqCst) > 0, "the job ran again after the skipped window, well inside the tick");
    }

    fn probe_scheduler(tag: &str, jobs: &str, inproc: InProc) -> Arc<Scheduler> {
        let d = crate::db::TempDir::new(tag);
        let p = d.0.join("schedules.json");
        std::fs::write(&p, jobs).unwrap();
        let src = FileSource { override_path: p, test_hooks: false };
        Arc::new(Scheduler::new(&src, None, inproc, Box::new(PlannedDelivery), Box::new(|_, _, _| {}), Box::new(defaults::num)))
    }

    #[test]
    fn a_run_records_the_cpu_it_used() {
        let s = probe_scheduler(
            "sched-cpu",
            r#"{"jobs": {"spool_drain": {"every_ms": 0}, "metrics_snapshot": {"every_ms": 0}, "probe": {"kind": "engine", "action": "noop", "every_ms": 1000, "timeout_ms": 5000, "persist": false}}}"#,
            Box::new(|_| {
                let t = crate::limits::thread_cpu_us();
                let mut x = 1u64;
                while crate::limits::thread_cpu_us() - t < 30_000 {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                }
                std::hint::black_box(x);
                Ok(String::new())
            }),
        );
        let told = Arc::new(AtomicU64::new(0));
        let t2 = told.clone();
        s.set_cpu_observer(Box::new(move |job, us| {
            assert_eq!(job, "probe");
            t2.store(us, SeqCst);
        }));
        let spec = s.jobs().iter().find(|j| j.name == "probe").unwrap().clone();
        lk(&s.state).insert(spec.name.clone(), JobState { next_ms: now_ms(), running: true, ..Default::default() });
        s.execute(&spec, now_ms(), 1, false);
        let last = lk(&s.last).get("probe").unwrap().result.clone();
        let us = last["cpu_us"].as_u64().expect("the run record carries cpu_us");
        assert!(us >= 30_000, "the helper thread's CPU is counted: {us}");
        assert_eq!(last["cpu_ms"].as_u64(), Some(us / 1000));
        assert_eq!(told.load(SeqCst), us, "the observer is told the same figure");
    }

    #[test]
    fn an_idle_gated_job_starts_no_thread_until_it_has_work() {
        let runs = Arc::new(AtomicU64::new(0));
        let r = runs.clone();
        let s = probe_scheduler(
            "sched-idle",
            r#"{"jobs": {"metrics_snapshot": {"every_ms": 0}, "spool_drain": {"every_ms": 500, "timeout_ms": 2000, "catch_up": "skip", "persist": false}}}"#,
            Box::new(move |action| {
                if action == "spool_drain" {
                    r.fetch_add(1, SeqCst);
                }
                Ok(String::new())
            }),
        );
        // Why 500 ms: the ticker skips (catch_up "skip") a window it wakes a whole interval late, and a timer wake on a loaded or
        // low-QoS thread is routinely tens of ms late, so a 20 ms interval was skipped window after window and never ran.
        // The observable is the GATE: the probe counts each evaluation (only a due window that would run reaches it; a skipped window
        // moves `next_ms` without evaluating it, so `next_ms` proves nothing about the gate).
        let (evals, evals_true) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let has_work = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (w, e, et) = (has_work.clone(), evals.clone(), evals_true.clone());
        s.set_work_probe(Box::new(move |_| {
            e.fetch_add(1, SeqCst);
            let work = w.load(SeqCst);
            if work {
                et.fetch_add(1, SeqCst);
            }
            work
        }));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (s2, stop2) = (s.clone(), stop.clone());
        let h = std::thread::spawn(move || s2.run_ticker(&|| stop2.load(SeqCst)));
        // two windows are judged idle by the gate with the spool empty; a deadline, not a sleep
        let t = Instant::now();
        while evals.load(SeqCst) < 2 {
            assert!(t.elapsed() < Duration::from_secs(15), "the gate was not evaluated twice: {}", evals.load(SeqCst));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(evals_true.load(SeqCst), 0, "the gate saw no work so far");
        assert_eq!(runs.load(SeqCst), 0, "no work: the job is never started");
        assert!(lk(&s.last).get("spool_drain").is_none(), "and leaves no run record");
        has_work.store(true, SeqCst);
        let t = Instant::now();
        while runs.load(SeqCst) == 0 && t.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, SeqCst);
        s.poke();
        h.join().unwrap();
        assert!(evals_true.load(SeqCst) > 0, "the gate was evaluated with work present");
        assert!(runs.load(SeqCst) > 0, "work appeared: the next window runs the drain");
    }

    #[test]
    fn a_job_outside_the_idle_gate_list_is_never_idle() {
        let s = probe_scheduler(
            "sched-gate",
            r#"{"jobs": {"probe": {"kind": "engine", "action": "noop", "every_ms": 1000, "persist": false}}}"#,
            Box::new(|_| Ok(String::new())),
        );
        let spec = s.jobs().iter().find(|j| j.name == "probe").unwrap().clone();
        assert!(!s.idle(&spec), "noop is not in schedule.idle_gate_actions");
    }

    #[test]
    fn schedule_run_runs_an_idle_gated_job_once_even_without_work() {
        let runs = Arc::new(AtomicU64::new(0));
        let r = runs.clone();
        let s = probe_scheduler(
            "sched-forced",
            r#"{"jobs": {"metrics_snapshot": {"every_ms": 0}, "spool_drain": {"every_ms": 3600000, "timeout_ms": 2000, "catch_up": "skip", "persist": false}}}"#,
            Box::new(move |action| {
                if action == "spool_drain" {
                    r.fetch_add(1, SeqCst);
                }
                Ok(String::new())
            }),
        );
        s.set_work_probe(Box::new(|_| false));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (s2, stop2) = (s.clone(), stop.clone());
        let h = std::thread::spawn(move || s2.run_ticker(&|| stop2.load(SeqCst)));
        let res = s.run_now("spool_drain");
        assert_eq!(res["status"], "ok", "the asked-for run happened and reported: {res}");
        assert_eq!(runs.load(SeqCst), 1);
        assert!(res["cpu_us"].is_u64(), "and carries its CPU: {res}");
        stop.store(true, SeqCst);
        s.poke();
        h.join().unwrap();
    }
}
