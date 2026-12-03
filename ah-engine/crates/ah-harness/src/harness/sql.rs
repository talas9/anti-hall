//! Declarative SQLite sources (plan §3 `[sources]`): a harness file names a table and maps uniform fields to columns; the
//! engine builds the SELECT itself, every identifier double-quoted (the validator refused identifiers holding a quote or NUL)
//! and every filter value bound as a parameter. The database is opened read-only and never created. No raw SQL exists.
use super::detect::{EnvMap, expand};
use super::schema::SqlSource;
use crate::defaults;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value};

/// `id` as an SQL identifier: double-quoted, an embedded quote doubled.
fn quote(id: &str) -> String {
    format!("\"{}\"", id.replace('"', "\"\""))
}

/// A mapped field's projection, including any configured length-only read.
fn projection(s: &SqlSource, field: &str, col: &str) -> String {
    let value = if s.length_of.iter().any(|f| f == field) { format!("length({})", quote(col)) } else { quote(col) };
    format!("{value} AS {}", quote(field))
}

/// The SELECT a source reads, and its bound values, in order.
pub fn select(s: &SqlSource) -> (String, Vec<String>) {
    select_present(s, None)
}

/// [`select`] against the columns the table really has (`present`, from its `table_info`): a mapped column the database lacks
/// (an older host schema) reads as NULL instead of failing the whole read, as the engine's app-database readers always have.
/// `None`: every mapped column is selected.
pub fn select_present(s: &SqlSource, present: Option<&[String]>) -> (String, Vec<String>) {
    let q = quote;
    // SQLite column names are case-insensitive: `prurl` in the table is `prUrl` in the map
    let has = |col: &str| present.is_none_or(|p| p.iter().any(|c| c.eq_ignore_ascii_case(col)));
    let cols: Vec<String> = s.columns.iter().map(|(field, col)| if has(col) { projection(s, field, col) } else { format!("NULL AS {}", q(field)) }).collect();
    let mut sql = format!("SELECT {} FROM {}", cols.join(", "), q(&s.table));
    let binds: Vec<String> = s.where_eq.values().cloned().collect();
    if !s.where_eq.is_empty() {
        let conds: Vec<String> = s.where_eq.keys().enumerate().map(|(i, c)| format!("{} = ?{}", q(c), i + 1)).collect();
        sql.push_str(&format!(" WHERE {}", conds.join(" AND ")));
    }
    if let Some(o) = &s.order_by {
        sql.push_str(&format!(" ORDER BY {}", q(o)));
    }
    (sql, binds)
}

/// The column names of `table` (`PRAGMA table_info`, the name quoted), in table order. Empty: the database has no such table.
/// `Err`: the database could not be asked.
pub fn table_columns(conn: &rusqlite::Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut info = conn.prepare(&format!("PRAGMA table_info({})", quote(table)))?;
    let names = info.query_map([], |r| r.get::<_, String>(1))?;
    names.collect()
}

/// A SELECT of chosen fields of a source, built against the columns the table really has.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    /// The statement; its result columns are [`Picked::fields`], in order.
    pub sql: String,
    /// The wanted fields whose column the table has, in the order they were asked for.
    pub fields: Vec<String>,
    /// The values bound to `?1`, `?2`, ...: the source's `where_eq` values, then one slot per `key` field (bound by the caller).
    pub binds: Vec<String>,
}

/// How a caller's key field compares with its bound value (the operators are the engine's, never text from a file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    /// `=`.
    Eq,
    /// `>=`.
    Ge,
    /// `<`.
    Lt,
}

impl Cmp {
    fn op(self) -> &'static str {
        match self {
            Cmp::Eq => "=",
            Cmp::Ge => ">=",
            Cmp::Lt => "<",
        }
    }
}

