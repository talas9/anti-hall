//! The agent tracker (owner feature 21): follow every agent, keep its progress, raise signals, remind, measure.
//!
//! An agent is a main Claude Code session, a subagent or background task of one, a DevSwarm workspace's session, or an agent known
//! only by a heartbeat file. A tick (the scheduled job `agent_tick`, or `ah-engine agents tick`) reads what each agent did since the
//! last tick from its transcript (the Claude Code CLI's `agents --json` listing adds the host's own busy or waiting state where it
//! was verified), keeps per-agent totals and a series of samples, derives six signals (hung, looping, token waste, drift, stale
//! heartbeat, no Monitor armed), and queues reminders through three sinks. It never stops or kills an agent.
//!
//! The honest limit: the engine cannot wake an idle session. A reminder reaches a session at its next hook event (the scripted check
//! `agent-reminders`), a DevSwarm workspace through the mesh outbox, or the owner through the notices file. Keeping a Monitor or cron
//! armed is what lets an idle session wake at all, which is why "no wake path armed" is itself a signal.
//!
//! Every threshold, weight, path, pattern, word and text is in `engine/defaults/agent_tracker.toml`.
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an unreadable optional file is the same as an absent one (fail-open, as the Node hooks' try/catch)
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

pub mod closing;
pub mod cmw;
mod codex_wait;
pub mod compliance;
pub mod ctl;
pub mod escalate;
pub mod facts;
mod guard_cache;
#[cfg(feature = "test-hooks")]
pub use guard_cache::guard_probe;
pub mod lead_wait;
pub mod live;
pub mod lockwatch;
pub mod native_wake;
pub mod nudge;
pub mod procs;
pub mod repo;
pub mod signals;
pub mod sinks;
pub mod sources;
pub mod status;
pub use compliance::{note_task_list, owner_named};
pub mod wake;
pub use status::cost_report;
pub mod waste;

use crate::checks::git::util::Settings;
use crate::defaults::{self, V};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub use ctl::{Send, document as web_document, heartbeat, send, session_pids, transcript_path};
pub use nudge::document as nudge_document;
pub use status::document as status_document;
pub use status::run_cmd;

/// Hand a notice from outside the tracker (the leak sentinel) to the owner notices file and, when a wake-watch covers it, to the
/// wake feed of the most recently active main session. The caller rate-limits.
pub fn notify_coordinator(signal: &str, text: &str) {
    let Some(env) = Env::current() else { return };
    let r =
        sinks::Reminder { id: format!("{signal}-{}", env.now_ms), ts: env.now_ms, signal: signal.to_string(), agent: String::new(), text: text.to_string() };
    use sinks::Sink;
    crate::discard::harmless(sinks::OwnerNotices.deliver(&env, "", &r)); // keep: the wake feed below is the second route
    let st = load_state(&env);
    let main = st.agents.values().filter(|m| m.kind == kind_name("main")).max_by_key(|m| m.last_output_ms).map(|m| m.id.clone());
    if let Some(id) = main
        && sinks::wake_armed(&env, &id)
    {
        crate::discard::harmless(sinks::WakeFeed.deliver(&env, &id, &r)); // keep: the owner notice already landed
    }
}

/// Reads a limit setting by key.
pub fn lim(k: &str) -> u64 {
    defaults::raw("agent_tracker.limits").get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64
}
/// When the agent started: the creation time of its transcript (the tracker's `first_seen` is only the first tick that saw it, which
/// is later for an agent that ran before the engine looked), else `first_seen`.
pub fn started_ms(a: &Agent) -> u64 {
    let born = std::fs::metadata(&a.path)
        .ok()
        .and_then(|m| m.created().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    match (born, a.first_seen) {
        (0, f) => f,
        (b, 0) => b,
        (b, f) => b.min(f),
    }
}
/// Where the agent's own clocks start: its last resume, else its start (T-1189: the silence of a resumed child is not counted from
/// its first launch).
pub fn since_ms(a: &Agent) -> u64 {
    started_ms(a).max(a.resumed_at)
}
/// Reads a weight setting by key.
pub fn weight(k: &str) -> u64 {
    defaults::raw("agent_tracker.weights").get(k).and_then(V::as_integer).unwrap_or(0).max(0) as u64
}
/// Reads a path setting by key.
pub fn pth(k: &str) -> &'static str {
    defaults::raw("agent_tracker.paths").str_field(k)
}
/// Reads a text label by key.
pub fn tr(k: &str) -> &'static str {
    defaults::raw("agent_tracker.transcript").str_field(k)
}
/// Tool names allowed for a role.
pub fn tools(role: &str) -> Vec<&'static str> {
    defaults::raw("agent_tracker.tools").get(role).map(V::strings).unwrap_or_default()
}
/// Reads a format text setting by key.
pub fn fmtc(k: &str) -> &'static str {
    defaults::raw("agent_tracker.fmt").str_field(k)
}
/// Reads a format number setting by key.
pub fn fmtn(k: &str) -> u64 {
    defaults::raw("agent_tracker.fmt").get(k).and_then(V::as_integer).unwrap_or(1).max(1) as u64
}
/// Display name for an agent kind key.
pub fn kind_name(k: &str) -> &'static str {
    defaults::raw("agent_tracker.kinds").str_field(k)
}
/// Display name for an agent state key.
pub fn state_name(k: &str) -> &'static str {
    defaults::raw("agent_tracker.states").str_field(k)
}
/// Channel name for a key.
pub fn chan(k: &str) -> &'static str {
    defaults::raw("agent_tracker.channels").str_field(k)
}
/// A subagent or an in-process teammate: an agent a session launched, which finishes ("done") rather than waits.
pub fn is_child(a: &Agent) -> bool {
    a.kind == kind_name("subagent") || a.kind == kind_name("teammate")
}
/// `Math.min`-style cap of a text to `n` characters.
pub fn cap(s: &str, n: u64) -> String {
    let t: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(n as usize).collect()
}

/// The signals the tick evaluates, in order.
pub fn defaults_signals() -> Vec<&'static str> {
    defaults::list("agent_tracker.signals")
}

