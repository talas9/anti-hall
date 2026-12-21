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

/// One call on THIS thread at `at`: its verdict and the synchronous role lookups it started (counted per thread).
fn one(l: &golden::Laid, at: f64) -> (String, u64) {
    let before = ah_harness::harness::detect::sync_lookups_on_this_thread();
    crate::script::host::set_clock(Some(at));
    let got = crate::script::run_forced("fresh-pretool", &l.payload, &l.opts, &l.event, &l.env).expect("a shipped script");
    crate::script::host::set_clock(None);
    (golden::verdict_json(&got, l)["v"].as_str().unwrap_or_default().to_string(), ah_harness::harness::detect::sync_lookups_on_this_thread() - before)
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

/// The workspace ceiling (a child's lower context point) these tests put between a child's hard stop and a main checkout's.
const WS: (&str, &str) = ("ANTIHALL_AUTO_HANDOVER_WORKSPACE_MAX_TOKENS", "100000");
/// A reading between the two hard stops: past a child's (105 000) and short of the main checkout's (147 000).
const BETWEEN: u64 = 120_000;

/// A Claude lead, a Codex lead (turn id and rollout) and the Orca environment that leaves the role unknown (no answer held, none could be:
/// no daemon dispatch here), the one case where nothing may wait for the lookup.
fn leads() -> Vec<(&'static str, Value, Value)> {
    let orca = json!({"ORCA_AGENT_SESSION_ID": "chat-1"});
    let claude = json!({"session_id": "s1"});
    let codex = json!({"session_id": "s1", "turn_id": "t1", "transcript_path": "{HOME}/.codex/sessions/rollout-s1.jsonl"});
    vec![("claude", orca.clone(), claude), ("codex", orca, codex)]
}

fn with_ws(env: Value) -> Value {
    let mut env = env;
    env[WS.0] = json!(WS.1);
    env
}

fn edit_call() -> Value {
    json!({"tool_name": "Edit", "tool_input": {"file_path": "/elsewhere/file.rs", "old_string": "a", "new_string": "b"}})
}

fn stale_role(l: &golden::Laid, role: &str) {
    let row = format!("{{cold:false, refresh:true, role:ah.cfg('harness.role_{role}'), identity:{{workspace_id:'ws'}}}}");
    super::tests::put_lib_override(&l.home, &format!("ah.harness.cached = function () {{ return {row}; }};"));
}

/// Each call arrives after the previous background refresh has itself aged past the lookup TTL.
/// TaskList passes the hard stop, so only the advisory can fire the order.
#[test]
fn stale_roles_still_evaluate_on_spaced_calls() {
    let gap = defaults::num("harness.lookup_cache_ttl_ms").max(defaults::num("ctxbudget.fresh_pretool_interval_ms")) + 1;
    for (role, used) in [("primary", 150_000), ("child", BETWEEN)] {
        let payload = json!({"session_id":"s1","tool_name":"TaskList","tool_input":{}});
        let files = vec![(".anti-hall/context-pct/s1.json", ctx(50_000))];
        let l = golden::lay(&case(with_ws(json!({})), payload, files));
        stale_role(&l, role);
        assert_eq!(one(&l, golden::NOW0), ("allow".into(), 0));
        assert_eq!(reservations(&l), 1, "stale {role} must evaluate below the threshold");
        let now = golden::NOW0 + gap as f64;
        let home = Path::new(&l.home).join(".anti-hall");
        std::fs::write(home.join("context-pct/s1.json"), ctx(used).replace("{MS:0}", &now.to_string())).unwrap();
        assert_eq!(one(&l, now), ("advisory".into(), 0), "stale {role}");
        let latch: Value = serde_json::from_slice(&std::fs::read(home.join("auto-handover/s1.json")).unwrap()).unwrap();
        assert_eq!(latch.get("child"), Some(&if role == "child" { json!(true) } else { Value::Null }), "{role}: {latch}");
    }
}

#[test]
fn failed_lookups_allow_an_advisory_even_when_the_next_refresh_is_due() {
    for refresh in [false, true] {
        let files = vec![(".anti-hall/context-pct/s1.json", ctx(150_000))];
        let l = golden::lay(&case(with_ws(json!({})), json!({"session_id":"s1","tool_name":"TaskList","tool_input":{}}), files));
        super::tests::put_lib_override(&l.home, &format!("ah.harness.cached = function () {{ return {{cold:true, failed:true, refresh:{refresh}}}; }};"));
        assert_eq!(one(&l, golden::NOW0), ("advisory".into(), 0), "refresh {refresh}");
        let latch: Value = serde_json::from_slice(&std::fs::read(Path::new(&l.home).join(".anti-hall/auto-handover/s1.json")).unwrap()).unwrap();
        assert_eq!(latch.get("child"), Some(&Value::Null));
    }
}

#[test]
fn the_same_workspace_ceiling_applies_alone_and_in_a_batch_without_a_role() {
    for (name, env, payload) in leads() {
        for count in [1, 32] {
            let files = vec![(".anti-hall/context-pct/s1.json", ctx(BETWEEN))];
            let l = golden::lay(&case(with_ws(env.clone()), merge(payload.clone(), edit_call()), files));
            let got = burst(&l, count, golden::NOW0);
            assert!(got.iter().all(|(v, _)| v == "exact"), "{name}, {count}: {got:?}");
            assert_eq!(reservations(&l), 0, "enforce before the advisory reservation");
        }
    }
}

#[test]
fn a_stale_lead_does_not_raise_the_hard_ceiling() {
    for latch in ["{}", r#"{"fired":true,"firedAt":{MS:0},"child":null}"#] {
        let files = vec![(".anti-hall/auto-handover/s1.json", latch.into()), (".anti-hall/context-pct/s1.json", ctx(BETWEEN))];
        let l = golden::lay(&case(with_ws(json!({})), merge(json!({"session_id":"s1"}), edit_call()), files));
        stale_role(&l, "primary");
        assert_eq!(one(&l, golden::NOW0), ("exact".into(), 0), "latch {latch}");
        assert_eq!(reservations(&l), 0);
    }
}

fn merge(mut payload: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        payload[k] = v;
    }
    payload
}

