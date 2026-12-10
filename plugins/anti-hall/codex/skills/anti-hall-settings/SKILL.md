---
name: anti-hall-settings
description: Show or change anti-hall settings. Use for "anti-hall settings", "turn off X", "set auto-handover to 80%".
---

# anti-hall settings for Codex

## When to use

Show or change any anti-hall setting for Codex. Use when the user says "anti-hall settings", "show/change anti-hall settings", "turn off X", "turn on X", "set auto-handover to 80%", "turn off auto-handover", "stop nagging me to compact", "what's the auto-handover threshold", or similar for any guard, Jev, statusline, limit-conservation, or DevSwarm knob.

## Advisor mode (Sonnet main + Opus advisor)

Claude only. Codex has no advisor tool, so none of these rules is wired on Codex; the consult maps to the deadly-loop frontier review protocol (`anti-hall-deadly-loop`) and is not enforceable without a machine-verifiable receipt. Recommended Claude setup: run Sonnet as the main model and Opus as the advisor (the `advisor` tool). Hard decisions go to the advisor; the rest stays on Sonnet.

| Rule | Switch (default on) | Enforced |
|---|---|---|
| Retry | `guards.advisorRetry` | a second edit of the same file after a failed test or build, with no advisor call in between, is blocked once; also a second fix dispatch for one issue with no advisor call since the first (non-flagship main) |
| Thinking | `guards.advisorThinking` | non-flagship main: a fix/design/investigate/plan/review dispatch with no advisor call since your last message is nudged, the second is blocked once per task |
| Say-do | `guards.advisorSayDo` | non-flagship main: a turn that says it will ask the advisor and does not is blocked once at Stop |
| Plan | `guards.advisorPlan` | writing a plan file or calling ExitPlanMode with no advisor call since the task began is blocked once |
| Review | `guards.advisorReview` | a review-shaped agent spawn on Sonnet or Haiku is blocked once (use Opus, Fable or Codex) |

All three stay silent unless the session has the advisor tool, block once per trigger, are capped per session, never fire on a Stop continuation and fail open. Their lists, patterns, caps and texts live in the plugin's `advisor.toml` and `advisory.toml`. Adherence is counted under `advisory` in the engine report (`ah-engine status --json`): `advisor_consult.consult`, `advisor_retry.armed`, `.consulted` (consult after a failure), `.injected` (blocks fired), `.acted_on` (block followed by a consult), `advisor_review` and `advisor_plan` `.injected` and `.suppressed`; each session also keeps its own tally in its `advisor-retry-<session>.json` state file.

Turn it off with `set guards.advisorRetry false` (likewise `guards.advisorPlan`, `guards.advisorReview`, `guards.advisorThinking`, `guards.advisorSayDo`) or the env `ANTIHALL_ADVISOR_RETRY`, `ANTIHALL_ADVISOR_PLAN`, `ANTIHALL_ADVISOR_REVIEW`, `ANTIHALL_ADVISOR_THINKING`, `ANTIHALL_ADVISOR_SAY_DO` set to `0`.

## Resolve the plugin root

Codex does not expand `${PLUGIN_ROOT}` inside a skill's own instructions — resolve
it from the path Codex shows you for this SKILL.md (see
`https://github.com/talas9/anti-hall/blob/main/docs/KB-codex-platform-hooks-plugins.md`):

```bash
ANTI_HALL_ROOT="$(cd "$(dirname "$SKILL_FILE")/../../.." && pwd)"
test -d "$ANTI_HALL_ROOT/.codex-plugin" || { echo "anti-hall plugin root not found relative to $SKILL_FILE — aborting" >&2; exit 1; }
```

All commands below run as `"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings <verb>`.

## No `/config` equivalent on Codex

