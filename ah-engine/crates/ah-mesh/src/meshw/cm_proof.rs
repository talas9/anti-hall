//! Fresh operating-system and terminal-list evidence for engine-recorded Code Mode workers.
use super::{cm, ident};
use crate::defaults;
use crate::dsact::runner::System;
use crate::dssup::kill;
use serde_json::Value;
use std::path::Path;

/// One process generation bound to the recorded terminal and launch session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The Claude process, never its shell wrapper.
    pub pid: u32,
    /// Operating-system process generation.
    pub start: u64,
    /// The current session when a verified per-process session record exists, otherwise the launch session.
    pub session_uuid: String,
}

trait Probe {
    fn pids(&self, uuid: &str) -> Option<Vec<i64>>;
    fn start(&self, pid: u32) -> Option<u64>;
    fn argv(&self, pid: u32) -> Option<Vec<String>>;
    fn terminal(&self, pid: u32) -> Option<String>;
}

struct Real;

impl Probe for Real {
    fn pids(&self, uuid: &str) -> Option<Vec<i64>> {
        kill::try_session_pids(&System::configured(), uuid)
    }

    fn start(&self, pid: u32) -> Option<u64> {
        crate::procid::start(pid)
    }

    fn argv(&self, pid: u32) -> Option<Vec<String>> {
        crate::procid::launch(pid, &[]).map(|p| p.argv)
    }

    fn terminal(&self, pid: u32) -> Option<String> {
        crate::procid::spawn_env(pid, defaults::shipped("cm_proof.terminal_env").as_str()?)
    }
}

fn inspect_with(rec: &cm::Record, rows: &[Value], sys: &dyn Probe) -> Option<Binding> {
    let handle = rec.handle.as_deref().filter(|s| !s.is_empty())?;
    let mut matching = rows.iter().filter(|r| r.get("handle").and_then(Value::as_str) == Some(handle));
    let terminal = matching.next()?;
    if matching.next().is_some() || terminal.get("worktree_id").and_then(Value::as_str).is_none_or(str::is_empty) {
        return None;
    }
    let path = terminal.get("worktree_path").and_then(Value::as_str)?;
    if !Path::new(path).is_absolute() || ident::realpath(path)? != ident::realpath(&rec.cwd)? {
        return None;
    }
    let entry = regex::Regex::new(defaults::shipped("cm_proof.claude_entry_re").as_str()?).ok()?;
    let entry_args = usize::try_from(defaults::shipped("mesh_identity.agent_ancestor_argv_count").as_integer()?).ok()?;
    let flags = defaults::shipped("cm_proof.session_flags").strings();
    let mut found = None;
    for pid in sys.pids(&rec.session_uuid)? {
        let pid = u32::try_from(pid).ok().filter(|p| *p > 0)?;
        let start = sys.start(pid)?;
        let argv = sys.argv(pid)?;
        if !argv.iter().take(entry_args).any(|a| entry.is_match(a)) {
            continue; // A shell wrapper may contain the command but is never the Claude process.
        }
        if !argv.windows(2).any(|a| flags.contains(&a[0].as_str()) && a[1] == rec.session_uuid)
            || sys.terminal(pid).as_deref() != Some(handle)
            || sys.start(pid) != Some(start)
            || rec.process.as_ref().is_some_and(|p| p.pid != pid || p.start != start)
        {
            return None;
        }
        if found.replace(Binding { pid, start, session_uuid: rec.session_uuid.clone() }).is_some() {
            return None;
        }
    }
    found
}

/// Verify a unique recorded terminal at the recorded workspace path and a fresh Claude process carrying its launch UUID
/// and terminal handle. The caller also verifies the workspace instance through a fresh hardened identity lookup.
pub fn inspect(rec: &cm::Record, rows: &[Value]) -> Option<Binding> {
    let mut binding = inspect_with(rec, rows, &Real)?;
    if let Some(session) = current_session(&binding, rec) {
        binding.session_uuid = session;
    }
    Some(binding)
}

/// Whether fresh terminal-list and process evidence bind this record to its launch session.
pub fn bound(rec: &cm::Record, rows: &[Value]) -> bool {
    rec.process.is_some() && inspect(rec, rows).is_some()
}

/// The Claude configuration directory the process `pid` runs with: its own profile variable when set (the scheduler's
/// profile may differ from the one that started the terminal), else the owner's default. A relative value yields none.
pub fn config_dir(pid: u32) -> Option<std::path::PathBuf> {
    match crate::procid::spawn_env(pid, defaults::shipped("auto_rotate.done_config_env").as_str()?) {
        Some(dir) if std::path::Path::new(&dir).is_absolute() => Some(std::path::PathBuf::from(dir)),
        Some(_) => None,
        None => Some(crate::bootstrap::owner_home()?.join(defaults::shipped("mesh_write.claude_dir").as_str()?)),
    }
}

