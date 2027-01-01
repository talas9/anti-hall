//! The cost of `swarm-guard` on a long transcript (GH #537): a session with thousands of agent launches and a few dozen tracked
//! rows must not come near the script's CPU limit, and a script failure must let the spawn through (D15).
use super::spawn_budget::{NO_CAP, put, scratch};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;

/// Agents launched by the real-shape fixture, and tracker rows kept for them (the shape of the session behind #537).
pub(crate) const LAUNCHES: usize = 2881;
pub(crate) const TRACKED: usize = 64;

fn agent_id(i: usize) -> String {
    format!("a{i:015x}")
}

/// A generated transcript of `LAUNCHES` background launches, none finished (never a copy of a real one).
pub(crate) fn big_transcript() -> String {
    let mut out = String::new();
    for i in 0..LAUNCHES {
        let (tu, id) = (format!("toolu_{i}"), agent_id(i));
        let call = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":tu,"name":"Agent","input":{"description":format!("lane {i}"),"subagent_type":"Explore","prompt":"x".repeat(200)}}]}});
        let result = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":tu,
            "content":format!("Async agent launched successfully.\nagentId: {id} (internal ID - do not mention to user)\noutput_file: /tmp/ah-none/{id}.output")}]}});
        out.push_str(&format!("{call}\n{result}\n"));
    }
    out
}

/// The launch indices that have a tracker row: spread over the whole transcript, none in the oldest 400 launches (the scan reads a
/// tail of the transcript, so the oldest launches may lie outside it).
pub(crate) fn tracked_indices() -> Vec<usize> {
    let step = (LAUNCHES - 400) / TRACKED;
    (0..TRACKED).map(|k| 400 + k * step).collect()
}

/// The tracker's rows for `tracked_indices()`: the first `live` of them have a fresh transcript (the tracker reads them as running),
/// the others have none. Returns the ids of the live ones.
pub(crate) fn tracked_spread(home: &Path, live: usize) -> Vec<String> {
    let mut st = ah_engine::agents::State::default();
    let mut live_ids = Vec::new();
    for (k, i) in tracked_indices().into_iter().enumerate() {
        let id = agent_id(i);
        let rel = format!(".claude/projects/p/s/subagents/agent-{id}.jsonl");
        if k < live {
            live_ids.push(id.clone());
            put(home, &rel, &format!("{}\n", json!({"type":"assistant","message":{"content":[{"type":"text","text":"working"}]}})));
        }
        let a = ah_engine::agents::Agent {
            id: id.clone(),
            kind: "subagent".into(),
            parent: "s".into(),
            name: format!("lane {i}"),
            cwd: home.to_string_lossy().into_owned(),
            path: home.join(rel).to_string_lossy().into_owned(),
            ..Default::default()
        };
        st.agents.insert(id, a);
    }
    put(home, ".anti-hall/agent-tracker/state.json", &serde_json::to_string(&st).unwrap());
    live_ids
}

/// A spawn payload for `home`'s fixture session.
fn payload(home: &Path) -> String {
    json!({"hook_event_name":"PreToolUse","tool_name":"Agent","session_id":"s","cwd":home,"transcript_path": home.join("t.jsonl"),
        "tool_input":{"subagent_type":"Explore","model":"haiku","prompt":"x"}})
    .to_string()
}

