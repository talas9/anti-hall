//! Mail of archived workspaces (GH #1303), as a pure read-time filter. A box whose workspace is archived keeps its rows (nothing is
//! deleted or marked) but stops counting as unread, and a needs-reply row whose conversation is over (an archived recipient or sender,
//! or a later row that answers it by an explicit `--reply-to` link) stops being owed. Nothing is stored: a verb that reads recomputes
//! the answer from the roster, so unarchiving a workspace restores its counts and owed replies.
//!
//! Every switch lives in `mesh.toml` (`mesh.mail_*`); each is on by default and has an off value.
use crate::defaults;
use crate::meshw::common::Inv;
use crate::meshw::ident::{self, R};
use crate::meshw::rosterrows;
use crate::meshw::store::MeshStore;
use crate::meshw::summary;
use std::collections::{HashMap, HashSet};

/// One workspace as mail handling sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct WsMail {
    /// The roster says the workspace is archived.
    pub archived: bool,
    /// Its title, when the roster knows one.
    pub title: Option<String>,
}

/// The roster's verdict on every workspace of the project, by id. `st` may be a read-only handle: nothing here writes.
pub fn states(inv: &Inv, repo_key: &str, st: &MeshStore) -> R<HashMap<String, WsMail>> {
    let sum = summary::compute(st, inv, None)?;
    let main = ident::resolve_context(&inv.cwd, false)?.main_worktree;
    let built = rosterrows::build(inv, repo_key, st, &sum, main.as_deref())?;
    Ok(rosterrows::mail_states(&built.rows).into_iter().map(|(id, archived, title)| (id, WsMail { archived, title })).collect())
}

/// The archived ids, computed once per call (`None`: no roster, nobody is archived).
pub fn archived_ids(states: Option<&HashMap<String, WsMail>>) -> HashSet<String> {
    states.map(|m| m.iter().filter(|(_, v)| v.archived).map(|(k, _)| k.clone()).collect()).unwrap_or_default()
}

/// Whether unread of archived boxes is kept out of the live count (`mesh.mail_exclude_archived`).
pub fn exclude_archived() -> bool {
    defaults::num("mesh.mail_exclude_archived") == 1
}
