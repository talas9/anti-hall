//! Size control and retention (D26): `ah-engine maintain`.
//!
//! One run, in order:
//!  1. **Move** what has left its active life from hot.db to archive.db: consumed mailbox messages older than
//!     `retention.mailbox_consumed_s`, key values expired longer than `retention.kv_expired_s`, and impact events older
//!     than `retention.impact_hot_s` or beyond the `retention.impact_hot_rows` cap (their totals stay in hot.db). Each
//!     batch is copied and committed to archive.db first (synced like hot.db), then removed from hot.db; a crash in
//!     between leaves a copy in both, and the next run's copy is a no-op (rows keep their keys), so nothing is lost.
//!  2. **Prune** derived data only: applied write ids older than `retention.applied_s`, metric rollups past their
//!     resolution's `keep_s` (`telemetry.rollups`) and scheduler run history past `retention.schedule_runs_s` (D59).
//!  3. **Hard delete** archived user data only when `retention.archive_delete_after_s` is set (default 0: never, D26).
//!  4. **Checkpoint** both WALs (`TRUNCATE`) and **VACUUM** each database the volume has room to rewrite; a failure of
//!     either is reported, not fatal.
//!
//! It runs in the calling process against the files directly, so it works with the daemon up or down: SQLite's locks
//! keep the two apart (a daemon write that meets the lock waits `storage.busy_timeout_ms`, then the client retries and
//! spools it, D24). The daemon's in-memory layer holds only active items, and a move takes only inactive ones (a key
//! set again since its copy is not removed). The scheduler runs it as the `maintain` job (D33).
use crate::db::open_file;
use crate::defaults;
use crate::error::DbError;
use crate::sql;
use ah_core::owner_schema;
use rusqlite::{Connection, Row, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The one value of `retention.mode` that lets the limits remove data. Fixed here: were it a setting, an edit of it could
/// turn the shipped `list` into the removing word.
const MODE_APPLY: &str = "apply";

fn ms(key: &str) -> i64 {
    defaults::num(key).saturating_mul(1000) as i64
}

/// Bytes of a file (0 when missing).
fn size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Sizes of both databases and their WAL files.
pub fn sizes(dir: &Path) -> Value {
    let f = |k: &str| dir.join(defaults::text(k));
    let wal = |k: &str| {
        let mut p = f(k).into_os_string();
        p.push(defaults::text("storage.wal_suffix"));
        size(Path::new(&p))
    };
    json!({
        "hot_bytes": size(&f("storage.hot_file")),
        "hot_wal_bytes": wal("storage.hot_file"),
        "archive_bytes": size(&f("storage.archive_file")),
        "archive_wal_bytes": wal("storage.archive_file"),
    })
}

/// One selected row: the parameters for the archive insert, then the parameters for the hot.db delete.
type Moved = (Vec<rusqlite::types::Value>, Vec<rusqlite::types::Value>);

/// Copy rows selected from hot.db into archive.db, commit, then remove them from hot.db; batch by batch until none is
/// left (or `retention.max_batches`). `select` returns the batch's rows as parameter lists for `insert` and `delete`.
fn move_rows(
    hot: &mut Connection,
    arch: &mut Connection,
    select: &dyn Fn(&Connection) -> rusqlite::Result<Vec<Moved>>,
    insert: &str,
    delete: &str,
) -> Result<u64, DbError> {
    let mut moved = 0;
    for _ in 0..defaults::num("retention.max_batches") {
        let rows = select(hot)?;
        if rows.is_empty() {
            break;
        }
        let tx = arch.transaction()?;
        for (ins, _) in &rows {
            tx.prepare_cached(insert)?.execute(rusqlite::params_from_iter(ins.iter()))?;
        }
        tx.commit()?; // the archive copy is on disk before anything leaves hot.db
        let tx = hot.transaction()?;
        for (_, del) in &rows {
            moved += tx.prepare_cached(delete)?.execute(rusqlite::params_from_iter(del.iter()))? as u64;
        }
        tx.commit()?;
    }
    Ok(moved)
}

fn v(r: &Row, i: usize) -> rusqlite::Result<rusqlite::types::Value> {
    r.get(i)
}

/// True when `retention.mode` lets the newer limits remove data; otherwise they only report.
pub fn apply_mode() -> bool {
    mode().0
}

/// Whether the limits remove data, and why they do not when the files that hold the limits cannot be taken at their
/// word. The files are looked at again here: the loaded settings may be the last good ones behind a broken edit, and an
/// edit towards `list` must count even then. A `retention.*` or `backup.*` key in an owner file that is unknown, rejected
/// or of the wrong type, or a limit that is not the loaded one, holds everything in `list`: a dropped limit would fall
/// back to the shipped one, which may remove more than the owner allows.
pub fn mode() -> (bool, Option<String>) {
    let held = |file: &Path| defaults::render("msg.retention_mode_held", &[("path", &file.display())]);
    let held_key = |file: &Path, key: &str| defaults::render("msg.retention_mode_held_key", &[("path", &file.display()), ("key", &key)]);
    let Some((root, entry)) = defaults::root().zip(defaults::get("retention.mode")) else { return (false, None) };
    let shipped = root.join(crate::bootstrap::DEFAULTS_DIR).join(entry.file);
    let rejected = defaults::load_report().is_some_and(|r| r.edited_rejected || r.notes.iter().any(|n| n.file == entry.file && n.code != "missing_key"));
    if rejected {
        return (false, Some(held(&shipped)));
    }
    let user = defaults::env_var("config").map(PathBuf::from).unwrap_or_else(|| crate::paths::dir().join(defaults::text("config.user_file")));
    let settings = defaults::env_var("settings").map(PathBuf::from).or_else(|| {
        let home = defaults::env_var("home").filter(|h| !h.is_empty())?;
        Some(Path::new(&home).join(defaults::text("paths.base_dir")).join(defaults::text("config.settings_file")))
    });
    let effective = defaults::text("retention.mode");
    match scan_cached(&shipped, &user, settings.as_deref()) {
        Err(file) => (false, Some(held(&file))),
        Ok(scan) => {
            if let Some((file, key)) = scan.fault.clone().or_else(|| not_loaded(&scan, &shipped)) {
                return (false, Some(held_key(&file, &key)));
            }
            let apply = acts(effective, scan.said.as_deref());
            (apply, (!apply && effective == MODE_APPLY).then(|| held(&shipped)))
        }
    }
}

/// The sections of the owner's files whose keys can widen what is removed.
const LIMIT_SECTIONS: [&str; 2] = ["retention", "backup"];

/// True for a section of [`LIMIT_SECTIONS`] or a dotted key in one.
fn limit_key(key: &str) -> bool {
    LIMIT_SECTIONS.contains(&key.split('.').next().unwrap_or_default())
}

/// What the files say about the limits.
#[derive(Debug, Default)]
struct Scan {
    /// `retention.mode` as the files say it.
    said: Option<String>,
    /// The first owner key that cannot be taken at its word, and its file.
    fault: Option<(PathBuf, String)>,
    /// The accepted owner values (settings.json over the user file) and their files.
    owner: BTreeMap<String, (PathBuf, Value)>,
}

/// The first limit whose loaded value is not the one the files give now, such as a valid change that the loaded settings
/// lack because the same edit broke something else.
fn not_loaded(scan: &Scan, shipped: &Path) -> Option<(PathBuf, String)> {
    LIMIT_SECTIONS.iter().flat_map(|s| defaults::with_prefix(&format!("{s}."))).find_map(|e| {
        let (file, on_disk) = match scan.owner.get(e.key) {
            Some((file, v)) => (file.clone(), v.clone()),
            None => (shipped.to_path_buf(), e.value.to_json()),
        };
        (defaults::raw(e.key).to_json() != on_disk).then(|| (file, e.key.to_string()))
    })
}

/// What identifies one version of a file: device, inode, size and both change times. `None` when it is absent.
type FileId = Option<(u64, u64, u64, i64, i64, i64, i64)>;

fn file_id(p: &Path) -> std::io::Result<FileId> {
    match std::fs::metadata(p) {
        Ok(m) => Ok(Some((m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The files and loaded schema a [`Scan`] was made from.
type ScanKey = (usize, Vec<(PathBuf, FileId)>);

/// [`scan`], read again only when one of the files changed: the daemon asks at every rollup save. A failed read is not
/// remembered, and neither is one during which a file changed.
fn scan_cached(shipped: &Path, user: &Path, settings: Option<&Path>) -> Result<Arc<Scan>, PathBuf> {
    static LAST: Mutex<Option<(ScanKey, Arc<Scan>)>> = Mutex::new(None);
    let key = || -> Option<ScanKey> {
        let ids = [Some(shipped), Some(user), settings].into_iter().flatten().map(|p| Some((p.to_path_buf(), file_id(p).ok()?)));
        let schema = defaults::get("retention.mode").map_or(0, |e| std::ptr::from_ref(e) as usize);
        Some((schema, ids.collect::<Option<_>>()?))
    };
    let before = key();
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, scan)) = last.as_ref()
        && before.as_ref() == Some(k)
    {
        return Ok(scan.clone());
    }
    let found = Arc::new(scan(shipped, user, settings)?);
    *last = before.filter(|b| key().as_ref() == Some(b)).map(|b| (b, found.clone()));
    Ok(found)
}

/// Removal needs both the loaded settings and the files as they are now to say so.
fn acts(effective: &str, on_disk: Option<&str>) -> bool {
    effective == MODE_APPLY && on_disk == Some(MODE_APPLY)
}

/// An absent file is `None`; one that cannot be read is the error.
fn read(p: &Path) -> Result<Option<String>, PathBuf> {
    match std::fs::read_to_string(p) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(p.to_path_buf()),
    }
}

/// The files as they are now (settings.json over the user file over the shipped file), or the file that does not read.
/// An owner file that is absent says nothing.
fn scan(shipped: &Path, user: &Path, settings: Option<&Path>) -> Result<Scan, PathBuf> {
    let toml_of = |p: &Path, t: String| t.parse::<toml::Table>().map_err(|_| p.to_path_buf());
    let text = read(shipped)?.ok_or_else(|| shipped.to_path_buf())?;
    let table = toml_of(shipped, text)?;
    let said = table.get("retention").and_then(|r| r.get("mode")).and_then(|m| m.get("value")).map(|v| v.as_str().unwrap_or_default().to_string());
    let mut out = Scan { said, ..Scan::default() };
    if let Some(text) = read(user)? {
        let table = toml_of(user, text)?;
        if let Some(v) = table.get("retention").and_then(|r| r.get("mode")).or_else(|| table.get("retention.mode")) {
            out.said = Some(v.as_str().unwrap_or_default().to_string());
        }
        scan_user(user, table, &mut out);
    }
    if let Some(p) = settings
        && let Some(text) = read(p)?
    {
        let all: Value = serde_json::from_str(&text).ok().filter(Value::is_object).ok_or_else(|| p.to_path_buf())?;
        if let Some(v) = all.get("retention.mode").or_else(|| all.get("retention").and_then(|r| r.get("mode"))) {
            out.said = Some(v.as_str().unwrap_or_default().trim().to_string());
        }
        scan_settings(p, &all, &mut out);
    }
    Ok(out)
}

fn schema_of(e: &defaults::Entry) -> Result<owner_schema::Schema, String> {
    let value = toml::Value::try_from(e.value.to_json()).map_err(|e| e.to_string())?;
    Ok(owner_schema::Schema { value, min: e.min, max: e.max, locked: false })
}

/// Check the limit sections of the user file with the rules the settings loader applies.
fn scan_user(path: &Path, table: toml::Table, out: &mut Scan) {
    let limits: toml::Table = table.into_iter().filter(|(k, _)| limit_key(k)).collect();
    let (mut values, mut rejected) = (BTreeMap::new(), vec![]);
    let mut schema = |key: &str| defaults::get(key).map(schema_of).transpose();
    let fatal = owner_schema::flatten("", &limits, &mut values, &mut schema, &defaults::list("config.retired_keys"), &mut rejected).err();
    if let Some(e) = fatal.iter().chain(&rejected).next() {
        out.fault.get_or_insert_with(|| (path.to_path_buf(), e.key().to_string()));
    }
    for (key, v) in values {
        match serde_json::to_value(v) {
            Ok(v) => {
                out.owner.insert(key, (path.to_path_buf(), v));
            }
            Err(_) => {
                out.fault.get_or_insert_with(|| (path.to_path_buf(), key));
            }
        }
    }
}

/// True when `v` is a value of `key` that the settings loader takes as written: it drops an empty one, clamps a number
/// out of range and reads only the section objects, so each of those counts as rejected here.
fn taken_as_written(key: &str, v: &Value) -> bool {
    let empty = match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    };
    let Some(schema) = defaults::get(key).and_then(|e| schema_of(e).ok()) else { return false };
    !empty && toml::Value::try_from(v).is_ok_and(|t| owner_schema::check(key, &schema, &t).is_ok())
}

/// Check the limit sections of settings.json.
fn scan_settings(path: &Path, all: &Value, out: &mut Scan) {
    for (name, section) in all.as_object().into_iter().flatten().filter(|(k, _)| limit_key(k)) {
        let Some(keys) = section.as_object().filter(|_| LIMIT_SECTIONS.contains(&name.as_str())) else {
            out.fault.get_or_insert_with(|| (path.to_path_buf(), name.clone()));
            continue;
        };
        for (k, v) in keys {
            let key = format!("{name}.{k}");
            if taken_as_written(&key, v) {
                out.owner.insert(key, (path.to_path_buf(), v.clone()));
            } else if !defaults::list("config.retired_keys").contains(&key.as_str()) {
                out.fault.get_or_insert_with(|| (path.to_path_buf(), key));
            }
        }
    }
}

/// True when the volume holding `dir` has room to rewrite a database of `db_bytes`; an unreadable volume is tried.
fn vacuum_fits(free: Option<u64>, db_bytes: u64) -> bool {
    let need = db_bytes.saturating_mul(defaults::num("retention.vacuum_free_factor")).saturating_add(defaults::num("retention.vacuum_free_reserve_bytes"));
    free.is_none_or(|f| f >= need)
}

/// The report word for what a limit did with what it selected.
pub fn action(apply: bool) -> &'static str {
    if apply { "removed" } else { "would_remove" }
}

/// One line of a retention report.
pub fn rule_report(rule: &str, count: usize, bytes: u64, apply: bool) -> Value {
    json!({"rule": rule, "count": count, "bytes": bytes, "action": action(apply)})
}

/// The newer limits on archive.db (`retention.mode` gates the removal; the selection is the same in both modes): minute
/// rollups past `retention.rollup_minute_keep_s`, impact events past `retention.archived_impact_max_age_s`, then the
/// oldest rollups until the data fits `retention.archive_max_bytes`. The size cap never takes what the reports read: the
/// rows of the last `retention.archive_keep_recent_s` and, per resolution, the newest one before them. What is left over
/// is reported as `cannot_fit`. No other user data is ever picked.
fn limits(arch: &mut Connection, now: i64, apply: bool) -> Result<Vec<Value>, DbError> {
    let live: u64 = arch.query_row(sql::LIVE_BYTES, [], |r| r.get::<_, i64>(0))?.max(0) as u64;
    let rows: Vec<(String, i64, u64, i64)> = {
        let mut st = arch.prepare(sql::ROLLUP_SIZES)?;
        let it = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?.max(0) as u64, r.get(3)?)))?;
        it.collect::<rusqlite::Result<_>>()?
    };
    let impact: Vec<(i64, u64)> = {
        let mut st = arch.prepare(sql::ARCH_IMPACT_OLD)?;
        let it = st.query_map(params![now - ms("retention.archived_impact_max_age_s")], |r| Ok((r.get(0)?, r.get::<_, i64>(1)?.max(0) as u64)))?;
        it.collect::<rusqlite::Result<_>>()?
    };
    let minute = defaults::text("retention.rollup_minute_name");
    let minute_cutoff = now - ms("retention.rollup_minute_keep_s");
    let (old_minutes, rest): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| r.0 == minute && r.1 < minute_cutoff);
    let minute_bytes: u64 = old_minutes.iter().map(|r| r.2).sum();
    let impact_bytes: u64 = impact.iter().map(|r| r.1).sum();
    let mut excess = live.saturating_sub(minute_bytes + impact_bytes).saturating_sub(defaults::num("retention.archive_max_bytes"));
    let recent = now - ms("retention.archive_keep_recent_s");
    // oldest first, so the last insert per resolution is the row a report over the whole window starts from
    let baseline: HashMap<String, i64> = rest.iter().filter(|r| r.3 <= recent).map(|r| (r.0.clone(), r.3)).collect();
    let mut over_cap = vec![];
    for r in rest {
        if excess == 0 {
            break;
        }
        if r.3 > recent || baseline.get(&r.0) == Some(&r.3) {
            continue;
        }
        excess = excess.saturating_sub(r.2);
        over_cap.push(r);
    }
    let mut cap = rule_report("archive_size_cap", over_cap.len(), over_cap.iter().map(|r| r.2).sum(), apply);
    cap["cannot_fit"] = json!(excess > 0);
    cap["over_bytes"] = json!(excess);
    let report = vec![
        rule_report("archive_minute_rollups", old_minutes.len(), minute_bytes, apply),
        rule_report("archived_impact_age", impact.len(), impact_bytes, apply),
        cap,
    ];
    if apply {
        let tx = arch.transaction()?;
        for r in old_minutes.iter().chain(&over_cap) {
            tx.prepare_cached(sql::ROLLUP_DELETE)?.execute(params![r.0, r.1])?;
        }
        for (id, _) in &impact {
            tx.prepare_cached(sql::ARCH_IMPACT_DELETE)?.execute(params![id])?;
        }
        tx.commit()?;
    }
    Ok(report)
}

