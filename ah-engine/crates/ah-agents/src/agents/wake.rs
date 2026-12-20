//! `ah-engine agents wake-watch [--auto]`: the ONE wake Monitor of a session (the agent wake rows and, in a DevSwarm session, the
//! mesh wake rows; `devswarm wake-watch` is a deprecated alias of it). Below, the description of the agent half.
//!
//! The merged watcher: [`run_merged`] runs the agent half ([`run`]) on a thread while the calling thread runs the DevSwarm half
//! ([`crate::wakew::run`]). Each half keeps its own switch (`agents.wakeWatch`, `devswarm.wakeWatch`) and its own lock, so a half that
//! is off or not applicable prints nothing and the other carries on; the process ends when both halves have ended.
//!
//! The wake Monitor of a session. The host runs it as a Monitor (armed at SessionStart by the
//! plugin's monitor entry): every line it prints on stdout is an event delivered to the session, so a session that went idle is woken
//! when the tracker queues a wake row for it (an agent idle with an open task, a looping or burning agent, a watched process that
//! ended). It only stats and reads one file of its own session while quiet: no tokens, no commands.
//!
//! The tracker writes the rows ([`super::sinks::WakeFeed`]); this process only reads them, prints each once, and renews a stamp that
//! tells the tracker the session can be woken (the `monitor_unarmed` signal reads it). Everything it says, waits and names is config.
use super::sinks::WakeFeed;
use super::{Env, lim, pth};
use crate::clidata::Parsed;
use crate::defaults;
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

fn setting_num(key: &str) -> u64 {
    defaults::num(key).max(1)
}

/// The session this watcher belongs to: the first of the configured variables that is set.
fn session(env: &Env) -> Option<String> {
    defaults::list("agent_tracker.wake_session_env")
        .into_iter()
        .filter_map(|v| env.settings.env.get(v).cloned())
        .find(|s| !s.trim().is_empty())
        .or_else(|| session_from_tree(env, std::process::id()))
}

/// A Monitor's shell carries no session variable: walk up from `start` (at most `wake_walk_depth` parents) to the process the host
/// registered for a session and take its session id.
pub fn session_from_tree(env: &Env, start: u32) -> Option<String> {
    let sessions = super::live::registry(env)?;
    let mut pid = start;
    for _ in 0..=defaults::num("agent_tracker.wake_walk_depth") {
        if let Some(s) = sessions.iter().find(|s| s.pid == pid) {
            return Some(s.id.clone());
        }
        pid = crate::procid::parent(pid).filter(|p| *p > 1)?;
    }
    None
}

fn parent_gone(start: i32) -> bool {
    if start <= 0 {
        return false;
    }
    // SAFETY: getppid(2) takes no arguments and cannot fail.
    let cur = unsafe { libc::getppid() };
    cur != start || cur == 1
}

fn stamp(path: &Path, now: u64) {
    if let Some(d) = path.parent() {
        crate::discard::harmless(std::fs::create_dir_all(d)); // keep: the write below reports a missing directory
    }
    let body = serde_json::json!({"pid": std::process::id(), "ts": now}).to_string();
    crate::discard::harmless(crate::atomic::write(path, body)); // keep: a missed stamp only makes the next tick re-stamp
}

/// Atomic per-session ownership; a crashed watcher releases the flock automatically.
fn acquire(stamp: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let parent = stamp.parent()?;
    std::fs::create_dir_all(parent).ok()?;
    let lock = crate::paths::lock_for(stamp);
    let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).custom_flags(libc::O_NOFOLLOW).open(lock).ok()?;
    crate::health::flock(&file, libc::LOCK_EX | libc::LOCK_NB).then_some(file)
}

/// Another live watcher already holds a fresh stamp for this session.
fn held_elsewhere(env: &Env, path: &Path) -> bool {
    let fresh = crate::checks::agent_scan::mtime_ms(path).is_some_and(|m| env.now_ms.saturating_sub(m as u64) <= lim("stale_lock_ms"));
    let pid = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v["pid"].as_u64());
    fresh && pid.is_some_and(|p| p as u32 != std::process::id() && crate::health::pid_alive(p as u32))
}

