//! `ah-engine update [--check] [--post-pull-only]`: the self-update of anti-hall, ported from
//! `skills/update/scripts/update.js`.
//!
//! Full update: `git pull --ff-only` of the marketplace clone (a dirty tree or a non-fast-forward is a hard STOP, an offline
//! failure fails open), a copy of the plugin into a NEW version-pinned cache directory (never over or beside an existing
//! one), the harness's own `claude plugin update` when its registry names an older version (bounded, never interactive,
//! never answering a confirmation), the changelog delta, and one JSON status line followed by a human summary.
//! `--check` only compares the installed version with the remote one: no pull, no writes.
//!
//! Guards kept from the Node script: `installed_plugins.json` is only ever read, never written; the pull is
//! fast-forward-only; nothing is deleted or overwritten; every failure is a status text and exit 0, except the two STOPs
//! (exit 1).
//!
//! The post-pull stages (ingest-daemon heal, reconcile, folds, migrations, ...) are [`super::postpull`]'s: the engine answers the
//! cases that need no work itself and runs the script's own stage function for the rest.
use super::{out, t, warn};
use crate::checks::guardkit::paths::{basename, join, resolve_abs};
use crate::checks::guardkit::text::{js_number_of_str, js_trim, js_trim_end};
use crate::checks::jsport::json::{self, J, stringify};
use crate::checks::jsport::text::slice16_lossy;
use crate::clidata::Parsed;
use crate::defaults;
use crate::jev::settings::{Env, bool_token};
use crate::proc;
use crate::setup::jsfmt::{js_string, obj};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The compiled patterns of a run.
struct Rx {
    ver: crate::verparse::VerRx,
    heading: Regex,
    confirm: Regex,
    failed: Regex,
    available: Regex,
    offline: Regex,
}

fn rx(key: &str) -> Result<Regex, String> {
    Regex::new(defaults::text(key)).map_err(|e| format!("{key}: {e}"))
}

impl Rx {
    fn new() -> Result<Rx, String> {
        let offline = format!("(?i){}", defaults::list("update.offline_patterns").join("|"));
        Ok(Rx {
            ver: crate::verparse::VerRx::new()?,
            heading: rx("update.heading_re")?,
            confirm: rx("update.confirm_re")?,
            failed: rx("update.failed_re")?,
            available: rx("update.available_re")?,
            offline: Regex::new(&offline).map_err(|e| format!("update.offline_patterns: {e}"))?,
        })
    }
}

/// Where everything lives.
pub(super) struct Paths {
    marketplace: String,
    override_ignored: String,
    cache_root: String,
    installed_json: String,
    settings_json: String,
    plugin_json: String,
    loaded_plugin_json: String,
    changelog: String,
    pub(super) plugin_src: String,
}

fn resolve_paths(env: &Env, home: &str) -> Paths {
    let (mut marketplace, override_ignored) = marketplace_dir(env.get(defaults::text("env.update_marketplace_dir")).filter(|o| !o.is_empty()), home);
    let root = env.get_nonempty(t("update.plugin_root_env")).or_else(|| defaults::root().map(|p| p.to_string_lossy().into_owned())).unwrap_or_default();
    let owner = crate::install::owning(home, &root);
    if env.get_nonempty(defaults::text("env.update_marketplace_dir")).is_none()
        && let Some(m) = owner.as_ref().and_then(|o| o.marketplace.as_ref())
    {
        marketplace = m.to_string_lossy().into_owned();
    }
    let plugins_root = owner
        .as_ref()
        .and_then(|o| o.registry.parent())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| resolve_abs(&format!("{marketplace}/../..")));
    let plugin_src = join(&marketplace, t("update.plugin_src_rel"));
    Paths {
        override_ignored,
        cache_root: owner.as_ref().map(|o| o.cache.to_string_lossy().into_owned()).unwrap_or_else(|| join(&plugins_root, t("update.cache_rel"))),
        installed_json: join(&plugins_root, t("update.installed_json")),
        settings_json: resolve_abs(&join(&plugins_root, t("update.settings_rel"))),
        plugin_json: join(&plugin_src, t("update.plugin_json_rel")),
        loaded_plugin_json: join(&root, t("update.plugin_json_rel")),
        changelog: join(&marketplace, t("update.changelog_file")),
        plugin_src,
        marketplace,
    }
}

pub(crate) use crate::paths::marketplace_dir;

// ---- reading ----------------------------------------------------------------------------------------------------------------

/// A bounded JSON read: `None` for a missing, oversized, unreadable or malformed file.
fn read_json(path: &str) -> Option<J> {
    let md = std::fs::metadata(path).ok()?;
    if md.len() > defaults::num("update.max_bytes") {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    json::parse(&String::from_utf8_lossy(&bytes), defaults::num("update.json_max_depth") as usize).ok()
}

fn str_of(v: Option<&J>) -> Option<&str> {
    match v {
        Some(J::Str(s)) => Some(s),
        _ => None,
    }
}

// ---- versions ---------------------------------------------------------------------------------------------------------------

fn is_semver(rx: &Rx, v: &str) -> bool {
    crate::verparse::is_semver(&rx.ver, v)
}

fn semver_opt(rx: &Rx, v: Option<&str>) -> bool {
    v.is_some_and(|v| is_semver(rx, v))
}

/// -1, 0 or 1; an unparseable version reads as 0.
fn compare(rx: &Rx, a: &str, b: &str) -> i32 {
    crate::verparse::compare(&rx.ver, a, b)
}

/// The version the registry records for the ENABLED anti-hall install (the pin only when none is enabled; #216).
fn version_from_installed_json(rx: &Rx, path: &str, settings_path: &str, only: Option<&str>) -> Option<String> {
    let data = read_json(path)?;
    if !matches!(data, J::Obj(_) | J::Arr(_)) {
        return None;
    }
    let reg = match data.get("plugins") {
        Some(p @ (J::Obj(_) | J::Arr(_))) => p,
        _ => &data,
    };
    let settings = read_json(settings_path);
    let keys = match only {
        Some(k) => vec![k.to_string()],
        None => crate::install::select_keys(reg, settings.as_ref()).0,
    };
    keys.iter().find_map(|key| match reg.get(key)? {
        J::Arr(entries) => {
            let valid: Vec<&J> = entries.iter().filter(|e| matches!(e, J::Obj(_)) && semver_opt(rx, str_of(e.get("version")))).collect();
            let scoped = |s: &str| valid.iter().find(|e| str_of(e.get("scope")) == Some(s));
            let pick = scoped("user").or_else(|| scoped("project")).or_else(|| valid.first())?;
            str_of(pick.get("version")).map(str::to_string)
        }
        J::Str(s) => is_semver(rx, s).then(|| s.clone()),
        e @ J::Obj(_) => str_of(e.get("version")).filter(|v| is_semver(rx, v)).map(str::to_string),
        _ => None,
    })
}

fn newest_cache_version(rx: &Rx, root: &str) -> Option<String> {
    let mut versions: Vec<String> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| is_semver(rx, n))
        .collect();
    versions.sort_by(|a, b| compare(rx, a, b).cmp(&0));
    versions.pop()
}

fn version_from_marketplace(rx: &Rx, path: &str) -> Option<String> {
    let data = read_json(path)?;
    str_of(data.get("version")).filter(|v| is_semver(rx, v)).map(str::to_string)
}

/// The higher of the registry's version and the newest cache directory's; the marketplace manifest only when neither reads.
fn resolve_installed(rx: &Rx, paths: &Paths, chan: Option<&Chan>) -> Option<String> {
    let cache = newest_cache_version(rx, chan.map_or(&paths.cache_root, |c| &c.cache_root));
    let json = version_from_installed_json(rx, &paths.installed_json, &paths.settings_json, chan.map(|c| c.key.as_str()));
    if let (Some(c), Some(j)) = (&cache, &json) {
        return Some(if compare(rx, c, j) >= 0 { c.clone() } else { j.clone() });
    }
    cache.or(json).or_else(|| version_from_marketplace(rx, &paths.plugin_json))
}

