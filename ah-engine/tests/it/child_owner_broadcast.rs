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
    plugin: PathBuf,
    /// The child's own linked worktree of `repo` (the Primary is `repo` itself).
    child: PathBuf,
}

impl Child {
    fn new(name: &str) -> Child {
        let dir = crate::common::testtmp::path(format!("aha-ownerbc-{name}-{}", std::process::id()));
        ah_engine::discard::harmless(std::fs::remove_dir_all(&dir));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(dir.join(".anti-hall/ah-engine")).unwrap();
        assert!(Command::new("git").args(["init", "-q"]).arg(&repo).status().unwrap().success());
        let git = |args: &[&str]| {
            let st = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t.invalid"]).arg("-C").arg(&repo).args(args).status().unwrap();
            assert!(st.success(), "git {args:?}");
        };
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        let child = dir.join("child");
        git(&["worktree", "add", "-q", child.to_str().unwrap(), "-b", "feat/x"]);
        let plugin = dir.join("plugin");
        copy_plugin(&crate::common::plugin_root(), &plugin);
        let fixture = Child { dir, repo, plugin, child };
        fixture.agent_matchers("anti-hall-owner-broadcast-fixture-agent");
        fixture
    }

    /// Keep real Claude/Codex runners outside the fixture's agent identities. Only the scratch copy changes.
    fn agent_matchers(&self, name: &str) {
        let file = self.plugin.join("engine/defaults/mesh_identity.toml");
        let mut config = std::fs::read_to_string(&file).unwrap();
        for (key, value) in [
            ("agent_ancestor_names", format!("[{}]", serde_json::to_string(name).unwrap())),
            ("agent_ancestor_path_patterns", r#"["/anti-hall-owner-broadcast-fixture-agent/"]"#.into()),
            ("agent_ancestor_signing_ids", r#"{ FIXTURE = ["fixture.agent"] }"#.into()),
        ] {
            let section = config.find(&format!("[mesh_identity.{key}]\n")).unwrap();
            let start = section + config[section..].find("\nvalue = ").unwrap() + 1;
            let end = start + config[start..].find('\n').unwrap();
            config.replace_range(start..end, &format!("value = {value}"));
        }
        std::fs::write(file, config).unwrap();
    }

    fn base(&self, c: &mut Command) {
        c.env_clear()
            .env("AH_ENGINE_PLUGIN_ROOT", &self.plugin)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("AH_ENGINE_DIR", self.dir.join(".anti-hall/ah-engine"));
    }

    /// `ah-engine mesh send` from `sender` (None: the child itself) in the scratch checkout; the send refreshes the summary.
    fn send(&self, sender: Option<&str>, args: &[&str]) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["mesh", "send"]).args(args).current_dir(if sender.is_some() { &self.repo } else { &self.child });
        self.base(&mut c);
        match sender {
            Some(s) => c.env("AH_MESH_SENDER", s),
            None => c.envs(CHILD_ENV.iter().copied()),
        };
        let out = c.output().unwrap();
        assert!(out.status.success(), "send {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }

    /// `ah-engine mesh <args>` run as the child in its own worktree; the JSON it prints.
    fn mesh(&self, args: &[&str]) -> serde_json::Value {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.arg("mesh").args(args).current_dir(&self.child).stdin(Stdio::null());
        self.base(&mut c);
        c.envs(CHILD_ENV.iter().copied());
        let out = c.output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("mesh {args:?}: {e}: {}", String::from_utf8_lossy(&out.stdout)))
    }

    /// The child's `read-primary`; the words of the `ackCommand` it returns (the verb after the launcher path).
    fn read(&self) -> Vec<String> {
        let read = self.mesh(&["inbox", "read-primary", "b-1"]);
        let ack = read["ackCommand"].as_str().unwrap_or_else(|| panic!("no ackCommand: {read}")).to_string();
        let rest = ack.rsplit_once('\'').map_or(ack.as_str(), |(_, r)| r);
        let words: Vec<String> = rest.split_whitespace().map(str::to_string).collect();
        assert_eq!(words.first().map(String::as_str), Some("mesh"), "ackCommand shape: {ack}");
        words[1..].to_vec()
    }

    /// Run an `ackCommand` the child got from [`read`](Self::read).
    fn ack(&self, words: &[String]) {
        let refs: Vec<&str> = words.iter().map(String::as_str).collect();
        assert_eq!(self.mesh(&refs)["ok"], serde_json::json!(true));
    }

    fn turn(&self) -> String {
        self.turn_as("s1")
    }

    /// The Primary's own prompt turn (the checkout itself, no child env): the owner-chat order it renders.
    fn primary_turn(&self) -> String {
        let p = serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":"p1","prompt":"hi","cwd":self.repo,"transcript_path":self.dir.join("pt.jsonl")});
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", "devswarm-parent-inbox"]).current_dir(&self.repo).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.base(&mut c);
        c.env("AH_ENGINE_DISPATCH_IN_PROCESS", "1").env("ANTIHALL_DEVSWARM_SUPERVISOR", "on").env("CLAUDE_PLUGIN_ROOT", &self.dir);
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
    }

    /// One hook check of the Primary's checkout (`check <name>`), the output it printed.
    fn primary_check(&self, name: &str, payload: serde_json::Value) -> String {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", name]).current_dir(&self.repo).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.base(&mut c);
        c.env("AH_ENGINE_DISPATCH_IN_PROCESS", "1").env("ANTIHALL_DEVSWARM_SUPERVISOR", "on").env("CLAUDE_PLUGIN_ROOT", &self.dir);
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
    }

    /// The Primary's Stop through the parent gate.
    fn primary_stop(&self) -> String {
        let t = self.dir.join("pstop.jsonl");
        std::fs::write(&t, "").unwrap();
        let details = self.dir.join(".anti-hall/block-details/devswarm-parent-gate-session.md");
        ah_engine::discard::harmless(std::fs::remove_file(&details));
        let out = self.primary_check(
            "devswarm-parent-gate",
            serde_json::json!({"hook_event_name":"Stop","session_id":"p1","cwd":self.repo,"transcript_path":t,"stop_hook_active":false}),
        );
        format!("{out}{}", std::fs::read_to_string(&details).unwrap_or_default())
    }

    /// Every backticked command of `out` that starts with the engine path, JSON-unescaped; `<path>` is filled with `file`.
    fn commands(out: &str, file: &str) -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(out).unwrap_or_else(|e| panic!("hook output {e}: {out}"));
        let ctx = v["hookSpecificOutput"]["additionalContext"].as_str().expect("an additionalContext");
        ctx.split('`').skip(1).step_by(2).filter(|c| c.contains("ah-engine")).map(|c| c.replace("<path>", file)).collect()
    }

