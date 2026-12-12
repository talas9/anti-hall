//! The telemetry reports (D78, D77): `telemetry summary`, `telemetry events`, and the NET section of `impact`.
//!
//! Each report reads what was flushed to the databases and, when it runs inside the daemon, adds what the recorder holds
//! that has not been flushed yet, so a live report is current. Without a daemon it reads the databases only, and says so:
//! it then lacks at most the last `telemetry.flush_ms` of data.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

use super::event::{DAY_MS, Event, Extras, Fields, Kind, day_of};
use super::persist::{DayRow, TelDb};
use super::recorder::{Delta, Recorder};
use super::rollup::merge_days;
use super::route::{NetInput, PriceTable, net};
use crate::defaults;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// A window like `7d` or `14` (days); `None` when it is not one of those shapes. The data is kept in per-day buckets, so a finer
/// unit (`36h`, `15m`) is refused rather than silently rounded to whole days.
pub fn parse_window(s: &str) -> Option<u64> {
    let s = s.trim();
    let num = s.strip_suffix('d').unwrap_or(s);
    num.parse::<u64>().ok().map(|n| n.max(1))
}

/// The window in days for a user-given value: empty means `telemetry.default_window_days`; anything that is not days is an error
/// naming the accepted form.
pub fn check_window(requested: &str) -> Result<u64, String> {
    if requested.trim().is_empty() {
        return Ok(defaults::num("telemetry.default_window_days"));
    }
    parse_window(requested).ok_or_else(|| defaults::render("msg.window_bad", &[("window", &requested)]))
}

/// The window in days: the requested one, else `telemetry.default_window_days` (callers that take a user's value check it with
/// [`check_window`] first).
pub fn window_days(requested: &str) -> u64 {
    parse_window(requested).unwrap_or_else(|| defaults::num("telemetry.default_window_days"))
}

/// The upper bound of the bucket holding rank `q` of `hist`; `None` when it falls in the overflow bucket (above the
/// largest bound) or there is nothing recorded.
pub fn quantile(hist: &[u64], bounds: &[u64], q: f64) -> Option<u64> {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return None;
    }
    let rank = ((total as f64) * q).ceil().max(1.0) as u64;
    let mut seen = 0;
    for (i, c) in hist.iter().enumerate() {
        seen += c;
        if seen >= rank {
            return bounds.get(i).copied();
        }
    }
    None
}

/// Counter rows of the last `days` days (hot and archive merged), plus what the recorder has not flushed yet (counted
/// in today's row).
fn window_rows(tel: Option<&TelDb>, rec: Option<&Recorder>, days: u64, now_ms: u64) -> Vec<DayRow> {
    let today = day_of(now_ms);
    let from = today - days as i64 + 1;
    let mut rows = tel.map(|t| merge_days(t.counts(from, today), t.daily(from, today))).unwrap_or_default();
    if let Some(r) = rec {
        for d in r.pending_deltas() {
            match rows.iter_mut().find(|x| x.day == today && x.delta.k == d.k && x.delta.h == d.h && x.delta.e == d.e && x.delta.o == d.o) {
                Some(x) => x.delta.merge(&d),
                None => rows.push(DayRow { day: today, delta: d }),
            }
        }
    }
    rows
}

/// Bytes injected into model context in `rows`: the kinds `telemetry.injection_kinds` lists (checks and spills).
fn hook_injected(rows: &[DayRow]) -> u64 {
    let kinds = defaults::list("telemetry.injection_kinds");
    rows.iter().filter(|r| kinds.contains(&r.delta.k.as_str())).map(|r| r.delta.ib_sum).sum()
}

fn add(m: &mut Map<String, Value>, key: &str, by: u64) {
    let cur = m.get(key).and_then(Value::as_u64).unwrap_or(0);
    m.insert(key.to_string(), json!(cur + by));
}

