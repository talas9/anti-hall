//! `ah-engine auto-rotate [--home <dir>] [--json]` (T-321): the executor of the auto-rotate feature.
//!
//! The decision stays in plugin JavaScript (D88): the Stop check `engine/logic/auto-rotate.js` finds a chat at its context point whose own
//! handover is saved and only writes a request file under `auto_rotate.dir`. This module runs from the scheduler job `auto_rotate` and
//! handles each request once it is past its delay: it re-reads the live agent list (the chat must still be idle), writes the rotation
//! marker (Orca chat id -> handover path), ends the context the configured way (`auto_rotate.method`: Orca's own clear, [`native`]) and
//! records the outcome (ledger line, metric, event log). A refused or lost clear is asked again after `auto_rotate.retry_ms`,
//! `auto_rotate.max_attempts` times in all, unless a turn ran since; then it is given up (`gaveUpAt`) and the session is asked to tell
//! its owner (GH #1442). A request whose chat no longer runs the session that asked ([`native::Reply::Ended`]) is over at once. A cleared chat is idle and empty: the job sends it one prompt (`session.poke`) to go on from the handover,
//! recorded before the send so it never goes twice, and counts it as resumed once the chat is working or was updated after it (a first turn that runs long is a resume, never a failure). Only the session's OWN
//! chat id is ever targeted: it comes from the request file name, matches `auto_rotate.id_re`, and Orca's record must show that chat
//! running the very session that asked. Every path, program, argument, pattern, limit and text is in `engine/defaults/auto_rotate.toml`.
//! Nothing is deleted here; the recap files ([`recap`]) age out with the `maintain` job.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable optional state file is the same as an absent one (fail-open: nothing is sent)
// - an unwritten record repeats nothing worse than a skipped step (a request is marked handled only after its outcome)

use crate::checks::guardkit::nodelock::{self, Params};
use crate::clidata::Parsed;
use crate::defaults;
use crate::harness::safety::Caller;
use crate::harness::tele::{FileSink, Sink, WithheldSink};
use crate::meshw::hivecontrol::{Full, op_full, op_full_to};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One handled request (or confirmation check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// The Orca chat id.
    pub id: String,
    /// One of `auto_rotate.outcomes`.
    pub outcome: String,
    /// Why, in a few words.
    pub detail: String,
}

fn outcome(key: &str) -> String {
    defaults::raw("auto_rotate.outcomes").str_field(key).to_string()
}

fn status(key: &str) -> String {
    defaults::raw("auto_rotate.statuses").str_field(key).to_string()
}

fn dir_of(home: &Path) -> PathBuf {
    home.join(defaults::text("auto_rotate.dir"))
}

fn file_name(prefix_key: &str, id: &str) -> String {
    format!("{}{id}{}", defaults::text(prefix_key), defaults::text("auto_rotate.file_ext"))
}

/// The idle recheck's switches: the recheck itself (`autoRotate.idleRecheck`) and whether a done record counts (`autoRotate.doneSignal`).
#[derive(Debug, Clone, Copy)]
pub struct Recheck {
    /// The idle recheck is on.
    pub on: bool,
    /// The done signal is on: a recorded handover's time counts as a change of the chat.
    pub done: bool,
    /// The clear recap's settings.
    pub recap: recap::Cfg,
}

/// `ah-engine auto-rotate`.
pub fn run_cmd(p: &Parsed) -> i32 {
    let flag = p.rest.iter().position(|a| a == "--home").and_then(|i| p.rest.get(i + 1)).cloned().filter(|h| !h.is_empty());
    let Some(env) = crate::agents::Env::current() else {
        let msg = defaults::text("auto_rotate.msg_no_home");
        if p.json {
            println!("{}", json!({"error": msg}));
        } else {
            eprintln!("{msg}");
        }
        return 1;
    };
    let home = flag.map(PathBuf::from).unwrap_or_else(|| env.home.clone());
    // a skip (the owner's `skip.json`) stops a send already requested, as the switch does
    let enabled =
        env.switch("auto_rotate.set_enabled") && !crate::checks::guardkit::settings::is_skipped(&env.settings, defaults::text("auto_rotate.skip_name"));
    let verify_ms = crate::checks::guardkit::settings::get_num(&env.settings, defaults::raw("auto_rotate.set_verify_timeout_ms")).max(0.0) as u64;
    let max_per_hour = crate::checks::guardkit::settings::get_num(&env.settings, defaults::raw("auto_rotate.set_max_per_hour")).max(0.0) as u64;
    let base: HashMap<String, String> = ah_core::envsnap::process_vars().collect();
    let recheck = Recheck { on: env.switch("auto_rotate.set_recheck"), done: env.switch("auto_rotate.set_done"), recap: recap::Cfg::load(&env.settings) };
    let Some(out) = run(&home, env.now_ms, enabled, recheck, verify_ms, max_per_hour, &base) else {
        let busy = defaults::text("auto_rotate.msg_busy");
        if p.json {
            println!("{}", json!({"busy": true, "detail": busy}));
        } else {
            println!("{busy}");
        }
        return 0;
    };
    if p.json {
        let rows: Vec<Value> = out.iter().map(|d| json!({"id": d.id, "outcome": d.outcome, "detail": d.detail})).collect();
        println!("{}", json!({"rotations": rows}));
    } else {
        for d in &out {
            println!("{}", line(d));
        }
    }
    0
}

/// The row of `auto_rotate.methods` that `auto_rotate.method` names: how the job ends a context.
fn method() -> Option<&'static defaults::V> {
    defaults::raw("auto_rotate.methods").get(defaults::text("auto_rotate.method"))
}

/// Handle every due request and every unconfirmed send once, under the run lock. `None` when another run holds the lock.
/// `base_env` is the process environment the harness op may keep (`auto_rotate.env_forward.keep`).
pub fn run(
    home: &Path,
    now_ms: u64,
    enabled: bool,
    recheck: Recheck,
    verify_ms: u64,
    max_per_hour: u64,
    base_env: &HashMap<String, String>,
) -> Option<Vec<Done>> {
    let dir = dir_of(home);
    crate::discard::harmless(std::fs::create_dir_all(&dir)); // keep: the lock and record writes below fail and say so
    let held = nodelock::acquire(&dir.join(defaults::text("auto_rotate.lock_file")).to_string_lossy(), lock_params())?;
    let handled_path = dir.join(defaults::text("auto_rotate.handled_file"));
    let mut handled = read_object(&handled_path).unwrap_or_default();
    let mut out = vec![];
    for (id, path) in request_files(&dir) {
        let Some(req) = read_object(&path) else { continue };
        let Some(at) = req.get("requestedAt").and_then(Value::as_f64).filter(|v| v.is_finite()) else { continue };
        if handled.get(&id).and_then(Value::as_f64).is_some_and(|last| last >= at) {
            continue;
        }
        let due = req.get("notBefore").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(at);
        if (now_ms as f64) < due {
            continue;
        }
        let mut done = handle(home, &dir, &id, &req, at, now_ms, enabled, max_per_hour, base_env, &mut handled, &handled_path, &recheck.recap);
        // Retry delays move notBefore, but cannot renew an incomplete handover indefinitely.
        if done.outcome == outcome("unsettled") && (now_ms as f64) - at >= defaults::num("auto_rotate.request_ttl_ms") as f64 {
            done.outcome = outcome("expired");
        }
        // a full hour, or a handover still being written, waits for its turn and costs no attempt: the request stands
        if (done.outcome == outcome("skipped_cap") || done.outcome == outcome("unsettled")) && reschedule(&path, at, now_ms, false) {
            out.push(done);
            continue;
        }
        record(&dir, &done, at, now_ms);
        handled.insert(id.clone(), json!(at));
        let retry = defaults::list("auto_rotate.retry_outcomes").iter().any(|k| outcome(k) == done.outcome);
        out.push(done);
        if retry && let Some(failure) = again(&dir, &id, &path, at, now_ms, &mut handled, base_env) {
            if req.get("workerId").and_then(Value::as_str) == Some(&id) {
                worker_notice(home, &failure, at);
            }
            out.push(failure);
        }
    }
    if enabled && recheck.done && method().is_some_and(|m| !m.str_field("via").is_empty()) {
        out.extend(resume_terminals(home, &dir, now_ms, verify_ms));
    }
    for (id, done) in verify(home, &dir, now_ms, verify_ms, base_env) {
        out.push(done);
        let path = dir.join(file_name("auto_rotate.request_prefix", &id));
        let at = read_object(&path).and_then(|r| r.get("requestedAt").and_then(Value::as_f64));
        if let Some(at) = at {
            out.extend(again(&dir, &id, &path, at, now_ms, &mut handled, base_env));
        }
    }
    for Stall { id, receipt, session, cwd, since, workspace } in stalls(&dir, now_ms) {
        if !native::user_dir(home, base_env).is_some_and(|d| native::replaced(&d, &id, Some(&session))) {
            let msg = defaults::render("auto_rotate.codex_stall_message", &[("chat", &id), ("cwd", &cwd)]);
            if !crate::agents::closing::notify_stalled(&cwd, &msg, workspace) {
                continue;
            }
        }
        crate::discard::harmless(write_file(&receipt, &json!({"sessionId":session,"since":since}).to_string())); // a missing receipt retries
    }
    if enabled && recheck.on {
        out.extend(recheck::recheck(&dir, now_ms, base_env, &handled, recheck.done));
    }
    if enabled {
        out.extend(replies(home, &dir, now_ms, base_env));
        out.extend(resume(&dir, now_ms, base_env));
    }
    crate::discard::harmless(write_file(&handled_path, &Value::Object(handled).to_string())); // keep: an unwritten record only repeats a skipped request
    // last: it reads whole transcripts, and nothing of a clear or its resume prompt may wait for it
    recap::typed(&dir, &recheck.recap, now_ms, enabled, base_env);
    held.release(); // a lock not released (no longer ours, or gone) is left alone; one left behind goes stale and is taken over
    Some(out)
}

