//! The daemon and the state directory: is a daemon up, hung, stale, crash-looping or duplicated, and can the engine keep state
//! (does the directory exist, is it a directory, writable, owned by the user, on a disk with room, on a sane filesystem,
//! holding real databases). Nothing here writes: writability comes from `access(2)` and `statvfs(3)`, a full disk from the free
//! block and inode counts, so a plain `doctor` stays read-only.
use super::{Doc, Fix, facts};
use crate::checks::guardkit::text::js_trim;
use crate::defaults;
use crate::health;
use crate::paths;
use crate::procwatch::host::{Host, RealHost, env_get};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Why the state directory cannot be used, from an OS error.
#[derive(Debug, PartialEq, Eq)]
pub enum IoClass {
    /// A path component is a file (ENOTDIR).
    NotADirectory,
    /// No space on the device (ENOSPC, EDQUOT).
    DiskFull,
    /// Read-only file system or permission denied (EROFS, EACCES, EPERM).
    NotWritable,
    /// Anything else.
    Other,
}

/// Classify an I/O error the way the doctor words it.
pub fn classify_io(e: &std::io::Error) -> IoClass {
    match e.raw_os_error() {
        Some(c) if c == libc::ENOTDIR => IoClass::NotADirectory,
        Some(c) if c == libc::ENOSPC || c == libc::EDQUOT => IoClass::DiskFull,
        Some(c) if c == libc::EROFS || c == libc::EACCES || c == libc::EPERM => IoClass::NotWritable,
        _ => IoClass::Other,
    }
}

fn writable(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(p.as_os_str().as_bytes())
        // SAFETY: the path is NUL-terminated; `access` only reads it.
        .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
}

/// The nearest existing ancestor of `p` that is not a directory (the file sitting where a directory should be).
fn file_in_the_way(p: &Path) -> Option<PathBuf> {
    p.ancestors().find(|a| std::fs::metadata(a).is_ok_and(|m| !m.is_dir())).map(Path::to_path_buf)
}

/// True when `release` (the kernel's version text) is a WSL kernel.
pub fn is_wsl(release: &str) -> bool {
    let lower = release.to_lowercase();
    defaults::list("doctor.wsl_markers").iter().any(|m| lower.contains(m))
}

/// True when `dir` is on a Windows drive mounted into WSL (`/mnt/c/...`).
pub fn on_windows_mount(dir: &Path) -> Option<String> {
    let re = crate::checks::lit_re(defaults::text("doctor.wsl_mount_re"));
    re.find(&dir.to_string_lossy()).map(|m| m.as_str().trim_end_matches('/').to_string())
}

fn mb(bytes: u64) -> u64 {
    bytes / defaults::num("doctor.mb")
}

