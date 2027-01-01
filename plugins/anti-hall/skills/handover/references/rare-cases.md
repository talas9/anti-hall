# Handover reference (read only the section you need)

## Threshold

The order comes at the context point: the lowest of `autoHandover.pct` (70) percent of the real window, `autoHandover.maxTokens`
(400000) and a gap below the host's compaction point, so a 200K model hands over at 140K and a 1M model at 400K. Claude Code
compacts at `CLAUDE_CODE_AUTO_COMPACT_WINDOW` (else the model window) minus about 33.5k tokens; the point stays
`ctxbudget.handover_gap_tokens` (45000) below a stated compaction point, and 20000 below one that follows from the model window.
`ANTIHALL_AUTO_HANDOVER_PCT` overrides the percent. Saved settings are never edited. The auto-compact is refused
(`autoHandover.refuseAutoCompact`, default on). Change any of it with the `settings` skill.

`auto-handover` (UserPromptSubmit) gives the order; a long turn with no prompt gets it once at a Stop (`auto-handover-pause-nag`).
The current percent is in the statusline or in `~/.anti-hall/auto-handover/<session-id>.json` (`firedPct`). Write `auto-threshold`
as the trigger only when that file says `fired: true` or the order said so.

## Detail-file templates

```markdown
# State — <session-id> seq <N>
Branch: <name> | Clean/dirty: <status> | Last commit: <sha + subject> | Unpushed: <what>

## Done + Verified
- <claim> — evidence: `path:line`, `<command>` → `<real output>`

## NOT verified
- <gap, or "none">

## Task list snapshot
| id | subject | status | priority | blocked-by |

## Commands run
- `<command>` → `<result>`
```

`decisions.md`: `## <when> — <title>` / What / Why / Rejected alternatives.
`trials.md`: `## <attempt>` / Outcome / Why abandoned / Do not repeat.
`knowledge.md`: `## <doc or URL>` / what was taken / gotchas / is it the source of truth.

## Task list and memory index

- At most `guards.taskWindowSize` active tasks (default 5) plus the backlog line; `handover.taskListBudget` (12) applies only with
  `guards.taskWindow` off. Subjects at most `handover.taskSubjectMax` (60) characters; `n` is never renumbered.
- The full list lives in `.anti-hall/tasks/store/<session>.json`; notes and patches of a task in `.anti-hall/tasks/T-<n>/`. Never copy a GitHub
  issue's content. Open items and the `state.md` snapshot come from the store, not from a dump of the session list.
- Records are notes and patches: no apps, builds, dependencies, recordings, device backups or whole workspaces in `.anti-hall`.
- Whoever creates build output, simulators, worktrees, clones or temporary files removes them when the work ends, and only those.
- `MEMORY.md`: one line per entry, grouped by topic, within `handover.memoryIndexMaxLines` (100) and
  `handover.memoryIndexMaxChars` (12000). Never delete memory files; flag stale ones for the owner.
- Change limits with `ah-engine settings set <key> <value>`.
- The "ready to restart" declaration is refused while either is over budget or completed tasks are still listed.

## Size advice of `handovers done`

The handover is recorded first. Over `handovers.brief_max_bytes` without the session rules, or with a Markdown detail file missing
from the index, the answer says what to move where, once per handover file. It never refuses for that, and past the hard stop
it says nothing extra; a Code Mode worker gets no advice either.

## Resume and safety nets

`handover-resume` (SessionStart) points the next context at the newest handover of the last 7 days. For this session's own fresh
handover it injects the path plus `## Session rules (verbatim)` and `## Next action` (each capped); for any other it gives one
"reference only" line. `tasklist-guard` nudges once when work starts with no `resume-verified:` line, and marks a handover stale
when files changed after it.

`precompact-snapshot` (PreCompact) writes `PRECOMPACT-<n>.md` beside the handover before a compaction: git state, task snapshot,
the last user messages. It is mechanical, never a substitute, and never blocks.

`compact-advice-guard` (Stop) blocks a closing line nobody ordered or asked for below the context point; retract with a line that
starts `RETRACT — <why>`. `compact-declaration-guard` blocks new work after a "safe to compact" wording.

## Writing early

Write at task boundaries too, not only at the context ceiling, where a reset can itself fail. Background:
`https://github.com/talas9/anti-hall/blob/main/docs/KB-session-handover.md` and `KB-handover-research.md` beside it (in the
anti-hall repo only; name them as anti-hall's docs).

## Compact Instructions (optional)

A "Compact Instructions" section in `CLAUDE.md` steers every compaction summary:

```markdown
## Compact Instructions
Continuation state lives in the newest .anti-hall/handovers/<date>/<session>/HANDOVER*.md (and any newer PRECOMPACT-<n>.md beside it).
In the summary, name that path, keep every pending task and quote the user's session rules verbatim.
```
