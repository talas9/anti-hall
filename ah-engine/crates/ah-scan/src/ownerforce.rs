//! Owner force (owner order 2026-12-05): an engine refusal must never lock the owner out of a request they made in chat.
//!
//! The flow, every value in `defaults/owner_force.toml` (`owner_force.*`):
//! 1. Consent: the daemon records `{session, time, prompt}` for each typed prompt the harness delivers (UserPromptSubmit on the
//!    dispatch path; a notice turn such as a wake, a task notification or a teammate message is not the owner typing and records
//!    nothing). Daemon memory only: a file the account can write is no proof, so a daemon restart forgets consent (the owner asks again).
//!    Consent is held per (session, harness process): a prompt recorded under one harness process never replaces the consent of
//!    another. A Primary whose role lookup gives no answer (the host CLI failed, timed out or could not run, or the trust gate held
//!    the lookup op: the engine cannot tell these apart) is not locked out: when the same session under the same harness process was
//!    resolved as the Primary within `owner_force.primary_reuse_ms`, that resolution is reused. A detection tie is never reused; a
//!    fresh child answer is never overridden and forgets the remembered Primary.
//! 2. Grant: the PreToolUse `engine-role-guard` check, about to refuse an engine call that carries the force flag, asks the daemon
//!    to mint a ONE-SHOT grant for that exact call ([`mint`]). It is minted only when the hook payload's session (never one from the
//!    environment) has a recorded prompt within `owner_force.prompt_window_ms`, for the exact argument list (the flag removed) and
//!    the agent-harness process the hook client runs under (subagents run inside it); the directory is audited, not matched. Each
//!    prompt covers `owner_force.mints_per_prompt` agent commands (one prompt, one owner command): every refused forced call of one
//!    command is minted in ONE request, all or none, for one consent ([`mint_batch`], at most `owner_force.max_calls_per_command`);
//!    a retried mint of the same command while its grants are unused re-arms them and spends nothing. A grant lives
//!    `owner_force.grant_ttl_ms`.
//! 3. Use: the command line, refused by a role gate with the flag present, asks the daemon to consume a grant for the same argument
//!    list and harness process ([`consume`]); the daemon reads the harness process from the socket peer, never from the
//!    request. No daemon, no grant (fail closed).
//! 4. Audit: every grant minted and used is logged (`owner_force.log_kind` in the engine log), counted and posted to the owner's
//!    mailbox through the notifier the daemon installs.
//!
//! Only the daemon process mints or consumes ([`arm`]): a hook answered in-process (`dispatch.in_process`) or `ah-engine check`
//! holds no consent and refuses.
use crate::defaults;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};

/// The agent-harness process a grant is bound to: `(pid, start time)` (the start time tells a reused pid apart).
pub type Anchor = (u32, u64);

/// One recorded typed prompt, with the agent-harness process of the hook client that delivered it: a grant is minted only for a
/// request from that same process, so a prompt of one session never lends its consent to a call made under another harness.
#[derive(Debug, Clone)]
struct Consent {
    at_ms: u64,
    prompt: String,
    /// Grants this prompt may still mint (`owner_force.mints_per_prompt` at record time).
    mints_left: u64,
}

/// One minted, unused grant.
#[derive(Debug, Clone)]
struct Grant {
    session: String,
    key: String,
    cwd: String,
    anchor: Anchor,
    expires_ms: u64,
}

/// Why a mint was refused (the word is logged and counted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MintRefusal {
    /// Not the daemon, or owner force is off.
    Unarmed,
    /// The verb is not in `owner_force.verbs`.
    Verb,
    /// No typed prompt of this session within the window.
    NoPrompt,
    /// Strict mode: the prompt does not name the verb.
    NotMentioned,
    /// The harness process could not be found.
    NoAnchor,
    /// The request comes from another harness process than the one that delivered the session's typed prompt.
    OtherHarness,
    /// The prompt's grants are all minted already (one prompt, one owner command).
    Spent,
    /// One command carries more forced calls than `owner_force.max_calls_per_command`.
    TooMany,
}

impl MintRefusal {
    /// The label of the refusal (`owner_force.reason_*`).
    pub fn label(self) -> &'static str {
        defaults::text(match self {
            MintRefusal::Unarmed => "owner_force.reason_unarmed",
            MintRefusal::Verb => "owner_force.reason_verb",
            MintRefusal::NoPrompt => "owner_force.reason_no_prompt",
            MintRefusal::NotMentioned => "owner_force.reason_not_mentioned",
            MintRefusal::NoAnchor => "owner_force.reason_no_anchor",
            MintRefusal::OtherHarness => "owner_force.reason_other_harness",
            MintRefusal::Spent => "owner_force.reason_spent",
            MintRefusal::TooMany => "owner_force.reason_too_many",
        })
    }
}

/// What a command line tells the daemon about a grant it consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    /// The run began changing things: the grant is gone for good.
    Commit,
    /// The run ended before it changed anything: the grant is armed again.
    Refund,
}

/// The consent and grant book. Pure: every method takes the time and the anchor, so tests drive it directly.
#[derive(Debug, Default)]
pub struct Book {
    /// Consent per (session, harness process that delivered the prompt).
    prompts: HashMap<(String, Anchor), Consent>,
    grants: Vec<Grant>,
    /// Grants a command line consumed and has not settled yet ([`Book::settle`]): kept until they expire so a run that stopped before it
    /// changed anything can give its grant back, and never usable meanwhile.
    spent: Vec<Grant>,
    /// When each (session, harness process) was last resolved as the Primary (the role-lookup fallback).
    primaries: HashMap<(String, Anchor), u64>,
}

/// The grant key of a call: its verb and argument list with the force flag removed, as one JSON array.
pub fn key_of(verb: &str, args: &[String]) -> String {
    let mut all = Vec::with_capacity(args.len() + 1);
    all.push(verb.to_string());
    all.extend(strip_flag(args));
    serde_json::Value::from(all).to_string()
}

/// A working directory in its canonical form (symlinks resolved), or as given when it cannot be resolved.
pub fn canonical_cwd(cwd: &str) -> String {
    std::fs::canonicalize(cwd).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| cwd.to_string())
}

/// The force flag (`owner_force.flag`).
pub fn flag() -> &'static str {
    defaults::text("owner_force.flag")
}

/// Whether `args` carry the force flag.
pub fn has_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == flag())
}

