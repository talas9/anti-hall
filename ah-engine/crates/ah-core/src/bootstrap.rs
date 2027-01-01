//! Finding the configuration (D17, amended): the only facts the binary holds about it.
//!
//! The engine carries no settings, tables or messages; it reads them from the plugin's files at run time. To read the
//! first file it must know where the plugin is, and no file can say that about itself, so the handful of names below are
//! the one fixed layout the binary knows: where, relative to the plugin root, the defaults index lives, which environment
//! variables name the plugin root, and where the validated snapshot cache (see [`crate::defaults`]) is written.
//!
//! # Where the plugin root comes from (first hit wins)
//!
//! 0. `--plugin-root <dir>` on the command line (`doctor`): wins over everything below ([`set_root_flag`]).
//! 1. `AH_ENGINE_PLUGIN_ROOT`: the reliability wrapper exports it from its own location, so it is the plugin that is
//!    actually running; operators and tests can set it too.
//! 2. `CLAUDE_PLUGIN_ROOT`, then `PLUGIN_ROOT`: the variables the hosts export to hook commands.
//! 3. The root recorded in the snapshot cache by the last successful load (an invocation with no environment at all,
//!    such as `ah-engine status` from a terminal, still finds the plugin the daemon runs).
//! 4. The live plugin root recorded by the install routine in the state directory.
//! 5. A development checkout: walking up from the executable until a directory holds
//!    `plugins/anti-hall/engine/defaults/index.toml` (a `cargo build` tree inside the repository).
//!
//! `AH_ENGINE_PLUGIN_ROOT`, when set, is an explicit choice: if it has no `index.toml` the load fails (it is not replaced by
//! another plugin). The host variables count only when their root has one. If the chosen root then fails validation the load
//! fails too; later candidates are NOT tried, so a broken edit is never silently replaced by older files.
use std::path::{Path, PathBuf};

