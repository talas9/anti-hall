//! Destructive retirement has independent positive eligibility checks and an append-only ah marker.
use super::detect::{self, EnvMap};
use super::load::Harness;
use super::op::{self, Request};
use super::parse;
use super::runner::{RunSpec, Runner};
use super::safety::{Caller, Table};
use super::schema::Retire;
use crate::defaults;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) struct Retirement {
    pub selector: String,
    marker: PathBuf,
    evidence: Value,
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
}

fn git(runner: &dyn Runner, env: &EnvMap, path: &str, key: &str) -> Option<String> {
    git_args(runner, env, path, defaults::list(key).into_iter().map(str::to_owned).collect())
}

fn git_args(runner: &dyn Runner, env: &EnvMap, path: &str, args: Vec<String>) -> Option<String> {
    let out = runner.run_env(
        &RunSpec {
            bin: Some(defaults::text("harness.retire_git_bin").into()),
            args,
            cwd: Some(path.into()),
            timeout_ms: defaults::num("harness.retire_git_timeout_ms"),
            cap_bytes: defaults::num("harness.retire_git_cap_bytes"),
            ..RunSpec::default()
        },
        env,
    );
    (out.ok && out.status == Some(0) && !out.timed_out && !out.truncated && !out.stderr_truncated).then_some(out.stdout)
}

/// The ignored-files probe with every regenerable build directory (`harness.retire_regenerable_ignored`, at any depth) excluded
/// by pathspec (`harness.retire_regenerable_pathspec`): what it still lists keeps the checkout.
fn ignored_args() -> Vec<String> {
    let template = defaults::text("harness.retire_regenerable_pathspec");
    let names = defaults::list("harness.retire_regenerable_ignored");
    defaults::list("harness.retire_git_ignored").into_iter().map(str::to_owned).chain(names.into_iter().map(|n| template.replace("{name}", n))).collect()
}

