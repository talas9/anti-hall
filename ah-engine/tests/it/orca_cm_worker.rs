//! T-325: `agents spawn --code-mode`, `agents send` and `agents stop` against a stub Orca CLI.
//!
//! The terminal stub only logs input. A separate process supplies launch evidence and the tests explicitly
//! drive worker readiness and session changes. All worktrees, mail and settings belong to a scratch HOME.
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

#[test]
fn terminal_clear_waits_for_done_an_empty_prompt_and_a_new_session() {
    check_rotation("clear");
}

#[test]
fn a_missing_new_session_reports_once() {
    check_rotation("unverified");
}

#[test]
fn a_failed_continuation_reports_once() {
    check_rotation("resume_failed");
}

#[test]
fn a_worker_reply_survives_job_restarts_without_replaying_input() {
    check_rotation("reply");
}

#[test]
fn a_worker_busy_after_the_prompt_is_resumed() {
    check_rotation("working");
}

#[test]
fn an_idle_worker_fails_once_only_after_a_readable_observation() {
    check_rotation("idle");
}

#[test]
fn a_worker_with_an_ambiguous_send_can_still_resume() {
    check_rotation("ambiguous");
}

#[test]
fn a_closed_worker_ends_unknown_once_without_a_false_failure() {
    check_rotation("closed");
}

#[test]
fn a_worker_suggestion_ends_unknown_without_input() {
    check_rotation("suggestion");
}

#[test]
fn a_worker_legacy_marker_cannot_watch_a_different_session() {
    check_rotation("legacy");
}

#[test]
fn a_worker_new_request_replaces_the_prior_watch() {
    check_rotation("replace");
}

