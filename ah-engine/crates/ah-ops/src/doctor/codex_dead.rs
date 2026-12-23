//! Dead anti-hall entries of a project's Codex hook file (T-1180): commands that run a Node-era anti-hall script that no longer
//! exists. The file is tracked by some projects, so only the explicit repair run removes them, only those provably anti-hall's (one
//! plain `node <script>` command whose script lies in an anti-hall hooks directory and is gone for good), and the old file is copied
//! aside first. A link is never edited through. Every pattern is in `engine/defaults/doctor.toml`.
use crate::checks::jsport::json::{self, J};
use crate::defaults;
use crate::operator::install_codex::write_changed;
use crate::setup::jsfmt::pretty;
use std::path::Path;

/// Whether `command` is exactly one `node <script>` call of an anti-hall hook script that is gone ([`gone`]). A command that chains,
/// redirects or has a second line, a script elsewhere, one still on disk, or a path that does not fully resolve (`~` and the home
/// variables only) is not.
pub fn is_dead(command: &str, home: &str) -> bool {
    let re = crate::checks::lit_re(defaults::text("doctor.codex_dead_command_re"));
    let Some(caps) = re.captures(command) else { return false };
    let Some(script) = defaults::list("doctor.codex_dead_script_groups").iter().find_map(|n| caps.name(n)) else { return false };
    let vars = defaults::list("routine.live_hook_home_vars");
    let mut path = ah_installrec::expand_home(script.as_str(), home, &vars);
    if let Some(rest) = path.strip_prefix(defaults::text("doctor.codex_dead_tilde")) {
        path = format!("{home}/{rest}");
    }
    // `..` is refused: Node folds it away as text, the file system does not, so "missing" would not prove the call fails
    if path.contains('$') || path.split('/').any(|c| c == "..") || !Path::new(&path).is_absolute() {
        return false;
    }
    let owner = defaults::list("doctor.codex_dead_script_res")
        .iter()
        .find_map(|p| crate::checks::lit_re(p).captures(&path).and_then(|c| c.name("root").map(|m| m.as_str().to_string())));
    owner.is_some_and(|root| Path::new(&path).try_exists().is_ok_and(|exists| !exists) && gone(Path::new(&root)))
}

/// Whether a script missing under the anti-hall directory `root` is missing for good: the directory holding `root` is there (an
/// unmounted volume is not), and `root` itself is either absent (the old install was removed) or a whole one, with a manifest (a
/// partly copied or half-swapped directory has none yet).
fn gone(root: &Path) -> bool {
    if !root.parent().is_some_and(Path::is_dir) {
        return false;
    }
    match root.symlink_metadata() {
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        Ok(_) => defaults::list("doctor.codex_dead_manifests").iter().any(|m| root.join(m).is_file()),
    }
}

/// How many commands of a parsed hook file are dead.
pub fn dead_count(cfg: &J, home: &str) -> usize {
    let Some(J::Obj(events)) = cfg.get("hooks") else { return 0 };
    let mut n = 0;
    for (_, groups) in events {
        let J::Arr(groups) = groups else { continue };
        for group in groups {
            let Some(J::Arr(hooks)) = group.get("hooks") else { continue };
            n += hooks.iter().filter(|h| dead(h, home)).count();
        }
    }
    n
}

fn dead(hook: &J, home: &str) -> bool {
    matches!(hook.get("command"), Some(J::Str(c)) if is_dead(c, home))
}

/// `cfg` without its dead entries. A group or an event goes only when removing them emptied it; everything else stays.
fn without_dead(cfg: &J, home: &str) -> J {
    let Some(J::Obj(events)) = cfg.get("hooks") else { return cfg.clone() };
    let kept: Vec<(String, J)> = events
        .iter()
        .filter_map(|(event, groups)| {
            let J::Arr(groups) = groups else { return Some((event.clone(), groups.clone())) };
            let next: Vec<J> = groups
                .iter()
                .filter_map(|g| {
                    let Some(J::Arr(hooks)) = g.get("hooks") else { return Some(g.clone()) };
                    let left: Vec<J> = hooks.iter().filter(|h| !dead(h, home)).cloned().collect();
                    if left.len() == hooks.len() {
                        return Some(g.clone());
                    }
                    if left.is_empty() {
                        return None;
                    }
                    let mut group = g.clone();
                    group.set("hooks", J::Arr(left));
                    Some(group)
                })
                .collect();
            (!next.is_empty() || groups.is_empty()).then(|| (event.clone(), J::Arr(next)))
        })
        .collect();
    let mut out = cfg.clone();
    out.set("hooks", J::Obj(kept));
    out
}

/// Remove the dead entries of `file` (a backup copy first; `dry` writes nothing). Returns how many there are.
pub fn clean(file: &Path, home: &str, dry: bool) -> Result<usize, String> {
    let fail = |e: &dyn std::fmt::Display| defaults::render("codex_install.err_hooks", &[("path", &file.display()), ("error", e)]);
    // writing would replace a link with a regular file, or edit a directory shared through one: left to the user
    let linked = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink());
    if linked(file) || file.parent().is_some_and(linked) {
        return Err(defaults::render("doctor_msg.codex_dead_link", &[("path", &file.display())]));
    }
    let text = std::fs::read_to_string(file).map_err(|e| fail(&e))?;
    let cfg = json::parse(&text, defaults::num("update.json_max_depth") as usize).map_err(|e| fail(&format!("{e:?}")))?;
    let n = dead_count(&cfg, home);
    if n > 0 {
        write_changed(file, &format!("{}\n", pretty(&without_dead(&cfg, home))), dry)?;
    }
    Ok(n)
}
