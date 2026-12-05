//! The test guard for host CLIs: a test build (or a run that asks for it) never reaches a REAL host orchestrator CLI (DevSwarm's
//! `hivecontrol`, Orca's `orca`, any harness's).
//!
//! Every place the engine starts a host CLI asks [`permit`] first. A program is guarded when its file name is the legacy
//! DevSwarm name (`devswarm_act.hc_bin`) or a CLI name any harness file declares, OR when it RESOLVES (symlinks followed) to the
//! same file as any declared CLI would (its override variable, saved path, PATH entry or known location), so a renamed copy or
//! a wrapper path is caught too (plan §2.4). The harness files are read leniently from both the edited and the pristine
//! directory, so a broken edited file never drops a guard. When the guard is active a guarded call goes ahead only if the
//! executable resolves to a file inside a directory the harness named in the stub variable, or inside one of the scratch roots
//! in `devswarm_act.hc_guard_roots`; anything else is refused and the caller treats it as a missing binary.
//! Whether the guard is active is `devswarm_act.hc_guard`: `auto` (active in a debug build, which is what `cargo test`
//! builds and the shipped release is not), `on` or `off`. Names, roots and texts: `devswarm_act.toml`.
use crate::defaults;
use std::path::{Path, PathBuf};

fn active() -> bool {
    match defaults::text("devswarm_act.hc_guard") {
        v if v == defaults::text("devswarm_act.hc_guard_on") => true,
        v if v == defaults::text("devswarm_act.hc_guard_off") => false,
        _ => cfg!(debug_assertions),
    }
}

/// The executable `bin` would run: itself when it names a path, else the first file of that name on `path_env`.
fn resolve(bin: &str, path_env: &str) -> Option<PathBuf> {
    if bin.contains('/') {
        return Some(PathBuf::from(bin));
    }
    path_env.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join(bin)).find(|p| p.is_file())
}

fn roots(stub_env: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for dir in stub_env.unwrap_or("").split(':').filter(|d| !d.is_empty()) {
        out.push(PathBuf::from(dir));
    }
    for r in defaults::list("devswarm_act.hc_guard_roots") {
        if r == defaults::text("devswarm_act.hc_guard_root_temp") {
            out.push(std::env::temp_dir());
        } else if let Some(rest) = r.strip_prefix(defaults::text("devswarm_act.hc_guard_root_home")) {
            if let Some(h) = std::env::var_os(defaults::text("env.home")) {
                out.push(Path::new(&h).join(rest.trim_start_matches('/')));
            }
        } else {
            out.push(PathBuf::from(r));
        }
    }
    // a root is compared in its real spelling (/tmp is /private/tmp on macOS)
    out.into_iter().map(|p| std::fs::canonicalize(&p).unwrap_or(p)).collect()
}

/// The part of a harness file the guard reads (unknown fields ignored).
#[derive(serde::Deserialize)]
struct Lenient {
    harness: LenientHead,
}

#[derive(serde::Deserialize)]
struct LenientHead {
    bin: crate::harness::schema::Bin,
}

/// The host CLIs every harness file of the plugin at `root` declares (both layers, read leniently), resolved with `env`:
/// (names, the real paths they resolve to). The legacy DevSwarm name is always among the names.
pub fn declared_in(root: &Path, env: &crate::harness::detect::EnvMap) -> (Vec<String>, Vec<PathBuf>) {
    let mut names = vec![defaults::text("devswarm_act.hc_bin").to_string()];
    let mut paths: Vec<PathBuf> = Vec::new();
    let (edited, pristine) = crate::harness::load::dirs(root);
    let both = [edited, pristine];
    for dir in &both {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            // lenient: only [harness.bin] is read, so a file the full schema rejects still declares its CLI
            let Some(b) = std::fs::read_to_string(e.path()).ok().and_then(|t| toml::from_str::<Lenient>(&t).ok()).map(|l| l.harness.bin) else { continue };
            paths.extend(crate::harness::detect::bin_candidates(&b, env).into_iter().map(|p| std::fs::canonicalize(&p).unwrap_or(p)));
            names.push(b.name);
        }
    }
    names.sort();
    names.dedup();
    (names, paths)
}

/// [`declared_in`] for the running plugin, resolved with this process's environment. In an isolated test process the home
/// variable is left out, so no `~/` path (a saved CLI path) is read from the real home; the names stay guarded.
pub fn declared() -> (Vec<String>, Vec<PathBuf>) {
    let mut env: crate::harness::detect::EnvMap = ah_core::envsnap::process_vars().collect();
    if crate::testkit::isolated() {
        env.remove(crate::bootstrap::HOME_ENV);
    }
    match defaults::root() {
        Some(root) => declared_in(&root, &env),
        None => (vec![defaults::text("devswarm_act.hc_bin").to_string()], Vec::new()),
    }
}

/// Whether `bin` is a host CLI: its file name is a declared name, or it resolves to the same file as a declared CLI.
fn guarded(bin: &str, path_env: &str, names: &[String], paths: &[PathBuf]) -> bool {
    let name = Path::new(bin).file_name().and_then(|n| n.to_str()).unwrap_or(bin);
    let real = resolve(bin, path_env).map(|t| std::fs::canonicalize(&t).unwrap_or(t));
    names.iter().any(|n| n == name) || real.as_ref().is_some_and(|r| paths.contains(r))
}

/// Whether the engine may start `bin` (a name looked up on `path_env`, or a path) as a host CLI. Always true while the guard is
/// off and for programs that are no host CLI (the shared runner also starts node, git and others); `Err` carries the line to
/// log when it refuses.
pub fn permit(bin: &str, path_env: Option<&str>) -> Result<(), String> {
    if !active() {
        return Ok(());
    }
    let (names, paths) = declared();
    let process_path = std::env::var(defaults::text("devswarm_act.hc_guard_path_env")).unwrap_or_default();
    if !guarded(bin, path_env.unwrap_or(&process_path), &names, &paths) {
        return Ok(());
    }
    let stub_env = std::env::var(defaults::text("devswarm_act.hc_guard_stub_env")).ok();
    decide(bin, path_env, &roots(stub_env.as_deref()))
}

fn decide(bin: &str, path_env: Option<&str>, allowed: &[PathBuf]) -> Result<(), String> {
    let process_path = std::env::var(defaults::text("devswarm_act.hc_guard_path_env")).unwrap_or_default();
    let target = resolve(bin, path_env.unwrap_or(&process_path));
    let real = target.as_ref().map(|t| std::fs::canonicalize(t).unwrap_or_else(|_| t.clone()));
    match real {
        Some(r) if allowed.iter().any(|root| r.starts_with(root)) => Ok(()),
        other => Err(defaults::render(
            "devswarm_act.hc_guard_refused",
            &[
                ("bin", &bin),
                ("resolved", &other.map_or(String::new(), |p| p.display().to_string())),
                ("var", &defaults::text("devswarm_act.hc_guard_stub_env")),
            ],
        )),
    }
}

#[cfg(all(test, debug_assertions, unix))]
mod tests;
