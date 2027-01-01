//! Process-watch tests: classification, the safety rules, kill and race handling, report mode, the resource watch, the disk watch
//! and the advisory, on a fake host (fixtures shaped like both Linux and macOS data); plus a real run on this machine against
//! dummy processes in a scratch HOME. The live engine's own processes are never in the candidate set of a real run.

use ah_engine::checks::Verdict;
use ah_engine::checks::git::util::Settings;
use ah_engine::procid::Probe;
use ah_engine::procwatch::disk::{self, Floors, Level};
use ah_engine::procwatch::host::{self, Host, MemInfo, Pressure, ProcRow, RealHost, Space, ThreadRow};
use ah_engine::procwatch::orphan::{self, Cfg};
use ah_engine::procwatch::resource::{self, Limits};
use ah_engine::procwatch::{Sweep, run_with, threads};
use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const DAY: u64 = 86_400;
const NOW: u64 = 1_800_000_000;

/// A scripted machine.
#[derive(Default)]
struct Fake {
    rows: Vec<ProcRow>,
    envs: HashMap<u32, Vec<(String, String)>>,
    signals: Vec<(u32, bool)>,
    /// A pid that disappears at its first signal (a race: it exits during the sweep).
    exits_on_signal: HashSet<u32>,
    /// A pid that is gone before the sweep reaches it.
    gone_before: HashSet<u32>,
    renices: Vec<(u32, i32)>,
    cwds: HashMap<u32, PathBuf>,
    mem: Option<MemInfo>,
    spaces: HashMap<PathBuf, Space>,
    any_space: Option<Space>,
    sleeps: Vec<u64>,
    /// Thread count per pid (4 when not given).
    threads: HashMap<u32, u32>,
    /// A pid taken by another process after it was judged: a new start time.
    recycled: HashSet<u32>,
    /// A pid that runs another program after it was judged: same start time, new command.
    execs: HashSet<u32>,
    fresh_reads: HashMap<u32, u32>,
    /// As `recycled` and `execs`, but from the first signal on.
    recycled_on_signal: HashSet<u32>,
    execs_on_signal: HashSet<u32>,
}

impl Host for Fake {
    fn now_s(&self) -> u64 {
        NOW
    }
    fn procs(&mut self) -> Vec<ProcRow> {
        self.rows.clone()
    }
    fn proc_row(&mut self, pid: u32) -> Option<ProcRow> {
        if self.gone_before.contains(&pid) {
            return None;
        }
        self.rows.iter().find(|r| r.pid == pid).cloned()
    }
    fn environ(&mut self, pid: u32) -> Option<Vec<(String, String)>> {
        self.envs.get(&pid).cloned()
    }
    fn cwd(&mut self, pid: u32) -> Option<PathBuf> {
        self.cwds.get(&pid).cloned()
    }
    fn thread_rows(&mut self) -> Vec<ThreadRow> {
        self.rows.iter().map(|r| ThreadRow { pid: r.pid, ppid: r.ppid, start_s: r.start_s, threads: Some(*self.threads.get(&r.pid).unwrap_or(&4)) }).collect()
    }
    fn thread_row(&mut self, pid: u32) -> Option<ThreadRow> {
        let recycled = self.recycled.contains(&pid) || (self.recycled_on_signal.contains(&pid) && self.signals.contains(&(pid, false)));
        self.thread_rows().into_iter().find(|r| r.pid == pid).map(|r| ThreadRow { start_s: r.start_s + u64::from(recycled), ..r })
    }
    fn fresh_row(&mut self, pid: u32) -> Option<ProcRow> {
        let n = self.fresh_reads.entry(pid).or_default();
        *n += 1;
        let changed = (*n > 1 && self.execs.contains(&pid)) || (self.execs_on_signal.contains(&pid) && self.signals.contains(&(pid, false)));
        self.proc_row(pid).map(|r| if changed { ProcRow { cmd: "/bin/other".to_string(), ..r } } else { r })
    }
    fn probe(&mut self, pid: u32) -> Option<Probe> {
        let argv = self.proc_row(pid)?.cmd.split_whitespace().map(str::to_string).collect();
        Some(Probe { argv, ..Probe::default() })
    }
    fn mem(&mut self) -> MemInfo {
        self.mem.unwrap_or(MemInfo { swap_used: 0, pressure: Pressure::Unknown, ram_total: 0, ram_free: 0 })
    }
    fn space(&self, path: &Path) -> Option<Space> {
        self.spaces.get(path).copied().or(self.any_space)
    }
    fn signal(&mut self, pid: u32, forced: bool) -> bool {
        self.signals.push((pid, forced));
        if self.exits_on_signal.contains(&pid) {
            self.rows.retain(|r| r.pid != pid);
            return !forced;
        }
        true
    }
    fn renice(&mut self, pid: u32, nice: i32) -> bool {
        self.renices.push((pid, nice));
        true
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.sleeps.push(ms);
    }
}

fn row(pid: u32, ppid: u32, age: u64, cmd: &str) -> ProcRow {
    ProcRow { pid, ppid, start_s: NOW - age, cpu_pct: 0.0, mem_bytes: 50 << 20, cmd: cmd.to_string() }
}

fn marked(owner: u32) -> Vec<(String, String)> {
    vec![
        ("PATH".into(), "/usr/bin".into()),
        ("CLAUDECODE".into(), "1".into()),
        ("CLAUDE_PID".into(), owner.to_string()),
        ("CLAUDE_CODE_SESSION_ID".into(), "sess-1".into()),
    ]
}

