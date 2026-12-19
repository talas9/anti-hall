//! Closing a finished workspace end to end as an Orca Primary: the raw removal is blocked with a command, the Primary runs exactly that
//! command, and the checkout (with a submodule, an ignored secret file and a merged, deleted remote branch) is gone in one step. The job
//! that orders the close is run the same way. Real git repositories; a fake Orca whose `worktree rm` is the real `git worktree remove`.
//! The daemon's process proof of the Primary cannot be faked here: the adapter copy runs with the proof off, so the role lookup answers,
//! and the shipped allow lists are asserted under the proof in `roles.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FAKE_ORCA: &str = r##"#!/bin/sh
# a scripted Orca over real git checkouts; $0.child: the caller is a workspace
base=$(dirname "$0")
row() { printf '{"id":"repo::%s","path":"%s","branch":"refs/heads/x","displayName":"%s","isMainWorktree":%s,"lastActivityAt":1000,"identity":{"key":"wt2:%s"}}' "$base/$1" "$base/$1" "$1" "$2" "$1"; }
case "$1 $2" in
"worktree current") if [ -f "$0.child" ]; then r=$(row ws false); else r=$(row main true); fi; printf '{"ok":true,"result":{"worktree":%s}}\n' "$r";;
"worktree show") name=$(basename "$4"); main=false; [ "$name" = main ] && main=true
    if [ -d "$base/$name" ]; then printf '{"ok":true,"result":{"worktree":%s}}\n' "$(row "$name" $main)"; else echo '{"ok":false,"error":{"message":"no such worktree"}}'; exit 1; fi;;
"worktree list") list=$(row main true); for w in ws; do [ -d "$base/$w" ] && list="$list,$(row $w false)"; done; printf '{"ok":true,"result":{"worktrees":[%s],"truncated":false}}\n' "$list";;
"agent list") printf '{"ok":true,"result":{"agents":[{"orcaSessionId":"s1","kind":"chat","state":"done","worktreeId":"repo::%s/ws"}]}}\n' "$base";;
"worktree rm") echo "$*" >> "$0.removed"
    if git -C "$base/main" worktree remove "$base/${4#identity:wt2:}" 2>"$0.err"; then echo '{"ok":true}'; else echo '{"ok":false,"error":{"message":"git refused"}}'; exit 1; fi;;
*) echo '{"ok":false,"error":{"message":"unknown"}}'; exit 2;;
esac
"##;

struct World {
    dir: PathBuf,
    plugin_root: PathBuf,
    env: Vec<(String, String)>,
}

