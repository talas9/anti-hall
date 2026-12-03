//! The poke of a stale workspace, built by the engine. A workspace descriptor is data any agent can write, so the argv arrays it
//! may carry (`nudgeCommand`, `escalateCommand`, kept from older releases) are NEVER executed: a descriptor field only says the
//! workspace asked to be poked, and what runs is the engine-owned template `devswarm_act.argv_poke` (a hivecontrol argv whose one
//! `{id}` slot takes the validated workspace id), checked against the same verb allow-list as every other action and run as the
//! configured hivecontrol. An empty template means no poke: a stale workspace escalates at once. Escalation runs no command.
//! Old descriptors keep loading unchanged (nothing is removed); the first time a workspace is seen carrying such a field, one
//! line is written to `devswarm_act.legacy_command_log`.
use super::exec::append_line;
use crate::defaults;
use crate::meshw::idlock::{devswarm_root, is_safe_id};
use serde_json::{Value, json};
use std::path::Path;

/// The poke argv for workspace `id`: the configured template with `{id}` filled in, or `None` when the template is empty, the id
/// is not a safe id (or could be read as a flag), the template does not start with the hivecontrol head every action uses, its
/// verb is not in `devswarm_act.verbs`, or it does not hold exactly one `{id}` slot.
pub fn poke_argv(id: &str) -> Option<Vec<String>> {
    let tpl = defaults::list("devswarm_act.argv_poke");
    if tpl.len() < 2 || !is_safe_id(id) || id.starts_with('-') {
        return None;
    }
    let head = defaults::list("devswarm_act.argv_create");
    let verb_ok = defaults::list("devswarm_act.verbs").iter().any(|e| e.split_once(':').is_some_and(|(v, _)| tpl.get(1).is_some_and(|t| v == *t)));
    let slot = defaults::text("devswarm_act.poke_id_slot");
    if head.first() != tpl.first() || !verb_ok || tpl.iter().filter(|w| **w == slot).count() != 1 {
        return None;
    }
    Some(tpl.iter().map(|w| if *w == slot { id.to_string() } else { (*w).to_string() }).collect())
}

/// Whether a descriptor field holds a command (a non-empty array); such a field only opts the workspace in to the engine's poke.
pub fn carries_command(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

/// Record, once per workspace, that its descriptor still carries legacy command fields (named in `fields`). The record names the
/// fields, never their content.
pub fn note_legacy(home: &Path, id: &str, fields: &[&str], now: i64) {
    if fields.is_empty() || !is_safe_id(id) {
        return;
    }
    let file = devswarm_root(home).join(defaults::text("devswarm_act.legacy_command_log"));
    let kind = defaults::text("devswarm_act.legacy_command_event");
    let seen = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .any(|r| r.get("kind").and_then(Value::as_str) == Some(kind) && r.get("details").and_then(|d| d.get("id")).and_then(Value::as_str) == Some(id));
    if !seen {
        append_line(&file, &json!({"ts": now, "kind": kind, "details": {"id": id, "fields": fields}}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_template_is_empty_so_no_poke_is_built_and_bad_ids_never_fill_a_slot() {
        defaults::set_overlay(&[]);
        assert_eq!(poke_argv("ws-1"), None, "no template shipped: no poke");
        for bad in ["", "-x", "../a", "a b", "a;b"] {
            assert_eq!(poke_argv(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_legacy_command_is_noted_once_per_workspace_by_field_name_only() {
        let home = crate::testtmp::path(format!("ah-pokecmd-{}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&home); // keep: a fresh scratch dir
        note_legacy(&home, "ws-1", &["nudgeCommand"], 1);
        note_legacy(&home, "ws-1", &["nudgeCommand", "escalateCommand"], 2);
        note_legacy(&home, "ws-2", &["escalateCommand"], 3);
        note_legacy(&home, "ws-3", &[], 4);
        let text = std::fs::read_to_string(devswarm_root(&home).join(defaults::text("devswarm_act.legacy_command_log"))).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.contains("\"ws-1\"") && text.contains("\"ws-2\"") && !text.contains("ws-3"));
        let _gone = std::fs::remove_dir_all(&home); // keep: scratch cleanup
    }
}
