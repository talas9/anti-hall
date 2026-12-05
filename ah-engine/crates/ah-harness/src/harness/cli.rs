//! `ah-engine harness <status|ops|trust <name>> [--json]`: the harness files and their state, the engine-owned safety table,
//! and the owner's trust record for an edited or user-added harness file. The command line is its own caller, so its own
//! environment is the request environment here.
use super::detect::{self, EnvMap};
use super::load::{self, Registry};
use super::safety::{self, Table};
use crate::{bootstrap, defaults};
use serde_json::{Value, json};
use std::sync::Arc;

fn print(json_out: bool, text: &str, value: &Value) {
    if json_out {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

fn status(reg: &Registry, env: &EnvMap, json_out: bool) -> i32 {
    let mut lines: Vec<String> = Vec::new();
    let mut rows: Vec<Value> = Vec::new();
    for h in &reg.harnesses {
        let (trusted, detected) = (safety::trusted(h), detect::detected(&h.file, env));
        let bin = detect::resolve_bin(&h.file, env).map(|p| p.display().to_string()).unwrap_or_default();
        let state = defaults::text("harness.state_loaded");
        lines.push(defaults::render(
            "harness.status_line",
            &[
                ("name", &h.name),
                ("state", &state),
                ("layer", &h.layer.code()),
                ("active", &h.file.harness.active),
                ("trusted", &trusted),
                ("detected", &detected),
                ("bin", &bin),
            ],
        ));
        rows.push(json!({"name": h.name, "state": state, "layer": h.layer.code(), "active": h.file.harness.active, "trusted": trusted, "detected": detected, "bin": bin, "sha256": h.sha256}));
    }
    for (name, why) in &reg.off {
        let state = defaults::text("harness.state_off");
        lines.push(defaults::render("harness.status_off_line", &[("name", name), ("state", &state), ("why", why)]));
        rows.push(json!({"name": name, "state": state, "why": why}));
    }
    if lines.is_empty() {
        lines.push(defaults::text("harness.status_none").to_string());
    }
    lines.extend(reg.notices.iter().cloned());
    print(json_out, &lines.join("\n"), &json!({"harnesses": rows, "notices": reg.notices}));
    0
}

fn ops(table: &Table, json_out: bool) -> i32 {
    let lines: Vec<String> = table
        .ops
        .iter()
        .map(|(op, r)| {
            let class = json!(r.class).as_str().unwrap_or_default().to_string();
            defaults::render(
                "harness.ops_line",
                &[("op", op), ("class", &class), ("auto", &r.auto.join(",")), ("passthrough", &r.passthrough), ("target", &r.target)],
            )
        })
        .collect();
    print(json_out, &lines.join("\n"), &json!({"ops": table.ops, "deny_argv": table.deny}));
    0
}

fn trust(reg: &Registry, name: &str, json_out: bool) -> i32 {
    let Some(h) = reg.get(name) else {
        eprintln!("{}", defaults::render("harness.trust_unknown", &[("name", &name)]));
        return defaults::num("harness.usage_exit") as i32;
    };
    if let Some(why) = safety::trust_refusal(h, load::edited_bytes(name).as_deref()) {
        eprintln!("{why}");
        return defaults::num("harness.fail_exit") as i32;
    }
    match safety::trust(h) {
        Ok(_) => {
            print(json_out, &defaults::render("harness.trust_ok", &[("name", &name), ("hash", &h.sha256)]), &json!({"name": name, "sha256": h.sha256}));
            0
        }
        Err(e) => {
            eprintln!("{}", defaults::render("harness.trust_failed", &[("err", &e)]));
            defaults::num("harness.fail_exit") as i32
        }
    }
}

/// Run `harness` with the words after it.
pub fn run(rest: &[String], json_out: bool) -> i32 {
    let env: EnvMap = ah_core::envsnap::process_vars().collect();
    let sub = rest.first().map(String::as_str).unwrap_or_default();
    // `status` and `ops` are read-only: they load the harness files without refreshing the last-known-good copies
    let reg = match (defaults::root(), sub == defaults::text("harness.sub_trust")) {
        (Some(root), false) => Arc::new(load::load_readonly(&root, bootstrap::lkg_dir().as_deref())),
        _ => load::current(),
    };
    if sub == defaults::text("harness.sub_status") {
        status(&reg, &env, json_out)
    } else if sub == defaults::text("harness.sub_ops") {
        ops(&Table::current(), json_out)
    } else if let (true, Some(name)) = (sub == defaults::text("harness.sub_trust"), rest.get(1)) {
        trust(&reg, name, json_out)
    } else {
        eprintln!("{}", defaults::text("harness.usage"));
        defaults::num("harness.usage_exit") as i32
    }
}
