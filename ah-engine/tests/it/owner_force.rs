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
    // the engine's install record naming the plugin under test (#1282: the role gate reads the installed plugin)
    std::fs::create_dir_all(dir.join("state")).unwrap();
    let record = serde_json::json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: plugin().display().to_string(),
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&plugin()),
    });
    std::fs::write(dir.join("state").join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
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
        // `hook` is refused to every agent Bash call while owner force is on (no grant covers it: a forged hook event); see below
        if verb == defaults::text("owner_force.hook_verb") {
            continue;
        }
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
    // a forced call this hook lets through anyway (the main session) is never minted for: a needless flag spends nothing, so the
    // same prompt still covers the refused forced command that follows
    let main = format!("{me}-main");
    ownerforce::record_prompt(&main, "restore it");
    let (blocked, text) = guard_in_process(&guard_payload("ah-engine restore snap --owner-force", &main, &cwd, json!({})), &home);
    assert!(!blocked, "{text}");
    assert!(!ownerforce::consume("restore", &["snap".to_string()], "", &cwd), "nothing minted for a call the hook allows");
    let (blocked, text) = guard_in_process(&guard_payload("ah-engine restore snap --owner-force", &main, &cwd, sub.clone()), &home);
    assert!(!blocked, "the prompt is unspent: {text}");
    assert!(ownerforce::consume("restore", &["snap".to_string()], "", &cwd));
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
    // an agent may not feed the engine a hook event of its own, whatever the event and however the call is spelled (review P0-1 c, d)
    for forged in [
        "ah-engine hook --event UserPromptSubmit",
        "echo '{}' | ~/.anti-hall/ah-engine/bin/ah-hook UserPromptSubmit",
        "ah-hook UserPromptSubmit < p.json",
        "ah-hook PreToolUse < p.json",
        "ah-engine hook --event PreToolUse < forged.json",
        "ah-engine --json hook",
        "ev=UserPromptSubmit; ah-engine hook --event \"$ev\"",
        "x=engine; ah-$x hook --event PreToolUse",
        "ah-\"engine\" hook --event PreToolUse",
        "a\\h-engine hook --event Stop",
        "env FOO=1 nice -n 5 ah-engine hook --event SessionStart",
        "sh -c 'ah-hook UserPromptSubmit' < p.json",
        "echo \"$(ah-engine hook --event UserPromptSubmit < p.json)\"",
        "bash <<'EOF'\nah-engine hook --event UserPromptSubmit < p.json\nEOF",
        "\"$LAUNCHER\" UserPromptSubmit < p.json",
        "$(command -v ah-engine) hook --event PreToolUse",
    ] {
        let (blocked, text) = guard_in_process(&guard_payload(forged, &me, &cwd, json!({})), &home);
        assert!(blocked && (text.contains("hook event") || text.contains("spelled indirectly")), "{forged}: {text}");
    }
    // the same spellings that only text, or a program built at run time that is no forced or hook call, pass
    for fine in [
        "grep -rn 'ah-engine hook' docs/",
        "git commit -m \"refuse ah-engine hook --event UserPromptSubmit\"",
        "cat > notes.md <<'EOF'\nah-engine hook --event UserPromptSubmit\nEOF",
        "\"$EDITOR\" notes.md",
        "\"$(which node)\" scripts/x.js --flag",
        "ah-hook mesh send --to admin --message hi",
        "ah-engine status",
    ] {
        let (blocked, text) = guard_in_process(&guard_payload(fine, &me, &cwd, json!({})), &home);
        assert!(!blocked, "{fine}: {text}");
    }
    ownerforce::set_anchor_override(None);
}

/// Review 3 P2: one agent Bash command may carry several forced calls. The command spends ONE consent for all of them (one owner
/// prompt, one agent command): a grant for each refused forced call is minted in one request, all or none; a forced call the hook
/// allows anyway is never minted for; a retried hook for the same command spends nothing; a command past
/// `owner_force.max_calls_per_command` is refused with "split it" before anything is minted.
#[test]
fn one_prompt_covers_every_forced_call_of_one_command_and_a_needless_flag_spends_nothing() {
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some((5353, 17)));
    ownerforce::set_nested_override(Some(false));
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("owner-force-batch-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let cwd = home.display().to_string();
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    let me = format!("of-batch-{}", std::process::id());
    let heal = vec!["heal".to_string()];
    let guard = |cmd: &str| guard_in_process(&guard_payload(cmd, &me, &cwd, sub.clone()), &home);
    // each call alone is refused to a subagent (the premise)
    for one in ["ah-engine update", "ah-engine config heal"] {
        assert!(guard(one).0, "{one} is refused to a subagent");
    }
    // two forced calls, one prompt: both pass, both are used once
    ownerforce::record_prompt(&me, "update and heal it");
    let both = "ah-engine update --owner-force && ah-engine config heal --owner-force";
    let (blocked, text) = guard(both);
    assert!(!blocked, "{text}");
    // the hook retried for the same command re-arms its grants and spends nothing
    let (blocked, text) = guard(both);
    assert!(!blocked, "a retried hook: {text}");
    assert!(ownerforce::consume("update", &[], "", &cwd), "the first call");
    assert!(ownerforce::consume("config", &heal, "", &cwd), "the second call");
    assert!(!ownerforce::consume("update", &[], "", &cwd) && !ownerforce::consume("config", &heal, "", &cwd), "one use each");
    // the same call twice in one command runs twice
    ownerforce::record_prompt(&me, "update twice");
    let (blocked, text) = guard("ah-engine update --owner-force; ah-engine update --owner-force");
    assert!(!blocked, "{text}");
    assert!(ownerforce::consume("update", &[], "", &cwd) && ownerforce::consume("update", &[], "", &cwd), "two grants");
    assert!(!ownerforce::consume("update", &[], "", &cwd));
    // the prompt is spent by that one command: the next forced command needs another message
    let (blocked, text) = guard("ah-engine config heal --owner-force");
    assert!(blocked && text.contains("found no grant"), "spent: {text}");
    // a needless flag on a call the hook allows spends nothing and mints nothing, alone or beside a refused forced call
    ownerforce::record_prompt(&me, "status then update");
    let (blocked, text) = guard("ah-engine status --owner-force");
    assert!(!blocked, "{text}");
    assert!(!ownerforce::consume("status", &[], "", &cwd), "nothing minted for an allowed call");
    let (blocked, text) = guard("ah-engine status --owner-force && ah-engine update --owner-force");
    assert!(!blocked, "the prompt was not spent by the needless flag: {text}");
    assert!(!ownerforce::consume("status", &[], "", &cwd), "the allowed call is not in the batch");
    assert!(ownerforce::consume("update", &[], "", &cwd));
    // a refused call WITHOUT the flag blocks the whole command before anything is minted or spent
    ownerforce::record_prompt(&me, "update it");
    let (blocked, text) = guard("ah-engine update --owner-force && ah-engine config heal");
    assert!(blocked, "the unforced refused call stands: {text}");
    assert!(!ownerforce::consume("update", &[], "", &cwd), "nothing minted");
    let (blocked, text) = guard("ah-engine update --owner-force");
    assert!(!blocked, "the prompt is still unspent: {text}");
    assert!(ownerforce::consume("update", &[], "", &cwd));
    // more forced calls than owner_force.max_calls_per_command: "split it", nothing minted or spent
    let cap = ownerforce::max_calls_per_command();
    ownerforce::record_prompt(&me, "update a lot");
    let many = vec!["ah-engine update --owner-force"; cap + 1].join(" && ");
    let (blocked, text) = guard(&many);
    assert!(blocked && text.contains("Split it"), "{text}");
    assert!(!ownerforce::consume("update", &[], "", &cwd), "nothing minted");
    let at_cap = vec!["ah-engine update --owner-force"; cap].join(" && ");
    let (blocked, text) = guard(&at_cap);
    assert!(!blocked, "at the cap, the unspent prompt covers the command: {text}");
    for k in 0..cap {
        assert!(ownerforce::consume("update", &[], "", &cwd), "grant {k}");
    }
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
}

