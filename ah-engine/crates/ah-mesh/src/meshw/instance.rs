//! Loss-free migration of a path-derived mesh id, only with a current instance's mailbox witness.
use super::common::{self, Inv};
use super::ident::{self, R};
use super::idlock;
use crate::checks::guardkit::ojson::OVal;
use crate::defaults;

pub(super) fn migrate(inv: &Inv, id: &str) -> R<Option<String>> {
    let caller = crate::harness::detect::for_request_current_in(&inv.env, Some(&inv.cwd));
    let mailbox = super::pull::env_mailbox(inv);
    migrate_with(inv, id, &caller, mailbox.as_deref())?;
    Ok((caller.workspace_id() == Some(id)).then(|| caller.identity.get(defaults::text("mesh_write.instance_identity")).cloned().flatten()).flatten())
}

fn migrate_with(inv: &Inv, id: &str, caller: &crate::harness::detect::RequestHarness, mailbox: Option<&str>) -> R<()> {
    if caller.workspace_id() != Some(id) {
        return Ok(());
    }
    let field = |key| caller.identity.get(defaults::text(key)).cloned().flatten();
    let (Some(old), Some(instance)) = (field("mesh_write.instance_legacy_identity"), field("mesh_write.instance_identity")) else {
        return Ok(());
    };
    if old == id || !idlock::is_safe_id(&old) {
        return Ok(());
    }
    let Some(_lock) = idlock::acquire(&inv.home, &old) else {
        return ident::refuse_text("mesh_write.instance_migration_busy", &[]);
    };
    let result = (|| {
        let Some(mut legacy) = ident::read_descriptor(&inv.home, &old) else {
            return Ok(());
        };
        let to_key = defaults::text("mesh_write.instance_to_field");
        if let Some(OVal::Str(to)) = legacy.get(to_key)
            && to != id
        {
            return Ok(());
        }
        let key = defaults::text("mesh_write.instance_key_field");
        match legacy.get(key) {
            Some(OVal::Str(saved)) if saved == &instance => {}
            Some(_) => return Ok(()),
            None => {
                let Some(mailbox) = mailbox else { return Ok(()) };
                let witness = legacy.get(defaults::text("mesh_write.field_mailbox_handle")).and_then(|v| match v {
                    OVal::Str(s) => Some(s.as_str()),
                    _ => None,
                });
                if witness != Some(mailbox) { return Ok(()) }
            }
        }
        let root = idlock::devswarm_root(&inv.home);
        let target = root.join(defaults::text("mesh_write.dir_workspaces")).join(format!("{id}{}", defaults::text("mesh_write.json_suffix")));
        let mut migrated = match ident::read_descriptor(&inv.home, id) {
            Some(d)
                if d.get(defaults::text("mesh_write.instance_from_field")) == Some(&OVal::Str(old.clone()))
                    && d.get(key) == Some(&OVal::Str(instance.clone())) =>
            {
                d
            }
            Some(_) => return Ok(()),
            None => legacy.clone(),
        };
        migrated.set(defaults::text("mesh_write.instance_id_field"), OVal::Str(id.into()));
        migrated.set(defaults::text("mesh_write.instance_from_field"), OVal::Str(old.clone()));
        migrated.set(key, OVal::Str(instance.clone()));
        let repo = legacy.get(defaults::text("mesh_write.instance_owner_field")).and_then(|v| match v {
            OVal::Str(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        });
        let Some(repo) = repo else {
            return Ok(());
        };
        // SQL rekeys atomically before publishing the descriptor. A crash replays from the retained source.
        // Legacy files and mailbox paths stay intact, including on a failed or retried migration.
        let store = common::open_store(inv, &repo)?;
        store.migrate_instance_id(&old, id).map_err(|e| ident::Defer(e.to_string()))?;
        crate::atomic::write(&target, format!("{}\n", migrated.stringify_pretty())).map_err(|e| ident::Defer(e.to_string()))?;
        legacy.set(to_key, OVal::Str(id.into()));
        legacy.set(key, OVal::Str(instance));
        super::pull::write_descriptor(inv, &old, &legacy).map_err(|e| ident::Defer(e.to_string()))?;
        if !common::read_aliases(&inv.home, &inv.env).iter().any(|(from, to)| from == &old && to == id)
            && !common::write_alias(
                inv,
                &old,
                id,
                legacy.get("worktreePath").and_then(|v| match v {
                    OVal::Str(s) => Some(s.as_str()),
                    _ => None,
                }),
            )
        {
            return ident::refuse_text("mesh_write.instance_migration_busy", &[]);
        }
        Ok(())
    })();
    _lock.release();
    result
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::harness::detect::RequestHarness;
    use crate::meshw::store::{CursorPut, RegistryRow};
    use std::collections::HashMap;

    #[test]
    fn instance_migration_replays_without_loss_and_refuses_a_recreated_paths_mailbox() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("instance-migration-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let inv = Inv {
            home: home.clone(),
            write_home: home.clone(),
            env: HashMap::new(),
            cwd: "/".into(),
            now: 1_795_000_000_000,
            stdin: None,
            store_override: None,
        };
        common::init_new_store(&inv, "repo-key").unwrap();
        let store = common::open_store(&inv, "repo-key").unwrap();
        let old = "legacy-id";
        let new = "instance-one";
        let row = RegistryRow { id: old.into(), worktree_path: Some("/work/reused".into()), session_id: Some("session".into()), ..RegistryRow::default() };
        store.upsert_registry(&row, inv.now, |_, _| true).unwrap();
        store.append_message(old, inv.now, Some("message-hash"), "retained mail").unwrap();
        store.set_cursor(old, 7, inv.now).unwrap();
        store.set_gate(old, "done", true, "owner", inv.now).unwrap();
        store
            .reader_cursor_txn(&[CursorPut {
                partition: old.into(),
                ns: "store".into(),
                reader: "reader".into(),
                value: 1,
                retired_line: None,
                updated_at: inv.now,
            }])
            .unwrap();
        let desc = serde_json::json!({"id":old,"worktreePath":"/work/reused","sessionId":"session","ownerKey":"repo-key","mailboxHandle":"mail-one","inboxPath":"/old/inbox","cursorPath":"/old/cursor"});
        let desc = OVal::parse(&desc.to_string()).unwrap();
        super::super::pull::write_descriptor(&inv, old, &desc).unwrap();
        let mut caller = RequestHarness::default();
        caller.child_identity_field = Some("mesh_workspace_id".into());
        caller.identity.insert("mesh_workspace_id".into(), Some(new.into()));
        caller.identity.insert("legacy_mesh_workspace_id".into(), Some(old.into()));
        caller.identity.insert("workspace_instance".into(), Some("wt2:local:one".into()));
        migrate_with(&inv, new, &caller, Some("mail-two")).unwrap();
        assert!(ident::read_descriptor(&home, new).is_none());
        // Occupied targets refuse atomically; no source message or cursor is consumed.
        store.append_message("occupied", inv.now, Some("occupied-hash"), "independent mail").unwrap();
        caller.identity.insert("mesh_workspace_id".into(), Some("occupied".into()));
        assert!(migrate_with(&inv, "occupied", &caller, Some("mail-one")).is_err());
        assert!(store.registry_row(old).unwrap().is_some());
        assert_eq!(store.reader().last_messages(old, 10).unwrap().len(), 1);
        caller.identity.insert("mesh_workspace_id".into(), Some(new.into()));
        migrate_with(&inv, new, &caller, Some("mail-one")).unwrap();
        migrate_with(&inv, new, &caller, Some("mail-one")).unwrap();
        migrate_with(&inv, new, &caller, None).unwrap();
        assert!(store.registry_row(old).unwrap().is_none());
        assert!(store.registry_row(new).unwrap().is_some());
        assert_eq!(store.reader().last_messages(new, 10).unwrap().len(), 1);
        assert_eq!(store.reader().cursor(new).unwrap(), 7);
        assert_eq!(store.reader().reader_cursors(new).unwrap().len(), 1);
        let migrated = ident::read_descriptor(&home, new).unwrap();
        assert_eq!(migrated.get("inboxPath"), desc.get("inboxPath"));
        assert_eq!(migrated.get("cursorPath"), desc.get("cursorPath"));
        assert!(ident::read_descriptor(&home, old).is_some());
        caller.identity.insert("mesh_workspace_id".into(), Some("instance-two".into()));
        caller.identity.insert("workspace_instance".into(), Some("wt2:local:two".into()));
        migrate_with(&inv, "instance-two", &caller, Some("mail-one")).unwrap();
        assert!(ident::read_descriptor(&home, "instance-two").is_none());
        assert_eq!(store.reader().last_messages(new, 10).unwrap().len(), 1);
        // An orphaned history partition also migrates, without needing a registry row.
        store.append_message("orphan", inv.now, Some("orphan-hash"), "orphan mail").unwrap();
        store.migrate_instance_id("orphan", "orphan-new").unwrap();
        store.migrate_instance_id("orphan", "orphan-new").unwrap();
        assert_eq!(store.reader().last_messages("orphan-new", 10).unwrap().len(), 1);
    }
}
