//! Startup commands resolve owner help aliases before creating or refreshing state.
use crate::common::{TempDir, testtmp};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(root).unwrap().flatten() {
        if entry.path().is_dir() {
            files.extend(snapshot(&entry.path()));
        } else {
            files.insert(entry.path(), (std::fs::read(entry.path()).unwrap(), entry.metadata().unwrap().modified().unwrap()));
        }
    }
    files
}

#[test]
fn owner_help_aliases_leave_startup_state_untouched() {
    for source in ["shipped", "settings", "user"] {
        for args in [["config", "materialize", "--usage"].as_slice(), ["serve", "--usage"].as_slice()] {
            let root = TempDir::at(testtmp::path(format!("ah-startup-help-{source}-{}-{}", args[0], std::process::id())));
            let plugin = root.join("plugin");
            copy_tree(&crate::common::plugin_root().join("engine"), &plugin.join("engine"));
            let home = root.join("home");
            let state = root.join("state");
            std::fs::create_dir_all(&home).unwrap();
            match source {
                "shipped" => {
                    let path = plugin.join("engine/defaults/engine.toml");
                    let text = std::fs::read_to_string(&path).unwrap().replace("value = [\"--help\", \"-h\"]", "value = [\"--help\", \"-h\", \"--usage\"]");
                    std::fs::write(path, text).unwrap();
                }
                "settings" => {
                    std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
                    std::fs::write(home.join(".anti-hall/settings.json"), r#"{"cli":{"help_flags":["--help","-h","--usage"]}}"#).unwrap();
                }
                "user" => {
                    std::fs::create_dir_all(&state).unwrap();
                    std::fs::write(state.join("config.toml"), "[cli]\nhelp_flags = [\"--help\", \"-h\", \"--usage\"]\n").unwrap();
                }
                _ => unreachable!(),
            }
            let before = snapshot(&root);
            let had_state = state.exists();
            let out = Command::new(env!("CARGO_BIN_EXE_ah-engine"))
                .args(args)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap_or_default())
                .env("HOME", &home)
                .env("AH_ENGINE_DIR", &state)
                .env("AH_ENGINE_PLUGIN_ROOT", &plugin)
                .env("AH_ENGINE_NOSPAWN", "1")
                .current_dir(&root)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(0), "{source} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            assert!(String::from_utf8_lossy(&out.stdout).contains(args[0]), "{source} {args:?} must print command help");
            assert_eq!(snapshot(&root), before, "{source} {args:?} changed files");
            assert_eq!(state.exists(), had_state, "{source} {args:?} created state");
        }
    }
}
