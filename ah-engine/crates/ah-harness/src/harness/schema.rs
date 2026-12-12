//! The harness file format (`engine/defaults/harness/<name>.toml`, plan §3). Every section is a serde type that refuses unknown
//! fields, so a typo in a harness file fails its load (and falls back to the twin) instead of being silently ignored. The closed
//! vocabularies (parse formats, error kinds, cache keys, the stdin body route) are enums: a value outside them fails the load.
//! What a harness file can NOT say: the safety class of an op, which automatic kinds may reach it, or whether it may take
//! passthrough arguments. Those live in the engine-owned `harness_ops.toml` ([`super::safety`]).
use serde::Deserialize;
use std::collections::BTreeMap;

/// One harness file.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Name, schema version, binary, state subdirectory.
    pub harness: Head,
    /// Whether this harness is present for a call (cheap reads only, never a spawn).
    #[serde(default)]
    pub detect: Detect,
    /// The environment names the client forwards to the daemon for this harness.
    #[serde(default)]
    pub env_forward: EnvForward,
    /// Uniform identity field -> where it comes from.
    #[serde(default)]
    pub identity: BTreeMap<String, Source>,
    /// Native mailbox identity fields, tried in order.
    #[serde(default)]
    pub mailbox_identity: Vec<String>,
    /// When the caller is a child (not the Primary).
    #[serde(default)]
    pub role: Role,
    /// Workspace root markers.
    #[serde(default)]
    pub paths: Paths,
    /// The capability probe.
    #[serde(default)]
    pub capabilities: Option<Capabilities>,
    /// Uniform workspace record field -> host field (plan §4); `lifecycle_derive` names a derive script.
    #[serde(default)]
    pub record: BTreeMap<String, String>,
    /// Words the derive script reads (a status that means archived, a branch prefix to strip): its rules stay in the file.
    #[serde(default)]
    pub record_words: BTreeMap<String, String>,
    /// The ops this harness maps (`[ops."<op>"]`).
    #[serde(default)]
    pub ops: BTreeMap<String, Op>,
    /// Error rules every op shares (tried after the op's own).
    #[serde(default)]
    pub errors: Vec<ErrorRule>,
    /// Declarative read-only SQLite sources (the engine builds quoted SELECTs; never raw SQL).
    #[serde(default)]
    pub sources: BTreeMap<String, SqlSource>,
    /// Host verb lists for the command-text guards.
    #[serde(default)]
    pub guards: BTreeMap<String, Vec<String>>,
    /// Derive scripts (`logic/harness/...` only; they get no exec).
    #[serde(default)]
    pub logic: BTreeMap<String, String>,
    /// Old environment / setting names and what they mean now.
    #[serde(default)]
    pub legacy: BTreeMap<String, String>,
}

/// `[harness]`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Head {
    /// Must equal the file name (without the extension).
    pub name: String,
    /// The format version this file is written in.
    pub schema_version: u32,
    /// The subdirectory of the engine state directory this harness's own state lives in.
    #[serde(default)]
    pub state_subdir: Option<String>,
    /// `false`: the file loads and validates but is never detected or run (a drafted harness).
    #[serde(default = "yes")]
    pub active: bool,
    /// The host CLI.
    pub bin: Bin,
}

fn yes() -> bool {
    true
}

/// `[harness.bin]`: how the host CLI is found (never by running anything).
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Bin {
    /// The executable name, looked up on PATH.
    pub name: String,
    /// An environment variable whose non-blank value is the executable to use.
    #[serde(default)]
    pub env_override: Option<String>,
    /// Absolute locations tried after PATH (`~/` is the home directory).
    #[serde(default)]
    pub known_locations: Vec<String>,
    /// A JSON file (`~/` is the home directory) that holds a saved path, read before PATH.
    #[serde(default)]
    pub saved_path_file: Option<String>,
    /// The field of that JSON file holding the path.
    #[serde(default)]
    pub saved_path_field: Option<String>,
}

