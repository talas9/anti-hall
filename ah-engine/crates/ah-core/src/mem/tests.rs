//! The memory module's contract: soft eviction to the low-water mark, hard refusal that still serves, a sustained over-limit
//! total asking for a restart, no flapping at a boundary. Every number here is the test's own config, not a default.
use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

type Events = Arc<Mutex<Vec<Event>>>;

fn registry(cfg: &[(&str, u64)]) -> (Registry, Events) {
    let map: HashMap<String, u64> = cfg.iter().map(|(k, v)| ((*k).to_string(), *v)).collect();
    let events: Events = Arc::default();
    let sink = events.clone();
    let reg = Registry::new(Box::new(move |k| map.get(k).copied().unwrap_or(0)), Box::new(move |e| sink.lock().unwrap().push(e.clone())));
    (reg, events)
}

const SPEC: Spec = Spec::new("t", "t.soft", "t.hard", "t.low").with_entries("t.max");
const BASE: [(&str, u64); 5] = [("t.soft", 100), ("t.hard", 1000), ("t.low", 80), ("t.max", 0), ("mem.global_log_min_interval_ms", 0)];
const CACHE_BASE: [(&str, u64); 5] = [("t.soft", 1_000_000), ("t.hard", 2_000_000), ("t.low", 80), ("t.max", 0), ("mem.global_log_min_interval_ms", 0)];

fn kinds(e: &Events) -> Vec<Kind> {
    e.lock().unwrap().iter().map(|x| x.kind).collect()
}

#[test]
fn soft_eviction_goes_down_to_the_low_water_mark_oldest_first() {
    let (reg, events) = registry(&CACHE_BASE);
    let c: BoundedCache<u32, u32> = BoundedCache::new(&reg, SPEC);
    for i in 0..9 {
        assert!(c.insert(i, i, 100_000));
    }
    assert_eq!(c.len(), 9, "under the soft limit nothing is evicted");
    assert!(c.bytes() >= 900_000, "bytes include item weights plus retained collection storage");
    assert!(c.insert(9, 9, 100_000), "the insert that reaches soft is still stored");
    assert!(c.bytes() <= 1_000_000, "soft shrink accounts retained collection storage");
    assert!(c.len() <= 8, "soft shrink evicted old entries down to the low-water target");
    assert!(c.get(&0).is_none() && c.get(&1).is_none() && c.get(&9).is_some());
    assert_eq!(kinds(&events), vec![Kind::Soft], "logged once");
    assert_eq!(reg.snapshot()["holders"][0]["soft_trips"], 1);
}

#[test]
fn refreshing_two_large_entries_only_charges_growth() {
    let (reg, events) = registry(&CACHE_BASE);
    let c = BoundedCache::new(&reg, SPEC);
    assert!(c.insert(1, 10, 440_000));
    assert!(c.insert(2, 20, 440_000));
    let initial = c.bytes();
    for i in 1..=4 {
        assert!(c.insert(1, 10 + i, 440_000 + i * 1000));
        assert_eq!(c.get(&2), Some(20 + i - 1));
        assert!(c.insert(2, 20 + i, 440_000));
        assert_eq!(c.get(&1), Some(10 + i));
        assert_eq!(c.bytes(), initial + i * 1000);
    }
    assert!(kinds(&events).is_empty());
    assert!(c.insert(1, 15, 600_000));
    assert_eq!(c.get(&2), None, "real growth still evicts the older entry");
    assert_eq!(kinds(&events), vec![Kind::Soft]);
}

#[test]
fn a_shrink_that_evicts_the_replaced_entry_removes_its_admission_credit() {
    let (reg, _) = registry(&CACHE_BASE);
    let c = BoundedCache::new(&reg, SPEC);
    assert!(c.insert(1, 10, 400_000));
    // The increase alone fits under hard, but shrinking evicts the original.
    assert!(!c.insert(1, 11, 2_100_000));
    assert_eq!(reg.snapshot()["holders"][0]["refused"], 1);
    assert!(c.is_empty());
}

