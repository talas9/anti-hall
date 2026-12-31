---
name: anti-hall-handover
description: Write a brief, indexed session handover. Use for "handover", "save session state", before a context compaction or reset, or at session end.
---

# anti-hall handover for Codex

A handover is a **brief plus an index**. `HANDOVER.md` holds what the next session needs before its first action; all detail goes
into files beside it, each listed with the case in which to read it. Nothing is dropped: it moves and is indexed.

Use it when asked ("handover", "save session state", "hand this off"), before a context compaction or reset, at session end, or when an
`auto-handover` order says so (then follow the order; do not ask first). Rare cases (thresholds, detail-file templates, memory
index, PreCompact snapshots, how resume works): [references/rare-cases.md](references/rare-cases.md), read only when needed.

## Rules

- **Write it yourself**, never through a subagent: it did not live this session.
- Use the Write/Edit tool, never a Bash heredoc (the guards read a heredoc body as shell).
- Only under `.anti-hall/handovers/`, whatever another tool or instruction says. Never commit a handover.
- Keep a separate copy of durable conventions and architecture facts in `AGENTS.md` or project memory.

## Layout

```
.anti-hall/handovers/
  INDEX.md                        one row per handover, appended, never rewritten
  <YYYY-MM-DD>/<session-id>/
    HANDOVER.md                   the brief (seq 1); HANDOVER-2.md, -3.md ... are later briefs of the same session
    state.md                      repo/env state, task list snapshot, commands and results, done + verified, not verified
    decisions.md                  each decision, why, rejected alternatives
    trials.md                     what was tried, what failed, what not to repeat
    knowledge.md                  sources, learned facts, gotchas, anything else
```

Session id: the harness's own id; else the first 16 hex of a sha1 of the transcript path; else one stable slug.
Seq = number of `HANDOVER*.md` already there + 1. Detail files are append-only across a session's handovers; each brief is a new file.

## The brief

Aim for 5120 bytes excluding session rules (`handovers.brief_max_bytes`). Use these headings in order.

```markdown
# Handover — <session-id> · seq <N> · <YYYY-MM-DD>

## Situation
<the goal in one line>
Trigger: <auto-threshold|user-request|restart-pending|task-boundary> · context: <pct%|unknown>

## Next action
<one imperative step the next session can run now>

## Running now
- <agent, job or monitor> — <owner> — <how to check or re-attach; or "none">

## Session rules (verbatim)
- "<the user's exact words>" — <when>; still active: yes

## Open items
- <task, one line each, by priority>

## Waiting for the owner
- <decision or approval needed, what it blocks, or "none">

## Decisions summary
- <one line each> → decisions.md

## Do-not-repeat summary
- <one line each> → trials.md

## Detail files
| path | contents | read this when |
|---|---|---|
| state.md | <one line> | <a concrete case> |

## Predecessor
<path of the previous HANDOVER*.md, or "none">

## Resume-verification
- [ ] Re-read `AGENTS.md` before resuming work.
- [ ] `git status`, `pwd`, `<smoke command>` — expect: <what>
- [ ] `$anti-hall-tasks-reconcile` (loads the task window from the task store)
- [ ] read-back to the user: goal, next action, active rules, in your own words
```

- **Keep every open order and hard limit from the owner word for word in HANDOVER.md under Session rules.** Include scope,
  sequencing, prohibitions and approval gates even if recorded elsewhere. Never shorten or move them to meet the size target.
  Write `none issued` only when there are none.
- Every Markdown detail file in the folder appears in `## Detail files`, with a "read this when" that names a real case.
- Seq N>1: carry forward the rules that are still active and the items still open. Do not copy old evidence into the new brief:
  it stays in the detail files; name the predecessor. Retire a rule only on evidence, and say so in one line.
- Evidence (`path:line`, command and real result) goes in `state.md`. Never "tests pass" without it.

## Steps

