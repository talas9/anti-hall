# anti-hall for Codex

This directory contains the Codex-native port layer. It does not modify the
Claude Code plugin files.

Install project-local Codex hooks:

```bash
~/.anti-hall/ah-engine/bin/ah-engine install-codex
```

Install global Codex hooks:

```bash
~/.anti-hall/ah-engine/bin/ah-engine install-codex --global
```

Dry-run:

```bash
~/.anti-hall/ah-engine/bin/ah-engine install-codex --dry-run
```

### Orca chats

With trusted hooks, the engine measures context from the last request and the rollout’s own window. The handover point leaves room below `model_auto_compact_token_limit`. Follow the `anti-hall-handover` order, stop helpers, run the displayed done command and end the turn. Orca clears the idle chat and resumes the lead on a new thread.

Launch workers without `ORCA_AGENT_SESSION_ID`. An inherited id would send mail as the parent. A worker should return its result to the lead. Terminal sessions, helpers and `codex exec` cannot request a chat clear.

### Enable Jev

<!-- jev-recommend:start -->
> **Recommended: enable Jev, the optional classifier, for more accurate guards.**
>
> It gives guards such as the speculation check a model's second opinion on top of pattern matching, and it can only add blocks, never remove one. **Costs:** optional and off by default; needs your own Vercel AI Gateway or TypeSafe API key; sends the text a guard judges to the provider you choose; uses provider credits. Details: [PRIVACY.md](https://github.com/talas9/anti-hall/blob/main/PRIVACY.md).
>
> Enable: say "activate jev" (runs the `anti-hall-jev` skill). Codex has no plugin options, so the key file is read only after you opt in with `jev.allowLegacyKeyRead`; the skill walks you through it. The full text and the measured result are in the Jev page of the documentation (linked at the end of this file).
<!-- jev-recommend:end -->

anti-hall writes per-project session notes under `.anti-hall/`. Add `.anti-hall/` to your project's `.gitignore` so a `git add .` can't commit them (or run `doctor --repair`, which appends it to the untracked `.git/info/exclude`). Doctor warns while it is not ignored.

**Supported systems:** macOS on Apple silicon. Linux (including WSL), Apple Intel Macs and native Windows are coming soon: not currently supported or tested.

## Checking hook delivery in Orca

