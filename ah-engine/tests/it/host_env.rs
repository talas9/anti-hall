//! Test subprocess isolation and the in-process IPC boundary.

/// Whether `text` spawns an engine binary without `common::engine_command`: `Command::new` handed the binary (`BIN`, the cargo
/// bin env, `launcher_bin()`) directly, or a name bound to one (`let bin = BIN; Command::new(bin)`, also `&bin` / `bin.clone()`).
fn raw_engine_spawn(text: &str) -> bool {
    const BIN: &str = r#"(?:(?:crate::common::)?BIN\b|env!\(\s*"CARGO_BIN_EXE_ah-(?:engine|regen)"|(?:crate::common::)?launcher_bin\s*\()"#;
    let direct = regex::Regex::new(&format!(r"Command\s*::\s*new\s*\(\s*&?{BIN}")).unwrap();
    if direct.is_match(text) {
        return true;
    }
    let bound = regex::Regex::new(&format!(r"\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=;]+)?=\s*&?{BIN}")).unwrap();
    bound.captures_iter(text).any(|c| regex::Regex::new(&format!(r"Command\s*::\s*new\s*\(\s*&?{}\b", &c[1])).unwrap().is_match(text))
}

#[test]
fn engine_spawns_use_the_fixture_environment() {
    assert!(raw_engine_spawn(concat!("Command::", "new(BIN)")));
    assert!(raw_engine_spawn("let bin = BIN;\nlet c = Command::new(bin);"));
    assert!(raw_engine_spawn("let bin: &str = env!(\"CARGO_BIN_EXE_ah-engine\");\nCommand::new(&bin)"));
    assert!(raw_engine_spawn("let exe = crate::common::launcher_bin();\nCommand::new(exe)"));
    assert!(!raw_engine_spawn("let bin = BIN;\nlet c = Command::new(\"/bin/sh\");") && !raw_engine_spawn("engine_command(BIN)"));
    let mut paths = Vec::new();
    crate::common::srcroots::collect_rs_files(&crate::common::srcroots::engine_root().join("tests"), &mut paths);
    assert!(paths.iter().any(|p| p.ends_with("it/main.rs")));
    for p in paths {
        if p.ends_with("it/host_env.rs") {
            continue; // this file holds the spawn shapes it tests for, as string fixtures
        }
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!raw_engine_spawn(&text), "use common::engine_command in {}", p.display());
    }
    let output = crate::common::engine_command("/usr/bin/env").output().unwrap();
    assert!(output.status.success());
    let allowed = ah_engine::defaults::list("test.engine_env_allow");
    for line in std::str::from_utf8(&output.stdout).unwrap().lines() {
        let (k, _) = line.split_once('=').unwrap();
        assert!(matches!(k, "HOME" | "AH_ENGINE_PLUGIN_ROOT") || allowed.contains(&k), "unexpected inherited key {k}");
    }
}

#[test]
fn in_process_exchange_sends_only_the_fixture_frame() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    let sock = crate::common::testtmp::path(format!("ah-frame-{}.sock", std::process::id()));
    let listener = UnixListener::bind(&sock).unwrap();
    let peer = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut received = Vec::new();
        s.read_to_end(&mut received).unwrap();
        s.write_all(&ah_engine::frame::encode(ah_engine::frame::Kind::Ok, "ok")).unwrap();
        received
    });
    let frame = b"CTL status\n";
    let reply = ah_engine::client::exchange(&sock, frame, crate::common::IO_CEILING);
    assert!(matches!(reply, ah_engine::client::Exch::Reply(ah_engine::frame::Kind::Ok, body) if body == "ok"));
    assert_eq!(peer.join().unwrap(), frame);
}
