//! ah-harness: layer `harness` of ah-engine (#848, T-119 #1106). The one seam between the engine and a host orchestrator
//! (DevSwarm, Orca, ...): per-harness mapping files `engine/defaults/harness/<name>.toml` (argv, parsing, error mapping,
//! detection, identity) and the engine-owned safety table `harness_ops.toml`. Lower crates are glob re-exported so
//! `crate::<mod>` paths resolve.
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
pub mod harness;
pub mod hcguard;

/// Unit tests only: scratch dirs swept at process exit (one shared file with the facade and the test crates).
#[cfg(test)]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Unit tests only: the fixture that activates a shipped-inactive harness through the owner's trusted override.
#[cfg(test)]
#[path = "../../../tests/common/harness_fixture.rs"]
pub(crate) mod harness_fixture;

/// Fills the registry slots of the lower layers that this crate's code provides (#848): the harness env names the request
/// environment forwards.
/// Idempotent.
pub fn install_layer() {
    ah_core::reqenv::install_harness_names(|| harness::detect::forward_names(&harness::load::current_readonly()));
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
