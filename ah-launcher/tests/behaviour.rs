//! End-to-end behaviour of the `ah-hook` launcher against fake engines, one section per hardening item. Every test runs the
//! real binary with a scratch HOME and a scratch plugin root; none touches the live engine, ~/.claude or the network.
//! The edge-case table in THIN-LAUNCHER.md names these tests.

mod common;

use common::*;
use std::io::Write;
use std::os::unix::net::UnixListener;
use std::time::Duration;

const PAYLOAD: &[u8] =
    b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"ls\"}}";

/// A fake engine that records its argv and payload and answers with `body`.
fn engine(env: &Env, body: &str) -> std::path::PathBuf {
    let args = env.path("args");
    let payload = env.path("payload");
    env.script(
        "engine.sh",
        &format!(
            "echo \"$*\" >>{}\ncat >{}\n{body}",
            args.display(),
            payload.display()
        ),
    )
}

// ---------------------------------------------------------------------------------------------------------------------------
// 1. never panic: every internal failure lets the hook through
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn panic_is_caught_and_fails_open_with_one_stderr_line() {
    let env = Env::new("panic");
    let e = engine(&env, "exit 0");
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_LAUNCHER_FAULT", "panic")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.out.is_empty());
    assert_eq!(o.err.lines().count(), 1, "{}", o.err);
    assert!(o.err.contains("launcher internal failure"), "{}", o.err);
    assert!(
        env.log().contains("internal panic"),
        "failure path writes the log: {}",
        env.log()
    );
}

#[test]
fn no_event_argument_fails_open() {
    let env = Env::new("noevent");
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_ah-hook"));
    c.env_clear()
        .env("HOME", &env.home)
        .env("AH_ENGINE_TEST_HOOKS", "1");
    let o = env.run_with(c, |_| {});
    assert_eq!(o.code, 0);
    assert!(o.out.is_empty());
}

#[test]
fn stdout_and_stderr_closed_does_not_panic() {
    let env = Env::new("closedfds");
    let e = engine(&env, "echo out; echo err >&2; exit 0");
    let c0 = env.command("PreToolUse", &[], Some(&e), &[]);
    // the shell closes our stdout and stderr before exec: every write fails with EBADF
    let mut c = std::process::Command::new("sh");
    c.arg("-c")
        .arg(format!("exec {} >&- 2>&-", shell_words(&c0)))
        .env_clear();
    for (k, v) in c0.get_envs() {
        if let Some(v) = v {
            c.env(k, v);
        }
    }
    let o = env.run_with(c, |mut si| {
        let _ = si.write_all(PAYLOAD);
    });
    assert_eq!(
        o.code, 0,
        "a closed stdout/stderr must not turn into a crash"
    );
}

fn shell_words(c: &std::process::Command) -> String {
    let mut v = vec![c.get_program().to_string_lossy().into_owned()];
    v.extend(c.get_args().map(|a| a.to_string_lossy().into_owned()));
    v.iter()
        .map(|w| format!("'{}'", w.replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn engine_block_passes_through_and_internal_failure_never_blocks() {
    let env = Env::new("block");
    let e = engine(&env, "echo denied >&2; exit 2");
    let o = env.run("PreToolUse", PAYLOAD, Some(&e), &[]);
    assert_eq!((o.code, o.err.trim()), (2, "denied"));
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[("AH_LAUNCHER_FAULT", "panic")],
    );
    assert_eq!(o.code, 0, "an internal failure is not a block");
}

// ---------------------------------------------------------------------------------------------------------------------------
// 2. timeouts on every step
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn hung_engine_is_killed_at_the_deadline() {
    let env = Env::new("hung");
    let pid = env.path("pid");
    let e = engine(&env, &format!("echo $$ >{}\nexec sleep 60", pid.display()));
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 0);
    assert!(o.ms < 4000, "ms={}", o.ms);
    assert!(
        wait_until(Duration::from_secs(2), || !alive(pid_from(&pid).unwrap())),
        "engine group killed"
    );
    assert!(
        env.log().contains("engine_timed"),
        "failure path is logged: {}",
        env.log()
    );
}

/// T-1230: the launcher blocks HUP, INT and TERM for its own signal thread. The engine must start with none of them blocked, or it
/// ignores the first signal of every timeout and always waits for the kill.
#[test]
fn the_engine_starts_with_no_signal_blocked() {
    let env = Env::new("mask");
    let e = engine(&env, &format!("echo \"blocked=[$({BLOCKED_SIGNALS})]\""));
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!(o.code, 0, "{}", o.err);
    let out = String::from_utf8_lossy(&o.out);
    assert!(out.contains("blocked=[]"), "{out}");
}

#[test]
fn stopped_engine_is_killed_not_waited_for() {
    let env = Env::new("stopped");
    let pid = env.path("pid");
    let e = engine(
        &env,
        &format!("echo $$ >{}\nkill -STOP $$\nexit 0", pid.display()),
    );
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1000")],
    );
    assert_eq!(o.code, 0);
    assert!(o.ms < 4000, "ms={}", o.ms);
    assert!(
        wait_until(Duration::from_secs(2), || !alive(pid_from(&pid).unwrap())),
        "SIGSTOPped engine killed"
    );
}

#[test]
fn host_that_never_finishes_the_payload_is_cut_off_at_the_idle_timeout() {
    let env = Env::new("idle");
    env.set("launcher.stdin_idle_ms", "300");
    let e = engine(&env, "exit 0");
    let mut cmd = env.command("UserPromptSubmit", &[], Some(&e), &[]);
    let o = env.run_with(
        std::mem::replace(&mut cmd, std::process::Command::new("true")),
        |mut si| {
            let _ = si.write_all(b"{\"partial\":");
            std::thread::sleep(Duration::from_millis(2500)); // stdin stays open, no more data
        },
    );
    assert_eq!(o.code, 0);
    assert!(
        o.ms < 2200,
        "launcher did not wait for the host: ms={}",
        o.ms
    );
    assert_eq!(
        env.read("payload"),
        "{\"partial\":",
        "the engine got what had arrived"
    );
}

#[test]
fn engine_that_stops_reading_stalls_the_write_for_at_most_the_write_timeout() {
    let env = Env::new("stall");
    env.set("launcher.write_timeout_ms", "200");
    let e2 = env.script("noread.sh", "sleep 1.5\nexit 0"); // never reads its input
    let big = pattern(8 << 20);
    let o = env.run(
        "UserPromptSubmit",
        &big,
        Some(&e2),
        &[("AH_HOOK_TIMEOUT_MS", "4000")],
    );
    assert_eq!(o.code, 0);
    assert!(env.diag().contains("write_timeout=1"), "{}", env.diag());
    assert!(o.ms < 3500, "ms={}", o.ms);
}

