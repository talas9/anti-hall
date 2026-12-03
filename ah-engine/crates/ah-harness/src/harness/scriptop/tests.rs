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
fn the_timeout_is_the_least_of_the_scripts_the_ops_and_the_ceiling_and_the_output_cap_is_config() {
    let reg = registry();
    let e = env("bounds", &["hivecontrol"], &CHILD);
    let scale = crate::defaults::num("script.exec_timeout_scale").max(1);
    let op_ms = 5000; // defaults/harness/devswarm.toml [ops."msg.count"]
    let seen = |asked: Option<u64>| {
        let r = says(0, r#"{"count":1}"#);
        go(&reg, &e, "msg.count", "{}", asked, &r);
        let s = r.seen.lock().unwrap()[0].clone();
        (s.timeout_ms, s.cap_bytes)
    };
    let cap = crate::defaults::num("script.exec_output_max_bytes");
    let (t, c) = seen(Some(1000));
    assert!(t > 0 && t <= 1000 * scale && t <= op_ms, "a script can lower the bound: {t}");
    assert_eq!(c, cap);
    let (t, _) = seen(Some(10 * op_ms));
    assert!(t > 0 && t <= op_ms, "and never raise it past the op's own: {t}");
    let (t, _) = seen(None);
    assert!(t > 0 && t <= op_ms, "no ask: the op's own: {t}");
    assert!(crate::defaults::num("harness.script_timeout_max_ms") >= 100);
}

/// One deadline covers the whole call: a derived op's parent timeout and a capability probe run inside it, and a process that would
/// start with nothing left does not start.
#[test]
fn one_deadline_covers_the_op_chain_and_every_process_is_clamped_to_what_is_left() {
    crate::defaults::init().unwrap();
    let inner = says(0, "{}");
    let b = Bounded { inner: &inner, started: Instant::now(), budget: Duration::from_millis(300), out_cap: 100, bin: Some("cli".into()) };
    let spec = RunSpec { timeout_ms: 60_000, cap_bytes: 0, bin: None, ..RunSpec::default() };
    let _ = b.run(&spec);
    let _ = b.run_env(&RunSpec { cap_bytes: 5000, bin: Some("other".into()), ..spec.clone() }, &EnvMap::new());
    let seen = inner.seen.lock().unwrap().clone();
    assert!(seen[0].timeout_ms <= 300 && seen[1].timeout_ms <= 300, "each run is clamped to the budget: {seen:?}");
    assert_eq!((seen[0].cap_bytes, seen[1].cap_bytes), (100, 100), "the script's output cap bounds every run");
    assert_eq!((seen[0].bin.as_deref(), seen[1].bin.as_deref()), (Some("cli"), Some("other")), "the CLI the script chose runs unless the op names its own");
    std::thread::sleep(Duration::from_millis(320));
    let spent = b.run(&spec);
    assert!(spent.timed_out && inner.seen.lock().unwrap().len() == 2, "nothing starts once the deadline is spent");
    // a derived op chain runs inside the script's ask: Orca's count derives from a peek
    let reg = registry();
    let e = env("chain", &["orca"], &[("ORCA_AGENT_SESSION_ID", "s-1"), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_ENVIRONMENT", "")]);
    let r = says(0, r#"{"ok":true,"result":{"messages":[]}}"#);
    let _ = go(&reg, &e, "msg.count", r#"{"mailbox":"term_1"}"#, Some(2000), &r);
    assert!(r.seen.lock().unwrap()[0].timeout_ms <= 2000 * crate::defaults::num("script.exec_timeout_scale").max(1));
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
    assert_eq!(r.seen.lock().unwrap()[0].bin.as_deref(), Some("hivecontrol"), "the bare name, resolved by the child through its PATH as ah.exec does");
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
