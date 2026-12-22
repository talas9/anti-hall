//! The identity of one process generation, read from the operating system: a pid number is reused once its process ends, so a pid
//! alone never names "that daemon". [`start`] (when the process began) and [`exe`] (its executable) bind it to one generation, and
//! [`signal_verified`] delivers a signal only to the generation a caller's check accepted.
//!
//! Linux: `/proc/<pid>/stat` field 22 (start time in clock ticks since boot), `/proc/<pid>/exe`, and a pidfd (`pidfd_open` +
//! `pidfd_send_signal`) so the process checked is the process signalled. macOS: `sysctl(KERN_PROC_PID)` start time in
//! microseconds, `proc_pidpath`; there is no process handle, so the check runs immediately before `kill(2)`. The window between the
//! two is not bounded in time (the thread can be descheduled in it), but a wrong signal also needs the verified daemon to exit AND
//! its pid to be handed out again inside that window.
// Discard triage (E3): a process that vanished, or whose data the system will not give, is the absent value (fail-safe: nothing is
// done to it).

use std::path::PathBuf;

/// When `pid` started, in an OS-specific unit that only ever compares equal for the same process generation (Linux: clock ticks
/// since boot; macOS: microseconds since the epoch). `None` when the process is gone or the system will not say.
#[cfg(target_os = "linux")]
pub fn start(pid: u32) -> Option<u64> {
    bsd(pid).map(|h| h.start)
}

/// When `pid` started, in an OS-specific unit that only ever compares equal for the same process generation (Linux: clock ticks
/// since boot; macOS: microseconds since the epoch). `None` when the process is gone or the system will not say.
#[cfg(target_os = "macos")]
pub fn start(pid: u32) -> Option<u64> {
    bsd(pid).map(|h| h.start)
}

/// No start time on other systems: generation identity cannot be established, so nothing is signalled.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn start(_pid: u32) -> Option<u64> {
    None
}

/// The parent of `pid`. `None` when the process is gone or the system will not say.
#[cfg(target_os = "linux")]
pub fn parent(pid: u32) -> Option<u32> {
    bsd(pid).map(|h| h.ppid)
}

/// The parent of `pid`. `None` when the process is gone or the system will not say.
#[cfg(target_os = "macos")]
pub fn parent(pid: u32) -> Option<u32> {
    bsd(pid).map(|h| h.ppid)
}

/// No parent lookup on other systems.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn parent(_pid: u32) -> Option<u32> {
    None
}

/// The executable `pid` runs, as the system reports it. `None` when the process is gone or the system will not say.
#[cfg(target_os = "linux")]
pub fn exe(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The executable `pid` runs, as the system reports it. `None` when the process is gone or the system will not say.
#[cfg(target_os = "macos")]
pub fn exe(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is a live, writable buffer of the length passed.
    let n = unsafe { libc::proc_pidpath(pid as libc::c_int, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let len = usize::try_from(n).ok().filter(|&len| len > 0)?;
    buf.get(..len).map(|path| PathBuf::from(std::ffi::OsStr::from_bytes(path)))
}

/// No executable path on other systems: generation identity cannot be established, so nothing is signalled.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn exe(_pid: u32) -> Option<PathBuf> {
    None
}

/// The parent and start time of `pid` from one system read. Both fields name the same generation.
/// `None` when the process is gone or the system will not say.
pub fn bsd(pid: u32) -> Option<Hop> {
    read_hop(pid).ok()
}

#[cfg(target_os = "linux")]
fn read_hop(pid: u32) -> Result<Hop, UnknownReason> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|e| match e.raw_os_error() {
        Some(libc::ENOENT | libc::ESRCH) => UnknownReason::Vanished,
        _ => UnknownReason::Unreadable,
    })?;
    crate::procwatch::table::parse_proc_stat(&text).map(|f| Hop { ppid: f.1, start: f.4 }).ok_or(UnknownReason::Unreadable)
}

/// KERN_PROC_PID is readable across user boundaries, including Terminal's root-owned login hop.
/// The SDK-backed shim extracts kinfo_proc fields without duplicating its platform-dependent layout.
#[cfg(target_os = "macos")]
fn read_hop(pid: u32) -> Result<Hop, UnknownReason> {
    unsafe extern "C" {
        fn ah_proc_hop(mib: *mut libc::c_int, count: libc::c_uint, ppid: *mut libc::pid_t, sec: *mut i64, usec: *mut i64) -> libc::c_int;
    }
    let pid = libc::pid_t::try_from(pid).map_err(|_| UnknownReason::Unreadable)?;
    let mut mib = [
        crate::defaults::num("mesh_identity.agent_ancestor_ctl_kern") as libc::c_int,
        crate::defaults::num("mesh_identity.agent_ancestor_kern_proc") as libc::c_int,
        crate::defaults::num("mesh_identity.agent_ancestor_kern_proc_pid") as libc::c_int,
        pid,
    ];
    let (mut ppid, mut sec, mut usec) = (0, 0, 0);
    // SAFETY: the MIB and all output pointers are live and writable with the C signature's types.
    let rc = unsafe { ah_proc_hop(mib.as_mut_ptr(), mib.len() as libc::c_uint, &mut ppid, &mut sec, &mut usec) };
    if rc != 0 {
        return Err(hop_error(rc));
    }
    let ppid = u32::try_from(ppid).map_err(|_| UnknownReason::Unreadable)?;
    let sec = u64::try_from(sec).map_err(|_| UnknownReason::Unreadable)?;
    let usec = u64::try_from(usec).map_err(|_| UnknownReason::Unreadable)?;
    let start = sec.checked_mul(1_000_000).and_then(|s| s.checked_add(usec)).ok_or(UnknownReason::Unreadable)?;
    Ok(Hop { ppid, start })
}

#[cfg(any(target_os = "macos", test))]
fn hop_error(errno: libc::c_int) -> UnknownReason {
    if errno == libc::ESRCH { UnknownReason::Vanished } else { UnknownReason::Unreadable }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_hop(_pid: u32) -> Result<Hop, UnknownReason> {
    Err(UnknownReason::Unreadable)
}

/// One hop of an ancestry walk: a process's parent and its start time (the generation, as [`start`] gives it), read together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hop {
    /// The parent process.
    pub ppid: u32,
    /// When the process started (see [`start`]).
    pub start: u64,
}

/// What the ancestry walk reads of one process to decide whether it is an agent harness. Every field is as the system reports it;
/// a field the system will not give is absent (a root-owned hop's arguments, an unsigned binary's team).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Probe {
    /// The resolved executable (`proc_pidpath` / `/proc/<pid>/exe`): for a native Claude install, its `versions/<version>` file.
    pub path: Option<String>,
    /// The path the process was started through (macOS `KERN_PROCARGS2` exec path), before symlinks: e.g. `~/.local/bin/claude`.
    pub exec_path: Option<String>,
    /// The first `mesh_identity.agent_ancestor_argv_count` arguments; for an npm install `argv[1]` is the package's script.
    pub argv: Vec<String>,
    /// The code-signing Team ID the kernel holds for the running process (macOS only).
    pub team: Option<String>,
    /// The signing identifier held by the kernel (macOS only).
    pub signing_id: Option<String>,
    /// Whether the kernel holds the running code's signature as valid (`csops` status, `primary_proof.cs_valid_flag`); absent when the
    /// system will not say (macOS only). A team and identifier alone do not say the signature still holds.
    pub cs_valid: Option<bool>,
}

/// Evidence that an ancestor is an agent harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentEvidence {
    /// Both the signing team and identifier are allowlisted.
    Signed,
    /// The resolved executable or exec path matches.
    Path,
    /// The program argument or an interpreter's script path matches.
    Argv,
}

/// Why ancestry could not establish that the caller is human.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownReason {
    /// The configured hop limit was reached before init/launchd.
    Depth,
    /// An existing ancestor's process information or executable and arguments could not be read.
    Unreadable,
    /// A generation changed or the parent started after its child.
    Reused,
    /// Process information disappeared during the walk.
    Vanished,
}

