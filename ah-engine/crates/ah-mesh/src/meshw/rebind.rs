//! Which mailbox a `mesh register` over an existing record leaves in it (T-1169, T-1178).
//!
//! A lead that comes back in a new terminal has a new Orca mailbox handle, and the record keeps the old one while the session id is the
//! same (`pull::register_mailbox` changes a binding on a session transition only), so the mail pull refuses it and mail goes to a closed
//! terminal. An explicit register moves the binding when the caller stands in that very workspace and the old terminal is proven closed.
//! Otherwise the binding stays and the answer says why. A session transition (`pull::register_mailbox`) does not override this for a
//! terminal's handle: another session of the same workspace must not take the mailbox of an open terminal. Only the recorded handle changes: imported mail lives in the workspace's own inbox
//! file and store partition, and the import dedupe hash is taken under the workspace, so nothing already imported is lost or counted twice.
use crate::checks::guardkit::ojson::OVal;
use crate::defaults;
use crate::meshw::common::Inv;
use crate::meshw::{hivecontrol, pull};

/// What becomes of the recorded handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Nothing to change: no handle is recorded, the caller has no mailbox, or the recorded one is the caller's own.
    Same,
    /// The caller's handle replaces it.
    Rebind,
    /// It stays, for this reason.
    Keep(Kept),
}

/// Why a different handle stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
    /// Its terminal is open.
    Live,
    /// The caller stands in another workspace.
    Foreign,
    /// Nothing proves the terminal closed, or which workspace the caller stands in.
    Unknown,
}

impl Kept {
    /// The reason word of the answer.
    pub(super) fn word(self) -> &'static str {
        defaults::text(match self {
            Kept::Live => "devswarm_cli.reason_mailbox_live",
            Kept::Foreign => "devswarm_cli.reason_mailbox_foreign",
            Kept::Unknown => "devswarm_cli.reason_mailbox_unknown",
        })
    }

    /// The sentence of the answer.
    pub(super) fn note(self, id: &str, handle: &str) -> String {
        let key = match self {
            Kept::Live => "devswarm_cli.msg_mailbox_live",
            Kept::Foreign => "devswarm_cli.msg_mailbox_foreign",
            Kept::Unknown => "devswarm_cli.msg_mailbox_unknown",
        };
        defaults::render(key, &[("id", &id), ("handle", &handle)])
    }
}

/// `recorded` is the handle in the record, `own` the caller's mailbox handles, `workspace` the workspace the caller resolves to and `id`
/// the record's. `terminals` lists the handles of every open terminal, `None` when that list is not complete; it is asked last, and only
/// for a handle that starts with `prefix` (a terminal's: a chat never shows in that list, so its absence proves nothing).
fn verdict(recorded: Option<&str>, own: &[&str], workspace: Option<&str>, id: &str, prefix: &str, terminals: impl FnOnce() -> Option<Vec<String>>) -> Verdict {
    let Some(recorded) = recorded.filter(|r| !r.trim().is_empty()) else { return Verdict::Same };
    if own.is_empty() || own.contains(&recorded) || workspace == Some(recorded) {
        return Verdict::Same;
    }
    match workspace {
        None => return Verdict::Keep(Kept::Unknown),
        Some(w) if w != id => return Verdict::Keep(Kept::Foreign),
        Some(_) => {}
    }
    if !recorded.starts_with(prefix) {
        return Verdict::Keep(Kept::Unknown);
    }
    match terminals() {
        None => Verdict::Keep(Kept::Unknown),
        Some(open) if open.iter().any(|h| h == recorded) => Verdict::Keep(Kept::Live),
        Some(_) => Verdict::Rebind,
    }
}

/// The handles of every terminal Orca has open; `None` when the call failed, was cut short, or a row names no
/// handle. An empty list is `None` too: an answer without the list reads the same.
fn open_terminals(h: &crate::harness::Harness) -> Option<Vec<String>> {
    use crate::harness::{op, runner::System, safety::Caller, safety::Table, tele::FileSink};
    let env = op::lookup_env()?;
    let req = op::Request {
        op: defaults::text("devswarm_cli.op_terminal_list"),
        args: Default::default(),
        passthrough: Vec::new(),
        caller: Caller::Lookup,
        env: &env,
        cwd: None,
        own_bin: false,
        known_bin_only: true,
    };
    let out = op::run(h, &Table::current(), &req, &System::configured(), &FileSink);
    if !out.ok || out.truncated || out.capped || out.rows.is_empty() {
        return None;
    }
    let field = defaults::text("devswarm_cli.field_terminal_row_handle");
    out.rows.iter().map(|r| r.get(field).and_then(serde_json::Value::as_str).map(str::to_string)).collect()
}