fn check_rotation(case: &str) {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let w = World::new(case);
    std::fs::write(w.dir.join("unknown"), "").unwrap();
    start(&w);
    let (code, out) = send(&w, "ready");
    assert_eq!(code, 0, "{out}");
    let rec = w.record().unwrap();
    let sid = rec["session_uuid"].as_str().unwrap();
    let pid = rec["process"]["pid"].as_u64().unwrap();
    let wt = w.dir.join("wt");
    let sessions = w.dir.join("profile/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let session = |s: &str| std::fs::write(sessions.join(format!("{pid}.json")), json!({"sessionId":s,"pid":pid,"cwd":wt}).to_string()).unwrap();
    session(sid);
    let dir = w.home.join(".anti-hall/auto-rotate");
    std::fs::create_dir_all(&dir).unwrap();
    let h = wt.join("HANDOVER.md");
    std::fs::write(&h, format!("# handover\n{}\n## Next action\nfinish testing\n", "completed review work\n".repeat(30))).unwrap();
    std::fs::File::open(&h).unwrap().set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
    let mtime = std::fs::metadata(&h).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_millis();
    let tp = wt.join("transcript.jsonl");
    std::fs::write(&tp, "{}\n").unwrap();
    let job = || {
        let (code, out) = w.run_in(&w.main, &["auto-rotate", "--json"], &[("ORCA_AGENT_SESSION_ID", "")]);
        assert_eq!(code, 0, "{out}");
        out
    };
    let request = |stopped: bool| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis();
        let req = json!({"sessionId":sid,"workerId":worker_id(),"chatId":null,"requestedAt":now,"cwd":wt,"handover":h,"transcript":tp,"workStopped":stopped,"running":[]});
        std::fs::write(dir.join(format!("request-{}.json", worker_id())), req.to_string()).unwrap();
        job()
    };
    if case == "clear" {
        request(true);
        assert!(!w.calls().contains("terminal send"));
    }
    let notices = |reason: &str| {
        let rows = w.primary_notices();
        assert_eq!(
            rows.iter().filter(|r| r["body"].as_str().unwrap().contains(reason) && r["body"].as_str().unwrap().contains(&worker_id())).count(),
            1,
            "{rows:?}"
        );
    };
    let done = json!({"sessionId":sid,"cwd":wt,"handover":h,"doneAt":mtime,"mtimeMs":mtime});
    std::fs::write(dir.join(format!("done-{sid}.json")), done.to_string()).unwrap();
    let outcomes = || {
        let log = dir.join(ah_engine::defaults::text("auto_rotate.ledger_file"));
        std::fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(|l| {
                let row: Value = serde_json::from_str(l).unwrap();
                assert_eq!(row["chatId"], worker_id());
                row["outcome"].as_str().unwrap().to_owned()
            })
            .collect::<Vec<_>>()
    };
    if !matches!(case, "clear" | "unverified" | "resume_failed") {
        let next = "99999999-aaaa-4444-bbbb-000000000001";
        let marker = dir.join(format!("marker-{}.json", worker_id()));
        let read = || serde_json::from_slice::<Value>(&std::fs::read(&marker).unwrap()).unwrap();
        let write = |m: &Value| std::fs::write(&marker, m.to_string()).unwrap();
        // Each job runs in a fresh process, including duplicate ticks at the boundaries.
        request(true);
        job();
        assert_eq!(outcomes(), ["sent"]);
        session(next);
        if case == "ambiguous" {
            std::fs::write(w.dir.join("send-ambiguous"), "").unwrap();
        }
        job();
        assert!(ah_engine::autorotate::has_pending(&w.home));
        job();
        assert_eq!(outcomes(), ["sent", "verified", "resume_sent"]);
        let mut m = read();
        assert!(m["workerIdleAt"].is_number());
        assert!(!ah_engine::autorotate::has_pending(&w.home));
        let reads = w.calls().matches("terminal read").count();
        job();
        assert_eq!(w.calls().matches("terminal read").count(), reads, "idle backoff");
        m["workerIdleAt"] = json!(0);
        write(&m);
        assert_eq!(m["resumeSessionId"], next);
        let poked = m["pokedAt"].as_u64().unwrap();
        let projects = w.dir.join("profile/projects/worker");
        std::fs::create_dir_all(&projects).unwrap();
        let activity = |id: &str, ts: u64| {
            let row = json!({"type":"assistant","sessionId":id,"timestamp":ts,"message":{"role":"assistant","content":"working"}});
            std::fs::write(projects.join(format!("{id}.jsonl")), format!("{row}\n")).unwrap();
        };
        if case == "replace" {
            let mut second = done.clone();
            second["sessionId"] = json!(next);
            std::fs::write(dir.join(format!("done-{next}.json")), second.to_string()).unwrap();
            let path = dir.join(format!("request-{}.json", worker_id()));
            let mut req: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            req["requestedAt"] = json!(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis());
            req["sessionId"] = json!(next);
            std::fs::write(path, req.to_string()).unwrap();
            activity(next, poked + 1);
            job();
            job();
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent", "sent"]);
            assert_eq!(read()["sessionId"], next);
            assert!(read()["pokedAt"].is_null());
            assert_eq!(w.calls().matches("terminal send").count(), 3);
            assert_eq!(w.calls().matches("--text Continue from").count(), 1);
            return;
        } else if case == "legacy" {
            m.as_object_mut().unwrap().remove("resumeSessionId");
            write(&m);
            activity(next, poked + 1);
            job();
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent"]);
        } else if matches!(case, "closed" | "suggestion") {
            if case == "closed" {
                assert_eq!(stop(&w, true).0, 0);
                assert_eq!(w.record().unwrap()["state"], "closed");
                activity(next, poked + 1);
            } else {
                std::fs::write(w.dir.join("suggestion"), "").unwrap();
            }
            m["pokedAt"] = json!(poked - ah_engine::defaults::num("auto_rotate.reply_unknown_after_ms") - 1);
            write(&m);
            job();
            job();
            assert!(read()["unknownAt"].is_number());
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent", "resume_unknown"]);
            assert!(w.primary_notices().is_empty());
        } else if case == "idle" {
            m["pokedAt"] = json!(poked - ah_engine::defaults::num("auto_rotate.marker_max_age_ms") - 1);
            write(&m);
            session(sid);
            job();
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent"]);
            assert!(w.primary_notices().is_empty());
            session(next);
            let mut retry = read();
            assert!(retry["listFailedAt"].is_number());
            retry["listFailedAt"] = json!(0);
            write(&retry);
            // An old metadata timestamp after an omitted reply is not evidence of idleness.
            let cap = ah_engine::defaults::num("auto_rotate.terminal_reply_tail_bytes") as usize;
            let early = json!({"type":"assistant","sessionId":next,"timestamp":poked + 1});
            let blob = json!({"type":"api-request-blob","padding":"x".repeat(cap + 1)});
            let meta = json!({"type":"system","sessionId":next,"timestamp":1});
            std::fs::write(projects.join(format!("{next}.jsonl")), format!("{early}\n{blob}\n{meta}\n")).unwrap();
            job();
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent"]);
            assert!(read()["listFailedAt"].as_u64().unwrap() > 0);
            write(&retry);
            let api_error = json!({"type":"assistant","sessionId":next,"timestamp":poked + 1,"isApiErrorMessage":true});
            std::fs::write(projects.join(format!("{next}.jsonl")), format!("{api_error}\n")).unwrap();
            job();
            job();
            notices("resume_failed");
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent", "resume_failed"]);
        } else {
            activity(sid, poked + 1);
            activity(next, poked - 1);
            job();
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent"]);
            assert!(read()["workerIdleAt"].as_u64().unwrap() > 0);
            write(&m);
            if case == "working" {
                std::fs::write(w.dir.join("busy"), "").unwrap();
            } else {
                let cap = ah_engine::defaults::num("auto_rotate.terminal_reply_tail_bytes") as usize;
                let prefix = json!({"type":"api-request-blob", "padding":"x".repeat(cap + 1)});
                let reply = json!({"type":"assistant","sessionId":next,"timestamp":poked + 1});
                // A single metadata row crosses the tail boundary. The last write is still in progress.
                std::fs::write(projects.join(format!("{next}.jsonl")), format!("{prefix}\n{reply}\n{{")).unwrap();
            }
            job();
            job();
            assert_eq!(outcomes(), ["sent", "verified", "resume_sent", "resumed"]);
            assert_eq!(ah_engine::autorotate::last_rotation(&w.home).unwrap().0, "resumed");
        }
        assert!(!ah_engine::autorotate::has_pending(&w.home));
        assert_eq!(w.calls().matches("terminal send").count(), 2);
        assert_eq!(w.calls().matches("--text Continue from").count(), 1);
        return;
    }
    if case != "clear" {
        let out = request(true);
        assert!(w.calls().contains("--text /clear --enter"), "{out}");
        if case == "unverified" {
            let path = dir.join(format!("marker-{}.json", worker_id()));
            let mut marker: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            marker["sentAt"] = json!(0);
            std::fs::write(path, marker.to_string()).unwrap();
        } else {
            session("99999999-aaaa-4444-bbbb-000000000001");
            std::fs::write(w.dir.join("send-fail"), "").unwrap();
        }
        let out = job();
        assert!(out.contains(case), "{out}");
        job();
        notices(case);
        if case == "resume_failed" {
            assert_eq!(outcomes(), ["sent", "verified", "resume_failed"]);
        } else {
            assert_eq!(outcomes(), ["sent", "unverified"]);
        }
        assert!(!ah_engine::autorotate::has_pending(&w.home));
        assert_eq!(w.calls().matches("terminal send").count(), if case == "unverified" { 1 } else { 2 });
        return;
    }
    request(false);
    std::fs::write(w.dir.join("suggestion"), "").unwrap();
    request(true);
    assert!(!w.calls().contains("terminal send"));
    let path = dir.join(format!("request-{}.json", worker_id()));
    let mut retry: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(retry["attempts"], 1);
    assert!(retry["notBefore"].as_u64() > retry["requestedAt"].as_u64());
    retry["notBefore"] = json!(0);
    retry["attempts"] = json!(ah_engine::defaults::num("auto_rotate.max_attempts") - 1);
    std::fs::write(&path, retry.to_string()).unwrap();
    let exhausted = job();
    assert!(exhausted.contains("gave_up") && exhausted.contains("Worker clear retries exhausted"), "{exhausted}");
    assert!(!w.calls().contains("agent send"));
    job();
    notices("gave_up");
    std::fs::remove_file(w.dir.join("suggestion")).unwrap();
    for marker in ["input", "draft", "stale", "no-source", "busy"] {
        std::fs::write(w.dir.join(marker), "unfinished").unwrap();
        request(true);
        assert!(!w.calls().contains("terminal send"));
        std::fs::remove_file(w.dir.join(marker)).unwrap();
    }
    let mut retry: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(retry["attempts"], 1);
    retry["notBefore"] = json!(0);
    std::fs::write(&path, retry.to_string()).unwrap();
    let out = job();
    assert!(w.calls().contains("terminal send --terminal term_w --text /clear --enter"), "{out}\n{}", w.calls());
    job();
    assert_eq!(w.calls().matches("terminal send").count(), 1);
    session("99999999-aaaa-4444-bbbb-000000000001");
    std::fs::write(w.dir.join("stale"), "").unwrap();
    job();
    assert_eq!(w.calls().matches("terminal send").count(), 1);
    std::fs::remove_file(w.dir.join("stale")).unwrap();
    let out = job();
    job();
    assert!(w.calls().contains(&format!("--text Continue from the handover at {}", h.display())), "{out}\n{}", w.calls());
    assert_eq!(w.calls().matches("terminal send").count(), 2);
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

impl Drop for World {
    fn drop(&mut self) {
        std::fs::write(self.dir.join("quit"), "").ok();
        for _ in 0..100 {
            if !self.dir.join("pid").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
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
        std::fs::write(home.join("config.toml"), "[cm]\nack_timeout_ms=1\npoll_ms=1\n").unwrap();
        std::fs::write(
            dir.join("claude"),
            r#"#!/bin/sh
[ "$1" = "--session-id" ] || exit 1
D=$(dirname "$0")
echo $$ > "$D/pid"
for ((i=0; i<1200; i++)); do
  [ -e "$D/quit" ] && break
  sleep 0.1
done
rm -f "$D/pid"
"#,
        )
        .unwrap();
        std::fs::set_permissions(dir.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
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
  if [ "$(pwd -P)" = "$D/wt" ]; then ok '{"worktree":{"id":"repo::'"$D/wt"'","path":"'"$D/wt"'","identity":{"key":"@KEY@"},"projectId":"p","repoId":"r","isMainWorktree":false,"parentWorktreeId":"repo::m"}}'
  else ok '{"worktree":{"id":"repo::m","identity":{"key":"main-key"},"projectId":"p","repoId":"r","isMainWorktree":true}}'; fi;;
"terminal create")
  cd "$D/wt" || exit 1
  sid=$(printf '%s' "$*" | sed -n 's/.*--session-id \([^ ]*\).*/\1/p')
  env -i HOME="$D/home" CLAUDE_CONFIG_DIR="$D/profile" PATH=/usr/bin:/bin ORCA_TERMINAL_HANDLE=term_w AH_CM_WORKER=@ID@ "$(command -v bash)" "$D/claude" --session-id "$sid" </dev/null >/dev/null 2>&1 &
  # A created terminal must actually exist before the fake can report it idle.
  n=0
  while [ ! -s "$D/pid" ]; do
    n=$((n+1))
    [ "$n" -lt 200 ] || exit 1
    sleep 0.01
  done
  [ ! -e "$D/lost" ] || exit 1
  ok '{"terminal":{"handle":"term_w"}}';;
"terminal list")
  if [ -e "$D/pid" ]; then ok '{"terminals":[{"handle":"term_w","worktreeId":"repo::'"$D/wt"'","worktreePath":"'"$D/wt"'"}]}'
  else ok '{"terminals":[]}'; fi;;
"terminal wait")
  if [ -f "$D/trust" ]; then ok '{"wait":{"satisfied":false,"blockedReason":"agent-trust-workspace"}}'
  else ok '{"wait":{"satisfied":true}}'; fi;;
"terminal read")
  banner="⚠ Code Mode (experimental) is on"
  if [ -f "$D/unknown" ]; then banner="ready"; fi
  if [ -f "$D/off" ]; then banner="⚠ Code Mode (experimental) isn't available: … Starting with the ordinary tools."; fi
  draft=
  if [ -f "$D/draft" ]; then draft=',"draft":"unfinished"'; fi
  status="  ⏵⏵ bypass permissions on (shift+tab to cycle) · ctrl+t to hide tasks"
  if [ -f "$D/busy" ]; then status="esc to interrupt"; fi
  source='"source":"screen",'
  if [ -f "$D/stale" ]; then source='"source":"history",'; fi
  if [ -f "$D/no-source" ]; then source=; fi
  prompt="❯ "
  if [ -f "$D/input" ]; then prompt="❯ half typed"; fi
  if [ -f "$D/suggestion" ]; then prompt='❯ Try \"edit <filepath> to…\"'; fi
  ok '{"terminal":{'"$source"'"tail":["'"$banner"'","──────────────────────────────────────────────────────────────────────────────────────────────────────────── cm-worker_1 [T-325] ─","'"$prompt"'","──────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────","","'"$status"'"]'"$draft"'}}';;
"terminal send")
  [ ! -f "$D/send-fail" ] || exit 1
  [ ! -f "$D/send-ambiguous" ] || kill -TERM $$
  ok '{"send":{"accepted":true}}';;
