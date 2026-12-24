//! D76: the daemon never answers a request from its own environment. This scan fails when a non-test source file reads
//! the process environment (`env::var`, `env::var_os`, `env::vars`, `env::vars_os`) and is not on the list below, which says for each file
//! whose environment it is and why that is right. A new read has to be justified here in review.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::fs;

/// (file suffix, why the process environment is the right one there).
const ALLOW: &[(&str, &str)] = &[
    ("src/web/manage.rs", "the CLI configuration writer records the actor of its own process in history"),
    ("src/refresh/devswarm_compat.rs", "the refresh command probes the installed DevSwarm from its own CLI environment"),
    ("src/operator/sweep.rs", "the installer sweep is a one-shot operator command; its child commands inherit the caller environment"),
    ("src/operator/routine.rs", "one-shot install/update commands locate caller PATH tools and explicitly configured roots"),
    ("src/doctor/mod.rs", "degraded doctor runs before defaults load and locates the callers installed thin client from HOME"),
    ("src/audit/mod.rs", "the one-shot audit CLI selects the callers HOME when --home was not supplied"),
    (
        "src/harness/lineage/tests.rs",
        "the opt-in live Primary proof test (#1141, ignored by default): its own switch, expected session and a second pid to probe, given by whoever runs it",
    ),
    ("src/hcguard.rs", "the test-build guard: the scratch-stub roots and HOME of the process it guards (read only while the guard is active, a test build)"),
    (
        "src/daemonenv.rs",
        "the daemon's start-up sanitising (`sanitize`): it lists the process environment once, before any thread exists, only to REMOVE every variable that is not on `daemon.spawn_env_allow`, so no request is ever answered from the starting session's values",
    ),
    (
        "src/fsgate.rs",
        "the home whose guarded folders (`fsgate.places`) macOS asks about: the prompt belongs to the user the engine process runs as, not to a request",
    ),
    (
        "src/autorotate/force_stop.rs",
        "`run_cmd`, the `ah-engine agents stop --force` command-line process: it names the caller's own session for the record; the daemon is not involved (D76)",
    ),
    (
        "src/dispatch/stopmemo/tests.rs",
        "test builds only (a file of its own so the scan's `#[cfg(test)]` cut does not apply): the variable with which a test re-runs its own test binary; no request is ever answered from it",
    ),
    ("src/agents/repo.rs", "pre-existing D76 gap: daemon-tick scratch() reads the daemon TMPDIR; follow-up"),
    (
        "src/script/host_git.rs",
        "known D76 gap, same as src/agents/repo.rs: `head_moves` adds the engine process's own TMPDIR to the fixed temp prefixes, so a commit in a temp directory earns no burn-breaker credit; it decides only that credit (which can lift a pause), never judges a command; follow-up: take it from the request's environment",
    ),
    ("src/memdiag.rs", "the daemon's own environment, once at start: whether the allocator already got its tuning from the variables a starter set"),
    (
        "src/setup/supervise.rs",
        "`unit_matches_client`, run in the hook client process before it asks the service manager for the daemon: it looks for `AH_ENGINE_*` overrides this client would pass to a daemon it started itself, which the unit cannot carry. Its environment IS the host's; no request is answered from it",
    ),
    ("src/client.rs", "the hook client process: its environment IS the host's; reads the Node path and the fallback command"),
    (
        "src/checks/mcp_reaper/sys.rs",
        "compares the daemon's own TZ with the request's, so a process start time is read in local time only when both would read the same zone",
    ),
    ("src/reqenv.rs", "`RequestEnv::capture`, run by the client (or an in-process check) to forward the host's environment"),
    ("src/hookcfg/table.rs", "the dispatcher is the hook client process: the plugin-root variable the host exported to this hook"),
    (
        "src/bootstrap.rs",
        "locates the plugin root and the state directory before any defaults can be read: the root and state-dir variables are the one environment the bootstrap needs",
    ),
    ("src/defaults.rs", "`AH_ENGINE_*` tunable overrides and names: settings of the engine process itself"),
    ("src/migrate/cli.rs", "the migrate and doctor command-line process: its own environment IS the caller's (the daemon is not involved, D76)"),
    (
        "src/meshw/mod.rs",
        "the `ah-engine mesh` command-line process (D45 stage 2): it stands in for `node devswarm.js`, whose context is its own process environment, home and cwd; the daemon is not involved",
    ),
    ("src/cfgstore.rs", "integer `AH_ENGINE_*` engine tunables only (test `only_engine_tunables_read_the_process_environment`)"),
    (
        "src/checks/jsport/date.rs",
        "this process's own time zone variable, read only to prove the request's `TZ` is the zone the process converts local time in (a mismatch defers the check to Node); no request is answered from it",
    ),
    (
        "src/jev/settings.rs",
        "`Env::process`, the Jev lane's snapshot constructor, called by `ah-engine jev ask|status|scrub` (the CLI process: its own environment is right). Wiring Jev into the dispatcher (D58) must snapshot the REQUEST's environment (`Env::from_pairs`) instead",
    ),
    (
        "src/judge/cli.rs",
        "`process_env`, the environment a `claude -p` judge child is spawned with (Node: spawn with process.env). Only a one-shot process (`ah-engine check`, `ah-engine jev triage`) makes a judge call, never the daemon (`judge::blocking_calls_allowed`), so this process's environment is the hook's own",
    ),
    (
        "src/envsnap.rs",
        "`env_snapshot`, moved down from `ops` (#848): the operator command-line tools' one-shot processes, whose own environment IS the caller's, snapshotted once at the command line (the daemon is not involved, D76)",
    ),
    (
        "src/autorotate/tests.rs",
        "test builds only (`#[cfg(test)]`): forwards the test process's PATH into a fixture's request environment; no request is answered from it",
    ),
    (
        "src/checks/agent_scan/tests.rs",
        "test builds only (`#[cfg(test)]`, `#[ignore]`d diagnostics): `AH_WALK_SRC` (real transcripts to compare or measure) and `AH_HORIZON`; no request is ever answered from them",
    ),
    (
        "src/script/golden_d6/tests.rs",
        "test builds only (`#[cfg(test)]`): `AH_GOLDEN_ALL`, the developer switch that prints every golden mismatch instead of the first few; no request is ever answered from it",
    ),
    (
        "src/script/golden.rs",
        "the golden corpus replay, compiled into test builds only (`#[cfg(test)] mod golden`): `AH_REGEN_DEFERS`, the developer switch that rewrites a corpus's deferred cases from the script's own answers; no request is ever answered from it",
    ),
    (
        "src/script/host_spawn.rs",
        "the start-up probe warm-up runs in the daemon's own environment (the environment of the client that started it), so its cache key matches that client's later probes",
    ),
    (
        "src/script/host_proc.rs",
        "the process's own time-zone variable, compared with the request's so a process age is converted in local time only when both read the same zone (a mismatch is unsure and defers); no request is answered from it",
    ),
    (
        "src/script/mod.rs",
        "`call_fn`, engine code that is not a hook (the GitHub poller, a statusline segment) reading a rule from a plugin script: there is no request, so the engine process's own settings environment selects the plugin home",
    ),
    (
        "src/harness/cli.rs",
        "`run`, the `ah-engine harness status|ops|trust` command-line process: its own environment IS the caller's, reported by `status`; the daemon is not involved (D76)",
    ),
    (
        "src/harness/runner.rs",
        "`System::spawn` with no request environment (`env` is None): lists the daemon's inherited variables only to REMOVE those that start with a `scrub_env` prefix from the child; no value is read or used. A request-driven spawn passes the forwarded request environment and never reaches this branch",
    ),
    (
        "src/dssup/ingest/monitor.rs",
        "`child_env`, the DevSwarm drain's monitor child (daemon background duty, no request): the daemon's own process environment plus a HOME override, kept for parity with what the child inherited before the seam (the request-env allowlist would strip what the CLI needs); the op's `scrub_env` still removes the workspace-identity variables",
    ),
    (
        "src/dsact/runner.rs",
        "names the daemon's inherited variables to REMOVE from a spawned hivecontrol child (scrub prefixes from config); no value is read or used",
    ),
    (
        "src/dswire/mod.rs",
        "`Wire::start`, the DevSwarm layer's own startup in the daemon: detection of the host DevSwarm and its home are properties of the engine process, not of any request",
    ),
    (
        "src/wakew/mod.rs",
        "`ah-engine devswarm wake-watch`, the idle-wake Monitor's own command-line process (run by `dswire/cli.rs`): the settings chain reads the Monitor's environment, as the Node watcher reads `process.env`; the daemon is not involved (D76)",
    ),
    (
        "src/script/tests.rs",
        "the scripted-check unit tests (`#[cfg(test)] mod tests` in script/mod.rs, a file of its own so the scan's `#[cfg(test)]` cut does not apply): the test process's wall-clock headroom `AH_TEST_TIME_SCALE`, which CI sets",
    ),
    (
        "src/ghrt/ready.rs",
        "`workspace_owns`, the GitHub poller (daemon background duty, no request): locates the DevSwarm app database from the engine process's own environment, like the DevSwarm layer's startup in `dswire/mod.rs`; `github_rt.ready_app_db` overrides it",
    ),
    (
        "src/capcore.rs",
        "the capacity hold (moved from `dispatch/mod.rs`, #848 12-11c): the dispatcher is the hook client process, and the capacity path runs when no daemon answered; the home and PATH variables (names from `dispatch.capacity_hold`) are the host's, read to resolve a script the guarded command names",
    ),
    (
        "src/metrics.rs",
        "`child_counts`, reached from `bump_by` (only when `in_daemon` is false) and from the exit emitter `write_child_counts` (src/main.rs after `cli::run`, which has no daemon exclusion and so also runs in the daemon process once serve returns): reads the marker variable (name from `schedule.child_counts_env`) the daemon set on a scheduled subprocess job, honoured only while the parent pid is the one named in the marker; the answer is resolved once and kept; no request is answered from it",
    ),
    (
        "src/script/host_tests_d/tests.rs",
        "test builds only (a file of its own so the scan's `#[cfg(test)]` cut does not apply): `AH_T_CHILD` and `AH_T_LOSTUPDATE`, the variables with which a test re-runs its own test binary as a child process; no request is ever answered from them",
    ),
    (
        "src/deadline.rs",
        "`client_load_factor`, the hook client's own load factor: the variable the ah-hook launcher set for this very call (`daemon.load_scale_env`); called from `client.rs` and the dispatcher, never from a request the daemon answers",
    ),
    (
        "src/checks/idle_agent_sweep/tests.rs",
        "test builds only (a file of its own so the scan's `#[cfg(test)]` cut does not apply): `AH_TEST_TRANSCRIPT`, an optional transcript a developer points the scan-parity test at; no request is ever answered from it",
    ),
    (
        "src/dispatch/prefilter/tests.rs",
        "test builds only (a file of its own so the scan's `#[cfg(test)]` cut does not apply): `AH_PREFILTER_CORPUS` and `AH_PREFILTER_SAMPLE`, the inputs of an ignored measurement test; no request is ever answered from them",
    ),
    (
        "src/daemon_overload/tests.rs",
        "test builds only (a file of its own so the scan's `#[cfg(test)]` cut does not apply): `AH_OVERLOAD_T16_SECS`, the run length of the sustained-load test; no request is ever answered from it",
    ),
    (
        "src/cli.rs",
        "the owner-force consume in the `ah-engine` command-line process (not a hook, no request): it names the caller's own session from its own environment, and the daemon only honours a grant minted for that session",
    ),
    (
        "src/dswire/cli.rs",
        "the `ah-engine devswarm` command-line process (and its one-shot state read): its own environment IS the caller's (the daemon is not involved, D76)",
    ),
];

