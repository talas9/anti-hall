//! GH #1356 (workspace freshness): new scope sent to a workspace that reported DONE is warned once, then refused, so a finished
//! workspace is never reused (it would roll into compaction); a question, an answer and `--allow-reuse` still go through. The built
//! binary runs in a scratch HOME against a scratch repo with a linked worktree as the child; no real home or store is touched.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use crate::common::testtmp;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

fn git(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

struct World {
    home: PathBuf,
    repo: PathBuf,
    child: PathBuf,
}

impl World {
    fn new(tag: &str) -> World {
        let dir = testtmp::path(format!("ah-reuse-{tag}-{}", std::process::id()));
        ah_engine::discard::harmless(fs::remove_dir_all(&dir)); // keep: our own scratch directory
        let (home, repo, child) = (dir.join("home"), dir.join("repo"), dir.join("child"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("f"), "x").unwrap();
        git(&repo, &["add", "f"]);
        git(&repo, &["commit", "-q", "-m", "i"]);
        git(&repo, &["worktree", "add", "-q", "-b", "child", child.to_str().unwrap()]);
        let w = World { home, repo: fs::canonicalize(repo).unwrap(), child: fs::canonicalize(child).unwrap() };
        let reg = w.mesh(&["register", "ws-child", "--worktree", w.child.to_str().unwrap(), "--session", "s1"]);
        assert!(reg.status.success(), "{}{}", String::from_utf8_lossy(&reg.stdout), String::from_utf8_lossy(&reg.stderr));
        w
    }

    fn mesh(&self, argv: &[&str]) -> Output {
        self.mesh_in(&self.repo, argv)
    }

    fn mesh_in(&self, cwd: &Path, argv: &[&str]) -> Output {
        crate::common::engine_command(BIN)
            .arg("mesh")
            .args(argv)
            .current_dir(cwd)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("AH_ENGINE_PLUGIN_ROOT", Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    }

    fn send(&self, extra: &[&str]) -> (bool, String) {
        let mut argv = vec!["send", "--to", "ws-child", "--message", "T-999: new task"];
        argv.extend(extra);
        let o = self.mesh(&argv);
        (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr))
    }

    fn done(&self) {
        let o = self.mesh(&["gate", "ws-child", "--set", "done"]);
        assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }

    /// Holds the child's id lock as a live process (this test) would: a direct send gives up with lockBusy before storing anything.
    fn hold_lock(&self) -> PathBuf {
        let lock = self.home.join(".anti-hall/devswarm/locks/ws-child.lock");
        fs::create_dir_all(lock.parent().unwrap()).unwrap();
        let host = String::from_utf8_lossy(&Command::new("hostname").output().unwrap().stdout).trim().to_string();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        fs::write(&lock, serde_json::json!({"pid": std::process::id(), "host": host, "ts": now, "token": "held-by-test"}).to_string()).unwrap();
        lock
    }

    /// Fails the test when a check the mesh ran hit a script error (it would fail open and the test pass while it is broken).
    fn assert_no_script_error(&self) {
        let errs = crate::common::script_errors(&[&self.home]);
        assert!(errs.is_empty(), "a check hit a script error: {errs:?}");
    }

    /// How often `needle` occurs in the files under the scratch home.
    fn grep_home(&self, needle: &str) -> usize {
        fn walk(d: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() { walk(&p, out) } else { out.push(p) }
            }
        }
        let mut files = vec![];
        walk(&self.home, &mut files);
        files.iter().filter_map(|f| fs::read(f).ok()).map(|b| String::from_utf8_lossy(&b).matches(needle).count()).sum()
    }
}

#[test]
fn a_live_workspace_takes_new_scope_without_a_warning() {
    let w = World::new("live");
    for _ in 0..2 {
        let (ok, out) = w.send(&[]);
        assert!(ok && !out.contains("reuseWarning"), "{out}");
    }
    w.assert_no_script_error();
}

#[test]
fn new_scope_to_a_done_workspace_is_warned_once_then_refused() {
    let w = World::new("done");
    w.done();
    let (ok, out) = w.send(&[]);
    assert!(ok && out.contains("reuseWarning") && out.contains("reported DONE") && out.contains("fresh workspace"), "first send warns: {out}");
    let (ok, out) = w.send(&["--quiet"]);
    assert!(!ok && out.contains("workspace_done") || !ok && out.contains("new scope is refused"), "second send is refused: {out}");
    // not new scope: a question and an answer still go through; --allow-reuse is the explicit override
    let (ok, out) = w.send(&["--question"]);
    assert!(ok, "a question to a DONE workspace: {out}");
    let (ok, out) = w.send(&["--answers"]);
    assert!(ok, "an answer to a DONE workspace: {out}");
    let (ok, out) = w.send(&["--allow-reuse"]);
    assert!(ok, "--allow-reuse: {out}");
    w.assert_no_script_error();
}

#[test]
fn the_warning_survives_quiet() {
    let w = World::new("quiet");
    w.done();
    let (ok, out) = w.send(&["--quiet"]);
    assert!(ok && out.contains("reported DONE"), "{out}");
    w.assert_no_script_error();
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr)
}

