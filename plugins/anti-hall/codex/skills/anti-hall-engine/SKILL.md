---
name: anti-hall-engine
description: "Use when you need to know what the anti-hall engine can do, which engine verbs your session may run, or which engine skill covers a feature area. Start here, then open the area's skill."
---

# anti-hall engine

The anti-hall engine (`ah-engine`) runs the guards and the state behind anti-hall. Verbs are role-gated: ask which role you are first.

## Feature areas

Open an area as `$anti-hall-<skill>`.

- Agents `engine-agents`: Subagent, delegation and routing guards.
- Questions, advisor and AFK `engine-ask-afk`: Questions to the owner, the advisor, AFK mode.
- Claims and notices `engine-claims`: API, claim, Stop and plan checks, notices.
- DevSwarm `engine-devswarm`: The DevSwarm role, gate and wake guards.
- DevSwarm supervisor `engine-devswarm-supervisor`: Supervisor sweep: auto-archive, pokes, app sync, retention, reconcile, housekeeping.
- Doctor and repair `engine-doctor`: Health check, repair, migrations, capability scans.
- Git and GitHub `engine-github`: Git, merge and release guards.
- Guards `engine-guards`: What the guards check and how to read a block.
- Handovers and compaction `engine-handovers`: Handover, resume and compaction guards.
- Mesh `engine-mesh`: Read the DevSwarm message store and mailboxes.
- Process, resource and disk watch `engine-processes`: Leftover processes, runaway CPU or memory, low disk.
- Reply length `engine-replies`: The final-reply length guard and its limits.
- Resources and state `engine-resources`: Daemon status, metrics, backups, schedules and limits.
- Rules `engine-rules`: Every other engine rule: what, why, instead.
- Git and task rules `engine-rules-git-tasks`: Rules on git, merges, tasks and handovers: what, why, instead.
- Settings and Jev `engine-settings`: Settings switches, the generated reference, the Jev classifier.
- Tasks and dispatch `engine-tasks`: Task-list, lifecycle and dispatch guards.

## Roles

- `main`: the main session (Primary / coordinator): owns the repo, the settings and the other agents
- `codex`: a Codex top-level session: the main seat on that platform
- `workspace`: a DevSwarm workspace child: works on its own task and reports through the mesh
- `subagent`: a subagent or background task: does one assigned job and reports back

Your role is in the note injected at session start. A role marked `*` in a Roles cell may only name its own workspace; owner args need the main session (or the Codex main seat).

Details: the area skills above; the full reference is `ah-engine docs`.

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
