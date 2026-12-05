//! GH #1297: `uncommitted-guard` (subagents only). The hard line is 700 lines and the soft line 500 (uncommitted_guard.toml); a subagent
//! that marks a task completed (PostToolUse on TaskUpdate) while files it edited hold uncommitted lines gets one commit nudge per task,
//! never a block; the main session, a clean tree, another status and the switch off get nothing. Scratch HOME and repository only.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const NUDGE: &str = "is completed but";

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

struct Env {
    dir: PathBuf,
    repo: PathBuf,
}

fn git(repo: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CEILING_DIRECTORIES", repo.parent().unwrap())
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ug1297-{name}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        Env { repo: std::fs::canonicalize(&repo).unwrap(), dir }
    }

    fn run(&self, payload: &Value) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", "uncommitted-guard"])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("GIT_CEILING_DIRECTORIES", &self.dir)
            .env("AH_ENGINE_DIR", self.dir.join("state"))
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", plugin())
            .current_dir(&self.repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    /// A subagent's (or, with `agent` None, the main session's) Edit of `file`.
    fn edit(&self, file: &str, agent: Option<&str>) -> (i32, String, String) {
        let mut p = json!({"session_id": "s1", "cwd": self.repo, "hook_event_name": "PreToolUse", "tool_name": "Edit",
            "tool_input": {"file_path": self.repo.join(file), "old_string": "a", "new_string": "b"}});
        if let Some(a) = agent {
            p["agent_id"] = json!(a);
            p["agent_type"] = json!("general-purpose");
        }
        self.run(&p)
    }

    /// A TaskUpdate (PostToolUse) setting task `id` to `status`.
    fn task(&self, id: &str, status: &str, agent: Option<&str>) -> (i32, String, String) {
        let mut p = json!({"session_id": "s1", "cwd": self.repo, "hook_event_name": "PostToolUse", "tool_name": "TaskUpdate",
            "tool_input": {"taskId": id, "status": status}, "tool_response": {}});
        if let Some(a) = agent {
            p["agent_id"] = json!(a);
            p["agent_type"] = json!("general-purpose");
        }
        self.run(&p)
    }

    fn lines(&self, file: &str, n: usize) {
        std::fs::write(self.repo.join(file), "x\n".repeat(n)).unwrap();
    }
}

#[test]
fn a_completed_task_with_uncommitted_edits_is_nudged_once_and_never_blocked() {
    let e = Env::new("once");
    // the subagent edits a.txt (recorded), then the file holds 40 uncommitted lines
    assert_eq!(e.edit("a.txt", Some("ag1")).0, 0);
    e.lines("a.txt", 40);
    let (code, out, _) = e.task("7", "completed", Some("ag1"));
    assert_eq!(code, 0, "a task update is never blocked");
    assert!(out.contains(NUDGE) && out.contains("task 7") && out.contains("40 lines"), "first completion is nudged, got: {out}");
    assert!(out.contains("additionalContext"), "the nudge reaches the model, got: {out}");
    let (code, out, _) = e.task("7", "completed", Some("ag1"));
    assert!(code == 0 && !out.contains(NUDGE), "once per task, got: {out}");
    // another status, the main session: nothing
    assert!(!e.task("8", "in_progress", Some("ag1")).1.contains(NUDGE));
    assert!(!e.task("8", "completed", None).1.contains(NUDGE), "the main session is never judged");
    // a later edit keeps the nudged ids; a commit leaves nothing to nudge about
    assert_eq!(e.edit("a.txt", Some("ag1")).0, 0);
    assert!(!e.task("7", "completed", Some("ag1")).1.contains(NUDGE), "the nudged id survives the next save");
    git(&e.repo, &["add", "a.txt"]);
    git(&e.repo, &["commit", "-q", "-m", "work"]);
    assert!(!e.task("9", "completed", Some("ag1")).1.contains(NUDGE), "a clean tree is not nudged");
}

#[test]
fn the_switch_turns_the_nudge_off() {
    let e = Env::new("off");
    std::fs::write(e.dir.join("home/.anti-hall/settings.json"), r#"{"guards":{"uncommittedTaskNudge":false}}"#).unwrap();
    assert_eq!(e.edit("a.txt", Some("ag1")).0, 0);
    e.lines("a.txt", 40);
    assert!(!e.task("1", "completed", Some("ag1")).1.contains(NUDGE));
}

#[test]
fn the_hard_line_is_700_and_the_soft_line_500() {
    let e = Env::new("lines");
    assert_eq!(e.edit("a.txt", Some("ag1")).0, 0);
    e.lines("a.txt", 450);
    let (code, out, _) = e.edit("a.txt", Some("ag1"));
    assert!(code == 0 && !out.contains("uncommitted"), "450 lines: under both lines (the old 300 block is gone), got: {out}");
    // a call that names a new file always re-counts (a count under the soft line is otherwise cached for uncommitted.cache_ttl_ms)
    e.lines("a.txt", 550);
    let (code, out, _) = e.edit("b.txt", Some("ag1"));
    assert!(code == 0 && out.contains("warning at 500"), "550 lines: warned, not blocked, got: {out}");
    e.lines("a.txt", 720);
    let (code, _, err) = e.edit("c.txt", Some("ag1"));
    assert_eq!(code, 2, "720 lines: blocked at 700, stderr: {err}");
    assert!(err.contains("limit 700"), "{err}");
}