/// ST-01..09.
pub fn state_section(doc: &mut Doc, fixes: &mut Vec<Fix>, uid: u32) {
    doc.head(defaults::text("doctor_msg.head_state"));
    let dir = paths::dir();
    let shown = dir.display().to_string();
    match std::fs::metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(f) = file_in_the_way(&dir) {
                doc.bad(defaults::render("doctor_msg.state_not_dir", &[("path", &f.display()), ("err", &defaults::text("doctor_msg.enotdir"))]));
                return;
            }
            let parent = dir.ancestors().skip(1).find(|a| a.is_dir());
            match parent {
                Some(p) if writable(p) => {
                    doc.infol(defaults::render("doctor_msg.state_missing", &[("dir", &shown)]));
                    fixes.push(Fix::Mkdir(dir));
                }
                Some(p) => doc.bad(defaults::render(
                    "doctor_msg.state_uncreatable",
                    &[("dir", &shown), ("err", &defaults::render("doctor_msg.no_write_in", &[("parent", &p.display())]))],
                )),
                None => doc.bad(defaults::render("doctor_msg.state_uncreatable", &[("dir", &shown), ("err", &defaults::text("doctor_msg.no_parent"))])),
            }
            return;
        }
        Err(e) if classify_io(&e) == IoClass::NotADirectory => {
            let f = file_in_the_way(&dir).unwrap_or_else(|| dir.clone());
            doc.bad(defaults::render("doctor_msg.state_not_dir", &[("path", &f.display()), ("err", &e)]));
            return;
        }
        Err(e) => {
            doc.bad(defaults::render("doctor_msg.state_unwritable", &[("dir", &shown), ("err", &e)]));
            return;
        }
        Ok(m) if !m.is_dir() => {
            doc.bad(defaults::render("doctor_msg.state_not_dir", &[("path", &shown), ("err", &defaults::text("doctor_msg.enotdir"))]));
            return;
        }
        Ok(m) => {
            if m.uid() != uid {
                doc.bad(defaults::render("doctor_msg.state_owner", &[("dir", &shown), ("owner", &m.uid()), ("uid", &uid)]));
                return;
            }
            let mode = m.permissions().mode() & defaults::num("doctor.mode_mask") as u32;
            if mode & defaults::num("doctor.others_mask") as u32 != 0 {
                doc.warnl(defaults::render("doctor_msg.state_open", &[("dir", &shown), ("mode", &format!("{mode:o}"))]));
                fixes.push(Fix::Private(dir.clone()));
            }
        }
    }
    let mut ok = true;
    if !writable(&dir) {
        ok = false;
        doc.bad(defaults::render("doctor_msg.state_unwritable", &[("dir", &shown), ("err", &defaults::text("doctor_msg.no_write"))]));
    }
    ok &= space(doc, &dir);
    if let Some(mount) = std::fs::read_to_string(defaults::text("doctor.proc_version")).ok().filter(|r| is_wsl(r)).and_then(|_| on_windows_mount(&dir)) {
        ok = false;
        doc.warnl(defaults::render("doctor_msg.state_windows_mount", &[("dir", &shown), ("mount", &mount)]));
    }
    let sock = paths::socket();
    if let Some(private) = sock.parent().filter(|p| *p != dir.as_path())
        && let Ok(m) = std::fs::metadata(private)
        && m.uid() != uid
    {
        ok = false;
        doc.bad(defaults::render("doctor_msg.private_dir_owner", &[("dir", &private.display()), ("owner", &m.uid())]));
    }
    for name in defaults::list("doctor.db_files") {
        let p = dir.join(name);
        let Ok(mut f) = std::fs::File::open(&p) else { continue };
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        let magic = defaults::text("doctor.sqlite_magic");
        let mut head = vec![0u8; magic.len()];
        let read = std::io::Read::read(&mut f, &mut head).unwrap_or(0);
        if size > 0 && head[..read] != *magic.as_bytes() {
            ok = false;
            doc.bad(defaults::render("doctor_msg.db_bad", &[("file", &p.display())]));
        }
    }
    if ok {
        doc.ok(defaults::render("doctor_msg.state_ok", &[("dir", &shown)]));
    }
}

/// ST-04 and ST-04b from the free space and inode counts of the volume holding `dir`.
fn space(doc: &mut Doc, dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Some(free) = facts::free_bytes(dir) else { return true };
    let inodes_gone = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok().is_some_and(|c| {
        // SAFETY: `statvfs` is plain data, all zeroes is valid; the call fills it and reads only the NUL-terminated path.
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is NUL-terminated and `s` is writable.
        unsafe { libc::statvfs(c.as_ptr(), &mut s) == 0 && s.f_files > 0 && s.f_favail == 0 }
    });
    let min = defaults::num("doctor.min_free_mb");
    if free == 0 || inodes_gone {
        doc.bad(defaults::render("doctor_msg.state_disk_full", &[("dir", &dir.display()), ("free_mb", &mb(free))]));
        false
    } else if mb(free) < min {
        doc.warnl(defaults::render("doctor_msg.state_low_space", &[("dir", &dir.display()), ("free_mb", &mb(free)), ("min_mb", &min)]));
        false
    } else {
        true
    }
}

