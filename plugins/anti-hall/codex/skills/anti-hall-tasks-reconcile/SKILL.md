---
name: anti-hall-tasks-reconcile
description: Reconcile the Codex task list with the anti-hall task store (log finished tasks, merge duplicates, re-rank, fill free window slots, rewrite the backlog line). Use at resume, when the list grows past the window, or when it holds legacy or unsorted tasks.
---

# anti-hall tasks reconcile for Codex

Task list rules (enforced at TaskCreate/TaskUpdate by tasklist-hygiene on Claude, maintained manually on Codex): rank eligible tasks by priority then stable task number when `guards.taskWindowPriority` is on, targeting `guards.taskWindowSize` (default 5) active tasks plus one `T-∞ Backlog: …` index. Subjects use `T-<n> [P<0-3>] title` and in-progress tasks name an owner. Ranking may displace only pending, unowned native tasks whose creation is confirmed for this session. Preserve every other session's tasks and every owned or in-progress task in place. Save displaced tasks in the project task store before archiving their full native records, and keep them recoverable by their creator. Restore only confirmed native IDs with archived records. Empty-ID reservations expire under `task_window.reserve_ttl_ms`. Blocked updates save the blocked state and keep the complete native task visible. `guards.taskWindowBlockedKeep` (default 2) is an advisory threshold. Exceeding it allows the requested update and preserves the native record. Shared native lists use one project-scoped store and lock, merge joining sessions' legacy rows without deleting their files, and disable session-local live-agent slot exemptions. Refuse cross-project native projection. A projection failure preserves native records, reports a reconciliation notice, and may leave the live list over the configured window target. Codex and OMX apply the same ownership and preservation rules through the task plan and store.


Changing these limits: `ah-engine settings set guards.taskWindowSize <n>` and `ah-engine settings set guards.taskWindowBlockedKeep <n>` (read back with `settings get <key>`, undo with `settings reset <key>`); the environment variables `ANTIHALL_TASK_WINDOW_SIZE` / `ANTIHALL_TASK_WINDOW_BLOCKED_KEEP` override the stored value. `guards.taskWindowPriority` switches priority ranking on or off.

Codex has no task tools and no task hook events, so no guard enforces these rules on Codex: keep them yourself in your
plan (`update_plan`), with the same subjects, and keep the store file in step by hand. A request beyond the active cap
is saved to backlog and reported as `saved to backlog as T-<n> (<k> in backlog)`. When priority ranking is on,
a new or saved P0 enters the eligible plan before lower-priority work. Preserve owned and in-progress work
and tasks created by another session when reconciling a shared plan.

## The store

`.anti-hall/tasks/store/<session>.json` in the project root, one store per session from every folder (a linked git
worktree's store is in the main checkout; `~/.anti-hall/task-window/<session>.root`, when present, names the root):
`{"format": 1, "session", "from", "resumed", "tasks": [{"n", "p", "title", "state", "id", "owner", "blockedOn", "at"}]}`.
States: `window` (in the plan), `backlog`, `blocked` (backlog, waiting on something or the owner), `done`, `dropped`.
After a resume add a new task at once, under a number above every one in the store and the predecessor's; saved rows not
loaded by then wait in the `backlog`. Never add a saved task under a new number.
A saved row is loaded by its number and exact title (letter case, spaces and closing punctuation aside); a row merged
from an older store of the session may carry
`otherTitle` (its title there), `wasId` (the task id it had) and `keptAt` (the file with its
full record: use its description when you load the task; the Claude guard puts such a task back whole when it can).
Never delete the file or an item: finished or dropped work keeps its state.
The Claude guard can project supported disk-backed native lists automatically; Codex maintains its plan manually.
Stores remain project-scoped. Cross-project native projection is refused before any removal, including when
no backlog index exists. Projection failure reports a reconciliation notice and preserves native records, so
the native list may exceed the window target. Shared lists disable session-local live-agent slot exemptions.
Full native records are kept under the project's `task_window.native_archive_dir` (default
`.anti-hall/tasks/native/<store-key>/<native-id>/`). Legacy native-list archives are eligible for automatic restore only with an active archive marker.
Unmarked legacy records remain preserved for explicit owner recovery.
Only a confirmed native ID with an active full archived record can be restored. Empty-ID reservations expire under
`task_window.reserve_ttl_ms`. Each joining session's legacy rows are merged while its source file is preserved. Imported rows keep a `recoveryStore` pointer to their original store
and require reconciliation by their original owner. Imported legacy rows carry no native mutation authority
when the original list identity is unknown.

## Steps

1. Read your plan and the store (at resume: the predecessor's store named by the handover's session directory; copy it
   to this session's file, or import the handover's `state.md` `## Task list snapshot` table when there is none: `n`
   from the row's `T-<n>` or the next free number, `p` from its priority, P2 when none).
2. Finished: for each finished task created by this session, write its Cause/Fix/Verified entry in the history ledger
   (`.anti-hall/history/<date>/<session>.md`), set its store state to `done` and drop it from the plan.
3. Duplicates belonging to this session: keep the lower number, set the other row's store state to `dropped` with
   `archived: true` (kept, never deleted, so no guard reads it again), and note the merge in the ledger. When both are
   plan steps, merge the other one's notes into the kept step and drop the other from the plan (a step left in the plan
   is saved again). Preserve every task created by another session.
4. Re-rank eligible pending, unowned items by `p`, then `n` when `guards.taskWindowPriority` is on.
   Preserve owned or in-progress work and every task created by another session. The first eligible items that fit
   `guards.taskWindowSize` enter the plan and the rest stay `backlog`. Protected work can exceed the target.
   When priority ranking is off, retain eligible window order. Keep each displaced task recoverable in its owner's
   store. Restore a native task only from its full archive with a confirmed native ID.
5. Backlog line as the last plan step:
   `T-∞ Backlog: <k> more (<a> P0, <b> P1) · next: T-<n> [P<p>] <title> · run $anti-hall-tasks-reconcile`.
6. Every in-progress step names its owner.