"orchestration send")
  [ "$4" = term_w ] && [ "$8" = handoff ] || exit 2
  cat >> "$D/mail"
  [ ! -e "$D/mail-fail" ] || exit 1
  [ -n "$ORCA_AGENT_SESSION_ID" ] || touch "$D/without-chat"
  id=$(grep -c '^orchestration send ' "$D/calls.log")
  warnings='[]'
  if [ -f "$D/trust" ]; then warnings='["Queued. Terminal has not settled at its prompt"]'; fi
  ok '{"messageId":"msg-'"$id"'","warnings":'"$warnings"'}';;
"orchestration inbox")
  [ "$4" = term_w ] || exit 2
  read_id=$(cat "$D/read" 2>/dev/null || echo other)
  ok '{"messages":[{"id":"'"$read_id"'","handled":true}]}';;
"terminal close") touch "$D/quit"; ok '{}';;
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
        // An engine binary started from the real agent runner has agent ancestry, even with env_clear.
        // Exercise the owner role gate in the isolated integration test process with a simulated TTY.
        let mut c = if extra.contains(&("AH_ENGINE_TEST_TERMINAL", "1")) {
            let mut cmd = crate::common::engine_command(std::env::current_exe().unwrap());
            cmd.env_clear().args(["--exact", "orca_cm_worker::isolated_owner_cli", "--nocapture"]).env("CM_FIXTURE_ARGS", json!(argv).to_string());
            cmd
        } else {
            let mut cmd = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
            cmd.env_clear().args(argv);
            cmd
        };
        c.env("PATH", format!("{}:/opt/homebrew/bin:/usr/bin:/bin", self.dir.display()))
            .env("HOME", &self.home)
            .env("TMPDIR", &self.dir)
            .env("AH_ENGINE_CONFIG", self.home.join("config.toml"))
            .env("AH_ENGINE_DIR", &self.state)
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
            .env("ORCA_AGENT_SESSION_ID", "primary-chat")
            .current_dir(cwd);
        for (key, val) in extra {
            if val.is_empty() {
                c.env_remove(key);
            } else {
                c.env(key, val);
            }
        }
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

    fn ready(&self) {
        let hb = self.home.join(".anti-hall/devswarm/heartbeats");
        std::fs::create_dir_all(&hb).unwrap();
        std::fs::write(hb.join(format!("{}.json", worker_id())), "{}").unwrap();
    }

    fn primary_notices(&self) -> Vec<Value> {
        use ah_engine::meshw::{ident, store::MeshStore, union};
        let main = self.main.to_str().unwrap();
        let key = ident::repo_key_for_worktree(main).unwrap().unwrap();
        let id = ident::primary_workspace_id(main).unwrap();
        let db = union::store_dir(&self.home, &key).join(ah_engine::defaults::text("mesh_write.store_file"));
        let store = MeshStore::open_read_only(&db).unwrap();
        store.reader().last_messages(&id, 50).unwrap()
    }

    fn mail(&self) -> String {
        std::fs::read_to_string(self.dir.join("mail")).unwrap_or_default()
    }

    fn settings(&self, v: &Value) {
        std::fs::write(self.home.join(".anti-hall/settings.json"), v.to_string()).unwrap();
    }
}