    /// Run a rendered command line as the agent would: in `cwd`, with `sender` (None: the child's env) and a clean environment.
    fn run_cmd(&self, cmd: &str, cwd: &std::path::Path, child: bool) -> (bool, String) {
        let installed = format!("{}/.anti-hall/ah-engine/bin/ah-engine", self.dir.display());
        let cmd = cmd.replace(&installed, env!("CARGO_BIN_EXE_ah-engine"));
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd).current_dir(cwd).stdin(Stdio::null());
        self.base(&mut c);
        if child {
            c.envs(CHILD_ENV.iter().copied());
        }
        let out = c.output().unwrap();
        (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }

    /// A prompt turn of session `sid` (a new session has no dedupe state).
    fn turn_as(&self, sid: &str) -> String {
        let p = serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":sid,"cwd":self.child,"transcript_path":self.dir.join("t.jsonl")});
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["check", "devswarm-child-turn"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        self.base(&mut c);
        c.envs(CHILD_ENV.iter().copied());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(p.to_string().as_bytes()).unwrap();
        String::from_utf8_lossy(&ch.wait_with_output().unwrap().stdout).to_string()
    }

    /// The transcript now holds what the hook emitted (as the host writes a delivered hook attachment).
    fn deliver(&self, out: &str) {
        let v: serde_json::Value = serde_json::from_str(out).unwrap_or_else(|e| panic!("hook output {e}: {out}"));
        let ctx = v["hookSpecificOutput"]["additionalContext"].as_str().expect("an additionalContext").to_string();
        let now = Command::new("date").args(["-u", "+%Y-%m-%dT%H:%M:%S.000Z"]).output().unwrap();
        let line = serde_json::json!({"type":"attachment","timestamp":String::from_utf8_lossy(&now.stdout).trim(),
            "attachment":{"type":"hook_additional_context","hookEvent":"UserPromptSubmit","content":[ctx]}});
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("t.jsonl")).unwrap();
        writeln!(f, "{line}").unwrap();
    }
}

