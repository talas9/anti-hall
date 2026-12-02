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
    list(key).into_iter().map(|mut t| {
        for (k, v) in vars {
            t = t.replace(&format!("{{{k}}}"), v);
        }
        t
    }).collect()
}

fn native_wake(k: &str) -> Vec<String> {
    defaults::raw("agent_tracker.native_wake").get(k).unwrap().strings().into_iter().map(str::to_string).collect()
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
    assert_eq!(r("workspace.set_title", &[("branch", "feat-x"), ("title", "A title")], &[]), ds_fill("devswarm_act.argv_title", &[("branch", "feat-x"), ("title", "A title")]));
    assert_eq!(r("workspace.merge_check", &[], &[]), list("devswarm_act.argv_check_merge"));
    assert_eq!(r("workspace.merge", &[], &["--squash"]), cat(list("devswarm_act.argv_merge"), &["--squash"]));
    assert_eq!(r("workspace.list", &[], &[]), list("devswarm_cli.rr_list_args"));
    assert_eq!(r("workspace.list", &[], &[]), list("devswarm_recon.list_all_args"));
    assert_eq!(r("workspace.list", &[("scope", "children")], &[]), list("mesh_write.roster_children_args"));
    assert_eq!(r("workspace.info", &[], &[]), list("devswarm_recon.probe_args"));
    assert_eq!(r("workspace.info", &[("id", id)], &[]), cat(native_wake("info_args"), &[id]));
    assert_eq!(r("workspace.wake", &[("branch", "feat-x"), ("prompt", "you have mail")], &[]), cat(native_wake("reactivate_args"), &["feat-x", "you have mail"]));
    assert_eq!(r("msg.count", &[], &[]), list("devswarm_gates.cg_probe_args"));
    let (fi, ft) = (defaults::text("devswarm_ingest.flag_interval"), defaults::text("devswarm_ingest.flag_timeout"));
    assert_eq!(r("msg.watch", &[("interval", "5"), ("timeout", "30")], &[]), cat(list("devswarm_ingest.monitor_args"), &[fi, "5", ft, "30"]));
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
    let h = harness_for(&Default::default()).expect("auto with no marker falls back to the devswarm harness");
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
    assert!(HostCall::bound(&h, op_for("delete").unwrap(), &ds_fill("devswarm_act.argv_delete", &[("id", "ws-1")]), Caller::Automatic("auto-archive".into()), None).is_err());
    let create = op_for("create").unwrap();
    assert!(HostCall::bound(&h, create, &cat(list("devswarm_act.argv_create"), &["b", "--from-local"]), Caller::Owner, None).is_err(), "stripped: renders differently");
    assert!(HostCall::bound(&h, create, &cat(list("devswarm_act.argv_create"), &["b", "--force"]), Caller::Owner, None).is_err(), "denied");
    // `none` switches the host off; a named harness that is not there is no harness
    let env = |v: &str| [(defaults::text("harness.active_env").to_string(), v.to_string())].into_iter().collect();
    assert!(harness_for(&env(defaults::text("harness.word_none"))).is_err());
    assert!(harness_for(&env("no-such-harness")).is_err());
}
