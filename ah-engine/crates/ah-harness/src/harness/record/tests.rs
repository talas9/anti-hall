use super::*;
use serde_json::json;

fn file(record: &str, words: &str) -> File {
    toml::from_str(&format!("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n[record]\n{record}\n[record_words]\n{words}\n")).unwrap()
}

const MAP: &str =
    "id = \"id\"\npath = \"path\"\nbranch = \"branch\"\ntitle = \"title\"\nparent = \"parent\"\npr = \"pr\"\nlifecycle_derive = \"logic/harness/t-derive.js\"";

fn none(_: &str, _: &Value) -> Option<Value> {
    None
}

#[test]
fn the_mapping_alone_fills_the_fields_and_names_the_derive_script() {
    crate::defaults::init().unwrap();
    let f = file(MAP, "");
    assert_eq!(derive_script(&f).as_deref(), Some("harness/t-derive"));
    let r = build(&f, &json!({"id": "w1", "path": "/p", "branch": "b", "title": "T", "parent": "w0", "pr": 7}), &none).unwrap();
    assert_eq!(
        (r.id.as_str(), r.path.as_deref(), r.branch.as_deref(), r.title.as_deref(), r.parent.as_deref()),
        ("w1", Some("/p"), Some("b"), Some("T"), Some("w0"))
    );
    assert_eq!(r.pr, Some(json!(7)));
    assert!(!r.paused);
}

#[test]
fn a_row_without_an_id_is_no_record() {
    crate::defaults::init().unwrap();
    assert!(build(&file(MAP, ""), &json!({"path": "/p"}), &none).is_none());
}

#[test]
fn the_derive_script_gets_the_mapped_record_the_row_and_the_words_and_its_answer_wins() {
    crate::defaults::init().unwrap();
    let f = file(MAP, "k = \"v\"");
    let seen = std::cell::RefCell::new(None);
    let derive = |script: &str, input: &Value| {
        *seen.borrow_mut() = Some((script.to_string(), input.clone()));
        Some(json!({"lifecycle": "archived", "is_primary": false, "branch": "stripped", "paused": true}))
    };
    let r = build(&f, &json!({"id": "w1", "branch": "refs/x", "extra": 1}), &derive).unwrap();
    let (script, input) = seen.into_inner().unwrap();
    assert_eq!(script, "harness/t-derive");
    assert_eq!(input["words"], json!({"k": "v"}));
    assert_eq!(input["row"]["extra"], json!(1));
    assert_eq!(input["record"]["branch"], json!("refs/x"));
    assert!(input["record"].get("extra").is_none(), "the record holds only mapped fields");
    assert_eq!((r.lifecycle, r.is_primary, r.branch.as_deref(), r.paused), (Lifecycle::Archived, false, Some("stripped"), true));
}

#[test]
fn an_unresolved_role_is_not_a_primary_and_is_never_archived_or_deleting() {
    crate::defaults::init().unwrap();
    let f = file(MAP, "");
    for answer in
        [json!({"lifecycle": "archived", "is_primary": null}), json!({"lifecycle": "deleting"}), json!({"lifecycle": "archived", "is_primary": "maybe"})]
    {
        let a = answer.clone();
        let r = build(&f, &json!({"id": "w1"}), &move |_: &str, _: &Value| Some(a.clone())).unwrap();
        assert!(!r.is_primary && r.lifecycle == Lifecycle::Active, "{answer}: {r:?}");
    }
    // no derive answer at all: the same
    let r = build(&f, &json!({"id": "w1"}), &none).unwrap();
    assert!(!r.is_primary && r.lifecycle == Lifecycle::Active);
    // a known child keeps its lifecycle
    let r = build(&f, &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({"lifecycle": "deleting", "is_primary": false}))).unwrap();
    assert!(!r.is_primary && r.lifecycle == Lifecycle::Deleting);
    // a positive Primary answer is the only way to be one
    let r = build(&f, &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({"is_primary": true}))).unwrap();
    assert!(r.is_primary);
    // an idle unresolved stays idle
    let r = build(&f, &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({"lifecycle": "idle"}))).unwrap();
    assert_eq!(r.lifecycle, Lifecycle::Idle);
}

#[test]
fn with_a_derive_script_a_mapped_is_primary_never_claims_primary() {
    crate::defaults::init().unwrap();
    // an old owner copy that still maps is_primary
    let f = file(&format!("{MAP}\nis_primary = \"isMain\""), "");
    let r = build(&f, &json!({"id": "w1", "isMain": true}), &none).unwrap();
    assert!(!r.is_primary, "{r:?}");
}

#[test]
fn an_empty_record_map_never_lets_the_raw_host_row_become_the_record() {
    crate::defaults::init().unwrap();
    let f = file("", "");
    assert!(build(&f, &json!({"id": "w1", "is_primary": true, "path": "/p"}), &none).is_none());
}

#[test]
fn an_unknown_lifecycle_word_reads_as_active() {
    crate::defaults::init().unwrap();
    let r = build(&file(MAP, ""), &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({"lifecycle": "zombie", "is_primary": false}))).unwrap();
    assert_eq!(r.lifecycle, Lifecycle::Active);
}

#[test]
fn every_shipped_harness_names_a_derive_script_that_exists_under_the_logic_prefix() {
    crate::defaults::init().unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall/engine");
    for name in ["devswarm", "orca"] {
        let f: File = toml::from_str(&std::fs::read_to_string(dir.join("defaults/harness").join(format!("{name}.toml"))).unwrap()).unwrap();
        let path = f.record.get(crate::defaults::text("harness.record_derive_key")).unwrap_or_else(|| panic!("{name}: no derive script"));
        assert!(dir.join(path).is_file(), "{name}: {path} is missing");
        // script_dir and logic_prefix must agree: the script name the runner gets resolves to a file under logic/
        let script = derive_script(&f).unwrap_or_else(|| panic!("{name}"));
        let ext = crate::defaults::text("script.ext");
        assert!(dir.join("logic").join(format!("{script}{ext}")).is_file(), "{name}: script {script} does not resolve under logic/");
    }
}

#[test]
fn the_record_carries_the_tri_state_role_and_is_primary_is_derived_from_it() {
    crate::defaults::init().unwrap();
    let f = file(MAP, "");
    for (answer, role, primary) in [
        (json!(true), Role::Primary, true),
        (json!(false), Role::Child, false),
        (Value::Null, Role::Unresolved, false),
        (json!("maybe"), Role::Unresolved, false),
    ] {
        let r = build(&f, &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({ crate::defaults::text("harness.record_role_key"): answer }))).unwrap();
        assert_eq!((r.role, r.is_primary), (role, primary), "{answer}");
    }
    let r = build(&f, &json!({"id": "w1"}), &none).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap()["role"], json!("unresolved"));
    // the wire key is the one Wire reads
    assert_eq!(serde_json::from_value::<Wire>(json!({ crate::defaults::text("harness.record_role_key"): true })).unwrap().is_primary, json!(true));
}