/// Run one maintenance pass over the databases in `dir` and return its report (also recorded in hot.db).
pub fn run(dir: &Path) -> Result<Value, DbError> {
    run_mode(dir, apply_mode())
}

/// [`run`] with the newer limits applied (`apply`) or only listed.
pub fn run_mode(dir: &Path, apply: bool) -> Result<Value, DbError> {
    let now = crate::health::now_ms() as i64;
    let before = sizes(dir);
    let mut hot = open_file(&dir.join(defaults::text("storage.hot_file")), "storage.hot_synchronous", sql::HOT_MIGRATIONS)?;
    let mut arch = open_file(&dir.join(defaults::text("storage.archive_file")), "storage.hot_synchronous", sql::ARCHIVE_MIGRATIONS)?;
    let batch = defaults::num("retention.batch_rows") as i64;

    let mail_cutoff = now - ms("retention.mailbox_consumed_s");
    let mail = move_rows(
        &mut hot,
        &mut arch,
        &|c| {
            let mut st = c.prepare_cached(sql::MAIL_ARCHIVABLE)?;
            let rows =
                st.query_map(params![mail_cutoff, batch], |r| Ok((vec![v(r, 0)?, v(r, 1)?, v(r, 2)?, v(r, 3)?, v(r, 4)?, now.into()], vec![v(r, 0)?])))?;
            rows.collect()
        },
        sql::ARCH_MAIL_INSERT,
        sql::MAIL_DELETE_ARCHIVED,
    )?;

    let kv_cutoff = now - ms("retention.kv_expired_s");
    let kv = move_rows(
        &mut hot,
        &mut arch,
        &|c| {
            let mut st = c.prepare_cached(sql::KV_ARCHIVABLE)?;
            let rows = st.query_map(params![kv_cutoff, batch], |r| {
                Ok((vec![v(r, 0)?, v(r, 1)?, v(r, 2)?, v(r, 3)?, v(r, 4)?, now.into()], vec![v(r, 0)?, v(r, 1)?, v(r, 4)?, kv_cutoff.into()]))
            })?;
            rows.collect()
        },
        sql::ARCH_KV_INSERT,
        sql::KV_DELETE_ARCHIVED,
    )?;

    let impact_cutoff = now - ms("retention.impact_hot_s");
    let cap_id: i64 = hot.query_row(sql::IMPACT_CAP_ID, params![defaults::num("retention.impact_hot_rows") as i64], |r| r.get(0)).unwrap_or(0);
    let impact = move_rows(
        &mut hot,
        &mut arch,
        &|c| {
            let mut st = c.prepare_cached(sql::IMPACT_ARCHIVABLE)?;
            let rows = st.query_map(params![impact_cutoff, cap_id, batch], |r| {
                Ok((vec![v(r, 0)?, v(r, 1)?, v(r, 2)?, v(r, 3)?, v(r, 4)?, v(r, 5)?, now.into()], vec![v(r, 0)?]))
            })?;
            rows.collect()
        },
        sql::ARCH_IMPACT_INSERT,
        sql::IMPACT_DELETE_ARCHIVED,
    )?;

    let pruned_applied = hot.execute(sql::APPLIED_PRUNE, params![now - ms("retention.applied_s")])? as u64;
    let pruned_runs = hot.execute(sql::RUN_PRUNE, params![now - ms("retention.schedule_runs_s"), "running"])? as u64;
    let mut pruned_rollups = 0;
    for (name, _, keep) in crate::storage::resolutions() {
        pruned_rollups += arch.execute(sql::ROLLUP_PRUNE, params![name, now - keep as i64])? as u64;
    }
    let listed = limits(&mut arch, now, apply)?;

    let delete_after = ms("retention.archive_delete_after_s");
    let mut archive_deleted = json!(null);
    if delete_after > 0 {
        let cutoff = now - delete_after;
        let tx = arch.transaction()?;
        let counts = [sql::ARCH_DELETE_MAIL, sql::ARCH_DELETE_KV, sql::ARCH_DELETE_IMPACT].map(|q| tx.execute(q, params![cutoff]).unwrap_or(0));
        tx.commit()?;
        archive_deleted = json!({"mailbox": counts[0], "kv": counts[1], "impact": counts[2]});
        crate::health::log_event("retention", "archive_delete", &archive_deleted.to_string());
    }

    let (mut checkpointed, mut vacuumed) = (true, true);
    for (c, name) in [(&hot, "storage.hot_file"), (&arch, "storage.archive_file")] {
        let checkpoint = || c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        let note = |e: rusqlite::Error| crate::health::log_event("retention", "compact_skipped", &e.to_string());
        checkpointed &= checkpoint().map_err(note).is_ok();
        let free = crate::procwatch::host::space_of(dir).map(|s| s.free);
        vacuumed &= vacuum_fits(free, size(&dir.join(defaults::text(name)))) && c.execute_batch("VACUUM").map_err(note).is_ok();
        checkpointed &= checkpoint().map_err(note).is_ok();
    }
    let report = json!({
        "moved_to_archive": {"mailbox": mail, "kv": kv, "impact": impact},
        "pruned": {"applied_write_ids": pruned_applied, "metric_rollups": pruned_rollups, "schedule_runs": pruned_runs},
        "archive_deleted": archive_deleted,
        "limits": listed,
        "checkpointed": checkpointed,
        "vacuumed": vacuumed,
        "before": before,
        "after": sizes(dir),
        "ts_ms": now,
    });
    hot.execute(sql::MAINT_LOG, params![now, report.to_string()])?;
    if pruned_applied > 0 {
        crate::health::log_event("retention", "prune", &defaults::render("msg.log_pruned", &[("n", &pruned_applied)]));
    }
    Ok(report)
}