/// The registry and the cache both read, and disagree.
fn installed_version_lag(rx: &Rx, paths: &Paths, chan: &Chan) -> Option<(String, String)> {
    let cache = newest_cache_version(rx, &chan.cache_root)?;
    let json = version_from_installed_json(rx, &paths.installed_json, &paths.settings_json, Some(&chan.key))?;
    (compare(rx, &cache, &json) != 0).then_some((json, cache))
}

// ---- changelog --------------------------------------------------------------------------------------------------------------

/// The `## <version>` sections newer than `from` (exclusive) up to `to` (inclusive), in file order.
fn extract_changelog(rx: &Rx, text: &str, from: Option<&str>, to: Option<&str>) -> String {
    if text.is_empty() {
        return String::new();
    }
    let pieces: Vec<&str> = text.split('\n').collect();
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    for (i, raw) in pieces.iter().enumerate() {
        let line = if i + 1 < pieces.len() { raw.strip_suffix('\r').unwrap_or(raw) } else { raw };
        if let Some(m) = rx.heading.captures(line) {
            sections.push((m.get(1).map_or(String::new(), |x| x.as_str().to_string()), vec![line]));
        } else if let Some(cur) = sections.last_mut() {
            cur.1.push(line);
        }
    }
    let kept: Vec<String> = sections
        .iter()
        .filter(|(v, _)| from.is_none_or(|f| f.is_empty() || compare(rx, v, f) > 0) && to.is_none_or(|t| t.is_empty() || compare(rx, v, t) <= 0))
        .map(|(_, body)| js_trim_end(&body.join("\n")).to_string())
        .collect();
    js_trim(&kept.join("\n\n")).to_string()
}

// ---- cache sync -------------------------------------------------------------------------------------------------------------

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir(&from, &to)?;
        } else if ty.is_symlink() {
            let target = std::fs::read_link(&from)?;
            let abs = if target.is_absolute() { target } else { src.join(target) };
            std::os::unix::fs::symlink(PathBuf::from(resolve_abs(&abs.to_string_lossy())), &to)?;
        } else if ty.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    std::fs::set_permissions(dst, std::fs::metadata(src)?.permissions())
}

/// Overlay owner configuration into a fresh release tree. Absent paths belong to the fresh release.
fn overlay_owner(from: &Path, to: &Path, staging: &Path, owner_root: &Path) -> std::io::Result<()> {
    if let Ok(rel) = from.strip_prefix(owner_root)
        && super::routine::unchanged_default(owner_root, rel)
    {
        return Ok(());
    }
    let source = match std::fs::symlink_metadata(from) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !to.starts_with(staging) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, to.display().to_string()));
    }
    // A release symlink in an ancestor must never redirect owner configuration writes outside the fresh tree.
    for parent in to.parent().into_iter().flat_map(Path::ancestors).take_while(|p| p.starts_with(staging)) {
        match std::fs::symlink_metadata(parent) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, parent.display().to_string()));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    if let Ok(dest) = std::fs::symlink_metadata(to)
        && (dest.file_type().is_symlink() || source.file_type().is_symlink() || dest.is_dir() != source.is_dir())
    {
        if dest.is_dir() {
            std::fs::remove_dir_all(to)?;
        } else {
            std::fs::remove_file(to)?;
        }
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if source.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else if source.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            overlay_owner(&entry.path(), &to.join(entry.file_name()), staging, owner_root)?;
        }
    } else {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

/// Keep all owner data when replacing a cache tree, including unknown top-level paths and configured exclusions.
fn overlay_owner_tree(root: &Path, staging: &Path) -> std::io::Result<()> {
    fn walk(root: &Path, path: &Path, staging: &Path) -> std::io::Result<()> {
        let rel = path.strip_prefix(root).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        if super::routine::owner_data(root, rel) {
            return overlay_owner(path, &staging.join(rel), staging, root);
        }
        if std::fs::symlink_metadata(path)?.is_dir() {
            for entry in std::fs::read_dir(path)? {
                walk(root, &entry?.path(), staging)?;
            }
        }
        Ok(())
    }
    for entry in std::fs::read_dir(root)? {
        walk(root, &entry?.path(), staging)?;
    }
    Ok(())
}

/// Copy the plugin into `cache/<version>/` only when the cache root exists and that directory does not; never beside or over
/// another. Returns whether it copied, and why.
fn sync_cache(paths: &Paths, version: Option<&str>, home: &str) -> Result<(bool, String), String> {
    let Some(v) = version.filter(|v| !v.is_empty()) else { return Ok((false, t("update_msg.cache_no_target").into())) };
    if v != basename(v) || v.contains('/') || v.contains('\\') || v.contains("..") {
        return Err(t("update_msg.cache_unsafe").into());
    }
    if !std::fs::metadata(&paths.cache_root).is_ok_and(|m| m.is_dir()) {
        return Ok((false, t("update_msg.cache_no_root").into()));
    }
    let target = Path::new(&paths.cache_root).join(v);
    let source = Path::new(&paths.plugin_src);
    if !source.is_dir() {
        return Ok((false, t("update_msg.cache_no_src").into()));
    }
    let replacing = target.exists();
    if replacing && super::routine::verify_tree(source, &target).is_empty() {
        return Ok((false, defaults::render("update_msg.cache_has", &[("version", &v)])));
    }
    // Publish a complete verified tree with one rename. A partial copy can never be selected by the harness.
    let staging = target.with_file_name(format!("{v}{}{}", t("routine.stage_infix"), std::process::id()));
    let install = || -> Result<(), String> {
        copy_dir(source, &staging).map_err(|e| defaults::render("update_msg.cache_failed", &[("error", &e)]))?;
        if replacing {
            overlay_owner_tree(&target, &staging).map_err(|e| defaults::render("update_msg.cache_failed", &[("error", &e)]))?;
        }
        let problems = super::routine::verify_tree(source, &staging);
        if !problems.is_empty() {
            return Err(problems.join("\n"));
        }
        let engine = std::env::current_exe().map_err(|e| e.to_string())?;
        let args: Vec<String> =
            defaults::list("routine.doctor_args").iter().map(|a| a.replace(t("routine.root_token"), &staging.display().to_string())).collect();
        let envs =
            vec![(defaults::env_name("home").to_string(), home.to_string()), (defaults::env_name("plugin_root").to_string(), staging.display().to_string())];
        let doctor = run_child(&engine.to_string_lossy(), &args, None, &envs, defaults::secs("routine.doctor_timeout_s"));
        if doctor.status != Some(0) {
            return Err(defaults::render("routine.problem_doctor", &[("root", &staging.display()), ("out", &format!("{}{}", doctor.stdout, doctor.reason))]));
        }
        let backup = staging.with_extension(t("routine.added_dir"));
        if replacing {
            if backup.exists() {
                return Err(defaults::render("update_msg.cache_failed", &[("error", &backup.display())]));
            }
            std::fs::rename(&target, &backup).map_err(|e| defaults::render("update_msg.cache_failed", &[("error", &e)]))?;
        }
        if let Err(e) = std::fs::rename(&staging, &target) {
            if replacing {
                std::fs::rename(&backup, &target).map_err(|restore| defaults::render("update_msg.cache_failed", &[("error", &format!("{e}; {restore}"))]))?;
            }
            return Err(defaults::render("update_msg.cache_failed", &[("error", &e)]));
        }
        Ok(())
    };
    if let Err(e) = install() {
        crate::discard::harmless(std::fs::remove_dir_all(&staging)); // keep: this run's unpublished staging tree
        return Err(e);
    }
    Ok((true, defaults::render("update_msg.cache_copied", &[("version", &v)])))
}

// ---- child processes --------------------------------------------------------------------------------------------------------

/// What a child process gave: its stdout, or the reason text Node's `execFileSync` error would give.
pub(super) struct Ran {
    pub(super) status: Option<i32>,
    pub(super) stdout: String,
    /// `gitErr` of the failure: the first line of stderr, else of the error message.
    pub(super) reason: String,
    spawn_not_found: bool,
}

fn first_line(msg: &str, fallback: &str) -> String {
    let m = js_trim(msg);
    let l = m.split('\n').next().unwrap_or("");
    if l.is_empty() { fallback.to_string() } else { l.to_string() }
}

pub(super) fn run_child(prog: &str, args: &[String], cwd: Option<&Path>, envs: &[(String, String)], timeout: Duration) -> Ran {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let poll = Duration::from_millis(defaults::num("update.poll_ms"));
    let cmdline = format!("{prog} {}", args.join(" "));
    let fallback = t("update.git_error_fallback");
    let failed = |msg: String, nf: bool, status: Option<i32>, stdout: String| Ran { status, stdout, reason: first_line(&msg, fallback), spawn_not_found: nf };
    match proc::run(cmd, prog, timeout, poll) {
        Ok(o) if o.status.success() => {
            Ran { status: Some(0), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), reason: String::new(), spawn_not_found: false }
        }
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
            let msg = if stderr.is_empty() { defaults::render("update.git_failed_error", &[("cmd", &cmdline)]) } else { stderr };
            failed(msg, false, o.status.code().or(Some(-1)), String::from_utf8_lossy(&o.stdout).into_owned())
        }
        Err(proc::Error::Spawn(e)) => {
            let nf = e.kind() == std::io::ErrorKind::NotFound;
            let code = if nf { t("update.enoent").to_string() } else { e.to_string() };
            failed(defaults::render("update.git_spawn_error", &[("prog", &prog), ("code", &code)]), nf, None, String::new())
        }
        Err(proc::Error::Timeout | proc::Error::Blocked) => {
            failed(defaults::render("update.git_timeout_error", &[("prog", &prog)]), false, None, String::new())
        }
        Err(_) => failed(defaults::render("update.git_failed_error", &[("cmd", &cmdline)]), false, None, String::new()),
    }
}

