//! Host primitives for the Primary seat of the SessionStart `devswarm-child-role` check: who holds the seat of a Primary checkout
//! (`seatVerdict` of `companion/lib/primary-seat.js`) and the adoption, or first registration, of it (`adoptPrimarySeat` of
//! `scripts/devswarm-lib/register.js`). Like the rest of `ahHost` these hold no text and no decision about what to say: the script
//! words the notices. Every answer that cannot be given exactly is `{"unsure":true}` with its cause under `why`.
//!
//! | raw function | what it does |
//! |---|---|
//! | `meshSeat(cwd, session, now)` | the seat verdict `{state, id, worktree, holder, handover, stale, reason?, descriptorPath?, evidence?}` (read-only) |
//! | `meshAdoptSeat(cwd, session, now, realDevswarm)` | `{verdict, adopted}`: the seat taken over from a closed holder (or registered for the first time under real DevSwarm) through `register-primary` |
//! | `fileExec(rel)` | marks a file under the script write root executable (a stable launcher) |
//! | `harnessInfo()` | the harness serving this request `{name, tie, isChild, role, identity, guards}`: one resolve per script call, its read-only lookup ops (trust-gated) run at most once (#1106) |
//! | `harnessGuards()` | the `[guards]` verb lists of the serving harness: no op lookup |
//! | `harnessName()` | the serving harness's name (JSON text, `null` when none): static detection only, no process |
//! | `harnessRun(op, argsJson, timeoutMs, bin)` | one READ op of the serving harness through the seam as a lookup caller (the safety table refuses anything else), bounded by the script's timeout, the op's and a config ceiling: `{served, ok, rows, error, absent, ran, raw, status, truncated, killed, harness}`; shares `ah.exec`'s per-call budget |
//! | `harnessInWorkspace(path)` | whether `path` lies inside a child workspace of the serving harness: no op lookup |
use super::host::with_settings;
use crate::checks::guardkit::ojson::OVal;
use crate::defaults;
use crate::meshw::args::{Args, FlagVal};
use crate::meshw::common::Inv;
use crate::meshw::ident::{self, R};
use crate::meshw::{idlock, lifeverbs};
use rquickjs::{Ctx, Function, Object};
use serde_json::{Value, json};
use std::path::Path;

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

fn unsure(why: &str) -> String {
    json!({"unsure": true, "why": why}).to_string()
}

fn inv_of(st: &crate::checks::git::util::Settings, cwd: &str, session: &str, now: f64) -> Inv {
    let home = std::path::PathBuf::from(&st.home);
    let mut env = st.env.clone();
    env.insert(defaults::text("mesh_write.env_session_id").to_string(), session.to_string());
    Inv { home: home.clone(), env, cwd: cwd.to_string(), now: now as i64, stdin: None, write_home: home, store_override: None }
}

pub(crate) use crate::seatverdict::{js_text_opt as js_text, seat_verdict};

/// `adoptPrimarySeat`: the seat taken over from a closed holder, or registered for the first time under real DevSwarm.
fn adopt_seat(inv: &Inv, session: &str, now: f64, real: bool) -> R<Value> {
    let eligible = |v: &Value| field(v, "state") == "adopt" || (field(v, "state") == "none" && real);
    let v0 = seat_verdict(inv, session, now)?;
    if !eligible(&v0) {
        return Ok(json!({"verdict": v0, "adopted": false}));
    }
    // this call is about to write the registry: stores and rosters it read so far are no longer what a later read finds
    super::host_mesh::drop_store_cache();
    // the check is repeated just before the write: a session that adopted in between is the holder now (register-primary then refuses
    // a live holder under its own lock)
    let v = seat_verdict(inv, session, now)?;
    if !eligible(&v) {
        return Ok(json!({"verdict": v, "adopted": false}));
    }
    let id = field(&v, "id").to_string();
    let wt = field(&v, "worktree").to_string();
    let desc_file =
        idlock::devswarm_root(&inv.home).join(defaults::text("mesh_write.dir_workspaces")).join(format!("{id}{}", defaults::text("mesh_write.json_suffix")));
    let cursor = ident::read_bounded(&desc_file)?
        .and_then(|b| OVal::parse(&String::from_utf8_lossy(&b)))
        .and_then(|d| js_text(d.get(defaults::text("mesh_write.field_cursor_path"))));
    let mut a = Args { positionals: vec![defaults::text("devswarm_cli.verb_register_primary").to_string()], ..Args::default() };
    let mut put = |k: &str, val: String| {
        a.flags.insert(defaults::text(k).to_string(), vec![FlagVal::S(val)]);
    };
    put("devswarm_cli.flag_worktree", wt.clone());
    put("devswarm_cli.flag_session", session.to_string());
    if let Some(c) = cursor {
        put("devswarm_cli.flag_reg_cursor", c);
    }
    let reg_inv = Inv { cwd: wt, ..inv.clone() };
    match lifeverbs::register_primary(&reg_inv, &a) {
        Ok(ans) => {
            let ok = serde_json::from_str::<Value>(ans.stdout.trim()).ok().and_then(|r| r.get("ok").and_then(Value::as_bool)).unwrap_or(false);
            if ok { Ok(json!({"verdict": v, "adopted": true})) } else { Ok(json!({"verdict": seat_verdict(inv, session, now)?, "adopted": false})) }
        }
        // what the registration could not decide is not a write: the seat is not adopted this session (the script counts it)
        Err(d) => Ok(json!({"verdict": v, "adopted": false, "why": d.0})),
    }
}