#[test]
fn a_cleared_done_gate_drops_the_warning_so_a_later_done_warns_again() {
    let w = World::new("cleared");
    w.done();
    assert!(w.send(&[]).1.contains("reuseWarning"));
    let o = w.mesh(&["gate", "ws-child", "--clear", "done"]);
    assert!(o.status.success(), "{}", text(&o));
    w.done();
    let (ok, out) = w.send(&[]);
    assert!(ok && out.contains("reuseWarning"), "a new DONE warns first, never blocks at once: {out}");
    w.assert_no_script_error();
}

#[test]
fn a_send_that_is_not_stored_never_arms_the_block() {
    let w = World::new("unstored");
    w.done();
    // the workspace's id lock is held by a live process (this test): the send gives up with lockBusy after the guard decided to warn
    let lock = w.hold_lock();
    let (ok, out) = w.send(&[]);
    ah_engine::discard::harmless(fs::remove_file(&lock)); // keep: our own lock file
    assert!(!ok && out.contains("lockBusy"), "the send was not stopped by the held lock: {out}");
    let (ok, out) = w.send(&[]);
    assert!(ok && out.contains("reuseWarning"), "the unstored send armed the block: {out}");
    w.assert_no_script_error();
}

/// A send that is not stored never marks the recipient's pending JEV triage as answered (send.rs: jev_record_answered runs only after
/// the store); a stored one does.
#[test]
fn a_send_that_is_not_stored_never_marks_the_jev_triage_answered() {
    let w = World::new("jev");
    let o = w.mesh(&["send", "--to", "ws-child", "--message", "a question?", "--question"]);
    assert!(o.status.success(), "{}", text(&o));
    let from = serde_json::from_str::<serde_json::Value>(text(&o).lines().next().unwrap()).unwrap()["from"].as_str().expect("the sender id").to_string();
    let pending = w.home.join(".anti-hall/state/jev-triage-pending.json");
    let key = format!("{from}\u{1}ws-child");
    let seed = || {
        fs::create_dir_all(pending.parent().unwrap()).unwrap();
        fs::write(&pending, serde_json::json!({ key.clone(): {"ts": 1} }).to_string()).unwrap();
    };
    let has = || fs::read_to_string(&pending).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).is_some_and(|v| v.get(&key).is_some());
    seed();
    let lock = w.hold_lock();
    let (ok, out) = w.send(&[]);
    ah_engine::discard::harmless(fs::remove_file(&lock)); // keep: our own lock file
    assert!(!ok && out.contains("lockBusy"), "the send was not stopped by the held lock: {out}");
    assert!(has(), "an unstored send marked the triage answered");
    // positive control: the stored send marks it
    let (ok, out) = w.send(&[]);
    assert!(ok, "{out}");
    assert!(!has(), "a stored send left the triage pending");
    w.assert_no_script_error();
}

/// A room send is counted (mesh_room_sends) only once its message is stored. A room send takes no id lock, so the unstored case is a
/// store that refuses the write.
#[test]
fn a_room_send_that_is_not_stored_is_never_counted() {
    let w = World::new("room");
    let o = w.mesh(&["room", "create", "r1"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = w.mesh(&["send", "--room", "r1", "--message", "hello room"]);
    assert!(o.status.success(), "{}", text(&o));
    let counted = w.grep_home("mesh_room_sends");
    assert!(counted > 0, "a stored room send was not counted");
    // the store refuses writes (read-only database files)
    let mut dbs = vec![];
    fn dbs_in(d: &Path, out: &mut Vec<PathBuf>) {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                dbs_in(&p, out)
            } else if p.extension().is_some_and(|x| x == "db" || x == "sqlite") {
                out.push(p)
            }
        }
    }
    dbs_in(&w.home, &mut dbs);
    assert!(!dbs.is_empty(), "no store found under the scratch home");
    use std::os::unix::fs::PermissionsExt;
    let set = |mode: u32| dbs.iter().for_each(|p| fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap());
    set(0o444);
    let o = w.mesh(&["send", "--room", "r1", "--message", "hello again"]);
    set(0o644);
    assert!(!o.status.success(), "the read-only store stored the send: {}", text(&o));
    assert_eq!(w.grep_home("mesh_room_sends"), counted, "an unstored room send was counted");
    w.assert_no_script_error();
}

#[test]
fn relay_meets_the_guard_and_passes_allow_reuse_through() {
    let w = World::new("relay");
    // a message in the Primary's own inbox to relay: the child writes it
    let o = w.mesh(&["register-primary"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = w.mesh_in(&w.child, &["send", "--to-primary", "--message", "T-1000: a task to pass on"]);
    assert!(o.status.success(), "{}", text(&o));
    let seq = serde_json::from_str::<serde_json::Value>(text(&o).lines().next().unwrap()).unwrap()["seq"].to_string();
    w.done();
    assert!(w.send(&[]).1.contains("reuseWarning"));
    let o = w.mesh(&["relay", &seq, "--to", "ws-child"]);
    assert!(!o.status.success(), "a relay of new scope to a warned DONE workspace: {}", text(&o));
    let o = w.mesh(&["relay", &seq, "--to", "ws-child", "--allow-reuse"]);
    assert!(o.status.success(), "--allow-reuse on relay: {}", text(&o));
    w.assert_no_script_error();
}