fn git(args: &[String], dir: &str) -> Result<String, String> {
    let r = run_child(t("update.git_bin"), args, Some(Path::new(dir)), &[], defaults::millis("update.git_timeout_ms"));
    if r.status == Some(0) { Ok(r.stdout) } else { Err(r.reason) }
}

fn words(key: &str) -> Vec<String> {
    defaults::list(key).into_iter().map(str::to_string).collect()
}

// ---- --check ----------------------------------------------------------------------------------------------------------------

fn opt(v: &Option<String>) -> J {
    v.as_ref().map_or(J::Null, |s| J::Str(s.clone()))
}

fn status4(installed: &Option<String>, latest: &Option<String>, updated: bool, synced: bool) -> Vec<(String, J)> {
    vec![("installed".into(), opt(installed)), ("latest".into(), opt(latest)), ("updated".into(), J::Bool(updated)), ("cacheSynced".into(), J::Bool(synced))]
}

fn with_action(mut base: Vec<(String, J)>, action: String) -> J {
    base.push(("action".into(), J::Str(action)));
    J::Obj(base)
}

/// `claude plugin update <key>` for one install.
fn harness_cmd_for(key: &str) -> String {
    format!("{} {} {key}", t("update.claude_bin"), defaults::list("update.harness_check_args").join(" "))
}

fn remote_version(m: &str) -> Result<Option<String>, String> {
    git(&words("update.git_fetch"), m)?;
    let default_ref = t("update.git_default_ref").to_string();
    let r = git(&words("update.git_upstream"), m).ok().map(|s| js_trim(&s).to_string()).filter(|s| !s.is_empty()).unwrap_or(default_ref);
    let mut args = words("update.git_show");
    args.push(format!("{r}:{}", t("update.remote_manifest")));
    let raw = git(&args, m)?;
    let data = json::parse(&raw, defaults::num("update.json_max_depth") as usize).map_err(|_| t("update_msg.remote_json_bad").to_string())?;
    Ok(str_of(data.get("version")).map(str::to_string))
}

/// The install a `--check` is about: the ENABLED one, with its own cache, marketplace and update command.
struct Chan {
    key: String,
    name: String,
    cache_root: String,
    marketplace: String,
    /// A `directory` marketplace has no remote: its own source tree is the latest.
    local: bool,
}

/// The enabled install (when several are enabled, the one whose `installPath` holds the running plugin root) and the paths
/// that belong to it. A scratch registry without the entries falls back to the public install's own paths.
fn resolve_chan(paths: &Paths, env: &Env) -> Chan {
    let data = read_json(&paths.installed_json);
    let reg = data.as_ref().map(|d| match d.get("plugins") {
        Some(p @ (J::Obj(_) | J::Arr(_))) => p.clone(),
        _ => d.clone(),
    });
    let settings = read_json(&paths.settings_json);
    let (keys, _) =
        reg.as_ref().map_or_else(|| (vec![t("wake_watch.install_fallback_key").to_string()], false), |r| crate::install::select_keys(r, settings.as_ref()));
    let install_path = |k: &str| {
        reg.as_ref().and_then(|r| match r.get(k) {
            Some(J::Arr(e)) => e.iter().find_map(|x| str_of(x.get("installPath")).map(str::to_string)),
            _ => None,
        })
    };
    let root = env.get_nonempty(t("update.plugin_root_env")).or_else(|| defaults::root().map(|p| p.to_string_lossy().into_owned())).unwrap_or_default();
    let owner = paths.installed_json.strip_suffix(t("update.installed_json")).and_then(|_| {
        let home = Path::new(&paths.settings_json).parent()?.parent()?.to_str()?;
        crate::install::owning(home, &root)
    });
    let key = owner
        .as_ref()
        .map(|o| o.key.clone())
        .or_else(|| keys.iter().find(|k| !root.is_empty() && install_path(k).is_some_and(|p| root.starts_with(&p))).or_else(|| keys.first()).cloned())
        .unwrap_or_default();
    let (plugin, name) = key.split_once('@').map_or((key.as_str(), ""), |(p, n)| (p, n));
    let plugins_root = Path::new(&paths.installed_json).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let fallback = key == t("wake_watch.install_fallback_key");
    let cache_root = match owner
        .as_ref()
        .map(|o| o.cache.to_string_lossy().into_owned())
        .or_else(|| install_path(&key).and_then(|p| Path::new(&p).parent().map(|d| d.to_string_lossy().into_owned())))
    {
        Some(c) => c,
        None if fallback => paths.cache_root.clone(),
        None => join(&join(&join(&plugins_root, t("update.cache_dir")), name), plugin),
    };
    let known = read_json(&join(&plugins_root, t("update.known_marketplaces"))).and_then(|k| k.get(name).cloned());
    let marketplace = match known.as_ref().and_then(|k| str_of(k.get("installLocation"))) {
        Some(l) => l.to_string(),
        None if fallback => paths.marketplace.clone(),
        None => join(&join(&plugins_root, t("update.marketplaces_dir")), name),
    };
    let local = known.as_ref().and_then(|k| k.get("source")).and_then(|s| str_of(s.get("source"))) == Some(t("update.directory_source"));
    Chan { key: key.clone(), name: name.to_string(), cache_root, marketplace, local }
}

fn run_check(rx: &Rx, paths: &Paths, env: &Env) -> J {
    let chan = resolve_chan(paths, env);
    let installed = version_from_marketplace(rx, &paths.loaded_plugin_json).or_else(|| resolve_installed(rx, paths, Some(&chan)));
    let with_chan = |status: J, state: &str| {
        let J::Obj(mut m) = status else { return status };
        m.push(("channel".into(), J::Str(chan.name.clone())));
        m.push(("key".into(), J::Str(chan.key.clone())));
        m.push(("state".into(), J::Str(state.to_string())));
        J::Obj(m)
    };
    let latest = if chan.local {
        let src = join(&join(&chan.marketplace, t("update.plugin_src_rel")), t("update.plugin_json_rel"));
        Ok(version_from_marketplace(rx, &src))
    } else {
        remote_version(&chan.marketplace)
    };
    let latest = match latest {
        Ok(l) => l,
        Err(reason) => {
            return with_chan(
                with_action(status4(&installed, &None, false, false), defaults::render("update_msg.check_failed", &[("reason", &reason)])),
                t("update.state_failed"),
            );
        }
    };
    if !semver_opt(rx, installed.as_deref()) {
        return with_chan(with_action(status4(&None, &latest, false, false), t("update_msg.unknown_installed").into()), t("update.state_unknown"));
    }
    let inst = installed.clone().unwrap_or_default();
    let lag = installed_version_lag(rx, paths, &chan).map(|(json, cache)| {
        let cmd = harness_cmd_for(&chan.key);
        let key = if compare(rx, &json, &cache) < 0 { "update_msg.lag_behind" } else { "update_msg.lag_ahead" };
        defaults::render(key, &[("json", &json), ("cache", &cache), ("cmd", &cmd)])
    });
    let (head, state) = match latest.as_deref().filter(|v| !v.is_empty()) {
        None => (defaults::render("update_msg.latest_unknown", &[("channel", &chan.name)]), t("update.state_unknown")),
        Some(l) if compare(rx, &inst, l) < 0 => {
            (defaults::render("update_msg.available", &[("installed", &inst), ("latest", &l)]), t("update.state_available"))
        }
        // a lagging registry is never reported as "up to date"
        Some(_) if lag.is_some() => (t("update_msg.lag_head").to_string(), t("update.state_lagging")),
        Some(_) => (t("update_msg.up_to_date").to_string(), t("update.state_current")),
    };
    with_chan(with_action(status4(&installed, &latest, false, false), format!("{head}{}", lag.unwrap_or_default())), state)
}

