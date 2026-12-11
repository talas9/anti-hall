//! `engine-update ...` (issue #140): hand the arguments to the thin client's updater (`ah-hook update ...`).
//!
//! The engine does no network access and carries no update logic: the thin client (`bin/ah-hook`, crate `ah-launcher`) downloads,
//! verifies, swaps and restarts, and works when this binary is broken. This command exists so the scheduler job and a user can say
//! `ah-engine engine-update --channel dev`. The client's file name, the verb and the texts are in `engine/defaults`.
use crate::clidata::Parsed;
use crate::defaults;
use crate::paths;
use std::process::Command;

/// `engine-update <args>`: run the thin client's updater with the arguments exactly as typed and return its exit code. On the
/// scheduled run (`--auto`) the client plugin check (#1289) runs FIRST (T-360): the updater caps the engine it installs at the
/// version the installed plugin pins, so a plugin brought up to date first lets the same run install the matching engine, and an
/// engine is never installed ahead of the plugin whose settings it needs. A usage error of the updater (`--auto --force`, an unknown
/// flag: exit 2) is logged as a refused engine step.
pub fn run(p: &Parsed) -> i32 {
    let log = |code: &str, line: &str| crate::health::log_event(defaults::text("engine_update.log_kind"), code, line);
    sequence(&p.raw, &super::update::client_auto_update, &|| updater(&p.raw), &log)
}

/// The order of one call: the client plugin check (scheduled runs only), then the engine step; the exit code is the engine step's.
fn sequence(args: &[String], step: &dyn Fn(&[String]) -> super::update::ClientStep, engine: &dyn Fn() -> i32, log: &dyn Fn(&str, &str)) -> i32 {
    client_first(args, step, log);
    after_updater(engine(), args, log)
}

/// The engine step: the thin client's updater with the arguments as typed; its exit code.
fn updater(raw: &[String]) -> i32 {
    let client = paths::dir().join(defaults::text("rollback.bin_dir")).join(defaults::text("rollback.client"));
    let shown = client.to_string_lossy().into_owned();
    if !client.is_file() {
        super::warn(&defaults::render("engine_update.msg_no_client", &[("path", &shown)]));
        return 1;
    }
    let env = crate::envsnap::env_snapshot();
    let mut cmd = Command::new(&client);
    if let Some(root) = crate::envsnap::plugin_root(&env) {
        cmd.arg("--plugin-root").arg(root);
    }
    match cmd.arg(defaults::text("launcher.cli_update_verb")).args(raw).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            super::warn(&defaults::render("engine_update.msg_spawn_failed", &[("path", &shown), ("why", &e.to_string())]));
            1
        }
    }
}

fn scheduled(args: &[String]) -> bool {
    args.iter().any(|a| a == defaults::text("engine_update.auto_flag"))
}

/// Whether a scheduled run's updater exit `code` is a usage error (a refused call).
fn refused(code: i32) -> bool {
    u64::try_from(code).is_ok_and(|c| c == defaults::num("engine_update.usage_exit"))
}

/// The client plugin check of a scheduled run, before the engine step. `log` writes one event-log line (its code, its text).
fn client_first(args: &[String], step: &dyn Fn(&[String]) -> super::update::ClientStep, log: &dyn Fn(&str, &str)) {
    if !scheduled(args) {
        return;
    }
    if let super::update::ClientStep::Done(line, ok) = step(args) {
        let code = defaults::text(if ok { "engine_update.log_code_client" } else { "engine_update.log_code_failed" });
        // running sessions see it where the engine reports its own lags: the event log (and the next session start's version alert)
        log(code, &line);
        super::out(&format!("{line}\n")).ok();
    }
}

/// After the updater returned `code`: a scheduled run whose engine step the updater refused (a usage error) is logged as skipped.
/// The exit code is always the updater's.
fn after_updater(code: i32, args: &[String], log: &dyn Fn(&str, &str)) -> i32 {
    if scheduled(args) && refused(code) {
        let line = defaults::render("engine_update.msg_client_skipped", &[("code", &code.to_string())]);
        log(defaults::text("engine_update.log_code_skipped"), &line);
    }
    code
}

#[cfg(test)]
mod tests {
    use super::super::update::ClientStep;
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// T-360: on a scheduled run the client plugin check runs BEFORE the engine step (the updater), whatever the updater then
    /// does, and the exit code is the updater's; a manual run never reaches it.
    #[test]
    fn the_client_step_runs_before_the_engine_step_on_a_scheduled_run() {
        crate::defaults::init().unwrap();
        let order = std::cell::RefCell::new(Vec::<&str>::new());
        let step = |_: &[String]| {
            order.borrow_mut().push("client");
            ClientStep::NotDue
        };
        let quiet = |_: &str, _: &str| {};
        let code = std::cell::Cell::new(1);
        let engine = || {
            order.borrow_mut().push("engine");
            code.get()
        };
        assert_eq!(sequence(&args(&["--auto"]), &step, &engine, &quiet), 1, "the exit code is the updater's");
        assert_eq!(order.borrow().as_slice(), ["client", "engine"]);
        order.borrow_mut().clear();
        code.set(0);
        assert_eq!(sequence(&args(&["--channel", "stable"]), &step, &engine, &quiet), 0);
        assert_eq!(order.borrow().as_slice(), ["engine"], "a manual run does not reach the client step");
    }

    /// A scheduled run the updater refused (usage error) logs the refused-engine-step line; other exits and manual runs log nothing.
    #[test]
    fn a_refused_scheduled_run_logs_the_skipped_line() {
        crate::defaults::init().unwrap();
        let lines = std::cell::RefCell::new(Vec::<(String, String)>::new());
        let log = |code: &str, line: &str| lines.borrow_mut().push((code.to_string(), line.to_string()));
        let usage = defaults::num("engine_update.usage_exit") as i32;
        assert!(refused(usage) && !refused(0) && !refused(1) && !refused(-1), "only the usage-error exit is refused");
        assert_eq!(after_updater(usage, &args(&["--auto"]), &log), usage);
        let want = defaults::render("engine_update.msg_client_skipped", &[("code", &usage.to_string())]);
        assert_eq!(lines.borrow().as_slice(), [(defaults::text("engine_update.log_code_skipped").to_string(), want)]);
        assert_eq!(after_updater(usage, &args(&["--channel", "stable"]), &log), usage);
        assert_eq!(after_updater(1, &args(&["--auto"]), &log), 1);
        assert_eq!(lines.borrow().len(), 1, "a manual run or another exit logs nothing");
    }

    /// A finished client step writes its event-log line, then the engine step follows.
    #[test]
    fn a_done_client_step_is_logged() {
        crate::defaults::init().unwrap();
        let lines = std::cell::RefCell::new(Vec::<String>::new());
        let log = |code: &str, _: &str| lines.borrow_mut().push(code.to_string());
        client_first(&args(&["--auto"]), &|_: &[String]| ClientStep::Done("registered".into(), true), &log);
        assert_eq!(lines.borrow().as_slice(), [defaults::text("engine_update.log_code_client").to_string()]);
    }
}
