---
name: anti-hall-engine-settings
description: "Use when changing or reading an anti-hall setting or switch, looking up an engine reference, or configuring the Jev classifier."
---

# Settings and Jev

Settings switches, the generated reference and the Jev classifier.

## Verbs

| Verb | What it does | Roles |
|---|---|---|
| `ah-engine auto-handover-config` | `<get [--json]\|set <1-99>\|off\|on\|nag on\|off\|nag-step <n>\|nag-quiet <n>\|max-tokens <n>>` Get or change the auto-handover trigger's settings: `get [--json]` (the resolved values and... | main, codex |
| `ah-engine config` | `[validate <file>\|heal\|set <key> <value> [--check] [--confirmed]\|reset <key> [--confirmed]\|undo <id> [--confirmed]\|apply\|history [--limit <n>] [--key <k>] [--verb <v>]]` Show the effective config and where each value comes from, validate a config file, or `heal` the... | main, codex, workspace, subagent (owner args: heal, set, reset, undo, apply) |
| `ah-engine describe` | `[--part <a,b,...>] [--coverage]` The engine's generated self-description for the dashboard and agents: the generated reference... | main, codex, workspace, subagent |
| `ah-engine docs` | `[--format md\|skill\|skill-list] [--host <host>] [--name <path>] [--out <file>]` Print the generated reference: every command, setting, metric, impact kind, check and error code | main, codex, workspace, subagent |
| `ah-engine finding-dedup` | `[--file <findings.json>]` Advisory duplicate-finding detector for the deadly-loop reviewers: reads a JSON array of... | main, codex, workspace, subagent |
| `ah-engine install-statusline` | `` Retired no-op kept for old invocations: prints that anti-hall no longer writes a command-backed... | main, codex |
| `ah-engine jev` | `<ask\|status\|scrub\|evidence>` The optional Jev lane (D34-D38): `ask` reads JSON requests, one per stdin line, and prints each... | main, codex, workspace, subagent (owner args: ask, evidence, arrival) |
| `ah-engine jev-report` | `[--json] [--days N] [--window 24h\|7d] [--by project\|session] [--project <name>] [--weekly] \| label <hash> [tp\|fp] \| prune-audit --days N` The Jev report of the /anti-hall:jev skill: per-integration calls, agreement, changed decisions,... | main, codex, workspace, subagent (owner args: label, prune-audit) |
| `ah-engine jev-setup` | `<status\|enable\|disable\|set-key\|bind-generic-key\|test\|mode\|review-due\|reviewed\|snooze> [--days <n>] [--transport vercel\|typesafe] [--fallback vercel\|typesafe\|none] [--role fallback] [--vendor vercel\|typesafe]` Activate, configure and inspect the opt-in Jev classifier: `status` (resolved settings, key... | main, codex |
| `ah-engine jev_sweep` | `` The scheduled Jev evidence sweep (the `jev_sweep` job): gathers the WaitKind, Loop and StepMap... | main, codex |
| `ah-engine phase` | `<set\|advance\|step\|agents\|update\|clear> [args]` Write or update the phase state the status line's phase bar shows: `set <code> <desc> <done>... | main, codex |
| `ah-engine settings` | `<show\|get\|set\|reset\|judge\|tunables\|trust-command-allow\|trust-edit-allow> [args] [--section <key>] [--all] [--confirmed] [--json]` Show or change any anti-hall setting: `show [--section <key>] [--all]`, `get <section.key>`,... | main, codex, workspace, subagent (owner args: set, reset, judge, trust-command-allow, trust-edit-allow) |
| `ah-engine statusline` | `(session JSON on stdin)` The two-line status line the host runs after each turn (L9a): reads the session JSON on stdin;... | main, codex, workspace, subagent |
| `ah-engine uninstall-statusline` | `[--user\|--project] [--purge-base]` Take an older anti-hall status line out of the host's settings: restores the saved original... | main, codex |

## Guards

- `jev-weekly-scorecard`: Stays silent when the weekly Jev scorecard notice cannot be due (Jev off, notice off, child...
- `jev-review-reminder`: SessionStart notices of Jev: the one-time legacy-key notice, the recommend-Jev notice (Jev off)...

## Switches

- `jev.dispatchTierDetectNoWorkspaces` = true: Also treat a repo as no-workspace when its CLAUDE.md / AGENTS.md says "no workspaces for real work"
- `jev.dispatchTierNoWorkspaceRepos` = "": Repos (directory basenames or absolute paths; "*" = all) where the Jev dispatchTier...
- `guards.failureNudgeFilter` = true: Cut root-cause-nudge noise: stay silent on expected exit-1 predicates (grep no-match, test,...
- `guards.failureNudgeHarmless` = true: Stay silent on a failure whose only error text is a shell glob/echo artefact (zsh no matches...
- `guards.failureRootCauseNudge` = true: Nudge toward root-cause analysis after a failure
- `context.protocolLevel` = "compact": Size of the verify-first and orchestration text anti-hall injects
- `jev.cascade` = true: Global kill switch of the Jev-first cascade
- `jev.cascadeShowJevAnswer` = true: Whether the model that re-judges an unsure Jev answer is shown Jev's answer and confidence...
- `jev.judgeBackend` = "api": How speculation-judge (jev.semanticJudge) reaches the model
- `jev.judgeModel` = "haiku": Model used for speculation-judge / jev-triage LLM calls
- `jev.speculationBackend` = "haiku": Which backend answers the semantic speculation question when jev.semanticJudge is on
- `jev.triageBackend` = "jev": Which backend labels mesh messages in `ah-engine jev triage`
- `context.verifyFirstSession` = true: verify-first-full (SessionStart): inject the full verify-first protocol (also re-injected after...
- `context.verifyFirstTurn` = true: verify-first (UserPromptSubmit): the short per-turn verify-first nudge
- `jev.semanticJudge` = false: Enable the semantic speculation-judge hook (off = hook no-ops)
- `jev.reviewAfterDays` = 7: Minimum days an integration must have sat in shadow mode before its shadow numbers are DUE for...
- `jev.recommendNoticeHeadless` = false: Allow the "Recommended: enable Jev" notice in non-interactive runs (claude -p / SDK, detected by...
- `jev.reviewMinDecisions` = 30: Minimum decisions logged for a shadow integration before its review is due — avoids nagging...
- `jev.recommendNotice` = true: Bold "Recommended: enable Jev" notice at SessionStart (once on first install, then at most every...
- `jev.reviewReminder` = true: Durable "time to review the Jev shadow numbers" SessionStart/doctor nudge (on by default — owner...
- `jev.weeklyNotice` = true: Once-a-week SessionStart scorecard notice naming one integration worth promoting or turning off...
- `jev.enabled` = false: Enable Jev (ANTIHALL_JEV=0 always force-disables regardless of this)
- `context.roleGuard` = true: engine-role-guard (PreToolUse Bash) and the ah-engine command line: refuse an engine verb the...
- `context.roleNote` = true: engine-role-note (SessionStart, SubagentStart): tell the session its role, the engine verbs it...
- `context.roleNoteShort` = true: engine-role-note: a subagent gets a one-line note (its role and the guide) instead of the full...

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