#[test]
fn a_hard_refusal_still_serves_the_request_and_recycles_the_holder() {
    let (reg, events) = registry(&[("t.soft", 200_000), ("t.hard", 300_000), ("t.low", 80), ("mem.global_log_min_interval_ms", 0)]);
    let c: BoundedCache<u32, String> = BoundedCache::new(&reg, SPEC);
    assert!(c.insert(1, "kept".into(), 40_000));
    // a 400 KB value can never fit under hard 300 KB: computed, returned, not stored
    let got: Result<String, ()> = c.get_or_compute(&2, || Ok(("big".to_string(), 400_000)));
    assert_eq!(got, Ok("big".to_string()), "the caller is served");
    assert!(c.get(&2).is_none(), "the refused value is not stored");
    assert!(c.is_empty() && c.bytes() == 0, "the holder was recycled");
    let s = reg.snapshot();
    assert_eq!(
        (s["holders"][0]["hard_trips"].as_u64(), s["holders"][0]["refused"].as_u64(), s["holders"][0]["recycles"].as_u64()),
        (Some(1), Some(1), Some(1))
    );
    assert!(kinds(&events).contains(&Kind::Hard));
    // once recycled, normal inserts work again
    assert!(c.insert(3, "ok".into(), 10_000));
}

#[test]
fn a_compute_error_is_returned_and_nothing_is_stored() {
    let (reg, _) = registry(&BASE);
    let c: BoundedCache<u32, u32> = BoundedCache::new(&reg, SPEC);
    assert_eq!(c.get_or_compute(&1, || Err::<(u32, usize), _>("bad")), Err("bad"));
    assert!(c.is_empty());
}

#[test]
fn the_entry_count_cap_drops_the_least_recently_used() {
    let mut cfg = CACHE_BASE.to_vec();
    cfg.retain(|(k, _)| *k != "t.max");
    cfg.push(("t.max", 3));
    let (reg, _) = registry(&cfg);
    let c: BoundedCache<u32, u32> = BoundedCache::new(&reg, SPEC);
    for i in 0..3 {
        c.insert(i, i, 1);
    }
    c.get(&0); // 1 is now the oldest
    c.insert(3, 3, 1);
    assert_eq!(c.len(), 3);
    assert!(c.get(&1).is_none() && c.get(&0).is_some());
}

struct Gauge {
    bytes: AtomicUsize,
    shrinks: AtomicUsize,
    recycles: AtomicUsize,
}

impl Owner for Gauge {
    fn bytes(&self) -> usize {
        self.bytes.load(SeqCst)
    }
    fn shrink(&self, _: usize) {
        self.shrinks.fetch_add(1, SeqCst);
    }
    fn recycle(&self) {
        self.recycles.fetch_add(1, SeqCst);
    }
}

fn gauge(reg: &Registry) -> (Arc<Gauge>, Budget) {
    let g = Arc::new(Gauge { bytes: AtomicUsize::new(0), shrinks: AtomicUsize::new(0), recycles: AtomicUsize::new(0) });
    let owner: Arc<dyn Owner> = g.clone();
    let b = reg.register(SPEC, Arc::downgrade(&owner));
    (g, b)
}

#[test]
fn a_holder_hovering_at_the_soft_limit_is_one_excursion_not_a_flapping_series() {
    let (reg, events) = registry(&BASE);
    let (g, b) = gauge(&reg);
    // the owner cannot shrink (a stub): usage hovers around the soft limit, dipping to 85 (above low water 80) and back
    for bytes in [100, 99, 100, 85, 100, 101, 90, 100, 100, 85, 100] {
        g.bytes.store(bytes, SeqCst);
        b.observe();
    }
    assert_eq!(reg.snapshot()["holders"][0]["soft_trips"], 1, "one trigger for the whole hover");
    assert_eq!(kinds(&events), vec![Kind::Soft]);
    // it re-arms only at or under the low-water mark, and then a new rise is a new excursion
    g.bytes.store(80, SeqCst);
    b.observe();
    g.bytes.store(100, SeqCst);
    b.observe();
    assert_eq!(reg.snapshot()["holders"][0]["soft_trips"], 2);
}

