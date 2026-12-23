//! T-1181: in the modules that handle paths a payload or a project names, an open, a listing or a write goes through `fsgate`, or
//! is listed with its reason in `tests/fs_gate_sources.toml` (which also names the modules and the calls looked for). A raw call
//! in a folder macOS guards keeps a worker waiting until the watchdog ends the daemon.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::path::{Path, PathBuf};

fn strings<'a>(data: &'a toml::Table, key: &str) -> Vec<&'a str> {
    data[key].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect()
}

fn field<'a>(entry: &'a toml::Value, key: &str) -> &'a str {
    entry.get(key).and_then(toml::Value::as_str).unwrap_or("")
}

/// The source files of `path`: itself, or every Rust file below it that is not a test or golden file.
fn sources(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    for e in std::fs::read_dir(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())) {
        let p = e.unwrap().path();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let test = ["tests", "tests.rs", "testkit.rs"].contains(&name.as_str()) || name.starts_with("golden");
        if !test && (p.is_dir() || name.ends_with(".rs")) {
            sources(&p, out);
        }
    }
}

/// The name of the function `line` declares.
fn declared(line: &str) -> Option<String> {
    let mut rest = line.trim_start();
    if let Some(r) = rest.strip_prefix("pub") {
        rest = match r.strip_prefix('(') {
            Some(scoped) => scoped.split_once(')')?.1,
            None => r,
        }
        .trim_start();
    }
    for word in ["const ", "unsafe ", "async "] {
        rest = rest.strip_prefix(word).unwrap_or(rest);
    }
    let name: String = rest.strip_prefix("fn ")?.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    Some(name)
}

#[test]
fn payload_path_modules_open_list_and_write_through_fsgate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data: toml::Table = std::fs::read_to_string(root.join("tests/fs_gate_sources.toml")).unwrap().parse().unwrap();
    let patterns = strings(&data, "patterns");
    let allow = data["allow"].as_array().unwrap();
    assert!(allow.iter().all(|a| !field(a, "reason").is_empty()), "every entry gives its reason");
    let mut used = vec![false; allow.len()];
    let mut bad = Vec::new();
    for module in strings(&data, "modules") {
        let mut files = Vec::new();
        sources(&root.join(module), &mut files);
        for path in files {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            let (mut function, mut body) = (String::new(), String::new());
            for (i, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
                // the trailing test module of a file
                if ["mod tests {", "pub mod tests {", "pub(crate) mod tests {"].iter().any(|m| line.starts_with(m)) {
                    break;
                }
                let text = line.trim();
                if text.starts_with("//") {
                    continue;
                }
                if let Some(name) = declared(line) {
                    function = name;
                    body.clear();
                }
                if !text.contains("fsgate::") && patterns.iter().any(|p| text.contains(p)) {
                    let mut listed = false;
                    for (k, a) in allow.iter().enumerate() {
                        if field(a, "file") == rel && field(a, "function") == function && text.contains(field(a, "text")) && body.contains(field(a, "needs")) {
                            used[k] = true;
                            listed = true;
                        }
                    }
                    if !listed {
                        bad.push(format!("{rel}:{} [{function}] {text}", i + 1));
                    }
                }
                body.push_str(text);
                body.push('\n');
            }
        }
    }
    assert!(bad.is_empty(), "raw calls (use fsgate, or list them with a reason in tests/fs_gate_sources.toml):\n{}", bad.join("\n"));
    let stale: Vec<String> = allow.iter().zip(&used).filter(|(_, u)| !**u).map(|(a, _)| format!("{} {}", field(a, "file"), field(a, "text"))).collect();
    assert!(stale.is_empty(), "entries that match no line any more: {stale:?}");
}
