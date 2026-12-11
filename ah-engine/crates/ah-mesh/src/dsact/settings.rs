//! The settings the DevSwarm actions obey, resolved the way Node's `hooks/lib/settings.js` does for these keys: the
//! environment variable, then `~/.anti-hall/settings.json` (`devswarm["autoArchive.mode"]`, else the nested
//! `devswarm.autoArchive.mode`), then the plugin option the host stored, then the default. Numbers below `min` are
//! raised, above `max` lowered; an enum or a boolean that is not one of its words falls through to the next tier.
//! Which keys exist, their bounds and their defaults are all in `devswarm_act.toml`.
use crate::checks::git::util::Settings;
use crate::checks::guardkit::settings::{read_object, stored_options};
use crate::defaults::{self, V};
use serde_json::Value;

/// The resolved settings of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct ActSettings {
    /// The mode.
    pub mode: String,
    /// The idle min.
    pub idle_min: i64,
    /// The max per sweep.
    pub max_per_sweep: i64,
    /// The ignore pings.
    pub ignore_pings: bool,
    /// Close on done: the idle-time part of the idle gate is dropped for a done, merged, clean workspace (GH #1129).
    pub on_done: bool,
    /// The nudge max attempts.
    pub nudge_max_attempts: i64,
    /// The nudge cooldown sec.
    pub nudge_cooldown_sec: i64,
    /// The create timeout ms.
    pub create_timeout_ms: i64,
    /// The viewed grace ms.
    pub viewed_grace_ms: i64,
    /// A state change archives the finished workspace right away (feature 3).
    pub event_trigger: bool,
    /// Quiet time after the last edge before the event path looks at a workspace.
    pub event_debounce_ms: i64,
    /// The done-but-open nag is on (feature 2).
    pub nag: bool,
    /// Gap between two digests about one workspace.
    pub nag_every_ms: i64,
    /// Most nag messages in a rolling hour.
    pub nag_hourly_cap: i64,
}

fn lookup(o: &serde_json::Map<String, Value>, section: &str, key: &str) -> Option<Value> {
    let s = o.get(section)?.as_object()?;
    if let Some(v) = s.get(key) {
        return Some(v.clone());
    }
    let mut cur = s.get(key.split('.').next()?)?;
    for part in key.split('.').skip(1) {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur.clone())
}

fn text_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn coerce(entry: &V, raw: &str) -> Option<Value> {
    let ty = entry.str_field("type");
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if ty == defaults::text("devswarm_act.type_enum") {
        let w = t.to_lowercase();
        let known = entry.get("values").map(V::strings).unwrap_or_default().contains(&w.as_str());
        return known.then_some(Value::String(w));
    }
    if ty == defaults::text("devswarm_act.type_string") {
        return Some(Value::String(t.to_string()));
    }
    if ty == defaults::text("devswarm_act.type_bool") {
        return crate::checks::guardkit::settings::token(t).map(Value::Bool);
    }
    let n: f64 = t.parse().ok().filter(|f: &f64| f.is_finite())?;
    // `exclusiveMin`: a value at or below it is not a valid reading of the setting, so the next tier answers (Node's `coerceValue`)
    if entry.get("exclusive_min").and_then(V::as_integer).is_some_and(|m| n <= m as f64) {
        return None;
    }
    let min = entry.get("min").and_then(V::as_integer).map(|m| m as f64);
    let max = entry.get("max").and_then(V::as_integer).map(|m| m as f64);
    let n = min.map_or(n, |m| n.max(m));
    let n = max.map_or(n, |m| n.min(m));
    // `exact`: the value is used as the number it is (Node does not round these); every other number is a whole one
    Some(if entry.get("exact").and_then(V::as_bool) == Some(true) { serde_json::json!(n) } else { serde_json::json!(n.floor() as i64) })
}

