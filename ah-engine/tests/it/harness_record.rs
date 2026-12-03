//! T-119 #1106 (L2b-2): the uniform workspace record per harness. DevSwarm: built from its app-database builder rows and proved to
//! agree with the snapshot the engine reads today (active / archived, role). Orca: built from a captured `worktree list --json`
//! (paths and names made generic). Both run the real derive scripts through the engine's script layer.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use ah_engine::defaults;
use ah_engine::devswarm_rt::sources::AppBuilder;
use ah_engine::dssup::appsync::snap;
use ah_engine::harness::record::{self, Lifecycle, Role, WorkspaceRecord};
use serde_json::{Value, json};

fn derive(script: &str, input: &Value) -> Option<Value> {
    ah_engine::script::call_fn(script, defaults::text("harness.record_derive_fn"), input)
}

fn db(name: &str, with_hidden: bool) -> std::path::PathBuf {
    let dir = crate::common::testtmp::path(format!("harness-record-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("app.db");
    std::fs::remove_file(&path).ok();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let hidden = if with_hidden { ", isHidden INTEGER" } else { "" };
    conn.execute_batch(&format!("CREATE TABLE builders(id TEXT, repositoryId TEXT, branchName TEXT, worktreePath TEXT, label TEXT, sourceBranch TEXT, builderType TEXT, isActive INTEGER{hidden});")).unwrap();
    // id, builderType, isActive, isHidden
    let rows = [
        ("open", Some("child"), Some(1), Some(0_i64)),
        ("hidden", Some("child"), Some(0), Some(1)),
        ("closed-visible", Some("child"), Some(0), Some(0)),
        ("null-hidden", Some("child"), Some(0), None::<i64>),
        ("null-active", Some("child"), None::<i64>, Some(1)),
        ("primary", Some("primary"), Some(1), Some(0)),
        ("no-type", None::<&str>, Some(0), Some(1)),
        ("empty-type", Some(""), Some(0), Some(0)),
        ("blank-type", Some("  "), Some(0), Some(0)),
        ("cap-primary", Some("Primary"), Some(1), Some(0)),
        ("space-primary", Some(" primary"), Some(1), Some(0)),
    ];
    for (id, ty, active, hid) in rows {
        let cols = if with_hidden {
            "id, repositoryId, branchName, worktreePath, label, sourceBranch, builderType, isActive, isHidden"
        } else {
            "id, repositoryId, branchName, worktreePath, label, sourceBranch, builderType, isActive"
        };
        let tail = if with_hidden { format!(", {}", hid.map_or("NULL".into(), |h| h.to_string())) } else { String::new() };
        conn.execute(
            &format!("INSERT INTO builders({cols}) VALUES (?1, 'r1', 'feat/{id}', '/work/{id}', 'Title {id}', 'main', ?2, ?3{tail})"),
            rusqlite::params![id, ty, active],
        )
        .unwrap();
    }
    path
}

fn by_id(rs: &[WorkspaceRecord], id: &str) -> WorkspaceRecord {
    rs.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("no record {id}")).clone()
}

#[test]
fn devswarm_records_agree_with_the_snapshot_readers_with_and_without_the_hidden_column() {
    ah_engine::init();
    defaults::init().unwrap();
    for with_hidden in [true, false] {
        let path = db(if with_hidden { "hidden" } else { "nohidden" }, with_hidden);
        let file = path.to_str().unwrap();
        let recs = snap::records(file).unwrap().expect("records");
        let snapshot = snap::read(file).unwrap().expect("snapshot");
        assert_eq!(recs.len(), snapshot.workspaces.len());
        for w in &snapshot.workspaces {
            let r = by_id(&recs, &w.id);
            let want = if w.active {
                Lifecycle::Active
            } else if w.archived {
                Lifecycle::Archived
            } else {
                Lifecycle::Idle
            };
            // the reader's own answer (dswire live): an unresolved type reads there as a Primary; the record is stricter and says not-Primary
            let reader = ah_engine::dswire::live::is_primary(&AppBuilder { builder_type: w.builder_type.clone(), ..Default::default() });
            let unresolved = w.builder_type.as_deref().is_none_or(|t| t.trim().is_empty());
            if unresolved {
                assert!(reader && !r.is_primary, "{} (hidden column {with_hidden}): an unresolved role is never a record Primary", w.id);
            } else {
                assert_eq!(r.is_primary, reader, "{} (hidden column {with_hidden}): role", w.id);
            }
            // an unresolved role is never archived: the fixed rule, not the snapshot's, decides it
            assert_eq!(
                r.lifecycle,
                if unresolved && want == Lifecycle::Archived { Lifecycle::Active } else { want },
                "{} (hidden column {with_hidden}): lifecycle",
                w.id
            );
            assert_eq!(
                (r.path.as_deref(), r.branch.as_deref(), r.title.as_deref(), r.parent.as_deref()),
                (w.worktree_path_raw.as_deref(), w.branch_name.as_deref(), w.label.as_deref(), Some("main"))
            );
        }
    }
}

#[test]
fn devswarm_records_pin_the_documented_cases() {
    ah_engine::init();
    defaults::init().unwrap();
    let recs = snap::records(db("pinned", true).to_str().unwrap()).unwrap().unwrap();
    let want = [
        ("open", Lifecycle::Active, false),
        ("hidden", Lifecycle::Archived, false),
        ("closed-visible", Lifecycle::Idle, false),
        ("null-hidden", Lifecycle::Idle, false),
        ("null-active", Lifecycle::Archived, false),
        ("primary", Lifecycle::Active, true),
        ("no-type", Lifecycle::Active, false),
        ("empty-type", Lifecycle::Idle, false),
        ("blank-type", Lifecycle::Idle, false),
        ("cap-primary", Lifecycle::Active, true),
        ("space-primary", Lifecycle::Active, true),
    ];
    for (id, lc, prim) in want {
        let r = by_id(&recs, id);
        assert_eq!((r.lifecycle, r.is_primary), (lc, prim), "{id}");
    }
}

#[test]
fn an_empty_type_devswarm_row_is_unresolved_and_differs_from_a_closed_visible_child() {
    ah_engine::init();
    defaults::init().unwrap();
    let recs = snap::records(db("roles", true).to_str().unwrap()).unwrap().unwrap();
    let (empty, closed) = (by_id(&recs, "empty-type"), by_id(&recs, "closed-visible"));
    assert_eq!((empty.role, closed.role), (Role::Unresolved, Role::Child));
    assert_eq!((empty.lifecycle, closed.lifecycle), (Lifecycle::Idle, Lifecycle::Idle));
    assert!(!empty.is_primary && !closed.is_primary);
    let same_id = |r: &WorkspaceRecord| WorkspaceRecord { id: String::new(), path: None, branch: None, title: None, paused: false, pr: None, ..r.clone() };
    assert_ne!(same_id(&empty), same_id(&closed));
    assert_eq!(by_id(&recs, "primary").role, Role::Primary);
}

fn orca_rows() -> Vec<Value> {
    let doc: Value = serde_json::from_str(
        &std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/harness/orca-worktree-list.json")).unwrap(),
    )
    .unwrap();
    doc["result"]["worktrees"].as_array().unwrap().clone()
}

fn orca_file() -> ah_engine::harness::schema::File {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/defaults/harness/orca.toml");
    toml::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[test]
fn orca_records_map_a_captured_worktree_list() {
    ah_engine::init();
    defaults::init().unwrap();
    let f = orca_file();
    let rs: Vec<WorkspaceRecord> = orca_rows().iter().map(|r| record::build(&f, r, &derive).unwrap()).collect();
    let get = |n: &str| rs.iter().find(|r| r.title.as_deref() == Some(n)).unwrap().clone();
    let main = get("main");
    assert_eq!((main.lifecycle, main.is_primary, main.branch.as_deref(), main.parent.as_deref()), (Lifecycle::Active, true, Some("main"), None));
    let a = get("feat-a");
    assert_eq!((a.lifecycle, a.is_primary, a.parent.as_deref(), a.pr), (Lifecycle::Active, false, Some("repo-1::/work/proj/main"), Some(json!(12))));
    // completed means archived although isArchived stays false
    assert_eq!(get("feat-done").lifecycle, Lifecycle::Archived);
    assert_eq!(get("feat-flag").lifecycle, Lifecycle::Archived);
    // the parent only in the lineage still makes a child
    let l = get("lineage-only");
    assert!(!l.is_primary && l.parent.as_deref() == Some("repo-1::/work/proj/main"));
    // no parent and not the main worktree: no role evidence, so not a Primary
    assert!(!get("second-root").is_primary);
    assert_eq!(a.id, "repo-1::/work/proj/feat-a");
}

#[test]
fn an_orca_row_that_names_no_role_is_unresolved_not_a_primary_and_never_archived() {
    ah_engine::init();
    defaults::init().unwrap();
    let f = orca_file();
    let r = record::build(&f, &json!({"id": "x::/w", "path": "/w", "workspaceStatus": "completed", "isArchived": true}), &derive).unwrap();
    assert!(!r.is_primary);
    assert_eq!(r.lifecycle, Lifecycle::Active);
}

#[test]
fn devswarm_cli_rows_of_list_info_and_create_map_title_and_pr() {
    ah_engine::init();
    defaults::init().unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/defaults/harness/devswarm.toml");
    let f: ah_engine::harness::schema::File = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let row = r#"{"id": "b1", "branch": "feat/x", "label": "Title x", "pullRequestId": "pr-9"}"#;
    for (op, stdout) in [("workspace.list", format!("[{row}]")), ("workspace.info", row.to_string()), ("workspace.create", format!("{{\"workspace\": {row}}}"))]
    {
        let p = f.ops[op].parse.as_ref().unwrap();
        let rows = ah_engine::harness::parse::parse(&f, p, &stdout).unwrap().rows;
        assert_eq!(rows.len(), 1, "{op}");
        assert_eq!(
            (rows[0]["id"].as_str(), rows[0]["title"].as_str(), rows[0]["pr"].as_str()),
            (Some("b1"), Some("Title x"), Some("pr-9")),
            "{op}: {:?}",
            rows[0]
        );
    }
}
