//! A fake Orca runtime for the rotation tests: a unix socket, its runtime file and its session store in one private folder. It answers
//! the one clear the engine may make and writes it as `clear <chat> <fence> <fingerprint>` to a calls file; any other request is written
//! as `other <method>`. `mode` (a file) picks the answer: sendfail (refused), rpcfail, senddoubt (no answer), sendlost (cleared, no
//! answer), sendgarbled, else completed.
#![allow(clippy::unwrap_used, clippy::expect_used)] // test code: a panic is the failure report

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The fake access key: no output, log or state file of the engine may ever hold it.
pub const KEY: &str = "fake-orca-key-5f1c";

pub struct FakeRuntime {
    pub dir: PathBuf,
}

/// A step whose failure changes nothing for the test (a scratch folder already gone, a client that hung up).
fn ignored<T, E>(_result: Result<T, E>) {}

impl Drop for FakeRuntime {
    fn drop(&mut self) {
        ignored(std::fs::remove_dir_all(&self.dir)); // its own scratch folder
    }
}

impl FakeRuntime {
    /// A runtime whose chat `chat` runs the Claude session `native`.
    pub fn start(chat: &str, native: &str, calls: &Path, mode: &Path) -> FakeRuntime {
        static N: AtomicU32 = AtomicU32::new(0);
        // a short path: a unix socket path holds about 100 bytes
        let dir = crate::testtmp::path(format!("ah-rt-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (socket, store) = (dir.join("s"), dir.join("agent-session-domain.db"));
        let meta =
            json!({"runtimeId": "rt1", "authToken": KEY, "transports": [{"kind": "websocket", "endpoint": "ws://x"}, {"kind": "unix", "endpoint": socket}]});
        std::fs::write(dir.join("orca-runtime.json"), meta.to_string()).unwrap();
        let db = rusqlite::Connection::open(&store).unwrap();
        db.execute_batch("CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, record_json TEXT NOT NULL, adopted_native_id TEXT)").unwrap();
        db.execute("INSERT INTO agent_session_records VALUES (?1, ?2, ?3)", (chat, r#"{"lease":{"runtimeFence":4}}"#, native)).unwrap();
        drop(db);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let (calls, mode) = (calls.to_path_buf(), mode.to_path_buf());
        std::thread::spawn(move || listener.incoming().flatten().for_each(|s| serve(s, &calls, &mode, &store)));
        FakeRuntime { dir }
    }
}

fn serve(mut stream: std::os::unix::net::UnixStream, calls: &Path, mode: &Path, store: &Path) {
    let mut line = String::new();
    if BufReader::new(&stream).read_line(&mut line).is_err() || line.is_empty() {
        return;
    }
    let v: Value = serde_json::from_str(&line).unwrap();
    let e = &v["params"]["envelope"];
    let known = v["authToken"] == KEY && v["method"] == "agentSession.conversationCommand" && v["params"]["command"] == "clear";
    let word = |x: &Value| x.as_str().unwrap_or_default().to_string();
    let row = if known {
        format!("clear {} {} {}", word(&e["sessionId"]), e["expectedRuntimeFence"], word(&e["payloadFingerprint"]))
    } else {
        format!("other {}", v["method"])
    };
    // what the engine had on record when the clear went out
    let scratch = calls.parent().unwrap();
    ignored(std::fs::copy(scratch.join("home/.anti-hall/auto-rotate/handled.json"), scratch.join("handled_at_send"))); // absent: the test that reads it says so
    writeln!(std::fs::OpenOptions::new().create(true).append(true).open(calls).unwrap(), "{row}").unwrap();
    let id = &v["id"];
    let reply = match std::fs::read_to_string(mode).unwrap_or_default().trim() {
        "sendfail" => json!({"id": id, "ok": true, "result": {"ok": false, "refusal": {"code": "busy", "message": "child work is running"}}}).to_string(),
        "rpcfail" => json!({"id": id, "ok": false, "error": {"code": "denied", "message": format!("bad key {KEY}")}}).to_string(),
        "senddoubt" => return,
        "sendlost" => {
            let rec = json!({"lease": {"runtimeFence": 5}, "conversationCommand": {"state": "completed", "operationId": e["clientOperationId"]}});
            rusqlite::Connection::open(store).unwrap().execute("UPDATE agent_session_records SET record_json = ?1", [rec.to_string()]).unwrap();
            return;
        }
        "sendgarbled" => "not json at all".to_string(),
        _ => json!({"id": id, "ok": true, "result": {"ok": true, "value": {"state": "completed"}}, "_meta": {"runtimeId": "rt1"}}).to_string(),
    };
    ignored(stream.write_all(format!("{{\"_keepalive\":true}}\n{reply}\n").as_bytes())); // a client that hung up needs no answer
}
