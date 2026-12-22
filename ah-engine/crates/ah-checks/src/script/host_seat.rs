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
//! | `harnessInfo()` | the harness serving this request `{name, tie, isChild, role, identity, workspaceId, ownerAgentLock, agentOwnerAllow, requireResolvedLookup, guards}`: one resolve per script call, its read-only lookup ops (trust-gated) run at most once (#1106) |
//! | `harnessInfoCached()` | `harnessInfo` from the workspace rows the daemon already holds, plus `cold`, `refresh` (an answer is missing or aged) and `uncacheable` (no held row could ever answer): no lookup op waits or starts on this call (a missing or aged row is refreshed in the background); `role` is `harness.role_cold` while none is held |
//! | `harnessGuards()` | the `[guards]` verb lists of the serving harness: no op lookup |
//! | `harnessName()` | the serving harness's name (JSON text, `null` when none): static detection only, no process |
//! | `cmWorkerRole(cwd)` | the instructions of the Code Mode worker at `cwd` (JSON text, `null` for any other session) |
//! | `harnessOmitsIdentity(field)` | whether a selected, nonempty identity schema omits this field: no lookup op |
//! | `harnessEnvIdentity(field)` | one identity field the serving harness's file takes from the request environment (JSON text, `null` when none): no lookup op, no process |
//! | `harnessRun(op, argsJson, timeoutMs, bin)` | one READ op of the serving harness through the seam as a lookup caller (the safety table refuses anything else), bounded by the script's timeout, the op's and a config ceiling: `{served, ok, rows, error, absent, ran, raw, status, truncated, killed, harness}`; shares `ah.exec`'s per-call budget |
//! | `harnessOpIs(op, program, argsJson)` | whether the serving harness's op `op` is exactly the CLI `program` run with those literal args (JSON text `true`/`false`): static, no process |
//! | `ownerForceMint(session, verb, argsJson, cwd)` | owner force: mint the one-shot grant for this call of the payload's session when its typed-prompt consent holds (`true` = minted); only the armed daemon mints |
//! | `ownerForceMintBatch(session, callsJson, cwd)` | owner force for one agent command: `callsJson` = `[[verb, [args]], ...]` (every forced call it carries, flag removed); mints a grant for each, all or none, spending ONE consent (`true` = minted); only the armed daemon mints |
//! | `ownerPrompt(session)` | the owner's typed prompt of this session inside the owner-force consent window, from the same consent record a grant is minted from (JSON text; `null` when none, or when not the armed daemon): read-only, spends nothing |
//! | `ownerTurn(session)` | `ownerPrompt`, only while that prompt started the session's CURRENT turn (no prompt of any kind, stop or session start since; JSON text, `null` otherwise): read-only, spends nothing |
//! | `harnessOpDefault(op, arg)` | the value (as text) the serving harness's op `op` uses for placeholder `arg` when the caller gives none (JSON text, `null` when none): static, no process |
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

fn info_value(r: &crate::harness::detect::RequestHarness) -> Value {
    json!({"name": r.name, "tie": r.tie, "isChild": r.is_child, "role": r.role(), "identity": r.identity, "workspaceId": r.workspace_id(), "ownerAgentLock": r.owner_agent_lock, "agentOwnerAllow": if r.proof_active { &r.proven_primary_verbs } else { &r.agent_owner_allow }, "proofActive": r.proof_active, "requireResolvedLookup": r.require_resolved_lookup, "guards": r.guards})
}

fn info_json(r: &crate::harness::detect::RequestHarness) -> String {
    info_value(r).to_string()
}

/// The `harnessInfoCached` answer: [`info_value`] of the held rows, `role` = `harness.role_cold` while the role is not known yet.
fn cached_json(c: &crate::harness::detect::Cached) -> String {
    let mut v = info_value(&c.harness);
    if c.cold {
        v["role"] = json!(defaults::text("harness.role_cold"));
    }
    v["cold"] = json!(c.cold);
    v["refresh"] = json!(c.refresh);
    v["uncacheable"] = json!(c.uncacheable);
    v["failed"] = json!(c.failed);
    v.to_string()
}