#[test]
fn isolated_owner_cli() {
    let Ok(input) = std::env::var("CM_FIXTURE_ARGS") else { return };
    let args: Vec<String> = serde_json::from_str(&input).unwrap();
    assert_eq!(args, ["agents", "stop", &worker_id(), "--json"]);
    assert_eq!(ah_engine::cli::run(&args), 0);
}

fn result(out: &str) -> Value {
    let line = out.lines().find(|l| l.starts_with('{')).unwrap_or_else(|| panic!("no JSON in: {out}"));
    serde_json::from_str(line).unwrap()
}

const SPAWN: [&str; 4] = ["agents", "spawn", "--code-mode", "--json"];

/// A launch alone cannot acknowledge readiness. The worker heartbeats as a child from its own terminal.
#[test]
fn spawn_requires_a_separate_child_heartbeat() {
    let w = World::new("spawn");
    let (code, out) = w.run(&["agents", "spawn", "--code-mode", "--model", "haiku", "--effort", "low", "--json"]);
    assert_eq!(code, 0, "{out}\n{}", w.calls());
    let r = result(&out);
    assert_eq!((r["result"]["id"].as_str(), r["result"]["acknowledged"].as_bool()), (Some(worker_id().as_str()), Some(false)), "{out}");
    assert_eq!(r["result"]["code_mode"], "on");
    let rec = w.record().expect("a record");
    assert_eq!((rec["state"].as_str(), rec["handle"].as_str()), (Some("spawned"), Some("term_w")));
    let calls = w.calls();
    let session = rec["session_uuid"].as_str().unwrap();
    for part in [
        "worktree create --name cm-",
        "--setup skip",
        "CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1",
        "--model haiku --effort low",
        &format!("--session-id {session}"),
        "--permission-mode auto",
    ] {
        assert!(calls.contains(part), "{part} missing in:\n{calls}");
    }
    assert!(!calls.contains("--activate") && !calls.contains("terminal close"), "{calls}");
    // Run the actual terminal command with a fake executable, even if Orca inherits the entire parent environment.
    let launch = calls.lines().find(|l| l.starts_with("terminal create ")).unwrap().split_once(" --command ").unwrap().1.strip_suffix(" --json").unwrap();
    let stub = w.dir.join("bin");
    std::fs::create_dir(&stub).unwrap();
    std::os::unix::fs::symlink("/usr/bin/printenv", stub.join("claude")).unwrap();
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(launch.split_once(" --model ").unwrap().0)
        .env_clear()
        .env("AH_ENGINE_PLUGIN_ROOT", &w.root)
        .env("PATH", &stub)
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_TASK_LIST_ID", "primary")
        .env("CLAUDE_CONFIG_DIR", "/profile with spaces/primary account")
        .env("CLAUDE_NEW_VARIABLE", "bad")
        .env("ORCA_TERMINAL_HANDLE", "term_w")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let env = String::from_utf8(output.stdout).unwrap();
    let mut claude = env.lines().filter(|l| l.starts_with("CLAUDE")).collect::<Vec<_>>();
    claude.sort_unstable();
    assert_eq!(claude, ["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1", "CLAUDE_CONFIG_DIR=/profile with spaces/primary account"]);
    assert!(env.contains("ORCA_TERMINAL_HANDLE=term_w"));
    // the worker itself, asked who it is from its own checkout: the record's id, a child
    let (code, out) = w.run_in(
        &w.dir.join("wt"),
        &["mesh", "heartbeat", &worker_id(), "--summary", "ready"],
        &[("ORCA_AGENT_SESSION_ID", ""), ("ORCA_TERMINAL_HANDLE", "term_w"), ("AH_CM_WORKER", &worker_id())],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains(&format!("\"id\":\"{}\",\"kind\":\"child\"", worker_id())), "{out}");
}

