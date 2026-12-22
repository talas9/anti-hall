//! T-119 #1106 (P2a): the DevSwarm harness file reproduces today's hivecontrol argv. Every expected argv below is built from
//! the LIVE engine config keys today's callers read (devswarm_act.argv_*, devswarm_cli.rr_list_args, devswarm_recon.*,
//! mesh_write.roster_children_args, agent_tracker.native_wake, devswarm_gates.cg_probe_args, devswarm_ingest.*), with the
//! same substitution those callers apply (the act script's whole-string `{name}` fill, a concatenated id, branch or
//! passthrough tail), and compared with what the harness renderer makes of `harness/devswarm.toml` for the same inputs.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use ah_engine::defaults;
use ah_engine::harness::render::render;
use ah_engine::harness::safety::Table;
use std::collections::BTreeMap;

fn list(key: &str) -> Vec<String> {
    defaults::list(key).into_iter().map(str::to_string).collect()
}

/// The act script's `dsFill`: every `{k}` in every element replaced by its value.
fn ds_fill(key: &str, vars: &[(&str, &str)]) -> Vec<String> {
    list(key)
        .into_iter()
        .map(|mut t| {
            for (k, v) in vars {
                t = t.replace(&format!("{{{k}}}"), v);
            }
            t
        })
        .collect()
}

fn cat(mut a: Vec<String>, b: &[&str]) -> Vec<String> {
    a.extend(b.iter().map(|s| s.to_string()));
    a
}