#[test]
fn log_lines_are_rate_limited_but_every_excursion_is_counted() {
    let mut cfg = BASE.to_vec();
    cfg.retain(|(k, _)| *k != "mem.global_log_min_interval_ms");
    cfg.push(("mem.global_log_min_interval_ms", 3_600_000));
    let (reg, events) = registry(&cfg);
    let (g, b) = gauge(&reg);
    for _ in 0..3 {
        g.bytes.store(100, SeqCst);
        b.observe();
        g.bytes.store(10, SeqCst);
        b.observe();
    }
    assert_eq!(reg.snapshot()["holders"][0]["soft_trips"], 3);
    assert_eq!(events.lock().unwrap().len(), 1, "one line per interval");
}

const GLOBAL: [(&str, u64); 5] = [
    ("mem.global_soft_bytes", 1000),
    ("mem.global_hard_bytes", 2000),
    ("mem.global_low_water_pct", 90),
    ("mem.global_restart_after_s", 60),
    ("mem.global_log_min_interval_ms", 0),
];

#[test]
fn a_process_total_that_stays_over_the_global_hard_limit_requests_a_restart() {
    let mut cfg = GLOBAL.to_vec();
    cfg.extend(CACHE_BASE);
    let (reg, events) = registry(&cfg);
    let c: BoundedCache<u32, u32> = BoundedCache::new(&reg, SPEC);
    c.insert(1, 1, 10);
    assert!(reg.tick(1500, 0).is_none(), "over soft only: shrink, no restart");
    assert_eq!(c.len(), 1, "a shrink to the holder's low-water mark keeps what fits");
    assert!(reg.tick(2500, 1_000).is_none(), "first sight over hard: recover (recycle every holder)");
    assert!(c.is_empty(), "the recovery recycled the cache");
    assert!(!c.insert(2, 2, 10), "while the total is over the hard limit inserts are refused");
    assert!(reg.tick(2500, 30_000).is_none(), "not yet N seconds");
    // a dip below the limit but above its low-water mark (1800) does not reset the clock: it is the same excursion
    assert!(reg.tick(1900, 40_000).is_none());
    let r = reg.tick(2500, 62_000).expect("over hard for 61 s after the recovery");
    assert_eq!((r.holder.as_str(), r.usage, r.limit, r.secs), ("global", 2500, 2000, 61));
    assert!(reg.restart_requested());
    assert!(kinds(&events).contains(&Kind::Restart));
    assert!(reg.tick(2500, 90_000).is_none(), "asked once");
}

#[test]
fn a_latch_that_persists_in_the_dead_band_below_hard_requests_a_restart() {
    // the live failure: the total trips hard once, recycling does not return the fragmented pages, and the process then sits
    // between the low-water mark (1800) and hard (2000) for good: every insert refused, and no restart because the old check
    // only ran while the total was over hard
    let mut cfg = GLOBAL.to_vec();
    cfg.extend(BASE);
    let (reg, events) = registry(&cfg);
    assert!(reg.tick(2100, 0).is_none(), "first sight over hard: recycle");
    assert_eq!(reg.snapshot()["global"]["hard_active"], true);
    assert!(reg.tick(1900, 30_000).is_none(), "in the dead band, not yet N seconds");
    assert_eq!(reg.snapshot()["global"]["hard_active"], true, "the latch holds in the band");
    assert!(!reg.restart_requested());
    let r = reg.tick(1900, 61_000).expect("latched for 61 s in the dead band: restart");
    assert_eq!((r.holder.as_str(), r.usage, r.limit, r.secs), ("global", 1900, 2000, 61));
    assert!(kinds(&events).contains(&Kind::Restart));
    assert!(reg.tick(1900, 90_000).is_none(), "asked once");
}

