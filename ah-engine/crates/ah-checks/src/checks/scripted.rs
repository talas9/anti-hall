//! The registry entry of a check whose decision logic is a plugin script (D88). It holds a name and a summary and NO
//! decision: the script (`engine/logic/<name>.js`) answers in [`run_env_guarded`](super::run_env_guarded), and this entry
//! answers only when the script is missing or scripts are switched off, which is the script-failure policy
//! ([`crate::script::failed`]): defer to the Node hook, or the engine-only safe outcome.
use super::{Check, Verdict};
use crate::reqenv::RequestEnv;
use crate::rules::Subject;
use serde_json::Value;

/// One scripted check: its registry name and the defaults key of its one-line summary.
pub struct Scripted {
    name: &'static str,
    summary_key: &'static str,
}

impl Scripted {
    /// A registry entry for the check `name`.
    pub const fn new(name: &'static str, summary_key: &'static str) -> Scripted {
        Scripted { name, summary_key }
    }
}

impl Check for Scripted {
    fn name(&self) -> &'static str {
        self.name
    }

    fn summary(&self) -> &'static str {
        crate::defaults::text(self.summary_key)
    }

    fn run(&self, _s: &Subject<'_>, _opts: &Value) -> Option<Verdict> {
        Some(Verdict::Defer)
    }

    fn run_env(&self, s: &Subject<'_>, _payload: &Value, _opts: &Value, _env: &RequestEnv) -> Option<Verdict> {
        crate::script::missing(self.name, s.event)
    }

    fn scripted(&self) -> bool {
        true
    }
}

/// `api-guard` (PreToolUse on Write, Edit, MultiEdit, Bash; apply_patch for Codex).
pub static API_GUARD: Scripted = Scripted::new("api-guard", "api_guard.summary");

/// `inbox-read-guard` (PreToolUse on Read).
pub static INBOX_READ_GUARD: Scripted = Scripted::new("inbox-read-guard", "inbox_read.summary");

/// `orch-on-spawn` (PreToolUse on Agent, Task, Workflow; Codex's spawn tool).
pub static ORCH_ON_SPAWN: Scripted = Scripted::new("orch-on-spawn", "orch_on_spawn.summary");

/// `verify-first-subagent` (SubagentStart).
pub static VERIFY_FIRST_SUBAGENT: Scripted = Scripted::new("verify-first-subagent", "verify_first.summary_subagent");

/// `clear-recap` (UserPromptSubmit).
pub static CLEAR_RECAP: Scripted = Scripted::new("clear-recap", "clear_recap.summary");

/// `verify-first-full` (SessionStart).
pub static VERIFY_FIRST_FULL: Scripted = Scripted::new("verify-first-full", "verify_first.summary_full");

/// `fable-availability` (SessionStart).
pub static FABLE_AVAILABILITY: Scripted = Scripted::new("fable-availability", "fable_availability.summary");

/// `edit-guard` (PreToolUse on Edit, Write, MultiEdit, NotebookEdit; apply_patch for Codex).
pub static EDIT_GUARD: Scripted = Scripted::new("edit-guard", "edit_guard.summary");

/// `ship-it-guard` (PreToolUse on Write, Edit, MultiEdit, NotebookEdit; Bash and apply_patch defer to Node).
pub static SHIP_IT_GUARD: Scripted = Scripted::new("ship-it-guard", "ship_it.summary");

/// `compact-declaration-guard` (PreToolUse).
pub static COMPACT_DECLARATION_GUARD: Scripted = Scripted::new("compact-declaration-guard", "compact_decl.summary");

/// `devswarm-parent-inbox` (UserPromptSubmit).
pub static DEVSWARM_PARENT_INBOX: Scripted = Scripted::new("devswarm-parent-inbox", "devswarm_prompt.parent_summary");

/// `devswarm-child-turn` (UserPromptSubmit).
pub static DEVSWARM_CHILD_TURN: Scripted = Scripted::new("devswarm-child-turn", "devswarm_prompt.child_summary");

/// `cm-worker-role` (SessionStart of a Code Mode worker: its instructions, again after every compaction).
pub static CM_WORKER_ROLE: Scripted = Scripted::new("cm-worker-role", "cm.check_summary");

/// `swarm-guard` (PreToolUse on Agent and Task; the anti fork bomb).
pub static SWARM_GUARD: Scripted = Scripted::new("swarm-guard", "swarm_guard.summary");

