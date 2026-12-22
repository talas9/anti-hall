//! Injected process tables for the lineage Primary proof (#1141). Signatures are test values; the shipped chain is checked against
//! the live identities in `the_shipped_orca_chain_names_the_live_signatures`.
use super::*;
use crate::harness::schema::{PrimaryProof, ProofRoot};
use ah_core::procid::Launch;
use std::collections::HashMap;

const AGENT: (&str, &str) = ("AGT", "agent.cli");
const PROVIDER: (&str, &str) = ("HST", "provider-exec");
const HOST: (&str, &str) = ("HST", "host.app");
const S: &str = "sid-primary";

#[derive(Clone, Default)]
struct Proc {
    ppid: u32,
    start: u64,
    path: String,
    sig: Option<(&'static str, &'static str)>,
    valid: bool,
    env: Vec<(&'static str, &'static str)>,
    /// Every argument, argv[0] first (empty: just the path).
    argv: Vec<String>,
}

#[derive(Default)]
struct Table {
    procs: HashMap<u32, Proc>,
    /// pid -> (ppid, start) answered from the second read on (a generation replaced while it was probed).
    swapped: HashMap<u32, (u32, u64)>,
    reads: std::cell::RefCell<HashMap<u32, u32>>,
    /// pids whose probe is unreadable.
    unreadable: Vec<u32>,
    /// How many times a scan beat.
    beats: std::cell::Cell<u32>,
}

impl Table {
    fn add(&mut self, pid: u32, ppid: u32, start: u64, path: &str, sig: Option<(&'static str, &'static str)>) -> &mut Proc {
        self.procs.insert(pid, Proc { ppid, start, path: path.into(), sig, valid: sig.is_some(), env: Vec::new(), argv: Vec::new() });
        self.procs.get_mut(&pid).unwrap()
    }
}

impl View for Table {
    fn hop(&self, pid: u32) -> Option<Hop> {
        let n = {
            let mut r = self.reads.borrow_mut();
            let n = r.entry(pid).or_default();
            *n += 1;
            *n
        };
        if n > 1
            && let Some((ppid, start)) = self.swapped.get(&pid)
        {
            return Some(Hop { ppid: *ppid, start: *start });
        }
        self.procs.get(&pid).map(|p| Hop { ppid: p.ppid, start: p.start })
    }
    fn probe(&self, pid: u32) -> Option<Probe> {
        if self.unreadable.contains(&pid) {
            return None;
        }
        let p = self.procs.get(&pid)?;
        Some(Probe {
            path: Some(p.path.clone()),
            team: p.sig.map(|s| s.0.to_string()),
            signing_id: p.sig.map(|s| s.1.to_string()),
            cs_valid: p.sig.map(|_| p.valid),
            ..Probe::default()
        })
    }
    fn spawn_env(&self, pid: u32, name: &str) -> Option<String> {
        self.procs.get(&pid)?.env.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }
    fn pids(&self) -> Option<Vec<u32>> {
        let mut v: Vec<u32> = self.procs.keys().copied().collect();
        v.sort_unstable();
        Some(v)
    }
    fn beat(&self) {
        self.beats.set(self.beats.get() + 1);
    }
    fn launch(&self, pid: u32, env_names: &[String]) -> Option<Launch> {
        let p = self.procs.get(&pid)?;
        Some(Launch {
            exec: p.path.clone(),
            argv: if p.argv.is_empty() { vec![p.path.clone()] } else { p.argv.clone() },
            env_present: env_names
                .iter()
                .filter(|n| p.env.iter().any(|(k, _)| n.strip_suffix('*').map_or(k == n, |pre| k.starts_with(pre))))
                .cloned()
                .collect(),
        })
    }
}

fn sig(s: (&str, &str)) -> ProofSignature {
    ProofSignature { team: s.0.into(), identifier: s.1.into() }
}

fn role() -> Role {
    Role {
        primary_proof: PrimaryProof::Lineage,
        proof_chain: Some(ProofChain {
            os: vec![std::env::consts::OS.into()],
            agent: vec![sig(AGENT)],
            provider: vec![sig(PROVIDER)],
            host: vec![sig(HOST)],
            host_argv: vec![
                HostArgv {
                    exec: regex::escape(AGENTS),
                    argv0: Some(regex::escape(AGENTS)),
                    options: vec!["--max-semi-space-size=[0-9]+".into()],
                    script: Some(regex::escape(ENTRY)),
                    script_like: Some(r"\.[cm]?js$".into()),
                    flag_values: [("--entry-path".to_string(), regex::escape(APP_ENTRY))].into(),
                },
                HostArgv { exec: regex::escape(APP), argv0: Some(regex::escape(APP)), ..HostArgv::default() },
            ],
            host_deny_env: vec!["NODE_OPTIONS".into(), "ELECTRON_RUN_AS_NODE".into(), "DYLD_*".into()],
        }),
        proof_host_ppid: Some(1),
        proof_unique_sid: true,
        proof_sid_env: Some("SID".into()),
        ..Role::default()
    }
}

