---
name: anti-hall-engine-guards
description: "Use when an anti-hall guard blocked, warned or injected something, or you need to know which guard covers a rule."
---

# Guards

What the guards check and how to read a block.

## Verbs

| Verb | What it does | Roles |
|---|---|---|
| `ah-engine check` | `<name>` Run one built-in check in-process on a hook payload from stdin, the way the hook path runs it... | main, codex, workspace, subagent |
| `ah-engine gen-hooks` | `--host claude\|codex [--kind hooks\|registry\|list\|map]` Print a file generated from the dispatch table (D87): the thin hooks.json (one trigger per... | main, codex, workspace, subagent |
| `ah-engine hook` | `[--fallback <hook.js>] \| --event <Event> [--tool <Tool>] [--host claude\|codex] [--fallback-map <file>]` The hook client: read one hook payload from stdin, ask the daemon, print the answer; falls back... | main, codex, workspace, subagent |

## Guards

- `ship-it-guard`: Require plans for hard-risk edits
- `command`: Delegate heavy commands and shell writes
- `inbox-read-guard`: Require bounded DevSwarm inbox reads
- `context-pct-writer`: UserPromptSubmit, Stop, PostToolUse: writes the session context reading from the transcript's...
- `fresh-pretool`: PreToolUse (Claude and Codex): the mid-turn freshness check (GH #1356)
- `cm-worker-role`: SessionStart: gives a Code Mode worker its instructions

## Switches

- `guards.allowSubagentMailbox` = false: One-off allow for the subagent-mailbox command pattern
- `guards.editGuardAllow` = "": Extra allowed file globs for edit-guard (comma/colon separated)
- `guards.commandNameSegment` = true: Name the heavy segment in command blocks
- `guards.allowBackgroundScratchScripts` = true: command-guard background scratch scripts, in the MAIN THREAD ONLY
- `guards.allowGcloudReads` = true: command-guard narrow read-only Google Cloud access, in the MAIN THREAD ONLY
- `guards.allowPlainPush` = true: command-guard "allow plain push": in the MAIN THREAD ONLY
- `guards.allowReadOnlyVerify` = true: command-guard "narrow allow"
- `guards.allowReadOnlyVerifyScripts` = true: command-guard read-only verify, script form
- `guards.bashEditParity` = true: command-guard applies edit-guard's verdict to Bash writes (sed -i, perl -i, tee, cp, mv, >/>>...
- `guards.projectCommandAllow` = true: command-guard per-project allowlist: a repo may declare its own sanctioned exact commands (e.g
- `guards.projectEditAllow` = true: edit-guard per-project doc-edit allowlist: a repo may list repo-relative globs in...
- `guards.stashGuard` = false: Arm the git-stash guard in command-guard: block mutating `git stash` (also armed per-repo via...
- `guards.commandResolveWrapperScripts` = true: command-guard: judge `sh|bash <script>` by the body of the script (read up to...
- `safety.commandGuard` = true: command-guard core: make the coordinator delegate heavy commands (build/test/deploy/push)
- `safety.editGuard` = true: edit-guard core: make the coordinator delegate file edits outside its own plan/state/handover files
- `guards.cheapReaders` = true: AH-reader, AH-verifier and Explore run on the cheapest Claude model whatever the start names; an...
- `guards.modelRoutingDeployFloor` = "sonnet": model-routing-guard floor for deploy/migration/rollback/production/secret/credential-shaped...
- `guards.exploreHintExec` = true: No Explore hint for a brief that writes a file or runs a command
- `guards.exploreHintSkip` = true: No Explore hint for a review seat or a brief that runs tests
- `guards.modelRouting` = "strict": model-routing-guard (PreToolUse Agent/Task): strict blocks a mis-tiered spawn, advisory only...
- `guards.seatFloor` = true: Model floors of an agent start, with or without an advisor: AH-reviewer, AH-critic and...
- `guards.externalWork` = "enforce": Orca leads only
- `context.externalJobs` = "enforce": Record external jobs for resume
- `guards.externalWorkWarnProject` = "": Absolute checkout root where externalWork enforce becomes warn
- `guards.allowAnthropicEnvKey` = false: SAFETY, home-settings only (no env / project override)
- `guards.stallProgressPr` = true: stalled-delivery orders (GH #1297): PR progress is opened, review activity, merged or closed
- `guards.stallProgressTasks` = true: stalled-delivery orders (GH #1297): a task the workspace completed is progress
- `guards.allowNestedSpawns` = false: Let a subagent or teammate start agents of its own
- `guards.maxConcurrentAgents` = 6: Most agents (background included) a coordinator may have running at once; a spawn over it is...
- `guards.spawnCeiling` = true: swarm-guard (PreToolUse Agent/Task): block an agent spawn when the session has too many agents...
- `guards.usageAwareDispatch` = true: swarm-guard (PreToolUse Agent/Task): read the 5-hour and weekly usage
- `guards.weeklyStopPct` = 90: The weekly usage stop (swarm-guard, PreToolUse Agent/Task/Workflow and workspace creation): at...
- `guards.doneOwnOnly` = true: Completed-task orders and the prune block cover own tasks only
- `guards.priorityTagBlockMax` = 2: Most priority-tag Stop blocks per session for one set of bad tags; after that the Stop passes
- `guards.priorityTagCheck` = true: task-guard (Stop): block, capped, when an open task subject carries a bracketed priority tag...
- `guards.pruneStopBlockMax` = 2: Most prune Stop blocks per session for one completed-task count; after that the Stop passes
- `guards.pruneStopBlock` = true: task-guard (Stop): block, capped, when the prune-completed-tasks advisory was shown and the...
- `guards.pruneCompletedTasksAfter` = 3: TOKEN SAVINGS (0.117.0): once completed/cancelled tasks in the list exceed this count,...
- `guards.inlineRule` = false: R-inline (command-guard, coordinator-work-guard): while spawning is stopped, the Bash...
- `guards.ownerApprovalPass` = false: Owner-approval pass-through (command-guard): a main-thread block of `gh pr merge` or a script...
- `context.ownerForceOrcaDb` = true: Owner force under Orca: only a prompt a person typed is consent
- `context.ownerForce` = true: Owner force: an engine call refused by a role gate runs once with --owner-force when the owner...
- `guards.leadWork` = "enforce": A proven lead in an Orca chat (Primary or lane lead) hands reading, queries, checks, edits,...
- `guards.broadKill` = true: broad-kill-guard (PreToolUse Bash, every agent incl
- `guards.uncommittedWork` = true: uncommitted-guard (GH #270; PreToolUse on Edit, Write, MultiEdit, NotebookEdit, apply_patch;...
- `guards.uncommittedTaskNudge` = true: task-completion commit nudge (GH #1297; PostToolUse on TaskUpdate; subagents only)
- `maintenance.codexDeadHookCleanup` = true: doctor: report a project's dead Node-era Codex hooks
- `statusline.devswarm.enabled` = true: Show the DevSwarm statusline segment
- `statusline.devswarm.format` = "ws {parts}": The segment text
- `statusline.devswarm.max_chars` = 40: The segment is cut to this many characters (an ellipsis marks the cut)
- `statusline.devswarm.stale_ms` = 180000: Data older than this shows as `?`, not a guess
- `guards.editGuardCapEdit` = true: edit-guard near the usage cap: from usage percent edit_guard.cap_edit_pct (guards_l12.toml,...
- `devswarm.inlineWorkNudge` = true: Advisory, DevSwarm PRIMARY only: once per session, when pending actionable tasks exist, the...
- `devswarm.inlineWorkNudgeThreshold` = 5: Main-thread Edit/Write/NotebookEdit calls a Primary may make before devswarm.inlineWorkNudge...
- `guards.commandDeployScriptsAsWritten` = true: command-guard: a deploy script is judged as written, not by its body
- `guards.handoverRedirect` = true: edit-guard: a NEW handover written outside .anti-hall/handovers/** is blocked for every agent
- `guards.delegateStandDown` = true: While agent spawning is stopped (the spawn-usage hard stop) the delegate-only guards...
- `guards.agentSpawnAvailable` = "auto": Agent spawn capability override for Claude and Codex: auto uses advertised tools and host...
- `guards.pairPostAuthoritativeTasks` = true: PostToolUse owner checks read the named task list first
- `guards.diskToolAdvisoryOnChangeRepeatS` = 21600: Reminder cooldown in seconds for unchanged disk advisory text...
- `guards.orchestrationOncePerSessionRepeatS` = 0: Reminder cooldown in seconds for unchanged orchestration advisory text...
- `guards.pairAdvisoryOnChangeRepeatS` = 7200: Reminder cooldown in seconds for unchanged pair advisory text...
- `guards.subagentProtocolOnChangeRepeatS` = 0: Reminder cooldown in seconds for unchanged subagent advisory text...
- `guards.usageAdvisoryOnChangeRepeatS` = 7200: Reminder cooldown in seconds for unchanged usage advisory text...
- `guards.diskToolAdvisoryOnChange` = true: Suppress unchanged disk advisory text; off restores the source behavior
- `guards.orchestrationOncePerSession` = true: Suppress unchanged orchestration advisory text; off restores the source behavior
- `guards.pairAdvisoryOnChange` = true: Suppress unchanged pair advisory text; off restores the source behavior
- `guards.subagentProtocolOnChange` = true: Suppress unchanged subagent advisory text; off restores the source behavior
- `guards.usageAdvisoryOnChange` = true: Suppress unchanged usage advisory text; off restores the source behavior
- `guards.usageAdvisoryBucketPct` = 5: Width of the usage advisory bucket, in percent
- `cm.permissionMode` = "auto": The --permission-mode new Code Mode workers start with

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