/// `args` without the force flag, the order of the rest kept.
pub fn strip_flag(args: &[String]) -> Vec<String> {
    args.iter().filter(|a| *a != flag()).cloned().collect()
}

/// The most forced calls one agent command may carry (`owner_force.max_calls_per_command`, never above `owner_force.max_grants`).
pub fn max_calls_per_command() -> usize {
    defaults::num("owner_force.max_calls_per_command").min(defaults::num("owner_force.max_grants")) as usize
}

/// Whether owner force may cover `verb` (`owner_force.verbs`; `*` = every verb).
pub fn verb_covered(verb: &str) -> bool {
    let all = defaults::text("owner_force.verbs_all");
    defaults::list("owner_force.verbs").iter().any(|v| *v == all || *v == verb)
}

/// Whether `prompt` names `verb` as a word (strict mode, `owner_force.require_prompt_mention`).
fn mentions(prompt: &str, verb: &str) -> bool {
    let p = prompt.to_lowercase();
    let v = verb.to_lowercase();
    p.match_indices(&v).any(|(i, _)| {
        let before = p.get(..i).and_then(|s| s.chars().next_back());
        let after = p.get(i + v.len()..).and_then(|s| s.chars().next());
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'));
        edge(before) && edge(after)
    })
}

impl Book {
    fn prune(&mut self, now: u64) {
        let window = defaults::num("owner_force.prompt_window_ms");
        self.prompts.retain(|_, c| now.saturating_sub(c.at_ms) <= window);
        self.grants.retain(|g| g.expires_ms > now);
        self.spent.retain(|g| g.expires_ms > now);
        let reuse = defaults::num("owner_force.primary_reuse_ms");
        self.primaries.retain(|_, at| now.saturating_sub(*at) <= reuse);
    }

    /// Record a typed prompt of `session` at `now`, delivered by a hook client under the harness process `anchor`. It replaces
    /// only an earlier prompt of the same session under the same harness process: a prompt recorded under another harness process
    /// (another session's agent naming this session) never displaces this one's consent.
    pub fn record_prompt(&mut self, session: &str, prompt: &str, anchor: Anchor, now: u64) {
        if session.is_empty() {
            return;
        }
        self.prune(now);
        let keep = defaults::num("owner_force.prompt_keep_chars") as usize;
        let key = (session.to_string(), anchor);
        bounded_insert(
            &mut self.prompts,
            key,
            Consent { at_ms: now, prompt: prompt.chars().take(keep).collect(), mints_left: defaults::num("owner_force.mints_per_prompt") },
            |c| c.at_ms,
        );
    }

    /// Note that `session` under the harness process `anchor` was resolved as the Primary at `now` (the role-lookup fallback).
    pub fn remember_primary(&mut self, session: &str, anchor: Anchor, now: u64) {
        if session.is_empty() {
            return;
        }
        self.prune(now);
        bounded_insert(&mut self.primaries, (session.to_string(), anchor), now, |at| *at);
    }

    /// Forget that `session` under the harness process `anchor` was resolved as the Primary: a later role answer said it is not
    /// (a child or a narrower role), so a failing lookup after it must not bring the old Primary answer back.
    pub fn forget_primary(&mut self, session: &str, anchor: Anchor) {
        self.primaries.remove(&(session.to_string(), anchor));
    }

    /// Whether `session` under the harness process `anchor` was resolved as the Primary within `owner_force.primary_reuse_ms`.
    pub fn primary_recently(&mut self, session: &str, anchor: Anchor, now: u64) -> bool {
        self.prune(now);
        self.primaries.contains_key(&(session.to_string(), anchor))
    }

    /// Mint a one-shot grant for `verb args` (the flag is removed) in `cwd` under `anchor`, for the payload's `session`.
    pub fn mint(&mut self, session: &str, verb: &str, args: &[String], cwd: &str, anchor: Option<Anchor>, now: u64) -> Result<(), MintRefusal> {
        self.mint_with(session, verb, args, cwd, anchor, now, defaults::num("owner_force.require_prompt_mention") == 1)
    }

    /// [`Book::mint`] with strict mode (`owner_force.require_prompt_mention`) given.
    #[allow(clippy::too_many_arguments)]
    pub fn mint_with(
        &mut self,
        session: &str,
        verb: &str,
        args: &[String],
        cwd: &str,
        anchor: Option<Anchor>,
        now: u64,
        strict: bool,
    ) -> Result<(), MintRefusal> {
        self.mint_batch_with(session, &[(verb.to_string(), args.to_vec())], cwd, anchor, now, strict)
    }

    /// Mint one grant per forced call of ONE agent command (`calls`: verb and argument list each, the flag removed), all or none,
    /// for the payload's `session` in `cwd` under `anchor`: the command spends ONE of the prompt's mints however many forced calls it
    /// carries (one prompt, one owner command). A call that occurs twice gets two grants. When every call already holds an unused
    /// grant of this session and harness process (a retried hook for the same command), those grants are re-armed and nothing is
    /// spent. More than `owner_force.max_calls_per_command` calls mint nothing.
    pub fn mint_batch(&mut self, session: &str, calls: &[(String, Vec<String>)], cwd: &str, anchor: Option<Anchor>, now: u64) -> Result<(), MintRefusal> {
        self.mint_batch_with(session, calls, cwd, anchor, now, defaults::num("owner_force.require_prompt_mention") == 1)
    }

