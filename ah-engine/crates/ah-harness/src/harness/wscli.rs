//! `ah-engine workspace <list|info|archive|unarchive|ps> [--id <id>] [--json]`: the harness-neutral front of the adapter's
//! workspace ops. The verb names, the op each one runs, who the call counts as and every line of text are in `harness.toml`
//! (`workspace.*`); the op runs on the harness that serves this command line's own environment, through the same op runner
//! and safety admission as every other op, so no host name appears in the command.
use super::detect::{self, EnvMap, Resolution};
use super::op::{self, Request};
use super::runner::System;
use super::safety::{Caller, Table};
use super::tele::FileSink;
use super::{ErrorKind, load};
use crate::defaults;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The value after `name` in `rest`, if any.
fn flag(rest: &[String], name: &str) -> Option<String> {
    rest.iter().position(|a| a == name).and_then(|i| rest.get(i + 1)).cloned()
}

fn emit(json_out: bool, text: &str, value: &Value) {
    if json_out {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

fn fail(json_out: bool, why: &str, code: i32) -> i32 {
    if json_out {
        println!("{}", json!({"ok": false, "error": why}));
    } else {
        eprintln!("{why}");
    }
    code
}

fn row_line(row: &Value) -> String {
    let field = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    if row.get(defaults::text("workspace.row_key")).is_some() {
        defaults::render(
            "workspace.row_line",
            &[("id", &field("id")), ("lifecycle", &field("lifecycle")), ("branch", &field("branch")), ("title", &field("title"))],
        )
    } else {
        row.to_string()
    }
}

/// Run `workspace` with the words after it.
pub fn run(rest: &[String], json_out: bool) -> i32 {
    let usage = defaults::num("harness.usage_exit") as i32;
    let failed = defaults::num("harness.fail_exit") as i32;
    let verb = rest.first().map(String::as_str).unwrap_or_default();
    let Some(op_name) = Some(defaults::raw("workspace.verbs").str_field(verb)).filter(|o| !o.is_empty()) else {
        return fail(json_out, defaults::text("workspace.usage"), usage);
    };
    let owner = defaults::list("workspace.owner_verbs").contains(&verb);
    let id = flag(rest, defaults::text("workspace.id_flag"));
    if id.is_none() && defaults::list("workspace.id_verbs").contains(&verb) {
        return fail(json_out, &defaults::render("workspace.err_missing_id", &[("verb", &verb), ("flag", &defaults::text("workspace.id_flag"))]), usage);
    }
    let env: EnvMap = std::env::vars().collect();
    let reg = load::current_readonly();
    let none = || defaults::render("harness.notice_none", &[("env", &defaults::text("harness.active_env"))]);
    let h = match detect::resolve(&reg, &env) {
        Resolution::Use(n) => match reg.get(&n) {
            Some(h) => h.clone(),
            None => return fail(json_out, &none(), failed),
        },
        Resolution::Tie(_, notice) => return fail(json_out, &notice, failed),
        Resolution::None => return fail(json_out, &none(), failed),
    };
    let mut args: BTreeMap<String, String> = BTreeMap::new();
    if let Some(id) = id {
        args.insert("id".to_string(), id);
    }
    let caller = if owner { Caller::Owner } else { Caller::Agent };
    let cwd = std::env::current_dir().ok().map(|d| d.display().to_string());
    let req = Request { op: op_name, args, passthrough: Vec::new(), caller, env: &env, cwd, own_bin: false, known_bin_only: false };
    let out = op::run(&h, &Table::current(), &req, &System::configured(), &FileSink);
    let unavailable = out.kind == Some(ErrorKind::Unavailable) && out.status.is_none();
    if !out.ok {
        let why = if unavailable {
            defaults::render("workspace.err_unavailable", &[("verb", &verb), ("harness", &h.name), ("detail", &out.detail)])
        } else {
            out.detail.clone()
        };
        return fail(json_out, &why, failed);
    }
    let text = if out.rows.is_empty() {
        defaults::render("workspace.done", &[("verb", &verb), ("harness", &h.name)])
    } else {
        out.rows.iter().map(row_line).collect::<Vec<_>>().join("\n")
    };
    emit(json_out, &text, &json!({"ok": true, "harness": h.name, "op": op_name, "rows": out.rows, "warnings": out.warnings, "truncated": out.truncated}));
    0
}
