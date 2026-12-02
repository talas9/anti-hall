//! A read-only reader of the DevSwarm desktop app's own database, ported from `companion/lib/devswarm-app-db.js`
//! (`readSnapshot`, `builderStates`, `appArchivedVerdict` and the cross-invocation cache). The database is the ground
//! truth for archive state: a builder is archived when `isActive = 0` and `isHidden = 1`.
//!
//! The reader opens the file read-only and never waits for a lock (Node's `node:sqlite` does not either): a missing,
//! unreadable, locked or unexpected database is `Ok(None)`, "no opinion", exactly as Node's `null`. Values are converted
//! the way JavaScript converts them (`Number(v)` / `String(v)` of text, blobs and floats), a relative worktree path
//! resolves against the working directory, and a cache file of any shape is read key by key as `Object.keys` does.
//!
//! The one write is Node's cross-invocation cache (`<devswarm root>/cache/app-archived.json`, 30 s, keyed by the database's
//! mtime and size and its `-wal` file's). It is returned to the caller as a [`CacheWrite`] so the verb can perform it after
//! its own commit point, never before.
// Discard triage (E3): every `.ok()` / `harmless` in this file is a deliberate keep: Node's reader is fail-open (a throw is
// `null`) and its cache write is best effort (`try { ... } catch (_) {}`).
use crate::checks::guardkit::jsval::to_number;
use crate::checks::guardkit::ojson::OVal;
use crate::checks::guardkit::text::js_trim;
use crate::defaults;
use crate::meshw::common::{Obj, n, s};
use crate::meshw::ident::{self, Env, R};
use crate::meshw::idlock::devswarm_root;
use rusqlite::types::ValueRef;
use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// One builder as `builderStates` reports it (`archived` is null only for a row read back from a cache file that says so).
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    /// The builder id.
    pub id: String,
    /// `isActive = 1`.
    pub active: bool,
    /// `Some(true)` archived, `Some(false)` not, `None` unknown.
    pub archived: Option<bool>,
    /// The worktree, `normPath`ed.
    pub worktree: Option<String>,
    /// `builderType`.
    pub builder_type: Option<String>,
    /// `branchName` (read from the database only; a cache file does not hold it).
    pub branch: Option<String>,
    /// `label`, the workspace title (read from the database only; a cache file does not hold it).
    pub label: Option<String>,
}

/// The cache file the verb writes after its own commit point.
#[derive(Debug)]
pub struct CacheWrite {
    target: PathBuf,
    text: String,
}

impl CacheWrite {
    /// `writeCrossCache`'s write: tmp then rename, any failure swallowed.
    pub fn perform(&self) {
        let mut tmp = self.target.as_os_str().to_os_string();
        tmp.push(format!(".{}{}", std::process::id(), defaults::text("mesh_write.tmp_suffix")));
        let tmp = PathBuf::from(tmp);
        let r = (|| -> std::io::Result<()> {
            if let Some(d) = self.target.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(&tmp, &self.text)?;
            std::fs::rename(&tmp, &self.target)
        })();
        if r.is_err() {
            crate::discard::harmless(std::fs::remove_file(&tmp)); // keep: a failed cache write is swallowed, a staged temp must not leak
        }
    }
}

/// What a lookup found: the states plus the cache write it owes (None when the cache served it, or caching is off).
#[derive(Debug)]
pub struct Found {
    /// `builderStates`' map, in Node's iteration order.
    pub states: Vec<State>,
    /// The cache write to perform after the verb's commit point.
    pub cache: Option<CacheWrite>,
}

/// A source of the app harness (`mesh_write.app_harness`) that `key` (a `mesh_write.app_src_*` setting) names: the table and
/// columns of one app-database table. `None`: that harness or source is not there (the reader then has no opinion).
pub fn source(key: &str) -> Option<crate::harness::schema::SqlSource> {
    crate::harness::load::current().get(defaults::text("mesh_write.app_harness"))?.file.sources.get(defaults::text(key)).cloned()
}

/// The columns `table` has (through the seam); `None` when the table is not there or the database could not be asked.
pub(crate) fn col_set(conn: &rusqlite::Connection, table: &str) -> Option<Vec<String>> {
    crate::harness::sql::table_columns(conn, table).ok().filter(|c| !c.is_empty())
}

/// `selectPresent`'s SELECT through the seam: the SCHEMA fields the table has, in schema order, the prompt field as its length.
pub(crate) fn select_for(src: &crate::harness::schema::SqlSource, schema: &[&str], have: &[String]) -> Option<crate::harness::sql::Picked> {
    crate::harness::sql::pick(src, schema, have, &[])
}

