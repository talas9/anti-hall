//! `ah-engine jev-report`: the command half of the Jev report (moved up from `jev/report.rs`, #848): the argument plan, the
//! credit balance request, the audit / label / latch writes and the output. The reads and the weekly scorecard stay in
//! [`crate::jev::report`] (the script host needs the scorecard from below). Every threshold, list and word is
//! `engine/defaults/jev_report.toml`; the rules are the plugin script `engine/logic/rules/jev-report.js`.
use crate::clidata::Parsed;
use crate::defaults;
use crate::jev::credentials::resolve_key;
use crate::jev::report::{base_of, cfg, js_join_text, now_ms, read_data, read_one, rules, settings_for, texts, weekly_settings};
use crate::jev::settings::{JevSettings, Vendor};
use crate::jev::transport::{BodyError, HttpTransport, NetError, Request, Transport};
use crate::ops::{env_snapshot, err, home, out};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A run that could not finish (the rules script is off or failed, a file could not be written): the reason on stderr and the
/// failure exit; nothing else is written.
pub fn fail(why: &str) -> i32 {
    err(&(defaults::render("jevrep.msg_fail", &[("why", &why)]) + "\n"));
    defaults::num("jevrep.fail_exit") as i32
}

// ---- the credit balance ------------------------------------------------------------------------------------------------

/// A number as `JSON.stringify` writes it.
pub fn jnum(f: f64) -> String {
    crate::checks::jsport::num::to_js_string(f)
}