// ---- harness registration ---------------------------------------------------------------------------------------------------

fn harness_obj(attempted: bool, ok: bool, detail: String) -> J {
    obj(vec![("attempted", J::Bool(attempted)), ("ok", J::Bool(ok)), ("detail", J::Str(detail))])
}

/// `claude plugin update`, only when the registry's own version is older than `latest`. Never interactive: a confirmation
/// request or any failure is reported with the command for a person to run.
fn harness_register(rx: &Rx, env: &Env, key: &str, installed: Option<&str>, latest: Option<&str>) -> J {
    let cmd = harness_cmd_for(key);
    let (Some(i), Some(l)) = (installed.filter(|v| is_semver(rx, v)), latest.filter(|v| is_semver(rx, v))) else {
        return harness_obj(false, false, t("update_msg.harness_noop").into());
    };
    if compare(rx, i, l) >= 0 {
        return harness_obj(false, false, t("update_msg.harness_noop").into());
    }
    let args: Vec<String> = words("update.harness_args").into_iter().map(|a| a.replace("{key}", key)).collect();
    let timeout = defaults::millis("update.harness_timeout_ms");
    let mut r = run_child(t("update.claude_bin"), &args, None, &[], timeout);
    if r.spawn_not_found
        && let Some(alt) = env.get(defaults::text("env.claude_execpath")).filter(|a| !a.is_empty())
    {
        r = run_child(alt, &args, None, &[], timeout);
    }
    if r.status == Some(0) {
        if rx.confirm.is_match(&r.stdout) {
            let shown = slice16_lossy(js_trim(&r.stdout), defaults::num("update.confirm_shown") as usize);
            return harness_obj(true, false, defaults::render("update_msg.harness_confirm", &[("cmd", &cmd), ("text", &shown)]));
        }
        return harness_obj(true, true, defaults::render("update_msg.harness_done", &[("latest", &l)]));
    }
    let reason = if r.reason.is_empty() { t("update_msg.unknown_error").to_string() } else { r.reason };
    harness_obj(true, false, defaults::render("update_msg.harness_failed", &[("cmd", &cmd), ("reason", &reason)]))
}

fn harness_action(h: Option<&J>, updated: bool, latest: &str, key: &str) -> String {
    let flag = |k: &str| h.and_then(|h| h.get(k)).is_some_and(|v| matches!(v, J::Bool(true)));
    if flag("ok") {
        return defaults::render("update_msg.harness_ok", &[("latest", &latest)]);
    }
    if flag("attempted") {
        return defaults::render("update_msg.harness_manual", &[("cmd", &harness_cmd_for(key))]);
    }
    if updated { t("update_msg.reload").into() } else { t("update_msg.up_to_date").into() }
}

/// What the scheduled client check did (#1289).
#[derive(Debug, PartialEq, Eq)]
pub enum ClientStep {
    /// `engine.autoUpdate` is off or not an allowed value, or `engine.autoUpdateClient` is off.
    Off,
    /// The run was a dry run or asked for no plugin work: nothing was registered.
    Skipped,
    /// The registry is not behind the source marketplace (or a version does not read).
    NotDue,
    /// A registration was attempted: the report line (it says to restart to apply) and whether the harness accepted it.
    Done(String, bool),
}

/// The scheduled client check (#1289): with `engine.autoUpdate` on (and `engine.autoUpdateClient` not off), re-register the
/// harness's client plugin when the source marketplace is newer than the registry's version, the same way `update` does
/// ([`harness_register`]). `args` are the `engine-update` arguments: a dry run or `--no-plugin` registers nothing.
///
/// Codex has no client registry (it installs the plugin by copy: `ah-engine install-codex`), so this step is the Claude port only.
pub fn client_auto_update(args: &[String]) -> ClientStep {
    let env = Env::process();
    let Some(home) = crate::setup::home_dir(&env) else { return ClientStep::NotDue };
    let home = home.to_string_lossy().into_owned();
    let Ok(rx) = Rx::new() else { return ClientStep::NotDue };
    let stamp = crate::paths::dir().join(defaults::text("engine_update.client_checked_file"));
    client_run(&rx, &env, &home, args, &stamp, epoch_s(), &|key, installed, latest| {
        let h = harness_register(&rx, &env, key, Some(installed), Some(latest));
        (matches!(h.get("ok"), Some(J::Bool(true))), str_of(h.get("detail")).unwrap_or_default().to_string())
    })
}

fn epoch_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// [`client_auto_update`] with the stamp file, the clock and the registration given (`register(key, registered, source)` answers
/// whether the harness accepted it and the detail text). Order, cheapest first: the setting (no I/O beyond the settings file), the
/// dry-run and `--no-plugin` skips (nothing else runs, not even the stamp), the daily limit (`updater.auto_interval_s`, the stamp is
/// written before the version lookup so a failing `git fetch` is not retried every run), then the version comparison.
fn client_run(rx: &Rx, env: &Env, home: &str, args: &[String], stamp: &Path, now: u64, register: &dyn Fn(&str, &str, &str) -> (bool, String)) -> ClientStep {
    if !client_enabled(env, home) {
        return ClientStep::Off;
    }
    if args.iter().any(|a| a == defaults::text("engine_update.dry_flag") || a == defaults::text("engine_update.no_plugin_flag")) {
        return ClientStep::Skipped;
    }
    let last: u64 = std::fs::read_to_string(stamp).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    if now > 0 && now.saturating_sub(last) < defaults::num("updater.auto_interval_s") {
        return ClientStep::NotDue;
    }
    if crate::atomic::write(stamp, format!("{now}\n")).is_err() {
        // keep: no stamp means no daily limit, never a reason to skip the check
    }
    let Some((key, registered, latest)) = client_due(rx, env, home) else { return ClientStep::NotDue };
    let (ok, detail) = register(&key, &registered, &latest);
    ClientStep::Done(defaults::render("update_msg.client_auto_report", &[("installed", &registered), ("latest", &latest), ("detail", &detail)]), ok)
}

/// The `engine.autoUpdate` value, trimmed and lower-cased: the one-run environment override first, else the settings section's key.
fn auto_level(env: &Env, section: Option<&J>) -> String {
    let pick = |keys: &str| defaults::list(keys).iter().find_map(|k| section.and_then(|s| s.get(k))).cloned();
    let level = match env.get(defaults::text("env.auto_update")).filter(|v| !v.is_empty()) {
        Some(v) => v.to_string(),
        None => match pick("update.client_auto_keys") {
            Some(J::Str(s)) => s,
            Some(J::Bool(b)) => b.to_string(),
            _ => String::new(),
        },
    };
    js_trim(&level).to_lowercase()
}

