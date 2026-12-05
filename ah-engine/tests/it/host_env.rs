//! Test subprocess isolation and the in-process IPC boundary.

#[test]
fn engine_spawns_use_the_fixture_environment() {
    let raw =
        regex::Regex::new(r#"Command\s*::\s*new\s*\(\s*(?:BIN\b|env!\(\s*"CARGO_BIN_EXE_ah-(?:engine|regen)"|(?:crate::common::)?launcher_bin\s*\()"#).unwrap();
    assert!(raw.is_match(concat!("Command::", "new(BIN)")));
    let mut paths = Vec::new();
    crate::common::srcroots::collect_rs_files(&crate::common::srcroots::engine_root().join("tests"), &mut paths);
    assert!(paths.iter().any(|p| p.ends_with("it/main.rs")));
    for p in paths {
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!raw.is_match(&text), "use common::engine_command in {}", p.display());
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
