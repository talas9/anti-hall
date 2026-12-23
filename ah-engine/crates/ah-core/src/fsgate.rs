//! Opens and listings that cannot hang a worker (T-1181).
//!
//! In a macOS privacy-protected folder (`fsgate.places`), `open` blocks until the user answers the system's prompt. A worker that
//! blocks there is restarted by the watchdog, and enough restarts pause the engine for everyone. So inside such a place the open
//! runs on a helper thread and the worker waits `fsgate.wait_ms` for it (stretched on a loaded machine, and never past the time
//! its request has left); outside one it runs inline, with no thread. A path that leads into such a place through a link is gated too: `stat` and `realpath` do not block
//! there.
//!
//! Folders below `fsgate.volume_roots` are waited for the same way, but nothing is promised for a volume that does not answer:
//! resolving a path on it (`stat`, `realpath`) runs on the worker and can block there.
//!
//! A helper that did not answer in time marks its place blocked: later calls answer at once and one new attempt is allowed every
//! `fsgate.retry_ms`. A place with `fsgate.max_place_threads` stuck helpers gets no new attempt until one returns. Once the stuck
//! helpers of all places, counting no place for more than that, reach `fsgate.max_threads`, every guarded call answers at once.
//! A stuck helper that returns (the user answered) clears the mark itself.

use crate::defaults;
use std::collections::HashMap;
use std::fs::{File, OpenOptions, ReadDir};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// A guarded place: the configured root, or for a volume root the folder below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place(String);

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a path in a guarded place could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// The open has not returned: the system is asking the user.
    Waiting(Place),
    /// The system refused the open (the user said no).
    Denied(Place),
}

impl Blocked {
    /// The place that is blocked.
    pub fn place(&self) -> &Place {
        match self {
            Blocked::Waiting(p) | Blocked::Denied(p) => p,
        }
    }
}

impl From<Blocked> for io::Error {
    fn from(b: Blocked) -> io::Error {
        let kind = match b {
            Blocked::Waiting(_) => io::ErrorKind::WouldBlock,
            Blocked::Denied(_) => io::ErrorKind::PermissionDenied,
        };
        io::Error::new(kind, b.place().to_string())
    }
}

/// One configured root: its name, the lower-cased components of each way it is written, and how many folders below it make the place.
struct Root {
    name: String,
    forms: Vec<Vec<String>>,
    below: usize,
}

/// The components of `p` after resolving `.` and `..` by text alone.
fn parts(p: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(x) => out.push(x.to_string_lossy().into_owned()),
            Component::ParentDir => {
                out.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
        }
    }
    out
}

fn lower(v: Vec<String>) -> Vec<String> {
    v.into_iter().map(|s| s.to_lowercase()).collect()
}

/// The configured root `name` in both its literal and canonical spelling (a home under a symlink resolves to the latter).
fn root_of(name: &str, home: Option<&Path>, below: usize) -> Option<Root> {
    let (literal, canonical) = match name.strip_prefix("~/") {
        // the home is canonicalized, never the protected folder below it
        Some(rest) => {
            let home = home?;
            (home.join(rest), std::fs::canonicalize(home).ok().map(|h| h.join(rest)))
        }
        None => (PathBuf::from(name), std::fs::canonicalize(name).ok()),
    };
    let mut forms = vec![lower(parts(&literal))];
    if let Some(c) = canonical.map(|c| lower(parts(&c))).filter(|c| !forms.contains(c)) {
        forms.push(c);
    }
    Some(Root { name: name.to_string(), forms, below })
}

fn roots() -> Arc<Vec<Root>> {
    static ROOTS: defaults::Cache<Vec<Root>> = defaults::Cache::new();
    ROOTS.get_or_init(|| {
        let home = std::env::var_os(crate::bootstrap::HOME_ENV).filter(|h| !h.is_empty()).map(PathBuf::from);
        let home = home.as_deref();
        let places = defaults::list("fsgate.places").into_iter().filter_map(|n| root_of(n, home, 0));
        let volumes = defaults::list("fsgate.volume_roots").into_iter().filter_map(|n| root_of(n, home, 1));
        places.chain(volumes).collect()
    })
}

