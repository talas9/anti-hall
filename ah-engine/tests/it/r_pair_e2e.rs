//! R-pair (`task-pair-guard`, switch `guards.pairRule`, GH #589) through the real dispatcher (`ah-engine hook --event <Event> --host claude`):
//! real hook payloads in, the real output text out. The switch defaults to on; a test says off with `ANTIHALL_PAIR_RULE=0`. The engine's other
//! checks run too, so a test asks whether the R-pair text is in the output, never whether the output is empty.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::common;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// The guard's visible name in a message prefix (`guardkit.plain_names` has no entry for it, so the id with spaces).
const GUARD: &str = "task pair guard";

struct World {
    dir: PathBuf,
    /// Set by a test to force the spawn-by-task-id switch off (`ANTIHALL_PAIR_RULE_BY_TASK_ID=0`); it defaults to on.
    by_id_off: std::cell::Cell<bool>,
    /// Set by a test to say the session's named task list (`CLAUDE_CODE_TASK_LIST_ID`) in the hook's environment.
    list_id: std::cell::RefCell<Option<String>>,
    /// The PostToolUse advisory switch (`guards.pairRulePostAdvisory`, default off, GH #794): the tests that look at the advisory turn it on;
    /// `None` leaves the setting at its default.
    post_adv: std::cell::Cell<Option<bool>>,
    /// Extra environment variables of the hook call (a test turning one switch off).
    extra_env: std::cell::RefCell<Vec<(String, String)>>,
    /// Run with the plugin exactly as shipped (host mode `note`, off on Orca) instead of the block copy the hold tests use.
    stock: std::cell::Cell<bool>,
}

impl World {
    fn new(name: &str) -> World {
        let dir = crate::common::testtmp::path(format!("ah-rpair-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        std::fs::create_dir_all(dir.join("proj/.git")).unwrap();
        World {
            dir,
            by_id_off: std::cell::Cell::new(false),
            list_id: std::cell::RefCell::new(None),
            post_adv: std::cell::Cell::new(Some(true)),
            extra_env: std::cell::RefCell::new(Vec::new()),
            stock: std::cell::Cell::new(false),
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    /// One `hook --event <event> --host <host>` call with `payload`; every other hook of the event is mapped to a successful no-op.
    /// Returns (exit code, stdout, stderr).
    fn hook(&self, event: &str, tool: &str, host: &str, payload: &serde_json::Value, on: bool) -> (i32, String, String) {
        let p = serde_json::json!({"hook_event_name": event, "tool_name": tool});
        let ids: Vec<String> =
            ah_engine::dispatch::table::select(host, event, &p, if tool.is_empty() { None } else { Some(tool) }).into_iter().map(|e| e.id).collect();
        let map: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
        let map_path = self.path("map.json");
        std::fs::write(&map_path, serde_json::json!({ event: map }).to_string()).unwrap();
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["hook", "--event", event, "--host", host]);
        if !tool.is_empty() {
            c.args(["--tool", tool]);
        }
        c.arg("--fallback-map")
            .arg(&map_path)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.path("home"))
            .env("AH_ENGINE_DIR", self.path("state"))
            .env("AH_ENGINE_VERSION", "rpair-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .env("AH_ENGINE_PLUGIN_ROOT", if self.stock.get() { crate::common::plugin_root() } else { crate::common::plugin_root_block() })
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // the switch defaults to on: an "off" case forces it off explicitly
        c.env("ANTIHALL_PAIR_RULE", if on { "1" } else { "0" });
        // a spawn that is accepted is recorded by the spawn ceiling: lift it so a long table of accepted spawns is not stopped by it
        c.env("ANTIHALL_MAX_CONCURRENT_AGENTS", "0");
        if let Some(id) = self.list_id.borrow().as_ref() {
            c.env("CLAUDE_CODE_TASK_LIST_ID", id);
        }
        if self.by_id_off.get() {
            c.env("ANTIHALL_PAIR_RULE_BY_TASK_ID", "0");
        }
        if let Some(on) = self.post_adv.get() {
            c.env("ANTIHALL_PAIR_RULE_POST_ADVISORY", if on { "1" } else { "0" });
        }
        for (k, v) in self.extra_env.borrow().iter() {
            c.env(k, v);
        }
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
    }

    /// The tracker's proof that the agents of `transcript(.., agents)` are live: a fresh subagent transcript each and a retained tracker row
    /// for it (agent `i` of the transcript has the id `a{i+1:015x}` and the tracker name = its description). Without it the liveness is unknown.
    fn track(&self, descriptions: &[&str]) {
        let home = self.path("home");
        let mut st = ah_engine::agents::State::default();
        for (i, d) in descriptions.iter().enumerate() {
            let id = format!("a{:015x}", i + 1);
            let rel = format!(".claude/projects/p/s1/subagents/agent-{id}.jsonl");
            std::fs::create_dir_all(home.join(&rel).parent().unwrap()).unwrap();
            std::fs::write(
                home.join(&rel),
                format!("{}\n", serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "working"}]}})),
            )
            .unwrap();
            let a = ah_engine::agents::Agent {
                id: id.clone(),
                kind: "subagent".into(),
                parent: "s1".into(),
                name: (*d).into(),
                cwd: home.to_string_lossy().into_owned(),
                path: home.join(rel).to_string_lossy().into_owned(),
                ..Default::default()
            };
            st.agents.insert(id, a);
        }
        std::fs::create_dir_all(home.join(".anti-hall/agent-tracker")).unwrap();
        std::fs::write(home.join(".anti-hall/agent-tracker/state.json"), serde_json::to_string(&st).unwrap()).unwrap();
    }

    /// An `Agent` PreToolUse payload; `name` None leaves the field out.
    fn pre(&self, name: Option<&str>, on: bool) -> (i32, String, String) {
        let mut input = serde_json::json!({"description": "port the wake", "prompt": "do it", "run_in_background": true});
        if let Some(n) = name {
            input["name"] = n.into();
        }
        let p = serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": self.path("proj"), "tool_name": "Agent", "tool_input": input});
        self.hook("PreToolUse", "Agent", "claude", &p, on)
    }

    /// A PostToolUse payload of an `Agent` call named `name` over the transcript `t` (written first).
    fn post(&self, name: &str, t: &str, on: bool) -> (i32, String, String) {
        self.post_desc(name, "port the wake", t, on)
    }

    /// Like [`World::post`] with the spawn's description given.
    fn post_desc(&self, name: &str, description: &str, t: &str, on: bool) -> (i32, String, String) {
        std::fs::write(self.path("t.jsonl"), t).unwrap();
        let p = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "s1", "cwd": self.path("proj"), "transcript_path": self.path("t.jsonl"),
            "tool_name": "Agent", "tool_input": {"description": description, "prompt": "do it", "name": name, "run_in_background": true},
            "tool_response": {"status": "async_launched", "agentId": "a000000000000001"}});
        self.hook("PostToolUse", "Agent", "claude", &p, on)
    }

    /// A Stop payload over the transcript `t` (written first); `extra` fields are merged into the payload.
    fn stop(&self, t: &str, on: bool, extra: serde_json::Value) -> (i32, String, String) {
        std::fs::write(self.path("t.jsonl"), t).unwrap();
        let mut p = serde_json::json!({"hook_event_name": "Stop", "session_id": "s1", "cwd": self.path("proj"), "transcript_path": self.path("t.jsonl")});
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            p[k] = v;
        }
        self.hook("Stop", "", "claude", &p, on)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        common::reap(&self.path("state"), || {}); // a daemon a hook call started never outlives the test
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

/// One task of a transcript.
struct T {
    id: u32,
    status: &'static str,
    owner: Option<&'static str>,
}