fn scratch(tag: &str) -> PathBuf {
    ah_engine::testkit::isolate(); // a unit test of the old crate was isolated by cfg(test); this process says so at run time
    ah_engine::init(); // every sweep test resolves its switches through the `settings` registry slot
    let d = crate::common::testtmp::path(format!("ah-procwatch-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok(); // harmless: the scratch dir of this test process
    std::fs::create_dir_all(&d).expect("scratch dir");
    d
}

fn settings_for(home: &Path) -> Settings {
    ah_engine::testkit::isolate();
    ah_engine::init(); // the switch accessors resolve through the `settings` registry slot
    Settings::from_env(&RequestEnv::from_pairs([("HOME", home.to_string_lossy().to_string())]))
}

fn cfg_default(home: &Path) -> Cfg {
    Cfg::load(&settings_for(home)).expect("the shipped configuration compiles")
}

fn write_settings(home: &Path, v: Value) {
    std::fs::create_dir_all(home.join(".anti-hall")).expect("settings dir");
    std::fs::write(home.join(".anti-hall/settings.json"), v.to_string()).expect("settings file");
}

/// A dev server left behind: marked, owner 4_000_000 (no such pid), reparented to init, old.
fn orphan_fixture() -> Fake {
    let mut f = Fake {
        rows: vec![
            row(1, 0, 10 * DAY, "/sbin/launchd"),
            row(500, 1, 5 * DAY, "/Users/u/.local/bin/claude --resume"),
            row(900, 1, 5 * DAY, "node /work/app/node_modules/.bin/vite --port 5173"),
            row(901, 900, 5 * DAY, "node /work/app/esbuild --service"),
        ],
        ..Fake::default()
    };
    f.envs.insert(900, marked(4_000_000));
    f
}

fn classify_with(f: &mut Fake, home: &Path) -> Vec<orphan::Finding> {
    let cfg = cfg_default(home);
    let rows = f.rows.clone();
    orphan::classify(f, &rows, &cfg, &HashSet::new())
}

// ---------------------------------------------------------------------------------------------------------------------
// classification and the safety rules
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn a_marked_reparented_process_with_a_dead_owner_is_a_candidate_with_its_children() {
    let h = scratch("classify");
    let mut f = orphan_fixture();
    let found = classify_with(&mut f, &h);
    assert_eq!(
        found.iter().map(|x| (x.pid, x.class.as_str(), x.reason.as_str())).collect::<Vec<_>>(),
        vec![(900, "dev_server", "owner_gone"), (901, "dev_server", "child_of:900")]
    );
    assert!(found.iter().all(|x| x.mode == orphan::Mode::Report), "every class ships in report mode");
    assert_eq!(found[0].session_id, "sess-1");
}

#[test]
fn a_process_of_a_live_session_is_never_a_candidate() {
    let h = scratch("live");
    // the owner named by the environment is a live Claude session that started before it
    let mut f = orphan_fixture();
    f.envs.insert(900, marked(500));
    assert!(classify_with(&mut f, &h).is_empty(), "live owner");
    // reparented to init but a Claude session is not an ancestor and the owner is gone: that IS an orphan; with a live ancestor it is not
    let mut g = orphan_fixture();
    g.rows[2].ppid = 500;
    g.rows[3].ppid = 900;
    assert!(classify_with(&mut g, &h).is_empty(), "child of a live session is not a root candidate");
}

#[test]
fn a_recycled_owner_pid_counts_as_gone_but_a_later_started_session_does_not_resurrect_it() {
    let h = scratch("recycled");
    let mut f = orphan_fixture();
    // the owner pid now belongs to an unrelated program
    f.rows.push(row(4242, 1, 100, "/usr/sbin/cupsd"));
    f.envs.insert(900, marked(4242));
    assert_eq!(classify_with(&mut f, &h).len(), 2, "pid reused by a non-session command: owner gone");
    // the owner pid is a session command but it started AFTER the candidate: also a reuse
    let mut g = orphan_fixture();
    g.rows.push(row(4243, 1, 10, "/Users/u/.local/bin/claude"));
    g.envs.insert(900, marked(4243));
    assert_eq!(classify_with(&mut g, &h).len(), 2);
}

#[test]
fn unmarked_young_unreadable_and_protected_processes_are_never_candidates() {
    let h = scratch("negatives");
    let mut f = orphan_fixture();
    f.envs.insert(900, vec![("PATH".into(), "/usr/bin".into())]); // no CLAUDECODE
    assert!(classify_with(&mut f, &h).is_empty(), "no marker");
    let mut f = orphan_fixture();
    f.envs.remove(&900); // a protected system binary: the system will not show its environment
    assert!(classify_with(&mut f, &h).is_empty(), "environment unreadable");
    let mut f = orphan_fixture();
    f.rows[2].start_s = NOW - 60; // younger than the class minimum
    assert!(classify_with(&mut f, &h).is_empty(), "too young");
    // the plugin's own engine daemon: marked, reparented, old, owner gone, matches the catch-all class
    let mut f = orphan_fixture();
    f.rows.push(row(950, 1, 5 * DAY, "/Users/u/.anti-hall/ah-engine/bin/ah-engine serve"));
    f.rows.push(row(952, 1, 5 * DAY, "/Users/u/.anti-hall/ah-engine-live/bundle/ah-engine serve"));
    f.envs.insert(952, marked(4_000_000));
    f.envs.insert(950, marked(4_000_000));
    f.rows.push(row(951, 1, 5 * DAY, "/Users/u/.claude/plugins/marketplaces/anti-hall/plugins/anti-hall-node/companion/ingest.js"));
    f.envs.insert(951, marked(4_000_000));
    let found = classify_with(&mut f, &h);
    assert!(found.iter().all(|x| x.pid != 950 && x.pid != 951 && x.pid != 952), "the live engine and the plugin's companions are protected");
    // the engine's own pid and its ancestors
    let cfg = cfg_default(&h);
    let rows = f.rows.clone();
    let own: HashSet<u32> = [900].into_iter().collect();
    assert!(orphan::classify(&mut f, &rows, &cfg, &own).iter().all(|x| x.pid != 900));
}

#[test]
fn a_system_process_without_the_marker_is_untouched_even_in_kill_mode() {
    let h = scratch("system");
    write_settings(&h, json!({"procwatch": {"otherMode": "kill", "devServerMode": "kill"}}));
    let mut f = orphan_fixture();
    f.rows.push(row(300, 1, 20 * DAY, "/usr/libexec/airportd"));
    f.envs.insert(300, vec![("PATH".into(), "/usr/bin".into())]);
    let mut sw = Sweep::default();
    run_with(&mut f, &mut sw, &h.join("state"), &h.to_string_lossy(), &|_, _, _| {}).expect("sweep");
    assert!(f.signals.iter().all(|(p, _)| *p != 300 && *p != 1 && *p != 500));
}

// ---------------------------------------------------------------------------------------------------------------------
// the sweep: report mode, kill mode, races, report file, telemetry
// ---------------------------------------------------------------------------------------------------------------------

fn sweep_once(f: &mut Fake, home: &Path) -> (Value, Vec<(String, String, String)>) {
    let recs = std::cell::RefCell::new(Vec::new());
    let mut sw = Sweep::default();
    let state = home.join("state");
    run_with(f, &mut sw, &state, &home.to_string_lossy(), &|k, c, r| recs.borrow_mut().push((k.into(), c.into(), r.into()))).expect("sweep");
    let report: Value = serde_json::from_str(&std::fs::read_to_string(state.join("procwatch-report.json")).expect("report")).expect("json");
    (report, recs.into_inner())
}

#[test]
fn report_mode_kills_nothing_and_records_every_candidate() {
    let h = scratch("report");
    let mut f = orphan_fixture();
    let (report, recs) = sweep_once(&mut f, &h);
    assert!(f.signals.is_empty(), "nothing is signalled in report mode");
    assert_eq!(report["orphans"]["count"], 2);
    assert_eq!(report["orphans"]["listed"][0]["pid"], 900);
    assert_eq!(report["modes"]["dev_server"], "report");
    assert_eq!(recs.iter().filter(|r| r.0 == "orphan_candidate").count(), 2, "one telemetry record per candidate");
    assert!(recs.iter().all(|r| r.0 != "orphan_kill"));
}

#[test]
fn kill_mode_terminates_then_kills_one_pid_at_a_time_after_a_fresh_recheck() {
    let h = scratch("kill");
    write_settings(&h, json!({"procwatch": {"devServerMode": "kill"}}));
    let mut f = orphan_fixture();
    let (report, recs) = sweep_once(&mut f, &h);
    // 900 then its child 901, each: polite, grace, forced (the dummy ignores the polite signal)
    assert_eq!(f.signals, vec![(900, false), (900, true), (901, false), (901, true)]);
    assert_eq!(f.sleeps, vec![2000, 2000], "the grace period comes from the configuration");
    assert_eq!(recs.iter().filter(|r| r.0 == "orphan_kill").count(), 2);
    assert_eq!(report["kills"][0]["outcome"], "kill");
}

#[test]
fn a_process_that_exits_during_the_sweep_is_not_force_killed_and_a_vanished_one_is_not_signalled() {
    let h = scratch("race");
    write_settings(&h, json!({"procwatch": {"devServerMode": "kill"}}));
    let mut f = orphan_fixture();
    f.exits_on_signal.insert(900); // exits on the polite signal
    f.gone_before.insert(901); // gone before the sweep reaches it
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(f.signals, vec![(900, false)], "no forced signal to a process that already ended, no signal to a vanished one");
    assert_eq!(report["kills"][0]["outcome"], "term");
    assert_eq!(report["kills"][1]["outcome"], "gone");
}

#[test]
fn a_recycled_pid_is_never_signalled() {
    let h = scratch("recycle-race");
    write_settings(&h, json!({"procwatch": {"devServerMode": "kill"}}));
    let mut f = orphan_fixture();
    let cfg = cfg_default(&h);
    let rows = f.rows.clone();
    let found = orphan::classify(&mut f, &rows, &cfg, &HashSet::new());
    // between the scan and the stop, the pid now belongs to another program
    f.rows[2].cmd = "/usr/bin/vim notes.txt".into();
    assert_eq!(orphan::reap(&mut f, &found[0], 10), orphan::Outcome::Gone);
    assert!(f.signals.is_empty());
}

#[test]
fn the_kill_cap_bounds_one_sweep() {
    let h = scratch("cap");
    write_settings(&h, json!({"procwatch": {"otherMode": "kill"}}));
    let mut f = Fake::default();
    f.rows.push(row(1, 0, 10 * DAY, "/sbin/launchd"));
    for p in 0..20u32 {
        f.rows.push(row(2000 + p, 1, 5 * DAY, "/opt/thing --serve"));
        f.envs.insert(2000 + p, marked(4_000_000));
    }
    sweep_once(&mut f, &h);
    let polite = f.signals.iter().filter(|(_, forced)| !forced).count();
    assert_eq!(polite as u64, ah_engine::defaults::num("procwatch.max_kills_per_run"));
}

#[test]
fn the_master_switch_turns_the_whole_sweep_off() {
    let h = scratch("off");
    write_settings(&h, json!({"procwatch": {"enabled": false, "devServerMode": "kill"}}));
    let mut f = orphan_fixture();
    let mut sw = Sweep::default();
    assert_eq!(run_with(&mut f, &mut sw, &h.join("state"), &h.to_string_lossy(), &|_, _, _| {}).expect("sweep"), "off");
    assert!(f.signals.is_empty() && !h.join("state/procwatch-report.json").exists());
}

// ---------------------------------------------------------------------------------------------------------------------
// the resource watch
// ---------------------------------------------------------------------------------------------------------------------

fn session_tree(burner_cpu: f32, burner_mem_mb: u64) -> Vec<ProcRow> {
    let mut burner = row(701, 700, 600, "/usr/bin/python3 burn.py");
    burner.cpu_pct = burner_cpu;
    burner.mem_bytes = burner_mem_mb << 20;
    let mut idle = row(702, 700, 600, "/usr/bin/tail -f log");
    idle.cpu_pct = 0.1;
    vec![row(1, 0, DAY, "/sbin/launchd"), row(500, 1, DAY, "/Users/u/.local/bin/claude"), row(700, 500, 900, "/bin/zsh -c run"), burner, idle]
}

fn run_samples(rows_for: impl Fn(u64) -> Vec<ProcRow>, steps: u64, st: &Settings, mem: MemInfo) -> Vec<(u64, Vec<resource::Warn>)> {
    let cfg = Cfg::load(st).expect("cfg");
    let lim = Limits::load(st);
    let mut state = resource::State::default();
    (0..steps).map(|i| (i, state.sample(&rows_for(i), &mem, &cfg, &lim, NOW + i * 30))).collect()
}

fn quiet() -> MemInfo {
    MemInfo { swap_used: 0, pressure: Pressure::Unknown, ram_total: 0, ram_free: 0 }
}

#[test]
fn a_cpu_burner_in_a_live_session_warns_once_after_the_window_and_an_idle_process_never() {
    let h = scratch("cpu");
    let st = settings_for(&h);
    let out = run_samples(|_| session_tree(100.0, 20), 12, &st, quiet());
    let firsts: Vec<(u64, &str, u32)> = out.iter().flat_map(|(i, w)| w.iter().map(move |x| (*i, x.kind, x.pid))).collect();
    // sample 0 is the unreadable first reading; 120 s at 30 s needs samples 1..=5 (span 120 >= 75% of the window)
    assert_eq!(firsts.len(), 1, "cooldown holds: one warning in 6 minutes, got {firsts:?}");
    assert_eq!(firsts[0].1, "cpu");
    assert_eq!(firsts[0].2, 701);
    assert!(firsts[0].0 >= 3 && firsts[0].0 <= 5, "not before the window is covered: {firsts:?}");
    assert!(out.iter().all(|(_, w)| w.iter().all(|x| x.pid != 702)), "an idle process never warns");
    let w = &out.iter().find(|(_, w)| !w.is_empty()).expect("a warning").1[0];
    assert_eq!(w.session_pid, 500);
    assert!(resource::line(w).contains("python3") && resource::line(w).contains("100%"));
}

#[test]
fn a_short_spike_is_not_sustained_and_the_first_reading_is_ignored() {
    let h = scratch("spike");
    let st = settings_for(&h);
    // only one hot sample in the middle
    let out = run_samples(|i| session_tree(if i == 3 { 100.0 } else { 1.0 }, 20), 10, &st, quiet());
    assert!(out.iter().all(|(_, w)| w.is_empty()));
    // hot only on the very first reading of the process: ignored (a rate needs two samples)
    let out = run_samples(|i| session_tree(if i == 0 { 400.0 } else { 1.0 }, 20), 6, &st, quiet());
    assert!(out.iter().all(|(_, w)| w.is_empty()));
}

#[test]
fn a_memory_hog_warns_at_once_and_the_cooldown_holds() {
    let h = scratch("mem");
    let st = settings_for(&h);
    let out = run_samples(|_| session_tree(1.0, 6000), 10, &st, quiet());
    let n: Vec<u64> = out.iter().filter(|(_, w)| !w.is_empty()).map(|(i, _)| *i).collect();
    assert_eq!(n, vec![0], "warned on the first sample, then held by the cooldown for 15 minutes");
    assert_eq!(out[0].1[0].kind, "memory");
    assert!(resource::line(&out[0].1[0]).contains("5859 MB") || resource::line(&out[0].1[0]).contains("MB memory"));
}

#[test]
fn processes_outside_a_live_session_are_not_measured() {
    let h = scratch("outside");
    let st = settings_for(&h);
    let mut rows = session_tree(100.0, 9000);
    for r in &mut rows {
        if r.pid == 700 {
            r.ppid = 1; // the shell is no longer under a Claude session
        }
    }
    let out = run_samples(|_| rows.clone(), 8, &st, quiet());
    assert!(out.iter().all(|(_, w)| w.is_empty()));
}

#[test]
fn swap_and_pressure_warn_for_both_platform_shapes() {
    let h = scratch("system-mem");
    let st = settings_for(&h);
    let mac = MemInfo { swap_used: 10 << 30, pressure: Pressure::MacLevel(4), ram_total: 0, ram_free: 0 };
    let linux = MemInfo { swap_used: 1 << 30, pressure: Pressure::Psi(55.0), ram_total: 0, ram_free: 0 };
    let m = run_samples(|_| session_tree(1.0, 20), 1, &st, mac);
    assert_eq!(m[0].1.iter().map(|w| w.kind).collect::<Vec<_>>(), vec!["swap", "pressure"]);
    let l = run_samples(|_| session_tree(1.0, 20), 1, &st, linux);
    assert_eq!(l[0].1.iter().map(|w| w.kind).collect::<Vec<_>>(), vec!["pressure"], "1 GB of swap is under the threshold");
    assert!(resource::line(&l[0].1[0]).contains("PSI 55%"));
    let calm = MemInfo { swap_used: 0, pressure: Pressure::MacLevel(1), ram_total: 0, ram_free: 0 };
    assert!(run_samples(|_| session_tree(1.0, 20), 1, &st, calm)[0].1.is_empty());
}

/// #900: the pressure line must name the kernel signal and carry the swap in use, so "pressure level 2" beside 55% free RAM does not read
/// as a contradiction; the warning is counted by signal.
#[test]
fn the_pressure_line_names_the_signal_and_carries_the_swap_in_use() {
    let h = scratch("pressure-signal");
    let st = settings_for(&h);
    let gb = 1u64 << 30;
    ah_engine::metrics::reset_this_thread(); // this thread's own bumps: the process-wide table is shared by parallel tests
    // the field report: kernel level 2 (warn) with 55% of RAM free and 9.6 GB of swap in use
    let m = MemInfo { swap_used: 9 * gb + gb / 2, pressure: Pressure::MacLevel(2), ram_total: 64 * gb, ram_free: 35 * gb };
    let out = run_samples(|_| session_tree(1.0, 20), 1, &st, m);
    let w = out[0].1.iter().find(|w| w.kind == "pressure").expect("level 2 warns");
    let line = resource::line(w);
    assert!(line.contains("kern.memorystatus_vm_pressure_level"), "the signal is named: {line}");
    assert!(line.contains("swap in use 9728 MB"), "the swap in use is printed: {line}");
    assert!(line.contains("free RAM"), "{line}");
    assert_eq!(
        ah_engine::metrics::bumped_on_this_thread("resource_watch_pressure_warned", &[("signal", ah_engine::defaults::text("resource_watch.signal_mac"))]),
        1
    );
    let l = MemInfo { swap_used: 1 << 30, pressure: Pressure::Psi(55.0), ram_total: 0, ram_free: 0 };
    let out = run_samples(|_| session_tree(1.0, 20), 1, &st, l);
    assert!(resource::line(&out[0].1[0]).contains("some avg10"), "{}", resource::line(&out[0].1[0]));
}

#[test]
fn swap_alone_is_not_an_alarm_when_free_ram_is_healthy_and_the_figure_is_printed() {
    let h = scratch("swap-free-ram");
    let st = settings_for(&h);
    let gb = 1u64 << 30;
    // the field report: 64 GB machine, 9.5 GB swap, 75% of RAM free
    let healthy = MemInfo { swap_used: 9 * gb + gb / 2, pressure: Pressure::MacLevel(1), ram_total: 64 * gb, ram_free: 48 * gb };
    assert!(run_samples(|_| session_tree(1.0, 20), 1, &st, healthy)[0].1.is_empty(), "swap beside plenty of free RAM stays silent");
    // the same swap with RAM nearly used up still warns, and the text carries the free-RAM figure
    let short = MemInfo { ram_free: 3 * gb, ..healthy };
    let w = run_samples(|_| session_tree(1.0, 20), 1, &st, short);
    assert_eq!(w[0].1.iter().map(|w| w.kind).collect::<Vec<_>>(), vec!["swap"]);
    assert!(resource::line(&w[0].1[0]).contains("free RAM 3072 MB of 65536 MB (4%)"), "{}", resource::line(&w[0].1[0]));
    // RAM not known: swap alone decides, as before
    let unknown = MemInfo { ram_total: 0, ram_free: 0, ..healthy };
    assert_eq!(run_samples(|_| session_tree(1.0, 20), 1, &st, unknown)[0].1.len(), 1);
    // the owner can turn the free-RAM test off (0 = swap alone decides)
    write_settings(&h, json!({"resourceWatch": {"freeRamOkPercent": 0}}));
    let st0 = settings_for(&h);
    assert_eq!(run_samples(|_| session_tree(1.0, 20), 1, &st0, healthy)[0].1.len(), 1);
    // the pressure line prints the figure too
    let crit = MemInfo { pressure: Pressure::MacLevel(4), ..short };
    let p = run_samples(|_| session_tree(1.0, 20), 1, &st, crit);
    assert!(p[0].1.iter().any(|w| w.kind == "pressure" && resource::line(w).contains("free RAM 3072 MB")));
}

#[test]
fn the_sweep_warns_names_the_session_and_renice_is_opt_in() {
    let h = scratch("renice");
    let mut f = Fake { rows: session_tree(1.0, 7000), ..Fake::default() };
    f.envs.insert(500, vec![("CLAUDE_CODE_SESSION_ID".into(), "sess-9".into())]);
    let (report, recs) = sweep_once(&mut f, &h);
    assert_eq!(report["resource"][0]["session"], "sess-9");
    assert_eq!(report["resource"][0]["pid"], 701);
    assert!(recs.iter().any(|r| r.0 == "resource_warning" && r.2 == "memory"), "telemetry on every warning");
    assert!(f.renices.is_empty() && f.signals.is_empty(), "no kill and no renice by default");
    write_settings(&h, json!({"resourceWatch": {"renice": true}}));
    let mut g = Fake { rows: session_tree(1.0, 7000), ..Fake::default() };
    sweep_once(&mut g, &h);
    assert_eq!(g.renices, vec![(701, 10)]);
    assert!(g.signals.is_empty());
}

// ---------------------------------------------------------------------------------------------------------------------
// the disk watch and the advisory
// ---------------------------------------------------------------------------------------------------------------------

const GB: u64 = 1 << 30;

fn space(free_gb: f64, total_gb: u64, dev: u64) -> Space {
    Space { free: (free_gb * GB as f64) as u64, total: total_gb * GB, dev }
}

#[test]
fn floors_grade_gigabytes_and_percent_and_volumes_are_told_apart_by_device() {
    let h = scratch("floors");
    let f = Floors::load(&settings_for(&h));
    assert_eq!(f.level(&space(100.0, 500, 1)), Level::Ok);
    assert_eq!(f.level(&space(15.0, 500, 1)), Level::Warn, "under 20 GB");
    assert_eq!(f.level(&space(60.0, 2000, 1)), Level::Warn, "3% free with 60 GB: under the 10% warn floor, not under the 3% critical one");
    assert_eq!(f.level(&space(2.5, 500, 1)), Level::Critical, "the 2.5 GB incident");
    let mut host = Fake::default();
    host.spaces.insert(PathBuf::from("/proj"), space(2.0, 500, 7));
    host.spaces.insert(PathBuf::from("/home/u"), space(2.0, 500, 7)); // same volume
    host.spaces.insert(PathBuf::from("/tmp"), space(300.0, 500, 8));
    let v = disk::volumes(&host, &[PathBuf::from("/proj"), PathBuf::from("/home/u"), PathBuf::from("/tmp")], &f);
    assert_eq!(v.len(), 2, "one reading per device");
    assert_eq!(v[0].level, Level::Critical);
}

/// A machine whose every watched volume has this much free space (500 GB volume).
fn disk_host(free_gb: f64) -> Fake {
    Fake { any_space: Some(space(free_gb, 500, 7)), ..Fake::default() }
}

/// Run the sweep against `host` so the report lands where the script reads it (HOME/.anti-hall/ah-engine).
fn publish(host: &mut Fake, home: &Path) {
    let mut sw = Sweep::default();
    run_with(host, &mut sw, &home.join(".anti-hall/ah-engine"), &home.to_string_lossy(), &|_, _, _| {}).expect("sweep");
}

fn script_env(home: &Path, claude_pid: Option<&str>) -> RequestEnv {
    let mut pairs = vec![("HOME".to_string(), home.to_string_lossy().to_string())];
    if let Some(p) = claude_pid {
        pairs.push(("CLAUDE_PID".to_string(), p.to_string()));
    }
    RequestEnv::from_pairs(pairs)
}

/// The script's answer for one hook call at the pinned clock.
fn advise(env: &RequestEnv, event: &str, payload: &Value) -> Verdict {
    let mut p = payload.clone();
    p["hook_event_name"] = json!(event);
    let v = ah_engine::script::run_forced("procwatch-advisory", &p, &Value::Null, event, env).expect("the shipped script exists").expect("an answer");
    if v == Verdict::Defer {
        eprintln!("script deferred: {:?}", ah_engine::discard::captured());
    }
    v
}

fn text_of(h: &Path, session: &str, v: &Verdict) -> String {
    match v {
        Verdict::Advisory(t) | Verdict::Block(t) => t.clone() + &details(h, "procwatch", session),
        other => panic!("expected an advisory or block, got {other:?}"),
    }
}

#[test]
fn low_disk_adds_an_advisory_with_a_cooldown_and_a_worse_level_breaks_through() {
    let h = scratch("disk-adv");
    let env = script_env(&h, None);
    let p = json!({"session_id": "s1"});
    publish(&mut disk_host(300.0), &h);
    assert_eq!(advise(&env, "UserPromptSubmit", &p), Verdict::Allow);
    publish(&mut disk_host(15.0), &h);
    let t = text_of(&h, "s1", &advise(&env, "UserPromptSubmit", &p));
    assert!(t.contains("Low disk space") && t.contains("warn") && t.contains("nothing was deleted"), "{t}");
    assert_eq!(advise(&env, "UserPromptSubmit", &p), Verdict::Allow, "cooldown: the same level is not repeated");
    assert!(text_of(&h, "s2", &advise(&env, "SessionStart", &json!({"session_id": "s2"}))).contains("Low disk space"), "another session is told once too");
    publish(&mut disk_host(2.5), &h);
    assert!(text_of(&h, "s1", &advise(&env, "UserPromptSubmit", &p)).contains("critical"), "a worse level is never held back");
}

#[test]
fn at_critical_a_heavy_command_is_warned_about_and_blocking_is_an_opt_in() {
    let h = scratch("disk-heavy");
    let env = script_env(&h, None);
    let heavy = json!({"session_id": "s1", "tool_input": {"command": "cargo build --release"}});
    let light = json!({"session_id": "s1", "tool_input": {"command": "ls -la"}});
    publish(&mut disk_host(300.0), &h);
    assert_eq!(advise(&env, "PreToolUse", &heavy), Verdict::Allow);
    publish(&mut disk_host(2.5), &h);
    assert_eq!(advise(&env, "PreToolUse", &light), Verdict::Allow, "a light command is not warned about");
    assert!(text_of(&h, "s1", &advise(&env, "PreToolUse", &heavy)).contains("writes a lot of data"));
    // T-1170: a block reads the volume again, now, so the floor here holds on any real machine (the report's path is the scratch home)
    write_settings(&h, json!({"diskWatch": {"blockAtCritical": true, "criticalPercent": 101}}));
    let b = advise(&env, "PreToolUse", &heavy);
    assert!(matches!(&b, Verdict::Block(t) if t.contains("this command is blocked")), "{b:?}");
    assert_eq!(advise(&env, "PreToolUse", &light), Verdict::Allow);
    write_settings(&h, json!({"diskWatch": {"enabled": false}}));
    assert_eq!(advise(&env, "PreToolUse", &heavy), Verdict::Allow);
}

fn orphan_report(h: &Path, pids: &[(u64, &str)]) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let listed: Vec<Value> = pids.iter().map(|(p, c)| json!({"pid": p, "cmd": c, "class": "other", "cwd": "/Users/u/Projects/other-app"})).collect();
    let dir = h.join(".anti-hall/ah-engine");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("procwatch-report.json"), json!({"ts_s": now, "modes": {}, "orphans": {"count": listed.len(), "listed": listed}}).to_string())
        .unwrap();
}

