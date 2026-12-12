//! Code Mode worker records (T-325): one JSON file per engine-spawned Code Mode worker, under
//! `<home>/.anti-hall/<cm.state_dir>/<id>.json`.
//!
//! The record is the source of truth for a worker's identity: its clone path is what keys the worker onto the mesh as a
//! child (`ident::cm_worker_id`), NOT any environment variable, so a standalone clone that is really a Code Mode
//! worker is never mistaken for the Primary of its own checkout (#T325 P1 #2). It also carries the UUID minted at spawn
//! and passed as `--session-id`, so the PID-safe kill path (`dssup::kill`) can match the process later.
use crate::defaults;
use crate::meshw::ident::{self, Env};
use crate::meshw::idlock;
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
    /// The mesh id of the session that spawned the worker: where it replies.
    #[serde(default)]
    pub parent: Option<String>,
    /// The sequence number of the last message typed into the worker.
    #[serde(default)]
    pub seq: u64,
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

/// Proof that the spawn that is writing a record made the checkout itself: what the host answered, and when the spawn asked.
#[derive(Debug, Clone)]
pub struct Created {
    /// The path the host reported for the checkout it created.
    pub path: String,
    /// Unix milliseconds just before the spawn asked the host to create it.
    pub since_ms: u64,
}

fn put(home: &Path, rec: &Record) -> std::io::Result<()> {
    std::fs::create_dir_all(records_dir(home))?;
    let json = serde_json::to_string(rec).map_err(std::io::Error::other)?;
    crate::atomic::write(record_path(home, &rec.id), &json).map_err(|e| std::io::Error::other(e.to_string()))
}

fn refused(key: &str, rec: &Record) -> std::io::Error {
    std::io::Error::other(defaults::render(key, &[("path", &rec.cwd), ("id", &rec.id)]))
}

/// Write the FIRST record of a worker. Refused (nothing is written) unless the path is the checkout this spawn just created:
/// a record claims its path as a child, so a record on an existing checkout or on a Primary root would demote that session.
pub fn create(home: &Path, env: &Env, rec: &Record, made: &Created) -> std::io::Result<()> {
    if record_path(home, &rec.id).exists() {
        return Err(refused("cm.msg_record_exists", rec));
    }
    let own = |p: &str| if p.starts_with('/') { ident::realpath(p) } else { None };
    let cwd = own(&rec.cwd).filter(|c| Some(c) == own(&made.path).as_ref()).ok_or_else(|| refused("cm.msg_record_not_created", rec))?;
    let ctx = ident::resolve_context(&cwd, true).map_err(|e| std::io::Error::other(e.to_string()))?;
    if ctx.worktree_root.as_deref() != Some(cwd.as_str()) {
        return Err(refused("cm.msg_record_not_root", rec));
    }
    let primary = ident::is_primary_by_checkout(&cwd, ctx.main_worktree.as_deref(), home, env).map_err(|e| std::io::Error::other(e.to_string()))?;
    if primary {
        return Err(refused("cm.msg_record_primary", rec));
    }
    let born = std::fs::symlink_metadata(Path::new(&cwd).join(defaults::text("cm.git_entry")))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    if born.is_none_or(|b| b.saturating_add(defaults::num("cm.create_skew_ms")) < made.since_ms) {
        return Err(refused("cm.msg_record_not_created", rec));
    }
    if claimant(home, &cwd, crate::health::now_ms()).is_some() {
        return Err(refused("cm.msg_record_claimed", rec));
    }
    put(home, rec)
}

/// Replace the record of a worker that already has one; its path never moves.
pub fn update(home: &Path, rec: &Record) -> std::io::Result<()> {
    match read(home, &rec.id) {
        Some(old) if old.cwd == rec.cwd => put(home, rec),
        _ => Err(refused("cm.msg_record_missing", rec)),
    }
}

