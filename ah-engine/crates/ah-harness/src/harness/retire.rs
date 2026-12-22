//! Destructive retirement has independent positive eligibility checks and an append-only ah marker. A checkout is looked at twice, with
//! its agent idle before and after; what cannot be rebuilt is copied and compared in between ([`save`]); what would be lost refuses ([`probe`]).
//! `--force` is never used: the submodules, each proven clean and on its remote, are moved out of the checkout for the host's call, so git
//! and the host still make their own last check of the checkout itself.
use super::detect::{self, EnvMap};
use super::load::Harness;
use super::op::{self, Request};
use super::parse;
use super::runner::Runner;
use super::safety::{Caller, Table};
use super::schema::Retire;
use crate::defaults;
use probe::Git;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

mod probe;
mod save;

pub(super) struct Retirement {
    pub selector: String,
    marker: PathBuf,
    evidence: Value,
    id: String,
    root: PathBuf,
    /// This close's own save folder, and how many files were copied into it.
    folder: PathBuf,
    saved: usize,
    found: probe::Found,
    aside: save::Aside,
    /// The host answered or may still be at work: the save folder stays.
    settled: bool,
}

impl Retirement {
    pub fn record(&self, state: &str) -> Result<(), String> {
        let write = || -> std::io::Result<()> {
            if let Some(parent) = self.marker.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&self.marker)?;
            let row = json!({"state":state,"evidence":self.evidence,"at":crate::health::now_ms()});
            writeln!(file, "{row}")?;
            file.sync_all()
        };
        write().map_err(|e| defaults::render("harness.err_retire_marker", &[("detail", &e)]))
    }

    /// Move the submodules out of the checkout, right before the host removes it.
    pub fn set_aside(&mut self, runner: &dyn Runner, env: &EnvMap) -> Result<(), String> {
        let to = self.folder.join(defaults::text("harness.retire_save_aside"));
        let failure = |e: &std::io::Error| defaults::render("harness.err_retire_aside", &[("id", &self.id), ("detail", e)]);
        self.aside = save::Aside::plan(&self.root, &to, &self.found.subs, self.found.modules.as_deref()).map_err(|e| failure(&e))?;
        let path = self.root.to_str().ok_or_else(|| unread(&self.id, "harness.retire_what_path"))?;
        let last = probe::local(&Git { runner, env, cwd: path, pre: Vec::new() }, &self.id, path)?;
        let files = self.folder.join(defaults::text("harness.retire_save_files"));
        if last != self.found || !save::verified(&self.root, &files, &last.keep).map_err(|e| failure(&e))? {
            return Err(defaults::render("harness.err_retire_changed", &[("id", &self.id)]));
        }
        if last.subs.is_empty() && last.modules.is_none() {
            return Ok(());
        }
        if let Err(e) = self.aside.take(&to, last.modules.is_some()) {
            return Err(self.abort_move(failure(&e)));
        }
        Ok(())
    }

    fn abort_move(&mut self, mut why: String) -> String {
        if let Err(restore) = self.aside.back() {
            self.settled = true;
            why.push('\n');
            why.push_str(&defaults::render("harness.retire_aside_left", &[("dir", &self.folder.display()), ("detail", &restore)]));
        }
        why
    }

    /// After the host's call: what the caller is told. `removed`: the host confirmed it. `unknown`: it was stopped and may still be at work,
    /// so nothing is moved back under it.
    pub fn finish(mut self, removed: bool, unknown: bool) -> Vec<String> {
        let dir = self.folder.display().to_string();
        let mut notes = Vec::new();
        if removed && matches!(self.root.try_exists(), Ok(false)) {
            self.settled = true;
            match self.aside.drop_moved(self.found.keep_modules) {
                Ok(Some(kept)) => notes.push(defaults::render("harness.retire_kept_modules", &[("dir", &kept.display())])),
                Ok(None) => {}
                Err(e) => notes.push(defaults::render("harness.retire_aside_left", &[("dir", &dir), ("detail", &e)])),
            }
            crate::discard::harmless(std::fs::remove_dir(self.folder.join(defaults::text("harness.retire_save_aside")))); // keep: it holds kept git data
            crate::discard::harmless(std::fs::remove_dir(&self.folder)); // keep: it holds the saved files
        } else if unknown {
            self.settled = true;
            if !self.aside.is_empty() {
                notes.push(defaults::render("harness.retire_aside_left", &[("dir", &dir), ("detail", &defaults::text("harness.retire_in_doubt"))]));
            }
        } else if let Err(e) = self.aside.back() {
            self.settled = true;
            notes.push(defaults::render("harness.retire_aside_left", &[("dir", &dir), ("detail", &e)]));
        } else {
            // the host said no, or said nothing readable: the copies stay unless every original is still there
            let files = self.folder.join(defaults::text("harness.retire_save_files"));
            self.settled = !save::verified(&self.root, &files, &self.found.keep).unwrap_or(false);
        }
        if self.settled && self.saved > 0 {
            notes.push(defaults::render("harness.retire_saved", &[("n", &self.saved), ("dir", &dir)]));
        }
        notes
    }
}

