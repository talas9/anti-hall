//! Config layering, watching and atomic hot-swap (D18, the file part; config-in-DB is planned with the storage phase).
//!
//! # Layers
//!
//! Every shipped setting (the plugin's `engine/defaults/*.toml`, read AT RUN TIME through `defaults.rs`: at start-up, on plugin update
//! and on file change; nothing is compiled in, `build.rs` only collects the key names as a schema) is resolved from these sources, highest first.
//! The order mirrors `get()` in `plugins/anti-hall-node/hooks/lib/settings.js` (env, then `settings.json`, then the tiers
//! below the file, then the default), with the engine's own TOML in the slot Node gives to its "below the file" tiers:
//!
//! 1. **env**: the setting's own `env` variable (numeric settings only, as `defaults::num` already did).
//! 2. **`settings.json`**: `<home>/.anti-hall/settings.json`, the file `settings.js` reads. A setting
//!    `section.key` is read as `settings[section]` then `lookup(.., key)`, which accepts the flat form
//!    (`{"daemon": {"idle_exit_s": 5}}`) and the dotted-nested form, exactly like Node's `lookup()`. Values are coerced
//!    like Node's `coerceValue()`: trimmed, empty and wrong-typed values fall through to the next layer, numbers are
//!    CLAMPED to `min`/`max`, booleans accept the token sets in `config.true_tokens`/`config.false_tokens`.
//! 3. **user TOML**: at startup reject individual settings or entire hook rows. On live edits skip
//!    unknown names and unchanged rejected rows. A newly invalid edit keeps the last good layers. Validation remains strict.
//! 4. **shipped default**.
//!
//! Node's "plugin option" and "legacy file" tiers do not exist for engine settings (no engine setting declares a
//! `pluginOption` or `legacy` source), so there is nothing to mirror there.
//!
//! One deliberate difference: Node's `load()` reads a corrupt `settings.json` as `{}` (fail-open for a one-shot hook
//! process). A long-lived daemon that watched the file would then swap to defaults while the user is mid-edit, so here
//! an unreadable or corrupt `settings.json` is an INVALID config and the last good one stays active.
//!
//! # Hot-swap
//!
//! The daemon holds an `Arc<Snapshot>` behind an `RwLock` (the lock is held only to clone or replace the `Arc`, never
//! across I/O or evaluation). A request takes one snapshot when it starts and uses it throughout, so it sees the old
//! config or the new one entirely. A reload parses and validates everything first and swaps only on success; on a
//! rejected edit the old snapshot stays and `config_invalid` is logged. Settings listed in `config.restart_only` keep their
//! running value until the next start (the edit is reported as `pending_restart`).
//!
//! # Every read is the effective value (#195)
//!
//! `defaults::num`/`text`/`list`/`raw` answer what these layers resolve to, not only the shipped value: the daemon's store
//! ([`ConfigStore::load`]) installs every snapshot it swaps in as the `defaults` overlay (the settings a FILE supplies; the env
//! layer is read by `defaults::num` itself), and any other process reads both files once at start
//! ([`install_process_overlay`]). Settings in `config.locked` resolve to the shipped value whatever the files say.
//!
//! Watching is by polling file metadata (mtime, size, inode) every `config.watch_ms`, with a `config.debounce_ms`
//! settle time. Why not `notify`: it needs one dependency tree per OS (FSEvents, kqueue, inotify), has no good story
//! for a file that is deleted and re-created by an atomic-rename editor, and the watched set is two tiny files.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - text that does not parse or decode is the absent value (Node Number()/JSON.parse catch parity)
// - an unset or non-UTF-8 variable is an unset one
// - an unreadable optional file is the same as an absent one (fail-open, as Node's try/catch)
// A failure that must be seen goes through `crate::discard` instead.

use crate::config::Config;
use crate::defaults::{self, Entry, V};
use crate::{health, paths};
use serde_json::{Map, Value as Json, json};
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Deref;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "test-hooks"))]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime};

/// Why a config file was rejected.
#[derive(Debug)]
pub enum ConfigError {
    /// The file exists but could not be read.
    Io {
        /// The file.
        path: PathBuf,
        /// The OS error.
        source: std::io::Error,
    },
    /// The text is not valid TOML (user file) or JSON (settings file).
    Parse {
        /// The file.
        path: PathBuf,
        /// The parser's message.
        message: String,
    },
    /// `settings.json` parsed but its top level is not an object.
    NotObject(PathBuf),
    /// The user file names a setting that does not exist.
    UnknownKey {
        /// The file.
        path: PathBuf,
        /// The dotted key.
        key: String,
    },
    /// A known setting contains an invalid field. Live edits must keep the previous setting.
    UnknownField {
        /// The file.
        path: PathBuf,
        /// The dotted field path.
        key: String,
    },
    /// A value has the wrong type for its setting.
    Type {
        /// The file.
        path: PathBuf,
        /// The dotted key.
        key: String,
        /// What the setting holds.
        expected: &'static str,
        /// What the file gave.
        found: &'static str,
    },
    /// A number is outside the setting's `min`/`max`.
    Range {
        /// The file.
        path: PathBuf,
        /// The dotted key.
        key: String,
        /// The value given.
        value: i64,
        /// Lower bound.
        min: i64,
        /// Upper bound.
        max: i64,
    },
    /// A TOML value of a kind settings cannot hold (a date).
    Unsupported {
        /// The file.
        path: PathBuf,
        /// The dotted key.
        key: String,
    },
    /// The user file sets a setting listed in `config.locked` (a key the files may not change).
    Locked {
        /// The file.
        path: PathBuf,
        /// The dotted key.
        key: String,
    },
    /// A removed event, entry, or member of an event's order list.
    UnknownHook {
        /// Owner file.
        path: PathBuf,
        /// Dotted row path.
        key: String,
        /// The missing name and its context.
        detail: String,
    },
    /// An `[events.*]` or `[entries.*]` section (hook configuration, D87) is invalid.
    Hooks {
        /// The file.
        path: PathBuf,
        /// The dotted key.
        key: String,
        /// What is wrong, as shipped message text.
        detail: String,
    },
}

impl ConfigError {
    /// A whole file could not be loaded, as distinct from one rejected override.
    pub fn file_error(&self) -> bool {
        matches!(self, Self::Parse { .. } | Self::Io { .. } | Self::NotObject(_))
    }

    /// The affected setting or hook row. Whole-file errors have no key.
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Io { .. } | Self::Parse { .. } | Self::NotObject(_) => None,
            Self::Type { key, .. }
            | Self::Range { key, .. }
            | Self::UnknownKey { key, .. }
            | Self::UnknownField { key, .. }
            | Self::Unsupported { key, .. }
            | Self::Locked { key, .. }
            | Self::Hooks { key, .. }
            | Self::UnknownHook { key, .. } => Some(key),
        }
    }

    /// Reason and key for replies and logs, without source lines or rejected values.
    pub fn brief(&self) -> String {
        match self.key() {
            Some(key) => format!("{}: {key}", self.code()),
            None => self.code().to_string(),
        }
    }

    /// Stable short code for the event log and `status` (never parse `Display`).
    pub fn code(&self) -> &'static str {
        match self {
            ConfigError::Io { .. } => "io",
            ConfigError::Parse { .. } => "parse",
            ConfigError::NotObject(_) => "not_object",
            ConfigError::UnknownKey { .. } | ConfigError::UnknownField { .. } => "unknown_key",
            ConfigError::Type { .. } => "type",
            ConfigError::Range { .. } => "range",
            ConfigError::Unsupported { .. } => "unsupported",
            ConfigError::Locked { .. } => "locked",
            ConfigError::Hooks { .. } => "hooks",
            ConfigError::UnknownHook { .. } => "unknown_hook",
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let r = |k: &str, a: &[(&str, &dyn fmt::Display)]| defaults::render(k, a);
        f.write_str(&match self {
            ConfigError::Io { path, source } => r("msg.cfg_err_io", &[("path", &path.display()), ("err", source)]),
            ConfigError::Parse { path, message } => r("msg.cfg_err_parse", &[("path", &path.display()), ("err", message)]),
            ConfigError::NotObject(path) => r("msg.cfg_err_not_object", &[("path", &path.display())]),
            ConfigError::UnknownKey { path, key } | ConfigError::UnknownField { path, key } => {
                r("msg.cfg_err_unknown", &[("path", &path.display()), ("key", key)])
            }
            ConfigError::Type { path, key, expected, found } => {
                r("msg.cfg_err_type", &[("path", &path.display()), ("key", key), ("expected", expected), ("found", found)])
            }
            ConfigError::Range { path, key, value, min, max } => {
                r("msg.cfg_err_range", &[("path", &path.display()), ("key", key), ("value", value), ("min", min), ("max", max)])
            }
            ConfigError::Locked { path, key } => r("msg.cfg_err_locked", &[("path", &path.display()), ("key", key)]),
            ConfigError::UnknownHook { path, key, detail } | ConfigError::Hooks { path, key, detail } => {
                r("msg.cfg_err_hooks", &[("path", &path.display()), ("key", key), ("detail", detail)])
            }
            ConfigError::Unsupported { path, key } => {
                r("msg.cfg_err_unsupported", &[("path", &path.display()), ("key", key), ("found", &defaults::text("msg.cfg_type_other"))])
            }
        })
    }
}

impl std::error::Error for ConfigError {}

/// Which layer a resolved value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The shipped default.
    Default,
    /// The user TOML in the state directory.
    UserFile,
    /// anti-hall's `settings.json`.
    Settings,
    /// The setting's environment variable.
    Env,
    /// The session's project file (`layers.rs`), tighten-only.
    Project,
}

impl Source {
    /// The name used in `config --json`.
    pub fn name(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::UserFile => "config_toml",
            Source::Settings => "settings",
            Source::Env => "env",
            Source::Project => "project",
        }
    }
}

/// One setting's effective value and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// The value.
    pub value: Json,
    /// The layer that supplied it.
    pub source: Source,
}

/// The two files the layers read, as found on disk (`settings` is `None` when no home directory is known).
#[derive(Debug, Clone)]
pub struct Paths {
    /// The engine's own user TOML.
    pub user: PathBuf,
    /// anti-hall's `settings.json`.
    pub settings: Option<PathBuf>,
}

impl Paths {
    /// The files for this process: the `AH_ENGINE_CONFIG` / `AH_ENGINE_SETTINGS` overrides, else the state directory
    /// and `<home>/<base_dir>/settings.json`.
    pub fn from_env() -> Paths {
        let user = defaults::env_var("config").map(PathBuf::from).unwrap_or_else(|| paths::dir().join(defaults::text("config.user_file")));
        let settings = defaults::env_var("settings").map(PathBuf::from).or_else(|| {
            let home = defaults::env_var("home").filter(|h| !h.is_empty())?;
            Some(PathBuf::from(home).join(defaults::text("paths.base_dir")).join(defaults::text("config.settings_file")))
        });
        Paths { user, settings }
    }
}

/// The parsed, validated contents of both files (before layering).
#[derive(Debug, Clone, Default)]
pub struct Layers {
    /// `settings.json` as read (`Null` when absent).
    pub settings: Json,
    /// The user TOML flattened to `dotted.key -> value` (already validated).
    pub user: BTreeMap<String, Json>,
    /// The `[events.*]` / `[entries.*]` hook configuration of the user TOML (already validated, D87).
    pub hooks: crate::hookcfg::Layer,
}

/// Every setting resolved through the layers.
#[derive(Debug, Clone)]
pub struct Effective {
    map: BTreeMap<&'static str, Resolved>,
}

fn kind_name(v: &Json) -> &'static str {
    match v {
        Json::Number(n) if n.is_i64() || n.is_u64() => "msg.cfg_type_integer",
        Json::Bool(_) => "msg.cfg_type_boolean",
        Json::String(_) => "msg.cfg_type_string",
        Json::Array(_) => "msg.cfg_type_list",
        Json::Object(_) => "msg.cfg_type_table",
        _ => "msg.cfg_type_other",
    }
}

fn found_of(v: &Json) -> &'static str {
    defaults::text(kind_name(v))
}

fn expected_of(d: &V) -> &'static str {
    defaults::text(match d {
        V::Int(_) => "msg.cfg_type_integer",
        V::Bool(_) => "msg.cfg_type_boolean",
        V::Str(_) => "msg.cfg_type_string",
        V::List(_) => "msg.cfg_type_list",
        V::Table(_) => "msg.cfg_type_table",
    })
}

