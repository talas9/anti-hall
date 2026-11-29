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

fn ctx() -> Ctx {
    Ctx { model: "opus".into(), project: "pa".into() }
}

fn funnel_count(t: &Telemetry, check: &str, c: &Ctx, which: &str) -> u64 {
    t.with_metrics(|m| m.counter("delivery_funnel", &[("check", check), ("model", &c.model), ("project", &c.project), ("stage", defaults::text(which))]))
}

/// R-inline (plan v3 L04): the funnel counts a check under the name its dispatch entry gives it (`Entry::check`), which for the
/// command-guard hook is `command`, not `command-guard`. The `delivery.act` rows of the three main-thread guards must be keyed by
/// those names, or their blocks reach `decided` but never `acted_on` or `ignored`.
#[test]
fn the_act_rows_of_the_main_thread_guards_are_keyed_by_their_dispatch_check_and_a_block_reaches_decided_then_acted_on() {
    for (hook, tool, event) in
        [("command-guard", "Bash", "PreToolUse"), ("coordinator-work-guard", "Bash", "PreToolUse"), ("edit-guard", "Write", "PreToolUse")]
    {
        let payload = serde_json::json!({"hook_event_name": event, "tool_name": tool});
        let entry = ah_engine::dispatch::table::select("claude", event, &payload, Some(tool))
            .into_iter()
            .find(|e| e.id == hook)
            .unwrap_or_else(|| panic!("the claude {event} table has a {hook} entry for {tool}"));
        let check = entry.check.as_deref().unwrap_or_else(|| panic!("{hook} is answered by a built-in check"));
        assert!(defaults::raw("delivery.act").get(check).is_some(), "{hook}: delivery.act has a row for its check `{check}`");
        let t = Telemetry::new();
        let session = format!("s-{hook}");
        delivery::decided(&t, &session, check, &ctx());
        delivery::settle(&t, true);
        assert_eq!(funnel_count(&t, check, &ctx(), "delivery.stage_decided"), 1, "{hook}: a block is decided under `{check}`");
        delivery::observe_tool(&t, &session, "Agent");
        assert_eq!(funnel_count(&t, check, &ctx(), "delivery.stage_acted_on"), 1, "{hook}: a spawn after the block is acted on");
    }
}

/// R-pair (plan v3 L11): the funnel counts `task-pair-guard` under its dispatch check name, and a task change or an agent spawn after its
/// block is acted on (the owner it asks for, or the named respawn).
#[test]
fn funnel_row_counts_task_pair_guard() {
    let check = "task-pair-guard";
    for (event, tool) in [("PreToolUse", "Agent"), ("PostToolUse", "Agent"), ("Stop", "")] {
        let payload = serde_json::json!({"hook_event_name": event, "tool_name": tool});
        let found = ah_engine::dispatch::table::select("claude", event, &payload, if tool.is_empty() { None } else { Some(tool) })
            .into_iter()
            .any(|e| e.check.as_deref() == Some(check));
        assert!(found, "the claude {event} table has a {check} entry");
    }
    assert!(defaults::raw("delivery.act").get(check).is_some(), "delivery.act has a row for `{check}`");
    let t = Telemetry::new();
    delivery::decided(&t, "s-pair", check, &ctx());
    delivery::settle(&t, true);
    assert_eq!(funnel_count(&t, check, &ctx(), "delivery.stage_decided"), 1);
    delivery::observe_tool(&t, "s-pair", "TaskUpdate");
    assert_eq!(funnel_count(&t, check, &ctx(), "delivery.stage_acted_on"), 1, "a TaskUpdate after the block is acted on");
    delivery::decided(&t, "s-pair2", check, &ctx());
    delivery::settle(&t, true);
    for _ in 0..3 {
        delivery::observe(&t, "s-pair2", defaults::text("delivery.react_event"), "Read");
    }
    assert_eq!(funnel_count(&t, check, &ctx(), "delivery.stage_ignored"), 1, "three other tool calls end the window unmet");
}