/// Whether the gate is on. Defaults older than this binary ship no gate: a missing key must not end the process.
fn enabled() -> bool {
    defaults::text_if_shipped("fsgate.wait_label").is_some() && defaults::num("fsgate.enabled") == 1
}

/// The guarded place `path` lies in, by its text alone (no I/O, case-insensitive). `None` for a relative path, a path outside
/// every place, or with `fsgate.enabled` 0. A link into a place is not followed here: see [`guarded`].
pub fn place_of(path: &Path) -> Option<Place> {
    if !path.is_absolute() || !enabled() {
        return None;
    }
    let written = parts(path);
    let folded = lower(written.clone());
    #[cfg(any(test, feature = "test-hooks"))]
    {
        if let Some((root, _)) = test_roots().iter().find(|(root, _)| folded.starts_with(&lower(parts(root)))) {
            return Some(Place(root.to_string_lossy().into_owned()));
        }
    }
    for r in roots().iter() {
        for form in r.forms.iter().filter(|f| folded.starts_with(f)) {
            if r.below == 0 {
                return Some(Place(r.name.clone()));
            }
            if let Some(below) = written.get(form.len()..form.len() + r.below) {
                return Some(Place(format!("{}/{}", r.name, below.join("/"))));
            }
        }
    }
    None
}

/// The guarded place `path` leads to and the path that says so: by its text ([`place_of`]), else by its real path (of the file, or
/// of its folder for a file that does not exist yet).
fn guarded(path: &Path) -> Option<(Place, PathBuf)> {
    if let Some(place) = place_of(path) {
        return Some((place, path.to_path_buf()));
    }
    if !path.is_absolute() || !enabled() {
        return None;
    }
    let real = std::fs::canonicalize(path).ok().or_else(|| Some(std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?)))?;
    place_of(&real).map(|place| (place, real))
}

/// Whether an open of `path` is gated: it leads into a guarded place.
pub fn guards(path: &Path) -> bool {
    guarded(path).is_some()
}

/// The state of one place that has had a stuck helper.
struct Mark {
    stuck: u64,
    marked: bool,
    tried: Instant,
}

#[derive(Default)]
struct Gate {
    places: HashMap<String, Mark>,
}

static GATE: OnceLock<Mutex<Gate>> = OnceLock::new();

fn gate() -> MutexGuard<'static, Gate> {
    GATE.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a call for `place` must answer blocked without trying.
fn closed(g: &Gate, place: &Place) -> bool {
    let retry = defaults::millis("fsgate.retry_ms");
    let each = defaults::num("fsgate.max_place_threads");
    // a place counts for at most its own cap: one that never answers never closes the others
    let all: u64 = g.places.values().map(|m| m.stuck.min(each)).sum();
    all >= defaults::num("fsgate.max_threads") || g.places.get(&place.0).is_some_and(|m| m.stuck >= each || (m.marked && m.tried.elapsed() < retry))
}

/// The helper's side of one gated call. Its answer and the worker's "timed out" are both decided under the gate lock, so a mark
/// cannot stay behind after the helper is done; dropped without an answer (a panic, a thread that never started) it settles too.
struct Done<T> {
    tx: Option<mpsc::Sender<T>>,
    late: Arc<AtomicBool>,
    place: Place,
    retry: bool,
}