/// `git` (PreToolUse on Bash): the git guard.
pub static GIT_GUARD: Scripted = Scripted::new("git", "git.check_summary");

/// `git-audit` (PostToolUse on Bash): the audit pass of the git guard.
pub static GIT_AUDIT: Scripted = Scripted::new("git-audit", "git_audit.summary");

/// `dispatch-tier`.
pub static DISPATCH_TIER: Scripted = Scripted::new("dispatch-tier", "dispatch_tier.summary");

/// `model-routing`.
pub static MODEL_ROUTING: Scripted = Scripted::new("model-routing", "model_routing.summary");

/// `speculation-judge`.
pub static SPECULATION_JUDGE: Scripted = Scripted::new("speculation-judge", "speculation_judge.summary");

/// `speculation-guard`.
pub static SPECULATION_GUARD: Scripted = Scripted::new("speculation-guard", "speculation_guard.summary");

/// `silent-agent-nudge`.
pub static SILENT_AGENT_NUDGE: Scripted = Scripted::new("silent-agent-nudge", "silent_nudge.summary");

/// `task-guard`.
pub static TASK_GUARD: Scripted = Scripted::new("task-guard", "task_guard.summary");

/// `task-pair-guard` (PreToolUse and PostToolUse on Agent and Task, Stop; engine-only; R-pair, GH #589): every task is paired with the named agent working on it.
pub static TASK_PAIR_GUARD: Scripted = Scripted::new("task-pair-guard", "pair_rule.summary");

/// `tasklist-guard`.
pub static TASKLIST_GUARD: Scripted = Scripted::new("tasklist-guard", "tasklist_guard.summary");

/// `stale-agent-stop-note`.
pub static STALE_AGENT_STOP_NOTE: Scripted = Scripted::new("stale-agent-stop-note", "stale_note.summary");

/// `claim-ledger`.
pub static CLAIM_LEDGER: Scripted = Scripted::new("claim-ledger", "claim_ledger.summary");

/// `reply-length-guard` (Stop, Claude and Codex; R-style, GH #488 #489): a long reply the user did not ask for is held (guards.styleRule); counts every reply.
pub static REPLY_LENGTH_GUARD: Scripted = Scripted::new("reply-length-guard", "reply_length.summary");

/// `claim-evidence-guard` (Stop; engine-only; GH #313): a claim needs a tool call of this turn, and pushed is not done.
pub static CLAIM_EVIDENCE_GUARD: Scripted = Scripted::new("claim-evidence-guard", "claim_evidence.summary");

/// `idle-agent-sweep`.
pub static IDLE_AGENT_SWEEP: Scripted = Scripted::new("idle-agent-sweep", "idle_sweep.summary");

/// `auto-handover-pause-nag`.
pub static AUTO_HANDOVER_PAUSE_NAG: Scripted = Scripted::new("auto-handover-pause-nag", "ctxbudget.summary_pause_nag");
/// `auto-rotate`.
pub static AUTO_ROTATE: Scripted = Scripted::new("auto-rotate", "auto_rotate.summary");

/// `compact-advice-guard`.
pub static COMPACT_ADVICE_GUARD: Scripted = Scripted::new("compact-advice-guard", "ctxbudget.summary_compact_advice");

/// `session-end-mcp-reaper`.
pub static SESSION_END_MCP_REAPER: Scripted = Scripted::new("session-end-mcp-reaper", "mcp_reaper.summary");

/// `verify-first-orch` (SessionStart, the Claude hook entry).
pub static VERIFY_FIRST_ORCH: Scripted = Scripted::new("verify-first-orch", "verify_first_orch.summary");

/// `verify-first-orch-codex` (SessionStart, the Codex hook entry).
pub static VERIFY_FIRST_ORCH_CODEX: Scripted = Scripted::new("verify-first-orch-codex", "verify_first_orch.summary_codex");

/// `task-tracker` (UserPromptSubmit).
pub static TASK_TRACKER: Scripted = Scripted::new("task-tracker", "task_tracker.summary");

/// `devswarm-child-gate` (Stop).
pub static DEVSWARM_CHILD_GATE: Scripted = Scripted::new("devswarm-child-gate", "devswarm_gates.child_gate_summary");

/// `devswarm-parent-reply-tracker` (PostToolUse on Bash).
pub static DEVSWARM_PARENT_REPLY_TRACKER: Scripted = Scripted::new("devswarm-parent-reply-tracker", "devswarm_gates.reply_tracker_summary");

