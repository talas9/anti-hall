//! `ah-engine agents stop <orca session id> [--force --reason "<why>"]` (T-1174): end one stuck Orca chat through Orca's own cancel, which
//! leaves it resumable.
//!
//! Without `--force` this only says whether the chat looks stuck. With it the verdict is overridden, and nothing else: whose chat it is,
//! that its process is the one in Orca's lease, the hourly limit and the switch `agents.forceStop` all still hold. The engine never
//! comes here on its own. No signal is ever sent: what the chat left running and a leftover `index.lock` are reported, not touched.
//!
//! Order: the refusals that need no lock, two CPU readings, then under auto-rotate's run lock a second read of the chat, the limit, the
//! audit row (no row, no stop), the process check and the one request; the wait for the end holds no lock again. Orca accepts a cancel
//! of any chat from anyone, so the checks here are the only ones there are.
//! Every query, limit, time and text is in `engine/defaults/auto_rotate.toml` (`force_stop.*`).
use super::native::{self, Cancel};
use crate::agents::procs::{self, Proc};
use crate::checks::guardkit::nodelock::{self, Params};
use crate::clidata::Parsed;
use crate::defaults;
use crate::harness::detect::EnvMap;
use crate::harness::runner::System;
use crate::harness::safety::{self, Table};
use crate::harness::{op, retire, tele::FileSink};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

/// Orca's record of one chat, as far as a stop needs it (`force_stop.target_query`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Target {
    native: String,
    claim: String,
    /// The lease's runtime fence; `None` when the record has none.
    fence: Option<i64>,
    pid: u32,
    /// The process start in the lease: whole seconds, as ms.
    start_ms: u64,
    workspace: String,
    account: String,
    /// The Codex rollout file below the account home; empty for a Claude chat.
    rollout: String,
    activity: Option<u64>,
    /// The turn id of every running turn (empty: a turn without one).
    turns: Vec<String>,
    waiting: u64,
}

impl Target {
    fn of(v: &Value) -> Target {
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let num = |k: &str| v.get(k).and_then(Value::as_u64);
        Target {
            native: text("native"),
            claim: text("claim"),
            fence: v.get("fence").and_then(Value::as_i64),
            pid: num("pid").and_then(|p| u32::try_from(p).ok()).unwrap_or_default(),
            start_ms: num("startMs").unwrap_or_default(),
            workspace: text("workspace"),
            account: text("account"),
            rollout: text("rollout"),
            activity: num("activity").filter(|a| *a > 0),
            turns: v.get("turns").and_then(Value::as_array).into_iter().flatten().map(|t| t.as_str().unwrap_or_default().to_string()).collect(),
            waiting: num("waiting").unwrap_or_default(),
        }
    }

    fn owned(&self) -> bool {
        self.claim == lease("live") && self.pid > 0
    }
}

/// Who asks for the stop of a given chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    /// The owner: a human terminal, or a call that used an owner-force grant.
    Owner,
    /// The proven Primary of the chat's project.
    Primary,
    /// The proven agent of the workspace the chat's workspace was started from.
    Lead,
    /// An agent, and the chat runs in a main checkout: the owner's alone.
    MainCheckout,
    /// An agent working in another project.
    OtherProject,
    /// An agent that could not be proven.
    Unproven,
}

impl Who {
    fn word(self) -> &'static str {
        match self {
            Who::Owner => "owner",
            Who::Primary => "primary",
            Who::Lead => "lead",
            Who::MainCheckout | Who::OtherProject | Who::Unproven => "",
        }
    }
}

