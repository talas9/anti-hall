//! The one bounded child process (review findings 6, 7, 8 and 12).
//!
//! Every helper the engine runs (git, `ps`, `vm_stat`, a scheduled job) goes through [`run`]:
//! - it runs in its own process group, and a timeout kills the whole group (a helper it started cannot outlive it);
//! - stdout and stderr are drained on their own threads while it runs, so a chatty child never blocks on a full pipe;
//! - after it exits, its output is collected for at most `proc.read_grace_ms`: a leftover process that still holds a pipe
//!   cannot hang the caller (the group is killed, and the output counts as unread, never as a whole answer);
//! - a spawn failure (EAGAIN, EMFILE, ENOENT, ...) and a timeout are logged with a reason code, rate-limited.
use crate::defaults;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// What a child that ran to its end produced.
#[derive(Debug)]
pub struct Output {
    /// Its exit status.
    pub status: ExitStatus,
    /// Everything it wrote to stdout.
    pub stdout: Vec<u8>,
    /// Everything it wrote to stderr.
    pub stderr: Vec<u8>,
}

/// Why a child produced no [`Output`].
#[derive(Debug)]
pub enum Error {
    /// It could not be started.
    Spawn(std::io::Error),
    /// It was still running at its timeout; its group was killed.
    Timeout,
    /// Its state could not be read (`waitpid` failed); its group was killed.
    Wait(std::io::Error),
    /// It exited, but its output was not complete within `proc.read_grace_ms` (a leftover process held a pipe, or a read
    /// failed); its group was killed.
    Unread,
}

impl Error {
    /// The error as an `io::Error`, for callers whose error type wraps one.
    pub fn into_io(self) -> std::io::Error {
        match self {
            Error::Spawn(e) | Error::Wait(e) => e,
            Error::Timeout => std::io::Error::from(std::io::ErrorKind::TimedOut),
            Error::Unread => std::io::Error::from(std::io::ErrorKind::UnexpectedEof),
        }
    }
}

/// The program to start for `prog` (a script's bare program name): when it is a git program (`proc.git_programs`) and the
/// request's `path` finds it at one of `proc.git_shims` (macOS: `/usr/bin/git` is a developer-tools shim that looks the real
/// git up and execs it on every spawn, about twice the cost of starting the real one), the first existing entry of
/// `proc.git_candidates` instead. Any other program, a git the path finds elsewhere, no candidate on disk, or
/// `proc.git_resolve` off keeps `prog` as given. Nothing outside the configured lists is ever chosen.
pub fn resolve_git(prog: &str, path: Option<&str>) -> String {
    if defaults::raw("proc.git_resolve").as_bool() != Some(true) || !defaults::list("proc.git_programs").contains(&prog) {
        return prog.to_string();
    }
    resolve_in(prog, path, &defaults::list("proc.git_shims"), &defaults::list("proc.git_candidates"))
}

/// The ABSOLUTE program a bare `prog` runs as, found on `path` the way a PATH search does it but with an EMPTY or RELATIVE entry skipped
/// (an empty one is never read as the current directory, a relative one is never anchored to any directory: the gate that checks a
/// binary and the daemon that runs it would otherwise resolve it against different directories): the first regular file this process
/// may execute ([`is_exec_file`]). `None`: not on the path or no path to search. No directory is needed. The search runs ONCE; only
/// then is a git found at a shim replaced by the configured candidate ([`shim_replacement`]). A spawn of this result runs exactly the
/// file the search chose, whatever the child's own PATH says.
pub fn resolve_program(prog: &str, path: Option<&str>) -> Option<String> {
    let git = defaults::raw("proc.git_resolve").as_bool() == Some(true) && defaults::list("proc.git_programs").contains(&prog);
    let (shims, candidates) = if git { (defaults::list("proc.git_shims"), defaults::list("proc.git_candidates")) } else { (Vec::new(), Vec::new()) };
    resolve_program_in(prog, path, &shims, &candidates)
}

/// [`resolve_program`] with the shim and candidate lists given (empty shims: no substitution); the testable core.
fn resolve_program_in(prog: &str, path: Option<&str>, shims: &[&str], candidates: &[&str]) -> Option<String> {
    let found = path?.split(':').filter(|d| d.starts_with('/')).map(|d| std::path::Path::new(d).join(prog)).find(|f| is_exec_file(f))?;
    let found = found.to_str()?.to_string();
    Some(shim_replacement(&found, shims, candidates).unwrap_or(found))
}

/// The first existing candidate when `found` (the file the search chose) is a listed shim; `None` otherwise (keep `found`).
/// A candidate that is not an absolute path is never chosen (it would be read against the daemon's directory).
fn shim_replacement(found: &str, shims: &[&str], candidates: &[&str]) -> Option<String> {
    if !shims.contains(&found) {
        return None;
    }
    candidates.iter().find(|c| c.starts_with('/') && is_exec(c)).map(|c| (*c).to_string())
}