/// The events of `kind` in the last `days` days, flushed and not yet flushed, oldest first, at most `telemetry.summary_event_limit`.
fn kind_events(tel: Option<&TelDb>, rec: Option<&Recorder>, kind: Kind, days: u64, now_ms: u64) -> Vec<Event> {
    let since = now_ms.saturating_sub(days * DAY_MS);
    let limit = defaults::num("telemetry.summary_event_limit") as usize;
    let mut ev = tel.map(|t| t.events(kind.name(), since, limit)).unwrap_or_default();
    if let Some(r) = rec {
        ev.extend(r.pending_events().into_iter().filter(|e| e.kind == kind && e.ts_ms >= since));
    }
    ev.sort_by_key(|e| e.ts_ms);
    let skip = ev.len().saturating_sub(limit);
    ev.into_iter().skip(skip).collect()
}

fn fields_of(e: &Event) -> Option<&Fields> {
    match &e.extras {
        Extras::Fields(f) => Some(f),
        Extras::Jev(j) => Some(&j.more),
        _ => None,
    }
}

fn bump(m: &mut Map<String, Value>, key: &str) {
    add(m, key, 1);
}

/// `telemetry summary`'s per-kind detail: what the Jev calls, state-writing commands, model calls and daemon health snapshots
/// of the window said. The counters (`by_hook`) already carry every kind's count, outcomes and latency; these sections add the
/// numbers the counters do not hold (cost, items changed, tokens, readings).
fn detail_sections(tel: Option<&TelDb>, rec: Option<&Recorder>, days: u64, now_ms: u64) -> Value {
    // jev: per integration
    let mut jev: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let (mut j_calls, mut j_cache, mut j_err, mut j_open, mut j_cost) = (0u64, 0u64, 0u64, 0u64, 0u64);
    for e in kind_events(tel, rec, Kind::Jev, days, now_ms) {
        let Extras::Jev(j) = &e.extras else { continue };
        let slot = jev.entry(j.integration.as_str().to_string()).or_default();
        let (backend, breaker) = (j.more.get_tok("backend").unwrap_or(""), j.more.get_tok("breaker").unwrap_or(""));
        let failed = matches!(e.o, super::event::Outcome::Error | super::event::Outcome::Timeout);
        add(slot, "calls", 1);
        add(slot, "cost_uc", j.cost_uc);
        // what a "call" was: a fresh model call, a cache hit (no model), or no answer at all (the rule baseline stood: skipped by the
        // context gate, mode off, breaker open, ...), with the reason the call recorded
        if backend == "cache" {
            add(slot, "cached", 1);
        } else if backend == defaults::text("telemetry.jev_skip_backend") {
            add(slot, "skipped", 1);
            let why = j.more.get_tok("error").filter(|w| !w.is_empty()).unwrap_or(defaults::text("telemetry.jev_skip_reason_default"));
            let reasons = slot.entry("skip_reasons").or_insert_with(|| json!({}));
            if let Some(m) = reasons.as_object_mut() {
                bump(m, why);
            }
        } else {
            add(slot, "model_calls", 1);
            add(slot, "ms_sum", e.ms as u64);
        }
        let max = slot.get("ms_max").and_then(Value::as_u64).unwrap_or(0).max(e.ms as u64);
        slot.insert("ms_max".into(), json!(max));
        let verdicts = slot.entry("verdicts").or_insert_with(|| json!({}));
        if let Some(m) = verdicts.as_object_mut() {
            bump(m, j.verdict.as_str());
        }
        let modes = slot.entry("modes").or_insert_with(|| json!({}));
        if let Some(m) = modes.as_object_mut() {
            bump(m, j.mode.as_str());
        }
        if backend == "cache" {
            add(slot, "cache_hits", 1);
            j_cache += 1;
        }
        if failed {
            add(slot, "errors", 1);
            j_err += 1;
        }
        if breaker == "open" {
            add(slot, "breaker_open", 1);
            j_open += 1;
        }
        j_calls += 1;
        j_cost += j.cost_uc;
    }
    let jev_by: Map<String, Value> = jev
        .into_iter()
        .map(|(k, mut m)| {
            // the mean time is over the calls that reached a model; a cached or skipped call took no model time
            let model_calls = m.get("model_calls").and_then(Value::as_u64).unwrap_or(0);
            let sum = m.remove("ms_sum").and_then(|v| v.as_u64()).unwrap_or(0);
            m.insert("mean_ms".into(), json!(sum.checked_div(model_calls).unwrap_or(0)));
            for k in ["model_calls", "cached", "skipped"] {
                m.entry(k).or_insert(json!(0));
            }
            (k, Value::Object(m))
        })
        .collect();
    // cmd: per command
    let mut cmd: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for e in kind_events(tel, rec, Kind::Cmd, days, now_ms) {
        let slot = cmd.entry(e.h.as_str().to_string()).or_default();
        add(slot, "runs", 1);
        add(slot, "ms_total", e.ms as u64);
        if e.o == super::event::Outcome::Error {
            add(slot, "errors", 1);
        }
        add(slot, "items", fields_of(&e).and_then(|f| f.get_num("items")).unwrap_or(0));
    }
    // model: per backend and model alias
    let mut model: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for e in kind_events(tel, rec, Kind::Model, days, now_ms) {
        let slot = model.entry(format!("{}/{}", e.h, e.e)).or_default();
        add(slot, "calls", 1);
        add(slot, "ms_total", e.ms as u64);
        if e.o != super::event::Outcome::Allow {
            add(slot, "errors", 1);
        }
        add(slot, "tokens_in", fields_of(&e).and_then(|f| f.get_num("tokens_in")).unwrap_or(0));
        add(slot, "tokens_out", fields_of(&e).and_then(|f| f.get_num("tokens_out")).unwrap_or(0));
    }
    let agent = agent_section(kind_events(tel, rec, Kind::Agent, days, now_ms));
    let stop_channel = stop_channel_section(&kind_events(tel, rec, Kind::StopChan, days, now_ms));
    // daemon: the newest snapshot
    let snaps = kind_events(tel, rec, Kind::Daemon, days, now_ms);
    let latest = snaps.last().map(|e| {
        let mut m = Map::new();
        m.insert("ts_ms".into(), json!(e.ts_ms));
        if let Some(f) = fields_of(e) {
            f.put_json(&mut m);
        }
        Value::Object(m)
    });
    json!({
        "jev": {"calls": j_calls, "cache_hits": j_cache, "errors": j_err, "breaker_open": j_open, "cost_uc": j_cost, "by_integration": jev_by},
        "cmd": cmd,
        "model": model,
        "agent": agent,
        "stop_channel": stop_channel,
        "daemon": {"snapshots": snaps.len(), "latest": latest},
    })
}

