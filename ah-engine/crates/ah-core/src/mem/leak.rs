//! The leak sentinel (issue #200): finds a leak by its TREND, long before any limit is reached.
//!
//! After a short warm-up (`mem.leak_over_soft_warmup_s`) the watchdog samples the footprint, the counted heap and every holder's bytes
//! into a bounded ring; the trend and the holder plateau test read only the samples taken after the long warm-up (`mem.leak_warmup_s`,
//! the allocator and caches settling), the at-or-over-soft check reads them all. A robust slope
//! (the median of all pairwise slopes, Theil-Sen) over the trend window says whether memory keeps climbing: one step after a heavy
//! event moves few pairwise slopes and leaves the median alone, a steady climb moves all of them. A leak is suspected when
//!
//! * the footprint or the heap climbs faster than `mem.leak_slope_mb_per_h` over the whole window and the newer half of the window
//!   still climbs (it did not flatten), or
//! * a holder stays at or over its own soft limit, or grows in each of several consecutive windows and its floor rises across them
//!   (never plateaus).
//!
//! The slope is fitted to the series' FLOOR, not its raw samples: the window is cut into `mem.leak_floor_buckets` time slices and each
//! keeps its lowest reading. A daemon that works in bursts (interpreters grow to their working size while hooks run and fall back
//! to a few MB when idle) is a sawtooth, and the raw median slope of a sawtooth that ends in a burst reads as a climb of the
//! burst's own size; a real leak lifts the floor, a burst does not.
//!
//! The report names the top-growing part and the share of the growth it explains; heap no holder claims, and footprint outside the
//! counted heap, are candidates too. The sentinel only reports: it never restarts or kills. Every number and text comes from
//! `defaults/mem.toml` (`mem.leak_*`).
use crate::defaults;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;

/// Bytes per MB and seconds per hour as the sentinel counts them (`mem.bytes_per_mb`, `mem.seconds_per_hour`).
fn mb() -> f64 {
    defaults::num("mem.bytes_per_mb") as f64
}
fn hour_s() -> f64 {
    defaults::num("mem.seconds_per_hour") as f64
}

/// One holder's reading in a sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderReading {
    /// The holder's registered name.
    pub name: String,
    /// Bytes it holds.
    pub bytes: u64,
    /// Its soft limit (0 = none).
    pub soft: u64,
}

/// One reading of the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// Seconds since the epoch.
    pub t_s: u64,
    /// The footprint (the budget metric), bytes.
    pub footprint: u64,
    /// The counted heap, bytes.
    pub heap: u64,
    /// Every registered holder.
    pub holders: Vec<HolderReading>,
}

/// The thresholds, read from the plugin's config.
#[derive(Debug, Clone)]
pub struct Params {
    /// Trend window, seconds.
    pub window_s: u64,
    /// Percent of the window the samples must span for `suspected`.
    pub full_pct: u64,
    /// Fewest samples for a slope.
    pub min_samples: usize,
    /// Suspect at this MB/h.
    pub slope_mb_per_h: f64,
    /// Watch at this percent of the slope limit.
    pub watch_pct: f64,
    /// The newer half must climb at least this percent of the slope limit.
    pub flatten_pct: f64,
    /// Samples in a row a holder must sit at its soft limit.
    pub holder_over_samples: usize,
    /// Consecutive growth windows for the plateau test.
    pub holder_windows: usize,
    /// Length of one such window, seconds.
    pub holder_window_s: u64,
    /// KB/h a holder must grow by in each of them.
    pub holder_slope_kb_per_h: f64,
    /// Time slices of each plateau window whose lowest readings its slope is fitted to (under 2: the raw samples).
    pub holder_floor_buckets: usize,
    /// Percent of `holder_slope_kb_per_h` the holder's floor must rise by, per hour, from its first plateau window to its last (0: off).
    pub holder_net_pct: f64,
    /// Time slices of the window whose lowest readings the slope is fitted to (under 2: the raw samples).
    pub floor_buckets: usize,
    /// Samples older than this (seconds since the epoch) are warm-up: the at-or-over-soft check reads them, the trend and the plateau
    /// test do not (`mem.leak_warmup_s` after the daemon start; 0 = every sample).
    pub trend_from_s: u64,
}

