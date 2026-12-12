//! `ah-engine workspace <list|info|archive|unarchive|ps> [--id <id>] [--json]`: the harness-neutral front of the adapter's
//! workspace ops. The verb names, the op each one runs, who the call counts as and every line of text are in `harness.toml`
//! (`workspace.*`); the op runs on the harness that serves this command line's own environment, through the same op runner
//! and safety admission as every other op, so no host name appears in the command.
use super::detect::{self, EnvMap, Resolution};
use super::op::{self, Request};
use super::record::{self, Role, WorkspaceRecord};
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

/// The derive-script runner of a harness's record (`script, input -> answer`), given by the command's caller.
pub type Derive<'a> = &'a dyn Fn(&str, &Value) -> Option<Value>;

/// The settings key of the refusal text for why the Primary guard stops a write on `id`, or `None` when it may go ahead. A
/// target is allowed only on positive evidence that it is a child workspace: a Primary (the main checkout or the registered
/// seat), an unresolved record or no record at all refuses (fail closed), and so does the caller's own workspace.
fn verdict(rec: Option<&WorkspaceRecord>, own_workspace: bool, id: &str) -> Option<&'static str> {
    if own_workspace {
        return Some("workspace.refuse_self");
    }
    match rec.filter(|r| r.id == id).map(|r| r.role) {
        Some(Role::Child) => None,
        Some(Role::Primary) => Some("workspace.refuse_primary"),
        _ => Some("workspace.refuse_unresolved"),
    }
}

/// Why a write on workspace `id` is refused (the text), or `None` when the guard lets it through.
fn guard(h: &super::Harness, reg: &load::Registry, env: &EnvMap, id: &str, derive: Derive<'_>) -> Option<String> {
    let me = detect::for_request(reg, env);
    if me.role_unresolved {
        return Some(defaults::render("workspace.refuse_unresolved", &[("id", &id)]));
    }
    let info = defaults::raw("workspace.guard_op").as_str().unwrap_or_default().to_string();
    let args = BTreeMap::from([("id".to_string(), id.to_string())]);
    let req = Request { op: &info, args, passthrough: Vec::new(), caller: Caller::Agent, env, cwd: None, own_bin: false, known_bin_only: false };
    let out = op::run(h, &Table::current(), &req, &System::configured(), &FileSink);
    if !out.ok {
        return Some(defaults::render("workspace.refuse_lookup", &[("id", &id), ("detail", &out.detail)]));
    }
    let rec = {
        let rows = h.file.ops.get(&info).and_then(|o| o.parse.as_ref()).and_then(|p| p.rows.clone()).unwrap_or_default();
        serde_json::from_str::<Value>(&out.raw).ok().and_then(|doc| super::parse::first(&doc, &rows)).and_then(|row| record::build(&h.file, &row, derive))
    };
    verdict(rec.as_ref(), me.owns_workspace(&h.file, id), id).map(|key| defaults::render(key, &[("id", &id)]))
}

/// The host's own record of workspace `selector`, uniform fields; `Err` holds what the host said.
fn record_of(h: &super::Harness, env: &EnvMap, selector: &str) -> Result<Value, String> {
    let info = defaults::text("workspace.guard_op");
    let args = BTreeMap::from([("id".to_string(), selector.to_string())]);
    let req = Request { op: info, args, passthrough: Vec::new(), caller: Caller::Agent, env, cwd: None, own_bin: false, known_bin_only: false };
    let out = op::run(h, &Table::current(), &req, &System::configured(), &FileSink);
    match (out.ok && !out.truncated && !out.capped, out.rows.as_slice()) {
        (true, [row]) => Ok(row.clone()),
        _ => Err(out.detail),
    }
}

/// The id behind a host selector (`workspace.selector_prefixes`, such as `path:<folder>`), as the host names it. A plain id is kept.
fn resolve_id(h: &super::Harness, env: &EnvMap, given: String) -> Result<String, String> {
    if !defaults::list("workspace.selector_prefixes").iter().any(|p| given.starts_with(p)) {
        return Ok(given);
    }
    let found = record_of(h, env, &given);
    let id = found.as_ref().ok().and_then(|row| row.get("id")).and_then(Value::as_str).filter(|i| !i.is_empty()).map(str::to_owned);
    id.ok_or_else(|| defaults::render("workspace.refuse_lookup", &[("id", &given), ("detail", &found.err().unwrap_or_default())]))
}

/// What is still at work in a checkout folder, as the engine itself sees it (an agent or a background task the host does not show).
pub type AtWork<'a> = &'a dyn Fn(&str) -> Result<Option<String>, &'static str>;

