//! Code Mode worker records (T-325): one JSON file per engine-spawned Code Mode worker, under
//! `<home>/.anti-hall/<cm.state_dir>/<id>.json`.
//!
//! The record is the source of truth for a worker's identity: its clone path is what keys the worker onto the mesh as a
//! child (`ident::cm_worker_id`), NOT any environment variable, so a standalone clone that is really a Code Mode
//! worker is never mistaken for the Primary of its own checkout (#T325 P1 #2). It also carries the UUID minted at spawn
//! and passed as `--session-id`, so the PID-safe kill path (`dssup::kill`) can match the process later.
use crate::defaults;
use crate::meshw::ident::{self, Env};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The initial Claude process generation bound to the engine-created terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Process {
    /// Operating-system process id.
    pub pid: u32,
    /// Operating-system process start identity, stable only for this generation.
    pub start: u64,
}

/// One Code Mode worker, as stored in its record file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The worker's mesh id (the lowercase SHA-256 of its workspace identity).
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
    /// Startup banner evidence, independent of process identity and lifecycle.
    #[serde(default)]
    pub code_mode: Option<String>,
    /// The sha of the task file delivered at spawn, if any.
    #[serde(default)]
    pub task_sha: Option<String>,
    /// Capabilities backed by verified evidence (labels from `cm.cap_labels`): Code Mode on, a matching mesh mailbox, a heartbeat.
    #[serde(default)]
    pub caps: Vec<String>,
    /// The UUID minted at spawn and passed as `--session-id`, so the kill path can match the process.
    pub session_uuid: String,
    /// Initial process generation, set once after the terminal launches.
    #[serde(default)]
    pub process: Option<Process>,
    /// The mesh id of the session that spawned the worker: where it replies.
    #[serde(default)]
    pub parent: Option<String>,
    /// The sequence number of the last message mailed to the worker.
    #[serde(default)]
    pub seq: u64,
    /// Initial task persisted before terminal creation and retained until delivered.
    #[serde(default)]
    pub pending_task: Option<String>,
    /// Mesh sequence that delivered the initial task.
    #[serde(default)]
    pub task_seq: Option<u64>,
    /// Orca receipt for the initial task. A successful send alone is not a read.
    #[serde(default)]
    pub task_message_id: Option<String>,
    /// Last durable stage of the initial launch.
    #[serde(default)]
    pub launch_stage: Option<String>,
}

/// Whether an id has the canonical shape emitted by the worker launcher.
pub fn valid_id(id: &str) -> bool {
    let Some(pattern) = defaults::shipped("cm.id_re").as_str() else { return false };
    regex::Regex::new(pattern).is_ok_and(|re| re.is_match(id))
}

/// Whether this caller is restricted as a worker. A caller marker only lowers rights, never names a mailbox.
pub fn restricted(env: &Env) -> bool {
    env.get(defaults::shipped("cm.env_worker").as_str().unwrap_or_default()).is_some_and(|v| !v.is_empty()) || origin(env).is_some()
}

/// A live agent ancestor's marker and session; the caller environment cannot supply positive identity evidence.
pub fn origin(env: &Env) -> Option<crate::procid::CmWorkerOrigin> {
    let pid = u32::try_from(ident::walk_start(env)?).ok()?;
    crate::procid::cm_worker_origin_from(pid)
}

/// Hold the worker transition lock across one external operation. Mesh mailbox and record-write locks are distinct.
pub fn lock(home: &Path, id: &str) -> Option<crate::meshw::idlock::IdLock> {
    if !valid_id(id) {
        return None;
    }
    let prefix = defaults::shipped("cm.transition_lock_prefix").as_str()?;
    crate::meshw::idlock::acquire(home, &format!("{prefix}{id}"))
}

/// Hold the global spawn reservation lock. Dropping the guard releases it on every exit.
pub fn spawn_lock(home: &Path) -> Option<crate::meshw::idlock::IdLock> {
    crate::meshw::idlock::acquire(home, defaults::shipped("cm.spawn_lock").as_str()?)
}

/// `<home>/.anti-hall/<cm.state_dir>`; both components come from shipped defaults.
pub fn records_dir(home: &Path) -> PathBuf {
    home.join(defaults::shipped("mesh_write.dir_anti_hall").as_str().unwrap_or_default()).join(defaults::shipped("cm.state_dir").as_str().unwrap_or_default())
}

fn real_dirs(home: &Path, dir: &Path) -> bool {
    let Ok(tail) = dir.strip_prefix(home) else { return false };
    let mut path = home.to_path_buf();
    tail.components().all(|part| {
        path.push(part);
        std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_dir())
    })
}