/// `devswarm-child-drain` (PostToolUse).
pub static DEVSWARM_CHILD_DRAIN: Scripted = Scripted::new("devswarm-child-drain", "devswarm_gates.child_drain_summary");

/// `tab-open-record` (PostToolUse on Bash; Claude and Codex; engine-only; build #1169): records the terminal tab the main session opens
/// (`terminal create --json`, `agent launch --json`) so that session may close it once idle. Never decides: always allows.
pub static TAB_OPEN_RECORD: Scripted = Scripted::new("tab-open-record", "tab_close.summary");

/// `devswarm-child-role` (SessionStart).
pub static DEVSWARM_CHILD_ROLE: Scripted = Scripted::new("devswarm-child-role", "devswarm_role.child_summary");

/// `devswarm-parent-gate` (Stop).
pub static DEVSWARM_PARENT_GATE: Scripted = Scripted::new("devswarm-parent-gate", "devswarm_role.gate_summary");

/// `devswarm-comms-guard` (PreToolUse on SendMessage).
pub static DEVSWARM_COMMS_GUARD: Scripted = Scripted::new("devswarm-comms-guard", "devswarm_comms.summary");

/// `jev-weekly-scorecard` (SessionStart).
pub static JEV_WEEKLY_SCORECARD: Scripted = Scripted::new("jev-weekly-scorecard", "jev_weekly.summary");

/// `jev-review-reminder` (SessionStart).
pub static JEV_REVIEW_REMINDER: Scripted = Scripted::new("jev-review-reminder", "jev_review.summary");

/// `repair-on-reload` (SessionStart and UserPromptSubmit).
pub static REPAIR_ON_RELOAD: Scripted = Scripted::new("repair-on-reload", "repair_reload.summary");

/// `task-lifecycle-log` (TaskCreated and TaskCompleted).
pub static TASK_LIFECYCLE_LOG: Scripted = Scripted::new("task-lifecycle-log", "task_lifecycle_log.summary");

/// `sibling-sweep` (Stop, SubagentStop; engine-only).
pub static SIBLING_SWEEP: Scripted = Scripted::new("sibling-sweep", "sibling_sweep.summary");

/// `handover-hygiene` (SessionStart; engine-only): the handover brief tree's advisory. The same script serves the
/// `handovers` command and the `handovers` scheduled job.
pub static HANDOVER_HYGIENE: Scripted = Scripted::new("handover-hygiene", "handovers.summary");

/// `merge-side-pick` (PreToolUse and PostToolUse on Bash; advisory only).
pub static MERGE_SIDE_PICK: Scripted = Scripted::new("merge-side-pick", "merge_side_pick.summary");

/// `push-cadence` (PreToolUse on Bash; warns on push churn and PR size, holds a push to a denylisted branch; GH #1297).
pub static PUSH_CADENCE: Scripted = Scripted::new("push-cadence", "push_cadence.summary");

/// `scan-throttle` (PreToolUse on Bash; advisory only).
pub static SCAN_THROTTLE: Scripted = Scripted::new("scan-throttle", "scan_throttle.summary");

/// `merge-gate` (PreToolUse on Bash; opt-in).
pub static MERGE_GATE: Scripted = Scripted::new("merge-gate", "merge_gate.summary");

/// `codex-availability` (SessionStart).
pub static CODEX_AVAILABILITY: Scripted = Scripted::new("codex-availability", "codex_handover.avail_summary");

/// `codex-quota-detect` (PostToolUse on Agent; advisory only).
pub static CODEX_QUOTA_DETECT: Scripted = Scripted::new("codex-quota-detect", "codex_handover.detect_summary");

/// `codex-nudge` (Stop).
pub static CODEX_NUDGE: Scripted = Scripted::new("codex-nudge", "codex_handover.nudge_summary");

/// `ask-guard` (PreToolUse on AskUserQuestion).
pub static ASK_GUARD: Scripted = Scripted::new("ask-guard", "ask_guard.summary");

/// `phase-tracker` (PreToolUse on Agent and Task; records the spawn for the statusline).
pub static PHASE_TRACKER: Scripted = Scripted::new("phase-tracker", "phase_tracker.summary");

/// `failure-root-cause-nudge` (PostToolUseFailure on Bash; advisory only).
pub static FAILURE_ROOT_CAUSE_NUDGE: Scripted = Scripted::new("failure-root-cause-nudge", "failure_nudge.summary");

