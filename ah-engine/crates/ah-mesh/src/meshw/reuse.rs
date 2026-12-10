//! GH #1356 (workspace freshness): the no-reuse guard of a direct `send`. A workspace that reported DONE (its `done` gate is set,
//! `devswarm_cli.done_gate`) is finished; new scope sent to it would roll it into compaction instead of starting fresh. The first such
//! send is let through with a warning (recorded per workspace); every later one is refused until the Primary spawns a fresh workspace
//! seeded from the handover. A question, an answer, a reply or an ack-only message is not new scope and is never judged here;
//! `--allow-reuse` sends anyway (and `relay` passes it through). Keys and texts: mesh_write.toml (`mesh_write.reuse_*`).

use crate::defaults;
use crate::meshw::common::Inv;
use crate::meshw::ident::R;

/// What the guard decided for one direct send.
#[derive(Debug, PartialEq)]
pub enum Reuse {
    /// Not a DONE workspace, the guard is off, or the caller passed `--allow-reuse`.
    Pass,
    /// The first new scope sent to this DONE workspace: sent, with this warning in the answer.
    Warn(String),
    /// A DONE workspace already warned about: refused with this text.
    Block(String),
}

fn marker(inv: &Inv, id: &str) -> std::path::PathBuf {
    inv.write_home
        .join(defaults::text("mesh_write.dir_anti_hall"))
        .join(defaults::text("mesh_write.dir_devswarm"))
        .join(defaults::text("mesh_write.reuse_dir"))
        .join(format!("{}{}", crate::meshw::send::hash_from_workspace_id(id), defaults::text("mesh_write.json_suffix")))
}

/// Decides a direct send of new scope to workspace `id` (`done`: its done gate is set). Nothing is written here: a warned send is
/// recorded by [`record_warned`] only once its message is stored. A workspace whose done gate is no longer set drops its marker.
pub fn check(inv: &Inv, id: &str, done: bool, allow: bool) -> R<Reuse> {
    if !done {
        clear(inv, id);
        return Ok(Reuse::Pass);
    }
    if allow || defaults::num("mesh_write.reuse_guard") == 0 {
        return Ok(Reuse::Pass);
    }
    if marker(inv, id).is_file() {
        crate::metrics::bump_shared(defaults::text("mesh_write.reuse_metric"), &[("outcome", defaults::text("mesh_write.reuse_blocked"))]);
        return Ok(Reuse::Block(defaults::render("mesh_write.reuse_msg_block", &[("id", &id)])));
    }
    Ok(Reuse::Warn(defaults::render("mesh_write.reuse_msg_warn", &[("id", &id)])))
}

/// Records the warning of a send that was stored, so the next new scope to `id` is refused.
pub fn record_warned(inv: &Inv, id: &str) {
    let path = marker(inv, id);
    if let Some(dir) = path.parent() {
        crate::discard::harmless(std::fs::create_dir_all(dir)); // keep: a marker that cannot be written only delays the block
    }
    let body = serde_json::json!({ "id": id, "warnedAt": inv.now }).to_string();
    crate::discard::harmless(std::fs::write(&path, body)); // keep: as above
    crate::metrics::bump_shared(defaults::text("mesh_write.reuse_metric"), &[("outcome", defaults::text("mesh_write.reuse_warned"))]);
}

/// Drops the warning marker of `id` (its done gate was cleared: a later DONE starts with a warning again).
pub fn clear(inv: &Inv, id: &str) {
    let path = marker(inv, id);
    if path.is_file() {
        crate::discard::harmless(std::fs::remove_file(path)); // keep: a marker that stays only blocks until the next check clears it
    }
}
