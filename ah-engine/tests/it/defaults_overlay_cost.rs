//! #195, #1229: the per-call cost the config overlay adds to `defaults::num`, bounded as a multiple of the read without it. Its
//! own test binary: a timing is meaningless beside other tests' threads, and the overlay is process-global. The thresholds live in
//! `defaults_overlay_cost.toml` beside this file.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml
use crate::common::testtmp;

use ah_engine::defaults;
use serde_json::json;
use std::hint::black_box;
use std::time::Instant;

/// A numeric setting without an `env` override, so the call is the lookup and nothing else.
const KEY: &str = "devswarm_wire.reconcile_min_gap_ms";

fn limit(t: &toml::Table, k: &str) -> u64 {
    t.get(k).and_then(toml::Value::as_integer).unwrap_or_else(|| panic!("{k} missing in defaults_overlay_cost.toml")) as u64
}

/// A ratio bound: a TOML float, or an integer written without a decimal point.
fn ratio(t: &toml::Table, k: &str) -> f64 {
    t.get(k).and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64))).unwrap_or_else(|| panic!("{k} missing in defaults_overlay_cost.toml"))
}

fn best_ns(calls: u64, rounds: u64) -> f64 {
    (0..rounds)
        .map(|_| {
            let t = Instant::now();
            for _ in 0..calls {
                black_box(defaults::num(black_box(KEY)));
            }
            t.elapsed().as_nanos() as f64 / calls as f64
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn a_read_with_the_overlay_costs_at_most_the_configured_multiple_of_one_without() {
    let t: toml::Table = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/defaults_overlay_cost.toml")).unwrap().parse().unwrap();
    let (passes, calls, rounds, max_ratio) = (
        limit(&t, "passes"),
        limit(&t, "calls_per_round"),
        limit(&t, "rounds"),
        ratio(&t, if cfg!(debug_assertions) { "max_ratio_debug" } else { "max_ratio_release" }),
    );
    let dir = testtmp::path(format!("ah-overlay-cost-{}", std::process::id()));
    // SAFETY: set before the first load and before any other thread exists; the defaults then come from this checkout, never from
    // a snapshot cache in the real state directory
    unsafe { std::env::set_var("AH_ENGINE_DIR", &dir) };
    ah_engine::init();
    defaults::init().unwrap();
    // the overlay holds every integer setting, the measured key among them: the largest table an owner's files can produce, so a
    // lookup that grows with the table (a linear scan) stands out from the binary search's log(n)
    let mut values: Vec<(&str, serde_json::Value)> =
        defaults::all().iter().filter(|e| e.key != KEY && e.value.as_integer().is_some()).map(|e| (e.key, json!(e.value.as_integer().unwrap()))).collect();
    let shipped = defaults::shipped(KEY).as_integer().unwrap();
    values.push((KEY, json!(shipped + 1)));
    // each pass times the read without and then with the overlay, and the best round of each kind over all passes counts: a slow
    // stretch of the machine has every pass to miss
    let (mut off, mut on) = (f64::INFINITY, f64::INFINITY);
    for _ in 0..passes {
        defaults::set_overlay(&[]);
        assert_eq!(defaults::num(KEY), shipped as u64);
        off = off.min(best_ns(calls, rounds));
        defaults::set_overlay(&values);
        assert_eq!(defaults::num(KEY), shipped as u64 + 1);
        on = on.min(best_ns(calls, rounds));
    }
    let entries = values.len();
    eprintln!("defaults::num: {off:.1} ns without the overlay, {on:.1} ns with {entries} entries ({:.2}x, limit {max_ratio}x)", on / off);
    assert!(on <= off * max_ratio, "a read with the overlay costs {:.2}x one without ({on:.1} vs {off:.1} ns), over the {max_ratio}x limit", on / off);
}
