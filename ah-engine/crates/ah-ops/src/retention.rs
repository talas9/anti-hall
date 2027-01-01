//! File retention (`retention.files`), run by `ah-engine maintain` before the database work, plus the one retention report.
//!
//! A rule names a folder, patterns, an age limit and a size limit. Only the folder's direct entries are looked at;
//! symlinks are skipped and never followed; a name in `retention.protected_names` (and, whatever that says, `anti-hall-*`),
//! an entry that holds `.git`, the state directory or the daemon socket, one that a process has open
//! (`retention.open_probe_args`) or that changed within `retention.fresh_s` stays, and each is looked at again right before
//! it is removed. The backups folder is never a rule's folder or one of its entries, and a `backup.pre_restore_prefix`
//! name stays anywhere. A rule that is incomplete or reaches outside its root is skipped. `retention.mode` decides between
//! listing and removing; the selection is the same in both.
use crate::defaults;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Instant, SystemTime};

/// The directories the rules' `root` words stand for.
pub struct Roots {
    /// The anti-hall directory in the home; `None` without a home.
    pub base: Option<PathBuf>,
    /// The engine state directory.
    pub state: PathBuf,
    /// The temp directory.
    pub tmp: PathBuf,
}

/// The name no file rule removes whatever the settings say: it holds undelivered messages and the fallback socket directory.
const ALWAYS_PROTECTED: &str = "anti-hall-*";

/// A folder holding an entry of this name is version-controlled work and stays.
const VCS_MARK: &str = ".git";

/// One file rule. Every field is required and no other is accepted: a rule that says less than this is not run.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    name: String,
    root: String,
    dir: String,
    unit: String,
    patterns: Vec<String>,
    max_age_s: u64,
    max_bytes: u64,
}

struct Unit {
    path: PathBuf,
    name: String,
    age_s: u64,
    bytes: u64,
    keep: bool,
    folder: bool,
    changed: SystemTime,
    id: (u64, u64),
}

/// A rule as given (its name) and, when it is sound, what it says and what it found.
type Found = (String, Option<(Rule, Vec<Unit>)>);

/// `name` against a pattern: `*` stands for any text, `#` for one or more digits, `?` for one letter or digit.
fn matches(pattern: &str, name: &str) -> bool {
    glob(pattern.as_bytes(), name.as_bytes())
}

fn glob(pattern: &[u8], name: &[u8]) -> bool {
    let Some((&c, rest)) = pattern.split_first() else { return name.is_empty() };
    match c {
        b'*' => (0..=name.len()).any(|i| glob(rest, &name[i..])),
        b'#' => (0..name.iter().take_while(|b| b.is_ascii_digit()).count()).any(|i| glob(rest, &name[i + 1..])),
        b'?' => name.split_first().is_some_and(|(b, tail)| b.is_ascii_alphanumeric() && glob(rest, tail)),
        _ => name.split_first().is_some_and(|(b, tail)| *b == c && glob(rest, tail)),
    }
}

/// True when no rule may remove `name`: the built-in name, or one of the shipped or owner's `listed` patterns.
fn protected(name: &str, listed: &[&str]) -> bool {
    let kept = [defaults::shipped("backup.pre_restore_prefix").as_str().unwrap_or_default(), defaults::text("backup.pre_restore_prefix")];
    matches(ALWAYS_PROTECTED, name) || kept.iter().any(|p| name.starts_with(p)) || listed.iter().any(|p| matches(p, name))
}