/// Why the handover cannot be sent from yet, or `None` when it is a regular file (never a link), complete by the same rule as the Stop check
/// (`ctxbudget.ah_handover_ready`: long enough, names its next action) and quiet (not written for `auto_rotate.handover_quiet_ms`).
fn unsettled(path: &str, now_ms: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok().filter(std::fs::Metadata::is_file);
    let Some(meta) = meta else { return Some(defaults::text("auto_rotate.msg_handover_not_file").to_string()) };
    let quiet = defaults::num("auto_rotate.handover_quiet_ms") as f64;
    let written = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as f64);
    if written.is_none_or(|w| (now_ms as f64) - w < quiet) {
        return Some(defaults::text("auto_rotate.msg_handover_writing").to_string());
    }
    if complete(path) { None } else { Some(defaults::text("auto_rotate.msg_handover_incomplete").to_string()) }
}

/// Whether a handover can carry the work: the rule of the Stop check (`ctxbudget.ah_handover_ready`), read from the same config.
fn complete(path: &str) -> bool {
    use std::io::Read;
    let want = defaults::raw("ctxbudget.ah_handover_ready");
    let read = |k: &str| want.get(k).and_then(defaults::V::as_integer).unwrap_or(0).max(0) as u64;
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut bytes = vec![];
    if file.take(read("read_bytes")).read_to_end(&mut bytes).is_err() {
        return false;
    }
    let text = String::from_utf8_lossy(&bytes);
    let Ok(next) = Regex::new(&format!("(?i){}", want.str_field("next_re"))) else { return false };
    text.trim().chars().count() as u64 >= read("min_chars") && next.is_match(&text)
}

/// Ask a failed or unconfirmed clear again while attempts are left and no turn ran since; else give it up, where its owner sees it.
fn again(dir: &Path, id: &str, path: &Path, at: f64, now_ms: u64, handled: &mut Map<String, Value>, base_env: &HashMap<String, String>) -> Option<Done> {
    let req = read_object(path)?;
    if req.get("requestedAt").and_then(Value::as_f64) != Some(at) {
        return None;
    }
    let limit = at + defaults::num("auto_rotate.cancel_slack_ms") as f64;
    let codex = req.get("codex") == Some(&Value::Bool(true));
    let moved = req.get("transcript").and_then(Value::as_str).and_then(|p| ran_since(p, codex, limit)) == Some(true);
    if moved || req.get("cancelledAt").is_some() {
        return None; // the session went on: its next Stop asks again
    }
    if reschedule(path, at, now_ms, true) {
        handled.remove(id);
        return None;
    }
    let marker_path = dir.join(file_name("auto_rotate.marker_prefix", id));
    let mut marker = Value::Object(read_object(&marker_path).unwrap_or_default());
    set(&mut marker, "gaveUpAt", json!(now_ms));
    crate::discard::harmless(write_file(&marker_path, &marker.to_string())); // keep: the ledger line below still tells doctor
    if req.contains_key("workerId") {
        // The caller notifies the parent through the mesh. Never type into the terminal on failure.
        let d = Done { id: id.to_string(), outcome: outcome("gave_up"), detail: defaults::text("auto_rotate.terminal_exhausted").to_owned() };
        record(dir, &d, at, now_ms);
        return Some(d);
    }
    // the chat is idle, so nothing would say it: one prompt makes the session tell its owner what to do
    let handover = req.get("handover").and_then(Value::as_str).unwrap_or_default();
    let told = prompt(id, &defaults::render("auto_rotate.owner_prompt", &[("path", &handover)]), base_env, &FileSink);
    let d = Done { id: id.to_string(), outcome: outcome("gave_up"), detail: if told.call.ok { String::new() } else { why(&told) } };
    record(dir, &d, at, now_ms);
    Some(d)
}

/// Move a request to `auto_rotate.retry_ms` from now; `attempt` counts it against `auto_rotate.max_attempts`. False when no attempt is
/// left, a newer request took its place or it could not be written.
fn reschedule(path: &Path, at: f64, now_ms: u64, attempt: bool) -> bool {
    let Some(mut req) = read_object(path) else { return false };
    if req.get("requestedAt").and_then(Value::as_f64) != Some(at) {
        return false;
    }
    let tried = req.get("attempts").and_then(Value::as_u64).unwrap_or(0) + u64::from(attempt);
    if attempt && tried >= defaults::num("auto_rotate.max_attempts") {
        return false;
    }
    req.insert("attempts".into(), json!(tried));
    req.insert("notBefore".into(), json!(now_ms + defaults::num("auto_rotate.retry_ms")));
    write_file(path, &Value::Object(req).to_string()).is_ok()
}

/// The marker of a clear that arrived and whose new context was not started yet.
fn unresumed(m: Option<&Map<String, Value>>, now_ms: u64) -> bool {
    m.is_some_and(|m| {
        !m.contains_key("workerId")
            && !m.contains_key("pokedAt")
            && !m.contains_key("gaveUpAt")
            && m.get("clearedAt")
                .or_else(|| m.get("consumedAt"))
                .and_then(Value::as_u64)
                .is_some_and(|c| now_ms.saturating_sub(c) < defaults::num("auto_rotate.marker_max_age_ms"))
    })
}

/// The file with the job's own fields of chat `id` (`pokedAt` and what follows it). The SessionStart of the new context rewrites the marker
/// from the copy it read, so a field the job wrote there meanwhile would be lost and the prompt sent again. A worker's marker is read by no
/// hook, and an older plugin names no such file: both keep the fields in the marker.
fn job_path(dir: &Path, id: &str, marker: &Map<String, Value>) -> PathBuf {
    let own = !marker.contains_key("workerId") && defaults::has("auto_rotate.resume_state_prefix");
    dir.join(file_name(if own { "auto_rotate.resume_state_prefix" } else { "auto_rotate.marker_prefix" }, id))
}