fn exec_bit(rel: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() < 2 || parts.first() != Some(&defaults::text("script.write_root")) || parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
        return false;
    }
    with_settings(|st| {
        let p = Path::new(&st.home).join(rel);
        std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) && std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).is_ok()
    })
    .unwrap_or(false)
}

thread_local! {
    /// The `harnessInfo` answer of this script call: identity() and role() share one resolve (one lookup op run), not one each.
    static INFO: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// A new script call starts: the request's harness is resolved afresh.
pub fn reset_call() {
    INFO.with(|i| *i.borrow_mut() = None);
}

fn info_json(r: &crate::harness::detect::RequestHarness) -> String {
    json!({"name": r.name, "tie": r.tie, "isChild": r.is_child, "role": r.role(), "identity": r.identity, "guards": r.guards}).to_string()
}

/// The call's cached answer, computed by `resolve` on the first ask only.
fn cached_info(resolve: impl FnOnce() -> String) -> String {
    if let Some(held) = INFO.with(|i| i.borrow().clone()) {
        return held;
    }
    let fresh = resolve();
    INFO.with(|i| *i.borrow_mut() = Some(fresh.clone()));
    fresh
}

/// `harnessInfo`: the request's harness, resolved once per script call (its trust-gated read-only lookup ops run at most once).
fn harness_info() -> rquickjs::Result<String> {
    with_settings(|st| cached_info(|| info_json(&crate::harness::detect::for_request_current(&st.env))))
}

/// `harnessGuards`: the serving harness's `[guards]`, with no op lookup.
fn harness_guards() -> rquickjs::Result<String> {
    with_settings(|st| json!(crate::harness::detect::for_request_static_current(&st.env).guards).to_string())
}

/// The name of the harness serving a call with `env` in `reg`, from static detection only: no op lookup, no process (the full
/// `harnessInfo` resolve may run a trust-gated lookup op, which a script asking only for the name must not start).
fn serving_name(reg: &crate::harness::Registry, env: &std::collections::HashMap<String, String>) -> String {
    json!(crate::harness::detect::for_request_static(reg, env).name).to_string()
}

/// `harnessName`: the serving harness's name (JSON text; `null` when none serves), through [`serving_name`].
fn harness_name() -> rquickjs::Result<String> {
    with_settings(|st| serving_name(&crate::harness::load::current_readonly(), &st.env))
}

/// `harnessRun`: run one read op of the serving harness for a script (see `harness::scriptop::run`). Spends one of the call's
/// `script.exec_max_calls` host runs; past it, or with a negative / non-finite `timeout_ms`, the op's own bound applies. `bin` (empty:
/// none) names the declared CLI the script has already chosen.
fn harness_run(op: String, args: String, timeout_ms: f64, bin: String) -> rquickjs::Result<String> {
    if !super::host::take_exec_budget() {
        return Ok(json!({"served": true, "ok": false, "rows": [], "error": defaults::text("harness.err_script_budget"), "absent": false, "ran": false, "raw": "", "status": null, "truncated": false, "killed": false, "harness": null}).to_string());
    }
    let started = std::time::Instant::now();
    let asked = (timeout_ms.is_finite() && timeout_ms > 0.0).then_some(timeout_ms as u64);
    let out = with_settings(|st| {
        let runner = crate::harness::scriptop::ScriptRunner { env: &st.env };
        let call = crate::harness::scriptop::Call { op: &op, args: &args, timeout_ms: asked, bin: Some(bin.as_str()).filter(|b| !b.is_empty()) };
        crate::harness::scriptop::run(&crate::harness::load::current_readonly(), &st.env, &call, &runner, &crate::harness::tele::FileSink).to_string()
    });
    super::host::credit_blocking(started); // the host CLI's wait is not script time
    out
}

/// Install the functions on `h`.
pub fn install<'js>(c: &Ctx<'js>, h: &Object<'js>) -> rquickjs::Result<()> {
    h.set(
        "meshSeat",
        Function::new(c.clone(), |cwd: String, session: String, now: f64| -> rquickjs::Result<String> {
            with_settings(|st| match seat_verdict(&inv_of(st, &cwd, &session, now), &session, now) {
                Ok(v) => v.to_string(),
                Err(d) => unsure(&d.0),
            })
        })?,
    )?;
    h.set(
        "meshAdoptSeat",
        Function::new(c.clone(), |cwd: String, session: String, now: f64, real: bool| -> rquickjs::Result<String> {
            with_settings(|st| match adopt_seat(&inv_of(st, &cwd, &session, now), &session, now, real) {
                Ok(v) => v.to_string(),
                Err(d) => unsure(&d.0),
            })
        })?,
    )?;
    h.set("harnessInfo", Function::new(c.clone(), harness_info)?)?;
    h.set("harnessGuards", Function::new(c.clone(), harness_guards)?)?;
    h.set("harnessName", Function::new(c.clone(), harness_name)?)?;
    h.set("harnessRun", Function::new(c.clone(), harness_run)?)?;
    h.set(
        "harnessInWorkspace",
        Function::new(c.clone(), |path: String| -> rquickjs::Result<bool> { with_settings(|st| crate::harness::detect::for_request_static_current(&st.env).in_workspace(&path)) })?,
    )?;
    h.set("fileExec", Function::new(c.clone(), |rel: String| -> rquickjs::Result<bool> { Ok(exec_bit(&rel)) })?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The seat holder is `desc.sessionId && !String(...).startsWith(...) ? String(...) : ''`: truthy `true`, arrays and objects have text.
    #[test]
    fn a_session_field_of_any_truthy_shape_has_the_text_javascript_gives_it() {
        assert_eq!(js_text(Some(&OVal::Bool(true))).as_deref(), Some("true"));
        assert_eq!(js_text(Some(&OVal::Arr(vec![OVal::Num(1.0), OVal::Num(2.0)]))).as_deref(), Some("1,2"));
        assert_eq!(js_text(Some(&OVal::Obj(Vec::new()))).as_deref(), Some(defaults::text("devswarm_parent.js_object_text")));
        assert_eq!((js_text(Some(&OVal::Bool(false))), js_text(Some(&OVal::Num(0.0))), js_text(Some(&OVal::Null)), js_text(None)), (None, None, None, None));
    }

    /// One resolve per script call: identity() and role() share it (the lookup op runs once), guards() and inWorkspace() never run an op.
    #[test]
    fn a_script_calling_all_four_harness_getters_runs_the_lookup_op_at_most_once() {
        use crate::harness::runner::{RunResult, RunSpec, Runner};
        use crate::harness::tele::MemSink;
        struct Scripted(std::cell::Cell<usize>);
        impl Runner for Scripted {
            fn run(&self, _: &RunSpec) -> RunResult {
                self.0.set(self.0.get() + 1);
                RunResult { ok: true, status: Some(0), stdout: r#"{"ok":true,"result":{"worktree":{"id":"r::/w","projectId":"github:o/r","parentWorktreeId":"wt-parent"}}}"#.into(), ..RunResult::default() }
            }
        }
        crate::defaults::init().unwrap();
        let bindir = crate::testtmp::path(format!("host-seat-harness-{}", std::process::id()));
        std::fs::create_dir_all(&bindir).unwrap();
        std::fs::write(bindir.join("orca"), "").unwrap();
        let mut live = (*crate::harness::load::current()).clone();
        live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
        let env: std::collections::HashMap<String, String> =
            [("ORCA_AGENT_SESSION_ID", "s-1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        let runner = Scripted(Default::default());
        reset_call();
        // guards() and inWorkspace() first: the static path, no op
        let guards = crate::harness::detect::for_request_static(&live, &env);
        assert_eq!(guards.name.as_deref(), Some("orca"));
        let _ = guards.in_workspace("/x");
        assert_eq!(runner.0.get(), 0, "guards() and inWorkspace() never reach the op lookup");
        // identity() and role() share one resolve
        let resolve = || info_json(&crate::harness::detect::for_request_with(&live, &env, &runner, &MemSink::default()));
        let (identity, role) = (cached_info(resolve), cached_info(|| unreachable!("a second resolve")));
        assert_eq!(identity, role);
        assert!(identity.contains(r#""role":"child""#) && identity.contains("github:o/r"), "{identity}");
        assert_eq!(runner.0.get(), 1, "identity() + role() ran the lookup op once");
        reset_call();
        assert!(INFO.with(|i| i.borrow().is_none()), "a new call resolves afresh");
    }

    /// L3 B5 (#1106): the host-command guard reads the serving harness's `[guards]` (orca set active in the registry) and is flag-aware.
    #[test]
    fn the_host_command_guard_holds_orca_consuming_reads_destructive_and_focus_verbs_and_lets_peeks_through() {
        crate::defaults::init().unwrap();
        let bindir = crate::testtmp::path(format!("host-guard-{}", std::process::id()));
        std::fs::create_dir_all(&bindir).unwrap();
        std::fs::write(bindir.join("orca"), "").unwrap();
        let mut live = (*crate::harness::load::current()).clone();
        live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
        let env: std::collections::HashMap<String, String> =
            [("ORCA_AGENT_SESSION_ID", "s-1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        let guards = crate::harness::detect::for_request_static(&live, &env).guards;
        assert!(guards.contains_key("consuming_read_safe_flags") && guards.contains_key("cli_verbs"));
        let table = [
            ("orca orchestration check", Some("consuming_read")),
            ("orca orchestration check --peek", None),
            ("orca orchestration check --all", None),
            ("orca orchestration check --peek --wait", None),
            ("orca orchestration check --unread", Some("consuming_read")),
            ("orca orchestration check --ack x", Some("consuming_read")),
            ("orca worktree rm --worktree x", Some("destructive")),
            ("orca open", Some("focus_steal")),
            ("orca --help", None),
            ("orca orchestration check --help", None),
            ("orca worktree rm --help", None),
            ("orca worktree rm -h", None),
            ("orca worktree rm --body --help --worktree x", Some("destructive")),
            ("orca orchestration check --ack --help", Some("consuming_read")),
            ("orca worktree rm --worktree x -- --help", Some("destructive")),
            ("xargs -n 1 printf %s", None),
            ("env -u VAR orca worktree rm --worktree x", Some("destructive")),
            ("env -C /tmp -u VAR orca worktree rm --worktree x", Some("destructive")),
            ("xargs -n 1 orca worktree rm --worktree x", Some("destructive")),
            ("env -P /usr/bin orca worktree rm --worktree x", Some("destructive")),
            ("xargs -J % orca worktree rm --worktree %", Some("destructive")),
            ("xargs -R 1 orca worktree rm --worktree x", Some("destructive")),
            ("xargs -i orca worktree rm --worktree x", Some("destructive")),
            ("xargs -l orca worktree rm --worktree x", Some("destructive")),
            ("xargs -e orca worktree rm --worktree x", Some("destructive")),
            ("xargs -I {} orca worktree rm --worktree {}", Some("destructive")),
            ("xargs --replace orca worktree rm --worktree x", Some("destructive")),
            ("xargs --process-slot-var V orca worktree rm --worktree x", Some("destructive")),
            ("xargs -0I {} orca worktree rm --worktree {}", Some("destructive")),
            ("xargs -tn 1 orca worktree rm --worktree x", Some("destructive")),
            ("xargs --max-lines=1 orca worktree rm --worktree x", Some("destructive")),
            ("xargs -I{} orca worktree rm --worktree {}", Some("destructive")),
            ("env -S 'orca worktree rm --worktree x'", Some("destructive")),
            ("env --split-string='orca worktree rm --worktree x'", Some("destructive")),
            ("env -S'orca worktree rm --worktree x'", Some("destructive")),
            ("env -S 'orca worktree list'", None),
            ("'orca' worktree rm --worktree x", Some("destructive")),
            ("true && env -u X orca worktree rm --worktree y", Some("destructive")),
            ("/Applications/Orca.app/Contents/Resources/bin/orca --json orchestration check", Some("consuming_read")),
            ("bash -c 'orca worktree rm --worktree x'", Some("destructive")),
            ("grep 'orca orchestration check' docs/KB.md", None),
            ("echo ok; orca orchestration check", Some("consuming_read")),
            ("orca orchestration send --to x", None),
            ("orca worktree list", None),
            ("orca orchestration check --all --ack x", Some("consuming_read")),
            ("orca orchestration check --peek=false", Some("consuming_read")),
            ("orca orchestration check --peek=0", Some("consuming_read")),
            ("orca orchestration check -- --peek", Some("consuming_read")),
            ("orca orchestration check --types --peek", Some("consuming_read")),
            ("orca orchestration check --types a,b --peek", None),
            ("orca orchestration check --json --peek", None),
            (r#"orca orchestration send --to x --body "don't run orca worktree rm""#, None),
            (r#"orca orchestration send --to x --body "please orca open the file""#, None),
            ("orca orchestration check --peek --wait", None),
            ("ORCA_HOME=/x/orca orca worktree rm --worktree x", Some("destructive")),
            ("sudo -u orca orca worktree rm --worktree x", Some("destructive")),
            ("orca orchestration check --terminal -- --peek", Some("consuming_read")),
            (r#"orca orchestration send --to x --body "--activate""#, None),
        ];
        let cmds: Vec<&str> = table.iter().map(|(c, _)| *c).collect();
        let got = crate::script::call_fn("command", "hostGuardCases", &json!({"cmds": cmds, "rules": guards})).expect("hostGuardCases answered");
        for (i, (cmd, want)) in table.iter().enumerate() {
            assert_eq!(got[i]["kind"].as_str(), *want, "{cmd}: {}", got[i]);
        }
        // DevSwarm's own verbs stay with the DevSwarm detectors: the generic matcher is never anchored there by the dispatch
        let reg = crate::harness::load::current();
        let ds = &reg.get("devswarm").unwrap().file.guards;
        assert!(ds.get("cli_verbs").is_some_and(|v| v.iter().any(|x| x == "hivecontrol")));
        // ...so the generic matcher skips a DevSwarm command here (its cli verb is not in orca's cli_verbs): the mainFlow skip is proven by the null
        let skipped = crate::script::call_fn("command", "hostGuardCases", &json!({"cmds": ["hivecontrol workspace message-parent --body x"], "rules": guards})).expect("answered");
        assert!(skipped[0].is_null(), "{}", skipped[0]);
    }

    /// `name()` is static detection: a cold Orca (an op-sourced identity no lookup has answered) is named with no op lookup, no process and
    /// nothing in the per-call resolve cache that identity() and role() fill.
    #[test]
    fn the_harness_name_is_static_detection_and_starts_no_lookup_op() {
        crate::defaults::init().unwrap();
        let bindir = crate::testtmp::path(format!("host-seat-name-{}", std::process::id()));
        std::fs::create_dir_all(&bindir).unwrap();
        std::fs::write(bindir.join("orca"), "").unwrap();
        let mut live = (*crate::harness::load::current()).clone();
        live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
        let env: std::collections::HashMap<String, String> =
            [("ORCA_AGENT_SESSION_ID", "s-1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        reset_call();
        assert_eq!(serving_name(&live, &env), "\"orca\"");
        assert!(INFO.with(|i| i.borrow().is_none()), "the full resolve (and its lookup ops) never ran: nothing is cached for identity()/role()");
        assert_eq!(serving_name(&live, &std::collections::HashMap::new()), "null", "no evidence: no harness");
    }
}
