//! T-1150: a damaged, old or owner-edited role table, or a role guard whose script fails, never opens an owner-level call to a
//! subagent; the main session and every call that is not owner-level answer as before.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use ah_engine::harness::detect::RequestHarness;
use ah_engine::reqenv::RequestEnv;
use ah_engine::{defaults, roles};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

/// Owner-level calls the shipped matrix refuses to a subagent: one or two per kind of row.
const OWNER_CALLS: [&str; 11] = [
    "ah-engine afk on",
    "ah-engine back",
    "ah-engine auto-rotate",
    "ah-engine account-usage",
    "ah-engine harness trust",
    "ah-engine workspace archive x",
    "ah-engine mesh dump",
    "ah-engine mesh spawn x",
    "ah-engine devswarm spawn x",
    "ah-engine restore x",
    "sh -c \"ah-engine settings set a b\"",
];

/// Calls that are not owner-level: every role keeps them whatever happens to the table or the guard.
const OPEN_CALLS: [&str; 5] = ["ah-engine status", "ah-engine mesh read", "ah-engine devswarm status", "ah-engine version", "git status"];

struct Plug {
    dir: PathBuf,
    root: PathBuf,
}

impl Plug {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("role-floor-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("home/.anti-hall")).unwrap();
        let root = dir.join("plugin");
        copy_tree(&plugin().join("engine"), &root.join("engine"));
        copy_tree(&plugin().join("hooks"), &root.join("hooks"));
        Plug { dir, root }
    }

    fn roles_file(&self) -> PathBuf {
        self.root.join("engine/defaults/roles.toml")
    }

    /// An owner-edited or older matrix: `rows` replace every row of the shipped one.
    fn matrix(self, rows: &str) -> Self {
        let text = std::fs::read_to_string(self.roles_file()).unwrap();
        let at = text.find("[roles.matrix]").unwrap();
        let value = at + text[at..].find("\nvalue = ").unwrap() + 1;
        let end = value + text[value..].find('\n').unwrap();
        let next = format!("{}value = {{ {rows} }}{}", &text[..value], &text[end..]);
        std::fs::write(self.roles_file(), next).unwrap();
        self
    }

