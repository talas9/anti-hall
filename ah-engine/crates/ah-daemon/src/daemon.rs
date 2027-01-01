//! The resident daemon: one per socket, guarded by an flock'd lock file next to it.
//!
//! Requests (one per connection; the client half-closes after writing), replies are always framed
//! (`frame.rs`):
//!   hook:     `V <client-version>\n<raw hook JSON>`  -> OK <hook output JSON, "" = nothing to say> | ERR | BUSY
//!   control:  `CTL ping|reload|stop|status`           -> OK
//!   project:  `P <cwd>\n<verb> <args>`                -> OK `<value>` | ERR   (state partitioned by project)
//!   dispatch: `D <client-version>\n<meta>\n<payload>`   -> OK `<check answers>` | ERR | BUSY   (D58)
//! A hook request from a NEWER client makes this daemon answer, drain queued connections, then exit,
//! so the client's next call cold-starts the new build.
//!
//! Threads: the accept loop (poll, no busy wait), `workers` request threads fed by a bounded queue
//! (overflow = BUSY), and a watchdog (heartbeats + RSS check) that turns a stall into a clean drain+exit.
use crate::config::Config;
use crate::defaults;
use crate::discard::Logged;
use crate::frame::{self, Kind};
use crate::health;
use crate::limits::{self, Buckets};
use crate::paths;
use crate::rules::RuleSet;
use crate::store::{KeyCache, Store};
use crate::telemetry::{self, Telemetry};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

mod watchdog_stack;

static HUP: AtomicBool = AtomicBool::new(false);
static TERM: AtomicBool = AtomicBool::new(false);
static INT: AtomicBool = AtomicBool::new(false);
/// The first drain was asked for by an outside SIGTERM (not by a stop request, a handoff or the idle timer).
static TERM_DRAIN: AtomicBool = AtomicBool::new(false);
/// The service manager started this daemon (start reason launchd or systemd): it exits the way its supervisor expects.
static SUPERVISED: AtomicBool = AtomicBool::new(false);
extern "C" fn on_hup(_: libc::c_int) {
    HUP.store(true, SeqCst);
}
extern "C" fn on_term(_: libc::c_int) {
    TERM.store(true, SeqCst);
}
extern "C" fn on_int(_: libc::c_int) {
    INT.store(true, SeqCst);
}

/// What to do after replying.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum After {
    /// Keep serving.
    Continue,
    /// Drain the queue and exit (handoff to a newer build, or a stop request).
    Exit,
}

/// What the daemon answers: the frame kind plus its body.
#[derive(Debug, PartialEq, Eq)]
pub enum Reply {
    /// Success; the body is the answer (empty means nothing to say).
    Ok(String),
    /// Shed under load; the client falls back to the Node hook.
    Busy,
    /// The request could not be evaluated; the client falls back to the Node hook.
    Err(String),
}

impl Reply {
    /// Encode as a length-framed, checksummed reply.
    pub fn frame(&self) -> Vec<u8> {
        match self {
            Reply::Ok(b) => frame::encode(Kind::Ok, b),
            Reply::Busy => frame::encode(Kind::Busy, ""),
            Reply::Err(b) => frame::encode(Kind::Err, b),
        }
    }
}

/// Counters surfaced by `status`.
#[derive(Default)]
pub struct Stats {
    /// Requests handled.
    pub requests: AtomicU64,
    /// Requests answered BUSY.
    pub busy: AtomicU64,
    /// Of `busy`: shed because the request queue was full.
    pub busy_queue: AtomicU64,
    /// Of `busy`: shed by the per-session rate limit.
    pub busy_session: AtomicU64,
    /// Of `busy`: shed by the per-project rate limit.
    pub busy_project: AtomicU64,
    /// Requests answered ERR.
    pub errors: AtomicU64,
    /// Evaluations cut off by the CPU budget.
    pub budget_trips: AtomicU64,
    /// Handler panics contained.
    pub panics: AtomicU64,
    /// Connections dropped because the peer uid was not ours.
    pub rejected: AtomicU64,
    /// Connections that closed without sending a byte: the launcher's liveness probe (connect only). Not requests: nothing is
    /// dispatched, answered or logged for them (a reply would only hit a closed pipe).
    pub probes: AtomicU64,
    /// Requests dropped unserved because their client had hung up before a worker took them (`daemon.skip_when_client_gone`).
    pub gone_skipped: AtomicU64,
}

/// Everything the request handler and the threads share.
pub struct Shared {
    /// The active config (D18): files layered over the shipped defaults, swapped atomically when they change.
    pub config: crate::cfgstore::ConfigStore,
    /// This build's version string, compared with each client's for handoff.
    pub own: String,
    /// The build version the hook client (ah-hook) last reported with a request.
    hook_version: RwLock<String>,
    hook_engine_min: RwLock<String>,
    compat_logged: AtomicBool,
    /// The plugin version read from the manifest of the loaded root, with the config version it was read at.
    plugin_version: Mutex<(u64, String)>,
    /// The active rule set; swapped whole on reload, so a request sees one consistent set.
    pub rules: RwLock<Arc<RuleSet>>,
    rules_path: Mutex<std::path::PathBuf>,
    seen: Mutex<u64>,
    sessions: Mutex<Buckets>,
    projects: Mutex<Buckets>,
    store: Store,
    keys: Mutex<KeyCache>,
    /// Counters.
    pub stats: Stats,
    /// #969: the priority queue of accepted connections, one FIFO lane per admission class (`overload.rs`).
    queue: Mutex<crate::overload::Queue<UnixStream>>,
    /// #969: the adaptive limit of the limited classes (`overload.aimd_*`).
    limiter: Mutex<crate::overload::Aimd>,
    /// #969: limited-class requests a worker is serving now.
    limited_running: AtomicUsize,
    /// Request load per minute (waits, in-flight, p95, sessions): does a call ever wait for another?
    pub load: crate::load::Load,
    cv: Condvar,
    /// Connections currently queued.
    pub depth: AtomicUsize,
    started: Instant,
    /// Result of applying the memory rlimit, for `status`.
    pub rlimit: String,
    /// Result of raising the open-file limit at start (`daemon.nofile`), for `status`.
    pub nofile: String,
    /// True once the daemon stopped taking new clients.
    pub draining: AtomicBool,
    /// The exit timer of a clean drain (`daemon.drain_max_ms`) is armed.
    drain_timer: AtomicBool,
    /// The drain reached the database close (everything queued is being committed): the exit timers wait for it.
    db_closing: AtomicBool,
    /// The database close finished.
    db_closed: AtomicBool,
    /// The exit timer of a forced drain (`daemon.drain_grace_ms`) is armed.
    forced_timer: AtomicBool,
    /// ms since `started` at the last accept-loop iteration
    loop_beat: AtomicU64,
    /// The accept loop has returned (a clean drain); the watchdog no longer judges it.
    loop_ended: AtomicBool,
    /// per worker: 0 = idle, else (ms since `started`) + 1 at its last progress on the current request (picked up, a check
    /// started or finished, the interpreter ran: [`crate::deadline::beat`]); the watchdog's stuck rule measures from it
    busy_since: Vec<Arc<AtomicU64>>,
    /// #969: per worker, the socket peer pid of the request it serves (0 = none known): the heartbeat's per-request progress
    /// (`files.heartbeat_peers`), so a waiting client judges the worker on ITS request, not the longest-silent one
    busy_peer: Vec<Arc<AtomicU64>>,
    /// Per worker: the request it serves and the wait it is inside, read when the watchdog finds it stuck (verbs and kinds only).
    busy_doing: Vec<Arc<Mutex<crate::deadline::Doing>>>,
    /// A rules/config reload the accept loop asked for is running on its own thread ([`reload_off_loop`]); the loop asks for no other
    /// until it ends.
    reloading: Arc<AtomicBool>,
    /// Held by every rules/config reload (the reload thread and `ctl reload` on a worker): one at a time, so two reloads never
    /// build from the same previous snapshot and an older read never overwrites a newer one.
    reload_gate: Mutex<()>,
    /// Tests: runs inside [`Shared::reload`] after the files were read, to land an edit mid-load.
    #[cfg(test)]
    mid_reload: Mutex<Option<Box<dyn Fn() + Send>>>,
    /// Tests (#969 load test): stands in for judging a request: given the request bytes and whether it runs in shed mode, how long
    /// its work takes (slept, so host load does not decide the result); the reply is an empty OK.
    #[cfg(test)]
    test_work: Mutex<Option<TestWork>>,
    stall_ms: AtomicU64,
    test_thread_panics: AtomicU64,
    /// CPU and memory against their budgets (`diagnostics.budget_*`), updated by the watchdog.
    budget: Mutex<crate::budget::State>,
    /// Last sampled resident set, KB.
    pub rss_kb: AtomicU64,
    /// Highest sampled resident set since start, KB.
    pub rss_peak_kb: AtomicU64,
    /// The RSS watchdog already started a drain for this process.
    rss_tripped: AtomicBool,
    /// ms since `started` when the last request was handled (idle exit, D7, compares against it).
    last_request: AtomicU64,
    /// Metrics and the impact ledger (D51, D52).
    pub telemetry: Telemetry,
    starts: u64,
    /// The databases, when they opened (D19); hooks never depend on them.
    pub db: Option<Arc<crate::db::Db>>,
    /// `ok`, or the error code that kept storage from opening, for `status`.
    pub storage: String,
    /// The scheduler, once `serve` started it (D33).
    pub sched: std::sync::OnceLock<Arc<crate::schedule::Scheduler>>,
    /// Test-only resident allocation held so the RSS watchdog can be exercised deterministically.
    test_alloc: Mutex<Vec<Vec<u8>>>,
}

/// The value of `name=<value>` in a space-separated argument string (empty when absent).
/// Keep a rollup reply under `budget` bytes: drop the oldest buckets until it fits (newest are the useful ones) and say so.
fn fit_rollups(v: &mut serde_json::Value, budget: usize) {
    let total = v["rollups"].as_array().map_or(0, Vec::len);
    let mut size = v.to_string().len();
    let mut dropped = 0;
    while size > budget && dropped < total {
        let Some(arr) = v["rollups"].as_array_mut() else { break };
        let drop_n = (arr.len() / 4).max(1).min(arr.len());
        arr.drain(..drop_n);
        dropped += drop_n;
        size = v.to_string().len();
    }
    if dropped > 0 {
        v["truncated"] = serde_json::json!(true);
        v["buckets_dropped"] = serde_json::json!(dropped);
    }
}

fn kv(args: &str, name: &str) -> String {
    args.split_whitespace().find_map(|w| w.strip_prefix(name).and_then(|r| r.strip_prefix('='))).unwrap_or("").to_string()
}

fn request_context(req: &[u8]) -> (String, String) {
    let text = String::from_utf8_lossy(req);
    let (head, body) = text.split_once('\n').unwrap_or((&text, ""));
    let request = head.split_whitespace().next().unwrap_or("").to_string();
    let event = if head.starts_with("V ") {
        serde_json::from_str::<serde_json::Value>(crate::reqenv::split_request(body).1)
            .ok()
            .and_then(|v| v.get("hook_event_name").or_else(|| v.get("hookEventName")).and_then(serde_json::Value::as_str).map(str::to_string))
            .unwrap_or_default()
    } else {
        String::new()
    };
    (request, event)
}

/// The event-log line of a stuck worker: which worker, how long without progress, the request it served and the wait it was in.
fn stuck_detail(i: usize, doing: &crate::deadline::Doing, silent_ms: u64, stack: Option<&Path>) -> String {
    let wait = match doing.wait {
        Some((label, "")) => label.to_owned(),
        Some((label, kind)) => format!("{label} {kind}"),
        None => defaults::text("msg.stuck_wait_none").to_string(),
    };
    let request = defaults::render("msg.request_label", &[("kind", &doing.kind), ("what", &doing.what)]);
    let unknown = defaults::text_if_shipped("msg.stuck_unknown").unwrap_or_default();
    let cpu = |v: Option<u64>| v.map_or_else(|| unknown.to_string(), |v| v.to_string());
    let trip = doing.cpu.read_us();
    defaults::render(
        "msg.log_stuck",
        &[
            ("i", &i),
            ("request", &request),
            ("wait", &wait),
            ("ms", &silent_ms),
            ("id", &doing.request_id),
            ("client_id", &doing.attempt.map_or_else(|| unknown.to_string(), |a| a.id())),
            ("retry", &doing.attempt.map_or_else(|| unknown.to_string(), |a| a.retry.to_string())),
            ("check", &doing.check.unwrap_or(unknown)),
            ("host", &doing.host.unwrap_or(unknown)),
            ("beat_cpu", &cpu(doing.cpu.beat_us)),
            ("trip_cpu", &cpu(trip)),
            ("stack", &stack.and_then(Path::to_str).unwrap_or(unknown)),
        ],
    )
}

/// The verb of a control request (`CTL <verb> ...`), empty for any other request: the verb only, never its arguments.
fn control_verb(req: &[u8]) -> String {
    let text = String::from_utf8_lossy(req);
    let head = text.split('\n').next().unwrap_or("");
    head.strip_prefix("CTL ").and_then(|c| c.split_whitespace().next()).unwrap_or("").to_string()
}

/// Tests (#969): the stand-in for judging a request, see `Shared::test_work`.
#[cfg(test)]
type TestWork = fn(&[u8], bool) -> Duration;

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// #969: the admission state: on/off, the adaptive limit of the limited classes (usable, fractional, bounds), how many of them run,
    /// whether shed mode is on at the limit floor, and the queued requests per class.
    fn overload_json(&self) -> serde_json::Value {
        let workers = self.busy_since.len();
        let lim = lk(&self.limiter).clone();
        let by_rank = lk(&self.queue).by_rank();
        let queued: serde_json::Map<String, serde_json::Value> =
            crate::overload::classes().iter().enumerate().map(|(r, c)| ((*c).to_string(), serde_json::json!(by_rank.get(r).copied().unwrap_or(0)))).collect();
        serde_json::json!({
            "enabled": crate::overload::enabled(),
            "limit": lim.limit(workers),
            "limit_raw": (lim.raw() * 1000.0).round() / 1000.0,
            "limit_min": crate::overload::Aimd::min(),
            "limit_max": crate::overload::Aimd::max(workers),
            "limited_running": self.limited_running.load(SeqCst),
            "shed_floor": crate::overload::enabled() && lim.at_floor(workers),
            "queued": queued,
        })
    }

    /// Build the shared state for a daemon with these limits, rules and rules-file path.
    pub fn new(cfg: Config, own: &str, rules: RuleSet, rules_path: std::path::PathBuf) -> Shared {
        let workers = cfg.workers;
        Shared {
            sessions: Mutex::new(Buckets::new(cfg.session_rps, cfg.session_burst)),
            projects: Mutex::new(Buckets::new(cfg.project_rps, cfg.project_burst)),
            config: crate::cfgstore::ConfigStore::fixed(cfg),
            own: own.to_string(),
            hook_version: RwLock::new(String::new()),
            hook_engine_min: RwLock::new(String::new()),
            compat_logged: AtomicBool::new(false),
            plugin_version: Mutex::new((0, String::new())),
            rules: RwLock::new(Arc::new(rules)),
            seen: Mutex::new(crate::layers::host_fingerprint(&rules_path, defaults::env_var("rules").is_some())),
            rules_path: Mutex::new(rules_path),
            store: Store::new(None),
            keys: Mutex::new(KeyCache::default()),
            stats: Stats::default(),
            queue: Mutex::new(crate::overload::Queue::default()),
            limiter: Mutex::new(crate::overload::Aimd::new(workers)),
            limited_running: AtomicUsize::new(0),
            load: crate::load::Load::new(),
            cv: Condvar::new(),
            depth: AtomicUsize::new(0),
            started: Instant::now(),
            rlimit: "off".into(),
            nofile: "off".into(),
            draining: AtomicBool::new(false),
            drain_timer: AtomicBool::new(false),
            db_closing: AtomicBool::new(false),
            db_closed: AtomicBool::new(false),
            forced_timer: AtomicBool::new(false),
            loop_beat: AtomicU64::new(0),
            loop_ended: AtomicBool::new(false),
            busy_since: (0..workers).map(|_| Arc::new(AtomicU64::new(0))).collect(),
            busy_peer: (0..workers).map(|_| Arc::new(AtomicU64::new(0))).collect(),
            busy_doing: (0..workers).map(|_| Arc::new(Mutex::new(crate::deadline::Doing::default()))).collect(),
            reloading: Arc::new(AtomicBool::new(false)),
            reload_gate: Mutex::new(()),
            #[cfg(test)]
            mid_reload: Mutex::new(None),
            #[cfg(test)]
            test_work: Mutex::new(None),
            stall_ms: AtomicU64::new(0),
            test_thread_panics: AtomicU64::new(0),
            budget: Mutex::new(crate::budget::State::default()),
            rss_kb: AtomicU64::new(0),
            rss_peak_kb: AtomicU64::new(0),
            rss_tripped: AtomicBool::new(false),
            last_request: AtomicU64::new(0),
            telemetry: Telemetry::new(),
            starts: 0,
            db: None,
            storage: defaults::text("msg.storage_off").to_string(),
            sched: std::sync::OnceLock::new(),
            test_alloc: Mutex::new(Vec::new()),
        }
    }

    /// The active config snapshot. A request takes it once and uses it throughout, so it sees one version entirely.
    pub fn cfg(&self) -> Arc<crate::cfgstore::Snapshot> {
        self.config.snapshot()
    }

    /// Re-read the config files (`ctl reload`, or the watcher once a change has settled) and apply new rate limits.
    fn reload_config(&self) -> crate::cfgstore::Reload {
        let r = self.config.reload();
        crate::memstat::configure_measure_from_defaults(); // the per-call memory knobs follow the reloaded defaults
        if let crate::cfgstore::Reload::DefaultsInvalid(code) = &r {
            // the shipped defaults were rejected (a missing key among the reasons): the previous snapshot keeps serving, checks that
            // need the new settings cannot run
            crate::failopen::note(defaults::text("fail_open.reason_missing_key"), defaults::text("fail_open.check_none"), code);
        }
        self.sync_limits();
        r
    }

    /// Give the rate-limit buckets the active config's rates.
    fn sync_limits(&self) {
        let c = self.cfg();
        lk(&self.sessions).set_rate(c.session_rps, c.session_burst);
        lk(&self.projects).set_rate(c.project_rps, c.project_burst);
        self.telemetry.set_enabled(c.effective.boolean("telemetry.enabled"));
        crate::obs::profile::apply_config(&c.effective.text("diagnostics.profile"));
    }

    /// Keep impact events (and, through later layers, project state) in `db` instead of memory.
    pub fn attach_db(&mut self, db: Arc<crate::db::Db>) {
        self.telemetry = Telemetry::with_store(Box::new(crate::storage::SqliteStore::new(db.clone())));
        self.telemetry.restore_metrics(); // counters and histograms continue from the last snapshot (D51)
        self.sync_limits(); // telemetry.enabled from the active config
        self.storage = defaults::text("msg.storage_ok").to_string();
        self.store = Store::new(Some(db.clone()));
        self.db = Some(db);
    }

    fn ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// The `metrics` control verb: `check=<name>` narrows to one check's series; `rollup=<resolution>` (with
    /// `since=<seconds>`) returns stored rollups instead. Live gauges are refreshed first.
    fn metrics_json(&self, args: &str) -> serde_json::Value {
        let rollup = kv(args, "rollup");
        if !rollup.is_empty() {
            let since_s: u64 = kv(args, "since").parse().unwrap_or(0);
            let since = if since_s == 0 { 0 } else { health::now_ms().saturating_sub(since_s.saturating_mul(1000)) };
            let mut v = self.telemetry.rollups_json(&rollup, since);
            fit_rollups(&mut v, defaults::num("telemetry.rollup_reply_max_bytes") as usize);
            return v;
        }
        let check = kv(args, "check");
        let mut gauges = vec![
            ("rss_kb", limits::rss_kb() as f64),
            ("queue_depth", self.depth.load(SeqCst) as f64),
            ("uptime_s", self.started.elapsed().as_secs() as f64),
            ("recorder_queue_depth", crate::dispatch::recorders::depth() as f64),
        ];
        let gs = crate::gate::global().stats();
        gauges.extend([
            ("inject_gate_sessions", gs.sessions as f64),
            ("inject_gate_slots", gs.slots as f64),
            ("inject_gate_bytes", gs.bytes as f64),
            ("inject_gate_evictions", gs.evictions as f64),
        ]);
        if let Some(db) = &self.db {
            let t = lk(&db.mem.kv);
            gauges.extend([
                ("tier_items", t.len() as f64),
                ("tier_bytes", t.bytes() as f64),
                ("tier_hits", t.hits as f64),
                ("tier_misses", t.misses as f64),
                ("tier_evictions", t.evictions as f64),
                ("tier_expired", t.expired as f64),
                ("bus_published", db.mem.bus.published.load(SeqCst) as f64),
                ("bus_dropped", db.mem.bus.dropped.load(SeqCst) as f64),
                ("db_commits", db.mem.commits.load(SeqCst) as f64),
                ("db_writes", db.mem.writes.load(SeqCst) as f64),
            ]);
            drop(t);
            let sizes = crate::maintain::sizes(db.dir());
            let size = |k: &str| sizes[k].as_u64().unwrap_or(0) as f64;
            let (runs, last) = db.read(|c| Ok(crate::maintain::stats(c))).unwrap_or((0, 0));
            gauges.extend([
                ("db_hot_bytes", size("hot_bytes")),
                ("db_hot_wal_bytes", size("hot_wal_bytes")),
                ("db_archive_bytes", size("archive_bytes")),
                ("db_archive_wal_bytes", size("archive_wal_bytes")),
                ("maintain_runs", runs as f64),
                ("maintain_last_ms", last as f64),
            ]);
        }
        self.telemetry.metrics_json(&check, &gauges)
    }

    /// The `diag` control verb: one read-only report over state the daemon already keeps (the topics are `diagnostics.diag_topics`).
    fn diag_json(&self, topic: &str) -> serde_json::Value {
        let cfg = self.cfg();
        match topic {
            "cpu" => serde_json::json!({
                "cpu_s": (limits::process_cpu_secs() * 1000.0).round() / 1000.0,
                "cpu": cpu_json(&self.telemetry),
                "budget": lk(&self.budget).report(cfg.effective.num("diagnostics.budget_cpu_pct"), cfg.effective.num("diagnostics.budget_mem_mb")),
                "profile": crate::obs::profile::status(),
            }),
            "mem" => self.memory_with_ledger(),
            "threads" => crate::threads::snapshot_json(),
            "hooks" => {
                serde_json::json!({"summary": self.telemetry.headline(), "phases": phases_json(&self.telemetry), "handback": crate::obs::counters::snapshot()})
            }
            "mesh" => {
                let reply = crate::dswire::cli::ctl("");
                serde_json::from_str(&reply).unwrap_or_else(|_| serde_json::json!({"status": reply}))
            }
            "jev" => self.telemetry.with_metrics(|m| {
                let snap = m.snapshot("");
                let keep = |k: &str| {
                    snap.get(k)
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter(|r| r.get("name").and_then(serde_json::Value::as_str).is_some_and(|n| n.starts_with("jev")))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                serde_json::json!({"counters": keep("counters"), "histograms": keep("histograms")})
            }),
            "trace" => serde_json::json!({"running": true, "entries": crate::obs::trace::snapshot()}),
            other => crate::obs::diagverbs::local(other, "")
                .unwrap_or_else(|| serde_json::json!({"error": defaults::render("msg.obs_diag_unknown", &[("topic", &other)])})),
        }
    }

    /// The `impact` control verb: `kind=<kind>`, `project=<hash>`, `recent=<n>`.
    fn impact_json(&self, args: &str) -> serde_json::Value {
        let filter = crate::storage::ImpactFilter { kind: kv(args, "kind"), project: kv(args, "project") };
        let recent = kv(args, "recent").parse().unwrap_or(defaults::num("telemetry.recent_default") as usize);
        self.telemetry.impact_json_in(&filter, recent, &kv(args, "window"))
    }

    /// The `telemetry` control verb: `summary` or `events [kind=<k>] [limit=<n>]`, each with `window=<7d>`.
    fn telemetry_json(&self, args: &str) -> serde_json::Value {
        let sub = args.split_whitespace().next().unwrap_or("summary");
        if sub == defaults::text("delivery.report_verb") {
            return self.telemetry.funnel_json(&kv(args, "by"), &kv(args, "window"));
        }
        let limit = kv(args, "limit").parse().unwrap_or(defaults::num("telemetry.recent_default") as usize);
        self.telemetry.telemetry_json(sub, &kv(args, "window"), &kv(args, "kind"), limit)
    }

    /// Re-read the rules file; a file that fails to parse keeps the previous rules.
    fn reload(&self) {
        let path = lk(&self.rules_path).clone();
        let explicit = defaults::env_var("rules").is_some();
        // stamped BEFORE the read: an edit that lands while the files are read differs from it, so the next check reloads again
        let before = crate::layers::host_fingerprint(&path, explicit);
        // the shipped file and the user's layers over it (layers.rs); a bad user file is ignored with a notice, the shipped rules stay
        let loaded = crate::layers::load_host_rules(&path, explicit);
        #[cfg(test)]
        if let Some(f) = lk(&self.mid_reload).as_ref() {
            f();
        }
        if let Ok((r, _)) = loaded {
            *self.rules.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(r);
        }
        *lk(&self.seen) = before;
    }

    /// The memory breakdown: the live heap against RSS, and the size of every long-lived in-memory structure, so a growing
    /// one is named by `status --memory` and by the line logged when the RSS cap trips. The peak is the highest live heap
    /// since the previous report.
    pub fn memory(&self) -> serde_json::Value {
        let heap = crate::memstat::heap();
        crate::memstat::reset_peak();
        serde_json::json!({
            "rss_kb": limits::rss_kb(),
            "footprint_kb": limits::footprint_kb(),
            "mem_metric": defaults::text("daemon.mem_metric"),
            "mem_kb": limits::mem_kb(),
            "allocator": crate::memstat::active_allocator().as_str(),
            "allocator_config": self.cfg().effective.text("diagnostics.allocator"),
            "allocator_stats": crate::memdiag::allocator_stats(),
            "sqlite_global_allocator": crate::sqlalloc::routed(),
            "heap_live_kb": heap.live / 1024,
            "heap_peak_kb": heap.peak / 1024,
            "allocs": heap.allocs,
            "budgets": crate::mem::global().snapshot(),
            "components": {
                "guard_state_entries": crate::checks::guardkit::state::entries(),
                "hookcfg_session_counters": crate::hookcfg::session::global().len(),
                "rate_buckets_sessions": lk(&self.sessions).len(),
                "rate_buckets_projects": lk(&self.projects).len(),
                "project_key_cache": lk(&self.keys).len(),
                "jev_lanes": crate::jev::shared::lane_count(),
                "queued_connections": self.depth.load(SeqCst),
                "workers": self.busy_since.len(),
                "dswire_workspaces": crate::dswire::global().map_or(0, |w| w.rt.current().workspaces.len()),
                "dswire_edge_log": crate::dswire::global().map_or(0, |w| w.rt.edge_log_len()),
                "threads": crate::threads::snapshot().len(),
            },
        })
    }

    /// [`memory`](Self::memory) plus the live ledger (`status --memory`): the footprint, the C-library zones and the Rust heap
    /// against the named holders. Kept out of `memory()` itself, which the debug sampler also calls.
    fn memory_with_ledger(&self) -> serde_json::Value {
        let mut m = self.memory();
        let ledger = crate::memdiag::live_ledger(m.get("budgets").unwrap_or(&serde_json::Value::Null));
        if let Some(o) = m.as_object_mut() {
            o.insert("ledger".into(), ledger);
            o.insert("regex".into(), crate::script::regex_diag());
            o.insert("leak".into(), crate::mem::leak::status());
        }
        m
    }

    /// The memory breakdown as one short `key=value` line for the event log (which cuts a line at `health.event_text_max`).
    fn memory_line(&self) -> String {
        let m = self.memory();
        let mut parts: Vec<String> = ["rss_kb", "heap_live_kb", "heap_peak_kb", "allocs"].iter().map(|k| format!("{k}={}", m[k])).collect();
        if let Some(c) = m["components"].as_object() {
            parts.extend(c.iter().map(|(k, v)| format!("{k}={v}")));
        }
        // registered holders that hold anything now (a transient scan included), so the line names more than the components
        if let Some(h) = m["budgets"]["holders"].as_array() {
            parts.extend(
                h.iter()
                    .filter(|h| h["bytes"].as_u64().is_some_and(|b| b > 0))
                    .map(|h| format!("mem_{}={}", h["name"].as_str().unwrap_or_default(), h["bytes"])),
            );
        }
        parts.join(" ")
    }

    /// The `daemon` health snapshot event: resident set against its cap, restarts, the degraded flag, queue and worker load, and
    /// saturation. Numbers only (the fields are declared in `telemetry.fields`).
    pub fn health_event(&self) -> crate::telemetry::event::Event {
        let cfg = self.cfg();
        let load = self.load.report(health::now_ms());
        let degraded =
            health::overall_degraded(&health::summary(), crate::failopen::state(crate::failopen::window().0) != defaults::text("fail_open.state_ok"));
        let busy = self.busy_since.iter().filter(|b| b.load(SeqCst) != 0).count() as u64;
        let (cpu_permille, budget_mask) = {
            let b = lk(&self.budget);
            (b.cpu_permille(), b.mask())
        };
        crate::telemetry::emit::daemon_snapshot(
            degraded,
            &[
                ("rss_kb", limits::rss_kb()),
                ("rss_cap_kb", cfg.rss_cap_kb),
                ("cpu_permille", cpu_permille),
                ("budget_breach", budget_mask),
                ("heap_live_kb", crate::memstat::heap().live / 1024),
                ("restarts", self.starts.saturating_sub(1)),
                ("queue_depth", self.depth.load(SeqCst) as u64),
                ("queue_cap", cfg.queue as u64),
                ("workers", cfg.workers as u64),
                ("busy", busy),
                ("saturated", u64::from(load["saturated"].as_bool().unwrap_or(false))),
                ("peak_in_flight", load["peak_in_flight"].as_u64().unwrap_or(0)),
                ("max_wait_us", load["max_wait_us"].as_u64().unwrap_or(0)),
            ],
        )
    }

    /// Remember the build version the hook client reported in the request environment.
    fn note_hook_version(&self, env: &crate::reqenv::RequestEnv) {
        if let Some(m) = env.get(defaults::text("env.hook_engine_min")).filter(|v| !v.is_empty())
            && self.hook_engine_min.read().unwrap_or_else(|e| e.into_inner()).as_str() != m
        {
            *self.hook_engine_min.write().unwrap_or_else(|e| e.into_inner()) = m.to_string();
        }
        let Some(v) = env.get(defaults::text("env.hook_version")).filter(|v| !v.is_empty()) else { return };
        if self.hook_version.read().unwrap_or_else(|e| e.into_inner()).as_str() != v {
            *self.hook_version.write().unwrap_or_else(|e| e.into_inner()) = v.to_string();
        }
    }

    /// The compatibility of the plugin, engine and hook client versions this daemon can see (`compat` in status and pulse). The first
    /// mismatch is written to the engine log once; nothing is ever blocked.
    fn compat(&self) -> serde_json::Value {
        let hook = self.hook_version.read().unwrap_or_else(|e| e.into_inner()).clone();
        let min = self.hook_engine_min.read().unwrap_or_else(|e| e.into_inner()).clone();
        let report = crate::compat::report(&self.plugin_version(), &hook, &min, "");
        if report["ok"] == false && !self.compat_logged.swap(true, SeqCst) {
            let lines = crate::compat::mismatches(&report).join(defaults::text("compat.log_join"));
            eprintln!("{}", defaults::render("compat.msg_logged", &[("detail", &lines)]));
        }
        report
    }

    /// The version in the manifest of the plugin root the daemon loaded its files from, re-read only when the config changed.
    fn plugin_version(&self) -> String {
        let at = self.config.snapshot().version;
        let mut c = lk(&self.plugin_version);
        if c.0 != at || c.1.is_empty() {
            let text = defaults::root().and_then(|r| std::fs::read_to_string(r.join(defaults::text("migrate.plugin_manifest"))).ok());
            let v = text
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|j| j.get("version").and_then(serde_json::Value::as_str).map(str::to_string));
            *c = (at, v.unwrap_or_default());
        }
        c.1.clone()
    }

    /// The vital signs for `CTL pulse` (src/web/pulse.rs): atomics and the active config snapshot only.
    pub fn pulse_json(&self) -> serde_json::Value {
        let mut pulse = crate::web::pulse::build(&crate::web::pulse::Inputs {
            version: &self.own,
            plugin_version: &self.plugin_version(),
            hook_version: &self.hook_version.read().unwrap_or_else(|e| e.into_inner()),
            uptime_s: self.started.elapsed().as_secs(),
            rss_kb: limits::rss_kb(),
            footprint_kb: limits::footprint_kb(),
            cpu_s: limits::process_cpu_secs(),
            requests: self.stats.requests.load(SeqCst),
            busy_replies: self.stats.busy.load(SeqCst),
            slow_replies: SLOW_REPLIES.load(SeqCst),
            errors: self.stats.errors.load(SeqCst),
            panics: self.stats.panics.load(SeqCst),
            queue_depth: self.depth.load(SeqCst) as u64,
            workers: self.busy_since.len() as u64,
            budget_mask: lk(&self.budget).mask(),
            restarts: self.starts.saturating_sub(1),
            config_version: self.config.snapshot().version,
        });
        let leak = crate::mem::leak::status();
        pulse["leak"] = serde_json::json!({"state": leak["state"], "slope_mb_per_h": leak["slope_mb_per_h"], "top": leak["top"]});
        pulse["compat"] = self.compat();
        pulse
    }

    fn status(&self) -> String {
        let rss_now = limits::rss_kb();
        let rules = self.rules.read().unwrap_or_else(|e| e.into_inner()).clone();
        let cfg = self.cfg();
        let b = health::breaker_remaining();
        let c = health::crashloop_remaining();
        let gs = crate::gate::global().stats();
        // one flag for `degraded` and `health.degraded`: the health summary's own reasons or an unhealthy fail-open window
        let mut health_summary = health::summary();
        let (fo_n, fo_top) = crate::failopen::window();
        let fo_unhealthy = crate::failopen::state(fo_n) != defaults::text("fail_open.state_ok");
        health::add_fail_open_reason(&mut health_summary, fo_unhealthy.then_some((fo_n, fo_top)));
        let degraded = health::overall_degraded(&health_summary, fo_unhealthy);
        health_summary["degraded"] = serde_json::Value::Bool(degraded);
        let mut v = serde_json::json!({
            "running": true,
            "pid": std::process::id(),
            "version": self.own,
            "plugin_version": self.plugin_version(),
            "hook_version": self.hook_version.read().unwrap_or_else(|e| e.into_inner()).as_str(),
            "compat": self.compat(),
            "uptime_s": self.started.elapsed().as_secs(),
            "rss_kb": rss_now,
            "footprint_kb": limits::footprint_kb(),
            "mem_metric": defaults::text("daemon.mem_metric"),
            "mem_kb": limits::mem_kb(),
            "allocator": crate::memstat::active_allocator().as_str(),
            "allocator_config": self.cfg().effective.text("diagnostics.allocator"),
            "rss_peak_kb": self.rss_peak_kb.fetch_max(rss_now, SeqCst).max(rss_now),
            "memory": self.memory_with_ledger(),
            "load": self.load.report(health::now_ms()),
            "health": health_summary,
            "cpu_s": (limits::process_cpu_secs() * 1000.0).round() / 1000.0,
            "queue_depth": self.depth.load(SeqCst),
            "queue_cap": cfg.queue,
            "workers": cfg.workers,
            "overload": self.overload_json(),
            "idle_exit_s": cfg.idle_exit.map(|d| d.as_secs()),
            "requests": self.stats.requests.load(SeqCst),
            "busy_replies": self.stats.busy.load(SeqCst),
            "busy_by_reason": {
                defaults::text("busy_reason.queue"): self.stats.busy_queue.load(SeqCst),
                defaults::text("busy_reason.session"): self.stats.busy_session.load(SeqCst),
                defaults::text("busy_reason.project"): self.stats.busy_project.load(SeqCst),
            },
            "bucket_untracked": crate::limits::bucket_untracked(),
            "errors": self.stats.errors.load(SeqCst),
            "budget_trips": self.stats.budget_trips.load(SeqCst),
            "panics": self.stats.panics.load(SeqCst),
            "reply_write_errors": REPLY_WRITE_ERRORS.load(SeqCst),
            "accept_errors": ACCEPT_ERRORS.load(SeqCst),
            "slow_replies": SLOW_REPLIES.load(SeqCst),
            "rejected_peers": self.stats.rejected.load(SeqCst),
            "probes": self.stats.probes.load(SeqCst),
            "gone_skipped": self.stats.gone_skipped.load(SeqCst),
            "served": self.stats.requests.load(SeqCst).saturating_sub(self.stats.gone_skipped.load(SeqCst)),
            "starts": self.starts,
            "restarts": self.starts.saturating_sub(1),
            "breaker": b.map_or("closed".to_string(), |d| defaults::render("msg.state_open", &[("secs", &(d.as_secs() + 1))])),
            "crashloop": c.map_or("clear".to_string(), |d| defaults::render("msg.state_stopped", &[("secs", &(d.as_secs() + 1))])),
            "rules": {"version": rules.version, "count": rules.rules.len(), "fingerprint": format!("{:016x}", rules.fingerprint())},
            "summary": self.telemetry.headline(),
            "phases": phases_json(&self.telemetry),
            "cpu": cpu_json(&self.telemetry),
            "wire": self.telemetry.with_metrics(|m| {
                let c = |k: &str| m.counter("wire_events", &[("kind", defaults::text(k))]);
                serde_json::json!({
                    "acked": c("wire.kind_acked"), "delivered": c("wire.kind_delivered"), "retries": c("wire.kind_retry"),
                    "abandoned": c("wire.kind_abandoned"), "ack_timeouts": c("wire.kind_ack_timeout"),
                })
            }),
            "fail_open": crate::failopen::status(&self.telemetry),
            // token waste by category (GH #884): events and tokens of every waste_* category this daemon has counted
            defaults::raw("agent_waste.status_words").str_field("key"): crate::agents::waste::status_block(&self.telemetry),
            // answers a request's checks did not give (a guard's is the one to watch): THIS daemon, apart from the lifetime counts
            "answers_dropped": serde_json::json!({
                "this_daemon": crate::budget::dropped_this_daemon(),
                "lifetime": self.telemetry.with_metrics(|m| m.snapshot("")["counters"].as_array().cloned().unwrap_or_default().into_iter()
                    .filter(|c| c["name"] == "answers_dropped")
                    .map(|c| serde_json::json!({"event": c["labels"]["event"], "kind": c["labels"]["kind"], "reason": c["labels"]["reason"], "count": c["value"]}))
                    .collect::<Vec<_>>()),
            }),
            // blocks a guard repeated for the same session inside the repeat window (THIS daemon), by guard: the agent kept retrying
            "repeat_blocks": crate::learn::repeat_blocks(),
            "degraded": degraded,
            "mem_limit": self.rlimit,
            "fds": limits::fd_status(&self.nofile),
            "malloc_stack_logging": cfg.malloc_stack_logging,
            "storage": self.storage,
            "rss_cap_kb": cfg.rss_cap_kb,
            "budget": lk(&self.budget).report(cfg.effective.num("diagnostics.budget_cpu_pct"), cfg.effective.num("diagnostics.budget_mem_mb")),
            "debug": crate::debug::stats(),
            "delivery": crate::delivery::status(&self.telemetry),
            "inject_gate": {"sessions": gs.sessions, "slots": gs.slots, "bytes": gs.bytes, "evictions": gs.evictions,
                "max_sessions": defaults::num("inject_gate.max_sessions"), "max_slots": defaults::num("inject_gate.max_slots")},
            "config": {"version": cfg.version, "pending_restart": cfg.pending_restart, "last_error": cfg.last_error, "skipped": cfg.skipped.rows},
            "profile": crate::obs::profile::status(),
        });
        if let (Some(m), Some(pressure)) = (v.as_object_mut(), self.sched.get().and_then(|s| s.cpu_pressure())) {
            m.insert("schedule_pressure".to_string(), pressure);
        }
        // the hand-back and accounting counters (the daemon's own plus every other process's journal)
        if let (Some(m), Some(o)) = (v.as_object_mut(), crate::obs::counters::snapshot().as_object()) {
            m.extend(o.clone());
        }
        // the engine currency job's last result (live commit, branch tip, file digests); absent while the job is off
        if let (Some(m), Some(c)) = (v.as_object_mut(), crate::currency::last()) {
            m.insert("currency".to_string(), c);
        }
        v.to_string()
    }
}