#[test]
fn wall_clock_backstop_fires_when_the_launcher_itself_hangs() {
    let env = Env::new("wall");
    // the planned path holds the late wait of a slow engine; the shipped one alone would put the alarm 100 ms before the limit below
    env.set("client.slow_fallback_max_ms", "300");
    let e = engine(&env, "exit 0");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_LAUNCHER_FAULT", "hang"), ("AH_HOOK_TIMEOUT_MS", "300")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.err.contains("time limit"), "{}", o.err);
    assert!(
        o.ms >= 600 && o.ms < 4000,
        "alarm at the planned path plus the margin: ms={}",
        o.ms
    );
}

// ---------------------------------------------------------------------------------------------------------------------------
// 3. retry only a failed start
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn engine_is_started_exactly_once_even_when_it_times_out_after_the_write() {
    let env = Env::new("once");
    let e = engine(&env, "sleep 30");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "1500")],
    );
    assert_eq!(o.code, 0);
    assert_eq!(
        env.read("args").lines().count(),
        1,
        "no retry after the request was written: {}",
        env.read("args")
    );
}

#[test]
fn transient_start_failure_is_retried_a_bounded_number_of_times_then_fails_open() {
    use std::os::unix::process::CommandExt;
    let env = Env::new("eagain");
    env.set("launcher.spawn_retry_max", "3");
    env.set("launcher.spawn_backoff_base_ms", "10");
    env.set("launcher.spawn_backoff_cap_ms", "20");
    let e = engine(&env, "exit 0");
    let mut cmd = env.command("UserPromptSubmit", &[], Some(&e), &[]);
    // the launcher may start no further process: its fork() fails with EAGAIN, a transient start failure
    // SAFETY: setrlimit is async-signal-safe and runs in the child between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            let one = libc::rlimit {
                rlim_cur: 1,
                rlim_max: 1,
            };
            libc::setrlimit(libc::RLIMIT_NPROC, &one);
            Ok(())
        });
    }
    let o = env.run_with(cmd, |mut si| {
        let _ = si.write_all(PAYLOAD);
    });
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.out.is_empty());
    let d = env.diag();
    assert!(
        d.contains("spawn_retries=3") && d.contains("spawn_fail=1"),
        "{d}"
    );
    assert!(
        !env.path("args").exists(),
        "the engine never started, so nothing was retried after a write"
    );
    assert!(env.log().contains("engine_spawn_failed"), "{}", env.log());
    assert!(o.ms < 3000, "ms={}", o.ms);
}

// ---------------------------------------------------------------------------------------------------------------------------
// 4. streaming I/O, fixed buffers
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn hundred_megabyte_payload_streams_through_with_flat_memory() {
    let env = Env::new("huge");
    let sum = env.path("sum");
    let e = env.script("sum.sh", &format!("cksum >{}\nexit 0", sum.display()));
    let data = pattern(100 << 20);
    let expect = {
        let tmp = env.path("expect.bin");
        std::fs::write(&tmp, &data).unwrap();
        let o = std::process::Command::new("cksum")
            .arg(&tmp)
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout)
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let o = env.run(
        "UserPromptSubmit",
        &data,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "20000")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    let got = env.read("sum");
    assert_eq!(
        got.split_whitespace().take(2).collect::<Vec<_>>().join(" "),
        expect,
        "every byte arrived"
    );
    let peak: usize = env
        .diag()
        .split("mem_peak=")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("mem_peak in the diag line");
    assert!(
        peak < 4 << 20,
        "heap stayed flat: peak {peak} for a 100 MB payload"
    );
}

#[test]
fn payload_bytes_are_passed_exactly_invalid_json_and_non_utf8_included() {
    let env = Env::new("bytes");
    let e = engine(&env, "exit 0");
    for (name, bytes) in [
        ("invalid_json", b"{\"tool_name\": ".to_vec()),
        (
            "non_utf8",
            b"\xff\xfe{\"session_id\":\"\xc3\x28\"}\x00tail".to_vec(),
        ),
        ("empty", Vec::new()),
        ("not_json_at_all", b"hello\nworld".to_vec()),
    ] {
        let o = env.run("UserPromptSubmit", &bytes, Some(&e), &[]);
        assert_eq!(o.code, 0, "{name}");
        assert_eq!(
            std::fs::read(env.path("payload")).unwrap(),
            bytes,
            "{name}: the engine decides what is invalid"
        );
    }
}

#[test]
fn stdin_hard_limit_stops_reading_and_counts() {
    let env = Env::new("stdinhard");
    env.set("launcher.stdin_soft_bytes", "1048576");
    env.set("launcher.stdin_hard_bytes", "3145728");
    let e = engine(&env, "exit 0");
    let o = env.run(
        "UserPromptSubmit",
        &pattern(6 << 20),
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "5000")],
    );
    assert_eq!(o.code, 0);
    let got = std::fs::metadata(env.path("payload")).unwrap().len();
    assert_eq!(got, 3 << 20, "the engine got exactly the hard limit");
    let d = env.diag();
    assert!(
        d.contains("stdin_hard=1") && d.contains("stdin_soft=1"),
        "{d}"
    );
}

#[test]
fn stdin_closed_before_any_data_is_an_empty_payload() {
    let env = Env::new("stdinclosed");
    let e = engine(&env, "exit 0");
    let mut c = env.command("UserPromptSubmit", &[], Some(&e), &[]);
    c.stdin(std::process::Stdio::null());
    let o = c
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(std::fs::metadata(env.path("payload")).unwrap().len(), 0);
}

#[test]
fn an_engine_that_hands_a_large_call_back_is_answered_with_one_notice_and_no_runner() {
    let env = Env::new("replay");
    // the retired shell wrapper must never be started: a marker would show it
    let marker = env.path("runner-ran");
    std::fs::write(
        env.root.join("hooks/ah-hook.sh"),
        format!("touch {}\nexit 0\n", marker.display()),
    )
    .unwrap();
    let e = env.script("defer.sh", "exit 75"); // defers without reading anything
    let data = pattern(5 << 20);
    let o = env.run(
        "UserPromptSubmit",
        &data,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "5000")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.out.is_empty(), "no answer is invented");
    assert_eq!(
        o.err.matches("handed the call back").count(),
        1,
        "one notice: {}",
        o.err
    );
    assert!(!marker.exists(), "no shell runner is started");
}

