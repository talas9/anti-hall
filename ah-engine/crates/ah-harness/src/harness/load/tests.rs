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

/// Ship `twin` as harness `name` of the scratch root `r`: write the pristine twin and commit its SHA in the manifest, as a
/// plugin release does, so [`verified_twin_bytes`] accepts it.
fn ship(r: &Path, name: &str, twin: &str) {
    std::fs::write(dirs(r).1.join(format!("{name}.toml")), twin).unwrap();
    let path = defaults::Manifest::path(r);
    let rel = format!("{}/{name}.toml", defaults::text("harness.dir"));
    let old = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<String> = old.lines().filter(|l| l.split_once("  ").map(|(_, p)| p) != Some(rel.as_str())).map(str::to_string).collect();
    lines.insert(0, format!("{}  {rel}", sha256_hex(twin.as_bytes())));
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
}

#[test]
fn the_shipped_harness_files_load_from_the_edited_layer_and_orca_ships_active() {
    crate::defaults::init().unwrap();
    let reg = load_from(&shipped(), None);
    assert!(reg.notices.is_empty() && reg.off.is_empty(), "{:?} {:?}", reg.notices, reg.off);
    let ds = reg.get("devswarm").expect("devswarm loads");
    assert_eq!((ds.layer, ds.pristine_identical, ds.file.harness.active), (Layer::Edited, true, true));
    let orca = reg.get("orca").expect("the Orca draft parses under the schema");
    assert!(orca.file.harness.active, "orca.toml ships active");
    assert!(orca.file.ops.len() >= 15, "{}", orca.file.ops.len());
    // #1259: the owner-force store check reads both variables from the forwarded request environment
    for key in ["owner_force.origin_db_session_env", "owner_force.origin_db_dir_env"] {
        assert!(orca.file.env_forward.names.iter().any(|n| n == crate::defaults::text(key)), "{key} is forwarded");
    }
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
fn shipped_harness_bytes_still_fill_from_an_independently_pinned_twin() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let start = good.find("[sources.app_builders]").unwrap();
    let end = good[start..].find("[guards]").unwrap() + start;
    let old = format!("{}{}", &good[..start], &good[end..]);
    let r = root("pinned-shipped-fill", &[("devswarm", &old)], &[("devswarm", &good)]);
    let path = defaults::Manifest::path(&r);
    let rel = "harness/devswarm.toml";
    let manifest = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<String> = manifest.lines().filter(|line| line.split_once("  ").map(|(_, name)| name) != Some(rel)).map(str::to_string).collect();
    lines.push(format!("{}  {rel}", sha256_hex(old.as_bytes())));
    lines.push(format!("{}  pristine/{rel}", sha256_hex(good.as_bytes())));
    std::fs::write(path, lines.join("\n") + "\n").unwrap();
    let reg = load_readonly(&r, None);
    let h = reg.get("devswarm").unwrap();
    assert_eq!(h.layer, Layer::Edited);
    assert!(h.pristine_identical);
    assert!(!h.fill.is_empty(), "the pinned twin supplies additive sections even when edited bytes match the shipped SHA");
    assert!(h.file.sources.contains_key("app_builders"));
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
    let before = fingerprint(&r);
    let bundle = r.join(bootstrap::PRISTINE_DIR).join(format!("{}1", bootstrap::PRISTINE_BUNDLE_PREFIX));
    std::fs::write(&bundle, bootstrap::PRISTINE_BUNDLE_MAGIC).unwrap();
    assert_ne!(fingerprint(&r), before, "a new pristine bundle is part of the cache key");
    let before = fingerprint(&r);
    std::fs::write(bundle, "broken bundle").unwrap();
    assert_ne!(fingerprint(&r), before, "a changed pristine bundle invalidates the cache");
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
    assert!(read_text("t", &file("cli_verbs = [\"tcli\"]\nconsuming_read = [\"inbox check --ack\", \"inbox check\"]\nconsuming_read_safe_flags = [\"--peek\", \"--all\"]\ndestructive = [\"wt rm\"]\nfocus_steal = [\"open\"]\ninterrupt = [\"send --interrupt\"]")).is_ok());
    assert!(bad("cli_verbs = [\"tcli\"]\ninterrupt = [\"a;b\"]").contains("plain words"));
}

