//! The process-based Primary proof (#1141, `[role] primary_proof = "lineage"`): who the caller is comes from the kernel's process
//! table, never from an environment the caller controls.
//!
//! From the caller (the socket peer of a daemon request, or the command line's own process) the walk finds the nearest agent-harness
//! ancestor A. Then, each hop matched by the code-signing identity the kernel holds for the RUNNING process (valid signature, team and
//! identifier from `[role] proof_chain`):
//! - A is a signed agent harness (`proof_chain.agent`);
//! - P = parent(A) is the host's signed per-session provider (`proof_chain.provider`);
//! - H = parent(P) is the signed host (`proof_chain.host`: the app or its headless daemon), and ppid(H) = `proof_host_ppid`;
//! - H was launched as the host app launches it (`proof_chain.host_argv`, `host_deny_env`): the signed host is a Node / Electron
//!   binary that runs any script it is given, so a signature alone does not make a process the host;
//! - the session id is read from P's SPAWN environment (`KERN_PROCARGS2`, variable `proof_sid_env`), never from A's environment (a
//!   wrapper script on the account's PATH can set anything there);
//! - with `proof_unique_sid`, no other host-spawned provider carries that session (a provider whose parent is an agent is the
//!   harness's own helper and is not counted).
//!
//! Each hop's start time is read before and after it is probed and must not be newer than its child's (pid reuse). Anything that
//! cannot be read fails the proof: unknown means not proven. The daemon then binds `{session, P pid+start}` ([`crate`] users:
//! ah-scan `primproof`), checks the session is live and its checkout is the main one ([`root_check`]) and that H is a host pid the
//! host app itself reports ([`host_bound`]).
//!
//! Hardened, not unforgeable: an agent running as the owner's account can edit the user-writable host script, which takes over the
//! real host after its next restart; a subagent of the Primary proves as the Primary.
use super::schema::HostArgv;
use super::schema::{ProofChain, ProofSignature, Role};
pub use ah_core::procid::Launch;
use ah_core::procid::{Classification, Hop, Probe};

/// What the proof reads of the process table; the live one asks the kernel, a test injects a table.
pub trait View {
    /// The parent and start time of `pid`.
    fn hop(&self, pid: u32) -> Option<Hop>;
    /// The executable, arguments and signing identity of `pid`.
    fn probe(&self, pid: u32) -> Option<Probe>;
    /// One variable of the environment `pid` was spawned with.
    fn spawn_env(&self, pid: u32, name: &str) -> Option<String>;
    /// Every live pid.
    fn pids(&self) -> Option<Vec<u32>>;
    /// How `pid` was launched (exec path, every argument, which of `env_names` its spawn environment holds), from one read.
    fn launch(&self, pid: u32, env_names: &[String]) -> Option<Launch>;
    /// A long scan made progress (the live view beats the daemon worker's watchdog).
    fn beat(&self) {}
}

/// The kernel's process table.
pub struct Live;

impl View for Live {
    fn hop(&self, pid: u32) -> Option<Hop> {
        ah_core::procid::bsd(pid)
    }
    fn probe(&self, pid: u32) -> Option<Probe> {
        ah_core::procid::probe(pid)
    }
    fn spawn_env(&self, pid: u32, name: &str) -> Option<String> {
        ah_core::procid::spawn_env(pid, name)
    }
    fn pids(&self) -> Option<Vec<u32>> {
        ah_core::procid::all_pids()
    }
    fn launch(&self, pid: u32, env_names: &[String]) -> Option<Launch> {
        ah_core::procid::launch(pid, env_names)
    }
    fn beat(&self) {
        ah_core::deadline::beat();
    }
}

/// One process generation: `(pid, start)`.
pub type Generation = (u32, u64);

/// The matched chain of a caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chain {
    /// The agent harness A.
    pub agent: Generation,
    /// The provider P.
    pub provider: Generation,
    /// The host H.
    pub host: Generation,
}

/// A proven caller: its chain and the session P was spawned for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    /// The chain.
    pub chain: Chain,
    /// The session id from P's spawn environment.
    pub session: String,
}

