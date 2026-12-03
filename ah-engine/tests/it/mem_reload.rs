//! Memory held across config reloads: a daemon that re-reads the plugin's defaults 50 times must not grow by a copy of the
//! whole defaults set per reload (root cause of the live footprint step at a defaults edit, 2026-10-15).
//!
//! One real daemon on a scratch HOME and a scratch copy of the plugin (never the installed one or the live engine).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml
use crate::common;

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

fn nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
}

fn cmd(root: &Path, state: &Path, plugin: &Path) -> Command {
    let mut c = Command::new(BIN);
    c.env("HOME", root.join("home")).env("AH_ENGINE_DIR", state).env("AH_ENGINE_PLUGIN_ROOT", plugin).env("AH_ENGINE_NOSPAWN", "1");
    c
}

/// Run a verb; a read-only one (`status`) is retried while the daemon is busy with a reload and the control client gives up on it.
fn run(root: &Path, state: &Path, plugin: &Path, args: &[&str]) -> (i32, String) {
    let tries = if args[0] == "status" { 20 } else { 1 };
    let mut last = (-1, String::new());
    for _ in 0..tries {
        let o = cmd(root, state, plugin).args(args).output().unwrap();
        last = (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned());
        if last.0 == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    last
}

#[derive(Clone, Copy)]
struct Held {
    leak: u64,
    heap: u64,
    frees_started: u64,
    frees_finished: u64,
}

impl Held {
    fn comparable(self, after: Self) -> bool {
        self.frees_finished == self.frees_started && self.frees_started == after.frees_finished && after.frees_finished == after.frees_started
    }
}

/// Bytes the `defaults_leak` holder reports and kilobytes of counted heap. The heap figure is the lowest of a few samples a moment
/// apart: a request in flight (this one included) and the interpreter's garbage move it by more than one reload keeps.
/// Keep the first completed-free count and last started-free count so a free during any sample invalidates the whole set.
fn held(root: &Path, state: &Path, plugin: &Path) -> Held {
    let (mut leak, mut heap) = (0, u64::MAX);
    let (mut frees_finished, mut frees_started) = (0, 0);
    for i in 0..5 {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(400));
        }
        let (code, out) = run(root, state, plugin, &["status", "--memory", "--json"]);
        assert_eq!(code, 0, "status --memory: {out}");
        let v: Value = serde_json::from_str(&out).unwrap();
        let m = &v["memory"];
        leak = m["budgets"]["holders"].as_array().unwrap().iter().find(|h| h["name"] == "defaults_leak").unwrap()["bytes"].as_u64().unwrap();
        heap = heap.min(m["heap_live_kb"].as_u64().unwrap());
        if i == 0 {
            frees_finished = m["script_idle_frees_finished"].as_u64().unwrap();
        }
        frees_started = m["script_idle_frees_started"].as_u64().unwrap();
    }
    Held { leak, heap, frees_started, frees_finished }
}

/// Discard a window crossing an idle free and take one full replacement window. Both windows retain the original reload
/// count and caps. A second invalid window fails explicitly, so reclamation can never turn an unmeasured leak into a pass.
fn reload_growth(reloads: u64, mut window: impl FnMut() -> (Held, Held)) -> (u64, u64) {
    let (mut before, mut after) = window();
    if !before.comparable(after) {
        eprintln!("reload measurement crossed an interpreter idle free; measuring a full replacement window");
        (before, after) = window();
    }
    assert!(before.comparable(after), "both reload measurement windows crossed interpreter idle frees");
    ((after.leak - before.leak) / reloads, after.heap.saturating_sub(before.heap) / reloads)
}

fn assert_heap_growth(heap_per: u64, heap_cap: u64) {
    assert!(heap_per <= heap_cap, "the counted heap grew {heap_per} KB per reload (cap {heap_cap})");
}

#[test]
fn a_seeded_leak_is_detected_when_idle_free_masks_the_first_window() {
    let b: toml::Table = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/budgets.toml")).unwrap().parse().unwrap();
    let reloads = b["mem_reload"]["reloads"].as_integer().unwrap() as u64;
    let cap = b["mem_reload"]["heap_kb_per_reload"].as_integer().unwrap() as u64;
    let seeded_kb_per_reload = 10;
    let sample = |heap, frees| Held { leak: 0, heap, frees_started: frees, frees_finished: frees };
    let initial_heap = 6600;
    let growth = seeded_kb_per_reload * reloads;
    let mut windows = [(sample(initial_heap, 0), sample(growth, 1)), (sample(growth, 1), sample(growth * 2, 1))].into_iter();
    let (_, heap_per) = reload_growth(reloads, || windows.next().expect("only a full replacement window is allowed"));
    assert_eq!(heap_per, seeded_kb_per_reload, "the 6.6 MB reclaim must not erase the seeded leak");
    assert!(std::panic::catch_unwind(|| assert_heap_growth(heap_per, cap)).is_err(), "the original heap cap must reject the seeded leak after idle-free");
    assert!(windows.next().is_none(), "the measurement must replace the invalid full window");
}