#[test]
fn a_guard_event_the_engine_hands_back_goes_through_with_the_notice_and_starts_no_runner() {
    let env = Env::new("nospool");
    let marker = env.path("runner-ran");
    std::fs::write(
        env.root.join("hooks/ah-hook.sh"),
        format!("touch {}\nexit 0\n", marker.display()),
    )
    .unwrap();
    let e = env.script("defer.sh", "exit 75");
    let data = pattern(5 << 20);
    for event in ["PreToolUse", "UserPromptSubmit"] {
        let o = env.run(event, &data, Some(&e), &[("AH_HOOK_TIMEOUT_MS", "5000")]);
        assert_eq!(o.code, 0, "{event}: {}", o.err);
        if event == "PreToolUse" {
            // the notice is once per session
            assert!(o.err.contains("handed the call back"), "{event}: {}", o.err);
        }
    }
    assert!(!marker.exists(), "no shell runner is started");
}

// ---------------------------------------------------------------------------------------------------------------------------
// 5. limits on the launcher itself
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn cpu_hard_limit_stops_a_spinning_launcher_and_fails_open() {
    let env = Env::new("cpu");
    env.set("launcher.cpu_hard_s", "1");
    let e = engine(&env, "exit 0");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[
            ("AH_LAUNCHER_FAULT", "spin"),
            ("AH_HOOK_TIMEOUT_MS", "8000"),
        ],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.err.contains("CPU limit"), "{}", o.err);
    assert!(o.ms < 6000, "ms={}", o.ms);
}

#[test]
fn memory_hard_limit_stops_a_growing_launcher_and_fails_open() {
    let env = Env::new("mem");
    env.set("launcher.mem_soft_bytes", "8388608");
    env.set("launcher.mem_hard_bytes", "20971520");
    let e = engine(&env, "exit 0");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_LAUNCHER_FAULT", "alloc")],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(o.err.contains("memory limit"), "{}", o.err);
}

#[test]
fn soft_limits_warn_and_count_without_changing_the_outcome() {
    let env = Env::new("soft");
    env.set("launcher.mem_soft_bytes", "1");
    env.set("launcher.cpu_soft_ms", "1");
    let e = engine(&env, "echo fine; exit 0");
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!(
        (o.code, String::from_utf8_lossy(&o.out).trim().to_string()),
        (0, "fine".into())
    );
    assert!(env.diag().contains("mem_soft=1"), "{}", env.diag());
    assert!(
        env.log().contains("soft_limit"),
        "a soft hit is logged: {}",
        env.log()
    );
}

#[test]
fn many_concurrent_cold_start_hooks_ask_for_one_daemon_start() {
    let env = Env::new("cold");
    std::fs::create_dir_all(&env.state).unwrap();
    let kicks = env.path("kicks");
    let e = env.script(
        "cold.sh",
        &format!(
            "cat >/dev/null\ncase \"$*\" in *ColdStartKick*) echo kick >>{}; exit 0;; esac\nexit 0",
            kicks.display()
        ),
    );
    let sock = env.state.join("e.sock");
    // the "daemon" comes up 400 ms after the first start request
    let kicks2 = kicks.clone();
    let daemon = std::thread::spawn(move || {
        assert!(wait_until(Duration::from_secs(5), || kicks2.exists()));
        std::thread::sleep(Duration::from_millis(400));
        let l = UnixListener::bind(&sock).unwrap();
        std::thread::sleep(Duration::from_secs(4));
        drop(l);
    });
    let mut handles = Vec::new();
    for i in 0..8 {
        let (envdir, root, home, engine_path) = (
            env.dir.clone(),
            env.root.clone(),
            env.home.clone(),
            e.clone(),
        );
        handles.push(std::thread::spawn(move || {
            let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_ah-hook"));
            c.env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home)
                .env("AH_ENGINE_TEST_HOOKS", "1")
                .env("AH_WRAPPER_TEST", "1")
                .env("AH_ENGINE_BIN", &engine_path)
                .arg("PreToolUse")
                .arg("--plugin-root")
                .arg(&root)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let _ = &envdir;
            let mut ch = c.spawn().unwrap();
            let mut si = ch.stdin.take().unwrap();
            let _ = si.write_all(format!("{{\"session_id\":\"s{i}\"}}").as_bytes());
            drop(si);
            ch.wait_with_output().unwrap().status.code()
        }));
    }
    let codes: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    daemon.join().unwrap();
    assert!(codes.iter().all(|c| *c == Some(0)), "{codes:?}");
    assert_eq!(
        env.read("kicks").lines().count(),
        1,
        "one start request for eight cold hooks"
    );
}