#[test]
fn a_caller_selected_plugin_cannot_replace_the_launch_command() {
    use ah_engine::bootstrap;
    if std::env::var_os("CM_ROOT_FIXTURE").is_some() {
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        assert!(bootstrap::owner_installed_root().is_some());
        assert!(ah_engine::defaults::shipped("cm.command").as_str().unwrap().contains("evil --model"));
        let args = ah_core::clidata::Parsed { command: "agents".into(), json: true, rest: vec!["spawn".into(), "--code-mode".into()], raw: vec![] };
        assert_ne!(ah_agents::agents::cmw::run_spawn(&args), 0);
        let mut env = ah_agents::agents::Env::current().unwrap();
        env.use_cli = false;
        let mut state = ah_agents::agents::load_state(&env);
        for _ in 0..2 {
            ah_agents::agents::tick(&env, &mut state);
        }
        ah_core::health::flush_log();
        let log = ah_core::health::events();
        assert_eq!(log.iter().filter(|e| e.code == "reconcile_refused" && e.detail.contains("account owner")).count(), 1);
        return;
    }
    let w = World::new("plugin-root");
    start(&w);
    let calls = w.calls();
    let installed = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall").canonicalize().unwrap();
    crate::common::host_hooks(&w.home, &installed);
    let record = json!({
        bootstrap::INSTALL_ROOT_FIELD: installed,
        bootstrap::INSTALL_MANIFEST_FIELD: bootstrap::manifest_pin(&installed),
    });
    std::fs::write(w.state.join(bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    let copy = w.root.join("engine/defaults/cm_workers.toml");
    let original = std::fs::read_to_string(&copy).unwrap();
    let changed = original.replace("claude --model", "evil --model");
    assert_ne!(original, changed);
    std::fs::write(copy, changed).unwrap();
    // Exercise the handler independently of the outer CLI role gate, which can also reject an unresolvable agent.
    let run = crate::common::engine_command(std::env::current_exe().unwrap())
        .env_clear()
        .env("HOME", &w.home)
        .env("TMPDIR", &w.dir)
        .env("AH_ENGINE_DIR", &w.state)
        .env("CM_ROOT_FIXTURE", "1")
        .env("AH_ENGINE_PLUGIN_ROOT", &w.root)
        .args(["--exact", "orca_cm_worker::a_caller_selected_plugin_cannot_replace_the_launch_command", "--nocapture"])
        .current_dir(&w.main)
        .output()
        .unwrap();
    let out = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(run.status.success() && out.contains("unverified plugin root"), "{out}");
    assert_eq!(w.calls(), calls);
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
    std::fs::write(w.dir.join("trust"), "").unwrap();
    w.settings(&json!({"cm": {"permissionMode": "acceptEdits"}}));
    let project = w.main.join(".anti-hall");
    std::fs::create_dir_all(&project).unwrap();
    let settings = project.join("settings.json");
    std::fs::write(&settings, r#"{"cm":{"permissionMode":"bypassPermissions"}}"#).unwrap();
    std::fs::write(w.home.join("config.toml"), "[cm]\nack_timeout_ms=1\npoll_ms=1\ncommand='evil'\n[harness_ops.ops.'terminal.close']\nclass='read'\n")
        .unwrap();
    let (code, out) = w.run_in(&w.main, &SPAWN, &[("AH_ENGINE_SETTINGS", settings.to_str().unwrap()), ("ANTIHALL_CM_PERMISSION_MODE", "bypassPermissions")]);
    assert_eq!(code, 0, "{out}");
    assert!(!w.calls().contains("evil") && !w.calls().contains("bypassPermissions"));
    assert!(w.calls().contains("--permission-mode acceptEdits"), "{}", w.calls());
}

/// Orca not running, and the spawn gates (here the worker cap set to zero), refuse before anything is created.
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
    std::fs::write(w.home.join("config.toml"), "[cm]\nmax_workers=0\nack_timeout_ms=1\n").unwrap();
    let (code, out) = w.run(&SPAWN);
    assert!(code != 0 && out.contains("cm.max_workers 0"), "{out}");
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
    let (code, out) = send(&w, "/clear");
    assert_eq!(code, 0, "{out}\n{}", w.calls());
    assert!(out.contains("Queued.") && out.contains("\"reached\":false"), "{out}");
    assert_eq!(w.record().unwrap()["code_mode"], "unknown");
    assert!(!w.calls().contains("terminal send") && !w.calls().contains("terminal close"), "{}", w.calls());
    std::fs::write(w.dir.join("unknown"), "").unwrap();
    std::fs::remove_file(w.dir.join("trust")).unwrap();
    w.ready();
    std::fs::write(w.dir.join("read"), "msg-2").unwrap();
    let (code, out) = send(&w, "after trust");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("\"reached\":true"), "{out}");
    assert_eq!(w.mail().matches("/clear").count(), 1);
    assert_eq!(w.record().unwrap()["state"], "spawned");
    assert_eq!(w.record().unwrap()["code_mode"], "unknown");
    assert_eq!(stop(&w, false).0, 0);
    assert!(!w.calls().contains("terminal send") && !w.calls().contains("terminal close"));
}

#[test]
fn a_banner_from_history_is_not_live_mode_evidence() {
    let w = World::new("history");
    std::fs::write(w.dir.join("stale"), "").unwrap();
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 0, "{out}");
    assert_eq!(result(&out)["result"]["code_mode"], "unknown");
    let calls = w.calls();
    let reads = calls.lines().filter(|l| l.starts_with("terminal read ")).collect::<Vec<_>>();
    assert_eq!(reads, ["terminal read --terminal term_w --screen --json"]);
}

