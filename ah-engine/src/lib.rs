//! anti-hall engine: a tiny hook daemon + client. See README.md.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
// D12 stages indexing/slicing with a ratchet test while request-path sites are converted.
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
pub mod actlog;
pub mod agents;
pub mod atomic;
pub mod audit;
pub mod backup;
pub mod binguard;
pub mod bootstrap;
pub mod budget;
pub mod buildid;
pub mod burst;
pub mod burstsym;
pub mod cfgstore;
pub mod checks;
pub mod capcore;
pub mod cli;
pub mod clidata;
pub mod client;
pub mod clientcfg;
pub mod compat;
pub mod config;
pub mod crash;
pub mod currency;
pub mod daemon;
pub mod daemonenv;
pub mod db;
pub mod deadline;
pub mod dbglog;
pub mod debug;
pub mod defaults;
pub mod delivery;
pub mod devswarm_rt;
#[cfg(feature = "diag")]
pub mod diag;
pub mod discard;
pub mod dispatch;
pub mod dispatch_rows;
pub mod docs;
pub mod doctor;
pub mod dsact;
pub mod dssup;
pub mod dswire;
pub mod envsnap;
pub mod error;
pub mod failopen;
pub mod frame;
pub mod funnel;
pub mod gate;
pub mod ghrt;
pub mod gitcache;
pub mod handovers;
pub mod hcguard;
pub mod health;
pub mod hex;
pub mod hookcfg;
pub mod hookio;
pub mod hooksgen;
pub mod impact;
pub mod isotime;
pub mod jsws;
pub mod install;
pub mod jev;
pub mod judge;
pub mod layers;
pub mod learn;
pub mod limits;
pub mod load;
pub mod maintain;
pub mod mem;
pub mod memdiag;
pub mod memstat;
pub mod mesh;
pub mod meshup;
pub mod meshw;
pub mod metrics;
pub mod migrate;
pub mod migration;
pub mod nodeback;
pub mod obs;
pub mod operator;
pub mod overload;
pub mod ops;
pub mod paths;
pub mod proc;
pub mod procid;
/// Process watch: orphan sweep, resource and disk warnings.
pub mod procwatch;
pub mod qos;
pub mod refresh;
pub mod repo;
#[doc(hidden)]
pub mod testkit;
pub mod registry;
pub mod reqenv;
pub mod roles;
pub mod rotate;
pub mod rules;
pub mod schedule;
pub mod script;
pub mod scriptrun;
pub mod seatverdict;
pub mod setup;
pub mod skillgen;
pub mod spool;
pub mod sql;
pub mod sqlalloc;
pub mod storage;
pub mod store;
pub mod telemetry;
pub mod threads;
pub mod tier;
pub mod tmpsweep;
pub mod transcript;
pub mod wakew;
pub mod verparse;
pub mod watch;
pub mod web;
pub mod webcli;
pub mod wire;

/// Version this build reports and compares for handoff. The `version` env override (plugin
/// version in production, arbitrary in tests).
pub fn version() -> String {
    defaults::env_var("version").unwrap_or_else(|| build_version().to_string())
}

