//! fresh-pretool under a burst of concurrent calls across one rate-limit interval (fake clock, counting metric, no process started).
use super::*;
use serde_json::{Value, json};

/// One burst of `calls` simultaneous fresh-pretool calls at `at` (ms, the script clock of every call) on the laid home:
/// each call's verdict and the stamp failures it counted on its own thread.
fn burst(l: &golden::Laid, calls: usize, at: f64) -> Vec<(String, u64)> {
    let gate = std::sync::Barrier::new(calls);
    std::thread::scope(|s| {
        let all: Vec<_> = (0..calls)
            .map(|_| {
                s.spawn(|| {
                    crate::script::host::set_clock(Some(at));
                    crate::metrics::reset_this_thread();
                    gate.wait();
                    let got = crate::script::run_forced("fresh-pretool", &l.payload, &l.opts, &l.event, &l.env).expect("a shipped script");
                    crate::script::host::set_clock(None);
                    let verdict = golden::verdict_json(&got, l)["v"].as_str().unwrap_or_default().to_string();
                    (verdict, crate::metrics::bumped_on_this_thread("fresh_pretool_stamp_failed", &[]))
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// How many evaluation reservations (one per measured interval) the home holds.
fn reservations(l: &golden::Laid) -> usize {
    let dir = std::path::Path::new(&l.home).join(".anti-hall/auto-handover");
    std::fs::read_dir(dir).map(|d| d.flatten().filter(|e| e.file_name().to_string_lossy().contains(".pretool-due-")).count()).unwrap_or(0)
}

fn case(extra_env: Value, payload: Value, files: Vec<(&str, String)>) -> Value {
    let files: serde_json::Map<String, Value> = files.into_iter().map(|(k, v)| (k.to_string(), Value::String(v))).collect();
    let mut env = json!({"HOME": "{HOME}"});
    for (k, v) in extra_env.as_object().cloned().unwrap_or_default() {
        env[k] = v;
    }
    let mut p = json!({"hook_event_name": "PreToolUse", "cwd": "{HOME}", "tool_name": "WebSearch", "tool_input": {"query": "x"}});
    for (k, v) in payload.as_object().cloned().unwrap_or_default() {
        p[k] = v;
    }
    json!({"env": env, "event": "PreToolUse", "opts": {"plugin_root": "{PLUGIN}"}, "files": files, "payload": p, "now_ms": golden::NOW0, "pin_clock": true})
}

fn ctx(used: u64) -> String {
    format!("{{\"pct\":{},\"usedTokens\":{used},\"maxTokens\":200000,\"ts\":{{MS:0}}}}", used as f64 / 2000.0)
}

/// Claude and Codex payloads (a Codex call carries a turn id and a rollout transcript), a lead in a child workspace and one in the main
/// checkout, a subagent, and a call with no session id.
fn fixtures() -> Vec<(&'static str, Value, Value)> {
    let child = json!({"DEVSWARM_SOURCE_BRANCH": "dev"});
    let claude = json!({"session_id": "s1"});
    let codex = json!({"session_id": "s1", "turn_id": "t1", "transcript_path": "{HOME}/.codex/sessions/rollout-s1.jsonl"});
    vec![
        ("claude lead child", child.clone(), claude.clone()),
        ("claude lead main", json!({}), claude),
        ("codex lead child", child.clone(), codex.clone()),
        ("codex lead main", json!({}), codex),
        ("claude agent", child.clone(), json!({"session_id": "s1", "agent_id": "a1"})),
        ("missing id", child, json!({})),
    ]
}

/// A burst of 32 concurrent calls at 0, 5001, 19999 and 20000 ms: exactly one reservation (one measurement) per interval, none for a
/// call with no id, and every call allows.
#[test]
fn a_burst_measures_once_per_interval() {
    for (name, env, payload) in fixtures() {
        let l = golden::lay(&case(env, payload, vec![(".anti-hall/auto-handover/s1.json", "{}".into()), (".anti-hall/context-pct/s1.json", ctx(100_000))]));
        let ids = name != "missing id";
        for (at, want) in [(0.0, 1), (5001.0, 1), (19_999.0, 1), (20_000.0, 2)] {
            let got = burst(&l, 32, golden::NOW0 + at);
            assert!(got.iter().all(|(v, _)| v == "allow"), "{name} at {at}: every call allows: {got:?}");
            assert_eq!(reservations(&l), if ids { want } else { 0 }, "{name} at {at}: one evaluation per interval");
            assert_eq!(got.iter().map(|(_, f)| f).sum::<u64>(), 0, "{name} at {at}: no stamp failed");
        }
    }
}

/// A stamp that cannot be written is counted once per measurement; its reservation still holds the other 31 calls off (and the next
/// calls until it is swept one interval later), so a broken stamp never turns a burst into 32 evaluations.
#[test]
fn failed_stamp_writes_are_counted_once() {
    for (name, env, payload) in fixtures().into_iter().filter(|f| f.0 != "missing id") {
        // the stamp (a subagent's state file) is a folder, so every write of it fails
        let blocked = if name.contains("agent") { ".anti-hall/auto-handover/a1.agent/x" } else { ".anti-hall/auto-handover/s1.pretool-at/x" };
        let l = golden::lay(&case(
            env,
            payload,
            vec![(".anti-hall/auto-handover/s1.json", "{}".into()), (".anti-hall/context-pct/s1.json", ctx(100_000)), (blocked, String::new())],
        ));
        let got = burst(&l, 32, golden::NOW0);
        assert!(got.iter().all(|(v, _)| v == "allow"), "{name}: {got:?}");
        assert_eq!(got.iter().map(|(_, f)| f).sum::<u64>(), 1, "{name}: one measurement, one counted failed stamp");
        let again = burst(&l, 32, golden::NOW0 + 5001.0);
        assert_eq!(again.iter().map(|(_, f)| f).sum::<u64>(), 0, "{name}: the held reservation lets nobody measure again");
        assert!(again.iter().all(|(v, _)| v == "allow"), "{name}");
    }
}

/// After the order has fired the hard stop is not rate-limited: every call of every burst is refused past the hard ceiling (a child),
/// Claude and Codex alike, and it reserves nothing.
#[test]
fn the_hard_block_holds_on_every_call_of_a_burst() {
    for (name, env, payload) in fixtures().into_iter().filter(|f| f.0.contains("lead child")) {
        let l = golden::lay(&case(
            env,
            payload,
            vec![
                (".anti-hall/auto-handover/s1.json", "{\"fired\":true,\"firedAt\":{MS:0},\"child\":true}".into()),
                (".anti-hall/context-pct/s1.json", ctx(190_000)),
            ],
        ));
        for at in [0.0, 5001.0, 19_999.0, 20_000.0] {
            let got = burst(&l, 32, golden::NOW0 + at);
            assert!(got.iter().all(|(v, _)| v == "exact"), "{name} at {at}: every eligible call is refused: {got:?}");
        }
        assert_eq!(reservations(&l), 0, "{name}: the hard stop reserves nothing");
    }
}