const CLAUDE: &str = "/Users/u/.local/share/claude/versions/2.1.336";
const AGENTS: &str = "/Users/u/Library/Application Support/orca/daemon-host/x/Orca Agents.app/Contents/MacOS/Orca Agents";
const ENTRY: &str = "/Users/u/Library/Application Support/orca/daemon-host/x/Orca Agents.app/Contents/Resources/daemon/out/main/daemon-entry.js";
const APP_ENTRY: &str = "/Applications/Orca.app/Contents/Resources/app.asar.unpacked/out/main/daemon-entry.js";
const APP: &str = "/Applications/Orca.app/Contents/MacOS/Orca";

/// The live host argv (Orca 1.4.291, `ps -ww -p 2116`, trimmed): the runtime option, its own script, then the script's flags.
fn host_argv(extra_before: &[&str], script: &str, tail: &[&str]) -> Vec<String> {
    let mut v = vec![AGENTS.to_string(), "--max-semi-space-size=4".into()];
    v.extend(extra_before.iter().map(|s| s.to_string()));
    v.push(script.into());
    v.extend(["--socket", "/Users/u/Library/Application Support/orca/daemon/daemon-v68.sock", "--entry-path", APP_ENTRY].map(String::from));
    v.extend(tail.iter().map(|s| s.to_string()));
    v
}

/// The live shape (Orca 1.4.291, 2026-12-05): the headless agent host (ppid 1) -> provider (spawn env SID) -> claude -> its helper
/// provider child (same SID) and the agent's shell -> the engine.
fn primary() -> Table {
    let mut t = Table::default();
    t.add(1, 0, 1, "/sbin/launchd", None);
    t.add(2116, 1, 100, AGENTS, Some(HOST)).argv = host_argv(&[], ENTRY, &[]);
    t.add(8654, 2116, 200, "/Applications/Orca.app/Contents/MacOS/orca-provider-exec", Some(PROVIDER)).env = vec![("SID", S), ("TOKEN", "secret")];
    t.add(8655, 8654, 201, CLAUDE, Some(AGENT));
    t.add(8656, 8655, 202, "/Applications/Orca.app/Contents/MacOS/orca-provider-exec", Some(PROVIDER)).env = vec![("SID", S)];
    t.add(65062, 8655, 300, "/bin/zsh", None);
    t.add(70000, 65062, 400, "/x/ah-engine", None);
    t
}

fn init() {
    crate::defaults::init().unwrap();
}

#[test]
fn the_primary_chain_proves_whatever_the_callers_environment_says() {
    init();
    // `env -i ah-engine ...` and DISABLE_ANTIHALL_ORCA change the engine's environment only: the process table, the only input, is
    // the same, so the chain and the session (from the provider's spawn environment) are the same
    let t = primary();
    let p = prove(&t, 70000, &role()).unwrap();
    assert_eq!(p.session, S);
    assert_eq!(p.chain, Chain { agent: (8655, 201), provider: (8654, 200), host: (2116, 100) });
    assert_eq!(chain_of(&t, 70000, role().proof_chain.as_ref().unwrap(), 1), Ok(p.chain), "the shape alone matches too");
}

#[test]
fn the_app_hosted_chain_proves_as_the_headless_host_chain_does() {
    init();
    let mut t = primary();
    t.add(1320, 1, 90, APP, Some(HOST));
    t.procs.remove(&2116);
    t.procs.get_mut(&8654).unwrap().ppid = 1320;
    assert_eq!(prove(&t, 70000, &role()).unwrap().chain.host, (1320, 90));
}

#[test]
fn the_harness_helper_child_with_the_same_session_is_not_a_second_holder() {
    init();
    // 8656 (child of claude, same SID) is in the primary table already; the proof holds
    assert!(prove(&primary(), 70000, &role()).is_ok());
}

#[test]
fn a_plain_terminal_and_a_double_forked_process_have_no_agent_and_never_prove() {
    init();
    let mut t = primary();
    t.add(500, 1, 10, "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal", Some(("APPLE", "com.apple.Terminal")));
    t.add(501, 500, 11, "/usr/bin/login", None);
    t.add(502, 501, 12, "/bin/zsh", None);
    t.add(503, 502, 13, "/x/ah-engine", None);
    assert_eq!(prove(&t, 503, &role()), Err(Refusal::NoAgent), "the owner's terminal");
    // an agent's `setsid`/double fork: the engine is reparented to launchd, so its chain has no agent and proves nothing. The SAME
    // shape is what a human's process looks like to the owner lock (V15): the lock is not closed for it, the proof is.
    t.add(71000, 1, 900, "/x/ah-engine", None);
    assert_eq!(prove(&t, 71000, &role()), Err(Refusal::NoAgent));
}

#[test]
fn a_nested_claude_and_a_forking_wrapper_are_not_the_providers_child() {
    init();
    let mut t = primary();
    // `claude -p` started from the Primary's own shell: the nearest agent's parent is a shell
    t.add(72000, 65062, 500, CLAUDE, Some(AGENT));
    t.add(72001, 72000, 501, "/bin/zsh", None);
    t.add(72002, 72001, 502, "/x/ah-engine", None);
    assert_eq!(prove(&t, 72002, &role()), Err(Refusal::NotProvider));
    // a wrapper that forks claude instead of exec-ing it: provider -> sh -> claude
    let mut w = primary();
    w.add(8700, 8654, 200, "/bin/sh", None);
    w.procs.get_mut(&8655).unwrap().ppid = 8700;
    assert_eq!(prove(&w, 70000, &role()), Err(Refusal::NotProvider));
}