pub(crate) fn resolve(st: &Settings, entry: &V) -> Value {
    let env = entry.str_field("env");
    if !env.is_empty()
        && let Some(v) = st.env.get(env).and_then(|r| coerce(entry, r))
    {
        return v;
    }
    if let Some(v) = read_object(st, defaults::text("guardkit.settings_file"))
        .and_then(|o| lookup(&o, entry.str_field("section"), entry.str_field("key")))
        .and_then(|v| text_of(&v))
        .and_then(|t| coerce(entry, &t))
    {
        return v;
    }
    let option = entry.str_field("option");
    if !option.is_empty() {
        let env_key = format!("{}{}", defaults::text("guardkit.plugin_option_prefix"), option.to_ascii_uppercase());
        if let Some(v) = st.env.get(&env_key).and_then(|r| coerce(entry, r)) {
            return v;
        }
        if let Some(v) = stored_options(st).and_then(|o| o.get(option).cloned()).and_then(|v| text_of(&v)).and_then(|t| coerce(entry, &t)) {
            return v;
        }
    }
    match entry.get("default") {
        Some(V::Int(n)) => serde_json::json!(n),
        Some(V::Bool(b)) => Value::Bool(*b),
        Some(V::Str(s)) => Value::String((*s).to_string()),
        _ => Value::Null,
    }
}

impl ActSettings {
    /// Resolve every setting for the request environment `st`.
    pub fn read(st: &Settings) -> ActSettings {
        let int = |v: Value| v.as_i64().unwrap_or(0);
        ActSettings {
            mode: resolve(st, defaults::raw("devswarm_act.set_mode")).as_str().unwrap_or_default().to_string(),
            idle_min: int(resolve(st, defaults::raw("devswarm_act.set_idle_min"))),
            max_per_sweep: int(resolve(st, defaults::raw("devswarm_act.set_max_per_sweep"))),
            ignore_pings: resolve(st, defaults::raw("devswarm_act.set_ignore_pings")).as_bool().unwrap_or(true),
            on_done: resolve(st, defaults::raw("devswarm_act.set_on_done")).as_bool().unwrap_or(true),
            nudge_max_attempts: int(resolve(st, defaults::raw("devswarm_act.set_nudge_max_attempts"))),
            nudge_cooldown_sec: int(resolve(st, defaults::raw("devswarm_act.set_nudge_cooldown_sec"))),
            create_timeout_ms: int(resolve(st, defaults::raw("devswarm_act.set_create_timeout_ms"))),
            viewed_grace_ms: defaults::num("devswarm_act.viewed_grace_ms") as i64,
            event_trigger: resolve(st, defaults::raw("devswarm_act.set_event_trigger")).as_bool().unwrap_or(true),
            event_debounce_ms: int(resolve(st, defaults::raw("devswarm_act.set_event_debounce_ms"))),
            nag: resolve(st, defaults::raw("devswarm_act.set_nag")).as_bool().unwrap_or(true),
            nag_every_ms: int(resolve(st, defaults::raw("devswarm_act.set_nag_every_ms"))),
            nag_hourly_cap: int(resolve(st, defaults::raw("devswarm_act.set_nag_hourly_cap"))),
        }
    }

    /// The settings as the decision script receives them.
    pub fn json(&self) -> Value {
        serde_json::json!({
            "mode": self.mode, "idleMin": self.idle_min, "maxPerSweep": self.max_per_sweep, "ignorePings": self.ignore_pings, "onDone": self.on_done, "stuckOrderAfter": defaults::num("devswarm_act.nag_stuck_order_after") as i64,
            "nudgeMaxAttempts": self.nudge_max_attempts, "nudgeCooldownSec": self.nudge_cooldown_sec, "viewedGraceMs": self.viewed_grace_ms,
            "nagEveryMs": self.nag_every_ms, "nagHourlyCap": self.nag_hourly_cap, "doneRequires": defaults::list("devswarm_act.nag_done_requires"),
        })
    }
}