fn copy_plugin(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_plugin(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), dest).unwrap();
        }
    }
}

/// A matched parent denies the owner identity even with all agent environment markers cleared.
#[test]
fn a_matched_agent_ancestor_cannot_send_as_admin() {
    let c = Child::new("agent-refused");
    let runner = std::env::current_exe().unwrap();
    c.agent_matchers(runner.file_name().unwrap().to_str().unwrap());
    let mut command = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    command.args(["mesh", "send", "--as", "admin", "--broadcast", "--message", "refused owner impersonation"]).current_dir(&c.repo);
    c.base(&mut command);
    let out = command.output().unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(2), "{result}");
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"], ah_engine::defaults::render("mesh_identity.msg_agent_refused", &[("name", &"admin")]));
}

impl Drop for Child {
    fn drop(&mut self) {
        ah_engine::discard::harmless(std::fs::remove_dir_all(&self.dir));
    }
}

/// The seq the order names (`--reply-to <seq>`).
fn seq_of(out: &str) -> String {
    out.split("--reply-to ").nth(1).and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).unwrap().to_string()
}

#[test]
fn an_owner_broadcast_row_is_pushed_into_the_childs_turn_once() {
    let c = Child::new("once");
    c.turn(); // registers the child in the project's store
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "stop and report now"]);
    let first = c.turn();
    assert!(first.contains(ORDER) && first.contains("stop and report now"), "the order is not rendered: {first}");
    assert!(first.contains("--reply-to") && first.contains("inbox read-primary b-1"), "the order lacks the reply and the acking read: {first}");
    // turn 2, with the transcript holding the order: the unread row is still unread, and nothing is repeated
    c.deliver(&first);
    let second = c.turn();
    assert!(!second.contains(ORDER), "the delivered order is repeated: {second}");
    let third = c.turn();
    assert!(!third.contains(ORDER), "and again: {third}");
    // a new row speaks, the old one stays silent
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "second order"]);
    let fourth = c.turn();
    assert!(fourth.contains("second order") && !fourth.contains("stop and report now"), "only the new row speaks: {fourth}");
}

/// A reply never clears a row (the reply names no row): only the child's acking read does, so a newer unread row is never dropped
/// because the child answered an older one.
#[test]
fn only_the_acking_read_clears_a_row_and_a_newer_unread_row_still_shows() {
    let c = Child::new("acked");
    c.turn();
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "order alpha"]);
    let seen = c.turn_as("sA");
    assert!(seen.contains("order alpha"), "{seen}");
    // the child replies to A, reads (A listed), then B lands before the ack
    c.send(None, &["--reply-to", &seq_of(&seen), "--message", "alpha done"]);
    let ack = c.read();
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "order beta"]);
    c.ack(&ack);
    let next = c.turn_as("sB");
    assert!(next.contains("order beta") && !next.contains("order alpha"), "B shows and A is cleared: {next}");
    // the child reads and acks B too: a new session shows neither
    let ack = c.read();
    c.ack(&ack);
    let last = c.turn_as("sC");
    assert!(!last.contains(ORDER), "an acked row is ordered again: {last}");
}

#[test]
fn the_owners_text_is_rendered_literally() {
    let c = Child::new("literal");
    c.turn();
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "use {holder} then {cli} and {id}"]);
    let out = c.turn();
    assert!(out.contains("use {holder} then {cli} and {id}"), "a placeholder in the owner's text was expanded: {out}");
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