#[test]
fn an_orphan_is_counted_once_per_session_and_a_new_one_still_is() {
    let h = scratch("orphan-ack");
    let env = script_env(&h, None);
    let p = json!({"session_id": "s1"});
    orphan_report(&h, &[(111, "adb server")]);
    let t = text_of(&h, "s1", &advise(&env, "UserPromptSubmit", &p));
    assert!(t.contains("1 processes remain from ended sessions"), "one unacknowledged process is counted: {t}");
    // the cooldown passing must not repeat an acknowledged process
    let expire = || {
        let state = h.join(".anti-hall").join(ah_engine::defaults::text("paths.state_dir")).join(ah_engine::defaults::text("procwatch.state_rel"));
        let mut st: Value = serde_json::from_str(&std::fs::read_to_string(&state).expect("state file")).unwrap();
        st["last"].as_object_mut().unwrap().remove("orphans:s1");
        std::fs::write(&state, st.to_string()).unwrap();
    };
    expire();
    orphan_report(&h, &[(111, "adb server")]);
    assert_eq!(advise(&env, "UserPromptSubmit", &p), Verdict::Allow, "pid 111 was already shown to this session");
    expire();
    orphan_report(&h, &[(111, "adb server"), (222, "node dev")]);
    let t = text_of(&h, "s1", &advise(&env, "UserPromptSubmit", &p));
    assert!(t.contains("1 processes remain from ended sessions"), "only the new process is reported: {t}");
}