/// `output-verify-guard` (PostToolUse on Bash; advisory only).
pub static OUTPUT_VERIFY_GUARD: Scripted = Scripted::new("output-verify-guard", "output_verify.summary");

/// `version-alert` (SessionStart).
pub static VERSION_ALERT: Scripted = Scripted::new("version-alert", "session.version_alert_summary");

/// `devswarm-version` (SessionStart).
pub static DEVSWARM_VERSION: Scripted = Scripted::new("devswarm-version", "session.devswarm_summary");

/// `claude-cli-version` (SessionStart).
pub static CLAUDE_CLI_VERSION: Scripted = Scripted::new("claude-cli-version", "session.claude_cli_summary");

/// `repo-self-drift` (SessionStart).
pub static REPO_SELF_DRIFT: Scripted = Scripted::new("repo-self-drift", "session.repo_self_drift_summary");

/// `defect-nudge` (SessionStart).
pub static DEFECT_NUDGE: Scripted = Scripted::new("defect-nudge", "session.defect_nudge_summary");

/// `progress-prune` (SessionStart).
pub static PROGRESS_PRUNE: Scripted = Scripted::new("progress-prune", "session.progress_prune_summary");

/// `emit-dedupe-reset` (SessionStart).
pub static EMIT_DEDUPE_RESET: Scripted = Scripted::new("emit-dedupe-reset", "emit_dedupe.summary");

/// `precompact-snapshot` (PreCompact).
pub static PRECOMPACT_SNAPSHOT: Scripted = Scripted::new("precompact-snapshot", "codex_handover.precompact_summary");

/// `limit-conserve-inject` (UserPromptSubmit).
pub static LIMIT_CONSERVE_INJECT: Scripted = Scripted::new("limit-conserve-inject", "ctxbudget.summary_limit_conserve");

/// `context-pct-writer` (UserPromptSubmit, Stop and PostToolUse; engine-only; GH #1310): keeps the session's context reading current
/// from the hook payloads' transcript when the statusline writer is not running.
pub static CONTEXT_PCT_WRITER: Scripted = Scripted::new("context-pct-writer", "ctxbudget.summary_pct_writer");

/// `fresh-pretool` (PreToolUse; Claude and Codex; engine-only; GH #1356): the mid-turn freshness check (the latch and the context
/// file only, rate-limited) and a child's hard-ceiling block.
pub static FRESH_PRETOOL: Scripted = Scripted::new("fresh-pretool", "ctxbudget.summary_fresh_pretool");

/// `workspace-reuse-guard` (PreToolUse on Bash; Claude and Codex; engine-only; GH #1129): holds a send of new work to a workspace whose task is
/// done and merged (or archived); fails open on any doubt.
pub static WORKSPACE_REUSE_GUARD: Scripted = Scripted::new("workspace-reuse-guard", "workspace_reuse.summary");

/// `chain-of-command-guard` (PreToolUse on Bash and the file-edit tools; Claude and Codex; engine-only; GH #1449): refuses a new workspace for a live lane's own
/// job (naming its lead) and holds the Primary's edits inside a live lane's checkout; fails open on any doubt.
pub static CHAIN_OF_COMMAND_GUARD: Scripted = Scripted::new("chain-of-command-guard", "chain_of_command.summary");

/// `auto-handover` (UserPromptSubmit).
pub static AUTO_HANDOVER: Scripted = Scripted::new("auto-handover", "ctxbudget.summary_auto_handover");

/// `handover-resume` (SessionStart).
pub static HANDOVER_RESUME: Scripted = Scripted::new("handover-resume", "codex_handover.resume_summary");

/// `command` (PreToolUse on Bash): command-guard, the heavy-command gate, the Bash edit parity and the DevSwarm / stash guards. Its
/// script is also the shared command classifier (`classifyBashWork`) that coordinator-work-guard builds on.
pub static COMMAND_GUARD: Scripted = Scripted::new("command", "command.check_summary");

/// `coordinator-work-guard` (PreToolUse and PostToolUse on Bash): the main-thread work window; it classifies with the command script.
pub static COORDINATOR_WORK_GUARD: Scripted = Scripted::new("coordinator-work-guard", "coordinator_work.summary");
/// `procwatch-advisory` (SessionStart, UserPromptSubmit, PreToolUse; engine-only, advisory unless the owner opts into blocking at
/// critical disk space). A script failure defers to its no-op fallback, so a broken script is silence, never a block.
pub static PROCWATCH_ADVISORY: Scripted = Scripted::new("procwatch-advisory", "procwatch.summary");