#[test]
fn recovering_below_the_low_water_mark_resets_the_restart_clock() {
    let mut cfg = GLOBAL.to_vec();
    cfg.extend(BASE);
    let (reg, _) = registry(&cfg);
    assert!(reg.tick(2500, 0).is_none());
    assert!(reg.tick(1000, 10_000).is_none(), "well under the limit: back to normal");
    assert!(reg.tick(2500, 20_000).is_none(), "a new excursion starts a new clock");
    assert!(reg.tick(2500, 70_000).is_none(), "50 s into the new excursion");
    assert!(reg.tick(2500, 81_000).is_some());
}

#[test]
fn a_holder_that_recycling_cannot_shrink_gets_the_daemon_restarted() {
    let mut cfg = GLOBAL.to_vec();
    cfg.extend([("t.soft", 100), ("t.hard", 200), ("t.low", 80), ("mem.global_log_min_interval_ms", 0)]);
    let (reg, _) = registry(&cfg);
    let (g, _b) = gauge(&reg); // a leak: recycle does nothing
    g.bytes.store(300, SeqCst);
    assert!(reg.tick(10, 0).is_none());
    assert!(reg.tick(10, 59_000).is_none());
    let r = reg.tick(10, 61_000).expect("still over its own hard limit");
    assert_eq!((r.holder.as_str(), r.usage, r.limit), ("t", 300, 200));
    assert!(g.recycles.load(SeqCst) == 0 || g.shrinks.load(SeqCst) > 0, "the soft trigger shrank it first");
}

#[test]
fn an_instance_is_told_to_shrink_at_soft_and_recycle_over_hard() {
    let (reg, events) = registry(&[("t.soft", 100), ("t.hard", 300), ("t.low", 90), ("mem.global_log_min_interval_ms", 0)]);
    let b = reg.register_instances(SPEC);
    let mut a = b.instance();
    let mut other = b.instance();
    assert_eq!(a.report(50), Action::None);
    assert_eq!(a.report(120), Action::Shrink(90));
    assert_eq!(a.report(110), Action::Shrink(90), "still above soft: shrink again, no second trigger");
    assert_eq!(other.report(60), Action::None, "limits apply to each instance");
    assert_eq!(a.report(400), Action::Recycle);
    assert_eq!(a.hard_limit(), 300);
    let s = reg.snapshot();
    assert_eq!(
        (s["holders"][0]["soft_trips"].as_u64(), s["holders"][0]["hard_trips"].as_u64(), s["holders"][0]["bytes"].as_u64()),
        (Some(1), Some(1), Some(460))
    );
    assert_eq!(kinds(&events), vec![Kind::Soft, Kind::Hard]);
    drop(a);
    assert_eq!(reg.snapshot()["holders"][0]["bytes"], 60, "a dropped instance leaves the sum");
}

#[test]
fn the_snapshot_reports_each_holder_against_its_limits_and_the_global_totals() {
    let mut cfg = GLOBAL.to_vec();
    cfg.extend(CACHE_BASE);
    let (reg, _) = registry(&cfg);
    let c: BoundedCache<u32, u32> = BoundedCache::new(&reg, SPEC);
    c.insert(1, 1, 30);
    reg.tick(1234, 0);
    let s = reg.snapshot();
    let h = &s["holders"][0];
    assert_eq!(
        (h["name"].as_str(), h["soft_bytes"].as_u64(), h["hard_bytes"].as_u64(), h["level"].as_str()),
        (Some("t"), Some(1_000_000), Some(2_000_000), Some("ok"))
    );
    assert!(h["bytes"].as_u64().is_some_and(|n| n >= 30), "holder bytes include retained collection storage");
    assert_eq!((s["global"]["process_bytes"].as_u64(), s["global"]["soft_trips"].as_u64()), (Some(1234), Some(1)));
    assert!(s["global"]["registered_bytes"].as_u64().is_some_and(|n| n >= 30), "global total includes retained collection storage");
}

