//! The delivery funnel's series cap and restart behaviour, driven through the delivery ledger (the facade layer above the store).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml

use ah_engine::defaults;
use ah_engine::delivery;
use ah_engine::funnel::Ctx;
use ah_engine::telemetry::Telemetry;
use serde_json::json;

#[test]
fn past_the_series_cap_no_count_is_lost_and_the_overflow_bucket_is_reported_and_flagged() {
    let t = Telemetry::new();
    let (checks, models, projects) = (["cap-a", "cap-b"], ["opus", "sonnet", "haiku", "fable", "gpt", "codex"], 150usize);
    let funnel_cap = defaults::raw("telemetry.max_series_by_metric").get("delivery_funnel").and_then(defaults::V::as_integer).unwrap() as usize;
    assert!(projects * models.len() * checks.len() * 2 > funnel_cap, "the run exceeds the funnel's series cap");
    for i in 0..projects {
        for m in models {
            for c in checks {
                delivery::decided(&t, &format!("s-cap-{i}-{m}-{c}"), c, &Ctx { model: m.into(), project: format!("p{i}") });
                delivery::settle(&t, true);
            }
        }
    }
    let each = (projects * models.len()) as u64;
    let status = delivery::status(&t);
    let flat = t.funnel_json("", "");
    for c in checks {
        let row = flat["funnel"]["rows"].as_array().unwrap().iter().find(|r| r["check"] == c).unwrap();
        assert_eq!(
            (status["per_check"][c]["decided"].as_u64(), status["per_check"][c]["delivered"].as_u64()),
            (Some(each), Some(each)),
            "{c}: unsplit ledger"
        );
        assert_eq!((row["decided"].as_u64(), row["delivered"].as_u64()), (Some(each), Some(each)), "{c}: the funnel equals the per-check ledger: {row}");
        assert_eq!(row["channels"].as_object().map(|o| o.len()), Some(0), "no channel was used");
    }
    assert_eq!(flat["funnel"]["totals"]["decided"], 2 * each);
    assert_eq!(flat["funnel"]["totals"]["delivered"], 2 * each);
    assert!(flat["funnel"]["totals"].get(defaults::text("delivery.report_overflow_stage")).is_none(), "no count sits under an unlisted stage");
    // by model and project: the bucket is a row of its own, flagged, and the window says how much sits in it
    let split = t.funnel_json("model,project", "");
    let rows = split["funnel"]["rows"].as_array().unwrap();
    let over = defaults::text("telemetry.overflow_label");
    let flagged: Vec<_> = rows.iter().filter(|r| r["overflow"] == true).collect();
    assert!(!flagged.is_empty() && flagged.iter().all(|r| r["model"] == over || r["project"] == over), "{split}");
    assert!(rows.iter().filter(|r| r["overflow"] != true).all(|r| r["model"] != over && r["project"] != over));
    assert_eq!(rows.iter().map(|r| r["decided"].as_u64().unwrap()).sum::<u64>(), 2 * each, "the rows add up to the total");
    assert!(split["funnel"]["window"]["overflow"]["counts"].as_u64() > Some(0), "{split}");
    assert!(flat["funnel"]["window"]["overflow"]["note"].as_str().is_some_and(|n| n.contains("overflow bucket")));
}

#[test]
fn the_funnel_counters_survive_an_engine_restart_with_the_other_counters_and_a_window_reads_the_stored_snapshot() {
    use ah_engine::db::{Db, TempDir};
    use ah_engine::storage::SqliteStore;
    let dir = TempDir::new("funnel-restart");
    let who = Ctx { model: "opus".into(), project: "pa".into() };
    {
        let t = Telemetry::with_store(Box::new(SqliteStore::new(Db::open(&dir.0).unwrap())));
        delivery::decided(&t, "s-restart", "silent-agent-nudge", &who);
        delivery::settle(&t, true);
        delivery::observe(&t, "s-restart", defaults::text("delivery.react_event"), "SendMessage");
        assert!(t.snapshot_metrics(), "the snapshot is kept");
    }
    // a new process: same directory, empty memory, counters restored from the snapshot
    let t = Telemetry::with_store(Box::new(SqliteStore::new(Db::open(&dir.0).unwrap())));
    assert!(t.funnel_json("", "")["funnel"]["rows"].as_array().unwrap().is_empty(), "nothing before the restore");
    t.restore_metrics();
    let all = t.funnel_json("model,project", "");
    let row = &all["funnel"]["rows"][0];
    assert_eq!((row["check"].as_str(), row["model"].as_str(), row["project"].as_str()), (Some("silent-agent-nudge"), Some("opus"), Some("pa")));
    assert_eq!(
        (row["decided"].as_u64(), row["delivered"].as_u64(), row["acted_on"].as_u64(), row["ignored"].as_u64()),
        (Some(1), Some(1), Some(1), Some(0))
    );
    assert_eq!(row["acted_on_rate"], json!(1.0));
    // more activity after the restart adds to the restored figures; a window starting after the snapshot sees only the new ones
    delivery::decided(&t, "s-restart-2", "silent-agent-nudge", &who);
    delivery::settle(&t, true);
    assert_eq!(t.funnel_json("", "")["funnel"]["rows"][0]["decided"], 2, "lifetime: restored plus new");
    let win = t.funnel_json("", "1d");
    assert_eq!(win["funnel"]["rows"][0]["decided"], 1, "a 1-day window starts at the snapshot: only the new answer: {win}");
    assert_eq!(win["funnel"]["window"]["complete"], false, "the snapshot is newer than the window start, and the report says so");
    // a bad word is refused with the accepted ones named
    assert!(t.funnel_json("session", "")["error"].as_str().unwrap().contains("model"));
}
