//! Settings: the plugin's TOML defaults (parsed by the `toml` crate), with the built-in copy as the per-key fallback.
//!
//! A defaults file that is missing or does not parse leaves its table empty, so every key it holds comes from `builtin`; a single
//! value of the wrong type does the same for that key. `bad_files` lists the files that were unusable, for the log.

use crate::builtin;
use crate::util::fill;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

// formatted by the engine's rustfmt.toml, not the launcher's
#[rustfmt::skip]
#[path = "../../ah-engine/crates/ah-scan/src/owner_schema.rs"]
mod owner_schema;
#[rustfmt::skip]
#[path = "../../ah-engine/crates/ah-scan/src/checks/guardkit/settings_json.rs"]
mod settings_json;

#[derive(Default)]
pub struct Cfg {
    doc: toml::Table,
}

impl Cfg {
    /// Err(path and the read or parse error) when the file is missing, unreadable (including non-UTF-8) or not valid TOML.
    pub fn load_why(path: &Path) -> Result<Cfg, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Cfg {
            doc: text
                .parse::<toml::Table>()
                .map_err(|e| format!("{}: {}", path.display(), e.to_string().replace('\n', " ")))?,
        })
    }

    fn entry(&self, key: &str) -> Option<&toml::Table> {
        let mut t = &self.doc;
        for seg in key.split('.') {
            t = t.get(seg)?.as_table()?;
        }
        Some(t)
    }

    fn value(&self, key: &str) -> Option<&toml::Value> {
        self.entry(key)?.get("value")
    }
}

#[derive(Default)]
pub struct Settings {
    engine: Cfg,
    dispatch: Cfg,
    /// Shared release ownership is needed only by updates and bootstrap parity checks.
    routine: OnceLock<Cfg>,
    wire: OnceLock<Cfg>,
    /// The engine's service-unit settings (`units.*`), read only by an update that starts the new daemon through the unit.
    units: OnceLock<Cfg>,
    /// The engine's role settings (`roles.*`), read only to tell the role gate's refusal of a spawned daemon apart.
    roles: OnceLock<Cfg>,
    routine_file: PathBuf,
    messages: Cfg,
    /// Owner-layer path metadata, also audited by the selftest against its shipped file.
    config: std::sync::OnceLock<Cfg>,
    /// Shared wrapper grammar. Missing grammar remains empty and capacity checks fail closed.
    wrappers: std::sync::OnceLock<Cfg>,
    wrappers_path: std::path::PathBuf,
    effective_wrappers: std::sync::OnceLock<Result<Cfg, String>>,
    discarded_wrappers: std::sync::OnceLock<Result<Cfg, String>>,
    uncertain_wrappers: std::sync::OnceLock<bool>,
    /// `doctor.toml`, loaded only by the doctor (`with_doctor`): the hook path never pays for parsing it.
    doctor: Cfg,
    /// `nodeback.toml`, loaded only by the Node fallback (`with_nodeback`).
    nodeback: Cfg,
    pub bad_files: Vec<String>,
    /// One reason per unusable file of `bad_files` (path plus the read or parse error), for the log.
    pub bad_why: Vec<String>,
}

fn nonneg(v: &toml::Value) -> Option<u64> {
    v.as_integer().and_then(|i| u64::try_from(i).ok())
}

fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn toml_lookup<'a>(table: &'a toml::Table, key: &str) -> Option<&'a toml::Value> {
    if let Some(value) = table.get(key) {
        return Some(value);
    }
    let (head, tail) = key.split_once('.')?;
    toml_lookup(table.get(head)?.as_table()?, tail)
}

fn json_lookup<'a>(object: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if let Some(value) = object.get(key) {
        return Some(value);
    }
    let (head, tail) = key.split_once('.')?;
    json_lookup(object.get(head)?, tail)
}

/// The engine's cfgstore shape rule: tables contain only shipped keys, lists follow their first item's type
/// (an empty shipped list takes strings), and partial tables retain the other shipped fields.
fn same_shape(default: &toml::Value, value: &toml::Value) -> bool {
    owner_schema::shape("", default, value).is_ok()
}

