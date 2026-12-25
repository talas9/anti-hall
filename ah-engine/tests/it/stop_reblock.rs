//! #715/#709: stale runtime snapshots and unchanged Stop blocks must not trap a session.
use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};
use std::path::PathBuf;

struct World {
    home: PathBuf,
}
impl World {
    fn new(tag: &str) -> Self {
        let home = ah_engine::tmpsweep::scratch("ah-reblock-", tag); // removed when the test process exits
        std::fs::create_dir_all(home.join(".anti-hall/agent-tracker")).unwrap();
        std::fs::write(
            home.join(".anti-hall/settings.json"),
            json!({"script":{"owner_lib_files":["99-live-fixture.js", "99-runtime-fixture.js"]}}).to_string(),
        )
        .unwrap();
        Self { home }
    }
    fn write(&self, rel: &str, v: Value) {
        let p = self.home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v.to_string()).unwrap();
    }
    fn runtime(&self, agent: Value) {
        self.write(".anti-hall/agent-tracker/state.json", json!({"agents":{"child":agent}}));
        self.write(
            ".anti-hall/agent-tracker/runtime-escalations.json",
            json!({"rows":[{"session":"parent","child":"child","name":"worker","dur_ms":31620000,"block":true}]}),
        );
    }
    fn stop(&self) -> String {
        self.stop_env(&[])
    }
    fn stop_env(&self, extra: &[(&str, &str)]) -> String {
        let mut pairs = vec![("HOME".to_string(), self.home.to_string_lossy().into_owned())];
        pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let env = RequestEnv::from_pairs(pairs);
        let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":self.home});
        format!("{:?}", ah_engine::script::run_forced("silent-agent-nudge", &p, &json!({}), "Stop", &env))
    }
}
#[test]
fn done_runtime_agent_does_not_block_and_repairs_overlay_idempotently() {
    let w = World::new("done");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":false,"finished":true}));
    assert!(!w.stop().contains("decision\\\":\\\"block"));
    let p = w.home.join(".anti-hall/agent-tracker/runtime-escalations.json");
    let once = std::fs::read_to_string(&p).unwrap();
    let overlay = w.home.join(".anti-hall/ah-engine/runtime-stop-overlay-parent.json");
    let audit = std::fs::read_to_string(&overlay).expect("logic-owned overlay");
    assert!(audit.contains("retired"));
    w.stop();
    assert_eq!(std::fs::read_to_string(p).unwrap(), once, "publisher file is read-only");
    assert_eq!(std::fs::read_to_string(overlay).unwrap(), audit);
}
#[test]
fn nudge_stop_runtime_agent_does_not_block() {
    let w = World::new("nudge");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
    w.answer("stop", 0, 1000);
    assert!(!w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn genuinely_running_runtime_agent_still_blocks() {
    let w = World::new("running");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
    assert!(w.stop().contains("block"));
}

#[test]
fn runtime_reblock_breaker_bounds_repeats_and_changed_subject_blocks_again() {
    let w = World::new("repeats");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
    for _ in 0..3 {
        assert!(w.stop().contains("decision\\\":\\\"block"));
    }
    let pass = w.stop();
    assert!(!pass.contains("decision\\\":\\\"block"), "{pass}");
    assert!(pass.contains("Unchanged Stop block released"), "{pass}");
    let mut metrics = ah_engine::metrics::Metrics::default();
    ah_engine::metrics::drain_pending(&mut metrics);
    assert!(metrics.counter("waste_events_total", &[("category", "reblock_loop"), ("source", "silent-agent-nudge")]) >= 1);
    w.write(
        ".anti-hall/agent-tracker/runtime-escalations.json",
        json!({"rows":[{"session":"parent","child":"another","name":"another","dur_ms":31620000,"block":true}]}),
    );
    assert!(w.stop().contains("decision\\\":\\\"block"));
}

impl World {
    // Owner overrides exercise the shared policy without each guard's unrelated one-shot budget hiding a repeat.
    fn policy(&self, guard: &str, reason: &str, state: Value, envs: &[(&str, &str)]) -> (String, String) {
        use std::io::Write;
        use std::process::Stdio;
        let dir = self.home.join(".anti-hall/logic");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("silent-agent-nudge.js"), "function decide(p) { return stopReblock.finish(p.guard, p, {exact:{code:0,out:JSON.stringify({decision:'block',reason:p.reason})+'\\n',err:''}}, p.state); }").unwrap();
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", "silent-agent-nudge"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root_block())
            .env("AH_ENGINE_SCRIPT_TIME_MS", "500")
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", self.home.join(".anti-hall/ah-engine"))
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(json!({"hook_event_name":"Stop","session_id":"policy","guard":guard,"reason":reason,"state":state}).to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        (String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
    }
}
#[test]
fn each_coordination_guard_is_bounded_state_sensitive_and_announces_once() {
    for guard in ["silent-agent-nudge", "devswarm-child-gate", "task-guard", "auto-handover-pause-nag"] {
        let w = World::new(guard);
        for min in [10, 11, 12] {
            assert!(w.policy(guard, &format!("worker running {min} min"), json!({"pending":["a"]}), &[]).0.contains("block"));
        }
        let pass = w.policy(guard, "worker running 13 min", json!({"pending":["a"]}), &[]);
        assert!(!pass.0.contains("block"), "{guard}: {pass:?}");
        assert!(pass.1.contains("Unchanged Stop block released"));
        assert!(w.policy(guard, "worker running 14 min", json!({"pending":["a"]}), &[]).1.is_empty());
        assert!(w.policy(guard, "worker running 14 min", json!({"pending":["b"]}), &[]).0.contains("block"), "changed state gets its first block");
        assert!(w.policy(guard, "different problem", json!({"pending":["b"]}), &[]).0.contains("block"), "changed reason gets its first block");
    }
}
#[test]
fn breaker_setting_and_repeat_limit_are_respected_and_safety_guards_never_release() {
    let w = World::new("switch");
    for _ in 0..5 {
        assert!(w.policy("silent-agent-nudge", "same", json!(0), &[("ANTIHALL_STOP_REBLOCK", "0")]).0.contains("block"));
    }
    let w = World::new("zero");
    assert!(w.policy("silent-agent-nudge", "same", json!(0), &[("ANTIHALL_STOP_REBLOCK_MAX", "0")]).0.contains("block"));
    assert!(!w.policy("silent-agent-nudge", "same", json!(0), &[("ANTIHALL_STOP_REBLOCK_MAX", "0")]).0.contains("block"));
    for guard in ["git-guard", "edit-guard", "claim-evidence-guard", "command-guard", "unknown-destructive-check"] {
        let w = World::new(guard);
        for _ in 0..5 {
            assert!(w.policy(guard, "same", json!(0), &[]).0.contains("block"), "{guard}");
        }
    }
}
#[test]
fn old_stop_answer_does_not_hide_a_new_running_incarnation() {
    let w = World::new("restart");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true,"first_seen":2}));
    std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), "{\"ts\":1,\"child\":\"child\",\"answer\":\"stop\"}\n").unwrap();
    assert!(w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn finished_heartbeat_candidate_does_not_block_without_runtime_snapshot() {
    let w = World::new("heartbeat");
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{"child":{"id":"child","kind":"teammate","parent":"parent","running":false}}}));
    w.write(".anti-hall/agents/child.json", json!({"id":"child","session":"parent","status":"running","ts":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 1800000}));
    assert!(!w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn normal_heartbeat_reblocks_with_fresh_ack_timestamp_are_bounded() {
    let w = World::new("normal-repeat");
    w.write(".anti-hall/agents/child.json", json!({"id":"child","session":"parent","status":"running","ts":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 1800000}));
    for _ in 0..3 {
        assert!(w.stop().contains("decision\\\":\\\"block"));
        // Simulate another Stop before the after_reply state was delivered; do not change agent evidence.
        w.write(".anti-hall/silent-agent-nudge-state.json", json!({"nudged":{},"ever":{}}));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let out = w.stop();
    assert!(!out.contains("decision\\\":\\\"block"), "{out}");
}
#[test]
fn retired_snapshot_remains_retired_when_completion_evidence_disappears() {
    let w = World::new("retired");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","finished":true}));
    assert!(!w.stop().contains("decision\\\":\\\"block"));
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{}}));
    assert!(!w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn refreshed_live_tracker_evidence_overrides_stale_persisted_completion() {
    let w = World::new("live-wins");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","finished":true}));
    let lib = w.home.join(".anti-hall/logic/lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("99-live-fixture.js"), "ah.transcript.trackedAgents = function () { return [{id:'child',state:'running',known:true}]; };").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(ah_engine::defaults::num("script.fingerprint_ttl_ms") + 50));
    assert!(w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn runtime_reconciliation_can_be_disabled() {
    let w = World::new("reconcile-off");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","finished":true}));
    assert!(w.stop_env(&[("ANTIHALL_RUNTIME_STOP_RECONCILE", "0")]).contains("decision\\\":\\\"block"));
}

impl World {
    fn check(&self, check: &str, p: Value, extra: &[(&str, &str)]) -> String {
        let mut pairs = vec![("HOME".to_string(), self.home.to_string_lossy().into_owned())];
        pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let env = RequestEnv::from_pairs(pairs);
        format!("{:?}", ah_engine::script::run_forced(check, &p, &json!({}), "Stop", &env))
    }
    /// [`World::check`] through `ah-engine check` under the hold-mode plugin copy (the in-process runner reads the shipped defaults).
    fn check_held(&self, check: &str, p: &Value, extra: &[(&str, &str)]) -> String {
        use std::io::Write;
        use std::process::Stdio;
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", check])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root_block())
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", self.home.join(".anti-hall/ah-engine"))
            .envs(extra.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        child.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        let o = child.wait_with_output().unwrap();
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
    }
}
#[test]
fn actual_child_workspace_check_bounds_unchanged_bookkeeping_retries_on_both_hosts() {
    for host in ["claude", "codex"] {
        let w = World::new(&format!("child-{host}"));
        w.write(".anti-hall/devswarm/workspaces/b-1.json", json!({}));
        let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":w.home});
        let env = [("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_AI_AGENT", host)];
        for _ in 0..3 {
            w.write(".anti-hall/devswarm/child-gate/parent.json", json!({}));
            w.write(".anti-hall/devswarm/stop-policy/parent.json", json!({}));
            let out = w.check("devswarm-child-gate", p.clone(), &env);
            assert!(out.contains("decision\\\":\\\"block"), "{out}");
        }
        w.write(".anti-hall/devswarm/child-gate/parent.json", json!({}));
        w.write(".anti-hall/devswarm/stop-policy/parent.json", json!({}));
        let out = w.check("devswarm-child-gate", p, &env);
        assert!(!out.contains("decision\\\":\\\"block"), "{out}");
        assert!(out.contains("Unchanged Stop block released"), "{out}");
    }
}
#[test]
fn actual_idle_task_check_bounds_unchanged_bookkeeping_retries() {
    let w = World::new("idle-real");
    let tp = w.home.join("task.jsonl");
    let lines = [
        json!({"type":"assistant","timestamp":"2999-01-01T00:00:00.000Z","message":{"id":"m1","role":"assistant","content":[{"type":"tool_use","id":"c1","name":"TaskCreate","input":{"subject":"P1 inspect build logs","description":"Inspect build logs"}}]}}),
        json!({"type":"user","timestamp":"2999-01-01T00:00:00.000Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"Task #1 created successfully: P1 inspect build logs"}]}}),
    ];
    std::fs::write(&tp, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":w.home,"transcript_path":tp});
    for _ in 0..3 {
        w.write(".anti-hall/last-stop-taskset-parent", json!({}));
        let out = w.check_held("task-guard", &p, &[("ANTIHALL_IDLE_RULE", "1")]);
        assert!(out.contains("\"decision\":\"block\""), "{out}");
    }
    w.write(".anti-hall/last-stop-taskset-parent", json!({}));
    let out = w.check_held("task-guard", &p, &[("ANTIHALL_IDLE_RULE", "1")]);
    assert!(!out.contains("\"decision\":\"block\""), "{out}");
    assert!(out.contains("Unchanged Stop block released"), "{out}");
}
#[test]
fn actual_pause_nag_bounds_same_displayed_context_with_small_usage_growth() {
    let w = World::new("pause-real");
    w.write(".anti-hall/settings.json", json!({"autoHandover":{"pct":85}}));
    w.write(".anti-hall/handovers/2026-11-12/parent/HANDOVER.md", json!("before"));
    let tp = w.home.join("usage.jsonl");
    let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":w.home,"transcript_path":tp});
    for (i, tokens) in [180000, 180010, 180020, 180030].iter().enumerate() {
        std::fs::write(&tp,format!("{}\n",json!({"type":"assistant","message":{"usage":{"input_tokens":10,"cache_creation_input_tokens":tokens-10,"cache_read_input_tokens":0},"content":[{"type":"text","text":"x"}]}}))).unwrap();
        w.write(".anti-hall/auto-handover/parent.json", json!({"fired":true,"firedPct":86,"lastNagPct":89,"lastNagAt":0}));
        let out = w.check("auto-handover-pause-nag", p.clone(), &[("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000")]);
        if i < 3 {
            assert!(out.contains("decision\\\":\\\"block"), "iteration {i}: {out}");
        } else {
            assert!(!out.contains("decision\\\":\\\"block"), "{out}");
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(2));
    w.write(".anti-hall/handovers/2026-11-12/parent/HANDOVER.md", json!("updated handover"));
    w.write(".anti-hall/auto-handover/parent.json", json!({"fired":true,"firedPct":86,"lastNagPct":89,"lastNagAt":0}));
    let handover_changed = w.check("auto-handover-pause-nag", p.clone(), &[("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000")]);
    assert!(handover_changed.contains("decision\\\":\\\"block"), "editing the existing handover resets the budget: {handover_changed}");
    std::fs::write(&tp,format!("{}\n",json!({"type":"assistant","message":{"usage":{"input_tokens":190000,"cache_creation_input_tokens":0,"cache_read_input_tokens":0},"content":[{"type":"text","text":"x"}]}}))).unwrap();
    w.write(".anti-hall/auto-handover/parent.json", json!({"fired":true,"firedPct":86,"lastNagPct":89,"lastNagAt":0}));
    let changed = w.check("auto-handover-pause-nag", p, &[("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000")]);
    assert!(changed.contains("decision\\\":\\\"block"), "context reaching a new displayed level must block: {changed}");
}

#[test]
fn actual_pause_without_cwd_still_blocks_instead_of_throwing() {
    let w = World::new("pause-no-cwd");
    w.write(".anti-hall/settings.json", json!({"autoHandover":{"pct":85}}));
    w.write(".anti-hall/auto-handover/parent.json", json!({"fired":true,"firedPct":86,"lastNagPct":89,"lastNagAt":0}));
    let tp = w.home.join("usage.jsonl");
    std::fs::write(&tp,format!("{}\n",json!({"type":"assistant","message":{"usage":{"input_tokens":180000,"cache_creation_input_tokens":0,"cache_read_input_tokens":0},"content":[{"type":"text","text":"x"}]}}))).unwrap();
    let out = w.check(
        "auto-handover-pause-nag",
        json!({"hook_event_name":"Stop","session_id":"parent","transcript_path":tp}),
        &[("ANTIHALL_CONTEXT_WINDOW_TOKENS", "200000")],
    );
    assert!(out.contains("decision\\\":\\\"block"), "{out}");
}

/// #1106: the parent gate and the child gate share one child definition (spawn.childWorkspace). With DevSwarm serving, a whitespace-only
/// source branch is a child, so the parent gate stands aside and the child gate applies: exactly one of the two gates acts on the Stop.
#[test]
fn a_blank_source_branch_is_a_child_for_both_stop_gates_so_exactly_the_child_gate_applies() {
    let w = World::new("blank-branch-one-gate");
    w.write(".anti-hall/devswarm/workspaces/b-1.json", json!({}));
    let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":w.home});
    for branch in [" ", "feat/x"] {
        let env = [("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", branch), ("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_AI_AGENT", "claude")];
        let child = w.check("devswarm-child-gate", p.clone(), &env);
        assert!(child.contains("decision\\\":\\\"block"), "child gate applies for source branch {branch:?}: {child}");
        let parent = w.check("devswarm-parent-gate", p.clone(), &env);
        assert!(!parent.contains("decision\\\":\\\"block"), "parent gate stands aside for source branch {branch:?}: {parent}");
    }
}

#[test]
fn child_gate_frozen_golden_corpus_still_matches() {
    let corpus = include_str!("../golden/devswarm-child-gate.jsonl");
    let mut count = 0;
    for line in corpus.lines().filter(|s| !s.trim().is_empty()) {
        let raw: Value = serde_json::from_str(line).unwrap();
        let w = World::new(&format!("child-golden-{}", raw["n"].as_str().unwrap()));
        // This frozen corpus has only HOME substitutions, text files and directories ({"dir":true}), allow verdicts and no pinned clocks/watched writes.
        let c: Value = serde_json::from_str(&line.replace("{HOME}", &w.home.to_string_lossy())).unwrap();
        assert_eq!(c["expect"], json!({"v":"allow"}), "unexpected corpus shape");
        for (rel, contents) in c["files"].as_object().unwrap() {
            let path = w.home.join(rel);
            if contents["dir"] == json!(true) {
                std::fs::create_dir_all(path).unwrap();
                continue;
            }
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents.as_str().expect("text fixture")).unwrap();
        }
        let env = RequestEnv::from_pairs(c["env"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect::<Vec<_>>());
        let got = ah_engine::script::run_forced("devswarm-child-gate", &c["payload"], &json!({}), c["event"].as_str().unwrap(), &env);
        assert!(matches!(got, Some(Some(ah_engine::checks::Verdict::Allow))), "case {}: {got:?}", c["n"]);
        count += 1;
    }
    assert_eq!(count, 413);
}

impl World {
    fn fixture(&self, js: &str) {
        let lib = self.home.join(".anti-hall/logic/lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("99-runtime-fixture.js"), js).unwrap();
    }
    fn anchor(&self, at: u64) {
        let publisher: Value =
            serde_json::from_str(&std::fs::read_to_string(self.home.join(".anti-hall/agent-tracker/runtime-escalations.json")).unwrap()).unwrap();
        let mut anchors = serde_json::Map::new();
        for row in publisher["rows"].as_array().unwrap() {
            let key = serde_json::to_string(&json!([row["session"], row["child"]])).unwrap();
            anchors.insert(key, json!({"at":at,"dur_ms":row["dur_ms"],"reminders":row["reminders"],"block":row["block"] == true}));
        }
        self.write(".anti-hall/agent-tracker/runtime-stop-first-seen.json", Value::Object(anchors));
    }
    fn answer(&self, answer: &str, minutes: u64, age: u64) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        self.anchor(now - age - 1000);
        std::fs::write(
            self.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"),
            format!("{}\n", json!({"ts":now-age,"child":"child","answer":answer,"min":minutes,"text":"owner reason"})),
        )
        .unwrap();
    }
}
#[test]
fn runtime_owner_answers_hold_for_promised_windows_then_reblock() {
    for (answer, minutes, age, blocked) in [
        ("other", 0, 29 * 60000, false),
        ("other", 0, 31 * 60000, true),
        ("snooze", 45, 44 * 60000, false),
        ("snooze", 45, 46 * 60000, true),
        ("snooze", 999, 239 * 60000, false),
        ("snooze", 999, 241 * 60000, true),
        ("msg", 0, 1000, false),
        ("msg", 0, 16 * 60000, true),
        ("stop", 0, 1000, false),
        ("acted", 0, 1000, false),
        ("wrong", 0, 1000, true),
    ] {
        let w = World::new(&format!("answer-{answer}-{minutes}-{age}"));
        w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
        w.answer(answer, minutes, age);
        let out = w.stop();
        assert_eq!(out.contains("decision\\\":\\\"block"), blocked, "{answer}/{minutes}/{age}: {out}");
    }
}
#[test]
fn issue_430_first_stop_after_a_cli_hold_uses_the_send_time_in_main_and_workspace_sessions() {
    use ah_engine::agents::{Agent, State, nudge::Nudge};
    for workspace in [false, true] {
        let w = World::new(if workspace { "430-workspace" } else { "430-main" });
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let sent = now - 120_000;
        let mut st = State::default();
        let mut parent = Agent { id: "parent".into(), kind: if workspace { "workspace" } else { "main" }.into(), ..Agent::default() };
        if workspace {
            parent.parent = parent.id.clone();
        }
        st.agents.insert(parent.id.clone(), parent);
        st.agents.insert("child".into(), Agent { id: "child".into(), parent: "parent".into(), running: true, ..Agent::default() });
        st.nudges.insert(
            "child".into(),
            Nudge { child: "child".into(), child_name: "worker".into(), parent: "parent".into(), sent_at: sent, last_sent: sent, ..Nudge::default() },
        );
        let command = |reason: bool| {
            let mut cmd = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
            cmd.env_clear()
                .env("HOME", &w.home)
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root_block())
                .args(["agents", "nudge", "worker"]);
            // GH #1323: a snooze or `other` that states a reason is never refused for want of progress, so the refused control states none
            match (workspace, reason) {
                (true, true) => cmd.args(["other", "building"]),
                (true, false) => cmd.args(["snooze"]),
                (false, true) => cmd.args(["snooze", "45", "building"]),
                (false, false) => cmd.args(["snooze", "45"]),
            };
            cmd.output().unwrap()
        };
        w.write(".anti-hall/agent-tracker/state.json", serde_json::to_value(&st).unwrap());
        let refused = command(false);
        assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("snooze refused"));
        let ledger = w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson");
        assert!(!ledger.exists());
        st.agents.get_mut("child").unwrap().progress = 1;
        w.write(".anti-hall/agent-tracker/state.json", serde_json::to_value(&st).unwrap());
        let accepted = command(true);
        assert!(accepted.status.success(), "{}", String::from_utf8_lossy(&accepted.stderr));
        let row: Value = serde_json::from_str(&std::fs::read_to_string(ledger).unwrap()).unwrap();
        assert_eq!(row["child"], "child");
        let ts = row["ts"].as_u64().unwrap();
        w.oversized_tracker();
        w.write(
            ".anti-hall/agent-tracker/runtime-escalations.json",
            json!({"rows":[{"session":"parent","child":"child","name":"worker","block":true,"reminders":3,"last_sent":sent}]}),
        );
        let env = [("DEVSWARM_REPO_ID", "repo"), ("DEVSWARM_BUILDER_ID", "workspace"), ("DEVSWARM_SOURCE_BRANCH", "feat/x")];
        w.fixture("ah.clock.now=function(){return JSON.parse(ah.fs.readText(ah.env.get(ah.cfg('env.home'))+'/clock.json'));};");
        let duration = (if workspace { 30 } else { 45 }) * 60_000;
        for (offset, blocked) in [(1, false), (duration - 1, false), (duration, true)] {
            w.write("clock.json", json!(ts + offset));
            let verdict = w.stop_env(if workspace { &env } else { &[] });
            if blocked {
                assert!(verdict.contains("decision\\\":\\\"block"), "{verdict}");
            } else {
                assert!(verdict.contains("Allow"), "{verdict}");
            }
        }
    }
}

#[test]
fn ancestor_routed_runtime_answers_release_or_hold_then_reblock() {
    for (answer, minutes, age, blocked) in [
        ("stop", 0, 1000, false),
        ("other", 0, 29 * 60000, false),
        ("other", 0, 31 * 60000, true),
        ("snooze", 45, 44 * 60000, false),
        ("snooze", 45, 46 * 60000, true),
        ("msg", 0, 1000, false),
        ("msg", 0, 16 * 60000, true),
    ] {
        let w = World::new(&format!("ancestor-answer-{answer}-{age}"));
        w.runtime(json!({"id":"child","kind":"teammate","parent":"unavailable-parent","running":true}));
        w.write(
            ".anti-hall/agent-tracker/state.json",
            json!({"agents":{"child":{"id":"child","kind":"teammate","parent":"unavailable-parent","running":true}},
                "nudges":{"child":{"parent":"parent","child_name":"worker"}}}),
        );
        w.answer(answer, minutes, age);
        let out = w.stop();
        assert_eq!(out.contains("decision\\\":\\\"block"), blocked, "{answer}/{minutes}/{age}: {out}");
    }
}
#[test]
fn runtime_routed_answer_cannot_release_an_unrelated_session() {
    let w = World::new("routed-answer-isolation");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
    w.write(
        ".anti-hall/agent-tracker/state.json",
        json!({"agents":{"child":{"id":"child","kind":"teammate","parent":"parent","running":true}},
            "nudges":{"child":{"parent":"unrelated","child_name":"worker"}}}),
    );
    w.answer("stop", 0, 1000);
    let out = w.stop();
    assert!(out.contains("decision\\\":\\\"block"), "{out}");
}
#[test]
fn concurrent_publication_during_repair_keeps_new_live_row() {
    let w = World::new("publish-race");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","finished":true}));
    w.fixture("var oldRead=ah.fs.readText; ah.fs.readText=function(p){var v=oldRead(p); if(p.slice(-10)==='state.json'){ah.state.writeAtomic('.anti-hall/agent-tracker/runtime-escalations.json',JSON.stringify({rows:[{session:'parent',child:'child',name:'worker',block:true},{session:'parent',child:'new-live',name:'new worker',block:true}]}));} return v;};");
    w.stop();
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(w.home.join(".anti-hall/agent-tracker/runtime-escalations.json")).unwrap()).unwrap();
    assert_eq!(doc["rows"].as_array().unwrap().len(), 2, "concurrent publisher row survives");
    assert!(w.stop().contains("decision\\\":\\\"block"), "new live row still blocks on the next read");
}
#[test]
fn runtime_overlay_is_session_isolated_and_corruption_does_not_release_live_agent() {
    let w = World::new("overlay-isolation");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","finished":true}));
    w.stop();
    let overlay = w.home.join(".anti-hall/ah-engine/runtime-stop-overlay-parent.json");
    assert!(overlay.is_file());
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{}}));
    w.write(".anti-hall/agent-tracker/runtime-escalations.json", json!({"rows":[{"session":"other","child":"child","name":"worker","block":true}]}));
    let p = json!({"hook_event_name":"Stop","session_id":"other","cwd":w.home});
    assert!(w.check("silent-agent-nudge", p, &[]).contains("decision\\\":\\\"block"));
    std::fs::write(overlay, "{corrupt").unwrap();
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","running":true}));
    assert!(w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn runtime_overlay_write_failure_keeps_publisher_block() {
    let w = World::new("overlay-write-failure");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    w.fixture(
        "var oldWrite=ah.state.writeAtomic; ah.state.writeAtomic=function(p,t){if(p.indexOf('runtime-stop-overlay-')>=0)return false;return oldWrite(p,t);};",
    );
    assert!(w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn runtime_overlay_expiry_restores_publisher_decision() {
    let w = World::new("overlay-expiry");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    w.stop();
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{}}));
    // Expire the persisted verdict directly: adding a clock library after the first Stop is
    // hidden until script.fingerprint_ttl_ms elapses, making that fixture order-dependent.
    let path = w.home.join(".anti-hall/ah-engine/runtime-stop-overlay-parent.json");
    let mut overlay: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for row in overlay["rows"].as_object_mut().unwrap().values_mut() {
        row["until"] = json!(0);
    }
    std::fs::write(path, overlay.to_string()).unwrap();
    let out = w.stop();
    assert!(out.contains("decision\\\":\\\"block"), "{out}");
}

impl World {
    fn cli_stop(&self) -> String {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
            .args(["check", "silent-agent-nudge"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", self.home.join(".anti-hall/ah-engine"))
            .env("AH_ENGINE_CONFIG", self.home.join("config.toml"))
            .env("AH_ENGINE_PLUGIN_ROOT", crate::common::plugin_root_block())
            .env("AH_ENGINE_NOSPAWN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(json!({"hook_event_name":"Stop","session_id":"parent","cwd":self.home}).to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
    fn custom_toml(&self) {
        let mut limits = ah_engine::defaults::raw("agent_nudge.limits").to_json();
        limits["snooze_default_min"] = json!(3);
        limits["snooze_min_min"] = json!(1);
        limits["snooze_max_min"] = json!(5);
        limits["window_ms"] = json!(60000);
        let limits = limits.as_object().unwrap().iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join(", ");
        std::fs::write(
            self.home.join("config.toml"),
            format!(
                r#"
[agent_nudge]
answers = {{ wrong="wrong", stop="halt", msg="send", snooze="later", other="extend", prose="prose", acted="replaced" }}
limits = {{ {limits} }}
[silent_nudge]
rt_repair = {{ marker="retired", file_prefix="custom-overlay-", file_ext=".json", ttl_ms=1000 }}
"#
            ),
        )
        .unwrap();
    }
}
#[test]
fn runtime_reconciliation_uses_toml_verbs_windows_cap_and_overlay_expiry() {
    for (answer, min, age, blocked) in [
        ("extend", 0, 120000, false),
        ("extend", 0, 240000, true),
        ("later", 999, 240000, false),
        ("later", 999, 360000, true),
        ("send", 0, 30000, false),
        ("send", 0, 90000, true),
        ("halt", 0, 100, false),
    ] {
        let w = World::new(&format!("toml-{answer}-{age}"));
        w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","running":true}));
        w.custom_toml();
        w.answer(answer, min, age);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        w.fixture(&format!("ah.clock.now=function(){{return {now};}};"));
        assert_eq!(w.cli_stop().contains("\"decision\":\"block\""), blocked, "{answer}/{age}");
    }
    let w = World::new("toml-expiry");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    w.custom_toml();
    assert!(!w.cli_stop().contains("\"decision\":\"block\""));
    assert!(w.home.join(".anti-hall/ah-engine/custom-overlay-parent.json").is_file());
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{}}));
    w.fixture("var before=ah.clock.now; ah.clock.now=function(){return before()+2000;};");
    assert!(w.cli_stop().contains("\"decision\":\"block\""));
}

#[test]
fn runtime_owner_answer_aliases_cannot_release_another_session() {
    for alias in ["worker", "ref-a", "child-a"] {
        let w = World::new(&format!("answer-isolation-{alias}"));
        w.write(
            ".anti-hall/agent-tracker/state.json",
            json!({"agents":{
            "child-a":{"id":"child-a","parent":"other","kind":"teammate","running":true},
            "child":{"id":"child","parent":"parent","kind":"teammate","running":true}},"nudges":{
            "child-a":{"parent":"other","child_name":"worker","ref_id":"ref-a"},
            "child":{"parent":"parent","child_name":"worker","ref_id":"ref-b"}}}),
        );
        w.write(".anti-hall/agent-tracker/runtime-escalations.json", json!({"rows":[{"session":"parent","child":"child","name":"worker","block":true}]}));
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":1,"child":alias,"answer":"stop"}))).unwrap();
        assert!(w.stop().contains("decision\\\":\\\"block"), "alias {alias}");
    }
}

#[test]
fn runtime_structurally_corrupt_overlay_entry_does_not_release_live_agent() {
    let w = World::new("bad-overlay-entry");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","running":true}));
    w.write(".anti-hall/ah-engine/runtime-stop-overlay-parent.json", json!({"session":"parent","rows":{"[\"child\",\"worker\"]":1}}));
    assert!(w.stop().contains("decision\\\":\\\"block"));
}
#[test]
fn runtime_overlay_throw_preserves_the_publisher_block() {
    let w = World::new("overlay-throw");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    w.fixture("var oldWrite=ah.state.writeAtomic; ah.state.writeAtomic=function(p,t){if(p.indexOf('runtime-stop-overlay-')>=0)throw Error('write failed');return oldWrite(p,t);};");
    assert!(w.stop().contains("decision\\\":\\\"block"));
}

// The tracker history can fit its own budget while exhausting the smaller QuickJS heap.
#[test]
fn oversized_runtime_state_keeps_the_publisher_block_without_script_failure() {
    let w = World::new("oom-state");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{"child":{"id":"child","parent":"parent","running":true}},"history":"x".repeat(4_000_000)}));
    w.fixture("var oomRead=ah.fs.readText; ah.fs.readText=function(p,n){if(p.endsWith('/agent-tracker/state.json') || p.endsWith('/nudge-answers.ndjson')){if(ah.fs.size(p)>ah.cfgNum('silent_nudge.rt_reconcile_bytes'))throw Error('oversized evidence must not be read');}return oomRead(p,n);};");
    let v = w.stop();
    assert!(v.contains("decision\\\":\\\"block"), "publisher must still decide: {v}");
    assert!(!v.contains("Error"), "guard must not fail unchecked: {v}");
    let mut metrics = ah_engine::metrics::Metrics::default();
    ah_engine::metrics::drain_pending(&mut metrics);
    assert!(metrics.counter_total("runtime_escalation_reconcile_skipped") >= 1);
}

#[test]
fn oversized_runtime_answers_keep_the_publisher_block() {
    let w = World::new("oom-answers");
    w.runtime(json!({"id":"child","kind":"teammate","parent":"parent","running":true}));
    std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), " ".repeat(4_000_000)).unwrap();
    w.fixture("var oomRead=ah.fs.readText; ah.fs.readText=function(p,n){if(p.endsWith('/agent-tracker/state.json') || p.endsWith('/nudge-answers.ndjson')){if(ah.fs.size(p)>ah.cfgNum('silent_nudge.rt_reconcile_bytes'))throw Error('oversized evidence must not be read');}return oomRead(p,n);};");
    let v = w.stop();
    assert!(v.contains("decision\\\":\\\"block"), "publisher must still decide: {v}");
    let mut metrics = ah_engine::metrics::Metrics::default();
    ah_engine::metrics::drain_pending(&mut metrics);
    assert!(metrics.counter_total("runtime_escalation_reconcile_skipped") >= 1);
}

