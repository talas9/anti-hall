# KB: Orca desktop releases 1.4.281 to 1.4.291 compared with anti-hall

Researched 2026-12-05 against the installed Orca **1.4.291** (`orca --version`).

Sources:
- `gh release view <tag> --repo stablyai/orca` for each tag;
- the bundled guide `orca skills get orca-cli`;
- `orca <cmd> --help`;
- `orca agent-context --json` (schemaVersion 1, 429 commands);
- read-only `--json` calls.

Nothing was created, set or removed. Paths, ids and names from the live machine are replaced with placeholders (`<home>`, `<repo>`, `<id>`).

**Owner frame.** anti-hall's core is anti-hallucination, autonomy and orchestration. The Orca integration is an extra, served by the mesh. The goal of this KB is that ah and Orca **never fight**: two systems acting on the same worktree, agent, session, message, hook or lifecycle field. Conflicts come first. Improvements are listed only where they remove a fight; none moves ah's core onto Orca.

Evidence labels:
- **LIVE**: checked on 1.4.291 today.
- **HELP**: read from 1.4.291 `--help` or `agent-context`, not executed.
- **NOTES**: release text only.
- **INFERRED**: a conclusion from code and docs, not observed.

The ten desktop tags are v1.4.281, 282, 283, 284, 285, 286, 287, 288, 290 and 291. The Android pre-releases (android-v0.0.72, 0.0.73) are skipped. No v1.4.289 was published.

---

## 1. Conflicts and breakages (priority)

Issues: C1 #1259, C2 #1260, C3 #1261, C4 #1262, C5 #1263, C6 #1264. Rank 1 is the most severe. P1 means fix next. P2 is latent, or a real fight with a workaround. P3 means watch.