/// The rendered order's own commands must run: the reply (no `mesh mesh`, no `--to` beside `--reply-to`) lands as a row to admin
/// carrying the reply target, and the acking read succeeds and returns its `ackCommand`.
#[test]
fn the_childs_rendered_order_commands_run_and_the_reply_reaches_admin() {
    let c = Child::new("cmds");
    c.turn();
    c.send(Some("admin"), &["--broadcast", "--urgency", "urgent", "--message", "report please"]);
    let out = c.turn();
    let file = c.dir.join("reply.txt");
    std::fs::write(&file, "child answer").unwrap();
    let cmds = Child::commands(&out, file.to_str().unwrap());
    assert!(cmds.iter().all(|x| !x.contains("mesh mesh") && !(x.contains("--to ") && x.contains("--reply-to"))), "{cmds:?}");
    let reply = cmds.iter().find(|x| x.contains("--reply-to")).unwrap_or_else(|| panic!("no reply command: {cmds:?}"));
    let (ok, o) = c.run_cmd(reply, &c.child, true);
    assert!(ok && o.contains("\"ok\":true"), "the reply command is refused: {reply}: {o}");
    assert!(o.contains("\"to\":\"admin\"") && o.contains("\"type\":\"direct\""), "the reply is not a direct row to admin: {o}");
    let read = cmds.iter().find(|x| x.contains("read-primary")).unwrap_or_else(|| panic!("no read command: {cmds:?}"));
    let (ok, o) = c.run_cmd(read, &c.child, true);
    assert!(ok && o.contains("ackCommand"), "the acking read is refused: {read}: {o}");
}

/// The Primary's owner-chat order: its reply command runs and lands as a row to admin.
#[test]
fn the_primarys_rendered_owner_chat_command_runs_and_the_reply_reaches_admin() {
    let c = Child::new("pcmds");
    c.turn(); // registers the child
    let mut reg = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    reg.args(["mesh", "register-primary", "--worktree", c.repo.to_str().unwrap(), "--session", "p1"]).current_dir(&c.repo);
    c.base(&mut reg);
    assert!(reg.output().unwrap().status.success(), "register-primary");
    c.send(Some("admin"), &["--to-primary", "--message", "owner direct to the primary"]);
    let out = c.primary_turn();
    assert!(out.contains("the owner wrote in the chat"), "no owner chat order: {out}");
    let file = c.dir.join("preply.txt");
    std::fs::write(&file, "primary answer").unwrap();
    let cmds = Child::commands(&out, file.to_str().unwrap());
    let reply = cmds.iter().find(|x| x.contains("--reply-to")).unwrap_or_else(|| panic!("no reply command: {cmds:?}"));
    assert!(!reply.contains("mesh mesh") && !reply.contains("--to "), "{reply}");
    let (ok, o) = c.run_cmd(reply, &c.repo, false);
    assert!(ok && o.contains("\"ok\":true"), "the reply command is refused: {reply}: {o}");
    assert!(o.contains("\"to\":\"admin\"") && o.contains("\"type\":\"direct\""), "the reply is not a direct row to admin: {o}");
}

/// The Primary's Stop hold for an owner row clears when it runs the rendered reply command: the PostToolUse Bash tracker must
/// recognise the engine form (`ah-engine mesh send --reply-to N`, no `devswarm` word) and record the reply to admin.
#[test]
fn the_owner_row_hold_clears_after_the_rendered_reply_command() {
    let c = Child::new("hold");
    c.turn();
    let mut reg = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    reg.args(["mesh", "register-primary", "--worktree", c.repo.to_str().unwrap(), "--session", "p1"]).current_dir(&c.repo);
    c.base(&mut reg);
    assert!(reg.output().unwrap().status.success(), "register-primary");
    c.send(Some("admin"), &["--to-primary", "--message", "owner direct to the primary"]);
    let order = c.primary_turn();
    let cmds = Child::commands(&order, "unused");
    let reply = cmds.iter().find(|x| x.contains("--reply-to")).unwrap_or_else(|| panic!("no reply command: {cmds:?}")).clone();
    assert!(reply.contains("--message \""), "the order does not name the inline --message form: {reply}");
    // the Primary reads its mail (read-primary + the ackCommand), so only the unanswered owner row can still hold Stop
    let pid = ah_engine::meshw::ident::primary_workspace_id(c.repo.to_str().unwrap()).unwrap();
    let mut rd = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    rd.args(["mesh", "inbox", "read-primary", &pid]).current_dir(&c.repo).stdin(Stdio::null());
    c.base(&mut rd);
    let read: serde_json::Value = serde_json::from_slice(&rd.output().unwrap().stdout).expect("read-primary json");
    let ack = read["ackCommand"].as_str().unwrap_or_else(|| panic!("no ackCommand: {read}")).to_string();
    let (ok, o) = c.run_cmd(&ack, &c.repo, false);
    assert!(ok, "ack: {ack}: {o}");
    let held = c.primary_stop();
    assert!(held.contains("UNANSWERED QUESTION") && held.contains("admin"), "the gate does not hold Stop on the unanswered owner row: {held}");
    let (ok, o) = c.run_cmd(&reply, &c.repo, false);
    assert!(ok && o.contains("\"ok\":true"), "the reply command is refused: {reply}: {o}");
    // the PostToolUse the host would send for that Bash call
    let tracked = c.primary_check(
        "devswarm-parent-reply-tracker",
        serde_json::json!({"hook_event_name":"PostToolUse","session_id":"p1","cwd":c.repo,"tool_name":"Bash","tool_input":{"command":reply},"tool_response":{"stdout":o}}),
    );
    assert!(tracked.trim().is_empty(), "the tracker prints nothing: {tracked}");
    let released = c.primary_stop();
    assert!(!released.contains("UNANSWERED QUESTION") && !released.contains("block"), "the gate still holds after the reply: {released}");
}

