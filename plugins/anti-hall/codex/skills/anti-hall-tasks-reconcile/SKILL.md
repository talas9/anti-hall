---
name: anti-hall-tasks-reconcile
description: Reconcile the Codex task list with the anti-hall task store (log finished tasks, merge duplicates, re-rank, fill free window slots, rewrite the backlog line). Use at resume, when the list grows past the window, or when it holds legacy or unsorted tasks.
---

# anti-hall tasks reconcile for Codex

Task list rules (enforced at TaskCreate/TaskUpdate by tasklist-hygiene): at most `guards.taskWindowSize` (default 5) active tasks, all top priority, plus one backlog line `T-∞ Backlog: …` as the last slot; subjects are `T-<n> [P<0-3>] title` with `n` a stable task number (never renumbered); an in-progress task names its owner; blocked tasks and tasks waiting on the owner are saved in the backlog store, and up to `guards.taskWindowBlockedKeep` (default 2) of them stay visible in the window without taking an active slot, the rest leave it; the full list lives in `.anti-hall/tasks/store/<session>.json`; a TaskCreate that does not fit the window is saved there as backlog by the guard and answered `saved to backlog as T-<n> (<k> in backlog)` without refusing the create; rank the window by priority then stable task number when `guards.taskWindowPriority` is on, including the coordinator task, and move displaced tasks to backlog.


Changing these limits: `ah-engine settings set guards.taskWindowSize <n>` and `ah-engine settings set guards.taskWindowBlockedKeep <n>` (read back with `settings get <key>`, undo with `settings reset <key>`); the environment variables `ANTIHALL_TASK_WINDOW_SIZE` / `ANTIHALL_TASK_WINDOW_BLOCKED_KEEP` override the stored value. `guards.taskWindowPriority` switches priority ranking on or off.

Codex has no task tools and no task hook events, so no guard enforces these rules on Codex: keep them yourself in your
plan (`update_plan`), with the same subjects, and keep the store file in step by hand. A request beyond the active cap
is saved to backlog and reported as `saved to backlog as T-<n> (<k> in backlog)`. When priority ranking is on,
a new or saved P0 enters the plan before lower-priority work, including coordinator tasks.

## The store

`.anti-hall/tasks/store/<session>.json` in the project root:
`{"format": 1, "session", "from", "resumed", "tasks": [{"n", "p", "title", "state", "id", "owner", "blockedOn", "at"}]}`.
States: `window` (in the plan), `backlog`, `blocked` (backlog, waiting on something or the owner), `done`, `dropped`.
Never delete the file or an item: finished or dropped work keeps its state.
The Claude guard can project supported disk-backed native lists automatically; Codex maintains its plan manually.
Stores remain project-scoped: a shared native index owned by another project's store stops automatic projection
with a reconciliation notice while preserving the native records.

## Steps

1. Read your plan and the store (at resume: the predecessor's store named by the handover's session directory; copy it
   to this session's file, or import the handover's `state.md` `## Task list snapshot` table when there is none: `n`
   from the row's `T-<n>` or the next free number, `p` from its priority, P2 when none).
2. Finished: write each finished task's Cause/Fix/Verified entry in the history ledger
   (`.anti-hall/history/<date>/<session>.md`), set its store state to `done` and drop it from the plan.
3. Duplicates: keep the lower number; set the other to `dropped` and note the merge in the ledger.
4. Re-rank when `guards.taskWindowPriority` is on: order every `window` and `backlog` item by `p`, then `n`,
   including the coordinator task. The first `guards.taskWindowSize` that are not blocked are the plan's steps.
   The rest stay `backlog` in the store. When priority ranking is off, retain the existing window order and apply the size cap.
5. Backlog line as the last plan step:
   `T-∞ Backlog: <k> more (<a> P0, <b> P1) · next: T-<n> [P<p>] <title> · run $anti-hall-tasks-reconcile`.
6. Every in-progress step names its owner.
