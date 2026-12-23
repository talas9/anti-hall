//! `ah-engine devswarm wake-watch [--auto]`: the DevSwarm idle-wake Monitor, in the engine. Port of
//! `companion/lib/devswarm-wake-watch.js` (which the plugin's `monitors/monitors.json` ran as a Node process for the whole
//! session).
//!
//! # The protocol
//!
//! The host runs the command as a Monitor: every line the process prints on stdout is an event delivered to the session, so
//! a line is printed only for an arm notice, new mail, a persistent read error, a refusal to arm, a newer build or a handoff.
//! Lifecycle diagnostics go to stderr. The lines, their order and the exit codes are the Node watcher's own.
//!
//! # What it reads
//!
//! Only plain files: the project's summary (`summaries/<hash>.json`) for the direct and broadcast channels and, for a child,
//! its durable NDJSON inbox. It never opens the SQLite store, and runs no command that consumes or acknowledges mail (a
//! watcher that did would erase its own trigger).
//!
//! # Timing
//!
//! Node polls every `devswarm.wakeWatchPollMs`. The engine keeps that tick for everything that is not a file change (the lock
//! heartbeat, the parent-death check, the stale-build check, the archived re-check) and, in addition, wakes the tick early when
//! the realtime watch layer (`crate::watch`: OS events, polling on a filesystem without them) reports a change of the files it
//! reads, so mail is announced within the layer's debounce instead of the poll interval. An early wake only happens while the
//! reads are healthy, so the error back-off, which counts ticks, is exactly Node's.
//!
//! # What the engine does not do
//!
//! Anything the engine cannot answer exactly as the Node script did is decided before a single line is printed or file is
//! written, and the verb says why on stderr and answers exit 75 (nothing written; no Node script is run for it): a checkout
//! nested in another one, a settings file the engine cannot parse as JavaScript does, and a Primary with no live child (it prints
//! its one idle line and records the metric). After the first line nothing stops the run; every later failure takes the fail-open
//! path.
pub mod arch;
pub mod edge;
pub mod read;
pub mod rebin;
pub mod stale;
pub mod who;

use crate::checks::git::util::Settings;
use crate::checks::guardkit::nodelock::{self, Extra, Held, Refresh};
use crate::defaults;
use crate::meshw::idlock::devswarm_root;
use crate::watch::poll::Filter;
use crate::watch::{Backend, Config as WatchConfig, Watcher};
use edge::{Snapshot, State};
use read::Hashes;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use who::{Identity, Proc};

fn text(key: &str) -> &'static str {
    defaults::text(key)
}

/// A line on stdout, the watcher's event channel. A closed pipe is not an error here: the loop keeps going. Answers whether the
/// line was written, so a wake that never reached the workspace does not move its watermark (review P1-2).
fn emit(line: &str) -> bool {
    let mut out = std::io::stdout().lock();
    let line = if line.ends_with('\n') { line.to_string() } else { format!("{line}\n") };
    out.write_all(line.as_bytes()).and_then(|()| out.flush()).is_ok()
}

/// One line printed by the DevSwarm half of the merged watcher, counted by source (`merged_watch_rows`).
fn count_row() {
    crate::metrics::bump_by_shared("merged_watch_rows", &[("source", "devswarm")], 1);
}

/// A diagnostic on stderr.
fn diag(line: &str) {
    let mut err = std::io::stderr().lock();
    crate::discard::harmless(err.write_all(line.as_bytes())); // keep: a closed stderr must not stop the watcher
}

fn now_ms() -> f64 {
    crate::health::now_ms() as f64
}

/// Everything the watcher owns that the signal thread must also reach.
struct Shared {
    home: PathBuf,
    id: String,
    primary: bool,
    state: State,
    lock: Option<Held>,
    cleaned: bool,
}

type Cell = Arc<Mutex<Shared>>;

fn locked(c: &Cell) -> std::sync::MutexGuard<'_, Shared> {
    c.lock().unwrap_or_else(|e| e.into_inner())
}