/// The ancestry verdict. Uncertainty denies agent-only identity impersonation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classification {
    /// An ancestor matched an agent harness.
    Agent(AgentEvidence),
    /// A fully readable chain reached init/launchd without matching.
    NotAgent,
    /// An incomplete chain cannot establish a human caller.
    Unknown(UnknownReason),
}

impl Classification {
    /// Fail closed when the ancestry cannot be established.
    pub fn is_agent(self) -> bool {
        !matches!(self, Self::NotAgent)
    }
}

/// Classify one process by executable paths, signing identity, and program/script arguments.
pub fn classify_process(p: &Probe) -> Classification {
    classify_process_with_case(p, crate::defaults::raw("mesh_identity.agent_ancestor_names_case_insensitive").as_bool() == Some(true))
}

fn classify_process_with_case(p: &Probe, case_insensitive: bool) -> Classification {
    let names = crate::defaults::list("mesh_identity.agent_ancestor_names");
    let patterns = crate::defaults::list("mesh_identity.agent_ancestor_path_patterns");
    let base = |s: &str| std::path::Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned());
    let path_matches = |s: &str| patterns.iter().any(|pat| s.contains(pat));
    let marks =
        |s: &str| base(s).is_some_and(|b| names.iter().any(|name| if case_insensitive { b.eq_ignore_ascii_case(name) } else { b == *name })) || path_matches(s);
    let signed =
        p.team.as_deref().zip(p.signing_id.as_deref()).is_some_and(|(team, id)| {
            crate::defaults::raw("mesh_identity.agent_ancestor_signing_ids").get(team).is_some_and(|ids| ids.strings().contains(&id))
        });
    if signed {
        Classification::Agent(AgentEvidence::Signed)
    } else if p.path.iter().chain(p.exec_path.iter()).any(|s| marks(s)) {
        Classification::Agent(AgentEvidence::Path)
    } else if p.argv.first().is_some_and(|s| marks(s)) || p.argv.iter().skip(1).any(|s| path_matches(s)) {
        Classification::Agent(AgentEvidence::Argv)
    } else {
        Classification::NotAgent
    }
}

/// Whether a process's readable identity matches a configured agent harness.
pub fn is_agent_process(p: &Probe) -> bool {
    classify_process(p).is_agent()
}

/// The live [`Probe`] of `pid`. `None` (the walk then counts it as an agent) when nothing about it can be read: on macOS when its
/// executable path cannot be (the system gives any process's path, so a miss is uncertainty); on Linux, where another user's
/// `/proc/<pid>/exe` needs ptrace access (a root `sshd`, `sudo` or `login` hop of a human's shell), when its arguments cannot be
/// read either.
pub fn probe(pid: u32) -> Option<Probe> {
    let path = exe(pid).map(|p| p.to_string_lossy().into_owned());
    if path.is_none() && cfg!(target_os = "macos") {
        return None;
    }
    let (exec_path, argv) = args(pid);
    if path.is_none() && exec_path.is_none() && argv.is_empty() {
        return None;
    }
    Some(Probe {
        path,
        exec_path,
        argv,
        team: signing_value(pid, "mesh_identity.agent_ancestor_cs_op_teamid"),
        signing_id: signing_value(pid, "mesh_identity.agent_ancestor_cs_op_identity"),
        cs_valid: signing_valid(pid),
    })
}

/// The value of the environment variable `name` that `pid` was STARTED with (macOS `KERN_PROCARGS2`: the environment block the
/// kernel copied at exec, after the arguments). Only that one variable is extracted and returned: nothing else of the block is kept.
/// It is the spawn environment, not what the process later set for itself; a process can still rewrite its own memory, so this
/// names what its spawner passed. `None` when unset, unreadable (another user's process) or not on macOS.
#[cfg(target_os = "macos")]
pub fn spawn_env(pid: u32, name: &str) -> Option<String> {
    parse_procargs2_env(&procargs2(pid)?, name)
}

/// What reading one variable of a process's spawn environment found. `Unreadable` is NOT `Unset`: a process that is gone, another
/// user's, or read on a system without the call says nothing about its host, while a readable block without the variable is a session
/// that really carries no marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnRead {
    /// The environment block could not be read (no such process, denied, unsupported system).
    Unreadable,
    /// The block was read and the variable is not in it.
    Unset,
    /// The block was read and holds the variable.
    Value(String),
}

/// [`spawn_env`] that tells an unreadable environment from an unset variable.
#[cfg(target_os = "macos")]
pub fn spawn_env_read(pid: u32, name: &str) -> SpawnRead {
    match procargs2(pid) {
        None => SpawnRead::Unreadable,
        Some(buf) => parse_procargs2_env(&buf, name).map_or(SpawnRead::Unset, SpawnRead::Value),
    }
}

/// No spawn environment outside macOS: always unreadable.
#[cfg(not(target_os = "macos"))]
pub fn spawn_env_read(_pid: u32, _name: &str) -> SpawnRead {
    SpawnRead::Unreadable
}

/// How a process was launched, read from ONE `KERN_PROCARGS2` block: the exec path the kernel recorded, EVERY argument (`argv[0]`
/// first, an empty argument kept), and which of the asked environment names were present at spawn (presence only, even with an empty
/// value; no value is kept). What a process later wrote over its own argument memory is what is read: a check on it hardens, it
/// does not prove.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    /// The exec path.
    pub exec: String,
    /// Every argument, `argv[0]` first.
    pub argv: Vec<String>,
    /// The asked environment names present in the spawn environment.
    pub env_present: Vec<String>,
}

/// [`Launch`] of `pid`, checking the spawn environment for `env_names`; `None` when the block cannot be read or parsed in full.
#[cfg(target_os = "macos")]
pub fn launch(pid: u32, env_names: &[String]) -> Option<Launch> {
    parse_launch(&procargs2(pid)?, env_names)
}

/// No launch block outside macOS.
#[cfg(not(target_os = "macos"))]
pub fn launch(_pid: u32, _env_names: &[String]) -> Option<Launch> {
    None
}

/// Whether the `NAME=value` entry `e` names `pattern`: the exact name, or, for a pattern ending in `*`, any name starting with the
/// rest (`DYLD_*`: every dyld variable). Presence only.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn env_name_matches(pattern: &str, e: &[u8]) -> bool {
    let Some(eq) = e.iter().position(|b| *b == b'=') else { return false };
    let Some(name) = e.get(..eq) else { return false };
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix.as_bytes()),
        None => name == pattern.as_bytes(),
    }
}

/// `KERN_PROCARGS2`: argc, the exec path, NUL padding, exactly `argc` arguments (empty ones kept), then the environment. A block
/// with fewer than `argc` arguments is `None` (never a shorter argv).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_launch(buf: &[u8], env_names: &[String]) -> Option<Launch> {
    let (argc, rest) = buf.split_first_chunk::<4>()?;
    let argc = usize::try_from(i32::from_ne_bytes(*argc)).ok()?;
    let mut parts = rest.split(|b| *b == 0);
    let exec = String::from_utf8_lossy(parts.by_ref().find(|a| !a.is_empty())?).into_owned();
    let mut parts = parts.skip_while(|a| a.is_empty());
    let argv: Vec<String> = parts.by_ref().take(argc).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    if argv.len() != argc {
        return None;
    }
    let mut env_present = Vec::new();
    // the arguments AND everything after them (the environment and the kernel's own strings past it): an empty argv[0] reads like
    // exec-path padding and shifts the parse by one, so the first environment entry would be taken for an argument; scanning the
    // arguments too keeps a shifted entry visible (a real argument shaped `NAME=value` with a denied name only refuses)
    for e in argv.iter().map(String::as_bytes).chain(parts.filter(|e| !e.is_empty())) {
        if let Some(n) = env_names.iter().find(|n| env_name_matches(n, e))
            && !env_present.contains(n)
        {
            env_present.push(n.clone());
        }
    }
    Some(Launch { exec, argv, env_present })
}