/// What a tick needs from its surroundings; tests build their own.
pub struct Env {
    /// The user home directory.
    pub home: PathBuf,
    /// The clock, ms since the epoch.
    pub now_ms: u64,
    /// The plugin root (the wake-watch script lives under it).
    pub plugin_root: Option<PathBuf>,
    /// Ask the Claude Code CLI for the host's session listing (tests turn it off or point it at a stand-in).
    pub use_cli: bool,
    /// Switch resolution (environment, then the settings files).
    pub settings: Settings,
    /// Queue reminders and write telemetry (false for a read-only `status`).
    pub act: bool,
    /// One variable of the environment a session's process was started with (the host of a TARGET session; tests give their own).
    pub spawn_env: SpawnEnv,
    /// The hosts resolved so far, by process: a session's environment is read once per tick, however many signals ask.
    pub hosts: HostCache,
}

/// [`Env::hosts`]: resolved target hosts by pid.
#[derive(Default)]
pub struct HostCache(std::sync::Mutex<BTreeMap<u32, TargetHost>>);

/// [`Env::spawn_env`]: the reader of a process's spawn environment.
pub type SpawnEnv = std::sync::Arc<dyn Fn(u32, &str) -> crate::procid::SpawnRead + std::marker::Send + std::marker::Sync>;

pub use crate::harness::detect::TargetHost;

/// The reader of the real process table.
pub fn real_spawn_env() -> SpawnEnv {
    std::sync::Arc::new(crate::procid::spawn_env_read)
}

impl Env {
    /// The environment of the running process.
    pub fn current() -> Option<Env> {
        let settings = Settings::from_env(&crate::reqenv::RequestEnv::capture());
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        (!settings.home.is_empty()).then(|| Env {
            home: PathBuf::from(&settings.home),
            now_ms,
            plugin_root: defaults::root(),
            use_cli: true,
            settings,
            act: true,
            spawn_env: real_spawn_env(),
            hosts: HostCache::default(),
        })
    }
    /// The tracker's own directory.
    pub fn dir(&self) -> PathBuf {
        self.home.join(pth("base")).join(pth("dir"))
    }
    /// Base directory of the environment.
    pub fn base(&self) -> PathBuf {
        self.home.join(pth("base"))
    }
    /// Reads a boolean switch setting by key.
    pub fn switch(&self, key: &str) -> bool {
        crate::checks::guardkit::settings::get_bool(&self.settings, defaults::raw(key))
    }
    /// [`Env::switch`] whose unset value follows the host serving the session whose process is `pid` (0: none known: no host, the
    /// `default` row): `agent_tracker.wake_host_default` names it per harness (`default` for any other). A setting the owner wrote still
    /// wins. The host is the TARGET session's ([`Env::host_of`]), never the observer's.
    pub fn switch_by_host(&self, key: &str, pid: u32) -> bool {
        self.switch_for_host(key, self.host_of(pid).name())
    }
    /// [`Env::switch_by_host`] for a host already resolved (the merged watcher resolves it once and gives both halves the same one).
    pub fn switch_for_host(&self, key: &str, host: Option<&str>) -> bool {
        let entry = defaults::raw(key);
        let fallback = crate::checks::guardkit::settings::host_switch_default(defaults::raw("agent_tracker.wake_host_default"), entry, host);
        crate::checks::guardkit::settings::get_bool_or(&self.settings, entry, fallback)
    }
    /// The host of the session whose process is `pid`: the one shared resolver (`harness::detect::target_host`), from the environment
    /// that process was started with. A missing process, an unreadable environment or `pid` 0 is [`TargetHost::Unknown`] (the `default`
    /// row of every host table), and the observer's own markers and per-call override never decide for it.
    pub fn host_of(&self, pid: u32) -> TargetHost {
        if let Some(h) = self.hosts.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&pid) {
            return h.clone();
        }
        let reg = crate::harness::load::current_readonly();
        let host = crate::harness::detect::target_host(&reg, &self.settings.env, pid, &*self.spawn_env);
        self.hosts.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(pid, host.clone());
        host
    }
}

// ---- persisted state ----------------------------------------------------------------------------------------

/// A cumulative sample of one agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Sample {
    /// When it was taken.
    pub t: u64,
    /// Cumulative input tokens.
    pub tin: u64,
    /// Cumulative output tokens.
    pub tout: u64,
    /// Cumulative cache-read tokens.
    pub tcr: u64,
    /// Cumulative cache-write tokens.
    pub tcw: u64,
    /// Cumulative tool calls.
    pub tools: u64,
    /// Cumulative progress units.
    pub progress: u64,
}

/// A tool call waiting for its result.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Pending {
    /// The tool name.
    pub name: String,
    /// When it was called.
    pub ts: u64,
    /// What it was (a short label).
    pub label: String,
    /// `commit`, `test` or empty.
    pub class: String,
    /// A background shell command: its result names the task whose end the session is told of.
    #[serde(default)]
    pub bg: bool,
    /// A push command: a successful result counts a push (alongside `class`, which a `commit && push` line keeps as `commit`).
    #[serde(default)]
    pub push: bool,
    /// A background subagent launch: its result is only the launch acknowledgement, the report comes later as a task notice.
    #[serde(default)]
    pub ack: bool,
    /// Files the shell command creates or appends (`>`, `>>`, `tee`, a download's output option; patterns.shell_write): each new one is
    /// an outcome when the command succeeds (GH #458).
    #[serde(default)]
    pub writes: Vec<String>,
    /// A shell command with a segment backgrounded by a top-level `&` (agent_tracker.bg_delims, found by the engine shell splitter):
    /// its success is only the launching shell's, so it earns no HARD outcome (PR #472).
    #[serde(default)]
    pub amp: bool,
    /// The directory the call ran in: the transcript line's working directory, its literal `cd`s followed (PR #472 round 5: its
    /// repository's state decides HARD credit).
    #[serde(default)]
    pub cwd: String,
    /// A commit call: the directory its git commit runs in (its `cd`s and `git -C` followed, script::host_git), whose HEAD tree
    /// must have changed for the commit to earn credit (PR #1533). Empty: not a commit, or the directory is unknown.
    #[serde(default)]
    pub commit_dir: String,
    /// The command runs a script named as a test wrapper (patterns.test_script): a passed test run when its output holds a runner's pass
    /// line (patterns.script_pass). No `class`: a script's name alone holds no pause off (T-1208).
    #[serde(default)]
    pub test_script: bool,
    /// The directory a script or patch command of the call runs in (patterns.script_edit: an interpreter, `sed -i`, `git apply`): the
    /// files it changed in that repository while the call ran are its writes, since its text names none (T-1208). Empty: no such
    /// command, or the directory is unknown.
    #[serde(default)]
    pub script_dir: String,
    /// A task update that writes this task's blocker fields: recorded in `Agent::blocker_writes` only when its result is no error.
    #[serde(default)]
    pub blocker_task: String,
    /// A shell command that appends (`>>`) fewer words to a report file than a report is long: whatever the file holds already, it
    /// adds no report (T-1180).
    #[serde(default)]
    pub short_append: bool,
}

