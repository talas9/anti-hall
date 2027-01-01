# anti-hall

> A Claude Code plugin that enforces verify-first discipline and ships the workflow
> skills that go with it.

It fights four failure modes common to coding assistants:

1. **Eagerness** — answering or acting before investigating.
2. **Hallucination** — stating unverified facts (file contents, API behavior, values) as truth.
3. **Fix-before-diagnosis** — proposing fixes before proving the root cause.
4. **Fake completion** — claiming work is done, fixed, or passing without running the check.

What it ships: always-on hooks run by the Rust engine (mechanical guards such as `git-guard`, `api-guard`,
`command-guard`, `edit-guard`, `swarm-guard`, `task-guard`), the verify-first protocol at session and subagent start,
skills you call as `/anti-hall:<name>` (`root-cause`, `deadly-loop`, `ship-it`, `doctor`,
`handover`, `clear`, `settings`, `afk`, `tasks-reconcile`, `uninstall`, the `engine` guide, and more), legacy statusline cleanup, and optional DevSwarm and
Jev integrations.

Use explicit model and effort for supervised worker starts when the provider accepts launch flags. Pick the model in the provider's configuration for providers such as zcode. The guard recommends small models for lookup, middle-sized models for implementation and investigation, and the largest tier for review. Primary, lead and orchestrator roles, terminal reuse, task follow-ups and dispatch retries are exempt from sizing. An identical sizing retry within ten minutes passes once and is logged.

## Quickstart

```bash
/plugin marketplace add talas9/anti-hall
/plugin install anti-hall@anti-hall
```

The hooks apply globally once enabled. To try it without installing:
`claude --plugin-dir /path/to/anti-hall`. The old anti-hall statusline installer is retired; use uninstall-statusline only to clean up older installs.

**No Node.js needed.** Every hook runs the `ah-hook` client and the `ah-engine` binary (macOS on Apple silicon; Linux, Apple Intel and native Windows are coming soon). If the engine
is missing or cannot answer, hooks let the call through and print one notice per session.

### Enable Jev

<!-- jev-recommend:start -->
> **Recommended: enable Jev, the optional classifier, for more accurate guards.**
>
> It gives guards such as the speculation check a model's second opinion on top of pattern matching, and it can only add blocks, never remove one. **Costs:** optional and off by default; needs your own Vercel AI Gateway or TypeSafe API key; sends the text a guard judges to the provider you choose; uses provider credits. Details: [PRIVACY.md](https://github.com/talas9/anti-hall/blob/main/PRIVACY.md).
>
> Enable: say "activate jev" (runs the `jev` skill). The full text and the measured result are in the Jev page of the documentation (below).
<!-- jev-recommend:end -->

## How the hooks run

