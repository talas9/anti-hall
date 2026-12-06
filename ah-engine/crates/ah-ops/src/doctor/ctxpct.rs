//! The context-reading staleness check (#1299). The hooks prefer the harness's own context figure, which only the statusline
//! command receives and bridges to `<base>/context-pct/<session>.json`; with no statusLine running `ah-hook statusline` (it is
//! optional, and another tool's statusLine can replace it) no reading is ever written and every hook falls back to the transcript
//! estimate. A session counts as active when its auto-handover latch changed within `doctor.ctxpct_active_s`; its reading is fresh
//! when the file changed within `doctor.ctxpct_fresh_s` AND is not a hook-written record (`ctxbudget.pct_source_key` =
//! `ctxbudget.pct_source_hook`, #1310): that one is an estimate the hook writer keeps current from the transcript, so it says nothing about
//! the statusline. Read-only: nothing is created, changed or removed.
use super::Doc;
use crate::defaults;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Whether the JSON file at `path` is a reading the hook writer made (an estimate), judged by the configured source marker.
fn is_hook_record(path: &Path) -> bool {
    let key = defaults::text("ctxbudget.pct_source_key");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| v.get(key).and_then(serde_json::Value::as_str) == Some(defaults::text("ctxbudget.pct_source_hook")))
}

/// The tags of the files directly under `dir` that end in `.json` and changed within `window`; `skip_hook` leaves out hook-written records.
fn recent_tags(dir: &Path, window: Duration, now: SystemTime, skip_hook: bool) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = rd
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let tag = name.strip_suffix(defaults::text("migrate.json_ext"))?.to_string();
            let age = now.duration_since(e.metadata().ok()?.modified().ok()?).unwrap_or_default();
            (age <= window && !(skip_hook && is_hook_record(&e.path()))).then_some(tag)
        })
        .collect();
    out.sort();
    out
}

/// The session tags that are active but have no fresh reading under `base`.
pub fn stale_sessions(base: &Path, now: SystemTime) -> Vec<String> {
    let active_s = defaults::num("doctor.ctxpct_active_s") as u64;
    let fresh_s = defaults::num("doctor.ctxpct_fresh_s") as u64;
    if active_s == 0 || fresh_s == 0 {
        return Vec::new(); // a threshold of 0 turns the check off
    }
    let active = recent_tags(&base.join(defaults::text("ctxbudget.latch_dir")), Duration::from_secs(active_s), now, false);
    let fresh = recent_tags(&base.join(defaults::text("statusline.pct_dir")), Duration::from_secs(fresh_s), now, true);
    active.into_iter().filter(|t| !fresh.contains(t)).collect()
}

/// Warn when active sessions have no fresh reading; count the finding. Silent when there is nothing to report.
pub fn check(doc: &mut Doc, home: &str) {
    let base = Path::new(home).join(defaults::text("paths.base_dir"));
    let stale = stale_sessions(&base, SystemTime::now());
    if stale.is_empty() {
        return;
    }
    crate::metrics::bump_shared("doctor_ctxpct_stale", &[]);
    let max = defaults::num("doctor.ctxpct_list_max") as usize;
    let shown: Vec<&str> = stale.iter().take(max).map(String::as_str).collect();
    let more = stale.len().saturating_sub(shown.len());
    doc.warnl(defaults::render(
        "doctor_msg.ctxpct_stale",
        &[("n", &stale.len()), ("minutes", &(defaults::num("doctor.ctxpct_fresh_s") as u64 / 60)), ("sessions", &shown.join(", ")), ("more", &more)],
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).expect("mkdir");
        std::fs::write(dir.join(name), "{}").expect("write");
    }

    #[test]
    fn an_active_session_without_a_fresh_reading_is_stale() {
        let scratch = crate::testkit::TempDir::new("ctxpct-stale");
        let tmp = scratch.0.clone();
        put(&tmp.join(defaults::text("ctxbudget.latch_dir")), "aaa.json");
        put(&tmp.join(defaults::text("ctxbudget.latch_dir")), "bbb.json");
        put(&tmp.join(defaults::text("statusline.pct_dir")), "bbb.json");
        assert_eq!(stale_sessions(&tmp, SystemTime::now()), vec!["aaa".to_string()]);
    }

    #[test]
    fn a_hook_written_reading_does_not_count_as_fresh() {
        let scratch = crate::testkit::TempDir::new("ctxpct-hook");
        let tmp = scratch.0.clone();
        let (key, val) = (defaults::text("ctxbudget.pct_source_key"), defaults::text("ctxbudget.pct_source_hook"));
        for t in ["hook", "exact"] {
            put(&tmp.join(defaults::text("ctxbudget.latch_dir")), &format!("{t}.json"));
        }
        let pct = tmp.join(defaults::text("statusline.pct_dir"));
        std::fs::create_dir_all(&pct).expect("mkdir");
        std::fs::write(pct.join("hook.json"), serde_json::json!({ "pct": 40.0, key: val }).to_string()).expect("write");
        std::fs::write(pct.join("exact.json"), serde_json::json!({ "pct": 40.0 }).to_string()).expect("write");
        assert_eq!(stale_sessions(&tmp, SystemTime::now()), vec!["hook".to_string()]);
    }

    #[test]
    fn no_sessions_means_nothing_to_report() {
        let scratch = crate::testkit::TempDir::new("ctxpct-none");
        let tmp = scratch.0.clone();
        assert!(stale_sessions(&tmp, SystemTime::now()).is_empty());
    }
}