/// A raised signal on one agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Flag {
    /// When it was first raised.
    pub since: u64,
    /// The number it tripped on.
    pub evidence: u64,
    /// The words it carries (a step, a repeated call).
    pub text: String,
    /// Consecutive ticks it has been up.
    pub ticks: u64,
    /// When the first reminder for it was queued (0 = none yet).
    pub reminded_at: u64,
    /// When the hook delivered a reminder for it (0 = none yet).
    pub delivered_at: u64,
    /// Progress at the time it was raised.
    pub base_progress: u64,
    /// Input plus output tokens at the time it was raised.
    pub base_tokens: u64,
    /// The outcome was already recorded as not recovered.
    pub timed_out: bool,
    /// The session key the delivered row names (the parent that got it).
    #[serde(default)]
    pub delivered_to: String,
    /// The agent's task-list calls when it was raised (GH #958).
    #[serde(default)]
    pub base_task_calls: u64,
    /// Already counted `undeliverable` (once per raised flag).
    #[serde(default)]
    pub undeliverable: bool,
}

/// The wake-watch and plan facts of a DevSwarm workspace.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Ws {
    /// The workspace id.
    pub id: String,
    /// Whether a live wake-watch covers it (`None` = unknown).
    pub armed: Option<bool>,
    /// The plan step it is on.
    pub step: String,
    /// Plan steps done.
    pub done: u64,
    /// The workspace is the Primary checkout of its project (judged by the checkout, whatever id the app registered it under).
    #[serde(default)]
    pub primary: bool,
}

/// One hold a hold_expired reminder names (GH #959): its clock key, the task, and whether it names the owner.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HoldDue {
    /// The hold clock key (task id and reason hash).
    #[serde(default)]
    pub key: String,
    /// The task id.
    #[serde(default)]
    pub id: String,
    /// The task subject the reminder names.
    #[serde(default)]
    pub subject: String,
    /// The reason names the owner: a delivered reminder confirms it.
    #[serde(default)]
    pub owner: bool,
}

/// What a read of a transcript does about files a script changed that its command does not name (T-1208). Set by the reader, never stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScriptEdits {
    /// Look for them with git: the tracker tick, which counts outcomes.
    #[default]
    Count,
    /// Start no git for them: a guard's read of the rows, which uses no outcome and must not spend the hook's time.
    Skip,
}

