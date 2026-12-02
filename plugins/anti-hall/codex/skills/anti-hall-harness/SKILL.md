---
name: anti-hall-harness
description: The host-orchestrator seam (DevSwarm, Orca, or your own): harness files, uniform ops, detection, the trust gate. Use for "which harness", "harness trust", "add a harness", or any DevSwarm/Orca host question.
---

# anti-hall harness for Codex

Codex-native mirror of the Claude `harness` skill: same files, ops and gates; only platform phrasing differs. The seam is engine-side and identical on both platforms (OMC and OMX alike); Codex agents run the engine binary directly.

Resolve the engine binary: `"$HOME/.anti-hall/ah-engine/bin/ah-engine"` (below written `ah-engine`).

A **harness** is the host orchestrator anti-hall runs inside (DevSwarm, Orca, ...). The engine reaches a host's CLI or database only through one seam, the `ah-harness` crate, driven by data files. Nothing host-specific is compiled in.

*Status at this commit: the seam, both host files, the safety table and the `harness` CLI exist. The engine's feature callers still use their own DevSwarm paths and move onto the seam in P2b (see "Planned (P2b)").*

## The files

All under `plugins/anti-hall/engine/`:

| File | Role |
|---|---|
| `defaults/harness/<name>.toml` | One mapping per host: `[harness]` (name, `schema_version = 1`, `active`, CLI `bin`), `[detect]`, `[env_forward]`, `[identity]`, `[role]`, `[paths]`, `[capabilities]`, `[record]`, `[ops."<op>"]`, `[[errors]]`, `[guards]`, `[legacy]` |
| `defaults.pristine/harness/<name>.toml` | Byte-identical twin. Load chain per file: edited, then last-known-good, then pristine. A broken edit falls back (with a notice); a broken file with no twin switches only that harness off |
| `defaults/harness_ops.toml` | **Engine-owned** safety table (not editable per harness): each op's class, the automatic kinds that may reach it, whether passthrough args are allowed, and the argv deny-list |
| `defaults/harness.toml` | The seam's own keys and texts: `harness.active`, timeouts, state file names |

A harness file supplies argv, parsing and error mapping only. It cannot change an op's safety class, which automatic kinds run it, or passthrough. That is why adding a file is safe.

Shipped: `devswarm.toml` (active; argv copied from today's templates) and `orca.toml` (`active = false`: loaded and validated, never detected or run yet).

## Uniform ops

Callers name an op, never a host verb: `self.workspace`, `workspace.list|info|create|set_title|archive|delete|merge_check|merge|wake`, `msg.count|peek|take|send|reply|watch`, `probe.capabilities`, `agent.list`.

Classes (`harness_ops.toml`): `read`, `soft_write`, `destructive_read` (`msg.take`: reading consumes), `owner_destructive` (`workspace.delete`: never reachable from an automatic kind). An op with no row loads but never runs. Automatic reach today: `workspace.archive` from `auto-archive`; `workspace.wake` and `msg.send` from `poke`, `escalate`. Passthrough only on `workspace.create` and `workspace.merge`.

Rules enforced on every call: a placeholder fills one whole argv element (no shell); a targeted op must declare a required `target` slot; values empty or starting with `-` are rejected; bodies go through stdin; the deny-list (`--force`, `--delete-branch`, `--allow-failed-archive-hook`, `--run-hooks`, `--activate`, `--interrupt`) is checked on the fully rendered argv. An op the host file leaves out answers `unavailable`.

Error kinds: `unavailable`, `unsupported`, `not_found`, `refused`, `transient`, `timeout`, `parse`, `in_doubt`, `failed`. A delivery the host held is an ok outcome with a `held` flag, not an error.

## Detection and selection

Detection reads the request's forwarded environment and file metadata only, never starts a process. A harness is detected when any `[detect]` entry matches and it is `active` and its `kill_env` is unset (`DISABLE_ANTIHALL_DEVSWARM`, `DISABLE_ANTIHALL_ORCA`).

`harness.active` = `auto` (default) | `none` (core anti-hall only) | `<name>`. Env override for one call: `ANTIHALL_HARNESS`. With `auto`, two detected harnesses give none plus a notice until one is named.

## Trust gate

An op reachable from an automatic kind is **held** while its harness file differs from the pristine twin, or has no twin. The owner clears it with:

```
ah-engine harness status            # layer, active, trusted, detected, resolved CLI per harness
ah-engine harness ops               # the safety table
ah-engine harness trust <name>      # records the file's sha256; any later edit re-arms the hold
```

Add `--json` for machine output. Only the owner runs `trust`; never run it for a file you did not read.

## Add a third harness (files only)

1. Write `defaults/harness/<name>.toml` (`[harness].name` equals the file name; `schema_version = 1`) and copy it byte-identical to `defaults.pristine/harness/` if shipping it; a user-added file needs no twin.
2. Map the ops the host supports; leave the rest out or mark `unavailable = true`.
3. Run `ah-engine harness status`; the file must show `loaded`, else the notice names the error.
4. `ah-engine harness trust <name>` (user-added files only) to let automatic kinds reach its ops.

No Rust, no rebuild. A derive script, when a field is not a table lookup, lives under `engine/logic/harness/`.

## DevSwarm

CLI `hivecontrol` (override `ANTIHALL_DEVSWARM_HIVECONTROL`). Detected by `DEVSWARM_REPO_ID`, `DEVSWARM_BUILDER_ID` or `DEVSWARM_SOURCE_BRANCH`, or the DevSwarm app database. Child workspace when `DEVSWARM_SOURCE_BRANCH` is set. Archive and delete go through `workspace archive|delete` (min version 2.5.3). `workspace.merge_check` / `merge` exist; `msg.take` is not mapped. See `anti-hall-engine-devswarm` for the mesh verbs.

## Orca (file loaded, inactive)

Selectable only after P3 sets `active = true`. What the file already encodes:

- **Detect:** any of `ORCA_AGENT_SESSION_ID`, `ORCA_TERMINAL_HANDLE`, `ORCA_STRUCTURED_SESSION=1`. Not `ORCA_CLI_COMMAND` (deleted in macOS terminals).
- **Ingest is peek-only:** `msg.peek` = `orchestration check --peek --terminal <mailbox>`. **Never run plain `orchestration check` or `--ack`**: it consumes the mailbox (`--ack` is a no-op). Guard lists `consuming_read` for this.
- **Send:** `msg.send` = `orchestration send`, body on stdin. In a chat the sender binds through `ORCA_AGENT_SESSION_ID`; the daemon has no chat identity, so host send from it stays unavailable and the mesh carries the message.
- **Soft archive** = `worktree set --workspace-status completed` (metadata only, deletes nothing). `worktree rm` is `workspace.delete` (owner only).
- `workspace.merge_check` and `merge` are `unavailable`: use git/gh.
- Orca mailboxes of a chat are readable only from inside that chat; a daemon may peek terminal mailboxes only.

## Planned (P2b), not built

- Feature callers (lifecycle, messaging/ingest/wake, supervisor recon) routed through the seam instead of their own DevSwarm paths.
- Uniform workspace record consumed by the engine; derive script `logic/harness/<name>-derive.js`; declarative `[sources]` replacing SQL in Rust.
- Per-project harness record for daemon duties (no request env); JS `ah.harness(op, args)`; role/identity/path markers in the guards via the adapter.
- Orca activation and live verification (P3).