/// What the decision needs of the machine and of Orca. The tests give their own, so they stop nothing.
trait Host {
    fn now_ms(&self) -> u64;
    fn sleep(&self, ms: u64);
    fn target(&self, id: &str) -> Result<Option<Target>, String>;
    fn who(&self, t: &Target) -> Who;
    /// Whether `pid` is above this process; `None` when the chain cannot be read.
    fn is_ancestor(&self, pid: u32) -> Option<bool>;
    /// The exact start of `pid`, only ever compared for equality.
    fn start(&self, pid: u32) -> Option<u64>;
    /// The start of `pid` in ms since the epoch; `None` where the system does not give one.
    fn start_ms(&self, pid: u32) -> Option<u64>;
    fn alive(&self, pid: u32) -> bool;
    fn procs(&self) -> Vec<Proc>;
    /// When the chat's transcript was last written; `None` when it is not found.
    fn transcript_ms(&self, t: &Target) -> Option<u64>;
    fn cancel(&self, id: &str, turn: &str, fence: i64, op: &str) -> Cancel;
    /// The git lock file in the chat's checkout, when there is one.
    fn index_lock(&self, t: &Target) -> Option<PathBuf>;
}

/// One call of the command.
#[derive(Debug, Clone, Default)]
struct Ask {
    id: String,
    force: bool,
    reason: String,
    /// The switch `agents.forceStop`.
    enabled: bool,
    /// The session the caller's environment names, for the audit row only.
    by: String,
    /// How long to wait for auto-rotate's run lock.
    lock_wait_ms: u64,
}

/// What the command says.
#[derive(Debug)]
struct Report {
    id: String,
    /// One of `force_stop.outcomes`.
    outcome: &'static str,
    lines: Vec<String>,
    /// Why the chat does not count as stuck; `None` when that was not looked at.
    against: Option<Vec<String>>,
}

impl Report {
    fn new(id: &str, key: &str, line: String) -> Report {
        Report { id: id.to_string(), outcome: outcome(key), lines: vec![line], against: None }
    }

    fn code(&self) -> i32 {
        i32::from(self.outcome != outcome("verdict") && self.outcome != outcome("stopped"))
    }

    fn json(&self) -> Value {
        json!({"id": self.id, "outcome": self.outcome, "stuck": self.against.as_ref().map(Vec::is_empty), "against": self.against, "detail": self.lines.join("\n")})
    }
}

fn outcome(key: &str) -> &'static str {
    defaults::raw("force_stop.outcomes").str_field(key)
}

fn lease(key: &str) -> &'static str {
    defaults::raw("force_stop.lease").str_field(key)
}

fn seen(key: &str) -> &'static str {
    defaults::raw("force_stop.seen").str_field(key)
}

fn refuse(id: &str, line: String) -> Report {
    Report::new(id, "refused", line)
}

fn minutes(key: &str) -> u64 {
    Duration::from_millis(defaults::num(key)).as_secs() / 60
}

/// Where an `agents` call goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    /// On to the agents command, as before this one existed.
    Before,
    /// A stop that is about an Orca chat.
    Stop,
    /// A forced stop of this Orca chat while the switch is off: only the switch is named.
    Off(String),
}

/// `agents stop` when it is about an Orca chat and `agents.forceStop` is on: `--force` or `--reason` is given, or Orca has a chat with
/// that id. With the switch off only a `--force` for an Orca chat is answered here, by naming the switch. `None`: any other `agents`
/// call, which goes on as before.
pub fn routed(p: &Parsed) -> Option<i32> {
    match route(&p.rest, &switched_on, &has_chat) {
        Route::Before => None,
        Route::Stop => Some(run_cmd(p)),
        Route::Off(id) => Some(say(p, &refuse(&id, defaults::text("force_stop.msg_off").to_string()))),
    }
}

/// The switch is read for a stop alone, and the chat store only when the answer can depend on it.
fn route(rest: &[String], enabled: &dyn Fn() -> bool, has_chat: &dyn Fn(&str) -> bool) -> Route {
    if rest.first().map(String::as_str) != Some(defaults::text("cm.verb_stop")) {
        return Route::Before;
    }
    let (force, reason) = (defaults::text("force_stop.flag_force"), defaults::text("force_stop.flag_reason"));
    let forced = rest.iter().any(|a| a == force);
    let mut plain = rest.iter().skip(1).filter(|a| !a.starts_with("--"));
    if enabled() {
        let ours = forced || rest.iter().any(|a| a == reason) || plain.next().is_some_and(|id| has_chat(id));
        return if ours { Route::Stop } else { Route::Before };
    }
    match forced.then(|| plain.find(|id| has_chat(id))).flatten() {
        Some(id) => Route::Off(id.clone()),
        None => Route::Before,
    }
}