#[test]
fn an_upgrade_fills_edited_and_lkg_tables_and_reads_the_app_database() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let start = good.find("[sources.app_builders]").unwrap();
    let end = good[start..].find("[guards]").unwrap() + start;
    let old = format!("{}{}", &good[..start], &good[end..])
        .replace("state_subdir = \"devswarm\"", "state_subdir = \"owner-state\"")
        .replace("argv = [\"workspace\", \"list\", \"{scope}\"]", "argv = [\"owner-list\", \"list\", \"{scope}\"]")
        .replace("parent = \"sourceBranch|parentBranch\"\n", "");
    let r = root("upgrade", &[("devswarm", &old)], &[("devswarm", &good)]);
    let lkg_base = r.join("lkg");
    let first = load_from(&r, Some(&lkg_base));
    std::fs::write(dirs(&r).0.join("devswarm.toml"), "[harness\ninvalid").unwrap();
    let second = load_readonly(&r, Some(&lkg_base));
    let db = r.join("app.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE builders(id TEXT, isActive INTEGER); INSERT INTO builders VALUES('upgraded', 1);").unwrap();
    drop(conn);
    for (reg, layer) in [(&first, Layer::Edited), (&second, Layer::Lkg)] {
        let h = reg.get("devswarm").unwrap();
        assert_eq!(h.layer, layer);
        assert!(!h.fill.is_empty(), "the fill is recorded");
        assert_eq!(h.sha256, trust_hash(old.as_bytes(), &h.fill), "the trust hash covers the owner bytes and the filled values");
        assert_ne!(h.sha256, sha256_hex(old.as_bytes()));
        assert!(!h.pristine_identical && !crate::harness::safety::trusted(h));
        assert_eq!(h.file.harness.state_subdir.as_deref(), Some("owner-state"));
        assert_eq!(h.file.ops["workspace.list"].argv, ["owner-list", "list", "{scope}"]);
        assert_eq!(h.file.record.get("parent"), read_text("devswarm", &good).unwrap().record.get("parent"));
        assert!(reg.notices.iter().any(|n| n.contains("filled missing sections from pristine") && n.contains("sources")));
        let mut source = h.file.sources["app_builders"].clone();
        source.db_env = Some("UPGRADE_TEST_DB".into());
        let env = [("UPGRADE_TEST_DB".to_string(), db.display().to_string())].into();
        let rows = crate::harness::sql::read("app_builders", &source, &env).unwrap();
        assert_eq!(rows[0]["id"], "upgraded");
        assert_eq!(rows[0]["isActive"], 1);
    }
    assert_eq!(std::fs::read(lkg_dir(&lkg_base, &r).join("devswarm.toml")).unwrap(), old.as_bytes());
}

/// A minimal harness file named `name`, followed by `rest`.
fn minimal(name: &str, rest: &str) -> String {
    format!("[harness]\nname = \"{name}\"\nschema_version = 1\n[harness.bin]\nname = \"tcli\"\n{rest}")
}

#[test]
fn a_trusted_filled_file_is_held_again_when_the_pristine_fill_changes_until_the_owner_re_trusts_it() {
    use crate::harness::safety::{trust, trust_refusal, trusted};
    crate::defaults::init().unwrap();
    let name = format!("filltrust{}", std::process::id());
    let owner = minimal(&name, "# the owner's edit\n");
    let twin = |table: &str, comment: &str| minimal(&name, &format!("{comment}[sources.app_x]\ntable = \"{table}\"\ncolumns = {{ id = \"id\" }}\n"));
    let r = root("filltrust", &[(&name, &owner)], &[]);
    ship(&r, &name, &twin("a", ""));
    let load = || load_readonly(&r, None).get(&name).cloned().unwrap();
    let first = load();
    assert_eq!(first.file.sources["app_x"].table, "a", "the missing source was filled");
    assert!(!trusted(&first));
    assert!(trust_refusal(&first, Some(owner.as_bytes())).is_none(), "trust names the edited file plus its fill");
    trust(&first).unwrap();
    assert!(trusted(&first));
    // a twin change outside the filled values is never loaded from the twin: the trust holds
    ship(&r, &name, &twin("a", "# a new pristine comment\n"));
    assert!(trusted(&load()), "only what was loaded is trusted");
    // a plugin update that changes a filled value: the owner's bytes are the same, but what loads is not
    ship(&r, &name, &twin("b", ""));
    let second = load();
    assert_eq!(second.file.sources["app_x"].table, "b");
    assert_ne!(second.sha256, first.sha256);
    assert!(!trusted(&second), "the changed fill re-arms the hold");
    assert!(trust_refusal(&second, Some(owner.as_bytes())).is_none());
    assert!(trust_refusal(&second, Some(b"other bytes")).is_some(), "a file changed since the load is refused");
    trust(&second).unwrap();
    assert!(trusted(&load()), "re-trusted");
}