On Claude Code the native `/config` panel (the plugin's options screen) carries only the
headline switches, the safety guards and the API keys; every other setting is reached
through this skill's `ah-engine settings`. **Codex has no `/config` equivalent** — its plugin manifest has no `userConfig` and there is no plugin settings UI.
On Codex, run `show` (one table per category), then `show --section <category> [--all]`;
change with `set` / `reset`. This skill (over `ah-engine settings`) is the ONLY way to see or change a
setting. It is complete (every setting, advanced included), and a value set here lands
in `~/.anti-hall/settings.json`, which both platforms read from the same `~/.anti-hall/` home.
On Claude Code, a non-default value stored in Claude Code's plugin options by earlier versions is copied into `~/.anti-hall/settings.json` by the update or `doctor --repair` run of the first release that runs the migration (safety keys are copied as human-confirmed values), and still resolves until then; `/anti-hall:settings` is the place to see and change every setting.

## Direct named changes: one `set`, no table

If the user named the setting and the value ("turn off the merge gate", "set
auto-handover to 80%", "disable Jev"), resolve it to a `section.key` and value and apply it:
```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings set <section.key> <value>
```
then confirm with the single-key line from `get <section.key>`. Never print the full
table for a direct change. A validation failure (out-of-range number, unknown enum
value) comes back as `{ok:false, error}` on `--json` or an `error:` line otherwise —
relay it and ask for a valid value; never silently coerce or guess one. A question
about ONE value is a single `get <section.key>`. A safety key (see below) needs the
extra `--confirmed` step instead of a plain `set`.

## Safety guards: a human direct command, or a confirmed warning — never inferred

`safety.gitGuard`, `safety.commandGuard`, `safety.editGuard`, `safety.swarmGuard`,
`guards.stashGuard`, `guards.editGuardAllow`, `guards.allowSubagentMailbox` and
`devswarm.maintainerNotice.post` are safety keys (owner decision: no hard refusal — a human direct command, or a
confirmation after a clear, plain warning, is enough). `set` to the risky value (a guard off, a
bypass on, a new allow-list path) needs `--confirmed`, and so does a `reset` whose
fallback value is the risky one (e.g. resetting an armed `guards.stashGuard`, whose
default is off); re-arming a guard, narrowing a list, or a reset back to a safe default
does not. Without `--confirmed`, nothing changes and the CLI returns one short,
factual, human-readable line (`{ok:false, needsConfirmation:true, warning}` on
`--json`) — calm facts, not alarming, built from that key's own one-sentence
`safetyNote` in the schema.

- **The user directly asked to change that guard** ("turn off git-guard") — that
  request IS the confirmation. Run `set`/`reset` with `--confirmed` right away.
- **Otherwise** — Codex has no `AskUserQuestion` tool, so show the one-line warning
  in prose and ask a plain yes/no: "1) Yes, change it  2) No, keep it". Apply
  (`--confirmed`) only on yes; on no, or on no answer, leave it unchanged.
- **Never infer consent**, and never add `--confirmed` on your own initiative to get
  past the warning.

A value in `~/.anti-hall/settings.json` counts for these keys like any other (normal
precedence: env > settings.json > plugin option > default). Nothing mechanically stops an
agent from writing that file directly; the owner chose consent over an extra guard, so
the rule is the same as above — never hand-edit a safety key in settings.json to get
around the confirmation.

A one-off pause is still the per-guard, per-session `skip.json` escape hatch (key `<guard>@<session-id>`), only on the user's
explicit request.

## Trusting a project command allowlist

A repo can list its own sanctioned commands in `<repo>/.anti-hall/command-allow.json`
(`{"patterns":["^literal command ...$"]}`), which command-guard then lets the main
thread run inline. Because that file lives in the working tree, a cloned repo could
ship one — so it applies ONLY after the user trusts that exact file content with `trust-command-allow`:

```
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings trust-command-allow [<repo>]              # print patterns, record nothing
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings trust-command-allow [<repo>] --confirmed  # record the trust
```

Trust is a sha256 of the file bytes stored OUTSIDE the repo in
`~/.anti-hall/trusted-command-allow.json`, keyed by the repo's real path; any edit to
the file makes it untrusted until re-trusted. A symlinked allowlist is refused.
Patterns must start with `^` + a literal command word and end with `$`; unbounded
wildcards (`.*`, `.+`, `[^x]*`) and top-level `|` are ignored. `/anti-hall:doctor`
reports untrusted/changed allowlists and ignored patterns. Same consent rule as the
safety keys above: `--confirmed` only on the user's direct request or a yes after
showing them the printed patterns — never on your own initiative.

## Trusting a project doc-edit allowlist

A repo can list repo-relative globs in `<repo>/.anti-hall/edit-allow.json`
(`{"paths":["docs/**","PLAN.md","*.md"]}`). edit-guard then lets the main thread
(a DevSwarm Primary or coordinator) Edit/Write matching files directly instead of
delegating them. It uses the same trust model as the command allowlist and applies
only after the user trusts that exact file content with `trust-edit-allow`:

```
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings trust-edit-allow [<repo>]              # print paths, record nothing
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings trust-edit-allow [<repo>] --confirmed  # record the trust
```

Trust lives in `~/.anti-hall/trusted-edit-allow.json`, and any edit to the file revokes
it. A symlinked file is refused. Absolute paths, `..` and match-everything globs (`**`,
`*`, `**/*`) are ignored. A match never covers a path outside the repo, `.git`,
`.anti-hall` (so the file cannot authorize itself; the main thread may not edit it at
all), `.claude`, `.codex`, hook config, or `~/.claude`. Subagents are unaffected.
Kill-switch: `guards.projectEditAllow=false`.

## Semantic judge: `judge on|off|status`

The opt-in speculation-judge (`jev.semanticJudge`, off by default) has a one-line switch:

```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings judge on|off|status
```

`on` sets the flag, then says whether an Anthropic key is visible to the CLI (never the key
itself; a key stored as a plugin option is visible to hooks only, so "not visible" means
unverified from the CLI) and how to add one, and prints the cost: about $0.0001–0.001 and
1–3 s per turn end, estimated, not measured; precision 0.78–0.81 and recall 1.0 measured on
the inference benchmark (84 synthetic cases). With `jev.judgeBackend` `cli` it uses the local
`claude -p` CLI on the user's Claude login instead of a key (about 5–6 s per turn end, measured). `status` shows on/off, key
visibility and the model (`jev.judgeModel`). Relay that output; do not add claims about accuracy.

On Codex the judge hook is registered (`codex/hooks/hooks.json`), but it needs `guards.allowAnthropicEnvKey` true in `~/.anti-hall/settings.json` plus `ANTHROPIC_API_KEY` exported, since Codex has no plugin options; I have not run it live on Codex.

## Turning a hook off

Every hook the Codex port registers reads the same switch as on Claude Code, so "turn
off X" is one `set <section.key> false`: `context.*` (verify-first injections, task
tracker, handover resume, defect nudge; `context.protocolLevel` (`compact` default / `full` = today's complete text everywhere) and `context.orchFullOn` (Codex receives the full orchestration rules at SessionStart unless set to `off`) and `context.codexOrchFullOn` (`session` default / `spawn` = experimental: compact lines at SessionStart, full rules once on the first `spawn_agent`); `context.dedupeWindowMin` — fallback
per-session suppression window (minutes) for repeated UserPromptSubmit blocks (LIMIT
CONSERVATION, TASK-LIST, DEVSWARM COMMS OVERRIDE, DEVSWARM WORKSPACES) when a burst
of queued prompts lands in one turn, default 20, 0 = off/disables emit-dedupe
entirely; suppression counts surface in doctor), `maintenance.*` (repair-on-reload, progress
prune, pre-compact snapshot, task lifecycle log), `guards.*` (speculation, claim ledger,
task, task-list; `guards.modelRouting` takes `strict|advisory|off`), and `devswarm.*`
(parentGate, childGate, parentInbox, childTurn, childRole, childDrain,
parentReplyTracker, wakeWatch, appSync, screenshotSync, spawnFromOrigin, spawnSource). `show` ends with the parts that
have no switch on purpose, and why.

## Browsing (only when the user asks to see or pick settings)

1. `show` prints every section's tables — run it ONLY when the user explicitly asks to
   see their settings:
   ```bash
   "$HOME/.anti-hall/ah-engine/bin/ah-engine" settings show        # or: show --section <key> [--all]
   ```
   Present the output as-is. Advanced/tuning knobs are hidden unless `--all`.
   The engine's own keys (cadences, limits, deadlines, widgets) are in the plugin's `engine/defaults/*.toml`: list them with
   `"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings tunables [<category|key prefix>] [--all]` (read-only; edit the file to change one).

2. To help the user pick without a wall of tables, Codex has no `AskUserQuestion`
   tool, so use **numbered lists** in prose:
   - Number the sections (autoHandover, guards, safety, context, maintenance, jev,
     jevIntegrations, limitConserve, devswarm, statusline, codexNudge, versionAlerts,
     updates, defects); ask for one.
   - Show just that section (`show --section <key>`), number its settings, ask again.
     For `jev`/`jevIntegrations` it also prints the effective mode of every Jev
     integration (master switch + env kill switches folded in), its source tier and
     the log it writes to; `speculation`/`triage`/`findingDedup` usually run on the
     schema default `on` (source `default`).
   - For a `boolean` or `enum` setting, number its allowed values (enum `values`
     from the schema; boolean is 1) true / 2) false). For a `number` or
     `string`/`csv` setting, ask for a free value (respecting any `min`/`max`).