/// `harnessInfoCached`: `harnessInfo` answered only from the workspace rows the daemon already holds (#fresh-pretool latency): no
/// lookup op waits or starts on this call; a missing or aged row is refreshed on a background thread for a later call.
fn harness_info_cached() -> rquickjs::Result<String> {
    with_settings(|st| cached_json(&crate::harness::detect::for_request_cached_current(&st.env, crate::script::call_cwd().as_deref())))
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
    with_settings(|st| cached_info(|| info_json(&crate::harness::detect::for_request_current_in(&st.env, crate::script::call_cwd().as_deref()))))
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

/// A full resolve emits exactly the declared identity keys. Leave ties, no selection and empty
/// schemas to the normal resolver: spawn.harness may use the legacy environment in those cases.
fn omits_identity(reg: &crate::harness::Registry, env: &std::collections::HashMap<String, String>, field: &str) -> bool {
    let crate::harness::detect::Resolution::Use(name) = crate::harness::detect::resolve(reg, env) else { return false };
    reg.get(&name).is_some_and(|h| !h.file.identity.is_empty() && !h.file.identity.contains_key(field))
}

fn harness_omits_identity(field: String) -> rquickjs::Result<bool> {
    with_settings(|st| omits_identity(&crate::harness::load::current_readonly(), &st.env, &field))
}

/// `harnessEnvIdentity`: one identity field of the serving harness that its file takes from the request environment (JSON text; `null`
/// when none serves, the field has no environment source or the variable is blank). No lookup op runs: the other fields stay unresolved.
fn harness_env_identity(field: String) -> rquickjs::Result<String> {
    with_settings(|st| {
        let reg = crate::harness::load::current_readonly();
        let found = crate::harness::detect::for_request_static(&reg, &st.env)
            .name
            .and_then(|n| reg.get(&n).and_then(|h| crate::harness::detect::env_identity(&h.file, &st.env, &field)));
        json!(found).to_string()
    })
}

/// `cmWorkerRole`: the role text of the Code Mode worker standing at `cwd` (JSON text; `null` for every other session).
fn cm_worker_role(cwd: String) -> rquickjs::Result<String> {
    with_settings(|st| {
        let home = st.env.get(defaults::text("env.home")).filter(|h| h.starts_with('/'));
        json!(home.and_then(|h| crate::agents::cmw::role_at(&st.env, &cwd, std::path::Path::new(h)))).to_string()
    })
}

/// `harnessOpIs`: whether the serving harness's `op` runs exactly `program` with the literal `args` (see `scriptop::op_runs`).
fn harness_op_is(op: String, program: String, args_json: String) -> rquickjs::Result<String> {
    let args: Vec<String> = serde_json::from_str(&args_json).unwrap_or_default();
    with_settings(|st| {
        json!(!args.is_empty() && crate::harness::scriptop::op_runs(&crate::harness::load::current_readonly(), &st.env, &op, &program, &args)).to_string()
    })
}

/// `harnessOpDefault`: the `[ops.<op>] defaults.<arg>` of the serving harness, as text (JSON text; `null` when none serves or it has none).
fn harness_op_default(op: String, arg: String) -> rquickjs::Result<String> {
    with_settings(|st| {
        let reg = crate::harness::load::current_readonly();
        let found = crate::harness::detect::for_request_static(&reg, &st.env).name.and_then(|n| {
            reg.get(&n).and_then(|h| {
                h.file.ops.get(&op).and_then(|o| o.defaults.get(&arg)).and_then(|v| {
                    v.as_str().map(str::to_string).or_else(|| v.as_integer().map(|i| i.to_string())).or_else(|| v.as_bool().map(|b| b.to_string()))
                })
            })
        });
        json!(found).to_string()
    })
}

/// The script's `timeoutMs` as `scriptop::Call` takes it, the same rule as `ah.harness.run` (60-guards.js): ONLY the exact sentinel `-1`
/// (what the script side sends for an absent or undefined value) is "no ask" (the op's own bound applies); every other value is an
/// explicit ask, and one that is not a positive finite number (0, a negative, NaN, either infinity) asks for no time: nothing starts.
fn timeout_ask(timeout_ms: f64) -> Option<u64> {
    if timeout_ms == -1.0 {
        return None;
    }
    Some(if timeout_ms.is_finite() && timeout_ms > 0.0 { timeout_ms as u64 } else { 0 })
}

/// The ask cut to the request's clock: while a request with a deadline is served, one lookup never takes more than a call's share of
/// it ([`crate::deadline::share`]), whether the script asked for a time or left it to the op's own bound, so two hung lookups cannot
/// outlast the hook and fail the whole guard event open. Outside a request, or for an ask of no time, the ask is unchanged.
fn cut_to_request(asked: Option<u64>) -> Option<u64> {
    if asked == Some(0) {
        return asked;
    }
    let cap = crate::deadline::share(std::time::Duration::MAX);
    if cap == std::time::Duration::MAX {
        return asked;
    }
    let cap_ms = u64::try_from(cap.as_millis()).unwrap_or(u64::MAX);
    Some(asked.map_or(cap_ms, |a| a.min(cap_ms)))
}

/// `harnessRun`: run one read op of the serving harness for a script (see `harness::scriptop::run`). Spends one of the call's
/// `script.exec_max_calls` host runs. `timeout_ms`: the sentinel -1 is the script's "no ask" (the op's own bound applies); any other
/// non-positive or non-finite value is an explicit ask for no time, so nothing starts (`scriptop::run`); see [`timeout_ask`]. `bin` (empty: none) names the declared CLI
/// the script has already chosen.
fn harness_run(op: String, args: String, timeout_ms: f64, bin: String) -> rquickjs::Result<String> {
    if !super::host::take_exec_budget() {
        return Ok(json!({"served": true, "ok": false, "rows": [], "error": defaults::text("harness.err_script_budget"), "absent": false, "ran": false, "raw": "", "status": null, "truncated": false, "killed": false, "harness": null}).to_string());
    }
    let started = std::time::Instant::now();
    let asked = cut_to_request(timeout_ask(timeout_ms));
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
    h.set("harnessInfoCached", Function::new(c.clone(), harness_info_cached)?)?;
    h.set("harnessGuards", Function::new(c.clone(), harness_guards)?)?;
    h.set("harnessName", Function::new(c.clone(), harness_name)?)?;
    h.set("harnessOmitsIdentity", Function::new(c.clone(), harness_omits_identity)?)?;
    h.set("harnessEnvIdentity", Function::new(c.clone(), harness_env_identity)?)?;
    h.set("harnessOpIs", Function::new(c.clone(), harness_op_is)?)?;
    h.set("cmWorkerRole", Function::new(c.clone(), cm_worker_role)?)?;
    h.set("harnessOpDefault", Function::new(c.clone(), harness_op_default)?)?;
    h.set("harnessRun", Function::new(c.clone(), harness_run)?)?;
    h.set(
        "harnessInWorkspace",
        Function::new(c.clone(), |path: String| -> rquickjs::Result<bool> {
            with_settings(|st| crate::harness::detect::for_request_static_current(&st.env).in_workspace(&path))
        })?,
    )?;
    h.set(
        "ownerForceMint",
        Function::new(c.clone(), |session: String, verb: String, args_json: String, cwd: String| -> rquickjs::Result<bool> {
            let args: Vec<String> = serde_json::from_str(&args_json).unwrap_or_default();
            Ok(crate::ownerforce::mint(&session, &verb, &args, &cwd))
        })?,
    )?;
    h.set(
        "ownerForceMintBatch",
        Function::new(c.clone(), |session: String, calls_json: String, cwd: String| -> rquickjs::Result<bool> {
            // a malformed list mints nothing (an empty batch is no command)
            let calls: Vec<(String, Vec<String>)> = serde_json::from_str(&calls_json).unwrap_or_default();
            Ok(!calls.is_empty() && crate::ownerforce::mint_batch(&session, &calls, &cwd))
        })?,
    )?;
    h.set(
        "ownerPrompt",
        Function::new(c.clone(), |session: String| -> rquickjs::Result<String> {
            // JSON text: the owner's recorded prompt of this session (the consent record), `null` when there is none
            Ok(json!(crate::ownerforce::prompt_for(&session)).to_string())
        })?,
    )?;
    h.set(
        "ownerTurn",
        Function::new(c.clone(), |session: String| -> rquickjs::Result<String> {
            // JSON text: the owner's prompt that started this session's current turn, `null` when the current turn is not the owner's
            Ok(json!(crate::ownerforce::current_prompt_for(&session)).to_string())
        })?,
    )?;
    h.set("fileExec", Function::new(c.clone(), |rel: String| -> rquickjs::Result<bool> { Ok(exec_bit(&rel)) })?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_absent_sentinel_takes_the_ops_own_bound_every_other_timeout_is_an_explicit_ask() {
        assert_eq!(timeout_ask(-1.0), None, "absent");
        assert_eq!(timeout_ask(2500.0), Some(2500));
        for none in [0.0, -2.0, -0.5, f64::NEG_INFINITY, f64::INFINITY, f64::NAN, -1e9] {
            assert_eq!(timeout_ask(none), Some(0), "{none} spawns nothing");
        }
    }

    /// A lookup is cut to a call's share of the request clock (a guard event's ceiling), asked or not; an ask of no time stays no time.
    #[test]
    fn a_lookup_is_cut_to_the_request_clock_whether_asked_or_not() {
        assert_eq!(cut_to_request(Some(60_000)), Some(60_000), "outside a request nothing is cut");
        assert_eq!(cut_to_request(None), None);
        crate::deadline::begin(std::time::Instant::now());
        crate::deadline::set_event("PreToolUse");
        let cap = cut_to_request(None).expect("a request has a clock");
        assert!(cap > 0 && cap <= 2000, "a share of the guard ceiling, got {cap}");
        assert_eq!(cut_to_request(Some(60_000)), Some(cap), "a long ask is cut");
        assert_eq!(cut_to_request(Some(10)), Some(10), "a short ask is kept");
        assert_eq!(cut_to_request(Some(0)), Some(0), "no time stays no time");
        crate::deadline::end();
    }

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
                RunResult {
                    ok: true,
                    status: Some(0),
                    stdout:
                        r#"{"ok":true,"result":{"worktree":{"id":"r::/w","projectId":"github:o/r","isMainWorktree":false,"parentWorktreeId":"wt-parent"}}}"#
                            .into(),
                    ..RunResult::default()
                }
            }
        }
        crate::defaults::init().unwrap();
        let bindir = crate::testtmp::path(format!("host-seat-harness-{}", std::process::id()));
        std::fs::create_dir_all(&bindir).unwrap();
        std::fs::write(bindir.join("orca"), "").unwrap();
        let mut live = (*crate::harness::load::current()).clone();
        let orca = live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
        orca.file.harness.active = true;
        orca.file.harness.bin.known_locations = vec![bindir.join("orca").display().to_string()]; // the lookup's CLI (#1166)
        let env: std::collections::HashMap<String, String> =
            [("ORCA_AGENT_SESSION_ID", "s-1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into();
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
        let resolved: serde_json::Value = serde_json::from_str(&identity).unwrap();
        assert_eq!(resolved["workspaceId"], resolved["identity"]["mesh_workspace_id"]);
        assert_eq!(resolved["workspaceId"].as_str().unwrap().len(), 64);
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
            [("ORCA_AGENT_SESSION_ID", "s-1"), ("ORCA_TERMINAL_HANDLE", "term_1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into();
        let serving = crate::harness::detect::for_request_static(&live, &env);
        let guards = serving.guards;
        let field = |name| crate::harness::detect::env_identity(&live.get("orca").unwrap().file, &env, name);
        assert!(guards.contains_key("consuming_read_safe_flags") && guards.contains_key("cli_verbs"));
        let table = [
            ("orca orchestration check", None),
            ("orca orchestration check --terminal term_1", None),
            ("orca orchestration check --terminal=orca_session_id:s-1", None),
            ("orca orchestration check --terminal term_2", Some("consuming_read")),
            ("orca orchestration check --terminal orca_session_id:s-2", Some("consuming_read")),
            ("orca orchestration check --run other", Some("consuming_read")),
            ("orca orchestration check --terminal term_1 --run=other", Some("consuming_read")),
            ("orca orchestration check --terminal=other --peek", None),
            ("bash -c 'orca orchestration check'", Some("consuming_read")),
            ("orca orchestration check | cat", Some("consuming_read")),
            ("ORCA_AGENT_SESSION_ID=other orca orchestration check", Some("consuming_read")),
            ("env ORCA_TERMINAL_HANDLE=term_2 orca orchestration check", Some("consuming_read")),
            ("ORCA_TERMINAL_HANDLE=term_2 orca orchestration check", Some("consuming_read")),
            ("orca orchestration check --terminal term_1 --terminal term_2", Some("consuming_read")),
            ("echo $(orca orchestration check)", Some("consuming_read")),
            ("orca-dev orchestration check", Some("consuming_read")),
            ("orca --environment remote orchestration check", Some("consuming_read")),
            ("orca orchestration check --peek", None),
            ("orca orchestration check --all", None),
            ("orca orchestration check --peek --wait", None),
            ("orca orchestration check --unread", None),
            ("orca orchestration check --ack x", Some("consuming_read")),
            ("orca worktree rm --worktree x", Some("destructive")),
            ("orca open", Some("focus_steal")),
            ("orca file open --path x", None),
            ("orca workspace cleanup run", Some("destructive")),
            ("orca worktree activate --worktree x", Some("focus_steal")),
            ("orca orchestration worker-abandon --dispatch x", Some("destructive")),
            ("orca terminal close --terminal x", Some("destructive")),
            ("orca terminal close --tab x", Some("destructive")),
            ("orca terminal close --all", Some("destructive")),
            ("orca orchestration reset", Some("destructive")),
            ("orca orchestration worker-stop --dispatch a", Some("destructive")),
            ("orca orchestration run-use --run r1", Some("destructive")),
            ("orca orchestration run-create --spec x", Some("destructive")),
            ("orca terminal switch", Some("focus_steal")),
            ("orca terminal focus", Some("focus_steal")),
            ("orca worktree create --focus", Some("focus_steal")),
            ("orca worktree set --run-hooks", Some("focus_steal")),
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
            ("xargs -I orca echo worktree rm --worktree x", None),
            ("xargs -iorca echo worktree rm --worktree x", None),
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
            ("/Applications/Orca.app/Contents/Resources/bin/orca --json orchestration check", None),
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
            // #1260: every Orca 1.4.291 form that cuts or steers a running turn; terminal send --interrupt is a full (destructive) block, the other two are role-gated and no role is given here (fail closed)
            ("orca terminal send --terminal term_2 --text hi --enter --interrupt", Some("destructive")),
            ("orca orchestration send --to dispatch:d1 --subject s --interrupt", Some("interrupt")),
            ("orca orchestration send --interrupt --to dispatch:d1 --subject s", Some("interrupt")),
            ("orca agent send orca_session_id:s-2 hi --now", Some("interrupt")),
            ("orca agent send --now --id orca_session_id:s-2 --text hi", Some("interrupt")),
            ("bash -c 'orca agent send orca_session_id:s-2 hi --now'", Some("interrupt")),
            ("orca agent send orca_session_id:s-2 hi", Some("typed_send")),
            ("orca agent send orca_session_id:s-2 hi --now=false", Some("typed_send")),
            ("orca orchestration send --to dispatch:d1 --subject s", None),
            ("orca orchestration send --to dispatch:d1 --subject --interrupt", None),
            ("orca agent send --help", None),
        ];
        let cmds: Vec<&str> = table.iter().map(|(c, _)| *c).collect();
        let got = crate::script::call_fn(
            "command",
            "hostGuardCases",
            &json!({"cmds": cmds, "rules": guards, "name": serving.name, "identity": {"terminal_handle": field("terminal_handle"), "session_id": field("session_id")}}),
        )
        .expect("hostGuardCases answered");
        let other = crate::script::call_fn("command", "hostGuardCases", &json!({"cmds": ["orca orchestration check"], "rules": guards, "name": "other"}))
            .expect("answered");
        assert_eq!(other[0]["kind"], "consuming_read");
        // #1260: no agent role may interrupt, the Primary included (command.hostcmd_interrupt_roles ships empty until #1141/#1173 land: a child that
        // cd's into the main checkout resolves as Primary). terminal send --interrupt is a full destructive block; the other two are the gated kind.
        // #1444: the raw removal carries its workspace, in the form the close takes, so the block's command can be run as it is written
        let removals = [
            ("orca worktree rm --worktree W1", "W1"),
            ("orca worktree rm --worktree=id:r-1::/w/a --force", "path:/w/a"),
            ("orca worktree rm --worktree 'r-1::/w/a b'", "'path:/w/a b'"),
            ("orca worktree rm --worktree path:/w/a", "path:/w/a"),
            ("orca worktree rm --worktree $W", ""),
            ("orca worktree rm", ""),
        ];
        let cmds: Vec<&str> = removals.iter().map(|(c, _)| *c).collect();
        let named = crate::script::call_fn("command", "hostGuardCases", &json!({"cmds": cmds, "rules": guards, "name": serving.name})).expect("answered");
        for (i, (cmd, arg)) in removals.iter().enumerate() {
            assert_eq!(named[i]["arg"], *arg, "{cmd}");
        }
        let interrupts = [
            ("orca terminal send --terminal term_2 --text hi --interrupt", "destructive"),
            ("orca orchestration send --to dispatch:d1 --subject s --interrupt", "interrupt"),
            ("orca agent send orca_session_id:s-2 hi --now", "interrupt"),
            ("orca agent send orca_session_id:s-2 hi --now; orca worktree rm --worktree x", "interrupt"),
        ];
        let cmds: Vec<&str> = interrupts.iter().map(|(c, _)| *c).collect();
        for role in ["primary", "child", "unresolved"] {
            let got = crate::script::call_fn("command", "hostGuardCases", &json!({"cmds": cmds, "rules": guards, "name": serving.name, "role": role}))
                .expect("answered");
            for (i, (cmd, kind)) in interrupts.iter().enumerate() {
                assert_eq!(got[i]["kind"], *kind, "{role}: {cmd}");
            }
        }
        for (i, (cmd, want)) in table.iter().enumerate() {
            assert_eq!(got[i]["kind"].as_str(), *want, "{cmd}: {}", got[i]);
        }
        // DevSwarm's own verbs stay with the DevSwarm detectors: the generic matcher is never anchored there by the dispatch
        let reg = crate::harness::load::current();
        let ds = &reg.get("devswarm").unwrap().file.guards;
        assert!(ds.get("cli_verbs").is_some_and(|v| v.iter().any(|x| x == "hivecontrol")));
        // ...so the generic matcher skips a DevSwarm command here (its cli verb is not in orca's cli_verbs): the mainFlow skip is proven by the null
        let skipped = crate::script::call_fn("command", "hostGuardCases", &json!({"cmds": ["hivecontrol workspace message-parent --body x"], "rules": guards}))
            .expect("answered");
        assert!(skipped[0].is_null(), "{}", skipped[0]);
    }

    /// `name()` is static detection: a cold Orca (an op-sourced identity no lookup has answered) is named with no op lookup, no process and
    /// nothing in the per-call resolve cache that identity() and role() fill.
    /// Build #1169: the main session may close an idle tab it opened itself, or a tab the owner ordered closed in this session; every
    /// other close stays refused, each with the one line that names what is missing (`tabCloseCases` of command.js, stubbed sources).
    #[test]
    fn a_tab_close_runs_only_for_the_main_session_on_an_open_record_of_an_idle_tab_or_an_owner_order() {
        crate::defaults::init().unwrap();
        const NOW: i64 = 1_800_000_000_000;
        let me = json!({"session_id": "s1"});
        let rec = json!([{"handle": "term_a1", "title": "Runner", "at": NOW - 1000}]);
        let tab = |title: &str, last: i64| json!({"handle": "term_a1", "title": title, "tab_id": "T1", "last_output_at": last});
        let idle = json!([tab("Runner now renamed", NOW - 120_000)]);
        let none = json!([]);
        let busy = json!([{"pane_key": "T1:L1", "state": "working"}]);
        // (name, case, expected: null = runs, else the `why` key)
        let close = "orca terminal close --terminal term_a1";
        let base = |extra: serde_json::Value| {
            let mut c = json!({"command": close, "payload": me, "role": "primary", "now": NOW});
            for (k, v) in extra.as_object().unwrap() {
                c[k] = v.clone();
            }
            c
        };
        let table: Vec<(&str, serde_json::Value, Option<&str>)> = vec![
            // the two allowed cases
            ("(a) an idle tab this session opened", base(json!({"records": rec, "terminals": idle, "agents": none})), None),
            (
                "(a) the whole-tab form with the json flags",
                base(json!({"command": "orca --json terminal close --terminal=term_a1 --tab", "records": rec, "terminals": idle, "agents": none})),
                None,
            ),
            ("(b) the owner names the handle with an order", base(json!({"prompt": "please close term_a1 now"})), None),
            (
                "(b) the owner names the recorded title of a renamed tab",
                base(json!({"prompt": "Close the Runner tab.", "records": rec, "terminals": idle, "agents": none})),
                None,
            ),
            (
                "(b) the owner names the live title of a tab nobody recorded",
                base(json!({"prompt": "close the Runner now renamed tab", "terminals": idle})),
                None,
            ),
            ("(b) an order covers a working tab: it needs no idle proof", base(json!({"prompt": "close term_a1", "agents": busy})), None),
            // not the main session
            ("a subagent", base(json!({"subagent": true, "records": rec, "terminals": idle, "agents": none})), Some("subagent")),
            ("a child workspace", base(json!({"role": "child", "records": rec, "terminals": idle, "agents": none})), Some("not_main")),
            ("an unresolved role", base(json!({"role": "unresolved", "records": rec, "terminals": idle, "agents": none})), Some("not_main")),
            ("no session id", base(json!({"payload": {}, "records": rec, "terminals": idle, "agents": none})), Some("no_session")),
            ("a session id that is no file name", base(json!({"payload": {"session_id": "../x"}, "records": rec})), Some("no_session")),
            // any form but one literal handle
            ("--all", base(json!({"command": "orca terminal close --all", "records": rec})), Some("form")),
            ("a whole workspace", base(json!({"command": "orca terminal close --worktree active --all", "records": rec})), Some("form")),
            ("a handle and --all", base(json!({"command": "orca terminal close --terminal term_a1 --all", "records": rec})), Some("form")),
            ("no handle", base(json!({"command": "orca terminal close", "records": rec})), Some("form")),
            ("a variable as the handle", base(json!({"command": "orca terminal close --terminal $H", "records": rec})), Some("form")),
            ("a quoted handle", base(json!({"command": "orca terminal close --terminal \"term_a1\"", "records": rec})), Some("form")),
            ("a title as the handle", base(json!({"command": "orca terminal close --terminal Runner", "records": rec})), Some("form")),
            ("a second command", base(json!({"command": "orca terminal close --terminal term_a1; ls", "records": rec})), Some("form")),
            (
                "a list of closes",
                base(json!({"command": "orca terminal close --terminal term_a1 && orca terminal close --terminal term_b2", "records": rec})),
                Some("form"),
            ),
            ("a remote server", base(json!({"command": "orca terminal close --terminal term_a1 --environment other", "records": rec})), Some("form")),
            ("two handles", base(json!({"command": "orca terminal close --terminal term_a1 --terminal term_b2", "records": rec})), Some("form")),
            ("another program", base(json!({"command": "rm terminal close --terminal term_a1", "records": rec})), Some("form")),
            // no proof
            ("no record and no order", base(json!({"terminals": idle, "agents": none})), Some("no_proof")),
            (
                "a record of another tab (another session's tab has none here)",
                base(json!({"records": [{"handle": "term_zz", "title": "x", "at": NOW}], "terminals": idle, "agents": none})),
                Some("no_proof"),
            ),
            ("no order is recorded (stale or none)", base(json!({"prompt": null})), Some("no_proof")),
            ("an order that names no tab", base(json!({"prompt": "close the tabs"})), Some("no_proof")),
            ("a question", base(json!({"prompt": "can't you close them?"})), Some("no_proof")),
            ("a question that names the tab", base(json!({"prompt": "should I close term_a1?"})), Some("no_proof")),
            ("a closing word at the end of a question", base(json!({"prompt": "close term_a1?"})), Some("no_proof")),
            ("a refusal", base(json!({"prompt": "do not close term_a1"})), Some("no_proof")),
            ("a report of a close that was done", base(json!({"prompt": "I closed term_a1 already"})), Some("no_proof")),
            ("a name of another tab", base(json!({"prompt": "close term_b2"})), Some("no_proof")),
            ("a title too short to name a tab", base(json!({"prompt": "close it", "terminals": [tab("it", NOW - 120_000)]})), Some("no_proof")),
            (
                "a title two live tabs carry",
                base(
                    json!({"prompt": "close Runner", "terminals": [tab("Runner", NOW - 120_000), {"handle": "term_b2", "title": "runner", "tab_id": "T2", "last_output_at": NOW}]}),
                ),
                Some("ambiguous"),
            ),
            // a tab this session opened that is not idle (or not known to be)
            ("a working tab", base(json!({"records": rec, "terminals": idle, "agents": busy})), Some("not_idle")),
            ("a tab that printed a moment ago", base(json!({"records": rec, "terminals": [tab("Runner", NOW - 1000)], "agents": none})), Some("not_idle")),
            ("no tab list", base(json!({"records": rec, "agents": none})), Some("unknown")),
            ("no agent list", base(json!({"records": rec, "terminals": idle})), Some("unknown")),
            ("a handle that is not live", base(json!({"records": rec, "terminals": [], "agents": none})), Some("unknown")),
            ("no last output time", base(json!({"records": rec, "terminals": [{"handle": "term_a1", "tab_id": "T1"}], "agents": none})), Some("unknown")),
        ];
        let cases: Vec<serde_json::Value> = table.iter().map(|(_, c, _)| c.clone()).collect();
        let got = crate::script::call_fn("command", "tabCloseCases", &json!({"cases": cases})).expect("tabCloseCases answered");
        for (i, (name, _, want)) in table.iter().enumerate() {
            match want {
                None => assert!(got[i].is_null(), "{name}: the close was refused: {}", got[i]),
                Some(why) => {
                    assert_eq!(got[i]["why"], *why, "{name}: {}", got[i]);
                    assert!(got[i]["line"].as_str().is_some_and(|l| !l.is_empty() && !l.contains('\n')), "{name}: one line: {}", got[i]);
                }
            }
        }
        assert!(
            got[table.iter().position(|(n, _, _)| *n == "no record and no order").unwrap()]["line"].as_str().unwrap().contains("term_a1"),
            "the line names the tab"
        );
    }

    #[test]
    fn the_harness_name_is_static_detection_and_starts_no_lookup_op() {
        crate::defaults::init().unwrap();
        let bindir = crate::testtmp::path(format!("host-seat-name-{}", std::process::id()));
        std::fs::create_dir_all(&bindir).unwrap();
        std::fs::write(bindir.join("orca"), "").unwrap();
        let mut live = (*crate::harness::load::current()).clone();
        live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.active = true;
        let env: std::collections::HashMap<String, String> =
            [("ORCA_AGENT_SESSION_ID", "s-1"), ("PATH", bindir.to_str().unwrap()), ("HOME", "/nonexistent-home")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into();
        reset_call();
        assert_eq!(serving_name(&live, &env), "\"orca\"");
        let repo = defaults::text("harness.field_repo_id");
        assert!(omits_identity(&live, &env, repo), "a DevSwarm repo check needs no Orca workspace lookup");
        assert!(!omits_identity(&live, &env, "project_repo_id"), "declared op fields still need resolution");
        assert!(!omits_identity(&live, &std::collections::HashMap::new(), repo), "keep the legacy fallback");
        let orca = live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
        let source = orca.file.identity["project_repo_id"].clone();
        orca.file.identity.insert(repo.to_string(), source);
        assert!(!omits_identity(&live, &env, repo), "honor an adapter that declares the field");
        live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.identity.clear();
        assert!(!omits_identity(&live, &env, repo), "an empty identity can fall back to the environment");
        assert!(INFO.with(|i| i.borrow().is_none()), "the full resolve (and its lookup ops) never ran: nothing is cached for identity()/role()");
        assert_eq!(serving_name(&live, &std::collections::HashMap::new()), "null", "no evidence: no harness");
    }

    // ---- wrapper-option grammar conformance (T-162 PR A): the Rust and the JS parser read the same rows --------------------------

    /// A command line as `(dequoted, raw)` words, split on unquoted spaces (a test-only reader: both parsers get the same words).
    fn wg_words(cmd: &str) -> Vec<(String, String)> {
        let (mut out, mut text, mut raw, mut q, mut live) = (Vec::new(), String::new(), String::new(), None::<char>, false);
        let mut chars = cmd.chars();
        while let Some(c) = chars.next() {
            match (q, c) {
                (None, ' ') => {
                    if live {
                        out.push((std::mem::take(&mut text), std::mem::take(&mut raw)));
                        live = false;
                    }
                    continue;
                }
                (None, '\\') => {
                    // an escape keeps the backslash in the raw form and the next character in the text
                    raw.push(c);
                    if let Some(n) = chars.next() {
                        text.push(n);
                        raw.push(n);
                    }
                    live = true;
                    continue;
                }
                (None, '\'' | '"') => (q, live) = (Some(c), true),
                (Some(open), _) if c == open => q = None,
                _ => {
                    text.push(c);
                    live = true;
                }
            }
            raw.push(c);
        }
        if live {
            out.push((text, raw));
        }
        out
    }

    fn wg_json(p: &crate::dispatch::shellwords::Parsed) -> Value {
        let cands: Vec<Value> = p
            .cands
            .iter()
            .map(|c| {
                let opts: Vec<Value> = c.opts.iter().map(|o| json!({"name": o.name, "valIdx": o.val_idx, "attached": o.attached})).collect();
                json!({"idx": c.idx, "wrapper": c.wrapper, "chain": c.chain, "opts": opts, "assigns": c.assigns, "pos": c.pos, "splits": c.splits, "repls": c.repls})
            })
            .collect();
        json!({"cands": cands, "overflow": p.overflow})
    }

    /// One short line per reading: `idx o=opts p=positionals a=assigns s=splits r=repls c=chain` (a part only when it has something),
    /// readings joined by ` ; `, `!` after an overflow. An option reads `name`, `name@valueIdx` or `name=attached`.
    fn wg_sum(v: &Value) -> String {
        let list = |c: &Value, k: &str, f: &dyn Fn(&Value) -> String, sep: &str| -> Option<String> {
            let a = c[k].as_array().filter(|a| !a.is_empty())?;
            Some(a.iter().map(f).collect::<Vec<_>>().join(sep))
        };
        let cands: Vec<String> = v["cands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let opt = |o: &Value| match (o["valIdx"].as_u64(), o["attached"].as_str()) {
                    (Some(i), _) => format!("{}@{i}", o["name"].as_str().unwrap()),
                    (None, Some(a)) => format!("{}={a}", o["name"].as_str().unwrap()),
                    _ => o["name"].as_str().unwrap().to_string(),
                };
                let (num, txt) = (|x: &Value| x.to_string(), |x: &Value| x.as_str().unwrap().to_string());
                let chain = c["chain"].as_array().filter(|a| a.len() > 1).map(|_| list(c, "chain", &txt, ">").unwrap());
                let parts = [
                    list(c, "opts", &opt, ",").map(|s| format!(" o={s}")),
                    list(c, "pos", &num, ",").map(|s| format!(" p={s}")),
                    list(c, "assigns", &num, ",").map(|s| format!(" a={s}")),
                    list(c, "splits", &txt, "|").map(|s| format!(" s={s}")),
                    list(c, "repls", &txt, "|").map(|s| format!(" r={s}")),
                    chain.map(|s| format!(" c={s}")),
                ];
                format!("{}{}", c["idx"], parts.into_iter().flatten().collect::<String>())
            })
            .collect();
        format!("{}{}", cands.join(" ; "), if v["overflow"].as_bool().unwrap() { " !" } else { "" })
    }

    /// Expected values are written from the plan's rules (not copied from a run): indexes are words of the command line, counted from 0.
    /// The cap is 4 (`shell.wrapper_grammar_max_cands`).
    #[test]
    fn the_wrapper_option_grammar_reads_every_row_family_the_same_in_rust_and_in_the_script() {
        use crate::dispatch::shellwords::{Word, wrapper_option_end_with};
        crate::defaults::init().unwrap();
        // (command line, index of the wrapper word, the readings)
        let rows: &[(&str, usize, &str)] = &[
            // bundles, `=`, `--`, a separate value, quoted options, redirections (a bare operator takes its target along)
            ("sudo -u bob rm f", 0, "3 o=-u@2"),
            ("sudo -Eu bob rm f", 0, "3 o=-E,-u@2"),
            ("sudo -ubob rm f", 0, "2 o=-u=bob"),
            ("sudo --user=bob rm f", 0, "2 o=--user=bob"),
            ("sudo --user bob rm f", 0, "3 o=--user@2"),
            ("sudo -- rm -rf x", 0, "2"),
            ("sudo --preserve-env rm x", 0, "2 o=--preserve-env"),
            ("sudo --preserve-env=PATH rm x", 0, "2 o=--preserve-env=PATH"),
            ("sudo '-u' bob rm f", 0, "3 o=-u@2"),
            ("sudo > /tmp/x -u bob rm f", 0, "5 o=-u@4"),
            ("sudo 2>&1 -u bob rm f", 0, "4 o=-u@3"),
            ("sudo >/dev/null rm f", 0, "2"),
            ("/usr/bin/SUDO -u bob rm f", 0, "3 o=-u@2"),
            ("sudo FOO=1 rm f", 0, "2 a=1"),
            // nice -NUM, a separate value
            ("nice -10 rm x", 0, "2 o=-10"),
            ("nice -n 10 rm x", 0, "3 o=-n@2"),
            ("nice --adjustment=5 rm x", 0, "2 o=--adjustment=5"),
            ("nice --adjustment 5 rm x", 0, "2 o=--adjustment ; 3 o=--adjustment@2"),
            // timeout: DURATION positional, abbreviations, -f and -p (the v1 gaps)
            ("timeout 5 pkill x", 0, "2 p=1"),
            ("timeout -s KILL 5 pkill x", 0, "4 o=-s@2 p=3"),
            ("timeout --signal=KILL 5 pkill x", 0, "3 o=--signal=KILL p=2"),
            ("timeout --sig KILL 5 pkill x", 0, "4 o=--signal@2 p=3"),
            ("timeout --kill-a 3 5 cmd", 0, "4 o=--kill-after@2 p=3"),
            ("timeout -f 5 pkill x", 0, "3 o=-f p=2"),
            ("timeout -p 5 pkill x", 0, "3 o=-p p=2"),
            ("timeout 5 >/dev/null cmd", 0, "3 p=1"),
            // an unsure option forks; known required operands keep a single reading
            ("timeout --x 5 cmd", 0, "3 o=--x p=2 ; 4 o=--x@2 p=3"),
            ("timeout --x", 0, "2 o=--x"),
            ("timeout --a --b cmd x", 0, "4 o=--a,--b p=3 ; 5 o=--a,--b@3 p=4 ; 4 o=--a@2 p=3"),
            ("sudo -r admin rm x", 0, "2 o=-r ; 3 o=-r@2"),
            ("sudo -radmin rm x", 0, "2 o=-r=admin"),
            ("sudo -Z rm x", 0, "2 o=-Z ; 3 o=-Z@2"),
            ("sudo --role admin rm x", 0, "2 o=--role ; 3 o=--role@2"),
            ("time -f x cmd", 0, "2 o=-f ; 3 o=-f@2"),
            ("time -p cmd", 0, "2 o=-p"),
            // a missing final value: no command
            ("sudo -u", 0, "2 o=-u"),
            ("sudo", 0, ""),
            // the cap: four readings are in range, the fifth fork sets overflow
            ("timeout --a --b --c cmd", 0, "5 o=--a,--b,--c p=4 ; 5 o=--a,--b,--c@4 ; 5 o=--a,--b@3 p=4 ; 5 o=--a@2,--c p=4 !"),
            // env: a bare `-` and every long option are unsure; -i, -u and -S are known
            ("env - git push", 0, "2 o=- ; 3 o=-@2"),
            ("env -i A=1 git push", 0, "3 o=-i a=2"),
            ("env -u X git push -f", 0, "3 o=-u@2"),
            ("env \"-u\" X git push -f", 0, "3 o=-u@2"),
            ("env -S 'git push'", 0, "3 o=-S@2 s='git push'"),
            ("env -S'git push -f'", 0, "2 o=-S=git push -f s=git push -f"),
            ("env --unset X git", 0, "2 o=--unset ; 3 o=--unset@2"),
            ("env -- A=1 cmd", 0, "3 a=2"),
            // flock: -c, -nc, --command, --command=, --comm, and the split options after the file
            ("flock /tmp/l -c 'git push'", 0, "4 o=-c@3 p=1 s='git push'"),
            ("flock -n /tmp/l -c 'git push'", 0, "5 o=-n,-c@4 p=2 s='git push'"),
            ("flock -nc 'git push' /tmp/l", 0, "4 o=-n,-c@2 p=3 s='git push'"),
            ("flock --command 'git push' /tmp/l", 0, "4 o=--command@2 p=3 s='git push'"),
            ("flock --command=true /tmp/l", 0, "3 o=--command=true p=2 s=true"),
            ("flock --comm 'git push' /tmp/l", 0, "4 o=--command@2 p=3 s='git push'"),
            ("flock /tmp/l --command 'git push'", 0, "4 o=--command@3 p=1 s='git push'"),
            ("flock /tmp/l --command=true", 0, "3 o=--command=true p=1 s=true"),
            ("flock /tmp/l --comm 'git push'", 0, "4 o=--command@3 p=1 s='git push'"),
            ("flock -w 5 /tmp/l git push", 0, "4 o=-w@2 p=3"),
            ("flock -F /tmp/l git push", 0, "3 o=-F p=2 ; 4 o=-F@2 p=3"),
            // xargs replacement options, lockf, exec, command, taskpolicy
            ("xargs -I{} rm {}", 0, "2 o=-I={} r={}"),
            ("xargs -I X rm X", 0, "3 o=-I@2 r=X"),
            ("xargs -n1 -t rm", 0, "3 o=-n=1,-t"),
            ("xargs --max-args 1 rm", 0, "3 o=--max-args@2"),
            ("xargs -i rm {}", 0, "2 o=-i ; 3 o=-i@2"),
            ("lockf -t 5 /tmp/f cmd", 0, "4 o=-t@2 p=3"),
            ("exec -a name cmd", 0, "3 o=-a@2"),
            ("command -v git", 0, "2 o=-v"),
            ("taskpolicy -c utility cmd", 0, "3 o=-c@2"),
            ("nohup -- git push", 0, "2"),
            // nested wrappers chain, a wrapper with no row skips dash words, a wrapper in the middle of the words
            ("sudo env -u X nice -n 5 rm x", 0, "7 o=-u@3,-n@6 c=sudo>env>nice"),
            ("timeout 5 sudo -u x rm", 0, "5 o=-u@4 p=1 c=timeout>sudo"),
            ("foo -x bar baz", 0, "2"),
            ("git push; sudo -u bob rm", 2, "5 o=-u@4"),
            // a redirection between an option and its value: the value is the next real word (original indexes kept)
            ("sudo -u > /tmp/x bob rm f", 0, "5 o=-u@4"),
            ("sudo -u 2>&1 bob rm f", 0, "4 o=-u@3"),
            ("sudo --user > /tmp/x bob rm f", 0, "5 o=--user@4"),
            ("sudo -r > /tmp/x admin rm x", 0, "4 o=-r ; 5 o=-r@4"),
            ("sudo -u > /tmp/x", 0, "4 o=-u"),
            ("timeout -s > /tmp/x KILL 5 cmd", 0, "6 o=-s@4 p=5"),
            // a quoted or escaped `>` is a literal word, not a redirection
            ("sudo '>' rm x", 0, "1"),
            ("sudo \">/tmp/x\" rm x", 0, "1"),
            ("sudo \\> rm x", 0, "1"),
            ("sudo -u '>' rm f", 0, "3 o=-u@2"),
            ("timeout 5 '>' x", 0, "2 p=1"),
            ("timeout 5 \\> x", 0, "2 p=1"),
            // env --split-string keeps its payload in `splits`, attached or separate (and abbreviated); the -S forms too
            ("env --split-string 'git push'", 0, "3 o=--split-string@2 s='git push'"),
            ("env --split-string='git push -f'", 0, "2 o=--split-string=git push -f s=git push -f"),
            ("env --split 'git push'", 0, "3 o=--split-string@2 s='git push'"),
            ("env -iS 'git push'", 0, "3 o=-i,-S@2 s='git push'"),
            // names fold ASCII only: a Kelvin sign (U+212A) is not a K, for the outer and for a nested wrapper
            ("loc\u{212A}f lockfile echo", 0, "1"),
            ("sudo loc\u{212A}f lockfile echo", 0, "1"),
            // pending forks are bounded before they are explored: the fifth nested fork (cap 4) overflows with no reading
            ("timeout --a --b --c --d --e cmd", 0, " !"),
        ];
        let grammar = crate::capcore::wrapper_grammar();
        assert_eq!(grammar.max_cands, 4);
        let parse = |g: &crate::dispatch::shellwords::Grammar, cmd: &str, i: usize| {
            let w = wg_words(cmd);
            let ws: Vec<Word> = w.iter().map(|(t, r)| Word { text: t, raw: r }).collect();
            wg_json(&wrapper_option_end_with(&ws, i, g, None, false, &[], true))
        };
        let rust: Vec<Value> = rows.iter().map(|(c, i, _)| parse(&grammar, c, *i)).collect();
        let js_rows: Vec<Value> = rows
            .iter()
            .map(|(c, i, _)| {
                let w = wg_words(c);
                json!({"words": w.iter().map(|x| &x.0).collect::<Vec<_>>(), "raws": w.iter().map(|x| &x.1).collect::<Vec<_>>(), "i": i, "denyOptional": true})
            })
            .collect();
        let js = crate::script::call_fn("command", "wrapperGrammarCases", &json!({"rows": js_rows})).expect("wrapperGrammarCases answered");
        for (n, (cmd, _, want)) in rows.iter().enumerate() {
            assert_eq!(wg_sum(&rust[n]), *want, "rust: {cmd}");
            assert_eq!(js[n], rust[n], "the script and Rust read `{cmd}` differently");
        }
    }

    /// An exact name beats a prefix, an ambiguous prefix is unsure, a prefix shorter than `abbrev_min` is unknown, the cap is the
    /// table's: all on a table of the test's own, given to both parsers.
    #[test]
    fn the_wrapper_option_grammar_prefers_an_exact_name_and_forks_on_an_ambiguous_prefix() {
        use crate::dispatch::shellwords::{Grammar, Word, WrapperRow, wrapper_option_end};
        crate::defaults::init().unwrap();
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let row = WrapperRow {
            long_flag: names(&["v", "verbose", "version"]),
            long_req: names(&["value", "😀value"]),
            abbrev: true,
            abbrev_min: 2,
            ..WrapperRow::default()
        };
        let g = Grammar { rows: [("tool".to_string(), row)].into(), max_cands: 2, max_depth: 8 };
        let table = json!({"tool": {
            "short_flag": "", "short_req": "", "short_opt": "", "short_split": "", "short_amb": "",
            "long_flag": ["v", "verbose", "version"], "long_req": ["value", "😀value"], "long_opt": [], "long_split": [], "long_amb": [],
            "positional": 0, "assign": false, "num_opt": false, "abbrev": true, "abbrev_min": 2, "post_split": [], "repl": [], "repl_default": "", "dash_alone": ""
        }});
        // (command line, readings)
        let rows: &[(&str, &str)] = &[
            ("tool --v x", "2 o=--v"),
            ("tool --verb x", "2 o=--verbose"),
            ("tool --😀 x", "2 o=--😀 ; 3 o=--😀@2"),
            ("tool --😀v x", "3 o=--😀value@2"),
            ("tool --val x", "3 o=--value@2"),
            ("tool --ver x", "2 o=--ver ; 3 o=--ver@2"),
            ("tool --va=1 x", "2 o=--value=1"),
            ("tool --ve --ver x", "3 o=--ve,--ver ; 4 o=--ve,--ver@3 !"),
        ];
        let rust: Vec<Value> = rows
            .iter()
            .map(|(c, _)| {
                let w = wg_words(c);
                let ws: Vec<Word> = w.iter().map(|(t, r)| Word { text: t, raw: r }).collect();
                wg_json(&wrapper_option_end(&ws, 0, &g))
            })
            .collect();
        let js_rows: Vec<Value> = rows
            .iter()
            .map(|(c, _)| {
                let w = wg_words(c);
                json!({"words": w.iter().map(|x| &x.0).collect::<Vec<_>>(), "raws": w.iter().map(|x| &x.1).collect::<Vec<_>>(), "i": 0})
            })
            .collect();
        let js =
            crate::script::call_fn("command", "wrapperGrammarCases", &json!({"rows": js_rows, "grammar": table, "max": 2, "maxDepth": 8})).expect("answered");
        for (n, (cmd, want)) in rows.iter().enumerate() {
            assert_eq!(wg_sum(&rust[n]), *want, "rust: {cmd}");
            assert_eq!(js[n], rust[n], "the script and Rust read `{cmd}` differently");
        }
    }

    #[test]
    fn the_wrapper_option_grammar_keeps_split_payloads_and_their_trailing_argv_at_the_site_boundary() {
        use crate::dispatch::shellwords::{Word, wrapper_option_end_in};
        crate::defaults::init().unwrap();
        let grammar = crate::capcore::wrapper_grammar();
        let names: Vec<String> = grammar.rows.keys().cloned().collect();
        let append: Vec<String> = crate::defaults::list("shell.wrapper_split_append").iter().map(|name| name.to_string()).collect();
        let rows = [
            ("xargs -i rm {}", "2 o=-i r={}"),
            ("xargs -i X rm X", "2 o=-i r={}"),
            ("xargs -iX rm X", "2 o=-i=X r=X"),
            ("xargs --replace rm {}", "2 o=--replace r={}"),
            ("xargs --replace X rm X", "2 o=--replace r={}"),
            ("xargs --replace=X rm X", "2 o=--replace=X r=X"),
            ("env -S 'git' status", "3 o=-S@2 s='git'"),
            ("env -S 'git' > /tmp/out status", "5 o=-S@2 s='git'"),
            ("env -S 'git' 2>/tmp/err status", "4 o=-S@2 s='git'"),
            ("env -S 'git' > /tmp/out", "5 o=-S@2 s='git'"),
            ("env -S 'git' > /tmp/a 2> /tmp/b status", "7 o=-S@2 s='git'"),
            ("env -S 'git' >/tmp/a 2>/tmp/b <in status", "6 o=-S@2 s='git'"),
            ("env -S 'git' &> /tmp/out status", "5 o=-S@2 s='git'"),
            ("env -S 'git' &>/tmp/out status", "4 o=-S@2 s='git'"),
            ("env -S 'git' 2> /tmp/err status", "5 o=-S@2 s='git'"),
            ("env -S 'git' >", "5 o=-S@2 s='git'"),
            ("env -S 'git' '>' status", "3 o=-S@2 s='git'"),
            ("env -S 'printf' sudo -u bob", "3 o=-S@2 s='printf'"),
            ("env -S 'printf' -u bob", "3 o=-S@2 s='printf'"),
            ("sudo env -S 'git status' --short", "4 o=-S@3 s='git status' c=sudo>env"),
            ("flock -c 'git status' /tmp/l sudo -u bob", "4 o=-c@2 p=3 s='git status'"),
            ("flock /tmp/l -c 'git status' sudo -u bob", "4 o=-c@3 p=1 s='git status'"),
        ];
        let rust: Vec<Value> = rows
            .iter()
            .map(|(command, _)| {
                let words = wg_words(command);
                let words: Vec<Word> = words.iter().map(|(text, raw)| Word { text, raw }).collect();
                wg_json(&wrapper_option_end_in(&words, 0, &grammar, Some(&names), true, &append))
            })
            .collect();
        let js_rows: Vec<Value> = rows.iter().map(|(command, _)| {
            let words = wg_words(command);
            json!({"words": words.iter().map(|w| &w.0).collect::<Vec<_>>(), "raws": words.iter().map(|w| &w.1).collect::<Vec<_>>(), "i": 0, "wrappers": names, "stopAtSplit": true})
        }).collect();
        let js = crate::script::call_fn("command", "wrapperGrammarCases", &json!({"rows": js_rows})).expect("answered");
        for (i, (command, want)) in rows.iter().enumerate() {
            assert_eq!(wg_sum(&rust[i]), *want, "rust: {command}");
            assert_eq!(js[i], rust[i], "the script and Rust read `{command}` differently");
        }
    }

    #[test]
    fn an_if_body_keeps_the_privileged_command_capacity_hold() {
        crate::defaults::init().unwrap();
        let env = crate::reqenv::RequestEnv::from(std::collections::BTreeMap::from([
            ("HOME".to_string(), "/nonexistent-home".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]));
        let command = "if true; then sudo touch x; fi";
        let decision = crate::capcore::capacity_decide_in(&json!({"tool_name": "Bash", "tool_input": {"command": command}}), &env);
        assert!(decision.rule.is_some(), "{command}");
        assert_eq!(decision.via, Some("wrapper_unsure"));
    }

    #[test]
    fn the_wrapper_option_grammar_keeps_control_prefixes_out_of_wrapper_read_checks() {
        crate::defaults::init().unwrap();
        let env = crate::reqenv::RequestEnv::from(std::collections::BTreeMap::from([
            ("HOME".to_string(), "/nonexistent-home".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]));
        let decide = |command: &str| crate::capcore::capacity_decide_in(&json!({"tool_name": "Bash", "tool_input": {"command": command}}), &env);
        for command in ["for f in a b; do echo $f; done", "if true; then ls; fi", "if true; then zzalias920; fi", "case x in x) echo x;; esac"] {
            assert!(decide(command).rule.is_none(), "control syntax: {command}");
        }
        for command in [
            "if true; then sudo touch x; fi",
            "for f in a b; do sudo touch x; done",
            "while true; do sudo --a --b --c --d ls; done",
            "while true; do sudo touch x; done",
            "case x in x) sudo touch x;; esac",
            "case x in a|x)sudo touch x;; esac",
            "case x in a) echo a;; x) sudo touch x;; esac",
            "case x in x) case y in y) sudo touch x;; esac;; esac",
        ] {
            let got = decide(command);
            assert!(got.rule.is_some(), "wrapped command: {command}");
            assert_eq!(got.via, Some("wrapper_unsure"), "{command}");
        }
    }

    #[test]
    fn the_wrapper_option_grammar_capacity_requires_every_command_reading_to_be_read_only() {
        crate::defaults::init().unwrap();
        let env = crate::reqenv::RequestEnv::from(std::collections::BTreeMap::from([
            ("HOME".to_string(), "/nonexistent-home".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]));
        let decide = |command: &str| crate::capcore::capacity_decide_in(&json!({"tool_name": "Bash", "tool_input": {"command": command}}), &env);
        for command in [
            "sudo '-u' bob ls",
            "sudo --mystery ls echo",
            "env -S 'git status'",
            "env -S 'touch x'",
            "env -S 'touch' x",
            "flock -c 'touch x' /tmp/l",
            "env -S 'git' status",
            "env -S 'git status' --short",
            "env -S 'git log' --output=/tmp/x",
            "env -S 'printf' sudo -u bob",
            "env -S 'sudo' -u bob ls",
            "flock -c 'git status' /tmp/l",
            "flock /tmp/l -c 'git status'",
            "flock /tmp/l -c 'sudo ls; echo x'",
            "echo \"$(sudo ls)\"",
            "echo '$(sudo touch x)'",
            "echo 'sudo touch x'",
        ] {
            assert!(decide(command).rule.is_none(), "read: {command}");
        }
        for command in [
            "sudo --mystery ls touch x",
            "sudo -u",
            "sudo --a --b --c --d ls",
            "sudo touch x",
            "env -S 'sudo' -u bob touch x",
            "flock /tmp/l -c 'sudo ls; touch x'",
            "flock /tmp/l -c 'sudo ls | touch x'",
            "echo \"$(sudo touch x)\"",
            "echo \"`sudo touch x`\"",
            "env -S \"echo '\"",
        ] {
            let got = decide(command);
            assert!(got.rule.is_some(), "hold: {command}");
            assert_eq!(got.via, Some("wrapper_unsure"), "{command}");
        }
    }

    #[test]
    fn clean_split_wrapper_tails_keep_the_inner_capacity_verdict() {
        crate::defaults::init().unwrap();
        let env = crate::reqenv::RequestEnv::from(std::collections::BTreeMap::from([
            ("HOME".to_string(), "/nonexistent-home".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]));
        let decide = |command: &str| crate::capcore::capacity_decide_in(&json!({"tool_name": "Bash", "tool_input": {"command": command}}), &env);
        let pairs = [("touch x", "env -S 'touch' x"), ("git log --output=/tmp/x", "env -S 'git log' --output=/tmp/x")];
        let results: Vec<_> = pairs
            .into_iter()
            .map(|(inner, wrapped)| {
                let direct = decide(inner);
                let split = decide(wrapped);
                println!("capacity {inner:?}: rule={:?} via={:?}; {wrapped:?}: rule={:?} via={:?}", direct.rule, direct.via, split.rule, split.via);
                (inner, wrapped, direct.rule.is_none(), split.rule.is_none())
            })
            .collect();
        for (inner, wrapped, direct, split) in results {
            assert_eq!(direct, split, "{wrapped} must inherit {inner}");
        }
    }

    #[test]
    fn privileged_wrapper_readings_remain_capacity_holds() {
        crate::defaults::init().unwrap();
        let env = crate::reqenv::RequestEnv::from(std::collections::BTreeMap::from([
            ("HOME".to_string(), "/nonexistent-home".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]));
        for command in ["sudo rm -rf x", "sudo --mystery ls touch x", "env -S 'sudo' -u bob touch x", "doas touch x", "timeout 5 sudo touch x", "sudo touch x"]
        {
            let decision = crate::capcore::capacity_decide_in(&json!({"tool_name": "Bash", "tool_input": {"command": command}}), &env);
            assert!(decision.rule.is_some(), "privileged capacity hold: {command}");
        }
    }

    #[test]
    fn the_wrapper_option_grammar_split_scripts_use_the_existing_content_reader() {
        crate::defaults::init().unwrap();
        let env = crate::reqenv::RequestEnv::from(std::collections::BTreeMap::from([
            ("HOME".to_string(), "/nonexistent-home".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ]));
        let fixtures = crate::repo::root().join("tests/fixtures/capacity_scripts");
        let decide = |command: &str| crate::capcore::capacity_decide_in(&json!({"tool_name": "Bash", "tool_input": {"command": command}}), &env);
        let clean = fixtures.join("clean.sh");
        for command in
            [format!("cd '{}' && env -S ./clean.sh", fixtures.display()), format!("env -S '{}'", clean.display()), format!("env -S 'bash {}'", clean.display())]
        {
            assert!(decide(&command).rule.is_none(), "readable script: {command}");
        }
        for command in [
            format!("env -S '{}'", fixtures.join("push.sh").display()),
            format!("env -S '{}'", fixtures.join("missing-wrapper-script.sh").display()),
            "env -S './$WRAPPER_SCRIPT'".to_string(),
            format!("env -S '{}; touch x'", clean.display()),
        ] {
            assert!(decide(&command).rule.is_some(), "unsafe or unresolved script: {command}");
        }
    }

    /// An overlay table of the test's own, given to both parsers: colliding post-operand prefixes are neither absent nor one option
    /// (overflow), the replacement fallback is the row's `repl_default`, a chain deeper than `max_depth` overflows, and the pending
    /// forks are bounded by the cap before they are explored.
    #[test]
    fn the_wrapper_option_grammar_follows_an_overlay_table_for_post_operand_prefixes_the_replacement_fallback_and_the_bounds() {
        use crate::dispatch::shellwords::{Grammar, Word, WrapperRow, wrapper_option_end};
        crate::defaults::init().unwrap();
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let tool = WrapperRow {
            long_split: names(&["command", "commit"]),
            long_req: names(&["rep"]),
            long_flag: names(&["éclair"]),
            positional: 1,
            abbrev: true,
            abbrev_min: 2,
            post_split: names(&["command", "commit"]),
            repl: names(&["rep"]),
            repl_default: "@@".to_string(),
            ..WrapperRow::default()
        };
        let w = WrapperRow { ..WrapperRow::default() };
        let g = Grammar { rows: [("tool".to_string(), tool), ("w".to_string(), w)].into(), max_cands: 2, max_depth: 2 };
        let empty = |extra: Value| {
            let mut r = json!({
                "short_flag": "", "short_req": "", "short_opt": "", "short_split": "", "short_amb": "",
                "long_flag": [], "long_req": [], "long_opt": [], "long_split": [], "long_amb": [],
                "positional": 0, "assign": false, "num_opt": false, "abbrev": false, "abbrev_min": 0, "post_split": [], "repl": [], "repl_default": "", "dash_alone": ""
            });
            for (k, v) in extra.as_object().unwrap() {
                r[k] = v.clone();
            }
            r
        };
        let table = json!({
            "tool": empty(json!({"long_split": ["command", "commit"], "long_req": ["rep"], "long_flag": ["éclair"], "positional": 1, "abbrev": true, "abbrev_min": 2, "post_split": ["command", "commit"], "repl": ["rep"], "repl_default": "@@"})),
            "w": empty(json!({}))
        });
        // (command line, readings)
        let rows: &[(&str, &str)] = &[
            // `--com` is a prefix of both split options: not absent (the word is not the command) and not one option
            ("tool f --com x", " !"),
            ("tool f --zzz x", "2 p=1"),
            ("tool f --comma x", "4 o=--command@3 p=1 s=x"),
            ("tool f --commi=x y", "3 o=--commit=x p=1 s=x"),
            // abbrev_min counts code points in both parsers: `é` is one letter (two UTF-8 bytes, one UTF-16 unit), so it is under 2; `éc` is two
            ("tool --é x", "3 o=--é p=2 ; 3 o=--é@2"),
            ("tool --éc x", "3 o=--éclair p=2"),
            // the replacement fallback comes from the row
            ("tool --rep= x", "3 o=--rep= p=2 r=@@"),
            ("tool --rep v x", "4 o=--rep@2 p=3 r=v"),
            // a chain past max_depth (2) overflows; a chain of two is in range
            ("w w x", "2 c=w>w"),
            ("w w w x", " !"),
            // the third unsure option would be a third pending fork under the cap of 2: the parse stops before exploring it
            ("tool --a --b --c x", " !"),
            ("tool --a --b x", "4 o=--a,--b p=3 ; 4 o=--a,--b@3 !"),
        ];
        let rust: Vec<Value> = rows
            .iter()
            .map(|(c, _)| {
                let ws = wg_words(c);
                let ws: Vec<Word> = ws.iter().map(|(t, r)| Word { text: t, raw: r }).collect();
                wg_json(&wrapper_option_end(&ws, 0, &g))
            })
            .collect();
        let js_rows: Vec<Value> = rows
            .iter()
            .map(|(c, _)| {
                let w = wg_words(c);
                json!({"words": w.iter().map(|x| &x.0).collect::<Vec<_>>(), "raws": w.iter().map(|x| &x.1).collect::<Vec<_>>(), "i": 0})
            })
            .collect();
        let js =
            crate::script::call_fn("command", "wrapperGrammarCases", &json!({"rows": js_rows, "grammar": table, "max": 2, "maxDepth": 2})).expect("answered");
        for (n, (cmd, want)) in rows.iter().enumerate() {
            assert_eq!(wg_sum(&rust[n]), *want, "rust: {cmd}");
            assert_eq!(js[n], rust[n], "the script and Rust read `{cmd}` differently");
        }
    }
}