#[test]
fn the_fill_covers_only_the_additive_sections_so_a_deleted_guard_op_or_unavailable_flag_stays_deleted() {
    crate::defaults::init().unwrap();
    let ds = shipped_text("devswarm");
    let start = ds.find("[sources.app_builders]").unwrap();
    let end = ds.find("[sources.app_terminals]").unwrap();
    let ds_edit = format!("{}{}", &ds[..start], &ds[end..]).replace("destructive = [\"workspace delete\"]\n", "");
    let op_start = ds_edit.find("[ops.\"workspace.delete\"]").unwrap();
    let op_end = ds_edit[op_start + 1..].find("[ops.").unwrap() + op_start + 1;
    let ds_edit = format!("{}{}", &ds_edit[..op_start], &ds_edit[op_end..]);
    assert!(!ds_edit.contains("workspace.delete") && !ds_edit.contains("[sources.app_builders]"), "the test edit applied");
    let orca = shipped_text("orca");
    let orca_edit =
        orca.replace("consuming_read_safe_flags = [\"--peek\", \"--all\"]\n", "").replace("[ops.\"workspace.merge_check\"]\nunavailable = true\n", "");
    assert_ne!(orca_edit, orca);
    let r = root("fillscope", &[("devswarm", &ds_edit), ("orca", &orca_edit)], &[("devswarm", &ds), ("orca", &orca)]);
    let reg = load_readonly(&r, None);
    let (d, o) = (reg.get("devswarm").unwrap(), reg.get("orca").unwrap());
    assert_eq!(d.layer, Layer::Edited, "{:?}", reg.notices);
    assert!(d.file.sources.contains_key("app_builders"), "a missing data source is filled");
    assert!(!d.file.ops.contains_key("workspace.delete"), "a deleted op stays deleted");
    assert!(!d.file.guards.contains_key("destructive"), "a deleted guard list stays deleted");
    assert_eq!(o.layer, Layer::Edited, "{:?}", reg.notices);
    assert!(!o.file.guards.contains_key("consuming_read_safe_flags"), "the read exemptions stay deleted");
    assert!(!o.file.ops.contains_key("workspace.merge_check"), "a deleted unavailable op stays deleted");
}

#[test]
fn a_fill_that_breaks_a_valid_owner_file_keeps_the_owner_file_unfilled_with_a_notice() {
    crate::defaults::init().unwrap();
    // the shipped fill sections (sources, record) merge recursively, so two valid files stay valid; a fill of `ops` alone
    // brings in an op whose declared source the owner's file lacks, which the merged validation rejects
    let name = format!("fillfail{}", std::process::id());
    let owner = minimal(&name, "# the owner's edit\n");
    let twin = minimal(
        &name,
        "[ops.\"t.read\"]\nargv = [\"x\"]\nparse = { format = \"sqlite\", source = \"app_y\" }\n[sources.app_y]\ntable = \"t\"\ncolumns = { id = \"id\" }\n",
    );
    assert!(read_text(&name, &owner).is_ok() && read_text(&name, &twin).is_ok(), "each file is valid alone");
    let r = root("fillfail", &[(&name, &owner)], &[]);
    ship(&r, &name, &twin);
    let lkg_base = r.join("lkg");
    let reg = load_with(&r, Some(&lkg_base), true, &["ops"]);
    let h = reg.get(&name).unwrap();
    assert_eq!(h.layer, Layer::Edited, "the owner's file is kept, not a fallback layer: {:?}", reg.notices);
    assert!(h.rejected.is_none() && h.fill.is_empty());
    assert!(h.file.ops.is_empty() && h.file.sources.is_empty(), "loaded as written, unfilled");
    assert_eq!(h.sha256, sha256_hex(owner.as_bytes()));
    assert!(reg.notices.iter().any(|n| n.contains("pristine fill was rejected") && n.contains("app_y")), "{:?}", reg.notices);
    assert!(!reg.notices.iter().any(|n| n.contains("filled missing sections")), "{:?}", reg.notices);
    assert_eq!(
        std::fs::read(lkg_dir(&lkg_base, &r).join(format!("{name}.toml"))).unwrap(),
        owner.as_bytes(),
        "the raw owner bytes are the last-known-good copy"
    );
}

