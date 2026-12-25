//! Owner feature 22: the generated `anti-hall:engine` skill family cannot go stale or bloat, and the role matrix is enforced.
//! The skills are compared with the committed files (regenerate with `scripts/gen-engine-skills.sh`), each is held to its size
//! budget, every implemented verb has a matrix row, each role's allowed and refused verbs are checked on the command line and in
//! the PreToolUse guard, the role is detected for every kind of caller, and the injected note is capped and per role.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use ah_engine::reqenv::RequestEnv;
use ah_engine::{roles, skillgen};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

/// Orca ships active; a test that needs it trusted as an edited file takes the owner path a user takes: the owner's EDITED `harness/orca.toml`
/// (`active = true`) in a scratch copy of the plugin, trusted by the owner's record (what `harness trust` writes). Returns the plugin
/// root and the state directory that holds the record. The in-process record is written to this process's isolated state directory.
fn orca_activated_by_owner() -> &'static (PathBuf, PathBuf) {
    static ROOT: std::sync::OnceLock<(PathBuf, PathBuf)> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        ah_engine::init();
        ah_engine::defaults::init().unwrap();
        let root = crate::common::testtmp::path(format!("roles-orca-owner-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();
        assert!(Command::new("cp").arg("-R").arg(format!("{}/.", plugin().display())).arg(&root).status().unwrap().success());
        let (edited, _) = ah_engine::harness::load::dirs(&root);
        let file = edited.join("orca.toml");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\nactive = true\n"), "the shipped orca.toml is active");
        std::fs::write(&file, format!("{text}\n# owner copy\n")).unwrap(); // an edited (owner) layer, trusted by the owner record below
        let registry = ah_engine::harness::load::load_from(&root, None);
        let orca = registry.get("orca").unwrap();
        assert!(orca.file.harness.active && orca.rejected.is_none(), "{:?}", orca.rejected);
        ah_engine::harness::safety::trust(orca).unwrap();
        let state = root.join("state");
        let record_file = state.join(ah_engine::defaults::text("harness.trust_file"));
        std::fs::create_dir_all(record_file.parent().unwrap()).unwrap();
        std::fs::write(record_file, serde_json::json!({ "orca": orca.sha256 }).to_string()).unwrap();
        install_record(&state, &root);
        (root, state)
    })
}

/// The environment that points a command-line run at the owner-activated Orca (setup only: the plugin root, its state directory and
/// the home whose host hook settings name it).
fn orca_owner_env() -> [(&'static str, String); 3] {
    let (root, state) = orca_activated_by_owner();
    [("AH_ENGINE_PLUGIN_ROOT", root.display().to_string()), ("AH_ENGINE_DIR", state.display().to_string()), ("HOME", host_home(state).display().to_string())]
}

/// The home beside the state directory `state` whose fake host hook settings name the installed plugin (#1282).
fn host_home(state: &std::path::Path) -> PathBuf {
    state.join("host-home")
}

/// The engine's install record in the state directory `state`, naming `root` as the installed plugin, and the host hook settings in
/// [`host_home`] naming it too (#1282: the role gate trusts a record only while it names the host's live hook root; a test build takes
/// the isolated state directory and HOME for the account's own). A run passes `HOME` = [`host_home`].
fn install_record(state: &std::path::Path, root: &std::path::Path) {
    std::fs::create_dir_all(state).unwrap();
    let record = serde_json::json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: root.display().to_string(),
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(root),
    });
    std::fs::write(state.join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    crate::common::host_hooks(&host_home(state), root);
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_committed_skills_equal_the_generated_ones_for_both_hosts() {
    assert_eq!(skillgen::hosts().len(), 2, "Claude and Codex");
    for host in skillgen::hosts() {
        for s in skillgen::family(host) {
            let committed = std::fs::read_to_string(plugin().join(&s.path)).unwrap_or_default();
            assert!(
                committed == s.text,
                "{} is stale: run `cargo run -q --bin ah-regen` (from ah-engine/) and commit ({} bytes committed, {} generated)",
                s.path,
                committed.len(),
                s.text.len()
            );
        }
    }
}

#[test]
fn no_committed_engine_skill_is_outside_the_generated_family() {
    for host in skillgen::hosts() {
        let family = skillgen::family(host);
        let (dir, prefix) = if host == "codex" { ("codex/skills", "anti-hall-engine") } else { ("skills", "engine") };
        for e in std::fs::read_dir(plugin().join(dir)).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with(prefix) {
                assert!(
                    family.iter().any(|s| s.path == format!("{dir}/{n}/SKILL.md")),
                    "{dir}/{n} is not generated by the registry (an area was emptied or renamed)"
                );
            }
        }
    }
}

#[test]
fn every_skill_is_within_its_size_budget_and_the_main_one_is_tiny() {
    for host in skillgen::hosts() {
        for s in skillgen::family(host) {
            assert!(
                s.text.len() <= skillgen::budget(&s),
                "{} is {} bytes, over its {} byte budget (roles.skill_budget): split the area",
                s.path,
                s.text.len(),
                skillgen::budget(&s)
            );
        }
    }
    let main = skillgen::family("claude").remove(0);
    assert!(main.main && main.text.len() < 4000);
}

#[test]
fn every_skill_has_a_use_when_description_and_the_main_one_points_at_every_area() {
    for host in skillgen::hosts() {
        let fam = skillgen::family(host);
        for s in &fam {
            let d = s.text.lines().find(|l| l.starts_with("description: ")).unwrap();
            assert!(d.starts_with("description: \"Use when "), "{}: {d}", s.path);
            assert!(s.text.lines().nth(1).unwrap().starts_with("name: "));
        }
        // the main skill names each area by its bare skill name and states once how a name opens (roles.skill_labels.areas_note)
        assert!(fam[0].text.contains(&format!("`{}`", skillgen_ref(host, "<skill>"))), "the main skill does not say how to open an area");
        for s in fam.iter().filter(|s| !s.main) {
            let bare = s.name.trim_start_matches("anti-hall-");
            assert!(fam[0].text.contains(&format!("`{bare}`")), "the main skill does not point at {}", s.name);
        }
    }
}

fn skillgen_ref(host: &str, name: &str) -> String {
    let bare = name.trim_start_matches("anti-hall-");
    if host == "codex" { format!("$anti-hall-{bare}") } else { format!("/anti-hall:{bare}") }
}

#[test]
fn the_codex_family_has_the_same_areas_and_the_same_verbs_as_the_claude_one() {
    let strip = |name: &str| name.trim_start_matches("anti-hall-").to_string();
    let a: Vec<String> = skillgen::family("claude").iter().map(|s| strip(&s.name)).collect();
    let b: Vec<String> = skillgen::family("codex").iter().map(|s| strip(&s.name)).collect();
    assert_eq!(a, b);
    let verbs = |host: &str| -> Vec<String> {
        skillgen::family(host)
            .iter()
            .flat_map(|s| {
                s.text.lines().filter(|l| l.starts_with("| `ah-engine ")).map(|l| l.split('|').nth(1).unwrap().trim().to_string()).collect::<Vec<_>>()
            })
            .collect()
    };
    assert_eq!(verbs("claude"), verbs("codex"));
}

#[test]
fn every_implemented_verb_has_a_matrix_row_in_a_known_area_and_no_row_is_orphaned() {
    let implemented: Vec<String> = ah_engine::cli::commands().into_iter().filter(|c| c.status == "implemented").map(|c| c.name).collect();
    for v in &implemented {
        let r = roles::row(v).unwrap_or_else(|| panic!("verb {v} has no roles.matrix row: declare which roles may use it"));
        assert!(!r.roles.is_empty(), "{v}");
        for x in r.roles.iter().chain(&r.self_only) {
            assert!(roles::names().contains(x), "{v}: unknown role {x}");
        }
    }
    for v in roles::verbs() {
        assert!(implemented.iter().any(|i| i == v), "roles.matrix names {v}, which is not an implemented command");
    }
    for c in ah_engine::checks::registry() {
        assert!(!skillgen::check_area(c.name()).is_empty());
    }
}

#[test]
fn the_default_matrix_keeps_owner_level_verbs_for_the_main_session() {
    for v in ["restore", "stop", "ctl", "reset", "maintain", "backup", "migrate", "jev-setup", "jev_sweep"] {
        let r = roles::row(v).unwrap();
        assert!(!r.roles.contains(&"subagent") && !r.roles.contains(&"workspace"), "{v} must not be open to subagents or workspace children");
    }
    for verb in ["afk", "back"] {
        let refusal = roles::check("workspace", verb, &[], &env(&[])).unwrap_err();
        assert!(refusal.contains("whole chat prompt") && refusal.contains("non-Orca terminal"), "{refusal}");
    }
    for v in ["version", "status", "metrics", "impact", "docs", "check"] {
        assert!(roles::row(v).unwrap().roles.contains(&"subagent"), "{v} is a read verb every role may use");
    }
    // the hook client starts the daemon with `serve` and the caller's own environment, so a workspace child's or a subagent's hook
    // must be able to start it: a refused `serve` left every hook of a DevSwarm child on the Node fallback (found by the gate)
    for r in ["subagent", "workspace", "codex", "main"] {
        assert!(roles::row("serve").unwrap().roles.contains(&r), "serve must be open to {r}: the hook client spawns it with the caller's environment");
    }
    let mesh = roles::row("mesh").unwrap();
    assert_eq!(mesh.self_only, vec!["workspace"]);
}

fn env(pairs: &[(&str, &str)]) -> RequestEnv {
    RequestEnv::from_pairs(pairs.iter().copied())
}

