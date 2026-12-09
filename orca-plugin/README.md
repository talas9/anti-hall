# anti-hall for Orca

**What needs you, your agents and the anti-hall engine, in Orca's right sidebar.**

![The anti-hall panel with sample data: a green health pill, the Needs you inbox, agent cards and guard activity](assets/cover.webp)

[anti-hall](https://github.com/talas9/anti-hall) keeps coding agents honest and moving: it guards
risky commands, checks claims and keeps the agents of a session in step. This plugin is a window
onto it, and it is read-only. It shows what the engine on your computer is doing and what is
waiting on you, and it leaves every decision to anti-hall and to you: it changes no anti-hall
setting or state, adds no hooks, blocks nothing, types nothing into a terminal and sends nothing to
an agent. Where you might want a change (a setting, AFK, an update), the panel shows the command
to copy and run yourself.

The pictures on this page show the real panel running on invented sample data.

## What you get

Two views, switched in the panel header. The panel remembers the one you used last.

### Simple

| Section | What it shows |
| --- | --- |
| **Health** | One pill: green when the engine runs, amber when it is over a budget or out of step with its plugin, red when it is down or not installed. Beside it the version and uptime. |
| **Needs you** | Everything that waits on you, most urgent first: commands the engine held, messages in the owner mailbox, defects awaiting your ruling, new dogfood reports from agents, and worktrees that are done but not archived. Each has one action (copy the command, or open the worktree) and a read mark. |
| **Agents** | One card per Primary: its project, working, idle, stuck (the engine flagged it) or done but not archived, its last outcome, how long since it last wrote, and its children with their roles. |
| **Today** | Pull requests merged and open (on the repositories anti-hall follows) and guard blocks, as counts. |
| **Switches** | AFK and auto update: their state, read-only. Change them from Advanced → Settings. |

![Simple view in the dark theme](assets/screenshot-simple-dark.webp)

### Advanced

| Tab | What it shows |
| --- | --- |
| **Guards** | Blocks per hour over 24 hours, blocks per guard over the last hour or day, the latest blocks with their reasons and a **Report misfire** button that copies a `defect report` command, capacity holds, and owner-force grants and refusals. |
| **Defects** | The defect store and the dogfood reports, filtered by status, project, class and check. |
| **Engine health** | The engine's own local diagnostics: CPU and memory against their budgets, hook latency p50 and p95, and error lines from the end of its log. |
| **Mesh** | Unread mail per mailbox (the owner mailbox first) and each harness workspace's last sign of life. |
| **Tasks** | Each live session's active task window. |
| **Settings** | Every setting, searchable, with what changed from the default, and the command to copy to change or reset it. |

![Advanced view in the dark theme: guard activity and engine health](assets/screenshot-advanced-dark.webp)

| | |
| --- | --- |
| ![Simple view in the light theme](assets/screenshot-simple-light.webp) | ![The settings editor, and the state shown when anti-hall is not installed](assets/screenshot-advanced-light.webp) |

### Status bar

`ah ✅ 0.3.46 · 2 need you`: the engine's health, its version and how many unread items wait on
you. Click it to open the panel on the inbox.

## What this plugin runs

This is a `trusted-worker` plugin: part of it is Node code that runs on your computer
with your user account. It needs that profile because the data lives in the anti-hall engine and
its files, which only a Node worker can reach; a `sandboxed-ui` panel cannot start a program or
read a file. The worker runs exactly three programs, all only on this computer:

1. **The anti-hall engine** (setting `enginePath`, default `$HOME/.anti-hall/ah-engine/bin/ah-engine`),
   with these arguments and no others:

   | Command | For |
   | --- | --- |
   | `version --json` | the version in the pill and the status bar |
   | `status --json` | health, budgets, hook latency |
   | `metrics --json` | owner-force refusals by reason |
   | `query agents --limit 200 --json` | Primaries, children, heartbeats |
   | `query guard_blocks --window 1d --limit 1000 --json` | blocks (shown as "N+" when the engine says there are more) |
   | `mesh unread --json` (in a project folder) | unread mail counts |
   | `mesh read admin --last 30 --json` (in a project folder) | the owner mailbox's messages. The engine's registered read-only reader: it moves no cursor, so reading marks nothing |
   | `query outcomes --window 1d --json` | guard decisions today, by outcome |
   | `query checks --window 1d --limit 500 --json` | per-check decision counts today |

   Nothing else, and never the updater: the engine registers `update` as not read-only (even
   `update --check` fetches the marketplace clone). Every change the panel offers (a setting, AFK on
   or off, a plugin or engine update, a rollback) is a **Copy command** button: the panel copies the
   `ah-engine …` or `ah-hook …` command and you
   run it in a terminal. anti-hall counts a person typing a command as consent, so the plugin never
   runs one on your behalf. "Mark read" on an inbox item or a mailbox message is kept in the
   plugin's own storage only; the engine's mailbox is never changed.

   Every argument list is a read-only form in the engine's own command registry
   (`plugins/anti-hall/engine/defaults/commands.toml`: `read_only`, `read_only_args` or
   `read_only_flags`). The list is fixed in [`src/worker/engine.ts`](src/worker/engine.ts); its tests
   read that registry and fail on any argv it does not mark read-only, and on any forbidden word
   (`set`, `reset`, `afk`, `ack`, `--owner-force`, `update` and more). The worker has no request
   handler that writes. Without a read-only roster form, mailboxes show their own id, not a
   workspace title, and none is marked as owing a reply. The engine runs as a plain process with
   a minimal environment (home, path, locale), never through a shell.
2. **The Orca CLI** (setting `orcaCliPath`, default the one that ships with Orca), only when you
   click the status bar item: `orca plugin list --json` to find this plugin, then
   `orca plugin open <key> --panel anti-hall --json` to show the panel. Orca's plugin API has no
   call that opens a panel; its CLI does.
3. **`/usr/sbin/sysctl -n kern.memorystatus_level`** (macOS), for the free-memory figure in engine
   health. A read with no side effect.

Each program runs with a time limit, and one snapshot spends at most 60 seconds on engine calls in
all; calls left when it runs out are skipped and shown as timed out. It runs nothing else.

### Files it reads

All under `~/.anti-hall`, read-only, each read bounded in size:

| File | For |
| --- | --- |
| `ah-engine/daemon.heartbeat` | whether the engine is alive (status bar) |
| `afk.json` | whether AFK mode is on |
| `version-check.json` | the newest anti-hall client release the engine already knows (no network) |
| `~/.claude/plugins/installed_plugins.json` | the installed client version, when the engine does not report it |
| `ah-engine/ah-engine.log` (the last 768 KB) | capacity holds, owner-force grants, error lines |
| `ah-engine/task-snapshots/*.json` | the task windows of live sessions |
| `ah-engine/install.json` | where the anti-hall plugin is, to find its settings registry (`engine/defaults/settings_cli.toml`) |
| `settings.json` | your setting values |
| `defects/*.jsonl` | the defect store (reread at most every five minutes) |
| `dogfood-inbox.ndjson` | dogfood reports from agents |

The engine's `settings` and `defect` commands are not registered as read-only, so the plugin reads
these files instead of running them.

### Settings it changes

None. The panel shows each anti-hall setting and the command to change it; you run the command.

### Capabilities

| Capability | Why |
| --- | --- |
| `settings:own` | Its own settings below. |
| `storage:own` | UI state only: the view you picked and which inbox items you marked read. |
| `workspace:read` | Finds worktrees Orca reports done (for the inbox and the agent cards), and the project folders whose mesh mailbox to read; hears workspace changes to refresh. |
| `workspace:write` | Only to open a done worktree when you click **Open worktree** (`workspace.open`, as clicking it in Orca's sidebar does). It renames, hides and runs nothing. |
| `agent:read` | Hears agent status changes, to refresh the status bar and the panel. |

No hooks, no `terminal:*`, no `agent:launch`.

## Privacy

- **Local.** Everything it shows comes from this computer.
- **No network.** The plugin makes no network calls. The one link out, **Install anti-hall** in the
  empty state, opens in your browser only when you click it, after Orca asks.
- **Nothing collected.** Shows usage stats and telemetry that anti-hall keeps on this machine.
  Nothing is sent anywhere. The plugin makes no network calls. It has no analytics or tracking of
  its own and never causes the engine to write telemetry.
- **Stores UI state only:** your read marks and the chosen view, in the plugin's own storage.

## Requirements

- Orca 1.4.274 or later.
- [anti-hall](https://github.com/talas9/anti-hall), installed separately. The plugin never downloads
  or installs it. Without it the panel says **anti-hall is not installed**, with a link to install
  it and a button to try the panel on sample data.

## Install

The plugin lives in the `orca-plugin/` folder of the anti-hall repository. Until it is listed in
a catalog, load it from a checkout:

```sh
git clone https://github.com/talas9/anti-hall && cd anti-hall/orca-plugin
orca plugin dev load .
```

Orca shows what the plugin can access (the list above) and asks you to approve it. Then open the
right sidebar and pick **anti-hall**, or click **ah** in the status bar.

## Settings

| Setting | Default | |
| --- | --- | --- |
| anti-hall engine | empty | Path to `ah-engine`. Empty: `$HOME/.anti-hall/ah-engine/bin/ah-engine`. |
| Project folder for the mesh | empty | The checkout whose mailbox the Mesh tab reads. Empty: the focused workspace, then other local ones (three at most). |
| Status bar check | 60 s | How often the status bar rereads the heartbeat, the log tail and the defect store. |
| Count holds from the last | 60 min | The window behind the held count. |
| Show the status bar item | on | |
| Show sample data | off | Invented data, for trying the panel. |
| Orca CLI path | empty | Used only to show the panel from the status bar. |

## How it works

```
 Orca sidebar panel (panel/)          worker (src/worker/)                 this computer
 ┌────────────────────────┐  request  ┌───────────────────────────┐  argv  ┌─────────────────┐
 │ Simple | Advanced      │ ────────▶ │ snapshot: read-only verbs │ ─────▶ │ ah-engine       │
 │ render.js (pure)       │ ◀──────── │ + bounded file reads      │ ◀───── │ ~/.anti-hall/…  │
 └────────────────────────┘  snapshot └───────────────────────────┘  JSON  └─────────────────┘
            ▲  pulse.changed                 │ every 60 s: heartbeat, log tail, defect store
            └────────────────────────────────┘ → status bar item
```

The panel asks the worker for a snapshot when it opens, on agent and workspace events (debounced)
and every 30 seconds while it is visible. The status bar poll runs one engine verb, `version` (registered read-only);
the rest of its reading is files. Every source is read on its own: one that fails leaves its part
empty and says why, instead of guessing.

The panel uses only Orca's `--orca-*` theme variables, so it follows your light or dark theme. The
green and amber of the health pill are derived from the theme's `--orca-destructive` by rotating
its hue. It is fully usable from the keyboard (tabs answer the arrow keys) and stops
its animations when your system asks for reduced motion.

## Develop

```sh
git clone https://github.com/talas9/anti-hall && cd anti-hall/orca-plugin
npm install                 # TypeScript and Node types, for the type check only
orca plugin types .
npx tsc -p .                # type check
orca plugin test .          # unit tests on invented fixtures; they never start the engine
orca plugin validate .
orca plugin check .         # validates and renders any components panel (this plugin's panel is HTML, so none)
orca plugin dev watch .     # reload the plugin in Orca as you edit
```

There is no build step: Orca runs the TypeScript in `src/` and the JavaScript in `panel/` as
written. `sh tools/shots/render.sh <out-dir> <profile-dir>` renders the cover and screenshots from
the real panel code on sample data in headless Chrome.

```
panel/          the sidebar page: render.js (pure), main.js (DOM and Orca), style.css
src/worker/     engine.ts (the only code that runs the engine), parse.ts, files.ts,
                snapshot.ts, demo.ts (sample data), index.ts (activate)
src/shared/     snapshot types and the panel/worker protocol
test/fixtures/  invented engine output and files for the tests
tools/shots/    the screenshot harness (not loaded by Orca)
```

## License

MIT, see [LICENSE](LICENSE). Made by Mohammed Talas / talas9.