/// The latency of each phase of a hook call by event: `{event: {phase: {count, p50_us, p95_us, max_us}}}` (the client's connect,
/// request-to-ACK and ACK-to-response, the daemon's queue wait, judging and delivery, the launcher's startup), and the time of each
/// check apart under `checks`. Quantiles come from the metrics' HdrHistograms (within `telemetry.hdr_sigfig` digits).
pub fn phases_json(t: &crate::telemetry::Telemetry) -> serde_json::Value {
    let snap = t.with_metrics(|m| m.snapshot(""));
    let mut out = serde_json::Map::new();
    let mut checks = serde_json::Map::new();
    let field = |h: &serde_json::Value, k: &str| h.get(k).cloned().unwrap_or(serde_json::Value::Null);
    let label = |h: &serde_json::Value, k: &str| h.get("labels").and_then(|l| l.get(k)).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
    for h in snap.get("histograms").and_then(serde_json::Value::as_array).into_iter().flatten() {
        let row = serde_json::json!({"count": field(h, "count"), "p50_us": field(h, "p50_us"), "p95_us": field(h, "p95_us"), "p99_us": field(h, "p99_us"), "max_us": field(h, "max_us"), "exact_count": field(h, "exact_count")});
        match h.get("name").and_then(serde_json::Value::as_str) {
            Some("hook_phase_us") => {
                let (event, phase) = (label(h, "event"), label(h, "phase"));
                out.entry(event).or_insert_with(|| serde_json::json!({})).as_object_mut().map(|o| o.insert(phase, row));
            }
            Some("check_latency_us") => {
                let c = checks.entry(label(h, "check")).or_insert_with(|| serde_json::json!({}));
                if let (Some(o), Some(r)) = (c.as_object_mut(), row.as_object()) {
                    o.extend(r.iter().map(|(k, v)| (k.clone(), v.clone())));
                }
            }
            // the bytes one call of the check allocated / grew the heap by (`diagnostics.check_mem`), next to its latency
            Some(n @ ("check_mem_peak_bytes" | "check_mem_alloc_bytes")) => {
                let key = n.trim_start_matches("check_").trim_end_matches("_bytes");
                let row =
                    serde_json::json!({"count": field(h, "count"), "p50": field(h, "p50_bytes"), "p95": field(h, "p95_bytes"), "max": field(h, "max_bytes")});
                let c = checks.entry(label(h, "check")).or_insert_with(|| serde_json::json!({}));
                if let Some(o) = c.as_object_mut() {
                    o.insert(key.to_string(), row);
                }
            }
            _ => {}
        }
    }
    for c in snap.get("counters").and_then(serde_json::Value::as_array).into_iter().flatten() {
        let key = match c.get("name").and_then(serde_json::Value::as_str) {
            Some("check_mem_retained_bytes") => "mem_retained_bytes",
            Some("check_cpu_us") => "cpu_us_total",
            _ => continue,
        };
        if let Some(o) = checks.entry(label(c, "check")).or_insert_with(|| serde_json::json!({})).as_object_mut() {
            o.insert(key.to_string(), field(c, "value"));
        }
    }
    // CPU per call = total / calls (the latency histogram's count is the number of calls)
    for row in checks.values_mut().filter_map(serde_json::Value::as_object_mut) {
        if let (Some(total), Some(calls)) = (row.get("cpu_us_total").and_then(serde_json::Value::as_u64), row.get("count").and_then(serde_json::Value::as_u64))
        {
            row.insert("cpu_us_per_call".to_string(), serde_json::json!(total.checked_div(calls).unwrap_or(0)));
        }
    }
    out.insert("checks".to_string(), serde_json::Value::Object(checks));
    serde_json::Value::Object(out)
}

thread_local! {
    /// The socket peer of the request this thread is serving ([`serve_conn`] sets it, the request parse takes it).
    static REQUEST_PEER: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    /// The start time of [`REQUEST_PEER`], read as [`serve_conn`] took up the connection, before the request was read (a later
    /// owner of a reused pid has another start time).
    static REQUEST_PEER_START: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// #969: this worker's slot of [`Shared::busy_peer`] (set by [`worker`]).
    static PEER_SLOT: std::cell::RefCell<Option<Arc<AtomicU64>>> = const { std::cell::RefCell::new(None) };
}

/// Where the engine's CPU goes, for `status --json`: `by_event` (hook calls and the checks' CPU per hook event) and `top_checks`
/// (the `telemetry.top_checks` checks that spent the most CPU, with calls and CPU per call).
pub fn cpu_json(t: &crate::telemetry::Telemetry) -> serde_json::Value {
    let snap = t.with_metrics(|m| m.snapshot(""));
    let label = |c: &serde_json::Value, k: &str| c.get("labels").and_then(|l| l.get(k)).and_then(serde_json::Value::as_str).unwrap_or_default().to_string();
    let value = |c: &serde_json::Value| c.get("value").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let mut by_event = std::collections::BTreeMap::<String, (u64, u64)>::new();
    let (mut cpu, mut calls) = (std::collections::BTreeMap::<String, u64>::new(), std::collections::BTreeMap::<String, u64>::new());
    for c in snap.get("counters").and_then(serde_json::Value::as_array).into_iter().flatten() {
        match c.get("name").and_then(serde_json::Value::as_str) {
            Some("hook_calls") => by_event.entry(label(c, "event")).or_default().0 += value(c),
            Some("event_check_cpu_us") => by_event.entry(label(c, "event")).or_default().1 += value(c),
            Some("check_cpu_us") => *cpu.entry(label(c, "check")).or_default() += value(c),
            Some("check_calls") => *calls.entry(label(c, "check")).or_default() += value(c),
            _ => {}
        }
    }
    let mut top: Vec<(String, u64)> = cpu.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let top: Vec<serde_json::Value> = top
        .into_iter()
        .take(defaults::num("telemetry.top_checks") as usize)
        .map(|(check, total)| {
            let n = calls.get(&check).copied().unwrap_or(0);
            serde_json::json!({"check": check, "calls": n, "cpu_us_total": total, "cpu_us_per_call": total.checked_div(n).unwrap_or(0)})
        })
        .collect();
    let by_event: serde_json::Map<String, serde_json::Value> =
        by_event.into_iter().map(|(e, (n, us))| (e, serde_json::json!({"calls": n, "cpu_us_total": us}))).collect();
    serde_json::json!({"by_event": by_event, "top_checks": top})
}

/// Pure-ish request handler (no socket I/O) so it is unit-testable.
pub fn handle_request(req: &[u8], sh: &Shared) -> (Reply, After) {
    handle_request_with(req, sh, &sh.cfg())
}

/// `handle_request` under one config snapshot, so a request that spans several reads of the config sees a single version.
pub fn handle_request_with(req: &[u8], sh: &Shared, cfg: &crate::cfgstore::Snapshot) -> (Reply, After) {
    sh.stats.requests.fetch_add(1, SeqCst);
    sh.telemetry.request();
    sh.last_request.store(sh.ms(), SeqCst);
    let text = String::from_utf8_lossy(req);
    let (head, body) = text.split_once('\n').unwrap_or((&text, ""));
    if let Some(v) = head.strip_prefix("V ") {
        let (env, payload) = crate::reqenv::split_request(body);
        // 0 = a daemon request whose sender the socket did not name: ancestry walks must not start at the daemon itself
        let env = env.with_peer_pid(Some(REQUEST_PEER.with(|c| c.take()).unwrap_or(0)));
        if let Some(root) = crate::bootstrap::ROOT_ENVS.iter().find_map(|n| env.get(n)) {
            sh.config.offer_root(root, &|| {
                let p: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
                let field = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("-").to_string();
                root_request(&field("hook_event_name"), &field("session_id"), env.peer_pid())
            });
        }
        sh.note_hook_version(&env);
        let reply = hook(payload, &env, sh, cfg);
        let newer = crate::component_cmp(v.trim(), &sh.own) == std::cmp::Ordering::Greater;
        return (reply, if newer { After::Exit } else { After::Continue });
    }
    if let Some(v) = head.strip_prefix("D ") {
        // owner force: the grant a check mints is bound to the harness process of this request's sender (the socket peer)
        crate::ownerforce::set_request_peer(REQUEST_PEER.with(std::cell::Cell::get));
        let reply = dispatch(body, sh, cfg);
        crate::ownerforce::set_request_peer(None);
        let newer = crate::component_cmp(v.trim(), &sh.own) == std::cmp::Ordering::Greater;
        return (reply, if newer { After::Exit } else { After::Continue });
    }
    if let Some(v) = head.strip_prefix("G ") {
        let reply = inject_gate(body, sh);
        let newer = crate::component_cmp(v.trim(), &sh.own) == std::cmp::Ordering::Greater;
        return (reply, if newer { After::Exit } else { After::Continue });
    }
    if let Some(cwd) = head.strip_prefix("P ") {
        return (project_op(cwd.trim(), body, sh), After::Continue);
    }
    let ctl = head.strip_prefix("CTL ").map(str::trim);
    let (verb, args) = ctl.map(|c| c.split_once(' ').unwrap_or((c, ""))).unwrap_or(("", ""));
    if let Some(reply) = ctl.and_then(|_| crate::web::dispatch(verb, args)) {
        return (Reply::Ok(reply), After::Continue);
    }
    if ctl.is_some() && verb == defaults::text("owner_force.ctl_verb") {
        // the command line asks for its grant: the harness process is the socket peer's, never something the request says
        crate::ownerforce::set_request_peer(REQUEST_PEER.with(std::cell::Cell::get));
        let answer = crate::ownerforce::ctl_answer(args);
        crate::ownerforce::set_request_peer(None);
        return (Reply::Ok(answer.into()), After::Continue);
    }
    if ctl.is_some() && verb == defaults::text("primary_proof.ctl_verb") {
        // the lineage Primary proof (#1141): the caller is the socket peer, never something the request says
        // the peer as it was when the request was accepted: its pid and start time (a pid reused since names another process)
        let peer = REQUEST_PEER.with(std::cell::Cell::get).zip(REQUEST_PEER_START.with(std::cell::Cell::get));
        let answer = crate::primproof::ctl_answer(args, peer);
        return (Reply::Ok(answer), After::Continue);
    }
    match ctl.map(|_| verb) {
        Some("metrics") => (Reply::Ok(sh.metrics_json(args).to_string()), After::Continue),
        Some("impact") => (Reply::Ok(sh.impact_json(args).to_string()), After::Continue),
        Some("schedule") => (Reply::Ok(schedule_ctl(sh, args).to_string()), After::Continue),
        Some("devswarm") => (Reply::Ok(crate::dswire::cli::ctl(args)), After::Continue),
        Some("pulse") => (Reply::Ok(sh.pulse_json().to_string()), After::Continue),
        Some("gate") => (Reply::Ok(crate::gate::global().report().to_string()), After::Continue),
        Some("telemetry") => (Reply::Ok(sh.telemetry_json(args).to_string()), After::Continue),
        Some("profile") => (Reply::Ok(crate::obs::profile::ctl(args)), After::Continue),
        Some("diag") => (Reply::Ok(sh.diag_json(args.trim()).to_string()), After::Continue),
        Some("ping") => (Reply::Ok(format!("pong {} {}", sh.own, std::process::id())), After::Continue),
        Some("reload") => {
            let _one = lk(&sh.reload_gate); // never beside the reload thread
            sh.reload();
            sh.reload_config();
            let cfg = sh.cfg();
            // A rejected edit kept the previous layers. Report its error alone,
            // without repeating a cold skip from the active snapshot.
            let detail = cfg.last_error.clone().or_else(|| cfg.skipped.summary());
            (Reply::Ok(detail.unwrap_or_else(|| "ok".into())), After::Continue)
        }
        Some("config") => (Reply::Ok(sh.config.report().to_string()), After::Continue),
        Some("stop") => (Reply::Ok("ok".into()), After::Exit),
        Some("status") => (Reply::Ok(sh.status()), After::Continue),
        Some(v) if v == defaults::text("diagnostics.threads_ctl") => (Reply::Ok(crate::threads::snapshot_json().to_string()), After::Continue),
        Some(_) if cfg.test_hooks => test_verb(ctl.unwrap_or(""), sh),
        _ => (Reply::Err(defaults::text("msg.reply_unknown_request").into()), After::Continue),
    }
}

/// Verbs that exist only to test the watchdog and panic containment (`AH_ENGINE_TEST_HOOKS=1`).
fn test_verb(t: &str, sh: &Shared) -> (Reply, After) {
    let (verb, arg) = t.split_once(' ').unwrap_or((t, ""));
    let ms: u64 = arg.trim().parse().unwrap_or(0);
    match verb {
        "sleep" => std::thread::sleep(Duration::from_millis(ms)), // ms comes from the test caller, not a tunable
        "stall" => sh.stall_ms.store(ms, SeqCst),
        "alloc" => lk(&sh.test_alloc).push(vec![0xA5; ms.saturating_mul(1024) as usize]),
        "thread_panic" => sh.test_thread_panics.store(ms, SeqCst),
        "panic" => std::panic::resume_unwind(Box::new(defaults::text("msg.reply_test_panic").to_string())),
        _ => return (Reply::Err(defaults::text("msg.reply_unknown_request").into()), After::Continue),
    }
    (Reply::Ok("ok".into()), After::Continue)
}

fn project_key(sh: &Shared, cwd: &str) -> String {
    let _step = crate::deadline::waiting(defaults::text("daemon.step_project"), "");
    lk(&sh.keys).key(cwd)
}

/// Feeds what a hook evaluation did into the daemon's telemetry for one project.
struct DaemonObserver<'a> {
    t: &'a Telemetry,
    project: &'a str,
    /// The hook event being served (telemetry labels every check and rule with it).
    event: &'a str,
    /// Whose call is being served (blocks are recorded with it).
    who: telemetry::Who,
}

pub(crate) use crate::hookcfg::combine::block_text_of;

/// What a check that just finished read and noted (task #66 step 0): its transcript bytes and latency by transcript size class,
/// and the counted events it noted (a kept-walk hit or the reason it missed).
pub fn observe_check_cost_in(t: &Telemetry, event: &str, check: &str, micros: u64) {
    let bytes = crate::load::take_check_scan();
    let cpu = crate::load::take_check_cpu();
    let mem = crate::load::take_check_mem();
    let scan_peak = crate::transcript::scan::take_peak();
    let notes = crate::load::take_counts();
    let size = crate::load::size_bucket(crate::load::transcript_size());
    if crate::obs::profile::active() {
        crate::obs::profile::span(&crate::obs::profile::Span {
            event,
            check,
            wall_us: micros,
            cpu_us: cpu,
            alloc_bytes: mem.map_or(0, |d| d.alloc),
            peak_bytes: mem.map_or(0, |d| d.peak),
        });
    }
    t.with_metrics(|m| {
        if let Some(store) = crate::transcript::store::global_if_started() {
            store.publish(m);
        }
        crate::memstat::note_burst_sampled();
        static BURSTS_PUBLISHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seen = crate::memstat::bursts();
        let was = BURSTS_PUBLISHED.swap(seen, std::sync::atomic::Ordering::Relaxed);
        if seen > was {
            m.add("heap_burst_total", &[], seen - was);
        }
        let l = [("check", check), ("size", size.as_str())];
        m.add("check_bytes_read", &l, bytes);
        m.add("check_cpu_us", &[("check", check)], cpu);
        m.add("event_check_cpu_us", &[("event", event)], cpu);
        if let Some(d) = mem {
            m.observe_bytes("check_mem_peak_bytes", &[("check", check)], d.peak);
            m.observe_bytes("check_mem_alloc_bytes", &[("check", check)], d.alloc);
            if d.retained > 0 {
                m.add("check_mem_retained_bytes", &[("check", check)], d.retained as u64);
            }
        }
        if scan_peak > 0 {
            m.observe_bytes("transcript_scan_peak_bytes", &[("check", check)], scan_peak);
        }
        m.observe("check_latency_by_size_us", &l, micros);
        for (metric, label, value) in notes {
            m.inc(metric, &[(label, value)]);
        }
    });
}

impl crate::hookio::Observer for DaemonObserver<'_> {
    fn check(&self, check: &str, rule_id: &str, verdict: &crate::checks::Verdict, micros: u64) {
        crate::memdiag::note_check(check);
        observe_check_cost_in(self.t, self.event, check, micros);
        crate::obs::trace::push("check", check, telemetry::decision_name(verdict), micros);
        crate::web::decisions::push(self.event, check, rule_id, "", verdict, micros);
        if matches!(verdict, crate::checks::Verdict::Defer) {
            crate::obs::counters::handback_why(crate::obs::counters::Handback::Abandoned, &format!("check:{check}"), rule_id);
        }
        self.t.observe_check_who(self.event, check, rule_id, verdict, micros, self.project, &self.who);
    }

    fn rule(&self, rule_id: &str, action: crate::rules::Action) {
        self.t.observe_rule_in(self.event, rule_id, action, self.project);
    }

    fn route(&self, check: &str, event: &str, route: &crate::checks::RouteMeta) {
        use crate::telemetry::event::{Delegate, Event, Extras, Kind, Outcome, Route, RouteOutcome, Token};
        let outcome = if route.delegate { RouteOutcome::Deny } else { RouteOutcome::parse(&route.outcome).unwrap_or(RouteOutcome::Advise) };
        let ev = Event {
            ts_ms: crate::health::now_ms(),
            kind: Kind::Route,
            h: Token::sanitize(check),
            e: Token::sanitize(event),
            o: if route.delegate || route.blocked {
                Outcome::Block
            } else if outcome == RouteOutcome::Allow {
                Outcome::Allow
            } else {
                Outcome::Advise
            },
            ms: 0,
            ib: 0,
            extras: Extras::Route(Route {
                requested_model: Token::sanitize(&route.requested_model),
                parent_model: Token::sanitize(&route.parent_model),
                task_class: Token::sanitize(&route.task_class),
                recommended_tier: Token::sanitize(&route.recommended_tier),
                selected_model: Token::sanitize(&route.selected_model),
                outcome,
                spawn_key: Token::sanitize(&route.spawn_key),
            }),
        };
        self.t.route(ev, self.project);
        if route.delegate {
            self.t.event(Event {
                ts_ms: crate::health::now_ms(),
                kind: Kind::Delegate,
                h: Token::sanitize(check),
                e: Token::sanitize(event),
                o: Outcome::Block,
                ms: 0,
                ib: 0,
                extras: Extras::Delegate(Delegate {
                    spawn_key: Token::sanitize(&route.spawn_key),
                    requested_model: Token::sanitize(&route.requested_model),
                    selected_model: Token::sanitize(&route.selected_model),
                    task_class: Token::sanitize(&route.task_class),
                }),
            });
        }
    }
}

