//! Tests moved out of ah-core (#848 step 15): they need the settings schema the facade generates from every crate's sources.
use ah_engine::bootstrap;
use ah_engine::defaults::load_from;
use std::path::{Path, PathBuf};

fn plugin_copy(tag: &str) -> PathBuf {
    fn cp(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let (p, q) = (e.path(), to.join(e.file_name()));
            if p.is_dir() {
                cp(&p, &q);
            } else {
                std::fs::copy(&p, &q).unwrap();
            }
        }
    }
    let base = crate::common::testtmp::path(format!("ah-defaults-load-{tag}-{}", std::process::id()));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&base));
    let root = base.join("plugin");
    let src = ah_engine::repo::root().join("../plugins/anti-hall");
    let node = ah_engine::repo::root().join("../plugins/anti-hall-node");
    cp(&src.join(bootstrap::DEFAULTS_DIR), &root.join(bootstrap::DEFAULTS_DIR));
    std::fs::create_dir_all(base.join("anti-hall-node/hooks")).unwrap();
    for l in ["ah-fallback.list", "ah-fallback.codex.list"] {
        std::fs::copy(node.join("hooks").join(l), base.join("anti-hall-node/hooks").join(l)).unwrap();
    }
    root
}

fn replace_table(root: &Path, file: &str, name: &str, with: &str) {
    let p = root.join(bootstrap::DEFAULTS_DIR).join(file);
    let text = std::fs::read_to_string(&p).unwrap();
    let head = format!("[{name}]\n");
    let at = text.find(&head).unwrap_or_else(|| panic!("{name} not in {file}"));
    let end = text[at + head.len()..].find("\n[").map_or(text.len(), |n| at + head.len() + n + 1);
    std::fs::write(&p, format!("{}{with}{}", &text[..at], &text[end..])).unwrap();
}

#[test]
fn a_key_read_through_a_helper_cannot_go_missing() {
    // review P1 #3: `defaults::env_var("done_file")` reads `env.done_file`; the first key scanner did not see it, so a
    // plugin without it loaded and the dispatcher panicked on first use
    for (file, name) in [("engine.toml", "env.done_file"), ("engine.toml", "files.log")] {
        let root = plugin_copy("helperkey");
        replace_table(&root, file, name, "");
        let e = load_from(&root, None, None).err().unwrap_or_else(|| panic!("a plugin without {name} must be rejected"));
        assert_eq!((e.code, e.key.as_str()), ("missing_key", name), "{e}");
        ah_engine::discard::harmless(std::fs::remove_dir_all(&root));
    }
}

#[test]
fn a_wrong_type_or_out_of_range_value_is_rejected_not_read() {
    // review P1 #2: these used to load and then panic in the reader (`num` of a string, a clamp the value breaks)
    let cases = [
        ("engine.toml", "daemon.queue", "[daemon.queue]\ndoc = \"Queue.\"\nvalue = \"sixteen\"\nenv = \"AH_ENGINE_QUEUE\"\n", "type"),
        ("engine.toml", "daemon.accept_poll_ms", "[daemon.accept_poll_ms]\ndoc = \"Poll.\"\nvalue = true\n", "type"),
        ("engine.toml", "daemon.queue", "[daemon.queue]\ndoc = \"Queue.\"\nvalue = 16\nmin = 32\nmax = 8\n", "range"),
        ("engine.toml", "daemon.queue", "[daemon.queue]\ndoc = \"Queue.\"\nvalue = 4096\nmin = 1\nmax = 1024\n", "range"),
        ("engine.toml", "daemon.queue", "[daemon.queue]\ndoc = \"Queue.\"\nvalue = 16\nmax = \"big\"\n", "range"),
        ("dispatch.toml", "dispatch.guard_events", "[dispatch.guard_events]\ndoc = \"Guards.\"\nvalue = \"PreToolUse\"\n", "type"),
        // a bound on a list holds for every element
        ("spawn_guards.toml", "spawn_ceiling.step_pct", "[spawn_ceiling.step_pct]\ndoc = \"Steps.\"\nvalue = [0, 85]\nmin = 1\n", "range"),
    ];
    for (file, key, with, code) in cases {
        let root = plugin_copy("badvalue");
        replace_table(&root, file, key, with);
        let e = load_from(&root, None, None).err().unwrap_or_else(|| panic!("{key} = {with:?} must be rejected"));
        assert_eq!((e.code, e.key.as_str()), (code, key), "{e}");
        ah_engine::discard::harmless(std::fs::remove_dir_all(&root));
    }
}