/// A fired order that recorded no role (a legacy latch, or one a Stop wrote), with the role not known on this call: the hard stop takes
/// the stricter, child ceiling, never the looser one. A recorded non-child keeps the main checkout's, a recorded child keeps its own
/// even when the held answer says non-child, and nothing the call does starts a role lookup (counted).
#[test]
fn an_unknown_role_takes_the_child_ceiling_and_never_looks_it_up() {
    for (name, env, payload) in leads() {
        for (latch, want) in [
            ("{\"fired\":true,\"firedAt\":{MS:0}}", "exact"),
            ("{\"fired\":true,\"firedAt\":{MS:0},\"child\":null}", "exact"),
            ("{\"fired\":true,\"firedAt\":{MS:0},\"child\":true}", "exact"),
            ("{\"fired\":true,\"firedAt\":{MS:0},\"child\":false}", "allow"),
        ] {
            let files = vec![(".anti-hall/auto-handover/s1.json", latch.to_string()), (".anti-hall/context-pct/s1.json", ctx(BETWEEN))];
            let l = golden::lay(&case(with_ws(env.clone()), merge(payload.clone(), edit_call()), files));
            let (got, asked) = one(&l, golden::NOW0);
            assert_eq!(got, want, "{name} {latch}");
            assert_eq!(asked, 0, "{name} {latch}: a hard stop asked the role lookup");
        }
    }
}

/// A role held as a child keeps the lower ceiling whatever the latch says, and one known as a non-child keeps a child's recorded ceiling.
#[test]
fn a_recorded_child_keeps_its_ceiling_when_the_held_role_says_otherwise() {
    for (name, _, payload) in leads() {
        for (env, latch, want) in [
            (json!({"DEVSWARM_SOURCE_BRANCH": "dev"}), "{\"fired\":true,\"firedAt\":{MS:0},\"child\":false}", "exact"),
            (json!({}), "{\"fired\":true,\"firedAt\":{MS:0},\"child\":true}", "exact"),
            (json!({}), "{\"fired\":true,\"firedAt\":{MS:0}}", "allow"),
        ] {
            let files = vec![(".anti-hall/auto-handover/s1.json", latch.to_string()), (".anti-hall/context-pct/s1.json", ctx(BETWEEN))];
            let l = golden::lay(&case(with_ws(env), merge(payload.clone(), edit_call()), files));
            assert_eq!(burst(&l, 1, golden::NOW0)[0].0, want, "{name} {latch}");
        }
    }
}

/// A session whose role no held row could ever answer (the Orca environment, no dispatch) and whose order has not fired: the first call
/// gives the order, and the 31 calls beside it are refused (a lost reservation never passes a ceiling crossed), whatever the surface.
#[test]
fn every_call_meets_a_ceiling_just_crossed() {
    for (name, env, payload) in leads() {
        let files = vec![(".anti-hall/auto-handover/s1.json", "{}".to_string()), (".anti-hall/context-pct/s1.json", ctx(150_000))];
        let l = golden::lay(&case(with_ws(env), merge(payload, edit_call()), files));
        let got = burst(&l, 32, golden::NOW0);
        assert!(got.iter().filter(|(v, _)| v == "exact").count() >= 31, "{name}: {got:?}");
        let latch = std::fs::read_to_string(std::path::Path::new(&l.home).join(".anti-hall/auto-handover/s1.json")).unwrap();
        assert!(latch.contains("\"fired\":true") && latch.contains("\"child\":null"), "{name}: {latch}");
        let again = burst(&l, 32, golden::NOW0 + 1.0);
        assert!(again.iter().all(|(v, _)| v == "exact"), "{name} once ordered, every call: {again:?}");
    }
}

