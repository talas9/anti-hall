//! The updater's network behaviour: an unreachable network is told apart from a used-up GitHub API limit, the release list is read
//! past its first page, a download is held to the size limit whichever program fetches it, and a build whose attestation could not be
//! checked is not accepted quietly. Every release here is a file served by a shim; scratch HOME only.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::Env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn exe(p: &Path, body: &str) {
    std::fs::write(p, body).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn engine(version: &str) -> String {
    format!(
        "#!/bin/sh\nif [ \"$1\" = doctor ]; then exit 0; fi\nif [ \"$1\" = version ]; then [ \"$2\" = --json ] && echo '{{\"version\":\"{version}\",\"features\":[]}}' || echo {version}; exit 0; fi\nexit 0\n"
    )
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

/// A scratch install running 1.0.0, with the stable releases in `releases` (tag names, newest first) served from files under
/// `downloads/`; release 2.0.0's archive is a fixture engine. `fetch_body` is the shim's shell: `$1` the URL, `$2` the output file,
/// `$D` the downloads directory (default: copy the file named like the URL).
fn setup(tag: &str, fetch_body: Option<&str>) -> (Env, PathBuf) {
    let e = Env::new(tag);
    let bin = e.state.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    exe(&bin.join("ah-engine"), &engine("1.0.0"));
    // the plugin pins release 2.0.0 (no sha of the archive: the pin only names the version)
    std::fs::write(e.root.join("ah-engine.lock"), r#"{"version":"2.0.0"}"#).unwrap();
    let files = e.path("downloads");
    std::fs::create_dir_all(&files).unwrap();
    let top = "ah-engine-v2.0.0-x86_64-unknown-linux-gnu";
    let pkg = e.path("pkg");
    std::fs::create_dir_all(pkg.join(top)).unwrap();
    exe(&pkg.join(top).join("ah-engine"), &engine("2.0.0"));
    let tgz = files.join("ah-engine-v2.0.0.tar.gz");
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
        files.join("SHA256SUMS"),
        format!("{}  ah-engine-v2.0.0.tar.gz\n", sha256(&tgz)),
    )
    .unwrap();
    std::fs::write(
        files.join("releases"),
        r#"[{"tag_name":"ah-engine-v2.0.0"}]"#,
    )
    .unwrap();
    let default = format!(
        "D='{}'\necho \"$1\" >> '{}'\ncp \"$D/$1\" \"$2\"",
        files.display(),
        e.path("fetched.log").display()
    );
    let shim = e.script("fetch", fetch_body.unwrap_or(&default));
    e.set(
        "updater.curl_cmd_test",
        &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", shim.display()),
    );
    e.set("updater.releases_url", "\"releases\"");
    e.set("updater.download_url", "\"{name}\"");
    e.set("updater.asset_name", "\"{tag}.tar.gz\"");
    e.set("updater.rate_limit_url", "\"rate_limit\"");
    e.set("updater.attest_cmd", "[\"true\"]");
    (e, bin.join("ah-engine"))
}

fn update(e: &Env, args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_ah-hook"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &e.home)
        .env("AH_ENGINE_TEST_HOOKS", "1")
        .env("AH_WRAPPER_TEST", "1")
        .arg("--plugin-root")
        .arg(&e.root)
        .arg("update")
        .args(["--channel", "stable", "--no-restart"])
        .args(args)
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

fn version_of(bin: &Path) -> String {
    let o = Command::new(bin).arg("version").output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[test]
fn an_unreachable_network_is_told_apart_from_a_used_up_api_limit_and_from_any_other_error() {
    // offline: the downloader could not connect (curl exit 7)
    let (e, bin) = setup("net-offline", Some("exit 7"));
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("looks offline"), "{out}");
    assert!(!out.contains("rate limit"), "{out}");
    assert_eq!(version_of(&bin), "1.0.0");
    // the API limit is used up: an HTTP error status, and the rate-limit endpoint says no requests are left
    let limited = r#"{"resources":{"core":{"limit":60,"remaining":0,"reset":4102444800}}}"#;
    let body =
        format!("case \"$1\" in rate_limit) echo '{limited}' > \"$2\" ;; *) exit 22 ;; esac");
    let (e, bin) = setup("net-limited", Some(&body));
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("rate limit") && out.contains("used up"),
        "{out}"
    );
    assert!(out.contains("resets in about"), "the reset is said: {out}");
    assert!(!out.contains("looks offline"), "{out}");
    assert_eq!(version_of(&bin), "1.0.0");
    // any other HTTP error: the generic message, neither of the two
    let fine = r#"{"resources":{"core":{"limit":60,"remaining":59,"reset":4102444800}}}"#;
    let body = format!("case \"$1\" in rate_limit) echo '{fine}' > \"$2\" ;; *) exit 22 ;; esac");
    let (e, _) = setup("net-http", Some(&body));
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("cannot reach"), "{out}");
    assert!(
        !out.contains("looks offline") && !out.contains("used up"),
        "{out}"
    );
    // an HTTP error while the probe itself cannot connect: offline
    let body = "case \"$1\" in rate_limit) exit 6 ;; *) exit 22 ;; esac";
    let (e, _) = setup("net-http-offline", Some(body));
    let (_, out) = update(&e, &[]);
    assert!(out.contains("looks offline"), "{out}");
}

