//! ah-store: layer `store` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
pub use ah_shellwords::*;
pub use ah_loadscale::*;
pub use ah_core::*;
pub mod actlog;
pub mod backup;
pub mod budget;
pub mod db;
pub mod funnel;
pub mod impact;
pub mod learn;
pub mod maintain;
pub mod obs;
pub mod spool;
pub mod sql;
pub mod sqlalloc;
pub mod storage;
pub mod store;
pub mod telemetry;

/// Unit tests only: scratch dirs swept at process exit (one shared file with the facade and the test crates).
#[cfg(test)]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Unit-test start-up of this crate: the upward slots a higher crate fills in production stay at their neutral defaults here
/// (the facade's tests link every crate and exercise the real ones). Idempotent.
#[cfg(test)]
pub(crate) fn init() {}

/// Fills the registry slots of the lower layers that this crate's code provides (#848): the lower crates' own first, then this one's.
/// Idempotent. The facade's `init()` calls the top crate's; a crate's unit tests call their own before `main`.
pub fn install_layer() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        metrics::install_sink(telemetry::emit::in_daemon, |name, labels, by| telemetry::emit::queue(telemetry::emit::counter(name, labels, by)));
        capcore::install_note(|n| match n {
            capcore::Note::Advisory(k, m) => obs::counters::advisory(k, m),
            capcore::Note::Abandoned(site, why) => obs::counters::handback_why(obs::counters::Handback::Abandoned, site, why),
            capcore::Note::NoNodeAllow(ev) => telemetry::emit::event(telemetry::emit::no_node_path("capacity", ev, telemetry::event::Outcome::Allow)),
        });
    });
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