/// Device and inode of what `path` leads to, symlinks followed: the same folder under any spelling.
fn target(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// The backups folder, as named in the state directory and as it resolves.
fn backup_folders(roots: &Roots) -> [PathBuf; 2] {
    let state = roots.state.canonicalize().unwrap_or_else(|_| roots.state.clone());
    let named = state.join(defaults::text("files.backups_dir"));
    let real = named.canonicalize().unwrap_or_else(|_| named.clone());
    [named, real]
}

/// True when `folder` is the backups folder or inside it.
fn in_backups(folder: &Path, roots: &Roots) -> bool {
    let backups = backup_folders(roots);
    let held = target(&backups[1]);
    folder.ancestors().any(|a| backups.iter().any(|b| a == b) || (held.is_some() && target(a) == held))
}

struct Measured {
    newest: SystemTime,
    bytes: u64,
    vcs: bool,
}

/// Newest change, total size and version-control mark of `path`, symlinks not followed; `None` when any part cannot be read
/// or time is up.
fn measure(path: &Path, deadline: Instant) -> Option<Measured> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mut m = Measured { newest: meta.modified().ok()?, bytes: 0, vcs: false };
    if !meta.is_dir() {
        m.bytes = if meta.is_file() { meta.len() } else { 0 };
        return Some(m);
    }
    for entry in std::fs::read_dir(path).ok()? {
        if Instant::now() >= deadline {
            return None;
        }
        let entry = entry.ok()?;
        let inner = measure(&entry.path(), deadline)?;
        m.newest = m.newest.max(inner.newest);
        m.bytes = m.bytes.saturating_add(inner.bytes);
        m.vcs |= inner.vcs || entry.file_name() == VCS_MARK;
    }
    Some(m)
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// True when the unit is still the entry that was measured: same kind, same file, unchanged, and no work inside.
fn unchanged(unit: &Unit, deadline: Instant) -> bool {
    let kind = std::fs::symlink_metadata(&unit.path).map(|m| if unit.folder { m.is_dir() } else { m.is_file() });
    kind.is_ok_and(|same| same)
        && identity(&unit.path) == Some(unit.id)
        && measure(&unit.path, deadline).is_some_and(|m| !m.vcs && m.newest == unit.changed && m.bytes == unit.bytes)
}

/// The folder a rule names, or `None` when the rule may not run: an unknown root or unit, a `dir` that is not plain names
/// under its root, a folder that is or is inside the backups folder, or a pattern aimed at a root itself whose literal
/// start is shorter than `retention.root_prefix_min_chars`. A folder that is absent or is a symlink is `None`
/// inside the `Some`: the rule is sound and has nothing to look at.
fn folder_of(rule: &Rule, roots: &Roots) -> Option<Option<PathBuf>> {
    let root = match rule.root.as_str() {
        "base" => roots.base.clone(),
        "state" => Some(roots.state.clone()),
        "tmp" => Some(roots.tmp.clone()),
        _ => return None,
    };
    let dir = Path::new(&rule.dir);
    if !matches!(rule.unit.as_str(), "file" | "dir") || !(rule.dir.is_empty() || dir.components().all(|c| matches!(c, Component::Normal(_)))) {
        return None;
    }
    let least = defaults::num("retention.root_prefix_min_chars") as usize;
    let bare = |p: &String| p.contains('/') || p.find(['*', '?', '#']).is_some_and(|at| p[..at].chars().count() < least);
    let Some(root) = root.and_then(|r| r.canonicalize().ok()) else { return Some(None) };
    let folder = if rule.dir.is_empty() { root.clone() } else { root.join(dir) };
    let all_roots = [roots.base.as_ref(), Some(&roots.state), Some(&roots.tmp)];
    let at_a_root = all_roots.into_iter().flatten().any(|r| r.canonicalize().is_ok_and(|r| r == folder));
    if in_backups(&folder, roots) || (at_a_root && rule.patterns.iter().any(bare)) {
        return None;
    }
    Some(folder.canonicalize().is_ok_and(|c| c == folder && c.starts_with(&root)).then_some(folder))
}

/// The entries of the rule's `folder` that it may look at.
fn units(rule: &Rule, folder: &Path, roots: &Roots, now: SystemTime, deadline: Instant) -> Vec<Unit> {
    let state = roots.state.canonicalize().unwrap_or_else(|_| roots.state.clone());
    let socket = crate::paths::socket_in(&roots.state);
    let backups = backup_folders(roots);
    let listed = defaults::list("retention.protected_names");
    let fresh = defaults::num("retention.fresh_s");
    let folders = rule.unit == "dir";
    let mut out = vec![];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !rule.patterns.iter().any(|p| matches(p, &name)) || protected(&name, &listed) {
            continue;
        }
        let Ok(kind) = entry.file_type() else { continue }; // does not follow a symlink
        if !(if folders { kind.is_dir() } else { kind.is_file() }) {
            continue;
        }
        let path = entry.path();
        if state.starts_with(&path) || socket.starts_with(&path) || socket.starts_with(roots.tmp.join(&name)) {
            continue;
        }
        let Some(id) = identity(&path) else { continue };
        // the backups folder and every folder that holds it
        if backups.iter().any(|b| b.starts_with(&path)) || backups[1].ancestors().any(|a| target(a) == Some(id)) {
            continue;
        }
        let Some(m) = measure(&path, deadline) else { continue };
        if m.vcs {
            continue;
        }
        let age_s = now.duration_since(m.newest).map_or(0, |d| d.as_secs());
        out.push(Unit { path, name, age_s, bytes: m.bytes, keep: age_s < fresh, folder: folders, changed: m.newest, id });
    }
    out
}