#[test]
fn a_read_only_load_writes_no_last_known_good_copy_and_the_refreshing_load_does() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let r = root("ro-lkg", &[("devswarm", &good)], &[("devswarm", &good)]);
    let base = r.join("lkg-ro");
    let ro = current_readonly_for(&r, Some(&base));
    assert_eq!(ro.get("devswarm").unwrap().layer, Layer::Edited);
    assert!(!base.exists(), "a read-only load (doctor, the env-name slot, a request lookup) must not create state");
    let rw = current_for(&r, Some(&base));
    assert_eq!(rw.get("devswarm").unwrap().layer, Layer::Edited);
    assert!(base.exists(), "the refreshing load keeps the last-known-good copy");
}

#[test]
fn readonly_notices_stay_in_memory_until_a_refreshing_load() {
    // Give the log an existing private directory without changing the environment of parallel tests.
    let state = crate::testkit::TempDir::new("readonly-notices");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "harness::load::tests::readonly_notices_child"])
        .env("AH_ENGINE_DIR", &state.0)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    crate::defaults::init().unwrap();
    assert!(state.0.join(crate::health::log_name()).is_file(), "the child exercised the refreshing load");
}

#[test]
#[ignore = "run only as the child of readonly_notices_stay_in_memory_until_a_refreshing_load"]
fn readonly_notices_child() {
    crate::defaults::init().unwrap();
    let root = root("readonly-notices", &[("devswarm", "[broken")], &[("devswarm", &shipped_text("devswarm"))]);
    let log = crate::paths::dir().join(crate::health::log_name());
    let notices = current_readonly_for(&root, None);
    assert!(!notices.notices.is_empty());
    assert!(!log.exists(), "read-only notices created a persistent log");
    let refreshed = current_for(&root, None);
    assert_eq!(refreshed.notices, notices.notices);
    assert!(std::fs::read_to_string(log).unwrap().contains(&notices.notices[0]));
}

/// The fill reads only a manifest-verified twin: a stale twin (an overlay sync from another release) next to an edited file
/// that lacks the app sources loads that file as written, unfilled, with a notice, never filled from the unverified bytes.
#[test]
fn a_stale_twin_never_fills_an_edited_file_which_loads_unfilled_with_a_notice() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let start = good.find("[sources.app_builders]").unwrap();
    let end = good[start..].find("[guards]").unwrap() + start;
    let old = format!("{}{}", &good[..start], &good[end..]);
    assert!(read_text("devswarm", &old).is_ok(), "the edit without the app sources is valid alone");
    let stale = format!("{good}\n# a twin from another release\n");
    let r = root("stale-fill", &[("devswarm", &old)], &[("devswarm", &stale)]);
    let lkg_base = r.join("lkg");
    let reg = load_from(&r, Some(&lkg_base));
    let h = reg.get("devswarm").unwrap();
    assert_eq!(h.layer, Layer::Edited, "{:?}", reg.notices);
    assert!(h.fill.is_empty() && !h.file.sources.contains_key("app_builders"), "never filled from unverified bytes");
    assert_eq!(h.sha256, sha256_hex(old.as_bytes()));
    assert!(reg.notices.iter().any(|n| n.contains("no verified pristine twin")), "{:?}", reg.notices);
    assert!(!reg.notices.iter().any(|n| n.contains("filled missing sections")), "{:?}", reg.notices);
    assert_eq!(std::fs::read(lkg_dir(&lkg_base, &r).join("devswarm.toml")).unwrap(), old.as_bytes(), "the raw owner bytes are the last-known-good copy");
    // the same edit with the verified (current) twin is filled
    std::fs::write(dirs(&r).1.join("devswarm.toml"), &good).unwrap();
    let reg = load_readonly(&r, None);
    let h = reg.get("devswarm").unwrap();
    assert_eq!(h.layer, Layer::Edited);
    assert!(h.file.sources.contains_key("app_builders") && !h.fill.is_empty(), "a verified twin fills");
    assert_eq!(h.sha256, trust_hash(old.as_bytes(), &h.fill));
    assert!(!reg.notices.iter().any(|n| n.contains("no verified pristine twin")), "{:?}", reg.notices);
}