/// The first `harness.retire_name_max` lines of a git listing, joined, so a refusal can name what keeps the checkout.
fn named(list: &str) -> String {
    let max = defaults::num("harness.retire_name_max") as usize;
    let lines: Vec<&str> = list.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut out = lines.iter().take(max).copied().collect::<Vec<_>>().join(", ");
    if lines.len() > max {
        out.push_str(&defaults::render("harness.retire_name_more", &[("n", &(lines.len() - max).to_string())]));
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
    if !out.ok || out.truncated {
        return Err(());
    }
    let busy = defaults::list("harness.retire_busy_states");
    let (state_key, wt_key) = (defaults::text("harness.retire_agent_state_field"), defaults::text("harness.retire_agent_worktree_field"));
    Ok(out
        .rows
        .iter()
        .any(|r| r.get(wt_key).and_then(Value::as_str) == Some(id) && r.get(state_key).and_then(Value::as_str).is_some_and(|s| busy.contains(&s))))
}

pub(super) fn prepare(h: &Harness, table: &Table, req: &Request<'_>, runner: &dyn Runner, depth: usize, policy: &Retire) -> Result<Retirement, String> {
    let refused = || defaults::text("harness.err_retire_eligibility").to_string();
    // A refusal that names the failed condition and what to do about it (every text is in harness.toml).
    let no = |key: &str, v: &[(&str, &dyn std::fmt::Display)]| defaults::render(key, v);
    if depth >= h.file.ops.len() || req.caller != Caller::Owner {
        return Err(refused());
    }
    let id = req.args.get(defaults::text("harness.retire_id_arg")).ok_or_else(refused)?;
    let unread = |what: &str| no("harness.err_retire_unread", &[("id", id), ("what", &what)]);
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
        return Err(unread(defaults::text("harness.retire_what_row")));
    }
    let doc: Value = serde_json::from_str(&read.raw).map_err(|_| unread(defaults::text("harness.retire_what_row")))?;
    let rows = parse::at(&doc, &policy.rows);
    let mut only = rows.iter();
    let (Some(row), None) = (only.next(), only.next()) else {
        return Err(unread(defaults::text("harness.retire_what_row")));
    };
    let text = |field: &str| parse::first(row, field).and_then(|v| v.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned));
    // Eligibility never reads the board column: the owner's own request (checked above) on a clean, pushed child checkout.
    if text(&policy.id_field).as_deref() != Some(id.as_str()) {
        return Err(unread(defaults::text("harness.retire_what_row")));
    }
    if parse::first(row, &policy.main_field).and_then(|v| v.as_bool()) != Some(false) {
        return Err(no("harness.err_retire_main", &[("id", id)]));
    }
    let path = text(&policy.path_field).filter(|p| Path::new(p).is_absolute()).ok_or_else(|| unread(defaults::text("harness.retire_what_path")))?;
    let identity = text(&policy.identity_field).ok_or_else(|| unread(defaults::text("harness.retire_what_identity")))?;
    let git_unread = || unread(defaults::text("harness.retire_what_git"));
    let root = git(runner, req.env, &path, "harness.retire_git_root").ok_or_else(git_unread)?;
    if root.trim() != path {
        return Err(git_unread());
    }
    // Same project: the caller's checkout and the target share one git common directory.
    if let Some(cwd) = req.cwd.as_deref().filter(|c| Path::new(c).is_absolute()) {
        let common = |at: &str| git(runner, req.env, at, "harness.retire_git_common").map(|s| s.trim().to_string());
        match (common(cwd), common(&path)) {
            (Some(a), Some(b)) if !a.is_empty() && a == b => {}
            (Some(_), Some(_)) => return Err(no("harness.err_retire_project", &[("id", id)])),
            _ => return Err(git_unread()),
        }
    }
    let status = git(runner, req.env, &path, "harness.retire_git_status").ok_or_else(git_unread)?;
    if !status.is_empty() {
        let list = status.lines().map(|l| l.get(3..).unwrap_or(l)).collect::<Vec<_>>().join("\n");
        return Err(no("harness.err_retire_dirty", &[("id", id), ("files", &named(&list))]));
    }
    let ignored = git_args(runner, req.env, &path, ignored_args()).ok_or_else(git_unread)?;
    if !ignored.is_empty() {
        return Err(no("harness.err_retire_ignored", &[("id", id), ("files", &named(&ignored))]));
    }
    let sub = git(runner, req.env, &path, "harness.retire_git_submodules").ok_or_else(git_unread)?;
    if !sub.is_empty() {
        return Err(no("harness.err_retire_submodule", &[("id", id), ("files", &named(&sub))]));
    }
    let unpushed = || no("harness.err_retire_unpushed", &[("id", id)]);
    let upstream = match git(runner, req.env, &path, "harness.retire_git_upstream") {
        Some(u) if u.trim().starts_with(defaults::text("harness.retire_remote_prefix")) => u,
        _ => return Err(unpushed()),
    };
    let head = git(runner, req.env, &path, "harness.retire_git_head").ok_or_else(git_unread)?;
    if head.trim().is_empty() {
        return Err(git_unread());
    }
    if git(runner, req.env, &path, "harness.retire_git_pushed").is_none() {
        return Err(unpushed());
    }
    let head_ref = git(runner, req.env, &path, "harness.retire_git_head_ref").ok_or_else(unpushed)?;
    let dynamic = |key: &str, values: &[(&str, &str)]| {
        let args = defaults::list(key).into_iter().map(|v| values.iter().fold(v.to_string(), |s, (k, v)| s.replace(k, v))).collect();
        git_args(runner, req.env, &path, args)
    };
    let remote = dynamic("harness.retire_git_remote", &[("{ref}", head_ref.trim())]).ok_or_else(unpushed)?;
    let fields: Vec<_> = remote.split_whitespace().collect();
    let mut parts = fields.into_iter();
    let (Some(remote), Some(remote_ref), None) = (parts.next(), parts.next(), parts.next()) else { return Err(unpushed()) };
    if remote == defaults::text("harness.retire_local_remote") || !remote_ref.starts_with(defaults::text("harness.retire_branch_prefix")) {
        return Err(unpushed());
    }
    let remote_unread = || unread(defaults::text("harness.retire_what_remote"));
    let advertised = dynamic("harness.retire_git_advertised", &[("{remote}", remote), ("{ref}", remote_ref)]).ok_or_else(remote_unread)?;
    let advertised: Vec<_> = advertised.split_whitespace().collect();
    let mut parts = advertised.into_iter();
    let (Some(advertised_oid), Some(advertised_ref), None) = (parts.next(), parts.next(), parts.next()) else { return Err(remote_unread()) };
    let cached = git(runner, req.env, &path, "harness.retire_git_cached").ok_or_else(git_unread)?;
    if advertised_ref != remote_ref || advertised_oid != cached.trim() {
        return Err(unpushed());
    }
    // Its agent must not be mid-turn: removing the checkout would cut the work. An unreadable list refuses too.
    if let Some(agents_op) = policy.agents_op.as_deref() {
        match agent_busy(h, table, req, runner, depth, agents_op, id) {
            Ok(false) => {}
            Ok(true) => return Err(no("harness.err_retire_working", &[("id", id)])),
            Err(()) => return Err(unread(defaults::text("harness.retire_what_agents"))),
        }
    }
    let marker_dir = detect::expand(req.env, &policy.marker_dir).ok_or_else(|| unread(defaults::text("harness.retire_what_marker")))?;
    let marker = marker_dir.join(format!("{}{}", super::load::sha256_hex(identity.as_bytes()), defaults::text("harness.retire_marker_suffix")));
    Ok(Retirement {
        selector: format!("{}{}", policy.selector_prefix, identity),
        marker,
        evidence: json!({"id":id,"identity":identity,"path":path,"head":head.trim(),"upstream":upstream.trim()}),
    })
}