/// `[detect]`: any one match means the harness is present. Reads only: the request environment and file metadata.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Detect {
    /// Variables that, set and non-blank, detect the harness.
    #[serde(default)]
    pub env_nonblank: Vec<String>,
    /// Variables that, equal to a value, detect the harness.
    #[serde(default)]
    pub env_equals: Vec<EnvEquals>,
    /// Variables that, set and non-blank and NOT equal (ASCII case-insensitively) to a value, detect the harness: a path-valued
    /// override whose disabling word (`off`) must not count as presence.
    #[serde(default)]
    pub env_set_unless: Vec<EnvEquals>,
    /// Files whose existence detects the harness (`~/` is the home directory).
    #[serde(default)]
    pub file_exists: Vec<String>,
    /// Globs (`*` in the last component only) whose first match detects the harness.
    #[serde(default)]
    pub glob_exists: Vec<String>,
    /// A variable that, set and non-blank, switches this harness off.
    #[serde(default)]
    pub kill_env: Option<String>,
}

/// One `env_equals` row.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnvEquals {
    /// The variable.
    pub var: String,
    /// The value it must equal.
    pub value: String,
}

/// `[env_forward]`.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct EnvForward {
    /// The names forwarded.
    #[serde(default)]
    pub names: Vec<String>,
}

/// Where one identity field comes from: the request environment, or a field of an op's first row.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// A request environment variable.
    #[serde(default)]
    pub env: Option<String>,
    /// An op whose first row holds the value.
    #[serde(default)]
    pub op: Option<String>,
    /// The field of that row.
    #[serde(default)]
    pub field: Option<String>,
    /// The op tried when `env` is blank.
    #[serde(default)]
    pub fallback_op: Option<String>,
    /// The field of the fallback op's row.
    #[serde(default)]
    pub fallback_field: Option<String>,
    /// The value an empty (set but blank) variable stands for.
    #[serde(default)]
    pub empty_means: Option<String>,
    /// Optional encoding for host identifiers used as filesystem-safe mesh ids.
    #[serde(default)]
    pub encoding: Option<IdentityEncoding>,
}

/// A declarative encoding applied after resolving an identity source.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum IdentityEncoding {
    /// SHA-256 digest encoded as lowercase hexadecimal.
    Sha256,
}

/// `[role]`: any holding condition proves a child; otherwise the caller is Primary when required lookup evidence is available.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// Requested Primary proof mode.
    #[serde(default)]
    pub primary_proof: PrimaryProof,
    /// Optional configuration for lineage verification.
    pub proof: Option<Proof>,
    /// Keep the caller unresolved when an op-backed role condition cannot be evaluated.
    #[serde(default)]
    pub require_resolved_lookup: bool,
    /// Owner-level engine verbs are refused to every agent caller of this harness; only a Primary the daemon's hardened process
    /// proof names runs the listed forms (`proven_primary_verbs`). A human operator in a plain terminal keeps them.
    #[serde(default)]
    pub owner_agent_lock: bool,
    /// Owner-level `"verb subverb"` forms (e.g. `"devswarm archive"`) a RESOLVED Primary agent may run although `owner_agent_lock` is on:
    /// reversible ones only. Needs `require_resolved_lookup` to have proven the Primary; a child, an unresolved caller and every
    /// form not listed stay locked. Empty means no exception.
    #[serde(default)]
    pub agent_owner_allow: Vec<String>,
    /// `primary_proof = "lineage"`: the signed process chain a Primary agent runs under (agent -> provider -> host), and the operating
    /// systems the proof runs on. Elsewhere the role resolution and `agent_owner_allow` apply as before.
    #[serde(default)]
    pub proof_chain: Option<ProofChain>,
    /// The parent pid the chain's host process must have (launchd / init).
    #[serde(default)]
    pub proof_host_ppid: Option<u32>,
    /// Refuse the proof when another host-spawned provider process carries the same session.
    #[serde(default)]
    pub proof_unique_sid: bool,
    /// The variable of the provider's SPAWN environment (read from the kernel, never from the agent's own environment) naming the session.
    #[serde(default)]
    pub proof_sid_env: Option<String>,
    /// Owner-level `"verb subverb"` forms a PROVEN Primary agent may run under `owner_agent_lock` (replaces `agent_owner_allow` while the
    /// proof is active on this system). Reversible forms only; everything else goes through owner force.
    #[serde(default)]
    pub proven_primary_verbs: Vec<String>,
    /// How the daemon maps a proven session to its checkout and checks it is the main one.
    #[serde(default)]
    pub proof_root: Option<ProofRoot>,
    /// Where the host app reports its OWN host processes (each a read op and the pid field of its first row): the proven chain's host
    /// must be one of them. Empty = no host is bound, nothing proves.
    #[serde(default)]
    pub proof_host_pid: Vec<ProofHostPid>,
    /// Request variables excluded as direct identity sources. A denied source uses its declared lookup fallback.
    /// Lookup ops receive only the engine lookup environment, independent of this list.
    #[serde(default)]
    pub lookup_ignore_env: Vec<String>,
    /// The mapped mesh identity field a child must resolve before using any descriptor.
    #[serde(default)]
    pub child_identity_field: Option<String>,
    /// Raw host workspace address identity used by self-target checks when mesh ids are instance digests.
    #[serde(default)]
    pub workspace_address_field: Option<String>,
    /// Any one holding makes the caller a child.
    #[serde(default)]
    pub child_when_any: Vec<Cond>,
}

