//! Tests of the per-file chain and the validator, on scratch plugin roots (never the real home).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test module: a panic is the failure report

use super::*;

fn shipped() -> PathBuf {
    crate::repo::root().join("../plugins/anti-hall")
}

fn shipped_text(name: &str) -> String {
    std::fs::read_to_string(dirs(&shipped()).0.join(format!("{name}.toml"))).unwrap()
}

/// A scratch plugin root with the given (edited, pristine) harness files.
fn root(tag: &str, edited: &[(&str, &str)], pristine: &[(&str, &str)]) -> PathBuf {
    let r = crate::testtmp::path(format!("harness-load-{tag}-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&r));
    let (e, p) = dirs(&r);
    for (d, files) in [(&e, edited), (&p, pristine)] {
        std::fs::create_dir_all(d).unwrap();
        for (n, t) in files {
            std::fs::write(d.join(format!("{n}.toml")), t).unwrap();
        }
    }
    let manifest = defaults::Manifest::path(&shipped());
    let rel = manifest.strip_prefix(shipped()).unwrap();
    std::fs::copy(&manifest, r.join(rel)).unwrap();
    r
}

#[test]
fn the_shipped_harness_files_load_from_the_edited_layer_and_orca_stays_inactive() {
    crate::defaults::init().unwrap();
    let reg = load_from(&shipped(), None);
    assert!(reg.notices.is_empty() && reg.off.is_empty(), "{:?} {:?}", reg.notices, reg.off);
    let ds = reg.get("devswarm").expect("devswarm loads");
    assert_eq!((ds.layer, ds.pristine_identical, ds.file.harness.active), (Layer::Edited, true, true));
    let orca = reg.get("orca").expect("the Orca draft parses under the schema");
    assert!(!orca.file.harness.active, "orca.toml ships inactive");
    assert!(orca.file.ops.len() >= 15, "{}", orca.file.ops.len());
}

#[test]
fn a_broken_edited_file_falls_back_to_its_last_known_good_copy_then_its_pristine_twin() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    // the manifest names every shipped harness: orca's current twin answers for its absent edited file, with no notice
    let r = root("fallback", &[("devswarm", "[harness\nnot toml")], &[("devswarm", &good), ("orca", &shipped_text("orca"))]);
    let reg = load_from(&r, None);
    let h = reg.get("devswarm").unwrap();
    assert_eq!(h.layer, Layer::Pristine);
    assert_eq!(reg.notices.len(), 1, "{:?}", reg.notices);
    // the twin answered, so the harness is trusted: a broken edit never holds DevSwarm's automatic ops
    assert!(h.pristine_identical && crate::harness::safety::trusted(h));
    let (table, auto) = (crate::harness::safety::Table::current(), crate::harness::safety::Caller::Automatic("auto-archive".into()));
    assert!(crate::harness::safety::admit(&table, h, "workspace.archive", &auto).is_ok(), "an automatic op runs after a pristine fallback");
    // a last-known-good copy (what the last validated edited file was) answers before the pristine twin
    let lkg_base = r.join("lkg");
    let edited_ok = good.replace("state_subdir = \"devswarm\"", "state_subdir = \"devswarm-edited\"");
    let r2 = root("fallback2", &[("devswarm", &edited_ok)], &[("devswarm", &good)]);
    let first = load_from(&r2, Some(&lkg_base));
    assert_eq!(first.get("devswarm").unwrap().layer, Layer::Edited);
    std::fs::write(dirs(&r2).0.join("devswarm.toml"), "[harness]\nname = 1").unwrap();
    let second = load_from(&r2, Some(&lkg_base));
    let h = second.get("devswarm").unwrap();
    assert_eq!((h.layer, h.file.harness.state_subdir.as_deref()), (Layer::Lkg, Some("devswarm-edited")));
    assert!(!crate::harness::safety::trusted(h), "a last-known-good copy that differs from the twin is not trusted until the owner says so");
    assert!(crate::harness::safety::admit(&table, h, "workspace.archive", &auto).is_err(), "an automatic op is held after an untrusted fallback");
    // `harness trust` refuses: the loaded bytes are the last-known-good copy, not the (broken) edited file the owner is looking at
    let broken = std::fs::read(dirs(&r2).0.join("devswarm.toml")).unwrap();
    let why = crate::harness::safety::trust_refusal(h, Some(&broken)).expect("refused");
    assert!(why.contains(Layer::Lkg.code()) && why.contains(h.rejected.as_deref().unwrap()), "{why}");
    // the edited file loaded: trust records it, unless it changed on disk since it loaded
    let loaded = first.get("devswarm").unwrap();
    assert!(crate::harness::safety::trust_refusal(loaded, Some(edited_ok.as_bytes())).is_none());
    assert!(crate::harness::safety::trust_refusal(loaded, Some(&broken)).is_some());
    assert!(crate::harness::safety::trust_refusal(loaded, None).is_some());
}

/// A twin that no longer matches the manifest (an overlay sync left it from another release) never answers: with no
/// last-known-good copy the harness is switched off with a notice, never loaded from the stale bytes.
#[test]
fn a_stale_twin_is_ignored_and_without_a_last_known_good_copy_the_harness_is_off() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let stale = format!("{good}\n# a twin from another release\n");
    let r = root("stale-twin", &[("devswarm", "[harness\nnot toml")], &[("devswarm", &stale)]);
    let reg = load_readonly(&r, None);
    assert!(reg.get("devswarm").is_none(), "a stale twin never answers");
    assert!(reg.off.iter().any(|(n, _)| n == "devswarm"), "{:?}", reg.off);
    std::fs::write(dirs(&r).1.join("devswarm.toml"), &good).unwrap();
    let h = load_readonly(&r, None).get("devswarm").cloned().expect("the current twin answers");
    assert!(h.layer == Layer::Pristine && crate::harness::safety::trusted(&h));
}