/// Unix milliseconds of the last proof of life of the worker's mesh heartbeat, when it wrote one.
pub fn heartbeat_ms(home: &Path, id: &str) -> Option<u64> {
    let p = idlock::devswarm_root(home)
        .join(defaults::text("mesh_write.dir_heartbeats"))
        .join(format!("{id}{}", defaults::text("mesh_write.json_suffix")));
    let t = std::fs::metadata(p).and_then(|m| m.modified()).ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// Whether the record still claims its path: not closed, and alive within `cm.record_ttl_ms` (its creation or its last
/// heartbeat). A forgotten record therefore expires instead of claiming the path forever.
pub fn live(home: &Path, rec: &Record, now_ms: u64) -> bool {
    if rec.state == defaults::text("cm.state_closed") {
        return false;
    }
    let seen = rec.created.max(heartbeat_ms(home, &rec.id).unwrap_or(0));
    now_ms.saturating_sub(seen) <= defaults::num("cm.record_ttl_ms")
}

/// Every record that still claims its path ([`live`]).
pub fn read_live(home: &Path) -> Vec<Record> {
    let now = crate::health::now_ms();
    read_all(home).into_iter().filter(|r| live(home, r, now)).collect()
}

/// Whether `r` claims the checkout whose real root is `root`: its cwd is absolute (never resolved against this process's
/// cwd) and is itself that worktree root. A non-git directory inside another checkout (a clone not finished, half deleted)
/// claims nothing.
pub fn claims(r: &Record, root: &str) -> bool {
    if !r.cwd.starts_with('/') {
        return false;
    }
    let Some(own) = ident::realpath(&r.cwd) else { return false };
    matches!(ident::canonical_worktree_real_path(&r.cwd), Ok(Some(rp)) if rp == own && rp == root)
}

/// The id of a live record that claims the checkout at `root`, if any.
pub fn claimant(home: &Path, root: &str, now_ms: u64) -> Option<String> {
    let found: Vec<Record> = read_all(home).into_iter().filter(|r| live(home, r, now_ms)).collect();
    if found.is_empty() {
        return None;
    }
    found.into_iter().find(|r| claims(r, root)).map(|r| r.id)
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
        put(
            &f.home,
            &Record {
                id: id.into(),
                host: "claude".into(),
                cwd: f.clone.clone(),
                handle: None,
                adapter: "orca".into(),
                created: crate::health::now_ms(),
                state: state.into(),
                task_sha: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
                parent: None,
                seq: 0,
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
        put(
            &f.home,
            &Record {
                id: "cm-dddd".into(),
                host: "claude".into(),
                cwd: f.home.join("gone").to_string_lossy().into_owned(),
                handle: None,
                adapter: "orca".into(),
                created: crate::health::now_ms(),
                state: "spawned".into(),
                task_sha: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
                parent: None,
                seq: 0,
            },
        )
        .unwrap();
        let stale = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(stale.identity, primary, "a stale open record with a vanished cwd must not break the Primary's identity");
    }

    fn record_at(f: &Fx, id: &str, cwd: &str) {
        put(
            &f.home,
            &Record {
                id: id.into(),
                host: "claude".into(),
                cwd: cwd.into(),
                handle: None,
                adapter: "orca".into(),
                created: crate::health::now_ms(),
                state: "spawned".into(),
                task_sha: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
                parent: None,
                seq: 0,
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
        // a path that WOULD reach the clone if it were resolved against this process's cwd
        let here = std::env::current_dir().unwrap().canonicalize().unwrap();
        let up = "../".repeat(here.components().count() - 1);
        let relative = format!("{up}{}", f.clone.trim_start_matches('/'));
        assert!(std::path::Path::new(&relative).join(".git").is_dir(), "the relative path must resolve from the process cwd: {relative}");
        record_at(&f, "cm-ffff", &relative);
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

    /// The writer records only a linked checkout its own spawn just made: not the Primary root, not an older checkout, not a
    /// path the host did not report.
    #[test]
    fn the_writer_refuses_a_primary_root_and_a_checkout_it_did_not_create() {
        let f = fx("writer");
        git(std::path::Path::new(&f.clone), &f.home, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let since = crate::health::now_ms();
        let wt = f.home.join("wt");
        git(std::path::Path::new(&f.clone), &f.home, &["worktree", "add", "-q", &wt.to_string_lossy()]);
        let wt = wt.canonicalize().unwrap().to_string_lossy().into_owned();
        let rec = |id: &str, cwd: &str| Record {
            id: id.into(),
            host: "claude".into(),
            cwd: cwd.into(),
            handle: None,
            adapter: "orca".into(),
            created: crate::health::now_ms(),
            state: "spawned".into(),
            task_sha: None,
            caps: vec![],
            session_uuid: "u".into(),
            parent: None,
            seq: 0,
        };
        let made = |path: &str, since_ms| Created { path: path.into(), since_ms };
        assert!(create(&f.home, &f.env, &rec("a", &f.clone), &made(&f.clone, 0)).is_err(), "the Primary root");
        assert!(create(&f.home, &f.env, &rec("b", &wt), &made(&f.clone, since)).is_err(), "not the path the host reported");
        let later = since + defaults::num("cm.create_skew_ms") + 60_000;
        assert!(create(&f.home, &f.env, &rec("c", &wt), &made(&wt, later)).is_err(), "a checkout older than this spawn");
        assert!(read_all(&f.home).is_empty(), "a refusal writes nothing");
        create(&f.home, &f.env, &rec("d", &wt), &made(&wt, since)).expect("the checkout this spawn made");
        assert!(create(&f.home, &f.env, &rec("e", &wt), &made(&wt, since)).is_err(), "a second live record on one checkout");
    }

    /// An old record with no recent heartbeat expires and stops claiming its path.
    #[test]
    fn a_record_expires_unless_it_heartbeats() {
        let f = fx("expiry");
        record(&f, "cm-6666", "spawned");
        let r = read(&f.home, "cm-6666").unwrap();
        let ttl = defaults::num("cm.record_ttl_ms");
        assert!(live(&f.home, &r, r.created + ttl));
        assert!(!live(&f.home, &r, r.created + ttl + 1), "no heartbeat: expired");
    }
}