impl<T> Done<T> {
    fn finish(&mut self, value: Option<T>) {
        let Some(tx) = self.tx.take() else { return };
        let mut g = gate();
        let answered = value.is_some();
        // set only under this lock, so it is final here
        let late = self.late.load(Ordering::Relaxed);
        // a late answer is not sent (the worker stopped waiting): it is closed here, after the lock
        let unsent = match value {
            Some(v) if !late => tx.send(v).err().map(|e| e.0),
            v => v,
        };
        // under the lock: the worker never sees a closed channel before the marks are settled
        drop(tx);
        if let Some(m) = g.places.get_mut(&self.place.0) {
            if late {
                m.stuck = m.stuck.saturating_sub(1);
            }
            if answered && (late || self.retry) {
                m.marked = false;
            }
        }
        drop(g);
        // closing a file or a listing in a guarded place may itself wait: never under the gate lock
        drop(unsent);
    }
}

impl<T> Drop for Done<T> {
    fn drop(&mut self) {
        self.finish(None);
    }
}

/// `fsgate.wait_ms`, stretched on a loaded machine the way the watchdog's limits are, at most by
/// `fsgate.load_scale_max_permille`.
fn wait_limit() -> Duration {
    let factor = crate::loadscale::factor_permille(
        crate::loadscale::per_core(),
        defaults::num("fsgate.load_scale_max_permille"),
        defaults::num("daemon.load_scale_step_permille"),
    );
    Duration::from_millis(crate::loadscale::scale(defaults::num("fsgate.wait_ms"), factor))
}

/// Runs `op`, which opens or lists `path`. Outside a guarded place it runs here; inside one, on a helper thread that is waited for
/// at most `fsgate.wait_ms` (see [`wait_limit`]), and no longer than the request has left ([`crate::deadline::clamp`]).
///
/// # Errors
/// [`Blocked::Waiting`] when the helper did not answer in time, or the place is marked blocked, or too many helpers are stuck, or
/// the request has no time left (then nothing is tried and nothing is marked).
pub fn run<T: Send + 'static>(path: &Path, op: impl FnOnce() -> T + Send + 'static) -> Result<T, Blocked> {
    match guarded(path) {
        Some((place, real)) => helper(place, &real, op),
        None => Ok(op()),
    }
}

/// The helper side of [`run`], for a path already known to lead to `place`.
fn helper<T: Send + 'static>(place: Place, real: &Path, op: impl FnOnce() -> T + Send + 'static) -> Result<T, Blocked> {
    let wait = crate::deadline::clamp(wait_limit());
    // with no time left there is no answer to wait for: a helper would only be counted stuck and its place marked
    if wait.is_zero() {
        return Err(Blocked::Waiting(place));
    }
    let retry = {
        let mut g = gate();
        if closed(&g, &place) {
            return Err(Blocked::Waiting(place));
        }
        match g.places.get_mut(&place.0).filter(|m| m.marked) {
            // the one new attempt of this retry window: the others see it was just tried
            Some(m) => {
                m.tried = Instant::now();
                true
            }
            None => false,
        }
    };
    let (tx, rx) = mpsc::channel();
    let late = Arc::new(AtomicBool::new(false));
    let mut done = Done { tx: Some(tx), late: Arc::clone(&late), place: place.clone(), retry };
    #[cfg(any(test, feature = "test-hooks"))]
    let hold = hold_of(real);
    #[cfg(not(any(test, feature = "test-hooks")))]
    let _ = real;
    let spawned = crate::threads::spawn_named("ah-fsgate".to_string(), move || {
        #[cfg(any(test, feature = "test-hooks"))]
        {
            // blocks until a writer opens the pipe: the stand-in for the user's answer
            hold.into_iter().for_each(|pipe| drop(File::open(pipe)));
        }
        let value = op();
        done.finish(Some(value));
    });
    if let Err(e) = spawned {
        crate::discard::note("fsgate_spawn_failed", &e.to_string());
        return Err(Blocked::Waiting(place));
    }
    let got = {
        let _wait = crate::deadline::waiting(defaults::text("fsgate.wait_label"), "");
        rx.recv_timeout(wait)
    };
    if let Ok(v) = got {
        return Ok(v);
    }
    let mut g = gate();
    match rx.try_recv() {
        Ok(v) => Ok(v),
        Err(mpsc::TryRecvError::Disconnected) => Err(Blocked::Waiting(place)),
        Err(mpsc::TryRecvError::Empty) => {
            late.store(true, Ordering::Relaxed);
            let m = g.places.entry(place.0.clone()).or_insert(Mark { stuck: 0, marked: false, tried: Instant::now() });
            m.stuck += 1;
            m.marked = true;
            m.tried = Instant::now();
            drop(g);
            crate::discard::note("fsgate_blocked", &place.0);
            Err(Blocked::Waiting(place))
        }
    }
}

