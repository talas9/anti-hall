---
name: devswarm
description: "anti-hall DevSwarm integration: workspaces, supervisor, recovery, screenshot sync. Use for any DevSwarm/hivecontrol question or a stuck workspace."
---

# DevSwarm integration

## When to use

Explain and activate anti-hall's optional DevSwarm integration — the hivecontrol reference KB, the workspace-tier orchestration doctrine (a Primary's top fan-out tier is a child workspace, not a subagent — doctrine + guard redirects shipped, no mechanical classifier), and the shipped layered recovery model (child self-report → supervisor poke → escalate-to-parent, automatic path NEVER kills) plus an on-demand recovery request that the engine always refuses. Use when the user asks "explain the anti-hall DevSwarm integration", "how do I activate the DevSwarm supervisor", "what DevSwarm addons does anti-hall have", "tune the liveness supervisor", "recover a stuck DevSwarm workspace", "here's a screenshot of my DevSwarm workspaces" / "sync my workspaces" (screenshot sync), "what does the DevSwarm app say", or anything about hivecontrol / DevSwarm workspaces from an anti-hall angle.

anti-hall's DevSwarm support is **entirely optional and feature-detected** — the same
model as its OMC/OMX integration. Nothing here changes behavior unless DevSwarm is
actually in use (`DEVSWARM_REPO_ID` set, or a published workspace descriptor exists).
anti-hall ships only generic, project-agnostic pieces; any DevSwarm-consumer-side glue
(an inbox daemon, a done-report contract, `hivecontrol` wiring) belongs to whatever
project is running DevSwarm, not to this plugin.

## The four addons

| Addon | Status | Where |
|---|---|---|
| **hivecontrol reference KB** | Reference doc | `docs/KB-devswarm-hivecontrol.md` in the anti-hall source repository — the `hivecontrol` CLI surface, `.devswarm/config.json` schema, `DEVSWARM_*` env vars, and the async message-passing coordination model. Repo-clone-only (like all `docs/`, it does not ship with `/plugin install`). |
| **Workspace-tier orchestration** | **Partially shipped: the DOCTRINE is live; mechanical enforcement is NOT built** | SHIPPED — a DevSwarm **Primary** is now told, proactively and at every dispatch point, that a **child workspace** is its top fan-out tier (above subagent/Explore/Workflow) and given the choice rule: `verify-first-orch` (rule W, SessionStart), `verify-first` + `task-tracker` (per turn), and the two guard redirects — `edit-guard` / `command-guard` now name `~/.anti-hall/ah-engine/bin/ah-engine devswarm spawn <branch> -p "<brief>"` as the Primary's exit instead of "spawn a subagent". Gated on `isDevswarmActive() && !isChildWorkspace()`, so a CHILD workspace and any non-DevSwarm session see byte-identical output to before. NOT BUILT — there is **no mechanical classifier**: nothing detects "this Agent spawn is workspace-scale" and blocks it (deliberate: false positives would break legitimate subagent use), and the fuller design in `docs/archive/superpowers/specs/2026-07-05-devswarm-orchestration-design.md` + `docs/archive/superpowers/plans/2026-07-06-devswarm-orchestration.md` (a `devswarm-guard.js` / `devswarm-children.js` enforcement layer) does not exist. Enforcement today = the existing guard BLOCK + a corrected redirect; the tier choice itself is the model's. |
| **Liveness supervisor (detect → poke → escalate, never kills)** | **Shipped** | the engine supervisor duty (`ah-engine devswarm supervisor`), `devswarm-detect`, `devswarm-role`, `devswarm-child-role` (Node-era module names; the originals are in the retired Node backup directory). The automatic background sweep. See "The layered recovery model" below. |
| **On-demand recovery request** | **Refused by the engine** | `ah-engine devswarm recover` checks the request, then refuses it: it kills and resumes nothing. See "On-demand recovery" below. |

## command-guard's destructive-read redirect (shipped v0.53.0, later hardened to an unconditional block)

Separate from the four addons above — this lives in the always-on `command-guard`
hook, not in the DevSwarm addons. Under a DevSwarm-active session, `command-guard`
redirects the two CONSUMING native `hivecontrol` inbox reads, in ALL contexts (a
delegated subagent read drains the queue identically): **both** `hivecontrol workspace
monitor` (a no-timeout long-poll that hangs the shell and consumes the queue) **and**
`hivecontrol workspace read-messages` (marks-read/drains the queue) now block
UNCONDITIONALLY whenever DevSwarm is active — `read-messages` no longer has a
durable-inbox-evidence carve-out (a raw native read desyncs the durable cursor
regardless of whether a durable inbox exists, so it is treated exactly like `monitor`
now). Non-destructive `message-count` is untouched — but **`message-parent`/`message-child`
are NO LONGER untouched as of v0.58**, see the next section; they are now blocked too,
just by a separate guard branch.
It has its own `devswarm-read-guard` skip name (in skip-guard's `DESTRUCTIVE` set, so a
blanket `all` skip does not cover it) and is fail-open. Use `ah-engine mesh inbox pull` /
`inbox read` / `inbox messages` instead (see the CLI reference below).

## command-guard's native-SEND block — mesh-only messaging (v0.58, REPLACE not redirect)

A SEPARATE guard branch from the destructive-read redirect above: `hivecontrol workspace
message-child` and `hivecontrol workspace message-parent` — the two native SEND
subcommands — are now guard-blocked UNCONDITIONALLY whenever DevSwarm is active, in ALL
contexts (coordinator and subagent alike — a delegated send writes the native queue
identically). This is a **REPLACE**, not a parallel option: anti-hall's shared mesh store
(below) is now the SOLE agent-initiated messaging transport for DevSwarm coordination —
native per-worktree messaging has no `from`/`to`/broadcast fields and cannot address a
specific sibling, only a parent/child pair, so rather than keep two competing send paths
this collapses to one. Lifecycle verbs (`create`/`list`/`check-merge`/`merge`) and the
read-only `message-count` counter are explicitly OUT of scope and stay default-allow —
breaking those would break DevSwarm spawn/merge. Own skip name `devswarm-send-guard`
(independent of `devswarm-read-guard` and command-guard's own skip), honors
`DISABLE_ANTIHALL_DEVSWARM=1`. The block's reason redirects to the mesh CLI: `~/.anti-hall/ah-engine/bin/ah-engine mesh send --to-primary --message-file <path>` (or `--to <meshId>`) to
direct-message, `~/.anti-hall/ah-engine/bin/ah-engine mesh heartbeat <id> --summary "<text>"` to report
status. Fires on both platforms — `command-guard` is the single shared check, so a
Codex Bash tool call is blocked identically — but the PROACTIVE per-turn reminder that
keeps the mesh top-of-mind (below) is Claude-only; a Codex session only learns this
reactively, at the moment it attempts a native send. Full detail:
`docs/KB-devswarm-hivecontrol.md` §8.5's v0.58 bullet.

A companion guard closes the same hole for RAW file reads of the durable inbox/store
(`cat`/`head`/`grep`/… via Bash, or the `Read` tool) — those don't drain the native
queue, but bypass the durable cursor (cursor desync) and violate the store's
write/derive layering. `command-guard` itself catches the shell-verb form (both
platforms); a Claude-only PreToolUse hook, `inbox-read-guard`, catches a
direct `Read` tool call (not mirrored to Codex — it guards Claude's own `Read` tool).
`inbox/**` is always denied; the store's db/journal files are denied once a Primary
read path exists to serve the same data (`inbox messages`, below — already shipped).
Everything else under `~/.anti-hall/devswarm/` (`summary.json`, `cursors/**`,
`workspaces/**`, `liveness/**`, `heartbeats/**`, `locks/**`) is unaffected. Full
detail (including the exact taxonomy and why raw reads are blocked at all — the
single-native-consumer invariant): `docs/KB-devswarm-hivecontrol.md` §8.5/§8.7.1.

## Child-side reception — `ah-engine mesh inbox pull` (shipped, v0.54.2)

Because the native reads (`monitor`/`read-messages`) are guard-redirected, a child needs a
**safe** way to actually RECEIVE parent messages. That is `~/.anti-hall/ah-engine/bin/ah-engine mesh inbox
pull <DEVSWARM_BUILDER_ID>` — a bounded, guard-safe one-shot drain (`command-guard`'s
root-anchored `LIGHT_EXCEPTION` for `ah-engine mesh` allows it inline). It auto-ensures
the child's descriptor, then runs ONE pull: a **non-destructive `message-count` gate first**
(count `0` → it never calls `read-messages`), and only on count `>0` a single **bounded**
`read-messages` (finite 10 s timeout, **never `monitor`**), appended to the durable inbox
NDJSON in one atomic, hash-idempotent write plus a store-parity feed. The per-turn child hook
statically nudges the child to run this pull, then read the drained messages the non-draining
way (`inbox read`). **Residual limitations (honest):** (1) `read-messages` marks-read BEFORE
the durable append, so a crash in that window loses the native messages — the count-gate
minimizes but cannot close it (hivecontrol has no non-destructive full read); a failed append
surfaces `ok:false` and writes no partial NDJSON. (2) It is pull-not-push: reception latency =
one child turn (no background child drainer — a child cannot host the blocking `monitor`
daemon). Full detail: `docs/KB-devswarm-hivecontrol.md` (v0.54.2 note).

**Subagents never own the mailbox (v0.98.1, defect f0958b13fe2b):** only the workspace
main thread may run `inbox pull`/`ack`/`read`/`read-primary`/`tick`/`reap-orphans`,
`heartbeat`, `inbox messages --ack`/`--ack-as-owner`, `mesh read` (without `--peek`/`--seq`),
or `roster --ack` — a subagent that does advances the shared cursor and the main thread
silently misses mail. `command-guard`'s `devswarm-subagent-mailbox-guard` blocks
these verbs whenever the PreToolUse payload shows subagent context (skip via
`ANTIHALL_ALLOW_SUBAGENT_MAILBOX=1` or the `devswarm-subagent-mailbox-guard` skip name);
see `docs/KB-devswarm-hivecontrol.md` §42. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**One read-position table (mesh redesign Phase 3 — supersedes the per-instance files below).**
Every read position is a row in the store's `reader_cursors` table: `'#floor'` (the stored,
monotone floor per partition and namespace) or a reader `h:<pid>:<startMs>` — the NEAREST
harness ancestor, so a main-thread, cron or Monitor turn of one session is one reader and two
nested sessions are two. A headless caller (Codex, CI, no harness ancestor) reads the floor
only. Writes are max-only; an ack writes the caller's row and the floor (max(F, MIN of live
declared readers)) in ONE transaction; a reader is excluded from that MIN only when a process
snapshot PROVES it ended — never because a session file is missing. `inbox count/read/ack`,
`read-primary`, the Stop gates, liveness and the summary all count through one `countFor`; a
store read error is UNKNOWN (a gate blocks with the reason), never 0. The legacy files named
below are imported once (the update's `reader-cursors-import` stage, `doctor --repair`, or
lazily on first ack), read-only after that, never deleted, and the shared pair and descriptor
cursor are still raised (upward only) for one release so older builds stay loss-free. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**Per-instance cursors (v0.99.0, defect 8b211241bbe9).** The read cursor is no longer one
value per row id. Each INSTANCE — one OS process identity, stable across every CLI call from
one harness session, so a main-thread turn, a cron turn and a Monitor turn are the SAME
instance — keeps its own position at `cursors/<id>#inst-<short6>.json` (and
`cursors/<id>#nd-<short6>.json` for the descriptor's NDJSON inbox). A reader's window is
`max(baseline, own instance cursor)`, where `cursors/<id>#base.json` is a loss-free watermark
moved only by a fold or a reap; the shared `cursors/<id>.json` is now a projection of the MIN
across instances. Consequence for doctrine: two processes reading one id no longer eat each
other's mail, and a `read-primary` returning 0 is trustworthy for THAT instance. Every cursor
advance is journaled to `cursor-log/<repoKey>.ndjson` with its from/to, delivered count,
caller, gate and verb. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**Per-reader unread vs. the shared min-floor (v0.99.2, defect f061789267c1 /
a77b85571dfa).** The shared `cursors/<id>.json` projection above (the MIN
across instances) is correct for the shared pair's own cross-instance-safety
contract, but it is the WRONG number for a PER-READER display: a reader that
has genuinely drained its own mail can still be shown a phantom backlog
borrowed from a slower/stale sibling instance file (routinely still present —
evicted only after the 7-day GC window). The Stop-hook gate, the Primary's
own-unread roster segment, and the per-turn child nudge now compute their
OWN number via `devswarm-own-reader`, which subtracts this
reader's own lead over the shared floor rather than showing the floor
directly. Monitoring surfaces that show OTHER workspaces' unread (the roster
table, `roster`/`diagnose`, doctor's stuck-ingest sweep) are unchanged — for
those, the min-floor is the correct, conservative answer.

**Upgrading a live fleet (0.98.x -> 0.99.0).** Upgrade all sessions promptly. During the mixed
window an old-version ack writes the shared pair to its own position; a DECLARED 0.99 instance
keeps its own cursor and loses nothing. Only an UNDECLARED newcomer — one that first appears
after the old build consumed mail — starts at the floor and can miss those rows, and `ensure`
declares a session on its first turn. The migrate-time baseline raise is bounded by the declared
floor for the same reason; only fold and reap may raise past it.

## command-guard's git-stash-guard (v0.98.2, defect b08b26566b92)

Not DevSwarm-specific, but shipped in the same hook: `command-guard`'s
`git-stash-guard` branch blocks a **mutating** `git stash` invocation
(`push`/`pop`/`drop`/`clear`/`apply`/`save`, the bare `git stash` == `push`
shorthand, or a flag-only push form like `-u`/`--include-untracked`/`-k`/
`--keep-index`/`-m X`/`-p`/`-q`/`-a`) — a worker that stashes over the
coordinator's own uncommitted work can silently discard or reorder it, closing
a real field incident (two workers ran `git stash push` over protected WIP
despite an explicit no-stash brief; only a `.git/index.lock` race stopped them,
not any guard). `git stash list` is always allowed, and a command that merely
*mentions* "git stash" in a quoted argument (a `grep` pattern, a commit
message) is never misclassified — detection anchors on the segment's
`effectiveVerb` resolving to `git` and walks git's own argv shape (global
options like `-C <path>`/`--git-dir=X`, then the subcommand, then its own
flags), never a naive text-adjacency match.

**Not unconditional** — this is a public plugin, so the guard only fires once
**ARMED**: either the repo has a `.anti-hall/protected-stashes` marker file at
its git toplevel (any content, existence-only check — create it locally,
`.anti-hall/` is gitignored, never commit it), or the operator set
`ANTIHALL_STASH_GUARD=1`. Unarmed, the guard is a pure no-op in every context.
Once armed, it blocks in **both** subagent and coordinator context — own skip
name `git-stash-guard` (in the skip guard's `DESTRUCTIVE` set, so a blanket
`"all"` skip cannot silence it).

## Always-listening reception (child, per turn)

The child-side reception loop above is **continuous, not one-shot**: `devswarm-child-turn`
fires on every child `UserPromptSubmit` and (1) mechanically writes/refreshes the child's own
descriptor (`workspaces/<DEVSWARM_BUILDER_ID>.json`) every turn — fixing #31, where the parent
previously couldn't see all its children because nothing wrote that descriptor for the child
side — and (2) checks the child's OWN durable inbox for unread parent messages, injecting an
**IMPERATIVE PRIORITY** segment (not advisory) when `count > 0`: "STOP and address these parent
message(s) FIRST before continuing." Registration is MERGE-preserving (an existing
`inboxPath`/`cursorPath` set by a prior `inbox pull` is never clobbered) and fail-open (a
descriptor-write failure never blocks or crashes the turn).

The **Stop-side gate** (`devswarm-child-gate`) backs this up so a child cannot simply
ignore the per-turn nudge and go idle: it force-blocks Stop (capped, self-resetting) until the
child's own durable inbox shows no unread backlog. By default it also runs a bounded **STRICT**
fallback probe — a single non-destructive `hivecontrol workspace message-count` call (5 s
timeout) — to catch a native backlog the child never `inbox pull`ed yet; `ANTIHALL_DEVSWARM_CHILD_GATE_STRICT=0`
disables that fallback probe and leaves only the pure-fs durable-inbox check. Both checks are
fail-open (any probe error → not blocked).

## Archive flow — both roles

anti-hall never archives a workspace mechanically, except the auto-archive below (on by default, DevSwarm >= 2.5.3, every precondition proven). Teardown is always a two-sided, human-confirmed
handoff:

