//! What a checkout still holds that a removal would lose: uncommitted, untracked, hidden, stashed and unpushed work, in the checkout and in
//! every submodule, and the ignored files to save. Read only, except one `git fetch` of the mirrored branches when a commit is not proven
//! to be on its remote. An answer that cannot be read whole refuses the removal. The git arguments are in `harness.toml` (`retire_git_*`).
use super::super::detect::EnvMap;
use super::super::runner::{RunSpec, Runner};
use super::save;
use crate::defaults;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// One git repository to ask: `cwd` and the arguments put before every probe.
pub(super) struct Git<'a> {
    pub runner: &'a dyn Runner,
    pub env: &'a EnvMap,
    pub cwd: &'a str,
    pub pre: Vec<String>,
}

/// The checkout as one look found it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Found {
    /// The commit checked out.
    pub head: String,
    /// The exact refs and checkout identities for which the remote checks ran.
    tips: BTreeMap<PathBuf, Vec<String>>,
    checkouts: BTreeMap<String, (String, String)>,
    /// Ignored files that cannot be rebuilt, relative to the checkout.
    pub keep: Vec<String>,
    /// Checked-out submodules that are not inside another one, relative to the checkout.
    pub subs: Vec<String>,
    /// The directory that holds the git data of the submodules, when there is one.
    pub modules: Option<PathBuf>,
    /// A submodule holds a commit only its reflog names: its git data is kept.
    pub keep_modules: bool,
}

/// How far the work of one checkout has got.
pub(super) enum Work {
    /// HEAD is in the default branch, or is the head of a merged pull request: the commit, and how that was proven.
    Merged(String, &'static str),
    /// Nobody committed in this checkout.
    New,
    /// It holds commits that are not merged.
    Open,
}

impl Git<'_> {
    /// `None` when git or the code host does not answer.
    pub fn work(&self) -> Option<Work> {
        let head = self.ask("harness.retire_git_head")?.trim().to_string();
        let branch = self.ask("harness.retire_git_branch_name")?;
        let branch = branch.trim();
        let here = self.ask("harness.retire_git_own_commit")?;
        if here.trim().split_once('\t').is_none_or(|(oid, _)| oid != head) {
            return Some(Work::New);
        }
        if !branch.is_empty() {
            // A branch created at this same commit has a creation entry, not this checkout's commit entry.
            let full = format!("{}{branch}", defaults::text("harness.retire_branch_prefix"));
            if self.ask_with("harness.retire_git_latest_change", &[full])? != here {
                return Some(Work::New);
            }
        }
        if self.ask("harness.retire_git_in_default").is_some() {
            return Some(Work::Merged(head, defaults::text("harness.retire_via_default")));
        }
        if branch.is_empty() {
            return Some(Work::Open);
        }
        let merged = self.host("harness.retire_merged_args", &[("branch", branch)])?;
        Some(if merged.lines().any(|l| l.trim() == head) { Work::Merged(head, defaults::text("harness.retire_via_pr")) } else { Work::Open })
    }

    /// The checked-out submodules, nested ones included, sorted.
    pub fn submodules(&self) -> Option<Vec<String>> {
        let mut subs: Vec<String> = nul(&self.ask("harness.retire_git_submodules")?).map(str::to_owned).collect();
        subs.sort();
        Some(subs)
    }

    /// The tracked files whose edits git hides (skip-worktree, assume-unchanged). One that is not on disk (a sparse checkout) holds nothing;
    /// one that cannot be examined counts.
    pub fn hidden(&self) -> Option<Vec<String>> {
        let mut out = Vec::new();
        for entry in nul(&self.ask("harness.retire_git_hidden")?) {
            let (tag, file) = entry.split_once(' ')?;
            let flagged = tag == defaults::text("harness.retire_hidden_tag") || tag.chars().any(|c| c.is_ascii_lowercase());
            let on_disk = || match std::fs::symlink_metadata(Path::new(self.cwd).join(file)) {
                Ok(m) => !m.is_dir(),
                Err(e) => e.kind() != std::io::ErrorKind::NotFound || file.contains(char::REPLACEMENT_CHARACTER),
            };
            if flagged && on_disk() {
                out.push(file.to_string());
            }
        }
        Some(out)
    }

