//! ah-mesh: layer `mesh` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
// rustfmt would reorder these re-exports, which makes some globs "unused" to rustc; keep the order
#[rustfmt::skip]
pub use ah_shellwords::*;
#[rustfmt::skip]
pub use ah_loadscale::*;
#[rustfmt::skip]
pub use ah_core::*;
#[rustfmt::skip]
pub use ah_store::*;
#[rustfmt::skip]
pub use ah_scan::*;
#[rustfmt::skip]
pub use ah_ipc::*;
#[rustfmt::skip]
pub use ah_jev::*;
#[rustfmt::skip]
pub use ah_harness::*;
pub mod devswarm_rt;
pub mod dsact;
pub mod dssup;
pub mod dswire;
pub mod ghrt;
pub mod mesh;
pub mod meshup;
pub mod meshw;
pub mod migrate;
pub mod seatverdict;
pub mod wakew;

/// Unit tests only: scratch dirs swept at process exit (one shared file with the facade and the test crates).
#[cfg(any(test, feature = "test-hooks"))]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Unit tests only: the fixture that activates a shipped-inactive harness through the owner's trusted override.
#[cfg(test)]
#[path = "../../../tests/common/harness_fixture.rs"]
pub(crate) mod harness_fixture;

/// Fills the registry slots of the lower layers that this crate's code provides (#848): the lower crates' own first, then this one's.
/// Idempotent. The facade's `init()` calls the top crate's; a crate's unit tests call their own before `main`.
pub fn install_layer() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ah_harness::install_layer();
        ah_ipc::install_layer();
        ah_jev::install_layer();
        jev::sweep::install_host(dswire::jevhost::host());
        threads::install_probes(work_probes);
    });
}

/// The work counters of the mesh subsystems, for `threads::work` (the `THREADS_PROBES` slot).
fn work_probes(put: &mut dyn FnMut(&str, u64)) {
    use std::sync::atomic::Ordering::Relaxed;
    for (k, n) in dswire::watching::work::snapshot() {
        put(&format!("dswire_{k}"), n);
    }
    put("dswire_reconciles", dswire::global().map_or(0, |w| w.reconciles()));
    put("probe_files_read", devswarm_rt::sources::PROBE_FILES_READ.load(Relaxed));
    put("probe_cache_hits", devswarm_rt::sources::PROBE_CACHE_HITS.load(Relaxed));
    put("probe_bytes_read", devswarm_rt::sources::PROBE_BYTES_READ.load(Relaxed));
    put("git_runs", dswire::facts::GIT_RUNS.load(Relaxed));
    put("git_cache_hits", dswire::facts::GIT_CACHE_HITS.load(Relaxed));
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