/// The units a rule removes: those past its age, then the oldest of the rest until the folder fits its size.
fn select(rule: &Rule, mut all: Vec<Unit>) -> Vec<Unit> {
    all.sort_by(|a, b| b.age_s.cmp(&a.age_s).then_with(|| a.name.cmp(&b.name)));
    let mut total: u64 = all.iter().map(|u| u.bytes).sum();
    let mut picked = vec![];
    for unit in all {
        let too_old = rule.max_age_s > 0 && unit.age_s >= rule.max_age_s;
        let too_big = rule.max_bytes > 0 && total > rule.max_bytes;
        if !unit.keep && (too_old || too_big) {
            total = total.saturating_sub(unit.bytes);
            picked.push(unit);
        }
    }
    picked
}

/// The paths the user's processes have open, or `None` when the listing cannot be trusted to be whole.
pub fn open_paths() -> Option<HashSet<PathBuf>> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() }.to_string();
    let args: Vec<String> = defaults::list("retention.open_probe_args").iter().map(|a| a.replace("{uid}", &uid)).collect();
    let program = defaults::list("retention.open_probe_programs").into_iter().find(|p| Path::new(p).is_file())?;
    let argv: Vec<&str> = std::iter::once(program).chain(args.iter().map(String::as_str)).collect();
    open_paths_from(&argv)
}

/// [`open_paths`] for one command: a failed, killed or cut listing, or an empty one, is `None`.
fn open_paths_from(argv: &[&str]) -> Option<HashSet<PathBuf>> {
    let (timeout, poll) = (defaults::millis("retention.open_probe_timeout_ms"), defaults::millis("daemon.lock_poll_ms"));
    let out = crate::agents::procs::listing(argv, "retention_open_probe", timeout, poll)?;
    let found: HashSet<PathBuf> =
        String::from_utf8_lossy(&out).lines().filter_map(|l| l.strip_prefix('n')).filter(|p| p.starts_with('/')).map(PathBuf::from).collect();
    (!found.is_empty()).then_some(found)
}

/// Run every file rule of `retention.files`. Returns one report line per rule, whether the open-file check worked and
/// whether time ran out.
pub fn file_rules(roots: &Roots, apply: bool, open: impl FnOnce() -> Option<HashSet<PathBuf>>) -> (Vec<Value>, bool, bool) {
    run_rules(&defaults::raw("retention.files").to_json(), roots, apply, open)
}