/// Owner rule (the owner is never locked out): a forced call the PreToolUse guard allows ONLY because of the harness's
/// `[role] agent_owner_allow` (an Orca Primary's `devswarm archive`) still gets a one-shot grant from the same batch consent, so the
/// command line's own `require_resolved_lookup`, refusing it when its role lookup times out under load, lets the owner's call through.
/// A call allowed for any other reason mints nothing. Tested at the seam: the hook side runs the shipped guard with `harnessInfo`
/// answered by a lib-file stand-in (a resolved Orca Primary), and the command-line side drives `gate_for`/`forced_gate` with an
/// unresolved Orca harness (the lookup that failed); no in-process resolved Orca end to end.
#[test]
fn a_forced_call_allowed_only_by_the_owner_allowlist_is_minted_for_and_survives_a_failed_cli_lookup() {
    owner_allowlist_case(true);
}

#[test]
fn a_primary_without_required_role_lookup_cannot_lift_the_owner_lock() {
    owner_allowlist_case(false);
}

fn owner_allowlist_case(require_lookup: bool) {
    use ah_engine::{checks::Verdict, script};
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some((9393, 29)));
    ownerforce::set_nested_override(Some(false));
    let home = crate::common::testtmp::path(format!("owner-force-allowlist-{require_lookup}-{}", std::process::id()));
    let lib = home.join(".anti-hall/logic/lib");
    std::fs::create_dir_all(&lib).unwrap();
    let info = json!({"identity": {"worktree_id": "repo::/main"}, "workspaceId": "x", "role": "primary", "ownerAgentLock": true,
        "requireResolvedLookup": require_lookup, "agentOwnerAllow": ["devswarm archive"]});
    std::fs::write(lib.join("zz-allowlist-test.js"), format!("ahHost.harnessInfo = function () {{ return {:?}; }};", info.to_string())).unwrap();
    let cwd = home.display().to_string();
    let me = format!("of-allowlist-{}", std::process::id());
    let opts = json!({"plugin_root": plugin().display().to_string()});
    // `(blocked, text)` of the guard for `cmd` from the main session (no agent_id) of a resolved Orca Primary
    let guard = |cmd: &str| {
        let p = guard_payload(cmd, &me, &cwd, json!({}));
        let env = RequestEnv::from_pairs([("HOME", cwd.clone()), ("PATH", std::env::var("PATH").unwrap_or_default())]);
        match script::run_forced("engine-role-guard", &p, &opts, "PreToolUse", &env).unwrap().unwrap() {
            Verdict::Exact(x) => (x.code == 2, format!("{}{}", x.out, x.err)),
            other => (false, format!("{other:?}")),
        }
    };
    let archive: Vec<String> = ["archive", "--id", "w"].map(String::from).to_vec();
    let used = |verb: &str, a: &[String]| ownerforce::consume(verb, a, "", &cwd);
    // the premise: the lock refuses an owner verb outside the allowlist, and lifts it for the listed form
    assert!(guard("ah-engine devswarm prune").0, "prune stays locked");
    let (blocked, text) = guard("ah-engine devswarm archive --id w");
    if !require_lookup {
        assert!(blocked, "an allowlist entry without required lookup must leave the owner lock in force: {text}");
        ownerforce::set_anchor_override(None);
        ownerforce::set_nested_override(None);
        return;
    }
    assert!(!blocked, "the allowlisted archive is allowed: {text}");
    // (a) unforced: allowed, nothing minted (no flag, no grant)
    ownerforce::record_prompt(&me, "archive w");
    assert!(!used("devswarm", &archive), "an unforced allowlisted call mints nothing");
    // (b) forced with a typed prompt: allowed and minted, one use
    let (blocked, text) = guard("ah-engine devswarm archive --id w --owner-force");
    assert!(!blocked, "{text}");
    assert!(used("devswarm", &archive), "the allowlisted forced call is minted for");
    assert!(!used("devswarm", &archive), "one use");
    // (c) forced with no prompt left (spent by (b)): still allowed, nothing minted (minting is best effort for it)
    let (blocked, text) = guard("ah-engine devswarm archive --id w --owner-force");
    assert!(!blocked, "a spent prompt never blocks an allowlisted call: {text}");
    assert!(!used("devswarm", &archive), "nothing minted without consent");
    // (d) a forced plainly allowed call: allowed, nothing minted, the prompt unspent
    ownerforce::record_prompt(&me, "status then archive");
    let (blocked, text) = guard("ah-engine status --owner-force");
    assert!(!blocked, "{text}");
    assert!(!used("status", &[]), "a plainly allowed forced call mints nothing");
    let (blocked, text) = guard("ah-engine devswarm archive --id w --owner-force");
    assert!(!blocked, "{text}");
    assert!(used("devswarm", &archive), "the prompt was still unspent");
    // (e) a refused forced call beside an allowlisted forced one: one prompt mints both in one batch
    ownerforce::record_prompt(&me, "prune and archive");
    let prune = vec!["prune".to_string()];
    let (blocked, text) = guard("ah-engine devswarm prune --owner-force && ah-engine devswarm archive --id w --owner-force");
    assert!(!blocked, "{text}");
    assert!(used("devswarm", &prune) && used("devswarm", &archive), "both calls of the command are minted");
    // the command line: its role lookup fails (unresolved under the Orca lock), so it refuses the archive; the grant lets it run once
    let mut unresolved = RequestHarness::default();
    unresolved.name = Some("orca".to_string());
    unresolved.owner_agent_lock = true;
    unresolved.require_resolved_lookup = true;
    unresolved.role_unresolved = true;
    let plain = RequestEnv::from_pairs([("HOME", "/nonexistent")]);
    let judged = || roles::gate_for("devswarm", &archive, &plain, &unresolved, true);
    assert!(judged().is_err(), "the failed lookup refuses the allowlisted archive at the command line");
    let cli = |judged| roles::forced_gate("devswarm", &archive, true, roles::child_caller(&plain, &unresolved), judged, &|v: &str, a: &[String]| used(v, a));
    ownerforce::record_prompt(&me, "archive w");
    assert!(!guard("ah-engine devswarm archive --id w --owner-force").0);
    assert!(cli(judged()).is_ok(), "the grant minted at the hook lets the owner's call through");
    assert!(cli(judged()).is_err(), "one-shot");
    std::fs::remove_dir_all(&home).ok();
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
}

