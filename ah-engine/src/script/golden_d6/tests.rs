//! Golden parity of the D88 batch-6 checks: every case of `tests/golden/<check>.jsonl` (frozen from the compiled port before it was
//! removed) through the plugin script, byte for byte, with the files the script wrote compared too.
use super::*;

/// Every case of a golden corpus through the script; mismatches are listed (up to `limit`) before the test fails.
fn golden_report(check: &str, limit: usize) {
    golden::regen_defers_local(check);
    let cases = golden::load(check);
    assert!(cases.len() >= 20, "{check}: a golden corpus of real size");
    let limit = if std::env::var("AH_GOLDEN_ALL").is_ok() { usize::MAX } else { limit };
    let (mut bad, mut shown) = (0, 0);
    for c in &cases {
        let l = golden::lay(c);
        // a case with time tokens runs at the clock its tokens were filled at, as golden::run_case does
        if l.pinned {
            host::set_clock(Some(l.now));
        }
        let got = run_forced(check, &l.payload, &l.opts, &l.event, &l.env);
        host::set_clock(None);
        let got = got.unwrap_or_else(|| panic!("{check}: no shipped script"));
        let got = golden::verdict_json(&got, &l);
        // `expect_now` (beside an `accept` reason): an answer that differs from the recorded one on purpose
        let mut ok = got == *c.get("expect_now").unwrap_or(&c["expect"]);
        if ok && c.get("watch").is_some() {
            ok = golden::watched_all_pub(c, &l) == c["writes"];
        }
        if !ok {
            bad += 1;
            if shown < limit {
                shown += 1;
                let mut p = c["payload"].to_string();
                p.truncate(300);
                let wrote =
                    if c.get("watch").is_some() { format!("\n  wrote ={}\n  files ={}", golden::watched_all_pub(c, &l), c["writes"]) } else { String::new() };
                eprintln!(
                    "MISMATCH {check} n={} {}\n  payload={p}\n  expect={}\n  got   ={}\n  errors={:?}{wrote}",
                    c["n"],
                    c["tag"],
                    c["expect"].to_string().chars().take(700).collect::<String>(),
                    got.to_string().chars().take(700).collect::<String>(),
                    crate::discard::captured()
                );
            }
        }
        crate::discard::harmless(std::fs::remove_dir_all(&l.home)); // keep: cleanup of a scratch directory
        crate::discard::harmless(std::fs::remove_dir_all(&l.real)); // keep: the canonical directory behind a symlinked home
    }
    eprintln!("GOLDEN {check}: {} cases, {bad} mismatches", cases.len());
    assert_eq!(bad, 0, "{check}: {bad} of {} cases differ from the compiled port", cases.len());
}

#[test]
fn dispatch_tier_script_matches_the_compiled_port() {
    golden_report("dispatch-tier", 12);
}

#[test]
fn model_routing_script_matches_the_compiled_port() {
    golden_report("model-routing", 12);
}

#[test]
fn speculation_judge_script_matches_the_compiled_port() {
    // the corpus is the daemon's answers (a defer to the dispatcher): no test may have the process allowed to block meanwhile
    let _g = crate::jev::cascade::MODEL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!crate::judge::blocking_calls_allowed(), "a test left the process allowed to wait for a model");
    golden_report("speculation-judge", 12);
}

#[test]
fn speculation_guard_script_matches_the_compiled_port() {
    defaults::set_overlay(&[("speculation_guard.mode", serde_json::json!("block")), ("speculation_guard.mode_jev", serde_json::json!("block"))]);
    golden_report("speculation-guard", 12);
    defaults::set_overlay(&[]);
}

#[test]
fn silent_agent_nudge_script_matches_the_compiled_port() {
    golden_report("silent-agent-nudge", 12);
}

#[test]
fn task_guard_script_matches_the_compiled_port() {
    // The compiled port held Stop and used one idle message, even with workers present. Pin both defaults
    // on a private copy. task_checks_e2e exercises the worker-aware text in both note and hold mode.
    let root = super::tests::plugin_root_block("golden");
    let path = root.join("engine/defaults/task_guards.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    let worker = defaults::text("task_guard.idle_what_agents");
    assert!(config.contains(worker));
    std::fs::write(path, config.replace(worker, defaults::text("task_guard.idle_what"))).unwrap();
    defaults::with_root(&root, None, || golden_report("task-guard", 12)).unwrap();
}

#[test]
fn tasklist_guard_script_matches_the_compiled_port() {
    golden_report("tasklist-guard", 12);
}