#[test]
fn a_stale_report_and_the_master_switch_are_silence_and_a_broken_script_is_never_a_block() {
    let h = scratch("script-policy");
    let env = script_env(&h, None);
    let heavy = json!({"session_id": "s1", "tool_input": {"command": "cargo build"}});
    publish(&mut disk_host(2.5), &h);
    write_settings(&h, json!({"procwatch": {"enabled": false}}));
    assert_eq!(advise(&env, "PreToolUse", &heavy), Verdict::Allow);
    write_settings(&h, json!({}));
    // a report older than procwatch.report_max_age_s is not shown
    let path = h.join(".anti-hall/ah-engine/procwatch-report.json");
    let mut old: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("report")).expect("json");
    old["ts_s"] = json!(1_000_000_000u64);
    std::fs::write(&path, old.to_string()).expect("write old report");
    assert_eq!(advise(&env, "PreToolUse", &heavy), Verdict::Allow);
    publish(&mut disk_host(2.5), &h);
    // a script that throws is silence, not a block, even on a guard event: an engine-only check's own failure never blocks the agent
    std::fs::create_dir_all(h.join(".anti-hall/logic")).expect("logic dir");
    std::fs::write(h.join(".anti-hall/logic/procwatch-advisory.js"), "function decide(p){ throw new Error('bad'); }").expect("override");
    let broken = advise(&env, "PreToolUse", &heavy);
    assert!(matches!(broken, Verdict::Allow), "a broken script must allow, got {broken:?}");
}

#[test]
fn disk_telemetry_is_recorded_on_a_level_change_and_after_the_cooldown_not_on_every_sweep() {
    let h = scratch("disk-tel");
    let recs = std::cell::RefCell::new(Vec::new());
    let mut sw = Sweep::default();
    let state = h.join(".anti-hall/ah-engine");
    let mut go = |free: f64| {
        run_with(&mut disk_host(free), &mut sw, &state, &h.to_string_lossy(), &|k, c, r| recs.borrow_mut().push((k.to_string(), c.to_string(), r.to_string())))
            .expect("sweep")
    };
    go(300.0);
    go(15.0);
    go(15.0);
    go(2.5);
    go(2.5);
    let disk: Vec<String> = recs.borrow().iter().filter(|r| r.0 == "disk_warning").map(|r| r.2.clone()).collect();
    assert_eq!(disk, vec!["warn", "critical"], "one record per level change, none while the level and the cooldown hold");
}

#[test]
fn the_growth_scan_names_big_build_directories_and_deletes_nothing() {
    let h = scratch("growth");
    let t = h.join("proj/target/debug");
    std::fs::create_dir_all(&t).expect("dirs");
    std::fs::create_dir_all(h.join("proj/src")).expect("dirs");
    std::fs::write(t.join("big.bin"), vec![1u8; 4 << 20]).expect("file");
    std::fs::write(h.join("proj/src/main.rs"), "fn main(){}").expect("file");
    // the shipped minimum is 500 MB; a directory of 4 MB is not named
    assert!(disk::growth(&[h.join("proj")]).is_empty());
    assert_eq!(disk::human(4 << 20), "4 MB");
    assert_eq!(disk::human(3 << 30), "3.0 GB");
    assert!(t.join("big.bin").exists(), "nothing was deleted");
}

#[test]
fn growth_is_named_in_the_advisory_when_a_volume_is_low() {
    let h = scratch("growth-adv");
    // a fake growth entry in a hand-written report: the script only formats what the sweep found
    let dir = h.join(".anti-hall/ah-engine");
    std::fs::create_dir_all(&dir).expect("dir");
    let report = json!({"ts_s": NOW, "orphans": {"count": 0, "listed": []}, "kills": [], "resource": [],
        "disk": {"volumes": [{"path": "/proj", "dev": 7, "free": "2.5 GB", "pct": "1", "level": "critical"}], "growth": [{"path": "/proj/target", "size": "38.0 GB"}]}});
    std::fs::write(dir.join("procwatch-report.json"), report.to_string()).expect("report");
    let t = text_of(&h, "s1", &advise(&script_env(&h, None), "UserPromptSubmit", &json!({"session_id": "s1"})));
    assert!(t.contains("/proj/target (38.0 GB)") && t.contains("suggestion only") && t.contains("critical"), "{t}");
}

#[test]
fn reclaim_locations_expand_wildcard_segments_and_the_scan_deletes_nothing() {
    let h = scratch("reclaim");
    for d in [".cargo/registry/cache", ".devswarm/scheduled-for-deletion/a", "Library/Developer/Xcode/DerivedData/App-xyz"] {
        std::fs::create_dir_all(h.join(d)).expect("dirs");
    }
    std::fs::write(h.join(".cargo/registry/cache/x.crate"), vec![1u8; 1 << 20]).expect("file");
    assert!(
        disk::wild("App-*", "App-xyz")
            && disk::wild("*-wt", "ws-wt")
            && disk::wild("a*c*e", "abcde")
            && !disk::wild("App-*", "Other")
            && !disk::wild("a*c", "ab")
    );
    let got = disk::expand(&h, "Library/Developer/Xcode/DerivedData/*");
    assert_eq!(got, vec![h.join("Library/Developer/Xcode/DerivedData/App-xyz")]);
    assert!(disk::expand(&h, ".cargo/registry/nope").is_empty());
    // the shipped minimum is 500 MB: a 1 MB cache is not named, and nothing is touched
    assert!(disk::reclaim(&h).is_empty());
    assert!(h.join(".cargo/registry/cache/x.crate").exists(), "nothing was deleted");
}