/// Why the proof failed (each is "not proven"; the label is counted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The harness has no active lineage proof on this system.
    Inactive,
    /// No agent-harness ancestor: not an agent (a plain terminal, or a process reparented to launchd).
    NoAgent,
    /// The ancestry could not be read to the end (vanished, unreadable, too deep).
    Unknown,
    /// A generation changed while it was read, or a parent is newer than its child (pid reuse).
    Reused,
    /// The nearest agent ancestor is not a validly signed agent harness of the chain.
    AgentUnsigned,
    /// The agent's parent is not the host's signed provider.
    NotProvider,
    /// The provider's parent is not the signed host.
    NotHost,
    /// The host's parent is not `proof_host_ppid`.
    HostParent,
    /// The host was not launched as one of `proof_chain.host_argv` (another script, an extra script or a code-loading option).
    HostArgv,
    /// The host's spawn environment holds a `proof_chain.host_deny_env` name.
    HostEnv,
    /// The provider's spawn environment names no session.
    NoSession,
    /// Another host-spawned provider carries the same session, or the process list could not be read.
    SessionShared,
}

impl Refusal {
    /// The metric label.
    pub fn label(self) -> &'static str {
        match self {
            Refusal::Inactive => "inactive",
            Refusal::NoAgent => "no_agent",
            Refusal::Unknown => "unknown",
            Refusal::Reused => "reused",
            Refusal::AgentUnsigned => "agent_unsigned",
            Refusal::NotProvider => "not_provider",
            Refusal::NotHost => "not_host",
            Refusal::HostParent => "host_parent",
            Refusal::HostArgv => "host_argv",
            Refusal::HostEnv => "host_env",
            Refusal::NoSession => "no_session",
            Refusal::SessionShared => "session_shared",
        }
    }
}

/// The chain of `role` when its lineage proof runs on this operating system (`primary_proof = "lineage"`, `proof_chain.os` names it).
pub fn active(role: &Role) -> Option<&ProofChain> {
    if role.primary_proof != super::schema::PrimaryProof::Lineage {
        return None;
    }
    role.proof_chain.as_ref().filter(|c| c.os.iter().any(|o| o == std::env::consts::OS))
}

fn signed(p: &Probe, allowed: &[ProofSignature]) -> bool {
    p.cs_valid == Some(true) && p.team.as_deref().zip(p.signing_id.as_deref()).is_some_and(|(t, i)| allowed.iter().any(|s| s.team == t && s.identifier == i))
}

/// Read `pid`'s hop, probe it, and read the hop again: the generation must not change while it is probed, and must not be newer than
/// `child_start` (a parent always starts before its child; a newer one is a reused pid).
fn read(view: &dyn View, pid: u32, child_start: u64) -> Result<(Hop, Probe), Refusal> {
    let before = view.hop(pid).ok_or(Refusal::Unknown)?;
    if before.start > child_start {
        return Err(Refusal::Reused);
    }
    let seen = view.probe(pid);
    let after = view.hop(pid).ok_or(Refusal::Unknown)?;
    if after.start != before.start || after.ppid != before.ppid {
        return Err(Refusal::Reused);
    }
    Ok((before, seen.ok_or(Refusal::Unknown)?))
}

/// The nearest agent-harness ancestor of `start` (never `start` itself), with its hop and probe.
fn nearest_agent(view: &dyn View, start: u32) -> Result<(u32, Hop, Probe), Refusal> {
    let mut child = view.hop(start).ok_or(Refusal::Unknown)?;
    for _ in 0..crate::defaults::num("mesh_identity.agent_ancestor_depth") {
        match child.ppid {
            0 => return Err(Refusal::Unknown),
            1 => return Err(Refusal::NoAgent),
            _ => {}
        }
        let pid = child.ppid;
        let (hop, seen) = read(view, pid, child.start)?;
        if let Classification::Agent(_) = ah_core::procid::classify_process(&seen) {
            return Ok((pid, hop, seen));
        }
        child = hop;
    }
    Err(Refusal::Unknown)
}

/// The chain shape of `start` against `chain`: A, P, H matched by signature, ppid(H) = `host_ppid`. No session or uniqueness check
/// (the daemon proves the rest).
pub fn chain_of(view: &dyn View, start: u32, chain: &ProofChain, host_ppid: u32) -> Result<Chain, Refusal> {
    let (a, a_hop, a_probe) = nearest_agent(view, start)?;
    if !signed(&a_probe, &chain.agent) {
        return Err(Refusal::AgentUnsigned);
    }
    let (p_hop, p_probe) = read(view, a_hop.ppid, a_hop.start)?;
    if !signed(&p_probe, &chain.provider) {
        return Err(Refusal::NotProvider);
    }
    let (h_hop, h_probe) = read(view, p_hop.ppid, p_hop.start)?;
    if !signed(&h_probe, &chain.host) {
        return Err(Refusal::NotHost);
    }
    if h_hop.ppid != host_ppid {
        return Err(Refusal::HostParent);
    }
    host_launch(view, p_hop.ppid, chain)?;
    Ok(Chain { agent: (a, a_hop.start), provider: (a_hop.ppid, p_hop.start), host: (p_hop.ppid, h_hop.start) })
}

