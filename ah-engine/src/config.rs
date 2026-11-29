//! Tunables, all overridable by `AH_ENGINE_*` env vars (tests shrink them to exercise limits fast).
use std::time::Duration;

/// Daemon-side limits.
#[derive(Debug, Clone)]
pub struct Config {
    /// Worker threads evaluating requests.
    pub workers: usize,
    /// Max connections waiting for a worker; beyond this the daemon answers BUSY.
    pub queue: usize,
    /// Max request bytes (larger -> ERR, the client falls back to Node).
    pub max_request: u64,
    /// Total time a client has to deliver its request.
    pub read_deadline: Duration,
    /// Time to write a reply.
    pub write_deadline: Duration,
    /// Per-request thread-CPU HARD budget for rule evaluation, in microseconds: past it the remaining checks defer (0 = none).
    pub eval_budget_us: u64,
    /// Per-request thread-CPU SOFT budget: past it the request is warned about and counted, nothing is cut.
    pub eval_soft_us: u64,
    /// Address-space/data limit applied with setrlimit, in MB (0 = none).
    pub mem_mb: u64,
    /// Percent of `mem_mb` at which the daemon recycles itself instead of waiting for the data-segment wall (0 = never).
    pub mem_recycle_pct: u64,
    /// Resident-set cap in KB; above it the daemon drains and exits cleanly (0 = none).
    pub rss_cap_kb: u64,
    /// How often the watchdog samples resident memory.
    pub rss_check: Duration,
    /// Watchdog: a worker busy longer than this, or an accept loop silent longer than `stall`, trips a drain+exit.
    pub stuck: Duration,
    /// An accept loop silent for longer than this trips a drain and exit.
    pub stall: Duration,
    /// How long the daemon may take from its start to the accept loop's first round before the watchdog calls it stalled.
    pub start_stall: Duration,
    /// How often the watchdog thread wakes to look at heartbeats.
    pub watchdog_tick: Duration,
    /// `nice` increment for the daemon process.
    pub nice: i32,
    /// Token buckets: requests/second and burst, per session and per project.
    pub session_rps: f64,
    /// Token-bucket burst per session.
    pub session_burst: f64,
    /// Sustained requests per second allowed per project.
    pub project_rps: f64,
    /// Token-bucket burst per project.
    pub project_burst: f64,
    /// Idle time after which the daemon exits; `None` keeps it resident (D7).
    pub idle_exit: Option<Duration>,
    /// Test-only control verbs (`CTL sleep`, `CTL stall`); never on unless the `test_hooks` env var is set.
    pub test_hooks: bool,
    /// Diagnostic note for reproducing allocator behaviour; the engine does not enable the OS facility itself.
    pub malloc_stack_logging: String,
}

impl Config {
    /// Read the limits from the shipped defaults, applying any `AH_ENGINE_*` overrides.
    pub fn from_env() -> Config {
        Config::from_effective(&crate::cfgstore::Effective::defaults())
    }

    /// Build the limits from a resolved config (`cfgstore`): defaults, user files and environment layered.
    pub fn from_effective(e: &crate::cfgstore::Effective) -> Config {
        let millis = |k: &str| Duration::from_millis(e.num(k));
        let num = |k: &str| e.num(k);
        Config {
            workers: num("daemon.workers") as usize,
            queue: num("daemon.queue") as usize,
            max_request: num("daemon.max_request"),
            read_deadline: millis("daemon.read_ms"),
            write_deadline: millis("daemon.write_ms"),
            eval_budget_us: num("daemon.eval_budget_us"),
            eval_soft_us: num("daemon.eval_soft_us"),
            mem_mb: num("daemon.mem_mb"),
            mem_recycle_pct: num("daemon.mem_recycle_pct"),
            rss_cap_kb: num("daemon.rss_cap_kb"),
            rss_check: millis("daemon.rss_check_ms"),
            stuck: millis("daemon.stuck_ms"),
            stall: millis("daemon.stall_ms"),
            start_stall: millis("daemon.start_stall_ms"),
            watchdog_tick: millis("daemon.watchdog_tick_ms"),
            nice: num("daemon.nice") as i32,
            session_rps: num("daemon.session_rps") as f64,
            session_burst: num("daemon.session_burst") as f64,
            project_rps: num("daemon.project_rps") as f64,
            project_burst: num("daemon.project_burst") as f64,
            idle_exit: idle_exit(num("daemon.idle_exit_s"), num("daemon.scratch_idle_exit_s"), &crate::paths::dir()),
            test_hooks: crate::defaults::env_var("test_hooks").is_some(),
            malloc_stack_logging: e.text("diagnostics.malloc_stack_logging"),
        }
    }
}