#[test]
fn reclaimable_locations_are_named_in_the_advisory_with_their_commands() {
    let h = scratch("reclaim-adv");
    let dir = h.join(".anti-hall/ah-engine");
    std::fs::create_dir_all(&dir).expect("dir");
    let report = json!({"ts_s": NOW, "orphans": {"count": 0, "listed": []}, "kills": [], "resource": [],
        "disk": {"volumes": [{"path": "/proj", "dev": 7, "free": "2.5 GB", "pct": "1", "level": "critical"}], "growth": [],
        "reclaim": [{"path": "/h/Library/Developer/Xcode/DerivedData", "size": "41.0 GB", "cmd": "rm -rf /h/Library/Developer/Xcode/DerivedData"},
                    {"path": "/h/.devswarm/scheduled-for-deletion", "size": "12.0 GB", "cmd": null}]}});
    std::fs::write(dir.join("procwatch-report.json"), report.to_string()).expect("report");
    let t = text_of(&h, "s1", &advise(&script_env(&h, None), "UserPromptSubmit", &json!({"session_id": "s1"})));
    assert!(t.contains("DerivedData (41.0 GB): `rm -rf /h/Library/Developer/Xcode/DerivedData`"), "{t}");
    assert!(
        t.contains("/h/.devswarm/scheduled-for-deletion (12.0 GB)") && !t.contains("scheduled-for-deletion (12.0 GB):"),
        "no command is invented for a location without one: {t}"
    );
}

#[test]
fn the_report_resource_warnings_reach_the_right_session_once() {
    let h = scratch("report-adv");
    let mut f = Fake { rows: session_tree(1.0, 7000), ..Fake::default() };
    f.envs.insert(500, vec![("CLAUDE_CODE_SESSION_ID".into(), "sess-9".into())]);
    publish(&mut f, &h);
    let env = script_env(&h, Some("500"));
    let p = json!({"session_id": "sess-9"});
    let t = text_of(&h, "sess-9", &advise(&env, "UserPromptSubmit", &p));
    assert!(t.contains("Resource use is high") && t.contains("python3") && !t.contains("Stopped "), "{t}");
    assert_eq!(advise(&env, "UserPromptSubmit", &p), Verdict::Allow, "shown once");
    // another session does not get a process warning that belongs to sess-9
    assert_eq!(advise(&script_env(&h, Some("777")), "UserPromptSubmit", &json!({"session_id": "other"})), Verdict::Allow);
}

#[test]
fn orphans_and_stops_are_summarised_once_per_cooldown() {
    let h = scratch("orphan-adv");
    write_settings(&h, json!({"procwatch": {"devServerMode": "kill"}}));
    let mut f = orphan_fixture();
    publish(&mut f, &h);
    let env = script_env(&h, None);
    let p = json!({"session_id": "s1"});
    let t = text_of(&h, "s1", &advise(&env, "SessionStart", &p));
    assert!(
        t.contains("2 processes remain from ended sessions") && t.contains("vite") && t.contains("[dev_server]") && t.contains("Stopped 2 leftover"),
        "{t}"
    );
    assert_eq!(advise(&env, "UserPromptSubmit", &p), Verdict::Allow, "not repeated inside the cooldown");
    // report mode: listed, with the way to opt in, and no stop line
    let h2 = scratch("orphan-adv2");
    publish(&mut orphan_fixture(), &h2);
    let t = text_of(&h2, "s1", &advise(&script_env(&h2, None), "SessionStart", &p));
    assert!(t.contains("remain from ended sessions") && !t.contains("Stopped "), "{t}");
}

// ---------------------------------------------------------------------------------------------------------------------
// stuck agents (the silent-agent-nudge check at UserPromptSubmit)
// ---------------------------------------------------------------------------------------------------------------------

fn heartbeat(home: &Path, id: &str, session: &str, status: &str, age_min: f64) {
    let dir = home.join(".anti-hall/agents");
    std::fs::create_dir_all(&dir).expect("agents dir");
    let ts = (ah_engine::checks::agent_scan::now_ms() - age_min * 60_000.0) as u64;
    std::fs::write(
        dir.join(format!("{id}.json")),
        json!({"id": id, "ts": ts, "status": status, "step": format!("working on {id}"), "session": session}).to_string(),
    )
    .expect("hb");
}

fn stuck(home: &Path, session: &str) -> Verdict {
    let payload = json!({"session_id": session, "hook_event_name": "UserPromptSubmit"});
    ah_engine::script::run_forced("silent-agent-nudge", &payload, &Value::Null, "UserPromptSubmit", &script_env(home, None))
        .expect("a shipped script")
        .unwrap_or(Verdict::Allow)
}

#[test]
fn a_silent_agent_of_this_session_is_named_once_and_never_stopped() {
    let h = scratch("stuck");
    heartbeat(&h, "fresh-one", "s1", "running", 3.0);
    heartbeat(&h, "stuck-one", "s1", "running", 45.0);
    heartbeat(&h, "done-one", "s1", "done", 90.0);
    heartbeat(&h, "foreign-one", "s2", "running", 90.0);
    let Verdict::Advisory(j) = stuck(&h, "s1") else { panic!("an advisory naming the stuck agent") };
    let j = j + &details(&h, "procwatch", "s1");
    assert!(j.contains("stuck-one") && j.contains("printed nothing for 20+ minutes") && !j.contains("Stopped "), "{j}");
    assert!(!j.contains("fresh-one") && !j.contains("done-one") && !j.contains("foreign-one"));
    assert_eq!(stuck(&h, "s1"), Verdict::Allow, "the per-agent cooldown holds");
    write_settings(&h, json!({"procwatch": {"enabled": false}}));
    heartbeat(&h, "another", "s1", "running", 60.0);
    assert_eq!(stuck(&h, "s1"), Verdict::Allow, "the master switch");
    write_settings(&h, json!({"procwatch": {"stuckMinutes": 120}}));
    assert_eq!(stuck(&h, "s1"), Verdict::Allow, "under the configured threshold");
}

// ---------------------------------------------------------------------------------------------------------------------
// platform fixtures: the text each OS family hands back
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn linux_proc_files_parse_from_fixtures() {
    let env = host::parse_environ_block(b"PATH=/usr/bin\0CLAUDECODE=1\0CLAUDE_PID=1234\0EMPTY=\0junk\0=novalue\0");
    assert_eq!(host::env_get(&env, "CLAUDE_PID"), Some("1234"));
    assert_eq!(host::env_get(&env, "EMPTY"), Some(""));
    assert_eq!(host::env_get(&env, "junk"), None);
    assert_eq!(env.len(), 4);
    let psi = "some avg10=12.34 avg60=3.00 avg300=1.00 total=123456\nfull avg10=1.50 avg60=0.00 avg300=0.00 total=99\n";
    assert_eq!(host::parse_psi(psi), Some(12.34));
    assert_eq!(host::parse_psi("full avg10=1.50\n"), None);
    assert_eq!(host::parse_psi("some avg10=oops\n"), None);
    assert_eq!(host::parse_psi(""), None);
}

#[test]
fn macos_style_data_is_handled_where_linux_would_differ() {
    // macOS: a protected binary's environment is unreadable (None) while an ordinary one is readable; the command is the full line
    let h = scratch("macos-shape");
    let mut f = orphan_fixture();
    f.rows.push(row(960, 1, 5 * DAY, "/usr/bin/sleep 3600")); // SIP binary: environment unreadable
    assert!(classify_with(&mut f, &h).iter().all(|x| x.pid != 960));
    // footprint, not resident size, is what a macOS row carries: a compressed process still counts
    let st = settings_for(&h);
    let out = run_samples(|_| session_tree(1.0, 5000), 1, &st, MemInfo { swap_used: 0, pressure: Pressure::MacLevel(1), ram_total: 0, ram_free: 0 });
    assert_eq!(out[0].1[0].kind, "memory");
}

// ---------------------------------------------------------------------------------------------------------------------
// a real run on this machine: dummy processes in a scratch HOME. The candidate set is restricted to the dummy.
// ---------------------------------------------------------------------------------------------------------------------

/// The real host, shown only the processes it is allowed to see, with a clock moved forward so a fresh dummy is "old".
struct Only {
    inner: RealHost,
    keep: HashSet<u32>,
    skew: u64,
}