#[test]
fn runtime_evidence_growing_during_read_keeps_publisher_block_and_caps_the_read() {
    let w = World::new("oom-growth");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    w.fixture("var raceSize=ah.fs.size, raceRead=ah.fs.readText, grew=false; ah.fs.readText=function(p,n){if(p.endsWith('/agent-tracker/state.json')){if(n>ah.cfgNum('silent_nudge.rt_reconcile_bytes')+1)throw Error('uncapped read');grew=true;}return raceRead(p,n);}; ah.fs.size=function(p){var n=raceSize(p);return grew && p.endsWith('/agent-tracker/state.json') ? n+1 : n;};");
    let v = w.stop();
    assert!(v.contains("decision\\\":\\\"block"), "changing evidence must not release publisher: {v}");
}

#[test]
fn runtime_evidence_budget_is_shared_with_the_overlay() {
    let w = World::new("oom-combined");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    let padding = "x".repeat(150_000);
    w.write(".anti-hall/ah-engine/runtime-stop-overlay-parent.json", json!({"session":"parent","rows":{},"history":padding}));
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{"child":{"id":"child","parent":"parent","finished":true}},"history":padding}));
    let v = w.stop();
    assert!(v.contains("decision\\\":\\\"block"), "combined input must stay within one budget: {v}");
}

