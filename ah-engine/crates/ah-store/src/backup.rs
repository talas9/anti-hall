//! Backup and restore (D27): `ah-engine backup` and `ah-engine restore`.
//!
//! **Backup** copies hot.db and archive.db with SQLite's online backup API, so the snapshot is consistent even while the
//! daemon writes (a copy that a write interrupts starts over). The copy is then scrubbed: text columns that can hold
//! what agents wrote (message bodies, values, recorded results) go through the same scrubber as diagnostics (secrets
//! and the home path removed, `health.scrub_patterns`), and the file is VACUUMed so the unscrubbed pages are gone, then
//! checked with `PRAGMA integrity_check`. Project keys are kept as they are, because a restore needs them to find each
//! project's data; the snapshot directory is private (0700). A `manifest.json` lists the files. Tables in
//! `backup.omit_tables` (derived metric history) are left empty. Older copies in the backups folder are pruned to
//! `backup.keep_copies` and `backup.max_bytes` when `retention.mode` is apply; pre-restore snapshots never are.
//!
//! **Restore** first takes an unscrubbed snapshot of the current state into a `pre-restore-<time>` directory, which it
//! never deletes, then stops the daemon, takes the daemon's singleton lock so none can start, and copies each database
//! from the snapshot into place with the same backup API (WAL-safe). The next hook call starts a daemon on the restored
//! state. A database the snapshot lacks is left as it is.
use crate::db::open_file;
use crate::defaults;
use crate::error::DbError;
use crate::sql;
use rusqlite::backup::Backup;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The two database file names, as shipped.
fn db_files() -> [&'static str; 2] {
    [defaults::text("storage.hot_file"), defaults::text("storage.archive_file")]
}

