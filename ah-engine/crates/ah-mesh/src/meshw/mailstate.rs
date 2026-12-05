//! Mail of archived workspaces (GH #1303). A box whose workspace is archived keeps its rows (nothing is deleted) but stops counting as
//! unread, and a needs-reply row whose conversation is over (an archived recipient or sender, or an answer already sent) stops being owed.
//! The second is a recorded state change: a row in the `needs_reply_cleared` side table plus one log event per pass.
//!
//! Every switch lives in `mesh.toml` (`mesh.mail_*`); each is on by default and has an off value.
use crate::checks::guardkit::ojson::OVal;
use crate::defaults;
use crate::meshw::clog;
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

/// Whether the mail switch `key` is on (1).
fn on(key: &str) -> bool {
    defaults::num(key) == 1
}

/// The roster's verdict on every workspace of the project, by id.
pub fn states(inv: &Inv, repo_key: &str, st: &MeshStore) -> R<HashMap<String, WsMail>> {
    let sum = summary::compute(st, inv, None)?;
    let main = ident::resolve_context(&inv.cwd, false)?.main_worktree;
    let built = rosterrows::build(inv, repo_key, st, &sum, main.as_deref())?;
    Ok(rosterrows::mail_states(&built.rows).into_iter().map(|(id, archived, title)| (id, WsMail { archived, title })).collect())
}

/// Settle the needs-reply rows whose conversation is over and say so in one log event. Best effort: a failure leaves the rows owed
/// (they are re-examined next pass) and is not an error of the caller's verb. Returns `(reason, count)` pairs.
pub fn settle(inv: &Inv, st: &MeshStore, states: &HashMap<String, WsMail>) -> Vec<(String, u64)> {
    if !on("mesh.mail_record_cleared") {
        return Vec::new();
    }
    let archived: HashSet<String> = states.iter().filter(|(_, v)| v.archived).map(|(k, _)| k.clone()).collect();
    let limit = defaults::num("mesh.mail_settle_max_rows") as i64;
    let done = st.settle_needs_reply(&archived, on("mesh.mail_clear_archived"), on("mesh.mail_clear_replied"), inv.now, limit).unwrap_or_default();
    let total: u64 = done.iter().map(|(_, n)| n).sum();
    if total > 0 {
        let by_reason = done.iter().map(|(r, n)| format!("{r}={n}")).collect::<Vec<_>>().join(",");
        let msg = defaults::render("mesh.mail_event_msg", &[("count", &total), ("reasons", &by_reason)]);
        clog::event(inv, defaults::text("mesh.mail_event_op"), &msg, vec![(defaults::text("mesh.mail_event_ctx_count"), OVal::Num(total as f64))]);
    }
    done
}

/// Whether unread of archived boxes is kept out of the live count (`mesh.mail_exclude_archived`).
pub fn exclude_archived() -> bool {
    on("mesh.mail_exclude_archived")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meshw::store::MeshRow;

    fn store(tag: &str) -> (std::path::PathBuf, MeshStore) {
        let dir = crate::testtmp::path(format!("ah-mailstate-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir)); // keep: a stale directory of an earlier run of this test
        let st = MeshStore::open(&dir.join("devswarm.db")).unwrap();
        (dir, st)
    }

    fn put(st: &MeshStore, to: &str, from: &str, ts: i64, needs_reply: bool) {
        let row = MeshRow {
            workspace_id: to.into(),
            ts,
            hash: Some(format!("{to}-{from}-{ts}")),
            body: "b".into(),
            sender: Some(from.into()),
            recipient: Some(to.into()),
            mtype: Some("direct".into()),
            needs_reply,
            ..MeshRow::default()
        };
        assert!(st.append_mesh_row(&row).unwrap().inserted);
    }

    fn owed(st: &MeshStore, ws: &str) -> usize {
        st.reader().needs_reply(ws).unwrap().len()
    }

    fn archived(ids: &[&str]) -> HashMap<String, WsMail> {
        ids.iter().map(|i| ((*i).to_string(), WsMail { archived: true, title: None })).collect()
    }

    fn inv(dir: &std::path::Path) -> Inv {
        Inv { home: dir.into(), write_home: dir.into(), env: HashMap::new(), cwd: "/".into(), now: 9_000, stdin: None, store_override: None }
    }

    #[test]
    fn reply_owed_clears_when_the_sender_is_archived_and_the_row_is_kept() {
        let (dir, st) = store("sender");
        put(&st, "live", "gone", 100, true);
        assert_eq!(owed(&st, "live"), 1, "owed until settled");
        let done = settle(&inv(&dir), &st, &archived(&["gone"]));
        assert_eq!(done, vec![("sender_archived".to_string(), 1)]);
        assert_eq!(owed(&st, "live"), 0, "an archived sender is owed nothing");
        assert_eq!(st.reader().message_count("live").unwrap(), 1, "the message itself is kept");
        assert!(settle(&inv(&dir), &st, &archived(&["gone"])).is_empty(), "a second pass changes nothing");
        crate::discard::harmless(std::fs::remove_dir_all(dir)); // keep: test cleanup
    }

    #[test]
    fn reply_owed_clears_when_the_recipient_is_archived() {
        let (dir, st) = store("recipient");
        put(&st, "gone", "live", 100, true);
        let done = settle(&inv(&dir), &st, &archived(&["gone"]));
        assert_eq!(done, vec![("recipient_archived".to_string(), 1)]);
        assert_eq!(owed(&st, "gone"), 0);
        crate::discard::harmless(std::fs::remove_dir_all(dir)); // keep: test cleanup
    }

    #[test]
    fn reply_owed_clears_when_a_reply_exists_and_not_before() {
        let (dir, st) = store("replied");
        put(&st, "b", "a", 100, true);
        assert_eq!(owed(&st, "b"), 1);
        put(&st, "a", "b", 200, false);
        assert_eq!(owed(&st, "b"), 0, "b answered a: no longer owed on read");
        let done = settle(&inv(&dir), &st, &HashMap::new());
        assert_eq!(done, vec![("replied".to_string(), 1)], "and the state change is recorded");
        crate::discard::harmless(std::fs::remove_dir_all(dir)); // keep: test cleanup
    }

    #[test]
    fn a_live_conversation_is_left_alone() {
        let (dir, st) = store("live");
        put(&st, "b", "a", 100, true);
        put(&st, "a", "b", 50, false); // before the question: not an answer
        assert!(settle(&inv(&dir), &st, &archived(&["other"])).is_empty());
        assert_eq!(owed(&st, "b"), 1, "still owed");
        crate::discard::harmless(std::fs::remove_dir_all(dir)); // keep: test cleanup
    }
}
