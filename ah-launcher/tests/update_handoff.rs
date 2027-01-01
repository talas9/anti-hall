//! `ah-hook update --auto` hands the verified build to the new engine's install routine, which finishes DETACHED (the job runs under
//! the daemon being replaced). The stage and the update lock must outlive the updater process until the routine is done with them
//! (T-360 item 6). Scratch HOME and plugin root only; the engine is a shell script that waits for the test's go-file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn exe(p: &Path, body: &str) {
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn sha256(p: &Path) -> String {
    let o = Command::new("shasum")
        .args(["-a", "256"])
        .arg(p)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

/// The routine contract keys Lane B ships in routine.toml. Only the ones the shipped file does not already hold are appended
/// (a duplicate table would make the whole file unparseable); against an older plugin they are what adds the hand-off.
pub fn add_handoff_keys(e: &Env) {
    e.ensure_keys(
        "routine.toml",
        &[
            ("routine.flag_lock_held", "\"--lock-held\""),
            ("routine.flag_handoff", "\"--handoff\""),
            ("routine.handoff_stage_prefix", "\"stage.\""),
            ("routine.lock_token_file", "\"holder\""),
            ("routine.flag_channel", "\"--channel\""),
        ],
    );
}

/// A stable release `ah-engine-v3.0.0` served from files: its archive holds `engine_body` as `ah-engine`.
fn serve_release(e: &Env, engine_body: &str) -> PathBuf {
    let top = "ah-engine-v3.0.0-x86_64-unknown-linux-gnu";
    let pkg = e.path("pkg");
    std::fs::create_dir_all(pkg.join(top)).unwrap();
    exe(&pkg.join(top).join("ah-engine"), engine_body);
    let files = e.path("downloads");
    std::fs::create_dir_all(&files).unwrap();
    let tgz = files.join("release.tar.gz");
    assert!(
        Command::new("tar")
            .arg("-czf")
            .arg(&tgz)
            .arg("-C")
            .arg(&pkg)
            .arg(top)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(
        files.join("releases"),
        r#"[{"tag_name":"ah-engine-v3.0.0"}]"#,
    )
    .unwrap();
    std::fs::write(
        files.join("SHA256SUMS"),
        format!("{}  release.tar.gz\n", sha256(&tgz)),
    )
    .unwrap();
    let fetch = e.script(
        "fetch",
        &format!(
            "echo \"$1\" >> '{}'\ncp '{}/'\"$1\" \"$2\"",
            e.path("fetched.log").display(),
            files.display()
        ),
    );
    e.set(
        "updater.curl_cmd_test",
        &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", fetch.display()),
    );
    e.set("updater.releases_url", "\"releases\"");
    e.set("updater.download_url", "\"{name}\"");
    e.set("updater.asset_name", "\"release.tar.gz\"");
    e.set("updater.attest_cmd", "[\"true\"]");
    files
}

fn auto_update(e: &Env) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_ah-hook"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &e.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1")
        .env("AH_ENGINE_AUTO_UPDATE", "stable")
        .arg("--plugin-root")
        .arg(&e.root)
        .arg("update")
        .args(["--auto", "--no-restart"])
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ),
    )
}