/// Copy the database at `src` to the new file `dst` with the online backup API.
fn copy(src: &Path, dst: &Path) -> Result<(), DbError> {
    let from = Connection::open_with_flags(src, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    from.busy_timeout(defaults::millis("storage.busy_timeout_ms"))?;
    let mut to = Connection::open(dst)?;
    Backup::new(&from, &mut to)?.run_to_completion(defaults::num("backup.pages_per_step") as i32, defaults::millis("backup.pause_ms"), None)?;
    // a snapshot is one self-contained file, not a database plus a WAL
    to.pragma_update(None, "journal_mode", defaults::text("backup.journal_mode"))?;
    Ok(())
}

/// Scrub every text column listed in `backup.scrub_columns` (`table.column`) that exists in `c`, then VACUUM so no
/// unscrubbed page is left in the file. Returns how many rows changed. Equal values scrub to equal values, so each
/// distinct value is rewritten once wherever it occurs (this also works for tables without a rowid).
fn scrub(c: &Connection) -> Result<u64, DbError> {
    let mut changed = 0;
    for tc in defaults::list("backup.scrub_columns") {
        let Some((table, col)) = tc.split_once('.') else { continue };
        let exists: bool = c.query_row(sql::TABLE_EXISTS, params![table], |r| r.get(0))?;
        if !exists {
            continue;
        }
        let fill = |q: &str| q.replace("{table}", table).replace("{col}", col);
        let values: Vec<String> = {
            let mut st = c.prepare(&fill(sql::SCRUB_SELECT))?;
            let it = st.query_map([], |r| r.get(0))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let mut up = c.prepare(&fill(sql::SCRUB_UPDATE))?;
        for text in values {
            let clean = crate::health::scrub(&text);
            if clean != text {
                changed += up.execute(params![text, clean])? as u64;
            }
        }
    }
    c.execute_batch("VACUUM")?;
    Ok(changed)
}

fn integrity(c: &Connection) -> Result<String, DbError> {
    Ok(c.query_row("PRAGMA integrity_check", [], |r| r.get(0))?)
}

fn stamp() -> String {
    crate::health::now_ms().to_string()
}

/// Empty the `backup.omit_tables` tables of a copy (the schema stays, so a restore works).
fn omit(c: &Connection) -> Result<(), DbError> {
    for table in defaults::list("backup.omit_tables") {
        let exists: bool = c.query_row(sql::TABLE_EXISTS, params![table], |r| r.get(0))?;
        if exists {
            c.execute(&sql::OMIT_TABLE.replace("{table}", table), [])?;
        }
    }
    Ok(())
}

/// Snapshot both databases of `dir` into `dest` (created, private). `scrubbed` runs the scrubber and leaves out
/// `backup.omit_tables`; a pre-restore copy does neither, because it must be able to bring back exactly what was there.
pub fn snapshot(dir: &Path, dest: &Path, scrubbed: bool) -> Result<Value, DbError> {
    let io = |e: String| DbError::Sql(e);
    crate::limits::ensure_private_dir(dest.parent().unwrap_or(dest)).map_err(|e| io(e.to_string()))?;
    crate::limits::ensure_private_dir(dest).map_err(|e| io(e.to_string()))?;
    let mut files = vec![];
    for name in db_files() {
        let src = dir.join(name);
        if !src.exists() {
            continue;
        }
        let dst = dest.join(name);
        copy(&src, &dst)?;
        let c = Connection::open(&dst)?;
        let changed = if scrubbed {
            omit(&c)?; // before the scrubber, whose VACUUM drops the emptied pages
            scrub(&c)?
        } else {
            0
        };
        let check = integrity(&c)?;
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        drop(c);
        let bytes = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
        files.push(json!({"name": name, "bytes": bytes, "schema_version": version, "integrity": check, "values_scrubbed": changed}));
    }
    let manifest = json!({
        "created_ms": crate::health::now_ms(),
        "engine_version": crate::version(),
        "scrubbed": scrubbed,
        "omitted_tables": if scrubbed { defaults::list("backup.omit_tables") } else { vec![] },
        "files": files,
        "path": dest.to_string_lossy(),
    });
    std::fs::write(dest.join(defaults::text("backup.manifest_file")), manifest.to_string()).map_err(|e| io(e.to_string()))?;
    Ok(manifest)
}

/// `ah-engine backup [--to <dir>]`: a scrubbed snapshot, by default in `backups/<ms>` inside the state directory.
pub fn backup(dir: &Path, to: Option<&Path>) -> Result<Value, DbError> {
    let dest = to.map(Path::to_path_buf).unwrap_or_else(|| dir.join(defaults::text("files.backups_dir")).join(stamp()));
    if dest.join(defaults::text("backup.manifest_file")).exists() {
        return Err(DbError::Sql(defaults::render("msg.backup_exists", &[("path", &dest.display())])));
    }
    // only a folder made here is removed when the backup fails: `--to` may name one that holds other things
    crate::limits::ensure_private_dir(dest.parent().unwrap_or(&dest)).map_err(|e| DbError::Sql(e.to_string()))?;
    let made = std::fs::create_dir(&dest).is_ok();
    // a copy that cannot stand in for the live databases is a failure, and nothing older is pruned on its account
    let copied = snapshot(dir, &dest, true).and_then(|manifest| match incomplete(dir, &dest, false) {
        Some(why) => Err(DbError::Sql(defaults::render("msg.backup_incomplete", &[("path", &dest.display()), ("why", &why)]))),
        None => Ok(manifest),
    });
    if copied.is_err()
        && made
        && let Err(e) = std::fs::remove_dir_all(&dest)
    {
        crate::health::log_event("retention", "backup_partial_kept", &e.to_string());
    }
    let mut manifest = copied?;
    if to.is_none() {
        manifest["older_copies"] = prune_copies(dir, crate::maintain::apply_mode());
    }
    Ok(manifest)
}

/// What a snapshot's manifest says, when it can be read.
fn manifest_of(copy: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(copy.join(defaults::text("backup.manifest_file"))).ok()?).ok()
}

/// Why the snapshot in `copy` is not a whole copy of the databases in `dir`, or `None` when it is: it holds hot.db and
/// every database `dir` has, its manifest recorded each as `ok`, and each file still has the size recorded. With
/// `recheck`, each is also integrity-checked again, as it may have been damaged since.
fn incomplete(dir: &Path, copy: &Path, recheck: bool) -> Option<String> {
    let Some(manifest) = manifest_of(copy) else { return Some(defaults::text("backup.manifest_file").into()) };
    let listed = manifest["files"].as_array().map(Vec::as_slice).unwrap_or_default();
    let hot = db_files()[0];
    for name in db_files() {
        let Some(file) = listed.iter().find(|f| f["name"] == name) else {
            if name == hot || dir.join(name).exists() {
                return Some(name.into());
            }
            continue;
        };
        let p = copy.join(name);
        let sized = std::fs::metadata(&p).is_ok_and(|m| m.is_file() && Some(m.len()) == file["bytes"].as_u64());
        let sound = !recheck || Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY).is_ok_and(|c| integrity(&c).is_ok_and(|r| r == "ok"));
        if file["integrity"] != "ok" || !sized || !sound {
            return Some(name.into());
        }
    }
    None
}

