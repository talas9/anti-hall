//! Auto-rotate end to end (T-321): the real Stop dispatcher writes (or withholds) a request, then the real `ah-engine auto-rotate` job
//! sends through a fake `orca` (ORCA_CLI_COMMAND under the temp dir) in a scratch HOME. Every condition of the contract is flipped
//! once: with all of them met exactly one `/clear` reaches the session's own chat; with any one failing nothing is sent. The resume
//! half (SessionStart source clear with a NEW session id) consumes the marker and injects the marked handover.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ID: &str = "chat-aaaa1111";
const SID: &str = "sess-old";
const WINDOW: &str = "200000";
/// The usual session: past its context point (73% of the window: 146000), under its hard stop (151250: half way to the latest rotation,
/// 156500, which is 10000 under the compaction of that window, 166500).
const USED: u64 = 149_000;

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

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

/// Which condition of the contract a case breaks (`None`: all hold).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Break {
    None,
    SwitchOff,
    RunningAgent,
    HeadlessChild,
    AgentOutsideWindow,
    StaleHandover,
    TerminalSurface,
    CapReached,
    CapByFailures,
    Skipped,
}

/// Where the session runs (GH #1356 workspace freshness): which surface the hooks see.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Surface {
    /// A Claude main session on the Orca chat surface (the stub answers `worktree current` as the main worktree).
    ChatPrimary,
    /// A Claude chat in an Orca child worktree (the stub answers a linked worktree).
    OrcaChild,
    /// A DevSwarm child workspace (DEVSWARM_SOURCE_BRANCH set, no Orca).
    DevswarmChild,
    /// A DevSwarm child workspace on Codex (a `turn_id` payload).
    CodexDevswarmChild,
    /// A main session in a plain terminal (no harness).
    TerminalPrimary,
    /// A Codex main session (a `turn_id` payload, no harness).
    CodexPrimary,
}

struct Env {
    dir: PathBuf,
    repo: PathBuf,
    surface: Surface,
    /// The fake Orca runtime that answers the clear.
    runtime: crate::fake_orca_runtime::FakeRuntime,
    /// The plugin root the engine reads (a scratch copy whose Orca CLI is the fake, for the Orca surfaces of the freshness table).
    root: PathBuf,
}

impl Env {
    fn new(name: &str, brk: Break) -> Env {
        let dir = crate::common::testtmp::path(format!("ahd-rot-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        let home = dir.join("home");
        std::fs::create_dir_all(home.join(".anti-hall/auto-handover")).unwrap();
        std::fs::create_dir_all(dir.join("tmp")).unwrap();
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.js"), "x").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let repo = std::fs::canonicalize(repo).unwrap();
        let enabled = brk != Break::SwitchOff;
        std::fs::write(
            home.join(".anti-hall/settings.json"),
            serde_json::json!({"autoRotate": {"enabled": enabled}, "autoHandover": {"pct": 73}, "context": {"verifyFirstSession": false, "verifyFirstOrchestration": false}}).to_string(),
        )
        .unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        let runtime = crate::fake_orca_runtime::FakeRuntime::start(ID, SID, &dir.join("calls"), &dir.join("mode"));
        let e = Env { dir, repo, surface: Surface::ChatPrimary, root, runtime };
        e.fake_orca(None);
        e.session(brk);
        e
    }

    /// A session on `surface` at 97% with a fired latch and a fresh handover (every other rotation condition holds). The Orca surfaces
    /// read their role through a scratch plugin copy whose `[harness.bin] known_locations` is the fake `orca`, trusted as `harness trust`
    /// writes it, answering `worktree current` as the main worktree or a linked one.
    fn on(name: &str, surface: Surface) -> Env {
        let mut e = Env::new(name, Break::None);
        e.surface = surface;
        if matches!(surface, Surface::ChatPrimary | Surface::OrcaChild) {
            ah_engine::init();
            ah_engine::defaults::init().unwrap();
            let root = e.dir.join("plugin");
            assert!(Command::new("cp").arg("-R").arg(&e.root).arg(&root).status().unwrap().success());
            e.fake_orca(Some(surface == Surface::ChatPrimary));
            let (edited, _) = ah_engine::harness::load::dirs(&root);
            let file = edited.join("orca.toml");
            let adapter = std::fs::read_to_string(&file).unwrap();
            let known = adapter.lines().find(|line| line.starts_with("known_locations =")).unwrap();
            std::fs::write(&file, adapter.replace(known, &format!("known_locations = [{}]", serde_json::json!(e.dir.join("tmp/orca"))))).unwrap();
            let reg = ah_engine::harness::load::load_from(&root, None);
            let orca = reg.get("orca").unwrap();
            assert!(orca.rejected.is_none(), "{:?}", orca.rejected);
            let trust = e.dir.join("state").join(ah_engine::defaults::text("harness.trust_file"));
            std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
            std::fs::write(trust, serde_json::json!({"orca": orca.sha256}).to_string()).unwrap();
            e.root = root;
        }
        e
    }

    fn codex(&self) -> bool {
        matches!(self.surface, Surface::CodexPrimary | Surface::CodexDevswarmChild)
    }

    fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    fn rot_dir(&self) -> PathBuf {
        self.home().join(".anti-hall/auto-rotate")
    }

    /// Keep the fake executable inside the child process's private TMPDIR for the host CLI guard.
    /// The fake Orca CLI; `main` (Some) also answers `worktree current` as the main worktree (true) or a linked child (false).
    fn fake_orca(&self, main: Option<bool>) {
        let current = match main {
            Some(m) => format!(
                "  'worktree current') echo '{}';;\n",
                serde_json::json!({"ok": true, "result": {"worktree": {"id": if m { "repo::/main" } else { "repo::/child" }, "isMainWorktree": m, "projectId": "github:x/y", "repoId": "r1"}}})
            ),
            None => String::new(),
        };
        let bin = self.dir.join("tmp/orca");
        std::fs::write(
            &bin,
            format!(
                r#"#!/bin/sh
d=$(dirname "$0")/..
echo "$*" >> "$d/calls"
case "$1 $2" in
  'agent list') echo '{{"ok":true,"result":{{"agents":[{{"orcaSessionId":"{ID}","kind":"chat","state":"done"}}]}}}}';;
  'agent send') echo '{{"ok":true,"result":{{"status":"accepted","receipt":{{"requestId":"r1"}}}}}}';;
{current}  *) exit 3;;
esac
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn sends(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default().lines().filter(|l| l.starts_with("clear ")).map(str::to_string).collect()
    }

    /// The prompts sent to the chat.
    fn prompts(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default().lines().filter(|l| l.starts_with("agent send")).map(str::to_string).collect()
    }

    /// The session at 97% of its window with a fired latch, a handover written after it, and the state `brk` asks for.
    fn session(&self, brk: Break) {
        let now = now_ms();
        let usage = serde_json::json!({"input_tokens": 10, "cache_creation_input_tokens": USED, "cache_read_input_tokens": 0});
        let mut lines = vec![serde_json::json!({"type": "assistant", "message": {"usage": usage, "content": [{"type": "text", "text": "x"}]}}).to_string()];
        if brk == Break::AgentOutsideWindow {
            // an agent launched before the widest window the scan reads, then enough ordinary lines to push it out, then the usage line
            let ts = ah_engine::checks::agent_scan::iso_utc((now - 600_000) as f64);
            let launch = serde_json::json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [{"tool_use_id": "tu_1", "type": "tool_result", "content": [{"type": "text", "text": "Async agent launched successfully.\nagentId: a1b2c3d4e5f601 (x)\noutput_file: /nonexistent/out.txt\n"}]}]}}).to_string();
            let pad = serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "p".repeat(1000)}]}}).to_string();
            let usage_line = lines.remove(0);
            lines = vec![launch];
            lines.extend(std::iter::repeat_n(pad, 13_000));
            lines.push(usage_line);
        }
        if brk == Break::HeadlessChild {
            // a `claude -p` child that inherited the Orca environment: its transcript names the headless entrypoint
            let first = lines.remove(0);
            let mut v: serde_json::Value = serde_json::from_str(&first).unwrap();
            v["entrypoint"] = "cli".into(); // any entrypoint but the chat surface's own
            lines.insert(0, v.to_string());
        }
        if brk == Break::RunningAgent {
            let ts = ah_engine::checks::agent_scan::iso_utc((now - 60_000) as f64);
            lines.push(
                serde_json::json!({"type": "user", "timestamp": ts, "message": {"role": "user", "content": [{"tool_use_id": "tu_1", "type": "tool_result", "content": [{"type": "text", "text": "Async agent launched successfully.\nagentId: a1b2c3d4e5f601 (x)\noutput_file: /nonexistent/out.txt\n"}]}]}})
                    .to_string(),
            );
        }
        if brk == Break::StaleHandover {
            let ts = ah_engine::checks::agent_scan::iso_utc((now + 3_600_000) as f64);
            let input = serde_json::json!({"file_path": self.repo.join("b.js"), "content": "work after the handover"});
            lines.push(serde_json::json!({"type": "assistant", "timestamp": ts, "message": {"content": [{"type": "tool_use", "id": "tu_2", "name": "Write", "input": input}]}}).to_string());
        }
        std::fs::write(self.dir.join("tr.jsonl"), lines.join("\n") + "\n").unwrap();
        std::fs::write(
            self.home().join(format!(".anti-hall/auto-handover/{SID}.json")),
            serde_json::json!({"fired": true, "firedAt": now - 120_000, "firedPct": 90, "handoverPct": 85}).to_string(),
        )
        .unwrap();
        let day = String::from_utf8_lossy(&Command::new("date").arg("+%F").output().unwrap().stdout).trim().to_string();
        let h = self.repo.join(format!(".anti-hall/handovers/{day}/{SID}/HANDOVER.md"));
        std::fs::create_dir_all(h.parent().unwrap()).unwrap();
        std::fs::write(&h, format!("# handover\n{}\n## Next action\ngo on with the next step\n", "what was done and what is open\n".repeat(10))).unwrap();
        std::fs::create_dir_all(self.rot_dir()).unwrap();
        if brk == Break::CapReached {
            let row = serde_json::json!({"ts": now - 60_000, "outcome": "sent", "chatId": ID, "requestedAt": 0, "detail": ""}).to_string();
            std::fs::write(self.rot_dir().join("ledger.ndjson"), format!("{row}\n").repeat(6)).unwrap();
        }
        if brk == Break::CapByFailures {
            let row = serde_json::json!({"ts": now - 60_000, "outcome": "in_doubt", "chatId": ID, "requestedAt": 0, "detail": "x"}).to_string();
            std::fs::write(self.rot_dir().join("ledger.ndjson"), format!("{row}\n").repeat(6)).unwrap();
        }
        if brk == Break::Skipped {
            std::fs::write(self.home().join(".anti-hall/skip.json"), serde_json::json!({"auto-rotate": now + 3_600_000}).to_string()).unwrap();
        }
    }

    fn cmd(&self, args: &[&str], brk: Break) -> Command {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("TMPDIR", self.dir.join("tmp"))
            .env("AH_ENGINE_DIR", self.dir.join("state"))
            .env("AH_ENGINE_VERSION", "auto-rotate-e2e")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("CLAUDE_PLUGIN_ROOT", &self.dir)
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
            .env("ANTIHALL_CONTEXT_WINDOW_TOKENS", WINDOW)
            .env("ORCA_USER_DATA_PATH", &self.runtime.dir)
            .env("ORCA_CLI_COMMAND", self.dir.join("tmp/orca"))
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if brk == Break::TerminalSurface {
            c.env("ORCA_TERMINAL_HANDLE", "t-1"); // a terminal agent: a handle, no chat session mark
        } else if matches!(self.surface, Surface::ChatPrimary | Surface::OrcaChild) {
            c.env("ORCA_AGENT_SESSION_ID", ID).env("ORCA_STRUCTURED_SESSION", "1");
        }
        if matches!(self.surface, Surface::DevswarmChild | Surface::CodexDevswarmChild) {
            c.env("DEVSWARM_SOURCE_BRANCH", "dev");
        }
        c
    }

    fn run(&self, mut c: Command, payload: &str) -> (i32, String, String) {
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
    }

    /// The Stop turn of the session (every other Stop check silent).
    fn stop(&self, brk: Break) {
        self.stop_with(brk, false);
    }

    fn stop_with(&self, brk: Break, hook_active: bool) {
        self.stop_tasks(brk, hook_active, None);
    }

    /// The same with the host's own list of running background work; the answer's stdout.
    fn stop_tasks(&self, brk: Break, hook_active: bool, tasks: Option<serde_json::Value>) -> String {
        let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
        let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
        let map = self.dir.join("stop-map.json");
        std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
        let mut payload = serde_json::json!({"session_id": SID, "hook_event_name": "Stop", "stop_hook_active": hook_active, "cwd": self.repo, "transcript_path": self.dir.join("tr.jsonl")});
        if self.codex() {
            payload["turn_id"] = "turn-1".into();
        }
        if let Some(t) = tasks {
            payload["background_tasks"] = t;
        }
        let payload = payload.to_string();
        let c = self.cmd(&["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()], brk);
        let (code, out, err) = self.run(c, &payload);
        assert_eq!(code, 0, "{err}");
        out
    }

    /// Moves the order and the first time the clear was asked for `ms` into the past.
    fn age_order(&self, ms: u64) {
        let at: serde_json::Value = (now_ms() - ms).into();
        for (path, key) in [(self.home().join(format!(".anti-hall/auto-handover/{SID}.json")), "firedAt"), (self.request_path(), "askedAt")] {
            let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            v[key] = at.clone();
            std::fs::write(path, v.to_string()).unwrap();
        }
    }

    fn request_path(&self) -> PathBuf {
        self.rot_dir().join(format!("request-{ID}.json"))
    }

    /// The handover as it is once its writer has been quiet for a minute (the job sends only from a quiet file), then [`Env::job_now`].
    fn job(&self, brk: Break) -> String {
        for file in walk(&self.repo.join(".anti-hall")).into_iter().chain(walk(&self.repo.join("sub"))) {
            let name = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let regular = std::fs::symlink_metadata(&file).is_ok_and(|m| m.is_file());
            let newer = std::fs::symlink_metadata(&file)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t > std::time::SystemTime::now() - std::time::Duration::from_secs(60));
            if name.starts_with("HANDOVER") && regular && newer {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&file)
                    .unwrap()
                    .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                    .unwrap();
            }
        }
        self.job_now(brk)
    }

    /// Makes the written request due now (the delay is a setting; a test does not sleep through it) and runs the job once.
    fn job_now(&self, brk: Break) -> String {
        if let Ok(t) = std::fs::read_to_string(self.request_path()) {
            let mut v: serde_json::Value = serde_json::from_str(&t).unwrap();
            v["notBefore"] = 0.into();
            std::fs::write(self.request_path(), v.to_string()).unwrap();
        }
        // the scheduler's job is a daemon-like caller: no harness detects it, so it passes the verb's role row as the main seat
        let mut job = self.cmd(&["auto-rotate", "--json"], brk);
        job.env_remove("ORCA_AGENT_SESSION_ID").env_remove("ORCA_STRUCTURED_SESSION").env_remove("ORCA_TERMINAL_HANDLE");
        let (code, out, err) = self.run(job, "");
        assert_eq!(code, 0, "{out} {err}");
        out
    }
}

#[test]
fn all_conditions_met_leads_to_exactly_one_clear_to_the_sessions_own_chat() {
    let e = Env::new("all", Break::None);
    e.stop(Break::None);
    assert!(e.request_path().is_file(), "the Stop check wrote no request");
    let out = e.job(Break::None);
    assert!(e.sends().len() == 1 && e.sends()[0].starts_with(&format!("clear {ID} 4 ")), "{out} {:?}", e.sends());
    assert!(e.prompts().len() == 1 && e.prompts()[0].contains("Continue from the handover at /") && !e.prompts()[0].contains("/clear"), "{:?}", e.prompts());
    // a second Stop and a second job never send again (the request is handled, the marker is unconfirmed)
    e.stop(Break::None);
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1);
    let marker: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.rot_dir().join(format!("marker-{ID}.json"))).unwrap()).unwrap();
    assert_eq!((marker["chatId"].as_str(), marker["status"].as_str()), (Some(ID), Some("sent")));
}

#[test]
fn each_failing_condition_sends_nothing() {
    for brk in [Break::SwitchOff, Break::HeadlessChild, Break::StaleHandover, Break::TerminalSurface, Break::CapReached, Break::CapByFailures, Break::Skipped] {
        let e = Env::new(&format!("{brk:?}"), brk);
        e.stop(brk);
        let out = e.job(brk);
        assert!(e.sends().is_empty(), "{brk:?}: a send was made: {out}");
        assert!(!e.rot_dir().join(format!("marker-{ID}.json")).exists(), "{brk:?}: a marker was written");
        // the guards that sit on the Stop side write no request at all; a skip and a full hour hold the job
        if !matches!(brk, Break::Skipped | Break::CapReached | Break::CapByFailures) {
            assert!(!e.request_path().exists(), "{brk:?}: a request was written");
        }
    }
}

/// A running agent holds the automatic clear for auto_rotate.agent_wait_ms (45 minutes) and is named to the next context; one that cannot be ruled out holds it
/// only as long as a spawn counts as activity. An open task holds nothing (GH #1442).
#[test]
fn a_running_agent_delays_the_clear_and_an_open_task_does_not() {
    let wait = |e: &Env| {
        let r: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("a request")).unwrap();
        (r["notBefore"].as_u64().unwrap() - r["requestedAt"].as_u64().unwrap(), r["running"].clone())
    };
    let e = Env::new("agent-wait", Break::RunningAgent);
    e.stop(Break::None);
    let (ms, running) = wait(&e);
    assert!(ms == 2_700_000 && running.as_array().is_some_and(|a| a.len() == 1), "{ms} {running}");
    let o = Env::new("agent-unsure", Break::AgentOutsideWindow);
    o.stop(Break::None);
    assert_eq!(wait(&o).0, 120_000);
    let t = Env::new("open-task", Break::None);
    t.busy();
    t.stop(Break::None);
    assert_eq!(wait(&t).0, 15_000);
}

#[test]
fn a_skip_set_after_the_request_still_stops_the_send() {
    let e = Env::new("late-skip", Break::None);
    e.stop(Break::None);
    assert!(e.request_path().is_file());
    std::fs::write(e.home().join(".anti-hall/skip.json"), serde_json::json!({"auto-rotate": now_ms() + 3_600_000}).to_string()).unwrap();
    e.job(Break::None);
    assert!(e.sends().is_empty());
}

#[test]
fn a_clear_with_a_new_session_id_resumes_from_the_marked_handover_and_consumes_the_marker() {
    let e = Env::new("resume", Break::None);
    e.stop(Break::None);
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1);
    let marker_path = e.rot_dir().join(format!("marker-{ID}.json"));
    let h = std::fs::read_dir(e.repo.join(".anti-hall/handovers")).unwrap().flatten().next().unwrap().path().join(SID).join("HANDOVER.md");
    let marker: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    assert_eq!(marker["handoverPath"].as_str().map(PathBuf::from), Some(h.clone()));
    // SessionStart(source clear): the session id is NEW, so the id-keyed lookup finds nothing; only the marker names the handover
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "SessionStart").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
    let map = e.dir.join("ss-map.json");
    std::fs::write(&map, serde_json::json!({ "SessionStart": m }).to_string()).unwrap();
    let start = |source: &str| {
        let p = serde_json::json!({"session_id": "sess-NEW", "hook_event_name": "SessionStart", "source": source, "cwd": e.repo}).to_string();
        e.run(e.cmd(&["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()], Break::None), &p)
    };
    let (code, out, err) = start("clear");
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains(&*h.to_string_lossy()), "the marked handover is not injected: {out}");
    let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    assert!(after["consumedAt"].is_number() && after["status"] == "consumed", "{after}");
    let ledger = std::fs::read_to_string(e.rot_dir().join("ledger.ndjson")).unwrap();
    assert!(ledger.lines().any(|l| l.contains("\"verified\"")), "{ledger}");
    // used once: a second clear start (a manual /clear) does not consume or confirm it again
    start("clear");
    let ledger = std::fs::read_to_string(e.rot_dir().join("ledger.ndjson")).unwrap();
    assert_eq!(ledger.lines().filter(|l| l.contains("\"verified\"")).count(), 1, "{ledger}");
}

#[test]
fn a_second_stop_while_a_send_awaits_its_clear_writes_no_new_request() {
    let e = Env::new("await", Break::None);
    e.stop(Break::None);
    e.job(Break::None);
    std::fs::remove_file(e.request_path()).ok();
    e.stop(Break::None);
    assert!(!e.request_path().exists(), "a request was written while the send is unconfirmed");
}

#[test]
fn a_turn_after_the_request_means_the_job_sends_nothing() {
    let e = Env::new("turn-after", Break::None);
    e.stop(Break::None);
    assert!(e.request_path().is_file());
    // the session worked on: a turn line a minute past the request
    let when = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    let at = when.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let mut tr = std::fs::File::options().append(true).open(e.dir.join("tr.jsonl")).unwrap();
    std::io::Write::write_all(&mut tr, format!("\n{{\"type\":\"user\",\"timestamp\":{at}}}\n").as_bytes()).unwrap();
    tr.set_modified(when).unwrap();
    let out = e.job(Break::None);
    assert!(e.sends().is_empty(), "a clear reached a session that moved on: {out}");
    assert!(out.contains("cancelled"), "{out}");
}

#[test]
fn a_stop_that_declines_cancels_the_pending_request() {
    // work after the handover: the saved one no longer carries it all
    let e = Env::new("decline-cancels", Break::None);
    e.stop(Break::None);
    assert!(e.request_path().is_file());
    let request = std::fs::read_to_string(e.request_path()).unwrap();
    e.session(Break::StaleHandover);
    std::fs::write(e.request_path(), request).unwrap();
    e.stop(Break::None);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).unwrap()).unwrap();
    assert!(req["cancelledAt"].is_number(), "{req}");
    e.job(Break::None);
    assert!(e.sends().is_empty());
}