/// A transcript holding `tasks` (created, then set to their status/owner) and one background `Agent` launch per `(description, name)` of
/// `agents` that never finishes, so the scan shows it running.
fn transcript(tasks: &[T], agents: &[(&str, Option<&str>)]) -> String {
    use serde_json::json;
    let ts = "2999-01-01T00:00:00.000Z";
    let mut out = String::new();
    for t in tasks {
        let n = t.id;
        let create = json!({"type": "assistant", "message": {"id": format!("m{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("c{n}"), "name": "TaskCreate", "input": {"subject": format!("[P1] task {n}"), "description": ""}}]}, "timestamp": ts});
        let result = json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("c{n}"), "content": format!("Task #{n} created successfully: task {n}")}]}, "timestamp": ts});
        let mut input = json!({"taskId": n.to_string(), "status": t.status});
        if let Some(o) = t.owner {
            input["owner"] = json!(o);
        }
        let update = json!({"type": "assistant", "message": {"id": format!("u{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("t{n}"), "name": "TaskUpdate", "input": input}]}, "timestamp": ts});
        out.push_str(&format!("{create}\n{result}\n{update}\n"));
    }
    for (i, (description, name)) in agents.iter().enumerate() {
        let agent = format!("a{:015x}", i + 1);
        let mut input = json!({"description": description, "prompt": "p", "run_in_background": true});
        if let Some(n) = name {
            input["name"] = json!(n);
        }
        let launch = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": format!("toolu_ag{i}"), "name": "Agent", "input": input}]}, "timestamp": ts});
        let text = format!(
            "Async agent launched successfully. (internal metadata)\nagentId: {agent} (internal ID)\nThe agent is working in the background.\noutput_file: /tmp/x/{agent}.output\n"
        );
        let res = json!({"type": "user", "message": {"role": "user", "content": [{"tool_use_id": format!("toolu_ag{i}"), "type": "tool_result", "content": [{"type": "text", "text": text}]}]}, "timestamp": ts});
        out.push_str(&format!("{launch}\n{res}\n"));
    }
    out
}

fn task(id: u32, status: &'static str, owner: Option<&'static str>) -> T {
    T { id, status, owner }
}

/// The R-pair text is in the output (stdout or stderr).
fn pair_text(o: &(i32, String, String)) -> bool {
    o.1.contains(GUARD) || o.2.contains(GUARD)
}

#[test]
fn pre_unnamed_spawn_is_denied() {
    let w = World::new("pre-deny");
    for name in [None, Some(""), Some("  "), Some("x")] {
        let o = w.pre(name, true);
        assert_eq!(o.0, 2, "{name:?}: the spawn is denied: {o:?}");
        assert!(o.1.contains(GUARD) && o.1.contains("has no name"), "{name:?}: names the fact: {o:?}");
        assert!(o.1.contains("add name: \\\"<short-name>\\\" to the Agent call"), "{name:?}: names the step that clears it: {o:?}");
    }
}

#[test]
fn pre_named_spawn_is_allowed() {
    let w = World::new("pre-ok");
    let o = w.pre(Some("wake-worker"), true);
    assert!(!pair_text(&o), "a named spawn is not R-pair's: {o:?}");
    assert_ne!(o.0, 2, "{o:?}");
}

#[test]
fn pre_switch_off_is_silent_and_counts_unnamed() {
    // the counter is checked in script::tests (pair_rule_counters); here the end to end answer: nothing is printed
    let w = World::new("pre-off");
    let o = w.pre(None, false);
    assert!(!pair_text(&o), "switch off: nothing printed: {o:?}");
    assert_ne!(o.0, 2, "{o:?}");
}

#[test]
fn post_unpaired_named_agent_gets_the_pair_advisory() {
    let w = World::new("post-unpaired");
    let t = transcript(&[task(1, "in_progress", None), task(2, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.post("wake-worker", &t, true);
    assert!(o.1.contains(GUARD) && o.1.contains("agent \\\"wake-worker\\\" is running but no open task names it as owner"), "{o:?}");
    assert!(o.1.contains("owner=\\\"wake-worker\\\""), "names the step: {o:?}");
    let off = w.post("wake-worker", &t, false);
    assert!(!pair_text(&off), "switch off: silent: {off:?}");
}

#[test]
fn post_paired_agent_is_silent() {
    let w = World::new("post-paired");
    let t = transcript(&[task(1, "in_progress", Some("Wake-Worker"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.post("wake-worker", &t, true);
    assert!(!pair_text(&o), "an open task owned by the name (case-insensitive) pairs it: {o:?}");
}

#[test]
fn stop_live_named_agent_without_task_blocks_and_names_it() {
    let w = World::new("stop-f2");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains(GUARD) && o.1.contains("agent \\\"wake-worker\\\" owns no task"), "names the agent: {o:?}");
    assert!(
        o.1.contains("Create a task naming the agent, then TaskUpdate owner=its name"),
        "names the step that gives the agent a task, on the visible line: {o:?}"
    );
    assert!(!o.1.contains("follow the saved instructions"), "the step is short enough to be shown, not replaced by a pointer: {o:?}");
}

/// GH #1331: an agent short of a task because the task window refused its TaskCreate (a failed save; the stamp names the agent) is not held on
/// `owns no task`, but ONLY that agent and ONLY on the next Stop: another agent still holds it, the stamp is consumed by that Stop, an old
/// stamp is ignored, and the switch off holds the Stop again.
#[test]
fn stop_after_a_refused_create_is_not_held_on_that_agents_owns_no_task() {
    let w = World::new("stop-refused");
    w.track(&["port the wake", "scan the logs"]);
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker")), ("scan the logs", Some("log-worker"))]);
    let stamp = w.path("home/.anti-hall/task-window/s1.refused");
    std::fs::create_dir_all(stamp.parent().unwrap()).unwrap();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let write = |agent: &str, at: u128| std::fs::write(&stamp, serde_json::json!({"at": at as u64, "agent": agent}).to_string()).unwrap();
    write("wake-worker", now_ms);
    let fresh = w.stop(&t, true, serde_json::json!({}));
    assert!(
        fresh.1.contains("agent \\\"log-worker\\\" owns no task") && !fresh.1.contains("wake-worker\\\" owns no task"),
        "only the refused agent is exempt: {fresh:?}"
    );
    assert!(!stamp.exists(), "the Stop consumed the stamp");
    let again = w.stop(&t, true, serde_json::json!({}));
    assert!(again.1.contains("wake-worker\\\" owns no task"), "the exemption covered one Stop only: {again:?}");
    write("wake-worker", 1);
    let old = w.stop(&t, true, serde_json::json!({}));
    assert!(old.1.contains("wake-worker\\\" owns no task"), "an old stamp is ignored: {old:?}");
    write("wake-worker", now_ms);
    w.extra_env.borrow_mut().push(("ANTIHALL_PAIR_RULE_REFUSED_CREATE".into(), "0".into()));
    let off = w.stop(&t, true, serde_json::json!({}));
    assert!(off.1.contains("wake-worker\\\" owns no task"), "switch off: the refusal is not considered: {off:?}");
}

#[test]
fn stop_task_owned_by_description_asks_for_the_launch_name() {
    let w = World::new("stop-f3");
    w.track(&["port the wake"]);
    let t = transcript(&[task(5, "in_progress", Some("port the wake"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(
        o.1.contains(GUARD) && o.1.contains("#5 owner \\\"port the wake\\\" -> \\\"wake-worker\\\""),
        "names the task, its owner and the launch name: {o:?}"
    );
    assert!(!o.1.contains(" no task"), "the agent is attended by that task, so no F2 item: {o:?}");
}

#[test]
fn stop_all_paired_allows() {
    let w = World::new("stop-clean");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("wake-worker"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(!pair_text(&o), "every live named agent owns an open task: {o:?}");
}

#[test]
fn stop_hook_active_allows() {
    let w = World::new("stop-active");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    assert!(pair_text(&w.stop(&t, true, serde_json::json!({}))), "the twin: without the flag the same Stop is blocked");
    let o = w.stop(&t, true, serde_json::json!({"stop_hook_active": true}));
    assert!(!pair_text(&o), "a Stop the host re-fires after a block is let through: {o:?}");
}

#[test]
fn unowned_open_task_is_left_to_task_guard() {
    let w = World::new("unowned");
    let t = transcript(&[task(1, "in_progress", None)], &[]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(!pair_text(&o), "an open task with no owner and no agent is task-guard's fact: {o:?}");
    let named_idle = transcript(&[task(2, "in_progress", Some("nobody"))], &[]);
    assert!(!pair_text(&w.stop(&named_idle, true, serde_json::json!({}))), "an owner that names no live agent is task-guard's too");
}

#[test]
fn subagent_payload_is_silent() {
    let w = World::new("subagent");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.stop(&t, true, serde_json::json!({"agent_id": "ag-1", "agent_type": "general-purpose"}));
    assert!(!pair_text(&o), "a worker's Stop is not R-pair's: {o:?}");
    let mut input = serde_json::json!({"description": "d", "prompt": "p"});
    input["name"] = "".into();
    let p = serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": w.path("proj"), "tool_name": "Agent", "tool_input": input, "agent_id": "ag-1"});
    let pre = w.hook("PreToolUse", "Agent", "claude", &p, true);
    assert!(!pair_text(&pre), "a worker's unnamed spawn is left to the nested-spawn guard: {pre:?}");
}

#[test]
fn codex_host_is_silent() {
    let w = World::new("codex");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    std::fs::write(w.path("t.jsonl"), &t).unwrap();
    let p = serde_json::json!({"hook_event_name": "Stop", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("t.jsonl"), "turn_id": "t-1", "model": "gpt-5"});
    let o = w.hook("Stop", "", "codex", &p, true);
    assert!(!pair_text(&o), "Codex has no owner field: {o:?}");
}

#[test]
fn switch_off_stop_is_silent_and_counts_observed() {
    // the counter is checked in script::tests (pair_rule_counters); here the end to end answer: nothing is printed
    let w = World::new("stop-off");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.stop(&t, false, serde_json::json!({}));
    assert!(!pair_text(&o), "switch off: nothing printed: {o:?}");
}

#[test]
fn stop_pending_task_owned_by_description_is_not_a_bypass() {
    // review fix: a loose description match used to suppress F2 while F3 only reads in-progress tasks, so a pending task escaped both
    let w = World::new("stop-pending-loose");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "pending", Some("port the wake"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains(GUARD) && o.1.contains("agent \\\"wake-worker\\\" owns no task"), "the pending task does not pair the agent: {o:?}");
    let off = w.stop(&t, false, serde_json::json!({}));
    assert!(!pair_text(&off), "switch off: nothing printed: {off:?}");
}

#[test]
fn stop_agent_named_main_pairs_with_the_task_owned_main() {
    // review fix: the coordinator-owner filter ran before the exact pairing, so an agent literally named "main" was reported unpaired
    let w = World::new("stop-main");
    w.track(&["port the wake"]);
    let t = transcript(&[task(1, "in_progress", Some("main"))], &[("port the wake", Some("main"))]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(!pair_text(&o), "owner main equals the launch name main: {o:?}");
}

#[test]
fn post_unreadable_transcript_is_suppressed() {
    // review fix: no task store and no readable transcript is missing evidence, not "no open task names the agent"
    let w = World::new("post-unreadable");
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    let twin = w.post("wake-worker", &t, true);
    assert!(pair_text(&twin), "the twin: a readable transcript with no owner match gets the advisory: {twin:?}");
    let p = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("missing.jsonl"),
        "tool_name": "Agent", "tool_input": {"description": "port the wake", "prompt": "do it", "name": "wake-worker", "run_in_background": true},
        "tool_response": {"status": "async_launched", "agentId": "a000000000000001"}});
    let o = w.hook("PostToolUse", "Agent", "claude", &p, true);
    assert!(!pair_text(&o), "an unreadable transcript is missing evidence: {o:?}");
}

#[test]
fn stop_two_live_agents_with_one_name_pair_with_two_tasks_of_that_owner() {
    // class fix: pairing is by name as a multiset; the second agent of a name used to be reported as owning no task, a block that
    // setting the owner to "worker" (what the task already had) could not clear
    let w = World::new("stop-dup-names");
    w.track(&["first job", "second job"]);
    let agents = [("first job", Some("worker")), ("second job", Some("worker"))];
    let two = transcript(&[task(1, "in_progress", Some("worker")), task(2, "in_progress", Some("worker"))], &agents);
    let o = w.stop(&two, true, serde_json::json!({}));
    assert!(!pair_text(&o), "two tasks owned 'worker' pair with the two live agents named 'worker': {o:?}");
    // the twin: one task for two agents of the name leaves one agent without a task, and the block names a step that clears it
    let one = transcript(&[task(1, "in_progress", Some("worker"))], &agents);
    let o = w.stop(&one, true, serde_json::json!({}));
    assert!(o.1.contains(GUARD) && o.1.contains("1 of the agents named \\\"worker\\\" own no task"), "one agent is left without a task: {o:?}");
    assert!(o.1.contains("Create a task"), "a new task is what clears it (the one task already has that owner): {o:?}");
    let fixed = transcript(&[task(1, "in_progress", Some("worker")), task(2, "in_progress", Some("worker"))], &agents);
    assert!(!pair_text(&w.stop(&fixed, true, serde_json::json!({}))), "TaskCreate owner=worker clears it");
    // more tasks than agents of the name is not a pairing fact
    let surplus = transcript(&[task(1, "pending", Some("worker")), task(2, "pending", Some("worker")), task(3, "pending", Some("worker"))], &agents);
    assert!(!pair_text(&w.stop(&surplus, true, serde_json::json!({}))), "a surplus of tasks is not an unpaired agent");
}

#[test]
fn stop_three_agents_of_one_name_with_one_task_names_how_many_are_left() {
    let w = World::new("stop-dup-three");
    w.track(&["a job", "b job", "c job"]);
    let t = transcript(&[task(1, "in_progress", Some("worker"))], &[("a job", Some("worker")), ("b job", Some("worker")), ("c job", Some("worker"))]);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains("2 of the agents named \\\"worker\\\" own no task"), "{o:?}");
}

#[test]
fn stop_loose_owner_attends_the_surplus_agent_of_a_shared_name() {
    let w = World::new("stop-dup-loose");
    w.track(&["first job", "second job"]);
    let agents = [("first job", Some("worker")), ("second job", Some("worker"))];
    let t = transcript(&[task(1, "in_progress", Some("worker")), task(2, "in_progress", Some("second job"))], &agents);
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains("#2 owner \\\"second job\\\" -> \\\"worker\\\""), "the description owner is asked for the launch name: {o:?}");
    assert!(!o.1.contains(" no task"), "and it attends the second agent, so no agent item: {o:?}");
}

#[test]
fn stop_agent_names_that_are_object_keys_never_crash_the_guard() {
    // review finding: a plain-object name map threw on `__proto__` and `constructor` (a "guard could not run" notice instead of pairing, and the
    // same with the switch off, where the base prints nothing)
    for name in ["__proto__", "constructor"] {
        let w = World::new(&format!("stop-key-{name}"));
        w.track(&["job 1"]);
        let agents = [("job 1", Some(name))];
        let none = transcript(&[], &agents);
        let on = w.stop(&none, true, serde_json::json!({}));
        assert!(on.1.contains(GUARD) && on.1.contains(&format!("agent \\\"{name}\\\" owns no task")), "{name}: blocks and names the agent: {on:?}");
        assert!(!on.1.contains("could not run"), "{name}: the guard ran: {on:?}");
        let off = w.stop(&none, false, serde_json::json!({}));
        assert!(!off.1.contains("could not run") && !pair_text(&off), "{name}: switch off prints nothing: {off:?}");
        let owned = transcript(&[task(1, "in_progress", Some(if name == "constructor" { "constructor" } else { "__proto__" }))], &agents);
        let ok = w.stop(&owned, true, serde_json::json!({}));
        assert!(!pair_text(&ok) && !ok.1.contains("could not run"), "{name}: paired by its own name: {ok:?}");
        let ok_off = w.stop(&owned, false, serde_json::json!({}));
        assert!(!ok_off.1.contains("could not run"), "{name}: paired, switch off: {ok_off:?}");
        // the Post advisory compares names too
        let post = w.post(name, &none, true);
        assert!(!post.1.contains("could not run") && !post.2.contains("could not run"), "{name}: post ran: {post:?}");
    }
}

#[test]
fn stop_missing_task_slot_names_the_step_that_creates_the_task() {
    // review finding: one task owned 'reviewer-2' for two agents named 'reviewer-2' blocked with "TaskUpdate owner", which cannot clear it
    let w = World::new("stop-slot");
    w.track(&["job 1", "job 2"]);
    let agents = [("job 1", Some("reviewer-2")), ("job 2", Some("reviewer-2"))];
    let o = w.stop(&transcript(&[task(1, "in_progress", Some("reviewer-2"))], &agents), true, serde_json::json!({}));
    assert!(
        o.1.contains(GUARD) && o.1.contains("Create a task naming the agent, then TaskUpdate owner=its name"),
        "the visible block text says to create a task owned by the agent's full name: {o:?}"
    );
    assert!(o.1.contains("reviewer-2"), "the listed item names reviewer-2: {o:?}");
    assert!(!o.1.contains("TaskUpdate a task per listed agent"), "the old update-first instruction is gone: {o:?}");
    // switch off: the same input is the base (empty) output
    let off = w.stop(&transcript(&[task(1, "in_progress", Some("reviewer-2"))], &agents), false, serde_json::json!({}));
    assert!(!pair_text(&off) && off.1.is_empty(), "switch off equals base: {off:?}");
    // zero tasks and one live agent: same
    let w = World::new("stop-slot-zero");
    w.track(&["job 1"]);
    let o = w.stop(&transcript(&[], &[("job 1", Some("fresh-worker"))]), true, serde_json::json!({}));
    assert!(o.1.contains(GUARD) && o.1.contains("Create a task"), "{o:?}");
    // the step, done: a second task of the name clears it
    let w = World::new("stop-slot-done");
    w.track(&["job 1", "job 2"]);
    let done = transcript(&[task(1, "in_progress", Some("reviewer-2")), task(2, "in_progress", Some("reviewer-2"))], &agents);
    assert!(!pair_text(&w.stop(&done, true, serde_json::json!({}))), "the second task clears it");
}

#[test]
fn pre_a_name_of_control_characters_or_white_space_is_no_name() {
    // a name no task owner can ever equal (only control characters and white space) is an unnamed spawn, like a missing one
    let w = World::new("pre-ctl-name");
    for name in ["\u{1}\u{1}", "\t\t", "   ", "\n\n"] {
        let o = w.pre(Some(name), true);
        assert!(o.0 == 2 && (o.1.contains("has no name") || o.2.contains("has no name")), "{name:?} is denied as unnamed: {o:?}");
    }
    let o = w.pre(Some("wake\u{1}worker"), true);
    assert!(!pair_text(&o), "a name with a control character inside is still a name: {o:?}");
}

/// The saved details of the guard (its file name carries the session, which the check does not pass), concatenated.
fn saved_details(w: &World) -> String {
    let mut out = String::new();
    for e in std::fs::read_dir(w.path("home/.anti-hall/block-details")).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("task-pair-guard") {
            out.push_str(&std::fs::read_to_string(e.path()).unwrap_or_default());
        }
    }
    out
}

#[test]
fn stop_long_launch_name_is_never_the_cut_name_a_step_asks_for() {
    // review finding: the block asked for owner "delta-diagnostics-mainta…" (the visible line cuts a long name), and setting exactly that left Stop blocked
    let w = World::new("stop-long-name");
    let long = "delta-diagnostics-maintainer-omega";
    w.track(&["inspect module delta-diagnostics"]);
    let agents = [("inspect module delta-diagnostics", Some(long))];
    let o = w.stop(&transcript(&[task(1, "in_progress", Some("inspect module"))], &agents), true, serde_json::json!({}));
    assert!(o.1.contains(GUARD), "blocks: {o:?}");
    assert!(o.1.contains("saved details") && o.1.contains("details:"), "the step points at the whole name: {o:?}");
    assert!(!o.1.contains("owner=\\\"delta-diagnostics-mainta"), "no step carries the cut name: {o:?}");
    let saved = saved_details(&w);
    assert!(saved.contains(&format!("TaskUpdate #1 owner=\"{long}\"")), "the saved details hold the whole name in the step: {saved}");
    // the step, done with the name the saved details hold, clears it; the cut name as the owner would not
    let cut = w.stop(&transcript(&[task(1, "in_progress", Some("delta-diagnostics-mainta\u{2026}"))], &agents), true, serde_json::json!({}));
    assert!(pair_text(&cut), "the twin: the cut name is not the launch name: {cut:?}");
    let ok = w.stop(&transcript(&[task(1, "in_progress", Some(long))], &agents), true, serde_json::json!({}));
    assert!(!pair_text(&ok), "the whole name clears it: {ok:?}");
    // the same input with the switch off prints nothing
    let off = w.stop(&transcript(&[task(1, "in_progress", Some("inspect module"))], &agents), false, serde_json::json!({}));
    assert!(!pair_text(&off), "{off:?}");
}

#[test]
fn post_advisory_step_carries_the_whole_name_or_points_at_it() {
    let long = "delta-diagnostics-maintainer-omega";
    // a name the line shows whole: the step has it
    let w = World::new("post-name-exact");
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
    let o = w.post("wake-worker", &t, true);
    assert!(pair_text(&o) && o.1.contains("owner=\\\"wake-worker\\\""), "the step names the agent whole: {o:?}");
    assert!(!o.1.contains("details:"), "an exact name needs no pointer: {o:?}");
    // a long name: the step is the pointer, the saved details hold the whole name, and that name pairs
    let w = World::new("post-name-long");
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some(long))]);
    let o = w.post(long, &t, true);
    assert!(pair_text(&o) && o.1.contains("details:"), "the step points at the saved details: {o:?}");
    assert!(!o.1.contains("delta-diagnostics-maintainer-omega\\\"."), "{o:?}");
    assert!(saved_details(&w).contains(&format!("owner=\"{long}\"")), "the whole name is in the saved details: {}", saved_details(&w));
    let t = transcript(&[task(1, "in_progress", Some(long))], &[("port the wake", Some(long))]);
    assert!(!pair_text(&w.post(long, &t, true)), "the whole name pairs");
    // a name the message cleaning would change (a backtick): same
    let w = World::new("post-name-tick");
    let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake`worker"))]);
    let o = w.post("wake`worker", &t, true);
    assert!(pair_text(&o) && o.1.contains("details:"), "{o:?}");
    assert!(saved_details(&w).contains("owner=\"wake`worker\""), "{}", saved_details(&w));
}

// ---- an unnamed spawn paired by `#<task id>` in its description (guards.pairRuleByTaskId, task #401 / issue #595) ----

/// The task list of the by-id cases: #400 open, #401 completed, #402 open and owned by someone else, #403 pending.
fn by_id_tasks() -> String {
    transcript(&[task(400, "in_progress", None), task(401, "completed", None), task(402, "in_progress", Some("someone-else")), task(403, "pending", None)], &[])
}

impl World {
    /// An `Agent` PreToolUse payload with a given `name` (None leaves it out) and `description` (None leaves it out) over the transcript `t`
    /// (None: the payload carries no `transcript_path`).
    fn pre_ref(&self, name: Option<&str>, description: Option<&str>, t: Option<&str>) -> (i32, String, String) {
        let mut input = serde_json::json!({"prompt": "do it", "run_in_background": true, "subagent_type": "general-purpose"});
        if let Some(n) = name {
            input["name"] = n.into();
        }
        if let Some(d) = description {
            input["description"] = d.into();
        }
        let mut p =
            serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": self.path("proj"), "tool_name": "Agent", "tool_input": input});
        if let Some(t) = t {
            std::fs::write(self.path("t.jsonl"), t).unwrap();
            p["transcript_path"] = self.path("t.jsonl").to_string_lossy().into_owned().into();
        }
        self.hook("PreToolUse", "Agent", "claude", &p, true)
    }
}

fn denied(o: &(i32, String, String)) -> bool {
    o.0 == 2 && (o.1.contains("has no name") || o.2.contains("has no name"))
}

/// What the session offers as evidence for a by-id row.
#[derive(Clone, Copy, Debug)]
enum Ev {
    /// The transcript list (`by_id_tasks`), no task store.
    List,
    /// A transcript list, but the payload has no `transcript_path`.
    NoPath,
    /// `transcript_path` names a file that does not exist.
    MissingFile,
    /// An EMPTY task-store directory beside a transcript that lists #400 open: the existing directory is the list (empty), not the transcript.
    EmptyStore,
    /// A store directory with only an invalid file, beside the same transcript.
    BadStore,
    /// A valid store (#405 open) beside the same transcript (#400 open): the store is the list.
    Store,
    /// The live shape of #411: an EMPTY `session-s1` directory, the session's real tasks in the NAMED list `mylist` (#410 open unowned, #411 open
    /// owned by someone-else, #412 completed), `CLAUDE_CODE_TASK_LIST_ID=mylist` in the hook's environment, and a stale transcript (#400 open).
    NamedList,
    /// The same, but the named list directory is empty (the last task was deleted): the named directory is the list, so nothing is open.
    NamedEmpty,
    /// An empty `session-s1` directory with real tasks in a named directory the hook is NOT told about (no variable): never guessed.
    NamedUnannounced,
    /// The variable names a list whose directory does not exist, and `session-s1` holds #405 open: the session directory is the list.
    NamedMissing,
    /// The session's store directory (no named list) in which two files carry the id 420 (both open, unowned): which one is live is unknown.
    StoreDuplicate,
    /// The session's store directory in which #430 has a non-text owner (`7`), #431 the owner `null` and #432 an object owner.
    StoreOwnerKinds,
}

impl World {
    /// One by-id row: an unnamed spawn with `description` (None: no field) over the evidence `ev`.
    fn by_id_row(&self, description: Option<&str>, ev: Ev) -> (i32, String, String) {
        let store = self.path("home").join(".claude/tasks/s1");
        let named = self.path("home").join(".claude/tasks/mylist");
        ah_engine::discard::harmless(std::fs::remove_dir_all(&named));
        ah_engine::discard::harmless(std::fs::remove_dir_all(self.path("home").join(".claude/tasks/session-s1")));
        *self.list_id.borrow_mut() = None;
        let put = |dir: &std::path::Path, file: &str, json: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(file), json).unwrap();
        };
        let sess = self.path("home").join(".claude/tasks/session-s1");
        if matches!(ev, Ev::NamedList | Ev::NamedEmpty | Ev::NamedUnannounced | Ev::NamedMissing | Ev::StoreDuplicate | Ev::StoreOwnerKinds) {
            std::fs::create_dir_all(&sess).unwrap();
            if !matches!(ev, Ev::NamedUnannounced | Ev::StoreDuplicate | Ev::StoreOwnerKinds) {
                *self.list_id.borrow_mut() = Some("mylist".into());
            }
        }
        match ev {
            Ev::NamedList | Ev::NamedUnannounced => {
                put(&named, "410.json", r#"{"id":"410","subject":"a","status":"in_progress"}"#);
                put(&named, "411.json", r#"{"id":"411","subject":"b","status":"in_progress","owner":"someone-else"}"#);
                put(&named, "412.json", r#"{"id":"412","subject":"c","status":"completed"}"#);
            }
            Ev::NamedEmpty => std::fs::create_dir_all(&named).unwrap(),
            Ev::NamedMissing => put(&sess, "405.json", r#"{"id":"405","subject":"live","status":"in_progress"}"#),
            Ev::StoreDuplicate => {
                put(&sess, "420.json", r#"{"id":"420","subject":"a","status":"in_progress"}"#);
                put(&sess, "420-copy.json", r#"{"id":"420","subject":"a","status":"in_progress"}"#);
            }
            Ev::StoreOwnerKinds => {
                put(&sess, "430.json", r#"{"id":"430","subject":"a","status":"in_progress","owner":7}"#);
                put(&sess, "431.json", r#"{"id":"431","subject":"b","status":"in_progress","owner":null}"#);
                put(&sess, "432.json", r#"{"id":"432","subject":"c","status":"in_progress","owner":{"n":1}}"#);
            }
            _ => {}
        }
        match ev {
            Ev::EmptyStore => std::fs::create_dir_all(&store).unwrap(),
            Ev::BadStore => {
                std::fs::create_dir_all(&store).unwrap();
                std::fs::write(store.join("400.json"), "{bad").unwrap();
            }
            Ev::Store => {
                std::fs::create_dir_all(&store).unwrap();
                std::fs::write(store.join("405.json"), r#"{"id":"405","subject":"live","status":"in_progress"}"#).unwrap();
            }
            _ => ah_engine::discard::harmless(std::fs::remove_dir_all(&store)),
        }
        match ev {
            Ev::NoPath => self.pre_ref(None, description, None),
            Ev::MissingFile => {
                let mut input = serde_json::json!({"prompt": "p"});
                if let Some(d) = description {
                    input["description"] = d.into();
                }
                let p = serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": self.path("proj"),
                    "transcript_path": self.path("missing.jsonl"), "tool_name": "Agent", "tool_input": input});
                self.hook("PreToolUse", "Agent", "claude", &p, true)
            }
            _ => self.pre_ref(None, description, Some(&by_id_tasks())),
        }
    }
}

/// PRINCIPLE (the by-id path): allow ONLY on positive proof, every other branch denies (exit 2, counted). Proof = the description's LEADING
/// token is `#<digits>` read exactly (within pair_rule.description_scan_max, ending at white space, `:` or the end of the whole description),
/// the task list was read exactly (an existing task-store directory is the list, even empty; the transcript only when it is absent), and that
/// task is open and unowned. Rows below: every missing or ambiguous evidence row expects exit 2; the positive rows exit 0.
#[test]
fn r_pair_e2e_by_id_allows_only_on_positive_proof() {
    let w = World::new("byid-table");
    let long_ref = format!("{} #400", "x".repeat(50_000));
    let spaces = |n: usize| " ".repeat(n);
    // (description, evidence, accepted). The list: #400 open, #401 completed, #402 open owned by someone else, #403 pending.
    let table: Vec<(String, Ev, bool)> = vec![
        // positive proof
        ("#400 work".into(), Ev::List, true),
        ("#400: work".into(), Ev::List, true),
        ("  #400 work".into(), Ev::List, true),
        ("#400".into(), Ev::List, true),
        ("#400 gate probe".into(), Ev::List, true),
        ("#403 gate".into(), Ev::List, true),
        ("\n#400 work".into(), Ev::List, true),
        ("#405 work".into(), Ev::Store, true),
        // an open task another agent owns is not proof
        ("#402 gate".into(), Ev::List, false),
        ("#402".into(), Ev::List, false),
        // closed or unknown task
        ("#401 gate".into(), Ev::List, false),
        ("#999 gate".into(), Ev::List, false),
        ("#401,#999".into(), Ev::List, false),
        // truncation and the scan limit (description_scan_max = 512)
        (format!("{}#4000 work", spaces(508)), Ev::List, false),
        (format!("{}#400 work", spaces(508)), Ev::List, false),
        (format!("{}#400 work", spaces(600)), Ev::List, false),
        (format!("{}x", spaces(1_000_000)), Ev::List, false),
        (format!("{}#400 work", spaces(1_000_000)), Ev::List, false),
        (long_ref, Ev::List, false),
        // malformed or lookalike references
        ("#400a unrelated".into(), Ev::List, false),
        ("#4000 gate".into(), Ev::List, false),
        ("#40 gate".into(), Ev::List, false),
        ("#0400 gate".into(), Ev::List, false),
        ("# 400 gate".into(), Ev::List, false),
        ("#400,#401".into(), Ev::List, false),
        ("#400#401".into(), Ev::List, false),
        ("#\u{664}\u{660}\u{660} gate".into(), Ev::List, false),
        ("\u{ff03}400 gate".into(), Ev::List, false),
        // leading BOM, no-break space, zero-width: no reference (denied, documented), and after the digits too
        ("\u{feff}#400 work".into(), Ev::List, false),
        ("\u{a0}#400 work".into(), Ev::List, false),
        ("\u{200b}#400 work".into(), Ev::List, false),
        ("#400\u{a0}work".into(), Ev::List, false),
        // prose forms
        ("task #400".into(), Ev::List, false),
        ("Task #400 gate".into(), Ev::List, false),
        ("[#400] gate".into(), Ev::List, false),
        ("(#400)".into(), Ev::List, false),
        ("gate (#400)".into(), Ev::List, false),
        ("do not task #400: unrelated work".into(), Ev::List, false),
        ("Use background color (#400) in CSS".into(), Ev::List, false),
        ("Use background color #400".into(), Ev::List, false),
        ("unrelated task\n#400 prose".into(), Ev::List, false),
        ("fix issue #400 in css".into(), Ev::List, false),
        ("gate probe #400".into(), Ev::List, false),
        ("fix #400".into(), Ev::List, false),
        ("ISSUE #400 GATE".into(), Ev::List, false),
        ("#401,#400".into(), Ev::List, false),
        ("task 400".into(), Ev::List, false),
        ("".into(), Ev::List, false),
        ("x".repeat(50_000), Ev::List, false),
        // the task store directory is authoritative whenever it exists
        ("#400 work".into(), Ev::EmptyStore, false),
        ("#400".into(), Ev::EmptyStore, false),
        ("#400 work".into(), Ev::BadStore, false),
        ("#400 work".into(), Ev::Store, false),
        // missing or unreadable transcript evidence (no store): never proof
        ("#400 work".into(), Ev::NoPath, false),
        ("#401 work".into(), Ev::NoPath, false),
        ("#999 work".into(), Ev::NoPath, false),
        ("#400 work".into(), Ev::MissingFile, false),
        ("#401 work".into(), Ev::MissingFile, false),
        ("#999 work".into(), Ev::MissingFile, false),
        ("no ref".into(), Ev::MissingFile, false),
    ];
    for (d, ev, accepted) in &table {
        let o = w.by_id_row(Some(d), *ev);
        let short: String = d.chars().take(40).collect();
        if *accepted {
            assert!(!pair_text(&o) && o.0 != 2, "{short:?} over {ev:?} is positive proof: accepted: {o:?}");
        } else {
            assert!(denied(&o), "{short:?} over {ev:?} is not positive proof: denied: {o:?}");
        }
    }
    for ev in [Ev::List, Ev::NoPath, Ev::MissingFile, Ev::EmptyStore] {
        assert!(denied(&w.by_id_row(None, ev)), "no description at all over {ev:?}: denied");
    }
}

#[test]
fn pre_denial_names_the_extra_clearing_step_when_the_switch_is_on_and_the_old_text_when_off() {
    let w = World::new("byid-text");
    let t = by_id_tasks();
    let on = w.pre_ref(None, Some("no ref here"), Some(&t));
    assert!(denied(&on), "{on:?}");
    assert!(on.1.contains("add name: \\\"<short-name>\\\" to the Agent call"), "keeps the name step: {on:?}");
    assert!(on.1.contains("start the description with #<open task id>"), "adds the task id step: {on:?}");
    w.by_id_off.set(true);
    let off = w.pre_ref(None, Some("no ref here"), Some(&t));
    assert!(denied(&off) && !off.1.contains("#<task id>"), "switch off: the base text: {off:?}");
    assert!(off.1.contains("add name: \\\"<short-name>\\\" to the Agent call (the name you will set as the task owner), then spawn again."), "{off:?}");
}

#[test]
fn pre_switch_off_denies_every_unnamed_spawn_whatever_the_description_and_prints_the_same_bytes() {
    // the base behaviour: the description is not read, so every payload gets the one denial
    let w = World::new("byid-off");
    w.by_id_off.set(true);
    let t = by_id_tasks();
    let base = w.pre_ref(None, Some("no ref"), Some(&t));
    assert!(denied(&base), "{base:?}");
    for d in ["#400 gate", "gate #400", "[#400]", "#400,#401", "#402 x", "Use background color #400"] {
        let o = w.pre_ref(None, Some(d), Some(&t));
        assert_eq!(o, base, "{d:?}: switch off equals the base byte for byte");
    }
    assert_eq!(w.pre_ref(None, Some("#400 gate"), None), base, "no transcript: the same");
}

#[test]
fn pre_named_spawn_with_or_without_a_ref_is_not_r_pairs() {
    let w = World::new("byid-named");
    let t = by_id_tasks();
    for d in [Some("#400 gate"), Some("no ref"), Some("#999 gate"), None] {
        let o = w.pre_ref(Some("gate-worker"), d, Some(&t));
        assert!(!pair_text(&o) && o.0 != 2, "{d:?}: a named spawn is allowed: {o:?}");
    }
}

#[test]
fn pre_a_name_below_the_minimum_is_unnamed_and_a_ref_pairs_it() {
    let w = World::new("byid-shortname");
    let t = by_id_tasks();
    for name in ["", " ", "  ", "x", "\t\t", "\u{1}\u{1}"] {
        assert!(!pair_text(&w.pre_ref(Some(name), Some("#400 gate"), Some(&t))), "{name:?} + an open ref: accepted");
        assert!(denied(&w.pre_ref(Some(name), Some("gate"), Some(&t))), "{name:?} + no ref: denied");
        assert!(denied(&w.pre_ref(Some(name), Some("#401 gate"), Some(&t))), "{name:?} + a closed ref: denied");
    }
}

#[test]
fn pre_switch_pair_rule_off_prints_nothing_for_an_unnamed_spawn_whatever_its_ref() {
    let w = World::new("byid-pairrule-off");
    let t = by_id_tasks();
    std::fs::write(w.path("t.jsonl"), &t).unwrap();
    for d in ["#400 gate", "no ref", "#401 x"] {
        let p = serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("t.jsonl"),
            "tool_name": "Agent", "tool_input": {"description": d, "prompt": "p"}});
        let o = w.hook("PreToolUse", "Agent", "claude", &p, false);
        assert!(!pair_text(&o) && o.0 != 2, "{d:?}: pairRule off: {o:?}");
    }
}

#[test]
fn pre_steps_aside_for_codex_subagent_and_plan_mode_whatever_the_ref() {
    let w = World::new("byid-scope");
    let t = by_id_tasks();
    std::fs::write(w.path("t.jsonl"), &t).unwrap();
    let base = |d: &str| {
        serde_json::json!({"hook_event_name": "PreToolUse", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("t.jsonl"),
        "tool_name": "Agent", "tool_input": {"description": d, "prompt": "p"}})
    };
    for d in ["#400 gate", "no ref", "#401 gate"] {
        let mut sub = base(d);
        sub["agent_id"] = "ag-1".into();
        assert!(!pair_text(&w.hook("PreToolUse", "Agent", "claude", &sub, true)), "{d:?}: subagent payload");
        let mut plan = base(d);
        plan["permission_mode"] = "plan".into();
        assert!(!pair_text(&w.hook("PreToolUse", "Agent", "claude", &plan, true)), "{d:?}: plan mode");
        let mut codex = base(d);
        codex["turn_id"] = "t-1".into();
        codex["model"] = "gpt-5".into();
        assert!(!pair_text(&w.hook("PreToolUse", "Agent", "codex", &codex, true)), "{d:?}: codex host");
    }
    // the twin: the same no-ref payload in scope is denied
    assert!(denied(&w.hook("PreToolUse", "Agent", "claude", &base("no ref"), true)));
}

#[test]
fn post_unnamed_spawn_paired_by_task_id_gets_no_advisory_and_a_short_name_is_no_name() {
    let w = World::new("byid-post");
    let t = by_id_tasks();
    let o = {
        std::fs::write(w.path("t.jsonl"), &t).unwrap();
        let p = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("t.jsonl"),
            "tool_name": "Agent", "tool_input": {"description": "#400 gate", "prompt": "p", "run_in_background": true},
            "tool_response": {"status": "async_launched", "agentId": "a000000000000001"}});
        w.hook("PostToolUse", "Agent", "claude", &p, true)
    };
    assert!(!pair_text(&o), "an unnamed agent has no name to check: {o:?}");
    // a one-character name: the base printed the advisory; with the switch on it is no name (the Pre fact), so nothing
    let short_post = |w: &World| {
        let p = serde_json::json!({"hook_event_name": "PostToolUse", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("t.jsonl"),
            "tool_name": "Agent", "tool_input": {"description": "#400 gate", "prompt": "p", "name": "x", "run_in_background": true},
            "tool_response": {"status": "async_launched", "agentId": "a000000000000001"}});
        w.hook("PostToolUse", "Agent", "claude", &p, true)
    };
    assert!(!pair_text(&short_post(&w)), "switch on: a one-character name is no name");
    w.by_id_off.set(true);
    assert!(pair_text(&short_post(&w)), "switch off: the base advisory");
}

#[test]
fn stop_unnamed_agent_paired_by_task_id_is_not_blocked_and_a_short_launch_name_is_unnamed() {
    let w = World::new("byid-stop");
    w.track(&["#400 gate"]);
    // the unnamed agent's task: owned by nobody / by its id / by its description
    for owner in [None, Some("a000000000000001"), Some("#400 gate")] {
        let t = transcript(&[task(400, "in_progress", owner)], &[("#400 gate", None)]);
        let o = w.stop(&t, true, serde_json::json!({}));
        assert!(!pair_text(&o), "{owner:?}: an unnamed agent is paired by the task id: {o:?}");
    }
    // a one-character launch name is no name when the switch is on; off, the base blocks the agent
    let t = transcript(&[task(400, "in_progress", Some("someone-else"))], &[("#400 gate", Some("x"))]);
    assert!(!pair_text(&w.stop(&t, true, serde_json::json!({}))), "switch on: a short launch name is unnamed");
    w.by_id_off.set(true);
    let off = w.stop(&t, true, serde_json::json!({}));
    assert!(pair_text(&off) && off.1.contains("agent \\\"x\\\" owns no task"), "switch off: the base block: {off:?}");
}

#[test]
fn stop_hook_active_and_named_agents_keep_their_behaviour_with_the_new_switch_on() {
    let w = World::new("byid-stop-named");
    w.track(&["#400 gate"]);
    let t = transcript(&[task(400, "in_progress", Some("someone-else"))], &[("#400 gate", Some("gate-worker"))]);
    assert!(pair_text(&w.stop(&t, true, serde_json::json!({}))), "a named agent that owns no task is still blocked, whatever its description says");
    assert!(!pair_text(&w.stop(&t, true, serde_json::json!({"stop_hook_active": true}))), "stop_hook_active allows");
}

/// The store rows of the by-id proof (#411): the NAMED list (`CLAUDE_CODE_TASK_LIST_ID`) is the list when the hook is told it, an empty
/// `session-<8>` directory beside it is not authoritative, every other empty-directory case still denies (deleted-last-task protection), a
/// duplicate id and a non-text owner are not exact. One fresh World: the spawn-rate guard counts every row (cap 20 in 60 s), so a table
/// that mixes accepted and denied rows stays under it.
#[test]
fn r_pair_e2e_by_id_named_list_and_store_records() {
    let w = World::new("byid-namedlist");
    let table: Vec<(&str, Ev, bool)> = vec![
        // the NAMED list is the list when the variable names it (#411): an empty `session-<8>` directory beside it is not authoritative
        ("#410 work", Ev::NamedList, true),
        ("#410", Ev::NamedList, true),
        ("#411 work", Ev::NamedList, false),  // owned by someone-else
        ("#412 work", Ev::NamedList, false),  // completed
        ("#400 work", Ev::NamedList, false),  // only the stale transcript has it
        ("#410 work", Ev::NamedEmpty, false), // the named list is empty: nothing is open, the transcript is not consulted
        ("#400 work", Ev::NamedEmpty, false),
        ("#410 work", Ev::NamedUnannounced, false), // the variable is not set: a named list is never guessed
        ("#400 work", Ev::NamedUnannounced, false), // empty session directory beside a stale transcript: deleted-last-task protection
        ("#405 work", Ev::NamedMissing, true),
        ("#400 work", Ev::NamedMissing, false),
        ("#420 work", Ev::StoreDuplicate, false),  // two files, one id: unclear
        ("#430 work", Ev::StoreOwnerKinds, false), // owner 7
        ("#431 work", Ev::StoreOwnerKinds, true),  // owner null: unowned
        ("#432 work", Ev::StoreOwnerKinds, false), // owner an object
    ];
    assert!(table.len() < 20, "the spawn-rate guard would count past its cap");
    let mut bad: Vec<String> = Vec::new();
    for (d, ev, accepted) in &table {
        let o = w.by_id_row(Some(d), *ev);
        let ok = if *accepted { !pair_text(&o) && o.0 != 2 } else { denied(&o) };
        if !ok {
            bad.push(format!("{d:?} over {ev:?} (expected {}): {o:?}", if *accepted { "accepted" } else { "denied" }));
        }
    }
    assert!(bad.is_empty(), "{} rows wrong:\n{}", bad.len(), bad.iter().map(|b| b.chars().take(160).collect::<String>()).collect::<Vec<_>>().join("\n"));
}

/// The denial of a task another agent owns names the owner and both ways out (#411 P2), in store mode and in transcript mode alike (the
/// transcript carries the owner of a TaskUpdate it holds).
#[test]
fn r_pair_e2e_other_owner_denial_names_the_owner_and_the_fix() {
    let w = World::new("byid-owner-msg");
    for (ev, d) in [(Ev::NamedList, "#411 work"), (Ev::List, "#402 work")] {
        let o = w.by_id_row(Some(d), ev);
        assert!(denied(&o), "{ev:?}: {o:?}");
        let all = format!("{}{}", o.1, o.2).replace("\\\"", "\"");
        assert!(all.contains("someone-else"), "{ev:?} names the owner: {all}");
        assert!(all.contains("owner=\"\"") && all.contains("name: \"someone-else\""), "{ev:?} names both ways out: {all}");
    }
}

#[test]
fn post_pair_advisory_dedupes_and_named_store_owner_clears_stale_transcript() {
    let w = World::new("adv-state");
    let t = transcript(&[task(1, "in_progress", None)], &[("port the wake", Some("wake-worker"))]);
    for i in 0..10 {
        assert_eq!(pair_text(&w.post("wake-worker", &t, true)), i == 0, "call {i}");
    }
    *w.list_id.borrow_mut() = Some("named-list".into());
    let dir = w.path("home/.claude/tasks/named-list");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("1.json");
    std::fs::write(&file, r#"{"id":"1","status":"in_progress","owner":"wake-worker"}"#).unwrap();
    assert!(!pair_text(&w.post("wake-worker", &t, true)), "named store owner clears stale transcript");
    std::fs::write(&file, r#"{"id":"1","status":"in_progress","owner":""}"#).unwrap();
    assert!(pair_text(&w.post("wake-worker", &t, true)), "a new unpaired state speaks");
}

#[test]
fn post_named_store_owner_overrides_stale_unowned_transcript() {
    let w = World::new("adv-owner");
    let t = transcript(&[task(1, "in_progress", None)], &[("port the wake", Some("wake-worker"))]);
    *w.list_id.borrow_mut() = Some("named-list".into());
    let dir = w.path("home/.claude/tasks/named-list");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("1.json"), r#"{"id":"1","status":"in_progress","owner":"wake-worker"}"#).unwrap();
    assert!(!pair_text(&w.post("wake-worker", &t, true)), "the owner is already set in the authoritative named list");
}

/// GH #781: a resumed or shared session keeps its tasks in ANOTHER list; its own `session-<8>` directory holds only a `.session-list`
/// pointer naming it. The pointer is followed, so an agent that owns open tasks of that list is never "without a task"; an agent that owns
/// none of them still is.
#[test]
fn stop_follows_the_session_list_pointer_to_the_list_that_holds_the_tasks() {
    let w = World::new("stop-pointer");
    w.track(&["port the wake"]);
    let t = transcript(&[], &[("port the wake", Some("wake-worker"))]);
    let own = w.path("home/.claude/tasks/session-s1");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join(".session-list"), "session-e0e935c3").unwrap();
    let real = w.path("home/.claude/tasks/session-e0e935c3");
    std::fs::create_dir_all(&real).unwrap();
    for (id, owner) in [(1, "wake-worker"), (2, "wake-worker [9d68d9]")] {
        std::fs::write(real.join(format!("{id}.json")), format!(r#"{{"id":"{id}","status":"in_progress","owner":"{owner}"}}"#)).unwrap();
    }
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(!o.1.contains("owns no task"), "the pointed-to list holds the agent's task: {o:?}");
    // an agent that owns nothing in the pointed-to list is still flagged
    std::fs::write(real.join("1.json"), r#"{"id":"1","status":"in_progress","owner":"someone-else"}"#).unwrap();
    std::fs::remove_file(real.join("2.json")).unwrap();
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains("agent \\\"wake-worker\\\" owns no task"), "an agent with no task of that list is flagged: {o:?}");
}

/// GH #781 (the by-id reader of the Pre and Post paths): the session's own `session-<8>` directory holds only a `.session-list` pointer; the
/// by-id proof and the Post advisory read the list it names, as the shared task reader does. A pointer to a list that lacks the task still denies.
#[test]
fn by_id_and_post_follow_the_session_list_pointer() {
    let w = World::new("byid-pointer");
    let own = w.path("home/.claude/tasks/session-s1");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join(".session-list"), "session-e0e935c3").unwrap();
    let real = w.path("home/.claude/tasks/session-e0e935c3");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(real.join("405.json"), r#"{"id":"405","subject":"live","status":"in_progress","owner":"wake-worker"}"#).unwrap();
    // Pre: an unnamed spawn referencing #405 (open in the pointed-to list, owned by the name it carries) is paired by id
    let o = w.pre_ref(Some("wake-worker"), Some("#405 work"), Some(&by_id_tasks()));
    assert!(!denied(&o), "the pointed-to list holds #405: {o:?}");
    // a task the pointed-to list does not hold still denies (the own directory's emptiness is not the list)
    let o = w.pre_ref(None, Some("#999 work"), Some(&by_id_tasks()));
    assert!(denied(&o), "#999 is in no list: {o:?}");
    // Post: the agent owns an open task of the pointed-to list, so no pair advisory even over a stale unowned transcript
    let t = transcript(&[task(405, "in_progress", None)], &[("port the wake", Some("wake-worker"))]);
    assert!(!pair_text(&w.post("wake-worker", &t, true)), "the pointed-to list's owner pairs the agent");
    assert!(pair_text(&w.post("other-worker", &t, true)), "an agent that owns nothing there still speaks");
}

#[test]
fn pair_host_mode_uses_owner_settings() {
    let w = World::new("pair-mode");
    w.stock.set(true);
    std::fs::write(w.path("home/.anti-hall/settings.json"), r#"{"pair_rule":{"host_mode":{"default":"block"}}}"#).unwrap();
    let o = w.pre(None, true);
    assert!(denied(&o), "owner opted into denial: {o:?}");
}

/// Owner decision 2026-12-18, with the plugin as SHIPPED (not the block copy of the hold tests): off Orca the pair check warns and never
/// holds (an unnamed spawn goes ahead with the note; an unpaired agent's Stop is a system message, no `decision: block`); only Orca chat is
/// silent at both events.
#[test]
fn stock_pair_check_warns_off_orca_never_blocks_and_is_silent_on_orca() {
    for (tag, marker, silent) in [
        ("stock-plain", None, false),
        ("stock-orca", Some("ORCA_AGENT_SESSION_ID"), true),
        ("stock-pane", Some("ORCA_TERMINAL_HANDLE"), false),
        ("stock-worker", Some("ORCA_STRUCTURED_SESSION"), false),
    ] {
        let w = World::new(tag);
        w.stock.set(true);
        if let Some(key) = marker {
            w.extra_env.borrow_mut().push((key.into(), if silent { "orca-session" } else { "1" }.into()));
        }
        // PreToolUse: an unnamed spawn
        let o = w.pre(None, true);
        assert!(!denied(&o) && o.0 != 2, "{tag}: the unnamed spawn is never denied: {o:?}");
        assert_eq!(pair_text(&o), !silent, "{tag}: only chat is silent: {o:?}");
        // Stop: a named agent that owns no task
        let t = transcript(&[task(1, "in_progress", None)], &[("port the wake", Some("wake-worker"))]);
        w.track(&["port the wake"]);
        let s = w.stop(&t, true, serde_json::json!({}));
        assert!(!s.1.contains("\"decision\":\"block\"") && s.0 != 2, "{tag}: the Stop is never held: {s:?}");
        assert_eq!(pair_text(&s), !silent, "{tag}: only chat is silent: {s:?}");
    }
}

/// Review2 P2 5: with the plugin as SHIPPED, Codex stays silent for the pair check on both hosts (plain and Orca), through the same Stop payload
/// that makes the Claude twin speak off Orca.
#[test]
fn stock_pair_check_is_silent_for_codex_on_both_hosts() {
    for orca in [false, true] {
        let tag = if orca { "stock-codex-orca" } else { "stock-codex-plain" };
        let w = World::new(tag);
        w.stock.set(true);
        if orca {
            w.extra_env.borrow_mut().push(("ORCA_AGENT_SESSION_ID".into(), "orca-session".into()));
        }
        w.track(&["port the wake"]);
        let t = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("port the wake", Some("wake-worker"))]);
        std::fs::write(w.path("t.jsonl"), &t).unwrap();
        let p = serde_json::json!({"hook_event_name": "Stop", "session_id": "s1", "cwd": w.path("proj"), "transcript_path": w.path("t.jsonl"), "turn_id": "t-1", "model": "gpt-5"});
        let o = w.hook("Stop", "", "codex", &p, true);
        assert!(!pair_text(&o) && !o.1.contains("\"decision\":\"block\"") && o.0 != 2, "{tag}: Codex has no owner field, silent: {o:?}");
        // the twin: Claude with the same list is told about the unpaired agent off Orca
        let c = w.stop(&transcript(&[task(1, "in_progress", None)], &[("port the wake", Some("wake-worker"))]), true, serde_json::json!({}));
        assert_eq!(pair_text(&c), !orca, "{tag}: the Claude control: {c:?}");
    }
}

/// GH #794: the PostToolUse advisory fires before a TaskUpdate of the same batch can pair the agent, so it is off by default; the Stop block
/// (an agent with no task of its name) is the check that speaks once the turn ends unpaired.
#[test]
fn post_unpaired_advisory_is_off_by_default_and_the_stop_block_still_speaks() {
    let w = World::new("post-default-off");
    w.post_adv.set(None);
    let t = transcript(&[task(1, "in_progress", None)], &[("port the wake", Some("wake-worker"))]);
    let o = w.post("wake-worker", &t, true);
    assert!(!pair_text(&o), "no advisory right after the spawn: {o:?}");
    w.track(&["port the wake"]);
    let s = w.stop(&t, true, serde_json::json!({}));
    assert!(s.1.contains(GUARD) && s.1.contains("agent \\\"wake-worker\\\" owns no task"), "the Stop block still names the unpaired agent: {s:?}");
}

/// GH #794: the guard's own advice, "start the description with #<open task id>", pairs the agent: the task the description names is the
/// agent's, whoever the store lists as owner (nobody).
#[test]
fn a_named_agent_whose_description_names_an_unowned_open_task_is_paired() {
    let w = World::new("ref-pairs");
    let t = transcript(&[task(1, "in_progress", None)], &[("#1 port the wake", Some("wake-worker"))]);
    let o = w.post_desc("wake-worker", "#1 port the wake", &t, true);
    assert!(!pair_text(&o), "the description names task 1: paired, no advisory: {o:?}");
    w.track(&["#1 port the wake"]);
    let s = w.stop(&t, true, serde_json::json!({}));
    assert!(!pair_text(&s), "the Stop block agrees: {s:?}");
    // a reference to a task another agent owns pairs nothing
    let t2 = transcript(&[task(1, "in_progress", Some("someone-else"))], &[("#1 port the wake", Some("wake-worker"))]);
    let o2 = w.post_desc("other-worker", "#1 port the wake", &t2, true);
    assert!(o2.1.contains("is running but no open task names it as owner"), "a task another agent owns is not adopted: {o2:?}");
    // a later `#1` is prose, and the switch off restores the old reading
    let o3 = w.post_desc("prose-worker", "port #1 the wake", &t, true);
    assert!(o3.1.contains("is running but no open task names it as owner"), "only the leading token counts: {o3:?}");
    w.by_id_off.set(true);
    let o4 = w.post_desc("switch-worker", "#1 port the wake", &t, true);
    assert!(o4.1.contains("is running but no open task names it as owner"), "pairRuleByTaskId off: no adoption: {o4:?}");
}

/// A transcript of five project edits and one TaskCreate (the tasks themselves are in the store), so tasklist-guard has work and task activity.
fn edit_transcript(w: &World) -> String {
    use serde_json::json;
    let mut out = String::new();
    for i in 0..5 {
        let e = json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": format!("e{i}"), "name": "Edit", "input": {"file_path": w.path(&format!("proj/src/f{i}.js"))}}]}, "timestamp": "2999-01-01T00:00:00.000Z"});
        out.push_str(&format!("{e}\n"));
    }
    out.push_str(&format!(
        "{}\n{}\n",
        json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "TaskCreate", "input": {"subject": "one"}}]}, "timestamp": "2999-01-01T00:00:00.000Z"}),
        json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": "Task #1 created successfully: one"}]}, "timestamp": "2999-01-01T00:00:00.000Z"})
    ));
    out
}

/// The session's task store (`~/.claude/tasks/session-s1`): `(id, subject, status, owner)`.
fn store(w: &World, tasks: &[(&str, &str, &str, &str)]) {
    let dir = w.path("home/.claude/tasks/session-s1");
    std::fs::create_dir_all(&dir).unwrap();
    for (id, subject, status, owner) in tasks {
        std::fs::write(dir.join(format!("{id}.json")), serde_json::json!({"id": id, "subject": subject, "status": status, "owner": owner}).to_string())
            .unwrap();
    }
    // a fresh progress file, so the only fact left is the stall
    let date = String::from_utf8(Command::new("date").args(["-u", "+%F"]).output().unwrap().stdout).unwrap();
    let progress = w.path(&format!("proj/.anti-hall/progress/{}/s1.md", date.trim()));
    std::fs::create_dir_all(progress.parent().unwrap()).unwrap();
    std::fs::write(progress, "x\n").unwrap();
}

/// GH #794: "tasks in progress with no active agent" is not said while an in-progress task's owner is an agent the tracker has running, and when
/// it is said its 'Counted:' list names the tasks (id and subject), not the commands of the work count.
#[test]
fn in_progress_tasks_are_not_stalled_while_their_owners_run_and_the_block_names_the_tasks() {
    let w = World::new("tl-stalled");
    store(&w, &[("1", "port the wake handler", "in_progress", "worker-a"), ("2", "document the switch", "in_progress", "worker-b")]);
    let t = edit_transcript(&w);
    let stalled = |o: &(i32, String, String)| o.1.contains("no active agent") || o.2.contains("no active agent");
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(stalled(&o), "no agent runs: the tasks are stalled: {o:?}");
    assert!(o.1.contains("Counted: #1 port the wake handler; #2 document the switch"), "the block names the tasks: {o:?}");
    // worker-a runs (the tracker knows it): its task is attended, so the tasks are not a stall
    w.track(&["worker-a"]);
    let o2 = w.stop(&t, true, serde_json::json!({}));
    assert!(!stalled(&o2), "the owner of task 1 is running: {o2:?}");
}

// ---- a session's task list in more than one native store directory (T-328) ----

/// Write one native task file into `~/.claude/tasks/<dir>/` of the world (session id `s1`, so `{sid}` is `s1` and `session-{sid8}` is `session-s1`).
fn native_task(w: &World, dir: &str, file: &str, json: serde_json::Value) {
    let d = w.path("home/.claude/tasks").join(dir);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(file), json.to_string()).unwrap();
}

/// The backlog index row the task window keeps in a native store directory: never an open task, never an owner.
fn backlog_row(w: &World, dir: &str) {
    native_task(w, dir, "1.json", serde_json::json!({"id": "1", "subject": "T-\u{221e} Backlog: 3 tasks", "status": "pending"}));
}

/// T-328: Claude Code's real list (`<sid>/`) holds the agent's task while a stray `session-<8>/` holds only the backlog index. The guard read
/// the first directory that exists, saw no owned task and blocked "owns no task". It reads both and merges.
#[test]
fn stop_reads_every_native_store_dir_of_the_session_not_the_first_that_exists() {
    let w = World::new("stop-union");
    w.track(&["port the wake"]);
    let t = transcript(&[], &[("port the wake", Some("wake-worker"))]);
    let owns = |o: &(i32, String, String)| !o.1.contains("owns no task");

    // 1. the stray index-only `session-s1` beside the real `s1` that holds the owned task: not blocked
    backlog_row(&w, "session-s1");
    native_task(&w, "s1", "7.json", serde_json::json!({"id": "7", "subject": "port the wake", "status": "in_progress", "owner": "wake-worker"}));
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(owns(&o), "the owned task in the real directory counts beside the index-only one: {o:?}");

    // 2. neither directory holds a task the agent owns: still blocked
    native_task(&w, "s1", "7.json", serde_json::json!({"id": "7", "subject": "port the wake", "status": "in_progress", "owner": "someone-else"}));
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains("agent \\\"wake-worker\\\" owns no task"), "no directory has an owned task: {o:?}");

    // 3. only `session-s1` exists and it holds the owned task: not blocked; with someone else's task: blocked
    ah_engine::discard::harmless(std::fs::remove_dir_all(w.path("home/.claude/tasks/s1")));
    native_task(&w, "session-s1", "7.json", serde_json::json!({"id": "7", "subject": "port the wake", "status": "in_progress", "owner": "wake-worker"}));
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(owns(&o), "a lone `session-<8>` directory with the owned task is read as before: {o:?}");
    native_task(&w, "session-s1", "7.json", serde_json::json!({"id": "7", "subject": "port the wake", "status": "in_progress", "owner": "someone-else"}));
    let o = w.stop(&t, true, serde_json::json!({}));
    assert!(o.1.contains("agent \\\"wake-worker\\\" owns no task"), "a lone `session-<8>` directory without an owned task blocks: {o:?}");
}

/// T-328, the by-id spawn proof reads the same union: `#7` is open and unowned in the real directory beside an index-only stray.
#[test]
fn by_id_spawn_proof_reads_every_native_store_dir() {
    let w = World::new("byid-union");
    backlog_row(&w, "session-s1");
    native_task(&w, "s1", "7.json", serde_json::json!({"id": "7", "subject": "x", "status": "in_progress"}));
    let o = w.pre_ref(None, Some("#7 port the wake"), Some(&by_id_tasks()));
    assert!(!denied(&o), "#7 is open and unowned in the real directory: {o:?}");
    let o = w.pre_ref(None, Some("#8 port the wake"), Some(&by_id_tasks()));
    assert!(denied(&o), "#8 is in neither directory: {o:?}");
}