#[test]
fn the_release_list_is_read_past_its_first_page() {
    let (e, bin) = setup("net-pages", None);
    let files = e.path("downloads");
    e.set("updater.list_per_page", "2");
    // two dev pre-releases fill the first page; the stable release is on the second
    std::fs::write(
        files.join("releases"),
        r#"[{"tag_name":"ah-engine-dev-aaaaaaaa"},{"tag_name":"ah-engine-dev-bbbbbbbb"}]"#,
    )
    .unwrap();
    std::fs::write(
        files.join("releases&page=2"),
        r#"[{"tag_name":"ah-engine-v2.0.0"}]"#,
    )
    .unwrap();
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    let log = std::fs::read_to_string(e.path("fetched.log")).unwrap();
    assert!(log.contains("releases&page=2"), "{log}");
    // the page limit bounds the lookup: with one page allowed the stable release is not found
    let (e, bin) = setup("net-pages-one", None);
    let files = e.path("downloads");
    e.set("updater.list_per_page", "2");
    e.set("updater.list_max_pages", "1");
    std::fs::write(
        files.join("releases"),
        r#"[{"tag_name":"ah-engine-dev-aaaaaaaa"},{"tag_name":"ah-engine-dev-bbbbbbbb"}]"#,
    )
    .unwrap();
    std::fs::write(
        files.join("releases&page=2"),
        r#"[{"tag_name":"ah-engine-v2.0.0"}]"#,
    )
    .unwrap();
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(version_of(&bin), "1.0.0");
}

#[test]
fn a_download_is_held_to_the_size_limit_whichever_program_fetches_it() {
    // a body larger than updater.max_download_bytes, written by the shim as curl or as wget would: the file-size limit ends it
    let files_big = "head -c 100000 /dev/zero > \"$2\"\nwc -c < \"$2\" >> \"$AH_SIZES\"";
    for wget in [false, true] {
        let (e, bin) = setup(&format!("net-cap-{wget}"), None);
        e.set("updater.max_download_bytes", "4096");
        let sizes = e.path("sizes.log");
        let shim = e.script(
            "big",
            &format!("AH_SIZES='{}'\n{files_big}", sizes.display()),
        );
        let list = format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", shim.display());
        if wget {
            // curl is not installed: the wget form with its limits is used
            e.set("updater.curl_cmd_test", "[\"no-such-curl\"]");
            e.set("updater.wget_cmd", &list);
            e.set("updater.wget_cmd_limited", &list);
        } else {
            e.set("updater.curl_cmd_test", &list);
        }
        let (code, out) = update(&e, &[]);
        assert_eq!(code, 1, "wget={wget}: {out}");
        assert_eq!(version_of(&bin), "1.0.0", "wget={wget}: {out}");
        let written: Vec<u64> = std::fs::read_to_string(&sizes)
            .unwrap_or_default()
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect();
        assert!(
            !written.is_empty(),
            "wget={wget}: the shim never ran: {out}"
        );
        assert!(
            written.iter().all(|n| *n <= 4096),
            "wget={wget}: the download was not held to updater.max_download_bytes: {written:?}"
        );
    }
}

#[test]
fn a_build_whose_attestation_could_not_be_checked_is_said_loudly_and_can_be_refused() {
    // gh is not installed: the sha256 is still checked, the update lands, and stderr and the log say attestation was NOT checked
    let (e, bin) = setup("net-attest", None);
    e.set("updater.attest_cmd", "[\"no-such-gh\"]");
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0");
    assert!(out.contains("attestation NOT checked"), "{out}");
    let log = std::fs::read_to_string(e.state.join("update.log")).unwrap_or_default();
    assert!(
        log.contains("attestation NOT checked"),
        "the log says it too: {log}"
    );
    // updater.require_attestation on: the same build is refused and nothing is swapped
    let (e, bin) = setup("net-attest-req", None);
    e.set("updater.attest_cmd", "[\"no-such-gh\"]");
    e.set("updater.require_attestation", "true");
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(version_of(&bin), "1.0.0", "{out}");
    assert!(out.contains("could not be checked"), "{out}");
    // the sha256 is not optional: a plugin lock that pins this version with another sha refuses it, attestation or not
    let (e, bin) = setup("net-attest-lock", None);
    e.set("updater.attest_cmd", "[\"no-such-gh\"]");
    std::fs::write(
        e.root.join("ah-engine.lock"),
        format!(
            "{{\"version\":\"2.0.0\",\"ah-engine-v2.0.0.tar.gz\":\"{}\"}}",
            "0".repeat(64)
        ),
    )
    .unwrap();
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert_eq!(version_of(&bin), "1.0.0", "{out}");
    assert!(
        out.contains("differs from this plugin's ah-engine.lock"),
        "{out}"
    );
}

