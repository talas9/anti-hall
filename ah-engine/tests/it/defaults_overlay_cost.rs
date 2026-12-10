//! #195, #1229: the per-call cost the config overlay adds to `defaults::num`, bounded as a multiple of the read without it. It
//! lives in the shared `it` binary, so it measures alone only under nextest's process-per-test (a timing is meaningless beside
//! other tests' threads, and the overlay is process-global). The thresholds live in `defaults_overlay_cost.toml` beside this file.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml
use crate::common::testtmp;

use ah_engine::defaults;
use serde_json::json;
use std::hint::black_box;
use std::time::Instant;

/// A count of at least 1: a zero or negative edit would time nothing and pass, so it fails instead.
fn count(t: &toml::Table, k: &str) -> u64 {
    let v = t.get(k).and_then(toml::Value::as_integer).unwrap_or_else(|| panic!("{k} missing in defaults_overlay_cost.toml"));
    u64::try_from(v).ok().filter(|v| *v > 0).unwrap_or_else(|| panic!("{k} = {v} in defaults_overlay_cost.toml must be at least 1"))
}

/// A ratio bound: a TOML float, or an integer written without a decimal point.
fn ratio(t: &toml::Table, k: &str) -> f64 {
    t.get(k).and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64))).unwrap_or_else(|| panic!("{k} missing in defaults_overlay_cost.toml"))
}

fn best_ns(key: &str, calls: u64, rounds: u64) -> f64 {
    (0..rounds)
        .map(|_| {
            let t = Instant::now();
            for _ in 0..calls {
                black_box(defaults::num(black_box(key)));
            }
            t.elapsed().as_nanos() as f64 / calls as f64
        })
        .fold(f64::INFINITY, f64::min)
}

#[test]
fn a_read_with_the_overlay_costs_at_most_the_configured_multiple_of_one_without() {
    let t: toml::Table = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/defaults_overlay_cost.toml")).unwrap().parse().unwrap();
    let (passes, calls, rounds, max_ratio) = (
        count(&t, "passes"),
        count(&t, "calls_per_round"),
        count(&t, "rounds"),
        ratio(&t, if cfg!(debug_assertions) { "max_ratio_debug" } else { "max_ratio_release" }),
    );
    let dir = testtmp::path(format!("ah-overlay-cost-{}", std::process::id()));
    // SAFETY: set before the first load; under nextest (process-per-test, how CI runs it) no other thread exists yet. Under plain
    // `cargo test` other tests of `it` may run beside it, eight of which set this variable too. The defaults then come from this
    // checkout, never from a snapshot cache in the real state directory
    unsafe { std::env::set_var("AH_ENGINE_DIR", &dir) };
    ah_engine::init();
    defaults::init().unwrap();
    // the overlay holds every integer setting, so a lookup that grows with the table (a linear scan) stands out from the binary
    // search's log(n). The measured key is the one that sorts last among those without an `env` override (so the call is the lookup
    // and nothing else) whose value can rise by one inside its clamp: a scan of the sorted table reaches it only after every other
    // entry, the worst case.
    let ints: Vec<_> = defaults::all().iter().filter(|e| e.value.as_integer().is_some()).copied().collect();
    let key = ints
        .iter()
        .filter(|e| e.env.is_none() && e.max.is_none_or(|m| e.value.as_integer().unwrap() < m))
        .map(|e| e.key)
        .max()
        .expect("an integer default without an env override");
    let mut values: Vec<(&str, serde_json::Value)> = ints.iter().filter(|e| e.key != key).map(|e| (e.key, json!(e.value.as_integer().unwrap()))).collect();
    let shipped = defaults::shipped(key).as_integer().unwrap();
    values.push((key, json!(shipped + 1)));
    // each pass times the read without and then with the overlay, and the best round of each kind over all passes counts: a slow
    // stretch of the machine has every pass to miss
    let (mut off, mut on) = (f64::INFINITY, f64::INFINITY);
    for _ in 0..passes {
        defaults::set_overlay(&[]);
        assert_eq!(defaults::num(key), shipped as u64);
        off = off.min(best_ns(key, calls, rounds));
        defaults::set_overlay(&values);
        assert_eq!(defaults::num(key), shipped as u64 + 1);
        on = on.min(best_ns(key, calls, rounds));
    }
    assert!(off.is_finite() && on.is_finite() && off > 0.0, "no usable timing: {off} ns without the overlay, {on} ns with it");
    let (entries, position) = (values.len(), values.iter().filter(|(k, _)| *k <= key).count());
    eprintln!(
        "defaults::num({key}, overlay position {position}): {off:.1} ns without the overlay, {on:.1} ns with {entries} entries ({:.2}x, limit {max_ratio}x)",
        on / off
    );
    assert!(on <= off * max_ratio, "a read with the overlay costs {:.2}x one without ({on:.1} vs {off:.1} ns), over the {max_ratio}x limit", on / off);
}