fn emit(line: &str) {
    let mut out = std::io::stdout().lock();
    crate::discard::harmless(out.write_all(format!("{line}\n").as_bytes())); // keep: a closed pipe ends the parent check, not the loop
    crate::discard::harmless(out.flush()); // keep: same
}

/// New complete rows of the feed since `offset`; returns the rows with the line to print for each, and the new offset.
fn drain(feed: &Path, offset: u64) -> (Vec<(Value, String)>, u64) {
    let Ok(t) = std::fs::read(feed) else { return (Vec::new(), offset) };
    let len = t.len() as u64;
    if len < offset {
        return (Vec::new(), 0);
    }
    let tail = &t[offset as usize..];
    let end = tail.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let lines = String::from_utf8_lossy(&tail[..end])
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let line = v["text"].as_str().map(|t| defaults::render("msg.agent_wake_line", &[("text", &t)]))?;
            Some((v, line))
        })
        .collect();
    (lines, offset + end as u64)
}

/// Record a printed wake row as delivered, in the same file and shape the `agent-reminders` check writes, so the tick stamps the
/// flag's `delivered_at` for a wake delivery too (it read only the hook's deliveries before, and a woken idle session never showed one).
fn record(env: &Env, sid: &str, v: &Value, now: u64) {
    let row = serde_json::json!({"id": v["id"], "key": super::sinks::key_of(sid), "signal": v["signal"], "agent": v["agent"], "ts": now, "channel": super::chan("wake")});
    crate::discard::harmless(super::sinks::append(&env.dir().join(pth("delivered")), &row)); // keep: a lost row only leaves delivered_at at 0
    crate::metrics::bump_by_shared("merged_watch_rows", &[("source", "agent")], 1);
}

/// The merged watcher (`agents wake-watch`, and `devswarm wake-watch` as a deprecated alias): the agent half on a thread, the DevSwarm
/// half on this one. `alias`: invoked as `devswarm wake-watch`, which says on stderr that the verb is deprecated and keeps that verb's
/// own refusal lines for a hand start (no `--auto`). Returns the exit code: the DevSwarm half's when the agent half never armed,
/// else 0 (a half that is switched off or not applicable is not a failure).
pub fn run_merged(p: &Parsed, alias: bool) -> i32 {
    let flag = defaults::text("agent_tracker.wake_flag_auto");
    let auto = p.rest.iter().any(|a| a == flag);
    if alias {
        diag(defaults::text("msg.wake_alias_deprecated"));
    }
    let mut dev_rest: Vec<String> = p.rest.iter().skip(1).cloned().collect();
    // the DevSwarm half is the normal "not a DevSwarm session" case for a plain session: its refusals stay quiet unless a hand start
    // through the old verb asked for them
    if !(alias && !auto) && !dev_rest.iter().any(|a| a == flag) {
        dev_rest.push(flag.to_string());
    }
    let quiet = auto || alias; // the old verb never printed the agent half's refusals
    // ONE host for both halves: the host of the session this watcher serves, from that session's process (never the watcher's own markers)
    let host = Env::current().map(|env| serving_host(&env));
    let pin = host.clone();
    let agent = std::thread::spawn(move || guarded(move || run_for_host(quiet, pin), &mut |l| emit(l)));
    let dev_code = crate::wakew::run_for_host(&dev_rest, host);
    // `None`: the agent half never armed (switched off, no session, held elsewhere), so the exit code follows the DevSwarm half
    if agent.join().ok().flatten().is_some() { 0 } else { dev_code }
}

/// Run the agent half so that its panic is seen on the monitor stream the moment it happens, not only in the crash file the panic hook
/// writes: one stdout line naming the failed half (the DevSwarm half keeps the process alive), counted in `merged_watch_failed`. A
/// panicked half counts as one that never armed.
pub fn guarded(half: impl FnOnce() -> Option<i32> + std::panic::UnwindSafe, out: &mut dyn FnMut(&str)) -> Option<i32> {
    std::panic::catch_unwind(half).unwrap_or_else(|_| {
        let name = defaults::text("agent_tracker.watch_half_agent");
        out(&defaults::render("msg.agent_wake_half_failed", &[("half", &name)]));
        crate::metrics::bump_by_shared("merged_watch_failed", &[("half", name)], 1);
        None
    })
}

