//! PR #472 round 5: the repository state a HARD outcome is measured against. Full credit for a passing check, build or test, or a
//! verified shell write, needs a change in repo state since the last such credit, not a new command text. The state is the git
//! status of the call's repository (its `# branch.oid` line holds HEAD) plus the content of every modified or untracked,
//! non-ignored file, hashed. It is read only when a call would otherwise earn HARD, bounded by agent_tracker.repo_state.timeout_ms;
//! git missing, failing or timing out is None and the caller falls back to the verified-write rule, so the breaker never wedges.
use crate::defaults::{self, V};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn cfg() -> &'static V {
    defaults::raw("agent_tracker.repo_state")
}

fn num(k: &str) -> u64 {
    cfg().get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64
}

fn list(k: &str) -> Vec<&'static str> {
    cfg().get(k).map(V::strings).unwrap_or_default()
}

#[cfg(any(test, feature = "test-hooks"))]
pub use tests::GIT_OVERRIDE;

fn git_and_timeout() -> (String, u64) {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(o) = GIT_OVERRIDE.with(|g| g.borrow().clone()) {
        return o;
    }
    (cfg().str_field("git").to_string(), num("timeout_ms"))
}

/// Run git with `args` in `dir`; its stdout when it exited with one of `ok_exits` (the status), else None (missing, failed, timed out).
fn git(dir: &Path, args: &[&str], ok_exits: &[i32], until: Instant) -> Option<(i32, Vec<u8>)> {
    let (bin, _) = git_and_timeout();
    crate::script::host_git::run_git(&bin, dir, args, ok_exits, until)
}

/// The canonical top-level directory of the repository `dir` is in.
fn top_of(dir: &str, until: Instant) -> Option<PathBuf> {
    let (_, top) = git(Path::new(dir), &list("toplevel"), &[0], until)?;
    std::fs::canonicalize(String::from_utf8_lossy(&top).trim_end_matches(['\n', '\r'])).ok()
}

/// The modified and untracked, non-ignored files of the repository `dir` is in that were last written from `from` to `to` (both in
/// milliseconds since the epoch): what a command that ran in that time changed, when its text names no file (T-1208). At most files_max
/// files are looked at. A file in a tool's own state folder (tool_dirs, anywhere below the top) is no work of a script and is left out.
/// Empty outside a repository, or with git missing, failing or timing out.
pub fn touched(dir: &str, from: u64, to: u64) -> Vec<String> {
    if dir.is_empty() {
        return Vec::new();
    }
    let until = Instant::now() + Duration::from_millis(git_and_timeout().1);
    let Some(top) = top_of(dir, until) else { return Vec::new() };
    let Some((_, paths)) = git(&top, &list("paths"), &[0], until) else { return Vec::new() };
    let written = |p: &PathBuf| {
        let at = std::fs::symlink_metadata(p).ok().filter(std::fs::Metadata::is_file).and_then(|m| m.modified().ok());
        at.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).is_some_and(|d| (from..=to).contains(&(d.as_millis() as u64)))
    };
    let tool_dirs = list("tool_dirs");
    let state = |r: &str| Path::new(r).components().any(|c| c.as_os_str().to_str().is_some_and(|c| tool_dirs.contains(&c)));
    let files = paths.split(|b| *b == 0).filter(|r| !r.is_empty()).take(num("files_max") as usize).map(String::from_utf8_lossy).filter(|r| !state(r));
    files.map(|r| top.join(r.as_ref())).filter(written).map(|p| p.to_string_lossy().into_owned()).collect()
}

/// Whether one of `places` is in the work tree `dir` is in. A place inside a repository or worktree of its own below it is not. True when
/// the work tree of `dir` cannot be read: then nothing tells whose a change is. A place that does not answer (T-1181) is not in it.
pub fn shared<'a>(dir: &str, places: impl Iterator<Item = &'a String>) -> bool {
    let marker = cfg().str_field("worktree_marker");
    // the canonical top-level directory of the work tree `p` is in
    let top = |p: &str| {
        let at = PathBuf::from(p);
        let look = move || std::fs::canonicalize(&at).ok().and_then(|c| c.ancestors().find(|d| d.join(marker).exists()).map(Path::to_path_buf));
        crate::fsgate::run(Path::new(p), look).ok().flatten()
    };
    let mut places = places.peekable();
    if places.peek().is_none() {
        return false;
    }
    let Some(here) = top(dir) else { return true };
    places.any(|p| top(p).as_ref() == Some(&here))
}

/// The repository `dir` is in (its canonical top-level directory) and its state hash, or None (no repo, git missing, failed, timeout).
pub fn state(dir: &str) -> Option<(String, String)> {
    if dir.is_empty() {
        return None;
    }
    let ok = [0];
    // one bound for the whole read (every git run and the content hashing): past it the state is unknown (None)
    let until = Instant::now() + Duration::from_millis(git_and_timeout().1);
    let top = top_of(dir, until)?;
    let (_, status) = git(&top, &list("status"), &ok, until)?;
    let (_, paths) = git(&top, &list("paths"), &ok, until)?;
    let mut h = DefaultHasher::new();
    h.write(&status);
    let (max_bytes, max_files) = (num("file_max_bytes"), num("files_max") as usize);
    for rel in paths.split(|b| *b == 0).filter(|r| !r.is_empty()).take(max_files) {
        if Instant::now() > until {
            return None;
        }
        h.write(rel);
        let p = top.join(String::from_utf8_lossy(rel).as_ref());
        match std::fs::symlink_metadata(&p) {
            // T-1181: a file whose place does not answer leaves the state unknown, never "empty" (that would read as a change)
            Ok(md) if md.is_file() && md.len() <= max_bytes => match crate::fsgate::read(&p) {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return None,
                read => h.write(&read.unwrap_or_default()),
            },
            Ok(md) => {
                h.write_u64(md.len());
                h.write_u128(md.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos()));
            }
            Err(_) => h.write_u8(0),
        }
    }
    Some((top.to_string_lossy().into_owned(), format!("{:x}", h.finish())))
}

