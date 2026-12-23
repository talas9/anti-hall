//! T-1181: in the source that handles paths a payload, a project or a descriptor names, an open, a listing or a write goes through
//! `fsgate`, or is listed with its reason in `tests/fs_gate_sources.toml` (which also names what is scanned, what is left out and
//! the calls looked for). A raw call in a folder macOS guards keeps a worker waiting until the watchdog ends the daemon.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use regex::Regex;
use std::path::{Path, PathBuf};

fn strings<'a>(data: &'a toml::Table, key: &str) -> Vec<&'a str> {
    data[key].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect()
}

fn entries<'a>(data: &'a toml::Table, key: &str) -> &'a [toml::Value] {
    data.get(key).and_then(toml::Value::as_array).map_or(&[][..], Vec::as_slice)
}

fn field<'a>(entry: &'a toml::Value, key: &str) -> &'a str {
    entry.get(key).and_then(toml::Value::as_str).unwrap_or("")
}

/// The functions an `[[allow]]` entry names: its `functions`, else its one `function`.
fn functions_of(entry: &toml::Value) -> Vec<&str> {
    match entry.get("functions").and_then(toml::Value::as_array) {
        Some(list) => list.iter().filter_map(toml::Value::as_str).collect(),
        None => vec![field(entry, "function")],
    }
}

/// The source files of `path`: itself, or every Rust file below it that is not a test or golden file.
fn sources(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).map(|e| e.unwrap().path()).collect();
    found.sort();
    for p in found {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        let test = ["tests", "tests.rs", "testkit.rs"].contains(&name.as_str()) || name.starts_with("golden");
        if !test && (p.is_dir() || name.ends_with(".rs")) {
            sources(&p, out);
        }
    }
}

/// Every line outside the `#[cfg(test)] mod x { }` blocks, with its number; the code after such a block is kept.
fn production(src: &str) -> Vec<(usize, &str)> {
    let module = Regex::new(r"^(pub(\([^)]*\))? +)?mod +\w+ *\{").unwrap();
    let lines: Vec<&str> = src.lines().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < lines.len() {
        let t = lines[i].trim();
        if t.starts_with("#[cfg(test)]") || t.starts_with("#[cfg(all(test") {
            let (mut j, mut rest) = (i, t.split_once(']').map_or("", |(_, r)| r.trim()));
            while rest.is_empty() && j + 1 < lines.len() {
                j += 1;
                rest = lines[j].trim();
                if rest.starts_with("#[") || rest.starts_with("//") {
                    rest = "";
                }
            }
            if module.is_match(rest) {
                if !rest.ends_with('}') {
                    let close = format!("{}}}", &lines[j][..lines[j].len() - lines[j].trim_start().len()]);
                    while j + 1 < lines.len() && lines[j] != close {
                        j += 1;
                    }
                    assert!(lines[j] == close, "a test module never closes: {rest}");
                }
                i = j + 1;
                continue;
            }
        }
        out.push((i + 1, lines[i]));
        i += 1;
    }
    out
}

/// The paths one `use` tree names, with its braces taken apart.
fn split_use(tree: &str, prefix: &str, out: &mut Vec<String>) {
    let tree = tree.trim();
    let Some((head, rest)) = tree.split_once('{') else {
        out.push(format!("{prefix}{tree}"));
        return;
    };
    let head = format!("{prefix}{head}");
    let body = rest.rsplit_once('}').map_or(rest, |(b, _)| b);
    let (mut depth, mut start) = (0i32, 0);
    for (k, c) in body.char_indices().chain(std::iter::once((body.len(), ','))) {
        depth += i32::from(c == '{') - i32::from(c == '}');
        if c == ',' && depth == 0 {
            if !body[start..k].trim().is_empty() {
                split_use(&body[start..k], &head, out);
            }
            start = k + 1;
        }
    }
}