fn diag(line: &str) {
    crate::discard::harmless(std::io::stderr().lock().write_all(line.as_bytes())); // keep: a closed stderr must not stop the watcher
}

/// Run the agent half until the process that started it is gone. Returns `Some(0)`, or `None` when it never armed.
pub fn run(auto: bool) -> Option<i32> {
    run_for_host(auto, None)
}

/// The host of the session this watcher serves, for both arming gates: the registered process of the session [`session`] names, resolved
/// by the shared target resolver. `None`: no resolved host (no such session, its process or environment unreadable): the host tables'
/// `default` row, the same answer for both halves.
pub fn serving_host(env: &Env) -> Option<String> {
    let pid = session(env).and_then(|sid| super::live::registry(env)?.into_iter().find(|s| s.id == sid)).map_or(0, |s| s.pid);
    env.host_of(pid).name().map(str::to_string)
}

/// [`run`] with the serving host already resolved (`Some`, by [`serving_host`]) or left to be resolved here (`None`).
pub fn run_for_host(auto: bool, host: Option<Option<String>>) -> Option<i32> {
    let env = Env::current()?;
    let refuse = |why: &str| {
        if !auto {
            emit(&defaults::render("msg.agent_wake_refused", &[("reason", &why)]));
        }
        None
    };
    let sid = session(&env);
    // the switch follows the host of the session this watcher serves (its own process's environment may carry no host marker)
    let host = host.unwrap_or_else(|| serving_host(&env));
    if !env.switch("agent_tracker.setting") || !env.switch_for_host("agent_tracker.wake_setting", host.as_deref()) {
        return refuse(defaults::text("msg.agent_wake_reason_off"));
    }
    let Some(sid) = sid else { return refuse(defaults::text("msg.agent_wake_reason_no_session")) };
    let armed = WakeFeed::stamp(&env, &sid);
    // Hold a kernel lock for the whole watcher lifetime: the old check-then-stamp race let two starters both enter pump.
    // The separate stable inode stays locked while the JSON stamp is atomically replaced by each renewal.
    let Some(_lease) = acquire(&armed) else { return refuse(defaults::text("msg.agent_wake_reason_held")) };
    if held_elsewhere(&env, &armed) {
        return refuse(defaults::text("msg.agent_wake_reason_held"));
    }
    // SAFETY: getppid(2) takes no arguments and cannot fail.
    let start_ppid = unsafe { libc::getppid() };
    let poll = Duration::from_millis(setting_num("agent_tracker.wake_poll_ms"));
    crate::obs::actproc::register(&format!("{}-{}", defaults::text("act.watcher_name"), super::sinks::key_of(&sid)), defaults::text("act.watcher_kind"), &[]);
    pump(&env, &sid, poll, &mut |l| emit(l), &|| parent_gone(start_ppid));
    Some(0)
}