#[test]
fn every_devswarm_op_renders_todays_argv_for_the_same_inputs() {
    ah_engine::init();
    defaults::init().unwrap();
    let reg = ah_engine::harness::load::load_from(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"), None);
    let ds = reg.get("devswarm").expect("devswarm.toml loads");
    let table = Table::current();
    let r = |op: &str, args: &[(&str, &str)], tail: &[&str]| -> Vec<String> {
        let a: BTreeMap<String, String> = args.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let t: Vec<String> = tail.iter().map(|s| s.to_string()).collect();
        render(&table, op, ds.file.ops.get(op).unwrap_or_else(|| panic!("devswarm.toml maps {op}")), &a, &t).unwrap_or_else(|e| panic!("{op}: {e:?}")).argv
    };
    let id = "9f1c2d3e-0000-4000-8000-000000000001";
    assert_eq!(r("workspace.archive", &[("id", id)], &[]), ds_fill("devswarm_act.argv_archive", &[("id", id)]));
    assert_eq!(r("workspace.delete", &[("id", id)], &[]), ds_fill("devswarm_act.argv_delete", &[("id", id)]));
    let rest = ["feat-x", "-s", "main", "--from-local", "-a", "claude", "-t", "Title"];
    let strip = list("devswarm_act.create_strip");
    let kept: Vec<&str> = rest.iter().copied().filter(|a| !strip.iter().any(|s| s == a)).collect();
    assert_eq!(r("workspace.create", &[], &rest), cat(list("devswarm_act.argv_create"), &kept));
    assert_eq!(
        r("workspace.set_title", &[("branch", "feat-x"), ("title", "A title")], &[]),
        ds_fill("devswarm_act.argv_title", &[("branch", "feat-x"), ("title", "A title")])
    );
    assert_eq!(r("workspace.merge_check", &[], &[]), list("devswarm_act.argv_check_merge"));
    assert_eq!(r("workspace.merge", &[], &["--squash"]), cat(list("devswarm_act.argv_merge"), &["--squash"]));
    assert_eq!(r("workspace.list", &[], &[]), list("devswarm_cli.rr_list_args"));
    assert_eq!(r("workspace.list", &[], &[]), list("devswarm_recon.list_all_args"));
    assert_eq!(r("workspace.list", &[("scope", "children")], &[]), list("mesh_write.roster_children_args"));
    assert_eq!(r("workspace.info", &[], &[]), list("devswarm_recon.probe_args"));
    // the native wake and the mesh pull read their argv from the harness file since L2 (their old engine keys are gone): the
    // goldens are the argv hivecontrol 2.5.7 answers (docs/DEVSWARM-2.5.7-COMPAT-EVIDENCE.md)
    assert_eq!(r("workspace.info", &[("id", id)], &[]), ["workspace", "info", id]);
    assert_eq!(r("workspace.wake", &[("branch", "feat-x"), ("prompt", "you have mail")], &[]), ["workspace", "reactivate-child", "feat-x", "you have mail"]);
    assert_eq!(r("msg.peek", &[], &[]), ["workspace", "read-messages"]);
    assert_eq!(r("msg.count", &[], &[]), list("devswarm_gates.cg_probe_args"));
    // the native drain's monitor reads its argv from the harness file since L2b (devswarm_ingest.monitor_args / flag_* are gone)
    assert_eq!(r("msg.watch", &[("interval", "5"), ("timeout", "30")], &[]), ["workspace", "monitor", "-i", "5", "-t", "30"]);
    assert_eq!(r("probe.capabilities", &[], &[]), list("devswarm_act.argv_version"));
}

/// Where the harness is stricter than today (recorded, not hidden): today's act script fills a title or id that starts with
/// `-` as is; the harness renderer refuses it before any process starts (it would read as a flag).
#[test]
fn the_renderer_refuses_dash_values_where_todays_fill_passed_them() {
    ah_engine::init();
    defaults::init().unwrap();
    let reg = ah_engine::harness::load::load_from(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"), None);
    let ds = reg.get("devswarm").unwrap();
    let a: BTreeMap<String, String> = [("branch".to_string(), "b".to_string()), ("title".to_string(), "-x".to_string())].into();
    assert!(render(&Table::current(), "workspace.set_title", ds.file.ops.get("workspace.set_title").unwrap(), &a, &[]).is_err());
    assert_eq!(ds_fill("devswarm_act.argv_title", &[("branch", "b"), ("title", "-x")]).last().map(String::as_str), Some("-x"));
}

/// L1 (T-119 #1106): every argv the DevSwarm action decisions build (the act script's `dsFill` of `devswarm_act.argv_*`, the
/// create / merge passthrough tails) binds to the harness op `devswarm_act.host_ops` names for its verb, and the harness renders
/// it back to exactly that argv, so the action layer runs through `Harness::op` with today's argv. A mismatch is refused.
#[test]
fn every_action_argv_runs_through_its_harness_op_unchanged() {
    use ah_engine::dsact::runner::{HostCall, harness_for, op_for};
    use ah_engine::harness::safety::Caller;
    ah_engine::init();
    defaults::init().unwrap();
    let h = harness_for(&Default::default(), None).expect("auto with no marker falls back to the devswarm harness");
    assert_eq!(h.name, defaults::text("harness.fallback"));
    let cases: Vec<(Caller, Vec<String>)> = vec![
        (Caller::Automatic("auto-archive".into()), ds_fill("devswarm_act.argv_archive", &[("id", "ws-1")])),
        (Caller::Owner, ds_fill("devswarm_act.argv_archive", &[("id", "ws-1")])),
        (Caller::Owner, ds_fill("devswarm_act.argv_delete", &[("id", "ws-1")])),
        (Caller::Owner, list("devswarm_act.argv_create")),
        (Caller::Owner, cat(list("devswarm_act.argv_create"), &["feat/x", "--prompt", "do it"])),
        (Caller::Owner, ds_fill("devswarm_act.argv_title", &[("branch", "feat/x"), ("title", "A title")])),
        (Caller::Owner, list("devswarm_act.argv_check_merge")),
        (Caller::Owner, cat(list("devswarm_act.argv_merge"), &["--squash"])),
        // the mesh callers run as the agent: `rr list` (all), the roster's children listing, and the mesh archive verb's argv
        (Caller::Agent, list("devswarm_cli.rr_list_args")),
        (Caller::Agent, list("devswarm_recon.list_all_args")),
        (Caller::Agent, list("mesh_write.roster_children_args")),
        (Caller::Agent, cat(list("devswarm_cli.hc_archive_args"), &["ws-1"])),
    ];
    for (caller, argv) in cases {
        let op = op_for(&argv[1]).unwrap_or_else(|| panic!("no host op for {argv:?}"));
        let call = HostCall::bound(&h, op, &argv, caller.clone(), None).unwrap_or_else(|e| panic!("{argv:?} as {op}: {e:?}"));
        assert_eq!(call.admit(&h).unwrap(), argv, "{op} renders today's argv");
    }
    // the guards the harness adds on top: an argv that does not fit its template, a dash id, a stripped or denied passthrough
    let archive = op_for("archive").unwrap();
    assert!(HostCall::bound(&h, archive, &cat(ds_fill("devswarm_act.argv_archive", &[("id", "ws-1")]), &["extra"]), Caller::Owner, None).is_err());
    assert!(HostCall::bound(&h, archive, &ds_fill("devswarm_act.argv_archive", &[("id", "-ws")]), Caller::Owner, None).is_err());
    assert!(
        HostCall::bound(&h, op_for("delete").unwrap(), &ds_fill("devswarm_act.argv_delete", &[("id", "ws-1")]), Caller::Automatic("auto-archive".into()), None)
            .is_err()
    );
    let create = op_for("create").unwrap();
    assert!(
        HostCall::bound(&h, create, &cat(list("devswarm_act.argv_create"), &["b", "--from-local"]), Caller::Owner, None).is_err(),
        "stripped: renders differently"
    );
    assert!(HostCall::bound(&h, create, &cat(list("devswarm_act.argv_create"), &["b", "--force"]), Caller::Owner, None).is_err(), "denied");
    // `none` switches the host off; a named harness that is not there is no harness
    let env = |v: &str| [(defaults::text("harness.active_env").to_string(), v.to_string())].into_iter().collect();
    assert!(harness_for(&env(defaults::text("harness.word_none")), None).is_err());
    assert!(harness_for(&env("no-such-harness"), None).is_err());
    // the fallback harness's own kill variable switches it off here too (as detection and for_request read it)
    let kill = h.file.detect.kill_env.clone().expect("the devswarm file declares its kill variable");
    assert!(harness_for(&[(kill, "1".to_string())].into_iter().collect(), None).is_err());
}

fn request_env(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).chain([("HOME".to_string(), "/nonexistent-home".to_string())]).collect()
}

/// The request-env resolver (`for_request`) says what the command-line role gate (`roles::role_from_env`) says today for a
/// DevSwarm child and a Primary, reports the declared identity, and gives Orca only while its file is active.
#[test]
fn the_request_resolver_matches_todays_role_and_resolves_orca_only_when_active() {
    use ah_engine::harness::detect::for_request;
    use ah_engine::reqenv::RequestEnv;
    ah_engine::init();
    defaults::init().unwrap();
    let reg = ah_engine::harness::load::load_from(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"), None);
    let role_of = |pairs: &[(&str, &str)]| ah_engine::roles::role_from_env(&RequestEnv::from_pairs(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()))));
    let child = [("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_REPO_ID", "r-1"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_TERMINAL_ID", "t-1")];
    let primary = [("DEVSWARM_BUILDER_ID", "b-0"), ("DEVSWARM_REPO_ID", "r-1"), ("DEVSWARM_SOURCE_BRANCH", "")];
    for (pairs, want_child) in [(&child[..], true), (&primary[..], false)] {
        let r = for_request(&reg, &request_env(pairs));
        assert_eq!(r.name.as_deref(), Some("devswarm"));
        assert_eq!(r.is_child, role_of(pairs) == "workspace", "same child/primary answer as roles.rs");
        assert_eq!(r.is_child, want_child);
        assert_eq!(r.role(), if want_child { "child" } else { "primary" });
        assert_eq!(r.identity["workspace_id"].as_deref(), pairs.iter().find(|(k, _)| *k == "DEVSWARM_BUILDER_ID").map(|(_, v)| *v));
    }
    let r = for_request(&reg, &request_env(&child));
    assert_eq!((r.identity["repo_id"].as_deref(), r.identity["terminal_id"].as_deref()), (Some("r-1"), Some("t-1")));
    assert!(r.in_workspace("/Users/x/.devswarm/repos/y/z") && !r.in_workspace("/Users/x/code"));
    assert_eq!(r.guards, reg.get("devswarm").unwrap().file.guards);
    // no harness evidence: none, Primary, nothing inside a workspace
    let none = for_request(&reg, &request_env(&[]));
    assert_eq!((none.name.clone(), none.is_child, none.in_workspace("/Users/x/.devswarm/repos/y")), (None, false, false));
    // the kill variable switches a harness off, also when a setting names it
    assert_eq!(for_request(&reg, &request_env(&[("DEVSWARM_SOURCE_BRANCH", "b"), ("DISABLE_ANTIHALL_DEVSWARM", "1")])).name, None);
    assert_eq!(for_request(&reg, &request_env(&[("ANTIHALL_HARNESS", "devswarm"), ("DISABLE_ANTIHALL_DEVSWARM", "1")])).name, None);
    assert_eq!(for_request(&reg, &request_env(&[("ANTIHALL_HARNESS", "none"), ("DEVSWARM_SOURCE_BRANCH", "b")])).name, None, "none = core only");

    // an Orca chat: orca.toml ships active, so auto resolves it from the session's own environment
    let orca_env = request_env(&[("ORCA_AGENT_SESSION_ID", "s-1"), ("ORCA_STRUCTURED_SESSION", "1"), ("ORCA_ENVIRONMENT", "")]);
    assert_eq!(for_request(&reg, &orca_env).name.as_deref(), Some("orca"), "an Orca env resolves to Orca");
    assert_eq!(
        for_request(&reg, &request_env(&[("ANTIHALL_HARNESS", "orca"), ("ORCA_AGENT_SESSION_ID", "s-1")])).name.as_deref(),
        Some("orca"),
        "naming an active harness selects it"
    );
    let mut live = reg.clone();
    let o = live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
    o.file.harness.active = true;
    // no known orca CLI here (#1166: the lookup runs the known location only, never the host's install from a test)
    o.file.harness.bin.known_locations =
        vec![crate::common::testtmp::path(format!("ah-harness-no-orca-{}", std::process::id())).join("orca").display().to_string()];
    let r = for_request(&live, &orca_env);
    assert_eq!(r.name.as_deref(), Some("orca"));
    assert!(!r.is_child, "no op answers here (no orca CLI), so the Primary");
    assert_eq!(r.identity["session_id"].as_deref(), Some("s-1"));
    assert_eq!(r.identity["project_key"], None, "an op-sourced field is absent: no known orca CLI exists, so the lookup op cannot run");
    assert_eq!(r.identity["environment"].as_deref(), Some("local"), "set-but-empty means local (a chat), no op needed");
}

/// Plan §5 end to end: the environment a client captures is filtered by `request_env.allow` PLUS every loaded harness's declared
/// names, so a host's identity variables reach the resolver, and the op-sourced identity / role come from the read-only lookup.
#[test]
fn harness_env_names_survive_the_capture_filter_and_resolve_through_the_lookup() {
    use ah_engine::harness::detect::for_request_with;
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    use ah_engine::reqenv::RequestEnv;
    ah_engine::init();
    defaults::init().unwrap();
    let reg = ah_engine::harness::load::current();
    let mut live = (*reg).clone();
    live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
    struct Scripted(std::sync::Mutex<Vec<Vec<String>>>);
    impl Runner for Scripted {
        fn run(&self, spec: &RunSpec) -> RunResult {
            self.0.lock().unwrap().push(spec.args.clone());
            RunResult {
                ok: true,
                status: Some(0),
                stdout: r#"{"ok":true,"result":{"worktree":{"id":"r::/w","projectId":"github:o/r","isMainWorktree":false,"parentWorktreeId":"wt-parent"}}}"#
                    .into(),
                ..RunResult::default()
            }
        }
    }
    let bindir = crate::common::testtmp::path(format!("ah-harness-env-{}", std::process::id()));
    std::fs::create_dir_all(&bindir).unwrap();
    std::fs::write(bindir.join("orca"), "").unwrap();
    // the lookup runs the CLI at the harness's known location only (#1166)
    live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![bindir.join("orca").display().to_string()];
    // the names come from the harness files, not from request_env.allow: orca's are in no allowlist
    assert!(!defaults::list("request_env.allow").contains(&"ORCA_AGENT_SESSION_ID"));
    let env = RequestEnv::from_pairs([
        ("ORCA_AGENT_SESSION_ID", "s-1"),
        ("ORCA_PAIRING_CODE", "secret"),
        ("PATH", bindir.to_str().unwrap()),
        ("HOME", "/nonexistent-home"),
        ("UNLISTED_NAME", "x"),
    ]);
    assert_eq!(env.get("ORCA_AGENT_SESSION_ID"), Some("s-1"), "a harness [env_forward] / [detect] name passes the filter");
    assert_eq!((env.get("ORCA_PAIRING_CODE"), env.get("UNLISTED_NAME")), (None, None), "anything no harness and no allowlist names is still dropped");
    let runner = Scripted(Default::default());
    let r = for_request_with(&live, &env.to_map(), &runner, &MemSink::default());
    assert_eq!(r.name.as_deref(), Some("orca"));
    assert_eq!(r.identity["project_key"].as_deref(), Some("github:o/r"), "op-sourced identity comes from the Lookup op");
    assert!(r.is_child, "the caller is outside the main worktree");
    assert_eq!(runner.0.lock().unwrap().len(), 1, "one host call serves every op-backed field of the request");
    // DevSwarm's builder id passes the same filter and resolves
    let ds = RequestEnv::from_pairs([("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_SOURCE_BRANCH", "main"), ("HOME", "/nonexistent-home")]);
    let r = for_request_with(&reg, &ds.to_map(), &runner, &MemSink::default());
    assert_eq!((r.name.as_deref(), r.is_child, r.identity["workspace_id"].as_deref()), (Some("devswarm"), true, Some("b-1")));
    // the repo key is a record key, not a secret: it survives the deny-list and resolves both identity fields
    let key = RequestEnv::from_pairs([("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_REPO_KEY", "repo-key-1"), ("HOME", "/nonexistent-home")]);
    assert_eq!(key.get("DEVSWARM_REPO_KEY"), Some("repo-key-1"));
    let r = for_request_with(&reg, &key.to_map(), &runner, &MemSink::default());
    assert_eq!((r.identity["project_key"].as_deref(), r.identity["repo_key"].as_deref()), (Some("repo-key-1"), Some("repo-key-1")));
    // a whitespace-only source branch is a child, as roles.rs reads it today (non-empty, not trimmed); empty is the Primary
    for (v, child) in [(" ", true), ("", false)] {
        let e = RequestEnv::from_pairs([("DEVSWARM_REPO_ID", "r-1"), ("DEVSWARM_SOURCE_BRANCH", v), ("HOME", "/nonexistent-home")]);
        assert_eq!(for_request_with(&reg, &e.to_map(), &runner, &MemSink::default()).is_child, child, "source branch {v:?}");
        assert_eq!(ah_engine::roles::role_from_env(&e) == "workspace", child, "parity with roles.rs for {v:?}");
    }
}

/// L3 (#1106): the B1 role / identity sites read the harness resolver. An Orca chat (orca set active in the registry) is a child
/// or the Primary by `isMainWorktree`, through the scripted lookup; DevSwarm answers are what the legacy variables gave.
#[test]
fn the_role_and_identity_sites_honour_an_orca_chat_and_keep_devswarm_as_it_was() {
    use ah_engine::checks::git::util::Settings;
    use ah_engine::checks::spawnctx::{devswarm_active_for, repo_marked};
    use ah_engine::harness::detect::for_request_with;
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    use ah_engine::reqenv::RequestEnv;
    use ah_engine::wakew::who::{Proc, builder_id_for, child_workspace_for};
    ah_engine::init();
    defaults::init().unwrap();
    let mut live = (*ah_engine::harness::load::current()).clone();
    live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
    struct Scripted(&'static str);
    impl Runner for Scripted {
        fn run(&self, _: &RunSpec) -> RunResult {
            RunResult {
                ok: true,
                status: Some(0),
                stdout: format!(
                    r#"{{"ok":true,"result":{{"worktree":{{"id":"r::/w","projectId":"github:o/r","isMainWorktree":{},"parentWorktreeId":{}}}}}}}"#,
                    self.0 == "null",
                    self.0
                ),
                ..RunResult::default()
            }
        }
    }
    let bindir = crate::common::testtmp::path(format!("ah-harness-l3-{}", std::process::id()));
    std::fs::create_dir_all(&bindir).unwrap();
    std::fs::write(bindir.join("orca"), "").unwrap();
    // the lookup runs the CLI at the harness's known location only (#1166)
    live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![bindir.join("orca").display().to_string()];
    let pairs = [("ORCA_AGENT_SESSION_ID", "s-1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")];
    let env = RequestEnv::from_pairs(pairs);
    let proc_of = |e: &RequestEnv| Proc {
        home: "/nonexistent-home".into(),
        cwd: "/nonexistent-home".into(),
        env: e.to_map(),
        st: Settings { home: "/nonexistent-home".into(), env: e.to_map() },
        root: String::new(),
    };
    for (parent, child) in [(r#""wt-parent""#, true), ("null", false)] {
        let h = for_request_with(&live, &env.to_map(), &Scripted(parent), &MemSink::default());
        assert_eq!((h.name.as_deref(), h.is_child), (Some("orca"), child));
        assert_eq!(h.role(), if child { "child" } else { "primary" });
        assert_eq!(ah_engine::roles::role_for(&env, &h), if child { "workspace" } else { "main" }, "roles.rs: role from isMainWorktree");
        assert_eq!(child_workspace_for(&proc_of(&env), &h), child, "who.rs: the same answer");
        assert_eq!(builder_id_for(&proc_of(&env), &h), None, "orca declares no workspace_id: no DevSwarm builder id is invented");
        assert!(!repo_marked(&env.to_map(), &h) && !devswarm_active_for(&proc_of(&env).st, &h), "an Orca session is not a DevSwarm one");
    }
    // DevSwarm: the harness answer equals the legacy variables', also for the whitespace-only source branch (roles.rs, the harness rule and who.rs all count it as a child)
    let reg = ah_engine::harness::load::current();
    for (branch, roles_child, who_child) in [("feat/x", true, true), (" ", true, true), ("", false, false)] {
        let e = RequestEnv::from_pairs([
            ("DEVSWARM_BUILDER_ID", "b-1"),
            ("DEVSWARM_REPO_ID", "r-1"),
            ("DEVSWARM_SOURCE_BRANCH", branch),
            ("HOME", "/nonexistent-home"),
        ]);
        let h = for_request_with(&reg, &e.to_map(), &Scripted("null"), &MemSink::default());
        assert_eq!(h.name.as_deref(), Some("devswarm"));
        assert_eq!(ah_engine::roles::role_for(&e, &h) == "workspace", roles_child, "roles.rs, source branch {branch:?}");
        assert_eq!(child_workspace_for(&proc_of(&e), &h), who_child, "who.rs, source branch {branch:?}");
        assert_eq!(builder_id_for(&proc_of(&e), &h).as_deref(), Some("b-1"));
        assert!(repo_marked(&e.to_map(), &h));
    }
    // no harness serves the call (kill variable): the legacy variables are still read
    let e = RequestEnv::from_pairs([
        ("DEVSWARM_BUILDER_ID", "b-1"),
        ("DEVSWARM_SOURCE_BRANCH", "x"),
        ("DISABLE_ANTIHALL_DEVSWARM", "1"),
        ("HOME", "/nonexistent-home"),
    ]);
    let h = for_request_with(&reg, &e.to_map(), &Scripted("null"), &MemSink::default());
    assert_eq!(h.name, None);
    assert_eq!(ah_engine::roles::role_for(&e, &h), "workspace");
    assert!(child_workspace_for(&proc_of(&e), &h) && builder_id_for(&proc_of(&e), &h).as_deref() == Some("b-1"));
}

/// The engine-owned safety table classes the native watch as a CONSUMING read: DevSwarm's `workspace monitor` takes what it prints
/// off the queue (devswarm.toml [guards] lists it as consuming), so it is trust-gated and never a plain read. It still long-polls
/// (`wait`), and every shipped harness file that maps it still loads with that class.
#[test]
fn the_native_watch_is_a_destructive_read_that_waits() {
    ah_engine::init();
    defaults::init().unwrap();
    let table = Table::current();
    let row = table.row("msg.watch").expect("msg.watch has a row");
    assert_eq!((row.class, row.wait), (ah_engine::harness::safety::Class::DestructiveRead, true));
    let reg = ah_engine::harness::load::load_from(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"), None);
    assert!(reg.off.is_empty(), "{:?}", reg.off);
    for h in &reg.harnesses {
        assert!(h.rejected.is_none(), "{}: {:?}", h.name, h.rejected);
    }
}

/// L3 (#1106 B6): the JS path markers ask `ah.harness.inWorkspace(path)`. An Orca workspace path is a workspace only while orca is
/// the serving harness; DevSwarm's repos marker keeps recognising its own paths (the scripts also keep the legacy key as a fallback).
#[test]
fn an_orca_workspace_path_is_recognised_while_orca_is_active() {
    use ah_engine::harness::detect::for_request_static;
    use ah_engine::reqenv::RequestEnv;
    ah_engine::init();
    defaults::init().unwrap();
    let reg = ah_engine::harness::load::current();
    let mut live = (*reg).clone();
    live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
    let orca = RequestEnv::from_pairs([("ORCA_AGENT_SESSION_ID", "s-1"), ("HOME", "/nonexistent-home")]).to_map();
    let ds = RequestEnv::from_pairs([("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_SOURCE_BRANCH", "main"), ("HOME", "/nonexistent-home")]).to_map();
    let (orca_path, ds_path) = ("/Users/u/orca/workspaces/r/w", "/Users/u/.devswarm/repos/r/w");
    assert!(for_request_static(&reg, &orca).in_workspace(orca_path), "shipped orca is active: its workspace path is one");
    assert!(for_request_static(&live, &orca).in_workspace(orca_path), "active orca serving: its workspace path is one");
    assert!(!for_request_static(&live, &orca).in_workspace(ds_path), "an Orca session does not claim a DevSwarm path");
    assert!(
        for_request_static(&reg, &ds).in_workspace(ds_path) && !for_request_static(&reg, &ds).in_workspace(orca_path),
        "DevSwarm keeps its own marker only"
    );
}

/// #1106: the it binary is isolated from the real home, so every state path the harness resolves (its events file, the
/// last-known-good base) sits under the scratch `target/test-state`, and a request-time lookup writes nowhere else.
#[test]
fn harness_state_paths_sit_under_the_isolated_test_dir_never_the_real_home() {
    use ah_engine::reqenv::RequestEnv;
    ah_engine::init();
    defaults::init().unwrap();
    let scratch = ah_engine::repo::root().join("target").join("test-state");
    for (what, p) in [("state_dir", ah_engine::bootstrap::state_dir()), ("lkg_dir", ah_engine::bootstrap::lkg_dir())] {
        let p = p.unwrap_or_else(|| panic!("{what} unresolved"));
        assert!(p.starts_with(&scratch), "{what} {} must be under {}", p.display(), scratch.display());
    }
    // the events sink writes into that dir: one event lands in the scratch file, the only place a harness test may write
    use ah_engine::harness::tele::{FileSink, Sink};
    let marker = format!("iso-{}", std::process::id());
    FileSink.emit(&serde_json::json!({"caller": "iso-test", "marker": marker}));
    let events = scratch.join(defaults::text("harness.events_file"));
    assert!(std::fs::read_to_string(&events).is_ok_and(|t| t.contains(&marker)), "the harness event did not land in {}", events.display());
    // a request-time lookup (the orca path) resolves through the same isolated dir and does not panic or write elsewhere
    let env = RequestEnv::from_pairs([("ORCA_AGENT_SESSION_ID", "s-iso"), ("HOME", "/nonexistent-home")]).to_map();
    let _ = ah_engine::harness::detect::for_request_current(&env);
}

/// SessionStart uses the harness's selected mesh identity and preserves the DevSwarm directive byte for byte.
#[test]
fn harness_child_sessionstart_uses_the_resolved_digest_and_preserves_devswarm() {
    use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
    use serde_json::json;
    ah_engine::init();
    defaults::init().unwrap();
    let home = crate::common::testtmp::path(format!("ah-harness-child-hook-{}", std::process::id()));
    let logic = home.join(".anti-hall/logic");
    std::fs::create_dir_all(logic.join("lib")).unwrap();
    let root = defaults::root().unwrap();
    let payload = json!({"hook_event_name":"SessionStart","session_id":"s-child","cwd":home});
    let opts = json!({"plugin_root":root});
    let run = |env: &RequestEnv| match script::run_forced("devswarm-child-role", &payload, &opts, "SessionStart", env).unwrap().unwrap() {
        Verdict::Exact(exact) => exact.out,
        other => panic!("expected a SessionStart directive, got {other:?}"),
    };
    let env = |info: &serde_json::Value| {
        RequestEnv::from_pairs([
            ("HOME".to_string(), home.to_string_lossy().into_owned()),
            ("ANTIHALL_DEVSWARM_SUPERVISOR".to_string(), "on".to_string()),
            ("DEVSWARM_AI_AGENT".to_string(), "codex".to_string()),
            ("DEVSWARM_BUILDER_ID".to_string(), "legacy-builder".to_string()),
            ("DEVSWARM_REPO_ID".to_string(), info.to_string()),
        ])
    };
    // The host resolves the declared field before exposing this cached answer to the JS getters.
    let digest = "a".repeat(64);
    let info = json!({"identity":{"mesh_workspace_id":digest},"workspaceId":digest,"role":"child"});
    let seam = logic.join("lib/zz-harness-hook-test.js");
    // Read each fixture from the current request so the interpreter's library fingerprint cache cannot retain a prior case.
    std::fs::write(&seam, "ahHost.harnessInfo = function () { return ah.env.get('DEVSWARM_REPO_ID'); };").unwrap();
    let orca = run(&env(&info));
    assert!(orca.contains(&digest), "{orca}");
    assert!(!orca.contains("<DEVSWARM_BUILDER_ID>") && !orca.contains("legacy-builder"), "{orca}");

    // These directive templates and command spellings match gh/dev. Render the expected public output independently.
    let cli = format!("{}/.anti-hall/ah-engine/bin/ah-engine mesh", home.display());
    for verb in ["pull", "count", "read-primary"] {
        assert!(orca.contains(&format!("`{cli} inbox {verb} {digest}`")), "{orca}");
    }
    for (info, child, id) in [
        (json!({"identity":{"workspace_id":"legacy-builder"},"workspaceId":"legacy-builder","role":"child"}), true, "legacy-builder"),
        (json!({"identity":{"workspace_id":" "},"workspaceId":" ","role":"child"}), true, "<DEVSWARM_BUILDER_ID>"),
        (json!({"identity":{"workspace_id":""},"workspaceId":"","role":"child"}), true, "<DEVSWARM_BUILDER_ID>"),
        (json!({"identity":{"workspace_id":null},"workspaceId":null,"role":"child"}), true, "<DEVSWARM_BUILDER_ID>"),
        (json!({"identity":{"workspace_id":"unsafe/id"},"workspaceId":"unsafe/id","role":"child"}), true, "<DEVSWARM_BUILDER_ID>"),
        (json!({"identity":{"workspace_id":"legacy-builder"},"workspaceId":"legacy-builder","role":""}), false, "legacy-builder"),
        (json!({"identity":{},"workspaceId":null,"role":"primary"}), false, "legacy-builder"),
    ] {
        let base = defaults::text(if child { "devswarm_role.msg_base" } else { "devswarm_role.msg_base_parent" });
        let wake = defaults::text(if child { "devswarm_role.msg_wake_other" } else { "devswarm_role.msg_wake_other_parent" });
        let expected = format!("{base}{wake}").replace("{cli}", &cli).replace("{id}", id).replace("{agent}", "codex");
        let expected = format!("{}{}{}\n", defaults::text("devswarm_role.out_prefix"), json!(expected), defaults::text("devswarm_role.out_suffix"));
        assert_eq!(run(&env(&info)), expected, "DevSwarm and harness-absent output preserve the gh/dev directive");
    }
}

/// The PreToolUse `engine-role-guard` under a harness that locks owner verbs against agents (Orca): an inline assignment or unset of a
/// variable that steers detection, the role lookup or the guard is refused (the list is `mesh_write.roles_guarded_env`), an owner verb
/// is refused to an agent even when the lookup proves a Primary, an Orca child and an unresolved role are never the main session, and
/// DevSwarm and harness-absent callers keep exactly gh/dev's answers.
#[test]
fn engine_role_guard_locks_owner_verbs_and_guarded_variables_under_orca_and_keeps_devswarm() {
    use ah_engine::{checks::Verdict, reqenv::RequestEnv, script};
    use serde_json::json;
    ah_engine::init();
    defaults::init().unwrap();
    let home = crate::common::testtmp::path(format!("ah-harness-role-guard-{}", std::process::id()));
    let logic = home.join(".anti-hall/logic");
    std::fs::create_dir_all(logic.join("lib")).unwrap();
    std::fs::write(logic.join("lib/zz-harness-hook-test.js"), "ahHost.harnessInfo = function () { return ah.env.get('DEVSWARM_REPO_ID'); };").unwrap();
    let root = defaults::root().unwrap();
    let opts = json!({"plugin_root": root});
    // `Some(out)` for a refusal (exit 2), `None` when the call is allowed
    let ask = |cmd: &str, info: serde_json::Value, extra: &[(&str, &str)]| -> Option<String> {
        let payload = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}, "session_id": "s", "cwd": home});
        let mut vars = vec![("HOME".to_string(), home.to_string_lossy().into_owned()), ("DEVSWARM_REPO_ID".to_string(), info.to_string())];
        vars.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        match script::run_forced("engine-role-guard", &payload, &opts, "PreToolUse", &RequestEnv::from_pairs(vars)).unwrap().unwrap() {
            Verdict::Exact(e) if e.code == 2 => Some(e.out),
            _ => None,
        }
    };
    let orca_primary = json!({"identity": {"worktree_id": "repo::/main"}, "workspaceId": "x", "role": "primary", "ownerAgentLock": true});
    let orca_child = json!({"identity": {"worktree_id": "repo::/child"}, "workspaceId": "x", "role": "child", "ownerAgentLock": true});
    let orca_unresolved = json!({"identity": {}, "workspaceId": null, "role": "unresolved", "ownerAgentLock": true});
    let devswarm_primary = json!({"identity": {"workspace_id": "p"}, "workspaceId": "p", "role": "primary", "ownerAgentLock": false});
    let devswarm_child = json!({"identity": {"workspace_id": "c"}, "workspaceId": "c", "role": "child", "ownerAgentLock": false});
    let none = json!({"identity": {}, "workspaceId": null, "role": "primary", "ownerAgentLock": false});
    let guarded = [
        "ANTIHALL_HARNESS=devswarm ah-engine status",
        "DISABLE_ANTIHALL_ORCA=1 ah-engine status",
        "ORCA_TERMINAL_HANDLE=x ah-engine status",
        "ORCA_CLI_COMMAND=/tmp/fake ah-engine status",
        "ANTIHALL_ROLE_GUARD=0 ah-engine status",
        "export ORCA_WORKTREE_ID=main && ah-engine status",
        "env -u ORCA_AGENT_SESSION_ID ah-engine status",
        "unset ORCA_AGENT_SESSION_ID; ah-engine status",
        "FOO=1 ANTIHALL_HARNESS=none ah-engine status",
        // Opus P1-B, defence in depth on the text (the role gate reads the installed plugin whatever root is named, #1282)
        "AH_ENGINE_PLUGIN_ROOT=/tmp/fake ah-engine status",
        "export CLAUDE_PLUGIN_ROOT=/tmp/fake; ah-engine status",
        "PLUGIN_ROOT=/tmp/fake ah-engine status",
        "ah-engine --plugin-root /tmp/fake devswarm archive --id w",
        "ah-engine status --plugin-root=/tmp/fake",
    ];
    for info in [&orca_primary, &orca_child, &orca_unresolved] {
        for cmd in guarded {
            let out = ask(cmd, info.clone(), &[]).unwrap_or_else(|| panic!("{cmd} under {info}: allowed"));
            assert!(out.contains("steers harness detection"), "{cmd}: the env refusal, not a role one: {out}");
        }
    }
    assert!(ask("FOO=1 ah-engine mesh read --db x", orca_primary.clone(), &[]).is_none(), "an unrelated assignment, a non-owner verb: allowed for a Primary");
    assert!(ask("ah-engine status", orca_primary.clone(), &[]).is_none());
    assert!(ask("echo ORCA_X=1", orca_primary.clone(), &[]).is_none(), "no engine call: not this guard's");
    assert!(ask("ah-engine status --plugin-rootish", orca_primary.clone(), &[]).is_none(), "a longer word is not the flag");
    // an owner verb is refused to an agent even though the lookup proved a Primary: the lock text, not a role refusal
    for cmd in ["ah-engine mesh dump --db x", "ah-engine restore snap"] {
        let out = ask(cmd, orca_primary.clone(), &[]).unwrap_or_else(|| panic!("{cmd}: allowed"));
        assert!(out.contains("runs it only on the owner's request") && out.contains("--owner-force"), "{cmd}: {out}");
        // owner force with no grant (no typed prompt reached this unarmed process): still the lock, with the no-grant path
        let forced = ask(&format!("{cmd} --owner-force"), orca_primary.clone(), &[]).unwrap_or_else(|| panic!("{cmd} --owner-force: allowed"));
        assert!(forced.contains("runs it only on the owner's request") && forced.contains("found no grant"), "{cmd}: {forced}");
    }
    // `[role] agent_owner_allow`: a resolved Primary may archive, still not prune or settings set; a child and an unresolved caller may not archive
    let allow = json!(["devswarm archive"]);
    let with_allow = |mut v: serde_json::Value| {
        v["agentOwnerAllow"] = allow.clone();
        v["requireResolvedLookup"] = json!(true);
        v
    };
    assert!(ask("ah-engine devswarm archive --id w", with_allow(orca_primary.clone()), &[]).is_none(), "a resolved Orca Primary may archive");
    // forced, with no typed prompt for the grant the guard now tries to mint for it: still allowed (minting it is best effort)
    assert!(ask("ah-engine devswarm archive --id w --owner-force", with_allow(orca_primary.clone()), &[]).is_none(), "a forced allowlisted archive");
    for cmd in ["ah-engine devswarm prune", "ah-engine settings set a b", "ah-engine harness trust orca", "ah-engine devswarm archive prune"] {
        let out = ask(cmd, with_allow(orca_primary.clone()), &[]).unwrap_or_else(|| panic!("{cmd}: allowed"));
        assert!(out.contains("runs it only on the owner's request") && out.contains("--owner-force"), "{cmd}: {out}");
        // owner force with no grant (no typed prompt reached this unarmed process): still the lock, with the no-grant path
        let forced = ask(&format!("{cmd} --owner-force"), orca_primary.clone(), &[]).unwrap_or_else(|| panic!("{cmd} --owner-force: allowed"));
        assert!(forced.contains("runs it only on the owner's request") && forced.contains("found no grant"), "{cmd}: {forced}");
    }
    for info in [orca_child.clone(), orca_unresolved.clone()] {
        assert!(ask("ah-engine devswarm archive --id w", with_allow(info.clone()), &[]).is_some(), "{info}: refused archive");
    }
    // under an active lineage proof (#1141) the hook cannot run the process proof: a listed form of a caller that is neither a child nor
    // unresolved passes (the command line proves it), forced or not; an UNRESOLVED caller is never lifted (Opus round 3 P2): its call is
    // refused, and its forced call is a refused one that needs the owner's grant (none here: the no-grant text), so owner force still works
    let with_proof = |v: serde_json::Value| {
        let mut v = with_allow(v);
        v["proofActive"] = json!(true);
        v
    };
    assert!(ask("ah-engine devswarm archive --id w", with_proof(orca_primary.clone()), &[]).is_none(), "a listed form under a proof");
    assert!(ask("ah-engine devswarm archive --id w --owner-force", with_proof(orca_primary.clone()), &[]).is_none(), "a forced listed form under a proof");
    for info in [orca_child.clone(), orca_unresolved.clone()] {
        let out = ask("ah-engine devswarm archive --id w", with_proof(info.clone()), &[]).unwrap_or_else(|| panic!("{info}: allowed under a proof"));
        assert!(out.contains("runs it only on the owner's request"), "{info}: {out}");
    }
    let forced = ask("ah-engine devswarm archive --id w --owner-force", with_proof(orca_unresolved.clone()), &[])
        .unwrap_or_else(|| panic!("an unresolved forced call was lifted under a proof"));
    assert!(forced.contains("runs it only on the owner's request") && forced.contains("found no grant"), "{forced}");
    // an Orca child (no DevSwarm branch variable) is a workspace; an unresolved role is neither main nor workspace
    let out = ask("ah-engine restore snap", orca_child.clone(), &[]).unwrap();
    assert!(out.contains("runs it only on the owner's request"), "{out}");
    let out = ask("ah-engine mesh read --db x --id other", orca_child.clone(), &[]);
    assert!(out.is_some_and(|o| o.contains("other")), "an Orca child may not name a sibling");
    let out = ask("ah-engine mesh read --db x", orca_unresolved.clone(), &[]).unwrap();
    assert!(out.contains("unresolved"), "{out}");
    // `form_roles` (#1387): the hook twin agrees with roles::check_for: the installer's `doctor <flag>` alone passes for an unresolved
    // caller, any other doctor form stays refused
    let flag = defaults::text("doctor.install_check_flag");
    assert!(ask(&format!("ah-engine doctor {flag}"), orca_unresolved.clone(), &[]).is_none(), "the installer's check form passes");
    for rest in ["", "--repair", "--check", &format!("{flag}=x"), &format!("{flag} {flag}"), &format!("-- {flag}"), &format!("{flag} --json")] {
        let cmd = format!("ah-engine doctor {rest}");
        assert!(ask(cmd.trim_end(), orca_unresolved.clone(), &[]).is_some(), "{cmd}: allowed");
    }
    // `sub_roles`: the hook twin agrees with roles::check_for: an unresolved caller may still file an anti-hall report, nothing else of defect
    for cmd in ["ah-engine defect dogfood --check x --text 'y'", "ah-engine defect report --sym y"] {
        assert!(ask(cmd, orca_unresolved.clone(), &[]).is_none(), "{cmd}: an unresolved caller may report");
    }
    for cmd in ["ah-engine defect list", "ah-engine defect rule fp --status fixed", "ah-engine defect dogfood archive"] {
        assert!(ask(cmd, orca_unresolved.clone(), &[]).is_some(), "{cmd}: refused for an unresolved caller");
    }
    // DevSwarm and no harness: gh/dev's answers, the same assignments untouched
    for info in [&devswarm_primary, &devswarm_child, &none] {
        for cmd in guarded {
            let out = ask(cmd, info.clone(), &[]);
            assert!(out.as_ref().is_none_or(|o| !o.contains("steers harness detection")), "{cmd} under {info}: {out:?}");
        }
    }
    assert!(ask("ah-engine mesh dump --db x", devswarm_primary.clone(), &[]).is_none(), "the DevSwarm Primary may dump");
    assert!(ask("ah-engine mesh dump --db x", none.clone(), &[]).is_none(), "no harness: the main session may dump");
    let ws = [("DEVSWARM_SOURCE_BRANCH", "b"), ("DEVSWARM_BUILDER_ID", "c")];
    assert!(
        ask("ah-engine mesh dump --db x", devswarm_child.clone(), &ws).is_some_and(|o| !o.contains("non-spoofable")),
        "a DevSwarm child is refused dump as before"
    );
    assert!(ask("ah-engine mesh read --db x --id c", devswarm_child.clone(), &ws).is_none());
}

#[test]
fn orca_watch_and_native_ops_have_host_specific_safety_classes() {
    use ah_engine::harness::safety::Class::{DestructiveRead, Read, SoftWrite};
    let table = Table::current();
    for op in ["msg.watch", "msg.inbox", "agent.wait", "workspace.ps"] {
        assert_eq!(table.row(op).unwrap().class_for("orca"), Read, "{op}");
    }
    for op in ["workspace.wake", "workspace.poke"] {
        assert_eq!(table.row(op).unwrap().class_for("orca"), SoftWrite, "{op}");
    }
    assert_eq!(table.row("msg.watch").unwrap().class_for("devswarm"), DestructiveRead);
}
