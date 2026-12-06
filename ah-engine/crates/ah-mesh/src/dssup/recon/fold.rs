//! Slice S6: the mesh fold (`scripts/devswarm-lib/fold.js`): `foldMeshDuplicates`, `foldGroupIntoSurvivor`,
//! `rekeySubdirRegistryRows`, `retireWorktreeDuplicates`, `retireArchivedWorktreeGroup`, `ghostRegistryRows` and
//! `forwardArchivedOrphanUnread`.
//!
//! The fold moves mail between partitions and removes duplicate registry rows, so every decision is witnessed first (see the
//! module header of [`super`]). Per candidate row the order is Node's: forward the unread mail into the survivor (rows are only
//! ever added, and a hash that already exists is ignored), raise the candidate's reader cursors over the forwarded prefix, journal
//! the cursor move, then (unless the candidate has a descriptor) remove the registry row with the conditional delete and leave
//! a redirect file. No message row is deleted or updated: the op vocabulary cannot express it.
//!
//! The engine decides a group from the same evidence Node's function reads; what it cannot decide is handed back whole (nothing
//! planned, nothing written, counted):
//!
//! * the survivor is the freshest live row ([`super::survivor`]: the strict routing liveness, then session-reference integrity, drain
//!   activity, a session-authored heartbeat and recency);
//! * a candidate whose id is its worktree's mesh id (the anchor) stays when its session is live (`isSiblingPartitionLive`), a descriptor
//!   exists or a reader has drained it; a cross-referenced anchor keeps only the unforgeable half (a heartbeat of its own right now);
//! * a candidate partition without floor rows whose cursor has to move is imported first (`Op::ImportCursors`, what `raiseAllLossFree` does
//!   inside its transaction); a session whose working directory git could not classify reads as "keep", as Node's `null` does;
//! * a cursor journal that would roll over waits only when `devswarm_recon.cursor_log_rotation` is switched off (the rotation appends the
//!   older records to the journal's `.1` file and replaces nothing);
//!   `.1` file); a partition message of a type the engine does not model; a deadline.
//!
//! Deferral reasons are the `Defer` texts below; a unit that ends deferred or failed on the real home is reported the same way.
use super::gate::{self, Job, Verdict};
use super::view::{self, Msg, archived_rel, descriptor_rel, exists, heartbeat_rel, retired_rel};
use super::{Hooks, Op, Pre, RegRow, Scope, Unit, UnitEnd};
use crate::checks::guardkit::ojson::OVal;
use crate::checks::guardkit::text::js_trim;
use crate::checks::jsport::num::to_js_string;
use crate::defaults;
use crate::dsact::runner::Runner;
use crate::dssup::tick::Ctx;
use crate::mesh::MeshReader;
use crate::meshw::common::Inv;
use crate::meshw::ident::{self, Defer, R};
use crate::meshw::idlock::is_safe_id;
use crate::meshw::store::{CursorRow, MeshRow, mesh_message_hash};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// What `foldGroupIntoSurvivor` returned for the candidates the engine planned.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoldOut {
    /// Candidates whose registry row is removed.
    pub retired: Vec<String>,
    /// Candidates that stay (descriptor-backed, protected anchors, or a lost conditional delete).
    pub left: Vec<String>,
    /// The subset of `left` protected as an attended anchor.
    pub left_anchor: HashSet<String>,
    /// Candidates whose forward failed (never planned natively).
    pub forward_failed: Vec<String>,
    /// Rows the forward added.
    pub forwarded: i64,
    /// Candidates not acted on, with the reason (`survivor-gone`).
    pub skipped: Vec<(String, String)>,
    /// Partitions whose store cursors the plan raises, with the new position.
    pub raised: Vec<(String, i64)>,
}

impl FoldOut {
    /// The value the witness dispatcher reports for a `foldGroup` call.
    pub fn as_json(&self) -> Value {
        json!({
            "retired": self.retired,
            "left": self.left,
            "forwardFailed": self.forward_failed,
            "forwarded": self.forwarded,
            "skipped": self.skipped.iter().map(|(i, r)| json!({"id": i, "reason": r})).collect::<Vec<_>>(),
        })
    }
}

/// Planning state shared by the candidates of one pass.
#[derive(Clone, Default)]
pub(super) struct Sim {
    /// Hashes the plan already adds (a later candidate's duplicate is ignored by the store).
    hashes: HashSet<String>,
}

/// Everything a group plan reads.
pub(super) struct Cx<'a> {
    pub(super) home: &'a Path,
    pub(super) store: &'a str,
    pub(super) rd: &'a MeshReader,
    pub(super) now: i64,
    pub(super) rows: &'a [RegRow],
    /// The invocation the liveness readers (heartbeats, harness sessions, the app's archive verdict) run in.
    pub(super) inv: &'a Inv,
}

pub(super) fn is_live_sid(sid: &str) -> bool {
    !sid.is_empty() && !sid.starts_with(defaults::text("devswarm_recon.synthetic_prefix"))
}

