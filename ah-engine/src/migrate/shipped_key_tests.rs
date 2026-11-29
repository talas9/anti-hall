//! The shipped keys against the Node settings store's own paths (needs the migrate schema, a layer above the scan crate #848).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // tests

use crate::cfgstore::{Effective, Layers, Source, parse_user};
use crate::defaults;
use serde_json::{Value as Json, json};
use std::path::Path;

fn no_env(_: &str) -> Option<String> {
    None
}

fn layers(settings: Json, toml_text: &str) -> Layers {
    Layers { settings, user: parse_user(Path::new("t.toml"), toml_text).unwrap(), ..Default::default() }
}

/// The dotted paths of `v` under `prefix` (every node, so the flat and the nested form of a key are both found).
fn paths_of(prefix: &str, v: &Json, out: &mut std::collections::BTreeSet<String>) {
    out.insert(prefix.to_string());
    if let Json::Object(o) = v {
        for (k, x) in o {
            paths_of(&format!("{prefix}.{k}"), x, out);
        }
    }
}

/// settings.json is shared with the Node settings store, which owns every `section.key` of its schema and the pre-0.108.4
/// `jev.integrations.<id>` form (#195 made every shipped key readable from settings.json, so a shipped key named like one of
/// these paths would read the user's Node value as an engine tunable: `jev.integrations.newRequest = "on"` turned a shadow
/// integration on in the engine while Node ignored it).
#[test]
fn no_shipped_key_is_a_path_the_node_settings_store_owns() {
    let mut paths = std::collections::BTreeSet::new();
    // One setting registered on both sides is not a collision: the Node store documents the engine's own key at its own path
    // (same `section.key`, same type, same default), so the owner's `settings.json` value IS the engine setting (e.g. the task
    // snapshot kill switch). A collision is a path the engine ships with a different meaning, told apart by its default.
    let mut shared = std::collections::BTreeSet::new();
    for e in crate::migrate::settings::entries() {
        paths_of(&e.section, &json!({ e.key.as_str(): {} }), &mut paths);
        let path = format!("{}.{}", e.section, e.key);
        let node_default = match &e.default {
            Some(crate::checks::jsport::json::J::Bool(b)) => Some(json!(b)),
            Some(crate::checks::jsport::json::J::Num(n)) => serde_json::Number::from_f64(*n).map(Json::Number),
            Some(crate::checks::jsport::json::J::Str(s)) => Some(json!(s)),
            _ => None,
        };
        if node_default.is_some() && defaults::get(&path).map(|s| s.value.to_json()) == node_default {
            shared.insert(path);
        }
    }
    assert!(shared.contains("taskstate.snapshot_enabled"), "the shared-setting case this exemption exists for is gone: {shared:?}");
    let old = format!("{}.{}", defaults::text("migrate.settings_section_jev"), defaults::text("migrate.integrations_key_prefix").trim_end_matches('.'));
    paths.insert(old);
    let hit: Vec<&String> = paths.iter().filter(|p| !shared.contains(*p) && defaults::get(p).is_some()).collect();
    assert!(hit.is_empty(), "shipped keys named like Node settings.json paths: {hit:?}");
    // the behaviour behind it: the old per-integration form changes nothing the engine resolves
    let l = layers(json!({"jev": {"integrations": {"newRequest": "on"}}}), "");
    let r = Effective::resolve(&l, &no_env);
    let from_settings: Vec<&str> = r.iter().filter(|(_, x)| x.source == Source::Settings).map(|(k, _)| k).collect();
    assert!(from_settings.is_empty(), "read from settings.json: {from_settings:?}");
}


