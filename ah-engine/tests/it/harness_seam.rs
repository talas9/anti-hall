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
    // the native wake and the mesh pull read their argv from the harness file since L2 (their old engine keys are gone): the
    // goldens are the argv hivecontrol 2.5.7 answers (docs/DEVSWARM-2.5.7-COMPAT-EVIDENCE.md)
    assert_eq!(r("workspace.info", &[("id", id)], &[]), ["workspace", "info", id]);
    assert_eq!(r("workspace.wake", &[("branch", "feat-x"), ("prompt", "you have mail")], &[]), ["workspace", "reactivate-child", "feat-x", "you have mail"]);
    assert_eq!(r("msg.peek", &[], &[]), ["workspace", "read-messages"]);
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