/// The Stop channel's counters of the window (GH #540): every counter of `stop_channel.counters` with its total and its split by
/// check, model and project (a counter nothing used shows 0, so a switch that never fired is visible as such).
fn stop_channel_section(events: &[Event]) -> Value {
    let mut out = Map::new();
    for c in defaults::list("stop_channel.counters") {
        out.insert(c.to_string(), json!({"total": 0, "by_check": {}, "by_model": {}, "by_project": {}}));
    }
    for e in events {
        let Some(slot) = out.get_mut(e.h.as_str()).and_then(Value::as_object_mut) else { continue };
        add(slot, "total", 1);
        let tok = |name: &str| fields_of(e).and_then(|f| f.get_tok(name)).unwrap_or("").to_string();
        let split = [("by_check", e.e.as_str().to_string()), ("by_model", tok("model")), ("by_project", tok("project"))];
        for (key, val) in split {
            if let Some(m) = slot.get_mut(key).and_then(Value::as_object_mut) {
                bump(m, &val);
            }
        }
    }
    Value::Object(out)
}

/// The agent tracker's daily totals: signals raised by name, reminders by channel and result, recoveries (with the mean
/// seconds they took), false positives, and the tokens flagged agents burned (the growth of an agent's cumulative input and
/// output tokens between two series samples taken while a signal was up on it).
pub fn agent_section(events: Vec<super::event::Event>) -> Value {
    let (mut signals, mut sent, mut suppressed): (BTreeMap<String, u64>, BTreeMap<String, u64>, BTreeMap<String, u64>) = Default::default();
    let (mut recovered, mut fps, mut lat_sum, mut samples, mut burned) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut last: BTreeMap<String, u64> = BTreeMap::new();
    let mut evs = events;
    evs.sort_by_key(|e| e.ts_ms);
    for e in &evs {
        let f = fields_of(e);
        let num = |k: &str| f.and_then(|f| f.get_num(k)).unwrap_or(0);
        match e.h.as_str() {
            "signal" if e.o == super::event::Outcome::Advise => *signals.entry(e.e.as_str().to_string()).or_default() += 1,
            "reminder" => {
                let m = if e.o == super::event::Outcome::Skip { &mut suppressed } else { &mut sent };
                *m.entry(f.and_then(|f| f.get_tok("channel")).unwrap_or("").to_string()).or_default() += 1;
            }
            "outcome" => match e.e.as_str() {
                "recovered" => {
                    recovered += 1;
                    lat_sum += num("lat_s");
                }
                "false_positive" => fps += 1,
                _ => {}
            },
            "series" => {
                samples += 1;
                let agent = f.and_then(|f| f.get_tok("agent")).unwrap_or("").to_string();
                let total = num("tin") + num("tout");
                if let Some(prev) = last.insert(agent, total)
                    && num("flagged") == 1
                {
                    burned += total.saturating_sub(prev);
                }
            }
            _ => {}
        }
    }
    json!({
        "series_samples": samples, "signals": signals, "reminders_sent": sent, "reminders_suppressed": suppressed,
        "recoveries": recovered, "mean_recovery_s": lat_sum.checked_div(recovered).unwrap_or(0), "false_positives": fps, "tokens_burned_flagged": burned,
    })
}

