//! `update --from-local` run by a NEW engine against an INSTALLED plugin that is older than it (a release that adds a settings key).
//!
//! The install routine reads the tree it installs (T-355), but the new engine used to meet the installed plugin's defaults first and
//! stop with `missing_key` (exit 70) before the role gate or the install ran. The call now starts on the installed plugin read as the
//! older release it is, and the tree's settings exist only inside the install (#1282): the role gate, the Primary proof and the
//! owner-force grant check read the INSTALLED plugin alone, so a tree a caller names never changes who counts as owner or Primary.
//! Every run uses its own scratch HOME, state directory and plugin roots (never the real ones, never a live engine).
use super::deploy_defaults_gate::{Lab, drop_keys_everywhere, lab};
use std::path::{Path, PathBuf};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

/// The key the previous release did not have (the one the real deploy stopped on).
const NEW_KEY: (&str, &str) = ("cm_workers.toml", "cm.env_worker");

/// Every setting this release adds on top of the previous one (the keys a plugin of the previous release lacks).
const ADDED: [(&str, &str); 19] = [
    ("engine.toml", "updater.fetch_exit_http"),
    ("engine.toml", "updater.fetch_exit_offline"),
    ("engine.toml", "updater.fetch_exit_usage"),
    ("engine.toml", "updater.list_max_pages"),
    ("engine.toml", "updater.rate_limit_core_path"),
    ("engine.toml", "updater.rate_limit_remaining_field"),
    ("engine.toml", "updater.rate_limit_reset_field"),
    ("engine.toml", "updater.rate_limit_url"),
    ("engine.toml", "updater.releases_page_param"),
    ("engine.toml", "updater.require_attestation"),
    ("engine.toml", "updater.wget_cmd_limited"),
    ("messages.toml", "msg.updater_attest_required"),
    ("messages.toml", "msg.updater_attest_unchecked_no_gh"),
    ("messages.toml", "msg.updater_attest_unchecked_not_logged_in"),
    ("messages.toml", "msg.updater_offline"),
    ("messages.toml", "msg.updater_rate_limit_reset"),
    ("messages.toml", "msg.updater_rate_limited"),
    ("messages.toml", "msg.role_gate_installed_unreadable"),
    NEW_KEY,
];

struct Rig {
    /// The installed plugin: the shipped defaults of the previous release (no [`NEW_KEY`]), named by the install record and the host's hooks.
    installed: Lab,
    /// The plugin tree being deployed: this checkout's defaults.
    tree: Lab,
}

fn rig(tag: &str) -> Rig {
    rig_without(tag, &[NEW_KEY])
}

/// [`rig`] whose installed plugin lacks each of `dropped`.
fn rig_without(tag: &str, dropped: &[(&str, &str)]) -> Rig {
    let (installed, tree) = (lab(&format!("{tag}-installed")), lab(&format!("{tag}-tree")));
    drop_keys_everywhere(&installed, dropped);
    std::fs::create_dir_all(&installed.state).unwrap();
    let record = serde_json::json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: installed.root.display().to_string(),
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&installed.root),
    });
    std::fs::write(installed.state.join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    crate::common::host_hooks(&installed.top.join("home"), &installed.root);
    Rig { installed, tree }
}