#[test]
fn leaked_bytes_accumulate() {
    let before = leaked_bytes();
    note_leak(7);
    assert!(leaked_bytes() >= before + 7);
}

#[test]
fn an_instance_holder_under_its_per_instance_soft_limit_is_not_flagged_by_the_leak_sentinel() {
    let (reg, _) = registry(&[("t.soft", 100), ("t.hard", 300), ("t.low", 90)]);
    let b = reg.register_instances(SPEC);
    let mut four: Vec<_> = (0..4).map(|_| b.instance()).collect();
    for i in &mut four {
        assert_eq!(i.report(90), Action::None, "each instance is under its own soft limit");
    }
    let snap = reg.snapshot();
    assert_eq!((snap["holders"][0]["bytes"].as_u64(), snap["holders"][0]["instances"].as_u64()), (Some(360), Some(4)));
    let params = leak::Params::from_defaults();
    let samples: Vec<leak::Sample> = (0..params.holder_over_samples.max(1) + 2)
        .map(|i| leak::Sample { t_s: i as u64 * 60, footprint: 0, heap: 0, holders: leak::readings(&snap) })
        .collect();
    let ring: Vec<&leak::Sample> = samples.iter().collect();
    let v = leak::evaluate(&ring, samples.len() as u64 * 60, &params).to_json();
    assert!(v["holders"].as_array().is_none_or(Vec::is_empty), "summed bytes 360 vs per-instance soft 100 is not an excursion: {v}");
}

fn held_extra(v: &Arc<AtomicUsize>) -> usize {
    v.load(SeqCst)
}

#[test]
fn replacement_keeps_measured_scratch_separate_from_the_entry_weight() {
    let (reg, events) = registry(&CACHE_BASE);
    let c = BoundedCache::with_extra(&reg, SPEC, Some(held_extra));
    assert!(c.insert(1, Arc::new(AtomicUsize::new(150_000)), 350_000));
    assert!(c.insert(2, Arc::new(AtomicUsize::new(50_000)), 350_000));
    assert!(c.insert(1, Arc::new(AtomicUsize::new(100_000)), 360_000));
    assert_eq!(c.len(), 2);
    assert_eq!(c.reported_bytes(), c.bytes() + 150_000);
    assert!(kinds(&events).is_empty());
}

/// The registry's soft target is on the figure the holder REPORTS, weights plus the measured extra: a shrink that evicted by weight alone
/// stopped at once (600 KB of weights is under the 800 KB target) and left the holder over soft at 1.35 MB.
#[test]
fn a_shrink_counts_the_measured_extra_a_value_holds_not_only_its_weight() {
    let (reg, _events) = registry(&CACHE_BASE);
    let c: BoundedCache<u32, Arc<AtomicUsize>> = BoundedCache::with_extra(&reg, SPEC, Some(held_extra));
    let vals: Vec<Arc<AtomicUsize>> = (0..5).map(|_| Arc::new(AtomicUsize::new(0))).collect();
    for (i, v) in vals.iter().enumerate() {
        assert!(c.insert(i as u32, v.clone(), 100_000));
    }
    assert_eq!(c.len(), 5, "500 KB of weight is under the 1 MB soft limit");
    for v in &vals {
        v.store(150_000, SeqCst); // the extra grows after the weigh-in, as regex search scratch does
    }
    assert!(c.insert(5, Arc::new(AtomicUsize::new(0)), 100_000));
    assert!(c.len() < 6, "the extra put the holder over soft, so the shrink evicted");
    assert!(c.get(&5).is_some() && c.get(&0).is_none(), "oldest first, newest kept");
    let kept: usize = c.values().iter().map(|v| v.load(SeqCst)).sum();
    assert!(c.bytes() + kept <= 800_000, "weights {} plus extra {kept} are at the low-water target", c.bytes());
}