/// The record file of a validated worker id. Invalid ids never become paths.
pub fn record_path(home: &Path, id: &str) -> Option<PathBuf> {
    valid_id(id).then(|| records_dir(home).join(format!("{id}{}", defaults::shipped("mesh_write.json_suffix").as_str().unwrap_or_default())))
}

/// Every valid worker record under `home`; malformed names, symlinks and mismatched records are skipped.
pub fn read_all(home: &Path) -> Vec<Record> {
    let dir = records_dir(home);
    if !real_dirs(home, &dir) {
        return vec![];
    }
    let suffix = defaults::shipped("mesh_write.json_suffix").as_str().unwrap_or_default();
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name();
            read(home, name.to_str()?.strip_suffix(suffix)?)
        })
        .collect()
}

/// The one record with this id, or `None`. Never follows a record symlink.
pub fn read(home: &Path, id: &str) -> Option<Record> {
    let path = record_path(home, id)?;
    if !real_dirs(home, path.parent()?) {
        return None;
    }
    let mut file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.uid() != std::fs::metadata(home).ok()?.uid() || metadata.nlink() != 1 {
        return None;
    }
    let mut txt = String::new();
    file.read_to_string(&mut txt).ok()?;
    let rec: Record = serde_json::from_str(&txt).ok()?;
    (rec.id == id && rec.adapter == defaults::text("cm.adapter") && rec.host == defaults::text("cm.host")).then_some(rec)
}

/// The record a caller names by any of its identities: its mesh id, its launch session, or the current session of its verified
/// process (after `/clear`). Closed and expired records are included: they keep the guarded mail route.
pub fn resolve(home: &Path, key: &str) -> Option<Record> {
    if let Some(rec) = read(home, key) {
        return Some(rec);
    }
    let all = read_all(home);
    if let Some(rec) = all.iter().find(|r| r.session_uuid == key) {
        return Some(rec.clone());
    }
    all.into_iter().find(|r| current_session(r).as_deref() == Some(key))
}

/// The current session of the record's bound process, when fresh process evidence proves it.
pub fn current_session(rec: &Record) -> Option<String> {
    let p = rec.process.as_ref()?;
    let binding = super::cm_proof::Binding { pid: p.pid, start: p.start, session_uuid: rec.session_uuid.clone() };
    super::cm_proof::current_session(&binding, rec)
}

/// Whether the record's bound process generation is still running (same pid, same start).
pub fn process_alive(rec: &Record) -> bool {
    rec.process.as_ref().is_some_and(|p| crate::procid::start(p.pid) == Some(p.start))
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
    let path = record_path(home, &rec.id).ok_or_else(|| refused("cm.msg_record_missing", rec))?;
    let dir = records_dir(home);
    let parent = dir.parent().ok_or_else(|| refused("cm.msg_record_missing", rec))?;
    crate::limits::ensure_private_dir(parent).map_err(|e| std::io::Error::other(e.to_string()))?;
    crate::limits::ensure_private_dir(&dir).map_err(|e| std::io::Error::other(e.to_string()))?;
    if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.file_type().is_file()) {
        return Err(refused("cm.msg_record_missing", rec));
    }
    let json = serde_json::to_string(rec).map_err(std::io::Error::other)?;
    crate::atomic::write(path, &json).map_err(|e| std::io::Error::other(e.to_string()))
}

fn refused(key: &str, rec: &Record) -> std::io::Error {
    std::io::Error::other(defaults::render(key, &[("path", &rec.cwd), ("id", &rec.id)]))
}