    fn spec(&self, key: &str, vars: &[(&str, &str)], more: &[String], timeout_ms: u64) -> Option<String> {
        self.call(defaults::text("harness.retire_git_bin"), key, vars, more, timeout_ms)
    }

    fn call(&self, bin: &str, key: &str, vars: &[(&str, &str)], more: &[String], timeout_ms: u64) -> Option<String> {
        let fill = |a: &str| vars.iter().fold(a.to_string(), |s, (k, v)| s.replace(&format!("{{{k}}}"), v));
        let out = self.runner.run_env(
            &RunSpec {
                bin: Some(bin.into()),
                args: self.pre.iter().cloned().chain(defaults::list(key).into_iter().map(fill)).chain(more.iter().cloned()).collect(),
                cwd: Some(self.cwd.to_string()),
                timeout_ms,
                cap_bytes: defaults::num("harness.retire_git_cap_bytes"),
                scrub_env: defaults::list("harness.retire_git_scrub").into_iter().map(str::to_owned).collect(),
                ..RunSpec::default()
            },
            self.env,
        );
        (out.ok && out.status == Some(0) && !out.timed_out && !out.truncated && !out.unterminated && !out.stdout.contains(char::REPLACEMENT_CHARACTER))
            .then_some(out.stdout)
    }

    /// The whole answer of the code host's CLI (`harness.retire_merged_bin`), or `None`.
    pub fn host(&self, key: &str, vars: &[(&str, &str)]) -> Option<String> {
        self.call(defaults::text("harness.retire_merged_bin"), key, vars, &[], defaults::num("harness.retire_git_timeout_ms"))
    }

    /// The whole answer of the probe at `key`, or `None` when it failed or was cut.
    pub fn ask(&self, key: &str) -> Option<String> {
        self.ask_with(key, &[])
    }

    fn ask_with(&self, key: &str, more: &[String]) -> Option<String> {
        self.spec(key, &[], more, defaults::num("harness.retire_git_timeout_ms"))
    }

    /// Whether every commit reachable from `tips` is on a remote as the remote is NOW (the local mirror may be stale or pruned): a branch, a
    /// tag, or the head of a pull request, which the host keeps when the branch is deleted after the merge. `Err`: a remote did not answer.
    pub fn on_remote(&self, tips: &[String]) -> Result<bool, ()> {
        let remotes: Vec<String> = self.ask("harness.retire_git_remotes").ok_or(())?.lines().map(str::to_owned).collect();
        let timeout = defaults::num("harness.retire_git_timeout_ms");
        let mut held: BTreeSet<String> = BTreeSet::new();
        let mut silent = false;
        for r in &remotes {
            match self.spec("harness.retire_git_advertised", &[("remote", r)], &[], timeout) {
                Some(list) => held.extend(oids(&list)),
                None => silent = true,
            }
        }
        // commits cut off by a shallow clone came from the remote, whether or not a branch there still names them
        let shallow: BTreeSet<String> = self
            .ask("harness.retire_git_shallow")
            .and_then(|p| crate::fsgate::read_to_string(Path::new(p.trim())).ok())
            .map(|t| t.lines().map(str::to_owned).collect())
            .unwrap_or_default(); // keep: no such file means the clone is whole
        for refreshed in [false, true] {
            if refreshed {
                for r in &remotes {
                    let _refreshed = self.spec("harness.retire_git_fetch", &[("remote", r)], &[], defaults::num("harness.retire_git_fetch_timeout_ms")); // keep: a failed refresh proves nothing new
                }
            }
            let local: BTreeSet<String> = oids(&self.ask("harness.retire_git_refs").ok_or(())?).chain(tips.iter().cloned()).collect();
            let open: Vec<String> = tips.iter().filter(|t| !held.contains(*t)).cloned().collect();
            if open.is_empty() {
                return Ok(true);
            }
            let known: Vec<String> = local.into_iter().filter(|o| held.contains(o)).collect();
            let more: Vec<String> = open.into_iter().chain(std::iter::once(defaults::text("harness.retire_git_not").to_string())).chain(known).collect();
            let missing = self.ask_with("harness.retire_git_unpushed", &more);
            if missing.is_some_and(|m| m.lines().all(|c| shallow.contains(c))) {
                return Ok(true);
            }
        }
        if silent { Err(()) } else { Ok(false) }
    }
}

fn oids(list: &str) -> impl Iterator<Item = String> + '_ {
    list.lines().filter_map(|l| l.split_whitespace().next()).map(str::to_owned)
}