/// Whether a line names a process-environment reader: a call (`env::var(`), the bare path handed on without a paren
/// (`.and_then(std::env::var_os)`, `.map(env::var)`) and a grouped import (`use std::env::{var, ..}`).
fn reads_env(l: &str) -> bool {
    ["env::var_os", "env::vars_os", "env::vars", "env::var"].iter().any(|n| {
        l.match_indices(n).any(|(i, _)| {
            let rest = &l[i + n.len()..];
            // `env::var` is a prefix of `env::var_os` / `env::vars`: whole identifiers only (not `env::variant_x`)
            !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        })
    }) || (l.contains("env::{")
        && l.split("env::{")
            .nth(1)
            .is_some_and(|r| r.split('}').next().is_some_and(|g| g.split(',').any(|w| matches!(w.trim(), "var" | "var_os" | "vars" | "vars_os")))))
}

/// The files that may list the whole process environment: `envsnap.rs` (the one door, which drops the daemon's peer-pid stamp)
/// and the three that only REMOVE variables or whose allowlist drops the key. Everything else goes through `envsnap::process_vars`.
const LISTING_ALLOW: &[&str] = &["src/envsnap.rs", "src/daemonenv.rs", "src/harness/runner.rs", "src/reqenv.rs"];

/// Scan whole import statements, including module aliases and multiline use trees.
fn lists_env(code: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    static DIRECT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\benv\s*::\s*(?:vars(?:_os)?\b|\*|\{[^}]*?(?:\bvars(?:_os)?\b|\*))").unwrap());
    static ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\benv\s+as\s+(\w+)").unwrap());
    // `use std::env::{self as e}` (the alias hides inside the braces)
    static SELF_ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\benv\s*::\s*\{[^}]*?\bself\s+as\s+(\w+)").unwrap());
    let code = code.lines().map(strip_line_comment).collect::<Vec<_>>().join("\n");
    let lists_through = |m: regex::Captures| Regex::new(&format!(r"\b{}\s*::\s*vars(?:_os)?\b", &m[1])).unwrap().is_match(&code);
    DIRECT.is_match(&code) || ALIAS.captures_iter(&code).any(lists_through) || SELF_ALIAS.captures_iter(&code).any(lists_through)
}