/// The defaults directory, relative to the plugin root.
pub const DEFAULTS_DIR: &str = "engine/defaults";
/// Generated release verification configuration, outside owner-editable defaults.
pub const INSTALL_CHECK_FILE: &str = "engine/install-check.toml";
/// The pristine copy of the shipped defaults, relative to the plugin root: a read-only sibling of [`DEFAULTS_DIR`],
/// byte-identical to it as shipped (a test keeps them equal), the last layer the loader falls back to before Node.
pub const PRISTINE_DIR: &str = "engine/defaults.pristine";
/// Versioned wire header of a pristine defaults bundle, needed before defaults can load.
pub const PRISTINE_BUNDLE_MAGIC: &str = "AH-PRISTINE\t2\n";
/// A record delimiter starts with this prefix, then a decimal discriminator and newline.
pub const PRISTINE_BUNDLE_ENTRY_PREFIX: &str = "|AH-ENTRY-";
/// A record ends with this marker immediately after its declared payload.
pub const PRISTINE_BUNDLE_ENTRY_END: &str = "|AH-END\n";
/// Prefix of the numbered pristine bundle files inside [`PRISTINE_DIR`].
pub const PRISTINE_BUNDLE_PREFIX: &str = "BUNDLE-";
/// Decimal ordinal width in generated bundle filenames (part of the on-disk layout).
pub const PRISTINE_BUNDLE_NUMBER_WIDTH: usize = 4;
/// The plugin's manifest, relative to the plugin root: its `version` keys the last-known-good copy of the defaults.
pub const PLUGIN_MANIFEST: &str = ".claude-plugin/plugin.json";
/// The last-known-good copies of the defaults inside the state directory (one subdirectory per stamp).
pub const LKG_DIR: &str = "defaults.lkg";
/// The stamp file inside a last-known-good subdirectory: what the copy is valid for.
pub const LKG_STAMP: &str = "STAMP";
/// The index file inside the defaults directory.
pub const INDEX_FILE: &str = "index.toml";
/// Environment variables naming the plugin root, in order of precedence.
pub const ROOT_ENVS: &[&str] = &["AH_ENGINE_PLUGIN_ROOT", "CLAUDE_PLUGIN_ROOT", "PLUGIN_ROOT"];
/// The installed thin client (`ah-hook`), relative to the home directory: what the doctor hands over to when the defaults cannot load
/// (its built-in diagnosis needs neither the engine nor its defaults and has its own texts). Like the other names in this file it is
/// needed before any defaults exist.
pub const CLIENT_REL: &str = ".anti-hall/ah-engine/bin/ah-hook";
/// The thin client's arguments that run its built-in diagnosis.
pub const CLIENT_DOCTOR_ARGS: &[&str] = &["doctor", "--builtin"];
/// The thin client's argument that names the plugin root.
pub const CLIENT_ROOT_ARG: &str = "--plugin-root";
/// The variable that carries the reason the defaults failed to load to the shell doctor.
pub const DEFAULTS_ERROR_ENV: &str = "AH_DOCTOR_DEFAULTS_ERROR";
/// The snapshot cache file inside the state directory.
pub const CACHE_FILE: &str = "defaults.cache";
/// The last-resort error note inside the state directory (written when no defaults could be loaded, so no log path exists).
pub const ERROR_FILE: &str = "defaults.error";
/// The install record, needed before defaults can be read (matches `routine.state_file`).
pub const INSTALL_FILE: &str = "install.json";
/// The install record field shared by the bootstrap reader and install writer.
pub const INSTALL_ROOT_FIELD: &str = "plugin_root";
/// The install record field holding the manifest pin: the SHA-256 of the recorded root's `defaults.pristine/index.sha256`, written
/// only by an owner install or update and recomputed at every read ([`owner_installed`]); equals `routine.manifest_field`.
pub const INSTALL_MANIFEST_FIELD: &str = "manifest_sha256";
/// The temporary-file suffix of an atomic write made before any defaults are loaded (the same as the shipped
/// `atomic.tmp_suffix`; a test keeps them equal).
pub const TMP_SUFFIX: &str = ".tmp";
/// The `getpwuid_r` buffer sizes of the passwd lookup that finds the install record ([`account_state_dir`]): the initial size when
/// sysconf reports none, and the cap. That lookup runs while the plugin root (and so every setting) is still being located, so it
/// cannot read `limits.passwd_buf_bytes` / `limits.passwd_buf_cap_bytes` (a settings read there re-enters `defaults::init` and
/// recursed until the stack overflowed); each equals its shipped setting, which a test keeps true.
pub const PASSWD_BUF_BYTES: usize = 16384;
/// See [`PASSWD_BUF_BYTES`].
pub const PASSWD_BUF_CAP_BYTES: usize = 1048576;
/// The install record's names as the one shared writer takes them (#1282): every engine reader and writer passes these.
pub const INSTALL_NAMES: ah_installrec::Names<'static> = ah_installrec::Names { file: INSTALL_FILE, root_field: INSTALL_ROOT_FIELD, tmp_suffix: TMP_SUFFIX };
/// The exit code that tells the reliability wrapper "the engine cannot answer, run the Node hooks" (the wrapper's protocol; it equals
/// the shipped `dispatch.defer_exit`, which a test keeps true). It is used when no defaults can be loaded, i.e. exactly when no
/// shipped setting can be read.
pub const UNAVAILABLE_EXIT: i32 = 75;
/// The state directory override (the same variable `env.dir` names in the defaults; a test keeps them equal).
const STATE_ENV: &str = "AH_ENGINE_DIR";
/// The home variable and the state directory below it (the same as `paths.base_dir` / `paths.state_dir`; a test keeps them equal).
pub const HOME_ENV: &str = "HOME";
const STATE_REL: [&str; 2] = [".anti-hall", "ah-engine"];

/// The engine state directory, before any defaults are loaded.
pub fn state_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os(STATE_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    // tests never touch the real home: without an explicit AH_ENGINE_DIR a unit test of this crate, or a test of another engine
    // crate that called `testkit::isolate()`, uses a scratch dir in target/
    if crate::testkit::isolated() {
        return Some(crate::repo::root().join("target").join("test-state"));
    }
    let home = std::env::var_os(HOME_ENV).filter(|h| !h.is_empty())?;
    Some(STATE_REL.iter().fold(PathBuf::from(home), |p, s| p.join(s)))
}