/// The switch `agents.forceStop`; off where it cannot be read.
fn switched_on() -> bool {
    crate::agents::Env::current().is_some_and(|env| env.switch("force_stop.set_enabled"))
}

/// A chat Orca has on record; a store that is not there or cannot be read has none, and the call goes the way it always went.
fn has_chat(id: &str) -> bool {
    let env: EnvMap = ah_core::envsnap::process_vars().collect();
    let Some(home) = env.get(crate::bootstrap::HOME_ENV).filter(|h| !h.is_empty()) else { return false };
    let known = |dir: PathBuf| matches!(native::record(&dir, id, defaults::text("force_stop.target_query")), Ok(Some(_)));
    well_formed(id) && native::user_dir(Path::new(home), &env).is_some_and(known)
}

fn well_formed(id: &str) -> bool {
    Regex::new(defaults::text("auto_rotate.id_re")).is_ok_and(|re| re.is_match(id))
}

fn parse(rest: &[String]) -> Result<Ask, String> {
    let usage = || defaults::text("force_stop.msg_usage").to_string();
    let mut ask = Ask::default();
    let mut words = rest.iter().skip(1);
    while let Some(word) = words.next() {
        if word == defaults::text("force_stop.flag_force") {
            ask.force = true;
        } else if word == defaults::text("force_stop.flag_reason") {
            ask.reason = words.next().filter(|r| !r.starts_with("--")).ok_or_else(usage)?.trim().to_string();
        } else if word.starts_with("--") || !ask.id.is_empty() {
            return Err(usage());
        } else {
            ask.id.clone_from(word);
        }
    }
    if !well_formed(&ask.id) {
        return Err(usage());
    }
    if ask.force && ask.reason.is_empty() {
        return Err(defaults::text("force_stop.msg_reason").to_string());
    }
    Ok(ask)
}

fn run_cmd(p: &Parsed) -> i32 {
    let report = match (parse(&p.rest), Live::current()) {
        (Err(why), _) => refuse("", why),
        (Ok(ask), None) => refuse(&ask.id, defaults::text("force_stop.msg_no_home").to_string()),
        (Ok(ask), Some((live, enabled))) => {
            let by = crate::ownerforce::session_from(&|n| std::env::var(n).ok());
            run(&live, &super::dir_of(&live.home), &Ask { enabled, by, lock_wait_ms: defaults::num("force_stop.lock_wait_ms"), ..ask })
        }
    };
    say(p, &report)
}

fn say(p: &Parsed, report: &Report) -> i32 {
    if p.json {
        println!("{}", report.json());
    } else if report.code() == 0 {
        println!("{}", report.lines.join("\n"));
    } else {
        eprintln!("{}", report.lines.join("\n"));
    }
    report.code()
}

/// What the first look settled, and the re-read under the lock must still find.
struct Look {
    target: Target,
    turn: String,
    /// The exact start of the chat's process.
    start: u64,
    who: Who,
}

/// One process the chat had started, by pid and exact start.
struct Child {
    pid: u32,
    start: u64,
    name: String,
}

/// What went out, for the wait that follows.
struct Asked {
    op: String,
    fence: i64,
    children: Vec<Child>,
    answer: Cancel,
}

