//! The uniform workspace record (T-119 #1106, plan §4): `{id, path, branch, title, lifecycle, is_primary, parent, paused, pr}`,
//! one shape for every host. A harness fills it in two steps, both from its own file: the `[record]` table maps host fields
//! onto uniform ones ([`parse::map_of`]), and the derive script named by `[record] lifecycle_derive` decides what no single
//! host field says (lifecycle, role, a branch with its prefix stripped). The engine holds no host name and no host value.
//!
//! One rule is fixed for every harness and applied LAST, in Rust, so no harness file and no script can override it: a record
//! whose role is unknown (the script answered no boolean) is a Primary, and a Primary of unknown role is never archived or
//! deleting. A host that cannot say who a workspace is must never get it archived or deleted on that account.
use super::parse::{map_of, map_row};
use super::schema::{File, MapSpec};
use crate::defaults;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where a workspace is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lifecycle {
    /// Open and in use.
    Active,
    /// Present but not in use.
    Idle,
    /// Retired (kept, not deleted).
    Archived,
    /// Being removed.
    Deleting,
}

/// The uniform workspace record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    /// The host's id of the workspace.
    pub id: String,
    /// Its checkout directory.
    pub path: Option<String>,
    /// Its branch (no host prefix).
    pub branch: Option<String>,
    /// Its title.
    pub title: Option<String>,
    /// Where it is in its life.
    pub lifecycle: Lifecycle,
    /// A Primary (not a child). An unknown role is a Primary.
    pub is_primary: bool,
    /// The workspace it was created from.
    pub parent: Option<String>,
    /// Work on it is paused.
    pub paused: bool,
    /// The host's own reference to its pull request.
    pub pr: Option<Value>,
}

/// The loose shape a mapped row and a derive answer merge into, before the fixed rule is applied.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Wire {
    id: Value,
    path: Value,
    branch: Value,
    title: Value,
    lifecycle: Value,
    is_primary: Value,
    parent: Value,
    paused: Value,
    pr: Value,
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The name of the derive script of `f` as the script runner knows it (`harness/<stem>`), when `[record]` names one.
pub fn derive_script(f: &File) -> Option<String> {
    let path = f.record.get(defaults::text("harness.record_derive_key"))?;
    let stem = path.strip_prefix(defaults::text("harness.logic_prefix"))?.strip_suffix(defaults::text("script.ext"))?;
    Some(format!("{}{stem}", defaults::text("harness.script_dir")))
}

/// What the derive script is given: the mapped record, the host row as read (only the fields the host had), and the harness's
/// `[record_words]`.
pub fn derive_input(f: &File, mapped: &Value, row: &Value) -> Value {
    let mut m = Map::new();
    m.insert(defaults::text("harness.derive_in_record").into(), mapped.clone());
    m.insert(defaults::text("harness.derive_in_row").into(), row.clone());
    m.insert(defaults::text("harness.derive_in_words").into(), serde_json::to_value(&f.record_words).unwrap_or(Value::Null));
    Value::Object(m)
}

/// The uniform record of one host `row`. `derive(script, input)` runs the harness's derive script (`None`: it did not answer,
/// and the mapped fields stand alone). `None` when the row has no id: it names no workspace.
pub fn build(f: &File, row: &Value, derive: &dyn Fn(&str, &Value) -> Option<Value>) -> Option<WorkspaceRecord> {
    let mapped = map_row(row, &map_of(f, &MapSpec::Named(defaults::text("harness.record_map_name").to_string())));
    let mut merged = mapped.as_object().cloned().unwrap_or_default();
    if let Some(script) = derive_script(f)
        && let Some(Value::Object(answer)) = derive(&script, &derive_input(f, &mapped, row))
    {
        merged.extend(answer);
    }
    let w: Wire = serde_json::from_value(Value::Object(merged)).unwrap_or_default();
    let id = text(&w.id)?;
    let known_role = w.is_primary.as_bool();
    let mut lifecycle = serde_json::from_value(w.lifecycle).unwrap_or(Lifecycle::Active);
    // the fixed rule: an unknown role is a Primary, and is never archived or deleting
    if known_role.is_none() && matches!(lifecycle, Lifecycle::Archived | Lifecycle::Deleting) {
        lifecycle = Lifecycle::Active;
    }
    Some(WorkspaceRecord {
        id,
        path: text(&w.path),
        branch: text(&w.branch),
        title: text(&w.title),
        lifecycle,
        is_primary: known_role.unwrap_or(true),
        parent: text(&w.parent),
        paused: w.paused.as_bool().unwrap_or(false),
        pr: Some(w.pr).filter(|p| !p.is_null()),
    })
}

#[cfg(test)]
mod tests;