/// A daemon that works in bursts: every 60 s sample of a 2 h window, memory at `base` plus `climb` per hour, plus `burst` while a hook is running.
fn burst_series(base: u64, climb_per_h: u64, burst: u64, bursts: &[(u64, u64)]) -> Vec<leak::Sample> {
    (0..=120u64)
        .map(|i| {
            let t = i * 60;
            let held = base + climb_per_h * t / 3600 + if bursts.iter().any(|(a, b)| t >= *a && t < *b) { burst } else { 0 };
            leak::Sample { t_s: t, footprint: held, heap: held, holders: Vec::new() }
        })
        .collect()
}

fn judge(samples: &[leak::Sample]) -> serde_json::Value {
    let ring: Vec<&leak::Sample> = samples.iter().collect();
    leak::evaluate(&ring, 7200, &leak::Params::from_defaults()).to_json()
}

const MB: u64 = 1024 * 1024;

/// The two 2 h windows of the live daemon (see the fixture's note): an idle floor near 135 MB with bursts of the QuickJS interpreters (back to
/// 1.3 MB when idle), judged as a leak by the raw median slope (7.3 and 13.8 MB/h against the 6 MB/h limit) and flat on the floor.
fn live_windows() -> Vec<Vec<leak::Sample>> {
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/mem/leak_windows.json")).unwrap()).unwrap();
    doc["windows"]
        .as_object()
        .unwrap()
        .values()
        .map(|w| {
            w.as_array()
                .unwrap()
                .iter()
                .map(|r| leak::Sample { t_s: r[0].as_u64().unwrap(), footprint: r[1].as_u64().unwrap(), heap: r[2].as_u64().unwrap(), holders: Vec::new() })
                .collect()
        })
        .collect()
}

fn judge_with(samples: &[leak::Sample], params: &leak::Params) -> serde_json::Value {
    let ring: Vec<&leak::Sample> = samples.iter().collect();
    leak::evaluate(&ring, samples.last().unwrap().t_s, params).to_json()
}

#[test]
fn bursts_on_a_flat_floor_are_not_a_leak() {
    for w in live_windows() {
        let v = judge_with(&w, &leak::Params::from_defaults());
        assert_eq!(v["trend"], false, "a flat floor with bursts is not a climb: {v}");
        assert_ne!(v["state"], "suspected", "{v}");
    }
}

/// The same windows on raw samples (floor off) are the false report the live daemon wrote: this is what the floor fixes.
#[test]
fn the_raw_slope_of_those_bursts_read_as_a_leak() {
    let raw = leak::Params { floor_buckets: 0, ..leak::Params::from_defaults() };
    for w in live_windows() {
        assert_eq!(judge_with(&w, &raw)["trend"], true, "the fixture must reproduce the false positive");
    }
}

/// A real leak on top of the same bursts: every sample of the live windows plus 12 MB per hour lifts the floor, and is still caught.
#[test]
fn a_floor_that_climbs_under_the_live_bursts_is_a_leak() {
    for w in live_windows() {
        let lifted: Vec<leak::Sample> =
            w.iter().map(|s| leak::Sample { footprint: s.footprint + 12 * MB * s.t_s / 3600, heap: s.heap + 12 * MB * s.t_s / 3600, ..s.clone() }).collect();
        let v = judge_with(&lifted, &leak::Params::from_defaults());
        assert_eq!(v["state"], "suspected", "{v}");
    }
}

#[test]
fn a_floor_that_climbs_is_a_leak_even_with_bursts_on_top() {
    let v = judge(&burst_series(100 * MB, 12 * MB, 25 * MB, &[(1800, 2100), (6000, 7200)]));
    assert_eq!(v["state"], "suspected", "a floor rising 12 MB/h must still be caught: {v}");
    assert_eq!(v["trend"], true, "{v}");
}

