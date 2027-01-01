//! The thread guard: a fast check of the thread count of every process, and a stop for an agent-started process that runs away.
//! It is its own scheduled job (`thread_watch`, every `schedule.thread_watch_ms`) with its own host and state, so a slow orphan
//! sweep never delays it. Thresholds, mode and texts are in `resource_watch.toml`.
//!
//! A process is stopped only when ALL of these hold: it is over `resourceWatch.threadsStop`, the mode is `kill`, it carries an
//! agent environment marker or has an agent harness among its ancestors, it is not an agent harness itself, it is not the engine
//! or a parent of the engine, it is not protected, its environment can be read, and it is still the same process (start time and
//! command) when checked again. In every other case it is only reported.
// Discard triage (E3): every `unwrap_or_default()` in this file is a deliberate keep: what the system will not show is the absent
// value, and an absent value only ever leads to a report, never to a signal.

use super::host::{Host, ProcRow, RealHost, ThreadRow, env_get};
use super::resource::Warn;
use super::shared::{Settings, get_enum, get_number, render};
use super::{Rec, own_pids};
use crate::defaults;
use crate::procid;
use crate::reqenv::RequestEnv;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// What the guard does over the stop limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Nothing is looked at.
    Off,
    /// Warnings only (the shipped default).
    Report,
    /// Agent-started runaways are stopped.
    Kill,
}

/// The mode and thresholds in force.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The mode.
    pub mode: Mode,
    /// Threads above which a process is reported (0 = off).
    pub warn: u32,
    /// Threads above which a process may be stopped (0 = never).
    pub stop: u32,
}

impl Limits {
    /// Read the mode and thresholds (owner settings over the shipped defaults). An unknown mode is `report`.
    pub fn load(st: &Settings) -> Limits {
        let mode = match get_enum(st, defaults::raw("resource_watch.threads_mode")).as_str() {
            "kill" => Mode::Kill,
            "off" => Mode::Off,
            _ => Mode::Report,
        };
        let n = |k: &str| get_number(st, defaults::raw(k)).max(0.0) as u32;
        Limits { mode, warn: n("resource_watch.threads_warn"), stop: n("resource_watch.threads_stop") }
    }

    fn over_stop(&self, threads: u32) -> bool {
        self.stop > 0 && threads > self.stop
    }

    fn over_warn(&self, threads: u32) -> bool {
        self.warn > 0 && threads > self.warn
    }
}

/// Where one offender stands. Anything but [`Standing::Stop`] is only reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Every condition of a stop holds.
    Stop,
    /// Over the warning limit only.
    WarnOnly,
    /// The mode is `report`.
    ReportMode,
    /// A `procwatch.protect_res` pattern does not compile: what is protected is unknown.
    BadPattern,
    /// Protected: the engine, a parent of it, a system pid or a `procwatch.protect_res` command.
    Protected,
    /// An agent harness itself (or a process nothing can be read of, which could be one).
    AgentItself,
    /// Its environment cannot be read.
    Unreadable,
    /// Neither an agent marker nor an agent ancestor.
    NotAgentStarted,
    /// Over the limit of stops of one run.
    Capped,
}

impl Standing {
    /// The defaults key of the reason shown with a process that is over the stop limit and was not stopped.
    fn why_key(self) -> &'static str {
        match self {
            Standing::BadPattern => "resource_watch.msg_threads_why_pattern",
            Standing::Protected => "resource_watch.msg_threads_why_protected",
            Standing::AgentItself => "resource_watch.msg_threads_why_agent",
            Standing::Unreadable => "resource_watch.msg_threads_why_unreadable",
            Standing::NotAgentStarted => "resource_watch.msg_threads_why_unmarked",
            Standing::Capped => "resource_watch.msg_threads_why_capped",
            // judged to be stopped, but the re-check or the signal said no
            Standing::Stop => "resource_watch.msg_threads_why_changed",
            Standing::WarnOnly | Standing::ReportMode => "resource_watch.msg_threads_why_mode",
        }
    }
}