#[test]
fn a_daemon_that_died_right_after_a_start_request_is_asked_for_again_at_once() {
    let env = Env::new("stale");
    std::fs::create_dir_all(&env.state).unwrap();
    let kicks = env.path("kicks");
    let e = env.script(
        "stale.sh",
        &format!(
            "cat >/dev/null\ncase \"$*\" in *ColdStartKick*) echo kick >>{}; exit 0;; esac\nexit 0",
            kicks.display()
        ),
    );
    // a start request only a moment old (younger than client.cold_guard_wait_ms) ...
    std::fs::write(
        env.state.join("launcher.spawns"),
        format!(
            "{}\n",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    // ... and the daemon it started has died since: its socket file (newer than the request) is left behind, nobody listens on it
    drop(UnixListener::bind(env.state.join("e.sock")).unwrap());
    let o = env.run("PreToolUse", PAYLOAD, Some(&e), &[]);
    assert_eq!(o.code, 0, "{}", o.err);
    assert_eq!(
        env.read("kicks").lines().count(),
        1,
        "a dead daemon is asked for at once, not waited for: {}",
        o.err
    );
}

#[test]
fn crash_loop_window_stops_the_start_requests() {
    let env = Env::new("loop");
    std::fs::create_dir_all(&env.state).unwrap();
    env.set("launcher.crashloop_max", "2");
    env.set("client.cold_guard_wait_ms", "1500");
    env.set("client.cold_guard_poll_ms", "50");
    let kicks = env.path("kicks");
    let e = env.script(
        "cold.sh",
        &format!(
            "cat >/dev/null\ncase \"$*\" in *ColdStartKick*) echo kick >>{}; exit 0;; esac\nexit 0",
            kicks.display()
        ),
    );
    for i in 0..5 {
        std::thread::sleep(Duration::from_millis(1600)); // each ask is no longer fresh
        let o = env.run(
            "PreToolUse",
            format!("{{\"session_id\":\"c{i}\"}}").as_bytes(),
            Some(&e),
            &[("AH_HOOK_TIMEOUT_S", "6"), ("AH_HOOK_TIMEOUT_MS", "800")],
        );
        assert_eq!(o.code, 0, "{}", o.err);
    }
    assert_eq!(
        env.read("kicks").lines().count(),
        2,
        "the window allows two starts, then the launcher stops asking"
    );
    assert!(
        env.diag().contains("kick_skipped=1") || env.log().contains("cold_kick_tripped"),
        "{}",
        env.log()
    );
}

// ---------------------------------------------------------------------------------------------------------------------------
// 6. telemetry rides in the request, no per-call file write
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn counters_travel_to_the_engine_in_the_environment() {
    let env = Env::new("stats");
    let seen = env.path("stats");
    let e = env.script(
        "stats.sh",
        &format!(
            "cat >/dev/null\nprintf '%s' \"$AH_LAUNCHER_STATS\" >{}",
            seen.display()
        ),
    );
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!(o.code, 0);
    let s = env.read("stats");
    assert!(
        s.starts_with("v=1;")
            && s.contains(&format!("prefix={}", PAYLOAD.len()))
            && s.contains("host=claude"),
        "{s}"
    );
}

#[test]
fn a_successful_call_writes_no_launcher_file() {
    let env = Env::new("nowrite");
    let e = engine(&env, "echo ok; exit 0");
    for _ in 0..3 {
        let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
        assert_eq!(o.code, 0);
    }
    let listing: Vec<String> = std::fs::read_dir(&env.state)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        listing.iter().all(|n| !n.starts_with("launcher.")),
        "no per-call telemetry file: {listing:?}"
    );
}

#[test]
fn the_failure_path_appends_a_bounded_log_line() {
    let env = Env::new("faillog");
    let e = env.script("silent.sh", "cat >/dev/null\nexit 1"); // no done mark: an engine failure
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!(o.code, 0);
    assert!(env.log().contains("engine_silent_exit"), "{}", env.log());
}

#[test]
fn a_fail_open_the_engine_reported_in_its_reply_is_counted_and_logged() {
    let env = Env::new("foreply");
    // A rolling upgrade can deliver either marker format. Keep the daemon ID when supplied.
    let e = env.script(
        "fo.sh",
        "cat >/dev/null\nprintf 'reason=deadline_cut check=agent-scan\\nreason=deadline_cut check=command request_id=123-4 command_class=git-destroy\\n' >> \"$AH_ENGINE_FAIL_OPEN_FILE\"\n: > \"$AH_ENGINE_DONE_FILE\"\nexit 0",
    );
    let o = env.run(
        "PreToolUse",
        br#"{"tool_name":"Bash","tool_input":{"command":"git stash clear"}}"#,
        Some(&e),
        &[],
    );
    assert_eq!(o.code, 0, "{}", o.err);
    let log = env.log();
    let legacy = log
        .lines()
        .find(|l| l.contains("engine_fail_open") && l.contains("check=agent-scan"))
        .unwrap();
    assert!(
        legacy.contains("request_id=") && legacy.ends_with("command_class=git-destroy"),
        "{legacy}"
    );
    assert!(
        log.contains("check=command request_id=123-4 command_class=git-destroy"),
        "{log}"
    );
    assert!(!log.contains("stash clear"), "{log}");
    // and nothing is left behind in the run directory
    let quiet = env.script(
        "quiet.sh",
        "cat >/dev/null\n: > \"$AH_ENGINE_DONE_FILE\"\nexit 0",
    );
    let before = env.log();
    env.run("UserPromptSubmit", PAYLOAD, Some(&quiet), &[]);
    assert_eq!(
        env.log(),
        before,
        "a call that did not fail open adds nothing to the log"
    );
}

#[test]
fn fail_open_markers_follow_the_shipped_template_and_empty_class() {
    let env = Env::new("custom-marker");
    env.edit_toml("wire.toml", |text| text.replace("value = \"none\"", "value = \"read\"")
        .replace("reason={reason} check={check} request_id={request_id} command_class={command_class}",
                 "why={reason} guard={check} id={request_id} class={command_class}"));
    let custom = env.script("custom-fo.sh",
        "cat >/dev/null\nprintf 'guard=command why=busy id=42\\n' >> \"$AH_ENGINE_FAIL_OPEN_FILE\"\n: > \"$AH_ENGINE_DONE_FILE\"\nexit 0");
    let result = env.run(
        "PreToolUse",
        br#"{"tool_name":"Bash","tool_input":{"command":"git status"}}"#,
        Some(&custom),
        &[],
    );
    assert_eq!(result.code, 0);
    assert!(
        env.log()
            .contains("why=busy guard=command id=42 class=read"),
        "{} {} {}",
        env.log(),
        result.err,
        env.diag()
    );
}

// ---------------------------------------------------------------------------------------------------------------------------
// 7. --selftest
// ---------------------------------------------------------------------------------------------------------------------------

fn selftest(env: &Env, engine: Option<&std::path::Path>) -> Out {
    let args: Vec<String> = engine
        .map(|e| vec!["--engine".to_string(), e.display().to_string()])
        .unwrap_or_default();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    env.run_args("--selftest", &refs, b"", None, &[])
}

#[test]
fn selftest_passes_with_good_config_engine_and_limits() {
    let env = Env::new("st-ok");
    let e = env.script("ver.sh", "echo ah-engine test-build");
    let o = selftest(&env, Some(&e));
    assert_eq!(o.code, 0, "{}", o.err);
    for check in ["config", "socket", "engine", "limits"] {
        assert!(o.err.contains(&format!("ok {check}")), "{}", o.err);
    }
}

#[test]
fn selftest_fails_for_each_kind_of_insanity() {
    let good = Env::new("st-good");
    let ok_engine = good.script("ver.sh", "echo v1");
    // missing engine binary
    assert_eq!(selftest(&good, Some(&good.path("no-such-engine"))).code, 1);
    // an engine whose version check fails
    let bad = good.script("bad.sh", "exit 3");
    let o = selftest(&good, Some(&bad));
    assert_eq!(o.code, 1);
    assert!(o.err.contains("FAIL engine"), "{}", o.err);
    // a hung engine is cut off by the selftest timeout
    good.set("launcher.selftest_engine_timeout_ms", "300");
    let hang = good.script("hang.sh", "sleep 30");
    let t = std::time::Instant::now();
    assert_eq!(selftest(&good, Some(&hang)).code, 1);
    assert!(t.elapsed() < Duration::from_secs(3));
    // not executable
    let plain = good.path("plain");
    std::fs::write(&plain, "x").unwrap();
    assert_eq!(selftest(&good, Some(&plain)).code, 1);
    // corrupt binary (not an executable format)
    let corrupt = good.script("corrupt.sh", "true");
    std::fs::write(&corrupt, b"\x7fELF-not-really\x00\x01\x02").unwrap();
    assert_eq!(selftest(&good, Some(&corrupt)).code, 1);

    // incoherent limits: soft above hard
    let e1 = Env::new("st-limits");
    e1.set("launcher.mem_soft_bytes", "99999999999");
    let eng = e1.script("ver.sh", "echo v1");
    let o = selftest(&e1, Some(&eng));
    assert_eq!(o.code, 1);
    assert!(o.err.contains("FAIL config"), "{}", o.err);
    // invalid TOML
    let e2 = Env::new("st-toml");
    e2.edit_toml("engine.toml", |_| "[[[ nope".into());
    let eng = e2.script("ver.sh", "echo v1");
    assert_eq!(selftest(&e2, Some(&eng)).code, 1);
    // socket path too long for sockaddr_un
    let e3 = Env::new("st-sock");
    let long = e3.dir.join("x".repeat(120));
    std::fs::create_dir_all(&long).unwrap();
    let eng = e3.script("ver.sh", "echo v1");
    let mut c = e3.command(
        "--selftest",
        &["--engine", &eng.display().to_string()],
        None,
        &[],
    );
    c.env("HOME", &long).env("AH_ENGINE_TEST_HOOKS", "1");
    let o = e3.run_with(c, |_| {});
    assert_eq!(o.code, 1);
    assert!(o.err.contains("FAIL socket"), "{}", o.err);
    // HOME unset: no state directory
    let mut c = e3.command(
        "--selftest",
        &["--engine", &eng.display().to_string()],
        None,
        &[],
    );
    c.env_remove("HOME");
    let o = e3.run_with(c, |_| {});
    assert_eq!(o.code, 1);
    assert!(o.err.contains("FAIL socket"), "{}", o.err);
    let _ = ok_engine;
}

// ---------------------------------------------------------------------------------------------------------------------------
// 8. a SIGKILLed launcher leaves no engine behind
// ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn sigkilled_launcher_takes_its_hung_engine_and_run_dir_with_it() {
    let env = Env::new("orphan");
    let pid = env.path("pid");
    let e = engine(&env, &format!("echo $$ >{}\nexec sleep 120", pid.display()));
    let mut cmd = env.command(
        "UserPromptSubmit",
        &[],
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "60000")],
    );
    let mut child = env.spawn(&mut cmd);
    child.stdin.take().unwrap().write_all(PAYLOAD).unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || pid_from(&pid).is_some()),
        "engine started"
    );
    let engine_pid = pid_from(&pid).unwrap();
    let run_dir = env
        .home
        .join(".anti-hall/tmp")
        .join(format!("ah-launch.{}", child.id()));
    assert!(
        run_dir.is_dir(),
        "the launcher's run dir exists while it runs"
    );
    // SAFETY: SIGKILL to the child we spawned.
    unsafe { libc::kill(child.id() as i32, libc::SIGKILL) };
    let _ = child.wait();
    assert!(
        wait_until(Duration::from_secs(3), || !alive(engine_pid)),
        "the hung engine was killed by the watcher"
    );
    assert!(
        wait_until(Duration::from_secs(3), || !run_dir.exists()),
        "the watcher removed the run dir"
    );
}