- **PARENT role.** Before asking a child to tear down, the Primary must VERIFY the workspace is
  merged, tested, and deployed **per the parent repo's OWN policy, using its own tooling** —
  anti-hall does not and cannot check this (it stays pure fs, no git/test/gh spawn). Once
  satisfied, run:
  ```bash
  ~/.anti-hall/ah-engine/bin/ah-engine workspace archive-request <childId> [--reason "TEXT"]
  ```
  **As of v0.58 this is a direct STORE WRITE, not a `hivecontrol` call.** Pre-v0.58 this
  resolved the child's branch and posted through `hivecontrol workspace message-child
  <branch> <msg>` — the one native-messaging leak the command-guard's Bash-text matcher
  could never catch (a spawned `message-child` call is invisible to a guard classifying
  only the Bash tool-call text). Now `childId` is directly the target's own store
  partition (the same semantics `heartbeat <id>`/`inbox read <id>` already use), so the
  `[[ANTIHALL_ARCHIVE_REQUEST]]`-prefixed message is appended straight into that
  partition (`urgency:'high'`) — zero `hivecontrol` calls, no branch resolution, no
  `--child-branch` flag (removed — there is no branch lookup left to override). It never
  verifies merged/tested/deployed itself and never runs `archive` on the child's behalf.
  The Primary is
  independently nudged toward this flow every turn once the store derives a workspace
  `archive_ready` (all required completion gates met) — see `devswarm-parent-inbox`'s
  archive-ready segment. **If competing native-queue consumers make reception unreliable, see
  §8.7.2 in the KB before relying on this flow** — the "second consumer" retirement recipe.
- **CHILD role.** A child always receives parent messages via the wrapper (`inbox pull`, above)
  — unread parent messages are surfaced as **PRIORITY** and may interrupt whatever the child is
  currently doing. On seeing the `[[ANTIHALL_ARCHIVE_REQUEST]]` marker in an unread message
  (detected by both `devswarm-child-turn`'s per-turn scan and the Stop-gate's own check), the
  child must **confirm with its own user first**, then run:
  ```bash
  ~/.anti-hall/ah-engine/bin/ah-engine mesh archive <id>
  ```
  **(v0.70.1)** `<id>` also accepts an unambiguous shortId/prefix — the same short form shown
  in the roster/injection table — so the id displayed there is directly archivable; an
  ambiguous prefix (matches more than one row) archives nothing and lists the candidates
  instead. Exact full-id behavior is unchanged.
  **NEVER auto-archive.** anti-hall never archives mechanically on either side of this
  handshake — the CLI archives anti-hall's own registry state (moves the descriptor to
  `archived/`, tombstones the store entry) and, **v0.108.4**, when the capability gate allows
  it (DevSwarm >= 2.5.3) also archives the workspace in the DevSwarm app itself via
  `hivecontrol workspace archive <id>` (explicit id always, retried once on a known-flaky
  transient error) — dormant/failed falls back to an accurate manual "run `hivecontrol
  workspace archive <id>`" step instead. A CLOSED app builder (isActive=0, not hidden — closing is not archiving) is archived in the app too, under the same exact-full-id, non-primary identity gate and DB verification; only an already-archived builder is skipped (`app builder is already archived`). Failure keeps the manual command.

**(v0.93.0) App-side archive vs. informational-vs-blocking.** hivecontrol's `workspace list all`
carries no archive field, so the supervisor sweep now detects an app-archive-in-the-DevSwarm-app
by a registry row's ABSENCE from its cached active set (id + worktree path, freshness-bounded,
10-minute grace). That is a LIVENESS signal only: an app-archived-but-still-live sender (still
heartbeating, still holding real unread) still gates — the gate folds the store's
`archivedRegistryRows` into its known-registry set and fails open to blocking when that field is
absent (a legacy summary). A blocking question is downgraded to **informational-only** (never
counted as blocking, never auto-cleared) ONLY when its sender matches no registry row of any
kind — active or archived — and has no descriptor either; anything less still blocks.

**(v0.94.0) Deterministic sender attribution.** `pendingQuestions[].from` is now resolved by
`devswarm-attribution`'s `pickAttributionRow`, a pure function of row VALUES
— never of which sibling row is "live right now" — when a worktree's meshId maps to more than
one registry row (a branch-slug row and a sub-agent row on the same path, say). It prefers a
row with a real (non-`unclaimed:`) `sessionId`, then the row whose `id` starts with
`basename(worktreePath) + '-'` (the branch-slug row), then ascending lexical `id` as the final
tiebreak — closing a bug (f3b8f326bfc3) where the old liveness-based picker could report a
different sender for the SAME stored message across passes. Full rule and field case:
`docs/KB-devswarm-hivecontrol.md` §39.

**(v0.94.0) Bounded reconcile.** `reconcile` now applies a total wall-clock budget across all
its per-row drains — `ANTIHALL_RECONCILE_BUDGET_MS` (default `60000`; `0` = unlimited) or
`--budget-ms` on a direct CLI call — so a large stranded backlog can no longer hang `update`
indefinitely (defect f3c1bc827d89). A row whose worktree no longer exists on disk is skipped
before it costs any budget; whatever is still deferred when the budget runs out is written to
a resume marker and drained FIRST on the next sweep.

**(v0.95.0) `diagnose`'s `descriptorSessionId`, and `unclaimed:` promotion sources.**
`diagnose` now resolves a row's `sessionId` through the descriptor when the registry copy is
stale, and reports the descriptor's own value under `descriptorSessionId` when the two
disagree. Separately, `unclaimed:` promotion (the marker a row's `sessionId` carries until a
real session id is known) now sources that real id from, in order: `--session`, then
`CLAUDE_CODE_SESSION_ID`, then — ONLY for a row still carrying the marker or lacking a
sessionId — the harness's own session file found by walking the caller's parent-pid chain
(gated by a cwd-in-worktree check AND a pid-reuse/staleness liveness guard, so an already-
promoted row never pays that walk's cost and a stale/reused pid is never trusted).
Descriptor/registry divergence is repaired in both directions, and a registry write failure
during promotion is now reported as `promotion.registryWriteError` on `inbox pull`/
`read-primary`/`inbox messages` JSON output (plus a stderr line) instead of being
swallowed — the descriptor promotion itself already succeeded, and the next read repairs
the registry from the descriptor's existing value. Full record: `docs/KB-devswarm-hivecontrol.md` §40. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

## Never reuse a finished workspace (GH #1129)

A Primary never sends new work to a workspace whose task is done. It may fold several **related**
tasks into one workspace, but only **before** that workspace reports done. After that the order is:
**close it, clean it up, start a fresh one** (a tighter brief, a new checkout).

- **What counts as finished.** The workspace is archived, or its row in the Primary's mesh summary has the `done` gate set **and** the merge verified at the same commit **and** its checkout's HEAD is still that commit. A done report goes stale when HEAD moves (the child resumed, for example to fix review comments), so a workspace that resumed is live again and is never held.
- **The block** (`workspace-reuse-guard`, PreToolUse on Bash, switch `guards.workspaceNoReuse`, default on): a `mesh send` or a DevSwarm `send` whose `--to`/`--worktree`/`--terminal` names a finished workspace is held, and the order says to close it and start a fresh workspace. Orca sends (`orca orchestration send|dispatch|worker-start`, `orca agent send`, `orca terminal send`) have no mesh row: their target is mapped to its checkout and held when the GitHub realtime poller's finished-checkout record (`<state dir>/ghrt/finished.json`: a merged pull request whose head commit is the checkout's own) still matches that checkout's HEAD and branch. A moved HEAD or branch, an open pull request, a main checkout or the sender's own checkout, an agent there in a waiting state, and a send with no text or with `--interrupt` pass. A reply to a question the workspace asked is allowed; so is a send to the Primary or a broadcast.
- **Fails open.** No summary, no row for a mesh or DevSwarm target (an Orca target with no row goes through the finished-checkout lookup above, and a lookup that fails is let through), an unreadable HEAD, a done report whose merge is not verified, or a child session: the send is allowed and counted (`workspace_reuse_unknown{why}`). Nothing is started and nothing is deleted by the guard. An owner `skip.json` entry for `workspace-reuse-guard` lifts it.
- **Closing.** Archive the workspace (the checkout is removed only when it is clean and pushed; the branch stays until it is merged and pruned). Auto-archive does this for a done, merged, clean workspace.

Long-running workspaces: a child session is timed from its first tool call. At `devswarm.runtimeCap.warnMin` minutes (default 180) it is told to wrap up; at `devswarm.runtimeCap.hardMin` (default 360) it gets the finish order (handover, report DONE, stop) and a fresh workspace replaces it. Each notice comes once, nothing is killed or blocked, and 0 turns a tier off.

## Auto-archive and prune (v0.108.0; needs DevSwarm >= 2.5.3)

Close on done (GH #1129, `devswarm.autoArchive.onDone`, on by default): a workspace that is done, merged and clean, with no unread mail, running work or open turn and not being viewed, is archived right away instead of after the idle wait; one with no activity signal is still left alone. The archive notice names the merged branch to prune (`git branch -d <branch>`); the branch is never deleted for you. A workspace that is done but unmerged or dirty is never archived: the Primary gets a stuck-done nag that moves from advice to a "Do now:" order after `devswarm_act.nag_stuck_order_after` nags.

Both features go through the capability gate (`devswarm-capabilities`).
On DevSwarm < 2.5.3 the `hivecontrol workspace archive`/`delete` verbs don't exist, so both
features stay dormant, and doctor says "feature X needs DevSwarm >= 2.5.3, you have Z".
On 2.5.3, `archive`/`delete [idOrBranch]` default to the CURRENT workspace and have no
`--yes` and no prompt, so anti-hall always passes the explicit workspace UUID and makes no
call at all without one.

**Auto-archive (supervisor sweep).** The supervisor archives a child workspace only when ALL
of these are proven: (a) it is done: either every finish gate is set (`archive_ready`), or the
child sent its structured done-report: the child runs `ah-engine mesh done [--summary "..."]`
once its work is merged, which sets the `done` gate on its own id and sends the Primary one
`[[ANTIHALL_DONE]]` message (idempotent; the roster then shows the child `done`/`archive-pending`,
and nobody has to archive it by hand); chat text such as "DONE" never counts and `tests_passed` is not required here,
because (b) proves the merge and an archive can be undone; (b) its branch is merged
into its source (`gitMergeProof`, the same check `gate --set merged` records as
`merged_verified`: HEAD an ancestor of the REMOTE default branch, `origin/HEAD`'s target,
passed to git as the full `refs/remotes/...` ref; a local branch ref never counts).
When git can't decide, a `merged` gate verified at the current HEAD proves it, and then,
for a done-report still tied to HEAD, a merged app PR row. When `origin/HEAD` itself is
unresolvable the default branch is unknown and only that verified gate counts; otherwise it
blocks with `default-branch-unknown` (never `origin/<source>`, never the PR row). A git "not an ancestor" always
blocks: a reused branch with new commits, and a squash merge (the app DB has no PR head sha,
so a squash-merged child needs a manual archive). The `done` verb records the HEAD it
reported at, and gate (a) ignores that report once HEAD moves on. A `done` set with a plain
`gate --set done` needs the git proof),
(c) `git status --porcelain` is empty, (d) there's no unread mail to it or from it —
DIRECT-only (0.108.3): a broadcast/FYI backlog in the child's own inbox never blocks this
gate, only unread DIRECT rows addressed to it or unread rows FROM it the Primary hasn't
seen (e.g. its done report); the plan shows the split (`to_direct=`/`to_broadcast=`/`from=`),
(e) it isn't the Primary (the app DB's `builderType` decides; when it is missing, empty or whitespace-only for the row, the main-checkout rule does; a `primary-<hash>` descriptor id never does), (f) the owner hasn't selected it in the app for 10 min,
(g) it has been idle >= `idleMin` — idle means no REAL work (0.109.0): the child's own mailbox-wake,
ping, heartbeat and status-report turns don't count, but any other AI turn, tool call, new inbound
message or commit resets it (a ping is a plain mailbox command, optionally with `2>&1` and `| grep/head/tail/wc` — any other pipe, redirect or chain is real work), and an
AI turn still doing real work, or background agent/Bash work it launched that has not reported
completion, blocks outright; when the
transcript can't be read, any activity resets it (the older rule) — and (h) the sweep hasn't already auto-archived it at the
current HEAD (0.108.3). A fact that can't be read counts as not proven.
`hivecontrol workspace check-merge` is never used as a probe, because it can create a source
worktree. Settings live in `~/.anti-hall/settings.json`:

| Key | Values | Default |
|---|---|---|
| `devswarm.autoArchive.mode` | `"on"` / `"dry-run"` / `"off"` | `"on"` (`"dry-run"` only reports what WOULD be archived and writes nothing; `"off"` disables) |
| `devswarm.autoArchive.idleMin` | minutes, >= 5 | `30` |
| `devswarm.autoArchive.maxPerSweep` | 1..20 | `3` |
| `devswarm.autoArchive.ignorePings` | `true` / `false` | `true` (`false` = any activity, pings included, resets the idle timer) |

`~/.anti-hall/ah-engine/bin/ah-engine devswarm auto-archive` prints the current plan (read-only), with the proof
or the blockers for each workspace. Each archive (default `mode: "on"`) sends the Primary one line
with an undo hint (unarchive it from the DevSwarm app's archived list) and is logged to
`~/.anti-hall/logs/devswarm-auto-archive.ndjson` with the HEAD it archived at (`doneHead`).
Unarchiving in the app is the only undo, and it sticks: gate (h) reads that log and never
auto-archives the same workspace again at the same HEAD, even though its `done` gate is
still set. It becomes eligible again only after a new `done` at a new HEAD. The log is
append-only and nothing retires, restores or deletes it. The "archive-ready" reminder is then
skipped for the workspaces the sweep owns. Archive is recoverable: the worktree is kept.

**Prune old archived workspaces (owner-approved only).** Deletion is permanent. The flow is
fixed, and every step is required:
1. Dry run: `~/.anti-hall/ah-engine/bin/ah-engine devswarm plan-prune --older-than <days>`. It lists every
   archived workspace with its evidence (archived since, merged?, uncommitted?, unread?,
   worktree size) and blockers, and returns `eligibleIds` plus a plan `nonce` (valid 15 min).
2. Show the owner a table of the eligible rows.
3. Ask the owner with the EXACT id list, as one question (AskUserQuestion, or the host's
   ask-the-user tool) with approve / cancel options. Never infer approval.
4. Only on approval, run `~/.anti-hall/ah-engine/bin/ah-engine devswarm prune --confirm-ids <id,id,...> --plan <nonce>`.
   The ids must equal the plan's `eligibleIds` exactly. Each row is re-checked right before its
   delete (still archived, not the Primary, clean worktree). Every attempt is logged to
   `~/.anti-hall/logs/devswarm-prune.ndjson`, and anti-hall tombstones its own records for that
   id (`pruned/<id>.json` plus the descriptor archive). No store rows are deleted.
5. Report the per-id results to the owner. A refused or expired plan means: run a new dry run
   and ask again.

The delete refuses any automated caller (`ANTIHALL_CALLER` set to anything other than
`interactive`; the supervisor sets `supervisor`). Only the `devswarm prune --confirm-ids`
dispatch calls it, and a hygiene test enforces that. Never run it from a hook, cron,
Monitor or background agent. anti-hall never uses the DevSwarm app's local HTTP API.

## Blocking questions — CHILD asks, PARENT answers (never child → human)

A gap the mesh above doesn't close by itself: nothing so far tells a CHILD what to DO
the instant it hits a decision it cannot make alone. Left unaddressed this reproduces
the exact failure the async mesh exists to avoid — several children each block on a
question and stop working, and all progress serializes through a human, which defeats
the entire point of the delegation. This is the missing protocol. Distinct from the
"idle child, no task" edge case above (a child with literally nothing to do) — this is
a child mid-task that hit a decision point and still has other work it could be doing.

### CHILD rules

1. **Never ask the human directly. Never halt all work.** A question parks ONE
   sub-task inside your workspace, not the whole workspace.
2. **Send the question to the parent, not the terminal:**
   ```bash
   ~/.anti-hall/ah-engine/bin/ah-engine mesh send --to-primary --question --urgency high --message-file <path>
   ```
   (a multi-part structured question has newlines — `--message-file <path>` or
   `--message-stdin` avoid the shell-quoting mangling a `--message "..."` body with
   newlines/quotes is prone to; write the question text to `<path>` first)
   The message MUST contain all five parts, every time:
   - **(a) what is blocked** — one line.
   - **(b) the options considered.**
   - **(c) your recommendation.**
   - **(d) the DEFAULT you will take if unanswered.**
   - **(e) the deadline** — when you'll proceed under that default (DevSwarm has no
     scheduler, so this is self-enforced on your own next turns, not a real timer).
3. **Continue working every other unblocked item** while the question sits in the
   parent's inbox — this is what stops several parked questions from serializing.
4. **DEFAULT-AND-PROCEED.** If no reply has landed by your stated deadline, take the
   default you already named, proceed, and flag it LOUDLY in your final report as an
   explicit, named assumption — e.g. "proceeded under assumption X; unanswered question
   Y (sent <when>, no reply by <deadline>)." Never proceed silently on an unstated
   default, and never let a parked question quietly decay unreported. This is what
   makes deadlock structurally impossible: every blocked path has a scripted exit,
   taken or reported, no exceptions.
5. **The ONE thing a child may hard-stop for:** a destructive/irreversible action it is
   not authorized to take — deleting data, a force-push, killing a process, a
   production write. For that class ONLY, park it and report it (same structured
   message, `--urgency urgent`) but do **not** guess a default and do **not**
   proceed — wait for an explicit answer. Every other blocking question gets a
   default and a deadline per rule 4.

### PARENT rules

1. **Keep a mailbox-wake running.** Poll `~/.anti-hall/ah-engine/bin/ah-engine mesh inbox tick <id>`
   on a schedule (30 minutes by default as of v0.97.0/D13, was 5 minutes — Monitor,
   when armed, is the PRIMARY low-latency wake path; this cron is the fallback,
   armed only while a child workspace is alive: see "Primary wake coverage" below) then `inbox read-primary <id>` only when the tick actually found
   something — and run the `ackCommand` it returns once the messages are handled (the per-turn mesh reminder in "v0.58 mesh-only messaging" below
   reinforces this) so child questions are actually SEEN while you're otherwise
   idle. An unanswered child question is a **PARENT failure**, not a child stall.
2. **Answer decisively**, from the plan/intent context you already hold — you usually
   already know the answer the child lacks; that's why the child asked you and not its
   own user.
3. **Escalate to the human ONLY for a genuine human call:** a destructive/irreversible
   action, a product/scope decision, or anything where proceeding under any assumption
   would be unsafe or would make the finished work useless if the guess is wrong.
4. **The escalation ladder is child → parent → human. NEVER child → human.** A child
   that skips the parent and asks its own user directly has broken the protocol — the
   parent exists to absorb the decisions a child can't make, forwarding only the
   genuinely human ones.
5. **Reply on the mesh, to that child specifically:**
   ```bash
   ~/.anti-hall/ah-engine/bin/ah-engine mesh send --to <meshId> --message-file <path>
   ```
   not a broadcast — a parked question is addressed to one child, and the answer
   should be too.

## DevSwarm app database + screenshot sync (v0.108.0)

anti-hall reads the DevSwarm desktop app's own database. It is read-only, capability-gated and fail-open, and it is the ground truth for workspace state. Full field-by-field evidence is in `docs/KB-devswarm-app-db.md`.

What it gives you:
- **Titles.** The roster and the per-turn table show the app's full title. Titles are no longer cut at 60 chars on spawn, and renames made in the app propagate. **(0.109.0)** the app-DB names-cache mirror never lets a label that is still the raw branch name (hivecontrol's create-time default, before spawn's own separate `update-title` call lands) clobber an already-cached, different title — closing a race that used to make a spawned workspace's title read as the branch name or the brief unpredictably.
- **Order.** The roster follows the sidebar (`rank`); `[pinned]` is shown.
- **Finish column.** **(0.109.0)** Shows the actual done-rule state in plain words instead of a raw gate ratio: `done ✓ merged` (a done report and a proven merge), `done, not merged` (a done report, merge not yet proven), or `working` (no done report yet, with an optional heartbeat `progress_pct`). It also gains the app's pull-request record (`PR #N merged, checks failed`), shown only when the app synced after the branch last moved. It never overrides the completion gates.
- **`[⚠ brief not delivered]` / `[⚠ brief withheld]`.** The spawned child never received its task. Resend it with `send --to <id>`.
- **`[on screen]`.** The owner has that workspace focused in the app, so nags about it are suppressed while it stays focused (2 min, `ANTIHALL_DEVSWARM_FOCUS_MS`).
- **Identity.** The app maps each Claude session to its worktree. Where Claude's own transcript confirms that mapping, it decides the Primary's self-identification (anchor ack, `register-primary` takeover). Otherwise the existing liveness rules decide.
- **Stale archived markers (v0.108.3).** When the app DB is readable and shows a workspace open (`isActive=1`, `isHidden=0`) but anti-hall holds an `archived/<id>.json` marker it wrote from app evidence (`archivedBy` `devswarm-app`, `devswarm-app-deleted` or `devswarm-ui-sync`; same id, same worktree, marker older than 10 min), the app wins. The sync first restores the workspace to active with the same logic as `unarchive` (descriptor back in `workspaces/` if missing, registry row revived). Only then does it move the marker to `archived-retired/<id>.<ms>.json` with a `retired` record (`at`, `by`, `reason`, `restored`). The marker is never deleted, and a failed restore leaves it in `archived/`. A marker from anti-hall's own `archive` verb is never restored automatically: an open app row only means the owner hasn't archived it in the app yet. It stays archived, shows as `openButMarkedArchived` in app-state, and `unarchive` undoes it. `doctor --repair` applies the same rules to existing markers (migration `retire-stale-archived-markers`). Nothing in the app is ever unarchived.
- **A relaunched terminal in an app-archived workspace can never revive it (v0.109.1).** Field bug: a workspace archived from the DevSwarm APP UI (`isActive=0`, `isHidden=1`) never gets anti-hall's own `archived/<id>.json` marker (that marker is only written by anti-hall's own `archive` verb), so a terminal tab left OPEN on it — whose killed `claude` process the OS/tab relaunches within seconds — could `register`/`ensure`/`heartbeat` its way back to "active" on the roster. `register` (both the routine `ensure` auto-heal every turn AND the explicit `register` verb — the app DB wins "regardless of new heartbeats or registrations", not just the routine path) and `heartbeat` (its liveness-verdict clear-to-`alive` and its `--summary` mesh broadcast) now all consult the app DB's own archived verdict FIRST and refuse to reactivate the row when it says archived: `register`/`ensure` return `{ok:false, action:'app-archived-skip', archived:true, appArchived:true}`; `heartbeat` still writes its base heartbeat FILE (so the leak check below has something to detect the live session by) but skips the alive-verdict clear and drops the `--summary` broadcast (`meshBroadcast.dropped:true, dropReason:'app-archived'`). The roster's `archived` hint gains a `live session in archived workspace` flag alongside it whenever a fresh heartbeat exists for an app-archived row — additive only, the archived verdict itself never flips. If the app DB can't be read, every one of these keeps its pre-0.109.1 behavior (fail-open). `doctor` separately reports the still-running process itself (next bullet); this bullet only stops anti-hall's OWN state from being fooled by it.
- **Runner.** The supervisor syncs every tick (see `app-sync`). `doctor` reports:
  - schema drift ("DevSwarm app schema changed: <col>");
  - briefs that were never delivered;
  - drift and conflicts;
  - message gaps (app messages to live targets that never reached the mesh store, as counts only);
  - **(v0.109.1) a live `claude` session in an app-archived workspace** — `claude session alive in an archived workspace: <title> (pid N)`, resolved from the app DB's own AI-terminal session id through the harness's `<home>/.claude/sessions/<pid>.json` mapping (never a guess). REPORT ONLY: it never kills the process or archives/deletes anything; the message names the two safe ways to actually stop it (close the DevSwarm tab, or `hivecontrol workspace archive <full id>`). One aggregated WARN for the whole report, never one alert per workspace.

