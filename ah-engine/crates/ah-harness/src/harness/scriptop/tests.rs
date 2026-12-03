//! `ah.harness.run`: admission as an automatic (lookup) caller, the timeout and output bounds, the result shape, and the output the
//! child Stop gate reads. A scripted runner starts no process; the CLIs are scratch files on the request PATH.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

use super::*;
use crate::harness::tele::MemSink;
use std::sync::Mutex;

struct Scripted {
    reply: RunResult,
    seen: Mutex<Vec<RunSpec>>,
}

impl Runner for Scripted {
    fn run(&self, spec: &RunSpec) -> RunResult {
        self.seen.lock().unwrap().push(spec.clone());
        self.reply.clone()
    }
}

fn says(status: i32, stdout: &str) -> Scripted {
    Scripted { reply: RunResult { ok: status == 0, status: Some(status), stdout: stdout.into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) }
}

fn registry() -> Registry {
    crate::defaults::init().unwrap();
    let mut reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
    reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
    reg
}

/// A request environment whose PATH holds the named CLIs (scratch files); `extra` is the harness's own evidence.
fn env(tag: &str, clis: &[&str], extra: &[(&str, &str)]) -> EnvMap {
    let dir = crate::testtmp::path(format!("scriptop-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for c in clis {
        std::fs::write(dir.join(c), "").unwrap();
        // executable, as a CLI the child's own PATH lookup would find
        std::fs::set_permissions(dir.join(c), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    let mut e: EnvMap = extra.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    e.insert("PATH".into(), dir.display().to_string());
    e.insert("HOME".into(), "/nonexistent-home".into());
    e
}

const CHILD: [(&str, &str); 3] = [("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_REPO_ID", "r-1"), ("DEVSWARM_SOURCE_BRANCH", "feat/x")];

fn go(reg: &Registry, env: &EnvMap, op: &str, args: &str, timeout: Option<u64>, r: &Scripted) -> Value {
    run(reg, env, &Call { op, args, timeout_ms: timeout, bin: None }, r, &MemSink::default())
}

/// The count of DevSwarm's `message-count`: the op's own reading (map `count|unread|unreadCount|total|pending`) and the gate's reading
/// (the first number of the raw output, `cg_probe_count_re`) of the same bytes, for every shape. The op map differs from the regex
/// (`{"messages":1,"total":0}` is 0 to the map and 1 to the regex), so the child gate keeps the regex over `raw` for DevSwarm.
#[test]
fn the_op_hands_the_gate_the_raw_output_so_the_gate_keeps_its_own_first_number_reading() {
    let reg = registry();
    let e = env("shapes", &["hivecontrol"], &CHILD);
    let re = regex::Regex::new(crate::defaults::text("devswarm_gates.cg_probe_count_re")).unwrap();
    let gate = |raw: &str| re.find(raw.trim()).and_then(|m| m.as_str().parse::<i64>().ok()).filter(|n| *n >= 0);
    // (stdout, the op's count, the gate's count)
    let shapes: [(&str, Option<i64>, Option<i64>); 7] = [
        (r#"{"count":3}"#, Some(3), Some(3)),
        (r#"{"unread":2}"#, Some(2), Some(2)),
        (r#"{"messages":1,"total":0}"#, Some(0), Some(1)),
        (r#"{"count":0}"#, Some(0), Some(0)),
        ("4", None, Some(4)),
        ("4 unread messages", None, Some(4)),
        (r#"{"error":"none"}"#, None, None),
    ];
    for (raw, op_count, gate_count) in shapes {
        let r = says(0, raw);
        let out = go(&reg, &e, "msg.count", "{}", Some(5000), &r);
        assert_eq!(out["served"], json!(true), "{raw}");
        assert_eq!((out["ran"].as_bool(), out["status"].as_i64(), out["raw"].as_str()), (Some(true), Some(0), Some(raw)), "{raw}");
        assert_eq!(out["harness"], json!("devswarm"));
        let got = out["rows"].get(0).and_then(|r| r["count"].as_i64());
        assert_eq!(got, op_count, "the op's reading of {raw}");
        assert_eq!(gate(out["raw"].as_str().unwrap()), gate_count, "the gate's reading of {raw}");
        assert_eq!(r.seen.lock().unwrap()[0].args, vec!["workspace", "message-count"], "devswarm's argv, unchanged");
    }
}

#[test]
fn a_missing_cli_is_absent_and_a_failing_one_ran_with_its_status_and_is_not_ok() {
    let reg = registry();
    let none = env("absent", &[], &CHILD);
    let r = says(0, "{}");
    let out = go(&reg, &none, "msg.count", "{}", None, &r);
    assert_eq!((out["absent"].as_bool(), out["ok"].as_bool(), out["ran"].as_bool()), (Some(true), Some(false), Some(false)), "{out}");
    assert!(r.seen.lock().unwrap().is_empty(), "nothing started");
    let e = env("fails", &["hivecontrol"], &CHILD);
    let out = go(&reg, &e, "msg.count", "{}", None, &says(2, "boom"));
    assert_eq!((out["absent"].as_bool(), out["ok"].as_bool(), out["ran"].as_bool(), out["status"].as_i64()), (Some(false), Some(false), Some(true), Some(2)), "{out}");
    // a host that was stopped at the timeout
    let killed = Scripted { reply: RunResult { timed_out: true, stdout: "3".into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
    let out = go(&reg, &e, "msg.count", "{}", None, &killed);
    assert_eq!((out["ok"].as_bool(), out["killed"].as_bool(), out["ran"].as_bool()), (Some(false), Some(true), Some(true)), "{out}");
    // more output than the cap
    let big = Scripted { reply: RunResult { ok: true, status: Some(0), truncated: true, stdout: "3".into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
    assert_eq!(go(&reg, &e, "msg.count", "{}", None, &big)["truncated"], json!(true));
}

/// A script is an automatic caller with no authority: the table that gates every other caller refuses everything but a read, before
/// a process starts.
#[test]
fn a_script_cannot_run_a_delete_a_destructive_read_a_write_or_an_unclassified_op() {
    let reg = registry();
    let e = env("refuse", &["hivecontrol"], &CHILD);
    for (op, args) in [
        ("workspace.delete", r#"{"id":"w-1"}"#),
        ("msg.take", "{}"),
        ("msg.watch", r#"{"interval":"1","timeout":"1"}"#),
        ("workspace.archive", r#"{"id":"w-1"}"#),
        ("msg.send", r#"{"to":"x","subject":"s","body":"b"}"#),
        ("workspace.merge", "{}"),
        ("no.such.op", "{}"),
    ] {
        let r = says(0, "{}");
        let out = go(&reg, &e, op, args, Some(1000), &r);
        assert_eq!((out["ok"].as_bool(), out["ran"].as_bool(), out["absent"].as_bool()), (Some(false), Some(false), Some(false)), "{op}: {out}");
        assert!(!out["error"].as_str().unwrap().is_empty(), "{op} says why");
        assert!(r.seen.lock().unwrap().is_empty(), "{op}: no process started");
    }
    // the refusal is the table's, and it is recorded as a lookup call
    let sink = MemSink::default();
    let _ = run(&reg, &e, &Call { op: "workspace.delete", args: r#"{"id":"w-1"}"#, timeout_ms: None, bin: None }, &says(0, "{}"), &sink);
    let ev = sink.0.lock().unwrap().clone();
    assert_eq!((ev[0]["op"].as_str(), ev[0]["caller"].as_str(), ev[0]["outcome"].as_str()), (Some("workspace.delete"), Some("lookup"), Some("refused")));
}

#[test]
fn an_edited_unreviewed_harness_file_is_held_for_scripts() {
    let mut reg = registry();
    let d = reg.harnesses.iter_mut().find(|h| h.name == "devswarm").unwrap();
    (d.pristine_identical, d.sha256) = (false, "edited-not-trusted".into());
    let e = env("untrusted", &["hivecontrol"], &CHILD);
    let r = says(0, r#"{"count":1}"#);
    let out = go(&reg, &e, "msg.count", "{}", None, &r);
    assert_eq!((out["ok"].as_bool(), out["ran"].as_bool()), (Some(false), Some(false)), "{out}");
    assert!(r.seen.lock().unwrap().is_empty());
}

#[test]
fn the_runner_gets_the_deadline_left_and_the_output_cap_from_config() {
    let reg = registry();
    let e = env("bounds", &["hivecontrol"], &CHILD);
    let scale = crate::defaults::num("script.exec_timeout_scale").max(1);
    let cap = crate::defaults::num("script.exec_output_max_bytes");
    // exact: the budget (see `one_scaled_deadline...`) minus the little wall-clock time the call itself has used before its process starts;
    // that elapsed time is the one thing a test cannot pin, so the bound is "at most the budget, and within a second of it"
    for (ask, budget) in [(Some(1000), 1000 * scale), (Some(50_000), 5000 * scale), (None, 5000 * scale)] {
        let r = says(0, r#"{"count":1}"#);
        go(&reg, &e, "msg.count", "{}", ask, &r);
        let s = r.seen.lock().unwrap()[0].clone();
        assert!(s.timeout_ms <= budget && s.timeout_ms + 1000 >= budget, "ask {ask:?}: {} of {budget}", s.timeout_ms);
        assert_eq!(s.cap_bytes, cap);
    }
    assert!(crate::defaults::num("harness.script_timeout_max_ms") >= 100);
}

/// ONE scaled absolute deadline covers the whole call: the budget is the least of the ask, the ceiling and every timeout the op chain
/// names (times the scale), every process is clamped to what is left, the op's own timeout is scaled like the budget, and nothing starts
/// once the deadline is spent. The values are exact: the clock is a parameter of the pure functions.
#[test]
fn one_scaled_deadline_covers_the_op_chain_and_every_process_is_clamped_to_what_is_left() {
    crate::defaults::init().unwrap();
    let reg = registry();
    let ds = reg.get("devswarm").unwrap();
    let orca = reg.get("orca").unwrap();
    let ceiling = crate::defaults::num("harness.script_timeout_max_ms");
    // devswarm msg.count names 5000; orca's count derives from a peek that names 10000 (the base op's timeout counts)
    assert_eq!(budget_ms(ds, "msg.count", Some(1000), ceiling), Ok(1000), "the script can lower it");
    assert_eq!(budget_ms(ds, "msg.count", Some(60_000), ceiling), Ok(5000), "never past the op's own");
    assert_eq!(budget_ms(ds, "msg.count", None, ceiling), Ok(5000), "no ask: the op's own");
    assert_eq!(budget_ms(ds, "msg.count", Some(60_000), 2000), Ok(2000), "nor past the ceiling");
    assert_eq!(budget_ms(orca, "msg.count", Some(60_000), ceiling), Ok(10_000), "a derived op takes its base's timeout");
    assert_eq!(budget_ms(orca, "msg.count", Some(3000), ceiling), Ok(3000));
    let inner = says(0, "{}");
    let scale = 5;
    let b = Bounded { inner: &inner, started: Instant::now(), budget: Duration::from_millis(5000 * scale), out_cap: 100, scale };
    let spec = RunSpec { timeout_ms: 5000, cap_bytes: 0, bin: Some("cli".into()), ..RunSpec::default() };
    let at = |elapsed_ms: u64, spec: &RunSpec| b.bound_at(spec, Duration::from_millis(elapsed_ms));
    assert_eq!(at(0, &spec).unwrap().timeout_ms, 25_000, "the op's 5000 ms is scaled like the budget: never shorter than ah.exec would run");
    assert_eq!(at(20_000, &spec).unwrap().timeout_ms, 5000, "after 20 s of the 25 s deadline, 5 s are left");
    assert_eq!(at(24_999, &spec).unwrap().timeout_ms, 1);
    assert!(at(25_000, &spec).is_none() && at(99_000, &spec).is_none(), "nothing starts at or past the deadline");
    assert_eq!(at(0, &RunSpec { timeout_ms: 200, ..spec.clone() }).unwrap().timeout_ms, 1000, "a probe's own (scaled) bound still applies");
    assert_eq!((at(0, &spec).unwrap().cap_bytes, at(0, &RunSpec { cap_bytes: 5000, ..spec.clone() }).unwrap().cap_bytes, at(0, &RunSpec { cap_bytes: 7, ..spec.clone() }).unwrap().cap_bytes), (100, 100, 7));
    let spent = Bounded { budget: Duration::ZERO, ..b };
    let r = spent.run(&spec);
    assert!(r.timed_out && inner.seen.lock().unwrap().is_empty(), "a spent deadline starts no process");
}

/// A SQLite-backed op reads rows with no deadline and no byte cap: a script is refused it (the op is `read` class and trusted).
#[test]
fn a_sqlite_backed_op_is_refused_for_a_script() {
    let mut reg = registry();
    let d = reg.harnesses.iter_mut().find(|h| h.name == "devswarm").unwrap();
    let parse: crate::harness::schema::Parse = toml::from_str("format = \"sqlite\"\nsource = \"app\"\nmap = { id = \"id\" }").unwrap();
    d.file.ops.get_mut("msg.peek").unwrap().parse = Some(parse);
    let e = env("sqlite", &["hivecontrol"], &CHILD);
    let r = says(0, "{}");
    let out = go(&reg, &e, "msg.peek", "{}", None, &r);
    assert_eq!((out["ok"].as_bool(), out["ran"].as_bool(), out["served"].as_bool()), (Some(false), Some(false), Some(true)), "{out}");
    assert!(out["error"].as_str().unwrap().contains("SQLite"), "{out}");
    assert!(r.seen.lock().unwrap().is_empty());
}

/// The CLI a script has chosen runs by its declared name through the request PATH; another name is refused.
#[test]
fn a_script_runs_the_cli_it_named_and_only_the_declared_one() {
    let reg = registry();
    let e = env("named", &["hivecontrol"], &CHILD);
    let r = says(0, r#"{"count":1}"#);
    let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: None, bin: Some("hivecontrol") }, &r, &MemSink::default());
    assert_eq!(out["ok"], json!(true), "{out}");
    let want = format!("{}/hivecontrol", e["PATH"]);
    assert_eq!(r.seen.lock().unwrap()[0].bin.as_deref(), Some(want.as_str()), "the executable the request PATH finds is the one that runs");
    let r = says(0, "{}");
    let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: None, bin: Some("/bin/sh") }, &r, &MemSink::default());
    assert_eq!((out["ok"].as_bool(), out["ran"].as_bool()), (Some(false), Some(false)), "{out}");
    assert!(r.seen.lock().unwrap().is_empty());
}

/// Conflicting PATH entries, override and saved-path variables: with the script's own CLI named, the op runs by name through the
/// request PATH (what a direct `ah.exec` would run), never the harness resolver's override or saved path. Run for real on stubs.
#[test]
fn a_named_cli_is_the_one_the_request_path_finds_not_an_override_or_saved_binary() {
    crate::defaults::init().unwrap();
    let reg = registry();
    let stub = |tag: &str, out: &str| {
        let dir = crate::testtmp::path(format!("scriptop-conflict-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("hivecontrol");
        std::fs::write(&f, format!("#!/bin/sh\nprintf '%s' '{out}'\n")).unwrap();
        std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        dir
    };
    let (first, second) = (stub("a", r#"{"count":1}"#), stub("b", r#"{"count":9}"#));
    let mut e = env("conflict", &[], &CHILD);
    e.insert("PATH".into(), format!("{}:{}", first.display(), second.display()));
    // the override and the saved path the harness resolver prefers, both pointing at the second CLI
    let bin = &reg.get("devswarm").unwrap().file.harness.bin;
    e.insert(bin.env_override.clone().unwrap(), format!("{}/hivecontrol", second.display()));
    let saved_home = crate::testtmp::path(format!("scriptop-conflict-home-{}", std::process::id()));
    std::fs::create_dir_all(saved_home.join(".anti-hall/devswarm")).unwrap();
    std::fs::write(saved_home.join(".anti-hall/devswarm/hivecontrol-path.json"), json!({"hivecontrol": format!("{}/hivecontrol", second.display())}).to_string()).unwrap();
    e.insert("HOME".into(), saved_home.display().to_string());
    assert_eq!(
        crate::harness::detect::resolve_bin(&reg.get("devswarm").unwrap().file, &e).unwrap(),
        std::path::PathBuf::from(format!("{}/hivecontrol", second.display())),
        "the harness resolver would pick the override, not the first PATH entry"
    );
    let runner = ScriptRunner { env: &e };
    let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &runner, &MemSink::default());
    assert_eq!((out["ok"].as_bool(), out["raw"].as_str()), (Some(true), Some(r#"{"count":1}"#)), "the first PATH entry's CLI ran: {out}");
}

/// The shipped Orca count needs a mailbox: the terminal handle the identity declares; without a handle it is refused (never 0).
#[test]
fn the_shipped_orca_count_binds_the_terminal_handle_and_is_refused_without_one() {
    let reg = registry();
    let orca = reg.get("orca").unwrap();
    let with = env("orca-handle", &["orca"], &[("ORCA_TERMINAL_HANDLE", "term_7")]);
    let without = env("orca-nohandle", &["orca"], &[("ORCA_AGENT_SESSION_ID", "s-1"), ("ORCA_STRUCTURED_SESSION", "1")]);
    let field = crate::defaults::text("harness.field_terminal_handle");
    let ident = |e: &EnvMap| crate::harness::detect::identity(&orca.file, e, &|_, _| None).get(field).cloned().flatten();
    assert_eq!((ident(&with).as_deref(), ident(&without)), (Some("term_7"), None), "the declared identity carries the terminal handle");
    let peek = r#"{"ok":true,"result":{"messages":[{"id":"m1"}]}}"#;
    let r = says(0, peek);
    let out = go(&reg, &with, "msg.count", &json!({"mailbox": "term_7"}).to_string(), None, &r);
    assert_eq!((out["ok"].as_bool(), out["rows"][0]["count"].as_i64()), (Some(true), Some(1)), "{out}");
    assert!(r.seen.lock().unwrap()[0].args.windows(2).any(|w| w == ["--terminal", "term_7"]), "{:?}", r.seen.lock().unwrap());
    let r = says(0, peek);
    let out = go(&reg, &without, "msg.count", "{}", None, &r);
    assert_eq!((out["ok"].as_bool(), out["ran"].as_bool()), (Some(false), Some(false)), "{out}");
    assert!(r.seen.lock().unwrap().is_empty());
}

/// A helper that keeps stdout open past the CLI's exit makes the run UNREAD: no answer (never the short "0" the CLI printed first),
/// and the leftover process is taken down with the child's process group.
#[test]
fn a_helper_holding_stdout_open_gives_no_answer_and_is_killed() {
    crate::defaults::init().unwrap();
    let dir = crate::testtmp::path(format!("scriptop-unread-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pidfile = dir.join("helper.pid");
    let script = format!("printf 0; sleep 25 & echo $! > {}; exit 0", pidfile.display());
    let env: EnvMap = [("PATH".to_string(), "/bin:/usr/bin".to_string())].into();
    let runner = ScriptRunner { env: &env };
    let spec = RunSpec { bin: Some("/bin/sh".into()), args: vec!["-c".into(), script], timeout_ms: 1500, cap_bytes: 1000, ..RunSpec::default() };
    let r = runner.run(&spec);
    assert_eq!((r.stdout.as_str(), r.status, r.ok, r.timed_out), ("", None, false, false), "unread output is no answer: {r:?}");
    assert!(r.error.is_some());
    let pid: i32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
    let mut alive = true;
    for _ in 0..50 {
        // SAFETY: signal 0 only checks that the process exists.
        alive = unsafe { libc::kill(pid, 0) } == 0;
        if !alive {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!alive, "the helper holding the pipe was killed with the group");
    // a clean run still answers, its output cut at the cap
    let ok = runner.run(&RunSpec { args: vec!["-c".into(), "printf 0123456789".into()], cap_bytes: 4, ..spec.clone() });
    assert_eq!((ok.ok, ok.stdout.as_str(), ok.truncated), (true, "0123", true), "{ok:?}");
    // stopped at the deadline: killed, no hang
    let slow = runner.run(&RunSpec { args: vec!["-c".into(), "sleep 20".into()], timeout_ms: 300, ..spec });
    assert!(slow.timed_out && !slow.ok, "{slow:?}");
}

/// Under Orca the op is Orca's `msg.count` (a count of `msg.peek`, which needs a mailbox). A script has none to bind, so the run is
/// refused before any process: not ok, not absent, never a zero. With a mailbox named it counts.
#[test]
fn under_orca_a_count_with_no_mailbox_is_refused_never_zero_and_with_one_it_counts() {
    let reg = registry();
    let e = env("orca", &["orca"], &[("ORCA_AGENT_SESSION_ID", "s-1"), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_ENVIRONMENT", "")]);
    let r = says(0, r#"{"ok":true,"result":{"messages":[{"id":"m1"},{"id":"m2"}]}}"#);
    let out = go(&reg, &e, "msg.count", "{}", Some(5000), &r);
    assert_eq!((out["harness"].as_str(), out["ok"].as_bool(), out["ran"].as_bool(), out["absent"].as_bool()), (Some("orca"), Some(false), Some(false), Some(false)), "{out}");
    assert!(out["rows"].as_array().unwrap().is_empty());
    assert!(r.seen.lock().unwrap().is_empty());
    let out = go(&reg, &e, "msg.count", r#"{"mailbox":"term_1"}"#, Some(1000), &r);
    assert_eq!((out["ok"].as_bool(), out["rows"][0]["count"].as_i64()), (Some(true), Some(2)), "{out}");
    let spent = r.seen.lock().unwrap()[0].clone();
    assert!(spent.timeout_ms <= 1000 * crate::defaults::num("script.exec_timeout_scale").max(1), "the bound reaches the base op of a derived count");
}

#[test]
fn no_serving_harness_and_bad_arguments_run_nothing() {
    let reg = registry();
    let r = says(0, "{}");
    let out = go(&reg, &env("none", &["hivecontrol"], &[]), "msg.count", "{}", None, &r);
    assert_eq!((out["served"].as_bool(), out["ok"].as_bool()), (Some(false), Some(false)), "{out}");
    let e = env("args", &["hivecontrol"], &CHILD);
    for bad in ["[1]", "not json", r#"{"id":1}"#] {
        let out = go(&reg, &e, "msg.count", bad, None, &r);
        assert_eq!((out["served"].as_bool(), out["ok"].as_bool()), (Some(true), Some(false)), "{bad}");
    }
    assert!(r.seen.lock().unwrap().is_empty());
}

/// End to end on the real runner: a `hivecontrol` that prints a short count and leaves a helper holding stdout is an UNKNOWN answer
/// (ran false), not the short count.
#[test]
fn a_cli_that_leaves_a_helper_on_stdout_is_not_a_run_through_the_whole_call() {
    crate::defaults::init().unwrap();
    let reg = registry();
    let dir = crate::testtmp::path(format!("scriptop-e2e-unread-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("hivecontrol");
    std::fs::write(&f, "#!/bin/sh\nprintf 0\n/bin/sleep 25 &\nexit 0\n").unwrap();
    std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut e = env("e2e-unread", &[], &CHILD);
    e.insert("PATH".into(), dir.display().to_string());
    let started = Instant::now();
    let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &ScriptRunner { env: &e }, &MemSink::default());
    assert_eq!((out["ran"].as_bool(), out["raw"].as_str(), out["status"].as_i64()), (Some(false), Some(""), None), "{out} after {:?}", started.elapsed());
}

/// A runner that answers by the argv it is given (the host's `--version` apart from its count).
struct ByArgs {
    version: Option<(i32, &'static str)>,
    count: RunResult,
    seen: Mutex<Vec<RunSpec>>,
}

impl Runner for ByArgs {
    fn run(&self, spec: &RunSpec) -> RunResult {
        self.seen.lock().unwrap().push(spec.clone());
        match (spec.args.first().map(String::as_str), self.version) {
            (Some("--version"), Some((status, text))) => RunResult { ok: status == 0, status: Some(status), stdout: text.into(), ..RunResult::default() },
            (Some("--version"), None) => RunResult { missing: true, ..RunResult::default() },
            _ => self.count.clone(),
        }
    }
}

/// Finding 5: a version-gated read is refused unless the version check of the executable that will run SUCCEEDED and is new enough.
#[test]
fn a_version_gated_read_needs_a_successful_version_check_of_the_executable_that_runs() {
    let mut reg = registry();
    reg.harnesses.iter_mut().find(|h| h.name == "devswarm").unwrap().file.ops.get_mut("msg.count").unwrap().min_version = Some("2.5.3".into());
    let counted = RunResult { ok: true, status: Some(0), stdout: r#"{"count":1}"#.into(), ..RunResult::default() };
    let want = |tag: &str, version: Option<(i32, &'static str)>, ok: bool| {
        let e = env(&format!("verg-{tag}"), &["hivecontrol"], &CHILD);
        let r = ByArgs { version, count: counted.clone(), seen: Mutex::new(Vec::new()) };
        let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &r, &MemSink::default());
        assert_eq!(out["ok"].as_bool(), Some(ok), "{tag}: {out}");
        let seen = r.seen.lock().unwrap().clone();
        let exe = format!("{}/hivecontrol", e["PATH"]);
        assert!(seen.iter().all(|s| s.bin.as_deref() == Some(exe.as_str())), "{tag}: the version check and the run use the one PATH executable: {seen:?}");
        assert_eq!(seen.iter().any(|s| s.args.first().map(String::as_str) != Some("--version")), ok, "{tag}: the count runs only when the gate is passed");
        out
    };
    want("new", Some((0, "hivecontrol 2.6.0")), true);
    want("exact", Some((0, "hivecontrol 2.5.3")), true);
    let old = want("old", Some((0, "hivecontrol 2.5.2")), false);
    assert_eq!(old["ran"], json!(false), "{old}");
    let failed = want("failed", Some((3, "")), false);
    assert_eq!(failed["ran"], json!(false), "{failed}");
    want("unreadable", Some((0, "no version here")), false);
    want("missing", None, false);
}

/// Findings 3 and 5: output cut at the cap, or rows that are not a real array, are no answer: only an explicit empty array is a count of 0.
#[test]
fn a_count_needs_a_complete_answer_with_a_real_messages_array_and_only_an_empty_one_is_zero() {
    let reg = registry();
    let e = env("orca-complete", &["orca"], &[("ORCA_AGENT_SESSION_ID", "s-1"), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_ENVIRONMENT", "")]);
    let count = |stdout: &str, truncated: bool| {
        let r = Scripted { reply: RunResult { ok: true, status: Some(0), truncated, stdout: stdout.into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
        go(&reg, &e, "msg.count", r#"{"mailbox":"term_1"}"#, Some(5000), &r)
    };
    let zero = count(r#"{"ok":true,"result":{"messages":[]}}"#, false);
    assert_eq!((zero["ok"].as_bool(), zero["rows"][0]["count"].as_i64()), (Some(true), Some(0)), "an explicit empty array is 0: {zero}");
    let two = count(r#"{"ok":true,"result":{"messages":[{"id":"a"},{"id":"b"}]}}"#, false);
    assert_eq!(two["rows"][0]["count"].as_i64(), Some(2), "{two}");
    for bad in [r#"{"ok":true,"result":{}}"#, r#"{"ok":true,"result":{"messages":null}}"#, r#"{"ok":true,"result":{"messages":"none"}}"#, r#"{"ok":true,"result":{"messages":{"id":"a"}}}"#, r#"{"ok":true}"#, "not json"] {
        let out = count(bad, false);
        assert_eq!(out["ok"].as_bool(), Some(false), "{bad} is unknown, never 0: {out}");
        assert!(out["rows"].as_array().unwrap().is_empty(), "{bad}: no normalized row is handed out: {out}");
    }
    let cut = count(r#"{"ok":true,"result":{"messages":[]}}"#, true);
    assert_eq!((cut["ok"].as_bool(), cut["truncated"].as_bool()), (Some(false), Some(true)), "a truncated answer is no answer: {cut}");
    assert!(cut["rows"].as_array().unwrap().is_empty(), "{cut}");
}

/// Finding 4: when the script named its CLI, only its PATH search says 'absent'; a CLI that is found and then fails to start is unknown.
#[test]
fn a_named_cli_that_fails_to_start_is_not_absent() {
    let reg = registry();
    let dir = crate::testtmp::path(format!("scriptop-nostart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("hivecontrol");
    std::fs::write(&f, "#!/nonexistent/interpreter\n").unwrap();
    std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut e = env("nostart", &[], &CHILD);
    e.insert("PATH".into(), dir.display().to_string());
    let named = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &ScriptRunner { env: &e }, &MemSink::default());
    assert_eq!((named["ok"].as_bool(), named["absent"].as_bool(), named["ran"].as_bool()), (Some(false), Some(false), Some(false)), "{named}");
    // the PATH search itself finding nothing is still absent
    let none = env("nostart-none", &[], &CHILD);
    let gone = run(&reg, &none, &Call { op: "msg.count", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &ScriptRunner { env: &none }, &MemSink::default());
    assert_eq!((gone["absent"].as_bool(), gone["ran"].as_bool()), (Some(true), Some(false)), "{gone}");
}

/// Finding 1, end to end on the real runner: one deadline bounds the whole call, so a CLI that outlives it is killed (its group too) and
/// is no answer.
#[test]
fn a_cli_that_outlives_the_one_deadline_is_killed_and_is_no_answer() {
    let reg = registry();
    let dir = crate::testtmp::path(format!("scriptop-deadline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("hivecontrol");
    std::fs::write(&f, "#!/bin/sh\n/bin/sleep 30\nprintf '{\"count\":3}'\n").unwrap();
    std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut e = env("deadline", &[], &CHILD);
    e.insert("PATH".into(), dir.display().to_string());
    let scale = crate::defaults::num("script.exec_timeout_scale").max(1);
    let ask = 300;
    let t = Instant::now();
    let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: Some(ask), bin: Some("hivecontrol") }, &ScriptRunner { env: &e }, &MemSink::default());
    assert_eq!((out["ok"].as_bool(), out["killed"].as_bool(), out["raw"].as_str()), (Some(false), Some(true), Some("")), "{out}");
    assert!(t.elapsed() < Duration::from_millis(ask * scale + 3000), "stopped at the scaled deadline, not the sleep: {:?}", t.elapsed());
}

/// H1: the call's one absolute deadline rules a run whatever its preparation took: with it already passed, a run asking for a long
/// timeout of its own is no answer and nothing it prints is kept.
#[test]
fn the_calls_absolute_deadline_rules_every_run_it_starts() {
    crate::defaults::init().unwrap();
    let env: EnvMap = [("PATH".to_string(), "/bin:/usr/bin".to_string())].into();
    let runner = ScriptRunner { env: &env };
    let spec = RunSpec { bin: Some("/bin/sh".into()), args: vec!["-c".into(), "echo late".into()], timeout_ms: 60_000, cap_bytes: 1000, ..RunSpec::default() };
    let r = runner.run_by(&spec, Instant::now());
    assert!(r.timed_out && !r.ok && r.stdout.is_empty(), "a spent call deadline accepts nothing: {r:?}");
    let r = runner.run(&spec);
    assert_eq!((r.ok, r.stdout.trim()), (true, "late"), "without a call deadline the run's own bound applies: {r:?}");
}

/// M1: a version check never continues past a refused hop: a gated base behind a refused parent starts no process.
#[test]
fn a_refused_parent_never_reaches_the_version_check_of_its_gated_base() {
    let mut reg = registry();
    {
        let ds = reg.harnesses.iter_mut().find(|h| h.name == "devswarm").unwrap();
        ds.file.ops.get_mut("msg.count").unwrap().min_version = Some("2.5.3".into());
        let mut parent = ds.file.ops.get("msg.count").unwrap().clone();
        parent.derive = Some(crate::harness::schema::Derive { op: "msg.count".into(), count_rows: false });
        ds.file.ops.insert("zz.parent".into(), parent);
    }
    let e = env("refused-parent", &["hivecontrol"], &CHILD);
    let r = ByArgs { version: Some((0, "hivecontrol 2.6.0")), count: RunResult { ok: true, status: Some(0), stdout: "{}".into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
    let out = run(&reg, &e, &Call { op: "zz.parent", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &r, &MemSink::default());
    assert_eq!((out["ok"].as_bool(), out["ran"].as_bool()), (Some(false), Some(false)), "{out}");
    assert!(r.seen.lock().unwrap().is_empty(), "no probe, no version check, no run: {:?}", r.seen.lock().unwrap());
}

/// D: a parent explicitly marked unavailable is rejected by the run before it reads its base, so a version-gated base behind it is
/// never probed (the safety table admits both hops, so only the `unavailable` mark stops the chain).
#[test]
fn an_unavailable_parent_never_reaches_the_version_probe_of_its_gated_base() {
    let mut reg = registry();
    {
        let ds = reg.harnesses.iter_mut().find(|h| h.name == "devswarm").unwrap();
        ds.file.ops.get_mut("msg.peek").unwrap().min_version = Some("2.5.3".into());
        let parent = ds.file.ops.get_mut("msg.count").unwrap();
        parent.derive = Some(crate::harness::schema::Derive { op: "msg.peek".into(), count_rows: false });
        parent.unavailable = true;
    }
    let e = env("unavailable-parent", &["hivecontrol"], &CHILD);
    let r = ByArgs { version: Some((0, "hivecontrol 2.6.0")), count: RunResult { ok: true, status: Some(0), stdout: "{}".into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
    let out = run(&reg, &e, &Call { op: "msg.count", args: "{}", timeout_ms: Some(5000), bin: Some("hivecontrol") }, &r, &MemSink::default());
    assert_eq!((out["ok"].as_bool(), out["ran"].as_bool()), (Some(false), Some(false)), "{out}");
    assert!(r.seen.lock().unwrap().is_empty(), "no probe, no version check, no run: {:?}", r.seen.lock().unwrap());
}

/// E: an explicit `timeout_ms` of 0 asks for no time: nothing starts (only an absent ask takes the op's own bound).
#[test]
fn an_explicit_zero_timeout_starts_nothing_and_an_absent_one_takes_the_ops_bound() {
    let reg = registry();
    let e = env("zero-timeout", &["hivecontrol"], &CHILD);
    let r = says(0, r#"{"count":2}"#);
    let zero = go(&reg, &e, "msg.count", "{}", Some(0), &r);
    assert_eq!((zero["ok"].as_bool(), zero["ran"].as_bool()), (Some(false), Some(false)), "{zero}");
    assert!(r.seen.lock().unwrap().is_empty(), "an explicit 0 starts no process: {:?}", r.seen.lock().unwrap());
    let absent = go(&reg, &e, "msg.count", "{}", None, &r);
    assert_eq!(absent["ok"].as_bool(), Some(true), "an absent ask runs on the op's bound: {absent}");
}

/// G: a probe whose args are shaped like placeholders is not the op: the op would render (replace or drop) them, so the configured
/// probe keeps its own direct run. The literal argv of the declared op still is.
#[test]
fn a_probe_with_placeholder_shaped_args_is_not_the_op() {
    let mut reg = registry();
    let e = env("opis-placeholder", &["hivecontrol"], &CHILD);
    let argv: Vec<String> = reg.get("devswarm").unwrap().file.ops.get("msg.count").unwrap().argv.clone();
    assert!(op_runs(&reg, &e, "msg.count", "hivecontrol", &argv), "the declared literal argv is the op");
    let ds = reg.harnesses.iter_mut().find(|h| h.name == "devswarm").unwrap();
    let mut with = argv.clone();
    with.push("{mailbox?}".into());
    ds.file.ops.get_mut("msg.count").unwrap().argv = with.clone();
    assert!(!op_runs(&reg, &e, "msg.count", "hivecontrol", &with), "a placeholder in the probe args is rendered by the op: not the same command");
}

/// The PATH search takes a file only when this process may run it; the first candidate it may not run (a mode-0601 file) ends the search
/// UNKNOWN, so a later executable never clears it (dev's verdict, fail closed); an empty or RELATIVE entry is never run, and holding the
/// name it is UNKNOWN too, else skipped.
#[test]
fn the_path_search_is_unknown_at_a_file_this_process_cannot_run_and_at_every_relative_entry_holding_it() {
    use std::os::unix::fs::PermissionsExt;
    crate::defaults::init().unwrap();
    let root = crate::testtmp::path(format!("scriptop-findpath-{}", std::process::id()));
    let mk = |d: &str, mode: u32| {
        std::fs::create_dir_all(root.join(d)).unwrap();
        let f = root.join(d).join("ah-findpath-cli");
        std::fs::write(&f, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
        f
    };
    let (shadow, real) = (mk("shadow", 0o601), mk("real", 0o755));
    let key = defaults::text("devswarm_act.hc_guard_path_env").to_string();
    let mut e = EnvMap::new();
    e.insert(key.clone(), format!("{}:{}", root.join("shadow").display(), root.join("real").display()));
    // the precondition: a process with CAP_DAC_OVERRIDE (root) may execute the 0601 file through the other-execute bit alone, so for
    // it the file IS executable and may be chosen; anyone else cannot run it and the search goes on past it
    let c = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(shadow.as_os_str())).unwrap();
    // SAFETY: `c` is a valid NUL-terminated path that outlives the call; faccessat only reads it.
    let may_run_shadow = unsafe { libc::faccessat(libc::AT_FDCWD, c.as_ptr(), libc::X_OK, libc::AT_EACCESS) } == 0;
    if may_run_shadow {
        assert_eq!(find_on_path("ah-findpath-cli", &e), PathLookup::Found(shadow.clone()), "this process may run the 0601 file, so the first runnable file is chosen");
    } else {
        assert_eq!(find_on_path("ah-findpath-cli", &e), PathLookup::Unknown, "the 0601 file ends the search unknown: the later executable never clears it");
        let _ = &real;
    }
    // a relative entry that would resolve against the process directory is never run: holding the name it is unknown, never found
    let rel = pathdiff_from_cwd(&root.join("real"));
    e.insert(key.clone(), rel.clone());
    assert_eq!(find_on_path("ah-findpath-cli", &e), PathLookup::Unknown, "a relative entry holding the CLI is never run: unknown");
    // one that holds nothing is skipped, and a PATH of no candidate at all is absence
    e.insert(key, format!("{}:{}", pathdiff_from_cwd(&root.join("nothing-here")), root.join("also-nothing").display()));
    assert_eq!(find_on_path("ah-findpath-cli", &e), PathLookup::Absent, "no entry holds the name: absent");
}

/// `dir` spelled relative to the process directory (`../` up to the root, then down).
fn pathdiff_from_cwd(dir: &std::path::Path) -> String {
    let up = std::env::current_dir().unwrap().components().count() - 1;
    let mut p: Vec<String> = std::iter::repeat_n("..".to_string(), up).collect();
    p.extend(dir.components().skip(1).map(|c| c.as_os_str().to_string_lossy().into_owned()));
    p.join("/")
}
