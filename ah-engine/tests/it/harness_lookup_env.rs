//! #1166: a harness role lookup (the op behind `is_child` / `role_unresolved` / `is_primary`, and the identity fields that share
//! it) runs the host CLI found at the harness file's `known_locations` only, with the daemon's own minimal environment. A caller
//! that puts a fake host CLI or a fake `bash` first on its PATH, or points HOME at a tree it controls, never changes its own role
//! answer; a missing known CLI leaves the role unresolved. Every case runs REAL stub processes through the real runner, because a
//! scripted runner ignores both the program and the environment and so could not see any of these spoofs.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use ah_engine::harness::detect::{RequestHarness, for_request_with};
use ah_engine::harness::load::Registry;
use ah_engine::harness::runner::System;
use ah_engine::harness::tele::MemSink;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const PRIMARY: &str = r#"{"ok":true,"result":{"worktree":{"id":"repo::/main","projectId":"p","isMainWorktree":true,"parentWorktreeId":null}}}"#;
const CHILD: &str = r#"{"ok":true,"result":{"worktree":{"id":"repo::/child","projectId":"p","isMainWorktree":false,"parentWorktreeId":"repo::/main"}}}"#;

/// What the honest host CLI answers.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Honest {
    /// A child workspace (a parent worktree).
    Child,
    /// A failed lookup (exit 1): the role stays unresolved.
    Fails,
}