/// No spawn environment outside macOS (the Primary proof falls back to role resolution there).
#[cfg(not(target_os = "macos"))]
pub fn spawn_env(_pid: u32, _name: &str) -> Option<String> {
    None
}

/// Every live pid on the system (macOS `proc_listallpids`); `None` when the system will not say or not on macOS.
#[cfg(target_os = "macos")]
pub fn all_pids() -> Option<Vec<u32>> {
    // SAFETY: a null buffer asks only for the count.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut cap = usize::try_from(n).ok().filter(|&n| n > 0)? + crate::defaults::num("primary_proof.pid_list_slack") as usize;
    let (retries, growth) = (crate::defaults::num("primary_proof.pid_list_retries") as usize, crate::defaults::num("primary_proof.pid_list_growth") as usize);
    list_pids_growing(&mut cap, retries, growth, &mut |buf: &mut PidBuf| {
        let bytes = libc::c_int::try_from(std::mem::size_of_val(buf)).ok()?;
        // SAFETY: `buf` is a live, writable buffer of `bytes` bytes.
        usize::try_from(unsafe { libc::proc_listallpids(buf.as_mut_ptr().cast(), bytes) }).ok()
    })
}

/// The buffer a pid listing fills.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
type PidBuf = [libc::c_int];

/// Fill a buffer of `cap` pids with `list` (the number it wrote); a FULL buffer may have cut the list (processes started meanwhile),
/// so the buffer grows `growth` times (`primary_proof.pid_list_growth`) and the list is read again, at most `retries` more
/// times, then `None` (never a cut list).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn list_pids_growing(cap: &mut usize, retries: usize, growth: usize, list: &mut dyn FnMut(&mut PidBuf) -> Option<usize>) -> Option<Vec<u32>> {
    for _ in 0..=retries {
        let mut buf = vec![0 as libc::c_int; *cap];
        let got = list(&mut buf).filter(|&g| g > 0)?;
        if got < *cap {
            return Some(buf.into_iter().take(got).filter_map(|p| u32::try_from(p).ok()).filter(|p| *p > 0).collect());
        }
        *cap = cap.checked_mul(growth)?;
    }
    None
}

/// No pid list outside macOS.
#[cfg(not(target_os = "macos"))]
pub fn all_pids() -> Option<Vec<u32>> {
    None
}

/// The exec path and first `mesh_identity.agent_ancestor_argv_count` arguments of `pid` (`KERN_PROCARGS2`); empty when the system
/// will not say (another user's process).
#[cfg(target_os = "macos")]
fn args(pid: u32) -> (Option<String>, Vec<String>) {
    match procargs2(pid) {
        Some(buf) => parse_procargs2(&buf),
        None => (None, Vec::new()),
    }
}

/// The raw `KERN_PROCARGS2` block of `pid` (argc, exec path, arguments, then the spawn environment); `None` when unreadable.
#[cfg(target_os = "macos")]
fn procargs2(pid: u32) -> Option<Vec<u8>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut max: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>();
    // SAFETY: `mib` names a readable integer oid and `max` / `len` are live, writable and sized for it.
    let rc = unsafe { libc::sysctl(mib.as_mut_ptr(), 2, (&mut max as *mut libc::c_int).cast(), &mut len, std::ptr::null_mut(), 0) };
    let cap = (rc == 0).then_some(max).and_then(|m| usize::try_from(m).ok()).filter(|&m| m > 0)?;
    let mut buf = vec![0u8; cap];
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as libc::c_int];
    let mut len = buf.len();
    // SAFETY: `buf` is a live, writable buffer of the length passed in `len`.
    let rc = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 {
        return None;
    }
    buf.truncate(len);
    Some(buf)
}

/// The exec path and first arguments from `/proc/<pid>/cmdline` (Linux has no separate exec path).
#[cfg(target_os = "linux")]
fn args(pid: u32) -> (Option<String>, Vec<String>) {
    let n = crate::defaults::num("mesh_identity.agent_ancestor_argv_count") as usize;
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    (None, raw.split(|b| *b == 0).filter(|a| !a.is_empty()).take(n).map(|a| String::from_utf8_lossy(a).into_owned()).collect())
}

/// No arguments on other systems.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn args(_pid: u32) -> (Option<String>, Vec<String>) {
    (None, Vec::new())
}

/// `KERN_PROCARGS2` layout: a native-endian `int argc`, the exec path, NUL padding, then `argc` NUL-terminated arguments (the
/// environment follows and is never read).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_procargs2(buf: &[u8]) -> (Option<String>, Vec<String>) {
    let Some((argc, rest)) = buf.split_first_chunk::<4>() else { return (None, Vec::new()) };
    let argc = usize::try_from(i32::from_ne_bytes(*argc)).unwrap_or(0);
    let mut parts = rest.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned());
    let exec_path = parts.next();
    let n = argc.min(crate::defaults::num("mesh_identity.agent_ancestor_argv_count") as usize);
    (exec_path, parts.take(n).collect())
}

/// `KERN_PROCARGS2` layout after the arguments: the spawn environment as NUL-terminated `NAME=value` strings. Returns the value of
/// `name` only (the first occurrence, as `getenv` reads it); every other entry is skipped unread.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_procargs2_env(buf: &[u8], name: &str) -> Option<String> {
    let (argc, rest) = buf.split_first_chunk::<4>()?;
    let argc = usize::try_from(i32::from_ne_bytes(*argc)).ok()?;
    // the exec path, its NUL padding, then argc arguments; empty strings are padding only before the first argument
    let mut parts = rest.split(|b| *b == 0);
    parts.by_ref().find(|a| !a.is_empty())?;
    let mut seen = 0;
    let mut env = parts.skip_while(|a| a.is_empty()).skip_while(|_| {
        seen += 1;
        seen <= argc
    });
    let key = format!("{name}=");
    env.find_map(|e| e.strip_prefix(key.as_bytes())).map(|v| String::from_utf8_lossy(v).into_owned())
}

/// Whether the kernel holds `pid`'s code signature as valid (`csops` status operation and valid flag from `primary_proof.*`).
#[cfg(target_os = "macos")]
fn signing_valid(pid: u32) -> Option<bool> {
    unsafe extern "C" {
        fn csops(pid: libc::pid_t, ops: libc::c_uint, useraddr: *mut libc::c_void, usersize: libc::size_t) -> libc::c_int;
    }
    let mut flags: u32 = 0;
    let op = crate::defaults::num("primary_proof.cs_op_status") as libc::c_uint;
    // SAFETY: `flags` is a live, writable u32 and its exact size is passed.
    let rc = unsafe { csops(pid as libc::pid_t, op, (&mut flags as *mut u32).cast(), std::mem::size_of::<u32>()) };
    (rc == 0).then(|| flags & (crate::defaults::num("primary_proof.cs_valid_flag") as u32) != 0)
}

/// No code-signing status outside macOS.
#[cfg(not(target_os = "macos"))]
fn signing_valid(_pid: u32) -> Option<bool> {
    None
}

/// A signing value held by the kernel for `pid`, using the configured csops operation. Absent when unsigned or unreadable.
#[cfg(target_os = "macos")]
fn signing_value(pid: u32, operation: &str) -> Option<String> {
    unsafe extern "C" {
        fn csops(pid: libc::pid_t, ops: libc::c_uint, useraddr: *mut libc::c_void, usersize: libc::size_t) -> libc::c_int;
    }
    let mut buf = vec![0u8; crate::defaults::num("mesh_identity.agent_ancestor_cs_buf") as usize];
    let op = crate::defaults::num(operation) as libc::c_uint;
    // SAFETY: `buf` is a live, writable buffer of the length passed; csops writes at most that many bytes.
    let rc = unsafe { csops(pid as libc::pid_t, op, buf.as_mut_ptr().cast(), buf.len()) };
    // The kernel writes a blob header, followed by a NUL-terminated signing value.
    let header = crate::defaults::num("mesh_identity.agent_ancestor_cs_header_bytes") as usize;
    let id = (rc == 0).then(|| buf.get(header..)).flatten()?.split(|b| *b == 0).next()?;
    (!id.is_empty()).then(|| String::from_utf8_lossy(id).into_owned())
}