`hooks/hooks.json` holds one thin trigger per event: it runs the installed thin client `~/.anti-hall/ah-engine/bin/ah-hook <Event>`,
a small Rust binary that hands the event to the `ah-engine` binary. Both are downloaded from the GitHub Release and installed
only if their sha256 equals the one pinned in `ah-engine.lock`; the plugin's one shell file, `hooks/install.sh`, does that on first
install. No Node and no other script runs on a hook path. If the engine is missing, broken or unreachable, hooks let the call
through and print one notice per session. Commands call the engine directly: `ah-engine <verb>`. Its rules,
settings and texts are plain files in `engine/`, hot-reloaded with fallbacks (edited, last-known-good, pristine). macOS on
Apple silicon; Linux, Apple Intel and native Windows are coming soon. Details:
[AH-ENGINE.md](https://github.com/talas9/anti-hall/blob/main/docs/AH-ENGINE.md).

## Binary download and verification

The `ah-engine` binary is fetched once from this repository's GitHub Releases (tag `ah-engine-v*`, HTTPS) and installed only if its sha256 equals the one in `ah-engine.lock`; on a failure or a mismatch nothing is installed and hooks let calls through with one notice per session. Releases carry build-provenance attestations and are immutable. Opt out with `AH_ENGINE_BOOTSTRAP=0`. Full detail, including building from source: [How it works](https://github.com/talas9/anti-hall/blob/main/docs/how-it-works/index.md#binary-download-and-verification).

## Network and data

No analytics and nothing is reported to anyone; the `ah-engine` keeps local-only usage counters (identifiers only, never content; `telemetry.enabled`). Full detail: [PRIVACY.md](https://github.com/talas9/anti-hall/blob/main/PRIVACY.md).

| Feature | Default | Sends to | What |
|---|---|---|---|
| Update check | On | github.com/talas9/anti-hall (`git ls-remote --tags`) | A tag-list request, no project data. Off: `versionAlerts.antiHall` or `ANTIHALL_VERSION_ALERT=off` |
| Engine binary download | Off until you install or opt in; then once per pinned release (needs a release that pins `ah-engine.lock`) | github.com/talas9/anti-hall Releases (HTTPS) | The release archive for your platform; no data about you or your project is sent. Installed only if its sha256 equals the one pinned in the plugin; a mismatch installs nothing. Opt in: `/anti-hall:activate` or `sh hooks/install.sh --download` (explicit), or the setting `engine.bootstrap` = true / `AH_ENGINE_BOOTSTRAP=1` (automatic, on SessionStart). Without the binary the hooks pass through with one notice per session |
| Jev classifier | Off | ai-gateway.vercel.sh or api.typesafe.ai | May include prompts, assistant text, test output, commit text, file paths (4000-8000 chars per call); secrets matching known token shapes are redacted before sending (best-effort). Off: `jev.enabled` or `ANTIHALL_JEV=0` |
| Semantic judge | Off | api.anthropic.com (key, or your `claude` CLI login with `jev.judgeBackend` cli) | Last assistant message (up to 8000 chars), latest prompt (up to 2000) and newest tool output (about 6000); known secret shapes redacted (best-effort). Off by default; enabled by the `jev.semanticJudge` setting or `ANTIHALL_SEMANTIC_JUDGE=1` |
| Mesh message triage | Off (needs Jev) | Jev, then api.anthropic.com if an Anthropic key is available | DevSwarm message text |

Everything else (logs, handovers, defect reports) stays in `~/.anti-hall/` and `<repo>/.anti-hall/`. `gh`, `codex` and `hivecontrol` run under your own accounts; the plugin does not spawn `gh` or `codex`.

## What it runs, sends and fetches

| | What happens |
|---|---|
| **Runs** | Hooks run on Claude Code tool events (one thin trigger per event: the `ah-hook` client, a small Rust binary). They read the event, decide, and print a verdict or a note. No hook sends project content anywhere. |
| **Fetches** | The `ah-engine` binary is downloaded once at install, only from this repository's GitHub releases. Its SHA-256 is pinned in `ah-engine.lock` and verified before the binary runs; a mismatch means it is not installed, and hooks let every call through with one notice per session. The only other request is the optional update check (a GitHub tag-list request, no project data). |
| **Sends** | Only if you turn on Jev (opt-in, off by default): review questions go to the one vendor whose API key you entered in the plugin options, and to no other. Nothing else is sent. No analytics, no telemetry upload; usage counters stay on your machine. |

Details and every setting: [PRIVACY.md](https://github.com/talas9/anti-hall/blob/main/PRIVACY.md).

## Agents

Subagents shipped with the plugin (Codex uses the same `AH-<name>` names, see the Codex README):

| Agent | Model | Use for |
|---|---|---|
| `anti-hall:AH-reviewer` | opus | read-only correctness review of a diff or PR |
| `anti-hall:AH-critic` | opus | read-only challenge of a design and its assumptions |
| `anti-hall:AH-auditor` | opus | read-only audit against acceptance criteria and evidence |
| `anti-hall:AH-worker` | sonnet | one bounded implementation task, commit per item |
| `anti-hall:AH-mechanic` | haiku | mechanical, well-specified edits only |
| `anti-hall:AH-pr-babysitter` | sonnet | shepherd one PR to merge: checks, branch update, merge on green plus a GO review |
| `anti-hall:AH-investigator` | opus | read-only root cause of a bug, failing test or anomaly: a proven cause or the missing evidence |
| `anti-hall:AH-deployer` | opus | run a deploy or release only when the brief names it, via the project's own runbook, with drift and post-deploy checks |
| `anti-hall:AH-reader` | haiku | read files, search, or read long output and answer in at most 10 lines with file:line |
| `anti-hall:AH-verifier` | haiku | run one authoritative check and report raw counts and key output verbatim |
| `anti-hall:AH-shipper` | haiku | push committed work and open or update one PR; never merges or force pushes |

## Documentation

Everything else (every guard and setting, all skills, legacy statusline cleanup, troubleshooting, the
Codex port, contributing) starts at the
[documentation start page](https://github.com/talas9/anti-hall/blob/main/docs/README.md).
This README uses absolute GitHub URLs because it ships inside the plugin cache, where
`../../docs/` does not exist.

## Links

- [Documentation](https://github.com/talas9/anti-hall/blob/main/docs/README.md)
- [Docs site](https://talas9.github.io/anti-hall/)
- [Support](https://github.com/talas9/anti-hall/issues)
- [Privacy](https://github.com/talas9/anti-hall/blob/main/PRIVACY.md)

## License

MIT © Mohammed Talas. See [LICENSE](https://github.com/talas9/anti-hall/blob/main/LICENSE).

Quiet scheduled maintenance ticks use `idle_gate.toml` and the existing parent-inbox logic on Claude/OMC and Codex/OMX.
`guards.idleGateMode` defaults to `one_line`; block mode is opt-in and its host call suppression is unproven.
See [Quiet scheduled ticks](https://github.com/talas9/anti-hall/blob/main/docs/AH-ENGINE.md#quiet-scheduled-ticks-709-pr-c) for eligibility and the no-Rust limitations.

Actionable open tasks, unhandled transcript notifications/attachments, corrupt baselines, unknown sibling freshness,
and tick output reporting unread mail keep these turns running normally on both hosts.