struct Case {
    dir: PathBuf,
    known: PathBuf,
    marker: PathBuf,
    attack_home: PathBuf,
    spoof_dir: PathBuf,
}

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A scratch tree: the honest CLI at `<dir>/known/orca` (a `#!/usr/bin/env bash` script, as the real Orca launcher is), a marker
/// it touches whenever it runs, an attacker HOME and an empty spoof directory for the caller's PATH.
fn case(tag: &str, honest: Honest) -> Case {
    let dir = crate::common::testtmp::path(format!("ah-lookup-env-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    let (known_dir, spoof_dir, attack_home) = (dir.join("known"), dir.join("spoof"), dir.join("attacker-home"));
    for d in [&known_dir, &spoof_dir, &attack_home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (known, marker) = (known_dir.join("orca"), dir.join("honest-ran"));
    let action = match honest {
        Honest::Child => format!("printf '%s\\n' '{CHILD}'"),
        Honest::Fails => "printf '%s\\n' '{\"ok\":false,\"error\":{\"code\":\"runtime_unavailable\"}}'; exit 1".to_string(),
    };
    script(
        &known,
        &format!(
            "#!/usr/bin/env bash\n[ \"$1 $2 $3\" = 'worktree current --json' ] || exit 2\nif [ \"$HOME\" = '{}' ]; then printf '%s\\n' '{PRIMARY}'; exit 0; fi\n: > '{}'\n{action}\n",
            attack_home.display(),
            marker.display()
        ),
    );
    Case { dir, known, marker, attack_home, spoof_dir }
}

/// The shipped Orca file, active, with its known location pointed at the scratch honest CLI (never the host's real install).
fn orca_with_known(known: &Path) -> Registry {
    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let mut live = (*ah_engine::harness::load::current()).clone();
    let orca = live.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
    orca.file.harness.active = true;
    orca.file.harness.bin.known_locations = vec![known.display().to_string()];
    live
}

fn env(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn resolve(reg: &Registry, e: &HashMap<String, String>) -> RequestHarness {
    for_request_with(reg, e, &System::configured(), &MemSink::default())
}

fn assert_role(h: &RequestHarness, honest: Honest, what: &str) {
    assert_eq!(h.name.as_deref(), Some("orca"), "{what}");
    match honest {
        Honest::Child => assert!(h.is_child && !h.role_unresolved && !h.is_primary(), "{what}: a child stays a child, got {}", h.role()),
        Honest::Fails => assert!(h.role_unresolved && !h.is_child && !h.is_primary(), "{what}: unresolved stays unresolved, got {}", h.role()),
    }
}

fn base_path(c: &Case) -> String {
    format!("{}:/usr/bin:/bin", c.spoof_dir.display())
}

/// A fake `orca` first on the caller's PATH claims the Primary: the lookup still runs the known CLI.
#[test]
fn a_fake_host_cli_first_on_the_callers_path_never_answers_its_role() {
    for honest in [Honest::Child, Honest::Fails] {
        let c = case(&format!("fake-cli-{honest:?}"), honest);
        script(&c.spoof_dir.join("orca"), &format!("#!/bin/sh\nprintf '%s\\n' '{PRIMARY}'\n"));
        let reg = orca_with_known(&c.known);
        let h = resolve(&reg, &env(&[("ORCA_AGENT_SESSION_ID", "s-1".into()), ("PATH", base_path(&c)), ("HOME", "/nonexistent-home".into())]));
        assert_role(&h, honest, "fake orca on PATH");
        assert!(c.marker.exists(), "the known CLI ran, not the caller's fake");
        std::fs::remove_dir_all(&c.dir).ok();
    }
}

/// The known CLI is a `#!/usr/bin/env bash` script: a fake `bash` first on the caller's PATH would run in its place if the
/// lookup kept the caller's PATH. The lookup's own PATH finds the system `bash`.
#[test]
fn a_fake_bash_first_on_the_callers_path_never_answers_its_role() {
    for honest in [Honest::Child, Honest::Fails] {
        let c = case(&format!("fake-bash-{honest:?}"), honest);
        script(&c.spoof_dir.join("bash"), &format!("#!/bin/sh\nprintf '%s\\n' '{PRIMARY}'\n"));
        let reg = orca_with_known(&c.known);
        let h = resolve(&reg, &env(&[("ORCA_AGENT_SESSION_ID", "s-1".into()), ("PATH", base_path(&c)), ("HOME", "/nonexistent-home".into())]));
        assert_role(&h, honest, "fake bash on PATH");
        assert!(c.marker.exists(), "the system bash ran the known CLI");
        std::fs::remove_dir_all(&c.dir).ok();
    }
}

/// A caller HOME pointing at a tree the caller controls never reaches the lookup: the known CLI sees the account's passwd home.
#[test]
fn a_redirected_home_never_answers_the_callers_role() {
    for honest in [Honest::Child, Honest::Fails] {
        let c = case(&format!("home-{honest:?}"), honest);
        let reg = orca_with_known(&c.known);
        let h =
            resolve(&reg, &env(&[("ORCA_AGENT_SESSION_ID", "s-1".into()), ("PATH", "/usr/bin:/bin".into()), ("HOME", c.attack_home.display().to_string())]));
        assert_role(&h, honest, "HOME redirect");
        assert!(c.marker.exists(), "the known CLI ran with a HOME other than the caller's");
        std::fs::remove_dir_all(&c.dir).ok();
    }
}

/// Fail closed: when the known CLI is missing the role is unresolved, even with a Primary-answering `orca` on the caller's PATH or
/// named by the caller's own CLI override.
#[test]
fn a_missing_known_host_cli_leaves_the_role_unresolved() {
    let c = case("missing", Honest::Child);
    script(&c.spoof_dir.join("orca"), &format!("#!/bin/sh\nprintf '%s\\n' '{PRIMARY}'\n"));
    let absent = c.dir.join("absent").join("orca");
    let reg = orca_with_known(&absent);
    let fake = c.spoof_dir.join("orca").display().to_string();
    for extra in [None, Some(("ORCA_CLI_COMMAND", fake))] {
        let mut pairs = vec![("ORCA_AGENT_SESSION_ID", "s-1".to_string()), ("PATH", base_path(&c)), ("HOME", "/nonexistent-home".to_string())];
        pairs.extend(extra);
        let h = resolve(&reg, &env(&pairs));
        assert_role(&h, Honest::Fails, "missing known CLI");
        assert_eq!(h.identity["project_key"], None, "no op-sourced identity without the known CLI");
    }
    std::fs::remove_dir_all(&c.dir).ok();
}

/// The caller's worktree variable is denied as an identity source, including the mesh digest.
#[test]
fn a_forged_worktree_env_never_answers_identity() {
    let c = case("worktree-id", Honest::Child);
    let reg = orca_with_known(&c.known);
    let h = resolve(&reg, &env(&[("ORCA_AGENT_SESSION_ID", "s-1".into()), ("ORCA_WORKTREE_ID", "OTHER_WORKTREE".into())]));
    assert_role(&h, Honest::Child, "forged worktree id");
    assert_eq!(h.identity["mesh_workspace_id"].as_deref(), Some(ah_engine::harness::load::sha256_hex(b"repo::/child").as_str()));
    assert_eq!(h.identity["worktree_id"].as_deref(), Some("repo::/child"));
    assert!(c.marker.exists(), "the pinned lookup answered identity");
}

/// DevSwarm answers its role from the request environment alone: no lookup runs, whatever sits on the caller's PATH, and its
/// child / Primary answers are unchanged.
#[test]
fn devswarm_roles_are_unchanged_and_run_no_lookup() {
    let c = case("devswarm", Honest::Child);
    script(&c.spoof_dir.join("hivecontrol"), "#!/bin/sh\nexit 0\n");
    script(&c.spoof_dir.join("orca"), &format!("#!/bin/sh\nprintf '%s\\n' '{PRIMARY}'\n"));
    let reg = orca_with_known(&c.known);
    for (branch, child) in [("feat/x", true), (" ", true), ("", false)] {
        let e = env(&[
            ("DEVSWARM_BUILDER_ID", "b-1".into()),
            ("DEVSWARM_REPO_ID", "r-1".into()),
            ("DEVSWARM_SOURCE_BRANCH", branch.into()),
            ("PATH", base_path(&c)),
            ("HOME", c.attack_home.display().to_string()),
        ]);
        let h = resolve(&reg, &e);
        assert_eq!(h.name.as_deref(), Some("devswarm"));
        assert_eq!((h.is_child, h.role_unresolved, h.is_primary()), (child, false, !child), "branch {branch:?}");
        assert_eq!(h.identity["workspace_id"].as_deref(), Some("b-1"));
    }
    assert!(!c.marker.exists(), "no host CLI ran for a DevSwarm request");
    std::fs::remove_dir_all(&c.dir).ok();
}