/// [`resolve_git`] with the lists given (the testable core).  Stateless: the candidates are re-checked on every call.
fn resolve_in(prog: &str, path: Option<&str>, shims: &[&str], candidates: &[&str]) -> String {
    let found = path.into_iter().flat_map(|p| p.split(':')).filter(|d| d.starts_with('/')).map(|d| format!("{d}/{prog}")).find(|f| is_exec(f));
    // No memo: one stat per candidate is far cheaper than the spawn it saves, a candidate that vanished is never returned,
    // and a miss is never remembered (a git installed later is picked up on the next call).
    found.and_then(|f| shim_replacement(&f, shims, candidates)).unwrap_or_else(|| prog.to_string())
}

fn is_exec(path: &str) -> bool {
    is_exec_file(std::path::Path::new(path))
}

/// Whether `path` is a regular file the CURRENT process may execute (the kernel's own answer for the effective uid and gid, so a file
/// with an execute bit that belongs to someone else's class does not count and the search goes on, as a shell's does).
pub fn is_exec_file(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: `c` is a valid NUL-terminated path that outlives the call; faccessat only reads it.
    unsafe { libc::faccessat(libc::AT_FDCWD, c.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
}

/// Mark `cmd` as a read-only git reader when its program is git (`proc.git_programs`): every `proc.git_env` assignment
/// (`GIT_OPTIONAL_LOCKS=0`) is set unless the caller already set that name. Without it `git status`/`git diff` take
/// `.git/index.lock` to refresh the index, and a helper killed at its timeout (SIGKILL) leaves the lock behind, which blocks
/// the user's own git. A no-op for any other program, so every spawn site can call it. Writes are unaffected by the variable.
pub fn apply_git_env(cmd: &mut Command) {
    let prog = std::path::Path::new(cmd.get_program()).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !defaults::list("proc.git_programs").iter().any(|g| *g == prog) {
        return;
    }
    for a in defaults::list("proc.git_env") {
        if let Some((k, v)) = a.split_once('=')
            && !cmd.get_envs().any(|(name, _)| name == std::ffi::OsStr::new(k))
        {
            cmd.env(k, v);
        }
    }
}

/// The process groups of the helpers running now, so a daemon that exits takes them down instead of orphaning them.
/// Each entry is `(group id, registration token)`: the token is unique per registration, so the cleanup that follows a reap can
/// remove only its OWN entry, never a newer helper that was registered under the same (reused) group id.
static RUNNING: std::sync::Mutex<Vec<(u32, u64)>> = std::sync::Mutex::new(Vec::new());

/// The next registration token (never repeats within a process).
static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn running() -> std::sync::MutexGuard<'static, Vec<(u32, u64)>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Register `pid` as a running helper group; the returned token is what [`release`] removes.
fn register(pid: u32) -> u64 {
    let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    running().push((pid, token));
    token
}

/// Remove the registration `token` made, and nothing else: after a reap the pid may already belong to a newer helper's entry.
fn release(token: u64) {
    running().retain(|(_, t)| *t != token);
}

/// Drop `pid` from the registry. Called BEFORE the leader is reaped: [`kill_all`] signals under the same lock, so after this returns
/// it can never signal a group whose id the reap has freed for reuse.
fn unregister(pid: u32) {
    running().retain(|(p, _)| *p != pid);
}

/// Kill the process group of every helper still running (the daemon is exiting: nobody will wait for them).
pub fn kill_all() {
    for (pid, _) in running().drain(..) {
        // SAFETY: killpg only sends a signal; each id is a group we spawned as its own leader and have not reaped.
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}

/// Collect a helper's output: at most `mem.proc_output_max_bytes` are kept (the cut is marked with `mem.proc_output_marker`); the
/// rest is read and dropped so the helper never blocks on a full pipe and the daemon never holds an unbounded buffer.
fn drain(r: impl Read + Send + 'static) -> mpsc::Receiver<Drained> {
    let (tx, rx) = mpsc::channel();
    drain_core(r, defaults::num("mem.proc_output_max_bytes") as usize, defaults::text("mem.proc_output_marker").as_bytes().to_vec(), move |b, clean, cut| {
        crate::discard::harmless(tx.send((b, clean, cut))); // keep: the receiver is gone; nobody is waiting for the result
    });
    rx
}

/// What a drain thread hands back: the kept bytes (marker included when cut), whether the pipe read cleanly, whether output was cut.
type Drained = (Vec<u8>, bool, bool);

#[cfg(test)]
fn drain_capped(r: impl Read + Send + 'static, cap: usize, marker: Vec<u8>) -> mpsc::Receiver<(Vec<u8>, bool)> {
    let (tx, rx) = mpsc::channel();
    drain_core(r, cap, marker, move |b, clean, _cut| {
        crate::discard::harmless(tx.send((b, clean))); // keep: the receiver is gone; nobody is waiting for the result
    });
    rx
}

fn drain_core(mut r: impl Read + Send + 'static, cap: usize, marker: Vec<u8>, send: impl FnOnce(Vec<u8>, bool, bool) + Send + 'static) {
    let chunk_len = defaults::num("io.chunk_bytes") as usize;
    std::thread::spawn(move || {
        let (mut b, mut chunk, mut cut, mut clean) = (Vec::new(), vec![0u8; chunk_len], false, true);
        loop {
            match r.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = cap.saturating_sub(b.len());
                    b.extend_from_slice(chunk.get(..n.min(room)).unwrap_or_default());
                    cut |= n > room;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => {
                    clean = false;
                    break;
                }
            }
        }
        if cut {
            b.extend_from_slice(&marker);
        }
        send(b, clean, cut);
    });
}

/// True once the child has exited, without reaping it (it stays a zombie until `wait`, so its pid cannot be reused yet).
fn exited(pid: u32) -> Result<bool, std::io::Error> {
    // SAFETY: an all-zero siginfo_t is a valid out-parameter for waitid; WNOHANG|WNOWAIT only inspect the child's state.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: `info` is a live, writable siginfo_t; P_PID names a child of this process.
        let r = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
        if r == 0 {
            // SAFETY: waitid filled `info`; si_pid is zero when no child had changed state (WNOHANG).
            #[cfg(target_os = "linux")]
            let who = unsafe { info.si_pid() };
            #[cfg(not(target_os = "linux"))]
            let who = info.si_pid;
            return Ok(who != 0);
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

fn kill_group(child: &mut std::process::Child) {
    // SAFETY: killpg only sends a signal; the group id is the child we spawned as its own group leader.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    unregister(child.id()); // before the reap: the registry never names a reaped group
    crate::discard::harmless(child.kill()); // keep: reaping or draining a child or thread that already ended
    crate::discard::harmless(child.wait()); // keep: reaping or draining a child or thread that already ended
}

/// Run `cmd` (stdin from /dev/null, stdout and stderr captured, its own process group) for at most `timeout`, checking
/// every `poll`. `what` names the helper in the log line of a failure.
///
/// # Errors
/// See [`Error`].
pub fn run(cmd: Command, what: &str, timeout: Duration, poll: Duration) -> Result<Output, Error> {
    run_with_stdin(cmd, Stdio::null(), what, timeout, poll)
}

/// [`run`] with `stdin` as the child's standard input instead of /dev/null (a file or pipe the caller prepared). `run` itself
/// always uses /dev/null: a `Command` cannot report an stdin set on it, so a caller that needs one passes it here.
///
/// # Errors
/// See [`Error`].
pub fn run_with_stdin(cmd: Command, stdin: Stdio, what: &str, timeout: Duration, poll: Duration) -> Result<Output, Error> {
    run_inner(cmd, stdin, what, Limit::After(timeout), poll).map(|c| c.output)
}

/// [`run`] against ONE absolute `deadline`: nothing that finishes after it is accepted. The wait never sleeps past it, expiry is
/// checked before the exit (a child that ends after the deadline is a timeout, its group killed), and the output is read only
/// until the deadline (no grace past it), so a run that completes late is [`Error::Timeout`] and a pipe still open at the deadline
/// is [`Error::Unread`], never a short answer.
///
/// # Errors
/// See [`Error`].
pub fn run_by(cmd: Command, what: &str, deadline: Instant, poll: Duration) -> Result<Output, Error> {
    run_by_flagged(cmd, what, deadline, poll).map(|c| c.output)
}

/// [`run_by`] that also reports whether either stream was cut at the process cap.
///
/// # Errors
/// See [`Error`].
pub fn run_by_flagged(cmd: Command, what: &str, deadline: Instant, poll: Duration) -> Result<Captured, Error> {
    // a deadline already spent starts nothing; the same Instant then rules spawn, wait and output collection
    if Instant::now() >= deadline {
        return Err(Error::Timeout);
    }
    run_inner(cmd, Stdio::null(), what, Limit::By(deadline), poll)
}

/// A finished run with the truncation flags its drains kept: the cut is marked in-band, but a marker that fits under a caller's own
/// cap must not be mistaken for complete output.
pub struct Captured {
    /// The run's status and (possibly marker-ended) streams.
    pub output: Output,
    /// Stdout was cut at the process cap.
    pub stdout_cut: bool,
    /// Stderr was cut at the process cap.
    pub stderr_cut: bool,
}

/// How long a run may take: a duration counted from the start of its wait, or an absolute deadline that nothing may pass.
#[derive(Clone, Copy)]
enum Limit {
    After(Duration),
    By(Instant),
}

fn run_inner(mut cmd: Command, stdin: Stdio, what: &str, limit: Limit, poll: Duration) -> Result<Captured, Error> {
    // a duration too long to be added to an Instant has no deadline that could be kept: refused before anything starts, never a panic
    if matches!(limit, Limit::After(t) if Instant::now().checked_add(t).is_none()) {
        return Err(Error::Timeout);
    }
    apply_git_env(&mut cmd);
    cmd.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let detail = defaults::render("msg.log_proc_spawn", &[("what", &what), ("code", &format!("os{}", e.raw_os_error().unwrap_or(0))), ("err", &e)]);
            crate::discard::note("proc_spawn_failed", &detail);
            return Err(Error::Spawn(e));
        }
    };
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        kill_group(&mut child);
        return Err(Error::Unread);
    };
    let (out, err) = (drain(out), drain(err));
    let pid = child.id();
    let token = register(pid);
    let r = wait_out(&mut child, out, err, what, limit, poll);
    release(token); // by token: the reap above may have freed `pid` for a newer helper that registered under it
    r
}

fn wait_out(
    child: &mut std::process::Child,
    out: mpsc::Receiver<Drained>,
    err: mpsc::Receiver<Drained>,
    what: &str,
    limit: Limit,
    poll: Duration,
) -> Result<Captured, Error> {
    let (end, strict) = match limit {
        Limit::After(t) => match Instant::now().checked_add(t) {
            Some(at) => (at, false),
            None => {
                // refused up front in `run_inner`; only a clock that moved since then lands here: the child is not left running
                kill_group(child);
                return Err(Error::Timeout);
            }
        },
        Limit::By(at) => (at, true),
    };
    let timeout = end.saturating_duration_since(Instant::now());
    crate::deadline::beat_for(timeout); // a bounded run: the daemon is working on its request until it ends or is killed
    let expired = |child: &mut std::process::Child| {
        kill_group(child);
        crate::discard::note("proc_timeout", &defaults::render("msg.log_proc_timeout", &[("what", &what), ("ms", &timeout.as_millis())]));
        Err(Error::Timeout)
    };
    // The exit is observed WITHOUT reaping (waitid + WNOWAIT): until the child is reaped its pid, and so its group id, stays
    // reserved, so every killpg below hits our group or nothing, never an unrelated group that reused the number (P2-5).
    loop {
        // a strict run is over at its deadline whether or not the child has ended by now: a late finish is not accepted
        if strict && Instant::now() >= end {
            return expired(child);
        }
        match exited(child.id()) {
            Ok(true) => break,
            Ok(false) if Instant::now() < end => std::thread::sleep(if strict { poll.min(end.saturating_duration_since(Instant::now())) } else { poll }),
            Ok(false) => return expired(child),
            Err(e) => {
                kill_group(child);
                return Err(Error::Wait(e));
            }
        }
    }
    // the output is collected until the pipe closes within what is left of the timeout (never less than the grace), as Node's
    // spawnSync bounds the whole run by its timeout: a pipe a helper of the command closes late must not turn a finished
    // command's output into an unread one (live2 684f526, ported onto this runner). A strict run gets no grace past its deadline.
    let until = if strict { end } else { end.max(Instant::now() + defaults::millis("proc.read_grace_ms")) };
    let collect = |rx: &mpsc::Receiver<Drained>| rx.recv_timeout(until.saturating_duration_since(Instant::now())).ok().filter(|(_, clean, _)| *clean);
    match (collect(&out), collect(&err)) {
        (Some((stdout, _, stdout_cut)), Some((stderr, _, stderr_cut))) => {
            // expiry is decided, and the group signalled, while the leader is still UNREAPED (its pid and group id are reserved);
            // the reap comes last
            if strict && Instant::now() >= end {
                return expired(child);
            }
            unregister(child.id()); // before the reap, as in kill_group
            match child.wait() {
                Ok(status) => Ok(Captured { output: Output { status, stdout, stderr }, stdout_cut, stderr_cut }),
                Err(e) => Err(Error::Wait(e)),
            }
        }
        _ => {
            // a process the child left behind holds a pipe: take the group down so it cannot outlive the call
            kill_group(child);
            crate::discard::note("proc_unread", &defaults::render("msg.log_proc_unread", &[("what", &what)]));
            Err(Error::Unread)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mkexe(d: &std::path::Path, name: &str, mode: u32) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(d).unwrap();
        let f = d.join(name);
        std::fs::write(&f, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
        f
    }

    #[test]
    fn the_program_run_is_the_absolute_file_the_path_search_chose_an_empty_entry_never_the_current_directory() {
        let root = crate::testtmp::path(format!("ah-proc-resolve-{}", std::process::id()));
        let (cwd, later) = (root.join("cwd"), root.join("later"));
        for d in [&cwd, &later] {
            mkexe(d, "ah-resolve-prog", 0o755);
        }
        let want = later.join("ah-resolve-prog");
        // an empty entry comes BEFORE the later entry: a search that read it as the current directory would run cwd's file
        let path = format!(":{}", later.display());
        assert_eq!(resolve_program("ah-resolve-prog", Some(&path)).as_deref(), want.to_str());
        let path = format!("{}::{}", root.join("nothing").display(), later.display());
        assert_eq!(resolve_program("ah-resolve-prog", Some(&path)).as_deref(), want.to_str());
        // an empty-only path finds nothing, no path finds nothing
        assert_eq!((resolve_program("ah-resolve-prog", Some(":")), resolve_program("ah-resolve-prog", None)), (None, None));
    }

    #[test]
    fn a_relative_path_entry_is_skipped_by_both_resolvers_even_when_it_holds_the_program() {
        let root = crate::testtmp::path(format!("ah-proc-relskip-{}", std::process::id()));
        let bin = root.join("bin");
        let f = mkexe(&bin, "ah-relskip-prog", 0o755);
        // the same directory spelled relative to the process directory
        let up = std::env::current_dir().unwrap().components().count() - 1;
        let rel: String = std::iter::repeat_n("..".to_string(), up).chain(bin.components().skip(1).map(|c| c.as_os_str().to_string_lossy().into_owned())).collect::<Vec<_>>().join("/");
        assert!(std::fs::metadata(format!("{rel}/ah-relskip-prog")).is_ok(), "the relative spelling really reaches the file");
        assert_eq!(resolve_program("ah-relskip-prog", Some(&rel)), None, "skipped, not anchored to the process directory");
        let both = format!("{rel}:{}", bin.display());
        assert_eq!(resolve_program("ah-relskip-prog", Some(&both)).as_deref(), f.to_str(), "the absolute entry after it is found");
        // the git resolver skips it the same way (the bare name is kept when nothing absolute holds it)
        assert_eq!(resolve_in("ah-relskip-prog", Some(&rel), &[], &[]), "ah-relskip-prog");
    }

    #[test]
    fn a_file_this_process_cannot_execute_never_shadows_a_runnable_program_later_on_the_path() {
        let root = crate::testtmp::path(format!("ah-proc-xaccess-{}", std::process::id()));
        // mode 0601: an execute bit exists, but only for others, and the caller owns the file
        let shadow = mkexe(&root.join("shadow"), "ah-xaccess-prog", 0o601);
        let real = mkexe(&root.join("real"), "ah-xaccess-prog", 0o755);
        // the precondition: a process with CAP_DAC_OVERRIDE (root) may execute a file through the other-execute bit alone, so the
        // 0601 file IS executable for it and the search rightly takes it; anyone else cannot, and the search goes on past it
        let c = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(shadow.as_os_str())).unwrap();
        // SAFETY: `c` is a valid NUL-terminated path that outlives the call; faccessat only reads it.
        let may_run_shadow = unsafe { libc::faccessat(libc::AT_FDCWD, c.as_ptr(), libc::X_OK, libc::AT_EACCESS) } == 0;
        let path = format!("{}:{}", root.join("shadow").display(), root.join("real").display());
        let cand = mkexe(&root.join("cand"), "realgit", 0o755);
        if may_run_shadow {
            assert!(is_exec_file(&shadow) && is_exec_file(&real), "this process may run the 0601 file, so it counts");
            assert_eq!(resolve_program("ah-xaccess-prog", Some(&path)).as_deref(), shadow.to_str(), "the first runnable file on the path is chosen");
            assert_eq!(resolve_in("ah-xaccess-prog", Some(&path), &[shadow.to_str().unwrap()], &[cand.to_str().unwrap()]), cand.to_str().unwrap());
        } else {
            assert!(!is_exec_file(&shadow) && is_exec_file(&real));
            assert_eq!(resolve_program("ah-xaccess-prog", Some(&path)).as_deref(), real.to_str());
            // the git resolver finds the same file: with that file listed as the shim, it is the one replaced
            assert_eq!(resolve_in("ah-xaccess-prog", Some(&path), &[real.to_str().unwrap()], &[cand.to_str().unwrap()]), cand.to_str().unwrap());
        }
        // a directory is no program
        assert!(!is_exec_file(&root));
    }

    const NOCWD_CHILD: &str = "AH_PROC_NOCWD_CHILD_BIN";

    #[test]
    fn an_absolute_path_entry_needs_no_directory_and_a_relative_git_candidate_is_ignored() {
        if let Some(bin) = std::env::var_os(NOCWD_CHILD) {
            let gone = std::path::Path::new(&bin).with_file_name("gone");
            std::fs::create_dir_all(&gone).unwrap();
            std::env::set_current_dir(&gone).unwrap();
            std::fs::remove_dir(&gone).unwrap();
            let got = resolve_program("ah-nocwd-prog", bin.to_str());
            assert_eq!(got.as_deref(), std::path::Path::new(&bin).join("ah-nocwd-prog").to_str(), "found with the process directory gone");
            return;
        }
        let root = crate::testtmp::path(format!("ah-proc-nocwd-{}", std::process::id()));
        mkexe(&root.join("bin"), "ah-nocwd-prog", 0o755);
        // the process directory removed: the search never reads it. Run in a child process (its own directory): deleting the
        // directory of THIS process would break any other test of the binary that reads `current_dir()` meanwhile
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(exe)
            .args(["--exact", "proc::tests::an_absolute_path_entry_needs_no_directory_and_a_relative_git_candidate_is_ignored", "--test-threads=1"])
            .env(NOCWD_CHILD, root.join("bin"))
            .output()
            .unwrap();
        assert!(out.status.success(), "the deleted-directory search in a child process: {}", String::from_utf8_lossy(&out.stdout));
        assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"), "the child ran the test: {}", String::from_utf8_lossy(&out.stdout));
        // a relative candidate is never chosen, though it names a runnable file from the process directory
        let shim = mkexe(&root.join("shimdir"), "git", 0o755);
        let real = mkexe(&root.join("cand"), "realgit", 0o755);
        let up = std::env::current_dir().unwrap().components().count() - 1;
        let rel: String = std::iter::repeat_n("..".to_string(), up).chain(real.components().skip(1).map(|c| c.as_os_str().to_string_lossy().into_owned())).collect::<Vec<_>>().join("/");
        assert!(is_exec(&rel));
        let shim_s = shim.to_str().unwrap();
        let path = shim.parent().unwrap().to_str().unwrap();
        assert_eq!(resolve_in("git", Some(path), &[shim_s], &[&rel]), "git", "kept as given");
        assert_eq!(resolve_program_in("git", Some(path), &[shim_s], &[&rel]).as_deref(), Some(shim_s));
        assert_eq!(resolve_program_in("git", Some(path), &[shim_s], &[&rel, real.to_str().unwrap()]).as_deref(), real.to_str());
    }

    #[test]
    fn the_path_is_searched_once_and_the_shim_swap_applies_to_the_file_it_picked() {
        let root = crate::testtmp::path(format!("ah-proc-once-{}", std::process::id()));
        let mk = |d: &str, name: &str| mkexe(&root.join(d), name, 0o755).to_str().unwrap().to_string();
        let (first, shim, real) = (mk("a", "git"), mk("b", "git"), mk("c", "realgit"));
        let (a, b) = (root.join("a").display().to_string(), root.join("b").display().to_string());
        let (ab, ba) = (format!("{a}:{b}"), format!("{b}:{a}"));
        // the shim is the SECOND entry: the first search hit (a non-shim) wins, nothing is swapped
        assert_eq!(resolve_program_in("git", Some(&ab), &[&shim], &[&real]).as_deref(), Some(first.as_str()));
        // the shim is what the search picked: it is replaced by the candidate
        assert_eq!(resolve_program_in("git", Some(&ba), &[&shim], &[&real]).as_deref(), Some(real.as_str()));
        // no shim list: the picked file as is
        assert_eq!(resolve_program_in("git", Some(&ba), &[], &[&real]).as_deref(), Some(shim.as_str()));
    }

    #[test]
    fn the_cleanup_after_a_reap_removes_only_its_own_registration_never_a_newer_one_under_the_reused_pid() {
        let pid = u32::MAX - 7; // not a real group: nothing here ever signals it
        let old = register(pid);
        unregister(pid); // the pre-reap removal
        let newer = register(pid); // the pid was reused by a newer helper
        release(old); // the first run's post-reap cleanup
        assert!(running().contains(&(pid, newer)), "the newer helper stays registered");
        release(newer);
        assert!(!running().iter().any(|(p, _)| *p == pid));
    }

    #[test]
    fn a_duration_too_long_for_an_instant_is_refused_before_anything_starts_never_a_panic() {
        let f = crate::testtmp::path(format!("ah-proc-overflow-{}", std::process::id()));
        let r = run(sh(&format!("touch {}", f.display())), "test", Duration::MAX, Duration::from_millis(5));
        assert!(matches!(r, Err(Error::Timeout)), "{r:?}");
        assert!(!f.exists(), "nothing was spawned");
    }

    fn sh(script: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn output_past_the_cap_is_cut_marked_and_the_rest_is_still_read() {
        let mut data = vec![b'a'; 100_000];
        data[0] = b'x';
        let rx = drain_capped(std::io::Cursor::new(data), 1000, b"[cut]".to_vec());
        let (kept, clean) = rx.recv().unwrap();
        assert!(clean);
        assert_eq!((kept.len(), kept[0], &kept[1000..]), (1005, b'x', &b"[cut]"[..]), "1000 bytes kept, then the marker");
        let rx = drain_capped(std::io::Cursor::new(vec![b'b'; 1000]), 1000, b"[cut]".to_vec());
        assert_eq!(rx.recv().unwrap().0.len(), 1000, "output exactly at the cap is not marked");
    }

    #[test]
    fn output_over_a_pipe_buffer_never_deadlocks_and_both_streams_are_kept() {
        // review finding 12: pipes read only after exit deadlocked a child that wrote more than 64 KiB
        let o = run(sh("head -c 300000 /dev/zero; head -c 200000 /dev/zero >&2"), "test", Duration::from_secs(10), Duration::from_millis(5)).unwrap();
        assert!(o.status.success());
        assert_eq!((o.stdout.len(), o.stderr.len()), (300_000, 200_000));
    }

    #[test]
    fn a_provided_stdin_reaches_the_child_and_run_still_gives_dev_null() {
        let f = crate::testtmp::path(format!("ah-proc-stdin-{}", std::process::id()));
        std::fs::write(&f, b"payload").unwrap();
        let o = run_with_stdin(sh("cat"), Stdio::from(std::fs::File::open(&f).unwrap()), "test", Duration::from_secs(10), Duration::from_millis(5)).unwrap();
        assert_eq!(o.stdout, b"payload");
        let o = run(sh("cat"), "test", Duration::from_secs(10), Duration::from_millis(5)).unwrap();
        assert!(o.stdout.is_empty(), "run reads /dev/null");
        crate::discard::harmless(std::fs::remove_file(&f)); // keep: test cleanup
    }

    /// A stand-in named `git` that behaves like `git status` on a stale index: unless GIT_OPTIONAL_LOCKS=0 it takes
    /// `index.lock` in its directory, then keeps "refreshing" for far longer than any helper timeout.
    fn fake_git(dir: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let bin = dir.join("git");
        let script = "#!/bin/sh\nif [ \"$GIT_OPTIONAL_LOCKS\" != 0 ]; then : > \"$(dirname \"$0\")/index.lock\"; fi\nsleep 30\n";
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[test]
    fn a_read_only_git_killed_at_its_timeout_never_leaves_index_lock() {
        let dir = crate::testtmp::path(format!("ah-proc-gitlock-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir));
        let bin = fake_git(&dir);
        let lock = dir.join("index.lock");
        // (the timeout leaves a freshly written script time to start on a loaded host)
        // control: without the variable the killed helper leaves the lock (what the owner saw)
        let mut bare = Command::new(&bin);
        bare.env("GIT_OPTIONAL_LOCKS", "1");
        assert!(matches!(run(bare, "test", Duration::from_millis(1500), Duration::from_millis(5)), Err(Error::Timeout)));
        assert!(lock.exists(), "the control must reproduce the stale lock");
        std::fs::remove_file(&lock).unwrap();
        // through the runner: the variable is applied, the SIGKILL at the timeout leaves nothing behind
        assert!(matches!(run(Command::new(&bin), "test", Duration::from_millis(1500), Duration::from_millis(5)), Err(Error::Timeout)));
        assert!(!lock.exists(), "a read-only git killed at its timeout left index.lock");
        crate::discard::harmless(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn resolve_in_swaps_only_a_shim_for_an_existing_candidate() {
        let d = crate::testtmp::path(format!("ah-resolve-{}", std::process::id()));
        let (shimdir, realdir) = (d.join("shim"), d.join("real"));
        std::fs::create_dir_all(&shimdir).unwrap();
        std::fs::create_dir_all(&realdir).unwrap();
        for dir in [&shimdir, &realdir] {
            let f = dir.join("git");
            std::fs::write(&f, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        let shim = shimdir.join("git").to_string_lossy().into_owned();
        let real = realdir.join("git").to_string_lossy().into_owned();
        let missing = d.join("none/git").to_string_lossy().into_owned();
        let path = format!("{}:{}", shimdir.display(), realdir.display());
        assert_eq!(resolve_in("git", Some(&path), &[&shim], &[&missing, &real]), real, "shim found first: first existing candidate");
        assert_eq!(resolve_in("git", Some(&path), &[&missing], &[&real]), "git", "not a listed shim: unchanged");
        assert_eq!(resolve_in("git", Some(&path), &[&shim], &[&missing]), "git", "no candidate on disk: unchanged");
        assert_eq!(resolve_in("git", None, &[&shim], &[&real]), "git", "no path: unchanged");
        // a candidate that appears later is picked up (a miss is not remembered); one that stops being executable is dropped
        let late = d.join("late/git");
        let late_s = late.to_string_lossy().into_owned();
        assert_eq!(resolve_in("git", Some(&path), &[&shim], &[&late_s]), "git", "absent now");
        std::fs::create_dir_all(late.parent().unwrap()).unwrap();
        std::fs::write(&late, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&late, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(resolve_in("git", Some(&path), &[&shim], &[&late_s]), late_s, "appeared later: found");
        std::fs::set_permissions(&late, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        assert_eq!(resolve_in("git", Some(&path), &[&shim], &[&late_s]), "git", "no longer executable: ignored");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn apply_git_env_only_touches_git_and_never_overrides_the_caller() {
        let env_of = |c: &Command, k: &str| c.get_envs().find(|(n, _)| *n == std::ffi::OsStr::new(k)).map(|(_, v)| v.map(|v| v.to_os_string()));
        let mut g = Command::new("/usr/bin/git");
        apply_git_env(&mut g);
        assert_eq!(env_of(&g, "GIT_OPTIONAL_LOCKS"), Some(Some("0".into())));
        let mut set = Command::new("git");
        set.env("GIT_OPTIONAL_LOCKS", "1");
        apply_git_env(&mut set);
        assert_eq!(env_of(&set, "GIT_OPTIONAL_LOCKS"), Some(Some("1".into())), "an explicit value wins");
        let mut other = Command::new("ps");
        apply_git_env(&mut other);
        assert_eq!(env_of(&other, "GIT_OPTIONAL_LOCKS"), None);
    }

    #[test]
    fn a_timeout_kills_the_whole_group() {
        // review finding 8: a timeout killed only the child; its own children lived on
        let marker = crate::testtmp::path(format!("ah-proc-group-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_file(&marker));
        let script = format!("(sleep 1; touch '{}') & sleep 30", marker.display());
        let t = Instant::now();
        assert!(matches!(run(sh(&script), "test", Duration::from_millis(200), Duration::from_millis(5)), Err(Error::Timeout)));
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild survived the timeout");
    }

    #[test]
    fn a_run_by_deadline_accepts_nothing_that_finishes_after_it_and_kills_the_group() {
        // finding 1: one absolute deadline; a late finish is a timeout (never an answer), a held pipe is unread with no grace past it
        let marker = crate::testtmp::path(format!("ah-proc-by-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_file(&marker));
        let poll = Duration::from_millis(5);
        let t = Instant::now();
        let late = run_by(sh(&format!("(sleep 1; touch '{}') & sleep 0.4; echo late", marker.display())), "test", t + Duration::from_millis(150), poll);
        assert!(matches!(late, Err(Error::Timeout)), "{late:?}");
        assert!(t.elapsed() < Duration::from_millis(900), "{:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(1300));
        assert!(!marker.exists(), "the group was killed at the deadline");
        let ok = run_by(sh("echo fine"), "test", Instant::now() + Duration::from_secs(10), poll).unwrap();
        assert_eq!(String::from_utf8_lossy(&ok.stdout).trim(), "fine");
        let t = Instant::now();
        let held = run_by(sh("(exec sleep 30) & echo partial"), "test", t + Duration::from_millis(400), poll);
        assert!(matches!(held, Err(Error::Unread)), "{held:?}");
        assert!(t.elapsed() < Duration::from_millis(1500), "no read grace past the deadline: {:?}", t.elapsed());
        let spent = run_by(sh("echo never"), "test", Instant::now(), poll);
        assert!(matches!(spent, Err(Error::Timeout)), "an already-passed deadline accepts no run: {spent:?}");
    }

    #[test]
    fn the_registry_entry_is_gone_before_the_leader_is_reaped() {
        // the registry lock is held, so kill_group can reach neither its reap nor its return until it is released: while it blocks
        // the child is still an unreaped zombie (waitid sees it), and once it ends the entry is gone and the child is reaped
        let mut c = sh("sleep 30");
        c.process_group(0);
        let child = c.spawn().unwrap();
        let pid = child.id();
        let guard = {
            let mut g = running();
            g.push((pid, 0)); // token 0 is never issued
            g
        };
        let t = std::thread::spawn(move || {
            let mut child = child;
            kill_group(&mut child);
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(matches!(exited(pid), Ok(true)), "still unreaped while the registry removal waits");
        drop(guard);
        t.join().unwrap();
        assert!(!running().iter().any(|(p, _)| *p == pid), "entry removed");
        assert!(exited(pid).is_err(), "reaped after the removal");
    }

    #[test]
    fn a_leftover_process_holding_the_pipe_cannot_hang_the_caller() {
        // review finding 7: `reader.join()` waited for EOF, which a leftover process holding stdout never sends. The output is
        // awaited within the command's own timeout (as Node's spawnSync), never past it.
        let t = Instant::now();
        let r = run(sh("(exec sleep 30) & echo partial"), "test", Duration::from_secs(1), Duration::from_millis(5));
        assert!(matches!(r, Err(Error::Unread)), "{r:?}");
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    #[test]
    fn an_exit_is_observed_without_reaping_so_the_group_id_stays_reserved() {
        // P2-5: try_wait reaped the child before the leftover-group kill, freeing the pid for reuse
        let mut c = sh("exit 3");
        c.process_group(0);
        let mut child = c.spawn().unwrap();
        let pid = child.id();
        let t = Instant::now();
        while !exited(pid).unwrap() {
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: signal 0 only checks the pid exists.
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, 0) }, 0, "still a zombie: not reaped, pid reserved");
        assert_eq!(child.wait().unwrap().code(), Some(3), "the status survives to the reap");
    }

    #[test]
    fn a_leftover_is_killed_while_the_group_is_still_ours() {
        let marker = crate::testtmp::path(format!("ah-proc-left-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_file(&marker));
        let r = run(sh(&format!("(sleep 1; touch '{}') & echo x", marker.display())), "test", Duration::from_millis(300), Duration::from_millis(5));
        assert!(matches!(r, Err(Error::Unread)), "{r:?}");
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the leftover outlived the kill");
    }

    #[test]
    fn a_command_that_cannot_start_is_a_spawn_error() {
        assert!(matches!(run(Command::new("/nonexistent/helper"), "test", Duration::from_secs(1), Duration::from_millis(5)), Err(Error::Spawn(_))));
    }
}
