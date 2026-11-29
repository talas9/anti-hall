---
name: anti-hall-engine-github
description: "Use when committing, pushing, merging or releasing and a git or merge guard applies."
---

# Git and GitHub

Git, merge and release guards.

## Verbs

| Verb | What it does | Roles |
|---|---|---|
| `ah-engine gh` | `<status\|segment\|poll> [--cwd <dir>] [--force]` GitHub realtime (feature #20, independent of DevSwarm): `status` prints, from the state file... | main, codex, workspace, subagent (owner args: poll) |
| `ah-engine gh_poll` | `` The scheduled GitHub realtime tick (the `gh_poll` job): notices pushes, polls the followed repos... | main, codex |

## Guards

- `git`: Port of the git-guard hook: blocks force pushes, remote ref deletion, AI self-credit in commits,...
- `merge-side-pick`: Advisory: a push after a conflict was resolved by taking one side wholesale, with no test run since
- `git-audit`: Block after a Bash call: a commit git wrote in the last 15 minutes (reflog) carries an AI...
- `merge-gate`: Opt-in false-done backstop: answers every Bash call natively, including the block of an...
- `gh-rt-advisory`: Advisory (UserPromptSubmit, engine-only): tells a session about GitHub edges in its repo, once...

## Switches

- `guards.gitAliasResolve` = true: SAFETY (confirm to change)
- `guards.gitCommitAudit` = true: Switch for the authoritative post-call commit check (PR #469): off lets a commit with an AI...
- `guards.gitCommitExpansionCheck` = true: Switch for the unresolved-shell-expansion check on inline commit messages (GH #457): off lets a...
- `safety.gitGuard` = true: git-guard: block force-push and AI self-credit in commits and gh pr/issue/release bodies
- `guards.gitGuardHeredocData` = true: git-guard: a heredoc whose consumer is not a shell is data, so its body is not scanned as commands
- `guards.gitPushCreditCheck` = true: SAFETY (confirm to change)
- `guards.gitPushCreditScope` = false: git-guard: read only the commits a push sends (its refspec sources, or HEAD) for the pre-push...
- `guards.gitReusedMessageCheck` = true: SAFETY (confirm to change)
- `guards.mergeGateClearStep` = false: On a merge command after an unresolved self-hedge, the block names the hedge phrase, says no...
- `guards.mergeGate` = false: Enable merge-readiness gate checks before merging
- `guards.mergeSidePickAdvisory` = true: merge-side-pick (PostToolUse + PreToolUse Bash, Claude and Codex): records a conflict resolved...
- `guards.shipitGate` = false: Enable the ship-it workflow gate
- `guards.gitignoreHint` = true: One-time (per project, every 7 days) SessionStart reminder to git-ignore `.anti-hall/` when it...

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