/// Read one cell the way a snapshot does, so a damaged page fails here as it would in Node; `Err` = Node throws. `node:sqlite`
/// also throws (`ERR_OUT_OF_RANGE`) on an integer beyond `mesh_write.app_max_exact_int`, which makes the whole snapshot null.
fn touch_row(r: &rusqlite::Row<'_>, cols: usize) -> Result<(), ()> {
    let max = defaults::num("mesh_write.app_max_exact_int");
    for i in 0..cols {
        if let ValueRef::Integer(v) = r.get_ref(i).map_err(|_| ())?
            && v.unsigned_abs() > max
        {
            return Err(());
        }
    }
    Ok(())
}

/// `String(new Uint8Array(bytes))`: the bytes as decimal numbers joined by commas (what JavaScript prints for a blob).
fn blob_string(b: &[u8]) -> String {
    b.iter().map(u8::to_string).collect::<Vec<_>>().join(",")
}

/// `Number(v)` for the flag columns: null is 0, a number is itself, text goes through `Number(string)` and a blob through the
/// string of its bytes (`NaN` when that is not a number).
fn flag(v: ValueRef<'_>) -> f64 {
    match v {
        ValueRef::Null => 0.0,
        ValueRef::Integer(i) => i as f64,
        ValueRef::Real(f) => f,
        ValueRef::Text(t) => to_number(js_trim(&String::from_utf8_lossy(t))),
        ValueRef::Blob(b) => to_number(&blob_string(b)),
    }
}

/// `String(v)` for the text columns (`id`, `builderType`): null is absent; a blob prints as its bytes joined by commas.
fn text_of(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(crate::checks::jsport::num::to_js_string(f)),
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Some(blob_string(b)),
    }
}

/// `normPath(p)`: a relative path resolves against the working directory (`path.resolve`); a working directory that cannot be read
/// leaves the path as it was (Node's `catch (_) { return p; }`).
pub fn norm_path(p: &str) -> R<Option<String>> {
    if p.is_empty() {
        return Ok(None);
    }
    let r = if p.starts_with('/') {
        ident::resolve_abs(p)
    } else {
        match std::env::current_dir().ok().and_then(|d| d.to_str().map(str::to_string)) {
            Some(cwd) => ident::resolve(&cwd, p),
            None => return Ok(Some(p.to_string())),
        }
    };
    Ok(Some(ident::realpath(&r).unwrap_or(r)))
}

/// Open the app database read only without waiting for a lock.
pub fn open(file: &str) -> Option<rusqlite::Connection> {
    let conn = rusqlite::Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    conn.busy_timeout(defaults::millis("mesh_write.app_busy_timeout_ms")).ok()?;
    Some(conn)
}