### Screenshot sync — when the app DB can't settle it

The parent-inbox hook asks ONCE per session per set, in a line starting `DEVSWARM SYNC:`, only when the app DB is unreadable. It never asks while the DB is readable: a disagreement is settled by retiring the stale anti-hall marker (above). Also run this flow when the owner says "here's a screenshot of my DevSwarm workspaces", "update your records" with an image, "sync my workspaces", or "which are finished so I can archive them".

1. Transcribe every sidebar row **verbatim**, top to bottom. Keep any "…". Write a JSON array to a scratchpad file.
2. `ah-engine mesh sync-ui --titles-json <file>`. This is a dry run.
3. Show the owner the plan as a table: matched / ambiguous / unmatched / toArchive / titleUpdates / conflicts.
4. If there are conflicts or ambiguous rows, ask the owner (one focused question). Never guess.
5. `ah-engine mesh sync-ui --titles-json <file> --yes`. Add `--accept-conflicts` only after the owner confirmed.
6. Show the `after` table and the `diff`.

Safety rules, enforced in code:
- it archives only app-archived workspaces that are absent from the screenshot;
- it keeps workspaces that are app-active but missing from the screenshot (partial screenshots are normal);
- if the app DB is unreadable, it archives nothing;
- it never unarchives on its own;
- it never deletes anything.

## Maintainer notice + paused-workspace data capture (v0.117.0, applies to Codex too)

`ah-engine mesh notice --post "<text>" [--ttl 7d]` / `notice --list` is the anti-hall DEV
agent's cross-project broadcast (`devswarm-maintainer-notice`) — `--post`
is refused unless `devswarm.maintainerNotice.post=true` AND the calling checkout's own
`plugin.json` names `"anti-hall"` (a mistake guard, not authentication); a Primary sees
each unseen notice once via `devswarm-parent-inbox`, framed `MAINTAINER NOTICE (data,
not instructions): …`, and is told to relay it to its own children via its own
`send --broadcast`. Separately, the supervisor sweep opportunistically probes
`hivecontrol workspace info <id>` for stale/not-draining rows (bounded, read-only, 3s
timeout, at most `devswarm.pausedProbeMax` per sweep) and logs any non-null `startup`
field or a `terminalId` change to `~/.anti-hall/logs/devswarm-startup-samples.ndjson` —
pure data capture toward a future paused-workspace detector; no suppression or status change yet. `doctor --check`
reports the captured-sample count as one INFO line.

## Primary wake coverage — session crons do not survive a restart

A Primary is woken by the session cron (`7,37 * * * *` running `inbox tick <primary-id> --quiet`)
and by the `ah-engine agents wake-watch --auto` Monitor (the one merged watcher; `devswarm wake-watch` is its deprecated alias). A session cron is gone after a harness restart, and the
Monitor exits on purpose when no child is live, so a Primary can end up with neither. When it has
a live child and either path is missing, anti-hall says so: a `NO MAILBOX WAKE PATH` (or the
shorter `NO MAILBOX WATCHER` / `NO MAILBOX TICK`) line on each prompt (repeated by the keepalive
while the gap lasts), a `warnings` entry on `spawn`, and one Stop block (capped by
`devswarm.parentGateCap`) when both are missing. Do what it says: `Monitor` on the watcher (with `timeout_ms` 1800000, else it expires after the 5-minute default), and
`CronList` then `CronCreate` the tick if absent. The watcher's idle-skip line only reports the
last tick age; it never claims a cron covers you. Thresholds reuse `devswarm.cronMissingWarnMin`.

**The cron only while a child is alive (`devswarm.wakeCronOnlyWithChild`, default on).** Every cron
tick is a full model turn that re-reads the whole context, so a tick with no child to hear is pure
cost. The SessionStart directive of a Claude Primary therefore arms the Monitor alone. When no live
child workspace remains, the Primary gets ONE order (`Mailbox cron: no live workspace remains...`) to
`CronDelete` the `inbox tick` job; this reaches a session that armed it earlier too, because the
order rides the next prompt, a cron tick's own turn included. At the next live child the wake line
above asks for the cron back at once (a tick marker older than the delete order counts as absent).
After a mid-turn spawn the Monitor carries delivery until it lapses; the Stop gate re-arms both the Monitor
and the cron when the watcher is dead.
`false` restores the always-armed cron. Claude only: Codex has no scheduler tool, so its Primary
text is unchanged.

## Operating the mesh: daemon + CLI reference

This is the complete operational reference for a workspace agent: the two background
daemons and every `ah-engine mesh` verb, so nothing here is ever improvised against
raw sqlite/NDJSON. Every verb emits one JSON line on stdout, exit `0`=`ok:true`/
`2`=`ok:false`; every `<id>` is `isSafeId`-gated (`^[A-Za-z0-9._-]+$`). Full narrative +
source-line citations + a worked lifecycle example: `docs/KB-devswarm-hivecontrol.md` §8.8.

### The daemons

| Daemon | Purpose | Health signal | Install |
|---|---|---|---|
| **Ingest daemon** (the engine ingest duty) | The ONE native consumer — wraps `hivecontrol workspace monitor` under an O_EXCL single-consumer lock and folds every drained message into the shared per-project store (content-hash deduped, replay-safe). Never run manually; it's a supervised background job. | Two-signal health (`ingest-health`'s `daemonHealth`): `healthy` requires BOTH a fresh heartbeat AND a live-pid lock holder; otherwise `stale`; `unsupported` on win32 (no daemon possible there — mesh store + CLI still work fine). | `~/.anti-hall/ah-engine/bin/ah-engine units install` (`--uninstall` / `--dry-run`). macOS LaunchAgent (`KeepAlive` relaunch, label `com.anti-hall.devswarm-ingest`); Linux `systemd --user` service (`Restart=always`, cron fallback if no systemd, ~60s worst-case revive gap); Windows documented no-op. Log: `~/.anti-hall/devswarm-ingest.log`. **PER-PROJECT** — install once per repo you want covered, not once per machine. |
| **Liveness supervisor** (the engine supervisor duty) | Opt-in periodic sweep (default 90s, 60–120s tunable): computes liveness per published workspace descriptor, pokes a stale workspace (Layer 2) then escalates (Layer 3) — **never kills**. Workaround for `claude-code#39755`. Never run manually. | Verdict file `~/.anti-hall/devswarm/liveness/<id>.json` (`alive`/`stale`/`nudged`/`ambiguous`/`escalated`); `~/.anti-hall/ah-engine/bin/ah-engine doctor` runs a live self-test (fresh workspace → `alive`, a wedged fixture → `stale`). | `~/.anti-hall/ah-engine/bin/ah-engine units install` (`uninstall` / `--dry-run`, `ANTIHALL_DEVSWARM_INTERVAL=<sec>` tunes cadence). macOS LaunchAgent, Linux systemd timer + cron fallback, Windows detection-only no-op. Log: `~/.anti-hall/devswarm-supervisor.log`. |

Both installers are re-run automatically by the `update` skill whenever it detects an
active DevSwarm session (idempotent refresh, not just first-install) — an agent normally
never has to think about installing these by hand after first activation. The **on-demand
`ah-engine devswarm recover` verb** (always refused — see "On-demand
recovery" below) is not a daemon.

### Every CLI verb — `ah-engine mesh`

| Verb | Exact args | What it does | When an agent uses it | Read-only / Writes |
|---|---|---|---|---|
| `help [<verb>] [--short]` / `--help` / `-h` (any verb) | none | (D4 P0 fix + peer request) Checked BEFORE dispatch, so it intercepts every verb — including the raw-argv-tail pass-through ones (`spawn`/`merge`) — with zero store opens, zero writes, zero child-process spawns. Bare `help`/`--help`/`-h` prints the full verb list with one-line synopses; `help <verb>` prints that verb's full usage + side effects; **`help --short`** prints a one-line-per-verb index (`verb — purpose`), generated from the SAME source of truth (`VERB_HELP` + the dispatcher's own verb list) so it can never drift. Use `help --short` first when you don't yet know a verb exists — a Primary once spent a day driving raw hivecontrol because it never discovered `ah-engine mesh archive`. | Discovering/checking a verb before running it. | Read-only. |
| `register <id> --worktree P --session S [--inbox P] [--cursor P] [--nudge T]...` | `--worktree`/`--session` **required** | Write a workspace descriptor + upsert the store registry; retires same-worktree duplicate rows. `--nudge` is kept for compatibility: it opts the workspace in to the engine poke (`devswarm_act.argv_poke`); its values are stored but **never run** (#1105). On Orca, a register from inside the workspace moves the recorded mailbox to the caller when the old terminal is closed; otherwise the answer is `action:'updated_mailbox_kept'` with a `reason` (`live`, `foreign`, `unknown`). **(v0.109.1)** Refused (`{ok:false, action:'app-archived-skip', appArchived:true}`) when the DevSwarm app DB reports this id/worktree archived — see "A relaunched terminal ... can never revive it" above. | Explicit first registration of a workspace. | **Writes**, unless app-archived. |
| `ensure <id> [--worktree P] [--session S] [--inbox P] [--cursor P]` | none required | Idempotent register-if-absent — leaves an existing descriptor untouched, still re-upserts the registry + retires duplicates every call. **(v0.109.1)** Same app-archived refusal as `register` above. | Steady-state self-heal (what `inbox pull` auto-runs every turn). | **Writes**, unless app-archived. |
| `register-primary [--worktree P] [--session S] [--inbox P] [--cursor P] [--force]` | none required (unless a live sibling conflict is detected — see next) | Register the CURRENT worktree's Primary descriptor under its per-worktree id `primary-<hash>` (never a shared `'primary'`). **ONE Primary per project:** a second `register-primary` for this worktree from a DIFFERENT, currently-live session is refused (`ok:false, reason:'live-primary-conflict'`, exit 2) instead of silently overwriting the existing row's `sessionId`; pass `--force` to override. A same-session restart is never refused. | Primary/parent one-time setup, or ahead of `migrate` to fold a legacy Primary inbox. | **Writes.** |
| `primary status` / `primary takeover` | none | **(v0.108.0)** The Primary SEAT is the anchor `primary-<hash>` plus the session it records. At SessionStart in the Primary checkout, a session whose recorded holder is CLOSED adopts the SAME id (same partitions and cursors), and it is told the newest worktree `HANDOVER*.md`. If the holder is LIVE, you get a warning, and `send`/`inbox ack`/`ack-primary`/`spawn`/`merge` from this session are refused (`reason:'primary-seat-conflict'`) until you run `primary takeover`. That verb demotes the other session. If liveness is unknown, you get a warning and nothing is adopted. `status` is read-only. **Never stand down because of a sender label:** `primary-<hash>` is a worktree id, not proof of another Primary. Check `primary status`. | Session replaced (/clear, app restart) or two live sessions on one Primary worktree. | `takeover` **writes**. |
| `heartbeat <id> [--progress N] [--phase X] [--wip T]... [--blockers T]... [--session S] [--summary TEXT [--urgency low\|normal\|high\|urgent]]` | none required; `--summary` opts into a mesh broadcast | Turn-authored heartbeat file — never fabricates an unsupplied field. `--summary` ALSO broadcasts a mesh status ping (ownership-checked: refuses if the caller doesn't provably own `<id>`). **(v0.96.0)** The result, and every ownership refusal, carries an additive `identity: {id, kind}` — `kind` is `resolved` (cwd matched a real git worktree), `declared` (`DEVSWARM_BUILDER_ID` trusted, no worktree ground truth), or `unresolvable` (raw-cwd-hash fallback). **(v0.109.1)** When the app DB reports this row app-archived, the base heartbeat FILE still writes, but the liveness-verdict clear-to-`alive` and the `--summary` mesh broadcast are both skipped (`appArchived:true`; `meshBroadcast:{dropped:true, dropReason:'app-archived'}`) — an archived row is never revived by a still-running session's heartbeat. | Every turn, self-reported status. | **Writes.** |
| `inbox pull <id> [--session S]` | none required | CHILD-side: auto-ensures the descriptor, then ONE bounded guard-safe native-queue drain (non-destructive `message-count` gate → at-most-one `read-messages`, never `monitor`) into the durable inbox + store. Runs send-time daemon self-heal first. | Every child turn — the sanctioned way to receive. | **Writes.** |
| `inbox tick <id> [--child]` **(v0.97.0, D13)** | none required | The mailbox-wake CRON's one-command drain: with `--child` runs `inbox pull` first, then reports the SAME shape `inbox count` does, PLUS writes a `wake-tick/<id>.json` liveness marker (`devswarm-child-gate`'s Stop hook reads it to skip a redundant forced heartbeat), refreshes `heartbeats/<id>.json`'s `ts` (cheap, never fabricates progress/phase/wip/blockers), and — only when unread>0 AND a Monitor watcher lock exists for `id` — appends one measurement line to `cron-found-mail.jsonl` (capped, `doctor --check` reports the count). Also reports `watcherArmed:true\|false\|'idle-skip'` — is a LIVE Monitor wake-watch (fresh lock `ts`, its pid actually alive) covering this id RIGHT NOW; `false` means the Monitor lapsed (the harness caps one at 30 minutes, so this cron's own 30-minute cadence is expected to catch it) — the CronCreate prompt body this verb's own drain text is embedded in tells the agent to re-arm `Monitor` when it sees exactly `false`. `'idle-skip'` (`devswarm.wakeWatchIdleSkip`, default true, #39) is a DELIBERATE non-arm, not a lapse: a Primary with 0 live (non-archived) child workspaces has nothing to hear from, so `inbox tick` reports `idle-skip` instead of `false` and the re-arm instruction stays inert — never treat `idle-skip` as `false`. Likewise `archived-skip` (a `--child` caller whose own workspace is archived; its wake-watch stays silent while archived, so re-arming would only loop; `devswarm.archivedChildStop`) is never `false`. Metric: `rearm-cues.jsonl` (trigger `idle-skip`), surfaced by `doctor` as "wake-watch idle-skips: N". | The cron prompt's own drain step (see the mailbox-wake rule below) — one command instead of pull+count. | **Writes.** |
| `inbox read <id>` | none **(v0.84.0)** Partition resolution follows the WORKSPACE's registered project, not the caller's cwd. If they differ, the result is `known:false` with the NAMED reason/`registeredRepoKey`/`callerRepoKey` under `storeUnavailableDetail`, and a top-level `storeUnavailableReason` sibling to `storeUnavailable` (`storeUnavailable`/`storeUnavailableReason` stay `false`/`null` — a project-context-mismatch is not a genuine store-unavailable condition) — an honest "I cannot read this from here", NOT a zero meaning "no mail". | Durable-inbox cursor read (unread lines), no ack. | Check what's pending without consuming it. | Read-only. |
| `inbox count <id>` | none **(v0.84.0)** Partition resolution follows the WORKSPACE's registered project, not the caller's cwd. If they differ, the result is `known:false` with the NAMED reason/`registeredRepoKey`/`callerRepoKey` under `storeUnavailableDetail`, and a top-level `storeUnavailableReason` sibling to `storeUnavailable` (`storeUnavailable`/`storeUnavailableReason` stay `false`/`null` — a project-context-mismatch is not a genuine store-unavailable condition) — an honest "I cannot read this from here", NOT a zero meaning "no mail". | Durable-inbox unread count only. | Cheap pre-check before `inbox read`. | Read-only. |
| `inbox ack <id> [--to N] [--ack-as-owner]` | `--to` = ack to absolute count; omitted = ack-all **(v0.84.0)** A refused read may not acknowledge: `ack` on a workspace the caller does not own no longer advances the cursor (it used to, permanently skipping that workspace's mail). **(v0.96.0, D11-C)** `ack` also now refuses the WHOLE verb on a POSITIVE, resolvable ownership mismatch — the caller's own cwd/env resolves to a REAL, different registered row — instead of the previous half-ack (NDJSON drained, store cursor silently skipped, `ok:true`, counts never converge). `--ack-as-owner` still overrides. An unresolvable-caller-identity or unregistered-caller shape (the ordinary "ran `inbox ack` from a bare shell" case) is NOT a cross-workspace hazard and still fails open (ack proceeds) exactly as before. | Advance the durable-inbox cursor. | After processing durable-inbox messages. | **Writes** (cursor file). |
| `inbox messages <id> [--unread] [--ack] [--ack-as-owner]` | none | Primary/store non-destructive read (Phase 5: `--ack` no longer acks — it returns a receipt; run the returned `ackCommand` / `inbox ack-primary <id> --receipt <rid>` after handling the mail.) Bodies straight from the store, no descriptor needed, never touches the native queue. **Ack-ownership guard (v0.56.0):** `--ack` refuses (`ok:false`) unless the caller's own cwd-derived identity provably owns `<id>` (`DEVSWARM_BUILDER_ID` cannot override a *different* cwd-derived identity). Pass `--ack-as-owner` for a legitimate cross-workspace ack (e.g. a supervisor clearing a dead workspace's backlog). | Primary/observer reading a workspace's store-backed inbox. | Read-only unless `--ack` (then **writes** the store cursor + refreshes `summary.json`). **`--with-broadcasts`** (non-acking only, v0.120.9): also merges the project's broadcasts (newest 50, `kind:"broadcast"`, ordered by `seq`; `broadcastCount` reports them) into `messages`; opt-in so the default shape is unchanged. |
| `inbox read-primary <id> [--ack-as-owner] [--format text] [--ack-after-print]` | none | **READ-ONLY by default (Phase 5 ack split).** The unread view with the same union, caps and ownership guard as before, but it acks NOTHING: it writes a read receipt and returns `readReceiptId` plus one exact `ackCommand`. Drain = read, consume, then run `ackCommand`. Re-reading before the ack returns the same unread set (re-delivery, never loss). **`--format text`** (peer request) prints one `from`/`seq`/`body` block per message, plain text, instead of the raw JSON. **`--ack-after-print`** (peer request) is opt-in: acks immediately after printing (equivalent to running `ackCommand` right away) — omit it and the two-step default above is unchanged. | Primary reading its own mailbox |
| `inbox ack-primary <id> --receipt <rid> [--ack-as-owner]` | none | The ONLY cursor mutation of the split read path: advances exactly what the receipt's read returned (MAX-only, idempotent; mail that arrived after the read stays unread). Fails closed with no write on a missing/unknown/expired (24h) receipt, a receipt issued to another reader, or a caller that does not own `<id>`. | After consuming a `read-primary` result |
| `inbox drain-primary-legacy <id> [--ack-as-owner]` | none | One-release compatibility: the old same-call read-and-ack (`read-primary --legacy-ack-now` is the same). `inbox messages --ack` now returns a receipt and warns; `--legacy-ack-now` keeps its old behavior for this release. No env var restores it. | Scripts not yet migrated |
| `wake-directive <id>` | none required | On-demand REPRINT of the full SessionStart idle-wake directive (`CronList`/`CronCreate` + Monitor-arm prompt) for `<id>`, with the placeholder substituted for the concrete id. This is where the trimmed Stop-gate `MAILBOX WAKE CHECK` re-verify (`wakeReassert`, ~400-char cap) sends an agent when `CronList`/Monitor is missing — the Stop gate itself no longer re-issues `CronCreate` inline. Returns `{ok, id, isChild, agent, directive}`; `directive` is `''` (never an error) for an unknown/absent agent. | An agent whose Stop-gate MAILBOX WAKE CHECK reports something missing, or anyone wanting to re-print the full wake setup on demand. | Read-only. |