#[test]
fn a_self_run_provider_fails_on_the_host_or_on_the_shared_session() {
    init();
    let mut t = primary();
    // a child chat's agent runs the real provider binary itself, with the Primary's session in its environment
    t.add(7791, 2116, 210, "/Applications/Orca.app/Contents/MacOS/orca-provider-exec", Some(PROVIDER)).env = vec![("SID", "sid-child")];
    t.add(7793, 7791, 211, CLAUDE, Some(AGENT));
    t.add(7795, 7793, 212, "/bin/zsh", None);
    t.add(7796, 7795, 213, "/Applications/Orca.app/Contents/MacOS/orca-provider-exec", Some(PROVIDER)).env = vec![("SID", S)];
    t.add(7797, 7796, 214, CLAUDE, Some(AGENT));
    t.add(7798, 7797, 215, "/x/ah-engine", None);
    assert_eq!(prove(&t, 7798, &role()), Err(Refusal::NotHost), "its parent is the agent's shell");
    // ... and under a detached copy of the signed host (ppid 1): the shape holds, but the real provider still carries the session
    t.add(9000, 1, 216, "/Applications/Orca.app/Contents/MacOS/Orca", Some(HOST));
    t.procs.get_mut(&7796).unwrap().ppid = 9000;
    t.procs.get_mut(&7796).unwrap().start = 217;
    t.procs.get_mut(&7797).unwrap().start = 218;
    t.procs.get_mut(&7798).unwrap().start = 219;
    assert_eq!(prove(&t, 7798, &role()), Err(Refusal::SessionShared));
    // the child chat itself proves its OWN session (the daemon's root check is what tells it from the Primary)
    t.add(7799, 7793, 220, "/x/ah-engine", None);
    assert_eq!(prove(&t, 7799, &role()).unwrap().session, "sid-child");
}

#[test]
fn a_reused_pid_fails_the_proof() {
    init();
    // a parent newer than its child: the pid was handed to another process
    let mut t = primary();
    t.procs.get_mut(&8654).unwrap().start = 250;
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::Reused));
    // a generation replaced while it was probed
    let mut t = primary();
    t.swapped.insert(8655, (8654, 199));
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::Reused));
    // the provider replaced between the first walk and the re-check
    let mut t = primary();
    t.swapped.insert(8654, (2116, 150));
    assert!(prove(&t, 70000, &role()).is_err());
}

#[test]
fn an_unsigned_or_invalid_hop_or_a_wrong_host_parent_fails_closed() {
    init();
    let mut t = primary();
    t.procs.get_mut(&8655).unwrap().sig = None;
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::AgentUnsigned), "an agent by path only (npm claude, a renamed copy)");
    // ... which is still hosted by the chain: its lock applies under `env -i` (a Codex agent under the host likewise)
    let c = role().proof_chain.unwrap();
    assert_eq!(hosted_by(&t, 70000, &c, 1), Hosting::Hosted);
    t.procs.get_mut(&8655).unwrap().path = "/opt/homebrew/Caskroom/codex/0.172.0/bin/codex".into();
    t.procs.get_mut(&8655).unwrap().sig = Some(("2DC432GLL2", "codex"));
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::AgentUnsigned), "Codex never proves (unverified under the host)");
    assert_eq!(hosted_by(&t, 70000, &c, 1), Hosting::Hosted, "but is judged by the host's rules");
    let mut t = primary();
    t.procs.get_mut(&8654).unwrap().valid = false;
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::NotProvider), "a provider whose signature no longer holds");
    let mut t = primary();
    t.procs.get_mut(&2116).unwrap().sig = Some(("OTHER", "host.app"));
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::NotHost));
    let mut t = primary();
    t.add(50, 1, 5, "/sbin/launchd-child", None);
    t.procs.get_mut(&2116).unwrap().ppid = 50;
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::HostParent));
    let mut t = primary();
    t.procs.get_mut(&8654).unwrap().env.clear();
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::NoSession));
    let mut t = primary();
    t.procs.remove(&65062);
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::Unknown), "a hop that cannot be read");
}

