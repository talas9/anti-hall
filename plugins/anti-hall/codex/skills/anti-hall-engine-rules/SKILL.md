---
name: anti-hall-engine-rules
description: "Use when an anti-hall block or nudge names a rule, or you need the exact wording and fix of a guard rule."
---

# Rules

Every other engine rule: what, why, instead.

## Rules the engine states

Essential rules are in the session-start digest. The setting beside a tier switches the rule. A guard enforces each rule unless it is marked instruction only (no check blocks it; following it is up to you).

- `waste.msg` (skill): idle waste: ~... tokens saved in ... min by ... rules (level .../...). Instead: end turns with no new state.
- `silent_nudge.msg` (skill): ... of your own ... have gone silent past the ...m threshold: ....... Why: Advisory only; nothing was auto-killed. Instead: check the silent agents for progress.
- `silent_nudge.runtime` (skill): ...... still running past the runtime block step. Instead: stop it, or extend it with a stated reason (agents nudge <child> other "<reason>"); this block is shown once per session.
- `broad_kill.pattern` (skill): `...` is blocked: it kills every process that matches a name or pattern, not one process you started.
- `broad_kill.everyone` (skill): `...` is blocked: it signals every process you own, or your whole process group.
- `broad_kill.lookup` (skill): `...` is blocked: it kills whatever a name or port lookup returns, not a process you started.
- `broad_kill.wrapper_ambiguous` (skill): wrapper parse ambiguous: ... Why: The wrapper grammar cannot bound every command within its limits. Instead: use explicit wrapper options and command arguments.
- `burn.msg` (skill): this tool call is paused after work with no recorded outcome. Why: Tokens spent with nothing to show are wasted; parallel agents are fine. Instead: commit what works, naming its directory literally: `cd /path && git commit` or `git -C /path commit` (a successful commit lifts the pause at once), or save a report of the outcome and stop.
- `burn.waste` (skill): this tool call is paused after repeated work with no outcome.
- `claim_evidence.claim` (skill, `guards.claimEvidence`): "..." (...) has no matching check run this turn. Instead: run the check and show the result, name who reported it, or say it is unverified.
- `claim_evidence.push_failed` (skill, `guards.claimEvidence`): the last push failed, but the reply calls the work done. Instead: push again, or report it as not pushed.
- `claim_evidence.pushed` (skill, `guards.claimEvidence`): pushed this turn, then called done, but CI and merge state were never checked. Instead: gh run list or gh pr checks; no CI workflows: git ls-remote <remote> <branch>. Or report pushed, not done.
- `command.heavy` (skill): ...... can't run in the main thread. Why: Its raw output would flood the main conversation.
- `command.edit` (skill): this shell file edit must run in a helper agent. Why: Hands-on edits belong to a worker, which reports back a short summary. Instead: spawn ... to make the edit and report a short summary.
- `command.send` (skill): `hivecontrol workspace ...` is blocked. Why: anti-hall's shared mesh store is the only agent-initiated messaging transport. Instead: send the message through the DevSwarm mesh.
- `command.codex_worker_mail` (skill): This Codex worker inherited an Orca chat sender. Why: Mail would appear under the launching chat’s identity. Instead: Return the result to the lead. Launch workers with ORCA_AGENT_SESSION_ID unset and use a separate Orca chat for an independent sender.
- `command.mailbox` (skill): a helper tried to drain the DevSwarm mailbox. Why: A subagent that acks or reads advances the shared cursor, so the main thread silently misses mail. Instead: report back so the main agent can drain it.
- `command.stash` (skill): `git stash ...` is blocked for .... Why: A stash can swallow another agent's protected WIP (defect b08b26566b92). Instead: save the work in a WIP commit.
- `command.rawread_inbox` (skill): a shell read of the raw DevSwarm inbox file is blocked. Why: It bypasses the durable cursor, so messages get re-processed or skipped. Instead: read the inbox through the mesh CLI.
- `command.dsread_monitor` (skill): `hivecontrol workspace monitor` is blocked. Why: It is a long-poll with no default timeout: it hangs the shell until a message arrives and consumes the queue.
- `command.dsread_rm` (skill): `hivecontrol workspace read-messages` is blocked. Why: It mark-reads and drains the native queue, losing messages the durable inbox still needs.
- `command.hostcmd_consuming` (skill): `...` consumes the host's message queue. Why: It marks messages read, losing them from the durable inbox. Instead: read the inbox through the mesh CLI, or add the host's peek flag (a bare flag, placed before any `--`).
- `command.hostcmd_destructive` (skill): `...` is blocked. Why: It removes or interrupts live work and cannot be undone. Instead: leave live work running; ask the owner before removing or interrupting it.
- `command.hostcmd_focus` (skill): `...` is blocked. Why: It pulls the host window to the front and interrupts the owner. Instead: work headless; ask the owner before bringing a host window to the front.
- `command.hostcmd_interrupt` (skill): `...` is blocked for this agent. Why: It cuts or steers another session's running turn (the Primary's or the owner's); an interrupt is a human action. Instead: send it as agent mail without the interrupt flag so it queues, or ask the owner to interrupt.
- `command.hostcmd_typed` (skill): `...` types into another agent's chat; agents use agent mail. Why: Typed text waits behind the whole turn; agent mail reaches a running agent. Instead: Do now: orca orchestration send --to ...... --type handoff --subject "<topic>" --body "<your message>"
- `auto_rotate.stop_order` (skill): still running, so the chat cannot be cleared: .... Why: The handover is saved, and Orca refuses to clear a chat while its background work runs. Instead: TaskStop only these (agents get ... min). List them in the handover, add agent results, rerun done, end turn.
- `devswarm_role.pg_warning` (skill, `devswarm.childRole`): workspace status needs attention. Instead: review the workspace status instructions.
- `disk_watch.msg` (skill, `diskWatch.enabled`): Low disk space: .... Why: A full disk fails builds. Instead: Free space before starting more builds, clones or worktrees; nothing was deleted.......
- `disk_watch.folder` (skill, `diskWatch.folderWatch`): .anti-hall is too big: .... Largest: .... Folder: .... Why: It is for notes and patches, not copies of work. The task, day or session in a folder's name says who put it there; if that chat is gone, the project's lead checks what it holds and asks the owner before deleting. Instead: Whoever put a folder there removes it; if that chat is gone, the lead asks the owner first. Nothing was deleted.
- `disk_watch.folder_block` (skill, `diskWatch.folderBlock`): copy refused: .anti-hall holds ..., limit ... GB. Largest: .... Folder: .... Why: The folder is for notes and patches. Whole copies kept there fill the disk, and nothing removes them. Copying only .md, .patch and .diff files, moving things out (a clone too) and deleting your own still work. The size is measured again within the hour. Instead: Keep the copy outside .anti-hall. After a clean-up the main chat runs: ah-engine folder-size run --project ...
- `edit_guard.msg` (essential, `safety.editGuard`): ... is not allowed: the ... does not edit files directly.
- `edit_guard.self_edit` (skill): ... on .anti-hall/edit-allow.json is not allowed. Why: That file decides which files the main thread may edit, so it never edits it. Instead: ask the user to update and re-trust the edit allowlist.
- `edit_guard.outside` (skill): ... on a handover file outside the project is not allowed. Why: Handovers live inside the project, where they are found on resume. Instead: write it yourself at ....
- `edit_guard.new` (skill): a new handover must be written at the session path. Why: New handovers belong under .anti-hall/handovers/<date>/<session>/HANDOVER.md. Instead: write it at the session handover path.
- `edit_guard.patch` (skill): this apply_patch could not be read (...), so its targets can't be checked. Why: Edits in the main thread are checked against the delegation rule. Instead: send a well-formed patch.
- `api_guard_v1.msg` (essential, `guards.apiGuard`): this edit references APIs missing from the installed runtime. Why: Absent from the real module/object; they look like fabrications. Instead: verify the API names and correct the references.
- `compact_decl_v1.msg` (skill): new work started after a SAFE TO COMPACT declaration. Why: The declaration must end the turn; new work after it makes the handover stale. Instead: retract the declaration before continuing.
- `inbox_read_v1.store` (skill): a raw DevSwarm store read was stopped. Why: The store is the write/derive layer; a raw read risks a partial view and a layering violation. Instead: read through the mesh inbox CLI.
- `inference.msg` (skill): your reply states a cause as fact ('...') but no tool output in this session mentions it.
- `speculation_judge.msg` (skill): your reply states an unchecked claim as fact. Why: Unverified claims read as facts. Instead: verify the claim or label it unverified.
- `lane_test.policy` (skill, `guards.allowTestSuites`, off by default): tests are off by owner policy (...): ... Why: The owner chose to verify at deploy, not run tests here. Instead: Build or check syntax, then report the change and that tests were not run.
- `lane_test.msg` (skill, `guards.allowTestSuites`, off by default): a helper cannot run this full suite (...): ... Why: Full suites can queue behind a shared build lock and waste budget. Instead: Run a build check or one allowed module test, then report the result. The full suite: integration gate only.
- `queued_wait.bg` (skill): a helper cannot start this build or test in the background: ... Instead: Run the command in the foreground under the shared lock.
- `queued_wait.sleep` (skill): this wait is too long (...s; limit ...s): ... Instead: timeout ... sh -c 'until grep END LOG;do sleep 5;done' or SendMessage lead "waiting on <X>; wake me when done"
- `queued_wait.loop` (skill): this poll loop waits too long (...s per round; limit ...s): ...
- `queued_wait.over` (skill): this bounded wait is over the limit (...s; limit ...s): ... Instead: Use ...s or less, or SendMessage lead "waiting on <X>; wake me when done", then end turn.
- `queued_wait.detach` (skill): this wait detaches work, so the timeout around it bounds nothing: ... Instead: Run the wait attached: `timeout ... gh pr checks --watch`, or SendMessage lead "waiting on <X>; wake me when done".
- `wide_search.msg` (skill, `guards.allowWideSearch`, off by default): `...` was stopped: it would scan all of `...`. Why: Scanning a whole disk or home folder takes minutes and can overload this Mac. Instead: search within the project folder.
- `procwatch.orphans` (skill, `procwatch.enabled`): ... processes remain from ended sessions. Why: They keep using ports, CPU and memory after their session ended. Modes: .... Instead: Look at them with `ps -o pid,etime,command -p ...`; stop only the ones that are yours.
- `procwatch.stuck` (skill, `procwatch.enabled`): ... background agent(s) printed nothing for ...+ minutes: ....... Why: They may be stuck, waiting for input, or finished without reporting. Instead: check each silent agent for progress.
- `procwatch.broker_leak` (skill, `procwatch.enabled`): ... leaked Codex broker tree(s): ....... Why: The tree outlives its Codex job and holds memory and swap. Mode: .... Instead: Check that no Codex job runs in that workspace, then run: ...
- `idle_sweep.` (skill, `guards.idleAgentSweep`): ... finished agent... idle and not ...: ....... Why: ... until it is .... Instead: ... each finished agent you will not reuse.
- `resource_watch.proc` (skill, `resourceWatch.enabled`): pid ... (..., session ...) is using ...; threshold ...
- `resource_watch.msg` (skill, `resourceWatch.enabled`): Resource use is high: .... Why: A runaway process slows every session on this machine and can push it into swap. Instead: Look at it with `ps -o pid,etime,command -p ...`; stop it only if it is your own work and not expected.
- `speculation_guard.msg` (essential, `guards.speculationGuard`): your reply makes an unverified claim ("..."). Why: Unverified claims read as facts. Instead: verify the claim or label it unverified.
- `speculation_guard.jev` (skill): your reply asserts a cause or outcome without evidence.
- `output_verify.msg` (skill): command output contains conflicting results. Why: A mixed summary is not a clean pass. Instead: read the full output before reporting the result.
- `jev_weekly.notice` (skill): ... is ready to switch .... Instead: run /anti-hall:jev.
- `standdown.msg` (skill): spawning is stopped (...); doing this inline is allowed. Why: No agent can be spawned right now, so a guard that only says 'delegate' would leave no way forward.
- `ship_it.block` (skill): L-risk file ... edited with no PLAN.md. Why: A hard-risk path (migration / auth / CI-workflow / security): L-tier changes need a PLAN.md before code. Instead: create PLAN.md (repo root) first.
- `ship_it.adv` (skill): ... is missing from the plan phase file list. Why: It may be a legitimate shared-file touch (`files:` is free text, so false positives happen) or scope drift. Instead: check the phase scope in PLAN.md.
- `scan_throttle.group` (skill): a grouped command contains a heavy project scan. Instead: consider running the scan background-throttled, e.g. `... <that command>`.
- `scan_throttle.first` (skill): a heavy project scan needs throttling. Why: To keep the machine responsive. Instead: re-run it background-throttled: `...`.
- `model_routing.codex_roles` (essential): pick the role agent yourself: the engine steers spawns on Claude only. Why: The model-routing check and its role-steer rows run only on Claude. Instead: spawn AH-investigator (root cause), AH-reader (cheap reading), AH-verifier (run a check), AH-shipper (push, open PR) or AH-deployer (named deploy only) from the codex/agents folder; AH-worker, AH-mechanic, AH-reviewer, AH-critic and AH-auditor are there too.
- `failure_nudge.msg` (skill): this command failed.... Instead: trace the failure before retrying or patching.
- `edit_guard.launcher` (skill): an edit to the managed launcher folder was stopped. Why: anti-hall manages those files; overwriting one could run unwanted code under a trusted name. Instead: leave that folder alone.
- `edit_guard.read_only` (skill): ... is a read-only role: the ... call was stopped. Why: Read-only roles report findings; changing files is the worker's job. Instead: report the finding to the lead; temp files: under /tmp, not a git checkout, by a literal path with no `..`.
- `edit_guard.cap` (skill): ... of ... lines is over the ...-line limit for the main thread at ...% usage. Why: Usage is near its limit: small edits only. Instead: split the change into edits of ... lines or fewer, or wait for the reset (...).
- `transcript_protect.write` (skill, `guards.transcriptProtect`): that write to a session transcript was stopped: transcripts are append-only for the harness, never the agent. Why: An agent write corrupts it. Instead: keep notes in the session's progress file, not in the transcript.
- `transcript_protect.record_write` (skill, `guards.transcriptProtect`): that write to the install record or a host hook file was stopped: only installers write them. Why: They name the plugin that judges owner verbs. Instead: run `ah-engine update` to change the installed plugin.
- `inbox_read.inbox` (skill): reading the raw DevSwarm inbox file directly is blocked. Why: It bypasses the durable cursor, so messages get re-processed or skipped. Instead: read through the mesh inbox CLI.
- `devswarm_comms.main` (skill): target "main" points back to this session.
- `devswarm_comms.block` (skill): target "..." belongs to a DevSwarm workspace. Why: Direct Claude remote-agent messaging between a DevSwarm Primary/child and a workspace is prohibited. Instead: send through the DevSwarm mesh.
- `tab_close.block` (skill, `guards.closeOwnTabs`): `...` is blocked. Instead: to close a tab this session opened, open it with `orca terminal create --json` alone in its command so it is recorded, and close it once idle; for any other tab, ask the owner to name it with an order to close.
- `workspace_reuse.block` (skill, `guards.workspaceNoReuse`): ... is a finished workspace (...): its task is done, so it is not reused for new work. Instead: close it (archive it; it is clean and pushed; keep only notes and patches in .anti-hall, never a copy of the workspace), then start a fresh workspace for the new task. To add related work, do it before the workspace reports done. A reply to a question it asked is still allowed: start the message with ... (or ask a short question ending in ?).
- `chain_of_command.noreason` (skill, `guards.chainOfCommand`): ... needs a reason. Instead: Do now: start again with ... "<why this is separate work>".
- `chain_of_command.spawn` (skill, `guards.chainOfCommand`): This matter is part of the unfinished job of ... (...). Instead: Do now: send it to that lead, who hands it to a fresh subagent: .... If it is really separate work, start again with ... "<reason>" (the reason is recorded).
- `chain_of_command.edit` (skill, `guards.chainOfCommand`): ... is inside the checkout of ..., a live lane: the Primary does no hands-on work in it. Instead: Do now: hand the change to that lead: .... Reading, reviewing, merging and releasing stay yours. If the lead does not answer in time, this hold lifts by itself.
- `devswarm_comms.ok` (skill): target "..." is a live session; messaging is allowed.
- `swarm_guard.rate` (skill): spawn limit reached (... in 60s, cap ...). Why: A runaway swarm can make the OS unusable. Instead: wait for running agents to finish before spawning more.
- `swarm_guard.shared` (skill): ... is already writing in .... Why: Two such agents can stage and commit each other's uncommitted changes. Instead: give the new agent its own worktree.
- `spawn_ceiling.msg` (skill): ... agents are running (limit ...). Why: More agents rarely add results, and each one costs tokens whether or not it finishes. Instead: wait for a running agent to finish.
- `spawn_ceiling.cap` (skill): ... agents are running (limit ..., your guards.maxConcurrentAgents cap): ....... Instead: wait for one to finish or stop one you no longer need, then spawn. 0 turns the cap off; to lift it now, tell the agent "skip spawn-ceiling".
- `spawn_usage.soft` (skill): the ... usage limit is at ...% (...). Why: Headroom is getting short; avoid spending tokens that produce no commit, finished step or passing check. Instead: use cheaper models for routine work.
- `nested_spawn.msg` (essential, `guards.allowNestedSpawns`): this agent is a worker and can't start agents of its own. Why: Nested agents hide their cost from the coordinator. Instead: report back to the coordinator if more agents are needed.
- `cache_wait.bash` (skill): this call waits ..., past the ...s cache limit: .... Instead: split the wait into parts of ...s or less and re-issue until done.
- `cache_wait.tool` (skill): ... waits ... in one call, past the ...s cache limit. Instead: lower the deadline to ...s or less and re-issue until done.
- `edit_guard.foreign` (skill): ... of a new handover outside .anti-hall/handovers/ is not allowed. Why: Handovers live under .anti-hall/handovers/<date>/<session>/, where resume finds them. Instead: write it yourself at ....
- `rules_json.rm_rf_root` (essential): `rm -rf` on / or the home directory. Why: Deleting data cannot be undone and needs the owner's explicit confirmation. Instead: confirm with the owner before deleting data, and delete only the exact paths you created.
- `orchestration.split_first` (essential, instruction only, not enforced): independent pieces started one after another. Why: Each piece run alone waits for the one before it, though nothing makes it wait. Instead: write the split (pieces, files each owns, what waits on what), then launch every independent piece in one message; keep work that shares files or a build lock in sequence and a small job whole.
- `orchestration.delivery` (essential, instruction only, not enforced): delivery done out of order or without handing on what is known. Why: A second review of unchanged work, a worker that learns the files again and a lane opened before the last is merged spend time and tokens on nothing new. Instead: review once, before the push, and after that recheck only what was fixed; give each new worker the file map, the changes and the test results; finish before starting, so open a new lane only when there is room to check and merge its work; prefer Codex for reviews, investigations and well-defined fixes while its weekly limit has room.
- `write.no_heredoc` (essential, instruction only, not enforced): a file written through a Bash heredoc. Why: The guards scan the heredoc body as shell, so file content gets blocked or misread. Instead: write the file with the Write or Edit tool, history-ledger entries included.
- `records.notes_only` (essential, instruction only, not enforced): a copy of work kept in `.anti-hall`. Why: Whole workspaces, apps and recordings copied there fill the disk, and nothing removes them. Instead: keep notes and patches only: no apps, builds, dependencies, recordings, device backups or whole workspaces.
- `cleanup.own_mess` (essential, instruction only, not enforced): build output, simulators, worktrees, clones or temporary files left behind when the work ends. Why: Nobody else knows whether they are still needed, so they pile up. Instead: remove what you created before you report done, and only that; say what stays and why.
- `roles.note_short` (skill, `context.roleNoteShort`): a subagent is told its role and where the engine guide is, in one line, not the verb list.

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
