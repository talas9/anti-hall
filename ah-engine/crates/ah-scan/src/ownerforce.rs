//! Owner force (owner order 2026-12-05): an engine refusal must never lock the owner out of a request they made in chat.
//!
//! The flow, every value in `defaults/roles.toml` (`owner_force.*`):
//! 1. Consent: the daemon records `{session, time, prompt}` for each typed prompt the harness delivers (UserPromptSubmit on the
//!    dispatch path; a notice turn such as a wake, a task notification or a teammate message is not the owner typing and records
//!    nothing). Daemon memory only: a file the account can write is no proof, so a daemon restart forgets consent (the owner asks again).
//! 2. Grant: the PreToolUse `engine-role-guard` check, about to refuse an engine call that carries the force flag, asks the daemon
//!    to mint a ONE-SHOT grant for that exact call ([`mint`]). It is minted only when the hook payload's session (never one from the
//!    environment) has a recorded prompt within `owner_force.prompt_window_ms`, for the exact argument list (the flag removed), the
//!    canonical working directory and the agent-harness process the hook client runs under (subagents run inside it). The grant lives
//!    `owner_force.grant_ttl_ms`.
//! 3. Use: the command line, refused by a role gate with the flag present, asks the daemon to consume a grant for the same argument
//!    list, directory and harness process ([`consume`]); the daemon reads the harness process from the socket peer, never from the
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

/// One recorded typed prompt.
#[derive(Debug, Clone)]
struct Consent {
    at_ms: u64,
    prompt: String,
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
        })
    }
}

/// The consent and grant book. Pure: every method takes the time and the anchor, so tests drive it directly.
#[derive(Debug, Default)]
pub struct Book {
    prompts: HashMap<String, Consent>,
    grants: Vec<Grant>,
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
        let before = p[..i].chars().next_back();
        let after = p[i + v.len()..].chars().next();
        let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'));
        edge(before) && edge(after)
    })
}

impl Book {
    fn prune(&mut self, now: u64) {
        let window = defaults::num("owner_force.prompt_window_ms");
        self.prompts.retain(|_, c| now.saturating_sub(c.at_ms) <= window);
        self.grants.retain(|g| g.expires_ms > now);
    }

    /// Record a typed prompt of `session` at `now`.
    pub fn record_prompt(&mut self, session: &str, prompt: &str, now: u64) {
        if session.is_empty() {
            return;
        }
        self.prune(now);
        let keep = defaults::num("owner_force.prompt_keep_chars") as usize;
        let max = defaults::num("owner_force.max_sessions") as usize;
        if !self.prompts.contains_key(session) && self.prompts.len() >= max {
            // the oldest consent leaves first: the book stays bounded
            if let Some(oldest) = self.prompts.iter().min_by_key(|(_, c)| c.at_ms).map(|(k, _)| k.clone()) {
                self.prompts.remove(&oldest);
            }
        }
        self.prompts.insert(session.to_string(), Consent { at_ms: now, prompt: prompt.chars().take(keep).collect() });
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
        self.prune(now);
        if !verb_covered(verb) {
            return Err(MintRefusal::Verb);
        }
        let Some(c) = self.prompts.get(session) else { return Err(MintRefusal::NoPrompt) };
        if strict && !mentions(&c.prompt, verb) {
            return Err(MintRefusal::NotMentioned);
        }
        let Some(anchor) = anchor else { return Err(MintRefusal::NoAnchor) };
        let key = key_of(verb, args);
        let cwd = canonical_cwd(cwd);
        // the same call minted again replaces its grant (a retried hook), it does not stack a second use
        self.grants.retain(|g| !(g.key == key && g.anchor == anchor));
        if self.grants.len() >= defaults::num("owner_force.max_grants") as usize {
            self.grants.remove(0);
        }
        self.grants.push(Grant { session: session.to_string(), key, cwd, anchor, expires_ms: now + defaults::num("owner_force.grant_ttl_ms") });
        Ok(())
    }