/// The `telemetry summary` report for the last `days` days.
pub fn summary_json(tel: Option<&TelDb>, rec: Option<&Recorder>, days: u64, now_ms: u64) -> Value {
    let _one_wait = tel.map(|t| t.read_scope());
    let rows = window_rows(tel, rec, days, now_ms);
    let bounds = super::persist::defaults_bounds();
    let (mut by_outcome, mut by_kind) = (Map::new(), Map::new());
    let mut by_check: BTreeMap<(String, String), Delta> = BTreeMap::new();
    let mut total = 0;
    for r in &rows {
        total += r.delta.n;
        add(&mut by_outcome, &r.delta.o, r.delta.n);
        add(&mut by_kind, &r.delta.k, r.delta.n);
        let slot = by_check.entry((r.delta.k.clone(), r.delta.h.clone())).or_insert_with(|| Delta {
            k: r.delta.k.clone(),
            h: r.delta.h.clone(),
            e: String::new(),
            o: String::new(),
            n: 0,
            us_sum: 0,
            ib_sum: 0,
            hist: vec![],
        });
        slot.merge(&r.delta);
    }
    let mut outcomes_of: BTreeMap<(String, String), Map<String, Value>> = BTreeMap::new();
    for r in &rows {
        add(outcomes_of.entry((r.delta.k.clone(), r.delta.h.clone())).or_default(), &r.delta.o, r.delta.n);
    }
    let by_hook: Vec<Value> = by_check
        .iter()
        .map(|((k, h), d)| {
            json!({
                "k": k, "h": h, "n": d.n, "outcomes": outcomes_of.get(&(k.clone(), h.clone())), "injected_bytes": d.ib_sum,
                "mean_us": d.us_sum.checked_div(d.n).unwrap_or(0),
                "p50_us": quantile(&d.hist, &bounds, 0.5), "p95_us": quantile(&d.hist, &bounds, 0.95), "p99_us": quantile(&d.hist, &bounds, 0.99),
            })
        })
        .collect();
    let drops = rec.map(|r| r.drops());
    json!({
        "window": {"days": days, "from_day": day_of(now_ms) - days as i64 + 1, "to_day": day_of(now_ms)},
        "persisted": tel.is_some(),
        "live": rec.is_some(),
        "note": defaults::render("msg.tel_loss_window", &[("flush_ms", &defaults::num("telemetry.flush_ms"))]),
        "invocations": total,
        "injected_bytes": hook_injected(&rows),
        "by_outcome": by_outcome,
        "by_kind": by_kind,
        "by_hook": by_hook,
        "latency_note": defaults::text("msg.metrics_quantile_note"),
        "dropped": drops.map(|d| json!({"slots": d.slots, "ring": d.ring})),
        "events_held": tel.map(|t| t.held_events()),
        "detail": detail_sections(tel, rec, days, now_ms),
    })
}

