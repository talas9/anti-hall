//! Tests of `Harness::op` with a scripted runner: the safety table, the trust gate, rendering, parsing, error kinds and one
//! telemetry event per op. No process is started (the runner is scripted; the CLI path is a scratch file).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

use super::*;
use crate::harness::load::{Harness, Layer, read_text};
use crate::harness::runner::RunResult;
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

fn scripted(ok: bool, stdout: &str) -> Scripted {
    Scripted { reply: RunResult { ok, status: Some(if ok { 0 } else { 1 }), stdout: stdout.into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) }
}

const FILE: &str = r#"
[harness]
name = "t"
schema_version = 1
[harness.bin]
name = "tcli"
[ops."msg.peek"]
target = "{mailbox}"
argv = ["check", "--peek", "--terminal", "{mailbox}", "--json"]
parse = { format = "json", ok_when = "ok", error_text = "error.message|error.code", rows = "result.messages[]", map = { id = "id", body = "body" } }
[ops."msg.send"]
argv = ["send", "--to", "{to}", "--type", "{type?}", "--body-file", "-", "--json"]
body_via = "stdin"
parse = { format = "json", ok_when = "ok", warnings = "result.warnings[]", held_when_warning = "recipient_delivery_held" }
[ops."workspace.list"]
argv = ["workspace", "list", "all"]
[ops."workspace.archive"]
target = "{id}"
argv = ["w", "archive", "{id}"]
[ops."workspace.delete"]
target = "{id}"
argv = ["w", "rm", "{id}"]
[ops."workspace.create"]
argv = ["w", "create"]
strip = ["--from-local"]
[ops."not.classified"]
argv = ["anything"]
[ops."msg.count"]
derive = { op = "msg.peek", count_rows = true }
[[errors]]
json_path = "error.code"
map = { consumer_fenced = "refused" }
"#;

/// A harness built from FILE, with its CLI a scratch file on the request PATH.
fn setup(tag: &str, identical: bool) -> (Harness, EnvMap) {
    crate::defaults::init().unwrap();
    let dir = crate::testtmp::path(format!("harness-op-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tcli"), "").unwrap();
    let file = read_text("t", FILE).unwrap();
    let h = Harness {
        name: format!("t-{tag}-{}", std::process::id()),
        file,
        layer: Layer::Edited,
        sha256: format!("sha-{tag}"),
        fill: String::new(),
        pristine_identical: identical,
        rejected: None,
    };
    let env: EnvMap = [("PATH".to_string(), dir.display().to_string())].into();
    (h, env)
}

fn req<'a>(op: &'a str, args: &[(&str, &str)], caller: Caller, env: &'a EnvMap) -> Request<'a> {
    Request {
        op,
        args: args.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        passthrough: vec![],
        caller,
        env,
        cwd: None,
        own_bin: false,
        known_bin_only: false,
    }
}

