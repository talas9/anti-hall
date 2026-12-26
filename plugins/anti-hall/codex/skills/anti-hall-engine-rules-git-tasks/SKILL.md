---
name: anti-hall-engine-rules-git-tasks
description: "Use when an anti-hall block or nudge about git, a merge, the task list or a handover names a rule, or you need its exact wording and fix."
---

# Git and task rules

Rules on git, merges, tasks and handovers: what, why, instead.

## Rules the engine states

Essential rules are in the session-start digest. The setting beside a tier switches the rule. A guard enforces each rule unless it is marked instruction only (no check blocks it; following it is up to you).

- `codex_handover.avail_note` (skill): Codex unavailable until ... (...). Instead: route correctness review to ... until then.
- `codex_handover.neg` (skill): No session handover found under .anti-hall/handovers/. Why: If one was written this session, it may be misplaced. Instead: the handover skill writes under .anti-hall/handovers/; check there.
- `codex_handover.nudge` (skill): ... edits across ... files have no Codex review. Why: An independent Codex review catches correctness bugs (off-by-one, races, subtle low-level bugs). Instead: request a Codex review of the diff.
- `codex_handover.quota` (skill): codex:codex-rescue reported quota exhaustion (...). Why: Recorded to ~/.anti-hall/codex-availability.json until ...; Codex is unavailable until then. Instead: route correctness review to an Opus or Fable agent.
- `codex_handover.snaponly` (skill): a snapshot exists, but no session handover was saved. Why: It holds git state, a task-list snapshot and the last user messages, which may carry dropped rules. A crash dump, not a handover. Instead: Read ... before continuing.
- `ctxbudget.lc` (skill): limit conservation is active (...). Why: Usage is near a plan limit. Instead: route routine execution to Codex or cheaper Claude helpers.
- `ctxbudget.ah_point` (skill): context is ~...K tokens..., at the ...K point of this session (set by ...): write the ah handover and pause all actions.
- `ctxbudget.ah_pct` (skill): context is at ~...%...: write the ah handover and pause all actions.
- `ctxbudget.ah_asked` (skill): a clear of this session was asked for. Instead: write the handover, run the done command the order names, then end your turn.
- `ctxbudget.fresh_rt` (skill): this workspace session has run ... min (warn at ... min); long-running workspaces drift and are never reused Why: a workspace past its runtime cap is closed and replaced by a fresh one, never extended (GH #1129) Instead: Wrap up: finish and push the current PR, write a handover and report DONE so a fresh workspace takes the next task. Do not start new scope here. Nothing is killed.
- `ctxbudget.ah_nag` (skill): context is now ~...% (handover already saved earlier this session). Instead: remind the user to ....
- `ctxbudget.ah_soft` (skill): context looks high (~...%, ESTIMATED). Why: This session's context window is unknown, so treat this as a soft heads-up. Instead: offer to save a handover.
- `ctxbudget.ah_pause` (skill): good stopping point: context is still ~...% and a handover is already saved. Instead: tell the user to ....
- `ctxbudget.ah_gate` (skill): new work exceeds the post-handover budget (...). Why: Before starting this request, judge YOURSELF whether it needs more than that budget. Instead: ask whether to save the work for after ....
- `ctxbudget.ah_backstop` (skill): context is ~...%, past the post-handover budget. Instead: refresh the handover with ....
- `ctxbudget.ah_block` (skill): ~...K, past the ...K hard stop: ... is refused. Why: A session is never compacted: from here only its handover is left to do. Instead: allowed now: reading (...); ...; writing the handover ... and the session notes (...); one shell command at a time, no chain, pipe or redirection: ...; ...; ...; .... ... Commit and push what is done, write the handover (open tasks, running agents and watchers, exact next action), then ...
- `ctxbudget.ah_agent` (skill): ~...K of ...K: Why: A subagent cannot be cleared and is never compacted; its parent starts a fresh one from your report. Instead: hand back now. Save unsaved work with Write to .... Commit with one command per call, no cd, && or heredoc: git -C <dir> add <path>, then git -C <dir> commit -m '<msg>'. Then reply "HANDED BACK (context limit):" done, left, next step, and stop. Report a wrong anti-hall message: ah-engine defect dogfood --check <check> --text '<quote + contradicting fact>'.
- `ctxbudget.ca` (skill): your reply recommends compacting ("...") but .... Why: "No background agents running" is not enough; only the auto-handover threshold directive (or high context) justifies a SAFE TO COMPACT line. Instead: retract the compact advice and continue.
- `ctxbudget.ca_clear` (skill): your reply tells the owner to clear ("...") but .... Why: Nobody ordered or asked for this clear, and only the auto-handover threshold (or high context) justifies one unasked. Instead: retract it with a line that starts with RETRACT, say the handover is saved, and continue.
- `ctxbudget.hb` (skill): your reply declares ready to compact/restart ("...") but the handover is not consolidated: .... Why: A restart-ready declaration needs a consolidated task list and memory index. Instead: consolidate the task list and the MEMORY.md index within the budgets (handover skill, step 3), then declare again.
- `git.launcher` (skill): a write to the managed launcher folder was stopped. Why: anti-hall manages those files; overwriting one could run unwanted code under a trusted name. Instead: leave the launcher folder unchanged.
- `git.repo_blocked` (skill): git ... held: its repository could not be read. Why: It is at ..., and macOS is not letting ah-engine read .... Instead: ...allow it in System Settings > Privacy & Security > Files and Folders (or Full Disk Access), or move the project out of .... Without granting access, the owner can set git.push_blocked_action to 'advise': such calls then run unchecked, with a note.
- `git.script_blocked` (skill): the script ... could not be read. Why: macOS is not letting ah-engine read .... Instead: ...allow it in System Settings > Privacy & Security > Files and Folders (or Full Disk Access), or move the project out of ....
- `git.wrapper_ambiguous` (skill): wrapper parse ambiguous. Why: The wrapper grammar cannot bound every command within its limit. Instead: use explicit wrapper options and command arguments.
- `git.reused_message` (skill): reused commit message has an AI co-author line. Why: Commits here carry no AI co-author line, even when the message is reused. Instead: remove the credit and use an explicit commit message.
- `git.gh_credit` (skill): PR, issue or release text has an AI credit line. Why: Pull requests and issues in this setup carry no AI credit. Instead: remove the credit line and retry.
- `git.gh_credit_elsewhere` (skill): chained command text has an AI credit line. Why: The credit line is in the `...` part. Instead: remove the credit from the chained command.
- `git.runner_placeholder` (skill): a runner hides the command beside a force or delete flag. Why: The placeholder is filled in at run time, so it could be a git push. Instead: run git directly with explicit arguments.
- `git.runner_no_subcommand` (skill): a runner hides the git subcommand beside an unsafe flag. Why: ... supplies the subcommand later, so it could be a push with that flag. Instead: run git directly with explicit arguments.
- `git.runner_push` (skill): a runner could hide a force-push argument. Why: ... adds words to the command, so a hidden --force can't be ruled out. Instead: run git push directly with explicit arguments.
- `git.find_push` (skill): find could supply hidden force-push arguments. Why: find fills in the arguments, so a force push (`+ref`) can't be ruled out. Instead: run git push directly with explicit arguments.
- `git.handover` (essential, `safety.gitGuard, guards.handoverCommitGuard`): this commit includes a private session handover. Why: Handovers are private notes, never committed. Instead: unstage the handover before committing.
- `git.force_push` (essential, `safety.gitGuard`): a force push was stopped. Why: Rewriting published history should be a deliberate human decision. Instead: push without rewriting published history.
- `git.delete_ref` (skill): remote branch or tag deletion was stopped. Why: Deleting published refs needs the owner's explicit OK. Instead: get the owner’s approval for this exact deletion.
- `git.push_cmdsubst` (skill): command substitution could hide a force-push flag. Why: It could hide a --force flag from the check. Instead: use literal arguments for git push.
- `git.trailer_remap` (skill): a trailer setting adds AI credit. Why: Commits in this setup carry no AI co-author line. Instead: remove the trailer setting and commit again.
- `git.commit_credit` (essential, `safety.gitGuard`): commit has an AI co-author line. Why: Commits in this setup carry no AI co-author line. Instead: remove the Co-Authored-By line and commit again.
- `git.commit_file_credit` (skill): commit message file has an AI co-author line. Why: Commits in this setup carry no AI co-author line. Instead: remove the Co-Authored-By line and commit again.
- `git.gh_jev` (skill): PR, issue or release text credits an AI assistant. Why: Pull requests and issues in this setup carry no AI credit. Instead: remove the AI credit and retry.
- `git.commit_jev` (skill): commit message credits an AI assistant. Why: Commits in this setup carry no AI co-author line. Instead: remove the AI credit and commit again.
- `git.commit_file_jev` (skill): commit message file credits an AI assistant. Why: Commits in this setup carry no AI co-author line. Instead: remove the AI credit and commit again.
- `git.creating_credit` (skill): git ... would create a commit with AI credit. Why: Commits in this setup carry no AI co-author line, however it reaches git. Instead: remove the Co-Authored-By line and commit again.
- `git.creating_credit_elsewhere` (skill): git ... is chained with text containing AI credit. Why: The credit line is in the `...` part, not in the commit message. Instead: remove the credit from the chained command.
- `git.commit_expansion` (skill): the commit message holds a shell expansion (...). Why: The guard reads the command text, so a credit behind a variable cannot be checked. Instead: write the message literally in the -m argument (or a heredoc) and commit again.
- `git.push_credit` (skill): this push would publish commits with AI credit: .... Why: Commits carry no AI credit, and the guard never rewrites history. Instead: unpushed tip of your branch: switch to it, reword it (commit --amend); already public or other: tell the owner.
- `git.push_dynamic_repo` (skill): this push runs in a repository path the guard cannot read before it runs (...). Why: The credit check would read another directory and could miss a credited commit. Instead: write the repository path literally (git -C /full/path push, or cd /full/path first).
- `git.push_over_cap` (skill): more than ... local commits are on no remote in ... (counted up to ...), more than the credit check reads. Why: A credit past the cap could not be ruled out. Instead: check them yourself (git log <branch> --not --remotes, or --all), reword any with an AI credit, then push.
- `git.push_same_call` (skill): this call creates a commit whose message the guard cannot read (git ...) and pushes in the same call. Why: A credit line in it would be published unchecked, and cannot be reworded without a force push. Instead: split it: commit in one call, push in a separate call (the push is checked on what git stored).
- `git.push_tag_credit` (skill): the local annotated tag ... carries an AI credit in its message. Why: A push would publish it; a published tag cannot be reworded without a force push. Instead: if you made it and no remote has it, recreate it; else stop and tell the owner. Never force push.
- `git.script_credit` (skill): this call runs ..., whose line ... carries an AI credit line. Why: The script would commit or publish that line before any check saw the stored message. Instead: remove the credit line from ... and run it again.
- `git_audit.credit` (skill): the commit(s) just written carry AI credit (...). Why: Commits carry no AI credit; git stored it though the command text did not show it. Instead: remove the credit before pushing: git commit --amend for the last commit, or git rebase -i ...^ and reword.
- `git_audit.published` (skill): the commit(s) just written carry AI credit (...) and are already on a remote (...). Why: Commits carry no AI credit; it is published, an amend or new commit leaves it in the remote's history, and rewriting it is the owner's call. Instead: stop: these commits are already on a remote (...), so do not push there again or amend or rebase them. Report the hashes (...) to the owner and wait; commit without credit from now on.
- `handovers.advisory` (skill): ... handover problem(s) and ... day brief(s) out of date in ... Why: Searches for earlier work read these briefs; a malformed or unindexed handover is invisible to them. Instead: Run ...
- `merge_side_pick.msg` (skill): a push follows a one-sided conflict resolution with no tests. Why: taking --ours/--theirs (or -X ours/theirs) silently drops the other side's changes. Instead: verify the conflict resolution before pushing.
- `merge_gate.msg` (skill): the merge is paused while recent work remains unverified. Why: Merging now could ship unfinished work. Instead: verify the agreed result before merging.
- `task_guard.idle` (essential, `guards.taskGuard`): ... open tasks have no agent working on them. Why: Work that could run in parallel is sitting idle. Instead: assign the pending tasks to agents.
- `task_guard.generic` (skill): open tasks remain unfinished. Why: Open tasks should not be left behind when the session stops. Instead: finish the pending tasks before stopping.
- `task_window.format` (skill, `guards.taskWindow`): task subject "..." is not `T-<n> [P<0-3>] title` (max ... characters). Instead: give the task a subject of the form `T-<n> [P<0-3>] title` (TaskCreate or TaskUpdate subject).
- `task_window.dup` (skill, `guards.taskWindow`): T-... is already "...". Instead: use a free T-<n> number, or update the task that already has this one.
- `task_window.full` (skill, `guards.taskWindow`): saved to backlog as T-... (... in backlog); active window .../.... This create still goes through: the task may stay visible in the list, and needs no second create. Instead: T-... is saved. Do not retry it.
- `task_window.existing` (skill, `guards.taskWindow`): T-... already has a saved native task record. Instead: Run ... to recover the existing task.
- `task_window.existing_waiting` (skill, `guards.taskWindow`): T-... waits in the backlog with its full record. Instead: go on with the open tasks: T-... comes back by itself when a slot is free.
- `task_window.live_as` (skill, `guards.taskWindow`): T-... is live as T-.... Instead: update T-... (taskId=...) instead of creating T-....
- `task_window.ranked` (skill, `guards.taskWindow`): T-... is active; ... task(s) saved in backlog after priority ranking. Instead: Work the active tasks in priority order.
- `task_window.projection_failed` (skill, `guards.taskWindow`): Task store saved; native window update is pending. Instead: Run ... to retry the native window update.
- `task_window.moved` (skill, `guards.taskWindow`): the window is full: ... left the list and waits in the saved backlog.... Instead: do not update that id; the task comes back by itself when a slot is free.
- `task_window.projection_foreign` (skill, `guards.taskWindow`): the task list belongs to another project store or session: it is left as it is, your tasks are saved. Instead: go on working and keep the T-∞ Backlog line yourself; leave tasks you did not make.
- `task_window.store_apart` (skill, `guards.taskWindow`): an older task store of this session is too big to merge; ... open task(s) stay there. Instead: read ... and create the tasks you still need.
- `task_window.store_unreadable` (skill, `guards.taskWindow`): an older task store of this session cannot be read; its tasks are not in the list. Instead: look at ...; it is merged once it can be read.
- `task_window.kept` (skill, `guards.taskWindow`): the full record of T-... is in an older archive. Instead: read ... and use its description for the task.
- `task_window.order` (skill, `guards.taskWindow`): T-... [P...] in the backlog outranks T-... [P...]. Instead: The higher-priority task enters the window automatically.
- `task_window.owner` (skill, `guards.taskWindow`): task ... goes in progress with no owner. Instead: TaskUpdate taskId=... status=in_progress owner="..."
- `task_window.blocked` (skill, `guards.taskWindow`): ... blocked tasks are already visible: T-... is saved as blocked and remains visible to preserve its full record. Instead: Saved as blocked; nothing more to do.
- `task_window.save_failed` (skill, `guards.taskWindow`): T-... could not be saved to the backlog store. Instead: keep task ... live and do not delete it; retry the blocked update later.
- `task_window.drift` (skill, `guards.taskWindow`): resumed list: ... saved window task(s) not loaded yet (...). Instead: TaskCreate subject="..."... (load the saved window first; length is fine for a saved title).
- `task_window.import` (skill, `guards.taskWindow`): resumed list not imported from .... Instead: TaskCreate its window tasks yourself, or run ... if loaded
- `task_window.backlog_dup` (skill, `guards.taskWindow`): a backlog line already exists (task ...). Instead: TaskUpdate taskId=... with the new backlog subject.
- `task_window.backlog_kept` (skill, `guards.taskWindow`): the backlog line is already in the list and current (task ...). Instead: go on without it: it is rewritten for you after each task call.
- `task_window.backlog_unsaved` (skill, `guards.taskWindow`): T-... could not be saved to the backlog store (the write failed; window .../...). Instead: keep T-... in your own notes and create it again when a window slot frees.
- `task_window.save_failed_window` (skill, `guards.taskWindow`): T-... was not saved to the task store (the write failed; window .../...); the create goes through unsaved. Instead: run from a git checkout so the store can be written.
- `ctxbudget.refresh` (skill): context is ~...% and the saved handover is behind the work. Instead: update the handover with what changed since it was saved ... min ago: the next context goes on from it (a session is never compacted).
- `tasklist_guard.reset` (skill): the task list was lost during session restore. Why: The old tasks are gone, not finished. Instead: restore the open tasks, then stop again.
- `tasklist_guard.no_tasks` (essential, `guards.tasklistGuard`): ... files changed but no tasks tracked. Why: Work this size needs a task list and a progress file.
- `tasklist_guard.stalled` (skill): ... tasks are marked in progress with no active agent. Why: They are stalled, not running in parallel. Instead: assign an agent to each stalled task.
- `tasklist_guard.progress` (skill): ... files changed but progress is missing or stale. Why: The progress file must record what was done. Instead: update ..., then stop again.
- `tasklist_guard.reduced` (skill): ... files changed but no work tracked. Why: Untracked work gets lost. Instead: list the open tasks and their status in your reply, priority first.
- `tasklist_guard.resume` (skill): the resumed handover is not verified. Instead: run git status, then add the line `resume-verified: <time> -- <summary>` to ...
- `task_tracker.full` (skill, `context.taskTracker`): requests need tracking before work starts.
- `task_tracker.short` (skill, `context.taskTracker`): capture every request as a priority-sorted task; keep statuses current; delegate heavy work; drop nothing.
- `task_tracker.primary` (skill): workspace-sized work needs a child workspace. Instead: assign the feature, fix or deploy to a child workspace.
- `uncommitted.msg` (skill): this edit is paused: ... lines are uncommitted (limit ...). Why: Big unsaved changes are hard to review. Instead: Commit YOUR changes (git add <the files you edited>, then git commit), then continue editing.

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
