//! Unit tests of the shared guard helpers.
use super::jsre;
use super::settings::{get_bool, get_bool_or, host_switch_default, is_skipped};
use super::state::{MemoryState, SessionState, session_key};
use super::text::{collapse_ws, is_js_space, js_trim, slice_utf16};
use crate::checks::git::util::Settings;
use crate::defaults;
use std::collections::HashMap;

fn home(tag: &str) -> String {
    let d = crate::testtmp::path(format!("ah-gk-{tag}-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&d));
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    std::fs::create_dir_all(d.join(".claude")).unwrap();
    d.to_string_lossy().to_string()
}

fn st(home: &str, env: &[(&str, &str)]) -> Settings {
    Settings { home: home.to_string(), env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>() }
}

#[test]
fn js_space_is_the_ecmascript_set_not_rusts() {
    assert!(is_js_space('\u{feff}') && is_js_space('\u{a0}') && is_js_space('\u{2028}') && is_js_space('\u{3000}'));
    assert!(!is_js_space('\u{85}') && !is_js_space('\u{200b}') && !is_js_space('\u{180e}'));
    assert_eq!(js_trim("\u{feff} x\u{a0}"), "x");
    assert_eq!(collapse_ws("a \u{2029}\t b"), "a b");
}

#[test]
fn the_shipped_class_matches_the_function() {
    let re = jsre::compile(r"^\s$", false);
    for c in (0u32..=0xffff).filter_map(char::from_u32) {
        assert_eq!(re.is_match(&c.to_string()), is_js_space(c), "U+{:04X}", c as u32);
    }
}

#[test]
fn slice_counts_utf16_units_and_refuses_to_split_a_pair() {
    assert_eq!(slice_utf16("abc", 2).as_deref(), Some("ab"));
    assert_eq!(slice_utf16("a\u{1F600}b", 3).as_deref(), Some("a\u{1F600}"));
    assert_eq!(slice_utf16("a\u{1F600}b", 2), None);
    assert_eq!(slice_utf16("ab", 9).as_deref(), Some("ab"));
}

#[test]
fn translate_keeps_javascript_meaning() {
    assert!(jsre::compile(r"\bgit\b", false).is_match("a git b"));
    // Rust's Unicode \b would not match between an accented letter and `g`; JavaScript's ASCII one does
    assert!(jsre::compile(r"\bgit", false).is_match("\u{e9}git"));
    // the dot excludes all four JS line terminators
    for t in ['\n', '\r', '\u{2028}', '\u{2029}'] {
        assert!(!jsre::compile("^a.b$", false).is_match(&format!("a{t}b")));
    }
    assert!(jsre::compile("^a.b$", false).is_match("a\u{85}b"));
    // the i flag folds ASCII only: the Kelvin sign is not k
    assert!(jsre::compile("kelvin", true).is_match("KELVIN"));
    assert!(!jsre::compile("kelvin", true).is_match("\u{212a}elvin"));
    assert!(jsre::compile("[a-c]x", true).is_match("Bx"));
    assert!(jsre::compile(r"[\s;]+x", false).is_match("\u{a0};x"));
}

#[test]
fn switch_chain_env_then_file_then_plugin_option_then_default() {
    let h = home("chain");
    let e = defaults::raw("merge_side_pick.setting");
    assert!(get_bool(&st(&h, &[]), e));
    std::fs::write(format!("{h}/.anti-hall/settings.json"), r#"{"guards":{"mergeSidePickAdvisory":"off"}}"#).unwrap();
    assert!(!get_bool(&st(&h, &[]), e));
    assert!(get_bool(&st(&h, &[("ANTIHALL_MERGE_SIDE_PICK_ADVISORY", " YES ")]), e), "env outranks the file");
    assert!(!get_bool(&st(&h, &[("ANTIHALL_MERGE_SIDE_PICK_ADVISORY", "zzz")]), e), "an unreadable env value falls through to the file");
    std::fs::write(format!("{h}/.anti-hall/settings.json"), "{not json").unwrap();
    assert!(get_bool(&st(&h, &[]), e), "a corrupt file means the default");
}

#[test]
fn plugin_option_counts_only_when_it_differs_from_the_default() {
    let h = home("opt");
    let e = defaults::raw("ship_it.setting");
    assert!(!get_bool(&st(&h, &[]), e), "the gate is off by default");
    assert!(get_bool(&st(&h, &[("CLAUDE_PLUGIN_OPTION_GUARDS_SHIPIT_GATE", "true")]), e));
    assert!(!get_bool(&st(&h, &[("CLAUDE_PLUGIN_OPTION_GUARDS_SHIPIT_GATE", "false")]), e));
    std::fs::write(format!("{h}/.claude/settings.json"), r#"{"pluginConfigs":{"anti-hall":{"options":{"guards_shipit_gate":true}}}}"#).unwrap();
    assert!(get_bool(&st(&h, &[]), e), "the host settings file is read");
    std::fs::write(format!("{h}/.claude/settings.json"), r#"{"pluginConfigs":{"anti-hall@anti-hall":{"guards_shipit_gate":"false"}}}"#).unwrap();
    std::fs::write(format!("{h}/.anti-hall/settings.json"), r#"{"guards":{"shipitGate":true}}"#).unwrap();
    assert!(get_bool(&st(&h, &[]), e), "settings.json outranks the plugin option");
}

/// An entry marked `option_explicit` has no host-injected default, so a stored plugin option that equals the entry's default is the
/// owner's choice: `devswarm_wake_watch=true` enables a host whose unset default is off (Orca). An entry without the mark still ignores it.
#[test]
fn an_explicit_plugin_option_equal_to_the_default_counts_where_the_entry_says_so() {
    let h = home("opt-explicit");
    let e = defaults::raw("wake_watch.set_enabled");
    let key = "CLAUDE_PLUGIN_OPTION_DEVSWARM_WAKE_WATCH";
    assert!(!get_bool_or(&st(&h, &[]), e, false), "unset takes the host's fallback (off)");
    assert!(get_bool_or(&st(&h, &[(key, "true")]), e, false), "the env form of the stored option wins over the fallback");
    assert!(!get_bool_or(&st(&h, &[(key, "false")]), e, true), "an explicit false wins over an on fallback");
    std::fs::write(format!("{h}/.claude/settings.json"), r#"{"pluginConfigs":{"anti-hall":{"options":{"devswarm_wake_watch":true}}}}"#).unwrap();
    assert!(get_bool_or(&st(&h, &[]), e, false), "the host settings file's stored option wins over the fallback");
    // the twin: an entry that does not carry the mark treats a value equal to its default as the injected one
    let plain = defaults::raw("ship_it.setting");
    assert!(plain.get("option_explicit").is_none());
    assert!(
        get_bool_or(&st(&h, &[("CLAUDE_PLUGIN_OPTION_GUARDS_SHIPIT_GATE", "false")]), plain, true),
        "equal to the default (off): ignored, the fallback shows"
    );
}

#[test]
fn the_host_switch_default_reads_the_host_then_default_then_the_entry() {
    let table = defaults::raw("agent_tracker.wake_host_default");
    let entry = defaults::raw("agent_tracker.wake_setting");
    assert!(!host_switch_default(table, entry, Some("orca")));
    assert!(host_switch_default(table, entry, Some("claude")), "any other host: the default row");
    assert!(host_switch_default(table, entry, None), "no host: the default row");
}

#[test]
fn skip_file_covers_named_guards_and_all_but_not_destructive_ones() {
    let h = home("skip");
    let future = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() + 3_600_000;
    std::fs::write(format!("{h}/.anti-hall/skip.json"), format!(r#"{{"all":{future}}}"#)).unwrap();
    assert!(is_skipped(&st(&h, &[]), "merge-side-pick"));
    assert!(!is_skipped(&st(&h, &[]), "git-guard"));
    std::fs::write(format!("{h}/.anti-hall/skip.json"), r#"{"merge-side-pick":1}"#).unwrap();
    assert!(!is_skipped(&st(&h, &[]), "merge-side-pick"), "expired");
}

#[test]
fn session_keys_replace_like_the_node_file_names() {
    assert_eq!(session_key("ID.1-2_3"), "ID.1-2_3");
    assert_eq!(session_key("a b/c"), "a_b_c");
    assert_eq!(session_key("\u{1F600}"), "__");
    assert_eq!(session_key(&"x".repeat(300)).len(), 120);
}

#[test]
fn the_memory_state_evicts_the_oldest_entry_past_its_cap() {
    let s = MemoryState::new();
    let cap = defaults::num("guardkit.state_cap") as usize;
    for i in 0..cap + 5 {
        s.update("ns", &format!("k{i}"), &mut |_| Some(i.to_string()));
    }
    assert!(s.get("ns", "k0").is_none() && s.get("ns", &format!("k{}", cap + 4)).is_some());
}

#[test]
fn javascript_number_coercions_match_number_and_int32() {
    use super::text::{js_number_of_str, js_to_int32};
    use serde_json::json;
    for (s, n) in [("5", 5.0), ("  7  ", 7.0), ("", 0.0), ("0x10", 16.0), ("0b11", 3.0), ("1e3", 1000.0), ("-2.5", -2.5), ("Infinity", f64::INFINITY)] {
        assert_eq!(js_number_of_str(s), n, "{s:?}");
    }
    for s in ["abc", "inf", "nan", "1,5", "0x", "0x+1", "0b2", "1 2", "--1"] {
        assert!(js_number_of_str(s).is_nan(), "{s:?}");
    }
    for (v, n) in [
        (json!(4294967297u64), 1),
        (json!(4294967299u64), 3),
        (json!(2147483648u64), -2147483648),
        (json!("3"), 3),
        (json!([4]), 4),
        (json!(true), 1),
        (json!(null), 0),
        (json!({}), 0),
        (json!(1.9), 1),
        (json!(-1.9), -1),
        (json!("x"), 0),
    ] {
        assert_eq!(js_to_int32(&v), n, "{v}");
    }
}

#[test]
fn an_old_file_of_a_family_is_pruned_once_per_window_and_the_live_one_is_kept() {
    use super::fsio::{prune_stale, write_atomic};
    let h = home("prune");
    let d = format!("{h}/.anti-hall");
    let age = |f: &str| {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
        std::fs::File::options().write(true).open(f).unwrap().set_modified(t).unwrap();
    };
    for n in ["fam-old.json", "fam-live.json", "fam-new.json", "other-old.json", "fam-old.txt"] {
        write_atomic(&format!("{d}/{n}"), "{}").unwrap();
    }
    for n in ["fam-old.json", "fam-live.json", "other-old.json", "fam-old.txt"] {
        age(&format!("{d}/{n}"));
    }
    assert_eq!(prune_stale(&d, "fam", Some(&format!("{d}/fam-live.json"))), 1);
    let left: Vec<bool> = ["fam-old.json", "fam-live.json", "fam-new.json", "other-old.json", "fam-old.txt"]
        .iter()
        .map(|n| std::path::Path::new(&format!("{d}/{n}")).exists())
        .collect();
    assert_eq!(left, [false, true, true, true, true]);
    // throttled: a second sweep inside the window does nothing, even for a file that has since aged
    write_atomic(&format!("{d}/fam-again.json"), "{}").unwrap();
    age(&format!("{d}/fam-again.json"));
    assert_eq!(prune_stale(&d, "fam", None), 0);
    assert!(std::path::Path::new(&format!("{d}/fam-again.json")).exists());
    assert_eq!(std::fs::read_to_string(format!("{d}/.prune-stamp-fam.json")).unwrap().chars().take(13).collect::<String>(), "{\"lastSweep\":");
}

fn num_settings(files: &[(&str, &str)], env: &[(&str, &str)]) -> Settings {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let d = crate::testtmp::path(format!("ah-num-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    crate::discard::harmless(std::fs::remove_dir_all(&d));
    for (rel, body) in files {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    std::fs::create_dir_all(&d).unwrap();
    Settings { home: d.to_string_lossy().to_string(), env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
}

#[test]
fn a_number_switch_resolves_env_then_file_then_plugin_option_then_default() {
    use crate::checks::guardkit::settings::get_number;
    let e = defaults::raw("emit_dedupe.num_window_min"); // default 20, min 0
    assert_eq!(get_number(&num_settings(&[], &[]), e), 20.0);
    assert_eq!(get_number(&num_settings(&[], &[("ANTIHALL_DEDUPE_WINDOW_MIN", " 7 ")]), e), 7.0);
    assert_eq!(get_number(&num_settings(&[], &[("ANTIHALL_DEDUPE_WINDOW_MIN", "junk")]), e), 20.0, "an unreadable value falls through");
    assert_eq!(get_number(&num_settings(&[], &[("ANTIHALL_DEDUPE_WINDOW_MIN", "-5")]), e), 0.0, "clamped up to the minimum");
    assert_eq!(get_number(&num_settings(&[], &[("ANTIHALL_DEDUPE_WINDOW_MIN", "0x10")]), e), 16.0);
    let file = |body: &'static str| num_settings(&[(".anti-hall/settings.json", body)], &[]);
    assert_eq!(get_number(&file("{\"context\":{\"dedupeWindowMin\":3}}"), e), 3.0);
    assert_eq!(get_number(&file("{\"context\":{\"dedupeWindowMin\":\"4\"}}"), e), 4.0);
    assert_eq!(get_number(&file("{\"context\":{\"dedupeWindowMin\":true}}"), e), 20.0);
    assert_eq!(get_number(&file("{\"context\":{\"dedupeWindowMin\":null}}"), e), 20.0);
    assert_eq!(get_number(&file("{{"), e), 20.0);
    let mut s = num_settings(&[(".anti-hall/settings.json", "{\"context\":{\"dedupeWindowMin\":3}}")], &[("ANTIHALL_DEDUPE_WINDOW_MIN", "9")]);
    assert_eq!(get_number(&s, e), 9.0, "env beats the file");
    s.env.clear();
    s.env.insert("CLAUDE_PLUGIN_OPTION_CONTEXT_DEDUPE_WINDOW_MIN".into(), "12".into());
    assert_eq!(get_number(&s, e), 3.0, "the file beats the plugin option");
    let opt = num_settings(&[], &[("CLAUDE_PLUGIN_OPTION_CONTEXT_DEDUPE_WINDOW_MIN", "12")]);
    assert_eq!(get_number(&opt, e), 12.0);
    let stored = num_settings(&[(".claude/settings.json", "{\"pluginConfigs\":{\"anti-hall\":{\"options\":{\"context_dedupe_window_min\":6}}}}")], &[]);
    assert_eq!(get_number(&stored, e), 6.0);
    // a minimum that rejects instead of clamping does not exist for these entries; the idle count clamps up to 1
    let count = defaults::raw("idle_sweep.num_count");
    assert_eq!(get_number(&num_settings(&[], &[("ANTIHALL_IDLE_AGENT_SWEEP_COUNT", "0")]), count), 1.0);
    assert_eq!(get_number(&num_settings(&[], &[("ANTIHALL_IDLE_AGENT_SWEEP_COUNT", "2.5")]), count), 2.5);
}

#[test]
fn an_enum_switch_is_trimmed_lower_cased_and_one_of_its_values() {
    use crate::checks::guardkit::settings::get_enum;
    let e = defaults::raw("verify_first.sw_supervisor_mode");
    assert_eq!(get_enum(&num_settings(&[], &[]), e), "auto");
    assert_eq!(get_enum(&num_settings(&[], &[("ANTIHALL_DEVSWARM_SUPERVISOR", "  OFF ")]), e), "off");
    assert_eq!(get_enum(&num_settings(&[], &[("ANTIHALL_DEVSWARM_SUPERVISOR", "banana")]), e), "auto");
    assert_eq!(get_enum(&num_settings(&[(".anti-hall/settings.json", "{\"devswarm\":{\"supervisorMode\":\"On\"}}")], &[]), e), "on");
    assert_eq!(get_enum(&num_settings(&[(".anti-hall/settings.json", "{\"devswarm\":{\"supervisorMode\":5}}")], &[]), e), "auto");
    assert_eq!(get_enum(&num_settings(&[], &[("CLAUDE_PLUGIN_OPTION_DEVSWARM_SUPERVISOR_MODE", "off")]), e), "off");
}
// ---- the Node-compatible lock file ---------------------------------------------------------------------------

mod nodelock_tests {
    use crate::checks::guardkit::nodelock::{Params, acquire};

    fn dir(tag: &str) -> String {
        let d = crate::testtmp::path(format!("ah-lock-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&d));
        std::fs::create_dir_all(&d).unwrap();
        d.to_string_lossy().to_string()
    }

    // the staleness limits are far above what a loaded CI runner can add between two calls (300 ms was crossed on one), and far
    // below the 10 s age the tests give a lock they want taken over
    fn quick() -> Params {
        Params { stale_ms: 5000, wait_ms: 40, step_ms: 5, reclaim_stale_ms: 5000, release_tries: 3, release_step_ms: 5, boot_slop_s: 5, steal_dead: false }
    }

    fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
    }

    #[test]
    fn a_lock_is_exclusive_until_released() {
        let d = dir("excl");
        let p = format!("{d}/x.lock");
        let a = acquire(&p, quick()).expect("first acquire");
        assert!(acquire(&p, quick()).is_none(), "a fresh lock is respected");
        assert!(a.release());
        assert!(!std::path::Path::new(&p).exists());
        let b = acquire(&p, quick()).expect("free again");
        assert!(b.release());
    }

    #[test]
    fn the_record_has_the_node_shape() {
        let d = dir("shape");
        let p = format!("{d}/x.lock");
        let a = acquire(&p, quick()).unwrap();
        let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(rec["pid"], std::process::id());
        assert!(rec["host"].is_string() && rec["ts"].is_u64() && rec["token"].as_str().unwrap().starts_with(&format!("{}:", std::process::id())));
        let txt = std::fs::read_to_string(&p).unwrap();
        let pos = |k: &str| txt.find(&format!("\"{k}\"")).unwrap();
        assert!(pos("pid") < pos("host") && pos("host") < pos("ts") && pos("ts") < pos("token"), "Node's key order: {txt}");
        a.release();
    }

    #[test]
    fn node_reads_the_engines_lock_as_a_live_local_holder() {
        let d = dir("interop");
        let p = format!("{d}/x.lock");
        let a = acquire(&p, quick()).unwrap();
        let root = crate::repo::root().join("..");
        let out = std::process::Command::new("node")
            .arg("-e")
            .arg("const L=require('./plugins/anti-hall-node/companion/lib/lock.js');const h=L.inspect(process.argv[1]);process.stdout.write(JSON.stringify({known:h.known,alive:h.alive,dead:h.dead,pid:h.pid,hasToken:typeof h.token==='string'}))")
            .arg(&p)
            .current_dir(root)
            .env("ANTIHALL_TEST_ISOLATION", "1")
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(v, serde_json::json!({"known": true, "alive": true, "dead": false, "pid": std::process::id(), "hasToken": true}));
        a.release();
    }

    #[test]
    fn refresh_restamps_our_own_record_and_reports_loss_and_blips() {
        use crate::checks::guardkit::nodelock::Refresh;
        let d = dir("refresh");
        let p = format!("{d}/x.lock");
        let a = acquire(&p, quick()).unwrap();
        let ts_of = |p: &str| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(p).unwrap()).unwrap()["ts"].as_u64().unwrap();
        let first = ts_of(&p);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(a.refresh(), Refresh::Ok);
        assert!(ts_of(&p) > first, "the time moved forward");
        let rec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(rec["token"].is_string() && rec["pid"] == std::process::id(), "the owner record is otherwise the same");
        assert!(!std::fs::read_dir(&d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains(".hb.")), "no temp file is left");
        // torn record: not proof of loss
        std::fs::write(&p, "{").unwrap();
        assert_eq!(a.refresh(), Refresh::Error);
        // another owner's record: definitive loss, and it is left alone
        std::fs::write(&p, format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"other\"}}", now())).unwrap();
        assert_eq!(a.refresh(), Refresh::Lost);
        assert!(std::fs::read_to_string(&p).unwrap().contains("\"other\""));
        // file gone: definitive loss
        std::fs::remove_file(&p).unwrap();
        assert_eq!(a.refresh(), Refresh::Lost);
    }

    #[test]
    fn the_ingest_rule_never_takes_a_live_holder_however_old_but_takes_a_dead_or_unknown_one() {
        use crate::checks::guardkit::nodelock::acquire_respecting_live;
        let d = dir("respect-live");
        let p = format!("{d}/x.lock");
        let host = {
            let mut b = [0u8; 256];
            // SAFETY: the buffer is valid for its length.
            unsafe { libc::gethostname(b.as_mut_ptr().cast(), b.len()) };
            String::from_utf8_lossy(&b[..b.iter().position(|x| *x == 0).unwrap_or(b.len())]).to_string()
        };
        // a live holder (this process) with a very old timestamp: the plain rule steals, the ingest rule respects
        let old = |pid: u32, token: &str| format!("{{\"pid\":{pid},\"host\":\"{host}\",\"ts\":{},\"token\":\"{token}\"}}", now() - 3_600_000);
        std::fs::write(&p, old(std::process::id(), "live-old")).unwrap();
        assert!(acquire_respecting_live(&p, quick()).is_none(), "a live consumer is never taken over");
        assert!(std::fs::read_to_string(&p).unwrap().contains("live-old"), "and its record is left alone");
        // a holder whose pid is dead is taken at once, even when its record is fresh
        let dead = {
            let mut c = std::process::Command::new("true").spawn().unwrap();
            c.wait().unwrap();
            c.id()
        };
        std::fs::write(&p, format!("{{\"pid\":{dead},\"host\":\"{host}\",\"ts\":{},\"token\":\"dead-fresh\"}}", now())).unwrap();
        let a = acquire_respecting_live(&p, quick()).expect("a dead holder is taken over at once");
        assert!(a.release());
        // an unknown holder (no pid) is taken once stale, not before
        std::fs::write(&p, format!("{{\"ts\":{},\"token\":\"unknown-fresh\"}}", now())).unwrap();
        assert!(acquire_respecting_live(&p, quick()).is_none());
        std::fs::write(&p, format!("{{\"ts\":{},\"token\":\"unknown-old\"}}", now() - 3_600_000)).unwrap();
        let b = acquire_respecting_live(&p, quick()).expect("a stale unknown holder is taken over");
        assert!(b.release());
    }

    #[test]
    fn a_stale_lock_is_taken_over_and_a_fresh_one_is_not() {
        let d = dir("stale");
        let p = format!("{d}/x.lock");
        std::fs::write(&p, format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"old\"}}", now() - 10_000)).unwrap();
        let a = acquire(&p, quick()).expect("a stale lock is stolen");
        assert!(a.release());
        std::fs::write(&p, format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"live\"}}", now())).unwrap();
        assert!(acquire(&p, quick()).is_none());
        assert!(std::fs::read_to_string(&p).unwrap().contains("\"live\""), "a respected lock is left alone");
    }

    #[test]
    fn a_dead_reclaimers_marker_is_taken_over_at_once_and_a_live_one_blocks_the_takeover() {
        let d = dir("side");
        let p = format!("{d}/x.lock");
        let stale = format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"old\"}}", now() - 10_000);
        std::fs::write(&p, &stale).unwrap();
        std::fs::write(format!("{p}.reclaim"), format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"m\"}}", now())).unwrap();
        assert!(acquire(&p, quick()).is_none(), "a fresh foreign takeover marker means busy: the lock is not stolen meanwhile");
        std::fs::write(format!("{p}.reclaim"), format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"m\"}}", now() - 10_000)).unwrap();
        assert!(acquire(&p, quick()).is_some(), "a stale marker is taken over");
    }

    #[test]
    fn release_leaves_a_lock_that_is_no_longer_ours() {
        let d = dir("foreign");
        let p = format!("{d}/x.lock");
        let a = acquire(&p, quick()).unwrap();
        std::fs::write(&p, format!("{{\"pid\":1,\"host\":\"h\",\"ts\":{},\"token\":\"someone-else\"}}", now())).unwrap();
        assert!(!a.release());
        assert!(std::fs::read_to_string(&p).unwrap().contains("someone-else"));
    }
}

#[test]
fn the_bounded_tail_reads_past_a_long_line_and_keeps_every_other_line_where_it_was() {
    use super::tail::{tail_lines, tail_lines_bounded};
    let h = home("tail-bounded");
    let p = format!("{h}/t.jsonl");
    let long = "z".repeat(5000);
    let body = format!("one\n{long}\n\nthree\u{e9}\nlast");
    std::fs::write(&p, &body).unwrap();
    // unbounded: exactly the lines of the file
    let (all, size) = tail_lines(&p, 1 << 20).unwrap();
    assert_eq!(all.collect::<Vec<_>>(), vec!["one".to_string(), long.clone(), String::new(), "three\u{e9}".into(), "last".into()]);
    assert_eq!(size, body.len() as u64);
    // bounded: the long line is an empty line in its place, counted
    let (mut b, _) = tail_lines_bounded(&p, 1 << 20, 1000).unwrap();
    let got: Vec<String> = b.by_ref().collect();
    assert_eq!(got, vec!["one".to_string(), String::new(), String::new(), "three\u{e9}".into(), "last".into()]);
    assert_eq!(b.skipped(), 1);
    // the piece a window starts inside is dropped and is not counted as a skipped line, however long it is
    std::fs::write(&p, format!("{long}\nab\ncd")).unwrap();
    let (mut cut, _) = tail_lines_bounded(&p, 5005, 1000).unwrap();
    assert_eq!(cut.by_ref().collect::<Vec<_>>(), vec!["ab".to_string(), "cd".into()]);
    assert_eq!(cut.skipped(), 0);
    // a window ending on a newline has the empty last element, bounded or not
    std::fs::write(&p, "a\nb\n").unwrap();
    let (b, _) = tail_lines_bounded(&p, 1 << 20, 1000).unwrap();
    assert_eq!(b.collect::<Vec<_>>(), vec!["a".to_string(), "b".into(), String::new()]);
    // bytes that are not UTF-8 are read lossily, as before
    std::fs::write(&p, b"ok\n\xff\xfe\n").unwrap();
    let (b, _) = tail_lines_bounded(&p, 1 << 20, 1000).unwrap();
    assert_eq!(b.collect::<Vec<_>>(), vec!["ok".to_string(), "\u{fffd}\u{fffd}".into(), String::new()]);
}