/// Start-up of the engine library: fill every registry slot ([`registry::SLOTS`]) with this build's implementations. Every
/// entry point (the binaries, the facade's integration tests, benches, examples) calls it first; idempotent.
pub fn init() {
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        defaults::install_schema(defaults::generated_schema());
        metrics::install_sink(telemetry::emit::in_daemon, |name, labels, by| telemetry::emit::queue(telemetry::emit::counter(name, labels, by)));
        capcore::install_note(|n| match n {
            capcore::Note::Advisory(k, m) => obs::counters::advisory(k, m),
            capcore::Note::Abandoned(site, why) => obs::counters::handback_why(obs::counters::Handback::Abandoned, site, why),
            capcore::Note::NoNodeAllow(ev) => telemetry::emit::event(telemetry::emit::no_node_path("capacity", ev, telemetry::event::Outcome::Allow)),
        });
        threads::install_probes(work_probes);
        memstat::install_refresh(script::recache::refresh_estimate);
        health::install_binguard(health::BinGuardHooks {
            cooldown_binary_replaced: binguard::cooldown_binary_replaced,
            last_rollback: binguard::last_rollback,
            on_crashloop_trip: binguard::on_crashloop_trip,
        });
        health::install_stop_context(dispatch::stopchan::health_to_context);
        defaults::install_hooks_validator(hookcfg::check_shipped);
        defaults::install_daemon_down(client::daemon_down_marked);
        telemetry::install_upward(jev::shared::drain_stats, agents::cost_report);
        telemetry::cli::install_ctl_json(client::ctl_json);
        spool::install_client(spool_exchange, |why| client::start_daemon(true, why).is_some());
        funnel::install_tail(script::host::tail_entries);
        rules::install_compose(skillgen::compose);
        obs::diagverbs::install_transcript_path(agents::transcript_path);
        transcript::agent_state::install_ingest(checks::agent_scan::lines::ingest);
        jev::sweep::install_host(dswire::jevhost::host());
        checks::install_host();
        scriptrun::install(scriptrun::ScriptRunner { run_forced: script::run_forced, call_fn: script::call_fn });
        meshup::install_wake(meshup::MeshWake { run_merged: agents::wake::run_merged, wake: agents::native_wake::wake });
        meshup::install_upgrade(meshup::MeshUpgrade {
            compat_cached: refresh::devswarm_compat::cached,
            conserving_active: ops::codex::conserving_active,
            upgrade_hooks: hooksgen::upgrade_hooks,
            write_changed: operator::install_codex::write_changed,
            upgrade_commands: |home, cwd, env, dry| ops::slcfg::upgrade_commands(home, cwd, env, dry).into_iter().map(|u| (u.status, u.msg)).collect(),
        });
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
        script::host::register_call_hooks(script::host::CallHooks { reset: Some(script::host_mesh::reset_call), end: Some(script::host_mesh::drop_store_cache) });
        script::host::register_call_hooks(script::host::CallHooks { reset: Some(script::host_childturn::reset_call), end: None });
        script::host::register_call_hooks(script::host::CallHooks { reset: Some(script::host_parentinbox::reset_call), end: Some(script::host_parentinbox::end_call) });
        checks::taskstate::store::install_guard_open(script::host_d::guard_open_tasks);
        script::host_port::install_jev_review(script::host_port::JevReview {
            due: setup::jev_setup::review::hook_review_due,
            shown: setup::jev_setup::review::hook_reminder_shown,
        });
        client::install_kickstart(setup::supervise::kickstart);
        migration::install_commands(|| cli::commands().into_iter().map(|c| (c.name, c.status)).collect());
        web::install_docs(docs::json);
        procwatch::shared::install_settings(checks::guardkit::settings::get_bool, checks::guardkit::settings::get_number, checks::guardkit::settings::get_enum);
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
    };
    serde_json::to_string(&agents::guard_rows(&env, session, transcript, cwd)).unwrap_or_default()
}

/// The spool's exchange with the daemon (the `SPOOL_EXCHANGE` slot): the client's answer narrowed to what the spool tells apart.
fn spool_exchange(sock: &std::path::Path, payload: &[u8], deadline: std::time::Duration) -> spool::Answer {
    match client::exchange(sock, payload, deadline) {
        client::Exch::Reply(k, body) => spool::Answer::Reply(k, body),
        client::Exch::Absent => spool::Answer::Absent,
        _ => spool::Answer::Other,
    }
}

/// The work counters of the mesh subsystems, for `threads::work` (the `THREADS_PROBES` slot).
fn work_probes(put: &mut dyn FnMut(&str, u64)) {
    use std::sync::atomic::Ordering::Relaxed;
    for (k, n) in dswire::watching::work::snapshot() {
        put(&format!("dswire_{k}"), n as u64);
    }
    put("dswire_reconciles", dswire::global().map_or(0, |w| w.reconciles()) as u64);
    put("probe_files_read", devswarm_rt::sources::PROBE_FILES_READ.load(Relaxed) as u64);
    put("probe_cache_hits", devswarm_rt::sources::PROBE_CACHE_HITS.load(Relaxed) as u64);
    put("probe_bytes_read", devswarm_rt::sources::PROBE_BYTES_READ.load(Relaxed) as u64);
    put("git_runs", dswire::facts::GIT_RUNS.load(Relaxed) as u64);
    put("git_cache_hits", dswire::facts::GIT_CACHE_HITS.load(Relaxed) as u64);
}