/// Everything the tracker keeps about one agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Agent {
    /// How this read treats files a script changed.
    #[serde(skip)]
    pub script_edits: ScriptEdits,
    /// Where the other running agents work, as the last tick left them (absolute directories): a file a script changed in a repository
    /// one of them is in may be theirs (T-1208). Set by the tick before each read, never stored.
    #[serde(skip)]
    pub neighbours: std::sync::Arc<Vec<(String, Vec<String>)>>,
    /// The agent id (a session id, a subagent id, a heartbeat id).
    pub id: String,
    /// `main`, `subagent`, `teammate`, `codex`, `workspace` or `heartbeat`.
    pub kind: String,
    /// The session that launched it (a subagent), or its own session id.
    pub parent: String,
    /// A readable name.
    pub name: String,
    /// Its other names, one per line: the name its launch gave it (a subagent's `name` is its description), or the title and id of the
    /// Orca chat that runs it. A task owner may use any of them.
    #[serde(default)]
    pub alias: String,
    /// Its working directory.
    pub cwd: String,
    /// Its transcript.
    pub path: String,
    /// Where its numbers come from.
    pub source: String,
    /// Bytes of the transcript already read.
    pub offset: u64,
    /// Its totals count from part way into the transcript.
    pub partial: bool,
    /// This tick consumed a complete, valid transcript through its current end.
    #[serde(default)]
    pub transcript_complete: bool,
    /// Proven coverage from byte zero (older cached offsets alone cannot prove it).
    #[serde(default)]
    pub transcript_from_start: bool,
    /// Work runs in a background Codex job; wrapper tool counts do not measure it.
    #[serde(default)]
    pub codex_rescue: bool,
    /// Rescue launches awaiting their host result.
    #[serde(default)]
    pub rescue_calls: std::collections::BTreeSet<String>,
    /// Children whose launch or returned Codex job identified them as rescue wrappers.
    #[serde(default)]
    pub rescue_children: std::collections::BTreeSet<String>,
    /// First tick that saw it.
    pub first_seen: u64,
    /// Last tick that saw it.
    pub seen: u64,
    /// Cumulative input tokens.
    pub tin: u64,
    /// Cumulative output tokens.
    pub tout: u64,
    /// Cumulative cache-read tokens.
    pub tcr: u64,
    /// Cumulative cache-write tokens.
    pub tcw: u64,
    /// Tool calls.
    pub tools: u64,
    /// Failed tool calls.
    pub errors: u64,
    /// File edits.
    pub edits: u64,
    /// Commits.
    pub commits: u64,
    /// Successful pushes.
    #[serde(default)]
    pub pushes: u64,
    /// Successful merges and deploys (`gh pr merge`, a deploy command): the work that reaches users, counted as outcomes.
    #[serde(default)]
    pub shipped: u64,
    /// When the last commit, push, merge or deploy of the agent succeeded.
    #[serde(default)]
    pub last_ship_ms: u64,
    /// Tool results that carried an anti-hall guard block (the cost report's "guard fires").
    #[serde(default)]
    pub guard_fires: u64,
    /// Test runs that passed.
    pub tests_pass: u64,
    /// Builds and compile checks that finished.
    #[serde(default)]
    pub builds_ok: u64,
    /// Plan steps completed.
    pub steps_done: u64,
    /// Progress units (commits, steps, passing tests, new files, weighted).
    pub progress: u64,
    /// Its last activity (an assistant line, a tool result, a prompt).
    pub last_output_ms: u64,
    /// The turn is not finished.
    pub running: bool,
    /// The host's own word for its state (from the CLI listing), empty when not asked.
    pub host: String,
    /// The host reports it exited.
    pub gone: bool,
    /// No live process and nothing left to come back to (its project directory or transcript is gone, or it has been silent past
    /// `limits.dead_idle_ms` with no live parent): state `dead`, out of the live list. Decided afresh each tick; nothing is deleted.
    #[serde(default)]
    pub dead: bool,
    /// Its parent was told once that it died.
    #[serde(default)]
    pub dead_noticed: bool,
    /// The team a teammate belongs to (its meta file).
    #[serde(default)]
    pub team: String,
    /// The host's meta file records the agent as finished.
    #[serde(default)]
    pub finished: bool,
    /// A Codex rollout as last read: (mtime, size), so an unchanged file is not read again.
    #[serde(default)]
    pub codex_stamp: (u64, u64),
    /// A Codex rollout's last turn has ended (a terminal record is the last mark in its tail).
    #[serde(default)]
    pub codex_terminal: bool,
    /// A Codex rollout is a one-shot run (its originator is one of `exec_originators`).
    #[serde(default)]
    pub codex_exec: bool,
    /// The matching session metadata identifies an Orca Codex lead.
    #[serde(default)]
    pub codex_orca: bool,
    /// One-shot lead eligible for a wait reminder through its actual process parent.
    #[serde(default)]
    pub codex_parented: bool,
    /// Next complete line for the wait observer, independent of the nudge turn reader.
    #[serde(default)]
    pub codex_wait_offset: u64,
    /// An outstanding helper wait and whether its single mail attempt was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_wait: Option<codex_wait::Wait>,
    /// Its transcript start was checked and is not a headless run (checked once).
    #[serde(default)]
    pub interactive: bool,
    /// The pid of the live process the session registry joined to this agent (0 = none).
    #[serde(default)]
    pub pid: u32,
    /// A nudge about one of its children is open: its turns are kept (`turns`).
    #[serde(default)]
    pub watch: bool,
    /// While `watch`: its newest turns after the nudge, (time, kind, text) - a tool call as `<tool>\t<value>...`, or a reply's text.
    #[serde(default)]
    pub turns: Vec<(u64, String, String)>,
    /// Unanswered tool calls by id.
    pub pending: BTreeMap<String, Pending>,
    /// Message ids already counted (the transcript repeats a message's usage on every line).
    pub ids: Vec<String>,
    /// When the newest assistant line of the transcript was written (GH #884): the gap to the next message is how long the prompt cache sat idle.
    #[serde(default)]
    pub last_asst_ms: u64,
    /// A turn opened by a wake (a user line whose origin is one of `agent_waste.poke.origins`) is running and has not ended (GH #884).
    #[serde(default)]
    pub poke_open: bool,
    /// Weighted tokens of that turn's assistant messages (counted the way the burn and waste figures count).
    #[serde(default)]
    pub poke_tokens: u64,
    /// That turn made a tool call: it did work, so it is no poke.
    #[serde(default)]
    pub poke_tools: bool,
    /// Who sent the wake that opened that turn (GH #884): a word of `agent_waste.poke.senders`, else `default_sender`.
    #[serde(default)]
    pub poke_sender: String,
    /// The last tool calls: signature, label, is-edit, time.
    pub recent: Vec<(String, String, bool, u64)>,
    /// The last error texts: hash, label, time.
    pub errs: Vec<(u64, String, u64)>,
    /// Files it edited.
    pub files: Vec<String>,
    /// When its soft outcomes happened (a file the shell wrote, a passing check, a completed live probe; GH #458): they never reset the
    /// burn accounting, they may only hold off the pause (burn.soft_hold).
    #[serde(default)]
    pub soft_ts: Vec<u64>,
    /// The burn episode the pause hold-offs belong to: the progress (hard outcomes) it started at, when it started (the last hard outcome,
    /// or when the agent was first seen) and how many events (soft outcomes, build launches) came since. A hard outcome (progress moves)
    /// starts a new episode; burn.soft_hold caps the events and the length of an episode (PR #472).
    #[serde(default)]
    pub soft_episode: (u64, u64, u64),
    /// Real changes seen (PR #472 round 4): a successful edit, a fresh shell write, a commit. Outside a repository (or with git
    /// unavailable) a passing check, build or test with no change since the last HARD credit is no HARD credit (PR #472 round 5).
    #[serde(default)]
    pub changes: u64,
    /// The repo state (agents::repo::state) at the last HARD credit in each repository, by its top-level directory (PR #472 round 5):
    /// a passing check, build or test, or a verified write, earns HARD only when its repository's state differs.
    #[serde(default)]
    pub repo_states: BTreeMap<String, String>,
    /// Where its shell commands ran and what they wrote (absolute, unless the directory was not known), at most
    /// agent_tracker.limits.files_max of them: whether the agent's own directory holds work of its own (repo::all_clean). `None`: its
    /// transcript was not read from the start by this tracker, so nothing recorded can tell.
    #[serde(default)]
    pub ran_in: Option<Vec<String>>,
    /// The hard burn condition holds and the agent has only its report to hand in (signals::report_only), as the last tick judged it
    /// (T-1180): kept, so a report written into the agent's own repository does not turn the verdict before it is credited.
    #[serde(default)]
    pub report_only: bool,
    /// `changes` at the last HARD credit (PR #472 round 5): outside a repository a check, build or test earns HARD only after a change.
    #[serde(default)]
    pub hard_changes: Option<u64>,
    /// The declared step.
    pub step: String,
    /// The task whose subject is the declared step (empty when the step came from elsewhere).
    #[serde(default)]
    pub step_task: String,
    /// Task id -> subject, from the task-list creates and updates this agent made (names the step of a status-only update).
    #[serde(default)]
    pub task_names: std::collections::BTreeMap<String, String>,
    /// Edits and commands since the step was declared.
    pub step_events: u64,
    /// Words of the recent work.
    pub work: Vec<String>,
    /// Task-list items completed (for the transition).
    pub todo_done: u64,
    /// When background shell commands were started.
    pub bg_bash: Vec<u64>,
    /// Until when its last wake path reaches it.
    pub armed_until: u64,
    /// The last time a wake path was armed (0 = never in the window).
    pub armed_at: u64,
    /// A task is open (a declared step not yet completed): set when a step is declared, cleared when the task list or an update completes it.
    #[serde(default)]
    pub open: bool,
    /// Background shell tasks it started and has not seen end: task id, when it started.
    #[serde(default)]
    pub bg_ids: BTreeMap<String, u64>,
    /// The agent's total spend (`signals::total_spent`) when each background task among `bg_ids` started: what it spent since tells a
    /// wait on the task from work that only happens to have one running (burn.wait_hold_max_spend).
    #[serde(default)]
    pub bg_spent: BTreeMap<String, u64>,
    /// Background launches of this burn episode (`soft_episode`) that are no build, test, check, probe or write: burn.soft_hold.cap
    /// caps the hold they give, apart from the episode's events, so quick jobs never cancel the hold of a test run (T-1180).
    #[serde(default)]
    pub bg_launches: u64,
    /// The agent's total spend at the first pause a background job held off in this burn episode: one allowance
    /// (burn.wait_hold_max_spend) for all its jobs, so chained jobs do not each get their own (T-1180).
    #[serde(default)]
    pub bg_anchor: Option<u64>,
    /// When the last commit that changed the tree landed (0 = none seen): the waste sensor's pause is held off after it
    /// (burn.recent_commit_setting).
    #[serde(default)]
    pub commit_at: u64,
    /// Background tasks among `bg_ids` whose command is of a doubt class (burn.doubt.classes: a build), GH #458.
    #[serde(default)]
    pub bg_builds: Vec<String>,
    /// Background tasks among `bg_ids` whose command checks or watches CI (agent_tracker.patterns.ci_wait): a CI wait still outstanding.
    #[serde(default)]
    pub bg_ci: Vec<String>,
    /// The outcome a background shell task among `bg_ids` stands to earn once it ends with success (PR #472): it is a check, and the
    /// files it writes. A background launch is at most a SOFT outcome; its completion notice with a success status is the HARD one.
    #[serde(default)]
    pub bg_outcomes: BTreeMap<String, (bool, Vec<String>)>,
    /// When the call that launched each task in `bg_outcomes` began and its working directory: a file it claims counts only when
    /// modified at or after that.
    #[serde(default)]
    pub bg_starts: BTreeMap<String, (u64, String)>,
    /// Background shell tasks that ended and are not yet reported: task id, when it ended.
    #[serde(default)]
    pub exited: Vec<(String, u64)>,
    /// DevSwarm facts, when it is a workspace.
    pub ws: Option<Ws>,
    /// Heartbeat file facts.
    pub hb_ts: u64,
    /// Heartbeat status text.
    pub hb_status: String,
    /// Heartbeat step text.
    pub hb_step: String,
    /// Series samples.
    pub samples: Vec<Sample>,
    /// When the agent's progress (its outcome count) last changed, as the sampler saw it; 0 = not sampled yet. Unlike `samples` it is not
    /// trimmed with the window, so the time since the last outcome stays true for an agent quiet for hours (the runtime steps read it).
    #[serde(default)]
    pub progress_at: u64,
    /// The time of the newest transcript row that earned an outcome (0 = none seen): repeated calls count as a loop only after it. Not
    /// `progress_at`, which is when the sampler noticed (T-1170).
    #[serde(default)]
    pub outcome_ms: u64,
    /// The agent's total spend (`signals::total_spent`) at `progress_at`: what it spent before its last outcome.
    #[serde(default)]
    pub progress_spent: u64,
    /// When the last series record was written.
    pub last_series: u64,
    /// The waste sensor's last evaluation of this agent (score, judge verdict, action).
    #[serde(default)]
    pub waste: waste::Mark,
    /// Signals up now.
    pub flags: BTreeMap<String, Flag>,
    /// Its last distinct progress lines (the first line of each reply text), newest last (GH #518, `nudges.stall_limits.lines_kept`).
    #[serde(default)]
    pub said: Vec<String>,
    /// When the newest of `said` first appeared, and its progress units then.
    #[serde(default)]
    pub said_since: u64,
    /// Progress units when the newest line of `said` first appeared.
    #[serde(default)]
    pub said_progress: u64,
    /// Its last reply text, cut at `nudges.parallel_limits.reply_chars` (GH #517: the gap lines).
    #[serde(default)]
    pub last_reply: String,
    /// The observable stall fingerprint of the last sample (transcript offset, tool calls, commits, changes, progress, edits, line).
    #[serde(default)]
    pub stall_obs: Vec<u64>,
    /// Since when `stall_obs` holds.
    #[serde(default)]
    pub stall_since: u64,
    /// The CPU (ms) of the process tree below the agent's session the last time it moved by `cpu_step_ms` (`None`: not read yet).
    #[serde(default)]
    pub stall_cpu: Option<u64>,
    /// When that CPU last moved (0: never): the agent was doing work no transcript line shows.
    #[serde(default)]
    pub stall_cpu_at: u64,
    /// When each signal was last reminded.
    pub last_sent: BTreeMap<String, u64>,
    /// Reminders queued (signal, time), for the daily cap.
    pub sent_log: Vec<(String, u64)>,
    /// When the owner last sent this session a message (0 = not seen); only read for main and workspace sessions.
    #[serde(default)]
    pub owner_ms: u64,
    /// Work tool calls since the last task-list call (TaskCreate, TaskUpdate or a list rewrite), GH #958.
    #[serde(default)]
    pub calls_since_task: u64,
    /// Tool calls since the owner's last prompt, counted while no task-list call has answered it (`ask_open`), GH #958.
    #[serde(default)]
    pub calls_since_ask: u64,
    /// The owner's last prompt has had no task-list call since.
    #[serde(default)]
    pub ask_open: bool,
    /// Task-list calls made, cumulative: a signal that cleared with this higher than when it was raised was acted on (GH #958).
    #[serde(default)]
    pub task_calls: u64,
    /// Task id -> when it was first seen in progress with no live agent and no background job; any cover clears the entry (GH #958).
    #[serde(default)]
    pub ip_since: BTreeMap<String, u64>,
    /// Held-task key (id and `blockedOn` hash) -> when the engine first saw that reason on an open task: the clock of `nudges.hold.hold_max_ms`.
    #[serde(default)]
    pub held_since: BTreeMap<String, u64>,
    /// Held-task key -> hold_expired reminders sent about that exact reason: the count of "N reminders unanswered". Per task, and gone
    /// with the key, so a rewritten `blockedOn` (a confirmed blocker) starts again at zero.
    #[serde(default)]
    pub hold_n: BTreeMap<String, u64>,
    /// Task id of an owner-held task (its `blockedOn` names the owner or a human) the session was already asked to confirm once (a
    /// reminder that reached the session itself): the agent hears nothing further. The value is no longer read (state from before
    /// `owner_noticed` kept the last owner notice here; it seeds that map).
    #[serde(default)]
    pub hold_owner: BTreeMap<String, u64>,
    /// Task id -> when the engine first saw ANY `blockedOn` reason on that open task (a rewrite does not restart it; clearing the
    /// reason or closing the task drops it): the total blocked time of the owner notice (GH #959).
    #[serde(default)]
    pub blocked_since: BTreeMap<String, u64>,
    /// Task id of an open owner-held task -> when the owner was last told about it (GH #959: the notice is due on the task's total
    /// blocked time, not on the session's confirmation, so a rewritten reason never holds it back). Seeded from `hold_owner`'s times.
    #[serde(default)]
    pub owner_noticed: BTreeMap<String, u64>,
    /// The holds past `hold_max_ms` that the next hold_expired reminder names (at most `tasks_shown`), as of the last tick: the only
    /// counts it reads, bumps and confirms (GH #959: another task's count leaked into "N reminders unanswered").
    #[serde(default)]
    pub hold_due: Vec<HoldDue>,
    /// Held-task key -> when a hold_expired reminder that named it last reached the session (GH #959): the second sort key of the
    /// rotation (least reminded, then the longest since its last reminder), so a long list rotates and no task starves the others.
    #[serde(default)]
    pub hold_last: BTreeMap<String, u64>,
    /// Task id -> when a hold_expired reminder naming that task last reached the session, kept across a rewrite of its reason (unlike
    /// `hold_last`, which goes with the key): a write of the task after it is the session's answer (#972, #961).
    #[serde(default)]
    pub hold_told: BTreeMap<String, u64>,
    /// When a stop of this child was first seen (an answered `TaskStop`, a terminal notice; 0 = none): sticky, so the stop outlives the
    /// launching transcript's tail window that showed it (#972 class 1). Cleared when the child writes again past
    /// `limits.stop_resume_ms`.
    #[serde(default)]
    pub stopped_at: u64,
    /// Hashes of the reports (messages to its lead) this child already earned credit for, newest last (`report_to.dedupe_max`, #972).
    #[serde(default)]
    pub report_keys: Vec<String>,
    /// Task id -> when this session last wrote that task's blocker fields (blockedOn, owner or status) with a task update: the answer
    /// that confirms a hold reminder (#972 round 2).
    #[serde(default)]
    pub blocker_writes: BTreeMap<String, u64>,
    /// When the agent last received a message that opened a turn (a user line that is not a tool result): a stopped teammate resumes
    /// only by a new turn after its stop; its later lines without one are the tail of the killed turn (#972 round 3).
    #[serde(default)]
    pub inbound_ms: u64,
    /// The last reply ended the turn (`end_turn`) and no new turn has opened since.
    #[serde(default)]
    pub turn_over: bool,
    /// When a child last got a message after its turn had ended or it had been stopped (0 = never): see [`since_ms`].
    #[serde(default)]
    pub resumed_at: u64,
    /// Task id -> the hold key the session confirmed by writing the task after a reminder named it, and when (#972, #961): that hold is
    /// silent for `nudges.hold.confirm_ms`, tied to the reason it confirmed (a later new reason without a reminder runs the plain clock).
    #[serde(default)]
    pub hold_confirmed: BTreeMap<String, (String, u64)>,
    /// Subagent results returned to this agent (a foreground launch's result, a completed task notice), counted as outcomes.
    #[serde(default)]
    pub reports: u64,
    /// Task ids whose notice was already counted as a result (a task may notify more than once).
    #[serde(default)]
    pub report_ids: Vec<String>,
    /// Hash of the step text the drift reminder was last sent for (0 = none): one drift reminder per declared step.
    #[serde(default)]
    pub drift_step: u64,
}