/// The job's own fields for this very marker (`writtenAt` tells one clear of a chat from the next).
fn job_fields(dir: &Path, id: &str, marker: &Map<String, Value>) -> Map<String, Value> {
    let of = |m: &Map<String, Value>| m.get("writtenAt").cloned().unwrap_or(Value::Null);
    read_object(&job_path(dir, id, marker)).filter(|j| of(j) == of(marker)).unwrap_or_else(|| Map::from_iter([("writtenAt".to_string(), of(marker))]))
}

/// The marker of chat `id` with the job's own fields over it.
fn read_marker(dir: &Path, id: &str) -> Option<Map<String, Value>> {
    let mut m = read_object(&dir.join(file_name("auto_rotate.marker_prefix", id)))?;
    m.extend(job_fields(dir, id, &m));
    Some(m)
}

/// Write the job's own fields of `marker` (a null takes the field back).
fn note_job(dir: &Path, id: &str, marker: &Map<String, Value>, fields: &[(&str, Value)]) -> std::io::Result<()> {
    let mut job = job_fields(dir, id, marker);
    for (k, v) in fields {
        if v.is_null() {
            job.remove(*k)
        } else {
            job.insert((*k).to_string(), v.clone())
        };
    }
    write_file(&job_path(dir, id, marker), &Value::Object(job).to_string())
}

/// Start the new context of every confirmed clear with one prompt to its own chat. `pokedAt` is written before the send, so a run killed
/// in between never sends twice; a refused send takes it back and is tried again, `auto_rotate.max_attempts` times in all.
fn resume(dir: &Path, now_ms: u64, base_env: &HashMap<String, String>) -> Vec<Done> {
    let mut out = vec![];
    for (id, _) in marker_files(dir) {
        let Some(m) = read_marker(dir, &id).filter(|m| unresumed(Some(m), now_ms)) else { continue };
        let extra = match recap::step(dir, &id, &m, now_ms, base_env) {
            recap::Step::Wait => continue,
            recap::Step::Go(extra) => extra,
        };
        // read again: the step above records its own field, and a trigger starts the context that consumes the marker
        let Some(m) = read_marker(dir, &id).filter(|m| unresumed(Some(m), now_ms)) else { continue };
        let tried = m.get("resumeAttempts").and_then(Value::as_u64).unwrap_or(0) + 1;
        let handover = m.get("handoverPath").and_then(Value::as_str).unwrap_or_default().to_string();
        let role = m.get("role").and_then(Value::as_str).unwrap_or_default().to_string();
        if note_job(dir, &id, &m, &[("pokedAt", json!(now_ms)), ("resumeAttempts", json!(tried))]).is_err() {
            continue; // not recorded, so not sent: the next tick tries again
        }
        // the role the engine had on record when the request was written picks the wording; none, or none known, the general one
        let template = defaults::raw("auto_rotate.resume_prompts").get(&role).map(|v| v.as_str().unwrap_or_default().to_string()).filter(|t| !t.is_empty());
        let text =
            template.map_or_else(|| defaults::render("auto_rotate.resume_prompt", &[("path", &handover)]), |t| defaults::fill(&t, &[("path", &handover)]));
        let events: &dyn Sink = if extra.is_some() { &WithheldSink } else { &FileSink };
        let sent = prompt(&id, &(text + extra.as_deref().unwrap_or_default()), base_env, events);
        let (key, undo) = if sent.call.ok || in_doubt(&sent) {
            ("resume_sent", None)
        } else if tried >= defaults::num("auto_rotate.max_attempts") {
            ("gave_up", Some(("gaveUpAt", json!(now_ms))))
        } else {
            ("resume_failed", Some(("pokedAt", Value::Null)))
        };
        if let Some(field) = undo {
            crate::discard::harmless(note_job(dir, &id, &m, &[field])); // keep: unwritten, the prompt is not sent again; the owner's own prompt starts the turn
        }
        // a failed call names its whole command line: with the recap in it, only its exit code is recorded
        let detail = match (key, &extra) {
            ("resume_sent", _) => String::new(),
            (_, Some(_)) => defaults::render("clear_recap.send_failed", &[("code", &sent.code.map_or_else(String::new, |c| c.to_string()))]),
            _ => why(&sent),
        };
        let d = Done { id, outcome: outcome(key), detail };
        record(dir, &d, now_ms as f64, now_ms);
        out.push(d);
    }
    out
}

/// Queue one prompt to the chat itself.
fn prompt(id: &str, text: &str, base_env: &HashMap<String, String>, events: &dyn Sink) -> Full {
    op_full_to(
        defaults::text("auto_rotate.op_resume"),
        &[(defaults::text("auto_rotate.op_id_arg"), chat_target(id).as_str()), (defaults::text("auto_rotate.op_prompt_arg"), text)],
        &op_env(id, base_env),
        None,
        Caller::Automatic(defaults::text("auto_rotate.resume_kind").to_string()),
        events,
    )
}

/// The marker of a new context that got its prompt and has not been seen to reply.
fn awaiting_reply(m: Option<&Map<String, Value>>) -> bool {
    m.is_some_and(|m| {
        // Older terminal markers have no confirmed replacement identity. Never
        // attach an old prompt (including an already reported failure) to a new worker.
        (!m.contains_key("workerId") || m.contains_key("resumeSessionId"))
            && m.contains_key("pokedAt")
            && !m.contains_key("resumedAt")
            && !m.contains_key("gaveUpAt")
            && !m.contains_key("goneAt")
            && !m.contains_key("unknownAt")
    })
}

/// Back off after an unreadable observation or a worker still idle on the last check.
fn reply_due(m: Option<&Map<String, Value>>, now_ms: u64) -> bool {
    awaiting_reply(m)
        && m.is_some_and(|m| {
            ["listFailedAt", "workerIdleAt"]
                .iter()
                .filter_map(|k| m.get(*k).and_then(Value::as_u64))
                .all(|f| now_ms.saturating_sub(f) >= defaults::num("auto_rotate.reply_list_backoff_ms"))
        })
}

enum ReplyState {
    Active,
    Idle,
    Gone,
}

fn chat_reply(home: &Path, id: &str, m: &Map<String, Value>, poked: u64, base_env: &HashMap<String, String>) -> Option<ReplyState> {
    let list = op_full(defaults::text("auto_rotate.op_list"), &[], &op_env(id, base_env), None, Caller::Agent);
    let row = list.rows.iter().find(|r| r.get("session_id").and_then(Value::as_str) == Some(id));
    if !list.call.ok || (list.truncated && row.is_none()) {
        return None;
    }
    let Some(r) = row else { return Some(ReplyState::Gone) };
    let idle = defaults::list("auto_rotate.idle_states").contains(&r.get("state").and_then(Value::as_str).unwrap_or_default());
    let moved = r.get("updated_at").and_then(time_ms).is_some_and(|u| u > poked as f64);
    // Activity on the old thread does not acknowledge a Codex resume.
    let replaced = m.get("codex") != Some(&Value::Bool(true))
        || native::user_dir(home, base_env).is_some_and(|d| native::replaced(&d, id, m.get("sessionId").and_then(Value::as_str)));
    Some(if (!idle || moved) && replaced { ReplyState::Active } else { ReplyState::Idle })
}

fn worker_reply(home: &Path, id: &str, m: &Map<String, Value>, poked: u64) -> Option<ReplyState> {
    let session = m.get("resumeSessionId")?.as_str()?;
    if m.get("workerId")?.as_str()? != id || session == m.get("sessionId")?.as_str()? {
        return None;
    }
    let active = crate::agents::cmw::rotation_reply(home, id, m.get("cwd")?.as_str()?, session, poked)?;
    Some(if active { ReplyState::Active } else { ReplyState::Idle })
}