/// The detached routine reads the stage and holds the update lock after `ah-hook update --auto` has exited. Before T-360 the
/// updater's Drop removed its scratch directory (with the stage in it) and the lock the moment it returned, so the routine found
/// no stage, and a second update could start under it.
/// A release engine whose install routine waits for the go-file, then writes what it saw (args, stage, lock, holder) to `seen`.
fn routine_engine(e: &Env, features: &str) -> (PathBuf, PathBuf, PathBuf, String) {
    let go = e.path("go");
    let seen = e.path("routine-saw");
    let lock = e.state.join("update.lock");
    let engine = format!(
        r#"#!/bin/sh
if [ "$1" = version ] && [ "$2" = --json ]; then echo '{{"version":"3.0.0","features":[{features}]}}'; exit 0; fi
[ "$1" = version ] && {{ echo 3.0.0; exit 0; }}
[ "$1" = doctor ] && exit 0
if [ "$1" = update ] && [ "$2" = --from-local ]; then
  stage="$3"
  i=0
  while [ ! -f '{go}' ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done
  {{
    echo "args=$*"
    echo "blocked=[$({blocked})]"
    [ -d "$stage" ] && [ -f "$stage/ah-engine" ] && echo stage=present || echo stage=missing
    [ -d '{lock}' ] && echo lock=held || echo lock=free
    [ -f '{lock}/holder' ] && echo "holder=$(cat '{lock}/holder')" || echo holder=none
  }} > '{seen}.tmp'
  mv '{seen}.tmp' '{seen}'
  exit 0
fi
exit 0
"#,
        blocked = common::BLOCKED_SIGNALS,
        go = go.display(),
        lock = lock.display(),
        seen = seen.display()
    );
    (go, seen, lock, engine)
}

#[test]
fn the_detached_routine_still_has_its_stage_and_the_lock_after_the_updater_exits() {
    let e = Env::new("uh-handoff-race");
    add_handoff_keys(&e);
    std::fs::write(e.root.join("ah-engine.lock"), r#"{"version":"3.0.0"}"#).unwrap();
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("ah-engine"),
        "#!/bin/sh\n[ \"$1\" = version ] && echo 1.0.0\nexit 0\n",
    );
    let (go, seen, lock, engine) = routine_engine(&e, r#""install-routine","routine_handoff""#);
    serve_release(&e, &engine);
    let (code, out) = auto_update(&e);
    assert_eq!(code, 0, "{out}");
    // the updater has exited: only now may the routine look at what it was handed
    std::fs::write(&go, "").unwrap();
    assert!(
        common::wait_until(Duration::from_secs(40), || seen.is_file()),
        "the detached routine never reported: {out}"
    );
    let saw = std::fs::read_to_string(&seen).unwrap();
    assert!(
        saw.contains("blocked=[]"),
        "the routine started with signals blocked (T-1230): {saw}"
    );
    assert!(
        saw.contains("stage=present"),
        "the routine lost its stage: {saw}\n{out}"
    );
    assert!(
        saw.contains("lock=held"),
        "the update lock was released under the routine: {saw}\n{out}"
    );
    assert!(
        saw.contains("--handoff") && saw.contains(&format!("--lock-held {}", lock.display())),
        "the routine was not told it owns the hand-off: {saw}"
    );
    assert!(
        saw.contains("--channel stable"),
        "the routine was not told the channel: {saw}"
    );
    assert!(
        saw.lines().any(|l| l.starts_with("holder=")
            && l.split_whitespace().count() == 2
            && l != "holder=none"),
        "the lock carries no holder token: {saw}"
    );
}

/// A manual update on a real terminal (a pty that is the client's controlling terminal).
struct Terminal {
    child: std::process::Child,
    keys: std::fs::File,
    screen: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
}

impl Terminal {
    fn update(e: &Env, before: &str) -> Terminal {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::process::CommandExt;
        let (mut m, mut s) = (-1, -1);
        // SAFETY: openpty fills the two descriptors; the optional arguments may be null.
        let rc = unsafe {
            libc::openpty(
                &mut m,
                &mut s,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0);
        // SAFETY: two descriptors openpty just gave this process.
        let (master, slave) = unsafe { (std::fs::File::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            // SAFETY: marks an own descriptor close-on-exec, so no child keeps the terminal open by accident.
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let mut c = Command::new("/bin/sh");
        c.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &e.home)
            .env("AH_ENGINE_TEST_HOOKS", "1")
            .env("AH_WRAPPER_TEST", "1")
            .args(["-c", &format!("{before} exec \"$@\""), "sh"])
            .arg(env!("CARGO_BIN_EXE_ah-hook"))
            .arg("--plugin-root")
            .arg(&e.root)
            .args(["update", "--channel", "stable", "--no-restart"])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        // SAFETY: only async-signal-safe calls: a new session whose controlling terminal is stdin.
        unsafe {
            c.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = c.spawn().unwrap();
        drop(c); // the parent's copies of the terminal side
        let screen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut from, to) = (master.try_clone().unwrap(), screen.clone());
        std::thread::spawn(move || {
            use std::io::Read;
            let mut b = [0u8; 4096];
            while let Ok(n @ 1..) = from.read(&mut b) {
                to.lock().unwrap().extend_from_slice(&b[..n]);
            }
        });
        Terminal {
            child,
            keys: master,
            screen,
        }
    }

    fn shows(&self, text: &str) -> bool {
        String::from_utf8_lossy(&self.screen.lock().unwrap()).contains(text)
    }

    fn all(&self) -> String {
        String::from_utf8_lossy(&self.screen.lock().unwrap()).into_owned()
    }
}

/// A manual update whose install routine says so on the terminal, waits for the go-file and says so again.
fn manual_kit(tag: &str) -> (Env, PathBuf, PathBuf, PathBuf) {
    let e = Env::new(tag);
    add_handoff_keys(&e);
    std::fs::write(e.root.join("ah-engine.lock"), r#"{"version":"3.0.0"}"#).unwrap();
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("ah-engine"),
        "#!/bin/sh\n[ \"$1\" = version ] && echo 1.0.0\nexit 0\n",
    );
    let (go, seen, lock, engine) = routine_engine(&e, r#""install-routine","routine_handoff""#);
    let engine = engine
        .replacen("  i=0\n", "  i=0\n  echo ROUTINE-RUNS\n", 1)
        .replacen(
            "  exit 0\nfi\nexit 0",
            "  echo ROUTINE-DONE\n  exit 0\nfi\nexit 0",
            1,
        );
    assert!(engine.contains("RUNS") && engine.contains("DONE"));
    serve_release(&e, &engine);
    (e, go, seen, lock)
}

/// A manual update: the client waits for the routine, whose lines reach the terminal although it runs in its own process group.
#[test]
fn a_manual_update_shows_the_routine_and_waits_for_it() {
    let (e, go, seen, lock) = manual_kit("uh-manual");
    let mut t = Terminal::update(&e, "");
    let limit = Duration::from_secs(40);
    assert!(
        common::wait_until(limit, || t.shows("ROUTINE-RUNS")),
        "{}",
        t.all()
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        t.child.try_wait().unwrap().is_none(),
        "it waits: {}",
        t.all()
    );
    std::fs::write(&go, "").unwrap();
    assert!(t.child.wait().unwrap().success(), "{}", t.all());
    assert!(seen.is_file());
    assert!(
        common::wait_until(limit, || t.shows("ROUTINE-DONE")),
        "{}",
        t.all()
    );
    assert!(!lock.exists(), "the update lock is given back");
}

/// Ctrl-C ends the client, never the routine in the middle of replacing files.
#[test]
fn ctrl_c_does_not_cut_the_install_routine() {
    use std::io::Write;
    let (e, go, seen, _lock) = manual_kit("uh-ctrl-c");
    let mut t = Terminal::update(&e, "");
    let limit = Duration::from_secs(40);
    assert!(
        common::wait_until(limit, || t.shows("ROUTINE-RUNS")),
        "{}",
        t.all()
    );
    t.keys.write_all(b"\x03").unwrap();
    assert_eq!(t.child.wait().unwrap().code(), Some(130), "{}", t.all());
    std::thread::sleep(Duration::from_millis(300));
    std::fs::write(&go, "").unwrap();
    assert!(
        common::wait_until(Duration::from_secs(10), || seen.is_file()),
        "Ctrl-C killed the install routine: {}",
        t.all()
    );
    let saw = std::fs::read_to_string(&seen).unwrap();
    assert!(saw.contains("stage=present"), "{saw}");
}

/// The update lock when its prepared folder cannot be made (a leftover that cannot be cleared): taken the older way, with its holder.
#[test]
fn the_update_lock_falls_back_to_the_older_way() {
    let (e, go, seen, _lock) = manual_kit("uh-lock-fallback");
    let stray = format!("mkdir -p '{}/update.lock.new.'$$/stray;", e.state.display());
    let mut t = Terminal::update(&e, &stray);
    std::fs::write(&go, "").unwrap();
    assert!(t.child.wait().unwrap().success(), "{}", t.all());
    let saw = std::fs::read_to_string(&seen).unwrap();
    assert!(
        saw.contains("lock=held") && !saw.contains("holder=none"),
        "{saw}\n{}",
        t.all()
    );
}

/// P1-2/P2-a: an install routine without the hand-off feature (an older engine) is passed none of the hand-off flags (no --channel,
/// --lock-held or --handoff, which it would refuse), the stage is not moved out, and the scratch directory holding it outlives the
/// updater so the detached routine still finds it.
#[test]
fn a_routine_without_the_handoff_feature_gets_no_handoff_flags() {
    let e = Env::new("uh-handoff-legacy");
    add_handoff_keys(&e);
    std::fs::write(e.root.join("ah-engine.lock"), r#"{"version":"3.0.0"}"#).unwrap();
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("ah-engine"),
        "#!/bin/sh\n[ \"$1\" = version ] && echo 1.0.0\nexit 0\n",
    );
    let (go, seen, _lock, engine) = routine_engine(&e, r#""install-routine""#);
    serve_release(&e, &engine);
    let (code, out) = auto_update(&e);
    assert_eq!(code, 0, "{out}");
    std::fs::write(&go, "").unwrap();
    assert!(
        common::wait_until(Duration::from_secs(40), || seen.is_file()),
        "the detached routine never reported: {out}"
    );
    let saw = std::fs::read_to_string(&seen).unwrap();
    let args = saw
        .lines()
        .find(|l| l.starts_with("args="))
        .unwrap_or_default();
    for flag in ["--channel", "--lock-held", "--handoff"] {
        assert!(
            !args.contains(flag),
            "{flag} passed to an older routine: {saw}"
        );
    }
    assert!(args.contains("--auto"), "{saw}");
    assert!(
        saw.contains("stage=present"),
        "the routine lost its stage: {saw}\n{out}"
    );
    let moved = std::fs::read_dir(&e.state)
        .unwrap()
        .filter_map(Result::ok)
        .any(|d| d.file_name().to_string_lossy().starts_with("stage."));
    assert!(!moved, "no hand-off, so no stage is moved out: {saw}");
}