    /// [`Book::mint_batch`] with strict mode given.
    pub fn mint_batch_with(
        &mut self,
        session: &str,
        calls: &[(String, Vec<String>)],
        cwd: &str,
        anchor: Option<Anchor>,
        now: u64,
        strict: bool,
    ) -> Result<(), MintRefusal> {
        self.prune(now);
        if calls.len() > max_calls_per_command() {
            return Err(MintRefusal::TooMany);
        }
        if calls.iter().any(|(verb, _)| !verb_covered(verb)) {
            return Err(MintRefusal::Verb);
        }
        let has_session = self.prompts.keys().any(|(s, _)| s == session);
        let Some(anchor) = anchor else { return Err(if has_session { MintRefusal::NoAnchor } else { MintRefusal::NoPrompt }) };
        // the consent belongs to the harness process that delivered the prompt: a request from any other (another session's agent
        // feeding this session's id to the engine) mints nothing
        let Some(c) = self.prompts.get_mut(&(session.to_string(), anchor)) else {
            return Err(if has_session { MintRefusal::OtherHarness } else { MintRefusal::NoPrompt });
        };
        if strict && calls.iter().any(|(verb, _)| !mentions(&c.prompt, verb)) {
            return Err(MintRefusal::NotMentioned);
        }
        // how many grants each distinct call needs (a call named twice in the command runs twice)
        let mut need: Vec<(String, usize)> = Vec::new();
        for (verb, args) in calls {
            let key = key_of(verb, args);
            match need.iter_mut().find(|(k, _)| *k == key) {
                Some((_, n)) => *n += 1,
                None => need.push((key, 1)),
            }
        }
        let mine = |g: &Grant, key: &str| g.key == key && g.anchor == anchor && g.session == session;
        let held = |grants: &[Grant], key: &str| grants.iter().filter(|g| mine(g, key)).count();
        let missing: usize = need.iter().map(|(k, n)| n.saturating_sub(held(&self.grants, k))).sum();
        // one prompt, one owner command (`owner_force.mints_per_prompt`): the consent is spent at mint, once per command; the same
        // command minted again while its grants are unused (a retried hook) re-arms them: no second use, nothing spent
        if missing > 0 {
            if c.mints_left == 0 {
                return Err(MintRefusal::Spent);
            }
            c.mints_left -= 1;
        }
        let expires_ms = now + defaults::num("owner_force.grant_ttl_ms");
        let at = canonical_cwd(cwd);
        for g in self.grants.iter_mut().filter(|g| need.iter().any(|(k, _)| mine(g, k))) {
            g.expires_ms = expires_ms;
            g.cwd.clone_from(&at);
        }
        // room for the new grants: the oldest grants of other commands leave first, never one this command holds
        let max = defaults::num("owner_force.max_grants") as usize;
        while self.grants.len() + missing > max {
            let Some(i) = self.grants.iter().position(|g| !need.iter().any(|(k, _)| mine(g, k))) else { break };
            self.grants.remove(i);
        }
        for (key, n) in &need {
            for _ in held(&self.grants, key)..*n {
                self.grants.push(Grant { session: session.to_string(), key: key.clone(), cwd: at.clone(), anchor, expires_ms });
            }
        }
        Ok(())
    }

    /// Consume the grant for `verb args` under `anchor`: `(session, minted cwd)` of the grant, or `None` when there is none. The
    /// directory is not matched: the harness process already binds the grant (anything under it picks its own directory), and the
    /// hook payload's `cwd` can differ from the shell's after a `cd`, which would only refuse the owner's own call. It is audited.
    /// `session` is the caller's session when its environment names one (`owner_force.session_env`): then only a grant minted for
    /// that session is used (two sessions served by one harness process do not share grants); empty = not known, not matched.
    pub fn consume(&mut self, verb: &str, args: &[String], session: &str, anchor: Option<Anchor>, now: u64) -> Option<(String, String)> {
        self.prune(now);
        let anchor = anchor?;
        let key = key_of(verb, args);
        let at = self.grants.iter().position(|g| g.key == key && g.anchor == anchor && (session.is_empty() || g.session == session))?;
        let g = self.grants.remove(at);
        let shown = (g.session.clone(), g.cwd.clone());
        self.spent.push(g);
        let keep = defaults::num("owner_force.max_grants") as usize;
        if self.spent.len() > keep {
            self.spent.remove(0);
        }
        Some(shown)
    }

    /// Settle the grant [`Book::consume`] spent for `verb args` under `anchor`: [`Settle::Commit`] forgets it for good (the run began
    /// changing things), [`Settle::Refund`] arms it again with its own expiry (the run ended before it changed anything). Only the same
    /// harness process that consumed it (and the same session, when known) can settle it, and only once: a committed grant cannot be
    /// refunded, so a run that started installing never gives its grant back. `false`: nothing to settle.
    pub fn settle(&mut self, how: Settle, verb: &str, args: &[String], session: &str, anchor: Option<Anchor>, now: u64) -> bool {
        self.prune(now);
        let Some(anchor) = anchor else { return false };
        let key = key_of(verb, args);
        let Some(at) = self.spent.iter().position(|g| g.key == key && g.anchor == anchor && (session.is_empty() || g.session == session)) else {
            return false;
        };
        let g = self.spent.remove(at);
        if how == Settle::Refund {
            self.grants.push(g);
        }
        true
    }

    /// Unused grants (tests and status).
    pub fn grants(&self) -> usize {
        self.grants.len()
    }
}

/// Insert `v` at `k` (a (session, harness process) pair) and keep the map bounded. One harness process holds at most
/// `owner_force.max_per_anchor` entries (its own oldest leaves first), so records one harness process forges for many session ids
/// can never evict another harness process's consent or Primary entry. Past `owner_force.max_sessions` entries in all, the oldest
/// entry of the inserting harness process leaves first, else the oldest overall.
fn bounded_insert<V>(map: &mut HashMap<(String, Anchor), V>, k: (String, Anchor), v: V, at: impl Fn(&V) -> u64) {
    if !map.contains_key(&k) {
        let oldest = |map: &HashMap<(String, Anchor), V>, mine: bool| {
            map.iter().filter(|(key, _)| !mine || key.1 == k.1).min_by_key(|(_, x)| at(x)).map(|(key, _)| key.clone())
        };
        let per = defaults::num("owner_force.max_per_anchor") as usize;
        if map.keys().filter(|key| key.1 == k.1).count() >= per
            && let Some(o) = oldest(map, true)
        {
            map.remove(&o);
        }
        if map.len() >= defaults::num("owner_force.max_sessions") as usize
            && let Some(o) = oldest(map, true).or_else(|| oldest(map, false))
        {
            map.remove(&o);
        }
    }
    map.insert(k, v);
}

static ARMED: AtomicBool = AtomicBool::new(false);
static BOOK: OnceLock<Mutex<Book>> = OnceLock::new();
/// What the daemon installs to post an audit line to the owner's mailbox: `(cwd, body)`.
static NOTIFIER: OnceLock<fn(&str, &str)> = OnceLock::new();

thread_local! {
    /// The socket peer of the request this thread serves (the daemon sets it for a dispatch request).
    static PEER: Cell<Option<u32>> = Cell::default();
}

