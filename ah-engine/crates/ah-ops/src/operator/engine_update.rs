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
/// scheduled run (`--auto`) a successful updater run is followed by the client plugin check (#1289): the updater validates the
/// arguments first (`--auto --force`, unknown flags and the rest are its usage errors, exit 2), so a refused call does nothing else.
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
    then_client(code, &p.raw, &super::update::client_auto_update)
}

/// The client plugin check after the updater returned `code`: only on a scheduled run whose updater exited 0.
fn then_client(code: i32, args: &[String], step: &dyn Fn(&[String]) -> super::update::ClientStep) -> i32 {
    if code != 0 || !args.iter().any(|a| a == defaults::text("engine_update.auto_flag")) {
        return code;
    }
    if let super::update::ClientStep::Done(line, ok) = step(args) {
        let code = defaults::text(if ok { "engine_update.log_code_client" } else { "engine_update.log_code_failed" });
        // running sessions see it where the engine reports its own lags: the event log (and the next session start's version alert)
        crate::health::log_event(defaults::text("engine_update.log_kind"), code, &line);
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

    /// #1289: the client check follows a successful scheduled updater run only: a refused call (usage error, exit 2), a failed one and a
    /// non-scheduled one never reach it.
    #[test]
    fn the_client_step_follows_only_a_successful_scheduled_updater_run() {
        crate::defaults::init().unwrap();
        let called = Cell::new(0);
        let step = |_: &[String]| {
            called.set(called.get() + 1);
            ClientStep::NotDue
        };
        assert_eq!(then_client(2, &args(&["--auto", "--force"]), &step), 2);
        assert_eq!(then_client(1, &args(&["--auto"]), &step), 1);
        assert_eq!(then_client(0, &args(&["--channel", "stable"]), &step), 0);
        assert_eq!(called.get(), 0, "refused, failed and manual runs do not reach the client step");
        assert_eq!(then_client(0, &args(&["--auto"]), &step), 0);
        assert_eq!(called.get(), 1);
    }
}