3. Apply with `set` and confirm with `get`, as above.

## Auto-handover (`autoHandover` section)

The auto-handover trigger (`auto-handover` + the Stop-time
`auto-handover-pause-nag`) is **on by default at 93%** of this session's actual context window (plus an absolute `maxTokens` ceiling of 270000 that
only bites on windows larger than that, i.e. 1M — see below). When the main agent first crosses it, it self-writes a handover, tells the user,
and suggests `/compact` or `/clear`. Follow-up reminders fire every `nagStepPct`
further points and at a quiet pause (at most once per `nagQuietMin` minutes, and
never the same percentage twice within one step) unless `nag` is off.

**Post-handover new-work gate (v0.109.0, `gateNewWork`, on by default).** Once
usage is past the threshold AND this session's handover file has been written,
each new request gets a short directive: the agent judges the request's size
itself BEFORE starting it, and if it would need more than `gateBudgetPct` (default
5) points of the context window it offers two choices — (a) add it to the task
list and the handover and start it after `/compact` or `/clear`, or (b) proceed
anyway if you insist (an explicit insistence always overrides the gate). Quick
questions, finishing the in-flight task the handover names, and spawning a
DevSwarm workspace pass straight through. A measured backstop sends ONE reminder
per handover once usage grows more than `gateBudgetPct` points past where the
handover was saved: refresh the handover and offer to park the rest.

