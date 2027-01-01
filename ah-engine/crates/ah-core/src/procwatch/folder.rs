//! The size of a project's `.anti-hall` folder: which projects are due, the measurement and the file the advisory reads.
//!
//! A session start or prompt registers its project (`engine/logic/procwatch-advisory.js`), the scheduled job `folder_size` measures the
//! registered projects that are due in a low-priority process, and the advisory warns about the result and refuses copies into a folder
//! that is too big. Nothing here deletes anything, and no hook waits for a measurement. Every limit and name is in `disk_watch.toml`.

use super::disk::{Budget, human, on_disk, walk};
use super::shared::{Settings, get_bool, get_number};
use crate::defaults;
use crate::reqenv::RequestEnv;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The size of one folder and of the folders in it, `disk_watch.folder_depth` levels deep (`tasks/T-7`, `progress/<day>`), largest first.
pub struct Measured {
    /// All bytes on disk below it. A file with several names counts once; a symlink is not followed.
    pub bytes: u64,
    /// False when the time ran out: every size is then a floor.
    pub complete: bool,
    /// Path inside the folder and bytes.
    pub folders: Vec<(String, u64)>,
}

/// Measure `dir` within `budget`.
pub fn measure(dir: &Path, budget: Duration) -> Measured {
    let depth = defaults::num("disk_watch.folder_depth") as usize;
    let mut sizes: HashMap<PathBuf, u64> = HashMap::new();
    let mut linked: HashSet<(u64, u64)> = HashSet::new();
    let complete = walk(dir, &mut Budget::time(budget), &mut |path, m| {
        if m.nlink() > 1 && !linked.insert((m.dev(), m.ino())) {
            return;
        }
        let parent = path.parent().and_then(|p| p.strip_prefix(dir).ok()).unwrap_or(Path::new(""));
        *sizes.entry(parent.components().take(depth).collect()).or_default() += on_disk(m);
    });
    let mut folders: Vec<(String, u64)> = sizes
        .into_iter()
        .map(|(p, n)| (if p.as_os_str().is_empty() { defaults::text("disk_watch.folder_loose_name").to_string() } else { p.to_string_lossy().into_owned() }, n))
        .collect();
    folders.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Measured { bytes: folders.iter().map(|f| f.1).sum(), complete, folders }
}

fn settings(home: &Path) -> Settings {
    Settings::from_env(&RequestEnv::from_pairs([("HOME", home.to_string_lossy().to_string())]))
}

/// A JSON object file of the state directory; empty when it is missing or unreadable.
fn load(state_dir: &Path, key: &str) -> Map<String, Value> {
    let text = std::fs::read_to_string(state_dir.join(defaults::text(key))).unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    v.get("projects").and_then(Value::as_object).cloned().unwrap_or_default()
}

