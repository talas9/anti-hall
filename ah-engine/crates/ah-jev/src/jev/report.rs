//! The reads behind the Jev report and its weekly scorecard (the port of `scripts/jev-report.js`'s data side): the retained log
//! generations, the daily rollups, the settings, and the plugin script `engine/logic/rules/jev-report.js` they are handed to
//! (`scriptrun::call_fn`, JSON in and out). The command itself (the plan, the credit request, the writes) moved up to
//! `ops/jevreport.rs` (#848); the scorecard stays here because the script host reads it from below.
use super::settings::{Env, JevSettings, Sources};
use crate::defaults;
use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Report helper `rules` (used by the engine's `jev report` verb).
pub fn rules(func: &str, input: &Value) -> Option<Value> {
    crate::scriptrun::call_fn(defaults::text("jevrep.rules_script"), func, input)
}

/// The report's thresholds, texts and table header, as the script reads them.
pub fn cfg() -> Value {
    let strip = |prefix: &str| -> serde_json::Map<String, Value> {
        defaults::with_prefix(prefix).into_iter().filter_map(|e| e.key.strip_prefix(prefix).map(|k| (k.to_string(), e.value.to_json()))).collect()
    };
    let mut texts = strip("jevrep.t_");
    texts.insert("table_header".into(), defaults::raw("jevrep.table_header").to_json());
    texts.insert("no_key_notice".into(), Value::String(defaults::text("setup.msg_no_key_notice").to_string()));
    json!({"thresholds": Value::Object(strip("jevrep.thr_")), "texts": Value::Object(texts)})
}

/// Report helper `now_ms` (used by the engine's `jev report` verb).
pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// `retainedLogFiles`: the numbered generations oldest first, then the live file when it exists.
pub fn retained(p: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(base)) = (p.parent(), p.file_name().map(|n| n.to_string_lossy().into_owned())) else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let prefix = format!("{base}.");
    let mut gens: Vec<u64> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(&prefix)?;
            (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then(|| rest.parse::<u64>().ok()).flatten()
        })
        .collect();
    gens.sort_unstable_by(|a, b| b.cmp(a));
    let mut out: Vec<PathBuf> = gens.into_iter().map(|g| PathBuf::from(format!("{}.{g}", p.display()))).collect();
    if p.exists() {
        out.push(p.to_path_buf());
    }
    out
}

/// The texts of `files` that could be read (an unreadable file is skipped).
pub fn texts(files: &[PathBuf]) -> Vec<String> {
    files.iter().filter_map(|f| std::fs::read(f).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).collect()
}

/// Report helper `read_one` (used by the engine's `jev report` verb).
pub fn read_one(p: &Path) -> Option<String> {
    std::fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The daily rollups' texts, by file name.
pub fn rollups(base: &Path) -> Vec<String> {
    let dir = base.join(defaults::text("jevrep.rollup_dir"));
    let Ok(re) = Regex::new(defaults::text("jevrep.rollup_name_re")) else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| re.is_match(n)).collect();
    names.sort();
    names.iter().filter_map(|n| read_one(&dir.join(n))).collect()
}

/// Report helper `base_of` (used by the engine's `jev report` verb).
pub fn base_of(home: &Path) -> PathBuf {
    home.join(defaults::text("paths.base_dir"))
}

/// Report helper `settings_for` (used by the engine's `jev report` verb).
pub fn settings_for(home: &Path) -> JevSettings {
    JevSettings::resolve(home, Sources::load(home, Env::process()))
}