/// `cleanup(opts)`: persist the cursors (unless a newer holder owns them now) and release the lock. Once only.
fn cleanup(c: &Cell, skip_save: bool) {
    let mut s = locked(c);
    if s.cleaned {
        return;
    }
    s.cleaned = true;
    if !skip_save {
        read::save_seen(&s.home.clone(), &s.id.clone(), &s.state.clone(), s.primary);
    }
    if let Some(l) = s.lock.take() {
        l.release();
    }
}

// ---- signals -----------------------------------------------------------------------------------------------------------------

static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIGNAL_PIPE.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let b = sig as u8;
        // SAFETY: write(2) is async-signal-safe; the descriptor is the write end of our own pipe.
        unsafe { libc::write(fd, (&raw const b).cast(), 1) };
    }
}

/// SIGTERM and SIGINT end the watcher cleanly (or are forwarded to a handed-off successor). Everything else keeps the default.
fn install_signals(c: &Cell) {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: pipe(2) fills the two descriptors of the array.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    SIGNAL_PIPE.store(fds[1], std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the handler only calls write(2).
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
    let c = Arc::clone(c);
    let read_fd = fds[0];
    std::thread::spawn(move || {
        let mut b = 0u8;
        loop {
            // SAFETY: reads one byte from the read end of our own pipe into a one-byte buffer.
            let n = unsafe { libc::read(read_fd, (&raw mut b).cast(), 1) };
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if n <= 0 {
                return;
            }
            cleanup(&c, false);
            std::process::exit(0);
        }
    });
}

// ---- the parent -------------------------------------------------------------------------------------------------------------

/// `parentGone(startPpid)`: the OS reparented this process, or the process that started it no longer exists.
fn parent_gone(start_ppid: i32) -> bool {
    if start_ppid <= 0 {
        return false;
    }
    // SAFETY: getppid(2) takes no arguments and cannot fail.
    let current = unsafe { libc::getppid() };
    if current != start_ppid || current == 1 {
        return true;
    }
    // SAFETY: signal 0 only probes for the process.
    let rc = unsafe { libc::kill(start_ppid, 0) };
    rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

// ---- the run ----------------------------------------------------------------------------------------------------------------

/// What a startup step may do: carry on, or end the run with an exit code.
enum Start {
    Go(Box<Armed>),
    Exit(i32),
}

/// A watcher that passed every check and holds its lock.
struct Armed {
    id: Identity,
    hashes: Option<Hashes>,
    inbox: PathBuf,
}

fn reason(key: &str) -> &'static str {
    text(key)
}

/// `main()` up to the lock: the checks in Node's order. Every Node step that can throw falls through (see each step).
/// `host`: the host of the session this watcher serves when the caller (the merged runner) already resolved it for both halves
/// (`Some(None)`: resolved, no harness serves it); `None`: the watcher's own environment decides.
fn start(p: &Proc, auto: bool, host: Option<Option<&str>>) -> Start {
    let refuse_quietly = |why: &str| {
        if !auto {
            emit(&edge::refusal_line(why));
        }
    };
    // Node (devswarm-wake-watch.js main(), `wakeWatchOn`): an unreadable settings file is a caught throw, so the watcher arms.
    if p.switched_off_for_host("wake_watch.set_enabled", host) {
        refuse_quietly(reason("wake_watch.reason_disabled"));
        return Start::Exit(0);
    }
    match who::gate(p) {
        // Node's isDevswarmActiveGate catches every tier's throw and falls through to `false`.
        Ok(false) | Err(_) => {
            diag(text("wake_watch.diag_not_devswarm"));
            refuse_quietly(reason("wake_watch.reason_not_devswarm"));
            return Start::Exit(0);
        }
        Ok(true) => {}
    }
    let id = match who::resolve_identity(p) {
        Ok(Some(i)) => i,
        // Node's resolveIdentity catches every tier's throw and ends at `null`
        Ok(None) | Err(_) => {
            diag(&defaults::render("wake_watch.diag_no_identity", &[("cwd", &p.cwd)]));
            emit(&edge::refusal_line(reason("wake_watch.reason_identity")));
            return Start::Exit(1);
        }
    };
    // an idle Primary: Node prints its one line and records the metric; nothing is written before this decision
    if id.primary {
        match arch::idle_skip(p) {
            // Node (main(), the idle-skip try/catch): "any surprise here arms exactly as before #39"
            Err(_) => {}
            // Node's own outcome: one line (it wakes the session), exit 0, nothing armed and nothing written
            Ok(arch::IdleSkip::Applies) => {
                emit(text("wake_watch.line_idle_skip"));
                return Start::Exit(0);
            }
            Ok(arch::IdleSkip::NotApplicable) => {}
        }
    }
    // Node's resolve{Primary,Child}Hashes catch every throw and answer null (no summary buckets to read)
    let hashes = if id.primary { who::primary_hashes(&p.cwd) } else { who::child_hashes(&p.cwd, &id.id) }.unwrap_or(None);
    let root = devswarm_root(&p.home);
    let inbox = id
        .descriptor
        .as_ref()
        .and_then(|d| who::str_member(d, "inboxPath"))
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(text("wake_watch.dir_inbox")).join(format!("{}{}", id.id, text("wake_watch.inbox_suffix"))));
    Start::Go(Box::new(Armed { id, hashes, inbox }))
}