impl Host for Only {
    fn now_s(&self) -> u64 {
        self.inner.now_s() + self.skew
    }
    fn procs(&mut self) -> Vec<ProcRow> {
        self.inner.procs().into_iter().filter(|r| self.keep.contains(&r.pid)).collect()
    }
    fn proc_row(&mut self, pid: u32) -> Option<ProcRow> {
        self.keep.contains(&pid).then(|| self.inner.proc_row(pid)).flatten()
    }
    fn environ(&mut self, pid: u32) -> Option<Vec<(String, String)>> {
        self.inner.environ(pid)
    }
    fn cwd(&mut self, pid: u32) -> Option<PathBuf> {
        self.inner.cwd(pid)
    }
    fn mem(&mut self) -> MemInfo {
        self.inner.mem()
    }
    fn space(&self, path: &Path) -> Option<Space> {
        self.inner.space(path)
    }
    fn signal(&mut self, pid: u32, forced: bool) -> bool {
        assert!(self.keep.contains(&pid), "the real run may only signal its own dummy");
        self.inner.signal(pid, forced)
    }
    fn renice(&mut self, pid: u32, nice: i32) -> bool {
        self.inner.renice(pid, nice)
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.inner.sleep_ms(ms)
    }
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the pid exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// A dummy orphan, ended when the test ends whatever happens.
struct Dummy(u32);

impl Drop for Dummy {
    fn drop(&mut self) {
        // SAFETY: ending the dummy this test started; a pid that is already gone is fine.
        unsafe { libc::kill(self.0 as libc::pid_t, libc::SIGKILL) };
    }
}

/// The sleeper the dummy runs: this test binary, started again by `spawn_orphan_dummy` with the marker argument `ah-dummy-run`. Run normally it
/// does nothing.
#[test]
#[ignore = "started as a child process by the real-run test; does nothing without the marker argument"]
fn dummy_sleeper() {
    if std::env::args().any(|a| a == "ah-dummy-run") {
        std::thread::sleep(std::time::Duration::from_secs(120));
    }
}

/// Start a dummy that is reparented to init and carries the Claude marker with a dead owner. It is this test binary (linked or
/// copied under the scratch directory: a system binary hides its environment on macOS, and a path under the plugin's state
/// directory is protected on purpose).
fn spawn_orphan_dummy(dir: &Path) -> Dummy {
    let me = std::env::current_exe().expect("test exe");
    let exe = dir.join("ah-dummy-sleeper");
    if std::fs::hard_link(&me, &exe).is_err() {
        std::fs::copy(&me, &exe).expect("copy test exe");
    }
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{} --exact procwatch_sweep::dummy_sleeper ah-dummy-run --ignored >/dev/null 2>&1 & echo $!", exe.display()))
        .env("CLAUDECODE", "1")
        .env("CLAUDE_PID", "4000000")
        .env("CLAUDE_CODE_SESSION_ID", "dummy-session")
        .output()
        .expect("spawn dummy");
    Dummy(String::from_utf8_lossy(&out.stdout).trim().parse().expect("dummy pid"))
}

fn real_host_for(pid: u32) -> Only {
    Only { inner: RealHost::new(), keep: [pid].into_iter().collect(), skew: 2 * 3600 }
}

#[test]
fn real_run_report_mode_leaves_the_dummy_alive_and_kill_mode_stops_it() {
    let h = scratch("real");
    let dummy = spawn_orphan_dummy(&h);
    let pid = dummy.0;
    let mut host = real_host_for(pid);
    // wait until the system lists the dummy as reparented (the shell that started it has exited)
    let mut seen = false;
    for _ in 0..150 {
        if host.procs().first().is_some_and(|r| r.ppid <= 1 && r.cmd.contains("ah-dummy-sleeper")) {
            seen = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !seen {
        // some environments (a CI session with its own subreaper) never reparent an orphan to init: nothing to judge there
        eprintln!("skipped: the dummy was not reparented to init within 15 s");
        return;
    }
    let mut sw = Sweep::default();
    let state = h.join("state");
    let mut readable = false;
    for _ in 0..30 {
        if host.environ(pid).is_some() {
            readable = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // report mode (the default): listed, never signalled
    run_with(&mut host, &mut sw, &state, &h.to_string_lossy(), &|_, _, _| {}).expect("sweep");
    let report: Value = serde_json::from_str(&std::fs::read_to_string(state.join("procwatch-report.json")).expect("report")).expect("json");
    assert!(alive(pid), "report mode kills nothing");
    if !readable {
        assert_eq!(report["orphans"]["count"], 0, "an environment the system hides is never acted on");
        return;
    }
    assert_eq!(report["orphans"]["count"], 1);
    assert!(matches!(report["orphans"]["listed"][0]["class"].as_str(), Some("other" | "shell_task")), "{report}");
    // kill mode for that class: TERM ends it
    write_settings(&h, json!({"procwatch": {"otherMode": "kill", "shellTaskMode": "kill"}}));
    let mut sw = Sweep::default();
    run_with(&mut host, &mut sw, &state, &h.to_string_lossy(), &|_, _, _| {}).expect("sweep");
    let mut gone = false;
    for _ in 0..50 {
        if !alive(pid) {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(gone, "kill mode stopped the dummy");
}

#[test]
fn real_machine_smoke_the_host_reads_processes_memory_and_disk() {
    let mut host = RealHost::new();
    let rows = host.procs();
    let me = rows.iter().find(|r| r.pid == std::process::id()).expect("this process is listed");
    assert!(me.start_s > 1_700_000_000 && me.mem_bytes > 0 && !me.cmd.is_empty());
    assert!(rows.iter().any(|r| r.pid == 1), "init is listed");
    let again = host.procs();
    assert!(again.iter().any(|r| r.pid == me.pid));
    let sp = host.space(&std::env::temp_dir()).expect("statvfs of the temp dir");
    assert!(sp.total > sp.free && sp.free > 0);
    let m = host.mem();
    assert!(m.swap_used < 1 << 50);
    if cfg!(target_os = "macos") {
        assert!(matches!(m.pressure, Pressure::MacLevel(_) | Pressure::Unknown));
    }
    // our own environment is readable
    assert!(host.environ(std::process::id()).is_some_and(|e| host::env_get(&e, "PATH").is_some()));
    // a sweep with the real host never signals anything in report mode and costs little
    let h = scratch("smoke");
    let mut sw = Sweep::default();
    let t = std::time::Instant::now();
    run_with(&mut host, &mut sw, &h.join("state"), &h.to_string_lossy(), &|_, _, _| {}).expect("sweep");
    let cost = t.elapsed();
    eprintln!("procwatch smoke: {} processes, first sweep {:?}", rows.len(), cost);
    assert!(cost < std::time::Duration::from_secs(5));
}

#[test]
fn the_shipped_dev_example_classes_parse_and_separate_a_test_daemon_from_the_live_engine() {
    let h = scratch("example");
    let dir = h.join(".anti-hall/ah-engine");
    std::fs::create_dir_all(&dir).expect("state dir");
    std::fs::copy(ah_engine::repo::root().join("../plugins/anti-hall/engine/examples/procwatch-dev.toml"), dir.join("procwatch-classes.toml"))
        .expect("copy example");
    let mut f = Fake {
        rows: vec![
            row(1, 0, 10 * DAY, "/sbin/launchd"),
            row(10, 1, 5 * 3600, "/Users/u/work/wt-a/ah-engine/target/debug/ah-engine serve"),
            row(11, 1, 5 * 3600, "/Users/u/.anti-hall/ah-engine/bin/ah-engine serve"),
            row(12, 1, 5 * 3600, "/Users/u/.anti-hall/ah-engine-live/bundle/ah-engine serve"),
            row(13, 1, 2 * 3600, "sleep 3600"),
            row(14, 1, 2 * 3600, "sleep 4"),
            row(15, 1, 2 * 3600, "cargo test --release"),
        ],
        ..Fake::default()
    };
    for p in [10, 11, 12, 13, 14, 15] {
        f.envs.insert(p, marked(4_000_000));
    }
    let found = classify_with(&mut f, &h);
    let got: Vec<(u32, &str)> = found.iter().map(|x| (x.pid, x.class.as_str())).collect();
    assert_eq!(
        got,
        vec![(10, "test_daemon"), (13, "test_sleeper"), (14, "other"), (15, "cargo_children")],
        "the live engine is left alone; a short sleeper is only the catch-all class once it is an hour old"
    );
    assert!(found.iter().all(|x| x.mode == orphan::Mode::Report));
}

fn details(h: &Path, guard: &str, session: &str) -> String {
    let p = h
        .join(ah_engine::defaults::text("paths.base_dir"))
        .join(ah_engine::defaults::text("guardkit.details_dir"))
        .join(format!("{guard}-{session}{}", ah_engine::defaults::text("guardkit.details_ext")));
    std::fs::read_to_string(p).expect("the brief guard saves its complete details")
}

// ---------------------------------------------------------------------------------------------------------------------
// leaked Codex companion broker trees (fake process table, scratch HOME; no real process is read or signalled)
// ---------------------------------------------------------------------------------------------------------------------

/// The Codex plugin's broker script as the plugin cache installs it.
const BROKER_SCRIPT: &str = "/home/u/.claude/plugins/cache/openai-codex/codex/1.0.6/scripts/app-server-broker.mjs";

fn broker_cmd(script: &str, cwd: &str) -> String {
    format!("node {script} serve --endpoint unix:/s/broker.sock --cwd {cwd} --pid-file /s/pid")
}

/// The workspace directory of the broker fixture under a scratch home (it exists, so its realpath is known).
fn ws(home: &Path, name: &str) -> String {
    let d = home.join("work").join(name);
    std::fs::create_dir_all(&d).expect("workspace dir");
    d.to_string_lossy().into_owned()
}

/// An orphaned broker (700) with a `codex app-server` child (701) and `repls` node_repl grandchildren (710..), plus a bystander.
fn broker_fixture(home: &Path, repls: u32, age: u64) -> Fake {
    let cwd = ws(home, "app");
    let mut rows = vec![
        row(1, 0, 10 * DAY, "/sbin/launchd"),
        row(500, 1, 5 * DAY, "/Users/u/.local/bin/claude --resume"),
        row(700, 1, age, &broker_cmd(BROKER_SCRIPT, &cwd)),
        row(701, 700, age, "codex app-server"),
        row(900, 1, 5 * DAY, "node /work/other/server.js"),
    ];
    for i in 0..repls {
        rows.push(row(710 + i, 701, age, "node_repl"));
    }
    Fake { rows, ..Fake::default() }
}

/// The Codex companion's job state of one workspace under a scratch home.
fn codex_state(home: &Path, status: &str) {
    codex_state_for(home, status, &ws(home, "app"));
}

fn codex_state_for(home: &Path, status: &str, workspace: &str) {
    let dir = home.join(".claude/plugins/data/codex-test/state/app-0123456789abcdef");
    std::fs::create_dir_all(&dir).expect("state dir");
    let jobs = json!({"version": 1, "jobs": [{"id": "j1", "status": status, "workspaceRoot": workspace}]});
    std::fs::write(dir.join("state.json"), jobs.to_string()).expect("state file");
}

#[test]
fn a_leaked_broker_tree_is_reported_once_with_its_pids_and_nothing_is_stopped_in_report_mode() {
    let h = scratch("broker-report");
    codex_state(&h, "completed");
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    let (report, recs) = sweep_once(&mut f, &h);
    let b = &report["broker_leaks"];
    assert_eq!(b["count"], 1);
    assert_eq!(b["mode"], "report");
    assert_eq!(b["listed"][0]["pid"], 700);
    assert_eq!(b["listed"][0]["cwd"], real_of(&ws(&h, "app")).as_str(), "the workspace is reported as its realpath");
    assert_eq!(b["listed"][0]["children"], 26, "the app-server and its 25 node_repl descendants");
    let cmd = b["listed"][0]["stop_cmd"].as_str().expect("stop command");
    assert!(cmd.starts_with("kill ") && cmd.ends_with(" 701 700"), "descendants first, the broker last: {cmd}");
    assert!(!cmd.contains("900") && !cmd.contains("500"), "an unrelated process is never named: {cmd}");
    assert!(f.signals.is_empty(), "report mode signals nothing");
    assert_eq!(recs.iter().filter(|r| r.1 == "broker_leak").count(), 1, "one telemetry record per tree, a stable class");
}

#[test]
fn a_broker_with_a_queued_or_running_job_is_not_a_leak() {
    for status in ["running", "queued"] {
        let h = scratch(&format!("broker-job-{status}"));
        codex_state(&h, status);
        let mut f = broker_fixture(&h, 25, 2 * DAY);
        let (report, _) = sweep_once(&mut f, &h);
        assert_eq!(report["broker_leaks"]["count"], 0, "an active job protects the tree ({status})");
    }
}

#[test]
fn an_unreadable_job_state_counts_as_an_active_job() {
    let h = scratch("broker-nostate");
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 0, "no plugin data directory: fail open");
    let h2 = scratch("broker-badstate");
    codex_state(&h2, "completed");
    std::fs::write(h2.join(".claude/plugins/data/codex-test/state/app-0123456789abcdef/state.json"), "{ not json").expect("write");
    let (report, _) = sweep_once(&mut broker_fixture(&h2, 25, 2 * DAY), &h2);
    assert_eq!(report["broker_leaks"]["count"], 0, "a state file that does not parse: fail open");
}

#[test]
fn a_small_young_broker_tree_is_under_every_limit_and_not_flagged() {
    let h = scratch("broker-small");
    codex_state(&h, "completed");
    let mut f = broker_fixture(&h, 3, 60);
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 0);
}

#[test]
fn a_broker_that_still_has_its_parent_is_not_an_orphan() {
    let h = scratch("broker-parent");
    codex_state(&h, "completed");
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    f.rows.iter_mut().find(|r| r.pid == 700).expect("broker").ppid = 500;
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 0, "a broker under a live session is in use");
}

#[test]
fn reap_on_stops_exactly_the_tree_pids_children_first_and_nothing_else() {
    let h = scratch("broker-kill");
    codex_state(&h, "completed");
    write_settings(&h, json!({"procwatch": {"brokerLeakMode": "kill"}}));
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    let (report, recs) = sweep_once(&mut f, &h);
    let polite: Vec<u32> = f.signals.iter().filter(|s| !s.1).map(|s| s.0).collect();
    let mut expect: Vec<u32> = (710..735).collect();
    expect.extend([701, 700]);
    let mut sorted = polite.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 27, "every tree pid is signalled once: {polite:?}");
    assert!(polite.iter().all(|p| expect.contains(p)), "only tree pids: {polite:?}");
    assert_eq!(*polite.last().expect("signals"), 700, "the broker last");
    assert!(polite.iter().position(|p| *p == 701) < polite.iter().position(|p| *p == 700), "descendants before the broker");
    assert!(f.signals.iter().all(|s| s.0 != 900 && s.0 != 500), "no other process is signalled");
    assert_eq!(f.sleeps, vec![2000], "one grace period for the whole tree");
    assert_eq!(report["broker_leaks"]["kills"].as_array().expect("kills").len(), 27);
    assert_eq!(recs.iter().filter(|r| r.0 == "orphan_kill" && r.1 == "broker_leak").count(), 27);
}

#[test]
fn reap_on_never_stops_a_broker_whose_workspace_has_a_running_job() {
    let h = scratch("broker-kill-job");
    codex_state(&h, "running");
    write_settings(&h, json!({"procwatch": {"brokerLeakMode": "kill"}}));
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    sweep_once(&mut f, &h);
    assert!(f.signals.is_empty(), "a running job is never interrupted");
}

#[test]
fn the_advisory_names_the_leaked_tree_with_its_stop_command_once_per_cooldown() {
    let h = scratch("broker-advisory");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let dir = h.join(".anti-hall/ah-engine");
    std::fs::create_dir_all(&dir).unwrap();
    let entry = json!({"pid": 700, "cwd": "/work/app", "children": 26, "mem": "1.4 GB", "age_s": 172800, "stop_cmd": "kill 710 701 700"});
    std::fs::write(
        dir.join("procwatch-report.json"),
        json!({"ts_s": now, "modes": {}, "orphans": {"count": 0, "listed": []}, "broker_leaks": {"count": 1, "mode": "report", "listed": [entry]}}).to_string(),
    )
    .unwrap();
    let env = script_env(&h, None);
    let p = json!({"session_id": "s1"});
    let t = text_of(&h, "s1", &advise(&env, "UserPromptSubmit", &p));
    assert!(t.contains("1 leaked Codex broker tree(s)") && t.contains("broker pid 700 in /work/app") && t.contains("kill 710 701 700"), "{t}");
    assert_eq!(advise(&env, "UserPromptSubmit", &p), Verdict::Allow, "the cooldown holds");
}

// ---- #777: kill mode needs plugin-path provenance and an exact workspace ----

fn real_of(p: &str) -> String {
    std::fs::canonicalize(p).expect("exists").to_string_lossy().into_owned()
}

fn kill_mode(h: &Path) {
    write_settings(h, json!({"procwatch": {"brokerLeakMode": "kill"}}));
}

#[test]
fn a_workspace_with_a_space_is_read_whole_and_its_running_job_protects_the_tree() {
    let h = scratch("broker-space");
    kill_mode(&h);
    let spaced = ws(&h, "my app");
    ws(&h, "my"); // the truncated parse would land on a real, idle directory
    codex_state_for(&h, "running", &spaced);
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    f.rows.iter_mut().find(|r| r.pid == 700).expect("broker").cmd = broker_cmd(BROKER_SCRIPT, &spaced);
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 0, "the whole path is the workspace, so its running job is seen");
    assert!(f.signals.is_empty(), "a live broker tree is never stopped");
}

#[test]
fn a_workspace_with_a_space_and_a_later_flag_is_cut_at_the_flag_not_at_the_space() {
    let h = scratch("broker-space-idle");
    let spaced = ws(&h, "my app");
    codex_state_for(&h, "completed", &spaced);
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    f.rows.iter_mut().find(|r| r.pid == 700).expect("broker").cmd = broker_cmd(BROKER_SCRIPT, &spaced);
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["listed"][0]["cwd"], real_of(&spaced).as_str());
}

#[test]
fn a_broker_script_outside_the_codex_plugin_path_is_not_a_finding() {
    let h = scratch("broker-unrelated");
    kill_mode(&h);
    codex_state(&h, "completed");
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    let cwd = ws(&h, "app");
    f.rows.iter_mut().find(|r| r.pid == 700).expect("broker").cmd = broker_cmd("/work/unrelated/app-server-broker.mjs", &cwd);
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 0, "basename alone is no provenance");
    assert!(f.signals.is_empty());
}