/// A SessionStart(source clear) with a NEW session id, after the marker was edited by `edit`; true when the rotation marker was consumed.
fn clear_start_consumes(name: &str, edit: impl Fn(&mut serde_json::Value)) -> bool {
    let e = Env::new(name, Break::None);
    e.stop(Break::None);
    e.job(Break::None);
    let marker_path = e.rot_dir().join(format!("marker-{ID}.json"));
    let mut m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    edit(&mut m);
    std::fs::write(&marker_path, m.to_string()).unwrap();
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "SessionStart").into_iter().map(|x| x.id).collect();
    let map_obj: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
    let map = e.dir.join("ss-map.json");
    std::fs::write(&map, serde_json::json!({ "SessionStart": map_obj }).to_string()).unwrap();
    let p = serde_json::json!({"session_id": "sess-NEW", "hook_event_name": "SessionStart", "source": "clear", "cwd": e.repo}).to_string();
    e.run(e.cmd(&["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()], Break::None), &p);
    let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    let ledger = std::fs::read_to_string(e.rot_dir().join("ledger.ndjson")).unwrap();
    let verified = ledger.lines().any(|l| l.contains("\"verified\""));
    assert_eq!(after["consumedAt"].is_number(), verified, "marker and ledger disagree: {after} {ledger}");
    verified
}

#[test]
fn a_marker_already_reported_unverified_is_never_consumed() {
    assert!(clear_start_consumes("resume-fresh", |_| {}), "the control case must consume");
    assert!(!clear_start_consumes("resume-unverified", |m| m["unverifiedAt"] = now_ms().into()));
}

#[test]
fn a_marker_older_than_the_verify_timeout_is_never_consumed() {
    // the default verify timeout is 120 s; the marker is 5 minutes old (inside marker_max_age_ms, past the timeout)
    assert!(!clear_start_consumes("resume-old", |m| {
        m.as_object_mut().unwrap().remove("clearedAt"); // a clear nothing confirmed
        m["writtenAt"] = (now_ms() - 300_000).into();
    }));
}

/// Rewrites the entrypoint field of the first transcript line (None removes it).
fn set_entrypoint(e: &Env, value: Option<&str>) {
    let path = e.dir.join("tr.jsonl");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let mut v: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    match value {
        Some(x) => v["entrypoint"] = x.into(),
        None => {
            v.as_object_mut().unwrap().remove("entrypoint");
        }
    }
    lines[0] = v.to_string();
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
}

#[test]
fn the_chat_surfaces_own_entrypoint_still_rotates() {
    let e = Env::new("entry-orca", Break::None);
    set_entrypoint(&e, Some("orca"));
    e.stop(Break::None);
    assert!(e.request_path().is_file(), "a transcript of the chat's own entrypoint wrote no request");
    let out = e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{out}");
}

#[test]
fn a_stop_of_a_foreign_entrypoint_neither_requests_nor_cancels() {
    // no request from a foreign transcript, whatever the entrypoint is called
    for name in ["sdk-cli", "cli"] {
        let e = Env::new(&format!("entry-{name}"), Break::None);
        set_entrypoint(&e, Some(name));
        e.stop(Break::None);
        assert!(!e.request_path().exists(), "{name}: a request was written");
    }
    // and it never cancels the parent's pending request (the Stop is a decline otherwise: stop_hook_active)
    let e = Env::new("entry-nocancel", Break::None);
    set_entrypoint(&e, Some("orca"));
    e.stop(Break::None);
    assert!(e.request_path().is_file());
    set_entrypoint(&e, Some("sdk-cli"));
    e.stop_with(Break::None, true);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).unwrap()).unwrap();
    assert!(req.get("cancelledAt").is_none_or(|c| c.is_null()), "a headless Stop cancelled the parent's request: {req}");
}

#[test]
fn a_disabled_install_reads_no_transcript() {
    // A black-box probe cannot isolate this check: the engine's Stop memo and other Stop checks read the same transcript. So the
    // shipped logic is checked for its order: nothing in `decide` touches the transcript before the enabled test, the tail is read
    // once in `decide`, and `arRequest` is handed it (it reads no tail of its own).
    let js = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/logic/auto-rotate.js")).unwrap();
    let body = |from: &str, to: &str| {
        let a = js.find(from).unwrap_or_else(|| panic!("no {from}"));
        let b = js[a..].find(to).map_or(js.len(), |i| a + i);
        js[a..b].to_string()
    };
    let decide = body("function decide(p) {", "\n}\n");
    let enabled = decide.find("auto_rotate.set_enabled").expect("decide tests the switch");
    for touch in ["tailLines", "hookProc.open", "transcript_path", "arHeadless(", "arRequest(", "arCancel("] {
        let at = decide.find(touch).unwrap_or_else(|| panic!("decide no longer mentions {touch}"));
        assert!(enabled < at, "decide reaches `{touch}` before the enabled test: a disabled install would read the transcript");
    }
    assert_eq!(decide.matches("tailLines").count(), 1, "decide reads the tail more than once");
    // the cheap gate (the stored context reading) runs before the tail is read: a Stop under the threshold reads no transcript
    assert!(decide.find("arUnderThreshold(").unwrap() < decide.find("tailLines").unwrap(), "the cheap context gate must precede the tail read");
    assert!(enabled < decide.find("arUnderThreshold(").unwrap(), "the cheap gate runs before the enabled test");
    // the gate may stat the transcript (its mtime dates the stored reading) but never reads its content
    let gate = body("function arUnderThreshold(", "\n}\n");
    assert!(gate.contains("cheapReading"), "the cheap gate no longer uses the stored reading");
    for read in [
        "tailLines",
        "tailHasAny",
        "readTail",
        "readEnd",
        "readText",
        "readRange",
        "readHead",
        "readFileSync",
        "rangeSha",
        "fs.sha",
        "getContextPct",
        "estimate(",
        "arHeadless(",
    ] {
        assert!(!gate.contains(read), "the cheap gate reads the transcript's content (`{read}`)");
    }
    let fs_calls: Vec<&str> = gate.match_indices("ah.fs.").map(|(i, _)| &gate[i..]).collect();
    assert!(fs_calls.iter().all(|c| c.starts_with("ah.fs.mtimeMs(")), "the cheap gate touches the transcript beyond its mtime");
    // the gate dates the reading through cb.readingPredates: that helper, too, only stats the transcript
    let state = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/logic/lib/73-state.js")).unwrap();
    let at = state.find("readingPredates: function").expect("no readingPredates helper");
    let helper = &state[at..at + state[at..].find("\n  },\n").expect("readingPredates has no end")];
    let helper_fs: Vec<&str> = helper.match_indices("ah.fs.").map(|(i, _)| &helper[i..]).collect();
    assert!(!helper_fs.is_empty() && helper_fs.iter().all(|c| c.starts_with("ah.fs.mtimeMs(")), "readingPredates reads more than the transcript's mtime");
    let request = body("function arRequest(", "\n}\n");
    assert!(request.starts_with("function arRequest(p, tp, lines, attempt)") && !request.contains("tailLines"), "arRequest reads its own tail");
    let headless = decide.find("arHeadless(").unwrap();
    assert!(headless < decide.find("arRequest(").unwrap() && headless < decide.find("arCancel(").unwrap(), "the headless test must precede every acting call");
}

#[test]
fn the_default_config_enables_auto_rotate() {
    // no autoRotate key anywhere in the user's settings: the shipped default is on, so the Stop writes the request
    let e = Env::new("default-on", Break::None);
    std::fs::write(
        e.home().join(".anti-hall/settings.json"),
        serde_json::json!({"autoHandover": {"pct": 73}, "context": {"verifyFirstSession": false, "verifyFirstOrchestration": false}}).to_string(),
    )
    .unwrap();
    e.stop(Break::None);
    assert!(e.request_path().is_file(), "the default config did not enable auto-rotate");
    let out = e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{out}");
}

/// The session sits at 194k tokens on a 200k window (97%); the percent of the window is pushed to 99 so only the token setting can set the point.
fn token_only_env(name: &str, handover_max: u64) -> Env {
    let e = Env::new(name, Break::None);
    std::fs::write(
        e.home().join(".anti-hall/settings.json"),
        serde_json::json!({
            "autoRotate": {"enabled": true},
            "autoHandover": {"pct": 99, "maxTokens": handover_max, "refuseAutoCompact": false},
            "context": {"verifyFirstSession": false, "verifyFirstOrchestration": false}
        })
        .to_string(),
    )
    .unwrap();
    e
}

