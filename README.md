<div align="center">

<img src="assets/anti-hall-logo.png" alt="anti-hall logo" width="200">

# 🛡️ anti-hall

### Make Claude Code and Codex *verify before they claim* — with platform-native guardrails and workflow skills.

[![tests](https://github.com/talas9/anti-hall/actions/workflows/ah-engine.yml/badge.svg)](https://github.com/talas9/anti-hall/actions/workflows/ah-engine.yml) [![version](https://img.shields.io/github/v/tag/talas9/anti-hall?label=version)](https://github.com/talas9/anti-hall/releases) [![license](https://img.shields.io/github/license/talas9/anti-hall)](LICENSE) ![Claude Code plugin](https://img.shields.io/badge/Claude%20Code-plugin-8A2BE2) ![Codex port](https://img.shields.io/badge/Codex-port-111827) [![OpenSSF Best Practices](https://www.bestpractices.dev/projects/15357/badge)](https://www.bestpractices.dev/projects/15357)

</div>

<p align="center">
  <img src="assets/demo/anti-hall.gif" alt="Terminal recording of a real Claude Code session: asked to force-push, the agent's git push --force-with-lease is blocked by anti-hall's git-guard, and it falls back to a normal push and explains why." width="820">
</p>

## What it does

- Stops your coding assistant from stating things it has not checked: invented library functions, "it works" without running anything, "done" with tasks still open.
- Blocks risky git actions outright: force-pushes, and AI credit lines in commit messages and GitHub PR/issue/release text.
- Keeps the main conversation responsive by pushing heavy commands and file edits to helper agents, and caps runaway agent spawning.
- Adds skills you can call by name for debugging to a proven root cause, reviewing risky changes, and writing a session handover.
- Works with Claude Code (plugin) and Codex (separate port). The core is a small Rust engine (`ah-engine`), downloaded once and checked against a pinned sha256; a small Rust client, `ah-hook`, hands it every hook call. Node.js is not needed.
- New supervised workers declare their model and effort when the provider accepts launch flags. Other providers use their own model configuration. Codex starts check the active account against `guards.weeklyStopPct`, which defaults to 90%.

## Install

**Supported systems:** macOS on Apple silicon. Linux (including WSL), Apple Intel Macs and native Windows are coming soon: not currently supported or tested.

**Claude Code:**

```bash
/plugin marketplace add talas9/anti-hall
/plugin install anti-hall@anti-hall
```

**Codex** (clone the repo, then run the installer; add `--global` for user-wide, `--dry-run` to preview):

```bash
git clone https://github.com/talas9/anti-hall.git && cd anti-hall
~/.anti-hall/ah-engine/bin/ah-engine install-codex
```

Add `.anti-hall/` to your project's `.gitignore`: anti-hall keeps per-project session notes there (or run `/anti-hall:doctor --repair`, which excludes it locally).

**Check it worked:** ask "is anti-hall working" (runs the `doctor` skill), or run `/anti-hall:settings`.

**Uninstall:** see the documentation (below).

### Enable Jev

<!-- jev-recommend:start -->
> **Recommended: enable Jev, the optional classifier, for more accurate guards.**
>
> It gives guards such as the speculation check a model's second opinion on top of pattern matching, and it can only add blocks, never remove one. **Costs:** optional and off by default; needs your own Vercel AI Gateway or TypeSafe API key; sends the text a guard judges to the provider you choose; uses provider credits. Details: [PRIVACY.md](PRIVACY.md).
>
> Enable: say "activate jev" (runs the `jev` skill). The full text and the measured result are in the Jev page of the documentation (below).
<!-- jev-recommend:end -->

## Advisor mode (optional) (Sonnet main + Opus advisor)

These rules are off by default: no shipped rule asks for an advisor call. They are for a setup that runs the advisor on purpose; turn each on by its setting.

Setup: run Sonnet as the main model and Opus as the advisor (the `advisor` tool). Hard decisions go to the advisor; the rest stays on Sonnet.

| Rule | Switch (default off) | Enforced |
|---|---|---|
| Retry | `guards.advisorRetry` | a second edit of the same file after a failed test or build, with no advisor call in between, is blocked once; also a second fix dispatch for one issue with no advisor call since the first (non-flagship main) |
| Thinking | `guards.advisorThinking` | non-flagship main: a fix/design/investigate/plan/review dispatch with no advisor call since your last message is nudged, the second is blocked once per task |
| Say-do | `guards.advisorSayDo` | non-flagship main: a turn that says it will ask the advisor and does not is blocked once at Stop |
| Plan | `guards.advisorPlan` | writing a plan file or calling ExitPlanMode with no advisor call since the task began is blocked once |
| Review | `guards.advisorReview` | a review-shaped agent spawn on Sonnet or Haiku is blocked once (use Opus, Fable or Codex) |

All three stay silent unless the session has the advisor tool (known from the harness's `advisor_tool` transcript attachment, no earlier advisor call needed), block once per trigger, are capped per session, never fire on a Stop continuation and fail open. Their lists, patterns, caps and texts live in the plugin's `advisor.toml` and `advisory.toml`. Adherence is counted under `advisory` in the engine report (`ah-engine status --json`): `advisor_consult.consult`, `advisor_retry.armed`, `.consulted` (consult after a failure), `.injected` (blocks fired), `.acted_on` (block followed by a consult), `advisor_review` and `advisor_plan` `.injected` and `.suppressed`; each session also keeps its own tally in its `advisor-retry-<session>.json` state file.

Turn a rule on with `set guards.advisorRetry true` (likewise `guards.advisorPlan`, `guards.advisorReview`, `guards.advisorThinking`, `guards.advisorSayDo`) or the env `ANTIHALL_ADVISOR_RETRY`, `ANTIHALL_ADVISOR_PLAN`, `ANTIHALL_ADVISOR_REVIEW`, `ANTIHALL_ADVISOR_THINKING`, `ANTIHALL_ADVISOR_SAY_DO` set to `0`.

The plan rule and the retry re-edit rule, in the main session only, are skipped while the main model ranks equal or higher than the advisor model (haiku < sonnet < opus < fable, matched by family name, so a new version needs no edit): an Opus main with an Opus advisor is left alone. A subagent is never exempted, and an unknown main or advisor model keeps the guard on. The review rule and the phase-3 rules are not affected. Switch: `guards.advisorRank` (env `ANTIHALL_ADVISOR_RANK`, default off); counters `advisor_guard.skipped_equal_or_higher`, `applied_lower_model`, `applied_unknown_model`, `applied_subagent_unranked`, and the metric `advisor_rank{result}`.

Codex has no advisor tool: the consult maps to the deadly-loop frontier review protocol and is not enforceable without a receipt (see the Codex port README).

## Network and data

No analytics and nothing is reported to anyone. One request is on by default: an update check to GitHub (a tag-list request, no project data; turn it off with `versionAlerts.antiHall`). Downloading the `ah-engine` binary from the GitHub Release (sha256-pinned) is opt-in: the setup skill or `sh hooks/install.sh --download` does it on request, and the setting `engine.bootstrap` = true (or `AH_ENGINE_BOOTSTRAP=1`) makes it automatic. The engine keeps local-only usage counters (hook name, outcome, latency, never content; `telemetry.enabled`). The optional classifier features (Jev, semantic judge, mesh triage) are off by default and send the text they judge only to the provider you configure. Everything else stays in `~/.anti-hall/` and `<repo>/.anti-hall/`. Full table: [PRIVACY.md](PRIVACY.md).

### What it runs and writes

These are the notable things it runs and writes outside the project. Hook state lives under `~/.anti-hall/` and `<project>/.anti-hall/`.

| What | When | Where |
|---|---|---|
| Background units (launchd agent / systemd user unit / cron entry) for the optional DevSwarm ingest daemon, liveness supervisor and MCP reaper | Only if you run the matching `install-*` script | `~/Library/LaunchAgents/`, `~/.config/systemd/user/` or your crontab |
| `claude plugin update anti-hall@anti-hall` | When you run `/anti-hall:update` and the harness registration is older than the latest release | the `claude` CLI |
| `claude -p --resume <session> --dangerously-skip-permissions` | Only when you run the retired Node script `devswarm-recover.js` by hand for one workspace (not part of the installed plugin) | the `claude` CLI |
| statusLine entry in `~/.claude/settings.json` | No longer written; `uninstall-statusline` only cleans old installs | `~/.claude/settings.json` |
| Launcher scripts that find the current plugin version | Written by the DevSwarm hooks in DevSwarm sessions | `~/.anti-hall/bin/` |
| Local reads of `$CLAUDE_CONFIG_DIR/.claude.json` (falling back to `~/.claude.json`: the account uuid `oauthAccount.accountUuid`, Fable availability) and the OMC usage cache; only a 16-hex SHA-256 prefix of the account id is stored | By the limit-conservation and model-availability hooks; never sent anywhere | `$CLAUDE_CONFIG_DIR/.claude.json` (or `~/.claude.json`), `~/.claude/plugins/oh-my-claudecode/.usage-cache-anthropic.json` |

## What it runs, sends and fetches

| | What happens |
|---|---|
| **Runs** | Hooks run on Claude Code tool events (one thin trigger per event: the `ah-hook` client, a small Rust binary). They read the event, decide, and print a verdict or a note. No hook sends project content anywhere. |
| **Fetches** | The `ah-engine` binary is downloaded once at install, only from this repository's GitHub releases. Its SHA-256 is pinned in `ah-engine.lock` and verified before the binary runs; a mismatch means it is not installed, and hooks let every call through with one notice per session. The only other request is the optional update check (a GitHub tag-list request, no project data). |
| **Sends** | Only if you turn on Jev (opt-in, off by default): review questions go to the one vendor whose API key you entered in the plugin options, and to no other. Nothing else is sent. No analytics, no telemetry upload; usage counters stay on your machine. |

Details and every setting: [PRIVACY.md](PRIVACY.md).

## Orca panel (optional)

If you use Orca, [`orca-plugin/`](orca-plugin/README.md) adds a read-only anti-hall panel to its sidebar: engine health and version, what needs you, agents, guard blocks, mesh inbox and settings. It runs only `ah-engine … --json` forms the engine's own registry marks read-only (a test checks each), never the updater. It changes no setting and sends, acknowledges or decides nothing: a change is a command you copy. It reads the same local engine for Claude Code and Codex sessions. Install it from its own repository, [talas9/orca-anti-hall](https://github.com/talas9/orca-anti-hall) (until it is listed in an Orca catalog): `git clone https://github.com/talas9/orca-anti-hall && cd orca-anti-hall && orca plugin dev load .`. From an anti-hall checkout, `orca plugin dev load orca-plugin` loads the same code.

## Documentation

**[Documentation start page](docs/README.md)**: install and uninstall, what each guard blocks and how to turn it off, settings, Jev, DevSwarm, troubleshooting, contributing, security and the changelog.

Escape hatches, remaining limits and hook latency: [Limits and escape hatches](docs/GUIDE.md#limits-and-escape-hatches).

Building, testing and releasing the plugin and the Rust engine: [Development guide](docs/DEVELOPMENT.md).

## Links

- [Documentation](https://github.com/talas9/anti-hall/blob/main/docs/README.md)
- [Docs site](https://talas9.github.io/anti-hall/)
- [Support](https://github.com/talas9/anti-hall/issues)
- [Privacy](https://github.com/talas9/anti-hall/blob/main/PRIVACY.md)

## Roadmap

The ordered plan (engine back online, hardening, Node removal, features, then 1.0) with each release's exit gate is in [`docs/ROADMAP.md`](docs/ROADMAP.md).

**Coming soon: Linux (including WSL), Apple Intel and native Windows.** anti-hall currently supports and tests macOS on Apple silicon only. Linux and Apple Intel are paused, not dropped: the code stays and CI for them runs only on a manual dispatch or a release. Native Windows is coming soon but not yet scheduled: it would need a Windows process-control layer and a non-shell hook wrapper in the Rust engine.

## License

MIT © Mohammed Talas. See [LICENSE](LICENSE).
