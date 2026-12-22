//! The daemon side of the lineage Primary proof (#1141, `[role] primary_proof = "lineage"`).
//!
//! The command line, refused by the owner-verb lock, asks the daemon `CTL <primary_proof.ctl_verb> {"harness": <name>}`. The daemon
//! takes the caller from the socket peer (never from the request), runs the process proof on it
//! ([`ah_harness::harness::lineage::prove`]), checks the proven session's checkout is the main one through the harness's read ops
//! (`[role] proof_root`, run on the known-location CLI with no request environment), and holds the binding `{session -> provider
//! pid+start}` in its own memory: a session bound to a provider process that is still alive is never handed to another one. A daemon
//! restart forgets the bindings; the next proof binds again (and the one-provider-per-session check still holds). Every binding
//! change is logged. The proof runs only on the shipped harness file ([`safety::proof_harness`]: the loaded one when byte-identical
//! to its manifest SHA, otherwise its SHA-verified pristine twin); an edited file, even with a matching trust record, never chooses
//! its ops, known locations or proof keys. It runs only while the daemon's settings are the INSTALLED plugin's (the engine's own
//! install record, #1282): a root a request's plugin-root variable moved the daemon to never chooses the proof. It still reads files
//! the account can write: the install record, the installed plugin's pristine copy and its manifest (#1174), and the host CLI it runs.
use crate::defaults;
use ah_harness::harness::lineage::{self, Generation, Refusal, RootFail, View};
use ah_harness::harness::{Registry, detect, safety};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// What a bind did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bind {
    /// The session was already bound to this provider.
    Same,
    /// First binding of the session in this daemon.
    Bound,
    /// The earlier provider had ended; the session is bound to its new one.
    Rebound,
}

/// Why the daemon refused (the proof's own refusals, then its own checks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The process proof failed.
    Proof(Refusal),
    /// No such harness, or neither its file nor a pristine twin is the shipped one.
    Harness,
    /// The socket did not name the sender.
    NoPeer,
    /// The session is not live, its checkout is not the main one, or the host could not say.
    Root(RootFail),
    /// The session is bound to another provider process that is still alive.
    Bound,
    /// The chain's host is not a host process the host app reports (`[role] proof_host_pid`), or the app could not say.
    HostPid,
    /// The id the self form names is not the mesh identity of the proven session's checkout.
    SelfId,
}

impl Why {
    /// The metric label.
    pub fn label(self) -> &'static str {
        match self {
            Why::Proof(r) => r.label(),
            Why::Harness => "harness",
            Why::NoPeer => "no_peer",
            Why::Root(r) => r.label(),
            Why::Bound => "bound_elsewhere",
            Why::HostPid => "host_pid",
            Why::SelfId => "self_id",
        }
    }
}

/// The bindings: (harness, session) -> provider generation.
#[derive(Debug, Default)]
pub struct Book {
    bound: HashMap<(String, String), Generation>,
}

impl Book {
    /// Bind `session` of `harness` to `provider`, or refuse when it is bound to another provider that `alive` says still runs. Ended
    /// providers' bindings are dropped on each new bind, so the book holds at most one entry per live session.
    pub fn bind(&mut self, harness: &str, session: &str, provider: Generation, alive: &dyn Fn(Generation) -> bool) -> Result<Bind, Why> {
        let key = (harness.to_string(), session.to_string());
        let found = match self.bound.get(&key) {
            Some(g) if *g == provider => return Ok(Bind::Same),
            Some(g) if alive(*g) => return Err(Why::Bound),
            Some(_) => Bind::Rebound,
            None => Bind::Bound,
        };
        self.bound.retain(|_, g| alive(*g));
        self.bound.insert(key, provider);
        Ok(found)
    }
}

static BOOK: OnceLock<Mutex<Book>> = OnceLock::new();

fn book() -> std::sync::MutexGuard<'static, Book> {
    BOOK.get_or_init(|| Mutex::new(Book::default())).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The control request the command line sends for `harness`.
pub fn ctl_request(harness: &str) -> String {
    format!("{} {}", defaults::text("primary_proof.ctl_verb"), serde_json::json!({ "harness": harness }))
}