// Test stand-ins: compiled into test builds only (`scripts/build.sh` fails a shipped build that carries the `test-hooks` feature), so
// a release binary has no path that names a harness process or a nesting answer from anything but the real process ancestry.
#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    /// A test's stand-in for the harness process of this thread's request.
    static ANCHOR_OVERRIDE: Cell<Option<Anchor>> = Cell::default();
    /// A test's stand-in for whether that harness process runs under another agent harness (`claude -p` from an agent's shell).
    static NESTED_OVERRIDE: Cell<Option<bool>> = Cell::default();
}

#[cfg(any(test, feature = "test-hooks"))]
fn anchor_override() -> Option<Anchor> {
    ANCHOR_OVERRIDE.with(Cell::get)
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn anchor_override() -> Option<Anchor> {
    None
}

#[cfg(any(test, feature = "test-hooks"))]
fn nested_override() -> Option<bool> {
    NESTED_OVERRIDE.with(Cell::get)
}

#[cfg(not(any(test, feature = "test-hooks")))]
fn nested_override() -> Option<bool> {
    None
}

fn book() -> std::sync::MutexGuard<'static, Book> {
    BOOK.get_or_init(|| Mutex::new(Book::default())).lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The daemon arms owner force for its process, with the mailbox notifier. Nothing else mints or consumes.
pub fn arm(notify: Option<fn(&str, &str)>) {
    if let Some(n) = notify {
        crate::discard::harmless(NOTIFIER.set(n).map_err(|_| ())); // keep: a second arm keeps the first notifier
    }
    ARMED.store(true, SeqCst);
}

/// Whether this process is the armed daemon.
pub fn armed() -> bool {
    ARMED.load(SeqCst)
}

/// The daemon names the socket peer of the request this thread serves (`None` when it ends).
pub fn set_request_peer(pid: Option<u32>) {
    PEER.with(|p| p.set(pid));
}

/// A test names the harness process of this thread's requests (`None` = read the real ancestry again). Test builds only.
#[cfg(any(test, feature = "test-hooks"))]
pub fn set_anchor_override(a: Option<Anchor>) {
    ANCHOR_OVERRIDE.with(|o| o.set(a));
}

/// A test says whether the harness process of this thread's requests runs under another agent harness (`None` = read the real
/// ancestry). Test builds only.
#[cfg(any(test, feature = "test-hooks"))]
pub fn set_nested_override(n: Option<bool>) {
    NESTED_OVERRIDE.with(|o| o.set(n));
}

/// Whether the harness process `anchor` itself runs under another agent harness: a headless `claude -p` or `codex exec` an agent
/// started from its shell. Its prompt was written by that agent, not typed by the owner. An ancestry that cannot be read counts as
/// nested (fail closed: no consent).
fn nested(anchor: Anchor) -> bool {
    nested_override().unwrap_or_else(|| crate::procid::agent_ancestor_from(anchor.0))
}

/// The harness process of the request this thread serves: a test's override, else the nearest agent-harness ancestor of the peer.
pub fn request_anchor() -> Option<Anchor> {
    anchor_override().or_else(|| PEER.with(Cell::get).filter(|p| *p > 1).and_then(crate::procid::agent_anchor_from))
}

fn now_ms() -> u64 {
    crate::health::now_ms()
}

/// Log, count and post one grant minted or used. `dir` is a real directory (the mailbox of its project gets the notice); `shown` is
/// the directory text of the log line and the notice (`<used in> <- <minted in>` when they differ).
fn audit(code_key: &str, verb: &str, args: &[String], dir: &str, shown: &str, session: &str, metric: &str) {
    let call = key_of(verb, args);
    let detail = defaults::render("owner_force.msg_log", &[("call", &call), ("cwd", &shown), ("session", &session)]);
    crate::health::log_event(defaults::text("owner_force.log_kind"), defaults::text(code_key), &detail);
    crate::metrics::bump(metric, &[]);
    if let Some(n) = NOTIFIER.get() {
        let body = defaults::render("owner_force.msg_notice", &[("what", &defaults::text(code_key)), ("call", &call), ("cwd", &shown), ("session", &session)]);
        n(dir, &body);
    }
}

fn refused(reason_key: &str) {
    crate::metrics::bump("owner_force_refused", &[("reason", defaults::text(reason_key))]);
}

/// Record a typed prompt of `session` as the owner's consent, bound to the harness process of the request's sender. Nothing outside
/// the armed daemon records; no harness process, or one that runs under another agent harness (a headless run an agent started),
/// records nothing. The caller has already ruled out notice turns and non-Primary callers ([`consent_refusal`]).
pub fn record_prompt(session: &str, prompt: &str) {
    record_as(session, prompt, Proof::Given);
}

/// What proves the sender of a prompt is the Primary when it is recorded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Proof {
    /// The caller already proved it ([`record_prompt`]).
    Given,
    /// The role resolver resolved it as the Primary just now: remembered for the lookup fallback.
    Resolved,
    /// The role lookup gave no answer (failed, timed out, could not run, or held by the trust gate; not told apart): recorded only
    /// when the same session under the same harness process was resolved as the Primary within `owner_force.primary_reuse_ms`.
    Reused,
}

fn record_as(session: &str, prompt: &str, proof: Proof) {
    if !armed() {
        return;
    }
    let Some(anchor) = request_anchor() else { return refused("owner_force.reason_no_anchor") };
    if nested(anchor) {
        return refused("owner_force.reason_nested");
    }
    let now = now_ms();
    let mut b = book();
    match proof {
        Proof::Given => {}
        Proof::Resolved => b.remember_primary(session, anchor, now),
        Proof::Reused if b.primary_recently(session, anchor, now) => {
            crate::metrics::bump("owner_force_primary_reused", &[]);
        }
        Proof::Reused => {
            drop(b);
            return refused("owner_force.reason_unresolved");
        }
    }
    b.record_prompt(session, prompt, anchor, now);
}

/// Why the prompt event `p` delivered for `event` with the request environment `env` (its sender named) is not the owner's consent
/// (the label key of the refusal), `None` when it may be: the payload must name the event it was sent for (a payload of one event
/// fed to the engine as another is forged), carry no subagent marker, and come from a caller the command line's role resolver
/// proves to be the main session or a harness's Primary. A workspace child, a harness child, an unresolved caller or a narrower
/// declared role never gives consent: a child asks its Primary.
pub fn consent_refusal(event: &str, env: &crate::reqenv::RequestEnv, p: &serde_json::Value) -> Option<&'static str> {
    consent_refusal_with(event, env, p, &crate::roles::consent_resolve)
}

