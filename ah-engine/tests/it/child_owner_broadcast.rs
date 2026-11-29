//! An unread owner broadcast (urgent or needing a reply) is pushed into a child's prompt as an order, once per row. Drives the shipped
//! `devswarm-child-turn` check and `mesh send` in a scratch checkout with a real store: the owner's urgent broadcast renders the order,
//! the same seq on the next turn renders nothing, and another child's urgent broadcast or a calm owner broadcast renders no order.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const CHILD_ENV: [(&str, &str); 4] =
    [("DEVSWARM_REPO_ID", "r1"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "b-1"), ("DEVSWARM_AI_AGENT", "claude")];
const ORDER: &str = "the owner broadcast to every workspace";

struct Child {
    dir: PathBuf,
    repo: PathBuf,
}

impl Child {
    fn new(name: &str) -> Child {
        let dir = crate::common::testtmp::path(format!("aha-ownerbc-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(dir.join(".anti-hall/ah-engine")).unwrap();
        assert!(Command::new("git").args(["init", "-q"]).arg(&repo).status().unwrap().success());
        Child { dir, repo }
    }

    fn base(&self, c: &mut Command) {
        c.env_clear()
            .env("AH_ENGINE_PLUGIN_ROOT", std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("AH_ENGINE_DIR", self.dir.join(".anti-hall/ah-engine"));
    }

    /// `ah-engine mesh send` from `sender` (None: the child itself) in the scratch checkout; the send refreshes the summary.
    fn send(&self, sender: Option<&str>, args: &[&str]) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["mesh", "send"]).args(args).current_dir(&self.repo);
        self.base(&mut c);
        match sender {
            Some(s) => c.env("AH_MESH_SENDER", s),
            None => c.envs(CHILD_ENV.iter().copied()),
        };
        let out = c.output().unwrap();
        assert!(out.status.success(), "send {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }

    fn turn(&self) -> String {
        let p = serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":"s1","cwd":self.repo,"transcript_path":self.dir.join("t.jsonl")});
        let mut c = Command::new(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", "devswarm-child-turn"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.base(&mut c);
        c.envs(CHILD_ENV.iter().copied());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        String::from_utf8_lossy(&ch.wait_with_output().unwrap().stdout).to_string()
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

#[test]
fn an_owner_broadcast_row_is_pushed_into_the_childs_turn_once() {
    let c = Child::new("once");
    c.turn(); // registers the child in the project's store
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "stop and report now"]);
    let first = c.turn();
    assert!(first.contains(ORDER) && first.contains("stop and report now"), "the order is not rendered: {first}");
    assert!(first.contains("--reply-to"), "the order does not name the seq to reply to: {first}");
    let second = c.turn();
    assert!(!second.contains(ORDER), "the same seq is rendered again: {second}");
    // a new row speaks, the old one stays silent
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "second order"]);
    let third = c.turn();
    assert!(third.contains("second order") && !third.contains("stop and report now"), "only the new row speaks: {third}");
}

#[test]
fn another_childs_broadcast_and_a_calm_owner_broadcast_are_no_order() {
    let c = Child::new("none");
    c.turn();
    c.send(None, &["--broadcast", "--urgency", "urgent", "--message", "child urgent fyi"]);
    c.send(Some("admin"), &["--broadcast", "--message", "owner calm fyi"]);
    let out = c.turn();
    assert!(!out.contains(ORDER) && !out.contains("child urgent fyi"), "an order without an urgent owner row: {out}");
}