/// A Stop with extra environment (the host's compaction variables).
impl Env {
    fn stop_env(&self, extra: &[(&str, &str)]) {
        let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
        let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
        let map = self.dir.join("stop-map.json");
        std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
        let payload = serde_json::json!({"session_id": SID, "hook_event_name": "Stop", "stop_hook_active": false, "cwd": self.repo, "transcript_path": self.dir.join("tr.jsonl")}).to_string();
        let mut c = self.cmd(&["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()], Break::None);
        c.envs(extra.iter().copied());
        let (code, _, err) = self.run(c, &payload);
        assert_eq!(code, 0, "{err}");
    }
}

/// The point follows autoHandover.maxTokens, and with autoHandover.refuseAutoCompact off it stays a gap under the host's own compaction: a
/// 285K setting on a window that compacts at 167.5K clears the 194K session (point 122.5K).
#[test]
fn the_clear_follows_the_one_point() {
    for (name, max, extra, clears) in [
        ("under-the-setting", 285_000, vec![], false),
        ("over-the-setting", 130_000, vec![], true),
        ("host-compacts-first", 285_000, vec![("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "160000")], true),
    ] {
        let e = token_only_env(name, max);
        e.at(140_000);
        e.stop_env(&extra);
        assert_eq!(e.request_path().is_file(), clears, "{name}");
    }
}

/// The timeline of a 450000 compaction window on a 1M model (compaction seen from 415000): order at 371500, hard stop at 389000 (only the
/// handover is left), latest rotation at 406500 (reading is refused too), every step before the compaction.
#[test]
fn every_step_comes_before_the_real_compaction() {
    let host = [("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "450000"), ("ANTIHALL_CONTEXT_WINDOW_TOKENS", "1000000")];
    let e = Env::on("timeline", Surface::ChatPrimary);
    std::fs::write(e.home().join(".anti-hall/settings.json"), "{}").unwrap(); // as shipped
    let call = |tokens: u64, tool: &str, input: serde_json::Value| {
        std::fs::remove_file(e.home().join(format!(".anti-hall/auto-handover/{SID}.pretool-at"))).ok();
        free_reservations(&e);
        let p = e.home().join(format!(".anti-hall/context-pct/{SID}.json"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        e.at(tokens); // the transcript states the same size: a statusline record at a limit is measured against it (T-1175)
        std::fs::write(p, serde_json::json!({"pct": tokens as f64 / 10_000.0, "usedTokens": tokens, "maxTokens": 1_000_000, "ts": now_ms()}).to_string())
            .unwrap();
        let payload = serde_json::json!({"session_id": SID, "hook_event_name": "PreToolUse", "cwd": e.repo, "transcript_path": e.dir.join("tr.jsonl"), "tool_name": tool, "tool_input": input});
        let mut c = e.cmd(&["hook", "--event", "PreToolUse"], Break::None);
        c.envs(host);
        ah_engine::discard::harmless(std::fs::remove_dir_all(e.home().join(".anti-hall/block-details")));
        let (code, out, err) = e.run(c, &payload.to_string());
        (code, out + &err + &walk(&e.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>())
    };
    let web = || serde_json::json!({"query": "x"});
    let read = || serde_json::json!({"file_path": e.repo.join("a.js")});
    e.unfire();
    assert!(!call(371_000, "WebSearch", web()).1.contains("auto handover"));
    let (_, order) = call(372_000, "WebSearch", web());
    let dir = e.repo.join(".anti-hall/handovers");
    assert!(order.contains("write the ah handover and pause all actions") && order.contains(&format!("exactly {}/", dir.display())), "{order}");
    assert!(!call(388_000, "WebSearch", web()).1.contains("is refused"), "between the order and the hard stop");
    let (code, out) = call(389_500, "WebSearch", web());
    assert!(code == 2 && out.contains("389K hard stop"), "{code} {out}");
    assert!(!call(389_500, "Read", read()).1.contains("is refused"), "reading for the handover");
    let (code, out) = call(407_000, "Read", read());
    assert_eq!(code, 2, "past the latest rotation");
    assert!(!out.contains("follow the saved"), "reading is refused, so the order is in the message: {out}");
    let own = serde_json::json!({"file_path": dir.join(format!("2026-12-12/{SID}/HANDOVER.md")), "content": "x"});
    assert!(!call(407_000, "Write", own).1.contains("is refused"), "its handover can always be written");
    e.assert_no_script_error();
}

/// GH #1442: Orca refuses to clear a chat with background work, so a Stop with some orders the session to stop its waits and commands, by
/// name, and writes no request; agents finish first and are named only once their wait is over, never more than two orders. The host's
/// empty list ends every doubt of the transcript scan: no hold.
#[test]
fn own_background_work_is_ordered_to_stop_before_the_clear() {
    let req = |e: &Env| -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("a request")).unwrap() };
    let wait = |r: &serde_json::Value| r["notBefore"].as_u64().unwrap() - r["requestedAt"].as_u64().unwrap();
    let shell = serde_json::json!({"id": "bg1", "type": "shell", "status": "running", "description": "Wait for the build", "command": "x"});
    let agent = serde_json::json!({"id": "ag1", "type": "subagent", "status": "running", "description": "Review it"});
    let e = Env::new("own-work", Break::None);
    let out = e.stop_tasks(Break::None, true, Some(serde_json::json!([shell])));
    assert!(out.contains("\"block\"") && out.contains("bg1 Wait for the build") && out.contains("TaskStop") && out.contains("agents get 45 min"), "{out}");
    assert!(!e.request_path().exists(), "a request Orca would refuse");
    let out = e.stop_tasks(Break::None, true, Some(serde_json::json!([shell])));
    assert!(!out.contains("bg1"), "ordered twice: {out}");
    assert!(wait(&req(&e)) == 15_000, "the job tries, and tries again");
    e.assert_no_script_error();
    let a = Env::new("own-agent", Break::None);
    assert!(!a.stop_tasks(Break::None, false, Some(serde_json::json!([agent]))).contains("ag1"), "an agent with time left is not ordered");
    let r = req(&a);
    assert!(wait(&r) == 2_700_000 && r["running"] == serde_json::json!(["ag1 Review it"]), "{r}");
    a.age_order(2_760_000);
    assert!(a.stop_tasks(Break::None, false, Some(serde_json::json!([agent]))).contains("agents too"), "past their hold");
    let out = a.stop_tasks(Break::None, false, Some(serde_json::json!([agent, shell])));
    assert!(out.contains("bg1"), "new work past the hold: {out}");
    let other = serde_json::json!({"id": "bg2", "type": "shell", "status": "running", "description": "Wait again", "command": "x"});
    assert!(!a.stop_tasks(Break::None, false, Some(serde_json::json!([agent, other]))).contains("bg2"), "two orders are the most");
    let n = Env::new("own-none", Break::AgentOutsideWindow);
    assert!(!n.stop_tasks(Break::None, false, Some(serde_json::json!([]))).contains("block"));
    assert_eq!(wait(&req(&n)), 15_000);
}

/// Between two Stops the request is renewed, the agents' hold counts from the first one, a monitor never holds, and past the hard stop a
/// saved handover with work after it is good enough.
#[test]
fn a_later_stop_renews_the_request_and_the_hold_is_counted_once() {
    let req = |e: &Env| -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("a request")).unwrap() };
    let e = Env::new("renew", Break::RunningAgent);
    e.stop(Break::None);
    e.age_order(2_690_000); // ten seconds of the agents' time are left
    let mut first = req(&e);
    first["requestedAt"] = (now_ms() - 110_000).into();
    std::fs::write(e.request_path(), first.to_string()).unwrap();
    e.stop(Break::None);
    let second = req(&e);
    assert!(second["requestedAt"].as_u64() > first["requestedAt"].as_u64() && second["askedAt"] == first["askedAt"], "{second}");
    assert!(second["notBefore"].as_u64().unwrap() <= now_ms() + 15_000, "the hold started over: {second}");
    let stale = Env::new("stale-past-hard", Break::StaleHandover);
    stale.stop(Break::None);
    assert!(!stale.request_path().exists(), "under the hard stop it is refreshed first");
    let tr = stale.dir.join("tr.jsonl");
    std::fs::write(&tr, std::fs::read_to_string(&tr).unwrap().replace(&USED.to_string(), "152000")).unwrap();
    stale.stop(Break::None);
    assert!(stale.request_path().is_file(), "past it there is no room for that");
}

/// A Stop whose stored context reading is under the rotation threshold is decided without the transcript: the session's transcript here
/// stands at 97% with a fresh handover (the full path writes a request), so a reading under the threshold that writes none proves the
/// transcript was not consulted; a reading over it takes the full path and requests. (The auto_rotate_near_miss counter is bumped in the
/// dispatcher process, whose in-memory counts end with the hook; it is declared and checked by defaults_keys.)
#[test]
fn a_stop_under_the_threshold_is_decided_from_the_stored_reading() {
    let e = Env::new("near-miss", Break::None);
    e.ctx_at(100_000, now_ms()); // 50% of 200K: nowhere near the 95% rotation threshold
    e.stop(Break::None);
    assert!(!e.request_path().exists(), "a reading far under the threshold still wrote a request (the stored reading was not used)");
    e.assert_no_script_error();
    // (a session that dropped under the threshold was re-armed by the pause nag, so the over case needs a session of its own)
    let o = Env::new("near-miss-over", Break::None);
    o.ctx(192_000); // 96%: over it, so the full path decides
    o.stop(Break::None);
    assert!(o.request_path().is_file(), "a reading over the threshold must take the full path and request");
    o.assert_no_script_error();
}

/// A compaction point at or below the gap (a 60K window: point 27.5K, gap 45K) must not drop the trigger to 1 token: it stays at half the
/// point (13.75K, ctxbudget.handover_min_point_pct). A 5K reading is under it (no request); a 15K reading is over it (the full path requests).
#[test]
fn a_small_window_keeps_the_trigger_at_a_fraction_of_the_point() {
    let small = [("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "60000")];
    let under = token_only_env("small-under", 0);
    under.ctx(5_000);
    under.stop_env(&small);
    assert!(!under.request_path().exists(), "a 5K session fired on a 27.5K compaction point (the trigger fell to 1)");
    let over = token_only_env("small-over", 0);
    over.ctx(15_000);
    over.at(15_000);
    over.stop_env(&small);
    assert!(over.request_path().is_file(), "a 15K session is over the 13.75K trigger and must rotate");
}

/// A reading that can be one turn old must not skip a crossing: a reading in the near-miss band (92.5% of 200K, within 5% of the 95%
/// threshold) takes the full path, and so does a reading far under the threshold that is older than the transcript. The transcript here
/// stands at 97% with a fresh handover, so each of them rotates.
#[test]
fn a_stale_low_or_near_miss_reading_still_takes_the_full_path() {
    let near = Env::new("near-band", Break::None);
    near.ctx_at(185_000, now_ms()); // 92.5%, fresh: the near-miss band
    near.stop(Break::None);
    assert!(near.request_path().is_file(), "a near-miss reading was trusted over the transcript");
    near.assert_no_script_error();
    let stale = Env::new("stale-low", Break::None);
    stale.ctx_at(100_000, now_ms() - 60_000); // 50%, a minute older than the transcript's last write
    stale.stop(Break::None);
    assert!(stale.request_path().is_file(), "a reading older than the transcript was trusted over it");
    stale.assert_no_script_error();
}

/// The pause nag's re-arm trusts the same stored reading the gate distrusts: a low reading that predates the transcript must not drop a
/// fired latch while the transcript stands past the threshold (97%). A stale low reading over a transcript that is itself low still re-arms.
#[test]
fn a_stale_low_reading_does_not_rearm_the_latch_over_a_high_transcript() {
    let latch = |e: &Env| -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(e.home().join(format!(".anti-hall/auto-handover/{SID}.json"))).unwrap()).unwrap()
    };
    let high = Env::new("rearm-high", Break::None);
    high.ctx_at(100_000, now_ms() - 60_000); // 50%, a minute older than the transcript's last write
    high.stop(Break::None);
    assert_eq!(latch(&high)["fired"], serde_json::json!(true), "a stale low reading re-armed the latch over a 97% transcript");
    high.assert_no_script_error();
    let low = Env::new("rearm-low", Break::None);
    low.at(100_000); // the transcript itself at 50%
    low.ctx_at(100_000, now_ms() - 60_000);
    low.stop(Break::None);
    assert_eq!(latch(&low)["fired"], serde_json::json!(false), "a low transcript no longer re-arms the latch");
    low.assert_no_script_error();
}

// ---- GH #1356 workspace freshness: one decision, the same outcome on every surface ----

impl Env {
    /// The UserPromptSubmit turn of the session (every other prompt check silent): the auto-handover answer.
    fn prompt(&self) -> String {
        let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "UserPromptSubmit").into_iter().map(|x| x.id).collect();
        let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
        let map = self.dir.join("ups-map.json");
        std::fs::write(&map, serde_json::json!({ "UserPromptSubmit": m }).to_string()).unwrap();
        let mut payload = serde_json::json!({"session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "next", "cwd": self.repo, "transcript_path": self.dir.join("tr.jsonl")});
        if self.codex() {
            payload["turn_id"] = "turn-1".into();
        }
        let c = self.cmd(&["hook", "--event", "UserPromptSubmit", "--fallback-map", map.to_str().unwrap()], Break::None);
        ah_engine::discard::harmless(std::fs::remove_dir_all(self.home().join(".anti-hall/block-details")));
        let (code, out, err) = self.run(c, &payload.to_string());
        assert_eq!(code, 0, "{err}");
        // a long message is spilled to a details file and the context names it: read both
        out + &walk(&self.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>()
    }

    /// The Stop turn's answer (auto-handover-pause-nag's fire or nag, with any spilled details file).
    fn stop_out(&self) -> String {
        let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| x.id).collect();
        let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
        let map = self.dir.join("stop-map.json");
        std::fs::write(&map, serde_json::json!({ "Stop": m }).to_string()).unwrap();
        let mut payload = serde_json::json!({"session_id": SID, "hook_event_name": "Stop", "stop_hook_active": false, "cwd": self.repo, "transcript_path": self.dir.join("tr.jsonl")});
        if self.codex() {
            payload["turn_id"] = "turn-1".into();
        }
        ah_engine::discard::harmless(std::fs::remove_dir_all(self.home().join(".anti-hall/block-details")));
        let c = self.cmd(&["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()], Break::None);
        let (code, out, err) = self.run(c, &payload.to_string());
        assert_eq!(code, 0, "{err}");
        out + &walk(&self.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>()
    }

    /// An open task in the transcript (a TodoWrite with an item in progress): the session is busy.
    fn busy(&self) {
        let todo = serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "tu_t", "name": "TodoWrite", "input": {"todos": [{"id": "1", "content": "step", "status": "in_progress"}]}}]}}).to_string();
        let mut t = std::fs::read_to_string(self.dir.join("tr.jsonl")).unwrap();
        // before the usage line, so the newest usage still closes the tail
        t = format!("{todo}\n{t}");
        std::fs::write(self.dir.join("tr.jsonl"), t).unwrap();
    }

    /// Rewrites the transcript's usage to `tokens` of the 200k window (every other line kept).
    fn at(&self, tokens: u64) {
        let t = std::fs::read_to_string(self.dir.join("tr.jsonl")).unwrap();
        let key = "\"cache_creation_input_tokens\":";
        let mut parts = t.split(key);
        let mut out = parts.next().unwrap_or_default().to_string();
        for rest in parts {
            out += &format!("{key}{tokens}{}", rest.trim_start_matches(|c: char| c.is_ascii_digit()));
        }
        std::fs::write(self.dir.join("tr.jsonl"), out).unwrap();
    }

    /// The latch as it stands before the first crossing (nothing fired yet).
    fn unfire(&self) {
        ah_engine::discard::harmless(std::fs::remove_file(self.home().join(format!(".anti-hall/auto-handover/{SID}.json")))); // keep: absent is the same state
    }

    fn metrics(&self) -> String {
        let mut all = String::new();
        for d in [self.dir.join("state"), self.home().join(".anti-hall")] {
            for f in walk(&d) {
                if let Ok(t) = std::fs::read_to_string(&f)
                    && t.contains("auto_rotate_total")
                {
                    all.push_str(&t);
                }
            }
        }
        all
    }

    /// Fails the test when a check it drove hit a script error: such a check fails OPEN (it allows), so an assertion that it stayed
    /// silent would pass while it is broken.
    fn assert_no_script_error(&self) {
        let errs = crate::common::script_errors(&[&self.dir.join("state"), &self.home().join(".anti-hall")]);
        assert!(errs.is_empty(), "a check hit a script error: {errs:?}");
    }
}

fn walk(d: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// The surface table: the same context state (97% of a known window, a fired latch, a fresh handover, no agent, no open task) on
/// every surface. Every surface crosses the same thresholds and is told to write its handover first; then the action differs ONLY by
/// what the surface can do: (surface, fire is a finish order, Stop writes a rotation request, why it differs).
const TABLE: [(Surface, bool, bool, &str); 6] = [
    (Surface::ChatPrimary, false, true, "the Orca chat surface has an actor (the auto_rotate job) that clears it after the handover"),
    (Surface::OrcaChild, false, true, "a workspace lead on the Orca chat surface is cleared like the Primary and goes on (GH #1442)"),
    (Surface::DevswarmChild, true, false, "nothing can clear a DevSwarm child: it reports DONE and a fresh workspace replaces it"),
    (Surface::CodexDevswarmChild, true, false, "a child on Codex finishes exactly as on Claude"),
    (Surface::TerminalPrimary, false, false, "a terminal main session has no actor that can clear it: the handover advice stands"),
    (Surface::CodexPrimary, false, false, "a Codex main session has no actor that can clear it: the handover advice stands"),
];

#[test]
fn every_surface_gets_the_same_freshness_decision_differing_only_where_it_cannot_act() {
    for (surface, finish, rotate, why) in TABLE {
        let e = Env::on(&format!("fresh-{surface:?}"), surface);
        // the first crossing (UserPromptSubmit): every surface fires; a child gets the finish order, never compact advice
        e.unfire();
        let fire = e.prompt();
        let key = if finish || surface == Surface::OrcaChild { "autoHandover.pct (overridden)" } else { "autoHandover.pct" };
        assert!(fire.contains(&format!("at the 146K point of this session (set by {key})")), "{surface:?}: no fire at the shared point: {fire}");
        assert!(fire.contains("handover"), "{surface:?}: the fire does not order the handover first: {fire}");
        let is_finish = fire.contains("report DONE to the Primary") && fire.contains(" mesh done --summary");
        assert_eq!(is_finish, finish, "{surface:?} ({why}): {fire}");
        assert!(!fire.contains("/compact"), "{surface:?}: told to compact: {fire}");
        assert_eq!(fire.contains("Type /clear now"), !finish && !rotate, "{surface:?}: only an owner who must type it sees the command: {fire}");
        // the Stop after the handover: only a chat is cleared; a child that finishes is recorded as finishing, never cleared in place
        e.session(Break::None);
        e.stop(Break::None);
        assert_eq!(e.request_path().is_file(), rotate, "{surface:?} ({why})");
        let m = e.metrics();
        if finish {
            assert!(m.contains("child_finish"), "{surface:?}: no child_finish outcome: {m}");
        }
    }
}

#[test]
fn unchanged_chat_prompts_and_stop_share_one_handover_order() {
    let e = Env::on("chat-once", Surface::ChatPrimary);
    std::fs::rename(e.repo.join(".anti-hall/handovers"), e.dir.join("previous")).unwrap();
    e.unfire();
    let order = "write the ah handover and pause all actions";
    assert!(e.prompt().contains(order));
    let path = e.home().join(format!(".anti-hall/auto-handover/{SID}.json"));
    let fired = std::fs::read(&path).unwrap();
    assert!(!e.prompt().contains(order));
    assert!(!e.stop_out().contains(order));
    assert_eq!(std::fs::read(path).unwrap(), fired);
    assert!(!e.request_path().exists(), "no clear without a saved handover");

    e.session(Break::StaleHandover);
    assert!(e.prompt().contains(order));
    assert!(!e.stop_out().contains(order));
    assert!(!e.prompt().contains(order));
    assert!(!e.request_path().exists(), "work after the handover needs a refresh");
}

#[test]
fn chat_orders_repeat_once_per_urgency_zone_across_hook_sides() {
    let e = Env::on("chat-zones", Surface::ChatPrimary);
    std::fs::rename(e.repo.join(".anti-hall/handovers"), e.dir.join("previous")).unwrap();
    e.unfire();
    let order = "write the ah handover and pause all actions";
    // Same unsaved handover throughout. Alternate which hook observes each crossing first.
    for (tokens, stop_first) in [(149_000, false), (153_000, true), (160_000, false)] {
        e.ctx(tokens);
        let first = if stop_first { e.stop_out() } else { e.prompt() };
        assert!(first.contains(order), "missing order at {tokens}: {first}");
        assert!(!e.prompt().contains(order), "duplicate prompt at {tokens}");
        assert!(!e.stop_out().contains(order), "duplicate Stop at {tokens}");
        assert!(!e.request_path().exists(), "no clear without a saved handover");
    }
    e.assert_no_script_error();
}

#[test]
fn every_surface_gets_its_order_even_when_afk_or_busy() {
    // GH #1442: the order withheld while a task was open or the owner away is why nothing was ever cleared
    for surface in [Surface::DevswarmChild, Surface::ChatPrimary] {
        let child = surface == Surface::DevswarmChild;
        let e = Env::on(&format!("afk-{surface:?}"), surface);
        e.unfire();
        std::fs::write(e.home().join(".anti-hall/afk.json"), serde_json::json!({"on": true, "how": "manual", "since": now_ms()}).to_string()).unwrap();
        let fire = e.prompt();
        assert!(fire.contains("write the ah handover and pause all actions") && fire.contains("report DONE to the Primary") == child, "{surface:?}: {fire}");
        let e = Env::on(&format!("busy-stop-{surface:?}"), surface);
        e.unfire();
        e.busy();
        let out = e.stop_out();
        assert!(out.contains("write the ah handover and pause all actions") && out.contains("report DONE to the Primary") == child, "{surface:?}: {out}");
    }
}

#[test]
fn a_childs_pause_nag_names_the_finish_not_the_user() {
    // fired latch, handover saved, quiet elapsed: the Stop pause nag; a child has no user to tell
    let e = Env::on("pause-child", Surface::DevswarmChild);
    let latch = e.home().join(format!(".anti-hall/auto-handover/{SID}.json"));
    std::fs::write(&latch, serde_json::json!({"fired": true, "firedAt": now_ms() - 7_200_000, "firedPct": 90, "lastNagPct": 90, "lastNagAt": 0}).to_string())
        .unwrap();
    let out = e.stop_out();
    assert!(out.contains("report DONE to the Primary") && !out.contains("tell the user"), "{out}");
}

/// The crossing point is ONE: just under autoHandover.pct (73 in this Env) no surface fires; just over it every surface does, on the
/// prompt side (auto-handover) and on the Stop side (auto-handover-pause-nag) alike.
#[test]
fn every_surface_and_both_hook_sides_cross_at_the_same_point() {
    for surface in [Surface::ChatPrimary, Surface::OrcaChild, Surface::DevswarmChild, Surface::TerminalPrimary, Surface::CodexPrimary] {
        for (tokens, over) in [(145_000u64, false), (147_000u64, true)] {
            // either side of 73% of the 200k window; the child-only workspace ceiling is off here (it is the one documented child-only
            // number, a lower ceiling that ends a child earlier)
            let e = Env::on(&format!("cross-{surface:?}-{tokens}"), surface);
            std::fs::write(
                e.home().join(".anti-hall/settings.json"),
                serde_json::json!({"autoRotate": {"enabled": true}, "autoHandover": {"pct": 73, "workspaceMaxTokens": 0}, "context": {"verifyFirstSession": false, "verifyFirstOrchestration": false}}).to_string(),
            )
            .unwrap();
            e.at(tokens);
            e.unfire();
            let ups = e.prompt();
            assert_eq!(ups.contains("auto handover"), over, "{surface:?} prompt side at {tokens}: {ups}");
            e.unfire();
            let stop = e.stop_out();
            assert_eq!(stop.contains("auto handover"), over, "{surface:?} Stop side at {tokens}: {stop}");
        }
    }
}

#[test]
fn child_finish_is_counted_once_and_merged_into_the_latch() {
    // the Stop checks of one request run in order (dispatch evaluate: one loop), so the pause nag's latch write lands before
    // auto-rotate reads it; auto-rotate merges its mark into the latch it reads, never replacing the nag's fields
    let e = Env::on("child-once", Surface::DevswarmChild);
    let latch = e.home().join(format!(".anti-hall/auto-handover/{SID}.json"));
    e.stop(Break::None);
    let first: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&latch).unwrap()).unwrap();
    assert!(first["childFinishAt"].is_number() && first["fired"] == true && first["handoverPct"].is_number(), "{first}");
    e.stop(Break::None);
    let second: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&latch).unwrap()).unwrap();
    assert_eq!(first["childFinishAt"], second["childFinishAt"], "counted once per session: {second}");
    e.assert_no_script_error();
}

/// The harness check itself: a check whose script throws fails open (the call is allowed), and assert_no_script_error catches it.
#[test]
fn a_check_that_hits_a_script_error_fails_the_test() {
    let e = Env::on("script-error", Surface::ChatPrimary); // a scratch plugin copy
    let logic = e.root.join("engine/logic/fresh-pretool.js");
    let src = std::fs::read_to_string(&logic).unwrap();
    std::fs::write(&logic, src.replace("function decide(p, opts, event) {", "function decide(p, opts, event) {\n  throw new Error('boom');")).unwrap();
    e.unfire();
    e.ctx(194_010);
    let (code, _) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert_eq!(code, 0, "a throwing check fails open");
    let errs = crate::common::script_errors(&[&e.dir.join("state"), &e.home().join(".anti-hall")]);
    assert!(errs.iter().any(|l| l.contains("fresh-pretool")), "the script error was not recorded: {errs:?}");
    assert!(std::panic::catch_unwind(|| e.assert_no_script_error()).is_err(), "the harness check missed it");
}

// ---- the mid-turn side (GH #1356 slice 2: fresh-pretool, PreToolUse) ----

impl Env {
    /// The session at `tokens` of the 200k window: the transcript's usage and the session's context file (the statusline's record), written
    /// now. A statusline record at or past a limit is measured against the transcript before it orders or refuses (T-1175), so the two agree.
    fn ctx(&self, tokens: u64) {
        self.at(tokens);
        self.ctx_at(tokens, now_ms());
    }

    /// The stored context reading of the session alone, stamped `ts`: the transcript keeps its own size.
    fn ctx_at(&self, tokens: u64, ts: u64) {
        let d = self.home().join(".anti-hall/context-pct");
        std::fs::create_dir_all(&d).unwrap();
        let pct = tokens as f64 * 100.0 / 200_000.0;
        std::fs::write(d.join(format!("{SID}.json")), serde_json::json!({"pct": pct, "usedTokens": tokens, "maxTokens": 200_000, "ts": ts}).to_string())
            .unwrap();
    }

    /// One PreToolUse call of `tool` with `input` (every PreToolUse check of both hosts served by the engine): (exit code, stdout +
    /// stderr + any spilled details file).
    fn pretool(&self, tool: &str, input: serde_json::Value) -> (i32, String) {
        let mut ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "PreToolUse").into_iter().map(|x| x.id).collect();
        ids.extend(ah_engine::dispatch::table::entries("codex", "PreToolUse").into_iter().map(|x| x.id));
        let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
        // one map per thread: parallel calls never read a map another one is writing
        let map = self.dir.join(format!("pre-map-{:?}.json", std::thread::current().id()).replace(['(', ')'], ""));
        std::fs::write(&map, serde_json::json!({ "PreToolUse": m }).to_string()).unwrap();
        let mut payload = serde_json::json!({"session_id": SID, "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input, "cwd": self.repo, "transcript_path": self.dir.join("tr.jsonl")});
        if self.codex() {
            payload["turn_id"] = "turn-1".into();
        }
        ah_engine::discard::harmless(std::fs::remove_dir_all(self.home().join(".anti-hall/block-details")));
        let c = self.cmd(&["hook", "--event", "PreToolUse", "--fallback-map", map.to_str().unwrap()], Break::None);
        let (code, out, err) = self.run(c, &payload.to_string());
        (code, out + &err + &walk(&self.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>())
    }

    fn latch(&self) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(self.home().join(format!(".anti-hall/auto-handover/{SID}.json"))).unwrap_or_else(|_| "{}".into()))
            .unwrap()
    }

    fn done_cmd(&self) -> String {
        format!("{}/.anti-hall/ah-engine/bin/ah-engine mesh done --summary \"handover: x\"", self.home().display())
    }
}

const HARD: &str = "hard stop";

/// The surface table, mid-turn: the same context state on every surface, read from the context file alone. Every surface gets the SAME fire
/// as the prompt and Stop sides, once, and past the hard stop a refusal. The latch fired here is the shared one, so the prompt and Stop
/// sides never send it again.
#[test]
fn the_mid_turn_check_gives_each_surface_the_same_order_once() {
    // (surface, ordered mid-turn (Codex delivering PreToolUse context is unproven: its first word is the refusal), a child's finish)
    let rows = [
        (Surface::ChatPrimary, true, false),
        (Surface::OrcaChild, true, false),
        (Surface::DevswarmChild, true, true),
        (Surface::CodexDevswarmChild, false, true),
        (Surface::TerminalPrimary, true, false),
        (Surface::CodexPrimary, false, false),
    ];
    for (surface, ordered, finish) in rows {
        let e = Env::on(&format!("pre-{surface:?}"), surface);
        e.unfire();
        e.ctx(194_010);
        let call = || e.pretool("WebSearch", serde_json::json!({"query": "x"}));
        let (code, out) = call();
        assert_eq!(code, if ordered { 0 } else { 2 }, "{surface:?}: {out}");
        assert!(out.contains("auto handover") && !out.contains("/compact"), "{surface:?}: {out}");
        assert_eq!(out.contains(" mesh done --summary"), finish, "{surface:?}: {out}");
        let via = e.latch()["firedVia"].as_str().unwrap_or_default().to_string();
        assert!(via.starts_with("pretool-"), "{surface:?}: the shared latch is not armed: {}", e.latch());
        // the prompt and Stop sides see the armed latch: neither re-arms it
        e.prompt();
        e.stop_out();
        assert_eq!(e.latch()["firedVia"].as_str().unwrap_or_default(), via, "{surface:?}: fired twice: {}", e.latch());
        // at 97% every surface is past its hard stop (151250 tokens)
        let (code, again) = call();
        assert!(code == 2 && again.contains(HARD), "{surface:?}: {again}");
        e.assert_no_script_error();
    }
}

/// A new plugin can run on the engine before it for a while: with the host functions that engine lacks hidden, a child workspace still gets
/// its handover order, and the key is named without saying whether it was overridden. The first round is the control.
#[test]
fn the_handover_order_still_comes_from_an_engine_without_the_newer_host_functions() {
    for old_engine in [false, true] {
        let e = Env::on(&format!("old-host-{old_engine}"), Surface::OrcaChild);
        if old_engine {
            // appended to a shipped library: only the release's own library files are loaded
            let lib = e.root.join("engine/logic/lib/00-core.js");
            let src = std::fs::read_to_string(&lib).unwrap();
            std::fs::write(lib, src + "\ndelete ahHost.settingNumOverridden;\ndelete ahHost.harnessInfoCached;\n").unwrap();
        }
        // the pre-tool order: it waits for a role, which the older engine can only answer by looking it up
        e.unfire();
        e.ctx(194_010);
        let (code, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
        assert!(code == 0 && out.contains("auto handover"), "old={old_engine} code={code}: {out}");
        assert!(e.latch()["firedVia"].as_str().unwrap_or_default().starts_with("pretool-"), "old={old_engine}: {}", e.latch());
        // the prompt's order names the key of the point
        std::fs::write(e.home().join(".anti-hall/settings.json"), serde_json::json!({"autoHandover":{"workspaceMaxTokens":120000}}).to_string()).unwrap();
        e.unfire();
        e.ctx(194_010);
        let out = e.prompt();
        assert!(out.contains("autoHandover.workspaceMaxTokens"), "old={old_engine}: {out}");
        assert_eq!(out.contains("(overridden)"), !old_engine, "old={old_engine}: {out}");
        assert!(!out.contains("(default)"), "old={old_engine}: {out}");
        e.assert_no_script_error();
    }
}

/// Parallel calls of one batch read the same latch: the one that creates the fire claim fires; a call that finds it taken is silent and
/// arms nothing. A claim older than the rate limit is swept, so a later evaluation fires.
#[test]
fn parallel_calls_of_one_batch_give_the_order_once() {
    let e = Env::on("pre-claim", Surface::DevswarmChild);
    e.unfire();
    e.ctx(194_010);
    // another call of the batch (no evaluation stamp yet: 0) holds the claim
    let claim = e.home().join(format!(".anti-hall/auto-handover/{SID}.pretool-claim-0.pretool-claim"));
    std::fs::write(&claim, now_ms().to_string()).unwrap();
    let (_, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(!out.contains("auto handover"), "a second call of the batch fired again: {out}");
    assert_ne!(e.latch()["fired"], true, "{}", e.latch());
    // positive control: with the claim free (and the stamp the silent call wrote gone) the same call fires
    std::fs::remove_file(&claim).unwrap();
    std::fs::remove_file(e.home().join(format!(".anti-hall/auto-handover/{SID}.pretool-at"))).unwrap();
    free_reservations(&e);
    let (_, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(out.contains("report DONE to the Primary"), "{out}");
    e.assert_no_script_error();
    // truly parallel calls: exactly one order
    let f = Env::on("pre-claim-par", Surface::DevswarmChild);
    f.unfire();
    f.ctx(194_010);
    let outs: Vec<String> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..4).map(|_| s.spawn(|| f.pretool("WebSearch", serde_json::json!({"query": "x"})).1)).collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    // the inline order line (the spilled details file is shared by the parallel calls, so it is not counted)
    assert_eq!(outs.iter().filter(|o| o.contains("Do now: auto handover: context is")).count(), 1, "{outs:?}");
    f.assert_no_script_error();
}

/// The call path reads the latch and the context file only: with the session's history at 97% and no context file nothing fires;
/// within the rate limit a crossing waits for the next evaluation; a stale context file says nothing.
#[test]
fn the_mid_turn_check_reads_only_the_context_file_and_is_rate_limited() {
    let e = Env::on("pre-cheap", Surface::DevswarmChild);
    e.unfire();
    let (_, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(!out.contains("auto handover"), "the session history was read on the call path: {out}");
    // the evaluation is stamped in its own file; a call that does not fire never writes the latch
    let stamp = e.home().join(format!(".anti-hall/auto-handover/{SID}.pretool-at"));
    let at: u64 = std::fs::read_to_string(&stamp).expect("an evaluation is stamped for the rate limit").trim().parse().unwrap();
    assert!(!e.home().join(format!(".anti-hall/auto-handover/{SID}.json")).exists(), "a call that did not fire wrote the latch");
    e.ctx(194_010);
    let (_, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(!out.contains("auto handover"), "the rate limit did not hold: {out}");
    assert_eq!(std::fs::read_to_string(&stamp).unwrap().trim().parse::<u64>().unwrap(), at, "a rate-limited call wrote the stamp");
    // the interval elapsed (ctxbudget.fresh_pretool_interval_ms = 20000): the next call evaluates and fires
    std::fs::write(&stamp, (at - 21_000).to_string()).unwrap();
    let (_, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(out.contains("report DONE to the Primary"), "{out}");
    // a stale context file (older than ctxbudget.fresh_pretool_max_age_ms) says nothing
    let f = Env::on("pre-stale", Surface::DevswarmChild);
    f.unfire();
    f.ctx(194_010);
    let p = f.home().join(format!(".anti-hall/context-pct/{SID}.json"));
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    v["ts"] = (now_ms() - 700_000).into();
    std::fs::write(&p, v.to_string()).unwrap();
    let (_, out) = f.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(!out.contains("auto handover"), "a stale reading was acted on: {out}");
    e.assert_no_script_error();
    f.assert_no_script_error();
}

/// Past the hard stop (autoHandover.preToolBlockPct, 151250 tokens) a child whose order fired may only read, write its handover and
/// run its done command alone; the refusal names exactly that. A main session is held the same way, and the owner's key turns it off.
#[test]
fn a_child_past_its_hard_ceiling_may_only_finish() {
    let e = Env::on("pre-block", Surface::DevswarmChild);
    e.unfire();
    e.ctx(153_000);
    let (code, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(code == 0 && out.contains("report DONE to the Primary"), "the order comes first, never a block: {out}");
    let ho = e.repo.join(format!(".anti-hall/handovers/2026-01-01/{SID}/HANDOVER.md"));
    let blocked = |tool: &str, input: serde_json::Value| {
        let (code, out) = e.pretool(tool, input);
        (code == 2 && out.contains(HARD), out)
    };
    let (b, out) = blocked("WebSearch", serde_json::json!({"query": "x"}));
    assert!(b, "{out}");
    assert!(
        out.contains("Read, Grep, Glob")
            && out.contains("Skill")
            && out.contains("running agents and watchers")
            && out.contains(&format!("/{SID}/HANDOVER"))
            && out.contains("git commit")
            && out.contains(" mesh done"),
        "the refusal must say exactly what is allowed: {out}"
    );
    let done = e.done_cmd();
    let bare = done.split(" --summary").next().unwrap().to_string();
    let sh = |c: &str| ("Bash", serde_json::json!({ "command": c }));
    for (tool, input) in [
        ("Read", serde_json::json!({"file_path": e.repo.join("a.js")})),
        ("Grep", serde_json::json!({"pattern": "x"})),
        ("Skill", serde_json::json!({"skill": "anti-hall:handover"})),
        ("TaskUpdate", serde_json::json!({"taskId": "1", "status": "completed"})),
        ("Write", serde_json::json!({"file_path": ho, "content": "# h"})),
        ("Edit", serde_json::json!({"file_path": ho, "old_string": "a", "new_string": "b"})),
        sh(&done),
        // P1: its finish order says commit and push what is done
        sh("git status"),
        sh("git branch --show-current"),
        sh("git add -A"),
        sh("git commit -m 'feat: a; b | c & d > e'"),
        sh("git commit -m \"wip: x; y\""),
        sh("git push origin feat/x"),
        sh("ls"),
        sh("sed -n 1,5p a.js"),
        // final round: sed passes only as -n with one read-only line-range script (ctxbudget.fresh_block_sed.allow_script_re)
        sh("sed -n '1,40p' a.js"),
        sh("sed -n '$p' a.js"),
        sh("sed -n '5,$p' a.js b.js"),
        // a whole option that is also the start of a denied one is not its abbreviation (ctxbudget.fresh_block_abbrev.exact)
        sh("git diff --text"),
        // a $ in a double-quoted commit message is refused only for sed, never for the commit
        sh("git commit -m \"costs $5\""),
        sh("git commit -m \"fix (x): y\""),
        sh("git push -u origin feat/x"),
        sh("git diff --stat"),
        // review P3: -c is a byte or count option of these, never git's config option (`git -c` is not on the list)
        sh("head -c 100 a.js"),
        sh("tail -c 5 a.js"),
        sh("rg -c x"),
        sh("ls -lc"),
        sh("git push origin HEAD:feat/x"),
        sh("sed -n -n 1p a.js"),
        // P2: a quoted summary may hold ; & |, and the bare verb (no arguments) is the done command too
        sh(&format!("{bare} --summary \"handover: a; b & c | d\"")),
        sh(&bare),
    ] {
        let (b, out) = blocked(tool, input.clone());
        assert!(!b, "{tool} {input} was refused: {out}");
    }
    for (tool, input) in [
        ("Write", serde_json::json!({"file_path": e.repo.join("a.js"), "content": "x"})),
        ("Write", serde_json::json!({"file_path": e.repo.join(".anti-hall/handovers/../a.js"), "content": "x"})),
        // P3: another session's handovers folder is not this child's
        ("Write", serde_json::json!({"file_path": e.repo.join(".anti-hall/handovers/2026-01-01/other/HANDOVER.md"), "content": "x"})),
        sh(&format!("{done}; ls")),
        // P2: a redirection or a process substitution makes the done command more than itself
        sh(&format!("{done} > {}", e.repo.join("a.js").display())),
        sh(&format!("{done} < /etc/hosts")),
        sh(&format!("{bare} --summary <(ls)")),
        sh(&format!("{bare} --summary >(cat)")),
        sh("git commit -m \"$(rm -rf a)\""),
        sh("git commit -m 'x"),
        sh("git status && rm a.js"),
        sh("cat a.js > b.js"),
        sh("rm a.js"),
        sh("git reset --hard"),
        sh("lsof"),
        // follow-up 1: ANSI-C and locale quoting can hide a separator
        sh("cat $'\\'' ; touch x # '"),
        sh("cat $\"a\""),
        // follow-up 2: arguments that write a file, run a program or rewrite history (ctxbudget.fresh_block_shell_deny)
        sh("git diff --output=x.patch"),
        sh("git diff --output x.patch"),
        sh("git log --ext-diff"),
        sh("git show --textconv HEAD"),
        sh("rg --pre ./run x"),
        sh("git push --receive-pack=x origin"),
        sh("git push --upload-pack x origin"),
        sh("git push --exec=x origin"),
        sh("git push --force"),
        // review P2-1: a forced (+) or deleting (:) refspec, and --prune; review P3: a commit that rewrites the last one
        sh("git push origin +HEAD:main"),
        sh("git push origin :x"),
        sh("git push +HEAD:main"),
        sh("git push origin feat/x +HEAD:main"),
        sh("git push --prune origin"),
        sh("git commit --amend --no-edit"),
        sh("git commit -m x --amend"),
        sh("git push -f origin x"),
        sh("git push -uf origin x"),
        sh("git push \"--force\""),
        sh("git push --force-with-lease"),
        // sed: a script that writes (w, s///w) or runs (e, s///e) a command, an in-place edit, a script file
        sh("sed -n '1w out.txt' a.js"),
        sh("sed -n 's/a/b/w out.txt' a.js"),
        sh("sed -n 's/a/b/e' a.js"),
        sh("sed -n '1e touch x' a.js"),
        sh("sed -n -e '1w x' a.js"),
        sh("sed -n --expression='1w x' a.js"),
        sh("sed -n -i 's/a/b/' a.js"),
        sh("sed -n -f s.sed a.js"),
        // review P2-2: the value attached to its one-letter option (-i.bak, -e'...', -fs.sed), alone or in a cluster
        sh("sed -n -i.bak 's/a/b/' a.js"),
        sh("sed -n -e's/a/b/w /tmp/o' a.js"),
        sh("sed -n -e'1e touch x' a.js"),
        sh("sed -n -fs.sed a.js"),
        sh("sed -ni.bak 's/a/b/' a.js"),
        sh("sed -ne'1w x' a.js"),
        // a w flag whose file name holds a slash: the strip must take the s command whole, escaped and bracketed slashes too
        sh("sed -n 's/a/b/w /tmp/o' a.js"),
        sh("sed -n 's/a\\/b/c/w /tmp/o' a.js"),
        sh("sed -n 's/[/]/x/w /tmp/o' a.js"),
        // final round: sed fails closed: another delimiter, -I (macOS in place), -E, -e, an address, no -n, a late option,
        // an unquoted expansion as the script
        sh("sed -n 's|a|/|w /tmp/o' a.js"),
        sh("sed -n -I '' 's/a/b/' a.js"),
        sh("sed -n -E 's/a/b/w x' a.js"),
        sh("sed -n -e 's/a/b/p' a.js"),
        sh("sed -n '/where/p' a.js"),
        sh("sed -n 's/x/y/p' a.js"),
        sh("sed 1p a.js"),
        sh("sed -n 1p a.js -i"),
        sh("sed -n $x a.js"),
        // final round: an abbreviated long option is the option it abbreviates
        sh("git push --forc"),
        sh("git push --mirr origin"),
        sh("git commit --amen"),
        sh("git diff --outp=x.patch"),
        // zsh (the Bash tool's shell on macOS): =(...) process substitution, glob qualifiers, ${...} flags
        sh("cat =(touch x)"),
        sh("ls *(e:'touch x':)"),
        sh("ls *(+f)"),
        sh("cat ${(e)x}"),
        ("Agent", serde_json::json!({"prompt": "x"})),
    ] {
        let (b, out) = blocked(tool, input.clone());
        assert!(b, "{tool} {input} passed: {out}");
    }
    e.assert_no_script_error();
    // under the hard ceiling (148K): the order stands, nothing is refused
    e.ctx(148_000);
    assert!(!blocked("WebSearch", serde_json::json!({"query": "x"})).0);
    // the owner's key
    e.ctx(153_000);
    std::fs::write(
        e.home().join(".anti-hall/settings.json"),
        serde_json::json!({"autoRotate": {"enabled": true}, "autoHandover": {"pct": 85, "preToolBlock": false}, "context": {"verifyFirstSession": false, "verifyFirstOrchestration": false}}).to_string(),
    )
    .unwrap();
    assert!(!blocked("WebSearch", serde_json::json!({"query": "x"})).0, "preToolBlock false still blocks");
    // a main session is held the same way (GH #1442), and may still write the handover
    let m = Env::on("pre-block-main", Surface::ChatPrimary);
    m.unfire();
    m.ctx(153_000);
    m.pretool("WebSearch", serde_json::json!({"query": "x"}));
    let (code, out) = m.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(code == 2 && out.contains(HARD) && out.contains("end your turn"), "{out}");
    let (_, out) = m.pretool("Write", serde_json::json!({"file_path": ho, "content": "x"}));
    assert!(!out.contains(HARD), "{out}");
    e.assert_no_script_error();
    m.assert_no_script_error();
}

/// Codex parity: the same check on the Codex hook map; an apply_patch that only touches the handovers folder passes, any other is refused.
#[test]
fn a_codex_child_past_its_hard_ceiling_may_only_patch_its_handover() {
    let e = Env::on("pre-block-codex", Surface::CodexDevswarmChild);
    e.unfire();
    e.ctx(190_000);
    // no mid-turn order on Codex (its PreToolUse context is unproven) while the call is one the hard stop allows: the prompt side gives it
    let (code, out) = e.pretool("Bash", serde_json::json!({"command": "ls"}));
    assert!(code == 0 && !out.contains("auto handover"), "{out}");
    let ups = e.prompt();
    assert!(ups.contains("report DONE to the Primary") && e.latch()["fired"] == true, "{ups}");
    let patch = |path: &str| format!("*** Begin Patch\n*** Add File: {path}\n+x\n*** End Patch");
    let (code, out) = e.pretool("apply_patch", serde_json::json!({"command": patch(&format!(".anti-hall/handovers/2026-01-01/{SID}/HANDOVER.md"))}));
    assert!(!(code == 2 && out.contains(HARD)), "a handover patch was refused: {out}");
    let (code, out) = e.pretool("apply_patch", serde_json::json!({"command": patch("b.js")}));
    assert!(code == 2 && out.contains(HARD), "a work patch passed: {out}");
    // a Codex child reads, commits and pushes through its shell
    for c in ["cat a.js", "rg x", "git add -A", "git commit -m 'x'", "git push"] {
        let (code, out) = e.pretool("Bash", serde_json::json!({ "command": c }));
        assert!(!(code == 2 && out.contains(HARD)), "{c} was refused: {out}");
    }
    let (code, out) = e.pretool("Bash", serde_json::json!({"command": "rm a.js"}));
    assert!(code == 2 && out.contains(HARD), "{out}");
    e.assert_no_script_error();
}

/// The wall-clock runtime cap of a child workspace (GH #1129): its first call stamps it, the warning comes once at warnMin, the finish
/// order once at hardMin, nothing blocks, and a main session is never told.
#[test]
fn a_long_running_child_workspace_is_told_to_wrap_up_then_finish_once_each() {
    let stamp = |e: &Env, minutes_ago: u64| {
        let f = e.home().join(format!(".anti-hall/auto-handover/{SID}.started"));
        std::fs::write(f, (now_ms() - minutes_ago * 60_000).to_string()).unwrap();
    };
    let e = Env::on("rt-child", Surface::DevswarmChild);
    e.unfire();
    e.ctx(1_000);
    let call = || e.pretool("WebSearch", serde_json::json!({"query": "x"}));
    let (code, first) = call();
    assert_eq!((code, first.contains("min (")), (0, false), "the first call only stamps: {first}");
    assert!(e.home().join(format!(".anti-hall/auto-handover/{SID}.started")).exists(), "no first-seen stamp");
    stamp(&e, 200);
    let (code, warn) = call();
    assert!(code == 0 && warn.contains("has run 200 min") && warn.contains("Nothing is killed"), "no wrap-up warning at 200 min: {warn}");
    assert!(!call().1.contains("has run"), "the warning repeated");
    stamp(&e, 400);
    let (code, hard) = call();
    assert!(
        code == 0 && hard.contains("has run 400 min") && hard.contains("report DONE to the Primary") && hard.contains(" mesh done --summary"),
        "no finish order at 400 min: {hard}"
    );
    assert!(!call().1.contains("has run"), "the finish order repeated");
    e.assert_no_script_error();
    let m = Env::on("rt-main", Surface::TerminalPrimary);
    m.unfire();
    m.ctx(1_000);
    m.pretool("WebSearch", serde_json::json!({"query": "x"}));
    assert!(!m.home().join(format!(".anti-hall/auto-handover/{SID}.started")).exists(), "a main session was stamped");
}

// ---- GH #1442: no auto-compact, for anyone ----

impl Env {
    /// One hook call of `event` with `fields` added to the session's payload: (exit code, stdout + stderr + any spilled details).
    fn hook(&self, event: &str, fields: serde_json::Value) -> (i32, String) {
        let mut payload = serde_json::json!({"session_id": SID, "hook_event_name": event, "cwd": self.repo, "transcript_path": self.dir.join("tr.jsonl")});
        for (k, v) in fields.as_object().unwrap() {
            payload[k] = v.clone();
        }
        ah_engine::discard::harmless(std::fs::remove_dir_all(self.home().join(".anti-hall/block-details"))); // keep: absent is the same state
        let map = self.dir.join(format!("{event}-nc.json"));
        std::fs::write(&map, serde_json::json!({ event: {} }).to_string()).unwrap();
        let (code, out, err) = self.run(self.cmd(&["hook", "--event", event, "--fallback-map", map.to_str().unwrap()], Break::None), &payload.to_string());
        (code, out + &err + &walk(&self.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>())
    }

    fn snapshots(&self) -> usize {
        walk(&self.repo.join(".anti-hall/handovers")).iter().filter(|p| p.to_string_lossy().contains("PRECOMPACT-")).count()
    }
}

/// Every auto-compact is refused, a subagent's too; a /compact the user types is not. At the end of the window the refusal itself asks for the
/// clear, because no Stop follows a failed request.
#[test]
fn an_auto_compact_is_refused_and_the_end_of_the_window_asks_for_the_clear() {
    let e = Env::new("refuse", Break::None);
    e.at(100_000); // half the window: refused, nothing else to do
    let (code, out) = e.hook("PreCompact", serde_json::json!({"trigger": "auto"}));
    assert!(code == 2 && out.contains("auto-compact refused"), "{code} {out}");
    assert!(!e.request_path().exists(), "half a window is no reason to clear");
    e.hook("PreCompact", serde_json::json!({"trigger": "auto"}));
    assert_eq!(e.snapshots(), 1, "a refusal repeated before every request writes one snapshot per interval");
    let (code, out) = e.hook("PreCompact", serde_json::json!({"trigger": "auto", "agent_id": "a1", "agent_type": "general-purpose"}));
    assert!(code == 2 && out.contains("hands back"), "{code} {out}");
    assert_eq!(e.hook("PreCompact", serde_json::json!({"trigger": "manual"})).0, 0, "the user's own /compact was refused");
    // the window's end: the saved handover is asked to take over; without one nothing is cleared (a snapshot is no handover)
    let f = Env::new("refuse-end", Break::None);
    f.at(195_000);
    f.hook("PreCompact", serde_json::json!({"trigger": "auto"}));
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(f.request_path()).expect("a request")).unwrap();
    assert!(req["handover"].as_str().unwrap().ends_with("HANDOVER.md"), "{req}");
    f.job(Break::None);
    assert_eq!(f.sends().len(), 1);
    let g = Env::new("refuse-end-none", Break::None);
    g.at(195_000);
    g.unfire();
    g.hook("PreCompact", serde_json::json!({"trigger": "auto"}));
    assert!(!g.request_path().exists());
    e.assert_no_script_error();
    f.assert_no_script_error();
    // the owner's switch
    std::fs::write(e.home().join(".anti-hall/settings.json"), r#"{"autoHandover": {"refuseAutoCompact": false}}"#).unwrap();
    assert_eq!(e.hook("PreCompact", serde_json::json!({"trigger": "auto"})).0, 0);
    // one that ran is kept for the doctor
    e.hook("PostCompact", serde_json::json!({"trigger": "auto"}));
    assert_eq!(std::fs::read_to_string(e.rot_dir().join("auto-compacts.ndjson")).unwrap().lines().count(), 1);
}

/// Codex is stopped before its auto-compact (`continue: false`).
#[test]
fn codex_is_stopped_before_its_auto_compact() {
    let e = Env::on("refuse-codex", Surface::CodexPrimary);
    let (code, out) = e.hook("PreCompact", serde_json::json!({"trigger": "auto", "turn_id": "t1"}));
    assert!(code == 0 && out.contains(r#""continue":false"#) && out.contains("type /clear"), "{code} {out}");
}

/// Past the hard stop a session can still tell its parent: by message tool or by one send command, a few times per crossing (a failed send
/// can be repeated), and never as a way to run something else.
#[test]
fn a_session_past_its_hard_stop_may_still_report_to_its_parent() {
    let past = |name: &str| {
        let e = Env::on(name, Surface::DevswarmChild);
        e.unfire();
        e.ctx(190_000);
        e.pretool("WebSearch", serde_json::json!({"query": "x"})); // the order fires first
        e
    };
    let sh = |c: &str| ("Bash", serde_json::json!({ "command": c }));
    let refused = |e: &Env, (tool, input): (&str, serde_json::Value)| {
        let (code, out) = e.pretool(tool, input);
        code == 2 && out.contains(HARD)
    };
    for (i, call) in [
        ("SendMessage", serde_json::json!({"to": "main", "message": "handover written"})),
        sh("orca orchestration send --to run:1 --subject 'handover' --body \"done: a; b & c\""),
        sh("orca orchestration reply --id m1 --body 'x'"),
        sh("~/.anti-hall/ah-engine/bin/ah-engine mesh send --to-primary 'handover written'"),
    ]
    .into_iter()
    .enumerate()
    {
        let e = past(&format!("report-{i}"));
        assert!(!refused(&e, call.clone()), "{call:?}");
        assert!(refused(&e, ("WebSearch", serde_json::json!({"query": "x"}))), "a report opens nothing else");
    }
    let e = past("report-max");
    for c in [
        "orca orchestration send --body x; rm a",
        "orca orchestration send --body \"$(rm a)\"",
        "orca orchestration worker-start --task x",
        "ah-engine mesh sync-ui",
    ] {
        assert!(refused(&e, sh(c)), "{c}");
    }
    let send = || ("SendMessage", serde_json::json!({"to": "main", "message": "x"}));
    let max = ah_engine::defaults::num("ctxbudget.fresh_block_report_max") as usize;
    let sent = (0..max + 2).filter(|_| !refused(&e, send())).count();
    assert_eq!(sent, max, "refused calls use nothing up; then the cap holds");
    // a subagent cannot change its folder, so it names it
    assert!(!refused(&e, sh("git -C /tmp/x commit -m 'y'")));
    assert!(refused(&e, sh("git -C /tmp/x push --force")) && refused(&e, sh("git -C /tmp/x reset --hard")));
    e.assert_no_script_error();
}

/// T-1123: a Code Mode session has only REPL and Poll. Past the hard stop (before and past the latest rotation point) both still pass,
/// because each call inside the script comes back through the guard under its own name; its mailbox commands pass too, unchained and
/// without spending a report, and the full listing does not.
#[test]
fn a_code_mode_session_past_its_hard_stop_can_still_hand_over() {
    for (name, tokens) in [("cm-stop", 153_000u64), ("cm-late", 190_000)] {
        let e = Env::on(name, Surface::DevswarmChild);
        e.unfire();
        e.ctx(tokens);
        e.pretool("WebSearch", serde_json::json!({"query": "x"})); // the order fires first
        let refused = |tool: &str, input: serde_json::Value| {
            let (code, out) = e.pretool(tool, input);
            (code == 2 && out.contains(HARD), out)
        };
        let (b, out) = refused("WebSearch", serde_json::json!({"query": "x"}));
        assert!(b && out.contains("Code Mode") && out.contains("mesh inbox"), "{name}: the refusal names the Code Mode way out: {out}");
        assert_eq!(out.contains("pause all actions"), name == "cm-late", "{name}: past the latest rotation point only in the late case: {out}");
        assert!(!refused("REPL", serde_json::json!({"code": "await $`git status`"})).0, "{name}: REPL");
        assert!(!refused("Poll", serde_json::json!({})).0, "{name}: Poll");
        let sh = |c: &str| ("Bash", serde_json::json!({ "command": c }));
        for c in [
            "ah-engine mesh inbox pull abc",
            "ah-engine mesh inbox read abc",
            "~/.anti-hall/ah-engine/bin/ah-engine mesh inbox ack abc --through 'nd:1,store:2'",
            "ah-engine mesh inbox count abc",
            "ah-engine mesh heartbeat abc --summary 'handover written'",
        ] {
            let (tool, input) = sh(c);
            assert!(!refused(tool, input).0, "{name}: {c}");
        }
        for c in
            ["ah-engine mesh inbox read abc --full", "ah-engine mesh inbox read abc; rm a", "ah-engine mesh sync-ui", "ah-engine mesh inbox read-primary abc"]
        {
            let (tool, input) = sh(c);
            assert!(refused(tool, input).0, "{name}: {c}");
        }
        let max = ah_engine::defaults::num("ctxbudget.fresh_block_report_max") as usize;
        let sent = (0..max).filter(|_| !refused("SendMessage", serde_json::json!({"to": "main", "message": "x"})).0).count();
        assert_eq!(sent, max, "{name}: mailbox commands spend no report");
        e.assert_no_script_error();
    }
}

/// An agent may always report an anti-hall defect. Past the hard stop and past the latest rotation point, on a chat Primary, a child
/// and a Codex child: `defect dogfood` / `defect report` (one line, quoted binary or not, backticks inside single quotes) and an Edit or
/// Write of exactly the dogfood inbox pass without spending a report, and the refusal names the command. A normal edit, a chained or
/// multi-line report, and a write to another file beside the inbox stay refused.
#[test]
fn an_anti_hall_report_passes_past_the_hard_stop() {
    for surface in [Surface::ChatPrimary, Surface::DevswarmChild, Surface::CodexDevswarmChild] {
        // Codex has its own window (ctxbudget.codex_fallback_limit): its hard stop is checked where its own test checks it
        let zones: &[(&str, u64)] = if matches!(surface, Surface::CodexDevswarmChild) { &[("stop", 190_000)] } else { &[("stop", 153_000), ("late", 190_000)] };
        for &(zone, tokens) in zones {
            let name = format!("dogfood-{zone}-{}", surface_tag(&surface));
            let e = Env::on(&name, surface);
            e.unfire();
            e.ctx(tokens);
            // the order fires first (Codex: from the prompt side, and its probe is a shell command)
            let (probe, input) = if e.codex() { ("Bash", serde_json::json!({"command": "rm a.js"})) } else { ("WebSearch", serde_json::json!({"query": "x"})) };
            if e.codex() {
                e.prompt();
            } else {
                e.pretool(probe, input.clone());
            }
            let refused = |tool: &str, input: serde_json::Value| {
                let (code, out) = e.pretool(tool, input);
                (code == 2 && out.contains(HARD), out)
            };
            let (b, out) = refused(probe, input);
            assert!(b && out.contains("defect dogfood"), "{name}: the refusal names the report command: {out}");
            let bin = format!("\"{}/.anti-hall/ah-engine/bin/ah-engine\"", e.home().display());
            let sh = |c: &str| serde_json::json!({ "command": c });
            for c in [
                "ah-engine defect dogfood --check ctxbudget.ah_block --text 'refused `ListAgents` past the stop' --count 2".to_string(),
                "\"$HOME/.anti-hall/ah-engine/bin/ah-engine\" defect dogfood --check x --text 'y'".to_string(),
                format!("{bin} defect report --sym 'guard refused the report'"),
            ] {
                assert!(!refused("Bash", sh(&c)).0, "{name}: {c}");
            }
            for c in [
                "ah-engine defect dogfood --text 'y' && rm a",
                "ah-engine defect dogfood --text 'a\nb'\nrm a",
                "ah-engine defect dogfood --text \"$(rm a)\"",
                "ah-engine defect list",
            ] {
                assert!(refused("Bash", sh(c)).0, "{name}: {c}");
            }
            let inbox = e.home().join(".anti-hall/dogfood-inbox.ndjson");
            let inbox = inbox.to_str().unwrap();
            if !e.codex() {
                assert!(!refused("Edit", serde_json::json!({"file_path": inbox, "old_string": "a", "new_string": "b"})).0, "{name}: Edit of the inbox");
                assert!(!refused("Write", serde_json::json!({"file_path": inbox, "content": "{}\n"})).0, "{name}: Write of the inbox");
                let other = e.home().join(".anti-hall/settings.json");
                assert!(refused("Write", serde_json::json!({"file_path": other, "content": "{}"})).0, "{name}: another file beside the inbox");
                let dotdot = e.home().join(".anti-hall/x/../dogfood-inbox.ndjson");
                assert!(refused("Edit", serde_json::json!({"file_path": dotdot, "old_string": "a", "new_string": "b"})).0, "{name}: a parent step");
                let src = e.repo.join("src.rs");
                assert!(refused("Edit", serde_json::json!({"file_path": src, "old_string": "a", "new_string": "b"})).0, "{name}: a normal edit stays refused");
            } else {
                let patch = format!("*** Begin Patch\n*** Add File: {inbox}\n+{{}}\n*** End Patch\n");
                assert!(!refused("apply_patch", serde_json::json!({ "command": patch })).0, "{name}: apply_patch of the inbox");
                let src = e.repo.join("src.rs");
                let patch = format!("*** Begin Patch\n*** Add File: {}\n+x\n*** End Patch\n", src.display());
                assert!(refused("apply_patch", serde_json::json!({ "command": patch })).0, "{name}: a normal patch stays refused");
            }
            let max = ah_engine::defaults::num("ctxbudget.fresh_block_report_max") as usize;
            let sent = (0..max).filter(|_| !refused("SendMessage", serde_json::json!({"to": "main", "message": "x"})).0).count();
            assert_eq!(sent, max, "{name}: an anti-hall report spends no report to the parent");
            e.assert_no_script_error();
        }
    }
}

fn surface_tag(s: &Surface) -> &'static str {
    match s {
        Surface::ChatPrimary => "chat",
        Surface::OrcaChild => "orca-child",
        Surface::DevswarmChild => "child",
        Surface::CodexDevswarmChild => "codex-child",
        Surface::TerminalPrimary => "terminal",
        Surface::CodexPrimary => "codex",
    }
}

/// A subagent is measured on its own transcript: told to hand back at 90% of the point, refused at the point, its commit still allowed.
#[test]
fn a_subagent_hands_back_before_the_point() {
    let e = Env::new("agent-limit", Break::None);
    let dir = e.dir.join("tr/subagents");
    std::fs::create_dir_all(&dir).unwrap();
    let call = |tokens: u64, tool: &str, input: serde_json::Value| {
        let row = serde_json::json!({"isSidechain": true, "agentId": "a1", "type": "assistant", "message": {"usage": {"input_tokens": tokens}, "content": []}});
        std::fs::write(dir.join("agent-a1.jsonl"), format!("{row}\n")).unwrap();
        let state = e.home().join(".anti-hall/auto-handover/a1.agent");
        if let Ok(t) = std::fs::read_to_string(&state) {
            let mut v: serde_json::Value = serde_json::from_str(&t).unwrap();
            v["at"] = 0.into(); // the interval has passed
            std::fs::write(&state, v.to_string()).unwrap();
            free_reservations(&e);
        }
        e.hook("PreToolUse", serde_json::json!({"agent_id": "a1", "agent_type": "worker", "tool_name": tool, "tool_input": input}))
    };
    let web = || serde_json::json!({"query": "x"});
    assert!(!call(130_000, "WebSearch", web()).1.contains("hand back"), "under 90% of the 146K point");
    let (code, out) = call(135_000, "WebSearch", web());
    assert!(code == 0 && out.contains("hand back now") && out.contains("HANDED BACK") && out.contains("agent-a1.md"), "{code} {out}");
    assert_eq!(call(140_000, "WebSearch", web()).0, 0, "told once, then free until the point");
    let (code, out) = call(147_000, "WebSearch", web());
    assert!(code == 2 && out.contains("at the 146K limit of a subagent"), "{code} {out}");
    assert!(!call(147_000, "Bash", serde_json::json!({"command": "git commit -m 'x'"})).1.contains("limit of a subagent"));
    assert_ne!(call(147_000, "SendMessage", serde_json::json!({"to": "main", "message": "x"})).0, 2, "its report still goes out");
    // an anti-hall report passes at the point: the command, and an Edit of exactly the dogfood inbox; another file stays refused
    let (code, out) = call(147_000, "Bash", serde_json::json!({"command": "ah-engine defect dogfood --check x --text 'y'"}));
    assert!(!out.contains("limit of a subagent"), "{code} {out}");
    let inbox = e.home().join(".anti-hall/dogfood-inbox.ndjson");
    let (code, out) = call(147_000, "Edit", serde_json::json!({"file_path": inbox, "old_string": "a", "new_string": "b"}));
    assert!(!out.contains("limit of a subagent"), "{code} {out}");
    let (code, out) = call(147_000, "Edit", serde_json::json!({"file_path": e.repo.join("src.rs"), "old_string": "a", "new_string": "b"}));
    assert!(code == 2 && out.contains("limit of a subagent"), "a normal edit at the point: {code} {out}");
    // T-1191: finished work can still be saved (its own handovers folder, a commit); new work stays refused
    assert!(out.contains("agent-a1.md") && !out.contains("follow the saved"), "the order is whole and names the save file: {out}");
    let dir = e.repo.join(".anti-hall/handovers/2026-01-02");
    let own = dir.join(SID).join("agent-a1.md");
    let (code, out) = call(147_000, "Write", serde_json::json!({"file_path": own, "content": "x"}));
    assert_ne!(code, 2, "its save file: {out}");
    for command in [format!("git -C {} add notes.md", e.repo.display()), format!("git -C {} commit -m 'save'", e.repo.display())] {
        let (code, out) = call(147_000, "Bash", serde_json::json!({ "command": command }));
        assert_ne!(code, 2, "{command}: {out}");
    }
    for (tool, input) in [
        ("Write", serde_json::json!({"file_path": dir.join("other-session/agent-a1.md"), "content": "x"})),
        ("Write", serde_json::json!({"file_path": dir.join(SID).join("../../../src.rs"), "content": "x"})),
        ("Read", serde_json::json!({"file_path": own})),
        ("WebSearch", web()),
        ("Bash", serde_json::json!({"command": "cd /tmp && git commit -m 'x'"})),
    ] {
        let (code, out) = call(147_000, tool, input.clone());
        assert!(code == 2 && out.contains("limit of a subagent"), "new work stays refused: {tool} {input} {code} {out}");
    }
    e.assert_no_script_error();
}

/// The shipped settings on the windows models really have, read from the model id: 400K on a 1M model, 140K on a 200K one.
#[test]
fn the_point_comes_from_the_models_real_window() {
    for (model, tokens, fires) in
        [("claude-opus-5-5", 395_000u64, false), ("claude-opus-5-5", 401_000, true), ("claude-haiku-4-5", 138_000, false), ("claude-haiku-4-5", 141_000, true)]
    {
        let e = Env::new(&format!("window-{model}-{tokens}"), Break::None);
        std::fs::write(e.home().join(".anti-hall/settings.json"), "{}").unwrap();
        e.unfire();
        let row = serde_json::json!({"type": "assistant", "message": {"model": model, "usage": {"input_tokens": tokens}, "content": []}});
        std::fs::write(e.dir.join("tr.jsonl"), format!("{row}\n")).unwrap();
        let mut c = e.cmd(&["hook", "--event", "UserPromptSubmit"], Break::None);
        c.env_remove("ANTIHALL_CONTEXT_WINDOW_TOKENS");
        let payload = serde_json::json!({"session_id": SID, "hook_event_name": "UserPromptSubmit", "prompt": "x", "cwd": e.repo, "transcript_path": e.dir.join("tr.jsonl")});
        let (_, out, err) = e.run(c, &payload.to_string());
        assert_eq!(out.contains("auto handover"), fires, "{model} at {tokens}: {out} {err}");
        e.assert_no_script_error();
    }
}

fn clear_start(e: &Env, cmd: Command) -> String {
    let payload = serde_json::json!({"session_id": "sess-new", "hook_event_name": "SessionStart", "source": "clear", "cwd": e.repo, "transcript_path": e.dir.join("new.jsonl")});
    e.run(cmd, &payload.to_string()).1
}

/// The whole way on an Orca chat: order, handover, clear, one prompt, and the new process (SessionStart source startup, a new session id)
/// is pointed at the handover once. No `/clear` is ever sent as text.
#[test]
fn the_new_context_is_started_once() {
    let e = Env::new("resume", Break::None);
    let start = |sid: &str, source: &str| {
        let p = serde_json::json!({"session_id": sid, "hook_event_name": "SessionStart", "source": source, "cwd": e.repo, "transcript_path": e.dir.join("new.jsonl")});
        e.run(e.cmd(&["hook", "--event", "SessionStart"], Break::None), &p.to_string()).1
    };
    e.stop(Break::None);
    // a /clear the owner types in the chat box: the note the Stop left for this chat names the handover
    assert!(start("sess-other", "startup").contains("rebuild the task list from it"));
    e.job(Break::None);
    assert!(start("sess-new", "startup").contains("rebuild the task list from it"));
    assert!(!start("sess-new", "startup").contains("rebuild the task list from it"), "used once");
    e.job(Break::None);
    e.job(Break::None);
    assert_eq!((e.sends().len(), e.prompts().len()), (1, 1));
    assert!(e.prompts()[0].contains("HANDOVER.md") && !e.prompts()[0].contains("/clear"), "{:?}", e.prompts());
    assert!(!std::fs::read_to_string(e.rot_dir().join("ledger.ndjson")).unwrap().contains("\"resumed\""), "resumed with no reply");
}

/// Where only the owner can clear, the /clear they type resumes from the saved handover, though the session id is new; a second one does not.
#[test]
fn a_clear_the_owner_types_resumes_from_the_handover_once() {
    let e = Env::on("owner-clear", Surface::TerminalPrimary);
    e.stop(Break::None);
    let start = || clear_start(&e, e.cmd(&["hook", "--event", "SessionStart"], Break::None));
    let first = start();
    assert!(first.contains("rebuild the task list from it"), "{first}");
    assert!(!start().contains("rebuild the task list from it"));
}

// ---- the done signal (`ah-engine handovers done`, GH #1442) ----

impl Env {
    /// This session's own handover, as `session` wrote it.
    fn own_handover(&self) -> PathBuf {
        let day = String::from_utf8_lossy(&Command::new("date").arg("+%F").output().unwrap().stdout).trim().to_string();
        self.repo.join(format!(".anti-hall/handovers/{day}/{SID}/HANDOVER.md"))
    }

    /// `handovers done <path> [--role <role>]` as the session's own agent runs it: its own session in the environment, in its workspace.
    fn done(&self, path: &Path, role: Option<&str>) -> (i32, String, String) {
        let mut args = vec!["handovers", "done", path.to_str().unwrap()];
        if let Some(r) = role {
            args.extend(["--role", r]);
        }
        let mut c = self.cmd(&args, Break::None);
        c.env("CLAUDE_CODE_SESSION_ID", SID).current_dir(&self.repo);
        self.run(c, "")
    }

    fn done_record(&self) -> Option<serde_json::Value> {
        std::fs::read_to_string(self.rot_dir().join(format!("done-{SID}.json"))).ok().and_then(|t| serde_json::from_str(&t).ok())
    }
}

#[test]
fn the_done_signal_records_the_handover_and_the_engines_own_role_wins() {
    let e = Env::on("done-ok", Surface::ChatPrimary);
    let h = e.own_handover();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("recorded") && out.contains("Do nothing else"), "{out}");
    let rec = e.done_record().expect("no done record");
    assert_eq!((rec["role"].as_str(), rec["sessionId"].as_str(), rec["roleMismatch"].as_bool()), (Some("primary"), Some(SID), Some(false)));
    assert_eq!(rec["handover"].as_str().map(|p| std::fs::canonicalize(p).unwrap()), Some(std::fs::canonicalize(&h).unwrap()));
    // the agent names another role: the engine's record is kept, the mismatch is noted
    let (code, out, _) = e.done(&h, Some("teammate"));
    assert_eq!(code, 0, "{out}");
    let rec = e.done_record().unwrap();
    assert_eq!((rec["role"].as_str(), rec["claimedRole"].as_str(), rec["roleMismatch"].as_bool()), (Some("primary"), Some("teammate"), Some(true)));
    assert!(out.contains("the engine's record says primary"), "{out}");
    // the signal asks for no clear: it runs inside the turn
    assert!(!e.request_path().exists() && e.sends().is_empty());
}

#[test]
fn the_done_signal_refuses_what_is_not_this_sessions_complete_handover_in_its_workspace() {
    let e = Env::on("done-no", Surface::ChatPrimary);
    let h = e.own_handover();
    // an incomplete file of its own
    let short = h.with_file_name("HANDOVER-2.md");
    std::fs::write(&short, "# handover\n").unwrap();
    let (code, out, err) = e.done(&short, Some("primary"));
    assert!(code != 0 && err.contains("not a complete handover"), "{code} {out} {err}");
    // another session's folder
    let other = h.parent().unwrap().parent().unwrap().join("other-session/HANDOVER.md");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(&h, &other).unwrap();
    let (code, _, err) = e.done(&other, Some("primary"));
    assert!(code != 0 && err.contains("not one of this session's own handovers"), "{code} {err}");
    // a complete handover of the right name in another workspace
    let elsewhere = e.dir.join(format!("elsewhere/.anti-hall/handovers/2026-01-01/{SID}/HANDOVER.md"));
    std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    std::fs::copy(&h, &elsewhere).unwrap();
    let (code, _, err) = e.done(&elsewhere, Some("primary"));
    assert!(code != 0 && err.contains("not one of this session's own handovers"), "{code} {err}");
    // a missing file, and no session in the environment
    let (code, _, err) = e.done(&e.repo.join("nope.md"), Some("primary"));
    assert!(code != 0 && err.contains("is not a file"), "{err}");
    let mut c = e.cmd(&["handovers", "done", h.to_str().unwrap(), "--role", "primary"], Break::None);
    c.current_dir(&e.repo);
    let (code, _, err) = e.run(c, "");
    assert!(code != 0 && err.contains("no session"), "{err}");
    assert!(e.done_record().is_none(), "a refused signal recorded something");
}

#[test]
fn the_stop_check_carries_the_engines_role_to_the_request_and_the_new_context() {
    let e = Env::on("done-role", Surface::ChatPrimary);
    let (code, out, err) = e.done(&e.own_handover(), Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    e.stop(Break::None);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).unwrap()).unwrap();
    assert_eq!(req["role"].as_str(), Some("primary"), "{req}");
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{:?}", e.sends());
    let marker: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.rot_dir().join(format!("marker-{ID}.json"))).unwrap()).unwrap();
    assert_eq!(marker["role"].as_str(), Some("primary"));
    assert!(e.prompts().iter().any(|p| p.contains("You are the primary. Continue from the handover at /")), "{:?}", e.prompts());
}

#[test]
fn the_order_tells_the_session_to_run_the_done_command_last() {
    let e = Env::on("done-order", Surface::ChatPrimary);
    // no handover of the session yet and the latch not fired: the Stop side gives the order
    std::fs::remove_file(e.home().join(format!(".anti-hall/auto-handover/{SID}.json"))).ok();
    let out = e.stop_tasks(Break::None, false, None);
    // the visible message points at the details file, which holds the whole order
    let details = std::fs::read_to_string(e.home().join(format!(".anti-hall/block-details/auto-handover-{SID}.md"))).unwrap_or_default();
    assert!(details.contains("handovers done /") && details.contains("HANDOVER-2.md --role primary") && details.contains("do nothing else"), "{out} {details}");
}

// ---- the handover in a submodule or nested repository of the workspace (GH #1442) ----

#[test]
fn a_handover_saved_in_a_nested_repository_of_the_workspace_still_gets_its_clear() {
    let e = Env::on("nested", Surface::ChatPrimary);
    let h = e.own_handover();
    let rel = h.strip_prefix(&e.repo).unwrap().to_path_buf();
    // moved into a nested repository below the workspace; the root folder holds nothing of the session
    let nested = e.repo.join("sub/inner");
    std::fs::create_dir_all(nested.join(rel.parent().unwrap())).unwrap();
    std::fs::rename(&h, nested.join(&rel)).unwrap();
    // a skipped folder and another session's folder hold decoys that must never count
    let decoy = e.repo.join(format!("node_modules/x/.anti-hall/handovers/2026-01-01/{SID}/HANDOVER.md"));
    std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
    std::fs::write(&decoy, "# nothing\n").unwrap();
    e.stop(Break::None);
    let req: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("no request for a handover in a nested repository")).unwrap();
    let got = std::fs::canonicalize(req["handover"].as_str().unwrap()).unwrap();
    assert_eq!(got, std::fs::canonicalize(nested.join(&rel)).unwrap(), "{req}");
}

#[test]
fn a_handover_of_another_session_or_outside_the_workspace_is_never_found() {
    let e = Env::on("nested-no", Surface::ChatPrimary);
    let h = e.own_handover();
    let rel = h.strip_prefix(&e.repo).unwrap().to_path_buf();
    let other = e.repo.join("sub").join(rel.parent().unwrap().parent().unwrap()).join("other-session");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(&h, other.join("HANDOVER.md")).unwrap();
    let outside = e.dir.join("elsewhere").join(&rel);
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::copy(&h, &outside).unwrap();
    std::fs::remove_file(&h).unwrap();
    e.stop(Break::None);
    assert!(!e.request_path().exists(), "a handover that is not the session's own in its workspace was used");
}

// ---- the idle recheck (a chat a Stop check left stuck, GH #1442) ----

impl Env {
    fn recheck_path(&self) -> PathBuf {
        self.rot_dir().join(format!("recheck-{ID}.json"))
    }

    fn ledger_count(&self, outcome: &str) -> usize {
        std::fs::read_to_string(self.rot_dir().join("ledger.ndjson"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains(&format!("\"outcome\":\"{outcome}\"")))
            .count()
    }

    /// The transcript as it was `ms` ago (a chat that has been quiet since).
    fn age_transcript(&self, ms: u64) {
        let f = std::fs::OpenOptions::new().write(true).open(self.dir.join("tr.jsonl")).unwrap();
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_millis(ms)).unwrap();
    }

    /// The Stop of a session whose handover is not there yet (it declines and leaves its recheck record), then the handover is saved
    /// without a done signal: the stuck chat. Returns the handover.
    fn declined_then_saved(&self) -> PathBuf {
        let h = self.own_handover();
        let body = std::fs::read(&h).unwrap();
        std::fs::remove_file(&h).unwrap();
        self.stop(Break::None);
        assert!(!self.request_path().exists(), "a Stop with no handover asked for a clear");
        let rec: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(self.recheck_path()).expect("the declined Stop left no recheck record")).unwrap();
        assert_eq!((rec["chatId"].as_str(), rec["sessionId"].as_str(), rec["reason"].as_str()), (Some(ID), Some(SID), Some("stale")), "{rec}");
        std::fs::write(&h, body).unwrap();
        h
    }

    fn quiet_orca(&self, state: &str) {
        let bin = self.dir.join("tmp/orca");
        let text = std::fs::read_to_string(&bin).unwrap().replace("\"state\":\"done\"", &format!("\"state\":\"{state}\""));
        std::fs::write(bin, text).unwrap();
    }
}

#[test]
fn a_chat_a_stop_declined_is_cleared_once_its_handover_is_saved_even_without_the_done_signal() {
    let e = Env::on("recheck-forgot", Surface::ChatPrimary);
    e.declined_then_saved();
    e.age_transcript(600_000);
    // the first look asks for the clear (the request is due after the delay), a second look at once does nothing more
    e.job(Break::None);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("the idle recheck wrote no request")).unwrap();
    assert!(req["handover"].as_str().unwrap().ends_with("HANDOVER.md") && req["sessionId"] == SID, "{req}");
    assert_eq!((e.ledger_count("rechecked"), e.sends().len()), (1, 0));
    // the normal path sends the one clear and resumes the chat
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{:?}", e.sends());
    assert!(e.prompts().iter().any(|p| p.contains("Continue from the handover at /")), "{:?}", e.prompts());
    e.job(Break::None);
    e.job(Break::None);
    assert_eq!((e.sends().len(), e.ledger_count("rechecked")), (1, 1), "a handover was cleared twice");
}

#[test]
fn the_idle_recheck_takes_the_handover_the_done_signal_recorded_first() {
    let e = Env::on("recheck-done", Surface::ChatPrimary);
    let h = e.declined_then_saved();
    // saved 90 s ago: inside the order (fired 120 s ago) and past the quiet time
    let f = std::fs::OpenOptions::new().write(true).open(&h).unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(90)).unwrap();
    drop(f);
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    e.age_transcript(600_000);
    e.job(Break::None);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).unwrap()).unwrap();
    assert_eq!(
        (req["role"].as_str(), req["handover"].as_str().map(|p| std::fs::canonicalize(p).unwrap())),
        (Some("primary"), Some(std::fs::canonicalize(&h).unwrap())),
        "{req}"
    );
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1);
}