/// The time one tracker tick may spend finding out whether paused agents have anything left to commit, all of them together
/// (timeout_ms): an agent left with none of it is judged "not clean".
pub fn clean_budget() -> Duration {
    Duration::from_millis(git_and_timeout().1)
}

/// Whether nothing is left to commit (T-1180): every repository the paths `touched` are in has a clean work tree, and so does the one
/// around `cwd` when it may hold work of the agent's (a shell command changes files no tool call names): no touched path is in any
/// repository, a path of `ran` (where its commands ran and what they wrote) is in the same work tree, or `ran` is `None` (nothing
/// recorded can tell). A path in no work tree (a scratch report, a removed clone) has nothing to commit and is passed over. False
/// when it cannot be judged: no repository at all, a place that does not answer (T-1181), or git missing, failing or timing out on one
/// (`within` bounds all of them).
pub fn all_clean<'a>(touched: impl Iterator<Item = &'a String>, ran: Option<&[String]>, cwd: &str, within: Duration) -> bool {
    let until = Instant::now() + within;
    let marker = cfg().str_field("worktree_marker");
    // whether each directory looked at holds the marker: the touched files share most of their ancestors
    let mut seen: BTreeMap<PathBuf, bool> = BTreeMap::new();
    // the work tree `p` is in (`Some(None)`: in none). `None`: a place did not answer in time, so nothing can be judged
    let mut top = |p: &Path| -> Option<Option<PathBuf>> {
        for d in p.ancestors().filter(|d| d.is_absolute()) {
            let holds = match seen.get(d) {
                Some(h) => *h,
                None => {
                    if Instant::now() > until {
                        return None;
                    }
                    let entry = d.join(marker);
                    let probe = entry.clone();
                    let h = crate::fsgate::run(&entry, move || probe.exists()).ok()?;
                    seen.insert(d.to_path_buf(), h);
                    h
                }
            };
            if holds {
                return Some(Some(d.to_path_buf()));
            }
        }
        Some(None)
    };
    let cwd = Path::new(cwd);
    let mut tops: BTreeSet<PathBuf> = BTreeSet::new();
    for f in touched {
        let Some(t) = top(&cwd.join(f)) else { return false };
        tops.extend(t);
    }
    let Some(here) = top(cwd) else { return false };
    let mut own = tops.is_empty() || ran.is_none();
    if let Some(here) = &here {
        let real = std::fs::canonicalize(here).ok();
        for p in ran.into_iter().flatten() {
            if own {
                break;
            }
            let Some(t) = top(&cwd.join(p)) else { return false };
            // the same work tree, also when the command reached it through a link
            own = t.is_some_and(|t| t == *here || (real.is_some() && std::fs::canonicalize(t).ok() == real));
        }
    }
    if own {
        tops.extend(here);
    }
    // a record of the status that is no `#` header line is a change
    let clean = |out: &[u8]| out.split(|b| *b == 0).all(|r| r.is_empty() || r.starts_with(b"#"));
    !tops.is_empty() && tops.iter().all(|t| git(t, &list("status"), &[0], until).is_some_and(|(_, out)| clean(&out)))
}

/// Which of `paths` (absolute, inside `top`) git ignores. git failing counts none as ignored (the state check still applies).
pub fn ignored(top: &str, paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    let mut args = list("ignored");
    args.extend(paths.iter().map(String::as_str));
    let exits: Vec<i32> =
        cfg().get("ignored_exits").and_then(V::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(V::as_integer).map(|n| n as i32).collect());
    let until = Instant::now() + Duration::from_millis(git_and_timeout().1);
    let Some((_, out)) = git(Path::new(top), &args, &exits, until) else { return Vec::new() };
    let hit: Vec<PathBuf> = out.split(|b| *b == 0).filter(|r| !r.is_empty()).map(|r| Path::new(top).join(String::from_utf8_lossy(r).as_ref())).collect();
    paths
        .iter()
        .filter(|p| hit.iter().any(|h| h == Path::new(p.as_str()) || std::fs::canonicalize(h).is_ok_and(|c| c == Path::new(p.as_str()))))
        .cloned()
        .collect()
}

/// Whether `path` (absolute, resolved from the call's directory first) is under a temp directory (tmp_prefixes, or the directory a
/// tmp_env variable names) and in no work tree (no worktree_marker in an ancestor), wherever the call ran: a scratch file, never work
/// in itself. A directory the call cd-ed into does not exempt it. The marker keeps a project that lives under a temp directory working
/// when git itself is unavailable.
pub fn scratch(path: &str) -> bool {
    let p = Path::new(path);
    let canon = |s: &str| std::fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s));
    let env: Vec<String> = list("tmp_env").iter().filter_map(|k| std::env::var(k).ok()).filter(|v| !v.is_empty()).collect();
    let under = list("tmp_prefixes").into_iter().map(str::to_string).chain(env).any(|t| p.starts_with(&t) || p.starts_with(canon(&t)));
    let marker = cfg().get("worktree_marker").and_then(V::as_str).unwrap_or_default();
    under && (marker.is_empty() || !p.ancestors().skip(1).any(|d| d.join(marker).exists()))
}

#[cfg(any(test, feature = "test-hooks"))]
mod tests {
    thread_local! {
        /// Test override of the git program and the timeout (ms), per test thread: a missing program or one that hangs (spec (f)).
        pub static GIT_OVERRIDE: std::cell::RefCell<Option<(String, u64)>> = const { std::cell::RefCell::new(None) };
    }
}