/// Maintenance runs so far and when the last one ran (ms since the epoch, 0 when never).
pub fn stats(c: &Connection) -> (u64, u64) {
    c.query_row(sql::MAINT_STATS, [], |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, i64>(1)?.max(0) as u64))).unwrap_or((0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, Op, ProjVerb, TempDir};
    use crate::storage::ImpactEvent;

    fn count(c: &Connection, q: &str) -> i64 {
        c.query_row(q, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn inactive_rows_move_to_the_archive_and_active_ones_stay() {
        let d = TempDir::new("maint");
        let db = Db::open(&d.0).unwrap();
        let w = |verb: ProjVerb| db.write(Op::Proj { project: "/p".into(), write_id: String::new(), verb }).unwrap();
        w(ProjVerb::Put("consumed".into()));
        w(ProjVerb::Put("pending".into()));
        w(ProjVerb::Take);
        w(ProjVerb::Set { key: "gone".into(), value: "old".into(), expires_ms: Some(1) });
        w(ProjVerb::Set { key: "live".into(), value: "v".into(), expires_ms: None });
        for _ in 0..3 {
            db.write(Op::Impact(ImpactEvent { ts_ms: 1, kind: "block".into(), check: "git".into(), reason: "r".into(), project: "p".into() })).unwrap();
        }
        // a consumed message counts as old enough only after retention; age it by hand
        let hot = Connection::open(d.0.join("hot.db")).unwrap();
        hot.execute("UPDATE mailbox SET consumed_ms = 1 WHERE consumed_ms IS NOT NULL", []).unwrap();
        let r = run(&d.0).unwrap();
        assert_eq!(r["moved_to_archive"]["mailbox"], 1, "{r}");
        assert_eq!(r["moved_to_archive"]["kv"], 1, "{r}");
        assert_eq!(r["moved_to_archive"]["impact"], 3, "{r}");
        assert_eq!(count(&hot, "SELECT COUNT(*) FROM mailbox"), 1, "the pending message stays in hot.db");
        assert_eq!(count(&hot, "SELECT COUNT(*) FROM kv"), 1, "the live key stays");
        assert_eq!(count(&hot, "SELECT count FROM impact_totals"), 3, "totals stay exact after the events move");
        let arch = Connection::open(d.0.join("archive.db")).unwrap();
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM mailbox WHERE body = 'consumed'"), 1);
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM kv WHERE key = 'gone'"), 1);
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM impact"), 3);
        assert!(r["archive_deleted"].is_null(), "no hard delete unless configured (D26)");
        assert_eq!(stats(&hot).0, 1, "the run is recorded");
        let again = run(&d.0).unwrap();
        assert_eq!(again["moved_to_archive"]["mailbox"], 0, "a second run has nothing to move");
    }

    #[test]
    fn a_crash_between_copy_and_remove_loses_nothing_and_duplicates_nothing() {
        let d = TempDir::new("maint-crash");
        let db = Db::open(&d.0).unwrap();
        db.write(Op::Proj { project: "/p".into(), write_id: String::new(), verb: ProjVerb::Put("m".into()) }).unwrap();
        db.write(Op::Proj { project: "/p".into(), write_id: String::new(), verb: ProjVerb::Take }).unwrap();
        db.close();
        let hot = Connection::open(d.0.join("hot.db")).unwrap();
        hot.execute("UPDATE mailbox SET consumed_ms = 1", []).unwrap();
        // simulate the crash: the archive copy committed, hot.db still holds the row
        let arch = open_file(&d.0.join("archive.db"), "storage.archive_synchronous", sql::ARCHIVE_MIGRATIONS).unwrap();
        arch.execute(sql::ARCH_MAIL_INSERT, params![1, "/p", "m", 0, 1, 5]).unwrap();
        drop(arch);
        run(&d.0).unwrap();
        let arch = Connection::open(d.0.join("archive.db")).unwrap();
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM mailbox"), 1, "one copy, not two");
        assert_eq!(count(&hot, "SELECT COUNT(*) FROM mailbox"), 0);
    }

    fn seed_old(d: &Path) -> Connection {
        drop(Db::open(d).unwrap());
        let now = crate::health::now_ms() as i64;
        let arch = open_file(&d.join("archive.db"), "storage.archive_synchronous", sql::ARCHIVE_MIGRATIONS).unwrap();
        for (res, age_s) in [("minute", 7200i64), ("minute", 60), ("hour", 7200)] {
            arch.execute(sql::ROLLUP_SAVE, params![res, now - age_s * 1000, now - age_s * 1000, "{}"]).unwrap();
        }
        for (id, days) in [(1i64, 100i64), (2, 10)] {
            arch.execute(sql::ARCH_IMPACT_INSERT, params![id, now - days * 86_400_000, "block", "git", "r", "p", now]).unwrap();
        }
        arch.execute(sql::ARCH_MAIL_INSERT, params![1, "/p", "old message", 0, 1, 1]).unwrap();
        arch
    }

    fn held(a: &Connection) -> (i64, i64) {
        (count(a, "SELECT COUNT(*) FROM metrics_rollup"), count(a, "SELECT COUNT(*) FROM impact"))
    }

    #[test]
    fn list_mode_removes_nothing_new_and_apply_removes_exactly_what_it_named() {
        let d = TempDir::new("maint-limits");
        let arch = seed_old(&d.0);
        assert!(!apply_mode(), "shipped in list mode");
        let listed = run(&d.0).unwrap();
        assert_eq!(held(&arch), (3, 2), "list mode keeps everything: {listed}");
        assert_eq!(listed["limits"][0]["count"], 1, "{listed}");
        assert_eq!(listed["limits"][1]["count"], 1, "{listed}");
        assert_eq!(listed["limits"][0]["action"], "would_remove");
        let applied = run_mode(&d.0, true).unwrap();
        for i in 0..3 {
            assert_eq!(applied["limits"][i]["count"], listed["limits"][i]["count"], "{applied}");
            assert_eq!(applied["limits"][i]["bytes"], listed["limits"][i]["bytes"], "{applied}");
        }
        assert_eq!(applied["limits"][0]["action"], "removed");
        assert_eq!(held(&arch), (2, 1), "the old minute row and the old event are gone, the rest stay");
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM mailbox"), 1, "messages are never picked");
    }

    #[test]
    fn the_size_cap_takes_only_the_oldest_rollups() {
        let d = TempDir::new("maint-size");
        let arch = seed_old(&d.0);
        let now = crate::health::now_ms() as i64;
        let day = 86_400_000;
        let body = "x".repeat(defaults::num("retention.archive_max_bytes") as usize / 3);
        for i in 0..4i64 {
            let at = now - (20 - i) * day;
            arch.execute(sql::ROLLUP_SAVE, params!["hour", at, at, body]).unwrap();
        }
        let listed = run_mode(&d.0, false).unwrap();
        assert_eq!(listed["limits"][2]["count"], 2, "four rows of a third of the cap: two must go: {listed}");
        assert_eq!(listed["limits"][2]["cannot_fit"], false, "{listed}");
        assert_eq!(held(&arch).0, 7, "listed only");
        run_mode(&d.0, true).unwrap();
        let oldest = count(&arch, "SELECT MIN(ts_ms) FROM metrics_rollup WHERE LENGTH(body) > 2");
        assert_eq!(oldest, now - 18 * day, "the two oldest went");
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM mailbox"), 1);
    }

    #[test]
    fn the_size_cap_keeps_what_the_reports_read_and_says_it_cannot_fit() {
        let d = TempDir::new("maint-nofit");
        let arch = seed_old(&d.0);
        let now = crate::health::now_ms() as i64;
        let day = 86_400_000;
        let body = "x".repeat(defaults::num("retention.archive_max_bytes") as usize / 2);
        // the newest row before the window (where a report starts) and two inside it
        for at in [now - 9 * day, now - 2 * day, now - day] {
            arch.execute(sql::ROLLUP_SAVE, params!["hour", at, at, body]).unwrap();
        }
        let r = run_mode(&d.0, true).unwrap();
        assert_eq!(r["limits"][2]["count"], 0, "{r}");
        assert_eq!(r["limits"][2]["cannot_fit"], true, "{r}");
        assert_eq!(count(&arch, "SELECT COUNT(*) FROM metrics_rollup WHERE LENGTH(body) > 2"), 3);
    }

    #[test]
    fn only_a_clean_apply_in_every_file_removes() {
        assert!(acts("apply", Some("apply")));
        for (effective, on_disk) in
            [("list", Some("list")), ("Apply", Some("Apply")), ("delete", Some("delete")), ("", None), ("apply", Some("list")), ("apply", None)]
        {
            assert!(!acts(effective, on_disk), "{effective} {on_disk:?}");
        }
        let d = TempDir::new("mode");
        let (shipped, user, settings) = (d.0.join("storage.toml"), d.0.join("config.toml"), d.0.join("settings.json"));
        let write = |p: &Path, t: &str| std::fs::write(p, t).unwrap();
        let said = || scan(&shipped, &user, Some(&settings)).map(|s| s.said);
        assert_eq!(said(), Err(shipped.clone()), "no shipped file");
        write(&shipped, "[retention.mode]\nvalue = \"apply\"\n");
        assert_eq!(said(), Ok(Some("apply".into())));
        write(&user, "[retention]\nmode = \"list\"\n");
        assert_eq!(said(), Ok(Some("list".into())));
        write(&user, "[retention]\nmode = \"list\"\n[broken");
        assert_eq!(said(), Err(user.clone()), "a broken edit");
        write(&user, "[retention]\nmode = \"apply\"\n");
        write(&settings, "{\"retention\": {\"mode\": \"list\"}}");
        assert_eq!(said(), Ok(Some("list".into())));
        write(&settings, "{\"retention\": ");
        assert_eq!(said(), Err(settings.clone()), "a broken edit");
        write(&settings, "{}");
        write(&shipped, "[retention.mode]\nvalue = \"apply\n");
        assert_eq!(said(), Err(shipped.clone()), "a broken edit");
    }

    #[test]
    fn a_limit_an_owner_file_cannot_give_as_written_is_named() {
        let d = TempDir::new("mode-keys");
        let (shipped, user, settings) = (d.0.join("storage.toml"), d.0.join("config.toml"), d.0.join("settings.json"));
        let write = |p: &Path, t: &str| std::fs::write(p, t).unwrap();
        write(&shipped, "[retention.mode]\nvalue = \"apply\"\n");
        let fault = || scan(&shipped, &user, Some(&settings)).unwrap().fault;
        for (text, key) in [
            ("[retention]\nmode = \"apply\"\nrollup_minute_keep_s = \"86400\"\n", "retention.rollup_minute_keep_s"),
            ("retention.rollup_minute_keep_s = 1\n", "retention.rollup_minute_keep_s"),
            ("[retention]\nrollup_keep = 86400\n", "retention.rollup_keep"),
            ("retention = 5\n", "retention"),
            ("[backup]\nkeep_copies = 0\n", "backup.keep_copies"),
            ("[[retention.files]]\nage = 1\n", "retention.files.age"),
        ] {
            write(&user, text);
            assert_eq!(fault(), Some((user.clone(), key.to_string())), "{text}");
        }
        write(&user, "[retention]\nmode = \"apply\"\nrollup_minute_keep_s = 86400\n[other]\nunknown = 1\n");
        assert_eq!(fault(), None, "other sections are not judged here");
        write(&user, "");
        for (text, key) in [
            (r#"{"retention": {"mode": "apply", "rollup_minute_keep_s": "86400"}}"#, "retention.rollup_minute_keep_s"),
            (r#"{"retention": {"rollup_minute_keep_s": 1}}"#, "retention.rollup_minute_keep_s"),
            (r#"{"retention.rollup_minute_keep_s": 86400}"#, "retention.rollup_minute_keep_s"),
            (r#"{"retention": {"files": []}}"#, "retention.files"),
            (r#"{"retention": {"mode": null}}"#, "retention.mode"),
            (r#"{"retention": {"typo": 1}}"#, "retention.typo"),
            (r#"{"backup": 3}"#, "backup"),
            (r#"{"backup": {"max_bytes": 1.5}}"#, "backup.max_bytes"),
        ] {
            write(&settings, text);
            assert_eq!(fault(), Some((settings.clone(), key.to_string())), "{text}");
        }
        write(&settings, r#"{"retention": {"rollup_minute_keep_s": 86400}, "other": {"x": null}}"#);
        assert_eq!(fault(), None);
    }

    #[test]
    fn a_limit_that_is_not_the_loaded_one_holds_and_an_edit_is_seen() {
        let d = TempDir::new("mode-loaded");
        let (shipped, user) = (d.0.join("storage.toml"), d.0.join("config.toml"));
        let write = |t: &str| std::fs::write(&user, t).unwrap();
        std::fs::write(&shipped, "[retention.mode]\nvalue = \"list\"\n").unwrap();
        let held = || not_loaded(&scan_cached(&shipped, &user, None).unwrap(), &shipped).map(|f| f.1);
        assert_eq!(held(), None, "no owner file");
        write(&format!("retention.rollup_minute_keep_s = {}\n", defaults::num("retention.rollup_minute_keep_s")));
        assert_eq!(held(), None, "the loaded value");
        write("retention.rollup_minute_keep_s = 9999\n");
        assert_eq!(held().as_deref(), Some("retention.rollup_minute_keep_s"), "an edit of the same size");
        std::fs::remove_file(&user).unwrap();
        assert_eq!(held(), None, "gone again");
    }

    #[test]
    fn a_volume_with_little_room_is_not_vacuumed() {
        assert!(!vacuum_fits(Some(0), 1) && !vacuum_fits(Some(1 << 30), 1 << 30));
        assert!(vacuum_fits(Some(u64::MAX), 1 << 30) && vacuum_fits(None, 1 << 30));
    }

    #[test]
    fn the_impact_cap_moves_the_oldest_events() {
        let d = TempDir::new("maint-cap");
        drop(Db::open(&d.0).unwrap()); // create and migrate
        let cap = defaults::num("retention.impact_hot_rows") as i64;
        let now = crate::health::now_ms() as i64;
        let mut hot = Connection::open(d.0.join("hot.db")).unwrap();
        let tx = hot.transaction().unwrap();
        for i in 0..cap + 5 {
            tx.execute(sql::IMPACT_INSERT, params![now, "block", "", i.to_string(), "p"]).unwrap();
        }
        tx.commit().unwrap();
        let r = run(&d.0).unwrap();
        assert_eq!(r["moved_to_archive"]["impact"], 5, "{r}");
        assert_eq!(count(&hot, "SELECT COUNT(*) FROM impact"), cap);
        assert_eq!(count(&hot, "SELECT MIN(CAST(reason AS INTEGER)) FROM impact"), 5, "the oldest moved first");
    }
}