/// `readSnapshot(file)` reduced to what `builderStates` reports; `Ok(None)` is Node's null.
pub fn read_states(file: &str) -> R<Option<Vec<State>>> {
    if !std::fs::metadata(file).map(|m| m.is_file()).unwrap_or(false) {
        return Ok(None);
    }
    let Some(conn) = open(file) else { return Ok(None) };
    let Some(bsrc) = source("mesh_write.app_src_builders") else { return Ok(None) };
    let Some(bcols) = col_set(&conn, &bsrc.table) else { return Ok(None) };
    for core in defaults::list("mesh_write.app_core_columns") {
        if !bsrc.columns.get(core).is_some_and(|c| bcols.iter().any(|h| h == c)) {
            return Ok(None);
        }
    }
    let schema = |key: &str| -> Vec<&'static str> { defaults::list(key) };
    // the other tables: a failed read of any of them makes Node's snapshot null
    let others = [
        ("mesh_write.app_src_terminals", defaults::list("mesh_write.app_cols_builder_terminals")),
        ("mesh_write.app_src_pull_requests", defaults::list("mesh_write.app_cols_pull_requests")),
        ("mesh_write.app_src_repositories", defaults::list("mesh_write.app_cols_repositories")),
    ];
    for (key, cols) in others {
        let Some(src) = source(key) else { continue };
        let Some(have) = col_set(&conn, &src.table) else { continue };
        let Some(pk) = select_for(&src, &cols, &have) else { continue };
        let width = pk.fields.len();
        let Ok(mut st) = conn.prepare(&pk.sql) else { return Ok(None) };
        let Ok(mut rows) = st.query(rusqlite::params_from_iter(pk.binds.iter())) else { return Ok(None) };
        loop {
            match rows.next() {
                Ok(Some(r)) => {
                    if touch_row(r, width).is_err() {
                        return Ok(None);
                    }
                }
                Ok(None) => break,
                Err(_) => return Ok(None),
            }
        }
    }
    let cols = schema("mesh_write.app_cols_builders");
    let Some(pk) = select_for(&bsrc, &cols, &bcols) else { return Ok(None) };
    let present = &pk.fields;
    let idx = |name: &str| present.iter().position(|c| c == name);
    let (i_id, i_active) = (idx(defaults::text("mesh_write.app_col_id")), idx(defaults::text("mesh_write.app_col_active")));
    let (i_hidden, i_wt, i_bt) = (
        idx(defaults::text("mesh_write.app_col_hidden")),
        idx(defaults::text("mesh_write.app_col_worktree")),
        idx(defaults::text("mesh_write.app_col_builder_type")),
    );
    let i_branch = idx(defaults::text("mesh_write.app_col_branch"));
    let i_label = idx(defaults::text("mesh_write.app_col_label"));
    let (Some(i_id), Some(i_active)) = (i_id, i_active) else { return Ok(None) };
    let Ok(mut st) = conn.prepare(&pk.sql) else { return Ok(None) };
    let Ok(mut rows) = st.query(rusqlite::params_from_iter(pk.binds.iter())) else { return Ok(None) };
    // Map(id -> state): a repeated id keeps its first position with the last values (JavaScript Map.set)
    let mut out: Vec<State> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    loop {
        let r = match rows.next() {
            Ok(Some(r)) => r,
            Ok(None) => break,
            Err(_) => return Ok(None),
        };
        if touch_row(r, present.len()).is_err() {
            return Ok(None);
        }
        // `touch_row` above read every one of these cells, so a read that fails here cannot happen: the null stands for it
        let get = |i: usize| r.get_ref(i).unwrap_or(ValueRef::Null);
        let Some(id) = text_of(get(i_id)) else { continue };
        let active_n = flag(get(i_active));
        let hidden_n = i_hidden.map(|i| flag(get(i)));
        // `Number(b.isActive) === 0 && (!hasHidden || Number(b.isHidden) === 1)`
        let archived = active_n == 0.0 && hidden_n.is_none_or(|h| h == 1.0);
        // `normPath(b.worktreePath)` is null for anything that is not a string (a number, a blob)
        let worktree = match i_wt.map(get) {
            Some(ValueRef::Text(t)) => norm_path(&String::from_utf8_lossy(t))?,
            _ => None,
        };
        let builder_type = i_bt.and_then(|i| text_of(get(i)));
        let branch = i_branch.and_then(|i| text_of(get(i)));
        let label = i_label.and_then(|i| text_of(get(i)));
        let st = State { id: id.clone(), active: active_n == 1.0, archived: Some(archived), worktree, builder_type, branch, label };
        match at.get(&id) {
            Some(&p) => out[p] = st,
            None => {
                at.insert(id, out.len());
                out.push(st);
            }
        }
    }
    Ok(Some(out))
}

/// The signature of the database file the cache is keyed by.
#[derive(Debug, Clone, PartialEq)]
struct Sig {
    mtime: f64,
    size: f64,
    wal_mtime: Option<f64>,
    wal_size: Option<f64>,
}

/// `st.mtimeMs`.
fn mtime_ms(m: &std::fs::Metadata) -> f64 {
    m.mtime() as f64 * 1000.0 + m.mtime_nsec() as f64 / 1e6
}

fn db_file_sig(file: &str) -> Option<Sig> {
    let m = std::fs::metadata(file).ok()?;
    let wal = std::fs::metadata(format!("{file}{}", defaults::text("mesh_write.app_wal_suffix"))).ok();
    Some(Sig { mtime: mtime_ms(&m), size: m.size() as f64, wal_mtime: wal.as_ref().map(mtime_ms), wal_size: wal.as_ref().map(|w| w.size() as f64) })
}

fn sig_json(g: &Sig) -> OVal {
    let opt = |v: Option<f64>| v.map_or(OVal::Null, n);
    let mut o = Obj::default();
    o.put("mtimeMs", n(g.mtime)).put("size", n(g.size)).put("walMtimeMs", opt(g.wal_mtime)).put("walSize", opt(g.wal_size));
    o.done()
}