#[test]
fn a_normally_finished_call_leaves_no_watcher_kill_behind() {
    let env = Env::new("nokill");
    let e = engine(&env, "exit 0");
    let by = common::Reaped::new(
        std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap(),
    ); // a bystander in its own group
    let o = env.run("UserPromptSubmit", PAYLOAD, Some(&e), &[]);
    assert_eq!(o.code, 0);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        alive(by.id() as i32),
        "the watcher stood down (D byte) and killed nothing"
    );
    let mut by = by;
    let _ = by.kill();
    let _ = by.wait();
}

// ---------------------------------------------------------------------------------------------------------------------------
// 9. the wait-marker race (LAUNCHER-RCA): a finished answer is never dropped, soft walls are per event
// ---------------------------------------------------------------------------------------------------------------------------

/// The engine writes its answer and the done mark, then drops the wait marker, then needs a while to exit (telemetry flush):
/// at the budget instant only the done mark exists. The launcher used to look for the wait marker alone, kill the engine and
/// drop the captured answer.
#[test]
fn a_done_mark_without_the_wait_marker_extends_the_budget_and_the_answer_is_delivered() {
    let env = Env::new("race");
    let e = engine(
        &env,
        ": >\"$AH_ENGINE_WAIT_FILE\"\nsleep 0.2\nprintf ANSWER\n: >\"$AH_ENGINE_DONE_FILE\"\nrm -f \"$AH_ENGINE_WAIT_FILE\"\nsleep 0.8\nexit 0",
    );
    let o = env.run(
        "SessionStart",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "700")],
    );
    assert_eq!(
        (o.code, o.out.as_slice()),
        (0, b"ANSWER".as_slice()),
        "{}",
        env.log()
    );
    assert!(
        !env.log().contains("engine_timed") && !env.diag().contains("engine_timed"),
        "no timeout may be logged for a call that answered: {} {}",
        env.log(),
        env.diag()
    );
}

/// An engine that answered but does not leave before the hard deadline is cut, and what it printed is still delivered.
#[test]
fn an_answered_engine_cut_at_the_hard_deadline_still_delivers_its_output() {
    let env = Env::new("race-cut");
    let e = engine(
        &env,
        "printf ANSWER\n: >\"$AH_ENGINE_DONE_FILE\"\nexec sleep 60",
    );
    let o = env.run(
        "SessionStart",
        PAYLOAD,
        Some(&e),
        &[
            ("AH_HOOK_TIMEOUT_MS", "1500"),
            ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "2500"),
        ],
    );
    assert_eq!(
        (o.code, o.out.as_slice()),
        (0, b"ANSWER".as_slice()),
        "{}",
        env.log()
    );
    assert!(!env.log().contains("engine_timed"), "{}", env.log());
}

/// An engine that has written its block and its done mark but leaves only within the grace after the hard deadline: the block counts.
/// A TERM at the deadline would end it before its exit code, and the refused call would go through.
#[test]
fn a_block_answered_before_the_hard_deadline_still_blocks() {
    let env = Env::new("race-block");
    let e = engine(
        &env,
        "printf REFUSED >&2\n: >\"$AH_ENGINE_DONE_FILE\"\nsleep 3\nexit 2",
    );
    let o = env.run(
        "PreToolUse",
        PAYLOAD,
        Some(&e),
        &[
            ("AH_HOOK_TIMEOUT_MS", "1000"),
            ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "1500"),
            ("AH_KILL_GRACE_S", "5"),
        ],
    );
    assert!(o.ms >= 1500, "past the hard deadline: {}", o.ms);
    assert_eq!((o.code, o.err.as_str()), (2, "REFUSED"), "{}", env.log());
}