/// A chat update, a running turn or a reply in the confirmed replacement worker session
/// settles the prompt as resumed. Only observed inactivity past marker_max_age_ms fails it.
/// An unreadable state backs off. A chat that disappeared from a complete list closes
/// silently after the age limit. These observations never authorize another prompt.
fn replies(home: &Path, dir: &Path, now_ms: u64, base_env: &HashMap<String, String>) -> Vec<Done> {
    let mut out = vec![];
    for (id, _) in marker_files(dir) {
        let Some(m) = read_marker(dir, &id).filter(|m| reply_due(Some(m), now_ms)) else { continue };
        let poked = m.get("pokedAt").and_then(Value::as_u64).unwrap_or(0);
        let worker = m.contains_key("workerId");
        let at = if worker {
            if now_ms <= poked {
                continue; // do not inspect the screen in the tick that typed the continuation
            }
            let Some(at) = m.get("requestedAt").and_then(Value::as_f64) else { continue };
            at
        } else {
            now_ms as f64
        };
        let state = if worker { worker_reply(home, &id, &m, poked) } else { chat_reply(home, &id, &m, poked, base_env) };
        let age = now_ms.saturating_sub(poked);
        let aged = age > defaults::num("auto_rotate.marker_max_age_ms");
        let (key, mark) = match state {
            Some(ReplyState::Active) => ("resumed", "resumedAt"),
            Some(ReplyState::Idle) if aged => ("resume_failed", "gaveUpAt"),
            Some(ReplyState::Idle) if worker => ("", "workerIdleAt"),
            Some(ReplyState::Gone) if aged => ("", "goneAt"),
            None if age > defaults::num("auto_rotate.reply_unknown_after_ms") => (if worker { "resume_unknown" } else { "" }, "unknownAt"),
            None => ("", "listFailedAt"),
            _ => continue,
        };
        if note_job(dir, &id, &m, &[(mark, json!(now_ms))]).is_err() {
            continue; // not recorded: the next tick looks again
        }
        if key.is_empty() {
            continue;
        }
        // An older plugin can lack the new ledger label. Keep the stable event key in that case.
        let label = outcome(key);
        let d = Done { id, outcome: if label.is_empty() { key.to_owned() } else { label }, detail: String::new() };
        record(dir, &d, at, now_ms);
        if worker && key == "resume_failed" {
            worker_notice(home, &d, at);
        }
        out.push(d);
    }
    out
}

/// The full selector of a chat.
fn chat_target(id: &str) -> String {
    format!("{}{id}", defaults::raw("agent_tracker.chat_wake").str_field("chat_prefix"))
}

/// The harness environment of the ops: only the session's own id, the chat mark and the allow-listed process variables.
fn op_env(id: &str, base_env: &HashMap<String, String>) -> HashMap<String, String> {
    let cfg = defaults::raw("auto_rotate.env_forward");
    let mut env: HashMap<String, String> = HashMap::new();
    for k in cfg.get("keep").map(|v| v.strings()).unwrap_or_default() {
        if let Some(v) = base_env.get(k).filter(|v| !v.is_empty()) {
            env.insert(k.to_string(), v.clone());
        }
    }
    env.insert(cfg.str_field("session").to_string(), id.to_string());
    env.insert(cfg.str_field("structured").to_string(), cfg.str_field("structured_on").to_string());
    env
}

/// A send that timed out, was killed, exited 0 with output nothing could parse (Orca's native path) or overflowed the buffer: it may have
/// gone out, so it is kept as sent, never failed.
fn in_doubt(sent: &Full) -> bool {
    !sent.call.ok && (sent.call.timed_out || sent.signal.is_some() || sent.code == Some(0) || sent.overflow)
}

struct Stall {
    id: String,
    receipt: PathBuf,
    session: String,
    cwd: String,
    since: u64,
    workspace: bool,
}

// The job lock protects one receipt per interval, including repeated compactions in the same thread.
fn stalls(dir: &Path, now: u64) -> Vec<Stall> {
    files_with(dir, "auto_rotate.codex_stall_prefix")
        .into_iter()
        .filter_map(|(id, path)| {
            let rec = read_object(&path)?;
            let since = rec.get("since")?.as_u64()?;
            let session = rec.get("sessionId")?.as_str()?;
            let cwd = rec.get("cwd")?.as_str()?;
            if now.saturating_sub(since) < defaults::num("auto_rotate.codex_stall_ms") as u64 || !Path::new(cwd).is_absolute() {
                return None;
            }
            let receipt = dir.join(file_name("auto_rotate.codex_told_prefix", &id));
            let marker = dir.join(file_name("auto_rotate.marker_prefix", &id));
            if read_object(&receipt)
                .is_some_and(|r| r.get("sessionId").and_then(Value::as_str) == Some(session) && r.get("since").and_then(Value::as_u64) == Some(since))
                || read_object(&marker).is_some_and(|m| m.get("sessionId").and_then(Value::as_str) == Some(session) && m.contains_key("clearedAt"))
            {
                return None;
            }
            let workspace = rec.get("workspace").and_then(Value::as_bool).unwrap_or(false);
            Some(Stall { id, receipt, session: session.into(), cwd: cwd.into(), since, workspace })
        })
        .collect()
}

/// True when a request is not yet handled or a sent rotation is still unconfirmed (the scheduler starts the job only then).
pub fn has_pending(home: &Path) -> bool {
    let dir = dir_of(home);
    let handled = read_object(&dir.join(defaults::text("auto_rotate.handled_file"))).unwrap_or_default();
    let request = request_files(&dir).into_iter().any(|(id, path)| {
        let at = read_object(&path).and_then(|r| r.get("requestedAt").and_then(Value::as_f64)).filter(|v| v.is_finite());
        at.is_some_and(|a| handled.get(&id).and_then(Value::as_f64).is_none_or(|last| last < a))
    });
    let now_ms = crate::health::now_ms();
    request
        || !stalls(&dir, now_ms).is_empty()
        || (recheck::due(&dir, now_ms)
            && crate::agents::Env::current().is_some_and(|e| e.switch("auto_rotate.set_recheck") && e.switch("auto_rotate.set_enabled")))
        || marker_files(&dir).into_iter().any(|(id, _)| {
            let m = read_marker(&dir, &id);
            unconfirmed(m.as_ref()) || unresumed(m.as_ref(), now_ms) || reply_due(m.as_ref(), now_ms)
        })
        || crate::agents::Env::current().is_some_and(|e| recap::typed_due(&dir, &recap::Cfg::load(&e.settings), now_ms))
}

/// The state of a marker: sent, not consumed and not already reported unverified.
fn unconfirmed(m: Option<&Map<String, Value>>) -> bool {
    m.is_some_and(|m| {
        m.get("status").and_then(Value::as_str) == Some(status("sent").as_str())
            && defaults::list("auto_rotate.ended_marks").iter().all(|k| !m.contains_key(*k))
    })
}

