//! A bounded projection of already-saved backlog tasks out of Claude Code's native list.
//!
//! `tasksProjectNative(home, session, storePath, planJson)` archives exact native records and maintains the backlog index.
//! The caller ranks tasks and persists the backlog first. This primitive checks that persistence, takes the native list and
//! per-task locks, and preserves complete JSON records by moving them into the project's archive. Native ID allocation uses
//! the list's high-water mark, raised before any move. Native allocator behavior is unverified, so restores also check collisions.
use super::host::{lift_deadline, with_settings};
use crate::defaults;
use crate::script::host::bind;
use rquickjs::{Ctx, Object};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

type Result<T> = std::result::Result<T, String>;

#[derive(Deserialize)]
struct Remove {
    id: String,
    subject: String,
    status: String,
    owner: String,
    #[serde(rename = "ownerUnknown")]
    owner_unknown: bool,
    #[serde(rename = "blockedBy")]
    blocked_by: Vec<String>,
    #[serde(rename = "blockedOn")]
    blocked_on: Option<String>,
}

#[derive(Deserialize)]
struct Restore {
    n: u64,
    id: String,
    subject: String,
}

#[derive(Deserialize)]
struct Plan {
    remove: Vec<Remove>,
    #[serde(default)]
    restore: Vec<Restore>,
    backlog: Option<String>,
}

fn native_message(key: &str) -> &'static str {
    defaults::raw("task_window.native_messages").str_field(key)
}

fn part(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\0'])
}