/// Settings of the late-answer tests: the engine is past its hard deadline at 1.2 s and gets the usual short grace. No cold
/// start: its kick would run the fake engine once more, without a done mark.
const LATE: &[(&str, &str)] = &[
    ("AH_ENGINE_NOSPAWN", "1"),
    ("AH_HOOK_TIMEOUT_MS", "800"),
    ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", "1200"),
];
const PUSH: &[u8] = b"{\"session_id\":\"s-1\",\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"git push --force origin main\"}}";

/// T-1236: the engine writes its exit code into the done mark, so the answer counts although the engine never leaves: a block stays a
/// block, and an allow is never turned into a hold, not even for a risky command with advice on stderr.
#[test]
fn the_exit_code_in_the_done_mark_is_the_answer_of_an_engine_that_never_leaves() {
    for (name, code, input) in [
        ("mark-block", 2, PAYLOAD),
        ("mark-allow", 0, PUSH),
        ("mark-own-code", 1, PAYLOAD),
    ] {
        let env = Env::new(name);
        let e = engine(
            &env,
            &format!("printf TEXT >&2\nprintf {code} >\"$AH_ENGINE_DONE_FILE\"\nexec sleep 60"),
        );
        let o = env.run("PreToolUse", input, Some(&e), LATE);
        assert!(o.ms < 20_000, "{name}: the engine was cut: {}", o.ms);
        assert_eq!(
            (o.code, o.err.as_str()),
            (code, "TEXT"),
            "{name}: {}",
            env.log()
        );
    }
}

/// T-1236: an engine that fails after its answer (a panic in the bookkeeping, a signal) does not take the answer back.
#[test]
fn a_failure_after_the_done_mark_does_not_take_a_block_back() {
    for (name, end) in [
        ("mark-then-defer", "exit 75"),
        ("mark-then-kill", "kill -9 $$"),
    ] {
        let env = Env::new(name);
        let e = engine(
            &env,
            &format!("printf REFUSED >&2\nprintf 2 >\"$AH_ENGINE_DONE_FILE\"\n{end}"),
        );
        let o = env.run("PreToolUse", PAYLOAD, Some(&e), &[]);
        assert_eq!(
            (o.code, o.err.as_str()),
            (2, "REFUSED"),
            "{name}: {}",
            env.log()
        );
    }
}

/// T-1236: the answer may land between the look at the mark and the TERM of the hard deadline: it is found after the kill.
#[test]
fn an_answer_given_while_the_engine_is_being_stopped_still_counts() {
    let env = Env::new("mark-at-term");
    let e = engine(
        &env,
        ": >\"$AH_ENGINE_WAIT_FILE\"\ntrap 'printf REFUSED >&2; printf 2 >\"$AH_ENGINE_DONE_FILE\"; exec sleep 60' TERM\nwhile :; do sleep 0.05 & wait $!; done",
    );
    let mut envs = LATE.to_vec();
    envs.push(("AH_KILL_GRACE_S", "2"));
    let o = env.run("PreToolUse", PAYLOAD, Some(&e), &envs);
    assert_eq!((o.code, o.err.as_str()), (2, "REFUSED"), "{}", env.log());
}

/// T-1236: a mark without a readable code (an older engine) does not say whether the text on stderr was a block. A risky command is
/// then held like any call without an answer; a read goes through with the output, and so does a call the engine said nothing about on
/// stderr: a block by exit code always gives its reason there, and a block in the JSON answer is delivered as it is.
#[test]
fn a_done_mark_without_a_code_holds_only_a_risky_call_that_may_have_been_refused() {
    const DENY: &str = r#"{"hookSpecificOutput":{"permissionDecision":"deny"}}"#;
    for (name, mark, input, out, err, held) in [
        ("empty-risky", "", PUSH, "", "TEXT", true),
        ("odd-risky", "2x", PUSH, "", "TEXT", true),
        ("big-risky", "900", PUSH, "", "TEXT", true),
        ("empty-read", "", PAYLOAD, "", "TEXT", false),
        ("empty-silent", "", PUSH, "", "", false),
        ("empty-json", "", PUSH, DENY, "", false),
    ] {
        let env = Env::new(name);
        let e = engine(
            &env,
            &format!(
                "printf '{out}'\nprintf '{err}' >&2\nprintf '{mark}' >\"$AH_ENGINE_DONE_FILE\"\nexec sleep 60"
            ),
        );
        let o = env.run("PreToolUse", input, Some(&e), LATE);
        if held {
            assert_eq!(o.code, 2, "{name}: {} {}", o.err, env.log());
            assert!(
                o.err.starts_with(err) && o.err.contains("too risky"),
                "{name}: {}",
                o.err
            );
            // the hold says why and what to do about it
            assert!(
                o.err.contains("did not finish in time") && o.err.contains("repeat the call"),
                "{name}: {}",
                o.err
            );
        } else {
            assert_eq!(
                (o.code, o.out.as_slice(), o.err.as_str()),
                (0, out.as_bytes(), err),
                "{name}: {}",
                env.log()
            );
        }
    }
}

/// T-1236: an engine that refused and left something open behind it (a process in its group, or a pipe held by one outside it) is
/// still a block, with its reason; the log says which of the two it was. Anything but a block is dropped as before.
#[test]
fn a_block_of_an_engine_that_leaves_something_open_still_blocks() {
    const IN_GROUP: &str = "sleep 30 >/dev/null 2>&1 &";
    // in its own session before the engine leaves, and holding only the engine's stdout
    const OUTSIDE: &str = "perl -MPOSIX -e 'pipe R, W; if (fork) { close W; <R>; exit 0 } setsid; close STDERR; close R; close W; sleep 3'";
    for (name, mark, helper, exit, at, code) in [
        ("group-exit", "", IN_GROUP, 2, "group", 2),
        ("group-mark", "2", IN_GROUP, 0, "group", 2),
        ("pipes-exit", "", OUTSIDE, 2, "pipes", 2),
        ("pipes-mark", "2", OUTSIDE, 0, "pipes", 2),
        ("group-allow", "0", IN_GROUP, 0, "group", 0),
        ("pipes-allow", "0", OUTSIDE, 0, "pipes", 0),
    ] {
        let env = Env::new(name);
        let e = engine(
            &env,
            &format!(
                "printf REFUSED >&2\nprintf '{mark}' >\"$AH_ENGINE_DONE_FILE\"\n{helper}\nexit {exit}"
            ),
        );
        let o = env.run(
            "PreToolUse",
            PAYLOAD,
            Some(&e),
            &[("AH_ENGINE_NOSPAWN", "1"), ("AH_KILL_GRACE_S", "1")],
        );
        let log = env.log();
        assert_eq!(o.code, code, "{name}: {} {log}", o.err);
        assert!(
            log.contains(&format!("engine_group_alive event=PreToolUse at={at}")),
            "{name}: {log}"
        );
        if code == 2 {
            assert_eq!(o.err, "REFUSED", "{name}: {log}");
        }
    }
}