/// An agent told once, whose transcript has since passed its point: every due call measures, so a call that lost the reservation is refused
/// as well (the order itself is given by the reserving call only).
#[test]
fn an_agent_past_its_point_refuses_every_due_call() {
    let usage = |n: u64| {
        format!(
            "{{\"type\":\"assistant\",\"message\":{{\"model\":\"claude-opus-4-5\",\"usage\":{{\"input_tokens\":{n},\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}}}\n"
        )
    };
    let state = "{\"at\":{MS:-60000},\"used\":10000,\"point\":100000,\"order\":true}".to_string();
    let l = golden::lay(&case(
        json!({"ANTIHALL_AUTO_HANDOVER_MAX_TOKENS": "100000"}),
        json!({"session_id": "s1", "agent_id": "a1", "agent_transcript_path": "{HOME}/agent.jsonl", "tool_name": "Edit", "tool_input": {"file_path": "/elsewhere/f.rs", "old_string": "a", "new_string": "b"}}),
        vec![(".anti-hall/auto-handover/a1.agent", state), ("agent.jsonl", usage(150_000)), (".anti-hall/auto-handover/s1.json", "{}".into())],
    ));
    for at in [0.0, 5001.0] {
        let got = burst(&l, 32, golden::NOW0 + at);
        assert!(got.iter().all(|(v, _)| v == "exact"), "at {at}: {got:?}");
    }
    assert_eq!(reservations(&l), 1, "the reservation still bounds the writes: one per interval");
}

/// No role lookup waits or starts on ANY fresh-pretool path with an unknown role (counting): a plain call, an unlatched evaluation with
/// a due interval, a refusal that renders its message and a fired order. Claude and Codex.
#[test]
fn no_fresh_pretool_path_runs_a_synchronous_lookup() {
    for (name, env, payload) in leads() {
        for (what, latch, used, call) in [
            ("allow", "{}", 50_000, edit_call()),
            ("evaluate", "{}", 105_000, json!({"tool_name": "WebSearch", "tool_input": {"query": "x"}})),
            ("refuse unlatched", "{}", 150_000, edit_call()),
            ("refuse fired", "{\"fired\":true,\"firedAt\":{MS:0}}", 150_000, edit_call()),
            (
                "refuse fired chat",
                "{\"fired\":true,\"firedAt\":{MS:0},\"child\":true}",
                150_000,
                json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf x"}}),
            ),
        ] {
            let files = vec![(".anti-hall/auto-handover/s1.json", latch.to_string()), (".anti-hall/context-pct/s1.json", ctx(used))];
            let l = golden::lay(&case(with_ws(env.clone()), merge(payload.clone(), call), files));
            for at in [0.0, 20_000.0] {
                let (got, asked) = one(&l, golden::NOW0 + at);
                assert!(!got.is_empty(), "{name} {what}");
                assert_eq!(asked, 0, "{name} {what} at {at}: the path ran a synchronous role lookup");
            }
        }
    }
}

/// The order a Stop fires records the role it fired under, like the other two sides, so a later cold hard stop keeps the ceiling it was
/// ordered under (also when the workspace threshold, not the percent, caused the fire).
#[test]
fn a_stop_written_order_records_its_role() {
    for (name, env, role) in [("child", json!({"DEVSWARM_SOURCE_BRANCH": "dev"}), "true"), ("main", json!({}), "false")] {
        let mut c = case(
            with_ws(env),
            json!({"hook_event_name": "Stop", "session_id": "s1", "stop_hook_active": false, "transcript_path": "{HOME}/t.jsonl"}),
            vec![(".anti-hall/auto-handover/s1.json", "{}".into()), (".anti-hall/context-pct/s1.json", ctx(150_000)), ("t.jsonl", "{}\n".into())],
        );
        c["event"] = json!("Stop");
        let l = golden::lay(&c);
        crate::script::host::set_clock(Some(golden::NOW0));
        let _ = crate::script::run_forced("auto-handover-pause-nag", &l.payload, &l.opts, &l.event, &l.env);
        crate::script::host::set_clock(None);
        let latch = std::fs::read_to_string(std::path::Path::new(&l.home).join(".anti-hall/auto-handover/s1.json")).unwrap();
        assert!(latch.contains("\"fired\":true") && latch.contains(&format!("\"child\":{role}")), "{name}: {latch}");
    }
}

/// A known child whose order has not fired yet, past its hard ceiling, with 32 concurrent prohibited calls: the call that reserves the
/// evaluation gives the order, and every call that lost the reservation is refused (it never passes a ceiling just crossed because it
/// was not the evaluator). At most one call (the evaluator, whose result is the order) is not a refusal.
#[test]
fn a_reservation_loser_does_not_pass_a_ceiling_just_crossed() {
    for (name, _, payload) in leads() {
        let files = vec![(".anti-hall/auto-handover/s1.json", "{}".to_string()), (".anti-hall/context-pct/s1.json", ctx(BETWEEN))];
        let l = golden::lay(&case(with_ws(json!({"DEVSWARM_SOURCE_BRANCH": "dev"})), merge(payload, edit_call()), files));
        let got = burst(&l, 32, golden::NOW0);
        let refused = got.iter().filter(|(v, _)| v == "exact").count();
        assert!(refused >= 31, "{name}: {got:?}");
        assert_eq!(reservations(&l), 1, "{name}: one evaluation");
    }
}