#[test]
fn a_real_plugin_broker_without_a_job_is_found_and_stopped_in_kill_mode() {
    let h = scratch("broker-real");
    kill_mode(&h);
    codex_state(&h, "completed");
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 1);
    assert_eq!(report["broker_leaks"]["withheld"], 0);
    assert_eq!(f.signals.iter().filter(|s| !s.1).count(), 27, "the whole tree is signalled");
}

#[test]
fn a_missing_or_nonexistent_workspace_is_reported_and_never_signalled() {
    for (tag, cmd) in [
        ("gone", broker_cmd(BROKER_SCRIPT, "/no/such/dir/anywhere")),
        ("noflag", format!("node {BROKER_SCRIPT} serve --endpoint unix:/s/broker.sock --pid-file /s/pid")),
    ] {
        let h = scratch(&format!("broker-unknown-{tag}"));
        kill_mode(&h);
        codex_state(&h, "completed");
        let mut f = broker_fixture(&h, 25, 2 * DAY);
        f.rows.iter_mut().find(|r| r.pid == 700).expect("broker").cmd = cmd;
        let (report, recs) = sweep_once(&mut f, &h);
        assert_eq!(report["broker_leaks"]["count"], 1, "still reported ({tag})");
        assert_eq!(report["broker_leaks"]["withheld"], 1, "{tag}");
        assert_eq!(report["broker_leaks"]["listed"][0]["withheld"], "workspace_unknown", "{tag}");
        assert!(f.signals.is_empty(), "unknown workspace: report only ({tag})");
        assert_eq!(recs.iter().filter(|r| r.0 == "orphan_kill_withheld").count(), 1, "{tag}");
    }
}

#[test]
fn a_symlinked_workspace_matches_the_job_recorded_under_its_realpath() {
    let h = scratch("broker-symlink");
    kill_mode(&h);
    let real = ws(&h, "real");
    let link = h.join("work/link");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    codex_state_for(&h, "running", &real);
    let mut f = broker_fixture(&h, 25, 2 * DAY);
    f.rows.iter_mut().find(|r| r.pid == 700).expect("broker").cmd = broker_cmd(BROKER_SCRIPT, &link.to_string_lossy());
    let (report, _) = sweep_once(&mut f, &h);
    assert_eq!(report["broker_leaks"]["count"], 0);
    assert!(f.signals.is_empty());
}

// ---- the thread guard -------------------------------------------------------------------------------------