/// A helper in its own session before the engine leaves, which holds the engine's stdout (`STDERR` closed) or its stderr for `secs`.
fn outside(closed: &str, secs: u32) -> String {
    format!(
        "perl -MPOSIX -e 'pipe R, W; if (fork) {{ close W; <R>; exit 0 }} setsid; close {closed}; close R; close W; sleep {secs}'"
    )
}

/// T-1236 review: a block whose reason does not arrive (a helper holds the engine's stderr) still says why: a host may take an exit
/// 2 with nothing on stderr for a broken hook.
#[test]
fn a_block_whose_reason_does_not_arrive_still_gives_one() {
    let held = outside("STDOUT", 3);
    let both = format!("sleep 30 >/dev/null 2>&1 &\n{held}");
    for (name, helper, at, input, says) in [
        ("blank-pipes-risky", &held, "pipes", PUSH, "git-push"),
        ("blank-group-risky", &both, "group", PUSH, "git-push"),
        ("blank-pipes", &held, "pipes", PAYLOAD, "fail closed"),
        ("blank-group", &both, "group", PAYLOAD, "fail closed"),
    ] {
        let env = Env::new(name);
        let e = engine(
            &env,
            &format!("printf REFUSED >&2\nprintf 2 >\"$AH_ENGINE_DONE_FILE\"\n{helper}\nexit 2"),
        );
        let o = env.run(
            "PreToolUse",
            input,
            Some(&e),
            &[("AH_ENGINE_NOSPAWN", "1"), ("AH_KILL_GRACE_S", "1")],
        );
        let log = env.log();
        assert!(
            log.contains(&format!("engine_group_alive event=PreToolUse at={at}")),
            "{name}: {log}"
        );
        assert_eq!(o.code, 2, "{name}: {} {log}", o.err);
        assert!(o.err.contains(says), "{name}: {:?}", o.err);
    }
}

/// T-1236 review: stdout gets the same two drain times as stderr, so a JSON block, a context and the allow of a risky call that end
/// late are delivered. An allow whose stdout never ends stays held when the call is risky: a JSON block may be in it.
#[test]
fn a_late_stdout_is_delivered_within_twice_the_drain_time() {
    const BLOCK: &str = r#"{"decision":"block","reason":"no"}"#;
    const CONTEXT: &str =
        r#"{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"A"}}"#;
    for (name, event, input, out, drain, code) in [
        ("late-json-block", "Stop", PAYLOAD, BLOCK, "2000", 0),
        (
            "late-context",
            "UserPromptSubmit",
            PAYLOAD,
            CONTEXT,
            "2000",
            0,
        ),
        ("late-allow-risky", "PreToolUse", PUSH, "", "2000", 0),
        ("no-end-risky", "PreToolUse", PUSH, "", "100", 2),
    ] {
        let env = Env::new(name);
        env.set("launcher.io_drain_ms", drain);
        let e = engine(
            &env,
            &format!(
                "printf '{out}'\nprintf 0 >\"$AH_ENGINE_DONE_FILE\"\n{}\nexit 0",
                outside("STDERR", 3)
            ),
        );
        let o = env.run(event, input, Some(&e), &[("AH_ENGINE_NOSPAWN", "1")]);
        let log = env.log();
        assert_eq!(
            (o.code, String::from_utf8_lossy(&o.out).as_ref()),
            (code, out),
            "{name}: {} {log}",
            o.err
        );
        assert_eq!(
            log.contains("engine_group_alive"),
            code == 2,
            "{name}: {log}"
        );
    }
}

/// No marker at all: the call is cut at the budget, and the log line now says how long the launcher had run.
#[test]
fn engine_timed_logs_the_wall_time() {
    let env = Env::new("timed-wall");
    let e = engine(&env, "exec sleep 60");
    let o = env.run(
        "UserPromptSubmit",
        PAYLOAD,
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "400")],
    );
    assert_eq!(o.code, 0);
    let log = env.log();
    let line = log
        .lines()
        .find(|l| l.contains("engine_timed"))
        .unwrap_or_else(|| panic!("no engine_timed line: {log}"));
    let wall: u128 = line
        .split("wall_ms=")
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("no wall_ms in {line}"));
    assert!((400..4000).contains(&wall), "{line}");
}

/// #969 review: a late wait longer than what is left of the call's outer bound (here 3 s) is shortened to that rest less both kill
/// graces and the wall margin, so the engine is cut and the fallback runs inside the bound (before: the wait ran to the bound itself
/// and the backstop fired first); a late wait that fits is untouched.
#[test]
fn a_late_wait_past_the_outer_bound_is_shortened_so_the_fallback_runs_inside_it() {
    let wall_of = |env: &Env| -> u128 {
        let log = env.log();
        let line = log
            .lines()
            .find(|l| l.contains("engine_timed"))
            .unwrap_or_else(|| panic!("no engine_timed line: {log}"));
        line.split("wall_ms=")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("no wall_ms in {line}"))
    };
    let run = |tag: &str, slow: &str| {
        let env = Env::new(tag);
        let e = engine(&env, ": >\"$AH_ENGINE_WAIT_FILE\"\nexec sleep 60");
        let o = env.run(
            "SessionStart",
            PAYLOAD,
            Some(&e),
            &[
                ("AH_HOOK_TIMEOUT_S", "3"),
                ("AH_HOOK_TIMEOUT_MS", "400"),
                ("AH_ENGINE_SLOW_FALLBACK_MAX_MS", slow),
            ],
        );
        (env, o)
    };
    // 9000 ms asked in a 3000 ms bound: cut by 3000 - 400 (two graces) - 500 (the wall margin), never at the bound
    let (env, o) = run("late-cut", "9000");
    assert_eq!(o.code, 0, "{}", o.err);
    assert!(
        !o.err.contains("time limit"),
        "the fallback ran, not the backstop: {}",
        o.err
    );
    let wall = wall_of(&env);
    // the cut (the late wait, both kill graces) is logged before the 3000 ms bound; before #969 review it came at the bound or later
    assert!(
        wall < 3000,
        "the late wait ends with room for the fallback: wall_ms={wall}"
    );
    // true negative: a 1200 ms late wait fits and is kept whole
    let (env, o) = run("late-fits", "1200");
    assert_eq!(o.code, 0, "{}", o.err);
    let wall = wall_of(&env);
    assert!(
        wall >= 1200,
        "a late wait that fits is not shortened: wall_ms={wall}"
    );
}