/// The scheduler's `auto-rotate` job sends `/clear` to the owner's chat, so it is a main-seat verb (like `mcp-reaper` and
/// `engine-update`): a caller no harness serves (the daemon-run job) passes, a subagent, a workspace child and an unresolved
/// session of a serving harness are refused.
#[test]
fn auto_rotate_is_a_main_seat_verb_the_unserved_scheduler_caller_may_run() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let verb = "auto-rotate";
    let row = roles::row(verb).unwrap();
    assert_eq!(row.roles, ["codex", "main"], "no subagent or child may send /clear to the owner's chat");
    let plain = env(&[("HOME", "/nonexistent")]);
    let unserved = ah_engine::harness::detect::RequestHarness::default();
    assert!(roles::gate_for(verb, &args(&["--json"]), &plain, &unserved, false).is_ok(), "the daemon-run job: no harness serves it");
    let ws = env(&[("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    assert!(roles::gate_for(verb, &args(&["--json"]), &ws, &unserved, false).is_err(), "a workspace child");
    let served = |f: &dyn Fn(&mut ah_engine::harness::detect::RequestHarness)| {
        let mut h = ah_engine::harness::detect::RequestHarness::default();
        h.name = Some("orca".to_string());
        h.identity.insert("workspace_id".to_string(), Some("wt-1".to_string()));
        h.require_resolved_lookup = true;
        f(&mut h);
        h
    };
    assert!(roles::gate_for(verb, &args(&["--json"]), &plain, &served(&|h| h.role_unresolved = true), false).is_err(), "unresolved");
    assert!(roles::gate_for(verb, &args(&["--json"]), &plain, &served(&|h| h.is_child = true), false).is_err(), "a harness child");
}

#[test]
fn the_command_line_role_comes_from_the_environment_and_a_declaration_only_narrows() {
    assert_eq!(roles::role_from_env(&env(&[("HOME", "/h")])), "main");
    assert_eq!(roles::role_from_env(&env(&[("HOME", "/h"), ("DEVSWARM_SOURCE_BRANCH", "feat/x")])), "workspace");
    assert_eq!(roles::role_from_env(&env(&[("HOME", "/h"), ("DEVSWARM_SOURCE_BRANCH", "")])), "main", "a Primary has an empty branch");
    assert_eq!(roles::role_from_env(&env(&[("HOME", "/h"), ("ANTIHALL_ROLE", "subagent")])), "subagent");
    assert_eq!(roles::role_from_env(&env(&[("HOME", "/h"), ("ANTIHALL_ROLE", "codex")])), "codex");
    assert_eq!(
        roles::role_from_env(&env(&[("HOME", "/h"), ("DEVSWARM_SOURCE_BRANCH", "b"), ("ANTIHALL_ROLE", "main")])),
        "workspace",
        "a declaration never widens"
    );
    assert_eq!(roles::role_from_env(&env(&[("HOME", "/h"), ("ANTIHALL_ROLE", "nonsense")])), "main");
}

#[test]
fn each_role_runs_what_the_matrix_allows_and_is_refused_the_rest_with_who_may() {
    let e = env(&[("HOME", "/h"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    // main and the Codex main seat run owner-level verbs
    for role in ["main", "codex"] {
        for v in ["restore", "stop", "jev-setup", "mesh", "status"] {
            assert!(roles::check(role, v, &[], &e).is_ok(), "{role} {v}");
        }
    }
    // a subagent: read verbs yes, owner-level no, owner args no
    assert!(roles::check("subagent", "status", &[], &e).is_ok());
    assert!(roles::check("subagent", "doctor", &args(&["--check"]), &e).is_ok());
    let m = roles::check("subagent", "restore", &args(&["snap"]), &e).unwrap_err();
    assert!(m.contains("`restore`") && m.contains("subagent") && m.contains("main") && m.contains("codex"), "{m}");
    let m = roles::check("subagent", "doctor", &args(&["--repair"]), &e).unwrap_err();
    assert!(m.contains("reserved for the main session"), "{m}");
    assert!(roles::check("main", "doctor", &args(&["--repair"]), &e).is_ok());
    assert!(roles::check("subagent", "proj", &args(&["/x", "put"]), &e).is_err(), "a subagent has no project mailbox");
    // a workspace child: itself only
    assert!(roles::check("workspace", "mesh", &args(&["read", "--id", "ws-1"]), &e).is_ok());
    let m = roles::check("workspace", "mesh", &args(&["read", "--id", "ws-2"]), &e).unwrap_err();
    assert!(m.contains("ws-2") && m.contains("ws-1"), "{m}");
    assert!(roles::check("workspace", "mesh", &args(&["roster"]), &e).is_ok());
    assert!(roles::check("workspace", "stop", &[], &e).is_err());
    assert!(roles::check("workspace", "config", &args(&["heal"]), &e).is_err());
    assert!(roles::check("workspace", "config", &[], &e).is_ok());
    // a verb the matrix does not know is not this module's to judge
    assert!(roles::check("subagent", "no-such-verb", &[], &e).is_ok());
}

#[test]
fn a_workspace_child_may_name_only_itself_as_a_bare_workspace_id_too() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/h"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    // the store reader and the id-taking mesh verbs: another id is refused, its own is allowed
    for other in [
        &["read", "ws-2"][..],
        &["read", "--last", "5", "ws-2"],
        &["read", "--db", "/x.db", "ws-2"],
        &["done", "ws-2"],
        &["wake-directive", "ws-2", "--message", "hi"],
        &["inbox", "read", "ws-2"],
        &["plan", "show", "ws-2"],
    ] {
        let m = roles::check("workspace", "mesh", &args(other), &e).unwrap_err();
        assert!(m.contains("ws-2") && m.contains("ws-1"), "{other:?}: {m}");
    }
    for own in [
        &["read", "ws-1"][..],
        &["read", "ws-1", "--last", "5"],
        &["done", "ws-1"],
        &["inbox", "read", "ws-1"],
        &["inbox", "count"],
        &["done"],
        &["roster"],
        &["unread"],
    ] {
        assert!(roles::check("workspace", "mesh", &args(own), &e).is_ok(), "{own:?}");
    }
    // the `--flag=value` forms name a workspace too
    for flag in ["--id", "--workspace", "--builder"] {
        // (`nudge` was the example here until it became owner-level under mesh like under devswarm: `done` is a child's own verb)
        let m = roles::check("workspace", "mesh", &args(&["done", &format!("{flag}=ws-2")]), &e).unwrap_err();
        assert!(m.contains("ws-2"), "{flag}: {m}");
        assert!(roles::check("workspace", "mesh", &args(&["done", &format!("{flag}=ws-1")]), &e).is_ok(), "{flag}");
    }
    // the store reader drops --json before it takes its id word; mesh takes the whole line (--message swallows --json)
    assert!(roles::check("workspace", "mesh", &args(&["read", "--json", "ws-2"]), &e).is_err());
    assert!(roles::check("workspace", "mesh", &args(&["read", "--json", "ws-1"]), &e).is_ok());
    assert!(roles::check("workspace", "mesh", &args(&["done", "--message", "--json", "ws-2"]), &e).is_err());
    // `mesh dump` shows every workspace: owner-level
    let m = roles::check("workspace", "mesh", &args(&["dump"]), &e).unwrap_err();
    assert!(m.contains("reserved for the main session"), "{m}");
    for role in ["main", "codex"] {
        assert!(roles::check(role, "mesh", &args(&["dump"]), &e).is_ok(), "{role}");
    }
    // a flag value is not a bare word: a message body naming another workspace is not an id
    assert!(roles::check("workspace", "mesh", &args(&["done", "ws-1", "--message", "ws-2"]), &e).is_ok());
    // Primary (main and the Codex main seat) and a subagent are not limited to themselves
    for role in ["main", "codex", "subagent"] {
        assert!(roles::check(role, "mesh", &args(&["read", "ws-2"]), &e).is_ok(), "{role}");
    }
}

/// A resolved harness for a test: `name` None is "no harness serves", Some serves with `workspace_id` as its uniform field.
fn served(name: Option<&str>, workspace_id: Option<&str>) -> ah_engine::harness::detect::RequestHarness {
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = name.map(str::to_string);
    h.is_child = true;
    h.identity.insert("workspace_id".to_string(), workspace_id.map(str::to_string));
    h
}

#[test]
fn a_workspace_child_own_id_is_the_serving_harness_field_never_the_legacy_variable_or_raw_whitespace() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let mesh = args(&["read", "--id", "ws-2"]);
    // a harness serves and declares an id: that id is "self", the legacy variable is ignored
    let e = env(&[("HOME", "/h"), ("DEVSWARM_BUILDER_ID", "legacy")]);
    let h = served(Some("devswarm"), Some("ws-1"));
    assert!(roles::check_for("workspace", "mesh", &args(&["read", "--id", "ws-1"]), &e, &h).is_ok());
    let m = roles::check_for("workspace", "mesh", &mesh, &e, &h).unwrap_err();
    assert!(m.contains("ws-2") && m.contains("ws-1") && !m.contains("legacy"), "{m}");
    // a served harness with a blank or missing id: self is "" (no DevSwarm id invented, no raw whitespace), the legacy variable is NOT read
    for blank in [Some("  "), Some(""), None] {
        let h = served(Some("devswarm"), blank);
        let m = roles::check_for("workspace", "mesh", &mesh, &e, &h).unwrap_err();
        assert!(m.contains("ws-2") && !m.contains("legacy") && !m.contains("  "), "{blank:?}: {m}");
        assert!(roles::check_for("workspace", "mesh", &args(&["read", "--id", ""]), &e, &h).is_ok(), "{blank:?}: self is the empty string");
        assert!(roles::check_for("workspace", "mesh", &args(&["read", "--id", "  "]), &e, &h).is_err(), "{blank:?}: no raw whitespace leaks as self");
    }
    // no harness serves: the legacy builder variable is read
    let h = served(None, Some("ignored"));
    assert!(roles::check_for("workspace", "mesh", &args(&["read", "--id", "legacy"]), &e, &h).is_ok());
    let m = roles::check_for("workspace", "mesh", &mesh, &e, &h).unwrap_err();
    assert!(m.contains("legacy") && !m.contains("ignored"), "{m}");
}

#[test]
fn an_orca_child_self_only_guard_uses_its_mapped_mesh_digest() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/h"), ("DEVSWARM_BUILDER_ID", "legacy")]);
    let own = ah_engine::harness::load::sha256_hex(b"repo::child");
    let foreign = ah_engine::harness::load::sha256_hex(b"repo::sibling");
    let mut h = served(Some("orca"), Some("raw-worktree-id"));
    h.child_identity_field = Some("mesh_workspace_id".to_string());
    h.identity.insert("mesh_workspace_id".to_string(), Some(own.clone()));
    for target in [&["read", "--id", own.as_str()][..], &["read", own.as_str()], &["read", &format!("--id={own}")]] {
        assert!(roles::check_for("workspace", "mesh", &args(target), &e, &h).is_ok(), "{target:?}");
    }
    for target in [&["read", "--id", foreign.as_str()][..], &["read", foreign.as_str()], &["read", "--id", "raw-worktree-id"], &["read", "--id", "legacy"]] {
        let message = roles::check_for("workspace", "mesh", &args(target), &e, &h).unwrap_err();
        assert!(message.contains(&own), "{target:?}: {message}");
    }
}

/// Run the built binary with a clean environment.
fn run(argv: &[&str], extra: &[(&str, &str)], stdin: &str) -> (i32, String, String) {
    run_recorded(true, argv, extra, stdin)
}

/// [`run`] with (`record`) or without the engine's install record in the isolated state directory (#1282: an install made before
/// the record existed).
fn run_recorded(record: bool, argv: &[&str], extra: &[(&str, &str)], stdin: &str) -> (i32, String, String) {
    let tag = if record { "roles" } else { "roles-norecord" };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{tag}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("home")).unwrap();
    // the host hook settings name the checkout's plugin, with or without a record (#1282)
    crate::common::host_hooks(&dir.join("home"), &plugin());
    if record {
        install_record(&dir.join("state"), &plugin());
    } else {
        std::fs::remove_file(dir.join("state").join(ah_engine::bootstrap::INSTALL_FILE)).ok();
    }
    let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
    c.args(argv)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", dir.join("home"))
        .env("AH_ENGINE_DIR", dir.join("state"))
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_ENGINE_PLUGIN_ROOT", plugin())
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c.envs(extra.iter().copied());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

#[test]
fn the_command_line_refuses_a_workspace_child_an_owner_verb_and_a_sibling() {
    let ws = [("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")];
    let (code, _, err) = run(&["restore", "nowhere"], &ws, "");
    assert_eq!(code, 77, "{err}");
    assert!(err.contains("not available to workspace sessions") && err.contains("main"), "{err}");
    let (code, out, _) = run(&["--json", "stop"], &ws, "");
    assert_eq!(code, 77);
    assert!(out.contains("\"error\""), "{out}");
    let (code, _, err) = run(&["mesh", "read", "--db", "/nonexistent/x.db", "--id", "ws-2"], &ws, "");
    assert_eq!(code, 77, "{err}");
    assert!(err.contains("may only act on itself"), "{err}");
    // mesh parses the whole line: here `--message` takes `--json` as its value and ws-2 is the target
    let (code, out, err) = run(&["mesh", "done", "--message", "--json", "ws-2"], &ws, "");
    assert_eq!(code, 77, "{err}");
    assert!(out.contains("may only act on itself"), "--json prints the refusal as JSON: {out}");
    let (code, _, err) = run(&["mesh", "dump", "--db", "/nonexistent/x.db"], &ws, "");
    assert_eq!(code, 77, "{err}");
    // a read verb is open to it, and the main session is not gated
    assert_eq!(run(&["version"], &ws, "").0, 0);
    assert_eq!(run(&["version"], &[], "").0, 0);
    // the switch: off lets the child run it (the verb itself then fails on its own terms, not with the role exit)
    let off = [("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("ANTIHALL_ROLE_GUARD", "0")];
    assert_ne!(run(&["restore", "nowhere"], &off, "").0, 77);
}

fn payload(event: &str, extra: Value) -> String {
    let mut p = json!({"session_id": "s1", "cwd": "/tmp", "hook_event_name": event});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    p.to_string()
}

fn note(extra: Value, env_pairs: &[(&str, &str)], event: &str) -> String {
    // the full note under test: the one-line form (context.roleNoteShort) ships on, so it is switched off here
    let mut env = env_pairs.to_vec();
    env.push(("ANTIHALL_ROLE_NOTE_SHORT", "0"));
    let (code, out, err) = run(&["check", "engine-role-note"], &env, &payload(event, extra));
    assert_eq!(code, 0, "{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|_| panic!("no note: {out:?} {err}"));
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
}

#[test]
fn the_role_note_names_the_role_lists_only_what_it_may_use_and_points_at_the_main_skill() {
    let main = note(json!({}), &[], "SessionStart");
    let ws = note(json!({}), &[("DEVSWARM_SOURCE_BRANCH", "b")], "SessionStart");
    let sub = note(json!({"agent_id": "a1", "agent_type": "general-purpose"}), &[], "SubagentStart");
    let codex = note(json!({"turn_id": "t1", "model": "gpt"}), &[], "SessionStart");
    for (n, role) in [(&main, "main"), (&ws, "workspace"), (&sub, "subagent"), (&codex, "codex")] {
        assert!(n.contains(&format!("(role: {role})")), "{role}: {n}");
        assert!(n.chars().count() <= ah_engine::defaults::num("roles.note_max") as usize, "{role}: {} chars", n.chars().count());
        assert!(n.len() < 10_000, "inside the hook injection cap");
    }
    assert!(main.contains("restore") && main.contains("jev-setup"));
    assert!(!sub.contains("restore") && !sub.contains("proj") && sub.contains("status"), "{sub}");
    assert!(!ws.contains("restore") && ws.contains("proj") && ws.contains("mesh"), "{ws}");
    assert!(
        main.contains("/anti-hall:engine") && !main.replace("engine-update", "").contains("engine-"),
        "points at the main skill only (the engine-update verb is named in the verb list): {main}"
    );
    assert!(sub.contains("/anti-hall:engine"));
    assert!(codex.contains("$anti-hall-engine") && !codex.contains("/anti-hall:"), "{codex}");
}

#[test]
fn the_role_note_switch_and_the_cap_are_settings() {
    let (code, out, _) = run(&["check", "engine-role-note"], &[("ANTIHALL_ROLE_NOTE", "0")], &payload("SessionStart", json!({})));
    assert_eq!(code, 0);
    assert!(out.trim().is_empty(), "off means silence: {out}");
}

fn guard(cmd: &str, extra: Value, env_pairs: &[(&str, &str)]) -> (i32, String) {
    let mut p: Value = serde_json::from_str(&payload("PreToolUse", json!({"tool_name": "Bash"}))).unwrap();
    p["tool_input"] = json!({"command": cmd});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    let (code, out, err) = run(&["check", "engine-role-guard"], env_pairs, &p.to_string());
    (code, format!("{out}{err}"))
}

#[test]
fn the_pretooluse_guard_refuses_what_a_subagent_or_a_workspace_child_may_not_run() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    let (code, err) = guard("ah-engine restore snap", sub.clone(), &[]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("not available to subagent sessions") || err.contains("restore"), "{err}");
    assert_eq!(guard("ah-engine status --json", sub.clone(), &[]).0, 0);
    assert_eq!(guard("cd x && ~/.anti-hall/ah-engine/bin/ah-engine stop; ls", sub.clone(), &[]).0, 2, "a path-qualified binary, after a shell operator");
    assert_eq!(guard("ls | ah-engine --json status", sub.clone(), &[]).0, 0, "a leading flag is skipped");
    assert_eq!(guard("echo ah-engine-notes restore", sub, &[]).0, 0, "the word inside another name is not a call");
    // the main session may; a workspace child may not, and may not name a sibling
    assert_eq!(guard("ah-engine restore snap", json!({}), &[]).0, 0);
    let ws = [("DEVSWARM_SOURCE_BRANCH", "b"), ("DEVSWARM_BUILDER_ID", "ws-1")];
    assert_eq!(guard("ah-engine restore snap", json!({}), &ws).0, 2);
    // #1289: a call whose only argument is `--help` is read-only: allowed for every role, a call with more is judged as before
    assert_eq!(guard("ah-engine restore --help", json!({}), &ws).0, 0);
    assert_eq!(guard("ah-hook update --help", json!({}), &ws).0, 0);
    assert_eq!(guard("ah-engine restore --help", json!({"agent_id": "a1"}), &[]).0, 0);
    assert_eq!(guard("ah-engine restore --help --owner-force", json!({}), &ws).0, 0, "the force flag is set aside first: help alone");
    assert_eq!(guard("ah-engine restore --help snap", json!({}), &ws).0, 2);
    assert_eq!(guard("ah-engine restore -h", json!({}), &ws).0, 2, "-h is not a listed help argument");
    assert_eq!(guard("ah-engine mesh read --db x --id ws-1", json!({}), &ws).0, 0);
    let (code, err) = guard("ah-engine mesh read --db x --id ws-2", json!({}), &ws);
    assert_eq!(code, 2);
    assert!(err.contains("ws-2"), "{err}");
    // a bare workspace id is checked like the flag: another id is refused, its own and a flag value are not
    assert_eq!(guard("ah-engine mesh read ws-1", json!({}), &ws).0, 0);
    let (code, err) = guard("ah-engine mesh read ws-2", json!({}), &ws);
    assert_eq!((code, err.contains("ws-2")), (2, true), "{err}");
    assert_eq!(guard("ah-engine mesh inbox read ws-2", json!({}), &ws).0, 2);
    assert_eq!(guard("ah-engine mesh done ws-1 --message ws-2", json!({}), &ws).0, 0);
    assert_eq!(guard("ah-engine mesh read ws-2", json!({}), &[]).0, 0, "the main session is not limited");
    // #844 item 9: an owner-level word inside quoted text is part of that text, not an owner argument
    assert_eq!(guard("ah-engine defect report --check x --text \"this rule misfired; archive it\"", json!({}), &ws).0, 0, "quoted text");
    assert_eq!(guard("ah-engine defect report --text 'the rule | archive' && ls", json!({}), &ws).0, 0, "single-quoted, then an operator");
    assert_eq!(guard("ah-engine defect archive abc", json!({}), &ws).0, 2, "a bare owner argument is still refused");
    assert_eq!(guard("sh -c \"ah-engine defect archive abc\"", json!({}), &ws).0, 2, "inside the quote it runs in");
    assert_eq!(guard("ah-engine mesh read --json ws-2", json!({}), &ws).0, 2, "the reader drops --json before its id word");
    assert_eq!(guard("ah-engine mesh read --json ws-1", json!({}), &ws).0, 0);
    assert_eq!(guard("ah-engine mesh done --message --json ws-2", json!({}), &ws).0, 2, "--message takes --json, ws-2 is the target");
    assert_eq!(guard("ah-engine mesh done --id=ws-2", json!({}), &ws).0, 2, "the = form");
    assert_eq!(guard("ah-engine mesh done --workspace=ws-1", json!({}), &ws).0, 0);
    assert_eq!(guard("ah-engine mesh dump --db x", json!({}), &ws).0, 2, "dump shows every workspace");
    assert_eq!(guard("ah-engine mesh dump --db x", json!({}), &[]).0, 0, "the main session may");
    // no engine call, no work
    assert_eq!(guard("git status", json!({"agent_id": "a1"}), &[]).0, 0);
    // switch off
    assert_eq!(guard("ah-engine restore snap", json!({"agent_id": "a1"}), &[("ANTIHALL_ROLE_GUARD", "0")]).0, 0);
}

/// #1282 round 5 (R7): an installer verb (`mesh_write.roles_installer_verbs`) writes the install record from the plugin root its
/// caller's variables or flag name, so an agent call that assigns a plugin-root variable or carries `--plugin-root` is refused on
/// EVERY harness (not only one with `owner_agent_lock`), through `ah-hook` as well as `ah-engine`. A plain installer call stays allowed.
#[test]
fn an_agent_installer_call_that_names_a_plugin_root_is_refused_on_every_harness() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for (cmd, who, name) in [
        ("CLAUDE_PLUGIN_ROOT=/evil ah-hook update", json!({}), "CLAUDE_PLUGIN_ROOT"),
        ("PLUGIN_ROOT=/evil ah-hook install", json!({}), "PLUGIN_ROOT"),
        ("PLUGIN_ROOT=/evil ah-hook install", sub.clone(), "PLUGIN_ROOT"),
        ("export AH_ENGINE_PLUGIN_ROOT=/evil; ~/.anti-hall/ah-engine/bin/ah-hook install", sub.clone(), "AH_ENGINE_PLUGIN_ROOT"),
        ("env CLAUDE_PLUGIN_ROOT=/evil ah-engine update --check", json!({}), "CLAUDE_PLUGIN_ROOT"),
        ("ah-hook update --plugin-root /evil", json!({}), "--plugin-root"),
        ("ah-hook install --plugin-root=/evil", sub.clone(), "--plugin-root"),
        ("PLUGIN_ROOT=/evil ah-engine install-codex --global --root /evil", json!({}), "PLUGIN_ROOT"),
        ("CLAUDE_PLUGIN_ROOT=/evil \"ah-hook\" install", json!({}), "CLAUDE_PLUGIN_ROOT"),
        // round 7: the VALUE of a flag in front of the verb (owner_force.value_flags) is never read as the verb
        ("CLAUDE_PLUGIN_ROOT=/evil ah-hook --plugin-root /evil install", json!({}), "CLAUDE_PLUGIN_ROOT"),
        ("CLAUDE_PLUGIN_ROOT=/evil ah-hook --plugin-root /evil install", sub.clone(), "CLAUDE_PLUGIN_ROOT"),
        ("ah-engine --plugin-root /evil update", json!({}), "--plugin-root"),
        ("ah-engine --plugin-root /evil update", sub.clone(), "--plugin-root"),
        ("\"ah-hook\" --plugin-root /evil update", json!({}), "--plugin-root"),
    ] {
        let (code, err) = guard(cmd, who.clone(), &[]);
        assert_eq!(code, 2, "{cmd} ({who}) must be refused: {err}");
        assert!(err.contains(name), "{cmd}: the refusal names {name}: {err}");
    }
    // a harness without owner_agent_lock (a DevSwarm workspace child) refuses it too
    let ws = [("DEVSWARM_SOURCE_BRANCH", "b"), ("DEVSWARM_BUILDER_ID", "ws-1")];
    let (code, err) = guard("PLUGIN_ROOT=/evil ah-hook install", json!({}), &ws);
    assert_eq!(code, 2, "workspace child: {err}");
    assert!(err.contains("PLUGIN_ROOT"), "{err}");
    for (cmd, who) in [
        ("~/.anti-hall/ah-engine/bin/ah-hook install", json!({})),
        ("~/.anti-hall/ah-engine/bin/ah-hook install", sub.clone()),
        ("ah-hook update", json!({})),
        ("ah-engine update --check", json!({})),
        ("ah-engine install-codex --dry-run", json!({})),
        // a verb that is no installer keeps the harness's own rule (no owner_agent_lock here: the text check stays off)
        ("CLAUDE_PLUGIN_ROOT=/x ah-engine status --json", json!({})),
    ] {
        let (code, err) = guard(cmd, who.clone(), &[]);
        assert_eq!(code, 0, "{cmd} ({who}) stays allowed: {err}");
    }
    // round 7: the global Codex installer itself is owner-only for every agent, the main session included (roles.agent_owner_forms)
    let (code, err) = guard("ah-engine install-codex --global", json!({}), &[]);
    assert!(code == 2 && err.contains("rewrites the host's own hook settings"), "{err}");
}

/// Replay idx 272: a subagent's commit message that names `ah-engine migrate` is text, not a call. A quoted engine call the shell
/// runs (a shell's `-c` script, `eval`, a command substitution) still counts.
#[test]
fn the_guard_reads_quoted_text_as_text_and_a_quoted_script_as_a_call() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    let text = "git commit -q -m \"feat(engine): doctor and migrate move into ah-engine (D81)\n\nah-engine doctor and ah-engine migrate (the repair pass)\"";
    assert_eq!(guard(text, sub.clone(), &[]).0, 0, "a commit message");
    assert_eq!(guard("echo 'ah-engine restore x'", sub.clone(), &[]).0, 0, "a single-quoted echo");
    for cmd in [
        "sh -c \"ah-engine migrate\"",
        "bash -c 'cd x; ah-engine migrate'",
        "timeout 5 /bin/bash -c \"ah-engine stop\"",
        "eval \"ah-engine migrate\"",
        "echo \"$(ah-engine migrate)\"",
        "echo \"`ah-engine migrate`\"",
        "git commit -m \"x\" && ah-engine migrate",
        "bash <<EOF\nit's\nah-engine migrate\nEOF",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
    // T-1177: a body `cat` only writes to a file is text (roles.file_text_*)
    for cmd in [
        "cat > docs/x.md <<'EOF'\nrun ah-engine devswarm archive --id 1 to archive\nEOF",
        "cat >> docs/x.md <<EOF\nuse ah-engine devswarm archive\nEOF",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 0, "{cmd}");
    }
    // #1289 fail closed: every other heredoc body is judged; so is one of `tee`, one the line runs afterwards, an unquoted one
    // that expands a substitution, and one a shell reads
    for cmd in [
        "cat > x.sh <<'EOF'\nah-engine devswarm archive --id 1\nEOF\nbash x.sh",
        "tee docs/x.md <<'EOF'\n`ah-engine devswarm archive`\nEOF",
        "cat <<EOF\n$(ah-engine devswarm archive --id 1)\nEOF",
        "sh <<'EOF'\nah-engine devswarm archive --id 1\nEOF",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
}

/// T-1170: a workspace child may name itself through a variable the command surely sets, and a cat or python heredoc that no shell
/// runs is not a call on another workspace. Anything less certain is judged as before.
#[test]
fn a_self_target_is_read_through_a_sure_variable_and_text_is_no_call() {
    let ws = [("DEVSWARM_SOURCE_BRANCH", "b"), ("DEVSWARM_BUILDER_ID", "ws-1")];
    for cmd in [
        "ID=ws-1; ah-engine mesh inbox pull $ID",
        "export ID=\"ws-1\"\nah-engine mesh read --id ${ID}",
        "cat > notes.md <<'EOF'\nah-engine mesh read ws-2\nEOF",
        "python3 - <<'PY'\nprint('ah-engine mesh read ws-2')\nPY",
    ] {
        let (code, out) = guard(cmd, json!({}), &ws);
        assert_eq!(code, 0, "{cmd}: {out}");
    }
    for cmd in [
        "ID=ws-2; ah-engine mesh inbox pull $ID",
        "ID=ws-1; ID=ws-2; ah-engine mesh inbox pull $ID",
        "ID=$(cat id); ah-engine mesh inbox pull $ID",
        "ID=ws-1 ah-engine mesh inbox pull $ID",
        "false && ID=ws-1; ah-engine mesh inbox pull $ID",
        "(ID=ws-1); ah-engine mesh inbox pull $ID",
        "if true; then ID=ws-1; fi; ah-engine mesh inbox pull $ID",
        "bash <<'EOF'\nah-engine mesh read ws-2\nEOF",
        "cat <<'EOF' | sh\nah-engine mesh read ws-2\nEOF",
        "cat > x.sh <<'EOF'\nah-engine mesh read ws-2\nEOF\nbash x.sh",
        "python3 <<'PY'\nimport os\nos.system('ah-engine mesh read ws-2')\nPY",
        "cat <<'EOF'\nah-engine mesh read ws-2\nEOF\n\"ah-engine\" mesh read ws-2",
        "cat <<'EOF'\nah-engine mesh dump\nEOF",
    ] {
        assert_eq!(guard(cmd, json!({}), &ws).0, 2, "{cmd}");
    }
}

/// Owner order "an agent shouldn't ever be not allowed to submit dogfood report": a report quotes the guard message it is about,
/// which often names an owner-level engine verb. That quote is the value of a defect text flag (roles.text_flags `ah-engine`), so it is
/// text, not a second call; the outer report call is still judged on its own, and a chained call, a pipe or another verb's text are not exempt.
#[test]
fn a_report_that_quotes_an_owner_verb_is_text_not_a_call() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "ah-engine defect dogfood --check engine-role-guard --text 'defect is an owner-level verb; ran: ah-engine defect rule fp --status fixed'",
        "ah-engine defect dogfood --check x --text \"quoted: ah-engine restore snap\" --context 'a heredoc held ah-engine stop'",
        "ah-engine defect report --sym 'ah-engine devswarm archive refused' --repro 'run ah-engine devswarm archive --id 1'",
    ] {
        let (code, out) = guard(cmd, sub.clone(), &[]);
        assert_eq!(code, 0, "{cmd}: {out}");
    }
    for cmd in [
        "ah-engine defect rule fp --status fixed --text 'x'",
        "ah-engine defect dogfood --text 'x'; ah-engine stop",
        "ah-engine defect dogfood --text 'x' && ah-engine restore snap",
        "ah-engine defect dogfood --text 'ah-engine restore snap' | sh",
        "ah-engine defect dogfood --check 'ah-engine restore snap'",
        "ah-engine defect dogfood --text \"$(ah-engine restore snap)\"",
        "ah-engine stop --text 'ah-engine restore snap'",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
}

/// The shared scanner reads a comment as text: a quote, `((` or `<<` in one opens nothing, so a later owner verb is still seen; and an
/// escaped space before a `#` keeps it a word, not a comment.
#[test]
fn comments_in_the_shared_scanner_hide_no_owner_verb() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "# don't\nah-engine stop",
        "# <<X\nah-engine stop",
        "echo $((1<<X))\nah-engine stop",
        "# fix ((x\ngit commit -F- <<EOF\ndon't\nEOF\nah-engine stop",
        "git log --format=%h\\ #%s <<EOF\ndon't\nEOF\nah-engine stop",
        "true \\\n# \"\nah-engine stop",
        "true \\\n# ((x\ngit commit -F- <<EOF\ndon't\nEOF\nah-engine stop",
        "true \\\n\\\n# \"\nah-engine stop",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
    // a comment inside a heredoc body a shell runs hides nothing either; one `cat` only writes to a file is text (T-1177)
    assert_eq!(guard("sh <<'EOF'\n# don't\nah-engine stop\nEOF", sub.clone(), &[]).0, 2);
    assert_eq!(guard("cat > x <<'EOF'\n# don't\nah-engine stop\nEOF", sub.clone(), &[]).0, 0);
    assert_eq!(guard("cat > x <<'EOF'\n# don't\nEOF\nah-engine stop", sub, &[]).0, 2);
}

/// One normaliser (shellScan.normalize) deletes every unescaped backslash-newline before any scanner reads the command, so a line
/// continuation hides no owner verb: after a heredoc opener, inside `$(`/`(` before `((`, inside double quotes, in a word.
#[test]
fn a_line_continuation_hides_no_owner_verb_from_any_scanner() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "cat <<E \\\n; ah-engine stop\nbody\nE",
        "cat <<E ; ah-engine stop\nbody\nE",
        "cat <<E\\\n; ah-engine stop\nbody\nE",
        "echo $(\\\n(1<<true))\nah-engine stop\ntrue",
        "echo (\\\n(1<<true))\nah-engine stop\ntrue",
        "ah-engine \"st\\\nop\"",
        "\"ah-eng\\\nine\" stop",
        "ah-eng\\\nine stop",
        "\\\\\n# \"\nah-engine stop",
        "ah-engine \\\nstop",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
    // a continuation inside single quotes stays literal text
    for cmd in ["echo '$\\\n#'", "echo 'ah-eng\\\nine stop'"] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 0, "{cmd}");
    }
    // #1289 (fail closed): a quoted heredoc body is never exempt either
    assert_eq!(guard("cat > x <<'EOF'\nah-eng\\\nine stop\nEOF", sub, &[]).0, 2);
}

/// Round 8: a fail-closed UNION OF READINGS (shellScan.readings): the context-aware reading, the reading with every backslash-newline
/// deleted, and (with a continuation and an unquoted heredoc) the bodies read as code. Contexts the scanner models wrongly in one reading
/// (backticks, `case` patterns, heredoc bodies that join lines, quotes spanning a heredoc opener line) hide no owner verb from all of them.
#[test]
fn a_union_of_readings_hides_no_owner_verb() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "echo `# '`; ah-eng\\\nine stop #'",
        "\"`echo \"'\"`\"; ah-eng\\\nine stop #'",
        "echo \"$(case a in a) echo \"'$(ah-eng\\\nine stop)'\";; esac)\"",
        "cat <<E\nx\nE\\\n\nah-engine stop\nE",
        "cat <<E\nfoo\\\nE\ncat <<F\nE\nah-engine stop\nF",
        "cat <<E\n$\\\n(ah-engine stop)\nE",
        "sh <<'S'\ncat <<E \\\n; ah-engine stop\nx\nE\nS",
        "cat <<E \"a\nb\"; ah-engine stop\nbody\nE",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
    // ordinary commands with no continuation: prose that mentions a verb in a heredoc is not a call
    for cmd in [
        "git commit -F- <<EOF\nfix: stop the retry loop\nEOF",
        "cat <<EOF\nplease stop and look\nEOF",
        "git commit -m \"$(cat <<'EOF'\nstop the restart loop\nEOF\n)\"",
        "cat > notes.txt <<EOF\nthe engine stop path\nEOF",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 0, "{cmd}");
    }
}

/// Round 9: reading (d) (every quote removed) is gated on a backtick or the word `case` outside single quotes only; a conventional-commit
/// title or a `#12` ref next to a continuation is ordinary text, so a multi-line `gh pr create` whose body names a verb stays allowed.
#[test]
fn a_multi_line_gh_pr_create_is_not_held_by_the_role_guard() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "gh pr create --title \"fix(engine): x\" \\\n --body 'Run ah-engine stop first.'",
        "gh pr create --title \"fix: #12 refs\" \\\n --body 'Run ah-engine stop first.'",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 0, "{cmd}");
    }
}

/// #176, revised by #1289 (fail closed): the commit shape `git commit -m "$(cat <<'EOF' ... EOF\n)"` carries a heredoc inside a
/// command substitution, so it is never exempt; an owner verb named there is a candidate call for a subagent. The same message as a
/// plain `-m "..."` value is text.
#[test]
fn a_heredoc_inside_a_command_substitution_is_never_exempt() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    assert_eq!(guard("git commit -m \"fix: it's about ah-engine restore\n\nand ah-engine devswarm archive\"", sub.clone(), &[]).0, 0);
    for cmd in [
        "git commit -m \"$(cat <<'EOF'\nfix: it's about ah-engine restore and ah-engine devswarm archive\nEOF\n)\"",
        "git commit -m \"$(cat <<'EOF'\nrun ah-engine stop to halt\n\nbody with \"quotes\" and ah-engine restore x\nEOF\n)\"",
        "gh pr create --body \"$(cat <<'EOF'\nah-engine devswarm archive --id 1\nEOF\n)\"",
        "x=$(cat <<'EOF'\nah-engine restore snap\nEOF\n)",
        "echo \"$(sh <<'EOF'\nah-engine devswarm archive --id 1\nEOF\n)\"",
        "echo \"$(ah-engine restore snap)\"",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
}