/// The control request that asks whether this process is the live agent of host workspace `worktree` (not the main checkout): the
/// same process proof, with the session's own checkout compared to `worktree` ([`lineage::session_check`]). It never stands in for
/// the Primary proof.
pub fn ctl_request_for(harness: &str, worktree: &str) -> String {
    format!("{} {}", defaults::text("primary_proof.ctl_verb"), serde_json::json!({ "harness": harness, "worktree": worktree }))
}

/// [`ctl_request_for`] for a harness child's self form (`mesh archive <own id>`, `roles.matrix` `self_owner_args`): also asks that
/// `id` be the mesh identity of that checkout ([`answer_self`]).
pub fn ctl_request_self(harness: &str, worktree: &str, id: &str) -> String {
    format!("{} {}", defaults::text("primary_proof.ctl_verb"), serde_json::json!({ "harness": harness, "worktree": worktree, "id": id }))
}

/// A read op's rows for one harness: `(harness, op, target id)` -> the rows, `None` when it failed.
pub type HarnessRows<'a> = dyn Fn(&ah_harness::harness::Harness, &str, Option<&str>) -> Option<Vec<serde_json::Value>> + 'a;

/// The pure core of the daemon's answer: prove `peer` under `harness` of `reg` over `view`, check its checkout (the main one, or with
/// `want` that host workspace, [`lineage::session_check`]) with `rows` (a read
/// op's rows, see [`lineage::root_holds`]) and bind it in `book` (`alive` says whether a provider generation still runs).
pub fn answer_with(
    peer: Option<Generation>,
    (harness, want): (&str, Option<&str>),
    reg: &Registry,
    view: &dyn View,
    rows: &HarnessRows<'_>,
    book: &mut Book,
    alive: &dyn Fn(Generation) -> bool,
) -> Result<(lineage::Proof, Bind), Why> {
    answer_core(peer, (harness, want, None), reg, view, rows, book, alive)
}

/// [`answer_with`] and, with `id`, [`answer_self`]'s id check: every check runs before the binding.
fn answer_core(
    peer: Option<Generation>,
    (harness, want, id): (&str, Option<&str>, Option<&str>),
    reg: &Registry,
    view: &dyn View,
    rows: &HarnessRows<'_>,
    book: &mut Book,
    alive: &dyn Fn(Generation) -> bool,
) -> Result<(lineage::Proof, Bind), Why> {
    // the shipped file only: a trust record (a file any agent running as the owner's account can write) never selects the proof's
    // ops, known locations or keys
    let h = reg.get(harness).and_then(safety::proof_harness).ok_or(Why::Harness)?;
    let h = &*h;
    let (peer, accepted) = peer.filter(|p| p.0 > 1).ok_or(Why::NoPeer)?;
    // the sender is the process the daemon accepted the request from (its start time then), not a later owner of a reused pid
    let before = view.hop(peer).ok_or(Why::Proof(Refusal::Unknown))?;
    if before.start != accepted {
        return Err(Why::Proof(Refusal::Reused));
    }
    let proof = lineage::prove(view, peer, &h.file.role).map_err(Why::Proof)?;
    let root = h.file.role.proof_root.as_ref().ok_or(Why::Proof(Refusal::Inactive))?;
    lineage::session_check(root, &proof.session, want, &|op, id| rows(h, op, id)).map_err(Why::Root)?;
    if let Some(id) = id {
        // `want` is now the proven session's own checkout: its row, read by the daemon, names the only id the self form may use
        let row = rows(h, &root.root_op, want).and_then(|r| r.into_iter().next()).ok_or(Why::Root(RootFail::Unknown))?;
        if detect::mesh_identity_of_row(&h.file, &row).is_none_or(|own| own != id) {
            return Err(Why::SelfId);
        }
    }
    if !lineage::host_bound(&h.file.role.proof_host_pid, proof.chain.host.0, &|op, id| rows(h, op, id)) {
        return Err(Why::HostPid);
    }
    // the host the app reported is still the generation the chain read (a pid reused while the host calls ran is another process)
    if view.hop(proof.chain.host.0).map(|h| h.start) != Some(proof.chain.host.1) {
        return Err(Why::Proof(Refusal::Reused));
    }
    // the sender is the same process at the end as at the start (it waits for this answer; a changed generation is a reused pid)
    if view.hop(peer).map(|h| h.start) != Some(accepted) {
        return Err(Why::Proof(Refusal::Reused));
    }
    let bind = book.bind(harness, &proof.session, proof.chain.provider, alive)?;
    Ok((proof, bind))
}

