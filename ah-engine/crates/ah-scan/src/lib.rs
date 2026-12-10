//! ah-scan: layer `scan` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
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
pub mod ownerforce;
pub mod primproof;
pub mod promptorigin;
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

/// Fills the registry slots of the lower layers that this crate's code provides (#848): the lower crates' own first, then this one's.
/// Idempotent. The facade's `init()` calls the top crate's; a crate's unit tests call their own before `main`.
pub fn install_layer() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ah_store::install_layer();
        health::install_binguard(health::BinGuardHooks {
            cooldown_binary_replaced: binguard::cooldown_binary_replaced,
            last_rollback: binguard::last_rollback,
            on_crashloop_trip: binguard::on_crashloop_trip,
        });
        defaults::install_hooks_validator(hookcfg::check_shipped);
        procwatch::shared::install_settings(checks::guardkit::settings::get_bool, checks::guardkit::settings::get_number, checks::guardkit::settings::get_enum);
    });
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