fn nul(list: &str) -> impl Iterator<Item = &str> {
    list.split('\0').filter(|s| !s.is_empty())
}

/// Every git directory under `dir` (the `modules` directory of a checkout), the nested ones included.
fn repositories(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in crate::fsgate::read_dir(dir)? {
        let p = e?.path();
        if !std::fs::symlink_metadata(&p)?.is_dir() {
            continue;
        }
        if defaults::list("harness.retire_module_marks").iter().all(|m| p.join(m).exists()) {
            let nested = p.join(defaults::text("harness.retire_modules_dir"));
            out.push(p);
            if nested.is_dir() {
                repositories(&nested, out)?;
            }
        } else {
            repositories(&p, out)?;
        }
    }
    Ok(())
}

/// Enumerate ignored paths before applying any exceptions. A build directory may also contain private files.
pub(super) fn local(git: &Git<'_>, id: &str, path: &str) -> Result<Found, String> {
    let unread = || super::unread(id, "harness.retire_what_git");
    let no = |key: &str, files: &[String]| defaults::render(key, &[("id", &id), ("files", &super::named(files)), ("path", &path)]);
    let root = Path::new(path);
    let subs = git.submodules().ok_or_else(unread)?;
    let (mut dirty, mut hidden, mut keep) = (Vec::new(), Vec::new(), Vec::new());
    let rebuild = defaults::list("harness.retire_regenerable_ignored");
    let artifact = regex::Regex::new(defaults::text("harness.retire_artifact_re")).map_err(|_| unread())?;
    let private = regex::Regex::new(defaults::text("harness.retire_private_re")).map_err(|_| unread())?;
    let mut checkouts = BTreeMap::new();
    let mut data: BTreeSet<PathBuf> = BTreeSet::new();
    for rel in std::iter::once("").chain(subs.iter().map(String::as_str)) {
        let dir = root.join(rel);
        let cwd = dir.to_string_lossy().into_owned();
        let here = Git { cwd: &cwd, pre: Vec::new(), ..*git };
        let name = |f: &str| if rel.is_empty() { f.to_string() } else { format!("{rel}/{f}") };
        let status = here.ask("harness.retire_git_status").ok_or_else(unread)?;
        dirty.extend(status.lines().map(|l| name(l.get(3..).unwrap_or(l))));
        hidden.extend(here.hidden().ok_or_else(unread)?.iter().map(|f| name(f)));
        for file in nul(&here.ask("harness.retire_git_ignored").ok_or_else(unread)?) {
            let generated = file
                .rsplit_once('/')
                .is_some_and(|(parent, base)| parent.split('/').any(|d| rebuild.contains(&d)) && artifact.is_match(base) && !private.is_match(file));
            let meta = std::fs::symlink_metadata(dir.join(file)).map_err(|_| no("harness.err_retire_unsaved", &[name(file)]))?;
            if !(meta.is_file() || meta.is_dir() || meta.is_symlink()) {
                return Err(no("harness.err_retire_unsaved", &[name(file)]));
            }
            if !generated || !meta.is_file() {
                keep.push(name(file));
            }
        }
        let head = here.ask("harness.retire_git_head").ok_or_else(unread)?.trim().to_owned();
        let branch = here.ask("harness.retire_git_branch_name").ok_or_else(unread)?;
        checkouts.insert(rel.to_owned(), (head, branch));
        if !rel.is_empty() {
            data.insert(PathBuf::from(here.ask("harness.retire_git_dir").ok_or_else(unread)?.trim()));
        }
    }
    if !dirty.is_empty() {
        return Err(no("harness.err_retire_dirty", &dirty));
    }
    if !hidden.is_empty() {
        return Err(no("harness.err_retire_hidden", &hidden));
    }
    let (files, bytes) = save::measure(root, &keep).map_err(|_| no("harness.err_retire_unsaved", &keep))?;
    if files > defaults::num("harness.retire_save_max_files") || bytes > defaults::num("harness.retire_save_max_bytes") {
        return Err(no("harness.err_retire_big", &keep));
    }
    // the git data of the submodules goes with the checkout, also of one that is no longer checked out: every ref in it must be on a remote
    let admin = PathBuf::from(git.ask("harness.retire_git_dir").ok_or_else(unread)?.trim());
    let modules = admin.join(defaults::text("harness.retire_modules_dir"));
    let modules = match std::fs::symlink_metadata(&modules) {
        Ok(m) if m.is_dir() => Some(modules),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => return Err(unread()),
    };
    if let Some(m) = &modules {
        let mut found = Vec::new();
        repositories(m, &mut found).map_err(|_| unread())?;
        data.extend(found);
    }
    let mut checked = BTreeMap::new();
    let mut keep_modules = false;
    for dir in &data {
        let cwd = dir.to_string_lossy().into_owned();
        let pre = defaults::list("harness.retire_git_dir_args").into_iter().map(|a| a.replace("{dir}", &cwd)).collect();
        let repo = Git { cwd: &cwd, pre, ..*git };
        let label = [dir.strip_prefix(&admin).unwrap_or(dir).to_string_lossy().into_owned()];
        let head = repo.ask("harness.retire_git_head").ok_or_else(unread)?.trim().to_string();
        let refs = repo.ask("harness.retire_git_refs").ok_or_else(unread)?;
        let mut tips = vec![head];
        for line in refs.lines() {
            let (oid, name) = line.split_once(' ').ok_or_else(unread)?;
            if name == defaults::text("harness.retire_stash_ref") {
                return Err(no("harness.err_retire_stash", &label));
            }
            if !name.starts_with(defaults::text("harness.retire_tracking_prefix")) && !tips.iter().any(|t| t == oid) {
                tips.push(oid.to_string());
            }
        }
        checked.insert(dir.clone(), tips);
        // an unreadable reflog keeps the data too
        keep_modules |= repo.ask("harness.retire_git_reflog_only").is_none_or(|c| !c.trim().is_empty());
    }
    let head = checkouts.get("").ok_or_else(unread)?.0.clone();
    let outer = subs.iter().filter(|s| !subs.iter().any(|o| s != &o && Path::new(s.as_str()).starts_with(o))).cloned().collect();
    Ok(Found { head, keep, subs: outer, modules, keep_modules, tips: checked, checkouts })
}