#[test]
fn an_expired_entry_is_absent_to_get_and_remove_and_is_dropped() {
    let (reg, _events) = registry(&CACHE_BASE);
    let c: BoundedCache<u32, u32> = BoundedCache::new(&reg, SPEC);
    let now = crate::health::now_ms();
    assert!(c.insert_with_ttl(1, 10, 100, Some(now.saturating_sub(1))));
    assert!(c.insert_with_ttl(2, 20, 100, Some(now.saturating_add(600_000))));
    assert!(c.insert_with_ttl(3, 30, 100, Some(now.saturating_sub(1))));
    assert_eq!(c.get(&1), None, "get does not serve an expired entry");
    assert_eq!(c.remove(&3), None, "remove does not hand back an expired entry");
    assert_eq!(c.get(&2), Some(20), "an unexpired entry is served");
    assert_eq!(c.remove(&2), Some(20));
    assert_eq!(c.len(), 0, "the expired entries were dropped");
}

struct Rebuilt(AtomicUsize, std::sync::atomic::AtomicBool);

impl Owner for Rebuilt {
    fn bytes(&self) -> usize {
        self.0.load(SeqCst)
    }
    fn shrink(&self, _: usize) {}
    fn recycle(&self) {}
    fn rebuilt(&self) -> bool {
        self.1.load(SeqCst)
    }
}

#[test]
fn a_rebuild_after_the_holders_own_drop_is_not_a_soft_trip() {
    let (reg, _events) = registry(&BASE);
    let g = Arc::new(Rebuilt(AtomicUsize::new(0), std::sync::atomic::AtomicBool::new(false)));
    let owner: Arc<dyn Owner> = g.clone();
    let b = reg.register(SPEC, Arc::downgrade(&owner));
    g.0.store(150, SeqCst);
    b.observe();
    assert_eq!(reg.snapshot()["holders"][0]["soft_trips"], 1, "the first excursion is real");
    for _ in 0..3 {
        g.0.store(0, SeqCst);
        b.observe();
        g.1.store(true, SeqCst);
        g.0.store(150, SeqCst);
        b.observe();
    }
    let h = &reg.snapshot()["holders"][0];
    assert_eq!((h["soft_trips"].as_u64(), h["rebuilds"].as_u64()), (Some(1), Some(3)), "rebuilds are counted apart from pressure");
}

/// The holder series of the live daemon before two false "never plateaued" notices (see the fixture's note): (name, samples).
fn live_holder_series() -> Vec<(String, Vec<leak::Sample>)> {
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/mem/leak_holder_windows.json")).unwrap()).unwrap();
    doc["series"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, rows)| {
            let samples = rows
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    let bytes = r[1].as_u64().unwrap();
                    leak::Sample {
                        t_s: r[0].as_u64().unwrap(),
                        footprint: 0,
                        heap: 0,
                        holders: vec![leak::HolderReading { name: name.clone(), bytes, soft: 0 }],
                    }
                })
                .collect();
            (name.clone(), samples)
        })
        .collect()
}

fn flagged_names(samples: &[leak::Sample], params: &leak::Params) -> Vec<String> {
    judge_with(samples, params)["holders"].as_array().unwrap().iter().map(|h| h["name"].as_str().unwrap().to_string()).collect()
}

/// The raw per-window slope (no floor, no net rise) is the false report the live daemon wrote for both holders.
#[test]
fn the_raw_plateau_test_read_a_refilling_holder_as_a_leak() {
    let raw = leak::Params { holder_floor_buckets: 0, holder_net_pct: 0.0, ..leak::Params::from_defaults() };
    for (name, s) in live_holder_series() {
        assert_eq!(flagged_names(&s, &raw), vec![name.clone()], "the fixture must reproduce the false positive for {name}");
    }
}

/// On the floor of each window, with the floor's rise across the windows required, a holder that refills and falls back is not a leak.
#[test]
fn a_refilling_holder_that_ends_where_it_began_is_not_a_leak() {
    for (name, s) in live_holder_series() {
        let v = judge_with(&s, &leak::Params::from_defaults());
        assert!(v["holders"].as_array().unwrap().is_empty(), "{name}: {v}");
        assert_ne!(v["state"], "suspected", "{name}: {v}");
    }
}