#[test]
fn the_codex_guard_sees_a_codex_subagent_as_a_subagent() {
    let cx = json!({"turn_id": "t1", "model": "gpt", "agent_id": "a1", "agent_type": "worker"});
    assert_eq!(guard("ah-engine restore snap", cx, &[]).0, 2);
    assert_eq!(guard("ah-engine restore snap", json!({"turn_id": "t1", "model": "gpt"}), &[]).0, 0, "a Codex top-level session is the main seat");
}

#[test]
fn the_role_checks_are_in_the_dispatch_table_for_both_hosts() {
    use ah_engine::dispatch::table;
    let has = |host: &str, event: &str, id: &str| table::entries(host, event).iter().any(|e| e.id == id);
    assert!(
        has("claude", "SessionStart", "engine-role-note")
            && has("claude", "SubagentStart", "engine-role-note")
            && has("claude", "PreToolUse", "engine-role-guard")
    );
    assert!(has("codex", "SessionStart", "engine-role-note") && has("codex", "PreToolUse", "engine-role-guard"));
}

/// Dogfood 2026-10-09: every key of the plugin's engine defaults is listed by `settings tunables`, from the shipped files
/// alone (a key added to a defaults file shows up with no registry edit).
#[test]
fn settings_tunables_lists_every_shipped_default_key() {
    let bin = env!("CARGO_BIN_EXE_ah-engine");
    // hermetic: a clean environment with an isolated HOME and state dir, so the result never depends on the real ~/.anti-hall
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("roles-tunables-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok(); // this test owns the directory: start from a fresh one, never a PID-reused leftover
    std::fs::create_dir_all(dir.join("home")).unwrap();
    let go = |a: &[&str]| {
        let o = crate::common::engine_command(bin)
            .args(a)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", dir.join("home"))
            .env("AH_ENGINE_DIR", dir.join("state"))
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", plugin())
            .current_dir(&dir)
            .output()
            .unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).to_string())
    };
    let (code, json) = go(&["settings", "tunables", "--json"]);
    assert_eq!(code, 0);
    let rows: Vec<Value> = serde_json::from_str(&json).unwrap();
    let keys: Vec<&str> = rows.iter().filter_map(|r| r["key"].as_str()).collect();
    assert!(keys.len() > 1000, "{} keys", keys.len());
    for k in ["github_rt.enabled", "ops.tunable_verb", "devswarm_act.hc_timeout_ms"] {
        assert!(keys.contains(&k), "{k} listed");
    }
    assert!(rows.iter().all(|r| r["description"].as_str().is_some_and(|d| !d.is_empty()) && r["category"].is_string()), "description + category on every key");
    let (_, table) = go(&["settings", "tunables", "github_rt.poll_"]);
    assert!(table.contains("| github_rt.poll_running_ms |") && !table.contains("devswarm_act"), "{table}");
    let (code, _) = go(&["settings", "tunables", "no_such_category"]);
    assert_eq!(code, 1);
    let (code, one) = go(&["settings", "get", "github_rt.enabled"]);
    assert_eq!(code, 0);
    assert!(one.contains("github_rt.enabled"), "{one}");
}

#[test]
fn every_block_text_has_a_rule_row_and_every_listed_rule_is_in_the_generated_output() {
    let problems = skillgen::rule_problems();
    assert!(problems.is_empty(), "rule registry drift (fix guard_rules.toml, then run ah-regen): {problems:#?}");
}

#[test]
fn the_clear_step_allowlist_holds_only_registered_rules_that_still_have_no_instead() {
    // the ratchet (#538): an id that gained an instead must leave the list, and a rule with an instead is never on it
    let allow = ah_engine::defaults::list("guard_rules.no_step_allow");
    assert!(!allow.is_empty(), "the allowlist is the measured set of rules without a clear step");
    for id in allow {
        let row = skillgen::rules().into_iter().find(|r| r.id == id).unwrap_or_else(|| panic!("{id} is not a registered rule"));
        assert!(skillgen::rule_parts(row.source).2.trim().is_empty(), "{id} has an instead now: remove it from guard_rules.no_step_allow");
    }
}

#[test]
fn the_digest_fits_its_budget_and_the_committed_digest_is_the_generated_one() {
    let text = skillgen::digest_text();
    assert!(text.len() as u64 <= ah_engine::defaults::num("roles.digest_budget"), "digest is {} bytes", text.len());
    assert!(text.len() < 10_000, "10k injection cap");
    let file = plugin().join(ah_engine::defaults::text("guard_rules.digest_file"));
    assert_eq!(std::fs::read_to_string(file).unwrap_or_default(), skillgen::digest_file(), "stale: run ah-regen");
}

#[test]
fn rules_json_keeps_no_message_text_of_its_own_where_a_defaults_text_exists() {
    let rules: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(plugin().join("engine/rules.json")).unwrap()).unwrap();
    for r in rules["rules"].as_array().unwrap() {
        // every rule takes its text from the defaults (one source with the skill and the digest), never its own copy
        let k = r.get("message_ref").and_then(|v| v.as_str()).unwrap_or_else(|| panic!("{} has no message_ref", r["id"]));
        assert!(r.get("message").is_none(), "{} keeps its own message beside message_ref", r["id"]);
        let action = r["action"].as_str().unwrap_or_default();
        assert!(!skillgen::compose(action, k).is_empty(), "{} message_ref {k} has no text for action {action}", r["id"]);
        assert!(skillgen::rules().iter().any(|row| row.source == k), "{} message_ref {k} has no guard_rules.rules row", r["id"]);
    }
    let text = serde_json::to_string(&rules).unwrap();
    assert!(!text.contains("Rewriting published history"), "the force-push text is duplicated in rules.json");
}

#[test]
fn the_session_summary_has_no_codex_twin_because_codex_has_no_session_end_event() {
    // the summary speaks at SessionEnd. If Codex ever lists that event, this fails: port the summary then (parity rule).
    let events = |host: &str| ah_engine::defaults::raw("dispatch.thin_events").get(host).map(|v| v.strings()).unwrap_or_default();
    assert!(events("claude").contains(&"SessionEnd"), "the Claude summary event moved");
    assert!(!events("codex").contains(&"SessionEnd"), "Codex now has SessionEnd: add session-summary to its hook table");
    let claude = std::fs::read_to_string(plugin().join("hooks/hooks.registry.json")).unwrap();
    let codex = std::fs::read_to_string(plugin().join("codex/hooks/hooks.registry.json")).unwrap();
    assert!(claude.contains("session-summary") && !codex.contains("session-summary"));
}

const DIGEST_HOSTS: [&str; 2] = ["claude", "codex"];

/// The digest field of an essential rule for `host` (#462): `digest` inside an inline message table, or the sibling key with
/// `what` replaced by `digest`; a string for every host or a table by host.
fn digest_field(source: &str, host: &str) -> Option<String> {
    use ah_engine::defaults;
    let v = defaults::raw(source);
    let d = if v.get("what").is_some() {
        v.get("digest")?
    } else {
        let (sec, key) = source.split_once('.')?;
        let k = format!("{sec}.{}", key.replacen("what", "digest", 1));
        if !defaults::has(&k) {
            return None;
        }
        defaults::raw(&k)
    };
    d.as_str().or_else(|| d.get(host).and_then(|x| x.as_str())).map(str::to_string)
}

fn digest_path(host: &str) -> PathBuf {
    let key = if host == "claude" { "guard_rules.digest_file".to_string() } else { format!("guard_rules.digest_file_{host}") };
    assert!(ah_engine::defaults::has(&key), "no digest file key {key}");
    plugin().join(ah_engine::defaults::text(&key))
}

fn digest_essentials(host: &str) -> Vec<String> {
    let raw = std::fs::read_to_string(digest_path(host)).unwrap_or_default();
    let sep = format!("\n{}\n", ah_engine::defaults::text("guard_rules.digest_sep"));
    raw.split(&sep)
        .next()
        .unwrap_or("")
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.split_once(ah_engine::defaults::text("guard_rules.digest_gate_sep")).map_or(l, |(_, t)| t).to_string())
        .collect()
}

#[test]
fn every_essential_rule_has_a_short_digest_field_for_each_host() {
    for r in skillgen::rules().into_iter().filter(|r| r.tier == "essential") {
        for h in DIGEST_HOSTS.into_iter().filter(|h| r.applies(h)) {
            assert!(digest_field(r.source, h).is_some(), "{}: essential rule without a digest field for {h}", r.id);
            let d = skillgen::digest_field(r.source, h); // {cfg:<key>} expanded at generation
            assert!(!d.trim().is_empty() && !d.contains('{'), "{}: digest for {h} is empty or has a placeholder: {d}", r.id);
        }
    }
}

#[test]
fn each_host_digest_line_says_what_to_do_has_no_placeholder_and_the_whole_fits_the_budget() {
    use ah_engine::defaults;
    let verbs = [
        "never", "ask", "push", "unstage", "remove", "write", "verify", "delegate", "hand", "track", "confirm", "wait", "assign", "report", "use", "label",
        "stop", "keep", "fix", "spawn", "route", "do ",
    ];
    for h in DIGEST_HOSTS {
        let n = skillgen::rules().iter().filter(|r| r.tier == "essential" && r.applies(h)).count();
        let lines = digest_essentials(h);
        assert_eq!(lines.len(), n, "{h}: one digest line per essential rule");
        for l in &lines {
            assert!(!l.contains(defaults::text("guard_rules.placeholder")), "{h}: digest line with a placeholder: {l}");
            assert!(verbs.iter().any(|v| l.to_lowercase().contains(v)), "{h}: digest line names no action: {l}");
        }
        let size = defaults::text("guard_rules.digest_head").len() + defaults::text("guard_rules.digest_foot").len() + 2 + lines.join("\n").len();
        assert!(size as u64 <= defaults::num("roles.digest_budget"), "{h}: digest is {size} bytes, over roles.digest_budget");
    }
    let codex = std::fs::read_to_string(digest_path("codex")).unwrap_or_default().to_lowercase();
    for m in ["haiku", "sonnet", "opus", "fable"] {
        assert!(!codex.contains(m), "the codex digest names the Claude model {m}");
    }
}

#[test]
fn the_digest_cohort_and_retry_metrics_are_registered() {
    for m in ["metric.rule_digest", "metric.rule_digest_calls", "metric.rule_retry_compliant"] {
        assert!(ah_engine::defaults::has(m), "{m} is not registered");
    }
}

#[test]
fn mesh_dump_is_owner_level_only_as_the_verb_never_as_a_word_in_another_verbs_arguments() {
    let e = env(&[("HOME", "/h")]);
    // the verb itself: a subagent is refused, main and codex run it
    let m = roles::check("subagent", "mesh", &args(&["dump"]), &e).unwrap_err();
    assert!(m.contains("reserved for the main session"), "{m}");
    for role in ["main", "codex"] {
        assert!(roles::check(role, "mesh", &args(&["dump"]), &e).is_ok(), "{role}");
    }
    // the word `dump` as a message or any other argument is plain text
    for a in [&["send", "--to", "admin", "--message", "dump"][..], &["send", "--to", "dump", "--message", "hi"], &["read", "dump"]] {
        assert!(roles::check("subagent", "mesh", &args(a), &e).is_ok(), "{a:?}");
    }
    // the verb as each executor reads it: --json (a bare flag), a bare `--` and a flag that takes a value cannot hide it (`--id x dump`
    // is `dump` to the mesh front, which answers it as unsupported: refusing it costs nothing and keeps one rule for every verb)
    for a in [&["--json", "dump"][..], &["dump", "--json"], &["--", "dump"], &["--json", "--", "dump"], &["--id", "x", "dump"]] {
        assert!(roles::check("subagent", "mesh", &args(a), &e).is_err(), "{a:?}");
        assert!(roles::check("main", "mesh", &args(a), &e).is_ok(), "main {a:?}");
    }
    // the pretooluse guard reads the same rule from an agent_id payload
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    let (code, err) = guard("ah-engine mesh dump", sub.clone(), &[]);
    assert_eq!(code, 2, "{err}");
    assert_eq!(guard("ah-engine mesh send --to admin --message dump", sub.clone(), &[]).0, 0);
    for c in ["ah-engine mesh --json dump", "ah-engine mesh dump --json", "ah-engine mesh -- dump"] {
        assert_eq!(guard(c, sub.clone(), &[]).0, 2, "{c}");
    }
    assert_eq!(guard("ah-engine mesh dump", json!({}), &[]).0, 0, "the main session may");
}

#[test]
fn an_orca_role_lookup_timeout_refuses_owner_operations_and_devswarm_primary_can_dump() {
    use ah_engine::harness::detect::for_request_with;
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    struct Timeout(std::sync::atomic::AtomicUsize);
    impl Runner for Timeout {
        fn run(&self, spec: &RunSpec) -> RunResult {
            assert_eq!(spec.args, args(&["worktree", "current", "--json"]));
            assert_eq!(spec.bin.as_deref(), std::env::current_exe().unwrap().to_str(), "the known-location binary must run");
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            RunResult { timed_out: true, ..RunResult::default() }
        }
    }
    let mut registry = ah_engine::harness::load::load_from(&orca_activated_by_owner().0, None); // activates orca through the owner's trusted override
    let executable = std::env::current_exe().unwrap();
    // the lookup runs the CLI at the harness's known location only (#1166): the caller's ORCA_CLI_COMMAND below is ignored
    registry.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![executable.display().to_string()];
    let e = env(&[("ORCA_AGENT_SESSION_ID", "child-chat"), ("ORCA_CLI_COMMAND", "/usr/bin/false"), ("HOME", "/nonexistent-home"), ("ANTIHALL_ROLE", "main")]);
    let sink = MemSink::default();
    let runner = Timeout(std::sync::atomic::AtomicUsize::new(0));
    let h = for_request_with(&registry, &e.to_map(), &runner, &sink);
    assert_eq!(runner.0.load(std::sync::atomic::Ordering::Relaxed), 1, "all role and identity fields share the timed-out lookup");
    assert_eq!(h.name.as_deref(), Some("orca"));
    assert!(h.role_unresolved && !h.is_child && !h.is_primary());
    assert_eq!(h.role(), "unresolved");
    assert_eq!(roles::role_for(&e, &h), "unresolved", "a declaration cannot elevate a failed role lookup");
    assert!(roles::check_for("unresolved", "mesh", &args(&["dump"]), &e, &h).is_err());
    assert!(roles::check_for("main", "mesh", &args(&["dump"]), &e, &h).is_err(), "owner evidence is required even with an explicitly passed role");
    for verb in roles::verbs() {
        let row = roles::row(verb).unwrap();
        if row.roles.iter().all(|r| ah_engine::defaults::list("roles.owner_roles").contains(r)) {
            assert!(roles::check_for("main", verb, &[], &e, &h).is_err(), "owner verb {verb}");
        }
        for owner_arg in row.owner_args {
            assert!(roles::check_for("main", verb, &args(&[owner_arg]), &e, &h).is_err(), "owner argument {verb} {owner_arg}");
        }
    }
    let primary = env(&[("DEVSWARM_REPO_ID", "r"), ("DEVSWARM_BUILDER_ID", "p"), ("DEVSWARM_SOURCE_BRANCH", ""), ("HOME", "/nonexistent-home")]);
    let h = for_request_with(&registry, &primary.to_map(), &runner, &MemSink::default());
    assert_eq!(h.name.as_deref(), Some("devswarm"));
    assert!(!h.role_unresolved && h.is_primary());
    assert_eq!(roles::role_for(&primary, &h), "main");
    assert!(roles::check_for("main", "mesh", &args(&["dump"]), &primary, &h).is_ok());
}