/// The host `pid` was launched as one of `chain.host_argv` with no `chain.host_deny_env` name in its spawn environment. A signed Node
/// or Electron host runs whatever script it is given, so the signature alone does not make it the host. Unreadable fails. This
/// hardens the proof; it does not make it unforgeable: a host already running other code can rewrite its own argument memory (the
/// daemon's binding to the host pid the host app reports is the check that does not rest on it).
fn host_launch(view: &dyn View, pid: u32, chain: &ProofChain) -> Result<(), Refusal> {
    let l = view.launch(pid, &chain.host_deny_env).ok_or(Refusal::Unknown)?;
    if !l.env_present.is_empty() {
        return Err(Refusal::HostEnv);
    }
    if chain.host_argv.iter().any(|shape| launched_as(&l, shape)) { Ok(()) } else { Err(Refusal::HostArgv) }
}

/// `pattern` compiled to match a WHOLE string (`None`: invalid, matches nothing).
fn whole(pattern: &str) -> Option<regex::Regex> {
    regex::Regex::new(&format!("^(?:{pattern})$")).ok()
}

/// Whether launch `l` has the shape `s`: the exec path and `argv[0]`, then only allowed options, then the script (or nothing at all),
/// then no other script except a pinned flag value. Every pattern is compiled once per check; an invalid one fails it.
fn launched_as(l: &Launch, s: &HostArgv) -> bool {
    let matches = |re: &Option<regex::Regex>, text: &str| re.as_ref().is_some_and(|re| re.is_match(text));
    let (Some(argv0), Some(first)) = (s.argv0.as_deref(), l.argv.first()) else { return false };
    // `first.is_empty()` changes nothing for today's shipped `argv0` patterns (none matches an empty word); it is kept on purpose so a
    // later shipped pattern that can match the empty string (`.*`) still never accepts an empty argv[0] as a launch shape
    if first.is_empty() || !matches(&whole(&s.exec), &l.exec) || !matches(&whole(argv0), first) {
        return false;
    }
    let options: Vec<Option<regex::Regex>> = s.options.iter().map(|o| whole(o)).collect();
    let args = l.argv.get(1..).unwrap_or_default();
    let opts = args.iter().take_while(|a| options.iter().any(|o| matches(o, a))).count();
    let rest = args.get(opts..).unwrap_or_default();
    let Some(script) = &s.script else { return rest.is_empty() };
    let Some((first, tail)) = rest.split_first() else { return false };
    if !matches(&whole(script), first) {
        return false;
    }
    let script_like = match s.script_like.as_deref().map(regex::Regex::new) {
        Some(Ok(re)) => Some(re),
        Some(Err(_)) => return false,
        None => None,
    };
    let flags: Vec<(&str, Option<regex::Regex>)> = s.flag_values.iter().map(|(f, re)| (f.as_str(), whole(re))).collect();
    let mut i = 0;
    while let Some(a) = tail.get(i) {
        let flag = flags.iter().find_map(|(f, re)| {
            if a == f {
                Some((re, tail.get(i + 1).map(String::as_str), 2))
            } else {
                a.strip_prefix(f).and_then(|r| r.strip_prefix('=')).map(|v| (re, Some(v), 1))
            }
        });
        match flag {
            Some((re, Some(v), step)) if matches(re, v) => i += step,
            Some(_) => return false,
            None if script_like.as_ref().is_some_and(|re| re.is_match(a)) => return false,
            None => i += 1,
        }
    }
    true
}