| # | Sev | Conflict: Orca change vs the ah assumption | Orca tag / PR | ah file:line | Evidence |
|---|---|---|---|---|---|
| C1 | **P1 (security)** | **Orca-delivered text counts as the owner's typed prompt.** Three paths put agent-written text into a chat as a `role: user` turn: Orca mail to a chat, `orca agent send` (it "queues the message ... as a person's message would"), and automation or bot runs. ah records every UserPromptSubmit that does not match `notice_turn.kinds` as owner-force consent for that session. No kind matches Orca: live Orca mail starts with `──── From: ORCA_SESSION_ID:<id> (orca_session_id:<id>) (<type>) ────`. So any agent on the machine can mail or `agent send` a Primary chat, and that turn counts as the owner's consent, which an owner-forced engine call can then spend. Several main-checkout chats resolve as Primary at once (#1141 comment, 2026-12-04), so every one of them is a target. The per-prompt reminders also run on these mail turns. | v1.4.287 "Add orca agent send and agent wait for chats by Orca session ID (#53784)"; v1.4.290 "Show sent questions and handoffs in agent chats (#55780)" | `engine/defaults/notice_turn.toml:20`; `ah-daemon/src/daemon.rs:1231-1244` (`owner_consent`); `ah-scan/src/ownerforce.rs:518-541` | LIVE: the mail header, read with `orca agent read <chat> --json`, from entries with `role:"user"`. HELP: `agent send` text. INFERRED: that the hook `prompt` equals that text. The enabled automations run in non-main workspaces, so they resolve as children today (LIVE): automations are not a current path, mail and `agent send` are. |
| C2 | **P1** | **A child can interrupt the Primary's running turn through Orca; ah's guard misses it.** `orchestration send --interrupt` now stops any worker's turn, terminal turns included. `agent send --now` "steer[s] the running turn instead of queueing behind it". ah's `[guards] destructive` list names only `terminal send --interrupt`. `harness_ops.deny_argv` blocks `--interrupt` for ENGINE-built argv only, not for an agent's own Bash. | v1.4.291 "One send --interrupt for every worker, now stopping terminal turns too (#55211)"; v1.4.287 "Support send --interrupt for chat workers via turn-only interrupt (#53791)"; `agent send --now` (#53784) | `engine/defaults/harness/orca.toml:257` | HELP (1.4.291 `orchestration send`, `agent send`). The guard matching is read from `logic/command.js:1178-1262` and `ah-checks/src/script/host_seat.rs:340-375`; no new command was executed. |
| C3 | P3 | **ah blocks Orca's own worker lifecycle for every agent (it bites only when the owner uses Orca Runs).** `worker-stop`, `worker-abandon`, `terminal close` (any form), `orchestration reset`, `worktree rm` and `workspace cleanup run` are in `[guards] destructive`, and `command.js` refuses them ("`{cmd}` is blocked"). An Orca-supervised coordinator therefore cannot stop or close the workers and terminals it started itself, Orca's bundled `orchestration` skill (1.4.291) tells a coordinator, on a worker `escalation` with `stopReason`, to "stop if needed, then retry it" / "stop and retry it". Finished workers close on their own. Orca has added its own self-protection here: `worktree rm` refuses the caller's own workspace and `--worktree current/active`. Owner force is the only way through. | v1.4.287 "Refuse worktree rm from the workspace's own terminal or chat (#53911)"; `orca skills get orchestration` (1.4.291) | `engine/defaults/harness/orca.toml:257`; `logic/command.js:1290-1300`; `engine/defaults/command.toml:866-886` | Config read. The guard test table in `host_seat.rs:362-370` proves these are refused. |
| C4 | P2 | **Archive means two different things in one field.** ah's `workspace.archive` writes `--workspace-status completed`, and the derive script reads `completed` back as archived. In Orca, `workspaceStatus` is a kanban column ("Board status id (defaults: todo, in-progress, in-review, completed)") that the owner drags and that Orca agents set themselves (the help example uses `--workspace-status in-review`). So a card moved to Done reads as archived in ah, and (INFERRED, not shown live) an ah auto-archive of an Orca workspace would move the owner's board card. Orca still has **no real archive**: no `worktree archive` verb, and `isArchived` stays false. Orca can also delete what ah treats as reversibly archived: Workspace Cleanup, and auto-clean of finished bot worktrees on by default. After that, ah's `unarchive` targets a missing worktree. | v1.4.288 "Auto-clean finished dedicated bot worktrees by default (#54246)"; v1.4.291 "Workspace Cleanup reports how much disk space it reclaimed"; v1.4.283 "Translate built-in workspace status names (#52318)" | `engine/defaults/harness/orca.toml:97,135-147`; `engine/logic/harness/orca-derive.js:9` | LIVE: 15/15 rows `in-progress`, 0 `isArchived`. Cleanup preview: every row `keep` / `no-rule-matched` (no rule on today). HELP: `worktree set`, `workspace cleanup`. |
| C5 | P2 | **The mesh identity collides when a worktree is re-created at the same path.** ah's `mesh_workspace_id` is `sha256(id)`, where Orca's `id` is `<repoId>::<path>`. A worktree removed and re-created at the same path gets a new `instanceId` but the same `id`, so the old mailbox and state attach to the new child. Orca now exposes a unique `identity.key` (`wt2:<host>:<instanceId>`) and an `instanceId`, and warns that "several entries can share the same path". | v1.4.282 lineage/identity work (#51424, #51431); `identity`/`address` fields in 1.4.291 JSON | `engine/defaults/harness/orca.toml:43-44` | LIVE: `worktree current --json` carries `identity.key`, `instanceId` and `address.worktree = identity:<key>`. HELP: `worktree rm` notes. |
| C6 | P2 | **The `workspace.poke` argv targets the wrong id kind.** `agent send <id>` takes an `orca_session_id:` and refuses terminal agents. The op's target is `{id}` (a workspace id). The poke is unreachable today, because `devswarm_act.argv_poke` is empty. #1216 proposes wiring it as `agent send <id> --now`, which would also steer (interrupt) a running turn (see C2), and every poke would become an owner-consent turn (see C1). The comment in `runner.rs:133-135` ("no shipped harness file declares workspace.poke") is stale. | v1.4.287 (#53784) | `engine/defaults/harness/orca.toml:167-170`; `engine/defaults/devswarm_act.toml:120-122`; `ah-mesh/src/dsact/runner.rs:133-135` | HELP (`agent send`, "Terminal agents are refused"). Not executed: it would send. |
| C7 | P3 | **Two PreToolUse and PermissionRequest deciders on every tool call.** Orca installs `<home>/.orca/agent-hooks/claude-hook.sh` into `~/.claude/settings.json` for 16 events (timeout 30 s, curl `max_time=8`). For PreToolUse and PermissionRequest it returns Orca's own `permissionDecision` / `decision.behavior` (Orca's "Approve for me" and coordinator approvals). ah registers both events too (`hooks.json`: PreToolUse 45 s, PermissionRequest 10 s). Claude Code runs matching hooks in parallel. **UNVERIFIED:** the precedence when the two decisions disagree; the docs page section was not reached. | v1.4.288 "Send Antigravity approval keys directly from the coordinator (#55721)", "Credit a Code Mode-wrapped Claude hook deny as answered (#53279)" (285) | `plugins/anti-hall/hooks/hooks.json` | LIVE: `orca agent hooks status --json` (claude installed, managed hooks present); the hook script, lines 290-291. |
| C8 | P3 | **Orca lineage is agent-writable, so it cannot be a proof.** `worktree set --parent-worktree <sel>` / `--no-parent` rewrites any worktree's lineage. Orca's own handoff skill tells agents to create with `--no-parent`. Live, 2 of 13 non-main rows carry lineage (`capture.source: explicit-cli-flag`). So `isMainWorktree` must stay ah's child signal (as it is), and lineage must not become the #1141 proof. | v1.4.291 "Refuse a value on --revoke, --no-parent ... (#56760)"; v1.4.282/288 lineage persistence (#52865, #54722) | `engine/defaults/harness/orca.toml:63-68,86`; `orca-derive.js:10-11` | LIVE (`worktree list --json`); HELP (`worktree set`, orca-cli skill). |
| C9 | P3 | **A per-account Claude config dir may run without ah.** Orca now honours `CLAUDE_CONFIG_DIR` for its hooks and adds automatic account switching (experimental). `ORCA_CLAUDE_PROFILE_POINTER` points at `<orca-data>/claude-profiles/selected-host`. A session that runs under another config dir does not see `enabledPlugins` from `~/.claude/settings.json`, so ah would not load there. **UNVERIFIED:** the pointer target does not exist live (profiles unused). | v1.4.285 "Respect CLAUDE_CONFIG_DIR for default Claude hooks (#53308)"; v1.4.291 "Automatic account switching (experimental)" | (no ah file; plugin enablement) | LIVE: env and path check. |

### Checked, no conflict

| Area | Result |
|---|---|
| Env vars | Chat env (LIVE) has `ORCA_AGENT_SESSION_ID`, `ORCA_STRUCTURED_SESSION=1`, `ORCA_ENVIRONMENT=""` and `ORCA_CLI_COMMAND`. It has no `ORCA_TERMINAL_HANDLE` and no `ORCA_WORKTREE_ID`, which matches `orca.toml:31-48`. New vars: `ORCA_PROVIDER_TREE`, `ORCA_APP_VERSION`, `ORCA_CHAT_SCRATCH_DIR`, `ORCA_CLAUDE_PROFILE_POINTER`, `ORCA_CLI_BIN_DIR`, `ORCA_USER_DATA_PATH`, `ORCA_WSL_HOSTS_GATE_STATE`, `ORCA_REMOTE_PAIRING` and `ORCA_AGENT_SESSION_SPAWN_TOKEN`. Hook-only vars: `ORCA_AGENT_HOOK_{PORT,TOKEN,ENDPOINT,ENV,VERSION,TRANSPORT}`, `ORCA_PANE_KEY`, `ORCA_TAB_ID`, `ORCA_AGENT_LAUNCH_TOKEN` and `ORCA_HOOK_AGENT_PID`. ah forwards none of them, and `harness.forward_deny` (`*TOKEN*`, `*PAIRING*`, ...; `harness.toml:27`) drops the secret-shaped ones. Opt-in daemons: `ORCA_USE_RUST_WATCHER` and `ORCA_USE_RUST_DAEMON` (v1.4.285 #52910, #53472); ah does not read them. |
| Every mapped verb and flag | All exist in 1.4.291 (`agent-context`): `worktree list/show/current/create/set/rm/ps`, `agent list/send/wait`, `orchestration check/inbox/send/reply`. `worktree show --worktree <bare id>` still works (LIVE). |
| Per-command `--help` | Works on 1.4.291, so the comment at `orca.toml:78` holds. Note: in zsh, `orca $c --help` with `c="worktree list"` passes one word and prints "Unknown command"; use `${=c}`. |
| Own-mailbox `orchestration check` | The ah guard lets an agent consume its own mailbox (`host_seat.rs:340-342`), as Orca's wake note expects. Only another mailbox, or `--ack`, is refused. |
| `worktree rm` refusals (v1.4.287 #53911) | ah's `workspace.delete` always passes an explicit `--worktree {id}` from the daemon. Compatible. |
| Boolean-switch strictness (v1.4.290 #55854, v1.4.291 #56760) | ah renders no `--flag=value` booleans. Compatible. |
| `--run-hooks` | Is now a legacy alias of `--setup run` that also reveals the worktree. It stays in ah's `focus_steal` list and in `deny_argv`. Correct. |

---

## 2. Improvements: only those that remove a fight

| # | Removes | Change | Value | Effort | ah files |
|---|---|---|---|---|---|
| I1 | C1 | Add an Orca mail kind to `notice_turn.kinds` (`^\s*──── From: ` anchored at the start). For `agent send` text, which carries no header, refuse owner-force consent in a chat while Orca reports a pending `agent send` receipt for it, or require the consent prompt to come with no Orca delivery in the window. Design in the issue. | Closes the consent forgery and stops per-prompt reminders on mail turns | S (regex) + M (agent send) | `notice_turn.toml`, `owner_force.toml`, `ownerforce.rs` |
| I2 | C2 | Add `orchestration send --interrupt` and `agent send --now` to `[guards] destructive`, so a child cannot steer another session's turn. | Agents stop fighting over turns | S | `harness/orca.toml` |
| I3 | C3 | Let an agent run `worker-stop`, `worker-abandon` and `terminal close` (`worker-release` is not guarded today) on targets **it started** (its own Run's dispatches and terminals), and keep refusing everything else. | Orca coordinators work under ah | M | `harness/orca.toml`, `logic/command.js` |
| I4 | C4 | Stop overloading `completed`. Either keep ah's own archive marker (state dir, as DevSwarm's ignore markers do) and leave the board column alone, or use a dedicated custom board status (for example `ah-archived`; Orca supports custom status ids). Read `completed` as active. | The owner's board and ah's lifecycle stop overwriting each other | M | `harness/orca.toml`, `orca-derive.js`, `harness_ops.toml` |
| I5 | C5 | Derive `mesh_workspace_id` from `identity.key` (or `instanceId`), and keep `id` as the CLI selector. | No mailbox or state carry-over after re-create | S | `harness/orca.toml` (+ migration note) |
| I6 | C6 | Re-target `workspace.poke` at an `orca_session_id` resolved through `agent list --worktree {id}`, with no `--now`. Do not wire it before I1 lands. | A poke reaches the right agent without forging consent | M | `harness/orca.toml`, `devswarm_act.toml`, `runner.rs` |

Not proposed: moving ah's mesh, wake-watch, task tracking or Primary seat onto Orca orchestration Runs, workers or the Activity inbox. That would move ah's core.

---

## 3. The three questions

**Real archive?** No. 1.4.291 has no `worktree archive`/`unarchive` verb. `agent-context` lists `archive` only for `gmail archive`, and `include-archived` only on `linear list-issues` and `reference find`. `isArchived` exists on worktree rows but stays false. `--workspace-status` is a board column. What Orca does have is deletion: Workspace Cleanup rules, auto-clean of finished bot worktrees (v1.4.288 #54246), and an opt-in `orca.yaml` archive *hook* that runs on `worktree rm --run-hooks`.

**A parent-lineage field to set on create?** Yes, and ah already maps it. `worktree create --parent-worktree <selector>` (plus `--parent-environment`) records `lineage {worktreeId, worktreeInstanceId, parentWorktreeId, parentWorktreeInstanceId, origin, capture{source, confidence}, createdAt}` and `parentWorktreeId`. The parent row also gets `childWorktreeIds`. By default Orca infers the parent from the caller's terminal or cwd; the daemon has neither, so ah should always pass `--parent-worktree id:<parent id>` (the `{parent?}` slot exists at `orca.toml:123`). Lineage is **not proof**, because any agent can rewrite it with `worktree set --parent-worktree/--no-parent` (C8). Children must stay proven by `isMainWorktree=false`.

**A non-spoofable session or Primary identity (#1141)?** Nothing Orca exposes is non-spoofable against an agent running as the owner's OS user:
- `ORCA_AGENT_SESSION_ID`, `ORCA_AGENT_SESSION_SPAWN_TOKEN` and `ORCA_PROVIDER_TREE` are env.
- The hook token is env.
- `<orca-data>/agent-session-authority.key` is a 0600 file the same user can read.
- `<orca-data>/provider-processes/*.json` records the provider process tree (owner, leader, watcher pid and start time), and the account can write it.
- `orca agent show` returns no pid.
- v1.4.291 adds Ed25519 device keys for pairing (#56488): device identity, not per-session.

One relevant change for #1141's peer-pid design: v1.4.291 says "headless chats ... keep running through orcad and orca serve restarts", so the provider's parent chain can be `orcad` and not the Orca app. INFERRED: the expected chain shape must allow that.

---

## 4. Per-release notes (agent-orchestration relevant)

Quotes are from the release body of the cited tag. PR numbers refer to stablyai/orca.

### v1.4.281 (2026-11-28)
- CLI: "tell agents plainly when Orca is restarting (#51073)"; "allow worker-start --retry-of a local attempt with --on <server> (#50937)".
- Orchestration: "keep terminal screen text out of model-wait mail (#48336)"; "treat an empty Claude composer as ready when reusing a terminal (#50907)"; "shrink old orchestration databases ... (#44007)".
- Hooks: "stop running ps on every Claude tool event on macOS (#43315)".
- Worktrees: "prefix Windows device names in worktree folder and branch names (#51097)".

### v1.4.282 (2026-11-29)
- "[experimental] One inbox for agent and bot activity": the Activity inbox (UI only).
- Mail: "Don't type orchestration mail into the shell an agent exited to (#51165)"; "Print spec and result in orchestration task-list --full (#51216)".
- Lineage and identity internals: about 30 perf PRs on sidebar lineage and host identity (#51307 … #51766); "Key new worktrees by the path git registers when the repo path is NFD (#51828)".

### v1.4.283 (2026-11-30)
- "Let `worktree set --display-name ""` return the name to automatic (#52635)".
- "List worktrees for projects added via CLI while the sidebar is hidden or during startup (#52435)".
- "Translate built-in workspace status names (#52318)": the board status ids stay the same.
- "Route --item mail and its files to the Home Chat once the item's chat is closed (#52378)".

### v1.4.284 (2026-11-30)
- "Start other-agent workers of an Agent settings coordinator with the new-chat default (#52853)"; "Worker error reports keep their conversation delivery (#52702)".
- "removes chats with deleted workspaces" (highlights).

### v1.4.285 (2026-12-01)
- Env: "Add native Rust orca-sidecar file watcher behind ORCA_USE_RUST_WATCHER (#52910)"; "... ORCA_USE_RUST_DAEMON opt-in (Phase 2) (#53472)".
- Hooks: "Respect CLAUDE_CONFIG_DIR for default Claude hooks (#53308)"; "Keep Claude quiet on Windows when Orca's hook helper can't start (#53359)"; "Credit a Code Mode-wrapped Claude hook deny as answered (#53279)".
- Wake: "Derive self-waking chat workers and add bounded fallback wake (#52983)"; "Wake a held worker's coordinator once when Orca's promised continue never comes (#52715)".
- Mail: "Never re-inject an in-doubt whole structured mail send (#52781)"; "Refuse send --item about a worker a paired server owns (#52641)".
- CLI: "Extend CLI create timeout and deduplicate retries (#53283)"; "Refuse a blank --display-name on a folder workspace (#53033)".
- Lifecycle: "Ask before a folder project's archive script runs in the shared folder (#52710)".

### v1.4.286 (2026-12-01)
- Automations: "Agent automations now accept lowercase RRULE keywords"; "Group requests targeted at a chat outside the room are declined cleanly".

### v1.4.287 (2026-12-02)
- **"Add orca agent send and agent wait for chats by Orca session ID (#53784)"**: a new messaging path into a chat as a user turn (C1, C6).
- "Support send --interrupt for chat workers via turn-only interrupt (#53791)" (C2).
- Worktree lifecycle:
  - "Refuse worktree rm from the workspace's own terminal or chat (#53911)";
  - "Reject a non-positive or fractional --issue for worktree create and set (#53671)";
  - "Unregister only the deleted worktree instead of pruning all worktrees (#53498)";
  - "Remove only the missing worktree metadata entry instead of running git worktree remove (#53882)";
  - "Preserve known worktree rows on transient scan timeouts (#54360)".
- Workers: "Allow starting workers on existing workspaces when expected (#53749)"; "Count delegated chats as workers (#52772)"; "Show a stalled worker as stalled in worker-show and worker-list (#52731)"; "Keep workers, automation runs and bot chats reachable across a restart (#53794)".
- Hooks: "Windows hooks report the agent process so Orca can tell when it exits (#52620)"; "Keep child PermissionRequest waiting across older parent activity (#53807)".
- "Use Orca ACP client identity (#54404)"; "Delete Codex and OpenCode 2 sessions via CLI and close open tabs (#53842)".

### v1.4.288 (2026-12-04)
- **"Auto-clean finished dedicated bot worktrees by default (#54246)"**; "Keep bot worktrees that receive new work during cleanup (#54868)"; "Let Delete finish when an archive hook already removed the worktree (#54884)" (C4).
- "Refresh local lineage only when it changes ... (#54722)"; "Fix delayed worktree listing reads (#54953)".
- Hooks: "Explain that Claude status hooks are off when sessions can't move (#55124)"; "Keep agent hooks on for paired Orca hosts (#55308)"; "Only submit hook-added drafts when the agent is in the foreground (#55684)".
- Coordination: "Send Antigravity approval keys directly from the coordinator (#55721)"; "Retry worker escalations that fail to wake the coordinator (#54395)".
- CLI: "List configured host MCP servers in the CLI (#55292)".

### v1.4.290 (2026-12-04)
- **"Show sent questions and handoffs in agent chats (#55780)"**; "Send all for queued messages"; "Show 'Waiting for <agent>…' on the spinner right after Send (#56201)".
- CLI strictness: "Refuse a value on on/off switch flags like --enter=true and --all=false (#55854)"; "Read --now, --once and automations edit switches as booleans (#56319)"; "Name the way out before --force in the worktree removal refusal (#55953)"; "Refuse terminal links on agent items and point to worker-start --terminal (#56243)".
- Worktrees: "Stop prune re-arms from forcing git worktree list on every idle repo (#55593)"; "Scope external worktree visibility to the selected host (#55462)".
- Hooks: "Keep Windows agent hooks connected after Orca restarts (#54970)"; "Skip unchanged real-home Codex hook reconciliation per terminal (#56053)".

### v1.4.291 (2026-12-05, installed)
- **"One send --interrupt for every worker, now stopping terminal turns too (#55211)"** (C2).
- "Refuse a value on --revoke, --no-parent and other switches read as booleans (#56760)"; "Strip UTF-8 BOM from --<flag>-file input so JSON flags parse (#56867)"; "Tail newest messages in worker-read (#57208)".
- "Headless chats that outlive restarts: ... keep running through orcad and orca serve restarts" (#1141 note).
- "Automatic account switching (experimental)" (C9); "Workspace Cleanup reports how much disk space it reclaimed" (C4).
- "Worktrees backed by an external Git store show up".
- "Add silent Ed25519 device-key migration and pair-confirm identity (#56488)" (device identity only).
- Hooks: "Read prompt guard hook status across the PTY's pane keys like tui-idle (#56831)"; "Guard Windows hooks.json commands when scripts are missing (#56312)".

---

## 5. Live worktree JSON shape (1.4.291, `worktree current --json`, `result.worktree`)

`address{environment, worktree, line}`, `branch`, `childWorktreeIds[]`, `comment`, `displayName`, `displayNameMode`, `environment{id, name}`, `git`, `head`, `hostId`, `id` (`<repoId>::<path>`), `identity{key, executionHostId, instanceId}`, `instanceId`, `isArchived`, `isBare`, `isMainWorktree`, `isPinned`, `isUnread`, `lastActivityAt`, `lineage` (see §3), `linked*` (PR, issue, GitLab, Gitea, Bitbucket, Azure DevOps, Linear, items, work item), `parent`, `parentWorktreeId`, `path`, `projectHostSetupId`, `projectId`, `repoId`, `sortOrder`, `workspaceLineage`, `workspaceStatus`.

`worktree list --json` `result` keys: `hostScope{hostIds, omittedHostIds}`, `totalCount`, `truncated`, `worktrees[]`.

Orca mail as a chat sees it (`agent read --json`, `role:"user"`): `──── From: ORCA_SESSION_ID:<ID> (orca_session_id:<id>) (<type>) ────`, then `Subject: <subject>`, then the body.

## 6. Adapter migration for #1262–#1264

The shared Rust harness and defaults serve both Claude/OMC and Codex/OMX. Orca board columns no longer determine ah's archive lifecycle: a present `completed` card reads as active. Existing mesh archive descriptors and their mail remain readable; this change neither rewrites the owner's board nor automatically unarchives old mesh records.

Explicit owner `workspace archive` now removes only a child checkout whose Git contents are clean (ignored files allowed only as whole regenerable build directories listed in `harness.retire_regenerable_ignored`, such as `target/` or `node_modules/`; recursive submodules stay strict), whose commits are contained in its remote upstream, and whose cached upstream tip still matches a read-only remote advertisement. Missing evidence refuses removal. Orca keeps the branch; no force or hook flags are used. Automatic archive cannot remove an Orca checkout. The `[ops."workspace.archive"].retire` table in `harness/orca.toml` configures the host fields and ah marker directory; eligibility never reads the board column (`workspaceStatus`). Its default `~/.anti-hall/orca/archives/<sha256(identity.key)>.jsonl` is an append-only pending/result audit. It preserves the owner's comment/display metadata and cannot collide with a recreated path. Removed checkouts have no host unarchive operation; reversible mesh archive remains separate.

Mesh ids prefer `identity.key`, then `instanceId`, then the legacy path address. Registration migrates legacy state only with matching recorded instance identity or a matching current Orca mailbox witness. It transactionally rekeys registry, messages and sender/recipient references, gates, all cursor families and room references; retains descriptor files and inbox/cursor paths; and records an alias. Retries are idempotent and occupied targets refuse. Unproven legacy records remain accessible under their old ids; path equality never adopts or forwards their history into a new Orca instance.

`workspace.poke` reads `agent list`, requires exactly one matching chat, and sends to its `orcaSessionId`. Missing, ambiguous, truncated or terminal-only answers refuse delivery. `--now` is denied. The automatic poke template remains unwired pending #1259's consent fix.