pub(super) fn forwardable(m: &Msg) -> bool {
    m.exact_ts
        && !m.is_heartbeat
        && m.mtype.as_deref() == Some(defaults::text("mesh_write.mtype_direct"))
        && m.sender.as_deref().is_some_and(|s| !js_trim(s).is_empty())
        && m.recipient.as_deref().is_some_and(|s| !js_trim(s).is_empty())
}

/// `meshRowCopy(m, 'message', {...})` plus the hash, as the row the forward inserts.
pub(super) fn forward_row(m: &Msg, dest: &str, body: String) -> R<MeshRow> {
    // `forwardable()` requires a non-blank sender, and every caller checks it first: a row without one never reaches the copy
    let from = m.sender.clone().unwrap_or_default();
    let urgency = m.urgency.clone().filter(|u| !u.is_empty()).unwrap_or_else(|| defaults::text("mesh_write.urgency_default").to_string());
    let orig = if m.orig_hash.is_some() { m.orig_hash.clone() } else { m.hash.clone() }.filter(|h| !h.is_empty());
    let direct = defaults::text("mesh_write.mtype_direct");
    let hash = mesh_message_hash(Some(&from), Some(dest), direct, &urgency, &body, &to_js_string(m.ts as f64), m.needs_reply);
    Ok(MeshRow {
        workspace_id: dest.to_string(),
        ts: m.ts,
        hash: Some(hash),
        body,
        sender: Some(from),
        recipient: Some(dest.to_string()),
        mtype: Some(direct.to_string()),
        urgency: Some(urgency),
        is_heartbeat: false,
        needs_reply: m.needs_reply,
        orig_hash: orig,
        instance_nonce: m.instance_nonce.clone(),
    })
}

fn rel_of(home: &Path, p: &Path) -> String {
    p.strip_prefix(home).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default()
}

/// One line of a cursor-write journal, as `logCursorWrite` writes it for a fold move.
fn cursor_log_line(now: i64, id: &str, ns: &str, from: i64, to: i64) -> String {
    let n = |x: i64| OVal::Num(x as f64);
    let s = |x: &str| OVal::Str(x.to_string());
    let rec = OVal::Obj(vec![
        ("ts".into(), n(now)),
        ("id".into(), s(id)),
        ("partition".into(), s(id)),
        ("callerId".into(), OVal::Null),
        ("ns".into(), s(ns)),
        ("from".into(), n(from)),
        ("to".into(), n(to)),
        ("delivered".into(), OVal::Null),
        ("pid".into(), OVal::Num(f64::from(std::process::id()))),
        ("nonce".into(), OVal::Null),
        ("gate".into(), s(defaults::text("devswarm_recon.log_gate_fold"))),
        ("verb".into(), s(defaults::text("devswarm_recon.log_verb_fold"))),
        ("cwd".into(), OVal::Null),
        ("ok".into(), OVal::Bool(true)),
    ]);
    format!("{}\n", rec.stringify())
}

pub(super) fn descriptor_exists(home: &Path, id: &str) -> bool {
    ident::read_descriptor(home, id).is_some()
}

/// `pickSurvivor(s, {rows}, home)`: the freshest live row of the group ([`super::survivor`]).
fn pick_survivor(cx: &Cx, rows: &[RegRow]) -> R<String> {
    // `pickSurvivor` answers no id only for no rows, and a group is a worktree's rows once there are two of them
    Ok(super::survivor::pick(cx, rows)?.unwrap_or_default())
}

/// `ghostRegistryRows(s, home, rows, {now, env})`.
pub fn ghost_rows(home: &Path, rd: &MeshReader, rows: &[RegRow], now: i64, max_age_ms: f64) -> R<Vec<RegRow>> {
    let mut out = Vec::new();
    for r in rows {
        let id = r.row.id.as_str();
        if !is_safe_id(id) {
            continue;
        }
        if view::descriptor_of(r).session_id.is_some() {
            continue;
        }
        if descriptor_exists(home, id) || exists(home, &heartbeat_rel(id)) {
            continue;
        }
        let cur = view::cursor_rows(rd, id)?;
        if view::store_floor(home, rd, id, &cur)? > 0 {
            continue;
        }
        if exists(home, &view::primary_cursor_rel(id)) {
            continue;
        }
        let upd = r.updated_at.unwrap_or(0);
        if upd <= 0 || ((now - upd) as f64) < max_age_ms {
            continue;
        }
        out.push(r.clone());
    }
    Ok(out)
}

/// `ghostRowMaxAgeMs(env)`: the age bar in milliseconds. `Number(raw)` of the environment value when it is set and not blank
/// (JavaScript's number reading: `0x10`, `1e2`, `Infinity`...), a positive finite result in hours, else the default.
pub fn ghost_age_ms(env: &HashMap<String, String>) -> f64 {
    let default_h = defaults::num("devswarm_recon.ghost_age_default_h") as f64;
    let hours = match env.get(defaults::text("devswarm_recon.ghost_age_env")).filter(|v| !v.trim().is_empty()) {
        None => default_h,
        Some(v) => {
            let n = crate::checks::guardkit::text::js_number_of_str(v);
            if n.is_finite() && n > 0.0 { n } else { default_h }
        }
    };
    hours * 3_600_000.0
}

