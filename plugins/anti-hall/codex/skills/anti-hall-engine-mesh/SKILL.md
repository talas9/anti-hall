---
name: anti-hall-engine-mesh
description: "Use when you need to read workspace messages, unread counts or the per-project mailbox through the engine."
---

# Mesh

Read the workspace message store and mailboxes.

## Verbs

| Verb | What it does | Roles |
|---|---|---|
| `ah-engine mesh` | `<unread\|dump\|read <id>> [--db <devswarm.db>] [--since <n>] [--last <n>] \| roster --db <devswarm.db> \| room <create\|join\|leave> <name> \| room list \| send --room <name> --message <text> \| send --to admin --message <text> \| send --reply-to <seq> --message <text> \| <mesh verb argv>` DevSwarm mesh store (D45) | main, codex, workspace*, subagent (owner args: dump, skip, archive-ignore, archive-unignore, gate-intent, notice, archive, unarchive, merge, spawn, create, respawn, reap-orphans, reap-stale, reconcile-active, correct, nudge, archive-request, primary, register-primary, sync-ui, app-sync, retention, migrate-owner-keys, migrate, reconcile) |
| `ah-engine proj` | `<cwd> <put\|take\|len\|set\|setex\|get> [args]` Per-project state in hot.db: a mailbox (put, take, len) and key-value pairs (set, setex with a... | main, codex, workspace* |

## Switches

- `devswarm.wakeWatch` = true: devswarm-wake-watch monitor: wake an idle session the moment new mesh mail lands (the cron...
- `devswarm.wakeWatchCoalesce` = true: Coalesce wakes of a child workspace (GH #884): while the child has read none of its mail since...
- `devswarm.wakeWatchIdleSkip` = true: TOKEN SAVINGS (#39): a Primary with 0 LIVE (non-archived) child workspaces gains nothing from an...
- `devswarm.wakeWatchPollMs` = 2000: Poll interval (ms) for the wake-watch loop, clamped [250,60000]
- `devswarm.wakeWatchRewakeMs` = 600000: How long after a wake held mail waits before a still-undrained child is woken again,...
- `devswarm.wakeWatchWindowMs` = 4000: Coalesce window of a child workspace's wake-watch (GH #845), milliseconds: the first new-mail...
- `devswarm.tokenFreshMs` = 1800000: Maximum age in milliseconds of a known roster token sample
- `devswarm.wakeWatchRearmCooldownMs` = 1800000: Minimum gap between watcher arm orders, milliseconds
- `devswarm.tokenUnknown` = true: Show tok ? when a roster token source cannot be verified
- `devswarm.tokenOffsetToleranceBytes` = 4096: Maximum unsampled transcript bytes before roster tokens become unknown

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