/// Whether `start` runs anywhere under a host's session: some ancestor is a signed provider whose parent is the signed host with
/// ppid `host_ppid`. Every ancestor is checked, not only the nearest agent's parent, so nothing inserted between the caller and the
/// host's session (a nested `claude -p`, a copy of a shell named like an agent, a forking wrapper) takes it out. Which harness's role
/// rules and lock apply to an agent comes from here, whatever its environment says; a Codex agent or a Claude by path only is hosted
/// too (it never proves). A walk that cannot finish (unreadable, vanished, too deep, a reused pid) is [`Hosting::Unknown`]: the caller
/// decides fail-closed.
pub fn hosted_by(view: &dyn View, start: u32, chain: &ProofChain, host_ppid: u32) -> Hosting {
    let Some(mut child) = view.hop(start) else { return Hosting::Unknown };
    for _ in 0..crate::defaults::num("mesh_identity.agent_ancestor_depth") {
        match child.ppid {
            0 => return Hosting::Unknown,
            1 => return Hosting::NotHosted,
            _ => {}
        }
        let Ok((hop, seen)) = read(view, child.ppid, child.start) else { return Hosting::Unknown };
        if signed(&seen, &chain.provider) {
            match read(view, hop.ppid, hop.start) {
                Ok((h_hop, h_probe)) if signed(&h_probe, &chain.host) && h_hop.ppid == host_ppid => return Hosting::Hosted,
                // a provider the caller ran itself (not the host's): keep walking
                Ok(_) => {}
                Err(_) => return Hosting::Unknown,
            }
        }
        child = hop;
    }
    Hosting::Unknown
}

/// What [`hosted_by`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hosting {
    /// Under the host's session.
    Hosted,
    /// A fully read chain that reached init/launchd without one.
    NotHosted,
    /// The chain could not be read to the end.
    Unknown,
}

/// The full process proof of `start` under `role`: [`chain_of`], the session from P's spawn environment, and (with
/// `proof_unique_sid`) no other host-spawned provider carrying it. The chain is read again at the end: a hop that changed meanwhile
/// fails the proof.
pub fn prove(view: &dyn View, start: u32, role: &Role) -> Result<Proof, Refusal> {
    let chain = active(role).ok_or(Refusal::Inactive)?;
    let host_ppid = role.proof_host_ppid.ok_or(Refusal::Inactive)?;
    let sid_env = role.proof_sid_env.as_deref().filter(|s| !s.is_empty()).ok_or(Refusal::Inactive)?;
    let found = chain_of(view, start, chain, host_ppid)?;
    let session = view.spawn_env(found.provider.0, sid_env).filter(|s| !s.trim().is_empty()).ok_or(Refusal::NoSession)?;
    if role.proof_unique_sid && shared(view, &found, chain, sid_env, &session)? {
        return Err(Refusal::SessionShared);
    }
    if chain_of(view, start, chain, host_ppid)? != found {
        return Err(Refusal::Reused);
    }
    Ok(Proof { chain: found, session })
}

/// Whether another provider spawned by a signed host carries `session`. A provider whose parent is not a signed host (the agent
/// harness's own helper child carries the same session) is not a second session holder; one that carries it but cannot be read is
/// counted as one (unknown is not unique).
fn shared(view: &dyn View, found: &Chain, chain: &ProofChain, sid_env: &str, session: &str) -> Result<bool, Refusal> {
    let pids = view.pids().ok_or(Refusal::SessionShared)?;
    let every = (crate::defaults::num("primary_proof.scan_beat_every") as usize).max(1);
    for (i, q) in pids.into_iter().filter(|q| *q != found.provider.0).enumerate() {
        if i % every == 0 {
            view.beat();
        }
        if view.spawn_env(q, sid_env).as_deref() != Some(session) {
            continue;
        }
        // a process carrying the session that cannot be read: it cannot be shown NOT to be a second holder (fail closed)
        let Some(probe) = view.probe(q) else { return Ok(true) };
        if !signed(&probe, &chain.provider) {
            continue;
        }
        let Some(parent) = view.hop(q).and_then(|h| view.probe(h.ppid)) else { return Ok(true) };
        if signed(&parent, &chain.host) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Which loaded harness the process `start` runs under by its real process chain ([`hosted_by`] over every active harness file whose
/// lineage proof is active on this system), whatever the caller's environment detects, chooses or switches off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainHarness {
    /// Under this harness's session (the first in load order).
    Hosted(String),
    /// Under none: every chain was read to the end.
    NotHosted,
    /// A chain could not be read to the end: the named harness (the first with an active proof) is the one whose lock must hold.
    Unknown(String),
}

/// [`ChainHarness`] of `start` over `reg`. `NotHosted` when no harness has an active proof. Each harness's switch and proof keys are
/// the guarded ones ([`super::safety::guarded_role`]).
pub fn harness_of_chain(reg: &super::Registry, view: &dyn View, start: u32) -> ChainHarness {
    let mut unknown = None;
    // an untrusted file's switch and proof keys are its pristine twin's: an unreviewed edit never takes the chain check off
    for h in reg.harnesses.iter().filter(|h| super::safety::guarded_active(h)) {
        let role = super::safety::guarded_role(h);
        let (Some(chain), Some(ppid)) = (active(&role), role.proof_host_ppid) else { continue };
        match hosted_by(view, start, chain, ppid) {
            Hosting::Hosted => return ChainHarness::Hosted(h.name.clone()),
            Hosting::Unknown => unknown = unknown.or_else(|| Some(h.name.clone())),
            Hosting::NotHosted => {}
        }
    }
    unknown.map_or(ChainHarness::NotHosted, ChainHarness::Unknown)
}

/// A read op's rows: `(op, target id)` -> the rows, `None` when it failed.
pub type Rows<'a> = dyn Fn(&str, Option<&str>) -> Option<Vec<serde_json::Value>> + 'a;

/// Why the daemon-side root check failed (each is "not proven"; the label is counted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootFail {
    /// The host could not say, or did not list the session exactly once.
    Unknown,
    /// The session is listed but not live (`root.live_states`: a finished chat is not a caller, so a process carrying its id is
    /// not that chat).
    NotLive,
    /// The session's checkout is not the main one.
    NotMain,
}

impl RootFail {
    /// The metric label.
    pub fn label(self) -> &'static str {
        match self {
            RootFail::Unknown => "root_unknown",
            RootFail::NotLive => "not_live",
            RootFail::NotMain => "root",
        }
    }
}