/// Bytes of the files directly in a snapshot directory.
fn copy_bytes(p: &Path) -> u64 {
    std::fs::read_dir(p).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

/// Select the backups in the state directory's backups folder past `backup.keep_copies` or `backup.max_bytes`, and with
/// `apply` remove them. Only real directories named by a timestamp and holding a manifest count, so pre-restore
/// snapshots, `--to` directories and anything else are never touched; the newest copy always stays, and unless it checks
/// out as whole right now nothing is removed at all.
pub fn prune_copies(dir: &Path, apply: bool) -> Value {
    let root = dir.join(defaults::text("files.backups_dir"));
    let mut copies: Vec<(u64, PathBuf)> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) // a symlink is not a directory here
        .filter_map(|e| Some((e.file_name().to_str()?.parse::<u64>().ok()?, e.path())))
        .filter(|(_, p)| p.join(defaults::text("backup.manifest_file")).is_file())
        // a pre-restore copy is unscrubbed, whatever an owner's prefix made of its name
        .filter(|(_, p)| manifest_of(p).is_none_or(|m| m["scrubbed"] != false))
        .collect();
    copies.sort_by_key(|c| std::cmp::Reverse(c.0));
    let (keep, cap) = (defaults::num("backup.keep_copies") as usize, defaults::num("backup.max_bytes"));
    let (mut held, mut bytes, mut names) = (0u64, 0u64, vec![]);
    let over = copies.len() > keep || copies.iter().map(|c| copy_bytes(&c.1)).sum::<u64>() > cap;
    let unverified = over && copies.len() > 1 && copies.first().is_some_and(|c| incomplete(dir, &c.1, true).is_some());
    for (i, (stamp, path)) in copies.iter().enumerate().filter(|_| !unverified) {
        let size = copy_bytes(path);
        if i == 0 || (i < keep && held.saturating_add(size) <= cap) {
            held = held.saturating_add(size);
            continue;
        }
        if apply && let Err(e) = remove_copy(path) {
            crate::health::log_event("retention", "backup_copy_kept", &e.to_string());
            continue;
        }
        bytes = bytes.saturating_add(size);
        names.push(stamp.to_string());
    }
    let mut line = crate::maintain::rule_report("backup_copies", names.len(), bytes, apply);
    line["names"] = json!(names);
    if unverified {
        line["skipped"] = json!("newest_unverified");
    }
    line
}

/// Remove one snapshot directory, its manifest last: a reader that found the manifest first then knows every file it
/// should have found.
fn remove_copy(copy: &Path) -> std::io::Result<()> {
    let manifest = std::ffi::OsStr::new(defaults::text("backup.manifest_file"));
    for entry in std::fs::read_dir(copy)? {
        let entry = entry?;
        if entry.file_name() != manifest && !entry.file_type()?.is_dir() {
            std::fs::remove_file(entry.path())?;
        }
    }
    std::fs::remove_dir_all(copy)
}