/// One day's totals.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Totals {
    /// Signals raised.
    pub signals: u64,
    /// Reminders queued.
    pub queued: u64,
    /// Reminders a hook delivered.
    pub delivered: u64,
    /// Reminders held back by a cooldown, a cap or a full queue.
    pub suppressed: u64,
    /// Agents that recovered after a signal.
    pub recovered: u64,
    /// Flags that cleared on their own while the agent was productive.
    pub false_positives: u64,
    /// Reminded signals still up after the outcome window.
    pub unrecovered: u64,
    /// Tokens (input plus output) flagged agents spent.
    pub burned: u64,
    /// Lock-holder stalls the watchdog alerted on.
    #[serde(default)]
    pub lock_stalls: u64,
}

/// The tracker's persisted state; only a cache, a damaged file is discarded.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct State {
    /// Followed agents by id.
    pub agents: BTreeMap<String, Agent>,
    /// Daily totals by day number.
    pub days: BTreeMap<String, Totals>,
    /// Lines of the delivered file already read.
    pub delivered_lines: u64,
    /// The Claude Code version the CLI source was last checked on, and its result.
    pub cli_version: String,
    /// Whether `agents --json` worked on that version.
    pub cli_ok: Option<bool>,
    /// When the CLI source was last probed.
    pub cli_checked: u64,
    /// When the host's session listing was last taken, and the main and workspace agents it named.
    #[serde(default)]
    pub cli_listed: u64,
    /// The ids of the main and workspace agents the last listing was taken for.
    #[serde(default)]
    pub cli_seen: Vec<String>,
    /// Headless one-shot transcripts seen in the active window (not agents: never tracked or listed).
    #[serde(default)]
    pub headless: std::collections::BTreeSet<String>,
    /// The lock-holder watchdog's memory per lock file.
    #[serde(default)]
    pub locks: BTreeMap<String, lockwatch::LockWatch>,
    /// When the watchdog last ran.
    #[serde(default)]
    pub lock_checked: u64,
    /// The open nudges, by child id.
    #[serde(default)]
    pub nudges: BTreeMap<String, nudge::Nudge>,
    /// The closed nudges, oldest first (bounded by agent_nudge.limits.log_max).
    #[serde(default)]
    pub nudge_log: Vec<nudge::Nudge>,
    /// Rows of the nudge answers file already read.
    #[serde(default)]
    pub nudge_answer_lines: u64,
    /// Children the health judge called busy: no nudge until the time given.
    #[serde(default)]
    pub nudge_hold: BTreeMap<String, u64>,
    /// Children the health judge called done (#430): held while idle, read only with agents.nudgeScope on.
    #[serde(default)]
    pub nudge_done_hold: BTreeMap<String, nudge::DoneHold>,
    /// Snoozes by child and trigger (`<child>|<trigger>`): they outlive the nudge they were given to (#333).
    #[serde(default)]
    pub nudge_snooze: BTreeMap<String, nudge::Snooze>,
    /// Snoozes (and `other` holds) given per agent, all triggers together: the cap of `agent_nudge.budget.snooze_max` (#862).
    #[serde(default)]
    pub nudge_snooze_total: BTreeMap<String, u64>,
    /// Suppressions already counted (`<child>|<reason>`), so a held child is counted once per reason, not once per tick (GH #923).
    #[serde(default)]
    pub nudge_supp_seen: std::collections::BTreeSet<String>,
    /// Children whose launching session just stopped them (the stop not answered yet): no health or runtime nudge until the time given
    /// (GH #923). Kept apart from nudge_hold so a busy verdict of the health judge never holds a runtime step.
    #[serde(default)]
    pub nudge_stop_hold: BTreeMap<String, u64>,
}