/// One process over a limit.
struct Offender {
    row: ThreadRow,
    threads: u32,
    cmd: String,
    standing: Standing,
}

/// The compiled patterns, kept until the configuration changes.
struct Patterns {
    generation: u64,
    session: Regex,
    protect: Vec<Regex>,
    broken: bool,
}

impl Patterns {
    fn load(generation: u64) -> Option<Patterns> {
        let compile = |what: &str, src: &str| Regex::new(src).map_err(|e| crate::discard::note("procwatch_bad_pattern", &format!("{what}: {e}"))).ok();
        let session = compile("session_cmd_re", defaults::text("procwatch.session_cmd_re"))?;
        let all = defaults::list("procwatch.protect_res");
        let protect: Vec<Regex> = all.iter().filter_map(|s| compile("protect_res", s)).collect();
        let broken = protect.len() != all.len();
        Some(Patterns { generation, session, protect, broken })
    }

    fn is_session(&self, cmd: &str) -> bool {
        self.session.is_match(cmd)
    }

    fn protected(&self, cmd: &str) -> bool {
        self.protect.iter().any(|r| r.is_match(cmd))
    }
}

/// What the guard remembers between runs: when each process was last named, and the warnings still shown.
#[derive(Default)]
pub struct State {
    patterns: Option<Patterns>,
    named: HashMap<(u32, u64, &'static str), u64>,
    /// The warnings the report carries, each with the session id it belongs to ("" when unknown).
    pub warns: Vec<(Warn, String)>,
}

static BOARD: Mutex<Vec<(Warn, String)>> = Mutex::new(Vec::new());

/// The guard's warnings that are still shown at `now`.
pub fn recent(now: u64) -> Vec<(Warn, String)> {
    let keep = defaults::num("resource_watch.keep_s");
    BOARD.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|(w, _)| now.saturating_sub(w.ts_s) <= keep).cloned().collect()
}