// Path equality cannot establish an Orca instance, but a shared path is no reason to stop folding either. Two rows of one
// worktree stay apart only on positive evidence that they are different instances: different instance keys, different mailbox
// handles, or a row without an instance key whose mailbox handle the keyed row cannot match (that legacy id migrates through the
// witnessed instance migration instead). A seed row with neither, or a matching handle, folds as any other duplicate.
pub(super) fn instance_conflict(home: &Path, a: &str, b: &str) -> bool {
    let fields = |id: &str| {
        let doc = [descriptor_rel(id), archived_rel(id)].iter().find_map(|rel| std::fs::read_to_string(home.join(rel)).ok().and_then(|s| OVal::parse(&s)));
        let field = |key: &str| match doc.as_ref().and_then(|d| d.get(defaults::text(key)).cloned()) {
            Some(OVal::Str(s)) if !s.trim().is_empty() => Some(s),
            _ => None,
        };
        (field("mesh_write.instance_key_field"), field("mesh_write.field_mailbox_handle"))
    };
    let ((key_a, mail_a), (key_b, mail_b)) = (fields(a), fields(b));
    if let (Some(x), Some(y)) = (&key_a, &key_b)
        && x != y
    {
        return true;
    }
    if let (Some(x), Some(y)) = (&mail_a, &mail_b) {
        return x != y;
    }
    match (key_a.is_some(), key_b.is_some()) {
        (true, false) => mail_b.is_some(),
        (false, true) => mail_a.is_some(),
        _ => false,
    }
}

