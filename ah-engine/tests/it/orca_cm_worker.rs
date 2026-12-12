//! T-325: `agents spawn --code-mode`, `agents send` and `agents stop` against a stub Orca CLI.
//!
//! The stub creates a real linked git worktree for `worktree create`, answers `worktree current` by directory, records every call,
//! and plays the worker: when the role text is typed it writes the worker's heartbeat. HOME and the state directory are scratch
//! directories; no real Orca, home or session is touched.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

const KEY: &str = "wt2:local:worker-instance";

struct World {
    dir: PathBuf,
    main: PathBuf,
    root: PathBuf,
    state: PathBuf,
    home: PathBuf,
}

fn git(cwd: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(cwd)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn worker_id() -> String {
    ah_engine::harness::load::sha256_hex(KEY.as_bytes())
}

impl World {
    fn new(tag: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let dir = crate::common::testtmp::path(format!("orca-cm-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let main = dir.join("main");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        let root = dir.join("plugin");
        assert!(Command::new("cp").arg("-R").arg(&shipped).arg(&root).status().unwrap().success());
        let home = dir.join("home");
        std::fs::create_dir_all(home.join(".anti-hall/devswarm")).unwrap();
        let stub = dir.join("orca");
        let script = r##"#!/bin/sh
D="@DIR@"
printf '%s\n' "$*" >> "$D/calls.log"
ok() { printf '{"ok":true,"result":%s}\n' "$1"; }
case "$1 $2" in
"status --json") ok '{"app":{"running":'"$(cat "$D/running" 2>/dev/null || echo true)"',"pid":1},"runtime":{"reachable":true}}';;
"worktree create")
  git -C "$D/main" worktree add -q "$D/wt" -b w >/dev/null 2>&1
  ok '{"worktree":{"id":"repo::'"$D/wt"'","path":"'"$D/wt"'","branch":"refs/heads/w","isMainWorktree":false}}';;
"worktree current")
  if [ "$(pwd -P)" = "$D/wt" ]; then ok '{"worktree":{"id":"repo::w","identity":{"key":"@KEY@"},"projectId":"p","repoId":"r","isMainWorktree":false,"parentWorktreeId":"repo::m"}}'
  else ok '{"worktree":{"id":"repo::m","identity":{"key":"main-key"},"projectId":"p","repoId":"r","isMainWorktree":true}}'; fi;;
"terminal create") ok '{"terminal":{"handle":"term_w"}}';;
"terminal wait")
  if [ -f "$D/trust" ]; then ok '{"wait":{"satisfied":false,"blockedReason":"agent-trust-workspace"}}'
  else ok '{"wait":{"satisfied":true}}'; fi;;
"terminal read") ok '{"terminal":{"tail":["Code Mode (experimental) is on"]}}';;
"terminal send")
  mkdir -p "$D/home/.anti-hall/devswarm/heartbeats"
  printf '{}' > "$D/home/.anti-hall/devswarm/heartbeats/@ID@.json"
  ok '{"send":{"accepted":true}}';;
"terminal close") ok '{}';;
*) exit 2;;
esac
"##
        .replace("@DIR@", &dir.to_string_lossy())
        .replace("@KEY@", KEY)
        .replace("@ID@", &worker_id());
        std::fs::write(&stub, script).unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (edited, _) = ah_engine::harness::load::dirs(&root);
        let file = edited.join("orca.toml");
        let adapter = std::fs::read_to_string(&file).unwrap();
        let known = adapter.lines().find(|line| line.starts_with("known_locations =")).unwrap();
        std::fs::write(&file, adapter.replace(known, &format!("known_locations = [{}]", json!(stub)))).unwrap();
        let orca = ah_engine::harness::load::load_from(&root, None);
        let orca = orca.get("orca").unwrap();
        assert!(orca.rejected.is_none(), "{:?}", orca.rejected);
        let state = dir.join("state");
        let trust = state.join(ah_engine::defaults::text("harness.trust_file"));
        std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
        std::fs::write(trust, json!({"orca": orca.sha256}).to_string()).unwrap();
        Self { main, root, state, home, dir }
    }

    /// Run `ah-engine <argv>` as the Primary of an Orca chat, from `cwd`.
    fn run_in(&self, cwd: &Path, argv: &[&str], extra: &[(&str, &str)]) -> (i32, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(argv)
            .env_clear()
            .env("PATH", format!("{}:{}", self.dir.display(), std::env::var("PATH").unwrap_or_default()))
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", &self.state)
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
            .env("ORCA_AGENT_SESSION_ID", "primary-chat")
            .current_dir(cwd);
        c.envs(extra.iter().copied());
        let o = c.output().unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn run(&self, argv: &[&str]) -> (i32, String) {
        self.run_in(&self.main, argv, &[])
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.join("calls.log")).unwrap_or_default()
    }

    fn record(&self) -> Option<Value> {
        let p = self.home.join(".anti-hall/cm").join(format!("{}.json", worker_id()));
        serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
    }

    fn settings(&self, v: &Value) {
        std::fs::write(self.home.join(".anti-hall/settings.json"), v.to_string()).unwrap();
    }
}

fn result(out: &str) -> Value {
    let line = out.lines().find(|l| l.starts_with('{')).unwrap_or_else(|| panic!("no JSON in: {out}"));
    serde_json::from_str(line).unwrap()
}

const SPAWN: [&str; 4] = ["agents", "spawn", "--code-mode", "--json"];