/// Never retry a failed restore or remove a folder that may contain an original.
impl Drop for Retirement {
    fn drop(&mut self) {
        if !self.settled
            && self.aside.is_empty()
            && save::verified(&self.root, &self.folder.join(defaults::text("harness.retire_save_files")), &self.found.keep).unwrap_or(false)
        {
            crate::discard::harmless(std::fs::remove_dir_all(&self.folder)); // keep: a leftover copy costs only space
        }
    }
}

pub(super) fn unread(id: &str, what: &str) -> String {
    defaults::render("harness.err_retire_unread", &[("id", &id), ("what", &defaults::text(what))])
}

/// The first `harness.retire_name_max` names, joined, so a refusal can name what keeps the checkout.
fn named(list: &[String]) -> String {
    let max = defaults::num("harness.retire_name_max") as usize;
    let mut out = list.iter().take(max).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > max {
        out.push_str(&defaults::render("harness.retire_name_more", &[("n", &(list.len() - max).to_string())]));
    }
    out
}

/// Whether an agent of workspace `id` is mid-turn: `Ok(true)` when a row of the agent list is in one of `harness.retire_busy_states`.
/// A list that cannot be read is an error (the state is unknown, so the removal is refused).
fn agent_busy(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, depth: usize, op_name: &str, id: &str) -> Result<bool, ()> {
    let out = op::run_inner(
        h,
        table,
        &Request {
            op: op_name,
            args: BTreeMap::from([(defaults::text("harness.retire_agents_arg").into(), id.to_string())]),
            passthrough: Vec::new(),
            caller: Caller::Lookup,
            ..req.clone()
        },
        runner,
        depth + 1,
    );
    if !out.ok || out.truncated || out.capped {
        return Err(());
    }
    let busy = defaults::list("harness.retire_busy_states");
    let idle = defaults::list("harness.retire_idle_states");
    let (state_key, wt_key) = (defaults::text("harness.retire_agent_state_field"), defaults::text("harness.retire_agent_worktree_field"));
    for r in &out.rows {
        if r.get(wt_key).and_then(Value::as_str) != Some(id) {
            return Err(());
        }
        // an agent whose state the host does not say is unknown, never idle
        let state = r.get(state_key).and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or(())?;
        if busy.contains(&state) {
            return Ok(true);
        }
        if !idle.contains(&state) {
            return Err(());
        }
    }
    Ok(false)
}

/// Whether workspace `id` could be closed now: every check of [`prepare`], nothing copied or moved. `cwd` is a checkout of its project.
pub fn closable(h: &Harness, op_name: &str, id: &str, cwd: &str, env: &EnvMap, runner: &dyn Runner) -> Result<(), String> {
    let Some(policy) = h.file.ops.get(op_name).and_then(|o| o.retire.as_ref()) else { return Err(defaults::text("harness.err_retire_eligibility").into()) };
    let args = BTreeMap::from([(defaults::text("harness.retire_id_arg").to_string(), id.to_string())]);
    let req =
        Request { op: op_name, args, passthrough: Vec::new(), caller: Caller::Owner, env, cwd: Some(cwd.to_string()), own_bin: false, known_bin_only: true };
    look(h, &Table::current(), &req, runner, 0, policy).map(|_| ())
}

/// Whether no agent of workspace `id` is mid-turn now: the same agent check a close of `op_name` runs, nothing else. `Err` says why not.
pub fn idle_now(h: &Harness, op_name: &str, id: &str, env: &EnvMap, runner: &dyn Runner) -> Result<(), String> {
    let Some(policy) = h.file.ops.get(op_name).and_then(|o| o.retire.as_ref()) else { return Err(defaults::text("harness.err_retire_eligibility").into()) };
    let req =
        Request { op: op_name, args: BTreeMap::new(), passthrough: Vec::new(), caller: Caller::Lookup, env, cwd: None, own_bin: false, known_bin_only: true };
    idle(h, &Table::current(), &req, runner, 0, policy, id)
}

