//! The unit writer and the Node-unit retirement on both platforms, through a recording service manager: what is written, which
//! commands run in which order, what is moved aside (never deleted), and the safety paths (dry run, test guard, still loaded,
//! a retired unit that comes back).
use super::*;
use std::cell::RefCell;

struct Fake {
    os: &'static str,
    guarded: bool,
    calls: RefCell<Vec<String>>,
    /// The exit code for a command line (joined with spaces); 0 when not listed.
    codes: Vec<(String, i32)>,
}

impl Fake {
    fn new(os: &'static str) -> Fake {
        Fake { os, guarded: false, calls: RefCell::new(Vec::new()), codes: Vec::new() }
    }
    fn code(mut self, line: &str, c: i32) -> Fake {
        self.codes.push((line.to_string(), c));
        self
    }
    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

impl Sys for Fake {
    fn os(&self) -> String {
        self.os.to_string()
    }
    fn run(&self, argv: &[String]) -> Option<i32> {
        let line = argv.join(" ");
        self.calls.borrow_mut().push(line.clone());
        Some(self.codes.iter().find(|(l, _)| *l == line).map_or(0, |(_, c)| *c))
    }
    fn guarded(&self) -> bool {
        self.guarded
    }
}

fn scratch(tag: &str) -> PathBuf {
    let d = crate::testtmp::child("test-units", format!("{tag}-{}", std::process::id()));
    crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: cleanup that raced; an absent dir is the goal state
    std::fs::create_dir_all(d.join("home")).unwrap();
    d
}

/// An executable engine binary under `d` (a path with a space, an ampersand and a dollar sign, to exercise the escapes).
fn exe(d: &Path) -> String {
    use std::os::unix::fs::PermissionsExt;
    let dir = d.join("bin & $x");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("ah-engine");
    std::fs::write(&p, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.display().to_string()
}

fn run(sub: Sub, d: &Path, sys: &Fake, duty: &dyn Fn(&str) -> bool, dry: bool) -> Report {
    let ctx = Ctx { home: d.join("home"), state: d.join("state"), exe: exe(d), dry, sys, duty, now_ms: 1_700_000_000_000, supervise: true };
    execute(sub, &ctx)
}

fn none(_: &str) -> bool {
    false
}

fn all(_: &str) -> bool {
    true
}

fn plist(d: &Path, label: &str) -> PathBuf {
    d.join("home/Library/LaunchAgents").join(format!("{label}.plist"))
}

fn retired(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d.join("state/units/retired"))
        .map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

#[test]
fn fill_replaces_each_placeholder_once_and_leaves_unknown_ones() {
    assert_eq!(fill("{a} {b} {c}", &[("a", "{b}"), ("b", "2")]), "{b} 2 {c}");
    assert_eq!(fill("x{", &[]), "x{");
}

#[test]
fn launchd_install_writes_an_escaped_agent_loads_it_and_a_rerun_changes_nothing() {
    let d = scratch("ld-install");
    let sys = Fake::new("macos");
    let r = run(Sub::Install, &d, &sys, &none, false);
    assert!(!r.failed, "{:?}", r.to_json());
    let text = std::fs::read_to_string(plist(&d, "com.anti-hall.engine")).unwrap();
    assert!(text.contains("<string>com.anti-hall.engine</string>"), "{text}");
    assert!(text.contains("bin &amp; $x/ah-engine</string>"), "the path is XML-escaped: {text}");
    assert!(text.contains("<string>serve</string>") && text.contains("<integer>300</integer>") && text.contains("<key>RunAtLoad</key>"), "{text}");
    // the daemon the agent starts gets the allocator tuning in its environment, under each variable the allocator reads
    let conf = defaults::text("daemon.malloc_conf");
    assert!(!conf.is_empty());
    for var in defaults::list("daemon.malloc_conf_vars") {
        assert!(text.contains(&format!("<key>{var}</key>\n    <string>{conf}</string>")), "{var} missing from the agent's environment: {text}");
    }
    assert!(
        text.contains("<key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>"),
        "launchd starts it again after any non-zero exit: {text}"
    );
    assert!(
        text.contains("<key>ThrottleInterval</key>\n  <integer>10</integer>")
            && text.contains(&format!("<string>{}</string>", defaults::text("units.process_type"))),
        "{text}"
    );
    // GH #912: launchd's default open-file limit (256) is not the daemon's; the unit sets both limits to daemon.nofile
    let nofile = defaults::num("daemon.nofile");
    assert!(nofile > 256, "the shipped limit is above launchd's default");
    for key in ["SoftResourceLimits", "HardResourceLimits"] {
        assert!(text.contains(&format!("<key>{key}</key>\n  <dict>\n    <key>NumberOfFiles</key>\n    <integer>{nofile}</integer>")), "{key} missing: {text}");
    }
    assert!(
        text.contains(&format!("<key>{}</key>\n    <string>jemalloc</string>", defaults::text("diagnostics.allocator_env"))),
        "the unit carries the allocator: {text}"
    );
    assert!(text.contains("<key>EnvironmentVariables</key>") && text.find("</array>") < text.find("<key>EnvironmentVariables</key>"), "{text}");
    let p = plist(&d, "com.anti-hall.engine").display().to_string();
    assert_eq!(sys.calls(), vec![format!("launchctl unload {p}"), format!("launchctl load {p}")]);
    // the same bytes and a loaded label: nothing is written and nothing is loaded again
    let sys2 = Fake::new("macos");
    let r = run(Sub::Install, &d, &sys2, &none, false);
    assert_eq!(r.rows[0].action, "unchanged");
    assert_eq!(sys2.calls(), vec!["launchctl list com.anti-hall.engine".to_string()]);
    // not loaded (exit 113): loaded again without rewriting the file
    let sys3 = Fake::new("macos").code("launchctl list com.anti-hall.engine", 113);
    run(Sub::Install, &d, &sys3, &none, false);
    assert_eq!(sys3.calls().len(), 3, "{:?}", sys3.calls());
}

#[test]
fn systemd_install_writes_a_service_and_a_timer_with_quoted_exec_and_enables_the_timer() {
    let d = scratch("sd-install");
    let sys = Fake::new("linux");
    let r = run(Sub::Install, &d, &sys, &none, false);
    assert!(!r.failed, "{:?}", r.to_json());
    let dir = d.join("home/.config/systemd/user");
    let service = std::fs::read_to_string(dir.join("anti-hall-engine.service")).unwrap();
    let e = exe(&d).replace('$', "$$");
    assert!(service.contains(&format!("ExecStart=\"{e}\" \"serve\"")), "{service}");
    let conf = defaults::text("daemon.malloc_conf");
    for var in defaults::list("daemon.malloc_conf_vars") {
        let line = format!("Environment=\"{var}={conf}\"\n");
        assert!(service.contains(&line), "{var} missing from the service environment: {service}");
        assert!(service.find(&line) < service.find("ExecStart="), "{service}");
    }
    assert!(service.contains("Restart=always\nRestartSec=10\nRestartPreventExitStatus=0\nSuccessExitStatus=75\n"), "{service}");
    assert!(service.contains(&format!("LimitNOFILE={}\n", defaults::num("daemon.nofile"))), "the service sets the open-file limit (GH #912): {service}");
    assert!(service.contains("StartLimitIntervalSec=300\nStartLimitBurst=10\n") && service.find("StartLimit") < service.find("[Service]"), "{service}");
    let timer = std::fs::read_to_string(dir.join("anti-hall-engine.timer")).unwrap();
    assert!(timer.contains("OnUnitInactiveSec=300") && timer.contains("WantedBy=timers.target"), "{timer}");
    assert_eq!(sys.calls(), vec!["systemctl --user --version", "systemctl --user daemon-reload", "systemctl --user enable --now anti-hall-engine.timer"]);
}

#[test]
fn without_systemds_user_manager_nothing_is_written_and_the_cron_line_is_offered() {
    let d = scratch("sd-none");
    let sys = Fake::new("linux").code("systemctl --user --version", 1);
    let r = run(Sub::Install, &d, &sys, &none, false);
    assert!(!d.join("home/.config").exists());
    assert!(r.notes.iter().any(|n| n.contains("crontab -e") && n.contains("serve >/dev/null")), "{:?}", r.notes);
}

#[test]
fn a_dry_run_writes_nothing_and_runs_nothing() {
    let d = scratch("dry");
    let sys = Fake::new("macos");
    std::fs::create_dir_all(d.join("home/Library/LaunchAgents")).unwrap();
    std::fs::write(plist(&d, "com.anti-hall.mcp-reaper"), "x").unwrap();
    let r = run(Sub::Heal, &d, &sys, &all, true);
    assert!(sys.calls().is_empty());
    assert!(!plist(&d, "com.anti-hall.engine").exists() && plist(&d, "com.anti-hall.mcp-reaper").exists());
    assert!(!d.join("state").exists() && !d.join("home/.anti-hall").exists(), "no ledger, no marker");
    assert!(r.rows.iter().all(|x| x.outcome == "dry-run" || x.outcome == "ok"), "{:?}", r.to_json());
}

#[test]
fn heal_retires_only_the_node_units_whose_duty_the_engine_runs_and_carries_the_reaper_opt_in() {
    let d = scratch("heal-ld");
    let la = d.join("home/Library/LaunchAgents");
    std::fs::create_dir_all(&la).unwrap();
    for n in [
        "com.anti-hall.mcp-reaper.plist",
        "com.anti-hall.devswarm-supervisor.plist",
        "com.anti-hall.devswarm-ingest.proj-a1.plist",
        "com.anti-hall.devswarm-ingest.proj-b2.plist",
        "com.anti-hall.devswarm-ingest.proj-a1.plist.bak-pathfix-1",
        "com.other.plist",
    ] {
        std::fs::write(la.join(n), n).unwrap();
    }
    let sys = Fake::new("macos")
        .code("launchctl list com.anti-hall.engine", 113)
        .code("launchctl list com.anti-hall.mcp-reaper", 113)
        .code("launchctl list com.anti-hall.devswarm-ingest.proj-a1", 113)
        .code("launchctl list com.anti-hall.devswarm-ingest.proj-b2", 113);
    let duty = |w: &str| w != "devswarm_sup";
    let r = run(Sub::Heal, &d, &sys, &duty, false);
    assert!(!r.failed, "{:?}", r.to_json());
    // the reaper and both ingest units are gone from LaunchAgents and kept in the retired directory; the supervisor stays
    let left: Vec<String> = names_in(&la);
    assert_eq!(
        left,
        vec![
            "com.anti-hall.devswarm-ingest.proj-a1.plist.bak-pathfix-1",
            "com.anti-hall.devswarm-supervisor.plist",
            "com.anti-hall.engine.plist",
            "com.other.plist"
        ]
    );
    assert_eq!(
        retired(&d),
        vec![
            "com.anti-hall.devswarm-ingest.proj-a1.plist.1700000000000",
            "com.anti-hall.devswarm-ingest.proj-b2.plist.1700000000000",
            "com.anti-hall.mcp-reaper.plist.1700000000000"
        ]
    );
    assert!(d.join("home/.anti-hall/ah-engine/units/mcp-reaper.optin").is_file(), "the opt-in is carried over");
    let kept = r.rows.iter().find(|x| x.target.ends_with("devswarm-supervisor.plist")).unwrap();
    assert_eq!((kept.action.as_str(), kept.reason.as_str()), ("keep", "duty not in the engine yet"));
    // each retirement unloads, then checks the label is gone
    let calls = sys.calls();
    let reaper = la.join("com.anti-hall.mcp-reaper.plist").display().to_string();
    let at = calls.iter().position(|c| *c == format!("launchctl unload {reaper}")).unwrap();
    assert_eq!(calls[at + 1], "launchctl list com.anti-hall.mcp-reaper");
    // every acting line is in the ledger with an action id
    let ledger = std::fs::read_to_string(d.join("state/units/ledger.jsonl")).unwrap();
    assert!(ledger.lines().count() >= 6 && ledger.contains("\"action\":\"retire\"") && ledger.contains("\"action_id\""), "{ledger}");
}

#[test]
fn a_node_unit_still_loaded_after_the_unload_keeps_its_file() {
    let d = scratch("still");
    let la = d.join("home/Library/LaunchAgents");
    std::fs::create_dir_all(&la).unwrap();
    std::fs::write(la.join("com.anti-hall.mcp-reaper.plist"), "x").unwrap();
    let sys = Fake::new("macos");
    let r = run(Sub::Heal, &d, &sys, &all, false);
    assert!(la.join("com.anti-hall.mcp-reaper.plist").exists());
    assert!(r.failed && r.rows.iter().any(|x| x.action == "retire" && x.outcome == "failed"), "{:?}", r.to_json());
}

#[test]
fn a_retired_unit_that_comes_back_is_a_mistake_signal_and_is_left_alone() {
    let d = scratch("back");
    let la = d.join("home/Library/LaunchAgents");
    std::fs::create_dir_all(&la).unwrap();
    let p = la.join("com.anti-hall.mcp-reaper.plist");
    std::fs::write(&p, "x").unwrap();
    let sys = Fake::new("macos").code("launchctl list com.anti-hall.mcp-reaper", 113);
    run(Sub::Heal, &d, &sys, &all, false);
    assert!(!p.exists());
    std::fs::write(&p, "reinstalled").unwrap();
    let sys2 = Fake::new("macos").code("launchctl list com.anti-hall.mcp-reaper", 113);
    let r = run(Sub::Heal, &d, &sys2, &all, false);
    assert!(p.exists(), "left alone");
    let m = r.rows.iter().find(|x| x.action == "mistake").expect("a mistake line");
    assert!(m.reason.contains("installed again"), "{}", m.reason);
    assert!(!sys2.calls().iter().any(|c| c.contains("unload") && c.contains("mcp-reaper")), "{:?}", sys2.calls());
    let ledger = std::fs::read_to_string(d.join("state/units/ledger.jsonl")).unwrap();
    assert!(ledger.contains("\"action\":\"mistake\""), "the mistake is in the ledger");
}

#[test]
fn under_the_test_guard_no_command_runs_and_no_node_unit_is_moved() {
    let d = scratch("guard");
    let la = d.join("home/Library/LaunchAgents");
    std::fs::create_dir_all(&la).unwrap();
    std::fs::write(la.join("com.anti-hall.mcp-reaper.plist"), "x").unwrap();
    let mut sys = Fake::new("macos");
    sys.guarded = true;
    let r = run(Sub::Heal, &d, &sys, &all, false);
    assert!(sys.calls().is_empty());
    assert!(la.join("com.anti-hall.mcp-reaper.plist").exists() && plist(&d, "com.anti-hall.engine").exists());
    assert!(r.rows.iter().any(|x| x.outcome == "refused"), "{:?}", r.to_json());
}

#[test]
fn systemd_heal_disables_the_node_timer_moves_both_files_and_reloads() {
    let d = scratch("heal-sd");
    let dir = d.join("home/.config/systemd/user");
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["anti-hall-mcp-reaper.service", "anti-hall-mcp-reaper.timer", "anti-hall-devswarm-ingest-proj.service"] {
        std::fs::write(dir.join(n), n).unwrap();
    }
    let sys = Fake::new("linux")
        .code("systemctl --user is-enabled --quiet anti-hall-mcp-reaper.timer", 1)
        .code("systemctl --user is-enabled --quiet anti-hall-devswarm-ingest-proj.service", 1);
    let duty = |w: &str| w == "mcp_reaper";
    let r = run(Sub::Heal, &d, &sys, &duty, false);
    assert!(!r.failed, "{:?}", r.to_json());
    assert_eq!(retired(&d), vec!["anti-hall-mcp-reaper.service.1700000000000", "anti-hall-mcp-reaper.timer.1700000000000"]);
    assert!(dir.join("anti-hall-devswarm-ingest-proj.service").exists(), "ingest duty not in the engine: kept");
    let calls = sys.calls();
    assert!(calls.contains(&"systemctl --user disable --now anti-hall-mcp-reaper.timer".to_string()), "{calls:?}");
    assert_eq!(calls.last().map(String::as_str), Some("systemctl --user daemon-reload"));
}

#[test]
fn uninstall_unloads_and_moves_the_engine_unit_aside() {
    let d = scratch("uninstall");
    run(Sub::Install, &d, &Fake::new("macos"), &none, false);
    let sys = Fake::new("macos");
    let r = run(Sub::Uninstall, &d, &sys, &none, false);
    assert!(!r.failed);
    assert!(!plist(&d, "com.anti-hall.engine").exists());
    assert_eq!(retired(&d), vec!["com.anti-hall.engine.plist.1700000000000"], "moved, never deleted");
    assert!(sys.calls()[0].starts_with("launchctl unload "));
}

#[test]
fn a_systemd_uninstall_also_stops_the_restart_always_service() {
    let d = scratch("uninstall-sd");
    run(Sub::Install, &d, &Fake::new("linux"), &none, false);
    let sys = Fake::new("linux");
    let r = run(Sub::Uninstall, &d, &sys, &none, false);
    assert!(!r.failed, "{:?}", r.to_json());
    let calls = sys.calls();
    let pos = |c: &str| calls.iter().position(|x| x == c);
    let (timer, service) = (pos("systemctl --user disable --now anti-hall-engine.timer"), pos("systemctl --user stop anti-hall-engine.service"));
    assert!(timer.is_some() && service.is_some() && timer < service, "timer disabled, then the service stopped: {calls:?}");
    assert!(service < pos("systemctl --user daemon-reload"), "stopped before the files move: {calls:?}");
}

#[test]
fn an_os_without_a_service_manager_gets_a_note_and_nothing_else() {
    let d = scratch("other");
    let sys = Fake::new("freebsd");
    let r = run(Sub::Heal, &d, &sys, &all, false);
    assert!(sys.calls().is_empty() && r.rows.is_empty() && r.notes.len() == 1);
}

#[test]
fn a_missing_engine_binary_writes_nothing() {
    let d = scratch("nobin");
    let sys = Fake::new("macos");
    let ctx = Ctx {
        home: d.join("home"),
        state: d.join("state"),
        exe: d.join("none").display().to_string(),
        dry: false,
        sys: &sys,
        supervise: true,
        duty: &none,
        now_ms: 1,
    };
    let r = execute(Sub::Install, &ctx);
    assert!(r.failed && !plist(&d, "com.anti-hall.engine").exists() && sys.calls().is_empty());
}

#[test]
fn with_supervision_off_the_unit_is_the_interval_only_one() {
    let d = scratch("unsup");
    let exe = exe(&d);
    let ld = engine_files_with(Manager::Launchd, &d.join("home"), &exe, false);
    assert!(!ld[0].1.contains("KeepAlive") && !ld[0].1.contains("ThrottleInterval") && ld[0].1.contains("<key>StartInterval</key>"), "{}", ld[0].1);
    let sd = engine_files_with(Manager::Systemd, &d.join("home"), &exe, false);
    assert!(!sd[0].1.contains("Restart") && !sd[0].1.contains("StartLimit") && sd[0].1.contains("ExecStart="), "{}", sd[0].1);
    // the supervised text is the interval-only text plus the supervision blocks, nothing else changes
    let on = engine_files_with(Manager::Launchd, &d.join("home"), &exe, true);
    assert_ne!(on[0].1, ld[0].1);
    assert!(on[0].1.contains("<key>RunAtLoad</key>") && on[0].1.contains("<key>StartInterval</key>"));
}

#[test]
fn an_older_interval_only_unit_is_rewritten_with_a_backup_kept_once_and_found_by_the_doctor_check() {
    let d = scratch("upgrade");
    let home = d.join("home");
    let exe = exe(&d);
    let p = plist(&d, "com.anti-hall.engine");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let old = engine_files_with(Manager::Launchd, &home, &exe, false)[0].1.clone();
    std::fs::write(&p, &old).unwrap();
    assert_eq!(crate::setup::supervise::unsupervised_file(Manager::Launchd, &home), Some(p.clone()), "found without running any command");
    let sys = Fake::new("macos");
    let r = run(Sub::Install, &d, &sys, &none, false);
    assert!(!r.failed, "{:?}", r.to_json());
    let bak = d.join("state/units/retired/com.anti-hall.engine.plist.bak");
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), old, "the older unit is kept in the retired directory");
    assert!(!PathBuf::from(format!("{}.bak", p.display())).exists(), "no second plist with the same Label is left in LaunchAgents");
    assert!(std::fs::read_to_string(&p).unwrap().contains("<key>KeepAlive</key>"));
    assert_eq!(crate::setup::supervise::unsupervised_file(Manager::Launchd, &home), None, "repaired");
    assert!(r.rows.iter().any(|row| row.action == "backup"), "{:?}", r.to_json());
    // a later rewrite never replaces the first backup
    std::fs::write(&p, "changed by the owner").unwrap();
    run(Sub::Install, &d, &Fake::new("macos"), &none, false);
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), old, "the backup is written once");
    // a dry run changes nothing
    std::fs::write(&p, &old).unwrap();
    let before = std::fs::read(&p).unwrap();
    run(Sub::Install, &d, &Fake::new("macos"), &none, true);
    assert_eq!(std::fs::read(&p).unwrap(), before);
}