/// The pid a lock or marker file names, if any.
fn file_pid(p: &Path) -> Option<u32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok().filter(|p| *p != 0)
}

/// True when another process holds the daemon's lock (a shared `flock` attempt fails).
fn lock_held(lock: &Path) -> bool {
    use std::os::unix::io::AsRawFd;
    let Ok(f) = std::fs::File::open(lock) else { return false };
    // SAFETY: `f` is an open file owned by this scope; `flock` takes the descriptor and a flag only.
    let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) };
    rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
}

/// A stale pid file: the process is gone (info) or is another program now (warn, and nothing is ever signalled).
fn stale_pid(doc: &mut Doc, file: &Path) {
    let Some(pid) = file_pid(file) else { return };
    if !health::pid_alive(pid) {
        doc.infol(defaults::render("doctor_msg.pid_gone", &[("file", &file.display()), ("pid", &pid)]));
    } else if !health::pid_is_engine(pid) {
        let cmd: String = health::process_command(pid).trim().chars().take(defaults::num("doctor.why_max") as usize).collect();
        doc.warnl(defaults::render("doctor_msg.pid_reused", &[("file", &file.display()), ("pid", &pid), ("cmd", &cmd)]));
    }
}

/// The pids of daemons this state directory's own event log says started (`start` events: "v<version> pid <n> ...").
pub fn logged_daemon_pids() -> Vec<u32> {
    let re = crate::checks::lit_re(defaults::text("doctor.start_pid_re"));
    let kind = defaults::text("doctor.start_event");
    let mut pids: Vec<u32> = Vec::new();
    for e in health::events().iter().rev().filter(|e| e.kind == kind).take(defaults::num("doctor.max_daemon_probes") as usize) {
        if let Some(p) = re.captures(&e.detail).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse().ok())
            && !pids.contains(&p)
        {
            pids.push(p);
        }
    }
    pids
}

/// The daemons among `logged` (pids that started in this state directory) that are still running as engines but are not the
/// legitimate one (the process that answers or holds the lock). Only this directory's own log counts, so a daemon of another
/// state directory (a test run, a second setup) is never mistaken for a duplicate.
pub fn extra_daemons(logged: &[u32], running: impl Fn(u32) -> bool, legit: Option<u32>) -> Vec<u32> {
    logged.iter().copied().filter(|p| Some(*p) != legit && running(*p)).collect()
}

fn same_path(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

fn real_home() -> Option<PathBuf> {
    // SAFETY: getpwuid reads the system passwd entry for this uid; a null result is handled below.
    let pwd = unsafe { libc::getpwuid(libc::getuid()) };
    if pwd.is_null() {
        return None;
    }
    // SAFETY: `pwd` is non-null and `pw_dir` is a NUL-terminated C string owned by libc for the life of this call.
    let dir = unsafe { std::ffi::CStr::from_ptr((*pwd).pw_dir) }.to_string_lossy();
    (!dir.is_empty()).then(|| PathBuf::from(dir.as_ref()))
}

fn live_state_dir(dir: &Path) -> bool {
    let Some(home) = real_home() else { return false };
    [
        home.join(defaults::text("paths.base_dir")).join(defaults::text("paths.state_dir")),
        home.join(defaults::text("paths.base_dir")).join(defaults::text("paths.live_state_dir")),
    ]
    .iter()
    .any(|p| same_path(dir, p))
}

fn state_from_env(env: &[(String, String)]) -> Option<PathBuf> {
    env_get(env, defaults::env_name("dir")).filter(|d| !d.is_empty()).map(PathBuf::from).or_else(|| {
        env_get(env, defaults::env_name("home"))
            .filter(|h| !h.is_empty())
            .map(|h| Path::new(h).join(defaults::text("paths.base_dir")).join(defaults::text("paths.state_dir")))
    })
}

/// Every `ah-engine serve` process whose state is not the installed live state. The socket is derived from that process's
/// environment when the OS exposes it.
pub fn non_live_serve_processes(host: &mut dyn Host) -> Vec<(u32, PathBuf)> {
    let exe = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).unwrap_or_default();
    if exe.is_empty() {
        return Vec::new();
    }
    let serve = format!(" {}", defaults::text("health.serve_arg"));
    let mut out = Vec::new();
    for row in host.procs().into_iter().filter(|r| r.cmd.contains(&exe) && r.cmd.contains(&serve)) {
        let Some(env) = host.environ(row.pid) else { continue };
        let Some(state) = state_from_env(&env) else { continue };
        if live_state_dir(&state) {
            continue;
        }
        out.push((row.pid, paths::socket_in(&state)));
    }
    out.sort_by_key(|(pid, _)| *pid);
    out.dedup_by_key(|(pid, _)| *pid);
    out
}