/// Does `user` have the shape of the default `d`? Tables may name only keys the default has; lists are homogeneous.
fn shape(path: &Path, key: &str, d: &V, user: &Json) -> Result<(), ConfigError> {
    let bad = || ConfigError::Type { path: path.to_path_buf(), key: key.to_string(), expected: expected_of(d), found: found_of(user) };
    match d {
        V::Int(_) => user.as_i64().map(|_| ()).ok_or_else(bad),
        V::Bool(_) => user.as_bool().map(|_| ()).ok_or_else(bad),
        V::Str(_) => user.as_str().map(|_| ()).ok_or_else(bad),
        V::List(items) => {
            for x in user.as_array().ok_or_else(bad)? {
                match items.first() {
                    Some(first) => shape(path, key, first, x)?,
                    None => {
                        if !x.is_string() {
                            return Err(ConfigError::Type {
                                path: path.to_path_buf(),
                                key: key.to_string(),
                                expected: defaults::text("msg.cfg_type_string"),
                                found: found_of(x),
                            });
                        }
                    }
                }
            }
            Ok(())
        }
        V::Table(pairs) => {
            for (k, x) in user.as_object().ok_or_else(bad)? {
                let sub = format!("{key}.{k}");
                match pairs.iter().find(|(n, _)| n == k) {
                    Some((_, dv)) => shape(path, &sub, dv, x)?,
                    None => return Err(ConfigError::UnknownField { path: path.to_path_buf(), key: sub }),
                }
            }
            Ok(())
        }
    }
}

/// Deep-merge a (partial) user table over the default; any other kind of value replaces the default.
fn merge(default: Json, user: &Json) -> Json {
    match (default, user) {
        (Json::Object(mut d), Json::Object(u)) => {
            for (k, v) in u {
                let base = d.remove(k).unwrap_or(Json::Null);
                d.insert(k.clone(), merge(base, v));
            }
            Json::Object(d)
        }
        (_, u) => u.clone(),
    }
}

fn clamp(e: &Entry, n: i64) -> i64 {
    let mut n = n;
    if let Some(min) = e.min {
        n = n.max(min);
    }
    if let Some(max) = e.max {
        n = n.min(max);
    }
    n
}

/// Node `lookup(obj, key)`: the flat key, else the dotted path walked through nested objects.
fn lookup<'a>(obj: &'a Json, key: &str) -> Option<&'a Json> {
    let o = obj.as_object()?;
    if let Some(v) = o.get(key) {
        return Some(v);
    }
    if !key.contains('.') {
        return None;
    }
    let mut cur = obj;
    for part in key.split('.') {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur)
}

fn token(raw: &str, list_key: &str) -> bool {
    let w = raw.trim().to_lowercase();
    defaults::list(list_key).iter().any(|t| *t == w)
}

/// Node `coerceValue(entry, raw)` for one engine setting: `None` means "fall through to the next layer".
fn coerce(e: &Entry, raw: &Json) -> Option<Json> {
    match &e.value {
        V::List(_) | V::Table(_) => {
            // Node's 'object' type: a real, non-empty object; anything else falls through. Lists: a non-empty array.
            let nonempty = match raw {
                Json::Object(o) => !o.is_empty(),
                Json::Array(a) => !a.is_empty(),
                _ => false,
            };
            (nonempty && shape(Path::new(""), e.key, &e.value, raw).is_ok()).then(|| merge(e.value.to_json(), raw))
        }
        scalar => {
            let text = match raw {
                Json::String(s) => s.trim().to_string(),
                Json::Number(n) => n.to_string(),
                Json::Bool(b) => b.to_string(),
                _ => return None, // null, array, object: rejected outright
            };
            if text.is_empty() {
                return None;
            }
            match scalar {
                V::Int(_) => {
                    if raw.is_boolean() {
                        return None;
                    }
                    let n: f64 = text.parse().ok().filter(|n: &f64| n.is_finite() && n.fract() == 0.0)?;
                    Some(json!(clamp(e, n as i64)))
                }
                V::Bool(_) => {
                    if let Json::Bool(b) = raw {
                        return Some(json!(b));
                    }
                    if token(&text, "config.true_tokens") {
                        Some(json!(true))
                    } else if token(&text, "config.false_tokens") {
                        Some(json!(false))
                    } else {
                        None
                    }
                }
                _ => Some(json!(text)),
            }
        }
    }
}

impl Effective {
    /// Resolve every shipped setting through the layers. `env` looks up an environment variable by name.
    ///
    /// The environment here is the engine process's own, on purpose: only integer engine tunables (`AH_ENGINE_*`) read an
    /// environment variable, and those configure the daemon or the client process itself. A session's `ANTIHALL_*` switches are
    /// not settings of this kind: they travel with each request (`request_env`, D76) and the checks read them from there.
    pub fn resolve(layers: &Layers, env: &dyn Fn(&str) -> Option<String>) -> Effective {
        let mut map = BTreeMap::new();
        for e in defaults::all().iter().copied() {
            map.insert(e.key, resolve_one(e, layers, env));
        }
        Effective { map }
    }

    /// The settings of `layers` resolved with this process's own environment (the dispatcher client, which is the process
    /// the engine tunables configure).
    ///
    /// In the daemon this is the environment it was started with, fixed for its life (review finding 19): a request's own
    /// environment never changes the env layer. That is right because every setting with an `env` override is a tunable of
    /// the process that reads it (the daemon's workers, queue, limits, storage, schedule, telemetry and spool; the client's
    /// deadline, breaker and dispatch mode; a probe timeout), never an input to a decision a check makes for one session;
    /// those read the request's environment (D76). `tests::every_env_override_is_a_process_tunable` keeps it so.
    pub fn resolve_process(layers: &Layers) -> Effective {
        Effective::resolve(layers, &|n| std::env::var(n).ok())
    }

    /// The shipped defaults plus the process environment (no files): what the daemon ran with before config files existed.
    pub fn defaults() -> Effective {
        Effective::resolve(&Layers::default(), &|n| std::env::var(n).ok())
    }

    /// One setting.
    pub fn get(&self, key: &str) -> Option<&Resolved> {
        self.map.get(key)
    }

    /// A numeric setting (negative values read as 0, like `defaults::num`); falls back to the shipped default.
    pub fn num(&self, key: &str) -> u64 {
        self.get(key).and_then(|r| r.value.as_i64()).map(|n| n.max(0) as u64).unwrap_or_else(|| defaults::num(key))
    }

    /// A string setting; falls back to the shipped default.
    pub fn text(&self, key: &str) -> String {
        self.get(key).and_then(|r| r.value.as_str().map(String::from)).unwrap_or_else(|| defaults::text(key).to_string())
    }

    /// A boolean setting; falls back to the shipped default.
    pub fn boolean(&self, key: &str) -> bool {
        self.get(key).and_then(|r| r.value.as_bool()).unwrap_or_else(|| defaults::raw(key).as_bool().unwrap_or(false))
    }

    /// Every setting, sorted by key.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, &Resolved)> {
        self.map.iter().map(|(k, v)| (*k, v))
    }

    /// `{key: {"value": .., "source": ..}}` for `config --json`.
    pub fn to_json(&self) -> Json {
        let mut o = Map::new();
        for (k, r) in self.iter() {
            o.insert(k.to_string(), json!({"value": r.value, "source": r.source.name()}));
        }
        Json::Object(o)
    }
}

/// One setting through the layers (see the module docs for the order). A locked key (`config.locked`) is always the shipped default.
pub fn resolve_one(e: &'static Entry, layers: &Layers, env: &dyn Fn(&str) -> Option<String>) -> Resolved {
    if locked(e.key) {
        return Resolved { value: e.value.to_json(), source: Source::Default };
    }
    let from_env = e
        .env
        .and_then(env)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|_| matches!(e.value, V::Int(_)))
        .map(|n| json!(clamp(e, n.min(i64::MAX as u64) as i64)));
    let from_settings = || {
        let (section, key) = e.key.split_once('.')?;
        coerce(e, lookup(layers.settings.get(section)?, key)?)
    };
    if let Some(v) = from_env {
        Resolved { value: v, source: Source::Env }
    } else if let Some(v) = from_settings() {
        Resolved { value: v, source: Source::Settings }
    } else if let Some(v) = layers.user.get(e.key) {
        Resolved { value: merge(e.value.to_json(), v), source: Source::UserFile }
    } else {
        Resolved { value: e.value.to_json(), source: Source::Default }
    }
}

/// One setting for a session in a project: the layers' value (`resolve_one`) with the project file's value over it when that is
/// allowed (`layers::tighten_check`: stricter than the value below, or the user layer allowed the key). The second element is
/// the reason a project value was refused. The environment and locked keys are never overridden. Used per request: the daemon-wide
/// `defaults::*` overlay is never given a project value, so one project cannot change another's settings.
pub fn resolve_for_project(
    e: &'static Entry,
    layers: &Layers,
    env: &dyn Fn(&str) -> Option<String>,
    project: &BTreeMap<String, Json>,
) -> (Resolved, Option<String>) {
    let below = resolve_one(e, layers, env);
    if below.source == Source::Env || locked(e.key) {
        return (below, None);
    }
    let Some(v) = project.get(e.key) else { return (below, None) };
    match crate::layers::tighten_check(e.key, v, &below.value) {
        Ok(()) => (Resolved { value: v.clone(), source: Source::Project }, None),
        Err(why) => (below, Some(why)),
    }
}

/// [`explain_setting`] with this process's environment (the command line).
pub fn explain_setting_here(key: &str, layers: &Layers, project: &BTreeMap<String, Json>) -> Option<Json> {
    explain_setting(key, layers, project, &|n| std::env::var(n).ok())
}

/// GH #981: `config explain <section.key>` for a switch the checks read through a setting descriptor (a defaults entry whose value is
/// a table naming `section` and `key`, e.g. `ask_guard.child_deny_setting` = guards.denyChildQuestions): the value the checks see (the
/// request settings chain: environment, settings.json, plugin option, default) and the environment, settings.json and default layers.
/// `None` when no descriptor names that key.
pub fn explain_descriptor(key: &str, env: &crate::reqenv::RequestEnv) -> Option<Json> {
    let (section, name) = key.split_once('.')?;
    let all = defaults::all();
    let e = all.iter().find(|e| e.value.str_field("section") == section && e.value.str_field("key") == name && e.value.get("default").is_some())?;
    let st = crate::checks::git::util::Settings::from_env(env);
    let root = crate::checks::guardkit::settings::plugin_root(&Json::Null, env);
    // a switch is read the way the checks read it (get_bool); any other kind through the typed chain
    let eff = match e.value.get("default") {
        Some(V::Bool(_)) => json!(crate::checks::guardkit::settings::get_bool(&st, &e.value)),
        _ => crate::checks::guardkit::settings::get_setting(&st, &e.value, None, &root).ok().flatten().unwrap_or(Json::Null),
    };
    let env_name = e.value.str_field("env");
    let from_env = (!env_name.is_empty()).then(|| st.env.get(env_name).map(|v| json!(v))).flatten();
    let from_settings = crate::checks::guardkit::settings::read_object(&st, defaults::text("guardkit.settings_file"))
        .and_then(|o| o.get(section).and_then(Json::as_object).and_then(|s| s.get(name)).cloned());
    let default = e.value.get("default").map(V::to_json);
    let names = defaults::list("layers.descriptor_layer_names");
    let states = defaults::list("layers.state_names");
    let state_name = |i: usize| states.get(i).copied().unwrap_or_default();
    let held = [from_env, from_settings, default];
    let mut applied = false;
    let rows: Vec<Json> = names
        .iter()
        .zip(held)
        .map(|(layer, v)| {
            let state = match &v {
                None => state_name(3),
                Some(x) if !applied && same_setting_value(x, &eff) => {
                    applied = true;
                    state_name(0)
                }
                Some(_) => state_name(1),
            };
            json!({"layer": layer, "state": state, "value": v})
        })
        .collect();
    let source = rows
        .iter()
        .find(|r| r.get("state") == Some(&json!(state_name(0))))
        .and_then(|r| r.get("layer"))
        .and_then(Json::as_str)
        .unwrap_or(defaults::text("layers.descriptor_source_other"))
        .to_string();
    Some(json!({"key": key, "value": eff, "source": source, "descriptor": e.key, "layers": rows, "refused": Json::Null}))
}

/// A layer's raw value equals the effective one: the same JSON, or the same value once read as the effective one's type (an environment
/// `0` against an effective `false`, by the boolean words of guardkit.true_tokens / false_tokens).
fn same_setting_value(raw: &Json, eff: &Json) -> bool {
    if raw == eff {
        return true;
    }
    match (raw, eff) {
        (Json::String(s), Json::Bool(b)) => crate::checks::guardkit::settings::token(s) == Some(*b),
        (Json::String(s), Json::String(t)) => s.trim().eq_ignore_ascii_case(t),
        _ => false,
    }
}