/// No code-signing identity outside macOS.
#[cfg(not(target_os = "macos"))]
fn signing_value(_pid: u32, _operation: &str) -> Option<String> {
    None
}

/// Whether an ancestor process of this one is an agent harness ([`is_agent_process`], at most `mesh_identity.agent_ancestor_depth`
/// parents up). `env -i` alone preserves ancestry. Detachment/reparenting to launchd escapes this check (V15, #1141). Tests run under whatever started them, so an
/// isolated process never reads the real ancestry (tests go through [`walk_ancestry`] / [`has_agent_ancestor`]).
pub fn agent_ancestor() -> bool {
    !crate::testkit::isolated() && live_agent_ancestor()
}

/// [`agent_ancestor`]'s full verdict (why an unknown walk is unknown: the command line tells the owner when the chain was only too
/// deep). An isolated test process reads no real ancestry and is [`Classification::NotAgent`].
pub fn agent_ancestry() -> Classification {
    if crate::testkit::isolated() {
        return Classification::NotAgent;
    }
    classify_ancestry_read(std::process::id(), &read_hop, &probe)
}

/// [`agent_ancestor`] for another process: whether an ancestor of `pid` (the sender of a daemon request, never the daemon itself)
/// is an agent harness. Unknown outcomes (vanished, unreadable, too deep) count as an agent (fail closed).
pub fn agent_ancestor_from(pid: u32) -> bool {
    !crate::testkit::isolated() && classify_ancestry_read(pid, &read_hop, &probe).is_agent()
}

/// The nearest agent-harness ancestor of `pid` as `(pid, start)`: the process an owner-force grant is bound to (the hook client
/// and the command a Bash tool runs share it; a subagent runs inside it). `None` when the walk finds none or cannot finish (fail
/// closed: no grant is minted or used without one). An isolated test process reads no real ancestry.
pub fn agent_anchor_from(pid: u32) -> Option<(u32, u64)> {
    if crate::testkit::isolated() {
        return None;
    }
    anchor_walk(pid, &|p| read_hop(p).ok(), &probe)
}

/// [`agent_anchor_from`] over injected lookups: the first ancestor (never `start` itself) that classifies as an agent harness,
/// with its start time, read the same way and guarded against pid reuse the same way as [`walk_ancestry`].
pub fn anchor_walk(start: u32, info: &dyn Fn(u32) -> Option<Hop>, probe: &dyn Fn(u32) -> Option<Probe>) -> Option<(u32, u64)> {
    let mut child = info(start)?;
    for _ in 0..crate::defaults::num("mesh_identity.agent_ancestor_depth") {
        let next = child.ppid;
        if next <= 1 {
            return None;
        }
        let before = info(next)?;
        if before.start > child.start {
            return None;
        }
        let seen = probe(next)?;
        if info(next)?.start != before.start {
            return None;
        }
        if matches!(classify_process(&seen), Classification::Agent(_)) {
            return Some((next, before.start));
        }
        child = before;
    }
    None
}

/// The real ancestry walk of this process, whatever the isolation (the live opt-in test asks it directly).
fn live_agent_ancestor() -> bool {
    classify_ancestry_read(std::process::id(), &read_hop, &probe).is_agent()
}

/// Walk the caller's ancestry and count each incomplete result by its reason. Reaching pid 1 is legitimate for a terminal or
/// daemon launched by init/launchd. A detached or reparented process also reaches it: the V15 residual is tracked in #1141.
pub fn classify_ancestry(start: u32, info: &dyn Fn(u32) -> Option<Hop>, probe: &dyn Fn(u32) -> Option<Probe>) -> Classification {
    classify_ancestry_read(start, &|pid| info(pid).ok_or(UnknownReason::Vanished), probe)
}

fn classify_ancestry_read(start: u32, info: &dyn Fn(u32) -> Result<Hop, UnknownReason>, probe: &dyn Fn(u32) -> Option<Probe>) -> Classification {
    let verdict = walk_classified(start, info, probe);
    if let Classification::Unknown(reason) = verdict {
        let label = match reason {
            UnknownReason::Depth => "depth",
            UnknownReason::Unreadable => "unreadable",
            UnknownReason::Reused => "reused",
            UnknownReason::Vanished => "vanished",
        };
        crate::metrics::bump("agent_ancestry_unknown", &[("reason", label)]);
    }
    verdict
}

fn walk_classified(start: u32, info: &dyn Fn(u32) -> Result<Hop, UnknownReason>, probe: &dyn Fn(u32) -> Option<Probe>) -> Classification {
    let mut child = match info(start) {
        Ok(hop) => hop,
        Err(reason) => return Classification::Unknown(reason),
    };
    for _ in 0..crate::defaults::num("mesh_identity.agent_ancestor_depth") {
        let next = child.ppid;
        if next == 1 {
            return Classification::NotAgent;
        }
        if next == 0 {
            return Classification::Unknown(UnknownReason::Vanished);
        }
        let before = match info(next) {
            Ok(hop) => hop,
            Err(reason) => return Classification::Unknown(reason),
        };
        if before.start > child.start {
            return Classification::Unknown(UnknownReason::Reused);
        }
        let seen = probe(next);
        let after = match info(next) {
            Ok(hop) => hop,
            Err(reason) => return Classification::Unknown(reason),
        };
        if after.start != before.start {
            return Classification::Unknown(UnknownReason::Reused);
        }
        let Some(seen) = seen else { return Classification::Unknown(UnknownReason::Unreadable) };
        let verdict = classify_process(&seen);
        if verdict.is_agent() {
            return verdict;
        }
        child = before;
    }
    match child.ppid {
        1 => Classification::NotAgent,
        0 => Classification::Unknown(UnknownReason::Vanished),
        _ => Classification::Unknown(UnknownReason::Depth),
    }
}

/// Compatibility wrapper for callers that only need the fail-closed agent decision.
pub fn walk_ancestry(start: u32, info: &dyn Fn(u32) -> Option<Hop>, probe: &dyn Fn(u32) -> Option<Probe>) -> bool {
    classify_ancestry(start, info, probe).is_agent()
}

/// [`walk_ancestry`] over parent and executable-path lookups without generation data.
pub fn has_agent_ancestor(start: u32, parent: &dyn Fn(u32) -> Option<u32>, name: &dyn Fn(u32) -> Option<String>) -> bool {
    walk_ancestry(start, &|p| parent(p).map(|ppid| Hop { ppid, start: 0 }), &|p| name(p).map(|n| Probe { path: Some(n), ..Probe::default() }))
}

/// Send `sig` to `pid` only when `verify` (run as late as possible) accepts it; true once delivered. On Linux the process is pinned
/// by a pidfd before `verify` runs, so the signal reaches the generation `verify` saw or none (`ESRCH` once it exited); on an old
/// kernel without pidfd (`ENOSYS`, before 5.3) it falls back to the macOS order; any other `pidfd_open` error declines.
#[cfg(target_os = "linux")]
pub fn signal_verified(pid: u32, sig: libc::c_int, verify: impl FnOnce() -> bool) -> bool {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: `pidfd_open` takes a pid and a flags word, and returns a new descriptor or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if fd < 0 {
        // ENOSYS (old kernel) is the only case with no pidfd to be had; ESRCH (gone) and any other failure decline the signal
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::ENOSYS) && verify_then_kill(pid, sig, verify);
    }
    // SAFETY: `fd` was just returned by pidfd_open and is owned by nothing else.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as std::os::fd::RawFd) };
    if !verify() {
        return false;
    }
    // SAFETY: a live pidfd, a signal number, no siginfo (the kernel fills the SI_USER default), no flags.
    unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), sig, std::ptr::null::<libc::siginfo_t>(), 0) == 0 }
}