impl State {
    /// Returns the totals for today, creating them when missing.
    pub fn day(&mut self, env: &Env) -> &mut Totals {
        let key = (env.now_ms / fmtn("day_ms")).to_string();
        self.days.entry(key).or_default()
    }
    /// Today's totals (zero when none).
    pub fn today(&self, env: &Env) -> Totals {
        self.days.get(&(env.now_ms / fmtn("day_ms")).to_string()).cloned().unwrap_or_default()
    }
}

/// Loads the saved agent state from disk.
pub fn load_state(env: &Env) -> State {
    let p = env.dir().join(pth("state"));
    match std::fs::metadata(&p) {
        Ok(m) if m.len() <= lim("state_max_bytes") => std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
        _ => State::default(),
    }
}

/// The signal names up now, per agent id, on the agents of one session (itself, its children and theirs; agents that are gone,
/// finished or dead raise none, and an agent with no signal up is not listed), read from the tracker's persisted state for the nudge
/// ladder's fact check. The agent id is the subject a reminder names (`Reminder::agent`), so a fact is checked per agent, never over
/// the union of them. `None`: the file is absent, over its size cap or not valid state, so nothing can be said (the ladder then
/// blocks nothing on a signal it cannot verify).
pub fn live_flags(home: &std::path::Path, session: &str, transcript: &str) -> Option<std::collections::BTreeMap<String, std::collections::BTreeSet<String>>> {
    let p = home.join(pth("base")).join(pth("dir")).join(pth("state"));
    if std::fs::metadata(&p).ok()?.len() > lim("state_max_bytes") {
        return None;
    }
    let st: State = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
    let owner = st.agents.values().find(|a| !transcript.is_empty() && a.path == transcript).map_or_else(|| session.to_string(), |a| a.id.clone());
    let mut mine: std::collections::BTreeSet<String> = std::collections::BTreeSet::from([owner]);
    loop {
        let before = mine.len();
        let more: Vec<String> = st.agents.values().filter(|a| mine.contains(&a.parent)).map(|a| a.id.clone()).collect();
        mine.extend(more);
        if mine.len() == before {
            break;
        }
    }
    Some(
        st.agents
            .values()
            .filter(|a| mine.contains(&a.id) && !(a.gone || a.finished || a.dead) && !a.flags.is_empty())
            .map(|a| (a.id.clone(), a.flags.keys().cloned().collect()))
            .collect(),
    )
}