/// Walk only real directories and regular files below an already-trusted root.
fn safe_join(root: &Path, parts: &[&str], create: bool) -> Result<PathBuf> {
    let mut p = root.to_path_buf();
    for (i, name) in parts.iter().enumerate() {
        if !part(name) {
            return Err(native_message("unsafe_path").into());
        }
        p.push(name);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() || (i + 1 < parts.len() && !m.is_dir()) => return Err(native_message("unsafe_path").into()),
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if create && i + 1 < parts.len() {
                    std::fs::create_dir(&p).map_err(|e| e.to_string())?;
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(p)
}

fn read(path: &Path, max: u64) -> Result<String> {
    let mut raw = String::new();
    if !std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.file_type().is_file() {
        return Err(native_message("not_file").into());
    }
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path).map_err(|e| e.to_string())?;
    if !f.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err(native_message("not_file").into());
    }
    f.take(max.saturating_add(1)).read_to_string(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() as u64 > max {
        return Err(native_message("record_bound").into());
    }
    Ok(raw)
}

fn native_scope(home: &Path, session: &str, list: Option<&str>) -> Result<(Option<PathBuf>, String)> {
    let base = safe_join(home, &defaults::list("taskstate.store_base"), false)?;
    let valid = regex::Regex::new(defaults::text("taskstate.list_id_re")).map_err(|e| e.to_string())?;
    if let Some(list) = list.filter(|v| valid.is_match(v)) {
        let dir = safe_join(&base, &[list], false)?;
        if dir.is_dir() {
            return Ok((Some(dir), list.into()));
        }
    }
    let sid8: String = session.chars().take(defaults::num("task_window.native_sid_prefix_chars") as usize).collect();
    for name in defaults::list("taskstate.store_dir_names") {
        let name = defaults::fill(name, &[("sid", &session), ("sid8", &sid8)]);
        let own = safe_join(&base, &[&name], false)?;
        if !own.is_dir() {
            continue;
        }
        let pointer = safe_join(&own, &[defaults::text("taskstate.store_pointer_file")], false)?;
        if pointer.exists() {
            let target = read(&pointer, defaults::num("taskstate.store_pointer_max_bytes"))?;
            let target = target.trim();
            if valid.is_match(target) {
                let dir = safe_join(&base, &[target], false)?;
                if dir.is_dir() {
                    return Ok((Some(dir), target.into()));
                }
            }
        }
        return Ok((Some(own), session.into()));
    }
    Ok((None, session.into()))
}

fn store_session(home: &Path, session: &str, list: Option<&str>) -> Result<String> {
    native_scope(home, session, list).map(|(_, key)| key)
}

#[cfg(test)]
fn native_dir(home: &Path, session: &str, list: Option<&str>) -> Result<Option<PathBuf>> {
    native_scope(home, session, list).map(|(dir, _)| dir)
}

// Claude's proper-lockfile protocol uses an atomic mkdir, not flock. A native list lock is `.lock.lock`; a task lock is
// `<id>.json.lock` with an immutable `.v5-lock-anchor` file. Never reclaim an existing lock: its native owner decides staleness.
struct Lock {
    path: PathBuf,
    identity: (u64, u64),
}

impl Lock {
    fn acquire(anchor: &Path, lock: &Path) -> Result<Self> {
        if !anchor.exists() {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(anchor) {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        if !std::fs::symlink_metadata(anchor).map_err(|e| e.to_string())?.file_type().is_file() {
            return Err(native_message("lock_anchor").into());
        }
        let start = Instant::now();
        loop {
            match std::fs::create_dir(lock) {
                Ok(()) => {
                    let m = std::fs::symlink_metadata(lock).map_err(|e| e.to_string())?;
                    return Ok(Self { path: lock.to_path_buf(), identity: (m.dev(), m.ino()) });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists && start.elapsed() < defaults::millis("task_window.native_lock_wait_ms") => {
                    std::thread::sleep(defaults::millis("task_window.native_lock_retry_ms"));
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    fn refresh(&self) -> Result<()> {
        let m = std::fs::symlink_metadata(&self.path).map_err(|e| e.to_string())?;
        if !m.is_dir() || (m.dev(), m.ino()) != self.identity {
            return Err(native_message("lock_changed").into());
        }
        std::fs::File::open(&self.path).and_then(|f| f.set_times(std::fs::FileTimes::new().set_modified(SystemTime::now()))).map_err(|e| e.to_string())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_dir() && (m.dev(), m.ino()) == self.identity) {
            crate::discard::harmless(std::fs::remove_dir(&self.path)); // keep: release only this call's native lock
        }
    }
}

fn numeric_id(id: &str) -> Result<u64> {
    if !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(native_message("invalid_id").into());
    }
    id.parse::<u64>().map_err(|e| e.to_string())
}

fn archive(dir: &Path, target: &Path, raw: &str) -> Result<()> {
    let hash = ring::digest::digest(&ring::digest::SHA256, raw.as_bytes());
    let digest: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let id = target
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(defaults::text("taskstate.store_file_suffix")))
        .ok_or(native_message("invalid_filename"))?;
    let name = format!("{digest}{}", defaults::text("taskstate.store_file_suffix"));
    let out = safe_join(dir, &[id, &name], true)?;
    if out.exists() && read(&out, defaults::num("taskstate.store_file_max_bytes"))? != raw {
        return Err(native_message("archive_differs").into());
    }
    // Rename preserves every field and byte, including descriptions, dependencies and metadata absent from the window store.
    let state = safe_join(out.parent().ok_or(native_message("archive_directory"))?, &[defaults::text("task_window.native_archive_state_file")], false)?;
    // Invalidate old snapshots first. A failed cross-filesystem move keeps the native source intact and cannot expose a stale snapshot.
    crate::atomic::write(&state, "").map_err(|e| e.to_string())?;
    std::fs::rename(target, &out).map_err(|e| e.to_string())?;
    crate::atomic::write(&state, name).map_err(|e| e.to_string())?;
    std::fs::File::open(out.parent().ok_or(native_message("archive_directory"))?).and_then(|f| f.sync_all()).map_err(|e| e.to_string())
}

fn task_lock(dir: &Path, name: &str) -> Result<Lock> {
    let anchor = safe_join(dir, &[&format!("{name}{}", defaults::text("task_window.native_task_anchor_suffix"))], false)?;
    let path = safe_join(dir, &[&format!("{name}{}", defaults::text("task_window.native_lock_suffix"))], false)?;
    Lock::acquire(&anchor, &path)
}

/// Whether `claim`, the store path that claimed a native list, is the same session's store in a linked worktree of the repository `root`.
/// The session's one store is in the main checkout, so that claim is taken over; every other one is foreign. `parts` is the store's path
/// below its project root.
fn worktree_claim(claim: &str, root: &Path, parts: &[&str]) -> bool {
    let claim = Path::new(claim);
    let Some(worktree) = claim.ancestors().nth(parts.len()) else { return false };
    if parts.iter().fold(worktree.to_path_buf(), |path, part| path.join(part)) != claim {
        return false;
    }
    let layout = defaults::raw("task_window.git_layout");
    let entry = defaults::text("taskkit.git_entry");
    let max = defaults::num("taskstate.store_file_max_bytes");
    let Ok(link) = read(&worktree.join(entry), max) else { return false };
    let Some(dir) = link.strip_prefix(layout.str_field("link_prefix")).map(|d| worktree.join(d.trim())) else { return false };
    let Ok(common) = read(&dir.join(layout.str_field("common_file")), max) else { return false };
    match (std::fs::canonicalize(dir.join(common.trim())), std::fs::canonicalize(root.join(entry))) {
        (Ok(shared), Ok(main)) => shared == main,
        _ => false,
    }
}

/// `owners`: this store, then the claim it takes over, if any.
fn check_index_owner(rec: &Value, owners: &[String]) -> Result<()> {
    if let Some(saved) = rec.get("metadata").and_then(|m| m.get(defaults::text("task_window.native_store_owner_field")))
        && !owners.iter().any(|owner| saved.as_str() == Some(owner.as_str()))
    {
        return Err("foreign_store".into());
    }
    Ok(())
}

fn check_unowned_pending(rec: &Value) -> Result<()> {
    if rec.get("status").and_then(Value::as_str) != Some(defaults::text("task_guard.pending_status"))
        || rec.get("owner").is_some_and(|owner| !owner.is_string() || !owner.as_str().unwrap_or("").trim().is_empty())
    {
        return Err(native_message("task_not_owned").into());
    }
    Ok(())
}

fn check_index_session(rec: &Value, owners: &[String], session: &str) -> Result<()> {
    check_index_owner(rec, owners)?;
    if rec.get("metadata").and_then(|m| m.get(defaults::text("task_window.native_store_owner_field"))).is_none()
        || rec.get("metadata").and_then(|m| m.get("createdBy")).and_then(Value::as_str) != Some(session)
    {
        return Err(native_message("task_not_owned").into());
    }
    check_unowned_pending(rec)
}

fn archive_index(dir: &Path, archive_dir: &Path, id: &str, backlog_re: &regex::Regex, owners: &[String], session: &str) -> Result<()> {
    let name = format!("{id}{}", defaults::text("taskstate.store_file_suffix"));
    let path = safe_join(dir, &[&name], false)?;
    let lock = task_lock(dir, &name)?;
    let raw = read(&path, defaults::num("taskstate.store_file_max_bytes"))?;
    let rec: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    if !rec.get("subject").and_then(Value::as_str).is_some_and(|s| backlog_re.is_match(s)) {
        return Err(native_message("index_changed").into());
    }
    check_index_session(&rec, owners, session)?;
    lock.refresh()?;
    archive(archive_dir, &path, &raw)
}

fn project(home: &str, session: &str, store_path: &str, plan: &str, list: Option<&str>) -> Result<Value> {
    if !Path::new(home).is_absolute() || !part(session) || !session.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
        return Err(native_message("invalid_scope").into());
    }
    let (native, store_key) = native_scope(Path::new(home), session, list)?;
    let plan: Plan = serde_json::from_str(plan).map_err(|e| e.to_string())?;
    if plan.remove.len().saturating_add(plan.restore.len()) > defaults::num("taskstate.store_max_files") as usize {
        return Err(native_message("projection_bound").into());
    }
    let store_path = Path::new(store_path);
    let store_parts = defaults::list("task_window.store_dir");
    let filename = format!("{store_key}{}", defaults::text("taskstate.store_file_suffix"));
    let mut root = store_path;
    for _ in 0..=store_parts.len() {
        root = root.parent().ok_or(native_message("store_scope"))?;
    }
    if !root.is_absolute() || !root.join(defaults::text("taskkit.git_entry")).exists() {
        return Err(native_message("project_root").into());
    }
    let mut parts = store_parts.clone();
    parts.push(&filename);
    let expected = parts.iter().fold(root.to_path_buf(), |path, part| path.join(part));
    if expected != store_path || parts.iter().any(|p| !part(p)) {
        return Err(native_message("store_scope").into());
    }
    // The owner may symlink the project's state root, as the existing scoped writer permits. Deeper links stay refused.
    let state_root = std::fs::canonicalize(root.join(parts[0])).map_err(|e| e.to_string())?;
    safe_join(&state_root, &parts[1..], false)?;
    let store: Value = serde_json::from_str(&read(store_path, defaults::num("task_window.store_max_bytes"))?).map_err(|e| e.to_string())?;
    if store.get("session").and_then(Value::as_str) != Some(store_key.as_str()) {
        return Err(native_message("store_session").into());
    }
    let tasks = store.get("tasks").and_then(Value::as_array).ok_or(native_message("store_tasks"))?;
    if plan.backlog.as_ref().is_some_and(|s| s.len() as u64 > defaults::num("taskstate.store_file_max_bytes")) {
        return Err(native_message("index_bound").into());
    }
    let states = defaults::raw("task_window.states");
    for row in &plan.remove {
        numeric_id(&row.id)?;
        if !tasks.iter().any(|t| {
            t.get("id").and_then(Value::as_str) == Some(row.id.as_str())
                && t.get("state").and_then(Value::as_str) == Some(states.str_field("backlog"))
                && t.get("createdBy").and_then(Value::as_str) == Some(session)
        }) {
            return Err(native_message("backlog_missing").into());
        }
    }
    let Some(dir) = native else {
        return Ok(json!({"ok":true,"no_native":true}));
    };
    let anchor = safe_join(&dir, &[defaults::text("task_window.native_lock_anchor")], false)?;
    let lock_name = format!("{}{}", defaults::text("task_window.native_lock_anchor"), defaults::text("task_window.native_lock_suffix"));
    let list_lock = Lock::acquire(&anchor, &safe_join(&dir, &[&lock_name], false)?)?;
    let owner = std::fs::canonicalize(store_path).map_err(|e| e.to_string())?.to_string_lossy().into_owned();
    let owner_file = safe_join(&dir, &[defaults::text("task_window.native_owner_file")], false)?;
    let mut owners = vec![owner.clone()];
    if owner_file.exists() {
        let claim = read(&owner_file, defaults::num("task_window.store_max_bytes"))?;
        if claim != owner {
            if !worktree_claim(&claim, root, &parts) {
                return Err("foreign_store".into());
            }
            owners.push(claim);
        }
    }
    let suffix = defaults::text("taskstate.store_file_suffix");
    let backlog_re = regex::Regex::new(defaults::text("task_window.backlog_re")).map_err(|e| e.to_string())?;
    let mark = safe_join(&dir, &[defaults::text("task_window.native_highwatermark")], false)?;
    let mut high = if mark.exists() { numeric_id(read(&mark, defaults::num("taskstate.store_file_max_bytes"))?.trim())? } else { 0 };
    let mut index = None;
    let mut index_mutable = true;
    let mut work_high = 0;
    let mut count = 0;
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())? {
        list_lock.refresh()?;
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|n| n.strip_suffix(suffix)) else { continue };
        if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            return Err(native_message("unsafe_entry").into());
        }
        count += 1;
        if count > defaults::num("taskstate.store_max_files") {
            return Err(native_message("list_bound").into());
        }
        high = high.max(numeric_id(name)?);
        let rec: Value = serde_json::from_str(&read(&entry.path(), defaults::num("taskstate.store_file_max_bytes"))?).map_err(|e| e.to_string())?;
        if rec.get("subject").and_then(Value::as_str).is_some_and(|s| backlog_re.is_match(s)) {
            check_index_owner(&rec, &owners)?;
            index_mutable = check_index_session(&rec, &owners, session).is_ok();
            if index.replace(name.to_string()).is_some() {
                return Err(native_message("duplicate_index").into());
            }
        } else {
            if !owner_file.exists()
                && !tasks
                    .iter()
                    .any(|t| t.get("id").and_then(Value::as_str) == Some(name) && t.get("createdBy").and_then(Value::as_str).is_some_and(|v| !v.is_empty()))
            {
                return Err("foreign_store".into());
            }
            if plan.remove.iter().any(|row| row.id == name) {
                check_unowned_pending(&rec)?;
            } else {
                work_high = work_high.max(numeric_id(name)?);
            }
        }
    }
    let mut archive_parts = defaults::list("task_window.native_archive_dir");
    archive_parts.push(&store_key);
    // Add a sentinel component so safe_join creates all archive directories, without creating a sentinel file.
    archive_parts.push(defaults::text("task_window.native_lock_anchor"));
    let archive_file = safe_join(root, &archive_parts, true)?;
    let legacy_archive_file = safe_join(&dir, &archive_parts, false)?;
    let archive_dir = archive_file.parent().ok_or(native_message("archive_scope"))?;
    list_lock.refresh()?;
    // Claim the list before any native mutation, including when no backlog index exists yet.
    crate::atomic::write(&owner_file, &owner).map_err(|e| e.to_string())?;
    // Preserve the observed high-water mark. Native ID allocation remains unverified.
    crate::atomic::write(&mark, high.to_string()).map_err(|e| e.to_string())?;
    let mut removed = Vec::new();
    for row in &plan.remove {
        list_lock.refresh()?;
        let name = format!("{}{suffix}", row.id);
        let path = safe_join(&dir, &[&name], false)?;
        if !path.exists() {
            continue;
        }
        let task_lock = task_lock(&dir, &name)?;
        let raw = read(&path, defaults::num("taskstate.store_file_max_bytes"))?;
        let rec: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        check_unowned_pending(&rec)?;
        let owner = rec.get("owner");
        let native_blockers: Option<Vec<String>> = match rec.get("blockedBy") {
            None => Some(Vec::new()),
            Some(Value::Array(items)) => items.iter().map(|item| item.as_str().map(String::from)).collect(),
            Some(_) => None,
        };
        let blocked_on = rec.get("metadata").and_then(|m| m.get("blockedOn")).and_then(Value::as_str);
        if rec.get("id").and_then(Value::as_str) != Some(row.id.as_str())
            || rec.get("subject").and_then(Value::as_str) != Some(row.subject.as_str())
            || rec.get("status").and_then(Value::as_str) != Some(row.status.as_str())
            || owner.and_then(Value::as_str).unwrap_or("").trim() != row.owner
            || owner.is_some_and(|o| !o.is_string()) != row.owner_unknown
            || native_blockers.as_ref() != Some(&row.blocked_by)
            || blocked_on != row.blocked_on.as_deref()
        {
            return Err(native_message("record_changed").into());
        }
        task_lock.refresh()?;
        archive(archive_dir, &path, &raw)?;
        removed.push(row.id.clone());
    }
    let mut restored = Vec::new();
    let mut unavailable = Vec::new();
    for row in &plan.restore {
        list_lock.refresh()?;
        let saved = tasks
            .iter()
            .find(|t| t.get("n").and_then(Value::as_u64) == Some(row.n) && t.get("state").and_then(Value::as_str) == Some(states.str_field("window")))
            .ok_or(native_message("window_missing"))?;
        if row.id.is_empty()
            || saved.get("createdBy").and_then(Value::as_str) != Some(session)
            || saved.get("id").and_then(Value::as_str).unwrap_or("") != row.id
        {
            return Err(native_message("restore_id").into());
        }
        let priority = saved.get("p").and_then(Value::as_u64).ok_or(native_message("priority_missing"))?;
        let title = saved.get("title").and_then(Value::as_str).ok_or(native_message("title_missing"))?;
        if defaults::fill(defaults::text("task_window.subject_form"), &[("n", &row.n), ("p", &priority), ("title", &title)]) != row.subject {
            return Err(native_message("restore_subject").into());
        }
        numeric_id(&row.id)?;
        let id = row.id.clone();
        let observed_high = high.max(numeric_id(&id)?);
        if observed_high != high {
            high = observed_high;
            crate::atomic::write(&mark, high.to_string()).map_err(|e| e.to_string())?;
        }
        let name = format!("{id}{suffix}");
        let path = safe_join(&dir, &[&name], false)?;
        let lock = task_lock(&dir, &name)?;
        if path.exists() {
            let live: Value = serde_json::from_str(&read(&path, defaults::num("taskstate.store_file_max_bytes"))?).map_err(|e| e.to_string())?;
            if live.get("subject").and_then(Value::as_str) != Some(row.subject.as_str()) {
                return Err(native_message("id_occupied").into());
            }
            let state = safe_join(archive_dir, &[&row.id, defaults::text("task_window.native_archive_state_file")], true)?;
            crate::atomic::write(&state, "").map_err(|e| e.to_string())?;
            restored.push(json!({"n":row.n,"id":id}));
            continue;
        }
        let original_dir = safe_join(archive_dir, &[&row.id], false)?;
        let legacy_dir = safe_join(legacy_archive_file.parent().ok_or(native_message("archive_scope"))?, &[&row.id], false)?;
        let active_dir = if original_dir.is_dir() { &original_dir } else { &legacy_dir };
        let state = safe_join(active_dir, &[defaults::text("task_window.native_archive_state_file")], false)?;
        let active = if state.exists() { Some(read(&state, defaults::num("taskstate.store_file_max_bytes"))?) } else { None };
        if active.as_deref().is_none_or(str::is_empty) {
            unavailable.push(row.id.clone());
            continue;
        }
        let stage_name = format!("{id}{}", defaults::text("task_window.native_restore_stage_suffix"));
        let stage = safe_join(&dir, &[&stage_name], false)?;
        if let Some(transaction) = active.as_deref().and_then(|raw| serde_json::from_str::<Value>(raw).ok()) {
            if transaction.get("stage").and_then(Value::as_str) != Some(stage_name.as_str()) || !stage.exists() {
                unavailable.push(row.id.clone());
                continue;
            }
            let rec: Value = serde_json::from_str(&read(&stage, defaults::num("taskstate.store_file_max_bytes"))?).map_err(|e| e.to_string())?;
            if rec.get("id").and_then(Value::as_str) != Some(id.as_str()) || rec.get("subject").and_then(Value::as_str) != Some(row.subject.as_str()) {
                return Err(native_message("restore_subject").into());
            }
            check_unowned_pending(&rec)?;
            lock.refresh()?;
            std::fs::rename(&stage, &path).map_err(|e| e.to_string())?;
            crate::atomic::write(&state, "").map_err(|e| e.to_string())?;
            work_high = work_high.max(numeric_id(&id)?);
            restored.push(json!({"n":row.n,"id":id}));
            continue;
        }
        let original_dir = if original_dir.is_dir() { original_dir } else { legacy_dir };
        let mut original = None;
        let mut newest = None;
        let mut archive_count = 0;
        let originals = original_dir.is_dir().then(|| std::fs::read_dir(&original_dir)).transpose().map_err(|e| e.to_string())?;
        for entry in originals.into_iter().flatten() {
            list_lock.refresh()?;
            lock.refresh()?;
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            if !name.to_string_lossy().ends_with(suffix) || active.as_ref().is_some_and(|v| name.to_str() != Some(v.as_str())) {
                continue;
            }
            archive_count += 1;
            if archive_count > defaults::num("taskstate.store_max_files") {
                return Err(native_message("archive_bound").into());
            }
            let m = entry.metadata().map_err(|e| e.to_string())?;
            let time = m.modified().map_err(|e| e.to_string())?;
            if newest.is_none_or(|last| time > last) {
                let raw = read(&entry.path(), defaults::num("taskstate.store_file_max_bytes"))?;
                let rec: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
                if rec.get("id").and_then(Value::as_str) == Some(row.id.as_str()) {
                    original = Some(rec);
                    newest = Some(time);
                }
            }
        }
        let Some(rec) = original else {
            unavailable.push(row.id.clone());
            continue;
        };
        check_unowned_pending(&rec)?;
        if rec.get("subject").and_then(Value::as_str) != Some(row.subject.as_str()) {
            unavailable.push(row.id.clone());
            continue;
        }
        lock.refresh()?;
        // The staged file and destination share a filesystem. A pending marker can retry the rename while a missing stage
        // proves publication already occurred, preventing a later deletion from resurrecting an old archive snapshot.
        let state = safe_join(archive_dir, &[&row.id, defaults::text("task_window.native_archive_state_file")], true)?;
        crate::atomic::write(&stage, rec.to_string()).map_err(|e| e.to_string())?;
        crate::atomic::write(&state, json!({"stage":stage_name}).to_string()).map_err(|e| e.to_string())?;
        lock.refresh()?;
        std::fs::rename(&stage, &path).map_err(|e| e.to_string())?;
        crate::atomic::write(&state, "").map_err(|e| e.to_string())?;
        work_high = work_high.max(numeric_id(&id)?);
        restored.push(json!({"n":row.n,"id":id}));
    }
    list_lock.refresh()?;
    if !index_mutable {
        return Ok(json!({"ok":true,"removed":removed,"restored":restored,"unavailable":unavailable,"backlogId":index}));
    }
    if let Some(subject) = plan.backlog {
        // TaskList sorts by native ID. Move an older index behind a newly promoted work row without renumbering task subjects.
        if index.as_deref().map(numeric_id).transpose()?.is_some_and(|id| id < work_high) {
            archive_index(&dir, archive_dir, index.as_deref().ok_or(native_message("index_missing"))?, &backlog_re, &owners, session)?;
            index = None;
        }
        let id = match index {
            Some(id) => id,
            None => {
                high = high.checked_add(1).ok_or(native_message("id_exhausted"))?;
                crate::atomic::write(&mark, high.to_string()).map_err(|e| e.to_string())?;
                high.to_string()
            }
        };
        let name = format!("{id}{suffix}");
        let path = safe_join(&dir, &[&name], false)?;
        let task_lock = task_lock(&dir, &name)?;
        let mut rec = if path.exists() {
            serde_json::from_str(&read(&path, defaults::num("taskstate.store_file_max_bytes"))?).map_err(|e| e.to_string())?
        } else {
            json!({"id":id,"subject":subject,"description":defaults::text("task_window.native_summary_description"),"status":defaults::text("task_guard.pending_status"),"blocks":[],"blockedBy":[],"metadata":{"createdBy":session}})
        };
        if !rec.get("subject").and_then(Value::as_str).is_some_and(|s| backlog_re.is_match(s)) {
            return Err(native_message("index_changed").into());
        }
        if path.exists() {
            check_index_session(&rec, &owners, session)?;
        }
        rec["subject"] = json!(subject);
        if rec.get("metadata").is_none() {
            rec["metadata"] = json!({});
        }
        let metadata = rec.get_mut("metadata").and_then(Value::as_object_mut).ok_or(native_message("index_metadata"))?;
        metadata.insert(defaults::text("task_window.native_store_owner_field").into(), json!(owner));
        metadata.insert("createdBy".into(), json!(session));
        task_lock.refresh()?;
        crate::atomic::write(&path, rec.to_string()).map_err(|e| e.to_string())?;
        Ok(json!({"ok":true,"removed":removed,"restored":restored,"unavailable":unavailable,"backlogId":id}))
    } else {
        if let Some(id) = index {
            archive_index(&dir, archive_dir, &id, &backlog_re, &owners, session)?;
        }
        Ok(json!({"ok":true,"removed":removed,"restored":restored,"unavailable":unavailable,"backlogId":null}))
    }
}

/// Install the native task projection primitive on `h`.
pub fn install<'a>(ctx: &Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    bind(ctx, h, "tasksStoreSession", |home: String, session: String| -> rquickjs::Result<Option<String>> {
        let (own_home, list) = with_settings(|st| (st.home.clone(), st.env.get(defaults::text("taskstate.list_id_env")).cloned()))?;
        if home != own_home {
            return Ok(None);
        }
        Ok(match store_session(Path::new(&home), &session, list.as_deref()) {
            Ok(key) => Some(key),
            Err(error) => {
                crate::discard::note("native_task_scope", &error);
                None
            }
        })
    })?;
    bind(ctx, h, "tasksProjectNative", |home: String, session: String, store: String, plan: String| -> rquickjs::Result<String> {
        let (own_home, list) = with_settings(|st| (st.home.clone(), st.env.get(defaults::text("taskstate.list_id_env")).cloned()))?;
        if home != own_home {
            return Ok(json!({"ok":false,"error":native_message("home_differs")}).to_string());
        }
        lift_deadline();
        Ok(match project(&home, &session, &store, &plan, list.as_deref()) {
            Ok(value) => value,
            Err(error) => json!({"ok":false,"foreign_store":error == "foreign_store","error":error}),
        }
        .to_string())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        home: PathBuf,
        native: PathBuf,
        store: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root = crate::testtmp::path(format!("native-window-{tag}-{}", std::process::id()));
            let home = root.join("home");
            let native = home.join(".claude/tasks/session-s1");
            let store = root.join("proj/.anti-hall/tasks/store/s1.json");
            std::fs::create_dir_all(&native).unwrap();
            std::fs::create_dir_all(store.parent().unwrap()).unwrap();
            std::fs::create_dir_all(root.join("proj/.git")).unwrap();
            std::fs::write(&store, json!({"session":"s1","tasks":[{"id":"6","state":"backlog","createdBy":"s1"}]}).to_string()).unwrap();
            Self { root, home, native, store }
        }

        fn run(&self, mut plan: Value) -> Result<Value> {
            if let Some(rows) = plan.get_mut("remove").and_then(Value::as_array_mut) {
                for row in rows {
                    let fields = row.as_object_mut().unwrap();
                    fields.entry("status").or_insert_with(|| json!("pending"));
                    fields.entry("owner").or_insert_with(|| json!(""));
                    fields.entry("ownerUnknown").or_insert_with(|| json!(false));
                    fields.entry("blockedBy").or_insert_with(|| json!(["2"]));
                }
            }
            project(self.home.to_str().unwrap(), "s1", self.store.to_str().unwrap(), &plan.to_string(), None)
        }

        fn native(&self, id: &str, subject: &str) -> String {
            let raw = json!({"id":id,"subject":subject,"description":"keep all details","status":"pending","metadata":{"custom":"keep"},"blocks":["9"],"blockedBy":["2"]}).to_string();
            std::fs::write(self.native.join(format!("{id}.json")), &raw).unwrap();
            let mut store: Value = serde_json::from_str(&std::fs::read_to_string(&self.store).unwrap()).unwrap();
            if !store["tasks"].as_array().unwrap().iter().any(|t| t["id"] == id) {
                store["tasks"].as_array_mut().unwrap().push(json!({"id":id,"state":"window","createdBy":"s1"}));
                std::fs::write(&self.store, store.to_string()).unwrap();
            }
            raw
        }
    }

    #[test]
    fn native_window_projection_archives_complete_task_and_reserves_its_id() {
        let f = Fixture::new("archive");
        let raw = f.native("6", "#6 P1 later");
        f.native("1", "#1 P0 first");
        let result = f.run(json!({"remove":[{"id":"6","subject":"#6 P1 later"}],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["backlogId"], "7");
        assert!(!f.native.join("6.json").exists());
        assert!(f.native.join("1.json").exists());
        let archived: Vec<_> = std::fs::read_dir(f.root.join("proj/.anti-hall/tasks/native/s1/6"))
            .unwrap()
            .map(|r| r.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        assert_eq!(archived.len(), 1);
        assert_eq!(std::fs::read_to_string(&archived[0]).unwrap(), raw);
        assert_eq!(std::fs::read_to_string(f.native.join(".highwatermark")).unwrap(), "7");
        let summary: Value = serde_json::from_str(&std::fs::read_to_string(f.native.join("7.json")).unwrap()).unwrap();
        assert_eq!(summary["subject"], "T-∞ Backlog: 1 task");
        assert!(!f.native.join(".lock.lock").exists());
        assert!(!f.native.join("6.json.lock").exists());
    }

    #[test]
    fn native_window_projection_requires_saved_backlog_and_exact_live_subject() {
        let f = Fixture::new("readback");
        let raw = f.native("6", "#6 P0 changed");
        assert!(f.run(json!({"remove":[{"id":"6","subject":"#6 P1 old"}],"backlog":null})).is_err());
        assert_eq!(std::fs::read_to_string(f.native.join("6.json")).unwrap(), raw);
        std::fs::write(&f.store, json!({"session":"s1","tasks":[{"id":"6","state":"window"}]}).to_string()).unwrap();
        assert!(f.run(json!({"remove":[{"id":"6","subject":"#6 P0 changed"}],"backlog":null})).is_err());
        assert_eq!(std::fs::read_to_string(f.native.join("6.json")).unwrap(), raw);
    }

    #[test]
    fn native_window_projection_updates_one_index_then_archives_it_when_empty() {
        let f = Fixture::new("index");
        f.native("8", "T-∞ Backlog: 3 tasks");
        let index_path = f.native.join("8.json");
        let mut index: Value = serde_json::from_str(&std::fs::read_to_string(&index_path).unwrap()).unwrap();
        index["metadata"][defaults::text("task_window.native_store_owner_field")] = json!(std::fs::canonicalize(&f.store).unwrap());
        index["metadata"]["createdBy"] = json!("s1");
        std::fs::write(index_path, index.to_string()).unwrap();
        let result = f.run(json!({"remove":[],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        assert_eq!(result["backlogId"], "8");
        assert_eq!(std::fs::read_dir(&f.native).unwrap().filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "json")).count(), 1);
        f.run(json!({"remove":[],"backlog":null})).unwrap();
        assert!(!f.native.join("8.json").exists());
        assert_eq!(std::fs::read_to_string(f.native.join(".highwatermark")).unwrap(), "8");
    }

    #[test]
    fn native_window_projection_resolves_named_and_pointer_lists_and_refuses_symlinks() {
        let f = Fixture::new("scope");
        let named = f.home.join(".claude/tasks/shared");
        std::fs::create_dir_all(&named).unwrap();
        assert_eq!(native_dir(&f.home, "s1", Some("shared")).unwrap(), Some(named.clone()));
        assert_eq!(store_session(&f.home, "s1", Some("shared")).unwrap(), "shared");
        std::fs::write(f.native.join(".session-list"), "shared").unwrap();
        assert_eq!(native_dir(&f.home, "s1", None).unwrap(), Some(named));
        let outside = f.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, f.home.join(".claude/tasks/escape")).unwrap();
        assert!(native_dir(&f.home, "s1", Some("escape")).is_err());
        assert!(f.run(json!({"remove":[{"id":"../6","subject":"x"}],"backlog":null})).is_err());
    }
    #[test]
    fn native_window_projection_restores_archived_p0_and_keeps_index_last() {
        let f = Fixture::new("restore-p0");
        let mut source: Value = serde_json::from_str(&f.native("6", "T-6 [P0] first")).unwrap();
        source["metadata"]["original"] = json!("worker-1");
        let raw = source.to_string();
        std::fs::write(f.native.join("6.json"), &raw).unwrap();
        f.run(json!({"remove":[{"id":"6","subject":"T-6 [P0] first"}],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        std::fs::write(
            &f.store,
            json!({"session":"s1","tasks":[{"n":6,"p":0,"title":"first","id":"6","state":"window","owner":"","createdBy":"s1"}]}).to_string(),
        )
        .unwrap();
        f.native("9", "T-9 [P1] later");
        let result = f.run(json!({"remove":[],"restore":[{"n":6,"id":"6","subject":"T-6 [P0] first"}],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        let restored: Value = serde_json::from_str(&std::fs::read_to_string(f.native.join("6.json")).unwrap()).unwrap();
        let original: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(restored["owner"], original["owner"]);
        assert_eq!(restored["metadata"], original["metadata"]);
        assert_eq!(restored["description"], original["description"]);
        assert_eq!(restored["blocks"], original["blocks"]);
        assert_eq!(restored["blockedBy"], original["blockedBy"]);
        assert_eq!(result["restored"][0]["id"], "6");
        assert_eq!(result["backlogId"], "10");
        assert!(!f.native.join("7.json").exists());
    }

    #[test]
    fn native_window_projection_rejects_changed_status_owner_and_special_files() {
        let f = Fixture::new("changed-fields");
        let raw = f.native("6", "T-6 [P1] later");
        let mut claimed: Value = serde_json::from_str(&raw).unwrap();
        claimed["status"] = json!("in_progress");
        claimed["owner"] = json!("worker-1");
        std::fs::write(f.native.join("6.json"), claimed.to_string()).unwrap();
        assert!(f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] later"}],"backlog":null})).is_err());
        assert!(f.native.join("6.json").exists());
        let fifo = f.root.join("fifo");
        let path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: CString owns a valid NUL-terminated path for this call, and mkfifo retains no pointer.
        let created = unsafe { libc::mkfifo(path.as_ptr(), 0o600) };
        assert_eq!(created, 0);
        assert!(read(&fifo, defaults::num("taskstate.store_file_max_bytes")).is_err());
    }
    #[test]
    fn the_index_is_written_beside_the_real_list_when_both_store_directories_exist() {
        let f = Fixture::new("both-dirs");
        // `session-s1` (the Fixture's) is the stray; `s1` is the directory Claude Code itself uses
        let real = f.home.join(".claude/tasks/s1");
        assert_eq!(native_dir(&f.home, "s1", None).unwrap(), Some(f.native.clone()), "only the `session-<8>` directory exists: it is the target");
        std::fs::create_dir_all(&real).unwrap();
        assert_eq!(native_dir(&f.home, "s1", None).unwrap(), Some(real), "both exist: the index goes beside the real list");
    }

    #[test]
    fn native_window_projection_uses_original_pointer_when_alias_directory_also_exists() {
        let f = Fixture::new("pointer-alias");
        let shared = f.home.join(".claude/tasks/shared");
        let alias = f.home.join(".claude/tasks/session-shared");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&alias).unwrap();
        std::fs::write(f.native.join(".session-list"), "shared").unwrap();
        let raw = f.native("6", "T-6 [P1] later");
        std::fs::rename(f.native.join("6.json"), shared.join("6.json")).unwrap();
        std::fs::write(alias.join("1.json"), &raw).unwrap();
        let store = f.store.parent().unwrap().join("shared.json");
        std::fs::write(&store, json!({"session":"shared","tasks":[{"id":"6","state":"backlog","createdBy":"s1"}]}).to_string()).unwrap();
        let plan = json!({"remove":[{"id":"6","subject":"T-6 [P1] later","status":"pending","owner":"","ownerUnknown":false,"blockedBy":["2"]}],"backlog":"T-∞ Backlog: 1 task"});
        let result = project(f.home.to_str().unwrap(), "s1", store.to_str().unwrap(), &plan.to_string(), None).unwrap();
        assert_eq!(result["ok"], true);
        assert!(!shared.join("6.json").exists());
        assert!(shared.join("7.json").exists());
        assert_eq!(std::fs::read_to_string(alias.join("1.json")).unwrap(), raw);
        assert!(!alias.join(".highwatermark").exists());
    }

    #[test]
    fn native_window_projection_declines_a_backlog_index_owned_by_another_project_store() {
        let f = Fixture::new("foreign-store");
        f.native("6", "T-6 [P1] later");
        f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] later"}],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        let summary_before = std::fs::read_to_string(f.native.join("7.json")).unwrap();
        let summary: Value = serde_json::from_str(&summary_before).unwrap();
        assert_eq!(
            summary["metadata"][defaults::text("task_window.native_store_owner_field")],
            std::fs::canonicalize(&f.store).unwrap().to_string_lossy().as_ref()
        );
        let foreign = f.root.join("foreign/.anti-hall/tasks/store/s1.json");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        std::fs::create_dir_all(f.root.join("foreign/.git")).unwrap();
        std::fs::write(&foreign, json!({"session":"s1","tasks":[]}).to_string()).unwrap();
        let result =
            project(f.home.to_str().unwrap(), "s1", foreign.to_str().unwrap(), &json!({"remove":[],"backlog":"T-∞ Backlog: 0 tasks"}).to_string(), None);
        assert_eq!(result.unwrap_err(), "foreign_store");
        assert_eq!(std::fs::read_to_string(f.native.join("7.json")).unwrap(), summary_before);
        assert_eq!(std::fs::read_to_string(f.native.join(".highwatermark")).unwrap(), "7");
        assert!(!f.native.join(".lock.lock").exists());
    }
    /// The store moved from a linked worktree to the main checkout: its claim and its backlog index are taken over.
    #[test]
    fn native_window_projection_takes_over_the_claim_of_a_linked_worktree() {
        let f = Fixture::new("worktree-claim");
        let (git, worktree) = (f.root.join("proj/.git/worktrees/wt"), f.root.join("wt"));
        let old = worktree.join(".anti-hall/tasks/store/s1.json");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
        std::fs::write(git.join("commondir"), "../..\n").unwrap();
        std::fs::copy(&f.store, &old).unwrap();
        let old = std::fs::canonicalize(&old).unwrap().to_string_lossy().into_owned();
        let owner_file = f.native.join(defaults::text("task_window.native_owner_file"));
        std::fs::write(&owner_file, &old).unwrap();
        f.native("6", "T-6 [P1] later");
        let field = defaults::text("task_window.native_store_owner_field");
        let mut index = json!({"id":"7","subject":"T-∞ Backlog: 2 tasks","status":"pending","blocks":[],"blockedBy":[],"metadata":{"createdBy":"s1"}});
        index["metadata"][field] = json!(old);
        std::fs::write(f.native.join("7.json"), index.to_string()).unwrap();
        let result = f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] later"}],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        assert_eq!(result["removed"], json!(["6"]));
        assert_eq!(result["backlogId"], "7");
        let owner = std::fs::canonicalize(&f.store).unwrap().to_string_lossy().into_owned();
        assert_eq!(std::fs::read_to_string(&owner_file).unwrap(), owner);
        let index: Value = serde_json::from_str(&std::fs::read_to_string(f.native.join("7.json")).unwrap()).unwrap();
        assert_eq!(index["metadata"][field], json!(owner));
        // a worktree of another repository is still foreign
        std::fs::create_dir_all(f.root.join("other/.git")).unwrap();
        std::fs::write(git.join("commondir"), f.root.join("other/.git").to_string_lossy().as_ref()).unwrap();
        std::fs::write(&owner_file, &old).unwrap();
        assert_eq!(f.run(json!({"remove":[],"backlog":null})).unwrap_err(), "foreign_store");
    }
    #[test]
    fn native_window_no_index_declines_unproven_shared_tasks_before_removal() {
        let f = Fixture::new("no-index-owner");
        let raw = f.native("6", "T-6 [P1] foreign");
        std::fs::write(&f.store, json!({"session":"s1","tasks":[{"id":"6","state":"backlog"}]}).to_string()).unwrap();
        assert!(f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] foreign"}],"backlog":"T-∞ Backlog: 1 task"})).is_err());
        assert_eq!(std::fs::read_to_string(f.native.join("6.json")).unwrap(), raw);
        assert!(!f.native.join(defaults::text("task_window.native_owner_file")).exists());
    }

    #[test]
    fn native_window_preserves_owned_and_in_progress_even_when_plan_matches() {
        for (tag, status, owner) in [("owned", "pending", "main"), ("running", "in_progress", "")] {
            let f = Fixture::new(tag);
            let mut rec: Value = serde_json::from_str(&f.native("6", "T-6 [P1] protected")).unwrap();
            rec["status"] = json!(status);
            rec["owner"] = json!(owner);
            let raw = rec.to_string();
            std::fs::write(f.native.join("6.json"), &raw).unwrap();
            assert!(f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] protected","status":status,"owner":owner}],"backlog":null})).is_err());
            assert_eq!(std::fs::read_to_string(f.native.join("6.json")).unwrap(), raw);
        }
    }

    #[test]
    fn native_window_refused_and_deleted_tasks_have_no_restore_record() {
        for (tag, id) in [("refused", ""), ("deleted", "6")] {
            let f = Fixture::new(tag);
            std::fs::write(&f.store, json!({"session":"s1","tasks":[{"n":6,"p":1,"title":"absent","id":id,"state":"window","createdBy":"s1"}]}).to_string())
                .unwrap();
            let result = f.run(json!({"remove":[],"restore":[{"n":6,"id":id,"subject":"T-6 [P1] absent"}],"backlog":null}));
            if id.is_empty() {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap()["unavailable"], json!([id]));
            }
            assert!(!f.native.join("6.json").exists());
        }
    }

    #[test]
    fn native_window_restore_consumption_survives_missed_delete_and_retries_staged_publish() {
        let f = Fixture::new("restore-consumption");
        let raw = f.native("6", "T-6 [P1] later");
        f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] later"}],"backlog":null})).unwrap();
        std::fs::write(&f.store, json!({"session":"s1","tasks":[{"n":6,"p":1,"title":"later","id":"6","state":"window","createdBy":"s1"}]}).to_string())
            .unwrap();
        let stage_name = format!("6{}", defaults::text("task_window.native_restore_stage_suffix"));
        std::fs::write(f.native.join(&stage_name), &raw).unwrap();
        let archive = f.root.join("proj/.anti-hall/tasks/native/s1/6");
        std::fs::write(archive.join(defaults::text("task_window.native_archive_state_file")), json!({"stage":stage_name}).to_string()).unwrap();
        let plan = json!({"remove":[],"restore":[{"n":6,"id":"6","subject":"T-6 [P1] later"}],"backlog":null});
        assert_eq!(f.run(plan.clone()).unwrap()["restored"][0]["id"], "6");
        std::fs::rename(f.native.join("6.json"), f.root.join("user-deleted.json")).unwrap();
        assert_eq!(f.run(plan).unwrap()["unavailable"], json!(["6"]));
        assert!(!f.native.join("6.json").exists());
        assert!(std::fs::read_dir(archive).unwrap().filter_map(|e| e.ok()).any(|e| e.path().extension().is_some_and(|v| v == "json")));
    }
    #[test]
    fn native_window_restores_owner_task_while_preserving_another_sessions_index() {
        let f = Fixture::new("immutable-index");
        f.native("6", "T-6 [P1] later");
        f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] later"}],"backlog":"T-∞ Backlog: 1 task"})).unwrap();
        let index_path = f.native.join("7.json");
        let mut index: Value = serde_json::from_str(&std::fs::read_to_string(&index_path).unwrap()).unwrap();
        index["metadata"]["createdBy"] = json!("other-session");
        let before = index.to_string();
        std::fs::write(&index_path, &before).unwrap();
        std::fs::write(&f.store, json!({"session":"s1","tasks":[{"n":6,"p":1,"title":"later","id":"6","state":"window","createdBy":"s1"}]}).to_string())
            .unwrap();
        let result = f.run(json!({"remove":[],"restore":[{"n":6,"id":"6","subject":"T-6 [P1] later"}],"backlog":null})).unwrap();
        assert_eq!(result["restored"][0]["id"], "6");
        assert_eq!(std::fs::read_to_string(index_path).unwrap(), before);
    }

    #[test]
    fn native_window_skips_unmarked_snapshots_without_blocking_other_restores() {
        let f = Fixture::new("unmarked-snapshot");
        f.native("6", "T-6 [P1] later");
        f.native("8", "T-8 [P0] urgent");
        std::fs::write(
            &f.store,
            json!({"session":"s1","tasks":[{"id":"6","state":"backlog","createdBy":"s1"},{"id":"8","state":"backlog","createdBy":"s1"}]}).to_string(),
        )
        .unwrap();
        f.run(json!({"remove":[{"id":"6","subject":"T-6 [P1] later"},{"id":"8","subject":"T-8 [P0] urgent"}],"backlog":null})).unwrap();
        let marker = f.root.join("proj/.anti-hall/tasks/native/s1/6").join(defaults::text("task_window.native_archive_state_file"));
        std::fs::rename(marker, f.root.join("old-marker")).unwrap();
        std::fs::write(&f.store, json!({"session":"s1","tasks":[{"n":6,"p":1,"title":"later","id":"6","state":"window","createdBy":"s1"},{"n":8,"p":0,"title":"urgent","id":"8","state":"window","createdBy":"s1"}]}).to_string()).unwrap();
        let result = f
            .run(json!({"remove":[],"restore":[{"n":6,"id":"6","subject":"T-6 [P1] later"},{"n":8,"id":"8","subject":"T-8 [P0] urgent"}],"backlog":null}))
            .unwrap();
        assert_eq!(result["unavailable"], json!(["6"]));
        assert_eq!(result["restored"][0]["id"], "8");
        assert!(!f.native.join("6.json").exists());
        assert!(f.native.join("8.json").exists());
    }
}