/// Write the FIRST record of a worker. Refused (nothing is written) unless the path is the checkout this spawn just created:
/// a record claims its path as a child, so a record on an existing checkout or on a Primary root would demote that session.
pub fn create(home: &Path, env: &Env, rec: &Record, made: &Created) -> std::io::Result<()> {
    let path = record_path(home, &rec.id).ok_or_else(|| refused("cm.msg_record_missing", rec))?;
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(refused("cm.msg_record_exists", rec));
    }
    let own = |p: &str| if p.starts_with('/') { ident::realpath(p) } else { None };
    let cwd = own(&rec.cwd).filter(|c| Some(c) == own(&made.path).as_ref()).ok_or_else(|| refused("cm.msg_record_not_created", rec))?;
    let ctx = ident::resolve_context(&cwd, true).map_err(|e| std::io::Error::other(e.0))?;
    if ctx.worktree_root.as_deref() != Some(cwd.as_str()) {
        return Err(refused("cm.msg_record_not_root", rec));
    }
    let primary = ident::is_primary_by_checkout(&cwd, ctx.main_worktree.as_deref(), home, env).map_err(|e| std::io::Error::other(e.0))?;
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
    if !valid_id(&rec.id) {
        return Err(refused("cm.msg_record_missing", rec));
    }
    let prefix = defaults::shipped("cm.write_lock_prefix").as_str().unwrap_or_default();
    let _lock = crate::meshw::idlock::acquire(home, &format!("{prefix}{}", rec.id)).ok_or_else(|| refused("cm.msg_busy", rec))?;
    match read(home, &rec.id) {
        Some(old)
            if old.cwd == rec.cwd
                && old.session_uuid == rec.session_uuid
                && old.created == rec.created
                && old.adapter == rec.adapter
                && old.host == rec.host
                && old.parent == rec.parent
                && (old.process.is_none() || old.process == rec.process)
                && (old.handle.is_none() || old.handle == rec.handle)
                && rec.seq >= old.seq
                && !(old.state == defaults::text("cm.state_closed") && rec.state != old.state)
                && !(old.state == defaults::text("cm.state_stopping") && rec.state != old.state && rec.state != defaults::text("cm.state_closed")) =>
        {
            put(home, rec)
        }
        _ => Err(refused("cm.msg_record_missing", rec)),
    }
}