/// The directory with symlinks resolved (the nearest existing ancestor is resolved, so a path that is not created yet still
/// compares right).
fn resolved(p: &std::path::Path) -> std::path::PathBuf {
    let mut tail = Vec::new();
    let mut at = p;
    loop {
        if let Ok(r) = std::fs::canonicalize(at) {
            return tail.iter().rev().fold(r, |acc, c| acc.join(c));
        }
        match (at.parent(), at.file_name()) {
            (Some(up), Some(name)) => {
                tail.push(name.to_owned());
                at = up;
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// Whether `root` may serve as a scratch root: never the filesystem root, and never a directory that equals or contains this
/// user's real home (the passwd entry, not `$HOME`, which a test overrides) or the real state directory. A `TMPDIR` of `/` or
/// of the home directory would otherwise make every real daemon "scratch".
fn safe_scratch_root(root: &std::path::Path) -> bool {
    if root.parent().is_none() {
        return false;
    }
    let Some(home) = crate::checks::jsport::home::real_home() else { return true };
    let home = resolved(std::path::Path::new(&home));
    let state = home.join(crate::defaults::text("paths.base_dir")).join(crate::defaults::text("paths.state_dir"));
    !home.starts_with(root) && !state.starts_with(root)
}

/// Whether `dir` lies under a safe scratch root: the system temp directory or a `daemon.scratch_roots` entry (symlinks
/// resolved, so macOS `/tmp` and `/private/tmp` are one place).
pub fn is_scratch(dir: &std::path::Path) -> bool {
    let dir = resolved(dir);
    std::iter::once(std::env::temp_dir())
        .chain(crate::defaults::list("daemon.scratch_roots").into_iter().map(std::path::PathBuf::from))
        .map(|r| resolved(&r))
        .any(|root| safe_scratch_root(&root) && dir.starts_with(&root))
}

/// The idle exit of a daemon: `configured` seconds (0 = resident), cut to `scratch_cap` seconds when the state directory is scratch
/// (see `daemon.scratch_idle_exit_s`; 0 = no cap, and a resident daemon stays resident).
pub fn idle_exit(configured: u64, scratch_cap: u64, state_dir: &std::path::Path) -> Option<Duration> {
    let secs = match (configured, scratch_cap) {
        (0, _) => return None,
        (c, 0) => c,
        (c, cap) if is_scratch(state_dir) => c.min(cap),
        (c, _) => c,
    };
    Some(Duration::from_secs(secs))
}

/// Client-side limits.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Overall deadline for one engine exchange (connect + write + read).
    pub deadline: Duration,
    /// Breaker: `n` engine failures within `window` skip the engine for `cooldown`.
    pub breaker_n: usize,
    /// Window in which failures are counted toward the breaker.
    pub breaker_window: Duration,
    /// How long the breaker stays open once tripped.
    pub breaker_cooldown: Duration,
    /// Crash-loop: `n` daemon deaths within `window` stop respawning for `cooldown`.
    pub crash_n: usize,
    /// Window in which daemon deaths are counted.
    pub crash_window: Duration,
    /// How long respawning stays stopped after a crash loop.
    pub crash_cooldown: Duration,
    /// Spawn storm: `spawn_n` daemon starts within `spawn_window` count as a crash loop even when no crash was reported.
    pub spawn_n: usize,
    /// Window in which daemon starts are counted.
    pub spawn_window: Duration,
}

impl ClientConfig {
    /// Read the client limits from the shipped defaults, applying any `AH_ENGINE_*` overrides.
    pub fn from_env() -> ClientConfig {
        use crate::defaults::{millis, num, secs};
        ClientConfig {
            deadline: millis("client.deadline_ms"),
            breaker_n: num("client.breaker_n") as usize,
            breaker_window: secs("client.breaker_window_s"),
            breaker_cooldown: secs("client.breaker_cooldown_s"),
            crash_n: num("client.crash_n") as usize,
            crash_window: secs("client.crash_window_s"),
            crash_cooldown: secs("client.crash_cooldown_s"),
            spawn_n: num("client.spawn_n") as usize,
            spawn_window: secs("client.spawn_window_s"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{idle_exit, safe_scratch_root};
    use std::path::Path;
    use std::time::Duration;

    #[test]
    fn a_scratch_state_dir_caps_the_idle_exit_and_the_real_one_does_not() {
        let scratch = crate::testtmp::path(format!("ah-idle-cap-state-{}", std::process::id()));
        assert_eq!(idle_exit(1800, 180, &scratch), Some(Duration::from_secs(180)));
        assert_eq!(idle_exit(60, 180, &scratch), Some(Duration::from_secs(60)), "a shorter configured value stays");
        assert_eq!(idle_exit(1800, 0, &scratch), Some(Duration::from_secs(1800)), "0 turns the cap off");
        assert_eq!(idle_exit(0, 180, &scratch), None, "a daemon resident by choice stays resident");
        assert_eq!(idle_exit(1800, 180, Path::new("/nonexistent-home/.anti-hall/ah-engine")), Some(Duration::from_secs(1800)));
    }

    #[test]
    fn a_temp_root_that_is_slash_or_holds_the_real_home_is_no_scratch_root() {
        let home = crate::checks::jsport::home::real_home().expect("a passwd home");
        assert!(!safe_scratch_root(Path::new("/")));
        assert!(!safe_scratch_root(Path::new(&home)), "the home directory itself");
        assert!(!safe_scratch_root(Path::new(&home).parent().unwrap_or(Path::new("/"))), "the directory holding the home");
        assert!(safe_scratch_root(&std::env::temp_dir()));
    }
}