fn run(h: &dyn Host, dir: &Path, ask: &Ask) -> Report {
    let id = ask.id.as_str();
    if ask.force && !ask.enabled {
        return refuse(id, defaults::text("force_stop.msg_off").to_string());
    }
    let look = match first_look(h, ask) {
        Ok(l) => l,
        Err(line) => return refuse(id, line),
    };
    let against = against(h, &look.target);
    let why = against.join(defaults::text("force_stop.why_join"));
    if !ask.force {
        let line = if against.is_empty() {
            defaults::render("force_stop.msg_stuck", &[("id", &id)])
        } else {
            defaults::render("force_stop.msg_not_stuck", &[("id", &id), ("why", &why)])
        };
        return Report { against: Some(against), ..Report::new(id, "verdict", line) };
    }
    let mut report = match send_locked(h, dir, ask, &look, &against) {
        Ok(asked) => settle(h, dir, id, &look, asked),
        Err(line) => refuse(id, line),
    };
    if !against.is_empty() && report.outcome != outcome("refused") {
        report.lines.push(defaults::render("force_stop.msg_overridden", &[("why", &why)]));
    }
    report.against = Some(against);
    report
}

/// The chat as Orca has it now, its one running turn and its process, or why it cannot be stopped. With `--force` also who asks;
/// a verdict stops nothing, so anyone may read it.
fn first_look(h: &dyn Host, ask: &Ask) -> Result<Look, String> {
    let id = ask.id.as_str();
    let target = h.target(id)?.ok_or_else(|| defaults::render("force_stop.msg_no_chat", &[("id", &id)]))?;
    if !target.owned() {
        return Err(defaults::render("force_stop.msg_not_running", &[("id", &id)]));
    }
    if ask.force && target.fence.is_none() {
        return Err(defaults::render("force_stop.msg_fence", &[("id", &id)]));
    }
    let above = h.is_ancestor(target.pid);
    if ask.force && above == Some(true) {
        return Err(defaults::render("force_stop.msg_self", &[("id", &id)]));
    }
    let turn = match target.turns.as_slice() {
        [] => return Err(defaults::render("force_stop.msg_no_turn", &[("id", &id)])),
        [one] if !one.is_empty() => one.clone(),
        many => return Err(defaults::render("force_stop.msg_turns", &[("id", &id), ("n", &many.len())])),
    };
    let same = h.start_ms(target.pid).is_some_and(|ms| ms.abs_diff(target.start_ms) <= defaults::num("force_stop.start_slack_ms"));
    let start = h.start(target.pid).filter(|_| same).ok_or_else(|| wrong_process(id, target.pid))?;
    let who = if ask.force { h.who(&target) } else { Who::Unproven };
    if ask.force {
        // an unreadable chain does not show that the caller is not the chat itself; only the owner's terminal is known to be outside
        let who = if above.is_none() && who != Who::Owner { Who::Unproven } else { who };
        match who {
            Who::Owner | Who::Primary | Who::Lead => {}
            Who::MainCheckout => return Err(defaults::render("force_stop.msg_main", &[("id", &id)])),
            Who::OtherProject => return Err(defaults::render("force_stop.msg_other_project", &[("id", &id)])),
            Who::Unproven => return Err(defaults::render("force_stop.msg_unproven", &[("id", &id)])),
        }
    }
    Ok(Look { target, turn, start, who })
}

fn wrong_process(id: &str, pid: u32) -> String {
    defaults::render("force_stop.msg_pid", &[("id", &id), ("pid", &pid)])
}

/// Every reason the chat does not count as stuck; none: it is stuck. What cannot be read is a reason.
fn against(h: &dyn Host, t: &Target) -> Vec<String> {
    let min = minutes("force_stop.quiet_ms");
    let why = |key: &str, what: &str| defaults::fill(defaults::raw("force_stop.why").str_field(key), &[("min", &min), ("what", &what)]);
    let recent = |at: u64| h.now_ms().saturating_sub(at) < defaults::num("force_stop.quiet_ms");
    let mut out = vec![];
    if t.waiting > 0 {
        out.push(why("waiting", ""));
    }
    match t.activity {
        Some(at) if recent(at) => out.push(why("activity", "")),
        Some(_) => {}
        None => out.push(why("activity_unknown", "")),
    }
    match h.transcript_ms(t) {
        Some(at) if recent(at) => out.push(why("transcript", "")),
        Some(_) => {}
        None => out.push(why("transcript_unknown", "")),
    }
    let first = h.procs();
    h.sleep(defaults::num("force_stop.cpu_gap_ms"));
    let second = h.procs();
    let (a, b) = (cpu(&first, t.pid), cpu(&second, t.pid));
    if a.is_empty() || b.is_empty() {
        out.push(why("procs_unknown", ""));
    } else if !a.keys().eq(b.keys()) || used(&a, &b) > defaults::num("force_stop.cpu_slack_ms") {
        out.push(why("cpu", "")); // a process that came or went is work too
    }
    if let Some(name) = busy(&procs::tree(&second, t.pid)) {
        out.push(why("busy", &name));
    }
    out
}