#[test]
fn a_supervised_unit_that_differs_from_what_the_engine_writes_is_found_and_a_current_one_is_not() {
    let d = scratch("differs");
    let home = d.join("home");
    let exe = crate::setup::supervise::engine_exe_for_tests(&home);
    let p = plist(&d, "com.anti-hall.engine");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let current = engine_files_with(Manager::Launchd, &home, &exe, true)[0].1.clone();
    std::fs::write(&p, &current).unwrap();
    assert_eq!(crate::setup::supervise::unit_differs_for_tests(Manager::Launchd, &home), None, "a current unit is not reported");
    std::fs::write(&p, current.replace("</dict>\n</plist>", "<key>X</key><string>y</string></dict>\n</plist>")).unwrap();
    assert_eq!(crate::setup::supervise::unit_differs_for_tests(Manager::Launchd, &home), Some(p.clone()), "a changed supervised unit is reported");
    std::fs::write(&p, engine_files_with(Manager::Launchd, &home, &exe, false)[0].1.clone()).unwrap();
    assert_eq!(crate::setup::supervise::unit_differs_for_tests(Manager::Launchd, &home), None, "the interval-only unit has its own finding");
}

#[test]
fn with_no_unit_file_there_is_nothing_to_repair() {
    let d = scratch("nounit");
    assert_eq!(crate::setup::supervise::unsupervised_file(Manager::Launchd, &d.join("home")), None);
    assert_eq!(crate::setup::supervise::unsupervised_file(Manager::Systemd, &d.join("home")), None);
}