/// [`file_rules`] over the rule list `rules`. A rule that is not complete and sound is reported as skipped.
fn run_rules(rules: &Value, roots: &Roots, apply: bool, open: impl FnOnce() -> Option<HashSet<PathBuf>>) -> (Vec<Value>, bool, bool) {
    let deadline = Instant::now() + defaults::secs("retention.time_budget_s");
    let now = SystemTime::now();
    let mut found: Vec<Found> = vec![];
    for raw in rules.as_array().map(Vec::as_slice).unwrap_or_default() {
        let name = raw["name"].as_str().unwrap_or_default().to_string();
        let sound = Rule::deserialize(raw).ok().and_then(|rule| {
            let all = folder_of(&rule, roots)?.map(|f| units(&rule, &f, roots, now, deadline)).unwrap_or_default();
            Some((rule, all))
        });
        found.push((name, sound));
    }
    let open = open();
    for unit in found.iter_mut().filter_map(|f| f.1.as_mut()).flat_map(|f| f.1.iter_mut()) {
        unit.keep |= open.as_ref().is_none_or(|o| o.iter().any(|p| p.starts_with(&unit.path)));
    }
    let max_names = defaults::num("retention.report_max_names") as usize;
    let lines = found
        .into_iter()
        .map(|(given, sound)| {
            let Some((rule, all)) = sound else {
                let mut line = crate::maintain::rule_report(&given, 0, 0, apply);
                line["skipped"] = json!("invalid_rule");
                return line;
            };
            let (mut count, mut bytes, mut names) = (0usize, 0u64, vec![]);
            let rule_name = rule.name.clone();
            for unit in select(&rule, all) {
                if apply {
                    if Instant::now() >= deadline {
                        break;
                    }
                    // the listing and the measuring are older than this removal: look again
                    if !unchanged(&unit, deadline) {
                        continue;
                    }
                    let gone = if unit.folder { std::fs::remove_dir_all(&unit.path) } else { std::fs::remove_file(&unit.path) };
                    if let Err(e) = gone {
                        crate::health::log_event("retention", "file_kept", &e.to_string());
                        continue;
                    }
                }
                count += 1;
                bytes = bytes.saturating_add(unit.bytes);
                if names.len() < max_names {
                    names.push(unit.name);
                }
            }
            let mut line = crate::maintain::rule_report(&rule_name, count, bytes, apply);
            line["names"] = json!(names);
            line
        })
        .collect();
    (lines, open.is_some(), Instant::now() >= deadline)
}

/// The retention step around one `maintain` run. The old backup copies and the file rules go first: they free space, and
/// a database step that fails on a full disk or is stopped for running long must not take them with it. Then `database`
/// runs. The report of all of it is written to `retention.report_file` in the state directory `dir` and added to the
/// database report as `retention`; a database error is still returned.
pub fn run(dir: &Path, database: impl FnOnce() -> Result<Value, String>) -> Result<Value, String> {
    let (apply, note) = crate::maintain::mode();
    let home = defaults::env_var("home").filter(|h| !h.is_empty());
    let roots = Roots { base: home.map(|h| Path::new(&h).join(defaults::text("paths.base_dir"))), state: dir.to_path_buf(), tmp: std::env::temp_dir() };
    around(dir, &roots, apply, note, open_paths, database)
}