fn env_of(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// Add a process with `threads` threads and the environment `env` (empty = the system will not show it).
fn with_threads(f: &mut Fake, pid: u32, ppid: u32, threads: u32, cmd: &str, env: &[(&str, &str)]) {
    f.rows.push(row(pid, ppid, DAY, cmd));
    f.threads.insert(pid, threads);
    if !env.is_empty() {
        f.envs.insert(pid, env_of(env));
    }
}

const CLAUDE_ENV: &[(&str, &str)] = &[("PATH", "/usr/bin"), ("CLAUDECODE", "1")];
const CODEX_ENV: &[(&str, &str)] = &[("PATH", "/usr/bin"), ("CODEX_THREAD_ID", "t-1")];
const PLAIN_ENV: &[(&str, &str)] = &[("PATH", "/usr/bin")];

fn machine() -> Fake {
    Fake { rows: vec![row(1, 0, 10 * DAY, "/sbin/launchd"), row(500, 1, 5 * DAY, "/Users/u/.local/bin/claude --resume")], ..Fake::default() }
}

fn kill_home(tag: &str) -> PathBuf {
    let h = scratch(tag);
    write_settings(&h, json!({"resourceWatch": {"threadsMode": "kill"}}));
    h
}

fn guard(f: &mut Fake, home: &Path) -> Vec<resource::Warn> {
    let mut st = threads::State::default();
    threads::run_with(f, &mut st, &home.to_string_lossy(), &|_, _, _| {}).expect("guard run");
    st.warns.into_iter().map(|(w, _)| w).collect()
}

#[test]
fn claude_and_codex_runaways_are_stopped_with_one_shared_grace() {
    let h = kill_home("threads-kill");
    let mut f = machine();
    with_threads(&mut f, 900, 1, 1600, "node /work/a.js", CLAUDE_ENV);
    with_threads(&mut f, 901, 1, 2000, "python3 /work/b.py", CODEX_ENV);
    with_threads(&mut f, 902, 500, 1700, "/work/target/debug/deps/it-1", PLAIN_ENV); // no marker: an agent ancestor
    let warns = guard(&mut f, &h);
    assert_eq!(f.signals, vec![(901, false), (902, false), (900, false), (901, true), (902, true), (900, true)], "most threads first");
    assert_eq!(f.sleeps, vec![500], "one grace for all");
    assert!(warns.iter().all(|w| w.kind == "threads_stopped") && warns.len() == 3, "{warns:?}");
}

#[test]
fn report_mode_is_the_default_and_sends_no_signal() {
    let h = scratch("threads-report");
    let mut f = machine();
    with_threads(&mut f, 900, 500, 5000, "node /work/a.js", CLAUDE_ENV);
    with_threads(&mut f, 901, 500, 600, "node /work/b.js", CLAUDE_ENV);
    let warns = guard(&mut f, &h);
    assert!(f.signals.is_empty() && f.sleeps.is_empty());
    let got: Vec<(u32, &str, u32)> = warns.iter().map(|w| (w.pid, w.kind, w.session_pid)).collect();
    assert_eq!(got, vec![(900, "threads_over", 500), (901, "threads", 500)]);
    assert!(warns[0].usage.contains("5000") && warns[0].limit.contains("1500"), "{:?}", warns[0]);

    write_settings(&h, json!({"resourceWatch": {"threadsMode": "off"}}));
    assert!(guard(&mut f, &h).is_empty(), "off looks at nothing");
}

#[test]
fn an_unmarked_unreadable_protected_agent_own_or_changed_process_is_never_stopped() {
    let h = kill_home("threads-never");
    let mut f = machine();
    with_threads(&mut f, 900, 1, 9000, "node /work/by-hand.js", PLAIN_ENV);
    with_threads(&mut f, 901, 500, 9000, "node /work/hidden.js", &[]);
    with_threads(&mut f, 902, 500, 9000, "/Users/u/.anti-hall/ah-engine-live/bin/ah-engine daemon", CLAUDE_ENV);
    with_threads(&mut f, 903, 500, 9000, "/usr/local/bin/codex exec", CODEX_ENV);
    with_threads(&mut f, 904, 500, 9000, "node /n/lib/node_modules/@openai/codex/bin/codex.js", CODEX_ENV);
    with_threads(&mut f, 905, 1, 9000, "/Users/u/.local/bin/claude -p", CLAUDE_ENV);
    with_threads(&mut f, std::process::id(), 500, 9000, "node /work/me.js", CLAUDE_ENV);
    with_threads(&mut f, 906, 500, 9000, "node /work/recycled.js", CLAUDE_ENV);
    with_threads(&mut f, 907, 500, 9000, "sh /work/exec.sh", CLAUDE_ENV);
    f.recycled.insert(906);
    f.execs.insert(907);
    let warns = guard(&mut f, &h);
    assert!(f.signals.is_empty(), "{:?}", f.signals);
    assert!(warns.iter().any(|w| w.pid == 900 && w.kind == "threads_over"), "it is still reported: {warns:?}");
    for pid in [906, 907] {
        assert!(warns.iter().any(|w| w.pid == pid && w.usage.contains("changed")), "the true reason: {warns:?}");
    }
}

#[test]
fn an_offender_behind_more_than_256_processes_is_found_and_the_stops_are_capped() {
    let h = kill_home("threads-many");
    let mut f = machine();
    for pid in 1000..1400 {
        with_threads(&mut f, pid, 500, 4, "node /work/idle.js", CLAUDE_ENV);
    }
    with_threads(&mut f, 2000, 500, 1501, "node /work/a.js", CLAUDE_ENV);
    guard(&mut f, &h);
    assert_eq!(f.signals, vec![(2000, false), (2000, true)]);

    let mut f = machine();
    for pid in 1000..1010 {
        with_threads(&mut f, pid, 500, 1600 + pid, "node /work/a.js", CLAUDE_ENV);
    }
    let warns = guard(&mut f, &h);
    assert_eq!(f.signals.iter().filter(|s| !s.1).count(), 8, "resource_watch.threads_max_stops");
    assert_eq!(warns.iter().filter(|w| w.kind == "threads_over").count(), 2);
}

#[test]
fn the_guard_is_its_own_one_second_job_and_its_warnings_reach_the_report() {
    let h = scratch("threads-board");
    let job = ah_engine::defaults::raw("job.thread_watch");
    assert_eq!(job.str_field("action"), "thread_watch", "not the process watch: a slow sweep cannot delay it");
    assert_eq!(ah_engine::defaults::num("schedule.thread_watch_ms"), 1000);
    assert_eq!(job.get("jitter_ms").and_then(|v| v.as_integer()), Some(0));

    let mut f = machine();
    with_threads(&mut f, 900, 500, 2000, "node /work/a.js", CLAUDE_ENV);
    let mut st = threads::State::default();
    threads::run_with(&mut f, &mut st, &h.to_string_lossy(), &|_, _, _| {}).expect("guard run");
    let mut sw = Sweep::default();
    sw.thread_warns = st.warns.clone();
    let state = h.join("state");
    run_with(&mut f, &mut sw, &state, &h.to_string_lossy(), &|_, _, _| {}).expect("sweep");
    let report: Value = serde_json::from_str(&std::fs::read_to_string(state.join("procwatch-report.json")).expect("report")).expect("json");
    assert!(report["resource"].as_array().expect("warnings").iter().any(|w| w["pid"] == 900 && w["kind"] == "threads_over"));
}

#[test]
fn a_process_that_exits_or_changes_between_the_signals_is_not_forced() {
    let h = kill_home("threads-between");
    let mut f = machine();
    for pid in [920, 921, 922] {
        with_threads(&mut f, pid, 500, 2000, "node /work/a.js", CLAUDE_ENV);
    }
    f.exits_on_signal.insert(920);
    f.recycled_on_signal.insert(921);
    f.execs_on_signal.insert(922);
    let warns = guard(&mut f, &h);
    assert!(f.signals.iter().all(|s| !s.1), "{:?}", f.signals);
    let kind = |pid| warns.iter().find(|w| w.pid == pid).map(|w| w.kind);
    assert_eq!((kind(920), kind(921), kind(922)), (Some("threads_stopped"), Some("threads_stopped"), Some("threads_over")), "{warns:?}");
}

#[test]
fn codex_is_an_ancestor_and_is_known_through_a_link() {
    let h = kill_home("threads-codex");
    let script = h.join("node_modules/@openai/codex/bin/codex.js");
    std::fs::create_dir_all(script.parent().expect("parent")).expect("package dir");
    std::fs::write(&script, "").expect("script");
    let link = h.join("codex");
    std::os::unix::fs::symlink(&script, &link).expect("link");
    let mut f = machine();
    f.rows.push(row(600, 1, DAY, "/usr/local/bin/codex exec"));
    with_threads(&mut f, 930, 600, 2000, "python3 /work/b.py", PLAIN_ENV);
    with_threads(&mut f, 931, 1, 2000, &format!("node {} exec", link.display()), CODEX_ENV);
    guard(&mut f, &h);
    assert_eq!(f.signals, vec![(930, false), (930, true)], "the linked codex itself is left alone");
}

/// The real machine, narrowed to one child of this test: no other process can be counted as a runaway or be signalled.
struct OnlyChild {
    real: RealHost,
    child: u32,
}

impl Host for OnlyChild {
    fn now_s(&self) -> u64 {
        self.real.now_s()
    }
    fn procs(&mut self) -> Vec<ProcRow> {
        self.real.procs()
    }
    fn proc_row(&mut self, pid: u32) -> Option<ProcRow> {
        self.real.proc_row(pid)
    }
    fn fresh_row(&mut self, pid: u32) -> Option<ProcRow> {
        self.real.fresh_row(pid)
    }
    fn environ(&mut self, pid: u32) -> Option<Vec<(String, String)>> {
        self.real.environ(pid)
    }
    fn cwd(&mut self, pid: u32) -> Option<PathBuf> {
        self.real.cwd(pid)
    }
    fn thread_rows(&mut self) -> Vec<ThreadRow> {
        let child = self.child;
        self.real.thread_rows().into_iter().map(|r| ThreadRow { threads: r.threads.filter(|_| r.pid == child).map(|n| n * SCALE), ..r }).collect()
    }
    fn thread_row(&mut self, pid: u32) -> Option<ThreadRow> {
        self.real.thread_row(pid).map(|r| ThreadRow { threads: r.threads.map(|n| n * SCALE), ..r })
    }
    fn probe(&mut self, pid: u32) -> Option<Probe> {
        self.real.probe(pid)
    }
    fn mem(&mut self) -> MemInfo {
        self.real.mem()
    }
    fn space(&self, path: &Path) -> Option<Space> {
        self.real.space(path)
    }
    fn signal(&mut self, pid: u32, forced: bool) -> bool {
        assert_eq!(pid, self.child, "the test signals its own child only");
        self.real.signal(pid, forced)
    }
    fn renice(&mut self, _pid: u32, _nice: i32) -> bool {
        false
    }
    fn sleep_ms(&mut self, ms: u64) {
        self.real.sleep_ms(ms);
    }
}

/// The child's real count (about 40) times this is what the guard sees: far over the shipped stop limit, without a low limit.
const SCALE: u32 = 100;

const PARKED_ENV: &str = "AH_TEST_PARKED_THREADS";

/// Only ever runs as the child of the test below: parks about 40 threads.
#[test]
#[ignore]
fn parked_threads_child() {
    if std::env::var_os(PARKED_ENV).is_none() {
        return;
    }
    let kids: Vec<_> = (0..40).map(|_| std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_secs(60)))).collect();
    for k in kids {
        k.join().ok();
    }
}

#[test]
fn a_real_child_over_the_stop_limit_is_stopped() {
    let h = scratch("threads-real");
    write_settings(&h, json!({"resourceWatch": {"threadsMode": "kill"}}));
    let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--ignored", "--exact", "procwatch_sweep::parked_threads_child"])
        .env(PARKED_ENV, "1")
        .env("CLAUDECODE", "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("child");
    let mut host = OnlyChild { real: RealHost::new(), child: child.id() };
    let started = std::time::Instant::now();
    while host.thread_row(child.id()).and_then(|r| r.threads).is_none_or(|n| n <= 32 * SCALE) && started.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut st = threads::State::default();
    let out = threads::run_with(&mut host, &mut st, &h.to_string_lossy(), &|_, _, _| {});
    let stopped = st.warns.iter().any(|(w, _)| w.kind == "threads_stopped");
    if !stopped {
        child.kill().ok();
    }
    let status = child.wait().expect("wait");
    assert!(stopped, "{out:?} {:?}", st.warns);
    assert!(!status.success());
}