/// The first ping reply, or, when none came but a daemon holds the lock, the first answer within `budget` asking every `step`.
fn settle(
    first: Option<String>,
    held: bool,
    budget: std::time::Duration,
    step: std::time::Duration,
    mut ask: impl FnMut() -> Option<String>,
) -> Option<String> {
    if first.is_some() || !held {
        return first;
    }
    let start = std::time::Instant::now();
    while start.elapsed() < budget {
        std::thread::sleep(step);
        if let Some(r) = ask() {
            return Some(r);
        }
    }
    None
}

fn schedule_pressure(status: &serde_json::Value) -> Option<String> {
    let pressure = status.get("schedule_pressure")?;
    let since = pressure.get("since_ms")?.as_u64()?;
    if !defaults::has("doctor_msg.schedule_pressure") {
        return None;
    }
    let seconds = crate::health::now_ms().saturating_sub(since) / 1000;
    let names = |key: &str| {
        pressure.get(key).and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(serde_json::Value::as_str).collect::<Vec<_>>().join(", ")
    };
    Some(defaults::render(
        "doctor_msg.schedule_pressure",
        &[("since", &since), ("seconds", &seconds), ("held", &names("held_jobs")), ("slowed", &names("slowed_jobs"))],
    ))
}

/// DMN-01..12: the daemon, the pid files, the cooldowns, the recorded failure.
pub fn daemon_section(doc: &mut Doc, home: &str, root: Option<&Path>) {
    doc.head(defaults::text("doctor_msg.head_engine"));
    doc.ok(defaults::render("doctor_msg.engine_version", &[("version", &crate::version())]));
    // the engine unit: interval-only (written before the unit supervised the daemon), differing from what this engine writes, or not loaded
    if let Some(home) = defaults::env_var("home").filter(|h| !h.is_empty()) {
        for finding in crate::setup::supervise::doctor_findings(std::path::Path::new(&home)) {
            doc.warnl(finding);
        }
    }
    let sock = paths::socket();
    let lock = paths::lock_for(&sock);
    let sock_kind = std::fs::symlink_metadata(&sock).ok();
    let held = lock_held(&lock);
    let holder = file_pid(&lock);
    // a lock holder that does not answer yet may be a daemon mid-restart (a just-swapped install): ask again for a moment before calling it hung
    let reply = settle(crate::client::ctl("ping"), held, defaults::millis("doctor.settle_ms"), defaults::millis("doctor.settle_step_ms"), || {
        crate::client::ctl("ping")
    });
    match (&reply, &sock_kind) {
        (Some(r), _) => {
            doc.ok(defaults::render("doctor_msg.daemon_up", &[("reply", &js_trim(r))]));
            let status = crate::client::ctl_json("status");
            if let Some(message) = status.as_ref().and_then(schedule_pressure) {
                doc.warnl(message);
            }
            // #312: an answer of an essential reminder (diagnostics.shed_never) that was shed is a delivery failure the owner should see
            let essential_shed = status.as_ref().and_then(|st| st.pointer("/delivery/essential_shed").and_then(serde_json::Value::as_u64)).unwrap_or(0);
            if essential_shed > 0 {
                doc.warnl(defaults::render("doctor_msg.delivery_shed", &[("n", &essential_shed)]));
            }
            if let Some(fo) = status.and_then(|st| st.get("fail_open").cloned()).filter(|f| f.is_object()) {
                let num = |k: &str| fo.get(k).and_then(serde_json::Value::as_u64).unwrap_or(0);
                let (n, window, top) = (num("in_window"), num("window_s"), fo.get("top_reason").and_then(serde_json::Value::as_str).unwrap_or(""));
                let effect = crate::failopen::effect(top);
                let args: [(&str, &dyn std::fmt::Display); 4] = [("n", &n), ("window", &window), ("top", &top), ("effect", &effect)];
                match fo.get("state").and_then(serde_json::Value::as_str) {
                    Some(s) if s == defaults::text("fail_open.state_hard") => doc.bad(defaults::render("doctor_msg.fail_open_hard", &args)),
                    Some(s) if s == defaults::text("fail_open.state_soft") => doc.warnl(defaults::render("doctor_msg.fail_open_soft", &args)),
                    _ => {}
                }
            }
            let their = r.split_whitespace().nth(1).unwrap_or("");
            if !their.is_empty() && their != crate::version() {
                doc.infol(defaults::render("doctor_msg.daemon_other_version", &[("daemon", &their), ("engine", &crate::version())]));
            }
        }
        (None, Some(m)) if !m.file_type().is_socket() => {
            doc.bad(defaults::render(
                "doctor_msg.sock_not_socket",
                &[("sock", &sock.display()), ("kind", &defaults::text(if m.is_dir() { "doctor_msg.kind_dir" } else { "doctor_msg.kind_file" }))],
            ));
        }
        (None, _) if held => {
            let pid = holder.map_or_else(|| defaults::text("doctor_msg.unknown_pid").to_string(), |p| p.to_string());
            doc.bad(defaults::render("doctor_msg.daemon_hung", &[("lock", &lock.display()), ("pid", &pid), ("sock", &sock.display())]));
        }
        (None, Some(_)) => {
            doc.warnl(defaults::render("doctor_msg.sock_stale", &[("sock", &sock.display())]));
            stale_pid(doc, &lock);
        }
        (None, None) => {
            doc.infol(defaults::text("doctor_msg.daemon_down").to_string());
            stale_pid(doc, &lock);
        }
    }
    stale_pid(doc, &paths::dir().join(defaults::text("files.run_marker")));
    // the legitimate daemon is the one that answers (its pid is in the pong) or holds the lock; any other daemon that started here and still runs is a second one
    let legit = reply.as_deref().and_then(|r| r.split_whitespace().nth(2)).and_then(|p| p.parse::<u32>().ok()).or(if held { holder } else { None });
    let extra: Vec<String> = extra_daemons(&logged_daemon_pids(), health::pid_is_engine, legit).iter().map(u32::to_string).collect();
    if !extra.is_empty() {
        doc.warnl(defaults::render(
            "doctor_msg.daemons_many",
            &[("n", &(extra.len() + usize::from(legit.is_some()))), ("pids", &extra.join(", ")), ("sock", &sock.display())],
        ));
    }
    for (pid, socket) in non_live_serve_processes(&mut RealHost::new()) {
        doc.warnl(defaults::render("doctor_msg.daemon_non_live_serve", &[("pid", &pid), ("sock", &socket.display())]));
    }
    doc.infol(health::starts::doctor_line());
    if root.is_some()
        && let Err(why) = crate::script::check_loads(home)
    {
        let shown: String = why.lines().next().unwrap_or_default().chars().take(defaults::num("script.load_error_max_chars") as usize).collect();
        doc.warnl(defaults::render("script.msg_load_doctor", &[("why", &shown)]));
    }
    if let Some(left) = health::crashloop_remaining() {
        let reason = health::read_json("failure").and_then(|f| f["reason"].as_str().map(str::to_string)).unwrap_or_default();
        doc.bad(defaults::render("doctor_msg.crashloop", &[("secs", &(left.as_secs() + 1)), ("reason", &reason)]));
    }
    if let Some(left) = crate::client::supervisor_unhealthy_remaining() {
        doc.warnl(defaults::render("doctor_msg.supervisor_unhealthy", &[("secs", &(left.as_secs() + 1))]));
    }
    if let Some(left) = health::breaker_remaining() {
        let reason = health::read_json("failure").and_then(|f| f["reason"].as_str().map(str::to_string)).unwrap_or_default();
        doc.warnl(defaults::render("doctor_msg.breaker", &[("secs", &(left.as_secs() + 1)), ("reason", &reason)]));
    }
    if let Some(f) = health::read_json("failure")
        && let Some(ts) = f["ts"].as_u64()
        && health::now_ms().saturating_sub(ts) <= defaults::num("health.advisory_ttl_ms")
        && let Ok(ms) = i64::try_from(ts)
    {
        let (class, hint) = (f["class"].as_str().unwrap_or(""), f["hint"].as_str().unwrap_or(""));
        let full = f["reason"].as_str().unwrap_or("");
        let max = defaults::num("doctor.reason_max") as usize;
        // records written before the crash summary carry the whole breadcrumb: cut them and name the file
        let reason = if full.chars().count() > max {
            let head: String = full.chars().take(max).collect();
            let path = paths::dir().join(defaults::text("files.failure")).display().to_string();
            defaults::render("doctor_msg.failure_reason_cut", &[("head", &head), ("path", &path)])
        } else {
            full.to_string()
        };
        let message = defaults::render("doctor_msg.failure_recorded", &[("class", &class), ("reason", &reason), ("hint", &hint)]);
        doc.warnl(format!("{} {message}", crate::isotime::iso(ms)));
    }
    if let Some(c) = health::last_crash() {
        doc.warnl(defaults::render("doctor_msg.last_crash", &[("crash", &health::crash_summary(&c))]));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn schedule_pressure_reports_the_start_and_affected_jobs_only_while_active() {
        assert!(schedule_pressure(&serde_json::json!({})).is_none());
        let warning = schedule_pressure(&serde_json::json!({"schedule_pressure": {
            "since_ms": 123456, "held_jobs": ["metrics_snapshot"], "slowed_jobs": ["devswarm_supervisor"]
        }}))
        .unwrap();
        for field in ["123456", "metrics_snapshot", "devswarm_supervisor"] {
            assert!(warning.contains(field), "{warning}");
        }
    }

    #[test]
    fn settle_waits_for_a_restarting_daemon_but_only_when_the_lock_is_held() {
        let ms = Duration::from_millis;
        let mut calls = 0;
        let got = super::settle(None, true, ms(2000), ms(10), || {
            calls += 1;
            (calls == 3).then(|| "pong 1 7".to_string())
        });
        assert_eq!((got.as_deref(), calls), (Some("pong 1 7"), 3), "a daemon that answers on the third ask is up");
        let mut asked = false;
        assert_eq!(
            super::settle(None, false, ms(2000), ms(10), || {
                asked = true;
                None
            }),
            None
        );
        assert!(!asked, "no lock holder: nothing to wait for");
        assert_eq!(super::settle(None, true, ms(30), ms(10), || None), None, "a daemon that never answers is still hung");
        assert_eq!(super::settle(Some("pong".into()), true, ms(30), ms(10), || None).as_deref(), Some("pong"));
    }

    use super::*;
    use crate::procwatch::host::{MemInfo, Pressure, ProcRow, Space};

    #[test]
    fn a_missing_plugin_root_skips_the_script_load_probe() {
        let home = crate::testtmp::path(format!("ah-doctor-rootless-{}", std::process::id()));
        let lib = home.join(defaults::text("script.override_dir")).join(defaults::text("script.lib_dir"));
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("00-core.js"), "throw new Error('rootless-probe');").unwrap();
        let home = home.to_str().unwrap();
        let mut rootless = Doc::default();
        daemon_section(&mut rootless, home, None);
        assert!(!rootless.sections.iter().flat_map(|(_, rows)| rows).any(|(_, text)| text.contains("rootless-probe")));
        let mut rooted = Doc::default();
        daemon_section(&mut rooted, home, Some(&defaults::root().unwrap()));
        assert!(rooted.sections.iter().flat_map(|(_, rows)| rows).any(|(_, text)| text.contains("rootless-probe")));
    }

    #[test]
    fn io_errors_classify() {
        let e = |c: i32| std::io::Error::from_raw_os_error(c);
        assert_eq!(classify_io(&e(libc::ENOTDIR)), IoClass::NotADirectory);
        assert_eq!(classify_io(&e(libc::ENOSPC)), IoClass::DiskFull);
        assert_eq!(classify_io(&e(libc::EDQUOT)), IoClass::DiskFull);
        for c in [libc::EROFS, libc::EACCES, libc::EPERM] {
            assert_eq!(classify_io(&e(c)), IoClass::NotWritable);
        }
        assert_eq!(classify_io(&e(libc::EIO)), IoClass::Other);
    }

    #[test]
    fn extra_daemons_are_the_logged_ones_still_running_besides_the_legitimate_one() {
        crate::defaults::init().unwrap();
        // two daemons started in this directory and both alive (a lock that did not exclude): the one that is not legitimate is extra
        assert_eq!(extra_daemons(&[10, 11], |_| true, Some(10)), vec![11]);
        // a logged daemon that has exited is not extra
        assert!(extra_daemons(&[10, 11], |p| p == 10, Some(10)).is_empty());
        // no legitimate daemon (down) and a leftover one still running
        assert_eq!(extra_daemons(&[14], |_| true, None), vec![14]);
    }

    struct FakeHost {
        rows: Vec<ProcRow>,
        env: Vec<(String, String)>,
    }

    impl Host for FakeHost {
        fn now_s(&self) -> u64 {
            0
        }
        fn procs(&mut self) -> Vec<ProcRow> {
            self.rows.clone()
        }
        fn proc_row(&mut self, _: u32) -> Option<ProcRow> {
            None
        }
        fn environ(&mut self, _: u32) -> Option<Vec<(String, String)>> {
            Some(self.env.clone())
        }
        fn cwd(&mut self, _: u32) -> Option<PathBuf> {
            None
        }
        fn mem(&mut self) -> MemInfo {
            MemInfo { swap_used: 0, pressure: Pressure::Unknown, ram_total: 0, ram_free: 0 }
        }
        fn space(&self, _: &Path) -> Option<Space> {
            None
        }
        fn signal(&mut self, _: u32, _: bool) -> bool {
            false
        }
        fn renice(&mut self, _: u32, _: i32) -> bool {
            false
        }
        fn sleep_ms(&mut self, _: u64) {}
    }

    #[test]
    fn doctor_finds_non_live_serve_processes_with_pid_and_socket() {
        crate::defaults::init().unwrap();
        let state = PathBuf::from("/tmp/ah-engine-doctor-non-live-state");
        let exe = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_string();
        let mut host = FakeHost {
            rows: vec![ProcRow { pid: 4242, ppid: 1, start_s: 0, cpu_pct: 0.0, mem_bytes: 0, cmd: format!("/x/{exe} {}", defaults::text("health.serve_arg")) }],
            env: vec![(defaults::env_name("dir").to_string(), state.to_string_lossy().into_owned())],
        };
        let rows = non_live_serve_processes(&mut host);
        assert_eq!(rows, vec![(4242, paths::socket_in(&state))]);
    }

    #[test]
    fn wsl_and_windows_mounts() {
        crate::defaults::init().unwrap();
        assert!(is_wsl("5.15.90.1-microsoft-standard-WSL2"));
        assert!(!is_wsl("6.1.0-13-amd64"));
        assert_eq!(on_windows_mount(Path::new("/mnt/c/Users/me/.anti-hall")).as_deref(), Some("/mnt/c"));
        assert_eq!(on_windows_mount(Path::new("/home/me/.anti-hall")), None);
        assert_eq!(on_windows_mount(Path::new("/mnt/data/x")), None);
    }
}
