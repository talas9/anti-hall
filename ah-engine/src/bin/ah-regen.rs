//! One command that regenerates every committed generated file and says what changed:
//! `REFERENCE.md` (`ah-engine docs --format md`), per host the files generated from the dispatch table (the thin `hooks.json`,
//! the per-hook registry, the wrapper's fallback list: `ah-engine gen-hooks`), the `anti-hall:engine` skill family and the
//! shipped defaults' SHA manifest (`engine/defaults.pristine/index.sha256`: every shipped defaults file and every pinned
//! pristine file, `defaults::Manifest::render`).
//! The drift tests (`tests/it/{reference,hooks_files,roles,defaults_failover}.rs`) name this command when a committed file is stale.
//!
//! `cargo run -q --bin ah-regen` rewrites the stale files and lists them; `--check` writes nothing and exits 1 when any file
//! is stale (the CI-safe form); `--repo <dir>` names the checkout (default: the one this crate lives in). Nothing is deleted:
//! a skill directory the registry no longer generates is left for a person to remove.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable or absent committed file is "stale" (the empty text differs from the generated one), not an error
// A failure that must be seen goes through `crate::discard` instead.

use ah_engine::dispatch::table;
use ah_engine::{defaults, docs, hooksgen, skillgen};
use std::path::{Path, PathBuf};
use std::{env, fs, process};

/// One generated file: where it goes (relative to the checkout) and what it should contain.
struct Target {
    rel: String,
    text: String,
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn targets(repo: &Path) -> Vec<Target> {
    let mut v = vec![Target { rel: "ah-engine/REFERENCE.md".to_string(), text: docs::markdown() }];
    for host in table::hosts() {
        let files = defaults::raw("dispatch.generated_files").get(host).and_then(|h| h.as_table()).unwrap_or(&[]);
        for (kind, path) in files {
            v.push(Target { rel: path.as_str().unwrap_or("").to_string(), text: hooksgen::render(host, kind).unwrap_or_default() });
        }
    }
    for host in skillgen::hosts() {
        for s in skillgen::family(host) {
            v.push(Target { rel: format!("plugins/anti-hall/{}", s.path), text: s.text });
        }
    }
    for h in skillgen::digest_hosts() {
        v.push(Target { rel: format!("plugins/anti-hall/{}", skillgen::digest_rel(h)), text: skillgen::digest_file_for(h) });
    }
    // last: it hashes the committed defaults files, which no target above writes
    let plugin = repo.join("plugins/anti-hall");
    let manifest = defaults::Manifest::path(&plugin);
    match defaults::Manifest::render(&plugin, &defaults::list("doctor.pristine_pinned")) {
        Ok(text) => {
            let bootstrap = "ah-engine/crates/ah-core/src/bootstrap.rs";
            let source = fs::read_to_string(repo.join(bootstrap)).unwrap_or_default();
            let policy = fs::read(plugin.join(ah_engine::bootstrap::RELEASE_REPAIR_CONFIG)).unwrap_or_default();
            let package: serde_json::Value = serde_json::from_slice(&fs::read(plugin.join(ah_engine::bootstrap::PLUGIN_MANIFEST)).unwrap_or_default()).unwrap_or_default();
            let tag = format!("v{}", package["version"].as_str().unwrap_or_default());
            let constants = [
                ("pub const PRISTINE_MANIFEST_SHA256: &str = ", format!("{:?}", ah_engine::hex::sha256_hex(text.as_bytes()))),
                ("pub const PRISTINE_RELEASE_TAG: &str = ", format!("{tag:?}")),
                ("pub const RELEASE_REPAIR_CONFIG_SHA256: &str = ", format!("{:?}", ah_engine::hex::sha256_hex(&policy))),
                ("pub const RELEASE_REPAIR_CONFIG_BYTES: u64 = ", policy.len().to_string()),
            ];
            let updated = source.lines().map(|line| {
                constants.iter().find(|(prefix, _)| line.starts_with(prefix))
                    .map_or_else(|| line.to_string(), |(prefix, value)| format!("{prefix}{value};"))
            }).collect::<Vec<_>>().join("\n") + "\n";
            v.push(Target { rel: bootstrap.to_string(), text: updated });
            v.push(Target { rel: manifest.strip_prefix(repo).unwrap_or(&manifest).to_string_lossy().into_owned(), text });
        }
        Err(e) => {
            eprintln!("{}: {e}", manifest.display());
            process::exit(2);
        }
    }
    v
}

fn main() {
    ah_engine::init();
    let check = env::args().any(|a| a == "--check");
    let repo = arg("--repo").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".."));
    let (mut stale, mut total) = (0usize, 0usize);
    for t in targets(&repo) {
        total += 1;
        let path = repo.join(&t.rel);
        if fs::read_to_string(&path).unwrap_or_default() == t.text {
            continue;
        }
        stale += 1;
        if check {
            println!("stale    {}", t.rel);
            continue;
        }
        if let Some(dir) = path.parent()
            && let Err(e) = fs::create_dir_all(dir)
        {
            eprintln!("{}: {e}", dir.display());
            process::exit(2);
        }
        if let Err(e) = fs::write(&path, &t.text) {
            eprintln!("{}: {e}", path.display());
            process::exit(2);
        }
        println!("rewrote  {}", t.rel);
    }
    println!("{stale}/{total} {}", if check { "stale" } else { "rewritten" });
    if check && stale > 0 {
        process::exit(1);
    }
}
