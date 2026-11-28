//! Layering ratchet of the crate split (#848, design v2 step 0a): the source is one crate today, but every module already
//! belongs to the future crate ("layer") listed in `tests/crate_layers.toml`. A reference from a lower layer to a higher one is
//! a back-edge that would be a dependency cycle once the layers are crates. This test allows exactly the back-edges in
//! `tests/layering_baseline.txt` (each cut removes its lines; a new back-edge fails), and the same for the other things a crate
//! boundary breaks:
//! - `impl`: an inherent impl away from its type's layer, or a trait impl in a layer that owns neither the trait nor the type
//!   (the orphan rule);
//! - `macro`: a bare `debug_log!` / `invariant!` call with no import (textual macro scope does not cross crates);
//! - `env`: `env!("CARGO_PKG_VERSION")` / `env!("AH_BUILD_VERSION")` outside the root package (lib.rs, main.rs, bin/);
//! - `slot`: an upward registry slot (`OnceLock<fn ...>` / `OnceLock<Box<dyn Fn ...>>`) missing from the registry list.
//!
//! Regenerate the baseline after a cut with `AH_LAYERING_BLESS=1` (it may only shrink: a bless that adds a line fails).
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct Layers {
    order: Vec<String>,
    /// (path prefix relative to src without .rs, layer), longest first
    prefixes: Vec<(String, String)>,
    /// (item path joined with "::", layer), longest first
    moves: Vec<(String, String)>,
    slots: BTreeSet<String>,
}

fn strs(v: Option<&toml::Value>) -> Vec<String> {
    v.and_then(toml::Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn layers(root: &Path) -> Layers {
    let t: toml::Table = std::fs::read_to_string(root.join("tests/crate_layers.toml")).unwrap().parse().unwrap();
    let order = strs(t.get("order"));
    let mut prefixes = Vec::new();
    let mut moves = Vec::new();
    for (key, out) in [("layers", &mut prefixes), ("moves", &mut moves)] {
        if let Some(tab) = t.get(key).and_then(toml::Value::as_table) {
            for (layer, v) in tab {
                assert!(order.contains(layer), "crate_layers.toml: [{key}] names unknown layer {layer}");
                for p in strs(Some(v)) {
                    out.push((p, layer.clone()));
                }
            }
        }
    }
    prefixes.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
    moves.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
    let slots = strs(t.get("registry").and_then(|r| r.get("slots"))).into_iter().collect();
    Layers { order, prefixes, moves, slots }
}

impl Layers {
    fn of_path(&self, rel: &str) -> Option<&str> {
        self.prefixes.iter().find(|(p, _)| rel == p || rel.starts_with(&format!("{p}/"))).map(|(_, c)| c.as_str())
    }
    fn of_ref(&self, path: &[&str]) -> Option<&str> {
        let j = path.join("::");
        if let Some((_, c)) = self.moves.iter().find(|(p, _)| j == *p || j.starts_with(&format!("{p}::"))) {
            return Some(c);
        }
        (1..=path.len()).rev().find_map(|i| self.of_path(&path[..i].join("/")))
    }
    fn rank(&self, layer: &str) -> usize {
        self.order.iter().position(|c| c == layer).unwrap_or(usize::MAX)
    }
}

/// The directories whose `.rs` files make up the engine: `src/` of the root package and, once the split has started,
/// `crates/*/src`. Module paths are relative to each of them.
fn source_roots(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.join("src")];
    if let Ok(rd) = std::fs::read_dir(root.join("crates")) {
        let mut c: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("src")).filter(|p| p.is_dir()).collect();
        c.sort();
        v.extend(c);
    }
    v
}

fn rs_files(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, base, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.push((rel.trim_end_matches(".rs").to_string(), p));
        }
    }
}

/// Test-only files (they move with their module and never cross a boundary on their own).
fn is_test_file(rel: &str) -> bool {
    let re = Regex::new(r"(^|/)tests?(_\w+)?(/|$)").unwrap();
    re.is_match(rel) || rel.ends_with("/tests") || rel.contains("testtmp")
}

