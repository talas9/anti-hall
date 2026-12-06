//! Reading an op's output into uniform rows. Paths are dotted (`result.worktrees[]`: `[]` iterates a list, a bare `[]` is the
//! document itself as a list, `|` separates alternatives tried in order). A row map is inline (uniform field <- host path), the
//! harness's `[record]` table, or another op's map. JSON, JSON lines and text (named regex groups) are read here; a SQLite
//! source is read by [`super::sql`].
use super::schema::{File, Format, MapSpec, Parse};
use crate::defaults;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// What an output read as.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Parsed {
    /// The rows, each mapped onto uniform fields (unmapped: the host row as is).
    pub rows: Vec<Value>,
    /// `ok_when` held (true when there is no `ok_when`).
    pub ok: bool,
    /// Warning codes.
    pub warnings: Vec<String>,
    /// A warning marked the outcome held.
    pub held: bool,
    /// The host truncated the list.
    pub truncated: bool,
    /// A wait timed out (an ok, empty answer).
    pub timed_out: bool,
    /// The whole document (JSON formats), for error rules.
    pub doc: Option<Value>,
}

/// The values at dotted `path` in `v` (several when it iterates a list).
pub fn at(v: &Value, path: &str) -> Vec<Value> {
    for alt in path.split(defaults::text("harness.field_alternatives")) {
        let got = at_one(v, alt.trim());
        if !got.is_empty() {
            return got;
        }
    }
    Vec::new()
}

fn at_one(v: &Value, path: &str) -> Vec<Value> {
    let mut cur = vec![v.clone()];
    for seg in path.split('.').filter(|s| !s.is_empty()) {
        let (key, iterate) = match seg.strip_suffix("[]") {
            Some(k) => (k, true),
            None => (seg, false),
        };
        let mut next = Vec::new();
        for c in cur {
            let item = if key.is_empty() { Some(c) } else { c.get(key).cloned() };
            match (item, iterate) {
                (Some(Value::Array(a)), true) => next.extend(a),
                (Some(x), false) if !x.is_null() || !key.is_empty() => next.push(x),
                _ => {}
            }
        }
        cur = next;
    }
    cur
}

/// [`at`] that refuses a field which is present but not the list its `[]` iterates (an object, a string, a number, `null`): that
/// is a malformed answer, never zero rows. A missing field, or an empty list, is an empty answer. Alternatives (`a|b`) are tried in
/// order as in [`at`]; the first wrong-typed field is the error only when no alternative yields rows.
pub fn at_checked(v: &Value, path: &str) -> Result<Vec<Value>, String> {
    let mut wrong = None;
    for alt in path.split(defaults::text("harness.field_alternatives")) {
        let alt = alt.trim();
        let mut cur = vec![v.clone()];
        for seg in alt.split('.').filter(|s| !s.is_empty()) {
            let (key, iterate) = match seg.strip_suffix("[]") {
                Some(k) => (k, true),
                None => (seg, false),
            };
            let mut next = Vec::new();
            for c in cur {
                let item = if key.is_empty() { Some(c) } else { c.get(key).cloned() };
                match (item, iterate) {
                    (Some(Value::Array(a)), true) => next.extend(a),
                    (Some(_), true) if !key.is_empty() => {
                        wrong.get_or_insert_with(|| defaults::render("harness.err_rows_not_list", &[("path", &alt), ("key", &key)]));
                    }
                    (Some(x), false) if !x.is_null() || !key.is_empty() => next.push(x),
                    _ => {}
                }
            }
            cur = next;
        }
        if !cur.is_empty() {
            return Ok(cur);
        }
    }
    wrong.map_or(Ok(Vec::new()), Err)
}

/// The first value at `path`.
pub fn first(v: &Value, path: &str) -> Option<Value> {
    at(v, path).into_iter().next()
}

fn truthy(v: Option<Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => b,
        Some(Value::Null) | None => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(_) => true,
    }
}

/// The inline map a [`MapSpec`] stands for in `f` (a name: the record table or another op's inline map).
pub fn map_of(f: &File, spec: &MapSpec) -> BTreeMap<String, String> {
    match spec {
        MapSpec::Inline(m) => m.clone(),
        MapSpec::Named(n) if n == defaults::text("harness.record_map_name") => {
            let derive_key = defaults::text("harness.record_derive_key");
            f.record.iter().filter(|(k, _)| k.as_str() != derive_key).map(|(k, v)| (k.clone(), v.clone())).collect()
        }
        MapSpec::Named(n) => f.ops.get(n).and_then(|o| o.parse.as_ref()).and_then(|p| p.map.as_ref()).map(|m| map_of(f, m)).unwrap_or_default(),
    }
}

/// Map one host row onto uniform fields.
pub fn map_row(row: &Value, map: &BTreeMap<String, String>) -> Value {
    if map.is_empty() {
        return row.clone();
    }
    let mut out = Map::new();
    for (field, path) in map {
        out.insert(field.clone(), first(row, path).unwrap_or(Value::Null));
    }
    Value::Object(out)
}