/// Plan `foldGroupIntoSurvivor(s, home, survivor, candidates, {lockCandidates})` for one group: the units (one per candidate with
/// something to write, in Node's order) and the value Node returns. A candidate the engine cannot decide defers the group.
pub(super) fn plan_group(
    cx: &Cx,
    sim: &mut Sim,
    survivor: &str,
    cands: &[RegRow],
    lock_candidates: bool,
    allow_archived_dest: bool,
) -> R<(Vec<Unit>, FoldOut)> {
    let mut group_ids: HashSet<String> = cands.iter().map(|c| c.row.id.clone()).collect();
    group_ids.insert(survivor.to_string());
    let mut out = FoldOut::default();
    let mut units = Vec::new();
    let log_cap = defaults::num("mesh_write.cursor_log_cap") as usize;
    for cand in cands {
        let id = cand.row.id.clone();
        if id == survivor {
            continue;
        }
        if instance_conflict(cx.home, survivor, &id) {
            out.left.push(id);
            continue;
        }
        if !is_safe_id(&id) {
            // a row whose id is no path segment has no lock to take and no cursor file to name: Node's lock for it is refused (the
            // candidate is reported `lock-busy`), and nothing of it is forwarded, raised or removed
            let why = if lock_candidates { defaults::text("devswarm_recon.why_lock_busy") } else { defaults::text("devswarm_recon.reason_unsafe_id") };
            out.skipped.push((id, why.to_string()));
            continue;
        }
        let d = view::descriptor_of(cand);
        let sid = d.session_id.clone().unwrap_or_default();
        let stale = !sid.is_empty() && sid != id && group_ids.contains(&sid);
        // ---- the mesh-anchor guard
        if let Some(wt) = d.worktree_path.as_deref() {
            let mesh = match ident::canonical_mesh_id(wt)? {
                Some(m) => Some(m),
                None => ident::raw_path_mesh_id(wt)?,
            };
            if mesh.as_deref() == Some(id.as_str()) {
                let evidence = view::has_reader_evidence(cx.home, cx.rd, &id)?;
                // `isSiblingPartitionLive` of the row (an undetermined answer reads as live: loss-free, as Node's catch does); a stale
                // cross-reference keeps only its unforgeable half, a heartbeat written to the row's own file right now
                let anchor = if stale {
                    evidence || super::view::fresh_heartbeat(cx.home, &id, cx.now as f64)
                } else {
                    let sid_opt = (!sid.is_empty()).then_some(sid.as_str());
                    let live = crate::meshw::rosterrows::sibling_partition_live(cx.inv, cx.now as f64, &id, Some(wt), sid_opt).unwrap_or(true);
                    live || descriptor_exists(cx.home, &id) || evidence
                };
                if anchor {
                    out.left.push(id.clone());
                    out.left_anchor.insert(id);
                    continue;
                }
            }
        }
        // ---- foldOne: forward, raise, tombstone
        let rows_c = view::cursor_rows(cx.rd, &id)?;
        let since = view::store_floor(cx.home, cx.rd, &id, &rows_c)?;
        let seen_rel = view::seen_cursor_rel(survivor, &id);
        let seen = seen_rel.as_ref().map_or(0, |r| crate::meshw::cursors::read_cursor(&cx.home.join(r)) as i64);
        let forward_from = since.max(seen);
        let msgs = view::messages_of(cx.rd, &id)?;
        let (mut pos, mut advance_to, mut saw_gap) = (since, since, false);
        let mut batch: Vec<MeshRow> = Vec::new();
        for m in msgs.iter().skip(since.max(0) as usize) {
            pos += 1;
            if pos <= forward_from || !forwardable(m) {
                saw_gap = true;
                continue;
            }
            batch.push(forward_row(m, survivor, m.body.clone())?);
            if !saw_gap {
                advance_to = pos;
            }
        }
        let mut ops: Vec<Op> = Vec::new();
        if !batch.is_empty() {
            // an archived-only destination is accepted for archived-origin rows (`allowArchivedDest`), as Node's door does
            if !cx.rows.iter().any(|r| r.row.id == survivor)
                && !(allow_archived_dest && crate::meshw::summary::archive_complete_ids(cx.home).contains(survivor))
            {
                out.skipped.push((id, defaults::text("devswarm_recon.reason_survivor_gone").to_string()));
                continue;
            }
            for b in &batch {
                let h = b.hash.clone().unwrap_or_default();
                if !sim.hashes.contains(&h) && !view::hash_present(cx.rd, &h)? {
                    sim.hashes.insert(h);
                    out.forwarded += 1;
                }
            }
            ops.push(Op::Forward { store: cx.store.to_string(), dest: survivor.to_string(), rows: batch, allow_archived: allow_archived_dest });
        }
        if advance_to > since {
            // a partition without floor rows is imported first (`raiseAllLossFree` does the same inside its transaction); the rows the
            // raise will find are the imported ones
            let rows_now: Vec<CursorRow> = if crate::meshw::cursors::needs_import(&rows_c) {
                let h = crate::migrate::readercur::Handle::Ro(
                    crate::mesh::MeshReader::open(&view::store_db(cx.home, cx.store)).map_err(|e| crate::dssup::failure(format!("store-open:{e}")))?,
                );
                let mut icx = crate::migrate::readercur::Cx::new(&cx.home.to_string_lossy());
                icx.now = cx.now;
                // what the import cannot place by itself (`icx.deferred`: a session whose directory git could not classify) reads as
                // Node's `null`, "keep", in the import's own plan, so the plan it returns is the one Node's raise would make
                let after = crate::migrate::readercur::simulate_import(&mut icx, &h, &id, &rows_c);
                ops.insert(0, Op::ImportCursors { store: cx.store.to_string(), partition: id.clone() });
                after
            } else {
                rows_c.clone()
            };
            let ns = defaults::text("mesh_write.ns_store");
            let moved = rows_now.iter().filter(|r: &&CursorRow| r.ns == ns && r.value < advance_to).count();
            let key = crate::meshw::send::hash_from_workspace_id(&id);
            let journal = crate::meshw::cursors::log_path(cx.home, Some(&key));
            // past the cap the journal rotates: the older records are appended to its `.1` file, loss-free (`logCursorWrite`)
            let keep = Some(log_cap);
            let rel = rel_of(cx.home, &journal);
            out.raised.push((id.clone(), advance_to));
            ops.push(Op::RaiseCursors { store: cx.store.to_string(), partition: id.clone(), value: advance_to });
            if moved > 0 {
                ops.push(Op::Append {
                    rel: rel.clone(),
                    bytes: cursor_log_line(cx.now, &id, defaults::text("mesh_write.log_ns_store"), since, advance_to).into_bytes(),
                    keep,
                });
            }
            ops.push(Op::Append { rel, bytes: cursor_log_line(cx.now, &id, ns, since, advance_to).into_bytes(), keep });
        }
        if !stale && descriptor_exists(cx.home, &id) {
            out.left.push(id.clone());
        } else {
            // removeRegistryIf's guard: the descriptor's reading of the row against the stored columns, NULL-safe
            let snap_sess = d.session_id.clone();
            let snap_upd = Some(cand.updated_at.unwrap_or(0));
            let snap_ws = cand.write_seq;
            if cand.row.session_id == snap_sess && cand.updated_at == snap_upd && cand.write_seq == snap_ws {
                ops.push(Op::RemoveRegistryIf {
                    store: cx.store.to_string(),
                    id: id.clone(),
                    session_id: snap_sess,
                    updated_at: snap_upd,
                    write_seq: snap_ws,
                    pre: Box::new(cand.clone()),
                });
                let redirect = OVal::Obj(vec![("retiredTo".into(), OVal::Str(survivor.to_string())), ("at".into(), OVal::Num(cx.now as f64))]).stringify();
                ops.push(Op::Write { rel: retired_rel(&id), bytes: redirect.into_bytes(), pre: Pre::Any });
                out.retired.push(id.clone());
            } else {
                out.left.push(id.clone());
            }
        }
        if !ops.is_empty() {
            let mut files = vec![view::primary_cursor_rel(&id), descriptor_rel(&id), heartbeat_rel(&id)];
            files.extend(seen_rel);
            let guard = Op::Guard {
                store: cx.store.to_string(),
                partition: id.clone(),
                sig: view::partition_sig(cx.home, cx.store, &id)?,
                files: files.into_iter().map(|f| (f.clone(), view::pre_of(cx.home, &f))).collect(),
            };
            let mut all = vec![guard];
            all.extend(ops);
            units.push(Unit {
                label: format!("{}{id}", defaults::text("devswarm_recon.fold_unit_prefix")),
                lock: lock_candidates.then(|| id.clone()),
                ops: all,
            });
        }
    }
    Ok((units, out))
}