/// One reminder row a hook event put in front of the agent that owns a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivered {
    /// The agent the reminder is about (`Reminder::agent`).
    pub agent: String,
    /// The signal that raised it.
    pub signal: String,
    /// The reminder's text.
    pub text: String,
}

/// The reminders the `agent-reminders` check took from the queue of `key` (an agent or session id) since line `prev`, and the line the
/// queue's cursor stands at now: `(cursor, rows)`. The check counts the non-empty lines of the queue file and keeps the number it
/// took in `<queue>.cursor`, so the lines before the cursor are the delivered ones. With no `prev` (the caller never looked) the last
/// `first` of them are returned; at most `most` rows are ever returned. `None`: the queue file is over `max_bytes` or cannot be
/// read, so nothing can be said about who a reminder was about.
pub fn delivered_since(home: &std::path::Path, key: &str, prev: Option<u64>, first: u64, most: u64, max_bytes: u64) -> Option<(u64, Vec<Delivered>)> {
    let dir = home.join(pth("base")).join(pth("dir")).join(pth("reminders"));
    let queue = dir.join(format!("{}{}", sinks::key_of(key), pth("queue_ext")));
    let cursor_file = dir.join(format!("{}{}{}", sinks::key_of(key), pth("queue_ext"), pth("cursor_ext")));
    let cursor: u64 = std::fs::read_to_string(&cursor_file).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    let text = match std::fs::metadata(&queue) {
        Ok(m) if m.len() > max_bytes => return None,
        Ok(_) => std::fs::read_to_string(&queue).ok()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return None,
    };
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    let end = cursor.min(lines.len() as u64);
    let from = prev.filter(|p| *p <= end).map_or_else(|| end.saturating_sub(first), |p| p.max(end.saturating_sub(most)));
    let field = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let rows = lines
        .iter()
        .skip(from as usize)
        .take(end.saturating_sub(from) as usize)
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|v| Delivered { agent: field(&v, "agent"), signal: field(&v, "signal"), text: field(&v, "text") })
        .collect();
    Some((end, rows))
}

