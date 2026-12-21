//! A fork in any unit test can prolong another test's flock or listener.
//! Inspect functions in the launcher unit binary, including calls in assert!
//! arguments and local helpers. Integration tests run in separate processes.
use quote::ToTokens;
use std::collections::BTreeSet;
use std::path::Path;

fn functions(items: &[syn::Item], out: &mut Vec<(String, bool, String)>) {
    for item in items {
        match item {
            syn::Item::Fn(f) => {
                let test = f.attrs.iter().any(|a| a.path().is_ident("test"));
                let body = f
                    .block
                    .to_token_stream()
                    .to_string()
                    .split_whitespace()
                    .collect();
                out.push((f.sig.ident.to_string(), test, body));
            }
            syn::Item::Mod(m) => {
                if let Some((_, items)) = &m.content {
                    functions(items, out);
                }
            }
            _ => {}
        }
    }
}

fn unguarded(source: &str) -> Vec<String> {
    let mut funcs = Vec::new();
    functions(&syn::parse_file(source).unwrap().items, &mut funcs);
    // Follow file-local helpers, including wrappers around the shared spawn APIs.
    let mut calls: BTreeSet<_> = [
        "Command::new(",
        ".spawn(",
        ".status(",
        ".output(",
        "fork(",
        "run_child(",
        "run_limited_output(",
        "Reaper::start(",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    loop {
        let before = calls.len();
        for (name, test, body) in &funcs {
            if !test && calls.iter().any(|call| body.contains(call)) {
                calls.insert(format!("{name}("));
            }
        }
        if calls.len() == before {
            break;
        }
    }
    funcs
        .into_iter()
        .filter_map(|(name, test, body)| {
            (test
                && calls.iter().any(|call| body.contains(call))
                && !body.starts_with("{let_guard=crate::spawn_guard();"))
            .then_some(name)
        })
        .collect()
}

#[test]
fn unit_tests_guard_child_creation() {
    fn scan(dir: &Path, missed: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, missed);
            } else if path.extension().is_some_and(|e| e == "rs") {
                for name in unguarded(&std::fs::read_to_string(&path).unwrap()) {
                    missed.push(format!("{}::{name}", path.display()));
                }
            }
        }
    }
    let mut missed = Vec::new();
    scan(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut missed,
    );
    assert!(
        missed.is_empty(),
        "start with let _guard = crate::spawn_guard(); in {missed:?}"
    );
}

#[test]
fn scan_detects_direct_indirect_and_late_guards() {
    let source = r#"
        mod nested {
            fn helper() { assert!(std::process::Command::new("sh").status().unwrap().success()); }
            #[test] fn indirect() { helper(); }
            #[test] fn direct() { unsafe { libc::fork(); } }
            #[test] fn late() { cmd.output(); let _guard = crate::spawn_guard(); }
            #[test] fn guarded() { let _guard = crate::spawn_guard(); helper(); }
            #[test] fn watcher() { Reaper::start(&[]); }
            #[test] fn command() { cmd.spawn(); }
        }
    "#;
    assert_eq!(
        unguarded(source),
        ["indirect", "direct", "late", "watcher", "command"]
    );
}