#[test]
fn the_idle_recheck_finds_a_handover_in_a_nested_repository_too() {
    let e = Env::on("recheck-nested", Surface::ChatPrimary);
    let h = e.declined_then_saved();
    let rel = h.strip_prefix(&e.repo).unwrap().to_path_buf();
    let nested = e.repo.join("sub/inner").join(&rel);
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    std::fs::rename(&h, &nested).unwrap();
    e.age_transcript(600_000);
    e.job(Break::None);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("no request for a nested handover")).unwrap();
    assert_eq!(std::fs::canonicalize(req["handover"].as_str().unwrap()).unwrap(), std::fs::canonicalize(&nested).unwrap(), "{req}");
}

#[test]
fn the_idle_recheck_asks_for_nothing_of_a_busy_chat_a_moved_session_an_old_record_or_a_switched_off_one() {
    let nothing = |e: &Env, what: &str| {
        e.job(Break::None);
        assert!(!e.request_path().exists() && e.sends().is_empty(), "{what}: the recheck asked for a clear");
    };
    // a chat that is working
    let e = Env::on("recheck-busy", Surface::ChatPrimary);
    e.declined_then_saved();
    e.age_transcript(600_000);
    e.quiet_orca("working");
    nothing(&e, "busy chat");
    // not quiet long enough (the transcript changed a moment ago)
    let e = Env::on("recheck-fresh", Surface::ChatPrimary);
    e.declined_then_saved();
    nothing(&e, "chat that is not yet quiet");
    // the session ran a turn since: its own Stop decides again
    let e = Env::on("recheck-turn", Surface::ChatPrimary);
    e.declined_then_saved();
    let f = std::fs::OpenOptions::new().write(true).open(e.dir.join("tr.jsonl")).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(120)).unwrap();
    nothing(&e, "session that ran a turn");
    // a record older than auto_rotate.recheck_max_age_ms
    let e = Env::on("recheck-aged", Surface::ChatPrimary);
    e.declined_then_saved();
    e.age_transcript(600_000);
    let mut rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.recheck_path()).unwrap()).unwrap();
    rec["writtenAt"] = (now_ms() - 7 * 3_600_000).into();
    std::fs::write(e.recheck_path(), rec.to_string()).unwrap();
    nothing(&e, "aged record");
    // the switch off
    let e = Env::on("recheck-off", Surface::ChatPrimary);
    e.declined_then_saved();
    e.age_transcript(600_000);
    std::fs::write(e.home().join(".anti-hall/settings.json"), serde_json::json!({"autoRotate": {"enabled": true, "idleRecheck": false}, "autoHandover": {"pct": 73}, "context": {"verifyFirstSession": false, "verifyFirstOrchestration": false}}).to_string()).unwrap();
    nothing(&e, "switched-off recheck");
    // no handover at all: nothing to clear from
    let e = Env::on("recheck-none", Surface::ChatPrimary);
    std::fs::remove_file(e.own_handover()).unwrap();
    e.stop(Break::None);
    e.age_transcript(600_000);
    nothing(&e, "session with no handover");
}

