//! Socket / lock / rules locations. Unix sockets are capped at 104 bytes on macOS (108 on Linux), so
//! the default `~/.anti-hall/ah-engine/e.sock` falls back to `<TMPDIR|/tmp>/anti-hall-<uid>/<hash>.sock`
//! (a private 0700 directory the daemon creates and owner-checks) when too long.
use crate::defaults;
use std::path::PathBuf;

/// Real uid of this process.
pub fn uid() -> u32 {
    crate::limits::uid()
}

/// State dir: the `dir` env override, else `<home>/<base_dir>/<state_dir>` (`~/.anti-hall/ah-engine`).
pub fn dir() -> PathBuf {
    if let Some(d) = defaults::env_var("dir") {
        return PathBuf::from(d);
    }
    // unit tests of this crate never touch the real home (the health log, the socket, the databases): without an explicit
    // AH_ENGINE_DIR they use the same scratch dir as `bootstrap::state_dir`
    if crate::testkit::isolated() {
        return crate::bootstrap::state_dir().unwrap_or_else(|| PathBuf::from(defaults::text("paths.fallback_tmp")));
    }
    let home = defaults::env_var("home").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(defaults::text("paths.fallback_tmp")));
    home.join(defaults::text("paths.base_dir")).join(defaults::text("paths.state_dir"))
}

/// The engine installed in `owner`, the account's own state directory, when a run with the state directory `state` is not that
/// engine's (T-1243): a scratch install or daemon, which must leave what belongs to the live one alone. `None` for the account's own
/// run, and for a state directory moved for good, where no engine is left at the account's place.
pub fn other_engine(owner: &std::path::Path, state: &std::path::Path) -> Option<PathBuf> {
    let engine = owner.join(defaults::text("rollback.bin_dir")).join(defaults::text("rollback.bin_name"));
    (!ah_installrec::same_dir(owner, state) && engine.is_file()).then_some(engine)
}

/// The daemon socket path: inside the state dir when it fits, else a private per-user directory under the temp dir.
pub fn socket() -> PathBuf {
    socket_in(&dir())
}

/// The socket of the daemon that serves the account's own state directory (`<passwd home>/<base_dir>/<state_dir>`), whatever the
/// state-directory and home variables say: the owner-force ask of the command line goes only there, so an agent cannot point it at
/// a daemon of its own that holds forged consent. A test build (this crate's unit tests, the `test-hooks` feature the engine's
/// tests turn on) keeps the overrides, so no test reaches the real home. `None` when the account has no home.
pub fn owner_socket() -> Option<PathBuf> {
    if cfg!(any(test, feature = "test-hooks")) {
        return Some(socket());
    }
    let home = crate::limits::passwd_home()?;
    Some(socket_in(&PathBuf::from(home).join(defaults::text("paths.base_dir")).join(defaults::text("paths.state_dir"))))
}

/// The socket path of the daemon whose state directory is `d` (see [`socket`]).
pub fn socket_in(d: &std::path::Path) -> PathBuf {
    let max = defaults::num("paths.socket_max_len") as usize;
    let primary = d.join(defaults::text("paths.socket_file"));
    if primary.as_os_str().len() <= max {
        return primary;
    }
    // stable hash (not DefaultHasher): two builds must agree on the path or a handoff would double-spawn
    let name = format!("{:012x}{}", crate::health::fnv(&d.to_string_lossy()) & 0xffff_ffff_ffff, defaults::text("paths.short_socket_ext"));
    let private = format!("{}{}", defaults::text("paths.private_dir_prefix"), uid());
    // A filesystem root is not a temporary directory (read-only on macOS).
    // Keep this decision identical to the launcher before deriving the lock.
    if let Some(t) = defaults::env_var("tmpdir").filter(|t| std::path::Path::new(t) != std::path::Path::new("/")) {
        let p = PathBuf::from(t).join(&private).join(&name);
        if p.as_os_str().len() <= max {
            return p;
        }
    }
    PathBuf::from(defaults::text("paths.fallback_tmp")).join(private).join(name)
}

/// Lock file lives next to the socket so one lock guards exactly one socket.
pub fn lock_for(sock: &std::path::Path) -> PathBuf {
    let mut s = sock.as_os_str().to_os_string();
    s.push(defaults::text("paths.lock_suffix"));
    PathBuf::from(s)
}

/// The shipped rules file: `engine/rules.json` in the plugin (`paths.plugin_rules_file`), next to the defaults, so tuning a rule is
/// editing the plugin. `None` when no plugin root is known.
pub fn plugin_rules_file() -> Option<PathBuf> {
    defaults::root().map(|r| r.join(defaults::text("paths.plugin_rules_file")))
}

/// The user's rules file in the state directory (`rules.json` there). It is merged over the shipped rules by id (`layers.rs`);
/// it no longer replaces them.
pub fn user_rules_file() -> PathBuf {
    dir().join(defaults::text("paths.rules_file"))
}

/// The base rules file: the `AH_ENGINE_RULES` override (then it is the whole rule set), else the plugin's shipped file. The user's
/// files are layered over the shipped one by `layers::load_host_rules`. A path that does not exist is returned as is (an
/// unreadable rules file reads as the empty rule set, as before).
pub fn rules_file() -> PathBuf {
    if let Some(p) = defaults::env_var("rules") {
        return PathBuf::from(p);
    }
    plugin_rules_file().unwrap_or_else(user_rules_file)
}

/// The marketplace clone `update` pulls from and installs out of (the one source an "update available" notice may compare with),
/// and the note for an override that was ignored. `over` is the value of the override variable. Lives here so the wake watcher
/// (mesh) and the updater (ops) share it without the lower layer reaching up.
pub fn marketplace_dir(over: Option<&str>, home: &str) -> (String, String) {
    let rel = |key: &str| defaults::text(key);
    let mut marketplace = std::path::Path::new(home).join(rel("update.marketplace_rel")).components().collect::<PathBuf>().to_string_lossy().into_owned();
    let mut override_ignored = String::new();
    if let Some(o) = over {
        if o.starts_with('/') && std::fs::metadata(o).is_ok_and(|m| m.is_dir()) {
            marketplace = o.to_string();
        } else {
            override_ignored = defaults::render("update_msg.override_ignored", &[("path", &o)]);
        }
    }
    (marketplace, override_ignored)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(clippy::undocumented_unsafe_blocks)] // test-only env mutation; the single-thread audit is the FIXME beside each call
    fn long_dir_falls_back_under_limit_in_a_private_dir() {
        // single-threaded env mutation is fine: only this test touches AH_ENGINE_DIR in-process
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::set_var("AH_ENGINE_DIR", format!("/tmp/{}", "x".repeat(120))) };
        let s = socket();
        let s2 = socket();
        // FIXME: Audit that the environment access only happens in single-threaded code.
        unsafe { std::env::remove_var("AH_ENGINE_DIR") };
        assert!(s.as_os_str().len() <= defaults::num("paths.socket_max_len") as usize, "{:?}", s);
        assert_eq!(s, s2, "deterministic");
        assert!(s.to_string_lossy().contains(&format!("anti-hall-{}/", uid())), "{s:?}");
        assert!(s.to_string_lossy().ends_with(".sock"));
    }
    #[test]
    fn lock_next_to_socket() {
        assert_eq!(lock_for(std::path::Path::new("/a/e.sock")), PathBuf::from("/a/e.sock.lock"));
    }
}