impl World {
    fn new(tag: &str) -> World {
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let dir = crate::common::testtmp::path(format!("wsc-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        let orca = dir.join("orca");
        std::fs::write(&orca, FAKE_ORCA).unwrap();
        std::fs::set_permissions(&orca, std::fs::Permissions::from_mode(0o755)).unwrap();
        // an owner's trusted copy of the plugin, with the fake Orca at the known location and the process proof off
        let (plugin, state, home) = (dir.join("plugin"), dir.join("state"), dir.join("home"));
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
        assert!(Command::new("cp").arg("-R").arg(shipped).arg(&plugin).status().unwrap().success());
        let (edited, _) = ah_engine::harness::load::dirs(&plugin);
        let text = std::fs::read_to_string(edited.join("orca.toml")).unwrap();
        let known = text.lines().find(|l| l.starts_with("known_locations =")).unwrap();
        let text = text.replace(known, &format!("known_locations = [{}]", json!(orca))).replace("primary_proof = \"lineage\"", "primary_proof = \"none\"");
        std::fs::write(edited.join("orca.toml"), text).unwrap();
        let sha = ah_engine::harness::load::load_from(&plugin, None).get("orca").unwrap().sha256.clone();
        let trust = state.join(ah_engine::defaults::text("harness.trust_file"));
        std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
        std::fs::write(trust, json!({ "orca": sha }).to_string()).unwrap();
        let record = json!({
            ah_engine::bootstrap::INSTALL_ROOT_FIELD: plugin.display().to_string(),
            ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&plugin),
        });
        std::fs::write(state.join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        // the tracker's state exists and is empty: a close is refused while that cannot be read
        let tracker = ah_engine::defaults::raw("agent_tracker.paths");
        let tdir = home.join(".anti-hall").join(tracker.str_field("dir"));
        std::fs::create_dir_all(&tdir).unwrap();
        std::fs::write(tdir.join(tracker.str_field("state")), serde_json::to_string(&ah_engine::agents::State::default()).unwrap()).unwrap();
        crate::common::host_hooks(&home, &plugin);
        let env = [
            ("PATH", std::env::var("PATH").unwrap()),
            ("HOME", home.display().to_string()),
            ("TMPDIR", dir.display().to_string()),
            ("AH_ENGINE_DIR", state.display().to_string()),
            ("AH_ENGINE_NOSPAWN", "1".into()),
            ("ORCA_AGENT_SESSION_ID", "primary-chat".into()),
            ("ORCA_CLI_COMMAND", orca.display().to_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_AUTHOR_NAME", "t".into()),
            ("GIT_AUTHOR_EMAIL", "t@example.com".into()),
            ("GIT_COMMITTER_NAME", "t".into()),
            ("GIT_COMMITTER_EMAIL", "t@example.com".into()),
            ("GIT_CONFIG_COUNT", "2".into()),
            ("GIT_CONFIG_KEY_0", "protocol.file.allow".into()),
            ("GIT_CONFIG_VALUE_0", "always".into()),
            ("GIT_CONFIG_KEY_1", "init.defaultBranch".into()),
            ("GIT_CONFIG_VALUE_1", "main".into()),
        ]
        .map(|(k, v)| (k.to_string(), v))
        .to_vec();
        let w = World { dir, env, plugin_root: plugin };
        for bare in ["remote.git", "sub.git"] {
            w.git("", &["init", "-q", "--bare", bare]);
        }
        w.git("", &["init", "-q", "seed"]);
        w.git("seed", &["commit", "-q", "--allow-empty", "-m", "lib"]);
        w.git("seed", &["push", "-q", "../sub.git", "HEAD:main"]);
        w.git("", &["init", "-q", "main"]);
        w.git("main", &["remote", "add", "origin", w.dir.join("remote.git").to_str().unwrap()]);
        w.git("main", &["submodule", "add", "-q", w.dir.join("sub.git").to_str().unwrap(), "lib"]);
        std::fs::write(w.dir.join("main/.gitignore"), ".env\n").unwrap();
        w.git("main", &["add", "."]);
        w.git("main", &["commit", "-qm", "base"]);
        w.git("main", &["push", "-q", "origin", "main"]);
        w.git("main", &["remote", "set-head", "origin", "main"]);
        w.git("main", &["worktree", "add", "-q", "../ws", "-b", "work"]);
        w.git("ws", &["submodule", "update", "--init", "-q"]);
        w.git("ws", &["commit", "-q", "--allow-empty", "-m", "work"]);
        w.git("ws", &["push", "-q", "-u", "origin", "work"]);
        // merged, and the remote branch deleted
        w.git("main", &["merge", "-q", "--ff-only", "work"]);
        w.git("main", &["push", "-q", "origin", "main", ":work"]);
        std::fs::write(w.dir.join("ws/.env"), "TOKEN=never-shown\n").unwrap();
        w
    }

    fn isolated<'a>(&self, cmd: &'a mut Command) -> &'a mut Command {
        cmd.env_clear().envs(self.env.iter().cloned()).env("AH_ENGINE_PLUGIN_ROOT", &self.plugin_root)
    }

    fn git(&self, cwd: &str, args: &[&str]) {
        let o = self.isolated(Command::new("git").current_dir(self.dir.join(cwd))).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }

    /// The engine, run in the Primary's checkout.
    fn engine(&self, words: &[&str], stdin: &str) -> (i32, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        self.isolated(&mut c).args(words).env("ANTIHALL_DEVSWARM_NAG_EVERY_MS", "1000").current_dir(self.dir.join("main"));
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    /// What the check `name` answers to the Bash command `cmd` of the Primary.
    fn hook(&self, name: &str, cmd: &str) -> (i32, String) {
        let p = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": self.dir.join("main"), "session_id": "s1"});
        self.engine(&["check", name], &p.to_string())
    }
}

/// The text after `start` up to the end of its line.
fn line_after<'a>(text: &'a str, start: &str) -> &'a str {
    let at = text.find(start).unwrap_or_else(|| panic!("`{start}` missing from `{text}`"));
    text[at..].lines().next().unwrap().split("\\n").next().unwrap().trim_end_matches(['"', '}', '`', '.'])
}