/// The base directory of the last-known-good copies.
pub fn lkg_dir() -> Option<PathBuf> {
    state_dir().map(|d| d.join(LKG_DIR))
}

/// [`state_dir`] for a request whose home is `home` (the REQUEST environment's HOME, not this process's): the explicit engine dir,
/// the test scratch dir, else `<home>/.anti-hall/ah-engine`. A mesh verb run for a caller writes the caller's engine state.
pub fn state_dir_for_home(home: Option<&str>) -> Option<PathBuf> {
    if let Some(d) = std::env::var_os(STATE_ENV).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    if crate::testkit::isolated() {
        return Some(crate::repo::root().join("target").join("test-state"));
    }
    let home = home.filter(|h| !h.is_empty())?;
    Some(STATE_REL.iter().fold(PathBuf::from(home), |p, s| p.join(s)))
}

/// The snapshot cache path.
pub fn cache_path() -> Option<PathBuf> {
    state_dir().map(|d| d.join(CACHE_FILE))
}

/// True when `root` holds a defaults index.
pub fn has_index(root: &Path) -> bool {
    index_path(root).is_file()
}

/// The index file of the plugin at `root`.
pub fn index_path(root: &Path) -> PathBuf {
    root.join(DEFAULTS_DIR).join(INDEX_FILE)
}

static ROOT_FLAG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Make `root` (from a `--plugin-root` flag) the plugin root of this process. It WINS over `AH_ENGINE_PLUGIN_ROOT` and the host
/// variables: an explicit flag on the command line is the most specific choice, and like the variable it is not replaced by
/// another plugin when it has no `index.toml`. Set once, before the defaults load.
pub fn set_root_flag(root: PathBuf) {
    crate::discard::harmless(ROOT_FLAG.set(root).map_err(|_| ())); // keep: a second call in one process changes nothing
}

/// The plugin root the caller chose on purpose: the `--plugin-root` flag, then a non-empty `AH_ENGINE_PLUGIN_ROOT`. The host
/// variables do not count (a host exports its own root to every hook). The install routine reads the tree it installs only
/// when nothing here is set (T-355): an explicit choice still wins.
pub fn explicit_root() -> Option<PathBuf> {
    ROOT_FLAG.get().cloned().or_else(|| ROOT_ENVS.first().and_then(std::env::var_os).filter(|v| !v.is_empty()).map(PathBuf::from))
}

/// The plugin root the environment names, if any: `AH_ENGINE_PLUGIN_ROOT` is an explicit choice, so when it is set it decides
/// (`Some(root)` whether or not the root is any good, so a wrong value is reported rather than silently replaced by a
/// different plugin); the host variables count only when their root holds a defaults index (a host may export its root for
/// an older plugin that has none).
pub fn env_root() -> Option<PathBuf> {
    if let Some(flag) = ROOT_FLAG.get() {
        return Some(flag.clone());
    }
    if let Some(own) = std::env::var_os(ROOT_ENVS[0]).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(own));
    }
    ROOT_ENVS[1..].iter().filter_map(std::env::var_os).filter(|v| !v.is_empty()).map(PathBuf::from).find(|r| has_index(r))
}

/// The first plugin root in the lookup order above. `cache_root` is the root the cache records. `None` when no candidate
/// holds a defaults index (or the explicit `AH_ENGINE_PLUGIN_ROOT` does not).
pub fn locate_root(cache_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(r) = env_root() {
        return has_index(&r).then_some(r);
    }
    cache_root.map(Path::to_path_buf).filter(|r| has_index(r)).or_else(installed_root).or_else(dev_checkout)
}

fn installed_root() -> Option<PathBuf> {
    // the record's one directory ([`owner_state_dir`]), the same every writer and the role gate use: never the `AH_ENGINE_DIR` one
    let text = std::fs::read_to_string(owner_state_dir()?.join(INSTALL_FILE)).ok()?;
    let record: serde_json::Value = serde_json::from_str(&text).ok()?;
    let root = PathBuf::from(record.get(INSTALL_ROOT_FIELD)?.as_str()?);
    (!root.as_os_str().is_empty() && has_index(&root)).then_some(root)
}

