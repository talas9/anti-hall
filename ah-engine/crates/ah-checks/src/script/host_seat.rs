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
//! | `harnessInfo()` | the harness serving this request `{name, tie, isChild, role, identity, guards}` (read-only: no op runs, #1106) |
//! | `harnessInWorkspace(path)` | whether `path` lies inside a child workspace of the serving harness |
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

/// `harnessInfo`: the request's harness (read-only; a daemon-side registry read, no process).
fn harness_info() -> rquickjs::Result<String> {
    with_settings(|st| {
        let r = crate::harness::detect::for_request_current(&st.env);
        json!({"name": r.name, "tie": r.tie, "isChild": r.is_child, "role": r.role(), "identity": r.identity, "guards": r.guards}).to_string()
    })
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
    h.set("harnessInfo", Function::new(c.clone(), || harness_info())?)?;
    h.set(
        "harnessInWorkspace",
        Function::new(c.clone(), |path: String| -> rquickjs::Result<bool> { with_settings(|st| crate::harness::detect::for_request_current(&st.env).in_workspace(&path)) })?,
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
}