/// One command starts a worker: a checkout, a record under the workspace's mesh id, a Code Mode terminal in `auto` permission mode,
/// its instructions, and its acknowledgement. The worker then reads as a child with that id, never as a Primary.
#[test]
fn spawn_starts_records_and_acknowledges_a_child_worker() {
    let w = World::new("spawn");
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 0, "{out}\n{}", w.calls());
    let r = result(&out);
    assert_eq!((r["result"]["id"].as_str(), r["result"]["acknowledged"].as_bool()), (Some(worker_id().as_str()), Some(true)), "{out}");
    let rec = w.record().expect("a record");
    assert_eq!((rec["state"].as_str(), rec["handle"].as_str()), (Some("spawned"), Some("term_w")));
    let calls = w.calls();
    let session = rec["session_uuid"].as_str().unwrap();
    for part in
        ["worktree create --name cm-", "--setup skip", "CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1", &format!("--session-id {session}"), "--permission-mode auto"]
    {
        assert!(calls.contains(part), "{part} missing in:\n{calls}");
    }
    assert!(!calls.contains("--activate") && !calls.contains("terminal close"), "{calls}");
    // the worker itself, asked who it is from its own checkout: the record's id, a child
    let (code, out) = w.run_in(&w.dir.join("wt"), &["mesh", "heartbeat", &worker_id(), "--summary", "ready"], &[]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("\"id\":\"{}\",\"kind\":\"child\"", worker_id())), "{out}");
}

/// The permission mode is the owner's setting; the command has no flag for it and no shell text gets into the worker's command line.
#[test]
fn only_the_setting_chooses_the_permission_mode_and_flags_are_refused() {
    let w = World::new("mode");
    for bad in [
        &["--permission-mode", "bypassPermissions"][..],
        &["--model", "sonnet --dangerously-skip-permissions"],
        &["--model", "--dangerously-skip-permissions"],
        &["--name", "a;touch x"],
    ] {
        let argv: Vec<&str> = SPAWN.iter().chain(bad).copied().collect();
        let (code, out) = w.run(&argv);
        assert_eq!(code, 1, "{bad:?}: {out}");
    }
    assert!(!w.calls().contains("worktree create"), "a refusal creates nothing:\n{}", w.calls());
    w.settings(&json!({"cm": {"permissionMode": "acceptEdits"}}));
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 0, "{out}");
    assert!(w.calls().contains("--permission-mode acceptEdits"), "{}", w.calls());
}

/// Orca not running, and the spawn gates (here the rate cap set to nothing), refuse before anything is created.
#[test]
fn spawn_is_refused_when_orca_is_down_or_the_gates_say_no() {
    let w = World::new("refuse");
    std::fs::write(w.dir.join("running"), "false").unwrap();
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("Orca is not running"), "{out}");
    std::fs::remove_file(w.dir.join("running")).unwrap();
    // outside Orca: no marker of it in the environment
    let (code, out) = w.run_in(&w.main, &SPAWN, &[("ORCA_AGENT_SESSION_ID", "")]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("need Orca"), "{out}");
    assert!(!w.calls().contains("worktree create") && w.record().is_none(), "{}", w.calls());
}

/// A terminal stopped at the folder-trust prompt is reported as waiting for trust, and nothing is typed into it.
#[test]
fn a_trust_prompt_reads_as_waiting_and_nothing_is_typed() {
    let w = World::new("trust");
    std::fs::write(w.dir.join("trust"), "").unwrap();
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 0, "{out}");
    let r = result(&out);
    assert_eq!((r["result"]["state"].as_str(), r["result"]["acknowledged"].as_bool()), (Some("waiting-trust"), Some(false)), "{out}");
    assert!(!w.calls().contains("terminal send"), "{}", w.calls());
}

/// `agents send` records the message and types it with its sender and number; a long one becomes a head and a file path. An agent's
/// `agents stop` asks the worker to finish and leaves the terminal open, naming the owner's way to close it.
#[test]
fn send_types_the_message_and_an_agent_stop_does_not_close_the_terminal() {
    let w = World::new("send");
    assert_eq!(w.run(&SPAWN).0, 0, "{}", w.calls());
    let id = worker_id();
    let (code, out) = w.run(&["agents", "send", &id, "--text", "say \"two\" words", "--json"]);
    assert_eq!(code, 0, "{out}");
    let seq = result(&out)["result"]["seq"].as_u64().unwrap();
    assert!(w.calls().contains(&format!("[anti-hall msg #{seq} from primary] say \"two\" words")), "{}", w.calls());
    let long = "x".repeat(2500);
    let (code, out) = w.run(&["agents", "send", &id, "--text", &long, "--json"]);
    assert_eq!(code, 0, "{out}");
    let file = result(&out)["result"]["file"].as_str().expect("a file").to_string();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), long);
    assert!(w.calls().contains(&file) && !w.calls().contains(&long), "the path is typed, not the whole text");
    let (code, out) = w.run(&["agents", "stop", "not-a-worker", "--json"]);
    assert_eq!(code, 1, "only a recorded worker can be stopped: {out}");
    let (code, out) = w.run(&["agents", "stop", &id, "--json"]);
    assert_eq!(code, 0, "{out}");
    let r = result(&out);
    assert_eq!((r["result"]["terminal_closed"].as_bool(), r["result"]["state"].as_str()), (Some(false), Some("stopping")), "{out}");
    assert!(r["result"]["detail"].as_str().unwrap().contains("needs the owner"), "{out}");
    assert!(!w.calls().contains("terminal close"), "{}", w.calls());
    assert!(w.calls().contains("Stop request:"), "{}", w.calls());
}

/// The safety table lets only the owner's own request close a terminal.
#[test]
fn closing_a_terminal_is_the_owners_alone() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let row = ah_engine::harness::safety::Table::current();
    let row = row.row("terminal.close").expect("a row");
    assert_eq!(row.class_for("orca"), ah_engine::harness::safety::Class::OwnerDestructive);
}