/// Whether `path` leads to a place that is marked blocked: a helper is stuck on it and none has returned since. No open and no
/// thread (with a marked place, the path's links are resolved): for a caller about to hand the path to a child process.
pub fn is_marked(path: &Path) -> bool {
    if !gate().places.values().any(|m| m.marked) {
        return false;
    }
    guarded(path).is_some_and(|(p, _)| gate().places.get(&p.0).is_some_and(|m| m.marked))
}

/// The places marked blocked, without ever waiting for the lock (the watchdog asks).
pub fn marked() -> Vec<String> {
    let Some(Ok(g)) = GATE.get().map(Mutex::try_lock) else { return Vec::new() };
    let mut out: Vec<String> = g.places.iter().filter(|(_, m)| m.marked).map(|(p, _)| p.clone()).collect();
    out.sort();
    out
}

/// Whether the permission bits of `path` refuse this user the read by themselves (or a folder above it refuses the look), so a
/// refused open says nothing about macOS privacy. Supplementary groups and access lists are not looked at.
fn mode_refuses(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let m = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return e.raw_os_error() == Some(libc::EACCES),
    };
    // SAFETY: geteuid and getegid take nothing and cannot fail.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    let read = if m.uid() == uid {
        0o400
    } else if m.gid() == gid {
        0o040
    } else {
        0o004
    };
    uid != 0 && m.mode() & read == 0
}

/// Whether `path` cannot be read because of the place it is in: opens it (never waiting on a pipe) and reports a wait or a
/// refusal the file mode does not explain. `None` outside every guarded place (nothing is opened) and for any other outcome.
pub fn blocked(path: &Path) -> Option<Blocked> {
    let (place, real) = guarded(path)?;
    let owned = path.to_path_buf();
    let probe = move || OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(owned).map(drop);
    match helper(place.clone(), &real, probe) {
        Err(b) => Some(b),
        Ok(Err(e)) if matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES)) && !mode_refuses(&real) => Some(Blocked::Denied(place)),
        Ok(_) => None,
    }
}

/// `options.open(path)` through the gate.
///
/// # Errors
/// The error of the open; `WouldBlock` when its place is blocked.
pub fn open_with(path: &Path, options: &OpenOptions) -> io::Result<File> {
    let Some((place, real)) = guarded(path) else { return options.open(path) };
    let (owned, options) = (path.to_path_buf(), options.clone());
    helper(place, &real, move || options.open(owned))?
}

/// `File::open` through the gate.
///
/// # Errors
/// As [`open_with`].
pub fn open(path: &Path) -> io::Result<File> {
    open_with(path, OpenOptions::new().read(true))
}

/// `std::fs::read` through the gate: the open is gated, the read runs on the caller.
///
/// # Errors
/// As [`open_with`], or the error of the read.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    io::Read::read_to_end(&mut open(path)?, &mut out)?;
    Ok(out)
}

/// `std::fs::read_to_string` through the gate.
///
/// # Errors
/// As [`read`], or `InvalidData` for text that is not UTF-8.
pub fn read_to_string(path: &Path) -> io::Result<String> {
    let mut out = String::new();
    io::Read::read_to_string(&mut open(path)?, &mut out)?;
    Ok(out)
}