/// `ah-engine <args>` on `stdin` in `home` with a private state directory: (exit code, stdout, stderr).
fn run(home: &Path, args: &[&str], stdin: &str, extra: &[(&str, &str)]) -> (i32, String, String) {
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("ANTIHALL_TEST_ISOLATION", "1")
        .env("ANTIHALL_PAIR_RULE", "0") // R-pair defaults to on and denies an unnamed spawn: these tests measure swarm-guard alone
        .current_dir(home)
        .env("AH_ENGINE_DIR", home.join("engine-state"))
        .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
        // env_clear drops the test-build limits `.cargo/config.toml` sets (script CPU time, `ah.exec` scale): forward them so a debug
        // binary gets the same sizing every other cargo-run test gets; `extra` still overrides
        .envs(["AH_ENGINE_SCRIPT_TIME_MS", "AH_ENGINE_SCRIPT_EXEC_SCALE"].iter().filter_map(|k| std::env::var(k).ok().map(|v| (*k, v))))
        .envs(extra.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

/// The slow reference count: for every launch of the transcript, scan every tracker row (the quadratic way the guard used to work).
fn reference_running(live_ids: &[String]) -> usize {
    (0..LAUNCHES).filter(|i| live_ids.iter().any(|l| *l == agent_id(*i))).count()
}

fn check(home: &Path, extra: &[(&str, &str)]) -> (i32, String, String) {
    run(home, &["check", "swarm-guard"], &payload(home), extra)
}

fn block_count(out: &str) -> Option<usize> {
    out.split(" agents are running").next()?.rsplit(' ').next()?.parse().ok()
}

/// The ceiling counts the running agents of a 2,881-launch transcript against 64 tracker rows exactly as a naive scan does.
#[test]
fn the_real_shape_fixture_reports_the_running_count_a_slow_reference_gives() {
    for live in [14usize, 40, 64] {
        let h = scratch("cost-count");
        put(&h, ".anti-hall/settings.json", NO_CAP);
        put(&h, "t.jsonl", &big_transcript());
        let want = reference_running(&tracked_spread(&h, live));
        assert_eq!(want, live, "the reference sees every live row once");
        let (code, out, err) = check(&h, &[]);
        assert_eq!(code, 2, "{live} live agents are over the ceiling of 12: {out} {err}");
        assert_eq!(block_count(&out), Some(want), "the guard counts what the slow reference counts: {out}");
    }
    let h = scratch("cost-count-under");
    put(&h, ".anti-hall/settings.json", NO_CAP);
    put(&h, "t.jsonl", &big_transcript());
    assert_eq!(reference_running(&tracked_spread(&h, 11)), 11);
    let (code, out, err) = check(&h, &[]);
    assert_eq!((code, out.as_str()), (0, ""), "11 live agents are under the ceiling: {err}");
}

/// The true positive survives the speed-up: the owner's cap still refuses an over-cap spawn, through the dispatcher, on the big transcript.
#[test]
fn an_over_cap_spawn_is_still_refused_on_the_big_transcript() {
    let h = scratch("cost-cap");
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"maxConcurrentAgents":6}}"#);
    put(&h, "t.jsonl", &big_transcript());
    tracked_spread(&h, 5);
    let (code, out, err) = run(&h, &["hook", "--event", "PreToolUse", "--tool", "Agent"], &payload(&h), &[("AH_ENGINE_DISPATCH_IN_PROCESS", "1")]);
    assert_eq!(code, 2, "{out} {err}");
    assert!(out.contains("agents are running (limit 6, your guards.maxConcurrentAgents cap)"), "{out}");
}

