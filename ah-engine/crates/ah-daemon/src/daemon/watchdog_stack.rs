//! A best-effort stack from a separate thread. The watchdog never waits for
//! process creation, output, filesystem access or report cleanup. The normal
//! forced-exit timer and process-group cleanup stay independent of this job.
use crate::{defaults, health, paths, proc};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn file_name(key: &str) -> Option<&'static str> {
    let name = defaults::text_if_shipped(key)?;
    (Path::new(name).file_name()?.to_str()? == name).then_some(name)
}

fn sampler(pid: u32) -> Option<Command> {
    let tool = defaults::shipped_if_present("daemon.stack_tool")?.as_array()?;
    let (program, args) = tool.split_first()?;
    let pid = pid.to_string();
    let args = args.iter().map(|arg| arg.as_str().map(|s| s.replace("{pid}", &pid))).collect::<Option<Vec<_>>>()?;
    let mut cmd = crate::schedule::configured_command(program.as_str()?, &args);
    cmd.env_clear();
    Some(cmd)
}

pub(super) fn start() -> Option<PathBuf> {
    let cmd = sampler(std::process::id())?;
    // A partially upgraded plugin can ship the tool before its limits or messages.
    for key in ["daemon.stack_keep", "daemon.stack_bytes", "daemon.stack_timeout_ms", "msg.stuck_stack_tool", "msg.stuck_stack_failed"] {
        defaults::get(key)?;
    }
    let dir = paths::dir().join(file_name("daemon.stack_dir")?);
    let prefix = file_name("daemon.stack_prefix")?;
    let target = dir.join(format!("{prefix}{}", health::now_ms()));
    let out = target.clone();
    let until = Instant::now().checked_add(defaults::millis("daemon.stack_timeout_ms"))?;
    std::thread::Builder::new()
        .spawn(move || {
            if !capture(cmd, until, &out, prefix, defaults::num("daemon.stack_keep") as usize, defaults::num("daemon.stack_bytes") as usize) {
                health::log_event("watchdog_stack", "failed", defaults::text("msg.stuck_stack_failed"));
            }
        })
        .ok()?;
    Some(target)
}

fn capture(cmd: Command, until: Instant, path: &Path, prefix: &str, keep: usize, limit: usize) -> bool {
    let Ok(result) = proc::run_by(cmd, defaults::text("msg.stuck_stack_tool"), until, defaults::millis("daemon.drain_poll_ms")) else { return false };
    if !result.status.success() || result.stdout.is_empty() || Instant::now() >= until {
        return false;
    }
    store(path, prefix, keep, &result.stdout[..limit.min(result.stdout.len())]).is_ok()
}

fn store(path: &Path, prefix: &str, keep: usize, data: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir.symlink_metadata()?.is_dir() => (),
        Err(e) => return Err(e),
    }
    let mut prior = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        if let Some(ts) = item.file_name().to_str().and_then(|s| s.strip_prefix(prefix)).and_then(|s| s.parse::<u64>().ok())
            && item.file_type()?.is_file()
        {
            prior.push((ts, item.path()));
        }
    }
    // Preserve the last good capture if a new one cannot be created or written.
    let mut report = std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?;
    if let Err(e) = report.write_all(data) {
        crate::discard::harmless(std::fs::remove_file(path));
        return Err(e);
    }
    prior.sort_unstable();
    for (_, old) in prior.iter().rev().skip(keep.saturating_sub(1)) {
        std::fs::remove_file(old)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // Exercise the actual shipped tool and argv against an isolated child.
    #[cfg(target_os = "macos")]
    #[test]
    fn shipped_sampler_collects_a_call_graph() {
        let mut child = Command::new("/bin/sleep").arg("20").spawn().unwrap();
        let target = std::env::temp_dir().join(format!("sample-test-{}", child.id())).join("stack-1");
        let cmd = sampler(child.id()).unwrap();
        let now = Instant::now();
        let saved = capture(cmd, now + Duration::from_secs(5), &target, "stack-", 1, defaults::num("daemon.stack_bytes") as usize);
        let stopped = child.kill();
        child.wait().unwrap();
        stopped.expect("stop the scratch sampler target");
        eprintln!("sample of scratch child took {:?}", now.elapsed());
        assert!(saved);
        assert!(String::from_utf8_lossy(&std::fs::read(&target).unwrap()).contains("Call graph:"));
        std::fs::remove_file(&target).unwrap();
        std::fs::remove_dir(target.parent().unwrap()).unwrap();
    }

    fn load_capture_settings() {
        // The watchdog already has a loaded plugin before starting its timer.
        let cold = Instant::now();
        let _ = defaults::text("msg.stuck_stack_tool");
        eprintln!("cold defaults before timed capture {:?}", cold.elapsed());
    }

    fn shell(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn failed_or_hung_sampler_leaves_no_report() {
        load_capture_settings();
        let path = std::env::temp_dir().join(format!("missing-stack-{}", std::process::id()));
        for script in ["printf partial; exit 1", "printf partial; sleep 20"] {
            let start = Instant::now();
            assert!(!capture(shell(script), start + Duration::from_millis(100), &path, "missing-stack-", 2, 64));
            assert!(start.elapsed() < Duration::from_secs(2));
            assert!(!path.exists());
        }
    }

    #[test]
    fn stack_retention_only_touches_our_reports_and_caps_their_size() {
        load_capture_settings();
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("stack-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let other = dir.join("report-notes");
        std::fs::write(&other, "kept").unwrap();
        for n in 1..=3 {
            let path = dir.join(format!("report-{n}"));
            assert!(capture(shell("printf 123456789"), Instant::now() + Duration::from_secs(5), &path, "report-", 2, 4));
            assert_eq!(std::fs::read(&path).unwrap(), b"1234");
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A collision must not evict the previous capture or overwrite it.
        assert!(store(&dir.join("report-3"), "report-", 1, b"different").is_err());
        assert_eq!(std::fs::read(dir.join("report-3")).unwrap(), b"1234");
        assert!(!dir.join("report-1").exists());
        assert!(dir.join("report-2").exists());
        assert_eq!(std::fs::read(&other).unwrap(), b"kept");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
