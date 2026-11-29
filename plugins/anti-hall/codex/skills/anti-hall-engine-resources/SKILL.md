---
name: anti-hall-engine-resources
description: "Use when you need the engine daemon status, metrics, impact, telemetry, a backup or restore, a scheduled job, or context and usage limits."
---

# Resources and state

Daemon status, metrics, backups, schedules and limits.

## Verbs

| Verb | What it does | Roles |
|---|---|---|
| `ah-engine backup` | `[--to <dir>]` Make a consistent online snapshot of hot.db and archive.db with SQLite's backup API, scrubbed of... | main, codex |
| `ah-engine capacity-hashes` | `[<path>...] [--json]` Read-only: print the current sha256 of each file on the capacity-hold trusted-scripts list... | main, codex, workspace, subagent |
| `ah-engine coordinator-work-baseline` | `<transcript.jsonl> [--from-line <n>] [--cwd <dir>] [--json]` Replay a session transcript's main-thread Bash calls through the coordinator-work classifier and... | main, codex, workspace, subagent |
| `ah-engine ctl` | `<ping\|reload\|stop\|status\|profile on [sample\|full] [--for <dur>]\|profile off\|profile status>` Send a control verb (with its arguments) to the daemon: ping, reload, stop, status, or profile... | main, codex |
| `ah-engine diag` | `<cpu\|mem\|threads\|hooks\|mesh\|jev\|fs\|locks\|trace>` Read-only diagnostic reports over state the engine already keeps: cpu, mem, threads, hooks,... | main, codex, workspace, subagent |
| `ah-engine dispatch-report` | `[--json]` Read-only effectiveness metrics: the parallel-dispatch demand shown, followed and ignored with... | main, codex, workspace, subagent |
| `ah-engine fallback` | `<node\|off\|status>` The manual fallback switch of the Node backup (stage 2): `node` makes the launcher run the... | main, codex, workspace, subagent |
| `ah-engine impact` | `[--kind <kind>] [--project <hash>] [--window <7d>]` Show everything the engine affected: blocks by reason, warnings, context injected, fallbacks,... | main, codex, workspace, subagent |
| `ah-engine maintain` | `` Size control (D26): move consumed messages, expired key values and old impact events from hot.db... | main, codex |
| `ah-engine metrics` | `[--check <name>] [--rollup <resolution> [--since <s>]]` Show the engine's metrics: counters, gauges and latency percentiles, optionally for one check;... | main, codex, workspace, subagent |
| `ah-engine query` | `[<source>] [--limit <n>] [--offset <n>] [--where <field=value,...>] [--since <7d>] [--window <7d>] [--schema]` Read-only, paginated query over the existing stores: `query <source> [--limit N] [--offset N]... | main, codex, workspace, subagent |
| `ah-engine reset` | `` Clear the client breaker, the crash-loop stop and the failure record | main, codex |
| `ah-engine restore` | `<snapshot-dir>` Restore a snapshot directory: first keep the current state as an unscrubbed pre-restore snapshot... | main, codex |
| `ah-engine schedule` | `<list\|run <job>\|history> [--job <name>] [--limit <n>]` The scheduler (D33): `list` the jobs with their next run and last result, `run <job>` now (waits... | main, codex, workspace, subagent (owner args: run) |
| `ah-engine serve` | `` Run the resident daemon in the foreground (the client starts it detached when needed) | main, codex, workspace, subagent |
| `ah-engine shadow-compare` | `[--days N] [--check ID] [--event NAME] [--daily]` Report how the engine and the original Node hooks agree (the Node backup, stage 1): pairs the... | main, codex, workspace, subagent |
| `ah-engine shadow-run` | `<job file>` Internal: the detached half of the Node shadow | main, codex, workspace, subagent |
| `ah-engine status` | `[--memory] [--threads] [--migration]` Show the daemon's state: version, uptime, memory, counters, breaker and crash-loop state, rules,... | main, codex, workspace, subagent |
| `ah-engine stop` | `` Ask the daemon to drain and exit | main, codex |
| `ah-engine telemetry` | `[summary\|events\|rollup\|actions [feature]] [--window <7d>] [--kind <k>] [--limit <n>] [--mistake <feature> <action> <target> <kind>]` Telemetry (D78): `summary` (invocations, outcomes, latency and injected bytes per hook and... | main, codex, workspace, subagent (owner args: rollup) |
| `ah-engine version` | `` Print the version this build reports | main, codex, workspace, subagent |
| `ah-engine web` | `[open\|status] [--no-open] [--json]` The Command Center web dashboard (GH #266): `open` (default) starts the local server when it is... | main, codex |
| `ah-engine mcp-reaper` | `run [--dry-run]` The standalone MCP orphan reaper as an engine command: `run` makes one sweep (the scheduled job... | main, codex |
| `ah-engine units` | `<status\|install\|heal\|uninstall> [--dry-run] [--bin <path>]` The engine's service units: `status` lists the engine unit and the units the Node installers... | main, codex, workspace, subagent (owner args: install, heal, uninstall) |
| `ah-engine codex-activate` | `` Write the advisory Codex activation marker ~/.anti-hall/codex-activated.json ({activatedAt,... | main, codex |
| `ah-engine codex-limit-status` | `` Print whether limit conservation is active, as JSON (active, reason, weekly, fiveHour,... | main, codex, workspace, subagent |

## Guards

- `scan-throttle`: Advisory: recommends the background-throttled form of a user-configured heavy scan command
- `emit-dedupe-reset`: SessionStart: marks a context loss in the session's emit-dedupe state so the next...
- `limit-conserve-inject`: UserPromptSubmit: injects the limit-conservation directive while conservation is on or a usage...
- `session-end-mcp-reaper`: SessionEnd sweep of orphaned MCP server processes (parent PID 1, MCP command signature, old...

## Switches

- `guards.scanThrottle` = true: scan-throttle (PreToolUse Bash): advise running heavy repo-wide scans at background priority...
- `guards.injectionRepeatMinS` = 7200: Wall-clock floor (seconds) of the keepalive while guards.keepaliveCountsScheduled is off: an...
- `context.dedupeWindowMin` = 20: Fallback per-session suppression window (minutes) for repeated UserPromptSubmit injection blocks...
- `guards.emitDedupe` = true: Deduplicate repeated hook-emit output
- `guards.injectionRepeatEvery` = 10: Turns between full re-injections of a static UserPromptSubmit reminder block (VERIFY-FIRST, the...
- `limitConserve.accountCheck` = true: Guard against stale usage-cache readings after an account switch
- `limitConserve.mode` = "auto": Force conservation mode on/off, or auto-detect from the OMC usage cache
- `limitConserve.threshold` = 85: Usage percent that triggers conservation mode
- `context.injectGateCommsEvery` = 30: Turns between keepalives of the unchanged comms-override line
- `context.injectGateLimitEvery` = 10: Turns between keepalives of an unchanged limit-conservation directive
- `context.injectGateSwarmEvery` = 20: Turns between repeats of an unchanged shared-tree advisory
- `context.injectGateTaskEvery` = 10: Turns between short task-tracker reminders and unchanged freshness notes
- `context.injectGateComms` = true: Token cut 3: the DevSwarm comms-override line and the workspace-title instruction are injected...
- `context.injectGateLimit` = true: Token cut 1: the limit-conservation directive is injected when the usage band or reset window...
- `context.injectGate` = true: Token cuts, master switch (engine dispatcher): the hooks that re-send the same context every...
- `context.injectGateSwarm` = true: Token cut 4: swarm-guard's shared-tree advisory is injected when new or changed, and again only...
- `context.injectGateTask` = true: Token cut 2: task-tracker's long directive always passes; its short reminder passes every...
- `context.stopContinuationLimit` = 3: Most continuations the Stop channel itself may cause in one chain (its additionalContext...
- `context.stopTotalContinuationLimit` = 8: Most Stop continuations of both shapes together (the channel's own and hard-block feedback) in...
- `context.stopAdditionalContext` = false: Stop channel (GH #540): a check's model-facing Stop note is sent as Stop additionalContext (a...
- `context.injectGateNoSpill` = false: Drop lowest-priority SessionStart/UserPromptSubmit context over a per-event budget instead of...
- `context.injectGateNoticeTurns` = false: Token cut 5: on a UserPromptSubmit that is a harness notice (a task notification, the mesh inbox...
- `guards.reaperExclude` = "": Excludes matching processes from the MCP reaper
- `maintenance.mcpReaperJob` = "auto": The switch of the reaper job, maintenance.mcpReaperJob: off never runs it; on always runs it;...
- `guards.reaperMatch` = "": Extra process-name pattern for the MCP session-end reaper
- `maintenance.sessionEndReaper` = true: session-end-mcp-reaper (SessionEnd): kill orphaned MCP-server processes this session left behind
- `diagnostics.engineCurrencyCheckout` = "": The git checkout the engine currency job compares against (a local path; empty = the job does...
- `diagnostics.engineCurrency` = true: Engine currency (default on; the kill switch): a scheduled job compares the running engine's...
- `limitConserve.usageSource` = "auto": Where usage readings come from: omc-cache (the OMC usage cache), statusline (the host rate...

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
