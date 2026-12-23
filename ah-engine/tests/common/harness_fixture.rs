//! Test fixture: activate Orca through the owner's trusted override, the owner-edit path a user takes (the shipped `orca.toml` is active; the edited copy needs the owner record).
//!
//! The defaults are process-wide, so an Orca test cannot switch them for itself without changing every other test running beside it.
//! [`activate_orca`] therefore re-runs the calling test alone in a child process whose plugin root is a scratch copy of the shipped one
//! in which only the EDITED `harness/orca.toml` differs (`active = true`; its pristine twin stays as shipped), and where it records the
//! owner's trust in that file the way `harness trust` does. The state directory is the scratch copy's, never the real home.

use std::sync::OnceLock;

use crate::defaults;

#[allow(dead_code)] // one file shared by crates that each use part of it
const CHILD: &str = "AH_TEST_ORCA_CHILD";

/// A scratch copy of the shipped plugin whose EDITED `harness/orca.toml` is the owner's active file (its pristine twin is untouched).
fn scratch_root(workspace_lookup: bool) -> &'static std::path::PathBuf {
    static ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();
    static LOOKUP_ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();
    let root = if workspace_lookup { &LOOKUP_ROOT } else { &ROOT };
    root.get_or_init(|| {
        defaults::init().unwrap();
        let shipped = crate::repo::root().join("../plugins/anti-hall");
        let scratch = crate::testtmp::path(format!("orca-owner-root-{workspace_lookup}-{}", std::process::id()));
        std::fs::remove_dir_all(&scratch).ok();
        std::fs::create_dir_all(&scratch).unwrap();
        let copied = std::process::Command::new("cp").arg("-R").arg(format!("{}/.", shipped.display())).arg(&scratch).status().unwrap();
        assert!(copied.success(), "copy the plugin root");
        let (edited, _) = crate::harness::load::dirs(&scratch);
        let file = edited.join(format!("orca{}", defaults::text("harness.file_ext")));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\nactive = true\n"), "the shipped orca.toml is active");
        let mut text = format!("{text}\n# owner copy\n"); // an edited (owner) layer, so the trust record below is what authorises it
        if workspace_lookup {
            use std::os::unix::fs::PermissionsExt;
            let bin = scratch.join("orca");
            std::fs::write(
                &bin,
                r#"#!/bin/sh
if [ "$*" = "terminal list --json" ]; then
  printf '{"ok":true,"result":{"terminals":[{"handle":"term_live"}],"truncated":false}}\n'
  exit 0
fi
[ "$*" = "worktree current --json" ] && [ -z "${ORCA_WORKTREE_ID+x}" ] || exit 1
printf '{"ok":true,"result":{"worktree":{"id":"repo::%s","isMainWorktree":false,"parentWorktreeId":"parent"}}}\n' "$(pwd -P)"
"#,
            )
            .unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            let known = "/Applications/Orca.app/Contents/Resources/bin/orca";
            assert!(text.contains(known));
            text = text.replace(known, bin.to_str().unwrap());
        }
        std::fs::write(&file, text).unwrap();
        scratch
    })
}

/// For a test that loads its own registry: the scratch plugin root with Orca activated by the owner's file and trusted by the owner's
/// record (written to this process's isolated state directory, as `harness trust` does).
#[allow(dead_code)] // one file shared by crates that each use part of it
pub(crate) fn owner_activated_root() -> std::path::PathBuf {
    let root = scratch_root(false);
    let registry = crate::harness::load::load_from(root, None);
    let orca = registry.get("orca").expect("orca loads from the owner's file");
    assert!(orca.file.harness.active && orca.rejected.is_none(), "{:?}", orca.rejected);
    crate::harness::safety::trust(orca).unwrap();
    root.clone()
}

/// Call first in a test that needs Orca active. In the test process it runs the same test in a child with Orca active and trusted,
/// asserts the child passed and returns `false` (the caller returns); in the child it trusts the owner's file and returns `true`.
#[allow(dead_code)] // one file shared by crates that each use part of it
pub(crate) fn activate_orca() -> bool {
    activate(false)
}

/// Activate Orca with a pinned fixture CLI that answers for its actual working directory.
#[allow(dead_code)]
pub(crate) fn activate_orca_with_workspace_lookup() -> bool {
    activate(true)
}

fn activate(workspace_lookup: bool) -> bool {
    if std::env::var_os(CHILD).is_some() {
        defaults::init().unwrap();
        let registry = crate::harness::load::current();
        let orca = registry.get("orca").expect("orca loads from the owner's file");
        assert!(orca.file.harness.active && orca.layer == crate::harness::load::Layer::Edited, "the owner's file is the active layer");
        crate::harness::safety::trust(orca).unwrap();
        assert!(crate::harness::safety::trusted(crate::harness::load::current().get("orca").unwrap()), "the owner's record trusts it");
        return true;
    }
    let scratch = scratch_root(workspace_lookup);
    let name = std::thread::current().name().expect("a named test thread").to_string();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .env("AH_ENGINE_PLUGIN_ROOT", scratch)
        .env("AH_ENGINE_DIR", scratch.join("state"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{name} with orca active:\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    false
}

#[cfg(test)]
mod tests {
    /// The shipped files, read on their own (no process-wide state), resolve an Orca environment to Orca: it ships active.
    #[test]
    fn the_shipped_default_resolves_orca_as_active() {
        crate::defaults::init().unwrap();
        let shipped = crate::repo::root().join("../plugins/anti-hall");
        let registry = crate::harness::load::load_from(&shipped, None);
        let orca = registry.get("orca").expect("orca ships");
        assert!(orca.file.harness.active, "orca.toml ships active");
        let env: crate::harness::detect::EnvMap =
            [("ORCA_AGENT_SESSION_ID".to_string(), "s".to_string()), ("ORCA_TERMINAL_HANDLE".to_string(), "t".to_string())].into();
        assert!(matches!(crate::harness::detect::resolve(&registry, &env), crate::harness::detect::Resolution::Use(n) if n == "orca"));
    }
}