/// Primary proof modes recognized by the harness format.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PrimaryProof {
    /// Use existing role resolution and owner authorization.
    #[default]
    None,
    /// Reserved for daemon-verified process lineage.
    Lineage,
}

/// Code-signing identity of a process in the lineage.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProofSignature {
    /// Signing team ID.
    pub team: String,
    /// Signing identifier.
    pub identifier: String,
}

/// The process chain of a `lineage` Primary proof. Every hop is matched by the code-signing identity the kernel holds for the running
/// process (with a valid signature), never by path: a path under the account's own directories is writable by any agent.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct ProofChain {
    /// `std::env::consts::OS` names the proof runs on; elsewhere the earlier resolution applies.
    #[serde(default)]
    pub os: Vec<String>,
    /// The agent harness (the caller's nearest agent ancestor).
    #[serde(default)]
    pub agent: Vec<ProofSignature>,
    /// The host's per-session launcher, the agent's parent.
    #[serde(default)]
    pub provider: Vec<ProofSignature>,
    /// The host process, the provider's parent (the app or its headless daemon).
    #[serde(default)]
    pub host: Vec<ProofSignature>,
    /// How the host must have been launched (its exec path and full argument list, one shape must match; empty = no host proves).
    /// A signed host that runs any script it is given (a Node or Electron binary) is the host only with its own script.
    #[serde(default)]
    pub host_argv: Vec<HostArgv>,
    /// Environment names whose PRESENCE in the host's spawn environment (even empty) refuses it: they make the signed binary run
    /// other code (`NODE_OPTIONS=--require`, `ELECTRON_RUN_AS_NODE`). An entry ending in `*` matches by prefix (`DYLD_*`).
    #[serde(default)]
    pub host_deny_env: Vec<String>,
}

/// One allowed launch shape of a proof host. Every pattern is a regular expression matched against the WHOLE string, except
/// `script_like`, which is searched.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct HostArgv {
    /// The exec path the kernel recorded.
    pub exec: String,
    /// `argv[0]` (the host app passes its exec path). Required: none configured, or an empty `argv[0]` (which reads like exec-path
    /// padding and shifts every argument), refuses.
    #[serde(default)]
    pub argv0: Option<String>,
    /// The arguments allowed before the script (the runtime's own options): every one must match one of these.
    #[serde(default)]
    pub options: Vec<String>,
    /// The script, the first argument that is not an allowed option. Absent: no script and no argument besides the options.
    #[serde(default)]
    pub script: Option<String>,
    /// After the script: an argument this finds something in (another script) refuses, unless it is the value of a `flag_values` flag.
    #[serde(default)]
    pub script_like: Option<String>,
    /// After the script: a flag (`--flag value` or `--flag=value`) whose value must match its pattern.
    #[serde(default)]
    pub flag_values: std::collections::BTreeMap<String, String>,
}

