//! The environment and working directory of the daemon (`ah-engine serve`).
//!
//! A daemon outlives the session whose hook started it and serves every later session, so what it inherited from that
//! hook (the session id, the role, the DevSwarm workspace variables, `CLAUDE_PROJECT_DIR`, the git variables of the hook's
//! repository, the hook's working directory) would be read for all of them: the first session to start a daemon would
//! own it. Per-session values reach the checks only with each request (`request_env`, D76). At start-up, before any
//! thread exists, the daemon therefore drops every variable that is not on `daemon.spawn_env_allow` (or is on
//! `daemon.spawn_env_deny`) and leaves a working directory that may be an archived worktree. It is done in the daemon
//! itself, not in its spawner, so every way of starting one (the hook client, the update script, a service unit) gets it.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::defaults;

/// Whether `name` matches one entry of a `daemon.spawn_env_*` list (a trailing `*` matches a prefix).
fn listed(list: &[&str], name: &str) -> bool {
    list.iter().any(|e| e.strip_suffix('*').map_or(*e == name, |prefix| name.starts_with(prefix)))
}

/// Whether the daemon keeps the variable `name`: on `daemon.spawn_env_allow` and not on `daemon.spawn_env_deny`.
pub fn kept(name: &str) -> bool {
    listed(&defaults::list("daemon.spawn_env_allow"), name) && !listed(&defaults::list("daemon.spawn_env_deny"), name)
}

/// The directory the daemon runs in: `home` when it is a directory, else `daemon.spawn_cwd_fallback`.
pub fn cwd(home: Option<PathBuf>) -> PathBuf {
    home.filter(|h| h.is_dir()).unwrap_or_else(|| PathBuf::from(defaults::text("daemon.spawn_cwd_fallback")))
}

/// What [`sanitize`] does to PATH (GH #930): the new value, the directories it appends, and whether it seeded
/// `daemon.path_unset_default` because no PATH was inherited.
#[derive(Debug, PartialEq)]
struct PathPlan {
    value: OsString,
    added: Vec<PathBuf>,
    seeded: bool,
}

/// `current` with each of `extra` appended that `is_dir` accepts and that is not on it yet (`~/` resolved against `home`; an
/// entry that needs a home when there is none, or that holds the separator, is skipped). The inherited value is kept as it
/// is, empty entries included, and only appended to. An unset PATH (`None`) is seeded with `unset_default` first, so the
/// system tools still resolve; a PATH that is not valid UTF-8 is left alone. `None` when PATH is left as it is.
fn extended_path(current: Option<&OsStr>, unset_default: &str, home: Option<&Path>, extra: &[&str], is_dir: impl Fn(&Path) -> bool) -> Option<PathPlan> {
    let (base, seeded) = match current {
        None => (OsString::from(unset_default), true),
        Some(c) if c.to_str().is_none() => return None,
        Some(c) => (c.to_os_string(), false),
    };
    let have: Vec<PathBuf> = std::env::split_paths(&base).collect();
    let mut added: Vec<PathBuf> = Vec::new();
    for entry in extra {
        let dir = match entry.strip_prefix("~/") {
            Some(rest) => match home {
                Some(h) => h.join(rest),
                None => continue,
            },
            None => PathBuf::from(entry),
        };
        let joinable = std::env::join_paths([&dir]).is_ok();
        if joinable && !have.contains(&dir) && !added.contains(&dir) && is_dir(&dir) {
            added.push(dir);
        }
    }
    if added.is_empty() && !seeded {
        return None;
    }
    // split_paths/join_paths round-trip the inherited value exactly (empty entries too); an empty PATH has no entries to keep
    let kept: Vec<PathBuf> = if base.is_empty() { Vec::new() } else { have };
    let value = std::env::join_paths(kept.iter().chain(&added)).ok()?;
    Some(PathPlan { value, added, seeded })
}