/// The script's CPU time of the last call that went over its soft limit, from the engine's event log (`script_soft`: "used N us of cpu"):
/// the engine's own measure of the interpreter thread, in ms. `None` when no call went over (the script used less than the soft limit).
fn logged_script_cpu_ms(home: &Path) -> Option<f64> {
    let log = std::fs::read_to_string(
        std::fs::read_dir(home.join("engine-state"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| std::fs::read_to_string(p).is_ok_and(|t| t.contains("script_soft")))?,
    )
    .ok()?;
    let line = log.lines().rev().find(|l| l.contains("script_soft") && l.contains("swarm-guard"))?;
    let us: f64 = line.split(" used ").nth(1)?.split(' ').next()?.parse().ok()?;
    Some(us / 1000.0)
}

/// The CPU bound (tests/budgets.toml `swarm_guard_cost`): the real-shape fixture, cap on and ceiling on, so both counts run, in a FRESH
/// engine process each round (a cold start, as every CLI call and the first call of a daemon is), is not interrupted before the budget's
/// `cpu_ceiling_ms`. The hard limit is set per run through the soft limit (hard = soft x time_hard_factor); the soft limit is below the
/// real cost, so the engine logs the CPU the script used and the failure message can print it. An interrupted script fails OPEN with a
/// notice, so the test requires the plain allow with no notice.
#[test]
fn the_real_shape_fixture_runs_inside_the_cpu_budget() {
    let b: toml::Table = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/budgets.toml")).unwrap().parse().unwrap();
    let b = &b["swarm_guard_cost"];
    let f = |k: &str| b[k].as_float().unwrap_or_else(|| b[k].as_integer().unwrap() as f64);
    let factor = if cfg!(debug_assertions) { f("debug_factor") } else { 1.0 };
    let ceiling_ms = f("cpu_ceiling_ms") * factor;
    let soft_ms = (ceiling_ms / f("time_hard_factor")).ceil() as u64;
    let h = scratch("cost-bound");
    std::fs::create_dir_all(h.join("engine-state")).unwrap(); // the event log lives here; without the directory the engine drops its lines
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"maxConcurrentAgents":100000}}"#);
    put(&h, "t.jsonl", &big_transcript());
    tracked_spread(&h, 5);
    let soft = soft_ms.to_string();
    for round in 0..3 {
        let (code, out, err) = check(&h, &[("AH_ENGINE_SCRIPT_TIME_MS", &soft)]);
        let used = logged_script_cpu_ms(&h);
        let shown = used.map_or(format!("under the {soft_ms} ms soft limit"), |ms| format!("{ms:.1} ms"));
        if let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY") {
            let line = format!("swarm_guard_cost round {round}: script CPU {shown} (ceiling {ceiling_ms} ms)\n");
            ah_engine::discard::harmless(std::fs::OpenOptions::new().append(true).create(true).open(path).and_then(|mut w| w.write_all(line.as_bytes())));
        }
        assert_eq!(
            (code, out.as_str()),
            (0, ""),
            "round {round}: the script must finish inside {ceiling_ms} ms of CPU; it had used {shown} when it ended (the production hard limit is {} ms): {err}",
            f("production_hard_limit_ms")
        );
    }
}

/// Each host scan is paid ONCE per spawn check, whatever number of counts use it, and the defaults generation is read from the host ONCE
/// per spawn (not once per launch): the transcript scan, the tracker read, `cfgGen` and the `cfg` misses are wrapped by an owner-style
/// lib override (the editable-script mechanism) that records every call. `cfg` misses are bounded by the number of distinct keys read.
#[test]
fn the_transcript_scan_and_the_tracker_read_are_each_paid_once_per_spawn() {
    let h = scratch("cost-once");
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"maxConcurrentAgents":100000}}"#);
    put(&h, "t.jsonl", &big_transcript());
    tracked_spread(&h, 5);
    put(
        &h,
        ".anti-hall/logic/lib/99-count.js",
        "(function () { var n = { agents: 0, tracked: 0, cfgGen: 0, cfgMiss: 0 }, a = ah.transcript.agents, t = ah.transcript.trackedAgents, g = ahHost.cfgGen, c = ahHost.cfg;\n\
         function save() { ah.state.writeAtomic('.anti-hall/host-calls.json', JSON.stringify(n)); }\n\
         ah.transcript.agents = function (p) { n.agents++; save(); return a(p); };\n\
         ah.transcript.trackedAgents = function (p) { n.tracked++; save(); return t(p); };\n\
         ahHost.cfgGen = function (h, m) { n.cfgGen++; save(); return g.call(ahHost, h, m); };\n\
         ahHost.cfg = function (k) { n.cfgMiss++; save(); return c.call(ahHost, k); }; })();\n",
    );
    let (code, out, err) = check(&h, &[]);
    assert_eq!((code, out.as_str()), (0, ""), "{err}");
    let calls: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(h.join(".anti-hall/host-calls.json")).unwrap()).unwrap();
    eprintln!("host calls per spawn: {calls}");
    assert_eq!((&calls["agents"], &calls["tracked"]), (&json!(1), &json!(1)), "the cap and the ceiling share one scan and one tracker read: {calls}");
    assert_eq!(calls["cfgGen"], json!(1), "the defaults generation is read once per spawn, not once per launch: {calls}");
    let misses = calls["cfgMiss"].as_u64().unwrap();
    assert!(misses < 200, "defaults reads are memoized, so their host calls are bounded by the distinct keys, never by the {LAUNCHES} launches: {calls}");
}