fn is_root_file(rel: &str) -> bool {
    rel == "lib" || rel == "main" || rel.starts_with("bin/")
}

/// The non-test part of a file: everything before its first `#[cfg(test)] mod x {`.
fn strip_tests(t: &str) -> &str {
    let re = Regex::new(r"#\[cfg\(test\)\]\s*(pub(\(crate\))?\s+)?mod\s+\w+\s*\{").unwrap();
    re.find(t).map_or(t, |m| &t[..m.start()])
}

/// Every `crate::a::b` path (and each leaf of a `crate::{a::{b, c}, d}` group, one level deep as the design's script does).
fn crate_refs(t: &str) -> Vec<(Vec<String>, usize)> {
    let mut refs = Vec::new();
    for m in Regex::new(r"\bcrate::((?:\w+::)*\w+)").unwrap().captures_iter(t) {
        let g = m.get(1).unwrap();
        refs.push((g.as_str().split("::").map(str::to_string).collect(), g.start()));
    }
    let leaf = Regex::new(r"(?s)^((?:\w+::)*\w+)(?:::\{(.*)\})?").unwrap();
    for m in Regex::new(r"\bcrate::\{").unwrap().find_iter(t) {
        let bytes = t.as_bytes();
        let (mut j, mut depth, mut buf) = (m.end(), 1i32, String::new());
        while depth > 0 && j < bytes.len() {
            let ch = bytes[j] as char;
            depth += i32::from(ch == '{') - i32::from(ch == '}');
            buf.push(ch);
            j += 1;
        }
        buf.pop();
        let (mut d0, mut cur, mut parts) = (0i32, String::new(), Vec::new());
        for ch in buf.chars() {
            if ch == '{' {
                d0 += 1;
            }
            if ch == '}' {
                d0 -= 1;
            }
            if ch == ',' && d0 == 0 {
                parts.push(std::mem::take(&mut cur));
            } else {
                cur.push(ch);
            }
        }
        parts.push(cur);
        for p in parts {
            let Some(c) = leaf.captures(p.trim()) else { continue };
            let base: Vec<String> = c.get(1).unwrap().as_str().split("::").map(str::to_string).collect();
            match c.get(2) {
                Some(inner) => {
                    for s in inner.as_str().split(',') {
                        let s = s.trim().split(' ').next().unwrap_or("");
                        if !s.is_empty() {
                            let mut path = base.clone();
                            path.extend(s.split("::").map(str::to_string));
                            refs.push((path, m.start()));
                        }
                    }
                }
                None => refs.push((base, m.start())),
            }
        }
    }
    refs
}

struct Scan {
    lines: BTreeSet<(String, usize)>,
    files: usize,
}