#[test]
fn the_primary_runs_the_command_it_was_given_and_the_workspace_is_closed() {
    let w = World::new("cmd");
    let ws = w.dir.join("ws");
    let (code, said) = w.hook("command", &format!("orca worktree rm --worktree 'id:repo::{}' --force", ws.display()));
    assert_ne!(code, 0, "{said}");
    assert!(!said.contains("ask the owner"), "{said}");
    // a long path moves the whole command into the saved details the message names
    let said = match said.find("(details: ~/") {
        Some(i) => std::fs::read_to_string(w.dir.join("home").join(said[i + 12..].split(')').next().unwrap())).unwrap(),
        None => said,
    };
    let cmd = line_after(&said, "ah-engine workspace archive");
    assert_eq!(cmd, format!("ah-engine workspace archive --id path:{}", ws.display()));
    for check in ["command", "engine-role-guard"] {
        let (code, said) = w.hook(check, cmd);
        assert_eq!(code, 0, "{check} refuses the command it ordered: {said}");
    }
    let words: Vec<&str> = cmd.split(' ').skip(1).collect();
    // a workspace cannot
    std::fs::write(w.dir.join("orca.child"), "").unwrap();
    let (code, said) = w.engine(&words, "");
    assert_eq!(code, 77, "{said}");
    std::fs::remove_file(w.dir.join("orca.child")).unwrap();
    // the Primary can, in one step
    let (code, said) = w.engine(&words, "");
    assert_eq!(code, 0, "{said}");
    assert!(!ws.exists() && said.contains("saved 1 git-ignored files") && !said.contains("never-shown"), "{said}");
    let saved = line_after(&said, &format!("{}/", w.dir.join("home/.anti-hall/orca/saved").display())).split(" (").next().unwrap().to_string();
    assert_eq!(std::fs::read_to_string(Path::new(&saved).join("files/.env")).unwrap(), "TOKEN=never-shown\n");
    assert_eq!(std::fs::read_to_string(w.dir.join("orca.removed")).unwrap(), "worktree rm --worktree identity:wt2:ws --json\n", "once, without --force");
    std::fs::remove_dir_all(&w.dir).ok();
}

#[test]
fn the_job_orders_the_primary_to_close_a_finished_workspace_only_while_it_can_be_closed() {
    let w = World::new("order");
    let main = w.dir.join("main");
    // the tracker's state: the Primary's session is this test's own (live) process
    let tracker = ah_engine::defaults::raw("agent_tracker.paths");
    let dir = w.dir.join("home/.anti-hall").join(tracker.str_field("dir"));
    std::fs::create_dir_all(&dir).unwrap();
    let agent = ah_engine::agents::Agent {
        id: "primary-session".into(),
        kind: ah_engine::agents::kind_name("main").into(),
        cwd: main.display().to_string(),
        pid: std::process::id(),
        last_output_ms: 1,
        ..Default::default()
    };
    let state = ah_engine::agents::State { agents: [("primary-session".to_string(), agent)].into(), ..Default::default() };
    std::fs::write(dir.join(tracker.str_field("state")), serde_json::to_string(&state).unwrap()).unwrap();
    let queue = dir.join(tracker.str_field("reminders")).join(format!("primary-session{}", tracker.str_field("queue_ext")));
    let ask = || {
        let (code, said) = w.engine(&["workspace", "orders", "--json"], "");
        assert_eq!(code, 0, "{said}");
        let rows: Vec<Value> = std::fs::read_to_string(&queue).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        (rows.len(), rows.last().map(|r| r["text"].as_str().unwrap().to_string()).unwrap_or_default(), said)
    };
    // finished, but a file is not committed: no order it could not carry out
    std::fs::write(w.dir.join("ws/new.txt"), "x").unwrap();
    let (n, _, said) = ask();
    assert_eq!(n, 0, "{said}");
    std::fs::remove_file(w.dir.join("ws/new.txt")).unwrap();
    let cmd = format!("ah-engine workspace archive --id repo::{}", w.dir.join("ws").display());
    let (n, text, said) = ask();
    assert!(n == 1 && text.contains(&cmd), "{said} {text}");
    // ignored: advice becomes an order
    for _ in 0..ah_engine::defaults::num("devswarm_act.nag_stuck_order_after") {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        ask();
    }
    let (_, text, said) = ask();
    assert!(text.starts_with("Do now: close workspace") && text.contains(&cmd) && !text.contains("ask the owner"), "{said} {text}");
    let (code, said) = w.engine(&cmd.split(' ').skip(1).collect::<Vec<_>>(), "");
    assert_eq!(code, 0, "{said}");
    let before = ask().0;
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(ask().0, before, "closed: no more orders");
    std::fs::remove_dir_all(&w.dir).ok();
}