/// The shared git directory of the checkout at `path`: equal for every checkout of one project.
pub fn project_of(env: &EnvMap, runner: &dyn Runner, path: &str) -> Option<String> {
    let git = Git { runner, env, cwd: path, pre: Vec::new() };
    git.ask("harness.retire_git_common").map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Whether the work of the checkout at `path` is finished: a commit was made in it, and its HEAD is in the default branch of the remote or is
/// the head of a merged pull request. `(HEAD, how it was proven)`; a checkout nobody committed in is new, never finished.
pub fn finished(env: &EnvMap, runner: &dyn Runner, path: &str) -> Option<(String, &'static str)> {
    match (Git { runner, env, cwd: path, pre: Vec::new() }).work()? {
        probe::Work::Merged(head, via) => Some((head, via)),
        probe::Work::New | probe::Work::Open => None,
    }
}

/// The tracked files of the checkout at `path` and of its submodules whose edits git hides; `None` when git cannot say.
pub fn hidden_edits(env: &EnvMap, runner: &dyn Runner, path: &str) -> Option<Vec<String>> {
    let git = Git { runner, env, cwd: path, pre: Vec::new() };
    let mut out = Vec::new();
    for rel in std::iter::once(String::new()).chain(git.submodules()?) {
        let dir = Path::new(path).join(&rel);
        let cwd = dir.to_string_lossy().into_owned();
        let files = Git { cwd: &cwd, pre: Vec::new(), ..git }.hidden()?;
        out.extend(files.into_iter().map(|f| if rel.is_empty() { f } else { format!("{rel}/{f}") }));
    }
    Some(out)
}

/// The checkouts a close of this home removed (its audit markers), whether or not a newer checkout uses the same folder now.
pub fn closed_checkouts(home: &Path) -> Vec<PathBuf> {
    retirement_markers(home).into_iter().filter_map(|v| v.get("evidence")?.get("path")?.as_str().map(PathBuf::from)).collect()
}

/// Successful retirements retain the exact checkout instance and completion time for worker reconciliation.
pub fn removed_instances(home: &Path) -> Vec<(String, String, u64)> {
    retirement_markers(home)
        .into_iter()
        .filter_map(|v| {
            if v.get("state").and_then(Value::as_str) != Some(defaults::text("harness.retire_removed")) {
                return None;
            }
            let evidence = v.get("evidence")?;
            Some((evidence.get("identity")?.as_str()?.to_string(), evidence.get("path")?.as_str()?.to_string(), v.get("at")?.as_u64()?))
        })
        .collect()
}

fn retirement_markers(home: &Path) -> Vec<Value> {
    let env = EnvMap::from([(crate::bootstrap::HOME_ENV.to_string(), home.display().to_string())]);
    let reg = super::load::current_readonly();
    let dirs = reg.harnesses.iter().flat_map(|h| h.file.ops.values()).filter_map(|o| o.retire.as_ref()).filter_map(|r| detect::expand(&env, &r.marker_dir));
    dirs.filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str::<Value>(t.lines().last()?).ok())
        .collect()
}

/// A checkout that passed every check once.
struct Target {
    id: String,
    identity: String,
    path: String,
    found: probe::Found,
}

/// Everything checked before anything is written.
fn look(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, depth: usize, policy: &Retire) -> Result<Target, String> {
    let refused = || defaults::text("harness.err_retire_eligibility").to_string();
    // A refusal that names the failed condition and what to do about it (every text is in harness.toml).
    let no = |key: &str, v: &[(&str, &dyn std::fmt::Display)]| defaults::render(key, v);
    if depth >= h.file.ops.len() || req.caller != Caller::Owner {
        return Err(refused());
    }
    let id = req.args.get(defaults::text("harness.retire_id_arg")).ok_or_else(refused)?;
    let unread = |what: &str| unread(id, what);
    let read = op::run_inner(
        h,
        table,
        &Request {
            op: &policy.info_op,
            args: BTreeMap::from([(defaults::text("harness.retire_id_arg").into(), id.clone())]),
            passthrough: Vec::new(),
            caller: Caller::Lookup,
            ..req.clone()
        },
        runner,
        depth + 1,
    );
    if !read.ok || read.truncated || read.capped {
        return Err(unread("harness.retire_what_row"));
    }
    let doc: Value = serde_json::from_str(&read.raw).map_err(|_| unread("harness.retire_what_row"))?;
    let rows = parse::at(&doc, &policy.rows);
    let mut only = rows.iter();
    let (Some(row), None) = (only.next(), only.next()) else {
        return Err(unread("harness.retire_what_row"));
    };
    let text = |field: &str| parse::first(row, field).and_then(|v| v.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned));
    // Eligibility never reads the board column: the owner's own request (checked above) on a clean, pushed child checkout.
    if text(&policy.id_field).as_deref() != Some(id.as_str()) {
        return Err(unread("harness.retire_what_row"));
    }
    if parse::first(row, &policy.main_field).and_then(|v| v.as_bool()) != Some(false) {
        return Err(no("harness.err_retire_main", &[("id", id)]));
    }
    let path = text(&policy.path_field).filter(|p| Path::new(p).is_absolute()).ok_or_else(|| unread("harness.retire_what_path"))?;
    let identity = text(&policy.identity_field).ok_or_else(|| unread("harness.retire_what_identity"))?;
    let git_unread = || unread("harness.retire_what_git");
    let git = Git { runner, env: req.env, cwd: &path, pre: Vec::new() };
    let root = git.ask("harness.retire_git_root").ok_or_else(git_unread)?;
    if root.trim() != path {
        return Err(git_unread());
    }
    // Same project: the caller's checkout and the target share one git common directory. A caller with no folder to read proves nothing.
    let cwd = req.cwd.as_deref().filter(|c| Path::new(c).is_absolute()).ok_or_else(|| unread("harness.retire_what_cwd"))?;
    let common = |at: &Git<'_>| at.ask("harness.retire_git_common").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let mine = common(&Git { runner, env: req.env, cwd, pre: Vec::new() }).ok_or_else(|| unread("harness.retire_what_cwd"))?;
    let theirs = common(&git).ok_or_else(git_unread)?;
    if mine != theirs {
        return Err(no("harness.err_retire_project", &[("id", id)]));
    }
    idle(h, table, req, runner, depth, policy, id)?;
    let found = probe::inspect(&git, id, &path)?;
    Ok(Target { id: id.clone(), identity, path, found })
}