**Decisive compact/new prompt (v0.109.5, `decisivePrompt`, on by default).** At a
turn-ending Stop point (the fire-once or the natural-pause nag in
`auto-handover-pause-nag`), once this session's `HANDOVER*.md` exists and
is fresh (no counted file-changing action — including subagent edits and Bash
writes — happened after it was written; the same shared detector
`tasklist-guard` uses), the directive tells the agent to END its
reply with one prominent, glyph-led line naming the exact command: `🟢 **GOOD POINT
TO /compact NOW**: handover saved at <path>. /compact keeps working on the same
task; /new if the next task is different.` — or, when the handover's own "Open
items"/"Next action" read as done, `🟢 **GOOD POINT TO /new NOW**` instead. If the
handover has gone STALE since it was written, the line becomes `⚠️ **Refresh the
handover first**, then /compact` and never claims a "good point". If freshness cannot
be determined (no readable transcript, e.g. a Codex rollout), the line is a neutral
`📝 Handover saved at <path>. If you've continued working since, refresh it; then
/compact.` — never 🟢. "Next action" counts as done only when it reads exactly
none/done/complete/nothing. Off reverts to the
plain (non-decisive) fire/pause-nag wording.

| Key | Default | Meaning |
|---|---|---|
| `autoHandover.enabled` | `true` | the whole trigger |
| `autoHandover.pct` | `93` | threshold, 1-99 (env `ANTIHALL_AUTO_HANDOVER_PCT`; env `0` = off for that process) |
| `autoHandover.maxTokens` | `270000` | absolute token ceiling (env `ANTIHALL_AUTO_HANDOVER_MAX_TOKENS`; `0` = off); only bites on windows larger than 270000 at the default; when set, a real token count, so it fires the full directive even when the window is unknown With `CLAUDE_CODE_AUTO_COMPACT_WINDOW` set, a value above (compaction point - 40000) is cut to it and `0` means exactly that (the compaction point is the window minus about 32.5k). |
| `autoHandover.nag` | `true` | follow-up reminders |
| `autoHandover.nagStepPct` | `5` | milestone step, in points |
| `autoHandover.nagQuietMin` | `15` | minutes between pause reminders |
| `autoHandover.gateNewWork` | `true` | post-handover new-work gate (size-first, park-or-proceed offer) |
| `autoHandover.gateBudgetPct` | `5` | post-handover budget in context-window points, 1-50; also the one-shot backstop distance |
| `autoHandover.decisivePrompt` | `true` | end-of-reply decisive `/compact`\|`/new` line (or "refresh first" when stale) at a turn-ending Stop point |