/// With no twin on disk at all the edited file loads unfilled with the same notice; the unchanged shipped file gets none.
#[test]
fn a_missing_twin_loads_the_edit_unfilled_and_an_unchanged_shipped_file_needs_no_notice() {
    crate::defaults::init().unwrap();
    let good = shipped_text("devswarm");
    let start = good.find("[sources.app_builders]").unwrap();
    let end = good[start..].find("[guards]").unwrap() + start;
    let old = format!("{}{}", &good[..start], &good[end..]);
    let r = root("missing-fill", &[("devswarm", &old)], &[]);
    let reg = load_readonly(&r, None);
    let h = reg.get("devswarm").unwrap();
    assert!(h.layer == Layer::Edited && h.fill.is_empty() && !h.file.sources.contains_key("app_builders"));
    assert!(reg.notices.iter().any(|n| n.contains("no verified pristine twin")), "{:?}", reg.notices);
    std::fs::write(dirs(&r).0.join("devswarm.toml"), &good).unwrap();
    let reg = load_readonly(&r, None);
    assert!(reg.get("devswarm").unwrap().pristine_identical);
    assert!(!reg.notices.iter().any(|n| n.contains("devswarm") && n.contains("no verified pristine twin")), "{:?}", reg.notices);
}

#[test]
fn retirement_upgrade_preserves_edits_and_both_last_good_versions() {
    crate::defaults::init().unwrap();
    let current = shipped_text("orca");
    let start = current.find(", save_dir = ").unwrap();
    let end = start + current[start..].find(" }").unwrap();
    let old = format!("{}{}", &current[..start], &current[end..]).replace("\nactive = true", "\nactive = false");
    let old = old.replace("typed_send = [\"agent send\"]", "");
    let doc: toml::Value = toml::from_str(&old).unwrap();
    let policy = doc["ops"]["workspace.archive"]["retire"].as_table().unwrap();
    assert_eq!(policy.len(), 8, "the legacy policy fits the old strict parser");
    let r = root("retire-upgrade", &[("orca", &old)], &[]);
    ship(&r, "orca", &current);
    let base = r.join("lkg");
    let legacy = lkg_dir(&base, &r).join("orca.toml");
    let edit = dirs(&r).0.join("orca.toml");
    let check = |reg: Registry, expected| {
        let h = reg.get("orca").unwrap();
        assert_eq!(h.layer, expected);
        assert!(!h.file.harness.active);
        let policy = h.file.ops["workspace.archive"].retire.as_ref().unwrap();
        assert_eq!(policy.agents_op.as_deref(), Some("agent.list"));
        assert_eq!(policy.save_dir, "~/.anti-hall/orca/saved");
        assert!(h.fill.contains("retire.save_dir"));
    };
    check(load_readonly(&r, Some(&base)), Layer::Edited);
    assert_eq!(std::fs::read_to_string(&edit).unwrap(), old);
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, &old).unwrap();
    std::fs::write(&edit, "[").unwrap();
    check(load_readonly(&r, Some(&base)), Layer::Lkg);
    let new = current.replace("~/.anti-hall/orca/saved", "~/custom");
    std::fs::write(&edit, &new).unwrap();
    assert_eq!(load_from(&r, Some(&base)).get("orca").unwrap().layer, Layer::Edited);
    assert_eq!(std::fs::read_to_string(&legacy).unwrap(), old);
    std::fs::write(&edit, "[").unwrap();
    let reg = load_readonly(&r, Some(&base));
    let h = reg.get("orca").unwrap();
    assert_eq!(h.layer, Layer::Lkg);
    assert_eq!(h.file.ops["workspace.archive"].retire.as_ref().unwrap().save_dir, "~/custom");
}