/// A test build (this crate's unit tests, the `test-hooks` feature): `scripts/build.sh` refuses the feature in a shipped binary.
pub const TEST_BUILD: bool = cfg!(any(test, feature = "test-hooks"));

/// The account's OWN engine state directory, chosen by nothing the caller's environment says (#1282): the home directory of the
/// process's real user from the user database (never `HOME`), then `.anti-hall/ah-engine` (never `AH_ENGINE_DIR`). The same
/// directory [`crate::paths::owner_socket`] reaches the daemon in. A test build (the `test-hooks` feature, which `scripts/build.sh`
/// refuses in a shipped binary) uses the isolated [`state_dir`] instead, so a test points it at a scratch install record and never
/// reads the real home.
pub fn owner_state_dir() -> Option<PathBuf> {
    if cfg!(any(test, feature = "test-hooks")) {
        return state_dir();
    }
    account_state_dir()
}

/// What [`owner_state_dir`] answers in a shipped build: `.anti-hall/ah-engine` under the real user's home from the user database.
/// Public, and never switched off by a test build, so a test can run the real lookup in a process whose defaults are not loaded.
/// It reads no setting: it is on the path that locates the settings ([`locate_root`] via [`installed_root`]).
pub fn account_state_dir() -> Option<PathBuf> {
    let home = crate::limits::passwd_home_sized(PASSWD_BUF_BYTES, PASSWD_BUF_CAP_BYTES).filter(|h| !h.is_empty())?;
    Some(STATE_REL.iter().fold(PathBuf::from(home), |p, s| p.join(s)))
}

/// The last-known-good base of [`owner_state_dir`].
pub fn owner_lkg_dir() -> Option<PathBuf> {
    owner_state_dir().map(|d| d.join(LKG_DIR))
}

/// Where the hosts keep the hook configuration naming the plugin root their hooks run from (#1282), relative to the account's home:
/// the source of [`recorded_root`]. Compiled in like the other names here, because it decides which plugin's settings are trusted, so
/// it cannot come from settings a caller's plugin root chose; each value equals its shipped setting (`routine.live_hook_files`'s
/// global entry, `routine.live_hook_command_key`, `routine.live_hook_marker`, `routine.live_hook_home_vars`,
/// `routine.live_hook_tilde`, `routine.live_hook_depth`, `routine.installed_json`, `routine.plugin_key`'s plugin name), which a
/// test keeps true. (The thin client no longer carries a copy: only an owner-run engine command writes the record, #1272.)
pub const LIVE_HOOKS: ah_installrec::LiveHooks<'static> = ah_installrec::LiveHooks {
    hook_files: &[".codex/hooks.json"],
    command_key: "command",
    marker: "/hooks/install.sh",
    home_vars: &["${HOME}", "$HOME"],
    tilde: "~",
    depth: 2,
    registry: ".claude/plugins/installed_plugins.json",
    registry_plugins: "plugins",
    registry_path: "installPath",
    plugin_name: "anti-hall",
    enabled_file: ".claude/settings.json",
    enabled_key: "enabledPlugins",
};

/// The account's home directory, chosen by nothing the caller's environment says: the real user's home from the user database
/// (never `HOME`). A test build (the `test-hooks` feature) reads the isolated `HOME` instead, so a test points it at fake host
/// settings and never reads the real home.
pub fn owner_home() -> Option<PathBuf> {
    if cfg!(any(test, feature = "test-hooks")) {
        return std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    }
    crate::limits::passwd_home().filter(|h| !h.is_empty()).map(PathBuf::from)
}

/// THE plugin root an install record may name (#1282), the one source of truth every writer and the role gate share: the root the
/// host's own hook configuration runs hooks from ([`LIVE_HOOKS`] under the account's home, [`ah_installrec::live_root`]), canonical,
/// with a defaults index. No variable, flag, development checkout, state directory override or record field chooses it; an agent
/// can change it only by editing the host's settings. `None`: nothing resolves (an installer then writes no root).
pub fn recorded_root() -> Option<PathBuf> {
    recorded_root_source().map(|(r, _)| r)
}