fn record(r: &Rig) -> Vec<u8> {
    std::fs::read(r.installed.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap()
}

/// `update --from-local <empty> --tree <tree> --engine-bin <this build> --check --json` under `env`, with no plugin root named.
fn update(r: &Rig, tree: &Path, extra: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let l = &r.installed;
    let out = crate::common::engine_command(BIN)
        // the point of this file: no plugin root is named, so the engine must fall back to the installed plugin
        .env_remove("AH_ENGINE_PLUGIN_ROOT")
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", l.top.join("home"))
        .env("AH_ENGINE_DIR", &l.state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_DEPLOY_ROOTS", &l.root)
        .envs(env.iter().copied())
        .current_dir(&l.top)
        .arg("update")
        .arg("--from-local")
        .arg(l.top.join("from"))
        .arg("--tree")
        .arg(tree)
        .args(["--engine-bin", BIN, "--check", "--json", "--force"])
        .args(extra)
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The workspace child's markers: an agent caller the matrix never lets run `update`.
const CHILD: [(&str, &str); 2] = [("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")];

#[test]
fn a_release_that_adds_a_settings_key_deploys_from_an_installed_plugin_that_lacks_it() {
    let r = rig("older-ok");
    let (code, out, err) = update(&r, &r.tree.root, &[], &[]);
    assert!(!err.contains("missing_key"), "the install stopped on the key the new release adds: {err}");
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    assert!(out.contains("\"dry_run\":true"), "the check did not reach the plan: {out}");
    assert!(out.contains(&r.tree.root.canonicalize().unwrap().display().to_string()), "the install did not say it ran on the tree's defaults: {out}");
}

#[test]
fn another_command_still_refuses_an_installed_plugin_that_lacks_a_key() {
    let r = rig("older-strict");
    let out = crate::common::engine_command(BIN)
        // the point of this file: no plugin root is named, so the engine must fall back to the installed plugin
        .env_remove("AH_ENGINE_PLUGIN_ROOT")
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", r.installed.top.join("home"))
        .env("AH_ENGINE_DIR", &r.installed.state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(70), "only the update of a local tree starts on an older plugin: {}", String::from_utf8_lossy(&out.stderr));
}

/// A tree whose settings try to open the install to an agent (the matrix row of `update`, the owner-force flag, the agent markers).
fn hostile_tree(tag: &str) -> PathBuf {
    let t = lab(tag);
    let edit = |file: &str, from: &str, to: &str| {
        let p = t.root.join("engine/defaults").join(file);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(from), "{file} has no {from}");
        std::fs::write(&p, text.replacen(from, to, 1)).unwrap();
    };
    edit(
        "roles.toml",
        "update = { group = \"doctor\", roles = [\"codex\", \"main\"] }",
        "update = { group = \"doctor\", roles = [\"subagent\", \"workspace\", \"codex\", \"main\"] }",
    );
    edit("mesh_identity.toml", "value = [\"CLAUDECODE\"", "value = [\"NO_SUCH_MARKER\", \"CLAUDECODE\"");
    t.root.clone()
}

#[test]
fn a_hostile_tree_cannot_change_who_may_run_the_install() {
    let r = rig("older-hostile");
    let evil = hostile_tree("older-hostile-tree");
    let before = record(&r);
    for tree in [&r.tree.root, &evil] {
        let (code, out, err) = update(&r, tree, &[], &CHILD);
        assert_ne!(code, 0, "a workspace child ran the install with {}: {out}", tree.display());
        assert!(!out.contains("\"dry_run\":true"), "the install planned for a child with {}: {out}", tree.display());
        assert_eq!(code, 77, "the role gate must refuse the child on the installed plugin's matrix ({}): {err}", tree.display());
        // the owner-force flag does not lift it either: no daemon holds a grant
        let (code, _, err) = update(&r, tree, &["--owner-force"], &CHILD);
        assert_eq!(code, 77, "owner force lifted the refusal with {}: {err}", tree.display());
        assert_eq!(record(&r), before, "the install record changed under a refused call");
    }
}

/// The owner's forced update against an installed plugin that lacks EVERY setting this release adds: no call of it reads one before
/// the install switches to the tree's settings (the run is not stopped on a missing key), as the owner at a terminal and as a
/// workspace child whose forced call finds no grant.
#[test]
fn a_forced_update_never_stops_on_a_setting_the_installed_plugin_lacks() {
    let r = rig_without("older-all", &ADDED);
    let (code, out, err) = update(&r, &r.tree.root, &["--owner-force"], &[]);
    assert!(!err.contains("missing_key") && !out.contains("missing_key"), "stopped on a missing key: {out} {err}");
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    let (code, out, err) = update(&r, &r.tree.root, &["--owner-force"], &CHILD);
    assert!(!err.contains("missing_key") && !out.contains("missing_key"), "stopped on a missing key: {out} {err}");
    assert_eq!(code, 77, "a child's forced call with no grant is refused by the role gate, not by a missing key: {out} {err}");
}

/// The role gate reads the INSTALLED plugin even when it lacks a key this engine needs: a plugin-root variable naming a tree the
/// caller chose never becomes the judge. The control: were that tree the installed plugin, its own matrix would let the child in.
#[test]
fn an_older_installed_plugin_is_not_replaced_by_a_hostile_root_variable_at_the_role_gate() {
    let r = rig("older-var");
    let evil = hostile_tree("older-var-tree");
    let evil_s = evil.display().to_string();
    let before = record(&r);
    let (code, out, err) = update(&r, &evil, &[], &[CHILD[0], CHILD[1], ("AH_ENGINE_PLUGIN_ROOT", evil_s.as_str())]);
    assert_eq!(code, 77, "the installed plugin's matrix must refuse the child, not the named tree's: {out} {err}");
    assert!(!out.contains("\"dry_run\":true"), "{out}");
    assert_eq!(record(&r), before, "the install record changed under a refused call");
    // control: with the hostile tree recorded as the installed plugin its own matrix applies, so the call is not refused (77)
    let l = &r.installed;
    let record_file = l.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let rec = serde_json::json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: evil_s,
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&evil),
    });
    std::fs::write(&record_file, rec.to_string()).unwrap();
    crate::common::host_hooks(&l.top.join("home"), &evil);
    let (code, out, err) = update(&r, &evil, &[], &[CHILD[0], CHILD[1], ("AH_ENGINE_PLUGIN_ROOT", evil_s.as_str())]);
    assert_ne!(code, 77, "control: the recorded tree's own matrix lets the child run the verb: {out} {err}");
}