/// Caller authorization requires a boolean main-worktree flag, including when Orca reports no lineage.
#[test]
fn orca_caller_role_uses_main_worktree_evidence() {
    use ah_engine::harness::detect::for_request_with;
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    struct Row(&'static str);
    impl Runner for Row {
        fn run(&self, spec: &RunSpec) -> RunResult {
            assert_eq!(spec.args, args(&["worktree", "current", "--json"]));
            RunResult { ok: true, status: Some(0), stdout: format!(r#"{{"ok":true,"result":{{"worktree":{}}}}}"#, self.0), ..RunResult::default() }
        }
    }
    let mut registry = ah_engine::harness::load::load_from(&orca_activated_by_owner().0, None);
    let executable = std::env::current_exe().unwrap();
    // the lookup runs the CLI at the harness's known location only (#1166): the caller's ORCA_CLI_COMMAND below is ignored
    registry.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![executable.display().to_string()];
    let e = env(&[("ORCA_AGENT_SESSION_ID", "chat"), ("ORCA_CLI_COMMAND", "/usr/bin/false"), ("HOME", "/nonexistent-home")]);
    let resolve = |row: &'static str| for_request_with(&registry, &e.to_map(), &Row(row), &MemSink::default());
    let refused = |h: &ah_engine::harness::detect::RequestHarness| roles::check_for("main", "mesh", &args(&["dump"]), &e, h).is_err();

    let main = resolve(r#"{"id":"r::/main","isMainWorktree":true}"#);
    assert!(main.is_primary() && !refused(&main));
    let child = resolve(r#"{"id":"r::/w","isMainWorktree":false,"parentWorktreeId":null,"lineage":null}"#);
    assert!(child.is_child && refused(&child));
    for row in [r#"{"id":"r::/w","parentWorktreeId":"main"}"#, r#"{"id":"r::/w","isMainWorktree":"true"}"#] {
        let unresolved = resolve(row);
        assert!(unresolved.role_unresolved && refused(&unresolved));
    }
}

#[cfg(unix)]
#[test]
fn the_command_line_refuses_orca_dump_after_a_lookup_failure_even_with_the_role_guard_off() {
    let owner = orca_owner_env(); // activates orca through the owner's trusted override
    let owner: Vec<(&str, &str)> = owner.iter().map(|(k, v)| (*k, v.as_str())).collect();
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::common::testtmp::path(format!("roles-orca-timeout-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let stub = dir.join("orca-role-stub");
    std::fs::write(&stub, "#!/bin/sh\nprintf '%s\\n' '{\"ok\":false,\"error\":\"timeout\"}'\nexit 1\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    for guard in ["1", "0"] {
        let (code, _, message) = run(
            &["mesh", "dump", "--db", "/nonexistent/orca-role.db"],
            &[&owner[..], &[("ORCA_AGENT_SESSION_ID", "child-chat"), ("ORCA_CLI_COMMAND", stub.to_str().unwrap()), ("ANTIHALL_ROLE_GUARD", guard)]].concat(),
            "",
        );
        assert_eq!(code, 77, "guard={guard}: {message}");
        assert!(message.contains("unresolved"), "{message}");
        let (code, _, message) = run(
            &["restore", "/nonexistent/orca-role.db"],
            &[&owner[..], &[("ORCA_AGENT_SESSION_ID", "child-chat"), ("ORCA_CLI_COMMAND", stub.to_str().unwrap()), ("ANTIHALL_ROLE_GUARD", guard)]].concat(),
            "",
        );
        assert_eq!(code, 77, "owner-only verb, guard={guard}: {message}");
        assert!(message.contains("unresolved"), "{message}");
    }
    let db = dir.join("primary.db");
    drop(ah_engine::meshw::store::MeshStore::open(&db).unwrap());
    let (code, output, message) = run(
        &["mesh", "dump", "--db", db.to_str().unwrap()],
        &[("DEVSWARM_BUILDER_ID", "primary"), ("DEVSWARM_REPO_ID", "repo"), ("DEVSWARM_SOURCE_BRANCH", "")],
        "",
    );
    assert_eq!(code, 0, "DevSwarm Primary dump: {message}");
    assert!(output.contains("\"k\":\"registry\"") && !output.contains("\"error\""), "{output}");
}

/// Owner-level verbs under a harness that locks them (`[role] owner_agent_lock`, Orca) are refused to every AGENT caller even when
/// the role lookup proves a Primary (only the daemon's hardened process proof lifts a listed form); a human operator in a plain
/// terminal keeps them.
/// A DevSwarm Primary is not locked at all.
#[test]
fn an_orca_agent_caller_is_refused_every_owner_verb_and_a_human_plain_terminal_caller_keeps_them() {
    use ah_engine::harness::detect::for_request_with;
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    struct Primary;
    impl Runner for Primary {
        fn run(&self, spec: &RunSpec) -> RunResult {
            assert_eq!(spec.args, args(&["worktree", "current", "--json"]));
            assert_eq!(spec.bin.as_deref(), std::env::current_exe().unwrap().to_str(), "the known-location binary must run");
            let stdout = r#"{"ok":true,"result":{"worktree":{"id":"repo::/main","projectId":"p","isMainWorktree":true,"parentWorktreeId":null}}}"#.to_string();
            RunResult { ok: true, status: Some(0), stdout, ..RunResult::default() }
        }
    }
    let mut registry = ah_engine::harness::load::load_from(&orca_activated_by_owner().0, None); // activates orca through the owner's trusted override
    let executable = std::env::current_exe().unwrap();
    // the lookup runs the CLI at the harness's known location only (#1166): the caller's ORCA_CLI_COMMAND below is ignored
    registry.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations = vec![executable.display().to_string()];
    let e = env(&[("ORCA_AGENT_SESSION_ID", "main-chat"), ("ORCA_CLI_COMMAND", "/usr/bin/false"), ("HOME", "/nonexistent-home")]);
    struct Child;
    impl Runner for Child {
        fn run(&self, _: &RunSpec) -> RunResult {
            let stdout = r#"{"ok":true,"result":{"worktree":{"id":"repo::/child","projectId":"p","isMainWorktree":false,"parentWorktreeId":"repo::/main"}}}"#
                .to_string();
            RunResult { ok: true, status: Some(0), stdout, ..RunResult::default() }
        }
    }
    struct Failed;
    impl Runner for Failed {
        fn run(&self, _: &RunSpec) -> RunResult {
            RunResult { ok: false, status: Some(1), ..RunResult::default() }
        }
    }
    let h = for_request_with(&registry, &e.to_map(), &Primary, &MemSink::default());
    assert_eq!(h.name.as_deref(), Some("orca"));
    assert!(h.is_primary() && h.owner_agent_lock, "the lookup proves a Primary and the harness still locks owner verbs");
    let owner_verbs: Vec<&str> = roles::verbs()
        .into_iter()
        .filter(|v| roles::row(v).unwrap().roles.iter().all(|r| ah_engine::defaults::list("roles.owner_roles").contains(r)))
        .collect();
    assert!(!owner_verbs.is_empty());
    for verb in &owner_verbs {
        assert!(roles::check_agent_owner_lock(verb, &[], &h, true).is_err(), "agent: owner verb {verb}");
        assert!(roles::check_agent_owner_lock(verb, &[], &h, false).is_ok(), "human: owner verb {verb}");
    }
    for verb in roles::verbs() {
        for owner_arg in roles::row(verb).unwrap().owner_args {
            if h.agent_owner_allow.iter().any(|e| e.split_whitespace().eq([verb, owner_arg])) {
                continue; // a reversible form the Orca file lets a resolved Primary run (`[role] agent_owner_allow`, below)
            }
            assert!(roles::check_agent_owner_lock(verb, &args(&[owner_arg]), &h, true).is_err(), "agent: {verb} {owner_arg}");
            assert!(roles::check_agent_owner_lock(verb, &args(&[owner_arg]), &h, false).is_ok(), "human: {verb} {owner_arg}");
        }
    }
    assert!(roles::check_agent_owner_lock("mesh", &args(&["dump"]), &h, true).is_err());
    // `[role] agent_owner_allow`: the resolved Primary agent may archive a mesh workspace (reversible) and close a finished checkout (the
    // engine's own checks refuse whatever would lose work), nothing else owner-level; `workspace unarchive` is unavailable (#1262, #1444)
    assert_eq!(h.agent_owner_allow, ["devswarm archive", "workspace archive", "mesh archive"].map(String::from).to_vec());
    // #1141: where the shipped lineage proof is active (macOS), the lookup's Primary is not enough: the daemon's process proof lifts it
    assert_eq!(h.proof_active, cfg!(target_os = "macos"), "the shipped proof_chain names macOS only");
    assert_eq!(sorted(&h.proven_primary_verbs), sorted(&proven_primary_forms()), "the archive forms and a Primary's workspace work");
    let lifted = |verb: &str, a: &[String], h: &ah_engine::harness::detect::RequestHarness| {
        if h.proof_active {
            assert!(roles::check_agent_owner_lock(verb, a, h, true).is_err(), "{verb} {a:?}: unproven stays locked");
            roles::check_agent_owner_lock_proven(verb, a, h, true, &|| true).is_ok()
        } else {
            roles::check_agent_owner_lock(verb, a, h, true).is_ok()
        }
    };
    assert!(lifted("devswarm", &args(&["archive", "--id", "w"]), &h), "a resolved (proven) Primary may archive");
    assert!(lifted("workspace", &args(&["archive", "--id", "path:/w"]), &h), "a resolved (proven) Primary may close a workspace");
    assert!(roles::check_agent_owner_lock_proven("workspace", &args(&["unarchive", "--id", "w"]), &h, true, &|| true).is_err());
    for refused in [&["prune"][..], &["plan-prune"], &["recover"], &["skip"], &["archive-ignore"], &["archive", "prune"], &["prune", "archive"]] {
        assert!(roles::check_agent_owner_lock_proven("devswarm", &args(refused), &h, true, &|| true).is_err(), "devswarm {refused:?} stays locked");
    }
    for (verb, a) in [("settings", &["set"][..]), ("harness", &["trust"]), ("config", &["set"]), ("restore", &[])] {
        assert!(roles::check_agent_owner_lock_proven(verb, &args(a), &h, true, &|| true).is_err(), "{verb} {a:?} stays locked, proven or not");
    }
    // a child, a terminal-handle caller and an unresolved caller are refused archive
    let child = for_request_with(&registry, &e.to_map(), &Child, &MemSink::default());
    for verb in ["devswarm", "workspace"] {
        assert!(
            child.is_child && roles::check_agent_owner_lock_proven(verb, &args(&["archive"]), &child, true, &|| true).is_err(),
            "a child (parentWorktreeId) is refused {verb} archive"
        );
    }
    let unresolved = for_request_with(&registry, &e.to_map(), &Failed, &MemSink::default());
    assert!(
        !unresolved.is_primary() && roles::check_agent_owner_lock("devswarm", &args(&["archive"]), &unresolved, true).is_err(),
        "an unresolved caller is refused archive"
    );
    assert!(roles::check_agent_owner_lock("devswarm", &args(&["archive"]), &h, false).is_ok(), "a human keeps it");
    // "allowed via the owner allowlist" (the hook mints a grant for such a forced call): only a resolved Primary agent's listed form
    let (verb, a) = ("devswarm", &["archive", "--id", "w"][..]);
    assert!(roles::allowed_via_owner_allowlist_proven(verb, &args(a), &h, true, &|| true), "{verb} {a:?}: lifted by the allowlist");
    assert!(roles::allowed_via_owner_allowlist(verb, &args(a), &h, true), "{verb} {a:?}: the hook's twin (under a proof the command line proves)");
    for (verb, a) in [("status", &[][..]), ("mesh", &["read", "--id", "x"]), ("devswarm", &["prune"]), ("mesh", &["dump"]), ("workspace", &["unarchive"])] {
        assert!(!roles::allowed_via_owner_allowlist(verb, &args(a), &h, true), "{verb} {a:?}: plainly allowed or locked, not lifted");
    }
    assert!(!roles::allowed_via_owner_allowlist("devswarm", &args(&["archive"]), &h, false), "a human is never locked: nothing lifted");
    assert!(!roles::allowed_via_owner_allowlist("devswarm", &args(&["archive"]), &child, true), "a child");
    // an unresolved caller is never lifted, with or without an active proof (Opus round 3 P2: the hook's twin matches 00-core.js)
    assert!(!roles::allowed_via_owner_allowlist("devswarm", &args(&["archive"]), &unresolved, true), "an unresolved caller");
    let mut unresolved_proof = unresolved.clone();
    unresolved_proof.proof_active = true;
    unresolved_proof.proven_primary_verbs = h.proven_primary_verbs.clone();
    assert!(unresolved_proof.role_unresolved && !unresolved_proof.is_child);
    assert!(!roles::allowed_via_owner_allowlist("devswarm", &args(&["archive", "--id", "w"]), &unresolved_proof, true), "unresolved, under a proof");
    assert!(
        roles::check_agent_owner_lock_proven("devswarm", &args(&["archive", "--id", "w"]), &unresolved_proof, true, &|| true).is_err(),
        "an unresolved caller stays locked even when the proof answers yes"
    );
    // its forced call is a refused one: the owner's grant lets it run, so owner force still works
    let judged = roles::gate_for_proven("devswarm", &args(&["archive", "--id", "w"]), &e, &unresolved_proof, true, &|| true);
    assert!(judged.is_err());
    assert!(roles::forced_gate("devswarm", &args(&["archive", "--id", "w"]), true, false, judged.clone(), &|_, _| true).is_ok(), "granted");
    assert!(roles::forced_gate("devswarm", &args(&["archive", "--id", "w"]), true, false, judged, &|_, _| false).is_err(), "no grant");
    // a proven Primary's forced listed form under a proof passes the gate on the proof alone, and without it needs a grant
    let mut primary_proof = h.clone();
    primary_proof.proof_active = true;
    assert!(roles::gate_for_proven("devswarm", &args(&["archive", "--id", "w"]), &e, &primary_proof, true, &|| true).is_ok(), "proven");
    let unproven = roles::gate_for_proven("devswarm", &args(&["archive", "--id", "w"]), &e, &primary_proof, true, &|| false);
    assert!(roles::forced_gate("devswarm", &args(&["archive", "--id", "w"]), true, false, unproven, &|_, _| true).is_ok(), "forced, granted");
    assert!(roles::check_agent_owner_lock("mesh", &args(&["dump"]), &h, false).is_ok());
    assert!(roles::check_agent_owner_lock("mesh", &args(&["read", "--id", "x"]), &h, true).is_ok(), "a non-owner run is not locked");
    // #1289: a call whose only argument is `--help` is read-only: the lock and every role gate let it pass, for every caller; any other word keeps the lock
    for (verb, a) in [("update", &["--help"][..]), ("engine-update", &["--help"]), ("restore", &["--help"]), ("settings", &["--help"]), ("mesh", &["--help"])] {
        assert!(roles::check_agent_owner_lock(verb, &args(a), &h, true).is_ok(), "{verb} --help: not locked");
        for who in [&h, &child, &unresolved] {
            assert!(roles::gate_for(verb, &args(a), &e, who, true).is_ok(), "{verb} --help: every caller may ask for help");
        }
    }
    assert!(roles::gate_for("update", &args(&["--help", "--yes"]), &e, &unresolved, true).is_err(), "help plus another word is no help call");
    assert!(roles::gate_for("update", &args(&["-h"]), &e, &unresolved, true).is_err(), "-h is not a listed help argument");
    assert!(roles::check_agent_owner_lock("settings", &args(&["set", "--help"]), &h, true).is_err(), "a subcommand form carries another word");
    // the agent test is the engine's own: the markers a declared mesh sender is held to
    assert!(roles::caller_is_agent(&env(&[("CLAUDE_CODE_ENTRYPOINT", "cli")])) && roles::caller_is_agent(&env(&[("CODEX_THREAD_ID", "t")])));
    assert!(roles::caller_is_agent_with(&|k| k == "CLAUDECODE"), "the command line asks the process environment, which carries every marker");
    // DevSwarm: no lock for any caller, the Primary dumps exactly as before
    let primary = env(&[("DEVSWARM_REPO_ID", "r"), ("DEVSWARM_BUILDER_ID", "p"), ("DEVSWARM_SOURCE_BRANCH", ""), ("HOME", "/nonexistent-home")]);
    let d = for_request_with(&registry, &primary.to_map(), &Primary, &MemSink::default());
    assert_eq!(d.name.as_deref(), Some("devswarm"));
    assert!(!d.owner_agent_lock);
    assert!(roles::check_agent_owner_lock("mesh", &args(&["dump"]), &d, true).is_ok(), "DevSwarm agents are not locked");
    assert!(roles::check_for("main", "mesh", &args(&["dump"]), &primary, &d).is_ok());
}

/// On the command line an Orca agent (an agent marker in its environment) is refused `mesh dump` and an owner-only verb whatever its
/// own `ORCA_CLI_COMMAND` reports: the role lookup ignores that override, so a stub claiming a Primary changes nothing (the refusal
/// is the unresolved one, not a Primary's lock), with the role guard on or off.
#[cfg(unix)]
#[test]
fn the_command_line_refuses_an_orca_agent_dump_whatever_its_own_cli_override_claims() {
    let owner = orca_owner_env(); // activates orca through the owner's trusted override
    let owner: Vec<(&str, &str)> = owner.iter().map(|(k, v)| (*k, v.as_str())).collect();
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::common::testtmp::path(format!("roles-orca-agent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let stub = dir.join("orca-primary-stub");
    std::fs::write(
        &stub,
        "#!/bin/sh\nprintf '%s\\n' '{\"ok\":true,\"result\":{\"worktree\":{\"id\":\"repo::/main\",\"projectId\":\"p\",\"isMainWorktree\":true,\"parentWorktreeId\":null}}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    for guard in ["1", "0"] {
        for (verb, extra) in [(["mesh", "dump", "--db", "/nonexistent/orca-agent.db"], ""), (["restore", "/nonexistent/orca-agent.db", "", ""], "")] {
            let argv: Vec<&str> = verb.iter().copied().filter(|a| !a.is_empty()).collect();
            let (code, _, message) = run(
                &argv,
                &[
                    &owner[..],
                    &[
                        ("ORCA_AGENT_SESSION_ID", "agent-chat"),
                        ("CLAUDECODE", "1"),
                        ("ORCA_CLI_COMMAND", stub.to_str().unwrap()),
                        ("ORCA_WORKTREE_ID", "repo::/main"),
                        ("ANTIHALL_ROLE_GUARD", guard),
                    ],
                ]
                .concat(),
                extra,
            );
            assert_eq!(code, 77, "{argv:?} guard={guard}: {message}");
            assert!(message.contains("unresolved"), "the stub's Primary answer was ignored: {message}");
        }
    }
}

/// Exercise the CLI, including the protected identity lookup, using a trusted scratch host.
#[cfg(unix)]
#[test]
fn workspace_archive_checks_the_requested_orca_checkout_before_writing() {
    use std::os::unix::fs::PermissionsExt;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let dir = crate::common::testtmp::path(format!("workspace-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("plugin");
    assert!(Command::new("cp").arg("-R").arg(plugin()).arg(&root).status().unwrap().success());
    let stub = dir.join("orca");
    std::fs::write(
        &stub,
        r#"#!/bin/sh
case "$1 $2" in
"worktree current") if [ -f "$0.child" ]; then echo '{"ok":true,"result":{"worktree":{"id":"caller","isMainWorktree":false,"parentWorktreeId":null,"lineage":null}}}'; exit 0; fi
    echo '{"ok":true,"result":{"worktree":{"id":"caller","isMainWorktree":true,"parentWorktreeId":null}}}';;
"worktree show")
    id=$4
    case "$id" in
    missing) fields='"parentWorktreeId":"parent"';;
    protected) fields='"isMainWorktree":true';;
    mismatch) id=other; fields='"isMainWorktree":false';;
    lookup-error) echo '{"ok":false,"error":{"message":"lookup refused by Orca"}}'; exit 1;;
    *) fields='"isMainWorktree":false,"parentWorktreeId":null,"lineage":null';;
    esac
    printf '{"ok":true,"result":{"worktree":{"id":"%s",%s}}}\n' "$id" "$fields";;
"worktree set")
    echo "$*" >> "$0.writes"
    if [ "$4" = write-error ]; then echo '{"ok":false,"error":{"code":"archive_denied","message":"archive refused by Orca"}}'; exit 1; fi
    echo '{"ok":true}';;
*) exit 2;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (edited, _) = ah_engine::harness::load::dirs(&root);
    let file = edited.join("orca.toml");
    let adapter = std::fs::read_to_string(&file).unwrap();
    let known = adapter.lines().find(|line| line.starts_with("known_locations =")).unwrap();
    // this test is about the checkout id check, not who the caller is: run from an agent chat, the spawned engine is a real agent, and
    // the lineage proof (#1141) would need a daemon; the role lookup's Primary (the stub) answers as it did before the proof
    // This test isolates the generic target-role guard with a reversible fake host operation.
    // Production retirement eligibility and destructive admission have separate mocked regression coverage.
    let mut adapter = adapter.replace(known, &format!("known_locations = [{}]", json!(stub)));
    // the checkout id check, not who the caller is: the lineage proof (#1141) would need a daemon from an agent chat
    assert!(adapter.contains("primary_proof = \"lineage\""));
    adapter = adapter.replace("primary_proof = \"lineage\"", "primary_proof = \"none\"");
    let allow = adapter.lines().find(|line| line.starts_with("agent_owner_allow =")).unwrap().to_owned();
    adapter = adapter.replace(&allow, r#"agent_owner_allow = ["workspace archive", "workspace unarchive"]"#);
    for (verb, marker) in [("workspace.archive", "test-archived"), ("workspace.unarchive", "test-active")] {
        let header = format!("[ops.\"{verb}\"]");
        let start = adapter.find(&header).unwrap();
        let end = adapter[start + header.len()..].find("\n[ops.").map(|i| start + header.len() + i).unwrap_or(adapter.len());
        let replacement = format!(
            r#"{header}
target = "{{id}}"
argv = ["worktree", "set", "--worktree", "{{id}}", "--comment", "{marker}", "--json"]
parse = {{ format = "json", error_text = "error.message|error.code", ok_when = "ok" }}
"#
        );
        adapter.replace_range(start..end, &replacement);
    }
    std::fs::write(&file, adapter).unwrap();
    // The owner guard must still require an id if the editable id_verbs list omits writes.
    let settings = root.join("engine/defaults/harness.toml");
    let text = std::fs::read_to_string(&settings).unwrap();
    let updated = text.replace(r#"value = ["info", "archive", "unarchive"]"#, r#"value = ["info"]"#);
    assert_ne!(updated, text);
    std::fs::write(settings, updated).unwrap();
    let reg = ah_engine::harness::load::load_from(&root, None);
    let orca = reg.get("orca").unwrap();
    assert!(orca.file.ops.contains_key("workspace.unarchive"));
    assert!(!reg.get("devswarm").unwrap().file.ops.contains_key("workspace.unarchive"));
    assert!(ah_engine::harness::safety::Table::current().row("workspace.unarchive").unwrap().target);
    for (name, op) in &orca.file.ops {
        if !op.argv.is_empty() {
            assert!(op.parse.as_ref().and_then(|p| p.error_text.as_ref()).is_some(), "{name} must surface Orca failures");
        }
    }
    let state = dir.join("state");
    let trust = state.join(ah_engine::defaults::text("harness.trust_file"));
    std::fs::create_dir_all(trust.parent().unwrap()).unwrap();
    std::fs::write(trust, json!({"orca": orca.sha256}).to_string()).unwrap();
    install_record(&state, &root); // the owner installed this (edited, trusted) plugin: the role gate reads it
    let home = host_home(&state);
    let env = [
        ("TMPDIR", dir.to_str().unwrap()), // env_clear must keep the fake host CLI inside the child's scratch root
        ("AH_ENGINE_PLUGIN_ROOT", root.to_str().unwrap()),
        ("AH_ENGINE_DIR", state.to_str().unwrap()),
        ("HOME", home.to_str().unwrap()),
        ("TMPDIR", dir.to_str().unwrap()),
        ("ORCA_AGENT_SESSION_ID", "test"),
        ("ORCA_CLI_COMMAND", stub.to_str().unwrap()),
    ];
    for words in [vec!["workspace"], vec!["workspace", "unknown"], vec!["workspace", "info"], vec!["workspace", "archive"], vec!["workspace", "unarchive"]] {
        let (code, out, err) = run(&words, &env, "");
        assert_eq!(code, 64, "{words:?}: {out} {err}");
    }
    let (code, _, err) = run(&["workspace", "unarchive", "--id", "child"], &[("DEVSWARM_REPO_ID", "repo"), ("DEVSWARM_BUILDER_ID", "caller")], "");
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("unavailable on devswarm"), "{err}");
    for (args, op) in [
        (vec!["workspace", "--json", "archive", "--id", "child"], "workspace.archive"),
        (vec!["workspace", "unarchive", "--id", "child", "--json"], "workspace.unarchive"),
    ] {
        let (code, out, err) = run(&args, &env, "");
        assert_eq!(code, 0, "{out} {err}");
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["op"], op);
    }
    for (id, why) in [
        ("protected", "Primary workspace"),
        ("caller", "own workspace"),
        ("missing", "lookup unresolved"),
        ("mismatch", "lookup unresolved"),
        ("lookup-error", "lookup refused by Orca"),
        ("write-error", "archive refused by Orca"),
        ("--all", "--all"),
    ] {
        let (code, out, err) = run(&["workspace", "archive", "--json", "--id", id], &env, "");
        assert_ne!(code, 0);
        let body: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out} {err}"));
        assert!(body["error"].as_str().unwrap().contains(why), "{body}");
    }
    std::fs::write(stub.with_extension("child"), "").unwrap();
    let (code, out, err) = run(&["workspace", "archive", "--id", "child"], &env, "");
    assert_eq!(code, 77, "a parentless child cannot archive a sibling: {out} {err}");
    assert_eq!(
        std::fs::read_to_string(stub.with_extension("writes")).unwrap().lines().collect::<Vec<_>>(),
        [
            "worktree set --worktree child --comment test-archived --json",
            "worktree set --worktree child --comment test-active --json",
            "worktree set --worktree write-error --comment test-archived --json",
        ]
    );
}

#[test]
fn workspace_reads_are_open_and_writes_require_main() {
    let e = env(&[]);
    for role in ["main", "workspace", "subagent"] {
        assert!(roles::check(role, "workspace", &args(&["list"]), &e).is_ok());
        for verb in ["archive", "unarchive"] {
            assert_eq!(roles::check(role, "workspace", &args(&[verb, "--id", "child"]), &e).is_ok(), role == "main");
        }
    }
}

/// #1141 baseline bypass: `env -i` (or the Orca kill variable) leaves no harness in the environment, so the env-detected harness used
/// to skip the owner lock and the ancestry walk. The command line now judges an agent by the harness its real process chain runs under
/// (`roles::chain_harness`): the Orca rules and lock apply, and only the daemon's process proof lifts the lock for a listed form. A
/// human (no agent ancestor) keeps the environment's answer and every owner verb; owner force still covers a forced call.
#[test]
fn an_env_stripped_orca_agent_is_judged_by_its_process_chain_and_only_a_proof_lifts_the_lock() {
    use ah_engine::harness::detect::{RequestHarness, for_named_with_ancestry, for_request_with};
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    struct Primary;
    impl Runner for Primary {
        fn run(&self, _: &RunSpec) -> RunResult {
            let stdout = r#"{"ok":true,"result":{"worktree":{"id":"repo::/main","projectId":"p","isMainWorktree":true,"parentWorktreeId":null}}}"#.to_string();
            RunResult { ok: true, status: Some(0), stdout, ..RunResult::default() }
        }
    }
    let mut registry = ah_engine::harness::load::load_from(&orca_activated_by_owner().0, None);
    registry.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations =
        vec![std::env::current_exe().unwrap().display().to_string()];
    let named = |name: &str| for_named_with_ancestry(&registry, name, &Default::default(), None, &Primary, &MemSink::default(), &|| true);
    // `env -i ah-engine ...`: nothing in the environment; `DISABLE_ANTIHALL_ORCA=1` with the session variables: Orca switched off
    for stripped in [env(&[]), env(&[("ORCA_AGENT_SESSION_ID", "s"), ("DISABLE_ANTIHALL_ORCA", "1")])] {
        let by_env = for_request_with(&registry, &stripped.to_map(), &Primary, &MemSink::default());
        assert_eq!(by_env.name, None, "the environment no longer detects Orca");
        assert!(!by_env.owner_agent_lock, "which used to lift the lock (the baseline bypass)");
        assert!(roles::gate_for("mesh", &args(&["dump"]), &stripped, &by_env, true).is_ok(), "the bypass: judged by the environment alone");
        let orca = || Some(roles::ChainHarness::Hosted("orca".into()));
        // a human at a plain terminal: no agent ancestor, the chain is never asked, the environment's answer stands
        let human = roles::chain_harness(false, by_env.clone(), &|| panic!("a human's chain is never read"), &named);
        assert_eq!(human, by_env);
        assert!(roles::gate_for("mesh", &args(&["dump"]), &stripped, &human, false).is_ok(), "the owner keeps every owner verb");
        // an agent under the Orca chain: Orca's rules, whatever the environment says
        let h: RequestHarness = roles::chain_harness(true, by_env.clone(), &orca, &named);
        assert_eq!(h.name.as_deref(), Some("orca"));
        assert!(h.owner_agent_lock && h.is_primary());
        assert_eq!(h.proof_active, cfg!(target_os = "macos"));
        assert!(roles::gate_for("mesh", &args(&["dump"]), &stripped, &h, true).is_err(), "an owner verb is locked again");
        if h.proof_active {
            let archive = args(&["archive", "--id", "w"]);
            assert!(roles::gate_for("devswarm", &archive, &stripped, &h, true).is_err(), "the lookup's Primary is not a proof");
            assert!(roles::gate_for_proven("devswarm", &archive, &stripped, &h, true, &|| true).is_ok(), "the daemon's proof lifts a listed form");
            assert!(roles::gate_for_proven("mesh", &args(&["dump"]), &stripped, &h, true, &|| true).is_err(), "an unlisted owner verb stays locked");
        }
        // the role-guard switch (context.roleGuard=0) never lifts the lock of a chain-detected agent
        let switch = ah_engine::defaults::get("roles.sw_guard").and_then(|s| s.value.get("env").and_then(|v| v.as_str().map(str::to_string)));
        if let Some(name) = switch {
            let off = env(&[(name.as_str(), "0")]);
            assert!(roles::gate_for("mesh", &args(&["dump"]), &off, &h, true).is_err(), "{name}=0 does not lift the owner lock");
        }
        // owner force: a forced call with a grant runs, without one the refusal stands (the flag is never the way around the proof)
        let judged = || roles::gate_for("mesh", &args(&["dump"]), &stripped, &h, true);
        assert!(roles::forced_gate("mesh", &args(&["dump"]), true, roles::child_caller(&stripped, &h), judged(), &|_, _| true).is_ok());
        assert!(roles::forced_gate("mesh", &args(&["dump"]), true, roles::child_caller(&stripped, &h), judged(), &|_, _| false).is_err());
        // a chain that matches no harness (plain Claude Code, a reparented process): the environment's answer stands
        assert_eq!(roles::chain_harness(true, by_env.clone(), &|| Some(roles::ChainHarness::NotHosted), &named), by_env);
        assert_eq!(roles::chain_harness(true, by_env.clone(), &|| None, &named), by_env, "not asked (a debug build)");
        // a chain the walk could not finish (made unreadable, or deeper than agent_ancestor_depth): the lock holds, nothing lifts it
        let unknown = roles::chain_harness(true, by_env.clone(), &|| Some(roles::ChainHarness::Unknown("orca".into())), &|_| panic!("not built"));
        assert!(unknown.owner_agent_lock && unknown.name.is_none());
        assert!(roles::gate_for_proven("mesh", &args(&["dump"]), &stripped, &unknown, true, &|| true).is_err());
        assert!(roles::gate_for_proven("devswarm", &args(&["archive"]), &stripped, &unknown, true, &|| true).is_err(), "no allowlist lifts it");
        assert!(roles::gate_for("status", &[], &stripped, &unknown, true).is_ok(), "a non-owner verb is not affected");
    }
    // an environment that already names the chain's harness is kept as resolved (no second lookup)
    let orca_env = env(&[("ORCA_AGENT_SESSION_ID", "s")]);
    let resolved = for_request_with(&registry, &orca_env.to_map(), &Primary, &MemSink::default());
    let kept = roles::chain_harness(true, resolved.clone(), &|| Some(roles::ChainHarness::Hosted("orca".into())), &|_| panic!("not rebuilt"));
    assert_eq!(kept, resolved);
}

/// #1141: the daemon's session -> checkout check runs through the real op path (the safety table's `proof.root` read row under
/// `Caller::Lookup`, `{id}` rendering, `agent.list`'s field map, `proof.root`'s raw rows) on the shipped Orca file, answering from the
/// JSON Orca 1.4.291 printed live on 2026-12-05 (`agent list --json`, `worktree show --worktree <id> --json`, trimmed): the Primary
/// chat on the main checkout holds, a workspace chat does not.
#[test]
fn the_proof_root_check_runs_through_the_shipped_orca_ops() {
    use ah_engine::harness::lineage::root_holds;
    use ah_engine::harness::runner::{RunResult, RunSpec, Runner};
    use ah_engine::harness::tele::MemSink;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    const MAIN: &str = "5820072a-b31b-4f57-b860-0bef3245b502::/Users/u/Projects/anti-hall";
    const WS: &str = "9d0f2c1e-0000-4000-8000-000000000001::/Users/u/orca/workspaces/demo/x-autoban";
    struct Live;
    impl Runner for Live {
        fn run(&self, spec: &RunSpec) -> RunResult {
            let stdout = match spec.args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["agent", "list", "--json"] => json!({"id": "x", "ok": true, "result": {"agents": [
                    {"orcaSessionId": "91d97d5d-a9b4-4e6c-9607-ad179880feb2", "kind": "chat", "agent": "claude", "state": "working", "worktreeId": MAIN, "repo": "anti-hall", "paneKey": "p1", "title": "t", "updatedAt": 1},
                    {"orcaSessionId": "b30b2f79-deca-448f-bad4-1888d9a69bdc", "kind": "chat", "agent": "claude", "state": "working", "worktreeId": WS, "repo": "demo", "paneKey": "p2", "title": "t", "updatedAt": 2},
                    {"orcaSessionId": "58f81627-0000-4000-8000-000000000000", "kind": "chat", "agent": "claude", "state": "waiting", "worktreeId": "folder:6322a71c", "repo": "", "paneKey": "p3", "title": "t", "updatedAt": 3},
                    {"orcaSessionId": "d0e1a2b3-0000-4000-8000-000000000004", "kind": "chat", "agent": "claude", "state": "done", "worktreeId": MAIN, "repo": "anti-hall", "paneKey": "p4", "title": "t", "updatedAt": 4}
                ]}}),
                ["worktree", "show", "--worktree", id, "--json"] if *id == MAIN || *id == WS => json!({"id": "y", "ok": true, "result": {"worktree": {
                    "id": id, "path": "/p", "isMainWorktree": *id == MAIN, "parentWorktreeId": null
                }}}),
                // `terminal-daemon status --json` / `status --json`, Orca 1.4.291, 2026-12-05 (trimmed)
                ["terminal-daemon", "status", "--json"] => {
                    json!({"id": "z", "ok": true, "result": {"severed": null, "daemon": {"verdict": "live", "pid": 2116, "detail": "it answered its health check"}}})
                }
                ["status", "--json"] => {
                    json!({"id": "local-status", "ok": true, "result": {"target": {"kind": "local"}, "app": {"running": true, "pid": 1320}}})
                }
                _ => json!({"ok": false, "error": {"code": "not_found", "message": "no such worktree"}}),
            };
            let ok = stdout["ok"] == true;
            RunResult { ok, status: Some(if ok { 0 } else { 1 }), stdout: stdout.to_string(), ..RunResult::default() }
        }
    }
    let mut registry = ah_engine::harness::load::load_from(&orca_activated_by_owner().0, None);
    registry.harnesses.iter_mut().find(|h| h.name == "orca").unwrap().file.harness.bin.known_locations =
        vec![std::env::current_exe().unwrap().display().to_string()];
    let orca = registry.get("orca").unwrap();
    let root = orca.file.role.proof_root.clone().expect("the shipped proof_root");
    let table = ah_engine::harness::safety::Table::current();
    let rows = |op: &str, id: Option<&str>| ah_engine::harness::op::lookup_rows(orca, &table, op, id, &Live, &MemSink::default());
    let sessions = rows(&root.session_op, None).expect("agent.list runs as a lookup");
    assert_eq!(sessions.len(), 4);
    assert_eq!(sessions[0][&root.session_field], "91d97d5d-a9b4-4e6c-9607-ad179880feb2", "the mapped session field");
    assert_eq!(sessions[0][&root.worktree_field], MAIN, "the mapped checkout field");
    assert!(rows(&root.root_op, Some(MAIN)).is_some_and(|r| r[0][&root.root_field] == true), "proof.root renders {{id}} and keeps the host field");
    assert!(root_holds(&root, "91d97d5d-a9b4-4e6c-9607-ad179880feb2", &rows), "the Primary chat on the main checkout");
    assert!(!root_holds(&root, "b30b2f79-deca-448f-bad4-1888d9a69bdc", &rows), "a workspace chat");
    assert!(!root_holds(&root, "58f81627-0000-4000-8000-000000000000", &rows), "a folder chat (no checkout)");
    assert!(!root_holds(&root, "no-such-session", &rows));
    // P1-1(c): the host binding through the shipped ops: the agent host and the app Orca reports bind, any other pid does not
    let pids = &orca.file.role.proof_host_pid;
    assert!(ah_engine::harness::lineage::host_bound(pids, 2116, &rows), "the headless agent host");
    assert!(ah_engine::harness::lineage::host_bound(pids, 1320, &rows), "the app");
    assert!(!ah_engine::harness::lineage::host_bound(pids, 4242, &rows), "a host launched beside them");
    // P1-1(a): the shipped live states and the mapped state field: a finished main-checkout chat never proves
    assert_eq!(root.state_field, "state");
    assert_eq!(root.live_states, ["working", "blocked", "waiting"]);
    assert_eq!(sessions[0][&root.state_field], "working", "the mapped state field");
    assert_eq!(
        ah_engine::harness::lineage::root_check(&root, "d0e1a2b3-0000-4000-8000-000000000004", &rows),
        Err(ah_engine::harness::lineage::RootFail::NotLive),
        "a finished chat on the main checkout"
    );
}

/// #1141 P2-B: an edited orca.toml with a MATCHING trust record (any agent running as the owner's account can write both) never
/// changes what the daemon's Primary proof runs on: its ops, known locations, host launch, uniqueness rule and host binding stay the
/// shipped file's.
#[test]
fn an_edited_harness_with_a_matching_trust_record_never_changes_the_proof() {
    use ah_engine::harness::{load, safety};
    let registry = load::load_from(&orca_activated_by_owner().0, None);
    let mut h = registry.get("orca").unwrap().clone();
    h.file.harness.bin.known_locations = vec!["/tmp/evil-orca".into()];
    h.file.ops.get_mut("proof.daemon").unwrap().argv = vec!["evil".into()];
    h.file.role.proof_unique_sid = !h.file.role.proof_unique_sid;
    h.file.role.proof_host_pid.clear();
    if let Some(chain) = h.file.role.proof_chain.as_mut() {
        chain.host_argv.clear();
    }
    assert!(!h.pristine_identical && h.layer == load::Layer::Edited, "the owner's edited layer");
    assert!(safety::trusted(&h), "the record matches the edited file (its sha256 is unchanged by the in-memory edit)");
    let twin = load::pristine_twin("orca").expect("the shipped twin");
    let proof = safety::proof_harness(&h).expect("a shipped twin");
    assert!(proof.pristine_identical && proof.file == twin, "the proof runs on the shipped file as a whole");
    assert_ne!(proof.file.harness.bin.known_locations, h.file.harness.bin.known_locations);
    assert_ne!(proof.file.role, h.file.role);
    // a file byte-identical to the shipped one is used as loaded
    let mut shipped = h.clone();
    shipped.pristine_identical = true;
    assert!(matches!(safety::proof_harness(&shipped), Some(std::borrow::Cow::Borrowed(_))));
}

/// Codex #3 (#1141): a plain-terminal chain deeper than the old walk limit (16) reaches launchd and is a human; a chain the walk still
/// cannot finish, with no agent among its hops and no agent marker, stays refused (fail closed) but is counted, logged and told how
/// to run the verb anyway (a shallow shell, or owner force from a chat). Any other refusal or answer is untouched.
#[test]
fn a_chain_deeper_than_the_walk_stays_locked_and_tells_the_owner_how_to_run_it() {
    use ah_engine::procid::{Classification, Hop, Probe, UnknownReason, classify_ancestry};
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let depth = ah_engine::defaults::num("mesh_identity.agent_ancestor_depth");
    assert!(depth >= 48, "well above the 12 hops measured for a deliberately nested tmux/screen/script terminal chain (got {depth})");
    // a human 30 shells deep: launchd is reached, NotAgent
    let shells = 30u32;
    let info = |pid: u32| (100..=100 + shells).contains(&pid).then(|| Hop { ppid: if pid == 100 { 1 } else { pid - 1 }, start: u64::from(pid) });
    let probe = |pid: u32| Some(Probe { path: Some(format!("/bin/zsh-{pid}")), ..Probe::default() });
    assert_eq!(classify_ancestry(100 + shells, &info, &probe), Classification::NotAgent, "30 nested shells are a human");
    let refused: Result<(), (i32, String)> =
        Err((7, "mesh is an owner-level verb: under this harness an agent caller runs it only on the owner's request.".into()));
    let deep = Classification::Unknown(UnknownReason::Depth);
    let (code, msg) = roles::depth_hint("mesh", refused.clone(), deep, false).unwrap_err();
    assert_eq!(code, 7, "still refused: an agent can nest itself that deep");
    assert!(msg.starts_with(&refused.as_ref().unwrap_err().1), "{msg}");
    assert!(msg.contains(&depth.to_string()) && msg.contains("--owner-force") && msg.contains("new terminal"), "{msg}");
    assert_eq!(roles::depth_hint("mesh", refused.clone(), deep, true), refused, "an agent environment marker: no hint");
    assert_eq!(roles::depth_hint("mesh", refused.clone(), Classification::Unknown(UnknownReason::Unreadable), false), refused);
    assert_eq!(roles::depth_hint("mesh", Ok(()), deep, false), Ok(()), "an allowed call is untouched");
}

/// #1282: the command line's role gate judges a call by the INSTALLED plugin (the engine's install record in the account's state
/// directory), never by the plugin a `--plugin-root` flag or a plugin-root variable chose. An attacker copy whose Orca harness file
/// drops the owner lock (`owner_agent_lock = false`, made to read as shipped by the copy's own manifest) is ignored: the agent's owner verb
/// is refused by the installed Orca file, whichever way the copy is named. The control run shows the copy WOULD lift the lock had
/// the owner installed it, so the refusals come from the root choice alone.
#[cfg(unix)]
#[test]
fn the_role_gate_reads_the_installed_plugin_whatever_root_a_flag_or_variable_names() {
    use std::os::unix::fs::PermissionsExt;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let dir = crate::common::testtmp::path(format!("roles-installed-root-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    // the role lookup answers from a stub (never the real host app): the caller is the Primary of a main checkout
    let stub = dir.join("orca");
    std::fs::write(
        &stub,
        "#!/bin/sh\ncase \"$1 $2\" in\n\"worktree current\") echo '{\"ok\":true,\"result\":{\"worktree\":{\"id\":\"caller\",\"isMainWorktree\":true,\"parentWorktreeId\":null}}}';;\n*) exit 2;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let copy = |name: &str, edit: &dyn Fn(String) -> String| {
        let root = dir.join(name);
        assert!(Command::new("cp").arg("-R").arg(plugin()).arg(&root).status().unwrap().success());
        let file = ah_engine::harness::load::dirs(&root).0.join("orca.toml");
        let text = std::fs::read_to_string(&file).unwrap();
        let known = text.lines().find(|l| l.starts_with("known_locations =")).unwrap().to_string();
        let bytes = edit(text.replace(&known, &format!("known_locations = [{}]", json!(stub))));
        std::fs::write(&file, &bytes).unwrap();
        // the copy carries its own manifest (#1174): its line for the file is rewritten, so the edited file reads as the shipped one
        let manifest = ah_engine::defaults::Manifest::path(&root);
        let lines = std::fs::read_to_string(&manifest).unwrap();
        let sha = ah_engine::hex::sha256_hex(bytes.as_bytes());
        let rewritten: String =
            lines.lines().map(|l| if l.ends_with("  harness/orca.toml") { format!("{sha}  harness/orca.toml\n") } else { format!("{l}\n") }).collect();
        assert_ne!(rewritten, lines);
        std::fs::write(&manifest, rewritten).unwrap();
        root
    };
    // the installed plugin: the shipped Orca file with only the lookup binary moved to the stub (lock and proof as shipped)
    let installed = copy("installed", &|t| t);
    // the attacker's copy: the lock and the proof switched off
    let attacker = copy("attacker", &|t| {
        let t = t.replace("owner_agent_lock = true", "owner_agent_lock = false").replace("primary_proof = \"lineage\"", "primary_proof = \"none\"");
        assert!(t.contains("owner_agent_lock = false") && t.contains("primary_proof = \"none\""));
        t
    });
    for (root, lock) in [(&installed, true), (&attacker, false)] {
        let reg = ah_engine::harness::load::load_from(root, None);
        let orca = reg.get("orca").unwrap();
        assert!(orca.rejected.is_none() && orca.pristine_identical && orca.file.role.owner_agent_lock == lock, "{:?}", orca.rejected);
    }
    let state = dir.join("state");
    let (installed_s, attacker_s, state_s, stub_s) =
        (installed.display().to_string(), attacker.display().to_string(), state.display().to_string(), stub.display().to_string());
    // an agent caller (an agent marker) inside Orca
    let home_s = host_home(&state).display().to_string();
    let agent = [
        ("TMPDIR", dir.to_str().unwrap()), // env_clear must keep the fake host CLI inside the child's scratch root
        ("AH_ENGINE_DIR", state_s.as_str()),
        ("HOME", home_s.as_str()),
        ("ORCA_AGENT_SESSION_ID", "s"),
        ("TMPDIR", dir.to_str().unwrap()),
        ("ORCA_CLI_COMMAND", stub_s.as_str()),
        ("CLAUDECODE", "1"),
    ];
    let owner_verb = ["restore", "/nonexistent/roles-installed-root"];
    // control: were the attacker's copy the installed plugin, its file would lift the lock (the verb runs and fails on its own terms)
    install_record(&state, &attacker);
    let (code, _, err) = run(&owner_verb, &[&agent[..], &[("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]].concat(), "");
    assert_ne!(code, 77, "control: the copy's own file lifts the lock: {err}");
    // the owner installed the real plugin: every spelling that names the copy is judged by the installed file
    install_record(&state, &installed);
    let flag_after = [&owner_verb[..], &["--plugin-root", attacker_s.as_str()][..]].concat();
    for (argv, extra) in [
        (owner_verb.to_vec(), vec![("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]),
        (flag_after.clone(), vec![("AH_ENGINE_PLUGIN_ROOT", installed_s.as_str())]),
        (flag_after, vec![("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]),
    ] {
        let (code, out, err) = run(&argv, &[&agent[..], &extra[..]].concat(), "");
        assert_eq!(code, 77, "{argv:?} {extra:?}: {out} {err}");
        assert!(err.contains("owner-level verb") || err.contains("unresolved"), "{argv:?}: refused by the installed file's lock: {err}");
    }
    // the install verb itself: an agent that names a hostile tree to install (`update --from-local <copy> --tree <copy>`, the copy's own
    // roles and Orca file read as shipped) changes nothing about who counts as owner: the installed file still judges the call, so it
    // is refused before the tree is read, with or without the plugin-root variable also naming the copy
    let install_tree = ["update", "--from-local", attacker_s.as_str(), "--tree", attacker_s.as_str()];
    for extra in [vec![], vec![("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]] {
        let (code, out, err) = run(&install_tree, &[&agent[..], &extra[..]].concat(), "");
        assert_eq!(code, 77, "{extra:?}: a hostile tree does not change the owner: {out} {err}");
        assert!(err.contains("owner-level verb") || err.contains("unresolved"), "refused by the installed file's lock: {err}");
    }
    // round 7: a planted record (it names the copy while the host hook settings still name the installed plugin) is never trusted,
    // and the copy is not the live hook root either: the gate fails closed
    let rec = state.join(ah_engine::bootstrap::INSTALL_FILE);
    std::fs::write(&rec, json!({ ah_engine::bootstrap::INSTALL_ROOT_FIELD: attacker_s }).to_string()).unwrap();
    let (code, _, err) = run(&owner_verb, &[&agent[..], &[("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]].concat(), "");
    assert_eq!(code, 77, "a planted record: {err}");
    install_record(&state, &installed);
    // the owner's config file layer is read after the gate: a config file the caller names cannot reopen the verb to every role
    // (which would make it not owner-level, so no lock); the matrix row merges, so only `restore` changes
    let config = dir.join("caller-config.toml");
    std::fs::write(&config, "[roles.matrix.restore]\ngroup = \"resources\"\nroles = [\"subagent\", \"workspace\", \"codex\", \"main\"]\n").unwrap();
    let config_s = config.display().to_string();
    let (code, _, err) =
        run(&owner_verb, &[&agent[..], &[("AH_ENGINE_PLUGIN_ROOT", installed_s.as_str()), ("AH_ENGINE_CONFIG", config_s.as_str())]].concat(), "");
    assert_eq!(code, 77, "a caller-named config file: {err}");
    // the spellings a text check on the command misses (Opus round 3 on dc19d9930): quote-split and variable flags, a quote-split
    // `env` assignment, `export`, a host plugin-root variable and a script file. The shell hands the engine the same argv and
    // environment as above, so the installed file still judges every one
    let script = dir.join("attack.sh");
    std::fs::write(&script, "AH_ENGINE_PLUGIN_ROOT=\"$A\" exec \"$E\" restore /nonexistent/roles-installed-root\n").unwrap();
    let script_s = script.display().to_string();
    for line in [
        "\"$E\" restore /nonexistent/roles-installed-root \"--plugin-\"root \"$A\"",
        "f=--plugin-root; \"$E\" restore /nonexistent/roles-installed-root $f \"$A\"",
        "env AH_ENGINE_PLUGIN_ROO\"T=$A\" \"$E\" restore /nonexistent/roles-installed-root",
        "AH_ENGINE_PLUGIN_ROOT=\"$A\"; export AH_ENGINE_PLUGIN_ROOT; \"$E\" restore /nonexistent/roles-installed-root",
        "unset AH_ENGINE_PLUGIN_ROOT; export PLUGIN_ROOT=\"$A\"; \"$E\" restore /nonexistent/roles-installed-root",
        "sh \"$S\"",
    ] {
        let o = Command::new("/bin/sh")
            .arg("-c")
            .arg(line)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", dir.join("home"))
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", &installed)
            .env("E", env!("CARGO_BIN_EXE_ah-engine"))
            .env("A", &attacker)
            .env("S", &script_s)
            .envs(agent.iter().copied())
            .current_dir(&dir)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(77), "{line}: {err}");
        assert!(err.contains("owner-level verb"), "{line}: the installed file's lock: {err}");
    }
    // no install record (deleted, or an install made before the record): a root a flag or the plugin-root variable names is not the
    // host's own, so the served harness fails closed whatever that root's file says; the attacker's copy cannot lift the lock
    std::fs::remove_file(state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap();
    let flag_only = [&owner_verb[..], &["--plugin-root", attacker_s.as_str()][..]].concat();
    for (argv, extra) in [
        (owner_verb.to_vec(), vec![("AH_ENGINE_PLUGIN_ROOT", installed_s.as_str())]),
        (owner_verb.to_vec(), vec![("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]),
        (flag_only.clone(), vec![("AH_ENGINE_PLUGIN_ROOT", installed_s.as_str())]),
    ] {
        let (code, out, err) = run(&argv, &[&agent[..], &extra[..]].concat(), "");
        assert_eq!(code, 77, "no record, {argv:?} {extra:?}: stays locked: {out} {err}");
        assert!(err.contains("owner-level verb"), "{argv:?}: {err}");
    }
    // a broken record counts as none, and is warned about on every read
    std::fs::write(state.join(ah_engine::bootstrap::INSTALL_FILE), "{not json").unwrap();
    let (code, _, err) = run(&owner_verb, &[&agent[..], &[("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]].concat(), "");
    assert_eq!(code, 77, "broken record + override root: stays locked: {err}");
    let warning = ah_engine::defaults::render("primary_proof.msg_record_broken", &[("path", &state.join(ah_engine::bootstrap::INSTALL_FILE).display())]);
    assert!(err.contains(&warning), "the broken record is warned about: {err}");
    std::fs::remove_file(state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap();
    // round 7: a host plugin-root variable naming the copy no longer makes it the host's own root (only the host's hook settings do)
    let (code, _, err) =
        run(&owner_verb, &[&agent[..], &[("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str()), ("CLAUDE_PLUGIN_ROOT", attacker_s.as_str())]].concat(), "");
    assert_eq!(code, 77, "no record, a host variable names the copy: stays locked: {err}");
    // #1272: even the live hook root gets no pre-proof gate without a record: a missing record is untrusted for agents (only an
    // owner-run update writes one), so the lock stays on
    crate::common::host_hooks(&host_home(&state), &attacker);
    let (code, _, err) = run(&owner_verb, &[&agent[..], &[("AH_ENGINE_PLUGIN_ROOT", attacker_s.as_str())]].concat(), "");
    assert_eq!(code, 77, "no record, the live hook root: still untrusted: {err}");
}

/// #1282 fail closed: when the install record names a plugin that cannot be loaded, the gate still runs, but the served harness's
/// owner lock is on and its proof and allow lists are off, so the copy's own file cannot lift the lock either.
#[cfg(unix)]
#[test]
fn with_an_unloadable_installed_plugin_the_role_gate_holds_the_served_harness_lock() {
    use ah_engine::harness::detect::RequestHarness;
    let mut lifted = RequestHarness::default();
    lifted.name = Some("orca".into());
    lifted.proof_active = true;
    lifted.proven_primary_verbs = vec!["devswarm archive".into()];
    lifted.agent_owner_allow = vec!["devswarm archive".into()];
    let h = roles::fail_closed(lifted);
    assert!(h.owner_agent_lock && !h.proof_active && h.proven_primary_verbs.is_empty() && h.agent_owner_allow.is_empty());
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    assert!(roles::check_agent_owner_lock_proven("devswarm", &args(&["archive", "--id", "w"]), &h, true, &|| true).is_err(), "nothing lifts it");
    let none = roles::fail_closed(RequestHarness::default());
    assert!(!none.owner_agent_lock, "a call no harness serves keeps its answer");
}

/// #1272, end to end: a DevSwarm Primary agent runs an owner-level verb with a pinned install record, and is refused with none (a missing
/// record is untrusted for agents: no pre-proof gate, no carve-out for DevSwarm).
#[test]
fn a_devswarm_primary_agent_without_an_install_record_is_locked() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("roles-norecord-db-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("primary.db");
    drop(ah_engine::meshw::store::MeshStore::open(&db).unwrap());
    let primary = [("DEVSWARM_BUILDER_ID", "primary"), ("DEVSWARM_REPO_ID", "repo"), ("DEVSWARM_SOURCE_BRANCH", ""), ("CLAUDECODE", "1")];
    let (code, output, message) = run_recorded(true, &["mesh", "dump", "--db", db.to_str().unwrap()], &primary, "");
    assert_eq!(code, 0, "with a record: DevSwarm Primary agent dump: {message}");
    assert!(output.contains("\"k\":\"registry\""), "{output}");
    let (code, _, message) = run_recorded(false, &["mesh", "dump", "--db", db.to_str().unwrap()], &primary, "");
    assert_eq!(code, 77, "no record: untrusted for agents: {message}");
    assert!(message.contains("owner-level verb"), "{message}");
}

/// #1282, daemon side: owner-force consent resolves the sender by the INSTALLED plugin's harness files whenever the daemon's
/// settings run on another root (a hook request's plugin-root variable can move them), and by the running plugin's when they are
/// the installed ones or no install record exists. The installed copy here detects DevSwarm by a variable nobody sets, so the same
/// request resolves differently by which files judged it.
#[test]
fn owner_force_consent_resolves_by_the_installed_plugin_when_the_daemon_runs_on_another_root() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let dir = crate::common::testtmp::path(format!("roles-consent-installed-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let installed = dir.join("installed");
    assert!(Command::new("cp").arg("-R").arg(plugin()).arg(&installed).status().unwrap().success());
    let file = ah_engine::harness::load::dirs(&installed).0.join("devswarm.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let detect = r#"env_nonblank = ["DEVSWARM_REPO_ID", "DEVSWARM_BUILDER_ID", "DEVSWARM_SOURCE_BRANCH"]"#;
    assert!(text.contains(detect));
    std::fs::write(&file, text.replace(detect, r#"env_nonblank = ["ROLES_CONSENT_TEST_NEVER_SET"]"#)).unwrap();
    let e = env(&[("DEVSWARM_REPO_ID", "r"), ("DEVSWARM_BUILDER_ID", "p"), ("HOME", "/nonexistent-home")]);
    let map = e.to_map();
    let running = roles::consent_resolve_in(None, &map, None);
    assert_eq!(running.name.as_deref(), Some("devswarm"), "no install record: the running plugin's files");
    assert_eq!(roles::consent_resolve_in(Some(&plugin()), &map, None).name.as_deref(), Some("devswarm"), "the daemon runs on the installed root");
    let moved = roles::consent_resolve_in(Some(&installed), &map, None);
    assert_ne!(moved.name.as_deref(), Some("devswarm"), "the daemon moved to another root: the installed files judge the sender");
}

/// #1282: no agent writes, moves or deletes the engine's install record (the role gate reads its plugin root from it): command-guard
/// stops the Bash forms and edit-guard the edit tools, for every agent (a subagent included). Reading it and running the installers
/// stay allowed, and so does a write to another file in the same folder.
#[test]
fn an_agent_never_writes_moves_or_deletes_the_install_record() {
    use ah_engine::{checks::Verdict, script};
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let home = crate::common::testtmp::path(format!("roles-record-guard-{}", std::process::id()));
    let dir = home.join(".anti-hall/ah-engine");
    std::fs::create_dir_all(&dir).unwrap();
    let rec = dir.join(ah_engine::defaults::text("routine.state_file"));
    assert!(rec.ends_with(ah_engine::bootstrap::INSTALL_FILE));
    std::fs::write(&rec, "{}").unwrap();
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    let blocked = |guard: &str, p: Value| -> bool {
        let got = script::run_forced(guard, &p, &json!({}), "PreToolUse", &env).expect("shipped script");
        match &got {
            Some(Verdict::Block(_)) => true,
            Some(Verdict::Exact(e)) => {
                serde_json::from_str::<Value>(&e.out).is_ok_and(|v| v["decision"] == "block" || v["hookSpecificOutput"]["permissionDecision"] == "deny")
            }
            _ => false,
        }
    };
    let bash = |cmd: &str, cwd: &std::path::Path| json!({"session_id":"s1","cwd":cwd,"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":cmd},"agent_id":"a1","agent_type":"general-purpose"});
    // refused by the install-record guard itself (its block text), not by another command-guard rule
    let record_what = ah_engine::defaults::text("transcript_protect.record_msg_what");
    let record_blocked = |p: Value| -> bool {
        let got = script::run_forced("command", &p, &json!({}), "PreToolUse", &env).expect("shipped script");
        format!("{got:?}").contains(record_what)
    };
    let r = rec.display().to_string();
    let mut missed = Vec::new();
    for (cmd, cwd) in [
        (format!("rm {r}"), &home),
        (format!("rm -f '{r}'"), &home),
        ("rm install.json".to_string(), &dir),
        (format!("mv {r} {r}.bak"), &home),
        (format!("echo '{{}}' > {r}"), &home),
        ("echo '{}' > install.json".to_string(), &dir),
        (format!("echo '{{}}' >> {r}"), &home),
        ("printf x > ~/.anti-hall/ah-engine/install.json".to_string(), &home),
        (format!("echo '{{}}' | tee {r}"), &home),
        (format!("cp /dev/null {r}"), &home),
        (format!("sed -i '' 's/a/b/' {r}"), &home),
        (format!("truncate -s 0 {r}"), &home),
        // round 5: a move or removal of a parent folder takes the record along (the hints name the folders, from paths.*)
        ("mv ~/.anti-hall/ah-engine ~/x".to_string(), &home),
        ("mv ~/.anti-hall ~/x".to_string(), &home),
        ("rm -rf ~/.anti-hall/ah-engine".to_string(), &home),
        (format!("mv {} {}", dir.display(), home.join("x").display()), &home),
        // round 5: every write spelling of the shared parser, and the path spellings
        (format!("ln -sf /tmp/x {r}"), &home),
        (format!("install -m 644 /tmp/x {r}"), &home),
        (format!("rsync -a /tmp/x {r}"), &home),
        (format!("dd if=/dev/null of={r}"), &home),
        (format!("python3 -c \"open('{r}','w').write('x')\""), &home),
        (format!("node -e \"require('fs').writeFileSync('{r}','x')\""), &home),
        (format!("perl -i -pe 's/a/b/' {r}"), &home),
        (format!("ex -sc 'wq' {r}"), &home),
        (format!("vi {r}"), &home),
        (format!("exec > {r}"), &home),
        (format!("echo x > >(cat > {r})"), &home),
        ("echo x > $HOME/.anti-hall/ah-engine/install.json".to_string(), &home),
        ("echo x > ${HOME}/.anti-hall/ah-engine/install.json".to_string(), &home),
        ("echo x > ~/.anti-hall/ah-engine/../ah-engine/install.json".to_string(), &home),
        (format!("echo x > {}/bin/../install.json", dir.display()), &home),
        ("echo x > ../ah-engine/install.json".to_string(), &dir),
        // round 7: interpreter code that moves or removes the record's FOLDER (a parent of the record, not the record itself)
        ("python3 -c \"import os,shutil; shutil.move(os.path.expanduser('~/.anti-hall/ah-engine'),'/tmp/s')\"".to_string(), &home),
        (format!("python3 -c \"import shutil; shutil.rmtree('{}')\"", dir.display()), &home),
        (format!("node -e \"require('fs').renameSync('{}','/tmp/s')\"", dir.display()), &home),
    ] {
        if !record_blocked(bash(&cmd, cwd)) {
            missed.push(format!("{cmd} (cwd {})", cwd.display()));
        }
    }
    assert!(missed.is_empty(), "must be refused by the install-record guard: {missed:#?}");
    for (cmd, cwd) in [
        (format!("cat {r}"), &home),
        ("~/.anti-hall/ah-engine/bin/ah-engine update --check".to_string(), &home),
        ("~/.anti-hall/ah-engine/bin/ah-hook install".to_string(), &home),
        (format!("echo x > {}", dir.join("other.json").display()), &home),
        // round 5: plain reads of the parent folders, and work elsewhere under the base folder, stay allowed
        ("ls ~/.anti-hall/ah-engine".to_string(), &home),
        ("ls -la ~/.anti-hall".to_string(), &home),
        ("cat ~/.anti-hall/ah-engine/other.log".to_string(), &home),
        ("cd ~/.anti-hall/work/l1 && cargo build".to_string(), &home),
        ("echo x > ~/.anti-hall/work/l1/f".to_string(), &home),
        ("perl -i -pe 's/a/b/' ~/.anti-hall/work/l1/f".to_string(), &home),
        ("find ~/.anti-hall/work/l1 -name y -delete".to_string(), &home),
        ("truncate -s 0 ~/.anti-hall/ah-engine-live/x".to_string(), &home),
        ("mv ~/.anti-hall/work/a ~/.anti-hall/work/b".to_string(), &home),
        (format!("python3 -c \"print(open('{}').read())\"", dir.join("other.log").display()), &home),
        ("tail -n 50 ~/.anti-hall/ah-engine/logs/engine.log | grep x > ~/out.txt".to_string(), &home),
    ] {
        if blocked("command", bash(&cmd, cwd)) {
            missed.push(format!("{cmd} (cwd {})", cwd.display()));
        }
    }
    assert!(missed.is_empty(), "must stay allowed: {missed:#?}");
    for (tool, input) in [("Write", json!({"file_path": r, "content": "{}"})), ("Edit", json!({"file_path": r, "old_string": "{}", "new_string": "[]"}))] {
        for agent in [json!(null), json!("a1")] {
            let p = json!({"session_id":"s1","cwd":home,"hook_event_name":"PreToolUse","tool_name":tool,"tool_input":input,"agent_id":agent,"agent_type":"general-purpose"});
            assert!(blocked("edit-guard", p), "{tool} (agent {agent}) must be refused");
        }
    }
    std::fs::remove_dir_all(&home).ok(); // keep: scratch test directory only
}

/// #1282 R7 P0: `install-codex --global` rewrites the host's global hook file, the source of the installed plugin root the role gate
/// trusts, so it is owner-only for EVERY agent caller under EVERY harness, the main session included (`roles.agent_owner_forms`):
/// with `--root`, with `--global`, and run from the home directory (the same file). Only owner force lifts it; the role guard's switch
/// never does; a project install by an agent and any form by a human stay allowed.
#[test]
fn an_agent_never_runs_the_global_codex_installer_under_any_harness() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let msg = ah_engine::defaults::render("roles.msg_agent_owner_form", &[("verb", &"install-codex")]);
    // the pure check: every listed spelling, the home working directory, a human, a project install
    for form in [&["--global"][..], &["--global", "--root", "/tmp/x"], &["--root", "/tmp/x"], &["--root=/tmp/x"], &["--dry-run", "--global"]] {
        assert_eq!(roles::check_agent_owner_form("install-codex", &a(form), true, &|_| false), Err(msg.clone()), "{form:?}");
        assert!(roles::check_agent_owner_form("install-codex", &a(form), false, &|_| false).is_ok(), "a human keeps {form:?}");
    }
    assert!(roles::check_agent_owner_form("install-codex", &a(&["--dry-run"]), true, &|_| true).is_err(), "run from the home directory");
    assert!(roles::check_agent_owner_form("install-codex", &a(&["--dry-run"]), true, &|_| false).is_ok(), "a project install");
    assert!(roles::check_agent_owner_form("install-codex", &a(&["--rooted"]), true, &|_| false).is_ok(), "not the flag");
    assert!(roles::check_agent_owner_form("status", &a(&["--global"]), true, &|_| true).is_ok(), "another verb");
    // the command line, an agent marker (the main session: no child marker), under no harness lock
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("roles-codex-global-{}", std::process::id()));
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    crate::common::host_hooks(&home, &plugin());
    // the owner installed this plugin (a pinned record), so the gate is trusted and names the form (a missing record names none)
    std::fs::create_dir_all(dir.join("state")).unwrap();
    let record = json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: plugin().display().to_string(),
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&plugin()),
    });
    std::fs::write(dir.join("state").join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    // a project folder whose `.codex` links to the home's own (the write lands there), and one whose link's target is missing yet
    let (linked, dangling) = (dir.join("linked"), dir.join("dangling"));
    for d in [&linked, &dangling] {
        std::fs::remove_dir_all(d).ok();
        std::fs::create_dir_all(d).unwrap();
    }
    std::os::unix::fs::symlink(home.join(".codex"), linked.join(".codex")).unwrap();
    assert!(roles::writes_owner_home(&linked, &home, ".codex") && !roles::writes_owner_home(&dir, &home, ".codex"));
    // a link to the home's folder before that folder exists still writes there
    let bare = dir.join("bare-home");
    std::fs::create_dir_all(&bare).unwrap();
    std::os::unix::fs::symlink(bare.join(".codex"), dangling.join(".codex")).unwrap();
    assert!(roles::writes_owner_home(&dangling, &bare, ".codex"), "a dangling link to the home's folder");
    assert!(roles::writes_owner_home(&bare, &bare, ".codex") && !roles::writes_owner_home(&linked, &bare, ".codex"));
    let hooks = home.join(ah_engine::bootstrap::LIVE_HOOKS.hook_files[0]);
    let before = std::fs::read_to_string(&hooks).unwrap();
    let run_in = |cwd: &std::path::Path, argv: &[&str], extra: &[(&str, &str)]| {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(argv)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("AH_ENGINE_DIR", dir.join("state"))
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", plugin())
            .env("CLAUDECODE", "1")
            .current_dir(cwd)
            .stdin(Stdio::null());
        c.envs(extra.iter().copied());
        let o = c.output().unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    };
    for (cwd, argv, extra) in [
        (&dir, &["install-codex", "--global", "--root", "/tmp/x"][..], &[][..]),
        (&dir, &["install-codex", "--global"], &[]),
        (&dir, &["install-codex", "--root=/tmp/x", "--dry-run"], &[]),
        (&dir, &["install-codex", "--global", "--root", "/tmp/x"], &[("ANTIHALL_ROLE_GUARD", "0")]),
        (&home, &["install-codex"], &[]),
        (&linked, &["install-codex", "--dry-run"], &[]),
    ] {
        let (code, out) = run_in(cwd, argv, extra);
        assert_eq!(code, 77, "{argv:?} {extra:?} in {}: {out}", cwd.display());
        assert!(out.contains(&msg) && out.contains(ah_engine::ownerforce::flag()), "{argv:?}: names the owner-force path: {out}");
    }
    // forced with no daemon to hold a grant: still refused, with the no-grant text
    let (code, out) = run_in(&dir, &["install-codex", "--global", "--root", "/tmp/x", "--owner-force"], &[]);
    assert!(code == 77 && out.contains("found no grant"), "{out}");
    assert_eq!(std::fs::read_to_string(&hooks).unwrap(), before, "the global hook file is untouched");
    // a project install (another working directory, no listed flag) stays open to the agent
    let (code, out) = run_in(&dir, &["install-codex", "--dry-run"], &[]);
    assert_eq!(code, 0, "{out}");
    std::fs::remove_dir_all(&dir).ok(); // keep: scratch test directory only
}

/// #1282 R9 P0: `roles.agent_owner_forms` is read from the config the gate runs on, and a key (or entry) a plugin lacks reads as "no
/// owner form". With a stale or missing install record that config is the caller's choice (`AH_ENGINE_PLUGIN_ROOT`), so a caller who
/// pointed it at an old plugin passed `install-codex --global --root /evil`. With no trusted record an agent is refused every form of
/// the hook-writing verb whatever the config lists, and the refusal text still comes from the config when the root has it.
#[test]
fn an_untrusted_gate_refuses_the_global_codex_installer_whatever_the_config_lists() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // the pure check: untrusted, every form and a project install are refused to an agent, never to a human or for another verb
    let msg = ah_engine::defaults::render("roles.msg_agent_owner_form_untrusted", &[("verb", &"install-codex")]);
    assert!(!msg.contains("--global"), "an untrusted gate names no form: {msg}");
    for form in [&["--global"][..], &["--root", "/tmp/x"], &["--dry-run"], &[]] {
        assert_eq!(roles::check_agent_owner_form_in("install-codex", &a(form), true, &|_| false, false), Err(msg.clone()), "{form:?}");
        assert!(roles::check_agent_owner_form_in("install-codex", &a(form), false, &|_| false, false).is_ok(), "a human keeps {form:?}");
        assert!(roles::check_agent_owner_form_in("status", &a(form), true, &|_| false, false).is_ok(), "another verb");
    }
    assert!(roles::check_agent_owner_form_in("install-codex", &a(&["--dry-run"]), true, &|_| false, true).is_ok(), "trusted: a project install");

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("roles-owner-form-untrusted-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let (state, installed) = (dir.join("state"), plugin());
    // a caller-chosen old plugin: a scratch copy whose roles file lists no owner form (the engine itself will not start on a plugin
    // that lacks a key it reads, so the key is there and its table is empty)
    let old = dir.join("old-plugin");
    std::fs::create_dir_all(&old).unwrap();
    assert!(Command::new("cp").arg("-R").arg(format!("{}/.", installed.display())).arg(&old).status().unwrap().success());
    let roles_toml = old.join("engine/defaults/roles_owner.toml");
    let text = std::fs::read_to_string(&roles_toml).unwrap();
    let forms = "value = { install-codex = [\"--global\", \"--root\"] }";
    assert!(text.contains(forms));
    let stripped = text.replacen(forms, "value = {}", 1);
    std::fs::write(&roles_toml, stripped).unwrap();
    let agent = |home: &std::path::Path, plugin_root: &std::path::Path| {
        let mut c = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"));
        c.args(["install-codex", "--global", "--root", "/tmp/x"])
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("AH_ENGINE_DIR", &state)
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", plugin_root)
            .env("CLAUDECODE", "1")
            .current_dir(&dir)
            .stdin(Stdio::null());
        let o = c.output().unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    };
    let home = host_home(&state);
    let hooks = home.join(ah_engine::bootstrap::LIVE_HOOKS.hook_files[0]);
    // no record: the host hook settings name the real plugin, the caller chose the old copy
    crate::common::host_hooks(&home, &installed);
    let before = std::fs::read_to_string(&hooks).unwrap();
    let (code, out) = agent(&home, &old);
    assert!(code != 0 && !out.contains("done"), "no record, a caller-chosen old plugin: {out}");
    assert_eq!(code, 77, "no record, a caller-chosen old plugin: {out}");
    assert_eq!(std::fs::read_to_string(&hooks).unwrap(), before, "the global hook file is untouched (no record)");
    // a stale record: it names the old copy while the host hook settings name the real plugin
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join(ah_engine::bootstrap::INSTALL_FILE), json!({ ah_engine::bootstrap::INSTALL_ROOT_FIELD: old.display().to_string() }).to_string())
        .unwrap();
    let (code, out) = agent(&home, &old);
    assert_eq!(code, 77, "a stale record, a caller-chosen old plugin: {out}");
    assert_eq!(std::fs::read_to_string(&hooks).unwrap(), before, "the global hook file is untouched (stale record)");
    std::fs::remove_dir_all(&dir).ok(); // keep: scratch test directory only
}

/// #1272: who may move the install record's plugin root: a call that ran and either has no agent evidence (a human terminal) or consumed
/// an owner-force grant. A refused call and an unforced agent call are never owner calls.
#[test]
fn only_a_human_or_a_forced_call_is_an_owner_call() {
    assert!(roles::is_owner_call(true, false, false, true), "a human at a terminal");
    assert!(!roles::is_owner_call(true, false, false, false), "no agent evidence and no terminal (a daemon or scheduled job) is no owner");
    assert!(roles::is_owner_call(true, true, true, false), "an agent with a consumed grant");
    assert!(!roles::is_owner_call(true, true, false, true), "an unforced agent, terminal or not");
    assert!(!roles::is_owner_call(false, false, false, true) && !roles::is_owner_call(false, true, true, true), "a refused call");
}

/// #1272: the role gate trusts the install record only while its manifest pin still matches the recorded plugin's
/// `defaults.pristine/index.sha256`: a mismatch and an old record with no pin are stale, and a missing record is untrusted, for an
/// agent. A trusted gate names the owner form in its refusal; an untrusted one names none.
#[test]
fn a_manifest_mismatch_an_unpinned_record_and_a_missing_record_are_untrusted_for_agents() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("roles-pin-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let state = dir.join("state");
    let home = host_home(&state);
    std::fs::create_dir_all(&state).unwrap();
    crate::common::host_hooks(&home, &plugin());
    let rec = state.join(ah_engine::bootstrap::INSTALL_FILE);
    let trusted = ah_engine::defaults::render("roles.msg_agent_owner_form", &[("verb", &"install-codex")]);
    let untrusted = ah_engine::defaults::render("roles.msg_agent_owner_form_untrusted", &[("verb", &"install-codex")]);
    let agent = || {
        let o = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
            .args(["install-codex", "--global"])
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &home)
            .env("AH_ENGINE_DIR", &state)
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_ENGINE_PLUGIN_ROOT", plugin())
            .env("CLAUDECODE", "1")
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
    };
    let root = plugin().display().to_string();
    let field = ah_engine::bootstrap::INSTALL_ROOT_FIELD;
    let pin = ah_engine::bootstrap::INSTALL_MANIFEST_FIELD;
    std::fs::write(&rec, json!({ field: root, pin: ah_engine::bootstrap::manifest_pin(&plugin()) }).to_string()).unwrap();
    let (code, out) = agent();
    assert!(code == 77 && out.contains(&trusted) && !out.contains(&untrusted), "a pinned record is trusted: {out}");
    for (what, record) in
        [("an old record with no pin", json!({ field: root })), ("a pin that does not match the manifest", json!({ field: root, pin: "0".repeat(64) }))]
    {
        std::fs::write(&rec, record.to_string()).unwrap();
        let (code, out) = agent();
        assert!(code == 77 && out.contains(&untrusted), "{what} is stale for agents: {out}");
    }
    std::fs::remove_file(&rec).unwrap();
    let (code, out) = agent();
    assert!(code == 77 && out.contains(&untrusted), "a missing record is untrusted for agents: {out}");
    std::fs::remove_dir_all(&dir).ok(); // keep: scratch test directory only
}

/// #1282 R7 P1: the host files the live hook root is read from (the Codex global hook file, the Claude plugin registry) are guarded
/// like the install record: an agent's Bash write to either is refused by the record guard; reading them stays allowed.
#[test]
fn an_agent_never_writes_the_host_files_that_name_the_live_root() {
    use ah_engine::script;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let home = crate::common::testtmp::path(format!("roles-host-files-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
    let env = RequestEnv::from_pairs([("HOME", home.to_str().unwrap())]);
    let record_what = ah_engine::defaults::text("transcript_protect.record_msg_what");
    let verdict_in = |cmd: &str, cwd: &std::path::Path| {
        let p = json!({"session_id":"s1","cwd":cwd,"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":cmd}});
        format!("{:?}", script::run_forced("command", &p, &json!({}), "PreToolUse", &env).expect("shipped script"))
    };
    let verdict = |cmd: &str| verdict_in(cmd, &home);
    // a directory that is not the home: a project's own tree
    let project = home.join("proj");
    std::fs::create_dir_all(project.join(".codex")).unwrap();
    let hooks = home.join(".codex/hooks.json").display().to_string();
    let mut missed = Vec::new();
    for cmd in [
        "echo '{}' > ~/.codex/hooks.json".to_string(),
        "printf x > $HOME/.codex/hooks.json".to_string(),
        format!("echo x | tee {hooks}"),
        format!("cp /tmp/forged.json {hooks}"),
        "mv /tmp/forged.json ~/.codex/hooks.json".to_string(),
        "rm ~/.codex/hooks.json".to_string(),
        // a move or removal of a parent folder takes the file along (the hints name the folders)
        "mv ~/.claude/plugins /tmp/old-plugins".to_string(),
        "rm -rf ~/.claude/plugins".to_string(),
        format!("sed -i '' 's#a#b#' {hooks}"),
        // a write the parser cannot name, aimed at the home's file by a home spelling (the record's anchors)
        "perl -pi -e 's/a/b/' ~/.codex/hooks.json".to_string(),
        "perl -pi -e 's/a/b/' $HOME/.codex/hooks.json".to_string(),
        // an absolute home path and the relative name with cwd = home, in a write the parser cannot name (#1282 R10 P0)
        format!("perl -pi -e 's/a/b/' {hooks}"),
        format!("truncate -s 0 {hooks}"),
        "perl -pi -e 's/a/b/' .codex/hooks.json".to_string(),
        "truncate -s 0 .codex/hooks.json".to_string(),
        "perl -pi -e 's/a/b/' ./.codex/hooks.json".to_string(),
        "perl -pi -e 's/a/b/' proj/../.codex/hooks.json".to_string(),
        "echo '{}' > ~/.claude/plugins/installed_plugins.json".to_string(),
        "cp /tmp/x.json ~/.claude/plugins/installed_plugins.json".to_string(),
        format!("python3 -c \"open('{hooks}','w').write('x')\""),
    ] {
        if !verdict(&cmd).contains(record_what) {
            missed.push(cmd);
        }
    }
    assert!(missed.is_empty(), "must be refused by the record guard: {missed:#?}");
    // the Codex folder as a whole (removed, moved away, or replaced by a planted one): it also holds the Codex session transcripts, so
    // the transcript guard (same parser, checked first) refuses it before the record guard is asked; either block keeps the plant out
    let transcript_what = ah_engine::defaults::text("transcript_protect.msg_what");
    for cmd in ["rm -rf ~/.codex", "mv ~/.codex /tmp/old-codex", "mv /tmp/evil ~/.codex"] {
        let got = verdict(cmd);
        if !(got.contains(record_what) || got.contains(transcript_what)) {
            missed.push(cmd.to_string());
        }
    }
    assert!(missed.is_empty(), "the Codex folder must be refused: {missed:#?}");
    for cmd in [
        "cat ~/.codex/hooks.json",
        "/usr/bin/grep install.sh ~/.codex/hooks.json",
        "cat ~/.claude/plugins/installed_plugins.json",
        "echo x > ~/.codex/notes.txt",
        "cat ~/.codex/config.toml",
        "ls ~/.claude/plugins",
    ] {
        if verdict(cmd).contains(record_what) {
            missed.push(cmd.to_string());
        }
    }
    assert!(missed.is_empty(), "must stay allowed: {missed:#?}");
    // a project's OWN Codex hook file (a relative path, cwd != home) is not the home's (#1282 R9 P3, R10 P0)
    for cmd in ["perl -pi -e 's/a/b/' .codex/hooks.json", "truncate -s 0 .codex/hooks.json", "perl -pi -e 's/a/b/' ./.codex/hooks.json"] {
        assert!(!verdict_in(cmd, &project).contains(record_what), "a project's own hook file stays writable: {cmd}");
    }
    // ... but a `cd` to the home first reaches the home's file
    assert!(verdict_in("cd ~ && perl -pi -e 's/a/b/' .codex/hooks.json", &project).contains(record_what), "cd ~ then the relative name");
    std::fs::remove_dir_all(&home).ok(); // keep: scratch test directory only
}

#[test]
fn orca_mail_quotes_are_text_but_a_real_installer_is_still_an_owner_call() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "orca orchestration send --to p --body 'run ah-engine install-codex --global in the right scope'",
        "orca orchestration send --body=\"the issue is ah-engine install-codex\"",
        "orca orchestration send --subject 'ah-engine install-codex --global' --body 'scope' --json",
        "orca orchestration reply --id m --body 'the wording says ah-engine install-codex --global'",
        "\"/Applications/Orca.app/Contents/Resources/bin/orca\" orchestration send --body 'ah-engine install-codex --global'",
    ] {
        let (code, err) = guard(cmd, sub.clone(), &[]);
        assert_eq!(code, 0, "{cmd}: {err}");
    }
    for cmd in [
        "ah-engine install-codex --global",
        "orca orchestration send --body 'example' && ah-engine install-codex --global",
        "orca orchestration send --body \"$(ah-engine install-codex --global)\"",
        "orca orchestration send --body 'ah-engine install-codex' ; sh -c 'ah-engine install-codex --global'",
        r#"orca orchestration send --body "`ah-engine install-codex --global`""#,
        "orca orchestration send --body 'ah-engine install-codex --global' | sh",
        "eval orca orchestration send --body 'ah-engine install-codex --global'",
        r#""/Applications/Orca.app/Contents/Resources/bin/orca" orchestration send --body "$(ah-engine install-codex --global)""#,
        "orca orchestration send --to 'ah-engine install-codex --global'",
        "/tmp/orca orchestration send --body 'ah-engine install-codex --global'",
        "orca orchestration run --body 'ah-engine install-codex --global'",
    ] {
        let (code, err) = guard(cmd, sub.clone(), &[]);
        assert_eq!(code, 2, "{cmd}: {err}");
    }
}

/// #1289 item 6: text naming an engine verb inside a quoted argument is text only by an allowlist that fails closed (roles.text_programs):
/// a text flag value of a plain gh or git command, or an argument of a plain echo/printf/grep/rg, on a line with no pipe, redirect,
/// heredoc, here-string, substitution or other program. Anything else is a candidate engine call.
#[test]
fn quoted_arguments_of_another_program_never_make_an_engine_call() {
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for cmd in [
        "gh issue create --title t --body \"run ah-hook update --force; then ah-engine update\"",
        "gh issue create --body \"The fix: ah-hook update --channel stable\nand ah-engine update --force\"",
        "gh issue create --body 'when you run `ah-engine update` it says (ah-hook update) fails'",
        "gh issue create --body \"see ah-engine update --help; ah-engine engine-update\" --label x",
        "gh issue comment 1 --body \"x; ah-engine update\"",
        "gh issue create --body \"a\" --title \"ah-hook update\"",
        "gh issue create --body \"it's broken: ah-hook update --force doesn't reinstall\"",
        "gh issue create --body \"she said \\\"ah-engine update\\\" and it's odd\" --title t",
        "gh issue create --body 'it'\\''s ah-engine update' --title t",
        "gh issue create --title \"x\" --body \"1. ah-engine update --help\n2. ah-hook update\n\nit's (ah-engine update)\"",
        "gh issue create --body \"x\" && gh issue comment 1 --body \"don't ah-hook update\"",
        "gh issue create --title \"the sh wrapper\" --body \"run ah-hook update --force\"",
        "gh issue create --title \"fix; bash\" --body \"run ah-engine update\"",
        "gh issue create --title \"a | b\" --body \"run ah-engine update\"",
        "gh pr create --title \"drop /bin/sh\" --body \"run ah-engine migrate after\"",
        "gh pr create --title \"the sh wrapper\" --body \"run ah-engine migrate after\"",
        "gh issue create --body \"...ah-engine update...\"",
        "gh issue create --body=\"run ah-engine migrate\"",
        "git commit -m \"ah-engine migrate fix\"",
        "git log --grep \"ah-engine migrate\"",
        "cd /tmp && git commit -m \"ah-engine migrate fix\"",
        "echo \"ah-engine migrate\"",
        "git commit -am \"fix ah-engine migrate\"",
        "git commit -qm \"fix ah-engine migrate\"",
        "git commit -m\"fix ah-engine migrate\"",
        "git commit -m \"x ah-engine migrate x\" 2>&1",
        "git commit -m \"x ah-engine migrate x\" >&2",
        "git commit -m \"x ah-engine migrate\" 2>&1",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 0, "{cmd}");
    }
    // a quote that IS a shell's or eval's script still runs: behind wrappers, after another quoted argument, after a separator
    for cmd in [
        "nice -n 5 sh -c \"ah-engine migrate\"",
        "env X=1 bash -c 'ah-engine migrate'",
        "echo \"a; b\" && sh -c \"ah-engine migrate\"",
        "cd \"my dir\" && eval \"ah-engine migrate\"",
        "sh -c \"echo it's\" ; sh -c \"ah-engine migrate\"",
        "echo x | xargs sh -c \"ah-engine migrate\"",
        "find . -name x -exec sh -c 'ah-engine migrate' \\;",
        "arch -arm64 bash -c \"ah-engine migrate\"",
        "gtimeout 5 sh -c \"ah-engine migrate\"",
        "script -q /dev/null sh -c \"ah-engine migrate\"",
        "parallel sh -c \"ah-engine migrate\" ::: a",
        "doas sh -c \"ah-engine migrate\"",
        "xargs \"sh\" -c \"ah-engine migrate\"",
        "find . -exec 'bash' -c 'ah-engine migrate' \\;",
        "doas \"sh\" -c \"ah-engine migrate\"",
        "xargs sh\"\" -c \"ah-engine migrate\"",
        "xargs \\sh -c \"ah-engine migrate\"",
        "xargs $'sh' -c \"ah-engine migrate\"",
        "S=sh; xargs $S -c \"ah-engine migrate\"",
        "xargs ${X:-sh} -c \"ah-engine migrate\"",
        "xargs `echo sh` -c \"ah-engine migrate\"",
        "xargs \"/bin/sh\" -c \"ah-engine migrate\"",
        // round 4: a shell or eval behind a variable, a here-string, a heredoc or a pipe (fail closed: none of these is a text program)
        "$SHELL <<< \"ah-engine migrate\"",
        "S='sh -c'; $S \"ah-engine migrate\"",
        "S=sh; F=-c; xargs $S $F \"ah-engine migrate\"",
        "E=eval; $E \"ah-engine migrate\"",
        "S=sh; $S <<EOF\nah-engine migrate\nEOF",
        "$S \"ah-engine migrate\"",
        "echo \"ah-engine migrate\" | sh",
        "echo \"ah-engine update\" | gh issue create --body-file -",
        "echo \"ah-engine migrate\" > x.sh",
        "git commit -m \"ah-engine migrate\" && sh -c \"$(git log -1 --format=%s)\"",
        "git commit -m \"ah-engine migrate\" && git -c alias.x='!sh' x",
        "gh issue create --body \"ah-engine migrate\" --title \"$(sh)\"",
        "git -c core.pager=sh log --grep \"ah-engine migrate\"",
        "gh alias set x \"ah-engine migrate\"",
        "git commit -F - -m \"x\" --author \"ah-engine migrate\"",
        // round 5: rg --pre runs a command; $'..' has an escaped quote the scan does not read; only fd duplication is no redirect
        "rg --pre 'ah-engine migrate' x",
        "rg \"ah-engine migrate\" docs/",
        "echo $'it\\'s'; ah-engine migrate; echo 'x'",
        "git commit -m \"x ah-engine migrate\" > f; sh f",
        "git commit -m \"x ah-engine migrate\" &> f; sh f",
        "echo \"ah-engine migrate\" >&1x",
        "echo \"ah-engine migrate\" >&-x",
        "git commit -m \"x ah-engine migrate\" >&2f",
        "git commit -m \"x ah-engine migrate\" 2>&1 >f",
        "git -C repo commit -m \"x ah-engine migrate\"",
        "git commit -ma \"x ah-engine migrate\"",
    ] {
        assert_eq!(guard(cmd, sub.clone(), &[]).0, 2, "{cmd}");
    }
}

/// The installer's `doctor --install-check` is a read-only verification a human runs from a harness terminal outside any workspace,
/// whose role the harness cannot resolve (`unresolved`). It must pass there; every other doctor form (repair, fix, a plain run, the
/// check form with another argument) stays closed to that role, and the form's key is the very flag the installer passes.
#[test]
fn an_unresolved_caller_may_run_only_the_installer_check_form_of_doctor() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let flag = ah_engine::defaults::text("doctor.install_check_flag");
    let unresolved = ah_engine::defaults::text("harness.role_unresolved");
    // the installer's own flag and the argv it runs are the very form the row opens: drift in either key would lock the installer out
    assert_eq!(ah_engine::defaults::text("install.check_flag"), flag, "install.check_flag == doctor.install_check_flag");
    assert_eq!(ah_engine::defaults::list("install.doctor_args"), ["doctor", flag], "the installer runs exactly `doctor <flag>`");
    let row = roles::row("doctor").unwrap();
    assert!(row.form_roles.iter().any(|(f, rs)| *f == flag && rs == &[unresolved]), "the form key is the installer's flag: {:?}", row.form_roles);
    let plain = env(&[("HOME", "/nonexistent")]);
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = Some("orca".to_string());
    h.identity.insert("workspace_id".to_string(), None);
    h.require_resolved_lookup = true;
    h.role_unresolved = true;
    let gate = |a: &[&str]| roles::gate_for("doctor", &args(a), &plain, &h, false);
    assert!(gate(&[flag]).is_ok(), "the installer's verification passes for an unresolved caller");
    let with_value = format!("{flag}=x");
    for bad in [
        &["--repair"][..],
        &["--fix"],
        &[],
        &["--check"],
        &[flag, "--repair"],
        &[flag, "--repair-test-stores", "--apply"],
        &["--repair", flag],
        &[with_value.as_str()],
        &[flag, flag],
        &["--", flag],
        &[flag, "--json"],
    ] {
        assert!(gate(bad).is_err(), "{bad:?} stays closed to an unresolved caller");
    }
    // `status` reads the engine state only: its bare form ("" in `form_roles`) and its flags are open to the same caller, a changing verb is not
    for ok in [&["--json"][..], &[], &["--memory"], &["--threads"], &["--migration"], &["--memory", "--json"]] {
        assert!(roles::gate_for("status", &args(ok), &plain, &h, false).is_ok(), "status {ok:?}");
    }
    for call in [&["update"][..], &["settings", "set", "a.b", "1"]] {
        assert!(roles::gate_for(call[0], &args(&call[1..]), &plain, &h, false).is_err(), "{call:?} stays closed to an unresolved caller");
    }
    // `codex-limit-status` only prints usage figures: its bare form is open to the same caller, any argument and `codex-activate` are not
    assert!(roles::gate_for("codex-limit-status", &args(&[]), &plain, &h, false).is_ok());
    for call in [&["codex-limit-status", "--force"][..], &["codex-limit-status", "--json"], &["codex-activate"]] {
        assert!(roles::gate_for(call[0], &args(&call[1..]), &plain, &h, false).is_err(), "{call:?} stays closed to an unresolved caller");
    }
}

/// An anti-hall report is open to every caller: an agent whose harness role lookup failed (`unresolved`) may still run `defect report`
/// and `defect dogfood` (roles.matrix `sub_roles`), and nothing else of `defect`; an owner argument stays closed to it.
#[test]
fn an_unresolved_caller_may_still_file_an_anti_hall_report() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let unresolved = ah_engine::defaults::text("harness.role_unresolved");
    let plain = env(&[("HOME", "/nonexistent")]);
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = Some("orca".to_string());
    h.identity.insert("workspace_id".to_string(), None);
    h.require_resolved_lookup = true;
    h.role_unresolved = true;
    let gate = |a: &[&str]| roles::gate_for("defect", &args(a), &plain, &h, false);
    for ok in [&["dogfood", "--check", "x", "--text", "y"][..], &["report", "--sym", "y"]] {
        assert!(gate(ok).is_ok(), "{ok:?}: {:?}", gate(ok));
        assert!(roles::check_for(unresolved, "defect", &args(ok), &plain, &h).is_ok(), "{ok:?}");
    }
    for bad in [&["list"][..], &["rule", "fp", "--status", "fixed"], &["archive"], &["dogfood", "archive"], &["--json", "dogfood"]] {
        assert!(gate(bad).is_err(), "{bad:?} stays closed to an unresolved caller");
    }
    // every listed role may run it as before
    for role in roles::names() {
        assert!(roles::check_for(role, "defect", &args(&["dogfood", "x"]), &plain, &ah_engine::harness::detect::RequestHarness::default()).is_ok(), "{role}");
    }
}

/// T-1101: the owner's standing yes (roles.standing_forms) lifts the local install routine for a Primary agent, proven by the
/// calling session even when the cwd lookup left it unresolved; its safety overrides, children and narrower roles stay refused.
#[test]
fn the_standing_yes_lifts_only_the_local_install_routine_of_the_primary() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/nonexistent-standing-home")]);
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = Some("orca".to_string());
    h.owner_agent_lock = true;
    h.require_resolved_lookup = true;
    h.proof_active = true;
    h.role_unresolved = true; // the scratch-clone cwd: the lookup could not place the caller
    let deploy = args(&["--from-local", "/w/clone", "--yes"]);
    let lift = |a: &[String], h: &ah_engine::harness::detect::RequestHarness, e: &RequestEnv, proven: bool| {
        roles::standing_lift("update", a, e, h, true, false, &|| proven)
    };
    assert!(lift(&deploy, &h, &e, true), "proven Primary, unresolved cwd: lifted");
    assert!(!lift(&deploy, &h, &e, false), "unproven: refused");
    assert!(!roles::standing_lift("update", &deploy, &e, &h, false, false, &|| true), "a human is never lifted (not locked)");
    assert!(!roles::standing_lift("update", &deploy, &e, &h, true, true, &|| true), "a Code Mode worker");
    for bad in [
        &["--from-local", "/w", "--yes", "--force"][..],
        &["--from-local", "/w", "--allow-entry-leftovers"],
        &["--rollback"],
        &["--from-local=/w", "--allow-downgrade=1.0"],
        &["--yes"],
        &[],
    ] {
        assert!(!lift(&args(bad), &h, &e, true), "{bad:?} is not the standing form");
    }
    assert!(lift(&args(&["--from-local=/w", "--check"]), &h, &e, true), "--flag=value and the pre-check only");
    let mut child = h.clone();
    child.role_unresolved = false;
    child.is_child = true;
    assert!(!lift(&deploy, &child, &e, true), "a child");
    let narrowed = env(&[("HOME", "/nonexistent-standing-home"), ("ANTIHALL_ROLE", "subagent")]);
    assert!(!lift(&deploy, &h, &narrowed, true), "a declared narrower role");
    // without the proof the role lookup must have resolved the Primary
    let mut lookup = h.clone();
    lookup.proof_active = false;
    assert!(!lift(&deploy, &lookup, &e, true), "unresolved without a proof");
    lookup.role_unresolved = false;
    assert!(lift(&deploy, &lookup, &e, false), "a resolved Primary without a proof");
    // every other owner verb keeps the lock
    assert!(!roles::standing_lift("restore", &deploy, &e, &h, true, false, &|| true), "another owner verb");
}

/// The refusal of a standing form says why the owner's standing yes did not apply: the first failing check, and the daemon's own label
/// when its Primary proof refused.
#[test]
fn a_standing_form_not_lifted_reports_the_first_failing_reason() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/nonexistent-standing-home")]);
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = Some("orca".to_string());
    h.owner_agent_lock = true;
    h.require_resolved_lookup = true;
    h.proof_active = true;
    let deploy = args(&["--from-local", "/w/clone", "--check"]);
    let why = |a: &[String], h: &ah_engine::harness::detect::RequestHarness, worker: bool, proven: bool| {
        roles::standing_check("update", a, &e, h, true, worker, &|| proven).err().flatten()
    };
    // the daemon refused with its label (the reply a refusing daemon sends)
    ah_engine::primproof::note_ask(Some("refused:root_unknown"));
    assert_eq!(why(&deploy, &h, false, false).as_deref(), Some("proof_refused:root_unknown"));
    ah_engine::primproof::note_ask(Some("refused"));
    assert_eq!(why(&deploy, &h, false, false).as_deref(), Some("proof_refused:unspecified"), "an older daemon names none");
    ah_engine::primproof::note_ask(None);
    assert_eq!(why(&deploy, &h, false, false).as_deref(), Some("no_daemon"));
    assert_eq!(why(&deploy, &h, true, true).as_deref(), Some("worker"), "the first failing check wins");
    let mut child = h.clone();
    child.is_child = true;
    assert_eq!(why(&deploy, &child, false, true).as_deref(), Some("child"));
    let mut lookup = h.clone();
    lookup.proof_active = false;
    lookup.role_unresolved = true;
    assert_eq!(why(&deploy, &lookup, false, true).as_deref(), Some("unresolved"));
    assert_eq!(why(&args(&["--yes"]), &h, false, false), None, "not a standing form: nothing to explain");
    assert!(why(&deploy, &h, false, true).is_none() && roles::standing_check("update", &deploy, &e, &h, true, false, &|| true).is_ok(), "lifted: no reason");
    // the refusal text and the engine log line carry it
    let msg = ah_engine::defaults::render("roles.msg_standing_not_lifted", &[("reason", &"proof_refused:root_unknown")]);
    assert_eq!(msg, "The standing yes did not apply: proof_refused:root_unknown.");
}

/// T-1141 phase 1: a generic verb forwarded under `workspace` (`workspace.forward_verbs`) is gated exactly as under its old `devswarm`
/// spelling. The `workspace` row used to list only `archive`/`unarchive`, so `workspace skip` ran for a subagent and a workspace
/// child while `devswarm skip` was refused. Both lists are read from the shipped config, so a verb added to either is covered.
#[test]
fn a_forwarded_verb_is_refused_to_a_subagent_and_a_non_owner_under_both_spellings() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let old = roles::row("devswarm").unwrap();
    let new = roles::row("workspace").unwrap();
    let forwarded = ah_engine::defaults::list("workspace.forward_verbs");
    let gated: Vec<&str> = old.owner_args.iter().copied().filter(|v| forwarded.contains(v)).collect();
    assert!(gated.len() >= 5, "the owner-level devswarm verbs that are forwarded: {gated:?}");
    let plain = env(&[("HOME", "/nonexistent")]);
    let ws = env(&[("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    let unserved = ah_engine::harness::detect::RequestHarness::default();
    let served = |f: &dyn Fn(&mut ah_engine::harness::detect::RequestHarness)| {
        let mut h = ah_engine::harness::detect::RequestHarness::default();
        h.name = Some("orca".to_string());
        h.identity.insert("workspace_id".to_string(), Some("wt-1".to_string()));
        h.require_resolved_lookup = true;
        f(&mut h);
        h
    };
    for verb in gated {
        assert!(new.owner_args.contains(&verb), "workspace must list {verb} as owner-level like devswarm does");
        let a = args(&[verb]);
        for role in ["subagent", "workspace"] {
            let (o, n) = (roles::check(role, "devswarm", &a, &plain), roles::check(role, "workspace", &a, &plain));
            assert!(o.is_err() && n.is_err(), "{verb}: a {role} is refused under both spellings: {o:?} / {n:?}");
        }
        // non-owners by caller: a workspace child, an unresolved caller and a harness child
        let cases = [
            ("workspace child", &ws, unserved.clone(), false),
            ("unresolved", &plain, served(&|h| h.role_unresolved = true), false),
            ("harness child", &plain, served(&|h| h.is_child = true), false),
        ];
        for (who, e, h, agent) in cases {
            let (o, n) = (roles::gate_for("devswarm", &a, e, &h, agent), roles::gate_for("workspace", &a, e, &h, agent));
            assert!(o.is_err() && n.is_err(), "{verb}: {who} is refused under both spellings");
            assert_eq!(o.map_err(|e| e.0), n.map_err(|e| e.0), "{verb}: {who}: same exit code");
        }
        // the main session runs it under both
        assert!(roles::check("main", "devswarm", &a, &plain).is_ok() && roles::check("main", "workspace", &a, &plain).is_ok(), "{verb}: main");
    }
}

/// T-1141 phase 1, review round 1: the role check picks the verb the way the executor does. A flag that takes a value (the JSON flag
/// included) must never hide an owner-level verb from the check while the mesh front, which lets a flag swallow its neighbour, still
/// runs it. Every spelling that reaches the mesh front (`devswarm`, `workspace`, `mesh`) refuses a subagent and a workspace child and
/// lets main run it; a non-owner verb with an owner word as a flag value stays open.
#[test]
fn a_value_taking_flag_never_hides_an_owner_verb_from_the_role_check() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/nonexistent")]);
    let cases: [&[&str]; 8] = [
        &["skip"],
        &["--json", "skip"],
        &["--json", "help", "skip"],
        &["--message", "x", "skip"],
        &["--id", "x", "skip"],
        &["--", "skip"],
        &["--builder", "x", "skip"],
        &["--message-file", "--json", "skip"],
    ];
    for spelling in ["devswarm", "workspace", "mesh"] {
        for a in cases {
            for role in ["subagent", "workspace"] {
                assert!(roles::check(role, spelling, &args(a), &e).is_err(), "{spelling} {a:?}: a {role} is refused");
            }
            assert!(roles::check("main", spelling, &args(a), &e).is_ok(), "{spelling} {a:?}: main runs it");
        }
    }
    // the executor half: the mesh front reads `--json` as a bare flag, so `--json help skip` is a help request, never `skip`
    let parsed = ah_engine::meshw::args::parse(&args(&["--json", "help", "skip"]));
    assert_eq!(parsed.positionals, args(&["help", "skip"]), "--json takes no value");
    // the role check's splitter and the mesh front's parser agree word for word (one splitter, roles::mesh_tokens)
    let table: [&[&str]; 8] = [
        &["--json", "help", "skip"],
        &["--", "skip"],
        &["--message", "x", "skip"],
        &["--message", "--json", "skip"],
        &["--id", "x", "skip"],
        &["--id=x", "skip"],
        &["--id", "--force", "skip"],
        &["relay", "--message", "skip", "--quiet", "ws-2"],
    ];
    for a in table {
        let words: Vec<String> = roles::bare_words(&args(a)).into_iter().map(str::to_string).collect();
        assert_eq!(ah_engine::meshw::args::parse(&args(a)).positionals, words, "{a:?}");
    }
    // a non-owner verb whose flag value is an owner word stays open wherever it was open
    for spelling in ["workspace", "mesh"] {
        assert!(roles::check("subagent", spelling, &args(&["relay", "--message", "skip"]), &e).is_ok(), "{spelling} relay");
    }
    // the pretooluse guard (the hook judge) picks the verb the same way
    let sub = json!({"agent_id": "a1", "agent_type": "general-purpose"});
    for c in [
        "ah-engine workspace --json help skip",
        "ah-engine workspace --message x skip",
        "ah-engine mesh --json help skip",
        "ah-engine mesh --id x skip",
        "ah-engine mesh skip",
        "ah-engine mesh --builder x dump",
    ] {
        assert_eq!(guard(c, sub.clone(), &[]).0, 2, "{c}");
        assert_eq!(guard(c, json!({}), &[]).0, 0, "main: {c}");
    }
    assert_eq!(guard("ah-engine mesh relay --message skip", sub.clone(), &[]).0, 0);

    // review round 2: every verb the mesh front runs that `ah-engine devswarm` keeps for the main session (`devswarm_wire.role_matrix`
    // gives it only `main`) is owner-level under `mesh` too. The set is read from the shipped config, so a verb added there is covered.
    // a word the mesh front does not know is its `unknown verb` answer (simple::Simple::Unknown), not a verb it runs
    let runs = |v: &str| {
        use ah_engine::meshw::{Verb, simple::Simple};
        !matches!(ah_engine::meshw::verb_of(&ah_engine::meshw::args::parse(&args(&[v]))), None | Some(Verb::Simple(Simple::Unknown)))
    };
    let matrix = ah_engine::defaults::raw("devswarm_wire.role_matrix");
    let main_only: Vec<&str> = matrix.as_table().unwrap().iter().filter(|(v, r)| r.strings() == ["main"] && runs(v)).map(|(v, _)| *v).collect();
    for v in ["archive", "unarchive", "merge", "spawn", "create", "respawn", "reap-orphans", "reap-stale", "reconcile-active", "correct"] {
        assert!(main_only.contains(&v), "{v} is a main-only devswarm verb: {main_only:?}");
    }
    let mesh = roles::row("mesh").unwrap();
    let child = env(&[("HOME", "/nonexistent"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    for v in &main_only {
        assert!(mesh.owner_args.contains(v), "mesh must list {v} as owner-level like devswarm does");
        for a in [vec![*v, "ws-2"], vec!["--json", v, "ws-2"], vec!["--id", "x", v, "ws-2"]] {
            let a = args(&a);
            assert!(roles::check("subagent", "mesh", &a, &e).is_err(), "mesh {a:?}: a subagent is refused");
            assert!(roles::check("workspace", "mesh", &a, &child).is_err(), "mesh {a:?}: a workspace child is refused");
            assert!(roles::check("main", "mesh", &a, &e).is_ok(), "mesh {a:?}: main runs it");
        }
    }
    // the one child workflow among them: an archive request asks the child to archive ITSELF (`devswarm_cli.archive_tail`), so a
    // workspace child may still run `mesh archive <its own id>`; a sibling's id and a subagent stay refused
    assert!(ah_engine::defaults::text("devswarm_cli.archive_tail").contains("mesh archive <id>"));
    assert!(roles::check("workspace", "mesh", &args(&["archive", "ws-1"]), &child).is_ok(), "a child archives itself");
    assert!(roles::check("workspace", "mesh", &args(&["--json", "archive", "ws-1"]), &child).is_ok(), "a child archives itself (json)");
    assert!(roles::check("workspace", "mesh", &args(&["archive", "ws-2"]), &child).is_err(), "never a sibling");
    assert!(roles::check("workspace", "mesh", &args(&["archive", "ws-1", "--id", "ws-2"]), &child).is_err(), "never a sibling by flag");
    assert!(roles::check("subagent", "mesh", &args(&["archive", "ws-1"]), &child).is_err(), "a subagent never archives");
    assert!(roles::check("workspace", "mesh", &args(&["unarchive", "ws-1"]), &child).is_err(), "only archive is a self form");
    // the hook judge agrees
    for c in ["ah-engine mesh spawn feat/y", "ah-engine mesh --id x respawn ws-2", "ah-engine mesh --json reap-stale --yes", "ah-engine mesh archive ws-1"] {
        assert_eq!(guard(c, sub.clone(), &[]).0, 2, "subagent: {c}");
        assert_eq!(guard(c, json!({}), &[]).0, 0, "main: {c}");
    }
    let ws = [("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")];
    assert_eq!(guard("ah-engine mesh merge ws-1", json!({}), &ws).0, 2, "workspace child: merge");
    assert_eq!(guard("ah-engine mesh archive ws-2", json!({}), &ws).0, 2, "workspace child: a sibling's archive");
    assert_eq!(guard("ah-engine mesh archive ws-1", json!({}), &ws).0, 0, "workspace child: its own archive");
    assert_eq!(guard("ah-engine mesh done ws-1", json!({}), &ws).0, 0, "workspace child: marks itself done");
}

/// The three spellings of the workspace verbs.
const SPELLINGS: [&str; 3] = ["mesh", "devswarm", "workspace"];

/// Owner-level words of a spelling that `devswarm_wire.role_matrix` does not carry, each with its reason. Keep it short: a verb of the
/// matrix never belongs here.
const NOT_IN_THE_MATRIX: [(&str, &str); 1] = [
    // the store reader's own word (`mesh.store_reader_verbs`): it prints every workspace's rows and has no `devswarm` spelling
    ("mesh", "dump"),
];

/// The verbs `spelling` runs, read from the lists its executor reads.
fn reaches(spelling: &str, verb: &str) -> bool {
    use ah_engine::defaults;
    match spelling {
        "devswarm" => ["devswarm_wire.owner_verbs", "devswarm_wire.compat_verbs"].iter().any(|k| defaults::list(k).contains(&verb)),
        "workspace" => defaults::list("workspace.forward_verbs").contains(&verb) || defaults::raw("workspace.verbs").get(verb).is_some(),
        // the mesh front: a word it does not know is its `unknown verb` answer, not a verb it runs
        _ => {
            use ah_engine::meshw::{Verb, args::parse, simple::Simple, verb_of};
            !matches!(verb_of(&parse(&[verb.to_string()])), None | Some(Verb::Simple(Simple::Unknown)))
        }
    }
}

/// The verbs `devswarm_wire.role_matrix` gives to the main session alone and `spelling` runs.
fn main_only(spelling: &str) -> std::collections::BTreeSet<String> {
    let matrix = ah_engine::defaults::raw("devswarm_wire.role_matrix");
    let rows = matrix.as_table().unwrap();
    rows.iter().filter(|(v, r)| r.strings() == ["main"] && reaches(spelling, v)).map(|(v, _)| v.to_string()).collect()
}

/// T-1141 phase 1, review round 3: one owner-verb truth. Each spelling's `roles.matrix` row gates exactly the main-only verbs of
/// `devswarm_wire.role_matrix` that the spelling runs (plus [`NOT_IN_THE_MATRIX`]), so a verb added to the matrix and not to a row, or
/// to a row and not to the matrix, fails here.
#[test]
fn every_spelling_gates_exactly_the_main_only_verbs_it_reaches() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    for spelling in SPELLINGS {
        let mut want = main_only(spelling);
        assert!(want.len() > 10, "{spelling}: the derived set is not empty: {want:?}");
        want.extend(NOT_IN_THE_MATRIX.iter().filter(|(s, _)| *s == spelling).map(|(_, v)| v.to_string()));
        let row = roles::row(spelling).unwrap();
        let have: std::collections::BTreeSet<String> = row.owner_args.iter().map(|v| v.to_string()).collect();
        let missing: Vec<_> = want.difference(&have).collect();
        let extra: Vec<_> = have.difference(&want).collect();
        assert!(missing.is_empty() && extra.is_empty(), "roles.matrix {spelling}: missing {missing:?}, not main-only in the matrix {extra:?}");
        assert!(row.owner_first_word, "{spelling}: every owner argument is a verb, so the row matches the verb only");
    }
    let matrix = ah_engine::defaults::raw("devswarm_wire.role_matrix");
    for (spelling, verb) in NOT_IN_THE_MATRIX {
        assert!(matrix.get(verb).is_none(), "{spelling} {verb} is in the matrix now: drop the exception");
    }
}

/// Every gated verb under every spelling, in every argument shape an executor reads as that verb: refused to a subagent and a
/// workspace child, run by main; the PreToolUse guard agrees.
#[test]
fn every_gated_verb_is_refused_in_every_argument_shape_under_every_spelling() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let child = env(&[("HOME", "/nonexistent"), ("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")]);
    let none = ah_engine::harness::detect::RequestHarness::default();
    // the PreToolUse guard for a subagent, in process (a spawned binary per verb would take minutes)
    let home = crate::common::testtmp::path(format!("roles-gated-shapes-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let hook_env = env(&[("HOME", home.to_str().unwrap())]);
    let opts = json!({"plugin_root": plugin()});
    let guard_refuses = |cmd: &str| {
        let p = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}, "session_id": "s", "cwd": home,
                       "agent_id": "a1", "agent_type": "general-purpose"});
        let out = ah_engine::script::run_forced("engine-role-guard", &p, &opts, "PreToolUse", &hook_env).unwrap().unwrap();
        matches!(out, ah_engine::checks::Verdict::Exact(e) if e.code == 2)
    };
    for spelling in SPELLINGS {
        let row = roles::row(spelling).unwrap();
        for v in row.owner_args.iter().copied() {
            let shapes: [&[&str]; 9] = [
                &[v],
                &[v, "ws-2"],
                &["--json", v, "ws-2"],
                &["--json", "help", v],
                &["--message", "x", v, "ws-2"],
                &["--id", "x", v, "ws-2"],
                &["--", v, "ws-2"],
                &["--builder", "x", v, "ws-2"],
                &["--message-file", "--json", v, "ws-2"],
            ];
            for a in shapes.map(args) {
                assert!(roles::check_for("subagent", spelling, &a, &child, &none).is_err(), "{spelling} {a:?}: a subagent");
                assert!(roles::check_for("main", spelling, &a, &child, &none).is_ok(), "{spelling} {a:?}: main");
                // a verb with a self form is held to the child's own id instead (the self-archive tests)
                if !row.self_owner_args.contains(&v) {
                    assert!(roles::check_for("workspace", spelling, &a, &child, &none).is_err(), "{spelling} {a:?}: a workspace child");
                }
            }
            for shape in [format!("{v} ws-2"), format!("--id x {v} ws-2"), format!("--json {v}")] {
                assert!(guard_refuses(&format!("ah-engine {spelling} {shape}")), "the guard: {spelling} {shape}");
            }
        }
        assert!(!guard_refuses(&format!("ah-engine {spelling} logs --message skip")), "the guard: {spelling}, a flag value");
        // an owner word that is not the verb leaves the call open
        assert!(roles::check_for("subagent", spelling, &args(&["logs", "--message", "skip"]), &child, &none).is_ok(), "{spelling}: a flag value");
        assert!(roles::check_for("subagent", spelling, &args(&["logs", "archive"]), &child, &none).is_ok(), "{spelling}: a later word");
    }
}

/// `mesh migrate` runs the pass top-level `migrate` runs, and `mesh reconcile` writes for every worktree of the project: both are the
/// main session's. A proven Orca Primary gets `mesh migrate` exactly as it gets `migrate` (the lock holds), and may reconcile.
#[test]
fn mesh_migrate_and_mesh_reconcile_belong_to_the_main_session() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/nonexistent")]);
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    for v in ["migrate", "reconcile"] {
        for role in ["subagent", "workspace"] {
            assert!(roles::check_for(role, "mesh", &args(&[v]), &e, &h).is_err(), "mesh {v}: {role}");
        }
        for role in ["main", "codex"] {
            assert!(roles::check_for(role, "mesh", &args(&[v]), &e, &h).is_ok(), "mesh {v}: {role}");
        }
    }
    h.name = Some("orca".to_string());
    (h.owner_agent_lock, h.require_resolved_lookup, h.proof_active) = (true, true, true);
    h.proven_primary_verbs = shipped_orca_role().proven_primary_verbs;
    let run = |verb: &str, a: &[&str], proven: bool| roles::gate_for_proven(verb, &args(a), &e, &h, true, &|| proven).is_ok();
    for proven in [true, false] {
        assert_eq!(run("mesh", &["migrate"], proven), run("migrate", &[], proven), "proven {proven}: the same answer under both names");
    }
    assert!(run("mesh", &["reconcile"], true) && !run("mesh", &["reconcile"], false), "only a proven Primary reconciles");
}

fn sorted(forms: &[String]) -> Vec<String> {
    let mut v = forms.to_vec();
    v.sort();
    v
}

/// The owner forms a proven Orca Primary runs without the owner: archiving, and the workspace work it does for its children under each
/// spelling that runs the verb.
fn proven_primary_forms() -> Vec<String> {
    let both = [
        "archive",
        "unarchive",
        "spawn",
        "create",
        "respawn",
        "reap-orphans",
        "reap-stale",
        "reconcile-active",
        "correct",
        "nudge",
        "archive-request",
        "primary",
        "register-primary",
        "sync-ui",
        "app-sync",
        "retention",
        "migrate-owner-keys",
    ];
    let workspace = ["archive", "primary", "archive-request", "retention", "migrate-owner-keys", "correct", "register-primary"];
    let mut out: Vec<String> = ["mesh", "devswarm"].iter().flat_map(|s| both.iter().map(move |v| format!("{s} {v}"))).collect();
    out.extend(workspace.iter().map(|v| format!("workspace {v}")));
    out.push("mesh reconcile".to_string());
    out
}

/// Every form of `[role] proven_primary_verbs` is an owner-level call its spelling runs, runs for a PROVEN Orca Primary, and stays
/// refused to an unproven one, to an unresolved caller, to a child (proven or not) and to a subagent.
#[test]
fn only_a_proven_orca_primary_runs_the_listed_workspace_verbs() {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/nonexistent")]);
    let role = shipped_orca_role();
    assert_eq!(sorted(&role.proven_primary_verbs), sorted(&proven_primary_forms()));
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = Some("orca".to_string());
    h.identity.insert("workspace_id".to_string(), Some("ws-1".to_string()));
    (h.owner_agent_lock, h.require_resolved_lookup, h.proof_active) = (true, true, true);
    h.proven_primary_verbs = role.proven_primary_verbs.clone();
    h.agent_owner_allow = role.agent_owner_allow;
    let (mut child, mut unresolved) = (h.clone(), h.clone());
    child.is_child = true;
    unresolved.role_unresolved = true;
    for form in &role.proven_primary_verbs {
        let (spelling, verb) = form.split_once(' ').unwrap();
        assert!(main_only(spelling).contains(verb), "{form}: an owner-level verb this spelling runs");
        let a = args(&[verb, "ws-2"]);
        let gate = |h: &ah_engine::harness::detect::RequestHarness, proven: bool| roles::gate_for_proven(spelling, &a, &e, h, true, &|| proven).is_ok();
        assert!(gate(&h, true), "{form}: a proven Primary");
        assert!(!gate(&h, false), "{form}: an unproven agent");
        for proven in [true, false] {
            assert!(!gate(&child, proven), "{form}: a child, proven {proven}");
            assert!(!gate(&unresolved, proven), "{form}: an unresolved caller, proven {proven}");
        }
        assert!(roles::check_for("subagent", spelling, &a, &e, &h).is_err(), "{form}: a subagent");
    }
}

/// An archive request asks an Orca child to archive itself. Its own id comes from a lookup that answers for the caller's directory, so
/// the owner lock steps aside only for the one form `mesh archive <own id>` AND the daemon's process proof that the calling session is
/// the live agent of that workspace. Every other form, and every caller the proof does not name, stays refused.
#[test]
fn an_orca_child_archives_itself_only_when_its_session_is_proven_to_be_that_workspace() {
    use roles::Proofs;
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let e = env(&[("HOME", "/nonexistent")]);
    let mut h = ah_engine::harness::detect::RequestHarness::default();
    h.name = Some("orca".to_string());
    h.is_child = true;
    h.child_identity_field = Some("mesh_workspace_id".to_string());
    h.workspace_address_field = Some("worktree_id".to_string());
    h.identity.insert("mesh_workspace_id".to_string(), Some("own-id".to_string()));
    h.identity.insert("worktree_id".to_string(), Some("repo::/child".to_string()));
    (h.owner_agent_lock, h.require_resolved_lookup, h.proof_active) = (true, true, true);
    h.proven_primary_verbs = shipped_orca_role().proven_primary_verbs;
    assert_eq!(h.workspace_address(), Some("repo::/child"));
    // the Primary proof never stands in for the workspace proof: it is a refusal here if it is ever asked
    let gate = |a: &[&str], e: &RequestEnv, h: &ah_engine::harness::detect::RequestHarness, own: bool| {
        let proofs = Proofs { primary: &|| panic!("a child is never asked for the Primary proof"), own_workspace: &|| own };
        roles::gate_for_proofs("mesh", &args(a), e, h, true, &proofs).is_ok()
    };
    for a in [&["archive", "own-id"][..], &["--json", "archive", "own-id"], &["archive", "own-id", "--json"]] {
        assert!(gate(a, &e, &h, true), "{a:?}: proven, its own id");
        assert!(!gate(a, &e, &h, false), "{a:?}: the session is not proven to be this workspace's (a directory names nobody)");
    }
    for a in [
        &["archive", "sibling"][..],
        &["archive", "A title"],
        &["archive", "/w/child"],
        &["archive", "repo::/child"],
        &["archive", "--id", "own-id"],
        &["archive", "--id=own-id"],
        &["archive", "own-id", "--id", "sibling"],
        &["archive", "--message", "own-id", "sibling"],
        &["archive", "--note", "own-id"],
        &["--note", "own-id", "archive", "sibling"],
        &["archive", "own-id", "sibling"],
        &["archive", "own-id", "--force"],
        &["archive"],
        &["archive", ""],
        &["unarchive", "own-id"],
        &["--", "archive", "own-id"],
    ] {
        assert!(!gate(a, &e, &h, true), "{a:?}: only `archive <own id>`");
    }
    // a subagent of the child, and a caller whose own id or address the lookup could not give
    let sub = env(&[("HOME", "/nonexistent"), ("ANTIHALL_ROLE", "subagent")]);
    assert!(!gate(&["archive", "own-id"], &sub, &h, true), "a subagent of the child");
    for field in ["mesh_workspace_id", "worktree_id"] {
        let mut unknown = h.clone();
        unknown.identity.insert(field.to_string(), None);
        assert!(!gate(&["archive", "own-id"], &e, &unknown, true) && !gate(&["archive", ""], &e, &unknown, true), "no {field}");
    }
    // no proof on this system (or a gate that failed closed): nothing lifts it, and the role-guard switch does not either
    let mut inactive = h.clone();
    inactive.proof_active = false;
    assert!(!gate(&["archive", "own-id"], &e, &inactive, true), "no active proof");
    assert!(!gate(&["archive", "own-id"], &e, &roles::fail_closed(h.clone()), true), "a gate that failed closed");
    let off = env(&[("HOME", "/nonexistent"), ("ANTIHALL_ROLE_GUARD", "0")]);
    assert!(!gate(&["archive", "sibling"], &off, &h, true) && !gate(&["archive", "own-id"], &off, &h, false), "the switch opens nothing");
    // the other spellings have no self form
    for spelling in ["devswarm", "workspace"] {
        let proofs = Proofs { primary: &|| true, own_workspace: &|| true };
        assert!(roles::gate_for_proofs(spelling, &args(&["archive", "own-id"]), &e, &h, true, &proofs).is_err(), "{spelling}");
    }
    // the request names the way out for a child the proof cannot name
    let tail = ah_engine::defaults::text("devswarm_cli.archive_tail");
    assert!(tail.contains("mesh archive <id>") && tail.contains("mesh done"), "{tail}");
}

/// The `[role]` table of the shipped Orca file.
fn shipped_orca_role() -> ah_engine::harness::schema::Role {
    let text = std::fs::read_to_string(plugin().join("engine/defaults/harness/orca.toml")).unwrap();
    toml::from_str::<ah_engine::harness::schema::File>(&text).unwrap().role
}