fn cache_target(home: &Path) -> PathBuf {
    devswarm_root(home).join(defaults::text("mesh_write.app_cache_dir")).join(defaults::text("mesh_write.app_cache_file"))
}

fn sig_matches(j: Option<&OVal>, g: &Sig) -> bool {
    let Some(j) = j else { return false };
    let num = |k: &str| match j.get(k) {
        Some(OVal::Num(x)) => Some(Some(*x)),
        Some(OVal::Null) => Some(None),
        _ => None,
    };
    num("mtimeMs") == Some(Some(g.mtime)) && num("size") == Some(Some(g.size)) && num("walMtimeMs") == Some(g.wal_mtime) && num("walSize") == Some(g.wal_size)
}

/// `readCrossCache`: the states of a valid cache, `None` (query the database) on any mismatch or error.
fn read_cache(home: &Path, file: &str, sig: &Sig, now: i64) -> R<Option<Vec<State>>> {
    let Ok(bytes) = std::fs::read(cache_target(home)) else { return Ok(None) };
    let Some(j) = OVal::parse(&String::from_utf8_lossy(&bytes)) else { return Ok(None) };
    if !matches!(j, OVal::Obj(_)) {
        return Ok(None);
    }
    if !matches!(j.get("file"), Some(OVal::Str(f)) if f == file) || !sig_matches(j.get("sig"), sig) {
        return Ok(None);
    }
    let Some(OVal::Num(at)) = j.get("at") else { return Ok(None) };
    let age = now as f64 - at;
    if !at.is_finite() || age < 0.0 || age >= defaults::num("mesh_write.app_cache_ttl_ms") as f64 {
        return Ok(None);
    }
    // `!j.states || typeof j.states !== 'object'` is the miss; an array is an object whose keys are its indices
    let entries: Vec<(String, &OVal)> = match j.get("states") {
        Some(OVal::Obj(kv)) => crate::meshw::appverbs::js_entries(kv).into_iter().map(|(k, v)| (k.clone(), v)).collect(),
        Some(OVal::Arr(items)) => items.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
        _ => return Ok(None),
    };
    let mut out: Vec<State> = Vec::new();
    let mut at_ix: HashMap<String, usize> = HashMap::new();
    for (id, v) in entries {
        // `!v || typeof v !== 'object'` is skipped; an array has none of the fields, so every one reads as absent
        if !matches!(v, OVal::Obj(_) | OVal::Arr(_)) {
            continue;
        }
        let archived = match v.get("archived") {
            Some(OVal::Bool(b)) => Some(*b),
            _ => None,
        };
        // `v.x == null ? null : String(v.x)`
        let string_or_null = |k: &str| match v.get(k) {
            None | Some(OVal::Null) => None,
            Some(x) => Some(crate::meshw::appverbs::js_string(x)),
        };
        let active = matches!(v.get("active"), Some(OVal::Bool(true)));
        let st = State {
            id: id.clone(),
            active,
            archived,
            worktree: string_or_null("worktreePath"),
            builder_type: string_or_null("builderType"),
            branch: None,
            label: None,
        };
        match at_ix.get(&id) {
            Some(&p) => out[p] = st,
            None => {
                at_ix.insert(id, out.len());
                out.push(st);
            }
        }
    }
    Ok(Some(out))
}

fn cache_text(home: &Path, file: &str, sig: &Sig, now: i64, states: &[State]) -> CacheWrite {
    let mut st = Obj::default();
    for s_ in states {
        let opt = |v: &Option<String>| v.as_deref().map_or(OVal::Null, s);
        let mut o = Obj::default();
        o.put("active", OVal::Bool(s_.active))
            .put("archived", s_.archived.map_or(OVal::Null, OVal::Bool))
            .put("worktreePath", opt(&s_.worktree))
            .put("builderType", opt(&s_.builder_type));
        st.put(&s_.id, o.done());
    }
    let mut payload = Obj::default();
    payload.put("file", s(file)).put("sig", sig_json(sig)).put("at", n(now as f64)).put("states", st.done());
    CacheWrite { target: cache_target(home), text: payload.done().stringify() }
}

/// `builderStates({ home, env, now, xcache })`; `Ok(None)` is Node's null (no database, unreadable, unexpected shape).
pub fn builder_states(home: &Path, env: &Env, now: i64, xcache: bool) -> R<Option<Found>> {
    let Some(file) = ident::app_db_path(home, env) else { return Ok(None) };
    let sig = if xcache { db_file_sig(&file) } else { None };
    if let Some(g) = &sig
        && let Some(states) = read_cache(home, &file, g, now)?
    {
        return Ok(Some(Found { states, cache: None }));
    }
    let Some(states) = read_states(&file)? else { return Ok(None) };
    let cache = sig.map(|g| cache_text(home, &file, &g, now, &states));
    Ok(Some(Found { states, cache }))
}