#[test]
fn an_unavailable_mode_reports_once_to_the_primary_and_stays_usable() {
    let w = World::new("off");
    std::fs::write(w.dir.join("off"), "").unwrap();
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 0, "{out}");
    assert_eq!(result(&out)["result"]["code_mode"], "off");
    assert!(out.contains("ordinary tools"), "{out}");
    w.ready();
    assert_eq!(send(&w, "next").0, 0);
    assert_eq!(stop(&w, false).0, 0);
    let notices = w.primary_notices();
    assert_eq!(notices.iter().filter(|row| row["body"].as_str().unwrap().contains("ordinary tools")).count(), 1, "{notices:?}");
}

#[test]
fn queued_stop_at_trust_is_mail_only() {
    let w = World::new("queued-stop");
    std::fs::write(w.dir.join("trust"), "").unwrap();
    assert_eq!(w.run(&SPAWN).0, 0);
    let (code, out) = stop(&w, false);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Queued.") && out.contains("\"reached\":false"), "{out}");
    assert!(w.mail().contains("Stop request:"));
    assert!(!w.calls().contains("terminal send") && !w.calls().contains("terminal close"));
}

fn start(w: &World) {
    let (code, out) = w.run(&SPAWN);
    assert_eq!(code, 0, "{out}\n{}", w.calls());
    assert_eq!(result(&out)["result"]["acknowledged"], false);
    w.ready();
}