/// T-360: the update channel the configured `engine.autoUpdate` names (the failure record's `channel`): `updater.channel_stable` or
/// `updater.channel_dev` when set to one, else `updater.default_channel` (an on word, off, unset or unreadable).
pub fn configured_channel() -> String {
    let env = Env::process();
    let file = crate::setup::home_dir(&env).and_then(|h| read_json(&join(&h.to_string_lossy(), t("update.settings_file"))));
    let level = auto_level(&env, file.as_ref().and_then(|f| f.get(t("update.client_auto_section"))));
    [defaults::text("updater.channel_stable"), defaults::text("updater.channel_dev")]
        .into_iter()
        .find(|c| *c == level)
        .unwrap_or_else(|| defaults::text("updater.default_channel"))
        .to_string()
}

/// Whether `engine.autoUpdate` names an allowed value (`stable`, `dev`, or a word of `updater.words_on`: the launcher's own
/// allowlist) and `engine.autoUpdateClient` is not off.
fn client_enabled(env: &Env, home: &str) -> bool {
    let file = read_json(&join(home, t("update.settings_file")));
    let section = file.as_ref().and_then(|f| f.get(t("update.client_auto_section")));
    let pick = |keys: &str| defaults::list(keys).iter().find_map(|k| section.and_then(|s| s.get(k))).cloned();
    let level = auto_level(env, section);
    let allowed = level == defaults::text("updater.channel_stable")
        || level == defaults::text("updater.channel_dev")
        || defaults::list("updater.words_on").iter().any(|w| *w == level);
    let toggle_on = match pick("update.client_toggle_keys") {
        Some(J::Bool(b)) => b,
        Some(J::Str(s)) => bool_token(js_trim(&s)).unwrap_or(true),
        _ => true,
    };
    allowed && toggle_on
}

/// What the scheduled client check would re-register: `(install key, registered version, source version)`, or `None` when the
/// setting is off or the registry is not behind the source. The source is the marketplace clone's plugin.json for a `directory`
/// marketplace (it is the source tree) and the remote branch's for a git one ([`remote_version`], as `--check` does): the clone on
/// disk is only as new as the last pull.
fn client_due(rx: &Rx, env: &Env, home: &str) -> Option<(String, String, String)> {
    if !client_enabled(env, home) {
        return None;
    }
    let paths = resolve_paths(env, home);
    let chan = resolve_chan(&paths, env);
    let registered = version_from_installed_json(rx, &paths.installed_json, &paths.settings_json, Some(&chan.key))?;
    let latest = if chan.local { version_from_marketplace(rx, &paths.plugin_json) } else { remote_version(&chan.marketplace).ok().flatten() }
        .filter(|v| is_semver(rx, v))?;
    (compare(rx, &registered, &latest) < 0).then_some((chan.key, registered, latest))
}

// ---- the update -------------------------------------------------------------------------------------------------------------

/// The engine's own part of a run, before the Node stages are merged in.
struct Core {
    installed: Option<String>,
    latest: Option<String>,
    updated: bool,
    synced: bool,
    harness: Option<J>,
    action: String,
    changelog: String,
    stop: bool,
    /// The post-pull stages' answers, in the status order.
    stages: Vec<(String, J)>,
}

fn early(installed: &Option<String>, action: String, stop: bool) -> Core {
    Core {
        installed: installed.clone(),
        latest: installed.clone(),
        updated: false,
        synced: false,
        harness: None,
        action,
        changelog: String::new(),
        stop,
        stages: Vec::new(),
    }
}

pub(super) fn stage_quiet(env: &Env, home: &str) -> bool {
    let from_env = env.get(defaults::text("env.update_quiet")).and_then(|v| bool_token(js_trim(v)));
    if let Some(b) = from_env {
        return b;
    }
    let file = join(home, t("update.settings_file"));
    match read_json(&file).as_ref().and_then(|s| s.get("updates")).and_then(|u| u.get("quiet")) {
        Some(J::Bool(b)) => *b,
        Some(J::Str(s)) => bool_token(js_trim(s)).unwrap_or(false),
        _ => false,
    }
}

pub(super) fn progress(line: &str) {
    use std::io::Write;
    if std::io::stderr().lock().write_all(line.as_bytes()).is_err() {
        // stderr is closed: progress is best-effort
    }
}

fn run_core(rx: &Rx, env: &Env, home: &str, paths: &Paths, skip_pull: bool) -> Core {
    let chan = resolve_chan(paths, env);
    let installed = resolve_installed(rx, paths, Some(&chan));
    if !skip_pull {
        let m = &paths.marketplace;
        match git(&words("update.git_status"), m) {
            Err(reason) => return early(&installed, defaults::render("update_msg.no_git", &[("reason", &reason)]), false),
            Ok(o) if !js_trim(&o).is_empty() => return early(&installed, defaults::render("update_msg.stop_dirty", &[("dir", m)]), true),
            Ok(_) => {}
        }
        if let Err(reason) = git(&words("update.git_pull"), m) {
            let offline = rx.offline.is_match(&reason);
            let key = if offline { "update_msg.pull_offline" } else { "update_msg.pull_stop" };
            return early(&installed, defaults::render(key, &[("reason", &reason), ("dir", m)]), !offline);
        }
    }
    let latest = version_from_marketplace(rx, &paths.plugin_json).or_else(|| installed.clone().filter(|v| is_semver(rx, v)));
    let (synced, _) = match sync_cache(paths, latest.as_deref(), home) {
        Ok(result) => result,
        Err(reason) => return early(&installed, reason, true),
    };
    let stages = super::postpull::run(&super::postpull::Run {
        env,
        home,
        paths,
        latest: latest.as_deref(),
        synced,
        budget_ms: postpull_budget_ms(env),
        outcome: Default::default(),
    });
    units_heal(env, home);
    if !semver_opt(rx, installed.as_deref()) {
        return Core {
            installed: None,
            latest,
            updated: false,
            synced,
            harness: None,
            action: t("update_msg.unknown_installed").into(),
            changelog: String::new(),
            stop: false,
            stages,
        };
    }
    let inst = installed.clone().unwrap_or_default();
    let updated = latest.as_deref().is_some_and(|l| compare(rx, &inst, l) < 0);
    let reg_version = version_from_installed_json(rx, &paths.installed_json, &paths.settings_json, Some(&chan.key));
    let quiet = stage_quiet(env, home);
    let name = t("update_msg.stage_harness");
    if !quiet {
        progress(&defaults::render("update_msg.stage_start", &[("name", &name)]));
    }
    let t0 = Instant::now();
    let harness = harness_register(rx, env, &chan.key, reg_version.as_deref(), latest.as_deref());
    if !quiet {
        progress(&defaults::render("update_msg.stage_done", &[("name", &name), ("ms", &t0.elapsed().as_millis())]));
    }
    let changelog = match std::fs::metadata(&paths.changelog) {
        Ok(md) if md.len() <= defaults::num("update.max_bytes") => std::fs::read(&paths.changelog)
            .map(|b| extract_changelog(rx, &String::from_utf8_lossy(&b), installed.as_deref(), latest.as_deref()))
            .unwrap_or_default(),
        _ => String::new(),
    };
    let action = harness_action(Some(&harness), updated, latest.as_deref().unwrap_or(t("update.null_word")), &chan.key);
    Core { installed, latest, updated, synced, harness: Some(harness), action, changelog, stop: false, stages }
}

/// The engine's own post-pull stage: heal the background-service units (write the engine unit, move the Node units whose duty
/// the engine runs aside, never delete). It is not one of the script's stages, so it is not in the status object; its rows are
/// in the units ledger and the engine log, and a failure never fails the update.
fn units_heal(env: &Env, home: &str) {
    if !crate::setup::units::heal_enabled() {
        return;
    }
    let quiet = stage_quiet(env, home);
    let name = t("units.stage_name");
    if !quiet {
        progress(&defaults::render("update_msg.stage_start", &[("name", &name)]));
    }
    let t0 = Instant::now();
    drop(crate::setup::units::heal_changes(false)); // the ledger and the log have every action; the update goes on either way
    if !quiet {
        progress(&defaults::render("update_msg.stage_done", &[("name", &name), ("ms", &t0.elapsed().as_millis())]));
    }
}

// ---- the Node stages --------------------------------------------------------------------------------------------------------