// ---- rekeySubdirRegistryRows ---------------------------------------------------------------------------------------------------

/// `needsRekey(row)`: the canonical toplevel path to write, or `None` (already canonical, non-git, or unresolvable).
fn needs_rekey(wt: &str) -> R<Option<String>> {
    let Some(top) = ident::resolve_context(wt, false)?.worktree_root else { return Ok(None) };
    let canon = ident::primary_workspace_id(&top)?;
    if ident::primary_workspace_id(wt)? == canon { Ok(None) } else { Ok(Some(top)) }
}

/// Plan `rekeySubdirRegistryRows(s, home, false)`: one unit per row to re-key, the count, and the rows as they will read afterwards.
fn plan_rekey(cx_home: &Path, now: i64, store: &str, rows: &[RegRow]) -> R<(Vec<Unit>, Vec<RegRow>)> {
    let mut units = Vec::new();
    let mut after = rows.to_vec();
    for (i, cur) in rows.iter().enumerate() {
        let Some(wt) = view::descriptor_of(cur).worktree_path else { continue };
        let Some(top) = needs_rekey(&wt)? else { continue };
        let mut fixed = view::descriptor_of(cur);
        fixed.worktree_path = Some(top.clone());
        units.push(Unit {
            label: format!("rekey:{}", cur.row.id),
            lock: Some(cur.row.id.clone()),
            ops: vec![Op::Upsert { store: store.to_string(), row: Box::new(fixed), pre: Some(Box::new(cur.clone())) }],
        });
        after[i].row.worktree_path = Some(top);
        after[i].updated_at = Some(now);
        after[i].write_seq = Some(cur.write_seq.unwrap_or(0) + 1);
    }
    let _ = cx_home;
    Ok((units, after))
}

// ---- foldMeshDuplicates --------------------------------------------------------------------------------------------------------

/// What the groups of a store contribute, collected apart so a closing summary that cannot be reproduced drops them together.
#[derive(Default)]
struct Groups {
    units: Vec<Unit>,
    tags: Vec<Tag>,
    calls: Vec<Value>,
    expect: Vec<Option<Value>>,
    result: FoldRun,
    raised: Vec<(String, i64)>,
}

/// What the planner decided for one store.
pub struct FoldPlan {
    /// The gate job.
    pub job: Job,
    /// For each unit of the job, what it contributes to the result.
    pub tags: Vec<Tag>,
    /// The result over everything the engine planned.
    pub result: FoldRun,
    /// Groups handed to Node before anything was written: the ids of their rows and why.
    pub deferred: Vec<(Vec<String>, String)>,
}

/// What a unit contributes to the result if it applies.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    /// A re-keyed row.
    Rekey,
    /// A folded candidate, with whether its row is removed.
    Fold {
        /// The candidate's id.
        id: String,
        /// Whether its registry row is removed.
        retired: bool,
    },
    /// The closing `deriveSummary`.
    Derive,
}

/// The aggregate `foldMeshDuplicates` reports.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoldRun {
    /// Retired registry ids.
    pub retired: Vec<String>,
    /// Rows added by forwarding.
    pub forwarded: i64,
    /// Groups with something acted on.
    pub folded: i64,
    /// Candidates left in place.
    pub left: Vec<String>,
    /// Candidates not acted on this pass.
    pub pending: Vec<(String, String)>,
    /// Rows re-keyed.
    pub rekeyed: i64,
    /// Zero-live groups refused: the mesh id and the row ids.
    pub needs_attention: Vec<(String, Vec<String>)>,
    /// Mesh ids shared by two distinct worktrees.
    pub mesh_id_collisions: i64,
}