/// How a hook reply ended for telemetry (D78): its outcome and the bytes it injects into model context. A block injects
/// nothing the model reads as context; an advisory, warning or context reply injects its whole body.
fn reply_outcome(r: &Reply) -> (crate::telemetry::event::Outcome, u64) {
    use crate::telemetry::event::Outcome;
    match r {
        Reply::Busy => (Outcome::Skip, 0),
        Reply::Err(_) => (Outcome::Defer, 0),
        Reply::Ok(out) if out.is_empty() => (Outcome::Allow, 0),
        Reply::Ok(out) if out.starts_with(crate::hookio::EXIT2) => (Outcome::Block, 0),
        Reply::Ok(out) => {
            let v: serde_json::Value = serde_json::from_str(out).unwrap_or_default();
            let denied = v.pointer("/hookSpecificOutput/permissionDecision").and_then(|d| d.as_str()) == Some("deny")
                || v.get("decision").and_then(|d| d.as_str()) == Some("block");
            if denied { (Outcome::Block, 0) } else { (Outcome::Advise, out.len() as u64) }
        }
    }
}

fn cpu_budget(cfg: &Config) -> (u64, u64) {
    (limits::thread_cpu_us(), cfg.eval_budget_us)
}

fn over_cpu_budget(start: u64, budget: u64) -> bool {
    budget > 0 && limits::thread_cpu_us().saturating_sub(start) > budget
}

/// The SOFT cpu budget: the request used more thread CPU than `daemon.eval_soft_us`. Only logged and counted; the checks that ran
/// keep their answers.
fn note_cpu_soft(sh: &Shared, start: u64, cfg: &Config) {
    let used = limits::thread_cpu_us().saturating_sub(start);
    if cfg.eval_soft_us > 0 && used > cfg.eval_soft_us {
        sh.telemetry.with_metrics(|m| m.inc("budget_soft", &[]));
        let detail = defaults::render("msg.log_budget_soft", &[("used_us", &used), ("soft_us", &cfg.eval_soft_us), ("hard_us", &cfg.eval_budget_us)]);
        health::log_event("budget_soft", "-", &detail);
    }
}

fn record_budget_trip(sh: &Shared, project: &str, detail: &str) {
    sh.stats.budget_trips.fetch_add(1, SeqCst);
    sh.telemetry.with_metrics(|m| m.inc("budget_trips", &[]));
    sh.telemetry.fallback("budget", project);
    health::log_event("budget", "-", detail);
    crate::obs::trace::dump(defaults::text("diagnostics.trace_reason_cpu"));
}

/// Why a request was shed (answered BUSY).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BusyWhy {
    /// The request queue was full.
    Queue,
    /// The per-session rate limit.
    Session,
    /// The per-project rate limit.
    Project,
}

/// The rate limit that sheds this request, if any. Both limiters are consulted in the same order as before (session, then
/// project, the project one only when the session one passed), so a shed request charges exactly the buckets it did.
fn rate_limited(sh: &Shared, session: &str, pkey: &str) -> Option<BusyWhy> {
    if !lk(&sh.sessions).allow(session) {
        Some(BusyWhy::Session)
    } else if !lk(&sh.projects).allow(pkey) {
        Some(BusyWhy::Project)
    } else {
        None
    }
}

/// Count one shed request under its reason (`status` -> `busy_by_reason`), and say the reason in the daemon log.
fn note_busy_reason(sh: &Shared, why: BusyWhy) {
    let (counter, key) = match why {
        BusyWhy::Queue => (&sh.stats.busy_queue, "busy_reason.queue"),
        BusyWhy::Session => (&sh.stats.busy_session, "busy_reason.session"),
        BusyWhy::Project => (&sh.stats.busy_project, "busy_reason.project"),
    };
    let n = counter.fetch_add(1, SeqCst) + 1;
    if n == 1 || n.is_power_of_two() {
        crate::health::log_event(defaults::text("busy_reason.log_kind"), defaults::text(key), &defaults::render("busy_reason.log_detail", &[("count", &n)]));
    }
}

fn hook(body: &str, env: &crate::reqenv::RequestEnv, sh: &Shared, cfg: &Config) -> Reply {
    let started = Instant::now();
    let Ok(p) = serde_json::from_str::<serde_json::Value>(body) else {
        sh.stats.errors.fetch_add(1, SeqCst);
        sh.telemetry.with_metrics(|m| m.inc("errors", &[]));
        sh.telemetry.fallback("malformed", "");
        sh.telemetry.record_hook(defaults::text("telemetry.no_event_label"), crate::telemetry::event::Outcome::Error, started.elapsed().as_micros() as u64, 0);
        return Reply::Err(defaults::text("msg.reply_malformed").into());
    };
    let session = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("-");
    crate::load::note_request(crate::hookio::event_of(&p).unwrap_or(""), p.get("session_id").and_then(|v| v.as_str()));
    crate::memdiag::note_payload(&p);
    let pkey = project_key(sh, p.get("cwd").and_then(|v| v.as_str()).unwrap_or("/"));
    let phash = telemetry::project_hash(&pkey);
    crate::ghrt::note_cwd(&sh.config.snapshot().effective, p.get("cwd").and_then(|v| v.as_str()).unwrap_or(""));
    if let Some(why) = rate_limited(sh, session, &pkey) {
        sh.stats.busy.fetch_add(1, SeqCst);
        note_busy_reason(sh, why);
        sh.telemetry.with_metrics(|m| m.inc("busy_replies", &[]));
        sh.telemetry.fallback("busy", &phash);
        sh.telemetry.record_hook(
            crate::hookio::event_of(&p).unwrap_or(defaults::text("telemetry.no_event_label")),
            crate::telemetry::event::Outcome::Skip,
            started.elapsed().as_micros() as u64,
            0,
        );
        return Reply::Busy;
    }
    crate::script::set_call(&p);
    let rules = sh.rules.read().unwrap_or_else(|e| e.into_inner()).clone();
    let rules = crate::layers::rules_for(p.get("cwd").and_then(|v| v.as_str()).unwrap_or(""), &rules); // the project's rules, tighten-only
    let (start, budget) = cpu_budget(cfg);
    let over = move || over_cpu_budget(start, budget);
    let event = crate::hookio::event_of(&p).unwrap_or(defaults::text("telemetry.no_event_label"));
    let obs = DaemonObserver { t: &sh.telemetry, project: &phash, event, who: telemetry::Who::of(&p) };
    let reply = match crate::hookio::respond_observed(&p, &rules, &over, &obs, env) {
        Ok(out) if out == crate::hookio::FALLBACK => Reply::Err(defaults::text("msg.reply_defer").into()),
        Ok(out) => Reply::Ok(out),
        Err(_) => {
            record_budget_trip(sh, &phash, defaults::text("msg.log_budget"));
            Reply::Err(defaults::text("msg.reply_budget").into())
        }
    };
    note_cpu_soft(sh, start, cfg);
    let micros = started.elapsed().as_micros() as u64;
    sh.telemetry.observe_hook(crate::hookio::event_of(&p).unwrap_or(""), micros);
    let (outcome, injected) = reply_outcome(&reply);
    sh.telemetry.record_hook(event, outcome, micros, injected);
    reply
}

/// `D <client-version>\n<meta JSON>\n<payload>`: the built-in checks of one event's dispatch table (D58), under the
/// same rate limits and telemetry as a hook request. The reply lists each check's answer; the client runs the rest.
/// Owner force: a typed prompt (an event of `owner_force.prompt_events` whose prompt is no notice turn: not a wake, a task
/// notification, a teammate, another session's message or Orca mail, and not a message Orca's store says no person typed,
/// `promptorigin`) is the owner's consent for its session, recorded in daemon memory only,
/// bound to the harness process of the request's sender, and only when the payload names the event it was sent for and the sender
/// resolves as the main session or a harness's Primary (`ownerforce::record_consent`; the request environment carries the socket peer).
fn owner_consent(meta: &crate::dispatch::native::Meta, p: &serde_json::Value) {
    let _step = crate::deadline::waiting(defaults::text("daemon.step_consent"), "");
    // every turn boundary of a session (a prompt of any kind, a stop, a session start) is marked first: a prompt recorded before it
    // is no longer the session's current turn (chain-of-command's owner lift reads only the current one)
    if defaults::list("owner_force.turn_events").contains(&meta.event.as_str())
        && let Some(session) = p.get("session_id").and_then(|v| v.as_str())
    {
        crate::ownerforce::note_turn(session);
    }
    if !defaults::list("owner_force.prompt_events").contains(&meta.event.as_str()) {
        return;
    }
    let (Some(session), Some(prompt)) = (p.get("session_id").and_then(|v| v.as_str()), p.get("prompt").and_then(|v| v.as_str())) else { return };
    if session.is_empty() {
        return;
    }
    if let Some(why) = not_typed(&meta.event, &meta.env, p, crate::health::now_ms()) {
        crate::metrics::bump("owner_force_refused", &[("reason", defaults::text(why))]);
        return;
    }
    crate::ownerforce::record_consent(&meta.event, &meta.env, p, session, prompt);
}

/// Why a prompt event is not the owner typing (the `owner_force.reason_*` key), `None` when it may be: a notice turn
/// (`notice_turn.kinds`, Orca mail included), or, under Orca, a message Orca's own store says no person typed (#1259, #1450: `agent send`
/// text has no header; the store check fails closed, `promptorigin`).
fn not_typed(event: &str, env: &crate::reqenv::RequestEnv, p: &serde_json::Value, now_ms: u64) -> Option<&'static str> {
    if crate::dispatch::notice::kind_of(event, p).is_some() {
        return Some("owner_force.reason_notice_turn");
    }
    if crate::promptorigin::agent_turn(env, p, now_ms) {
        return Some("owner_force.reason_agent_turn");
    }
    None
}

#[cfg(test)]
mod not_typed_tests {
    use super::not_typed;
    use serde_json::json;