/// Send `sig` to `pid` only when `verify` accepts it; true once delivered. No process handle exists here, so `verify` runs
/// immediately before `kill(2)` (see the module comment for the residual window).
#[cfg(not(target_os = "linux"))]
pub fn signal_verified(pid: u32, sig: libc::c_int, verify: impl FnOnce() -> bool) -> bool {
    verify_then_kill(pid, sig, verify)
}

fn verify_then_kill(pid: u32, sig: libc::c_int, verify: impl FnOnce() -> bool) -> bool {
    // SAFETY: `kill` takes plain integers and has no memory-safety preconditions; it runs only for a pid `verify` just accepted.
    verify() && unsafe { libc::kill(pid as libc::pid_t, sig) } == 0
}

/// A restrictive Code Mode marker found on a live agent ancestor. It grants no identity or owner rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmWorkerOrigin {
    /// The verified ancestor process generation.
    pub generation: (u32, u64),
    /// The marker the ancestor was launched with; callers validate it before any path or identity use.
    pub id: String,
    /// The session argument carried by that same agent generation, when readable.
    pub session: Option<String>,
}

/// Find an ancestor Code Mode marker independently of cwd, child environment, record TTL or engine restart.
/// Isolated tests never inspect real process ancestry.
pub fn cm_worker_origin_from(pid: u32) -> Option<CmWorkerOrigin> {
    if crate::testkit::isolated() || !crate::defaults::has("cm.env_worker") {
        return None;
    }
    cm_worker_origin_with(
        pid,
        &bsd,
        &|parent| {
            let mut evidence = probe(parent)?;
            if is_agent_process(&evidence) {
                // probe only retains the executable and script names. The UUID is a later CLI argument.
                evidence.argv = launch(parent, &[]).map(|l| l.argv).unwrap_or_default();
            }
            Some(evidence)
        },
        &spawn_env,
    )
}

/// Whether the process generation `ancestor` (pid, start) is a strict ancestor of `pid`, walking parents at most
/// `mesh_identity.agent_ancestor_depth` hops. Each hop must have started no later than its child, so a reused pid never matches.
/// Isolated tests never inspect real process ancestry.
pub fn is_ancestor_generation(pid: u32, ancestor: (u32, u64)) -> bool {
    !crate::testkit::isolated() && is_ancestor_generation_with(pid, ancestor, &bsd)
}

fn is_ancestor_generation_with(pid: u32, ancestor: (u32, u64), hop: &dyn Fn(u32) -> Option<Hop>) -> bool {
    let Some(mut child) = hop(pid) else { return false };
    let Some(depth) = crate::defaults::shipped("mesh_identity.agent_ancestor_depth").as_integer() else { return false };
    for _ in 0..depth.max(0) {
        let parent = child.ppid;
        if parent <= 1 {
            return false;
        }
        let Some(before) = hop(parent) else { return false };
        if before.start > child.start {
            return false;
        }
        if (parent, before.start) == ancestor {
            return true;
        }
        child = before;
    }
    false
}