/// Its agent must not be mid-turn: removing the checkout would cut the work. An unreadable list refuses too.
fn idle(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, depth: usize, policy: &Retire, id: &str) -> Result<(), String> {
    match policy.agents_op.as_deref().map(|agents_op| agent_busy(h, table, req, runner, depth, agents_op, id)) {
        Some(Ok(false)) => Ok(()),
        Some(Ok(true)) => Err(defaults::render("harness.err_retire_working", &[("id", &id)])),
        None | Some(Err(())) => Err(unread(id, "harness.retire_what_agents")),
    }
}

pub(super) fn prepare(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, depth: usize, policy: &Retire) -> Result<Retirement, String> {
    let Target { id, identity, path, found } = look(h, table, req, runner, depth, policy)?;
    let marker_dir = detect::expand(req.env, &policy.marker_dir).ok_or_else(|| unread(&id, "harness.retire_what_marker"))?;
    let save_dir = detect::expand(req.env, &policy.save_dir)
        .filter(|p| p.is_absolute() && !p.starts_with(&path))
        .ok_or_else(|| unread(&id, "harness.retire_what_save"))?;
    let key = super::load::sha256_hex(identity.as_bytes());
    let root = PathBuf::from(&path);
    let name = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let short: String = key.chars().take(defaults::num("harness.retire_save_key_chars") as usize).collect();
    let folder = save_dir.join(defaults::render("harness.retire_save_name", &[("name", &name), ("key", &short), ("at", &crate::health::now_ms())]));
    let failed = |e: &dyn std::fmt::Display| defaults::render("harness.err_retire_save", &[("id", &id), ("detail", e)]);
    save::claim(&save_dir, &folder).map_err(|e| failed(&e))?;
    // A refusal may discard copies only while the originals still match.
    let out = Retirement {
        selector: format!("{}{}", policy.selector_prefix, identity),
        marker: marker_dir.join(format!("{key}{}", defaults::text("harness.retire_marker_suffix"))),
        evidence: json!({"id":id,"identity":identity,"path":path,"head":found.head,"folder":folder,"saved":found.keep.len()}),
        id: id.clone(),
        root: root.clone(),
        saved: found.keep.len(),
        folder,
        found,
        aside: save::Aside::default(),
        settled: false,
    };
    let files = out.folder.join(defaults::text("harness.retire_save_files"));
    save::copy_all(&root, &files, &out.found.keep).map_err(|e| {
        defaults::render("harness.err_retire_copy", &[("id", &id), ("files", &named(&out.found.keep)), ("dir", &out.folder.display()), ("detail", &e)])
    })?;
    // Finish the network probes before the final agent and local checks.
    let again = probe::inspect(&Git { runner, env: req.env, cwd: &path, pre: Vec::new() }, &id, &path)?;
    idle(h, table, req, runner, depth, policy, &id)?;
    if again != out.found || !save::verified(&root, &files, &again.keep).map_err(|e| failed(&e))? {
        return Err(defaults::render("harness.err_retire_changed", &[("id", &id)]));
    }
    Ok(out)
}

#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[cfg(test)]
mod tests;
