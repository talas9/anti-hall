//! One command that regenerates every committed generated file and says what changed:
//! `REFERENCE.md` (`ah-engine docs --format md`), per host the files generated from the dispatch table (the thin `hooks.json`,
//! the per-hook registry, the wrapper's fallback list: `ah-engine gen-hooks`), the `anti-hall:engine` skill family and the
//! shipped defaults' SHA manifest (`engine/defaults.pristine/index.sha256`: every shipped defaults file and every pinned
//! pristine file, `defaults::Manifest::render`) and the non-pinned pristine bundles.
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
    bytes: Vec<u8>,
}

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = env::args().collect();
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn targets(repo: &Path) -> Vec<Target> {
    let mut v = vec![Target { rel: "ah-engine/REFERENCE.md".to_string(), bytes: docs::markdown().into_bytes() }];
    for host in table::hosts() {
        let files = defaults::raw("dispatch.generated_files").get(host).and_then(|h| h.as_table()).unwrap_or(&[]);
        for (kind, path) in files {
            v.push(Target { rel: path.as_str().unwrap_or("").to_string(), bytes: hooksgen::render(host, kind).unwrap_or_default().into_bytes() });
        }
    }
    for host in skillgen::hosts() {
        for s in skillgen::family(host) {
            v.push(Target { rel: format!("plugins/anti-hall/{}", s.path), bytes: s.text.into_bytes() });
        }
    }
    for h in skillgen::digest_hosts() {
        v.push(Target { rel: format!("plugins/anti-hall/{}", skillgen::digest_rel(h)), bytes: skillgen::digest_file_for(h).into_bytes() });
    }
    // Installation verification must follow the current release despite preserved owner defaults.
    let plugin = repo.join("plugins/anti-hall");
    let mut verification = String::new();
    for section in defaults::list("routine.install_check_sections") {
        let Some(setting) = defaults::get(section) else {
            eprintln!("{}: {section}", plugin.display());
            process::exit(2);
        };
        let source = plugin.join(ah_engine::bootstrap::DEFAULTS_DIR).join(setting.file);
        let text = fs::read_to_string(&source).unwrap_or_else(|e| {
            eprintln!("{}: {e}", source.display());
            process::exit(2);
        });
        let head = format!("[{section}]\n");
        let block = text.split_once(&head).map(|(_, rest)| rest.split("\n[").next().unwrap_or(rest)).unwrap_or_else(|| {
            eprintln!("{}: {section}", source.display());
            process::exit(2);
        });
        verification.push_str(&head);
        verification.push_str(block.trim_end());
        verification.push_str("\n\n");
    }
    verification.truncate(verification.trim_end().len());
    verification.push('\n');
    v.push(Target {
        rel: plugin.join(ah_engine::bootstrap::INSTALL_CHECK_FILE).strip_prefix(repo).unwrap_or(&plugin).to_string_lossy().into_owned(),
        bytes: verification.into_bytes(),
    });
    // last: it hashes the committed defaults files, which no target above writes
    let manifest = defaults::Manifest::path(&plugin);
    match defaults::Manifest::render(&plugin, &defaults::list("doctor.pristine_pinned")) {
        Ok(text) => v.push(Target { rel: manifest.strip_prefix(repo).unwrap_or(&manifest).to_string_lossy().into_owned(), bytes: text.into_bytes() }),
        Err(e) => {
            eprintln!("{}: {e}", manifest.display());
            process::exit(2);
        }
    }
    match defaults::bundle::render(&plugin, &defaults::list("doctor.pristine_pinned"), defaults::num("doctor.pristine_bundle_bytes") as usize) {
        Ok(bundles) => {
            let pristine = plugin.join(ah_engine::bootstrap::PRISTINE_DIR);
            for (name, bytes) in bundles {
                let path = pristine.join(name);
                v.push(Target { rel: path.strip_prefix(repo).unwrap_or(&path).to_string_lossy().into_owned(), bytes });
            }
        }
        Err(e) => {
            eprintln!("{}: {e}", plugin.display());
            process::exit(2);
        }
    }
    // Include the inventory itself even on the first generation. New generated paths also belong
    // to this release before their bytes are written below.
    let inventory = ah_core::release_inventory::relative_path();
    let mut files = ah_core::release_inventory::scan(&plugin).unwrap_or_else(|e| {
        eprintln!("{}: {e}", plugin.display());
        process::exit(2);
    });
    files.extend(v.iter().filter_map(|t| repo.join(&t.rel).strip_prefix(&plugin).ok().map(|p| p.to_string_lossy().into_owned())));
    files.push(inventory.to_string_lossy().into_owned());
    files.sort_unstable();
    files.dedup();
    let mut bytes = serde_json::to_vec_pretty(&files).unwrap_or_else(|e| {
        eprintln!("{}: {e}", inventory.display());
        process::exit(2);
    });
    bytes.push(b'\n');
    v.push(Target { rel: plugin.join(inventory).strip_prefix(repo).unwrap_or(inventory).to_string_lossy().into_owned(), bytes });
    v
}

fn main() {
    let repo = arg("--repo").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".."));
    // the files are generated from the checkout being regenerated, never from an installed plugin that may be an older release
    // (a new defaults key would then be "missing"); an explicit AH_ENGINE_PLUGIN_ROOT still decides when it is set
    if ah_engine::bootstrap::explicit_root().is_none() {
        ah_engine::bootstrap::set_root_flag(repo.join("plugins/anti-hall"));
    }
    ah_engine::init();
    let check = env::args().any(|a| a == "--check");
    let (mut stale, mut total) = (0usize, 0usize);
    let mut obsolete = false;
    let generated = targets(&repo);
    let expected: std::collections::BTreeSet<_> = generated.iter().map(|target| repo.join(&target.rel)).collect();
    for path in defaults::bundle::paths(&repo.join("plugins/anti-hall")) {
        if !expected.contains(&path) {
            obsolete = true;
            eprintln!("obsolete bundle {}", path.display());
        }
    }
    for t in generated {
        total += 1;
        let path = repo.join(&t.rel);
        if fs::read(&path).unwrap_or_default() == t.bytes {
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
        if let Err(e) = fs::write(&path, &t.bytes) {
            eprintln!("{}: {e}", path.display());
            process::exit(2);
        }
        println!("rewrote  {}", t.rel);
    }
    println!("{stale}/{total} {}", if check { "stale" } else { "rewritten" });
    if obsolete || (stale > 0 && check) {
        process::exit(1);
    }
}