fn cm_worker_origin_with(
    pid: u32,
    hop: &dyn Fn(u32) -> Option<Hop>,
    inspect: &dyn Fn(u32) -> Option<Probe>,
    env: &dyn Fn(u32, &str) -> Option<String>,
) -> Option<CmWorkerOrigin> {
    let mut child = hop(pid)?;
    let depth = crate::defaults::shipped("mesh_identity.agent_ancestor_depth").as_integer()?.max(0) as u64;
    let marker = crate::defaults::shipped("cm.env_worker").as_str()?;
    // an update starts on an older installed plugin, which has no such key: the worker is still recognized, only its session is unknown
    let flag = crate::defaults::shipped_if_present("cm.session_flag").and_then(|v| v.as_str());
    for _ in 0..depth {
        let parent = child.ppid;
        if parent <= 1 {
            return None;
        }
        let before = hop(parent)?;
        if before.start > child.start {
            return None;
        }
        let seen = inspect(parent)?;
        let worker = env(parent, marker).filter(|v| !v.is_empty());
        if hop(parent)?.start != before.start {
            return None;
        }
        if is_agent_process(&seen)
            && let Some(id) = worker
        {
            let session = flag.and_then(|flag| seen.argv.windows(2).find(|pair| pair[0] == flag).map(|pair| pair[1].clone()));
            return Some(CmWorkerOrigin { generation: (parent, before.start), id, session });
        }
        child = before;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_stable_start_and_its_own_executable() {
        let me = std::process::id();
        let s = start(me).expect("own start time");
        assert_eq!(start(me), Some(s), "the start time of one generation never changes");
        let exe_os = exe(me).expect("own executable");
        assert_eq!(std::fs::canonicalize(exe_os).unwrap(), std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap());
    }

    #[test]
    fn a_child_is_another_generation_and_a_rejected_check_signals_nothing() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        assert_ne!(start(pid), None);
        assert!(!signal_verified(pid, libc::SIGKILL, || false), "a rejected check must not signal");
        assert!(child.try_wait().unwrap().is_none(), "the child must still run");
        assert!(signal_verified(pid, libc::SIGKILL, || true));
        crate::discard::harmless(child.wait());
    }

    /// The spawn environment is read past exactly `argc` arguments (an empty argument included), only the named variable is
    /// returned, and an argument shaped like `NAME=value` is never mistaken for the environment.
    #[test]
    fn the_spawn_environment_is_read_after_the_arguments_and_only_the_named_variable() {
        let mut buf = 3i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/exec\0\0\0\0prog\0SID=from-argv\0\0TOKEN=secret\0SID=real\0SID=second\0\0\0");
        assert_eq!(parse_procargs2_env(&buf, "SID").as_deref(), Some("real"));
        assert_eq!(parse_procargs2_env(&buf, "TOKEN").as_deref(), Some("secret"));
        assert_eq!(parse_procargs2_env(&buf, "SI"), None, "a prefix of a name is not the name");
        assert_eq!(parse_procargs2_env(&buf, "MISSING"), None);
        assert_eq!(parse_procargs2_env(&buf[..2], "SID"), None, "a truncated block");
    }

    /// The full launch block: every argument (an empty one kept, an `X=y` argument never taken for the environment), presence of the
    /// asked names only (an empty value counts), a truncated block is unreadable.
    #[test]
    fn the_launch_block_keeps_every_argument_and_only_the_presence_of_asked_names() {
        let names = vec!["NODE_OPTIONS".to_string(), "ELECTRON_RUN_AS_NODE".to_string(), "NODE".to_string()];
        let mut buf = 4i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/exec\0\0\0prog\0\0NODE_OPTIONS=x\0script.js\0PATH=/bin\0ELECTRON_RUN_AS_NODE=\0NODE_OPTIONSX=1\0\0\0");
        let l = parse_launch(&buf, &names).unwrap();
        assert_eq!(l.exec, "/bin/exec");
        assert_eq!(l.argv, ["prog", "", "NODE_OPTIONS=x", "script.js"]);
        assert_eq!(l.env_present, ["NODE_OPTIONS", "ELECTRON_RUN_AS_NODE"], "an argument shaped NAME=value refuses too; a longer name is not the name");
        // Opus P1-A: an EMPTY argv[0] reads as padding, so the parse shifts by one and the first environment entry lands in argv; the
        // denied name in it is still found (and the shifted argv[0] is no longer the exec path, which the host shape pins)
        let mut shifted = 2i32.to_ne_bytes().to_vec();
        shifted.extend_from_slice(b"/bin/exec\0\0\0\0script.js\0ELECTRON_RUN_AS_NODE=1\0PATH=/bin\0\0");
        let l = parse_launch(&shifted, &names).unwrap();
        assert_eq!(l.argv, ["script.js", "ELECTRON_RUN_AS_NODE=1"], "the shifted parse");
        assert_eq!(l.env_present, ["ELECTRON_RUN_AS_NODE"], "the hidden variable is still denied");
        // a `*` entry matches by prefix (the dyld family), presence only
        let mut dyld = 1i32.to_ne_bytes().to_vec();
        dyld.extend_from_slice(b"/bin/exec\0prog\0PATH=/bin\0DYLD_INSERT_LIBRARIES=/tmp/x.dylib\0\0");
        let names = vec!["DYLD_*".to_string()];
        assert_eq!(parse_launch(&dyld, &names).unwrap().env_present, ["DYLD_*"]);
        let mut clean = 1i32.to_ne_bytes().to_vec();
        clean.extend_from_slice(b"/bin/exec\0prog\0PATH=/bin\0XDYLD_X=1\0\0");
        assert!(parse_launch(&clean, &names).unwrap().env_present.is_empty(), "a name that only contains the prefix");
        let mut short = 9i32.to_ne_bytes().to_vec();
        short.extend_from_slice(b"/bin/exec\0prog\0a\0");
        assert_eq!(parse_launch(&short, &names), None, "fewer arguments than argc");
        assert_eq!(parse_launch(&buf[..2], &names), None);
    }

    /// P3: a pid list that fills its whole buffer may be cut: it is read again into a bigger one, and never returned cut.
    #[test]
    fn a_full_pid_buffer_is_read_again_bigger_and_never_returned_cut() {
        let live: Vec<libc::c_int> = (1..=10).collect();
        let mut calls = 0;
        let mut list = |buf: &mut [libc::c_int]| {
            calls += 1;
            let n = buf.len().min(live.len());
            buf[..n].copy_from_slice(&live[..n]);
            Some(n)
        };
        let mut cap = 4;
        assert_eq!(list_pids_growing(&mut cap, 3, 2, &mut list), Some((1..=10).collect()), "4 -> 8 -> 16");
        assert_eq!((cap, calls), (16, 3));
        let mut cap = 4;
        assert_eq!(list_pids_growing(&mut cap, 1, 2, &mut |b: &mut [libc::c_int]| Some(b.len())), None, "always full: never a cut list");
        assert_eq!(list_pids_growing(&mut 4, 3, 2, &mut |_: &mut [libc::c_int]| None), None, "unreadable");
    }

    fn at(path: &str) -> Probe {
        Probe { path: Some(path.into()), ..Probe::default() }
    }

    /// #1165: a native Claude install resolves to `versions/<version>`, so its basename never names it; the versions directory, the
    /// exec path, an npm script argument, a Codex vendor binary or the signing team still do. A shell or terminal is none of these.
    #[test]
    fn agent_harness_installs_are_agents_and_shells_are_not() {
        crate::defaults::init().unwrap();
        let native = "/Users/u/.local/share/claude/versions/2.1.335";
        assert!(is_agent_process(&at(native)), "the native install's versions file");
        assert!(is_agent_process(&at("/home/u/.local/share/claude/versions/2.1.330")), "Linux native install");
        assert!(is_agent_process(&at("/opt/homebrew/Caskroom/claude-code/2.1.335/claude")), "Homebrew Claude by name");
        assert!(is_agent_process(&at("/opt/homebrew/Caskroom/codex/0.172.0/bin/codex")), "Homebrew Codex by name");
        let vendor = "/usr/local/lib/node_modules/@openai/codex/vendor/aarch64-apple-darwin/codex/codex";
        assert!(is_agent_process(&at(vendor)), "npm Codex's vendor binary");
        let symlinked = Probe { path: Some("/x/versions/2.1.335".into()), exec_path: Some("/Users/u/.local/bin/claude".into()), ..Probe::default() };
        assert!(is_agent_process(&symlinked), "started through the claude symlink (exec path)");
        let by_argv0 = Probe { path: Some("/x/2.1.335".into()), argv: vec!["claude".into(), "--resume".into()], ..Probe::default() };
        assert!(is_agent_process(&by_argv0), "argv[0] names the harness");
        let npm = Probe {
            path: Some("/opt/homebrew/Cellar/node/24.1.0/bin/node".into()),
            argv: vec!["node".into(), "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js".into()],
            ..Probe::default()
        };
        assert!(is_agent_process(&npm), "npm Claude: node running the package's script");
        let signed = Probe {
            path: Some("/somewhere/renamed".into()),
            team: Some("Q6L2SF6YDW".into()),
            signing_id: Some("com.anthropic.claude-code".into()),
            ..Probe::default()
        };
        assert!(is_agent_process(&signed), "the Claude Code signing identity, whatever the file is called");
        for human in ["/bin/zsh", "/bin/bash", "/usr/bin/login", "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal"] {
            assert!(!is_agent_process(&Probe { argv: vec![human.into(), "-l".into()], team: None, ..at(human) }), "{human} is not an agent");
        }
        let node_script = Probe { path: Some("/usr/bin/node".into()), argv: vec!["node".into(), "server.js".into()], ..Probe::default() };
        assert!(!is_agent_process(&node_script), "an ordinary node program is not an agent");
        let other_team = Probe { path: Some("/Applications/X.app/Contents/MacOS/X".into()), team: Some("QNDR7XSFV7".into()), ..Probe::default() };
        assert!(!is_agent_process(&other_team), "another vendor's signed app is not an agent");
    }

    /// The walk over hops: a native-install ancestor two levels up is found under an empty environment; a hop replaced while it was
    /// probed (pid reuse) or whose path cannot be read counts as an agent (fail-closed); a clean chain is human.
    #[test]
    fn the_walk_finds_a_versions_dir_ancestor_and_fails_closed() {
        crate::defaults::init().unwrap();
        // 100 (env -i engine) <- 90 (zsh) <- 80 (claude, native) <- 70 (Terminal) <- 1
        let hop = |p: u32| match p {
            100 => Some(Hop { ppid: 90, start: 5 }),
            90 => Some(Hop { ppid: 80, start: 4 }),
            80 => Some(Hop { ppid: 70, start: 3 }),
            70 => Some(Hop { ppid: 1, start: 2 }),
            _ => None,
        };
        let native = |p: u32| {
            Some(at(if p == 80 {
                "/Users/u/.local/share/claude/versions/2.1.335"
            } else if p == 90 {
                "/bin/zsh"
            } else {
                "/bin/launchd-child"
            }))
        };
        assert!(walk_ancestry(100, &hop, &native));
        let clean = |p: u32| Some(at(if p == 80 { "/bin/zsh" } else { "/usr/bin/login" }));
        assert!(!walk_ancestry(100, &hop, &clean), "a terminal chain is human");
        let unreadable = |p: u32| if p == 80 { None } else { Some(at("/bin/zsh")) };
        assert!(walk_ancestry(100, &hop, &unreadable), "an unreadable live ancestor counts as an agent");
        // Linux: a root hop's executable is unreadable to the user, its arguments are not
        let root_hop = |p: u32| Some(if p == 80 { Probe { argv: vec!["sshd: u [priv]".into()], ..Probe::default() } } else { at("/bin/bash") });
        assert!(!walk_ancestry(100, &hop, &root_hop), "a root sshd hop read by its arguments only is human");
        let flips = std::cell::Cell::new(0u64);
        let reused = |p: u32| {
            if p == 80 {
                flips.set(flips.get() + 1);
            }
            hop(p).map(|h| if p == 80 { Hop { start: flips.get(), ..h } } else { h })
        };
        assert!(walk_ancestry(100, &reused, &clean), "a hop whose start time changed while probed counts as an agent");
        assert_eq!(classify_ancestry(100, &|_| None, &native), Classification::Unknown(UnknownReason::Vanished));
    }

    #[test]
    fn signing_requires_both_team_and_cli_identifier() {
        crate::defaults::init().unwrap();
        for (team, id) in [("Q6L2SF6YDW", "com.anthropic.claude-code"), ("2DC432GLL2", "codex"), ("2DC432GLL2", "com.openai.codex")] {
            let signed = Probe { team: Some(team.into()), signing_id: Some(id.into()), ..at("/renamed/program") };
            assert_eq!(classify_process(&signed), Classification::Agent(AgentEvidence::Signed));
        }
        for (team, id) in [
            ("Q6L2SF6YDW", Some("com.anthropic.claudefordesktop")),
            ("Q6L2SF6YDW", None),
            ("2DC432GLL2", Some("com.openai.desktop")),
            ("other-team", Some("com.anthropic.claude-code")),
        ] {
            let other = Probe { team: Some(team.into()), signing_id: id.map(str::to_string), ..at("/renamed/program") };
            assert_eq!(classify_process(&other), Classification::NotAgent, "{team} {id:?}");
        }
    }

    #[test]
    fn configured_basename_case_matching() {
        crate::defaults::init().unwrap();
        assert_eq!(crate::defaults::raw("mesh_identity.agent_ancestor_names_case_insensitive").as_bool(), Some(true));
        let desktop = at("/Applications/Codex.app/Contents/MacOS/Codex");
        assert_eq!(classify_process(&desktop), Classification::Agent(AgentEvidence::Path));
        assert_eq!(classify_process_with_case(&desktop, false), Classification::NotAgent);
        assert_eq!(classify_process_with_case(&at("/usr/bin/codex"), false), Classification::Agent(AgentEvidence::Path));
        assert_eq!(classify_process(&at("/x/CLAUDE/versions/2.1.335")), Classification::NotAgent);
        let signing_case = Probe { team: Some("2DC432GLL2".into()), signing_id: Some("COM.OPENAI.CODEX".into()), ..at("/renamed/program") };
        assert_eq!(classify_process(&signing_case), Classification::NotAgent);
    }

    #[test]
    fn alive_but_unreadable_hop_is_unreadable() {
        crate::defaults::init().unwrap();
        assert_eq!(hop_error(libc::EPERM), UnknownReason::Unreadable);
        assert_eq!(hop_error(libc::EACCES), UnknownReason::Unreadable);
        assert_eq!(hop_error(libc::ESRCH), UnknownReason::Vanished);
        let clean = |_: u32| Some(at("/bin/zsh"));
        let unreadable = |pid: u32| if pid == 100 { Ok(Hop { ppid: 90, start: 5 }) } else { Err(hop_error(libc::EPERM)) };
        assert_eq!(classify_ancestry_read(100, &unreadable, &clean), Classification::Unknown(UnknownReason::Unreadable));
        let after = std::cell::Cell::new(false);
        let unreadable_after = |pid: u32| match pid {
            100 => Ok(Hop { ppid: 90, start: 5 }),
            90 if !after.replace(true) => Ok(Hop { ppid: 1, start: 4 }),
            _ => Err(hop_error(libc::EPERM)),
        };
        assert_eq!(classify_ancestry_read(100, &unreadable_after, &clean), Classification::Unknown(UnknownReason::Unreadable));
        assert_eq!(classify_ancestry_read(100, &|_| Err(hop_error(libc::EPERM)), &clean), Classification::Unknown(UnknownReason::Unreadable));
    }

    /// Reads root-owned processes through the same probe used by the live ancestry walk.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_root_hops_are_readable() {
        crate::defaults::init().unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u64;
        let launchd = bsd(1).expect("root launchd must be readable");
        assert_eq!(launchd.ppid, 0);
        assert!((1..=now).contains(&launchd.start));
        assert_eq!(read_hop(i32::MAX as u32), Err(UnknownReason::Vanished), "zero-length sysctl result is a vanished pid");
        let out = std::process::Command::new("/bin/ps").args(["-axo", "pid=,uid=,comm="]).output().unwrap();
        assert!(out.status.success());
        for row in String::from_utf8_lossy(&out.stdout).lines() {
            let mut fields = row.split_whitespace();
            let (Some(pid), Some("0"), Some("/usr/bin/login")) = (fields.next(), fields.next(), fields.next()) else { continue };
            let pid = pid.parse().unwrap();
            let login = bsd(pid).expect("live root login must be readable");
            assert!(login.ppid > 0 && login.ppid != pid);
            assert!((launchd.start..=now).contains(&login.start));
        }
    }

    /// Opt-in owner proof: run the test binary directly from a plain owner Terminal shell.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "live: run directly from an owner Terminal shell, outside an agent harness"]
    fn live_owner_terminal_chain_is_not_agent() {
        crate::defaults::init().unwrap();
        assert_eq!(classify_ancestry_read(std::process::id(), &read_hop, &probe), Classification::NotAgent);
    }

    #[test]
    fn an_argument_basename_does_not_name_the_program() {
        crate::defaults::init().unwrap();
        for (program, argument) in [("ssh", "codex"), ("nvim", "/Users/u/notes/claude")] {
            let p = Probe { argv: vec![program.into(), argument.into()], ..at(&format!("/usr/bin/{program}")) };
            assert_eq!(classify_process(&p), Classification::NotAgent);
        }
        let script = Probe { argv: vec!["node".into(), "/x/@openai/codex/bin/codex.js".into()], ..at("/usr/bin/node") };
        assert_eq!(classify_process(&script), Classification::Agent(AgentEvidence::Argv));
    }

    #[test]
    fn depth_exhaustion_and_vanished_hops_fail_closed() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        assert!(crate::metrics::is_registered("agent_ancestry_unknown"));
        let depth = crate::defaults::num("mesh_identity.agent_ancestor_depth") as u32;
        let clean = |_: u32| Some(at("/bin/zsh"));
        let reads = std::cell::Cell::new(0u32);
        let deeper = |p: u32| {
            reads.set(reads.get().max(p));
            Some(Hop { ppid: p + 1, start: 0 })
        };
        let verdict = classify_ancestry(2, &deeper, &clean);
        assert_eq!(verdict, Classification::Unknown(UnknownReason::Depth));
        assert!(verdict.is_agent());
        assert_eq!(reads.get(), depth + 2, "only the configured ancestors are read");
        let gone = |p: u32| (p == 100).then_some(Hop { ppid: 90, start: 5 });
        assert_eq!(classify_ancestry(100, &gone, &clean), Classification::Unknown(UnknownReason::Vanished));
        assert!(walk_ancestry(100, &gone, &clean));
        let vanishes_after_probe = std::cell::Cell::new(false);
        let gone_after = |p: u32| match p {
            100 => Some(Hop { ppid: 90, start: 5 }),
            90 if !vanishes_after_probe.replace(true) => Some(Hop { ppid: 1, start: 4 }),
            _ => None,
        };
        assert_eq!(classify_ancestry(100, &gone_after, &clean), Classification::Unknown(UnknownReason::Vanished));
        let unreadable = |p: u32| Some(Hop { ppid: if p == 100 { 90 } else { 1 }, start: 0 });
        assert_eq!(classify_ancestry(100, &unreadable, &|_| None), Classification::Unknown(UnknownReason::Unreadable));
        assert_eq!(crate::metrics::bumped_on_this_thread("agent_ancestry_unknown", &[("reason", "depth")]), 1);
        assert_eq!(crate::metrics::bumped_on_this_thread("agent_ancestry_unknown", &[("reason", "vanished")]), 3);
        assert_eq!(crate::metrics::bumped_on_this_thread("agent_ancestry_unknown", &[("reason", "unreadable")]), 1);
    }

    #[test]
    fn a_parent_must_not_start_after_its_child_and_pid_one_is_human() {
        crate::defaults::init().unwrap();
        crate::metrics::reset_this_thread();
        let clean = |_: u32| Some(at("/bin/zsh"));
        let newer = |p: u32| Some(Hop { ppid: if p == 100 { 90 } else { 1 }, start: if p == 100 { 5 } else { 6 } });
        assert_eq!(classify_ancestry(100, &newer, &clean), Classification::Unknown(UnknownReason::Reused));
        assert_eq!(crate::metrics::bumped_on_this_thread("agent_ancestry_unknown", &[("reason", "reused")]), 1);
        let root = |_: u32| Some(Hop { ppid: 1, start: 5 });
        assert_eq!(classify_ancestry(100, &root, &clean), Classification::NotAgent);
        let no_parent = |_: u32| Some(Hop { ppid: 0, start: 5 });
        assert_eq!(classify_ancestry(100, &no_parent, &clean), Classification::Unknown(UnknownReason::Vanished));
        let depth = crate::defaults::num("mesh_identity.agent_ancestor_depth") as u32;
        let exact = |p: u32| Some(Hop { ppid: if p == depth + 2 { 1 } else { p + 1 }, start: 0 });
        assert_eq!(classify_ancestry(2, &exact, &clean), Classification::NotAgent, "pid1 at the depth boundary is conclusive");
    }

    /// Opt-in live proof (#1165): run from an agent session (`cargo test -p ah-core -- --ignored procid::tests::live_env_i`), it
    /// re-runs this test binary under `env -i` (no agent marker survives) on [`live_env_i_child`], whose real ancestry walk must find
    /// the agent harness above it.
    #[test]
    #[ignore = "live: run from inside a Claude Code or Codex session"]
    fn live_env_i_caller_under_an_agent_is_an_agent() {
        let root = crate::repo::root().join("../plugins/anti-hall");
        let dir = crate::testkit::TempDir::new("procid-live-env-i");
        let out = std::process::Command::new("/usr/bin/env")
            .arg("-i")
            .arg(format!("AH_ENGINE_PLUGIN_ROOT={}", root.display()))
            .arg(format!("AH_ENGINE_DIR={}", dir.0.display()))
            .arg(format!("HOME={}", dir.0.display()))
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "procid::tests::live_env_i_child", "--nocapture", "--test-threads=1"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "the env -i child was not detected as an agent:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The child of [`live_env_i_caller_under_an_agent_is_an_agent`]; ignored so a plain run never reaches it.
    #[test]
    #[ignore = "run only as the child of live_env_i_caller_under_an_agent_is_an_agent"]
    fn live_env_i_child() {
        crate::defaults::init().unwrap();
        assert!(std::env::vars_os().all(|(k, _)| k != "CLAUDECODE" && k != "CODEX_THREAD_ID"), "not an env -i child");
        assert!(live_agent_ancestor(), "the real ancestry walk found no agent harness");
    }

    /// Owner force (review P2): the anchor walk over injected hops. The anchor is the nearest ancestor (never the start process
    /// itself) that classifies as an agent harness, with its start time; a reused pid (a parent that started after its child, or a
    /// start time that changes between the two reads), a probe that returns nothing, pid 1, and the depth limit all give no anchor.
    #[test]
    fn anchor_walk_finds_the_nearest_agent_ancestor_and_fails_closed() {
        use std::collections::HashMap;
        crate::defaults::init().unwrap();
        let hop = |ppid: u32, start: u64| Hop { ppid, start };
        let shell = || Some(at("/bin/zsh"));
        let claude = || Some(at("/Users/u/.local/share/claude/versions/2.1.335"));
        // 300 (the hook client) -> 200 (a shell) -> 100 (claude) -> 1
        let hops: HashMap<u32, Hop> = HashMap::from([(300, hop(200, 30)), (200, hop(100, 20)), (100, hop(1, 10))]);
        let info = |p: u32| hops.get(&p).copied();
        let probe = |p: u32| if p == 100 { claude() } else { shell() };
        assert_eq!(anchor_walk(300, &info, &probe), Some((100, 10)), "an agent two hops up, with its start time");
        assert_eq!(anchor_walk(100, &info, &probe), None, "the start process itself never counts, and pid 1 ends the walk");
        assert_eq!(anchor_walk(999, &info, &probe), None, "the start process cannot be read");
        // a reused pid: the parent started after its child
        let reused: HashMap<u32, Hop> = HashMap::from([(300, hop(200, 30)), (200, hop(100, 40)), (100, hop(1, 10))]);
        assert_eq!(anchor_walk(300, &|p| reused.get(&p).copied(), &probe), None, "a parent younger than its child");
        // a reused pid between the two reads of one hop (it died and its pid was given to a new process while it was probed)
        let reads = std::cell::Cell::new(0u32);
        let racing = |p: u32| {
            if p == 100 {
                reads.set(reads.get() + 1);
                return Some(hop(1, if reads.get() >= 2 { 11 } else { 10 }));
            }
            hops.get(&p).copied()
        };
        assert_eq!(anchor_walk(300, &racing, &probe), None, "the start time changed between the reads");
        // a probe that returns nothing for a hop on the way
        assert_eq!(anchor_walk(300, &info, &|p| if p == 200 { None } else { probe(p) }), None, "an unreadable hop");
        assert_eq!(anchor_walk(300, &info, &|_| shell()), None, "no agent up to pid 1");
        // the depth limit: a chain longer than mesh_identity.agent_ancestor_depth with the agent past it
        let depth = crate::defaults::num("mesh_identity.agent_ancestor_depth") as u32;
        let top = 1000 + depth + 1;
        let long: HashMap<u32, Hop> = (1000..=top).map(|p| (p, hop(if p == top { 1 } else { p + 1 }, u64::from(5000 - p)))).collect();
        let agent_at = |n: u32| move |p: u32| if p == n { claude() } else { shell() };
        assert_eq!(anchor_walk(1000, &|p| long.get(&p).copied(), &agent_at(top)), None, "the agent lies past the depth limit");
        assert_eq!(
            anchor_walk(1000, &|p| long.get(&p).copied(), &agent_at(1000 + depth)),
            Some((1000 + depth, u64::from(5000 - 1000 - depth))),
            "the last hop within the limit"
        );
    }
}