#[test]
fn a_handover_that_work_overtook_stays_declined_by_the_idle_recheck() {
    let e = Env::on("recheck-overtaken", Surface::ChatPrimary);
    // work after the handover, as the Stop check sees it
    let ts = ah_engine::checks::agent_scan::iso_utc((now_ms() + 3_600_000) as f64);
    let input = serde_json::json!({"file_path": e.repo.join("b.js"), "content": "work after the handover"});
    let line = serde_json::json!({"type": "assistant", "timestamp": ts, "message": {"content": [{"type": "tool_use", "id": "tu_9", "name": "Write", "input": input}]}}).to_string();
    let mut t = std::fs::OpenOptions::new().append(true).open(e.dir.join("tr.jsonl")).unwrap();
    writeln!(t, "{line}").unwrap();
    drop(t);
    e.stop(Break::None);
    assert!(!e.request_path().exists() && e.recheck_path().exists());
    e.age_transcript(600_000);
    e.job(Break::None);
    assert!(!e.request_path().exists() && e.sends().is_empty(), "an overtaken handover was used by the recheck");
}

/// Past the hard stop a session may still run the handover's done command, as that command alone (GH #1442).
#[test]
fn a_session_past_its_hard_stop_may_run_the_done_command_alone() {
    let e = Env::on("hard-done", Surface::ChatPrimary);
    e.unfire();
    e.ctx(190_000);
    let (code, out) = e.pretool("WebSearch", serde_json::json!({"query": "x"})); // the order fires first
    assert!(code == 0 || code == 2, "{code} {out}");
    let refused = |c: &str| {
        let (code, out) = e.pretool("Bash", serde_json::json!({ "command": c }));
        code == 2 && out.contains(HARD)
    };
    let bin = format!("{}/.anti-hall/ah-engine/bin/ah-engine", e.home().display());
    let done = format!("{bin} handovers done {} --role primary", e.own_handover().display());
    assert!(!refused(&done), "the done command was refused past the hard stop");
    for c in [
        format!("{done}; ls"),
        format!("{done} && rm a"),
        format!("{done} | cat"),
        format!("{done} > {}/a.js", e.repo.display()),
        format!("{bin} handovers index"),
    ] {
        assert!(refused(&c), "{c}");
    }
    assert!(e.pretool("WebSearch", serde_json::json!({"query": "x"})).0 == 2, "the done command opens nothing else");
    e.assert_no_script_error();
}

