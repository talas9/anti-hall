//! Whether a commit changed the work (PR #1533): the one judge the agent tracker's commit credit and the burn breaker's PostToolUse
//! lift share. A commit that changes nothing (an empty commit, `--amend --no-edit` with nothing staged) or one made in a scratch
//! repository under a temp directory is no outcome. The test is HEAD's tree against the tree HEAD had before its last move (the
//! HEAD reflog), in a real work tree (its top-level directory holds agent_tracker.repo_state.worktree_marker) that is not under a
//! temp directory (repo_state.tmp_prefixes, or the directory a repo_state.tmp_env variable names). git missing, failing or timing
//! out, no reflog, or a directory that cannot be resolved is no change: the caller gives no credit.
//!
//! | raw function | what it does |
//! |---|---|
//! | `commitTreeChanged(cwd, cmd)` | whether the commit in `cmd`, run in `cwd`, changed HEAD's tree in a real work tree: see [`commit_tree_changed`] |

use crate::defaults::{self, V};
use rquickjs::{Ctx, Function, Object};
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
    let t = toks.get(1).filter(|t| toks.len() == 2 && !t.is_empty() && !t.starts_with('-'))?;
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
    if Path::new(t.as_str()).is_absolute() { Some(PathBuf::from(t)) } else { dir.map(|b| b.join(t.as_str())) }
}

/// The directory the git commit of `cmd` runs in, started in `cwd`: the `cd`s before it followed (agent_tracker.cd_follow, as the
/// tracker follows them), then the commit segment's own `git -C <dir>` options. The commit segment is the first whose words are
/// `git`, its options, then repo_state.commit_word, after leading assignments. None when no such segment is found, a directory
/// change before it cannot be followed, or the directory is not absolute.
pub fn commit_dir(cwd: &str, cmd: &str, home: Option<&Path>) -> Option<PathBuf> {
    let cf = defaults::raw("agent_tracker.cd_follow");
    let (cds, lost, dls, homes) = (list(cf, "commands"), list(cf, "unfollowed"), list(cf, "delims"), list(cf, "home"));
    let deny = cf.str_field("non_literal");
    let rs = cfg();
    let (git, word, dir_flag, opt_args) = (rs.str_field("git"), rs.str_field("commit_word"), rs.str_field("dir_flag"), list(rs, "git_opts_with_value"));
    let (segs, delims) = super::host_shell::split_detailed(cmd);
    let mut dir = Some(PathBuf::from(cwd)).filter(|d| d.is_absolute());
    for (i, s) in segs.iter().enumerate() {
        let toks = super::host_shell::tokenize(s);
        let head = toks.first().map_or("", String::as_str);
        if cds.contains(&head) {
            let d = delims.get(i).copied().unwrap_or("");
            dir = if dls.contains(&d) { follow_cd(&toks, dir, deny, &homes, home) } else { None };
            continue;
        }
        if lost.contains(&head) {
            dir = None;
        }
        let mut w = toks.iter().skip_while(|t| t.contains('=') && !t.starts_with('-') && !t.starts_with('='));
        if w.next().map(String::as_str) != Some(git) {
            continue;
        }
        let mut at = dir.clone();
        while let Some(t) = w.next() {
            if t == dir_flag {
                let d = w.next()?;
                at = Some(match at {
                    _ if Path::new(d.as_str()).is_absolute() => PathBuf::from(d),
                    Some(b) => b.join(d),
                    None => return None,
                });
            } else if opt_args.contains(&t.as_str()) {
                w.next()?;
            } else if t.starts_with('-') {
                continue;
            } else if t == word {
                return at.filter(|d| d.is_absolute());
            } else {
                break;
            }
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
    let until = until.min(Instant::now() + crate::deadline::share(left));
    let poll = Duration::from_millis(rs.get("poll_ms").and_then(V::as_integer).unwrap_or(0).max(0) as u64);
    let o = crate::proc::run_by(cmd, bin, until, poll).ok()?;
    let code = o.status.code()?;
    ok_exits.contains(&code).then_some((code, o.stdout))
}

/// [`run_git`] with the configured program (repo_state.git): its stdout as text when it exited 0.
fn git(dir: &Path, args: &[&str], until: Instant) -> Option<String> {
    run_git(cfg().str_field("git"), dir, args, &[0], until).map(|(_, out)| String::from_utf8_lossy(&out).into_owned())
}

/// Whether HEAD's tree in the repository around `dir` differs from the tree HEAD had before its last move, in a real work tree
/// that is not under a temp directory. repo_state.trees prints, one per line: HEAD, the newest HEAD reflog entry, HEAD's tree and
/// the tree of the reflog entry before it; the reflog must be current (the first two agree) and the trees must differ.
pub fn tree_changed(dir: &Path) -> bool {
    let rs = cfg();
    let until = Instant::now() + Duration::from_millis(rs.get("timeout_ms").and_then(V::as_integer).unwrap_or(0).max(0) as u64);
    let Some(top) = git(dir, &list(rs, "toplevel"), until) else { return false };
    let Ok(top) = std::fs::canonicalize(top.trim_end_matches(['\n', '\r'])) else { return false };
    let marker = rs.str_field("worktree_marker");
    if marker.is_empty() || !top.join(marker).exists() {
        return false;
    }
    let env: Vec<String> = list(rs, "tmp_env").iter().filter_map(|k| std::env::var(k).ok()).filter(|v| !v.is_empty()).collect();
    let canon = |s: &str| std::fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s));
    if list(rs, "tmp_prefixes").into_iter().map(str::to_string).chain(env).any(|t| top.starts_with(&t) || top.starts_with(canon(&t))) {
        return false;
    }
    let Some(out) = git(&top, &list(rs, "trees"), until) else { return false };
    let l: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    matches!(l.as_slice(), [head, newest, tree, before] if head == newest && tree != before)
}

/// Whether the git commit in `cmd`, run in `cwd`, changed HEAD's tree in a real work tree ([`commit_dir`], [`tree_changed`]). `home`:
/// the home directory a `cd ~` resolves to.
pub fn commit_tree_changed(cwd: &str, cmd: &str, home: Option<&Path>) -> bool {
    commit_dir(cwd, cmd, home).is_some_and(|d| tree_changed(&d))
}

/// Add `commitTreeChanged` to `ahHost`; the home directory is the request's.
pub fn install<'a>(c: &Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    h.set(
        "commitTreeChanged",
        Function::new(c.clone(), |cwd: String, cmd: String, home: Option<String>| -> bool {
            let started = Instant::now();
            let home = home.filter(|h| !h.is_empty()).map(PathBuf::from);
            let r = commit_tree_changed(&cwd, &cmd, home.as_deref());
            super::host::credit_blocking(started);
            r
        })?,
    )?;
    Ok(())
}