/// `config explain <key>`: the effective value of a setting and what every layer holds for it (`applied`, `shadowed` by a higher
/// layer, `refused`, or absent), highest precedence first. `None` for a key that is not a setting.
pub fn explain_setting(key: &str, layers: &Layers, project: &BTreeMap<String, Json>, env: &dyn Fn(&str) -> Option<String>) -> Option<Json> {
    let e = defaults::get(key)?;
    let (eff, refusal) = resolve_for_project(e, layers, env, project);
    let from_env = e
        .env
        .and_then(env)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|_| matches!(e.value, V::Int(_)))
        .map(|n| json!(clamp(e, n.min(i64::MAX as u64) as i64)));
    let from_settings = e.key.split_once('.').and_then(|(section, k)| coerce(e, lookup(layers.settings.get(section)?, k)?));
    let from_user = layers.user.get(e.key).map(|v| merge(e.value.to_json(), v));
    let held = [from_env, project.get(e.key).cloned(), from_settings, from_user, Some(e.value.to_json())];
    let names = defaults::list("layers.layer_names");
    let states = defaults::list("layers.state_names");
    let rows: Vec<Json> = names
        .iter()
        .zip(held)
        .map(|(name, v)| {
            let state = match &v {
                None => states[3],
                Some(_) if *name == eff.source.name() => states[0],
                Some(_) if *name == Source::Project.name() && refusal.is_some() => states[2],
                Some(_) => states[1],
            };
            json!({"layer": name, "state": state, "value": v})
        })
        .collect();
    Some(json!({"key": key, "value": eff.value, "source": eff.source.name(), "layers": rows, "refused": refusal}))
}

/// True when the files may not change `key` (`config.locked`: exact keys, prefixes ending in a dot or in `*`): the names of the
/// environment variables (the contract between the wrapper, the client and the daemon) and the settings that say where the
/// config files themselves are. `config.toml` naming one is invalid; `settings.json` naming one falls through, as any bad value.
pub fn locked(key: &str) -> bool {
    matches_list(key, "config.locked")
}

/// `key` is in the list `list_key`: an exact key, a prefix ending in a dot, or a prefix ending in `*` (the star dropped).
fn matches_list(key: &str, list_key: &str) -> bool {
    defaults::shipped(list_key).strings().iter().any(|p| match p.strip_suffix('*') {
        Some(prefix) => key.starts_with(prefix),
        None if p.ends_with('.') => key.starts_with(p),
        None => key == *p,
    })
}

/// What the owner's files set, for [`defaults::set_overlay`]: every setting `settings.json` or `config.toml` supplies (the
/// environment layer is read by `defaults::num` itself, the shipped value is the fallback).
fn overlay_of(eff: &Effective) -> Vec<(&'static str, Json)> {
    eff.iter().filter(|(_, r)| matches!(r.source, Source::Settings | Source::UserFile)).map(|(k, r)| (k, r.value.clone())).collect()
}

/// The dotted paths of `v` under `prefix` (every node, so the flat and the nested form of a key are both found).
fn paths_of(prefix: &str, v: &Json, out: &mut std::collections::BTreeSet<String>) {
    out.insert(prefix.to_string());
    if let Json::Object(o) = v {
        for (k, x) in o {
            paths_of(&format!("{prefix}.{k}"), x, out);
        }
    }
}

/// Make this process's `defaults::*` reads answer the owner's files (#195), for a process without a daemon's config store (a
/// command, the hook client, the status line): reads both files once, resolves only the keys they name (a hook call must not
/// resolve every setting), and installs the result. As on daemon startup, valid owner rows survive sibling errors.
pub fn install_process_overlay() {
    let paths = Paths::from_env();
    let (layers, _errs) = load_layers_cold(&paths); // keep: the daemon reports an invalid file (`config_invalid`); a one-shot process runs the layers that load
    if layers.user.is_empty() && !layers.settings.as_object().is_some_and(|o| !o.is_empty()) {
        return;
    }
    let mut keys: std::collections::BTreeSet<String> = layers.user.keys().cloned().collect();
    if let Some(o) = layers.settings.as_object() {
        for (section, v) in o {
            paths_of(section, v, &mut keys);
        }
    }
    let env = |n: &str| std::env::var(n).ok();
    let values: Vec<(&'static str, Json)> = keys
        .iter()
        .filter_map(|k| defaults::get(k))
        .map(|e| (e.key, resolve_one(e, &layers, &env)))
        .filter(|(_, r)| matches!(r.source, Source::Settings | Source::UserFile))
        .map(|(k, r)| (k, r.value))
        .collect();
    defaults::set_overlay(&values);
}

/// True when `key` only takes effect at the next start (`config.restart_only`: exact keys, or prefixes ending in a dot).
pub fn restart_only(key: &str) -> bool {
    matches_list(key, "config.restart_only")
}

fn read_text(path: &Path) -> Result<Option<String>, ConfigError> {
    let read = std::fs::read_to_string(path);
    crate::web::io::path_op(
        path,
        read.as_ref().map_or(0, |t| t.len() as u64),
        read.is_ok() || read.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        false,
        None,
    );
    match read {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConfigError::Io { path: path.to_path_buf(), source: e }),
    }
}

/// Converts the TOML value at `key` in `path` to JSON.
pub fn toml_to_json(path: &Path, key: &str, v: &toml::Value) -> Result<Json, ConfigError> {
    let unsupported = || ConfigError::Unsupported { path: path.to_path_buf(), key: key.to_string() };
    Ok(match v {
        toml::Value::String(s) => json!(s),
        toml::Value::Integer(n) => json!(n),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map(Json::Number).ok_or_else(unsupported)?,
        toml::Value::Boolean(b) => json!(b),
        toml::Value::Datetime(_) => return Err(unsupported()),
        toml::Value::Array(a) => Json::Array(a.iter().map(|x| toml_to_json(path, key, x)).collect::<Result<_, _>>()?),
        toml::Value::Table(t) => {
            let mut o = Map::new();
            for (k, x) in t {
                o.insert(k.clone(), toml_to_json(path, &format!("{key}.{k}"), x)?);
            }
            Json::Object(o)
        }
    })
}

/// Walk a TOML table: a path that is a shipped setting takes the whole value, any other table is descended into, and
/// anything else is an unknown key.
#[path = "owner_schema.rs"]
mod owner_schema;

pub(crate) fn flatten(path: &Path, prefix: &str, t: &toml::Table, out: &mut BTreeMap<String, Json>) -> Result<(), ConfigError> {
    let mut rejected = Vec::new();
    flatten_rows(path, prefix, t, out, &mut rejected)?;
    rejected.into_iter().next().map_or(Ok(()), Err)
}

fn flatten_rows(path: &Path, prefix: &str, t: &toml::Table, out: &mut BTreeMap<String, Json>, errors: &mut Vec<ConfigError>) -> Result<(), ConfigError> {
    let mut values = BTreeMap::new();
    let mut schema = |key: &str| {
        defaults::get(key)
            .map(|e| {
                Ok(owner_schema::Schema {
                    value: toml::Value::try_from(e.value.to_json()).map_err(|e| e.to_string())?,
                    min: e.min,
                    max: e.max,
                    locked: locked(key),
                })
            })
            .transpose()
    };
    let convert = |e| {
        let path = path.to_path_buf();
        match e {
            owner_schema::Error::Unknown(key, found) => {
                if defaults::with_prefix(&format!("{key}.")).is_empty() {
                    ConfigError::UnknownKey { path, key }
                } else {
                    ConfigError::Type { path, key, expected: defaults::text("msg.cfg_type_table"), found: defaults::text(found.message_key()) }
                }
            }
            owner_schema::Error::UnknownField(key) => ConfigError::UnknownField { path, key },
            owner_schema::Error::Locked(key) => ConfigError::Locked { path, key },
            owner_schema::Error::Type { key, expected, found } => {
                ConfigError::Type { path, key, expected: defaults::text(expected.message_key()), found: defaults::text(found.message_key()) }
            }
            owner_schema::Error::Range { key, value, min, max } => ConfigError::Range { path, key, value, min, max },
            owner_schema::Error::Unsupported(key) => ConfigError::Unsupported { path, key },
            owner_schema::Error::Schema(message) => ConfigError::Parse { path, message },
        }
    };
    let mut rejected = Vec::new();
    owner_schema::flatten(prefix, t, &mut values, &mut schema, &defaults::list("config.retired_keys"), &mut rejected).map_err(convert)?;
    errors.extend(rejected.into_iter().map(convert));
    for (key, value) in values {
        out.insert(key.clone(), toml_to_json(path, &key, &value)?);
    }
    Ok(())
}

#[derive(Default)]
struct Owner {
    settings: BTreeMap<String, Json>,
    hooks: crate::hookcfg::Layer,
    rejected: Vec<ConfigError>,
}

fn owner_rows(path: &Path, text: &str) -> Result<Owner, ConfigError> {
    owner_table(path, parse_table(path, text)?)
}

fn parse_table(path: &Path, text: &str) -> Result<toml::Table, ConfigError> {
    text.parse().map_err(|e: toml::de::Error| ConfigError::Parse { path: path.to_path_buf(), message: e.to_string() })
}

fn owner_table(path: &Path, mut table: toml::Table) -> Result<Owner, ConfigError> {
    let mut owner = Owner::default();
    let mut hook_errors = Vec::new();
    owner.hooks = crate::hookcfg::owner_rows(path, &mut table, &mut hook_errors);
    flatten_rows(path, "", &table, &mut owner.settings, &mut owner.rejected)?;
    owner.rejected.extend(hook_errors);
    Ok(owner)
}

/// Strict single-error API for callers validating an in-memory document.
pub fn parse_user_full(path: &Path, text: &str) -> Result<(BTreeMap<String, Json>, crate::hookcfg::Layer), ConfigError> {
    let owner = owner_rows(path, text)?;
    match owner.rejected.into_iter().next() {
        Some(e) => Err(e),
        None => Ok((owner.settings, owner.hooks)),
    }
}

/// Validate a user document without applying it.
pub fn parse_user(path: &Path, text: &str) -> Result<BTreeMap<String, Json>, ConfigError> {
    parse_user_full(path, text).map(|(settings, _)| settings)
}

fn load_user(p: &Paths) -> Result<Owner, ConfigError> {
    match read_text(&p.user)? {
        Some(t) => owner_rows(&p.user, &t),
        None => Ok(Owner::default()),
    }
}

fn load_settings(p: &Paths) -> Result<Json, ConfigError> {
    let Some(path) = p.settings.as_deref() else { return Ok(Json::Null) };
    match read_text(path)? {
        // read the way JavaScript reads it: a number outside the f64 range (1e400) is `null` (that one key is unset, #569), not a bad file
        Some(t) => match crate::checks::guardkit::jsdiff::parse_settings_as_js(&t) {
            Some((j @ Json::Object(_), _)) => Ok(j),
            Some(_) => Err(ConfigError::NotObject(path.to_path_buf())),
            None => Err(ConfigError::Parse {
                path: path.to_path_buf(),
                message: serde_json::from_str::<Json>(&t).err().map_or_else(|| "unreadable".to_string(), |e| e.to_string()),
            }),
        },
        None => Ok(Json::Null),
    }
}

/// Strict read for callers that require a valid document.
pub fn load_layers(p: &Paths) -> Result<Layers, ConfigError> {
    let owner = load_user(p)?;
    if let Some(e) = owner.rejected.into_iter().next() {
        return Err(e);
    }
    Ok(Layers { user: owner.settings, settings: load_settings(p)?, hooks: owner.hooks })
}

/// Read both files independently. A broken file affects only its layer.
/// Invalid owner settings and hook rows never discard valid siblings.
pub fn load_layers_cold(p: &Paths) -> (Layers, Vec<ConfigError>) {
    finish_layers(p, load_user(p))
}

fn finish_layers(p: &Paths, owner: Result<Owner, ConfigError>) -> (Layers, Vec<ConfigError>) {
    let mut owner = owner.unwrap_or_else(|error| Owner { rejected: vec![error], ..Owner::default() });
    let settings = load_settings(p).unwrap_or_else(|e| {
        owner.rejected.push(e);
        Json::Null
    });
    (Layers { settings, user: owner.settings, hooks: owner.hooks }, owner.rejected)
}

/// Check a user TOML file strictly and return all rejected settings and rows.
pub fn validate_file(path: &Path) -> Result<usize, Vec<ConfigError>> {
    let text =
        read_text(path).map_err(|e| vec![e])?.ok_or_else(|| vec![ConfigError::Io { path: path.to_path_buf(), source: std::io::ErrorKind::NotFound.into() }])?;
    let owner = owner_rows(path, &text).map_err(|e| vec![e])?;
    if owner.rejected.is_empty() { Ok(owner.settings.len() + owner.hooks.len()) } else { Err(owner.rejected) }
}

/// Bounded diagnostics for accepted layers. Keep a fingerprint of all names
/// so changing only a hidden name is still a change on reload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Skipped {
    /// The visible rows, including an overflow summary when needed.
    pub rows: Vec<String>,
    count: usize,
    stamp: u64,
}