/// Stop the daemon (if one answers) and wait until it is gone, then hold its singleton lock so none starts while
/// the databases are swapped. The lock is released when the returned file is dropped.
fn quiesce(dir: &Path) -> Result<std::fs::File, DbError> {
    let sock = crate::paths::socket_in(dir);
    crate::spool::exchange(&sock, b"CTL stop\n", defaults::millis("client.ctl_timeout_ms")); // keep: the daemon may already be gone
    let lock_path = crate::paths::lock_for(&sock);
    let f = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&lock_path).map_err(|e| DbError::Sql(e.to_string()))?;
    let t = Instant::now();
    while t.elapsed() < defaults::millis("backup.stop_wait_ms") {
        // SAFETY: `f` is an open file owned by this scope, so its descriptor is valid; `flock` takes only the descriptor and a flag.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(f);
        }
        std::thread::sleep(Duration::from_millis(defaults::num("daemon.lock_poll_ms")));
    }
    Err(DbError::Sql(defaults::text("msg.restore_daemon_busy").to_string()))
}

/// A snapshot checked and held open: the source of a swap.
struct Sources {
    from: PathBuf,
    dbs: Vec<(&'static str, Connection)>,
    omitted: Vec<String>,
}

/// Open and check every database of the snapshot in `from` before anything changes. The connections opened here are the
/// ones copied from, so a snapshot pruned meanwhile cannot leave the swap half done.
fn open_sources(from: &Path) -> Result<Sources, DbError> {
    let manifest = manifest_of(from).unwrap_or(Value::Null);
    let mut dbs = vec![];
    for name in db_files() {
        let p = from.join(name);
        if !p.exists() {
            continue;
        }
        let c = Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let check = integrity(&c)?;
        if check != "ok" {
            return Err(DbError::Sql(defaults::render("msg.restore_damaged", &[("path", &p.display()), ("check", &check)])));
        }
        let version: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let known = if name == db_files()[0] { sql::HOT_MIGRATIONS.len() } else { sql::ARCHIVE_MIGRATIONS.len() };
        if version > known as i64 {
            return Err(DbError::Schema { db: name.to_string(), found: version, known });
        }
        dbs.push((name, c));
    }
    if !dbs.iter().any(|d| d.0 == db_files()[0]) {
        return Err(DbError::Sql(defaults::render("msg.restore_no_hot", &[("path", &from.display())])));
    }
    let listed = manifest["files"].as_array().map(Vec::as_slice).unwrap_or_default();
    if let Some(gone) = listed.iter().filter_map(|f| f["name"].as_str()).find(|n| !dbs.iter().any(|d| d.0 == *n)) {
        return Err(DbError::Sql(defaults::render("msg.restore_incomplete", &[("path", &from.display()), ("name", &gone)])));
    }
    let omitted = manifest["omitted_tables"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(Value::as_str).map(String::from).collect();
    Ok(Sources { from: from.to_path_buf(), dbs, omitted })
}

/// `ah-engine restore <snapshot>`: keep the current state as a pre-restore snapshot (never deleted), then swap.
pub fn restore(dir: &Path, from: &Path) -> Result<Value, DbError> {
    swap(dir, open_sources(from)?)
}

fn swap(dir: &Path, sources: Sources) -> Result<Value, DbError> {
    let Sources { from, dbs, omitted } = sources;
    let _lock = quiesce(dir)?;
    let pre: PathBuf = dir.join(defaults::text("files.backups_dir")).join(format!("{}{}", defaults::text("backup.pre_restore_prefix"), stamp()));
    let kept = snapshot(dir, &pre, false)?;
    let mut restored = vec![];
    for (name, src) in dbs {
        let migrations = if name == db_files()[0] { sql::HOT_MIGRATIONS } else { sql::ARCHIVE_MIGRATIONS };
        let sync = if name == db_files()[0] { "storage.hot_synchronous" } else { "storage.archive_synchronous" };
        let mut live = Connection::open(dir.join(name))?;
        live.busy_timeout(defaults::millis("storage.busy_timeout_ms"))?;
        Backup::new(&src, &mut live)?.run_to_completion(defaults::num("backup.pages_per_step") as i32, defaults::millis("backup.pause_ms"), None)?;
        drop((src, live));
        // the copy carries the snapshot's journal mode and schema version: reopen with the shipped settings (WAL) and
        // bring the schema up to this build's migrations
        let live = open_file(&dir.join(name), sync, migrations)?;
        let check = integrity(&live)?;
        live.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        restored.push(json!({"name": name, "integrity": check}));
    }
    crate::health::log_event("restore", "-", &defaults::render("msg.log_restored", &[("from", &from.display()), ("kept", &pre.display())]));
    let mut out = json!({"restored_from": from.to_string_lossy(), "restored": restored, "pre_restore_snapshot": kept});
    if !omitted.is_empty() {
        out["notice"] = json!(defaults::render("msg.restore_omitted", &[("tables", &omitted.join(", ")), ("kept", &pre.display())]));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Db, Op, ProjVerb, TempDir};

    fn put(db: &Db, body: &str) {
        db.write(Op::Proj { project: "/p".into(), write_id: String::new(), verb: ProjVerb::Put(body.into()) }).unwrap();
    }

    fn bodies(p: &Path) -> Vec<String> {
        let c = Connection::open(p).unwrap();
        let mut st = c.prepare("SELECT body FROM mailbox ORDER BY id").unwrap();

        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    }

    #[test]
    fn a_backup_is_consistent_scrubbed_and_self_contained() {
        let d = TempDir::new("bk");
        let db = Db::open(&d.0).unwrap();
        put(&db, "plain message");
        put(&db, "token=ghp_abcdefghijklmnopqrstuvwxyz0123456789 here");
        db.archive(|_| Ok(())).unwrap();
        let out = d.0.join("snap");
        let m = backup(&d.0, Some(&out)).unwrap();
        assert_eq!(m["scrubbed"], true);
        assert_eq!(m["files"].as_array().unwrap().len(), 2, "{m}");
        assert!(m["files"].as_array().unwrap().iter().all(|f| f["integrity"] == "ok"));
        let b = bodies(&out.join("hot.db"));
        assert_eq!(b[0], "plain message");
        assert!(!b[1].contains("ghp_"), "secrets are scrubbed: {}", b[1]);
        let raw = std::fs::read(out.join("hot.db")).unwrap();
        assert!(!raw.windows(4).any(|w| w == b"ghp_"), "no unscrubbed page is left in the file");
        assert!(!out.join("hot.db-wal").exists(), "one file per database");
        assert!(bodies(&d.0.join("hot.db"))[1].contains("ghp_"), "the live database is untouched");
        assert!(backup(&d.0, Some(&out)).is_err(), "an existing snapshot is never overwritten");
    }

    #[test]
    fn restore_keeps_the_current_state_then_swaps() {
        let d = TempDir::new("rs");
        let db = Db::open(&d.0).unwrap();
        put(&db, "before");
        let snap = d.0.join("snap");
        backup(&d.0, Some(&snap)).unwrap();
        put(&db, "after the backup");
        db.close();
        drop(db);
        let r = restore(&d.0, &snap).unwrap();
        assert_eq!(bodies(&d.0.join("hot.db")), vec!["before"], "the live state is the snapshot's");
        let kept = PathBuf::from(r["pre_restore_snapshot"]["path"].as_str().unwrap());
        assert_eq!(bodies(&kept.join("hot.db")), vec!["before", "after the backup"], "the state before the restore is kept, unscrubbed");
        let db = Db::open(&d.0).unwrap();
        put(&db, "works after restore");
        assert_eq!(bodies(&d.0.join("hot.db")).len(), 2);
        let mode: String = db.read(|c| c.query_row("PRAGMA journal_mode", [], |r| r.get(0))).unwrap();
        assert_eq!(mode.to_lowercase(), "wal", "the live database is back in WAL");
    }

    #[test]
    fn a_backup_leaves_metric_history_out_and_still_restores() {
        let d = TempDir::new("bk-omit");
        let db = Db::open(&d.0).unwrap();
        put(&db, "kept");
        db.archive(|c| Ok(c.execute(sql::ROLLUP_SAVE, params!["hour", 1, 1, "x".repeat(1 << 20)]).map(|_| ())?)).unwrap();
        let snap = d.0.join("snap");
        backup(&d.0, Some(&snap)).unwrap();
        assert!(std::fs::metadata(snap.join("archive.db")).unwrap().len() < 1 << 19, "the history is not in the copy");
        db.close();
        drop(db);
        let r = restore(&d.0, &snap).unwrap();
        assert_eq!(bodies(&d.0.join("hot.db")), vec!["kept"]);
        let db = Db::open(&d.0).unwrap();
        let rows = |p: &Path| Connection::open(p).unwrap().query_row("SELECT COUNT(*) FROM metrics_rollup", [], |r| r.get::<_, i64>(0)).unwrap();
        db.archive(|c| Ok(c.execute(sql::ROLLUP_SAVE, params!["hour", 2, 2, "{}"]).map(|_| ())?)).unwrap();
        assert_eq!(rows(&d.0.join("archive.db")), 1, "the restored archive takes new rows");
        let kept = PathBuf::from(r["pre_restore_snapshot"]["path"].as_str().unwrap());
        assert_eq!(rows(&kept.join("archive.db")), 1, "the history before the restore is in the pre-restore copy");
    }

    fn fake_copy(p: &Path) {
        std::fs::create_dir_all(p).unwrap();
        let c = Connection::open(p.join("hot.db")).unwrap();
        c.execute_batch("CREATE TABLE IF NOT EXISTS t (x)").unwrap();
        drop(c);
        let bytes = std::fs::metadata(p.join("hot.db")).unwrap().len();
        std::fs::write(p.join("manifest.json"), json!({"files": [{"name": "hot.db", "bytes": bytes, "integrity": "ok"}]}).to_string()).unwrap();
    }

    #[test]
    fn a_failed_backup_removes_only_the_folder_it_made() {
        let d = TempDir::new("bk-failed");
        std::fs::write(d.0.join("hot.db"), b"not a database, long enough to be read as one and refused").unwrap();
        let fresh = d.0.join("made");
        assert!(backup(&d.0, Some(&fresh)).is_err());
        assert!(!fresh.exists(), "the partial copy is gone");
        let theirs = d.0.join("theirs");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("keep.txt"), "x").unwrap();
        assert!(backup(&d.0, Some(&theirs)).is_err());
        assert!(theirs.join("keep.txt").exists(), "a folder that was there stays");
    }

    #[test]
    fn a_damaged_or_partial_newest_copy_keeps_every_older_one() {
        let d = TempDir::new("bk-damaged");
        let root = d.0.join("backups");
        let all = ["100", "200", "300", "400"];
        all.iter().for_each(|n| fake_copy(&root.join(n)));
        let newest = root.join("400").join("hot.db");
        let good = std::fs::read(&newest).unwrap();
        let mut garbled = good.clone();
        garbled.iter_mut().skip(100).for_each(|b| *b = 0xff);
        for bad in [garbled, good[..good.len() / 2].to_vec()] {
            std::fs::write(&newest, bad).unwrap();
            let line = prune_copies(&d.0, true);
            assert_eq!((line["count"].as_u64(), line["skipped"].as_str()), (Some(0), Some("newest_unverified")), "{line}");
        }
        std::fs::write(&newest, good).unwrap();
        std::fs::write(d.0.join("archive.db"), b"x").unwrap();
        assert_eq!(prune_copies(&d.0, true)["count"], 0, "the state has a database the newest copy lacks");
        assert!(all.iter().all(|n| root.join(n).join("hot.db").exists()));
    }

    #[test]
    fn a_backup_of_a_state_without_hot_db_fails_and_prunes_nothing() {
        let d = TempDir::new("bk-nohot");
        let root = d.0.join("backups");
        ["100", "200", "300"].iter().for_each(|n| fake_copy(&root.join(n)));
        assert!(backup(&d.0, None).is_err());
        assert!(["100", "200", "300"].iter().all(|n| root.join(n).exists()));
    }

    #[test]
    fn a_snapshot_removed_after_it_was_opened_still_comes_back_whole_and_says_what_is_empty() {
        let d = TempDir::new("rs-race");
        let db = Db::open(&d.0).unwrap();
        put(&db, "before");
        db.archive(|c| Ok(c.execute(sql::ROLLUP_SAVE, params!["hour", 1, 1, "{}"]).map(|_| ())?)).unwrap();
        let snap = d.0.join("snap");
        backup(&d.0, Some(&snap)).unwrap();
        put(&db, "after");
        db.close();
        drop(db);
        let sources = open_sources(&snap).unwrap();
        remove_copy(&snap).unwrap();
        let r = swap(&d.0, sources).unwrap();
        assert_eq!(r["restored"].as_array().unwrap().len(), 2, "{r}");
        assert_eq!(bodies(&d.0.join("hot.db")), vec!["before"]);
        let kept = r["pre_restore_snapshot"]["path"].as_str().unwrap();
        let notice = r["notice"].as_str().unwrap();
        assert!(notice.contains("metrics_rollup") && notice.contains(kept), "{notice}");
    }

    #[test]
    fn a_snapshot_missing_a_listed_database_changes_nothing() {
        let d = TempDir::new("rs-half");
        let db = Db::open(&d.0).unwrap();
        put(&db, "live");
        db.archive(|_| Ok(())).unwrap();
        let snap = d.0.join("snap");
        backup(&d.0, Some(&snap)).unwrap();
        std::fs::remove_file(snap.join("archive.db")).unwrap();
        assert!(restore(&d.0, &snap).is_err());
        assert!(!d.0.join("backups").exists(), "nothing was touched");
    }

    #[test]
    fn older_copies_are_listed_then_removed_and_nothing_else_is() {
        let d = TempDir::new("bk-prune");
        let root = d.0.join("backups");
        for name in ["100", "200", "300", "400", "pre-restore-50", "mine"] {
            fake_copy(&root.join(name));
        }
        std::fs::create_dir_all(root.join("500")).unwrap(); // no manifest: not a backup
        std::os::unix::fs::symlink(root.join("mine"), root.join("600")).unwrap();
        let there = |n: &str| root.join(n).exists();
        let listed = prune_copies(&d.0, false);
        assert_eq!(listed["names"], json!(["200", "100"]), "{listed}");
        assert!(["100", "200"].iter().all(|n| there(n)), "list mode removes nothing");
        let applied = prune_copies(&d.0, true);
        assert_eq!(applied["names"], listed["names"]);
        assert!(!there("100") && !there("200"));
        assert!(["300", "400", "500", "600", "pre-restore-50", "mine"].iter().all(|n| there(n)));
    }

    #[test]
    fn a_damaged_or_newer_snapshot_is_refused_before_anything_changes() {
        let d = TempDir::new("rs-bad");
        let snap = d.0.join("snap");
        std::fs::create_dir_all(&snap).unwrap();
        assert!(restore(&d.0, &snap).is_err(), "no hot.db in the snapshot");
        let c = Connection::open(snap.join("hot.db")).unwrap();
        c.pragma_update(None, "user_version", 999).unwrap();
        drop(c);
        assert!(matches!(restore(&d.0, &snap), Err(DbError::Schema { .. })));
        assert!(!d.0.join("backups").exists(), "nothing was touched");
    }
}
