//! The uniform workspace record (T-119 #1106, plan §4): `{id, path, branch, title, lifecycle, role, is_primary, parent, paused, pr}`,
//! one shape for every host. A harness fills it in two steps, both from its own file: the `[record]` table maps host fields
//! onto uniform ones ([`parse::map_of`]), and the derive script named by `[record] lifecycle_derive` decides what no single
//! host field says (lifecycle, role, a branch with its prefix stripped). The engine holds no host name and no host value.
//!
//! One rule is fixed for every harness and applied LAST, in Rust, so no harness file and no script can override it: the role is
//! tri-state ([`Role`]). `is_primary` is true only on positive evidence (the script answered `true`); a record whose role is
//! unresolved (no answer, or no boolean) is not a Primary and is never archived or deleting. A host that cannot say who a
//! workspace is must never get it archived or deleted on that account. Same shape as `RequestHarness` (`role_unresolved`).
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

/// What the evidence says about who a workspace is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Positive evidence: a Primary.
    Primary,
    /// Positive evidence: a child.
    Child,
    /// No evidence (no answer, or not a boolean).
    Unresolved,
}

impl Role {
    fn of(v: &Value) -> Self {
        match v.as_bool() {
            Some(true) => Self::Primary,
            Some(false) => Self::Child,
            None => Self::Unresolved,
        }
    }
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
    /// What the evidence says about who it is: primary, child, or unresolved (no evidence). A reader that acts on a non-Primary
    /// must act on `role == child` only: an unresolved seat is never a child and never archived or deleting.
    pub role: Role,
    /// The protected-workspace flag, derived from `role` (true only for `Primary`). It marks a workspace the engine protects, not a
    /// role or a privilege proof (the hardened process proof of #1141 is the daemon's, never this flag).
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
    /// The key is `harness.record_role_key` (a test pins it).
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
    let map = map_of(f, &MapSpec::Named(defaults::text("harness.record_map_name").to_string()));
    // an empty [record] map maps nothing: the raw host row is never the record
    let mut mapped = if map.is_empty() { Value::Object(Map::new()) } else { map_row(row, &map) };
    let script = derive_script(f);
    if script.is_some()
        && let Some(m) = mapped.as_object_mut()
    {
        // with a derive script the role comes from its answer alone: a stale owner-copy mapping of is_primary never claims Primary
        m.remove(defaults::text("harness.record_role_key"));
    }
    let mut merged = mapped.as_object().cloned().unwrap_or_default();
    if let Some(script) = script
        && let Some(Value::Object(answer)) = derive(&script, &derive_input(f, &mapped, row))
    {
        merged.extend(answer);
    }
    let w: Wire = serde_json::from_value(Value::Object(merged)).unwrap_or_default();
    let id = text(&w.id)?;
    let role = Role::of(&w.is_primary);
    let mut lifecycle = serde_json::from_value(w.lifecycle).unwrap_or(Lifecycle::Active);
    // the fixed rule: an unresolved role is never archived or deleting
    if role == Role::Unresolved && matches!(lifecycle, Lifecycle::Archived | Lifecycle::Deleting) {
        lifecycle = Lifecycle::Active;
    }
    Some(WorkspaceRecord {
        id,
        path: text(&w.path),
        branch: text(&w.branch),
        title: text(&w.title),
        lifecycle,
        role,
        is_primary: role == Role::Primary,
        parent: text(&w.parent),
        paused: w.paused.as_bool().unwrap_or(false),
        pr: Some(w.pr).filter(|p| !p.is_null()),
    })
}

#[cfg(test)]
mod tests;
