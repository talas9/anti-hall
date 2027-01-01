//! Whether a commit changed the work (PR #1533): the one judge the agent tracker's commit credit and the burn breaker's PostToolUse
//! lift share. A commit that changes nothing (an empty commit, `--amend --no-edit` with nothing staged) or one made in a scratch
//! repository under a temp directory is no outcome. The test reads the HEAD reflog: a commit (not a reset or checkout) made while the
//! call ran, whose tree differs from the tree HEAD had right before it, in a real work tree (its top-level directory holds
//! agent_tracker.repo_state.worktree_marker) that is not under a temp directory (repo_state.tmp_prefixes, or the directory a
//! repo_state.tmp_env variable names). git missing, failing or timing out, no reflog, or a directory that cannot be resolved is no
//! change: the caller gives no credit.
//!
//! | raw function | what it does |
//! |---|---|
//! | `commitTreeChanged(cwd, cmd, home, from)` | whether the commit in `cmd`, run in `cwd` by a call that began at `from` (ms), changed HEAD's tree in a real work tree: see [`commit_tree_changed`] |

use crate::defaults::{self, V};
use crate::script::host::bind;
use rquickjs::{Ctx, Object};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn cfg() -> &'static V {
    defaults::raw("agent_tracker.repo_state")
}

fn list(v: &'static V, k: &str) -> Vec<&'static str> {
    v.get(k).map(V::strings).unwrap_or_default()
}

/// The directory a `cd`/`pushd` segment (`toks`: its words) moves a shell call to, given the directory `dir` it ran in (None: not known):
/// exactly one literal directory, no option, none of the `non_literal` characters, absolute or relative to `dir`. A word that stands
/// for the home directory (`homes`: `~`, `$HOME`, `${HOME}`, alone or as the first path component, agent_tracker.cd_follow.home) is
/// expanded to `home` first and only the rest is checked, so `cd ~/work/clone` is followed (issue #1531). Anything else, or a home
/// word with no known home, leaves the directory unknown (None).
pub fn follow_cd(toks: &[String], dir: Option<PathBuf>, non_literal: &str, homes: &[&str], home: Option<&Path>) -> Option<PathBuf> {
    let t = toks.get(1).filter(|_| toks.len() == 2)?;
    resolve_dir(t, dir, non_literal, homes, home)
}

/// The directory the word `t` names, with the rules of [`follow_cd`]: the operand of a `cd` and of `git -C` alike.
fn resolve_dir(t: &str, dir: Option<PathBuf>, non_literal: &str, homes: &[&str], home: Option<&Path>) -> Option<PathBuf> {
    if t.is_empty() || t.starts_with('-') {
        return None;
    }
    let literal = |rest: &str| !rest.chars().any(|c| non_literal.contains(c));
    let by_home = homes.iter().find_map(|h| t.strip_prefix(h).filter(|rest| rest.is_empty() || rest.starts_with('/')));
    if let Some(rest) = by_home {
        let home = home.filter(|h| h.is_absolute())?;
        let rest = rest.trim_start_matches('/');
        return literal(rest).then(|| if rest.is_empty() { home.to_path_buf() } else { home.join(rest) });
    }
    if !literal(t) {
        return None;
    }
    if Path::new(t).is_absolute() { Some(PathBuf::from(t)) } else { dir.map(|b| b.join(t)) }
}

/// The directory the git commit of `cmd` runs in, started in `cwd`: its `cd`s followed and its wrappers taken off
/// ([`super::shell_runs::runs`]), then the commit's own `git -C <dir>` options, read with the rules of a `cd`. The commit is the first
/// command whose words are `git`, its options, then repo_state.commit_word. None when there is none, or when where it runs is not known:
/// a directory change that cannot be followed (`cd "$W" && git commit`), or an option or variable that points git at another repository.
/// The call's own directory is NOT taken instead: subagents often share it, so a commit that landed there while the call ran may be another
/// agent's, and this judge would lift the pause at once for a call that produced nothing. No credit costs little: a commit in the agent's
/// own work tree is still seen by the HEAD watch (agent_waste, by its own rule) at the next tick, and a literal directory is judged here.
pub fn commit_dir(cwd: &str, cmd: &str, home: Option<&Path>) -> Option<PathBuf> {
    super::shell_runs::runs(cmd, cwd, home).into_iter().find_map(|r| commit_in(r, home)).flatten().filter(|d| d.is_absolute())
}

/// The directory of one command when it is a git commit (`Some(None)`: one whose directory is not known), else None.
fn commit_in(run: super::shell_runs::Run, home: Option<&Path>) -> Option<Option<PathBuf>> {
    let (sub, at) = git_call(&run, home)?;
    (sub == cfg().str_field("commit_word")).then_some(at)
}

/// The directory one command works in: for git, where its `-C` options lead from there; else its own. `None`: not known.
pub fn run_dir(run: &super::shell_runs::Run, home: Option<&Path>) -> Option<PathBuf> {
    match git_call(run, home) {
        Some((_, at)) => at,
        None => run.dir.clone(),
    }
}

/// A git command's subcommand and the directory it runs in (`None`: not known), else None (not git, or no subcommand).
fn git_call<'r>(run: &'r super::shell_runs::Run, home: Option<&Path>) -> Option<(&'r str, Option<PathBuf>)> {
    let (cf, rs) = (defaults::raw("agent_tracker.cd_follow"), cfg());
    let (homes, deny) = (list(cf, "home"), cf.str_field("non_literal"));
    let (dir_flag, opt_args, elsewhere) = (rs.str_field("dir_flag"), list(rs, "git_opts_with_value"), list(rs, "elsewhere_opts"));
    let mut at = run.dir.clone();
    let mut w = run.words.iter().map(String::as_str);
    if w.next() != Some(rs.str_field("git")) {
        return None;
    }
    let mut lost = false;
    while let Some(t) = w.next() {
        if t == dir_flag {
            at = resolve_dir(w.next()?, at, deny, &homes, home);
        } else if opt_args.contains(&t) {
            w.next()?;
        } else if t.starts_with('-') {
            lost |= elsewhere.contains(&t.split('=').next().unwrap_or(t));
        } else {
            return Some((t, at.filter(|_| !lost)));
        }
    }
    None
}