impl Skipped {
    /// File errors are reported separately. An old defaults tree without
    /// reporting limits can still report the count without dumping names.
    pub fn from_errors(errors: &[ConfigError]) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if errors.is_empty() {
            return Self::default();
        }
        let limit = |name| defaults::raw_if_shipped(name).and_then(|v| v.as_integer()).and_then(|n| usize::try_from(n).ok()).unwrap_or_default();
        let max = limit("config.skipped_max_names");
        let chars = limit("config.skipped_name_chars");
        let mut out = Self::default();
        let mut hash = DefaultHasher::new();
        for e in errors {
            let Some(key) = e.key() else { continue };
            (e.code(), key).hash(&mut hash);
            out.count += 1;
            if out.rows.len() < max {
                let name: String = key.chars().filter(|c| !c.is_control()).take(chars).collect();
                out.rows.push(format!("{}: {name}", e.code()));
            }
        }
        if out.count > 0 {
            out.stamp = hash.finish();
        }
        let more = out.count - out.rows.len();
        if more > 0 {
            out.rows.push(defaults::text_if_shipped("msg.cfg_skipped_more").map_or_else(|| more.to_string(), |t| defaults::fill(t, &[("count", &more)])));
        }
        out
    }

    /// One line for the event log and explicit reload response.
    pub fn summary(&self) -> Option<String> {
        if self.count == 0 {
            return None;
        }
        Some(
            defaults::text_if_shipped("msg.cfg_skipped_summary")
                .map_or_else(|| self.count.to_string(), |t| defaults::fill(t, &[("count", &self.count), ("names", &self.rows.join(", "))])),
        )
    }

    // One-shot hook processes cannot share an in-memory snapshot. Store
    // just the last code/name fingerprint. A clean file resets it so a
    // later recurrence is reported. Never wait behind another dispatcher.
    fn changed_on_disk(&self) -> std::io::Result<bool> {
        use std::os::unix::fs::{FileExt, OpenOptionsExt};
        let Some(name) = defaults::text_if_shipped("config.skipped_stamp_file") else { return Ok(true) };
        if Path::new(name).file_name() != Some(name.as_ref()) {
            return Ok(true);
        }
        let path = paths::dir().join(name);
        if self.count == 0 && !path.exists() {
            return Ok(false);
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Ok(true);
        }
        if !health::flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
            // Only another writer can take responsibility for this notice.
            return Self::lock_failure(std::io::Error::last_os_error());
        }
        let mut last = 0u64.to_le_bytes();
        if file.read_at(&mut last, 0)? == last.len() && last == self.stamp.to_le_bytes() {
            return Ok(false);
        }
        file.write_all_at(&self.stamp.to_le_bytes(), 0)?;
        Ok(true)
    }

    fn lock_failure(error: std::io::Error) -> std::io::Result<bool> {
        if error.kind() == std::io::ErrorKind::WouldBlock { Ok(false) } else { Err(error) }
    }

    fn log(&self) {
        if let Some(line) = self.summary() {
            health::log_event("config_skipped", "owner", &line);
        }
    }
}

/// Cold daemon and one-shot dispatch share the same event classification.
/// Only an unreadable file is an install validation failure.
pub fn log_dispatch_errors(errors: &[ConfigError]) {
    let skipped = cold_errors(errors);
    if skipped.changed_on_disk().unwrap_or(true) {
        skipped.log();
    }
}

fn cold_errors(errors: &[ConfigError]) -> Skipped {
    for e in errors.iter().filter(|e| e.file_error()) {
        health::log_event("config_invalid", e.code(), &e.brief());
    }
    Skipped::from_errors(errors)
}

/// Original rows (including skipped ones) of the last accepted file. Never
/// put owner values in diagnostics. Only daemon snapshots need this copy.
#[derive(Clone, Default)]
struct OwnerInput {
    rows: Arc<toml::Table>,
    // After a broken cold file there is no valid edit baseline yet.
    unreadable: bool,
}

impl PartialEq for OwnerInput {
    fn eq(&self, other: &Self) -> bool {
        self.unreadable == other.unreadable && same_table(&self.rows, &other.rows)
    }
}

// TOML permits NaN, including in rejected tables and arrays. Ordinary float
// equality would turn an unchanged skip into a new edit on every reload.
fn same_value(a: &toml::Value, b: &toml::Value) -> bool {
    match (a, b) {
        (toml::Value::Float(x), toml::Value::Float(y)) => x.to_bits() == y.to_bits(),
        (toml::Value::Table(x), toml::Value::Table(y)) => same_table(x, y),
        (toml::Value::Array(x), toml::Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(l, r)| same_value(l, r)),
        _ => a == b,
    }
}

fn same_table(a: &toml::Table, b: &toml::Table) -> bool {
    a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|other| same_value(v, other)))
}

impl fmt::Debug for OwnerInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnerInput").finish_non_exhaustive()
    }
}

impl OwnerInput {
    fn read(p: &Paths) -> (Self, Layers, Vec<ConfigError>) {
        let mut input = Self::default();
        let owner = read_text(&p.user).and_then(|raw| {
            let Some(text) = raw else { return Ok(Owner::default()) };
            let table = parse_table(&p.user, &text)?;
            let owner = owner_table(&p.user, table.clone())?;
            input.rows = Arc::new(table);
            Ok(owner)
        });
        input.unreadable = owner.is_err();
        let (layers, errors) = finish_layers(p, owner);
        (input, layers, errors)
    }

    // Every spelling that contributes to this dotted key must be unchanged.
    // TOML allows both "daemon.queue" and [daemon] queue in one document.
    // Compare whole settings and whole hook rows even for field errors.
    // None means this subtree has no row for the requested key.
    fn unchanged(current: &toml::Table, prior: Option<&toml::Table>, key: &str, rest: &str) -> Option<bool> {
        let mut result = None;
        for end in rest.match_indices('.').map(|(i, _)| i).chain(std::iter::once(rest.len())) {
            let (name, tail) = rest.split_at_checked(end)?;
            let Some(value) = current.get(name) else { continue };
            let old = prior.and_then(|table| table.get(name));
            let prefix = key.strip_suffix(tail)?;
            let row = tail.is_empty() || defaults::get(prefix).is_some() || matches!(key.strip_suffix(rest), Some("events." | "entries."));
            let matched = if row {
                Some(old.is_some_and(|v| same_value(value, v)))
            } else {
                let next = tail.strip_prefix('.')?;
                value.as_table().and_then(|child| Self::unchanged(child, old.and_then(toml::Value::as_table), key, next))
            };
            if matched == Some(false) {
                return matched;
            }
            result = result.or(matched);
        }
        result
    }

    fn rejects_edit(&self, prev: &Self, error: &ConfigError) -> bool {
        if matches!(error, ConfigError::UnknownKey { .. } | ConfigError::UnknownHook { .. }) {
            return false;
        }
        let Some(key) = error.key() else { return true };
        !prev.unreadable && Self::unchanged(&self.rows, Some(&prev.rows), key, key) != Some(true)
    }
}

/// One immutable, consistent view of the config: the resolved settings and the daemon limits built from them.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Counts up by one per applied change within this process (1 for the first load).
    pub version: u64,
    /// Every setting with its source.
    pub effective: Effective,
    /// The daemon limits (restart-only fields hold the running value).
    pub config: Config,
    /// The hook configuration of the user file (D87); the dispatcher adds a project file per request.
    pub hooks: crate::hookcfg::HookCfg,
    /// Settings whose on-disk value differs from the running one but only apply at the next start.
    pub pending_restart: Vec<String>,
    accepted: OwnerInput,
    /// The last rejected edit's reason code and key, without the rejected value.
    pub last_error: Option<String>,
    /// Rejected owner settings and hook rows, separate from rejected whole-file edits.
    pub skipped: Skipped,
    /// The user layers this snapshot was resolved from (kept so a changed default can be re-resolved when the user files are mid-edit).
    pub layers: Layers,
}

impl Deref for Snapshot {
    type Target = Config;
    fn deref(&self) -> &Config {
        &self.config
    }
}

impl Snapshot {
    fn cold(paths: &Paths, env: &dyn Fn(&str) -> Option<String>, log: bool) -> Self {
        let (accepted, layers, errors) = OwnerInput::read(paths);
        let mut snap = Self::build(1, &layers, env, None);
        snap.accepted = accepted;
        snap.skipped = if log { cold_errors(&errors) } else { Skipped::from_errors(&errors) };
        if log {
            snap.skipped.log();
        }
        snap.last_error = errors.iter().find(|e| e.file_error()).map(ConfigError::brief);
        snap
    }

    fn build(version: u64, layers: &Layers, env: &dyn Fn(&str) -> Option<String>, prev: Option<&Snapshot>) -> Snapshot {
        let mut effective = Effective::resolve(layers, env);
        let hooks = layers.hooks.clone();
        let mut pending = Vec::new();
        if let Some(prev) = prev {
            for (k, r) in effective.map.iter_mut() {
                if restart_only(k)
                    && let Some(old) = prev.effective.get(k)
                    && old.value != r.value
                {
                    pending.push(k.to_string());
                    *r = old.clone();
                }
            }
        }
        let config = Config::from_effective(&effective);
        Snapshot {
            version,
            effective,
            config,
            hooks: crate::hookcfg::HookCfg::new(None, hooks),
            pending_restart: pending,
            accepted: OwnerInput::default(),
            last_error: None,
            skipped: Skipped::default(),
            layers: layers.clone(),
        }
    }
}

/// What the watcher compares: the user files and the plugin's defaults files.
#[derive(Debug, Clone, PartialEq)]
struct Fingerprint {
    files: Vec<Option<(SystemTime, u64, u64)>>,
    defaults: defaults::Fingerprint,
}

/// What a stat says about a file: its modification time, length and inode (`None`: it cannot be read).
type Stamp = Option<(SystemTime, u64, u64)>;

fn stamp(path: &Path) -> Stamp {
    std::fs::metadata(path).ok().and_then(|m| Some((m.modified().ok()?, m.len(), m.ino())))
}

/// The plugin root the host files settle on (`None`: they name none), with the stamp of every file that judgement read.
struct Judged {
    stamps: Vec<(PathBuf, Stamp)>,
    target: Option<PathBuf>,
}

/// Judge the plugin root from the host files under `home` alone; no request has a say, so two hosts cannot make it flip. The base is
/// the host's recorded root ([`crate::bootstrap::recorded_root`]: the Codex hook command first, else the Claude registry). The one
/// enabled Claude registry root replaces it when it is a newer release ([`supersedes`]): a user of both hosts who updated only the
/// Claude plugin. Every stamp is taken before its file is read, so a change during the judgement is judged again.
fn judge(home: Option<&Path>) -> Judged {
    let Some(home) = home else { return Judged { stamps: Vec::new(), target: None } };
    let hooks = &crate::bootstrap::LIVE_HOOKS;
    let stamped = |path: PathBuf| {
        let s = stamp(&path);
        (path, s)
    };
    let host_files = hooks.hook_files.iter().chain([&hooks.registry, &hooks.enabled_file]);
    let mut stamps: Vec<(PathBuf, Stamp)> = host_files.map(|f| stamped(home.join(f))).collect();
    let base = crate::bootstrap::recorded_root_in(home);
    let registry = crate::bootstrap::registry_root_in(home);
    for root in base.iter().chain(registry.iter()) {
        stamps.push(stamped(crate::bootstrap::index_path(root)));
        stamps.push(stamped(defaults::Manifest::path(root)));
    }
    let target = base.map(|base| match registry {
        Some(other) if supersedes(&other, &base) => other,
        _ => base,
    });
    Judged { stamps, target }
}

/// Whether the plugin at `other` is a newer release than the one at `base`: its defaults index is newer AND its manifest pin differs
/// (both readable), so a fresh copy of the same release is not one.
fn supersedes(other: &Path, base: &Path) -> bool {
    let changed = |root: &Path| stamp(&crate::bootstrap::index_path(root)).map(|s| s.0);
    let newer = changed(other).zip(changed(base)).is_some_and(|(o, b)| o > b);
    newer && crate::bootstrap::manifest_pin(other).zip(crate::bootstrap::manifest_pin(base)).is_some_and(|(o, b)| o != b)
}

fn fingerprint(p: &Paths, defaults_root: Option<&Path>) -> Fingerprint {
    let mut v = vec![stamp(&p.user)];
    v.push(p.settings.as_deref().and_then(stamp));
    Fingerprint { files: v, defaults: defaults_root.map(defaults::fingerprint).unwrap_or_default() }
}

struct Watch {
    seen: Fingerprint,
    pending: Option<(Fingerprint, Instant)>,
    last_poll: Instant,
}

