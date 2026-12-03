//! ah-ipc: layer `ipc` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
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
pub mod client;

/// Unit tests only: scratch dirs swept at process exit (one shared file with the facade and the test crates).
#[cfg(test)]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Fills the registry slots of the lower layers that this crate's code provides (#848): the lower crates' own first, then this one's.
/// Idempotent. The facade's `init()` calls the top crate's; a crate's unit tests call their own before `main`.
pub fn install_layer() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        ah_scan::install_layer();
        defaults::install_daemon_down(client::daemon_down_marked);
        telemetry::cli::install_ctl_json(client::ctl_json);
        spool::install_client(spool_exchange, |why| client::start_daemon(true, why).is_some());
    });
}

/// The spool's exchange with the daemon (the `SPOOL_EXCHANGE` slot): the client's answer narrowed to what the spool tells apart.
fn spool_exchange(sock: &std::path::Path, payload: &[u8], deadline: std::time::Duration) -> spool::Answer {
    match client::exchange(sock, payload, deadline) {
        client::Exch::Reply(k, body) => spool::Answer::Reply(k, body),
        client::Exch::Absent => spool::Answer::Absent,
        _ => spool::Answer::Other,
    }
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