/// A real leak under the same refills: every sample plus 8 MB per hour lifts each window's floor and the floor across the windows.
#[test]
fn a_holder_whose_floor_climbs_under_the_refills_is_still_flagged() {
    for (name, s) in live_holder_series() {
        let lifted: Vec<leak::Sample> = s
            .iter()
            .map(|x| {
                let mut y = x.clone();
                y.holders[0].bytes += 8 * MB * x.t_s / 3600;
                y
            })
            .collect();
        assert_eq!(flagged_names(&lifted, &leak::Params::from_defaults()), vec![name.clone()], "{name}");
    }
}

/// The flag's margin: a leak just over the holder slope limit (1.5 x `mem.leak_holder_slope_kb_per_h`) under the same live refills is
/// still flagged, so the floor and the net-rise check do not hide a slow real leak.
#[test]
fn a_leak_at_one_and_a_half_times_the_holder_slope_under_the_refills_is_flagged() {
    let params = leak::Params::from_defaults();
    let per_h = (params.holder_slope_kb_per_h * 1024.0 * 1.5) as u64; // bytes per hour
    for (name, s) in live_holder_series() {
        let t0 = s.first().unwrap().t_s;
        let lifted: Vec<leak::Sample> = s
            .iter()
            .map(|x| {
                let mut y = x.clone();
                y.holders[0].bytes += per_h * (x.t_s - t0) / 3600;
                y
            })
            .collect();
        assert_eq!(flagged_names(&lifted, &params), vec![name.clone()], "{name}");
    }
}

/// The two warm-ups: samples before `trend_from_s` (the long `mem.leak_warmup_s`) never feed the trend or the plateau test, but a holder
/// stuck over its soft limit in them is flagged at once (the short `mem.leak_over_soft_warmup_s` only delays sampling).
#[test]
fn warm_up_samples_feed_only_the_over_soft_check() {
    let params = leak::Params::from_defaults();
    // a holder over its soft limit for the whole run, and a footprint climbing far past the trend limit, all inside the warm-up
    let n = params.holder_over_samples.max(1) + 2;
    let samples: Vec<leak::Sample> = (0..n as u64)
        .map(|i| leak::Sample {
            t_s: 1_000 + i * 60,
            footprint: 100 * MB + i * 50 * MB,
            heap: 50 * MB + i * 50 * MB,
            holders: vec![leak::HolderReading { name: "stuck".into(), bytes: 2 * MB, soft: MB }],
        })
        .collect();
    let warm = leak::Params { trend_from_s: samples.last().unwrap().t_s + 1, ..params.clone() };
    let v = judge_with(&samples, &warm);
    assert_eq!(v["holders"][0]["name"], "stuck", "over soft inside the warm-up is flagged: {v}");
    assert_eq!((v["samples"].as_u64(), v["trend"].as_bool()), (Some(0), Some(false)), "warm-up samples feed no trend window: {v}");
    assert_eq!(judge_with(&samples, &params)["samples"].as_u64(), Some(n as u64), "after the warm-up the same samples are the window");
    // the same samples with the holder under its limit: nothing at all during the warm-up
    let under: Vec<leak::Sample> =
        samples.iter().map(|x| leak::Sample { holders: vec![leak::HolderReading { name: "stuck".into(), bytes: MB / 2, soft: MB }], ..x.clone() }).collect();
    let v = judge_with(&under, &warm);
    assert_ne!(v["state"], "suspected", "{v}");
    assert!(v["holders"].as_array().is_none_or(Vec::is_empty), "{v}");
    let short = crate::defaults::num("mem.leak_over_soft_warmup_s");
    assert!(short < crate::defaults::num("mem.leak_warmup_s"), "sampling (and the over-soft check) starts before the trend warm-up");
}