"Turn off auto-handover" = `set autoHandover.enabled false`; "set auto-handover to
80%" = `set autoHandover.pct 80`. The older one-purpose CLI still works as an alias
over the same keys:
`~/.anti-hall/ah-engine/bin/ah-engine auto-handover-config get [--json] | set <1-99> | off | on | max-tokens <n> | nag on|off | nag-step <n> | nag-quiet <n>`.

### Recommended setup: hand over before auto-compact

The shipped defaults are `autoHandover.pct` = 93 and `autoHandover.maxTokens` = 270000. The token ceiling is sized against the real compaction point (below), not trusted as typed.

The rule: Claude Code compacts at `CLAUDE_CODE_AUTO_COMPACT_WINDOW` minus about 32.5k tokens (`ctxbudget.compact_reserve_tokens`; measured from session transcripts: a 300000 window compacts at a median 267,630 tokens, a 550000 window at 517,273), and `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE` only counts when it gives a lower point. The handover fires `ctxbudget.handover_gap_tokens` before that point (40000: the measured p95 growth of one turn, because the trigger is only checked at the start and end of a turn), about 227k on a 300000 window. `autoHandover.maxTokens` = 0 means exactly that point; an absolute `autoHandover.maxTokens` or `autoRotate.maxTokens` above it is cut to it, with one notice per session, and the saved value is never edited.

| Model window | Auto-compact | anti-hall trigger |
|---|---|---|
| any, with `CLAUDE_CODE_AUTO_COMPACT_WINDOW` set | window minus about 32.5k (a 300000 window: 267.5k) | `autoHandover.maxTokens` capped at point minus 40000 (227.5k); 0 = that point |
| no window variable | unknown | `autoHandover.pct` = 93 (shipped default) |

`pct` and `maxTokens` fire on whichever comes first. To change them:

```
ah-engine auto-handover-config set 93
ah-engine auto-handover-config max-tokens 0
```

Why cap a 1M window: every turn re-reads the whole context, so cost grows with the context size. On one machine, sessions grew to about 517k tokens before compacting; a 300000 compact window (compaction near 267.5k) with the handover about 40k before it keeps each turn's re-read well below that. This is a measured example from one machine, not a guarantee.

Codex: leave `model_auto_compact_token_limit` alone. If you do set it, the same rule applies: hand over before it, by at least one turn's growth (about 40000 tokens).

Context % comes from the best source available: the statusline's real
`context_window` figure (Claude), the rollout's `model_context_window` (Codex), else
a transcript estimate (`ANTIHALL_CONTEXT_WINDOW_TOKENS` overrides the window size). An
estimate with an unknown window gets only a soft advisory from the percent path (the
token ceiling still fires the directive). If a long autonomous turn never reaches a
new prompt, the Stop hook delivers the directive once instead. Before every compaction
`precompact-snapshot` writes a mechanical `PRECOMPACT-<n>.md` safety-net snapshot
next to the handovers (it never blocks compaction). Planned, not shipped yet: the PreCompact snapshot will also write a "since the last handover" delta (all user messages since the handover, commits and files, task changes, agent final reports), built mechanically with no model call. Today it writes only what is described here.

## Engine settings (`ah-engine`)