fn finish(f: &File, p: &Parse, doc: Value, rows: Vec<Value>) -> Parsed {
    let map = p.map.as_ref().map(|m| map_of(f, m)).unwrap_or_default();
    let code = defaults::text("harness.code_field");
    let warnings: Vec<String> = p
        .warnings
        .as_deref()
        .map(|w| at(&doc, w))
        .unwrap_or_default()
        .iter()
        .filter_map(|w| w.as_str().map(str::to_string).or_else(|| w.get(code).and_then(Value::as_str).map(str::to_string)))
        .collect();
    Parsed {
        rows: rows.iter().map(|r| map_row(r, &map)).collect(),
        ok: p.ok_when.as_deref().is_none_or(|k| truthy(first(&doc, k))),
        held: p.held_when_warning.as_deref().is_some_and(|h| warnings.iter().any(|w| w == h)),
        warnings,
        truncated: p.truncated.as_deref().is_some_and(|k| truthy(first(&doc, k))),
        timed_out: p.timed_out.as_deref().is_some_and(|k| truthy(first(&doc, k))),
        doc: Some(doc),
    }
}

/// Read `stdout` per `p` (a sqlite source is not read here: `Err` names that). `Err` is the parse failure's detail.
pub fn parse(f: &File, p: &Parse, stdout: &str) -> Result<Parsed, String> {
    match p.format {
        Format::Json => {
            let doc: Value = serde_json::from_str(stdout.trim()).map_err(|e| e.to_string())?;
            if let (true, Some(k)) = (p.strict_rows, p.ok_when.as_deref())
                && !matches!(first(&doc, k), Some(Value::Bool(_)))
            {
                return Err(defaults::render("harness.err_ok_not_bool", &[("path", &k)]));
            }
            let rows = match p.rows.as_deref() {
                Some(r) if p.strict_rows => {
                    let rows = at_checked(&doc, r)?;
                    // a strict row is an object: `[null]` or a scalar is a malformed answer, never an all-null message
                    if rows.iter().any(|row| !row.is_object()) {
                        return Err(defaults::render("harness.err_row_not_object", &[("path", &r)]));
                    }
                    rows
                }
                Some(r) => at(&doc, r),
                None => Vec::new(),
            };
            Ok(finish(f, p, doc, rows))
        }
        Format::Jsonl => {
            let mut rows = Vec::new();
            for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
                let v: Value = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
                match p.rows.as_deref() {
                    Some(r) => rows.extend(at(&v, r)),
                    None => rows.push(v),
                }
            }
            Ok(finish(f, p, Value::Array(rows.clone()), rows))
        }
        Format::Text => {
            let re = regex::Regex::new(p.pattern.as_deref().unwrap_or_default()).map_err(|e| e.to_string())?;
            let names: Vec<&str> = re.capture_names().flatten().collect();
            let rows: Vec<Value> = re
                .captures_iter(stdout)
                .map(|c| {
                    Value::Object(names.iter().map(|n| (n.to_string(), c.name(n).map_or(Value::Null, |m| Value::String(m.as_str().to_string())))).collect())
                })
                .collect();
            Ok(finish(f, p, Value::Array(rows.clone()), rows))
        }
        Format::Sqlite => Err(p.source.clone().unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dotted_paths_iterate_lists_and_try_alternatives_in_order() {
        let doc = json!({"result": {"worktrees": [{"id": "a"}, {"id": "b"}], "truncated": true}, "children": [{"id": "c"}]});
        assert_eq!(at(&doc, "result.worktrees[]").len(), 2);
        assert_eq!(at(&doc, "workspaces[]|children[]"), vec![json!({"id": "c"})]);
        assert_eq!(at(&json!([1, 2, 3]), "[]").len(), 3);
        assert_eq!(first(&doc, "result.truncated"), Some(json!(true)));
        assert!(at(&doc, "result.missing").is_empty());
    }

    fn file() -> File {
        toml::from_str("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n").unwrap()
    }

    #[test]
    fn a_present_non_list_rows_field_is_malformed_while_missing_or_empty_is_an_empty_answer() {
        crate::defaults::init().unwrap();
        let json: Parse = toml::from_str("format = \"json\"\nstrict_rows = true\nrows = \"result.messages[]\"").unwrap();
        for bad in [r#"{"result":{"messages":{"id":1}}}"#, r#"{"result":{"messages":"x"}}"#, r#"{"result":{"messages":3}}"#, r#"{"result":{"messages":null}}"#]
        {
            assert!(parse(&file(), &json, bad).is_err(), "{bad}");
        }
        for empty in [r#"{"result":{"messages":[]}}"#, r#"{"result":{}}"#, r#"{}"#] {
            assert!(parse(&file(), &json, empty).unwrap().rows.is_empty(), "{empty}");
        }
        assert_eq!(parse(&file(), &json, r#"{"result":{"messages":[{"id":1}]}}"#).unwrap().rows.len(), 1);
    }

    #[test]
    fn a_strict_mapping_refuses_a_non_object_row_while_lenient_keeps_it() {
        crate::defaults::init().unwrap();
        let strict: Parse = toml::from_str("format = \"json\"\nstrict_rows = true\nrows = \"result.messages[]\"").unwrap();
        for bad in [
            r#"{"result":{"messages":[null]}}"#,
            r#"{"result":{"messages":[1]}}"#,
            r#"{"result":{"messages":["x"]}}"#,
            r#"{"result":{"messages":[{"id":1},null]}}"#,
            r#"{"result":{"messages":[[]]}}"#,
        ] {
            assert!(parse(&file(), &strict, bad).is_err(), "{bad}");
        }
        let lenient: Parse = toml::from_str("format = \"json\"\nrows = \"result.messages[]\"").unwrap();
        assert_eq!(parse(&file(), &lenient, r#"{"result":{"messages":[null]}}"#).unwrap().rows.len(), 1);
    }

    #[test]
    fn a_strict_mapping_needs_ok_to_be_a_real_json_boolean() {
        crate::defaults::init().unwrap();
        let strict: Parse = toml::from_str("format = \"json\"\nok_when = \"ok\"\nstrict_rows = true\nrows = \"result.messages[]\"").unwrap();
        for bad in [
            r#"{"ok":"false","result":{"messages":[{"id":1}]}}"#,
            r#"{"ok":"true","result":{"messages":[{"id":1}]}}"#,
            r#"{"ok":1,"result":{"messages":[{"id":1}]}}"#,
            r#"{"ok":null,"result":{"messages":[{"id":1}]}}"#,
            r#"{"result":{"messages":[{"id":1}]}}"#,
        ] {
            assert!(parse(&file(), &strict, bad).is_err(), "{bad}");
        }
        let t = parse(&file(), &strict, r#"{"ok":true,"result":{"messages":[{"id":1}]}}"#).unwrap();
        assert!(t.ok && t.rows.len() == 1);
        assert!(!parse(&file(), &strict, r#"{"ok":false,"result":{"messages":[]}}"#).unwrap().ok);
    }

    #[test]
    fn a_lenient_ok_when_mapping_still_reads_ok_by_truthiness_as_devswarm_does() {
        crate::defaults::init().unwrap();
        let lenient: Parse = toml::from_str("format = \"json\"\nok_when = \"ok\"\nrows = \"workspaces[]\"").unwrap();
        for (doc, ok) in [(r#"{"ok":"x"}"#, true), (r#"{"ok":1}"#, true), (r#"{"ok":null}"#, false), (r#"{}"#, false), (r#"{"ok":false}"#, false)] {
            assert_eq!(parse(&file(), &lenient, doc).unwrap().ok, ok, "{doc}");
        }
    }

    #[test]
    fn without_strict_rows_a_non_list_rows_field_is_zero_rows_as_before() {
        crate::defaults::init().unwrap();
        let lenient: Parse = toml::from_str("format = \"json\"\nrows = \"[]|workspaces[]|children[]\"").unwrap();
        for doc in [r#"{"workspaces":null}"#, r#"{"workspaces":{"id":1}}"#, r#"{"workspaces":"x"}"#] {
            assert!(parse(&file(), &lenient, doc).unwrap().rows.is_empty(), "{doc}");
        }
    }

    #[test]
    fn the_shipped_devswarm_workspace_list_reads_null_workspaces_as_ok_like_dev() {
        crate::defaults::init().unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall/engine/defaults/harness/devswarm.toml");
        let f: File = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let p = f.ops.get("workspace.list").and_then(|o| o.parse.as_ref()).unwrap();
        let out = parse(&f, p, r#"{"workspaces":null}"#).expect("a null workspaces field is an empty answer, as on dev");
        assert!(out.rows.is_empty());
    }

    #[test]
    fn jsonl_and_text_outputs_read_into_mapped_rows() {
        crate::defaults::init().unwrap();
        let jsonl: Parse = toml::from_str("format = \"jsonl\"\nmap = { who = \"fromBranch\", text = \"message\" }").unwrap();
        let p = parse(&file(), &jsonl, "{\"fromBranch\":\"a\",\"message\":\"hi\"}\n\n{\"fromBranch\":\"b\",\"message\":\"yo\"}\n").unwrap();
        assert_eq!(p.rows, vec![json!({"who": "a", "text": "hi"}), json!({"who": "b", "text": "yo"})]);
        assert!(parse(&file(), &jsonl, "not json\n").is_err());
        let text: Parse = toml::from_str("format = \"text\"\npattern = '(?m)^(?P<id>[a-z0-9-]+)\\s+(?P<branch>\\S+)$'").unwrap();
        let p = parse(&file(), &text, "ws-1 feat/a\nws-2 feat/b\n").unwrap();
        assert_eq!(p.rows, vec![json!({"id": "ws-1", "branch": "feat/a"}), json!({"id": "ws-2", "branch": "feat/b"})]);
    }
}