/// Owner rule (the owner is never locked out), #1246: an allowlist-lifted forced call joins the batch mint best effort. When the
/// combined mint fails (the prompt does not mention the lifted call under `require_prompt_mention`, or `owner_force.verbs` does not
/// cover it), the hook retries with only the needed calls: the owner's refused forced call still runs, the lifted one mints nothing.
/// The host mint is wrapped to fail a batch that holds the lifted call beside another, standing in for that all-or-none refusal.
#[test]
fn a_failed_combined_mint_retries_with_only_the_needed_calls() {
    use ah_engine::{checks::Verdict, script};
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some((9394, 30)));
    ownerforce::set_nested_override(Some(false));
    let home = crate::common::testtmp::path(format!("owner-force-retry-{}", std::process::id()));
    let lib = home.join(".anti-hall/logic/lib");
    std::fs::create_dir_all(&lib).unwrap();
    let info = json!({"identity": {"worktree_id": "repo::/main"}, "workspaceId": "x", "role": "primary", "ownerAgentLock": true,
        "requireResolvedLookup": true, "agentOwnerAllow": ["devswarm archive"]});
    let stub = format!(
        "ahHost.harnessInfo = function () {{ return {:?}; }};\nvar realMint = ahHost.ownerForceMintBatch;\n\
         ahHost.ownerForceMintBatch = function (s, l, c) {{ var a = JSON.parse(l); if (a.length > 1 && a.some(function (x) {{ return x[1][0] === 'archive'; }})) return false; return realMint(s, l, c); }};",
        info.to_string()
    );
    std::fs::write(lib.join("zz-retry-test.js"), stub).unwrap();
    let cwd = home.display().to_string();
    let me = format!("of-retry-{}", std::process::id());
    let opts = json!({"plugin_root": plugin().display().to_string()});
    let guard = |cmd: &str| {
        let p = guard_payload(cmd, &me, &cwd, json!({}));
        let env = RequestEnv::from_pairs([("HOME", cwd.clone()), ("PATH", std::env::var("PATH").unwrap_or_default())]);
        match script::run_forced("engine-role-guard", &p, &opts, "PreToolUse", &env).unwrap().unwrap() {
            Verdict::Exact(x) => (x.code == 2, format!("{}{}", x.out, x.err)),
            other => (false, format!("{other:?}")),
        }
    };
    let archive: Vec<String> = ["archive", "--id", "w"].map(String::from).to_vec();
    let prune = vec!["prune".to_string()];
    let used = |verb: &str, a: &[String]| ownerforce::consume(verb, a, "", &cwd);
    ownerforce::record_prompt(&me, "prune and archive");
    let (blocked, text) = guard("ah-engine devswarm prune --owner-force && ah-engine devswarm archive --id w --owner-force");
    assert!(!blocked, "the failed combined mint falls back to the needed call: {text}");
    assert!(used("devswarm", &prune), "the needed forced call is minted");
    assert!(!used("devswarm", &archive), "the lifted call is left out of the retry");
    std::fs::remove_dir_all(&home).ok();
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
}