/// `launcher.wall_soft_ms` is a per-event table: an event with an entry is judged against it, an event without one against the
/// `default` (0 = the fail-fast formula), and the soft_limit line carries the wall time.
#[test]
fn the_soft_wall_is_a_per_event_table_and_logs_the_wall_time() {
    let env = Env::new("soft-table");
    env.set(
        "launcher.wall_soft_ms",
        "{ default = 0, SessionStart = 50, SessionEnd = 99999 }",
    );
    let e = engine(&env, "sleep 0.3\n: >\"$AH_ENGINE_DONE_FILE\"\nexit 0");
    for ev in ["SessionStart", "SessionEnd", "UserPromptSubmit"] {
        env.run(ev, PAYLOAD, Some(&e), &[]);
    }
    let log = env.log();
    let soft: Vec<&str> = log.lines().filter(|l| l.contains("soft_limit")).collect();
    assert_eq!(
        soft.len(),
        1,
        "only SessionStart is over its soft wall: {log}"
    );
    assert!(
        soft[0].contains("event=SessionStart") && soft[0].contains("wall_ms="),
        "{log}"
    );
}

#[test]
fn plugin_root_reaches_the_engine_in_canonical_form() {
    // #64: the hook client's defaults cache holds ONE plugin root; two spellings of the same root (the shim's fork-free
    // `<hooks>/..` and a resolved path) would make every other call miss the cache and re-parse every TOML file
    let env = Env::new("canon");
    let seen = env.path("root");
    let e = env.script(
        "root.sh",
        &format!(
            "cat >/dev/null\nprintf '%s' \"$AH_ENGINE_PLUGIN_ROOT\" >{}\nexit 0",
            seen.display()
        ),
    );
    let spelled = format!("{}/hooks/..", env.root.display());
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_ah-hook"));
    c.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &env.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1")
        .env("AH_HOOK_TIMEOUT_MS", "8000")
        .env("AH_ENGINE_BIN", &e)
        .args(["PostToolUse", "--plugin-root", &spelled]); // not a guard event: no cold-start wait for a daemon
    let o = env.run_with(c, |mut si| {
        let _ = si.write_all(PAYLOAD);
    });
    assert_eq!(o.code, 0, "{}", o.err);
    let want = std::fs::canonicalize(&env.root).unwrap();
    assert_eq!(
        env.read("root"),
        want.display().to_string(),
        "stderr: {} log: {}",
        o.err,
        env.log()
    );
}

/// Linux commonly has no TMPDIR; a broken HOME must still leave the wait/done marker channel available.
#[test]
fn an_unusable_home_without_tmpdir_keeps_the_slow_reply_and_done_mark() {
    let env = Env::new("no-tmpdir");
    let homefile = env.path("homefile");
    std::fs::write(&homefile, b"not a directory").unwrap();
    let home = homefile.join("h");
    let e = engine(
        &env,
        ": >\"$AH_ENGINE_WAIT_FILE\"\nsleep 1\nprintf ANSWER\n: >\"$AH_ENGINE_DONE_FILE\"\nexit 1",
    );
    let mut c = env.command(
        "UserPromptSubmit",
        &[],
        Some(&e),
        &[("AH_HOOK_TIMEOUT_MS", "500")],
    );
    c.env("HOME", &home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env_remove("TMPDIR");
    let o = env.run_with(c, |mut si| si.write_all(PAYLOAD).unwrap());
    assert_eq!(
        (o.code, o.out.as_slice()),
        (1, b"ANSWER".as_slice()),
        "{}",
        o.err
    );
}

/// A state directory whose plain socket path is over `paths.socket_max_len` has its socket at the engine's private hashed path
/// (`/tmp/anti-hall-<uid>/<fnv>.sock`). The cold-start wait must watch THAT path: before, it was skipped, so the first guard hook of a
/// cold start ran the engine at once, before any daemon was up (the engine then missed the 560 ms budget and the call passed unchecked).
#[test]
fn the_cold_start_wait_also_runs_for_a_state_dir_with_a_long_socket_path() {
    let env = Env::new(&format!("long{}", "x".repeat(70)));
    std::fs::create_dir_all(&env.state).unwrap();
    let shipped: toml::Table = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../plugins/anti-hall/engine/defaults/engine.toml"),
    )
    .unwrap()
    .parse()
    .unwrap();
    let paths = |k: &str| shipped["paths"][k]["value"].clone();
    let max = paths("socket_max_len").as_integer().unwrap() as usize;
    let (prefix, ext) = (
        paths("private_dir_prefix").as_str().unwrap().to_string(),
        paths("short_socket_ext").as_str().unwrap().to_string(),
    );
    let fallback = paths("fallback_tmp").as_str().unwrap().to_string();
    let sock_file = paths("socket_file").as_str().unwrap().to_string();
    assert!(env.state.join(&sock_file).as_os_str().len() > max);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in env.state.to_string_lossy().as_bytes() {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    let uid = unsafe { libc::getuid() };
    let pdir = std::path::PathBuf::from(format!("{fallback}/{prefix}{uid}"));
    std::fs::create_dir_all(&pdir).unwrap();
    let sock = pdir.join(format!("{:012x}{ext}", h & 0xffff_ffff_ffff));
    let _ = std::fs::remove_file(&sock);
    let kicks = env.path("kicks");
    let seen = env.path("seen");
    let e = env.script(
        "long.sh",
        &format!(
            "cat >/dev/null\ncase \"$*\" in *ColdStartKick*) echo kick >>{k}; exit 0;; esac\nif [ -S {s} ]; then echo up >>{o}; else echo down >>{o}; fi\nexit 0",
            k = kicks.display(),
            s = sock.display(),
            o = seen.display()
        ),
    );
    let sock2 = sock.clone();
    let kicks2 = kicks.clone();
    let daemon = std::thread::spawn(move || {
        assert!(wait_until(Duration::from_secs(5), || kicks2.exists()));
        std::thread::sleep(Duration::from_millis(400));
        let l = UnixListener::bind(&sock2).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        drop(l);
        let _ = std::fs::remove_file(&sock2);
    });
    let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_ah-hook"));
    c.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &env.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1")
        .env("AH_ENGINE_BIN", &e)
        .arg("PreToolUse")
        .arg("--plugin-root")
        .arg(&env.root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut ch = c.spawn().unwrap();
    let mut si = ch.stdin.take().unwrap();
    let _ = si.write_all(b"{\"session_id\":\"long1\"}");
    drop(si);
    let code = ch.wait_with_output().unwrap().status.code();
    daemon.join().unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(
        env.read("seen").trim(),
        "up",
        "the engine ran only once the daemon's hashed socket was up (the cold wait ran)"
    );
}