impl Params {
    /// The thresholds in force.
    pub fn from_defaults() -> Params {
        let n = |k: &str| defaults::num(k);
        Params {
            window_s: n("mem.leak_window_s"),
            full_pct: n("mem.leak_window_full_pct"),
            min_samples: n("mem.leak_min_samples") as usize,
            slope_mb_per_h: n("mem.leak_slope_mb_per_h") as f64,
            watch_pct: n("mem.leak_watch_pct") as f64,
            flatten_pct: n("mem.leak_flatten_pct") as f64,
            holder_over_samples: n("mem.leak_holder_over_samples") as usize,
            holder_windows: n("mem.leak_holder_windows") as usize,
            holder_window_s: n("mem.leak_holder_window_s"),
            holder_slope_kb_per_h: n("mem.leak_holder_slope_kb_per_h") as f64,
            holder_floor_buckets: n("mem.leak_holder_floor_buckets") as usize,
            holder_net_pct: n("mem.leak_holder_net_pct") as f64,
            floor_buckets: n("mem.leak_floor_buckets") as usize,
            trend_from_s: 0,
        }
    }
}

/// The sentinel's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Nothing grows.
    Ok,
    /// Something grows, not yet a leak.
    Watch,
    /// A leak is suspected.
    Suspected,
}

impl Level {
    /// The configured name.
    pub fn name(self) -> &'static str {
        defaults::text(match self {
            Level::Ok => "mem.leak_state_ok",
            Level::Watch => "mem.leak_state_watch",
            Level::Suspected => "mem.leak_state_suspected",
        })
    }
}

/// The part that grows most.
#[derive(Debug, Clone, PartialEq)]
pub struct Top {
    /// Holder name, or the unattributed / outside-heap label.
    pub name: String,
    /// Its growth, MB per hour.
    pub mb_per_h: f64,
    /// Percent of the basis growth it explains.
    pub share_pct: f64,
}

