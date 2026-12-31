//! ah-ops: layer `ops` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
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
pub use ah_mesh::*;
#[rustfmt::skip]
pub use ah_agents::*;
#[rustfmt::skip]
pub use ah_checks::checks;
#[rustfmt::skip]
pub use ah_checks::script;
pub mod audit;
pub mod autorotate;
pub mod currency;
#[cfg(feature = "diag")]
pub mod diag;
pub mod doctor;
pub mod hooksgen;
pub mod memdiag;
pub mod migration;
pub mod nodeback;
pub mod operator;
pub mod ops;
pub mod refresh;
pub mod retention;
pub mod setup;
pub mod web;
pub mod webcli;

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
        ah_checks::install_layer();
        meshup::install_upgrade(meshup::MeshUpgrade {
            compat_cached: refresh::devswarm_compat::cached,
            conserving_active: ops::codex::conserving_active,
            upgrade_hooks: hooksgen::upgrade_hooks,
            write_changed: operator::install_codex::write_changed,
            upgrade_commands: |home, cwd, env, dry| ops::slcfg::upgrade_commands(home, cwd, env, dry).into_iter().map(|u| (u.status, u.msg)).collect(),
        });
        script::host_port::install_jev_review(script::host_port::JevReview {
            due: setup::jev_setup::review::hook_review_due,
            shown: setup::jev_setup::review::hook_reminder_shown,
        });
        client::install_kickstart(setup::supervise::kickstart);
    });
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