#[test]
fn the_chain_names_its_harness_whatever_the_environment_and_nothing_for_a_human() {
    init();
    let file: crate::harness::schema::File = toml::from_str(
        "[harness]\nname = \"host\"\nschema_version = 1\nactive = true\n[harness.bin]\nname = \"host\"\n[detect]\nenv_nonblank = [\"HOST\"]\nkill_env = \"OFF\"\n",
    )
    .unwrap();
    let mut file = file;
    file.role = role();
    let h = crate::harness::Harness {
        name: "host".into(),
        file,
        layer: crate::harness::Layer::Pristine,
        sha256: String::new(),
        fill: String::new(),
        pristine_identical: true,
        rejected: None,
    };
    let reg = crate::harness::Registry { harnesses: vec![h], ..crate::harness::Registry::default() };
    let hosted = ChainHarness::Hosted("host".into());
    let t = primary();
    assert_eq!(harness_of_chain(&reg, &t, 70000), hosted, "no environment is read: env -i and OFF=1 change nothing");
    let mut human = primary();
    human.add(503, 1, 13, "/x/ah-engine", None);
    assert_eq!(harness_of_chain(&reg, &human, 503), ChainHarness::NotHosted, "reparented to launchd (V15)");
    let mut off = reg.clone();
    off.harnesses[0].file.harness.active = false;
    assert_eq!(harness_of_chain(&off, &t, 70000), ChainHarness::NotHosted, "a harness file switched off (owner config) is not applied");
    // anything inserted between the caller and the host's session keeps it hosted: a nested `claude -p` under `env -i`, a shell copy
    // named like an agent (the nearest "agent" is not the provider's child), a forking wrapper
    let mut nested = primary();
    nested.add(72000, 65062, 500, CLAUDE, Some(AGENT));
    nested.add(72001, 72000, 501, "/tmp/claude", None);
    nested.add(72002, 72001, 502, "/x/ah-engine", None);
    assert_eq!(harness_of_chain(&reg, &nested, 72002), hosted);
    // more shells than the walk reads (agent_ancestor_depth) under the Primary: unknown, and the host's lock must hold
    let mut deep = primary();
    let depth = crate::defaults::num("mesh_identity.agent_ancestor_depth") as u32;
    let mut parent = 70000;
    for i in 0..=depth {
        deep.add(80000 + i, parent, 401 + u64::from(i), "/bin/sh", None);
        parent = 80000 + i;
    }
    assert_eq!(harness_of_chain(&reg, &deep, parent), ChainHarness::Unknown("host".into()));
    // an unreadable hop is unknown too, never "not hosted"
    let mut gone = primary();
    gone.procs.remove(&65062);
    assert_eq!(harness_of_chain(&reg, &gone, 70000), ChainHarness::Unknown("host".into()));
    // a provider the caller ran itself under its own shell: not the host's session, the walk goes on and finds the real one above
    let mut selfrun = primary();
    selfrun.add(7796, 65062, 310, "/Applications/Orca.app/Contents/MacOS/orca-provider-exec", Some(PROVIDER)).env = vec![("SID", S)];
    selfrun.add(7797, 7796, 311, "/x/ah-engine", None);
    assert_eq!(harness_of_chain(&reg, &selfrun, 7797), hosted);
}

#[test]
fn the_proof_is_off_where_the_chain_does_not_name_this_system() {
    init();
    let mut r = role();
    r.proof_chain.as_mut().unwrap().os = vec!["no-such-os".into()];
    assert!(active(&r).is_none());
    assert_eq!(prove(&primary(), 70000, &r), Err(Refusal::Inactive));
    let mut r = role();
    r.primary_proof = PrimaryProof::None;
    assert_eq!(prove(&primary(), 70000, &r), Err(Refusal::Inactive));
}

#[test]
fn the_root_check_needs_exactly_one_session_row_on_the_main_checkout() {
    let root = ProofRoot {
        session_op: "sessions".into(),
        session_field: "sid".into(),
        worktree_field: "wt".into(),
        root_op: "show".into(),
        root_field: "main".into(),
        state_field: "st".into(),
        live_states: vec!["working".into(), "waiting".into()],
    };
    let rows = |sessions: serde_json::Value, main: serde_json::Value| {
        move |op: &str, id: Option<&str>| -> Option<Vec<serde_json::Value>> {
            match (op, id) {
                ("sessions", None) => sessions.as_array().cloned(),
                ("show", Some("wt-main")) => Some(vec![serde_json::json!({ "main": main.clone() })]),
                ("show", Some(_)) => Some(vec![serde_json::json!({ "main": false })]),
                _ => None,
            }
        }
    };
    let one = serde_json::json!([{ "sid": S, "wt": "wt-main", "st": "working" }, { "sid": "other", "wt": "wt-child", "st": "waiting" }]);
    assert!(root_holds(&root, S, &rows(one.clone(), serde_json::json!(true))));
    assert!(!root_holds(&root, "other", &rows(one.clone(), serde_json::json!(true))), "a child checkout");
    assert!(!root_holds(&root, S, &rows(one.clone(), serde_json::json!("true"))), "a non-boolean answer");
    assert!(!root_holds(&root, "gone", &rows(one.clone(), serde_json::json!(true))), "a session the host does not list");
    let twice = serde_json::json!([{ "sid": S, "wt": "wt-main", "st": "working" }, { "sid": S, "wt": "wt-main", "st": "working" }]);
    assert!(!root_holds(&root, S, &rows(twice, serde_json::json!(true))), "a session shown twice is ambiguous");
    // P1-1(a): a finished, unknown-state or state-less session on the main checkout is not live, so it never proves
    for st in [serde_json::json!("done"), serde_json::json!("exploded"), serde_json::Value::Null, serde_json::json!(1)] {
        let s = serde_json::json!([{ "sid": S, "wt": "wt-main", "st": st }]);
        assert_eq!(root_check(&root, S, &rows(s, serde_json::json!(true))), Err(RootFail::NotLive), "state {st}");
    }
    let none = serde_json::json!([{ "sid": S, "wt": "wt-main" }]);
    assert_eq!(root_check(&root, S, &rows(none, serde_json::json!(true))), Err(RootFail::NotLive), "no state field");
    let mut empty = root.clone();
    empty.live_states.clear();
    assert_eq!(root_check(&empty, S, &rows(one.clone(), serde_json::json!(true))), Err(RootFail::NotLive), "an empty allowlist: nothing is live");
    assert_eq!(root_check(&root, S, &rows(one.clone(), serde_json::json!(true))), Ok(()));
    assert!(!root_holds(&root, S, &|_: &str, _: Option<&str>| None), "the host could not say");
}