/// The CPU time of each process of the tree under `root`.
fn cpu(table: &[Proc], root: u32) -> BTreeMap<u32, u64> {
    procs::tree(table, root).into_iter().map(|p| (p.pid, p.cpu_ms)).collect()
}

fn used(a: &BTreeMap<u32, u64>, b: &BTreeMap<u32, u64>) -> u64 {
    b.iter().map(|(pid, ms)| ms.abs_diff(a.get(pid).copied().unwrap_or_default())).fold(0, u64::saturating_add)
}

/// The program of the first live build, test run or CI wait in `tree`.
fn busy(tree: &[&Proc]) -> Option<String> {
    let rules: Vec<Regex> =
        defaults::list("force_stop.busy_commands").iter().filter_map(|r| RegexBuilder::new(r).case_insensitive(true).build().ok()).collect();
    tree.iter().find(|p| rules.iter().any(|r| r.is_match(&p.cmd))).map(|p| program(&p.cmd))
}

/// The program name of a command line: its arguments may hold secrets, so they are never shown.
fn program(cmd: &str) -> String {
    let first = cmd.split_whitespace().next().unwrap_or_default();
    Path::new(first).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Take auto-rotate's run lock, send, and give the lock back on every path: held only from the second read to Orca's answer.
fn send_locked(h: &dyn Host, dir: &Path, ask: &Ask, look: &Look, against: &[String]) -> Result<Asked, String> {
    crate::discard::harmless(std::fs::create_dir_all(dir)); // keep: the lock below fails and says so
    let params = Params { wait_ms: ask.lock_wait_ms, ..super::lock_params() };
    let held = nodelock::acquire(&dir.join(defaults::text("auto_rotate.lock_file")).to_string_lossy(), params)
        .ok_or_else(|| defaults::text("force_stop.msg_busy").to_string())?;
    let sent = send(h, dir, ask, look, against);
    held.release(); // a lock no longer ours is left alone
    sent
}

fn send(h: &dyn Host, dir: &Path, ask: &Ask, look: &Look, against: &[String]) -> Result<Asked, String> {
    let id = ask.id.as_str();
    let was = &look.target;
    let now = h.target(id)?.filter(|t| t.owned() && t.pid == was.pid && t.start_ms == was.start_ms && t.workspace == was.workspace && t.turns == was.turns);
    let Some((now, fence)) = now.and_then(|t| t.fence.map(|f| (t, f))) else { return Err(defaults::render("force_stop.msg_changed", &[("id", &id)])) };
    let file = dir.join(defaults::text("force_stop.audit_file"));
    let audit = |e: std::io::Error| defaults::render("force_stop.msg_audit", &[("error", &e)]);
    let count = recent_stops(&file, id, h.now_ms()).map_err(audit)?;
    if count >= defaults::num("force_stop.max_per_window") {
        return Err(defaults::render("force_stop.msg_limit", &[("id", &id), ("n", &count), ("min", &minutes("force_stop.window_ms"))]));
    }
    let op = native::operation_id(h.now_ms()).ok_or_else(|| defaults::text("force_stop.msg_no_id").to_string())?;
    let table = h.procs();
    let children: Vec<Child> = procs::tree(&table, now.pid)
        .into_iter()
        .filter(|p| p.pid != now.pid)
        .filter_map(|p| Some(Child { pid: p.pid, start: h.start(p.pid)?, name: program(&p.cmd) }))
        .collect();
    let row = json!({
        "ts": h.now_ms(), "phase": "ask", "op": op, "chatId": id, "turnId": look.turn, "pid": now.pid, "start": look.start, "fence": fence,
        "workspace": now.workspace, "who": look.who.word(), "by": ask.by, "reason": ask.reason, "stuck": against.is_empty(), "against": against,
        "children": children.iter().map(|c| json!([c.pid, c.start])).collect::<Vec<_>>(),
    });
    append(&file, &row).map_err(audit)?; // no row, no stop
    if h.start(now.pid) != Some(look.start) {
        ended(h, dir, id, &op, "refused");
        return Err(wrong_process(id, now.pid));
    }
    let answer = h.cancel(id, &look.turn, fence, &op);
    Ok(Asked { op, fence, children, answer })
}

/// One row of the audit file. It starts on a line of its own even after a row that was cut short.
fn append(file: &Path, row: &Value) -> std::io::Result<()> {
    crate::ops::jevreport::append_line(file, &format!("\n{row}\n"))
}

/// The row that says how operation `op` ended.
fn ended(h: &dyn Host, dir: &Path, id: &str, op: &str, key: &str) {
    let row = json!({"ts": h.now_ms(), "phase": "end", "op": op, "chatId": id, "outcome": outcome(key)});
    crate::discard::harmless(append(&dir.join(defaults::text("force_stop.audit_file")), &row)); // keep: without it the stop only counts towards the limit
}

/// How many stops of chat `id` the audit file has in the window. A row that ended no turn (`force_stop.free_outcomes`) does not count; a
/// file that cannot be read is an error, never none.
fn recent_stops(file: &Path, id: &str, now_ms: u64) -> std::io::Result<u64> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(u64::MIN),
        Err(e) => return Err(e),
    };
    let rows: Vec<Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let field = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let free = defaults::list("force_stop.free_outcomes");
    let ended_free = |r: &&Value| field(r, "phase") == "end" && free.iter().any(|k| outcome(k) == field(r, "outcome"));
    let spared: HashSet<String> = rows.iter().filter(ended_free).map(|r| field(r, "op")).collect();
    let window = defaults::num("force_stop.window_ms");
    let counts = |r: &&Value| {
        let recent = r.get("ts").and_then(Value::as_u64).is_some_and(|ts| now_ms.saturating_sub(ts) < window);
        field(r, "phase") == "ask" && field(r, "chatId") == id && recent && !spared.contains(&field(r, "op"))
    };
    Ok(rows.iter().filter(counts).count() as u64)
}

