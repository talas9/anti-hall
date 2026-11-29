//! ah-core: layer `core` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
pub use ah_shellwords::*;
pub use ah_loadscale::*;
pub mod atomic;
pub mod bootstrap;
pub mod buildid;
pub mod burst;
pub mod burstsym;
pub mod capcore;
pub mod clidata;
pub mod clientcfg;
pub mod compat;
pub mod crash;
pub mod daemonenv;
pub mod dbglog;
pub mod deadline;
pub mod defaults;
pub mod discard;
pub mod dispatch_rows;
pub mod envsnap;
pub mod error;
pub mod frame;
pub mod gate;
pub mod health;
pub mod hex;
pub mod isotime;
pub mod jsws;
pub mod limits;
pub mod mem;
pub mod memstat;
pub mod metrics;
pub mod paths;
pub mod proc;
pub mod procid;
pub mod procwatch;
pub mod qos;
pub mod registry;
pub mod repo;
pub mod reqenv;
pub mod rotate;
pub mod testkit;
pub mod threads;
pub mod tier;
pub mod tmpsweep;
pub mod verparse;
pub mod watch;
pub mod version;
pub mod web;
pub mod wire;
pub use version::{build_version, component_cmp, crate_version, install_package_version, legacy_scheme, set_build_version, version, version_cmp};

#[cfg(test)]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Unit-test start-up of this crate: the upward slots a higher crate fills in production get neutral stand-ins here (the real ones
/// are exercised by the facade's tests, which link every crate). Idempotent.
#[cfg(test)]
pub(crate) fn init() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        defaults::install_hooks_validator(|_| Ok(()));
        defaults::install_daemon_down(|| false);
        procwatch::shared::install_settings(
            |_, e| e.get("default").and_then(defaults::V::as_bool).unwrap_or(false),
            |_, e| e.get("default").and_then(defaults::V::as_integer).unwrap_or(0) as f64,
            |_, e| e.str_field("default").to_string(),
        );
        metrics::install_sink(|| false, |_, _, _| {});
    });
}

/// Runs [`init`] before `main` of every unit-test process of this crate (same pre-main pattern as the facade).
#[cfg(test)]
#[used]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(any(target_os = "linux", target_os = "android"), unsafe(link_section = ".init_array"))]
static CORE_INIT_BEFORE_MAIN: extern "C" fn() = {
    extern "C" fn run() {
        init();
    }
    run
};