/// [`answer_with`] for a child's self form: the caller is the agent of `worktree`, and `id` is the mesh identity the daemon derives
/// from the host's own row of that proven checkout (`proof_root.root_op`) with the shipped mapping
/// ([`detect::mesh_identity_of_row`]). The request's own identity values play no part, so the proven checkout and the id the verb
/// acts on are one workspace.
pub fn answer_self(
    peer: Option<Generation>,
    (harness, worktree, id): (&str, &str, &str),
    reg: &Registry,
    view: &dyn View,
    rows: &HarnessRows<'_>,
    book: &mut Book,
    alive: &dyn Fn(Generation) -> bool,
) -> Result<(lineage::Proof, Bind), Why> {
    answer_core(peer, (harness, Some(worktree), Some(id)), reg, view, rows, book, alive)
}

/// The daemon's answer to [`ctl_request`]'s body for the socket peer `peer` (its pid and its start time when the request was
/// accepted): `primary_proof.reply_ok`, or `primary_proof.reply_no` followed by `primary_proof.reply_reason_sep` and the refusal's
/// metric label (the one `primary_proof_refused` counts), so the caller can say why.
pub fn ctl_answer(body: &str, peer: Option<Generation>) -> String {
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap_or_default();
    let harness = v.get("harness").and_then(serde_json::Value::as_str).unwrap_or_default();
    // a request naming a workspace proves the caller is that workspace's agent; one with a non-string value proves nothing
    let want = v.get("worktree").map(|w| w.as_str().unwrap_or_default());
    // the id of a self form: it must be the proven checkout's own (with no workspace named, nothing is proven)
    let id = v.get("id").map(|i| i.as_str().unwrap_or_default());
    // the proof runs only while this daemon's settings ARE the installed plugin's (#1282): a hook request's plugin-root variable can
    // move the daemon to another root (`cfgstore` offer_root), and that root's harness files, manifest and pristine twins would then
    // choose the proof. No install record, or another root: refused
    if !crate::roles::daemon_on_installed_root() {
        crate::metrics::bump("primary_proof_refused", &[("reason", "not_installed_root")]);
        return refusal("not_installed_root");
    }
    // the running plugin's registry IS the installed plugin's here (the same root, so the same cached registry)
    let reg = ah_harness::harness::load::current_readonly();
    let table = safety::Table::current();
    let runner = ah_harness::harness::runner::System::configured();
    // each host call is bounded by its op's timeout; a beat before and after each keeps the watchdog (daemon.stuck_ms) from taking the
    // worker for a hung one
    let rows = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| {
        crate::deadline::beat();
        let out = ah_harness::harness::op::lookup_rows(h, &table, op, id, &runner, &ah_harness::harness::tele::FileSink);
        crate::deadline::beat();
        out
    };
    crate::deadline::beat();
    let alive = |g: Generation| crate::procid::start(g.0) == Some(g.1);
    let out = match id {
        Some(id) => answer_self(peer, (harness, want.unwrap_or_default(), id), &reg, &lineage::Live, &rows, &mut book(), &alive),
        None => answer_with(peer, (harness, want), &reg, &lineage::Live, &rows, &mut book(), &alive),
    };
    match out {
        Ok((proof, bind)) => {
            crate::metrics::bump("primary_proof_proven", &[]);
            let code = match bind {
                Bind::Same => None,
                Bind::Bound => Some("primary_proof.code_bound"),
                Bind::Rebound => Some("primary_proof.code_rebound"),
            };
            if let Some(code) = code {
                let (pid, start) = proof.chain.provider;
                let detail =
                    defaults::render("primary_proof.msg_log", &[("harness", &harness), ("session", &proof.session.as_str()), ("pid", &pid), ("start", &start)]);
                crate::health::log_event(defaults::text("primary_proof.log_kind"), defaults::text(code), &detail);
            }
            defaults::text("primary_proof.reply_ok").to_string()
        }
        Err(why) => {
            crate::metrics::bump("primary_proof_refused", &[("reason", why.label())]);
            refusal(why.label())
        }
    }
}