/// The daemon's session -> checkout check of a `lineage` proof: `session_op` (a read op) lists sessions, the row whose `session_field`
/// equals the proven session names its checkout in `worktree_field`; `root_op` (a read op, target `{id}`) shows it, and `root_field`
/// must be true (the main checkout). Host lineage fields are agent-writable and never used.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProofRoot {
    /// Read op listing the host's sessions.
    pub session_op: String,
    /// Session id field of its rows.
    pub session_field: String,
    /// Checkout id field of its rows.
    pub worktree_field: String,
    /// Read op showing one checkout (`{id}`).
    pub root_op: String,
    /// Boolean field of that row: the main checkout.
    pub root_field: String,
    /// State field of the `session_op` rows.
    #[serde(default)]
    pub state_field: String,
    /// The `state_field` values of a LIVE session (an allowlist: a missing or unlisted state fails, empty = nothing is live). A
    /// finished session has no caller, so a process carrying its id was not spawned for it.
    #[serde(default)]
    pub live_states: Vec<String>,
}

/// One read op the host app answers with a pid of its own host process (`[role] proof_host_pid`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProofHostPid {
    /// The read op (no target).
    pub op: String,
    /// The numeric pid field of its first row.
    pub field: String,
    /// The row field that says the reported process is live, and the value it must equal (`verdict = "live"`, `running = true`):
    /// a pid the app reports for an exited process is never a binding. Both required: a missing one never binds.
    #[serde(default)]
    pub live_field: Option<String>,
    /// See `live_field`.
    #[serde(default)]
    pub live_equals: Option<serde_json::Value>,
}

/// Root worktree lookup used by a lineage proof.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProofRootCondition {
    /// Workspace lookup operation.
    pub op: String,
    /// Field identifying the parent.
    pub field: String,
    /// Whether the field must be null.
    pub null: bool,
}

/// Host-provided parameters for a lineage proof. Parsed only.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    /// Agents eligible for a proof.
    pub proof_agents: Vec<String>,
    /// Expected launcher executable path.
    pub launcher_exe: String,
    /// Required launcher signing identity.
    pub launcher_sig: ProofSignature,
    /// Allowed executable paths between agent and launcher.
    pub launcher_hops: Vec<String>,
    /// Lookup operation that reports the terminal daemon.
    pub anchor_op: String,
    /// Field containing the daemon PID.
    pub anchor_field: String,
    /// Expected daemon executable path pattern.
    pub anchor_exe_glob: String,
    /// Required daemon signing identity.
    pub anchor_sig: ProofSignature,
    /// Required daemon parent PID.
    pub anchor_ppid: u32,
    /// Launcher environment variable naming the session.
    pub session_exec_env: String,
    /// Launcher environment marker for a structured session.
    pub structured_exec_env: EnvEquals,
    /// Launcher environment markers identifying a child.
    pub child_exec_env: Vec<String>,
    /// Lookup operation that lists sessions.
    pub session_op: String,
    /// Session identifier field in the lookup result.
    pub session_match: String,
    /// Worktree identifier field in the session row.
    pub session_worktree_field: String,
    /// Lookup condition identifying a root worktree.
    pub root_when: ProofRootCondition,
    /// Allowed executable paths between caller and agent.
    pub hop_allow: Vec<String>,
    /// Scope in which a seat is unique.
    pub seat_scope: String,
    /// Workspace field used to key the seat.
    pub seat_key_field: String,
    /// Policy for competing seat candidates.
    pub seat_rule: String,
    /// Policy for claiming the initial seat.
    pub seat_first: String,
    /// Identity to which a seat is pinned.
    pub seat_pin: String,
    /// Policy for restoring a pinned seat.
    pub seat_reseat: String,
    /// Authority required to take over a seat.
    pub takeover: String,
    /// Relative path of the seat audit log.
    pub seat_audit_path: String,
    /// Whether a seat change requires a successful audit write.
    pub seat_audit_required: bool,
    /// Recipient of seat change notifications.
    pub seat_notify: String,
    /// Whether a seat change requires successful notification.
    pub seat_notify_required: bool,
    /// Command for acknowledging seat changes.
    pub seat_ack_verb: String,
    /// Whether doctor reports unacknowledged changes.
    pub seat_unacked_doctor: bool,
    /// Whether the statusline reports unacknowledged changes.
    pub seat_unacked_statusline: bool,
}