/// Drop the variables the daemon must not keep, append `daemon.path_extra_dirs` to PATH and move it to [`cwd`]. Call once,
/// first thing in `serve`, while the process is still single-threaded. Returns the names it removed.
pub fn sanitize() -> Vec<String> {
    let dropped: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| !kept(k)).collect();
    for name in &dropped {
        // SAFETY: the daemon has started no thread yet (this runs at the top of `serve`), so no other thread can be reading the
        // environment while it is modified.
        unsafe { std::env::remove_var(name) };
    }
    let path_var = defaults::env_name("path");
    let home = defaults::env_var("home").map(PathBuf::from);
    let unset_default = defaults::text("daemon.path_unset_default");
    let current = std::env::var_os(path_var);
    if let Some(plan) = extended_path(current.as_deref(), unset_default, home.as_deref(), &defaults::list("daemon.path_extra_dirs"), Path::is_dir) {
        // SAFETY: as above, no thread exists yet.
        unsafe { std::env::set_var(path_var, &plan.value) };
        let dirs = std::env::join_paths(&plan.added).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(); // keep: every added dir was checked joinable
        let seeded = if plan.seeded { defaults::render("msg.log_daemon_path_seeded", &[("default", &unset_default)]) } else { String::new() };
        crate::health::log_event(
            defaults::text("daemon.path_log_kind"),
            defaults::text("daemon.path_log_code"),
            &defaults::render("msg.log_daemon_path", &[("dirs", &dirs), ("seeded", &seeded)]),
        );
    }
    crate::discard::harmless(std::env::set_current_dir(cwd(defaults::env_var("home").map(PathBuf::from)))); // keep: the old directory stays, and nothing in the daemon depends on it
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_and_role_variables_are_dropped_and_the_account_ones_kept() {
        for gone in [
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_PROJECT_DIR",
            "DEVSWARM_SOURCE_BRANCH",
            "DEVSWARM_BUILDER_ID",
            "ANTIHALL_ROLE",
            "ANTIHALL_SESSION_ID",
            "ANTIHALL_DEVSWARM_SOURCE_BRANCH",
            "AH_ENGINE_REQUEST_PEER_PID",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            assert!(!kept(gone), "{gone} must not survive into the daemon");
        }
        for stay in [
            "HOME",
            "PATH",
            "TMPDIR",
            "LC_ALL",
            "XDG_CONFIG_HOME",
            "SSH_AUTH_SOCK",
            "GH_TOKEN",
            "AH_ENGINE_DIR",
            "AH_ENGINE_ALLOCATOR",
            "MALLOC_CONF",
            "CLAUDE_PLUGIN_ROOT",
            "ANTIHALL_JEV",
        ] {
            assert!(kept(stay), "{stay} is needed by the daemon");
        }
    }

    /// GH #930: a service manager's minimal PATH (launchd: /usr/bin:/bin:/usr/sbin:/sbin) gets the user's tool directories, so
    /// `claude` and `gh` in ~/.local/bin and /opt/homebrew/bin resolve; the inherited value is kept byte for byte and only appended to.
    #[test]
    fn a_minimal_path_gets_the_tool_dirs_appended_in_order() {
        let home = Path::new("/Users/u");
        let present = |p: &Path| ["/Users/u/.local/bin", "/opt/homebrew/bin", "/usr/local/bin"].iter().any(|d| p == Path::new(d));
        let extra = defaults::list("daemon.path_extra_dirs");
        let dflt = defaults::text("daemon.path_unset_default");
        let run = |cur: Option<&str>, home: Option<&Path>, extra: &[&str], is_dir: &dyn Fn(&Path) -> bool| {
            extended_path(cur.map(OsStr::new), dflt, home, extra, is_dir).map(|p| (p.value.into_string().unwrap(), p.seeded))
        };
        let tail = "/Users/u/.local/bin:/opt/homebrew/bin:/usr/local/bin";
        let got = run(Some("/usr/bin:/bin:/usr/sbin:/sbin"), Some(home), &extra, &present);
        assert_eq!(got, Some((format!("/usr/bin:/bin:/usr/sbin:/sbin:{tail}"), false)));
        // a full PATH that already has them is left alone
        let full = "/opt/homebrew/bin:/Users/u/.local/bin:/usr/local/bin:/usr/bin:/bin";
        assert_eq!(run(Some(full), Some(home), &extra, &present), None);
        // empty entries (the working directory) are kept, not dropped: only appended to
        assert_eq!(run(Some("/usr/bin::/bin:"), Some(home), &["/opt/homebrew/bin"], &present), Some(("/usr/bin::/bin::/opt/homebrew/bin".into(), false)));
        // a missing directory, a `~/` entry with no home, or a dir holding the separator is never added
        assert_eq!(run(Some("/usr/bin"), None, &["~/.local/bin", "/nonexistent/bin"], &|_| false), None);
        assert_eq!(run(Some("/usr/bin"), Some(home), &["/a:b"], &|_| true), None);
        // an empty PATH gets the dirs with no stray empty entry
        assert_eq!(run(Some(""), Some(home), &["~/.local/bin"], &present), Some(("/Users/u/.local/bin".into(), false)));
        // an UNSET PATH is seeded with the system default first, so git/sh still resolve; seeded even when nothing is appended
        assert_eq!(run(None, Some(home), &extra, &present), Some((format!("{dflt}:{tail}"), true)));
        assert_eq!(run(None, None, &[], &|_| false), Some((dflt.to_string(), true)));
    }

    /// A PATH that is not valid UTF-8 is never rewritten.
    #[test]
    fn a_non_utf8_path_is_left_alone() {
        use std::os::unix::ffi::OsStrExt;
        let odd = OsStr::from_bytes(b"/usr/bin:/opt/\xff/bin");
        assert_eq!(extended_path(Some(odd), defaults::text("daemon.path_unset_default"), None, &["/opt/homebrew/bin"], |_| true), None);
    }

    #[test]
    fn a_missing_home_falls_back() {
        assert_eq!(cwd(Some(PathBuf::from("/definitely/not/a/dir"))), PathBuf::from(defaults::text("daemon.spawn_cwd_fallback")));
        assert_eq!(cwd(None), PathBuf::from(defaults::text("daemon.spawn_cwd_fallback")));
        let tmp = std::env::temp_dir();
        assert_eq!(cwd(Some(tmp.clone())), tmp);
    }
}