/// A number of a saved entry; 0 when it is not there.
fn field(e: &Value, key: &str) -> u64 {
    e.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// The projects to measure at `now`, the longest unmeasured first.
fn due_projects(state_dir: &Path, st: &Settings, now: u64) -> Vec<PathBuf> {
    if !get_bool(st, defaults::raw("disk_watch.sw_folder")) {
        return Vec::new();
    }
    let n = |k: &str| get_number(st, defaults::raw(k));
    let bytes_of = |k: &str| n(k) * defaults::num("disk_watch.bytes_per_gb") as f64;
    let (warn, block) = (bytes_of("disk_watch.num_folder_warn_gb"), bytes_of("disk_watch.num_folder_block_gb"));
    let (every, recheck) = (n("disk_watch.num_folder_every_s") as u64, n("disk_watch.num_folder_recheck_s") as u64);
    let sizes = load(state_dir, "disk_watch.folder_sizes_file");
    let mut due: Vec<(u64, PathBuf)> = load(state_dir, "disk_watch.folder_projects_file")
        .iter()
        .filter(|(_, seen)| now.saturating_sub(seen.as_u64().unwrap_or(0)) < defaults::num("disk_watch.folder_active_s"))
        .filter_map(|(root, _)| {
            let last = sizes.get(root).unwrap_or(&Value::Null);
            let (at, size) = (field(last, "ts_s").max(field(last, "tried_s")), field(last, "bytes") as f64);
            let big = (warn > 0.0 && size > warn) || (block > 0.0 && size > block);
            // the last scan was stopped or ran out of time: what is known is a floor or older than that scan
            let unsure = last.get("complete") != Some(&Value::Bool(true)) || field(last, "tried_s") > field(last, "ts_s");
            let wait = if big || unsure { every.min(recheck) } else { every };
            // a time in the future (the clock was set back) says nothing: measure
            (at > now || now - at >= wait).then(|| (at, PathBuf::from(root)))
        })
        .filter(|(_, root)| root.join(defaults::text("disk_watch.folder_name")).is_dir())
        .collect();
    due.sort();
    due.into_iter().map(|(_, root)| root).collect()
}

/// Whether a project is due: the scheduler's test before it starts the process.
pub fn due(state_dir: &Path, home: &Path, now: u64) -> bool {
    !due_projects(state_dir, &settings(home), now).is_empty()
}

/// Change the entry of `root` in the sizes file. Read again before each write: a run by hand may have saved another project meanwhile.
/// `change` gets the entry as it was (Null when there is none) and gives the new one; a project that is gone or not in use is left out.
fn update(state_dir: &Path, root: &Path, change: impl FnOnce(Value) -> Value) -> std::io::Result<()> {
    let key = root.to_string_lossy().into_owned();
    let mut all = load(state_dir, "disk_watch.folder_sizes_file");
    let entry = change(all.remove(&key).unwrap_or(Value::Null));
    let used = load(state_dir, "disk_watch.folder_projects_file");
    all.retain(|r, _| used.contains_key(r));
    all.insert(key, entry);
    std::fs::create_dir_all(state_dir)?;
    crate::atomic::write(state_dir.join(defaults::text("disk_watch.folder_sizes_file")), json!({"projects": all}).to_string())
}

/// Note that `root` is about to be measured, before it is: a scan that is killed then still waits its turn behind the other projects.
///
/// # Errors
/// The file could not be written.
pub fn attempt(state_dir: &Path, root: &Path, now: u64) -> std::io::Result<()> {
    update(state_dir, root, |mut e| {
        if !e.is_object() {
            e = json!({});
        }
        e["tried_s"] = json!(now);
        e
    })
}

/// Save what a scan of `root` found. A scan that ran out of time only knows a floor: a larger size that is still in use stays as it was,
/// with its own time, so nothing looks smaller than it is and the size still ages.
///
/// # Errors
/// The file could not be written.
pub fn record(state_dir: &Path, home: &Path, root: &Path, m: &Measured, now: u64) -> std::io::Result<()> {
    let every = get_number(&settings(home), defaults::raw("disk_watch.num_folder_every_s")) as u64;
    let top = defaults::num("disk_watch.folder_top") as usize;
    let folders: Vec<Value> = m.folders.iter().take(top).map(|(name, n)| json!({"name": name, "bytes": n, "size": human(*n)})).collect();
    update(state_dir, root, |mut e| {
        let known = field(&e, "bytes") > m.bytes && now.saturating_sub(field(&e, "ts_s")) <= every.saturating_mul(defaults::num("disk_watch.folder_use_runs"));
        if !m.complete && known {
            e["tried_s"] = json!(now);
            return e;
        }
        let dir = root.join(defaults::text("disk_watch.folder_name"));
        json!({"dir": dir.canonicalize().unwrap_or(dir), "ts_s": now, "tried_s": now, "bytes": m.bytes, "size": human(m.bytes), "complete": m.complete, "folders": folders})
    })
}

/// One run: measure `only`, or the projects that are due (at most `disk_watch.folder_max_per_run`), and save each result as it is made.
///
/// # Errors
/// The text to print: `only` has no such folder or is the home folder, or a result could not be saved.
pub fn run(state_dir: &Path, home: &Path, now: u64, only: Option<&Path>) -> Result<Value, String> {
    let st = settings(home);
    let name = defaults::text("disk_watch.folder_name");
    let roots = match only {
        Some(dir) => {
            let root = dir.canonicalize().ok().filter(|r| r.join(name).is_dir());
            let root = root.ok_or_else(|| defaults::render("disk_watch.folder_msg_none", &[("dir", &dir.display())]))?;
            // the engine's own folder: its size would refuse copies in every clone below it
            if home.canonicalize().is_ok_and(|h| h == root) {
                return Err(defaults::render("disk_watch.folder_msg_home", &[("dir", &dir.display())]));
            }
            vec![root]
        }
        None => due_projects(state_dir, &st, now).into_iter().take(defaults::num("disk_watch.folder_max_per_run") as usize).collect(),
    };
    let budget = Duration::from_secs_f64(get_number(&st, defaults::raw("disk_watch.num_folder_budget_s")).max(0.0));
    let mut out = Vec::new();
    for root in &roots {
        let Ok(dir) = root.join(name).canonicalize() else { continue };
        let unsaved = |_| defaults::text("disk_watch.folder_msg_write").to_string();
        attempt(state_dir, root, now).map_err(unsaved)?;
        let m = measure(&dir, budget);
        record(state_dir, home, root, &m, now).map_err(unsaved)?;
        out.push(json!({"project": root, "bytes": m.bytes, "size": human(m.bytes), "complete": m.complete}));
    }
    Ok(json!({"measured": out.len(), "projects": out}))
}