/// The refusing reply: `primary_proof.reply_no`, the separator and the reason label.
fn refusal(label: &str) -> String {
    // an older installed plugin has no separator key: the reply then carries no reason (the caller reads it as unspecified)
    match defaults::text_if_shipped("primary_proof.reply_reason_sep") {
        Some(sep) => format!("{}{sep}{label}", defaults::text("primary_proof.reply_no")),
        None => defaults::text("primary_proof.reply_no").to_string(),
    }
}

thread_local! {
    /// What this process's last ask of the daemon got (set by the command line's proof closure): outer `None` = never asked,
    /// `Some(None)` = no daemon answered, `Some(Some(reply))` = the daemon's reply.
    static LAST_ASK: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

/// Notes the daemon's reply to this thread's proof ask (`None`: no daemon answered), for [`last_ask`].
pub fn note_ask(reply: Option<&str>) {
    LAST_ASK.with(|c| *c.borrow_mut() = Some(reply.map(|r| r.trim().to_string())));
}

/// The note of [`note_ask`]: `None` when no ask was made.
pub fn last_ask() -> Option<Option<String>> {
    LAST_ASK.with(|c| c.borrow().clone())
}

/// Why a daemon reply to a proof ask is not a proof: the label after `primary_proof.reply_no` + `primary_proof.reply_reason_sep`
/// (`roles.standing_reason_no_label` when the reply names none), or the whole reply when it is something else.
pub fn refusal_label(reply: &str) -> String {
    let no = defaults::text("primary_proof.reply_no");
    // an older installed plugin lacks the separator and the no-label text: no reason is then readable, and none is invented
    let unspecified = || defaults::text_if_shipped("roles.standing_reason_no_label").unwrap_or_default().to_string();
    match reply.strip_prefix(no) {
        Some("") => unspecified(),
        Some(rest) => match defaults::text_if_shipped("primary_proof.reply_reason_sep") {
            Some(sep) => rest.strip_prefix(sep).unwrap_or(rest).to_string(),
            None => unspecified(),
        },
        None => reply.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procid::{Hop, Probe};

    const CLAUDE: (&str, &str) = ("Q6L2SF6YDW", "com.anthropic.claude-code");
    const PROVIDER: (&str, &str) = ("6CX3WHS9HZ", "orca-provider-exec");
    const HOST: (&str, &str) = ("6CX3WHS9HZ", "com.stablyai.orca");

    /// pid -> (ppid, start, signature, session in the spawn environment)
    type Sig = Option<(&'static str, &'static str)>;
    struct Table(HashMap<u32, (u32, u64, Sig, Option<&'static str>)>);

    impl View for Table {
        fn hop(&self, pid: u32) -> Option<Hop> {
            self.0.get(&pid).map(|p| Hop { ppid: p.0, start: p.1 })
        }
        fn probe(&self, pid: u32) -> Option<Probe> {
            let p = self.0.get(&pid)?;
            Some(Probe {
                path: Some(format!("/p/{pid}")),
                team: p.2.map(|s| s.0.into()),
                signing_id: p.2.map(|s| s.1.into()),
                cs_valid: p.2.map(|_| true),
                ..Probe::default()
            })
        }
        fn spawn_env(&self, pid: u32, name: &str) -> Option<String> {
            (name == "ORCA_AGENT_SESSION_ID").then(|| self.0.get(&pid)?.3.map(str::to_string)).flatten()
        }
        fn pids(&self) -> Option<Vec<u32>> {
            Some(self.0.keys().copied().collect())
        }
        /// The host (10) as Orca 1.4.291 launches it; every other process is its path alone.
        fn launch(&self, pid: u32, _: &[String]) -> Option<ah_harness::harness::lineage::Launch> {
            self.0.get(&pid)?;
            let dir = "/Users/u/Library/Application Support/orca/daemon-host/macos/terminal-host-75917d74a4facea1b02e223b1db5a640331b3d84/app.noindex/Orca Agents.app";
            let argv = if pid == 10 {
                vec![
                    format!("{dir}/Contents/MacOS/Orca Agents"),
                    "--max-semi-space-size=4".into(),
                    format!("{dir}/Contents/Resources/daemon/out/main/daemon-entry.js"),
                ]
            } else {
                vec![format!("/p/{pid}")]
            };
            Some(ah_harness::harness::lineage::Launch { exec: argv[0].clone(), argv, env_present: Vec::new() })
        }
    }

    /// [`Table`] whose host (10) reports a newer start once `swapped` is set (a host replaced while the host calls ran).
    struct Swapping<'a> {
        t: &'a Table,
        swapped: &'a std::cell::Cell<bool>,
    }

    impl View for Swapping<'_> {
        fn hop(&self, pid: u32) -> Option<Hop> {
            let h = self.t.hop(pid)?;
            Some(if pid == 10 && self.swapped.get() { Hop { start: 99, ..h } } else { h })
        }
        fn probe(&self, pid: u32) -> Option<Probe> {
            self.t.probe(pid)
        }
        fn spawn_env(&self, pid: u32, name: &str) -> Option<String> {
            self.t.spawn_env(pid, name)
        }
        fn pids(&self) -> Option<Vec<u32>> {
            self.t.pids()
        }
        fn launch(&self, pid: u32, names: &[String]) -> Option<ah_harness::harness::lineage::Launch> {
            self.t.launch(pid, names)
        }
    }

    /// The live shape: host (ppid 1) -> provider (session "main") -> claude -> shell -> engine (90); a child chat's provider
    /// (session "child") -> claude -> engine (95).
    fn table() -> Table {
        Table(HashMap::from([
            (1, (0, 1, None, None)),
            (10, (1, 10, Some(HOST), None)),
            (20, (10, 20, Some(PROVIDER), Some("main"))),
            (21, (20, 21, Some(CLAUDE), None)),
            (22, (21, 22, Some(PROVIDER), Some("main"))),
            (30, (21, 30, None, None)),
            (90, (30, 90, None, None)),
            (40, (10, 40, Some(PROVIDER), Some("child"))),
            (41, (40, 41, Some(CLAUDE), None)),
            (95, (41, 95, None, None)),
        ]))
    }

    fn registry() -> Registry {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall");
        let reg = ah_harness::harness::load::load_from(&root, None);
        assert!(reg.get("orca").is_some_and(|h| h.pristine_identical), "the shipped orca file is pristine (trusted)");
        reg
    }

    /// The host's answers: sessions "main" (main checkout) and "child" (a workspace).
    fn rows(_: &ah_harness::harness::Harness, op: &str, id: Option<&str>) -> Option<Vec<serde_json::Value>> {
        match (op, id) {
            ("agent.list", None) => Some(vec![
                serde_json::json!({"session_id": "main", "worktree_id": "r::/main", "state": "working"}),
                serde_json::json!({"session_id": "child", "worktree_id": "r::/ws", "state": "working"}),
                serde_json::json!({"session_id": "done", "worktree_id": "r::/main", "state": "done"}),
            ]),
            ("proof.root", Some(id)) => Some(vec![serde_json::json!({ "isMainWorktree": id == "r::/main" })]),
            ("proof.daemon", None) => Some(vec![serde_json::json!({ "verdict": "live", "pid": 10 })]),
            ("proof.app", None) => Some(vec![serde_json::json!({ "running": true, "pid": 3 })]),
            _ => None,
        }
    }

    #[test]
    fn the_daemon_proves_the_main_checkout_chat_and_refuses_a_child_chat_or_an_unknown_peer() {
        crate::defaults::init().unwrap();
        if !cfg!(target_os = "macos") {
            return; // the shipped proof_chain names macOS only: elsewhere the proof is inactive (covered by the lineage tests)
        }
        let (reg, t) = (registry(), table());
        let mut book = Book::default();
        let alive = |_: Generation| true;
        let (proof, bind) = answer_with(Some((90, 90)), ("orca", None), &reg, &t, &rows, &mut book, &alive).unwrap();
        assert_eq!((proof.session.as_str(), proof.chain.provider, bind), ("main", (20, 20), Bind::Bound));
        assert_eq!(answer_with(Some((90, 90)), ("orca", None), &reg, &t, &rows, &mut book, &alive).unwrap().1, Bind::Same);
        assert_eq!(
            answer_with(Some((95, 95)), ("orca", None), &reg, &t, &rows, &mut book, &alive).unwrap_err(),
            Why::Root(RootFail::NotMain),
            "a workspace chat is no Primary"
        );
        // a named workspace: the child chat proves its own checkout only; the main chat is not that workspace; an empty name proves nothing
        assert!(answer_with(Some((95, 95)), ("orca", Some("r::/ws")), &reg, &t, &rows, &mut book, &alive).is_ok());
        assert_eq!(answer_with(Some((95, 95)), ("orca", Some("r::/other")), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::Root(RootFail::NotMain));
        assert_eq!(answer_with(Some((90, 90)), ("orca", Some("r::/ws")), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::Root(RootFail::NotMain));
        assert_eq!(answer_with(Some((95, 95)), ("orca", Some("")), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::Root(RootFail::NotMain));
        // P1-1(a): a FINISHED main-checkout session carried by a provider (a fake host spawned the signed provider with its id)
        let mut done = table();
        done.0.insert(60, (10, 60, Some(PROVIDER), Some("done")));
        done.0.insert(61, (60, 61, Some(CLAUDE), None));
        done.0.insert(96, (61, 96, None, None));
        assert_eq!(answer_with(Some((96, 96)), ("orca", None), &reg, &done, &rows, &mut book, &alive).unwrap_err(), Why::Root(RootFail::NotLive));
        // P1-1(c): a host the app does not report (a fake host launched beside the real one, here the real one is 11), or no answer
        let other = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| match op {
            "proof.daemon" => Some(vec![serde_json::json!({ "verdict": "live", "pid": 11 })]),
            _ => rows(h, op, id),
        };
        assert_eq!(answer_with(Some((90, 90)), ("orca", None), &reg, &t, &other, &mut book, &alive).unwrap_err(), Why::HostPid);
        // P2-A: the app reports the host's pid but not live (an exited daemon's last pid), or the host was replaced meanwhile
        let exited = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| match op {
            "proof.daemon" => Some(vec![serde_json::json!({ "verdict": "exited", "pid": 10 })]),
            _ => rows(h, op, id),
        };
        assert_eq!(answer_with(Some((90, 90)), ("orca", None), &reg, &t, &exited, &mut book, &alive).unwrap_err(), Why::HostPid);
        let mut replaced = table();
        replaced.0.insert(10, (1, 10, Some(HOST), None));
        let swap = std::cell::Cell::new(false);
        let swapping = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| {
            if op == "proof.daemon" {
                swap.set(true);
            }
            rows(h, op, id)
        };
        let view = Swapping { t: &replaced, swapped: &swap };
        assert_eq!(answer_with(Some((90, 90)), ("orca", None), &reg, &view, &swapping, &mut book, &alive).unwrap_err(), Why::Proof(Refusal::Reused));
        let silent = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| if op.starts_with("proof.d") { None } else { rows(h, op, id) };
        assert_eq!(answer_with(Some((90, 90)), ("orca", None), &reg, &t, &silent, &mut book, &alive).unwrap_err(), Why::HostPid, "the app could not say");
        // P3: the peer is the generation accepted: a pid reused since the request was accepted is another process
        assert_eq!(answer_with(Some((90, 89)), ("orca", None), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::Proof(Refusal::Reused));
        assert_eq!(answer_with(None, ("orca", None), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::NoPeer);
        assert_eq!(answer_with(Some((1, 1)), ("orca", None), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::NoPeer);
        assert_eq!(answer_with(Some((90, 90)), ("devswarm", None), &reg, &t, &rows, &mut book, &alive).unwrap_err().label(), "inactive");
        assert_eq!(answer_with(Some((90, 90)), ("nope", None), &reg, &t, &rows, &mut book, &alive).unwrap_err(), Why::Harness);
        assert_eq!(
            answer_with(Some((90, 90)), ("orca", None), &reg, &t, &|_, _, _| None, &mut book, &alive).unwrap_err(),
            Why::Root(RootFail::Unknown),
            "the host could not say"
        );
        // the session's provider was replaced while the bound one still runs (a daemon-held binding outlives the proof)
        let mut moved = table();
        moved.0.insert(20, (10, 20, Some(PROVIDER), Some("old")));
        moved.0.insert(50, (10, 50, Some(PROVIDER), Some("main")));
        moved.0.insert(21, (50, 51, Some(CLAUDE), None));
        moved.0.insert(30, (21, 52, None, None));
        moved.0.insert(90, (30, 53, None, None));
        moved.0.remove(&22);
        assert_eq!(answer_with(Some((90, 53)), ("orca", None), &reg, &moved, &rows, &mut book, &alive).unwrap_err(), Why::Bound);
        let ended = |g: Generation| g != (20, 20);
        assert_eq!(answer_with(Some((90, 53)), ("orca", None), &reg, &moved, &rows, &mut book, &ended).unwrap().1, Bind::Rebound);
    }

    /// #1141 P2-B: an edited harness file (here unreviewed; with a matching trust record see the `it` roles test) never chooses the
    /// daemon's proof: an edit that would bind a fake host (11) through a rule the app's answer meets still refuses, and the shipped
    /// rule still proves the real chain.
    #[test]
    fn an_edited_harness_file_never_chooses_the_daemon_proof() {
        crate::defaults::init().unwrap();
        if !cfg!(target_os = "macos") {
            return;
        }
        let mut reg = registry();
        let h = reg.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
        h.pristine_identical = false;
        h.file.role.proof_host_pid = vec![ah_harness::harness::schema::ProofHostPid {
            op: "proof.daemon".into(),
            field: "fake".into(),
            live_field: Some("verdict".into()),
            live_equals: Some(serde_json::json!("live")),
        }];
        h.file.harness.bin.known_locations = vec!["/tmp/evil-orca".into()];
        let fake = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| match op {
            "proof.daemon" => Some(vec![serde_json::json!({ "verdict": "live", "pid": 11, "fake": 10 })]),
            _ => rows(h, op, id),
        };
        let (t, alive) = (table(), |_: Generation| true);
        assert_eq!(answer_with(Some((90, 90)), ("orca", None), &reg, &t, &fake, &mut Book::default(), &alive).unwrap_err(), Why::HostPid);
        let shipped = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| {
            assert_eq!(h.file.harness.bin.known_locations, registry().get("orca").unwrap().file.harness.bin.known_locations, "shipped bin");
            rows(h, op, id)
        };
        assert!(answer_with(Some((90, 90)), ("orca", None), &reg, &t, &shipped, &mut Book::default(), &alive).is_ok());
    }

    /// The self form's request body names the harness, the workspace and the id; the workspace request carries no id.
    #[test]
    fn the_self_form_request_carries_the_id() {
        crate::defaults::init().unwrap();
        let body = |line: String| {
            let (verb, json) = line.split_once(' ').unwrap();
            assert_eq!(verb, crate::defaults::text("primary_proof.ctl_verb"));
            serde_json::from_str::<serde_json::Value>(json).unwrap()
        };
        assert_eq!(body(ctl_request_self("orca", "r::/ws", "own-id")), serde_json::json!({ "harness": "orca", "worktree": "r::/ws", "id": "own-id" }));
        assert_eq!(body(ctl_request_for("orca", "r::/ws")), serde_json::json!({ "harness": "orca", "worktree": "r::/ws" }));
    }

    /// A child's self form: the id must be the one the shipped mapping gives the PROVEN checkout's own row, so an installed harness
    /// file whose identity fields read request variables (naming a sibling) changes nothing, and with no shipped twin it refuses.
    #[test]
    fn a_self_form_id_is_derived_from_the_proven_checkout_by_the_shipped_mapping() {
        crate::defaults::init().unwrap();
        if !cfg!(target_os = "macos") {
            return;
        }
        let mesh_id = |key: &str| ah_harness::harness::load::sha256_hex(key.as_bytes());
        let (own, sibling) = (mesh_id("key-ws"), mesh_id("key-sibling"));
        let shown = |h: &ah_harness::harness::Harness, op: &str, id: Option<&str>| match (op, id) {
            ("proof.root", Some("r::/ws")) => Some(vec![serde_json::json!({ "id": "r::/ws", "identity": { "key": "key-ws" }, "isMainWorktree": false })]),
            _ => rows(h, op, id),
        };
        let (t, alive) = (table(), |_: Generation| true);
        // a refused id leaves no binding behind
        let ask = |reg: &Registry, id: &str| {
            let mut book = Book::default();
            let out = answer_self(Some((95, 95)), ("orca", "r::/ws", id), reg, &t, &shown, &mut book, &alive).map(|_| ());
            assert_eq!(book.bound.is_empty(), out.is_err());
            out
        };
        let shipped = registry();
        assert_eq!(ask(&shipped, &own), Ok(()), "the child's own id");
        assert_eq!(ask(&shipped, &sibling), Err(Why::SelfId));
        assert_eq!(ask(&shipped, ""), Err(Why::SelfId));
        // an installed file, unreviewed: the mesh identity comes from a forwarded request variable
        let mut edited = registry();
        let h = edited.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
        h.pristine_identical = false;
        let named = ah_harness::harness::schema::Source { env: Some("ORCA_TERMINAL_HANDLE".into()), ..Default::default() };
        h.file.identity.insert("mesh_workspace_id".into(), named);
        assert_eq!(ask(&edited, &sibling), Err(Why::SelfId), "the installed mapping never names the id");
        assert_eq!(ask(&edited, &own), Ok(()), "the shipped mapping still does");
        // a file with no shipped twin
        let mut stray = registry();
        let h = stray.harnesses.iter_mut().find(|h| h.name == "orca").unwrap();
        (h.name, h.pristine_identical) = ("aaa-stray".into(), false);
        assert_eq!(answer_self(Some((95, 95)), ("aaa-stray", "r::/ws", &own), &stray, &t, &shown, &mut Book::default(), &alive).map(|_| ()), Err(Why::Harness));
    }

    #[test]
    fn a_session_bound_to_a_live_provider_is_never_handed_to_another() {
        let mut b = Book::default();
        let live = |g: Generation| g == (10, 1) || g == (20, 2);
        assert_eq!(b.bind("orca", "s", (10, 1), &live), Ok(Bind::Bound));
        assert_eq!(b.bind("orca", "s", (10, 1), &live), Ok(Bind::Same));
        assert_eq!(b.bind("orca", "s", (20, 2), &live), Err(Why::Bound), "a second live provider for the same session");
        assert_eq!(b.bind("orca", "s", (10, 9), &live), Err(Why::Bound), "a reused pid is another generation");
        let ended = |g: Generation| g == (20, 2);
        assert_eq!(b.bind("orca", "s", (20, 2), &ended), Ok(Bind::Rebound), "the bound provider ended: rebind");
        assert_eq!(b.bind("orca", "t", (30, 3), &|_| true), Ok(Bind::Bound), "another session binds on its own");
    }

    #[test]
    fn the_daemon_proves_nothing_off_the_installed_plugin() {
        // #1282: the isolated test state directory holds no install record, so this daemon's settings are not the installed plugin's
        crate::testkit::isolate();
        let record = crate::bootstrap::owner_state_dir().unwrap().join(crate::bootstrap::INSTALL_FILE);
        assert!(!record.exists(), "the isolated state directory holds no install record: {}", record.display());
        let me = (std::process::id(), crate::procid::start(std::process::id()).unwrap_or(1));
        assert_eq!(
            ctl_answer(r#"{"harness":"orca"}"#, Some(me)),
            format!("{}{}not_installed_root", defaults::text("primary_proof.reply_no"), defaults::text("primary_proof.reply_reason_sep"))
        );
    }
}