#[allow(clippy::unwrap_used, clippy::expect_used)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_git_probes_protect_ignored_files_and_recursive_submodule_contents() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("retire-git-{}", std::process::id()));
        let repo = home.join("repo");
        let seed = home.join("seed");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&seed).unwrap();
        let env = EnvMap::from([
            ("HOME".into(), home.display().to_string()),
            ("PATH".into(), "/usr/bin:/bin:/usr/local/bin".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ]);
        let command = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").current_dir(cwd).env_clear().envs(&env).args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        for dir in [&repo, &seed] {
            command(dir, &["init", "-q"]);
            command(dir, &["config", "user.name", "Fixture"]);
            command(dir, &["config", "user.email", "fixture@example.invalid"]);
            std::fs::write(dir.join(".gitignore"), "*.local\n").unwrap();
            command(dir, &["add", ".gitignore"]);
            command(dir, &["commit", "-qm", "fixture"]);
        }
        command(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", seed.to_str().unwrap(), "nested/module"]);
        command(&repo, &["commit", "-qam", "submodule"]);
        let runner = super::super::runner::System::configured();
        let path = repo.to_str().unwrap();
        let ignored = || git_args(&runner, &env, path, ignored_args()).unwrap();
        assert_eq!(ignored(), "");
        assert_eq!(git(&runner, &env, path, "harness.retire_git_submodules").unwrap(), "");
        std::fs::create_dir_all(repo.join("nested/ignored.local")).unwrap();
        std::fs::write(repo.join("nested/ignored.local/content"), "preserve me").unwrap();
        assert!(!ignored().is_empty());
        std::fs::remove_dir_all(repo.join("nested/ignored.local")).unwrap();
        std::fs::write(repo.join(".gitignore"), "*.local\ntarget/\nnode_modules/\n").unwrap();
        command(&repo, &["commit", "-qam", "ignore build output"]);
        for dir in ["target/debug/deps", "web/node_modules/pkg"] {
            std::fs::create_dir_all(repo.join(dir)).unwrap();
            std::fs::write(repo.join(dir).join("artifact"), "regenerable").unwrap();
        }
        assert_eq!(ignored(), "", "regenerable build output alone never keeps a checkout");
        std::fs::write(repo.join("web/keep.local"), "preserve me").unwrap();
        assert_eq!(ignored(), "web/keep.local\n");
        std::fs::remove_file(repo.join("web/keep.local")).unwrap();
        std::fs::create_dir_all(repo.join("nested/ignored.local")).unwrap();
        std::fs::write(repo.join("nested/ignored.local/content"), "preserve me").unwrap();
        assert!(!ignored().is_empty());
        std::fs::write(repo.join("nested/module/ignored.local"), "preserve ignored submodule content").unwrap();
        assert!(!git(&runner, &env, path, "harness.retire_git_submodules").unwrap().is_empty());
        std::fs::write(repo.join("nested/module/.gitignore"), "changed tracked submodule file\n").unwrap();
        assert!(!git(&runner, &env, path, "harness.retire_git_status").unwrap().is_empty());
    }
}