/// T-360: an engine loads a NEWER plugin, one that ships settings this engine does not read (an added key in a known file and a
/// whole new section). The release rule (plugin tag before engine tag) relies on it: an older engine keeps running on the new plugin.
#[test]
fn a_newer_plugin_with_extra_keys_loads() {
    let root = plugin_copy("newer");
    let p = root.join(bootstrap::DEFAULTS_DIR).join("routine.toml");
    let mut text = std::fs::read_to_string(&p).unwrap();
    text.push_str("\n[routine.zz_from_a_newer_plugin]\ndoc = \"A setting only a later engine reads.\"\nvalue = \"later\"\n");
    text.push_str("\n[zz_newer_section.limit]\ndoc = \"A section only a later engine reads.\"\nvalue = 7\nmin = 1\n");
    std::fs::write(&p, text).unwrap();
    if let Err(e) = load_from(&root, None, None) {
        panic!("a plugin with extra settings must load: {e}");
    }
    ah_engine::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
}

/// An update keeps an owner-edited defaults file, so a file a release renamed (`[renamed_files]` in the index) can sit under its
/// old name beside the new, shipped one: the load reads the edited old copy as the new file. A new file the owner edited wins.
#[test]
fn an_owner_edited_file_kept_under_its_old_name_is_read_as_the_renamed_file() {
    let root = plugin_copy("renamed");
    let base = root.join(bootstrap::DEFAULTS_DIR);
    let (new, old) = (base.join("workspace_gates.toml"), base.join("devswarm_gates.toml"));
    let shipped = std::fs::read_to_string(&new).unwrap();
    let edited = shipped.replacen("One-line description of the devswarm-child-gate check", "Owner wording of the devswarm-child-gate check", 1);
    assert_ne!(edited, shipped);
    std::fs::write(&old, &edited).unwrap();
    let clean = |root: &Path| load_from(root, None, None).unwrap().report().clean.iter().find(|(f, _)| f == "workspace_gates.toml").map(|(_, t)| t.clone());
    // no pristine copy in this tree: the new file is absent, so the old one stands in for it
    std::fs::remove_file(&new).unwrap();
    assert_eq!(clean(&root).as_deref(), Some(edited.as_str()), "the old-name copy is the new file's text");
    // the new file present and edited by the owner: it wins over the old name
    let newer = shipped.replacen("One-line description", "Newest wording", 1);
    std::fs::write(&new, &newer).unwrap();
    assert_eq!(clean(&root), Some(newer), "an edited new file is not replaced");
    ah_engine::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
}

/// [`plugin_copy`] with the pristine directory and its manifest, so the shipped bytes of every file are known.
fn plugin_copy_with_pristine(tag: &str) -> PathBuf {
    let root = plugin_copy(tag);
    let src = ah_engine::repo::root().join("../plugins/anti-hall").join(bootstrap::PRISTINE_DIR);
    let to = root.join(bootstrap::PRISTINE_DIR);
    std::fs::create_dir_all(&to).unwrap();
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        assert!(e.path().is_file(), "the pristine directory is flat: {}", e.path().display());
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
    root
}

/// The main case after an update: the new file is the shipped copy (the manifest says so) and the owner's edits sit under the old
/// name. The load reads the old-name text as the new file.
#[test]
fn the_shipped_new_file_gives_way_to_the_owner_edited_old_name_copy() {
    let root = plugin_copy_with_pristine("renamed-shipped");
    let base = root.join(bootstrap::DEFAULTS_DIR);
    let (new, old) = (base.join("workspace_gates.toml"), base.join("devswarm_gates.toml"));
    let shipped = std::fs::read_to_string(&new).unwrap();
    assert!(ah_engine::defaults::Manifest::load(&root).unwrap().matches("workspace_gates.toml", shipped.as_bytes()), "the new file is the shipped copy");
    let edited = shipped.replacen("One-line description of the devswarm-child-gate check", "Owner wording of the devswarm-child-gate check", 1);
    assert_ne!(edited, shipped);
    std::fs::write(&old, &edited).unwrap();
    let d = load_from(&root, None, None).unwrap();
    let clean = d.report().clean.iter().find(|(f, _)| f == "workspace_gates.toml").map(|(_, t)| t.clone());
    assert_eq!(clean.as_deref(), Some(edited.as_str()), "the owner's old-name copy is read, not the shipped new file");
    ah_engine::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
}