/// One role condition over a request variable or an op field.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Cond {
    /// A request environment variable.
    #[serde(default)]
    pub env: Option<String>,
    /// An op whose first row is read.
    #[serde(default)]
    pub op: Option<String>,
    /// The field of that row.
    #[serde(default)]
    pub field: Option<String>,
    /// Holds when the value is present and not null.
    #[serde(default)]
    pub nonnull: bool,
    /// Holds when the value is present and not blank.
    #[serde(default)]
    pub nonblank: bool,
    /// Require a JSON boolean and match its value. A non-boolean is missing evidence.
    pub bool_equals: Option<bool>,
    /// Holds when the value equals this.
    #[serde(default)]
    pub equals: Option<String>,
    /// Holds when the value matches this regular expression.
    #[serde(default)]
    pub matches: Option<String>,
    /// ANDed with the tests above: holds only when the caller also has an agent harness among its ancestor processes
    /// (`mesh_identity.agent_ancestor_names`). A human terminal that carries the same variable has none.
    #[serde(default)]
    pub agent_ancestor: bool,
}

/// `[paths]`.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Paths {
    /// Substrings that mark a path as inside a child workspace.
    #[serde(default)]
    pub workspace_root_markers: Vec<String>,
    /// Regular expressions that mark a path as inside a child workspace.
    #[serde(default)]
    pub workspace_root_regex: Vec<String>,
}

/// The output formats of a capability probe.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeFormat {
    /// Free text holding a `major.minor.patch` version.
    Version,
    /// A JSON command list (`commands[]`).
    AgentContext,
    /// Any JSON document.
    Json,
}

/// What a cached probe is keyed on.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CacheKey {
    /// The resolved binary path.
    BinPath,
    /// Its modification time.
    BinMtime,
    /// Its size.
    BinSize,
}

/// `[capabilities]`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// The probe's argv.
    pub probe_argv: Vec<String>,
    /// How the probe's output reads.
    pub format: ProbeFormat,
    /// What the cache is keyed on.
    #[serde(default)]
    pub cache_key: Vec<CacheKey>,
    /// A separate version argv, when the probe does not print the version.
    #[serde(default)]
    pub version_argv: Option<Vec<String>>,
}

/// How an op's body reaches the host.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BodyVia {
    /// Written to the child's stdin (never argv).
    Stdin,
}

/// `[ops."<op>"]`.
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Op {
    /// The argv after the binary: literals and whole-element placeholders `{x}` / `{x?}`.
    #[serde(default)]
    pub argv: Vec<String>,
    /// The target placeholder (`{id}`), required and never optional on a targeted op.
    #[serde(default)]
    pub target: Option<String>,
    /// The lowest host version that has this op.
    #[serde(default)]
    pub min_version: Option<String>,
    /// How the body is sent.
    #[serde(default)]
    pub body_via: Option<BodyVia>,
    /// The call's timeout (the engine default when absent).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// How the output is read.
    #[serde(default)]
    pub parse: Option<Parse>,
    /// This op's own error rules (tried before the file's).
    #[serde(default)]
    pub errors: Vec<ErrorRule>,
    /// Values used when the caller gives none (a string, integer or boolean; read as its text).
    #[serde(default)]
    pub defaults: BTreeMap<String, toml::Value>,
    /// Placeholders whose value may start with `-`.
    #[serde(default)]
    pub allow_dash: Vec<String>,
    /// Arguments dropped from the passthrough tail (anti-hall's own flags).
    #[serde(default)]
    pub strip: Vec<String>,
    /// The host has no such op: the call answers `unavailable` and the caller falls back.
    #[serde(default)]
    pub unavailable: bool,
    /// The op is computed from another op's output.
    #[serde(default)]
    pub derive: Option<Derive>,
    /// A wait op: the placeholder holding how long the host waits, so the call's timeout covers that wait.
    #[serde(default)]
    pub wait: Option<Wait>,
    /// Most bytes of stdout (and of stderr) the call keeps; absent: the runner's configured default. A destructive read sets it far
    /// above any real answer and checks [`super::op::Outcome::capped`].
    #[serde(default)]
    pub cap_bytes: Option<u64>,
    /// Environment variables whose NAME starts with one of these are removed from the child (a daemon started inside a workspace
    /// never hands that workspace's identity to a call that must act as the project).
    #[serde(default)]
    pub scrub_env: Vec<String>,
    /// Arguments resolved from exactly one matching row of a read op before a write.
    #[serde(default)]
    pub resolve: BTreeMap<String, Resolve>,
    /// Retire a clean, fully pushed child checkout at the owner's request and keep a separate audit marker.
    #[serde(default)]
    pub retire: Option<Retire>,
    /// The guarded engine command a `workspace` verb must be run through instead of this op (`{id}`). None = the verb runs the op.
    #[serde(default)]
    pub route: Option<String>,
}