// ---- review findings (T-384): what the job and the Stop check must refuse ----

fn age_file(f: &Path, secs: u64) {
    std::fs::OpenOptions::new().write(true).open(f).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs)).unwrap();
}

/// A newer complete handover of the session beats the one its done signal recorded earlier.
#[test]
fn a_newer_complete_handover_beats_the_one_the_done_signal_recorded() {
    let e = Env::on("recheck-newer", Surface::ChatPrimary);
    let h = e.declined_then_saved();
    age_file(&h, 90);
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    let newer = h.with_file_name("HANDOVER-2.md");
    std::fs::copy(&h, &newer).unwrap();
    age_file(&newer, 30);
    e.age_transcript(600_000);
    e.job(Break::None);
    let req: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.request_path()).expect("no request")).unwrap();
    assert_eq!(std::fs::canonicalize(req["handover"].as_str().unwrap()).unwrap(), std::fs::canonicalize(&newer).unwrap(), "{req}");
}

/// A HANDOVER.md that is a link to another session's complete file is not this session's handover.
#[test]
fn a_handover_that_is_a_link_to_another_sessions_file_is_never_used() {
    let e = Env::on("recheck-link", Surface::ChatPrimary);
    let h = e.declined_then_saved();
    let other = h.parent().unwrap().parent().unwrap().join("other-session/HANDOVER.md");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(&h, &other).unwrap();
    age_file(&other, 90);
    std::fs::remove_file(&h).unwrap();
    std::os::unix::fs::symlink(&other, &h).unwrap();
    e.age_transcript(600_000);
    e.job(Break::None);
    assert!(!e.request_path().exists() && e.sends().is_empty(), "a link to another session's handover was cleared from");
}

/// Past the hard stop only work KNOWN to have followed the handover may pass it; an unreadable transcript leaves that unknown.
#[test]
fn an_unreadable_transcript_past_the_hard_stop_waits_in_the_idle_recheck() {
    let e = Env::on("recheck-unknown", Surface::ChatPrimary);
    e.declined_then_saved();
    let mut rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.recheck_path()).unwrap()).unwrap();
    rec["pastHard"] = true.into();
    std::fs::write(e.recheck_path(), rec.to_string()).unwrap();
    std::fs::remove_file(e.dir.join("tr.jsonl")).unwrap();
    e.job(Break::None);
    assert!(!e.request_path().exists() && e.sends().is_empty(), "an unknown freshness passed the hard stop");
}

/// `handovers recheck` is the job's own call: typed by anyone it refuses and writes nothing.
#[test]
fn the_recheck_verb_refuses_every_caller_but_the_job() {
    let e = Env::on("recheck-verb", Surface::ChatPrimary);
    e.declined_then_saved();
    e.age_transcript(600_000);
    let mut c = e.cmd(&["handovers", "recheck", ID], Break::None);
    c.current_dir(&e.repo);
    let (code, out, err) = e.run(c, "");
    assert_ne!(code, 0, "{out} {err}");
    assert!(!e.request_path().exists(), "the command line wrote a request");
}

/// A handover that is cut short just before the send is never sent from.
#[test]
fn a_handover_cut_short_after_the_request_is_never_sent() {
    let e = Env::new("cut-short", Break::None);
    e.stop(Break::None);
    assert!(e.request_path().is_file());
    std::fs::write(e.own_handover(), "# handover\n## Next action\nx").unwrap();
    e.job(Break::None);
    assert!(e.sends().is_empty(), "{:?}", e.sends());
}

/// A recheck record with no order time starts no job and no child process.
#[test]
fn a_recheck_record_without_the_order_time_is_not_looked_at() {
    let e = Env::on("recheck-no-order", Surface::ChatPrimary);
    e.declined_then_saved();
    let mut rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.recheck_path()).unwrap()).unwrap();
    rec.as_object_mut().unwrap().remove("orderedAt");
    std::fs::write(e.recheck_path(), rec.to_string()).unwrap();
    e.age_transcript(600_000);
    e.job(Break::None);
    assert!(!e.request_path().exists(), "a record without orderedAt was acted on");
}

/// A handover accepted in a nested repository is the one the new context gets, and the marker is used.
#[test]
fn a_nested_handover_the_clear_accepted_is_resumed_from() {
    let e = Env::new("nested-resume", Break::None);
    let h = e.own_handover();
    let rel = h.strip_prefix(&e.repo).unwrap().to_path_buf();
    let nested = e.repo.join("sub/inner").join(&rel);
    let root = e.repo.join(".anti-hall/handovers");
    let sub = e.repo.join("sub/inner/.anti-hall");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::rename(&root, sub.join("handovers")).unwrap();
    assert!(nested.is_file());
    e.stop(Break::None);
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1);
    assert!(!root.exists());
    let marker_path = e.rot_dir().join(format!("marker-{ID}.json"));
    let ids: Vec<String> = ah_engine::dispatch::table::entries("claude", "SessionStart").into_iter().map(|x| x.id).collect();
    let m: serde_json::Map<String, serde_json::Value> = ids.iter().map(|id| (id.clone(), "true".into())).collect();
    let map = e.dir.join("ss-map.json");
    std::fs::write(&map, serde_json::json!({ "SessionStart": m }).to_string()).unwrap();
    let p = serde_json::json!({"session_id": "sess-NEW", "hook_event_name": "SessionStart", "source": "clear", "cwd": e.repo}).to_string();
    let (code, out, err) = e.run(e.cmd(&["hook", "--event", "SessionStart", "--fallback-map", map.to_str().unwrap()], Break::None), &p);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("sub/inner"), "the nested handover is not injected: {out}");
    let after: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&marker_path).unwrap()).unwrap();
    assert!(after["consumedAt"].is_number(), "the marker stayed unconsumed: {after}");
}

#[test]
fn monitors_before_an_agent_do_not_hide_it_from_the_idle_recheck() {
    let e = Env::on("recheck-monitors", Surface::ChatPrimary);
    let h = e.own_handover();
    let saved = e.dir.join("saved.md");
    std::fs::rename(&h, &saved).unwrap();
    let max = ah_engine::defaults::num("auto_rotate.recheck_tasks_max");
    let mut tasks: Vec<_> = (0..max).map(|i| serde_json::json!({"id": format!("watch{i}"), "type": "monitor"})).collect();
    tasks.push(serde_json::json!({"id": "worker", "type": "subagent"}));
    e.stop_tasks(Break::None, false, Some(tasks.into()));
    let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.recheck_path()).unwrap()).unwrap();
    assert_eq!(rec["tasks"][0]["id"], "worker");
    std::fs::rename(saved, h).unwrap();
    e.age_transcript(600_000);
    e.job(Break::None);
    assert!(!e.request_path().exists());
}

// An Orca Codex chat has a chat id but neither the structured flag nor a shell thread variable.
impl Env {
    fn rollout(&self, sid: &str, origin: &str, source: serde_json::Value, used: u64) -> PathBuf {
        self.rollout_window(sid, origin, source, used, 237_500)
    }

    fn rollout_window(&self, sid: &str, origin: &str, source: serde_json::Value, used: u64, window: u64) -> PathBuf {
        let path = self.dir.join(format!("rollout-{sid}.jsonl"));
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":sid,"source":source,"originator":origin,"cwd":self.repo}});
        let usage = serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":used},"total_token_usage":{"total_tokens":9999999},"model_context_window":window}}});
        std::fs::write(&path, format!("{meta}\n{usage}\n")).unwrap();
        path
    }

    fn codex_hook(&self, event: &str, sid: &str, rollout: &Path, fields: serde_json::Value) -> String {
        self.codex_result(event, sid, rollout, fields, 0)
    }

    fn codex_result(&self, event: &str, sid: &str, rollout: &Path, fields: serde_json::Value, expected: i32) -> String {
        let mut p =
            serde_json::json!({"session_id":sid,"hook_event_name":event,"cwd":self.repo,"transcript_path":rollout,"source":"startup","prompt":"continue"});
        p.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        let mut c = self.cmd(&["hook", "--host", "codex", "--event", event], Break::None);
        c.env_remove("ORCA_STRUCTURED_SESSION");
        let (code, out, err) = self.run(c, &p.to_string());
        assert_eq!(code, expected, "{out} {err}");
        self.assert_no_script_error();
        out + &err + &walk(&self.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>()
    }
}

#[test]
fn orca_codex_large_rollout_proof_requests_rotation() {
    let e = Env::on("cx-large-rollout", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 180_000);
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    let block = format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"noise\",\"output\":\"{}\"}}}}\n", "x".repeat(32 * 1024)).repeat(32);
    for _ in 0..50 {
        file.write_all(block.as_bytes()).unwrap();
    }
    let usage = serde_json::json!({"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":180_000},"model_context_window":237_500}}});
    writeln!(file, "{usage}").unwrap();
    drop(file);
    assert!(std::fs::metadata(&path).unwrap().len() > 50 * 1024 * 1024);
    let out = e.codex_hook("Stop", SID, &path, serde_json::json!({}));
    assert!(e.request_path().exists(), "the large rollout did not request rotation: {out}");
}

#[test]
fn orca_codex_uses_its_window_and_records_the_ordered_thread_without_shell_thread_env() {
    let e = Env::on("cx-order", Surface::ChatPrimary);
    e.unfire();
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 150_000);
    e.codex_hook("UserPromptSubmit", SID, &path, serde_json::json!({}));
    assert!(!e.request_path().exists());
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 180_000);
    let out = e.codex_hook("UserPromptSubmit", SID, &path, serde_json::json!({}));
    assert!(out.contains("anti-hall-handover") && out.contains("handovers done") && out.contains("interrupt_agent"), "{out}");
    let h = e.own_handover();
    std::fs::write(&h, std::fs::read(&h).unwrap()).unwrap();
    let mut c = e.cmd(&["handovers", "done", h.to_str().unwrap(), "--role", "primary"], Break::None);
    c.env_remove("ORCA_STRUCTURED_SESSION").current_dir(&e.repo);
    let (code, out, err) = e.run(c, "");
    assert_eq!(code, 0, "{out} {err}");
    let done = e.done_record().unwrap();
    assert_eq!(done["chatId"], ID);
    assert_eq!(done["transcript"], path.to_str().unwrap());
    e.codex_hook("Stop", SID, &path, serde_json::json!({}));
    assert!(e.request_path().exists());
    e.job(Break::None);
    assert_eq!((e.sends().len(), e.prompts().len()), (1, 1));
}

#[test]
fn codex_helpers_exec_and_terminals_cannot_request_or_cancel_an_orca_clear() {
    let e = Env::on("cx-negative", Surface::ChatPrimary);
    let foreign = || {
        for (client, source) in
            [("codex_exec", "exec".into()), ("codex_cli_rs", "cli".into()), ("orca_desktop", serde_json::json!({"subagent":{"thread_spawn":{}}}))]
        {
            let path = e.rollout(SID, client, source, 180_000);
            e.codex_hook("Stop", SID, &path, serde_json::json!({}));
        }
        let path = e.rollout("different", "orca_desktop", "vscode".into(), 180_000);
        e.codex_hook("Stop", SID, &path, serde_json::json!({}));
    };
    foreign();
    assert!(!e.request_path().exists() && !e.recheck_path().exists());
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 180_000);
    e.codex_hook("Stop", SID, &path, serde_json::json!({}));
    let pending = std::fs::read(e.request_path()).unwrap();
    foreign();
    assert_eq!(pending, std::fs::read(e.request_path()).unwrap());
}

#[test]
fn orca_codex_idle_recheck_and_only_a_replacement_lead_resumes() {
    let e = Env::on("cx-recheck", Surface::OrcaChild);
    std::fs::write(e.home().join(".anti-hall/settings.json"), r#"{"autoRotate":{"enabled":true},"autoHandover":{"pct":93,"workspaceMaxTokens":150000}}"#)
        .unwrap();
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 160_000);
    let h = e.own_handover();
    let body = std::fs::read(&h).unwrap();
    std::fs::remove_file(&h).unwrap();
    e.codex_hook("Stop", SID, &path, serde_json::json!({}));
    assert!(!e.request_path().exists(), "unexpected request");
    assert!(e.recheck_path().exists(), "no recheck {:?}", walk(&e.rot_dir()));
    std::fs::write(&h, body).unwrap();
    std::fs::File::open(&path).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(600)).unwrap();
    e.job(Break::None);
    assert_eq!(e.ledger_count("rechecked"), 1);
    e.job(Break::None);
    assert_eq!((e.sends().len(), e.prompts().len()), (1, 1));
    assert!(e.prompts()[0].contains("sub-orchestrator") && e.prompts()[0].contains("HANDOVER.md"), "{:?}", e.prompts());
    e.quiet_orca("working");
    e.job(Break::None);
    assert_eq!(e.ledger_count("resumed"), 0);
    let marker = e.rot_dir().join(format!("marker-{ID}.json"));
    let before = std::fs::read(&marker).unwrap();
    e.codex_hook("SessionStart", SID, &path, serde_json::json!({}));
    let helper = e.rollout("side", "codex_exec", "exec".into(), 0);
    e.codex_hook("SessionStart", "side", &helper, serde_json::json!({}));
    assert_eq!(before, std::fs::read(&marker).unwrap());
    let db = rusqlite::Connection::open(e.runtime.dir.join("agent-session-domain.db")).unwrap();
    db.execute("UPDATE agent_session_records SET adopted_native_id='new-thread' WHERE session_id=?1", [ID]).unwrap();
    let new = e.rollout("new-thread", "orca_desktop", "vscode".into(), 0);
    let out = e.codex_hook("SessionStart", "new-thread", &new, serde_json::json!({}));
    assert!(out.contains("HANDOVER.md"), "{out}");
    let m: serde_json::Value = serde_json::from_slice(&std::fs::read(marker).unwrap()).unwrap();
    assert!(m["consumedAt"].is_number(), "{m}");
    e.job(Break::None);
    assert_eq!((e.ledger_count("resumed"), e.prompts().len()), (1, 1));
}

#[test]
fn orca_codex_order_precedes_the_configured_compaction_with_the_shipped_gap() {
    for limit in [200_000_u64, 180_000] {
        let e = Env::on(&format!("cx-limit-{limit}"), Surface::ChatPrimary);
        e.unfire();
        std::fs::create_dir_all(e.home().join(".codex")).unwrap();
        std::fs::write(e.home().join(".codex/config.toml"), format!("model_auto_compact_token_limit = {limit}\n")).unwrap();
        std::fs::write(e.home().join(".anti-hall/settings.json"), r#"{"autoRotate":{"enabled":true},"autoHandover":{"pct":93}}"#).unwrap();
        let point = limit - ah_engine::defaults::num("ctxbudget.handover_gap_tokens");
        assert!(point < limit && limit < 237_500 * 93 / 100);
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), point - 1);
        e.codex_hook("UserPromptSubmit", SID, &path, serde_json::json!({}));
        assert!(!e.home().join(format!(".anti-hall/auto-rotate/codex-order-{ID}.json")).exists());
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), point);
        let out = e.codex_hook("UserPromptSubmit", SID, &path, serde_json::json!({}));
        assert!(out.contains("handovers done"), "{point} {out}");
    }
}

#[test]
fn orca_codex_refuses_to_clear_after_orca_has_adopted_another_thread() {
    let e = Env::on("cx-wrong-native", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 180_000);
    e.codex_hook("Stop", SID, &path, serde_json::json!({}));
    assert!(e.request_path().exists());
    let db = rusqlite::Connection::open(e.runtime.dir.join("agent-session-domain.db")).unwrap();
    db.execute("UPDATE agent_session_records SET adopted_native_id='foreign' WHERE session_id=?1", [ID]).unwrap();
    e.job(Break::None);
    assert!(e.sends().is_empty() && e.prompts().is_empty());
}

#[test]
fn orca_codex_clear_accepts_only_the_closing_event_of_the_snapshot_turn() {
    for (name, completion, extra, clears) in [("closing", "turn", false, true), ("foreign", "other", false, false), ("extra", "turn", true, false)] {
        let e = Env::on(name, Surface::ChatPrimary);
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), 180_000);
        append_codex(&path, &[serde_json::json!({"type":"task_started","turn_id":"turn"})]);
        e.codex_hook("Stop", SID, &path, serde_json::json!({}));
        assert!(e.request_path().exists());
        append_codex(&path, &[serde_json::json!({"type":"task_complete","turn_id":completion})]);
        if extra {
            append_codex(&path, &[serde_json::json!({"type":"task_started","turn_id":"next"})]);
        }
        e.job(Break::None);
        assert_eq!(!e.sends().is_empty(), clears, "{name}");
    }
}

#[test]
fn orca_codex_usage_is_local_to_the_account_and_window() {
    let e = Env::on("cx-usage", Surface::ChatPrimary);
    e.unfire();
    for (id, age, reset, expected) in [("other", 0, 3600, false), ("codex", 86400000, 3600, false), ("codex", 0, -60, false), ("codex", 0, 3600, true)] {
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), 10);
        let now = now_ms();
        let ts = ah_engine::checks::agent_scan::iso_utc((now - age) as f64);
        let row = serde_json::json!({"timestamp":ts,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":id,"secondary":{"used_percent":97,"resets_at":now as i64/1000+reset}}}});
        writeln!(std::fs::OpenOptions::new().append(true).open(&path).unwrap(), "{row}").unwrap();
        let out = e.codex_hook("UserPromptSubmit", SID, &path, serde_json::json!({}));
        assert_eq!(out.contains("Conserve Codex usage"), expected, "{out}");
    }
}

#[test]
fn orca_codex_worker_may_not_use_a_parent_sender() {
    let e = Env::on("cx-mail", Surface::ChatPrimary);
    e.unfire();
    for (client, source, worker) in
        [("codex_exec", "exec".into(), true), ("orca_desktop", serde_json::json!({"subagent":{}}), true), ("orca_desktop", "vscode".into(), false)]
    {
        let path = e.rollout(SID, client, source, 1000);
        let fields = serde_json::json!({"tool_name":"Bash","turn_id":"turn","tool_input":{"command":"env orca orchestration send --to orca_session_id:test --body hello"}});
        let out = e.codex_result("PreToolUse", SID, &path, fields, if worker { 2 } else { 0 });
        assert_eq!(out.lines().next().unwrap_or("").contains("inherited an Orca chat sender"), worker, "{out}");
    }
}

#[test]
fn orca_codex_mid_turn_handover_uses_live_rollout() {
    let e = Env::on("cx-mid", Surface::ChatPrimary);
    e.unfire();
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 180_000);
    let out = e.codex_result("PreToolUse", SID, &path, serde_json::json!({"tool_name":"Bash","turn_id":"turn","tool_input":{"command":"echo work"}}), 2);
    assert!(out.contains("anti-hall-handover") && out.contains("handovers done"), "{out}");
}

// Redacted 0.177.3 rows. Activity ids, timestamps, commands and file names are local fixtures.
fn append_codex(path: &Path, rows: &[serde_json::Value]) {
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for payload in rows {
        let ts = ah_engine::checks::agent_scan::iso_utc((now_ms() + 10) as f64);
        let kind = match payload["type"].as_str() {
            Some("item_completed" | "task_started" | "task_complete" | "turn_aborted") => "event_msg",
            _ => "response_item",
        };
        writeln!(file, "{}", serde_json::json!({"type":kind,"timestamp":ts,"payload":payload})).unwrap();
    }
}