/// The SELECT of `want` (fields of `s`, in this order) that reads only the columns `have` lists, compared exactly (an app
/// database's reader treats a column spelled in another case as missing): a field whose column is absent, or that `s` does not
/// map, is left out of [`Picked::fields`] instead of read as NULL, so the reader can tell a missing column from an empty cell.
/// A field of `s.length_of` reads as `length(<col>)`. Each `key` (field, comparison) adds `<col> <op> ?n` to the WHERE clause after the source's
/// own `where_eq`, its value bound by the caller. `None`: no wanted column is present (nothing to select).
pub fn pick(s: &SqlSource, want: &[&str], have: &[String], key: &[(&str, Cmp)]) -> Option<Picked> {
    let q = quote;
    let col = |f: &str| s.columns.get(f).filter(|c| have.iter().any(|h| h == *c));
    let fields: Vec<String> = want.iter().filter(|f| col(f).is_some()).map(|f| (*f).to_string()).collect();
    if fields.is_empty() {
        return None;
    }
    let list: Vec<String> = fields.iter().filter_map(|f| col(f).map(|c| projection(s, f, c))).collect();
    let mut sql = format!("SELECT {} FROM {}", list.join(", "), q(&s.table));
    let mut conds: Vec<(String, Cmp)> = s.where_eq.keys().map(|c| (q(c), Cmp::Eq)).collect();
    conds.extend(key.iter().map(|(f, cmp)| (q(s.columns.get(*f).map_or(*f, String::as_str)), *cmp)));
    if !conds.is_empty() {
        let conds: Vec<String> = conds.iter().enumerate().map(|(i, (c, cmp))| format!("{c} {} ?{}", cmp.op(), i + 1)).collect();
        sql.push_str(&format!(" WHERE {}", conds.join(" AND ")));
    }
    if let Some(o) = &s.order_by {
        sql.push_str(&format!(" ORDER BY {}", q(o)));
    }
    Some(Picked { sql, fields, binds: s.where_eq.values().cloned().collect() })
}

/// The database a source reads: its variable when set, else the first candidate path that exists.
pub fn db_path(s: &SqlSource, env: &EnvMap) -> Option<std::path::PathBuf> {
    if let Some(p) = s.db_env.as_deref().and_then(|k| env.get(k)).filter(|v| !v.trim().is_empty()) {
        return Some(p.into());
    }
    s.db.iter().filter_map(|p| expand(env, p)).find(|p| p.is_file())
}