/// What a reload did.
#[derive(Debug, PartialEq, Eq)]
pub enum Reload {
    /// A new snapshot is active (its version).
    Applied(u64),
    /// The files resolve to what is already active; nothing swapped.
    Unchanged,
    /// Shipped defaults could not be loaded. No owner edit was evaluated.
    DefaultsInvalid(&'static str),
    /// The owner edit was rejected. The previous layers stay active.
    Invalid(&'static str),
}

/// The active config, the files it comes from, and the watcher state.
pub struct ConfigStore {
    cur: RwLock<Arc<Snapshot>>,
    paths: Option<Paths>,
    watch: Mutex<Watch>,
    /// A plugin root a request named that differs from the active one, with the words naming that request (for the log of a move):
    /// judged at the next poll ([`ConfigStore::target_root`]).
    offered: Mutex<Option<(PathBuf, String)>>,
    /// The home whose host files settle the plugin root ([`crate::bootstrap::owner_home`]).
    home: Option<PathBuf>,
    /// The last judgement of those files, kept until a stat says one of them changed ([`ConfigStore::host_target`]).
    judged: Mutex<Option<Judged>>,
    /// How many times the host files were judged (tests: an unchanged poll only stats).
    #[cfg(any(test, feature = "test-hooks"))]
    pub judgements: AtomicU64,
    /// True for the process's own store (the daemon's): each swapped-in snapshot is also installed as the `defaults::*` overlay.
    publish: AtomicBool,
    /// The name of the thread each file reload ran on (tests: the daemon's accept loop must never run one, #908).
    #[cfg(any(test, feature = "test-hooks"))]
    pub reloaded_on: Mutex<Vec<String>>,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ConfigStore {
    /// A store that never reads files: it serves `config` as given (unit tests).
    pub fn fixed(config: Config) -> ConfigStore {
        let snap = Snapshot {
            version: 1,
            effective: Effective::defaults(),
            config,
            hooks: Default::default(),
            pending_restart: vec![],
            accepted: OwnerInput::default(),
            last_error: None,
            skipped: Skipped::default(),
            layers: Layers::default(),
        };
        ConfigStore {
            cur: RwLock::new(Arc::new(snap)),
            paths: None,
            watch: Mutex::new(Watch { seen: Fingerprint { files: vec![], defaults: vec![] }, pending: None, last_poll: Instant::now() }),
            offered: Mutex::new(None),
            home: crate::bootstrap::owner_home(),
            judged: Mutex::new(None),
            #[cfg(any(test, feature = "test-hooks"))]
            judgements: AtomicU64::new(0),
            publish: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-hooks"))]
            reloaded_on: Mutex::new(Vec::new()),
        }
    }

    /// Load the files for this process and make every `defaults::*` read follow this store's snapshots ([`ConfigStore::publish`]).
    /// Report skipped rows together. Only file errors invalidate a whole layer.
    pub fn load() -> ConfigStore {
        let store = ConfigStore::load_from(Paths::from_env());
        store.publish();
        store
    }

    /// Install the active snapshot, and every later one, as this process's `defaults::*` overlay (#195). Only the process's own
    /// store does this (the daemon's); a store a test builds over scratch files does not, so it never changes another test's reads.
    pub fn publish(&self) {
        self.publish.store(true, Ordering::SeqCst);
        defaults::set_overlay(&overlay_of(&self.snapshot().effective));
    }

    /// Swap `next` in (and into the `defaults::*` overlay of a publishing store).
    fn install(&self, next: Snapshot) {
        let overlay = self.publish.load(Ordering::SeqCst).then(|| overlay_of(&next.effective));
        *self.cur.write().unwrap_or_else(|x| x.into_inner()) = Arc::new(next);
        if let Some(o) = overlay {
            defaults::set_overlay(&o);
        }
    }

    /// `load` for explicit paths.
    pub fn load_from(paths: Paths) -> ConfigStore {
        let seen = fingerprint(&paths, defaults::root().as_deref());
        let env = |n: &str| std::env::var(n).ok();
        let snap = Snapshot::cold(&paths, &env, true);
        ConfigStore {
            cur: RwLock::new(Arc::new(snap)),
            paths: Some(paths),
            watch: Mutex::new(Watch { seen, pending: None, last_poll: Instant::now() }),
            offered: Mutex::new(None),
            home: crate::bootstrap::owner_home(),
            judged: Mutex::new(None),
            #[cfg(any(test, feature = "test-hooks"))]
            judgements: AtomicU64::new(0),
            publish: AtomicBool::new(false),
            #[cfg(any(test, feature = "test-hooks"))]
            reloaded_on: Mutex::new(Vec::new()),
        }
    }

    /// The active snapshot. Take it once per request and use it throughout.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.cur.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The files this store reads (none for a fixed store).
    pub fn paths(&self) -> Option<&Paths> {
        self.paths.as_ref()
    }

    /// Note the plugin root a request came from; `request` words that request for the log and runs only when the root is noted.
    pub fn offer_root(&self, root: &str, request: &dyn Fn() -> String) {
        if root.is_empty() || self.paths.is_none() || defaults::root().as_deref() == Some(Path::new(root)) {
            return;
        }
        let mut o = lk(&self.offered);
        if o.as_ref().map(|(r, _)| r.as_path()) != Some(Path::new(root)) {
            *o = Some((PathBuf::from(root), request()));
        }
    }

    /// The plugin root the defaults should be read from now. A request never chooses it: when the host files name a root
    /// ([`judge`]), that root is the only one the store moves to, and a store already on it drops the offer. Only when they name none
    /// is an offered root with a newer index adopted.
    fn target_root(&self) -> Option<PathBuf> {
        self.target_from(defaults::root())
    }

    /// [`ConfigStore::target_root`] for a store on the root `cur`.
    fn target_from(&self, cur: Option<PathBuf>) -> Option<PathBuf> {
        let Some(offered) = lk(&self.offered).as_ref().map(|(r, _)| r.clone()) else { return cur };
        if let Some(target) = self.host_target() {
            if cur.as_deref().is_some_and(|c| crate::bootstrap::same_root(c, &target)) {
                *lk(&self.offered) = None;
                return cur;
            }
            return Some(target);
        }
        let mtime = |r: &Path| std::fs::metadata(crate::bootstrap::index_path(r)).and_then(|m| m.modified()).ok();
        match &cur {
            Some(c) if offered != *c && mtime(&offered).is_some_and(|new| mtime(c).is_none_or(|old| new > old)) => Some(offered),
            None => Some(offered),
            _ => cur,
        }
    }

    /// [`judge`], kept between polls: this runs on the daemon's accept loop, so while no file the last judgement read has changed it
    /// only stats them.
    fn host_target(&self) -> Option<PathBuf> {
        let mut judged = lk(&self.judged);
        if let Some(last) = judged.as_ref().filter(|j| j.stamps.iter().all(|(path, s)| stamp(path) == *s)) {
            return last.target.clone();
        }
        #[cfg(any(test, feature = "test-hooks"))]
        self.judgements.fetch_add(1, Ordering::SeqCst);
        let next = judge(self.home.as_deref());
        let target = next.target.clone();
        *judged = Some(next);
        target
    }

    /// Re-read the files now and swap if they are valid and different (`ctl reload`, and the watcher once settled). The plugin's
    /// defaults are read and validated first; an invalid set keeps EVERYTHING as it was (one snapshot, never a mixture).
    pub fn reload(&self) -> Reload {
        let Some(paths) = &self.paths else { return Reload::Unchanged };
        #[cfg(any(test, feature = "test-hooks"))]
        if crate::testkit::isolated() {
            lk(&self.reloaded_on).push(std::thread::current().name().unwrap_or_default().to_string());
        }
        // read before the root is judged, which may drop the offer
        let (old_root, asked) = (defaults::root(), lk(&self.offered).clone());
        let root = self.target_root();
        lk(&self.watch).seen = fingerprint(paths, root.as_deref());
        let prev = self.snapshot();
        let env = |n: &str| std::env::var(n).ok();
        let defaults_applied = match defaults::reload(root.as_deref()) {
            Err(e) => {
                health::log_event("defaults_invalid", e.code, &e.to_string());
                let mut s = (*prev).clone();
                s.last_error = Some(if e.key.is_empty() { e.code.into() } else { format!("{}: {}", e.code, e.key) });
                *self.cur.write().unwrap_or_else(|x| x.into_inner()) = Arc::new(s);
                return Reload::DefaultsInvalid(e.code);
            }
            Ok(r) => r == defaults::Reloaded::Applied,
        };
        if defaults_applied {
            let new_root = defaults::root();
            if let (Some(was), Some(now), Some((named, request))) = (&old_root, &new_root, &asked)
                && was != now
            {
                let detail = defaults::render(
                    "msg.cfg_log_root_moved",
                    &[("old", &was.display()), ("new", &now.display()), ("named", &named.display()), ("request", request)],
                );
                health::log_event("root_moved", "ok", &detail);
            }
            let root = new_root.as_ref().map(|r| r.display().to_string()).unwrap_or_default();
            health::log_event("defaults_applied", "ok", &root);
            let mut o = lk(&self.offered);
            if o.as_ref().is_some_and(|(x, _)| Some(x.as_path()) == new_root.as_deref()) {
                *o = None;
            }
        }
        // Always re-read the original owner file against the newly loaded defaults.
        let (mut accepted, mut layers, errors) = OwnerInput::read(paths);
        let user_err = errors.iter().find(|e| accepted.rejects_edit(&prev.accepted, e));
        let mut skipped = Skipped::from_errors(&errors);
        if let Some(e) = user_err {
            health::log_event("config_invalid", e.code(), &e.brief());
            if !defaults_applied {
                let mut s = (*prev).clone();
                s.last_error = Some(e.brief());
                *self.cur.write().unwrap_or_else(|x| x.into_inner()) = Arc::new(s);
                return Reload::Invalid(e.code());
            }
            // A concurrent invalid edit must not resurrect old overrides
            // which the new defaults no longer permit.
            accepted = prev.accepted.clone();
            let owner = owner_table(&paths.user, (*accepted.rows).clone()).unwrap_or_else(|error| Owner { rejected: vec![error], ..Owner::default() });
            skipped = Skipped::from_errors(&owner.rejected);
            layers = Layers { user: owner.settings, hooks: owner.hooks, settings: prev.layers.settings.clone() };
        }
        let mut next = Snapshot::build(prev.version + 1, &layers, &env, Some(&prev));
        next.accepted = accepted;
        next.skipped = skipped;
        next.last_error = user_err.map(ConfigError::brief);
        let changed: Vec<&str> = next.effective.iter().filter(|(k, r)| prev.effective.get(k) != Some(*r)).map(|(k, _)| k).collect();
        if !defaults_applied
            && changed.is_empty()
            && next.hooks == prev.hooks
            && next.pending_restart == prev.pending_restart
            && next.accepted == prev.accepted
            && next.skipped == prev.skipped
            && prev.last_error.is_none()
        {
            return Reload::Unchanged;
        }
        if !next.pending_restart.is_empty() && next.pending_restart != prev.pending_restart {
            health::log_event("config_pending", "restart", &defaults::render("msg.cfg_log_pending", &[("keys", &next.pending_restart.join(", "))]));
        }
        if next.skipped != prev.skipped {
            next.skipped.log();
        }
        let v = next.version;
        let code = if user_err.is_some() {
            "previous_layers"
        } else if next.skipped.count > 0 {
            "skipped"
        } else {
            "ok"
        };
        health::log_event("config_applied", code, &defaults::render("msg.cfg_log_applied", &[("version", &v), ("changed", &changed.len())]));
        self.install(next);
        match user_err {
            Some(e) => Reload::Invalid(e.code()),
            None => Reload::Applied(v),
        }
    }

    /// Every `config.watch_ms`, look at the files; once a change has stayed the same for `config.debounce_ms`, reload. Returns
    /// what a reload did, if one ran. The daemon's accept loop calls [`ConfigStore::due`] instead and reloads on a thread of its
    /// own (#908).
    pub fn poll(&self) -> Option<Reload> {
        self.due().then(|| self.reload())
    }

    /// The cheap half of [`ConfigStore::poll`], for the daemon's accept loop: every `config.watch_ms`, look at the files (a stat
    /// each); true once a change has stayed the same for `config.debounce_ms`. The caller must then reload ([`ConfigStore::reload`]),
    /// which re-reads every defaults file: too slow for the accept loop (#908).
    pub fn due(&self) -> bool {
        let Some(paths) = self.paths.as_ref() else { return false };
        let mut w = lk(&self.watch);
        if w.last_poll.elapsed() < defaults::millis("config.watch_ms") {
            return false;
        }
        w.last_poll = Instant::now();
        let root = self.target_root();
        let now = fingerprint(paths, root.as_deref());
        if now == w.seen {
            w.pending = None;
            return false;
        }
        match &w.pending {
            Some((fp, since)) if *fp == now => {
                if since.elapsed() < defaults::millis("config.debounce_ms") {
                    return false;
                }
            }
            _ => {
                w.pending = Some((now, Instant::now()));
                if !defaults::millis("config.debounce_ms").is_zero() {
                    return false;
                }
            }
        }
        w.pending = None;
        true
    }

    /// `config --json`: the active snapshot, with the files it is read from.
    pub fn report(&self) -> Json {
        let s = self.snapshot();
        report_of(&s, self.paths.as_ref())
    }
}

fn file_json(kind: &str, path: &Path) -> Json {
    json!({"kind": kind, "path": path.display().to_string(), "present": path.exists()})
}

/// Describe one skipped override, including when an older plugin lacks the heading.
pub fn skipped_message(error: &str) -> String {
    defaults::text_if_shipped("msg.cfg_show_skipped").map_or_else(|| error.to_owned(), |template| defaults::fill(template, &[("err", &error)]))
}

fn report_of(s: &Snapshot, paths: Option<&Paths>) -> Json {
    let mut files = vec![];
    if let Some(p) = paths {
        files.push(file_json(Source::UserFile.name(), &p.user));
        if let Some(sp) = &p.settings {
            files.push(file_json(Source::Settings.name(), sp));
        }
    }
    json!({
        "version": s.version,
        "files": files,
        "pending_restart": s.pending_restart,
        "last_error": s.last_error,
        "skipped": s.skipped.rows,
        "hooks_hash": s.hooks.hash(),
        "settings": s.effective.to_json(),
    })
}

/// The effective config computed from the files right now (no daemon): what a fresh start would run with.
pub fn report_from_files() -> Json {
    let paths = Paths::from_env();
    let env = |n: &str| std::env::var(n).ok();
    let s = Snapshot::cold(&paths, &env, false);
    report_of(&s, Some(&paths))
}

#[cfg(test)]
mod tests {
    /// A setting that reads the process environment is an engine tunable of the process that resolves it; a per-session
    /// switch (`ANTIHALL_*`) would stick to whichever client started the daemon, so none may be an integer setting.
    #[test]
    fn only_engine_tunables_read_the_process_environment() {
        for e in defaults::all().iter().copied() {
            if let (Some(name), V::Int(_)) = (e.env, &e.value) {
                assert!(name.starts_with("AH_ENGINE_"), "{} reads {name} from the daemon's environment", e.key);
            }
        }
    }

    #[test]
    fn every_env_override_is_a_process_tunable() {
        // review finding 19: the daemon resolves the env layer from its own environment, fixed at start; that is only right
        // while no env-overridable setting decides anything for one request. A new `env` key outside these sections fails
        // here until it is reviewed (and, if it is per request, read from the request's environment instead).
        const PROCESS: &[&str] = &[
            "daemon.",
            "client.",
            "storage.",
            "schedule.",
            "telemetry.",
            "spool.",
            "config.",
            "tier.",
            "dispatch.in_process",
            "dispatch.max_timeout_s",
            "dispatch.spill_over_cap", // the over-cap SessionStart spill switch: one value for the whole daemon
            "dispatch.priority_order", // the priority-order combine switch (#311): one value for the whole daemon, not per request
            "session.gitignore_probe_ms",
            "statusline.total_deadline_ms", // the status line command is its own process: its overall deadline is read once per run
            "realtime.",                    // the file-watch facility's debounce and poll intervals: daemon-wide, not per request
            "script.",                      // the interpreter switch and deadline are process-wide, not per request
            "account_usage.job_every_ms",   // the interval of the scheduled Orca usage job: the daemon's scheduler reads it, not a request
            "mcp_reaper.job_every_ms",      // the interval of the scheduled reaper job: the daemon's scheduler reads it, not a request
            "engine_update.every_ms",       // the interval of the scheduled engine-update job: the daemon's scheduler reads it, not a request
            "rollback.", // the binary roll-back and install lock: read by the integrity check and the install paths once per run, not per request
            "refresh.every_ms", // the interval of the scheduled refresh job: the daemon's scheduler reads it, not a request
            "wire.ack",  // the hook client's opt-in to the ack protocol (client.rs): read by each client process from its own environment, never by the daemon
            "diagnostics.threads_window_ms", // the sampling window of `status --threads`: read once by that command-line run
            "auto_rotate.tick_ms", // the interval of the scheduled auto-rotate job: the daemon's scheduler reads it, not a request
            "workspace.orders_ms", // the interval of the scheduled workspace-orders job: the daemon's scheduler reads it, not a request
        ];
        let odd: Vec<&str> = defaults::all().iter().filter(|e| e.env.is_some() && !PROCESS.iter().any(|p| e.key.starts_with(p))).map(|e| e.key).collect();
        assert!(odd.is_empty(), "env-overridable settings that are not process tunables: {odd:?}");
    }

    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn layers(settings: Json, toml_text: &str) -> Layers {
        Layers { settings, user: parse_user(Path::new("t.toml"), toml_text).unwrap(), ..Default::default() }
    }

    #[test]
    fn precedence_is_env_then_settings_then_user_file_then_default() {
        let key = "daemon.queue";
        let d = defaults::shipped(key).as_integer().unwrap();
        let both = layers(json!({"daemon": {"queue": 11}}), "[daemon]\nqueue = 22\n");
        let r = Effective::resolve(&both, &no_env);
        assert_eq!((r.get(key).unwrap().value.clone(), r.get(key).unwrap().source), (json!(11), Source::Settings));
        let only_toml = layers(Json::Null, "[daemon]\nqueue = 22\n");
        let r = Effective::resolve(&only_toml, &no_env);
        assert_eq!((r.get(key).unwrap().value.clone(), r.get(key).unwrap().source), (json!(22), Source::UserFile));
        let env = |n: &str| (n == defaults::env_of(key).unwrap()).then(|| "33".to_string());
        let r = Effective::resolve(&both, &env);
        assert_eq!((r.get(key).unwrap().value.clone(), r.get(key).unwrap().source), (json!(33), Source::Env));
        let r = Effective::resolve(&Layers::default(), &no_env);
        assert_eq!((r.get(key).unwrap().value.clone(), r.get(key).unwrap().source), (json!(d), Source::Default));
    }

    #[test]
    fn settings_json_is_coerced_like_node_and_bad_values_fall_through() {
        let key = "daemon.queue";
        let (min, max) =
            (defaults::all().iter().find(|e| e.key == key).unwrap().min.unwrap(), defaults::all().iter().find(|e| e.key == key).unwrap().max.unwrap());
        let get = |s: Json| Effective::resolve(&Layers { settings: s, user: BTreeMap::new(), ..Default::default() }, &no_env).get(key).unwrap().clone();
        assert_eq!(get(json!({"daemon": {"queue": " 7 "}})).value, json!(7), "trimmed numeric string");
        assert_eq!(get(json!({"daemon": {"queue": max + 999}})).value, json!(max), "clamped, not rejected");
        assert_eq!(get(json!({"daemon": {"queue": min - 5}})).value, json!(min));
        assert_eq!(get(json!({"daemon": {"queue": "  "}})).source, Source::Default, "blank falls through");
        assert_eq!(get(json!({"daemon": {"queue": true}})).source, Source::Default, "boolean is not a number");
        assert_eq!(get(json!({"daemon": {"queue": [1]}})).source, Source::Default);
        assert_eq!(get(json!({"daemon": {"queue": "junk"}})).source, Source::Default);
        assert_eq!(get(json!({"daemon.queue": 5})).source, Source::Default, "section is a single path segment");
        assert_eq!(get(json!({"daemon": {"nope": 5}})).source, Source::Default);
        assert_eq!(get(json!("not an object")).source, Source::Default);
    }

    #[test]
    fn nested_dotted_lookup_and_boolean_tokens_mirror_node() {
        let v = json!({"a": {"b": {"c": 1}}, "flat.key": 2});
        assert_eq!(lookup(v.get("a").unwrap(), "b.c"), Some(&json!(1)));
        assert_eq!(lookup(&v, "flat.key"), Some(&json!(2)), "flat key wins before the dotted walk");
        assert_eq!(lookup(&v, "a.b.x"), None);
        let bool_key = defaults::all().iter().find(|e| matches!(e.value, V::Bool(_))).map(|e| e.key);
        if let Some(k) = bool_key {
            let (s, n) = k.split_once('.').unwrap();
            for (raw, want) in [("YES", true), (" off ", false), ("0", false), ("1", true)] {
                let r = Effective::resolve(&Layers { settings: json!({ s: { n: raw } }), user: BTreeMap::new(), ..Default::default() }, &no_env);
                assert_eq!(r.get(k).unwrap().value, json!(want), "{raw}");
            }
        }
    }

    /// The git scan caps carry a plugin `min` equal to their pre-config literal: a user file under it is rejected (the shipped value
    /// runs), a settings/env value under it is clamped UP to it, and a larger value is kept.
    #[test]
    fn a_git_scan_cap_below_its_minimum_lands_on_the_shipped_value() {
        let p = Path::new("t.toml");
        for (key, shipped) in [("inline_depth", 3), ("heredoc_levels", 6), ("var_hops", 4)] {
            let full = format!("git.{key}");
            assert_eq!(parse_user(p, &format!("[git]\n{key} = 0\n")).unwrap_err().code(), "range", "{key} = 0 in the user file");
            assert!(parse_user(p, &format!("[git]\n{key} = {}\n", shipped + 2)).is_ok(), "{key} raised");
            let at = |v: i64| {
                Effective::resolve(&Layers { settings: json!({ "git": { key: v } }), ..Default::default() }, &no_env).get(&full).unwrap().value.clone()
            };
            assert_eq!(at(0), json!(shipped), "{key} = 0 in settings clamps up to the shipped value");
            assert_eq!(at(shipped + 2), json!(shipped + 2), "{key} raised in settings is kept");
        }
    }

    #[test]
    fn validation_is_strict_and_collects_all_rejections() {
        let path = tmp("validate").join("config.toml");
        for (text, code) in
            [("[daemon]\nnope = 1", "unknown_key"), ("[daemon]\nqueue = 'x'", "type"), ("[daemon]\nqueue = 99999999", "range"), ("daemon = 3", "type")]
        {
            std::fs::write(&path, text).unwrap();
            assert_eq!(validate_file(&path).unwrap_err()[0].code(), code);
        }
        std::fs::write(&path, include_str!("../../../tests/fixtures/owner_partial.toml")).unwrap();
        let paths = Paths { user: path.clone(), settings: None };
        let (layers, errors) = load_layers_cold(&paths);
        assert_eq!(layers.user.get("shell.wrapper_grammar_max_depth"), Some(&json!(16)));
        assert!(!layers.user.contains_key("shell.wrapper_grammar_max_cands"));
        assert_eq!(errors.len(), 5);
        assert_eq!(validate_file(&path).unwrap_err().len(), 5);
        let p = Path::new("t.toml");
        assert_eq!(parse_user(p, "[daemon\n").unwrap_err().code(), "parse");
        assert_eq!(parse_user(p, "[daemon]\nqueue = 1979-05-27\n").unwrap_err().code(), "unsupported");
        assert!(parse_user(p, "").unwrap().is_empty());
        assert!(parse_user(p, "# only a comment\n").unwrap().is_empty());
    }

    #[test]
    fn locked_keys_are_invalid_in_the_user_file_and_ignored_in_settings_json() {
        let p = Path::new("t.toml");
        for (text, key) in [
            ("[env]\nhome = \"X\"\n", "env.home"),
            ("[config]\nuser_file = \"x.toml\"\n", "config.user_file"),
            ("[config]\nlocked = []\n", "config.locked"),
            ("[config]\nrestart_only = []\n", "config.restart_only"),
            ("[cmd.version]\nargs = \"[x]\"\n", "cmd.version"),
            ("[dispatch]\nhooks_claude_Stop = []\n", "dispatch.hooks_claude_Stop"),
        ] {
            match parse_user(p, text) {
                Err(ConfigError::Locked { key: k, .. }) => assert_eq!(k, key),
                other => panic!("{key}: {other:?}"),
            }
        }
        assert!(parse_user(p, "[config]\nwatch_ms = 600\n").is_ok(), "an unlocked key of the same section is fine");
        let s = json!({"env": {"home": "X"}, "config": {"user_file": "y.toml", "watch_ms": 700}});
        let r = Effective::resolve(&Layers { settings: s, user: BTreeMap::new(), ..Default::default() }, &no_env);
        assert_eq!(r.get("env.home").unwrap().source, Source::Default);
        assert_eq!(r.get("config.user_file").unwrap().source, Source::Default);
        assert_eq!((r.get("config.watch_ms").unwrap().value.clone(), r.get("config.watch_ms").unwrap().source), (json!(700), Source::Settings));
    }

    #[test]
    fn the_overlay_is_what_the_files_supply_and_nothing_else() {
        let l = layers(json!({"daemon": {"queue": 11}}), "[daemon]\nqueue = 22\nworker_wait_ms = 99\n");
        let env = |n: &str| (n == defaults::env_of("daemon.workers").unwrap()).then(|| "3".to_string());
        let o = overlay_of(&Effective::resolve(&l, &env));
        assert_eq!(o, vec![("daemon.queue", json!(11)), ("daemon.worker_wait_ms", json!(99))], "env-sourced and default keys stay out");
    }

    #[test]
    fn every_dotted_path_of_settings_json_is_a_candidate_key() {
        let mut out = std::collections::BTreeSet::new();
        paths_of("a", &json!({"b": {"c": 1}, "d.e": 2}), &mut out);
        let got: Vec<&str> = out.iter().map(String::as_str).collect();
        assert_eq!(got, vec!["a", "a.b", "a.b.c", "a.d.e"]);
    }

    #[test]
    fn a_table_setting_takes_a_partial_override_merged_over_the_default() {
        let path = Path::new("t.toml");
        let user = parse_user(path, "[agent_tracker.kinds]\nmain = \"x\"\n").unwrap();
        let r = Effective::resolve(&Layers { settings: Json::Null, user, ..Default::default() }, &no_env);
        let v = &r.get("agent_tracker.kinds").unwrap().value;
        assert_eq!(v["main"], "x");
        assert_eq!(v["subagent"], defaults::shipped("agent_tracker.kinds").str_field("subagent"), "the other fields of the default table survive: {v}");
        assert_eq!(parse_user(path, "[agent_tracker.kinds]\nnope = 1\n").unwrap_err().code(), "unknown_key");
        assert_eq!(parse_user(path, "[agent_tracker.kinds]\nmain = 3\n").unwrap_err().code(), "type");
    }

    #[test]
    fn every_shipped_setting_resolves_to_its_default_without_overrides() {
        let r = Effective::resolve(&Layers::default(), &no_env);
        for e in defaults::all().iter().copied() {
            let got = r.get(e.key).unwrap_or_else(|| panic!("{} missing", e.key));
            assert_eq!((&got.value, got.source), (&e.value.to_json(), Source::Default), "{}", e.key);
        }
    }

    #[test]
    fn restart_only_matches_exact_keys_and_prefixes() {
        assert!(restart_only("daemon.workers") && restart_only("paths.rules_file") && restart_only("storage.anything"));
        assert!(!restart_only("daemon.queue") && !restart_only("daemon.worker_wait_ms"));
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = crate::testtmp::path(format!("ah-cfg-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reload_swaps_valid_edits_keeps_the_old_on_invalid_and_falls_back_when_deleted() {
        let d = tmp("reload");
        let paths = Paths { user: d.join("config.toml"), settings: Some(d.join("settings.json")) };
        let store = ConfigStore::load_from(paths.clone());
        let q = |s: &ConfigStore| s.snapshot().queue;
        let shipped = q(&store);
        std::fs::write(&paths.user, "[daemon]\nqueue = 77\n").unwrap();
        assert_eq!(store.reload(), Reload::Applied(2));
        assert_eq!(q(&store), 77);
        assert_eq!(store.snapshot().effective.get("daemon.queue").unwrap().source, Source::UserFile);
        std::fs::write(&paths.user, "[daemon]\nqueue = \"oops\"\n").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("type"));
        assert_eq!(q(&store), 77, "an invalid edit keeps the last good config");
        assert!(store.snapshot().last_error.as_deref().unwrap().starts_with("type"));
        std::fs::write(paths.settings.clone().unwrap(), "{ not json").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("type"), "the user file is still the first error");
        std::fs::write(&paths.user, "[daemon]\nqueue = 78\n").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("parse"), "a corrupt settings.json is invalid, not read as empty");
        assert_eq!(q(&store), 77);
        std::fs::write(paths.settings.clone().unwrap(), r#"{"daemon":{"queue":79}}"#).unwrap();
        assert_eq!(store.reload(), Reload::Applied(3));
        assert_eq!(q(&store), 79, "settings.json outranks the user file");
        assert!(store.snapshot().last_error.is_none());
        std::fs::remove_file(paths.settings.clone().unwrap()).unwrap();
        std::fs::remove_file(&paths.user).unwrap();
        assert_eq!(store.reload(), Reload::Applied(4));
        assert_eq!(q(&store), shipped, "deleted files fall back to the shipped defaults");
        assert_eq!(store.reload(), Reload::Unchanged);
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn an_unknown_field_in_a_known_setting_keeps_the_last_good_table_on_reload() {
        let paths = Paths { user: tmp("bad-field").join("config.toml"), settings: None };
        std::fs::write(&paths.user, "[agent_tracker.kinds]\nmain = 'custom'").unwrap();
        let store = ConfigStore::load_from(paths.clone());
        std::fs::write(&paths.user, "[agent_tracker.kinds]\nmain = 'changed'\nnope = 'bad'").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("unknown_key"));
        let snap = store.snapshot();
        assert_eq!(snap.effective.get("agent_tracker.kinds").unwrap().value["main"], "custom");
        assert!(snap.skipped.rows.is_empty());
    }

    #[test]
    fn a_rejected_qualified_row_cannot_leave_the_plain_guard_off() {
        let paths = Paths { user: tmp("guard-pair").join("config.toml"), settings: None };
        let plain = "[entries.sibling-sweep]\nmode = 'off'\n";
        let qualified = "[entries.'Stop/sibling-sweep']\nmode = 'on'\nbad_field = true\n";
        let baseline = crate::hookcfg::HookCfg::new(None, Default::default()).entry("Stop", "sibling-sweep").mode;
        assert_eq!(baseline, crate::hookcfg::Mode::On);
        for text in [format!("{plain}{qualified}"), format!("{qualified}{plain}")] {
            std::fs::write(&paths.user, text).unwrap();
            let s = ConfigStore::load_from(paths.clone()).snapshot();
            assert_eq!(s.hooks.entry("Stop", "sibling-sweep").mode, baseline);
            assert_eq!(s.skipped.count, 2);
        }
    }

    #[test]
    fn removed_hook_names_are_skips_on_reload_but_strict_validation_lists_them() {
        let paths = Paths { user: tmp("removed-hooks").join("config.toml"), settings: None };
        let store = ConfigStore::load_from(paths.clone());
        std::fs::write(
            &paths.user,
            r#"
daemon.queue = 76
[events.Gone]
mode = "off"
[entries.gone]
mode = "on"
[events.PostToolUse]
order = ["removed_order_id"]
[events.SessionStart]
max_rules = 4
"#,
        )
        .unwrap();
        let rejected = validate_file(&paths.user).unwrap_err();
        assert_eq!(rejected.len(), 3, "{rejected:?}");
        assert!(rejected.iter().all(|e| matches!(e, ConfigError::UnknownHook { .. })));
        assert_eq!(store.reload(), Reload::Applied(2));
        let s = store.snapshot();
        assert!(s.last_error.is_none());
        assert_eq!(s.skipped.count, 3);
        assert!(s.skipped.summary().unwrap().contains("removed_order_id"));
        assert_eq!((s.queue, s.hooks.event("SessionStart").max_rules), (76, 4));
        assert_eq!(store.reload(), Reload::Unchanged);
        for forbidden in ["mode = 'off'", "max_rules = 1"] {
            std::fs::write(&paths.user, format!("daemon.queue = 9\n[events.Stop]\n{forbidden}\norder = ['removed']")).unwrap();
            assert_eq!(store.reload(), Reload::Invalid("hooks"));
            assert_eq!(store.snapshot().queue, 76);
        }
        std::fs::write(&paths.user, "daemon = 3").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("type"));
        assert_eq!(store.snapshot().queue, 76);
    }

    #[test]
    fn a_cold_skip_survives_sibling_edits_but_a_new_bad_value_is_rejected() {
        for (initial, edit, reason) in [
            ("env.home = 'bad'", "env.home = 'changed'", "locked"),
            ("daemon.queue = -1", "daemon.queue = -2", "range"),
            ("daemon.queue = 'bad'", "daemon.queue = 'changed'", "type"),
            ("events.Stop.mode = 'off'", "events.Stop.mode = 'shadow'", "hooks"),
            ("entries.'Stop/sibling-sweep'.mode = 'invalid'", "entries.'Stop/sibling-sweep'.mode = 'bad'", "hooks"),
        ] {
            let paths = Paths { user: tmp("cold-skip").join("config.toml"), settings: None };
            std::fs::write(&paths.user, initial).unwrap();
            let store = ConfigStore::load_from(paths.clone());
            assert_eq!(store.reload(), Reload::Unchanged, "{initial}");
            let write = |row, rules| std::fs::write(&paths.user, format!("{row}\nevents.PostToolUse.max_rules = {rules}\n")).unwrap();
            write(initial, 3);
            assert_eq!(store.reload(), Reload::Applied(2), "{initial}");
            assert!(store.snapshot().last_error.is_none());
            write(edit, 4);
            assert_eq!(store.reload(), Reload::Invalid(reason), "{edit}");
            assert_eq!(store.snapshot().hooks.event("PostToolUse").max_rules, 3);
            write(initial, 5);
            assert_eq!(store.reload(), Reload::Applied(3));
            assert_eq!(store.snapshot().hooks.event("PostToolUse").max_rules, 5);
        }
    }

    #[test]
    fn repairing_a_broken_cold_file_applies_valid_siblings_then_resumes_edit_checks() {
        let paths = Paths { user: tmp("repair").join("config.toml"), settings: None };
        std::fs::write(&paths.user, "env.home = 'old'\n[daemon\nqueue = 73").unwrap();
        let store = ConfigStore::load_from(paths.clone());
        assert_eq!(store.reload(), Reload::Invalid("parse"));
        std::fs::write(&paths.user, "env.home = 'old'\n[daemon]\nqueue = 73").unwrap();
        assert!(matches!(store.reload(), Reload::Applied(_)));
        assert_eq!(store.snapshot().queue, 73);
        assert_eq!(store.snapshot().skipped.rows, ["locked: env.home"]);
        std::fs::write(&paths.user, "env.home = 'new'\n[daemon]\nqueue = 74").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("locked"));
        assert_eq!(store.snapshot().queue, 73);
    }

    #[test]
    fn a_quoted_dotted_skip_cannot_hide_an_edited_nested_setting_or_the_reverse() {
        for (a, b) in [(-1, -2), (-2, -1)] {
            let paths = Paths { user: tmp("dotted").join("config.toml"), settings: None };
            let write = |x, y| std::fs::write(&paths.user, format!("'daemon.queue' = {x}\n[daemon]\nqueue = {y}")).unwrap();
            write(-1, -1);
            let store = ConfigStore::load_from(paths.clone());
            assert_eq!(store.reload(), Reload::Unchanged);
            write(a, b);
            assert_eq!(store.reload(), Reload::Invalid("range"));
        }
    }

    #[test]
    fn a_nonfinite_skip_is_stable_but_changing_it_is_an_edit() {
        let paths = Paths { user: tmp("nan").join("config.toml"), settings: None };
        std::fs::write(&paths.user, "daemon.queue = nan").unwrap();
        let store = ConfigStore::load_from(paths.clone());
        assert_eq!(store.reload(), Reload::Unchanged);
        std::fs::write(&paths.user, "daemon.queue = inf").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("unsupported"));
    }

