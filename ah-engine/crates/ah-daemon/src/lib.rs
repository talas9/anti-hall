//! ah-daemon: layer `daemon` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
// rustfmt would reorder these re-exports, which makes some globs "unused" to rustc; keep the order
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
pub use ah_mesh::*;
#[rustfmt::skip]
pub use ah_agents::*;
#[rustfmt::skip]
pub use ah_ops::*;
#[rustfmt::skip]
pub use ah_checks::checks;
#[rustfmt::skip]
pub use ah_checks::script;
#[rustfmt::skip]
pub use ah_ops::setup;
#[rustfmt::skip]
pub use ah_ops::web;
/// What this build can do that an updater must know before it hands work to it (`version --json` lists them): a build fact, not a setting.
/// `install-routine`: `update --from-local <dir>` / `update --rollback` are the ONE install routine.
/// `routine_handoff`: the routine takes the shared update lock itself, accepts `--lock-held <dir>` (the caller holds it) and
/// `--handoff` (it releases the lock and the caller's stage when it ends, also on failure), and records a failed hand-off; it also
/// accepts `--channel <stable|dev>` (the failure record's channel).
/// `routine_allow_downgrade`: the routine accepts `--allow-downgrade <version>`, which lifts only the downgrade refusal for exactly
/// that target version.
pub const FEATURES: &[&str] = &["install-routine", "routine_handoff", "routine_allow_downgrade"];
pub mod cli;
pub mod daemon;
pub mod debug;
pub mod dispatch;
pub mod docs;
pub mod gitcache;
pub mod handovers;
pub mod overload;
pub mod schedule;
pub mod skillgen;

/// Unit tests only: scratch dirs swept at process exit (one shared file with the facade and the test crates).
#[cfg(any(test, feature = "test-hooks"))]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

#[cfg(test)]
#[path = "../../../tests/common/harness_fixture.rs"]
mod harness_fixture;

/// Unit-test start-up of this crate: the upward slots a higher crate fills in production stay at their neutral defaults here
/// (the facade's tests link every crate and exercise the real ones). Idempotent.
#[cfg(test)]
pub fn init() {}

/// Fills the registry slots of the lower layers that this crate's code provides (#848): the lower crates' own first, then this one's.
/// Idempotent. The facade's `init()` calls the top crate's; a crate's unit tests call their own before `main`.
pub fn install_layer() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ah_ops::install_layer();
        health::install_stop_context(dispatch::stopchan::health_to_context);
        rules::install_compose(skillgen::compose);
        migration::install_commands(|| cli::commands().into_iter().map(|c| (c.name, c.status)).collect());
        web::install_docs(docs::json);
    });
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