/// Unix milliseconds of the last proof of life of the worker's mesh heartbeat, when it wrote one.
pub fn heartbeat_ms(home: &Path, id: &str) -> Option<u64> {
    if !valid_id(id) {
        return None;
    }
    let p = home
        .join(defaults::shipped("mesh_write.dir_anti_hall").as_str().unwrap_or_default())
        .join(defaults::shipped("mesh_write.dir_devswarm").as_str().unwrap_or_default())
        .join(defaults::shipped("mesh_write.dir_heartbeats").as_str().unwrap_or_default())
        .join(format!("{id}{}", defaults::shipped("mesh_write.json_suffix").as_str().unwrap_or_default()));
    if !real_dirs(home, p.parent()?) {
        return None;
    }
    let m = std::fs::symlink_metadata(p).ok()?;
    if !m.file_type().is_file() {
        return None;
    }
    let t = m.modified().ok()?;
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
                code_mode: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
                process: None,
                parent: None,
                seq: 0,
                pending_task: None,
                task_seq: None,
                task_message_id: None,
                launch_stage: None,
            },
        )
        .unwrap();
    }

    /// (a) With the hint variable UNSET, a Code Mode worker in its own clone still resolves to its `cm-<id>` as a child
    /// (rank 10), never to the Primary of its own checkout.
    #[test]
    fn a_worker_without_the_hint_var_is_a_child_not_the_primary() {
        let f = fx("rank");
        record(&f, "164053e4bc0d9fdda02d567dcd0d47e15f622fc9254ba29b3df6b2a339b74468", "spawned");
        assert!(!f.env.contains_key(defaults::text("cm.env_worker")), "the hint var must be unset for this test");
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(
            (caller.identity.as_str(), caller.kind.as_str()),
            ("164053e4bc0d9fdda02d567dcd0d47e15f622fc9254ba29b3df6b2a339b74468", defaults::text("mesh_write.kind_child"))
        );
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
        record(&f, "891f943e7f8d87073a908aa2cc198a0b0a937f63d7f32f8735c7e16089526752", "spawned");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(caller.identity, "891f943e7f8d87073a908aa2cc198a0b0a937f63d7f32f8735c7e16089526752");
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
        record(&f, "a656a7fccbb14446153bdf2a54ac83d8d849f8ae8cf8eed9d18a179d6f6b2b7c", defaults::text("cm.state_closed"));
        let after = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(after.identity, primary, "a closed record must not steal the Primary's identity");
        // a stale OPEN record whose clone was torn down (cwd no longer exists) must not match this caller, and must not make
        // identity resolution error out for everyone: resolution still returns this checkout's Primary.
        put(
            &f.home,
            &Record {
                id: "149e08c2164a3ab071ae6da2d8250beb7cdb319afd2a3b7cc287436181496fc6".into(),
                host: "claude".into(),
                cwd: f.home.join("gone").to_string_lossy().into_owned(),
                handle: None,
                adapter: "orca".into(),
                created: crate::health::now_ms(),
                state: "spawned".into(),
                task_sha: None,
                code_mode: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
                process: None,
                parent: None,
                seq: 0,
                pending_task: None,
                task_seq: None,
                task_message_id: None,
                launch_stage: None,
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
                code_mode: None,
                caps: vec![],
                session_uuid: "00000000-0000-0000-0000-000000000000".into(),
                process: None,
                parent: None,
                seq: 0,
                pending_task: None,
                task_seq: None,
                task_message_id: None,
                launch_stage: None,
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
        record_at(&f, "6694884bd9da8c209418702f8e012bb804d953ed7a67e93b016e71386c3776cb", &sub.to_string_lossy());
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
        record_at(&f, "f0e83b55307dcacf5e3f5cab1882e0852b5ee1a40adf4318ec9f6dab2ed30bea", &relative);
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(caller.identity, primary);
    }

    /// An environment hint cannot choose between two records and impersonate another worker.
    #[test]
    fn two_records_on_one_clone_cannot_be_selected_by_an_environment_hint() {
        let f = fx("ambig");
        let primary = ident::primary_workspace_id(&f.clone).unwrap();
        record(&f, "4f8aa6db645b091000f7a929b329cb9a4d5edd1680b765c9fd7b21c3ce3fca54", "spawned");
        record(&f, "412c13fea27b4d5362f83a7accbf76d383fa69f785bd51ae0c770ea903d6275d", "spawned");
        let none = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(none.identity, primary, "ambiguous without a hint: refuse to match");
        let key = defaults::text("cm.env_worker").to_string();
        for want in ["4f8aa6db645b091000f7a929b329cb9a4d5edd1680b765c9fd7b21c3ce3fca54", "412c13fea27b4d5362f83a7accbf76d383fa69f785bd51ae0c770ea903d6275d"] {
            let mut env = f.env.clone();
            env.insert(key.clone(), want.to_string());
            assert!(ident::caller_identity_for(&env, &f.clone, &f.home).is_err());
        }
        let mut env = f.env.clone();
        env.insert(key, "340d1f29063c6a0fd9fc8e638d464427b7d997e942495c449874c446243927a4".to_string());
        assert!(ident::caller_identity_for(&env, &f.clone, &f.home).is_err(), "a hint naming no match stays ambiguous");
    }

    /// A record cwd written in a non-canonical (symlinked) form still matches its clone; on macOS `/tmp` is `/private/tmp`.
    #[test]
    fn a_symlinked_record_cwd_still_matches() {
        let f = fx("symlink");
        let link = f.home.join("link");
        std::os::unix::fs::symlink(&f.clone, &link).unwrap();
        record_at(&f, "8441a04cf92b1b466722e5bd312590824348ecdd9440a7cff4c0286bbe4a1e19", &link.to_string_lossy());
        assert_ne!(link.to_string_lossy(), f.clone, "the record path is the non-canonical form");
        let caller = ident::caller_identity_for(&f.env, &f.clone, &f.home).unwrap();
        assert_eq!(caller.identity, "8441a04cf92b1b466722e5bd312590824348ecdd9440a7cff4c0286bbe4a1e19");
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
            code_mode: None,
            caps: vec![],
            session_uuid: "u".into(),
            process: None,
            parent: None,
            seq: 0,
            pending_task: None,
            task_seq: None,
            task_message_id: None,
            launch_stage: None,
        };
        let made = |path: &str, since_ms| Created { path: path.into(), since_ms };
        assert!(
            create(&f.home, &f.env, &rec("ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb", &f.clone), &made(&f.clone, 0)).is_err(),
            "the Primary root"
        );
        assert!(
            create(&f.home, &f.env, &rec("3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d", &wt), &made(&f.clone, since)).is_err(),
            "not the path the host reported"
        );
        let later = since + defaults::num("cm.create_skew_ms") + 60_000;
        assert!(
            create(&f.home, &f.env, &rec("2e7d2c03a9507ae265ecf5b5356885a53393a2029d241394997265a1a25aefc6", &wt), &made(&wt, later)).is_err(),
            "a checkout older than this spawn"
        );
        assert!(read_all(&f.home).is_empty(), "a refusal writes nothing");
        create(&f.home, &f.env, &rec("18ac3e7343f016890c510e93f935261169d9e3f565436429830faf0934f4f8e4", &wt), &made(&wt, since))
            .expect("the checkout this spawn made");
        assert!(
            create(&f.home, &f.env, &rec("3f79bb7b435b05321651daefd374cdc681dc06faa65e374e38337b88ca046dea", &wt), &made(&wt, since)).is_err(),
            "a second live record on one checkout"
        );
    }

    #[test]
    fn malformed_ids_never_become_paths() {
        defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-cm-invalid-{}", std::process::id()));
        for id in ["", ".", "..", "../outside", "/absolute", "not-a-hash", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n"] {
            assert!(record_path(&home, id).is_none(), "{id:?}");
            assert!(read(&home, id).is_none());
            assert!(heartbeat_ms(&home, id).is_none());
        }
    }

    #[test]
    fn filename_mismatch_and_symlinks_are_rejected() {
        let f = fx("unsafe-record");
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let other = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        record(&f, id, "spawned");
        let source = record_path(&f.home, id).unwrap();
        let wrong = record_path(&f.home, other).unwrap();
        std::fs::copy(&source, &wrong).unwrap();
        assert!(read(&f.home, other).is_none(), "record id must match filename");
        assert_eq!(read_all(&f.home).len(), 1);
        let link_id = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        std::os::unix::fs::symlink(&source, record_path(&f.home, link_id).unwrap()).unwrap();
        assert!(read(&f.home, link_id).is_none());
        assert_eq!(read_all(&f.home).len(), 1);
        let linked_home = f.home.join("linked-home");
        std::fs::create_dir_all(&linked_home).unwrap();
        std::os::unix::fs::symlink(records_dir(&f.home).parent().unwrap(), linked_home.join(defaults::text("mesh_write.dir_anti_hall"))).unwrap();
        assert!(read(&linked_home, id).is_none(), "record directory ancestor must not be a symlink");
        assert!(read_all(&linked_home).is_empty());
    }

    #[test]
    fn record_update_cannot_rebind_session_terminal_or_checkout() {
        let f = fx("immutable-record");
        let id = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
        record(&f, id, "spawned");
        let old = read(&f.home, id).unwrap();
        let mut changed = old.clone();
        changed.session_uuid.push('x');
        assert!(update(&f.home, &changed).is_err());
        changed = old.clone();
        changed.cwd.push('x');
        assert!(update(&f.home, &changed).is_err());
        changed = old;
        changed.handle = Some("first".into());
        update(&f.home, &changed).unwrap();
        changed.handle = Some("reused".into());
        assert!(update(&f.home, &changed).is_err());
        changed.handle = Some("first".into());
        changed.process = Some(Process { pid: 42, start: 7 });
        update(&f.home, &changed).unwrap();
        changed.process = Some(Process { pid: 42, start: 8 });
        assert!(update(&f.home, &changed).is_err());
        changed.process = None;
        assert!(update(&f.home, &changed).is_err());
    }

    #[test]
    fn a_stale_open_snapshot_cannot_reopen_a_stopped_worker() {
        let f = fx("stale-transition");
        let id = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        record(&f, id, "spawned");
        let stale = read(&f.home, id).unwrap();
        let mut stopping = stale.clone();
        stopping.state = defaults::text("cm.state_stopping").into();
        update(&f.home, &stopping).unwrap();
        assert!(update(&f.home, &stale).is_err());
        stopping.state = defaults::text("cm.state_closed").into();
        update(&f.home, &stopping).unwrap();
        assert!(update(&f.home, &stale).is_err());
        assert_eq!(read(&f.home, id).unwrap().state, defaults::text("cm.state_closed"));
    }

    #[test]
    fn missing_record_marker_cannot_supply_another_mailbox_identity() {
        let f = fx("missing-record-marker");
        let mut env = f.env.clone();
        env.insert(defaults::text("cm.env_worker").into(), "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into());
        assert!(restricted(&env));
        assert!(ident::caller_identity_for(&env, &f.clone, &f.home).is_err());
        assert!(ident::caller_identity_for(&env, &f.home.join("elsewhere").to_string_lossy(), &f.home).is_err());
    }

    #[test]
    fn worker_locks_release_on_scope_exit() {
        let f = fx("lock-release");
        let id = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        {
            let _guard = lock(&f.home, id).unwrap();
        }
        let guard = lock(&f.home, id).expect("dropped guard releases the worker lock");
        guard.release();
        assert!(lock(&f.home, id).is_some());
        {
            let _guard = spawn_lock(&f.home).unwrap();
        }
        assert!(spawn_lock(&f.home).is_some());
    }

    /// An old record with no recent heartbeat expires and stops claiming its path.
    #[test]
    fn a_record_expires_unless_it_heartbeats() {
        let f = fx("expiry");
        record(&f, "8893b3dc5d912c4277a8557614a4d6abfa781ac83a953460f5f9b63293b005ee", "spawned");
        let r = read(&f.home, "8893b3dc5d912c4277a8557614a4d6abfa781ac83a953460f5f9b63293b005ee").unwrap();
        let ttl = defaults::num("cm.record_ttl_ms");
        assert!(live(&f.home, &r, r.created + ttl));
        assert!(!live(&f.home, &r, r.created + ttl + 1), "no heartbeat: expired");
    }
}
