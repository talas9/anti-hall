//! The failed-update record (`update_failure.*`, T-360): one JSON object in the engine state directory that says the last automatic
//! engine update failed, why, and when the next automatic try may run. The updater writes it on every failed automatic run (atomically,
//! under the update lock) and deletes it after a successful update; the session start reads it for its once-per-session notice.
//!
//! Every name and number comes from `[update_failure.*]` of the plugin's engine.toml, read without the built-in copy: a plugin that
//! lacks them predates the record, and then nothing is written or read (the old behaviour).

use crate::cfg::Settings;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// The record's settings.
#[derive(Clone)]
pub struct FailCfg {
    pub file: String,
    pub kind: String,
    pub base_s: u64,
    pub max_s: u64,
    pub schema: u64,
    /// The field that marks a hold record (`updater.record_hold_field`; empty: holds are not marked).
    pub hold_field: String,
}

fn shipped_text(s: &Settings, k: &str) -> Option<String> {
    s.shipped(k)
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn shipped_num(s: &Settings, k: &str) -> Option<u64> {
    s.shipped(k)
        .and_then(toml::Value::as_integer)
        .and_then(|n| u64::try_from(n).ok())
}

impl FailCfg {
    /// `None` when the plugin predates the record (any key missing).
    pub fn load(s: &Settings) -> Option<FailCfg> {
        Some(FailCfg {
            file: shipped_text(s, "update_failure.file")?,
            kind: shipped_text(s, "update_failure.kind")?,
            base_s: shipped_num(s, "update_failure.backoff_base_s")?.max(1),
            max_s: shipped_num(s, "update_failure.backoff_max_s")?.max(1),
            schema: shipped_num(s, "update_failure.schema")?,
            hold_field: s.text("updater.record_hold_field"),
        })
    }

    pub fn path(&self, state: &Path) -> PathBuf {
        state.join(&self.file)
    }

    /// Is this record a hold (the plugin pin), not a failure?
    pub fn is_hold(&self, rec: &Map<String, Value>) -> bool {
        !self.hold_field.is_empty()
            && rec.get(&self.hold_field).and_then(Value::as_bool) == Some(true)
    }

    /// The record, when it is one this schema and kind can read.
    pub fn read(&self, state: &Path) -> Option<Map<String, Value>> {
        let v: Value = serde_json::from_str(&fs::read_to_string(self.path(state)).ok()?).ok()?;
        let o = v.as_object()?;
        (o.get("schema").and_then(Value::as_u64) == Some(self.schema)
            && o.get("kind").and_then(Value::as_str) == Some(self.kind.as_str()))
        .then(|| o.clone())
    }

    /// The time (epoch seconds) before which an automatic run waits, when a record asks for one that is still ahead of `now`.
    pub fn wait_until(&self, state: &Path, now: u64) -> Option<u64> {
        let next = self.read(state)?.get("next_try_at")?.as_u64()?;
        (now < next).then_some(next)
    }

    /// The wait after the `count`-th failure in a row: base * 2^(count-1), at most max.
    pub fn backoff(&self, count: u64) -> u64 {
        let factor = u32::try_from(count.saturating_sub(1))
            .ok()
            .and_then(|shift| 1u64.checked_shl(shift))
            .unwrap_or(u64::MAX);
        self.base_s.saturating_mul(factor).min(self.max_s)
    }

    /// Write (or bump) the record. `wait` false: a hold, not a failure (the plugin pin): marked `"hold": true`, no backoff (the next
    /// automatic run may try at once) and the failure count is not raised.
    pub fn write(&self, state: &Path, now: u64, mut fields: Map<String, Value>, wait: bool) {
        let prev = self.read(state);
        let prev_count = prev
            .as_ref()
            .and_then(|p| p.get("count").and_then(Value::as_u64))
            .unwrap_or(0);
        let count = if wait {
            prev_count.saturating_add(1)
        } else {
            prev_count
        };
        if !wait && !self.hold_field.is_empty() {
            fields.insert(self.hold_field.clone(), json!(true));
        }
        let first = prev
            .as_ref()
            .and_then(|p| p.get("first_at").and_then(Value::as_u64))
            .unwrap_or(now);
        let next = if wait {
            now.saturating_add(self.backoff(count))
        } else {
            now
        };
        fields.insert("schema".into(), json!(self.schema));
        fields.insert("kind".into(), json!(self.kind));
        fields.insert("first_at".into(), json!(first));
        fields.insert("last_at".into(), json!(now));
        fields.insert("count".into(), json!(count));
        fields.insert("next_try_at".into(), json!(next));
        let p = self.path(state);
        let tmp = p.with_extension(format!("tmp.{}", std::process::id()));
        if fs::write(&tmp, Value::Object(fields).to_string() + "\n").is_ok()
            && fs::rename(&tmp, &p).is_err()
        {
            let _ = fs::remove_file(&tmp); // keep: our own temporary file of a write that did not land
        }
    }

    /// Rewrite the record as `rec`, as it is (no count, time or backoff change): a field added to a record another writer made.
    pub fn replace(&self, state: &Path, rec: &Map<String, Value>) {
        let p = self.path(state);
        let tmp = p.with_extension(format!("tmp.{}", std::process::id()));
        if fs::write(&tmp, Value::Object(rec.clone()).to_string() + "\n").is_ok()
            && fs::rename(&tmp, &p).is_err()
        {
            let _ = fs::remove_file(&tmp); // keep: our own temporary file of a write that did not land
        }
    }

    /// A successful update: the record goes.
    pub fn clear(&self, state: &Path) {
        let _ = fs::remove_file(self.path(state)); // keep: the record of a failure that a later update has resolved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> FailCfg {
        FailCfg {
            file: "f.json".into(),
            kind: "k".into(),
            base_s: 100,
            max_s: 1000,
            schema: 1,
            hold_field: "hold".into(),
        }
    }

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let c = cfg();
        assert_eq!(c.backoff(1), 100);
        assert_eq!(c.backoff(2), 200);
        assert_eq!(c.backoff(4), 800);
        assert_eq!(c.backoff(5), 1000);
        assert_eq!(c.backoff(u64::MAX), 1000);
    }

    #[test]
    fn a_record_counts_failures_and_keeps_its_first_time() {
        let d = std::env::temp_dir().join(format!("ahl-upfail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let c = cfg();
        c.write(&d, 1000, Map::new(), true);
        c.write(&d, 2000, Map::new(), true);
        let r = c.read(&d).unwrap();
        assert_eq!(r["count"], 2);
        assert_eq!(r["first_at"], 1000);
        assert_eq!(r["next_try_at"], 2200);
        assert_eq!(c.wait_until(&d, 2100), Some(2200));
        assert_eq!(c.wait_until(&d, 2200), None);
        c.write(&d, 3000, Map::new(), false);
        assert_eq!(c.wait_until(&d, 3000), None);
        let r = c.read(&d).unwrap();
        assert_eq!(r["count"], 2, "a hold does not count as a failure");
        assert_eq!(r["hold"], true);
        c.clear(&d);
        assert!(c.read(&d).is_none());
        let _ = fs::remove_dir_all(&d);
    }
}