    #[test]
    fn only_contention_suppresses_a_skip_notice_on_a_lock_error() {
        use std::io::{Error, ErrorKind};
        assert!(!Skipped::lock_failure(Error::from(ErrorKind::WouldBlock)).unwrap());
        assert!(Skipped::lock_failure(Error::from(ErrorKind::Unsupported)).is_err());
    }

    #[test]
    fn the_skip_stamp_is_shipped_only() {
        assert!(matches!(parse_user(Path::new("config.toml"), "config.skipped_stamp_file = 'other'"), Err(ConfigError::Locked { .. })));
    }

    #[test]
    fn skipped_rows_are_bounded_but_hidden_changes_are_still_seen() {
        let paths = Paths { user: tmp("bounded").join("config.toml"), settings: None };
        let store = ConfigStore::load_from(paths.clone());
        let limit = defaults::num("config.skipped_max_names") as usize;
        let names = (0..limit).map(|n| format!("a_{n} = true\n")).collect::<String>();
        for (v, last) in [(2, "z_first"), (3, "z_second")] {
            std::fs::write(&paths.user, format!("{names}{last} = 1\n")).unwrap();
            assert_eq!(store.reload(), Reload::Applied(v));
            let s = store.snapshot();
            assert_eq!(s.skipped.rows.len(), limit + 1);
            assert_eq!(s.skipped.rows.last().unwrap(), &defaults::render("msg.cfg_skipped_more", &[("count", &1)]));
            assert!(!s.skipped.summary().unwrap().contains(last));
            assert_eq!(validate_file(&paths.user).unwrap_err().len(), limit + 1);
            assert_eq!(store.reload(), Reload::Unchanged);
        }
    }