#[allow(clippy::too_many_arguments)] // one request, its facts and the clock: splitting them would only rename the arguments
fn handle(
    home: &Path,
    dir: &Path,
    id: &str,
    req: &Map<String, Value>,
    at: f64,
    now_ms: u64,
    enabled: bool,
    max_per_hour: u64,
    base_env: &HashMap<String, String>,
    handled: &mut Map<String, Value>,
    handled_path: &Path,
    recap_cfg: &recap::Cfg,
) -> Done {
    let done = |key: &str, detail: String| Done { id: id.to_string(), outcome: outcome(key), detail };
    if !enabled {
        return done("off", String::new());
    }
    // the owner ends the context themselves: nothing is sent, whatever an older request says
    let Some(way) = method().filter(|m| !m.str_field("via").is_empty()) else { return done("clear_off", String::new()) };
    // Only the native method verifies Orca's current adopted thread before clearing.
    if req.get("codex") == Some(&Value::Bool(true)) && way.str_field("via") != defaults::text("auto_rotate.via_socket") {
        return done("clear_off", String::new());
    }
    // counted from when it was due: a request may wait for a running agent or for its next attempt
    let due = req.get("notBefore").and_then(Value::as_f64).filter(|v| v.is_finite()).map_or(at, |d| d.max(at));
    if (now_ms as f64) - due > defaults::num("auto_rotate.request_ttl_ms") as f64 {
        return done("expired", String::new());
    }
    // a later Stop that declined marked the request, or the session ran a turn since: it moved on, nothing is sent
    // (the next Stop that finds it large and quiet asks again)
    let slack = defaults::num("auto_rotate.cancel_slack_ms") as f64;
    if req.get("cancelledAt").and_then(Value::as_f64).is_some_and(|c| c.is_finite()) {
        return done("cancelled", defaults::text("auto_rotate.msg_cancelled_stop").to_string());
    }
    if transcript_changed(req, at, slack) {
        return done("cancelled", defaults::text("auto_rotate.msg_cancelled_transcript").to_string());
    }
    // the per-hour cap again, at send time (a failed attempt counts too): the Stop check's count may be stale by now
    if attempts_in_window(dir, id, now_ms) >= max_per_hour {
        return done("skipped_cap", String::new());
    }
    let handover = req.get("handover").and_then(Value::as_str).filter(|p| Path::new(p).is_absolute() && Path::new(p).is_file());
    let Some(handover) = handover else { return done("marker_failed", defaults::text("auto_rotate.msg_no_handover").to_string()) };
    let env = op_env(id, base_env);
    // the handover must be complete, a regular file and quiet before anything is asked of the chat (checked again right before the send)
    if let Some(why) = unsettled(handover, crate::health::now_ms()) {
        return done("unsettled", why);
    }
    if req.contains_key("workerId") {
        let Some(session) = terminal_handover(dir, id, req, handover, at) else {
            return done("cancelled", defaults::text("auto_rotate.terminal_refused").to_string());
        };
        let cwd = req.get("cwd").and_then(Value::as_str).unwrap_or_default();
        let path = dir.join(file_name("auto_rotate.marker_prefix", id));
        if read_object(&path).is_some_and(|m| unconfirmed(Some(&m)) || m.get("sessionId").and_then(Value::as_str) == Some(session)) {
            return done("in_flight", String::new());
        }
        let mut sent = false;
        let send = crate::agents::cmw::rotate_terminal(home, id, cwd, session, None, |_| {
            if unsettled(handover, crate::health::now_ms()).is_some()
                || req.get("transcript").and_then(Value::as_str).and_then(|p| ran_since(p, req.get("codex") == Some(&Value::Bool(true)), at + slack))
                    != Some(false)
                || read_object(&dir.join(file_name("auto_rotate.request_prefix", id))).as_ref() != Some(req)
            {
                return false;
            }
            let now = crate::health::now_ms();
            let marker = json!({"workerId":id, "sessionId":session, "cwd":cwd, "handoverPath":handover,
                "writtenAt":now, "sentAt":now, "status":status("sent"), "requestedAt":at});
            handled.insert(id.to_string(), json!(at));
            sent = write_file(handled_path, &Value::Object(handled.clone()).to_string()).is_ok() && write_file(&path, &marker.to_string()).is_ok();
            sent
        });
        return match send {
            Ok(()) => done("sent", String::new()),
            Err(why) if sent => done("in_doubt", why),
            Err(why) => done("busy", why),
        };
    }
    if way.str_field("via") == defaults::text("auto_rotate.terminal_method") {
        return done("clear_off", String::new());
    }
    // live re-check: the chat exists, is a chat and is idle right now (a turn since the request abandons it; the next Stop asks again)
    let list = op_full(defaults::text("auto_rotate.op_list"), &[], &env, None, Caller::Agent);
    if !list.call.ok {
        return done("list_failed", why(&list));
    }
    let Some(row) = list.rows.iter().find(|r| r.get("session_id").and_then(Value::as_str) == Some(id)) else {
        // a list the host cut short proves no absence: the next attempt looks again
        return if list.truncated { done("list_failed", defaults::text("auto_rotate.msg_list_truncated").to_string()) } else { done("gone", String::new()) };
    };
    if row.get("kind").and_then(Value::as_str) != Some(defaults::text("auto_rotate.chat_kind")) {
        return done("not_chat", String::new());
    }
    if row_proves_a_turn(way, req.get("codex") == Some(&Value::Bool(true))) && row.get("updated_at").and_then(time_ms).is_some_and(|u| u > at + slack) {
        return done("cancelled", defaults::text("auto_rotate.msg_cancelled_row").to_string());
    }
    let state = row.get("state").and_then(Value::as_str).unwrap_or_default();
    if !defaults::list("auto_rotate.idle_states").contains(&state) {
        return done("busy", state.to_string());
    }
    // an earlier marker of this chat still `pending` (written, send not finished: a run killed between the two) or `sent` (the send went
    // out, nothing confirmed yet): never a second clear. A `failed` marker (a failed send or a failed handled write) does not count
    let marker_path = dir.join(file_name("auto_rotate.marker_prefix", id));
    let earlier = read_object(&marker_path);
    let (status_pending, status_sent) = (status("pending"), status("sent"));
    if earlier.as_ref().is_some_and(|m| {
        let status = m.get("status").and_then(Value::as_str);
        (status == Some(status_pending.as_str()) || status == Some(status_sent.as_str()))
            && defaults::list("auto_rotate.ended_marks").iter().all(|k| !m.contains_key(*k))
            && m.get("writtenAt").and_then(Value::as_f64).is_some_and(|w| w >= at)
    }) {
        return done("in_flight", String::new());
    }
    // the handover once more, as late as the send allows: a file still being written, cut short or replaced since is never what the new context gets
    if let Some(why) = unsettled(handover, crate::health::now_ms()) {
        return done("unsettled", why);
    }
    // the marker first: handover-resume reads it when the SessionStart(clear) of this very send arrives
    let mut marker = json!({"chatId": id, "handoverPath": handover, "writtenAt": now_ms, "status": status("pending"),
        "sessionId": req.get("sessionId").cloned().unwrap_or(Value::Null), "role": req.get("role").cloned().unwrap_or(Value::Null), "cwd": req.get("cwd").cloned().unwrap_or(Value::Null),
        "running": req.get("running").cloned().unwrap_or(Value::Null)});
    if req.get("codex") == Some(&Value::Bool(true)) {
        set(&mut marker, "codex", json!(true));
    }
    // the last answers, read now from the recorded transcript; a failure only leaves them out
    recap::attach(dir, id, req, &mut marker, recap_cfg, now_ms);
    if write_file(&marker_path, &marker.to_string()).is_err() {
        return done("marker_failed", defaults::text("auto_rotate.msg_marker_unwritten").to_string());
    }
    let _ = home; // the home only locates the directory; the marker path above is already under it
    // the request is recorded as handled BEFORE the send (atomic write): a run killed anywhere after this point never sends it again
    handled.insert(id.to_string(), json!(at));
    if write_file(handled_path, &Value::Object(handled.clone()).to_string()).is_err() {
        // nothing is sent: the marker must not stay `pending` (it would read as an in-flight send and block this chat)
        set(&mut marker, "status", json!(status("failed")));
        crate::discard::harmless(write_file(&marker_path, &marker.to_string())); // keep: an unwritten marker ages out
        return done("marker_failed", defaults::text("auto_rotate.msg_handled_unwritten").to_string());
    }
    // the transcript again, just before the send: a turn that began since the first check abandons the request (nothing is sent)
    if transcript_changed(req, at, slack) {
        set(&mut marker, "status", json!(status("failed")));
        crate::discard::harmless(write_file(&marker_path, &marker.to_string())); // keep: an unwritten marker ages out
        return done("cancelled", defaults::text("auto_rotate.msg_cancelled_before_send").to_string());
    }
    let op = native::operation_id(crate::health::now_ms()).unwrap_or_default();
    set(&mut marker, "operationId", json!(op));
    let reply = if op.is_empty() {
        native::Reply::Failed(defaults::text("auto_rotate.msg_native_shape").to_string())
    } else {
        end_context(way, home, id, req, handover, &op, &env)
    };
    match reply {
        native::Reply::Cleared | native::Reply::Doubt(_) => {
            let at = crate::health::now_ms();
            set(&mut marker, "status", json!(status("sent")));
            set(&mut marker, "sentAt", json!(at));
            let doubt = if let native::Reply::Doubt(w) = reply { Some(w) } else { None };
            if doubt.is_none() {
                set(&mut marker, "clearedAt", json!(at));
            }
            crate::discard::harmless(write_file(&marker_path, &marker.to_string())); // keep: a marker still `pending` ages out and the owner's own note stands
            doubt.map_or_else(|| done("sent", String::new()), |w| done("in_doubt", w))
        }
        native::Reply::Failed(w) => {
            set(&mut marker, "status", json!(status("failed")));
            crate::discard::harmless(write_file(&marker_path, &marker.to_string())); // keep: a failed marker is ignored by handover-resume; an unwritten one ages out
            done("send_failed", w.chars().take(defaults::num("auto_rotate.detail_cap") as usize).collect())
        }
        // the order is over: `gaveUpAt` stops the idle recheck from writing the same request again, and no prompt follows a failed marker
        native::Reply::Ended(w) => {
            set(&mut marker, "status", json!(status("failed")));
            set(&mut marker, "gaveUpAt", json!(now_ms));
            crate::discard::harmless(write_file(&marker_path, &marker.to_string())); // keep: unwritten, a recheck asks again and ends the same way
            done("cancelled", w)
        }
    }
}