/// The manifest names the shipped harnesses: an absent edited file is still looked up, and its last-known-good copy answers.
#[test]
fn an_absent_edited_shipped_harness_is_answered_by_its_last_known_good_copy() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let edited_ok = good.replace("state_subdir = \"devswarm\"", "state_subdir = \"devswarm-edited\"");
    let r = root("absent-edited", &[("devswarm", &edited_ok)], &[]);
    let lkg_base = r.join("lkg");
    assert_eq!(load_from(&r, Some(&lkg_base)).get("devswarm").unwrap().layer, Layer::Edited);
    std::fs::remove_file(dirs(&r).0.join("devswarm.toml")).unwrap();
    let missing = load_readonly(&r, Some(&lkg_base));
    assert_eq!(missing.get("devswarm").expect("the manifest discovers an absent edited harness").layer, Layer::Lkg);
}

#[test]
fn an_edited_harness_file_reloads_and_re_arms_its_trust_without_a_defaults_reload() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let r = root("reload", &[("devswarm", &good)], &[("devswarm", &good)]);
    let first = current_for(&r, None);
    assert!(crate::harness::safety::trusted(first.get("devswarm").unwrap()));
    // an edit of the same length still changes the mtime; a different length changes the size too
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(dirs(&r).0.join("devswarm.toml"), good.replace("state_subdir = \"devswarm\"", "state_subdir = \"devswarm-x\"")).unwrap();
    let second = current_for(&r, None);
    let h = second.get("devswarm").unwrap();
    assert_eq!(h.file.harness.state_subdir.as_deref(), Some("devswarm-x"), "the edit was loaded");
    assert_ne!(h.sha256, first.get("devswarm").unwrap().sha256);
    assert!(!crate::harness::safety::trusted(h), "the edit re-armed the hold");
}

#[test]
fn a_broken_file_without_a_twin_disables_only_that_harness() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    // only [harness].name: the CLI stays `orca`, matching its known location
    let added = shipped_text("orca").replacen("name = \"orca\"", "name = \"mine\"", 1);
    let r = root("off", &[("devswarm", &good), ("broken", "[harness]\nname = \"broken\"\nnope = 1"), ("mine", &added)], &[("devswarm", &good)]);
    let reg = load_from(&r, None);
    assert!(reg.get("devswarm").is_some());
    assert_eq!(reg.off.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["broken", "orca"]);
    let mine = reg.get("mine").expect("a valid user-added harness loads");
    assert!(!mine.pristine_identical, "no twin: never counted as pristine");
}