#[cfg(test)]
mod cm_origin_tests {
    use super::*;

    #[test]
    fn worker_origin_survives_a_child_environment_change_and_binds_generation() {
        crate::defaults::init().unwrap();
        let hop = |pid| match pid {
            300 => Some(Hop { ppid: 200, start: 300 }),
            200 => Some(Hop { ppid: 100, start: 200 }),
            100 => Some(Hop { ppid: 1, start: 100 }),
            _ => None,
        };
        let probe = |pid| {
            Some(Probe {
                path: Some(if pid == 100 { "/Users/u/.local/share/claude/versions/2.1.335" } else { "/bin/sh" }.into()),
                argv: if pid == 100 { vec!["claude".into(), "--session-id".into(), "original-session".into()] } else { vec!["sh".into()] },
                ..Probe::default()
            })
        };
        let env = |pid, _: &str| (pid == 100).then(|| "worker-marker".to_string());
        let origin = cm_worker_origin_with(300, &hop, &probe, &env).unwrap();
        assert_eq!(origin.generation, (100, 100));
        assert_eq!(origin.id, "worker-marker");
        assert_eq!(origin.session.as_deref(), Some("original-session"));
        assert!(cm_worker_origin_with(300, &hop, &probe, &|_, _| None).is_none());
        let calls = std::cell::Cell::new(0);
        let reused = |pid| {
            let mut h = hop(pid)?;
            if pid == 100 {
                calls.set(calls.get() + 1);
                if calls.get() > 1 {
                    h.start += 1;
                }
            }
            Some(h)
        };
        assert!(cm_worker_origin_with(300, &reused, &probe, &env).is_none());
    }
}