/// curl's 28 (timeout) also means a slow download on a working network: it is a plain failure, never "offline".
#[test]
fn a_slow_download_is_not_reported_as_offline() {
    let (e, bin) = setup("net-slow", Some("exit 28"));
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 1, "{out}");
    assert!(
        !out.contains("looks offline"),
        "a timeout is not proof of no network: {out}"
    );
    assert_eq!(version_of(&bin), "1.0.0");
}

/// The page loop stops at a short LAST page, however many releases the earlier pages added up to.
#[test]
fn the_release_list_stops_at_a_short_last_page() {
    let (e, bin) = setup("net-pages-short", None);
    let files = e.path("downloads");
    e.set("updater.list_per_page", "2");
    let dev = |a: &str, b: &str| {
        format!(r#"[{{"tag_name":"ah-engine-dev-{a}"}},{{"tag_name":"ah-engine-dev-{b}"}}]"#)
    };
    std::fs::write(files.join("releases"), dev("aaaaaaaa", "bbbbbbbb")).unwrap();
    // a short second page: the list ends here; a third page (which would hold the stable release) must never be asked for
    std::fs::write(
        files.join("releases&page=2"),
        r#"[{"tag_name":"ah-engine-dev-cccccccc"}]"#,
    )
    .unwrap();
    std::fs::write(
        files.join("releases&page=3"),
        r#"[{"tag_name":"ah-engine-v2.0.0"}]"#,
    )
    .unwrap();
    let (code, out) = update(&e, &[]);
    let log = std::fs::read_to_string(e.path("fetched.log")).unwrap();
    assert!(log.contains("releases&page=2"), "{log}");
    assert!(
        !log.contains("releases&page=3"),
        "a short last page was followed by another request: {log}"
    );
    assert_eq!(code, 1, "{out}");
    assert_eq!(version_of(&bin), "1.0.0");
}

/// A wget that rejects the limited form's options (a usage error) is run again with the plain form: wget exits 2, BusyBox wget exits 1.
#[test]
fn a_wget_that_rejects_the_limited_form_is_run_again_with_the_plain_one() {
    wget_usage_case(2);
    wget_usage_case(1);
    // the cases above name the program by its test path; the shipped table is keyed by "wget" and must list both exits
    let shipped = std::fs::read_to_string(common::repo_defaults().join("engine.toml")).unwrap();
    assert!(
        shipped.contains("wget = [1, 2]"),
        "the shipped fetch_exit_usage lists wget exits 1 (BusyBox) and 2"
    );
}

fn wget_usage_case(code: i32) {
    let (e, bin) = setup(&format!("net-wget-usage-{code}"), None);
    let files = e.path("downloads");
    let log = e.path("wget.log");
    let plain = e.script(
        "wget-plain",
        &format!(
            "echo plain >> '{}'\ncp '{}'/\"$1\" \"$2\"",
            log.display(),
            files.display()
        ),
    );
    let limited = e.script(
        "wget-limited",
        &format!("echo limited >> '{}'\nexit {code}", log.display()),
    );
    e.set("updater.curl_cmd_test", "[\"no-such-curl\"]");
    e.set(
        "updater.wget_cmd",
        &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", plain.display()),
    );
    e.set(
        "updater.wget_cmd_limited",
        &format!("[\"{}\", \"{{url}}\", \"{{out}}\"]", limited.display()),
    );
    e.set(
        "updater.fetch_exit_usage",
        &format!("{{ \"{}\" = [{code}] }}", plain.display()),
    );
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    let ran = std::fs::read_to_string(&log).unwrap();
    assert!(
        ran.starts_with("limited\nplain\n"),
        "the limited form ran first, then the plain one: {ran}"
    );
}

/// A plugin older than the `updater_attest_unchecked_*` keys has no text for them: the older key's text is said, never an empty line.
#[test]
fn an_older_plugin_without_the_unchecked_text_says_the_older_keys_text() {
    let (e, bin) = setup("net-attest-old", None);
    e.set("updater.attest_cmd", "[\"no-such-gh\"]");
    e.set("msg.updater_attest_unchecked_no_gh", "\"\"");
    e.set("msg.updater_attest_no_gh", "\"OLD-NO-GH-TEXT for {asset}\"");
    let (code, out) = update(&e, &[]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(version_of(&bin), "2.0.0", "{out}");
    assert!(out.contains("OLD-NO-GH-TEXT"), "{out}");
    let log = std::fs::read_to_string(e.state.join("update.log")).unwrap_or_default();
    assert!(log.contains("OLD-NO-GH-TEXT"), "{log}");
}