/// `agent-reminders` (UserPromptSubmit, PostToolUse; engine-only): delivers the agent tracker's queued reminders.
pub static AGENT_REMINDERS: Scripted = Scripted::new("agent-reminders", "agent_tracker.summary");

/// `engine-role-guard` (PreToolUse on Bash; engine-only).
pub static ENGINE_ROLE_GUARD: Scripted = Scripted::new("engine-role-guard", "roles.summary_guard");

/// `broad-kill-guard` (PreToolUse on Bash, every agent; engine-only): blocks pkill, killall, `kill -9 -1` and the pattern kills.
pub static BROAD_KILL_GUARD: Scripted = Scripted::new("broad-kill-guard", "broad_kill.summary");

/// `burn-breaker` (PreToolUse on every tool, subagents only; engine-only): blocks a subagent's calls while its hard burn flag is up (GH #270).
pub static BURN_BREAKER: Scripted = Scripted::new("burn-breaker", "burn.summary");

/// `uncommitted-guard` (PreToolUse on Edit, Write, MultiEdit, NotebookEdit and apply_patch, subagents only; engine-only): warns and then blocks a subagent whose worktree holds too many uncommitted lines (GH #270).
pub static UNCOMMITTED_GUARD: Scripted = Scripted::new("uncommitted-guard", "uncommitted.summary");
/// `queued-wait-guard` (PreToolUse on Bash, subagents only; engine-only; GH #270).
pub static QUEUED_WAIT_GUARD: Scripted = Scripted::new("queued-wait-guard", "queued_wait.summary");

/// `cache-ttl-wait-guard` (PreToolUse on Bash, Monitor and TaskOutput, every agent; engine-only; GH #884): orders a long single wait to be split.
pub static CACHE_TTL_WAIT_GUARD: Scripted = Scripted::new("cache-ttl-wait-guard", "cache_wait.summary");

/// `lane-test-guard` (PreToolUse on Bash, subagents only; engine-only; GH #270).
pub static LANE_TEST_GUARD: Scripted = Scripted::new("lane-test-guard", "lane_test.summary");

/// `tasklist-hygiene` (PostToolUse and PreToolUse on TaskCreate and TaskUpdate; engine-only, Claude only): keeps the session task list small.
pub static TASKLIST_HYGIENE: Scripted = Scripted::new("tasklist-hygiene", "tasklist_hygiene.summary");

/// `afk-mode` (UserPromptSubmit, PostToolUse, Stop; Codex SessionStart, UserPromptSubmit, PostToolUse; engine-only; GH #425): AFK mode.
pub static AFK_MODE: Scripted = Scripted::new("afk-mode", "afk.summary");

/// `switch-notice` (run by the dispatcher on UserPromptSubmit and PreToolUse, not a hook row; engine-only): the up-front line about the session-wide switches.
pub static SWITCH_NOTICE: Scripted = Scripted::new("switch-notice", "upfront.summary");

/// `wide-search-guard` (PreToolUse on Bash, every agent; engine-only; GH #174): blocks a whole-disk search rooted at /, ~, /Users or /Volumes.
pub static WIDE_SEARCH_GUARD: Scripted = Scripted::new("wide-search-guard", "wide_search.summary");

/// `advisor-guard` (PreToolUse Write/Edit/MultiEdit/ExitPlanMode, PostToolUseFailure Bash; engine-only; GH #404).
pub static ADVISOR_GUARD: Scripted = Scripted::new("advisor-guard", "advisor.summary");

/// `engine-role-note` (SessionStart and SubagentStart; engine-only).
pub static ENGINE_ROLE_NOTE: Scripted = Scripted::new("engine-role-note", "roles.summary_note");

/// `gh-rt-advisory` (UserPromptSubmit; engine-only): tells a session about GitHub edges (CI red or green, PR merged, changes requested).
pub static GH_RT_ADVISORY: Scripted = Scripted::new("gh-rt-advisory", "github_rt.advisory_summary");

/// `rule-digest` (SessionStart): the essential rules in the session context.
pub static RULE_DIGEST: Scripted = Scripted::new("rule-digest", "guard_rules.summary");

/// `session-banner` (SessionStart): one user-visible line.
pub static SESSION_BANNER: Scripted = Scripted::new("session-banner", "guard_rules.summary_banner");

/// `session-summary` (SessionEnd): one user-visible line.
pub static SESSION_SUMMARY: Scripted = Scripted::new("session-summary", "guard_rules.summary_session");