/// The loop of the watcher: renew the stamp, print each new row of the session's feed once, stop when `stop` says so. Rows from before
/// the watcher armed are not replayed (the reminder queue still delivers them at the next turn).
pub fn pump(env: &Env, sid: &str, poll: Duration, out: &mut dyn FnMut(&str), stop: &dyn Fn() -> bool) {
    let (feed, armed) = (WakeFeed::file(env, sid), WakeFeed::stamp(env, sid));
    let mut offset = std::fs::metadata(&feed).map(|m| m.len()).unwrap_or(0);
    let every = setting_num("agent_tracker.wake_stamp_ms");
    let mut last_stamp = 0u64;
    let mut window_ms = coalesce_ms(env);
    // rows drained but not yet printed: (row, its line, when it was drained)
    let mut held: Vec<(Value, String, u64)> = Vec::new();
    loop {
        let now = crate::health::now_ms();
        if now.saturating_sub(last_stamp) >= every {
            stamp(&armed, now);
            last_stamp = now;
            window_ms = coalesce_ms(env); // re-read with the stamp: a changed setting applies without a restart
        }
        let (lines, next) = drain(&feed, offset);
        for (v, l) in lines {
            if window_ms == 0 {
                out(&l);
                record(env, sid, &v, now);
            } else {
                held.push((v, l, now));
            }
        }
        if held.first().is_some_and(|(_, _, first)| now.saturating_sub(*first) >= window_ms) {
            flush(env, sid, &mut held, now, out);
        }
        if next != offset {
            offset = next;
            let mut cur = feed.clone().into_os_string();
            cur.push(pth("cursor_ext"));
            crate::discard::harmless(crate::atomic::write_styled(
                cur,
                drain_count(&feed, offset).to_string(),
                crate::atomic::Style { skip_sync: true, ..Default::default() },
            )); // keep: only delays the compaction of the feed
        }
        if stop() {
            flush(env, sid, &mut held, now, out); // rows held for the window are not dropped with the watcher
            crate::discard::harmless(std::fs::remove_file(&armed)); // keep: a stale stamp expires on its own
            return;
        }
        std::thread::sleep(poll);
    }
}

/// The coalescing window in milliseconds (`agents.wakeCoalesceSeconds`; 0 = print every row at once).
fn coalesce_ms(env: &Env) -> u64 {
    let secs = crate::checks::guardkit::settings::get_num(&env.settings, defaults::raw("agent_tracker.wake_coalesce_setting"));
    (secs.max(0.0) * 1000.0) as u64
}

/// Print what was held: one row as its own line, several as ONE coalesced line that counts rows per agent. Every row is recorded as
/// delivered, as a row printed at once is.
fn flush(env: &Env, sid: &str, held: &mut Vec<(Value, String, u64)>, now: u64, out: &mut dyn FnMut(&str)) {
    let rows = std::mem::take(held);
    if let [(v, l, _)] = rows.as_slice() {
        out(l);
        record(env, sid, v, now);
        return;
    }
    let Some(first) = rows.first().map(|r| r.2) else { return };
    let last = rows.last().map_or(first, |r| r.2);
    out(&merged(&rows, last.saturating_sub(first)));
    for (v, _, _) in &rows {
        record(env, sid, v, now);
    }
}

/// The one line for several wake rows: rows per agent, with each agent's distinct signals, in order of first appearance.
fn merged(rows: &[(Value, String, u64)], span_ms: u64) -> String {
    let mut per: Vec<(String, u64, Vec<String>)> = Vec::new();
    for (v, _, _) in rows {
        let (agent, signal) = (v["agent"].as_str().unwrap_or_default(), v["signal"].as_str().unwrap_or_default());
        let i = per.iter().position(|(a, _, _)| a == agent).unwrap_or_else(|| {
            per.push((agent.to_string(), 0, Vec::new()));
            per.len() - 1
        });
        per[i].1 += 1;
        if !per[i].2.iter().any(|x| x == signal) {
            per[i].2.push(signal.to_string());
        }
    }
    let cfg = defaults::raw("agent_tracker.wake_merge");
    let items: Vec<String> = per
        .iter()
        .map(|(agent, n, signals)| {
            defaults::render("msg.agent_wake_merged_item", &[("agent", agent), ("n", n), ("signals", &signals.join(cfg.str_field("signal_sep")))])
        })
        .collect();
    defaults::render("msg.agent_wake_merged", &[("n", &rows.len()), ("secs", &span_ms.div_ceil(1000)), ("items", &items.join(cfg.str_field("item_sep")))])
}

/// Lines in the feed up to `offset` (the cursor file counts rows, like the reminder queue's).
fn drain_count(feed: &Path, offset: u64) -> u64 {
    std::fs::read(feed).map(|t| t[..(offset as usize).min(t.len())].iter().filter(|b| **b == b'\n').count() as u64).unwrap_or(0)
}
