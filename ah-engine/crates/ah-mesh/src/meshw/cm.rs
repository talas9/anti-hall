//! Code Mode worker records (T-325): one JSON file per engine-spawned Code Mode worker, under
//! `<home>/.anti-hall/<cm.state_dir>/<id>.json`.
//!
//! The record is the source of truth for a worker's identity: its clone path is what keys the worker onto the mesh as a
//! child (`ident::cm_worker_id`), NOT any environment variable, so a standalone clone that is really a Code Mode
//! worker is never mistaken for the Primary of its own checkout (#T325 P1 #2). It also carries the UUID minted at spawn
//! and passed as `--session-id`, so the PID-safe kill path (`dssup::kill`) can match the process later.
use crate::defaults;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// One Code Mode worker, as stored in its record file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The worker's mesh id (`cm-<hex>`).
    pub id: String,
    /// The adapter host that drives the worker (`claude` or `codex`).
    pub host: String,
    /// The worker's clone/worktree path (absolute); this path is what keys its mesh identity.
    pub cwd: String,
    /// The adapter handle (an Orca terminal handle) once launched; `None` until then.
    #[serde(default)]
    pub handle: Option<String>,
    /// The spawn adapter (`orca`).
    pub adapter: String,
    /// Creation time, unix milliseconds.
    pub created: u64,
    /// Lifecycle state (`spawned`, `closed`, ...).
    pub state: String,
    /// The sha of the task file delivered at spawn, if any.
    #[serde(default)]
    pub task_sha: Option<String>,
    /// Declared capabilities (reserved; empty in PR1).
    #[serde(default)]
    pub caps: Vec<String>,
    /// The UUID minted at spawn and passed as `--session-id`, so the kill path can match the process.
    pub session_uuid: String,
}

/// `<home>/.anti-hall/<cm.state_dir>`.
pub fn records_dir(home: &Path) -> PathBuf {
    home.join(defaults::text("mesh_write.dir_anti_hall")).join(defaults::text("cm.state_dir"))
}

/// The record file of worker `id`.
pub fn record_path(home: &Path, id: &str) -> PathBuf {
    records_dir(home).join(format!("{id}{}", defaults::text("mesh_write.json_suffix")))
}

/// Every worker record under `home`, in unspecified order; a file that does not parse is skipped (fail-open, as the other
/// record readers do).
pub fn read_all(home: &Path) -> Vec<Record> {
    let mut out = Vec::new();
    let suffix = defaults::text("mesh_write.json_suffix");
    let Ok(rd) = std::fs::read_dir(records_dir(home)) else { return out };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.ends_with(suffix) {
            continue;
        }
        if let Ok(txt) = std::fs::read_to_string(e.path())
            && let Ok(r) = serde_json::from_str::<Record>(&txt)
        {
            out.push(r);
        }
    }
    out
}

/// The one record with this id, or `None`.
pub fn read(home: &Path, id: &str) -> Option<Record> {
    let txt = std::fs::read_to_string(record_path(home, id)).ok()?;
    serde_json::from_str::<Record>(&txt).ok()
}