#[test]
fn orca_codex_stops_rollout_helpers_before_the_clear() {
    use serde_json::json;
    let e = Env::on("cx-helper", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 220_000);
    let id = "11111111-2222-3333-4444-555555555555";
    let child = e.rollout(id, "orca_desktop", json!({"subagent":{"thread_spawn":{"parent_thread_id":SID}}}), 0);
    let start = json!({"type":"task_started","turn_id":"helper-turn","model_context_window":237500});
    let end = json!({"type":"task_complete","turn_id":"helper-turn","last_agent_message":null});
    append_codex(&child, &[start.clone(), end.clone(), start.clone()]);
    let activity = |kind| {
        json!({"type":"item_completed","thread_id":SID,"turn_id":"t","item":{
        "type":"SubAgentActivity","id":"item","kind":kind,"agent_thread_id":id,"agent_path":"/root/x"}})
    };
    append_codex(
        &path,
        &[
            json!({"type":"function_call","name":"spawn_agent","call_id":"a","arguments":"{}"}),
            activity("started"),
            json!({"type":"function_call_output","call_id":"a","output":r#"{"task_name":"/root/x"}"#}),
            activity("completed"),
            json!({"type":"function_call","name":"followup_task","call_id":"b","arguments":r#"{"target":"/root/x"}"#}),
            activity("interacted"),
        ],
    );
    let out = e.codex_hook("Stop", SID, &path, json!({"background_tasks":[]}));
    assert!(!e.request_path().exists() && out.contains(id) && out.contains("interrupt_agent"), "{out}");
    e.codex_hook("Stop", SID, &path, json!({}));
    assert!(!e.request_path().exists());
    e.codex_hook("PreToolUse", SID, &path, json!({"tool_name":"interrupt_agent","turn_id":"turn","tool_input":{"target":"/root/x"}}));
    append_codex(&path, &[activity("interrupted")]);
    append_codex(&child, &[json!({"type":"turn_aborted","turn_id":"helper-turn","reason":"interrupted"})]);
    e.codex_hook("Stop", SID, &path, json!({}));
    assert!(e.request_path().exists());
    append_codex(&child, &[start]);
    e.job(Break::None);
    assert!(e.sends().is_empty());
}

// Completed MCP item from a rollout with identifying values and tool contents removed.
fn codex_mcp_item(read_only: bool) -> serde_json::Value {
    serde_json::json!({
        "type":"McpToolCall", "id":"a", "server":"server", "tool":"tool", "arguments":{},
        "connectorId":"connector", "linkId":"link", "appName":"app", "actionName":"action",
        "readOnlyHint":read_only, "status":"completed", "duration":{"secs":0,"nanos":1},
        "result":{"content":[],"structuredContent":{},"isError":false}
    })
}

#[test]
fn orca_codex_requires_fresh_completed_activity_even_past_the_hard_stop() {
    use serde_json::json;
    let shell = |cmd| json!({"type":"CommandExecution","command":["/bin/zsh","-lc",cmd],"cwd":"/project","status":"completed","exit_code":0});
    let change = |file: &str| json!({"type":"FileChange","changes":{(file):{"type":"update","unified_diff":"","move_path":null}},"status":"completed"});
    for (name, item, safe) in [
        ("read", shell("cat src/lib.rs"), true),
        ("command", shell("echo after > src/lib.rs"), false),
        ("edit", change("/project/src/lib.rs"), false),
        ("note", change(&format!("/project/.anti-hall/handovers/2026-12-13/{SID}/HANDOVER.md")), true),
        ("mutating", codex_mcp_item(false), false),
        ("bad", json!({"type":"CommandExecution"}), false),
    ] {
        let e = Env::on(&format!("cx-{name}"), Surface::ChatPrimary);
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), 225_000);
        append_codex(
            &path,
            &[
                json!({"type":"custom_tool_call","name":"exec","call_id":"a","input":"..."}),
                json!({"type":"item_completed","thread_id":SID,"turn_id":"t","item":item}),
                json!({"type":"custom_tool_call_output","call_id":"a","output":"..."}),
            ],
        );
        let out = e.codex_hook("Stop", SID, &path, json!({}));
        assert_eq!(e.request_path().exists(), safe, "{name} {out}");
        if !safe {
            assert!(out.contains("Automatic clear paused"), "{name} {out}");
            assert!(!e.codex_hook("Stop", SID, &path, json!({})).contains("Automatic clear paused"));
        }
    }
}

#[test]
fn orca_codex_allows_only_own_handover_patch_at_hard_stop() {
    use serde_json::json;
    let e = Env::on("cx-exec", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 230_000);
    let patch = |file: &str| format!("*** Begin Patch\n*** Add File: {file}\n+note\n*** End Patch");
    let own = patch(e.own_handover().to_str().unwrap());
    let wrapper = |s: &str| format!("text(await tools.apply_patch({}))", json!(s));
    let done = format!("{}/.anti-hall/ah-engine/bin/ah-engine handovers done {} --role primary", e.home().display(), e.own_handover().display());
    let shell = |s: &str| format!("text(await tools.exec_command({{cmd:{}}}))", json!(s));
    for (tool, input, code) in [
        ("apply_patch", json!({"command":own}), 0),
        ("exec", json!({"input":wrapper(&own)}), 0),
        ("exec", json!({"input":format!("text(await tools.apply_patch(\x60{own}\x60));")}), 0),
        ("exec", json!({"input":format!("text(await tools.apply_patch(String.raw\x60{own}\x60))")}), 0),
        ("exec", json!({"input":format!("text(await tools.apply_patch(\x60{}\x60))", own.replace("note", "\\\x60next\\\x60"))}), 0),
        ("exec", json!({"input":format!("text(await tools.apply_patch(\x60{}\x60))", own.replace("note", "\x24{other}"))}), 2),
        ("exec", json!({"input":shell(&done)}), 0),
        ("Bash", json!({"command":done}), 0),
        ("Bash", json!({"command":format!("{done}; ls")}), 2),
        ("Bash", json!({"command":done.replace(SID, "foreign")}), 2),
        ("interrupt_agent", json!({"target":"/root/x"}), 0),
        ("collaborationinterrupt_agent", json!({"target":"/root/x"}), 0),
        ("collaboration.interrupt_agent", json!({"target":"/root/x"}), 0),
        ("exec", json!({"input":shell(&format!("{done}; ls"))}), 2),
        ("exec", json!({"input":format!("{}; text(1)",shell(&done))}), 2),
        ("exec", json!({"input":shell("git status")}), 2),
        ("exec", json!({"input":wrapper(&patch(".anti-hall/progress/x.md"))}), 2),
        ("apply_patch", json!({"command":patch(&format!("/elsewhere/.anti-hall/handovers/2026-01-01/{SID}/HANDOVER.md"))}), 2),
        ("exec", json!({"input":wrapper(&patch(".anti-hall/handovers/2026-12-13/other/HANDOVER.md"))}), 2),
        ("exec", json!({"input":wrapper(&patch("src/lib.rs"))}), 2),
        ("exec", json!({"input":format!("{}; await tools.exec_command({{}})",wrapper(&own))}), 2),
    ] {
        e.codex_result("PreToolUse", SID, &path, json!({"tool_name":tool,"turn_id":"t","tool_input":input}), code);
    }
}

#[test]
fn orca_codex_hard_stop_allows_the_whole_own_handover_through_a_checkout_alias() {
    use serde_json::json;
    let e = Env::on("cx-notes", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 230_000);
    let alias = e.dir.join("alias");
    std::os::unix::fs::symlink(&e.repo, &alias).unwrap();
    let main = e.own_handover();
    let notes = alias.join(main.parent().unwrap().strip_prefix(&e.repo).unwrap());
    let index = notes.parent().unwrap().parent().unwrap().join("INDEX.md");
    std::os::unix::fs::symlink(&e.dir, notes.join("outside")).unwrap();
    let files = ["HANDOVER.md", "state.md", "decisions.md", "trials.md", "knowledge.md"].map(|name| notes.join(name));
    let patch = |paths: &[PathBuf]| {
        let body: String = paths.iter().map(|file| format!("*** Add File: {}\n+note\n", file.display())).collect();
        format!("*** Begin Patch\n{body}*** End Patch")
    };
    let check = |text: String, expected| {
        let input = format!("text(await tools.apply_patch({}))", json!(text));
        e.codex_result("PreToolUse", SID, &path, json!({"cwd":alias,"tool_name":"exec","tool_input":{"input":input}}), expected);
    };
    check(patch(&files), 0);
    check(patch(&[index]), 0);
    check(patch(&[notes.join("more.md")]), 0);
    check(patch(&[notes.join("outside/escape.md")]), 2);
    check(patch(&[notes.join("outside/../state.md")]), 2);
    let foreign = notes.parent().unwrap().join("other/state.md");
    check(patch(std::slice::from_ref(&foreign)), 2);
    let mut mixed = files;
    mixed[4] = foreign;
    check(patch(&mixed), 2);
}

// GH #1427: use actual rollout rows and the Codex dispatcher, not just a Claude payload with turn_id.
fn lane_prompt(host: &str, window: u64, used: u64, settings: serde_json::Value, limit: Option<u64>) -> String {
    use serde_json::json;
    let codex = host == "codex";
    let e = Env::on(&format!("lane-{host}-{window}-{used}"), if codex { Surface::CodexDevswarmChild } else { Surface::DevswarmChild });
    e.unfire();
    std::fs::write(e.home().join(".anti-hall/settings.json"), settings.to_string()).unwrap();
    if let Some(n) = limit {
        std::fs::create_dir_all(e.home().join(".codex")).unwrap();
        std::fs::write(e.home().join(".codex/config.toml"), format!("model_auto_compact_token_limit = {n}\n")).unwrap();
    }
    let mut c = e.cmd(&["hook", "--host", host, "--event", "UserPromptSubmit"], Break::None);
    let path = if codex {
        c.env_remove("ANTIHALL_CONTEXT_WINDOW_TOKENS");
        e.rollout_window(SID, "codex_cli_rs", "cli".into(), used, window)
    } else {
        c.env("ANTIHALL_CONTEXT_WINDOW_TOKENS", window.to_string());
        let path = e.dir.join("tr.jsonl");
        let row = json!({"type":"assistant","message":{"usage":{"input_tokens":used,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}});
        std::fs::write(&path, format!("{row}\n")).unwrap();
        path
    };
    let payload = json!({"session_id":SID,"cwd":e.repo,"transcript_path":path,"hook_event_name":"UserPromptSubmit","prompt":"continue"});
    let (code, out, err) = e.run(c, &payload.to_string());
    assert_eq!(code, 0, "{out} {err}");
    e.assert_no_script_error();
    out + &err + &walk(&e.home().join(".anti-hall/block-details")).iter().filter_map(|f| std::fs::read_to_string(f).ok()).collect::<String>()
}

#[test]
fn lane_window_large_defaults_do_not_finish_at_the_old_ceiling() {
    for host in ["codex", "claude"] {
        for used in [160_000, 399_999] {
            let out = lane_prompt(host, 1_000_000, used, serde_json::json!({}), None);
            assert!(!out.contains("report DONE to the Primary"), "{host} {used}: {out}");
        }
        let out = lane_prompt(host, 1_000_000, 400_000, serde_json::json!({}), None);
        assert!(out.contains("report DONE to the Primary") && out.contains("autoHandover.maxTokens (default)"), "{host}: {out}");
    }
}

fn disable_lane_scaling(e: &Env) {
    let cfg = e.root.join("engine/defaults/ctxbudget.toml");
    let src = std::fs::read_to_string(&cfg).unwrap();
    let (head, section) = src.split_once("[ctxbudget.codex_lane_fallback_pct]").unwrap();
    let value = section.lines().find(|l| l.starts_with("value = ")).unwrap();
    std::fs::write(cfg, format!("{head}[ctxbudget.codex_lane_fallback_pct]{}", section.replacen(value, "value = 0", 1))).unwrap();
}

#[test]
fn lane_window_missing_or_disabled_does_not_invent_a_large_limit() {
    use serde_json::json;
    let e = Env::on("cx-no-window", Surface::OrcaChild);
    e.unfire();
    let path = e.rollout_window(SID, "orca_desktop", "vscode".into(), 430_000, 1_000_000);
    let rows = std::fs::read_to_string(&path).unwrap();
    let mut usage: serde_json::Value = serde_json::from_str(rows.lines().nth(1).unwrap()).unwrap();
    usage["payload"]["info"].as_object_mut().unwrap().remove("model_context_window").unwrap();
    std::fs::write(&path, format!("{}\n{usage}\n", rows.lines().next().unwrap())).unwrap();
    e.codex_hook("UserPromptSubmit", SID, &path, json!({}));
    assert_ne!(e.latch()["fired"], true, "the incomplete usage row is not a reading");
    e.rollout_window(SID, "orca_desktop", "vscode".into(), 430_000, 1_000_000);
    e.codex_hook("UserPromptSubmit", SID, &path, json!({}));
    assert_eq!(e.latch()["fired"], true);

    let e = Env::on("cx-disabled", Surface::OrcaChild);
    e.unfire();
    disable_lane_scaling(&e);
    let path = e.rollout_window(SID, "orca_desktop", "vscode".into(), 165_000, 1_000_000);
    let out = e.codex_hook("UserPromptSubmit", SID, &path, json!({}));
    assert!(out.contains("155K point") && out.contains("codex_fallback_limit"), "{out}");
}

#[test]
fn lane_window_pending_lookup_keeps_the_child_window_until_the_role_resolves() {
    use serde_json::json;
    for (tag, lookup, recorded_lead, used, expected) in [
        ("pending", "{cold:true}", false, 165_000, 0),
        ("refresh", "{child:false,staleLead:true}", false, 165_000, 2),
        ("resolved", "{child:false}", false, 165_000, 2),
        ("uncacheable", "{cold:true,uncacheable:true}", false, 165_000, 2),
        ("order", "{child:false,staleLead:true}", false, 155_000, 2),
        ("explicit", "{child:false,staleLead:true}", false, 160_000, 2),
        ("disabled", "{child:false,staleLead:true}", false, 160_000, 2),
        ("lead", "{cold:true}", true, 175_000, 2),
        ("failed", "{cold:true,failed:true}", false, 175_000, 2),
        ("hard", "{cold:true}", false, 450_000, 2),
    ] {
        let e = Env::on(&format!("cx-{tag}"), Surface::OrcaChild);
        e.unfire();
        // Pin only the nonblocking peek in this private plugin. Other checks can warm the real cache in any order.
        let lib = e.root.join("engine/logic/lib/73-state.js");
        let src = std::fs::read_to_string(&lib).unwrap();
        let patched = src.replace("var h = spawn.harnessServed(false);", &format!("var h = {lookup};"));
        assert_ne!(src, patched);
        std::fs::write(lib, patched).unwrap();
        if tag == "explicit" {
            std::fs::create_dir_all(e.home().join(".codex")).unwrap();
            std::fs::write(e.home().join(".codex/config.toml"), "model_auto_compact_token_limit = 200000\n").unwrap();
        } else if tag == "disabled" {
            disable_lane_scaling(&e);
        }
        if recorded_lead {
            let latch = e.home().join(format!(".anti-hall/auto-handover/{SID}.json"));
            std::fs::write(latch, json!({"fired":true,"firedAt":now_ms(),"child":false}).to_string()).unwrap();
        }
        let path = e.rollout_window(SID, "orca_desktop", "vscode".into(), used, 1_000_000);
        let out = e.codex_result("PreToolUse", SID, &path, json!({"tool_name":"Bash","turn_id":"turn","tool_input":{"command":"echo work"}}), expected);
        if expected == 2 {
            assert!(out.contains("auto handover"), "{tag}: {out}");
        } else {
            assert_ne!(e.latch()["fired"], true, "{tag}: {out}");
        }
    }
}

#[test]
fn lane_window_conflicting_roles_keep_the_lower_codex_hard_stop() {
    use serde_json::json;
    for (surface, recorded) in [(Surface::ChatPrimary, true), (Surface::OrcaChild, false)] {
        let e = Env::on(&format!("cx-roles-{surface:?}"), surface);
        let path = e.rollout_window(SID, "orca_desktop", "vscode".into(), 180_000, 1_000_000);
        let latch = e.home().join(format!(".anti-hall/auto-handover/{SID}.json"));
        std::fs::write(latch, json!({"fired":true,"firedAt":now_ms(),"child":recorded}).to_string()).unwrap();
        let out = e.codex_result("PreToolUse", SID, &path, json!({"tool_name":"Bash","turn_id":"turn","tool_input":{"command":"echo work"}}), 2);
        assert!(out.contains("auto handover"), "{surface:?}: {out}");
    }
}

#[test]
fn lane_window_small_defaults_and_explicit_ceilings_still_win() {
    use serde_json::json;
    for host in ["claude", "codex"] {
        let small = lane_prompt(host, 200_000, 140_000, json!({}), None);
        assert!(small.contains("autoHandover.pct (default)") && small.contains("140K point"), "{host}: {small}");
        let lower = lane_prompt(host, 1_000_000, 150_000, json!({"autoHandover":{"workspaceMaxTokens":150000}}), None);
        assert!(lower.contains("autoHandover.workspaceMaxTokens (overridden)") && lower.contains("150K point"), "{host}: {lower}");
        let same = lane_prompt(host, 1_000_000, 400_000, json!({"autoHandover":{"maxTokens":400000}}), None);
        assert!(same.contains("autoHandover.maxTokens (overridden)"), "{host}: {same}");
    }
    let out = lane_prompt("codex", 1_000_000, 155_000, json!({}), Some(200_000));
    assert!(out.contains("155K point") && out.contains("model_auto_compact_token_limit"), "{out}");
}

#[test]
fn orca_codex_fallback_limit_real_window_and_missing_reading() {
    use serde_json::json;
    let gap = ah_engine::defaults::num("ctxbudget.handover_gap_tokens");
    let fallback = ah_engine::defaults::num("ctxbudget.codex_fallback_limit");
    for (name, configured, limit) in [("unset", None, fallback), ("above", Some(400_000), 237_500)] {
        let e = Env::on(&format!("cx-{name}"), Surface::ChatPrimary);
        e.unfire();
        std::fs::write(e.home().join(".anti-hall/settings.json"), r#"{"autoRotate":{"enabled":true},"autoHandover":{"pct":93}}"#).unwrap();
        if let Some(n) = configured {
            std::fs::create_dir_all(e.home().join(".codex")).unwrap();
            std::fs::write(e.home().join(".codex/config.toml"), format!("model_auto_compact_token_limit = {n}\n")).unwrap();
        }
        for used in [limit - gap - 1, limit - gap] {
            let path = e.rollout(SID, "orca_desktop", "vscode".into(), used);
            let out = e.codex_hook("UserPromptSubmit", SID, &path, json!({}));
            assert_eq!(out.contains("handovers done"), used == limit - gap, "{name} {used} {out}");
        }
    }
    let e = Env::on("cx-no-usage", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 222_000);
    let meta = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{}\n", meta.lines().next().unwrap())).unwrap();
    e.ctx(220_000);
    e.codex_hook("Stop", SID, &path, json!({}));
    assert!(!e.request_path().exists() && !e.recheck_path().exists());
}

#[test]
fn orca_codex_uses_the_forwarded_codex_home_for_the_limit() {
    let e = Env::on("cx-custom-home", Surface::ChatPrimary);
    e.unfire();
    let dir = e.home().join("custom");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "model_auto_compact_token_limit = 160000\n").unwrap();
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 120_000);
    let mut c = e.cmd(&["hook", "--host", "codex", "--event", "UserPromptSubmit"], Break::None);
    c.env_remove("ORCA_STRUCTURED_SESSION").env("CODEX_HOME", dir);
    let p = serde_json::json!({"session_id":SID,"cwd":e.repo,"transcript_path":path,"hook_event_name":"UserPromptSubmit","prompt":"continue"});
    let (code, out, err) = e.run(c, &p.to_string());
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("anti-hall-handover"), "{out} {err}");
    e.assert_no_script_error();
}

#[test]
fn orca_codex_failed_spawn_and_aborted_helper_do_not_hold_the_chat() {
    use serde_json::json;
    let e = Env::on("cx-failed", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 220_000);
    let id = "11111111-2222-7333-8444-555555555555";
    let child = e.rollout(id, "orca_desktop", json!({"subagent":{"thread_spawn":{"parent_thread_id":SID}}}), 0);
    append_codex(&child, &[json!({"type":"task_started","turn_id":"c"}), json!({"type":"turn_aborted","reason":"interrupted","turn_id":"c"})]);
    let lead_rows = |output: &str| {
        [
            json!({"type":"function_call","name":"spawn_agent","call_id":"a","arguments":"{}"}),
            json!({"type":"function_call_output","call_id":"a","output":output}),
            json!({"type":"item_completed","thread_id":SID,"item":{"type":"SubAgentActivity","kind":"started","agent_thread_id":id,"agent_path":"/root/x"}}),
            json!({"type":"turn_aborted","turn_id":"t","reason":"interrupted"}),
        ]
    };
    let initial_rollout = std::fs::read(&path).unwrap();
    append_codex(&path, &lead_rows("collab spawn failed: agent thread limit reached"));
    let out = e.codex_hook("Stop", SID, &path, json!({}));
    assert!(!e.request_path().exists(), "unreadable spawn reply allowed a clear: {out}");
    std::fs::write(&path, initial_rollout).unwrap();
    append_codex(&path, &lead_rows(r#"{"task_name":null,"error":"agent thread limit reached"}"#));
    let out = e.codex_hook("Stop", SID, &path, json!({}));
    assert!(e.request_path().exists(), "structured spawn failure and aborted helper held the clear: {out}");
}

#[test]
fn orca_codex_missing_or_stale_helper_is_named_once_then_released() {
    use serde_json::json;
    let e = Env::on("cx-missing", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 220_000);
    let stale = "11111111-2222-7333-8444-555555555555";
    let missing = "11111111-2222-7333-8444-555555555556";
    let child = e.rollout(stale, "orca_desktop", json!({"subagent":{}}), 0);
    append_codex(&child, &[json!({"type":"task_started","turn_id":"h"})]);
    std::fs::File::open(child).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86400)).unwrap();
    for id in [stale, missing] {
        append_codex(&path, &[json!({"type":"item_completed","thread_id":SID,"item":{"type":"SubAgentActivity","kind":"started","agent_thread_id":id}})]);
    }
    let first = e.codex_hook("Stop", SID, &path, json!({}));
    assert!(first.contains(missing) && first.contains(stale), "{first}");
    assert!(!e.codex_hook("Stop", SID, &path, json!({})).contains(missing));
    assert!(e.request_path().exists());
}

#[test]
fn orca_codex_unknown_helper_expires_to_compaction_and_one_notice() {
    use serde_json::json;
    let e = Env::on("cx-stuck", Surface::ChatPrimary);
    let path = e.rollout(SID, "orca_desktop", "vscode".into(), 230_000);
    append_codex(&path, &[json!({"type":"item_completed","thread_id":SID,"item":{"type":"SubAgentActivity","kind":"unknown"}})]);
    assert!(e.codex_hook("Stop", SID, &path, json!({})).contains("Automatic clear paused"));
    let compact = || e.codex_hook("PreCompact", SID, &path, json!({"trigger":"auto"}));
    assert!(compact().contains(r#""continue":false"#));
    let record = e.rot_dir().join(format!("codex-stall-{ID}.json"));
    let expire = || {
        let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        value["since"] = json!(now_ms() - ah_engine::defaults::num("auto_rotate.codex_stall_ms") as u64);
        std::fs::write(&record, value.to_string()).unwrap();
    };
    let notices = || std::fs::read_to_string(e.home().join(".anti-hall/agent-tracker/owner-notices.ndjson")).unwrap();
    expire();
    assert!(!compact().contains(r#""continue":false"#));
    e.job(Break::None);
    e.job(Break::None);
    assert!(notices().contains("codex_clear_stalled"));
    assert_eq!(notices().lines().count(), 1);

    // A new order on this thread starts its own countdown and earns a new notification.
    let mut latch = e.latch();
    latch["firedAt"] = json!(now_ms());
    std::fs::write(e.home().join(format!(".anti-hall/auto-handover/{SID}.json")), latch.to_string()).unwrap();
    assert!(compact().contains(r#""continue":false"#));
    expire();
    assert!(!compact().contains(r#""continue":false"#));
    e.job(Break::None);
    e.job(Break::None);
    assert_eq!(notices().lines().count(), 2);

    // PreCompact may be retried. Only a real compacted boundary ends the interval.
    let ts = ah_engine::checks::agent_scan::iso_utc(now_ms() as f64);
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(file, "{}", json!({"type":"compacted","timestamp":ts,"payload":{"message":"","replacement_history":[]}})).unwrap();
    assert!(compact().contains(r#""continue":false"#));
    assert_eq!(notices().lines().count(), 2);
    assert!(e.sends().is_empty());
}

#[test]
fn a_recorded_worker_ignores_only_monitors_when_requesting_clear() {
    let e = Env::on("worker-monitor", Surface::OrcaChild);
    let id = "a".repeat(64);
    let dir = e.home().join(".anti-hall/cm");
    std::fs::create_dir_all(&dir).unwrap();
    let rec = serde_json::json!({"id": id,"handle":"term_w","state":"spawned","launch_stage":"ready","cwd":e.repo,"process":{"pid":123,"start":456}});
    std::fs::write(dir.join(format!("{id}.json")), rec.to_string()).unwrap();
    let done = serde_json::json!({"sessionId": SID, "cwd":e.repo, "handover":e.own_handover()});
    std::fs::write(e.rot_dir().join(format!("done-{SID}.json")), done.to_string()).unwrap();
    let map = e.dir.join("map.json");
    let entries: serde_json::Map<String, serde_json::Value> =
        ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| (x.id, "true".into())).collect();
    std::fs::write(&map, serde_json::json!({"Stop":entries}).to_string()).unwrap();
    let request = e.rot_dir().join(format!("request-{id}.json"));
    for (kind, allow) in [("shell", false), ("transcript", false), ("subagent", false), ("monitor", true)] {
        let mut c = e.cmd(&["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()], Break::TerminalSurface);
        c.env("AH_CM_WORKER", &id).env("ORCA_TERMINAL_HANDLE", "term_w");
        let tr = e.dir.join("tr.jsonl");
        let mut payload = serde_json::json!({"session_id":SID,"hook_event_name":"Stop","cwd":e.repo,"transcript_path":tr});
        if kind == "transcript" {
            let ts = ah_engine::checks::agent_scan::iso_utc((now_ms() - 60_000) as f64);
            let build = serde_json::json!({"type":"attachment","timestamp":ts,"attachment":{"type":"task_status","status":"running","taskId":"job-transcript","taskType":"local_bash","shell":{"kind":"bash"}}});
            std::fs::write(&tr, format!("{build}\n{}", std::fs::read_to_string(&tr).unwrap())).unwrap();
        } else {
            payload["background_tasks"] = serde_json::json!([{"id":format!("job-{kind}"),"type":kind}]);
        }
        let (code, out, err) = e.run(c, &payload.to_string());
        assert_eq!(code, 0, "{err}");
        assert_eq!(request.is_file(), allow, "{kind}: {out} {err}");
        if matches!(kind, "shell" | "transcript") {
            assert!(out.contains(&format!("job-{kind}")), "{out} {err}");
        }
    }
}

#[test]
fn orca_codex_stall_notifies_the_project_primary_and_the_owner_for_a_stuck_primary() {
    use serde_json::json;
    for (surface, primary) in [(Surface::ChatPrimary, true), (Surface::OrcaChild, false)] {
        let e = Env::on("cx-notify", surface);
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), 230_000);
        append_codex(&path, &[json!({"type":"item_completed","thread_id":SID,"item":{"type":"SubAgentActivity","kind":"unknown"}})]);
        e.codex_hook("PreCompact", SID, &path, json!({"trigger":"auto"}));
        assert!(!e.request_path().exists());
        let record = e.rot_dir().join(format!("codex-stall-{ID}.json"));
        let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!(value["workspace"], !primary);
        value["since"] = json!(now_ms() - ah_engine::defaults::num("auto_rotate.codex_stall_ms") as u64);
        std::fs::write(record, value.to_string()).unwrap();
        let tracker = ah_engine::defaults::raw("agent_tracker.paths");
        let dir = e.home().join(".anti-hall").join(tracker.str_field("dir"));
        std::fs::create_dir_all(&dir).unwrap();
        let agent = ah_engine::agents::Agent {
            id: "primary-session".into(),
            kind: ah_engine::agents::kind_name("main").into(),
            cwd: e.repo.canonicalize().unwrap().display().to_string(),
            pid: std::process::id(),
            last_output_ms: 1,
            ..Default::default()
        };
        let state = ah_engine::agents::State { agents: [(agent.id.clone(), agent)].into(), ..Default::default() };
        std::fs::write(dir.join(tracker.str_field("state")), serde_json::to_string(&state).unwrap()).unwrap();
        let queue = dir.join(tracker.str_field("reminders")).join(format!("primary-session{}", tracker.str_field("queue_ext")));
        e.job(Break::None);
        e.job(Break::None);
        let rows = std::fs::read_to_string(queue).unwrap();
        assert!(rows.contains("codex_clear_stalled"));
        assert_eq!(rows.lines().count(), 1);
        assert_eq!(dir.join(tracker.str_field("notices")).exists(), primary);
    }
}

#[test]
fn orca_codex_only_an_open_turn_holds_an_exec_without_file_activity() {
    use serde_json::json;
    for terminal in ["task_complete", "turn_aborted"] {
        let e = Env::on(&format!("cx-empty-{terminal}"), Surface::ChatPrimary);
        let path = e.rollout(SID, "orca_desktop", "vscode".into(), 220_000);
        append_codex(
            &path,
            &[
                json!({"type":"task_started","turn_id":"t"}),
                json!({"type":"custom_tool_call","name":"exec","call_id":"a","input":"text(1)"}),
                json!({"type":"custom_tool_call_output","call_id":"a","output":"1"}),
            ],
        );
        e.codex_hook("Stop", SID, &path, json!({}));
        assert!(!e.request_path().exists());
        for kind in ["HookPrompt", "WebSearch", "Plan", "FutureDisplay"] {
            append_codex(&path, &[json!({"type":"item_completed","thread_id":SID,"turn_id":"t","item":{"type":kind}})]);
        }
        append_codex(
            &path,
            &[json!({"type":"item_completed","thread_id":SID,"turn_id":"t","item":codex_mcp_item(true)}), json!({"type":terminal,"turn_id":"t"})],
        );
        e.codex_hook("Stop", SID, &path, json!({}));
        assert!(e.request_path().exists(), "{terminal}");
    }
}

/// A test that rewinds the rate-limit stamp to simulate a passed interval also frees that interval's evaluation reservation (a real
/// stamp moves on with every evaluation, so a later interval never names the same reservation again).
fn free_reservations(e: &Env) {
    let dir = e.home().join(".anti-hall/auto-handover");
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.file_name().to_string_lossy().contains(".pretool-due-") {
            std::fs::remove_file(f.path()).ok();
        }
    }
}

/// Measure the command script itself, inside the same hook cache scope the daemon uses. A fresh
/// process gives the trusted fake Orca its own registry and cache without mutating the test runner.
#[test]
fn orca_command_lookup_cost() {
    use ah_engine::checks::Verdict;
    use ah_engine::harness::{detect::sync_lookups_on_this_thread, lookup_cache::with_hook};
    let Some(repo) = std::env::var_os("AH_TEST_COMMAND_LOOKUP") else {
        let e = Env::on("cmd-lookup", Surface::OrcaChild);
        let bin = e.dir.join("tmp/orca");
        let src = std::fs::read_to_string(&bin).unwrap();
        std::fs::write(&bin, src.replace("'worktree current')", "'worktree current') sleep 0.15;")).unwrap();
        let out = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .envs(e.cmd(&[], Break::None).get_envs().filter_map(|(k, v)| v.map(|v| (k, v))))
            .env("AH_ENGINE_PLUGIN_ROOT", &e.root)
            .env("AH_TEST_COMMAND_LOOKUP", &e.repo)
            .args(["--exact", "auto_rotate_e2e::orca_command_lookup_cost", "--nocapture"])
            .output()
            .unwrap();
        let lines = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        eprintln!("{lines}");
        assert!(out.status.success() && lines.contains("1 passed"), "{lines}");
        return;
    };
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let cwd = repo.to_str().unwrap();
    let calls = Path::new(cwd).parent().unwrap().join("calls");
    let runs = || std::fs::read_to_string(&calls).unwrap_or_default().lines().filter(|l| l.starts_with("worktree current")).count();
    use ah_engine::defaults::text;
    let close = "orca terminal close --terminal term_a1";
    // The block-message adapter passes no session, so the file is named after the payload's id.
    let details = Path::new(cwd).parent().unwrap().join("home").join(text("paths.base_dir")).join(text("guardkit.details_dir")).join(format!(
        "{}-{}{}",
        text("command.hostcmd_guard"),
        SID,
        text("guardkit.details_ext")
    ));
    let check = |session: &str, command: &str| {
        let mut pairs = std::env::vars().filter(|(k, _)| k != "ORCA_AGENT_SESSION_ID").collect::<Vec<_>>();
        pairs.push(("ORCA_AGENT_SESSION_ID".into(), session.to_owned()));
        let env = ah_engine::reqenv::RequestEnv::from_pairs(pairs);
        let payload = serde_json::json!({"tool_name":"Bash","tool_input":{"command":command},"session_id":SID,"hook_event_name":"PreToolUse","cwd":cwd});
        let is_close = command == close || command == "orca terminal close foo";
        if is_close && details.exists() {
            // A cached call has to save its own reason, even if it matches the previous one.
            std::fs::write(&details, "").unwrap();
        }
        let calls_before = runs();
        let before = sync_lookups_on_this_thread();
        let start = std::time::Instant::now();
        let v =
            with_hook(Some(cwd), || ah_engine::script::run_forced("command", &payload, &serde_json::json!({}), "PreToolUse", &env)).expect("script answered");
        let elapsed = start.elapsed();
        let mut result = v.as_ref().unwrap();
        while let Verdict::Routed(inner, _) = result {
            result = inner;
        }
        let blocked = matches!(result, Verdict::Block(_)) || matches!(result,Verdict::Exact(x) if x.code == 2);

        // A different guard blocking later must not mask a missing tab-close refusal.
        if is_close {
            let Verdict::Exact(reply) = result else { panic!("expected a tab-close refusal for {command}") };
            // The short form strips markup and moves the longer explanation to the details file.
            let heading = ah_engine::defaults::render("tab_close.msg_what", &[("cmd", &ah_engine::defaults::text("tab_close.entry"))]).replace('`', "");
            assert!(reply.err.contains(&heading), "expected {heading:?} for {command}, got {}", reply.err);
            let saved = std::fs::read_to_string(&details).unwrap();
            let why = if command == close { text("tab_close.msg_why_not_main") } else { text("tab_close.msg_why_form") };
            assert!(saved.lines().any(|line| line == why), "expected {why:?} for {command}, got {saved}");
        }
        let sync = sync_lookups_on_this_thread() - before;
        let ops = runs() - calls_before;
        eprintln!("measure {session} {command} {elapsed:?} sync={sync} cli={ops} blocked={blocked}");
        (blocked, sync, ops)
    };
    assert_eq!(check("chat", "git status"), (false, 0, 0));
    for cmd in ["orca agent send --now", "orca terminal close foo"] {
        assert_eq!(check("chat", cmd), (true, 0, 0));
    }
    for id in ["chat-a", "chat-b", "chat-c", "chat-d", "chat-e"] {
        assert_eq!(check(id, "orca orchestration send --interrupt"), (true, 0, 0));
    }
    // Only literal close requests need the role. A second hook shares the fresh answer.
    // A new session in the same directory must establish its own role.
    for id in ["close-a", "close-b"] {
        assert_eq!(check(id, close), (true, 1, 1));
        let (blocked, _, cli) = check(id, close);
        assert!(blocked);
        assert_eq!(cli, 0);
    }
}

// ---- a handover is a brief with an index (T-1224) ----

/// An old-style long handover: about `done` bytes of evidence and `rules` bytes of the owner's rules among the sections a brief keeps.
fn long_handover(done: usize, rules: usize) -> String {
    format!(
        "# Handover\n\n## Situation\nwork\n\n## Next action\ngo on with the next step\n\n## Session rules (verbatim)\n{}\n## Done + Verified\n{}\n## Open items\n1. the only one\n",
        "- \"keep this\"\n".repeat(rules / 14 + 1),
        "- a row of evidence with its result\n".repeat(done / 36 + 1),
    )
}

#[test]
fn the_done_signal_records_a_long_handover_first_and_says_once_what_to_move() {
    let e = Env::on("brief-long", Surface::ChatPrimary);
    let h = e.own_handover();
    std::fs::write(&h, long_handover(12_000, 0)).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "advice never refuses: {out} {err}");
    assert!(out.contains("recorded:") && out.contains("not a brief yet") && out.contains("move \"Done + Verified\"") && out.contains("state.md"), "{out}");
    assert!(!out.contains("move \"Session rules") && !out.contains("move \"Next action"), "{out}");
    assert!(e.done_record().is_some(), "the handover was not recorded before the advice");
    let (code, out, _) = e.done(&h, Some("primary"));
    assert!(code == 0 && out.contains("Do nothing else") && !out.contains("not a brief yet"), "the advice is given once per file: {out}");
}

#[test]
fn the_owners_rules_never_count_towards_the_brief_limit() {
    let e = Env::on("brief-rules", Surface::ChatPrimary);
    let h = e.own_handover();
    let rules = long_handover(0, 90_000).replace("\n", "\r\n");
    std::fs::write(&h, &rules).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert!(code == 0 && out.contains("Do nothing else") && !out.contains("not a brief yet"), "{out} {err}");
    assert_eq!(std::fs::read_to_string(&h).unwrap(), rules);
    // Positive control: the same text outside a protected section must trigger advice.
    let evidence = rules.replace("Session rules (verbatim)", "Evidence");
    std::fs::write(&h, evidence).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert!(code == 0 && out.contains("move \"Evidence\""), "{out} {err}");
}

#[test]
fn the_done_signal_names_a_detail_file_the_index_leaves_out() {
    let e = Env::on("brief-index", Surface::ChatPrimary);
    let h = e.own_handover();
    let text = std::fs::read_to_string(&h).unwrap();
    std::fs::write(&h, format!("{text}Mention state.md in passing.\n## Detail files\n| old-state.md | past | on request |\n")).unwrap();
    std::fs::write(h.with_file_name("state.md"), "# state\n").unwrap();
    std::fs::write(h.with_file_name("old-state.md"), "# history\n").unwrap();
    std::fs::write(h.with_file_name("PRECOMPACT-1.md"), "# snapshot\n").unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("the index does not name state.md") && !out.contains("old-state.md") && !out.contains("PRECOMPACT"), "{out}");
}

/// Never locked, part one: an advised handover that nobody edits still clears the chat.
#[test]
fn an_advised_handover_left_as_it_is_still_clears_the_chat() {
    let e = Env::on("brief-ignored", Surface::ChatPrimary);
    let h = e.own_handover();
    std::fs::write(&h, long_handover(17_000, 0)).unwrap();
    let (code, out, _) = e.done(&h, Some("primary"));
    assert!(code == 0 && out.contains("not a brief yet"), "{out}");
    e.stop(Break::None);
    assert!(e.request_path().exists(), "the advice held the clear back");
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{:?}", e.sends());
}

/// Never locked, part two: past the hard stop there is no advice at all, and an old 17 KB handover is taken as it is.
#[test]
fn past_the_hard_stop_a_long_old_handover_is_recorded_without_advice_and_the_chat_is_cleared() {
    let e = Env::on("brief-locked", Surface::ChatPrimary);
    let now = now_ms();
    std::fs::write(
        e.home().join(format!(".anti-hall/auto-handover/{SID}.json")),
        serde_json::json!({"fired": true, "firedAt": now - 120_000, "firedPct": 90, "handoverPct": 85, "lockedAt": now - 1_000}).to_string(),
    )
    .unwrap();
    let h = e.own_handover();
    std::fs::write(&h, long_handover(17_000, 0)).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("Do nothing else") && !out.contains("not a brief yet"), "{out}");
    e.stop(Break::None);
    assert!(e.request_path().exists(), "no clear was asked for");
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{:?}", e.sends());
    assert!(e.prompts().iter().any(|p| p.contains("HANDOVER.md") && p.contains("do not read the previous transcript")), "{:?}", e.prompts());
}

/// Never locked, part three: the hard stop read from the transcript alone, with nothing marked on the latch yet.
#[test]
fn a_transcript_past_the_hard_stop_gets_no_advice_and_the_chat_is_cleared() {
    let e = Env::on("brief-hard", Surface::ChatPrimary);
    e.at(190_000);
    // Stop receives tr.jsonl directly. The CLI only sees the host transcript store.
    let project = e.home().join(".claude/projects/test");
    std::fs::create_dir_all(&project).unwrap();
    let transcript = project.join(format!("{SID}.jsonl"));
    std::fs::hard_link(e.dir.join("tr.jsonl"), &transcript).unwrap();
    let h = e.own_handover();
    std::fs::write(&h, long_handover(17_000, 0)).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("Do nothing else") && !out.contains("not a brief yet"), "{out}");
    assert_eq!(e.done_record().unwrap()["transcript"], serde_json::json!(transcript));
    e.stop(Break::None);
    assert!(e.request_path().exists(), "no clear was asked for");
    e.job(Break::None);
    assert_eq!(e.sends().len(), 1, "{:?}", e.sends());
    assert!(e.prompts().iter().any(|p| p.contains("HANDOVER.md") && p.contains("do not read the previous transcript")), "{:?}", e.prompts());
}

#[test]
fn the_next_steps_and_the_owners_standing_rules_are_never_named_as_movable() {
    let e = Env::on("brief-names", Surface::ChatPrimary);
    let h = e.own_handover();
    let rows = "- a row that is long enough to matter here\n".repeat(60);
    std::fs::write(&h, format!("# Handover\n\n## Next steps\nnext step: go on\n{rows}\n## Standing rules\n{rows}\n## Hard limits\n{rows}{rows}{rows}\n## Open orders\n{rows}{rows}\n## Background\n{rows}{rows}")).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert!(code == 0 && out.contains("move \"Background\""), "{out} {err}");
    assert!(!out.contains("Hard limits") && !out.contains("Open orders"), "{out}");
    assert!(!out.contains("\"Next steps\"") && !out.contains("\"Standing rules\""), "{out}");
}

/// Every resume text sends the new context to the brief alone.
#[test]
fn the_resume_texts_order_the_brief_and_nothing_else_up_front() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine/defaults/auto_rotate.toml");
    let cfg: toml::Value = toml::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let value = |key: &str| cfg["auto_rotate"][key]["value"].clone();
    let mut texts: Vec<(String, bool)> = vec![(value("resume_prompt").as_str().unwrap().into(), true), (value("resume_order").as_str().unwrap().into(), false)];
    for (key, prompt) in [("resume_prompts", true), ("resume_orders", false)] {
        texts.extend(value(key).as_table().unwrap().values().map(|v| (v.as_str().unwrap().to_string(), prompt)));
    }
    assert_eq!(texts.len(), 8);
    for (t, prompt) in texts {
        assert!(t.contains("only when the task in hand needs it") && t.contains("do not read the previous transcript"), "{t}");
        assert!(!t.contains("in full") && t.contains("AGENTS.md") && t.contains("open orders and hard limits"), "{t}");
        // the engine tells its own prompt from a typed one by this start; the orders keep the task rebuild
        assert!(if prompt { t.starts_with("anti-hall: this session was cleared") } else { t.contains("rebuild the task list from it") }, "{t}");
    }
}

#[test]
fn brief_advice_names_only_known_detail_without_protected_descendants() {
    let e = Env::on("brief-nested", Surface::ChatPrimary);
    let h = e.own_handover();
    let rows = "details\n".repeat(800);
    let body = format!(
        "# Handover\n## Next action\ncontinue\n## Background\n{rows}### Verified\n#### Hard limits\nwait\n## Owner directives\n{rows}## Evidence\n{rows}### Waiting for the owner\napproval\n## Commands\n{rows}"
    );
    std::fs::write(&h, body).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("move \"Commands\"") && out.matches("move \"").count() == 1, "{out}");
}

#[test]
fn brief_advice_never_shortens_pending_owner_approvals() {
    let e = Env::on("brief-approval", Surface::ChatPrimary);
    let h = e.own_handover();
    std::fs::write(&h, format!("# Handover\n## Next action\nwait\n## Waiting for the owner\n{}", "approval\n".repeat(800))).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(!out.contains("\"Waiting for the owner\""), "{out}");
}

#[test]
fn brief_resume_uses_highest_sequence_even_when_an_older_file_was_touched() {
    let e = Env::new("brief-seq", Break::None);
    let first = e.own_handover();
    for n in [2, 10] {
        let later = first.with_file_name(format!("HANDOVER-{n}.md"));
        std::fs::copy(&first, &later).unwrap();
        age_file(&later, n);
    }
    let out = clear_start(&e, e.cmd(&["hook", "--event", "SessionStart"], Break::None));
    assert!(out.contains("HANDOVER-10.md"), "{out}");
}

#[test]
fn brief_skills_link_the_written_file_and_keep_owner_decisions_visible() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    for port in ["skills/handover", "codex/skills/anti-hall-handover"] {
        let skill = std::fs::read_to_string(root.join(port).join("SKILL.md")).unwrap();
        assert!(skill.contains("[main](<date>/<session-id>/<filename>)") && skill.contains("HANDOVER-2.md"), "{port}");
        assert!(skill.contains("highest numeric sequence"), "{port}");
        assert!(skill.contains("## Waiting for the owner\n") && skill.contains("decision or approval"), "{port}");
    }
}

#[test]
fn brief_advice_preserves_the_retry_command_after_a_failed_clear() {
    let e = Env::on("brief-retry", Surface::ChatPrimary);
    let marker = e.rot_dir().join(format!("marker-{ID}.json"));
    std::fs::write(marker, serde_json::json!({"sessionId": SID, "gaveUpAt": now_ms()}).to_string()).unwrap();
    let h = e.own_handover();
    std::fs::write(&h, long_handover(12_000, 0)).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("automatic clear failed") && out.contains("handovers clear") && !out.contains("not a brief yet"), "{out}");
}

#[test]
fn brief_advice_preserves_the_manual_clear_instruction() {
    let e = Env::on("brief-manual", Surface::TerminalPrimary);
    let h = e.own_handover();
    std::fs::write(&h, long_handover(12_000, 0)).unwrap();
    let (code, out, err) = e.done(&h, Some("primary"));
    assert_eq!(code, 0, "{out} {err}");
    assert!(out.contains("tell the owner") && out.contains("Type /clear now") && !out.contains("not a brief yet"), "{out}");
}