/// A child's launch identity for the guards: (the tool call id that launched it, its agent type), each "" when unknown. Both come
/// from the host's meta file (`agent_tracker.meta` tool_use_id, `agent_tracker.no_work` agent_type_fields); a child the tracker
/// knows as a Codex rescue wrapper has the rescue type even when its meta names none (hosts that keep the type in the launch input).
pub fn launch_of(a: &Agent) -> (String, String) {
    let meta = if is_child(a) { sources::json_of(std::path::Path::new(&facts::meta_path(&a.path))) } else { None };
    let field = |k: &str| meta.as_ref().and_then(|m| m.get(k)).and_then(Value::as_str).unwrap_or("").to_string();
    let nw = defaults::raw("agent_tracker.no_work");
    let tool_use_id = field(defaults::raw("agent_tracker.meta").str_field("tool_use_id"));
    let named = nw.get("agent_type_fields").map(V::strings).unwrap_or_default().iter().map(|k| field(k)).find(|t| !t.is_empty()).unwrap_or_default();
    // an explicit type in the meta wins (a general-purpose child that merely runs Codex stays general-purpose); the rescue type is inferred only when none is named
    let agent_type = if named.is_empty() && a.codex_rescue { nw.str_field("rescue_type").to_string() } else { named };
    (tool_use_id, agent_type)
}

/// A read-only, request-local reconciliation of retained tracker rows for guards.
/// Reuse the tracker's ingestion and state rules; never tick, save, probe a CLI,
/// deliver reminders or rewrite the user's history from a hook decision.
pub fn guard_rows(env: &Env, session: &str, transcript: &str, cwd: &str) -> Vec<Value> {
    let (mut st, readable) = guard_cache::project(env, session, transcript, cwd);
    for a in st.agents.values_mut() {
        if is_child(a)
            && std::fs::metadata(&a.path).is_ok()
            && let Some(meta) = sources::json_of(std::path::Path::new(&facts::meta_path(&a.path)))
            && let Some(finished) = meta.get(defaults::raw("agent_tracker.meta").str_field("finished")).and_then(Value::as_bool)
        {
            a.finished |= finished;
        }
    }
    sources::reconcile_children(env, &mut st);
    sources::mark_dead(env, &mut st);
    let mut out = Vec::new();
    for a in st.agents.values() {
        let state = signals::state_of(a);
        // a teammate between turns reads "done" (state is unchanged: the spawn ceiling, the silent-agent nudge and the pair rule keep their
        // answers) but is alive while it is neither gone, stopped (finished) nor dead: `idle` marks it alive (the sweep reads it); `covers` lets task coverage count it, so a task it owns
        // stays attended. A one-shot subagent that ended its turn is finished, never idle. A teammate idle past `limits.idle_cover_ms` no longer covers its task.
        let idle = state == state_name("done") && a.kind == kind_name("teammate") && !a.gone && !a.finished && !a.dead;
        // `covers` (task coverage only): idle and within the bound; the sweep and the stop orders keep reading the true `idle`.
        let covers = idle && (lim("idle_cover_ms") == 0 || a.last_output_ms == 0 || env.now_ms.saturating_sub(a.last_output_ms) <= lim("idle_cover_ms"));
        let known = readable.contains(&a.id) && a.last_output_ms > 0 && env.now_ms.saturating_sub(a.last_output_ms) <= lim("active_window_ms");
        let (tool_use_id, agent_type) = launch_of(a);
        out.push(serde_json::json!({"id": a.id, "name": a.name, "parent": a.parent, "kind": a.kind,
            "state": state, "idle": idle, "covers": covers, "claim": is_child(a) && a.said.last().is_some_and(|l| signals::claims_wake(l)), "known": known, "lastSeenMs": a.last_output_ms, "toolUseId": tool_use_id, "agentType": agent_type}));
        for (id, started) in &a.bg_ids {
            out.push(serde_json::json!({"id": id, "name": id, "parent": a.id,
                "kind": defaults::text("agent_tracker.guard_job_kind"), "state": if a.dead || a.gone || a.finished { state } else { state_name("running") },
                "known": known && env.now_ms.saturating_sub(*started) <= lim("bg_bash_ms"), "lastSeenMs": a.last_output_ms}));
        }
    }
    out
}

/// Saves the agent state to disk.
pub fn save_state(env: &Env, st: &State) {
    let dir = env.dir();
    crate::discard::harmless(std::fs::create_dir_all(&dir)); // keep: a failed write below reports it
    if let Ok(t) = serde_json::to_string(st)
        && let Err(e) = crate::atomic::write(dir.join(pth("state")), t)
    {
        crate::health::log_event("agents", "state_write", &e.to_string());
    }
}

/// One tick: discover, ingest, sample, evaluate, remind. Returns the state it ended with.
pub fn tick(env: &Env, st: &mut State) -> sources::Listing {
    cmw::reconcile_tick(env);
    let listing = sources::refresh(env, st);
    signals::evaluate_all(env, st);
    listing
}