/// What one evaluation concluded.
#[derive(Debug, Clone)]
pub struct Verdict {
    /// The state.
    pub level: Level,
    /// Footprint slope over the window, MB/h.
    pub footprint_mb_per_h: f64,
    /// Heap slope over the window, MB/h.
    pub heap_mb_per_h: f64,
    /// Slope of the newer half of the window for the basis series, MB/h.
    pub late_mb_per_h: f64,
    /// Which series is the basis (`mem.leak_basis_*`).
    pub basis: &'static str,
    /// Samples in the window.
    pub samples: usize,
    /// Seconds the window's samples span.
    pub span_s: u64,
    /// The whole-process trend tripped (not only a holder).
    pub trend: bool,
    /// Holders flagged, with the reason text.
    pub holders: Vec<(String, &'static str)>,
    /// The part growing most.
    pub top: Option<Top>,
}

/// The median of all pairwise slopes of `pts` (x, y); `None` with fewer than two distinct x.
pub fn theil_sen(pts: &[(f64, f64)]) -> Option<f64> {
    let mut slopes = Vec::with_capacity(pts.len() * pts.len().saturating_sub(1) / 2);
    for (i, a) in pts.iter().enumerate() {
        for b in &pts[i + 1..] {
            let dx = b.0 - a.0;
            if dx > 0.0 {
                slopes.push((b.1 - a.1) / dx);
            }
        }
    }
    if slopes.is_empty() {
        return None;
    }
    slopes.sort_by(f64::total_cmp);
    let m = slopes.len() / 2;
    Some(if slopes.len() % 2 == 1 { slopes[m] } else { (slopes[m - 1] + slopes[m]) / 2.0 })
}

/// The floor of `f` over `win`: the window's time span is cut into `buckets` equal slices and each non-empty one contributes its lowest
/// reading (at the time it was read). Fewer than 2 buckets: every sample (no floor).
fn floor_points(win: &[&Sample], buckets: usize, f: impl Fn(&Sample) -> f64) -> Vec<(f64, f64)> {
    let (Some(first), Some(last)) = (win.first(), win.last()) else { return Vec::new() };
    let raw = || win.iter().map(|s| (s.t_s as f64 / hour_s(), f(s))).collect::<Vec<_>>();
    let span = last.t_s.saturating_sub(first.t_s);
    if buckets < 2 || span == 0 {
        return raw();
    }
    let mut low: Vec<Option<(u64, f64)>> = vec![None; buckets];
    for s in win {
        let i = (((s.t_s - first.t_s) as u128 * buckets as u128) / (span as u128 + 1)) as usize;
        let v = f(s);
        if let Some(slot) = low.get_mut(i.min(buckets - 1))
            && slot.is_none_or(|(_, cur)| v < cur)
        {
            *slot = Some((s.t_s, v));
        }
    }
    low.into_iter().flatten().map(|(t, v)| (t as f64 / hour_s(), v)).collect()
}

/// Slope in MB/h of the floor of `f` over `win`.
fn floor_slope(win: &[&Sample], buckets: usize, f: impl Fn(&Sample) -> f64) -> f64 {
    theil_sen(&floor_points(win, buckets, f)).unwrap_or(0.0) / mb()
}

/// Slope in MB/h of the floor of `f` over the window and over its newer half.
fn window_slopes(win: &[&Sample], buckets: usize, f: impl Fn(&Sample) -> f64 + Copy) -> (f64, f64) {
    (floor_slope(win, buckets, f), floor_slope(&win[win.len() / 2..], buckets.div_ceil(2), f))
}

fn holder_bytes(s: &Sample, name: &str) -> f64 {
    s.holders.iter().find(|h| h.name == name).map_or(0.0, |h| h.bytes as f64)
}

fn other_bytes(s: &Sample) -> f64 {
    s.heap as f64 - s.holders.iter().map(|h| h.bytes as f64).sum::<f64>()
}

/// Holders at their soft limit for the last `holder_over_samples` samples, or growing in each of the last `holder_windows` windows.
///
/// "Growing" is judged on each window's FLOOR (as the trend is) and, over all the windows, on the rise of the floor from the first window
/// to the last. A holder that refills to its working size within a window and falls back at the next idle stretch (an interpreter, a regex
/// cache) climbs inside every window and ends where it began: per window it reads as growth, over the windows it is a plateau.
fn flagged_holders(ring: &[&Sample], p: &Params) -> Vec<(String, &'static str)> {
    let Some(last) = ring.last() else { return Vec::new() };
    let mut out = Vec::new();
    let over_n = p.holder_over_samples.max(1);
    let segs = p.holder_windows.max(2);
    for h in &last.holders {
        if h.soft > 0
            && ring.len() >= over_n
            && ring[ring.len() - over_n..].iter().all(|s| s.holders.iter().any(|x| x.name == h.name && x.bytes >= x.soft && x.soft > 0))
        {
            out.push((h.name.clone(), defaults::text("mem.leak_reason_over_soft")));
            continue;
        }
        let hw = p.holder_window_s.max(1);
        let rate = p.holder_slope_kb_per_h * 1024.0; // bytes per hour
        let bytes = |s: &Sample| holder_bytes(s, &h.name);
        let mut every = true;
        let mut floors: Vec<f64> = Vec::with_capacity(segs);
        for i in 0..segs {
            let hi = last.t_s.saturating_sub(hw * (segs - 1 - i) as u64);
            let lo = hi.saturating_sub(hw);
            let seg: Vec<&Sample> = ring.iter().copied().filter(|s| s.t_s > lo && s.t_s <= hi && s.t_s >= p.trend_from_s).collect();
            let grows = seg.len() >= 3 && theil_sen(&floor_points(&seg, p.holder_floor_buckets, bytes)).is_some_and(|b_per_h| b_per_h >= rate);
            if !grows {
                every = false;
                break;
            }
            floors.push(seg.iter().map(|s| bytes(s)).fold(f64::INFINITY, f64::min));
        }
        // the floor rose across the windows, not only inside each of them
        let span_h = (hw * (segs - 1) as u64) as f64 / hour_s();
        let net_ok = || {
            p.holder_net_pct <= 0.0
                || match (floors.first(), floors.last()) {
                    (Some(a), Some(b)) => b - a >= rate * p.holder_net_pct / 100.0 * span_h,
                    _ => false,
                }
        };
        if every && net_ok() {
            out.push((h.name.clone(), defaults::text("mem.leak_reason_no_plateau")));
        }
    }
    out
}

/// Judge the ring as of `now_s`.
pub fn evaluate(ring: &[&Sample], now_s: u64, p: &Params) -> Verdict {
    let win: Vec<&Sample> = ring.iter().copied().filter(|s| s.t_s + p.window_s >= now_s && s.t_s >= p.trend_from_s).collect();
    let span_s = match (win.first(), win.last()) {
        (Some(a), Some(b)) => b.t_s - a.t_s,
        _ => 0,
    };
    let trusted = win.len() >= p.min_samples;
    let (fp, fp_late) = if win.len() >= 3 { window_slopes(&win, p.floor_buckets, |s| s.footprint as f64) } else { (0.0, 0.0) };
    let (hp, hp_late) = if win.len() >= 3 { window_slopes(&win, p.floor_buckets, |s| s.heap as f64) } else { (0.0, 0.0) };
    let full = span_s as f64 >= p.window_s as f64 * p.full_pct as f64 / 100.0;
    let climbing = |all: f64, late: f64| all >= p.slope_mb_per_h && late >= p.slope_mb_per_h * p.flatten_pct / 100.0;
    let fp_hit = climbing(fp, fp_late);
    let hp_hit = climbing(hp, hp_late);
    let trend = trusted && full && (fp_hit || hp_hit);
    let use_fp = if fp_hit && hp_hit { fp >= hp } else { fp_hit || (!hp_hit && fp >= hp) };
    let (basis, basis_slope, late) =
        if use_fp { (defaults::text("mem.leak_basis_footprint"), fp, fp_late) } else { (defaults::text("mem.leak_basis_heap"), hp, hp_late) };
    let holders = flagged_holders(ring, p);
    let watch_at = p.slope_mb_per_h * p.watch_pct / 100.0;
    let level = if trend || !holders.is_empty() {
        Level::Suspected
    } else if trusted && (fp >= watch_at || hp >= watch_at) {
        Level::Watch
    } else {
        Level::Ok
    };

    // attribution: every holder, the heap no holder claims, and the footprint outside the counted heap
    let mut top = None;
    if win.len() >= 3 {
        let names: BTreeSet<&str> = win.iter().flat_map(|s| s.holders.iter().map(|h| h.name.as_str())).collect();
        let mut cands: Vec<(String, f64)> = names.into_iter().map(|n| (n.to_string(), floor_slope(&win, p.floor_buckets, |s| holder_bytes(s, n)))).collect();
        cands.push((defaults::text("mem.leak_name_other").to_string(), floor_slope(&win, p.floor_buckets, other_bytes)));
        cands.push((defaults::text("mem.leak_name_outside").to_string(), floor_slope(&win, p.floor_buckets, |s| s.footprint as f64 - s.heap as f64)));
        let best = if trend || level != Level::Suspected {
            cands.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))
        } else {
            // a holder-only flag: name the flagged holder that grows most
            cands.into_iter().filter(|c| holders.iter().any(|h| h.0 == c.0)).max_by(|a, b| a.1.total_cmp(&b.1))
        };
        top = best.map(|(name, mb_per_h)| {
            let share_pct = if basis_slope > 0.0 { (mb_per_h / basis_slope * 100.0).clamp(0.0, 100.0) } else { 0.0 };
            Top { name, mb_per_h, share_pct }
        });
    }
    Verdict { level, footprint_mb_per_h: fp, heap_mb_per_h: hp, late_mb_per_h: late, basis, samples: win.len(), span_s, trend, holders, top }
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