    #[test]
    fn skipped_diagnostics_reload_even_when_the_effective_settings_do_not_change() {
        let paths = Paths { user: tmp("skipped-live").join("config.toml"), settings: None };
        let store = ConfigStore::load_from(paths.clone());
        for (version, key) in [(2, "gone"), (3, "another")] {
            std::fs::write(&paths.user, format!("[daemon]\nqueue = 76\n{key} = 9\n[events.PostToolUse]\nmax_rules = 3")).unwrap();
            assert_eq!(store.reload(), Reload::Applied(version));
            let s = store.snapshot();
            assert_eq!((s.queue, s.hooks.event("PostToolUse").max_rules), (76, 3));
            assert!(s.last_error.is_none());
            assert_eq!(s.skipped.rows.len(), 1);
            assert!(s.skipped.rows[0].contains(key));
            assert_eq!(store.reload(), Reload::Unchanged);
        }
        std::fs::write(&paths.user, "[daemon]\nqueue = 76\n[events.PostToolUse]\nmax_rules = 3").unwrap();
        assert_eq!(store.reload(), Reload::Applied(4));
        assert!(store.snapshot().skipped.rows.is_empty());
        for (row, why) in [("daemon.queue = -1", "range"), ("env.home = 'x'", "locked"), ("daemon.queue = false", "type")] {
            std::fs::write(&paths.user, format!("{row}\n[events.PostToolUse]\nmax_rules = 4")).unwrap();
            assert_eq!(store.reload(), Reload::Invalid(why));
            let s = store.snapshot();
            assert_eq!((s.queue, s.hooks.event("PostToolUse").max_rules), (76, 3));
        }
    }

