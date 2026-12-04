//! The engine-owned safety table (plan §2.2, `harness_ops.toml`) and the trust gate. A harness file supplies argv, parsing and
//! error mapping only; this module decides whether a call may run at all:
//!
//! * an op with no row never runs (fail closed: a harness may declare ops the engine has not classified);
//! * an automatic caller reaches only ops whose row lists its kind;
//! * an `owner_destructive` op runs for the owner's own request only (never an agent, a lookup or an automatic kind);
//! * passthrough arguments only where the row allows them;
//! * the deny-list is applied to the FULLY rendered argv (passthrough included);
//! * an identity / role lookup reaches only `read` ops;
//! * trust: an op reachable from an automatic kind, any `destructive_read` or `owner_destructive` op (whoever calls it) and every
//!   lookup are held while the harness file SHA differs from its shipped manifest entry (or has none) until the owner runs
//!   `ah-engine harness trust <name>`, which records the file's sha256; any later edit re-arms the hold.
use super::load::{Harness, Layer};
use crate::{bootstrap, defaults};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// What an op does to the host, least to most destructive (the declaration order is the order a derive is checked by).
#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Reads only.
    Read,
    /// Changes host state recoverably.
    SoftWrite,
    /// A read that consumes (a message taken cannot be read again).
    DestructiveRead,
    /// Deletes; the owner's request only.
    OwnerDestructive,
}

/// One op's row.
#[derive(Debug, Clone, Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Row {
    /// The class.
    pub class: Class,
    /// Engine-owned class overrides for host-specific effects.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_harness: BTreeMap<String, Class>,
    /// The automatic kinds that may reach it.
    #[serde(default)]
    pub auto: Vec<String>,
    /// Whether the caller's trailing arguments may follow.
    #[serde(default)]
    pub passthrough: bool,
    /// Whether the op acts on a named workspace (a required target slot).
    #[serde(default)]
    pub target: bool,
    /// Whether the op waits on the host (a long poll): its harness file must say how long, so the call is not killed mid-wait.
    #[serde(default)]
    pub wait: bool,
}

impl Row {
    /// Effect on the selected host.
    pub fn class_for(&self, host: &str) -> Class {
        self.by_harness.get(host).copied().unwrap_or(self.class)
    }
}

/// The table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    /// Op -> row.
    pub ops: BTreeMap<String, Row>,
    /// Arguments never sent.
    pub deny: Vec<String>,
}

impl Table {
    /// The table of the loaded defaults (empty, so nothing runs, when it does not read).
    pub fn current() -> Table {
        if !defaults::has("harness_ops.ops") {
            return Table::default();
        }
        let ops = serde_json::from_value(defaults::raw("harness_ops.ops").to_json()).unwrap_or_default();
        Table { ops, deny: defaults::list("harness_ops.deny_argv").into_iter().map(str::to_string).collect() }
    }

    /// The row of `op`.
    pub fn row(&self, op: &str) -> Option<&Row> {
        self.ops.get(op)
    }

    /// Whether `op` is a targeted op.
    pub fn targeted(&self, op: &str) -> bool {
        self.row(op).is_some_and(|r| r.target)
    }
}

/// Who started a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// An automatic trigger of the engine, by its dsact kind (`auto-archive`, `poke`, ...).
    Automatic(String),
    /// The owner's own request.
    Owner,
    /// An agent's own command.
    Agent,
    /// An identity / role lookup the engine runs on its own (read ops only, trust-gated like an automatic kind).
    Lookup,
}

impl Caller {
    /// The caller's telemetry word.
    pub fn word(&self) -> String {
        match self {
            Caller::Automatic(k) => k.clone(),
            Caller::Owner => defaults::text("harness.caller_owner").to_string(),
            Caller::Agent => defaults::text("harness.caller_agent").to_string(),
            Caller::Lookup => defaults::text("harness.caller_lookup").to_string(),
        }
    }
}

/// The trust records (harness name -> sha256 the owner accepted).
pub fn trust_path() -> Option<PathBuf> {
    bootstrap::state_dir().map(|d| d.join(defaults::text("harness.trust_file")))
}

