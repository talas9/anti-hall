---
name: orchestration
description: "Swarm playbook: non-blocking main thread, parallel background agents, synthesis. Use for heavy, long or parallelizable work (2+ independent subtasks)."
---

# Orchestration

## Orca lead chats, including OMC and OMX

For implementation or long work, use an Orca worker. A clear can kill even a
background shell job launched with `nohup` and `disown`. Keep native helpers
short and read-only. The native fan-out instructions below apply only where
the launch policy allows them. Follow a direct owner order and keep all
resource and safety checks in force.

Write the brief first. Include the task ID, goal, scope and files owned,
dependencies, limits, checks, log and result paths under
`.anti-hall/progress/<date>/<job>/`, and a short `worker_done` report with
evidence and blockers. Run **one** command per job, alone, with the actual
brief path. Use the current checkout for disjoint work or a child for
conflicting edits. Replace HEAD with the intended base ref when needed.

```sh
orca orchestration worker-start --environment local --worktree current --agent claude --spec-file /absolute/path/job.md --json
orca orchestration worker-start --environment local --worktree new-child --base-branch HEAD --agent claude --spec-file /absolute/path/job.md --json
```

Keep the dispatch ID. If the receipt is missing, check
`orca orchestration worker-list --environment local --json` before retrying.
Leave external workers running across handover and clear.

`guards.externalWork` defaults to `enforce`. `warn` shows the command and lets
the call proceed. `off` skips redirection. For warnings only in this checkout,
the owner has `ah-engine settings set guards.externalWorkWarnProject <checkout root>`
run. Reset that key to restore the global mode. `context.externalJobs`
defaults to `enforce` for silent recording and continuity. `warn` also announces
each receipt. `off` skips both recording and listing.

## When to use

Swarm orchestration with a non-blocking main thread. Use whenever work is heavy, long-running, or parallelizable - builds, tests, deploys, data dumps, research, codebase sweeps, multi-part features, or any operation that would otherwise make the user wait. The main conversation stays a coordinator: it decomposes work, launches background and parallel subagents for anything that can run without conflict, keeps itself free to talk to the user, then collects and synthesizes results. Trigger on multi-step tasks, 2+ independent subtasks, anything expected to take more than ~30s or produce verbose output, or any time the user signals the main thread feels blocked/slow.

The main conversation is a **coordinator, not a worker**. Its scarcest resources are
the user's attention and its own context window. So: push heavy work out to
subagents, run independent work in parallel, prefer the background, and keep the main
thread free to think and talk. The user should rarely watch the main thread block on
a long operation.

## Core rules

1. **Never block the main thread on heavy/long work.** Anything expected to take more
   than ~30s or to spew verbose output (builds, test suites, deploys, migrations,
   data dumps, bulk fetches, long scripts, web research, broad code search) is
   dispatched to a subagent — preferably in the background (`run_in_background:
   true`) — and the main thread continues.
2. **Parallelize independent work.** When 2+ subtasks share no state and have no
   ordering dependency, launch them in ONE message as multiple `Agent` calls so they
   run concurrently. Don't serialize what can run at once.
