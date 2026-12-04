//! Owner force (owner order 2026-12-05): every engine refusal of an owner request stands aside for a one-shot grant minted from a
//! typed owner prompt, and only then. The matrix is read at test time, so a verb added later is covered without editing this file.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use ah_engine::harness::detect::RequestHarness;
use ah_engine::ownerforce::{self, Anchor, Book};
use ah_engine::reqenv::RequestEnv;
use ah_engine::{defaults, roles};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const ME: Anchor = (4242, 77);
const T0: u64 = 1_000_000_000;

fn init() {
    ah_engine::init();
    defaults::init().unwrap();
}

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

/// The owner arguments that make a call of `verb` owner-level (one per owner argument), or the bare verb when the verb is owner-level
/// by its roles alone. `mesh` reads its owner argument as the verb word.
fn owner_forms(verb: &str) -> Vec<Vec<String>> {
    let r = roles::row(verb).unwrap();
    let mut out: Vec<Vec<String>> = r.owner_args.iter().map(|a| vec![a.to_string()]).collect();
    out.push(Vec::new());
    out
}

/// The refusal paths a command-line caller can meet, each as (name, environment, resolved harness, agent caller).
fn paths() -> Vec<(&'static str, RequestEnv, RequestHarness, bool)> {
    let ws = RequestEnv::from_pairs([("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    let plain = RequestEnv::from_pairs([("HOME", "/nonexistent")]);
    let served = |f: &dyn Fn(&mut RequestHarness)| {
        let mut h = RequestHarness::default();
        h.name = Some("orca".to_string());
        h.identity.insert("workspace_id".to_string(), Some("wt-1".to_string()));
        h.require_resolved_lookup = true;
        f(&mut h);
        h
    };
    vec![
        // the role matrix and the owner-argument rule ("not available to workspace sessions"), DevSwarm child
        ("matrix_workspace", ws, RequestHarness::default(), false),
        // require_resolved_lookup: an unresolved caller ("not available to unresolved sessions")
        ("unresolved", plain.clone(), served(&|h| h.role_unresolved = true), false),
        // require_resolved_lookup: a resolved child of a harness that proves the Primary
        ("harness_child", plain.clone(), served(&|h| h.is_child = true), false),
        // owner_agent_lock: a resolved Primary agent under Orca
        ("owner_agent_lock", plain, served(&|h| h.owner_agent_lock = true), true),
    ]
}

/// A consumer that answers from `book` the way the daemon does (the harness process is the request's).
fn consumer<'a>(book: &'a RefCell<Book>, cwd: &'a str, now: u64) -> impl Fn(&str, &[String]) -> bool + 'a {
    let _ = cwd;
    move |verb: &str, args: &[String]| book.borrow_mut().consume(verb, args, "", Some(ME), now).is_some()
}

/// Every refused (verb, form, path) case: a Primary-side caller (the main session, an unresolved caller, a resolved Primary agent under
/// the owner-verb lock) runs once with a fresh prompt and the flag; a child (a DevSwarm workspace child, a harness's resolved child)
/// never does, it is told to ask its Primary (P1-1: children never get owner force).
#[test]
fn every_matrix_verb_on_every_refusal_path_passes_with_a_fresh_prompt_and_the_flag_and_stays_refused_without() {
    init();
    let hint = roles::force_text("owner_force.msg_hint");
    let no_grant = roles::force_text("owner_force.msg_no_grant");
    let ask_primary = roles::force_text("owner_force.msg_child");
    let cwd = "/";
    let mut refused_cases = 0usize;
    let mut per_path: std::collections::BTreeMap<&str, usize> = Default::default();
    let verbs = roles::verbs();
    assert!(verbs.len() > 40, "the matrix is read at test time: {}", verbs.len());
    for verb in &verbs {
        for args in owner_forms(verb) {
            for (name, env, h, agent) in paths() {
                let Err(_) = roles::gate_for(verb, &args, &env, &h, agent) else { continue };
                refused_cases += 1;
                *per_path.entry(name).or_default() += 1;
                let mut forced_args = args.clone();
                forced_args.push(ownerforce::flag().to_string());
                let child = roles::child_caller(&env, &h);
                assert_eq!(child, name == "matrix_workspace" || name == "harness_child", "{name}");
                // without the flag: refused, and the refusal names the path that works (a child: ask the Primary)
                let (code, msg) = roles::forced_gate(verb, &args, false, child, roles::gate_for(verb, &args, &env, &h, agent), &|_, _| true).unwrap_err();
                assert_eq!(code, defaults::num("roles.refuse_exit") as i32);
                assert!(msg.ends_with(if child { &ask_primary } else { &hint }), "{verb} {args:?} {name}: {msg}");
                // the flag with no typed prompt: no grant, refused
                let book = RefCell::new(Book::default());
                assert!(book.borrow_mut().mint("s1", verb, &forced_args, cwd, Some(ME), T0).is_err());
                let judged = roles::gate_for(verb, &args, &env, &h, agent);
                let (_, msg) = roles::forced_gate(verb, &args, true, child, judged, &consumer(&book, cwd, T0 + 1)).unwrap_err();
                assert!(msg.ends_with(if child { &ask_primary } else { &no_grant }), "{verb} {args:?} {name}: {msg}");
                // a typed prompt of the session within the window, then the flag: one run, and one only; a child: never, even with a grant
                book.borrow_mut().record_prompt("s1", "please do it", ME, T0);
                book.borrow_mut().mint("s1", verb, &forced_args, cwd, Some(ME), T0 + 2).unwrap();
                let judged = roles::gate_for(verb, &args, &env, &h, agent);
                let first = roles::forced_gate(verb, &args, true, child, judged, &consumer(&book, cwd, T0 + 3));
                if child {
                    let (_, msg) = first.unwrap_err();
                    assert!(msg.ends_with(&ask_primary), "a child never gets owner force: {verb} {args:?} {name}: {msg}");
                    assert_eq!(book.borrow().grants(), 1, "a child's refusal does not even use the grant: {verb} {name}");
                    continue;
                }
                assert!(first.is_ok(), "{verb} {args:?} {name}");
                let judged = roles::gate_for(verb, &args, &env, &h, agent);
                assert!(roles::forced_gate(verb, &args, true, child, judged, &consumer(&book, cwd, T0 + 4)).is_err(), "one shot: {verb} {name}");
            }
        }
    }
    eprintln!("owner force: {refused_cases} refused (verb, form, path) cases over {} verbs, by path {per_path:?}", verbs.len());
    for (name, ..) in paths() {
        assert!(per_path.get(name).copied().unwrap_or(0) > 0, "path {name} refused nothing: the table no longer reaches it");
    }
    for verb in ["update", "config", "codex-activate", "devswarm", "settings", "harness"] {
        let forms = owner_forms(verb);
        assert!(forms.iter().any(|a| paths().iter().any(|(_, e, h, ag)| roles::gate_for(verb, a, e, h, *ag).is_err())), "{verb} is reached by the table");
    }
}

/// P1-1: a workspace child never gets owner force, even holding a grant: its self-only refusal stands and tells it to ask its Primary.
#[test]
fn a_workspace_childs_self_only_refusal_never_stands_aside_it_asks_its_primary() {
    init();
    let env = RequestEnv::from_pairs([("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    let h = RequestHarness::default();
    assert!(roles::child_caller(&env, &h));
    let args: Vec<String> = ["read", "--id", "ws-2"].iter().map(|s| s.to_string()).collect();
    let judged = || roles::gate_for("mesh", &args, &env, &h, false);
    assert!(judged().is_err(), "DevSwarm behaviour without the flag is unchanged");
    let book = RefCell::new(Book::default());
    book.borrow_mut().record_prompt("s1", "read ws-2's mail", ME, T0);
    book.borrow_mut().mint("s1", "mesh", &args, "/", Some(ME), T0).unwrap();
    let (_, msg) = roles::forced_gate("mesh", &args, true, true, judged(), &consumer(&book, "/", T0 + 1)).unwrap_err();
    assert!(msg.ends_with(&roles::force_text("owner_force.msg_child")), "{msg}");
}

/// Run the built binary with a clean environment (no daemon is started: `AH_ENGINE_NOSPAWN`).
fn run(argv: &[&str], extra: &[(&str, &str)]) -> (i32, String, String) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("owner-force-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("home")).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(argv)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", dir.join("home"))
        .env("AH_ENGINE_DIR", dir.join("state"))
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_ENGINE_PLUGIN_ROOT", plugin())
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c.envs(extra.iter().copied());
    let ch = c.spawn().unwrap();
    let o = ch.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

#[test]
fn the_command_line_refuses_a_forced_call_when_no_daemon_holds_a_grant_and_strips_the_flag_before_judging() {
    init();
    let ws = [("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")];
    // no daemon: fail closed, with the no-grant text
    let (code, _, err) = run(&["restore", "nowhere", "--owner-force"], &ws);
    assert_eq!(code, 77, "{err}");
    assert!(err.contains("not available to workspace sessions") && err.contains("ask your Primary"), "a child never gets owner force: {err}");
    // unforced: the same refusal, with the path that works named
    let (code, _, err) = run(&["restore", "nowhere"], &ws);
    assert_eq!(code, 77, "{err}");
    assert!(err.contains("ask your Primary"), "{err}");
    // the main session (no child marker), no daemon: fail closed, with the no-grant text
    let (code, _, err) = run(&["restore", "nowhere", "--owner-force"], &[("ANTIHALL_ROLE", "subagent")]);
    assert_eq!(code, 77, "{err}");
    assert!(err.contains("found no grant"), "{err}");
    // `mesh --owner-force dump` is the owner-level dump, never a verb word of its own
    let (code, _, err) = run(&["mesh", "--owner-force", "dump", "--db", "/nonexistent/x.db"], &ws);
    assert_eq!(code, 77, "{err}");
    // a call nothing refuses runs with the flag removed
    assert_eq!(run(&["status", "--owner-force"], &ws).0, run(&["status"], &ws).0);
}

fn guard_payload(cmd: &str, session: &str, cwd: &str, extra: Value) -> Value {
    let mut p = json!({"session_id": session, "cwd": cwd, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

/// The PreToolUse guard in this process (armed as the daemon is), for a payload; `(blocked, text)`.
fn guard_in_process(p: &Value, home: &std::path::Path) -> (bool, String) {
    let check = ah_engine::checks::get("engine-role-guard").unwrap();
    let null = Value::Null;
    let subject = ah_engine::rules::Subject {
        event: "PreToolUse",
        tool: Some("Bash"),
        cwd: p.get("cwd").and_then(Value::as_str),
        tool_input: p.get("tool_input").unwrap_or(&null),
        prompt: None,
    };
    let opts = json!({"plugin_root": plugin().display().to_string(), "host": "claude"});
    let env = RequestEnv::from_pairs([
        ("HOME", home.display().to_string()),
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("AH_ENGINE_PLUGIN_ROOT", plugin().display().to_string()),
    ]);
    match ah_engine::checks::run_env_guarded(check, &subject, p, &opts, &env) {
        Some(ah_engine::checks::Verdict::Exact(x)) => (x.code == 2, format!("{}{}", x.out, x.err)),
        Some(ah_engine::checks::Verdict::Block(m)) => (true, m),
        other => (false, format!("{other:?}")),
    }
}

static CAPTURED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn capture(_cwd: &str, body: &str) {
    CAPTURED.lock().unwrap().push(body.to_string());
}

/// Arm owner force in this process as the daemon does, with a notifier that keeps every mailbox body.
fn arm_capturing() {
    ownerforce::arm(Some(capture));
}

#[test]
fn the_pretooluse_guard_mints_only_for_a_typed_prompt_of_the_payload_session_and_the_command_line_uses_it_once() {
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some(ME));
    ownerforce::set_nested_override(Some(false));
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("owner-force-guard-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let cwd = home.display().to_string();
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    let me = format!("of-guard-{}", std::process::id());
    let other = format!("{me}-other");
    let mut covered = 0usize;
    for verb in roles::verbs() {
        for args in owner_forms(verb) {
            let line = std::iter::once(verb.to_string()).chain(args.iter().cloned()).collect::<Vec<_>>().join(" ");
            let plain = guard_payload(&format!("ah-engine {line}"), &me, &cwd, sub.clone());
            let (blocked, text) = guard_in_process(&plain, &home);
            if !blocked {
                continue; // a subagent may run this form: nothing to force
            }
            covered += 1;
            assert!(text.contains(ownerforce::flag()), "{line}: the refusal names the working path: {text}");
            // another session's payload (no typed prompt of its own) mints nothing
            let forced = format!("ah-engine {line} --owner-force");
            ownerforce::record_prompt(&me, "please run it");
            let (blocked, text) = guard_in_process(&guard_payload(&forced, &other, &cwd, sub.clone()), &home);
            assert!(blocked && text.contains("found no grant"), "{line}: {text}");
            // the session's subagent (its payload carries the parent session) with a typed prompt: allowed, one grant for the exact call
            let (blocked, text) = guard_in_process(&guard_payload(&forced, &me, &cwd, sub.clone()), &home);
            assert!(!blocked, "{line}: {text}");
            ownerforce::set_anchor_override(Some((9, 1)));
            assert!(!ownerforce::consume(verb, &args, "", &cwd), "{line}: another session's harness process");
            ownerforce::set_anchor_override(Some(ME));
            let mut other_args = args.clone();
            other_args.push("--extra".into());
            assert!(!ownerforce::consume(verb, &other_args, "", &cwd), "{line}: another command");
            assert!(ownerforce::consume(verb, &args, "", &cwd), "{line}: the command line's argv is the guard's key");
            assert!(!ownerforce::consume(verb, &args, "", &cwd), "{line}: one shot");
        }
    }
    eprintln!("owner force guard: {covered} refused (verb, form) cases for a subagent");
    assert!(covered > 20, "{covered}");
    // a quoted argument keys the same as the command line's argv
    ownerforce::record_prompt(&me, "set it");
    let (blocked, text) = guard_in_process(&guard_payload("ah-engine settings set 'a b' --owner-force", &me, &cwd, sub.clone()), &home);
    assert!(!blocked, "{text}");
    assert!(ownerforce::consume("settings", &["set".to_string(), "a b".to_string()], "", &cwd));
    // a forced call this hook already lets through (the main session) still gets its grant: the command line judges on its own
    let main = format!("{me}-main");
    ownerforce::record_prompt(&main, "restore it");
    let (blocked, text) = guard_in_process(&guard_payload("ah-engine restore snap --owner-force", &main, &cwd, json!({})), &home);
    assert!(!blocked, "{text}");
    assert!(ownerforce::consume("restore", &["snap".to_string()], "", &cwd), "minted although the hook allowed it");
    // the command shapes agents type key the same as the argv the command line receives
    for (cmd, verb, argv) in [
        ("ah-engine update --owner-force 2>&1 | tail -5", "update", &[][..]),
        ("ah-engine config heal --owner-force >/dev/null; echo done", "config", &["heal"][..]),
        ("~/.anti-hall/ah-engine/bin/ah-engine codex-activate --owner-force && echo ok", "codex-activate", &[][..]),
        ("ah-engine --json config heal --owner-force", "config", &["heal"][..]),
        ("ah-engine config heal --json --owner-force", "config", &["heal", "--json"][..]),
    ] {
        ownerforce::record_prompt(&me, "go");
        let (blocked, text) = guard_in_process(&guard_payload(cmd, &me, &cwd, sub.clone()), &home);
        assert!(!blocked, "{cmd}: {text}");
        let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
        assert!(ownerforce::consume(verb, &argv, "", &cwd), "{cmd}: the command line's argv {argv:?}");
    }
    // every grant minted and used is posted to the owner's mailbox (and logged under owner_force.log_kind)
    let posted = CAPTURED.lock().unwrap().clone();
    let (minted, used) = (defaults::text("owner_force.code_minted"), defaults::text("owner_force.code_used"));
    assert!(posted.iter().any(|b| b.contains(&format!(" {minted}:")) && b.contains("restore")), "{posted:?}");
    assert!(posted.iter().any(|b| b.contains(&format!(" {used}:")) && b.contains("restore")), "{posted:?}");
    // an agent may not feed the engine a prompt event of its own
    for forged in
        ["ah-engine hook --event UserPromptSubmit", "echo '{}' | ~/.anti-hall/ah-engine/bin/ah-hook UserPromptSubmit", "ah-hook UserPromptSubmit < p.json"]
    {
        let (blocked, text) = guard_in_process(&guard_payload(forged, &me, &cwd, json!({})), &home);
        assert!(blocked && text.contains("prompt event"), "{forged}: {text}");
    }
    assert!(!guard_in_process(&guard_payload("ah-hook PreToolUse < p.json", &me, &cwd, json!({})), &home).0, "another event is not consent");
    ownerforce::set_anchor_override(None);
}