fn merge_value(default: &mut toml::Value, value: &toml::Value) {
    if let (toml::Value::Table(d), toml::Value::Table(v)) = (&mut *default, value) {
        for (key, value) in v {
            if let Some(base) = d.get_mut(key) {
                merge_value(base, value);
            }
        }
    } else {
        *default = value.clone();
    }
}

fn schema_error(error: owner_schema::Error) -> String {
    match error {
        owner_schema::Error::Unknown(key) => format!("unknown owner setting {key}"),
        owner_schema::Error::Locked(key) => format!("locked owner setting {key}"),
        owner_schema::Error::Type {
            key,
            expected,
            found,
        } => format!("{key}: {} {}", expected.message_key(), found.message_key()),
        owner_schema::Error::Range {
            key,
            value,
            min,
            max,
        } => format!("{key}: {value} [{min},{max}]"),
        owner_schema::Error::Unsupported(key) => format!("unsupported:{key}"),
        owner_schema::Error::Schema(message) => message,
    }
}

fn validate_owner_shell(cfg: &Cfg, table: &toml::Table, prefix: &str) -> Result<(), String> {
    for (key, value) in table {
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        if full != "shell" && !full.starts_with("shell.") {
            continue;
        }
        if let Some(entry) = cfg.entry(&full).filter(|e| e.contains_key("value")) {
            let default = &entry["value"];
            let outside_range = value.as_integer().is_some_and(|n| {
                entry
                    .get("min")
                    .and_then(toml::Value::as_integer)
                    .is_some_and(|min| n < min)
                    || entry
                        .get("max")
                        .and_then(toml::Value::as_integer)
                        .is_some_and(|max| n > max)
            });
            if !same_shape(default, value) || outside_range {
                return Err(format!("invalid owner setting {full}"));
            }
        } else if let Some(nested) = value.as_table() {
            validate_owner_shell(cfg, nested, &full)?;
        } else {
            return Err(format!("unknown owner setting {full}"));
        }
    }
    Ok(())
}

impl Settings {
    /// Reads the three core files of `dir`. An empty `dir` (no plugin root found) is all built-in.
    pub fn load(dir: &Path) -> Settings {
        let mut bad = Vec::new();
        let mut why = Vec::new();
        let mut one = |name: &str| {
            Cfg::load_why(&dir.join(name)).unwrap_or_else(|e| {
                bad.push(name.to_string());
                why.push(e);
                Cfg::default()
            })
        };
        let engine = one(builtin::CFG_ENGINE_FILE);
        let dispatch = one(builtin::CFG_DISPATCH_FILE);
        let messages = one(builtin::CFG_MESSAGES_FILE);
        let wrappers_path = dir.join(builtin::CFG_WRAPPER_FILE);
        Settings {
            engine,
            dispatch,
            routine: OnceLock::new(),
            wire: OnceLock::new(),
            units: OnceLock::new(),
            roles: OnceLock::new(),
            routine_file: dir.join(builtin::CFG_ROUTINE_FILE),
            messages,
            config: std::sync::OnceLock::new(),
            wrappers: std::sync::OnceLock::new(),
            wrappers_path,
            effective_wrappers: std::sync::OnceLock::new(),
            discarded_wrappers: std::sync::OnceLock::new(),
            uncertain_wrappers: std::sync::OnceLock::new(),
            doctor: Cfg::default(),
            nodeback: Cfg::default(),
            bad_files: bad,
            bad_why: why,
        }
    }