fn around(
    dir: &Path,
    roots: &Roots,
    apply: bool,
    note: Option<String>,
    open: impl FnOnce() -> Option<HashSet<PathBuf>>,
    database: impl FnOnce() -> Result<Value, String>,
) -> Result<Value, String> {
    let mut lines = vec![crate::backup::prune_copies(dir, apply)];
    let (files, open_checked, partial) = file_rules(roots, apply, open);
    lines.extend(files);
    let done = database();
    if let Ok(limits) = done.as_ref().map(|r| &r["limits"]) {
        lines.splice(0..0, limits.as_array().cloned().unwrap_or_default());
    }
    let sum = |k: &str| lines.iter().filter_map(|l| l[k].as_u64()).sum::<u64>();
    let mut report = json!({
        "mode": if apply { "apply" } else { "list" },
        "totals": {"count": sum("count"), "bytes": sum("bytes"), "action": crate::maintain::action(apply)},
        "open_files_checked": open_checked,
        "time_budget_reached": partial,
        "rules": lines,
        "ts_ms": crate::health::now_ms(),
    });
    if let Some(note) = note {
        report["mode_note"] = json!(note);
    }
    if let Err(e) = &done {
        report["database_error"] = json!(e);
    }
    if let Err(e) = crate::atomic::write(dir.join(defaults::text("retention.report_file")), report.to_string()) {
        crate::health::log_event("retention", "report_failed", &e.to_string());
    }
    done.map(|mut all| {
        all["retention"] = report;
        all
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const DAY: u64 = 86_400;

    fn file(path: &Path, bytes: u64, age_s: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let f = std::fs::File::create(path).unwrap();
        f.set_len(bytes).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_s)).unwrap();
    }

    fn folder(path: &Path, age_s: u64) {
        file(&path.join("inner"), 10, age_s);
        std::fs::File::open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age_s)).unwrap();
    }

    fn roots(name: &str) -> (Roots, PathBuf) {
        let top = crate::testtmp::path(format!("ah-ret-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&top).ok();
        std::fs::create_dir_all(&top).unwrap();
        let top = top.canonicalize().unwrap();
        let r = Roots { base: Some(top.join("base")), state: top.join("state"), tmp: top.join("tmp") };
        for d in [r.base.as_ref().unwrap(), &r.state, &r.tmp] {
            std::fs::create_dir_all(d).unwrap();
        }
        (r, top)
    }

    fn named(lines: &[Value], rule: &str) -> Vec<String> {
        let line = lines.iter().find(|l| l["rule"] == rule).unwrap();
        let mut v: Vec<String> = line["names"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();
        v.sort();
        v
    }

    fn nothing_open() -> Option<HashSet<PathBuf>> {
        Some(HashSet::new())
    }

    #[test]
    fn list_mode_removes_nothing_and_apply_removes_exactly_what_was_listed() {
        let (r, top) = roots("apply");
        let wal = r.base.as_ref().unwrap().join("devswarm/wal/archive");
        let old = [wal.join("old.wal"), r.state.join("mem/leak-1.json"), r.tmp.join("ah-tasks-old")];
        file(&old[0], 10, 40 * DAY);
        file(&old[1], 10, 20 * DAY);
        folder(&old[2], 2 * DAY);
        let kept = [
            wal.join("new.wal"),
            r.state.join("mem/other.json"),           // no pattern
            r.tmp.join("ah-tasks-new/inner"),         // too young
            r.tmp.join("anti-hall-501/inner"),        // protected
            r.tmp.join("someone-else/inner"),         // no pattern
            r.base.as_ref().unwrap().join("outside"), // outside every rule
            top.join("target/precious"),
        ];
        file(&kept[0], 10, DAY);
        file(&kept[1], 10, 90 * DAY);
        for p in &kept[2..] {
            file(p, 10, if p.ends_with("ah-tasks-new/inner") { 7200 } else { 90 * DAY });
        }
        // symlinks: a matching name that points out of the folder, and one inside a folder that goes
        let links = [r.tmp.join("ah-tasks-link"), wal.join("link.wal")];
        std::os::unix::fs::symlink(top.join("target"), &links[0]).unwrap();
        std::os::unix::fs::symlink(top.join("target/precious"), &links[1]).unwrap();
        std::os::unix::fs::symlink(top.join("target"), old[2].join("way-out")).unwrap();
        std::fs::File::open(&old[2]).unwrap().set_modified(SystemTime::now() - Duration::from_secs(2 * DAY)).unwrap();
        // the link's own change time counts as content: age the walk by the newest entry
        let now_fresh = defaults::num("retention.fresh_s");
        assert!(now_fresh < DAY);

        let (listed, checked, partial) = file_rules(&r, false, nothing_open);
        assert!(checked && !partial);
        assert!(old.iter().chain(&kept).all(|p| p.exists()), "list mode removes nothing");
        assert_eq!(named(&listed, "devswarm_wal_archive"), ["old.wal"]);
        assert_eq!(named(&listed, "memory_leak_reports"), ["leak-1.json"]);
        let (applied, ..) = file_rules(&r, true, nothing_open);
        for rule in ["devswarm_wal_archive", "memory_leak_reports", "temp_folders"] {
            assert_eq!(named(&applied, rule), named(&listed, rule), "{rule}");
        }
        assert!(!old[0].exists() && !old[1].exists());
        assert!(kept.iter().all(|p| p.exists()), "{applied:?}");
        assert!(links.iter().all(|l| std::fs::symlink_metadata(l).is_ok()), "symlinks stay");
    }

    #[test]
    fn an_old_temp_folder_goes_and_an_open_or_unchecked_one_stays() {
        let (r, _) = roots("open");
        let unit = r.tmp.join("ah-tasks-x");
        folder(&unit, 2 * DAY);
        let held = || Some(HashSet::from([unit.join("inner")]));
        assert_eq!(file_rules(&r, true, held).0[2]["count"], 0, "open");
        assert_eq!(file_rules(&r, true, || None).0[2]["count"], 0, "no open-file check, no removal");
        assert!(unit.exists());
        assert_eq!(file_rules(&r, true, nothing_open).0[2]["count"], 1);
        assert!(!unit.exists());
    }

    #[test]
    fn the_size_limit_takes_the_oldest_first_and_never_a_fresh_file() {
        let (r, _) = roots("size");
        let mem = r.state.join("mem");
        file(&mem.join("leak-a.json"), 15 << 20, 3 * DAY);
        file(&mem.join("leak-b.json"), 15 << 20, 2 * DAY);
        file(&mem.join("leak-c.json"), 30 << 20, 0);
        let (lines, ..) = file_rules(&r, true, nothing_open);
        assert_eq!(named(&lines, "memory_leak_reports"), ["leak-a.json", "leak-b.json"]);
        assert!(mem.join("leak-c.json").exists());
    }

    #[test]
    fn a_rule_folder_that_is_a_symlink_is_not_read() {
        let (r, top) = roots("linked");
        file(&top.join("elsewhere/leak-1.json"), 10, 90 * DAY);
        std::os::unix::fs::symlink(top.join("elsewhere"), r.state.join("mem")).unwrap();
        file_rules(&r, true, nothing_open);
        assert!(top.join("elsewhere/leak-1.json").exists());
    }

    #[test]
    fn the_real_probe_sees_an_open_file() {
        let (r, _) = roots("probe");
        let p = r.tmp.join("held");
        let _f = std::fs::File::create(&p).unwrap();
        assert!(open_paths().expect("a probe program").contains(&p));
    }

    #[test]
    fn patterns_and_the_shipped_rules_never_reach_protected_names() {
        assert!(matches("leak-*.json", "leak-1.json") && !matches("leak-*.json", "leak-1.txt") && matches("*", "x"));
        assert!(matches("ah-tasks-*", "ah-tasks-Ab1") && !matches("ah-tasks-*", "ah-task") && !matches("a", "ab"));
        for rule in defaults::raw("retention.files").to_json().as_array().unwrap() {
            let rule = Rule::deserialize(rule).unwrap();
            assert!(rule.unit == "file" || !rule.patterns.iter().any(|p| matches(p, "anti-hall-501")), "{}", rule.name);
        }
    }

    fn old_file(path: &Path) {
        file(path, 10, 90 * DAY);
    }

    #[test]
    fn a_rule_that_is_incomplete_or_leaves_its_root_removes_nothing() {
        let (r, top) = roots("bad");
        let victims = [
            r.base.as_ref().unwrap().join("victim"),
            r.base.as_ref().unwrap().join("sub/victim"),
            r.state.join("victim"),
            r.tmp.join("victim"),
            top.join("victim"),
        ];
        victims.iter().for_each(|v| old_file(v));
        let good = json!({"name": "r", "root": "base", "dir": "sub", "unit": "file", "patterns": ["*"], "max_age_s": 60, "max_bytes": 0});
        let with = |key: &str, value: Value| {
            let mut r = good.clone();
            r[key] = value;
            r
        };
        let without = |key: &str| {
            let mut r = good.clone();
            r.as_object_mut().unwrap().remove(key);
            r
        };
        let mut bad: Vec<Value> = ["name", "root", "dir", "unit", "patterns", "max_age_s", "max_bytes"].iter().map(|k| without(k)).collect();
        bad.extend([
            with("dir", json!("/")),
            with("dir", json!(top.to_str().unwrap())),
            with("dir", json!("..")),
            with("dir", json!("sub/..")),
            with("dir", json!(".")),
            with("dir", json!("")), // a bare `*` at the root itself
            with("root", json!("home")),
            with("unit", json!("tree")),
            {
                let mut r = with("patterns", json!(["**"]));
                r["dir"] = json!("");
                r
            },
            with("max_age_s", json!(-1)),
            with("extra", json!(1)),
        ]);
        let mut state_as_folder = with("dir", json!("../state"));
        state_as_folder["root"] = json!("tmp");
        bad.push(state_as_folder);
        let (lines, ..) = run_rules(&Value::Array(bad.clone()), &r, true, nothing_open);
        assert_eq!(lines.len(), bad.len());
        assert!(lines.iter().all(|l| l["skipped"] == "invalid_rule" && l["count"] == 0), "{lines:?}");
        assert!(victims.iter().all(|v| v.exists()));
        let (lines, ..) = run_rules(&json!([good]), &r, true, nothing_open);
        assert_eq!(named(&lines, "r"), ["victim"], "the sound rule does run");
        assert!(!victims[1].exists() && victims[0].exists());
    }

    #[test]
    fn a_failed_killed_or_cut_listing_is_no_listing() {
        let sh = |script: &str| open_paths_from(&["/bin/sh", "-c", script]);
        assert!(sh("printf 'n/x\\n'").is_some());
        assert_eq!(sh("printf 'n/x\\n'; exit 1"), None, "failed");
        assert_eq!(sh("printf 'n/x\\n'; kill -9 $$"), None, "killed");
        let past_cap = defaults::num("mem.proc_output_max_bytes") + 1;
        assert_eq!(sh(&format!("printf 'n/x\\n'; head -c {past_cap} /dev/zero")), None, "cut");
        assert_eq!(open_paths_from(&["/nonexistent/lsof"]), None);
    }

    #[test]
    fn what_changes_after_it_was_measured_stays() {
        let (r, _) = roots("changed");
        let mem = r.state.join("mem");
        let written = mem.join("leak-written.json");
        let replaced = mem.join("leak-replaced.json");
        old_file(&written);
        old_file(&replaced);
        let grown = r.tmp.join("ah-tasks-grown");
        let cloned = r.tmp.join("ah-tasks-cloned");
        folder(&grown, 2 * DAY);
        folder(&cloned, 2 * DAY);
        let (lines, ..) = file_rules(&r, true, || {
            file(&written, 20, 0);
            std::fs::remove_file(&replaced).unwrap();
            old_file(&replaced);
            file(&grown.join("new"), 1, 0);
            std::fs::create_dir_all(cloned.join(".git")).unwrap();
            nothing_open()
        });
        assert!(written.exists() && replaced.exists() && grown.exists() && cloned.exists(), "{lines:?}");
        assert_eq!(lines.iter().map(|l| l["count"].as_u64().unwrap()).sum::<u64>(), 0, "{lines:?}");
    }

    #[test]
    fn a_folder_holding_git_work_stays() {
        let (r, _) = roots("vcs");
        let held = [r.tmp.join("ah-tasks-repo"), r.tmp.join("ah-tasks-nested"), r.tmp.join("ah-tasks-worktree")];
        std::fs::create_dir_all(held[0].join(".git")).unwrap();
        std::fs::create_dir_all(held[1].join("a/b/.git")).unwrap();
        old_file(&held[2].join(".git"));
        for p in &held {
            let old = SystemTime::now() - Duration::from_secs(9 * DAY);
            for d in [p.join(".git"), p.join("a/b/.git"), p.join("a/b"), p.join("a"), p.clone()] {
                if d.is_dir() {
                    std::fs::File::open(&d).unwrap().set_modified(old).unwrap();
                }
            }
        }
        file_rules(&r, true, nothing_open);
        assert!(held.iter().all(|p| p.exists()));
    }

    #[test]
    fn the_built_in_protected_name_holds_without_any_setting_and_clones_do_not_match() {
        assert!(protected("anti-hall-501", &[]) && protected("x", &["x"]) && !protected("x", &[]));
        let shipped: Vec<Rule> = defaults::raw("retention.files").to_json().as_array().unwrap().iter().map(|r| Rule::deserialize(r).unwrap()).collect();
        let hits = |name: &str| shipped.iter().filter(|r| r.unit == "dir").any(|r| r.patterns.iter().any(|p| matches(p, name)));
        for name in ["ah-script-fix", "ah-script-my-clone", "ah-task-engine", "ah-quiet-mode-work", "ah-doctor-rewrite", "ah-doctor-sc-fix"] {
            assert!(!hits(name), "{name}");
        }
        for name in ["ah-script-ab-12", "ah-task-e2e-tier-41510", "ah-quiet-o5bhjY", "ah-quiettick-12-t", "ah-doctor-sc-37493-0", "ah-doctor-12-1767"] {
            assert!(hits(name), "{name}");
        }
    }

    #[test]
    fn no_rule_reaches_the_backups() {
        let (r, _) = roots("backups");
        let backups = r.state.join(defaults::text("files.backups_dir"));
        let held = [backups.join("pre-restore-1/hot.db"), backups.join("100/hot.db")];
        held.iter().for_each(|p| old_file(p));
        for d in [backups.join("pre-restore-1"), backups.join("100"), backups.clone()] {
            std::fs::File::open(d).unwrap().set_modified(SystemTime::now() - Duration::from_secs(90 * DAY)).unwrap();
        }
        let rule = |root: &str, dir: &str, pattern: &str| json!({"name": "r", "root": root, "dir": dir, "unit": "dir", "patterns": [pattern], "max_age_s": 60, "max_bytes": 0});
        for bad in [rule("state", "backups", "*"), rule("state", "backups/100", "*"), rule("state", "backups/absent", "*")] {
            let (lines, ..) = run_rules(&json!([bad]), &r, true, nothing_open);
            assert_eq!(lines[0]["skipped"], "invalid_rule", "{bad}");
        }
        // a rule at the folder above may run, but never takes the backups folder itself; base reaches it the same way
        let above = Roots { base: r.state.parent().map(Path::to_path_buf), state: r.state.clone(), tmp: r.tmp.clone() };
        for reach in [rule("state", "", "back*"), rule("base", "", "state*"), rule("base", "state", "back*")] {
            let (lines, ..) = run_rules(&json!([reach]), &above, true, nothing_open);
            assert_eq!(lines[0]["count"], 0, "{lines:?}");
        }
        assert!(held.iter().all(|p| p.exists()));
        // a pre-restore copy moved elsewhere keeps its name's protection
        let moved = r.state.join("mem/pre-restore-2");
        old_file(&moved);
        let file_rule = json!({"name": "r", "root": "state", "dir": "mem", "unit": "file", "patterns": ["*"], "max_age_s": 60, "max_bytes": 0});
        run_rules(&json!([file_rule]), &r, true, nothing_open);
        assert!(moved.exists());
    }

    #[test]
    fn a_pattern_at_a_root_needs_a_literal_start() {
        let (r, _) = roots("prefix");
        let victim = r.tmp.join("abc.log");
        old_file(&victim);
        let rule = |p: &str| json!({"name": "r", "root": "tmp", "dir": "", "unit": "file", "patterns": [p], "max_age_s": 60, "max_bytes": 0});
        for p in ["*.*", "*.log", "a*", "ab?*", "?bc.log"] {
            assert_eq!(run_rules(&json!([rule(p)]), &r, true, nothing_open).0[0]["skipped"], "invalid_rule", "{p}");
        }
        assert!(victim.exists());
        assert_eq!(run_rules(&json!([rule("abc*")]), &r, true, nothing_open).0[0]["count"], 1);
    }

    #[test]
    fn the_file_rules_run_even_when_the_database_step_fails() {
        let (r, _) = roots("dbfail");
        let old = r.state.join("mem/leak-1.json");
        old_file(&old);
        let out = around(&r.state, &r, true, None, nothing_open, || {
            assert!(!old.exists(), "removed before the database step");
            Err("disk full".into())
        });
        assert_eq!(out, Err("disk full".into()));
        let report = std::fs::read_to_string(r.state.join(defaults::text("retention.report_file"))).unwrap();
        assert!(report.contains("disk full") && report.contains("leak-1.json"), "{report}");
    }
}
