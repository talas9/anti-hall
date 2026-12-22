# anti-hall documentation

The start page: every doc, grouped, one line each. New here? Read the
[`GUIDE.md`](./GUIDE.md) sections you need; [`KB.md`](./KB.md) is the canonical,
maintained knowledge base (ground truth, staleness ledger, topic map).

## Docs site

The pages of the published docs site, https://talas9.github.io/anti-hall/ (built with MkDocs from this folder; the settings
reference and the changelog pages are generated at build time by `tools/site_gen.py`).

| Page | What it covers |
|---|---|
| [`index.md`](./index.md) | Docs site home: what anti-hall is, install, what you'll notice in your first session. |
| [`start/install.md`](./start/install.md) | Install for Claude Code and Codex, keep `.anti-hall/` out of git, check it works. |
| [`start/update.md`](./start/update.md) | Update on Claude Code and Codex. |
| [`start/uninstall.md`](./start/uninstall.md) | Remove the plugin, the statusline and the optional companions. |
| [`features/guards.md`](./features/guards.md) | Each guard, its message, its setting, skipping one, and what guards do not do. |
| [`features/tasks.md`](./features/tasks.md) | Task tracking: task-guard, tasklist-guard, the progress file and the fix ledger. |
| [`features/handovers.md`](./features/handovers.md) | Automatic and manual handovers, resuming, keeping context small. |
| [`features/skills.md`](./features/skills.md) | Every skill, when to use it, and the Codex skill names. |
| [`features/statusline.md`](./features/statusline.md) | The optional two-line statusline: install, consolidate, remove. |
| [`features/devswarm.md`](./features/devswarm.md) | The optional DevSwarm integration and its companions. |
| [`how-it-works/index.md`](./how-it-works/index.md) | How it works: the Rust engine as the core component and the temporary Node fallback. |
| [`settings/index.md`](./settings/index.md) | Changing settings: the skill, `/config`, the CLI, precedence, safety settings. |
| [`troubleshooting.md`](./troubleshooting.md) | The doctor, common problems, what the messages mean, turning a check off. |
| [`contributing.md`](./contributing.md) | Contributing links and how to build the docs site. |
| [`background.md`](./background.md) | Introduces the research notes (KB-*) shown under Background on the site. |

## Getting started