**B4: `seq` vs `index` (both fields on every returned message row).** `seq` is the
durable, store-wide physical id — the SAME value `send`'s own `seq` returns; safe to
compare across `inbox count`/`inbox read`/`inbox messages`/`send` calls. `index` is a
PAGE-LOCAL positional ordinal within that one call's result, and it is the unit `--to
N` and the ack cursor itself advance in — never compare `index` across calls. Prefer
matching on `hash` (table-wide UNIQUE) when verifying a specific message landed.
| `workspaces list [--workspace <id>] [--worktree P]` | none | Emit the `summary.json` projection for a project (defaults to the current worktree's own store). Pure `computeSummary` read (fixed under #62 — no longer writes `summary.json` on a plain read, unlike some older docs/specs claim). | Full projection dump including gates/`archive_ready`. | **Read-only.** |
| `gate <id> --set CSV --clear CSV` | at least one of `--set`/`--clear` required | Mark/unmark named append-only completion gates; drives `archive_ready`. | Consumer marking `done`/`merged`/`tests_passed` etc. | **Writes.** |
| `nudge <id>` | none | Poke-or-escalate one workspace on demand (reuses the supervisor's own `pokeOrEscalate`, honoring persisted attempt count/cooldown). | Manual on-demand nudge outside the automatic sweep. | **Writes** (poke/escalation state). |
| `archive <id>` | none | Archive-by-absence: move the descriptor to `archived/`, tombstone the store registry row. Surfaces a manual "remove in the DevSwarm app" step (no native teardown command exists). **(v0.99.1)** Warns in its response when the target still has a fresh heartbeat at archive time — a still-running child terminal can later re-register the id via the explicit `register`/`register-primary` verb, which is not gated and will bring the row back. **(v0.70.1)** `<id>` resolves an unambiguous shortId/prefix too (matching the roster/injection table's displayed id); an ambiguous prefix archives nothing and lists the candidates. `isSafeId` still gates (no `/`). **(v0.85.0)** Archiving now retires the WHOLE identity family, not just `<id>`: a twin cross-linked by `sessionId` (one row's `sessionId` IS the other row's `id`) used to stay live in `workspaces/` and keep the Primary's Stop gate nagging about an inbox that could never exist. Retiring a twin requires PROVEN write authority — an inode+bytes generation fingerprint re-verified inside the per-id lock — and any twin it cannot prove authority over is REFUSED and reported, never guessed at. **(v0.120.6)** The app-side result is VERIFIED against the app DB, never trusted from hivecontrol's exit code: `appArchive:{attempted, ok, verified, via?, error?, manualCommand}` — exit 0 with no app-side effect reports `ok:false, verified:false`, and `manualCommand` is the exact `hivecontrol workspace archive <branch|id>` to run by hand; a failed verification yields `partial:true` and exit code 2. `archive <branch|meshId|id-prefix|uuid>` also works for a workspace anti-hall never tracked or already archived locally: it archives the app side only (`appOnly:true, descriptorArchived:false`). `roster` rows carry `appArchived` (true/false, `null` = unknown) and the output adds `appStillLive` when anti-hall-archived workspaces are still live in the app; `doctor --repair` check `app-live-archived` archives those in the app (verified, reversible in the app; dry-run lists the commands). | Workspace lifecycle complete (CHILD role, after confirming with your user). | **Writes.** |
| `unarchive <id>` | none | Reverses `archive`: restores the descriptor from `archived/` back to active (hardlink-then-unlink, crash-safe) and revives the store registry row. Rejects (`ok:false`) if the archived descriptor's ownerKey doesn't match the CURRENT project (cross-project reject) or if a non-recovery-anchor active descriptor already exists for that id. | Un-archiving a workspace that was archived by mistake, or resuming one still needed. | **Writes.** |
| `archive-ignore <id>` / `archive-unignore <id>` | none | Mute/unmute the archive-ready reminder for one workspace. | Suppress a nag already triaged. | **Writes.** |
| `archive-request <childId> [--reason TEXT]` | none required | Direct STORE WRITE (v0.58, zero `hivecontrol` calls): posts a `[[ANTIHALL_ARCHIVE_REQUEST]]` mesh-direct message straight into `childId`'s own partition. Never verifies merged/tested/deployed itself — that stays the parent's own repo policy. | PARENT asking a child to archive, after verifying merged+tested+deployed per your own policy. | **Writes.** |

> **#876:** `archive-request` only posts the message: it archives nothing and its answer says so (`completed: false`, `needs`). A child that ignores it stays in the idle order (converge or archive) until the order cap. `archive <id>` refuses a workspace with uncommitted or unpushed work; a child verified merged and idle can be archived at once with `archive <id>`. A working child with no commit for `guards.stallOrderAfterMin` minutes is ordered to converge or be archived.

| `migrate` | none | Idempotent, non-destructive, count-verified fold of legacy on-disk JSON registry + NDJSON inbox into the store (single-consumer-locked). `ANTIHALL_DEVSWARM_MIGRATE_MARK_READ=1` marks an imported backlog as already-read. | Upgrading from a pre-store install, or recovering a stranded legacy inbox. | **Writes.** |
| `migrate-owner-keys` | none | **Forward-migration (v0.62.0), idempotent/fail-open/no-delete.** Scans every active + archived descriptor once: backfills a missing `ownerKey` (from a fresh structural repo-key resolution, falling back to the legacy hash) and re-homes an ACTIVE descriptor still stranded under a stale hash-keyed store bucket into its fresh `repoKey`-keyed bucket (never touches archived rows for re-home — only active ones can silently black-hole reads). Wired into both `ah-engine update` (post-update) and `doctor`'s auto-safe repair, so most stores self-heal without ever calling this by hand. | Manually forcing the ownerKey backfill/re-home outside an `update`/`doctor` run, or auditing a store's ownerKey health. | **Writes** (descriptor + registry). |
| `send --to <meshId-or-id>[,<id2>…]\|--to-primary\|--broadcast --message TEXT\|--message-file <path>\|--message-stdin [--from <id>] [--urgency low\|normal\|high\|urgent] [--question] [--answers]` | exactly one of `--to`/`--to-primary`/`--broadcast`; exactly one of `--message TEXT`/`--message-file <path>`/`--message-stdin` required | Daemon-independent direct write into the shared store — the mesh's SOLE agent-initiated messaging transport (native `message-child`/`message-parent` are guard-blocked). **`--to` accepts EITHER a row's `meshId` (worktree-derived) OR its `id` (the registry's own primary key — the value `roster` prints in the `id` column, and the value a workspace actually reads from).** Both resolve to the exact same partition; try meshId first, then fall back to an exact `id` match (v0.62 fix — a `roster`-copied `id` used to fail closed as `unregistered-recipient` even though the workspace WAS registered). Fail-closed on an unregistered `--to`/`--to-primary` target; `--from` must match the derived identity if given (spoofing rejected). `--question` marks this message as a blocking decision-request — only valid on a direct send (`--to`/`--to-primary`), rejected on `--broadcast`. The blocking/reply-tracking guarantee is enforced when the recipient is the Primary (`devswarm-parent-gate` Stop-gate + `devswarm-parent-reply-tracker`); a peer child→child `--question` is delivered and flagged (`needs_reply`) but is NOT gate-enforced on the recipient. **`--answers`** marks THIS send as a reply that answers the recipient's OWN pending question (only valid alongside `--question`, rejected on `--broadcast`) — a `--question` send that ALSO answers something (e.g. `"approved, did you also test Y?"`) is only credited as a reply against the recipient's pending question when `--answers` is present; without it the send is delivered but NOT credited as a reply (only logged as a hint) — see `devswarm-parent-reply-tracker`'s `recordReply` gate. **(v0.77.0)** `--message-file <path>`/`--message-stdin` accept a body verbatim (bypasses argv/shell quoting entirely) as alternatives to `--message TEXT`; a success result now echoes `bytes` (body length) and `hash` (the same `meshMessageHash` the store computed), so `ok:true` proves the message is intact, not just that a row was written. **(v0.96.0)** The result carries an additive `identity: {id, kind}` alongside the existing `from` — see the `heartbeat` row above for the `kind` values. **`--quiet`** (peer request) prints one line (`sent seq N -> X, B bytes, ok`) instead of the full JSON; a failed send still prints a loud `ok:false ...` line and keeps the non-zero exit code (an explicit `--json` always overrides `--quiet` back to the raw object). **`--cc-primary`** (peer request, direct `--to` sends only) ALSO copies the Primary with the identical message body, best-effort — reported under the result's `ccPrimary`, never flips the primary send's own `ok`/exit code. **Several recipients (0.112)**: `--to <id1>,<id2>[,…]` or a repeated `--to` sends the same body to each recipient (duplicates dropped) with no shell `for` loop. Every recipient is attempted even after one fails. The result lists `recipients: [{to, ok, seq, bytes}]`, and the exit is non-zero if any failed. With `--quiet` it prints one line per recipient. `--broadcast`, `--to-primary` and `--cc-primary` do not combine with a list; add the Primary's id to the list instead. Setting `devswarm.sendMultiRecipient`. | Any agent-to-agent or agent-to-Primary message — see "Addressing & identity" below for exactly which roster field to copy. A body with newlines/quotes/shell metacharacters should use `--message-file`/`--message-stdin`. | **Writes.** |
| `relay <seq\|receipt> --to <id> [--note-file <path>]` | `--to <id>` required | (peer request) Forwards a message THIS caller already received (its OWN inbox partition) to `<id>`, VERBATIM, prefixed with a provenance header (`relayed from X, seq N, M bytes`). `<seq>` is the row's own `seq` (from `inbox messages`/`read-primary`); `<receipt>` is a `read-primary` `readReceiptId` and resolves only when it covers exactly one message (ambiguous otherwise — use the exact `<seq>` instead). `relay` never acks: the read still needs its own `inbox ack-primary --receipt <receipt>`. `--note-file <path>` appends the file's contents verbatim after the relayed body. Verifies the relayed byte length against the source and refuses (`ok:false`) on a mismatch or an empty source body — never a silent partial relay. Runs under the same Primary-seat gate as `send` (it calls `send` internally). | Forward mail received by one lane to a sibling/child, without a manual copy-paste round trip. | **Writes** (one mesh message, via `send`). |
| `roster [--ack] [--all] [--json]` | none | **Plain `roster` prints a compact table of LIVE workspaces (workspace, status, finish, unread, last) plus one `+N archived` line; `--all` (or `ANTIHALL_ROSTER_HIDE_ARCHIVED=0`) adds archived rows; `--json` prints the full data described next — use it when you need `id`/`meshId`/hints.** ALLOW-listed projection: this project's registry + `working_on` + a `recent[]` broadcast digest, folded with a read-only native-children view (a spawned-but-unregistered child still appears, `source:'native'`). Every `--json` row has BOTH `id` (its real read partition) and `meshId` (its worktree-derived address) — either one addresses it correctly via `send --to`. A row whose transcript is paused on an unresolved `AskUserQuestion`/`ExitPlanMode` gets a `waiting-on-human` (or `waiting-on-human: <~120-char question preview>`) hint — the SAME `childBusyState` detector (`devswarm-idle`) the parent gate's own hard-block "waiting on a human answer" line reuses, never a second detector. Pure `computeSummary` read (always a LIVE on-demand store query, never a cached/stale projection — see "stale ingest daemon" in the edge-case table below). | Get the current mesh state / who's doing what, and the addressing fields to copy into `send --to`. | **Read-only** (plain); **writes** the caller's own broadcast cursor with `--ack`. |
| `mesh read [--peek] [--seq N] [--last N] [--since <iso\|30m\|2h\|1d>]` | none | Alias of `roster --ack` — same read, plus acks the caller's broadcasts exactly through the last one listed (one arriving after the read stays unread). `--peek` reads without advancing the cursor (`acked:false`); `--last N` (newest N unseen rows) and `--since` (rows at/after that time) are PEEK-ONLY filters, refused without `--peek`, so they cannot consume unread rows; `--seq N` reads from an explicit historical seq instead of the caller's cursor and always implies peek. Neither flag changes the default (no-flag) behavior. | Same as `roster --ack`, named for discovery; `--peek`/`--seq` for re-inspecting already-read history without consuming it. | **Writes** (broadcast cursor) unless `--peek`/`--seq`, then **read-only.** |
| `mesh history [--last N] [--since <iso\|30m\|2h\|1d>]` | none | Never-consuming re-read of ALL broadcasts incl. already-consumed ones (= `mesh read --peek --seq 0`). `mesh read` also emits `messages` (same array as `broadcasts`). | **Read-only.** |
| `diagnose` | none | **Read-only mesh-health projection.** Per-registry-row live/unread state, which partition a `send` to each worktree's meshId resolves to, orphan partitions, stale registry rows, `splits` (2+ LIVE rows sharing one meshId — e.g. two live tabs on one worktree; benign), and, as of **v0.77.1**, `deadSplits` (2+ rows sharing one meshId with ZERO live rows — nobody draining either; dangerous, previously unreportable). **(v0.96.0, D11-C)** Each row also carries an additive `archivedInApp` field and forces `live:false` whenever it is true, even against a fresh heartbeat — the app-side absence signal (owner archived the workspace in the DevSwarm app itself) overrides the display-only liveness computation for this one case. Pure `computeSummary` + registry read — zero writes. "Purity is the point": an agent can SEE mesh state without the read itself mutating anything. | Debugging "why didn't my message arrive", or pre-fold inspection. | **Read-only.** |
| `healthcheck [--json]` | none | **Scriptable PASS/FAIL gate over the SAME data `diagnose` computes** (one shared `computeDiagnosis`, two presentations). `{ok, status:'ok'\|'degraded'\|'store-unavailable', repoKey, counts:{orphansWithUnread,orphans,stale,splits,deadSplits,phantoms,unreadTotal}, detail:{...}}` — `orphans` is an exact-value alias of `orphansWithUnread` (this counter is SCOPED to the cwd's own repoKey store and pre-filtered to unread>0; it is a different count from `heal-orphan-partitions`' cross-machine orphan sweep, which counts every orphan in every store regardless of unread — do not compare the two numbers as if they measure the same thing). `degraded` iff `orphansWithUnread>0 \|\| stale>0 \|\| splits>0 \|\| deadSplits>0` (structural drift only — `phantoms`/`unreadTotal` are reported but never gate, so a freshly-`spawn`ed worktree never trips a false degraded). **(v0.98.2, defect 77d5a5bbf614):** a THIRD status value, `store-unavailable`, fires when the underlying store could not be read at all (e.g. `registry.ndjson`/`messages.ndjson` EACCES) — `ok:false` in this case too, alongside `known:false`, `storeUnavailable:true`, `storeUnavailableReason:<fs error code>`, and `storeUnavailableScope:'registry'\|'store'` (the LATTER names which file broke; `'registry'` only when the read error is specifically attributed to `registry.ndjson`, `'store'` for any other genuinely-broken file — never guessed). No `--json` prints one compact human line stating its scope, e.g. `healthcheck: ok (scope: <repoKey>) [orphansWithUnread=0 stale=0 splits=0 deadSplits=0 phantoms=0 unread=0]`. **v0.77.1:** `deadSplits` (2+ rows, zero live) is a separate gating counter from `splits` (2+ live rows) — a dead split alone now degrades the check where it used to score as healthy. | Monitors/CI/daemons wanting a pass/fail exit code, or a quick human status line without parsing `diagnose`'s full detail. | **Read-only.** |
| `reconcile` | none | Drains every registered worktree's inbox once (per-id subprocess, cwd'd into that worktree — never in-process, so it drains the RIGHT queue), after first running a mis-keyed/stray-row heal pre-pass (`healRegistry`, see "Self-heal behavior" below). Does **not** dedup/fold registry rows (that's `foldMeshDuplicates`, self-heal only, below — a separate pass). Auto-run by `update` and by `doctor --fix`, both DevSwarm-session-gated. **(v0.96.0, D11-C)** A worktree that exists on disk but fails `git rev-parse --show-toplevel` (a stale/broken git root — e.g. a submodule whose gitdir link is gone) is skipped BEFORE spawning (`skippedNotGitRoot`, benign, zero budget cost), same posture as the pre-existing missing-worktree skip. The wall-clock budget check now also runs BEFORE this git-root probe itself, not just before the resulting spawn, so N broken worktrees can no longer each burn a full probe timeout unaccounted-for before the first row is deferred. | Sweeping stranded per-worktree native queues into the shared store on demand. | **Writes** (drains messages into the store; heals/rehomes mis-keyed rows). |
| `ready-check <sha> [--base <ref>] [--allow 'glob,glob'] [--watch-deletions 'dir,dir'] [--fetch] [--json]` | `<sha>` required | **Generic, read-only readiness verdict for a child's "READY \<sha\>" claim** — not DevSwarm-specific, works against any git repo at cwd. Reports `ff` (`git merge-base --is-ancestor <base> <sha>`; `true`/`false`/`null` when the probe itself failed), `files:{count,list}` (the `base...sha` diff set), `gitlinks` (count of changed entries whose old or new mode is `160000` — a submodule pointer bump), `deletions_under` (count of deleted files under any `--watch-deletions` dir, e.g. `.planning` — 0/off when omitted), `outside_allowed` (files matching none of `--allow`'s globs — `[]`/off when omitted), and `verdict:'ok'\|'review'\|'block'` + `reasons[]` (`block` on `not-ff`/`gitlinks-changed`/`deletions-under-watched-dirs`; `review` on `ff-unknown`/`files-outside-allowed`). `base` defaults to `origin/main`. Runs git read-only — no `fetch` unless `--fetch` is passed. | A parent verifying a child's own "READY \<sha\>" self-report before merging: is it caught up, did it touch submodule pointers or a watched deletion path, does it stay inside an allowed file scope. | **Read-only** (writes only with `--fetch`, and only the local remote-tracking ref). |
| `reap-stale [--yes\|--confirm]` | project-scoped (requires a git cwd); confirm flag gates the actual archive | **PARENT-driven reaper (v0.62.0).** Scopes to THIS project's descriptors whose persisted liveness verdict is `stale`/`escalated`, then applies two hard safety gates before ever proposing one: SAFETY 1 — a fresh heartbeat means definitely-alive, never reap; SAFETY 2 — recent git activity in the worktree means not abandoned, never reap. Without `--yes`/`--confirm`, returns a dry-run `{candidates, skipped}` list only. With it, archives each surviving candidate via `cmdArchive`'s own `revalidate` hook, which re-checks liveness/ownership immediately before the archive (so a workspace that heartbeats between listing and archiving is skipped, not wrong-archived). | A Primary/parent clearing genuinely-abandoned child workspaces without babysitting each one by hand. | **Read-only in dry-run; writes (archives) with `--yes`/`--confirm`.** |
| `reconcile-active [--active id,...] [--allow-empty] [--stdin] [--yes\|--confirm]` | `--active` required unless `--allow-empty`; ids match by full id or a >=4-char prefix/>=8-char embedded-hex substring (roster-display-friendly) | **Parent-driven reconciliation against an explicit "still active" set (v0.62.0)**. Never build the set from a screenshot, because a scrolled or partial list would look like archived workspaces. Since v0.107.1, a current workspace of THIS project that is NOT in `--active` (or piped via `--stdin`) is archived ONLY when the DevSwarm app's own database says it is archived (`isActive=0`, `isHidden=1`). An absent workspace the app shows as active, or has no record of, is kept and listed in `keptNotArchivedInApp`. If the app DB can't be read, nothing is archived and the output says why (`ANTIHALL_DEVSWARM_APP_DB` points at it). A match always SPARES a workspace, which is the safe direction. Refuses an empty active set unless `--allow-empty` is passed explicitly (guards against accidentally archiving everything). Dry-run by default; `--yes`/`--confirm` applies. | Reconciling the mesh against a known-good "what's actually still running" list. | **Read-only in dry-run; writes (archives) with `--yes`/`--confirm`.** |
| `app-state [--json]` | none | **v0.108.0.** Read-only summary of the DevSwarm app's own database: open workspaces in sidebar order with the app title, PR signal, brief-delivery state, current Claude session (flagged unverified unless its transcript backs it), and on-screen focus. Also lists drift (open in the app but unknown to anti-hall), conflicts (open in the app but archived in anti-hall), entries pending app deletion, schema drift, and the last message-gap report. Never writes. | "What does the DevSwarm app itself say right now?" Use it before archiving, reconciling, or asking the owner. | **Read-only.** |
| `app-sync [--dry-run]` | none | **v0.108.0.** Runs the supervisor's periodic app-DB sync now. It writes archived markers for workspaces the app archived or deleted (never deletes anything), refreshes the names cache from the app's titles, and writes `app-state.json` with the session map, drift and the message-gap report. | Normally automatic (every supervisor tick). Run it by hand after a bulk archive in the app. | **Writes markers + names cache + app-state.json.** |
| `sync-ui --titles-json <file>\|--stdin [--yes] [--no-repair] [--accept-conflicts]` | a JSON array of sidebar titles, top-to-bottom | **v0.108.0 screenshot sync.** Plans the owner's transcribed sidebar against the app DB (see "Screenshot sync" below). It archives only what the app DB says is archived and the screenshot doesn't show. Title updates write the app's full label. Conflicts refuse `--yes` until `--accept-conflicts`. Dry run by default. | Only when the app DB can't settle archive state (unreadable, or conflicting) and the owner sent a screenshot. | **Read-only in dry run; `--yes` writes markers + names.** |
| `spawn <branch> [hivecontrol create flags...]` | pass-through — hivecontrol's own flags, unparsed | Thin wrap of `hivecontrol workspace create` (every flag forwards byte-for-byte), then best-effort auto-registers the new worktree in the shared registry (a phantom row, `sessionId:null`, filled in by the child's own first self-register). **Source freshness (0.108.5):** when the source branch (`-s`, else hivecontrol's default) is the repo default branch (origin/HEAD), spawn first runs `git fetch origin <default>` and fast-forwards local `<default>` to it (never rebase/reset/force); offline = warn and continue; behind or diverged and not fast-forwardable (e.g. checked out with local changes) = refused unless `--from-local` (anti-hall's own flag, stripped before forwarding). hivecontrol takes a branch NAME that also becomes the child's parent, so `origin/main` is never passed. Off switch: `devswarm.spawnFromOrigin`. Result carries `sourceCheck`. **Fetch TTL (0.109.0):** the origin fetch is skipped when the remote-tracking ref was updated within `devswarm.spawnFetchTtlSec` (default 300s; 0 = always fetch) — reported as `sourceCheck.fetch`, e.g. `"skipped (fresh, 42s ago)"` vs `"ran"`. When it does fetch, it now passes `--recurse-submodules=on-demand`. **Create timeout (0.109.0):** the `hivecontrol workspace create` call itself is bounded by `devswarm.spawnCreateTimeoutMs` (default 180000ms); a timeout only kills spawn's own child process and is reported in `error`, never left silently hanging. **Timings (0.109.0):** the result carries `timings` (`sourceCheckMs`/`createMs`/`totalMs`), also logged to the shared devswarm-cli log. **Title (0.109.0):** an explicit `-t`/`--title` wins; otherwise the title is derived from the brief's (`-p`/`--prompt`) first line, else falls back to the branch — applied via a separate `update-title` call and cached only once hivecontrol confirms it, so the roster reads the same title everywhere. **Submodule worktree failures (0.109.0):** a `create` that is ok:true overall but failed one of several submodule worktree adds now surfaces `submoduleFailures`/`warnings` (never auto-repaired, never flips `ok`). **The full hivecontrol flag grammar** (`-s/--source`, `-a/--agent`, `-p/--prompt`, `-r/--remote`, `-t/--title`, plus anti-hall's own `--from-local`) is documented verbatim (verified against the installed `hivecontrol workspace create --help`) by `ah-engine mesh help spawn`. | Primary creating a new child workspace — this is the workspace-tier spawn command. | **Writes** (hivecontrol side-effects + a registry phantom row). |
| `merge [hivecontrol merge-into-source flags...]` | pass-through | Thin wrap of `hivecontrol workspace check-merge` + `merge-into-source` (pass-through, never re-parsed), then `send --broadcast`s the outcome to the mesh. | Child finishing / shipping upstream. | **Writes.** |
| `auto-archive` | none | **v0.108.0.** Prints the supervisor's auto-archive plan: each tracked child with its proof or its blockers (a done … g idle). Archiving itself only happens in the supervisor sweep (default `devswarm.autoArchive.mode: "on"`) on DevSwarm >= 2.5.3. | "Which done workspaces would be archived, and why not the others?" | **Read-only.** |
| `ah-engine devswarm plan-prune --older-than <days>` / `ah-engine devswarm prune --confirm-ids <ids> --plan <nonce>` (the old `mesh prune-archived` moved here) | `--older-than` (dry run) or both confirm flags | **v0.108.0.** The dry run lists archived workspaces with evidence and stores a 15-min plan nonce. `--confirm-ids` DELETES exactly the plan's eligible ids through `hivecontrol workspace delete` (DevSwarm >= 2.5.3). Only after the owner approves that exact list; refuses automated callers. | Cleaning up old archived workspaces, following the owner-approved flow in "Auto-archive and prune". | **Dry run writes a plan file; `--confirm-ids` is destructive.** |

`roster`, `diagnose`, and `healthcheck` are the three pure-read, no-id, project-scoped
verbs (the "read-only trio") — worth reaching for together when an agent just wants to
know the current mesh state without touching anything. `workspaces list` and `inbox
messages`/`read-primary` are id- or scope-specific reads; `mesh read`/`roster --ack`, `inbox read` +
`inbox ack --broadcast-to`, and the `read-primary` receipt clear `broadcastUnread`, each only through the broadcasts it listed. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**Who a broadcast wakes, and reading broadcasts (GH #845).** Every broadcast stores its audience, resolved at send:
`@<id or id prefix>` mentions name it (`@primary` = the Primary), even for a question or an urgent send; without a mention,
a `--question`, a `high`/`urgent` broadcast from the Primary, or `@all` from the Primary reaches everyone; anything else
reaches no one (`@admin` names no one). Only the audience is woken (`mesh_wake.addressed_mode`, on by default;
`off` = every broadcast wakes, as before); a Primary reader keeps the old rule unless `mesh_wake.primary_reader = "addressed"`. The
wake fires on a per-reader watermark (`broadcastWakeSeq`), so mail arriving while you drain is never missed. Broadcast
`--question` is allowed (`mesh_wake.allow_broadcast_question`); a question whose mention matches several workspaces is
refused. `send --ack-only` marks an explicit ack (it wakes no one; `mesh_chat.ack_suppression`). The drain verbs
list broadcasts, oldest first: `inbox read <id>` shows `broadcasts` (each with `addressed`) and `broadcastAckTarget`; ack them
with `inbox ack <id> --broadcast-to <broadcastAckTarget>` (never further). `inbox read` also prints `ackThrough`: pass it as `inbox ack <id> --through <ackThrough>` so direct mail that arrives after the read stays unread (a bare `inbox ack` acks through what your last `inbox read` showed, and nothing if you have not read). Senders that are not workspaces: the owner writes as `admin` (kind human) and anti-hall itself as `ah-engine` (kind human-proxy, on behalf of admin); an agent can never send as either. Their rows carry `fromKind`/`fromRank`. Ranks: admin 100 > ah-engine 90 > Primary 50 > child 10; when instructions conflict, the higher rank wins. `read-primary` lists them and its receipt acks exactly
those (`broadcastCursor` in the ack result). No sqlite3 needed. Rules: `engine/defaults/mesh_wake.toml`, `mesh_chat.toml`.

### Addressing & identity — a plain how-to for BOTH roles

This section exists because a copy-paste-shaped mistake here used to fail closed silently
(v0.62 addressing fix) or ack the wrong workspace's inbox. Read it before your first
`send`/`inbox read-primary` call in a new workspace. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**Addressing (`send --to`) — which roster field to copy, either role.** Run `roster --json`
first (plain `roster` is a compact table). Each row has BOTH an `id` field and a `meshId` field — **copy either one** into
`--to <value>`; both resolve to the identical delivery partition (`resolveSendTarget`
tries `meshId` first, then falls back to an exact `id` match — see the CLI table above).
There is no "wrong" field to copy between the two; the only wrong move is inventing a
value that isn't literally present in a `roster` row (that fails closed as
`unregistered-recipient`, see the table below). A CHILD messaging its own parent should
use `--to-primary` instead of looking up the Primary's id at all — it self-resolves the
current worktree's Primary, no roster lookup needed.

**Identity — which id to pass where:**

- **`inbox read-primary <id>` (PARENT/Primary role only).** `<id>` is the Primary's OWN
  cwd-derived identity — the exact `primary-<hash>` value `register-primary` registered
  it under (derived from the current worktree, not chosen freely). This is the Primary
  reading + acking ITS OWN inbox, never a child's.
- **A CHILD must self-register before its first ack.** This happens automatically, every
  time, as a side effect of `~/.anti-hall/ah-engine/bin/ah-engine mesh inbox pull <DEVSWARM_BUILDER_ID>`
  (it auto-ensures the child's own descriptor before draining) — `DEVSWARM_BUILDER_ID` is
  the child's own hivecontrol-assigned identity env var, always available in a spawned
  workspace. A child never needs to call `register`/`ensure` by hand first; `inbox pull`
  already does it every turn.
- **The ack path — know which calls MUTATE:**
  - `inbox messages <id>` alone is **READ-ONLY** — bodies straight from the store, cursor
    untouched.
  - **Phase 5 ack split:** `inbox read-primary <id>` and `inbox messages <id> --ack` are
    now READ-ONLY. They return `readReceiptId` + one exact `ackCommand`
    (`inbox ack-primary <id> --receipt <rid>`); running that command after you have
    handled the messages is the only thing that advances the cursor. Drain = read,
    consume, ack. `inbox drain-primary-legacy <id>` (or `--legacy-ack-now`) keeps the old
    same-call read-and-ack for one release. Add `--ack-as-owner` only for a legitimate
    cross-workspace ack (e.g. a supervisor or Primary clearing a DIFFERENT, dead
    workspace's backlog on its behalf) — it bypasses the ownership check.

### Edge cases — symptom to remedy

| Situation | Symptom | Remedy |
|---|---|---|
| **Unregistered recipient** | `send --to X` returns `{ok:false, reason:'unregistered-recipient'}` | `X` isn't a real `id`/`meshId` in this project's registry. Run `roster --json`, copy an actual `id` or `meshId` from a live row, and re-send. |
| **Ownership mismatch** | `inbox messages --ack` / `read-primary` (or its `ack-primary`) returns `ack refused: caller "<X>" does not own workspace "<id>" (pass --ack-as-owner to override)` | You're acking a workspace's inbox from a cwd that doesn't provably own it. If this genuinely is a legitimate cross-workspace ack (supervisor/Primary clearing another workspace's backlog), add `--ack-as-owner`; otherwise pass the CORRECT `<id>` — your own cwd-derived one. |
| **Mis-keyed / stray registry row** | A workspace looks missing or duplicated across `roster`/`diagnose`, or `reconcile`'s output shows non-zero `healed`/`rehomed` counts | Self-heals automatically — never hand-edit the store. `reconcile` runs a heal pre-pass on every call; `~/.anti-hall/ah-engine/bin/ah-engine doctor --fix` and the `update` skill also sweep EVERY per-project store for this on every run. Trigger one on demand if you don't want to wait for the next `update`/`doctor` pass. |
| **Stale ingest daemon** | New native messages from a sender aren't showing up in `roster`/`diagnose`, even though the sender confirms it sent them | `roster`/`diagnose`/`healthcheck` always read the shared store LIVE (a pure on-demand query, never a stale cache) — they faithfully show whatever has ALREADY landed; a stale/dead ingest daemon only stops NEW native messages from landing. Restart it: `~/.anti-hall/ah-engine/bin/ah-engine units install` (or let the DevSwarm-gated auto-heal in `~/.anti-hall/ah-engine/bin/ah-engine doctor --fix` / the `update` skill do it — both re-run this installer automatically inside an active session). |
| **Idle child, no task** | A child workspace has nothing to do and is sitting unattended | Layer 1 self-report: the child runs `heartbeat <id> --summary "idle — reassign me or archive me"` (see "The layered recovery model" below). The Primary then either assigns new work via `send --to <id>` or, once merged/tested/deployed per its own policy, requests archive via `archive-request <childId>`. |

### How to READ mesh health — never hand-read the store

Use `diagnose` (full detail) or `healthcheck` (pass/fail + exit code) — **never** open
the sqlite/NDJSON store files directly (`cat`/`grep`/the `Read` tool against
`~/.anti-hall/devswarm/store/**` or `inbox/**`). Reasons this is a hard rule, not a style
preference:

- **Backend-specific.** The store is selectable between an NDJSON journal and a sqlite
  backend (`ANTIHALL_DEVSWARM_STORE_BACKEND`); a raw read that assumes one shape breaks
  silently on the other.
- **Bypasses the cursor/derive layering.** A raw read never advances or respects the
  durable ACK cursor, the broadcast cursor, or `deriveSummary`'s projection — it desyncs
  state the CLI's own read verbs keep consistent.
- **The store may literally be the append-only journal backend** that only the store
  code layer (`devswarm-store`) knows how to interpret correctly —
  hand-parsing it is exactly the kind of improvisation this document exists to prevent.

This is also mechanically enforced: `inbox-read-guard` blocks Claude's own
`Read` tool on `inbox/**`, and `command-guard` blocks raw shell reads (`cat`/`head`/
`grep`/…) of the same paths on both platforms. The lesson is a real incident, not a
hypothetical: a real DevSwarm Primary fell back to querying raw sqlite because the CLI
hadn't yet surfaced `roster`/`diagnose`/`healthcheck` clearly enough — don't repeat that.
Always go through the CLI's read verbs.

### Self-heal behavior — don't hand-fix the registry

The mesh self-heals continuously; an agent should never manually "fix" a duplicate
registration, a stuck daemon, or a stale row:

- **Register-time dedup** (`retireWorktreeDuplicates`, runs inside `cmdRegister` on
  every `register`/`ensure` call — which includes the auto-`ensure` every `inbox pull`
  performs on a child's own turn): folds a duplicate/phantom/subdir-split row for the
  SAME worktree into the caller's own live partition, forwarding any unread backlog
  first, and never touches a row that has its own on-disk descriptor (never mis-retires
  a genuinely distinct live child).
- **Orphans/stale rows surface, never auto-fix.** `diagnose`/`healthcheck`'s `orphans[]`
  (real unread with no live registry row) and `staleRegistryPartitions[]` (registry rows
  whose worktree path no longer exists) are deliberately never auto-forwarded or
  auto-deleted by the read path — they're surfaced for a human/parent to see, by design.
- **Send-time daemon self-heal.** Every send-like verb (`send`, `inbox pull`,
  `archive-request`) checks this project's per-project ingest-daemon health first
  (`ingestHealth.daemonHealth` — the same running+healthy two-signal check above); if
  it's stale/missing and DevSwarm is active, it best-effort re-spawns the installer
  (60s cooldown between attempts) — this never blocks the caller's own action.
- **Updater/doctor fold sweep.** `update` and `doctor --repair` both run `reconcile`
  (drain sweep) and then `foldMeshDuplicates` — the SAME dedup logic generalized over
  the WHOLE registry, not just one caller's own worktree — automatically. The fold is a
  pure store read+write (AUTO-SAFE, no daemon/scheduler touch, no DevSwarm-active gate
  needed); daemon install/relaunch repairs stay GATED to an active DevSwarm session.
- **Re-retire resurrected rows (v0.99.1, defect df54edf54804 field aftermath).**
  `update` REPORTS ONLY: it detects registry rows an already-run buggy migration
  resurrected and names `doctor --repair-resurrected --apply` as the command to actually
  re-retire them — it never removes a row itself. Removal is human-initiated only, via
  the EXPLICIT, opt-in `doctor --repair-resurrected [--apply]` flag (default no-`--apply`
  dry-runs the plan) — NOT the default repair pass (a bare `doctor` leaves resurrected
  rows untouched) — same posture as `--repair-ingest-orphans`/`--repair-test-stores`.
  **v0.77.1:** a duplicate group with ZERO live rows (nobody draining any of them) is
  never folded — picking a survivor by registry sort order in that shape could forward
  a drained row's backlog into the row nobody reads. The fold refuses and records the
  group in `needsAttention[]` instead; it self-heals once a row goes live.
- **Mis-keyed/stray registry row heal (v0.62 Claim 3 fix).** A row can end up physically
  sitting in the WRONG per-project store (e.g. a submodule split, or a stray copy left by
  an earlier bug/race) while its descriptor's own real worktree path structurally belongs
  to a different, current project. `reconcile` runs a heal pre-pass
  (`healRegistry`/`rehomeMiskeyedRow`) on EVERY call, before computing its drain targets,
  so a correctly-owned-but-stale row is healed in place and a genuinely mis-keyed row is
  rehomed OUT — message-preserving, zero loss, never deleted. `~/.anti-hall/ah-engine/bin/ah-engine doctor --fix`
  and the `update` skill ALSO sweep every per-project store for this directly (not just
  as a side effect of running `reconcile`), on every run — AUTO-SAFE (pure store
  read+write, no DevSwarm-active gate needed in `doctor`; `update`'s own wrapper is gated
  the same way as its sibling `reconcile`/fold/ownerKey steps). Idempotent — a second
  sweep over an already-healed store heals/rehomes nothing further.

So: register/`ensure`/`inbox pull` self-heal on every call, and `update`/`doctor` sweep
the rest on their own cadence. An agent's job is to call the CLI normally — never to
open the store and patch a row by hand.

### Messaging rule

The mesh is the **ONLY** agent-initiated messaging channel. Native `hivecontrol workspace
message-child`/`message-parent` are guard-blocked unconditionally whenever DevSwarm is
active (see "command-guard's native-SEND block" above) — there is no alternate native
path. Report status via `heartbeat <id> --summary TEXT`; direct-message via `send
--to-primary`/`send --to <meshId>`; broadcast via `send --broadcast`; check mesh state via
`roster`/`diagnose`/`healthcheck`/`inbox read-primary <id>`. (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

## v0.57 mesh — shared per-project store + all-to-all messaging (SHIPPED in v0.58.0 — Claude-side only)

**Status check first:** this mesh substrate shipped in `v0.58.0` (folded in without its own
`v0.57` git tag or GitHub Release), and the Codex/OMX port has **no** mesh support at all
(deferred to v0.57.1, owner decision O-D3). Do not describe the Codex port as mesh-capable.

**What changed.** Before v0.57, the store, the ingest daemon, and the Primary/child registry
were all keyed **per worktree** — a project with 3 linked worktrees had 3 separate stores that
could not talk to each other, and each worktree needed its own ingest daemon installed
separately. v0.57 rekeys everything to a **per-project** identity instead: a `repoKey`
(`devswarm-repokey`, `repoKeyForWorktree`) = a sanitized repo-name basename
plus a 6-hex suffix, derived from `git rev-parse --git-common-dir` (the SAME main worktree's
`.git` for every linked worktree of one repo — unlike `--show-toplevel`, which the legacy
per-worktree identity uses). Every worktree of a project now shares ONE store
(`store/<repoKey>/`), ONE registry, and ONE ingest daemon — and any worktree can message any
other directly, not just its own parent/child pair.

**New CLI verbs (daemon-independent — write the shared store directly, no `hivecontrol` call):**
- `~/.anti-hall/ah-engine/bin/ah-engine mesh send --to <meshId>|--broadcast --message-file <path> [--urgency low|normal|high|urgent]`
  (or `--message TEXT` / `--message-stdin` — `--message-file`/`--message-stdin` avoid shell
  quoting entirely, the safer default for a body with newlines/quotes/shell metacharacters)
  — a non-git cwd fails closed (`{ok:false, reason:'no-project'}`) BEFORE any identity is
  derived; `--from` is always the hardened cwd-derived identity (spoofing a mismatched
  `--from` is rejected); `--to` is fail-closed against the shared registry (an unregistered
  meshId is rejected, never silently dropped).
- `~/.anti-hall/ah-engine/bin/ah-engine mesh roster [--ack]` — this project's shared registry + `working_on` +
  a `recent[]` broadcast digest (plain output: a compact live-workspace table; `--json` for the data). `--ack` clears your own `broadcastUnread` (alias of `mesh read`).
- `~/.anti-hall/ah-engine/bin/ah-engine mesh mesh read` — same as `roster --ack`.
- `~/.anti-hall/ah-engine/bin/ah-engine workspace done [<id>] [--summary "TEXT"]` — **(0.108.3) CHILD verb**, run once
  when your work is merged/finished: sets the `done` gate on your OWN workspace id (resolved from
  cwd; an explicit `<id>` must match) and sends the Primary ONE `[[ANTIHALL_DONE]]` direct message
  (`kind:'done'` in the result). Idempotent: a re-run on the same HEAD adds nothing. It never sets
  `merged`/`tests_passed` — auto-archive proves the merge itself — and it is refused from the
  Primary checkout. The roster shows the child with the `done` + `archive-pending` hints.
- `~/.anti-hall/ah-engine/bin/ah-engine mesh heartbeat <id> --summary "TEXT" [--urgency ...]` — the existing
  heartbeat verb now ALSO broadcasts a mesh status ping (default urgency `low`) that feeds
  `roster`'s `working_on` field.

**Surfacing.** `devswarm-parent-inbox` now reads ONE per-project summary
(`summaries/<repoKey>.json`) instead of one per descriptor, and tiers unread-direct segments
by `urgencyMax`: `urgent`/`high` gets a distinct LOUDEST segment, `low` is table-row-only, and
the `recent[]` broadcast/roster feed renders advisory-only (never gates a turn). A mesh direct
addressed to a child's own meshId also surfaces on the child side
(`devswarm-child-turn`, D26) even though it never touches the child's durable NDJSON inbox —
it lands in the child's own builder-id partition inside the shared store, and the child hook
reads that same per-project summary for its own entry.

**Daemon.** The ingest daemon is now installed ONE PER PROJECT (`resolveMainWorktree` — the
project's main worktree, never a linked/child one — `WorkingDirectory`, keyed by `repoKey`).
Installing/refreshing it first REAPS every legacy per-worktree unit belonging to the repo
(enumerated via `git worktree list --porcelain`, stopped+unloaded) — a brief buffered ingest
pause during that handoff is expected (latency, not loss). A two-signal health check
(`ingest-health`, D25 — fresh heartbeat AND a live-pid lock holder, BOTH
required) backs both the stale-data banner and a cooldown-bounded send-time self-heal that
every `send`/`inbox pull`/`archive-request` call runs first. `doctor` additionally
belt-and-suspenders sweeps any legacy per-worktree unit that is already orphaned (worktree
gone) or redundant (its project's new per-project daemon is confirmed healthy). Windows is not supported.

**Migration.** Old per-worktree `store/<hash>/` data is folded into the new
`store/<repoKey>/` non-destructively — the legacy store is left byte-for-byte intact as a
backup — automatically as part of the existing `ah-engine mesh migrate` (and the updater path).

**Cross-project scoping (#36-STRUCTURAL, D29).** `devswarm-parent-gate` and
`devswarm-parent-inbox` both now filter candidate workspaces by comparing
`repoKeyForWorktree(worktreePath)` against the session's own `repoKey`, replacing the earlier
spoofable `DEVSWARM_REPO_ID` env-var filter — a project only ever sees its own workspaces.

Full reference, source-line citations, and the exact schema:
`docs/KB-devswarm-hivecontrol.md` §8.7's "v0.57 mesh follow-up" note and §8.8's CLI table.

## v0.58 mesh-only messaging (SHIPPED in v0.58.0 — Claude-side, see the
Codex-parity note below)

v0.57 above ADDED the mesh as a parallel transport; v0.58 makes it the ONLY
agent-initiated one. **The REPLACE decision:** native `hivecontrol workspace
message-child`/`message-parent` are guard-blocked (see the two sections above); every
OTHER hivecontrol feature — the lifecycle verbs `create`/`list`/`check-merge`/`merge` — is
KEPT, unblocked, and now also available as a thin CLI wrap (`spawn`/`merge`, CLI reference
above) rather than re-implemented.

**Message record schema** — uniform across `send`, `archive-request`, the `merge`
broadcast, and the `heartbeat --summary` broadcast:
```json
{"from": "<meshId>", "to": "<meshId-or-null-for-broadcast>", "type": "direct|broadcast", "message": "<text>", "timestamp": 0, "urgency": "low|normal|high|urgent"}
```

**Per-turn override + wake Tier 0 (mesh-poll resting posture).** DevSwarm's own child
spawn uses `--system-prompt-file`, which REPLACES the system prompt — the only lever
against that erasure is re-asserting a directive every subsequent turn, not just at spawn.
`devswarm-child-role` (SessionStart) now fires for **both roles** (Primary AND
child — previously child-only) and injects the full COMMUNICATION OVERRIDE: anti-hall's
mesh is the workspace's ONLY messaging channel, native sends are blocked, report via
`heartbeat <id> --summary`, direct-message via `send --to-primary`/`--to <meshId>`, check
in via `roster`/`mesh read`/`inbox read-primary <id>`, and RESTING state = keep polling the
mesh rather than idling silently (this IS the Tier-0 wake posture — it replaces the native
`monitor` resting state the guard now blocks). Every subsequent turn, a terse (≤160-char)
re-assertion re-injects the same core directive (`devswarm-child-turn` for the child,
`devswarm-parent-inbox` for the Primary — the one deliberate departure from that hook's
prior "empty when nothing to report" contract, a small fixed per-turn cost traded against
model habituation/drift back toward native messaging over many quiet turns). (Phase 5: `read-primary` / `messages --ack` are read-only — after handling the mail run the returned `ackCommand`, i.e. `inbox ack-primary <id> --receipt <rid>`.)

**Honest wake-mechanism caveat.** "Keep polling the mesh" is the entire Tier-0 wake
mechanism this release ships — it depends on the session actually taking another turn.
This design's own record (`PLAN.md`) states plainly, citing GitHub
`anthropics/claude-code#44380`, that **no external mechanism wakes a genuinely idle Claude
Code session** — nothing here interrupts a session sitting between turns with no new
prompt. A Tier-2 fallback (wrapping the session's own runner process to force a new turn
via stdin injection) is named in the design record as an explicitly DEFERRED, NOT-BUILT
fallback for if this resting-poll latency proves insufficient — do not describe it as
shipped.

**Supervisor escalate-on-urgent (additive, never kills).** The liveness supervisor now
also reads the project's mesh-store summary for a stale descriptor's `urgencyMax`; when it
is `high`/`urgent`, the sweep fires a parent-store escalation notice immediately —
independent of, and even when, the base poke/escalate cadence above (Layers 2–3) only
nudged. `low`/`normal`/no-signal never forces anything (relies on the agent's own next
turn). This is purely additive — it NEVER resolves a pid and NEVER kills.

**v0.67.1 — this path never delivered end-to-end until now.** Four stacked defects, any
one of which alone silently swallowed the escalation: a missing `deriveSummary` call
after the append left the parent-facing projection stale; `openStore` was called without
a hash and wrote to a legacy bucket instead of the repoKey store; `parentId` was derived
from the CHILD's own worktree path (rather than resolved via `resolveMainWorktree` before
`primaryWorkspaceId`), so escalations landed in the child's own bucket; and two
fold/rehome paths skipped their projection refresh entirely on specific branches. All four
are now fixed. **Remaining precondition, NOT fixed by this release:** delivery still
requires the Primary to have self-registered from the true main worktree — otherwise the
escalation lands in `orphans[]` rather than the workspace's own row, and the blocking
`devswarm-parent-gate` Stop hook does not check `orphans[]` (only the informational
`devswarm-parent-inbox` does).

**Daemon — unchanged.** The engine ingest duty and its per-project install/health-check
machinery are untouched by v0.58; the daemon only ever drained the Primary's own reception
queue, not a fanout mechanism the mesh-only decision needed to touch.

**No MCP.** v0.58 explicitly considered and rejected an MCP server / daemon-held push
mechanism for delivery. Same owner-preference rationale as the rest of this CLI ("CLI over
MCP" — a stable-JSON stdout CLI needs no server process, no protocol negotiation, and adds
no attack surface beyond what already exists) — and per the honest caveat above, nothing,
MCP included, currently wakes a truly idle session, so an MCP server would not have solved
the actual gap.

**Codex parity — precise, not aspirational (corrected).** `command-guard`'s native-SEND
block is shared and fires identically for Codex (see above). A prior version of this note
claimed the five override/reassert hooks (`devswarm-child-role`, `devswarm-child-turn`,
`devswarm-parent-inbox`, `devswarm-parent-gate`, `devswarm-child-gate`) were
Claude-only because their gating `DEVSWARM_*` env vars were assumed Claude-specific — that
premise was disproven: `docs/KB-devswarm-hivecontrol.md` §6/§8.7's live-verified env
fingerprint states `DEVSWARM_REPO_ID`/`DEVSWARM_SOURCE_BRANCH`/`DEVSWARM_BUILDER_ID` are set
by hivecontrol per-workspace regardless of agent (`DEVSWARM_AI_AGENT` is the separate var
naming claude vs codex) — the exact same fact this doc already relies on for
`command-guard`'s own DevSwarm gate above. All five hooks are now registered, unmodified,
in `codex/hooks/hooks.json`. A Codex agent in an active DevSwarm workspace is therefore
mechanically prevented from sending a native message AND gets the proactive per-turn "use
the mesh" reminder, same as a Claude session. What remains genuinely Claude-only: the
liveness supervisor and its mesh-urgency escalation (it identity-binds to `claude --resume`
processes specifically) and the on-demand `ah-engine devswarm recover` CLI's own target (a Codex
operator can still invoke the script, but only against a `claude` workspace). The CLI verbs
themselves are `ah-engine devswarm` / `ah-engine mesh` verbs a Codex session can invoke directly via Bash — nothing
agent-specific about the verbs.

**Parent Stop-gate: count parity + busy-vs-neglect (v0.109.0, two field fixes).**
`devswarm-parent-gate`'s unread count for a child used to additionally exclude any
row whose `sender` equalled the Primary's own id ("own outbound send, not this Primary's
neglect"). `devswarm-store`'s `unionUnreadFor` — the count `summary.json`/
the roster table/`devswarm-parent-inbox`'s line all read — never applied that exclusion,
so the two surfaces could disagree on the SAME child in the SAME minute (field incident:
gate `(1 unread)`, roster `4 unread` — 4 verified real). That sender-based exclusion is
removed; both surfaces now read through the same `devswarm-unread`
`unionUnread` primitive with no per-sender filter (only content-classified noise,
`isNoiseText`, is still excluded on both the gate and the count it reports). Separately, a
family whose ONLY reason to block is a plain real-unread backlog (no unknown-unread axis, no
corroborated stale/escalated verdict) is now downgraded to a non-blocking advisory
(`<id>: busy, N queued (oldest Xm)`, stderr) when the child is provably BUSY, instead of
hard-blocking and forcing "intentional" as the only escape. Busy needs positive evidence:
the child's transcript was written within `devswarm.parentGateBusyFreshMin` minutes
(default `5`) and its latest turn is real work (not a mailbox ping, not waiting). A live
pid or a fresh heartbeat alone never counts. A child waiting on an unresolved
`AskUserQuestion`/`ExitPlanMode`, or on any tool call while its transcript has gone quiet
past that window (permission prompt, hung tool), blocks with a waiting line; in a twin
family one waiting member makes the whole family block. A missing/unreadable transcript
(including a Codex child) means NOT busy. Even a busy child blocks once its oldest unread
is older than `devswarm.parentGateBusyMaxAgeMin` (default `60`): `<title>: busy but hasn't
read mail in Xm`. A busy pass keeps the forced-ack/escalation count. A NOT-busy child
still hard-blocks once its real unread exceeds `devswarm.parentGateNeglectMinUnread`
(default `0`: any real unread blocks).

**Child-gate "already-reported" satisfaction.** `devswarm-child-gate` now skips
its Stop-block entirely, for the current stop episode, when the child's own mesh summary
shows a `recent[]` row it itself SENT (a real `heartbeat --summary`/`send --broadcast`
call — never the mechanical turn-start heartbeat FILE, which was already ruled out as a
false-silence signal) since that episode began — provided no known durable unread backlog
is still pending (the inbound half of this gate is unaffected). Fail-open: any read error
never silently skips a required report.

Full reference, source-line citations, and the exact worked example:
`docs/KB-devswarm-hivecontrol.md` §8.7's "v0.58 mesh-only messaging" note and §8.8's CLI
table/worked example.

## Migrating historical backlog without a false unread wall — `--mark-read`

`ah-engine migrate` (a separate verb from the mesh verbs, run once per repo checkout)
also auto-migrates the DevSwarm store as part of its normal legacy-state fold. By default an
imported legacy source with no consumed-cursor of its own (e.g. a pre-0.54 shell-loop NDJSON)
lands at cursor `0` — its ENTIRE backlog reads as unread, which can trip the parent neglect-gate
on a machine that's simply catching up on old history, not a genuinely neglected child. The
`--mark-read` option (or env `ANTIHALL_DEVSWARM_MIGRATE_MARK_READ=1`; not yet carried by `ah-engine migrate`) advances the JUST-imported
backlog's cursor to its post-import message count, so historical migration reads as already-seen:

```bash
~/.anti-hall/ah-engine/bin/ah-engine migrate [--dry-run]
```

Only affects the migration's own DevSwarm-store fold (not the legacy `.anti-hall-progress.md`/
`.anti-hall-history.md` copies, which are unconditional and unrelated to read state; the `.planning/`
copy runs only with the explicit `--planning` flag).
Any message that arrives AFTER this migration call returns is unaffected and still surfaces as
unread normally. Default behavior (flag/env absent) is unchanged — the legacy cursor is preserved
exactly as it was before this option existed.

## #32 — retiring a competing native-queue consumer (PARENT role — read this before archive-request)

If parent↔child reception feels unreliable (messages seem to vanish, or the durable inbox and the
native queue disagree), the most likely cause is a **second process also draining
`hivecontrol workspace monitor`/`read-messages` against the same queue** — a leftover cron job, a
respawning shell loop, a second `pm2`/`launchd`/`systemd` unit, or a `package.json` start script
someone left running from before this substrate was installed. Per §8.7.1 of the KB, exactly one
process may ever be the native consumer of a given queue — two concurrent consumers silently SPLIT
the queue (each drains what the other doesn't see) with no error and no way to recover the split.
**anti-hall cannot mechanically detect or kill an EXTERNAL, non-tool-call consumer** — that's
outside any hook's reach. Detection + retirement is a manual, PARENT-role action:
`docs/KB-devswarm-hivecontrol.md` §8.7.2 has the full identify → stop → verify recipe
(`ps aux | grep 'hivecontrol.*monitor'` → kill the PID + remove its respawn config → re-run
`~/.anti-hall/ah-engine/bin/ah-engine doctor`). Do this BEFORE relying on `archive-request` or any reception flow above
if you suspect a second consumer — the guard-redirect and the ingest daemon only protect against
anti-hall's OWN tooling calling `monitor`/`read-messages` twice; they cannot see a process outside
anti-hall's control.

## What this is for

A workaround for a documented, unresolved Claude Code core-loop bug class
(`anthropics/claude-code#39755`, related: `#28482`, `#33949`): a `claude` session can go
**wedged** — process alive, listener dead — with no crash for pm2/systemd to restart and
no background-task-timeout event to generate a new turn. DevSwarm child workspaces run
headless and unattended, so a wedge there just sits forever.

## Meeseeks supervision — step plans, straying warnings, token burn (v0.117.0)

A child workspace is supervised against the brief it was given, not only for liveness. Every piece is additive: a workspace with no plan renders and behaves exactly as before.

- **Step plan.** `spawn -p` turns a numbered list in the brief ("1. … 2. …") into `~/.anti-hall/devswarm/plans/<key>.json`; a `Scope: glob, glob` line becomes the plan's file scope. A brief without a list is never refused. `plan set <id> --steps $'1. …\n2. …' [--scope glob,glob]` writes one later; `plan show <id>` prints it. The child reports progress with `heartbeat <id> --step N --status doing|done|blocked`. The workspace table and roster show `3/7 done · doing #4 · 42m · progress 18m ago · 1.8M tok`. The headline is the COUNT of done steps (several in flight show as `3 doing`; never a last-touched step index, which jumps for a parallel child); a re-opened step or replaced plan shows the true lower count with `(plan changed)`. Settings: `devswarm.planTracking` (on), `devswarm.planRequired` (off: ask children without a plan to write one).
- **Straying signals** (supervisor sweep, plan rows only, advisory, never a kill): `stall` — busy with no step progress for `devswarm.stepStallMin` (30) minutes; `off-scope` — `ready-check --allow <scope ∪ extras>` finds committed files outside the plan's scope; `idle` — the liveness verdict is stale/nudged/escalated; `burn` — more than `devswarm.burnTokensWarn` (2M) weighted tokens since the step last moved (input + output + cache writes + `devswarm.burnCacheReadPct`% of cache reads, 10% by default, read incrementally from the child's own session transcript). Each episode warns once; new episodes on the same step repeat up to `devswarm.strayWarnMax` (2; 0 = off).
- **What the Primary sees.** One capped advisory `DEVSWARM STRAYING: <title>: step N <reason> (Jev: <verdict> <confidence>)` line on its Stop (shown once per warning per session, stable alert kind `devswarm-straying`, never a block), `STRAYING: <signals>` and `+N extras` on the table's finish cell, and `plan.straying` / `plan.tokens` / `plan.extras` on the roster row.
- **Correction.** `correct <id> [--dry-run]` (Primary, seat-gated) sends "step N '<text>': <reasons>. Return to step N or reply BLOCKED <why>" as a mesh direct and records `warned_at` (the stall clock restarts from it) only after the send succeeds. Never automatic.
- **Respawn (Primary-run, never automatic).** `respawn <id> [--dry-run]` refuses unless the caller holds the Primary seat, the plan has `warned_at` (a `correct` was sent) and `devswarm.respawnGraceMin` (20) minutes have passed since it. Then: (a) it asks the child to commit and push its WIP and waits up to `devswarm.respawnWipWaitSec` (120 s); (b) anything still dirty or unpushed is committed through a private index onto a new `park/<branch>-<ts>` branch and pushed — the child's worktree, index and branch are untouched, nothing is stashed or discarded, and a failed park or push aborts the respawn; (c) it writes `plans/<id>.handover.md` (steps done, remaining steps, last summary, scope, extras, park branch); (d) it spawns `<branch>-r<N>` with `-s <default branch>` (never `-s <old branch>`, which would make the old branch the merge target), step 1 merging the old or park branch, then the remaining steps, carrying scope and extras; (e) it archives the old id and asks the owner to close its app tab. `--dry-run` prints the plan and changes nothing. Respawn never kills; `ah-engine devswarm recover` stays the only kill path. Plan-file writes (child verbs, `correct`, `respawn`, the sweep) are serialized under one lock, so no step update is lost.
- **Extra work the user asked for.** The child records it with `scope add <id> --glob '<paths>' --note '<what the user asked>'` (idempotent; the child-turn hook tells a planned child to do this). Tagged globs stop counting as off-scope; the Primary sees the note and can challenge it.
- **Jev recommendations** (`jevIntegrations.devswarmOnBrief`, `devswarmExtraSanctioned`, `devswarmWaitKind`, `devswarmLoop`, `devswarmStepMap`; default `on` = recommendation, `shadow` = logged only, `off`): asked detached from the sweep only when a deterministic precondition fires, answer read from the cache on the next sweep. The verdict and confidence ride on the warning as a recommendation; Jev never suppresses a warning, never blocks, never kills. The Primary makes the final call.
- **Effectiveness.** `~/.anti-hall/logs/devswarm-supervision.ndjson` (bounded, 1 MB × 5, daily rollups in `devswarm-supervision-daily/`): warnings by signal, repeats, corrections followed by step progress within `stepStallMin`, extras tagged, time-to-done and steps done vs planned, tokens per workspace and per step, burn warnings and their corrected rate, per Jev integration its agreement with the deterministic signal plus how often the Primary followed or overrode it, and respawns (WIP parked or not, aborted, time to first step progress in the new workspace, finished). `supervision-report [--days N] [--json]` prints it; `doctor` adds a one-line 7-day summary.

## The layered recovery model

Three layers, escalating in scope. **The automatic path stops at Layer 3 — it never
kills a process.** Only the separate on-demand CLI (below) ever does that.

**Layer 1 — child self-report.** A child workspace's own `SessionStart` hook
(`devswarm-child-role`) injects a reminder: if the session has been idle with no
active task, proactively run `~/.anti-hall/ah-engine/bin/ah-engine mesh heartbeat <id> --summary "idle —
reassign me or archive me"` (as of v0.58 — the mesh CLI; the native `hivecontrol workspace
message-parent` this used to name is now guard-blocked, see "command-guard's native-SEND
block" above), so the parent's task list stays honest instead of the child sitting
unnoticed. **(0.108.3)** It also tells the child: when its work is merged/finished, run
`~/.anti-hall/ah-engine/bin/ah-engine workspace done --summary "<what shipped>"` once (the absolute CLI
path is injected) — the structured done-report auto-archive reads, so the user never has to
archive a finished workspace. This is **cooperative** — it only works if the child is still capable of
executing a turn at all. A truly wedged child (the failure mode this whole feature exists
for) cannot self-report; that's what Layers 2–3 are for. **As of v0.58**, this SAME
`SessionStart` hook also fires for the **Primary** role (previously child-only) to inject
the broader mesh-only COMMUNICATION OVERRIDE directive (see "v0.58 mesh-only messaging"
above) — the idle-self-report line above is still child-only, but the hook itself is no
longer a silent no-op for a Primary session.

**Layer 2 — supervisor poke.** The background sweep (the engine supervisor duty) computes
liveness per published workspace descriptor (`liveness`'s
`computeLiveness`). On a `stale` verdict (both outbound signals — transcript mtime AND
git activity — idle past threshold, AND a pending unread inbox backlog), it calls
`pokeOrEscalate()` (`recovery`). If the descriptor opts in (a `nudgeCommand` field), the
engine's own poke template `devswarm_act.argv_poke` is configured (empty by default) and
the attempt budget/cooldown allow it, the sweep runs that template for the workspace id
(the configured hivecontrol, through the verb allow-list) and persists verdict `nudged`.
**A command stored in a descriptor is never run** (#1105): a descriptor is data any agent
can write.
The next sweep checks whether the outbound signal advanced past `nudgedAt` — if so, the
poke worked and the verdict clears to `alive`.

**Layer 3 — escalate-to-parent.** Once the nudge budget is exhausted (or there's no
opt-in or poke template at all, or the workspace is still cooling down out of budget),
`pokeOrEscalate()` persists verdict `escalated` (no command is run; a descriptor's
`escalateCommand` is ignored). `escalated` is a **terminal** verdict — `computeLiveness`
short-circuits it (returns unchanged, never re-stats) so the sweep stops re-targeting a
workspace a human/parent must now handle. Reset it by deleting
`~/.anti-hall/devswarm/liveness/<id>.json` after someone has looked.

On the transition into `escalated` (never re-fired on an already-escalated workspace),
`pokeOrEscalate()` ALSO mechanically notifies the parent's own store via
`notifyParentEscalation()` — the escalation's only side effect. **v0.67.1** fixed four stacked defects that had kept this
parent-store notice from ever landing end-to-end (stale post-append projection,
wrong-bucket store open, parentId resolved from the child's own worktree instead of the
true main worktree, and two fold/rehome paths skipping their projection refresh); it now
delivers, PROVIDED the Primary has self-registered from the true main worktree — otherwise
it lands in `orphans[]`, which the blocking parent-gate hook does not check (see Layer 2/3
mechanical triggers above).

**Automatic path stops here.** Nothing above ever resolves a pid or sends a signal.

## Role scoping

The **liveness supervisor / poke-escalate sweep** (Layers 2–3) only ever targets a
published workspace descriptor — never the Primary, and never a subagent (subagents are
handled by anti-hall's own `verify-first-subagent`, unrelated to this feature). Layer 1
(child idle-self-report) is child-only; as of v0.58 the SAME `SessionStart` hook
additionally injects the mesh COMMUNICATION OVERRIDE for a Primary session too (a
DIFFERENT directive, not the idle-self-report line) — see the table below.

| Role | `DEVSWARM_SOURCE_BRANCH` | Idle self-report (Layer 1)? | Mesh COMMUNICATION OVERRIDE (v0.58)? |
|---|---|---|---|
| Primary (root workspace) | empty/unset | No | Yes (as of v0.58) |
| Child workspace | set (non-empty) | Yes | Yes |
| Subagent (any workspace) | n/a | No — out of scope for this hook | No — out of scope for this hook |

Gated by `devswarm-detect`'s `isDevswarmActive(env)` (feature gate: is
DevSwarm active at all?) alone for the v0.58 override (both roles); the idle self-report
line additionally requires `devswarm-role`'s `isChildWorkspace(env)`
(topology: is this session a child?). Neither active -> the `SessionStart` hook
(`devswarm-child-role`) is a silent no-op, byte-identical to a non-DevSwarm
session.

## On-demand recovery — devswarm-recover CLI

```bash
~/.anti-hall/ah-engine/bin/ah-engine devswarm recover --id <workspace-id> --request <request-id>
```

**This engine verb stops nothing.** It checks the request (main session only, not an automated
caller, safe id, new request id, a published descriptor, recovery cap not reached) and then always
refuses it: no process is looked at, killed or resumed.

The kill-and-resume exists only in the retired Node script `devswarm-recover.js`
(`plugins/anti-hall-node/companion/` in the anti-hall repository, not part of the installed plugin),
run by hand. **What follows describes that script, not the engine verb.** It reads the named
workspace's published descriptor, resolves the target `claude` process, and — if exactly
one candidate confirms — kills it (SIGTERM, then SIGKILL after a grace window if it
survives and still re-confirms) plus its process group, then resumes it headless
(`claude -p --resume <uuid>`) from the same worktree cwd, feeding the unread inbox
backlog as the fresh prompt.

**When to use it:** on an `escalated` workspace (Layer 3 was reached and nothing
resolved it), or any time an operator/parent orchestrator wants to force-recover one
named workspace right now.

It applies the **same confirm-gate safety** the old always-on supervisor used to apply
automatically, with one deliberate relaxation:
- Exactly-one-or-abstain: 0 or >1 candidate matches both abstain (never guesses).
- Identity-bound: argv session id must equal the descriptor's `sessionId`, cwd must equal
  `worktreePath`.
- TOCTOU re-confirm: identity is re-derived on fresh data immediately before SIGTERM AND
  again before SIGKILL — a pid recycled during the grace window is never wrongly killed.
- Single-writer lock per workspace (atomic lockfile) — never resumes the same session id
  from two processes concurrently; a dead/stale holder is stolen so a crashed prior run
  can't permanently block recovery.
- Cap at `ANTIHALL_DEVSWARM_MAX_RECOVERIES` (default 3) — escalates instead of looping.
- **The relaxation:** this CLI targets **INTERACTIVE sessions too**, not just headless
  ones (`allowInteractive: true`, set only here) — naming the workspace id on the command
  line IS the deliberate human override that makes touching an interactive session safe.
  The automatic sweep never has this permission.
- Windows is not supported.

**Resume guardrail:** every resumed prompt is prepended with a fixed instruction
(`RESUME_GUARDRAIL` in `recovery`) telling the resumed model to verify
via a read-only check (git status/log, file mtime, log tail) whether an interrupted
mutating command already completed, before blindly re-running it — a real mid-turn-kill
test showed the resumed model otherwise double-executed a command it couldn't confirm had
already succeeded.

Exit code 0 on any handled outcome (`resumed` / `escalate` / `abstain` / `skip`) — these
are all legitimate, non-error results read from stdout. Non-zero only on an internal
error (bad/unsafe argv, unreadable descriptor, an internal throw past the fail-open
guards).

## Activation checklist (for a consumer/orchestrator)

This is the part a DevSwarm-consuming project needs, in order:

**1. Install the automatic supervisor (opt-in — never self-installs):**

```bash
~/.anti-hall/ah-engine/bin/ah-engine units install
~/.anti-hall/ah-engine/bin/ah-engine units install --dry-run   # preview
~/.anti-hall/ah-engine/bin/ah-engine units uninstall
```

- **macOS** → LaunchAgent (`launchd`, `StartInterval`).
- **Linux** → `systemd --user` timer; cron fallback (coalesced by the supervisor's own
  single-flight sweep lock) if `systemctl` is absent.
- **Windows** → not supported.
- **Autonomous refresh:** the `update` skill runs this installer's `how` command
  automatically (no offer, no ask) whenever an update happens inside an active DevSwarm
  session (`isDevswarmActive(process.env)`), so a fresh install always carries the
  current build's poke/escalate logic. It's idempotent (`launchctl unload && load` /
  systemd reload), so it both first-installs and refreshes.

**1b. Install the ingest daemon (new in 0.54.1 — same autonomous-refresh posture):**

```bash
~/.anti-hall/ah-engine/bin/ah-engine units install
~/.anti-hall/ah-engine/bin/ah-engine units install --dry-run   # preview
~/.anti-hall/ah-engine/bin/ah-engine units uninstall
```

the engine ingest duty is the one supervised daemon wrapping `hivecontrol workspace
monitor` into the substrate store (see `docs/KB-devswarm-hivecontrol.md` §8.7) — it
shipped in 0.54.0 but nothing auto-started it until this installer landed in 0.54.1.
Unlike the supervisor (a periodic sweep on `StartInterval`/`.timer`), the ingest daemon
runs **continuously**, so this installer schedules re-exec-on-exit instead: macOS
LaunchAgent with `KeepAlive`; Linux `systemd --user` `.service` with `Restart=always`
(cron fallback — every minute, restart-if-dead — when `systemctl` is absent, giving a
cron-only Linux host up to ~60s of revive gap after a crash). Distinct label
(`com.anti-hall.devswarm-ingest`) and log (`~/.anti-hall/devswarm-ingest.log`) from the
supervisor. Windows is not supported. Same **autonomous refresh** as the supervisor
installer: the `update` skill runs its `how` command automatically (no offer, no ask)
inside an active DevSwarm session, so a fresh update always carries a running,
current-build ingest daemon.

**PER-PROJECT, not per-machine — install it from EVERY repo you want covered.** The
daemon's identity (macOS label / Linux unit / cron marker / lock file / its own
reception workspace id `primary-<hash>`) is derived from the worktree it was installed
FROM (an 8-hex hash of that worktree's realpath), so a second repo's install ADDS a new
unit rather than overwriting the first — and safe-to-install-redundantly means "a
second install for the SAME repo is a no-op," not "one daemon covers every repo."
`hivecontrol` itself resolves which workspace a command targets by walking up from the
process's OWN cwd — there is no way to point it at a different repo's queue by id — so
each daemon can only ever drain the ONE worktree baked into its `WorkingDirectory` at
install time. **If you use DevSwarm across multiple repos on one machine, run this
installer once per repo** (`cd <repo A> && ~/.anti-hall/ah-engine/bin/ah-engine units install`, then
the same from repo B, …); a repo with no install of its own has zero ingest coverage,
silently. Do not describe "the ingest daemon is running" as proof that ingest is
covered machine-wide or for other repos — it proves only that its OWN worktree drains.

**2. Publish a per-workspace descriptor** at
`~/.anti-hall/devswarm/workspaces/<id>.json`:

```json
{
  "id": "<safe id, [A-Za-z0-9._-]+>",
  "worktreePath": "<absolute path to the workspace's git worktree>",
  "sessionId": "<the claude session's current uuid>",
  "inboxPath": "<path to the durable inbound-message log>",
  "cursorPath": "<path to the consumer's read-cursor over that log>",
  "nudgeCommand": ["<legacy, optional: any non-empty array opts in to the engine poke>"],
  "escalateCommand": ["<legacy, optional: ignored>"]
}
```

- `id`, `worktreePath`, `sessionId` are **required** — a descriptor missing any of these,
  or carrying an unsafe `id` (must match `^[A-Za-z0-9._-]+$`, never `.`/`..`), is skipped
  entirely (fail-open: one bad descriptor never stops the sweep, it just never recovers).
- `inboxPath`/`cursorPath` are **load-bearing, not optional in practice**: without a
  readable inbox+cursor, the supervisor can never establish a pending unread backlog, so
  `pending` is always `false` and the workspace can never be nominated `stale` — Layer 2
  never fires no matter how wedged it is.
- `nudgeCommand`/`escalateCommand` are **legacy fields that are never executed** (#1105).
  A non-empty `nudgeCommand` only opts the workspace in to the engine's poke (the
  configured `devswarm_act.argv_poke` template, empty by default); `escalateCommand` is
  ignored. Old descriptors keep loading; the first time a workspace is seen carrying
  either field, one line naming the fields (never their content) goes to
  `~/.anti-hall/devswarm/legacy-descriptor-commands.ndjson`. Without an opt-in and a
  template, a `stale` verdict escalates immediately; on the transition into `escalated`,
  `pokeOrEscalate()` calls `notifyParentEscalation()`, mechanically notifying the
  parent's own store. As of
  **v0.67.1** that notice actually lands end-to-end (four prior stacked defects fixed —
  see Layer 3 above), provided the Primary has self-registered from the true main
  worktree; otherwise it lands in `orphans[]`, unseen by the blocking parent-gate hook.

**3. Env gate.** `DISABLE_ANTIHALL_DEVSWARM=1` is the hard kill-switch. Note the
supervisor daemon's own gate (the engine supervisor duty) checks only that switch plus
`ANTIHALL_DEVSWARM_SUPERVISOR=off` — it does **not** require `DEVSWARM_REPO_ID`, because
that variable is per-session and is absent from a `launchd`/`systemd` background job. The
real activation signal for the daemon is simply the presence of descriptor files under
`~/.anti-hall/devswarm/workspaces/`. `DEVSWARM_REPO_ID` (and `ANTIHALL_DEVSWARM_SUPERVISOR=on`)
is what session-side consumers (`devswarm-detect`, `ah-engine doctor`,
`devswarm-child-role`) check instead.

**4. Keep the descriptor fresh:**
- `sessionId` must always be the workspace's **current** session uuid — if the consumer
  resumes into a new session id and doesn't update the descriptor, the confirm-gate finds
  zero candidates and abstains (never recovers, never false-positives either).
- **Delete the descriptor when the workspace closes** — there is no GC. A stale
  descriptor for a closed workspace just sits there abstaining forever (harmless, but
  noisy in `ah-engine doctor`).
- `escalated` is a **terminal** verdict (the sweep stops re-targeting it once written) —
  reset it by deleting `~/.anti-hall/devswarm/liveness/<id>.json` once resolved (either by
  running `ah-engine devswarm recover --id <id> --request <request-id>`, or after a human has otherwise handled it).

## Config / tuning env

**Automatic sweep** (resolved by `resolveThresholdsFromEnv()` in
the engine supervisor duty — seconds in, ms out; invalid/absent values fall back
to the defaults below; both the live sweep and `ah-engine doctor`'s DevSwarm section read
through it):

| Var | Default | Effect |
|---|---|---|
| `ANTIHALL_DEVSWARM_INTERVAL` | `90` (clamped 60–120) | Sweep interval in seconds, set at install time. |
| `ANTIHALL_DEVSWARM_APP_SYNC` | on | `0` disables the per-tick DevSwarm app-DB sync (v0.108.0). |
| `ANTIHALL_DEVSWARM_APP_DB` | per-OS app data dir | Path to the DevSwarm app DB, or `off` to disable every app-DB read. |
| `ANTIHALL_DEVSWARM_FOCUS_MS` | `120000` | How long a UI selection in the app counts as "on screen" (nag suppression); `0` disables. |
| `ANTIHALL_DEVSWARM_SUPERVISOR` | `auto` | `off` disables the daemon gate; `on`/`auto` otherwise don't change daemon behavior (see gate note above) but do drive `devswarm-detect`'s session-side `active` signal. |
| `DISABLE_ANTIHALL_DEVSWARM` | unset | `1` = hard kill-switch, overrides everything. |
| `ANTIHALL_DEVSWARM_IDLE_SEC` | `900` (min 60) | Idle threshold (seconds) before a workspace is a stale candidate. |
| `ANTIHALL_DEVSWARM_COOLDOWN_SEC` | `600` (min 0) | Cooldown before a re-stale workspace is re-evaluated. |
| `ANTIHALL_DEVSWARM_NUDGE_MAX_ATTEMPTS` | `2` (clamped 1–20) | Poke attempts allowed before Layer 3 escalation. |
| `ANTIHALL_DEVSWARM_NUDGE_WINDOW_SEC` | `180` (min 1) | How long a poke stays "in effect" (held at `nudged`) before falling through to a fresh recompute. |
| `ANTIHALL_DEVSWARM_NUDGE_COOLDOWN_SEC` | `120` (min 0) | Minimum gap between successive pokes. |
| `ANTIHALL_SUPERVISOR_SWEEP_BUDGET_MS` | `20000` (ms, not seconds) | v0.96.1: per-pass budget for the supervisor's deferred post-update sweep — one of `fold-all-stores` / `heal-orphan-partitions` / `fold-archived-rows` / `heal-registry-rows` (the last added v0.102.1) is run per pass, rotating via a persisted cursor at `~/.anti-hall/devswarm/deferred-sweep-state.json`, only when that stage's own resume marker shows real pending work. The supervisor's JSON output line carries this as `deferredSweep: {stage, ran, ...}`. |

**On-demand Node script** (`devswarm-recover.js`, run by hand, resolves these itself; the
engine's `ah-engine devswarm recover` is always refused and the automatic path never kills):

| Var | Default | Effect |
|---|---|---|
| `ANTIHALL_DEVSWARM_MAX_RECOVERIES` | `3` (clamped 1–20) | Recoveries allowed before the CLI escalates instead. |
| `ANTIHALL_DEVSWARM_GRACE_SEC` | `5` (clamped 1–60) | SIGTERM→SIGKILL grace window. |

## Safety model

**Automatic path (never kills, no pid targeting):**
- Never resolves a pid, never sends a signal — its only tools are a soft nudge
  (the engine-owned `devswarm_act.argv_poke`; a descriptor's command is never run) and
  an escalate signal (recovery.log line + the parent notice).
- Fail-open end to end: any error is logged and the sweep continues; it never blocks on
  one bad descriptor.
- Single-flight: a process-wide sweep lock prevents overlapping sweeps from stacking
  (a cron fallback doesn't coalesce ticks the way launchd/systemd do).

**On-demand Node script (all the precise-kill safety, headless-OR-interactive):**
- Precise single-target kill or abstain — never a broad `pkill`. A survivor must be the
  confirmed `claude` process (identity-bound: argv session id == descriptor `sessionId`),
  cwd-confirmed to `worktreePath`.
- Confirm-gate: exactly one surviving candidate or abstain (0 or >1 candidates both
  abstain — never guess between them).
- Re-confirmed immediately before every signal (SIGTERM and again before SIGKILL), so a
  pid recycled mid-grace-window is never wrongly killed.
- Group-kill (POSIX negative pid) so orphaned MCP-server children go with it, not
  reparented to PID 1.
- Single-writer lock per workspace (atomic `wx` lockfile) — never resumes the same
  session id from two processes concurrently.
- Detached resume, no kill-on-timeout — a resumed session that's still starting is
  recorded `recovering`, never falsely `alive`.
- Targets headless **or** interactive sessions (see the relaxation above) — the only
  place in this feature where an interactive human takeover can be touched, and only
  because the operator named the id explicitly.
- **Windows**: not supported.

## Outputs to watch

- `~/.anti-hall/devswarm/liveness/<id>.json` — per-workspace verdict
  (`alive` / `stale` / `nudged` / `ambiguous` / `escalated`), nudge/recovery counts,
  timestamps.
- `~/.anti-hall/devswarm/recovery.log` — append-only NDJSON, one line per poke, escalate,
  recovery attempt, or abstain, with a reason.
- `~/.anti-hall/ah-engine/bin/ah-engine doctor` — silent unless DevSwarm is active; otherwise runs a live
  behavioral self-test (fresh workspace → `alive`, a constructed wedged fixture →
  `stale`) plus a PASS/WARN/FAIL readout per real workspace descriptor. `nudged` maps to
  WARN (a poke is outstanding, not yet a failure); there is no `recovering`/stuck-timer
  check any more — the automatic path never kills, so there's no kill-then-resume window
  to watch for being "stuck".

## When to use this skill

"Explain the anti-hall DevSwarm integration", "how do I activate the DevSwarm
supervisor", "what DevSwarm addons does anti-hall have", "tune the liveness supervisor",
"recover a stuck DevSwarm workspace", "is my DevSwarm workspace descriptor set up right".

## Relationship to other skills in this plugin

- **orchestration** — now DevSwarm-aware: for a Primary it names the child workspace as the
  tier ABOVE subagent/Explore/Workflow and carries the choice rule. Outside DevSwarm (and in
  a child workspace) its Workflow-tool + subagent fan-out is unchanged.
- **doctor** — surfaces the liveness supervisor's per-workspace health as one more
  section, silent when DevSwarm isn't in play. **(v0.94.0)** `doctor --check` also runs a
  report-only §6l pass that flags a per-project store whose registry holds exactly one row
  pointed at a since-deleted tmp-dir path — the shape a test-suite subprocess leaks when it
  spawns with a full `process.env` copy and no HOME override (defect f3c1bc827d89). Never
  deletes anything; the owner decides on cleanup after reviewing the printed examples.
  **(v0.98.3, defect ec33954162ef)** A plain `doctor` run ALSO always prints an "Orphaned
  launchd/systemd ingest registrations" table — a loaded `launchctl`/`systemctl --user`
  label with no matching plist/service file on disk at all (e.g. a leaked test fixture's
  temp-HOME registration that outlives the deleted HOME and retries forever), which
  `git worktree list`-driven reap (§33) is structurally blind to. Silent when everything
  is `healthy`. `doctor --reclaim-ingest-lock` never touches this — it's a lock-file
  concern, not a scheduler-registration one; use `doctor --repair-ingest-orphans` (dry-run,
  prints the unload plan) or `doctor --repair-ingest-orphans --apply` (actually unloads,
  `launchctl bootout`/`systemctl --user stop`, never `kill -9`, never deletes a file) —
  eligible ONLY for a label with no plist AND no live heartbeat/lock for its project
  (`orphan-path-gone`/`duplicate-label-same-project` are always report-only — a plist
  exists on disk for both). `--repair-ingest-orphans` runs ONLY this section, never
  doctor's unrelated full auto-repair pass.
  **(mesh redesign Phase 4)** A plain `doctor` is READ-ONLY (no repair pass — use
  `doctor --repair` / `--fix` to apply repairs), and every run also prints a report-only
  "Leaked scheduler units" section: an anti-hall launchd/systemd unit FILE (ingest,
  supervisor or reaper, loaded or not) whose `WorkingDirectory` is under a temp root or
  gone, or whose script is gone — with the bootout + `mv … .quarantined` commands; nothing
  is unloaded, renamed or deleted. Every "is this row archived?" surface (routing,
  `roster`, `diagnose`, the parent Stop gate, the parent-inbox table) now reads ONE
  reducer, `row-state`, so they can no longer disagree.
- **update** — autonomously installs/refreshes the automatic supervisor AND (as of
  0.54.1) the ingest daemon when running inside an active DevSwarm session (see the
  activation checklist above).

Found a bug in anti-hall itself? File it: `/anti-hall:defects` (durable, home-scoped,
two-way — the maintainer's rulings come back to you via `list --mine`).

## Harness adapter

A **harness** is the host orchestrator anti-hall runs inside (DevSwarm, Orca, ...). The engine reaches a host's CLI or database only through one seam, the `ah-harness` crate, driven by data files. Nothing host-specific is compiled in.

*Status at this commit: the seam, both host files, the safety table, the `harness` CLI, the per-request resolver, the `ah.harness` script getters and trusted env forwarding are built. Role and identity (the `roles.rs` gate, spawn context, wake watcher and the devswarm role, scorecard, child-turn and parent-gate scripts) already read through the resolver. Lifecycle, messaging/ingest/wake and supervisor recon still use their own DevSwarm paths and move onto the seam in P2b (see "Planned (P2b)").*

### The files

All under `plugins/anti-hall/engine/`:

| File | Role |
|---|---|
| `defaults/harness/<name>.toml` | One mapping per host: `[harness]` (name, `schema_version = 1`, `active`, CLI `bin`), `[detect]`, `[env_forward]`, `[identity]`, `[role]`, `[paths]`, `[capabilities]`, `[record]`, `[ops."<op>"]`, `[[errors]]`, `[guards]`, `[legacy]` |
| `defaults.pristine/` bundle entry `harness/<name>.toml` | Pristine bytes, used only while their SHA-256 matches the shipped entry in `defaults.pristine/index.sha256`. A SHA-verified loose twin is also accepted for compatibility. Stale or corrupt entries are ignored. Load chain per file: edited, then last-known-good, then the verified twin. A broken edit falls back (with a notice); a broken file with no verified twin switches only that harness off. Trust (`pristine_identical`) = the loaded bytes match the manifest's shipped SHA |
| `defaults/harness_ops.toml` | **Engine-owned** safety table (not editable per harness): each op's class, the automatic kinds that may reach it, whether passthrough args are allowed, and the argv deny-list |
| `defaults/harness.toml` | The seam's own keys and texts: `harness.active`, timeouts, state file names |

In `[role]`, `primary_proof` accepts `"none"` (the default when omitted) or `"lineage"`. An unknown mode rejects that copy of the harness file. The optional `[role.proof]` table describes the launcher and daemon identities, session and worktree lookups, permitted process paths, and seat and audit policies for lineage verification. Both keys are schema-only in this release. Role resolution and owner authorization continue to use the existing rules.

A harness file supplies argv, parsing and error mapping only. It cannot change an op's safety class, which automatic kinds run it, or passthrough. That is why adding a file is safe.

Shipped: `devswarm.toml` (active; argv copied from today's templates) and `orca.toml` (`active = true`: both ship active; each session resolves its harness from its own environment).

### Uniform ops

Callers name an op, never a host verb: `self.workspace`, `workspace.list|info|create|set_title|archive|delete|merge_check|merge|wake`, `msg.count|peek|take|send|reply|watch`, `probe.capabilities`, `agent.list`.

On Orca, `msg.inbox` checks a named child's mailbox for unread rows. A page shorter than the op's row limit with every row handled proves there is none; the child gate falls back to `msg.peek` when a full page shows no unread row. Both `msg.inbox` and Orca's `msg.watch` are reads. DevSwarm's watch remains a destructive read. For an idle workspace with pending mail, `workspace.ps` reads the workspace and its agents together. The list operations supply the fallback. A registered chat receives `session.poke` (soft write; the full chat selector, nothing resolved) and `agent.wait` (read) checks the send receipt. `workspace.wake` activates the named worktree (soft write). The mesh queue and existing wake mechanisms remain available.

Classes (`harness_ops.toml`): `read`, `soft_write`, `destructive_read` (`msg.take`: reading consumes), `owner_destructive` (`workspace.delete`: never reachable from an automatic kind). An op with no row loads but never runs. Automatic reach today: `workspace.archive` from `auto-archive`; `workspace.wake` and `msg.send` from `poke`, `escalate`. Passthrough only on `workspace.create` and `workspace.merge`.

Rules enforced on every call: a placeholder fills one whole argv element (no shell); a targeted op must declare a required `target` slot; an empty value counts as absent (an optional slot drops it, a required slot fails as missing); a value starting with `-` is rejected unless the slot sets `allow_dash`; bodies go through stdin; the deny-list (`--force`, `--delete-branch`, `--allow-failed-archive-hook`, `--run-hooks`, `--activate`, `--interrupt`) is checked on the fully rendered argv. An op the host file leaves out answers `unavailable`.

Error kinds: `unavailable`, `unsupported`, `not_found`, `refused`, `transient`, `timeout`, `parse`, `in_doubt`, `failed`. A delivery the host held is an ok outcome with a `held` flag, not an error.

### Detection and selection

Detection reads the request's forwarded environment and file metadata only, never starts a process (`for_request` in `ah-harness`, `harness/detect.rs`). Per request the resolver gives the serving harness, whether the caller is a child, its identity fields (a field only an op can answer comes from the read-only, trust-gated lookup, once per op per request) and the `[guards]` lists. Where that lookup cannot run, the answer is Primary with no identity. A harness is detected when any `[detect]` entry matches and it is `active` and its `kill_env` is unset (`DISABLE_ANTIHALL_DEVSWARM`, `DISABLE_ANTIHALL_ORCA`).

`harness.active` = `auto` (default) | `none` (core anti-hall only) | `<name>`. Env override for one call: `ANTIHALL_HARNESS`. With `auto`, two detected harnesses tie only at the same detection strength (env beats file) and then give none plus a notice until one is named.

### Environment forwarding

A request forwards only the names the engine allows. Each loaded harness adds the names its file needs (`[env_forward]`, `[detect]`, kill and CLI-override variables, `[identity]` and `[role]` env). Only a **trusted** harness file contributes: an edited, unreviewed one forwards nothing. A name matching `harness.forward_deny` (`*TOKEN*`, `*SECRET*`, `*PAIRING*`, `*PASSWORD*`, `*_API_KEY*`, `*PRIVATE_KEY*`, `*SECRET_KEY*`, `*ACCESS_KEY*`) or `request_env.presence_only` is always dropped, whatever a file declares.

### Script getters

Scripts read the serving harness through `ah.harness`: `identity()` (field to value or null), `role()` (`child` or `primary`), `guards()` (the host verb lists) and `inWorkspace(path)`. All answer empty, `primary` or false when no harness serves the call. `identity()` and `role()` share one resolve per call; `guards()` and `inWorkspace()` run no op. The helpers `spawn.harness()` and `spawn.ident()` wrap them and fall back to the legacy DevSwarm variables only when no harness serves the call.

### Role and identity gate

The engine-verb role gate (`roles.rs`) takes "in a workspace" and the caller's own workspace id from the serving harness. A workspace child is `self_only` on some verbs (`mesh`, `proj`): a `--id` / `--workspace` (also `--id=ws` form) or a bare workspace id naming another workspace is refused, and `mesh dump` is owner-level. When a harness serves but its id field is blank, the own id is empty; no DevSwarm id is invented for another harness.

### Trust gate

The gate holds three cases: ops reachable from automatic kinds, every `destructive_read` and `owner_destructive` op whoever calls it, and every identity/role lookup. An op is **held** while its harness file differs from the pristine twin, or has no twin. The owner clears it with:

```
ah-engine harness status            # layer, active, trusted, detected, resolved CLI per harness
ah-engine harness ops               # the safety table
ah-engine harness trust <name>      # records the file's sha256; any later edit re-arms the hold
```

Add `--json` for machine output. Only the owner runs `trust`; never run it for a file you did not read.

### Add a third harness (files only)

1. Write `defaults/harness/<name>.toml` (`[harness].name` equals the file name; `schema_version = 1`) and, if shipping it, regenerate the pristine bundles and SHA manifest with `cargo run -q --bin ah-regen` from `ah-engine/`. The generator reads the edited defaults and records each entry's shipped SHA for verification. A user-added file needs no twin.
2. Map the ops the host supports; leave the rest out or mark `unavailable = true`.
3. Run `ah-engine harness status`; the file must show `loaded`, else the notice names the error.
4. `ah-engine harness trust <name>` (user-added or edited files) to let automatic kinds reach its ops.

No Rust, no rebuild. A derive script, when a field is not a table lookup, lives under `engine/logic/harness/`.

### DevSwarm

CLI `hivecontrol` (override `ANTIHALL_DEVSWARM_HIVECONTROL`). Detected by `DEVSWARM_REPO_ID`, `DEVSWARM_BUILDER_ID` or `DEVSWARM_SOURCE_BRANCH`, or the DevSwarm app database. Child workspace when `DEVSWARM_SOURCE_BRANCH` is set. Archive and delete go through `workspace archive|delete` (min version 2.5.3). `workspace.merge_check` / `merge` exist; `msg.take` is not mapped. See `engine-workspace` for the mesh verbs.

### Orca (active by default)

**Known limitation:** the Orca Primary proof (#1141, macOS) is hardened, not unforgeable: an agent running as the owner's account can still edit the user-writable host script (`daemon-entry.js`) and take over the real host after its next restart, a subagent of the Primary proves as the Primary, and a double-forked process looks like a plain terminal. Orca ships active alongside DevSwarm (owner decision 2026-12-04).

Ships active (`active = true`); an owner can switch it off through the trusted override. Verified by the Orca 1.4.287 live run on 2026-12-03. The file encodes:

- **Detect:** any of `ORCA_AGENT_SESSION_ID`, `ORCA_TERMINAL_HANDLE`, `ORCA_STRUCTURED_SESSION=1`. Not `ORCA_CLI_COMMAND` (deleted in macOS terminals).
- **Ingest is peek-only:** `msg.peek` = `orchestration check --peek --terminal <mailbox>`. **A plain `orchestration check` consumes the mailbox; `--ack` is a legacy no-op. Never use either from a watcher.** Guard lists `consuming_read` for this.
- **Send:** `msg.send` = `orchestration send`, body on stdin. In a chat the sender binds through `ORCA_AGENT_SESSION_ID`; the daemon has no chat identity, so host send from it stays unavailable and the mesh carries the message.
- **Soft archive** = `worktree set --workspace-status completed` (metadata only, deletes nothing). `worktree rm` is `workspace.delete` (owner only).
- `msg.take` and `workspace.merge` remain unverified. `workspace.merge_check` and `merge` are `unavailable`: use git/gh.
- A daemon can peek a terminal mailbox by handle, and a chat mailbox only via that same chat's forwarded `ORCA_AGENT_SESSION_ID` (plus `ORCA_STRUCTURED_SESSION=1`), never by naming the chat with `--terminal`/`--from` (refused: `session_caller_chat_not_declarable`). Daemon send via forwarded env is untested.

### Planned (P2b), not built

- Feature callers (lifecycle, messaging/ingest/wake, supervisor recon; role and identity are done) routed through the seam instead of their own DevSwarm paths.
- Uniform workspace record consumed by the engine; derive script `logic/harness/<name>-derive.js`; declarative `[sources]` replacing SQL in Rust.
- Per-project harness record for daemon duties (no request env); JS `ah.harness(op, args)` (the getters are built; running an op from a script is not); the guards consuming `ah.harness.guards()` / `inWorkspace()` (no script calls them yet).
- Orca live follow-up for the unverified `msg.take` and merge operations.
