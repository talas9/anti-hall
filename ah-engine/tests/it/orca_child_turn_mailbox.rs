//! T-1178: a child's prompt never asks Orca which terminals are open. It keeps a recorded terminal that is not the caller's, and the list
//! is read after the turn, on its own thread. Each test runs the shipped `devswarm-child-turn` check in process (so that thread lives on)
//! against a scratch plugin copy whose Orca CLI is a stub, trusted by the owner record the way `harness trust` writes it. The stub counts
//! its terminal lists (`calls`), waits while `hold` exists, answers `list` and marks `done`.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const CHILD: &str = "AH_TEST_1178_MAILBOX_WORLD";

struct World {
    dir: PathBuf,
}

impl World {
    /// In the test process: builds the scratch world, reruns this test inside it and returns `None`. In that child: the world.
    fn enter(tag: &str) -> Option<World> {
        if let Some(dir) = std::env::var_os(CHILD) {
            ah_engine::init();
            ah_engine::defaults::init().unwrap();
            return Some(World { dir: PathBuf::from(dir) });
        }
        use std::os::unix::fs::PermissionsExt;
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let dir = crate::common::testtmp::path(format!("orca-turn-mailbox-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        let repo = dir.join("repo");
        assert!(Command::new("git").current_dir(&repo).args(["init", "-q", "-b", "main"]).status().unwrap().success());
        let root = dir.join("plugin");
        let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        assert!(Command::new("cp").arg("-R").arg(&shipped).arg(&root).status().unwrap().success());
        let current =
            json!({"ok": true, "result": {"worktree": {"id": format!("repo::{}", repo.display()), "isMainWorktree": false, "parentWorktreeId": "parent"}}});
        let stub = dir.join("orca");
        std::fs::write(
            &stub,
            format!(
                "#!/bin/sh\nd=$(dirname \"$0\")\ncase \"$1 $2\" in\n\"worktree current\") printf '%s\\n' '{current}';;\n\"terminal list\") echo x >> \"$d/calls\"\n  while [ -f \"$d/hold\" ]; do /bin/sleep 0.05; done\n  cat \"$d/list\"; echo x >> \"$d/done\";;\n*) exit 2;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (edited, _) = ah_engine::harness::load::dirs(&root);
        let file = edited.join("orca.toml");
        let adapter = std::fs::read_to_string(&file).unwrap();
        let known = adapter.lines().find(|line| line.starts_with("known_locations =")).unwrap();
        std::fs::write(&file, adapter.replace(known, &format!("known_locations = [{}]", json!(stub)))).unwrap();
        let registry = ah_engine::harness::load::load_from(&root, None);
        let orca = registry.get("orca").unwrap();
        assert!(orca.rejected.is_none(), "{:?}", orca.rejected);
        let state = dir.join("state");
        let trust = state.join(ah_engine::defaults::text("harness.trust_file"));
        std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
        std::fs::write(trust, json!({"orca": orca.sha256}).to_string()).unwrap();
        let name = std::thread::current().name().expect("a named test thread").to_string();
        let out = Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, &dir)
            .env("AH_ENGINE_PLUGIN_ROOT", &root)
            .env("AH_ENGINE_DIR", &state)
            .env("HOME", dir.join("home"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "in the world:\n{said}\n{}", String::from_utf8_lossy(&out.stderr));
        None
    }

    fn repo(&self) -> String {
        self.dir.join("repo").display().to_string()
    }

    fn id(&self) -> String {
        ah_engine::harness::load::sha256_hex(format!("repo::{}", self.repo()).as_bytes())
    }

    fn state_file(&self, kind: &str) -> PathBuf {
        self.dir.join("home/.anti-hall/devswarm").join(kind).join(format!("{}.json", self.id()))
    }

    fn seed(&self, session: &str, handle: &str) {
        let file = self.state_file("workspaces");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, json!({"id": self.id(), "worktreePath": self.repo(), "sessionId": session, "mailboxHandle": handle}).to_string()).unwrap();
    }

    fn field(&self, key: &str) -> String {
        let text = std::fs::read_to_string(self.state_file("workspaces")).unwrap_or_default();
        serde_json::from_str::<Value>(&text).ok().and_then(|v| v[key].as_str().map(str::to_owned)).unwrap_or_default()
    }

    fn handle(&self) -> String {
        self.field("mailboxHandle")
    }

    fn lists(&self, handles: &[&str]) {
        let rows: Vec<Value> = handles.iter().map(|h| json!({"handle": h})).collect();
        std::fs::write(self.dir.join("list"), json!({"ok": true, "result": {"terminals": rows, "truncated": false}}).to_string()).unwrap();
    }

    fn lines(&self, name: &str) -> usize {
        std::fs::read_to_string(self.dir.join(name)).map_or(0, |t| t.lines().count())
    }

    /// One prompt of `session` in the terminal `terminal`; how long it took.
    fn turn(&self, session: &str, terminal: &str) -> Duration {
        let home = self.dir.join("home").display().to_string();
        // the shipped check runs only with DevSwarm's child variables; the pin makes Orca serve the request (without it two harnesses
        // claim it and none is used), so the child's id is the workspace's own
        let pairs = [
            ("HOME", home.as_str()),
            ("ORCA_TERMINAL_HANDLE", terminal),
            ("DEVSWARM_REPO_ID", "r1"),
            ("DEVSWARM_SOURCE_BRANCH", "feat/x"),
            (ah_engine::defaults::text("harness.active_env"), "orca"),
        ];
        let env = ah_engine::reqenv::RequestEnv::from_pairs(pairs);
        let repo = self.repo();
        // the daemon holds the session's workspace row from an earlier hook: a cold one would leave the turn without an id
        let seen: ah_engine::harness::detect::EnvMap = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        ah_engine::harness::lookup_cache::with_hook(Some(&repo), || {
            ah_engine::harness::detect::for_request_current_in(&seen, Some(&repo));
        });
        let p = json!({"hook_event_name": "UserPromptSubmit", "session_id": session, "cwd": self.repo(), "transcript_path": self.dir.join("t.jsonl")});
        std::fs::remove_file(self.state_file("heartbeats")).ok();
        let started = Instant::now();
        let out = ah_engine::harness::lookup_cache::with_hook(Some(&repo), || {
            ah_engine::script::run_forced("devswarm-child-turn", &p, &json!({}), "UserPromptSubmit", &env)
        });
        let took = started.elapsed();
        assert!(self.state_file("heartbeats").exists(), "the heartbeat of this turn: {out:?}");
        assert_eq!(self.field("sessionId"), session, "the turn registered: {out:?}");
        took
    }
}

/// Waits for `done`, failing after `harness`' own 5 s limit on the call plus a margin.
fn until(what: &str, done: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(8);
    while !done() {
        assert!(Instant::now() < limit, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Time for a judge thread whose list has answered to do its write, when the test expects none.
fn settle_down() {
    std::thread::sleep(Duration::from_millis(500));
}

#[test]
fn a_closed_terminal_moves_after_the_turn_whatever_the_session() {
    let Some(w) = World::enter("closed") else { return };
    w.lists(&["term_new"]);
    w.seed("s1", "term_old");
    w.turn("s1", "term_new");
    until("the mailbox moved", || w.handle() == "term_new");
    assert_eq!(w.lines("calls"), 1);
}

#[test]
fn an_open_terminal_stays_while_two_sessions_alternate_and_is_listed_once() {
    let Some(w) = World::enter("open") else { return };
    w.lists(&["term_a", "term_b"]);
    w.seed("s-a", "term_a");
    for _ in 0..3 {
        w.turn("s-b", "term_b");
        until("the list answered", || w.lines("done") == 1);
        assert_eq!(w.handle(), "term_a");
        w.turn("s-a", "term_a");
        assert_eq!(w.handle(), "term_a");
    }
    settle_down();
    assert_eq!((w.lines("calls"), w.handle().as_str()), (1, "term_a"));
}

#[test]
fn a_hanging_list_delays_neither_the_turn_nor_the_heartbeat() {
    let Some(w) = World::enter("hang") else { return };
    w.lists(&["term_new"]);
    std::fs::write(w.dir.join("hold"), "").unwrap();
    w.seed("s1", "term_old");
    let took = w.turn("s2", "term_new");
    until("the list started", || w.lines("calls") == 1);
    assert!(took < Duration::from_secs(4) && w.lines("done") == 0, "the turn returned while the list was still out: {took:?}");
    assert_eq!(w.handle(), "term_old", "unknown keeps the handle");
    std::fs::remove_file(w.dir.join("hold")).unwrap();
    until("the answer moved the mailbox", || w.handle() == "term_new");
}

#[test]
fn a_descriptor_changed_during_the_list_is_not_overwritten() {
    let Some(w) = World::enter("changed") else { return };
    w.lists(&["term_new"]);
    for (round, (session, handle)) in [("s2", "term_other"), ("s9", "term_old2")].into_iter().enumerate() {
        std::fs::write(w.dir.join("hold"), "").unwrap();
        // a new question each round (the interval holds one back per recorded and caller handle)
        let recorded = format!("term_old{round}");
        w.seed("s1", &recorded);
        w.turn("s2", "term_new");
        until("the list started", || w.lines("calls") == round + 1);
        // round 1 changes the handle, round 2 the session only
        let handle = if round == 0 { handle } else { recorded.as_str() };
        w.seed(session, handle);
        std::fs::remove_file(w.dir.join("hold")).unwrap();
        until("the list answered", || w.lines("done") == round + 1);
        settle_down();
        assert_eq!((w.handle().as_str(), w.field("sessionId").as_str()), (handle, session), "round {round}");
    }
}