fn scan(root: &Path, l: &Layers) -> Scan {
    let mut out: BTreeMap<String, usize> = BTreeMap::new();
    let mut add = |s: String| *out.entry(s).or_default() += 1;
    let mut files = Vec::new();
    for base in source_roots(root) {
        rs_files(&base, &base, &mut files);
    }
    let super_re = Regex::new(r"\b((?:super::)+)((?:\w+::)*\w+)").unwrap();
    let macro_re = Regex::new(r"(^|[^:\w])(debug_log|invariant)!\s*[\(\{\[]").unwrap();
    let env_re = Regex::new(r#"env!\(\s*"(CARGO_PKG_VERSION|AH_BUILD_VERSION)"\s*\)"#).unwrap();
    let slot_re = Regex::new(r"static\s+(\w+)\s*:\s*(?:std::sync::)?OnceLock<\s*(?:fn\b|Box<\s*dyn\s+Fn)").unwrap();
    let def_re = Regex::new(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?(struct|enum|union|type|trait)\s+(\w+)").unwrap();
    let impl_re = Regex::new(r"(?m)^\s*(?:unsafe\s+)?impl\b(?:\s*<[^{;]*?>)?\s+([^{;]+?)\s*(?:where\b[^{]*)?\{").unwrap();
    // pass 1: where each type and trait is defined
    let mut types: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut traits: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut texts = Vec::new();
    let mut n = 0;
    for (rel, path) in &files {
        n += 1;
        let text = std::fs::read_to_string(path).unwrap();
        let file = format!("{rel}.rs");
        if is_root_file(rel) {
            texts.push((rel.clone(), file, None, text));
            continue;
        }
        if is_test_file(rel) {
            continue;
        }
        let modrel = rel.strip_suffix("/mod").unwrap_or(rel).to_string();
        let layer = l.of_path(&modrel).unwrap_or_else(|| panic!("{file}: no layer in crate_layers.toml")).to_string();
        for c in def_re.captures_iter(strip_tests(&text)) {
            let map = if &c[1] == "trait" { &mut traits } else { &mut types };
            map.entry(c[2].to_string()).or_default().insert(layer.clone());
        }
        texts.push((modrel, file, Some(layer), text));
    }
    for (modrel, file, layer, text) in &texts {
        let t = strip_tests(text);
        if !is_root_file(modrel) {
            for c in env_re.captures_iter(t) {
                add(format!("env {file} {}", &c[1]));
            }
        }
        for c in slot_re.captures_iter(t) {
            if !l.slots.contains(&c[1]) {
                add(format!("slot {file} {}", &c[1]));
            }
        }
        let Some(layer) = layer else { continue };
        let rank = l.rank(layer);
        for (path, _pos) in crate_refs(t) {
            let p: Vec<&str> = path.iter().map(String::as_str).collect();
            if let Some(tc) = l.of_ref(&p)
                && l.rank(tc) > rank
            {
                add(format!("edge {layer} -> {tc} {file} {}", p[..p.len().min(3)].join("::")));
            }
        }
        let modpath: Vec<&str> = modrel.split('/').collect();
        for c in super_re.captures_iter(t) {
            let k = c[1].matches("super::").count();
            if k > modpath.len() {
                continue;
            }
            let mut tgt: Vec<&str> = modpath[..modpath.len() - k].to_vec();
            tgt.extend(c.get(2).unwrap().as_str().split("::"));
            let tc = (1..=tgt.len()).rev().find_map(|i| l.of_path(&tgt[..i].join("/")));
            if let Some(tc) = tc
                && tc != layer
                && l.rank(tc) > rank
            {
                add(format!("edge {layer} -> {tc} {file} {}", tgt[..tgt.len().min(4)].join("::")));
            }
        }
        let imported = t.contains("use crate::debug_log") || t.contains("use crate::invariant") || {
            let grp = Regex::new(r"use crate::\{[^}]*\b(debug_log|invariant)\b").unwrap();
            grp.is_match(t)
        };
        if !imported {
            for c in macro_re.captures_iter(t) {
                // a mention in a comment or doc line is not a call
                let start = t[..c.get(0).unwrap().start()].rfind('\n').map_or(0, |i| i + 1);
                if t[start..].trim_start().starts_with("//") {
                    continue;
                }
                add(format!("macro {file} {}", &c[2]));
            }
        }
        for c in impl_re.captures_iter(t) {
            let head = c[1].trim();
            let name = |s: &str| -> Option<(String, Option<String>)> {
                let s = s.trim().trim_start_matches('&').trim_start_matches("mut ").trim_start_matches("dyn ").trim();
                let s = s.split('<').next().unwrap_or(s).trim();
                let segs: Vec<&str> = s.split("::").collect();
                let last = segs.last()?.trim();
                if last.is_empty() || !last.chars().next()?.is_ascii_uppercase() || !last.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                    return None;
                }
                let via = if segs.first() == Some(&"crate") { l.of_ref(&segs[1..]).map(str::to_string) } else { None };
                Some((last.to_string(), via))
            };
            let owners = |map: &BTreeMap<String, BTreeSet<String>>, n: &(String, Option<String>)| -> BTreeSet<String> {
                match &n.1 {
                    Some(v) => [v.clone()].into(),
                    None => map.get(&n.0).cloned().unwrap_or_default(),
                }
            };
            if let Some((tr, ty)) = head.split_once(" for ") {
                let (Some(tr), Some(ty)) = (name(tr.trim_start_matches('!')), name(ty)) else { continue };
                let (lt, ly) = (owners(&traits, &tr), owners(&types, &ty));
                if !lt.contains(layer) && !ly.contains(layer) && !(lt.is_empty() && ly.is_empty()) {
                    add(format!("impl {layer} {file} {} for {}", tr.0, ty.0));
                }
            } else if let Some(ty) = name(head) {
                let ly = owners(&types, &ty);
                if !ly.is_empty() && !ly.contains(layer) {
                    add(format!("impl {layer} {file} {}", ty.0));
                }
            }
        }
    }
    let mut lines = BTreeSet::new();
    for (k, v) in out {
        lines.insert((k, v));
    }
    Scan { lines, files: n }
}

fn render(s: &Scan) -> String {
    let mut t = String::from(
        "# Allowed layering exceptions of the #848 split (see tests/it/layering.rs). One line per <kind> <detail>, `xN` when it occurs\n# N times. Cuts remove lines; nothing may be added. Regenerate with AH_LAYERING_BLESS=1.\n",
    );
    for (k, n) in &s.lines {
        t.push_str(&if *n > 1 { format!("{k} x{n}\n") } else { format!("{k}\n") });
    }
    t
}

fn parse_baseline(text: &str) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for l in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let (k, n) = match l.rsplit_once(" x") {
            Some((k, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => (k.to_string(), n.parse().unwrap()),
            _ => (l.to_string(), 1),
        };
        *m.entry(k).or_default() += n;
    }
    m
}

#[test]
fn layering_back_edges_only_shrink() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let l = layers(root);
    let s = scan(root, &l);
    // a moved or renamed source tree must not make this gate pass vacuously
    assert!(s.files >= 500, "layering scanned only {} .rs files: are src/ and crates/*/src all found?", s.files);
    let base_path = root.join("tests/layering_baseline.txt");
    let old = parse_baseline(&std::fs::read_to_string(&base_path).unwrap_or_default());
    let now: BTreeMap<String, usize> = s.lines.iter().cloned().collect();
    let added: Vec<String> = now.iter().filter(|(k, n)| old.get(*k).copied().unwrap_or(0) < **n).map(|(k, n)| format!("{k} (x{n})")).collect();
    let gone: Vec<String> = old.iter().filter(|(k, n)| now.get(*k).copied().unwrap_or(0) < **n).map(|(k, n)| format!("{k} (x{n})")).collect();
    if std::env::var_os("AH_LAYERING_BLESS").is_some() {
        assert!(added.is_empty() || old.is_empty(), "a bless may only shrink the baseline; new exceptions:\n{}", added.join("\n"));
        std::fs::write(&base_path, render(&s)).unwrap();
        return;
    }
    assert!(added.is_empty(), "new layering exceptions (a lower layer reaching up, a split impl, a bare macro, a version env! or an unlisted slot); cut them instead:\n{}", added.join("\n"));
    assert!(gone.is_empty(), "layering exceptions were cut: shrink tests/layering_baseline.txt with AH_LAYERING_BLESS=1:\n{}", gone.join("\n"));
}

#[test]
fn every_module_has_a_layer() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let l = layers(root);
    let mut files = Vec::new();
    for base in source_roots(root) {
        rs_files(&base, &base, &mut files);
    }
    let missing: Vec<&String> = files.iter().map(|(r, _)| r).filter(|r| !is_root_file(r) && !is_test_file(r)).filter(|r| l.of_path(r.strip_suffix("/mod").unwrap_or(r)).is_none()).collect();
    assert!(missing.is_empty(), "modules with no layer in tests/crate_layers.toml: {missing:?}");
}