/// `std::fs::read_dir` through the gate.
///
/// # Errors
/// As [`open_with`].
pub fn read_dir(path: &Path) -> io::Result<ReadDir> {
    let Some((place, real)) = guarded(path) else { return std::fs::read_dir(path) };
    let owned = path.to_path_buf();
    helper(place, &real, move || std::fs::read_dir(owned))?
}

/// The environment variable naming the pipe that stands for the user's answer, for a daemon under test.
#[cfg(any(test, feature = "test-hooks"))]
pub const TEST_HOLD_ENV: &str = "AH_ENGINE_TEST_FS_HOLD";

#[cfg(any(test, feature = "test-hooks"))]
fn test_roots() -> MutexGuard<'static, Vec<(PathBuf, PathBuf)>> {
    static ROOTS: OnceLock<Mutex<Vec<(PathBuf, PathBuf)>>> = OnceLock::new();
    ROOTS.get_or_init(Default::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Tests only: guard `root` too, and make every helper for a path below it first open the named pipe `hold`.
#[cfg(any(test, feature = "test-hooks"))]
pub fn test_place(root: &Path, hold: &Path) {
    test_roots().push((root.to_path_buf(), hold.to_path_buf()));
}

#[cfg(any(test, feature = "test-hooks"))]
fn hold_of(path: &Path) -> Option<PathBuf> {
    let found = test_roots().iter().find(|(root, _)| path.starts_with(root)).map(|(_, pipe)| pipe.clone());
    found.or_else(|| std::env::var_os(TEST_HOLD_ENV).map(PathBuf::from))
}

/// The gate's stuck count is one per process: the unit tests that hold helpers run one at a time.
#[cfg(test)]
pub(crate) static TEST_SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    /// A guarded folder holding one file, with the pipe that stands for the user's answer.
    fn place(tag: &str) -> (PathBuf, PathBuf) {
        let dir = crate::testtmp::path(format!("ah-fsgate-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("guarded")).unwrap();
        // canonical, so a path reached through a link compares equal
        let root = std::fs::canonicalize(dir.join("guarded")).unwrap();
        std::fs::write(root.join("f"), "x").unwrap();
        let pipe = dir.join("answer");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        test_place(&root, &pipe);
        (root, pipe)
    }

    /// Opens the write end and keeps it: every held and later open of the pipe then returns. For reading too: a write-only open
    /// waits for a reader, so with no helper held it would hang the test instead of letting it fail.
    fn approve(pipe: &Path) -> File {
        OpenOptions::new().read(true).write(true).open(pipe).unwrap()
    }

    fn until_clear(root: &Path) {
        let limit = Instant::now() + Duration::from_secs(10);
        while is_marked(&root.join("f")) {
            assert!(Instant::now() < limit, "the mark never cleared");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The read once it works: a loaded machine may take longer than one wait, which marks the place again until the helper
    /// returns.
    fn read_when_clear(file: &Path) -> String {
        let limit = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = read_to_string(file) {
                return text;
            }
            assert!(Instant::now() < limit, "the file was never readable");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_held_open_returns_within_the_limit_then_at_once_and_the_answer_clears_the_mark() {
        let _one = TEST_SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, pipe) = place("held");
        let file = root.join("f");
        let started = Instant::now();
        assert!(matches!(blocked(&file), Some(Blocked::Waiting(_))));
        assert!(started.elapsed() < Duration::from_secs(5));
        let again = Instant::now();
        assert_eq!(open(&file).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(again.elapsed() < defaults::millis("fsgate.wait_ms"));
        let writer = approve(&pipe);
        until_clear(&root);
        assert_eq!(read_when_clear(&file), "x");
        drop(writer);
    }

    #[test]
    fn at_the_cap_of_stuck_helpers_the_answer_is_blocked_at_once() {
        let _one = TEST_SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let max = defaults::num("fsgate.max_threads");
        let held: Vec<(PathBuf, PathBuf)> = (0..=max).map(|i| place(&format!("cap{i}"))).collect();
        for (root, _) in held.iter().take(max as usize) {
            assert!(blocked(&root.join("f")).is_some());
        }
        let last = held.last().unwrap();
        let started = Instant::now();
        assert!(blocked(&last.0.join("f")).is_some());
        assert!(started.elapsed() < defaults::millis("fsgate.wait_ms"));
        let writers: Vec<File> = held.iter().take(max as usize).map(|(_, p)| approve(p)).collect();
        for (root, _) in held.iter().take(max as usize) {
            until_clear(root);
        }
        drop(writers);
    }

    #[test]
    fn one_place_that_never_answers_does_not_close_another() {
        let _one = TEST_SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let (dead, dead_pipe) = place("dead");
        let (live, live_pipe) = place("live");
        // as many calls at once as the total cap: they may all be admitted before the first one times out
        let calls: Vec<_> = (0..defaults::num("fsgate.max_threads"))
            .map(|_| {
                let file = dead.join("f");
                std::thread::spawn(move || blocked(&file))
            })
            .collect();
        for call in calls {
            assert!(call.join().unwrap().is_some());
        }
        let writer = approve(&live_pipe);
        assert_eq!(read_when_clear(&live.join("f")), "x");
        let release = approve(&dead_pipe);
        until_clear(&dead);
        drop((writer, release));
    }

    #[test]
    fn a_link_into_a_guarded_place_is_gated() {
        let _one = TEST_SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, pipe) = place("linked");
        let link = root.parent().unwrap().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let file = link.join("f");
        assert_eq!(place_of(&file), None);
        assert!(matches!(blocked(&file), Some(Blocked::Waiting(_))));
        assert!(is_marked(&file));
        assert_eq!(read_dir(&link).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        let writer = approve(&pipe);
        until_clear(&root);
        assert_eq!(read_when_clear(&file), "x");
        drop(writer);
    }

    #[test]
    fn a_request_with_no_time_left_is_answered_blocked_and_marks_nothing() {
        let _one = TEST_SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, pipe) = place("late");
        let file = root.join("f");
        // arrived long ago: past every ceiling
        crate::deadline::begin(Instant::now().checked_sub(Duration::from_secs(3600)).unwrap());
        let got = blocked(&file);
        let marked = is_marked(&file);
        crate::deadline::end();
        assert!(matches!(got, Some(Blocked::Waiting(_))));
        assert!(!marked, "a call that waited for nothing marked its place");
        // outside the request the next call starts a helper
        assert!(blocked(&file).is_some());
        let writer = approve(&pipe);
        until_clear(&root);
        assert_eq!(read_when_clear(&file), "x");
        drop(writer);
    }

    #[test]
    fn the_longest_wait_fits_the_clients_deadline() {
        let longest = crate::loadscale::scale(defaults::num("fsgate.wait_ms"), defaults::num("fsgate.load_scale_max_permille"));
        assert!(longest <= 250, "{longest}");
        assert!(longest < defaults::num("client.deadline_ms"));
    }

    #[test]
    fn a_path_outside_every_place_runs_on_the_caller() {
        let here = std::thread::current().id();
        let ran = run(Path::new("/usr/bin/env"), move || std::thread::current().id()).unwrap();
        assert_eq!(ran, here);
        assert_eq!(place_of(Path::new("relative/path")), None);
        assert_eq!(blocked(Path::new("/nonexistent-ah/x")), None);
    }

    #[test]
    fn a_volume_is_placed_by_the_folder_below_the_root_and_case_does_not_matter() {
        let of = |p: &str| place_of(Path::new(p)).map(|p| p.to_string());
        assert_eq!(of("/volumes/Stick/a/b"), Some("/Volumes/Stick".to_string()));
        assert_eq!(of("/Volumes"), None);
        assert_eq!(of("/Volumes/a/../.."), None);
    }
}