/// The shipped role texts: no command prefixed `{cli} mesh` (the placeholder already ends in `mesh`), the child text carries the owner
/// exception to the ladder, and the Primary's text neither sends to itself nor tells it to heartbeat.
#[test]
fn the_role_texts_name_commands_the_engine_accepts() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine");
    for d in ["defaults", "defaults.pristine"] {
        let role = crate::common::defaults_text(dir.parent().unwrap(), d, "workspace_role.toml");
        let section = |name: &str| {
            let a = role.find(&format!("[devswarm_role.{name}]")).unwrap();
            let rest = &role[a + 1..];
            rest[..rest.find("\n[").unwrap_or(rest.len())].to_string()
        };
        let (child, parent) = (section("msg_base"), section("msg_base_parent"));
        assert!(child.contains("send --reply-to <seq>") && child.contains("owner (admin)"), "{d}: no owner exception in msg_base");
        assert!(!parent.contains("--to-primary") && !parent.contains("Report status"), "{d}: the Primary text sends to itself");
        assert!(!section("msg_wake_claude_parent").contains("with `--child`"), "{d}");
        for f in ["workspace_parent.toml", "small_guards.toml", "workspace_role.toml"] {
            let t = crate::common::defaults_text(dir.parent().unwrap(), d, f);
            assert!(!t.contains("{cli} mesh ") && !t.contains("mesh mesh") && !t.contains("--to admin --reply-to"), "{d}/{f}");
        }
    }
}

/// T-1123: `inbox read` is compact by default: a long broadcast body comes cut to its preview with a pointer to the full listing, the
/// ack boundary is the same, and `--full` lists the body whole.
#[test]
fn inbox_read_cuts_long_bodies_unless_full() {
    let c = Child::new("compact");
    c.turn(); // registers the child in the project's store
    let long = "y".repeat(9_000);
    let mut s = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    s.args(["mesh", "send", "--broadcast", "--message", &long]).current_dir(&c.repo);
    c.base(&mut s);
    let out = s.output().unwrap();
    assert!(out.status.success(), "send: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let body = |v: &serde_json::Value| v["broadcasts"].as_array().and_then(|b| b.iter().find_map(|r| r["message"].as_str().map(str::len))).unwrap_or(0);
    let compact = c.mesh(&["inbox", "read", "b-1"]);
    let max = ah_engine::defaults::num("mesh_wake.inbox_read_body_chars") as usize;
    assert!(body(&compact) > 0 && body(&compact) <= max, "cut to the preview: {}", body(&compact));
    assert!(compact["fullHint"].as_str().is_some_and(|h| h.contains("--full")), "names the full listing: {compact}");
    let full = c.mesh(&["inbox", "read", "b-1", "--full"]);
    assert_eq!(body(&full), long.len(), "--full lists it whole");
    assert!(full.get("fullHint").is_none());
    assert_eq!(compact["broadcastAckTarget"], full["broadcastAckTarget"], "the ack boundary does not depend on the cut");
}