#[test]
fn runtime_reconciliation_byte_budget_is_configurable_in_toml() {
    let w = World::new("oom-custom-budget");
    w.runtime(json!({"id":"child","parent":"parent","kind":"teammate","finished":true}));
    w.write(".anti-hall/agent-tracker/state.json", json!({"agents":{"child":{"id":"child","parent":"parent","finished":true}},"history":"x".repeat(2000)}));
    std::fs::write(w.home.join("config.toml"), "[silent_nudge]\nrt_reconcile_bytes=1024\n").unwrap();
    let v = w.cli_stop();
    assert!(v.contains("block"), "owner's byte budget must control reconciliation: {v}");
}

#[test]
fn unrelated_publisher_rows_still_allow_without_reading_tracker_state() {
    let w = World::new("oom-unrelated");
    w.write(".anti-hall/agent-tracker/runtime-escalations.json", json!({"rows":[{"session":"another-parent","child":"child","block":true}]}));
    w.fixture("var unrelatedRead=ah.fs.readText; ah.fs.readText=function(p,n){if(p.endsWith('/agent-tracker/state.json'))throw Error('unrelated Stop must not read tracker');return unrelatedRead(p,n);};");
    let v = w.stop();
    assert!(v.contains("Allow"), "unrelated publisher rows must allow: {v}");
}