/// What this build can do that an updater must know before it hands work to it (`version --json` lists them): a build fact, not a setting.
/// `install-routine`: `update --from-local <dir>` / `update --rollback` are the ONE install routine.
pub const FEATURES: &[&str] = &["install-routine"];

/// The build version the binary's `main` hands over ([`set_build_version`]). The library never reads `AH_BUILD_VERSION` itself:
/// that compile-time variable changes on every commit and checkout, and a library that read it missed the compile cache on each
/// one. Now the library stays a cache hit across commits. The package's test and binary targets are still rebuilt on a commit
/// (the build script reruns, and cargo then rebuilds every target of the package; test and binary crates are not cacheable).
static BUILD_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Record the version this binary was built as (`env!("AH_BUILD_VERSION")` in `main`). The first call wins; a later call is ignored.
pub fn set_build_version(v: &'static str) {
    // already set by an earlier call: the first version stays (one binary, one build version)
    discard::harmless(BUILD_VERSION.set(v));
}

/// The version this binary was built as: `<crate version>+<branch>.<short sha>[-dirty]`, derived by `build.rs` and set by `main`
/// ([`set_build_version`]). Without it (the library's own tests, a caller that is not the `ah-engine` binary) it is the crate's own
/// version.
pub fn build_version() -> &'static str {
    BUILD_VERSION.get().copied().unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// The engine's release version without the build suffix (`0.3.30` of `0.3.30+branch.sha`): the one accessor for code that stamps or
/// compares the engine version (defaults cache, burst profile), so no module but this one reads `CARGO_PKG_VERSION` itself.
pub fn crate_version() -> &'static str {
    let v = build_version();
    v.split('+').next().unwrap_or(v)
}

/// Numeric dotted-version compare ("0.10.0" > "0.9.0"); non-numeric parts count as 0, a pre-release
/// suffix ("1.0.0-rc1") is ignored.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(v: &str) -> Vec<u64> {
        v.trim_start_matches('v').split('+').next().unwrap_or("").split('-').next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
    }
    let (mut x, mut y) = (parts(a), parts(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x.cmp(&y)
}

/// Whether `v` is a component version (engine, hook client, web server) from the OLD numbering, where those binaries carried the
/// plugin's number: at or above `launcher.legacy_scheme_floor`. The floor comes from the plugin's TOML; an empty floor means none.
pub fn legacy_scheme(v: &str) -> bool {
    legacy_with(defaults::text("launcher.legacy_scheme_floor"), v)
}

fn legacy_with(floor: &str, v: &str) -> bool {
    !floor.is_empty() && version_cmp(v, floor) != std::cmp::Ordering::Less
}

/// Compare two COMPONENT versions: like [`version_cmp`], except an old-numbering version counts as older than any version below the
/// floor. The ONE comparison for engine/hook/web versions; plugin versions use [`version_cmp`].
pub fn component_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    component_with(defaults::text("launcher.legacy_scheme_floor"), a, b)
}

fn component_with(floor: &str, a: &str, b: &str) -> std::cmp::Ordering {
    match (legacy_with(floor, a), legacy_with(floor, b)) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => version_cmp(a, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;
    #[test]
    fn legacy_versions_are_older_than_per_component_ones() {
        assert_eq!(component_with("0.300.0", "0.301.1+v301-x.abc12345", "0.2.0"), Less);
        assert_eq!(component_with("0.300.0", "0.2.0", "0.300.1"), Greater);
        assert_eq!(component_with("0.300.0", "0.301.1", "0.300.1"), Greater);
        assert_eq!(component_with("0.300.0", "0.2.0", "0.1.0"), Greater);
        assert_eq!(component_with("", "0.301.1", "0.2.0"), Greater);
    }
    #[test]
    fn version_ordering() {
        assert_eq!(version_cmp("0.10.0", "0.9.0"), Greater);
        assert_eq!(version_cmp("1.0", "1.0.0"), Equal);
        assert_eq!(version_cmp("v0.1.0", "0.2.0"), Less);
        assert_eq!(version_cmp("1.0.0-rc1", "1.0.0"), Equal);
    }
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
        init();
    }
    run
};

pub use ah_loadscale::*;