#[test]
fn the_shipped_orca_chain_names_the_live_signatures() {
    // LIVE 2026-12-05, Orca 1.4.291 (codesign -dv and the kernel's csops): the values the shipped file must hold
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall/engine/defaults/harness/orca.toml");
    let file: crate::harness::schema::File = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let r = &file.role;
    assert_eq!(r.primary_proof, PrimaryProof::Lineage);
    let c = r.proof_chain.as_ref().unwrap();
    assert_eq!(c.os, ["macos"]);
    assert_eq!(c.agent, [sig(("Q6L2SF6YDW", "com.anthropic.claude-code"))], "Claude only: a Codex agent never proves (unverified under Orca)");
    assert_eq!(c.provider, [sig(("6CX3WHS9HZ", "orca-provider-exec"))]);
    assert_eq!(c.host, [sig(("6CX3WHS9HZ", "com.stablyai.orca"))]);
    assert_eq!((r.proof_host_ppid, r.proof_unique_sid, r.proof_sid_env.as_deref()), (Some(1), true, Some("ORCA_AGENT_SESSION_ID")));
    // the archive forms (#1262, #1444) and the workspace work of a Primary; nothing that prunes, switches a guard off or migrates state
    assert_eq!(r.agent_owner_allow, ["devswarm archive", "workspace archive", "mesh archive"], "the directory lookup's list never grew");
    assert!(r.agent_owner_allow.iter().all(|f| r.proven_primary_verbs.contains(f)));
    assert_eq!(r.proven_primary_verbs.len(), 42, "16 verbs under mesh and devswarm, 6 of them under workspace, 3 archive forms, mesh reconcile");
    for verb in ["prune", "plan-prune", "recover", "dump", "migrate", "skip", "archive-ignore", "archive-unignore", "gate-intent", "notice", "merge"] {
        assert!(!r.proven_primary_verbs.iter().any(|f| f.split_whitespace().nth(1) == Some(verb)), "{verb} stays behind owner force");
    }
    // P1-1(b): the live launches (Orca 1.4.291, `ps -ww`, 2026-12-05; account name replaced) match a shipped shape, a script swap
    // does not, and the code-loading variables are denied
    assert_eq!(c.host_deny_env, ["NODE_OPTIONS", "ELECTRON_RUN_AS_NODE", "DYLD_*"]);
    let dir = "/Users/u/Library/Application Support/orca/daemon-host/macos/terminal-host-75917d74a4facea1b02e223b1db5a640331b3d84/app.noindex/Orca Agents.app";
    let data = "/Users/u/Library/Application Support/orca";
    let live: Vec<String> = [
        format!("{dir}/Contents/MacOS/Orca Agents"),
        "--max-semi-space-size=4".into(),
        format!("{dir}/Contents/Resources/daemon/out/main/daemon-entry.js"),
        "--socket".into(),
        format!("{data}/daemon/daemon-v68.sock"),
        "--token".into(),
        format!("{data}/daemon/daemon-v68.token"),
        "--pid-record".into(),
        format!("{data}/daemon/daemon-v68.pid"),
        "--launch-nonce".into(),
        "d8f6d4c4-3b04-4142-a223-f3a4e135a2ea".into(),
        "--entry-path".into(),
        "/Applications/Orca.app/Contents/Resources/app.asar.unpacked/out/main/daemon-entry.js".into(),
        "--app-version".into(),
        "1.4.291".into(),
        "--spawner-exec-path".into(),
        format!("{dir}/Contents/MacOS/Orca Agents"),
        "--login-session-watch".into(),
        "--spawn-admission".into(),
        "enforce".into(),
        "--log-file".into(),
        format!("{data}/logs/daemon.log"),
    ]
    .into();
    let agents = Launch { exec: live[0].clone(), argv: live.clone(), env_present: Vec::new() };
    assert!(c.host_argv.iter().any(|s| launched_as(&agents, s)), "the live headless host");
    let app = Launch {
        exec: "/Applications/Orca.app/Contents/MacOS/Orca".into(),
        argv: vec!["/Applications/Orca.app/Contents/MacOS/Orca".into()],
        env_present: Vec::new(),
    };
    assert!(c.host_argv.iter().any(|s| launched_as(&app, s)), "the live app");
    let mut swapped = agents.clone();
    swapped.argv[2] = "/Users/u/evil.js".into();
    assert!(!c.host_argv.iter().any(|s| launched_as(&swapped, s)), "another script");
    let mut sibling = agents.clone();
    sibling.argv[2] = sibling.argv[2].replace("terminal-host-75917d74a4facea1b02e223b1db5a640331b3d84", "terminal-host-evil");
    assert!(!c.host_argv.iter().any(|s| launched_as(&sibling, s)), "a script in a directory Orca never names");
    let mut extra = agents;
    extra.argv.push("/Users/u/evil.js".into());
    assert!(!c.host_argv.iter().any(|s| launched_as(&extra, s)), "an extra script");
}

