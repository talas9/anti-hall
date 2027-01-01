---
name: anti-hall-orchestration
description: Codex-native orchestration for multi-step or parallel work. Use for several independent subtasks, review/verification, or context bloat.
---

# anti-hall orchestration for Codex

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
orca orchestration worker-start --environment local --worktree current --agent codex --spec-file /absolute/path/job.md --json
orca orchestration worker-start --environment local --worktree new-child --base-branch HEAD --agent codex --spec-file /absolute/path/job.md --json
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

Codex-native orchestration discipline for multi-step or parallel work. Use when the task has several independent subtasks, needs review/verification, or risks bloating the main context.

Keep the main agent as coordinator:

- Track every user request and interruption as a task.
- Prioritize highest-risk/highest-priority work first.
- Delegate noisy or long-running command execution to subagents where available.
- Keep subagent outputs compact: `{claim, evidence, verdict, blockers, next}` for substantial findings.
- **Scratchpad is volatile** — the session scratchpad (`/tmp`) does not survive a machine or session restart; anything that must outlive the session (worker reports, evidence, handoffs) goes under the repo's gitignored `.anti-hall/` directory.
- Present findings scannably: tables/**bold**/`code` where they organize; at most a leading status glyph as signal (✅/❌/⚠️), never decoration. This is the DEFAULT shape for user-facing reports, not an occasional flourish — sliding back to bare plain text over a long session is DRIFT, correct it; still don't overdo it (rule K).
- One git writer per worktree: parallel mutators use scratch clones (one each); only one agent stages/commits in a shared checkout.
- Commit locally at each item; push only to open or update the PR, to fix CI or review comments, or under a handover/respawn order (every push re-runs CI).
- Verify delegated claims independently before marking work complete.
- Do not end with open, silently dropped tasks.

Codex model distribution:

| Task shape | Category |
| --- | --- |
| Planning, ambiguous requirements, validation, debate | **frontier** |
| Implementation from an accepted plan | **workhorse** |
| Mechanical command runner / cheap lookup | **fast** |
| Reading files, searches, long output (`AH-reader`, all questions in one brief, never a review or a root cause) | **fast** |

Where the anti-hall Codex agents are installed (`ah-engine install-codex`), pick one by role: `AH-worker` (code edits), `AH-mechanic` (mechanical or docs edits), `AH-reviewer`, `AH-critic` or `AH-auditor` (read-only review seats), `AH-pr-babysitter` (shepherd one PR to merge), `AH-investigator` (read-only root cause), `AH-verifier` (run one check, report raw output), `AH-shipper` (push, open PR, never merge), `AH-deployer` (a named deploy or release via the project runbook). If they are not installed, use the categories above.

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

**Limits.** Needs a main session inside Orca (refused elsewhere, and a worker cannot spawn workers). From a Codex session the verb is open to the `codex` role (roles matrix) and still starts a Claude worker, but it has not been tried from Codex: if the engine refuses it, use `spawn_agent`. A refused spawn (worker cap, usage, memory or spawn-rate gate, Orca not running) is final for now: do the job with an ordinary subagent; do not retry in a loop.

Codex does not have Claude Workflow JS. For 3+ parallel/nested work units, use a flat Codex orchestration plan: dispatch independent agents where available, write progress to a durable file, then synthesize and verify.

## Split first

With two or more independent pieces (a workspace lead above all), write the split before the first spawn: the pieces, the files each owns, what waits on what. Then start every independent piece together. Work that shares files or a build lock stays in sequence; a small job stays whole, since each extra agent costs tokens. A review or push seat waits for the work it checks.

## Deliver in order

Review once, before the push; after that recheck only what was fixed. Give each new worker what is already known: the file map, the changes and the test results. Finish before starting: open a new lane only when there is room to check and merge its work. Prefer Codex workers for reviews, investigations and well-defined fixes while its weekly limit has room (check the live limit; no fixed percentage).

## Planning: scenarios and error handling

Before finalizing a plan, simulate the scenarios that could break it: concurrency and ordering (two events crossing), boundaries (empty, one, max, max+1), bad input (malformed, partial, legacy data), failure mid-way (crash, timeout, half-written state), and interaction with other rules and agents. For each scenario state the expected outcome AND its error handling: how the error is detected, what the code does (retry, fail closed, fail open, roll back), what the user or agent sees, and how state recovers. Scale the depth with the blast radius. State explicitly which scenarios you chose not to cover and why. A plan handed to agents carries this section, and the plan reviewer (`AH-critic`) flags a missing one.

## Inside DevSwarm: the workspace is the TOP fan-out tier

If this session is a DevSwarm **Primary** (`DEVSWARM_REPO_ID` set, `DEVSWARM_SOURCE_BRANCH` empty), a subagent is **not** your top decomposition primitive — a **child workspace** is. The shared hooks that inject this doctrine (`verify-first-orch`, `verify-first`, `task-tracker`) and the shared `command-guard.js` heavy-command redirect are the SAME files Codex registers in `codex/hooks/hooks.json`, so this fires for a Codex Primary too.

| Work | Tier |
| --- | --- |
| A workspace-scale **matter** — a feature, a fix, a deploy: multi-step, wants its own branch + worktree, its own agent session and token budget, its own review/merge | **Child workspace**: `~/.anti-hall/ah-engine/bin/ah-engine devswarm spawn <branch> -p "<brief>"` (guard-exempt — run it inline) |
| A read-only lookup, a single command, a scoped investigation, a review/verify pass, a mechanical transform | Subagent / cheap model, as above |

**Never reuse a workspace after its task is done.** Fold several *related* tasks into one workspace before it reports done; once it is done and merged, close it (archive; the checkout goes only when clean and pushed) and start a fresh workspace for the next task. A send of new work to a finished workspace is held by `workspace-reuse-guard` (`guards.workspaceNoReuse`); a reply to a question the workspace asked still goes through. A workspace that runs very long is closed and respawned fresh, not kept alive.

**Closing a finished workspace needs no owner approval.** The Primary closes it with `ah-engine workspace archive --id <id>` (the raw Orca `worktree rm` stays blocked). The engine removes the checkout only when it is a child of this project, clean, every commit is on a remote and merged, its agent is not working, and there is no `--force`; otherwise it refuses and names the failed condition and what to do. Git-ignored files that cannot be rebuilt (such as `.anti-hall/` notes) are copied to `~/.anti-hall/orca/saved` first. If the state cannot be read, nothing is removed. A finished, clean workspace still open is nagged, then ordered closed, until it is. Workers and other projects cannot run it.

They compose, they do not compete: the Primary splits into workspace-sized chunks; each child then fans out internally (`omx team`/workers on Codex, subagents on Claude) and never spawns grandchildren. A CHILD workspace spawns no workspaces. Heuristic source: `https://github.com/talas9/anti-hall/blob/main/docs/KB-devswarm-hivecontrol.md` §8.1–8.2. **Caveat:** `ah-engine mesh spawn` is agent-agnostic plain Node and invokable from Codex, but the mesh CLI is not yet formally promoted for Codex/OMX (see `anti-hall-devswarm`, "Codex mesh support") — the DOCTRINE and the guard redirect nevertheless fire for a Codex Primary today, because those hooks are shared.