/// Whether the daemon-side root check holds for `session` under `root` ([`root_check`]).
pub fn root_holds(root: &super::schema::ProofRoot, session: &str, rows: &Rows<'_>) -> bool {
    root_check(root, session, rows).is_ok()
}

/// The daemon-side root check for `session` under `root`: the session row of `root.session_op` (exactly one) is in a live state
/// (`root.state_field` names one of `root.live_states`; a missing or unknown state is not live) and names a checkout whose
/// `root.root_field` is true. `rows(op, id)` runs a read op (with target `{id}` when given) and returns its rows; any failure fails.
pub fn root_check(root: &super::schema::ProofRoot, session: &str, rows: &Rows<'_>) -> Result<(), RootFail> {
    session_check(root, session, None, rows)
}

/// [`root_check`], or with `want` (a host workspace id) whether the LIVE session's own checkout is that workspace instead of the main
/// one: the proof that a caller is the agent of one named workspace (the recorded parent of a Code Mode worker). An empty `want` fails.
pub fn session_check(root: &super::schema::ProofRoot, session: &str, want: Option<&str>, rows: &Rows<'_>) -> Result<(), RootFail> {
    let sessions = rows(&root.session_op, None).ok_or(RootFail::Unknown)?;
    let mut hits = sessions.iter().filter(|r| r.get(&root.session_field).and_then(serde_json::Value::as_str) == Some(session));
    let (Some(row), None) = (hits.next(), hits.next()) else { return Err(RootFail::Unknown) };
    let state = row.get(&root.state_field).and_then(serde_json::Value::as_str);
    if !state.is_some_and(|s| root.live_states.iter().any(|l| l == s)) {
        return Err(RootFail::NotLive);
    }
    let worktree = row.get(&root.worktree_field).and_then(serde_json::Value::as_str).filter(|w| !w.is_empty()).ok_or(RootFail::NotMain)?;
    if let Some(want) = want {
        return if !want.is_empty() && worktree == want { Ok(()) } else { Err(RootFail::NotMain) };
    }
    let main = rows(&root.root_op, Some(worktree))
        .ok_or(RootFail::Unknown)?
        .into_iter()
        .next()
        .and_then(|r| r.get(&root.root_field).and_then(serde_json::Value::as_bool));
    if main == Some(true) { Ok(()) } else { Err(RootFail::NotMain) }
}

/// Whether `host` is a host process the host app itself reports as LIVE (`[role] proof_host_pid`: each op's first row names a pid in
/// its field, and its `live_field` equals `live_equals`). A process launched beside the real host (a copy of its signed binary,
/// another script) is never the one the app reports.
/// Any op that fails is skipped; none matching (or none configured) is false.
pub fn host_bound(pids: &[super::schema::ProofHostPid], host: u32, rows: &Rows<'_>) -> bool {
    pids.iter().any(|p| {
        let (Some(live_field), Some(live_equals)) = (p.live_field.as_deref(), p.live_equals.as_ref()) else { return false };
        let Some(row) = rows(&p.op, None).and_then(|r| r.into_iter().next()) else { return false };
        row.get(live_field) == Some(live_equals) && row.get(&p.field).and_then(serde_json::Value::as_u64) == Some(u64::from(host))
    })
}

#[cfg(test)]
mod tests;