| Doc | What it covers |
|---|---|
| [`GUIDE.md` install](./GUIDE.md#install-verify-and-uninstall) | Install for Claude Code and Codex, the `.anti-hall/` git-ignore line, how to check it worked, and uninstall (including companions). |
| [`GUIDE.md` requirements](./GUIDE.md#requirements) | What the plugin needs, and what `/config` needs. |
| [`GUIDE.md` capabilities](./GUIDE.md#capabilities-at-a-glance) | What each area of the plugin does, in one table. |
| [Skills](#skills) | Every `/anti-hall:<name>` skill, one line each. |
| [`GUIDE.md` troubleshooting](./GUIDE.md#troubleshooting--faq) | Hooks not firing, a guard blocking something legitimate, statusline, updates. |

## Guards and settings

| Doc | What it covers |
|---|---|
| [`GUIDE.md` what it blocks](./GUIDE.md#what-it-blocks-and-how-to-turn-it-off) | The main guards, what each stops, and the setting and skip name that turns it off. |
| [`GUIDE.md` settings](./GUIDE.md#settings-anti-hallsettings) | `/anti-hall:settings`, `/config`, and every setting key with its default. |
| [`GUIDE.md` statusline](./GUIDE.md#statusline-retired-cleanup) | The statusline is retired; how to clean up an older anti-hall `statusLine` install. |

## Jev and DevSwarm (both optional)

| Doc | What it covers |
|---|---|
| [`KB-jev-classifier.md`](./KB-jev-classifier.md) | Jev (TypeSafe System One) opt-in classifier: [Enable Jev](./KB-jev-classifier.md#enable-jev) (full text and the measured result), every wired integration, metrics, cost and budget watch. |
| [`ROADMAP.md`](./ROADMAP.md) | The ordered plan: engine back online, hardening, Node removal, features, 1.0, with each release's exit gate and the interrupt policy. |
| [`AH-ENGINE.md`](./AH-ENGINE.md) | The core ah-engine: a small Rust program that answers hook calls without starting Node per call. Install (pinned sha256), go-live and rollback, config failover and self-heal, telemetry, what still runs on Node, pre-release measurements. |
| [`DEVELOPMENT.md`](./DEVELOPMENT.md) | Developer guide: prerequisites, building the plugin and the Rust engine, every test suite, local install, debugging, the porting workflow, branches and releases. Every command in it is run by `ah-engine/scripts/doc-check.sh`. |
| [`HOOK-LATENCY.md`](./HOOK-LATENCY.md) | Measured hook latency: wall p50/p95 and CPU per hook, and the per-tool-call total for each event. |
| [`KB-devswarm-hivecontrol.md`](./KB-devswarm-hivecontrol.md) | DevSwarm & the `hivecontrol` CLI — multi-workspace orchestration. |
| [`KB-devswarm-app-db.md`](./KB-devswarm-app-db.md) | The DevSwarm desktop app's database: what anti-hall reads (read-only), field evidence, sync, screenshot sync, 2.5.3 notes. |
| [`KB-agent-messaging-comparison.md`](./KB-agent-messaging-comparison.md) | Agent messaging compared: anti-hall mesh vs DevSwarm native vs Orca, and what it means for the harness adapter. |
| [`KB-orca-releases.md`](./KB-orca-releases.md) | Orca desktop releases 1.4.281-1.4.291 compared with anti-hall: conflicts (where ah and Orca fight), fight-removing improvements, archive/lineage/identity answers. |

## Project

| Doc | What it covers |
|---|---|
| [`../README.md`](../README.md) | The short landing page: what it does, install, Jev, data. |
| [`../PRIVACY.md`](../PRIVACY.md) | Everything that leaves your machine, and how to turn it off. |
| [`../CHANGELOG.md`](../CHANGELOG.md) | Release notes: what is new in each version. |
| [`../CONTRIBUTING.md`](../CONTRIBUTING.md) | Project layout, running the tests, adding a guard. |
| [`../SECURITY.md`](../SECURITY.md) | Report a vulnerability privately, not in a public issue. |
| [`../CODE_OF_CONDUCT.md`](../CODE_OF_CONDUCT.md) | Expected behaviour and how to report a conduct problem. |
| [`../SUPPORT.md`](../SUPPORT.md) | Where to ask a question, report a bug or get help. |
| [`../RELEASING.md`](../RELEASING.md) | The release checklist and the `dev` → `main` branch flow. |
| [`REPO-PIPELINES.md`](./REPO-PIPELINES.md) | Every GitHub workflow, its trigger and whether it gates, plus the repository's policy files and security settings. |
| [`specs/2026-08-02-devswarm-parent-decide-gate.md`](./specs/2026-08-02-devswarm-parent-decide-gate.md) | Design spec of the DevSwarm parent decide-and-reply gate (kept outside the plugin folder). |
| [`CONTRACT-1.0.md`](./CONTRACT-1.0.md) | What semver freezes at 1.0: settings keys, CLI verbs, hooks, state paths, Codex parity. |
| [`../AGENTS.md`](../AGENTS.md) | The protocol for Codex and cross-tool agents. |
| [`../plugins/anti-hall/README.md`](../plugins/anti-hall/README.md) | The plugin directory page (ships inside the plugin). |
| [`../plugins/anti-hall/codex/README.md`](../plugins/anti-hall/codex/README.md) | The Codex port: hook parity, install, skills. |
| [Open an issue](https://github.com/talas9/anti-hall/issues/new/choose) | Bug report, false positive, or feature request. |

## Guides

| Doc | What it covers |
|---|---|
| [`KB.md`](./KB.md) | Canonical knowledge-base index: current-plugin ground truth, topic → doc map, staleness ledger. Read this first. |
| [`GUIDE.md`](./GUIDE.md) | Extended guide: hook reference, skills reference, statusline/config/troubleshooting, contributing. |
| [`BENCHMARK-METHOD.md`](./BENCHMARK-METHOD.md) | Pre-registered with/without benchmark protocol: hypotheses, metrics, analysis, decision rule; suite in `evals/anti-hall/`. |
| [`EFFECTIVENESS-AUDIT-2026-10.md`](./EFFECTIVENESS-AUDIT-2026-10.md) | Effectiveness audit, Oct 2026: Node vs engine findings and the baseline. |
| [`E2E-TESTING.md`](./E2E-TESTING.md) | How hooks are verified now (cargo check, build, deploy, live check); per-event I/O contract. |
| [`TASK-WORK.md`](./TASK-WORK.md) | Task discipline design (`TaskCreate`/`TaskUpdate` vs legacy `TodoWrite`); basis for tasklist-guard. |
| [`TASKLIST-GUARD.md`](./TASKLIST-GUARD.md) | Usage guide for the `tasklist-guard` Stop hook: progress/history file convention, env knobs, escape hatch. |

## Skills

Invoke any of these as `/anti-hall:<name>`. Full descriptions (arguments, env vars, version history):
[`GUIDE.md`](./GUIDE.md#skills-reference-detailed). Codex mirrors live under `plugins/anti-hall/codex/skills/anti-hall-*`.

| Skill | Use it when | One line |
|---|---|---|
| `root-cause` | any bug, crash, flaky test | evidence → hypothesis → instrument → prove root cause → fix → verify |
| `orchestration` | heavy/parallel/long work | non-blocking coordinator; fan out to subagents, verify delegated work against ground truth |
| `deadly-loop` | before merging anything risky | parallel Reviewer + Auditor + Critic debate + fix-waves until convergence |
| `deadly-loop-multi` | deeper review | double/triple/quadruple deadly-loop pass |
| `ship-it` | any change, small fix to multi-phase feature | plan-in-plan-mode → deadly-loop harden → build → verify each phase |
| `install-statusline` | "install the statusline" | retired no-op; use uninstall-statusline to clean up older installs |
| `doctor` | "is anti-hall working?" | live self-tests on every guard; `--repair` for safe auto-fixes |
| `system-briefing` | "brief me on anti-hall", "what does X mean" | operator guide (terms, rules, verbs, settings) + live inventory of every hook/skill shipped |
| `update` | "update anti-hall" | pulls latest, shows changelog delta, prompts `/reload-plugins` (restart only if a hook or skill path still shows the old version) |
| `activate` | first-time setup | one-shot idempotent setup of model-routing state and sentinel; statusline install is retired |
| `simplify` | "simplify this" / "deslop" | behavior-preserving simplification with a measured `net: -N lines` score |
| `debt` | tracking deliberate shortcuts | register + audit `// anti-hall: <ceiling>,<when>` debt markers for rot risk |
| `devswarm` | tuning/recovering the DevSwarm mesh | explains + activates + tunes the optional DevSwarm integration |
| `handover` | end of session / before `/clear` | writes a lossless session handover for a cold-start resume |
| `defects` | "file an anti-hall bug" | file/list/show/rule on anti-hall's own defect reports |
| `jev` | "activate jev" | asks for your Vercel AI Gateway or TypeSafe key, installs it, enables and tests it |
| `settings` | "anti-hall settings", "set auto-handover to 80%" | show or change any setting; one unified `~/.anti-hall/settings.json`, browsable via `show`/`get`/`set`/`reset` |
| `engine-agents` | spawning, messaging or stopping agents, keeping the task list, or delegating work and a delegation, task or mo | Subagent, task-list, delegation and routing guards (generated from the engine registry) |
| `engine-workspace` | working in or with DevSwarm workspaces and a DevSwarm gate, role directive or wake guard applies | The DevSwarm role, gate and wake guards (generated from the engine registry) |
| `engine-workspace-supervisor` | tuning or checking the DevSwarm supervisor sweep (auto-archive, pokes, app sync, retention, reconcile, housekeeping) | The supervisor sweep switches (generated from the engine registry) |
| `engine-doctor` | checking whether anti-hall works, repairing it, migrating its state, or scanning what it can do on this machin | Health check, repair, migrations and capability scans (generated from the engine registry) |
| `engine-github` | committing, pushing, merging or releasing and a git or merge guard applies | Git, merge and release guards (generated from the engine registry) |
| `engine-guards` | an anti-hall guard blocked, warned or injected something, or you need to know which guard covers a rule | What the automatic guards check and how to read a block (generated from the engine registry) |
| `engine-handovers` | writing or resuming a handover, or compacting context, and a handover or compaction guard applies | Handover, resume and compaction guards (generated from the engine registry) |
| `engine-mesh` | you need to read workspace messages, unread counts or the per-project mailbox through the engine | Read the DevSwarm message store and per-project mailboxes (generated from the engine registry) |
| `engine-resources` | you need the engine daemon status, metrics, impact, telemetry, a backup or restore, a scheduled job, or contex | Daemon status, metrics, backups, schedules and limits (generated from the engine registry) |
| `engine-processes` | a warning names an orphaned process, a stuck agent, heavy CPU or memory use or low disk space, or you need to tune or switch off the process, resource or disk watch | Leftover processes, runaway CPU or memory and low disk space (generated from the engine registry) |
| `engine-settings` | changing or reading an anti-hall setting or switch, looking up an engine reference, or configuring the Jev cla | Settings switches, the generated reference and the Jev classifier (generated from the engine registry) |
| `engine` | you need to know what the anti-hall engine can do, which engine verbs your session may run, or which engine sk | start here: the role-gated engine verbs and the area skills (generated from the engine registry) |

## Knowledge base (KB-*)

| Doc | Topic |
|---|---|
| [`KB-claude-codex.md`](./KB-claude-codex.md) | Backbone synthesis — hooks, plugins, prompting, Codex, orchestration, anti-hallucination evidence. |
| [`KB-claude-code-hooks.md`](./KB-claude-code-hooks.md) | Claude Code's hook system reference. |
| [`KB-claude-code-harness-features.md`](./KB-claude-code-harness-features.md) | Full harness feature surface vs what anti-hall actually uses; gap list. |
| [`KB-claude-workflow-orchestration.md`](./KB-claude-workflow-orchestration.md) | When/how to use the `Workflow` tool vs a single/shallow agent. |
| [`KB-claude-monitor-tool.md`](./KB-claude-monitor-tool.md) | The `Monitor` tool for event-driven orchestration. |
| [`KB-codex-platform-hooks-plugins.md`](./KB-codex-platform-hooks-plugins.md) | Codex platform hooks, plugins, skills, customization. |
| [`KB-codex-workflow-orchestration.md`](./KB-codex-workflow-orchestration.md) | Codex workflow orchestration, subagents, Workflow/swarm equivalents. |
| [`KB-codex-vs-opus-coding.md`](./KB-codex-vs-opus-coding.md) | Codex (GPT-5.x) vs Claude Opus for coding — division of labor. |
| [`KB-omc.md`](./KB-omc.md) | oh-my-claudecode (OMC) — Claude-side orchestration layer. |
| [`KB-omx.md`](./KB-omx.md) | oh-my-codex (OMX) — Codex-side orchestration layer. |
| [`KB-cmux.md`](./KB-cmux.md) | cmux — terminal workspace for AI coding agents. |
| [`KB-fable-5.md`](./KB-fable-5.md) | Claude Fable 5 model reference. |
| [`KB-sonnet-5.md`](./KB-sonnet-5.md) | Claude Sonnet 5 + model routing, Claude and Codex tables. |
| [`KB-gpt-5.6.md`](./KB-gpt-5.6.md) | GPT-5.6 (Sol/Terra/Luna) model reference. |
| [`KB-model-modes.md`](./KB-model-modes.md) | Model operating modes — effort levels, Plan Mode, Workflow/ultracode, Codex reasoning tiers. |
| [`KB-token-usage-models.md`](./KB-token-usage-models.md) | Token usage & cost mechanics across effort tiers, Claude + Codex. |
| [`KB-goal-setting.md`](./KB-goal-setting.md) | Goal setting theory + AI-agent goal misspecification as a reward-hacking cause. |
| [`KB-false-completion.md`](./KB-false-completion.md) | False task completion — reward hacking, claimed-vs-verified gaps, mitigations. |
| [`KB-overengineering.md`](./KB-overengineering.md) | Overengineering causes and measurement; anti-hall's scope-fidelity implications. |
| [`KB-session-handover.md`](./KB-session-handover.md) | AI-agent session handover design; backs the `handover` skill. |
| [`KB-handover-research.md`](./KB-handover-research.md) | 2026-09-24 sourced handover research: compaction loss, context rot, trigger points, Claude Code + Codex compaction/hook facts, receiver read-back; the gap review behind the 0.108 handover changes. |
| [`CONTEXT-PRESERVATION-KB.md`](./CONTEXT-PRESERVATION-KB.md) | Slowing main-agent context growth — caching, sub-agent isolation, compaction, JIT retrieval. |
| [`CODEX-KB-MIGRATION-MAP.md`](./CODEX-KB-MIGRATION-MAP.md) | Cross-reference between Claude-side and Codex-side KB docs. |
| [`KB-account-hotswap-gates.md`](./KB-account-hotswap-gates.md) | Account hot-swap gate assessment: ToS compliance, OS Keychain safety, and live session boundaries (#268). |

## Reference / design

| Doc | What it covers |
|---|---|
| [`opus-4-8-features.md`](./opus-4-8-features.md) | Claude Opus 4.8 feature reference (context window, effort, thinking, pricing). |
| [`opus-4-8-swarm.md`](./opus-4-8-swarm.md) | Multi-agent orchestration on Opus 4.8 — Dynamic Workflows, Managed Agents. |
| [`gsd-distilled.md`](./gsd-distilled.md) | GSD phase model, distilled; the phase loop `ship-it` borrows from. |
| [`superpowers-planning.md`](./superpowers-planning.md) | Distillation of the superpowers skill set; Iron-Law + rationalization-table pattern. |
| [`keynote-prompting-claude.md`](./keynote-prompting-claude.md) | Distilled notes from two Anthropic prompting talks. |
| [`keynote-transcript.md`](./keynote-transcript.md) | Reconstructed transcript of the Prompting 101 talk. |

## Archive / history

Frozen, dated records — never edited to match current code. Several are internal
session artifacts (dated design plans, audits) kept for provenance only; read
[`KB.md` §5](./KB.md#5-history--historical-artifacts) for context on each.
Historical working documents live in [`archive/`](./archive/README.md); they may be out of date.

| Doc | What it is |
|---|---|
| [`archive/README.md`](./archive/README.md) | The archive folder: what it holds and why it may be out of date. |
| [`archive/AUDIT-REPORT.md`](./archive/AUDIT-REPORT.md) | 4-auditor review, `v0.7.0`-era. Superseded; findings applied. |
| [`archive/AUDIT-REPORT-2.md`](./archive/AUDIT-REPORT-2.md) | Double deadly-loop final gate, `v0.11.1 → v0.11.2`. Superseded; findings applied. |
| [`archive/PLUGIN-REVIEW.md`](./archive/PLUGIN-REVIEW.md) | KB-driven plugin audit that prescribed the cadence redesign. Superseded; shipped. |
| [`archive/ULTRAPLAN.md`](./archive/ULTRAPLAN.md) | Single consolidated reconciliation plan, `v0.3.0`-era. Superseded; executed. |
| [`archive/2026-06-06-context-opt-test-design.md`](./archive/2026-06-06-context-opt-test-design.md) | Dated context-optimization test-harness design. |
| [`archive/2026-06-10-v0.32.0-fable5-model-routing-plan.md`](./archive/2026-06-10-v0.32.0-fable5-model-routing-plan.md) | Dated v0.32.0 design plan (Fable 5 support, model-routing guard). |
| [`archive/superpowers/specs/2026-07-05-devswarm-orchestration-design.md`](./archive/superpowers/specs/2026-07-05-devswarm-orchestration-design.md) | Approved design — DevSwarm-aware workspace-tier orchestration. |
| [`archive/superpowers/plans/2026-07-06-devswarm-orchestration.md`](./archive/superpowers/plans/2026-07-06-devswarm-orchestration.md) | Implementation plan for the design above. |
| [`archive/superpowers/specs/2026-07-08-devswarm-liveness-supervisor-design.md`](./archive/superpowers/specs/2026-07-08-devswarm-liveness-supervisor-design.md) | Design — DevSwarm liveness supervisor (wedged-session recovery). |
| [`archive/superpowers/plans/2026-07-08-devswarm-liveness-supervisor.md`](./archive/superpowers/plans/2026-07-08-devswarm-liveness-supervisor.md) | Implementation plan for the liveness supervisor. |
| [`archive/superpowers/specs/2026-08-01-harness-feature-adoption.md`](./archive/superpowers/specs/2026-08-01-harness-feature-adoption.md) | Harness-feature adoption plan derived from `KB-claude-code-harness-features.md`. |
| [`archive/devswarm-layered-recovery-history.md`](./archive/devswarm-layered-recovery-history.md) | DevSwarm layered-recovery version history (v0.54–v0.107), moved out of GUIDE in v0.108.0. |

MIT © Mohammed Talas.
