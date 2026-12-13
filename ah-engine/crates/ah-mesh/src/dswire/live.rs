//! [`LiveState`] over the realtime state: the facts the DevSwarm action layer re-reads right before it acts. The workspace
//! state (`devswarm_rt`) says WHICH workspaces to look at; every fact the decision depends on is read again from its source
//! (the app database, git, the descriptors, the mesh summary) at the moment of the call, never from the snapshot.
use super::facts::{self, Desc, Git};
use crate::defaults;
use crate::devswarm_rt::reconcile::Rt;
use crate::devswarm_rt::sources::{self, AppBuilder, AppRead, FsProbe, Probe};
use crate::devswarm_rt::state::{Activity, Lifecycle};
use crate::dsact::live::LiveState;
use crate::dsact::runner::Runner;
use crate::meshw::idlock::devswarm_root;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The live state of one run.
pub struct RtLive<'a> {
    /// The realtime state service.
    pub rt: &'a Rt,
    /// The home directory.
    pub home: PathBuf,
    /// Runs git.
    pub runner: &'a dyn Runner,
    /// The engine state directory (the poke record lives there).
    pub state_dir: PathBuf,
    /// The request environment (the settings tiers the actions obey).
    pub env: crate::reqenv::RequestEnv,
    /// The clock, epoch ms.
    pub now: i64,
}

/// Whether the reader treats builder `b` as a Primary (an unknown type reads as one, so it is never archived or deleted).
pub fn is_primary(b: &AppBuilder) -> bool {
    // Node falls back to a checkout identity probe when the column is absent; the engine does not port it, so an unknown type
    // reads as primary (never archived, never deleted)
    b.builder_type.as_deref().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).is_none_or(|t| t == "primary")
}

fn archived_flags(b: &AppBuilder) -> bool {
    b.active == Some(false) && b.hidden == Some(true)
}