#[test]
fn an_idle_free_overlapping_a_sample_invalidates_the_window() {
    let before = Held { leak: 0, heap: 6600, frees_started: 0, frees_finished: 0 };
    let during = Held { heap: 500, frees_started: 2, frees_finished: 0, ..before };
    assert!(!before.comparable(during), "two concurrent idle frees must invalidate a sample too");
    assert!(!during.comparable(Held { frees_finished: 2, ..during }), "a free that finishes during sampling invalidates the baseline");
}

#[test]
#[should_panic(expected = "both reload measurement windows crossed interpreter idle frees")]
fn two_invalid_windows_cannot_pass_the_reload_measurement() {
    let before = Held { leak: 0, heap: 6600, frees_started: 0, frees_finished: 0 };
    let after = Held { heap: 500, frees_started: 1, frees_finished: 1, ..before };
    reload_growth(50, || (before, after));
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(180) {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}");
}

fn version(root: &Path, state: &Path, plugin: &Path) -> u64 {
    let (_, out) = run(root, state, plugin, &["status", "--json"]);
    serde_json::from_str::<Value>(&out).ok().and_then(|v| v["config"]["version"].as_u64()).unwrap_or(0)
}

/// Edit the defaults, ask the daemon to re-read (its own watcher may get there first) and wait until the config version says it
/// did. A debug build can take longer to reload than the control client waits for a reply (the reload still completes), so the
/// reply is not what is checked.
fn edited_and_reloaded(root: &Path, state: &Path, plugin: &Path, v: u64, seed: bool) {
    let before = version(root, state, plugin);
    edit(plugin, v, seed);
    run(root, state, plugin, &["ctl", "reload"]);
    wait_for("the reload to be applied", || version(root, state, plugin) > before);
}

