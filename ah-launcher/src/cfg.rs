//! Settings: the plugin's TOML defaults (parsed by the `toml` crate), with the built-in copy as the per-key fallback.
//!
//! A defaults file that is missing or does not parse leaves its table empty, so every key it holds comes from `builtin`; a single
//! value of the wrong type does the same for that key. `bad_files` lists the files that were unusable, for the log.

use crate::builtin;
use crate::util::fill;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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
    routine_file: PathBuf,
    messages: Cfg,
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
        Settings {
            engine,
            dispatch,
            routine: OnceLock::new(),
            routine_file: dir.join(builtin::CFG_ROUTINE_FILE),
            messages,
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
        match key.split('.').next() {
            Some("nodeback") => &self.nodeback,
            Some("dispatch") => &self.dispatch,
            Some("routine") => self
                .routine
                .get_or_init(|| Cfg::load_why(&self.routine_file).unwrap_or_default()),
            Some("msg") => &self.messages,
            Some("doctor") | Some("doctor_msg") | Some("doctor_l") => &self.doctor,
            _ => &self.engine,
        }
    }

    /// The shipped value of `key` only (no built-in fallback): for the parity test and the selftest.
    pub fn shipped(&self, key: &str) -> Option<&toml::Value> {
        self.table(key).value(key)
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