    /// Release-owned install arguments. A release without this contract predates the installation doctor gate.
    pub fn install_check_args(root: &Path) -> Result<Option<Vec<String>>, String> {
        let path = root.join(builtin::INSTALL_CHECK_FILE);
        let entry = match std::fs::symlink_metadata(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let inventory = root.join(builtin::RELEASE_INVENTORY_FILE);
                let entry = match std::fs::symlink_metadata(&inventory) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(format!("{}: {error}", inventory.display())),
                    Ok(entry) => entry,
                };
                let regular = entry.is_file()
                    || entry.file_type().is_symlink()
                        && std::fs::metadata(&inventory).is_ok_and(|target| target.is_file());
                if !regular {
                    return Err(format!(
                        "{}: {}",
                        inventory.display(),
                        std::io::Error::from(std::io::ErrorKind::InvalidData)
                    ));
                }
                let files: Vec<String> = std::fs::read(&inventory)
                    .map_err(|error| format!("{}: {error}", inventory.display()))
                    .and_then(|bytes| {
                        serde_json::from_slice(&bytes)
                            .map_err(|error| format!("{}: {error}", inventory.display()))
                    })?;
                if files.iter().any(|file| file == builtin::INSTALL_CHECK_FILE) {
                    return Err(format!("{}: {error}", path.display()));
                }
                return Ok(None);
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let regular = entry.is_file()
            || entry.file_type().is_symlink()
                && std::fs::metadata(&path).is_ok_and(|target| target.is_file());
        if !regular {
            return Err(format!(
                "{}: {}",
                path.display(),
                std::io::Error::from(std::io::ErrorKind::InvalidData)
            ));
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let release = Cfg {
            doc: text
                .parse::<toml::Table>()
                .map_err(|error| format!("{}: {error}", path.display()))?,
        };
        release
            .value("install.doctor_args")
            .and_then(toml::Value::as_array)
            .and_then(|args| {
                args.iter()
                    .map(|arg| arg.as_str().map(str::to_string))
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|args| !args.is_empty())
            .map(Some)
            .ok_or_else(|| format!("{}: install.doctor_args", path.display()))
    }

    /// Add the doctor's own file (`doctor.*` and `doctor_msg.*` keys) from `dir`.
    pub fn with_doctor(mut self, dir: &Path) -> Settings {
        match Cfg::load_why(&dir.join(builtin::CFG_DOCTOR_FILE)) {
            Ok(c) => self.doctor = c,
            Err(e) => {
                self.bad_files.push(builtin::CFG_DOCTOR_FILE.to_string());
                self.bad_why.push(e);
            }
        }
        self
    }

    /// Add the Node backup's own file (`nodeback.*` keys and `files.shadow_ledger`) from `dir`.
    pub fn with_nodeback(mut self, dir: &Path) -> Settings {
        match Cfg::load_why(&dir.join(builtin::CFG_NODEBACK_FILE)) {
            Ok(c) => self.nodeback = c,
            Err(e) => {
                self.bad_files.push(builtin::CFG_NODEBACK_FILE.to_string());
                self.bad_why.push(e);
            }
        }
        self
    }

    fn table(&self, key: &str) -> &Cfg {
        if key == builtin::NODEBACK_LEDGER_KEY {
            return &self.nodeback;
        }
        if key.starts_with("config.") || key == "env.config" || key == "env.settings" {
            return self.config.get_or_init(|| {
                Cfg::load_why(&self.wrappers_path.with_file_name(builtin::CFG_CONFIG_FILE))
                    .unwrap_or_default()
            });
        }
        match key.split('.').next() {
            Some("nodeback") => &self.nodeback,
            Some("dispatch") => &self.dispatch,
            Some("shell") => self
                .wrappers
                .get_or_init(|| Cfg::load_why(&self.wrappers_path).unwrap_or_default()),
            Some("fail_open") => self.wire.get_or_init(|| {
                Cfg::load_why(&self.wrappers_path.with_file_name(builtin::CFG_WIRE_FILE))
                    .unwrap_or_default()
            }),
            Some("routine") => self
                .routine
                .get_or_init(|| Cfg::load_why(&self.routine_file).unwrap_or_default()),
            Some("units") => self.units.get_or_init(|| {
                Cfg::load_why(&self.routine_file.with_file_name(builtin::CFG_UNITS_FILE))
                    .unwrap_or_default()
            }),
            Some("roles") => self.roles.get_or_init(|| {
                Cfg::load_why(&self.routine_file.with_file_name(builtin::CFG_ROLES_FILE))
                    .unwrap_or_default()
            }),
            Some("msg") => &self.messages,
            Some("doctor") | Some("doctor_msg") | Some("doctor_l") => &self.doctor,
            _ => &self.engine,
        }
    }

    /// The shipped value of `key` only (no built-in fallback): for the parity test and the selftest.
    pub fn shipped(&self, key: &str) -> Option<&toml::Value> {
        self.table(key).value(key)
    }

    /// The owner's effective shell setting. The capacity fallback cannot use shipped values after an owner-file read failed.
    pub fn wrapper_value(&self, key: &str, owner: bool) -> Option<&toml::Value> {
        self.effective_wrappers(owner).as_ref().ok()?.value(key)
    }

    pub fn wrapper_num(&self, key: &str, owner: bool) -> u64 {
        self.wrapper_value(key, owner)
            .and_then(nonneg)
            .unwrap_or_default()
    }

    /// A failed grammar or owner-layer read. Missing owner files are empty layers, as in the engine.
    pub fn wrapper_error(&self) -> Option<&str> {
        self.effective_wrappers(true)
            .as_ref()
            .err()
            .map(String::as_str)
    }

    pub fn wrapper_user_uncertain(&self) -> bool {
        let _ = self.effective_wrappers(true);
        self.uncertain_wrappers.get().copied().unwrap_or_default()
    }

    fn effective_wrappers(&self, owner: bool) -> &Result<Cfg, String> {
        let cache = if owner {
            &self.effective_wrappers
        } else {
            &self.discarded_wrappers
        };
        cache.get_or_init(|| self.load_effective_wrappers(owner))
    }

    fn owner_schema(
        &self,
        key: &str,
        wrappers: &Cfg,
        meta: &Cfg,
    ) -> Result<Option<owner_schema::Schema>, String> {
        let locked = meta
            .value("config.locked")
            .and_then(toml::Value::as_array)
            .is_some_and(|a| {
                a.iter().filter_map(toml::Value::as_str).any(|name| {
                    if let Some(prefix) = name.strip_suffix('*') {
                        key.starts_with(prefix)
                    } else if name.ends_with('.') {
                        key.starts_with(name)
                    } else {
                        key == name
                    }
                })
            });
        let entry = |cfg: &Cfg| {
            cfg.entry(key).and_then(|e| {
                Some(owner_schema::Schema {
                    value: e.get("value")?.clone(),
                    min: e.get("min").and_then(toml::Value::as_integer),
                    max: e.get("max").and_then(toml::Value::as_integer),
                    locked,
                })
            })
        };
        for cfg in [wrappers, meta, &self.engine, &self.dispatch, &self.messages] {
            if let Some(schema) = entry(cfg) {
                return Ok(Some(schema));
            }
        }
        if !key.contains('.') {
            return Ok(None);
        }
        let dir = self.wrappers_path.parent().unwrap_or_else(|| Path::new(""));
        let index = Cfg::load_why(&dir.join(builtin::CFG_MARKER_FILE))?;
        let mut files = index
            .doc
            .get("files")
            .and_then(toml::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(toml::Value::as_str)
                    .map(|name| dir.join(name))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some(extra) = index.doc.get("extra_dir").and_then(toml::Value::as_str) {
            match std::fs::read_dir(dir.join(extra)) {
                Ok(rows) => {
                    let mut extra_files = Vec::new();
                    for row in rows {
                        let path = row.map_err(|e| e.to_string())?.path();
                        if path.extension() == Path::new(builtin::CFG_CONFIG_FILE).extension() {
                            extra_files.push(path);
                        }
                    }
                    extra_files.sort();
                    files.extend(extra_files);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let header = format!("[{key}]");
        for path in files {
            // Only parse the file containing this setting. Whole-file reads remain bounded to one shipped file at a time.
            if let Some(text) = read_optional(&path)?
                && text.contains(&header)
            {
                let cfg = Cfg {
                    doc: text.parse::<toml::Table>().map_err(|e| e.to_string())?,
                };
                if let Some(schema) = entry(&cfg) {
                    return Ok(Some(schema));
                }
            }
        }
        Ok(None)
    }

    fn load_effective_wrappers(&self, owner: bool) -> Result<Cfg, String> {
        let mut cfg = Cfg::load_why(&self.wrappers_path)?;
        let meta_path = self.wrappers_path.with_file_name(builtin::CFG_CONFIG_FILE);
        let meta = match read_optional(&meta_path)? {
            Some(text) => Cfg {
                doc: text
                    .parse::<toml::Table>()
                    .map_err(|e| format!("{}: {e}", meta_path.display()))?,
            },
            None => Cfg::default(),
        };
        let text = |key: &str| {
            meta.value(key)
                .and_then(toml::Value::as_str)
                .or_else(|| builtin::text(key))
                .unwrap_or_default()
        };
        let env_path = |key: &str| std::env::var(text(key)).ok().map(std::path::PathBuf::from);
        let home = std::env::var(self.text("env.home")).ok();
        let base = home
            .as_ref()
            .filter(|h| !h.is_empty())
            .map(|h| std::path::PathBuf::from(h).join(self.text("paths.base_dir")));
        let state = std::env::var(self.text("env.dir"))
            .ok()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(home.unwrap_or_else(|| self.text("paths.fallback_tmp")))
                    .join(self.text("paths.base_dir"))
                    .join(self.text("paths.state_dir"))
            });
        let user_path =
            env_path("env.config").unwrap_or_else(|| state.join(text("config.user_file")));
        let settings_path =
            env_path("env.settings").or_else(|| base.map(|p| p.join(text("config.settings_file"))));
        let mut user = read_optional(&user_path)?
            .map(|s| s.parse::<toml::Table>().map_err(|e| e.to_string()))
            .transpose()?
            .unwrap_or_default();
        validate_owner_shell(&cfg, &user, "")?;
        let has_wrappers = [
            "shell.wrapper_grammar",
            "shell.wrapper_grammar_max_cands",
            "shell.wrapper_grammar_max_depth",
            "shell.wrapper_split_append",
        ]
        .iter()
        .any(|key| toml_lookup(&user, key).is_some());
        let events = user.remove("events");
        let entries = user.remove("entries");
        let mut user_values = std::collections::BTreeMap::new();
        if has_wrappers {
            let mut schema = |key: &str| self.owner_schema(key, &cfg, &meta);
            let retired = meta
                .value("config.retired_keys")
                .and_then(toml::Value::as_array)
                .map(|a| a.iter().filter_map(toml::Value::as_str).collect::<Vec<_>>())
                .unwrap_or_default();
            owner_schema::flatten("", &user, &mut user_values, &mut schema, &retired)
                .map_err(schema_error)?;
        }
        if owner {
            // Dynamic hook predicates need the live engine validator. Both possible wrapper settings must agree
            // before the independent timeout fallback passes a call from such a file.
            let _ = self
                .uncertain_wrappers
                .set(has_wrappers && (events.is_some() || entries.is_some()));
        }
        let settings = settings_path
            .as_deref()
            .map(read_optional)
            .transpose()?
            .flatten()
            .map(|s| {
                settings_json::parse_settings_as_js(&s)
                    .map(|(v, _)| v)
                    .ok_or_else(|| "settings_json".to_string())
            })
            .transpose()?;
        if settings.as_ref().is_some_and(|s| !s.is_object()) {
            return Err("settings_root".to_string());
        }
        for key in [
            "shell.wrapper_grammar",
            "shell.wrapper_grammar_max_cands",
            "shell.wrapper_grammar_max_depth",
            "shell.wrapper_split_append",
        ] {
            let entry = cfg.entry(key).ok_or_else(|| format!("missing {key}"))?;
            let default = entry
                .get("value")
                .ok_or_else(|| format!("missing {key}.value"))?;
            let valid = match key {
                "shell.wrapper_grammar" => default.as_table().is_some_and(|t| !t.is_empty()),
                "shell.wrapper_split_append" => default.is_array(),
                _ => nonneg(default).is_some_and(|n| n > 0),
            };
            if !valid {
                return Err(format!("invalid shipped setting {key}"));
            }
            let mut value = default.clone();
            if let Some(raw) = user_values.get(key).filter(|_| owner) {
                merge_value(&mut value, raw);
            }
            let (section, name) = key
                .split_once('.')
                .ok_or_else(|| format!("invalid setting key {key}"))?;
            if let Some(raw) = settings
                .as_ref()
                .and_then(|s| s.get(section))
                .and_then(|s| json_lookup(s, name))
            {
                // The engine's settings.json layer coerces integer strings and clamps caps. A valid table overlays
                // the shipped schema, independently of the lower-precedence user TOML layer (cfgstore::resolve_one).
                let override_value = if default.is_integer() {
                    let number = match raw {
                        serde_json::Value::String(s) => s.trim().parse::<f64>().ok(),
                        serde_json::Value::Number(n) => n.as_f64(),
                        _ => None,
                    };
                    number
                        .filter(|n| n.is_finite() && n.fract() == 0.0)
                        .map(|n| toml::Value::Integer(n as i64))
                } else {
                    toml::Value::try_from(raw).ok().filter(|v| {
                        same_shape(default, v)
                            && match v {
                                toml::Value::Table(t) => !t.is_empty(),
                                toml::Value::Array(a) => !a.is_empty(),
                                _ => true,
                            }
                    })
                };
                if let Some(raw) = override_value {
                    value = default.clone();
                    merge_value(&mut value, &raw);
                }
            }
            if let Some(name) = entry.get("env").and_then(toml::Value::as_str)
                && default.is_integer()
                && let Some(n) = std::env::var(name)
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
            {
                value = toml::Value::Integer(n.min(i64::MAX as u64) as i64);
            }
            if let Some(n) = value.as_integer() {
                let min = entry
                    .get("min")
                    .and_then(toml::Value::as_integer)
                    .unwrap_or(i64::MIN);
                let max = entry
                    .get("max")
                    .and_then(toml::Value::as_integer)
                    .unwrap_or(i64::MAX);
                value = toml::Value::Integer(n.clamp(min, max));
            }
            let (section, name) = key
                .split_once('.')
                .ok_or_else(|| format!("invalid setting key {key}"))?;
            cfg.doc
                .get_mut(section)
                .and_then(toml::Value::as_table_mut)
                .and_then(|t| t.get_mut(name))
                .and_then(toml::Value::as_table_mut)
                .ok_or_else(|| format!("missing {key}"))?
                .insert("value".to_string(), value);
        }
        Ok(cfg)
    }

    /// The environment override of a numeric key (all digits), when the key names one and it is set.
    fn env_num(&self, key: &str) -> Option<u64> {
        self.table(key)
            .entry(key)
            .and_then(|e| e.get("env"))
            .and_then(|e| e.as_str())
            .and_then(|n| std::env::var(n).ok())
            .and_then(|v| {
                let v: String = v.chars().filter(|c| !c.is_whitespace()).collect();
                (!v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
                    .then(|| v.parse().ok())
                    .flatten()
            })
    }

    /// A number with a per-event override: the `event` row of the table `table_key` (the file's, else the built-in's) when it has
    /// one, else `key`; a set environment variable of `key` wins over the table for every event.
    pub fn num_event(&self, key: &str, table_key: &str, event: &str) -> u64 {
        if self.env_num(key).is_some() {
            return self.num(key);
        }
        let file = self
            .table(table_key)
            .value(table_key)
            .and_then(|v| v.as_table())
            .and_then(|t| t.get(event))
            .and_then(nonneg);
        file.or_else(|| builtin::table_num(table_key, event))
            .unwrap_or_else(|| self.num(key))
    }

    /// A number: the environment override (all digits) if the key names one, else the file value, else the built-in; clamped to
    /// the entry's min and max.
    pub fn num(&self, key: &str) -> u64 {
        let t = self.table(key);
        let from_env = self.env_num(key);
        let mut v = from_env
            .or_else(|| t.value(key).and_then(nonneg))
            .or_else(|| builtin::num(key))
            .unwrap_or(0);
        if let Some(min) = t.entry(key).and_then(|e| e.get("min")).and_then(nonneg) {
            v = v.max(min);
        }
        if let Some(max) = t.entry(key).and_then(|e| e.get("max")).and_then(nonneg) {
            v = v.min(max);
        }
        v
    }

    /// One field of a per-field table setting (`{ default = 0, SessionStart = 1100, ... }`): the file's entry for `field`, else the
    /// file's `default`, else the built-in table's entry and `default`. `None` when no table is there at all.
    pub fn num_for(&self, key: &str, field: &str) -> Option<u64> {
        let file = |f: &str| {
            self.table(key)
                .value(key)
                .and_then(|v| v.as_table())
                .and_then(|t| t.get(f))
                .and_then(nonneg)
        };
        file(field)
            .or_else(|| file("default"))
            .or_else(|| builtin::table_num(key, field))
            .or_else(|| builtin::table_num(key, "default"))
    }

    pub fn text(&self, key: &str) -> String {
        self.table(key)
            .value(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| builtin::text(key))
            .unwrap_or_default()
            .to_string()
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        let from_file: Option<Vec<String>> = self
            .table(key)
            .value(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            });
        from_file
            .or_else(|| builtin::list(key).map(|l| l.iter().map(|s| s.to_string()).collect()))
            .unwrap_or_default()
    }

    /// One field of a table of lists (`{ decision = ["block"], .. }`): the file's entry, else the built-in table's.
    pub fn list_for(&self, key: &str, field: &str) -> Vec<String> {
        let from_file: Option<Vec<String>> = self
            .table(key)
            .value(key)
            .and_then(|v| v.as_table())
            .and_then(|t| t.get(field))
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            });
        from_file
            .or_else(|| {
                builtin::list_table(key, field).map(|l| l.iter().map(|s| s.to_string()).collect())
            })
            .unwrap_or_default()
    }

    pub fn msg(&self, key: &str, subs: &[(&str, &str)]) -> String {
        fill(&self.text(key), subs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "ah-cfg-{tag}-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn missing_dir_is_all_builtin() {
        let s = Settings::load(Path::new(""));
        assert_eq!(s.bad_files.len(), 3);
        assert_eq!(
            s.num("client.deadline_ms"),
            builtin::num("client.deadline_ms").unwrap()
        );
        assert!(!s.text("msg.launcher_internal").is_empty());
        assert_eq!(s.list("launcher.hosts"), vec!["claude", "codex"]);
    }

    #[test]
    fn routine_is_read_only_when_release_ownership_is_requested() {
        let d = tempdir("routine-lazy");
        let s = Settings::load(&d);
        assert!(s.routine.get().is_none());
        assert!(!s.text("msg.launcher_internal").is_empty());
        assert!(s.routine.get().is_none());
        // A file created after hook settings load must be seen by the first updater read.
        std::fs::write(
            d.join(builtin::CFG_ROUTINE_FILE),
            "[routine.release_owned_trees]\nvalue = [\"owned-test\"]\n",
        )
        .unwrap();
        assert_eq!(s.list("routine.release_owned_trees"), vec!["owned-test"]);
        assert!(s.routine.get().is_some());
    }

    #[test]
    fn install_contract_distinguishes_legacy_releases_from_invalid_contracts() {
        let root = tempdir("install-contract");
        assert!(Settings::install_check_args(&root).unwrap().is_none());
        let file = root.join(builtin::INSTALL_CHECK_FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "invalid = [").unwrap();
        assert!(Settings::install_check_args(&root).is_err());
        std::fs::write(&file, "[install.doctor_args]\nvalue = []\n").unwrap();
        assert!(Settings::install_check_args(&root).is_err());
        std::fs::write(
            &file,
            "[install.doctor_args]\nvalue = [\"doctor\", \"--install-check\"]\n",
        )
        .unwrap();
        assert_eq!(
            Settings::install_check_args(&root).unwrap().unwrap(),
            vec!["doctor", "--install-check"]
        );
    }

    #[test]
    fn missing_install_contract_uses_the_release_inventory() {
        let root = tempdir("missing-install-contract-inventory");
        let inventory = root.join(builtin::RELEASE_INVENTORY_FILE);
        std::fs::create_dir_all(inventory.parent().unwrap()).unwrap();
        std::fs::write(&inventory, "[\"engine/defaults/index.toml\"]").unwrap();
        assert!(Settings::install_check_args(&root).unwrap().is_none());
        std::fs::write(
            &inventory,
            serde_json::to_vec(&[builtin::INSTALL_CHECK_FILE]).unwrap(),
        )
        .unwrap();
        assert!(Settings::install_check_args(&root).is_err());
        std::fs::write(&inventory, "invalid json").unwrap();
        assert!(Settings::install_check_args(&root).is_err());
    }

    #[test]
    fn missing_install_contract_rejects_unreadable_inventory_entries() {
        let _guard = crate::CHILD_SPAWN
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for kind in ["directory", "fifo", "dangling", "fifo-link", "regular-link"] {
            let root = tempdir(&format!("inventory-{kind}"));
            let file = root.join(builtin::RELEASE_INVENTORY_FILE);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            match kind {
                "directory" => std::fs::create_dir(&file).unwrap(),
                "fifo" => assert!(
                    std::process::Command::new("mkfifo")
                        .arg(&file)
                        .status()
                        .unwrap()
                        .success()
                ),
                "dangling" => {
                    std::os::unix::fs::symlink("missing-inventory-target", &file).unwrap()
                }
                _ => {
                    let target = root.join("inventory-target");
                    if kind == "fifo-link" {
                        assert!(
                            std::process::Command::new("mkfifo")
                                .arg(&target)
                                .status()
                                .unwrap()
                                .success()
                        );
                    } else {
                        std::fs::write(&target, "[\"engine/defaults/index.toml\"]").unwrap();
                    }
                    std::os::unix::fs::symlink(&target, &file).unwrap();
                }
            }
            if kind == "regular-link" {
                assert!(Settings::install_check_args(&root).unwrap().is_none());
            } else {
                assert!(Settings::install_check_args(&root).is_err(), "{kind}");
            }
        }
    }

    #[test]
    fn install_contract_rejects_dangling_links_and_special_files() {
        let _guard = crate::CHILD_SPAWN
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for kind in ["dangling", "directory", "fifo", "regular-link"] {
            let root = tempdir(kind);
            let file = root.join(builtin::INSTALL_CHECK_FILE);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            match kind {
                "dangling" => std::os::unix::fs::symlink("missing-target", &file).unwrap(),
                "directory" => std::fs::create_dir(&file).unwrap(),
                "fifo" => assert!(
                    std::process::Command::new("mkfifo")
                        .arg(&file)
                        .status()
                        .unwrap()
                        .success()
                ),
                _ => {
                    std::fs::write(
                        root.join("contract"),
                        "[install.doctor_args]\nvalue = [\"doctor\", \"--install-check\"]\n",
                    )
                    .unwrap();
                    std::os::unix::fs::symlink(root.join("contract"), &file).unwrap();
                    assert!(Settings::install_check_args(&root).unwrap().is_some());
                    continue;
                }
            }
            assert!(Settings::install_check_args(&root).is_err(), "{kind}");
        }
    }

    #[test]
    fn wrong_type_and_clamps() {
        let d = tempdir("a");
        std::fs::write(
            d.join(builtin::CFG_ENGINE_FILE),
            "[launcher.stdin_idle_ms]\nvalue = \"x\"\nmin = 5\n[launcher.spawn_retry_max]\nvalue = 99\nmax = 3\n[launcher.hosts]\nvalue = 4\n",
        )
        .unwrap();
        let s = Settings::load(&d);
        assert_eq!(
            s.num("launcher.stdin_idle_ms"),
            builtin::num("launcher.stdin_idle_ms").unwrap().max(5)
        );
        assert_eq!(s.num("launcher.spawn_retry_max"), 3);
        assert_eq!(s.list("launcher.hosts"), vec!["claude", "codex"]);
        assert!(
            s.bad_files
                .contains(&builtin::CFG_DISPATCH_FILE.to_string())
        );
        assert!(!s.bad_files.contains(&builtin::CFG_ENGINE_FILE.to_string()));
    }

    #[test]
    fn invalid_toml_falls_back() {
        let d = tempdir("b");
        std::fs::write(d.join(builtin::CFG_ENGINE_FILE), "[[[ not toml").unwrap();
        let s = Settings::load(&d);
        assert!(s.bad_files.contains(&builtin::CFG_ENGINE_FILE.to_string()));
        assert_eq!(
            s.num("launcher.cpu_hard_s"),
            builtin::num("launcher.cpu_hard_s").unwrap()
        );
    }
}
