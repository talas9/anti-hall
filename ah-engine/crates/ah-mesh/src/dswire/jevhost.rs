//! What the Jev evidence sweep (`jev::sweep`, a lower layer) needs from the mesh layer: the realtime lookup it is handed per
//! sweep, and the [`jev::sweep::Host`](crate::jev::sweep::Host) `init()` installs (mesh store reads, supervision-log events, the
//! plan's `inferred_step`).
use crate::checks::guardkit::ojson::OVal;
use crate::devswarm_rt::state::{Ci, Cfg, Lifecycle, Paused, Snapshot};
use crate::jev::sweep::{Host, Rt};
use crate::meshw::common::Inv;
use std::collections::HashMap;
use std::path::Path;

/// The realtime facts of the workspace `id` (or the one on worktree `wt`) in `snap`, when fresh at `now`.
pub fn rt_of(snap: &Snapshot, id: &str, wt: &str, now: i64) -> Option<Rt> {
    let cfg = Cfg::from_defaults();
    let w = snap.workspaces.get(id).or_else(|| snap.workspaces.values().find(|w| !wt.is_empty() && w.worktree.as_deref() == Some(wt)))?;
    let fresh = |observed: i64| now.saturating_sub(observed) <= cfg.stale_ms;
    let finished = fresh(w.lifecycle.observed_ms) && matches!(w.lifecycle.value, Lifecycle::Archived | Lifecycle::Closed | Lifecycle::Hidden);
    let paused = fresh(w.paused.observed_ms) && matches!(w.paused.value, Paused::Yes(_));
    let pr = w.pr.value.as_ref().filter(|_| fresh(w.pr.observed_ms));
    let ci = pr.and_then(|p| match p.checks {
        Ci::Running => Some((true, "running".to_string())),
        Ci::Passing => Some((false, "passing".to_string())),
        Ci::Failing => Some((false, "failing".to_string())),
        Ci::Unknown => None,
    });
    Some(Rt { finished, paused, ci, pr: pr.and_then(|p| p.number) })
}

fn inv(home: &Path, env: &HashMap<String, String>, now: i64) -> Inv {
    Inv { home: home.to_path_buf(), env: env.clone(), cwd: String::new(), now, stdin: None, write_home: home.to_path_buf(), store_override: None }
}

fn mesh_facts(db: &Path, id: &str, sent: u64) -> Option<(Vec<serde_json::Value>, Vec<serde_json::Value>)> {
    let r = crate::mesh::MeshReader::open(db).ok()?;
    Some((r.sent_by(id, sent).ok()?, r.last_messages(id, 1).ok()?))
}

fn log_event(home: &Path, env: &HashMap<String, String>, now: i64, typ: &str, fields: &[(String, OVal)]) {
    let inv = inv(home, env, now);
    if crate::meshw::plan::log_needs_rotation(&inv) {
        return; // Node rotates the log; the engine only appends
    }
    crate::meshw::plan::record(&inv, typ, fields, now as f64);
}

fn set_inferred_step(home: &Path, env: &HashMap<String, String>, now: i64, key: &str, n: i64) -> bool {
    let wrote = crate::meshw::plan::update_with(&inv(home, env, now), key, |cur| {
        Ok(match cur {
            Some(mut p) if p.get("inferred_step").is_none_or(|v| !matches!(v, OVal::Num(x) if *x == n as f64)) => {
                p.set("inferred_step", OVal::Num(n as f64));
                ((), Some(p))
            }
            _ => ((), None),
        })
    });
    matches!(wrote, Ok(Some((_, Some(_)))))
}

/// The host `init()` hands to `jev::sweep::install_host`.
pub fn host() -> Host {
    Host { mesh_facts, log_event, set_inferred_step }
}