impl World {
    fn stop_without_script_error(&self) -> String {
        drop(ah_engine::telemetry::emit::take_queued());
        let v = self.stop();
        let events = ah_engine::telemetry::emit::take_queued();
        assert!(!events.iter().any(|e| e.o == ah_engine::telemetry::event::Outcome::Error), "script must not fail open: {events:?}; verdict: {v}");
        v
    }
}

// No publisher escalation: these heartbeats must reach candidate reconciliation.
#[test]
fn candidate_runtime_evidence_reconciles_normal_state_without_script_failure() {
    for finished in [false, true] {
        let w = World::new(&format!("candidate-normal-{finished}"));
        w.write(
            ".anti-hall/agent-tracker/state.json",
            json!({"agents":{"child":{"id":"child","parent":"parent","kind":"teammate","running":!finished,"finished":finished}}}),
        );
        w.write(".anti-hall/agents/child.json", json!({"id":"child","session":"parent","status":"running","ts":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 1800000}));
        let v = w.stop_without_script_error();
        assert!(v.contains("Allow") || v.contains("decision\\\":\\\"block"), "candidate must produce a verdict without script failure: {v}");
        assert_eq!(v.contains("decision\\\":\\\"block"), !finished, "finished={finished}: {v}");
    }
}

#[test]
fn candidate_runtime_evidence_over_bound_keeps_nudge_without_script_failure() {
    let w = World::new("candidate-over-bound");
    let budget = ah_engine::defaults::num("silent_nudge.rt_reconcile_bytes") as usize;
    w.write(
        ".anti-hall/agent-tracker/state.json",
        json!({"agents":{"child":{"id":"child","parent":"parent","kind":"teammate","finished":true}},"history":"x".repeat(budget + 1)}),
    );
    w.write(".anti-hall/agents/child.json", json!({"id":"child","session":"parent","status":"running","ts":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - 1800000}));
    w.fixture("var candidateRead=ah.fs.readText; ah.fs.readText=function(p,n){if(p.endsWith('/agent-tracker/state.json'))throw Error('oversized candidate state must not be read');return candidateRead(p,n);};");
    let v = w.stop_without_script_error();
    assert!(v.contains("decision\\\":\\\"block"), "unknown runtime evidence must keep the candidate nudge without script failure: {v}");
}

// #725: owner answers must survive tracker history exceeding the QuickJS input bound.
impl World {
    fn oversized_tracker(&self) {
        let budget = ah_engine::defaults::num("silent_nudge.rt_reconcile_bytes") as usize;
        self.write(".anti-hall/agent-tracker/state.json", json!({"history":"x".repeat(budget + 1)}));
        self.fixture("var boundedRead=ah.fs.readText; ah.fs.readText=function(p,n){if(p.endsWith('/agent-tracker/state.json'))throw Error('oversized tracker must not enter QuickJS');return boundedRead(p,n);};");
    }
}
#[test]
fn issue_725_other_answer_releases_oversized_tracker_on_both_hosts() {
    for host in ["claude", "codex"] {
        let w = World::new(&format!("725-other-{host}"));
        w.runtime(json!({"id":"child","parent":"parent","running":true}));
        w.oversized_tracker();
        w.answer("other", 0, 1000);
        drop(ah_engine::telemetry::emit::take_queued());
        let v = w.stop_env(&[("DEVSWARM_AI_AGENT", host)]);
        let events = ah_engine::telemetry::emit::take_queued();
        assert!(!events.iter().any(|e| e.o == ah_engine::telemetry::event::Outcome::Error), "{events:?}");
        assert!(v.contains("Allow"), "recorded extension must release: {v}");
    }
}
#[test]
fn issue_725_stop_answer_releases_oversized_tracker() {
    let w = World::new("725-stop");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    w.answer("stop", 0, 1000);
    let v = w.stop_without_script_error();
    assert!(v.contains("Allow"), "recorded stop must release: {v}");
}
#[test]
fn issue_725_name_answer_releases_missing_tracker() {
    let w = World::new("725-missing-name");
    w.write(".anti-hall/agent-tracker/runtime-escalations.json", json!({"rows":[{"session":"parent","child":"child","name":"worker","block":true}]}));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    w.anchor(now - 2000);
    std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":now-1000,"child":"worker","answer":"other"})))
        .unwrap();
    let v = w.stop_without_script_error();
    assert!(v.contains("Allow"), "publisher name resolves without tracker: {v}");
}
#[test]
fn issue_725_newest_answer_in_bounded_tail_wins() {
    let w = World::new("725-tail");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    w.anchor(now - 2000);
    let partial = format!("{}{}", " ".repeat(400_000), json!({"ts":now-1000,"child":"child","answer":"stop"}));
    let rows =
        format!("{partial}\n{}\n{}\n", json!({"ts":now-1000,"child":"child","answer":"other"}), json!({"ts":now-10_000_000,"child":"child","answer":"msg"}));
    std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), rows).unwrap();
    let v = w.stop_without_script_error();
    assert!(v.contains("Allow"), "newest timestamp wins, partial first row ignored: {v}");
}
#[test]
fn issue_725_runtime_stop_cap_applies_only_to_reminder_rows() {
    let w = World::new("725-reminder-cap");
    w.write(".anti-hall/agent-tracker/runtime-escalations.json", json!({"rows":[{"session":"parent","child":"child","name":"worker","block":false}]}));
    w.oversized_tracker();
    assert!(w.stop().contains("decision\\\":\\\"block"));
    assert!(w.stop().contains("Allow"), "rt_stop_cap=1 must cap reminders");
}
#[test]
fn issue_725_runtime_block_cap_is_separate_and_honoured() {
    let w = World::new("725-block-cap");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    std::fs::write(w.home.join("config.toml"), "[silent_nudge]\nrt_block_cap=2\n").unwrap();
    assert!(w.cli_stop().contains("\"decision\":\"block\""));
    assert!(w.cli_stop().contains("\"decision\":\"block\""));
    assert!(!w.cli_stop().contains("\"decision\":\"block\""));
}