fn background(id: &str, record: Result<Value, String>, at_work: AtWork<'_>) -> Result<(), String> {
    let row = record.map_err(|detail| defaults::render("workspace.refuse_lookup", &[("id", &id), ("detail", &detail)]))?;
    let path = row
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| std::path::Path::new(p).is_absolute() && row["id"] == id)
        .ok_or_else(|| super::retire::unread(id, "harness.retire_what_path"))?;
    match at_work(path) {
        Ok(None) => Ok(()),
        Ok(Some(who)) => Err(defaults::render("workspace.background", &[("id", &id), ("who", &who)])),
        Err(what) => Err(super::retire::unread(id, what)),
    }
}

/// Run `workspace` with the words after it.
pub fn run(rest: &[String], json_out: bool, derive: Derive<'_>, at_work: AtWork<'_>) -> i32 {
    let usage = defaults::num("harness.usage_exit") as i32;
    let failed = defaults::num("harness.fail_exit") as i32;
    let verb = rest.first().map(String::as_str).unwrap_or_default();
    let Some(op_name) = Some(defaults::raw("workspace.verbs").str_field(verb)).filter(|o| !o.is_empty()) else {
        return fail(json_out, defaults::text("workspace.usage"), usage);
    };
    let owner = defaults::list("workspace.owner_verbs").contains(&verb);
    let id = flag(rest, defaults::text("workspace.id_flag"));
    if id.as_deref().is_none_or(|id| id.trim().is_empty()) && (owner || defaults::list("workspace.id_verbs").contains(&verb)) {
        return fail(json_out, &defaults::render("workspace.err_missing_id", &[("verb", &verb), ("flag", &defaults::text("workspace.id_flag"))]), usage);
    }
    let env: EnvMap = ah_core::envsnap::process_vars().collect();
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
    let op_file = h.file.ops.get(op_name);
    if let (Some(route), Some(id)) = (op_file.and_then(|op| op.route.as_ref()), id.as_deref()) {
        let cmd = route.replace("{id}", id);
        return fail(json_out, &defaults::render("workspace.err_route", &[("verb", &verb), ("harness", &h.name), ("cmd", &cmd)]), failed);
    }
    let id = match id.map(|id| if op_file.is_some_and(|op| !op.unavailable) { resolve_id(&h, &env, id) } else { Ok(id) }).transpose() {
        Ok(id) => id,
        Err(why) => return fail(json_out, &why, failed),
    };
    // the Primary guard: an owner write on a named workspace is checked before its op is rendered
    if let Some(why) =
        id.as_deref().filter(|_| owner && h.file.ops.get(op_name).is_some_and(|op| !op.unavailable)).and_then(|id| guard(&h, &reg, &env, id, derive))
    {
        return fail(json_out, &why, failed);
    }
    // the host shows an agent whose turn ended as done; what it left running is only in the engine's own state
    if let (true, Some(id)) = (op_file.is_some_and(|op| op.retire.is_some()), id.as_deref())
        && let Err(why) = background(id, record_of(&h, &env, id), at_work)
    {
        return fail(json_out, &why, failed);
    }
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
    // what a close saved, and where, is part of its answer
    let notes = out.warnings.iter().filter(|_| op_file.is_some_and(|op| op.retire.is_some())).cloned();
    let text = std::iter::once(text).chain(notes).collect::<Vec<_>>().join("\n");
    emit(json_out, &text, &json!({"ok": true, "harness": h.name, "op": op_name, "rows": out.rows, "warnings": out.warnings, "truncated": out.truncated}));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::record::Lifecycle;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn unknown_background_activity_refuses_the_close() {
        crate::defaults::init().unwrap();
        let row = json!({"id":"w", "path":"/work"});
        assert!(background("w", Err("unavailable".into()), &|_| Ok(None)).is_err());
        assert!(background("w", Ok(json!({"id":"w"})), &|_| Ok(None)).is_err());
        assert!(background("w", Ok(row.clone()), &|_| Err("harness.retire_what_tracker")).is_err());
        assert!(background("w", Ok(row), &|_| Ok(None)).is_ok());
    }

    fn rec(role: Role) -> WorkspaceRecord {
        WorkspaceRecord {
            id: "w".into(),
            path: None,
            branch: None,
            title: None,
            lifecycle: Lifecycle::Active,
            role,
            is_primary: role == Role::Primary,
            parent: None,
            paused: false,
            pr: None,
        }
    }

    #[test]
    fn guard_refuses_main_self_and_unresolved_but_allows_a_child() {
        assert_eq!(verdict(Some(&rec(Role::Primary)), false, "w"), Some("workspace.refuse_primary"));
        assert_eq!(verdict(Some(&rec(Role::Child)), false, "w"), None);
        assert_eq!(verdict(Some(&rec(Role::Child)), true, "w"), Some("workspace.refuse_self"));
        assert_eq!(verdict(Some(&rec(Role::Unresolved)), false, "w"), Some("workspace.refuse_unresolved"));
        assert_eq!(verdict(Some(&rec(Role::Child)), false, "other"), Some("workspace.refuse_unresolved"));
        assert_eq!(verdict(None, false, "w"), Some("workspace.refuse_unresolved"));
    }
}