/// Review round 2: a heal of a setting the release added, while the owner's edits sit under the old name and the new file is absent,
/// writes into the old-name file. Writing a new file holding only the added block would make the new file win from then on, and the
/// owner's old-name edits would be silently ignored.
#[test]
fn a_heal_writes_into_the_old_name_copy_the_load_reads() {
    let root = plugin_copy_with_pristine("renamed-heal");
    let base = root.join(bootstrap::DEFAULTS_DIR);
    let (new, old) = (base.join("workspace_gates.toml"), base.join("devswarm_gates.toml"));
    let shipped = std::fs::read_to_string(&new).unwrap();
    std::fs::rename(&new, &old).unwrap();
    // the owner's edit, and a setting the release added that the old copy does not have
    let key = "devswarm_gates.child_drain_summary";
    replace_table(&root, "devswarm_gates.toml", key, "");
    let edited = std::fs::read_to_string(&old).unwrap().replacen("One-line description of the devswarm-child-gate check", "Owner wording", 1);
    std::fs::write(&old, &edited).unwrap();
    let d = load_from(&root, None, None).unwrap();
    assert_eq!(d.report().missing.get("workspace_gates.toml"), Some(&vec![key.to_string()]), "{:?}", d.report().missing);
    let done = ah_engine::defaults::heal(&root, d.report(), true);
    assert!(matches!(&done[..], [ah_engine::defaults::Healed::Added { keys, .. }] if keys == &[key.to_string()]), "{done:?}");
    assert!(!new.exists(), "no new-name file holding only the added block");
    let healed = std::fs::read_to_string(&old).unwrap();
    assert!(healed.starts_with(&edited) && healed.contains(&format!("\n[{key}]\n")), "the block is added to the old-name copy");
    let d = load_from(&root, None, None).unwrap();
    assert!(d.report().missing.is_empty(), "{:?}", d.report().missing);
    let clean = d.report().clean.iter().find(|(f, _)| f == "workspace_gates.toml").map(|(_, t)| t.clone()).unwrap();
    assert!(clean.contains("Owner wording") && clean.contains(&format!("[{key}]")), "the owner's edits are still the ones read");
    assert_ne!(clean, shipped);
    ah_engine::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
}

/// Review round 2: a `[renamed_files]` name is checked like a `files` entry (a safe relative `.toml` path), so an index can never
/// make the load read, or a heal write, a file outside the defaults directory.
#[test]
fn a_renamed_files_entry_outside_the_defaults_directory_is_refused() {
    for bad in [
        r#""workspace_gates.toml" = "../outside.toml""#,
        r#""workspace_gates.toml" = "/etc/x.toml""#,
        r#""../x.toml" = "devswarm_gates.toml""#,
        r#""workspace_gates.toml" = "notes.txt""#,
        r#""workspace_gates.toml" = 3"#,
    ] {
        let root = plugin_copy("renamed-bad");
        let index = root.join(bootstrap::DEFAULTS_DIR).join(bootstrap::INDEX_FILE);
        let text = std::fs::read_to_string(&index).unwrap();
        let at = text.find("[renamed_files]\n").unwrap();
        std::fs::write(&index, format!("{}[renamed_files]\n{bad}\n", &text[..at])).unwrap();
        let e = load_from(&root, None, None).err().unwrap_or_else(|| panic!("{bad} must be refused"));
        assert_eq!((e.code, e.key.as_str()), ("index", "renamed_files"), "{bad}: {e}");
        ah_engine::discard::harmless(std::fs::remove_dir_all(root.parent().unwrap()));
    }
}
