use super::*;
use serde_json::json;

fn file(record: &str, words: &str) -> File {
    toml::from_str(&format!("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"t\"\n[record]\n{record}\n[record_words]\n{words}\n")).unwrap()
}

const MAP: &str = "id = \"id\"\npath = \"path\"\nbranch = \"branch\"\ntitle = \"title\"\nparent = \"parent\"\npr = \"pr\"\nlifecycle_derive = \"logic/harness/t-derive.js\"";

fn none(_: &str, _: &Value) -> Option<Value> {
    None
}

#[test]
fn the_mapping_alone_fills_the_fields_and_names_the_derive_script() {
    crate::defaults::init().unwrap();
    let f = file(MAP, "");
    assert_eq!(derive_script(&f).as_deref(), Some("harness/t-derive"));
    let r = build(&f, &json!({"id": "w1", "path": "/p", "branch": "b", "title": "T", "parent": "w0", "pr": 7}), &none).unwrap();
    assert_eq!((r.id.as_str(), r.path.as_deref(), r.branch.as_deref(), r.title.as_deref(), r.parent.as_deref()), ("w1", Some("/p"), Some("b"), Some("T"), Some("w0")));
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
fn an_unknown_role_is_a_primary_and_is_never_archived_or_deleting() {
    crate::defaults::init().unwrap();
    let f = file(MAP, "");
    for answer in [json!({"lifecycle": "archived", "is_primary": null}), json!({"lifecycle": "deleting"}), json!({"lifecycle": "archived", "is_primary": "maybe"})] {
        let a = answer.clone();
        let r = build(&f, &json!({"id": "w1"}), &move |_: &str, _: &Value| Some(a.clone())).unwrap();
        assert!(r.is_primary && r.lifecycle == Lifecycle::Active, "{answer}: {r:?}");
    }
    // no derive answer at all: the same
    let r = build(&f, &json!({"id": "w1"}), &none).unwrap();
    assert!(r.is_primary && r.lifecycle == Lifecycle::Active);
    // a known child keeps its lifecycle, a known Primary keeps what the host says
    let r = build(&f, &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({"lifecycle": "deleting", "is_primary": false}))).unwrap();
    assert!(!r.is_primary && r.lifecycle == Lifecycle::Deleting);
    // an idle unknown stays idle
    let r = build(&f, &json!({"id": "w1"}), &|_: &str, _: &Value| Some(json!({"lifecycle": "idle"}))).unwrap();
    assert_eq!(r.lifecycle, Lifecycle::Idle);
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
        assert!(derive_script(&f).is_some(), "{name}");
    }
}