/// The lines that are neither comments nor `use` statements, and the paths those statements import.
fn statements<'a>(lines: Vec<(usize, &'a str)>) -> (Vec<(usize, &'a str)>, Vec<String>) {
    let start = Regex::new(r"^(pub(\([^)]*\))? +)?use +").unwrap();
    let (mut code, mut imports, mut open) = (Vec::new(), Vec::new(), None::<String>);
    for (n, line) in lines {
        let mut t = line.trim();
        if t.starts_with("//") {
            continue;
        }
        if open.is_none() {
            let Some(m) = start.find(t) else {
                code.push((n, line));
                continue;
            };
            open = Some(String::new());
            t = &t[m.end()..];
        }
        let statement = open.as_mut().unwrap();
        statement.push_str(t);
        statement.push(' ');
        if let Some((done, _)) = statement.split_once(';') {
            split_use(done, "", &mut imports);
            open = None;
        }
    }
    (code, imports)
}

/// The names a file may call bare because it imports them from `std::fs`. An alias of the module or of a type the patterns name
/// would hide calls, so it fails here.
fn imported(imports: &[String], names: &[&str]) -> Vec<String> {
    let hidden = Regex::new(r"^std::fs(::self|::File|::OpenOptions)?$").unwrap();
    let mut found = Vec::new();
    for path in imports {
        let (path, alias) = path.trim().split_once(" as ").unwrap_or((path.trim(), ""));
        let path = path.replace(' ', "");
        let path = path.strip_prefix("::").unwrap_or(&path);
        let alias = alias.trim();
        assert!(alias.is_empty() || alias == "_" || !hidden.is_match(path), "an alias hides the calls looked for: {path}");
        let Some(last) = path.strip_prefix("std::fs::").and_then(|p| p.rsplit("::").next()) else { continue };
        if last == "*" {
            found.extend(names.iter().map(|n| (*n).to_string()));
        } else if names.contains(&last) {
            found.push(if alias.is_empty() { last } else { alias }.to_string());
        }
    }
    found
}

/// A pattern that ends in a name matches that name only, not a longer one.
fn pattern_of(pattern: &str) -> Regex {
    let tail = if pattern.ends_with(|c: char| c.is_alphanumeric() || c == '_') { r"(\W|$)" } else { "" };
    Regex::new(&format!("{}{tail}", regex::escape(pattern))).unwrap()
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

/// Whether `rel` is `prefix` or lies below it.
fn under(rel: &str, prefix: &str) -> bool {
    rel.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The root package and every crate under `crates/`.
fn members(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> =
        std::fs::read_dir(root.join("crates")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.join("Cargo.toml").is_file()).collect();
    found.sort();
    found.insert(0, root.to_path_buf());
    found
}

#[test]
fn payload_path_modules_open_list_and_write_through_fsgate() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data: toml::Table = std::fs::read_to_string(root.join("tests/fs_gate_sources.toml")).unwrap().parse().unwrap();
    let patterns: Vec<Regex> = strings(&data, "patterns").into_iter().map(pattern_of).collect();
    let (names, modules) = (strings(&data, "imported"), strings(&data, "modules"));
    let (allow, exclude) = (entries(&data, "allow"), entries(&data, "exclude"));
    assert!(allow.iter().chain(exclude).all(|a| !field(a, "reason").is_empty()), "every entry gives its reason");
    let mut used: Vec<Vec<String>> = vec![Vec::new(); allow.len()];
    let (mut used_exclude, mut used_module) = (vec![false; exclude.len()], vec![false; modules.len()]);
    let (mut bad, mut unknown) = (Vec::new(), Vec::new());
    for member in members(root) {
        let mut files = Vec::new();
        sources(&member.join("src"), &mut files);
        for path in files {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            // of a module and an exclude that both hold the file, the longer path wins
            let module = (0..modules.len()).filter(|k| under(&rel, modules[*k])).max_by_key(|k| modules[*k].len());
            let left = (0..exclude.len()).filter(|k| under(&rel, field(&exclude[*k], "path"))).max_by_key(|k| field(&exclude[*k], "path").len());
            if module.is_none() && left.is_none() {
                unknown.push(rel);
                continue;
            }
            if let Some(k) = module {
                used_module[k] = true;
            }
            let skip = left.filter(|k| field(&exclude[*k], "path").len() > module.map_or(0, |m| modules[m].len()));
            let src = std::fs::read_to_string(&path).unwrap();
            let (code, imports) = statements(production(&src));
            let bare: Vec<(Regex, String)> =
                imported(&imports, &names).into_iter().map(|n| (Regex::new(&format!(r"(^|[^\w.:]){n}\(|\( *{n} *\)")).unwrap(), format!("fn {n}("))).collect();
            let (mut function, mut body) = (String::new(), String::new());
            for (n, line) in code {
                let text = line.trim();
                if let Some(name) = declared(line) {
                    function = name;
                    body.clear();
                }
                let hit = patterns.iter().any(|p| p.is_match(text)) || bare.iter().any(|(call, decl)| call.is_match(text) && !text.contains(decl.as_str()));
                if let (true, Some(k)) = (hit, skip) {
                    used_exclude[k] = true;
                } else if hit {
                    let mut listed = false;
                    for (k, a) in allow.iter().enumerate() {
                        let here = field(a, "file") == rel && functions_of(a).contains(&function.as_str());
                        // `needs` stands earlier in the function: the line itself cannot meet it
                        if here && text.contains(field(a, "text")) && body.contains(field(a, "needs")) {
                            used[k].push(function.clone());
                            listed = true;
                        }
                    }
                    if !listed {
                        bad.push(format!("{rel}:{n} [{function}] {text}"));
                    }
                }
                body.push_str(text);
                body.push('\n');
            }
        }
    }
    assert!(unknown.is_empty(), "files neither scanned (`modules`) nor left out (`[[exclude]]`) in tests/fs_gate_sources.toml: {unknown:?}");
    assert!(bad.is_empty(), "raw calls (use fsgate, or list them with a reason in tests/fs_gate_sources.toml):\n{}", bad.join("\n"));
    let mut stale: Vec<String> = Vec::new();
    for (a, u) in allow.iter().zip(&used) {
        let unused = functions_of(a).into_iter().filter(|f| !u.iter().any(|x| x.as_str() == *f));
        stale.extend(unused.map(|f| format!("{} [{f}] {}", field(a, "file"), field(a, "text"))));
    }
    // a whole crate may hold no raw call; a narrower exclude must still hide one
    let whole = Regex::new(r"^(crates/[\w-]+(/src)?|src)$").unwrap();
    for (e, u) in exclude.iter().zip(&used_exclude) {
        let path = field(e, "path");
        if !(if whole.is_match(path) { root.join(path).exists() } else { *u }) {
            stale.push(format!("exclude {path}"));
        }
    }
    stale.extend(modules.iter().zip(&used_module).filter(|(_, u)| !**u).map(|(m, _)| format!("module {m}")));
    assert!(stale.is_empty(), "entries that match nothing any more: {stale:?}");
}