/// Keep remote work separate so the last look at all local state cannot itself start another network probe.
pub(super) fn inspect(git: &Git<'_>, id: &str, path: &str) -> Result<Found, String> {
    let found = local(git, id, path)?;
    let remote_unread = |()| super::unread(id, "harness.retire_what_remote");
    let no = |key: &str, files: &[String]| defaults::render(key, &[("id", &id), ("files", &super::named(files)), ("path", &path)]);
    for (dir, tips) in &found.tips {
        let cwd = dir.to_string_lossy().into_owned();
        let pre = defaults::list("harness.retire_git_dir_args").into_iter().map(|a| a.replace("{dir}", &cwd)).collect();
        let repo = Git { cwd: &cwd, pre, ..*git };
        if !repo.on_remote(tips).map_err(remote_unread)? {
            return Err(no("harness.err_retire_sub_unpushed", &[cwd]));
        }
    }
    let head = &found.head;
    if !git.on_remote(std::slice::from_ref(head)).map_err(remote_unread)? {
        let branch = git.ask("harness.retire_git_branch").is_some();
        return Err(no(if branch { "harness.err_retire_unpushed" } else { "harness.err_retire_detached" }, &[]));
    }
    // clean and pushed is not finished: the work, and that of every submodule somebody committed in, must be merged
    for (rel, (expected, branch)) in &found.checkouts {
        let cwd = Path::new(path).join(rel).to_string_lossy().into_owned();
        match (Git { cwd: &cwd, pre: Vec::new(), ..*git }).work().ok_or_else(|| super::unread(id, "harness.retire_what_merged"))? {
            Work::Merged(head, _) if &head == expected => {}
            Work::Merged(..) => return Err(no("harness.err_retire_changed", &[])),
            Work::New if rel.is_empty() => return Err(no("harness.err_retire_new", &[])),
            // A normal submodule checkout is detached at the superproject's recorded commit.
            Work::New if branch.trim().is_empty() => {}
            Work::New => return Err(no("harness.err_retire_sub_new", std::slice::from_ref(rel))),
            Work::Open if rel.is_empty() => return Err(no("harness.err_retire_unfinished", &[])),
            Work::Open => return Err(no("harness.err_retire_sub_unfinished", std::slice::from_ref(rel))),
        }
    }
    Ok(found)
}