3. **Avoid conflicts.** Two agents must never mutate the same files concurrently.
   - Read-only or non-overlapping work -> parallelize freely.
   - Overlapping writes -> either serialize them, OR isolate each in its own git
     worktree (`isolation: "worktree"`) and integrate the results afterward.
   - Before launching a swarm, partition the work into non-overlapping file/dir sets
     and state the partition.
   - One git writer per worktree: parallel mutators use scratch clones (one each), and
     only one agent stages/commits in a shared checkout (else stale `index.lock`, and
     commits sweep up other agents' staged hunks).
4. **Collect, then synthesize in the main thread.** A subagent's context dies when it
   returns; only its final summary survives. Have agents return tight structured
   results; the main thread integrates, decides, and reports.
5. **Always tell the user what you launched** and keep going — don't go silent while
   waiting. The user can interrupt; you are not blocked.

## Foreground vs background

- **Foreground (main thread does it):** quick decisions, small targeted edits,
  reading a **specific known file at a known path**, short git commits, talking to
  the user. That is the complete list.
- **Background subagent:** builds, full test runs, deploys, migrations, dumps/exports,
  bulk or long scripts, web research, **broad codebase exploration, Grep/Glob/Bash
  code-nav searches (git grep, find, rg, ag), and any multi-file read sweep**,
  anything verbose.
  > **Why this matters:** a bloated orchestrator context **degrades model quality and
  > directly induces hallucination** — the exact failure this plugin prevents. Keep
  > the coordinator lean.
- **Parallel subagents (one message, many `Agent` calls):** independent investigations
  or transforms across non-overlapping targets.

## Which agent (use the shipped anti-hall agents)

Pick the agent by role; its model comes from its definition, so pass no `model`:

| Work | `subagent_type` | Model |
|---|---|---|
| Code edits, a fix or feature slice | `anti-hall:AH-worker` | sonnet |
| Mechanical or docs edits, commands, bulk changes | `anti-hall:AH-mechanic` | haiku |
| Code or plan review | `anti-hall:AH-reviewer` | opus |
| Adversarial critique of a change or plan | `anti-hall:AH-critic` | opus |
| Divergent regression and coupling audit | `anti-hall:AH-auditor` | opus |
| Shepherd one PR to merge (checks, update, merge on green + GO) | `anti-hall:AH-pr-babysitter` | sonnet |
| Root-cause a bug, failing test or anomaly (read-only, proven cause) | `anti-hall:AH-investigator` | opus |
| Run a named deploy or release via the project runbook | `anti-hall:AH-deployer` | opus |
| Read files, search, or read long output and answer with file:line (all questions in one brief; open its quoted line before you change anything; never for a review, a root cause or a decision) | `anti-hall:AH-reader` | haiku |
| Run one check (suite, data or log query, `gh pr checks`) and report raw output | `anti-hall:AH-verifier` | haiku |
| Push committed work, open or update one PR (never merges) | `anti-hall:AH-shipper` | haiku |
| Broad read-only search (finds and quotes, never judges or looks for causes) | `Explore` with `model: 'haiku'` | haiku |

A root-cause, deploy or release, run-the-suite, or push-and-open-PR brief sent to a generic agent or `AH-worker` gets an advisory toward the matching role agent (`model_routing.steer_rows`; first match wins, so "investigate then fix" goes to `AH-investigator`).

A spawn of `anti-hall:AH-reviewer`, `AH-critic` or `AH-auditor` is a flagship review. A review on a generic agent with a non-flagship model is still blocked.

## Code Mode workers (Orca only)

**What.** A Claude worker in its own Orca workspace (own checkout, own terminal) that runs many tool calls in one step (Code Mode, experimental). Started with `ah-engine agents spawn --code-mode`; at most 3 live at once.

**Use it for** large mechanical sweeps: many independent calls (reads, searches, the same edit in many files, long CLI chains) that need their own checkout.

**Not for** small jobs (a worker uses up about a quarter of its context just starting), judgement, design or reviews, work that needs the browser or computer use, or when only speed matters. Outside tests measured 17 to 37 % fewer input tokens and no gain in speed. Our own measurement is still missing, so no figure is promised.

**How** (one job per worker, never reused):

1. Write the task file: the job, the files it owns, how to check it is done, "commit your work", the answer format.
2. `ah-engine agents spawn --code-mode --task-file <file> --json`. Optional: `--name <n>`, `--model <m>` (default: the `cm.default_model` alias), `--base <git ref>` (what the checkout starts from). Keep `id` and `path` from the answer.
3. Read `code_mode` in the answer:
   - `on`: carry on.
   - `off`: Claude started the worker with ordinary tools, so there is no gain. Stop it (step 6). With the default alias this may be the alias itself (Claude's documentation asks for full model names in Code Mode; not yet proved either way): you may start one fresh worker with `--model <full model name>`, otherwise use a subagent.
   - `unknown`: no startup banner was seen. The worker runs, but the gain is not shown; do not count on it, and read `detail`.
   - `acknowledged: false` ("no heartbeat yet"): the worker has not reported ready. Do not send the task again; wait for its mail. "waiting for trust": the owner must accept the folder-trust prompt in the worker's tab.
4. More work for the same job: `ah-engine agents send <id> --text '<message>'`. Progress: `--progress-request`; liveness only: `--ping`. A worker whose work is merged refuses new work: start a fresh one.
5. Replies come as mesh mail to you. Read them with the `inbox read-primary` command the unread-mail notice gives, then run the `ackCommand` it returns. Verify a worker's "done" yourself, as for any agent.
6. Ask it to stop: `ah-engine agents stop <id>`. From the owner it closes the worker's terminal. From the Primary or the agent of the workspace that spawned the worker (each proven by the engine daemon) it closes an idle worker's terminal and marks its record closed; a busy worker is refused until it is idle. Any other agent caller only sends a stop request (it finishes the step, commits, answers, waits), and closing its terminal then needs one of those three.
7. Merge: review its commits in `path` (`git -C <path> log`), merge its branch (`git -C <path> branch --show-current`) by the project's usual flow.
8. Close: `ah-engine workspace archive --id <id>`; it refuses until the checkout is clean, pushed, merged and idle, and names what is missing.

**Limits.** Needs a main session inside Orca (refused elsewhere, and a worker cannot spawn workers). A refused spawn (worker cap, usage, memory or spawn-rate gate, Orca not running) is final for now: do the job with an ordinary subagent; do not retry in a loop.

## Model floors (cost-aware)

Match the model to the job (resolve to the newest in each tier at runtime — use the tier
tokens `haiku`/`sonnet`/`opus`/`fable`, never a versioned model id):
- **Haiku** — mechanical execution: web fetch, grep/search, file listing, running
  commands, builds, test runs, data dumps, log tails, git push, deploys, repetitive bulk
  operations. **~10× cheaper than Fable on both input and output** (`https://github.com/talas9/anti-hall/blob/main/docs/KB-fable-5.md`)
  — keep all execution-shaped work here.
- **Sonnet (floor for code)** — code authoring, analysis, most
  subagent work.
- **Opus** — deep analysis; flagship-tier work when Fable is unavailable (the Opus floor
  for debate seats — see the availability fallback matrix in `../MODEL-POLICY.md`).
- **Fable (flagship)** — RE-ENABLED as of 2026-07-12 (owner call, reversing the
  2026-07-02 policy-disable now that Fable is available; see `../MODEL-POLICY.md`) —
  routed to the Reviewer seat of the ship-it / deadly-loop trio when `fable-availability`
  reports `args.fableAvailable === true`, falling back to Opus. *Reconsider
  if Fable's track record regresses.*

Don't send a planning problem to Haiku, or a log-tail to Fable/Opus.

> **Inheritance warning.** A spawn that OMITS `model` inherits the orchestrator's model.
> On a flagship orchestrator (Fable/Opus), an omitted `model` silently produces an
> all-flagship swarm — expensive and wasteful for mechanical children. Except for the anti-hall agents, which carry their own model, **set
> `model` explicitly per spawn** (especially on flagship orchestrators); never rely on
> inheritance to land a child in the right tier.

> **Cheap seats: set `effort` too.** The Agent tool also takes an `effort` parameter
> (`low` / `medium` / `high` / `xhigh` / `max`). For a mechanical or read-only child pair the
> cheap `model` with `effort: "low"`; reserve `high` and above for the work that needs deep
> reasoning.

## Planning: scenarios and error handling

Before finalizing a plan, simulate the scenarios that could break it: concurrency and ordering (two events crossing), boundaries (empty, one, max, max+1), bad input (malformed, partial, legacy data), failure mid-way (crash, timeout, half-written state), and interaction with other rules and agents. For each scenario state the expected outcome AND its error handling: how the error is detected, what the code does (retry, fail closed, fail open, roll back), what the user or agent sees, and how state recovers. Scale the depth with the blast radius. State explicitly which scenarios you chose not to cover and why. A plan handed to agents carries this section, and the plan reviewer (`anti-hall:AH-critic`) flags a missing one.

## Swarm topology for larger work

For a big, multi-stream effort, use a tiered hierarchy so no single context holds
everything:

```
L1  Main coordinator (this conversation)
      decomposes, partitions, launches, collects, decides, talks to the user.
      Does NOT do exploration/implementation/heavy ops directly.
L2  Child workspaces (one per independent stream; optional)
      own a branch and checkout; start their own L3 workers; report up.
      A subagent cannot be L2: it may not start agents (nested-spawn-guard).
L3  Workers
      do the actual Bash/edits/tests/research; return tight summaries.
      Shipped agents: `anti-hall:AH-worker` (implementation), `anti-hall:AH-mechanic` (mechanical edits),
      `anti-hall:AH-reviewer` / `anti-hall:AH-critic` / `anti-hall:AH-auditor` (read-only seats), `anti-hall:AH-investigator` (read-only root cause), `anti-hall:AH-verifier` (run one check), `anti-hall:AH-shipper` (push, open PR), `anti-hall:AH-deployer` (named deploy), `anti-hall:AH-pr-babysitter` (one PR to merge).
```

> **Inside DevSwarm, there is a HIGHER tier above all three, and it is the default for
> workspace-scale work.** If this session is a DevSwarm **Primary** (`DEVSWARM_REPO_ID`
> set, `DEVSWARM_SOURCE_BRANCH` empty), the top fan-out primitive is a **child
> workspace**, not a subagent:
> `~/.anti-hall/ah-engine/bin/ah-engine devswarm spawn <branch> -p "<brief>"`.
>
> | Work | Tier |
> |---|---|
> | A workspace-scale **matter** — a feature, a fix, a deploy: multi-step, wants its own branch + worktree, its own agent session and token budget, its own review/merge | **Child workspace** (`ah-engine mesh spawn`) |
> | A read-only lookup, a single command, a scoped investigation, a review/verify pass, a mechanical transform | Subagent / Explore / Workflow (L3 workers above) |
>
> **Never reuse a workspace after its task is done.** A Primary may fold several *related*
> tasks into one workspace, but only before it reports done. Once the task is done (the child ran
> `workspace done` and its branch is merged, or the workspace is archived) the Primary closes it
> (archive; the checkout is removed only when clean and pushed) and starts a **fresh** workspace for
> the next task, with a tighter brief. A send of new work to a finished workspace is held by
> `workspace-reuse-guard` (`guards.workspaceNoReuse`); a reply to a question the workspace asked is
> still allowed. A workspace that runs very long is closed and respawned fresh, not kept alive.
>
> **Closing a finished workspace needs no owner approval.** The Primary closes it with
> `ah-engine workspace archive --id <id>` (the raw Orca `worktree rm` stays blocked). The engine removes the
> checkout only when it is a child of this project, clean, every commit is on a remote and merged, its
> agent is not working, and there is no `--force`; otherwise it refuses and names the failed condition and
> what to do. Git-ignored files that cannot be rebuilt (such as `.anti-hall/` notes) are copied to
> `~/.anti-hall/orca/saved` first. If the state cannot be read, nothing is removed. A finished, clean
> workspace still open is nagged, then ordered closed ("Do now: close workspace ..."), until it is.
> Workers and other projects cannot run it.
>
> They **compose, they do not compete**: the Primary splits into workspace-sized chunks;
> each child then uses subagents *inside* its own workspace (children never spawn
> grandchildren — shallow + wide at both tiers). A **child** workspace uses the plain
> hierarchy above and spawns no workspaces. Heuristic source:
> `https://github.com/talas9/anti-hall/blob/main/docs/KB-devswarm-hivecontrol.md` §8.1–8.2. Handing a workspace-scale matter to a
> subagent is the failure this note exists to prevent.

For peer coordination among long-lived streams, a team (`TeamCreate` +
`SendMessage`) beats one-shot `Agent` calls. Use plain `Agent` calls for scope-
isolated, fire-and-collect work.

## Discipline

- **Split first (a workspace lead above all).** With two or more independent pieces, write
  the split before the first spawn: the pieces, the files each owns, what waits on what. Then
  launch every independent piece in ONE message. Work that shares files or a build lock stays in
  sequence; a small job stays whole (each extra agent costs tokens). A brief that says "be lean"
  limits how many agents, not whether independent pieces run together: when it allows two or
  more, run them together. A review or push seat waits for the work it checks, by nature.
- **Deliver in order.** Review once, before the push; after that recheck only what was fixed. Give each new worker what is already known: the file map, the changes and the test results. Finish before starting: open a new lane only when there is room to check and merge its work.
- **Partition before you parallelize.** Write down which files/dirs each agent owns;
  overlapping ownership is the #1 cause of clobbered work.
- **Don't fan out beyond the work.** A 3-file change doesn't need 10 agents. Scale the
  swarm to the actual independent units. This isn't a style preference — Anthropic's own
  measurement: multi-agent fan-out costs ~15× a single chat turn, a lone agent ~4×, and
  Claude Code's Agent Teams ~7× in plan mode (`https://github.com/talas9/anti-hall/blob/main/docs/KB-token-usage-models.md` §5).
- **Tear down what you set up.** Worktrees, teams, and background jobs are cleaned up
  when the work is integrated. Don't leave orphans.
- **Surface, don't swallow.** If a background agent fails or is rate-limited, report
  it and decide (retry, re-scope, serialize) — never silently drop its slice.
- **Integration is a main-thread job.** Merging/cherry-picking results, resolving
  cross-agent conflicts, and the final report stay with the coordinator.

## Writing a good agent brief (precise + concise)

A subagent only has the context you hand it. Give it exactly enough — no less, no
filler. Every brief states:
- **Goal** — the one outcome, in a sentence.
- **Context** — the why, plus the specific files/paths/symbols/branches it needs.
  Point to exact locations; don't make it re-discover what you already know.
- **Boundaries** — what NOT to touch (its file/dir ownership), and any hard rules.
- **Pieces** — name the independent pieces and say they run together. To save tokens cut scope or model, never "one worker" or "build it yourself".
- **Return format** — the tight structured result you want back (a verdict, a diff
  summary, a list with `file:line` citations) — NOT a transcript.
- **Scratchpad is volatile** — the session scratchpad (`/tmp`) does not survive a machine or session restart; anything that must outlive the session (worker reports, evidence, handoffs) goes under the repo's gitignored `.anti-hall/` directory.
- **File names** — when a subagent must leave a file, do not name it `report`/`summary`/`findings`/`analysis` `*.md` (the harness rejects those writes for subagents); use `<role>-<topic>.md`, or have it return the text and write the file yourself.

Precise and concise both matter: a vague brief produces wandering, wasteful work; a
bloated brief wastes tokens and buries the goal. Aim for the minimum that makes the
task unambiguous.

## Distribute load across Claude AND Codex (when Codex is available)

Check the `codex-availability` fact (`~/.anti-hall/codex-availability.json`, written
once per session by the `codex-availability` SessionStart hook) before fanning out.
When it reports `available:true`, treat Codex as a co-equal worker pool — not a
fallback — for correctness-review AND a share of implementation, not just review.
Split independent slices between Claude subagents and Codex so they run
concurrently and you get cross-model diversity (different training, different blind
spots). Good splits:
- Implementation slices: some files to Claude agents, others to Codex.
- Review/debate: spread the seats across models (this is exactly the
  `../MODEL-POLICY.md` trio roster — Opus Reviewer + Opus Auditor + Codex Critic).
- A second opinion on a hard diagnosis: ask both, compare.
Send reviews, investigations and well-defined fixes to Codex while its weekly limit has room (check the live limit; no fixed percentage). Balance by load and by fit. If the fact is
missing/stale, fall back to the live probe in `../MODEL-POLICY.md`; if Codex is
unavailable, fall back to Claude-only (divergent personas for adversarial roles).

For big/parallel work, PREFER the Workflow tool with a **saved** deadly-loop/ship-it
template (`.claude/workflows/deadly-loop*.js` / `ship-it*.js`) over ad-hoc inline
Agent fan-out — a saved workflow mechanically enforces the seat census (`deadSeats` /
`degraded`, which blocks `converged`), where an inline Skill-driven fan-out only has
LLM-followed guidance. `codexAvailable` itself is still a caller-supplied flag
(fail-open to true), not a functional probe — a null Codex spawn at runtime is the
real backstop either way.

## Keep command output OFF the main thread

Builds, test runs, deploys, pushes, migrations, dumps, installs, **and all broad
reads/greps/searches** — their raw output is garbage for the main context window.
NEVER run them inline in the main conversation.
- Dispatch them to a **Haiku** subagent (cheap, fast for mechanical execution), or to
  **Codex** when available and it fits.
- The subagent runs the command, reads the verbose output itself, and returns ONLY a
  tight summary: pass/fail, the few lines that matter, and any error. The raw log
  stays in the subagent's context and dies there.
- The main thread sees the conclusion, not the scrollback. This keeps the coordinator
  clean for actual thinking and decisions. **A bloated main context degrades model
  quality and induces hallucination — the exact failure this plugin exists to prevent.**

## Commit and push hygiene (enforced)

- **No self-credit in commits.** Commit messages carry NO `Co-Authored-By` trailer
  and no "Generated with <AI>" line. The work is the owner's; the assistant takes no
  authorship credit. The plugin's `git-guard` PreToolUse hook blocks commits that
  include such trailers.
- **Never force push.** Rewriting published history is a deliberate human action with
  explicit owner confirmation — never an automated push. The `git-guard` hook blocks
  `git push --force` / `-f` / `--force-with-lease`.
- **Never push (or commit) unless asked.** Pushing is outward-facing; do it only on
  explicit request.
- **When a brief allows commits and pushes:** commit locally at each item, push only to
  open or update the PR, to fix CI or review comments, or under a handover/respawn
  order. Every push re-runs CI; a push per commit burns CI minutes.

## Task-list discipline (enforced)

The plugin enforces a non-negotiable task-list protocol via two hooks:

**Rule: capture every request, sort by priority, work in order.**

1. **Capture every user request as a task before acting.** Use `TaskCreate` for each
   new request. Do this before starting any work so nothing is silently dropped. A
   request that enters your head but not the task list does not exist.

2. **Assign a priority to every task** in its subject, `T-<n> [P<0-3>] title`: `P0` (critical /
   blocking), `P1` (important, do next), `P2` (normal), `P3` (low). Maintain the list
   sorted highest-priority-first. Work tasks from the top down — the most important
   work first.

3. **Keep statuses current as you work.**
   - `in_progress` — the moment you start working on a task.
   - `completed` — only when the work is fully done and verified.
   - `deferred` — explicitly deprioritized; tell the user why.
   Never leave a task in `pending` while you are actively working on it, and never
   mark a task `completed` until the work is actually done.

4. **Main thread stays non-blocking.** Delegate heavy/long work to background
   subagents (see rules above) and keep the coordinator free to respond to the user
   and pick up the next task immediately.

5. **Report progress.** After dispatching subagents or completing a task, give the
   user a brief status update. Don't go silent.

**Plugin enforcement:**
- `task-tracker` (`UserPromptSubmit`) — injects this discipline as `additionalContext`
  on every turn so it stays at top-of-context where it has the highest salience.
- `task-guard` (`Stop`, loop-safe) — when the session is about to stop with open
  tasks still in `pending` or `in_progress`, notes it by default (silent in Orca chat;
  blocks once where `task_guard.host_mode` says `block`) so the model continues, defers,
  or tells the user what is pending. Defers to an active
  OMC autonomous loop or a live background agent (checked via `~/.anti-hall/agents/*.json`
  fresh heartbeats) rather than blocking work already in flight, and exempts
  low-priority/P2/explicitly-deferred tasks from idle-neglect entirely. Loop-safety: if the
  exact same open-task set was already blocked on, the guard does not block again
  (prevents infinite nudge loops). Fail-open on any parse/read error.

## DevSwarm mesh-only messaging (when this session runs inside a DevSwarm workspace)

This skill governs subagent/Workflow fan-out WITHIN one workspace **and** — for a
DevSwarm **Primary** — the tier above it: spinning child workspaces (`ah-engine mesh spawn`),
see the DevSwarm note under "Swarm topology for larger work". The *doctrine* for that tier
is shipped (the injected rule W + the guard redirects); there is no mechanical classifier
that decides scale for you — see the `devswarm` skill. The other place the two intersect: if THIS
coordinating session happens to be running inside an active DevSwarm workspace
(`DEVSWARM_REPO_ID` set), anti-hall's shared **mesh store is the SOLE agent-initiated
messaging channel** for that workspace (v0.58 "mesh-only messaging" — a REPLACE, not an
addition). Native `hivecontrol workspace message-child`/`message-parent` are guard-blocked
in ALL contexts, including a subagent this skill dispatches — **do not delegate a
message-send to a subagent to work around the block; a delegated send writes the native
queue identically and is blocked the same way.**

**CLI verb surface** (`~/.anti-hall/ah-engine/bin/ah-engine mesh <verb>`, agent-agnostic):
`send --to-primary --message TEXT [--urgency low|normal|high|urgent]` (direct to the
Primary) / `send --to <meshId> --message TEXT` (direct to a specific sibling) /
`send --broadcast --message TEXT` (all-to-all) / `heartbeat <id> --summary TEXT` (status
ping, also broadcasts) / `roster` / `mesh read` (unseen broadcasts) / `inbox
read-primary <id>` (Primary's own unread). Lifecycle (`spawn`/`merge`/`reconcile`) is
covered in full in the `devswarm` skill. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**A PRIMARY DOES spawn workspaces — it is its top fan-out tier** (see the DevSwarm note
under "Swarm topology for larger work" above). A Primary facing a workspace-scale matter runs
`~/.anti-hall/ah-engine/bin/ah-engine devswarm spawn <branch> -p "<brief>"` itself (command-guard exempts it —
run it inline) and later `~/.anti-hall/ah-engine/bin/ah-engine devswarm merge`. A CHILD workspace never spawns
workspaces: it sends/reports and fans out with subagents internally.

**Role rules:** a CHILD workspace reports to its Primary (`send --to-primary` or
`heartbeat --summary`) and should keep polling the mesh while resting — the resting-poll
IS the Tier-0 wake posture (there is no external mechanism that wakes a truly idle Claude
Code session, `anthropics/claude-code#44380` — do not assume one exists). A PRIMARY checks
`roster`/`mesh read`/`inbox read-primary <id>` and directs a specific child via
`send --to <meshId>`. Neither role should treat this as optional busywork: it is the
only way a sibling/Primary/child learns anything happened.

**Message template** — the same record shape every mesh write uses:
```json
{"from": "<meshId>", "to": "<meshId-or-null>", "type": "direct|broadcast", "message": "<text>", "timestamp": 0, "urgency": "low|normal|high|urgent"}
```

Full detail (guard mechanics, wake-tier caveats, Codex parity, supervisor
escalate-on-urgent): `devswarm` skill's "v0.58 mesh-only messaging" section and
`https://github.com/talas9/anti-hall/blob/main/docs/KB-devswarm-hivecontrol.md` §8.7's same-named note. Outside an active DevSwarm
workspace, none of this applies and this section is inert.

## Watchdog & heartbeat

### Heartbeat convention

Long-running or background subagents MUST write a heartbeat file periodically
while they work. File path: `~/.anti-hall/agents/<id>.json`. Format:

```json
{ "id": "my-agent-id", "ts": 1748000000000, "status": "running", "step": "compiling module X", "session": "<parent session_id>" }
```

- `id`      — stable identifier for this agent (string; unique per run).
- `ts`      — `Date.now()` at the time of the write. Update at every meaningful
              checkpoint (e.g. after each file processed, each sub-step done).
- `status`  — free-form: `"running"`, `"done"`, `"error"`, etc.
- `step`    — current human-readable step description (optional but useful).
- `session` — the `session_id` of the PARENT session that spawned this agent
              (from that session's hook payloads). REQUIRED: `~/.anti-hall/agents/`
              is a single home-scoped directory shared by every project/session on
              the machine, so `silent-agent-nudge` only ever nudges for a
              heartbeat whose `session` matches the session that is about to Stop —
              a heartbeat with no `session` field (or a mismatched one) is treated
              as belonging to someone else and never nudges.

Write the file with `fs.writeFileSync` from Node (built-ins only; no shell).
Delete it on clean exit. Do not write to os.tmpdir() — use the home-dir path
(`~/.anti-hall/agents/`) so it is consistent across hook runners, the
statusline, and the orchestrator.

### Mechanical reminder (silent-agent-nudge)

Polling is the orchestrator's own responsibility (below) — nothing forces it.
As a backstop, `silent-agent-nudge` (Stop, on by default) watches for
this mechanically, using a signal the harness ALWAYS produces rather than
relying on the opt-in heartbeat file: it scans a bounded tail of the main
transcript for a background Agent launch (`"Async agent launched
successfully"`, carrying `agentId:`/`output_file:`) with no later terminal
`<task-notification>` (`completed`/`failed`/`stopped`), and treats it as
silent once its `output_file`'s mtime (or launch time, if the file never
appeared — that counts as dead too) is older than `guards.silentAgentNudgeMin`
(default 20 min). The `~/.anti-hall/agents/*.json` heartbeat convention above
is checked too, as an additional signal for agents that self-report it. At
most once per stale snapshot, it nudges with the agent's description/id and
how long it has been silent. It NEVER TaskStops or kills anything itself —
advisory text only, pointing back at the polling pattern below. Off-switch:
`ANTIHALL_SILENT_AGENT_NUDGE=off`.

### Detecting stuck agents (`ah-engine agents status`)

The orchestrator runs `ah-engine agents status` on a scheduled interval
(ScheduleWakeup or a BACKOFF poll loop) to detect agents that have stopped
updating their heartbeat:

```
~/.anti-hall/ah-engine/bin/ah-engine agents status
```

Run this inline from the coordinator: `command-guard` does not count an
`ah-engine` verb as a heavy command, so it needs no subagent.

Output: a table of the tracked agents with their state and flags, then a totals
line (`--json` for the structured form).

### Orchestrator polling pattern

```
loop (every N minutes, via ScheduleWakeup or Agent-poll):
  run `ah-engine agents status`
  for each agent flagged as stuck:
    call TaskStop(<agent-id>)   # stop the stuck agent
    re-dispatch with tighter scope (smaller file set / shorter time horizon)
  if no new agents are needed:
    break
```

**BACKOFF poll loop** — do not poll at a fixed interval without backoff. Start
at 2 min, double on consecutive stale hits (cap at 10 min). If two consecutive
polls show no stale agents, reduce the interval back toward the floor.

**Never wait forever.** If an agent has been stale for more than 2x the
threshold, stop it, log the failure, and re-dispatch or mark the task failed.
Report to the user.

### Tighter scope on re-dispatch

Stuck agents usually stall on one large operation (too many files, too many
network calls). Re-dispatch with:
- A smaller file set (split the work in half).
- A shorter time horizon (process a single step, not the whole chain).
- An explicit timeout in the brief ("if you cannot complete in 15 min, return
  partial results and mark status=partial").

### SELF-HEAL: wrong or hallucinated output

If a subagent returns an output that does not match the expected schema or
contradicts verifiable facts:
1. Do NOT propagate the output downstream.
2. Log the discrepancy.
3. Re-dispatch the same task to a fresh agent with the schema made explicit in
   the brief and a counter-example showing what went wrong.
4. If two re-dispatches fail, escalate to the user with the evidence.

### Bounded task scoping (prevent hour-long runs)

Every agent brief MUST include an explicit scope limit — a maximum time
horizon, file count, or work unit cap. Examples:
- "Process at most 50 files; stop and return partial results if you hit the cap."
- "Complete within 10 minutes; return what you have if time runs out."
- "Work on files A–F only; do not touch G–Z."

This prevents a single agent from holding the swarm hostage.

## Statusline wiring

The orchestrator updates the phase statusline via `ah-engine phase` so the
terminal bar reflects the real run state. Call it from the main thread as phases
progress (not from inside subagents — subagents report back, the coordinator
writes state):

```bash
# Start a phase
~/.anti-hall/ah-engine/bin/ah-engine phase set PLAN "Planning feature X" 0 3

# Advance as sub-steps complete
~/.anti-hall/ah-engine/bin/ah-engine phase advance

# Set the current step label
~/.anti-hall/ah-engine/bin/ah-engine phase step "running Reviewer+Critic debate"

# Set active agent count
~/.anti-hall/ah-engine/bin/ah-engine phase agents 4

# Clear when done
~/.anti-hall/ah-engine/bin/ah-engine phase clear
```

The statusline reads `~/.anti-hall/phase-state.json`. Write from the main
coordinator only; the file path is consistent across all runners because it
uses the home directory (not os.tmpdir()).

`command-guard` does not count `ah-engine phase` as a heavy command, so run it
inline. The verb belongs to the main session (role table: main and Codex only);
if the role guard refuses it, leave the phase line out.

## References & context guardrails

- **Delegate exploration; bring back TIGHT summaries, not raw output.** The
  exploration tokens stay in the throwaway subagent window — only the conclusion
  enters the coordinator (reinforces the core rules above).
- **Externalize findings by TYPE.** Durable, reusable patterns -> Claude Code Auto
  Memory / `CLAUDE.md`. Case-specific findings + current state -> the per-session
  progress file `.anti-hall/progress/<date>/<session-id>.md` (enforced by the
  tasklist-guard `Stop` hook). Do NOT dump transient case facts into `MEMORY.md` —
  that is the reusable-patterns layer; keep it clean.
- **Compact early.** Once findings are externalized, prefer compacting before a long
  context rots; the statusline context gauge (green->yellow->red at ~70/90%) is the
  visual cue.
- **The "sweet spot" is a CADENCE, not a length.** delegate -> externalize ->
  compact early -> retrieve on demand. There is no fixed ideal context length,
  because the detail lives outside the window.

References (docs in this source repo — `docs/` ships with a repo clone, NOT with the
`/plugin install` bundle, so the runtime cannot open them):
- `https://github.com/talas9/anti-hall/blob/main/docs/CONTEXT-PRESERVATION-KB.md` — consolidated, source-backed evidence base for
  context-window discipline (caching, delegation, compaction, retrieval, memory,
  output discipline).
- `https://github.com/talas9/anti-hall/blob/main/docs/TASKLIST-GUARD.md` (usage) + `https://github.com/talas9/anti-hall/blob/main/docs/TASK-WORK.md` (design rationale) — the
  task-list + progress-file discipline. NOTE: `TASK-WORK.md` contains some
  version-pinned facts flagged historical in `https://github.com/talas9/anti-hall/blob/main/docs/KB.md` — treat versions as
  historical.

## Relationship to other skills in this plugin
- **ship-it** runs its plan-hardening and per-phase deadly-loop gates as
  swarms dispatched from the main coordinator — the main thread orchestrates, the
  Reviewer/Critic run as (often background) subagents.
- **deadly-loop** is itself a swarm: parallel Reviewer + Critic auditors and parallel
  fix-wave workers. This skill is the general discipline; deadly-loop is a specific
  application of it.
