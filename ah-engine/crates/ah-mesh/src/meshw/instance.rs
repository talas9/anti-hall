//! Loss-free migration of a path-derived mesh id, only with matching instance or mailbox evidence.
use super::common::{self, Inv};
use super::ident::{self, R};
use super::idlock;
use crate::checks::guardkit::ojson::OVal;
use crate::defaults;

pub(super) fn migrate(inv: &Inv, id: &str) -> R<Option<String>> {
    #[cfg(test)]
    let (caller, mailbox) = match tests::seam::take() {
        Some(fixed) => fixed,
        None => (crate::harness::detect::for_request_current_in(&inv.env, Some(&inv.cwd)), super::pull::env_mailbox(inv)),
    };
    #[cfg(not(test))]
    let (caller, mailbox) = (crate::harness::detect::for_request_current_in(&inv.env, Some(&inv.cwd)), super::pull::env_mailbox(inv));
    migrate_with(inv, id, &caller, mailbox.as_deref())?;
    Ok((caller.workspace_id() == Some(id)).then(|| caller.identity.get(defaults::text("mesh_write.instance_identity")).cloned().flatten()).flatten())
}

// Preserve unknown fields and refuse corrupt/conflicting alias state instead of starting a fresh map.
fn alias_document(inv: &Inv, old: &str, id: &str, worktree: Option<&str>) -> R<(std::path::PathBuf, Option<String>)> {
    let path = idlock::devswarm_root(&inv.home).join(defaults::text("mesh_write.alias_file"));
    let refuse = || ident::Defer(defaults::text("mesh_write.instance_migration_busy").into());
    let mut doc = match std::fs::read_to_string(&path) {
        Ok(text) => match OVal::parse(&text) {
            Some(d @ OVal::Obj(_)) => d,
            _ => return Err(refuse()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => OVal::Obj(Vec::new()),
        Err(_) => return Err(refuse()),
    };
    let key = defaults::text("mesh_write.alias_key");
    let mut aliases = match doc.get(key) {
        Some(a @ OVal::Obj(_)) => a.clone(),
        None => OVal::Obj(Vec::new()),
        _ => return Err(refuse()),
    };
    if let Some(entry) = aliases.get(old) {
        return if entry.get("to") == Some(&OVal::Str(id.into())) { Ok((path, None)) } else { Err(refuse()) };
    }
    aliases.set(
        old,
        OVal::Obj(vec![
            ("to".into(), OVal::Str(id.into())),
            ("worktree".into(), worktree.map_or(OVal::Null, |w| OVal::Str(w.into()))),
            ("at".into(), OVal::Num(inv.now as f64)),
        ]),
    );
    doc.set(key, aliases);
    Ok((path, Some(format!("{}\n", doc.stringify_pretty()))))
}

// Every field the legacy descriptor carries and the destination lacks (a mailbox handle, an inbox or cursor path) is kept.
fn union_descriptor(mut dest: OVal, legacy: &OVal) -> OVal {
    if let OVal::Obj(fields) = legacy {
        for (k, v) in fields {
            if k != defaults::text("mesh_write.instance_to_field") && dest.get(k).is_none() {
                dest.set(k, v.clone());
            }
        }
    }
    dest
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
                if witness != Some(mailbox) {
                    return Ok(());
                }
            }
        }
        let root = idlock::devswarm_root(&inv.home);
        let target = root.join(defaults::text("mesh_write.dir_workspaces")).join(format!("{id}{}", defaults::text("mesh_write.json_suffix")));
        // A destination this instance already registered (register before the witness arrived) merges loss-free: its own
        // instance key, or no key and no mail or read position yet. Another instance's or another source's destination refuses.
        let from_key = defaults::text("mesh_write.instance_from_field");
        let (mut migrated, merge) = match ident::read_descriptor(&inv.home, id) {
            Some(d) => {
                if d.get(from_key).is_some_and(|from| from != &OVal::Str(old.clone())) {
                    return Ok(());
                }
                let owned = match d.get(key) {
                    Some(OVal::Str(saved)) if saved == &instance => true,
                    Some(_) => return Ok(()),
                    None => false,
                };
                (union_descriptor(d, &legacy), Some(owned))
            }
            None => (legacy.clone(), None),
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
        let worktree = legacy.get("worktreePath").and_then(|v| match v {
            OVal::Str(s) => Some(s.clone()),
            _ => None,
        });
        alias_document(inv, &old, id, worktree.as_deref())?;
        // SQL rekeys atomically before publishing the descriptor. A crash replays from the retained source.
        // Legacy files and mailbox paths stay intact, including on a failed or retried migration.
        let store = common::open_store(inv, &repo)?;
        let moved = match merge {
            Some(owned) => store.merge_instance_id(&old, id, owned),
            None => store.migrate_instance_id(&old, id).map(|()| true),
        };
        if !moved.map_err(|e| ident::Defer(e.to_string()))? {
            return Ok(());
        }
        crate::atomic::write(&target, format!("{}\n", migrated.stringify_pretty())).map_err(|e| ident::Defer(e.to_string()))?;
        legacy.set(to_key, OVal::Str(id.into()));
        legacy.set(key, OVal::Str(instance));
        super::pull::write_descriptor(inv, &old, &legacy).map_err(|e| ident::Defer(e.to_string()))?;
        let (alias_path, alias_bytes) = alias_document(inv, &old, id, worktree.as_deref())?;
        if let Some(bytes) = alias_bytes {
            crate::atomic::write(&alias_path, bytes).map_err(|e| ident::Defer(e.to_string()))?;
        }
        Ok(())
    })();
    _lock.release();
    result
}