/// Read source `name` of a harness: one JSON object per row, keyed by the uniform fields.
pub fn read(name: &str, s: &SqlSource, env: &EnvMap) -> Result<Vec<Value>, String> {
    let fail = |detail: &dyn std::fmt::Display| defaults::render("harness.err_sql", &[("source", &name), ("detail", detail)]);
    let path = db_path(s, env).ok_or_else(|| fail(&defaults::text("harness.err_no_db")))?;
    let conn = rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| fail(&e))?;
    let present = table_columns(&conn, &s.table).map_err(|e| fail(&e))?;
    // a table the database does not have is an error (no row at all), never an all-NULL answer
    let (sql, binds) = if present.is_empty() { select(s) } else { select_present(s, Some(&present)) };
    let mut stmt = conn.prepare(&sql).map_err(|e| fail(&e))?;
    let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let mut rows = stmt.query(rusqlite::params_from_iter(binds.iter())).map_err(|e| fail(&e))?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().map_err(|e| fail(&e))? {
        let mut m = Map::new();
        for (i, n) in names.iter().enumerate() {
            let v = match r.get_ref(i).map_err(|e| fail(&e))? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(x) => Value::from(x),
                ValueRef::Real(x) => Value::from(x),
                ValueRef::Text(t) | ValueRef::Blob(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
            };
            m.insert(n.clone(), v);
        }
        out.push(Value::Object(m));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn generic_read_returns_lengths_for_length_of_fields() {
        crate::defaults::init().unwrap();
        let dir = crate::testtmp::path(format!("harness-sql-length-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("app.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE terminals(id INT, initialPrompt TEXT); INSERT INTO terminals VALUES(1, 'secret 🦀'), (2, ''), (3, NULL);").unwrap();
        drop(conn);
        let source = SqlSource {
            db: vec![],
            db_env: Some("HARNESS_TEST_DB".into()),
            table: "terminals".into(),
            columns: BTreeMap::from([("id".into(), "id".into()), ("prompt".into(), "initialPrompt".into()), ("missing".into(), "absent".into())]),
            where_eq: BTreeMap::new(),
            order_by: Some("id".into()),
            length_of: vec!["prompt".into(), "missing".into()],
        };
        let env: EnvMap = [("HARNESS_TEST_DB".into(), db.display().to_string())].into();
        assert!(select(&source).0.contains(r#"length("initialPrompt") AS "prompt""#));
        assert_eq!(
            read("terminals", &source, &env).unwrap(),
            vec![
                serde_json::json!({"id": 1, "prompt": 8, "missing": null}),
                serde_json::json!({"id": 2, "prompt": 0, "missing": null}),
                serde_json::json!({"id": 3, "prompt": null, "missing": null}),
            ]
        );
    }

    #[test]
    fn the_select_quotes_every_identifier_binds_every_value_and_reads_read_only() {
        crate::defaults::init().unwrap();
        let s = SqlSource {
            db: vec![],
            db_env: Some("HARNESS_TEST_DB".into()),
            table: "builders".into(),
            columns: BTreeMap::from([("id".into(), "id".into()), ("title".into(), "label".into())]),
            where_eq: BTreeMap::from([("isHidden".into(), "0".into())]),
            order_by: Some("rank".into()),
            length_of: vec![],
        };
        let (sql, binds) = select(&s);
        assert_eq!(sql, r#"SELECT "id" AS "id", "label" AS "title" FROM "builders" WHERE "isHidden" = ?1 ORDER BY "rank""#);
        assert_eq!(binds, vec!["0".to_string()]);
        let dir = crate::testtmp::path(format!("harness-sql-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("app.db");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE builders(id TEXT, label TEXT, isHidden TEXT, rank INT); INSERT INTO builders VALUES('b','B','0',2),('a','A','0',1),('h','H','1',0);",
        )
        .unwrap();
        drop(c);
        let env: EnvMap = [("HARNESS_TEST_DB".to_string(), db.display().to_string())].into();
        let rows = read("ws", &s, &env).unwrap();
        assert_eq!(rows, vec![serde_json::json!({"id": "a", "title": "A"}), serde_json::json!({"id": "b", "title": "B"})]);
        // an older schema without a mapped column: that field reads as null, the read still answers
        let older = SqlSource { columns: BTreeMap::from([("id".into(), "id".into()), ("pr".into(), "prUrl".into())]), ..s.clone() };
        assert_eq!(read("ws", &older, &env).unwrap(), vec![serde_json::json!({"id": "a", "pr": null}), serde_json::json!({"id": "b", "pr": null})]);
        // SQLite names columns case-insensitively: a mapped `prUrl` reads the table's `prurl`, and a table name holding a quote is quoted
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE cased(id TEXT, prurl TEXT); INSERT INTO cased VALUES('a','http://x'); CREATE TABLE \"we\"\"ird\"(id TEXT); INSERT INTO \"we\"\"ird\" VALUES('q');").unwrap();
        drop(c);
        let cased = SqlSource {
            table: "cased".into(),
            columns: BTreeMap::from([("id".into(), "id".into()), ("pr".into(), "prUrl".into())]),
            where_eq: BTreeMap::new(),
            order_by: None,
            ..s.clone()
        };
        assert_eq!(read("ws", &cased, &env).unwrap(), vec![serde_json::json!({"id": "a", "pr": "http://x"})]);
        let odd = SqlSource {
            table: "we\"ird".into(),
            columns: BTreeMap::from([("id".into(), "id".into())]),
            where_eq: BTreeMap::new(),
            order_by: None,
            ..s.clone()
        };
        assert_eq!(read("ws", &odd, &env).unwrap(), vec![serde_json::json!({"id": "q"})]);
        let gone = SqlSource { table: "nosuch".into(), ..s.clone() };
        assert!(read("ws", &gone, &env).is_err(), "a missing table is an error");
        // a database that is not there is an error, never created
        let none: EnvMap = [("HARNESS_TEST_DB".to_string(), dir.join("absent.db").display().to_string())].into();
        assert!(read("ws", &s, &none).is_err());
        assert!(!dir.join("absent.db").exists());
    }

    /// `pick` selects only the wanted fields whose column the table has (exact spelling), in the asked order, reads a length field as
    /// `length()`, and binds the source's filter then the caller's keys.
    #[test]
    fn pick_reads_only_present_columns_in_the_asked_order() {
        let s = SqlSource {
            db: vec![],
            db_env: None,
            table: "terminals".into(),
            columns: BTreeMap::from([("id".into(), "id".into()), ("prompt".into(), "initialPrompt".into()), ("owner".into(), "builderId".into())]),
            where_eq: BTreeMap::from([("kind".into(), "ai".into())]),
            order_by: None,
            length_of: vec!["prompt".into()],
        };
        let have: Vec<String> = ["builderId", "initialPrompt", "id", "kind"].map(String::from).to_vec();
        let p = pick(&s, &["prompt", "unmapped", "id", "owner"], &have, &[("owner", Cmp::Eq), ("id", Cmp::Ge), ("id", Cmp::Lt)]).unwrap();
        assert_eq!(p.fields, ["prompt", "id", "owner"]);
        assert_eq!(
            p.sql,
            r#"SELECT length("initialPrompt") AS "prompt", "id" AS "id", "builderId" AS "owner" FROM "terminals" WHERE "kind" = ?1 AND "builderId" = ?2 AND "id" >= ?3 AND "id" < ?4"#
        );
        assert_eq!(p.binds, ["ai"]);
        let cased: Vec<String> = ["ID".to_string()].to_vec();
        assert_eq!(pick(&s, &["id"], &cased, &[]), None, "another spelling is a missing column");
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE \"q\"\"t\"(a TEXT, b INT);").unwrap();
        assert_eq!(table_columns(&c, "q\"t").unwrap(), ["a", "b"]);
        assert!(table_columns(&c, "absent").unwrap().is_empty(), "no table: no columns, not an error");
    }
}
