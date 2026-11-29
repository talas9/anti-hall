---
name: anti-hall-engine-processes
description: "Use when a warning names an orphaned process, a stuck agent, heavy CPU or memory use or low disk space, or you need to tune or switch off the process, resource or disk watch."
---

# Process, resource and disk watch

Leftover processes, runaway CPU or memory and low disk space.

## Verbs

| Verb | What it does | Roles |
|---|---|---|
| `ah-engine proc` | `<list\|status\|stop\|restart> [<pid>] [--confirmed] [--json]` Dashboard process actions by pid, audited: `list` shows the engine family's records (the wake... | main, codex, workspace, subagent |

## Guards

- `broad-kill-guard`: Block broad or unscoped process kills
- `queued-wait-guard`: Block background builds and busy polling
- `lane-test-guard`: Keep subagent tests within their lane
- `wide-search-guard`: Keep searches scoped to a project
- `procwatch-advisory`: SessionStart, UserPromptSubmit and PreToolUse advisory: leftover processes of ended Claude...
- `burn-breaker`: Hold wasteful subagents at the hard burn limit
- `uncommitted-guard`: Warn on large uncommitted subagent edits

## Switches

- `guards.laneTestGuard` = true: lane-test-guard (PreToolUse Bash, subagents only, Claude and Codex; engine-only): block...
- `guards.allowTestSuites` = false: Let subagents run suite-scale test commands: lane-test-guard stands aside while this is true
- `guards.laneTestLockBoundOnly` = true: lane-test-guard: block a suite-scale test command only when its runner queues behind a shared...
- `guards.testPolicy` = "targeted": Test policy for agents (lane-test-guard, PreToolUse Bash, Claude and Codex): none blocks EVERY...
- `guards.testPolicyMainThread` = false: Apply guards.testPolicy = none to the main session too, not only to subagents
- `guards.queuedWaitGuard` = true: queued-wait-guard (PreToolUse Bash, subagents only, Claude and Codex; engine-only): block a...
- `guards.allowWideSearch` = false: Let every agent (subagents and the main thread) run whole-disk searches: wide-search-guard...
- `guards.wideSearchDepthBound` = true: wide-search-guard: allow a search under a whole-disk root (/, ~, /Users, ...) that carries a...
- `procwatch.brokerLeakMode` = "report": Mode of the leaked Codex broker tree check: off | report | kill
- `procwatch.buildDaemonMode` = "report": build_daemon class of the process watch: build tool daemons
- `procwatch.devServerMode` = "report": dev_server class of the process watch: dev servers and watchers an agent started
- `procwatch.mcpServerMode` = "report": mcp_server class of the process watch: MCP servers of ended sessions (the SessionEnd reaper,...
- `procwatch.otherMode` = "report": other (catch-all) class of the process watch: any other process a Claude session started and...
- `procwatch.shellTaskMode` = "report": shell_task class of the process watch: background shell commands of ended sessions
- `procwatch.testRunnerMode` = "report": test_runner class of the process watch: test runners and their children
- `procwatch.stuckMinutes` = 20: Minutes without output after which a background agent of this session is named in a stuck-agent...
- `procwatch.enabled` = true: procwatch (scheduled sweep + SessionStart/UserPromptSubmit/PreToolUse advisory): look for...
- `resourceWatch.cooldownSeconds` = 900: Least seconds before the same process (or system warning) is named again
- `resourceWatch.cpuPercent` = 90: Per-core CPU percent (100 = one core busy; a multi-threaded process can exceed it) every sample...
- `resourceWatch.cpuWindowSeconds` = 120: Seconds the CPU reading must hold
- `resourceWatch.freeRamOkPercent` = 20: Free RAM percent at or above which swap in use is not an alarm; 0 = swap alone decides
- `resourceWatch.macPressureLevel` = 2: macOS memory pressure level (2 warn, 4 critical) that triggers a warning; 0 = off
- `resourceWatch.memoryMb` = 4096: Memory in MB (resident set on Linux, physical footprint on macOS) at which a process of a live...
- `resourceWatch.pressurePercent` = 25: Linux memory pressure (PSI some avg10, percent) that triggers a warning; 0 = off
- `resourceWatch.renice` = false: Opt-in: lower the priority (nice 10) of a process the watch warned about, once
- `resourceWatch.enabled` = true: resource-watch: sample the processes under live Claude sessions each sweep and warn the session...
- `resourceWatch.swapMb` = 8192: System swap in use, MB, that triggers a warning; 0 = off
- `diskWatch.blockAtCritical` = false: Opt-in: at the critical level, block heavy commands (builds, clones, worktree add) instead of...
- `diskWatch.cooldownSeconds` = 1800: Least seconds before the same level is warned about again (a worse level always is)
- `diskWatch.criticalGb` = 5: Critical below this many GB free (0 = not used)
- `diskWatch.criticalPercent` = 3: Critical below this percent free (0 = not used)
- `diskWatch.quietSeconds` = 3600: Quiet window (seconds) after a low-disk-space warning was shown: no warning again inside it...
- `diskWatch.repeatDropGb` = 5: Free space (GB) a low volume must lose since its last warning for the same level to warn again
- `diskWatch.repeatSeconds` = 21600: Reminder floor (seconds): an unchanged low-space warning is shown again after this long; 0 =...
- `diskWatch.enabled` = true: disk-watch: warn (SessionStart/UserPromptSubmit) when the project, HOME or temp volume is below...
- `diskWatch.repeatOnChangeOnly` = true: TOKEN SAVINGS: show the low-disk-space warning again only when a volume's level changed, its...
- `diskWatch.warnGb` = 20: Warn below this many GB free (0 = not used)
- `diskWatch.warnPercent` = 10: Warn below this percent free (0 = not used)

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