/// Settle the mailbox handle of `desc`, the record of `id` as an explicit register is about to write it over `existing`: the caller's
/// own handle when the verdict is to rebind; the recorded one, also over a session transition that already replaced a terminal's handle,
/// when it is to be kept. Returns why a different handle was kept, with that handle.
pub(super) fn settle(inv: &Inv, id: &str, existing: &OVal, desc: &mut OVal) -> Option<(Kept, String)> {
    let key = defaults::text("mesh_write.field_mailbox_handle");
    let harness = hivecontrol::harness_for(&inv.env).filter(|h| h.name == defaults::text("mesh_write.native_harness"))?;
    let recorded = pull::field_str(existing, key)?;
    let prefix = defaults::text("devswarm_cli.terminal_handle_prefix");
    // only a terminal can be proven open or closed; a session transition's move of any other handle stands
    if pull::field_str(desc, key).as_deref() != Some(recorded.as_str()) && !recorded.starts_with(prefix) {
        return None;
    }
    let caller = crate::harness::detect::for_request_current_in(&inv.env, Some(&inv.cwd));
    let own: Vec<&str> = harness.file.mailbox_identity.iter().filter_map(|field| hivecontrol::identity_of(&caller, field)).collect();
    match verdict(Some(&recorded), &own, caller.workspace_id(), id, prefix, || open_terminals(&harness)) {
        Verdict::Same => None,
        Verdict::Rebind => {
            desc.set(key, OVal::Str((*own.first()?).to_string()));
            None
        }
        Verdict::Keep(why) => {
            desc.set(key, OVal::Str(recorded.clone()));
            Some((why, recorded))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)] // tests: a panic is the failure report
    use super::*;

    const ID: &str = "ws-1";

    fn judge(recorded: Option<&str>, own: &[&str], workspace: Option<&str>, open: Option<&[&str]>) -> Verdict {
        verdict(recorded, own, workspace, ID, "term_", || open.map(|o| o.iter().map(|h| (*h).to_string()).collect()))
    }

    #[test]
    fn a_closed_terminal_of_the_callers_own_workspace_is_replaced() {
        assert_eq!(judge(Some("term_old"), &["term_new"], Some(ID), Some(&["term_new", "term_x"])), Verdict::Rebind);
        assert_eq!(judge(Some("term_old"), &["chat-9"], Some(ID), Some(&["term_x"])), Verdict::Rebind, "the lead moved from a terminal to a chat");
    }

    #[test]
    fn a_handle_that_is_not_proven_closed_stays_with_its_reason() {
        assert_eq!(judge(Some("term_old"), &["term_new"], Some(ID), Some(&["term_new", "term_old"])), Verdict::Keep(Kept::Live));
        assert_eq!(judge(Some("term_old"), &["term_new"], Some(ID), None), Verdict::Keep(Kept::Unknown), "the list is not complete");
        assert_eq!(judge(Some("chat-1"), &["term_new"], Some(ID), Some(&["term_new"])), Verdict::Keep(Kept::Unknown), "a chat is never in the list");
    }

    #[test]
    fn a_caller_of_another_workspace_or_of_none_never_asks_for_the_terminals() {
        let never = || -> Option<Vec<String>> { panic!("the terminal list was asked for") };
        assert_eq!(verdict(Some("term_old"), &["term_new"], Some("ws-2"), ID, "term_", never), Verdict::Keep(Kept::Foreign));
        assert_eq!(verdict(Some("term_old"), &["term_new"], None, ID, "term_", never), Verdict::Keep(Kept::Unknown));
        assert_eq!(verdict(Some("chat-1"), &["term_new"], Some(ID), ID, "term_", never), Verdict::Keep(Kept::Unknown));
    }

    #[test]
    fn an_own_or_missing_handle_and_a_caller_without_a_mailbox_change_nothing() {
        let (new, both): (&[&str], &[&str]) = (&["term_new"], &["term_a", "chat-1"]);
        for (recorded, own) in [(None, new), (Some(" "), new), (Some("term_a"), both), (Some("chat-1"), both), (Some("term_a"), &[])] {
            assert_eq!(judge(recorded, own, Some(ID), None), Verdict::Same, "{recorded:?} {own:?}");
        }
        assert_eq!(judge(Some(ID), &["term_new"], Some(ID), None), Verdict::Same, "the pull accepts the workspace id as the handle");
    }

    #[test]
    fn every_reason_has_its_word_and_a_short_sentence() {
        defaults::init().unwrap();
        for (why, word) in [(Kept::Live, "live"), (Kept::Foreign, "foreign"), (Kept::Unknown, "unknown")] {
            assert_eq!(why.word(), word);
            let note = why.note(ID, "term_old");
            assert!(note.contains("term_old") && !note.contains('{') && note.len() <= 115, "{note}");
        }
    }
}