#[test]
fn a_pinned_harness_fallback_requires_the_manifest_sha() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let r = root("pinned", &[("devswarm", "[harness")], &[("devswarm", &good)]);
    let manifest_path = defaults::Manifest::path(&r);
    let mut manifest = std::fs::read_to_string(&manifest_path).unwrap();
    manifest.push_str(&format!("{}  pristine/harness/devswarm.toml\n", sha256_hex(good.as_bytes())));
    std::fs::write(&manifest_path, manifest).unwrap();
    let reg = load_readonly(&r, None);
    let h = reg.get("devswarm").expect("a verified pinned fallback loads");
    assert_eq!(h.layer, Layer::Pristine);
    assert!(h.pristine_identical && crate::harness::safety::trusted(h));
    std::fs::write(dirs(&r).1.join("devswarm.toml"), format!("{good}\n# edited twin\n")).unwrap();
    assert!(load_readonly(&r, None).get("devswarm").is_none(), "a mismatched pinned fallback is ignored");
}

#[test]
fn shipped_hash_trust_survives_missing_twins_and_rejects_matching_edited_twins() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let r = root("manifest-trust", &[("devswarm", &good)], &[]);
    let first = load_readonly(&r, None);
    let h = first.get("devswarm").unwrap();
    assert!(h.pristine_identical && crate::harness::safety::trusted(h), "shipped bytes need no twin");
    let changed = good.replace("state_subdir = \"devswarm\"", "state_subdir = \"devswarm-edited\"");
    for dir in [dirs(&r).0, dirs(&r).1] {
        std::fs::write(dir.join("devswarm.toml"), &changed).unwrap();
    }
    let second = load_readonly(&r, None);
    let h = second.get("devswarm").unwrap();
    assert!(!h.pristine_identical && !crate::harness::safety::trusted(h), "equal edited twins do not establish shipped identity");
    let manifest = defaults::Manifest::path(&r);
    std::fs::write(manifest, "invalid manifest").unwrap();
    std::fs::write(dirs(&r).0.join("devswarm.toml"), good).unwrap();
    let third = load_readonly(&r, None);
    let h = third.get("devswarm").unwrap();
    assert!(!h.pristine_identical && !crate::harness::safety::trusted(h), "a broken manifest cannot establish trust");
}

#[test]
fn twin_and_manifest_changes_invalidate_the_harness_cache() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let r = root("manifest-cache", &[("devswarm", &good)], &[]);
    let before = fingerprint(&r);
    std::fs::write(dirs(&r).1.join("devswarm.toml"), &good).unwrap();
    assert_ne!(fingerprint(&r), before, "a verified twin can answer a broken edit, so it is part of the cache key");
    let before = fingerprint(&r);
    let manifest = defaults::Manifest::path(&r);
    std::fs::write(manifest, "invalid").unwrap();
    assert_ne!(fingerprint(&r), before, "the manifest is part of the cache key");
}

fn op_file(op: &str, body: &str) -> String {
    format!("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"tcli\"\n[ops.\"{op}\"]\n{body}\n")
}

#[test]
fn the_validator_refuses_optional_or_missing_targets_mixed_placeholders_unknown_fields_and_bad_names() {
    crate::defaults::init().unwrap();
    let bad = |text: &str| read_text("t", text).unwrap_err();
    assert!(bad(&op_file("workspace.archive", "target = \"{id?}\"\nargv = [\"w\", \"archive\", \"{id?}\"]")).contains("may not be optional"));
    assert!(bad(&op_file("workspace.archive", "argv = [\"w\", \"archive\"]")).contains("targeted op needs"));
    assert!(bad(&op_file("workspace.archive", "target = \"{id}\"\nargv = [\"w\", \"archive\", \"id={id}\"]")).contains("whole element"));
    assert!(bad(&op_file("msg.peek", "argv = [\"x\"]\ntypo = 1")).contains("unknown field"));
    assert!(bad(&op_file("msg.peek", "argv = [\"x\"]\nerrors = [{ exit = 1 }]")).contains("one matcher"));
    assert!(bad(&op_file("msg.send", "argv = [\"send\", \"{body}\"]\nbody_via = \"stdin\"")).contains("stdin body"));
    assert!(bad(&op_file("msg.peek", "argv = [\"x\"]\nparse = { format = \"yaml\" }")).contains("unknown variant"));
    assert!(read_text("other", &op_file("msg.peek", "argv = [\"x\"]")).unwrap_err().contains("differs from the file name"));
    assert!(bad(&op_file("msg.peek", "argv = [\"x\"]").replace("schema_version = 1", "schema_version = 9")).contains("not supported"));
    assert!(read_text("t", &op_file("workspace.archive", "target = \"{id}\"\nargv = [\"w\", \"archive\", \"{id}\"]")).is_ok());
}