/// Configured host fields and state path for destructive retirement.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Retire {
    /// Read op returning the host workspace.
    pub info_op: String,
    /// Raw JSON path of the workspace row.
    pub rows: String,
    /// Host workspace address field.
    pub id_field: String,
    /// Checkout path field.
    pub path_field: String,
    /// Unique instance identity field.
    pub identity_field: String,
    /// Host exact-identity selector prefix.
    pub selector_prefix: String,
    /// Boolean main-worktree field.
    pub main_field: String,
    /// ah-owned directory of append-only instance audit markers.
    pub marker_dir: String,
    /// ah-owned directory of the save folders: one per close, readable by the owner alone.
    pub save_dir: String,
    /// Read op listing every workspace of the host, its raw rows, and the fields the close order reads: the title, the branch and the time
    /// of the last activity (epoch ms).
    pub list_op: String,
    /// Raw JSON path of those rows.
    pub list_rows: String,
    /// Title field.
    pub title_field: String,
    /// Last activity field.
    pub activity_field: String,
    /// Read op listing the agents of a workspace; a busy one (`harness.retire_busy_states`) refuses the removal. None = not checked.
    #[serde(default)]
    pub agents_op: Option<String>,
}

/// A read-only lookup supplying a write argument. Missing or ambiguous answers refuse the write.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Resolve {
    /// Classified read op.
    pub op: String,
    /// Lookup arguments, either literals or placeholders from the original request.
    #[serde(default)]
    pub args: BTreeMap<String, String>,
    /// Uniform row fields that must match literals or original request placeholders.
    #[serde(default)]
    pub matches: BTreeMap<String, String>,
    /// Nonblank text field supplying the resolved value.
    pub field: String,
}

/// `wait = { arg, unit_ms, margin_ms }`: the call's timeout is at least the wait (`arg`'s value x `unit_ms`) plus `margin_ms`
/// (absent: `harness.wait_margin_ms`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Wait {
    /// The placeholder (without braces) whose value is the host's wait.
    pub arg: String,
    /// Milliseconds per unit of that value (1000 for seconds, 1 for milliseconds).
    pub unit_ms: u64,
    /// How long beyond the host's own wait the call may run before the engine kills its child (absent: `harness.wait_margin_ms`).
    #[serde(default)]
    pub margin_ms: Option<u64>,
}

/// `derive = { op, count_rows }`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Derive {
    /// The op whose output is used.
    pub op: String,
    /// The answer is the number of its rows.
    #[serde(default)]
    pub count_rows: bool,
}

/// The output formats an op's parser reads.
#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// One JSON document.
    Json,
    /// One JSON document per line.
    Jsonl,
    /// Text, read by a regular expression's named groups.
    Text,
    /// A declared SQLite source.
    Sqlite,
}

/// A row map: inline (uniform field -> host dotted path), or the name of `record` / another op whose map is reused.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum MapSpec {
    /// The name of the record table or of another op.
    Named(String),
    /// Uniform field -> host dotted path.
    Inline(BTreeMap<String, String>),
}