/// The `telemetry events` report: the newest events of `kind` (empty: any) in the last `days` days, flushed and not yet
/// flushed, at most `limit`, oldest first.
pub fn events_json(tel: Option<&TelDb>, rec: Option<&Recorder>, kind: &str, days: u64, limit: usize, now_ms: u64) -> Value {
    let _one_wait = tel.map(|t| t.read_scope());
    let since = now_ms.saturating_sub(days * DAY_MS);
    let mut ev = tel.map(|t| t.events(kind, since, limit)).unwrap_or_default();
    if let Some(r) = rec {
        ev.extend(r.pending_events().into_iter().filter(|e| (kind.is_empty() || e.kind.name() == kind) && e.ts_ms >= since));
    }
    ev.sort_by_key(|e| e.ts_ms);
    let skip = ev.len().saturating_sub(limit);
    let events: Vec<Value> = ev.into_iter().skip(skip).map(|e| e.to_json()).collect();
    json!({"window": {"days": days}, "kind": kind, "count": events.len(), "events": events})
}

/// Separate counterfactual scenarios from observed routing economics; never add these to NET.
pub fn avoided_waste_json(tel: Option<&TelDb>, rec: Option<&Recorder>, days: u64, now: u64) -> Value {
    let rows = window_rows(tel, rec, days, now);
    let cfg = defaults::raw("impact.avoided_waste");
    let price = PriceTable::from_defaults().price(cfg.str_field("model"));
    let mut figures = Map::new();
    for (name, spec) in cfg.get("events").and_then(defaults::V::as_table).unwrap_or_default() {
        let check = spec.str_field("check");
        let count: u64 = rows.iter().filter(|r| r.delta.k == "check" && r.delta.h == check && r.delta.o == "block").map(|r| r.delta.n).sum();
        let n = |k| spec.get(k).and_then(defaults::V::as_integer).unwrap_or(0).max(0) as u64;
        let tokens = n("tokens_per_event");
        let seconds = n("seconds_per_event");
        figures.insert(
            name.to_string(),
            json!({
                "label": defaults::text("impact.estimate_label"), "events_label": defaults::text("impact.measured_label"),
                "events": if check.is_empty() { None } else { Some(count) }, "check": check,
                "tokens_per_event": tokens, "seconds_per_event": seconds, "priced_as": cfg.str_field("model"),
                "estimated_tokens": if check.is_empty() { None } else { count.checked_mul(tokens) },
                "estimated_seconds": if check.is_empty() { None } else { count.checked_mul(seconds) },
                "estimated_usd": if check.is_empty() { None } else { price.map(|p| count as f64 * tokens as f64 * p.input as f64 / 1e12) },
                "formula": cfg.str_field("formula"), "how_counted": cfg.str_field("how_counted"),
                "unavailable": if check.is_empty() { Some(cfg.str_field("unavailable")) } else { None },
            }),
        );
    }
    json!({"label": defaults::text("impact.estimate_label"), "included_in_net": false, "window": {"days": days}, "figures": figures})
}

