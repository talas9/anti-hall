//! Dashboard action verbs that change or read one node, each one audited: `proc` (the engine family's processes, by pid) and the
//! audit shared with `agents send` ([`finish`]); the process records and the audit live in `obs::actproc` (store layer).
//!
//! A process is acted on only when its pid has a record under `<state>/procs/` (a process of the engine family registered itself
//! with [`register`], the wake watchers among them), the pid still has the start stamp and executable the record names (the pid may
//! have been reused), and it is not a Claude or Codex session. Only SIGTERM is sent, never SIGKILL, and nothing is found by name.
//! `stop` and `restart` need `--confirmed`. Every run, a refused one too, leaves a line in the action log and an `act` telemetry event.
use crate::clidata::Parsed;
pub use crate::obs::actproc::{Done, register, register_pid};
use crate::obs::actproc::{finish, records, running, write_record};
use crate::{defaults, procid};
use serde_json::{Value, json};
use std::os::unix::process::CommandExt;
use std::time::Instant;

fn refuse(why: String) -> Done {
    Err((true, why))
}

fn view(rec: &Value) -> Value {
    json!({"name": rec["name"], "kind": rec["kind"], "pid": rec["pid"], "running": running(rec), "restartable": rec["argv"].as_array().is_some_and(|a| !a.is_empty()), "since_ms": rec["ts"]})
}

/// SIGTERM the recorded process and wait for it to go. `Ok(true)` once gone, `Ok(false)` when it was not running as recorded.
fn stop_recorded(rec: &Value) -> Result<bool, String> {
    let (pid, name) = (rec["pid"].as_u64().unwrap_or(0) as u32, rec["name"].as_str().unwrap_or(""));
    if pid == std::process::id() {
        return Err(defaults::text("act.msg_self").to_string());
    }
    if !running(rec) || !procid::signal_verified(pid, libc::SIGTERM, || running(rec)) {
        return Ok(false);
    }
    let (wait, poll) = (defaults::millis("act.stop_wait_ms"), defaults::millis("act.stop_poll_ms"));
    let t = Instant::now();
    while running(rec) {
        if t.elapsed() >= wait {
            return Err(defaults::render("act.msg_still_running", &[("name", &name), ("pid", &pid), ("ms", &wait.as_millis())]));
        }
        std::thread::sleep(poll.min(wait.saturating_sub(t.elapsed()).max(defaults::millis("act.stop_poll_floor_ms"))));
    }
    Ok(true)
}

fn restart(rec: &Value) -> Result<Value, String> {
    let name = rec["name"].as_str().unwrap_or("");
    let argv: Vec<String> = rec["argv"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
    let Some((exe, args)) = argv.split_first() else { return Err(defaults::render("act.msg_no_restart", &[("name", &name)])) };
    let stopped = stop_recorded(rec)?;
    let child = std::process::Command::new(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    write_record(name, rec["kind"].as_str().unwrap_or(""), child.id(), &argv);
    Ok(json!({"name": name, "stopped": stopped, "pid": child.id()}))
}

fn execute(action: &str, pid: Option<u32>, confirmed: bool) -> Done {
    if action == "list" {
        return Ok(json!({"processes": records().iter().map(view).collect::<Vec<_>>()}));
    }
    if !defaults::list("act.proc_actions").contains(&action) {
        return refuse(defaults::render("act.msg_unknown", &[("what", &action)]));
    }
    let Some(pid) = pid else { return refuse(defaults::text("act.msg_bad_pid").to_string()) };
    if action != "status" && !confirmed {
        return refuse(defaults::render("act.msg_confirm", &[("what", &format!("proc {action}"))]));
    }
    if crate::agents::session_pids().contains(&pid) {
        return refuse(defaults::render("act.msg_session", &[("pid", &pid)]));
    }
    let Some(rec) = records().into_iter().find(|r| r["pid"].as_u64() == Some(u64::from(pid))) else {
        return refuse(defaults::render("act.msg_not_family", &[("pid", &pid)]));
    };
    match action {
        "status" => Ok(view(&rec)),
        "stop" => match stop_recorded(&rec) {
            Ok(true) => Ok(json!({"name": rec["name"], "pid": pid, "stopped": true})),
            Ok(false) => refuse(defaults::render("act.msg_gone", &[("name", &rec["name"].as_str().unwrap_or("")), ("pid", &pid)])),
            Err(e) => Err((false, e)),
        },
        _ => restart(&rec).map_err(|e| (false, e)),
    }
}

/// `ah-engine proc <list|status|stop|restart> [<pid>] [--confirmed] [--json]`.
pub fn run_proc(p: &Parsed) -> i32 {
    let action = p.rest.first().map(String::as_str).unwrap_or("");
    if action.is_empty() {
        println!("{}", defaults::text("act.msg_proc_usage"));
        return 64;
    }
    let pid = p.rest.get(1).and_then(|a| a.parse::<u32>().ok());
    let confirmed = p.rest.iter().any(|a| a == defaults::text("act.flag_confirmed"));
    let done = execute(action, pid, confirmed);
    finish(p, "proc", action, &pid.map(|p| p.to_string()).unwrap_or_default(), confirmed, done)
}