    #[test]
    fn hook_sections_swap_atomically_with_the_settings_and_a_bad_one_keeps_the_last_good_snapshot() {
        let d = tmp("hooks-reload");
        let paths = Paths { user: d.join("config.toml"), settings: None };
        let store = ConfigStore::load_from(paths.clone());
        let cap = |s: &ConfigStore| s.snapshot().hooks.event("PostToolUse").max_rules;
        assert_eq!((cap(&store), store.snapshot().hooks.hash()), (0, ""));
        std::fs::write(&paths.user, "[daemon]\nqueue = 9\n[events.PostToolUse]\nmax_rules = 2\n").unwrap();
        assert_eq!(store.reload(), Reload::Applied(2));
        let s = store.snapshot();
        assert_eq!((s.queue, s.hooks.event("PostToolUse").max_rules), (9, 2), "settings and hook sections swap together");
        let h = s.hooks.hash().to_string();
        assert!(!h.is_empty());
        // a bad hook section rejects the whole file: neither the setting nor the section changes, and the error is reported
        std::fs::write(&paths.user, "[daemon]\nqueue = 11\n[events.PreToolUse]\nmode = \"off\"\n").unwrap();
        assert_eq!(store.reload(), Reload::Invalid("hooks"));
        let s = store.snapshot();
        assert_eq!((s.queue, s.hooks.event("PostToolUse").max_rules, s.hooks.hash()), (9, 2, h.as_str()), "the previous snapshot stays");
        assert!(s.last_error.as_deref().unwrap().starts_with("hooks"), "{:?}", s.last_error);
        // only a hook-section change is still a change
        std::fs::write(&paths.user, "[daemon]\nqueue = 9\n[events.PostToolUse]\nmax_rules = 3\n").unwrap();
        assert_eq!(store.reload(), Reload::Applied(3));
        assert_eq!((cap(&store), store.snapshot().last_error.clone()), (3, None));
        std::fs::remove_file(&paths.user).unwrap();
        assert_eq!(store.reload(), Reload::Applied(4));
        assert_eq!((cap(&store), store.snapshot().hooks.hash()), (0, ""), "a deleted file falls back to the defaults");
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn restart_only_edits_are_held_pending_and_the_running_value_stays() {
        let d = tmp("restart");
        let paths = Paths { user: d.join("config.toml"), settings: None };
        let store = ConfigStore::load_from(paths.clone());
        let running = store.snapshot().workers;
        std::fs::write(&paths.user, format!("[daemon]\nworkers = {}\nqueue = 9\n", running + 1)).unwrap();
        assert!(matches!(store.reload(), Reload::Applied(_)));
        let s = store.snapshot();
        assert_eq!((s.workers, s.queue), (running, 9), "queue is live, workers waits for a restart");
        assert_eq!(s.pending_restart, vec!["daemon.workers".to_string()]);
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn cold_owner_rejections_preserve_sibling_settings_and_hook_rows() {
        let d = tmp("owner-partial");
        let paths = Paths { user: d.join("config.toml"), settings: None };
        let text = r#"
[daemon]
queue = 77
removed_setting = 1
workers = "bad"
[config]
watch_ms = -1
user_file = "other.toml"
[events.PostToolUse]
max_rules = 2
[events.PreToolUse]
mode = "off"
budget_ms = 1
[events.RemovedEvent]
mode = "off"
[entries.removed_entry]
mode = "off"
[entries.invalid_date]
when = 1979-05-27
"#;
        std::fs::write(&paths.user, text).unwrap();
        let (layers, errors) = load_layers_cold(&paths);
        assert_eq!(layers.user.get("daemon.queue"), Some(&json!(77)));
        assert_eq!(layers.user.len(), 1);
        let mut codes = errors.iter().map(ConfigError::code).collect::<Vec<_>>();
        codes.sort_unstable();
        assert_eq!(codes, ["hooks", "locked", "range", "type", "unknown_hook", "unknown_hook", "unknown_key", "unsupported"]);
        let store = ConfigStore::load_from(paths);
        let snap = store.snapshot();
        assert_eq!(snap.hooks.event("PostToolUse").max_rules, 2);
        let guard = snap.hooks.event("PreToolUse");
        let shipped = crate::hookcfg::HookCfg::new(None, Default::default()).event("PreToolUse");
        assert_eq!((guard.mode, guard.budget_ms), (shipped.mode, shipped.budget_ms));
        assert_eq!(snap.queue, 77);
        assert!(snap.last_error.is_none());
        assert_eq!(store.report()["skipped"].as_array().unwrap().len(), errors.len());
    }

    #[test]
    fn an_invalid_engine_file_at_startup_runs_the_defaults() {
        let d = tmp("start-bad");
        let paths = Paths { user: d.join("config.toml"), settings: None };
        std::fs::write(&paths.user, "[daemon]\nqueue = [").unwrap();
        let store = ConfigStore::load_from(paths);
        let s = store.snapshot();
        assert_eq!(s.queue, Config::from_env().queue);
        assert!(s.last_error.as_deref().unwrap().starts_with("parse"));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn retired_transcript_overrides_preserve_the_rest_of_the_owner_file() {
        let user = parse_user(
            Path::new("config.toml"),
            r#"
[transcript]
horizon_bytes = 4000000
session_budget_bytes = 200000
fact_text_max_bytes = 512
task_map_max = 10
agent_map_max = 10
task_ids_max = 10
agent_tools = ["Agent"]
task_create_tool = "TaskCreate"
task_created_re = "created"
[daemon]
queue = 31
"#,
        )
        .unwrap();
        assert_eq!(user, BTreeMap::from([("daemon.queue".to_string(), Json::from(31))]));
    }

    #[test]
    fn a_user_file_with_the_retired_engine_cli_and_watcher_keys_still_loads_the_rest() {
        // #753: those two keys were dropped from the shipped schema once; a user override that still holds them must not discard the file
        let d = tmp("retired-keys");
        let paths = Paths { user: d.join("config.toml"), settings: None };
        std::fs::write(&paths.user, "[daemon]\nqueue = 31\n[devswarm_role]\nengine_cli = \"x mesh\"\nengine_watcher = \"x wake\"\n").unwrap();
        let s = ConfigStore::load_from(paths).snapshot();
        assert_eq!(s.queue, 31, "the other settings of the file still apply");
        assert!(s.last_error.is_none(), "the old keys are not an error: {:?}", s.last_error);
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn cold_start_reads_a_corrupt_settings_json_as_empty_like_node() {
        let d = tmp("cold-settings");
        let paths = Paths { user: d.join("config.toml"), settings: Some(d.join("settings.json")) };
        std::fs::write(paths.settings.clone().unwrap(), "{ not json").unwrap();
        std::fs::write(&paths.user, "[daemon]\nqueue = 31\n").unwrap();
        let s = ConfigStore::load_from(paths.clone()).snapshot();
        let node = Effective::resolve(
            &Layers { settings: Json::Null, user: parse_user(&paths.user, "[daemon]\nqueue = 31\n").unwrap(), ..Default::default() },
            &|n| std::env::var(n).ok(),
        );
        for (k, r) in node.iter() {
            assert_eq!(s.effective.get(k), Some(r), "{k}: a corrupt settings.json must read as {{}} at cold start");
        }
        assert_eq!(s.queue, 31, "the valid engine file still applies");
        assert!(s.last_error.as_deref().unwrap().starts_with("parse"), "the problem is still reported");
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    #[test]
    fn poll_debounces_then_reloads() {
        let d = tmp("poll");
        let paths = Paths { user: d.join("config.toml"), settings: None };
        let store = ConfigStore::load_from(paths.clone());
        std::fs::write(&paths.user, "[daemon]\nqueue = 5\n").unwrap();
        // first sighting only arms the debounce; a reload happens once the same change has stayed for the settle time
        let t = Instant::now();
        let mut got = None;
        while t.elapsed() < std::time::Duration::from_secs(5) && got.is_none() {
            got = store.poll();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(got, Some(Reload::Applied(2)));
        assert!(t.elapsed() >= defaults::millis("config.debounce_ms"), "debounced");
        assert_eq!(store.snapshot().queue, 5);
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent file is the goal state
    }

    /// A plugin copy holding what the judgement reads: a defaults index changed `age_s` ago and a manifest with `release` in it.
    fn plugin_at(root: &Path, release: &str, age_s: u64) {
        for (path, text) in [(crate::bootstrap::index_path(root), "index"), (defaults::Manifest::path(root), release)] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        let at = SystemTime::now() - std::time::Duration::from_secs(age_s);
        std::fs::File::options().write(true).open(crate::bootstrap::index_path(root)).unwrap().set_modified(at).unwrap();
    }

    /// The host's Claude registry with one enabled anti-hall entry per root.
    fn registered(home: &Path, roots: &[&Path]) {
        let entry = |i: usize| format!("anti-hall@m{i}");
        let plugins: Map<String, Json> = roots.iter().enumerate().map(|(i, r)| (entry(i), json!([{"installPath": r}]))).collect();
        let on: Map<String, Json> = (0..roots.len()).map(|i| (entry(i), Json::Bool(true))).collect();
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        std::fs::write(home.join(".claude/plugins/installed_plugins.json"), json!({"plugins": plugins}).to_string()).unwrap();
        std::fs::write(home.join(".claude/settings.json"), json!({"enabledPlugins": on}).to_string()).unwrap();
    }

    /// T-1178: the Codex hooks name one root; the Claude registry moves the store off it only for a newer, different release.
    #[test]
    fn the_host_files_settle_the_plugin_root_and_are_judged_once_per_change() {
        defaults::init().unwrap();
        let dir = crate::testtmp::path(format!("ah-cfg-root-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let (home, installed, cache) = (dir.join("home"), dir.join("installed"), dir.join("cache"));
        plugin_at(&installed, "one", 600);
        plugin_at(&cache, "one", 60);
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let command = format!("sh '{}/hooks/install.sh' Stop", installed.display());
        std::fs::write(home.join(".codex/hooks.json"), json!({"hooks":{"Stop":[{"hooks":[{"command": command}]}]}}).to_string()).unwrap();
        registered(&home, &[&cache]);
        let (installed, cache) = (installed.canonicalize().unwrap(), cache.canonicalize().unwrap());
        let mut store = ConfigStore::fixed(Config::from_env());
        store.home = Some(home.clone());
        let judged = || store.judgements.load(Ordering::SeqCst);
        let offer = |root: &Path| *lk(&store.offered) = Some((root.to_path_buf(), String::new()));

        offer(&cache);
        assert_eq!(store.target_from(Some(installed.clone())), Some(installed.clone()), "a newer copy of the same release stays");
        offer(&cache);
        assert_eq!(store.target_from(Some(installed.clone())), Some(installed.clone()));
        assert_eq!(judged(), 1, "nothing changed: no second judgement");

        plugin_at(&cache, "second", 60);
        offer(&cache);
        assert_eq!(store.target_from(Some(installed.clone())), Some(cache.clone()), "a newer, different registry release moves");
        offer(&installed);
        assert_eq!(store.target_from(Some(cache.clone())), Some(cache.clone()), "the older root named by a request does not move it back");
        assert_eq!(judged(), 2);

        let third = dir.join("third");
        plugin_at(&third, "third", 1);
        registered(&home, &[&cache, &third]);
        offer(&third);
        assert_eq!(store.target_from(Some(installed.clone())), Some(installed.clone()), "two enabled registry roots: the base");
        std::fs::remove_dir_all(&dir).ok();
    }
}