impl Verdict {
    /// The report as JSON (`status --memory`, the evidence file).
    pub fn to_json(&self) -> Value {
        json!({
            "state": self.level.name(),
            "footprint_mb_per_h": r1(self.footprint_mb_per_h), "heap_mb_per_h": r1(self.heap_mb_per_h), "late_mb_per_h": r1(self.late_mb_per_h),
            "basis": self.basis, "samples": self.samples, "span_s": self.span_s, "trend": self.trend,
            "holders": self.holders.iter().map(|(n, r)| json!({"name": n, "reason": r})).collect::<Vec<_>>(),
            "top": self.top.as_ref().map(|t| json!({"name": t.name, "mb_per_h": r1(t.mb_per_h), "share_pct": r1(t.share_pct)})),
        })
    }
}

struct State {
    ring: VecDeque<Sample>,
    last_sample_s: u64,
    last_notice_s: u64,
    last: Option<Verdict>,
}

static STATE: Mutex<State> = Mutex::new(State { ring: VecDeque::new(), last_sample_s: 0, last_notice_s: 0, last: None });

fn lock() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A notice to post.
#[derive(Debug, Clone)]
pub struct Notice {
    /// The line for the event log and the owner.
    pub text: String,
    /// The top grower's name.
    pub top: String,
}