If a Codex chat receives no session instructions, review the current anti-hall commands in Codex `/hooks` and reopen the chat after review. Codex skips new or changed definitions until the owner trusts them. A count of saved approvals or a Stop completion from another client cannot establish that these commands ran. Check the source file, event, group, handler and current hash in `hooks/list`. See the [Codex hook contract](https://learn.chatgpt.com/docs/hooks).

## How the hooks run (the engine)

Same as on Claude Code: `codex/hooks/hooks.json` holds one thin trigger per Codex event,
`~/.anti-hall/ah-engine/bin/ah-hook <Event> --host codex`, for all ten events. The thin client hands the event to the
`ah-engine` binary (`~/.anti-hall/ah-engine/bin/ah-engine`); both are installed by the plugin's one shell file,
`hooks/install.sh`, and checked against the sha256 pinned in `ah-engine.lock`. No Node runs on a hook path. With no engine,
the hook lets the call through and prints one notice per session. When an installed engine cannot decide a guard event, `dispatch.failure_mode` applies: a spent budget or an infrastructure error (including no engine answer) blocks, while an internal panic or a lack of capacity lets the call through (the capacity case still holds irreversible actions). The Codex hook table, its rules, settings and texts are the plugin's `engine/` files (shared with
Claude, hot-reloaded, with last-known-good and pristine copies). `PermissionRequest` and `SubagentStart` have a
thin trigger but no hook entries yet, so they answer with the neutral no-op. The download is off by default (the setup skill or `sh hooks/install.sh --download` installs on request; the setting
`engine.bootstrap` = true or `AH_ENGINE_BOOTSTRAP=1` makes it automatic). Full description and rollback:
[AH-ENGINE.md](https://github.com/talas9/anti-hall/blob/main/docs/AH-ENGINE.md). Telemetry is local only and read with
`ah-engine telemetry summary`.

## Parity Notes

Codex hooks are not a 1:1 Claude Code hook runtime. Current official Codex docs
list hook support for `SessionStart`, `UserPromptSubmit`, `PreToolUse`,
`PermissionRequest`, `PostToolUse`, `PreCompact`, `PostCompact`,
`SubagentStart`, `SubagentStop`, and `Stop`, with `PreToolUse` matchers that can
include `Bash`, `apply_patch`/`Edit`/`Write`, and MCP tools.

This port currently hard-registers the anti-hall hooks whose payload
contracts are live-aligned and regression-tested for Codex, PLUS one
documented exception (the `PostToolUse` pair below, registered but still
UNVERIFIED against a real Codex payload):

- `SessionStart`: full verify-first protocol, DevSwarm child-role communication override (`devswarm-child-role`), version alert, codex-availability probe, handover resume (`handover-resume`), progress-prune (`progress-prune` — platform-neutral, now registered as of 0.105.2)
- `UserPromptSubmit`: rotating verify-first nudge, task tracker, limit-conserve nudge, DevSwarm parent-inbox + child-turn per-turn reminders (`devswarm-parent-inbox`, `devswarm-child-turn`)
- `PreToolUse`: shell command guards (`git-guard`, `command-guard`, `merge-gate`) — `command-guard` is a single shared check, so its DevSwarm destructive-read redirect (0.53.0/Part B: blocks `hivecontrol workspace monitor` AND `read-messages` unconditionally whenever DevSwarm is active, no durable-inbox evidence required; own skip `devswarm-read-guard`) auto-applies to Codex sessions with no separate adapter. **v0.98.2 (defect b08b26566b92):** the same shared file's `git-stash-guard` branch (blocks a mutating `git stash` — see `skills/devswarm/SKILL.md`'s own section on it — once ARMED via `.anti-hall/protected-stashes` or `ANTIHALL_STASH_GUARD=1`) likewise auto-applies to Codex sessions with no separate adapter; it is NOT DevSwarm-specific and fires regardless of `DEVSWARM_REPO_ID`
- `PreToolUse` (matcher `apply_patch`, Codex >= 0.134): `edit-guard`, `api-guard` (blocking path) and `ship-it-guard` (existence gate only; its PLAN.md conformance advisory stays Claude-only). Codex reports every file edit as ONE call with `tool_name: "apply_patch"` and the raw patch in `tool_input.command` (no `file_path`/`content`); `codex-apply-patch` ports Codex's own lenient patch parser (`codex-rs/apply-patch/src/parser.rs` + `streaming_parser.rs`, rust-v0.160.0) and the guards check every Add/Update/Delete path and Move-to destination, resolved against `cwd`. Main thread vs subagent: Codex stamps `agent_id`/`agent_type` on hook payloads only inside a spawned subagent (`codex-rs/core/src/hook_runtime.rs`, first stable rust-v0.134.0; confirmed by a captured codex-cli 0.160.0 payload), so a Codex payload without them is the main thread, unless the Codex process inherited `CLAUDE_CODE_ENTRYPOINT` (launched from a Claude Code session as its worker), which fails open. `coordinator-detect` recognises a Codex payload by a non-empty string `turn_id` together with a non-empty string `model` (both required fields of Codex's turn-scoped hook requests in `codex-rs/hooks/src/events/*.rs`, rust-v0.160.0; Claude Code sends `model` only on `SessionStart`), or by `tool_name: "apply_patch"`; a partial or mistyped payload fails open. This one rule gates edit-guard on `apply_patch` and command-guard's main-thread heavy-command gate on `Bash`. Verified live with codex-cli 0.160.0: a main-thread `npm test` was refused by command-guard and did not run, and the same command run by a spawned subagent went through. A patch the parser rejects is blocked by edit-guard on the main thread (fail closed) and ignored by api-guard/ship-it-guard (fail open). On a Codex block the reason is also written to stderr: Codex parses stdout JSON only on exit 0 and treats exit 2 with empty stderr as a failed hook, so the tool call proceeds (`codex-rs/hooks/src/events/pre_tool_use.rs`, rust-v0.160.0; reproduced live with codex-cli 0.160.0). `command-guard` and `compact-declaration-guard` used to block with stdout JSON + exit 2 and nothing on stderr, so Codex let those commands run (reproduced live: an armed `git stash push` ran on the Codex main thread). Every exit-2 block in a Codex-registered hook now writes the same reason to stderr, through the engine's block output (the Node-era `emit-block` helper lives only in the retired Node backup directory) or the hook's own stderr write (`git-guard`, `merge-gate`); a test fails on any exit-2 path that leaves stderr empty. The `Stop` hooks block with exit 0 + JSON, which Codex parses (`codex-rs/hooks/src/events/stop.rs`). Shell writes reach the same checks through the `Bash` matcher: command-guard applies edit-guard's verdict to them on the main thread (`guards.bashEditParity`), and api-guard and ship-it-guard are also registered on `Bash` (`guards.shellWriteChecks`) and read the write targets and visible heredoc/echo/printf text from `shell-writes` (tested with the Codex `Bash` payload shape, not yet live). A target the parser cannot know (a variable, a glob, `dd`/`install`/`rsync`, a script that writes files when run) is allowed. Known gaps: api-guard sees only a hunk's added lines, so an import outside the hunk is missed; an `apply_patch` sent as a non-freeform (JSON function) tool call produces no PreToolUse payload (`apply_patch_payload_command` returns None).
- `PreCompact`: `precompact-snapshot` — mechanical pre-compaction snapshot (`PRECOMPACT-<n>.md`); Codex docs (`learn.chatgpt.com/docs/hooks`, "PreCompact") give it `trigger` + `turn_id`, ignore plain stdout, and stop compaction only on JSON `continue: false`, which this hook never prints; user messages are read from rollout `event_msg`/`user_message` entries
- `PostToolUse`: DevSwarm parent-decide/reply gate reply-tracker (`devswarm-parent-reply-tracker`, matcher `Bash`) and, as of v0.73.0, the child-only inbox-drain reminder (`devswarm-child-drain`, matcher `Bash`) — **registered, but their Codex payload contract is UNVERIFIED**: both have only been checked against the Claude Agent SDK's documented `PostToolUse` payload shape, not against a real Codex runtime. Unlike the other hooks in this list, they do not yet meet this port's own "live-aligned and regression-tested for Codex" bar; treat both as best-effort until confirmed against an actual Codex `PostToolUse` payload.
- `Stop`: task guards, speculation guard/judge (`speculation-guard` — shared file, so its optional Jev backend applies identically on Codex: off by default, enable via `jev.enabled` (`ANTIHALL_JEV=1`; `~/.anti-hall/jev.json` is only a read-only legacy fallback); unsupported words and confident Jev hits are logged by default on both hosts, with separate `speculation_guard.mode` and `speculation_guard.mode_jev` switches for `block`; routed through the shared `jev-assist` on/shadow/off + trust layer, see [`https://github.com/talas9/anti-hall/blob/main/docs/KB-jev-classifier.md` §10](https://github.com/talas9/anti-hall/blob/main/docs/KB-jev-classifier.md) — `speculation-judge`, also shared, skips its paid Haiku call for the same reason when `jevIntegrations.speculation` is `"on"`), DevSwarm parent-gate + child-gate forced-ack (`devswarm-parent-gate`, `devswarm-child-gate`)
- Unsupported confident inferences on Codex: the opt-in `guards.inferenceCheck` (in the shared `speculation-guard`) reads Codex rollouts as evidence (`function_call` / `custom_tool_call` inputs of shell tools, their `*_output` results, fenced blocks in `user_message`), the same as Claude transcripts. The semantic judge's `jev.judgeBackend` `cli` runs the `claude` CLI, so on a Codex-only machine (no `claude` on PATH or not logged in) it does nothing; `api` needs `guards.allowAnthropicEnvKey` and `ANTHROPIC_API_KEY` here (no plugin options on Codex).
- Also registered (the complete list is `codex/hooks/hooks.json`): `SessionStart` adds `version-alert`, `devswarm-version`, `claude-cli-version`, `repo-self-drift`, `jev-weekly-scorecard`, `jev-review-reminder`, `emit-dedupe-reset`, `defect-nudge`, `repair-on-reload`; `UserPromptSubmit` adds `repair-on-reload` and `auto-handover`; `PreToolUse` (matcher `Bash`) adds `compact-declaration-guard`; `Stop` adds `claim-ledger`, `auto-handover-pause-nag`, `compact-advice-guard`.
- Session freshness (0.312.0, #1356): a Codex child workspace that crosses the shared threshold finishes and hands back instead of compacting, the same decision as on Claude (`auto-handover`, `auto-handover-pause-nag`). `fresh-pretool` (PreToolUse, every tool) is registered here too, but `ctxbudget.fresh_pretool_codex_context` is false until a lab test proves Codex delivers PreToolUse context: it gives a Codex session no mid-turn order, so the prompt and Stop sides deliver it. Once that order has fired, the hard-ceiling block (`autoHandover.preToolBlock`, past `autoHandover.preToolBlockPct`) applies on Codex as on Claude: only reads through the shell (`ctxbudget.fresh_block_shell_allow`), writes into its own handovers folder through `apply_patch`, and one commit-and-push command pass.
- Role guard (`engine-role-guard`, PreToolUse `Bash`): the same `roles.matrix` as Claude; its `form_roles` admits the installer's read-only `doctor --install-check` for a caller the engine cannot place in a workspace (#1387).

The coordination Stop repeat breaker and stale-agent repair use the same engine JS on Codex/OMX and Claude/OMC. `guards.stopReblock` and `guards.stopReblockMax` bound repeated unchanged blocks from the child workspace check, idle-task check, handover pause reminder and silent-agent nudge. Safety/evidence checks stay excluded. `guards.runtimeStopReconcile` retires stale escalation rows without deleting them after completion or a recorded stop answer. See `docs/AH-ENGINE.md` and `engine/defaults/agent_controls.toml` for the state and configuration rules.

Documented-but-not-yet-adapted anti-hall hard-hook parity:

- subagent lifecycle hooks: `SubagentStop` is registered (`sibling-sweep`). `SubagentStart` is not: Codex fires it (a captured codex-cli 0.160.0 payload carries `hook_event_name: "SubagentStart"`, `agent_id` and `agent_type`; handled in `codex-rs/hooks/src/events/session_start.rs`, rust-v0.160.0), but `verify-first-subagent` has no Codex payload tests
- `TaskCreated`/`TaskCompleted` and Claude Workflow JS files: no direct Codex equivalent documented; use skills, native subagents, OMX, or scripts instead
- `task-lifecycle-log` (`TaskCreated`/`TaskCompleted` history ledger logging): Claude-only; this port's `codex/hooks/hooks.registry.json` uses eight events (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PreCompact`, `PostCompact`, `SubagentStop`, `Stop`) and no Codex task-lifecycle event exists to register it under
- `orch-on-spawn` (delivers the orchestration rules on the coordinator's first spawn; experimental): registered on Codex's `^(?:collaboration)?spawn_agent$` PreToolUse matcher (see the Codex injected text note below). By default `verify-first-orch` sends the full orchestration text at SessionStart; spawn-time delivery is the opt-in `context.codexOrchFullOn=spawn`. The compact verify-first core points at `PROTOCOL.md`, which ships at the plugin root next to `hooks/`.
- `stale-agent-stop-note` (PreToolUse `TaskStop`, advisory): Claude-only, no Codex hook entry. The Codex docs this port tracks list `PreToolUse` matchers for `Bash`, `apply_patch`/`Edit`/`Write` and MCP tools only; none names a `TaskStop`-equivalent agent-stop tool, and the named in-process teammate records it reads (`teammate_spawned`, inbox sends, teammate reports) are Claude Code transcript shapes. Not verified against a live Codex session; revisit if Codex documents an agent-stop tool matcher.
- DevSwarm liveness supervisor (the engine supervisor duty, 0.47.0): intentionally **Claude-only, no Codex mirror** — it recovers wedged *Claude Code* sessions specifically (targets `claude` processes, `claude --resume`, and `~/.claude/projects` transcripts). Like the Claude side it is OPT-IN and fully dormant unless DevSwarm is in use (`DEVSWARM_REPO_ID`). A Codex-side equivalent would be a separate future effort keyed to Codex's own session/transcript model.
- DevSwarm Phase-1 mechanical-trigger hooks — `devswarm-child-role` (SessionStart), `devswarm-parent-inbox` / `devswarm-child-turn` (UserPromptSubmit), and `devswarm-parent-gate` / `devswarm-child-gate` (Stop): **now mirrored in `codex/hooks/hooks.json`, unmodified** (corrected — a prior version of this note claimed these five hooks were Claude-only because their gating `DEVSWARM_*` env vars were assumed set only for the `claude` child sessions hivecontrol spawns; that premise was disproven against [`https://github.com/talas9/anti-hall/blob/main/docs/KB-devswarm-hivecontrol.md`](https://github.com/talas9/anti-hall/blob/main/docs/KB-devswarm-hivecontrol.md) §6/§8.7's live-verified env fingerprint, which shows `DEVSWARM_REPO_ID`/`DEVSWARM_SOURCE_BRANCH`/`DEVSWARM_BUILDER_ID` are set by hivecontrol per-workspace regardless of which agent runs there — `DEVSWARM_AI_AGENT` is the separate var naming claude vs codex, and `command-guard`'s own DevSwarm gate already relies on this same agent-agnostic fact). Their output contracts (`hookSpecificOutput.additionalContext` on SessionStart/UserPromptSubmit, `{decision:"block"}` on Stop) and the payload fields they read (`session_id`/`cwd`/`transcript_path`) match what `verify-first-full`/`task-tracker`/`task-guard`/`tasklist-guard` already prove works on Codex — so this was a pure wiring change, zero code changes to the five hook files themselves. **v0.93.0** (shared file, applies identically on Codex): `devswarm-parent-gate`/`devswarm-parent-inbox` now fold app-side archive detection (a registry row absent from the supervisor-cached `hivecontrol-active.json` by id and worktree path, stale by a 10-minute grace) and `archivedRegistryRows` into their known-registry set — an archived-but-still-live sender still blocks; a question is informational only when its sender matches no registry row of any kind, active or archived, and no descriptor. Pending-question sender attribution excludes the recipient's own identity family first, so a reply from the recipient or a cross-linked twin no longer wrongly clears someone else's question (`pendingQuestions[].from` contract change: now the true sender's identity-family id). **v0.94.0** (shared files, applies identically on Codex): when a worktree's meshId maps to more than one sibling registry row, sender attribution is now picked by a new pure, liveness-free function (`devswarm-attribution`'s `pickAttributionRow`: real-sessionId row wins, then the branch-slug row, then ascending lexical id) instead of the freshest-live picker, closing a bug where the same stored message could report a different sender across passes (defect f3b8f326bfc3). `reconcile` now bounds itself to a total wall-clock budget (60s default, `ANTIHALL_RECONCILE_BUDGET_MS`, `0` = unlimited), skips a row whose worktree is already gone before spawning, and defers whatever is left when the budget runs out to a resume marker drained first next run. `update.js` prints per-stage progress on stderr (`ANTIHALL_UPDATE_QUIET=1` silences it); `devswarm-repokey`'s git spawn now times out at 10s instead of hanging. `doctor --check` reports (never deletes) leaked test-fixture stores, and a new hygiene test lints for the leak pattern. **v0.95.0** (shared file, applies identically on Codex): `diagnose` resolves `sessionId` through the descriptor when the registry is stale, reporting a `descriptorSessionId` field on disagreement; `unclaimed:` promotion derives the caller's real session id from `--session`, `CLAUDE_CODE_SESSION_ID`, or — only for a row still carrying the marker or lacking a sessionId — the harness's own session file found by walking the parent-pid chain (cwd-in-worktree check plus a pid-reuse/staleness liveness guard); descriptor/registry divergence is repaired in both directions, and a registry write failure during promotion is now reported as `promotion.registryWriteError` on `inbox pull`/`read-primary`/`inbox messages` output (plus a stderr line) instead of being swallowed — the next read repairs the registry from the descriptor. **v0.96.0** (shared files, applies identically on Codex): `send`/fold target selection now uses a strict, heartbeat-aware liveness gate instead of a bare sessionId shape test, so a real-but-dormant session no longer outranks a genuinely live sibling for routing (the fold/rehome paths are deliberately left on the older predicate — an identity-match question, not a routing decision); `callerOwnsRow`'s "sole row on this worktree" ownership proof now also requires that row be unclaimed. `send`/`heartbeat` results and every ownership refusal carry an additive `identity: {id, kind}`. `inbox ack` refuses the whole verb (instead of half-acking) on a resolvable ownership mismatch — an unresolvable-caller-identity or unregistered-caller shape still fails open. `diagnose` rows carry an additive `archivedInApp` field, forcing `live:false` even against a fresh heartbeat; the app-side archive-cache match now also requires `repositoryId` agreement when both sides carry one. `reconcile` skips a worktree whose git root cannot resolve (`skippedNotGitRoot`) and now checks its own wall-clock budget before that git-root probe, not just before the resulting spawn. `update.js` applies one overall wall-clock budget (`ANTIHALL_UPDATE_POSTPULL_BUDGET_MS`, default 90s) across every post-pull DevSwarm stage, deferring whole stages past the deadline. **Phase 5:** both Stop gates share `stop-policy` — Codex's Stop payload carries `stop_hook_active` (Codex hooks docs), so a continuing turn is never re-blocked; the cap is keyed by stable block kind; no Monitor-equivalent grace is assumed for OMX. The delivery WAL, the `read-primary` → `ack-primary --receipt` split and stale-twin send routing live in the shared `companion/`/`scripts/` code and apply to Codex identically. **v0.106.0** (shared files, applies identically on Codex): (1) an archive-ready workspace from a PREVIOUS session whose entire unread backlog is the Primary's own `archive-request` send (`computeSummary`'s new `archive_request_only_unread` field) and whose session is no longer running no longer nags in the loud per-turn URGENT/`not-draining` segment (`devswarm-parent-inbox`) or the Stop gate — it still gets the existing cooldown'd archive-ready nudge, and still shows in the roster table, just not as `not-draining` forever with nobody left to drain it. (2) A new, simple user-editable ignore list, `~/.anti-hall/devswarm/ignore.json` (`{"ids": ["<id>", ...]}`, `devswarm-ignore`), suppresses the same urgent/not-draining nag for any explicitly-listed id on BOTH `devswarm-parent-inbox` and the `devswarm-parent-gate` Stop gate, while leaving the id fully visible in the roster/table — it only ever changes whether a turn gets interrupted, never what is tracked. (3) `spawn <branch> -t "<title>"` (or `--title=...`) now actually applies that title via the follow-up `update-title` call — an earlier cut skipped that follow-up whenever the caller had already passed `-t`, so an explicitly-titled spawn came back `titled:false` and the roster showed the raw meshId for that lane; see the main README's v0.106.0 note for the full root cause. Any lane mistitled by that bug self-heals on the next `reconcile` sweep (already run periodically by the supervisor) via its existing hivecontrol-`label` name backfill — no migration was needed. (Note: `devswarm-attribution`, `devswarm-repokey`, `devswarm-ignore` and `update.js` named in this entry are Node-era modules that exist only in the retired Node backup directory; they are history, not files of this plugin.)
- `ask-guard` (PreToolUse `AskUserQuestion`, optional `guards.noBlockingQuestions`): intentionally **Claude-only, no Codex mirror** — Codex has no `AskUserQuestion` ask tool to gate. The standing "do not hold work on a question" rule still applies to Codex agents as guidance only.
- `devswarm.inlineWorkNudge` (rides `edit-guard`): edit-guard is now registered on Codex's `apply_patch` matcher, so the nudge is reachable there, but it also needs a pending actionable task found in the transcript by `task-state`, which has not been checked against a Codex transcript. `devswarm.dispatchTierText` and the no-workspace-repo suppression DO apply to Codex: `task-tracker`, `verify-first` and `verify-first-orch` are shared scripts behind the same gate.
- Task snapshot (`taskstate.snapshot_*`, kill switch `taskstate.snapshot_enabled`): shared engine logic and shared TOML, no Codex-specific setting. A Codex rollout keeps its plan in `update_plan` calls, which the task reconstruction does not read, so the rebuild yields no tasks, no snapshot file is written and the overlay never applies on Codex.
- `coordinator-work-guard`, lead rule (T-1256): registered on Codex too, on PreToolUse (`apply_patch|Bash`) and UserPromptSubmit. It judges a chat of the Orca app that is proven to lead other agents; a Codex lead counts only when the call's rollout is that chat's own. In an Orca chat it is the only delegation check: `command-guard` and `edit-guard` leave delegation to it there and keep their safety checks.
- `coordinator-work-guard` (PreToolUse + PostToolUse `Bash`, the main-thread WORK window): **the older window (F1) is Claude-only.** The Codex `PostToolUse` contract and Codex coordinator detection are both unverified, so the window has no PostToolUse row in `codex/hooks/hooks.json` and never counts there. The Bash edit parity (F3) and the conservative `gh api graphql` read rule (F4) live in the shared `command-guard`, so they are shared files; F3 is gated by the same coordinator check as the heavy-command block, which recognises a Codex main-thread payload; it fires on the Codex `Bash` payload shape in tests (not yet confirmed live).
- `devswarm-comms-guard` (SendMessage mesh-only-comms gate, added for
  defect 1c74863863e5): intentionally **Claude-only, no Codex mirror** —
  `SendMessage` (Claude Code's cross-session/remote-agent messaging tool) has
  no Codex CLI equivalent to gate against. The underlying RULE still applies
  conceptually to Codex: a Codex-run DevSwarm Primary/child must channel
  workspace comms through the DevSwarm mesh (`ah-engine mesh send --to
  <meshId>`), not any future cross-session messaging mechanism Codex might add.
- `fable-availability`: intentionally **Claude-only, no Codex mirror** — it probes Claude's own user config for a Fable model entitlement to inform the Claude Reviewer-seat fallback, which is irrelevant to gpt-5.x Codex/OMX sessions (Fable is an Anthropic-exclusive model tier, not reachable from the Codex CLI). Like the DevSwarm supervisor, it has no Codex mirror by design — this holds regardless of whether Fable routing itself is policy-enabled or disabled on the Claude side (see `MODEL-POLICY.md`; Fable routing is RE-ENABLED as of 2026-07-12).

Model routing for Codex uses Codex model CATEGORIES, resolved from the live
catalog at the time you act — never a slug pinned in this doc. See
`anti-hall-model-policy` for the resolution steps:

- planning, validation, debate: **frontier** (reasoning `xhigh`)
- implementation: **workhorse** (reasoning `medium`)
- cheap mechanical work: **fast**; if a category can't be resolved with
  confidence, consult the provider catalog before picking the worker model.

For `orca orchestration worker-start` and `ah-engine agents spawn`, pass both `--model` and `--effort` when the provider accepts launch flags. An identical sizing retry within ten minutes passes once and is logged. New Codex starts through supervised dispatch or `spawn_agent` independently check the active Codex account's weekly window against `guards.weeklyStopPct` (default 90%). A missing reading warns once per session.


Codex injected text: on a Codex session the SessionStart/UserPromptSubmit hooks send Codex wording (task/plan list instead of `TaskCreate`, `spawn_agent` instead of `run_in_background`, frontier/workhorse/fast tiers resolved from the live Codex catalog instead of Claude model names). The orchestration rules arrive in full at SessionStart by default (experimental opt-in `context.codexOrchFullOn=spawn`: compact lines at SessionStart and the full rules once per session on the first `spawn_agent` call (`guards.orchestrationOncePerSession`, default on; off restores once per context epoch); Codex >= 0.129, hook trust required, `orch-on-spawn` is registered on the `^(?:collaboration)?spawn_agent$` matcher); to roll back to the full foundation text set `context.protocolLevel` to `full` (`ANTIHALL_PROTOCOL_LEVEL=full`), which restores the long-form protocol (Codex wording is still used), or `compact` (the default) for the shorter core.

## Ported Codex skills

The Codex port exposes first-pass equivalents for the anti-hall skill surface:

- `anti-hall-activate` — install/enable supported Codex hooks
- `anti-hall-root-cause` — root-cause debugging protocol
- `anti-hall-orchestration` — delegation/task discipline
- `anti-hall-deadly-loop` — Reviewer/Critic hardening loop with the **frontier** category
- `anti-hall-ship-it` — scaled plan/build/verify workflow (replaces the retired `anti-hall-feature-launch`)
- `anti-hall-context-conserve` — context/usage conservation and model routing
- `anti-hall-model-policy` — Codex model routing table
- `anti-hall-doctor`, `anti-hall-update`, `anti-hall-debt`, `anti-hall-simplify`, `anti-hall-install-statusline`, `anti-hall-omx`, `anti-hall-omc`
- `anti-hall-defects` — file/list/show/rule on anti-hall defect reports
- `anti-hall-devswarm` — DevSwarm integration: mesh CLI, recovery, auto-archive/prune, retention, app DB
- `anti-hall-jev` — activate/configure/check the opt-in Jev classifier
- `anti-hall-system-briefing` — live enumeration of every installed hook, skill and substrate
- `anti-hall-settings` — show/change any anti-hall setting; numbered-choice menu fallback (Codex has no `AskUserQuestion`) and no `/config` panel equivalent (Claude Code's `/config` carries only the headline switches, the safety guards and the keys) — `ah-engine settings` is the only front door, grouped by category (`show`, then `show --section <category>`)
- `deadly-loop-multi` (the double/triple/quadruple deadly loop) is intentionally **Claude-only, not ported** — it multiplies the Fable/Opus Reviewer + Opus Auditor + Codex Critic trio, and there is no `anti-hall-deadly-loop-multi` Codex skill; use `anti-hall-deadly-loop` instead.
- `anti-hall-uninstall` — complete removal (plugin, hooks, engine, background jobs, Codex hooks) with a keep-logs/keep-all/delete-all choice
- `anti-hall-tasks-reconcile` — reconcile the plan with the task store: log finished tasks, merge duplicates, re-rank, keep the window (default 5) plus the backlog line
- `anti-hall-clear` — clear the session now, on request: handover first, then the engine clears the chat (`ah-engine handovers clear`)
- `anti-hall-handover` — session handover as a brief (`HANDOVER.md`) with an indexed set of detail files; a fresh session reads the brief and opens a file only when the task needs it
- `anti-hall-engine`, `anti-hall-engine-agents`, `anti-hall-engine-workspace`, `anti-hall-engine-workspace-supervisor`, `anti-hall-engine-doctor`, `anti-hall-engine-github`, `anti-hall-engine-guards`, `anti-hall-engine-handovers`, `anti-hall-engine-mesh`, `anti-hall-engine-processes`, `anti-hall-engine-replies`, `anti-hall-engine-resources`, `anti-hall-engine-rules`, `anti-hall-engine-settings`, `anti-hall-engine-tasks` — the generated engine skill family: `anti-hall-engine` is the tiny entry point, one sub-skill per feature area; which engine verbs a session may run depends on its role (main, workspace child, subagent, Codex)

Context conservation is also wired as a `UserPromptSubmit` hook via `limit-conserve-inject`.
Feature launch is intentionally a Codex/OMX planning protocol, not a GSD wrapper, because GSD was removed from active Codex config.

## Codex/OMX status

Claude Code supports command-backed `statusLine` renderers, but anti-hall no
longer installs one. Codex/OMX configures `[tui].status_line` as an ordered list of built-in item IDs only
(for example `model-with-reasoning`, `git-branch`, `context-remaining`,
`codex-version`, token counters, and limit counters). No supported custom item
ID or command-backed footer renderer is documented in the local Codex/OMX docs
used for this port.

Codex-safe behavior:

- anti-hall does **not** inject an unsupported `anti-hall-version` footer item
- `anti-hall-install-statusline` is a retired no-op and points to cleanup for old installs
- Claude cleanup remains available through `uninstall-statusline`

## Advisor mode (Claude only)

Claude's advisor mode (`guards.advisorReview`, `guards.advisorPlan`, `guards.advisorRetry`, and phase 3's `guards.advisorThinking`, `guards.advisorSayDo`) needs an `advisor` tool and, for the review rule, an Agent/Task PreToolUse hook point. Codex has no advisor tool, and `advisor-guard` is not registered in its hook table (its `spawn_agent` matcher carries only `orch-on-spawn` and `swarm-guard`), so none of these rules is wired into the Codex PreToolUse or Stop tables. Phase 3 is skipped on Codex for the same reason: the thinking-dispatch nudge, the say-do Stop check and the second-fix-attempt gate all key on an advisor call in the transcript, and a Codex session has none to find (a Codex flagship main is exempt in any case: `advisor.flagship_model_re`). Consultation maps to the deadly-loop frontier review protocol (`anti-hall-deadly-loop`: independent frontier-model review lenses, run in sequence).

Not enforceable on Codex: that a consultation happened (no machine-verifiable receipt), the model of a spawned reviewer, and a plan-before-advisor or retry-before-advisor gate. These stay a convention of the deadly-loop skill. Adherence counters (advisor consults, consult-after-failure, retry blocks acted on, review spawns blocked) are Claude-side only for the same reason.

## Limits and escape hatches

Skip switches, remaining limits, hook latency and the opt-in judge numbers are in the GUIDE: [Limits and escape hatches](https://github.com/talas9/anti-hall/blob/main/docs/GUIDE.md#limits-and-escape-hatches).

On Codex, shell writes (`cat >`, `tee`, `sed -i` and similar) reach `edit-guard`, `api-guard` and `ship-it-guard` as well as `apply_patch` edits (Codex 0.134 or later). Variable or glob targets, `dd`, `install`, `rsync` and scripts that write when run still fail open.

## Roadmap

The ordered plan is in [`docs/ROADMAP.md`](https://github.com/talas9/anti-hall/blob/main/docs/ROADMAP.md).

**Coming soon: Linux (including WSL), Apple Intel and native Windows.** anti-hall currently supports and tests macOS on Apple silicon only. Linux and Apple Intel are paused, not dropped: the code stays and CI for them runs only on a manual dispatch or a release. Native Windows is coming soon but not yet scheduled: it would need a Windows process-control layer and a non-shell hook wrapper in the Rust engine.

## Documentation

Everything else starts at the
[documentation start page](https://github.com/talas9/anti-hall/blob/main/docs/README.md)
or the [docs site](https://talas9.github.io/anti-hall/).

Quiet scheduled maintenance ticks use the shared `idle_gate.toml` / parent-inbox logic and the `idle-gate` dispatcher alias,
with `guards.idleGateMode=one_line` by default. Codex/OMX only gates turns whose transcript proves the scheduled origin;
typed prompts are never gated. This introduces no scheduler. Eligibility, unchanged-state checks, the opt-in block mode and
no-Rust limitations are documented in [Quiet scheduled ticks](https://github.com/talas9/anti-hall/blob/main/docs/AH-ENGINE.md#quiet-scheduled-ticks-709-pr-c).

Actionable open tasks, unhandled transcript notifications/attachments, corrupt baselines, unknown sibling freshness,
and tick output reporting unread mail keep these turns running normally on both hosts.
Tool-hook advisory state (#709): the shared engine fingerprints advisory text with `tool_advisory.toml`, shipped in both defaults copies. For Codex/OMX, the existing `orch-on-spawn` registration sends orchestration rules once per session, and PreToolUse Bash disk warnings speak on a level change or their configured reminder. Usage-aware dispatch and task-owner pairing retain their Claude/OMC applicability; this change adds no Codex task-owner field or lifecycle registration. `SubagentStart` remains unregistered on Codex, so its per-child protocol dedupe is tested on the Claude path only. The switches and cooldowns are listed in `anti-hall-engine-guards` and the engine reference; blocks are never suppressed.

### Agents

`agents/ah-reviewer.toml`, `ah-critic.toml`, `ah-auditor.toml`, `ah-worker.toml`, `ah-pr-babysitter.toml`,
`ah-mechanic.toml`, `ah-investigator.toml`, `ah-deployer.toml`, `ah-verifier.toml`, `ah-reader.toml` and `ah-shipper.toml` are Codex custom-agent definitions (the Codex mirror of the Claude
plugin's `agents/`). `ah-engine install-codex` installs them: it copies each into `<.codex>/agents/` (`~/.codex/agents/` with `--global`)
and registers it as an `[agents.ah-<role>]` block (`description`, `config_file`) in `config.toml`, inside one marked
region (`# >>> anti-hall agents ... >>>` to `# <<< anti-hall agents <<<`); the rest of `config.toml` is left byte for byte.
`AH-reader` and `AH-verifier` get `model = "<slug>"` of the `fast` category, resolved from Codex's own catalogue (`~/.codex/models_cache.json`, `codex_install.model_categories`) at installation; without a match they run on Codex's default. The other files are copied unchanged. All are registered under their own `name` (`AH-reviewer`, ...): checked with codex-cli 0.171.0
(`codex debug prompt-input` with an isolated `CODEX_HOME` lists a capitalised `[agents.AH-critic]` under "Available
roles"). `ah-engine install-codex --uninstall [--global]` removes that region (an unpaired or repeated marker is an error and nothing is changed; the file gets back its own bytes, line endings included) and the shipped agent files (`ah-reviewer.toml` ... `ah-pr-babysitter.toml`) anti-hall wrote
(only files starting with the `# anti-hall agent:` header), nothing else. Spawn them as `AH-reviewer`, `AH-critic`,
`AH-auditor`, `AH-worker`, `AH-mechanic`, `AH-pr-babysitter`, `AH-investigator`, `AH-deployer`, `AH-verifier`, `AH-reader`, `AH-shipper`.