/// What became of the request: an accepted or unanswered one is settled by the process and the lease, never by asking again.
fn settle(h: &dyn Host, dir: &Path, id: &str, look: &Look, asked: Asked) -> Report {
    let doubt = match &asked.answer {
        Cancel::Nothing => {
            ended(h, dir, id, &asked.op, "nothing");
            return Report::new(id, "nothing", defaults::render("force_stop.msg_nothing", &[("id", &id)]));
        }
        Cancel::Failed(why) => {
            ended(h, dir, id, &asked.op, "failed");
            return Report::new(id, "failed", defaults::render("force_stop.msg_failed", &[("id", &id), ("why", why)]));
        }
        Cancel::Taken => "",
        Cancel::Doubt(why) => why.as_str(),
    };
    let until = h.now_ms().saturating_add(defaults::num("force_stop.exit_wait_ms"));
    let pid = look.target.pid;
    let (gone, lease_state) = loop {
        let gone = gone(h, pid, look.start);
        let lease_state = match h.target(id) {
            Ok(Some(t)) if t.claim == lease("released") || t.fence.is_some_and(|f| f > asked.fence) => "given_up",
            Ok(Some(_)) => "held",
            Ok(None) | Err(_) => "unknown",
        };
        if (gone && lease_state == "given_up") || h.now_ms() >= until {
            break (gone, lease_state);
        }
        h.sleep(defaults::num("force_stop.exit_step_ms"));
    };
    let key = if gone && lease_state == "given_up" { "stopped" } else { "doubt" };
    ended(h, dir, id, &asked.op, key);
    let mut report = if key == "stopped" {
        Report::new(id, key, defaults::render("force_stop.msg_stopped", &[("id", &id)]))
    } else {
        let process = seen(if gone { "gone" } else { "running" });
        Report::new(id, key, defaults::render("force_stop.msg_doubt", &[("id", &id), ("process", &process), ("lease", &seen(lease_state)), ("why", &doubt)]))
    };
    if gone {
        let left: Vec<String> = asked.children.iter().filter(|c| h.start(c.pid) == Some(c.start)).map(|c| format!("{} {}", c.pid, c.name)).collect();
        if !left.is_empty() {
            report.lines.push(defaults::render("force_stop.msg_survivors", &[("list", &left.join(", "))]));
        }
        if let Some(path) = h.index_lock(&look.target) {
            report.lines.push(defaults::render("force_stop.msg_index_lock", &[("path", &path.display())]));
        }
    }
    if key == "stopped" {
        let args: [(&str, &dyn std::fmt::Display); 2] = [("id", &id), ("text", &defaults::text("force_stop.resume_text"))];
        report.lines.push(if look.who == Who::Owner {
            defaults::render("force_stop.msg_resume_owner", &args)
        } else {
            defaults::render("force_stop.msg_resume_agent", &args)
        });
    }
    report
}