fn own_session_id(p: &Proc) -> Option<String> {
    defaults::list("wake_watch.session_env").into_iter().find_map(|k| p.env.get(k).filter(|v| !v.is_empty()).cloned())
}

fn plugin_version(p: &Proc) -> Option<String> {
    let manifest = Path::new(&p.root).join(text("wake_watch.manifest_rel"));
    match read::parse_json(&read::read_text(&manifest)?)?.get("version") {
        Some(crate::checks::jsport::json::J::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn lock_params() -> nodelock::Params {
    nodelock::Params {
        stale_ms: defaults::num("wake_watch.lock_stale_ms"),
        wait_ms: defaults::num("wake_watch.lock_wait_ms"),
        step_ms: defaults::num("wake_watch.lock_step_ms"),
        reclaim_stale_ms: defaults::num("wake_watch.lock_reclaim_stale_ms"),
        release_tries: defaults::num("wake_watch.lock_release_tries"),
        release_step_ms: defaults::num("wake_watch.lock_release_step_ms"),
        boot_slop_s: defaults::num("wake_watch.lock_boot_slop_s"),
        // Node's watcher lock steals by age alone (a live holder only once its re-stamp is overdue), never a dead pid early
        steal_dead: false,
    }
}

/// The refusal text of a held lock: the holder's pid, age, session, acquisition time and version.
fn held_by_diag(role: &str, id: &str, r: &nodelock::Refused) -> String {
    let age = r.age_ms.map_or_else(|| text("wake_watch.word_unknown").to_string(), |a| format!("{}s", (a / 1000.0).round()));
    let pid = r.pid.map_or_else(|| text("wake_watch.word_unknown").to_string(), |p| p.to_string());
    let version = r.version.clone().unwrap_or_else(|| text("wake_watch.word_unknown").to_string());
    let session = r.session_id.clone().unwrap_or_else(|| text("wake_watch.word_unavailable").to_string());
    let acquired = r.ts.and_then(iso_ms).unwrap_or_else(|| text("wake_watch.word_unknown").to_string());
    defaults::render(
        "wake_watch.diag_lock_held",
        &[("role", &role), ("id", &id), ("pid", &pid), ("age", &age), ("session", &session), ("acquired", &acquired), ("version", &version)],
    )
}

fn iso_ms(ts: f64) -> Option<String> {
    crate::checks::jsport::date::to_iso(ts)
}

/// `rearm`-free tail of `main()`: take the lock, then loop.
fn run_armed(p: &Proc, a: Armed, start_ppid: i32) -> i32 {
    let role = a.id.role();
    let own_version = plugin_version(p);
    let mut extra = Extra::default();
    extra.fields.push((text("wake_watch.field_version").to_string(), own_version.clone().map_or(serde_json::Value::Null, serde_json::Value::String)));
    if let Some(sid) = own_session_id(p) {
        extra.fields.push((text("wake_watch.field_session").to_string(), serde_json::Value::String(sid)));
    }
    let lock_path = devswarm_root(&p.home).join(text("mesh_write.dir_locks")).join(format!(
        "{}{}{}",
        text("wake_watch.lock_prefix"),
        a.id.id,
        text("wake_watch.lock_suffix")
    ));
    let Some(held) = nodelock::acquire_ex(&lock_path.to_string_lossy(), lock_params(), &mut extra) else {
        diag(&held_by_diag(role, &a.id.id, &extra.refused.unwrap_or_default()));
        emit(&edge::refusal_line(reason("wake_watch.reason_lock_held")));
        return 0;
    };
    let state = read::load_seen(&p.home, &a.id.id, a.id.primary);
    let cell: Cell = Arc::new(Mutex::new(Shared {
        home: p.home.clone(),
        id: a.id.id.clone(),
        primary: a.id.primary,
        state: state.clone(),
        lock: Some(held),
        cleaned: false,
    }));
    install_signals(&cell);
    let poll = Duration::from_millis(p.poll_ms());
    let (watcher, unwatched) = make_watcher(p, &a);
    let mut run = Run {
        p,
        a: &a,
        cell: &cell,
        own_version,
        start_ppid,
        poll,
        saved: saved_key(&state),
        notified_update: None,
        archived_checked: None,
        own_archived: false,
        last_restamp_ok: Instant::now(),
        restamp_err_logged: false,
        recheck: archived_recheck(p),
        bin: (defaults::num("wake_watch.rebin_enabled") != 0).then(rebin::watched_path).flatten().and_then(|path| rebin::ident(&path).map(|i| (path, i))),
        coalesce: p.coalesce_ms(a.id.role()),
        window: p.window_ms(a.id.role()),
        quiet_arm: defaults::num("wake_watch.rebin_quiet") != 0 && p.env.contains_key(text("wake_watch.env_rebin")),
    };
    let code = run.run_loop(&watcher, unwatched);
    cleanup(&cell, false);
    code
}

fn archived_recheck(p: &Proc) -> Duration {
    let n = p.env.get(text("wake_watch.env_archived_recheck")).and_then(|v| v.trim().parse::<i64>().ok());
    Duration::from_millis(
        n.filter(|n| *n >= defaults::num("wake_watch.archived_recheck_floor_ms") as i64).map_or(defaults::num("wake_watch.archived_recheck_ms"), |n| n as u64),
    )
}

/// The realtime layer over the files this watcher reads: the project's summary buckets and, for a child, its inbox. The second
/// value holds the directories the watcher did not take (T-1181: a blocked place), for [`Run::run_loop`] to ask for again.
fn make_watcher(p: &Proc, a: &Armed) -> (Watcher, Vec<(PathBuf, Filter)>) {
    let w = Watcher::start(WatchConfig::load());
    let mut wanted = Vec::new();
    if let Some(h) = &a.hashes {
        let names: Vec<String> = [&h.repo_key, &h.fallback].into_iter().flatten().map(|k| format!("{k}{}", text("wake_watch.json_suffix"))).collect();
        if !names.is_empty() {
            wanted.push((devswarm_root(&p.home).join(text("wake_watch.dir_summaries")), Filter::names(names)));
        }
    }
    if !a.id.primary
        && let (Some(dir), Some(name)) = (a.inbox.parent(), a.inbox.file_name())
    {
        wanted.push((dir.to_path_buf(), Filter::names([name.to_string_lossy().into_owned()])));
    }
    add_each(&w, &mut wanted);
    (w, wanted)
}

/// Watch each of `dirs`, leaving in it the ones the watcher did not take.
fn add_each(w: &Watcher, dirs: &mut Vec<(PathBuf, Filter)>) {
    dirs.retain(|(dir, filter)| w.add(dir, filter.clone()).backend == Backend::Unwatched);
}

struct Run<'a> {
    p: &'a Proc,
    a: &'a Armed,
    cell: &'a Cell,
    own_version: Option<String>,
    start_ppid: i32,
    poll: Duration,
    /// The cursors as last written, so an idle watcher writes nothing.
    saved: (f64, f64, f64, f64, f64),
    notified_update: Option<String>,
    archived_checked: Option<Instant>,
    own_archived: bool,
    last_restamp_ok: Instant,
    restamp_err_logged: bool,
    recheck: Duration,
    /// The engine binary this process was started from: its path and identity at start (see [`rebin`]).
    bin: Option<(PathBuf, rebin::Ident)>,
    /// Wake coalescing for this watcher (GH #884), read once at arm: see [`Proc::coalesce_ms`].
    coalesce: Option<f64>,
    /// The coalesce window of this watcher (GH #845 phase 2), read once at arm: see [`Proc::window_ms`].
    window: Option<f64>,
    /// #968: this process is the successor a binary replace started (`wake_watch.env_rebin` set) and `wake_watch.rebin_quiet` is on:
    /// its arm line goes to the engine log, not the stream, so a redeploy wakes no idle session.
    quiet_arm: bool,
}

/// What one tick decided.
enum Flow {
    Next,
    Stop(i32),
}

impl Run<'_> {
    fn run_loop(&mut self, watcher: &Watcher, mut unwatched: Vec<(PathBuf, Filter)>) -> i32 {
        loop {
            // once per poll; until it is taken the tick reads without events from it
            add_each(watcher, &mut unwatched);
            match self.tick() {
                Flow::Stop(code) => return code,
                Flow::Next => {}
            }
            // wait out the poll interval, or wake early on a change of the files read while the reads are healthy
            let (healthy, opened) = {
                let s = locked(self.cell);
                (s.state.consec_errors == 0.0, s.state.win_open_ms)
            };
            // an open coalesce window closes on time, not on the next poll
            let wait = match (self.window, opened) {
                (Some(w), Some(o)) => self.poll.min(Duration::from_millis((o + w - now_ms()).max(1.0) as u64)),
                _ => self.poll,
            };
            let deadline = Instant::now() + wait;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if watcher.next(left).is_some() && healthy {
                    break;
                }
            }
        }
    }

    /// One pass of Node's `loop()`.
    fn tick(&mut self) -> Flow {
        let (p, a) = (self.p, self.a);
        if parent_gone(self.start_ppid) {
            diag(&format!("{}\n", edge::parent_gone_line()));
            return Flow::Stop(0);
        }
        // the lock heartbeat: a healthy watcher's lock never reads stale; a definitive loss ends the loop without touching the
        // new holder's lock or state
        let mut restamped = false;
        let mut r = self.refresh();
        if r == Refresh::Lost {
            r = self.refresh(); // one re-check of a definitive loss
        }
        match r {
            Refresh::Ok => {
                restamped = true;
                self.last_restamp_ok = Instant::now();
                self.restamp_err_logged = false;
            }
            Refresh::Error => {
                if self.last_restamp_ok.elapsed() <= Duration::from_millis(lock_params().stale_ms) {
                    restamped = true;
                    if !self.restamp_err_logged {
                        self.restamp_err_logged = true;
                        diag(text("wake_watch.diag_restamp_transient"));
                    }
                } else {
                    diag(text("wake_watch.diag_restamp_stale"));
                }
            }
            Refresh::Lost => {}
        }
        if !restamped {
            diag(&format!("{}\n", edge::lock_lost_line(reason("wake_watch.reason_lock_held"))));
            cleanup(self.cell, true);
            return Flow::Stop(0);
        }
        // an archived child stays alive but silent; a restore resumes without a re-arm
        if !a.id.primary {
            let due = self.archived_checked.is_none_or(|t| t.elapsed() >= self.recheck);
            if due {
                self.archived_checked = Some(Instant::now());
                self.own_archived = arch::own_child_archived(p, &a.id.id);
            }
            if self.own_archived {
                return Flow::Next;
            }
        }
        if let Some(flow) = self.stale_check() {
            return flow;
        }
        if let Some(flow) = self.binary_check() {
            return flow;
        }
        let mut snap = if a.id.primary {
            let d = read::read_direct(&p.home, a.hashes.as_ref(), &a.id.id);
            Snapshot { ok: d.ok, error: d.error, total: d.total, ..Snapshot::default() }
        } else {
            read::read_child(&p.home, &a.inbox, a.hashes.as_ref(), &a.id.id)
        };
        snap.role = a.id.role().to_string();
        snap.id = a.id.id.clone();
        snap.now_ms = now_ms();
        snap.coalesce_ms = self.coalesce;
        snap.window_ms = self.window;
        let snap = read::attach_broadcast(snap, &p.home, a.hashes.as_ref(), &a.id.id);
        let (before, (state, lines), arming) = {
            let s = locked(self.cell);
            (s.state.clone(), edge::tick(&s.state, &snap), !s.state.armed)
        };
        let mut printed = true;
        for (i, l) in lines.iter().enumerate() {
            // #968: a successor of a binary replace re-arms silently (its arm line is the first line of its first tick)
            if self.quiet_arm && arming && i == 0 {
                crate::health::log_event("wake_watch", "rebin_rearmed", l);
                crate::metrics::bump_by_shared("wake_watch_rebin", &[("line", "arm_quiet")], 1);
                continue;
            }
            printed &= emit(l);
            count_row();
        }
        let state = edge::undo_unprinted(&before, state, printed);
        if state.held > 0 {
            crate::metrics::bump_by_shared("wake_watch_coalesced", &[("role", a.id.role())], u64::from(state.held));
        }
        // GH #845 baseline: the woken turns per channel
        for (key, by) in [("mesh_wake.channel_mail", state.woke_mail), ("mesh_wake.channel_broadcast", state.woke_broadcast)] {
            crate::metrics::bump_by_shared("mesh_wake_lines", &[("channel", defaults::text(key)), ("role", a.id.role())], u64::from(by));
        }
        let changed = saved_key(&state) != self.saved;
        locked(self.cell).state = state.clone();
        if changed && read::save_seen(&p.home, &a.id.id, &state, a.id.primary) {
            self.saved = saved_key(&state);
        }
        Flow::Next
    }

    fn refresh(&self) -> Refresh {
        locked(self.cell).lock.as_ref().map_or(Refresh::Lost, Held::refresh)
    }

    /// The stale-build check, every tick: hand off to a newer build, or say once that an update is pending.
    fn stale_check(&mut self) -> Option<Flow> {
        let (p, a) = (self.p, self.a);
        let s = stale::check(p, self.own_version.as_deref())?;
        let role = a.id.role();
        if let Some(root) = s.root.as_ref() {
            let stamp = p.env.get(text("wake_watch.env_handoff")).map(String::as_str);
            let own = self.own_version.clone().unwrap_or_default();
            if stale::can_handoff(&own, &s.newest, stamp) {
                return Some(self.handoff(&s, root));
            }
            // the guards refused the handoff: the original print-the-re-arm-line-and-exit
            emit(&stale::stale_line(role, &a.id.id, self.own_version.as_deref(), &s.newest, &p.home));
            cleanup(self.cell, false);
            return Some(Flow::Stop(0));
        }
        if self.notified_update.as_deref() != Some(s.newest.as_str()) {
            self.notified_update = Some(s.newest.clone());
            if read::claim_update_announcement(&p.home, &a.id.id, &s.newest) {
                emit(&stale::update_line(role, &a.id.id, self.own_version.as_deref(), &s.newest, s.registered));
            }
        }
        None
    }

    /// The engine binary on disk is a different file than the one this process started from (a deploy or an update replaced it):
    /// release the lock and replace this process with the new binary, same arguments, same pid, same stdio. The successor takes the
    /// lock itself. When the exec fails the lock is already gone, so a line is printed and the watcher ends: never a silent stale one.
    fn binary_check(&mut self) -> Option<Flow> {
        use std::os::unix::process::CommandExt;
        let (path, start) = self.bin.clone()?;
        if !rebin::changed(&path, Some(start)) {
            return None;
        }
        if let Some(l) = locked(self.cell).lock.take() {
            l.release();
        }
        cleanup(self.cell, true);
        let line = defaults::render("wake_watch.line_rebin", &[("path", &path.display())]);
        if defaults::num("wake_watch.rebin_quiet") != 0 {
            // #968: nothing to act on for the session: the engine log keeps the line, the stream (which wakes the session) does not
            crate::health::log_event("wake_watch", "rebin", &line);
            crate::metrics::bump_by_shared("wake_watch_rebin", &[("line", "restart_quiet")], 1);
        } else {
            emit(&line);
        }
        let err =
            std::process::Command::new(&path).args(std::env::args().skip(1)).env(text("wake_watch.env_rebin"), ((now_ms() / 1000.0) as u64).to_string()).exec(); // only returns on failure
        diag(&defaults::render("wake_watch.diag_rebin_failed", &[("path", &path.display()), ("why", &err)]));
        Some(Flow::Stop(1))
    }

    /// `attemptHandoff`: release the lock and replace this process with the engine running the newer build's plugin root
    /// (same pid, same stdio, no interpreter and no second process). The successor takes the lock itself. If the exec fails
    /// the lock is already gone, so the refusal line is printed and the watcher ends: never a silent stale watcher.
    fn handoff(&mut self, s: &stale::Stale, root: &Path) -> Flow {
        use std::os::unix::process::CommandExt;
        let role = self.a.id.role();
        // the successor takes the lock itself, so there is never a moment two processes believe they hold it
        if let Some(l) = locked(self.cell).lock.take() {
            l.release();
        }
        let Ok(exe) = std::env::current_exe() else {
            emit(&stale::stale_line(role, &self.a.id.id, self.own_version.as_deref(), &s.newest, &self.p.home));
            cleanup(self.cell, false);
            return Flow::Stop(0);
        };
        // the successor owns the lock and the cursors now: ours are stale and must never overwrite its fresher ones
        cleanup(self.cell, true);
        emit(&stale::handoff_line(&s.newest, s.registered, s.registered_version.as_deref()));
        let mut cmd = std::process::Command::new(exe);
        cmd.args(std::env::args().skip(1)).env(text("wake_watch.env_handoff"), &s.newest).env(defaults::env_name("plugin_root"), root);
        let err = cmd.exec(); // only returns on failure
        diag(&format!("{err}\n"));
        emit(&stale::stale_line(role, &self.a.id.id, self.own_version.as_deref(), &s.newest, &self.p.home));
        Flow::Stop(1)
    }
}

