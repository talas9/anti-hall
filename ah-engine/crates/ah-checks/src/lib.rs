//! ah-checks: layer `host` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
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
pub mod checks;
pub mod script;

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
        ah_agents::install_layer();
        checks::install_host();
        script::host::install_up(script::host::HostUp {
            rec_json: script::host_d::rec_json,
            tracked_agents: tracked_agents_json,
            owner_named: agents::owner_named,
            read_tail: checks::compact_decl::read_tail,
            contains_ci: checks::compact_decl::contains_ci,
            turn_texts: checks::compact_decl::turn_texts,
        });
        script::host::register_host(script::host_b3::install);
        script::host::register_host(script::host_d::install);
        script::host::register_host(script::host_mesh::install);
        script::host::register_host(script::host_childturn::install);
        script::host::register_host(script::host_parentinbox::install);
        script::host::register_host(script::host_seat::install);
        script::host::register_host(script::host_port::install);
        script::host::register_call_hooks(script::host::CallHooks {
            reset: Some(script::host_mesh::reset_call),
            end: Some(script::host_mesh::drop_store_cache),
        });
        script::host::register_call_hooks(script::host::CallHooks { reset: Some(script::host_seat::reset_call), end: None });
        script::host::register_call_hooks(script::host::CallHooks { reset: Some(script::host_childturn::reset_call), end: None });
        script::host::register_call_hooks(script::host::CallHooks {
            reset: Some(script::host_parentinbox::reset_call),
            end: Some(script::host_parentinbox::end_call),
        });
        checks::taskstate::store::install_guard_open(script::host_d::guard_open_tasks);
    });
}

/// The tracker's liveness rows for the script host (the `HOST_UP` slot): the request's settings become the tracker's environment.
fn tracked_agents_json(settings: &checks::git::util::Settings, session: &str, transcript: &str, cwd: &str) -> String {
    let env = agents::Env {
        home: std::path::PathBuf::from(&settings.home),
        now_ms: script::host::now_ms() as u64,
        plugin_root: defaults::root(),
        use_cli: false,
        settings: settings.clone(),
        act: false,
        spawn_env: agents::real_spawn_env(),
        hosts: agents::HostCache::default(),
    };
    serde_json::to_string(&agents::guard_rows(&env, session, transcript, cwd)).unwrap_or_default()
}

// Unit-test start-up: isolate from the real home and fill the upward slots with neutral stand-ins before `main` of every test process.
#[cfg(test)]
ah_core::test_init_before_main!(crate::install_layer);