#[test]
fn the_validator_refuses_shell_or_path_bins_target_defaults_derive_cycles_and_non_read_lookups() {
    crate::defaults::init().unwrap();
    let bad = |text: &str| read_text("t", text).unwrap_err();
    let ok_op = "argv = [\"x\"]";
    // the CLI: a plain program name, never a shell; known locations absolute and ending in that name
    assert!(bad(&op_file("msg.peek", ok_op).replace("name = \"tcli\"", "name = \"/bin/sh\"")).contains("plain program name"));
    assert!(bad(&op_file("msg.peek", ok_op).replace("name = \"tcli\"", "name = \"sh\"")).contains("shell or interpreter"));
    assert!(bad(&op_file("msg.peek", ok_op).replace("name = \"tcli\"", "name = \"Bash\"")).contains("shell or interpreter"));
    let loc = |l: &str| op_file("msg.peek", ok_op).replace("name = \"tcli\"", &format!("name = \"tcli\"\nknown_locations = [\"{l}\"]"));
    assert!(bad(&loc("/bin/sh")).contains("known location"));
    assert!(bad(&loc("bin/tcli")).contains("known location"));
    assert!(read_text("t", &loc("/opt/x/tcli")).is_ok() && read_text("t", &loc("~/bin/tcli")).is_ok());
    // the target slot: no default, never allow_dash; defaults are non-empty scalars
    let arch = |extra: &str| op_file("workspace.archive", &format!("target = \"{{id}}\"\nargv = [\"w\", \"archive\", \"{{id}}\", \"{{s}}\"]\n{extra}"));
    assert!(bad(&arch("defaults = { id = \"w1\", s = \"x\" }")).contains("may not have a default"));
    assert!(bad(&arch("defaults = { s = \"x\" }\nallow_dash = [\"id\"]")).contains("may not be in allow_dash"));
    assert!(bad(&arch("defaults = { s = \"\" }")).contains("non-empty scalar"));
    assert!(bad(&arch("defaults = { s = [\"a\"] }")).contains("non-empty scalar"));
    assert!(read_text("t", &arch("defaults = { s = \"x\" }")).is_ok());
    // derives: no cycle (self or longer), and a base no more destructive than the derived op
    let derive = |pairs: &[(&str, &str)]| {
        let mut t = op_file("msg.peek", ok_op);
        for (op, from) in pairs {
            t.push_str(&format!("[ops.\"{op}\"]\nderive = {{ op = \"{from}\" }}\n"));
        }
        t
    };
    assert!(bad(&derive(&[("msg.count", "msg.count")])).contains("loops back"));
    assert!(bad(&derive(&[("msg.count", "agent.list"), ("agent.list", "msg.count")])).contains("loops back"));
    assert!(read_text("t", &derive(&[("msg.count", "msg.peek")])).is_ok());
    let destructive_base = format!("{}[ops.\"msg.count\"]\nderive = {{ op = \"msg.take\" }}\n", op_file("msg.take", ok_op));
    assert!(bad(&destructive_base).contains("more destructive"));
    // identity / role lookups name read ops only, whatever their argv
    let ident = |op: &str, section: &str| format!("{}{section}\n", op_file(op, "target = \"{id}\"\nargv = [\"w\", \"rm\", \"{id}\"]"));
    assert!(bad(&ident("workspace.delete", "[identity]\nworkspace_id = { op = \"workspace.delete\", field = \"id\" }")).contains("not a read op"));
    assert!(
        bad(&ident("workspace.delete", "[identity]\nworkspace_id = { env = \"X\", fallback_op = \"workspace.delete\", fallback_field = \"id\" }"))
            .contains("not a read op")
    );
    let take = format!("{}[role]\nchild_when_any = [{{ op = \"msg.take\", field = \"id\", nonnull = true }}]\n", op_file("msg.take", ok_op));
    assert!(bad(&take).contains("not a read op"));
}

