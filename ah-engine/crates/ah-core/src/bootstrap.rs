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
//! `AH_ENGINE_PLUGIN_ROOT`, when set, is an explicit choice: if it has neither `index.toml` nor a release-verified replacement, the load fails (it is not replaced by
//! another plugin). The host variables count only when their root has one. If the chosen root then fails validation the load
//! fails too; later candidates are NOT tried, so a broken edit is never silently replaced by older files.
use std::path::{Path, PathBuf};

/// SHA-256 of the complete shipped manifest for this engine release. Updated by `ah-regen`.
pub const PRISTINE_MANIFEST_SHA256: &str = "6a9e7ba15e060ba24e0adc08ddfbe25085f68d100d45cf4e82364e453062b00d";

/// Release tag whose source files match this engine's manifest commitment. Updated by `ah-regen`.
pub const PRISTINE_RELEASE_TAG: &str = "v0.307.5";
/// Independent transport policy available when the editable defaults cannot load.
pub const RELEASE_REPAIR_CONFIG: &str = "engine/defaults-recovery.toml";
/// SHA-256 of the release's independent recovery policy. Updated by `ah-regen`.
pub const RELEASE_REPAIR_CONFIG_SHA256: &str = "beae141a2262d241002884ac0db8b8be8f179c185b0e12d0c08504b3930527ec";
/// Exact byte length of the release's independent recovery policy. Updated by `ah-regen`.
pub const RELEASE_REPAIR_CONFIG_BYTES: u64 = 272;

/// Recovery command available when neither defaults nor recovery transport can load.
pub const DEFAULTS_REPAIR_SOURCE_HINT: &str = "ah-hook doctor --repair --release-root <matching-release-directory>";

/// The defaults directory, relative to the plugin root.
pub const DEFAULTS_DIR: &str = "engine/defaults";
/// The pristine copy of the shipped defaults, relative to the plugin root: a read-only sibling of [`DEFAULTS_DIR`],
/// byte-identical to it as shipped (a test keeps them equal), the last layer the loader falls back to before Node.
pub const PRISTINE_DIR: &str = "engine/defaults.pristine";
/// The plugin's manifest, relative to the plugin root: its `version` keys the last-known-good copy of the defaults.
pub const PLUGIN_MANIFEST: &str = ".claude-plugin/plugin.json";
/// The last-known-good copies of the defaults inside the state directory (one subdirectory per stamp).
pub const LKG_DIR: &str = "defaults.lkg";
/// Content-addressed shipped defaults, relative to the engine state directory. Needed before defaults can load.
pub const PRISTINE_STORE_DIR: &str = "defaults.pristine.d/objects";
/// The stamp file inside a last-known-good subdirectory: what the copy is valid for.
pub const LKG_STAMP: &str = "STAMP";
/// The index file inside the defaults directory.
pub const INDEX_FILE: &str = "index.toml";
/// The defaults file containing the CLI help protocol, needed before startup maintenance can write.
pub const ENGINE_FILE: &str = "engine.toml";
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
/// Bootstrap telemetry for defaults failures before any configured event-log path can be loaded.
pub const DEFAULTS_EVENT_FILE: &str = "defaults.events.log";
/// Stable serialization lock for failure records, available before settings can load.
pub const DEFAULTS_EVENT_LOCK_FILE: &str = "defaults.events.lock";
/// A structured stderr line identifying an unavailable verified defaults source.
pub const DEFAULTS_UNAVAILABLE_MARKER: &str = "defaults_no_pristine";
/// Stable repair action accepted before defaults can load.
pub const DEFAULTS_STORE_REPAIR_ID: &str = "defaults-store-restore";
/// Explicit digest-verified source tree for an offline defaults store repair.
pub const RELEASE_ROOT_ARG: &str = "--release-root";
/// Repair diagnostic available when no configurable message can be loaded.
pub const DEFAULTS_REPAIR_NO_ROOT: &str = "ah-engine: defaults store repair requires --plugin-root <installed-plugin>";
/// Successful recovery diagnostic before defaults can load again.
pub const DEFAULTS_REPAIR_DONE: &str = "ah-engine: verified release defaults store restored; retry the interrupted operation";
/// Repair failure diagnostic before defaults can load.
pub const DEFAULTS_REPAIR_FAILED: &str = "ah-engine: defaults store repair failed";
/// The install record, needed before defaults can be read (matches `routine.state_file`).
pub const INSTALL_FILE: &str = "install.json";
/// The install record field shared by the bootstrap reader and install writer.
pub const INSTALL_ROOT_FIELD: &str = "plugin_root";
/// The temporary-file suffix of an atomic write made before any defaults are loaded (the same as the shipped
/// `atomic.tmp_suffix`; a test keeps them equal).
pub const TMP_SUFFIX: &str = ".tmp";
/// The exit code handing an unanswered call back to the launcher (equal to the shipped `dispatch.defer_exit`).
/// Missing verified defaults also emit [`DEFAULTS_UNAVAILABLE_MARKER`], allowing the launcher to reject that invocation.
/// A plain deferral follows the launcher's existing unreachable-engine policy.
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

/// The plugin root the environment names, if any: `AH_ENGINE_PLUGIN_ROOT` is an explicit choice, so when it is set it decides
/// (`Some(root)` whether or not the root is any good, so a wrong value is reported rather than silently replaced by a
/// different plugin); the host variables count only when their root holds a defaults index (a host may export its root for
/// an older plugin that has none).
pub fn env_root() -> Option<PathBuf> {
    if let Some(flag) = ROOT_FLAG.get() {
        return Some(flag.clone());
    }
    let (own_env, host_envs) = ROOT_ENVS.split_first()?;
    if let Some(own) = std::env::var_os(own_env).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(own));
    }
    host_envs.iter().filter_map(std::env::var_os).filter(|v| !v.is_empty()).map(PathBuf::from).find(|r| has_index(r))
}

/// The first plugin root in the lookup order above. `cache_root` is the root the cache records. `None` when no candidate
/// holds a defaults index or a release-verified replacement (or the explicit choice holds neither).
pub fn locate_root(cache_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(r) = env_root() {
        return root_available(&r).then_some(r);
    }
    cache_root.map(Path::to_path_buf).filter(|r| root_available(r)).or_else(installed_root).or_else(dev_checkout)
}

/// Root discovery for explicit repair also accepts a recorded directory whose bootstrap index is missing.
/// No defaults are read or written here; the repair itself must verify its full release inventory and source bytes.
pub fn locate_repair_root(cache_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = env_root() {
        return root.is_dir().then_some(root);
    }
    cache_root.map(Path::to_path_buf).filter(|root| root.is_dir()).or_else(|| installed_candidate().filter(|root| root.is_dir())).or_else(dev_checkout)
}

fn root_available(root: &Path) -> bool {
    has_index(root) || crate::defaults::Manifest::load(root).is_some_and(|manifest| manifest.has_release_index())
}

fn installed_root() -> Option<PathBuf> {
    let root = installed_candidate()?;
    root_available(&root).then_some(root)
}

fn installed_candidate() -> Option<PathBuf> {
    let text = std::fs::read_to_string(state_dir()?.join(INSTALL_FILE)).ok()?;
    let record: serde_json::Value = serde_json::from_str(&text).ok()?;
    let root = PathBuf::from(record.get(INSTALL_ROOT_FIELD)?.as_str()?);
    (!root.as_os_str().is_empty()).then_some(root)
}

fn dev_checkout() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).take(8).map(|a| a.join("plugins").join("anti-hall")).find(|r| has_index(r))
}

#[cfg(test)]
mod tests {
    use super::*;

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