impl RtLive<'_> {
    fn app(&self) -> Option<AppRead> {
        self.rt.detection().app_db.as_deref().and_then(sources::read_app)
    }

    fn git(&self) -> Git<'_> {
        Git { runner: self.runner }
    }

    /// `builders.lastSelectedAt` of `id`: `None` when the column does not exist, `Some(None)` when it holds nothing.
    fn last_selected(&self, id: &str) -> Option<Option<Value>> {
        let file = self.rt.detection().app_db.as_deref()?.to_str()?;
        let conn = crate::meshw::appdb::open(file)?;
        let src = crate::meshw::appdb::source("mesh_write.app_src_builders")?;
        let have = crate::harness::sql::table_columns(&conn, &src.table).ok()?;
        // the seam's SELECT of that one field, keyed by the id (`None` when the app has no such column)
        let col = defaults::text("devswarm_wire.col_last_selected");
        let pk = crate::harness::sql::pick(&src, &[col], &have, &[(defaults::text("mesh_write.app_col_id"), crate::harness::sql::Cmp::Eq)])?;
        let binds: Vec<&str> = pk.binds.iter().map(String::as_str).chain(std::iter::once(id)).collect();
        let raw: Option<String> =
            conn.query_row(&pk.sql, rusqlite::params_from_iter(binds.iter()), |r| r.get::<_, Option<String>>(0)).ok().flatten().filter(|s| !s.is_empty());
        Some(raw.map(|s| sources::parse_iso_ms(&s).map_or(Value::String(s), |ms| json!(ms))))
    }

    fn primary_cwd(app: &AppRead, repo: &Option<String>) -> Option<String> {
        app.builders
            .iter()
            .find(|p| {
                is_primary(p) && p.builder_type.is_some() && (repo.is_none() || p.repo == *repo) && p.worktree.as_deref().is_some_and(|w| Path::new(w).exists())
            })
            .and_then(|p| p.worktree.clone())
    }

    /// Where a poke to `b` must run: the worktree of its parent workspace (`message-child` names the sender by the working directory
    /// and refuses a target that is not its child), else the repository's primary worktree.
    fn parent_cwd(app: &AppRead, b: &AppBuilder) -> Option<String> {
        let exists = |w: &Option<String>| w.as_deref().is_some_and(|w| Path::new(w).exists());
        b.parent
            .as_deref()
            .and_then(|pid| app.builders.iter().find(|p| p.id == pid))
            .filter(|p| exists(&p.worktree))
            .and_then(|p| p.worktree.clone())
            .or_else(|| Self::primary_cwd(app, &b.repo))
    }

    fn auto_archive_facts(&self, app: &AppRead, b: &AppBuilder, fresh: bool) -> Value {
        let _site = sources::at_site(if fresh { "facts_fresh" } else { "facts" });
        let descs = facts::descriptors(&self.home);
        let mine = facts::descs_of(&descs, b);
        let mut ids = vec![b.id.clone()];
        ids.extend(mine.iter().map(|d| d.id.clone()).filter(|i| *i != b.id));
        let wt = b.worktree.clone().or_else(|| mine.first().map(|d| d.worktree.clone())).unwrap_or_default();
        let repo_key = facts::repo_key(&wt);
        let summary = repo_key.as_deref().and_then(|k| facts::summary(&self.home, k));
        let git = self.git();
        let head = git.head(&wt);
        let done = facts::done_fact(summary.as_ref(), &ids, head.as_deref());
        let verified = ids.iter().find_map(|i| {
            let w = summary.as_ref()?.pointer(&format!("/workspaces/{i}"))?;
            (w.pointer("/gates/merged") == Some(&Value::Bool(true)) && w.get("mergedVerified") == Some(&Value::Bool(true)))
                .then(|| w.get("mergedVerifiedHead").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string))
                .flatten()
        });
        let merged = self.merged_fact(app, b, &wt, head.as_deref(), done["boundToHead"] == json!(true) && done["done"] == json!(true), verified.as_deref());
        let (clean, why) = if fresh { git.clean_now(&wt) } else { git.clean(&wt) };
        let probe =
            FsProbe::new(&self.home, self.now).with_provenance(crate::meshw::union::provenance_of(&crate::checks::git::util::Settings::from_env(&self.env)));
        // Node's real-work clock never reads earlier than the newest inbound message or the last commit: both floor it here, and a
        // clock that cannot be floored (the store cannot be read) or a turn that cannot be shown finished holds the workspace
        let mut act = facts::activity_ms(&self.home, &probe, b, &mine);
        let commit = crate::dssup::liveness::worktree_activity(self.runner, &wt).map(|ms| ms as i64);
        let inbound = facts::last_inbound_ms(&self.home, repo_key.as_deref(), &ids);
        act = [act, commit, inbound.map(|t| t as i64)].into_iter().flatten().max();
        let uncertain = inbound.is_none() || facts::idle_uncertain(&self.home, &mine);
        if uncertain {
            crate::discard::note("devswarm_idle_uncertain", &defaults::render("devswarm_wire.msg_idle_uncertain", &[("id", &b.id)]));
        }
        let last = self.last_selected(&b.id);
        // the newest inbound message and the commit time are floors under the idle clock, as in Node's real-work rule; the legacy
        // rule has neither, so they are not applied here (they could only make the workspace look less idle than Node does)
        json!({
            "id": b.id, "label": b.label, "branch": b.branch, "worktreePath": wt, "primaryCwd": Self::primary_cwd(app, &b.repo),
            "isPrimary": is_primary(b), "hasSummary": summary.is_some(), "done": done, "merged": merged,
            "clean": clean, "cleanReason": why, "unread": facts::unread_fact(&self.home, repo_key.as_deref(), summary.as_ref(), &ids),
            "hasLastSelected": last.is_some(), "lastSelectedAt": last.flatten(), "head": head,
            "idle": {"ts": act, "via": "activity", "openRealTurn": false, "pendingBackground": false, "uncertain": uncertain},
        })
    }

    /// Node's `mergedFact`: the git ancestry proof first, then a merge proof the gate verb recorded at this HEAD, then (only for
    /// a done report bound to this HEAD) a merged PR row.
    fn merged_fact(&self, app: &AppRead, b: &AppBuilder, wt: &str, head: Option<&str>, allow_pr: bool, verified: Option<&str>) -> Value {
        let (mut default_unknown, mut head_s) = (false, head.map(str::to_string));
        if Path::new(wt).exists() {
            if head_s.is_none() {
                head_s = self.git().head(wt);
            }
            if let Some(h) = &head_s {
                let (m, via) = self.git().merge_proof(wt, h);
                match m {
                    Some(true) => return json!({"merged": true, "via": via}),
                    Some(false) => return json!({"merged": false, "via": "git:not-ancestor"}),
                    None => default_unknown = via == "default-branch-unknown",
                }
            }
        }
        if head_s.is_some() && verified == head_s.as_deref() {
            return json!({"merged": true, "via": "gate:merged_verified"});
        }
        if default_unknown {
            return json!({"merged": false, "via": "default-branch-unknown"});
        }
        if !allow_pr {
            return json!({"merged": false, "via": "unproven"});
        }
        let pr = app.prs.as_deref().unwrap_or_default().iter().find(|p| b.pr_id.as_deref() == Some(p.id.as_str()));
        match pr {
            Some(p) if p.state.as_deref().map(str::to_lowercase).as_deref() == Some("merged") => json!({"merged": true, "via": "pr"}),
            Some(p) => json!({"merged": false, "via": format!("pr:{}", p.state.as_deref().unwrap_or_default().to_lowercase())}),
            None => json!({"merged": false, "via": "unproven"}),
        }
    }

    fn found(&self, app: &Option<AppRead>, id: &str) -> Value {
        let Some(app) = app else { return json!({"appReadable": false}) };
        let Some(b) = app.builders.iter().find(|b| b.id == id) else { return json!({"appReadable": true, "found": false}) };
        let wt = b.worktree.clone().unwrap_or_default();
        let (clean, why) = self.git().clean_now(&wt);
        json!({
            "appReadable": true, "found": true, "builderType": b.builder_type, "archived": archived_flags(b), "isPrimary": is_primary(b),
            "cwd": b.worktree, "primaryCwd": Self::primary_cwd(app, &b.repo), "clean": clean, "cleanReason": why,
        })
    }

    /// The poke / escalate facts of a stale workspace (see the decision script's `dsPokeOrEscalate`). A descriptor's command
    /// fields are never run: one only opts the workspace in to the engine's own poke ([`crate::dsact::pokecmd`]); an escalation
    /// runs no command.
    fn nudge_facts(&self, id: &str) -> Option<Value> {
        let desc: Desc = facts::descriptors(&self.home).into_iter().find(|d| d.id == id)?;
        let keys = defaults::raw("devswarm_wire.desc_keys");
        let legacy: Vec<&str> = [(desc.nudge.is_some(), keys.str_field("nudge")), (desc.escalate.is_some(), keys.str_field("escalate"))]
            .into_iter()
            .filter_map(|(on, k)| on.then_some(k))
            .collect();
        crate::dsact::pokecmd::note_legacy(&self.home, id, &legacy, self.now);
        let nudge = desc.nudge.as_ref().and_then(|_| crate::dsact::pokecmd::poke_argv(id));
        let escalate: Option<Vec<String>> = None;
        let st = super::nudges::get(&self.state_dir, id);
        // one cooldown between a poke and the next decision about the workspace: the periodic sweep is shorter than the cooldown,
        // and without this it would escalate a workspace it poked a minute ago (Node's liveness verdict is not `stale` again
        // until its own cooldown has passed)
        let cooldown = crate::dsact::settings::ActSettings::read(&crate::checks::git::util::Settings::from_env(&self.env)).nudge_cooldown_sec * 1000;
        if st.at.is_some_and(|at| self.now - at < cooldown) {
            return None;
        }
        // Every condition is read again NOW from its source, never taken from the snapshot: the workspace is still active (not
        // archived, hidden or closed), not paused, not waiting on CI, and silent on enough sources. The snapshot is consulted only for
        // the CI wait, whose source (the GitHub realtime state) the engine cannot re-read here.
        let _site = sources::at_site("nudge_recheck");
        let app = self.app()?;
        let b = app.builders.iter().find(|b| b.id == id)?;
        let cfg = self.rt.cfg();
        let lifecycle = crate::devswarm_rt::state::lifecycle_of(b);
        let paused = crate::devswarm_rt::state::paused_of(cfg, b, &app, lifecycle);
        let probe =
            FsProbe::new(&self.home, self.now).with_provenance(crate::meshw::union::provenance_of(&crate::checks::git::util::Settings::from_env(&self.env)));
        let hb = probe.heartbeat_ms(id);
        let others = probe.other_activity_ms(id, b.worktree.as_deref());
        let silence = crate::devswarm_rt::state::silence(cfg, hb, &others, self.now);
        let snap_act = self.rt.current().workspaces.get(id).map(|w| w.activity.value);
        let waiting = matches!(snap_act, Some(Activity::WaitingCi | Activity::Done));
        let active = lifecycle == Lifecycle::Active;
        let not_paused = matches!(paused, crate::devswarm_rt::state::Paused::No | crate::devswarm_rt::state::Paused::Unknown);
        let stale = active && not_paused && !waiting && silence.is_some_and(|(s, _)| s);
        Some(json!({
            "id": id, "status": if st.escalated { "escalated" } else if stale { "stale" } else { "alive" },
            "nudgeAttempts": st.attempts, "nudgedAt": st.at, "nudgeArgv": nudge, "escalateArgv": escalate,
            "parentCwd": Self::parent_cwd(&app, b),
            "inputs": {
                "lifecycle_active": active, "paused": !not_paused, "waiting_ci_or_done": waiting,
                "heartbeat_ms": hb, "other_activity_ms": others, "last_activity_ms": silence.map(|(_, t)| t),
                "silent": silence.map(|(s, _)| s), "stall_ms": cfg.stall_ms, "require_quiet_sources": cfg.require_quiet,
                "attempts": st.attempts, "last_nudge_ms": st.at, "now_ms": self.now,
            },
        }))
    }

    fn prune_row(&self, app: &AppRead, b: &AppBuilder, days: u64) -> Value {
        let id = b.id.clone();
        let since = archived_since(&self.home, &id);
        let age = since.map(|t| (self.now - t) / defaults::num("devswarm_wire.day_ms") as i64);
        let mut blockers: Vec<String> = Vec::new();
        match age {
            None => blockers.push("archive-age-unknown".into()),
            Some(a) if (a as u64) < days || a < 0 => blockers.push(format!("younger-than-{days}d")),
            _ => {}
        }
        if is_primary(b) {
            blockers.push("primary".into());
        }
        let wt = b.worktree.clone().unwrap_or_default();
        let git = self.git();
        let head = git.head(&wt);
        let repo_key = facts::repo_key(&wt);
        let summary = repo_key.as_deref().and_then(|k| facts::summary(&self.home, k));
        let merged = match &head {
            Some(h) => self.merged_fact(app, b, &wt, Some(h), false, None),
            None => json!({"merged": false, "via": "unproven"}),
        };
        if merged["merged"] != json!(true) {
            blockers.push(format!("not-merged({})", merged["via"].as_str().unwrap_or_default()));
        }
        let (clean, why) = git.clean_now(&wt);
        if clean != Some(true) {
            blockers.push(why.unwrap_or("unclean").to_string());
        }
        let un = repo_key
            .as_deref()
            .map(|_| facts::unread_fact(&self.home, repo_key.as_deref(), summary.as_ref(), std::slice::from_ref(&id)))
            .unwrap_or_else(|| json!({"toChild": null, "fromChild": null}));
        let to_child = un["toDirect"].as_f64().zip(un["toBroadcast"].as_f64()).map(|(d, b)| d + b);
        if to_child != Some(0.0) || un["fromChild"].as_u64() != Some(0) {
            blockers.push("unread".into());
        }
        json!({
            "id": id, "label": b.label, "branch": b.branch, "repositoryId": b.repo, "worktreePath": b.worktree,
            "archivedSince": since, "ageDays": age, "merged": merged["merged"], "mergedVia": merged["via"],
            "uncommitted": clean.map(|c| !c), "unread": {"toChild": to_child, "fromChild": un["fromChild"]},
            "eligible": blockers.is_empty(), "blockers": blockers,
        })
    }
}