/// The NET section of `impact` for the last `days` days: routing saved and spent up in both directions, minus the spenders.
pub fn net_json(tel: Option<&TelDb>, rec: Option<&Recorder>, days: u64, now_ms: u64) -> Value {
    let _one_wait = tel.map(|t| t.read_scope());
    let since = now_ms.saturating_sub(days * DAY_MS);
    let mut events = tel.map(|t| t.impact_events(since)).unwrap_or_default();
    if let Some(r) = rec {
        events.extend(r.pending_events().into_iter().filter(|e| matches!(e.extras, Extras::Route(_) | Extras::Spawn(_) | Extras::Jev(_)) && e.ts_ms >= since));
    }
    let rows = window_rows(tel, rec, days, now_ms);
    let prices = PriceTable::from_defaults();
    let mut v = net(&NetInput {
        events: &events,
        injected_bytes: hook_injected(&rows),
        prices: &prices,
        link_window_ms: defaults::num("telemetry.link_window_s") * 1000,
        bytes_per_token: defaults::num("telemetry.bytes_per_token"),
    });
    v["window"] = json!({"days": days});
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_parse_in_days_only() {
        assert_eq!(parse_window("7d"), Some(7));
        assert_eq!(parse_window("36h"), None);
        assert_eq!(parse_window("15m"), None);
        assert_eq!(parse_window("14"), Some(14));
        assert_eq!(parse_window("soon"), None);
        assert_eq!(parse_window(""), None);
        assert_eq!(window_days("bogus"), defaults::num("telemetry.default_window_days"));
    }

    /// A fixed moment so the report is the same text on every run.
    const NOW: u64 = 1_790_000_000_000;

    fn at(mut e: Event, back_s: u64) -> Event {
        e.ts_ms = NOW - back_s * 1000;
        e
    }

    #[test]
    fn the_summary_covers_node_hooks_jev_commands_model_calls_and_daemon_health_snapshot() {
        use super::super::emit::{self, JevCall, ModelCall, NodeRun};
        use super::super::event::Outcome;
        let rec = Recorder::from_defaults();
        rec.record(Kind::Hook, "hook", "PreToolUse", Outcome::Allow, 800, 0);
        let node = |id, o, micros, out_bytes, exit, fate| {
            at(emit::node_run(&NodeRun { id, event: "PreToolUse", outcome: o, micros, out_bytes, err_bytes: 0, exit, fate }), 600)
        };
        rec.event(node("git-guard", Outcome::Allow, 21_000, 0, Some(0), "ran"));
        rec.event(node("git-guard", Outcome::Block, 34_000, 120, Some(2), "ran"));
        rec.event(node("edit-guard", Outcome::Timeout, 5_000_000, 0, None, "timeout"));
        let jev = |verdict, o, ms, cost_uc, backend, breaker, error| {
            at(
                emit::jev_call(&JevCall {
                    integration: "speculation",
                    mode: "on",
                    verdict,
                    outcome: o,
                    conf_pm: Some(940),
                    ms,
                    cost_uc,
                    backend,
                    breaker,
                    error,
                }),
                300,
            )
        };
        rec.event(jev("added", Outcome::Advise, 410, 85, "jev", "closed", None));
        rec.event(jev("none", Outcome::Allow, 0, 0, "cache", "closed", None));
        rec.event(jev("no-answer", Outcome::Error, 1200, 0, "baseline-only", "open", Some("http-500")));
        rec.event(at(emit::command_run("migrate", "-", 0, 48_000, 2), 120));
        rec.event(at(emit::command_run("config", "heal", 1, 9_000, 0), 90));
        rec.event(at(
            emit::model_call(&ModelCall {
                backend: "codex",
                model: "sonnet",
                purpose: "judge",
                outcome: Outcome::Allow,
                micros: 2_300_000,
                tokens_in: Some(900),
                tokens_out: Some(60),
            }),
            60,
        ));
        rec.event(at(
            emit::daemon_snapshot(false, &[("rss_kb", 88_000), ("rss_cap_kb", 400_000), ("restarts", 0), ("workers", 4), ("busy", 1), ("queue_depth", 0)]),
            30,
        ));
        rec.event(at(
            emit::daemon_snapshot(
                true,
                &[("rss_kb", 91_500), ("rss_cap_kb", 400_000), ("restarts", 1), ("workers", 4), ("busy", 3), ("queue_depth", 2), ("saturated", 1)],
            ),
            5,
        ));
        let v = summary_json(None, Some(&rec), 7, NOW);
        insta::assert_snapshot!("summary_with_coverage_telemetry", serde_json::to_string_pretty(&v).unwrap());
    }

    #[test]
    fn quantiles_are_bucket_upper_bounds_and_null_above_the_last() {
        let b = [100, 1000];
        assert_eq!(quantile(&[9, 1, 0], &b, 0.5), Some(100));
        assert_eq!(quantile(&[9, 1, 0], &b, 0.95), Some(1000));
        assert_eq!(quantile(&[0, 0, 5], &b, 0.5), None);
        assert_eq!(quantile(&[0, 0, 0], &b, 0.5), None);
    }
}