/// #1141 Opus P3: the hook's lock lift mirrors `roles::allowed_via_owner_allowlist`. Under an active lineage proof the hook cannot run
/// the daemon's process proof, so a listed form (`[role] proven_primary_verbs`, sent as `agentOwnerAllow`) of a caller that is not a
/// child passes the lock at the hook whatever `require_resolved_lookup` says (the command line proves it or refuses it); without a
/// proof the role lookup must resolve the Primary. An unlisted form and a child stay refused.
#[test]
fn under_an_active_proof_the_hook_defers_a_listed_form_to_the_command_line() {
    use ah_engine::{checks::Verdict, script};
    init();
    arm_capturing();
    let base = crate::common::testtmp::path(format!("owner-force-proof-{}", std::process::id()));
    let me = format!("of-proof-{}", std::process::id());
    let opts = json!({"plugin_root": plugin().display().to_string()});
    // each case gets its own home (its own lib stand-in), so no loaded script is reused across cases
    let case = std::cell::Cell::new(0);
    let guard = |role: &str, proof: bool, cmd: &str| {
        case.set(case.get() + 1);
        let home = base.join(case.get().to_string());
        let lib = home.join(".anti-hall/logic/lib");
        std::fs::create_dir_all(&lib).unwrap();
        let cwd = home.display().to_string();
        let info = json!({"identity": {"worktree_id": "repo::/main"}, "workspaceId": "x", "role": role, "ownerAgentLock": true,
            "requireResolvedLookup": false, "proofActive": proof, "agentOwnerAllow": ["devswarm archive"]});
        std::fs::write(lib.join("zz-proof-test.js"), format!("ahHost.harnessInfo = function () {{ return {:?}; }};", info.to_string())).unwrap();
        let p = guard_payload(cmd, &me, &cwd, json!({}));
        let env = RequestEnv::from_pairs([("HOME", cwd.clone()), ("PATH", std::env::var("PATH").unwrap_or_default())]);
        match script::run_forced("engine-role-guard", &p, &opts, "PreToolUse", &env).unwrap().unwrap() {
            Verdict::Exact(x) => (x.code == 2, format!("{}{}", x.out, x.err)),
            other => (false, format!("{other:?}")),
        }
    };
    let (blocked, text) = guard("primary", true, "ah-engine devswarm archive --id w");
    assert!(!blocked, "under a proof the listed form goes on to the command line's proof: {text}");
    assert!(guard("primary", false, "ah-engine devswarm archive --id w").0, "no proof: the lookup must have resolved the Primary");
    assert!(guard("primary", true, "ah-engine devswarm prune").0, "an unlisted form stays locked");
    assert!(guard("child", true, "ah-engine devswarm archive --id w").0, "a child stays locked");
    std::fs::remove_dir_all(&base).ok();
}

/// Review P0-1 (d): an engine call whose name the shell builds from a variable, quotes or escapes is still found: its role refusal
/// stands, a forced one mints nothing and is refused with the way to spell it, and `ah-hook <verb>` (which runs `ah-engine <verb>`)
/// is judged and minted for like `ah-engine <verb>`.
#[test]
fn a_variable_expanded_or_quoted_engine_name_is_still_guarded_and_never_minted_for() {
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some(ME));
    ownerforce::set_nested_override(Some(false));
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("owner-force-dyn-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let cwd = home.display().to_string();
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    let me = format!("of-dyn-{}", std::process::id());
    ownerforce::record_prompt(&me, "update the engine");
    for (cmd, forced) in [
        ("x=engine; ah-$x update", "x=engine; ah-$x update --owner-force"),
        ("x=engine; ah-${x} update", "x=engine; ah-${x} update --owner-force"),
        ("export E=ah-engine; \"$E\" update", "export E=ah-engine; \"$E\" update --owner-force"),
        ("ah-\"engine\" update", "ah-\"engine\" update --owner-force"),
        ("a\\h-engine update", "a\\h-engine update --owner-force"),
        ("sh -c 'x=engine; ah-$x update'", "sh -c 'x=engine; ah-$x update --owner-force'"),
    ] {
        let (blocked, text) = guard_in_process(&guard_payload(cmd, &me, &cwd, sub.clone()), &home);
        assert!(blocked && text.contains("not available"), "the role refusal stands: {cmd}: {text}");
        let (blocked, text) = guard_in_process(&guard_payload(forced, &me, &cwd, sub.clone()), &home);
        assert!(blocked && text.contains("spelled indirectly"), "{forced}: {text}");
        assert!(!ownerforce::consume("update", &[], "", &cwd), "nothing minted for {forced}");
    }
    for cmd in ["v=update; ah-engine \"$v\" --owner-force", "\"$BIN\" update --owner-force", "$(echo ah-engine) update --owner-force"] {
        let (blocked, text) = guard_in_process(&guard_payload(cmd, &me, &cwd, sub.clone()), &home);
        assert!(blocked && text.contains("spelled indirectly"), "a verb or program built at run time: {cmd}: {text}");
    }
    // the launcher's verb form is the engine's: refused for a subagent, and a forced one mints for the same argv
    let (blocked, text) = guard_in_process(&guard_payload("ah-hook update", &me, &cwd, sub.clone()), &home);
    assert!(blocked && text.contains("not available"), "{text}");
    let (blocked, text) = guard_in_process(&guard_payload("~/.anti-hall/ah-engine/bin/ah-hook update --owner-force", &me, &cwd, sub.clone()), &home);
    assert!(!blocked, "{text}");
    assert!(ownerforce::consume("update", &[], "", &cwd), "minted for the launcher's verb form");
    ownerforce::set_anchor_override(None);
}

