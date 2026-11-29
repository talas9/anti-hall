//! Run-time test isolation (#848, design v2 §2.5). A unit test of this crate is isolated by `cfg(test)`; a test of ANOTHER crate of
//! the engine (once it is a workspace) links this crate as a normal, non-test library, where `cfg(test)` is off. Such a test calls
//! [`isolate`] first, which switches the same behaviour on at run time, in this process only:
//! - the state directory is the scratch `target/test-state` of the checkout (what `cfg(test)` gives), never the real HOME;
//! - telemetry events wait in the thread's batch (`telemetry::emit::take_queued`) instead of being written to the inbox.
//!
//! Nothing in a production process calls [`isolate`]: the integration tests build the engine with the `test-hooks` features on and
//! the release build never does, so the shipped binary is a different build from the one the tests run. In a production process
//! [`isolated`] is one relaxed atomic load that reads `false`.
use std::sync::atomic::{AtomicBool, Ordering};

static ISOLATED: AtomicBool = AtomicBool::new(false);

/// Isolate this test process from the real home: see the module docs. Idempotent; never undone.
pub fn isolate() {
    ISOLATED.store(true, Ordering::Relaxed);
    ah_loadscale::loadscale::use_test_load(); // the load average stand-in: a loaded test machine moves no deadline
}

/// Has this process been isolated by [`isolate`] (or is this a unit-test build of this crate)?
pub fn isolated() -> bool {
    cfg!(test) || ISOLATED.load(Ordering::Relaxed)
}

/// A unique temporary state directory for tests, removed when the returned guard drops.
pub struct TempDir(pub std::path::PathBuf);

impl TempDir {
    /// A fresh directory under the system temp dir named after `tag`.
    pub fn new(tag: &str) -> TempDir {
        use std::sync::atomic::AtomicU64;
        static N: AtomicU64 = AtomicU64::new(0);
        // removed by the guard's own `Drop`, so it needs no `testtmp` registration
        let mut p = std::env::temp_dir();
        p.push(format!("ah-db-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        crate::discard::harmless(std::fs::remove_dir_all(&p)); // keep: cleanup that raced; an absent file is the goal state
        crate::discard::harmless(std::fs::create_dir_all(&p)); // keep: the write that follows fails too when the directory is missing
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        crate::discard::harmless(std::fs::remove_dir_all(&self.0)); // keep: cleanup that raced; an absent file is the goal state
    }
}

/// Unit-test start-up shared by every crate of the engine: isolate the process from the real home and give the upward slots a
/// higher crate fills in production neutral stand-ins (the real ones are exercised by the facade's tests, which link every crate).
/// Idempotent. Only for test builds: reached through the crate's own `cfg(test)` and through the `test-hooks` feature.
#[cfg(any(test, feature = "test-hooks"))]
pub fn init_neutral() {
    isolate();
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        crate::defaults::install_hooks_validator(|_| Ok(()));
        crate::defaults::install_daemon_down(|| false);
        crate::procwatch::shared::install_settings(
            |_, e| e.get("default").and_then(crate::defaults::V::as_bool).unwrap_or(false),
            |_, e| e.get("default").and_then(crate::defaults::V::as_integer).unwrap_or(0) as f64,
            |_, e| e.str_field("default").to_string(),
        );
        crate::metrics::install_sink(|| false, |_, _, _| {});
    });
}

/// Declares the pre-`main` hook of a crate's unit-test binary: runs [`init_neutral`] before `main` of every test process (nextest
/// runs each test in its own process, so a per-test call would be missed by whichever test reaches a slot first). The same
/// std-only pre-main pattern as the facade's `tests/common/mod.rs`. Use at a crate's root, under `#[cfg(test)]`.
#[cfg(any(test, feature = "test-hooks"))]
#[macro_export]
macro_rules! test_init_before_main {
    ($layer:path) => {
        #[used]
        #[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
        #[cfg_attr(any(target_os = "linux", target_os = "android"), unsafe(link_section = ".init_array"))]
        static CRATE_TEST_INIT_BEFORE_MAIN: extern "C" fn() = {
            extern "C" fn run() {
                $crate::testkit::isolate();
                $layer();
                $crate::testkit::init_neutral();
            }
            run
        };
    };
}