/// JavaScript's `StringToNumber`: trimmed, empty is 0, `0x` / `0o` / `0b` integer literals (no sign), `Infinity` with an
/// optional sign, else a decimal literal; anything else is NaN.
pub fn js_string_number(s: &str) -> f64 {
    let t = s.trim_matches(crate::jev::is_js_whitespace);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            // digit by digit, as the specification's mathematical value rounded to a double
            return digits.chars().fold(0.0, |acc, c| acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0)));
        }
    }
    let unsigned = t.strip_prefix(['+', '-']).unwrap_or(t);
    if unsigned == "Infinity" {
        return if t.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    // a decimal literal: digits, an optional fraction, an optional exponent (Rust's parser also takes inf / nan words and
    // nothing else JavaScript refuses, so those are ruled out first)
    let decimal = unsigned.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) && unsigned.chars().any(|c| c.is_ascii_digit());
    if !decimal {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Number(v)` for every shape a JSON answer can hold.
pub fn js_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_string_number(s),
        Value::Array(a) => js_string_number(&a.iter().map(js_join_text).collect::<Vec<_>>().join(",")),
        Value::Object(_) => f64::NAN,
    }
}

/// The result object of one balance request, in Node's key order, without the `cached` mark.
pub fn balance_request(settings: &JevSettings, transport: &dyn Transport) -> String {
    let reason = |r: &str, ms: Option<u128>| -> String {
        match ms {
            Some(ms) => format!("{{\"ok\":false,\"reason\":{},\"ms\":{ms}}}", crate::jev::question::json_str(r)),
            None => format!("{{\"ok\":false,\"reason\":{}}}", crate::jev::question::json_str(r)),
        }
    };
    if !settings.enabled {
        return reason(defaults::text("jevrep.reason_disabled"), None);
    }
    let primary = settings.transport == Vendor::Vercel;
    if !primary && settings.fallback != Some(Vendor::Vercel) {
        return format!(
            "{{\"ok\":false,\"reason\":{},\"transport\":{}}}",
            crate::jev::question::json_str(defaults::text("jevrep.reason_unsupported")),
            crate::jev::question::json_str(settings.transport.as_str())
        );
    }
    let Some(key) = resolve_key(settings, Vendor::Vercel).key else { return reason(defaults::text("jevrep.reason_no_key"), None) };
    let url = settings.endpoint_overrides[0]
        .clone()
        .or_else(|| if primary { settings.endpoint_override.clone() } else { None })
        .unwrap_or_else(|| defaults::text("jevrep.credits_endpoint").to_string());
    let started = Instant::now();
    let timeout = std::time::Duration::from_millis(settings.timeout_ms);
    let res = transport.send(&Request { body: None, url: &url, bearer: key.expose(), timeout });
    let ms = || started.elapsed().as_millis();
    let resp = match res {
        Ok(r) => r,
        Err(NetError::Timeout) => return reason(defaults::text("jevrep.reason_timeout"), Some(ms())),
        Err(NetError::Network) => return reason(defaults::text("jevrep.reason_network"), Some(ms())),
    };
    if !(200..300).contains(&resp.status) {
        return reason(&defaults::render("jevrep.reason_http", &[("status", &resp.status)]), Some(ms()));
    }
    let body = match resp.body {
        Ok(b) => b,
        Err(BodyError::Timeout | BodyError::Other) => return reason(defaults::text("jevrep.reason_parse"), Some(ms())),
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&body) else { return reason(defaults::text("jevrep.reason_parse"), Some(ms())) };
    // `Number(json && json.balance)`: a falsy answer reads as 0 for both fields, an object answers by field, anything else is NaN
    let pick = |name: &str| -> f64 {
        match &parsed {
            Value::Null | Value::Bool(false) => 0.0,
            Value::Number(n) if n.as_f64() == Some(0.0) => 0.0,
            Value::String(t) if t.is_empty() => 0.0,
            Value::Object(m) => m.get(name).map_or(f64::NAN, js_number),
            _ => f64::NAN,
        }
    };
    let (balance, used) = (pick(defaults::text("jevrep.credits_balance_field")), pick(defaults::text("jevrep.credits_used_field")));
    if !balance.is_finite() {
        return reason(defaults::text("jevrep.reason_bad_response"), Some(ms()));
    }
    format!(
        "{{\"ok\":true,\"vendor\":{},\"balanceUsd\":{},\"totalUsedUsd\":{},\"ms\":{}}}",
        crate::jev::question::json_str(Vendor::Vercel.as_str()),
        jnum(balance),
        if used.is_finite() { jnum(used) } else { "null".to_string() },
        ms()
    )
}

/// `getCreditBalanceCached`: the result as JSON text (with the `cached` mark), and the cache file's new text when it changed;
/// `None` when the rules script could not run.
pub fn credit_text(real_home: &Path, now: u64, transport: &dyn Transport) -> Option<(String, Option<String>)> {
    let base = base_of(real_home);
    let cache_path = base.join(defaults::text("jevrep.credits_cache_file"));
    let cache_text = read_one(&cache_path);
    let probe = rules("jevReportCredit", &json!({"cacheText": cache_text, "now": now, "ttl": defaults::num("jevrep.credits_ttl_ms")}))?;
    if let Some(hit) = probe.get("hit").and_then(Value::as_str) {
        return Some((hit.to_string(), None));
    }
    let settings = settings_for(real_home);
    let result = balance_request(&settings, transport);
    let reason = serde_json::from_str::<Value>(&result).ok().and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_string));
    let local = reason.as_deref().is_some_and(|r| defaults::list("jevrep.uncached_reasons").contains(&r));
    let entry = (!local).then(|| format!("{{\"fetchedAt\":{now},\"vendor\":{},\"result\":{result}}}", crate::jev::question::json_str(Vendor::Vercel.as_str())));
    let with_mark = format!("{},\"cached\":false}}", &result[..result.len().saturating_sub(1)]);
    Some((with_mark, entry))
}

// ---- the writes -------------------------------------------------------------------------------------------------------

/// Appends one line to the audit file at `path`, creating it if needed.
pub fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::OpenOptions::new().append(true).create(true).open(path)?.write_all(line.as_bytes())
}

/// Replaces the audit file at `path` with the given lines.
pub fn rewrite_audit(path: &Path, lines: &[String]) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if lines.is_empty() {
        remove_if_there(path)?;
    } else {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(defaults::num("jevrep.audit_mode") as u32).open(path)?;
        f.write_all((lines.join("\n") + "\n").as_bytes())?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(defaults::num("jevrep.audit_mode") as u32))?;
    }
    remove_if_there(&PathBuf::from(format!("{}.{}", path.display(), defaults::text("jevrep.audit_backup_gen"))))
}

/// Deletes `p` if it exists; a missing file is not an error.
pub fn remove_if_there(p: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Write the credit cache the way Node does: a temporary file beside it, renamed over it; best effort.
pub fn write_cache(path: &Path, text: &str) {
    let tmp = PathBuf::from(format!("{}.tmp.{}", path.display(), std::process::id()));
    if let Some(dir) = path.parent() {
        crate::discard::harmless(std::fs::create_dir_all(dir)); // keep: the cache is best effort, as Node's
    }
    // Node's temporary name (`<file>.tmp.<pid>`) through crate::atomic, left in place when the rename fails as Node leaves it
    let style = crate::atomic::Style { leave_temp_on_rename_failure: true, ..crate::atomic::Style::default() };
    if crate::atomic::stage(&tmp, text, style).is_ok() {
        crate::discard::harmless(crate::atomic::replace(&tmp, path, style)); // keep: as above
    }
}

// ---- the command ------------------------------------------------------------------------------------------------------

/// Reads a string value under `key` from a JSON value, if present.
pub fn s(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

/// `jev-report [...]`
pub fn run_cmd(p: &Parsed) -> i32 {
    run_with(p, &HttpTransport::new())
}

/// Runs the jev report through the given transport; returns an exit code.
pub fn run_with(p: &Parsed, transport: &dyn Transport) -> i32 {
    let env = env_snapshot();
    let real_home = PathBuf::from(home(&env));
    let argv = &p.raw;
    let Some(plan) = rules("jevReportPlan", &json!({"argv": argv})) else { return fail(defaults::text("jevrep.why_script")) };
    let given = s(&plan, "home").filter(|h| !h.is_empty());
    let home_dir = given.as_deref().map_or_else(|| real_home.clone(), PathBuf::from);
    let base = base_of(&home_dir);
    let now = now_ms();
    let path = |key: &str| base.join(defaults::text(key));
    let cmd = s(&plan, "cmd").unwrap_or_default();
    let audit_files = || -> Vec<PathBuf> {
        let live = base.join(defaults::text("jev.log_dir")).join(defaults::text("jev.audit_file"));
        vec![PathBuf::from(format!("{}.{}", live.display(), defaults::text("jevrep.audit_backup_gen"))), live]
    };
    let mut input = json!({"argv": argv, "now": now, "cfg": cfg()});
    let mut label_path = None;
    let mut audit_path = None;
    match cmd.as_str() {
        "label" => {
            let labels_file = path("jevrep.labels_log");
            input["labels"] = json!(read_one(&labels_file).into_iter().collect::<Vec<_>>());
            input["audit"] = json!(texts(&audit_files()));
            label_path = Some(labels_file);
        }
        "prune-audit" => {
            input["audit"] = json!(texts(&audit_files()));
            audit_path = audit_files().pop();
        }
        _ => {
            let weekly = plan.get("weekly").and_then(Value::as_bool).unwrap_or(false);
            let grouped = plan.get("grouped").and_then(Value::as_bool).unwrap_or(false);
            read_data(&mut input, &base, &home_dir);
            let mut cache_entry = None;
            if !weekly && !grouped {
                let (text, entry) = match credit_text(&real_home, now, transport) {
                    Some(t) => t,
                    None => return fail(defaults::text("jevrep.why_script")),
                };
                input["credit"] = json!(text);
                cache_entry = entry;
            }
            if weekly {
                let Some(first) = rules("jevReportRun", &input) else { return fail(defaults::text("jevrep.why_script")) };
                let ids = first.get("needModes").and_then(Value::as_array).cloned().unwrap_or_default();
                let mut modes = serde_json::Map::new();
                let wst = weekly_settings(&real_home, given.as_deref().map(Path::new));
                for id in &ids {
                    let name = match id {
                        Value::String(n) => n.clone(),
                        other => js_join_text(other),
                    };
                    let mode = wst.mode(&name, false);
                    modes.insert(name, json!(mode.as_str()));
                }
                input["modes"] = Value::Object(modes);
            }
            return finish(&input, label_path, audit_path, &base, cache_entry.map(|e| (real_home.clone(), e)));
        }
    }
    finish(&input, label_path, audit_path, &base, None)
}

/// Run the script over the data and carry out what it asks for.
pub fn finish(input: &Value, label_path: Option<PathBuf>, audit_path: Option<PathBuf>, base: &Path, cache: Option<(PathBuf, String)>) -> i32 {
    let Some(res) = rules("jevReportRun", input) else { return fail(defaults::text("jevrep.why_script")) };
    // a failed write says so the way the Node script does (its message, exit 1) and prints nothing else
    if let (Some(line), Some(p)) = (s(&res, "appendLabel"), label_path.as_ref())
        && let Err(e) = append_line(p, &line)
    {
        err(&(defaults::render("jevrep.msg_label_write_failed", &[("path", &p.display()), ("error", &e)]) + "\n"));
        return defaults::num("jevrep.fail_exit") as i32;
    }
    if let (Some(a), Some(p)) = (res.get("audit").filter(|a| !a.is_null()), audit_path.as_ref()) {
        let lines: Vec<String> =
            a.get("lines").and_then(Value::as_array).map(|l| l.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if let Err(e) = rewrite_audit(p, &lines) {
            err(&(defaults::render("jevrep.msg_prune_failed", &[("error", &e)]) + "\n"));
            return defaults::num("jevrep.fail_exit") as i32;
        }
    }
    if let Some(state) = s(&res, "budgetState") {
        let sp = base.join(defaults::text("jev.state_dir")).join(defaults::text("jev.budget_file"));
        if let Some(dir) = sp.parent() {
            crate::discard::harmless(std::fs::create_dir_all(dir)); // keep: the latch is best effort, as Node's
        }
        crate::discard::harmless(crate::atomic::write(&sp, state)); // keep: as above
    }
    if let Some((home, entry)) = cache {
        write_cache(&base_of(&home).join(defaults::text("jevrep.credits_cache_file")), &entry);
    }
    if let Some(t) = s(&res, "out").filter(|t| !t.is_empty()) {
        out(&t);
    }
    if let Some(t) = s(&res, "err").filter(|t| !t.is_empty()) {
        err(&t);
    }
    res.get("exit").and_then(Value::as_i64).unwrap_or(0) as i32
}

#[cfg(test)]
mod issue_466_tests {
    use super::*;

    fn iso(ms: u64) -> String {
        crate::jev::assist::iso_ms(ms)
    }

    fn run(argv: &[&str], assist: &str, now: u64) -> Value {
        let input = json!({
            "argv": argv, "now": now, "cfg": cfg(), "assist": [assist], "triage": [], "judge": [], "supervision": [], "rollups": [],
            "labels": [], "jevJson": Value::Null, "budget": {"mode": "unlimited", "usdPerDay": Value::Null, "usdPerWeek": Value::Null,
            "minCreditUsd": Value::Null}, "credit": "{}", "budgetState": "{}",
        });
        let out = rules("jevReportRun", &input).expect("report ran");
        serde_json::from_str(out["out"].as_str().unwrap_or_default()).expect("json report")
    }

    fn row(id: &str, ts: u64, mode: &str, backend: &str, reason: Option<&str>) -> String {
        json!({"ts": iso(ts), "id": id, "h": format!("{id}{ts}"), "project": "p", "base": false, "jev": Value::Null, "conf": Value::Null,
            "ms": 0, "backend": backend, "final": false, "changed": Value::Null, "cached": false, "mode": mode, "reason": reason})
        .to_string()
    }

    #[test]
    fn window_narrows_the_whole_report() {
        let now = now_ms();
        let day = defaults::num("jevrep.thr_day_ms");
        let assist = [row("a", now - 3 * day, "on", "baseline-only", None), row("a", now - 1000, "on", "baseline-only", None)].join("\n");
        let all = run(&["--json"], &assist, now);
        assert_eq!(all["window"]["rowsInWindow"], 2, "{}", all["window"]);
        let windows = cfg()["thresholds"]["windows"].clone();
        let win = windows.as_object().unwrap().iter().find(|(_, d)| d.as_u64() == Some(1)).map(|(k, _)| k.clone()).unwrap();
        let mut argv = vec!["--json"];
        argv.push("--window");
        argv.push(&win);
        let w = run(&argv, &assist, now);
        assert_eq!((w["window"]["rowsTotal"].as_u64(), w["window"]["rowsInWindow"].as_u64()), (Some(2), Some(1)), "{}", w["window"]);
    }

    #[test]
    fn switched_off_integrations_say_off_and_errors_are_counted_by_kind() {
        let now = now_ms();
        let off: Vec<String> = (0..60).map(|i| row("offOne", now - 1000 - i, "off", "baseline-only", None)).collect();
        let err: Vec<String> = (0..3).map(|i| row("errOne", now - 1000 - i, "on", "baseline-only", Some("no-key"))).collect();
        let r = run(&["--json"], &[off, err].concat().join("\n"), now);
        let by = |id: &str| r["integrations"].as_array().unwrap().iter().find(|x| x["id"] == id).cloned().unwrap();
        let expect_off = defaults::render("jevrep.t_verdict_off", &[("calls", &60)]);
        assert_eq!(by("offOne")["suggestion"].as_str(), Some(expect_off.as_str()));
        assert_eq!(by("errOne")["errorsByKind"]["no-key"], 3);
    }

    fn costed(id: &str, ts: u64, cost: Option<f64>) -> String {
        let mut v: Value = serde_json::from_str(&row(id, ts, "on", "jev", None)).unwrap();
        if let Some(c) = cost {
            v["costUsd"] = json!(c);
        }
        v.to_string()
    }

    #[test]
    fn cost_column_uses_real_cost_then_default_estimate() {
        let now = now_ms();
        let real = [costed("realOne", now - 10, Some(0.25)), costed("realOne", now - 20, Some(0.5))].join("\n");
        let est: Vec<String> = (0..4).map(|i| costed("estOne", now - 10 - i, None)).collect();
        let mut lines = vec![real];
        lines.extend(est);
        let r = run(&["--json"], &lines.join("\n"), now);
        let by = |id: &str| r["integrations"].as_array().unwrap().iter().find(|x| x["id"] == id).cloned().unwrap();
        assert!((by("realOne")["costEstimate"].as_f64().unwrap() - 0.75).abs() < 1e-9, "{}", by("realOne"));
        let per: f64 = defaults::text("jevrep.thr_cost_per_call_default").parse().unwrap();
        assert!((by("estOne")["costEstimate"].as_f64().unwrap() - 4.0 * per).abs() < 1e-9, "{}", by("estOne"));
        assert_eq!(r["costPerCallKnown"], true);
    }

    #[test]
    fn low_yield_note_prints_two_decimals() {
        let now = now_ms();
        // 1 changed decision of 200 distinct fresh calls = 0.5%, under the 1% threshold
        let mut rows: Vec<String> = (0..200)
            .map(|i| {
                let mut v: Value = serde_json::from_str(&row("lowOne", now - 10 - i, "on", "jev", None)).unwrap();
                v["h"] = json!(format!("h{i}"));
                if i == 0 {
                    v["changed"] = json!("added");
                }
                v.to_string()
            })
            .collect();
        rows.push(String::new());
        let r = run(&["--json"], &rows.join("\n"), now);
        let sug = r["integrations"].as_array().unwrap().iter().find(|x| x["id"] == "lowOne").unwrap()["lowYieldNote"].to_string();
        let want = defaults::render("jevrep.t_low_yield_note", &[("rate", &"0.50%"), ("pct", &1)]);
        assert!(sug.contains(&want), "{sug} vs {want}");
    }
}