/// Plan `foldMeshDuplicates(home, {repoKey, now})` for one store.
pub fn plan_fold(ctx: &Ctx, repo_key: &str) -> R<FoldPlan> {
    let home = ctx.home;
    let empty = || FoldPlan {
        job: Job { label: defaults::text("devswarm_recon.job_fold").into(), scope: Scope::default(), units: Vec::new(), calls: Vec::new(), expect: Vec::new() },
        tags: Vec::new(),
        result: FoldRun::default(),
        deferred: Vec::new(),
    };
    if repo_key.is_empty() || !home.join(view::store_rel(repo_key)).is_dir() {
        return Ok(empty());
    }
    let rows0 = view::registry(home, repo_key)?;
    let rd = view::reader(home, repo_key)?;
    let ghost_ms = ghost_age_ms(&ctx.st.env);
    let (mut units, mut tags, mut calls, mut expect) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut result = FoldRun::default();
    let mut deferred: Vec<(Vec<String>, String)> = Vec::new();
    let call = |f: &str, args: Value| json!({"fn": f, "args": args});

    // P1b first: re-key subdirectory rows, so the grouping below sees canonical paths
    let (rekey_units, rows) = plan_rekey(home, ctx.now, repo_key, &rows0)?;
    if !rekey_units.is_empty() {
        result.rekeyed = rekey_units.len() as i64;
        calls.push(call("foldRekey", json!({"repoKey": repo_key})));
        expect.push(Some(json!(rekey_units.len())));
        for u in rekey_units {
            tags.push(Tag::Rekey);
            units.push(u);
        }
    }
    // group by canonical mesh id (first appearance order), then by real path within a mesh id
    let mut order: Vec<String> = Vec::new();
    let mut by_mesh: HashMap<String, Vec<RegRow>> = HashMap::new();
    for d in &rows {
        let Some(wt) = view::descriptor_of(d).worktree_path else { continue };
        let Some(mesh) = ident::canonical_mesh_id(&wt)? else { continue };
        if !by_mesh.contains_key(&mesh) {
            order.push(mesh.clone());
        }
        by_mesh.entry(mesh).or_default().push(d.clone());
    }
    let inv = super::survivor::inv_of(ctx);
    let cx = Cx { home, store: repo_key, rd: &rd, now: ctx.now, rows: &rows, inv: &inv };
    let mut sim = Sim::default();
    let mut g = Groups::default();
    for mesh in &order {
        let group = &by_mesh[mesh];
        if group.len() < 2 {
            continue;
        }
        let mut subs: Vec<(String, Vec<RegRow>)> = Vec::new();
        for d in group {
            let wt = view::descriptor_of(d).worktree_path.unwrap_or_default();
            let key = ident::canonical_worktree_real_path(&wt)?.unwrap_or_else(|| format!("\0unresolved:{}", d.row.id));
            match subs.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(d.clone()),
                None => subs.push((key, vec![d.clone()])),
            }
        }
        if subs.len() > 1 {
            result.mesh_id_collisions += 1;
        }
        for (_, sub) in &subs {
            if sub.len() < 2 {
                continue;
            }
            let ids: Vec<String> = sub.iter().map(|r| r.row.id.clone()).collect();
            let decided = (|| -> R<Option<(String, Vec<RegRow>)>> {
                let any_live = sub.iter().any(|r| view::descriptor_of(r).session_id.as_deref().is_some_and(is_live_sid));
                if !any_live {
                    let ghosts = ghost_rows(home, &rd, sub, ctx.now, ghost_ms)?;
                    let non: Vec<&RegRow> = sub.iter().filter(|r| !ghosts.iter().any(|g| g.row.id == r.row.id)).collect();
                    if !ghosts.is_empty() && non.len() == 1 {
                        return Ok(Some((non[0].row.id.clone(), ghosts)));
                    }
                    return Ok(None);
                }
                let survivor = pick_survivor(&cx, sub)?;
                let cands = sub.iter().filter(|r| r.row.id != survivor).cloned().collect();
                Ok(Some((survivor, cands)))
            })();
            let (survivor, cands) = match decided {
                Ok(Some(x)) => x,
                Ok(None) => {
                    result.needs_attention.push((mesh.clone(), ids));
                    continue;
                }
                Err(Defer(why)) => {
                    deferred.push((ids, why));
                    continue;
                }
            };
            let mut trial = sim.clone();
            match plan_group(&cx, &mut trial, &survivor, &cands, false, false) {
                Err(Defer(why)) => deferred.push((ids, why)),
                Ok((gu, go)) => {
                    sim = trial;
                    g.calls.push(call(
                        "foldGroup",
                        json!({"repoKey": repo_key, "survivor": survivor, "ids": cands.iter().map(|c| c.row.id.clone()).collect::<Vec<_>>()}),
                    ));
                    g.expect.push(Some(go.as_json()));
                    for u in gu {
                        let id = u.label.trim_start_matches(defaults::text("devswarm_recon.fold_unit_prefix")).to_string();
                        let retired = go.retired.contains(&id);
                        g.tags.push(Tag::Fold { id, retired });
                        g.units.push(u);
                    }
                    if !go.retired.is_empty() || !go.left.is_empty() || !go.forward_failed.is_empty() {
                        g.result.folded += 1;
                    }
                    g.result.forwarded += go.forwarded;
                    g.result.retired.extend(go.retired.clone());
                    g.result.left.extend(go.left.clone());
                    g.result.pending.extend(go.skipped.clone());
                    g.raised.extend(go.raised.clone());
                }
            }
        }
    }
    if !g.result.retired.is_empty() || g.result.forwarded > 0 {
        // Node derives the summary once after a fold that retired or forwarded anything; a projection the engine cannot close fails
        // only that last unit (reported by the applier), the fold before it stands
        g.units.push(Unit { label: defaults::text("devswarm_recon.label_derive").into(), lock: None, ops: vec![Op::Derive { store: repo_key.to_string() }] });
        g.tags.push(Tag::Derive);
        g.calls.push(call("foldDerive", json!({"repoKey": repo_key})));
        g.expect.push(None);
    }
    units.extend(g.units);
    tags.extend(g.tags);
    calls.extend(g.calls);
    expect.extend(g.expect);
    result.folded += g.result.folded;
    result.forwarded += g.result.forwarded;
    result.retired.extend(g.result.retired);
    result.left.extend(g.result.left);
    result.pending.extend(g.result.pending);
    let mut scope = super::side::scope_for(&[]);
    scope.stores.push(repo_key.to_string());
    for d in defaults::list("devswarm_recon.summary_dirs") {
        scope.dirs.push(view::ds(d));
    }
    scope.dirs.push(view::ds(defaults::text("devswarm_recon.dir_retired")));
    scope.dirs.push(view::ds(defaults::text("mesh_write.dir_cursor_log")));
    let job = Job { label: defaults::text("devswarm_recon.job_fold").into(), scope, units, calls, expect };
    Ok(FoldPlan { job, tags, result, deferred })
}