/// The overall post-pull budget, as the Node script reads it: a number from the environment (empty reads as 0), else the default.
fn postpull_budget_ms(env: &Env) -> u64 {
    match env.get(defaults::text("env.update_postpull_budget")) {
        Some(raw) => {
            let n = js_number_of_str(raw);
            if n.is_finite() && n >= 0.0 { n as u64 } else { defaults::num("update.default_postpull_budget_ms") }
        }
        None => defaults::num("update.default_postpull_budget_ms"),
    }
}

/// The status object: the engine's own keys, the stages' answers, then the registration and the action.
fn assemble(core: &Core) -> J {
    let mut all = status4(&core.installed, &core.latest, core.updated, core.synced);
    all.extend(core.stages.iter().cloned());
    if let Some(h) = &core.harness {
        all.push(("harnessRegistered".into(), h.clone()));
    }
    with_action(all, core.action.clone())
}

// ---- the human summary ------------------------------------------------------------------------------------------------------

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Num(n)) => *n != 0.0 && !n.is_nan(),
        Some(J::Str(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `String(v)` of a member, `undefined` when it is missing.
fn js_member(v: &J, k: &str) -> String {
    v.get(k).map_or_else(|| t("update.undefined_word").to_string(), js_string)
}

fn num_or0(v: Option<&J>) -> String {
    if truthy(v) { v.map_or_else(|| t("update.zero_word").into(), js_string) } else { t("update.zero_word").into() }
}

fn bit_n(key: &str, n: &str) -> String {
    defaults::render(key, &[("n", &n)])
}

fn reconcile_lines(st: &J, lines: &mut Vec<String>) {
    let Some(J::Arr(results)) = st.get("results") else { return };
    for r in results {
        let mut bits = vec![bit_n("update_human.bit_imported", &num_or0(r.get("imported"))), bit_n("update_human.bit_duplicate", &num_or0(r.get("duplicate")))];
        if truthy(r.get("locked")) {
            bits.push(t("update_human.bit_locked").into());
        }
        if truthy(r.get("lost")) {
            bits.push(bit_n("update_human.bit_lost", &js_member(r, "lost")));
        }
        if truthy(r.get("skipped")) {
            let why = if truthy(r.get("skipReason")) { js_member(r, "skipReason") } else { t("update_human.bit_archived").into() };
            bits.push(defaults::render("update_human.bit_skipped", &[("reason", &why)]));
        } else if truthy(r.get("error")) {
            bits.push(defaults::render("update_human.bit_error", &[("error", &js_member(r, "error"))]));
        }
        lines.push(defaults::render("update_human.reconcile_item", &[("id", &js_member(r, "id")), ("bits", &bits.join(t("update_human.bit_sep")))]));
    }
}

fn heal_lines(st: &J, lines: &mut Vec<String>) {
    let Some(J::Arr(stores)) = st.get("stores") else { return };
    for s in stores {
        let rows = match s.get("rows") {
            Some(J::Arr(a)) => a.iter().map(js_string).collect::<Vec<_>>().join(t("update_human.bit_sep")),
            _ => t("update.undefined_word").to_string(),
        };
        lines.push(defaults::render("update_human.store_item", &[("repoKey", &js_member(s, "repoKey")), ("rows", &rows)]));
    }
}

/// The human text, last line the JSON status: the per-stage detail (the reconcile rows are many) and the changelog first, then the
/// head with the installed/latest/updated/action lines, then the JSON line. A caller that keeps only the tail (`| tail`) still
/// gets the outcome and the action.
fn render_human(rx: &Rx, status: &J, changelog: &str) -> String {
    let action = status.get("action").map(js_string).unwrap_or_default();
    let failed = rx.failed.is_match(&action);
    let updated = matches!(status.get("updated"), Some(J::Bool(true)));
    let shown = |k: &str, none: &str| {
        let v = status.get(k);
        if truthy(v) { v.map_or_else(String::new, js_string) } else { none.to_string() }
    };
    let latest_head = shown("latest", t("update_human.latest_none"));
    let (icon, state) = if failed {
        (t("update_human.icon_failed"), t("update_human.state_failed").to_string())
    } else if updated {
        (t("update_human.icon_updated"), defaults::render("update_human.state_updated", &[("latest", &latest_head)]))
    } else if rx.available.is_match(&action) {
        (t("update_human.icon_updated"), defaults::render("update_human.state_available", &[("latest", &latest_head)]))
    } else {
        (t("update_human.icon_ok"), t("update_human.state_ok").to_string())
    };
    let mut lines: Vec<String> = Vec::new();
    for row in defaults::raw("update_human.stage_lines").as_array().unwrap_or(&[]) {
        let Some(st) = status.get(row.str_field("key")).filter(|s| truthy(Some(s)) && truthy(s.get("attempted"))) else { continue };
        lines.push(format!("{}{}", row.str_field("prefix"), js_member(st, "detail")));
        match row.str_field("more") {
            "reconcile" => reconcile_lines(st, &mut lines),
            "heal" => heal_lines(st, &mut lines),
            _ => {}
        }
    }
    if !changelog.is_empty() {
        lines.push(String::new());
        lines.push(t("update_human.changelog_head").into());
        lines.push(changelog.to_string());
        lines.push(String::new());
    }
    lines.push(defaults::render("update_human.head", &[("icon", &icon), ("state", &state)]));
    lines.push(defaults::render("update_human.installed", &[("value", &shown("installed", t("update_human.unknown")))]));
    lines.push(defaults::render("update_human.latest", &[("value", &shown("latest", t("update_human.unknown")))]));
    let synced = if truthy(status.get("cacheSynced")) { t("update_human.cache_synced") } else { "" };
    lines.push(defaults::render("update_human.updated", &[("value", &updated), ("synced", &synced)]));
    lines.push(defaults::render("update_human.action", &[("value", &action)]));
    lines.push(stringify(status));
    lines.join("\n")
}

// ---- the command ------------------------------------------------------------------------------------------------------------

/// `update [--check] [--post-pull-only]`.
pub fn run(p: &Parsed) -> i32 {
    match go(p) {
        Ok(code) => code,
        Err(e) => {
            warn(&e);
            74
        }
    }
}

fn go(p: &Parsed) -> Result<i32, String> {
    // the install routine (`--from-local`, `--rollback`) is its own module: one routine for every update path
    if super::routine::wanted(p) {
        return Ok(super::routine::run_routine(p));
    }
    let rx = Rx::new()?;
    let env = Env::process();
    let Some(home) = crate::setup::home_dir(&env) else { return Err(t("update_msg.no_home").into()) };
    let home = home.to_string_lossy().into_owned();
    let is_check = p.rest.iter().any(|a| a == t("update.check_flag"));
    let post_pull_only = p.rest.iter().any(|a| a == t("update.post_pull_flag"));
    let paths = resolve_paths(&env, &home);
    if !paths.override_ignored.is_empty() && !post_pull_only {
        out(&format!("{}\n", paths.override_ignored))?;
    }
    if is_check {
        let status = run_check(&rx, &paths, &env);
        let text = render_human(&rx, &status, "");
        // the last line is the JSON status: with --json it also carries what the engine itself runs and where it came from
        let (head, last) = text.rsplit_once('\n').map_or(("", text.as_str()), |(h, l)| (h, l));
        let last = match serde_json::from_str::<serde_json::Value>(last) {
            Ok(mut v) if p.json && v.is_object() => {
                v["engine"] = super::routine::engine_facts();
                v.to_string()
            }
            _ => last.to_string(),
        };
        out(&format!("{}{last}\n", if head.is_empty() { String::new() } else { format!("{head}\n") }))?;
        return Ok(0);
    }
    let core = run_core(&rx, &env, &home, &paths, post_pull_only);
    if !post_pull_only {
        // the owner's run also re-records the plugin root the host runs now (a plugin update moves the folder); anyone else changes nothing
        super::routine::refresh_record_for_owner(p.json);
    }
    let status = assemble(&core);
    if post_pull_only {
        out(&format!("{}\n", stringify(&obj(vec![("status", status)]))))?;
        return Ok(i32::from(core.stop));
    }
    out(&format!("{}\n", render_human(&rx, &status, &core.changelog)))?;
    Ok(i32::from(core.stop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_overlay_preserves_links_and_replaces_destination_links_without_following_them() {
        let lab = crate::testtmp::path(format!("ah-cache-links-{}", std::process::id()));
        let (owner, staging, outside) = (lab.join("owner"), lab.join("staging"), lab.join("outside"));
        for path in [&owner, &staging, &outside] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(outside.join("config.toml"), "outside sentinel").unwrap();
        std::fs::write(owner.join("config.toml"), "owner settings").unwrap();
        std::os::unix::fs::symlink("missing-owner-target", owner.join("local-link.toml")).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("defaults")).unwrap();
        overlay_owner(&owner, &staging.join("defaults"), &staging, &owner).unwrap();
        assert!(!std::fs::symlink_metadata(staging.join("defaults")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(staging.join("defaults/config.toml")).unwrap(), "owner settings");
        assert_eq!(std::fs::read_link(staging.join("defaults/local-link.toml")).unwrap(), PathBuf::from("missing-owner-target"));
        assert_eq!(std::fs::read_to_string(outside.join("config.toml")).unwrap(), "outside sentinel");
        std::os::unix::fs::symlink(outside.join("config.toml"), staging.join("file.toml")).unwrap();
        overlay_owner(&owner.join("config.toml"), &staging.join("file.toml"), &staging, &owner).unwrap();
        assert_eq!(std::fs::read_to_string(staging.join("file.toml")).unwrap(), "owner settings");
        assert_eq!(std::fs::read_to_string(outside.join("config.toml")).unwrap(), "outside sentinel");
        std::os::unix::fs::symlink(&outside, staging.join("redirect")).unwrap();
        assert!(overlay_owner(&owner.join("config.toml"), &staging.join("redirect/config.toml"), &staging, &owner).is_err());
        assert_eq!(std::fs::read_to_string(outside.join("config.toml")).unwrap(), "outside sentinel");
    }

    #[test]
    fn fresh_cache_preserves_unknown_owner_data_and_upgrades_untouched_defaults() {
        let lab = crate::testtmp::path(format!("ah-cache-owner-tree-{}", std::process::id()));
        let (owner, staging) = (lab.join("owner"), lab.join("staging"));
        for dir in [
            owner.join("engine/logic/lib/node_modules"),
            owner.join("engine/defaults"),
            owner.join("engine/defaults.pristine"),
            staging.join("engine/defaults"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for (path, text) in [
            ("local.txt", "owner data"),
            ("engine/logic/lib/node_modules/local.js", "private dependency"),
            ("engine/logic/lib/local.js.bak", "owner backup"),
            ("engine/logic/lib/dropped.js", "dropped release"),
            ("engine/defaults/untouched.toml", "old default"),
            ("engine/defaults.pristine/untouched.toml", "old default"),
            ("engine/defaults/edited.toml", "owner edit"),
        ] {
            std::fs::write(owner.join(path), text).unwrap();
        }
        std::fs::write(staging.join("engine/defaults/untouched.toml"), "new default").unwrap();
        overlay_owner_tree(&owner, &staging).unwrap();
        for (path, text) in [
            ("local.txt", "owner data"),
            ("engine/logic/lib/node_modules/local.js", "private dependency"),
            ("engine/logic/lib/local.js.bak", "owner backup"),
            ("engine/defaults/edited.toml", "owner edit"),
            ("engine/defaults/untouched.toml", "new default"),
        ] {
            assert_eq!(std::fs::read_to_string(staging.join(path)).unwrap(), text);
        }
        assert!(!staging.join("engine/logic/lib/dropped.js").exists());
        assert!(!staging.join("engine/defaults.pristine/untouched.toml").exists());
    }

    #[test]
    fn cache_verification_failure_leaves_previous_tree_and_owner_edits_intact() {
        let lab = crate::testtmp::path(format!("ah-cache-rollback-{}", std::process::id()));
        let (source, cache, home) = (lab.join("source"), lab.join("cache"), lab.join("home"));
        let target = cache.join("0.1.0");
        for dir in [source.join("engine/logic/lib"), target.join("engine/logic/lib"), target.join("engine/defaults"), home.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(source.join("engine/logic/lib/new.js"), "new release").unwrap();
        std::fs::write(target.join("engine/logic/lib/dropped.js"), "previous release").unwrap();
        std::fs::write(target.join("engine/defaults/owner.toml"), "owner edit").unwrap();
        let paths = Paths {
            marketplace: String::new(),
            override_ignored: String::new(),
            cache_root: cache.display().to_string(),
            installed_json: String::new(),
            settings_json: String::new(),
            plugin_json: String::new(),
            loaded_plugin_json: String::new(),
            changelog: String::new(),
            plugin_src: source.display().to_string(),
        };
        // This unit-test binary rejects the doctor's arguments, exercising the failed-candidate path before publication.
        let result = sync_cache(&paths, Some("0.1.0"), home.to_str().unwrap());
        assert!(result.is_err(), "{result:?}");
        assert_eq!(std::fs::read_to_string(target.join("engine/logic/lib/dropped.js")).unwrap(), "previous release");
        assert_eq!(std::fs::read_to_string(target.join("engine/defaults/owner.toml")).unwrap(), "owner edit");
        assert!(!target.join("engine/logic/lib/new.js").exists());
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "unpublished staging tree was retired");
    }

    /// #216: the registry version is the ENABLED install's, not the `anti-hall@anti-hall` pin's. A scratch home only.
    #[test]
    fn the_registered_version_is_the_enabled_installs() {
        let dir = crate::testtmp::path(format!("ah-update-enabled-{}", std::process::id()));
        let plugins = dir.join(".claude/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let reg = plugins.join("installed_plugins.json");
        let settings = dir.join(".claude/settings.json");
        std::fs::write(
            &reg,
            r#"{"version":2,"plugins":{"anti-hall@anti-hall":[{"scope":"user","version":"0.300.2"}],"anti-hall@anti-hall-engine-live":[{"scope":"user","version":"0.300.1"}]}}"#,
        )
        .unwrap();
        std::fs::write(&settings, r#"{"enabledPlugins":{"anti-hall@anti-hall":false,"anti-hall@anti-hall-engine-live":true}}"#).unwrap();
        let rx = Rx::new().unwrap();
        let (r, s) = (reg.to_string_lossy().into_owned(), settings.to_string_lossy().into_owned());
        assert_eq!(version_from_installed_json(&rx, &r, &s, None).as_deref(), Some("0.300.1"));
        std::fs::write(&settings, r#"{"enabledPlugins":{}}"#).unwrap();
        assert_eq!(version_from_installed_json(&rx, &r, &s, None).as_deref(), Some("0.300.2"), "none enabled -> the pin");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// downstream 2026-10-22: ~70 reconcile rows printed AFTER the summary and the changelog, so `| tail` lost the outcome and the action.
    /// The tail is the outcome: details, changelog, then the head and action, then the JSON status line last.
    #[test]
    fn the_outcome_and_the_action_print_after_the_stage_rows_and_the_json_is_last() {
        let rx = Rx::new().unwrap();
        let rows: Vec<String> = (0..70).map(|i| format!(r#"{{"id":"ws{i}","imported":0,"duplicate":0}}"#)).collect();
        let raw = format!(
            r#"{{"installed":"0.1.0","latest":"0.2.0","updated":true,"cacheSynced":true,"action":"reload now","reconcile":{{"attempted":true,"detail":"70 workspaces","results":[{}]}}}}"#,
            rows.join(",")
        );
        let status = json::parse(&raw, 64).ok().unwrap();
        let text = render_human(&rx, &status, "## 0.2.0\n- a thing");
        let lines: Vec<&str> = text.lines().collect();
        let at = |needle: &str| lines.iter().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("no line with {needle:?}"));
        assert!(at("ws69") < at("## 0.2.0"), "the reconcile rows come before the changelog");
        assert!(at("## 0.2.0") < at("anti-hall · update"), "the changelog comes before the summary");
        assert!(at("anti-hall · update") < at("reload now"), "the head precedes the action");
        assert_eq!(lines.last().copied(), Some(stringify(&status).as_str()), "the JSON status line is last");
        assert!(lines.len() - 1 - at("reload now") <= 1, "nothing but the JSON line follows the action");
    }

    /// #1289: the scheduled client check re-registers only when engine.autoUpdate is an allowed value, engine.autoUpdateClient is not
    /// off and the source marketplace is newer than the registry; a dry run or --no-plugin registers nothing; a malformed version is
    /// not due. A scratch home only; the registration is a stub.
    #[test]
    fn the_client_check_is_due_only_when_on_and_the_source_is_newer() {
        let home = crate::testtmp::path(format!("ah-client-auto-{}", std::process::id()));
        let market = home.join(".claude/plugins/marketplaces/m");
        let src = market.join("plugins/anti-hall/.claude-plugin");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        std::fs::write(src.join("plugin.json"), r#"{"version":"0.310.0"}"#).unwrap();
        let reg = |v: &str| {
            std::fs::write(
                home.join(".claude/plugins/installed_plugins.json"),
                format!(r#"{{"version":2,"plugins":{{"anti-hall@m":[{{"scope":"user","version":"{v}"}}]}}}}"#),
            )
            .unwrap()
        };
        reg("0.300.1");
        std::fs::write(home.join(".claude/settings.json"), r#"{"enabledPlugins":{"anti-hall@m":true}}"#).unwrap();
        // a `directory` marketplace: its own tree is the source
        std::fs::write(
            home.join(".claude/plugins/known_marketplaces.json"),
            format!(r#"{{"m":{{"source":{{"source":"directory","path":"{}"}}}}}}"#, market.display()),
        )
        .unwrap();
        let env = Env::from_pairs([(defaults::text("env.update_marketplace_dir"), market.display().to_string())]);
        let h = home.to_string_lossy().into_owned();
        let rx = Rx::new().unwrap();
        let set = |body: &str| std::fs::write(home.join(".anti-hall/settings.json"), body).unwrap();
        let none: Vec<String> = Vec::new();
        let seen = std::cell::RefCell::new(Vec::new());
        let reg_fn = |k: &str, i: &str, l: &str| {
            seen.borrow_mut().push((k.to_string(), i.to_string(), l.to_string()));
            (true, "stub".to_string())
        };
        let stamp = home.join(".anti-hall/client-checked");
        // each call is its own day unless a test says otherwise
        let go = |a: &[String]| {
            std::fs::remove_file(&stamp).ok();
            client_run(&rx, &env, &h, a, &stamp, 1_000_000, &reg_fn)
        };
        set(r#"{"engine":{"autoUpdate":"off"}}"#);
        assert_eq!(go(&none), ClientStep::Off, "autoUpdate off");
        set("{}");
        assert_eq!(go(&none), ClientStep::Off, "autoUpdate unset");
        set(r#"{"engine":{"autoUpdate":"nonsense"}}"#);
        assert_eq!(go(&none), ClientStep::Off, "not an allowed value");
        set(r#"{"engine":{"autoUpdate":"stable","autoUpdateClient":false}}"#);
        assert_eq!(go(&none), ClientStep::Off, "client toggle off");
        assert!(seen.borrow().is_empty());
        for on in ["stable", "dev", "true", "on"] {
            set(&format!(r#"{{"engine":{{"autoUpdate":"{on}"}}}}"#));
            assert!(matches!(go(&none), ClientStep::Done(..)), "allowed value {on}");
        }
        set(r#"{"engine":{"autoUpdate":"stable"}}"#);
        seen.borrow_mut().clear();
        let ClientStep::Done(report, true) = go(&none) else { panic!("source newer: due") };
        assert_eq!(seen.borrow().as_slice(), [("anti-hall@m".to_string(), "0.300.1".to_string(), "0.310.0".to_string())]);
        assert!(report.contains("0.300.1") && report.contains("0.310.0") && report.contains("Restart"), "{report}");
        seen.borrow_mut().clear();
        for flag in ["--dry-run", "--no-plugin"] {
            assert_eq!(go(&["--auto".to_string(), flag.to_string()]), ClientStep::Skipped, "{flag}");
        }
        assert!(seen.borrow().is_empty(), "a dry run or --no-plugin registers nothing");
        reg("not-a-version");
        assert_eq!(go(&none), ClientStep::NotDue, "a malformed registry version");
        reg("0.300.1");
        std::fs::write(src.join("plugin.json"), r#"{"version":"garbage"}"#).unwrap();
        assert_eq!(go(&none), ClientStep::NotDue, "a malformed source version");
        std::fs::write(src.join("plugin.json"), r#"{"version":"0.300.1"}"#).unwrap();
        assert_eq!(go(&none), ClientStep::NotDue, "equal versions");
        // the daily limit: a second check inside updater.auto_interval_s does nothing, the stamp is written once the check ran
        std::fs::write(src.join("plugin.json"), r#"{"version":"0.310.0"}"#).unwrap();
        std::fs::remove_file(&stamp).ok();
        assert!(matches!(client_run(&rx, &env, &h, &none, &stamp, 1_000_000, &reg_fn), ClientStep::Done(..)));
        assert_eq!(client_run(&rx, &env, &h, &none, &stamp, 1_000_060, &reg_fn), ClientStep::NotDue, "inside the interval");
        let later = 1_000_000 + defaults::num("updater.auto_interval_s");
        assert!(matches!(client_run(&rx, &env, &h, &none, &stamp, later, &reg_fn), ClientStep::Done(..)), "after the interval");
        // a dry run never writes the stamp (and never looks up a version)
        std::fs::remove_file(&stamp).ok();
        assert_eq!(client_run(&rx, &env, &h, &["--dry-run".to_string()], &stamp, 1_000_000, &reg_fn), ClientStep::Skipped);
        assert!(!stamp.exists(), "a skipped run leaves no stamp");
        std::fs::remove_dir_all(&home).ok();
    }

    /// #1289: a git marketplace's source version is the REMOTE branch's, not the (possibly stale) clone's own file.
    #[test]
    fn the_client_check_reads_a_git_marketplaces_remote_branch() {
        let home = crate::testtmp::path(format!("ah-client-git-{}", std::process::id()));
        let (origin, market) = (home.join("origin"), home.join(".claude/plugins/marketplaces/m"));
        std::fs::create_dir_all(&origin).unwrap();
        let git = |dir: &Path, a: &[&str]| {
            let o = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
                .args(a)
                .output()
                .unwrap();
            assert!(o.status.success(), "git {a:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        let manifest = |dir: &Path, v: &str| {
            let d = dir.join("plugins/anti-hall/.claude-plugin");
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("plugin.json"), format!(r#"{{"version":"{v}"}}"#)).unwrap();
        };
        git(&origin, &["init", "-q", "-b", "main"]);
        manifest(&origin, "0.300.1");
        git(&origin, &["add", "-A"]);
        git(&origin, &["commit", "-q", "-m", "a"]);
        std::fs::create_dir_all(market.parent().unwrap()).unwrap();
        git(&home, &["clone", "-q", origin.to_str().unwrap(), market.to_str().unwrap()]);
        manifest(&origin, "0.310.0"); // the remote moves on; the clone on disk stays at 0.300.1
        git(&origin, &["commit", "-q", "-a", "-m", "b"]);
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        std::fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            r#"{"version":2,"plugins":{"anti-hall@m":[{"scope":"user","version":"0.300.1"}]}}"#,
        )
        .unwrap();
        std::fs::write(home.join(".claude/settings.json"), r#"{"enabledPlugins":{"anti-hall@m":true}}"#).unwrap();
        std::fs::write(home.join(".anti-hall/settings.json"), r#"{"engine":{"autoUpdate":"stable"}}"#).unwrap();
        let env = Env::from_pairs([(defaults::text("env.update_marketplace_dir"), market.display().to_string())]);
        let rx = Rx::new().unwrap();
        let due = client_due(&rx, &env, &home.to_string_lossy());
        assert_eq!(due.map(|d| (d.1, d.2)), Some(("0.300.1".to_string(), "0.310.0".to_string())), "the remote branch is the source");
        std::fs::remove_dir_all(&home).ok();
    }
}