/// Run the git program `bin` with `args` in `dir` (agent_tracker.repo_state: dir_flag, env, env_remove, poll_ms), bounded by `until`:
/// its exit status and stdout when it exited with one of `ok_exits`, else None (missing, failed, timed out). The one git runner of the
/// repository-state reads (agent::repo) and the commit judge.
pub fn run_git(bin: &str, dir: &Path, args: &[&str], ok_exits: &[i32], until: Instant) -> Option<(i32, Vec<u8>)> {
    let rs = cfg();
    let left = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
    let mut cmd = std::process::Command::new(bin);
    cmd.arg(rs.str_field("dir_flag")).arg(dir).args(args);
    for a in list(rs, "env") {
        if let Some((k, v)) = a.split_once('=') {
            cmd.env(k, v);
        }
    }
    for k in list(rs, "env_remove") {
        cmd.env_remove(k);
    }
    let until = until.min(Instant::now() + crate::deadline::lookup_share(left));
    let poll = Duration::from_millis(rs.get("poll_ms").and_then(V::as_integer).unwrap_or(0).max(0) as u64);
    let o = crate::proc::run_by(cmd, bin, until, poll).ok()?;
    let code = o.status.code()?;
    ok_exits.contains(&code).then_some((code, o.stdout))
}

/// [`run_git`] with the configured program (repo_state.git): its stdout as text when it exited 0.
fn git(dir: &Path, args: &[&str], until: Instant) -> Option<String> {
    run_git(cfg().str_field("git"), dir, args, &[0], until).map(|(_, out)| String::from_utf8_lossy(&out).into_owned())
}

/// One move of HEAD, from its reflog.
struct HeadMove {
    /// When it moved, milliseconds since the epoch (the reflog keeps whole seconds).
    ms: u64,
    /// Where it moved to: the commit and its tree.
    oid: String,
    tree: String,
    /// The tree HEAD had right before it: of the move before, or no files at all before the first commit of a repository. `None`: the
    /// oldest move read, whose earlier tree is not known.
    before: Option<String>,
    /// What moved it (`commit: ...`, `commit (amend): ...`, `reset: moving to ...`).
    what: String,
}