/// D15 (GH #537): a swarm-guard script that cannot run lets the spawn through, is counted, and says so with a step that exists.
#[test]
fn a_failing_swarm_guard_script_lets_the_spawn_through_counts_it_and_names_a_real_step() {
    let h = scratch("cost-open");
    put(&h, ".anti-hall/settings.json", NO_CAP);
    put(&h, "t.jsonl", "");
    put(&h, ".anti-hall/logic/swarm-guard.js", "throw new Error('injected\\nprivate-stack');\n");
    let (code, out, err) = run(&h, &["hook", "--event", "PreToolUse", "--tool", "Agent"], &payload(&h), &[("AH_ENGINE_DISPATCH_IN_PROCESS", "1")]);
    assert_eq!(code, 0, "a failed swarm-guard must not refuse the spawn: {out} {err}");
    let notice: serde_json::Value = serde_json::from_str(&out).unwrap();
    let why = "swarm-guard: Error: injected";
    let expected = ah_engine::defaults::render("script.msg_load_failure", &[("why", &why)]);
    assert_eq!(notice[ah_engine::defaults::text("script.notice_key")], expected, "the load notice names the failure and the configured repair step: {out}");
    let repair = format!("{} {}", ah_engine::defaults::text("doctor.bin_name"), ah_engine::defaults::text("doctor_l.cmd_word"));
    assert!(notice[ah_engine::defaults::text("script.notice_key")].as_str().unwrap().contains(&repair), "the notice names the installed repair command: {out}");
    assert_eq!(out.lines().count(), 1, "the notice stays on one line: {out}");
    assert!(!out.contains("private-stack"), "the remaining error and stack stay out of the notice: {out}");
    let logged = std::fs::read_dir(h.join("engine-state")).into_iter().flatten().flatten().any(|e| {
        std::fs::read_to_string(e.path())
            .is_ok_and(|t| t.contains(ah_engine::defaults::text("script.load_error_kind")) && t.contains("injected") && t.contains("private-stack"))
    });
    assert!(logged, "the full error is in the engine log");
    let inbox = std::fs::read_to_string(h.join("engine-state/telemetry-inbox.jsonl")).unwrap_or_default();
    assert!(
        inbox
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .any(|event| { event["h"] == ah_engine::defaults::text("script.load_error_counter") && event["k"] == "check" && event["o"] == "error" }),
        "counted as a failed load: {inbox}"
    );
}

/// The same through the real CPU limit: the interrupted real script on the real-shape fixture.
#[test]
fn a_swarm_guard_interrupted_by_the_cpu_limit_lets_the_spawn_through() {
    let h = scratch("cost-cpu");
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"maxConcurrentAgents":100000}}"#);
    put(&h, "t.jsonl", &big_transcript());
    tracked_spread(&h, 5);
    let (code, out, err) = check(&h, &[("AH_ENGINE_SCRIPT_TIME_MS", "1")]);
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("swarm-guard guard could not run") && out.contains("it ran past its CPU limit"), "{out}");
}

/// The text of the closed-guard block points at a step that exists (the owner override directory does not exist by default).
#[test]
fn the_fail_closed_block_text_names_a_real_step() {
    let _ = ah_engine::defaults::text("script.ext"); // loads the defaults
    let t = ah_engine::defaults::render("script.msg_fail_closed", &[("check", &"git"), ("why", &"boom")]);
    assert!(t.contains("/anti-hall:doctor") && !t.contains("~/.anti-hall/logic"), "{t}");
}