/// Set `script.gc_every_calls` to `v` in the scratch plugin's editable defaults (an edit that changes exactly one entry).
fn edit(plugin: &Path, v: u64, seed: bool) {
    let f = plugin.join("engine/defaults/script.toml");
    let text = std::fs::read_to_string(&f).unwrap();
    let mut out = String::new();
    let mut section = "";
    for line in text.lines() {
        if line.starts_with('[') {
            section = line;
        }
        if seed && section == "[script.gc_every_calls]" && line.starts_with("doc = ") {
            // Each distinct doc string is interned for the life of the daemon by defaults::load.
            out.push_str(&format!("doc = \"{v:0>width$}\"\n", width = SEED_BYTES));
        } else if seed && section == "[script.idle_free_ms]" && line.starts_with("value = ") {
            // Expire prewarmed workers only after the baseline was sampled.
            out.push_str("value = 1\n");
        } else if section == "[script.gc_every_calls]" && line.starts_with("value = ") {
            out.push_str(&format!("value = {v}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    std::fs::write(f, out).unwrap();
}

// The heap cap (8 KB per reload) is a release-build figure: measured on 88db1bd6 at load ~23, a debug build grows 32-33 KB per
// reload (the memory branch's own tip too, so not a merge effect) and a release build 2 KB. Run it with `cargo test --release`.
#[test]
#[cfg_attr(debug_assertions, ignore = "the heap cap is a release-build figure; run with --release")]
fn fifty_defaults_reloads_do_not_keep_a_copy_of_the_defaults_each() {
    measure_daemon(false);
}

const SEED_BYTES: usize = 10 * 1024;

#[test]
#[cfg_attr(debug_assertions, ignore = "the heap cap is a release-build figure; run with --release")]
fn real_idle_free_cannot_hide_a_seeded_reload_leak() {
    measure_daemon(true);
}

fn measure_daemon(seed: bool) {
    let b: toml::Table = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/budgets.toml")).unwrap().parse().unwrap();
    let b = &b["mem_reload"];
    let n = |k: &str| b[k].as_integer().unwrap() as u64;
    let (reloads, warmup, leak_cap, heap_cap) = (n("reloads"), n("warmup"), n("leak_bytes_per_reload"), n("heap_kb_per_reload"));

    let root = common::TempDir::at(common::testtmp::path(format!("ah-mem-reload-{}-{}", std::process::id(), nanos())));
    let state: PathBuf = root.join("state");
    std::fs::create_dir_all(root.join("home")).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let plugin = root.join("plugin");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall");
    let cp = Command::new("cp").arg("-R").arg(&src).arg(&plugin).status().unwrap();
    assert!(cp.success(), "copy the plugin");
    // a debug build on a loaded machine can take longer than the shipped control deadline (1.5 s) to answer during a reload
    let engine_toml = plugin.join("engine/defaults/engine.toml");
    let text = std::fs::read_to_string(&engine_toml).unwrap();
    let (head, tail) = text.split_once("[client.ctl_timeout_ms]").unwrap();
    let tail = tail.replacen("value = 1500", "value = 60000", 1);
    std::fs::write(&engine_toml, format!("{head}[client.ctl_timeout_ms]{tail}")).unwrap();

    // the allocator tuning the client hands a daemon it spawns (`daemon.malloc_conf`), read from the plugin copy like the client does
    let shipped: toml::Table = std::fs::read_to_string(plugin.join("engine/defaults/engine.toml")).unwrap().parse().unwrap();
    let conf = shipped["daemon"]["malloc_conf"]["value"].as_str().unwrap().to_string();
    // The state config, set by TOML key. A debug build on a loaded machine must not be killed by the stall and stuck watchdogs while
    // it reloads. `schedule.procwatch_ms = 0` switches off the process-watch job (#1137): its first run, 30 s after start, allocates
    // 1.7 MB the daemon holds from then on, which a run that crosses that mark reads as 34 KB per reload. It has nothing to do with
    // reloads. The interpreter's idle free (`script.idle_free_ms`) stays on. A window crossing a free is replaced in full so
    // the reclaimed interpreter heap cannot cancel out a reload leak.
    let overrides = [("daemon", "stall_ms", 600_000), ("daemon", "stuck_ms", 600_000), ("schedule", "procwatch_ms", 0)];
    let mut cfg = String::new();
    for sec in ["daemon", "schedule"] {
        cfg.push_str(&format!("[{sec}]\n"));
        for (_, key, val) in overrides.iter().filter(|o| o.0 == sec) {
            cfg.push_str(&format!("{key} = {val}\n"));
        }
    }
    cfg.parse::<toml::Table>().expect("the state config is valid TOML");
    std::fs::write(state.join("config.toml"), cfg).unwrap();
    let mut child = crate::common::Daemon::new(
        cmd(&root, &state, &plugin)
            .env("_RJEM_MALLOC_CONF", conf)
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    struct Stop<'a>(&'a Path, &'a mut std::process::Child);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            common::stop_child(&ah_engine::paths::socket_in(self.0), self.1);
        }
    }
    let _stop = Stop(&state, &mut child);
    wait_for("daemon ping", || run(&root, &state, &plugin, &["ctl", "ping"]).0 == 0);

    let mut v = 2000;
    // Start the seeded baseline while the prewarmed pools are still live.
    let warmup = if seed { 0 } else { warmup };
    for _ in 0..warmup {
        v += 1;
        edited_and_reloaded(&root, &state, &plugin, v, false);
    }
    let mut windows = 0;
    let (leak_per, heap_per) = reload_growth(reloads, || {
        windows += 1;
        let before = held(&root, &state, &plugin);
        for _ in 0..reloads {
            v += 1;
            edited_and_reloaded(&root, &state, &plugin, v, seed);
        }
        (before, held(&root, &state, &plugin))
    });
    eprintln!("RELOAD x{reloads}: defaults_leak +{leak_per} B/reload (cap {leak_cap}), counted heap +{heap_per} KB/reload (cap {heap_cap})");
    if seed {
        assert_eq!(windows, 2, "a real worker idle free must invalidate the first window");
        assert!(leak_per >= SEED_BYTES as u64, "the replacement window must retain every seeded string");
        assert!(std::panic::catch_unwind(|| assert_heap_growth(heap_per, heap_cap)).is_err(), "the heap cap must reject the real seeded leak");
        return;
    }
    assert!(leak_per <= leak_cap, "defaults_leak grew {leak_per} B per reload (cap {leak_cap}): each reload keeps more than what the edit changed");
    assert_heap_growth(heap_per, heap_cap);
}