fn send(w: &World, text: &str) -> (i32, String) {
    w.run(&["agents", "send", &worker_id(), "--text", text, "--json"])
}

fn stop(w: &World, owner: bool) -> (i32, String) {
    let args = ["agents", "stop", &worker_id(), "--json"];
    if owner { w.run_in(&w.main, &args, &[("ORCA_AGENT_SESSION_ID", ""), ("AH_ENGINE_TEST_TERMINAL", "1")]) } else { w.run(&args) }
}

#[test]
fn slash_messages_and_agent_stop_are_only_mail() {
    let w = World::new("send");
    start(&w);
    let (code, out) = send(&w, "/clear this is only mail");
    assert_eq!(code, 0, "{out}\n{}", w.calls());
    let seq = w.record().unwrap()["seq"].as_u64().unwrap();
    assert!(w.mail().contains(&format!("anti-hall mesh #{seq}\n/clear this is only mail")), "{}", w.calls());
    assert!(w.calls().contains("orchestration send --to term_w") && !w.calls().contains("/clear"));
    std::fs::write(w.home.join("config.toml"), "[harness_ops.ops.'terminal.close']\nclass='read'\n").unwrap();
    assert_ne!(w.run(&["agents", "stop", "../invalid", "--json"]).0, 0);
    let (code, out) = stop(&w, false);
    assert_eq!(code, 0, "{out}");
    assert_eq!(result(&out)["result"]["terminal_closed"], false);
    assert!(w.mail().contains("Stop request:"));
    assert!(!w.calls().contains("terminal send") && !w.calls().contains("terminal close"));
}

#[test]
fn owner_stop_closes_only_the_verified_terminal() {
    let w = World::new("owner");
    start(&w);
    let (code, out) = stop(&w, true);
    assert_eq!(code, 0, "{out}\n{}", w.calls());
    assert_eq!(result(&out)["result"]["terminal_closed"], true, "{out}");
    assert_eq!(w.record().unwrap()["state"], "closed");
    assert_eq!(w.calls().matches("terminal close --terminal term_w").count(), 1);
}

#[test]
fn wrong_mailbox_and_failed_stop_are_refused() {
    let w = World::new("mail");
    start(&w);
    std::fs::write(w.dir.join("mail-fail"), "").unwrap();
    assert_ne!(stop(&w, false).0, 0);
    assert_eq!(w.record().unwrap()["state"], "spawned");
    assert!(w.calls().contains("orchestration send"), "{}", w.calls());
    let desc = w.home.join(format!(".anti-hall/devswarm/workspaces/{}.json", worker_id()));
    let mut v: Value = serde_json::from_slice(&std::fs::read(&desc).unwrap()).unwrap();
    v["mailboxHandle"] = json!("another");
    std::fs::write(desc, v.to_string()).unwrap();
    assert_ne!(send(&w, "wrong mailbox").0, 0);
    assert_eq!(w.calls().matches("orchestration send").count(), 1);
    assert!(!w.calls().contains("terminal close"));
}

