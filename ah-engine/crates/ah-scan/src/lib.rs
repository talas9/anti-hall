//! ah-scan: layer `scan` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
pub use ah_shellwords::*;
pub use ah_loadscale::*;
pub use ah_core::*;
pub use ah_store::*;
pub mod binguard;
pub mod cfgstore;
pub mod checks;
pub mod config;
pub mod failopen;
pub mod hookcfg;
pub mod hookio;
pub mod install;
pub mod layers;
pub mod load;
pub mod roles;
pub mod rules;
pub mod setup;
pub mod transcript;

/// Unit tests only: scratch dirs swept at process exit (one shared file with the facade and the test crates).
#[cfg(any(test, feature = "test-hooks"))]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Unit-test start-up of this crate: the upward slots a higher crate fills in production stay at their neutral defaults here
/// (the facade's tests link every crate and exercise the real ones). Idempotent.
#[cfg(test)]
pub fn init() {}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!();