/// True when `prog` runs (`--version` exits 0).
fn have(prog: &str, args: &[&str]) -> bool {
    std::process::Command::new(prog).args(args).stdin(std::process::Stdio::null()).output().is_ok_and(|o| o.status.success())
}

/// The rendered systemd units load clean: `systemd-analyze verify --user` finds no unknown key, section or bad value. Linux CI only
/// (skips with a printed reason elsewhere or without the tool).
#[test]
fn the_rendered_systemd_units_pass_systemd_analyze_verify() {
    if !cfg!(target_os = "linux") || !have("systemd-analyze", &["--version"]) {
        println!("skipped: needs Linux with systemd-analyze");
        return;
    }
    let d = scratch("sd-verify");
    let exe = d.join("ah-engine");
    std::fs::write(&exe, "#!/bin/sh\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let files = engine_files_with(Manager::Systemd, &d.join("home"), &exe.display().to_string(), true);
    let mut paths = Vec::new();
    for (p, text) in &files {
        let to = d.join(p.file_name().unwrap());
        std::fs::write(&to, text).unwrap();
        paths.push(to);
    }
    let out = std::process::Command::new("systemd-analyze").arg("verify").arg("--user").args(&paths).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    for bad in ["Unknown key", "Unknown section", "Unknown lvalue", "Invalid", "Failed to parse", "Assignment outside"] {
        assert!(!said.contains(bad), "systemd-analyze verify said {bad:?}:\n{said}");
    }
}

/// The restart properties of the supervised service behave as designed under a real user manager: a stub that exits 75 (the
/// daemon's status after an outside SIGTERM) is started again, and one that exits 0 ends the unit. Linux CI only; skips without
/// a user bus.
#[test]
fn a_transient_unit_with_the_supervised_properties_restarts_after_75_and_stops_after_0() {
    if !cfg!(target_os = "linux") || !have("systemd-run", &["--version"]) || !have("systemctl", &["--user", "show-environment"]) {
        println!("skipped: needs Linux with systemd-run and a user manager bus");
        return;
    }
    let d = scratch("sd-run");
    let count = d.join("count");
    let stub = d.join("stub.sh");
    std::fs::write(&stub, format!("#!/bin/sh\necho x >> '{c}'\n[ \"$(wc -l < '{c}')\" -ge 2 ] && exit 0\nexit 75\n", c = count.display())).unwrap();
    let mut cmd = std::process::Command::new("systemd-run");
    cmd.args(["--user", "--wait", "--collect", "--quiet", "-p", "RuntimeMaxSec=60"]);
    // the properties are the ones the unit template carries, with a short wait before the restart
    for line in defaults::text("units.service_supervise_service").replace("{restart_sec}", "1").lines() {
        cmd.arg("-p").arg(line);
    }
    let out = cmd.arg("/bin/sh").arg(&stub).output().unwrap();
    assert!(out.status.success(), "systemd-run: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 2, "started again once after 75, not after 0");
}

#[test]
fn the_launchd_unit_sends_its_output_to_a_file_in_the_state_dir_not_to_dev_null() {
    let home = Path::new("/h");
    let text = engine_files_with(Manager::Launchd, home, "/bin/ah", true).remove(0).1;
    let want = format!("<key>StandardErrorPath</key>\n  <string>{}</string>", unit_log_path(home).display());
    assert!(text.contains(&want) && !text.contains("/dev/null"), "{text}");
    assert!(unit_log_path(home).starts_with("/h/.anti-hall"), "{}", unit_log_path(home).display());
}

/// T-355: after the engine binary is swapped, an installed and loaded LaunchAgent is unloaded and loaded again (the service
/// manager registers the new binary); its file is not rewritten.
#[test]
fn a_refresh_reloads_an_installed_and_loaded_launch_agent_without_rewriting_it() {
    let d = scratch("refresh-loaded");
    run(Sub::Install, &d, &Fake::new("macos"), &none, false);
    let before = std::fs::read(plist(&d, "com.anti-hall.engine")).unwrap();
    let sys = Fake::new("macos");
    let r = run(Sub::Refresh, &d, &sys, &none, false);
    assert!(!r.failed, "{:?}", r.to_json());
    let p = plist(&d, "com.anti-hall.engine").display().to_string();
    assert_eq!(sys.calls(), vec!["launchctl list com.anti-hall.engine".to_string(), format!("launchctl unload {p}"), format!("launchctl load {p}")]);
    assert_eq!(std::fs::read(plist(&d, "com.anti-hall.engine")).unwrap(), before, "the unit file is left as it is");
    // the load failed: the refresh says so
    let bad = Fake::new("macos").code(&format!("launchctl load {p}"), 5);
    assert!(run(Sub::Refresh, &d, &bad, &none, false).failed);
}

/// T-355: a refresh never loads a unit the owner did not install or left unloaded, runs nothing under the test guard, and does
/// nothing on systemd (which keeps no record of the binary it starts).
#[test]
fn a_refresh_leaves_an_absent_unloaded_or_guarded_unit_and_systemd_alone() {
    let d = scratch("refresh-skip");
    let absent = Fake::new("macos");
    let r = run(Sub::Refresh, &d, &absent, &none, false);
    assert!(absent.calls().is_empty() && r.rows.is_empty() && r.notes.len() == 1 && !r.failed, "{:?}", r.to_json());
    run(Sub::Install, &d, &Fake::new("macos"), &none, false);
    let unloaded = Fake::new("macos").code("launchctl list com.anti-hall.engine", 113);
    let r = run(Sub::Refresh, &d, &unloaded, &none, false);
    assert_eq!(unloaded.calls(), vec!["launchctl list com.anti-hall.engine".to_string()], "probed, never loaded");
    assert!(r.rows.is_empty() && r.notes.len() == 1 && !r.failed);
    let mut guarded = Fake::new("macos");
    guarded.guarded = true;
    let r = run(Sub::Refresh, &d, &guarded, &none, false);
    assert!(guarded.calls().is_empty() && r.rows.is_empty() && r.notes.len() == 1 && !r.failed);
    let sd = Fake::new("linux");
    let r = run(Sub::Refresh, &d, &sd, &none, false);
    assert!(sd.calls().is_empty() && r.rows.is_empty() && r.notes.len() == 1 && !r.failed);
}

#[test]
fn a_refresh_runs_only_for_a_swap_of_the_binary_the_unit_runs() {
    let d = scratch("refresh-other-bin");
    let unit = d.join("home/.anti-hall/ah-engine/bin/ah-engine");
    let other = d.join("custom/bin/ah-engine");
    for f in [&unit, &other] {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "bin").unwrap();
    }
    let link = d.join("link-to-unit");
    std::os::unix::fs::symlink(&unit, &link).unwrap();
    assert!(is_unit_binary(&unit, &unit));
    assert!(is_unit_binary(&link, &unit), "the same file by another path is the unit's binary");
    assert!(!is_unit_binary(&other, &unit), "an install into another engine directory is not the unit's binary");
    assert!(!is_unit_binary(&d.join("absent"), &unit) && !is_unit_binary(&unit, &d.join("absent")));
    // a swap elsewhere never reaches the service manager: one note, nothing run, not a failure
    let r = refresh_after_swap(&other, true);
    assert!(r.rows.is_empty() && r.notes.len() == 1 && !r.failed, "{:?}", r.to_json());
}

/// T-355 rollback: after an install refresh unloaded the agent and failed to load it, the rollback's reload loads the installed
/// agent although the probe says it is not loaded, and says when that load fails too. A plain refresh still leaves it alone.
#[test]
fn a_rollback_reload_loads_an_agent_the_failed_refresh_left_unloaded() {
    let d = scratch("reload-unloaded");
    run(Sub::Install, &d, &Fake::new("macos"), &none, false);
    let p = plist(&d, "com.anti-hall.engine").display().to_string();
    let unloaded = || Fake::new("macos").code("launchctl list com.anti-hall.engine", 113).code(&format!("launchctl unload {p}"), 5);
    let sys = unloaded();
    let r = run(Sub::Reload, &d, &sys, &none, false);
    assert!(!r.failed, "the unload of an unloaded agent fails harmlessly: {:?}", r.to_json());
    assert_eq!(sys.calls(), vec!["launchctl list com.anti-hall.engine".to_string(), format!("launchctl unload {p}"), format!("launchctl load {p}")]);
    let bad = unloaded().code(&format!("launchctl load {p}"), 5);
    assert!(run(Sub::Reload, &d, &bad, &none, false).failed, "the load failed again: said");
    let plain = unloaded();
    let r = run(Sub::Refresh, &d, &plain, &none, false);
    assert!(!r.failed && plain.calls().len() == 1, "a plain refresh leaves an unloaded agent alone");
}