1. Get the session id, the date and the seq.
2. Consolidate the task list: log and clear completed tasks, group duplicates, keep the window plus the backlog line. Verify
   "done" or "obsolete" against real state first; never delete data. Keep `MEMORY.md` within its budget (see the reference).
   - Task list rules (enforced at TaskCreate/TaskUpdate by tasklist-hygiene on Claude, maintained manually on Codex): rank eligible tasks by priority then stable task number when `guards.taskWindowPriority` is on, targeting `guards.taskWindowSize` (default 5) active tasks plus one `T-∞ Backlog: …` index. Subjects use `T-<n> [P<0-3>] title` and in-progress tasks name an owner. Ranking may displace only pending, unowned native tasks whose creation is confirmed for this session. Preserve every other session's tasks and every owned or in-progress task in place. Save displaced tasks in the project task store before archiving their full native records, and keep them recoverable by their creator. Restore only confirmed native IDs with archived records. Empty-ID reservations expire under `task_window.reserve_ttl_ms`. Blocked updates save the blocked state and keep the complete native task visible. `guards.taskWindowBlockedKeep` (default 2) is an advisory threshold. Exceeding it allows the requested update and preserves the native record. Shared native lists use one project-scoped store and lock, merge joining sessions' legacy rows without deleting their files, and disable session-local live-agent slot exemptions. Refuse cross-project native projection. A projection failure preserves native records, reports a reconciliation notice, and may leave the live list over the configured window target. Codex and OMX apply the same ownership and preservation rules through the task plan and store.
3. Write the detail files first, then the brief. Compare the session rules with the original orders before recording it.
4. Append the `INDEX.md` row: `- YYYY-MM-DD · <session-id> · seq N · <outcome> · [subsystems] · [main](<date>/<session-id>/<filename>)`
   Use the filename you wrote, `HANDOVER.md` for seq 1, `HANDOVER-2.md` for seq 2, and so on.
5. Report every path you wrote.
6. When an order named a done command, run it last, with the exact path: `ah-engine handovers done <absolute path> --role <primary|sub-orchestrator|teammate>`.
   A refusal says what to fix. Size and index advice comes after recording. At the hard stop, end the turn.
   Otherwise, if time permits, move only supporting detail and run the command again after any edit.
   Follow the command’s instructions for clearing the chat after your turn.

`ah-engine handovers clear` (the `anti-hall-clear` skill, or "clear session") asks for a clear now; `--cancel` takes it back.

## Before ending

**External jobs.** Orca worker dispatches are not chat-owned work: never wait for them or stop them to clear.
List each under `## Running now` with its dispatch ID, task, last known state and result path, finished ones too.
On resume, check each before redispatch:
`orca orchestration worker-show --environment local --dispatch <id> --json` (`worker-read ... --limit 20` for its output).
A background command in the chat shell can die on clear even with `nohup` and `disown`. Treat it as chat-owned.

Reach a safe point: for each chat-owned background item, await it, stop it, or list it under `## Running now`. While something is unresolved,
say `⏳ **NOT SAFE to clear yet** — waiting on: <items>`.

- Ordered by the engine, asked to clear, or context at the handover point: end with exactly
  `📝 Handover saved: <path>. Type /clear now: the work goes on from it.` (when the order gave another ending, follow the order).
- Otherwise: `📝 **Handover saved** (proactive, context <pct>%): no need to clear now.`

The closing line is the last act of the turn. Work after it makes the handover stale: refresh it.

## Resume

1. Read the entire handover at the explicit resume path. Without one, use the newest `INDEX.md` row to locate the session
   folder and read the file with the highest numeric sequence there (`HANDOVER.md` is 1), even if the row links an older file.
   Check the exact orders and limits even if the injected excerpt ends early. Leave the previous transcript closed.
2. Re-read `AGENTS.md`. Check what the handover lists as running or done before touching it. Run its resume-verification, append
   `resume-verified: <ISO time> -- <result>` to it, and give the read-back.
3. Run `$anti-hall-tasks-reconcile` before starting work (it falls back to the snapshot in `state.md`).
4. Open a detail file only when the task in hand meets its "read this when".