/// The harness resolution [`consent_refusal`] runs (`resolve(request environment map, session directory)`).
pub type Resolve<'a> = &'a dyn Fn(&ah_harness::harness::detect::EnvMap, Option<&str>) -> ah_harness::harness::detect::RequestHarness;

/// [`consent_refusal`] with the harness resolution given (a test passes the shipped harness files with a stub host CLI).
pub fn consent_refusal_with(event: &str, env: &crate::reqenv::RequestEnv, p: &serde_json::Value, resolve: Resolve<'_>) -> Option<&'static str> {
    if p.get(defaults::text("owner_force.event_field")).and_then(serde_json::Value::as_str) != Some(event) {
        return Some("owner_force.reason_event_mismatch");
    }
    if crate::checks::spawnctx::subagent_by_payload(p) {
        return Some("owner_force.reason_subagent");
    }
    crate::roles::consent_refusal_with(env, p.get("cwd").and_then(serde_json::Value::as_str), resolve)
}

/// The daemon's consent path for one prompt event: refused with its counted reason, or recorded ([`record_prompt`]).
pub fn record_consent(event: &str, env: &crate::reqenv::RequestEnv, p: &serde_json::Value, session: &str, prompt: &str) {
    record_consent_with(event, env, p, session, prompt, &crate::roles::consent_resolve);
}

/// [`record_consent`] with the harness resolution given. A caller resolved as the Primary is remembered per (session, harness
/// process); an unresolved role (the host lookup gave no answer, with a complete request environment; a detection tie has its own
/// label and is never reused) is recorded only when
/// that same pair was resolved as the Primary within `owner_force.primary_reuse_ms`, so a slow or failing host CLI does not lock
/// the owner out. Every other refusal (a child, a narrower role, a forged event, a subagent) stands, and a role answer that is not
/// the Primary (a child, a narrower role) also forgets the remembered Primary of that pair, so a failing lookup after it never
/// brings the old answer back. A forged event or a subagent payload says nothing about the role and forgets nothing (a subagent's
/// payload carries its parent's session under the parent's harness process).
pub fn record_consent_with(event: &str, env: &crate::reqenv::RequestEnv, p: &serde_json::Value, session: &str, prompt: &str, resolve: Resolve<'_>) {
    match consent_refusal_with(event, env, p, resolve) {
        None => record_as(session, prompt, Proof::Resolved),
        Some(why) if why == "owner_force.reason_unresolved" && !env.is_incomplete() => record_as(session, prompt, Proof::Reused),
        Some(why) => {
            if defaults::list("owner_force.forget_primary_on").contains(&defaults::text(why)) {
                forget_primary(session);
            }
            refused(why)
        }
    }
}

/// Forget the remembered Primary of `session` under the request's harness process (the armed daemon only).
fn forget_primary(session: &str) {
    if !armed() {
        return;
    }
    if let Some(anchor) = request_anchor() {
        book().forget_primary(session, anchor);
    }
}

/// The hook side: mint a grant for this call of `session` when its consent holds. `true` = minted (the guard lets the call run).
pub fn mint(session: &str, verb: &str, args: &[String], cwd: &str) -> bool {
    mint_batch(session, &[(verb.to_string(), args.to_vec())], cwd)
}

/// The hook side for one agent command: mint a grant for every forced call it carries, all or none, spending one consent
/// ([`Book::mint_batch`]). `true` = minted (the guard lets the command run).
pub fn mint_batch(session: &str, calls: &[(String, Vec<String>)], cwd: &str) -> bool {
    let outcome = if armed() { book().mint_batch(session, calls, cwd, request_anchor(), now_ms()) } else { Err(MintRefusal::Unarmed) };
    match outcome {
        Ok(()) => {
            let at = canonical_cwd(cwd);
            for (verb, args) in calls {
                audit("owner_force.code_minted", verb, args, &at, &at, session, "owner_force_minted");
            }
            true
        }
        Err(why) => {
            crate::metrics::bump("owner_force_refused", &[("reason", why.label())]);
            false
        }
    }
}

/// The daemon side of the command line's ask: consume the grant for `verb args` of `session` (empty = not known) in `cwd` under
/// the request's harness process.
pub fn consume(verb: &str, args: &[String], session: &str, cwd: &str) -> bool {
    if !armed() {
        return false;
    }
    let used = book().consume(verb, args, session, request_anchor(), now_ms());
    match used {
        Some((session, minted_cwd)) => {
            // the notice goes to the project of the directory the call ran in (a real directory); the text names both when they differ
            let here = canonical_cwd(cwd);
            let dir = if here.is_empty() { minted_cwd.clone() } else { here.clone() };
            let shown =
                if here == minted_cwd { minted_cwd.clone() } else { defaults::render("owner_force.msg_dirs", &[("here", &here), ("minted", &minted_cwd)]) };
            audit("owner_force.code_used", verb, args, &dir, &shown, &session, "owner_force_used");
            true
        }
        None => {
            refused("owner_force.reason_no_grant");
            false
        }
    }
}

/// The daemon side of the command line's settle: the grant `verb args` of `session` consumed under the request's harness process is
/// forgotten ([`Settle::Commit`]) or armed again ([`Settle::Refund`], audited).
pub fn settle(how: Settle, verb: &str, args: &[String], session: &str, cwd: &str) -> bool {
    if !armed() {
        return false;
    }
    let done = book().settle(how, verb, args, session, request_anchor(), now_ms());
    if done && how == Settle::Refund {
        let here = canonical_cwd(cwd);
        audit("owner_force.code_refunded", verb, args, &here, &here, session, "owner_force_refunded");
    }
    done
}

/// The caller's session as its environment names it (the first non-empty `owner_force.session_env`), empty when none does.
pub fn session_from(env: &dyn Fn(&str) -> Option<String>) -> String {
    defaults::list("owner_force.session_env").iter().find_map(|n| env(n).filter(|v| !v.trim().is_empty())).unwrap_or_default()
}

/// The control request the command line sends: the verb and its argument list (flag removed), the caller's session (empty when
/// unknown) and its canonical directory, as one JSON line after the control verb.
pub fn ctl_request(verb: &str, args: &[String], session: &str, cwd: &str) -> String {
    let body = serde_json::json!({"verb": verb, "args": strip_flag(args), "session": session, "cwd": canonical_cwd(cwd)});
    format!("{} {body}", defaults::text("owner_force.ctl_verb"))
}

/// The control request a command line sends to settle the grant it consumed for `verb args`: the settle verb and one JSON line with
/// the same fields as [`ctl_request`] plus `op` (`owner_force.settle_commit` or `owner_force.settle_refund`). Built when the grant is
/// consumed, from the installed plugin's settings, and sent later unchanged.
pub fn settle_request(how: Settle, verb: &str, args: &[String], session: &str, cwd: &str) -> String {
    let op = defaults::text(match how {
        Settle::Commit => "owner_force.settle_commit",
        Settle::Refund => "owner_force.settle_refund",
    });
    let body = serde_json::json!({"op": op, "verb": verb, "args": strip_flag(args), "session": session, "cwd": canonical_cwd(cwd)});
    format!("{} {body}", defaults::text("owner_force.ctl_settle_verb"))
}

/// The daemon's answer to [`settle_request`]'s body: `owner_force.reply_ok` when a consumed grant was settled, else `owner_force.reply_no`.
pub fn settle_answer(body: &str) -> &'static str {
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap_or_default();
    let field = |k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or_default();
    let how = match field("op") {
        op if op == defaults::text("owner_force.settle_commit") => Settle::Commit,
        op if op == defaults::text("owner_force.settle_refund") => Settle::Refund,
        _ => return defaults::text("owner_force.reply_no"),
    };
    let args: Vec<String> =
        v.get("args").and_then(serde_json::Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if !field("verb").is_empty() && settle(how, field("verb"), &args, field("session"), field("cwd")) {
        defaults::text("owner_force.reply_ok")
    } else {
        defaults::text("owner_force.reply_no")
    }
}

/// The daemon's answer to [`ctl_request`]'s body: `owner_force.reply_ok` or `owner_force.reply_no`.
pub fn ctl_answer(body: &str) -> &'static str {
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap_or_default();
    let verb = v.get("verb").and_then(serde_json::Value::as_str).unwrap_or_default();
    let cwd = v.get("cwd").and_then(serde_json::Value::as_str).unwrap_or_default();
    let session = v.get("session").and_then(serde_json::Value::as_str).unwrap_or_default();
    let args: Vec<String> =
        v.get("args").and_then(serde_json::Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if !verb.is_empty() && consume(verb, &args, session, cwd) { defaults::text("owner_force.reply_ok") } else { defaults::text("owner_force.reply_no") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn init() {
        crate::defaults::init().unwrap();
    }

    const T0: u64 = 1_000_000_000;
    const ME: Anchor = (4242, 77);

    #[test]
    fn a_grant_needs_a_typed_prompt_of_the_session_within_the_window() {
        init();
        let mut b = Book::default();
        let call = a(&["update", "--owner-force"]);
        assert_eq!(b.mint("s1", "update", &call, "/", Some(ME), T0), Err(MintRefusal::NoPrompt), "no prompt, no grant");
        b.record_prompt("s1", "please update the engine", ME, T0);
        let late = T0 + defaults::num("owner_force.prompt_window_ms") + 1;
        assert_eq!(b.mint("s1", "update", &call, "/", Some(ME), late), Err(MintRefusal::NoPrompt), "outside the window");
        b.record_prompt("s1", "please update the engine", ME, T0);
        assert_eq!(b.mint("s2", "update", &call, "/", Some(ME), T0 + 5), Err(MintRefusal::NoPrompt), "another session's prompt is not consent");
        assert_eq!(b.mint("s1", "update", &call, "/", None, T0 + 5), Err(MintRefusal::NoAnchor), "no harness process, no grant");
        assert_eq!(b.mint("s1", "update", &call, "/", Some(ME), T0 + 5), Ok(()));
    }

    #[test]
    fn a_grant_is_one_shot_bound_to_the_exact_call_and_the_harness_process() {
        init();
        let mut b = Book::default();
        b.record_prompt("s1", "go", ME, T0);
        b.mint("s1", "config", &a(&["heal", "--owner-force"]), "/", Some(ME), T0).unwrap();
        assert_eq!(b.consume("config", &a(&["heal", "--limit"]), "", Some(ME), T0 + 1), None, "a different call");
        assert_eq!(b.consume("config", &a(&["heal"]), "", Some((4242, 78)), T0 + 1), None, "another harness process (a reused pid)");
        assert_eq!(b.consume("config", &a(&["heal"]), "", Some((9, 1)), T0 + 1), None, "another session's harness process");
        assert_eq!(b.consume("config", &a(&["heal"]), "", None, T0 + 1), None, "no harness process");
        let used = b.consume("config", &a(&["heal", "--owner-force"]), "s1", Some(ME), T0 + 1).unwrap();
        assert_eq!(used.0, "s1", "the flag is not part of the key");
        assert_eq!(b.consume("config", &a(&["heal"]), "", Some(ME), T0 + 2), None, "one shot: the second use is refused");
    }

    /// P0-1: a session's typed prompt is consent only for requests from the harness process that delivered it; a request from
    /// another one (another session's agent feeding this session's id to the engine) mints nothing, and a grant is used only by the
    /// session it was minted for when the caller names its session.
    #[test]
    fn consent_is_bound_to_the_harness_process_that_delivered_the_prompt_and_a_grant_to_its_session() {
        init();
        let mut b = Book::default();
        b.record_prompt("a", "update please", ME, T0);
        assert_eq!(b.mint("a", "update", &[], "/", Some((9, 1)), T0 + 1), Err(MintRefusal::OtherHarness), "a forged request from session B's harness");
        assert_eq!(b.grants(), 0);
        assert_eq!(b.mint("a", "update", &[], "/", Some(ME), T0 + 2), Ok(()));
        assert_eq!(b.consume("update", &[], "b", Some(ME), T0 + 3), None, "another session under the same harness process");
        assert!(b.consume("update", &[], "a", Some(ME), T0 + 3).is_some(), "the minting session");
        b.record_prompt("a", "update again", ME, T0 + 4);
        b.mint("a", "update", &[], "/", Some(ME), T0 + 4).unwrap();
        assert!(b.consume("update", &[], "", Some(ME), T0 + 5).is_some(), "a caller that names no session");
    }

    /// Review 2 P2: consent is keyed by (session, harness process). A prompt recorded for the same session id under another harness
    /// process (another session's agent feeding this session's id to the engine) neither replaces nor spends the owner's consent.
    #[test]
    fn a_forged_prompt_under_another_harness_process_never_displaces_the_owners_consent() {
        init();
        let mut b = Book::default();
        b.record_prompt("a", "update please", ME, T0);
        b.record_prompt("a", "forged", (9, 1), T0 + 1);
        assert_eq!(b.mint("a", "update", &[], "/", Some(ME), T0 + 2), Ok(()), "the owner's consent still stands");
        assert!(b.consume("update", &[], "a", Some(ME), T0 + 3).is_some());
        // the forger's own record mints only under its own harness process, never the owner's
        assert_eq!(b.mint("a", "update", &[], "/", Some((7, 7)), T0 + 4), Err(MintRefusal::OtherHarness));
    }

    /// Review 2 P2: one prompt, one owner command. The consent is spent at mint; a retried mint of the same call while its grant is
    /// unused re-arms that grant (a lost hook reply never locks the owner out) and spends nothing; a new prompt allows the next one.
    #[test]
    fn one_prompt_mints_one_grant_and_a_retried_mint_of_the_same_call_spends_nothing() {
        init();
        assert_eq!(defaults::num("owner_force.mints_per_prompt"), 1, "the shipped cap");
        let mut b = Book::default();
        b.record_prompt("s1", "update please", ME, T0);
        assert_eq!(b.mint("s1", "update", &[], "/", Some(ME), T0 + 1), Ok(()));
        assert_eq!(b.mint("s1", "update", &[], "/", Some(ME), T0 + 2), Ok(()), "a retried hook for the same call");
        assert_eq!(b.grants(), 1, "re-armed, not stacked");
        assert_eq!(b.mint("s1", "config", &a(&["heal"]), "/", Some(ME), T0 + 3), Err(MintRefusal::Spent), "another call needs another prompt");
        assert!(b.consume("update", &[], "s1", Some(ME), T0 + 4).is_some());
        assert_eq!(b.consume("update", &[], "s1", Some(ME), T0 + 5), None, "one use");
        assert_eq!(b.mint("s1", "update", &[], "/", Some(ME), T0 + 6), Err(MintRefusal::Spent), "the same call again needs another prompt");
        b.record_prompt("s1", "and once more", ME, T0 + 7);
        assert_eq!(b.mint("s1", "update", &[], "/", Some(ME), T0 + 8), Ok(()), "a new prompt, a new command");
    }

    /// Review 3 P2: one command's forced calls are minted together, all or none, for ONE consent; a retry re-arms; past the cap
    /// nothing is minted or spent.
    #[test]
    fn one_commands_forced_calls_spend_one_consent_all_or_none() {
        init();
        let mut b = Book::default();
        let call = |v: &str, x: &[&str]| (v.to_string(), a(x));
        b.record_prompt("s1", "go", ME, T0);
        let batch = [call("update", &[]), call("config", &["heal"]), call("update", &[])];
        assert_eq!(b.mint_batch("s1", &batch, "/", Some(ME), T0 + 1), Ok(()));
        assert_eq!(b.grants(), 3, "a grant per occurrence");
        assert_eq!(b.mint_batch("s1", &batch, "/", Some(ME), T0 + 2), Ok(()), "a retried hook re-arms");
        assert_eq!(b.grants(), 3, "re-armed, not stacked");
        assert_eq!(b.mint_batch("s1", &[call("restore", &[])], "/", Some(ME), T0 + 3), Err(MintRefusal::Spent), "one consent, one command");
        // all or none: an uncovered verb or too many calls mint nothing and spend nothing
        b.record_prompt("s2", "go", ME, T0 + 4);
        let too_many = vec![call("update", &[]); max_calls_per_command() + 1];
        assert_eq!(b.mint_batch("s2", &too_many, "/", Some(ME), T0 + 5), Err(MintRefusal::TooMany));
        assert_eq!(b.grants(), 3);
        assert_eq!(b.mint_batch("s2", &[call("update", &[])], "/", Some(ME), T0 + 6), Ok(()), "unspent");
    }

    /// The role-lookup fallback is per (session, harness process) and ages out after `owner_force.primary_reuse_ms`.
    #[test]
    fn a_remembered_primary_is_per_session_and_harness_process_and_ages_out() {
        init();
        let mut b = Book::default();
        b.remember_primary("s1", ME, T0);
        assert!(b.primary_recently("s1", ME, T0 + 1));
        assert!(!b.primary_recently("s1", (9, 1), T0 + 1), "another harness process");
        assert!(!b.primary_recently("s2", ME, T0 + 1), "another session");
        assert!(!b.primary_recently("s1", ME, T0 + defaults::num("owner_force.primary_reuse_ms") + 1), "aged out");
    }

    /// Review 3 P3-3: records one harness process forges for many session ids never evict another harness process's consent or
    /// Primary entry: each harness process holds at most `owner_force.max_per_anchor` of each.
    #[test]
    fn one_harness_process_cannot_evict_another_ones_consent_or_primary_entry() {
        init();
        let per = defaults::num("owner_force.max_per_anchor");
        assert!(per < defaults::num("owner_force.max_sessions"), "the per-process cap sits below the total");
        let mut b = Book::default();
        b.record_prompt("owner", "update please", ME, T0);
        b.remember_primary("owner", ME, T0);
        let forger: Anchor = (9, 1);
        for i in 0..(defaults::num("owner_force.max_sessions") + 10) {
            b.record_prompt(&format!("forged-{i}"), "x", forger, T0 + 1 + i);
            b.remember_primary(&format!("forged-{i}"), forger, T0 + 1 + i);
        }
        assert_eq!(b.prompts.keys().filter(|k| k.1 == forger).count() as u64, per, "the forger keeps at most its own cap");
        assert_eq!(b.primaries.keys().filter(|k| k.1 == forger).count() as u64, per);
        assert!(b.primary_recently("owner", ME, T0 + 2), "the owner's Primary entry stands");
        assert_eq!(b.mint("owner", "update", &[], "/", Some(ME), T0 + 3), Ok(()), "the owner's consent stands");
    }

    #[test]
    fn an_expired_grant_is_refused() {
        init();
        let mut b = Book::default();
        b.record_prompt("s1", "go", ME, T0);
        b.mint("s1", "update", &[], "/", Some(ME), T0).unwrap();
        assert_eq!(b.consume("update", &[], "", Some(ME), T0 + defaults::num("owner_force.grant_ttl_ms")), None);
        assert_eq!(b.grants(), 0);
    }

    #[test]
    fn a_subagent_shares_the_sessions_consent_and_harness_process() {
        init();
        let mut b = Book::default();
        // a subagent's hook payload carries its parent's session id, and it runs inside the parent's harness process
        b.record_prompt("parent", "update it", ME, T0);
        assert_eq!(b.mint("parent", "update", &[], "/", Some(ME), T0 + 3), Ok(()));
        assert!(b.consume("update", &[], "", Some(ME), T0 + 4).is_some());
    }

    #[test]
    fn strict_mode_needs_the_verb_named_in_the_prompt() {
        init();
        let mut b = Book::default();
        b.record_prompt("s1", "deploy the new engine", ME, T0);
        assert_eq!(b.mint_with("s1", "update", &[], "/", Some(ME), T0, true), Err(MintRefusal::NotMentioned));
        assert_eq!(b.mint_with("s1", "update", &[], "/", Some(ME), T0, false), Ok(()), "strict mode off (the default)");
        b.record_prompt("s1", "run ah-engine update please", ME, T0 + 1);
        assert_eq!(b.mint_with("s1", "update", &[], "/", Some(ME), T0 + 2, true), Ok(()));
    }

    #[test]
    fn every_matrix_verb_is_covered_by_the_default_verb_list() {
        init();
        for v in crate::roles::verbs() {
            assert!(verb_covered(v), "{v}");
        }
    }

    #[test]
    fn mention_matches_the_verb_as_a_word() {
        assert!(mentions("Please run the UPDATE now", "update"));
        assert!(mentions("codex-activate, please", "codex-activate"));
        assert!(!mentions("the updated docs", "update"));
        assert!(!mentions("nothing here", "config"));
    }

    #[test]
    fn the_unarmed_process_never_mints_or_consumes() {
        init();
        if armed() {
            return; // another test of this process armed it; the pure book tests above cover the rules
        }
        record_prompt("s1", "go");
        set_anchor_override(Some(ME));
        assert!(!mint("s1", "update", &[], "/"));
        assert!(!consume("update", &[], "", "/"));
        set_anchor_override(None);
    }

    fn spent_grant(call: &[String]) -> Book {
        let mut b = Book::default();
        b.record_prompt("s1", "please update the engine", ME, T0);
        b.mint("s1", "update", call, "/", Some(ME), T0).unwrap();
        assert!(b.consume("update", call, "s1", Some(ME), T0 + 1).is_some());
        b
    }

    /// A run that ended before it changed anything gives the owner's one grant back; the same call then runs once more, and only once.
    #[test]
    fn a_grant_given_back_unused_is_armed_again_for_the_same_call_only() {
        init();
        let call = a(&["update", "--from-local", "/t", "--owner-force"]);
        let mut b = spent_grant(&call);
        assert_eq!(b.consume("update", &call, "s1", Some(ME), T0 + 2), None, "spent while the run is in flight");
        assert!(b.settle(Settle::Refund, "update", &call, "s1", Some(ME), T0 + 3));
        assert!(!b.settle(Settle::Refund, "update", &call, "s1", Some(ME), T0 + 4), "a refund settles once");
        assert_eq!(b.consume("update", &a(&["update", "--from-local", "/other"]), "s1", Some(ME), T0 + 5), None, "another call never uses it");
        assert!(b.consume("update", &call, "s1", Some(ME), T0 + 6).is_some(), "the owner's call runs again with the grant it was given");
        assert_eq!(b.consume("update", &call, "s1", Some(ME), T0 + 7), None, "still one shot");
    }

    /// A run that began installing committed its grant: it is gone for good and no later refund brings it back.
    #[test]
    fn a_committed_grant_is_never_refunded() {
        init();
        let call = a(&["update", "--from-local", "/t"]);
        let mut b = spent_grant(&call);
        assert!(b.settle(Settle::Commit, "update", &call, "s1", Some(ME), T0 + 2));
        assert!(!b.settle(Settle::Refund, "update", &call, "s1", Some(ME), T0 + 3), "committed: nothing left to refund");
        assert_eq!(b.consume("update", &call, "s1", Some(ME), T0 + 4), None);
        assert_eq!(b.grants(), 0);
    }

    /// Only the harness process (and session) that consumed a grant can settle it, and a grant past its life is not given back.
    #[test]
    fn a_grant_is_settled_only_by_the_process_that_used_it_and_never_after_it_expired() {
        init();
        let call = a(&["update", "--from-local", "/t"]);
        let mut b = spent_grant(&call);
        assert!(!b.settle(Settle::Refund, "update", &call, "s1", Some((9, 1)), T0 + 2), "another harness process");
        assert!(!b.settle(Settle::Refund, "update", &call, "s2", Some(ME), T0 + 2), "another session");
        assert!(!b.settle(Settle::Refund, "update", &call, "s1", None, T0 + 2), "no harness process");
        let late = T0 + defaults::num("owner_force.grant_ttl_ms") + 10;
        assert!(!b.settle(Settle::Refund, "update", &call, "s1", Some(ME), late), "the grant's own life is not extended");
        assert_eq!(b.grants(), 0);
    }

    /// The settle request carries the settings words of the process that builds it (the installed plugin's at the gate), and the
    /// daemon's answer for an unarmed process or an unknown op is the refusal.
    #[test]
    fn the_settle_request_names_the_op_and_an_unarmed_daemon_refuses_it() {
        init();
        let call = a(&["update", "--from-local", "/t"]);
        let req = settle_request(Settle::Refund, "update", &call, "s1", "/");
        let (verb, body) = req.split_once(' ').unwrap();
        assert_eq!(verb, defaults::text("owner_force.ctl_settle_verb"));
        assert!(body.contains(&format!("\"op\":\"{}\"", defaults::text("owner_force.settle_refund"))), "{body}");
        assert_ne!(verb, defaults::text("owner_force.ctl_verb"), "a settle is never read as a consume");
        assert_eq!(settle_answer(&body.replace(defaults::text("owner_force.settle_refund"), "bogus")), defaults::text("owner_force.reply_no"));
        if !armed() {
            assert_eq!(settle_answer(body), defaults::text("owner_force.reply_no"));
        }
    }
}