/// Match the Stop request to the session-owned file recorded by handovers done.
fn terminal_handover<'a>(dir: &Path, id: &str, req: &'a Map<String, Value>, path: &str, at: f64) -> Option<&'a str> {
    let sid = req.get("sessionId")?.as_str()?;
    if !crate::meshw::cm::valid_id(id)
        || req.get("workerId")?.as_str()? != id
        || !req.get("chatId")?.is_null()
        || !req.get("workStopped")?.as_bool()?
        || !req.get("running")?.as_array()?.is_empty()
        || !Regex::new(defaults::shipped("cm_proof.uuid_re").as_str()?).ok()?.is_match(sid)
    {
        return None;
    }
    let saved = read_object(&dir.join(file_name("auto_rotate.done_prefix", sid)))?;
    let cwd = req.get("cwd")?.as_str()?;
    let real = Path::new(path).canonicalize().ok()?;
    (saved.get("sessionId")?.as_str()? == sid
        && saved.get("cwd")?.as_str()? == cwd
        && saved.get("handover")?.as_str()? == path
        && saved.get("doneAt")?.as_f64()? <= at
        && saved.get("mtimeMs")?.as_f64()?.floor() == mtime_ms(path)?
        && real == Path::new(path)
        && real.starts_with(cwd))
    .then_some(sid)
}

fn worker_notice(home: &Path, failure: &Done, requested_at: f64) {
    if let Some(rec) = crate::meshw::cm::read(home, &failure.id) {
        let template = if failure.outcome == outcome("resume_failed") && defaults::has("auto_rotate.terminal_resume_notice") {
            "auto_rotate.terminal_resume_notice"
        } else {
            "auto_rotate.terminal_notice"
        };
        let body = defaults::render(template, &[("id", &failure.id), ("outcome", &failure.outcome)]);
        crate::agents::cmw::notify_parent(home, &rec, &body, requested_at as i64);
    }
}

/// A terminal marker stays pending until the same process shows a new Claude session at a blank prompt.
/// Mark an attempted continuation before sending so a restart never replays terminal input.
fn resume_terminals(home: &Path, dir: &Path, now: u64, timeout: u64) -> Vec<Done> {
    let mut out = vec![];
    for (id, path) in marker_files(dir) {
        let Some(mut m) = read_object(&path).filter(|m| m.contains_key("workerId") && unconfirmed(Some(m))) else { continue };
        let Some(at) = m.get("requestedAt").and_then(Value::as_f64) else { continue };
        let sent = m.get("sentAt").and_then(Value::as_u64).unwrap_or_default();
        let mut key = "unverified";
        let mut detail = String::new();
        if now.saturating_sub(sent) < timeout {
            let Some(req) = read_object(&dir.join(file_name("auto_rotate.request_prefix", &id))) else { continue };
            let file = m.get("handoverPath").and_then(Value::as_str).unwrap_or_default().to_owned();
            let Some(old) = terminal_handover(dir, &id, &req, &file, at) else { continue };
            if m.get("sessionId").and_then(Value::as_str) != Some(old)
                || m.get("workerId").and_then(Value::as_str) != Some(&id)
                || req.get("requestedAt").and_then(Value::as_f64) != Some(at)
                || req.contains_key("cancelledAt")
                || unsettled(&file, now).is_some()
            {
                continue;
            }
            let cwd = req.get("cwd").and_then(Value::as_str).unwrap_or_default();
            let mut attempted = false;
            let result = crate::agents::cmw::rotate_terminal(home, &id, cwd, old, Some(&file), |current| {
                // The callback runs only after proving a new session on this exact process.
                let poked = crate::health::now_ms();
                m.insert("clearedAt".into(), json!(poked));
                m.insert("pokedAt".into(), json!(poked));
                m.insert("resumeSessionId".into(), json!(current));
                attempted = write_file(&path, &Value::Object(m.clone()).to_string()).is_ok();
                attempted
            });
            if !attempted {
                continue;
            }
            let verified = Done { id: id.clone(), outcome: outcome("verified"), detail: String::new() };
            record(dir, &verified, at, now);
            out.push(verified);
            if let Err(why) = result {
                key = "resume_failed";
                detail = why;
                m.insert("gaveUpAt".into(), json!(now));
                if write_file(&path, &Value::Object(m).to_string()).is_err() {
                    continue; // the durable prompt intent still prevents any replay
                }
            } else {
                key = "resume_sent";
            }
        } else {
            m.insert("unverifiedAt".into(), json!(now));
            if write_file(&path, &Value::Object(m).to_string()).is_err() {
                continue;
            }
        }
        let done = Done { id, outcome: outcome(key), detail };
        record(dir, &done, at, now);
        if key == "unverified" || key == "resume_failed" {
            worker_notice(home, &done, at);
        }
        out.push(done);
    }
    out
}

/// End the context of chat `id` the configured way: Orca's own clear over its local socket, or a harness op (the CLI's own verb, once it
/// has one). Never text typed into the chat.
fn end_context(way: &defaults::V, home: &Path, id: &str, req: &Map<String, Value>, handover: &str, op: &str, env: &HashMap<String, String>) -> native::Reply {
    if way.str_field("via") == defaults::text("auto_rotate.via_socket") {
        let Some(dir) = native::user_dir(home, env) else { return native::Reply::Failed(defaults::text("auto_rotate.msg_native_shape").to_string()) };
        let session = req.get("sessionId").and_then(Value::as_str).unwrap_or_default();
        return native::clear(&dir, id, session, mtime_ms(handover), op);
    }
    let sent = op_full(
        way.str_field("op"),
        &[(defaults::text("auto_rotate.op_id_arg"), chat_target(id).as_str())],
        env,
        None,
        Caller::Automatic(way.str_field("kind").to_string()),
    );
    if sent.call.ok {
        native::Reply::Cleared
    } else if in_doubt(&sent) {
        native::Reply::Doubt(why(&sent))
    } else {
        native::Reply::Failed(why(&sent))
    }
}