/// Whether a sample is due: the sentinel is on, the short warm-up (`mem.leak_over_soft_warmup_s`) is over and `mem.leak_sample_s` has
/// passed. Sampling starts then so a holder stuck over its soft limit is seen early; the trend waits for `mem.leak_warmup_s` in
/// [`observe`].
pub fn due(uptime_s: u64, now_s: u64) -> bool {
    defaults::raw("mem.leak_enabled").as_bool().unwrap_or(false)
        && uptime_s >= defaults::num("mem.leak_over_soft_warmup_s")
        && now_s.saturating_sub(lock().last_sample_s) >= defaults::num("mem.leak_sample_s")
}

/// Read the process now.
pub fn collect(now_s: u64) -> Sample {
    let holders = readings(&crate::mem::global().snapshot());
    Sample { t_s: now_s, footprint: crate::limits::mem_kb() * 1024, heap: crate::memstat::heap().live, holders }
}

/// Add `s` (taken `uptime_s` after the daemon start) to the ring, judge it, and return the notice due (rate-limited by
/// `mem.leak_renotify_s`). Samples from the first `mem.leak_warmup_s` count only for the at-or-over-soft check.
pub fn observe(s: Sample, uptime_s: u64) -> Option<Notice> {
    let now_s = s.t_s;
    let p = Params { trend_from_s: now_s.saturating_sub(uptime_s).saturating_add(defaults::num("mem.leak_warmup_s")), ..Params::from_defaults() };
    let mut st = lock();
    st.last_sample_s = now_s;
    st.ring.push_back(s);
    let cap = defaults::num("mem.leak_ring_max") as usize;
    while st.ring.len() > cap {
        st.ring.pop_front();
    }
    let v = {
        let (a, b) = st.ring.as_slices();
        let all: Vec<&Sample> = a.iter().chain(b.iter()).collect();
        evaluate(&all, now_s, &p)
    };
    let again = st.last_notice_s == 0 || now_s.saturating_sub(st.last_notice_s) >= defaults::num("mem.leak_renotify_s");
    let notice = (v.level == Level::Suspected && again).then(|| notice_for(&v, &st.ring));
    if notice.is_some() {
        st.last_notice_s = now_s;
    }
    st.last = Some(v);
    notice
}

