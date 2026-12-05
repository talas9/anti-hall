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
/// scheduled run (`--auto`) every updater exit but a usage error is followed by the client plugin check (#1289), so a failed or
/// overdue engine update still checks the client plugin; a usage error (`--auto --force`, an unknown flag: exit 2) is a refused call
/// that does nothing else and is logged as skipped.
pub fn run(p: &Parsed) -> i32 {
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
    let code = match cmd.arg(defaults::text("launcher.cli_update_verb")).args(&p.raw).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            super::warn(&defaults::render("engine_update.msg_spawn_failed", &[("path", &shown), ("why", &e.to_string())]));
            1
        }
    };
    then_client(code, &p.raw, &super::update::client_auto_update, &|code, line| crate::health::log_event(defaults::text("engine_update.log_kind"), code, line))
}

/// Whether a scheduled run's updater exit `code` is a usage error (a refused call): the one exit the client plugin check does not follow.
fn refused(code: i32) -> bool {
    u64::try_from(code).is_ok_and(|c| c == defaults::num("engine_update.usage_exit"))
}

/// The client plugin check after the updater returned `code`: on a scheduled run, whatever the updater exited with except a usage
/// error (a refused call), which is logged as skipped. `log` writes one event-log line (its code, its text).
fn then_client(code: i32, args: &[String], step: &dyn Fn(&[String]) -> super::update::ClientStep, log: &dyn Fn(&str, &str)) -> i32 {
    if !args.iter().any(|a| a == defaults::text("engine_update.auto_flag")) {
        return code;
    }
    if refused(code) {
        let line = defaults::render("engine_update.msg_client_skipped", &[("code", &code.to_string())]);
        log(defaults::text("engine_update.log_code_skipped"), &line);
        return code;
    }
    if let super::update::ClientStep::Done(line, ok) = step(args) {
        let code = defaults::text(if ok { "engine_update.log_code_client" } else { "engine_update.log_code_failed" });
        // running sessions see it where the engine reports its own lags: the event log (and the next session start's version alert)
        log(code, &line);
        super::out(&format!("{line}\n")).ok();
    }
    code
}

#[cfg(test)]
mod tests {
    use super::super::update::ClientStep;
    use super::*;
    use std::cell::Cell;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// #1289: the client check follows a scheduled updater run whatever it exited with except a refused call (usage error, exit 2);
    /// a non-scheduled run never reaches it.
    #[test]
    fn the_client_step_follows_every_scheduled_updater_exit_but_a_usage_error() {
        crate::defaults::init().unwrap();
        let called = Cell::new(0);
        let step = |_: &[String]| {
            called.set(called.get() + 1);
            ClientStep::NotDue
        };
        let quiet = |_: &str, _: &str| {};
        assert!(refused(2) && !refused(0) && !refused(1) && !refused(-1), "only the usage-error exit is refused");
        assert_eq!(then_client(0, &args(&["--channel", "stable"]), &step, &quiet), 0);
        assert_eq!(then_client(1, &args(&["--channel", "stable"]), &step, &quiet), 1);
        assert_eq!(called.get(), 0, "a refused call and manual runs do not reach the client step");
        assert_eq!(then_client(0, &args(&["--auto"]), &step, &quiet), 0);
        assert_eq!(called.get(), 1);
        assert_eq!(then_client(1, &args(&["--auto"]), &step, &quiet), 1, "the exit code is the updater's");
        assert_eq!(called.get(), 2, "a failed or overdue update still checks the client plugin");
    }

    /// #1289: a scheduled run the updater refused (usage error) skips the client step and writes the `skipped` event-log line.
    #[test]
    fn a_refused_scheduled_run_logs_the_skipped_line() {
        crate::defaults::init().unwrap();
        let called = Cell::new(0);
        let step = |_: &[String]| {
            called.set(called.get() + 1);
            ClientStep::NotDue
        };
        let lines = std::cell::RefCell::new(Vec::<(String, String)>::new());
        let log = |code: &str, line: &str| lines.borrow_mut().push((code.to_string(), line.to_string()));
        let usage = defaults::num("engine_update.usage_exit") as i32;
        assert_eq!(then_client(usage, &args(&["--auto"]), &step, &log), usage);
        assert_eq!(called.get(), 0, "a refused call does not reach the client step");
        let want = defaults::render("engine_update.msg_client_skipped", &[("code", &usage.to_string())]);
        assert_eq!(lines.borrow().as_slice(), [(defaults::text("engine_update.log_code_skipped").to_string(), want)]);
        assert_eq!(then_client(usage, &args(&["--channel", "stable"]), &step, &log), usage);
        assert_eq!(lines.borrow().len(), 1, "a manual run logs nothing");
    }
}