#[allow(clippy::unwrap_used, clippy::expect_used)]
#[cfg(test)]
mod tests {
    /// Test plumbing: the caller and mailbox `migrate` would resolve through the host CLI.
    pub(super) mod seam {
        use crate::harness::detect::RequestHarness;
        use std::cell::RefCell;
        thread_local! {
            static FIXED: RefCell<Option<(RequestHarness, Option<String>)>> = const { RefCell::new(None) };
        }
        pub fn set(caller: RequestHarness, mailbox: Option<&str>) {
            FIXED.with(|f| *f.borrow_mut() = Some((caller, mailbox.map(str::to_string))));
        }
        pub fn take() -> Option<(RequestHarness, Option<String>)> {
            FIXED.with(|f| f.borrow().clone())
        }
        pub fn clear() {
            FIXED.with(|f| *f.borrow_mut() = None);
        }
    }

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
        let aliases = idlock::devswarm_root(&home).join(defaults::text("mesh_write.alias_file"));
        std::fs::write(&aliases, "unparseable retained alias data").unwrap();
        assert!(migrate_with(&inv, new, &caller, Some("mail-one")).is_err());
        assert_eq!(std::fs::read_to_string(&aliases).unwrap(), "unparseable retained alias data");
        assert!(store.registry_row(old).unwrap().is_some());
        std::fs::write(
            &aliases,
            serde_json::json!({"version":99,"custom":{"keep":true},defaults::text("mesh_write.alias_key"):{"unrelated":{"to":"dest","unknown":"preserved"}}})
                .to_string(),
        )
        .unwrap();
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
        let aliases: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&aliases).unwrap()).unwrap();
        assert_eq!(aliases["version"], 99);
        assert_eq!(aliases["custom"]["keep"], true);
        assert_eq!(aliases[defaults::text("mesh_write.alias_key")]["unrelated"]["unknown"], "preserved");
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

    /// #1263 review: a new chat registers its instance id before the legacy mailbox witness is seen (`register` writes the
    /// destination descriptor, registry row and zero cursors, and receives its own mail); the later matching witness still
    /// merges the legacy partition loss-free through the same `register` path, and replays change nothing.
    #[test]
    fn register_before_witness_then_migration_merges_legacy_mail_loss_free() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("instance-register-first-{}", std::process::id()));
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").current_dir(&repo).env("GIT_CONFIG_GLOBAL", "/dev/null").args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}");
        };
        git(&["init", "-q"]);
        let wt = std::fs::canonicalize(&repo).unwrap().display().to_string();
        let inv = Inv {
            home: home.clone(),
            write_home: home.clone(),
            env: HashMap::new(),
            cwd: wt.clone(),
            now: 1_795_000_000_000,
            stdin: None,
            store_override: None,
        };
        let repo_key = ident::resolve_context(&wt, true).unwrap().repo_key.unwrap();
        common::init_new_store(&inv, &repo_key).unwrap();
        let store = common::open_store(&inv, &repo_key).unwrap();
        let (old, new) = ("legacy-reg", "instance-reg");
        store.upsert_registry(&RegistryRow { id: old.into(), worktree_path: Some(wt.clone()), ..RegistryRow::default() }, inv.now, |_, _| true).unwrap();
        store.append_message(old, inv.now, Some("legacy-read"), "legacy read mail").unwrap();
        store.append_message(old, inv.now, Some("legacy-unread"), "legacy unread mail").unwrap();
        store.set_cursor(old, 1, inv.now).unwrap();
        let desc = serde_json::json!({"id":old,"worktreePath":wt,"ownerKey":repo_key,"mailboxHandle":"mail-one","inboxPath":"/legacy/inbox"});
        super::super::pull::write_descriptor(&inv, old, &OVal::parse(&desc.to_string()).unwrap()).unwrap();
        let mut caller = RequestHarness::default();
        caller.child_identity_field = Some("mesh_workspace_id".into());
        caller.identity.insert("mesh_workspace_id".into(), Some(new.into()));
        caller.identity.insert("legacy_mesh_workspace_id".into(), Some(old.into()));
        caller.identity.insert("workspace_instance".into(), Some("wt2:local:reg".into()));
        let register = || {
            let argv: Vec<String> = ["register", new, "--worktree", &wt, "--session", "chat-two"].iter().map(|s| s.to_string()).collect();
            super::super::lifeverbs::register(&inv, &super::super::args::parse(&argv)).unwrap()
        };
        // 1. register first: the new chat's own mailbox is no witness, so the legacy partition stays where it is
        seam::set(caller.clone(), Some("mail-two"));
        register();
        let dest = ident::read_descriptor(&home, new).expect("register wrote the destination");
        assert_eq!(dest.get("workspaceInstance"), Some(&OVal::Str("wt2:local:reg".into())));
        assert!(dest.get("migratedFrom").is_none());
        assert_eq!(store.reader().last_messages(old, 10).unwrap().len(), 2);
        store.append_message(new, inv.now, Some("dest-own"), "mail sent to the new id").unwrap();
        // 2. the matching witness arrives later: migration runs over the existing destination and merges
        seam::set(caller.clone(), Some("mail-one"));
        register();
        let merged = ident::read_descriptor(&home, new).unwrap();
        assert_eq!(merged.get("migratedFrom"), Some(&OVal::Str(old.into())));
        assert_eq!(merged.get("mailboxHandle"), Some(&OVal::Str("mail-one".into())));
        let mail: Vec<_> = store.reader().last_messages(new, 10).unwrap();
        assert_eq!(mail.len(), 3, "every legacy and destination message is kept");
        assert!(store.reader().last_messages(old, 10).unwrap().is_empty());
        assert_eq!(store.reader().cursor(new).unwrap(), 1, "only the legacy message already read stays read");
        assert!(store.registry_row(old).unwrap().is_none());
        assert_eq!(store.registry_row(new).unwrap().unwrap().session_id.as_deref(), Some("chat-two"));
        let legacy = ident::read_descriptor(&home, old).expect("legacy descriptor retained");
        assert_eq!(legacy.get("migratedTo"), Some(&OVal::Str(new.into())));
        assert_eq!(legacy.get("inboxPath"), Some(&OVal::Str("/legacy/inbox".into())));
        // 3. replay is harmless
        register();
        assert_eq!(store.reader().last_messages(new, 10).unwrap().len(), 3);
        assert_eq!(store.reader().cursor(new).unwrap(), 1);
        // 4. a destination owned by another instance never merges
        caller.identity.insert("workspace_instance".into(), Some("wt2:local:other".into()));
        store.append_message(old, inv.now, Some("late-legacy"), "late legacy mail").unwrap();
        seam::set(caller, Some("mail-one"));
        super::migrate(&inv, new).unwrap();
        assert_eq!(store.reader().last_messages(old, 10).unwrap().len(), 1);
        seam::clear();
    }

    /// A destination descriptor without an instance key merges only while it holds no mail or read position; one with its own mail
    /// is left alone and the legacy mail stays where it is.
    #[test]
    fn keyless_destination_merges_only_while_it_holds_no_mail() {
        crate::defaults::init().unwrap();
        for own_mail in [false, true] {
            let home = crate::testtmp::path(format!("instance-keyless-{own_mail}-{}", std::process::id()));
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
            let (old, new) = ("legacy-keyless", "instance-keyless");
            store.upsert_registry(&RegistryRow { id: old.into(), ..RegistryRow::default() }, inv.now, |_, _| true).unwrap();
            store.append_message(old, inv.now, Some("keyless-legacy"), "legacy").unwrap();
            store.upsert_registry(&RegistryRow { id: new.into(), ..RegistryRow::default() }, inv.now, |_, _| true).unwrap();
            store.set_cursor(new, 0, inv.now).unwrap();
            if own_mail {
                store.append_message(new, inv.now, Some("keyless-own"), "own").unwrap();
            }
            let legacy = serde_json::json!({"id":old,"ownerKey":"repo-key","mailboxHandle":"mail-one"});
            super::super::pull::write_descriptor(&inv, old, &OVal::parse(&legacy.to_string()).unwrap()).unwrap();
            let dest = serde_json::json!({"id":new,"ownerKey":"repo-key"});
            super::super::pull::write_descriptor(&inv, new, &OVal::parse(&dest.to_string()).unwrap()).unwrap();
            let mut caller = RequestHarness::default();
            caller.child_identity_field = Some("mesh_workspace_id".into());
            caller.identity.insert("mesh_workspace_id".into(), Some(new.into()));
            caller.identity.insert("legacy_mesh_workspace_id".into(), Some(old.into()));
            caller.identity.insert("workspace_instance".into(), Some("wt2:local:keyless".into()));
            migrate_with(&inv, new, &caller, Some("mail-one")).unwrap();
            let after = ident::read_descriptor(&home, new).unwrap();
            if own_mail {
                assert!(after.get("migratedFrom").is_none());
                assert_eq!(store.reader().last_messages(old, 10).unwrap().len(), 1);
                assert_eq!(store.reader().last_messages(new, 10).unwrap().len(), 1);
                assert!(store.registry_row(old).unwrap().is_some());
            } else {
                assert_eq!(after.get("migratedFrom"), Some(&OVal::Str(old.into())));
                assert_eq!(store.reader().last_messages(new, 10).unwrap().len(), 1);
                assert!(store.reader().last_messages(old, 10).unwrap().is_empty());
                assert!(store.registry_row(old).unwrap().is_none());
            }
        }
    }

    /// #1268 review P2-1/2/3: a committed merge whose descriptor writes failed replays to completion (`migratedTo` written); a
    /// store-namespace reader row recomputed against a destination with mail never skips a message; NDJSON rows are not moved.
    #[test]
    fn merge_replay_finishes_descriptors_and_reader_rows_never_skip_mail() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("instance-merge-replay-{}", std::process::id()));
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
        let (old, new) = ("legacy-replay", "instance-replay");
        store.upsert_registry(&RegistryRow { id: old.into(), ..RegistryRow::default() }, inv.now, |_, _| true).unwrap();
        store.upsert_registry(&RegistryRow { id: new.into(), ..RegistryRow::default() }, inv.now, |_, _| true).unwrap();
        // interleaved ids: l0 d0 l1 d1 l2 d2
        for (to, h) in [(old, "l0"), (new, "d0"), (old, "l1"), (new, "d1"), (old, "l2"), (new, "d2")] {
            store.append_message(to, inv.now, Some(h), h).unwrap();
        }
        let put = |partition: &str, ns: &str, reader: &str, value: i64| CursorPut {
            partition: partition.into(),
            ns: ns.into(),
            reader: reader.into(),
            value,
            retired_line: None,
            updated_at: inv.now,
        };
        // legacy reader read l0 and l1 (offset 2); destination reader "peer" read d0; NDJSON row at 5 on the legacy inbox
        store
            .reader_cursor_txn(&[put(old, "store", "reader", 2), put(old, "store", "peer", 1), put(old, "nd", "reader", 5), put(new, "store", "peer", 1)])
            .unwrap();
        assert!(store.merge_instance_id(old, new, true).unwrap());
        let rows = store.reader().reader_cursors(new).unwrap();
        let at = |reader: &str| rows.iter().find(|r| r["ns"] == "store" && r["reader"] == reader).map(|r| r["value"].as_i64().unwrap());
        // "reader": unread of legacy starts at l2 (id 5), destination has no row so d0 (id 2) is unread: merged offset = 1 (only l0)
        assert_eq!(at("reader"), Some(1), "the unread d0 stays unread");
        // "peer": legacy first unread l1 (id 3), destination first unread d1 (id 4): offset = ids below 3 = l0, d0 = 2
        assert_eq!(at("peer"), Some(2));
        assert!(rows.iter().all(|r| r["ns"] != "nd"), "NDJSON rows are not moved onto the destination");
        assert_eq!(store.reader().reader_cursors(old).unwrap().len(), 1, "the NDJSON row stays with its legacy inbox");
        // replay with nothing left to move still answers true
        assert!(store.merge_instance_id(old, new, true).unwrap());
        assert_eq!(store.reader().last_messages(new, 10).unwrap().len(), 6);

        // the descriptor writes after a committed merge failed: a replay of the whole call writes `migratedTo`
        let legacy = serde_json::json!({"id":old,"ownerKey":"repo-key","mailboxHandle":"mail-one","workspaceInstance":"wt2:local:replay"});
        super::super::pull::write_descriptor(&inv, old, &OVal::parse(&legacy.to_string()).unwrap()).unwrap();
        let dest = serde_json::json!({"id":new,"ownerKey":"repo-key","workspaceInstance":"wt2:local:replay"});
        super::super::pull::write_descriptor(&inv, new, &OVal::parse(&dest.to_string()).unwrap()).unwrap();
        assert!(ident::read_descriptor(&home, old).unwrap().get("migratedTo").is_none());
        let mut caller = RequestHarness::default();
        caller.child_identity_field = Some("mesh_workspace_id".into());
        caller.identity.insert("mesh_workspace_id".into(), Some(new.into()));
        caller.identity.insert("legacy_mesh_workspace_id".into(), Some(old.into()));
        caller.identity.insert("workspace_instance".into(), Some("wt2:local:replay".into()));
        migrate_with(&inv, new, &caller, Some("mail-one")).unwrap();
        assert_eq!(ident::read_descriptor(&home, old).unwrap().get("migratedTo"), Some(&OVal::Str(new.into())));
        assert_eq!(ident::read_descriptor(&home, new).unwrap().get("migratedFrom"), Some(&OVal::Str(old.into())));
    }
}