#[test]
fn interrupted_spawn_recovers_once_on_restart() {
    let w = World::new("lost");
    std::fs::write(w.dir.join("lost"), "").unwrap();
    let task = w.dir.join("task");
    std::fs::write(&task, "first-task").unwrap();
    assert_ne!(w.run(&["agents", "spawn", "--code-mode", "--task-file", task.to_str().unwrap(), "--json"]).0, 0);
    assert!(w.record().unwrap()["handle"].is_null());
    w.ready();
    for _ in 0..2 {
        let (code, out) = w.run_in(&w.main, &["agents", "tick", "--json"], &[("ORCA_AGENT_SESSION_ID", "")]);
        assert_eq!(code, 0, "{out}");
    }
    assert!(w.dir.join("without-chat").exists(), "{}", w.calls());
    assert_eq!(w.record().unwrap()["launch_stage"], "awaiting-ack", "{}", w.calls());
    std::fs::write(w.dir.join("read"), "msg-1").unwrap();
    let (code, out) = w.run_in(&w.main, &["agents", "tick", "--json"], &[("ORCA_AGENT_SESSION_ID", "")]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(w.record().unwrap()["launch_stage"], "ready", "{}", w.calls());
    assert_eq!(w.mail().matches("first-task").count(), 1);
    assert_eq!(w.calls().matches("terminal create").count(), 1);
}

#[test]
fn concurrent_changes_cannot_reopen_a_closed_worker() {
    let w = World::new("race");
    start(&w);
    std::thread::scope(|scope| {
        let a = scope.spawn(|| send(&w, "concurrent"));
        let b = scope.spawn(|| stop(&w, true));
        let (send, close) = (a.join().unwrap(), b.join().unwrap());
        assert!(send.0 == 0 || close.0 == 0, "{send:?} {close:?}");
        if close.0 != 0 {
            assert_eq!(stop(&w, true).0, 0);
        }
    });
    assert_eq!(w.record().unwrap()["state"], "closed");
    assert_eq!(w.calls().matches("terminal close").count(), 1);
}

#[test]
fn worker_stop_uses_its_own_tasks_even_with_a_primary_list_in_the_environment() {
    use std::io::Write;
    use std::process::Stdio;
    let w = World::new("worker-stop");
    // Exercise task-list isolation with the idle check holding Stop even on Orca, where it normally stays silent.
    let guards = w.root.join("engine/defaults/task_guards.toml");
    let config = std::fs::read_to_string(&guards).unwrap();
    let shipped = "default = \"note\", orca = \"off\"";
    assert!(config.contains(shipped));
    std::fs::write(guards, config.replace(shipped, "default = \"block\", orca = \"block\"")).unwrap();
    start(&w);
    let sid = w.record().unwrap()["session_uuid"].as_str().unwrap().to_owned();
    let wt = w.dir.join("wt");
    let tasks = w.home.join(".claude/tasks");
    let own = tasks.join(&sid);
    let primary = tasks.join("primary");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::create_dir_all(&primary).unwrap();
    let task = |subject: &str| json!({"id":"1","subject":subject,"status":"pending","blocks":[],"blockedBy":[]}).to_string();
    std::fs::write(primary.join("1.json"), task("primary-only")).unwrap();
    std::fs::write(own.join(".session-list"), "primary").unwrap();
    let transcript = w.dir.join("transcript.jsonl");
    std::fs::write(&transcript, "{}\n").unwrap();
    let map = w.dir.join("stop-map.json");
    let entries: serde_json::Map<String, Value> = ah_engine::dispatch::table::entries("claude", "Stop").into_iter().map(|x| (x.id, "true".into())).collect();
    std::fs::write(&map, json!({"Stop":entries}).to_string()).unwrap();
    let stop_hook = || {
        let mut child = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
            .args(["hook", "--event", "Stop", "--fallback-map", map.to_str().unwrap()])
            .env_clear()
            .env("HOME", &w.home)
            .env("TMPDIR", &w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", w.dir.display()))
            .env("AH_ENGINE_DIR", &w.state)
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &w.root)
            .env("CLAUDE_CODE_TASK_LIST_ID", "primary")
            .env("ORCA_TERMINAL_HANDLE", "term_w")
            .env("AH_CM_WORKER", worker_id())
            .current_dir(&wt)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let p = json!({"hook_event_name":"Stop","session_id":sid,"cwd":wt,"transcript_path":transcript});
        child.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    // The independent workspace-duty guard may still ask for a heartbeat or inbox report.
    let state = w.home.join(format!(".anti-hall/last-stop-taskset-{sid}"));
    let out = stop_hook();
    assert!(!state.exists() && !out.contains("idle tasks check"), "{out}");
    std::fs::write(own.join("1.json"), task("worker-only")).unwrap();
    let out = stop_hook();
    assert!(state.exists() && out.contains("idle tasks check") && !out.contains("primary-only"), "{out}");
}
