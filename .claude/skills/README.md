# Dev skills

Dev-only skills for working on anti-hall itself; not part of the shipped plugin. They live in
the repo's `.claude/skills/`, outside `plugins/anti-hall/`, so no marketplace install ever
copies them (like devDependencies). Claude Code loads them here. Codex uses the same engine-lane and engine-debug
sources through repository-local links in `.agents/skills/`. OMC and OMX use the
same commands and proof requirements. See `docs/DEVELOPMENT.md` for the verification tiers.

- `dogfood`: judge every anti-hall signal in a dev session, log misfires, track work on GitHub.
- `gh-work`: issue -> branch -> PR -> merge lifecycle, board fields and bot labels.
- `release`: drive `RELEASING.md` plus the GitHub-side release steps.
- `engine-lane`: run an ah-engine lane (isolation, build queue, gates, goldens, cleanup).
- `engine-debug`: find the cause of an engine problem (CPU, memory, frozen daemon, slow hooks) with evidence, safely.
- `repo-hygiene`: branch/worktree sweep, stale index lock, agnostic scrub, hygiene tests.

## Explicitly authorized board work

When the owner requests board automation, track that work on GitHub (issues + the "anti-hall roadmap" board). A session builds its task
list from the board (Now, then Next by priority), opens and triages an issue before any new
work, picks the next accepted item itself, moves it to In progress, comments approach and
evidence, and closes it through a PR with `Closes #n`. It stops only at owner-only gates
(billing, secrets, destructive actions), commenting on the issue and labelling it
`status:blocked`. Every few hours it re-syncs the board, triages new items and posts a progress
line on each in-progress issue. Details: `gh-work`.

## Model routing

Keep small tasks local where permitted. Bound independent workers and their output.
Use a flagship reviewer for high-risk changes. Respect the available model list and
owner restrictions before using the historical examples below.

| Work | Claude | Codex |
|---|---|---|
| Lookups, labels, settings chores, moderation classify | haiku | gpt-6-luna |
| Engine lanes, workflows, docs, triage briefs, PR summaries, release mechanics | sonnet | gpt-6.2-sol |
| Hard engine debugging, cross-cutting design, root causes where the engine is weaker than Node in replay | opus | gpt-6.2-astra (high reasoning) |

Codex names come from the local `codex` model list (codex-cli 0.171); re-check it when the
generation changes. The repo's own GitHub automation (community, pr-check, roadmap, docs
inspector) routes per job in `.github/moderation/config.json` under `models`, with a Claude alias
and a Copilot CLI model for each job (Copilot itself is off by default, `copilot_fallback`).
