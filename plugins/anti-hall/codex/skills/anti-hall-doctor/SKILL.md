---
name: anti-hall-doctor
description: Check anti-hall in Codex, including installed hooks and runtime posture. Use for "is anti-hall active" or "why did a guard not fire".
---

# anti-hall doctor for Codex

## When to use

Check anti-hall's Codex installation and runtime posture. Use when the user asks whether anti-hall is active in Codex, whether hooks are installed, or why a guard did or did not fire.

## Resolve the plugin root

Codex does not expand `${PLUGIN_ROOT}` inside a skill's own instructions — that
variable is only set for plugin-bundled hook commands (see
`docs/KB-codex-platform-hooks-plugins.md` in the anti-hall source repository). Codex does show you this skill's own
file path when it selects the skill ("Codex starts with each skill's name,
description, and file path" — official Codex Skills doc). Resolve the plugin
root from that path before running anything below:

```bash
# SKILL_FILE = the absolute path Codex showed you for this SKILL.md.
ANTI_HALL_ROOT="$(cd "$(dirname "$SKILL_FILE")/../../.." && pwd)"
test -d "$ANTI_HALL_ROOT/.codex-plugin" || { echo "anti-hall plugin root not found relative to $SKILL_FILE — aborting" >&2; exit 1; }
```

Run the existing doctor first. `ah-engine doctor` is the SHARED engine verb (Codex wires the same
hooks via `ah-engine install-codex`), so its read-only default and opt-in repair mode apply
identically here:

```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" doctor           # diagnose only (default, read-only — no repair pass)
"$HOME/.anti-hall/ah-engine/bin/ah-engine" doctor --repair  # diagnose + apply the safe repairs (alias --fix)
"$HOME/.anti-hall/ah-engine/bin/ah-engine" doctor --dry-run # print what --repair would fix; writes nothing
"$HOME/.anti-hall/ah-engine/bin/ah-engine" doctor --check   # read-only — the CI/scripting path
```

Doctor also warns (report-only, nothing moved) about handover files tracked by git or
outside `.anti-hall/handovers/<date>/<session_id>/`, each with its canonical destination.

Repair flags (mirror the Claude `doctor` skill): plain doctor is read-only; `--repair` /
`--fix` apply; `--dry-run` shows would-fix and writes nothing; `--check` is read-only;
`--quiet` is the one-line verdict. When the user asks to repair/fix anti-hall, pass
`--repair`. `--repair`/`--fix` are owner-level: the main session runs them, when the owner asked
for a repair. The all-store DevSwarm migrations come from ONE registry
(`migrations`) shared with `update` and the supervisor and are stamped
done per plugin version (`~/.anti-hall/update-sweep-state.json`), so a repeat `--repair`
skips them with one marker read; deletion-class repairs (`--repair-resurrected`) are never
in that set. `--prune-cache` (opt-in, never automatic) lists old plugin cache version dirs
and their size; `--prune-cache --confirmed` removes them (keeps the newest 3, the registered
install, live-process and running versions, anything unparseable; setting
`updates.allowCachePrune`). Every run also scans each anti-hall launchd/systemd unit file and REPORTS
(never unloads or moves) one whose `WorkingDirectory` is under a temp root or gone, or whose
script is gone, with the bootout + quarantine commands. Two classes: **AUTO-SAFE** (state migrations;
idempotent supervisor relaunch; **Codex hook refresh when a
`.codex/config.toml` exists but the hooks are unwired** — it never creates a new `.codex`)
and **GATED** daemon fixes (ingest install / wrong-path rebind / stale-script / supervisor
first-install / `reconcile`, v0.58.1 — drains every stranded per-worktree native
hivecontrol queue into the shared store, previously a MANUAL-only verb) applied only when
`isDevswarmActive(env)` AND `resolveWorktree(cwd)` is a git worktree — otherwise doctor
reports the exact manual command (`~/.anti-hall/ah-engine/bin/ah-engine mesh reconcile` for the reconcile
case). The **DevSwarm gate is effectively always closed for gpt-5.x Codex/OMX sessions**
(the `DEVSWARM_*` env vars are set only for the `claude` child sessions hivecontrol
spawns), so on Codex the daemon fixes report the manual command rather than acting —
matching the liveness supervisor's Claude-only status. Windows is not supported.

`ah-engine doctor` also carries the same DevSwarm **RUNTIME health checks** as the Claude side
(same shared engine verb): store/journal health across
every PER-PROJECT store `store/<hash>/` (sqlite `quick_check` via an isolated
`--no-warnings` read-only probe, journal torn-line scan, store↔summary parity),
data staleness (gated on the daemon RUNNING + unread backlog —
never flags an idle system), daemons RUNNING vs merely installed (report-only, never
restarts) — **including (v0.66) the "alive but ingesting nothing" case**: a daemon can be
RUNNING (fresh heartbeat, live-pid lock) while every `hivecontrol workspace monitor` spawn
still FAILS; the heartbeat carries the monitor outcome
(`consecutiveMonitorFailures`/`lastMonitorOkMs`/`lastMonitorErrorCode`), and doctor reports
this as its own FAILURE (not "healthy") once 3+ consecutive failures are recorded or no
monitor poll has succeeded for longer than `devswarm.monitorNoOkFailMin` (default 10 min;
since the daemon's start when it never succeeded — inside that window a fresh daemon reports
"starting up", not failing) — a heartbeat missing these fields (older daemon build) is
UNKNOWN, never a fault. **The repair action depends on which kind of fault it is**
(`isMonitorConfigFault()`): a permanent config fault (e.g. ENOENT/EACCES/ENOTDIR — the
binary itself cannot be resolved) is repaired by reinstalling; a slow or timing-out
`hivecontrol` (ETIMEDOUT, or any failure with no resolvable spawn code —
`lastMonitorErrorCode` stays null) is reported as its own plain-language status
(`monitorSlowReason()`) and is NEVER reinstalled or restarted — the daemon process is alive
and its heartbeat is fresh, so reinstalling would only interrupt it without making
`hivecontrol` respond any faster. The same shared predicate
(`doctor-repair`'s exported `monitorFaultFor()`) also drives the in-session
hot-path banner on the Claude side (`ingest-health`'s `daemonHealth()`
returns `status:'failed'`, distinct from `'healthy'`/`'stale'`; the banner shows once per fault episode, tells a timeout to check or restart the DevSwarm app, and keeps the doctor call to action for config faults only) — and a no-other-consumer
scan for a stray `hivecontrol workspace monitor` process (report-only, never kills). Since
the DevSwarm gate is effectively always closed on Codex sessions, these checks are
effectively always silent there too (correct — DevSwarm liveness is a Claude-child-session
concern). Separately, an **unconditional**
foreign skill/hook conflict scan runs regardless of DevSwarm state, cross-referencing
other enabled plugins' `hooks.json`/skills against anti-hall's own; only plugin name +
event + matcher + hook basename are ever reported (never full command strings or file
contents).

Dead project hooks: with current global Codex hooks, a project's Node-era anti-hall entries are reported for removal; `doctor --repair` run from the project root removes those whose script is gone for good (the old file is kept beside it; a symbolic link is never edited). `maintenance.codexDeadHookCleanup` turns it off.

Then verify Codex-specific surfaces:

```bash
codex features list
test -f .codex/hooks.json && sed -n '1,220p' .codex/hooks.json
test -f ~/.codex/config.toml && grep -n "hooks\\|codex_hooks" ~/.codex/config.toml
```

Interpretation:

- `SessionStart`, `UserPromptSubmit`, `PreToolUse`, and `Stop` anti-hall entries in `.codex/hooks.json` mean the Codex hook subset is installed.
- `[features].hooks = true` in Codex config means the current Codex runtime should load hooks.
- `edit-guard`, `api-guard` and `ship-it-guard` run on Codex `apply_patch` edits only (Codex 0.134+); writes made through the shell never reach them, so a missing block on a shell write is expected.
- Missing subagent lifecycle hooks are expected; Codex has no direct `SubagentStart` / `TaskCreated` / `TaskCompleted` equivalents.

If hooks are missing, install them:

```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" install-codex
```

For global install:

```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" install-codex --global
```
