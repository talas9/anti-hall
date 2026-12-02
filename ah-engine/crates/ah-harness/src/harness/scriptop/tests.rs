//! `ah.harness.run`: admission as an automatic (lookup) caller, the timeout and output bounds, the result shape, and the output the
//! child Stop gate reads. A scripted runner starts no process; the CLIs are scratch files on the request PATH.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

use super::*;
use crate::harness::runner::{RunResult, RunSpec};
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
    run(reg, env, op, args, timeout, r, &MemSink::default())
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
    let _ = run(&reg, &e, "workspace.delete", r#"{"id":"w-1"}"#, None, &says(0, "{}"), &sink);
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
    assert_eq!(seen(Some(1000)), (1000 * scale, cap), "a script can lower the bound");
    assert_eq!(seen(Some(10 * op_ms)), (op_ms * scale, cap), "and never raise it past the op's own");
    assert_eq!(seen(None), (op_ms * scale, cap), "no ask: the op's own");
    assert!(crate::defaults::num("harness.script_timeout_max_ms") >= 100);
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