    /// Consume the grant for `verb args` under `anchor`: `(session, minted cwd)` of the grant, or `None` when there is none. The
    /// directory is not matched: the harness process already binds the grant (anything under it picks its own directory), and the
    /// hook payload's `cwd` can differ from the shell's after a `cd`, which would only refuse the owner's own call. It is audited.
    pub fn consume(&mut self, verb: &str, args: &[String], anchor: Option<Anchor>, now: u64) -> Option<(String, String)> {
        self.prune(now);
        let anchor = anchor?;
        let key = key_of(verb, args);
        let at = self.grants.iter().position(|g| g.key == key && g.anchor == anchor)?;
        let g = self.grants.remove(at);
        Some((g.session, g.cwd))
    }

    /// Unused grants (tests and status).
    pub fn grants(&self) -> usize {
        self.grants.len()
    }
}

static ARMED: AtomicBool = AtomicBool::new(false);
static BOOK: OnceLock<Mutex<Book>> = OnceLock::new();
/// What the daemon installs to post an audit line to the owner's mailbox: `(cwd, body)`.
static NOTIFIER: OnceLock<fn(&str, &str)> = OnceLock::new();

thread_local! {
    /// The socket peer of the request this thread serves (the daemon sets it for a dispatch request).
    static PEER: Cell<Option<u32>> = Cell::default();
    /// A test's stand-in for the harness process of this thread's request.
    static ANCHOR_OVERRIDE: Cell<Option<Anchor>> = Cell::default();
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

/// A test names the harness process of this thread's requests (`None` = read the real ancestry again).
pub fn set_anchor_override(a: Option<Anchor>) {
    ANCHOR_OVERRIDE.with(|o| o.set(a));
}

/// The harness process of the request this thread serves: a test's override, else the nearest agent-harness ancestor of the peer.
pub fn request_anchor() -> Option<Anchor> {
    ANCHOR_OVERRIDE.with(Cell::get).or_else(|| PEER.with(Cell::get).filter(|p| *p > 1).and_then(crate::procid::agent_anchor_from))
}

fn now_ms() -> u64 {
    crate::health::now_ms()
}

fn audit(code_key: &str, verb: &str, args: &[String], cwd: &str, session: &str, metric: &str) {
    let call = key_of(verb, args);
    let detail = defaults::render("owner_force.msg_log", &[("call", &call), ("cwd", &cwd), ("session", &session)]);
    crate::health::log_event(defaults::text("owner_force.log_kind"), defaults::text(code_key), &detail);
    crate::metrics::bump(metric, &[]);
    if let Some(n) = NOTIFIER.get() {
        let body = defaults::render("owner_force.msg_notice", &[("what", &defaults::text(code_key)), ("call", &call), ("cwd", &cwd), ("session", &session)]);
        n(cwd, &body);
    }
}

/// Record a typed prompt (the daemon's dispatch path; nothing outside the armed daemon).
pub fn record_prompt(session: &str, prompt: &str) {
    if armed() {
        book().record_prompt(session, prompt, now_ms());
    }
}

/// The hook side: mint a grant for this call of `session` when its consent holds. `true` = minted (the guard lets the call run).
pub fn mint(session: &str, verb: &str, args: &[String], cwd: &str) -> bool {
    let outcome = if armed() { book().mint(session, verb, args, cwd, request_anchor(), now_ms()) } else { Err(MintRefusal::Unarmed) };
    match outcome {
        Ok(()) => {
            audit("owner_force.code_minted", verb, args, cwd, session, "owner_force_minted");
            true
        }
        Err(why) => {
            crate::metrics::bump("owner_force_refused", &[("reason", why.label())]);
            false
        }
    }
}

/// The daemon side of the command line's ask: consume the grant for `verb args` in `cwd` under the request's harness process.
pub fn consume(verb: &str, args: &[String], cwd: &str) -> bool {
    if !armed() {
        return false;
    }
    let used = book().consume(verb, args, request_anchor(), now_ms());
    match used {
        Some((session, minted_cwd)) => {
            let at = if canonical_cwd(cwd) == minted_cwd { minted_cwd } else { format!("{} <- {minted_cwd}", canonical_cwd(cwd)) };
            audit("owner_force.code_used", verb, args, &at, &session, "owner_force_used");
            true
        }
        None => {
            crate::metrics::bump("owner_force_refused", &[("reason", defaults::text("owner_force.reason_no_grant"))]);
            false
        }
    }
}

/// The control request the command line sends: the verb and its argument list (flag removed) and its canonical directory, as one
/// JSON line after the control verb.
pub fn ctl_request(verb: &str, args: &[String], cwd: &str) -> String {
    let body = serde_json::json!({"verb": verb, "args": strip_flag(args), "cwd": canonical_cwd(cwd)});
    format!("{} {body}", defaults::text("owner_force.ctl_verb"))
}

/// The daemon's answer to [`ctl_request`]'s body: `owner_force.reply_ok` or `owner_force.reply_no`.
pub fn ctl_answer(body: &str) -> &'static str {
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap_or_default();
    let verb = v.get("verb").and_then(serde_json::Value::as_str).unwrap_or_default();
    let cwd = v.get("cwd").and_then(serde_json::Value::as_str).unwrap_or_default();
    let args: Vec<String> =
        v.get("args").and_then(serde_json::Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if !verb.is_empty() && consume(verb, &args, cwd) { defaults::text("owner_force.reply_ok") } else { defaults::text("owner_force.reply_no") }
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
        b.record_prompt("s1", "please update the engine", T0);
        let late = T0 + defaults::num("owner_force.prompt_window_ms") + 1;
        assert_eq!(b.mint("s1", "update", &call, "/", Some(ME), late), Err(MintRefusal::NoPrompt), "outside the window");
        b.record_prompt("s1", "please update the engine", T0);
        assert_eq!(b.mint("s2", "update", &call, "/", Some(ME), T0 + 5), Err(MintRefusal::NoPrompt), "another session's prompt is not consent");
        assert_eq!(b.mint("s1", "update", &call, "/", None, T0 + 5), Err(MintRefusal::NoAnchor), "no harness process, no grant");
        assert_eq!(b.mint("s1", "update", &call, "/", Some(ME), T0 + 5), Ok(()));
    }

    #[test]
    fn a_grant_is_one_shot_bound_to_the_exact_call_and_the_harness_process() {
        init();
        let mut b = Book::default();
        b.record_prompt("s1", "go", T0);
        b.mint("s1", "config", &a(&["heal", "--owner-force"]), "/", Some(ME), T0).unwrap();
        assert_eq!(b.consume("config", &a(&["heal", "--dry"]), Some(ME), T0 + 1), None, "a different call");
        assert_eq!(b.consume("config", &a(&["heal"]), Some((4242, 78)), T0 + 1), None, "another harness process (a reused pid)");
        assert_eq!(b.consume("config", &a(&["heal"]), Some((9, 1)), T0 + 1), None, "another session's harness process");
        assert_eq!(b.consume("config", &a(&["heal"]), None, T0 + 1), None, "no harness process");
        let used = b.consume("config", &a(&["heal", "--owner-force"]), Some(ME), T0 + 1).unwrap();
        assert_eq!(used.0, "s1", "the flag is not part of the key");
        assert_eq!(b.consume("config", &a(&["heal"]), Some(ME), T0 + 2), None, "one shot: the second use is refused");
    }

    #[test]
    fn an_expired_grant_is_refused() {
        init();
        let mut b = Book::default();
        b.record_prompt("s1", "go", T0);
        b.mint("s1", "update", &[], "/", Some(ME), T0).unwrap();
        assert_eq!(b.consume("update", &[], Some(ME), T0 + defaults::num("owner_force.grant_ttl_ms")), None);
        assert_eq!(b.grants(), 0);
    }

    #[test]
    fn a_subagent_shares_the_sessions_consent_and_harness_process() {
        init();
        let mut b = Book::default();
        // a subagent's hook payload carries its parent's session id, and it runs inside the parent's harness process
        b.record_prompt("parent", "update it", T0);
        assert_eq!(b.mint("parent", "update", &[], "/", Some(ME), T0 + 3), Ok(()));
        assert!(b.consume("update", &[], Some(ME), T0 + 4).is_some());
    }

    #[test]
    fn strict_mode_needs_the_verb_named_in_the_prompt() {
        init();
        let mut b = Book::default();
        b.record_prompt("s1", "deploy the new engine", T0);
        assert_eq!(b.mint_with("s1", "update", &[], "/", Some(ME), T0, true), Err(MintRefusal::NotMentioned));
        assert_eq!(b.mint_with("s1", "update", &[], "/", Some(ME), T0, false), Ok(()), "strict mode off (the default)");
        b.record_prompt("s1", "run ah-engine update please", T0 + 1);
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
        assert!(!consume("update", &[], "/"));
        set_anchor_override(None);
    }
}