/// How many ledger lines of this chat in the cap window carry an outcome of `auto_rotate.cap_outcomes` (the tail of the ledger only).
fn attempts_in_window(dir: &Path, id: &str, now_ms: u64) -> u64 {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(dir.join(defaults::text("auto_rotate.ledger_file"))) else { return 0 };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let tail = defaults::num("auto_rotate.ledger_tail_bytes");
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(len.saturating_sub(tail))).and_then(|_| f.read_to_end(&mut buf)).is_err() {
        return 0;
    }
    let counted: Vec<String> = defaults::list("auto_rotate.cap_outcomes").iter().map(|k| outcome(k)).collect();
    let window = defaults::num("auto_rotate.cap_window_ms");
    String::from_utf8_lossy(&buf)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v.get("chatId").and_then(Value::as_str) == Some(id))
        .filter(|v| v.get("outcome").and_then(Value::as_str).is_some_and(|o| counted.iter().any(|c| c == o)))
        .filter(|v| v.get("ts").and_then(Value::as_u64).is_some_and(|ts| now_ms.saturating_sub(ts) < window))
        .count() as u64
}

// Codex may append a helper start or edit inside the ordinary timestamp slack.
fn transcript_changed(req: &Map<String, Value>, at: f64, slack: f64) -> bool {
    let Some(path) = req.get("transcript").and_then(Value::as_str) else { return true };
    let changed = |path: &str, size: Option<u64>| size.is_none_or(|n| std::fs::metadata(path).map_or(true, |m| m.len() != n));
    let codex = req.get("codex") == Some(&Value::Bool(true));
    if codex {
        if req
            .get("helperFiles")
            .and_then(Value::as_array)
            .is_none_or(|files| files.iter().any(|f| f["path"].as_str().is_none_or(|p| changed(p, f["size"].as_u64()))))
        {
            return true;
        }
        let size = req.get("rolloutBytes").and_then(Value::as_u64);
        if changed(path, size) {
            return !size
                .zip(req.get("rolloutTurn").and_then(Value::as_str))
                .is_some_and(|(size, turn)| mtime_ms(path).is_some_and(|mtime| mtime <= at + slack) && only_closing_event(path, size, turn));
        }
    }
    ran_since(path, codex, at + slack) != Some(false)
}

fn only_closing_event(path: &str, offset: u64, turn: &str) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let close = defaults::raw("auto_rotate.codex_turn_close");
    let limit = defaults::num("auto_rotate.turn_tail_bytes");
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() || offset == 0 || meta.len().saturating_sub(offset) >= limit {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    if file.seek(SeekFrom::Start(offset - 1)).is_err() {
        return false;
    }
    let mut suffix = Vec::new();
    if file.take(limit + 1).read_to_end(&mut suffix).is_err() || suffix.len() as u64 > limit {
        return false;
    }
    let Some(line) = suffix.strip_prefix(b"\n").and_then(|v| v.strip_suffix(b"\n")) else { return false };
    if line.contains(&b'\n') {
        return false;
    }
    let Ok(row) = serde_json::from_slice::<Value>(line) else { return false };
    let fields = defaults::raw("agent_nudge.codex_turn");
    let rollout = defaults::raw("agent_nudge.rollout");
    let payload = &row[fields.str_field("payload")];
    row[fields.str_field("type_key")].as_str() == Some(rollout.str_field("event"))
        && payload[fields.str_field("ptype")].as_str() == Some(close.str_field("complete"))
        && payload[close.str_field("id")].as_str() == Some(turn)
}

/// Whether the session of the transcript at `path` ran a turn after `limit` (ms since the epoch); `None` when the file cannot be dated.
/// A Claude transcript also grows while only the session's agents work (that adds no line of `auto_rotate.turn_types`), so its modification
/// time alone proves nothing: a line of those types, not of a side chain, with a later time does, and so does a later
/// `auto_rotate.turn_queue` line (a prompt taken from the queue, whose own line can follow much later). A last line still being written
/// counts as a turn. The last `auto_rotate.turn_tail_bytes` are
/// read; when they hold no such line, no turn is proven only if they also reach the start of the file or hold a line timed at or before
/// `limit`. Anything less is taken as a turn. Codex keeps the modification time.
fn ran_since(path: &str, codex: bool, limit: f64) -> Option<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let meta = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?; // before the open: a pipe would block it
    if mtime_ms(path)? <= limit {
        return Some(false);
    }
    if codex {
        return Some(true);
    }
    let start = meta.len().saturating_sub(defaults::num("auto_rotate.turn_tail_bytes"));
    let mut bytes = vec![];
    let Ok(mut f) = std::fs::File::open(path) else { return Some(true) };
    if f.seek(SeekFrom::Start(start)).and_then(|_| f.read_to_end(&mut bytes)).is_err() {
        return Some(true);
    }
    let fields = defaults::raw("auto_rotate.turn_fields");
    let (kind, time, side) = (fields.str_field("kind"), fields.str_field("time"), fields.str_field("side"));
    let types = defaults::list("auto_rotate.turn_types");
    let queue = defaults::raw("auto_rotate.turn_queue");
    let (queued, field, taken) = (queue.str_field("kind"), queue.str_field("field"), queue.str_field("value"));
    let text = String::from_utf8_lossy(&bytes);
    // a line still being written may be the start of a turn
    if !text.ends_with('\n') && text.lines().next_back().is_some_and(|l| serde_json::from_str::<Value>(l).is_err()) {
        return Some(true);
    }
    let mut older = start == 0;
    // a tail that begins inside a line loses that line
    for line in text.lines().skip(usize::from(start > 0)).filter(|l| l.contains(time)) {
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        let Some(at) = row.get(time).and_then(time_ms) else { continue };
        if at <= limit {
            older = true;
            continue;
        }
        let Some(k) = row.get(kind).and_then(Value::as_str) else { continue };
        let turn = types.contains(&k) || (k == queued && row.get(field).and_then(Value::as_str) == Some(taken));
        if turn && row.get(side) != Some(&Value::Bool(true)) {
            return Some(true);
        }
    }
    Some(!older)
}

/// Whether a chat row updated after a request proves a turn of the session that asked. It does not for a Claude chat cleared by the host's
/// own clear: the transcript shows its turns, the clear itself refuses another session, and the row also changes without a turn.
fn row_proves_a_turn(way: &defaults::V, codex: bool) -> bool {
    codex || way.str_field("via") != defaults::text("auto_rotate.via_socket")
}

/// The modification time of a file in ms since the epoch.
fn mtime_ms(path: &str) -> Option<f64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as f64)
}

/// A harness timestamp (ms since the epoch as a number or numeric text, or ISO 8601 text) in ms.
fn time_ms(v: &Value) -> Option<f64> {
    let ms = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok().or_else(|| ah_core::isotime::iso_ms(s.trim()))?,
        _ => return None,
    };
    ms.is_finite().then_some(ms)
}