/// Whether the process that started at `start` is gone. A start that cannot be read while the pid lives says nothing.
fn gone(h: &dyn Host, pid: u32, start: u64) -> bool {
    match h.start(pid) {
        Some(now) => now != start,
        None => !h.alive(pid),
    }
}

/// The real machine and the real Orca.
struct Live {
    home: PathBuf,
    /// Orca's user-data directory.
    orca: PathBuf,
    env: EnvMap,
    owner: bool,
}

impl Live {
    /// `None` without a home directory or an Orca data directory. The second value is the switch `agents.forceStop`.
    fn current() -> Option<(Live, bool)> {
        let env = crate::agents::Env::current()?;
        let enabled = env.switch("force_stop.set_enabled");
        let vars: EnvMap = ah_core::envsnap::process_vars().collect();
        let orca = native::user_dir(&env.home, &vars)?;
        // the caller's own git variables would answer for another checkout
        let vars = vars.into_iter().filter(|(k, _)| !k.starts_with("GIT_")).collect();
        Some((Live { home: env.home.clone(), orca, env: vars, owner: crate::bootstrap::owner_call() }, enabled))
    }

    /// Whether the daemon proves this process to be the agent of host workspace `workspace`. No daemon, no proof.
    fn proven(harness: &str, workspace: &str) -> bool {
        let ask = crate::primproof::ctl_request_for(harness, workspace);
        crate::client::ctl_owner_within(&ask, defaults::millis("primary_proof.ctl_timeout_ms"))
            .is_some_and(|r| r.trim() == defaults::text("primary_proof.reply_ok"))
    }

    /// The Primary or lead of the chat's workspace, or why it is neither. `None`: the host does not say.
    fn agent(&self, t: &Target) -> Option<Who> {
        let reg = crate::harness::load::current_readonly();
        let h = safety::proof_harness(reg.get(defaults::text("cm.adapter"))?)?;
        let root = h.file.role.proof_root.as_ref()?;
        let (table, runner) = (Table::current(), System::configured());
        let row = |id: &str| op::lookup_rows(&h, &table, &root.root_op, Some(id), &runner, &FileSink)?.into_iter().next();
        let is_main = |r: &Value| r.get(&root.root_field).and_then(Value::as_bool);
        let own = row(&t.workspace)?;
        if is_main(&own)? {
            return Some(Who::MainCheckout);
        }
        let (repo, path) = t.workspace.split_once("::")?;
        let common = retire::project_of(&self.env, &runner, path)?;
        let git = Path::new(&common);
        if git.file_name()?.to_str()? != defaults::raw("devswarm_wire.git_dir_file").str_field("file") {
            return Some(Who::Unproven); // a bare repository or a submodule has no main checkout to name
        }
        let main = format!("{repo}::{}", git.parent()?.display());
        if row(&main).as_ref().and_then(is_main) == Some(true) && Self::proven(&h.name, &main) {
            return Some(Who::Primary);
        }
        // Agents can write the parent field, so an agent proven to be in a workspace of this repository could name itself the parent of
        // another one there: a known residual, as with every other use of the field. The audit row says who asked.
        let parent = own.get(defaults::text("force_stop.parent_field")).and_then(Value::as_str).unwrap_or_default();
        if parent != t.workspace && parent.split_once("::").is_some_and(|(r, _)| r == repo) && Self::proven(&h.name, parent) {
            return Some(Who::Lead);
        }
        // the working directory is the caller's to choose: it picks the wording of the refusal, nothing else
        let cwd = std::env::current_dir().ok()?;
        let here = retire::project_of(&self.env, &runner, &cwd.to_string_lossy());
        Some(if here.is_some_and(|p| p != common) { Who::OtherProject } else { Who::Unproven })
    }
}