/// [`recorded_root`] with the source that resolved it, for a writer that must not let a registry choice replace a recorded root
/// (`routine::record_live_root_for_owner`).
pub fn recorded_root_source() -> Option<(PathBuf, ah_installrec::Source)> {
    ah_installrec::live_root_source(&LIVE_HOOKS, &owner_home()?, &has_index)
}

/// [`recorded_root`] for the host files under `home`.
pub fn recorded_root_in(home: &Path) -> Option<PathBuf> {
    ah_installrec::live_root(&LIVE_HOOKS, home, &has_index)
}

/// The one root the enabled Claude plugin registry entries under `home` name (`None`: none, or more than one).
pub fn registry_root_in(home: &Path) -> Option<PathBuf> {
    let mut roots = ah_installrec::registry_roots(&LIVE_HOOKS, home, &has_index);
    if roots.len() == 1 { roots.pop() } else { None }
}

/// The roots of the enabled Claude plugin registry entries when more than one distinct root is enabled (#1282 R10): the registry cannot
/// say which plugin runs, so [`recorded_root`] names none. Empty when at most one root is enabled.
pub fn registry_conflict() -> Vec<PathBuf> {
    let Some(home) = owner_home() else { return Vec::new() };
    let roots = ah_installrec::registry_roots(&LIVE_HOOKS, &home, &has_index);
    if roots.len() > 1 { roots } else { Vec::new() }
}

/// What the account's own install record says about the installed plugin, judged at read time (#1282).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// The record names a plugin root, it is still [`recorded_root`] (canonical) and its manifest pin still matches.
    Trusted(PathBuf),
    /// No record names a root (missing, unreadable, broken, or no root field). Untrusted for agents.
    NoRecord,
    /// The record names a root that is not [`recorded_root`] now (or nothing resolves, or it has no defaults index), or its manifest
    /// pin is missing or does not match the root's manifest: planted, out of date or edited, never trusted. Only an owner-run
    /// install or update refreshes it ([`StaleWhy`] says which).
    Stale,
}

/// Why a record read as [`Installed::Stale`], for the doctor's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleWhy {
    /// The recorded root is not the host's live hook root (a plugin update moved the folder, or the record was planted).
    Root,
    /// The record has no manifest pin (a record written before the pin existed): stale for agents until the next owner update.
    NoPin,
    /// The manifest pin does not match the recorded root's `defaults.pristine/index.sha256` now. The pin covers that one file only:
    /// the owner-editable `defaults/*.toml` and the last-known-good copies are NOT covered (a known limit, #1319).
    Manifest,
}

/// The manifest pin of the plugin at `root`: the SHA-256 of its `defaults.pristine/index.sha256`. `None`: no manifest there.
pub fn manifest_pin(root: &Path) -> Option<String> {
    std::fs::read(crate::defaults::Manifest::path(root)).ok().map(|b| crate::hex::sha256_hex(&b))
}

/// [`Installed`] for the account's own install record ([`owner_state_dir`]), with why a stale one is stale.
pub fn owner_installed_why() -> (Installed, Option<StaleWhy>) {
    let Some(state) = owner_state_dir() else { return (Installed::NoRecord, None) };
    let Some(rec) = ah_installrec::root(&state, &INSTALL_NAMES) else { return (Installed::NoRecord, None) };
    let live = match recorded_root() {
        Some(live) if has_index(&rec) && same_root(&rec, &live) => live,
        _ => return (Installed::Stale, Some(StaleWhy::Root)),
    };
    let pinned = ah_installrec::read(&state, &INSTALL_NAMES).and_then(|m| m.get(INSTALL_MANIFEST_FIELD).and_then(|v| v.as_str().map(str::to_string)));
    match (pinned, manifest_pin(&live)) {
        (None, _) => (Installed::Stale, Some(StaleWhy::NoPin)),
        (Some(p), Some(now)) if p == now => (Installed::Trusted(live), None),
        _ => (Installed::Stale, Some(StaleWhy::Manifest)),
    }
}

/// [`Installed`] for the account's own install record ([`owner_state_dir`]).
pub fn owner_installed() -> Installed {
    owner_installed_why().0
}