/// Once per session and check: a second failure of the same session's swarm-guard is told no more.
#[test]
fn the_swarm_guard_failure_notice_is_told_once_per_session() {
    let _ = ah_engine::defaults::text("script.ext");
    assert_eq!(ah_engine::script::failure_mode("swarm-guard"), "open");
    ah_engine::script::set_session("swarm-cost-session");
    let first = ah_engine::script::failed("swarm-guard", "PreToolUse", "boom");
    assert!(matches!(&first, ah_engine::checks::Verdict::Advisory(j) if j.contains("swarm-guard") && j.contains("boom")), "{first:?}");
    assert_eq!(ah_engine::script::failed("swarm-guard", "PreToolUse", "boom"), ah_engine::checks::Verdict::Allow);
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_tree(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// D15 on the last-resort path: the editable script.toml is malformed and no last-known-good copy exists, so the engine answers
/// from `defaults.pristine`; there swarm-guard must still fail open (exit 0, one notice), not return exit 2 BLOCKED.
#[test]
fn a_failing_swarm_guard_still_fails_open_when_the_engine_runs_on_the_pristine_copy() {
    let h = scratch("cost-pristine");
    put(&h, ".anti-hall/settings.json", NO_CAP);
    put(&h, "t.jsonl", "");
    put(&h, ".anti-hall/logic/swarm-guard.js", "throw new Error('injected');\n");
    let plugin = h.join("plugin");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    copy_tree(&src.join("engine"), &plugin.join("engine"));
    copy_tree(&src.join("hooks"), &plugin.join("hooks"));
    let edited = plugin.join("engine/defaults/script.toml");
    std::fs::write(&edited, "[script\nnot toml").unwrap();
    assert!(!h.join("engine-state/defaults.lkg").exists(), "no last-known-good copy exists");
    let root = plugin.to_string_lossy().into_owned();
    let (code, out, err) = run(
        &h,
        &["hook", "--event", "PreToolUse", "--tool", "Agent"],
        &payload(&h),
        &[("AH_ENGINE_DISPATCH_IN_PROCESS", "1"), ("AH_ENGINE_PLUGIN_ROOT", &root)],
    );
    assert_eq!(code, 0, "a failed swarm-guard on the pristine copy must not refuse the spawn: {out} {err}");
    assert!(!out.contains("BLOCKED") && !err.contains("BLOCKED"), "not blocked: {out} {err}");
    let why = "swarm-guard: Error: injected";
    let expected = ah_engine::defaults::render("script.msg_load_failure", &[("why", &why)]);
    let notice: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(notice[ah_engine::defaults::text("script.notice_key")], expected, "exactly the configured load notice: {out}");
}

/// The pinned pristine `script.toml` predates the shared-include settings; they ship in `script_shared.toml`, mirrored in the pristine
/// copy, so the engine loads it and answers. Here the editable `script.toml` is malformed and no last-known-good copy exists, so the
/// engine runs on `defaults.pristine`, and the owner's cap still refuses an over-cap spawn there (a true positive, not only a
/// fail-open).
#[test]
fn an_over_cap_spawn_is_still_refused_when_the_engine_runs_on_the_pristine_copy() {
    let h = scratch("cost-pristine-cap");
    put(&h, ".anti-hall/settings.json", r#"{"guards":{"maxConcurrentAgents":6}}"#);
    put(&h, "t.jsonl", &big_transcript());
    tracked_spread(&h, 5);
    let plugin = h.join("plugin");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    copy_tree(&src.join("engine"), &plugin.join("engine"));
    copy_tree(&src.join("hooks"), &plugin.join("hooks"));
    let pristine = std::fs::read_to_string(plugin.join("engine/defaults.pristine/script.toml")).unwrap();
    assert!(!pristine.contains("shared_includes"), "the pinned pristine script.toml predates the shared-include settings");
    let shared = String::from_utf8(crate::common::pristine_bytes(&plugin, "script_shared.toml")).unwrap();
    assert!(shared.contains("script.shared_includes"), "the pristine copy carries the shared-include settings in script_shared.toml");
    for key in ["script.lib_section_open", "script.lib_section_close", "script.msg_stale_lib", "doctor_msg.head_stale_lib", "doctor_msg.stale_lib"] {
        let (table, name) = key.split_once('.').unwrap();
        let header = format!("[{table}.{name}]");
        assert!(shared.contains(&header), "the pristine script_shared.toml carries {key}, so the script layer loads on the failover copy");
        assert!(!pristine.contains(&header), "{key} must not be in the pinned pristine script.toml");
    }
    std::fs::write(plugin.join("engine/defaults/script.toml"), "[script\nnot toml").unwrap();
    let root = plugin.to_string_lossy().into_owned();
    let (code, out, err) = run(
        &h,
        &["hook", "--event", "PreToolUse", "--tool", "Agent"],
        &payload(&h),
        &[("AH_ENGINE_DISPATCH_IN_PROCESS", "1"), ("AH_ENGINE_PLUGIN_ROOT", &root)],
    );
    assert_eq!(code, 2, "{out} {err}");
    assert!(out.contains("agents are running (limit 6, your guards.maxConcurrentAgents cap)"), "{out}");
}

#[test]
fn two_guard_processes_observe_the_same_tracker_without_rewriting_it() {
    let h = scratch("cost-parallel");
    put(&h, ".anti-hall/settings.json", NO_CAP);
    put(&h, "t.jsonl", &big_transcript());
    let ts = ah_engine::isotime::iso(ah_engine::health::now_ms() as i64);
    for id in tracked_spread(&h, 14) {
        let rel = format!(".claude/projects/p/s/subagents/agent-{id}.jsonl");
        let line = json!({"type":"assistant","timestamp":ts,"message":{"content":[{"type":"text","text":"working"}]}});
        put(&h, &rel, &format!("{line}\n"));
    }
    // Each process compares two reads and uses the second for its verdict.
    // The guard projection unit tests check cache hits by object identity.
    put(
        &h,
        ".anti-hall/logic/lib/99-warm.js",
        r#"
        (function () {
            var read = ah.transcript.trackedAgents;
            ah.transcript.trackedAgents = function (p) {
                var first = read(p), second = read(p);
                if (JSON.stringify(first) !== JSON.stringify(second)) throw new Error("tracker rows changed");
                return second;
            };
        })();
    "#,
    );
    let path = h.join(".anti-hall/agent-tracker/state.json");
    let before = std::fs::read(&path).unwrap();
    std::thread::scope(|scope| {
        let check_one = || {
            let (code, out, err) = check(&h, &[]);
            assert_eq!(code, 2, "{out} {err}");
            assert_eq!(block_count(&out), Some(14), "{out}");
        };
        let other = scope.spawn(check_one);
        check_one();
        other.join().unwrap();
    });
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn empty_launch_list_skips_only_the_ceiling_tracker_read() {
    for (case, settings, want_reads, want_code) in [("empty-ceiling", NO_CAP, 0, 0), ("empty-owner-cap", r#"{"guards":{"maxConcurrentAgents":1}}"#, 1, 2)] {
        let h = scratch(case);
        put(&h, ".anti-hall/settings.json", settings);
        put(&h, "t.jsonl", "{}\n");
        tracked_spread(&h, 2);
        put(
            &h,
            ".anti-hall/logic/lib/99-count.js",
            r#"
            (function () {
                var original = ah.transcript.trackedAgents, calls = 0;
                function save() { ah.state.writeAtomic('.anti-hall/tracker-count.json', JSON.stringify(calls)); }
                ah.transcript.agents = function () { save(); return { rows: [], unsure: false }; };
                ah.transcript.trackedAgents = function (p) { calls++; save(); return original(p); };
            })();
        "#,
        );
        let (code, out, err) = check(&h, &[]);
        assert_eq!(code, want_code, "{case}: {out} {err}");
        let count = std::fs::read_to_string(h.join(".anti-hall/tracker-count.json")).unwrap();
        assert_eq!(count.trim(), want_reads.to_string(), "{case}");
    }
}