The per-hook switches above (`guards.*`, `safety.*`, `context.*`, ...) are honoured by the engine and by the Node hooks alike, so
`set` works the same with or without the engine. The engine's own tunables (limits, texts, rules, dispatch rows, `telemetry.enabled`,
`telemetry.retention_days`, per-entry `mode` on/shadow/off) are NOT `ah-engine settings` keys: they are plain files in the plugin's
`engine/` directory plus the engine's `config.toml`. Show them with `ah-engine config --json` (each value with its source),
validate an edit with `ah-engine config validate <file>`, restore a missing key with `ah-engine config heal`. A bad edit falls back
to the last-known-good copy, then the SHA-verified pristine copy in `engine/defaults.pristine/`, then Node.
The pristine copy uses generated bundles for non-pinned files and loose copies for the four pinned files. Maintainers regenerate
it with `ah-regen`; users edit the engine config layers. The automatic
engine download is opt-in: the setting `engine.bootstrap` (boolean, default false; `ah-engine settings set engine.bootstrap true`), or the env var `AH_ENGINE_BOOTSTRAP=1` (0 forces it off), which overrides the setting; without it the plugin's one shell file, `hooks/install.sh`, only prints one notice per session until you run `sh hooks/install.sh --download`. The crash-loop and roll-back switches are engine tunables too: `client.spawn_n` / `client.spawn_window_s` (daemon starts that stop respawning), `daemon.healthy_after_s` (uptime that makes a binary "known good") and `rollback.*` (`rollback.on_mismatch=0` turns the checksum roll-back off; `rollback.fail_n` / `rollback.fail_window_s` set how many wrapper failures count; the install lock has four more: `rollback.install_lock` (the directory of the one lock every writer of the engine binary shares), `rollback.lock_wait_s` (how long an install, ah-update roll-back or sha recording waits for it), `rollback.lock_hook_wait_s` (how long the hook wrapper's integrity check waits before skipping; a held lock never holds a session) and `rollback.lock_stale_s` (a lock held longer is broken; one whose holder is gone is broken at once); list them with `settings tunables rollback`. The start-up probe warm-up is `host_spawn.prewarm` (on by default), `host_spawn.prewarm_programs` (the interpreters whose version probe it runs) and `host_spawn.prewarm_timeout_ms`.

## Allow or block remote commands

Two plain lists in the engine config decide which remote commands (any binary: `gh`, `kubectl`, `firebase`, ...) the main thread may run:

- `command.remote_allow`: always runs in the main thread (shipped: gh issue/label/pr create, comment, edit, close, reopen).
- `command.remote_block`: always blocked, with an "irreversible or sensitive" reason (shipped: gh pr merge, release, repo edit/delete, secret, `gh api -X POST|PUT|PATCH|DELETE`).
- Block wins over allow. A command in neither list keeps the default rule (reads pass, mutations block).
- An entry is a command prefix: binary, then leading subcommand words (global flags like `-R owner/repo` are skipped), then optionally an option and its value (`gh api -X POST`).

Ask the user first: **this project or the whole machine?** The lists live in the engine's `config.toml` in the engine state directory (`ah-engine config --json` shows the effective value of every key and which file set it), which is machine-wide (user level); there is no per-project layer for these keys, so say so if they ask for project scope. Do not edit the plugin's `engine/defaults/` files.

Add and remove with four more lists in `config.toml`; the effective list is the shipped one, minus `*_remove`, plus `*_add`:

```toml
[command]
remote_allow_add = ["firebase hosting:channel:deploy"]
remote_allow_remove = ["gh pr create"]
remote_block_add = ["kubectl delete"]
remote_block_remove = ["gh secret"]
```

(Setting `remote_allow` / `remote_block` themselves replaces the shipped list outright; prefer add/remove.)

Check the result with `ah-engine config --json` and `ah-engine config validate <file>`.

## Resetting a setting

`"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings reset <section.key>` removes the
settings.json override for that one key, so the legacy source or schema default
takes over again.

## Scripting / non-interactive use

Every subcommand takes `--json`:
```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings show --json
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings get jev.enabled --json
"$HOME/.anti-hall/ah-engine/bin/ah-engine" settings set limitConserve.threshold 90 --json
```

## What this skill never does

- Never edits `~/.anti-hall/settings.json` (or any legacy config file) by hand —
  always through `ah-engine settings`.
- Never deletes a legacy config file (e.g. `~/.anti-hall/jev.json`) — anti-hall
  forward-migrates its values into `settings.json` once but always leaves the
  legacy file in place.
- Never invents a setting or value not in the schema — `ah-engine settings show`
  is the source of truth.

## Push cadence switches

`guards.pushCadence` (default on) warns when a push to a branch with an open PR is past `push_cadence.max_pushes_per_pr` (5) or within `push_cadence.min_gap_s` (120) seconds of the last; `guards.prSizeWarn` (default on) warns at `gh pr create` / `gh pr ready` above `push_cadence.pr_size_max_lines` (700) changed non-test lines; `guards.branchPushRate` (default on) applies the `push_cadence.branch_rules` list (entries `"<branch glob> <max pushes> <window seconds>"`, shipped empty); `guards.pushDenylist` (default on) holds an agent push to a branch matching the `push_cadence.deny_branches` globs (shipped empty); `guards.pushCadenceMetrics` (default on) counts them. A project file `<root>/.anti-hall/engine.toml` may only tighten the numbers and add list entries; skip entry `push-cadence`;