    /// A matrix that predates every owner-level row.
    fn old(tag: &str) -> Self {
        Plug::new(tag).matrix(r#"status = { group = "resources", roles = ["subagent", "workspace", "codex", "main"] }"#)
    }

    /// Unreadable, with no last-known-good copy: the pinned fallback answers.
    fn unreadable(tag: &str) -> Self {
        let p = Plug::new(tag);
        std::fs::write(p.roles_file(), "not valid TOML = [\n").unwrap();
        p
    }

    fn guard_script(self, text: &str) -> Self {
        std::fs::write(self.root.join("engine/logic/engine-role-guard.js"), text).unwrap();
        self
    }

    fn run(&self, argv: &[&str], payload: &Value, env: &[(&str, &str)]) -> (i32, String) {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(argv)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.dir.join("home"))
            .env("AH_ENGINE_DIR", self.dir.join("state"))
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_DISPATCH_IN_PROCESS", "1")
            .env("ANTIHALL_INGEST_DRY_RUN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &self.root)
            .env("CLAUDE_PLUGIN_ROOT", &self.root)
            .envs(env.iter().copied())
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    }

    fn check(&self, cmd: &str, extra: &Value) -> (i32, String) {
        self.run(&["check", "engine-role-guard"], &payload(cmd, extra), &[])
    }

    /// The command line's own judge on this plugin copy, as a caller of `role`.
    fn cli(&self, role: &'static str, verb: &str, args: &[&str]) -> Result<(), String> {
        judge_at(&self.root, role, verb, args)
    }
}

impl Drop for Plug {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy_tree(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// One (role, verb, arguments) question for the judge of the command line.
type Call = (&'static str, String, Vec<String>);

/// The answers of the plugin at `root`, all from one load of its files.
fn judge_all(root: &Path, calls: &[Call]) -> Vec<Result<(), String>> {
    defaults::init().unwrap();
    let env = RequestEnv::from_pairs([("HOME", "/isolated-role-floor")]);
    let one = |(role, verb, args): &Call| roles::check_for(role, verb, args, &env, &RequestHarness::default());
    defaults::with_root(root, None, || calls.iter().map(one).collect()).unwrap()
}

fn judge_at(root: &Path, role: &'static str, verb: &str, args: &[&str]) -> Result<(), String> {
    judge_all(root, &[(role, verb.to_string(), args.iter().map(|a| a.to_string()).collect())]).remove(0)
}

fn every_call(who: &[&'static str]) -> Vec<Call> {
    shipped_calls().into_iter().flat_map(|(verb, args)| who.iter().map(move |r| (*r, verb.clone(), args.clone()))).collect()
}

const ALL_ROLES: &[&str] = &["subagent", "workspace", "unresolved", "codex", "main"];

/// [`every_call`] cut to the owner-level ones: an owner argument, or any call of an owner-only row.
fn owner_calls(who: &[&'static str]) -> Vec<Call> {
    let bare: Vec<Call> = every_call(&["subagent", "workspace"]).into_iter().filter(|(_, _, a)| a.is_empty()).collect();
    let refused: Vec<_> = bare.iter().zip(judge_all(&plugin(), &bare)).filter(|(_, got)| got.is_err()).map(|(c, _)| c).collect();
    let only: Vec<&String> = refused.iter().filter(|c| refused.iter().filter(|o| o.1 == c.1).count() == 2).map(|c| &c.1).collect();
    every_call(who).into_iter().filter(|(_, verb, args)| !args.is_empty() || only.contains(&verb)).collect()
}

fn payload(cmd: &str, extra: &Value) -> Value {
    let mut p = json!({"session_id": "s1", "cwd": "/tmp", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

fn subagents() -> [Value; 2] {
    [
        json!({"agent_id": "a1", "agent_type": "general-purpose"}),
        json!({"agent_id": "a1", "agent_type": "general-purpose", "turn_id": "t1", "model": "gpt-5-codex"}),
    ]
}

/// Main-session payloads, the empty and null agent markers included.
fn mains() -> [Value; 3] {
    [json!({}), json!({"agent_id": null, "agent_type": null}), json!({"turn_id": "t1", "model": "gpt-5-codex"})]
}

/// Every (verb, arguments) the shipped matrix holds as owner-level: each owner argument, or the bare verb of an owner-only row.
fn shipped_calls() -> Vec<(String, Vec<String>)> {
    let text = std::fs::read_to_string(plugin().join("engine/defaults/roles.toml")).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    let mut out = Vec::new();
    for (verb, row) in doc["roles"]["matrix"]["value"].as_table().unwrap() {
        out.push((verb.clone(), Vec::new()));
        for a in row.get("owner_args").and_then(|a| a.as_array()).into_iter().flatten() {
            out.push((verb.clone(), vec![a.as_str().unwrap().to_string()]));
        }
    }
    out
}

/// The subagent, child and unresolved answers of `root` that are looser than the shipped table's.
fn looser_than_shipped(root: &Path, calls: &[Call]) -> Vec<String> {
    let (shipped, other) = (judge_all(&plugin(), calls), judge_all(root, calls));
    let looser = calls.iter().zip(shipped.iter().zip(&other)).filter(|(_, (s, o))| s.is_err() && o.is_ok());
    looser.map(|((role, verb, args), _)| format!("{role}: {verb} {}", args.join(" "))).collect()
}

#[test]
fn the_pinned_fallback_is_never_looser_than_the_shipped_matrix() {
    let p = Plug::unreadable("pinned");
    assert!(shipped_calls().len() > 60, "the shipped matrix was not read");
    let looser = looser_than_shipped(&p.root, &every_call(ALL_ROLES));
    assert!(looser.is_empty(), "{} looser answers: {looser:#?}", looser.len());
}

#[test]
fn the_floor_equals_the_owner_level_rows_of_the_shipped_matrix() {
    let read = |file: &str| -> toml::Value { toml::from_str(&std::fs::read_to_string(plugin().join("engine/defaults").join(file)).unwrap()).unwrap() };
    let shipped = read("roles.toml");
    let owner: Vec<&str> = shipped["roles"]["owner_roles"]["value"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    let mut want = toml::Table::new();
    for (verb, row) in shipped["roles"]["matrix"]["value"].as_table().unwrap() {
        let owner_only = row["roles"].as_array().unwrap().iter().all(|r| owner.contains(&r.as_str().unwrap()));
        if owner_only || row.get("owner_args").is_some() {
            want.insert(verb.clone(), row.clone());
        }
    }
    assert_eq!(read("roles_owner.toml")["roles"]["matrix_floor"]["value"], toml::Value::Table(want));
}

/// The role matrix refuses the call.
const FORBIDDEN: &str = "is not available to subagent sessions";
/// The role guard could not run, so the call is held for now.
const HELD: &str = "could not run just now";

/// The owner calls refused to a subagent by the hook and by the command line's judge; open calls and the main session pass.
fn holds_the_floor(p: &Plug, refusal: &str) {
    // every run loads a plugin copy, so the Codex payload takes a sample and the Claude one the whole list
    for (sub, calls) in subagents().into_iter().zip([&OWNER_CALLS[..], &OWNER_CALLS[..3]]) {
        for cmd in calls {
            let (code, out) = p.check(cmd, &sub);
            assert_eq!(code, 2, "subagent {sub}: {cmd}: {out}");
            assert!(out.contains(refusal), "{cmd}: {out}");
        }
        // every call of one command is judged, so one run covers a whole list that must pass
        let (code, out) = p.check(&OPEN_CALLS.join("; "), &sub);
        assert_eq!(code, 0, "subagent {sub} keeps the calls that are not owner-level: {out}");
    }
    for main in mains() {
        let (code, out) = p.check(&OWNER_CALLS.join("; "), &main);
        assert_eq!(code, 0, "main {main}: {out}");
    }
}

/// On an old matrix: every owner-level call answers no looser than shipped, and the owner's roles answer exactly as shipped.
fn cli_holds_the_floor(p: &Plug) {
    let looser = looser_than_shipped(&p.root, &owner_calls(ALL_ROLES));
    assert!(looser.is_empty(), "{} looser answers: {looser:#?}", looser.len());
    let calls = every_call(&["codex", "main"]);
    for (call, (got, want)) in calls.iter().zip(judge_all(&p.root, &calls).into_iter().zip(judge_all(&plugin(), &calls))) {
        assert_eq!(got, want, "{call:?}");
    }
}

#[test]
fn an_old_matrix_without_the_rows_refuses_a_subagent_the_owner_calls() {
    let p = Plug::old("old");
    cli_holds_the_floor(&p);
    holds_the_floor(&p, FORBIDDEN);
}

#[test]
fn an_unreadable_matrix_without_a_last_known_good_copy_refuses_a_subagent_the_owner_calls() {
    let p = Plug::unreadable("unreadable");
    holds_the_floor(&p, FORBIDDEN);
}

#[test]
fn an_owners_explicit_row_wins_over_the_floor() {
    let p = Plug::new("explicit").matrix(r#"afk = { group = "agents", roles = ["subagent", "codex", "main"] }"#);
    assert_eq!(p.cli("subagent", "afk", &["on"]), Ok(()));
    assert_eq!(p.check("ah-engine afk on", &subagents()[0]).0, 0);
    assert_eq!(p.check("ah-engine back", &subagents()[0]).0, 2, "a row the edit dropped still holds");
}

/// A Code Mode worker is held by its own check even with the role switch off, so a missing row must not open it.
#[test]
fn an_old_matrix_still_holds_a_code_mode_worker_with_the_switch_off() {
    let p = Plug::old("worker");
    defaults::init().unwrap();
    let env = RequestEnv::from_pairs([("HOME", "/isolated-role-floor"), ("AH_CM_WORKER", "w1"), ("ANTIHALL_ROLE_GUARD", "0")]);
    let h = RequestHarness::default();
    for (verb, args) in [("afk", "on"), ("devswarm", "spawn")] {
        let args = vec![args.to_string()];
        let got = defaults::with_root(&p.root, None, || roles::gate_for(verb, &args, &env, &h, false)).unwrap();
        assert!(got.is_err(), "{verb}: {got:?}");
    }
}

/// A harness that locks owner verbs and could not place the caller (a Primary running from a scratch clone).
fn unplaced_orca() -> RequestHarness {
    let mut h = RequestHarness::default();
    h.name = Some("orca".to_string());
    (h.owner_agent_lock, h.require_resolved_lookup, h.proof_active, h.role_unresolved) = (true, true, true, true);
    h
}

#[test]
fn an_old_matrix_keeps_the_standing_yes_of_a_proven_primary() {
    let p = Plug::old("standing");
    defaults::init().unwrap();
    let env = RequestEnv::from_pairs([("HOME", "/isolated-role-floor")]);
    let args = vec!["--from-local".to_string()];
    let h = unplaced_orca();
    let ask = |proven: bool| defaults::with_root(&p.root, None, || roles::standing_check("update", &args, &env, &h, true, false, &|| proven)).unwrap();
    assert_eq!(ask(true), Ok(()));
    assert!(ask(false).is_err(), "unproven: not lifted");
}

/// With the role guard switched off a locked harness still judges an owner call of an unplaced caller; a missing row must not
/// change that answer for anyone.
#[test]
fn an_old_matrix_with_the_switch_off_answers_like_the_shipped_one() {
    let p = Plug::old("switch-off");
    defaults::init().unwrap();
    let env = RequestEnv::from_pairs([("HOME", "/isolated-role-floor"), ("ANTIHALL_ROLE_GUARD", "0")]);
    let mut primary = unplaced_orca();
    primary.role_unresolved = false;
    let mut child = unplaced_orca();
    (child.is_child, child.role_unresolved) = (true, false);
    child.child_identity_field = Some("mesh_workspace_id".to_string());
    child.workspace_address_field = Some("worktree_id".to_string());
    child.identity.insert("mesh_workspace_id".to_string(), Some("own-id".to_string()));
    child.identity.insert("worktree_id".to_string(), Some("repo::/child".to_string()));
    let calls: [(&str, &[&str]); 7] = [
        ("update", &["--from-local"]),
        ("restore", &["x"]),
        ("afk", &["on"]),
        ("mesh", &["spawn", "x"]),
        ("mesh", &["archive", "own-id"]),
        ("mesh", &["read"]),
        ("status", &[]),
    ];
    let judge = |root: &Path, h: &RequestHarness, proven: bool| {
        defaults::with_root(root, None, || {
            let proofs = roles::Proofs { primary: &|| proven, own_workspace: &|| true };
            let one = |(verb, args): &(&str, &[&str])| {
                let args: Vec<String> = args.iter().map(ToString::to_string).collect();
                roles::gate_for_proofs(verb, &args, &env, h, true, &proofs).is_ok()
            };
            calls.iter().map(one).collect::<Vec<_>>()
        })
        .unwrap()
    };
    let unplaced = unplaced_orca();
    for (who, h, proven) in [("unplaced proven", &unplaced, true), ("unplaced", &unplaced, false), ("child", &child, false)] {
        assert_eq!(judge(&p.root, h, proven), judge(&plugin(), h, proven), "{who}: {calls:?}");
    }
    // a resolved Primary is never judged by the floor (the owner lock still reads only matrix rows, so it stays open here)
    assert_eq!(judge(&p.root, &primary, true), vec![true; calls.len()]);
}

const THROWS: &str = "function decide() { throw new Error('boom'); }\n";
const UNLOADABLE: &str = "function decide( {\n";

/// The text of a held call says to retry, and its longest form stays short.
#[test]
fn the_held_refusal_says_to_retry_and_is_short() {
    defaults::init().unwrap();
    let longest = roles::verbs().into_iter().max_by_key(|v| v.len()).unwrap();
    let text = defaults::render("roles.msg_guard_unavailable", &[("verb", &longest)]);
    assert!(text.contains(HELD) && text.contains("Retry") && !text.contains("not available"), "{text}");
    assert!(text.chars().count() <= 115, "{}: {text}", text.chars().count());
}

#[test]
fn a_failing_role_guard_script_refuses_only_a_subagents_owner_calls() {
    for (tag, script) in [("throws", THROWS), ("unloadable", UNLOADABLE)] {
        let p = Plug::new(tag).guard_script(script);
        holds_the_floor(&p, HELD);
        for cmd in ["ah-engine 'restore' x", "cd x && ~/bin/ah-engine --plugin-root p stop; ls", "ah-hook update", "echo $(ah-engine reset)"] {
            assert_eq!(p.check(cmd, &subagents()[0]).0, 2, "{tag}: {cmd}");
        }
        for cmd in ["./scripts/engine-deploy.sh --deploy", "X=1 bash -x scripts/engine-deploy.sh --deploy"] {
            assert_eq!(p.check(cmd, &subagents()[0]).0, 2, "{tag}: a wrapper script that runs: {cmd}");
        }
        let open = "ah-engine restore --help; cargo test --workspace; echo ah-engine-notes restore; cat scripts/engine-deploy.sh; git diff -- engine-deploy.sh";
        let (code, out) = p.check(open, &subagents()[0]);
        assert_eq!(code, 0, "{tag}: {out}");
        let off = p.run(&["check", "engine-role-guard"], &payload("ah-engine restore x", &subagents()[0]), &[("ANTIHALL_ROLE_GUARD", "0")]);
        assert_eq!(off.0, 0, "{tag}: switched off: {}", off.1);
        std::fs::write(p.dir.join("home/.anti-hall/skip.json"), r#"{"engine-role-guard": 99999999999999}"#).unwrap();
        let (code, out) = p.check("ah-engine restore x", &subagents()[0]);
        assert_eq!(code, 0, "{tag}: skipped: {out}");
    }
}

/// The failing-guard reading judges what stands at command position: text that only names an owner call passes, and no spelling
/// of the call itself does.
#[test]
fn a_failing_role_guard_judges_only_what_the_shell_would_run() {
    let p = Plug::new("position").guard_script(THROWS);
    let sub = &subagents()[0];
    let text = [
        r#"git commit -m "fix ah-engine update""#,
        r#"grep "ah-engine stop" f"#,
        r#"ah-engine mesh send x "please run ah-engine restore; then ah-engine reset""#,
        "echo 'a; ah-engine stop'",
        r#"gh issue create --body "x && ah-engine reset""#,
        "cat > n.md <<'EOF'\nah-engine restore x\nEOF",
        r#"bash -c "grep 'ah-engine stop' f""#,
        "git commit -m \"$(cat <<'EOF'\nfix ah-engine update\nEOF\n)\"",
        "cat > n.md <<'EOF'\nah-engine restore x\nEOF\nbash <<'X'\nls\nX",
    ];
    // many shell heredocs: each body is read once, so this finishes; the last one holds the only owner call, after many lines
    let many = "bash <<'E'\nls\nE\n".repeat(12);
    let (code, out) = p.check(&format!("{many}true"), sub);
    assert_eq!(code, 0, "{out}");
    let late = format!("{}bash <<'E'\n{}ah-engine stop\nE", many, "ls\n".repeat(20));
    assert_eq!(p.check(&late, sub).0, 2, "a call late in a heredoc body, after other heredocs");
    let (code, out) = p.check(&text.join("\n"), sub);
    assert_eq!(code, 0, "{out}");
    for cmd in [
        r#""ah-engine" restore x"#,
        r"\ah-engine restore x",
        "2>/dev/null ah-engine restore x",
        "ah-engine 2>/dev/null restore x",
        "ah-engine 2> /dev/null restore x",
        "ah-engine restore>log x",
        "X=1 ah-engine stop",
        "(ah-engine stop)",
        "if true; then ah-engine stop; fi",
        "timeout 600 sh scripts/engine-deploy.sh --deploy",
        "bash -c 'ah-engine stop'",
        r#"eval "ah-engine restore x""#,
        r#"echo "$(ah-engine reset)""#,
        "echo `ah-engine reset`",
        "bash <<'EOF'\nah-engine stop\nEOF",
        "bash <<< 'ah-engine stop'",
        r#"bash -c 'echo "$(ah-engine reset)"'"#,
        r#"eval 'echo "$(ah-engine reset)"'"#,
        "bash <<'EOF'\necho \"$(ah-engine reset)\"\nEOF",
        "cd x\nls\npwd\nls\npwd\nls\npwd\nls\npwd\nls\nbash <<'EOF'\nah-engine stop\nEOF",
    ] {
        assert_eq!(p.check(cmd, sub).0, 2, "{cmd}");
    }
}

impl Plug {
    /// This copy recorded as the installed plugin, the way an install leaves it: the host's hooks name it and the record pins its
    /// manifest. The engine's own settings stay the checkout's, so the role gate has to swap to the recorded copy.
    fn installed(&self) {
        crate::common::host_hooks(&self.dir.join("home"), &self.root);
        let state = self.dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let pin = ah_engine::bootstrap::manifest_pin(&self.root).unwrap();
        let record = json!({ ah_engine::bootstrap::INSTALL_ROOT_FIELD: self.root, ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: pin, "version": "0" });
        std::fs::write(state.join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    }

    /// The binary's own role gate (`gate`), for a workspace child (`child`) or the main session.
    fn gate(&self, argv: &[&str], child: bool) -> (i32, String) {
        let checkout = plugin();
        let checkout = checkout.to_str().unwrap();
        let mut env = vec![("AH_ENGINE_PLUGIN_ROOT", checkout), ("CLAUDE_PLUGIN_ROOT", checkout)];
        if child {
            env.push(("DEVSWARM_SOURCE_BRANCH", "main"));
        }
        self.run(argv, &json!({}), &env)
    }
}

/// A row only the installed copy carries: a child refused `status` proves the gate judged that copy.
const MARKED: &str = r#"status = { group = "resources", roles = ["codex", "main"] }"#;

fn gate_holds_the_floor(p: &Plug) {
    let refused = defaults::num("roles.refuse_exit") as i32;
    let (code, out) = p.gate(&["status"], true);
    assert_eq!(code, refused, "the installed copy was not judged: {out}");
    let (code, out) = p.gate(&["restore", "nowhere"], true);
    assert!(code == refused && out.contains("restore"), "a child's owner call: {code}: {out}");
    let (code, out) = p.gate(&["restore", "--help"], true);
    assert_ne!(code, refused, "help stays open: {out}");
    let (code, out) = p.gate(&["restore", "nowhere"], false);
    assert_ne!(code, refused, "the main session is not held: {out}");
    assert!((0..64).contains(&code), "no abort: {code}: {out}");
}

#[test]
fn the_binary_gate_holds_the_floor_on_an_installed_old_matrix() {
    defaults::init().unwrap();
    let p = Plug::new("gate-old").matrix(MARKED);
    p.installed();
    gate_holds_the_floor(&p);
}

/// A plugin from before roles_owner.toml: no floor, no held-call text, no help list of its own. The gate reads it as the older
/// release it is, never aborts, and judges with its matrix.
#[test]
fn the_binary_gate_reads_a_plugin_without_the_owner_role_file() {
    defaults::init().unwrap();
    let p = Plug::new("gate-no-owner-file");
    let text = std::fs::read_to_string(p.roles_file()).unwrap();
    let at = text.find("[roles.matrix]").unwrap();
    let value = at + text[at..].find("\nvalue = {").unwrap() + "\nvalue = {".len();
    let row = &MARKED["status = ".len()..];
    let status = value + text[value..].find("status = {").unwrap();
    // the row holds inline tables of its own, so its end is the brace that closes the first one
    let mut depth = 0;
    let closes = |(_, c): &(usize, char)| {
        depth += i32::from(*c == '{') - i32::from(*c == '}');
        *c == '}' && depth == 0
    };
    let end = status + text[status..].char_indices().find(closes).unwrap().0 + 1;
    std::fs::write(p.roles_file(), format!("{}status = {row}{}", &text[..status], &text[end..])).unwrap();
    std::fs::remove_file(p.root.join("engine/defaults/roles_owner.toml")).unwrap();
    let index = p.root.join("engine/defaults/index.toml");
    let listed = std::fs::read_to_string(&index).unwrap();
    std::fs::write(&index, listed.replace("    \"roles_owner.toml\",\n", "")).unwrap();
    p.installed();
    gate_holds_the_floor(&p);
}

/// The starved call (no core for the role guard) takes the same reading as the failing one.
#[test]
fn a_starved_role_guard_holds_only_a_subagents_owner_call() {
    use ah_engine::checks::verdict::Verdict;
    use ah_engine::script::{set_call, set_call_env, starved_verdict};
    let p = Plug::new("starved");
    // SAFETY: test-only; nextest runs each test in its own process
    unsafe {
        std::env::set_var("HOME", p.dir.join("home"));
        std::env::set_var("AH_ENGINE_DIR", p.dir.join("state"));
    }
    defaults::init().unwrap();
    let home = p.dir.join("home");
    set_call_env(&RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]));
    let held = |cmd: &str, extra: &Value| {
        let call = payload(cmd, extra);
        set_call(&call);
        match starved_verdict("engine-role-guard", "PreToolUse", &call, "starved") {
            Verdict::Block(text) => Some(text),
            _ => None,
        }
    };
    let sub = &subagents()[0];
    let text = held("ah-engine restore x", sub).expect("an owner call is held");
    assert!(text.contains(HELD), "{text}");
    for cmd in [r#"git commit -m "fix ah-engine update""#, r#"grep "ah-engine stop" f"#, "ah-engine status"] {
        assert_eq!(held(cmd, sub), None, "{cmd}");
    }
    assert_eq!(held("ah-engine restore x", &mains()[0]), None);
    // a form closed to a subagent is held too, though no argument of it is owner-level (T-1174)
    let stop = "ah-engine agents stop x --force --reason y";
    let text = held(stop, sub).expect("a subagent's force-stop is held");
    assert!(text.contains(HELD), "{text}");
    assert_eq!(held(stop, &mains()[0]), None);
    assert_eq!(held("ah-engine agents stop x", sub), None);
}

/// The whole PreToolUse dispatch of both hosts, not only the one check.
#[test]
fn the_dispatcher_of_both_hosts_keeps_the_refusal_when_the_table_is_old_or_the_script_fails() {
    for p in [Plug::old("disp-old"), Plug::new("disp-throws").guard_script(THROWS)] {
        for (host, sub) in ["claude", "codex"].into_iter().zip(subagents()) {
            let argv = ["hook", "--event", "PreToolUse", "--host", host];
            let (code, out) = p.run(&argv, &payload("ah-engine afk on", &sub), &[]);
            assert!(code == 2 && out.contains("subagent"), "{host}: {code}: {out}");
            let (code, out) = p.run(&argv, &payload("ah-engine afk on", &json!({})), &[]);
            assert_eq!(code, 0, "{host} main: {out}");
        }
    }
}