/// The latest moves of HEAD in the repository around `dir`, newest first (repo_state.moves), in a real work tree that is not under a
/// temp directory. None: no such repository, no reflog, or git missing, failing or timing out.
fn head_moves(dir: &Path) -> Option<Vec<HeadMove>> {
    let rs = cfg();
    let until = Instant::now() + Duration::from_millis(rs.get("timeout_ms").and_then(V::as_integer).unwrap_or(0).max(0) as u64);
    let top = git(dir, &list(rs, "toplevel"), until)?;
    let top = std::fs::canonicalize(top.trim_end_matches(['\n', '\r'])).ok()?;
    let marker = rs.str_field("worktree_marker");
    if marker.is_empty() || !top.join(marker).exists() {
        return None;
    }
    let env: Vec<String> = list(rs, "tmp_env").iter().filter_map(|k| std::env::var(k).ok()).filter(|v| !v.is_empty()).collect();
    let canon = |s: &str| std::fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s));
    if list(rs, "tmp_prefixes").into_iter().map(str::to_string).chain(env).any(|t| top.starts_with(&t) || top.starts_with(canon(&t))) {
        return None;
    }
    let out = git(&top, &list(rs, "moves"), until)?;
    let mut moves: Vec<HeadMove> = out
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(4, '\t');
            let (at, oid, tree, what) = (f.next()?, f.next()?, f.next()?, f.next()?);
            let secs: u64 = at.rsplit_once('{')?.1.strip_suffix('}')?.parse().ok()?;
            Some(HeadMove { ms: secs.saturating_mul(1000), oid: oid.into(), tree: tree.into(), before: None, what: what.into() })
        })
        .collect();
    for i in 1..moves.len() {
        let tree = moves.get(i).map(|m| m.tree.clone());
        if let Some(m) = moves.get_mut(i - 1) {
            m.before = tree;
        }
    }
    // a new repository's first commit has no move before it: it is compared with the empty tree (PR #1533)
    let initial = regex::Regex::new(rs.str_field("initial_move_re")).ok()?;
    if let Some(m) = moves.last_mut().filter(|m| initial.is_match(&m.what)) {
        m.before = git(&top, &list(rs, "empty_tree"), until).map(|t| t.trim().to_string());
    }
    (!moves.is_empty()).then_some(moves)
}

/// Whether one of `moves` that `hit` picks is a commit (repo_state.commit_move_re: never a reset, checkout or revert) whose tree differs
/// from the tree HEAD had right before it, when that is known.
fn landed(moves: &[HeadMove], hit: impl Fn(&HeadMove) -> bool) -> bool {
    let Ok(re) = regex::Regex::new(cfg().str_field("commit_move_re")) else { return false };
    moves.iter().any(|m| hit(m) && re.is_match(&m.what) && m.before.as_ref().is_some_and(|b| *b != m.tree))
}

/// Whether a commit made between `from` and `to` (milliseconds since the epoch: the start and the end of the call that ran it) changed
/// HEAD's tree in the repository around `dir`. The window ties the move to the call: a commit call that moved nothing finds the
/// commit of an earlier call outside it. repo_state.move_slack_ms covers the reflog's whole seconds. None: it cannot be judged
/// ([`head_moves`]), which is no credit.
pub fn commit_changed(dir: &Path, from: u64, to: u64) -> Option<bool> {
    let slack = cfg().get("move_slack_ms").and_then(V::as_integer).unwrap_or(0).max(0) as u64;
    Some(landed(&head_moves(dir)?, |m| m.ms.saturating_add(slack) >= from && m.ms <= to))
}

/// Whether a commit made since HEAD was at the commit `seen` changed HEAD's tree in the repository around `dir`. False when `seen`
/// is not among the moves read, or nothing can be judged.
pub fn commit_changed_since(dir: &Path, seen: &str) -> bool {
    let Some(moves) = head_moves(dir) else { return false };
    // the moves after the one that reached `seen`, never that one itself (it may be the repository's first commit)
    let Some(at) = moves.iter().position(|m| m.oid == seen) else { return false };
    moves.get(..at).is_some_and(|m| landed(m, |_| true))
}

/// Whether the git commit in `cmd`, run in `cwd` by a call that began at `from` and has ended, changed HEAD's tree in a real work tree
/// ([`commit_dir`], [`commit_changed`]). `home`: the home directory a `cd ~` resolves to.
pub fn commit_tree_changed(cwd: &str, cmd: &str, home: Option<&Path>, from: u64) -> bool {
    commit_dir(cwd, cmd, home).and_then(|d| commit_changed(&d, from, u64::MAX)) == Some(true)
}

/// Add `commitTreeChanged` to `ahHost`; the home directory is the request's.
pub fn install<'a>(c: &Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    bind(c, h, "commitTreeChanged", |cwd: String, cmd: String, home: Option<String>, from: f64| -> bool {
        let started = Instant::now();
        let home = home.filter(|h| !h.is_empty()).map(PathBuf::from);
        let r = commit_tree_changed(&cwd, &cmd, home.as_deref(), from as u64);
        super::host::credit_blocking(started);
        r
    })?;
    Ok(())
}