/// How a run ended.
pub struct FoldEnd {
    /// The aggregate over the units that applied.
    pub result: FoldRun,
    /// Groups and units handed back to Node, with the reason.
    pub deferred: Vec<(String, String)>,
    /// What the witness said.
    pub verdict: Verdict,
}

/// Plan and apply the mesh fold of one store. Behind `devswarm_sup.sweep_tail_mode`: anything but `engine` (the owner's `off`) refuses
/// the whole store before a single file is read.
pub fn run(ctx: &Ctx, runner: &dyn Runner, repo_key: &str, hooks: &Hooks) -> R<FoldEnd> {
    if crate::dssup::setting(ctx.st, "devswarm_sup.sweep_tail_mode").as_str() != Some(defaults::text("devswarm_recon.mode_engine")) {
        // the owner's switch is off: the engine takes no store, nothing is read or written
        return Err(crate::dssup::failure(defaults::text("devswarm_recon.reason_tail_off")));
    }
    let p = plan_fold(ctx, repo_key)?;
    let out = gate::run(ctx, runner, &p.job, hooks);
    let mut deferred: Vec<(String, String)> = p.deferred.iter().map(|(ids, why)| (ids.join(","), why.clone())).collect();
    let mut result = p.result.clone();
    for ((end, tag), unit) in out.ends.iter().zip(p.tags.iter()).zip(p.job.units.iter()) {
        let (UnitEnd::Deferred(why) | UnitEnd::Failed(why)) = end else { continue };
        deferred.push((unit.label.clone(), why.clone()));
        if let Tag::Fold { id, retired: true, .. } = tag {
            result.retired.retain(|r| r != id);
        }
    }
    Ok(FoldEnd { result, deferred, verdict: out.verdict })
}

/// The ghost rows of one store, witnessed against Node's `ghostRegistryRows` (a read-only decision: no unit, only the answer).
pub fn ghost_ids(ctx: &Ctx, runner: &dyn Runner, store: &str, ids: &[String]) -> R<(Vec<String>, Verdict)> {
    let rows = view::registry(ctx.home, store)?;
    let rd = view::reader(ctx.home, store)?;
    let picked: Vec<RegRow> = ids.iter().filter_map(|i| rows.iter().find(|r| &r.row.id == i).cloned()).collect();
    let got: Vec<String> = ghost_rows(ctx.home, &rd, &picked, ctx.now, ghost_age_ms(&ctx.st.env))?.into_iter().map(|r| r.row.id).collect();
    let call = json!({"fn": "ghosts", "args": {"repoKey": store, "ids": ids, "now": ctx.now}});
    let mut scope = super::side::scope_for(&[]);
    scope.stores.push(store.to_string());
    for d in defaults::list("devswarm_recon.summary_dirs") {
        scope.dirs.push(view::ds(d));
    }
    let job = Job { label: defaults::text("devswarm_recon.job_ghosts").into(), scope, units: Vec::new(), calls: vec![call], expect: vec![Some(json!(got))] };
    // a job without units still compares Node's answer; the gate returns its verdict
    let out = gate::run(ctx, runner, &job, &Hooks::none());
    Ok((got, out.verdict))
}

/// The path of an archived marker, for callers deciding about `allowArchivedDest`.
pub fn archived_marker_rel(id: &str) -> String {
    archived_rel(id)
}