/// `parse = { ... }`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Parse {
    /// The format.
    pub format: Format,
    /// The dotted path of the rows (`a.b[]` iterates a list; `|` separates alternatives tried in order).
    #[serde(default)]
    pub rows: Option<String>,
    /// How each row maps onto uniform fields.
    #[serde(default)]
    pub map: Option<MapSpec>,
    /// A dotted path that must be true for the call to count as ok.
    #[serde(default)]
    pub ok_when: Option<String>,
    /// Dotted alternatives for the host failure text, preferred over stderr.
    pub error_text: Option<String>,
    /// A rows path whose `[]` field, when present, must be a list: an object, string, number or `null` there is a malformed answer
    /// (a parse error), not zero rows. The same opt-in also requires `ok_when` to be a real JSON boolean (a string, number, `null` or a missing
    /// field is a malformed envelope, never success). Off by default, so a mapping keeps the lenient reading unless it opts in.
    #[serde(default)]
    pub strict_rows: bool,
    /// A dotted path of warnings (strings or objects with a `code`).
    #[serde(default)]
    pub warnings: Option<String>,
    /// A warning that marks the outcome `held` (still ok).
    #[serde(default)]
    pub held_when_warning: Option<String>,
    /// A dotted path that is true when the host truncated the list.
    #[serde(default)]
    pub truncated: Option<String>,
    /// A dotted path that is true when a wait timed out (an ok, empty answer).
    #[serde(default)]
    pub timed_out: Option<String>,
    /// Text format: a regular expression whose named groups are the row's fields (one row per match).
    #[serde(default)]
    pub pattern: Option<String>,
    /// Sqlite format: the declared source.
    #[serde(default)]
    pub source: Option<String>,
}

/// The closed error kinds every op maps onto (plan §2.1). `held` is not one: it is an ok outcome with a flag.
#[derive(Debug, Clone, Copy, Deserialize, serde::Serialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The host or the op is not there.
    Unavailable,
    /// The host is there but too old or without the verb.
    Unsupported,
    /// The target does not exist.
    NotFound,
    /// The host or the engine refused.
    Refused,
    /// Worth one retry later.
    Transient,
    /// The call ran out of time (on a read).
    Timeout,
    /// The output did not read as declared.
    Parse,
    /// A writing call ended without a known result: verify, never re-run blindly.
    InDoubt,
    /// Anything else.
    Failed,
}

/// One error rule: one matcher and the kind (or, for `json_path`, a code -> kind map).
#[derive(Debug, Clone, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct ErrorRule {
    /// The exit status.
    #[serde(default)]
    pub exit: Option<i32>,
    /// Matches a host process that ended on its own without exit 0: a non-zero exit, or a signal the engine did not send (never the
    /// engine's own kill at the timeout, never a failed spawn).
    #[serde(default)]
    pub exit_nonzero: bool,
    /// A regular expression over stderr.
    #[serde(default)]
    pub stderr_re: Option<String>,
    /// A dotted path into the JSON output whose value is looked up in `map`.
    #[serde(default)]
    pub json_path: Option<String>,
    /// The kind, when the matcher matches.
    #[serde(default)]
    pub kind: Option<ErrorKind>,
    /// Value at `json_path` -> kind.
    #[serde(default)]
    pub map: BTreeMap<String, ErrorKind>,
    /// The matcher means SUCCESS (a host whose non-zero exit is still an answer, e.g. a long poll): no kind, no map.
    #[serde(default)]
    pub ok: bool,
}

/// A declarative SQLite source: the engine opens the database read-only and builds a quoted SELECT of the mapped columns.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SqlSource {
    /// Candidate database paths, first existing wins (`~/` is the home directory). Empty: the database is located by its reader
    /// (the engine's DevSwarm app-database readers use `mesh_write.app_db_*`).
    #[serde(default)]
    pub db: Vec<String>,
    /// A variable whose non-blank value is the database path (tried first).
    #[serde(default)]
    pub db_env: Option<String>,
    /// The table.
    pub table: String,
    /// Uniform field -> column.
    pub columns: BTreeMap<String, String>,
    /// Column -> required value (bound, never spliced).
    #[serde(default)]
    pub where_eq: BTreeMap<String, String>,
    /// A column to order by.
    #[serde(default)]
    pub order_by: Option<String>,
    /// Fields read as the byte length of their column (`length("<col>")`), never its value: a large text the reader only weighs.
    #[serde(default)]
    pub length_of: Vec<String>,
}