#[test]
fn issue_725_unreadable_state_rejects_ancient_answers() {
    for answer in ["stop", "acted", "other"] {
        let w = World::new(&format!("725-ancient-{answer}"));
        w.runtime(json!({"id":"child","parent":"parent","running":true}));
        w.oversized_tracker();
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":1,"child":"child","answer":answer}))).unwrap();
        assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"), "ancient {answer} must not release a new escalation");
    }
}
#[test]
fn issue_725_valid_json_partial_answer_line_is_excluded() {
    for partial in [false, true] {
        let w = World::new(&format!("725-valid-partial-{partial}"));
        w.runtime(json!({"id":"child","parent":"parent","running":true}));
        w.oversized_tracker();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        w.anchor(now - 1000);
        w.fixture(&format!("ah.clock.now=function(){{return {now};}};"));
        let padding = if partial { " ".repeat(400_000) } else { String::new() };
        let line = format!("{padding}{}\n", json!({"ts":now,"child":"child","answer":"stop"}));
        assert!(serde_json::from_str::<Value>(&line).is_ok(), "fixture must be valid JSON even though the bounded read starts mid-line");
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), line).unwrap();
        let out = w.stop_without_script_error();
        assert_eq!(out.contains("decision\\\":\\\"block"), partial, "complete answer releases, same fresh answer on partial line must not: {out}");
    }
}
#[test]
fn issue_725_growing_tail_does_not_replay_ancient_stop() {
    use std::io::Write;
    let w = World::new("725-growing-tail");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    let path = w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    for _ in 0..2 {
        writeln!(file, "{}", json!({"padding":"x".repeat(80_000)})).unwrap();
        writeln!(file, "{}", json!({"ts":1,"child":"child","answer":"stop"})).unwrap();
        file.flush().unwrap();
        assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"), "growth must not replay an ancient answer");
    }
}

#[test]
fn issue_725_first_seen_and_reescalation_require_new_answers() {
    let w = World::new("725-generation");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    let publisher = std::fs::read_to_string(w.home.join(".anti-hall/agent-tracker/runtime-escalations.json")).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    // JS libraries are fingerprint-cached: vary data, not the loaded clock function.
    w.fixture("ah.clock.now=function(){return JSON.parse(ah.fs.readText(ah.env.get(ah.cfg('env.home'))+'/clock.json'));};");
    let clock = |offset| w.write("clock.json", json!(now + offset));
    let answer = |ts| {
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":ts,"child":"child","answer":"acted"})))
            .unwrap()
    };
    clock(0);
    assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"));
    clock(100);
    answer(now + 100);
    assert!(w.stop_without_script_error().contains("Allow"));
    w.write(".anti-hall/agent-tracker/runtime-escalations.json", json!({"rows":[]}));
    assert!(w.stop_without_script_error().contains("Allow"));
    std::fs::write(w.home.join(".anti-hall/agent-tracker/runtime-escalations.json"), publisher).unwrap();
    clock(5000);
    assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"), "old answer cannot release the next escalation");
    answer(now + 5000);
    assert!(w.stop_without_script_error().contains("Allow"));
    clock(1_000_000);
    assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"), "unchanged stop/acted answer must expire without TTL renewal");
}

#[test]
fn issue_725_answer_just_before_first_seen_cannot_release_reescalation() {
    for answer in ["acted", "other"] {
        let w = World::new(&format!("725-before-anchor-{answer}"));
        w.runtime(json!({"id":"child","parent":"parent","running":true}));
        w.oversized_tracker();
        w.anchor(12500);
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":12000,"child":"child","answer":answer})))
            .unwrap();
        w.fixture("ah.clock.now=function(){return 12500;};");
        assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"), "older {answer} must not release a new escalation");
    }
}

#[test]
fn issue_725_locked_reread_preserves_newer_anchors_and_new_child() {
    let w = World::new("725-delayed-anchor");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    let next = json!({"rows":[
        {"session":"parent","child":"child","name":"worker","dur_ms":25000,"reminders":1,"block":true},
        {"session":"parent","child":"new-child","name":"new worker","dur_ms":1000,"reminders":1,"block":true}
    ]});
    w.fixture(&format!("ah.clock.now=function(){{return 25000;}}; var acquire=ah.state.flock; ah.state.flock=function(p,g,t){{if(p.indexOf('runtime-stop-first-seen')>=0){{ah.state.writeAtomic('.anti-hall/agent-tracker/runtime-escalations.json',JSON.stringify({next}));}}return acquire(p,g,t);}};"));
    w.stop_without_script_error();
    let path = w.home.join(".anti-hall/agent-tracker/runtime-stop-first-seen.json");
    let before = std::fs::read_to_string(&path).unwrap();
    let anchors: Value = serde_json::from_str(&before).unwrap();
    assert_eq!(anchors["[\"parent\",\"child\"]"]["at"], 25000);
    assert_eq!(anchors["[\"parent\",\"new-child\"]"]["at"], 25000);
    // Run the authoritative publisher through another delayed caller. Neither anchor can vanish.
    w.stop_without_script_error();
    assert_eq!(std::fs::read_to_string(path).unwrap(), before);
}

#[test]
fn issue_725_kernel_lock_excludes_competing_anchor_writer() {
    use std::os::fd::AsRawFd;
    let w = World::new("725-held-anchor-lock");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    w.answer("other", 0, 1000);
    let anchor = w.home.join(".anti-hall/agent-tracker/runtime-stop-first-seen.json");
    let before = std::fs::read_to_string(&anchor).unwrap();
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(anchor.with_extension("json.flock")).unwrap();
    // SAFETY: lock owns a valid open descriptor for the duration of this kernel lock.
    assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    assert!(w.cli_stop().contains("\"decision\":\"block\""), "a competing process must preserve the block");
    assert_eq!(std::fs::read_to_string(&anchor).unwrap(), before, "busy lock must not publish a snapshot");
    drop(lock);
    assert!(w.cli_stop().is_empty(), "the fresh answer works after the kernel lock is released");
}

#[test]
fn issue_725_publisher_ticks_preserve_answer_but_reminders_reescalate() {
    let w = World::new("725-publisher-ticks");
    w.runtime(json!({"id":"child","parent":"parent","running":true}));
    w.oversized_tracker();
    w.fixture("ah.clock.now=function(){return JSON.parse(ah.fs.readText(ah.env.get(ah.cfg('env.home'))+'/clock.json'));};");
    let clock = |now| w.write("clock.json", json!(now));
    let publish = |duration, reminders| {
        w.write(
            ".anti-hall/agent-tracker/runtime-escalations.json",
            json!({"rows":[{"session":"parent","child":"child","name":"worker","dur_ms":duration,"reminders":reminders,"block":true}]}),
        )
    };
    let answer = |ts| {
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":ts,"child":"child","answer":"other"})))
            .unwrap()
    };
    clock(10000);
    publish(10000, 2);
    assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"));
    clock(10100);
    answer(10100);
    assert!(w.stop_without_script_error().contains("Allow"));
    for tick in 1..=20 {
        clock(10100 + tick * 60000 + (tick % 2) * 5000);
        publish(10000 + tick * 60000, 2);
        assert!(w.stop_without_script_error().contains("Allow"), "ordinary publisher tick {tick}");
    }
    clock(1300000);
    publish(1300000, 3);
    assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"), "a genuine reminder requires a fresh answer");
    answer(1300000);
    assert!(w.stop_without_script_error().contains("Allow"));
}

#[test]
fn issue_725_future_anchor_is_missing_and_reanchors_now() {
    for at in [12001, 9007199254740991] {
        let w = World::new(&format!("725-future-anchor-{at}"));
        w.runtime(json!({"id":"child","parent":"parent","running":true}));
        w.oversized_tracker();
        w.anchor(at);
        w.fixture("ah.clock.now=function(){return JSON.parse(ah.fs.readText(ah.env.get(ah.cfg('env.home'))+'/clock.json'));};");
        w.write("clock.json", json!(10000));
        assert!(w.stop_without_script_error().contains("decision\\\":\\\"block"));
        let anchors: Value =
            serde_json::from_str(&std::fs::read_to_string(w.home.join(".anti-hall/agent-tracker/runtime-stop-first-seen.json")).unwrap()).unwrap();
        assert_eq!(anchors["[\"parent\",\"child\"]"]["at"], 10000);
        w.write("clock.json", json!(10100));
        std::fs::write(w.home.join(".anti-hall/agent-tracker/nudge-answers.ndjson"), format!("{}\n", json!({"ts":10100,"child":"child","answer":"other"})))
            .unwrap();
        assert!(w.stop_without_script_error().contains("Allow"));
    }
}