#[test]
fn a_wait_op_declares_its_wait_and_its_timeout_covers_that_wait_and_unread_keys_are_refused() {
    crate::defaults::init().unwrap();
    let bad = |text: &str| read_text("t", text).unwrap_err();
    let watch = |extra: &str| op_file("msg.watch", &format!("argv = [\"monitor\", \"-t\", \"{{timeout}}\"]\n{extra}"));
    assert!(bad(&watch("")).contains("wait op needs"));
    assert!(bad(&watch("wait = { arg = \"nope\", unit_ms = 1000 }")).contains("wait.arg nope"));
    assert!(bad(&watch("wait = { arg = \"timeout\", unit_ms = 0 }")).contains("unit_ms at least 1"));
    assert!(read_text("t", &watch("timeout_ms = 200000")).is_ok());
    // keys the engine does not read yet are refused, not silently ignored
    assert!(bad(&op_file("msg.peek", "argv = [\"x\"]\nidempotency_flag = \"--retry\"")).contains("unknown field"));
    assert!(bad(&op_file("msg.peek", "argv = [\"x\"]\nstderr_ignore_json_key = \"_k\"")).contains("unknown field"));
    // the timeout is the host wait (value x unit) plus the margin, never below the op's own timeout
    let f = read_text("t", &watch("wait = { arg = \"timeout\", unit_ms = 1000 }")).unwrap();
    let op = f.ops.get("msg.watch").unwrap();
    let table = crate::harness::safety::Table::current();
    let render = |v: &str| crate::harness::render::render(&table, "msg.watch", op, &[("timeout".to_string(), v.to_string())].into(), &[]);
    let margin = crate::defaults::num("harness.wait_margin_ms");
    assert_eq!(render("120").unwrap().timeout_ms, 120_000 + margin);
    assert_eq!(render("1").unwrap().timeout_ms, crate::defaults::num("harness.default_timeout_ms").max(1000 + margin));
    assert!(render("soon").unwrap_err().1.contains("not a whole number"));
    // the shipped DevSwarm and Orca watch ops both declare their wait
    let reg = load_from(&shipped(), None);
    for name in ["devswarm", "orca"] {
        assert!(reg.get(name).unwrap().file.ops.get("msg.watch").unwrap().wait.is_some(), "{name}");
    }
}

#[test]
fn sql_column_keys_are_checked_and_short_deny_flags_are_caught_in_bundles() {
    crate::defaults::init().unwrap();
    let src =
        |key: &str| format!("{}[sources.ws]\ndb = [\"/x.db\"]\ntable = \"t\"\ncolumns = {{ \"{key}\" = \"c\" }}\n", op_file("msg.peek", "argv = [\"x\"]"));
    assert!(read_text("t", &src("id")).is_ok());
    assert!(read_text("t", &src("i\\\"d")).unwrap_err().contains("ws"));
    let table = crate::harness::safety::Table { deny: vec!["--force".into(), "-f".into()], ..Default::default() };
    let d = |a: &[&str]| crate::harness::safety::denied(&table, &a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(d(&["w", "--force"]), Some("--force".into()));
    assert_eq!(d(&["--force=yes"]), Some("--force=yes".into()));
    assert_eq!(d(&["-f"]), Some("-f".into()));
    assert_eq!(d(&["-af"]), Some("-af".into()), "a bundle holding the short flag");
    assert_eq!(d(&["-fx.txt"]), Some("-fx.txt".into()), "the short flag with its value attached");
    assert_eq!(d(&["--forced", "-a", "-a1f", "--from"]), None);
}

#[test]
fn the_validator_checks_the_guards_vocabulary_entries_safe_flags_and_cli_verbs() {
    crate::defaults::init().unwrap();
    let file = |guards: &str| format!("[harness]\nname = \"t\"\nschema_version = 1\n[harness.bin]\nname = \"tcli\"\n[guards]\n{guards}\n");
    let bad = |guards: &str| read_text("t", &file(guards)).unwrap_err();
    assert!(bad("consuming_read = [\"inbox check\"]").contains("no cli_verbs"));
    assert!(bad("cli_verbs = [\"tcli\"]\nconsuming_read_typo = [\"x\"]").contains("not a guards key"));
    assert!(bad("cli_verbs = [\"tcli\"]\nconsuming_read_safe_flags = [\"peek\"]").contains("not a flag"));
    assert!(bad("cli_verbs = [\"tcli\"]\ndestructive = [\"a;b\"]").contains("plain words"));
    assert!(bad("cli_verbs = [\"tcli\"]\ndestructive = [\"\"]").contains("plain words"));
    assert!(read_text("t", &file("cli_verbs = [\"tcli\"]\nconsuming_read = [\"inbox check --ack\", \"inbox check\"]\nconsuming_read_safe_flags = [\"--peek\", \"--all\"]\ndestructive = [\"wt rm\"]\nfocus_steal = [\"open\"]")).is_ok());
}
