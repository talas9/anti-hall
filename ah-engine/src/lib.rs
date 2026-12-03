//! anti-hall engine: a tiny hook daemon + client. See README.md.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
// D12 stages indexing/slicing with a ratchet test while request-path sites are converted.
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
pub mod agents;
pub mod dsact;
pub mod ghrt;
/// Process watch: orphan sweep, resource and disk warnings.
pub mod script;

/// The generated schema of this build (what `init()` installs): the settings keys the engine's sources read, collected by `build.rs`.
pub fn generated_schema() -> &'static [(&'static str, defaults::Kind)] {
    schema::REQUIRED
}

mod schema {
    //! The keys this build reads (collected from the source by `build.rs`): a plugin whose defaults lack one is rejected at load.
    use ah_core::defaults::Kind;
    mod generated {
        include!(concat!(env!("OUT_DIR"), "/required_keys.rs"));
    }
    pub(super) use generated::REQUIRED;
}

/// Start-up of the engine library: fill every registry slot ([`registry::SLOTS`]) with this build's implementations. Every
/// entry point (the binaries, the facade's integration tests, benches, examples) calls it first; idempotent.
pub fn init() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        install_package_version(env!("CARGO_PKG_VERSION"));
        defaults::install_schema(generated_schema());
        // every other slot is filled by the crate whose code provides it (`install_layer` of each, lower crates first)
        ah_daemon::install_layer();
    });
}

#[cfg(test)]
#[path = "../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// Runs [`init`] before `main` of every lib unit-test process (nextest runs each test in its own process, so a per-test call would be
/// missed by whichever test reaches a registry slot first, and an empty slot could let a test pass for the wrong reason). The same
/// std-only pre-main pattern as `tests/common/mod.rs`; `init()` is idempotent. Test builds only.
#[cfg(test)]
#[used]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(any(target_os = "linux", target_os = "android"), unsafe(link_section = ".init_array"))]
static ENGINE_INIT_BEFORE_MAIN: extern "C" fn() = {
    extern "C" fn run() {
        ah_core::testkit::isolate();
        init();
    }
    run
};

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
pub use ah_ops::*;
#[rustfmt::skip]
pub use ah_checks::checks;
#[rustfmt::skip]
pub use ah_daemon::dispatch;
#[rustfmt::skip]
pub use ah_ops::setup;
#[rustfmt::skip]
pub use ah_ops::web;
#[rustfmt::skip]
pub use ah_daemon::*;
// every crate defines its own `install_layer`; the facade names the top one explicitly so the glob re-exports do not clash
pub use ah_daemon::install_layer;