/// When a workspace was archived, epoch ms: Node's auto-archive log first, else the archived marker's time.
fn archived_since(home: &Path, id: &str) -> Option<i64> {
    let log = home.join(defaults::text("devswarm_wire.archive_log_name"));
    let mut best = None;
    for l in std::fs::read_to_string(log).unwrap_or_default().lines() {
        if let Ok(r) = serde_json::from_str::<Value>(l)
            && r.get("id").and_then(Value::as_str) == Some(id)
            && r.get("ok") == Some(&Value::Bool(true))
            && let Some(t) = r.get("ts").and_then(Value::as_str).and_then(sources::parse_iso_ms)
        {
            best = Some(t);
        }
    }
    best.or_else(|| {
        let p = devswarm_root(home).join(defaults::text("mesh_write.dir_archived")).join(format!("{id}{}", defaults::text("mesh_write.json_suffix")));
        let t = std::fs::metadata(p).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(t.as_millis() as i64)
    })
}

impl RtLive<'_> {
    /// The facts of [`LiveState::facts`]; `fresh` reads the auto-archive workspace's git status from git itself.
    fn facts_with(&self, kind: &str, id: &str, fresh: bool) -> Option<Value> {
        let kinds = defaults::list("devswarm_act.automatic_kinds");
        let owner = defaults::list("devswarm_act.owner_kinds");
        let ([k_auto, k_nudge_a, k_nudge_b, ..], [o_found_a, o_empty_a, o_empty_b, o_found_b, ..]) = (kinds.as_slice(), owner.as_slice()) else {
            return None;
        };
        let app = self.app();
        if kind == *k_auto {
            let app = app?;
            let b = app.builders.iter().find(|b| b.id == id)?;
            return Some(self.auto_archive_facts(&app, b, fresh));
        }
        if kind == defaults::text("devswarm_act.nag_kind") {
            let app = app?;
            let b = app.builders.iter().find(|b| b.id == id)?;
            let mut f = self.auto_archive_facts(&app, b, false);
            let open = b.active == Some(true) && b.hidden == Some(false);
            let lifecycle = json!(if open { "active" } else { "inactive" });
            let pushed = if defaults::list("devswarm_act.nag_done_requires").contains(&"pushed") {
                let wt = f.get("worktreePath").and_then(Value::as_str).unwrap_or_default().to_string();
                Some(json!(f.get("head").and_then(Value::as_str).and_then(|h| self.git().pushed(&wt, h)) == Some(true)))
            } else {
                None
            };
            // the order names the archive, so a checkout the archive refuses is not clean for it (and is not ordered again and again)
            let wt = f.get("worktreePath").and_then(Value::as_str).unwrap_or_default().to_string();
            let refused = f["clean"] == json!(true)
                && f["merged"]["merged"] == json!(true)
                && crate::meshw::archiveverb::refuses(&crate::checks::git::util::Settings::from_env(&self.env), id, &wt);
            if let Some(o) = f.as_object_mut() {
                if refused {
                    o.insert("clean".into(), json!(false));
                    o.insert("cleanReason".into(), json!(defaults::text("workspace.orders_unclosable")));
                }
                o.insert("lifecycle".into(), lifecycle);
                if let Some(p) = pushed {
                    o.insert("pushed".into(), p);
                }
            }
            return Some(f);
        }
        if kind == format!("{}-or-{}", k_nudge_a, k_nudge_b) {
            return self.nudge_facts(id);
        }
        if kind == *o_found_a || kind == *o_found_b {
            return Some(self.found(&app, id));
        }
        if kind == *o_empty_a || kind == *o_empty_b {
            return Some(json!({}));
        }
        None
    }
}