    /// #1259 wiring: Orca mail is a notice turn, and an Orca chat whose store says no person admitted the prompt is refused; a typed
    /// prompt (store row 1) and a prompt outside Orca stay consent.
    #[test]
    fn owner_consent_refuses_orca_mail_and_an_agent_admitted_prompt() {
        crate::defaults::init().unwrap();
        let ev = "UserPromptSubmit";
        let now: u64 = 1_796_390_378_004;
        let dir = crate::testtmp::path(format!("ah-not-typed-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a stale scratch directory
        std::fs::create_dir_all(&dir).unwrap();
        let c = rusqlite::Connection::open(dir.join(crate::defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("CREATE TABLE journal_submission_attempts (session_id TEXT, current INTEGER, submitted_at INTEGER, admitted_personal INTEGER, admission_body_json TEXT, provider_item_id TEXT, epoch TEXT NOT NULL DEFAULT 'e1');").unwrap();
        // the live shape: the store keeps the text, no id the hook carries (the provider item id is empty at hook time)
        for (chat, first, last) in [("chat-a", "agent", "owner"), ("chat-b", "owner", "agent")] {
            for (who, delay) in [(first, 30), (last, 10)] {
                let mut body = json!({"blocks": [{"type": "text", "text": format!("{who} words")}]});
                if who == "owner" {
                    body["typedBy"] = json!({"by": "host"});
                }
                c.execute(
                    "INSERT INTO journal_submission_attempts (session_id, current, submitted_at, admitted_personal, admission_body_json, provider_item_id) VALUES (?1, 1, ?2, 1, ?3, NULL)",
                    rusqlite::params![chat, now as i64 - delay, body.to_string()],
                )
                .unwrap();
            }
        }
        drop(c);
        let env = |chat: &str| {
            crate::reqenv::RequestEnv::from_pairs([
                (crate::defaults::text("owner_force.origin_db_session_env"), chat),
                (crate::defaults::text("owner_force.origin_db_dir_env"), dir.to_str().unwrap()),
                ("HOME", "/nonexistent-home"),
            ])
        };
        let typed = json!({"prompt":"please update the engine"});
        for chat in ["chat-a", "chat-b"] {
            let forwarded = env(chat);
            assert!(forwarded.get(crate::defaults::text("owner_force.origin_db_dir_env")).is_some());
            assert_eq!(not_typed(ev, &forwarded, &typed, now), Some("owner_force.reason_agent_turn"), "no such message");
            // whichever of the two came first, each is judged by its own text; the hook's prompt id matches nothing in the store
            let hook = |text: &str| json!({"prompt": text, "session_id": "claude-session", "prompt_id": "hook-prompt-id"});
            assert_eq!(not_typed(ev, &forwarded, &hook("agent words"), now), Some("owner_force.reason_agent_turn"));
            assert_eq!(not_typed(ev, &forwarded, &hook("owner words"), now), None);
        }
        let mail = json!({"prompt": "──── From: ORCA_SESSION_ID:A (orca_session_id:a) (status) ────\nSubject: x\nbody"});
        assert_eq!(not_typed(ev, &env("chat-b"), &mail, now), Some("owner_force.reason_notice_turn"), "mail is a notice turn");
        for order in ["Continue from the handover at /x/HANDOVER.md", "anti-hall: this session was cleared at its context point. Continue"] {
            assert_eq!(
                not_typed(ev, &env("chat-b"), &json!({"prompt": order}), now),
                Some("owner_force.reason_notice_turn"),
                "the engine's own order: {order}"
            );
        }
        let plain = crate::reqenv::RequestEnv::from_pairs([("HOME", "/nonexistent-home")]);
        assert_eq!(not_typed(ev, &plain, &typed, now), None, "outside Orca nothing changes");
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup of a scratch directory
    }
}

/// Owner force: log why the mailbox notice of a grant could not be posted (the engine log line of the grant is already written).
fn owner_force_notice_failed(why: &str, cwd: &str) {
    let detail = defaults::render("owner_force.msg_notice_failed", &[("why", &why), ("cwd", &cwd)]);
    crate::health::log_event(defaults::text("owner_force.log_kind"), defaults::text("owner_force.code_notice_failed"), &detail);
}

/// Whose mailbox gets the notice of a grant: the account's home, or why nobody's (T-1245). A daemon beside the account's own engine
/// ([`paths::other_engine`]) posts nothing there; one whose state directory was moved for good is the account's only engine and does.
/// `forbidden` is the real home in a test build, which never posts into it.
fn notice_home(home: Option<std::path::PathBuf>, forbidden: Option<&Path>, owner: &Path, state: &Path) -> Result<std::path::PathBuf, String> {
    let home = home.ok_or_else(|| defaults::text("owner_force.notice_no_home").to_string())?;
    if forbidden.is_some_and(|f| same_path(f, &home)) {
        return Err(defaults::text("owner_force.notice_test_build").to_string());
    }
    match paths::other_engine(owner, state) {
        Some(engine) => Err(defaults::render("owner_force.notice_other_engine", &[("state", &state.display()), ("engine", &engine.display())])),
        None => Ok(home),
    }
}

/// Owner force: post an audit line to the owner's mailbox (`owner_force.notice_to`) in the mesh store of `cwd`'s project, as the
/// engine. Best effort: the engine log line is already written; every way it can fail is logged (`owner_force.code_notice_failed`).
fn owner_force_notice(cwd: &str, body: &str) {
    let owner = crate::bootstrap::owner_state_dir().unwrap_or_else(paths::dir);
    let real = crate::bootstrap::TEST_BUILD.then(real_home).flatten();
    let home = match notice_home(crate::bootstrap::owner_home(), real.as_deref(), &owner, &paths::dir()) {
        Ok(home) => home,
        Err(why) => return owner_force_notice_failed(&why, cwd),
    };
    let env: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let inv = crate::meshw::common::Inv {
        home: home.clone(),
        env,
        cwd: cwd.to_string(),
        now: crate::health::now_ms() as i64,
        stdin: None,
        write_home: home,
        store_override: None,
    };
    let repo_key = match crate::meshw::ident::resolve_context(cwd, true) {
        Ok(c) => c.repo_key,
        Err(e) => return owner_force_notice_failed(&e.0, cwd),
    };
    let Some(repo_key) = repo_key else { return owner_force_notice_failed(defaults::text("owner_force.notice_no_project"), cwd) };
    let st = match crate::meshw::common::open_store(&inv, &repo_key) {
        Ok(st) => st,
        Err(e) => return owner_force_notice_failed(&e.0, cwd),
    };
    let to = defaults::text("owner_force.notice_to");
    if let Err(e) = crate::meshw::senders::append_as_engine(&st, Some(to), body, defaults::text("owner_force.notice_urgency"), inv.now) {
        owner_force_notice_failed(&e, cwd);
    }
}

/// The words naming a hook request in the log of a plugin-root move.
fn root_request(event: &str, session: &str, pid: Option<u32>) -> String {
    defaults::render("msg.cfg_log_root_request", &[("event", &event), ("session", &session), ("pid", &pid.unwrap_or(0))])
}

fn dispatch(body: &str, sh: &Shared, cfg: &Config) -> Reply {
    let started = Instant::now();
    let (meta, raw) = body.split_once('\n').unwrap_or((body, ""));
    let (Ok(mut meta), Ok(p)) = (serde_json::from_str::<crate::dispatch::native::Meta>(meta), serde_json::from_str::<serde_json::Value>(raw)) else {
        sh.stats.errors.fetch_add(1, SeqCst);
        sh.telemetry.with_metrics(|m| m.inc("errors", &[]));
        sh.telemetry.fallback("malformed", "");
        return Reply::Err(defaults::text("msg.reply_malformed").into());
    };
    // the sender is the socket peer, never anything the request says; 0 = the socket did not name it, so an ancestry walk must not
    // start at the daemon itself (it fails safe: the sender counts as an agent, no reader key). Every later read of `meta.env`
    // (the checks, the recorders that run after the reply, the owner-force consent) sees it.
    meta.env = meta.env.with_peer_pid(Some(REQUEST_PEER.with(std::cell::Cell::get).unwrap_or(0)));
    if let Some(root) = meta.root.as_deref() {
        sh.config.offer_root(root, &|| root_request(&meta.event, p.get("session_id").and_then(|v| v.as_str()).unwrap_or("-"), meta.env.peer_pid()));
    }
    // every hook call reaches the daemon as a dispatch request, so the launcher's build version rides in its environment
    sh.note_hook_version(&meta.env);
    // #969: the load factor the client passed down, before the window: the event's ceiling is scaled by it
    // #969 review: fitted again to the event's outer bound, so a request that skipped the launcher can not stretch the ceiling
    crate::deadline::set_load_factor(crate::deadline::fit_passed(meta.load_permille, &meta.host, &meta.event));
    if let Some(ms) = meta.deadline_ms {
        crate::deadline::client_window(ms);
    }
    crate::deadline::set_event(&meta.event);
    owner_consent(&meta, &p);
    let session = p.get("session_id").and_then(|v| v.as_str()).unwrap_or("-");
    crate::load::note_request(&meta.event, p.get("session_id").and_then(|v| v.as_str()));
    crate::memdiag::note_payload(&p);
    let pkey = project_key(sh, p.get("cwd").and_then(|v| v.as_str()).unwrap_or("/"));
    let phash = telemetry::project_hash(&pkey);
    let _funnel_request = crate::funnel::request(session, &phash); // B1: a shed answer (no payload at hand) is counted under this session and project
    crate::ghrt::note_cwd(&sh.config.snapshot().effective, p.get("cwd").and_then(|v| v.as_str()).unwrap_or(""));
    if let Some(why) = rate_limited(sh, session, &pkey) {
        sh.stats.busy.fetch_add(1, SeqCst);
        note_busy_reason(sh, why);
        sh.telemetry.with_metrics(|m| m.inc("busy_replies", &[]));
        sh.telemetry.fallback("busy", &phash);
        return Reply::Busy;
    }
    // an agent launch that finished: what it ran on and used, linked to its routing decision by the spawn key
    {
        let _step = crate::deadline::waiting(defaults::text("daemon.step_spawn"), "");
        sh.telemetry.observe_spawn(&meta.event, &p, crate::health::now_ms());
    }
    // D87: what the client's plan did to each entry (ran, skipped by predicate or cap or budget, shadowed, off), by event and entry
    sh.telemetry.with_metrics(|m| {
        for (id, outcome) in &meta.plan {
            let cfg = if meta.cfg.is_empty() { defaults::text("hooks.cfg_default_label") } else { meta.cfg.as_str() };
            m.inc("dispatch_entries", &[("event", meta.event.as_str()), ("entry", id.as_str()), ("outcome", outcome.as_str()), ("cfg", cfg)]);
        }
        // a notice turn the client's plan found, with the reminders it dropped (counted here: the client's own counters die with it)
        if let Some(seen) = &meta.notice {
            crate::dispatch::notice::count(m, seen);
        }
    });
    let checks_us = std::cell::Cell::new(0u64);
    {
        let _step = crate::deadline::waiting(defaults::text("daemon.step_transcript"), "");
        crate::load::set_transcript_size(
            p.get("transcript_path").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).and_then(|t| std::fs::metadata(t).ok()).map(|m| m.len()),
        );
    }
    let observe = |e: &crate::dispatch::table::Entry, a: &crate::dispatch::native::Answer, micros: u64| {
        use crate::checks::Verdict;
        use crate::dispatch::native::Answer;
        let check = e.check.as_deref().unwrap_or("");
        let v = match a {
            Answer::Defer => Verdict::Defer,
            // a block is exit 2, or exit 0 with a blocking JSON decision (the Stop guards answer that way)
            Answer::Decided(r, routes) if r.code == Some(2) || (r.code == Some(0) && crate::dispatch::combine::json_blocks(&r.out)) => {
                Verdict::Routed(Box::new(Verdict::Block(block_text_of(r))), routes.clone())
            }
            // an empty additionalContext says nothing: an allow, not an advisory (GH #894)
            Answer::Decided(r, routes) if crate::dispatch::combine::says_something(&meta.event, r) => {
                Verdict::Routed(Box::new(Verdict::Advisory(r.out.trim_end().to_string())), routes.clone())
            }
            Answer::Decided(_, routes) => Verdict::Routed(Box::new(Verdict::Allow), routes.clone()),
        };
        if let Verdict::Routed(_, routes) = &v {
            let obs = DaemonObserver { t: &sh.telemetry, project: &phash, event: &meta.event, who: telemetry::Who::default() };
            for r in routes {
                crate::hookio::Observer::route(&obs, check, &meta.event, r);
            }
        }
        // a check cut at the hard deadline answered by its failure policy (an allow or its guard-down notice): the rule's own answer is
        // already counted lost as hard_deadline (`budget::note_dropped`), so the notice is not counted again as decided and then undelivered
        let cut = matches!(a, Answer::Decided(..)) && crate::budget::take_drop_reason().is_some();
        if let Answer::Decided(r, _) = a
            && !cut
            && crate::dispatch::combine::says_something(&meta.event, r)
        {
            // #312: it said something (a message or a block): delivery is counted at the end of the request. B1: with the session's model and project
            let who = crate::funnel::ctx(session, &p, &phash);
            // a shadowed entry ran but the client drops its answer: decided and suppressed, never delivered or in a channel
            let shadowed = meta.plan.iter().any(|(id, o)| *id == e.id && o == crate::dispatch::plan::Outcome::Shadowed.word());
            if shadowed {
                crate::delivery::suppressed(&sh.telemetry, check, &who);
            } else {
                let said = if telemetry::text_withheld(check) { String::new() } else { block_text_of(r) };
                crate::delivery::decided_with(&sh.telemetry, session, check, &who, &said);
                crate::funnel::channels(&sh.telemetry, check, &meta.event, r, &who);
            }
        }
        let answer = if v == Verdict::Defer { "defer" } else { "decided" };
        sh.telemetry.with_metrics(|m| m.inc("dispatch_checks", &[("event", meta.event.as_str()), ("check", check), ("answer", answer)]));
        crate::memdiag::note_check(check);
        observe_check_cost_in(&sh.telemetry, &meta.event, check, micros);
        checks_us.set(checks_us.get().saturating_add(micros));
        // an entry whose id is its check name names no rule of its own: record none, so the dashboard has no duplicate rule hop
        let rule = if e.id == check { "" } else { e.id.as_str() };
        crate::web::decisions::push(&meta.event, check, rule, session, &v, micros);
        sh.telemetry.observe_check_who(
            defaults::text("telemetry.no_event_label"),
            check,
            &e.id,
            &v,
            micros,
            &phash,
            &telemetry::Who { event: meta.event.clone(), ..telemetry::Who::of(&p) },
        );
    };
    // the HARD CPU budget is per check (the CPU one check used): a runaway loses its own answer, never the later checks' answers
    let (start_cpu, budget) = cpu_budget(cfg);
    let tripped = std::cell::Cell::new(false);
    let over = |used: u64| {
        let over = budget > 0 && used > budget;
        tripped.set(tripped.get() || over);
        over
    };
    // #312: the agent's reaction to what was delivered; B1: any event can advance an armed window (a turn end, a prompt)
    let (tool, command) = crate::delivery::call_fields(&p);
    let reply = p.get("last_assistant_message").and_then(|v| v.as_str()).unwrap_or("");
    {
        let _step = crate::deadline::waiting(defaults::text("daemon.step_delivery"), "");
        crate::delivery::observe_full(&sh.telemetry, session, &meta.event, tool, command, reply);
    }
    let answers =
        crate::harness::lookup_cache::with_hook(p.get("cwd").and_then(|v| v.as_str()), || crate::dispatch::native::evaluate(&meta, &p, &over, &observe));
    if tripped.get() {
        record_budget_trip(sh, &phash, defaults::text("msg.log_budget"));
    }
    note_cpu_soft(sh, start_cpu, cfg);
    let wall = started.elapsed().as_micros() as u64;
    sh.telemetry.with_metrics(|m| m.observe("dispatch_overhead_us", &[("event", meta.event.as_str())], wall.saturating_sub(checks_us.get())));
    sh.telemetry.observe_hook(&meta.event, wall);
    Reply::Ok(crate::dispatch::native::encode(&answers))
}

/// `G <version>\n{"s":session,"a":agent,"r":reset,"q":[question, ...]}`: the injection gate (`crate::gate`). Each question is
/// answered with one word (pass on, drop, or keepalive), and what was passed on and kept out is counted by cut. A request that
/// cannot be read is answered ERR, which the client reads as "pass everything on".
fn inject_gate(body: &str, sh: &Shared) -> Reply {
    use crate::gate::Decision;
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        sh.stats.errors.fetch_add(1, SeqCst);
        return Reply::Err(defaults::text("msg.reply_malformed").into());
    };
    let sid = v.get("s").and_then(|x| x.as_str()).unwrap_or("");
    let agent = v.get("a").and_then(|x| x.as_str()).unwrap_or("");
    let gate = crate::gate::global();
    if v.get("r").and_then(|x| x.as_bool()).unwrap_or(false) {
        gate.reset(sid);
    }
    let qs: Option<Vec<crate::gate::Query>> = v.get("q").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(crate::dispatch::inject::read_query).collect());
    let Some(qs) = qs else { return Reply::Err(defaults::text("msg.reply_malformed").into()) };
    let decisions: Vec<Decision> = qs.iter().map(|q| gate.decide(sid, agent, q)).collect();
    sh.telemetry.with_metrics(|m| {
        for (q, d) in qs.iter().zip(&decisions) {
            let l = [("cut", q.cut.as_str())];
            match d {
                Decision::Emit => {
                    m.inc("inject_emitted", &l);
                    m.add("inject_emitted_bytes", &l, q.len as u64);
                }
                Decision::Keepalive => {
                    m.inc("inject_keepalive", &l);
                    m.add("inject_emitted_bytes", &l, q.keep_len as u64);
                    m.add("inject_suppressed_bytes", &l, q.len.saturating_sub(q.keep_len) as u64);
                }
                Decision::Suppress => {
                    m.inc("inject_suppressed", &l);
                    m.add("inject_suppressed_bytes", &l, q.len as u64);
                }
            }
        }
    });
    Reply::Ok(crate::dispatch::inject::encode_reply(&decisions))
}

/// `P <cwd>\n[W <write-id>\n]<verb> <args>`: the partition is derived here from `cwd`; the request cannot name a key. The
/// optional write id makes a write idempotent, so a client may retry it or spool it (D24).
fn project_op(cwd: &str, body: &str, sh: &Shared) -> Reply {
    if cwd.is_empty() {
        return Reply::Err(defaults::text("msg.reply_missing_cwd").into());
    }
    let key = project_key(sh, cwd);
    if !lk(&sh.projects).allow(&key) {
        sh.stats.busy.fetch_add(1, SeqCst);
        note_busy_reason(sh, BusyWhy::Project);
        sh.telemetry.with_metrics(|m| m.inc("busy_replies", &[]));
        return Reply::Busy;
    }
    let (write_id, body) = match body.strip_prefix("W ").and_then(|r| r.split_once('\n')) {
        Some((id, rest)) => (id.trim(), rest),
        None => ("", body),
    };
    let (verb, args) = body.trim_end_matches('\n').split_once(' ').unwrap_or((body.trim(), ""));
    if verb != "get" && verb != "len" {
        drain_spool(sh); // spooled writes are older than this one: apply them first, so order holds (D24)
    }
    match sh.store.op(&key, write_id, verb, args) {
        Ok(v) => Reply::Ok(v),
        Err(crate::error::DbError::Rejected(e)) => Reply::Err(e.to_string()),
        Err(_) => {
            // busy, timed out, or storage failing: the client may retry and spool it (the write id keeps it once)
            sh.stats.busy.fetch_add(1, SeqCst);
            sh.telemetry.with_metrics(|m| m.inc("busy_replies", &[]));
            Reply::Busy
        }
    }
}

/// Apply the spooled writes, in order, through the same store and write ids as live requests (D24).
pub fn drain_spool(sh: &Shared) -> crate::spool::Drained {
    use crate::error::DbError;
    use crate::spool::Applied;
    if sh.db.is_none() {
        return Default::default();
    }
    let r = crate::spool::drain(&crate::spool::path(), &mut |rec| {
        if !crate::spool::spoolable(&rec.verb) {
            return Applied::Refused(defaults::render("msg.err_unknown_verb", &[("verb", &rec.verb)]));
        }
        match sh.store.op(&project_key(sh, &rec.cwd), &rec.id, &rec.verb, &rec.args) {
            Ok(_) => Applied::Done,
            Err(DbError::Rejected(e)) => Applied::Refused(e.to_string()),
            Err(_) => Applied::Later,
        }
    });
    if r.applied + r.quarantined > 0 {
        sh.telemetry.with_metrics(|m| {
            m.add("spool_applied", &[], r.applied as u64);
            m.add("spool_quarantined", &[], r.quarantined as u64);
        });
    }
    r
}

/// Read a whole request within `read_deadline` and `max` bytes. An ack-mode request (its head line announces its body length, see
/// `crate::wire`) is complete at that length, with the connection left open for the client's ACK(res); any other runs to end-of-stream.
/// The flag says which kind it was.
fn read_request(s: &mut UnixStream, cfg: &Config) -> Result<(Vec<u8>, bool), &'static str> {
    if s.set_nonblocking(true).is_err() {
        return Err(defaults::text("msg.reply_read_error"));
    }
    let deadline = Instant::now() + cfg.read_deadline;
    let (mut buf, mut chunk) = (Vec::new(), vec![0u8; defaults::num("io.small_chunk_bytes") as usize]);
    // (offset of the first body byte, total request length) once an ack-mode head line has been read
    let mut announced: Option<usize> = None;
    let mut head_checked = false;
    loop {
        if !head_checked && let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            head_checked = true;
            announced = crate::wire::announced_len(&String::from_utf8_lossy(buf.get(..nl).unwrap_or_default())).and_then(|n| (nl + 1).checked_add(n));
            if announced.is_some_and(|total| total as u64 > cfg.max_request) {
                return Err(defaults::text("msg.reply_too_large"));
            }
        }
        if let Some(total) = announced
            && buf.len() >= total
        {
            buf.truncate(total);
            return Ok((buf, true));
        }
        match s.read(&mut chunk) {
            Ok(0) if announced.is_some() => return Err(defaults::text("msg.reply_read_error")), // the client closed before its announced length arrived
            Ok(0) => return Ok((buf, false)),
            Ok(n) => {
                buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
                if buf.len() as u64 > cfg.max_request && announced.is_none() {
                    return Err(defaults::text("msg.reply_too_large"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait_stream(s, libc::POLLIN, deadline) {
                    return Err(defaults::text("msg.reply_read_deadline"));
                }
            }
            Err(_) => return Err(defaults::text("msg.reply_read_error")),
        }
    }
}

/// Write the reply; false when it could not be written (the client is gone or stopped reading).
fn write_reply(s: &mut UnixStream, r: &Reply, cfg: &Config) -> bool {
    write_reply_after(s, &[], r, cfg)
}

/// [`write_reply`] with `prefix` (an ack-mode client's fail-open line) written first, in the same stream.
fn write_reply_after(s: &mut UnixStream, prefix: &[u8], r: &Reply, cfg: &Config) -> bool {
    let mut frame = prefix.to_vec();
    frame.extend_from_slice(&r.frame());
    let mut written = 0;
    let deadline = Instant::now() + cfg.write_deadline;
    if let Err(e) = s.set_nonblocking(true) {
        REPLY_WRITE_ERRORS.fetch_add(1, SeqCst);
        health::log_event("reply", "write_failed", &e.to_string());
        return false;
    }
    // A failed write means the client sees a cut frame and falls back to Node (it never mistakes it for an answer); the
    // cause is logged here so a pattern of them is visible, and `reply_write_errors` counts them.
    while written < frame.len() {
        match s.write(&frame[written..]) {
            Ok(0) => {
                REPLY_WRITE_ERRORS.fetch_add(1, SeqCst);
                health::log_event("reply", "write_failed", defaults::text("msg.reply_write_deadline"));
                return false;
            }
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait_stream(s, libc::POLLOUT, deadline) {
                    REPLY_WRITE_ERRORS.fetch_add(1, SeqCst);
                    health::log_event("reply", "write_failed", defaults::text("msg.reply_write_deadline"));
                    return false;
                }
            }
            Err(e) => {
                REPLY_WRITE_ERRORS.fetch_add(1, SeqCst);
                health::log_event("reply", "write_failed", &e.to_string());
                return false;
            }
        }
    }
    true
}

/// True when the peer has closed its end: an ack-mode client keeps the connection open until it has the verdict, so an end-of-stream
/// after the whole request means the client gave up on it (a write to a closed unix socket can still succeed, so the ack alone does not tell).
fn peer_gone(s: &UnixStream) -> bool {
    let mut byte = 0u8;
    // SAFETY: `recv` reads at most one byte into `byte`, a live local, from the socket's own descriptor; MSG_PEEK leaves the stream untouched.
    let n = unsafe { libc::recv(s.as_raw_fd(), (&mut byte as *mut u8).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
    n == 0
}

/// Write a short control line (an ack) within the write deadline; the error is why the client is unreachable.
fn write_line(s: &mut UnixStream, bytes: &[u8], cfg: &Config) -> Result<(), String> {
    let deadline = Instant::now() + cfg.write_deadline;
    let mut written = 0;
    while written < bytes.len() {
        match s.write(bytes.get(written..).unwrap_or_default()) {
            Ok(0) => return Err(defaults::text("msg.reply_write_deadline").into()),
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait_stream(s, libc::POLLOUT, deadline) {
                    return Err(defaults::text("msg.reply_write_deadline").into());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

/// What the client said after the reply.
enum ResWait {
    /// ACK(res) arrived, `after` the reply was written.
    Got(crate::wire::ClientPhases, Duration),
    /// No usable ACK(res), and why.
    Missing(&'static str),
}

/// Wait for the client's ACK(res) after the reply was written (`wire.res_wait_ms`). A client that went away closes its end, which
/// answers at once; only a live client that never confirms costs the whole wait.
fn wait_res(s: &mut UnixStream) -> ResWait {
    let began = Instant::now();
    let deadline = began + defaults::millis("wire.res_wait_ms");
    let (max, mut buf, mut chunk) = (defaults::num("wire.res_max_bytes") as usize, Vec::new(), vec![0u8; defaults::num("io.small_chunk_bytes") as usize]);
    loop {
        match s.read(&mut chunk) {
            Ok(0) => return ResWait::Missing(defaults::text("wire.why_closed")),
            Ok(n) => {
                buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
                if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                    return match crate::wire::parse_ack_res(&String::from_utf8_lossy(buf.get(..nl).unwrap_or_default())) {
                        Some(p) => ResWait::Got(p, began.elapsed()),
                        None => ResWait::Missing(defaults::text("wire.why_garbled")),
                    };
                }
                if buf.len() > max {
                    return ResWait::Missing(defaults::text("wire.why_garbled"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait_stream(s, libc::POLLIN, deadline) {
                    return ResWait::Missing(defaults::text("wire.why_timeout"));
                }
            }
            Err(_) => return ResWait::Missing(defaults::text("wire.why_closed")),
        }
    }
}

/// Record the phases of an ack-mode call: the daemon's own (queue wait, judging), the client's (connect, request to ACK, ACK to
/// response, which ride in ACK(res)), the delivery time measured here, and the launcher's counters; or the undelivered verdict.
fn record_wire(sh: &Shared, event: &str, queue_wait: Duration, judge: Duration, res: ResWait) {
    let ev = if event.is_empty() { defaults::text("wire.event_none") } else { event };
    let us = |d: Duration| d.as_micros() as u64;
    sh.telemetry.with_metrics(|m| {
        m.inc("wire_events", &[("kind", defaults::text("wire.kind_acked"))]);
        m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_queue_wait"))], us(queue_wait));
        m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_judge"))], us(judge));
        if let ResWait::Got(p, delivery) = &res {
            m.inc("wire_events", &[("kind", defaults::text("wire.kind_delivered"))]);
            m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_connect"))], p.connect_us);
            m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_req_ack"))], p.req_ack_us);
            m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_ack_response"))], p.ack_response_us);
            m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_delivery"))], us(*delivery));
            m.add("wire_events", &[("kind", defaults::text("wire.kind_retry"))], p.retries);
            let (startup, counters) = crate::wire::launcher_counters(&p.launcher);
            if let Some(n) = startup {
                m.observe("hook_phase_us", &[("event", ev), ("phase", defaults::text("wire.phase_launcher_startup"))], n);
            }
            for (name, n) in counters {
                m.add("launcher_counter", &[("name", name.as_str())], n);
            }
        }
    });
    if let ResWait::Missing(why) = res {
        crate::failopen::note(defaults::text("wire.reason_undelivered"), ev, &defaults::render("wire.msg_undelivered", &[("why", &why), ("event", &ev)]));
    }
}

fn wait_stream(s: &UnixStream, events: libc::c_short, deadline: Instant) -> bool {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let mut timeout = remaining.as_millis().min(i32::MAX as u128) as i32;
        if timeout == 0 && !remaining.is_zero() {
            timeout = 1;
        }
        let mut pfd = libc::pollfd { fd: s.as_raw_fd(), events, revents: 0 };
        // SAFETY: `pfd` is a live, writable `pollfd` and the count passed is 1.
        let n = unsafe { libc::poll(&mut pfd, 1, timeout) };
        if n > 0 {
            return true;
        }
        if n == 0 {
            return false;
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

/// Replies finished after their client's deadline had passed (slow but healthy; counted apart from failures).
pub static SLOW_REPLIES: AtomicU64 = AtomicU64::new(0);

/// Replies the daemon could not write to their client (the client then falls back to Node).
pub static REPLY_WRITE_ERRORS: AtomicU64 = AtomicU64::new(0);

// A departed, queued client can still have a complete header waiting. Read at
// most one configured chunk, without waiting for a body or evaluating anything.
fn abandoned_attempt(s: &mut UnixStream) -> Option<crate::wire::Attempt> {
    s.set_nonblocking(true).ok()?;
    let mut header = vec![0; defaults::num("io.small_chunk_bytes") as usize];
    let n = s.read(&mut header).ok()?;
    crate::wire::Attempt::parse(header.get(..n)?)
}

fn serve_conn(mut s: UnixStream, sh: &Shared, wait: Duration, in_flight: u64) -> After {
    s.set_nonblocking(false).ok_logged("daemon_socket_blocking");
    let started = Instant::now();
    // the sender's start time as the connection is taken up, before its request is read: the socket names the sender's pid for the
    // connection's life, and a process holding that pid later (pid reuse) has another start time
    let accepted_start = crate::limits::peer_pid(&s).and_then(crate::procid::start);
    crate::load::take_scan();
    crate::load::take_request();
    let cfg = sh.cfg();
    // a client that closed the whole connection while the request sat in the queue (a legacy client gives up at its deadline and
    // drops the stream) reads no reply: serving it would only burn the checks and write to a closed pipe. A client still waiting
    // (including one waiting out client.slow_fallback_max_ms) keeps its end open, so it is never skipped; a client that only
    // shut down its write side after sending (the legacy client always does) is not hung up either.
    if crate::deadline::hung_up(s.as_raw_fd()) {
        // a peer that closed having sent nothing is a connect-only liveness probe (the launcher's gate), not an abandoned request: on
        // Linux the hang-up is already visible when a worker pops it, so it is told apart here by the empty stream (nothing to peek)
        if peer_gone(&s) {
            sh.stats.probes.fetch_add(1, SeqCst);
        } else {
            if let Some(id) = abandoned_attempt(&mut s) {
                id.log("hook_daemon", "client_gone", "queue", wait.as_millis(), "not_started");
            }
            sh.stats.gone_skipped.fetch_add(1, SeqCst);
            sh.telemetry.with_metrics(|m| m.inc("client_gone_skipped", &[]));
        }
        return After::Continue;
    }
    if crate::metrics::recent_on() {
        sh.telemetry.with_metrics(|m| m.inc("requests_served", &[]));
    }
    // the client stops waiting `client.deadline_ms` after it sent the request, which is about when it was accepted
    crate::deadline::begin(started.checked_sub(wait).unwrap_or(started));
    let read = {
        let _step = crate::deadline::waiting(defaults::text("daemon.step_read"), "");
        read_request(&mut s, &cfg)
    };
    let (req, wire) = match read {
        Ok(r) => r,
        Err(why) => {
            sh.stats.errors.fetch_add(1, SeqCst);
            sh.telemetry.with_metrics(|m| m.inc("errors", &[]));
            write_reply(&mut s, &Reply::Err(why.into()), &cfg);
            crate::deadline::end();
            return After::Continue;
        }
    };
    if req.is_empty() {
        // a connect-only liveness probe (the launcher's gate): the peer is already gone, so there is nothing to dispatch and no
        // reply to write (it used to cost a worker 6-40 ms and log `reply write_failed: Broken pipe`)
        sh.stats.probes.fetch_add(1, SeqCst);
        crate::deadline::end();
        return After::Continue;
    }
    #[cfg(test)]
    let test_work = *lk(&sh.test_work); // copied out: the guard must not be held while the work sleeps
    #[cfg(test)]
    if let Some(work) = test_work {
        std::thread::sleep(work(&req, crate::overload::request_shed()));
        write_reply(&mut s, &Reply::Ok(String::new()), &cfg);
        crate::deadline::end();
        return After::Continue;
    }
    let attempt = wire.then(|| crate::wire::Attempt::parse(&req)).flatten();
    if wire {
        // ACK(req): the request is read and will be judged. A client that already gave up (it closed after its ack timeout and
        // resent) refuses the write, and then nothing is judged: the resend is the only judging of that request.
        let gone = if peer_gone(&s) { Err(defaults::text("wire.why_closed").to_string()) } else { Ok(()) };
        if let Err(why) = gone.and_then(|()| write_line(&mut s, &crate::wire::ack_req(wait.as_micros() as u64), &cfg)) {
            if let Some(id) = attempt {
                id.log("hook_daemon", "ack_failed", "ack", (wait + started.elapsed()).as_millis(), "not_started");
            }
            sh.telemetry.with_metrics(|m| m.inc("wire_events", &[("kind", defaults::text("wire.kind_abandoned"))]));
            health::log_event("wire", defaults::text("wire.kind_abandoned"), &defaults::render("wire.msg_abandoned", &[("why", &why)]));
            crate::deadline::end();
            return After::Continue;
        }
    }
    if wire {
        // an ack-mode client keeps its connection open until it has the verdict: from here an end-of-stream means it gave up
        crate::deadline::watch_peer(s.as_raw_fd());
    }
    let acked_at = Instant::now();
    let peer = crate::limits::peer_pid(&s);
    REQUEST_PEER.with(|c| c.set(peer));
    REQUEST_PEER_START.with(|c| c.set(peer.and(accepted_start)));
    PEER_SLOT.with(|p| {
        if let Some(slot) = p.borrow().as_ref() {
            slot.store(u64::from(peer.unwrap_or(0)), SeqCst);
        }
    });
    let (request, event) = request_context(&req);
    let verb = control_verb(&req);
    crate::deadline::serving_attempt(&request, if verb.is_empty() { &event } else { &verb }, attempt);
    let _breadcrumb = crate::crash::enter("request", &request, &event, "", "");
    {
        let _step = crate::deadline::waiting(defaults::text("daemon.step_breadcrumb"), "");
        health::write_crash_breadcrumb(&crate::crashnote::Note { request: &request, event: &event, check: "", uptime_s: sh.started.elapsed().as_secs() });
    }
    crate::memstat::start_request_peak();
    telemetry::stage_begin();
    crate::failopen::begin_request();
    crate::burst::begin();
    let mem_before = crate::memdiag::begin(cfg.effective.boolean("diagnostics.mem_log"));
    let (reply, after) = match catch_unwind(AssertUnwindSafe(|| handle_request_with(&req, sh, &cfg))) {
        Ok(r) => r,
        Err(_) => {
            sh.stats.panics.fetch_add(1, SeqCst);
            sh.telemetry.with_metrics(|m| m.inc("panics", &[]));
            health::log_event("panic", "panic", defaults::text("msg.log_panic"));
            health::record_failure("panic", "panic", defaults::text("msg.log_panic"));
            crate::failopen::note(defaults::text("fail_open.reason_internal"), &event, defaults::text("msg.log_panic"));
            (Reply::Err(defaults::text("msg.reply_internal").into()), After::Continue)
        }
    };
    let soft_scripts = crate::script::take_soft_overruns();
    if soft_scripts > 0 {
        sh.telemetry.with_metrics(|m| m.add("script_soft", &[], soft_scripts));
    }
    let lim = crate::script::take_limit_counts();
    if lim != crate::script::LimitCounts::default() {
        sh.telemetry.with_metrics(|m| {
            m.add("script_limit_trips", &[("kind", "soft")], lim.soft_trips);
            m.add("script_limit_trips", &[("kind", "hard")], lim.hard_trips);
            m.add("script_unloads", &[], lim.unloads);
            m.add("script_reloads", &[], lim.reloads);
            m.add("script_module_loads", &[], lim.module_loads);
        });
    }
    let gone_skips = crate::deadline::take_client_gone_skips();
    if gone_skips > 0 {
        sh.telemetry.with_metrics(|m| m.add("client_gone_skipped", &[], gone_skips));
    }
    let mem_after = mem_before.is_some().then(crate::memdiag::measure_after);
    crate::debug_log!(
        "daemon/request",
        defaults::render(
            "msg.dbg_request",
            &[
                ("request", &request),
                ("event", &event),
                ("depth", &sh.depth.load(SeqCst)),
                ("busy", &sh.busy_since.iter().filter(|b| b.load(SeqCst) != 0).count())
            ]
        )
    );
    let judge = acked_at.elapsed();
    match &reply {
        Reply::Busy => crate::failopen::note(
            defaults::text("fail_open.reason_busy"),
            if event.is_empty() { defaults::text("fail_open.check_none") } else { &event },
            defaults::text("msg.reply_busy_detail"),
        ),
        Reply::Err(why) if !why.is_empty() => crate::failopen::note(
            defaults::text("fail_open.reason_internal"),
            if event.is_empty() { defaults::text("fail_open.check_none") } else { &event },
            why,
        ),
        _ => {}
    }
    let fo_line = wire
        .then(|| {
            crate::failopen::take_request()
                .map(|(r, c)| crate::wire::fail_open_line(&r, &c, &crate::deadline::request_id(), &crate::capcore::request_command_class(&req)))
        })
        .flatten()
        .unwrap_or_default();
    let late = crate::deadline::soft_remaining() == Some(Duration::ZERO);
    crate::failopen::sync_notice(false); // before the reply: the client reads the notice once it has the answer
    let delivered = write_reply_after(&mut s, &fo_line, &reply, &cfg);
    if delivered {
        sh.telemetry.stage_commit();
    } else {
        // the client never read it: what the request recorded is not a decision anyone saw (review finding 4)
        telemetry::stage_discard();
    }
    crate::delivery::settle(&sh.telemetry, delivered && crate::deadline::in_time());
    crate::dispatch::recorders::settle(delivered && crate::deadline::in_time()); // #857 R7: the recorders of a delivered reply run after it
    crate::deadline::settle_staged(delivered);
    let res = wire.then(|| if delivered { wait_res(&mut s) } else { ResWait::Missing(defaults::text("wire.why_closed")) });
    if let (Some(id), Some(receipt)) = (attempt, &res) {
        let reason = if gone_skips > 0 {
            "client_gone"
        } else if crate::deadline::hard_drop() {
            "hard_deadline"
        } else if !delivered {
            "write_failed"
        } else if matches!(receipt, ResWait::Missing(_)) {
            "unconfirmed"
        } else if !fo_line.is_empty() {
            "fail_open_reply"
        } else {
            "reply"
        };
        if reason != "reply" || id.retry > 0 || late || wait >= defaults::millis("wire.ack_timeout_ms") {
            let result = match receipt {
                ResWait::Got(..) => "confirmed",
                ResWait::Missing(why) => why,
            };
            id.log("hook_daemon", reason, "reply", (wait + started.elapsed()).as_millis(), result);
        }
    }
    if late {
        // answered after the client's deadline: slow but healthy, which is not a failure of the engine
        SLOW_REPLIES.fetch_add(1, SeqCst);
        sh.telemetry.with_metrics(|m| m.inc("slow_replies", &[]));
        sh.telemetry.with_metrics(|m| m.inc("deadline_soft", &[]));
        // #684: the client's read timed out at its fail-fast wait (EAGAIN) and it kept waiting; did the late verdict reach it?
        let taken = match &res {
            Some(ResWait::Got(..)) => true,
            Some(ResWait::Missing(_)) => false,
            None => delivered,
        };
        let outcome = defaults::text(if taken { "daemon.wouldblock_outcome_delivered" } else { "daemon.wouldblock_outcome_lost" });
        sh.telemetry.with_metrics(|m| m.inc("wouldblock_retries", &[("outcome", outcome)]));
    }
    crate::deadline::end();
    let (event, session) = crate::load::take_request();
    crate::burst::request_end(&crate::burst::Ctx { event: &event, busy: sh.busy_since.iter().filter(|b| b.load(SeqCst) != 0).count() as u64 });
    crate::failopen::drain_into(&sh.telemetry);
    crate::checks::guardkit::settings::drain_invalid_into(&sh.telemetry);
    if let Some(res) = res {
        record_wire(sh, &event, wait, judge, res);
    }
    if let (Some(before), Some(after_m)) = (mem_before, mem_after) {
        let kind = req.split(|b| *b == b' ' || *b == b'\n').next().map(|k| String::from_utf8_lossy(k).into_owned()).unwrap_or_default();
        crate::memdiag::finish(
            before,
            &crate::memdiag::Done {
                kind,
                event: event.clone(),
                verb: control_verb(&req),
                in_flight,
                busy: sh.busy_since.iter().filter(|b| b.load(SeqCst) != 0).count() as u64,
                proc_ms: started.elapsed().as_millis() as u64,
                after: after_m,
            },
        );
    }
    let how = match &reply {
        Reply::Busy => crate::web::io::Served::FailOpen,
        Reply::Err(why) if !why.is_empty() => crate::web::io::Served::FailOpen,
        _ if late => crate::web::io::Served::Timeout,
        _ => crate::web::io::Served::Ok,
    };
    crate::web::io::client(session.as_deref(), how, started.elapsed().as_micros() as u64);
    sh.load.record(&crate::load::Sample {
        at_ms: health::now_ms(),
        wait_us: wait.as_micros() as u64,
        proc_us: started.elapsed().as_micros() as u64,
        in_flight,
        event,
        session,
        scan_bytes: crate::load::take_scan(),
    });
    after
}

fn spawn_service(sh: &Arc<Shared>, name: &'static str, run: Arc<dyn Fn() + Send + Sync>) {
    let s = sh.clone();
    let stop: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || s.draining.load(SeqCst));
    let s = sh.clone();
    let restart: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |thread| {
        let why = defaults::render("msg.thread_panic_restart", &[("thread", &thread)]);
        health::record_failure("panic", "thread_panic", &why);
        begin_drain(&s, "thread_panic", &why, false);
    });
    crate::crash::spawn_supervised(name, stop, restart, run);
}

/// The next request this worker serves (#969): the oldest of the highest-ranked class it may take. A limited class is taken only
/// while fewer of its requests than the adaptive limit are being served, so the workers above the limit stay free for guard and
/// control requests. `None` after a wait of `daemon.worker_wait_ms` with nothing it may take (the worker then does its upkeep).
/// The flag says whether the request was counted in `limited_running` (the worker un-counts exactly that, even when the limited
/// classes are edited while it runs).
fn next_request(sh: &Shared) -> Option<(crate::overload::Item<UnixStream>, bool)> {
    let workers = sh.busy_since.len();
    let limited = crate::overload::limited_ranks();
    let mut q = lk(&sh.queue);
    loop {
        q.reclass(|c| {
            let head = peek_head(c);
            crate::overload::classify_read(&head).map(|(r, e)| (r, e, crate::overload::session_of(&head)))
        });
        let limit = lk(&sh.limiter).limit(workers);
        let running = sh.limited_running.load(SeqCst);
        let may = |rank: usize| !limited.get(rank).copied().unwrap_or(false) || running < limit;
        let held = defaults::text("overload.what_limited");
        if let Some(item) = q.pop(may, crate::overload::age_bound, |i| crate::overload::count(held, i.class, i.event)) {
            let counted = limited.get(item.class).copied().unwrap_or(false);
            if counted {
                sh.limited_running.fetch_add(1, SeqCst);
            }
            sh.depth.fetch_sub(1, SeqCst);
            crate::invariant!(
                "daemon/queue",
                sh.depth.load(SeqCst) == q.len(),
                defaults::render("msg.inv_queue_pop", &[("depth", &sh.depth.load(SeqCst)), ("len", &q.len())])
            );
            return Some((item, counted));
        }
        let (g, timeout) = sh.cv.wait_timeout(q, defaults::millis("daemon.worker_wait_ms")).unwrap_or_else(|e| e.into_inner());
        q = g;
        if timeout.timed_out() {
            return None; // anything queued meanwhile is taken after the upkeep
        }
    }
}

/// #857 R7: make the recorder runs the reply just delivered left behind, in order, on this worker and outside the request (its deadline
/// is over, so their state writes land at once). The worker releases the session's barrier only after this.
fn run_recorders(sh: &Shared) {
    let ran = crate::dispatch::recorders::run_pending(&|p| {
        crate::script::set_call(&p.payload);
        crate::script::set_call_env(&p.meta.env);
        crate::dispatch::native::run_entry(&p.entry, &p.meta, &p.payload)
    });
    if ran.is_empty() {
        return;
    }
    crate::failopen::drain_into(&sh.telemetry);
    sh.telemetry.with_metrics(|m| {
        for r in &ran {
            m.observe("recorder_async_us", &[("check", r.check.as_str())], r.micros);
        }
    });
}

fn worker(sh: Arc<Shared>, idx: usize) {
    note_qos(&sh, crate::qos::apply_self("worker"));
    crate::script::prewarm_patterns();
    crate::script::prewarm();
    crate::deadline::set_beat(sh.busy_since[idx].clone(), sh.started);
    crate::deadline::set_doing(sh.busy_doing[idx].clone());
    PEER_SLOT.with(|p| *p.borrow_mut() = Some(sh.busy_peer[idx].clone()));
    loop {
        let Some((item, limited)) = next_request(&sh) else {
            crate::script::maintain(true);
            crate::memdiag::worker_tick(idx);
            continue;
        };
        let (wait, class, event) = (item.at.elapsed(), item.class, item.event);
        // #969 shed mode: the limit is backed off to its floor (sustained overload), or this request waited past its class bound
        let workers = sh.busy_since.len();
        let floor = crate::overload::enabled() && lk(&sh.limiter).at_floor(workers);
        let late = crate::overload::waited_too_long(class, wait);
        if floor || late {
            let what = if late { "overload.what_timed_out" } else { "overload.what_shed_mode" };
            crate::overload::count(defaults::text(what), class, event);
        }
        crate::overload::set_request_shed(floor || late);
        crate::deadline::sample_beat();
        sh.busy_since[idx].store(sh.ms() + 1, SeqCst);
        // #857 R7: recorders may follow the reply only behind a session barrier (the queue is on and the request named its session)
        crate::dispatch::recorders::begin(crate::overload::enabled() && item.session.is_some());
        let after = serve_conn(item.conn, &sh, wait, item.in_flight);
        run_recorders(&sh);
        crate::overload::set_request_shed(false);
        if limited {
            sh.limited_running.fetch_sub(1, SeqCst);
        }
        if let Some(target) = crate::overload::target(class, event).filter(|_| crate::overload::enabled()) {
            lk(&sh.limiter).update(item.at.elapsed(), target, workers);
        }
        lk(&sh.queue).finish(item.session.as_deref()); // the session's later requests may go
        sh.cv.notify_all(); // a worker holding back a limited request re-checks the limit
        sh.busy_peer[idx].store(0, SeqCst);
        crate::deadline::serving("", "");
        sh.busy_since[idx].store(0, SeqCst);
        crate::script::maintain(false);
        crate::memdiag::worker_tick(idx);
        if after == After::Exit {
            begin_drain(&sh, "handoff", defaults::text("msg.exit_reason_handoff"), false);
        }
    }
}

/// Stop taking new clients (unlink the socket) and arm an exit timer, so no drain can last forever (a worker stuck
/// during a drain would otherwise keep the process alive holding the singleton lock, with its socket already gone, and
/// every new daemon would give up on the lock). A forced drain (stall, stuck worker, memory cap) is cut off after
/// `daemon.drain_grace_ms`; any other drain (handoff, stop, idle, SIGTERM) after `daemon.drain_max_ms`. A forced drain
/// that follows a clean one arms the shorter timer too.
/// Reload on a thread of its own, never on the accept loop (#908): a reload re-reads every defaults file (about 0.13 s optimised,
/// 0.75 s unoptimised, more on a loaded machine), and while the loop ran it no connection was accepted or acknowledged and no worker
/// was busy, so a client read the idle heartbeat as a daemon not working on its request and held a risky call as load. `rules`: the
/// rules file changed (or SIGHUP): the rules and the config, as `ctl reload` does; otherwise only the config files changed (D18): the
/// config, then the rate limits. A thread that cannot be started reloads nothing (the loop never does): the signal is re-armed and
/// the unchanged `seen` stamps find the change again at a later check.
fn reload_off_loop(sh: &Arc<Shared>, rules: bool) {
    struct Done(Arc<AtomicBool>);
    impl Drop for Done {
        fn drop(&mut self) {
            self.0.store(false, SeqCst); // also after a panic, so a failed reload never stops the next one
        }
    }
    sh.reloading.store(true, SeqCst);
    let job = Arc::clone(sh);
    let run = move |sh: &Shared| {
        let _one = lk(&sh.reload_gate); // never beside `ctl reload`
        if rules {
            sh.reload();
        }
        sh.reload_config();
    };
    // named and counted, so its CPU shows in `status --threads` after it ends
    let spawned = crate::threads::spawn_named("ah-reload".into(), move || {
        let _done = Done(Arc::clone(&job.reloading));
        run(&job);
    });
    if let Err(e) = spawned {
        sh.reloading.store(false, SeqCst);
        if rules {
            HUP.store(true, SeqCst);
        }
        health::log_event("reload_deferred", "spawn", &e.to_string());
    }
}

/// The accept loop's reload step, at most one reload at a time: every `daemon.rules_check_ms` a SIGHUP or a rules-file change, and
/// every `config.watch_ms` a settled config-file change (D18). Both reload on [`reload_off_loop`]'s thread; while one runs nothing is
/// checked, so a signal or a change waits for the next round instead of being lost.
fn reload_tick(sh: &Arc<Shared>, last_check: &mut Instant) {
    if sh.reloading.load(SeqCst) {
        return;
    }
    let mut rules = false;
    if last_check.elapsed() >= defaults::millis("daemon.rules_check_ms") {
        *last_check = Instant::now();
        // the rules file can move with the plugin (an update installs a new root) or appear as a user override
        let wanted = paths::rules_file();
        let moved = wanted != *lk(&sh.rules_path);
        if moved {
            *lk(&sh.rules_path) = wanted.clone();
        }
        let now = crate::layers::host_fingerprint(&wanted, defaults::env_var("rules").is_some());
        rules = moved || HUP.swap(false, SeqCst) || now != *lk(&sh.seen);
    }
    let config = sh.config.due();
    if rules || config {
        reload_off_loop(sh, rules);
    }
}

fn begin_drain(sh: &Arc<Shared>, kind: &str, why: &str, forced_exit: bool) {
    let first = !sh.draining.swap(true, SeqCst);
    if first {
        health::exits::note(kind, why);
        sh.telemetry.with_metrics(|m| m.inc("daemon_exits", &[("kind", health::exits::kind(kind))]));
        crate::discard::harmless(std::fs::remove_file(paths::socket())); // keep: cleanup that raced; an absent file is the goal state
        crate::wire::withdraw();
        // the session stores are written for the next start: a restart then parses only what was appended meanwhile
        std::thread::spawn(|| {
            if let Some(store) = crate::transcript::store::global_if_started() {
                store.persist_all();
            }
        });
    }
    let armed = if forced_exit { &sh.forced_timer } else { &sh.drain_timer };
    if armed.swap(true, SeqCst) {
        return;
    }
    let why = why.to_string();
    let grace = defaults::millis(if forced_exit { "daemon.drain_grace_ms" } else { "daemon.drain_max_ms" });
    let code = if forced_exit { "forced" } else { "drain_timeout" };
    let sh = sh.clone();
    std::thread::spawn(move || {
        std::thread::sleep(grace);
        // a close that started in time is not cut: its commits are the one thing a drain must not lose (bounded, so a wedged close still ends)
        await_close(&sh.db_closing, &sh.db_closed, defaults::millis("daemon.close_max_ms"), defaults::millis("daemon.drain_poll_ms"));
        crate::proc::kill_all();
        health::clear_marker();
        health::exits::record_exit();
        health::log_event("exit", code, &why);
        health::flush_log(); // the line is only queued for the log thread; process::exit below would drop it
        std::process::exit(if forced_exit { defaults::num("daemon.forced_exit_code") as i32 } else { clean_exit_code() });
    });
}

/// The exit status of a drain that was not forced: 0, except a daemon its supervisor started that an outside SIGTERM drained
/// (`daemon.sigterm_exit_code`, so the supervisor starts it again), and a clean drain cut off by the timer
/// (`daemon.drain_timeout_exit_code`).
fn clean_exit_code() -> i32 {
    drain_exit_code(SUPERVISED.load(SeqCst), TERM_DRAIN.load(SeqCst))
}

fn drain_exit_code(supervised: bool, by_term: bool) -> i32 {
    if supervised && by_term { defaults::num("daemon.sigterm_exit_code") as i32 } else { defaults::num("daemon.drain_timeout_exit_code") as i32 }
}

/// The exit timer fired: when the database close is under way, wait for it to finish (at most `max`). True when it finished.
fn await_close(closing: &AtomicBool, closed: &AtomicBool, max: Duration, poll: Duration) -> bool {
    let start = Instant::now();
    while closing.load(SeqCst) && !closed.load(SeqCst) && start.elapsed() < max {
        std::thread::sleep(poll);
    }
    closed.load(SeqCst)
}

/// True when the accept loop counts as stalled at `now` (ms since the daemon's start) given its last beat. A beat of 0 = the
/// loop has not run its first round: the daemon is still starting (database open, spool drain, scheduler and wiring start),
/// judged by the longer `start_stall_ms`. `ended` = the loop returned (a clean drain): what follows is the shutdown tail
/// (telemetry flush, database close), bounded by the drain timer; a loop that has ended is not a loop that stalled.
fn loop_stalled(beat: u64, ended: bool, now: u64, stall_ms: u64, start_stall_ms: u64) -> bool {
    if ended {
        return false;
    }
    if beat == 0 {
        return now > start_stall_ms;
    }
    now.saturating_sub(beat) > stall_ms
}

use health::{watchdog_exit_kind, watchdog_factor};

/// R0 (#969 hardening): log and record one watchdog exit (`code` = stall or stuck) taken at `load` per core; returns the kind logged.
fn watchdog_exit(load: Option<f64>, code: &str, log_detail: &str, failure: &str) -> &'static str {
    let kind = watchdog_exit_kind(load);
    health::log_event(kind, code, log_detail);
    health::record_failure(kind, code, failure);
    kind
}

/// How many ms the longest-silent busy worker has gone without progress (`None` = no worker is busy): what the heartbeat file carries,
/// so a client waiting past its fail-fast deadline can tell a daemon that is working on its request from one that is not.
/// #969: count the outcome of a request thread's QoS request (`daemon.qos`) per outcome.
fn note_qos(sh: &Shared, r: crate::qos::Applied) {
    let outcome = match r {
        crate::qos::Applied::Set => "set",
        crate::qos::Applied::Off => "off",
        crate::qos::Applied::Refused(_) => "refused",
    };
    sh.telemetry.with_metrics(|m| m.inc("qos_threads", &[("outcome", outcome)]));
}

/// #969: each busy worker that knows its request's client: (the client's pid, ms since the worker's last progress on it).
fn busy_peers(sh: &Shared) -> Vec<(u64, u64)> {
    let now = sh.ms();
    sh.busy_since
        .iter()
        .zip(&sh.busy_peer)
        .map(|(b, p)| (b.load(SeqCst), p.load(SeqCst)))
        .filter(|(since, pid)| *since != 0 && *pid != 0)
        .map(|(since, pid)| (pid, now.saturating_sub(since - 1)))
        .collect()
}

fn oldest_busy_silence(sh: &Shared) -> Option<u64> {
    let now = sh.ms();
    sh.busy_since.iter().map(|b| b.load(SeqCst)).filter(|since| *since != 0).map(|since| now.saturating_sub(since - 1)).max()
}

fn watchdog(sh: Arc<Shared>) {
    note_qos(&sh, crate::qos::apply_self("watchdog"));
    let mut last_rss = Instant::now();
    let mut last_idle_check = Instant::now();
    let mut last_cpu_check = Instant::now();
    let mut last_cpu_secs = limits::process_cpu_secs();
    let mut debug_sampler = crate::debug::Sampler::new();
    health::heartbeat_init();
    loop {
        std::thread::sleep(sh.cfg().watchdog_tick);
        // Accepted work awaiting a worker is active too: the beat says "queued", never idle. A stalled busy worker still reports its
        // measured age, and the client keeps its bounded late wait.
        health::heartbeat(oldest_busy_silence(&sh), sh.depth.load(SeqCst) > 0);
        health::heartbeat_peers(&busy_peers(&sh));
        // the stall and stuck checks keep running while draining: a drain waits for its workers, so one stuck there would
        // otherwise hold the process (and the singleton lock) until the drain timer. Once a forced exit is scheduled there
        // is nothing left to decide, and a check that kept firing would log the same failure every tick (each one counts
        // toward the client's crash-loop rule).
        if sh.forced_timer.load(SeqCst) {
            continue;
        }
        if sh.cfg().test_hooks && sh.test_thread_panics.load(SeqCst) > 0 {
            sh.test_thread_panics.fetch_sub(1, SeqCst);
            std::panic::resume_unwind(Box::new(defaults::text("msg.reply_test_panic").to_string()));
        }
        let draining = sh.draining.load(SeqCst);
        let cfg = sh.cfg();
        let now = sh.ms();
        // debug mode follows the setting without a restart; while on, the samplers log per-thread CPU and memory
        if let Some(on) = crate::debug::apply_config(cfg.effective.boolean("diagnostics.debug_mode")) {
            health::log_event("debug", if on { "on" } else { "off" }, defaults::text(if on { "msg.log_debug_on" } else { "msg.log_debug_off" }));
        }
        debug_sampler.tick(|| sh.memory());
        crate::invariant!(
            "daemon/watchdog",
            sh.busy_since.iter().filter(|b| b.load(SeqCst) != 0).count() <= cfg.workers,
            defaults::render("msg.inv_busy_workers", &[("workers", &cfg.workers)])
        );
        // R0: a starved machine slows the accept loop and blocks host calls; both bounds stretch with the load, and an exit taken
        // under load is logged as a load exit, which never counts toward the crash-loop rule
        let load = crate::loadscale::per_core();
        let factor = watchdog_factor(load);
        let (stall_ms, stuck_ms) =
            (crate::loadscale::scale(cfg.stall.as_millis() as u64, factor), crate::loadscale::scale(cfg.stuck.as_millis() as u64, factor));
        let start_stall_ms = crate::loadscale::scale(cfg.start_stall.as_millis() as u64, factor);
        if loop_stalled(sh.loop_beat.load(SeqCst), sh.loop_ended.load(SeqCst), now, stall_ms, start_stall_ms) {
            let kind = watchdog_exit(load, "stall", defaults::text("msg.log_stall"), defaults::text("msg.failure_stall"));
            sh.telemetry.with_metrics(|m| m.inc("watchdog_exits", &[("kind", kind), ("code", "stall")]));
            begin_drain(&sh, "stall", defaults::text("msg.exit_reason_stall"), true);
            continue;
        }
        for (i, b) in sh.busy_since.iter().enumerate() {
            let since = b.load(SeqCst);
            if since != 0 && now.saturating_sub(since - 1) > stuck_ms {
                // Never wait on a lock held by the very thread we suspect is hung.
                let doing = match sh.busy_doing[i].try_lock() {
                    Ok(d) => d.clone(),
                    Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().clone(),
                    Err(std::sync::TryLockError::WouldBlock) => crate::deadline::Doing::default(),
                };
                let target = watchdog_stack::start();
                let mut detail = stuck_detail(i, &doing, now.saturating_sub(since - 1), target.as_deref());
                // T-1181: a blocked place is the cause only when this worker was waiting on the gate; one marked by others is just
                // mentioned. In the one line of this exit (a second line would count twice toward the crash loop), and first, where a
                // long line is not cut.
                let own = doing.wait.is_some_and(|(l, _)| Some(l) == defaults::text_if_shipped("fsgate.wait_label"));
                let places = crate::fsgate::marked();
                if own || !places.is_empty() {
                    let key = if own { "msg.log_stuck_blocked" } else { "msg.log_stuck_also_blocked" };
                    let places = places.join(", ");
                    detail = format!("{} {detail}", defaults::render(key, &[("places", &places)]));
                }
                let kind = watchdog_exit(load, "stuck", &detail, defaults::text("msg.failure_stuck"));
                sh.telemetry.with_metrics(|m| m.inc("watchdog_exits", &[("kind", kind), ("code", "stuck")]));
                begin_drain(&sh, "stuck", defaults::text("msg.exit_reason_stuck"), true);
                break;
            }
        }
        // a writer commit that never returns writes no line of its own: say so once per stall, and never act on it
        if let Some(db) = &sh.db
            && let Some(ms) = db.mem.overdue_commit(health::now_ms(), defaults::num("storage.commit_overdue_ms"))
        {
            health::log_event(defaults::text("storage.commit_overdue_kind"), "writer", &defaults::render("msg.log_commit_overdue", &[("ms", &ms)]));
        }
        if draining {
            continue;
        }
        let cpu_check = defaults::millis("daemon.cpu_check_ms");
        if !cpu_check.is_zero() && last_cpu_check.elapsed() >= cpu_check {
            let wall = last_cpu_check.elapsed().as_secs_f64();
            let cpu_now = limits::process_cpu_secs();
            let cpu_delta = (cpu_now - last_cpu_secs).max(0.0);
            last_cpu_check = Instant::now();
            last_cpu_secs = cpu_now;
            let warn_pct = cfg.effective.num("daemon.cpu_warn_pct") as f64;
            let pct = if wall > 0.0 { cpu_delta * 100.0 / wall } else { 0.0 };
            crate::debug_log!("daemon/cpu", defaults::render("msg.dbg_cpu_window", &[("ms", &format!("{:.0}", wall * 1000.0)), ("pct", &format!("{pct:.2}"))]));
            let edge = lk(&sh.budget).cpu_window(pct, cfg.effective.num("diagnostics.budget_cpu_pct"), cfg.effective.num("diagnostics.budget_cpu_windows"));
            report_budget_edge(edge, &format!("{pct:.1}"), cfg.effective.num("diagnostics.budget_cpu_pct"), "msg.log_budget_cpu");
            crate::nodeback::shadow::hold(lk(&sh.budget).mask() & 1 == 1); // the Node shadow starts nothing while the CPU budget is breached
            let hard_edge = lk(&sh.budget).cpu_hard_window(
                pct,
                cfg.effective.num("diagnostics.budget_cpu_hard_pct"),
                cfg.effective.num("diagnostics.budget_cpu_pct"),
                cfg.effective.num("diagnostics.budget_cpu_windows"),
            );
            if let Some(began) = hard_edge {
                let state = defaults::text(if began { "msg.state_shed_on" } else { "msg.state_shed_off" });
                let (limit, soft) = (cfg.effective.num("diagnostics.budget_cpu_hard_pct"), cfg.effective.num("diagnostics.budget_cpu_pct"));
                health::log_event(
                    "budget",
                    "cpu_hard",
                    &defaults::render("msg.log_budget_cpu_hard", &[("state", &state), ("value", &format!("{pct:.1}")), ("limit", &limit), ("soft", &soft)]),
                );
            }
            if crate::budget::shedding() {
                // apply per-job pressure policy: the same backoff the sustained-CPU warning uses, renewed every window while shedding
                if let Some(sched) = sh.sched.get() {
                    sched.backoff_for(cfg.effective.num("schedule.cpu_backoff_ms"));
                }
            }
            if warn_pct > 0.0 && pct >= warn_pct {
                let backoff_ms = cfg.effective.num("schedule.cpu_backoff_ms");
                if let Some(sched) = sh.sched.get() {
                    sched.backoff_for(backoff_ms);
                }
                let pct_s = format!("{pct:.1}");
                health::log_event(
                    "cpu",
                    "sustained",
                    &defaults::render("msg.log_cpu_sustained", &[("pct", &pct_s), ("ms", &cpu_check.as_millis()), ("backoff_ms", &backoff_ms)]),
                );
            }
        }
        crate::binguard::note_uptime(sh.started.elapsed());
        // Idle exit is off unless configured (D7): the engine stays resident so the scheduler and mailbox keep running.
        if let Some(idle) = cfg.idle_exit
            && last_idle_check.elapsed() >= defaults::millis("daemon.idle_check_ms")
        {
            last_idle_check = Instant::now();
            let quiet = sh.busy_since.iter().all(|b| b.load(SeqCst) == 0) && sh.depth.load(SeqCst) == 0 && !sh.sched.get().is_some_and(|s| s.any_running());
            if quiet && now.saturating_sub(sh.last_request.load(SeqCst)) > idle.as_millis() as u64 {
                begin_drain(&sh, "idle", defaults::text("msg.exit_reason_idle"), false);
                continue;
            }
        }
        leak_sentinel(&sh);
        if last_rss.elapsed() >= cfg.rss_check {
            last_rss = Instant::now();
            let rss = limits::rss_kb();
            let mem = limits::mem_kb();
            sh.rss_kb.store(rss, SeqCst);
            sh.rss_peak_kb.fetch_max(rss, SeqCst);
            crate::crashnote::sample_footprint();
            let mem_limit = cfg.effective.num("diagnostics.budget_mem_mb");
            let edge = lk(&sh.budget).mem_sample(mem, mem_limit);
            report_budget_edge(edge, &(mem / 1024).to_string(), mem_limit, "msg.log_budget_mem");
            // the memory registry's process-wide check: shrink at the global soft limit, recycle at the hard one, and a clean
            // restart (the same drain as the cap below, with the reason recorded) when it stays over the hard limit
            if let Some(r) = crate::mem::global().tick(mem.saturating_mul(1024), now) {
                crate::obs::trace::dump(defaults::text("diagnostics.trace_reason_mem"));
                health::log_event("memory", "breakdown", &sh.memory_line());
                begin_drain(&sh, "memory", &crate::mem::restart_reason(&r), true);
                continue;
            }
            // the data segment (Linux VmData, what setrlimit caps): recycle before the ceiling, because past it an allocation
            // fails and Rust aborts the process (nightly 40821576555: SIGABRT at 15000 calls while RSS sat at 110 MB)
            let data_kb = limits::vm_data_kb();
            if sh.rlimit.starts_with(defaults::text("daemon.rlimit_ok_prefix"))
                && limits::data_recycle_due(data_kb, cfg.mem_mb, cfg.mem_recycle_pct)
                && !sh.rss_tripped.swap(true, SeqCst)
            {
                let detail =
                    defaults::render("msg.log_data", &[("data", &data_kb.unwrap_or(0)), ("limit", &(cfg.mem_mb * 1024)), ("pct", &cfg.mem_recycle_pct)]);
                health::log_event("recycle", "data", &detail);
                health::log_event("memory", "breakdown", &sh.memory_line());
                begin_drain(&sh, "data", defaults::text("msg.exit_reason_data"), false);
                continue;
            }
            if cfg.rss_cap_kb > 0 && mem > cfg.rss_cap_kb && !sh.rss_tripped.swap(true, SeqCst) {
                // R0: under load more requests run at once and memory rises with them; a cap trip taken then is logged as a load
                // exit (health.rss_load_kind, not crashy) so it can not latch the crash-loop cooldown; at low load it stays `rss`
                let kind = health::rss_exit_kind(crate::loadscale::per_core());
                health::log_event(kind, "rss", &defaults::render("msg.log_rss", &[("rss", &mem), ("cap", &cfg.rss_cap_kb)]));
                crate::obs::trace::dump(defaults::text("diagnostics.trace_reason_rss"));
                // its own kind: the cap trip above is the one the crash-loop rule counts, this line only explains it
                health::log_event("memory", "breakdown", &sh.memory_line());
                if cfg_snapshot_on(&sh) {
                    // the snapshot first (workers report between requests), then the drain; later ticks leave the drain to that thread
                    if crate::memdiag::claim_snapshot() {
                        let s = sh.clone();
                        let workers = cfg.workers;
                        std::thread::spawn(move || {
                            crate::memdiag::capture(s.memory(), workers, s.cfg().rss_cap_kb, s.started.elapsed().as_secs());
                            begin_drain(&s, "rss", defaults::text("msg.exit_reason_rss"), true);
                        });
                    }
                } else {
                    begin_drain(&sh, "rss", defaults::text("msg.exit_reason_rss"), true);
                }
            }
        }
    }
}

/// The leak sentinel's step (mem::leak): sample when due; on a suspected leak write the evidence file, log the notice and record
/// the impact. Detection only: nothing is restarted or killed.
fn leak_sentinel(sh: &Arc<Shared>) {
    let now_s = health::now_ms() / 1000;
    let uptime_s = sh.started.elapsed().as_secs();
    if !crate::mem::leak::due(uptime_s, now_s) {
        return;
    }
    let Some(n) = crate::mem::leak::observe(crate::mem::leak::collect(now_s), uptime_s) else { return };
    let line = match crate::mem::leak::write_evidence(sh.memory_with_ledger(), health::now_ms()) {
        Ok(p) => format!("{} [{}]", n.text, p.display()),
        Err(e) => defaults::render("mem.leak_msg_evidence_failed", &[("text", &n.text), ("err", &e)]),
    };
    health::log_event("memory", "leak", &line);
    crate::agents::notify_coordinator(defaults::text("mem.leak_impact_kind"), &line);
    let kind = defaults::text("mem.leak_impact_kind");
    sh.telemetry.impact(kind, &n.top, crate::mem::leak::Level::Suspected.name(), "");
    sh.telemetry.with_metrics(|m| m.inc("memory_leak_notices", &[("top", &n.top)]));
}

/// Log the start or the end of a budget breach (one line per change, never one per sample).
fn report_budget_edge(edge: crate::budget::Edge, value: &str, limit: u64, msg: &str) {
    if let Some((bit, began)) = edge {
        let which = bit.name();
        let state = defaults::text(if began { "msg.state_budget_over" } else { "msg.state_budget_within" });
        health::log_event("budget", which, &defaults::render(msg, &[("state", &state), ("value", &value), ("limit", &limit)]));
    }
}

/// Whether a cap trip writes the memory snapshot before it drains.
fn cfg_snapshot_on(sh: &Shared) -> bool {
    sh.cfg().effective.boolean("diagnostics.mem_snapshot")
}

struct LockHolder {
    pid: String,
    live_engine: bool,
    answers: bool,
}

/// Take the singleton lock. Waits briefly for an outgoing (version-handoff) daemon to release it, but
/// gives up at once if a live daemon is already answering on the socket.
fn acquire_lock(lock_path: &Path, sock: &Path) -> Result<Result<std::fs::File, LockHolder>, std::io::Error> {
    let f = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(lock_path)?;
    let start = Instant::now();
    loop {
        // SAFETY: `f` is an open file owned by this scope, so its descriptor is valid; `flock` takes only the descriptor and a flag.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Ok(f));
        }
        let holder = lock_holder(lock_path, sock);
        if holder.answers {
            return Ok(Err(holder));
        }
        if start.elapsed() > defaults::millis("daemon.lock_wait_ms") {
            // the lock is held but nothing answers on the socket: a daemon that is draining, wedged, or gone without
            // releasing it; this start gives up (the client falls back to Node), and the line says why
            health::log_event(
                "lock_wait",
                "no_daemon",
                &defaults::render("msg.log_lock_no_daemon", &[("path", &lock_path.display()), ("pid", &holder.pid), ("live_engine", &holder.live_engine)]),
            );
            return Ok(Err(holder));
        }
        std::thread::sleep(defaults::millis("daemon.lock_poll_ms"));
    }
}

fn lock_holder(lock_path: &Path, sock: &Path) -> LockHolder {
    let pid = std::fs::read_to_string(lock_path).unwrap_or_default().trim().to_string();
    let live_engine = pid.parse::<u32>().is_ok_and(health::pid_is_engine);
    LockHolder { pid, live_engine, answers: crate::client::ping(sock).is_some() }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

fn real_home() -> Option<std::path::PathBuf> {
    // SAFETY: getpwuid reads the system passwd entry for this uid; a null result is handled below.
    let pwd = unsafe { libc::getpwuid(libc::getuid()) };
    if pwd.is_null() {
        return None;
    }
    // SAFETY: `pwd` is non-null and `pw_dir` is a NUL-terminated C string owned by libc for the life of this call.
    let dir = unsafe { std::ffi::CStr::from_ptr((*pwd).pw_dir) }.to_string_lossy();
    (!dir.is_empty()).then(|| std::path::PathBuf::from(dir.as_ref()))
}

fn live_state_dir(dir: &Path) -> bool {
    let Some(home) = real_home() else { return false };
    [
        home.join(defaults::text("paths.base_dir")).join(defaults::text("paths.state_dir")),
        home.join(defaults::text("paths.base_dir")).join(defaults::text("paths.live_state_dir")),
    ]
    .iter()
    .any(|p| same_path(dir, p))
}

/// What a running daemon stands on: its state directory, the lock file it holds (by inode), its socket, parent and executable.
#[derive(Clone)]
struct Footing {
    dir: std::path::PathBuf,
    lock: std::path::PathBuf,
    lock_ino: u64,
    sock: Option<(std::path::PathBuf, u64)>,
    parent: Option<libc::pid_t>,
    exe: Option<std::path::PathBuf>,
}

impl Footing {
    /// Why the daemon has lost its footing, if it has: the state directory or the executable is gone, or the lock file is
    /// gone or replaced (a new daemon could then start beside this one), or for non-live daemons the parent or socket is gone.
    fn lost(&self) -> Option<&'static str> {
        if !self.dir.is_dir() {
            return Some("state_dir_gone");
        }
        if std::fs::metadata(&self.lock).map(|m| m.ino()).ok() != Some(self.lock_ino) {
            return Some("lock_gone");
        }
        if let Some((sock, ino)) = &self.sock
            && std::fs::symlink_metadata(sock).map(|m| m.ino()).ok() != Some(*ino)
        {
            return Some("socket_gone");
        }
        if let Some(parent) = self.parent {
            // SAFETY: getppid takes no arguments and cannot fail.
            if unsafe { libc::getppid() } != parent {
                return Some("parent_gone");
            }
        }
        if self.exe.as_ref().is_some_and(|e| !e.exists()) {
            return Some("binary_gone");
        }
        None
    }
}

/// Every `daemon.orphan_check_ms`, check the daemon's [`Footing`]; once lost, log why and drain (a clean exit). The idle exit
/// (`daemon.idle_exit_s`) covers a daemon nobody talks to; this covers one whose files, parent, or socket were removed under it.
fn footing_watch(sh: Arc<Shared>, footing: Footing) {
    while !sh.draining.load(SeqCst) {
        std::thread::sleep(defaults::millis("daemon.orphan_check_ms"));
        // a drain that began during the sleep unlinked the socket itself: that is not a lost footing, and the drain is already running
        if sh.draining.load(SeqCst) {
            return;
        }
        if let Some(why) = footing.lost() {
            health::log_event("exit", "orphaned", why);
            begin_drain(&sh, "orphaned", why, false);
            return;
        }
    }
}

fn start_fail(code: &str, detail: &str) -> ! {
    health::log_event("start_fail", code, detail);
    let recorded = health::record_failure("start_fail", code, detail);
    health::exits::note("start_fail", &format!("{code}: {detail}"));
    health::exits::record_exit();
    // A start by the service manager that keeps failing obeys the same crash-loop rule: the failure above counts (start_fail is a
    // crashy kind), and once the rule trips this exits 0, which launchd (KeepAlive SuccessfulExit=false, no start limit) leaves alone
    // until the interval tick asks again after the cooldown. Below the threshold it exits 78 and the manager starts it again.
    // When the state directory cannot be written the failure cannot be counted and the rule would never trip, so a supervised start
    // exits 0 at once: the interval tick retries, instead of the manager re-running it every throttle interval for ever.
    if SUPERVISED.load(SeqCst) && (!recorded || health::crashloop_tripped(&crate::config::ClientConfig::from_env())) {
        std::process::exit(defaults::num("daemon.drain_timeout_exit_code") as i32);
    }
    std::process::exit(defaults::num("daemon.start_fail_exit_code") as i32);
}

fn io_code(e: &std::io::Error) -> String {
    format!("os{}", e.raw_os_error().unwrap_or(0))
}

/// The supervision counters of this start: `supervised_start` (by start reason) when the service manager started this daemon, and
/// `unit_kickstart` (by code) for the clients' asks to the service manager since the previous daemon started. Those asks are
/// logged by the hook client process, which has no metrics, so the daemon counts them from the event log when it starts.
fn count_supervision(sh: &Shared, supervised: bool, start_reason: &str) {
    if supervised {
        sh.telemetry.with_metrics(|m| m.inc("supervised_start", &[("reason", start_reason)]));
    }
    let events = health::events();
    let (start, ask) = (defaults::text("health.start_kind"), defaults::text("units.kickstart_log_kind"));
    // the current start is already logged; the one before it bounds the asks that led to this daemon
    let since = events.iter().rev().filter(|e| e.kind == start).nth(1).map_or(0, |e| e.ts);
    for e in events.iter().filter(|e| e.kind == ask && e.ts > since) {
        sh.telemetry.with_metrics(|m| m.inc("unit_kickstart", &[("code", e.code.as_str())]));
    }
}

/// Run the daemon until it drains: take the singleton lock, bind the socket, start the workers and the watchdog.
pub fn serve(start_reason: &str) -> i32 {
    crate::crash::mark_daemon(true);
    // set before the first thing that can fail, so a failed start by the service manager is recognised as one (see `start_fail`)
    SUPERVISED.store(crate::setup::supervise::supervised_reason(start_reason), SeqCst);
    // SQLite takes its allocator when it first starts, so this comes before anything opens a database
    if defaults::num("storage.sqlite_use_global_allocator") != 0 {
        let routed = crate::sqlalloc::route_through_global_allocator();
        crate::metrics::bump("sqlite_alloc_routing", &[("result", if routed { "routed" } else { "failed" })]);
        if !routed {
            health::log_event("sqlite", "alloc", defaults::text("msg.log_sqlite_alloc_failed"));
        }
    }
    // SAFETY: getppid takes no arguments and cannot fail. Capture it before any startup work so a scratch daemon whose
    // launcher dies during config/defaults loading still knows which parent it was started by.
    let initial_parent = unsafe { libc::getppid() };
    let sock = paths::socket();
    let lock_path = paths::lock_for(&sock);
    // state dir + socket dir: private (0700), ours, not a symlink
    for d in [Some(paths::dir()), sock.parent().map(Path::to_path_buf)].into_iter().flatten() {
        if !d.as_os_str().is_empty()
            && let Err(e) = limits::ensure_private_dir(&d)
        {
            start_fail(&e.code(), &e.to_string());
        }
    }
    let lock = match acquire_lock(&lock_path, &sock) {
        Ok(Ok(l)) => l,
        Ok(Err(holder)) => {
            eprintln!(
                "{}",
                defaults::render(
                    "msg.daemon_already_running",
                    &[("path", &sock.display()), ("pid", &holder.pid), ("live_engine", &holder.live_engine), ("answers", &holder.answers)]
                )
            );
            return 0;
        }
        Err(e) => start_fail(&io_code(&e), &defaults::render("msg.log_lock_fail", &[("path", &lock_path.display()), ("err", &e)])),
    };
    // We hold the flock, so no other daemon owns this socket. Verify before touching anything: if the
    // pid recorded in the lock file is still a live engine (flock not honoured here), do not steal.
    let prev: u32 = std::fs::read_to_string(&lock_path).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    if prev != 0 && prev != std::process::id() && health::pid_is_engine(prev) && crate::client::ping(&sock).is_some() {
        return 0;
    }
    // A start by the service manager obeys the crash-loop rule the clients obey, and counts as a daemon start for its spawn-rate
    // half: a binary that dies at once is started again at the manager's throttle, so without this nothing would ever stop that
    // loop. Stopped, `serve` exits 0 (which the supervisor leaves alone) and the interval tick asks again after the cooldown.
    let supervised = SUPERVISED.load(SeqCst);
    if supervised {
        if health::crashloop_tripped(&crate::config::ClientConfig::from_env()) {
            health::exits::note("crashloop", defaults::text("health.exit_detail_crashloop"));
            health::exits::record_exit();
            return 0;
        }
        health::log_event("supervised_start", start_reason, defaults::text("msg.log_supervised_start"));
    }
    crate::memdiag::apply_decay_if_untuned();
    // our own stale temp entries (named prefixes, older than the configured age) go; a directory of thousands is scanned off the start path
    std::thread::spawn(|| {
        crate::tmpsweep::sweep_configured();
    });
    crate::jev::shared::set_resident();
    health::reap_marker();
    // only now: the previous daemon's note is read. Written here, so the file the requests write to is made before the first of them
    crate::crashnote::sample_footprint();
    health::write_crash_breadcrumb(&crate::crashnote::Note { request: defaults::text("health.start_kind"), ..Default::default() });
    crate::discard::harmless(lock.set_len(0)); // keep: best effort, fail-open
    crate::discard::harmless((&lock).write_all(std::process::id().to_string().as_bytes())); // keep: best effort, fail-open
    // a stale socket FILE (from a dead daemon) is removed; anything else at that path is left alone
    if let Ok(m) = std::fs::symlink_metadata(&sock) {
        if m.file_type().is_socket() {
            crate::discard::harmless(std::fs::remove_file(&sock)); // keep: cleanup that raced; an absent file is the goal state
        } else {
            start_fail("unsafe_dir", &defaults::render("msg.log_not_socket", &[("path", &sock.display())]));
        }
    }
    let listener = match UnixListener::bind(&sock) {
        Ok(l) => l,
        Err(e) => {
            let code = if sock.as_os_str().len() >= defaults::num("paths.socket_max_len") as usize { "path_too_long".to_string() } else { io_code(&e) };
            start_fail(&code, &defaults::render("msg.log_bind_fail", &[("path", &sock.display()), ("err", &e)]));
        }
    };
    crate::discard::harmless(std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))); // keep: best effort, fail-open
    listener.set_nonblocking(true).ok_logged("daemon_listener_nonblocking");
    // SAFETY: all three handlers are `extern "C"` fns that only store to an atomic, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGHUP, on_hup as extern "C" fn(libc::c_int) as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_term as extern "C" fn(libc::c_int) as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_int as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
    // Config is read once the singleton lock is ours, so a refused second daemon never logs a config error twice.
    let store = crate::cfgstore::ConfigStore::load();
    // a daemon a hook or a service started takes its root from that starter's environment or from the snapshot cache, either of which
    // another session's plugin may have set: ask for the host's live root. A deploy routine and a manual start chose theirs on purpose.
    let chosen = [health::starts::reason("routine"), health::starts::reason("manual")].contains(&start_reason);
    if !chosen && let Some(live) = crate::bootstrap::recorded_root().and_then(|r| r.to_str().map(str::to_string)) {
        store.offer_root(&live, &|| defaults::render("msg.cfg_log_root_start", &[("reason", &start_reason)]));
    }
    let cfg = store.snapshot().config.clone();
    let rlimit = limits::apply_mem_limit(cfg.mem_mb);
    let nofile = limits::apply_nofile(defaults::num("daemon.nofile"));
    limits::apply_nice(cfg.nice);
    health::exits::mark_start();
    health::starts::record(start_reason);
    health::write_marker();
    health::clear_env_failure();
    crate::failopen::clear_notice();
    let starts = next_start_count();
    health::start_log_thread();
    health::log_event("start", "-", &defaults::render("msg.log_start", &[("version", &crate::version()), ("pid", &std::process::id()), ("rlimit", &rlimit)]));
    health::log_event(
        defaults::text("daemon.nofile_log_kind"),
        &nofile,
        &defaults::render("daemon.nofile_log_detail", &[("want", &defaults::num("daemon.nofile")), ("limit", &limits::nofile_limit())]),
    );
    crate::client::release_spawn_lock();
    crate::dispatch::sweep_stale_spool();

    crate::mem::register_defaults_leak();
    crate::defaults::bundle::register_mem();
    crate::transcript::store::register_mem();
    let rules_path = paths::rules_file();
    let host_rules = crate::layers::load_host_rules(&rules_path, defaults::env_var("rules").is_some()).map(|(r, _)| r).unwrap_or_default();
    let mut sh = Shared::new(cfg, &crate::version(), host_rules, rules_path);
    sh.config = store;
    sh.rlimit = rlimit;
    sh.nofile = nofile;
    sh.starts = starts;
    // Storage is opened after the singleton lock, so only one daemon ever writes the databases. A storage failure
    // is logged and the daemon serves hooks anyway (they never depend on storage); impact then stays in memory.
    match crate::db::Db::open(&paths::dir()) {
        Ok(db) => sh.attach_db(db),
        Err(e) => {
            health::log_event("storage", e.code(), &e.to_string());
            sh.storage = e.code().to_string();
        }
    }
    drain_spool(&sh); // writes spooled while the engine was down, before any new one
    crate::memstat::configure_measure_from_defaults(); // the per-call memory knobs, from the defaults the owner's files overlay
    let sh = Arc::new(sh);
    crate::setup::supervise::trim_unit_log(&paths::dir());
    count_supervision(&sh, supervised, start_reason);
    {
        let s = sh.clone();
        crate::db::set_panic_restart(Some(Arc::new(move |thread| {
            let why = defaults::render("msg.thread_panic_restart", &[("thread", &thread)]);
            begin_drain(&s, "thread_panic", &why, false);
        })));
    }
    // events from other processes (the hook dispatcher, one-shot commands) arrive through the inbox; events from inside
    // this process (Jev, health snapshots) go straight to the recorder
    sh.telemetry.set_inbox(crate::telemetry::emit::inbox_path());
    {
        let weak = Arc::downgrade(&sh);
        crate::telemetry::emit::install(Box::new(move |ev| {
            if let Some(sh) = weak.upgrade() {
                sh.telemetry.event(ev);
            }
        }));
    }
    crate::wire::announce();
    for i in 0..sh.cfg().workers {
        let s = sh.clone();
        let name: &'static str = "worker";
        spawn_service(&sh, name, Arc::new(move || worker(s.clone(), i)));
    }
    {
        let s = sh.clone();
        spawn_service(&sh, "watchdog", Arc::new(move || watchdog(s.clone())));
    }
    {
        // the daemon's footing, as it is now: a test (or an uninstall) that removes the state dir or the binary under a
        // running daemon must not leave it running for hours with nothing that can reach or stop it
        let non_live = !live_state_dir(&paths::dir());
        let sock_footing = non_live.then(|| std::fs::symlink_metadata(&sock).ok().map(|m| (sock.clone(), m.ino()))).flatten();
        // only a hand-started serve is bound to its launcher: the engine's own detached spawns (a hook client, the installer)
        // exit right after starting the daemon, so their parent going away says nothing about the daemon's footing
        let parent = (non_live && start_reason == crate::health::starts::reason("manual")).then_some(initial_parent);
        let footing = Footing {
            dir: paths::dir(),
            lock: lock_path.clone(),
            lock_ino: lock.metadata().map(|m| m.ino()).unwrap_or(0),
            sock: sock_footing,
            parent,
            exe: std::env::current_exe().ok(),
        };
        let s = sh.clone();
        spawn_service(&sh, "footing_watch", Arc::new(move || footing_watch(s.clone(), footing.clone())));
    }
    start_scheduler(&sh);
    start_devswarm(&sh);
    // the guards' first interpreter probes, warmed in the background: the first guard call after the start finds them kept
    crate::discard::logged("probe_prewarm_thread", std::thread::Builder::new().name("ah-probe-prewarm".into()).spawn(crate::script::host_spawn::prewarm));
    {
        let s = sh.clone();
        spawn_service(&sh, "telemetry_flusher", Arc::new(move || telemetry_flusher(s.clone())));
    }
    // owner force: only this process records consent, mints and consumes grants
    crate::ownerforce::arm(Some(owner_force_notice));
    accept_loop(&sh, &listener);
    sh.loop_ended.store(true, SeqCst); // the shutdown tail below is bounded by the drain timer, not judged as a stalled loop
    crate::wire::withdraw();
    crate::dssup::ingest::join_all(); // a monitor call in flight has already taken its messages off the native queue
    if let Some(db) = &sh.db {
        sh.telemetry.flush(); // telemetry recorded since the last flush (D78)
        sh.telemetry.snapshot_metrics(); // the counters as they are at exit
        sh.db_closing.store(true, SeqCst);
        db.close(); // everything queued commits before the process exits
        sh.db_closed.store(true, SeqCst);
    }
    crate::proc::kill_all(); // a scheduled job still running must not outlive its daemon
    health::clear_marker();
    health::exits::record_exit();
    let by_term = TERM_DRAIN.load(SeqCst);
    health::log_event("exit", if by_term { "sigterm" } else { "clean" }, if by_term { defaults::text("msg.exit_reason_sigterm") } else { "drained" });
    health::flush_log();
    // The socket was unlinked when the drain began (a successor may already own that path); the lock
    // file is never removed (that would let two daemons hold different inodes) and is released on exit.
    if by_term && supervised { drain_exit_code(true, true) } else { 0 }
}

/// Start the DevSwarm wiring (lane dswire): nothing at all unless DevSwarm is detected and `devswarm_rt.mode` is not `off`.
fn start_devswarm(sh: &Arc<Shared>) {
    let Some(home) = defaults::env_var("home").map(std::path::PathBuf::from) else { return };
    let weak = Arc::downgrade(sh);
    let sink: crate::dswire::Sink = Arc::new(move |f| {
        if let Some(sh) = weak.upgrade() {
            sh.telemetry.with_metrics(|m| f(m));
        }
    });
    let s = sh.clone();
    let stop: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || s.draining.load(SeqCst));
    // `devswarm_rt.mode` is read from the daemon's live configuration, so an edit (on, observe, off) takes effect without a restart
    let weak = Arc::downgrade(sh);
    let mode: crate::dswire::ModeSource = Box::new(move || {
        weak.upgrade().map_or(crate::devswarm_rt::Mode::Off, |sh| crate::devswarm_rt::Mode::parse(&sh.cfg().effective.text("devswarm_rt.mode")))
    });
    crate::dswire::Wire::start_with(&home, &paths::dir(), sh.db.clone(), sink, stop.clone(), mode); // None is the inert case: nothing was started
    // the native ingest drain: nothing at all unless devswarm_ingest.mode is `engine` (the Node ingest daemons drain otherwise)
    let s = sh.clone();
    let restart: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |thread| {
        let why = defaults::render("msg.thread_panic_restart", &[("thread", &thread)]);
        begin_drain(&s, "thread_panic", &why, false);
    });
    crate::dssup::ingest::start(&home, &paths::dir(), stop, restart);
}

/// Start the scheduler's ticker (D33). Its engine-side jobs (maintain, backup, the metrics snapshot, the spool drain)
/// run inside this daemon; the in-process ones reach the daemon through a weak handle, so the scheduler never keeps it
/// alive.
fn start_scheduler(sh: &Arc<Shared>) {
    use crate::schedule::{FileSource, InProc, Observer, PlannedDelivery, Scheduler, Setting};
    let weak = Arc::downgrade(sh);
    let inproc: InProc = Box::new(move |action| {
        let Some(sh) = weak.upgrade() else { return Err(defaults::text("msg.schedule_daemon_gone").to_string()) };
        match action {
            "metrics_snapshot" if sh.telemetry.snapshot_metrics() => Ok(String::new()),
            "metrics_snapshot" => Err(defaults::text("msg.schedule_snapshot_failed").to_string()),
            "spool_drain" => {
                let r = drain_spool(&sh);
                Ok(serde_json::json!({"applied": r.applied, "quarantined": r.quarantined, "left": r.left}).to_string())
            }
            "telemetry_rollup" => sh.telemetry.rollup(sh.cfg().effective.num("telemetry.retention_days")).map(|v| v.to_string()),
            "procwatch" => {
                let home = defaults::env_var("home").unwrap_or_default();
                let rec = |kind: &str, class: &str, reason: &str| {
                    sh.telemetry.impact(kind, class, reason, "");
                    sh.telemetry.with_metrics(|m| m.inc("procwatch_events", &[("kind", kind), ("class", class)]));
                };
                crate::procwatch::run_job(&crate::paths::dir(), &home, &rec)
            }
            "thread_watch" => {
                let home = defaults::env_var("home").unwrap_or_default();
                let rec = |kind: &str, class: &str, reason: &str| {
                    sh.telemetry.impact(kind, class, reason, "");
                    sh.telemetry.with_metrics(|m| m.inc("procwatch_events", &[("kind", kind), ("class", class)]));
                };
                crate::procwatch::threads::run_job(&home, &rec)
            }
            "test_panic" if sh.cfg().test_hooks => std::panic::resume_unwind(Box::new(defaults::text("msg.reply_test_panic").to_string())),
            "engine_currency" => {
                let home = defaults::env_var("home").unwrap_or_default();
                let count = |result: &str| sh.telemetry.with_metrics(|m| m.inc("engine_currency_check", &[("result", result)]));
                crate::currency::run_job(&home, &count)
            }
            "shadow_report" => crate::nodeback::report::scheduled(),
            "devswarm_reconcile" => Ok(crate::dswire::scheduled()),
            "devswarm_supervisor" => Ok(crate::dssup::cli::scheduled()),
            "noop" => Ok(String::new()),
            other => Err(defaults::render("msg.schedule_unknown_action", &[("job", &"-"), ("action", &other)])),
        }
    });
    let weak = Arc::downgrade(sh);
    let observe: Observer = Box::new(move |job, status, catch_up| {
        if let Some(sh) = weak.upgrade() {
            sh.telemetry.with_metrics(|m| {
                m.inc("schedule_runs", &[("job", job), ("status", status)]);
                if catch_up {
                    m.inc("schedule_missed", &[("job", job)]);
                }
            });
        }
    });
    let weak = Arc::downgrade(sh);
    let setting: Setting = Box::new(move |key| weak.upgrade().map(|sh| sh.cfg().effective.num(key)).unwrap_or_else(|| defaults::num(key)));
    let sched = Arc::new(Scheduler::new(&FileSource::standard(sh.cfg().test_hooks), sh.db.clone(), inproc, Box::new(PlannedDelivery), observe, setting));
    let weak = Arc::downgrade(sh);
    sched.set_cpu_observer(Box::new(move |job, us| {
        if let Some(sh) = weak.upgrade() {
            sh.telemetry.with_metrics(|m| m.add("schedule_cpu_us", &[("job", job)], us));
        }
    }));
    crate::discard::harmless(sh.sched.set(sched.clone())); // keep: best effort, fail-open
    let s = sh.clone();
    spawn_service(sh, "scheduler", Arc::new(move || sched.run_ticker(&|| s.draining.load(SeqCst))));
}

/// The `schedule` control verb: `list`, `run job=<name>`, `history [job=<name>] [limit=<n>]`.
fn schedule_ctl(sh: &Shared, args: &str) -> serde_json::Value {
    let Some(sched) = sh.sched.get() else { return serde_json::json!({"running": true, "jobs": []}) };
    match args.split_whitespace().next().unwrap_or("list") {
        "run" => sched.run_now(&kv(args, "job")),
        "history" => {
            let limit = kv(args, "limit").parse().unwrap_or(defaults::num("schedule.history_default") as usize);
            let runs = sh
                .db
                .as_ref()
                .and_then(|db| db.read(|c| crate::schedule::history(c, &kv(args, "job"), limit)).ok_logged("schedule_history_read"))
                .unwrap_or_default();
            serde_json::json!({"running": true, "runs": runs})
        }
        _ => sched.list(),
    }
}

/// Stores the telemetry recorded in memory every `telemetry.flush_ms` (D78), reading the interval from the active config
/// each round so an edit applies without a restart. Everything recorded after the last flush is lost on `kill -9`.
fn telemetry_flusher(sh: Arc<Shared>) {
    let slice = defaults::millis("daemon.worker_wait_ms");
    let (mut last, mut last_health) = (Instant::now(), Instant::now());
    while !sh.draining.load(SeqCst) {
        std::thread::sleep(slice);
        let cfg = sh.cfg();
        if last_health.elapsed() >= Duration::from_millis(cfg.effective.num("telemetry.health_snapshot_ms")) {
            last_health = Instant::now();
            sh.telemetry.event(sh.health_event());
            limits::fd_watch();
        }
        if last.elapsed() >= Duration::from_millis(cfg.effective.num("telemetry.flush_ms")) {
            last = Instant::now();
            if sh.db.is_some() {
                sh.telemetry.flush();
            }
        }
    }
}

fn next_start_count() -> u64 {
    let p = paths::dir().join("starts");
    let n = std::fs::read_to_string(&p).ok().and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0) + 1;
    if let Err(e) = crate::atomic::write(&p, n.to_string()) {
        // the restart count would stall, and `restarts` in `status` with it
        health::log_event("start", "count_write_failed", &e.to_string());
    }
    n
}

/// An `accept` that failed for a reason other than "nothing pending" (review finding 5): counted in `accept_errors` (by
/// errno), logged at most once per `discard.log_interval_ms`, then the loop sleeps `daemon.accept_error_backoff_ms` before
/// polling again, so a full descriptor table cannot turn the accept loop into a busy spin.
fn accept_error(sh: &Shared, e: &std::io::Error) -> String {
    let code = io_code(e);
    ACCEPT_ERRORS.fetch_add(1, SeqCst);
    sh.telemetry.with_metrics(|m| m.inc("accept_errors", &[("code", code.as_str())]));
    crate::discard::note("daemon_accept_error", &defaults::render("msg.log_accept_error", &[("code", &code), ("err", e)]));
    std::thread::sleep(defaults::millis("daemon.accept_error_backoff_ms"));
    code
}

/// Accept calls that failed with something other than "nothing pending" (EMFILE and the like), since start.
pub static ACCEPT_ERRORS: AtomicU64 = AtomicU64::new(0);

/// Refused connections currently being drained by [`shed_close_gracefully`].
static SHED_DRAINING: AtomicU64 = AtomicU64::new(0);

/// Close a refused connection after its BUSY frame so the client can still read that frame. Closing a socket that holds unread
/// request bytes sends a reset, and a reset discards what the peer has not read yet (or fails its write): the client then reports
/// a transport error instead of BUSY. So: half-close the write side (the BUSY frame is delivered, then EOF), and discard the
/// request the client already sent until it closes, `daemon.shed_drain_ms` or `daemon.shed_drain_bytes` pass. The wait is on a
/// small thread (at most `daemon.shed_drain_threads` at once) so the accept loop never waits; past the cap, or if no thread can be
/// started, the connection is closed at once as before (fail-open, additive).
fn shed_close_gracefully(s: UnixStream) {
    let (limit, bytes) = (defaults::millis("daemon.shed_drain_ms"), defaults::num("daemon.shed_drain_bytes"));
    let (cap, chunk) = (defaults::num("daemon.shed_drain_threads"), defaults::num("io.small_chunk_bytes") as usize);
    shed_drain_in_background(s, limit, bytes, cap, chunk, &SHED_DRAINING);
}

/// The body of [`shed_close_gracefully`] with its limits passed in. True when a drain thread took the connection; false when it
/// was closed at once (zero `limit`, write half-close failed, `cap` drains already running, or no thread could be started).
fn shed_drain_in_background(s: UnixStream, limit: Duration, bytes: u64, cap: u64, chunk: usize, used: &'static AtomicU64) -> bool {
    if limit.is_zero() || s.shutdown(std::net::Shutdown::Write).is_err() {
        return false;
    }
    if !shed_slot_take(used, cap) {
        return false;
    }
    let spawned = std::thread::Builder::new().name("ah-shed-drain".into()).spawn(move || {
        let mut s = s;
        shed_drain(
            |buf, wait| {
                s.set_nonblocking(false)?;
                s.set_read_timeout(Some(wait))?;
                s.read(buf.as_mut_slice())
            },
            limit,
            bytes,
            chunk,
        );
        used.fetch_sub(1, SeqCst);
    });
    if spawned.is_err() {
        used.fetch_sub(1, SeqCst); // the closure (and the socket) is dropped: closed at once
        return false;
    }
    true
}

/// Take one drain slot out of `cap`; false (nothing taken) when all are in use. The caller gives it back with `fetch_sub(1)`.
fn shed_slot_take(used: &AtomicU64, cap: u64) -> bool {
    if used.fetch_add(1, SeqCst) >= cap {
        used.fetch_sub(1, SeqCst);
        return false;
    }
    true
}

/// Discard up to exactly `bytes` bytes via `read(buf, wait)` (which must give up after `wait`), reading at most `chunk` bytes at
/// a time and never more than the budget left, for at most `limit` in total. Stops at EOF, an error, the byte budget or the time
/// budget. Returns the number of bytes discarded.
fn shed_drain(mut read: impl FnMut(&mut Vec<u8>, Duration) -> std::io::Result<usize>, limit: Duration, bytes: u64, chunk: usize) -> u64 {
    let (end, mut left) = (Instant::now() + limit, bytes);
    let mut buf = vec![0u8; chunk];
    while left > 0 {
        let Some(wait) = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else { break };
        buf.truncate(usize::try_from(left).unwrap_or(usize::MAX)); // never read past the budget left (only shrinks, on the last reads)
        match read(&mut buf, wait) {
            Ok(0) => break,
            Ok(n) => left = left.saturating_sub(n as u64),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    bytes - left
}

/// Answer a connection the full queue refused BUSY (the client falls back by its capacity rules) and close it gracefully.
fn answer_busy(sh: &Shared, mut s: UnixStream) {
    sh.stats.busy.fetch_add(1, SeqCst);
    note_busy_reason(sh, BusyWhy::Queue);
    sh.telemetry.with_metrics(|m| m.inc("busy_replies", &[]));
    crate::failopen::note(defaults::text("fail_open.reason_busy"), defaults::text("fail_open.check_none"), defaults::text("msg.reply_busy_detail"));
    crate::failopen::drain_into(&sh.telemetry);
    s.set_nonblocking(true).ok_logged("daemon_busy_nonblocking");
    let frame = Reply::Busy.frame();
    match s.write(&frame) {
        Ok(n) if n == frame.len() => shed_close_gracefully(s),
        _ => {
            REPLY_WRITE_ERRORS.fetch_add(1, SeqCst); // a short write, a full socket buffer (WouldBlock) or a gone peer
        }
    }
}

/// The first `overload.peek_bytes` of a new connection that have arrived, without consuming or waiting for them (#969): what the
/// client has not sent yet is not there, and the request is then classed `overload.class_unknown`.
fn peek_head(s: &UnixStream) -> Vec<u8> {
    let mut buf = vec![0u8; defaults::num("overload.peek_bytes") as usize];
    // SAFETY: `buf` is a live, writable buffer of `buf.len()` bytes and the descriptor is the open, accepted socket.
    let got = unsafe { libc::recv(s.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_PEEK | libc::MSG_DONTWAIT) };
    buf.truncate(usize::try_from(got).unwrap_or(0));
    buf
}

fn accept_loop(sh: &Arc<Shared>, listener: &UnixListener) {
    note_qos(sh, crate::qos::apply_self("accept"));
    let me = limits::uid();
    let fd = listener.as_raw_fd();
    let mut last_check = Instant::now();
    // accept failures since the last accepted connection: (OS error code, count)
    let mut failing: Option<(String, u64)> = None;
    // a connection was accepted after the last accept error (the recovery line is then due)
    let mut accepted_since_error = false;
    loop {
        sh.loop_beat.store(sh.ms().max(1), SeqCst); // never the not-started value
        let st = sh.stall_ms.swap(0, SeqCst);
        if st > 0 {
            std::thread::sleep(Duration::from_millis(st)); // test hook: simulate a wedged loop
        }
        if TERM.swap(false, SeqCst) {
            if !sh.draining.load(SeqCst) {
                TERM_DRAIN.store(true, SeqCst);
            }
            begin_drain(sh, "sigterm", defaults::text("msg.exit_reason_sigterm"), false);
        }
        if INT.swap(false, SeqCst) {
            if crate::metrics::recent_on() {
                sh.telemetry.with_metrics(|m| m.inc("sigint_drains", &[]));
            }
            begin_drain(sh, "sigint", defaults::text("msg.exit_reason_sigint"), false);
        }
        let draining = sh.draining.load(SeqCst);
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let timeout = defaults::num(if draining { "daemon.drain_poll_ms" } else { "daemon.accept_poll_ms" }) as i32;
        // SAFETY: `pfd` is a live, writable `pollfd` and the count passed is 1.
        unsafe { libc::poll(&mut pfd, 1, timeout) };
        let mut got_any = false;
        loop {
            sh.loop_beat.store(sh.ms().max(1), SeqCst);
            let s = match listener.accept() {
                Ok((s, _)) => s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break, // nothing pending: back to poll
                Err(e) if matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted) => continue,
                Err(e) => {
                    // EMFILE, ENFILE, ENOBUFS, ENOMEM: the connection stays pending, so poll fires again at once and the loop
                    // would spin at full CPU until a descriptor frees up. Count it, say why (rate-limited), and back off.
                    let n = failing.as_ref().map_or(0, |f| f.1);
                    failing = Some((accept_error(sh, &e), n + 1));
                    accepted_since_error = false;
                    break;
                }
            };
            accepted_since_error = true;
            got_any = true;
            if !limits::peer_allowed(&s, me) {
                sh.stats.rejected.fetch_add(1, SeqCst);
                sh.telemetry.with_metrics(|m| m.inc("rejected_peers", &[]));
                continue; // dropped: another uid never gets a reply
            }
            // #969: the request's admission class, from its first bytes (peeked, never waited for: unread = guard)
            let head = if crate::overload::enabled() { peek_head(&s) } else { Vec::new() };
            let read = crate::overload::classify_read(&head);
            let (class, event) = read.unwrap_or_else(|| crate::overload::classify(&head));
            let mut q = lk(&sh.queue);
            // requests ahead of this one: the queued ones and those a worker is serving now
            let in_flight = q.len() as u64 + sh.busy_since.iter().filter(|b| b.load(SeqCst) != 0).count() as u64;
            let item = crate::overload::Item {
                conn: s,
                at: Instant::now(),
                in_flight,
                class,
                event,
                limited: false,
                unread: crate::overload::enabled() && read.is_none(),
                session: crate::overload::enabled().then(|| crate::overload::session_of(&head)).flatten(),
            };
            // a request whose event carries a recorder is never evicted (its state is what a later guard reads)
            let refused = match q.push(item, sh.cfg().queue, |v| crate::overload::evictable(v.event)) {
                crate::overload::Admit::Queued => {
                    sh.depth.fetch_add(1, SeqCst);
                    None
                }
                // a full queue made room by refusing the newest request of a lower class (the depth is unchanged)
                crate::overload::Admit::Evicted(v) => Some((v, true)),
                crate::overload::Admit::Rejected(v) => Some((v, false)),
            };
            crate::invariant!(
                "daemon/queue",
                sh.depth.load(SeqCst) == q.len(),
                defaults::render("msg.inv_queue_push", &[("depth", &sh.depth.load(SeqCst)), ("len", &q.len())])
            );
            drop(q);
            match refused {
                None => sh.cv.notify_one(),
                Some((v, evicted)) => {
                    if crate::overload::enabled() {
                        let what = if evicted { "overload.what_evicted" } else { "overload.what_rejected" };
                        crate::overload::count(defaults::text(what), v.class, v.event);
                    }
                    if evicted {
                        sh.cv.notify_one(); // for the request that took its place
                    }
                    answer_busy(sh, v.conn);
                }
            }
        }
        // accepts work again: say so once the line can be written (the descriptor table may still be full right after one
        // accept, and the failure's own line may never have reached the log); kept and retried each round until written
        if accepted_since_error
            && let Some((code, n)) = failing.take()
            && !health::try_log_event("accept", "recovered", &defaults::render("msg.log_accept_recovered", &[("n", &n), ("code", &code)]))
        {
            failing = Some((code, n));
        }
        if draining && !got_any && lk(&sh.queue).is_empty() && sh.busy_since.iter().all(|b| b.load(SeqCst) == 0) && !sh.reloading.load(SeqCst) {
            return; // queue drained, nothing in flight (a reload thread still running keeps the loop, so the close never races it)
        }
        // SIGHUP, a rules-file change or a settled config-file change (D18): reloaded on a thread of its own, never here (#908)
        if !draining {
            reload_tick(sh, &mut last_check);
        }
    }
}

#[cfg(test)]
#[path = "daemon_overload/tests.rs"]
mod overload_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// T-1245: the notice of a grant goes to the account's mailbox from the account's own daemon and from one moved for good, never from
    /// a daemon beside the account's engine, and never from a test build into the real home.
    #[test]
    fn a_scratch_daemon_never_posts_a_grant_notice_into_the_accounts_mailbox() {
        let lab = crate::testtmp::path(format!("ah-notice-home-{}", std::process::id()));
        let (home, owner, other) = (lab.join("home"), lab.join("home/state"), lab.join("other"));
        let bin = owner.join(defaults::text("rollback.bin_dir"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let ask = |forbidden: Option<&Path>, state: &Path| notice_home(Some(home.clone()), forbidden, &owner, state);
        assert_eq!(ask(None, &other), Ok(home.clone()), "moved for good");
        std::fs::write(bin.join(defaults::text("rollback.bin_name")), "").unwrap();
        assert_eq!(ask(None, &owner), Ok(home.clone()), "the account's own daemon");
        assert!(ask(None, &other).is_err_and(|why| why.contains(&bin.display().to_string())), "a scratch daemon names the other engine");
        assert!(ask(Some(&home), &owner).is_err(), "a test build and the real home");
        assert!(notice_home(None, None, &owner, &owner).is_err(), "no home");
    }

    #[test]
    fn answer_backpressure_waits_for_the_client_to_drain_the_socket() {
        let (mut server, mut client) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        let mut filled = 0;
        loop {
            match server.write(&[0; 8192]) {
                Ok(0) => panic!("closed socket"),
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("{e}"),
            }
        }
        let mut cfg = Config::from_env();
        cfg.write_deadline = Duration::from_secs(5);
        let reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let mut buf = Vec::new();
            client.read_to_end(&mut buf).unwrap();
            buf
        });
        let reply = Reply::Ok("verdict".into());
        assert!(write_reply_after(&mut server, b"prefix", &reply, &cfg));
        drop(server);
        let received = reader.join().unwrap();
        assert_eq!(&received[filled..], [b"prefix".as_slice(), &reply.frame()].concat());
    }

    #[test]
    fn rollup_reply_is_cut_to_the_newest_buckets_that_fit() {
        let rows: Vec<_> = (0..40).map(|i| serde_json::json!({"bucket_ms": i, "pad": "x".repeat(1000)})).collect();
        let mut v = serde_json::json!({"running": true, "rollups": rows});
        fit_rollups(&mut v, 10_000);
        let kept = v["rollups"].as_array().unwrap();
        assert!(v.to_string().len() <= 10_000 && !kept.is_empty());
        assert_eq!(kept.last().unwrap()["bucket_ms"], 39, "the newest bucket stays");
        assert_eq!((v["truncated"].clone(), v["buckets_dropped"].as_u64()), (serde_json::json!(true), Some(40 - kept.len() as u64)));
        let mut small = serde_json::json!({"rollups": [{"a": 1}]});
        fit_rollups(&mut small, 10_000);
        assert!(small.get("truncated").is_none());
    }

    fn hook(code: i32, out: &str, err: &str) -> crate::dispatch::combine::HookResult {
        crate::dispatch::combine::HookResult { id: "g".into(), code: Some(code), out: out.into(), err: err.into() }
    }

    #[test]
    fn a_block_is_logged_with_the_text_the_host_gives_the_model_whatever_channel_carried_it() {
        // a Stop guard blocks with exit 0 and a JSON reason on stdout: its stderr is empty, and it used to be logged as ""
        let json = r#"{"decision":"block","reason":"claim evidence guard: x has no matching check.\nDo instead: run it."}"#;
        assert_eq!(block_text_of(&hook(0, json, "")), "claim evidence guard: x has no matching check.\nDo instead: run it.");
        // a PreToolUse deny
        let deny = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"no edits here"}}"#;
        assert_eq!(block_text_of(&hook(0, deny, "")), "no edits here");
        // exit 2 with stderr
        assert_eq!(block_text_of(&hook(2, "", "stopped: reason\n")), "stopped: reason");
        // a JSON block with no reason falls back to stderr
        assert_eq!(block_text_of(&hook(0, r#"{"decision":"block"}"#, "why on stderr\n")), "why on stderr");
        // exit 2 with a JSON reason and a different stderr: both channels are kept; a stderr that repeats the reason is not doubled
        let both = block_text_of(&hook(2, r#"{"decision":"block","reason":"json says"}"#, "stderr says\n"));
        assert_eq!(both, format!("json says{}stderr says", defaults::text("telemetry.block_channel_joiner")));
        assert_eq!(block_text_of(&hook(2, r#"{"decision":"block","reason":"same"}"#, "same\n")), "same");
    }

    /// T-381: a worker stalled in a step before the first check is named by that step. The stall is real: the memo key opens the
    /// transcript, a pipe nobody writes to yet.
    #[test]
    fn a_stall_in_a_labelled_step_names_the_step_in_the_watchdog_line() {
        if !crate::dispatch::stopmemo::tests::switched_on() {
            return;
        }
        crate::defaults::init().unwrap();
        let dir = crate::testtmp::path(format!("ah-step-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a stale scratch directory
        std::fs::create_dir_all(&dir).unwrap();
        let pipe = dir.join("t.jsonl");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let slot = Arc::new(Mutex::new(crate::deadline::Doing::default()));
        let worker = {
            let (slot, pipe) = (slot.clone(), pipe.clone());
            std::thread::spawn(move || {
                crate::deadline::set_doing(slot);
                let meta = crate::dispatch::native::Meta {
                    host: "claude".into(),
                    event: "Stop".into(),
                    tool: None,
                    root: None,
                    env: Default::default(),
                    only: Some(Vec::new()),
                    plan: vec![],
                    cfg: String::new(),
                    payload_sha1: None,
                    deadline_ms: None,
                    load_permille: None,
                    notice: None,
                };
                let p = serde_json::json!({"session_id": "s-step", "hook_event_name": "Stop", "transcript_path": pipe});
                crate::dispatch::native::evaluate(&meta, &p, &|_| false, &|_, _, _| {});
            })
        };
        let label = defaults::text("daemon.step_stopmemo");
        let limit = Instant::now() + Duration::from_secs(10);
        let doing = loop {
            let d = slot.lock().unwrap().clone();
            if d.wait.is_some_and(|(l, _)| l == label) {
                break d;
            }
            assert!(Instant::now() < limit, "the step was never published: {d:?}");
            std::thread::sleep(Duration::from_millis(5));
        };
        let line = stuck_detail(0, &doing, 9000, None);
        assert!(line.contains(label), "{line}");
        drop(std::fs::OpenOptions::new().write(true).open(&pipe).unwrap()); // ends the worker's read
        worker.join().unwrap();
        assert_eq!(slot.lock().unwrap().wait, None, "the step ends with its scope");
    }

    /// R0 (#969 hardening): at load 80 on 16 cores a host call blocked past stuck_ms produced a watchdog exit that counted as a
    /// crash; client.crash_n of them within client.crash_window_s latched the engine off for client.crash_cooldown_s, every guard
    /// passing meanwhile. Exits taken under load must not latch; the same exits on an idle machine still must.
    #[test]
    fn watchdog_exits_under_load_never_latch_the_crash_loop_but_idle_ones_still_do() {
        let _turn = health::STATE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("AH_ENGINE_DIR");
        let cfg = crate::config::ClientConfig::from_env();
        let run = |name: &str, load: Option<f64>| -> bool {
            let dir = crate::testtmp::path(format!("ah-r0-latch-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // SAFETY: a test-only env mutation; the tests that read AH_ENGINE_DIR in this process take STATE_TURN first.
            unsafe { std::env::set_var("AH_ENGINE_DIR", &dir) };
            for code in std::iter::repeat_n(["stuck", "stall"], cfg.crash_n + 1).flatten() {
                watchdog_exit(load, code, "test", "test");
            }
            let tripped = health::crashloop_tripped(&cfg);
            crate::discard::harmless(std::fs::remove_dir_all(&dir));
            tripped
        };
        let loaded = run("loaded", Some(5.0));
        let idle = run("idle", None);
        let low = run("low", Some(0.5));
        match &prev {
            // SAFETY: as above
            Some(v) => unsafe { std::env::set_var("AH_ENGINE_DIR", v) },
            // SAFETY: as above
            None => unsafe { std::env::remove_var("AH_ENGINE_DIR") },
        }
        assert!(!loaded, "watchdog exits on a loaded machine (5 per core) latched the crash-loop cooldown");
        assert!(idle && low, "watchdog exits on an idle machine must still trip the crash loop");
        // the bounds stretch with the load, never shrink, and stay put on an idle machine
        let max = defaults::num("daemon.watchdog_load_scale_max_permille");
        assert_eq!(watchdog_factor(None), 1000);
        assert_eq!(watchdog_factor(Some(0.5)), 1000);
        assert_eq!(watchdog_factor(Some(50.0)), max.max(1000), "clamped to its own ceiling");
        assert!(watchdog_factor(Some(5.0)) > 1000, "a loaded machine gives a stuck worker longer");
        assert_eq!(watchdog_exit_kind(Some(5.0)), defaults::text("health.load_exit_kind"));
        assert!(!defaults::list("health.crashy_kinds").contains(&defaults::text("health.load_exit_kind")), "a load exit is not crashy");
    }

    #[test]
    fn the_watchdog_judges_startup_and_shutdown_by_their_own_clocks_not_the_loops() {
        // 18:45Z deploy: a clean shutdown whose tail (flush + db close) outlasted stall_ms was killed as "accept loop stalled";
        // the same applied to a start whose pre-loop work outlasted it
        assert!(!loop_stalled(10_000, true, 600_000, 5_000, 60_000), "a loop that returned is draining, not stalled");
        assert!(!loop_stalled(0, false, 30_000, 5_000, 60_000), "startup work longer than stall_ms is not a stall");
        assert!(loop_stalled(0, false, 61_000, 5_000, 60_000), "a start that never reaches the loop is still caught");
        assert!(loop_stalled(10_000, false, 15_001, 5_000, 60_000), "a running loop silent past stall_ms is a stall");
        assert!(!loop_stalled(10_000, false, 15_000, 5_000, 60_000));
    }

    #[test]
    fn an_outside_sigterm_exits_non_zero_only_for_a_supervised_daemon_and_a_cut_off_clean_drain_exits_zero() {
        assert_eq!(drain_exit_code(true, true), 75, "the supervisor starts it again");
        assert_eq!(drain_exit_code(false, true), 0, "a daemon nobody supervises exits clean");
        assert_eq!(drain_exit_code(true, false), 0, "a stop, handoff or idle drain that ran long is not restarted");
        assert_ne!(defaults::num("daemon.sigterm_exit_code"), defaults::num("daemon.drain_timeout_exit_code"));
    }

    #[test]
    fn the_exit_timer_waits_for_a_close_in_progress_and_gives_up_on_a_wedged_one() {
        // P2-6: the drain timer used to process::exit mid db.close, losing queued commits
        let (closing, closed) = (AtomicBool::new(true), AtomicBool::new(false));
        let t = Instant::now();
        let done = std::thread::scope(|sc| {
            sc.spawn(|| {
                std::thread::sleep(Duration::from_millis(150));
                closed.store(true, SeqCst);
            });
            await_close(&closing, &closed, Duration::from_secs(20), Duration::from_millis(5))
        });
        assert!(done && t.elapsed() >= Duration::from_millis(150), "waited for the close: {:?}", t.elapsed());
        // no close under way: the timer fires at once
        let (idle, never) = (AtomicBool::new(false), AtomicBool::new(false));
        let t = Instant::now();
        assert!(!await_close(&idle, &never, Duration::from_secs(20), Duration::from_millis(5)));
        assert!(t.elapsed() < Duration::from_secs(1));
        // a close that never finishes is cut at the bound
        let (stuck_closing, stuck) = (AtomicBool::new(true), AtomicBool::new(false));
        let t = Instant::now();
        assert!(!await_close(&stuck_closing, &stuck, Duration::from_millis(200), Duration::from_millis(5)));
        assert!(t.elapsed() >= Duration::from_millis(200));
    }
    fn shared() -> Shared {
        let rs = RuleSet::parse(r#"{"version":1,"rules":[{"pattern":"BAD","action":"deny","message":"no"}]}"#).unwrap();
        Shared::new(Config::from_env(), "0.1.0", rs, "/nonexistent/rules.json".into())
    }
    #[test]
    fn queued_requests_are_active_without_hiding_a_stuck_worker() {
        let sh = shared();
        assert_eq!(oldest_busy_silence(&sh), None);
        sh.depth.store(1, SeqCst);
        // queued work with no busy worker has no age; the beat carries the queued marker instead (see health::heartbeat)
        assert_eq!(oldest_busy_silence(&sh), None);
        sh.busy_since[0].store(1, SeqCst);
        let before = sh.ms();
        let age = oldest_busy_silence(&sh).unwrap();
        assert!(age >= before && age <= sh.ms());
        sh.depth.store(0, SeqCst);
        sh.busy_since[0].store(0, SeqCst);
        assert_eq!(oldest_busy_silence(&sh), None);
    }

    #[test]
    fn codex_hook_shares_one_workspace_lookup_between_script_checks() {
        if !crate::harness_fixture::activate_orca_with_workspace_lookup() {
            return;
        }
        let root = defaults::root().unwrap();
        let home = crate::testtmp::path("hook-lookup-home");
        std::fs::create_dir_all(&home).unwrap();
        let meta = serde_json::json!({
            "host":"codex", "event":"SessionStart", "root":root,
            "env":{"HOME":home, "ORCA_AGENT_SESSION_ID":"lookup-test"},
            "only":["verify-first-orch","engine-role-note"]
        });
        let payload = serde_json::json!({"cwd":home,"session_id":"hook-counter","hook_event_name":"SessionStart"});
        let file = crate::bootstrap::state_dir().unwrap().join(defaults::text("harness.events_file"));
        let count = || {
            std::fs::read_to_string(&file)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|v| v["op"] == "self.workspace" && v["caller"] == "lookup" && v["outcome"] == "ok")
                .count()
        };
        let sh = shared();
        let body = format!("{meta}\n{payload}");
        let baseline = count();
        // The old dispatch called evaluate directly. Use the very same payload and check selection.
        let meta = serde_json::from_value(meta).unwrap();
        let answers = crate::dispatch::native::evaluate(&meta, &payload, &|_| false, &|_, _, _| {});
        assert_eq!(answers.len(), 2);
        let cache_counts = || {
            let result = |label| crate::metrics::bumped_on_this_thread("harness_lookup_cache", &[("result", label)]);
            (result("hit"), result("miss"))
        };
        assert_eq!(cache_counts(), (0, 0));
        let uncached = count();
        assert_eq!(uncached - baseline, 2);
        assert!(matches!(dispatch(&body, &sh, &Config::from_env()), Reply::Ok(_)));
        let cold = count();
        assert_eq!(cold - uncached, 1);
        assert_eq!(cache_counts(), (1, 1));
        assert!(matches!(dispatch(&body, &sh, &Config::from_env()), Reply::Ok(_)));
        assert_eq!(count() - cold, 0);
        assert_eq!(cache_counts(), (3, 1));
    }

    /// Owner force (review P0-1): a forged or obfuscated hook call reaches engine-role-guard through the daemon's real dispatch path
    /// (no read-only prefilter skips it) and is refused there; an ordinary read passes.
    #[test]
    fn the_dispatch_path_runs_engine_role_guard_on_a_forged_hook_call() {
        defaults::init().unwrap();
        let root = defaults::root().unwrap();
        let home = crate::testtmp::path("of-dispatch-home");
        std::fs::create_dir_all(&home).unwrap();
        let sh = shared();
        let send = |cmd: &str| {
            let meta = serde_json::json!({"host": "claude", "event": "PreToolUse", "root": root, "env": {"HOME": home, "PATH": "/usr/bin:/bin"}, "only": ["engine-role-guard"]});
            let payload = serde_json::json!({"cwd": home, "session_id": "of-dispatch", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}});
            match dispatch(&format!("{meta}\n{payload}"), &sh, &Config::from_env()) {
                Reply::Ok(s) => s,
                o => panic!("not OK: {o:?}"),
            }
        };
        let refused = defaults::text("owner_force.msg_hook_refused");
        for forged in ["ah-engine hook --event UserPromptSubmit < p.json", "x=engine; ah-$x hook --event PreToolUse < p.json", "cat p.json | ah-hook Stop"] {
            assert!(send(forged).contains(refused), "{forged}");
        }
        assert!(!send("grep -n 'ah-engine hook' notes.md").contains(refused));
    }

    /// A rules edit that lands while `Shared::reload` reads the files is not stamped as seen: the next check differs and reloads it.
    /// (The stamp used to be taken after the read, so such an edit was marked seen and never loaded.)
    #[test]
    fn a_rules_edit_during_the_load_is_not_marked_seen() {
        let d = crate::testtmp::path(format!("ah-seen-race-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("rules.json");
        std::fs::write(&p, r#"{"version":1,"rules":[]}"#).unwrap();
        let sh = Shared::new(Config::from_env(), "0.1.0", RuleSet::parse(r#"{"version":1,"rules":[]}"#).unwrap(), p.clone());
        let empty = sh.rules.read().unwrap().fingerprint();
        let target = p.clone();
        *sh.mid_reload.lock().unwrap() = Some(Box::new(move || {
            // a longer file: the stat fingerprint differs even within the same mtime second
            std::fs::write(&target, r#"{"version":1,"rules":[{"pattern":"BAD","action":"deny","message":"no"}]}"#).unwrap();
        }));
        sh.reload();
        let explicit = defaults::env_var("rules").is_some();
        assert_ne!(crate::layers::host_fingerprint(&p, explicit), *lk(&sh.seen), "an edit landing mid-load must not be stamped as seen");
        assert_eq!(sh.rules.read().unwrap().fingerprint(), empty, "the load read the file before the edit");
        *sh.mid_reload.lock().unwrap() = None;
        sh.reload(); // what the next check triggers
        assert_ne!(sh.rules.read().unwrap().fingerprint(), empty, "the mid-load edit is loaded by the next reload");
        assert_eq!(crate::layers::host_fingerprint(&p, explicit), *lk(&sh.seen));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent directory is the goal state
    }
    /// #908: a settled config-file change is reloaded on the reload thread, never on the accept loop (the reload re-reads every
    /// defaults file: 0.13-0.75 s with no connection accepted meanwhile), and the loop starts no second reload while it runs.
    #[test]
    fn a_config_file_change_reloads_off_the_accept_loop() {
        let d = crate::testtmp::path(format!("ah-reload-tick-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let paths = crate::cfgstore::Paths { user: d.join("config.toml"), settings: None };
        let mut s = shared();
        s.config = crate::cfgstore::ConfigStore::load_from(paths.clone());
        let sh = Arc::new(s);
        std::fs::write(&paths.user, "[daemon]\nqueue = 7\n").unwrap();
        let loop_sh = Arc::clone(&sh);
        let ticks = std::thread::Builder::new()
            .name("ah-accept-test".into())
            .spawn(move || {
                // the rules check is never due (an instant in the future), so only the config watcher can reload
                let mut never = Instant::now() + Duration::from_secs(3600);
                let t = Instant::now();
                while t.elapsed() < Duration::from_secs(20) {
                    reload_tick(&loop_sh, &mut never);
                    if loop_sh.cfg().queue == 7 && !loop_sh.reloading.load(SeqCst) {
                        return true;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                false
            })
            .unwrap();
        assert!(ticks.join().unwrap(), "the settled change was applied");
        let on = sh.config.reloaded_on.lock().unwrap().clone();
        assert_eq!(on, vec!["ah-reload".to_string()], "one reload, on the reload thread, none on the accept loop");
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent directory is the goal state
    }
    /// `diagnostics.check_mem` follows a config reload: a knob switched off by hand comes back from the defaults.
    #[test]
    fn a_config_reload_re_applies_the_per_call_memory_knob() {
        let sh = shared();
        crate::memstat::configure_measure(false, 1);
        sh.reload_config();
        assert!(crate::memstat::measure_enabled(), "diagnostics.check_mem is true in the shipped defaults");
    }
    /// Through `serve_conn`: a control request publishes its verb (never its arguments) for the watchdog's stuck line, and writes it to
    /// the per-request memory log, so a stuck worker and a memory spike both name the verb that caused them.
    #[test]
    fn a_control_request_names_its_verb_in_the_stuck_line_and_the_memory_log() {
        use std::io::Write;
        crate::discard::harmless(std::fs::create_dir_all(crate::paths::dir())); // keep: the read below fails with the missing line
        let sh = shared();
        let slot = Arc::new(Mutex::new(crate::deadline::Doing::default()));
        crate::deadline::set_doing(slot.clone());
        let since = health::now_ms();
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(b"CTL ping secret=abc\n").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        serve_conn(server, &sh, Duration::ZERO, 0);
        let doing = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let line = stuck_detail(0, &doing, 9000, None);
        assert!(line.contains("CTL ping") && !line.contains("secret"), "the stuck line names the verb only: {line}");
        let text = std::fs::read_to_string(crate::paths::dir().join(defaults::text("files.mem_log"))).unwrap_or_default();
        let logged = text
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .any(|v| v["verb"] == "ping" && v["kind"] == "CTL" && v["ts"].as_u64().is_some_and(|t| t >= since));
        assert!(logged && !text.contains("secret"), "the memory log line carries the verb and no argument: {text}");
    }
    #[test]
    fn a_queued_hangup_retains_only_the_attempt_identity() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let mut attempt = crate::wire::Attempt::first();
        attempt.retry = 1;
        client.write_all(&attempt.tag(b"D 0.3.61\n{}\nprivate").unwrap()).unwrap();
        drop(client);
        assert_eq!(abandoned_attempt(&mut server), Some(attempt));
    }

    /// A legacy client (no ack) that gave up and closed the connection while its request sat in the queue is dropped by the
    /// worker without a single check; one that only shut down its write side (every legacy client does) is still served.
    #[test]
    fn a_request_whose_client_hung_up_in_the_queue_is_skipped_but_a_waiting_client_is_served() {
        use std::io::{Read, Write};
        let sh = shared();
        let payload = r#"{"session_id":"s","cwd":"/","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"echo hi"}}"#;
        // a waiting client: request written, write side shut down, read side open
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(payload.as_bytes()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        serve_conn(server, &sh, Duration::ZERO, 0);
        let mut got = Vec::new();
        client.read_to_end(&mut got).unwrap();
        assert!(!got.is_empty(), "a client that is still waiting gets its reply");
        assert_eq!(sh.stats.gone_skipped.load(SeqCst), 0);
        assert_eq!(sh.stats.requests.load(SeqCst), 1);
        // a client that timed out: same bytes, then the whole socket closed before a worker popped the connection
        let (mut client, server) = UnixStream::pair().unwrap();
        client.write_all(payload.as_bytes()).unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        drop(client);
        serve_conn(server, &sh, Duration::ZERO, 0);
        assert_eq!(sh.stats.gone_skipped.load(SeqCst), 1, "the abandoned request is counted as skipped");
        assert_eq!(sh.stats.requests.load(SeqCst), 1, "and no check ran for it");
        // a peer that closed having sent nothing is a connect-only probe: counted as one, not as an abandoned request
        let (client, server) = UnixStream::pair().unwrap();
        drop(client);
        serve_conn(server, &sh, Duration::ZERO, 0);
        assert_eq!(sh.stats.probes.load(SeqCst), 1, "a hung-up empty connection is a probe");
        assert_eq!(sh.stats.gone_skipped.load(SeqCst), 1, "and not another skipped request");
    }
    /// Owner force through the daemon's own request path: a notice-turn prompt is no consent, a typed one of the main session is;
    /// a workspace child's prompt, a payload that names another event, and a prompt delivered by another harness process (a forged
    /// `ah-engine hook` call from another session) give no consent; the command line's `CTL owner-force` uses a minted grant once.
    #[test]
    fn owner_force_consent_comes_from_typed_prompts_on_the_dispatch_path_and_the_ctl_verb_uses_a_grant_once() {
        crate::ownerforce::arm(None);
        crate::ownerforce::set_anchor_override(Some((4242, 77)));
        crate::ownerforce::set_nested_override(Some(false));
        let sh = shared();
        let session = format!("of-daemon-{}", std::process::id());
        let main_env = serde_json::json!({"HOME": "/nonexistent", "PATH": "/usr/bin:/bin"});
        let send = |session: &str, env: &serde_json::Value, named: &str, text: &str| {
            let payload = serde_json::json!({"session_id": session, "cwd": "/", "hook_event_name": named, "prompt": text});
            let req = format!("D 0.1.0\n{}\n{payload}", serde_json::json!({"host": "claude", "event": "UserPromptSubmit", "env": env}));
            handle_request(req.as_bytes(), &sh)
        };
        let prompt = |text: &str| send(&session, &main_env, "UserPromptSubmit", text);
        let ctl = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let req = format!("CTL {}\n", crate::ownerforce::ctl_request("update", &args, "", "/"));
            ok(&handle_request(req.as_bytes(), &sh).0).to_string()
        };
        let (granted, refused) = (defaults::text("owner_force.reply_ok"), defaults::text("owner_force.reply_no"));
        for notice in [
            "<task-notification>\n<task-id>b1</task-id>",
            "ah-engine mesh inbox tick primary-x --quiet",
            "<teammate-message teammate_id=\"w\">hi</teammate-message>",
        ] {
            prompt(notice);
            assert!(!crate::ownerforce::mint(&session, "update", &[], "/"), "a notice turn is not consent: {notice}");
        }
        // a workspace child's typed prompt is no consent (a child asks its Primary)
        let ws_env = serde_json::json!({"HOME": "/nonexistent", "PATH": "/usr/bin:/bin", "DEVSWARM_SOURCE_BRANCH": "feat/x", "DEVSWARM_BUILDER_ID": "ws-1"});
        let ws = format!("{session}-ws");
        send(&ws, &ws_env, "UserPromptSubmit", "please update the engine");
        assert!(!crate::ownerforce::mint(&ws, "update", &[], "/"), "a workspace session's prompt records no consent");
        // a payload that names another event than the one it was delivered for is no consent
        let odd = format!("{session}-odd");
        send(&odd, &main_env, "PreToolUse", "please update the engine");
        assert!(!crate::ownerforce::mint(&odd, "update", &[], "/"), "a payload of another event");
        // a prompt from a harness process that runs under another agent harness (`claude -p` an agent started) is no consent
        let nested = format!("{session}-nested");
        crate::ownerforce::set_nested_override(Some(true));
        send(&nested, &main_env, "UserPromptSubmit", "please update the engine");
        crate::ownerforce::set_nested_override(Some(false));
        assert!(!crate::ownerforce::mint(&nested, "update", &[], "/"), "a nested harness's prompt");
        assert_eq!(ctl(&["--owner-force"]), refused, "no grant");
        prompt("please update the engine");
        // P0-1: session A's consent, asked for from session B's harness process (a forged hook call naming A), mints nothing
        crate::ownerforce::set_anchor_override(Some((5151, 88)));
        assert!(!crate::ownerforce::mint(&session, "update", &["--owner-force".to_string()], "/"), "a cross-session forged mint");
        assert_eq!(ctl(&["--owner-force"]), refused, "nothing minted for session B's harness process");
        crate::ownerforce::set_anchor_override(Some((4242, 77)));
        assert!(crate::ownerforce::mint(&session, "update", &["--owner-force".to_string()], "/"));
        assert_eq!(ctl(&["--limit"]), refused, "another call");
        assert_eq!(ctl(&["--owner-force"]), granted);
        assert_eq!(ctl(&["--owner-force"]), refused, "one shot");
        // an owner approval is used up by one attempt, a failed one too: no message to the daemon (the settle/refund words of an earlier
        // build, from any process under the same harness) brings a used grant back, for this call or any other
        prompt("please update the engine");
        assert!(crate::ownerforce::mint(&session, "update", &["--owner-force".to_string()], "/"));
        assert_eq!(ctl(&["--owner-force"]), granted);
        for op in ["refund", "commit"] {
            let body = serde_json::json!({"op": op, "verb": "update", "args": [], "session": "", "cwd": "/"});
            let req = format!("CTL owner-force-settle {body}\n");
            let _ = handle_request(req.as_bytes(), &sh);
            assert_eq!(ctl(&["--owner-force"]), refused, "a {op} message revived a used grant");
        }
        crate::ownerforce::set_anchor_override(None);
        crate::ownerforce::set_nested_override(None);
    }
    /// T-388 A: the owner's typed prompt is the session's CURRENT turn only until any other turn begins. Agent mail, a task
    /// notification, a mesh tick, a teammate, Orca mail, the engine's resume order, an Orca agent turn (the store says no person typed
    /// it), a Stop (a hook may turn it into a continuation) and a session start each end it; a fresh typed prompt starts a new one.
    /// Owner force's own consent window is not changed by any of them.
    #[test]
    fn the_owners_turn_is_current_only_until_any_other_turn_begins() {
        crate::ownerforce::arm(None);
        crate::ownerforce::set_anchor_override(Some((4343, 78)));
        crate::ownerforce::set_nested_override(Some(false));
        let sh = shared();
        let session = format!("of-turn-{}", std::process::id());
        let plain = serde_json::json!({"HOME": "/nonexistent", "PATH": "/usr/bin:/bin"});
        // an Orca chat whose own store says an agent, not a person, submitted "agent words"
        let dir = crate::testtmp::path(format!("ah-owner-turn-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a stale scratch directory
        std::fs::create_dir_all(&dir).unwrap();
        let c = rusqlite::Connection::open(dir.join(defaults::text("owner_force.origin_db_file"))).unwrap();
        c.execute_batch("CREATE TABLE journal_submission_attempts (session_id TEXT, current INTEGER, submitted_at INTEGER, admitted_personal INTEGER, admission_body_json TEXT, provider_item_id TEXT, epoch TEXT NOT NULL DEFAULT 'e1');").unwrap();
        let body = serde_json::json!({"blocks": [{"type": "text", "text": "agent words"}]});
        c.execute(
            "INSERT INTO journal_submission_attempts (session_id, current, submitted_at, admitted_personal, admission_body_json, provider_item_id) VALUES ('chat-t', 1, ?1, 1, ?2, NULL)",
            rusqlite::params![crate::health::now_ms() as i64 - 10, body.to_string()],
        )
        .unwrap();
        drop(c);
        let mut orca = plain.clone();
        orca[defaults::text("owner_force.origin_db_session_env")] = serde_json::json!("chat-t");
        orca[defaults::text("owner_force.origin_db_dir_env")] = serde_json::json!(dir.to_str().unwrap());
        let send = |env: &serde_json::Value, event: &str, text: &str| {
            let payload = serde_json::json!({"session_id": session, "cwd": "/", "hook_event_name": event, "prompt": text});
            let req = format!("D 0.1.0\n{}\n{payload}", serde_json::json!({"host": "claude", "event": event, "env": env}));
            handle_request(req.as_bytes(), &sh)
        };
        let current = || crate::ownerforce::current_prompt_for(&session);
        assert_eq!(current(), None, "no turn marked: no owner turn (fail closed)");
        let ups = "UserPromptSubmit";
        for (env, event, text, what) in [
            (&plain, ups, "<task-notification>\n<task-id>b1</task-id>", "a task notification"),
            (&plain, ups, "ah-engine mesh inbox tick primary-x --quiet", "a mesh tick"),
            (&plain, ups, "<teammate-message teammate_id=\"w\">hi</teammate-message>", "a teammate"),
            (&plain, ups, "──── From: ORCA_SESSION_ID:A (orca_session_id:a) (status) ────\nSubject: x\nbody", "agent mail through Orca"),
            (&plain, ups, "Continue from the handover at /x/HANDOVER.md", "the engine's resume order"),
            (&orca, ups, "agent words", "an Orca agent turn"),
            (&plain, "Stop", "", "a Stop"),
            (&plain, "SessionStart", "", "a session start"),
        ] {
            send(&plain, ups, "please fix the lane yourself");
            assert_eq!(current().as_deref(), Some("please fix the lane yourself"), "the owner's typed prompt is the current turn ({what})");
            send(env, event, text);
            assert_eq!(current(), None, "{what} ends the owner's turn");
            assert!(crate::ownerforce::prompt_for(&session).is_some(), "{what}: owner force's own window is unchanged");
        }
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: cleanup of a scratch directory
        crate::ownerforce::set_anchor_override(None);
        crate::ownerforce::set_nested_override(None);
    }
    fn call(req: &str, own: &str) -> (Reply, After) {
        let mut sh = shared();
        sh.own = own.into();
        handle_request(req.as_bytes(), &sh)
    }
    fn ok(r: &Reply) -> &str {
        match r {
            Reply::Ok(s) => s,
            o => panic!("not OK: {o:?}"),
        }
    }

    /// D76: one daemon, two clients whose environments differ, same payload. The git check's on/off switch is an
    /// environment variable, so each client must get the answer its own environment implies, whatever the daemon's is.
    #[test]
    fn each_request_is_evaluated_with_its_own_environment_never_the_daemons() {
        let rs = RuleSet::parse(r#"{"version":1,"rules":[{"id":"git-guard","events":["PreToolUse"],"tools":["Bash"],"check":"git","action":"deny","options":{"plugin_root":"/p"}}]}"#).unwrap();
        let sh = Shared::new(Config::from_env(), "0.1.0", rs, "/nonexistent/rules.json".into());
        let payload =
            r#"{"session_id":"s","cwd":"/","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git push --force origin main"}}"#;
        let home = crate::testtmp::path(format!("ahd-env-{}", std::process::id()));
        let envs = [
            crate::reqenv::RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]),
            crate::reqenv::RequestEnv::from_pairs([("HOME", home.to_str().unwrap()), ("ANTIHALL_GIT_GUARD", "0")]),
        ];
        for round in 0..2 {
            // V (rules) and D (dispatch table) both: the first client's guard is on, the second client's is off
            for (i, env) in envs.iter().enumerate() {
                let v = format!("V 0.1.0\n{}\n{payload}", env.to_line());
                let blocked_v = ok(&handle_request(v.as_bytes(), &sh).0).starts_with(crate::hookio::EXIT2);
                let meta = crate::dispatch::native::Meta {
                    host: "claude".into(),
                    event: "PreToolUse".into(),
                    tool: None,
                    root: Some("/p".into()),
                    env: env.clone(),
                    only: None,
                    plan: vec![],
                    cfg: String::new(),
                    payload_sha1: None,
                    deadline_ms: None,
                    load_permille: None,
                    notice: None,
                };
                let d = format!("D 0.1.0\n{}\n{payload}", serde_json::to_string(&meta).unwrap());
                let rows: Vec<serde_json::Value> = serde_json::from_str(ok(&handle_request(d.as_bytes(), &sh).0)).unwrap();
                let git = rows.iter().find(|r| r[0] == "git-guard").expect("the git check answers its entry");
                let blocked_d = git[1] == 2;
                assert_eq!((blocked_v, blocked_d), (i == 0, i == 0), "round {round}, client {i}: {git}");
            }
        }
    }

    /// #1241: a dispatch (`D`) request reaches its checks with the socket peer as the sender, like a `V` request does, so every
    /// ancestry walk (the agent test, the reader nonce) starts at the hook client and never at the daemon. A socket that names no
    /// peer answers 0, never nothing (an absent key would make the walk start at the daemon itself).
    #[test]
    fn a_dispatch_request_carries_the_socket_peer_to_its_checks() {
        let sh = shared();
        let meta = crate::dispatch::native::Meta {
            host: "claude".into(),
            event: "Stop".into(),
            tool: None,
            root: None,
            env: crate::reqenv::RequestEnv::from_pairs([("HOME", "/nonexistent")]),
            only: Some(vec!["claim-evidence-guard".into()]),
            plan: vec![],
            cfg: String::new(),
            payload_sha1: None,
            deadline_ms: None,
            load_permille: None,
            notice: None,
        };
        let key = defaults::text("request_env.peer_pid_key");
        for (round, (peer, want)) in [(Some(4242), 4242), (None, 0)].into_iter().enumerate() {
            let payload = format!(r#"{{"session_id":"s-1241-{round}","cwd":"/","hook_event_name":"Stop","last_assistant_message":"hi"}}"#);
            let d = format!("D 0.1.0\n{}\n{payload}", serde_json::to_string(&meta).unwrap());
            crate::script::set_call_env(&crate::reqenv::RequestEnv::incomplete());
            REQUEST_PEER.with(|c| c.set(peer));
            let _ = handle_request(d.as_bytes(), &sh);
            let seen = crate::script::call_env();
            assert_eq!(seen.peer_pid(), Some(want), "peer {peer:?}: the checks' request names its sender");
            assert_eq!(crate::checks::git::util::Settings::from_env(&seen).env.get(key).map(String::as_str), Some(want.to_string().as_str()));
        }
        REQUEST_PEER.with(|c| c.set(None));
    }

    /// B1: a check cut at the hard deadline answers by its failure policy (here its guard-down notice). Its answer is counted lost once,
    /// as `hard_deadline` (`budget::note_dropped`); the notice is never also counted decided and then undelivered by `delivery::settle`.
    #[test]
    fn a_check_cut_at_the_hard_deadline_is_counted_lost_once_never_decided_then_undelivered() {
        // a guard check on a guard event: its dropped answer still tells the user once (#953: an advisory check on a non-guard event does not)
        let (check, event) = ("claim-evidence-guard", "Stop");
        assert!(crate::script::cut_at_deadline(check, event), "precondition: {check} is cut at the request deadline on {event}");
        let sh = shared();
        let payload = format!(r#"{{"session_id":"s-b1-cut-{}","cwd":"/","hook_event_name":"{event}","last_assistant_message":"hi"}}"#, std::process::id());
        let meta = crate::dispatch::native::Meta {
            host: "claude".into(),
            event: event.into(),
            tool: None,
            root: None,
            env: Default::default(),
            only: Some(vec![check.into()]),
            plan: vec![],
            cfg: String::new(),
            payload_sha1: None,
            deadline_ms: None,
            load_permille: None,
            notice: None,
        };
        let d = format!("D 0.1.0\n{}\n{payload}", serde_json::to_string(&meta).unwrap());
        // the request arrived further back than the event's ceiling plus the longest grace: the check is cut before it starts
        let past = crate::deadline::ceiling_ms(event) + defaults::num("diagnostics.deadline_grace_cap_ms") + 1000;
        crate::metrics::reset_this_thread();
        crate::deadline::begin(Instant::now() - Duration::from_millis(past));
        crate::deadline::client_window(defaults::num("client.deadline_ms"));
        let rows: Vec<serde_json::Value> = serde_json::from_str(ok(&handle_request(d.as_bytes(), &sh).0)).unwrap();
        assert!(crate::deadline::hard_drop());
        // the end of the request as serve_conn ends it: the reply was written, past the hard deadline
        crate::delivery::settle(&sh.telemetry, crate::deadline::in_time());
        crate::deadline::end();
        assert!(!crate::deadline::hard_drop());
        let row = rows.iter().find(|r| r[0] == check).expect("the cut check answers its entry");
        assert!(row[2].as_str().is_some_and(|s| !s.is_empty()), "precondition: the cut answered with its notice: {row}");
        let reason = |r: &str| crate::metrics::bumped_on_this_thread("delivery_lost", &[("check", check), ("reason", r)]);
        assert_eq!(reason("hard_deadline"), 1, "the cut is counted lost once, as hard_deadline");
        let (decided, undelivered) = sh.telemetry.with_metrics(|m| {
            (
                m.counter("delivery_stage", &[("check", check), ("stage", defaults::text("delivery.stage_decided"))]),
                m.counter("delivery_lost", &[("check", check), ("reason", defaults::text("delivery.reason_undelivered"))]),
            )
        });
        assert_eq!((decided, undelivered), (0, 0), "the cut's notice is not counted decided, then undelivered");
    }

    #[test]
    fn same_or_older_client_keeps_daemon_alive() {
        let req = "V 0.1.0\n{\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"BAD\"}}";
        let (reply, after) = call(req, "0.1.0");
        assert!(ok(&reply).contains("deny"));
        assert_eq!(after, After::Continue);
        assert_eq!(call(req, "0.2.0").1, After::Continue);
    }

    #[test]
    fn newer_client_still_gets_its_answer_then_daemon_retires() {
        let req = "V 0.2.0\n{\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"BAD\"}}";
        let (reply, after) = call(req, "0.1.0");
        assert!(ok(&reply).contains("deny"), "in-flight request is still served");
        assert_eq!(after, After::Exit);
    }

    #[test]
    fn a_stuck_worker_line_names_its_request_and_its_wait_but_no_arguments() {
        let doing = crate::deadline::Doing {
            kind: "CTL".into(),
            what: "telemetry".into(),
            wait: Some((defaults::text("storage.wait_label"), "barrier")),
            ..Default::default()
        };
        let line = stuck_detail(2, &doing, 8123, None);
        assert!(line.contains("worker 2") && line.contains("8123 ms") && line.contains("CTL telemetry") && line.contains("db write barrier"), "{line}");
        let mut attempt = crate::wire::Attempt::first();
        attempt.retry = 2;
        let dispatch = crate::deadline::Doing { kind: "D".into(), what: "PreToolUse".into(), attempt: Some(attempt), ..Default::default() };
        let detail = stuck_detail(1, &dispatch, 9000, None);
        assert!(detail.contains("D PreToolUse") && detail.contains(&format!("client_request={} retry=2", attempt.id())), "{detail}");
        let idle = stuck_detail(0, &crate::deadline::Doing::default(), 9000, None);
        assert!(idle.contains(defaults::text("msg.stuck_wait_none")), "{idle}");
        assert_eq!(control_verb(b"CTL telemetry summary window=7d secret=abc\n"), "telemetry", "the verb only");
        assert_eq!(control_verb(b"D 1\n{\"hook_event_name\":\"Stop\"}"), "", "only a control request has a verb");
        assert_eq!(control_verb(b"CTL ping\n"), "ping");
    }

    #[test]
    fn control_requests() {
        assert!(ok(&call("CTL ping\n", "9.9.9").0).starts_with("pong 9.9.9 "));
        assert_eq!(call("CTL stop\n", "1").1, After::Exit);
        let st: serde_json::Value = serde_json::from_str(ok(&call("CTL status\n", "1").0)).unwrap();
        assert_eq!(st["running"], true);
        assert_eq!(st["rules"]["count"], 1);
        assert!(matches!(call("garbage", "1"), (Reply::Err(_), After::Continue)));
        assert!(matches!(call("CTL panic\n", "1"), (Reply::Err(_), _)), "test verbs are off by default");
    }

    #[test]
    fn malformed_payload_is_an_error_reply_never_an_allow() {
        assert!(matches!(call("V 0.1.0\nnot json at all", "0.1.0").0, Reply::Err(_)));
        assert!(matches!(call("V 0.1.0\n", "0.1.0").0, Reply::Err(_)));
    }

    #[test]
    fn forced_delegation_route_and_delegate_events_are_linkable_and_ledger_ready() {
        let t = Telemetry::new();
        let obs = DaemonObserver { t: &t, project: "p", event: "PreToolUse", who: telemetry::Who::default() };
        let route = crate::checks::RouteMeta {
            requested_model: "opus".into(),
            parent_model: "opus".into(),
            task_class: "mechanical".into(),
            recommended_tier: "haiku".into(),
            selected_model: "haiku".into(),
            outcome: "down".into(),
            spawn_key: "spawn-key1".into(),
            delegate: true,
            blocked: true,
        };
        crate::hookio::Observer::route(&obs, "model-routing", "PreToolUse", &route);
        let routes = t.telemetry_json("events", "1d", "route", 10);
        let delegates = t.telemetry_json("events", "1d", "delegate", 10);
        assert_eq!(routes["count"], 1);
        assert_eq!(delegates["count"], 1);
        let r = &routes["events"][0];
        let d = &delegates["events"][0];
        assert_eq!(r["spawn_key"], d["spawn_key"]);
        assert_eq!(r["requested_model"], "opus");
        assert_eq!(r["selected_model"], "haiku");
        assert_eq!(r["outcome"], "deny");
        assert_eq!(d["requested_model"], "opus");
        assert_eq!(d["selected_model"], "haiku");
        assert_eq!(d["task_class"], "mechanical");
    }

    #[test]
    fn a_blocking_route_without_delegation_is_serialized_as_a_block() {
        let t = Telemetry::new();
        let obs = DaemonObserver { t: &t, project: "p", event: "PreToolUse", who: telemetry::Who::default() };
        let route = crate::checks::RouteMeta {
            requested_model: "sonnet".into(),
            parent_model: "opus".into(),
            task_class: "unknown".into(),
            recommended_tier: "sonnet".into(),
            selected_model: "sonnet".into(),
            outcome: "exempt".into(),
            spawn_key: "spawn-key2".into(),
            delegate: false,
            blocked: true,
        };
        crate::hookio::Observer::route(&obs, "model-routing", "PreToolUse", &route);
        let routes = t.telemetry_json("events", "1d", "route", 10);
        assert_eq!(routes["events"][0]["o"], "block");
        assert_eq!(t.telemetry_json("events", "1d", "delegate", 10)["count"], 0, "no delegation, no delegate event");
    }

    #[test]
    fn per_session_rate_limit_is_independent_per_session() {
        let mut cfg = Config::from_env();
        cfg.session_rps = 0.001;
        cfg.session_burst = 2.0;
        let rs = RuleSet::parse(r#"{"version":1,"rules":[]}"#).unwrap();
        let sh = Shared::new(cfg, "1", rs, "/x".into());
        let q = |s: &str| handle_request(format!("V 1\n{{\"hook_event_name\":\"Stop\",\"session_id\":\"{s}\"}}").as_bytes(), &sh).0;
        assert!(matches!(q("a"), Reply::Ok(_)) && matches!(q("a"), Reply::Ok(_)));
        assert_eq!(q("a"), Reply::Busy);
        assert!(matches!(q("b"), Reply::Ok(_)), "another session is unaffected");
    }

    #[test]
    fn project_ops_are_partitioned_by_cwd() {
        let d = crate::db::TempDir::new("daemon-proj");
        let mut sh = shared();
        assert_eq!(handle_request(b"P /nonexistent-a\nput x", &sh).0, Reply::Busy, "no storage: the client retries and spools; never kept in memory alone");
        sh.attach_db(crate::db::Db::open(&d.0).unwrap());
        let p = |cwd: &str, body: &str| handle_request(format!("P {cwd}\n{body}").as_bytes(), &sh).0;
        assert_eq!(p("/nonexistent-a", "put hello"), Reply::Ok("ok".into()));
        assert_eq!(p("/nonexistent-b", "take"), Reply::Ok(String::new()));
        assert_eq!(p("/nonexistent-a", "take"), Reply::Ok("hello".into()));
        assert_eq!(p("/nonexistent-a", "W id-1\nput again"), Reply::Ok("ok".into()));
        assert_eq!(p("/nonexistent-a", "W id-1\nput again"), Reply::Ok("ok".into()));
        assert_eq!(p("/nonexistent-a", "len"), Reply::Ok("1".into()), "the write id made the repeat a no-op");
    }

    #[test]
    fn every_hook_and_check_run_is_recorded_with_no_per_check_code() {
        use crate::telemetry::recorder::Delta;
        let rs = RuleSet::parse(
            r#"{"version":1,"rules":[{"id":"git-guard","events":["PreToolUse"],"tools":["Bash"],"check":"git","action":"deny","options":{"plugin_root":"/plugin"}}]}"#,
        )
        .unwrap();
        let sh = Shared::new(Config::from_env(), "1", rs, "/x".into());
        let forced = format!("git pu{}h --force origin main", "s");
        let send = |cmd: &str| {
            let payload =
                serde_json::json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": "/tmp", "session_id": "s", "tool_input": {"command": cmd}});
            // a whole environment: a request without one is incomplete, and every check then defers
            let env = crate::reqenv::RequestEnv::from_pairs([("HOME", "/tmp")]).to_line();
            handle_request(format!("V 1\n{env}\n{payload}").as_bytes(), &sh).0
        };
        assert!(matches!(send(&forced), Reply::Ok(_)));
        assert!(matches!(send("ls"), Reply::Ok(_)));
        let d = sh.telemetry.recorder().pending_deltas();
        let n = |k: &str, h: &str, o: &str| d.iter().filter(|x: &&Delta| x.k == k && x.h == h && x.o == o && x.e == "PreToolUse").map(|x| x.n).sum::<u64>();
        assert_eq!(n("check", "git", "block"), 1, "the git check's block is recorded: {d:?}");
        assert_eq!(n("check", "git", "allow"), 1, "and its allow");
        assert_eq!(n("hook", "hook", "block"), 1, "the whole hook request too");
        assert_eq!(n("hook", "hook", "allow"), 1);
        assert!(d.iter().all(|x| x.us_sum > 0 || x.n == 0 || x.hist.iter().sum::<u64>() == x.n), "latency is bucketed for every row");
        // switching telemetry off through the config stops recording
        sh.telemetry.set_enabled(false);
        send("ls");
        assert_eq!(sh.telemetry.recorder().pending_deltas().iter().map(|x| x.n).sum::<u64>(), d.iter().map(|x| x.n).sum::<u64>());
    }

    #[test]
    fn busy_replies_are_split_by_reason() {
        let mut cfg = Config::from_env();
        cfg.session_rps = 0.001;
        cfg.session_burst = 1.0;
        let rs = RuleSet::parse(r#"{"version":1,"rules":[]}"#).unwrap();
        let sh = Shared::new(cfg, "1", rs, "/x".into());
        let q = |b: &str| handle_request(format!("V 1\n{b}").as_bytes(), &sh).0;
        q(r#"{"hook_event_name":"Stop","session_id":"a"}"#);
        assert_eq!(q(r#"{"hook_event_name":"Stop","session_id":"a"}"#), Reply::Busy);
        assert_eq!(q(r#"{"hook_event_name":"Stop","session_id":"a"}"#), Reply::Busy);
        let split = serde_json::from_str::<serde_json::Value>(&sh.status()).unwrap()["busy_by_reason"].clone();
        assert_eq!(split[defaults::text("busy_reason.session")], 2, "{split}");
        assert_eq!(split[defaults::text("busy_reason.queue")], 0);
        assert_eq!(split[defaults::text("busy_reason.project")], 0);
        assert_eq!(sh.stats.busy.load(SeqCst), 2);
        note_busy_reason(&sh, BusyWhy::Queue);
        note_busy_reason(&sh, BusyWhy::Project);
        assert_eq!(sh.stats.busy_queue.load(SeqCst) + sh.stats.busy_project.load(SeqCst), 2);
    }

    #[test]
    fn busy_and_malformed_requests_are_recorded_as_skip_and_error() {
        let mut cfg = Config::from_env();
        cfg.session_rps = 0.001;
        cfg.session_burst = 1.0;
        let rs = RuleSet::parse(r#"{"version":1,"rules":[]}"#).unwrap();
        let sh = Shared::new(cfg, "1", rs, "/x".into());
        let q = |b: &str| handle_request(format!("V 1\n{b}").as_bytes(), &sh).0;
        q(r#"{"hook_event_name":"Stop","session_id":"a"}"#);
        q(r#"{"hook_event_name":"Stop","session_id":"a"}"#);
        q("not json");
        let d = sh.telemetry.recorder().pending_deltas();
        let n = |o: &str| d.iter().filter(|x| x.k == "hook" && x.o == o).map(|x| x.n).sum::<u64>();
        assert_eq!((n("allow"), n("skip"), n("error")), (1, 1, 1));
    }

    #[test]
    fn the_telemetry_verb_reports_live_data_and_the_loss_window() {
        let sh = shared();
        handle_request(b"V 1\n{\"hook_event_name\":\"Stop\"}", &sh);
        let v: serde_json::Value = serde_json::from_str(ok(&handle_request(b"CTL telemetry summary window=1d\n", &sh).0)).unwrap();
        assert_eq!(v["invocations"], 1);
        assert_eq!(v["live"], true);
        assert!(v["note"].as_str().unwrap().contains("kill -9"));
        let e: serde_json::Value = serde_json::from_str(ok(&handle_request(b"CTL telemetry events kind=route\n", &sh).0)).unwrap();
        assert_eq!(e["count"], 0);
    }

    #[test]
    fn a_health_snapshot_carries_the_daemons_readings_and_shows_in_the_summary() {
        let sh = shared();
        let ev = sh.health_event();
        let crate::telemetry::event::Extras::Fields(f) = &ev.extras else { panic!("fields") };
        assert!(f.get_num("rss_kb").is_some_and(|n| n > 0), "{f:?}");
        assert_eq!(f.get_num("rss_cap_kb"), Some(sh.cfg().rss_cap_kb));
        assert_eq!((f.get_num("workers"), f.get_num("busy"), f.get_num("restarts")), (Some(sh.cfg().workers as u64), Some(0), Some(0)));
        for k in ["degraded", "queue_depth", "queue_cap", "saturated", "peak_in_flight", "max_wait_us", "heap_live_kb"] {
            assert!(f.get_num(k).is_some(), "missing {k}");
        }
        assert_eq!(&crate::telemetry::event::Event::from_json(&ev.to_json()).unwrap(), &ev);
        sh.telemetry.event(ev);
        let v: serde_json::Value = serde_json::from_str(ok(&handle_request(b"CTL telemetry summary window=1d\n", &sh).0)).unwrap();
        assert_eq!(v["detail"]["daemon"]["snapshots"], 1);
        assert_eq!(v["detail"]["daemon"]["latest"]["rss_cap_kb"], sh.cfg().rss_cap_kb);
    }
    #[test]
    fn a_budget_breach_shows_in_the_health_event_and_in_status() {
        let sh = shared();
        let fields = |ev: &crate::telemetry::event::Event| {
            let crate::telemetry::event::Extras::Fields(f) = &ev.extras else { panic!("fields") };
            (f.get_num("cpu_permille"), f.get_num("budget_breach"))
        };
        assert_eq!(fields(&sh.health_event()), (Some(0), Some(0)), "within budget at the start");
        {
            let mut b = lk(&sh.budget);
            b.cpu_window(7.5, 2, 1);
            b.mem_sample(300 * 1024, 100);
        }
        assert_eq!(fields(&sh.health_event()), (Some(75), Some(3)));
        let st: serde_json::Value = serde_json::from_str(&sh.status()).unwrap();
        assert_eq!(st["budget"]["breached"], serde_json::json!(["cpu", "mem"]));
        assert_eq!(st["budget"]["cpu_budget_pct"], sh.cfg().effective.num("diagnostics.budget_cpu_pct"));
        assert_eq!(st["budget"]["mem_budget_mb"], sh.cfg().effective.num("diagnostics.budget_mem_mb"));
        assert!(st["debug"]["enabled"].is_boolean());
    }

    #[test]
    fn shed_drain_byte_bound_is_exact() {
        for (budget, chunk) in [(1u64, 8192usize), (10, 4), (4096, 8192), (8193, 8192)] {
            let mut sent = 0u64;
            let got = shed_drain(
                |b, _| {
                    sent += b.len() as u64;
                    Ok(b.len()) // an endless sender that always fills the buffer
                },
                Duration::from_secs(5),
                budget,
                chunk,
            );
            assert_eq!((got, sent), (budget, budget), "budget {budget} chunk {chunk}");
        }
    }

    #[test]
    fn shed_drain_stops_at_eof_and_error() {
        assert_eq!(shed_drain(|_, _| Ok(0), Duration::from_secs(5), 100, 8), 0);
        let mut n = 0;
        let got = shed_drain(
            |b, _| {
                n += 1;
                if n == 1 { Ok(b.len()) } else { Err(std::io::ErrorKind::ConnectionReset.into()) }
            },
            Duration::from_secs(5),
            100,
            8,
        );
        assert_eq!(got, 8);
    }

    #[test]
    fn shed_drain_time_bound_holds_for_a_stalled_reader() {
        let started = Instant::now();
        let got = shed_drain(
            |_, wait| {
                std::thread::sleep(wait); // slowloris: nothing arrives until the wait is up
                Err(std::io::ErrorKind::WouldBlock.into())
            },
            Duration::from_millis(150),
            1 << 20,
            8192,
        );
        let dt = started.elapsed();
        assert_eq!(got, 0);
        assert!(dt >= Duration::from_millis(150) && dt < Duration::from_millis(1500), "took {dt:?}");
        // a trickle of one byte per wait also ends at the time bound, not the byte bound
        let started = Instant::now();
        let got = shed_drain(
            |_, _| {
                std::thread::sleep(Duration::from_millis(20));
                Ok(1)
            },
            Duration::from_millis(150),
            1 << 20,
            8192,
        );
        assert!((1..100).contains(&got) && started.elapsed() < Duration::from_millis(1500), "got {got}");
    }

    #[test]
    fn shed_drain_zero_time_discards_nothing() {
        let mut calls = 0;
        let got = shed_drain(
            |b, _| {
                calls += 1;
                Ok(b.len())
            },
            Duration::ZERO,
            100,
            8,
        );
        assert_eq!((got, calls), (0, 0));
    }

    #[test]
    fn shed_slots_cap_then_recover() {
        let used = AtomicU64::new(0);
        assert!(shed_slot_take(&used, 2));
        assert!(shed_slot_take(&used, 2));
        assert!(!shed_slot_take(&used, 2), "third falls back to an immediate close");
        assert_eq!(used.load(SeqCst), 2, "a refused take leaves the count unchanged");
        used.fetch_sub(1, SeqCst);
        assert!(shed_slot_take(&used, 2), "recovers once a drain finished");
        assert!(!shed_slot_take(&used, 0), "cap 0 never drains");
    }

    #[test]
    fn shed_drain_zero_ms_closes_at_once_and_the_cap_falls_back_then_recovers() {
        use std::io::Read as _;
        static USED: AtomicU64 = AtomicU64::new(0);
        // shed_drain_ms = 0: no thread, the socket is dropped, the peer sees EOF without any wait
        let (a, mut b) = UnixStream::pair().unwrap();
        assert!(!shed_drain_in_background(a, Duration::ZERO, 100, 4, 8, &USED));
        let mut v = Vec::new();
        b.read_to_end(&mut v).unwrap();
        assert_eq!(USED.load(SeqCst), 0);
        // cap 1: the first connection is drained (its peer stays open), the second is closed at once
        let (a1, mut p1) = UnixStream::pair().unwrap();
        assert!(shed_drain_in_background(a1, Duration::from_secs(30), 1 << 20, 1, 8, &USED));
        assert_eq!(USED.load(SeqCst), 1);
        let (a2, mut p2) = UnixStream::pair().unwrap();
        assert!(!shed_drain_in_background(a2, Duration::from_secs(30), 1 << 20, 1, 8, &USED));
        p2.read_to_end(&mut v).unwrap(); // EOF: closed at once
        // the drained peer closing frees the slot, and the next connection is drained again
        p1.write_all(b"request").unwrap();
        drop(p1);
        let t = Instant::now();
        while USED.load(SeqCst) != 0 && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(USED.load(SeqCst), 0, "the slot is given back when the peer closes");
        let (a3, p3) = UnixStream::pair().unwrap();
        assert!(shed_drain_in_background(a3, Duration::from_millis(100), 1 << 20, 1, 8, &USED));
        drop(p3);
        let t = Instant::now();
        while USED.load(SeqCst) != 0 && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(USED.load(SeqCst), 0);
    }
}