fn notice_for(v: &Verdict, ring: &VecDeque<Sample>) -> Notice {
    let last = ring.back();
    let footprint = last.map_or(0, |s| s.footprint) / mb() as u64;
    let soft = defaults::num("mem.global_soft_bytes") / mb() as u64;
    let top = v.top.as_ref().map_or_else(|| "?".to_string(), |t| t.name.clone());
    let text = if v.trend {
        let hours = format!("{:.1}", v.span_s as f64 / hour_s());
        let share = format!("{:.0}%", v.top.as_ref().map_or(0.0, |t| t.share_pct));
        let rate = format!("{:+.1}", v.top.as_ref().map_or(0.0, |t| t.mb_per_h));
        defaults::render(
            "mem.leak_msg_notice",
            &[("top", &top), ("mb_per_h", &rate), ("hours", &hours), ("footprint", &footprint), ("soft", &soft), ("share", &share), ("basis", &v.basis)],
        )
    } else {
        let reason = v.holders.first().map_or("", |h| h.1);
        defaults::render("mem.leak_msg_holder_notice", &[("top", &top), ("reason", &reason), ("footprint", &footprint), ("soft", &soft)])
    };
    Notice { text, top }
}

/// The ring and the last verdict as JSON, for the evidence file.
pub fn evidence() -> Value {
    let st = lock();
    let ring: Vec<Value> = st
        .ring
        .iter()
        .map(|s| {
            let h: BTreeMap<&str, u64> = s.holders.iter().map(|h| (h.name.as_str(), h.bytes)).collect();
            json!({"t": s.t_s, "footprint": s.footprint, "heap": s.heap, "holders": h})
        })
        .collect();
    json!({"ring": ring, "verdict": st.last.as_ref().map(Verdict::to_json)})
}

/// Write `<state>/<mem.leak_dir>/leak-<ts>.json` with the ring, the verdict and `memory` (the full `status --memory` report).
pub fn write_evidence(memory: Value, ts_ms: u64) -> std::io::Result<PathBuf> {
    let dir = crate::paths::dir().join(defaults::text("mem.leak_dir"));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("leak-{ts_ms}.json"));
    let mut doc = evidence();
    doc["ts_ms"] = json!(ts_ms);
    doc["memory"] = memory;
    crate::atomic::write(&path, serde_json::to_vec_pretty(&doc).unwrap_or_default())?;
    Ok(path)
}

/// The `leak` section of `status --memory` and the pulse: state, slope and top grower.
pub fn status() -> Value {
    let st = lock();
    let enabled = defaults::raw("mem.leak_enabled").as_bool().unwrap_or(false);
    match &st.last {
        Some(v) => {
            let mut j = v.to_json();
            j["enabled"] = json!(enabled);
            j["last_notice_s"] = json!(st.last_notice_s);
            j["slope_mb_per_h"] = json!(r1(if v.basis == defaults::text("mem.leak_basis_heap") { v.heap_mb_per_h } else { v.footprint_mb_per_h }));
            j
        }
        None => json!({"enabled": enabled, "state": Level::Ok.name(), "samples": 0, "slope_mb_per_h": 0.0, "top": null, "holders": [], "warming_up": true}),
    }
}

/// The holders of a registry snapshot as sentinel readings. An instance holder reports the SUM of its instances against a
/// limit that applies to each one, so its soft limit is scaled by the live instance count (else it always reads as over).
pub(crate) fn readings(snapshot: &Value) -> Vec<HolderReading> {
    snapshot["holders"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|h| HolderReading {
                    name: h["name"].as_str().unwrap_or_default().to_string(),
                    bytes: h["bytes"].as_u64().unwrap_or(0),
                    soft: h["soft_bytes"].as_u64().unwrap_or(0).saturating_mul(h["instances"].as_u64().unwrap_or(1).max(1)),
                })
                .collect()
        })
        .unwrap_or_default()
}