/// The current Claude session, including after `/clear`, for the same verified launch process. An absent, replaced,
/// malformed or mismatched session record yields no evidence and cannot authorize a terminal clear.
pub fn current_session(binding: &Binding, rec: &cm::Record) -> Option<String> {
    if rec.process.as_ref().is_none_or(|p| p.pid != binding.pid || p.start != binding.start)
        || crate::procid::start(binding.pid) != Some(binding.start)
        || crate::procid::spawn_env(binding.pid, defaults::shipped("cm_proof.terminal_env").as_str()?).as_deref() != rec.handle.as_deref()
    {
        return None;
    }
    let path = config_dir(binding.pid)?.join(defaults::shipped("mesh_write.sessions_dir").as_str()?).join(format!(
        "{}{}",
        binding.pid,
        defaults::shipped("mesh_write.json_suffix").as_str()?
    ));
    if !std::fs::symlink_metadata(&path).ok()?.file_type().is_file() {
        return None;
    }
    let row: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if row.get("pid").is_some_and(|p| p.as_u64() != Some(u64::from(binding.pid)))
        || ident::realpath(row.get("cwd")?.as_str()?)? != ident::realpath(&rec.cwd)?
        || crate::procid::start(binding.pid) != Some(binding.start)
    {
        return None;
    }
    let session = row.get(defaults::shipped("mesh_write.field_session_id").as_str()?)?.as_str()?;
    regex::Regex::new(defaults::shipped("cm_proof.uuid_re").as_str()?).ok()?.is_match(session).then(|| session.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fake {
        pids: Option<Vec<i64>>,
        argv: Vec<String>,
        terminal: String,
        reused: bool,
        starts: std::cell::Cell<usize>,
    }

    impl Probe for Fake {
        fn pids(&self, _: &str) -> Option<Vec<i64>> {
            self.pids.clone()
        }
        fn start(&self, _: u32) -> Option<u64> {
            let n = self.starts.get();
            self.starts.set(n + 1);
            Some(if self.reused && n > 0 { 8 } else { 7 })
        }
        fn argv(&self, _: u32) -> Option<Vec<String>> {
            Some(self.argv.clone())
        }
        fn terminal(&self, _: u32) -> Option<String> {
            Some(self.terminal.clone())
        }
    }

    fn fixture() -> (cm::Record, Vec<Value>, Fake) {
        defaults::init().unwrap();
        let cwd = std::env::current_dir().unwrap().canonicalize().unwrap().to_string_lossy().into_owned();
        let record: cm::Record = serde_json::from_value(json!({
            "id": "a".repeat(64), "host": "claude", "cwd": cwd, "handle": "t1", "adapter": "orca",
            "created": 0, "state": "spawned", "session_uuid": "01234567-0123-4123-8123-0123456789ab", "seq": 0
        }))
        .unwrap();
        let rows = vec![json!({"handle": "t1", "worktree_path": record.cwd, "worktree_id": "wt1"})];
        let fake = Fake {
            pids: Some(vec![42]),
            argv: vec!["/opt/bin/claude".into(), "--session-id".into(), record.session_uuid.clone()],
            terminal: "t1".into(),
            reused: false,
            starts: Default::default(),
        };
        (record, rows, fake)
    }

    #[test]
    fn a_binding_requires_terminal_workspace_and_exact_launch_session() {
        let (record, rows, mut fake) = fixture();
        assert!(inspect_with(&record, &rows, &fake).is_some());
        fake.terminal = "reused-terminal".into();
        assert!(inspect_with(&record, &rows, &fake).is_none());
        fake.terminal = "t1".into();
        fake.argv[2].push('0');
        assert!(inspect_with(&record, &rows, &fake).is_none());
        fake.argv[2] = record.session_uuid.clone();
        let mut wrong = rows.clone();
        wrong[0]["worktree_path"] = "/nonexistent-worker-path".into();
        assert!(inspect_with(&record, &wrong, &fake).is_none());
        assert!(inspect_with(&record, &[rows[0].clone(), rows[0].clone()], &fake).is_none());
    }

    #[test]
    fn the_persisted_launch_generation_cannot_be_replaced() {
        let (mut record, rows, fake) = fixture();
        record.process = Some(cm::Process { pid: 42, start: 7 });
        assert!(inspect_with(&record, &rows, &fake).is_some());
        record.process = Some(cm::Process { pid: 43, start: 7 });
        assert!(inspect_with(&record, &rows, &fake).is_none());
        record.process = Some(cm::Process { pid: 42, start: 8 });
        assert!(inspect_with(&record, &rows, &fake).is_none());
    }

    #[test]
    fn unknown_processes_wrappers_and_reused_generations_cannot_bind() {
        let (record, rows, mut fake) = fixture();
        fake.pids = None;
        assert!(inspect_with(&record, &rows, &fake).is_none());
        fake.pids = Some(vec![]);
        assert!(inspect_with(&record, &rows, &fake).is_none());
        fake.pids = Some(vec![42, 43]);
        assert!(inspect_with(&record, &rows, &fake).is_none());
        fake.pids = Some(vec![42]);
        fake.argv = vec!["/bin/sh".into(), "-c".into(), format!("claude --session-id {}", record.session_uuid)];
        assert!(inspect_with(&record, &rows, &fake).is_none());
        fake.argv = vec!["claude".into(), "--session-id".into(), record.session_uuid.clone()];
        fake.starts.set(0);
        fake.reused = true;
        assert!(inspect_with(&record, &rows, &fake).is_none());
    }
}