/// The line without its trailing `//` comment; a `//` inside a string literal (`"https://x"`) or a char literal is not a comment.
fn strip_line_comment(line: &str) -> &str {
    let b = line.as_bytes();
    let (mut i, mut in_str) = (0, false);
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'\'' if !in_str && b.get(i + 2) == Some(&b'\'') => i += 2, // 'x' (a quote or slash char literal)
            b'/' if !in_str && b.get(i + 1) == Some(&b'/') => return &line[..i],
            _ => {}
        }
        i += 1;
    }
    line
}

#[test]
fn listing_the_environment_is_confined() {
    assert!(lists_env("std::env::vars_os().filter_map(f)") && lists_env("std::env::vars().any(f)") && lists_env("use std::env::{args, vars};"));
    for form in [
        "use std::env as e;\ne::vars_os()",
        "use std::env::*;",
        "use std::env::{\n args,\n vars as entries,\n};",
        "use std::env::{self as e};\ne::vars()",
        "let u = \"https://x\"; std::env::vars()",
    ] {
        assert!(lists_env(form), "{form}");
    }
    assert!(!lists_env("std::env::var(\"A\")") && !lists_env("env::var_os(\"A\")") && !lists_env("env::VarsOs"));
    assert!(!lists_env("use std::env::{self}; // e::vars()") && !lists_env("// std::env::vars()"));
    let mut bad = Vec::new();
    for (rel, f) in crate::common::srcroots::rs_files() {
        let text = fs::read_to_string(&f).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap_or("");
        if lists_env(code) && !LISTING_ALLOW.iter().any(|s| rel.ends_with(s)) {
            bad.push(rel);
        }
    }
    assert!(bad.is_empty(), "these files list the process environment directly; use `ah_core::envsnap::process_vars()` (it drops the peer-pid stamp): {bad:?}");
}

#[test]
fn the_scan_reads_the_bare_path_forms() {
    for l in ["x.and_then(std::env::var_os)", "std::env::var(\"A\")", "let v = env::vars();", ".map(env::var)", "use std::env::{args, var_os};"] {
        assert!(reads_env(l), "{l}");
    }
    for l in ["env::VarError", "env::var_name_x", "let envs = 1;"] {
        assert!(!reads_env(l), "{l}");
    }
}

#[test]
fn only_justified_files_read_the_process_environment() {
    let mut bad = Vec::new();
    // every source root, by logical path `src/<rel>` (the ALLOW keys); rs_files() panics on a walk that finds too few files
    for (rel, f) in crate::common::srcroots::rs_files() {
        let text = fs::read_to_string(&f).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap_or("");
        let reads = code.lines().filter(|l| !l.trim_start().starts_with("//")).any(reads_env);
        if reads && !ALLOW.iter().any(|(s, _)| rel.ends_with(s)) {
            bad.push(rel);
        }
    }
    assert!(bad.is_empty(), "these files read the process environment without a justification in {}: {bad:?}", file!());
}