/// `appArchivedVerdict({ home, env, id, worktreePath, now, xcache })`: `Some(true)` archived, `Some(false)` not, `None`
/// no opinion. Also returns the cache write the lookup owes.
pub fn archived_verdict(home: &Path, env: &Env, now: i64, id: &str, worktree: Option<&str>, xcache: bool) -> R<(Option<bool>, Option<CacheWrite>)> {
    let Some(found) = builder_states(home, env, now, xcache)? else { return Ok((None, None)) };
    let cache = found.cache;
    Ok((verdict_in(&found.states, id, worktree)?, cache))
}

/// The verdict of [`archived_verdict`] for states already read: a caller that asks about many workspaces reads them once.
pub fn verdict_in(states: &[State], id: &str, worktree: Option<&str>) -> R<Option<bool>> {
    if !id.is_empty()
        && let Some(st) = states.iter().find(|s| s.id == id)
    {
        return Ok(st.archived);
    }
    let Some(wt) = worktree.map(norm_path).transpose()?.flatten() else { return Ok(None) };
    let mut saw_archived = false;
    for b in states.iter().filter(|b| b.worktree.as_deref() == Some(wt.as_str())) {
        if b.active || b.archived != Some(true) {
            return Ok(Some(false));
        }
        saw_archived = true;
    }
    Ok(saw_archived.then_some(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn scratch(tag: &str) -> PathBuf {
        let d = crate::testtmp::path(format!("ah-appdb-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: a stale directory of an earlier run of this test
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn db(dir: &Path, sql: &str) -> String {
        let file = dir.join("devswarm.db");
        Connection::open(&file).unwrap().execute_batch(sql).unwrap();
        file.to_string_lossy().into_owned()
    }

    /// The values `node:sqlite` hands JavaScript that the engine used to give up on: a text flag is `Number(string)`, a blob flag and a
    /// blob or real id print as JavaScript prints them, a worktree that is not text is no path.
    #[test]
    fn a_value_of_another_type_is_read_the_way_javascript_reads_it() {
        let dir = scratch("types");
        let file = db(
            &dir,
            "CREATE TABLE builders (id, isActive, isHidden, worktreePath, builderType);
             INSERT INTO builders VALUES ('a', '0', ' 1 ', NULL, NULL), ('b', x'00', 1, x'2f78', 5), (1.5, 1, 0, 7, NULL), (x'0102', '0x1', 0, NULL, NULL), (NULL, 0, 1, NULL, NULL), ('nan', 'abc', 1, NULL, NULL)",
        );
        let states = read_states(&file).unwrap().unwrap();
        let by = |id: &str| states.iter().find(|s| s.id == id).unwrap_or_else(|| panic!("no state for {id}: {states:?}"));
        assert_eq!(by("a").archived, Some(true), "Number('0') is 0 and Number(' 1 ') is 1");
        assert_eq!(by("b").archived, Some(true), "a blob of one zero byte prints as 0");
        assert_eq!((by("b").worktree.clone(), by("b").builder_type.clone()), (None, Some("5".to_string())), "a blob path is no path");
        assert!(by("1.5").active && by("1.5").worktree.is_none(), "a real id has no trailing zero and a numeric path is no path");
        assert!(by("1,2").active, "a blob id prints as its bytes, and Number('0x1') is 1");
        assert_eq!(states.len(), 5, "a null id is no builder");
        assert_eq!(by("nan").archived, Some(false), "Number('abc') is NaN, which is neither 0 nor 1");
    }

    /// `node:sqlite` throws on an integer it cannot hold exactly, in any column it selects: the whole snapshot is null.
    #[test]
    fn an_integer_beyond_two_to_the_53_anywhere_makes_the_snapshot_null() {
        let dir = scratch("bigint");
        let file = db(&dir, "CREATE TABLE builders (id TEXT, isActive INTEGER, rank INTEGER); INSERT INTO builders VALUES ('a', 0, 9007199254740993)");
        assert_eq!(read_states(&file).unwrap().map(|s| s.len()), None);
        let ok = db(
            &scratch("bigint-ok"),
            "CREATE TABLE builders (id TEXT, isActive INTEGER, rank INTEGER); INSERT INTO builders VALUES ('a', 0, 9007199254740991)",
        );
        assert_eq!(read_states(&ok).unwrap().map(|s| s.len()), Some(1));
    }

    /// Parity of every app-database reader (T-119 #1106, harness L2b): the snapshot, the builder states, the reconcile read and the
    /// worktree lookup give byte-identical answers on fixture databases of the full schema, an older schema missing columns and a
    /// table, a column spelled in another case, and odd cell types. The golden was captured from the readers before their SQL moved
    /// into the harness file's `[sources]`; re-bless with `AH_BLESS_APPDB_PARITY=1` only for an intended change.
    #[test]
    fn every_app_database_reader_answers_the_same_on_fixture_databases() {
        let full = "CREATE TABLE builders (id TEXT, repositoryId TEXT, sourceBranch TEXT, branchName TEXT, worktreePath TEXT, terminalId TEXT, label TEXT, createdAt TEXT, lastAccessed TEXT, rank INTEGER, isHidden INTEGER, pullRequestId TEXT, builderType TEXT, isPinned INTEGER, isActive INTEGER, lastSelectedAt TEXT, parentBuilderId TEXT);
             INSERT INTO builders VALUES ('p', 'r1', NULL, 'main', '/nonexistent/repo', 't0', 'Primary', '2026-01-01T00:00:00Z', NULL, 0, 0, NULL, 'primary', 1, 1, '2026-01-02T00:00:00.000Z', NULL),
                                         ('c', 'r1', 'main', 'feat/x', '/nonexistent/wt/c', 't1', 'Child', '2026-01-01T00:00:00Z', NULL, 1, 0, 'pr1', 'standard', 0, 1, NULL, 'p'),
                                         ('z', 'r1', 'main', 'feat/z', '/nonexistent/wt/z', 't2', 'Gone', '2026-01-01T00:00:00Z', NULL, 2, 1, NULL, 'standard', 0, 0, '', 'p');
             CREATE TABLE builder_terminals (id TEXT, builderId TEXT, terminalId TEXT, terminalType TEXT, aiAgent TEXT, ai_session_config TEXT, isActive INTEGER, panelStatus TEXT, createdAt TEXT, lastViewedAt TEXT, initialPrompt TEXT, initialPromptDeliveredAt TEXT, initialPromptWithheldAt TEXT);
             INSERT INTO builder_terminals VALUES ('t1', 'c', 't1', 'ai', 'claude', '{}', 1, 'open', '2026-01-01T00:00:00Z', NULL, 'do the thing', '2026-01-01T00:01:00Z', NULL),
                                                  ('t2', 'z', 't2', 'ai', 'claude', NULL, 0, 'closed', '2026-01-01T00:00:00Z', NULL, NULL, NULL, NULL);
             CREATE TABLE pull_requests (id TEXT, repositoryId TEXT, branchName TEXT, number INTEGER, state TEXT, isDraft INTEGER, url TEXT, checkStatus TEXT, reviewStatus TEXT, lastSyncedAt TEXT);
             INSERT INTO pull_requests VALUES ('pr1', 'r1', 'feat/x', 7, 'open', 0, 'http://x/7', 'passing', NULL, '2026-01-01T00:02:00Z');
             CREATE TABLE repositories (id TEXT, path TEXT, name TEXT, defaultBaseBranch TEXT);
             INSERT INTO repositories VALUES ('r1', '/nonexistent/repo', 'repo', 'main');
             CREATE TABLE workspace_messages (repositoryId TEXT, toBranch TEXT, createdAt TEXT);";
        let older = "CREATE TABLE builders (id TEXT, isActive INTEGER, label TEXT);
             INSERT INTO builders VALUES ('a', 1, 'A'), ('b', 0, 'B');
             CREATE TABLE builder_terminals (id TEXT, builderId TEXT, isActive INTEGER);
             INSERT INTO builder_terminals VALUES ('t', 'a', 1);
             CREATE TABLE repositories (id TEXT, path TEXT);";
        let cased = "CREATE TABLE builders (id TEXT, ISACTIVE INTEGER, isHidden INTEGER, WorktreePath TEXT, builderType TEXT);
             INSERT INTO builders VALUES ('a', 1, 0, '/nonexistent/wt/a', 'standard');";
        let odd = "CREATE TABLE builders (id, isActive, isHidden, worktreePath, builderType, branchName, label);
             INSERT INTO builders VALUES ('a', '1', 0, '/nonexistent/wt/a', x'6869', 2.5, 7), (3, 1, NULL, '/nonexistent/wt/a', NULL, NULL, NULL);
             CREATE TABLE builder_terminals (id, builderId, isActive, panelStatus, initialPrompt);
             INSERT INTO builder_terminals VALUES ('t', 'a', 1.0, x'00', x'0102');
             CREATE TABLE pull_requests (id, number, state, checkStatus, lastSyncedAt);
             INSERT INTO pull_requests VALUES ('p', '7', 1, NULL, 'not a date');";
        let bigpr = "CREATE TABLE builders (id TEXT, isActive INTEGER); INSERT INTO builders VALUES ('a', 1);
             CREATE TABLE pull_requests (id TEXT, number INTEGER); INSERT INTO pull_requests VALUES ('p', 9007199254740993);";
        let mut out = String::new();
        for (tag, sql) in [("full", full), ("older", older), ("cased", cased), ("odd", odd), ("bigpr", bigpr)] {
            let dir = scratch(&format!("parity-{tag}"));
            let file = db(&dir, sql);
            let states = read_states(&file).unwrap();
            let snap = crate::dssup::appsync::snap::read(&file).unwrap();
            let app = crate::devswarm_rt::sources::read_app(Path::new(&file)).map(|mut a| {
                a.sig = String::new();
                a
            });
            let env: Env = [(defaults::text("mesh_write.env_app_db").to_string(), file.clone())].into_iter().collect();
            let wt = ident::builder_for_worktree(&dir, &env, "/nonexistent/wt/a").unwrap();
            let wt_c = ident::builder_for_worktree(&dir, &env, "/nonexistent/wt/c").unwrap();
            out.push_str(&format!("== {tag}\nstates {states:?}\nsnap {snap:?}\napp {app:?}\nwt_a {wt:?}\nwt_c {wt_c:?}\n"));
        }
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/meshw/appdb_parity.golden");
        if std::env::var("AH_BLESS_APPDB_PARITY").is_ok() {
            std::fs::write(&golden, &out).unwrap();
        }
        assert_eq!(out, std::fs::read_to_string(&golden).unwrap(), "an app-database reader changed its answer");
    }

    /// The statements that used to be written out (the spawn source note's two reads, the viewed gate's `lastSelectedAt` read and the
    /// gap report's message window) and the seam's SELECT of the same fields from the harness file's sources return the same rows,
    /// and a table missing one of the columns is no read in both.
    #[test]
    fn the_seam_select_returns_what_the_old_statements_returned() {
        use crate::harness::sql::{Cmp, pick, table_columns};
        let dir = scratch("oldsql");
        let file = db(
            &dir,
            "CREATE TABLE builders (id TEXT, branchName TEXT, repositoryId TEXT, worktreePath TEXT, isActive INTEGER, lastSelectedAt TEXT);
             INSERT INTO builders VALUES ('a', 'feat/a', 'r1', '/w/a', 1, '2026-01-02T00:00:00Z'), ('b', NULL, 'r1', '', 0, NULL), ('c', 'x', 7, x'00', 1, '');
             CREATE TABLE repositories (id TEXT, path TEXT, name TEXT); INSERT INTO repositories VALUES ('r1', '/repo', 'n'), (2, NULL, NULL);
             CREATE TABLE workspace_messages (repositoryId TEXT, toBranch TEXT, createdAt TEXT);
             INSERT INTO workspace_messages VALUES ('r1', 'feat/a', '1970-01-01T00:00:00.000Z'), ('r1', 'm', '2026-01-01T00:00:00.000Z'), ('r2', 'z', '2026-02-01T00:00:00.000Z'), ('r1', 'q', '1969-12-31T00:00:00.000Z');
             CREATE TABLE old_builders (id TEXT, repositoryId TEXT);",
        );
        let conn = open(&file).unwrap();
        let all = |sql: &str, binds: &[&str]| -> Vec<Vec<rusqlite::types::Value>> {
            let mut st = conn.prepare(sql).unwrap();
            let n = st.column_count();
            st.query_map(rusqlite::params_from_iter(binds.iter()), |r| (0..n).map(|i| r.get(i)).collect()).unwrap().map(Result::unwrap).collect()
        };
        let seam = |key: &str, want: &[&str], cond: &[(&str, Cmp)], extra: &[&str]| -> Option<Vec<Vec<rusqlite::types::Value>>> {
            let src = source(key).unwrap();
            let have = table_columns(&conn, &src.table).unwrap();
            let pk = pick(&src, want, &have, cond).filter(|p| p.fields.len() == want.len())?;
            let binds: Vec<&str> = pk.binds.iter().map(String::as_str).chain(extra.iter().copied()).collect();
            Some(all(&pk.sql, &binds))
        };
        assert_eq!(seam("mesh_write.app_src_repositories", &["id", "path"], &[], &[]).unwrap(), all("SELECT id, path FROM repositories", &[]));
        assert_eq!(
            seam("mesh_write.app_src_builders", &["branchName", "repositoryId", "worktreePath"], &[], &[]).unwrap(),
            all("SELECT branchName, repositoryId, worktreePath FROM builders", &[])
        );
        for id in ["a", "b", "c", "nobody"] {
            assert_eq!(
                seam("mesh_write.app_src_builders", &["lastSelectedAt"], &[("id", Cmp::Eq)], &[id]).unwrap(),
                all("SELECT lastSelectedAt FROM builders WHERE id = ?1", &[id])
            );
        }
        let window = [("createdAt", Cmp::Ge), ("createdAt", Cmp::Lt)];
        let (since, until) = ("1970-01-01T00:00:00.000Z", "2026-02-01T00:00:00.000Z");
        let got = seam("mesh_write.app_src_messages", &["repositoryId", "toBranch", "createdAt"], &window, &[since, until]).unwrap();
        assert_eq!(got, all("SELECT repositoryId, toBranch, createdAt FROM workspace_messages WHERE createdAt >= ?1 AND createdAt < ?2", &[since, until]));
        assert_eq!(got.len(), 2, "the window is half open and starts at the epoch");
        // a table without one of the columns: the old statement fails to prepare, the seam selects nothing
        let mut old = source("mesh_write.app_src_builders").unwrap();
        old.table = "old_builders".into();
        let have = table_columns(&conn, &old.table).unwrap();
        assert!(conn.prepare("SELECT branchName, repositoryId, worktreePath FROM old_builders").is_err());
        assert!(pick(&old, &["branchName", "repositoryId", "worktreePath"], &have, &[]).is_none_or(|p| p.fields.len() != 3));
    }

    /// `path.resolve(p)` against the working directory, then the real path.
    #[test]
    fn a_relative_worktree_path_resolves_against_the_working_directory() {
        let cwd = std::env::current_dir().unwrap();
        let got = norm_path("rel/x").unwrap().unwrap();
        assert_eq!(got, ident::realpath(&ident::resolve(cwd.to_str().unwrap(), "rel/x")).unwrap_or_else(|| ident::resolve(cwd.to_str().unwrap(), "rel/x")));
        assert_eq!(norm_path("").unwrap(), None);
    }

    /// The cross-invocation cache is read key by key like a JavaScript object: an array holds the keys `0`, `1`, ..., the integer-like
    /// keys of an object come first, a value that is no object is skipped, any field is printed with `String(v)`.
    #[test]
    fn a_cache_of_any_shape_is_read_like_object_keys() {
        let home = scratch("cache");
        let file = "/db/devswarm.db";
        let sig = Sig { mtime: 1.0, size: 2.0, wal_mtime: None, wal_size: None };
        let write = |states: &str| {
            let path = cache_target(&home);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = format!(r#"{{"file":"{file}","sig":{{"mtimeMs":1,"size":2,"walMtimeMs":null,"walSize":null}},"at":1000,"states":{states}}}"#);
            std::fs::write(path, text).unwrap();
        };
        write(r#"[null,5,{"active":true,"archived":false,"worktreePath":7,"builderType":["a",null,"b"]},[]]"#);
        let got = read_cache(&home, file, &sig, 1500).unwrap().unwrap();
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["2", "3"], "the indices are the ids");
        assert_eq!(
            (got[0].active, got[0].archived, got[0].worktree.clone(), got[0].builder_type.clone()),
            (true, Some(false), Some("7".into()), Some("a,,b".into()))
        );
        assert_eq!((got[1].active, got[1].archived, got[1].worktree.clone()), (false, None, None), "an array has none of the fields");
        write(r#"{"b":{"active":true},"10":{"active":false},"9":{"active":true}}"#);
        let got = read_cache(&home, file, &sig, 1500).unwrap().unwrap();
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["9", "10", "b"], "integer-like keys first, ascending");
        write(r#""text""#);
        assert!(read_cache(&home, file, &sig, 1500).unwrap().is_none(), "a string is not an object: a miss");
    }
}