static OWNER_CALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Record whether THIS process was started by the owner (a human terminal caller, or a call that consumed an owner-force grant): set
/// once by the command line's role gate. Nothing but an owner call may move the install record's plugin root (#1272); a process the
/// gate never judged (a hook, the daemon, a library caller) stays not-owner.
pub fn set_owner_call(owner: bool) {
    OWNER_CALL.store(owner, std::sync::atomic::Ordering::SeqCst);
}

/// Whether this process is an owner call ([`set_owner_call`]).
pub fn owner_call() -> bool {
    OWNER_CALL.load(std::sync::atomic::Ordering::SeqCst)
}

/// The INSTALLED plugin root (#1282): the root the account's own install record names, only while it still equals [`recorded_root`]
/// ([`owner_installed`]). No flag, no plugin-root variable and no state directory override chooses it, so the role gate and the
/// Primary proof read their harness files and settings from here. `None`: no trusted record.
pub fn owner_installed_root() -> Option<PathBuf> {
    match owner_installed() {
        Installed::Trusted(r) => Some(r),
        Installed::NoRecord | Installed::Stale => None,
    }
}

/// Whether the account's own install record ([`owner_state_dir`]) is there but broken (not a JSON object): the role gate warns about
/// it on every read, and the next installer or migration replaces it (#1282).
pub fn owner_record_unparseable() -> bool {
    owner_state_dir().is_some_and(|d| ah_installrec::load(&d, &INSTALL_NAMES) == ah_installrec::Record::Unparseable)
}

/// Whether `a` and `b` name the same directory (canonical paths; an unreadable one is compared as given).
pub fn same_root(a: &Path, b: &Path) -> bool {
    ah_installrec::same_dir(a, b)
}