// ---- #1106 B4: the child gate's native count comes from the serving harness's msg.count op ----

/// What the gate's block reason says about the native queue: `unread` (a known count above 0), `unknown` (the probe could not tell) or
/// `none` (a count of 0, or no `hivecontrol`: the native queue adds nothing to the block).
fn native_verdict(w: &World, out: &str) -> &'static str {
    // the block frame names the details file; the full reason, with the inbound line, is in it
    let full = std::fs::read_to_string(w.home.join(".anti-hall/block-details/devswarm-child-gate-parent.md")).unwrap_or_default();
    if full.contains("unpulled/unread parent message(s)") {
        "unread"
    } else if full.contains("NATIVE unread count is UNKNOWN") {
        "unknown"
    } else {
        assert!(out.contains("decision\\\":\\\"block"), "the gate still blocks on the missing report: {out}");
        "none"
    }
}

impl World {
    /// A scratch `bin` directory holding a `hivecontrol` that prints `stdout` and exits `code` (none: no hivecontrol at all).
    fn stub_bin(&self, stdout: Option<(&str, i32)>) -> String {
        let dir = self.home.join("stub-bin");
        std::fs::create_dir_all(&dir).unwrap();
        if let Some((out, code)) = stdout {
            let f = dir.join("hivecontrol");
            std::fs::write(&f, format!("#!/bin/sh\nprintf '%s' '{out}'\nexit {code}\n")).unwrap();
            std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        dir.to_string_lossy().into_owned()
    }

    /// The child gate's Stop for a DevSwarm child with an empty durable inbox, `hivecontrol` as given.
    fn child_stop(&self, stub: Option<(&str, i32)>) -> String {
        self.write(".anti-hall/devswarm/workspaces/b-1.json", json!({}));
        let bin = self.stub_bin(stub);
        let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":self.home});
        let env = [
            ("DEVSWARM_REPO_ID", "r1"),
            ("DEVSWARM_SOURCE_BRANCH", "feat/x"),
            ("DEVSWARM_BUILDER_ID", "b-1"),
            ("DEVSWARM_AI_AGENT", "claude"),
            ("PATH", bin.as_str()),
        ];
        self.check("devswarm-child-gate", p, &env)
    }
}

/// DevSwarm keeps the gate's own reading of `message-count`: the first number of the output of a zero exit, whatever the shape. The
/// op's map would read `{"messages":1,"total":0}` as 0 (and a bare number as nothing): the gate must not.
#[test]
fn child_gate_native_count_reads_every_devswarm_shape_as_before_through_the_op() {
    for (i, (stdout, code, want)) in [
        (r#"{"count":3}"#, 0, "unread"),
        (r#"{"unread":2}"#, 0, "unread"),
        (r#"{"messages":1,"total":0}"#, 0, "unread"),
        ("4", 0, "unread"),
        ("4 unread messages", 0, "unread"),
        (r#"{"count":0}"#, 0, "none"),
        ("0", 0, "none"),
        (r#"{"error":"no queue"}"#, 0, "unknown"),
        ("", 0, "unknown"),
        (r#"{"count":3}"#, 1, "unknown"),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new(&format!("native-shape-{i}"));
        let out = w.child_stop(Some((stdout, code)));
        assert_eq!(native_verdict(&w, &out), want, "hivecontrol printed {stdout:?} and exited {code}: {out}");
    }
}

/// No `hivecontrol` on the PATH is the unchanged 'absent' outcome (nothing native to wait for), not an unknown count.
#[test]
fn child_gate_native_count_is_absent_with_no_hivecontrol_on_the_path() {
    let w = World::new("native-absent");
    let out = w.child_stop(None);
    assert_eq!(native_verdict(&w, &out), "none");
}

impl World {
    /// The child gate with a script fixture loaded after the shipped library (`ah` is the gate's own runtime).
    fn child_stop_with(&self, fixture: &str, stub: Option<(&str, i32)>) -> String {
        self.fixture(fixture);
        self.child_stop(stub)
    }
}

/// A harness the gate does not own (Orca): the op's normalized count is taken, and a missing CLI or an op that cannot run (an Orca
/// chat has no mailbox to count) is an UNKNOWN count: never 0, never 'absent'. The fixtures make the real DevSwarm op look like
/// another harness to the gate (its name), the second one runs a refused op the way Orca's mailbox-less count is refused.
#[test]
fn child_gate_native_count_for_another_harness_is_the_ops_count_or_unknown_never_zero() {
    let other = "ah.harness.name = function () { return 'other'; };\n";
    for (i, (stdout, code, want)) in [
        (r#"{"count":2}"#, 0, "unread"),
        (r#"{"count":0}"#, 0, "none"),
        (r#"{"messages":1,"total":0}"#, 0, "none"),
        ("4", 0, "unknown"),
        (r#"{"count":2}"#, 1, "unknown"),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new(&format!("native-other-{i}"));
        let out = w.child_stop_with(other, Some((stdout, code)));
        assert_eq!(native_verdict(&w, &out), want, "the op's count of {stdout:?} (exit {code}): {out}");
    }
    let w = World::new("native-other-absent");
    let out = w.child_stop_with(other, None);
    assert_eq!(native_verdict(&w, &out), "unknown", "a missing CLI is unknown for a harness the gate does not own");
    let refused = "ah.harness.name = function () { return 'other'; };\nvar runOp = ah.harness.run;\nah.harness.run = function (op, args, opts) { return runOp('workspace.delete', { id: 'w-1' }, opts); };\n";
    let w = World::new("native-other-refused");
    let out = w.child_stop_with(refused, Some((r#"{"count":5}"#, 0)));
    assert_eq!(native_verdict(&w, &out), "unknown", "an op the table refuses (no mailbox to bind) is unknown, never 0: {out}");
}

impl World {
    /// The child gate's Stop with `PATH` and extra variables given as they are (the stubs are the caller's).
    fn child_stop_path(&self, path: &str, extra: &[(&str, &str)]) -> String {
        self.write(".anti-hall/devswarm/workspaces/b-1.json", json!({}));
        let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":self.home});
        let mut env = vec![
            ("DEVSWARM_REPO_ID", "r1"),
            ("DEVSWARM_SOURCE_BRANCH", "feat/x"),
            ("DEVSWARM_BUILDER_ID", "b-1"),
            ("DEVSWARM_AI_AGENT", "claude"),
            ("PATH", path),
        ];
        env.extend_from_slice(extra);
        self.check("devswarm-child-gate", p, &env)
    }

    /// A `hivecontrol` script (its body is the shell `body`) in a fresh directory `tag` of this world; returns the directory.
    fn stub_dir(&self, tag: &str, body: &str) -> String {
        let dir = self.home.join(format!("stub-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("hivecontrol");
        std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        dir.to_string_lossy().into_owned()
    }
}

/// A short "0" printed before a helper that keeps stdout open must not read as a count of 0: the output is incomplete, the count is
/// unknown (the old runner returned Unread and killed the process group; so does this one).
#[test]
fn child_gate_native_count_is_unknown_when_a_helper_keeps_stdout_open() {
    let w = World::new("native-unread");
    // Exercise the real probe and its direct fallback with a short, test-local timeout.
    w.fixture("var cfgNum = ah.cfgNum; ah.cfgNum = function (key) { return key === 'devswarm_gates.cg_probe_timeout_ms' ? 200 : cfgNum(key); };");
    // Keep stdout open until the runner kills the group, regardless of the probe's timeout scale.
    let body = format!("printf 0\nwhile kill -0 {} 2>/dev/null; do /bin/sleep 1; done &\nexit 0", std::process::id());
    let dir = w.stub_dir("unread", &body);
    let out = w.child_stop_path(&dir, &[]);
    assert_eq!(native_verdict(&w, &out), "unknown", "{out}");
}

/// The CLI the gate's PATH search chose runs, whatever an override or a saved path would give the harness resolver: with two
/// hivecontrols on the PATH and the override naming the second, the first PATH entry's count decides (as the direct probe did).
#[test]
fn child_gate_native_count_runs_the_path_cli_not_the_override_or_saved_binary() {
    let w = World::new("native-conflict");
    let first = w.stub_dir("first", "printf '{\"count\":3}'");
    let second = w.stub_dir("second", "printf '{\"count\":0}'");
    std::fs::create_dir_all(w.home.join(".anti-hall/devswarm")).unwrap();
    std::fs::write(w.home.join(".anti-hall/devswarm/hivecontrol-path.json"), json!({"hivecontrol": format!("{second}/hivecontrol")}).to_string()).unwrap();
    let override_bin = format!("{second}/hivecontrol");
    let out = w.child_stop_path(&format!("{first}:{second}"), &[("ANTIHALL_DEVSWARM_HIVECONTROL", override_bin.as_str())]);
    assert_eq!(native_verdict(&w, &out), "unread", "the first PATH entry's CLI (count 3) decides: {out}");
}

/// A harness whose count needs a mailbox (Orca): the gate binds the serving terminal's handle; with none the count is unknown, never 0.
#[test]
fn child_gate_native_count_binds_the_terminal_mailbox_and_is_unknown_without_one() {
    let counts_for_mailbox = |identity: &str| {
        format!(
            "ah.harness.name = function () {{ return 'other'; }};\nah.harness.identity = function () {{ throw new Error('full identity() must not run for the mailbox'); }};\nah.harness.envIdentity = function (f) {{ var v = {identity}[f]; return typeof v === 'string' && v.trim() !== '' ? v : null; }};\nah.harness.run = function (op, args, opts) {{\n  var ok = args.mailbox === 'term_9';\n  return {{ served: true, ok: ok, rows: ok ? [{{ count: 2 }}] : [], error: ok ? '' : 'refused', absent: false, ran: ok, raw: '', status: ok ? 0 : null, truncated: false, killed: false, harness: 'other' }};\n}};\n"
        )
    };
    let w = World::new("native-mailbox");
    let out = w.child_stop_with(&counts_for_mailbox("{ terminal_handle: 'term_9' }"), None);
    assert_eq!(native_verdict(&w, &out), "unread", "the terminal handle is bound as the mailbox: {out}");
    for (i, identity) in ["{}", "{ terminal_handle: null }", "{ terminal_handle: '  ' }"].into_iter().enumerate() {
        let w = World::new(&format!("native-nomailbox-{i}"));
        let out = w.child_stop_with(&counts_for_mailbox(identity), None);
        assert_eq!(native_verdict(&w, &out), "unknown", "no terminal handle: no mailbox, so unknown and never 0 ({identity}): {out}");
    }
}

/// Findings 3 and 4: for a harness the gate does not own, a truncated answer is unknown (never its row); for DevSwarm only the PATH
/// preflight says 'absent', so a hivecontrol that is found and then fails to start is an UNKNOWN count (as on dev), never 'none'.
#[test]
fn child_gate_native_count_truncated_or_unstartable_is_unknown_not_zero_or_absent() {
    let truncated = "ah.harness.name = function () { return 'other'; };\nah.harness.run = function () { return { served: true, ok: true, rows: [{ count: 0 }], error: '', absent: false, ran: true, raw: '', status: 0, truncated: true, killed: false, harness: 'other' }; };\n";
    let w = World::new("native-truncated");
    let out = w.child_stop_with(truncated, None);
    assert_eq!(native_verdict(&w, &out), "unknown", "a cut answer is no count: {out}");
    let w = World::new("native-nostart");
    let dir = w.stub_dir("nostart", "");
    std::fs::write(format!("{dir}/hivecontrol"), "#!/nonexistent/interpreter\n").unwrap();
    let out = w.child_stop_path(&dir, &[]);
    assert_eq!(native_verdict(&w, &out), "unknown", "found on the PATH, then failed to start: unknown, never absent: {out}");
}

/// M2 parity: a CONFIGURED probe (here other args than the harness's own `msg.count` op) keeps the direct allowlisted run, so the CLI
/// is asked with the configured args, as on dev. The stub answers 3 only to `--json`; the op's fixed argv would read 0.
#[test]
fn child_gate_native_count_honours_a_non_default_configured_probe() {
    let cfg =
        "var cfg0 = ah.cfg;\nah.cfg = function (k) { return k === 'devswarm_gates.cg_probe_args' ? ['workspace', 'message-count', '--json'] : cfg0(k); };\n";
    let w = World::new("native-configured");
    let dir = w.stub_dir("configured", "if [ \"$3\" = \"--json\" ]; then printf '{\"count\":3}'; else printf '{\"count\":0}'; fi");
    w.fixture(cfg);
    let out = w.child_stop_path(&dir, &[]);
    assert_eq!(native_verdict(&w, &out), "unread", "the configured args ran: {out}");
    // the shipped config still goes through the op (same stub, default args: the op's own argv)
    let w = World::new("native-default");
    let dir = w.stub_dir("default", "if [ \"$3\" = \"--json\" ]; then printf '{\"count\":3}'; else printf '{\"count\":0}'; fi");
    let out = w.child_stop_path(&dir, &[]);
    assert_eq!(native_verdict(&w, &out), "none", "{out}");
}

/// E (JS side): `ah.harness.run` sends -1 only when no `timeoutMs` number was given; 0, negative, NaN and Infinity all go as 0 (no time:
/// nothing starts), a positive number as itself. The host stub answers a count of 0 for t === 0, 3 for the absent ask and 5 for others.
#[test]
fn child_gate_harness_run_maps_timeout_ms_absent_vs_zero_consistently() {
    for (i, (ask, want)) in
        [("undefined", "unread"), ("0", "none"), ("-5", "none"), ("NaN", "none"), ("Infinity", "none"), ("250", "unread")].into_iter().enumerate()
    {
        let w = World::new(&format!("native-timeout-{i}"));
        let fx = format!(
            "ah.harness.name = function () {{ return 'other'; }};\nvar realRun = ah.harness.run;\nah.harness.run = function (op, args, opts) {{ return realRun(op, args, {ask} === undefined ? {{}} : {{ timeoutMs: {ask} }}); }};\nahHost.harnessRun = function (op, args, t, b) {{ var n = t === 0 ? 0 : t === -1 ? 3 : 5; return JSON.stringify({{ served: true, ok: true, rows: [{{ count: n }}], error: '', absent: false, ran: true, raw: '', status: 0, truncated: false, killed: false, harness: 'other' }}); }};\n"
        );
        let out = w.child_stop_with(&fx, Some((r#"{"count":9}"#, 0)));
        assert_eq!(native_verdict(&w, &out), want, "timeoutMs {ask}: {out}");
    }
}

/// The probe runs by the ABSOLUTE file the gate's own (dev) PATH search found, never by a second search on the engine side: the gate's
/// search variable is pointed at one directory (count 3) while the request PATH the engine sees holds another (count 0). Only running the
/// gate's file reads "unread", through the harness's msg.count op (shipped config) and through the direct ah.exec (a configured probe).
#[test]
fn child_gate_runs_the_probe_by_the_absolute_path_its_own_search_found() {
    let configured =
        "var cfg0 = ah.cfg;\nah.cfg = function (k) { return k === 'devswarm_gates.cg_probe_args' ? ['workspace', 'message-count', '--json'] : cfg0(k); };\n";
    for (i, extra) in ["", configured].into_iter().enumerate() {
        let w = World::new(&format!("native-abs-{i}"));
        let gate = w.stub_dir("gate", "printf '{\"count\":3}'");
        let engine = w.stub_dir("engine", "printf '{\"count\":0}'");
        w.fixture(&format!("var envGet0 = ah.env.get;\nah.env.get = function (k) {{ return k === 'PATH' ? '{gate}' : envGet0(k); }};\n{extra}"));
        let out = w.child_stop_path(&engine, &[]);
        assert_eq!(native_verdict(&w, &out), "unread", "case {i}: the file the gate's search found ran, not the request PATH's: {out}");
    }
}

/// dev's verdicts of the gate's PATH search, unchanged: a directory named like the probe before a runnable one is unknown (the search
/// ends there), a clean miss is absent (nothing native to wait for), a runnable probe gives its count.
#[test]
fn child_gate_path_search_verdicts_match_dev() {
    let w = World::new("native-dev-dir");
    let dir = w.home.join("stub-dirprobe");
    std::fs::create_dir_all(dir.join("hivecontrol")).unwrap();
    let path = format!("{}:{}", dir.display(), w.stub_dir("after-dir", "printf '{\"count\":3}'"));
    let out = w.child_stop_path(&path, &[]);
    assert_eq!(native_verdict(&w, &out), "unknown", "a directory before the probe: {out}");
    let w = World::new("native-dev-miss");
    let empty = w.home.join("stub-empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = w.child_stop_path(&empty.display().to_string(), &[]);
    assert_eq!(native_verdict(&w, &out), "none", "a clean miss is absent: {out}");
    let w = World::new("native-dev-run");
    let out = w.child_stop_path(&w.stub_dir("runnable", "printf '{\"count\":3}'"), &[]);
    assert_eq!(native_verdict(&w, &out), "unread", "a runnable probe gives its count: {out}");
}

/// When the harness path did not run the probe (the op refused, e.g. an edited unreviewed harness file), the gate falls back to dev's own
/// direct path: the probe by bare name. A killed or timed-out run stays unknown.
#[test]
fn child_gate_native_count_falls_back_to_dev_direct_probe_when_the_harness_did_not_run_it() {
    for (i, (killed, want)) in [(false, "unread"), (true, "unknown")].into_iter().enumerate() {
        let w = World::new(&format!("native-fallback-{i}"));
        let dir = w.stub_dir("fallback", "printf '{\"count\":3}'");
        w.fixture(&format!(
            "ahHost.harnessRun = function () {{ return JSON.stringify({{ served: {s}, ok: false, rows: [], error: 'refused', absent: false, ran: false, raw: '', status: 0, truncated: false, killed: {killed}, harness: 'devswarm' }}); }};\n",
            s = !killed
        ));
        let out = w.child_stop_path(&dir, &[]);
        assert_eq!(native_verdict(&w, &out), want, "harness refused, killed={killed}: {out}");
    }
}

/// A first non-executable `hivecontrol` regular file before an executable one: dev ran the probe by bare name (execvp skips the first)
/// and got the count; the harness refuses the first file, so the gate falls back to the same bare-name run.
#[test]
fn child_gate_native_count_skips_a_non_executable_first_hivecontrol_as_dev_did() {
    let w = World::new("native-nonexec-first");
    let first = w.home.join("stub-nonexec");
    std::fs::create_dir_all(&first).unwrap();
    let f = first.join("hivecontrol");
    std::fs::write(&f, "#!/bin/sh\nprintf '{\"count\":0}'\n").unwrap();
    std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
    let path = format!("{}:{}", first.display(), w.stub_dir("exec-second", "printf '{\"count\":3}'"));
    let out = w.child_stop_path(&path, &[]);
    assert_eq!(native_verdict(&w, &out), "unread", "the later executable probe answered, as on dev: {out}");
}

/// The row limit the shipped Orca adapter sends with `op`.
fn orca_limit(op: &str) -> usize {
    let file = std::fs::read_to_string(crate::common::plugin_root().join("engine/defaults/harness/orca.toml")).unwrap();
    let doc: toml::Table = toml::from_str(&file).unwrap();
    usize::try_from(doc["ops"][op]["defaults"]["limit"].as_integer().unwrap()).unwrap()
}

/// The child gate's Stop under the real shipped Orca adapter: the host role lookup is a fixture and the CLI a stub that serves the mailbox
/// `address` in one `mode`. The stub also answers the gate's lookups of a report sent by Orca mail (devswarm_gates.sw_orca_mail): the child,
/// its parent workspace and no mail between them, so the report is owed; in mode `down` every call fails. `identity` is the session's own
/// variable. Returns the answer and the CLI calls made.
fn orca_child_stop(w: &World, identity: (&str, &str), address: &str, mode: &str) -> (String, Vec<String>) {
    use std::os::unix::fs::PermissionsExt;
    // the lookups share one time budget: raised, so a loaded host cannot turn "no report" into an unknown answer
    w.fixture(
        "ah.harness.cached = function () { return {cold:false, role:'child', identity:{workspace_id:'child'}, workspaceId:'child'}; };\n\
         var cfgNum = ah.cfgNum; ah.cfgNum = function (key) { return key === 'devswarm_gates.cg_orca_mail_budget_ms' ? 20000 : cfgNum(key); };",
    );
    if !w.home.join(".anti-hall/devswarm/workspaces/child.json").exists() {
        w.write(".anti-hall/devswarm/workspaces/child.json", json!({}));
    }
    let (bin, log, page) = (w.home.join("orca"), w.home.join("calls"), w.home.join("page.json"));
    let (limit, log_limit) = (orca_limit("msg.inbox"), orca_limit("msg.log"));
    let rows = match mode {
        "unread" => vec![json!({"handled": false})],
        "read" => vec![json!({"handled": true})],
        "many" | "old" => (0..150).map(|i| json!({"handled": !(mode == "old" && i == 149)})).collect(),
        "full" => vec![json!({"handled": true}); limit],
        "unmarked" => vec![json!({"id": "m1"})],
        _ => vec![],
    };
    std::fs::write(&page, json!({"ok": true, "result": {"messages": rows}}).to_string()).unwrap();
    let ok = |result: Value| json!({"ok": true, "result": result}).to_string();
    let agents =
        ok(json!({"agents": [{"orcaSessionId": "child-chat", "worktreeId": "repo::/child"}, {"orcaSessionId": "parent-chat", "worktreeId": "repo::/main"}]}));
    let terminals = ok(json!({"terminals": [{"handle": "terminal", "worktreeId": "repo::/child"}]}));
    let worktree = ok(json!({"worktree": {"id": "repo::/child", "isMainWorktree": false, "parentWorktreeId": "repo::/main", "lineage": null}}));
    ah_engine::discard::harmless(std::fs::remove_file(&log)); // keep: each Stop logs its own calls
    std::fs::write(
        &bin,
        format!(
            r#"#!/bin/sh
echo "$*" >> '{}'
[ '{mode}' = down ] && exit 1
case "$*" in
  'agent list --json') echo '{agents}';;
  'terminal list --json') echo '{terminals}';;
  'worktree show --worktree repo::/child --json') echo '{worktree}';;
  'orchestration inbox --limit {log_limit} --full --json') echo '{{"ok":true,"result":{{"messages":[]}}}}';;
  'orchestration inbox --terminal {address} --limit {limit} --json')
    [ '{mode}' = failed ] && exit 1
    /bin/cat '{}';;
  'orchestration inbox --terminal '*)
    echo '{{"ok":true,"result":{{"messages":[]}}}}';;
  'orchestration check --peek --terminal {address} --json')
    case '{mode}' in empty|read|many|full) exit 1;; esac
    echo '{{"ok":true,"result":{{"messages":[]}}}}';;
  *) exit 2;;
esac
"#,
            log.display(),
            page.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let p = json!({"hook_event_name":"Stop","session_id":"parent","cwd":w.home});
    let out = w.check("devswarm-child-gate", p, &[identity, ("ORCA_CLI_COMMAND", bin.to_str().unwrap())]);
    let calls = std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect();
    (out, calls)
}

/// A terminal is addressed by its handle, a chat by its prefixed session id: the stub answers any other address (a bare session id) with
/// an empty listing, as Orca does, so an unread chat row passes only when the prefix is there. A chat's failed listing is unknown.
/// A page shorter than the row limit with every row handled is the whole mailbox: no unread mail and no peek, which may be refused. A full
/// page, or a row with no read mark, proves nothing and is peeked (the stub refuses the peek of the full page: unknown, never 0).
/// No report was sent, so the four lookups of a report by Orca mail come first, once each (devswarm_gates.sw_orca_mail).
#[test]
fn harness_orca_child_checks_its_inbox_then_uses_the_old_peek_on_failure() {
    let terminal = (("ORCA_TERMINAL_HANDLE", "terminal"), "terminal");
    let chat = (("ORCA_AGENT_SESSION_ID", "child-chat"), "orca_session_id:child-chat");
    for ((identity, address), mode, fallback, verdict) in [
        (terminal, "unread", false, "unread"),
        (terminal, "empty", false, "none"),
        (terminal, "read", false, "none"),
        (terminal, "many", false, "none"),
        (terminal, "old", false, "unread"),
        (terminal, "full", true, "unknown"),
        (terminal, "unmarked", true, "none"),
        (terminal, "failed", true, "none"),
        (chat, "unread", false, "unread"),
        (chat, "empty", false, "none"),
        (chat, "read", false, "none"),
        (chat, "many", false, "none"),
        (chat, "old", false, "unread"),
        (chat, "full", true, "unknown"),
        (chat, "failed", false, "unknown"),
    ] {
        let w = World::new(&format!("orca-inbox-{}-{mode}", identity.0));
        let (out, calls) = orca_child_stop(&w, identity, address, mode);
        let mut expected = vec![
            "agent list --json".to_string(),
            "terminal list --json".to_string(),
            "worktree show --worktree repo::/child --json".to_string(),
            format!("orchestration inbox --limit {} --full --json", orca_limit("msg.log")),
            format!("orchestration inbox --terminal {address} --limit {} --json", orca_limit("msg.inbox")),
        ];
        if fallback {
            expected.push(format!("orchestration check --peek --terminal {address} --json"));
        }
        assert_eq!(calls, expected, "{address} {mode}: {out}");
        assert_eq!(native_verdict(&w, &out), verdict, "{address} {mode}: {out}");
    }
}

/// An Orca session with neither a terminal handle nor a session id has no address: nothing is listed and the count is unknown, never 0.
#[test]
fn harness_orca_child_with_no_identity_stays_unknown() {
    let w = World::new("orca-inbox-nobody");
    let (out, calls) = orca_child_stop(&w, ("ORCA_STRUCTURED_SESSION", "1"), "nobody", "empty");
    assert!(calls.is_empty(), "no address, no call: {calls:?}");
    assert_eq!(native_verdict(&w, &out), "unknown", "{out}");
    let details = std::fs::read_to_string(w.home.join(".anti-hall/block-details/devswarm-child-gate-parent.md")).unwrap();
    assert!(details.contains("orca") && !details.contains("hivecontrol"), "{details}");
}

fn child_gate_details(w: &World) -> String {
    std::fs::read_to_string(w.home.join(".anti-hall/block-details/devswarm-child-gate-parent.md")).unwrap()
}

/// T-1169: `mesh inbox pull` only copies native Orca mail, so the block names the one command that clears it, with the session's own
/// address filled in (the bare form the host-command guard accepts). Mesh mail keeps the mesh commands beside it, and a session with no
/// address keeps the mesh pull.
#[test]
fn harness_orca_child_block_names_the_check_that_clears_its_own_native_mail() {
    let terminal = (("ORCA_TERMINAL_HANDLE", "terminal"), "terminal");
    let chat = (("ORCA_AGENT_SESSION_ID", "child-chat"), "orca_session_id:child-chat");
    let clear = |address: &str| format!("run `orca orchestration check --terminal {address} --json --full` by itself (no pipe, redirect or variable)");
    for (identity, address) in [terminal, chat] {
        let w = World::new(&format!("orca-remedy-{}", identity.0));
        orca_child_stop(&w, identity, address, "unread");
        let details = child_gate_details(&w);
        assert!(details.contains(&clear(address)) && !details.contains("inbox pull"), "native mail only: {details}");
    }
    // mesh mail: its own commands stay, the native check beside them
    let w = World::new("orca-remedy-mesh");
    w.write("inbox.ndjson", json!({"id":"m1","text":"mesh mail"}));
    w.write("cursor", json!(0));
    w.write(".anti-hall/devswarm/workspaces/child.json", json!({"id":"child","inboxPath":w.home.join("inbox.ndjson"),"cursorPath":w.home.join("cursor")}));
    orca_child_stop(&w, chat.0, chat.1, "empty");
    let details = child_gate_details(&w);
    assert!(details.contains("inbox pull child") && details.contains("inbox ack child") && details.contains(&clear(chat.1)), "mesh mail: {details}");
    // the listing failed: the same command, not a pull that cannot clear anything
    let w = World::new("orca-remedy-unknown");
    orca_child_stop(&w, chat.0, chat.1, "failed");
    let details = child_gate_details(&w);
    assert!(details.contains("NATIVE unread count is UNKNOWN") && details.contains("--terminal orca_session_id:child-chat --json --full"), "{details}");
    // no address: no check can be named
    let w = World::new("orca-remedy-nobody");
    orca_child_stop(&w, ("ORCA_STRUCTURED_SESSION", "1"), "nobody", "empty");
    let details = child_gate_details(&w);
    assert!(details.contains("inbox pull child") && !details.contains("orchestration check"), "{details}");
}

/// A failing inbox probe is said once, also beside a missing report: the second Stop names the report alone, in the headline and in the
/// text, and the third is let through (devswarm_gates.cg_native_unknown_cap 1, cg_max_blocks 2). When every host call fails, whether a report
/// was mailed is unknown too, and that never holds the report duty: only the unreadable inbox is named, once.
#[test]
fn harness_orca_child_block_names_only_the_duties_with_budget_left() {
    let w = World::new("orca-spent-duty");
    let stop = || orca_child_stop(&w, ("ORCA_AGENT_SESSION_ID", "child-chat"), "orca_session_id:child-chat", "failed").0;
    let first = stop();
    assert!(first.contains("no heartbeat or report sent; inbox state unreadable"), "{first}");
    assert!(child_gate_details(&w).contains("NATIVE unread count is UNKNOWN"));
    let second = stop();
    assert!(second.contains("no heartbeat or report sent") && !second.contains("inbox state unreadable"), "{second}");
    let details = child_gate_details(&w);
    assert!(details.contains("Heartbeat: before you stop") && !details.contains("NATIVE unread count is UNKNOWN"), "{details}");
    let third = stop();
    assert!(!third.contains("decision"), "both budgets are spent: {third}");

    let w = World::new("orca-host-down");
    let stop = || orca_child_stop(&w, ("ORCA_AGENT_SESSION_ID", "child-chat"), "orca_session_id:child-chat", "down");
    let (first, calls) = stop();
    assert!(first.contains("workspace duty unfinished: inbox state unreadable."), "{first}");
    let inbox = format!("orchestration inbox --terminal orca_session_id:child-chat --limit {} --json", orca_limit("msg.inbox"));
    assert_eq!(calls, ["agent list --json", inbox.as_str()], "the first failed lookup ends the lookups");
    let second = stop().0;
    assert!(!second.contains("decision"), "an unknown report is not owed: {second}");
}