#[test]
fn a_read_renders_whole_elements_parses_rows_and_emits_one_event() {
    let (h, env) = setup("read", true);
    let r = scripted(true, r#"{"ok":true,"result":{"messages":[{"id":"m1","body":"hi","extra":1}]}}"#);
    let sink = MemSink::default();
    let out = run(&h, &Table::current(), &req("msg.peek", &[("mailbox", "term_1")], Caller::Agent, &env), &r, &sink);
    assert!(out.ok, "{out:?}");
    assert_eq!(out.rows, vec![json!({"id": "m1", "body": "hi"})]);
    let spec = r.seen.lock().unwrap()[0].clone();
    assert_eq!(spec.args, vec!["check", "--peek", "--terminal", "term_1", "--json"]);
    assert!(spec.stdin.is_none());
    let ev = sink.0.lock().unwrap().clone();
    assert_eq!(ev.len(), 1);
    assert_eq!((ev[0]["op"].as_str(), ev[0]["outcome"].as_str(), ev[0]["caller"].as_str()), (Some("msg.peek"), Some("ok"), Some("agent")));
    // a derived count runs the base op and counts its rows
    let out = run(&h, &Table::current(), &req("msg.count", &[("mailbox", "term_1")], Caller::Agent, &env), &r, &sink);
    assert_eq!(out.rows, vec![json!({"count": 1})]);
}

#[test]
fn missing_and_relative_cwd_emit_a_null_worktree_hash() {
    let (h, env) = setup("worktree-hash", true);
    let runner = scripted(true, r#"{"ok":true,"result":{"messages":[]}}"#);
    for cwd in [None, Some(".")] {
        let sink = MemSink::default();
        let request = Request { cwd: cwd.map(str::to_owned), ..req("msg.peek", &[("mailbox", "term_1")], Caller::Agent, &env) };
        assert!(run(&h, &Table::current(), &request, &runner, &sink).ok);
        assert_eq!(sink.0.lock().unwrap()[0].get("worktree_hash"), Some(&Value::Null), "cwd = {cwd:?}");
    }
}

#[test]
fn the_stdout_cap_flag_is_not_set_by_a_capped_stderr_alone() {
    let (h, env) = setup("capflags", true);
    let ok = r#"{"ok":true,"result":{"messages":[]}}"#;
    let run_with = |reply: RunResult| {
        let r = Scripted { reply, seen: Mutex::new(Vec::new()) };
        run(&h, &Table::current(), &req("msg.peek", &[("mailbox", "term_1")], Caller::Agent, &env), &r, &MemSink::default())
    };
    let base = RunResult { ok: true, status: Some(0), stdout: ok.into(), ..RunResult::default() };
    let out = run_with(RunResult { stderr_truncated: true, ..base.clone() });
    assert_eq!((out.capped, out.stderr_capped), (false, true), "raw is whole when only stderr went over the cap");
    let out = run_with(RunResult { truncated: true, ..base });
    assert_eq!((out.capped, out.stderr_capped), (true, false));
}

#[test]
fn a_send_goes_through_stdin_drops_an_absent_optional_flag_and_reads_held_as_ok() {
    let (h, env) = setup("send", true);
    let r = scripted(true, r#"{"ok":true,"result":{"warnings":[{"code":"recipient_delivery_held"}]}}"#);
    let out = run(
        &h,
        &Table::current(),
        &req("msg.send", &[("to", "agent-b"), ("body", "--looks like a flag but is a body")], Caller::Owner, &env),
        &r,
        &MemSink::default(),
    );
    assert!(out.ok && out.held && out.kind.is_none(), "{out:?}");
    let spec = r.seen.lock().unwrap()[0].clone();
    assert_eq!(spec.args, vec!["send", "--to", "agent-b", "--body-file", "-", "--json"], "the absent --type pair is dropped");
    assert_eq!(spec.stdin.as_deref(), Some("--looks like a flag but is a body"));
}

#[test]
fn refusals_happen_before_any_process_starts() {
    let (h, env) = setup("refuse", true);
    let table = Table::current();
    let r = scripted(true, "{}");
    let sink = MemSink::default();
    let kind = |op: &str, args: &[(&str, &str)], caller: Caller| run(&h, &table, &req(op, args, caller, &env), &r, &sink).kind;
    // a value that reads as a flag, a missing target
    assert_eq!(kind("workspace.archive", &[("id", "--all")], Caller::Owner), Some(ErrorKind::Refused));
    assert_eq!(kind("workspace.archive", &[], Caller::Owner), Some(ErrorKind::Refused));
    // owner-destructive is never automatic; an automatic kind only reaches the ops its row lists
    assert_eq!(kind("workspace.delete", &[("id", "w1")], Caller::Automatic("auto-archive".into())), Some(ErrorKind::Refused));
    assert_eq!(kind("workspace.archive", &[("id", "w1")], Caller::Automatic("poke".into())), Some(ErrorKind::Refused));
    // an op the engine has not classified never runs, whatever the harness file says
    assert_eq!(kind("not.classified", &[], Caller::Owner), Some(ErrorKind::Refused));
    // an op the file does not declare is unavailable
    assert_eq!(kind("workspace.merge", &[], Caller::Owner), Some(ErrorKind::Unavailable));
    // passthrough: refused where the row does not allow it; the deny-list applies to the whole rendered argv
    let pass = |op: &str, tail: &[&str]| {
        let mut q = req(op, &[("mailbox", "t")], Caller::Owner, &env);
        q.passthrough = tail.iter().map(|s| s.to_string()).collect();
        run(&h, &table, &q, &r, &sink)
    };
    assert_eq!(pass("msg.peek", &["--all"]).kind, Some(ErrorKind::Refused));
    assert_eq!(pass("workspace.create", &["b1", "--force"]).kind, Some(ErrorKind::Refused));
    assert_eq!(pass("workspace.create", &["b1", "--delete-branch=yes"]).kind, Some(ErrorKind::Refused));
    assert!(r.seen.lock().unwrap().is_empty(), "nothing ran");
    // the strip list leaves anti-hall's own flag out of an allowed passthrough
    assert!(pass("workspace.create", &["b1", "--from-local"]).ok);
    assert_eq!(r.seen.lock().unwrap()[0].args, vec!["w", "create", "b1"]);
}

#[test]
fn the_trust_gate_holds_automatic_ops_of_an_untrusted_file_until_the_owner_trusts_this_exact_hash() {
    let (mut h, env) = setup("trust", false);
    let table = Table::current();
    let r = scripted(true, "");
    let sink = MemSink::default();
    let archive = |h: &Harness| run(h, &table, &req("workspace.archive", &[("id", "w1")], Caller::Automatic("auto-archive".into()), &env), &r, &sink);
    let out = archive(&h);
    assert_eq!(out.kind, Some(ErrorKind::Refused), "{out:?}");
    assert!(out.detail.contains("harness trust"), "{}", out.detail);
    // ops no automatic kind reaches are not held
    assert!(run(&h, &table, &req("msg.peek", &[("mailbox", "t")], Caller::Agent, &env), &r, &sink).kind != Some(ErrorKind::Refused));
    crate::harness::safety::trust(&h).unwrap();
    assert!(archive(&h).ok, "trusted");
    h.sha256 = "sha-trust-edited".into();
    assert_eq!(archive(&h).kind, Some(ErrorKind::Refused), "an edit re-arms the hold");
}

#[test]
fn host_errors_map_onto_the_closed_kinds_and_a_bad_output_is_a_parse_error_with_a_capped_sample() {
    let (h, env) = setup("errors", true);
    let table = Table::current();
    let fenced = scripted(false, r#"{"ok":false,"error":{"code":"consumer_fenced"}}"#);
    let out = run(&h, &table, &req("msg.peek", &[("mailbox", "t")], Caller::Agent, &env), &fenced, &MemSink::default());
    assert_eq!(out.kind, Some(ErrorKind::Refused));
    assert!(out.detail.contains("consumer_fenced"), "{}", out.detail);
    for (stdout, expected) in [(r#"{"ok":false,"error":{"message":"archive refused","code":"denied"}}"#, "archive refused"), ("{}", "fallback")] {
        let mut host = scripted(false, stdout);
        host.reply.stderr = "fallback".into();
        let out = run(&h, &table, &req("msg.peek", &[("mailbox", "t")], Caller::Agent, &env), &host, &MemSink::default());
        assert!(out.detail.ends_with(expected), "{}", out.detail);
    }
    let garbage = scripted(true, &"x".repeat(5000));
    let out = run(&h, &table, &req("msg.peek", &[("mailbox", "t")], Caller::Agent, &env), &garbage, &MemSink::default());
    assert_eq!(out.kind, Some(ErrorKind::Parse));
    assert!(out.detail.len() < 1000, "{}", out.detail.len());
    let late = Scripted { reply: RunResult { timed_out: true, ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
    assert_eq!(run(&h, &table, &req("workspace.archive", &[("id", "w1")], Caller::Owner, &env), &late, &MemSink::default()).kind, Some(ErrorKind::InDoubt));
    // no CLI on the request PATH: unavailable, nothing run
    let empty: EnvMap = [("PATH".to_string(), "/nonexistent-dir".to_string())].into();
    let r = scripted(true, "{}");
    assert_eq!(run(&h, &table, &req("msg.peek", &[("mailbox", "t")], Caller::Agent, &empty), &r, &MemSink::default()).kind, Some(ErrorKind::Unavailable));
    assert!(r.seen.lock().unwrap().is_empty());
}

#[test]
fn detection_identity_and_role_read_the_request_environment_only() {
    use crate::harness::detect::{Resolution, detected, identity, is_child, resolve};
    crate::defaults::init().unwrap();
    let reg = crate::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
    let ds = reg.get("devswarm").unwrap();
    let orca = reg.get("orca").unwrap();
    let env = |pairs: &[(&str, &str)]| -> EnvMap { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
    let child = env(&[("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_BUILDER_ID", "b1"), ("DEVSWARM_SOURCE_BRANCH", "main")]);
    let primary = env(&[("DEVSWARM_REPO_ID", "r1")]);
    let no_op = |_: &str, _: &str| None;
    assert!(detected(&ds.file, &child) && detected(&ds.file, &primary));
    assert!(!detected(&ds.file, &env(&[("DEVSWARM_REPO_ID", "r1"), ("DISABLE_ANTIHALL_DEVSWARM", "1")])), "the kill switch wins");
    assert!(detected(&orca.file, &env(&[("ORCA_AGENT_SESSION_ID", "s1")])), "the shipped Orca is active, so its session env detects it");
    assert_eq!(resolve(&reg, &child), Resolution::Use("devswarm".into()));
    assert_eq!(resolve(&reg, &env(&[("ANTIHALL_HARNESS", "none"), ("DEVSWARM_REPO_ID", "r1")])), Resolution::None);
    assert_eq!(identity(&ds.file, &child, &no_op).get("workspace_id").cloned().flatten().as_deref(), Some("b1"));
    assert!(is_child(&ds.file, &child, &no_op) && !is_child(&ds.file, &primary, &no_op));
    // an op-backed field asks the lookup; nothing evaluable means Primary
    let oenv = env(&[("ORCA_AGENT_SESSION_ID", "s1")]);
    let child_flag = |op: &str, field: &str| (op == "self.workspace" && field == "isMainWorktree").then_some(json!(false));
    assert!(is_child(&orca.file, &oenv, &child_flag));
    assert!(!is_child(&orca.file, &oenv, &no_op));
    assert_eq!(identity(&orca.file, &env(&[("ORCA_ENVIRONMENT", "")]), &no_op).get("environment").cloned().flatten().as_deref(), Some("local"));
    // two detected harnesses: none is used, with a notice
    let mut two = reg.clone();
    let mut active_orca = orca.clone();
    active_orca.file.harness.active = true;
    two.harnesses.retain(|h| h.name != "orca");
    two.harnesses.push(active_orca);
    assert!(matches!(resolve(&two, &env(&[("DEVSWARM_REPO_ID", "r1"), ("ORCA_AGENT_SESSION_ID", "s1")])), Resolution::Tie(..)));
}

#[test]
fn lookups_run_read_ops_only_and_an_untrusted_file_holds_lookups_and_destructive_ops_for_every_caller() {
    let (h, env) = setup("lookup", false);
    let table = Table::current();
    let r = scripted(true, r#"{"ok":true,"result":{"messages":[{"id":"m1"}]}}"#);
    let sink = MemSink::default();
    // untrusted (edited, no matching twin): a lookup is held, even of a read op; destructive ops are held for the owner too
    assert_eq!(lookup(&h, &table, &r, &sink)("msg.peek", "id"), None);
    let kind = |h: &Harness, op: &str, args: &[(&str, &str)], caller: Caller| run(h, &table, &req(op, args, caller, &env), &r, &sink);
    let held = kind(&h, "msg.peek", &[("mailbox", "t")], Caller::Lookup);
    assert!(held.kind == Some(ErrorKind::Refused) && held.detail.contains("harness trust"), "{held:?}");
    assert_eq!(kind(&h, "workspace.delete", &[("id", "w1")], Caller::Owner).kind, Some(ErrorKind::Refused));
    assert!(r.seen.lock().unwrap().is_empty(), "nothing ran");
    // trusted: a lookup reads, but never reaches a non-read op (an owner may delete)
    let (t, env) = setup("lookup-ok", true);
    let k = |op: &str, args: &[(&str, &str)], caller: Caller| run(&t, &table, &req(op, args, caller, &env), &r, &sink);
    assert!(lookup(&t, &table, &r, &sink)("msg.peek", "id").is_none(), "msg.peek needs a mailbox: a lookup passes no args");
    assert_eq!(k("workspace.delete", &[("id", "w1")], Caller::Lookup).kind, Some(ErrorKind::Refused));
    let by_agent = k("workspace.delete", &[("id", "w1")], Caller::Agent);
    assert!(by_agent.kind == Some(ErrorKind::Refused) && by_agent.detail.contains("owner"), "an agent never deletes: {by_agent:?}");
    assert_eq!(k("msg.send", &[("to", "a")], Caller::Lookup).kind, Some(ErrorKind::Refused));
    assert!(r.seen.lock().unwrap().is_empty(), "nothing ran");
    assert!(k("msg.peek", &[("mailbox", "t")], Caller::Lookup).ok);
    assert!(k("workspace.delete", &[("id", "w1")], Caller::Owner).ok);
}

#[test]
fn render_checks_the_resolved_value_and_a_derive_loop_is_refused_without_recursing() {
    let (mut h, env) = setup("resolved", true);
    let table = Table::current();
    let r = scripted(true, "");
    let sink = MemSink::default();
    // defaults the validator would refuse, set after load: the renderer still refuses them
    let arch = h.file.ops.get_mut("workspace.archive").unwrap();
    arch.argv = vec!["w".into(), "archive".into(), "{id}".into(), "{s}".into()];
    arch.defaults.insert("s".into(), toml::Value::String(String::new()));
    arch.defaults.insert("id".into(), toml::Value::Array(vec![]));
    let out = run(&h, &table, &req("workspace.archive", &[("id", "w1")], Caller::Owner, &env), &r, &sink);
    assert!(out.kind == Some(ErrorKind::Refused) && out.detail.contains("missing"), "an empty resolved value: {out:?}");
    let out = run(&h, &table, &req("workspace.archive", &[("id", ""), ("s", "x")], Caller::Owner, &env), &r, &sink);
    assert!(out.kind == Some(ErrorKind::Refused) && out.detail.contains("not a scalar"), "{out:?}");
    h.file.ops.get_mut("workspace.archive").unwrap().defaults.insert("id".into(), toml::Value::String("--all".into()));
    let out = run(&h, &table, &req("workspace.archive", &[("s", "x")], Caller::Owner, &env), &r, &sink);
    assert!(out.kind == Some(ErrorKind::Refused) && out.detail.contains("dash"), "a dash default: {out:?}");
    assert!(r.seen.lock().unwrap().is_empty(), "nothing ran");
    // a loop the validator never saw: refused at the depth bound, no stack overflow
    h.file.ops.get_mut("msg.peek").unwrap().derive = Some(h.file.ops["msg.count"].derive.clone().unwrap());
    h.file.ops.get_mut("msg.peek").unwrap().derive.as_mut().unwrap().op = "msg.count".into();
    let out = run(&h, &table, &req("msg.count", &[("mailbox", "t")], Caller::Agent, &env), &r, &sink);
    assert!(out.kind == Some(ErrorKind::Refused) && out.detail.contains("too deep"), "{out:?}");
}

/// A wait op that keeps a killed child's output: per-op cap and scrub, a margin of its own, and a non-zero exit that is an answer.
const WATCH: &str = r#"
[harness]
name = "w"
schema_version = 1
[harness.bin]
name = "tcli"
[ops."msg.watch"]
argv = ["watch", "-t", "{timeout}"]
wait = { arg = "timeout", unit_ms = 1000, margin_ms = 2500 }
timeout_ms = 100
cap_bytes = 4096
scrub_env = ["HOST_", "OTHER_"]
parse = { format = "jsonl", map = { id = "id" } }
errors = [{ exit_nonzero = true, ok = true }]
"#;

fn watch(tag: &str) -> (Harness, EnvMap) {
    let (mut h, env) = setup(tag, true);
    h.file = read_text("w", WATCH).unwrap();
    (h, env)
}

#[test]
fn a_wait_op_runs_with_its_own_cap_scrub_and_margin() {
    let (h, env) = watch("watch-spec");
    let r = scripted(true, "");
    let out = run(&h, &Table::current(), &req("msg.watch", &[("timeout", "3")], Caller::Automatic("ingest".into()), &env), &r, &MemSink::default());
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{out:?}");
    assert_eq!((seen[0].timeout_ms, seen[0].cap_bytes, seen[0].scrub_env.clone()), (5_500, 4096, vec!["HOST_".to_string(), "OTHER_".to_string()]));
    assert_eq!(out.timeout_ms, 5_500);
    // an op that declares none keeps the runner's defaults
    let (h, env) = setup("watch-none", true);
    let r = scripted(true, r#"{"ok":true,"result":{"messages":[]}}"#);
    run(&h, &Table::current(), &req("msg.peek", &[("mailbox", "t")], Caller::Agent, &env), &r, &MemSink::default());
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!((seen[0].cap_bytes, seen[0].scrub_env.is_empty()), (0, true));
}

#[test]
fn a_killed_wait_keeps_and_parses_its_output_but_stays_in_doubt() {
    let (h, env) = watch("watch-kill");
    let killed =
        RunResult { timed_out: true, signal: Some(9), stdout: "{\"id\":\"m1\"}\n{\"id\":\"m2\"}\n".into(), error: Some("late".into()), ..RunResult::default() };
    let r = Scripted { reply: killed, seen: Mutex::new(Vec::new()) };
    let out = run(&h, &Table::current(), &req("msg.watch", &[("timeout", "3")], Caller::Automatic("ingest".into()), &env), &r, &MemSink::default());
    assert!(!out.ok && out.kind == Some(ErrorKind::InDoubt) && out.killed, "{out:?}");
    assert_eq!(out.raw, "{\"id\":\"m1\"}\n{\"id\":\"m2\"}\n");
    assert_eq!(out.rows.iter().map(|r| r["id"].as_str().unwrap_or_default().to_string()).collect::<Vec<_>>(), vec!["m1", "m2"]);
    // a kill whose partial output does not parse keeps the kill's kind and its raw bytes
    let r = Scripted { reply: RunResult { timed_out: true, stdout: "{\"id\":".into(), ..RunResult::default() }, seen: Mutex::new(Vec::new()) };
    let out = run(&h, &Table::current(), &req("msg.watch", &[("timeout", "3")], Caller::Automatic("ingest".into()), &env), &r, &MemSink::default());
    assert!(out.kind == Some(ErrorKind::InDoubt) && out.killed && out.raw == "{\"id\":", "{out:?}");
}

#[test]
fn a_non_zero_exit_declared_as_an_answer_is_ok_with_its_rows() {
    let (h, env) = watch("watch-exit");
    let r = Scripted {
        reply: RunResult { status: Some(3), stdout: "{\"id\":\"m1\"}\n".into(), stderr: "warn".into(), ..RunResult::default() },
        seen: Mutex::new(Vec::new()),
    };
    let out = run(&h, &Table::current(), &req("msg.watch", &[("timeout", "3")], Caller::Automatic("ingest".into()), &env), &r, &MemSink::default());
    assert!(out.ok && !out.killed && out.status == Some(3) && out.rows.len() == 1, "{out:?}");
}

#[test]
fn an_error_rule_names_exactly_one_outcome() {
    let bad = |rule: &str| read_text("w", &WATCH.replace("errors = [{ exit_nonzero = true, ok = true }]", rule));
    assert!(bad("errors = [{ exit_nonzero = true, ok = true, kind = \"failed\" }]").is_err(), "success and a kind");
    assert!(bad("errors = [{ exit_nonzero = true, exit = 2, ok = true }]").is_err(), "two matchers");
    assert!(bad("errors = [{ exit_nonzero = true }]").is_err(), "no outcome");
    assert!(bad("errors = [{ exit_nonzero = true, kind = \"transient\" }]").is_ok());
}

#[test]
fn identity_and_role_lookup_use_the_request_cwd_and_none_keeps_the_process_cwd() {
    use crate::harness::detect::for_request_with_cwd;
    crate::defaults::init().unwrap();
    let mut reg = crate::harness::load::load_from(&crate::harness_fixture::owner_activated_root(), None); // activates orca through the owner's trusted override
    let process_cwd = std::env::current_dir().unwrap();
    let bin_dir = crate::testtmp::path(format!("harness-identity-bin-{}", std::process::id()));
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("identity-host");
    // The lookup reports its actual directory and a parent only outside the process checkout.
    // the lookup forwards no request variable (#1166), so the process directory is written into the script itself
    let script = format!(
        r#"#!/bin/sh
[ "$1" = worktree ] && [ "$2" = current ] && [ "$3" = --json ] || exit 2
parent=null
main=true
if [ "$PWD" != '{}' ]; then parent='"request-parent"'; main=false; fi
printf '{{"ok":true,"result":{{"worktree":{{"id":"%s","projectId":"request-project","isMainWorktree":%s,"parentWorktreeId":%s}}}}}}' "$PWD" "$main" "$parent"
"#,
        process_cwd.display()
    );
    std::fs::write(&bin, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    // the lookup runs the CLI at the harness's known location only (#1166): point it at the scripted host
    reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![bin.to_str().unwrap().to_string()];
    let env: EnvMap = [("ORCA_AGENT_SESSION_ID".into(), "request-session".into())].into();
    let request_cwd = crate::testtmp::path(format!("harness-identity-cwd-{}", std::process::id()));
    std::fs::create_dir_all(&request_cwd).unwrap();
    let request_cwd = std::fs::canonicalize(request_cwd).unwrap();
    assert_ne!(process_cwd, request_cwd);
    let runner = crate::harness::runner::System::configured();
    let sink = MemSink::default();
    let resolved = for_request_with_cwd(&reg, &env, request_cwd.to_str(), &runner, &sink);
    assert_eq!(resolved.identity["worktree_id"].as_deref(), request_cwd.to_str());
    assert_eq!(resolved.identity["mesh_workspace_id"], Some(crate::harness::load::sha256_hex(request_cwd.to_str().unwrap().as_bytes())));
    assert_eq!(resolved.identity["project_key"].as_deref(), Some("request-project"));
    assert!(resolved.is_child, "the role lookup uses the same request directory");
    let inherited = for_request_with_cwd(&reg, &env, None, &runner, &sink);
    assert_eq!(inherited.identity["worktree_id"].as_deref(), process_cwd.to_str());
    assert!(!inherited.is_child, "the process checkout has no parent");
    let from_hook = super::super::lookup_cache::with_hook(request_cwd.to_str(), || for_request_with_cwd(&reg, &env, None, &runner, &sink));
    assert_eq!(from_hook.identity["worktree_id"].as_deref(), request_cwd.to_str());
    assert!(from_hook.is_child);
    let missing_cwd = request_cwd.join("absent-directory");
    let failed = for_request_with_cwd(&reg, &env, missing_cwd.to_str(), &runner, &sink);
    assert_eq!(failed.identity["worktree_id"], None, "a failed chdir must not run the lookup in the process checkout");
    assert_eq!(failed.identity["mesh_workspace_id"], None);
}

#[test]
fn hook_workspace_lookup_counts_and_fail_closed_roles() {
    use crate::harness::{detect::for_request_with_cwd, lookup_cache::with_hook};
    crate::defaults::init().unwrap();
    let mut reg = crate::harness::load::load_from(&crate::harness_fixture::owner_activated_root(), None);
    let cwd = crate::testtmp::path("workspace-cache");
    let other = cwd.join("child");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(cwd.join(".git"), "gitdir: ../linked-worktree").unwrap();
    let bin = cwd.join("host");
    std::fs::write(&bin, "").unwrap();
    let h = reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
    h.file.harness.bin.known_locations = vec![bin.display().to_string()];
    let session: EnvMap = [("ORCA_AGENT_SESSION_ID".into(), "cache-count".into())].into();
    let runner = scripted(true, r#"{"ok":true,"result":{"worktree":{"id":"w","isMainWorktree":true,"parentWorktreeId":null}}}"#);
    let failed = scripted(false, "");
    let sink = MemSink::default();
    let resolve =
        |reg: &crate::harness::Registry, env: &EnvMap, path: &std::path::Path, runner: &Scripted| for_request_with_cwd(reg, env, path.to_str(), runner, &sink);
    let twice = || {
        for _ in 0..2 {
            assert!(resolve(&reg, &session, &cwd, &runner).is_primary());
        }
    };
    twice(); // two script-check resolves before dispatch shared their row
    assert_eq!(runner.seen.lock().unwrap().len(), 2);
    with_hook(cwd.to_str(), twice);
    assert_eq!(runner.seen.lock().unwrap().len(), 3, "one cold lookup for two checks");
    with_hook(cwd.to_str(), twice);
    assert_eq!(runner.seen.lock().unwrap().len(), 3, "zero warm lookups");

    let prefix = defaults::num("harness.event_hash_chars") as usize;
    let session_hash = crate::hex::sha256_hex(br#"["orca","session_id","cache-count"]"#);
    let root_hash = crate::hex::sha256_hex(cwd.canonicalize().unwrap().as_os_str().as_encoded_bytes());
    {
        let events = sink.0.lock().unwrap();
        assert_eq!(events.len(), 3, "hits emit no row");
        for (event, expected) in events.iter().zip(["bypass", "bypass", "miss"]) {
            assert_eq!(event["cache"], expected);
            assert_eq!(event["session_key"], &session_hash[..prefix]);
            assert_eq!(event["worktree_hash"], &root_hash[..prefix]);
            assert_eq!(event["pid"], std::process::id());
            let line = event.to_string();
            assert!(!line.contains("cache-count") && !line.contains(cwd.to_str().unwrap()));
        }
    }

    // rows are kept per session AND folder: the failure cases below start from a session with no row of the Primary above
    let session: EnvMap = [("ORCA_AGENT_SESSION_ID".into(), "cache-fail".into())].into();
    let fail = || resolve(&reg, &session, &other, &failed);
    with_hook(cwd.to_str(), || {
        assert!(fail().role_unresolved);
        assert!(!fail().is_primary());
    });
    assert_eq!(failed.seen.lock().unwrap().len(), 1, "cwd miss; both checks share the failure");
    assert_eq!(sink.0.lock().unwrap().last().unwrap()["worktree_hash"], &root_hash[..prefix], "nested cwd shares its worktree root");
    assert!(with_hook(cwd.to_str(), fail).role_unresolved);
    assert_eq!(failed.seen.lock().unwrap().len(), 2, "the next hook retries");
    with_hook(cwd.to_str(), || {
        assert!(resolve(&reg, &session, &cwd, &failed).role_unresolved);
        let cached = resolve(&reg, &session, &cwd, &runner);
        assert!(cached.role_unresolved && !cached.is_primary(), "a cached failure cannot restore its Primary");
    });
    assert_eq!(failed.seen.lock().unwrap().len(), 3);
    assert_eq!(runner.seen.lock().unwrap().len(), 3, "the second check used the cached failure");

    let partial = scripted(true, r#"{"ok":true,"result":{"worktree":{"id":"partial"}}}"#);
    for _ in 0..2 {
        assert!(with_hook(cwd.to_str(), || resolve(&reg, &session, &cwd, &partial)).role_unresolved);
    }
    assert_eq!(partial.seen.lock().unwrap().len(), 2, "incomplete evidence is retried");
    let terminal = [("ORCA_TERMINAL_HANDLE".to_string(), "cache-count".to_string())].into();
    // an agent ancestor makes a terminal handle a child (a human terminal has none: see the detect tests)
    let resolve_agent = |reg: &crate::harness::Registry, env: &EnvMap, path: &std::path::Path, runner: &Scripted| {
        crate::harness::detect::for_request_with_ancestry(reg, env, path.to_str(), runner, &sink, &|| true)
    };
    let resolve = resolve_agent;
    assert!(with_hook(cwd.to_str(), || resolve(&reg, &terminal, &cwd, &runner)).is_child);
    assert!(with_hook(cwd.to_str(), || resolve(&reg, &terminal, &cwd, &runner)).is_child);
    assert_eq!(runner.seen.lock().unwrap().len(), 4, "terminal fallback also hits");

    let mut moved = terminal.clone();
    moved.insert("ORCA_WORKTREE_ID".into(), "new".into());
    assert!(with_hook(cwd.to_str(), || resolve(&reg, &moved, &cwd, &runner)).is_child);
    assert_eq!(runner.seen.lock().unwrap().len(), 5, "a worktree hint can only invalidate");
    assert!(with_hook(cwd.to_str(), || resolve(&reg, &session, &cwd, &runner)).is_primary());
    let h = reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
    h.pristine_identical = false;
    h.sha256.push_str("-untrusted-edit");
    let denied = with_hook(cwd.to_str(), || resolve(&reg, &session, &cwd, &runner));
    assert!(denied.role_unresolved && !denied.is_primary());
    assert_eq!(denied.workspace_id(), None);
}

#[test]
fn failed_workspace_list_records_bounded_stderr_or_runner_error() {
    let (h, env) = setup("list-error", true);
    let cap = defaults::num("harness.event_error_chars") as usize;
    for (stderr, expected) in [("é".repeat(cap + 1), "é".repeat(cap)), (String::new(), "poll unavailable".into())] {
        let mut runner = scripted(false, "");
        runner.reply.stderr = stderr;
        runner.reply.error = Some("poll unavailable".into());
        let sink = MemSink::default();
        let out = run(&h, &Table::current(), &req("workspace.list", &[], Caller::Agent, &env), &runner, &sink);
        assert!(!out.ok);
        assert_eq!(sink.0.lock().unwrap()[0]["error"], expected);
    }
}

#[test]
fn orca_poke_resolves_one_chat_session_and_refuses_incomplete_or_ambiguous_reads() {
    let (mut h, env) = setup("orca-poke", true);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall/engine/defaults/harness/orca.toml");
    let mut file = read_text("orca", &std::fs::read_to_string(root).unwrap()).unwrap();
    file.harness.bin = h.file.harness.bin.clone();
    h.file = file;
    struct PokeRunner {
        doc: Value,
        seen: Mutex<Vec<RunSpec>>,
    }
    impl Runner for PokeRunner {
        fn run(&self, spec: &RunSpec) -> RunResult {
            self.seen.lock().unwrap().push(spec.clone());
            let doc = if spec.args.get(1).map(String::as_str) == Some("list") {
                self.doc.clone()
            } else {
                json!({"ok":true,"result":{"receipt":{"requestId":"r1"}}})
            };
            RunResult { ok: true, status: Some(0), stdout: doc.to_string(), ..RunResult::default() }
        }
    }
    let chat = json!({"orcaSessionId":"orca_session_id:chat-1","kind":"chat","worktreeId":"repo::/w"});
    for (agents, truncated, allowed) in [
        (json!([chat.clone()]), false, true),
        (json!([]), false, false),
        (json!([chat.clone(), chat.clone()]), false, false),
        (json!([{"orcaSessionId":"term","kind":"terminal","worktreeId":"repo::/w"}]), false, false),
        (json!([{"orcaSessionId":"other","kind":"chat","worktreeId":"other"}]), false, false),
        (json!([chat]), true, false),
        (json!([{"kind":"chat","worktreeId":"repo::/w"}]), false, false),
        (json!([{"orcaSessionId":" ","kind":"chat","worktreeId":"repo::/w"}]), false, false),
    ] {
        let runner = PokeRunner { doc: json!({"ok":true,"result":{"agents":agents,"truncated":truncated}}), seen: Mutex::new(Vec::new()) };
        let out = run(
            &h,
            &Table::current(),
            &req("workspace.poke", &[("id", "repo::/w"), ("prompt", "hello"), ("session_id", "forged")], Caller::Owner, &env),
            &runner,
            &MemSink::default(),
        );
        assert_eq!(out.ok, allowed, "{out:?}");
        let seen = runner.seen.lock().unwrap();
        assert_eq!(seen[0].args, ["agent", "list", "--worktree", "repo::/w", "--json"]);
        assert_eq!(seen.len(), if allowed { 2 } else { 1 });
        if allowed {
            assert_eq!(seen[1].args, ["agent", "send", "orca_session_id:chat-1", "hello", "--json"]);
        }
    }
    h.file.ops.get_mut("workspace.poke").unwrap().argv.push("--now".into());
    let runner = PokeRunner {
        doc: json!({"ok":true,"result":{"agents":[{"orcaSessionId":"chat","kind":"chat","worktreeId":"repo::/w"}]}}),
        seen: Mutex::new(Vec::new()),
    };
    let out = run(&h, &Table::current(), &req("workspace.poke", &[("id", "repo::/w"), ("prompt", "hello")], Caller::Owner, &env), &runner, &MemSink::default());
    assert!(!out.ok);
    assert_eq!(runner.seen.lock().unwrap().len(), 1, "--now is refused before sending even in an edited adapter");
}

/// A runner that answers the role lookup after `delay` (or never, until `release` is sent), counting every launch.
struct Delayed {
    delay: std::time::Duration,
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    launches: std::sync::atomic::AtomicUsize,
}

impl Runner for Delayed {
    fn run(&self, _spec: &RunSpec) -> RunResult {
        self.launches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(rx) = self.release.lock().unwrap().take() {
            crate::discard::harmless(rx.recv()); // keep: a sender dropped by a finished test also releases it
        } else {
            std::thread::sleep(self.delay);
        }
        let doc = r#"{"ok":true,"result":{"worktree":{"id":"w","isMainWorktree":true,"parentWorktreeId":null}}}"#;
        RunResult { ok: true, status: Some(0), stdout: doc.into(), ..RunResult::default() }
    }
}

/// The role on the check path (`for_request_cached`) never launches the CLI and never waits: a cold cache answers at once ("cold") and
/// asks for ONE background lookup however many calls arrive, whatever that lookup's delay (237/265/765 ms from the profile, 5 s, or
/// stuck until released); once it lands, the same calls are warm and still launch nothing.
#[test]
fn the_cached_role_never_waits_on_a_slow_or_stuck_lookup() {
    use crate::harness::detect::{for_request_cached, refresh_in_background};
    use crate::harness::lookup_cache::with_hook;
    use std::sync::{Arc, atomic::Ordering};
    use std::time::{Duration, Instant};
    // The trust file is part of the cache key. Keep other test processes from replacing it during the lookup.
    if !crate::harness_fixture::activate_orca() {
        return;
    }
    // none: a lookup stuck until the test releases it
    for (n, delay_ms) in [Some(237_u64), Some(265), Some(765), Some(5000), None].into_iter().enumerate() {
        let mut reg = (*crate::harness::load::current()).clone();
        let cwd = crate::testtmp::path(format!("cached-role-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(cwd.join(".git"), "gitdir: ../linked-worktree").unwrap();
        let bin = cwd.join("host");
        std::fs::write(&bin, "").unwrap();
        reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![bin.display().to_string()];
        let env: EnvMap = [("ORCA_AGENT_SESSION_ID".to_string(), format!("cached-role-{n}-{}", std::process::id()))].into();
        let (tx, rx) = std::sync::mpsc::channel();
        let slow = Arc::new(Delayed {
            delay: Duration::from_millis(delay_ms.unwrap_or(0)),
            release: Mutex::new(delay_ms.is_none().then_some(rx)),
            launches: Default::default(),
        });
        let check_path = scripted(true, "{}"); // what the check path would launch if it ever did
        let sink = Arc::new(MemSink::default());
        let reg = Arc::new(reg);
        let cwd_s = cwd.to_str().unwrap().to_string();
        let cached = || {
            let t = Instant::now();
            let c = with_hook(Some(&cwd_s), || for_request_cached(&reg, &env, Some(&cwd_s), &|| false));
            (c, t.elapsed())
        };
        // 32 calls on a cold cache: all answer cold and at once; the check path launched nothing
        let (first, took) = cached();
        assert!(first.cold && first.refresh, "delay {delay_ms:?}: {first:?}");
        assert!(took < Duration::from_millis(100), "delay {delay_ms:?}: a cold read took {took:?}");
        // the background lookup starts once for the whole burst, even from 32 threads at once
        let started: usize = std::thread::scope(|s| {
            let all: Vec<_> = (0..32)
                .map(|_| s.spawn(|| refresh_in_background(reg.clone(), env.clone(), Some(cwd_s.clone()), slow.clone(), sink.clone()) as usize))
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).sum()
        });
        assert_eq!(started, 1, "delay {delay_ms:?}: one coalesced lookup per session and folder");
        // while it runs (or is stuck), every call is still instant and cold
        for _ in 0..32 {
            let (c, took) = cached();
            assert!(took < Duration::from_millis(100), "delay {delay_ms:?}: in flight, a read took {took:?}");
            assert!(slow.launches.load(Ordering::SeqCst) <= 1, "delay {delay_ms:?}: the burst launched more than one lookup");
            let _ = c;
        }
        if delay_ms.is_none() {
            assert!(cached().0.cold, "a stuck lookup keeps the role cold");
            tx.send(()).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        let warm = loop {
            let (c, took) = cached();
            if !c.cold {
                assert!(took < Duration::from_millis(100));
                break c;
            }
            assert!(Instant::now() < deadline, "delay {delay_ms:?}: the lookup never landed");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(!warm.refresh && warm.harness.is_primary(), "delay {delay_ms:?}: {warm:?}");
        assert_eq!(slow.launches.load(Ordering::SeqCst), 1, "delay {delay_ms:?}: exactly one CLI launch in all");
        assert!(check_path.seen.lock().unwrap().is_empty(), "delay {delay_ms:?}: the check path launched the CLI");
    }
}

/// A runner that answers each lookup from a script (`true`: the Primary's worktree, `false`: a failed lookup; the last entry repeats),
/// counting every launch.
struct Sequence {
    answers: Mutex<Vec<bool>>,
    launches: std::sync::atomic::AtomicUsize,
}

impl Runner for Sequence {
    fn run(&self, _spec: &RunSpec) -> RunResult {
        self.launches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut all = self.answers.lock().unwrap();
        let good = if all.len() > 1 { all.remove(0) } else { all[0] };
        let doc = r#"{"ok":true,"result":{"worktree":{"id":"w","isMainWorktree":true,"parentWorktreeId":null}}}"#;
        if good {
            RunResult { ok: true, status: Some(0), stdout: doc.into(), ..RunResult::default() }
        } else {
            RunResult { timed_out: true, ..RunResult::default() }
        }
    }
}

/// The orca harness of a scratch folder `name` (its `.git` names a linked git directory with a HEAD) and the caller's environment.
fn cached_fixture(name: &str) -> (std::sync::Arc<crate::harness::load::Registry>, std::path::PathBuf, EnvMap) {
    crate::defaults::init().unwrap();
    let mut reg = crate::harness::load::load_from(&crate::harness_fixture::owner_activated_root(), None);
    let root = crate::testtmp::path(format!("cached-{name}-{}", std::process::id()));
    let linked = root.join("linked-worktree");
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::write(linked.join("HEAD"), "ref: refs/heads/one\n").unwrap();
    let bin = root.join("host");
    std::fs::write(&bin, "").unwrap();
    reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![bin.display().to_string()];
    let env: EnvMap = [("ORCA_AGENT_SESSION_ID".to_string(), format!("cached-{name}-{}", std::process::id()))].into();
    (std::sync::Arc::new(reg), root, env)
}

/// A folder under `root` whose `.git` file names the linked git directory.
fn linked_folder(root: &std::path::Path, name: &str) -> String {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".git"), format!("gitdir: {}\n", root.join("linked-worktree").display())).unwrap();
    dir.to_str().unwrap().to_string()
}

fn warm_up(
    reg: &std::sync::Arc<crate::harness::load::Registry>,
    env: &EnvMap,
    cwd: &str,
    runner: &std::sync::Arc<Sequence>,
    sink: &std::sync::Arc<MemSink>,
) -> crate::harness::detect::Cached {
    use crate::harness::detect::{for_request_cached, refresh_in_background};
    let at = || crate::harness::lookup_cache::with_hook(Some(cwd), || for_request_cached(reg, env, Some(cwd), &|| false));
    let first = at();
    if first.refresh {
        refresh_in_background(reg.clone(), env.clone(), Some(cwd.to_string()), runner.clone(), sink.clone());
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let c = at();
        if !c.refresh || std::time::Instant::now() > deadline {
            return c;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A lookup that failed (or answered without what the role needs) is never a role: after success, a failed refresh leaves the role
/// cold (not the Primary, not a child), asks again only once the retry window has passed, and a later success is warm again.
#[test]
fn a_failed_refresh_leaves_the_role_unknown() {
    use crate::harness::detect::for_request_cached;
    use std::sync::atomic::Ordering::SeqCst;
    // Age the row under the same trust record, isolated from concurrent fixture writes.
    if !crate::harness_fixture::activate_orca() {
        return;
    }
    let (reg, root, env) = cached_fixture("failed");
    let cwd = linked_folder(&root, "work");
    let sink = std::sync::Arc::new(MemSink::default());
    let runner = std::sync::Arc::new(Sequence { answers: Mutex::new(vec![true, false, false, true]), launches: Default::default() });
    let warm = warm_up(&reg, &env, &cwd, &runner, &sink);
    assert!(!warm.cold && warm.harness.is_primary(), "{warm:?}");
    // past the reuse window the held primary asks for a refresh (and is still served); the refresh fails
    std::thread::sleep(std::time::Duration::from_millis(crate::defaults::num("harness.lookup_cache_ttl_ms") + 100));
    let held = crate::harness::lookup_cache::with_hook(Some(&cwd), || for_request_cached(&reg, &env, Some(&cwd), &|| false));
    assert!(
        !held.cold && held.refresh && held.harness.is_primary(),
        "an aged primary is still reported, flagged for refresh (the script treats it as unknown): {held:?}"
    );
    let aged = warm_up(&reg, &env, &cwd, &runner, &sink);
    assert!(aged.cold && aged.failed && !aged.refresh && !aged.uncacheable, "a failed refresh keeps the role unknown and does not retry at once: {aged:?}");
    assert_eq!(runner.launches.load(SeqCst), 2);
    for _ in 0..8 {
        let c = crate::harness::lookup_cache::with_hook(Some(&cwd), || for_request_cached(&reg, &env, Some(&cwd), &|| false));
        assert!(c.cold && !c.refresh, "within the retry window every call stays cold and starts nothing: {c:?}");
    }
    assert_eq!(runner.launches.load(SeqCst), 2, "no lookup started inside the retry window");
    std::thread::sleep(std::time::Duration::from_millis(crate::defaults::num("harness.lookup_cache_ttl_ms") + 100));
    let retry = crate::harness::lookup_cache::with_hook(Some(&cwd), || for_request_cached(&reg, &env, Some(&cwd), &|| false));
    assert!(retry.cold && retry.failed && retry.refresh, "spaced calls still see the failure: {retry:?}");
    let failed = warm_up(&reg, &env, &cwd, &runner, &sink);
    assert!(failed.cold && failed.failed && !failed.refresh);
    assert_eq!(runner.launches.load(SeqCst), 3);
}

/// A session that alternates two folders keeps both answers (one lookup each), and a checkout switched under an unchanged folder is cold
/// again (the linked worktree's HEAD, not only its `.git` pointer, is part of the context).
#[test]
fn rows_are_per_folder_and_a_switched_checkout_is_cold() {
    use crate::harness::detect::for_request_cached;
    use std::sync::atomic::Ordering::SeqCst;
    let (reg, root, env) = cached_fixture("folders");
    let (a, b) = (linked_folder(&root, "a"), linked_folder(&root, "b"));
    let sink = std::sync::Arc::new(MemSink::default());
    let runner = std::sync::Arc::new(Sequence { answers: Mutex::new(vec![true]), launches: Default::default() });
    for cwd in [&a, &b] {
        assert!(!warm_up(&reg, &env, cwd, &runner, &sink).cold);
    }
    assert_eq!(runner.launches.load(SeqCst), 2);
    for n in 0..10 {
        let cwd = if n % 2 == 0 { &a } else { &b };
        let c = crate::harness::lookup_cache::with_hook(Some(cwd), || for_request_cached(&reg, &env, Some(cwd), &|| false));
        assert!(!c.cold && !c.refresh, "alternating folders keep both rows warm: {c:?}");
    }
    assert_eq!(runner.launches.load(SeqCst), 2, "alternating folders starts no lookup");
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(root.join("linked-worktree/HEAD"), "ref: refs/heads/another\n").unwrap();
    let c = crate::harness::lookup_cache::with_hook(Some(&a), || for_request_cached(&reg, &env, Some(&a), &|| false));
    assert!(c.cold && c.refresh, "a switched checkout drops the held answer: {c:?}");
}

/// Outside a daemon dispatch (or with no session or folder) no held row could answer: the non-waiting read says so and neither waits nor
/// launches anything (it has no runner to launch with).
#[test]
fn a_call_no_row_could_answer_is_cold_and_uncacheable() {
    use crate::harness::detect::for_request_cached;
    let (reg, root, env) = cached_fixture("uncacheable");
    let cwd = linked_folder(&root, "work");
    let outside = for_request_cached(&reg, &env, Some(&cwd), &|| false);
    assert!(outside.cold && outside.uncacheable && !outside.refresh, "{outside:?}");
    let no_session = crate::harness::lookup_cache::with_hook(Some(&cwd), || for_request_cached(&reg, &EnvMap::new(), Some(&cwd), &|| false));
    assert!(!no_session.harness.is_primary() || no_session.harness.name.is_none(), "{no_session:?}");
}

/// The counter the fresh-pretool end-to-end tests rely on is live: a waiting read counts, the non-waiting one never does.
#[test]
fn the_sync_lookup_counter_counts_a_waiting_read_only() {
    use crate::harness::detect::{for_request_cached, for_request_with_cwd, sync_lookups_on_this_thread};
    let (reg, root, env) = cached_fixture("counter");
    let cwd = linked_folder(&root, "work");
    let runner = Sequence { answers: Mutex::new(vec![true]), launches: Default::default() };
    let before = sync_lookups_on_this_thread();
    for_request_cached(&reg, &env, Some(&cwd), &|| false);
    assert_eq!(sync_lookups_on_this_thread(), before, "the non-waiting read asks nothing");
    for_request_with_cwd(&reg, &env, Some(&cwd), &runner, &MemSink::default());
    assert!(sync_lookups_on_this_thread() > before, "a waiting read is counted");
}