impl Host for Live {
    fn now_ms(&self) -> u64 {
        crate::health::now_ms()
    }

    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }

    fn target(&self, id: &str) -> Result<Option<Target>, String> {
        Ok(native::record(&self.orca, id, defaults::text("force_stop.target_query"))?.as_ref().map(Target::of))
    }

    fn who(&self, t: &Target) -> Who {
        if self.owner { Who::Owner } else { self.agent(t).unwrap_or(Who::Unproven) }
    }

    fn is_ancestor(&self, pid: u32) -> Option<bool> {
        let (mut at, mut passed) = (std::process::id(), HashSet::new());
        while at > 1 {
            if at == pid {
                return Some(true);
            }
            if !passed.insert(at) {
                return None;
            }
            at = crate::procid::parent(at)?;
        }
        Some(false)
    }

    fn start(&self, pid: u32) -> Option<u64> {
        crate::procid::start(pid)
    }

    fn start_ms(&self, pid: u32) -> Option<u64> {
        // microseconds since the epoch on macOS; other systems count from the boot, which Orca's lease cannot be compared with
        crate::procid::start(pid).filter(|_| cfg!(target_os = "macos")).map(|us| us / 1000)
    }

    fn alive(&self, pid: u32) -> bool {
        crate::health::pid_alive(pid)
    }

    fn procs(&self) -> Vec<Proc> {
        procs::snapshot()
    }

    fn transcript_ms(&self, t: &Target) -> Option<u64> {
        transcript_ms(t)
    }

    fn cancel(&self, id: &str, turn: &str, fence: i64, op: &str) -> Cancel {
        native::cancel(&self.orca, id, turn, fence, op)
    }

    fn index_lock(&self, t: &Target) -> Option<PathBuf> {
        let (_, path) = t.workspace.split_once("::")?;
        Some(crate::dswire::facts::git_dir(path)?.join(defaults::text("force_stop.index_lock"))).filter(|p| p.exists())
    }
}

/// The last write of the chat's transcript, its subagents' included (`force_stop.transcripts`), below the account home it runs with.
fn transcript_ms(t: &Target) -> Option<u64> {
    let place = defaults::raw("force_stop.transcripts");
    let written =
        |p: &Path| Some(std::fs::metadata(p).ok().filter(std::fs::Metadata::is_file)?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64);
    let files = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
    if t.account.is_empty() {
        return None;
    }
    let account = Path::new(&t.account);
    if !t.rollout.is_empty() {
        return written(&account.join(place.str_field("codex_dir")).join(&t.rollout));
    }
    if t.native.is_empty() {
        return None;
    }
    let name = format!("{}{}", t.native, place.str_field("claude_ext"));
    files(&account.join(place.str_field("claude_dir")))
        .iter()
        .filter_map(|project| {
            let own = written(&project.join(&name))?;
            let children = files(&project.join(&t.native).join(place.str_field("claude_children")));
            Some(children.iter().filter_map(|c| written(c)).fold(own, u64::max))
        })
        .max()
}

#[cfg(test)]
mod tests;