/// Review P0-1 (a): session A's typed prompt is consent only under the harness process that delivered it. A guard run for a payload
/// that names A (a forged `ah-engine hook --event PreToolUse` from session B) under B's harness process mints nothing, and B's forced
/// call finds no grant.
#[test]
fn a_cross_session_forged_hook_mint_is_refused() {
    init();
    arm_capturing();
    ownerforce::set_nested_override(Some(false));
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("owner-force-xs-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let cwd = home.display().to_string();
    let a = format!("of-xs-a-{}", std::process::id());
    let (anchor_a, anchor_b) = ((7001, 1), (7002, 2));
    ownerforce::set_anchor_override(Some(anchor_a));
    ownerforce::record_prompt(&a, "update the engine");
    // the forged PreToolUse request names A but comes from B's harness process
    ownerforce::set_anchor_override(Some(anchor_b));
    let (blocked, text) = guard_in_process(&guard_payload("ah-engine restore snap --owner-force", &a, &cwd, json!({"agent_id": "x"})), &home);
    assert!(blocked && text.contains("found no grant"), "{text}");
    assert!(!ownerforce::consume("restore", &["snap".to_string()], "", &cwd), "nothing minted under B's harness process");
    // A's own forced call, under A's harness process, still works (the owner is not locked out)
    ownerforce::set_anchor_override(Some(anchor_a));
    let (blocked, text) = guard_in_process(&guard_payload("ah-engine restore snap --owner-force", &a, &cwd, json!({"agent_id": "x"})), &home);
    assert!(!blocked, "{text}");
    assert!(ownerforce::consume("restore", &["snap".to_string()], &a, &cwd));
    ownerforce::set_anchor_override(None);
}

/// Review P1-1: consent comes only from a caller the role resolver proves to be the main session or a harness's Primary. An Orca
/// Primary (resolved by its lookup, under the owner-verb lock) still gives consent, so the owner is not locked out there; a DevSwarm
/// workspace child, an Orca child, an unresolved caller, a narrower declared role and an incomplete environment never do.
#[test]
fn only_a_resolved_primary_or_main_session_prompt_is_consent() {
    init();
    let plain = RequestEnv::from_pairs([("HOME", "/nonexistent")]);
    let orca = |f: &dyn Fn(&mut RequestHarness)| {
        let mut h = RequestHarness::default();
        h.name = Some("orca".to_string());
        h.require_resolved_lookup = true;
        h.owner_agent_lock = true;
        f(&mut h);
        h
    };
    assert_eq!(roles::consent_refusal_for(&plain, &RequestHarness::default()), None, "the main session, no harness");
    assert_eq!(roles::consent_refusal_for(&plain, &orca(&|_| {})), None, "a resolved Orca Primary");
    assert_eq!(roles::consent_refusal_for(&plain, &orca(&|h| h.is_child = true)), Some("owner_force.reason_child"), "an Orca child");
    assert_eq!(roles::consent_refusal_for(&plain, &orca(&|h| h.role_unresolved = true)), Some("owner_force.reason_unresolved"));
    let ws = RequestEnv::from_pairs([("HOME", "/nonexistent"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    assert_eq!(roles::consent_refusal_for(&ws, &RequestHarness::default()), Some("owner_force.reason_child"), "a DevSwarm workspace child");
    let declared = RequestEnv::from_pairs([("HOME", "/nonexistent"), ("ANTIHALL_ROLE", "subagent")]);
    assert_eq!(roles::consent_refusal_for(&declared, &RequestHarness::default()), Some("owner_force.reason_not_primary"));
    assert_eq!(roles::consent_refusal(&RequestEnv::incomplete(), None), Some("owner_force.reason_unresolved"), "an incomplete request environment");
    // the payload side: the event it names and a subagent marker
    let p = |extra: Value| {
        let mut v = json!({"session_id": "s", "hook_event_name": "UserPromptSubmit", "prompt": "go"});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    assert_eq!(
        ownerforce::consent_refusal("UserPromptSubmit", &RequestEnv::incomplete(), &p(json!({"hook_event_name": "PreToolUse"}))),
        Some("owner_force.reason_event_mismatch")
    );
    assert_eq!(ownerforce::consent_refusal("UserPromptSubmit", &RequestEnv::incomplete(), &p(json!({"agent_id": "a1"}))), Some("owner_force.reason_subagent"));
}

/// The answers of the scratch Orca CLI behind the real request path (`orca worktree current --json`).
const ORCA_PRIMARY: &str =
    r#"{"ok":true,"result":{"worktree":{"id":"repo::/main","projectId":"p","repoId":"r","isMainWorktree":true,"parentWorktreeId":null}}}"#;
const ORCA_CHILD: &str =
    r#"{"ok":true,"result":{"worktree":{"id":"repo::/child","projectId":"p","repoId":"r","isMainWorktree":false,"parentWorktreeId":"repo::/main"}}}"#;

/// A scratch Orca host CLI whose answer is the content of `<dir>/answer` (`fail` = exit 1, `slow` = sleep past the op timeout),
/// and the SHIPPED `orca.toml` with only its known location pointed at it (never the host's real install) and its role-lookup op
/// timeout cut to 3 s (a loaded test machine still answers well inside it) so a hung CLI costs the test seconds, not the 20 s it sleeps.
struct OrcaStub {
    dir: PathBuf,
    reg: ah_engine::harness::load::Registry,
}

impl OrcaStub {
    fn new(tag: &str) -> OrcaStub {
        use std::os::unix::fs::PermissionsExt;
        init();
        let dir = crate::common::testtmp::path(format!("owner-force-orca-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("orca");
        let answer = dir.join("answer");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\n[ \"$1 $2 $3\" = 'worktree current --json' ] || exit 2\na=$(cat '{a}')\ncase \"$a\" in\n fail) printf '%s\\n' '{{\"ok\":false,\"error\":{{\"code\":\"runtime_unavailable\"}}}}'; exit 1;;\n slow) sleep 20; exit 1;;\n *) printf '%s\\n' \"$a\";;\nesac\n",
                a = answer.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut reg = (*ah_engine::harness::load::current()).clone();
        let orca = reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
        assert!(orca.file.harness.active, "the shipped orca.toml ships active");
        orca.file.harness.bin.known_locations = vec![bin.display().to_string()];
        orca.file.ops.get_mut("self.workspace").unwrap().timeout_ms = Some(3000);
        let stub = OrcaStub { dir, reg };
        stub.answer(ORCA_PRIMARY);
        stub
    }

    fn answer(&self, a: &str) {
        std::fs::write(self.dir.join("answer"), a).unwrap();
    }

    /// The resolution the daemon's consent path makes, on this registry and the real runner.
    fn resolve(&self) -> impl Fn(&ah_engine::harness::detect::EnvMap, Option<&str>) -> RequestHarness + '_ {
        move |map, cwd| {
            ah_engine::harness::detect::for_request_with_cwd(
                &self.reg,
                map,
                cwd,
                &ah_engine::harness::runner::System::configured(),
                &ah_engine::harness::tele::MemSink::default(),
            )
        }
    }
}

/// The environment the daemon builds for a prompt of the Orca Primary chat (the one this PR is meant for): a Claude Code session in
/// an Orca structured chat, no terminal handle, the socket peer named.
fn orca_primary_env() -> RequestEnv {
    RequestEnv::from_pairs([
        ("HOME", "/nonexistent".to_string()),
        ("PATH", "/usr/bin:/bin".to_string()),
        ("CLAUDE_CODE_SESSION_ID", "cc-primary".to_string()),
        ("ORCA_AGENT_SESSION_ID", "orca-chat-1".to_string()),
        ("ORCA_STRUCTURED_SESSION", "1".to_string()),
    ])
    .with_peer_pid(Some(std::process::id()))
}

/// P1 (review 2): the Orca Primary chat is not locked out. Its prompt, resolved through the SHIPPED `orca.toml` and the real runner
/// against a host CLI that reports the main worktree, is consent.
#[test]
fn an_orca_primary_chat_prompt_resolved_through_the_shipped_harness_file_is_consent() {
    let stub = OrcaStub::new("primary");
    let env = orca_primary_env();
    assert!(env.get("ORCA_TERMINAL_HANDLE").is_none() && env.get("ORCA_AGENT_SESSION_ID").is_some(), "the Orca markers survive the request filter");
    let h = stub.resolve()(&env.to_map(), Some("/"));
    assert_eq!(h.name.as_deref(), Some("orca"), "{h:?}");
    assert!(h.is_primary() && h.owner_agent_lock && h.require_resolved_lookup, "{h:?}");
    assert_eq!(roles::consent_refusal_with(&env, Some("/"), &stub.resolve()), None);
    stub.answer(ORCA_CHILD);
    assert_eq!(roles::consent_refusal_with(&env, Some("/"), &stub.resolve()), Some("owner_force.reason_child"), "a child stays refused");
}

/// P1 (review 2): the role lookup behind an Orca Primary's consent can fail or time out (the host CLI slow or down). That must not
/// lock the owner out: the daemon's consent path reuses the last Primary resolution of the same session under the same harness
/// process. It never overrides a fresh child answer, never lends it to another harness process, and a session never resolved as the
/// Primary gets nothing from it. Runs the shipped `orca.toml` through the real runner against a scratch host CLI.
#[test]
fn an_orca_primary_whose_role_lookup_fails_or_times_out_reuses_its_last_primary_resolution_and_children_stay_refused() {
    let stub = OrcaStub::new("fallback");
    arm_capturing();
    ownerforce::set_nested_override(Some(false));
    let anchor = (6161, 91);
    ownerforce::set_anchor_override(Some(anchor));
    let env = orca_primary_env();
    let session = format!("of-orca-fallback-{}", std::process::id());
    let prompt = |session: &str, text: &str| {
        let p = json!({"session_id": session, "cwd": "/", "hook_event_name": "UserPromptSubmit", "prompt": text});
        ownerforce::record_consent_with("UserPromptSubmit", &env, &p, session, text, &stub.resolve());
    };
    let forced = |session: &str| {
        let ok = ownerforce::mint(session, "update", &["--owner-force".to_string()], "/");
        ok && ownerforce::consume("update", &[], session, "/")
    };
    // resolved as the Primary: consent
    prompt(&session, "please update the engine");
    assert!(forced(&session), "the Orca Primary is not locked out");
    // the host CLI fails, then hangs past the op timeout: the same session under the same harness process keeps its consent
    for answer in ["fail", "slow"] {
        stub.answer(answer);
        let t = std::time::Instant::now();
        prompt(&session, "update it again");
        assert!(t.elapsed() < std::time::Duration::from_secs(15), "{answer}: the lookup is bounded by the op timeout, not the 20 s hang");
        assert!(forced(&session), "{answer}: the last Primary resolution is reused");
    }
    // a fresh child answer is never overridden by the remembered Primary
    stub.answer(ORCA_CHILD);
    prompt(&session, "update please");
    assert!(!ownerforce::mint(&session, "update", &[], "/"), "a child answer stays refused, fallback or not");
    // review 3 P3-1: the child answer also forgot the remembered Primary, so the CLI failing right after it brings nothing back
    stub.answer("fail");
    prompt(&session, "update please");
    assert!(!ownerforce::mint(&session, "update", &[], "/"), "resolved Primary -> child answer -> lookup fails: refused");
    // a fresh Primary answer restores it (and its fallback)
    stub.answer(ORCA_PRIMARY);
    prompt(&session, "update please");
    assert!(forced(&session), "resolved as the Primary again");
    stub.answer("fail");
    prompt(&session, "update please");
    assert!(forced(&session), "the fallback holds again after a fresh Primary answer");
    // another harness process with a failing lookup inherits nothing
    stub.answer("fail");
    ownerforce::set_anchor_override(Some((7171, 92)));
    prompt(&session, "update please");
    assert!(!ownerforce::mint(&session, "update", &[], "/"), "another harness process");
    // a session never resolved as the Primary gets nothing from a failing lookup
    ownerforce::set_anchor_override(Some(anchor));
    let fresh = format!("{session}-never-resolved");
    prompt(&fresh, "update please");
    assert!(!ownerforce::mint(&fresh, "update", &[], "/"), "no earlier Primary resolution");
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
}

/// Review 3 P3-2: the role-lookup fallback covers a lookup that gave no answer, never a detection tie (several harnesses matched,
/// none named): a tie has its own label and records nothing, even right after the same pair was resolved as the Primary.
#[test]
fn a_detection_tie_is_never_reused_by_the_role_lookup_fallback() {
    let stub = OrcaStub::new("tie");
    arm_capturing();
    ownerforce::set_nested_override(Some(false));
    ownerforce::set_anchor_override(Some((8181, 3)));
    let env = orca_primary_env();
    let session = format!("of-orca-tie-{}", std::process::id());
    let payload = json!({"session_id": session, "cwd": "/", "hook_event_name": "UserPromptSubmit", "prompt": "update"});
    let tie = |_: &ah_engine::harness::detect::EnvMap, _: Option<&str>| {
        let mut h = RequestHarness::default();
        h.tie = vec!["orca".to_string(), "other".to_string()];
        h.role_unresolved = true;
        h.require_resolved_lookup = true;
        h
    };
    let forced = || ownerforce::mint(&session, "update", &["--owner-force".to_string()], "/") && ownerforce::consume("update", &[], &session, "/");
    ownerforce::record_consent_with("UserPromptSubmit", &env, &payload, &session, "update", &stub.resolve());
    assert!(forced(), "resolved as the Primary");
    assert_eq!(ownerforce::consent_refusal_with("UserPromptSubmit", &env, &payload, &tie), Some("owner_force.reason_tie"));
    ownerforce::record_consent_with("UserPromptSubmit", &env, &payload, &session, "update", &tie);
    assert!(!forced(), "a tie is never reused");
    stub.answer("fail");
    ownerforce::record_consent_with("UserPromptSubmit", &env, &payload, &session, "update", &stub.resolve());
    assert!(forced(), "a lookup with no answer still is (the tie forgot nothing)");
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
}

/// Review 2 P3: the test stand-ins (`ownerforce::set_anchor_override` / `set_nested_override`, and every other `test-hooks` item) never
/// reach a shipped build. `test-hooks` is enabled by dev-dependencies only: no normal or target dependency names it and no feature
/// turns it on, in this workspace or in the thin client's, so `cargo build --release` of the binaries never compiles them in (and
/// `scripts/build.sh`, which builds every shipped engine binary, fails a build whose artifacts carry it).
#[test]
fn the_test_hooks_feature_is_enabled_by_dev_dependencies_only() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut manifests = vec![root.join("Cargo.toml"), root.join("../ah-launcher/Cargo.toml")];
    for e in std::fs::read_dir(root.join("crates")).unwrap() {
        let m = e.unwrap().path().join("Cargo.toml");
        if m.is_file() {
            manifests.push(m);
        }
    }
    let names_hooks = |v: &toml::Value| {
        v.get("features").and_then(toml::Value::as_array).is_some_and(|f| f.iter().any(|x| x.as_str().is_some_and(|s| s.ends_with("test-hooks"))))
    };
    let mut checked = 0usize;
    for m in &manifests {
        let t: toml::Value = toml::from_str(&std::fs::read_to_string(m).unwrap()).unwrap();
        let mut tables: Vec<&toml::Value> = t.get("dependencies").into_iter().chain(t.get("build-dependencies")).collect();
        if let Some(targets) = t.get("target").and_then(toml::Value::as_table) {
            for spec in targets.values() {
                tables.extend(spec.get("dependencies").into_iter().chain(spec.get("build-dependencies")));
            }
        }
        for deps in tables {
            for (name, d) in deps.as_table().unwrap() {
                checked += 1;
                assert!(!names_hooks(d), "{}: the normal dependency {name} enables test-hooks", m.display());
            }
        }
        if let Some(features) = t.get("features").and_then(toml::Value::as_table) {
            for (f, list) in features {
                if f == "test-hooks" {
                    continue;
                }
                let on = list.as_array().unwrap().iter().filter_map(toml::Value::as_str).any(|s| s.ends_with("test-hooks"));
                assert!(!on, "{}: the feature {f} turns test-hooks on", m.display());
            }
        }
    }
    assert!(manifests.len() > 10 && checked > 50, "the manifests were read: {} manifests, {checked} dependencies", manifests.len());
    let build = std::fs::read_to_string(root.join("scripts/build.sh")).unwrap();
    assert!(build.contains("scripts/check-test-hooks.sh\" \"$msgs\""), "build.sh runs the test-hooks check on its cargo messages");
}

/// Review 3 P1: the build check RUNS and fails a build whose cargo messages carry `test-hooks`. The match sits on the first line and
/// is followed by far more than a pipe buffer of other artifacts: a `grep | grep -q` check under `pipefail` fails open there (the
/// early `grep -q` exit SIGPIPEs the writer, the pipeline status is non-zero and reads as "no match"). A clean build passes, also
/// when `"test-hooks"` appears on a line that is no compiler artifact, and an unreadable message file fails.
#[test]
fn the_build_check_fails_a_build_carrying_test_hooks_and_passes_a_clean_one() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/check-test-hooks.sh");
    let dir = crate::common::testtmp::path(format!("owner-force-buildcheck-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let other: String = (0..6000)
        .map(|i| format!("{{\"reason\":\"compiler-artifact\",\"target\":{{\"kind\":[\"lib\"],\"name\":\"crate{i}\"}},\"features\":[\"default\",\"std\",\"padding-padding-padding\"]}}\n"))
        .collect();
    assert!(other.len() > 512 * 1024, "well past a pipe buffer");
    let hit = "{\"reason\":\"compiler-artifact\",\"target\":{\"kind\":[\"lib\"],\"name\":\"ah-scan\"},\"features\":[\"test-hooks\"]}\n";
    let note = "{\"reason\":\"build-script-executed\",\"package_id\":\"x\",\"features\":[\"test-hooks\"]}\n";
    let run = |name: &str, body: Option<String>| {
        let f = dir.join(name);
        if let Some(b) = body {
            std::fs::write(&f, b).unwrap();
        }
        let out = Command::new("bash").arg("-euo").arg("pipefail").arg(&script).arg(&f).output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    for k in 0..3 {
        let (code, err) = run("carrying.json", Some(format!("{hit}{other}")));
        assert_eq!(code, Some(1), "run {k}: a build carrying test-hooks fails: {err}");
        assert!(err.contains("ah-scan"), "the crate is named: {err}");
    }
    let (code, err) = run("clean.json", Some(format!("{other}{note}")));
    assert_eq!(code, Some(0), "a clean build passes: {err}");
    let (code, _) = run("missing.json", None);
    assert_eq!(code, Some(1), "an unreadable message file fails");
    std::fs::remove_dir_all(&dir).ok();
}

/// #1282 R7 P0: `install-codex --global --root <dir>` is refused to every agent at the hook, the main session included (no harness
/// lock needed), and the owner's forced call runs: a typed prompt mints a grant for the exact call, the command line's gate refuses it
/// (an agent caller, whatever the harness) and stands aside for that grant once.
#[test]
fn the_global_codex_installer_is_owner_only_for_the_main_agent_and_runs_owner_forced() {
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some(ME));
    ownerforce::set_nested_override(Some(false));
    let home = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("owner-force-codex-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let cwd = home.display().to_string();
    let me = format!("of-codex-{}", std::process::id());
    let args: Vec<String> = ["--global", "--root", "/tmp/x"].iter().map(|s| s.to_string()).collect();
    let line = format!("ah-engine install-codex {}", args.join(" "));
    for extra in [json!({}), json!({"agent_id": "a1", "agent_type": "general-purpose"})] {
        let (blocked, text) = guard_in_process(&guard_payload(&line, &me, &cwd, extra.clone()), &home);
        assert!(blocked && text.contains("rewrites the host's own hook settings") && text.contains(ownerforce::flag()), "{extra}: {text}");
        // the owner asked: one grant for the exact call, used once by the command line
        ownerforce::record_prompt(&me, "reinstall the codex hooks");
        let (blocked, text) = guard_in_process(&guard_payload(&format!("{line} --owner-force"), &me, &cwd, extra.clone()), &home);
        assert!(!blocked, "{extra}: {text}");
        let consume = |verb: &str, a: &[String]| ownerforce::consume(verb, a, "", &cwd);
        let judged = roles::check_agent_owner_form("install-codex", &args, true, &|_| false).map_err(|m| (77, m));
        assert!(judged.is_err());
        assert_eq!(roles::forced_gate("install-codex", &args, true, false, judged.clone(), &consume), Ok(()), "{extra}");
        assert!(roles::forced_gate("install-codex", &args, true, false, judged, &consume).is_err(), "{extra}: one shot");
    }
    // a project install by the main agent is not refused at the hook
    let (blocked, text) = guard_in_process(&guard_payload(&line.replace("--global --root /tmp/x", "--dry-run"), &me, &cwd, json!({})), &home);
    assert!(!blocked, "{text}");
    ownerforce::set_anchor_override(None);
}

/// The update routine settles the grant its role gate consumed: a run that ended before it changed anything gives it back (the owner's
/// one command still runs), a run that began installing spent it for good, and only the harness process that used it can settle it.
/// Driven through the daemon's own entry points (the control request the command line sends and the daemon's answer to it).
#[test]
fn an_install_that_failed_before_changing_anything_gives_the_owners_grant_back_and_one_that_began_does_not() {
    init();
    arm_capturing();
    ownerforce::set_anchor_override(Some(ME));
    ownerforce::set_nested_override(Some(false));
    let me = format!("of-settle-{}", std::process::id());
    let cwd = std::env::temp_dir().display().to_string();
    let call: Vec<String> = ["--from-local", "/stage", "--tree", "/tree"].iter().map(|s| s.to_string()).collect();
    let (ok, no) = (defaults::text("owner_force.reply_ok"), defaults::text("owner_force.reply_no"));
    let answer = |how: ownerforce::Settle| {
        let req = ownerforce::settle_request(how, "update", &call, &me, &cwd);
        let (verb, body) = req.split_once(' ').unwrap();
        assert_eq!(verb, defaults::text("owner_force.ctl_settle_verb"));
        ownerforce::settle_answer(body)
    };
    let mint_and_use = || {
        ownerforce::record_prompt(&me, "update it");
        // the PreToolUse guard mints for the exact forced call; the command line then uses it
        assert!(ownerforce::mint(&me, "update", &call, &cwd), "a typed prompt mints one grant");
        ownerforce::consume("update", &call, &me, &cwd)
    };
    // round 1: used, then the run failed its checks (nothing changed): refunded, and the same call runs once more
    assert!(mint_and_use(), "the grant is used");
    assert!(!ownerforce::consume("update", &call, &me, &cwd), "spent while the run is in flight");
    assert_eq!(answer(ownerforce::Settle::Refund), ok, "nothing was changed: the grant comes back");
    assert_eq!(answer(ownerforce::Settle::Refund), no, "a refund settles once");
    assert!(ownerforce::consume("update", &call, &me, &cwd), "the owner's one command runs with the grant it was given");
    // that run began installing: committed, never refunded
    assert_eq!(answer(ownerforce::Settle::Commit), ok);
    assert_eq!(answer(ownerforce::Settle::Refund), no, "a run that began installing cannot give its grant back");
    assert!(!ownerforce::consume("update", &call, &me, &cwd), "and the call is refused again");
    // another harness process never settles it
    ownerforce::record_prompt(&me, "update it again");
    assert!(ownerforce::mint(&me, "update", &call, &cwd));
    assert!(ownerforce::consume("update", &call, &me, &cwd));
    ownerforce::set_anchor_override(Some((9, 1)));
    assert_eq!(answer(ownerforce::Settle::Refund), no, "another harness process");
    ownerforce::set_anchor_override(Some(ME));
    assert_eq!(answer(ownerforce::Settle::Refund), ok);
    ownerforce::set_anchor_override(None);
    ownerforce::set_nested_override(None);
}