/// The settings the weekly scorecard reads its modes from. Node's report calls `getMode(id, <jev.json of --home>)`, so the
/// settings chain (environment, `settings.json`, plugin options and the legacy `jev.json` tier of a schema id) is the real
/// home's, while the legacy file the caller hands in is the one under `--home`: it supplies the `enabled` fallback when no
/// tier of the real home answers, the `integrations` entry of an id with no schema entry, and the bare `triage` switch.
pub fn weekly_settings(real_home: &Path, given: Option<&Path>) -> JevSettings {
    let real = Sources::load(real_home, Env::process());
    let Some(other) = given.filter(|g| *g != real_home) else { return JevSettings::resolve(real_home, real) };
    let file = Sources::load(other, Env::process()).legacy;
    // enabled: the real chain, with the --home file's `enabled === true` as the last fallback
    let mut for_enabled = real.clone();
    if let Some(o) = for_enabled.legacy.as_object_mut()
        && !o.contains_key("enabled")
    {
        o.insert("enabled".into(), Value::Bool(file.get("enabled") == Some(&Value::Bool(true))));
    }
    let enabled = JevSettings::resolve(real_home, for_enabled).enabled;
    // the integrations map: a schema id answers from the real home's file, any other id from the --home file
    let schema = super::settings::known_integrations();
    let pick = |src: &Value, want_schema: bool| -> serde_json::Map<String, Value> {
        src.get("integrations")
            .and_then(Value::as_object)
            .map(|m| m.iter().filter(|(k, _)| schema.contains(&k.as_str()) == want_schema).map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    };
    let mut integrations = pick(&file, false);
    integrations.extend(pick(&real.legacy, true));
    let mut legacy = match &file {
        Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    legacy.insert("integrations".into(), Value::Object(integrations));
    let mut st = JevSettings::resolve(real_home, Sources { legacy: Value::Object(legacy), ..real });
    st.enabled = enabled;
    st
}


/// `String(v)` of a JSON value inside an array's `join`: null is empty, a nested array joins with commas.
pub fn js_join_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map_or_else(String::new, crate::checks::jsport::num::to_js_string),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(js_join_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => defaults::text("jevrep.object_text").to_string(),
    }
}

/// What the report is made of, read into `input` (the logs with every retained generation, the rollups, the labels, `jev.json`,
/// the budget settings and state). No credit balance and no modes yet.
pub fn read_data(input: &mut Value, base: &Path, home_dir: &Path) {
    let path = |key: &str| base.join(defaults::text(key));
    let logs = |key: &str| texts(&retained(&path(key)));
    input["assist"] = json!(texts(&retained(&base.join(defaults::text("jev.log_file")))));
    input["triage"] = json!(logs("jevrep.triage_log"));
    input["judge"] = json!(logs("jevrep.judge_log"));
    input["supervision"] = json!(logs("jevrep.supervision_log"));
    input["rollups"] = json!(rollups(base));
    input["labels"] = json!(read_one(&path("jevrep.labels_log")).into_iter().collect::<Vec<_>>());
    input["jevJson"] = json!(read_one(&base.join(defaults::text("jev.legacy_file"))));
    let st = settings_for(home_dir);
    input["budget"] = json!({
        "mode": if st.budget_watch { defaults::text("jevrep.budget_watch") } else { defaults::text("jevrep.budget_unlimited") },
        "usdPerDay": st.budget_usd_per_day, "usdPerWeek": st.budget_usd_per_week, "minCreditUsd": st.budget_min_credit_usd,
    });
    input["modes"] = Value::Null;
    input["credit"] = json!(defaults::text("jevrep.credit_skipped"));
    input["budgetState"] = json!(read_one(&base.join(defaults::text("jev.state_dir")).join(defaults::text("jev.budget_file"))));
}

/// The weekly scorecard of `home` (the 7-day verdict of every integration with its current mode), as the `--weekly --json` report
/// builds it, or `None` when it could not be built (the rules script is off or failed, or its output is not a scorecard). Read-only.
/// The rules script runs on a thread of its own: the calling check's thread already holds the per-thread script pool.
pub fn weekly_scorecard(home: &Path) -> Option<Value> {
    let argv: Vec<&str> = defaults::list("jevrep.weekly_argv");
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let base = base_of(home);
            let mut input = json!({"argv": argv, "now": now_ms(), "cfg": cfg()});
            read_data(&mut input, &base, home);
            let first = rules("jevReportRun", &input)?;
            let mut modes = serde_json::Map::new();
            let st = weekly_settings(home, None);
            for id in first.get("needModes").and_then(Value::as_array)? {
                let name = match id {
                    Value::String(n) => n.clone(),
                    other => js_join_text(other),
                };
                modes.insert(name.clone(), json!(st.mode(&name, false).as_str()));
            }
            input["modes"] = Value::Object(modes);
            let res = rules("jevReportRun", &input)?;
            serde_json::from_str::<Value>(res.get("out")?.as_str()?).ok().filter(|v| v.get("integrations").is_some_and(Value::is_array))
        })
        .join()
        .ok()
        .flatten()
    })
}
