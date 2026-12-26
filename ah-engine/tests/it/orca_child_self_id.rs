//! #1270: an Orca workspace child could never stop. `devswarm-child-gate` asked it for `mesh heartbeat <own id>` (its harness's mesh
//! identity, the id `mesh inbox pull` also resolves), and the PreToolUse `engine-role-guard` refused that very call because the script read
//! the caller's own id from the DevSwarm builder variable only, which an Orca child never has: "may only act on itself ()".
//!
//! Every test runs the built binary against a scratch copy of the plugin whose Orca CLI (`[harness.bin] known_locations`) is a stub
//! answering `worktree current` as a child worktree, trusted by the owner record the way `harness trust` writes it. HOME and the state
//! directory are scratch directories; no real Orca, home or session is touched.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The Orca worktree id the stub reports for the caller (`worktree current`).
const CHILD_WT: &str = "repo::/child";

struct World {
    dir: PathBuf,
    /// The session's working directory (the process's and the payloads'): `dir` unless a test makes it a linked worktree.
    cwd: PathBuf,
    root: PathBuf,
    state: PathBuf,
    home: PathBuf,
}

impl World {
    /// `current` is the `result.worktree` object the stub answers `worktree current` with.
    fn new(tag: &str, current: Value) -> Self {
        use std::os::unix::fs::PermissionsExt;
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let dir = crate::common::testtmp::path(format!("orca-self-id-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        let root = dir.join("plugin");
        assert!(Command::new("cp").arg("-R").arg(&shipped).arg(&root).status().unwrap().success());
        let stub = dir.join("orca");
        let answer = json!({"ok": true, "result": {"worktree": current}}).to_string();
        std::fs::write(
            &stub,
            format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n\"worktree current\") printf '%s\\n' '{answer}';;\n\"orchestration check\") printf '%s\\n' '{{\"ok\":true,\"result\":{{\"messages\":[]}}}}';;\n*) exit 2;;\nesac\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (edited, _) = ah_engine::harness::load::dirs(&root);
        let file = edited.join("orca.toml");
        let adapter = std::fs::read_to_string(&file).unwrap();
        let known = adapter.lines().find(|line| line.starts_with("known_locations =")).unwrap();
        std::fs::write(&file, adapter.replace(known, &format!("known_locations = [{}]", json!(stub)))).unwrap();
        let reg = ah_engine::harness::load::load_from(&root, None);
        let orca = reg.get("orca").unwrap();
        assert!(orca.rejected.is_none(), "{:?}", orca.rejected);
        let state = dir.join("state");
        let trust = state.join(ah_engine::defaults::text("harness.trust_file"));
        std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
        std::fs::write(trust, json!({"orca": orca.sha256}).to_string()).unwrap();
        let home = dir.join("home");
        std::fs::create_dir_all(home.join(".anti-hall/devswarm")).unwrap();
        Self { cwd: dir.clone(), dir, root, state, home }
    }

    /// Run `ah-engine <argv>` as an Orca chat child (no DevSwarm variable), `stdin` as the hook payload.
    fn run(&self, argv: &[&str], extra: &[(&str, &str)], stdin: &str) -> (i32, String, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(argv)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env("AH_ENGINE_DIR", &self.state)
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
            .env("ORCA_AGENT_SESSION_ID", "child-chat")
            // ordinary lookups search PATH before the known locations: without the override a real `orca` answers, not the stub
            .env("ORCA_CLI_COMMAND", self.dir.join("orca"))
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c.envs(extra.iter().copied());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    fn guard(&self, cmd: &str) -> (i32, String) {
        let p = json!({"session_id": "s1", "cwd": self.cwd, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}});
        let (code, out, err) = self.run(&["check", "engine-role-guard"], &[], &p.to_string());
        (code, format!("{out}{err}"))
    }

    fn write(&self, rel: &str, v: &Value) {
        let p = self.home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v.to_string()).unwrap();
    }

    /// The stub also answers the lookups of the gate's Orca mail check (devswarm_gates.sw_orca_mail): the child, a parent session and no
    /// mail at all. Without these answers the check is unknown, and an unknown answer never holds the report duty.
    fn no_mail_to_the_parent(&self) {
        let ok = |key: &str, v: Value| json!({"ok": true, "result": {key: v, "truncated": false}}).to_string();
        let agents = json!([{"orcaSessionId": "child-chat", "worktreeId": CHILD_WT}, {"orcaSessionId": "parent-chat", "worktreeId": "repo::/main"}]);
        let cases = [
            ("agent list", ok("agents", agents)),
            ("terminal list", ok("terminals", json!([]))),
            ("worktree show", ok("worktree", child_row())),
            ("orchestration inbox", ok("messages", json!([]))),
        ];
        let lines: String = cases.iter().map(|(verb, answer)| format!("\"{verb}\") printf '%s\\n' '{answer}';;\n")).collect();
        let stub = self.dir.join("orca");
        let text = std::fs::read_to_string(&stub).unwrap();
        std::fs::write(&stub, text.replace("*) exit 2;;", &format!("{lines}*) exit 2;;"))).unwrap();
    }

    /// The child gate's answer at a Stop (stdout), the native-count probe off so only the report duty and the identity decide.
    fn stop(&self) -> String {
        let p = json!({"session_id": "child-chat", "cwd": self.cwd, "hook_event_name": "Stop"});
        let (code, out, err) = self.run(&["check", "devswarm-child-gate"], &[("ANTIHALL_DEVSWARM_CHILD_GATE_STRICT", "0")], &p.to_string());
        assert_eq!(code, 0, "{out}{err}");
        out
    }
}

fn mesh_id(worktree: &str) -> String {
    ah_engine::harness::load::sha256_hex(worktree.as_bytes())
}

fn child_row() -> Value {
    json!({"id": CHILD_WT, "projectId": "p", "isMainWorktree": false, "parentWorktreeId": "repo::/main", "lineage": null})
}

fn blocks(out: &str) -> bool {
    out.contains("\"decision\":\"block\"")
}

/// The exact repro: the heartbeat the gate asks for passes the PreToolUse guard, and a sibling's id is still refused with the child's
/// own id named (never an empty self).
#[test]
fn issue_1270_an_orca_child_may_heartbeat_its_own_mesh_id_and_no_other() {
    let w = World::new("guard", child_row());
    let own = mesh_id(CHILD_WT);
    let foreign = mesh_id("repo::/sibling");
    for cmd in
        [format!("ah-engine mesh heartbeat {own} --summary \"done\""), format!("ah-engine mesh heartbeat {own}"), format!("ah-engine mesh inbox pull {own}")]
    {
        let (code, out) = w.guard(&cmd);
        assert_eq!(code, 0, "{cmd}: {out}");
        assert!(!out.contains("may only act on itself"), "{cmd}: {out}");
    }
    let (code, out) = w.guard(&format!("ah-engine mesh heartbeat {foreign}"));
    assert_eq!(code, 2, "{out}");
    assert!(out.contains("may only act on itself") && out.contains(&format!("({own})")) && !out.contains("()"), "{out}");
}

/// The archive request asks a child to archive itself: the PreToolUse guard lets exactly `mesh archive <own id>` through to the command
/// line (which proves the calling session, the hook cannot) and refuses every other form, a sibling and a subagent of the child.
#[test]
fn an_orca_child_may_ask_to_archive_itself_and_nothing_else() {
    let w = World::new("self-archive", child_row());
    let own = mesh_id(CHILD_WT);
    let foreign = mesh_id("repo::/sibling");
    let (code, out) = w.guard(&format!("ah-engine mesh archive {own}"));
    // the shipped proof runs on macOS only: elsewhere nothing could prove the session, so the guard refuses it too
    assert_eq!(code, if cfg!(target_os = "macos") { 0 } else { 2 }, "{out}");
    for rest in [
        format!("archive {foreign}"),
        "archive 'A title'".to_string(),
        "archive /w/child".to_string(),
        format!("archive --id {own}"),
        format!("archive --id={own}"),
        format!("archive {own} --id {foreign}"),
        format!("archive --note {own}"),
        format!("archive --note {own} {foreign}"),
        format!("archive {own} {foreign}"),
        "archive".to_string(),
        format!("unarchive {own}"),
    ] {
        let (code, out) = w.guard(&format!("ah-engine mesh {rest}"));
        assert_eq!(code, 2, "{rest}: {out}");
    }
    let p = json!({"session_id": "s1", "cwd": w.cwd, "hook_event_name": "PreToolUse", "tool_name": "Bash", "agent_id": "a1",
                   "agent_type": "general-purpose", "tool_input": {"command": format!("ah-engine mesh archive {own}")}});
    let (code, out, err) = w.run(&["check", "engine-role-guard"], &[], &p.to_string());
    assert_eq!(code, 2, "a subagent of the child: {out}{err}");
    // the command line: no daemon proves this process, so the lookup's answer alone archives nothing
    let (code, out, err) = w.run(&["mesh", "archive", &own], &[("CLAUDECODE", "1")], "");
    assert_eq!(code, 77, "unproven: {out}{err}");
}

/// The gate's own demand is satisfiable: it names the child's mesh id, and once `heartbeats/<that id>.json` is fresh the Stop passes.
#[test]
fn issue_1270_the_child_gate_names_the_id_the_guard_allows_and_a_fresh_heartbeat_releases_it() {
    let w = World::new("gate-beat", child_row());
    w.no_mail_to_the_parent();
    let own = mesh_id(CHILD_WT);
    w.write(&format!(".anti-hall/devswarm/workspaces/{own}.json"), &json!({"worktreePath": w.dir}));
    let out = w.stop();
    let details = std::fs::read_to_string(w.home.join(".anti-hall/block-details/devswarm-child-gate-child-chat.md")).unwrap_or_default();
    assert!(blocks(&out) && details.contains(&format!("heartbeat {own}")), "the gate asks for the heartbeat on the child's own id: {out}\n{details}");
    let (code, guard) = w.guard(&format!("ah-engine mesh heartbeat {own} --summary \"done\""));
    assert_eq!(code, 0, "the demanded call passes the guard: {guard}");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    w.write(&format!(".anti-hall/devswarm/heartbeats/{own}.json"), &json!({"id": own, "ts": now}));
    let out = w.stop();
    assert!(!blocks(&out), "a fresh heartbeat on the own id satisfies the report duty: {out}");
}

/// Owner rule: a lock never deadlocks. A child whose own identity cannot be resolved (the host row has no worktree id) is never asked
/// for an action it cannot perform: the Stop gate fails open and counts it. The count is read in a child process that runs the check in
/// process against the stub plugin (a command-line run keeps its counters in its own process).
#[test]
fn issue_1270_an_orca_child_without_a_resolvable_own_id_fails_open_with_a_metric() {
    const CHILD: &str = "AH_TEST_1270_CHILD_HOME";
    let reason = || ah_engine::defaults::text("devswarm_gates.cg_fail_open_self_unresolved");
    if let Some(home) = std::env::var_os(CHILD) {
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let home = PathBuf::from(home);
        let h = home.to_string_lossy().into_owned();
        let env = ah_engine::reqenv::RequestEnv::from_pairs([
            ("HOME", h.as_str()),
            ("ORCA_AGENT_SESSION_ID", "child-chat"),
            ("ANTIHALL_DEVSWARM_CHILD_GATE_STRICT", "0"),
        ]);
        let p = json!({"session_id": "child-chat", "cwd": h, "hook_event_name": "Stop"});
        ah_engine::metrics::reset_this_thread();
        let out = format!("{:?}", ah_engine::script::run_forced("devswarm-child-gate", &p, &json!({}), "Stop", &env));
        assert!(!out.contains("decision\\\":\\\"block"), "{out}");
        assert_eq!(ah_engine::metrics::bumped_on_this_thread("devswarm_child_gate_fail_open", &[("reason", reason())]), 1, "{out}");
        return;
    }
    let w = World::new("gate-unresolved", json!({"projectId": "p", "isMainWorktree": false, "parentWorktreeId": "repo::/main", "lineage": null}));
    let out = w.stop();
    assert!(!blocks(&out), "the command line lets the Stop through: {out}");
    let name = std::thread::current().name().expect("a named test thread").to_string();
    let o = Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, &w.home)
        .env("AH_ENGINE_PLUGIN_ROOT", &w.root)
        .env("AH_ENGINE_DIR", &w.state)
        .output()
        .unwrap();
    assert!(o.status.success(), "in process:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

/// A linked git worktree of a scratch repository, as an Orca child workspace is: `<dir>/main` and the child at `<dir>/child`.
fn linked_child(w: &mut World) {
    let git = |cwd: &Path, args: &[&str]| assert!(Command::new("git").current_dir(cwd).args(args).status().unwrap().success(), "git {args:?}");
    let main = w.dir.join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
    git(&main, &["worktree", "add", "-q", "-b", "child", "../child"]);
    w.cwd = std::fs::canonicalize(w.dir.join("child")).unwrap();
}

/// The real verbs end to end (#1270), in a linked worktree as an Orca child has: the heartbeat the gate demands passes the PreToolUse
/// guard and the command-line role gate, writes the beat file under the id the gate reads, and the Stop then passes.
#[test]
fn issue_1270_the_real_heartbeat_verb_releases_the_gate() {
    let mut w = World::new("real-beat", child_row());
    linked_child(&mut w);
    w.no_mail_to_the_parent();
    let own = mesh_id(CHILD_WT);
    w.write(&format!(".anti-hall/devswarm/workspaces/{own}.json"), &json!({"worktreePath": w.cwd}));
    assert!(blocks(&w.stop()), "no report yet");
    let (code, guard) = w.guard(&format!("ah-engine mesh heartbeat {own} --summary \"working\" --json"));
    assert_eq!(code, 0, "{guard}");
    let (code, out, err) = w.run(&["mesh", "heartbeat", &own, "--summary", "working", "--json"], &[], "");
    assert_eq!(code, 0, "the command-line role gate passes and the verb succeeds: {out}{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["heartbeat"]["id"], json!(own), "{out}");
    assert!(!blocks(&w.stop()), "the real heartbeat satisfies the report duty");
}

/// T-1208: an Orca lane with no descriptor and no registry row records its summary under the id its harness gives it, from a Claude and
/// from a Codex chat; a sibling's id is not its own.
#[test]
fn t1208_an_orca_lane_without_a_descriptor_records_its_summary() {
    for (tag, extra) in [("claude", ("CLAUDECODE", "1")), ("codex", ("CODEX_THREAD_ID", "t-1"))] {
        let mut w = World::new(&format!("t1208-{tag}"), child_row());
        linked_child(&mut w);
        let own = mesh_id(CHILD_WT);
        let (code, out, err) = w.run(&["mesh", "heartbeat", &own, "--summary", "working", "--json"], &[extra], "");
        assert_eq!(code, 0, "{tag}: {out}{err}");
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        assert_eq!(v["meshBroadcast"]["ok"], json!(true), "{tag}: {out}");
        let (_, out, _) = w.run(&["mesh", "heartbeat", &mesh_id("repo::/sibling"), "--summary", "working", "--json"], &[extra], "");
        let sibling: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
        assert_ne!(sibling["meshBroadcast"]["ok"], json!(true), "{tag}: {out}");
    }
}