fn dev_checkout() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).take(8).map(|a| a.join("plugins").join("anti-hall")).find(|r| has_index(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_error_writer_matches_the_diagnostic_reader() {
        assert_eq!(crate::defaults::text("install.file_defaults_error"), ERROR_FILE);
    }

    #[test]
    fn the_install_record_names_match_the_shipped_settings() {
        assert_eq!(crate::defaults::text("routine.state_file"), INSTALL_FILE);
        assert_eq!(crate::defaults::text("routine.manifest_field"), INSTALL_MANIFEST_FIELD);
        assert_eq!(crate::defaults::text("updater.install_record_file"), INSTALL_FILE);
    }

    /// The thin client resolves the record's directory with its own copy of the passwd lookup (`ah-launcher`, `install::record_dir`);
    /// its buffer sizes are the engine's (#1272).
    #[test]
    fn the_thin_clients_passwd_lookup_uses_the_engines_buffer_sizes() {
        for (launcher, engine) in [("launcher.passwd_buf_bytes", "limits.passwd_buf_bytes"), ("launcher.passwd_buf_cap_bytes", "limits.passwd_buf_cap_bytes")] {
            assert_eq!(crate::defaults::num(launcher), crate::defaults::num(engine), "{launcher}");
        }
    }

    #[test]
    fn the_live_hook_names_match_the_shipped_settings() {
        use crate::defaults::{list, num, text};
        let home = text("routine.home_token");
        let l = LIVE_HOOKS;
        for f in l.hook_files {
            assert!(list("routine.live_hook_files").contains(&format!("{home}/{f}").as_str()), "{f}");
        }
        assert_eq!(text("routine.live_hook_command_key"), l.command_key);
        assert_eq!(text("routine.live_hook_marker"), l.marker);
        assert_eq!(list("routine.live_hook_home_vars"), l.home_vars);
        assert_eq!(text("routine.live_hook_tilde"), l.tilde);
        assert_eq!(num("routine.live_hook_depth"), u64::from(l.depth));
        assert_eq!(text("routine.installed_json"), format!("{home}/{}", l.registry));
        assert!(text("routine.plugin_key").starts_with(&format!("{}@", l.plugin_name)));
        assert_eq!(text("guardkit.claude_settings_file"), l.enabled_file);
        assert_eq!(text("wake_watch.enabled_plugins_field"), l.enabled_key);
    }

    #[test]
    fn the_role_guards_text_lists_cover_every_plugin_root_variable_and_the_flag() {
        // the hook's defence-in-depth text check (#1141 P1-B) names every way the engine takes a plugin root (#1282 is the fix)
        let env = crate::defaults::list("mesh_write.roles_guarded_env");
        let covers = |name: &str| env.iter().any(|g| g.strip_suffix('*').map_or(*g == name, |prefix| name.starts_with(prefix)));
        for name in ROOT_ENVS {
            assert!(covers(name), "{name} is missing from mesh_write.roles_guarded_env");
        }
        assert!(crate::defaults::list("mesh_write.roles_guarded_flags").contains(&CLIENT_ROOT_ARG), "{CLIENT_ROOT_ARG}");
    }

    #[test]
    fn the_state_dir_matches_the_shipped_path_settings() {
        // single-threaded env mutation is fine: these names are not read by another in-process test
        let home = crate::defaults::env_var("home");
        assert_eq!(crate::defaults::env_name("dir"), STATE_ENV);
        assert_eq!(crate::defaults::env_name("home"), HOME_ENV);
        assert_eq!(crate::defaults::text("paths.base_dir"), STATE_REL[0]);
        assert_eq!(crate::defaults::text("paths.state_dir"), STATE_REL[1]);
        assert!(home.is_none() || state_dir().is_some() || crate::defaults::env_var("dir").is_some());
        assert_eq!(crate::defaults::num("dispatch.defer_exit") as i32, UNAVAILABLE_EXIT);
        assert_eq!(crate::defaults::text("atomic.tmp_suffix"), TMP_SUFFIX);
        assert_eq!(crate::defaults::num("limits.passwd_buf_bytes") as usize, PASSWD_BUF_BYTES);
        assert_eq!(crate::defaults::num("limits.passwd_buf_cap_bytes") as usize, PASSWD_BUF_CAP_BYTES);
    }

    #[test]
    fn the_dev_checkout_is_found_from_the_test_binary() {
        let exe = std::env::current_exe().unwrap();
        let local = crate::repo::root().join("target");
        if exe.starts_with(&local) {
            assert!(dev_checkout().is_some(), "an in-checkout target tree finds the repository");
        } else {
            assert!(dev_checkout().is_none(), "an external target tree cannot identify a checkout by ancestry");
        }
    }

    #[test]
    fn no_unit_test_resolves_the_engine_dir_to_the_real_home() {
        let real = dirs_home();
        for (what, dir) in [("bootstrap::state_dir", state_dir().unwrap()), ("paths::dir", crate::paths::dir())] {
            assert!(
                dir.starts_with(crate::repo::root().join("target")) || std::env::var_os(STATE_ENV).is_some(),
                "{what} = {} is not a scratch dir",
                dir.display()
            );
            if let Some(h) = &real {
                assert!(!dir.starts_with(STATE_REL.iter().fold(h.clone(), |p, s| p.join(s))), "{what} = {} is inside the real home's state", dir.display());
            }
        }
    }

    fn dirs_home() -> Option<PathBuf> {
        std::env::var_os(HOME_ENV).map(PathBuf::from).filter(|h| !h.as_os_str().is_empty())
    }

    #[test]
    fn tests_read_this_checkout_and_a_scratch_state_dir_never_the_real_home() {
        // `.cargo/config.toml` pins both for every test; without it the snapshot cache in the real home names the installed plugin
        let plugin = crate::repo::root().join("../plugins/anti-hall").canonicalize().unwrap();
        crate::defaults::init().expect("defaults load in a test");
        let root = crate::defaults::root().expect("a loaded root");
        assert_eq!(root.canonicalize().unwrap(), plugin, "a test loaded the plugin at {}", root.display());
        let state = state_dir().expect("a state dir");
        // `state_dir` puts the scratch dir under the checkout's `target/` whatever CARGO_TARGET_DIR is (a lane builds outside the checkout)
        let target = crate::repo::root().join("target");
        assert!(state.starts_with(&target), "state dir {} is outside {}", state.display(), target.display());
    }
}