/// The verb. `rest` is what follows `wake-watch` on the command line.
pub fn run(rest: &[String]) -> i32 {
    run_for_host(rest, None)
}

/// [`run`] for a watcher whose caller resolved the serving host of the session it watches (the merged runner, which gives the agent
/// half the same answer): `Some(None)` is "resolved, no harness", `None` leaves the watcher's own environment to decide.
pub fn run_for_host(rest: &[String], host: Option<Option<String>>) -> i32 {
    // SAFETY: getppid(2) takes no arguments and cannot fail.
    let start_ppid = unsafe { libc::getppid() };
    // `process_vars`: UTF-8 only (a non-UTF-8 entry is skipped, never a panic) and without the daemon's peer-pid stamp, so the
    // caller of this command cannot choose the ancestry walk by setting it
    let env: crate::meshw::ident::Env = ah_core::envsnap::process_vars().collect();
    // the settings chain reads the whole environment (the Monitor's, not an allowlisted copy)
    let home = env.get(defaults::env_name("home")).or_else(|| env.get(defaults::env_name("home_alt"))).cloned().unwrap_or_default();
    let st = Settings { home, env: env.clone() };
    // Node's `resolveHome` is `os.homedir()` and `process.cwd()` throws when the directory is gone: both are an uncaught exception (exit 1)
    let fatal = |key: &str| {
        diag(text(key));
        1
    };
    let home = if st.home.is_empty() { std::env::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default() } else { st.home.clone() };
    if home.is_empty() {
        return fatal("wake_watch.diag_no_home");
    }
    let st = Settings { home, ..st };
    let Ok(cwd) = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()) else { return fatal("wake_watch.diag_no_cwd") };
    let root = crate::envsnap::plugin_root(&env.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    let p = Proc { home: PathBuf::from(&st.home), cwd, env, st, root };
    let auto = rest.iter().any(|a| a == text("wake_watch.flag_auto"));
    match start(&p, auto, host.as_ref().map(Option::as_deref)) {
        Start::Exit(code) => code,
        Start::Go(armed) => run_armed(&p, *armed, start_ppid),
    }
}

#[cfg(test)]
mod tests;

/// The state whose change makes the cursor file worth rewriting: the three counters and the GH #845 broadcast watermark (`-1` while it is
/// still unknown, so learning it is a change) and the unread broadcast count it announced (`-1` while none is known; GH #1306).
fn saved_key(st: &edge::State) -> (f64, f64, f64, f64, f64) {
    (st.last_total, st.last_total2, st.last_broadcast, if st.bc_seq_missing { -1.0 } else { st.last_bc_seq }, st.last_bc_pending.unwrap_or(-1.0))
}