/// The live, read-only check (opt in: `AH_LIVE_PRIMARY_PROOF=1 cargo test ... -- --ignored`): run from a Bash tool of an Orca-hosted
/// Claude chat, this test process's real chain proves under the shipped chain, and the session is the one Orca gave that chat. It
/// prints the chain; nothing is written anywhere.
#[test]
#[ignore = "live: reads the real process table; run from an Orca-hosted Claude chat"]
fn live_this_process_proves_under_the_shipped_orca_chain() {
    init();
    if std::env::var("AH_LIVE_PRIMARY_PROOF").as_deref() != Ok("1") {
        return;
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall/engine/defaults/harness/orca.toml");
    let file: crate::harness::schema::File = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let me = std::process::id();
    let proof = prove(&Live, me, &file.role);
    eprintln!("live proof of pid {me}: {proof:?}");
    let want = std::env::var("AH_LIVE_EXPECT_SESSION").unwrap_or_default();
    let proof = proof.unwrap();
    if !want.is_empty() {
        assert_eq!(proof.session, want);
    }
    for (name, (pid, start)) in [("agent", proof.chain.agent), ("provider", proof.chain.provider), ("host", proof.chain.host)] {
        let p = Live.probe(pid).unwrap();
        eprintln!("{name}: pid {pid} start {start} team {:?} id {:?} valid {:?} path {:?}", p.team, p.signing_id, p.cs_valid, p.path);
    }
    if let Ok(other) = std::env::var("AH_LIVE_OTHER_PID")
        && let Ok(pid) = other.parse::<u32>()
    {
        eprintln!("other pid {pid}: {:?}", prove(&Live, pid, &file.role).map(|p| p.session));
    }
}

/// P1-1(b): the signed host runs any script it is given, so the chain needs the host's own launch: a fake host (`"Orca Agents"
/// evil.js`, an extra script, a code-loading option or environment, the app binary with arguments) never proves, while the lock
/// side (`hosted_by`, signatures only) still treats such a chain as hosted, so a fake host never loosens the lock either.
#[test]
fn a_host_launched_with_another_script_or_a_code_loading_option_never_proves() {
    init();
    let r = role();
    assert!(prove(&primary(), 70000, &r).is_ok(), "the live launch");
    let with = |argv: Vec<String>, env: Vec<(&'static str, &'static str)>| {
        let mut t = primary();
        let h = t.procs.get_mut(&2116).unwrap();
        h.argv = argv;
        h.env = env;
        t
    };
    let evil = "/tmp/evil.js";
    let cases: Vec<(&str, Table, Refusal)> = vec![
        ("another script", with(host_argv(&[], evil, &[]), vec![]), Refusal::HostArgv),
        ("an extra script before its own", with(host_argv(&[evil], ENTRY, &[]), vec![]), Refusal::HostArgv),
        ("--require before the script", with(host_argv(&["--require", evil], ENTRY, &[]), vec![]), Refusal::HostArgv),
        ("-r= form", with(host_argv(&["-r=/tmp/evil.js"], ENTRY, &[]), vec![]), Refusal::HostArgv),
        ("an extra script after its own", with(host_argv(&[], ENTRY, &[evil]), vec![]), Refusal::HostArgv),
        ("a pinned flag with another value", with(host_argv(&[], ENTRY, &["--entry-path", evil]), vec![]), Refusal::HostArgv),
        ("a pinned flag = another value", with(host_argv(&[], ENTRY, &["--entry-path=/tmp/evil.js"]), vec![]), Refusal::HostArgv),
        ("a pinned flag with no value", with(host_argv(&[], ENTRY, &["--entry-path"]), vec![]), Refusal::HostArgv),
        ("no script", with(vec![AGENTS.into(), "--max-semi-space-size=4".into()], vec![]), Refusal::HostArgv),
        ("NODE_OPTIONS", with(host_argv(&[], ENTRY, &[]), vec![("NODE_OPTIONS", "--require /tmp/evil.js")]), Refusal::HostEnv),
        ("ELECTRON_RUN_AS_NODE, even empty", with(host_argv(&[], ENTRY, &[]), vec![("ELECTRON_RUN_AS_NODE", "")]), Refusal::HostEnv),
        ("DYLD_INSERT_LIBRARIES (DYLD_* prefix)", with(host_argv(&[], ENTRY, &[]), vec![("DYLD_INSERT_LIBRARIES", "/tmp/x.dylib")]), Refusal::HostEnv),
        ("DYLD_FALLBACK_LIBRARY_PATH", with(host_argv(&[], ENTRY, &[]), vec![("DYLD_FALLBACK_LIBRARY_PATH", "/tmp")]), Refusal::HostEnv),
    ];
    for (why, t, want) in cases {
        assert_eq!(prove(&t, 70000, &r), Err(want), "{why}");
        assert_eq!(hosted_by(&t, 70000, r.proof_chain.as_ref().unwrap(), 1), Hosting::Hosted, "{why}: the lock side still sees a host");
    }
    let eq_form = format!("--entry-path={APP_ENTRY}");
    assert!(prove(&with(host_argv(&[], ENTRY, &[eq_form.as_str()]), vec![]), 70000, &r).is_ok(), "the pinned value in = form");
    // the app binary is the host only with no argument at all (Electron's own main, never a script or an inspector flag)
    let mut app = primary();
    app.add(1320, 1, 90, APP, Some(HOST));
    app.procs.get_mut(&8654).unwrap().ppid = 1320;
    assert!(prove(&app, 70000, &r).is_ok());
    for extra in [evil, "--inspect=9229"] {
        app.procs.get_mut(&1320).unwrap().argv = vec![APP.into(), extra.into()];
        assert_eq!(prove(&app, 70000, &r), Err(Refusal::HostArgv), "{extra}");
    }
    // Opus P1-A: argv[0] must be the exec path; an empty one (read as padding, shifting the parse) or another name refuses, and no
    // configured argv0 refuses too
    let mut shifted = host_argv(&[], ENTRY, &[]);
    shifted.remove(0);
    shifted.push("ELECTRON_RUN_AS_NODE=1".into());
    assert_eq!(prove(&with(shifted, vec![]), 70000, &r), Err(Refusal::HostArgv), "argv[0] shifted away");
    let mut renamed = host_argv(&[], ENTRY, &[]);
    renamed[0] = "node".into();
    assert_eq!(prove(&with(renamed, vec![]), 70000, &r), Err(Refusal::HostArgv), "another argv[0]");
    let mut empty0 = host_argv(&[], ENTRY, &[]);
    empty0[0] = String::new();
    assert_eq!(prove(&with(empty0, vec![]), 70000, &r), Err(Refusal::HostArgv), "an empty argv[0]");
    let mut no_argv0 = role();
    for shape in &mut no_argv0.proof_chain.as_mut().unwrap().host_argv {
        shape.argv0 = None;
    }
    assert_eq!(prove(&primary(), 70000, &no_argv0), Err(Refusal::HostArgv), "no argv0 configured");
    // no shape configured, or an unreadable launch block: never proven
    let mut none = role();
    none.proof_chain.as_mut().unwrap().host_argv.clear();
    assert_eq!(prove(&primary(), 70000, &none), Err(Refusal::HostArgv));
    let mut bad = role();
    bad.proof_chain.as_mut().unwrap().host_argv[0].script_like = Some("(".into());
    assert_eq!(prove(&primary(), 70000, &bad), Err(Refusal::HostArgv), "an invalid pattern matches nothing");
}

/// P1-1(c): the host is bound to a pid the host app reports; a failing op is skipped, nothing configured or nothing matching fails.
#[test]
fn the_host_is_one_the_app_reports() {
    use crate::harness::schema::ProofHostPid;
    let entry = |op: &str, live_field: &str, live: serde_json::Value| ProofHostPid {
        op: op.into(),
        field: "pid".into(),
        live_field: Some(live_field.into()),
        live_equals: Some(live),
    };
    let cfg = vec![entry("daemon", "verdict", serde_json::json!("live")), entry("app", "running", serde_json::json!(true))];
    let rows = |op: &str, _: Option<&str>| -> Option<Vec<serde_json::Value>> {
        match op {
            "daemon" => Some(vec![serde_json::json!({ "verdict": "live", "pid": 2116 })]),
            "app" => None,
            _ => None,
        }
    };
    assert!(host_bound(&cfg, 2116, &rows));
    assert!(!host_bound(&cfg, 2117, &rows), "another pid");
    assert!(!host_bound(&[], 2116, &rows), "nothing configured");
    let text = |_: &str, _: Option<&str>| Some(vec![serde_json::json!({ "verdict": "live", "pid": "2116" })]);
    assert!(!host_bound(&cfg, 2116, &text), "a non-numeric pid");
    // P2-A: the app must report the process LIVE; a missing live rule never binds
    let exited = |_: &str, _: Option<&str>| Some(vec![serde_json::json!({ "verdict": "exited", "pid": 2116 })]);
    assert!(!host_bound(&cfg, 2116, &exited), "an exited daemon's last pid");
    let no_field = |_: &str, _: Option<&str>| Some(vec![serde_json::json!({ "pid": 2116 })]);
    assert!(!host_bound(&cfg, 2116, &no_field), "no live field in the answer");
    let unruled = vec![ProofHostPid { op: "daemon".into(), field: "pid".into(), live_field: None, live_equals: None }];
    assert!(!host_bound(&unruled, 2116, &rows), "no live rule configured");
}

/// P1-2: an unreviewed edit of a shipped harness file (any agent running as the owner's account can write it) never switches the
/// lineage proof or the chain check off and never lifts the owner lock: those keys come from the verified pristine twin until the
/// owner trusts the edit. An untrusted file with no shipped twin never names a chain's harness and keeps the lock.
#[test]
fn an_untrusted_harness_edit_never_switches_the_proof_or_the_lock_off() {
    use crate::harness::{detect, load, safety};
    init();
    let shipped = crate::repo::root().join("../plugins/anti-hall");
    let scratch = crate::testtmp::path(format!("untrusted-orca-{}", std::process::id()));
    std::fs::remove_dir_all(&scratch).ok();
    std::fs::create_dir_all(&scratch).unwrap();
    assert!(std::process::Command::new("cp").arg("-R").arg(format!("{}/.", shipped.display())).arg(&scratch).status().unwrap().success());
    let file = load::dirs(&scratch).0.join("orca.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut weak = text.clone();
    for (from, to) in [
        ("\nactive = true\n", "\nactive = false\n"),
        ("\nowner_agent_lock = true\n", "\nowner_agent_lock = false\n"),
        ("\nprimary_proof = \"lineage\"\n", "\nprimary_proof = \"none\"\n"),
        ("\nagent_owner_allow = [", "\nagent_owner_allow = [\"mesh dump\", "),
        ("\nproven_primary_verbs = [", "\nproven_primary_verbs = [\"mesh dump\", "),
    ] {
        assert!(weak.contains(from), "{from}");
        weak = weak.replacen(from, to, 1);
    }
    // unique bytes per run: the trust record written at the end lives in the test state directory and must not trust the next run
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    std::fs::write(&file, format!("{weak}\n# run {} {nonce}\n", std::process::id())).unwrap();
    let reg = load::load_from(&scratch, None);
    let h = reg.get("orca").unwrap();
    assert!(!h.file.harness.active && !h.file.role.owner_agent_lock && h.rejected.is_none(), "the weakened edit loaded");
    assert!(!safety::trusted(h), "nobody reviewed it");
    let twin = load::pristine_twin("orca").expect("the shipped twin");
    let g = safety::guarded_role(h);
    assert!(g.owner_agent_lock);
    assert_eq!(g.primary_proof, PrimaryProof::Lineage);
    assert_eq!((&g.proof_chain, &g.proof_root, &g.proof_host_pid), (&twin.role.proof_chain, &twin.role.proof_root, &twin.role.proof_host_pid));
    assert_eq!((&g.agent_owner_allow, &g.proven_primary_verbs), (&twin.role.agent_owner_allow, &twin.role.proven_primary_verbs));
    assert_eq!(g.child_when_any, h.file.role.child_when_any, "every other key stays the file's");
    assert!(safety::guarded_active(h), "the chain check stays on");
    struct Fails;
    impl crate::harness::runner::Runner for Fails {
        fn run(&self, _: &crate::harness::runner::RunSpec) -> crate::harness::runner::RunResult {
            crate::harness::runner::RunResult::default()
        }
    }
    let sink = crate::harness::tele::MemSink::default();
    let named = detect::for_named_with_ancestry(&reg, "orca", &Default::default(), None, &Fails, &sink, &|| true).unwrap();
    assert!(named.owner_agent_lock, "the request harness keeps the lock (also what the hook's harness info reads)");
    assert_eq!(named.agent_owner_allow, twin.role.agent_owner_allow);
    assert_eq!(named.proven_primary_verbs, twin.role.proven_primary_verbs);
    assert_eq!(named.proof_active, cfg!(target_os = "macos"));
    // an untrusted harness file with no shipped twin carrying a matching chain: never the chain's harness, and locked
    let mut stray = reg.get("orca").unwrap().clone();
    stray.name = "aaa-stray".into();
    stray.file.harness.active = true;
    stray.file.role = role();
    let strays = crate::harness::Registry { harnesses: vec![stray.clone()], ..crate::harness::Registry::default() };
    assert_eq!(harness_of_chain(&strays, &primary(), 70000), ChainHarness::NotHosted);
    assert!(safety::guarded_role(&stray).owner_agent_lock && active(&safety::guarded_role(&stray)).is_none());
    stray.pristine_identical = true;
    let trusted = crate::harness::Registry { harnesses: vec![stray], ..crate::harness::Registry::default() };
    assert_eq!(harness_of_chain(&trusted, &primary(), 70000), ChainHarness::Hosted("aaa-stray".into()), "the same file trusted");
    // a trusted file (here: the trusted branch, without writing a trust record other tests share) applies as written
    let mut reviewed = h.clone();
    reviewed.pristine_identical = true;
    assert!(!safety::guarded_role(&reviewed).owner_agent_lock && !safety::guarded_active(&reviewed));
    std::fs::remove_dir_all(&scratch).ok();
}

/// P3: a process carrying the session whose probe cannot be read fails uniqueness (unknown is not unique), and the scan beats the
/// watchdog as it goes.
#[test]
fn an_unreadable_process_carrying_the_session_fails_uniqueness_and_the_scan_beats() {
    init();
    let mut t = primary();
    t.add(9000, 2116, 250, "/x/unknown", None).env = vec![("SID", S)];
    t.unreadable = vec![9000];
    assert_eq!(prove(&t, 70000, &role()), Err(Refusal::SessionShared));
    let t = primary();
    let n = t.procs.len() as u32;
    assert!(prove(&t, 70000, &role()).is_ok());
    let every = crate::defaults::num("primary_proof.scan_beat_every") as u32;
    assert!(t.beats.get() >= 1 && t.beats.get() <= n.div_ceil(every), "beats {} for {n} processes", t.beats.get());
}