#[allow(clippy::unwrap_used, clippy::expect_used)]
#[cfg(test)]
mod instance_tests {
    use super::*;
    use crate::meshw::store::{MeshStore, RegistryRow};

    #[test]
    fn shared_fold_keeps_distinct_orca_instances_apart_and_folds_a_matching_mailbox() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("orca-shared-fold-{}", std::process::id()));
        std::fs::create_dir_all(home.join(view::ds(defaults::text("mesh_write.dir_workspaces")))).unwrap();
        let db = view::store_db(&home, "repo");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let store = MeshStore::open(&db).unwrap();
        store.append_message("old", 1, Some("keep"), "unread old mail").unwrap();
        store.set_cursor("old", 0, 1).unwrap();
        let rd = MeshReader::open(&db).unwrap();
        let inv = Inv { home: home.clone(), write_home: home.clone(), env: HashMap::new(), cwd: "/".into(), now: 1, stdin: None, store_override: None };
        let rows = vec![RegRow {
            row: RegistryRow { id: "old".into(), worktree_path: Some("/same/path".into()), ..RegistryRow::default() },
            updated_at: Some(1),
            write_seq: Some(1),
        }];
        let cx = Cx { home: &home, store: "repo", rd: &rd, now: 1, rows: &rows, inv: &inv };
        // positive evidence of a different instance keeps the rows apart, and the archived forward is held too
        for (survivor, candidate) in [
            (json!({"workspaceInstance":"new"}), json!({"mailboxHandle":"legacy-orca-mailbox"})),
            (json!({"workspaceInstance":"new","mailboxHandle":"chat-two"}), json!({"mailboxHandle":"chat-one"})),
            (json!({"workspaceInstance":"new"}), json!({"workspaceInstance":"old"})),
            (json!({"mailboxHandle":"chat-two"}), json!({"mailboxHandle":"chat-one"})),
        ] {
            std::fs::write(home.join(descriptor_rel("new")), survivor.to_string()).unwrap();
            std::fs::write(home.join(descriptor_rel("old")), candidate.to_string()).unwrap();
            let (units, out) = plan_group(&cx, &mut Sim::default(), "new", &rows, false, false).unwrap();
            assert!(units.is_empty());
            assert_eq!(out.left, ["old"]);
            assert_eq!(out.forwarded, 0);
            assert!(out.retired.is_empty());
            assert_eq!(store.reader().last_messages("old", 10).unwrap().len(), 1);
            assert!(store.reader().last_messages("new", 10).unwrap().is_empty());
            assert_eq!(store.reader().cursor("old").unwrap(), 0);
            let (forward, result) = super::super::archived::plan_forward_archived(&home, "unused", "old", "new", 1, 1000.0, false).unwrap();
            assert!(forward.is_none());
            assert_eq!(result.status, "instance-protected");
        }
        // a mailbox handle alone (equal on both sides, or on one side only) is no reason to stop the duplicate fold
        let mut rows = rows.clone();
        rows.push(RegRow {
            row: RegistryRow { id: "new".into(), worktree_path: Some("/same/path".into()), ..RegistryRow::default() },
            updated_at: Some(1),
            write_seq: Some(1),
        });
        let cx = Cx { rows: &rows, ..cx };
        let direct = crate::meshw::store::mesh_message_row(
            Some("peer"),
            Some("old"),
            false,
            "direct unread mail",
            1_795_000_000_000,
            "normal",
            "direct-hash",
            false,
            None,
        );
        store.append_mesh_row(&direct).unwrap();
        // an Orca survivor (instance key and mailbox handle) folds a seed row and a row of its own mailbox
        for (survivor, candidate) in [
            (json!({"workspaceInstance":"one","mailboxHandle":"m"}), json!({})),
            (json!({"workspaceInstance":"one","mailboxHandle":"m"}), json!({"mailboxHandle":"m"})),
            (json!({"workspaceInstance":"one","mailboxHandle":"m"}), json!({"workspaceInstance":"one","mailboxHandle":"m"})),
            (json!({"workspaceInstance":"one"}), json!({})),
            (json!({"mailboxHandle":"same-chat"}), json!({"mailboxHandle":"same-chat"})),
            (json!({}), json!({"mailboxHandle":"legacy-orca-mailbox"})),
        ] {
            std::fs::write(home.join(descriptor_rel("new")), survivor.to_string()).unwrap();
            std::fs::write(home.join(descriptor_rel("old")), candidate.to_string()).unwrap();
            assert!(!instance_conflict(&home, "new", "old"), "{survivor} / {candidate}");
            let (units, out) = plan_group(&cx, &mut Sim::default(), "new", &rows, false, false).unwrap();
            assert!(out.skipped.is_empty(), "{:?}", out.skipped);
            // the live descriptor keeps the row registered; its unread mail is forwarded to the survivor
            assert_eq!(out.forwarded, 1, "{survivor} / {candidate}");
            assert!(!units.is_empty());
        }
    }
}