/// Mark every sent rotation that neither Orca's record nor a SessionStart confirmed within `verify_ms` as unverified (once).
fn verify(home: &Path, dir: &Path, now_ms: u64, verify_ms: u64, base_env: &HashMap<String, String>) -> Vec<(String, Done)> {
    let mut out = vec![];
    for (id, path) in marker_files(dir) {
        let Some(mut m) = read_object(&path) else { continue };
        if m.contains_key("workerId") || !unconfirmed(Some(&m)) {
            continue;
        }
        let sent = m.get("sentAt").and_then(Value::as_u64).unwrap_or(0);
        // Orca's own record settles a clear whose answer was lost
        let op = m.get("operationId").and_then(Value::as_str).unwrap_or_default();
        if native::user_dir(home, base_env).is_some_and(|d| native::confirmed(&d, &id, op)) {
            m.insert("clearedAt".into(), json!(now_ms));
            if write_file(&path, &Value::Object(m).to_string()).is_ok() {
                record(dir, &Done { id, outcome: outcome("verified"), detail: String::new() }, sent as f64, now_ms);
            }
            continue;
        }
        if now_ms.saturating_sub(sent) < verify_ms {
            continue;
        }
        m.insert("unverifiedAt".into(), json!(now_ms));
        crate::discard::harmless(write_file(&path, &Value::Object(m).to_string())); // keep: an unwritten mark only repeats the report next tick
        let d = Done { id: id.clone(), outcome: outcome("unverified"), detail: defaults::render("auto_rotate.msg_unverified", &[("ms", &verify_ms)]) };
        record(dir, &d, sent as f64, now_ms);
        // the engine log is the `ah.unable` of this feature: a send that no clear followed
        crate::health::log_event(defaults::text("auto_rotate.log_kind"), defaults::text("auto_rotate.unable_site"), &line(&d));
        out.push((id, d));
    }
    out
}

/// One ledger line, one metric, one event-log line.
fn record(dir: &Path, d: &Done, requested_at: f64, now_ms: u64) {
    let detail: String = d.detail.chars().take(defaults::num("auto_rotate.detail_cap") as usize).collect();
    let row = json!({"ts": now_ms, "outcome": d.outcome, "chatId": d.id, "requestedAt": requested_at, "detail": detail});
    append_line(&dir.join(defaults::text("auto_rotate.ledger_file")), &row.to_string());
    crate::metrics::bump(defaults::text("auto_rotate.metric"), &[("outcome", d.outcome.as_str())]);
    crate::health::log_event(defaults::text("auto_rotate.log_kind"), &d.outcome, &line(d));
    act_log(d, now_ms);
}

/// The acting-feature log (`actions.features.auto_rotate`): a send, a failed send and, as its mistake signal, an unconfirmed send.
fn act_log(d: &Done, now_ms: u64) {
    let Some(state) = crate::bootstrap::state_dir() else { return };
    let feature = defaults::text("auto_rotate.act_feature");
    let target = crate::actlog::token(&d.id);
    if d.outcome == outcome("unverified") {
        crate::actlog::mistake(
            &state,
            feature,
            defaults::text("auto_rotate.act_action"),
            &target,
            defaults::text("auto_rotate.act_mistake"),
            &d.detail,
            now_ms,
        );
        return;
    }
    let (result, reason) = if d.outcome == outcome("sent") {
        (defaults::text("auto_rotate.act_ok"), String::new())
    } else if d.outcome == outcome("in_doubt") {
        (defaults::text("auto_rotate.act_in_doubt"), d.detail.clone())
    } else if d.outcome == outcome("send_failed") {
        (defaults::text("auto_rotate.act_failed"), d.detail.clone())
    } else {
        return; // the other outcomes sent nothing: the ledger and the metric hold them
    };
    let action = crate::actlog::Action {
        feature,
        action: defaults::text("auto_rotate.act_action"),
        target: &target,
        inputs: json!({}),
        outcome: result,
        reason: &reason,
        latency_ms: 0,
    };
    crate::actlog::record(&state, &action, now_ms);
}

fn line(d: &Done) -> String {
    defaults::render("auto_rotate.msg_action", &[("id", &d.id), ("outcome", &d.outcome), ("detail", &d.detail)])
}

/// The text a failed call reports: the CLI's own stderr, else its stdout, else the seam's reason.
fn why(f: &Full) -> String {
    let e = f.stderr.trim();
    let e = if e.is_empty() { f.call.raw.trim() } else { e };
    let e = if e.is_empty() { f.call.error.as_str() } else { e };
    e.chars().take(defaults::num("auto_rotate.detail_cap") as usize).collect()
}

/// `(chat id, path)` of every request file, sorted by id; a name whose id does not match `auto_rotate.id_re` is left out.
fn request_files(dir: &Path) -> Vec<(String, PathBuf)> {
    files_with(dir, "auto_rotate.request_prefix")
}

fn marker_files(dir: &Path) -> Vec<(String, PathBuf)> {
    files_with(dir, "auto_rotate.marker_prefix")
}

fn files_with(dir: &Path, prefix_key: &str) -> Vec<(String, PathBuf)> {
    let (prefix, ext) = (defaults::text(prefix_key), defaults::text("auto_rotate.file_ext"));
    let Ok(re) = Regex::new(defaults::text("auto_rotate.id_re")) else { return vec![] };
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_prefix(prefix)?.strip_suffix(ext)?.to_string();
            (re.is_match(&id) && e.path().is_file()).then(|| (id, e.path()))
        })
        .collect();
    v.sort();
    v
}

fn lock_params() -> Params {
    Params {
        stale_ms: defaults::num("auto_rotate.lock_stale_ms"),
        wait_ms: defaults::num("auto_rotate.lock_wait_ms"),
        step_ms: defaults::num("auto_rotate.lock_step_ms"),
        reclaim_stale_ms: defaults::num("auto_rotate.lock_reclaim_stale_ms"),
        release_tries: defaults::num("auto_rotate.lock_release_tries"),
        release_step_ms: defaults::num("auto_rotate.lock_release_step_ms"),
        boot_slop_s: defaults::num("auto_rotate.lock_boot_slop_s"),
        steal_dead: false,
    }
}

/// A JSON object file no larger than `auto_rotate.read_max_bytes`, or `None`.
fn read_object(path: &Path) -> Option<Map<String, Value>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > defaults::num("auto_rotate.read_max_bytes") {
        return None;
    }
    match serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::atomic::write(path, text)
}

fn append_line(path: &Path, text: &str) {
    use std::io::Write;
    let opened = std::fs::OpenOptions::new().create(true).append(true).open(path);
    if let Ok(mut f) = opened {
        crate::discard::harmless(writeln!(f, "{text}")); // keep: an unwritten ledger line only loosens the per-hour count by one
    }
}

/// Set one field of the rotation marker (a JSON object).
fn set(marker: &mut Value, key: &str, value: Value) {
    if let Some(fields) = marker.as_object_mut() {
        fields.insert(key.to_string(), value);
    }
}

/// Why the newest session at its point was not cleared (`doctor`): `(outcome, ts ms)`.
pub fn last_declined(home: &Path) -> Option<(String, u64)> {
    let v = read_object(&dir_of(home).join(defaults::text("auto_rotate.declined_file")))?;
    Some((v.get("outcome")?.as_str()?.to_string(), v.get("ts")?.as_u64()?))
}

/// How many auto-compacts ran in the last `auto_rotate.compacts_window_ms` (`doctor`): each one is a defect.
pub fn recent_compacts(home: &Path, now_ms: u64) -> usize {
    let text = std::fs::read_to_string(dir_of(home).join(defaults::text("auto_rotate.compacts_file"))).unwrap_or_default();
    let window = defaults::num("auto_rotate.compacts_window_ms");
    text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()?.get("ts")?.as_u64()).filter(|ts| now_ms.saturating_sub(*ts) < window).count()
}

/// The newest ledger line (`doctor`): `(outcome, chat id, ts ms)`.
pub fn last_rotation(home: &Path) -> Option<(String, String, u64)> {
    let path = dir_of(home).join(defaults::text("auto_rotate.ledger_file"));
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(text.lines().rev().find(|l| !l.trim().is_empty())?).ok()?;
    let field = |k: &str| v.get(k);
    Some((field("outcome")?.as_str()?.to_string(), field("chatId")?.as_str()?.to_string(), field("ts")?.as_u64()?))
}

pub mod force_stop;
mod native;
pub mod recap;
mod recheck;
#[cfg(test)]
mod tests;