/// Write (or replace) `rec`'s record file atomically, creating the records directory.
pub fn write(home: &Path, rec: &Record) -> std::io::Result<()> {
    std::fs::create_dir_all(records_dir(home))?;
    let json = serde_json::to_string(rec).map_err(std::io::Error::other)?;
    crate::atomic::write(record_path(home, &rec.id), &json).map_err(|e| std::io::Error::other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meshw::ident;

    /// A git repo at `<home>/clone`, a worker record for it, and the caller env of a worker (no builder id set).
    struct Fx {
        home: PathBuf,
        clone: String,
        env: ident::Env,
    }

    fn git(dir: &Path, home: &Path, args: &[&str]) {
        let st = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }

    fn fx(tag: &str) -> Fx {
        defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-cm-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: a stale directory of an earlier run of this test
        let clone = home.join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        git(&clone, &home, &["init", "-q", "-b", "main"]);
        let clone = clone.canonicalize().unwrap().to_string_lossy().into_owned();
        // a worker's env: no DevSwarm builder id (a standalone clone), and the hint variable is deliberately NOT set
        let env: ident::Env = Default::default();
        Fx { home, clone, env }
    }

    fn record(f: &Fx, id: &str, state: &str) {
        write(
            &f.home,
            &Record {
                id: id.into(),
                host: "claude".into(),
                cwd: f.clone.clone(),
                handle: None,
                adapter: "orca".into(),
                created: 1,
                state: state.into(),
                task_sha: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
            },
        )
        .unwrap();
    }

    /// (a) With the hint variable UNSET, a Code Mode worker in its own clone still resolves to its `cm-<id>` as a child
    /// (rank 10), never to the Primary of its own checkout.
    #[test]
    fn a_worker_without_the_hint_var_is_a_child_not_the_primary() {
        let f = fx("rank");
        record(&f, "cm-aaaa", "spawned");
        assert!(!f.env.contains_key(defaults::text("cm.env_worker")), "the hint var must be unset for this test");
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!((caller.identity.as_str(), caller.kind.as_str()), ("cm-aaaa", defaults::text("mesh_write.kind_child")));
        assert!(!crate::meshw::wakepolicy::is_primary(&caller.identity), "a cm worker must not be a Primary id");
        assert_eq!(
            crate::meshw::senders::rank_of(Some(&caller.identity), None),
            defaults::num("mesh_identity.rank_child") as i64,
            "a cm worker ranks as a child"
        );
    }

    /// (b) The same resolution drives inbox reads and heartbeats: the caller identity is `cm-<id>`, so the worker reads its
    /// own `cm-<id>` mailbox, not the empty `primary-<clonehash>` one.
    #[test]
    fn the_inbox_identity_is_the_cm_id() {
        let f = fx("inbox");
        record(&f, "cm-bbbb", "spawned");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(caller.identity, "cm-bbbb");
        assert_ne!(caller.identity, primary, "the worker must not read the Primary's inbox");
        // the alias the worker records maps its own clone label to its cm id
        assert_eq!(caller.mesh_id.as_deref(), Some(primary.as_str()));
    }

    /// (c) A checkout with NO (or only a closed) worker record is unchanged: it resolves to the Primary of its own checkout.
    #[test]
    fn no_record_leaves_the_primary_unchanged() {
        let f = fx("primary");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        let before = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!((before.identity.as_str(), before.kind.as_str()), (primary.as_str(), defaults::text("mesh_write.kind_resolved")));
        // a CLOSED record no longer claims the clone path
        record(&f, "cm-cccc", defaults::text("cm.state_closed"));
        let after = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(after.identity, primary, "a closed record must not steal the Primary's identity");
        // a stale OPEN record whose clone was torn down (cwd no longer exists) must not match this caller, and must not make
        // identity resolution error out for everyone: resolution still returns this checkout's Primary.
        write(
            &f.home,
            &Record {
                id: "cm-dddd".into(),
                host: "claude".into(),
                cwd: f.home.join("gone").to_string_lossy().into_owned(),
                handle: None,
                adapter: "orca".into(),
                created: 1,
                state: "spawned".into(),
                task_sha: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
            },
        )
        .unwrap();
        let stale = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(stale.identity, primary, "a stale open record with a vanished cwd must not break the Primary's identity");
    }

    fn record_at(f: &Fx, id: &str, cwd: &str) {
        write(
            &f.home,
            &Record {
                id: id.into(),
                host: "claude".into(),
                cwd: cwd.into(),
                handle: None,
                adapter: "orca".into(),
                created: 1,
                state: "spawned".into(),
                task_sha: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
            },
        )
        .unwrap();
    }

    /// P1 (#1426 review): a record whose cwd is a non-git directory INSIDE a checkout (a clone not finished, half-deleted) must not
    /// turn that checkout's Primary into the worker.
    #[test]
    fn a_record_cwd_that_is_a_non_git_subdir_never_claims_the_enclosing_checkout() {
        let f = fx("subdir");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        let sub = std::path::Path::new(&f.clone).join(".scratch").join("w1");
        std::fs::create_dir_all(&sub).unwrap();
        record_at(&f, "cm-eeee", &sub.to_string_lossy());
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!((caller.identity.as_str(), caller.kind.as_str()), (primary.as_str(), defaults::text("mesh_write.kind_resolved")));
    }

    /// A relative record cwd is never resolved against the process cwd: it is ignored.
    #[test]
    fn a_relative_record_cwd_is_ignored() {
        let f = fx("relative");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        record_at(&f, "cm-ffff", ".");
        record_at(&f, "cm-ffff2", "clone");
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(caller.identity, primary);
    }

    /// P3: two open records on one clone with no hint is ambiguous (directory order is unspecified): fail open to the normal
    /// identity. The hint picks between them, and a hint naming neither stays ambiguous.
    #[test]
    fn two_records_on_one_clone_need_the_hint() {
        let f = fx("ambig");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        record(&f, "cm-1111", "spawned");
        record(&f, "cm-2222", "spawned");
        let none = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(none.identity, primary, "ambiguous without a hint: refuse to match");
        let key = defaults::text("cm.env_worker").to_string();
        for want in ["cm-1111", "cm-2222"] {
            let mut env = f.env.clone();
            env.insert(key.clone(), want.to_string());
            assert_eq!(ident::caller_identity_for(&env, &f.clone, &f.home).unwrap().identity, want);
        }
        let mut env = f.env.clone();
        env.insert(key, "cm-9999".to_string());
        assert_eq!(ident::caller_identity_for(&env, &f.clone, &f.home).unwrap().identity, primary, "a hint naming no match stays ambiguous");
    }

    /// A record cwd written in a non-canonical (symlinked) form still matches its clone; on macOS `/tmp` is `/private/tmp`.
    #[test]
    fn a_symlinked_record_cwd_still_matches() {
        let f = fx("symlink");
        let link = f.home.join("link");
        std::os::unix::fs::symlink(&f.clone, &link).unwrap();
        record_at(&f, "cm-5555", &link.to_string_lossy());
        assert_ne!(link.to_string_lossy(), f.clone, "the record path is the non-canonical form");
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(caller.identity, "cm-5555");
    }
}