/// Is `pid` an agent harness; `None` when nothing can be read of it. A script argument is also looked at where it points: a
/// package started through a link (`node /usr/local/bin/codex`) names its package only there.
fn is_agent(host: &mut dyn Host, pid: u32) -> Option<bool> {
    let agent = |p: &procid::Probe| matches!(procid::classify_process(p), procid::Classification::Agent(_));
    let mut probe = host.probe(pid)?;
    if agent(&probe) {
        return Some(true);
    }
    let targets: Vec<String> = probe
        .argv
        .iter()
        .skip(1)
        .filter(|a| std::path::Path::new(a).is_absolute())
        .filter_map(|a| std::fs::canonicalize(a).ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    probe.argv.extend(targets);
    Some(agent(&probe))
}

fn ancestors(table: &HashMap<u32, u32>, pid: u32) -> Vec<u32> {
    let mut seen = HashSet::from([pid]);
    let mut out = Vec::new();
    let mut cur = table.get(&pid).copied().unwrap_or(0);
    while cur > 1 && seen.insert(cur) {
        out.push(cur);
        cur = table.get(&cur).copied().unwrap_or(0);
    }
    out
}

/// The standing of one process over the stop limit; the order decides only which reason is shown.
fn judge(host: &mut dyn Host, row: &ProcRow, pats: &Patterns, lim: &Limits, table: &HashMap<u32, u32>, own: &HashSet<u32>) -> Standing {
    if row.pid < defaults::num("procwatch.protect_pids_below") as u32 || own.contains(&row.pid) || pats.protected(&row.cmd) {
        return Standing::Protected;
    }
    if pats.is_session(&row.cmd) || is_agent(host, row.pid) != Some(false) {
        return Standing::AgentItself;
    }
    let Some(env) = host.environ(row.pid).filter(|e| !e.is_empty()) else { return Standing::Unreadable };
    if row.start_s == 0 {
        return Standing::Unreadable;
    }
    let marked = defaults::list("mesh_identity.agent_env_markers").iter().any(|k| env_get(&env, k).is_some_and(|v| !v.is_empty()));
    if !marked && !ancestors(table, row.pid).into_iter().any(|a| is_agent(host, a) == Some(true)) {
        return Standing::NotAgentStarted;
    }
    if lim.mode != Mode::Kill {
        return Standing::ReportMode;
    }
    if pats.broken {
        return Standing::BadPattern;
    }
    Standing::Stop
}

/// The process is still the one judged: same start time and command line.
fn same(host: &mut dyn Host, o: &Offender) -> Option<ThreadRow> {
    let now = host.thread_row(o.row.pid).filter(|r| r.start_s == o.row.start_s)?;
    host.fresh_row(o.row.pid).filter(|r| r.start_s == o.row.start_s && r.cmd == o.cmd)?;
    Some(now)
}

/// The process that was judged is no longer there: gone, another process on its pid, or exiting (no threads to count).
fn gone(host: &mut dyn Host, o: &Offender) -> bool {
    host.thread_row(o.row.pid).is_none_or(|r| r.start_s != o.row.start_s || r.threads.is_none())
}

/// Stop every offender that stands at [`Standing::Stop`]: re-check and send the polite signal to all of them, wait ONE grace,
/// re-check and force the survivors. Returns (pid, forced) of each one that is gone or took the forced signal; one that is still
/// there and was not forced is not counted as stopped.
fn stop_all(host: &mut dyn Host, offenders: &[Offender], lim: &Limits) -> HashMap<u32, bool> {
    let mut out = HashMap::new();
    let mut sent = Vec::new();
    for o in offenders.iter().filter(|o| o.standing == Standing::Stop) {
        if same(host, o).is_some_and(|r| r.threads.is_some_and(|n| lim.over_stop(n))) && host.signal(o.row.pid, false) {
            sent.push(o);
        }
    }
    if sent.is_empty() {
        return out;
    }
    host.sleep_ms(defaults::num("resource_watch.threads_grace_ms"));
    for o in sent {
        if gone(host, o) {
            out.insert(o.row.pid, false);
        } else if same(host, o).is_some() && host.signal(o.row.pid, true) {
            out.insert(o.row.pid, true);
        }
    }
    out
}

fn base_name(cmd: &str) -> String {
    let first = cmd.split_whitespace().next().unwrap_or(cmd);
    first.rsplit('/').next().unwrap_or(first).to_string()
}

/// The nearest ancestor that is a Claude session, 0 when none (then every session is told).
fn session_pid(host: &mut dyn Host, pats: &Patterns, table: &HashMap<u32, u32>, pid: u32) -> u32 {
    ancestors(table, pid).into_iter().find(|a| host.proc_row(*a).is_some_and(|r| pats.is_session(&r.cmd))).unwrap_or(0)
}

/// One run of the guard against `host`.
pub fn run_with(host: &mut dyn Host, sw: &mut State, home: &str, rec: Rec<'_>) -> Result<String, String> {
    let st = Settings::from_env(&RequestEnv::from_pairs([("HOME", home)]));
    let lim = Limits::load(&st);
    if lim.mode == Mode::Off {
        return Ok("off".to_string());
    }
    let rows = host.thread_rows();
    let mut over: Vec<(ThreadRow, u32)> =
        rows.iter().filter_map(|r| r.threads.map(|n| (*r, n))).filter(|(_, n)| lim.over_warn(*n) || lim.over_stop(*n)).collect();
    let now = host.now_s();
    let keep = defaults::num("resource_watch.keep_s");
    sw.warns.retain(|(w, _)| now.saturating_sub(w.ts_s) <= keep);
    if over.is_empty() {
        return Ok(String::new());
    }
    let generation = defaults::generation();
    let pats = match sw.patterns.take().filter(|p| p.generation == generation) {
        Some(p) => p,
        None => Patterns::load(generation).ok_or_else(|| defaults::text("procwatch.msg_bad_config").to_string())?,
    };
    let cooldown = get_number(&st, defaults::raw("resource_watch.cooldown_s")) as u64;
    sw.named.retain(|_, t| now.saturating_sub(*t) < cooldown);
    let table: HashMap<u32, u32> = rows.iter().map(|r| (r.pid, r.ppid)).collect();
    let own = own_pids(&table);
    over.sort_by_key(|o| std::cmp::Reverse(o.1));
    let max_stops = defaults::num("resource_watch.threads_max_stops") as usize;
    let mut stops = 0usize;
    let mut offenders = Vec::new();
    for (row, threads) in over {
        // one already named needs no second look, except at the stop limit in kill mode
        let level = if lim.over_stop(threads) { "threads_over" } else { "threads" };
        if (lim.mode != Mode::Kill || !lim.over_stop(threads)) && sw.named.contains_key(&(row.pid, row.start_s, level)) {
            continue;
        }
        let Some(p) = host.fresh_row(row.pid).filter(|p| p.start_s == row.start_s) else { continue };
        let mut standing = if lim.over_stop(threads) { judge(host, &p, &pats, &lim, &table, &own) } else { Standing::WarnOnly };
        if standing == Standing::Stop {
            if stops >= max_stops {
                standing = Standing::Capped;
            } else {
                stops += 1;
            }
        }
        offenders.push(Offender { row, threads, cmd: p.cmd, standing });
    }
    let stopped = stop_all(host, &offenders, &lim);
    for o in &offenders {
        let count = o.threads.to_string();
        let (kind, limit, usage): (&'static str, u32, String) = if let Some(forced) = stopped.get(&o.row.pid) {
            rec(defaults::text("procwatch.impact_kill"), "thread_watch", if *forced { "kill" } else { "term" });
            ("threads_stopped", lim.stop, render("resource_watch.msg_threads_stopped", &[("count", &count)]))
        } else if lim.over_stop(o.threads) {
            let why = defaults::text(o.standing.why_key());
            ("threads_over", lim.stop, render("resource_watch.msg_threads_over", &[("count", &count), ("why", why)]))
        } else {
            ("threads", lim.warn, render("resource_watch.msg_threads_usage", &[("count", &count)]))
        };
        let key = (o.row.pid, o.row.start_s, kind);
        if sw.named.contains_key(&key) {
            continue;
        }
        sw.named.insert(key, now);
        rec(defaults::text("resource_watch.impact_kind"), "thread_watch", kind);
        let session_pid = session_pid(host, &pats, &table, o.row.pid);
        let sid = if session_pid > 0 {
            host.environ(session_pid).and_then(|e| env_get(&e, defaults::text("procwatch.session_var")).map(str::to_string)).unwrap_or_default()
        } else {
            String::new()
        };
        let warn = Warn {
            kind,
            pid: o.row.pid,
            session_pid,
            name: base_name(&o.cmd),
            usage,
            limit: render("resource_watch.msg_threads_limit", &[("count", &limit.to_string())]),
            ram: String::new(),
            ts_s: now,
        };
        sw.warns.retain(|(w, _)| !(w.pid == warn.pid && w.kind == warn.kind));
        sw.warns.push((warn, sid));
    }
    let max = defaults::num("procwatch.max_listed") as usize;
    let excess = sw.warns.len().saturating_sub(max);
    sw.warns.drain(..excess);
    sw.patterns = Some(pats);
    Ok(serde_json::json!({"over": offenders.len(), "stopped": stopped.len()}).to_string())
}

static WORKER: Mutex<Option<(RealHost, State)>> = Mutex::new(None);

/// The scheduled job: the daemon calls this every `schedule.thread_watch_ms`.
pub fn run_job(home: &str, rec: Rec<'_>) -> Result<String, String> {
    let mut g = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    let (host, sw) = g.get_or_insert_with(|| (RealHost::new(), State::default()));
    let out = run_with(host, sw, home, rec);
    *BOARD.lock().unwrap_or_else(|e| e.into_inner()) = sw.warns.clone();
    out
}