fn trust_records() -> BTreeMap<String, String> {
    trust_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Whether `h` is trusted: its loaded bytes matched their shipped manifest SHA, or the owner recorded exactly this file's trust
/// hash (its bytes plus any values the pristine fill added, [`super::load::trust_hash`]).
pub fn trusted(h: &Harness) -> bool {
    h.pristine_identical || trust_records().get(&h.name).is_some_and(|s| *s == h.sha256)
}

/// Why `harness trust` must not record `h`, given the editable file's bytes on disk now (`None`: it may). Trust names what the
/// owner reviewed: the edited file. When another layer answered (a broken edit fell back to a last-known-good copy) or the file
/// changed since it loaded, recording the loaded hash would trust bytes the owner did not choose, so it is refused, saying why.
pub fn trust_refusal(h: &Harness, edited_now: Option<&[u8]>) -> Option<String> {
    // the same composite the load recorded: the file as it is now plus the values the pristine fill added to it
    let current = edited_now.map(|b| super::load::trust_hash(b, &h.fill));
    if h.layer == Layer::Edited && current.as_deref() == Some(h.sha256.as_str()) {
        return None;
    }
    let why = h.rejected.clone().unwrap_or_else(|| defaults::text("harness.trust_stale").to_string());
    Some(defaults::render("harness.trust_not_loaded", &[("name", &h.name), ("layer", &h.layer.code()), ("detail", &why)]))
}

/// Record the owner's trust in `h` (its current hash).
pub fn trust(h: &Harness) -> std::io::Result<PathBuf> {
    let path = trust_path().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    let mut rec = trust_records();
    rec.insert(h.name.clone(), h.sha256.clone());
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    crate::atomic::write(&path, serde_json::to_vec_pretty(&rec).unwrap_or_default())?;
    Ok(path)
}

/// Whether `caller` may run `op` of `h` at all (before rendering). `Err` is (kind, the line to show).
pub fn admit(table: &Table, h: &Harness, op: &str, caller: &Caller) -> Result<(), (super::ErrorKind, String)> {
    use super::ErrorKind::Refused;
    let Some(row) = table.row(op) else { return Err((Refused, defaults::render("harness.err_no_row", &[("op", &op)]))) };
    // deletes: the owner's own request only (an agent, a lookup or an automatic kind never reaches one)
    if row.class_for(&h.name) == Class::OwnerDestructive && *caller != Caller::Owner {
        return Err((Refused, defaults::render("harness.err_owner_destructive", &[("op", &op), ("kind", &caller.word())])));
    }
    if let Caller::Automatic(kind) = caller
        && !row.auto.iter().any(|k| k == kind)
    {
        return Err((Refused, defaults::render("harness.err_auto_kind", &[("op", &op), ("kind", kind)])));
    }
    if *caller == Caller::Lookup && row.class_for(&h.name) != Class::Read {
        return Err((Refused, defaults::render("harness.err_lookup_class", &[("op", &op)])));
    }
    let gated = !row.auto.is_empty() || row.class_for(&h.name) >= Class::DestructiveRead || *caller == Caller::Lookup;
    if gated && !trusted(h) {
        return Err((Refused, defaults::render("harness.err_untrusted", &[("op", &op), ("name", &h.name)])));
    }
    Ok(())
}

/// Whether passthrough arguments may follow `op`.
pub fn passthrough_allowed(table: &Table, op: &str) -> bool {
    table.row(op).is_some_and(|r| r.passthrough)
}

/// Whether argv element `a` sends denied argument `d`: equal to it, or it followed by `=`; a short flag (`-x`) also inside a
/// single-dash bundle (`-ax`) or with its value attached (`-xvalue`).
fn sends(a: &str, d: &str) -> bool {
    if a == d || a.strip_prefix(d).is_some_and(|r| r.starts_with('=')) {
        return true;
    }
    let short = d.strip_prefix('-').filter(|f| !f.starts_with('-')).and_then(|f| f.chars().next().filter(|_| f.chars().count() == 1));
    match (short, a.strip_prefix('-').filter(|b| !b.starts_with('-'))) {
        (Some(x), Some(bundle)) => bundle.starts_with(x) || (bundle.chars().all(|c| c.is_ascii_alphabetic()) && bundle.contains(x)),
        _ => false,
    }
}

/// The first denied argument of a fully rendered argv.
pub fn denied(table: &Table, argv: &[String]) -> Option<String> {
    argv.iter().find(|a| table.deny.iter().any(|d| sends(a, d))).cloned()
}