impl LiveState for RtLive<'_> {
    fn present(&self) -> bool {
        self.rt.detection().active() && self.app().is_some()
    }

    fn now_ms(&self) -> i64 {
        self.now
    }

    fn candidates(&self) -> Vec<String> {
        let Some(app) = self.app() else { return Vec::new() };
        let descs = facts::descriptors(&self.home);
        app.builders.iter().filter(|b| b.active == Some(true) && !facts::descs_of(&descs, b).is_empty()).map(|b| b.id.clone()).collect()
    }

    fn stale(&self) -> Vec<String> {
        let snap = self.rt.current();
        snap.workspaces.values().filter(|w| w.activity.value == Activity::Stuck && w.lifecycle.value == Lifecycle::Active).map(|w| w.id.clone()).collect()
    }

    fn facts(&self, kind: &str, id: &str) -> Option<Value> {
        self.facts_with(kind, id, false)
    }
    fn facts_fresh(&self, kind: &str, id: &str) -> Option<Value> {
        self.facts_with(kind, id, true)
    }
    fn archived(&self, id: &str) -> Option<bool> {
        self.app()?.builders.iter().find(|b| b.id == id).map(archived_flags)
    }

    fn post_archive(&self, id: &str) -> Option<Value> {
        let _site = sources::at_site("post_archive");
        let app = self.app()?;
        let b = app.builders.iter().find(|b| b.id == id)?;
        let wt = b.worktree.clone()?;
        let descs = facts::descriptors(&self.home);
        let mine = facts::descs_of(&descs, b);
        let probe =
            FsProbe::new(&self.home, self.now).with_provenance(crate::meshw::union::provenance_of(&crate::checks::git::util::Settings::from_env(&self.env)));
        Some(json!({"head": self.git().head(&wt), "activityMs": facts::activity_ms(&self.home, &probe, b, &mine)}))
    }

    fn prune_rows(&self, days: u64) -> Vec<Value> {
        let Some(app) = self.app() else { return Vec::new() };
        app.builders.iter().filter(|b| archived_flags(b)).map(|b| self.prune_row(&app, b, days)).collect()
    }
}
