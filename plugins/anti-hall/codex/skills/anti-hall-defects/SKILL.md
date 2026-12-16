---
name: anti-hall-defects
description: File, list or check anti-hall defect reports. Use for "file an anti-hall bug", "did they fix my report", "anti-hall defects".
---

# anti-hall defects for Codex

## When to use

File, list, show, and rule on anti-hall's own defect reports via the durable, home-scoped, two-way defect channel from a Codex session. Use when the user says "file an anti-hall bug", "did they fix my report", "anti-hall defects", or "check my defect reports", or asks which anti-hall bugs keep recurring or for similar past fixes, while running under Codex.

A durable, file-based, two-way channel for reporting bugs found in anti-hall itself back
to the maintainer, and reading the maintainer's rulings back. It lives at
`~/.anti-hall/defects/`, home-scoped (works from any repo), and is the SAME script and
store as the Claude side (`defect-store`, `ah-engine defect`) — there is no
separate Codex implementation to drift from.

## Resolve the plugin root

Codex does not expand `${PLUGIN_ROOT}` inside a skill's own instructions — only plugin-
bundled hook commands get that substitution (see
`https://github.com/talas9/anti-hall/blob/main/docs/KB-codex-platform-hooks-plugins.md`). Codex shows this skill's own file path when
it selects it; resolve the plugin root from that path:

```bash
# SKILL_FILE = the absolute path Codex showed you for this SKILL.md.
ANTI_HALL_ROOT="$(cd "$(dirname "$SKILL_FILE")/../../.." && pwd)"
test -d "$ANTI_HALL_ROOT/.codex-plugin" || { echo "anti-hall plugin root not found relative to $SKILL_FILE — aborting" >&2; exit 1; }
```

## Coverage note: no monitor on Codex

The Claude port surfaces open/regressed defect counts to the MAINTAINER via a live
supervisor/monitor path in some contexts. **The Codex port has none of that** — its ONLY
coverage is the shared `SessionStart` nudge (`defect-nudge`, wired identically
in `codex/hooks/hooks.json`), which fires once per 24h at session start, same as Claude.
There is no additional low-latency wake path on Codex; do not imply one. If you need a
fresher read than the once-per-24h nudge, run `list` directly (below) rather than waiting.

## Always allowed: `defect dogfood`

An agent may always file an anti-hall report, in every state: past its context hard stop or
a subagent's hand-back point, paused by the burn breaker, with an unresolved role, or in a
full coordinator window. This is the route:

```bash
ah-engine defect dogfood --check <check> --text '<quoted message + the fact that contradicts it>' [--context '<where>']
```

- Write it on one line, with the bare `ah-engine` and the text in single quotes as the value
  of `--text` or `--context`. Don't add a chain, pipe, redirect, `$(...)` or heredoc. Written
  this way, a quoted guard message that names an engine verb counts as text, not as a second
  call. The `~/.anti-hall/ah-engine/bin/ah-engine` path also passes the hard stop and the burn
  breaker, but that text exemption covers only the bare name.
- The command appends one line to `~/.anti-hall/dogfood-inbox.ndjson`. A Write or Edit of
  exactly that file passes the same guards.
- It never uses up a report to the parent and never lifts a burn-breaker pause.

## The five core verbs

```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect report \
  --class hook-crash --sev p1 \
  --sym "command-guard throws on empty argv" \
  --repro "run the guard with an empty command string" \
  --claimed "should exit 0" --observed "TypeError: Cannot read...stack"

"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect list --mine --json
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect list --open --json         # status === 'open' only (untriaged)
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect list --unfinished --json   # open + ack + partial + regressed (closed set excluded)
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect show <fp> --json
# rule is MAINTAINER-ONLY:
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect rule <fp> --status fixed --fixed-in 0.79.0 --commit <sha>
```

`--status` (exactly 6, closed vocabulary): `ack`, `fixed`, `partial`, `wontfix`,
`notabug`, `dup`. Use `partial` (with `--fixed-in` for the part that shipped and
`--note` for what's still open) for a fix that landed only in part — it never derives
as fully `fixed` and never feeds regression detection.

Unknown flags are REJECTED, not silently dropped — nothing is written on an
unrecognized flag. Only `--sym-file`/`--repro-file` (on `report`) take file paths;
there is no `--note-file` or `--observed-file`.

`class` (exactly 8, closed vocabulary): `guard-false-positive`, `guard-miss`,
`hook-crash`, `state-leak`, `messaging`, `doc`, `install`, `other`.
`sev` (exactly 3): `p0`, `p1`, `p2`. Any other value is rejected, not coerced.

## Bug history: `backfill`, `recurring`, `similar` (maintainer)

These three verbs turn the channel into a bug history, so the same thing is not fixed
in circles. They read every record: reported defects plus fixes imported from git.

```bash
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect backfill --repo <anti-hall checkout> --dry-run   # preview, writes nothing
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect backfill --repo <anti-hall checkout>             # one-time import; a re-run adds nothing
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect recurring [--since 0.100.0|2026-09-01] [--top 10] [--json]
"$HOME/.anti-hall/ah-engine/bin/ah-engine" defect similar <symptom words...> [--component hooks/devswarm-parent-gate] [--json]
```

- **`backfill`** imports every `fix:` / `fix(scope):` commit as a record with status
  `fixed` and `source: "backfill"`, keyed by commit sha. The component is the source
  file with the most changed lines (tests, docs and manifests are ignored). `fixedIn` is
  the earliest release tag that contains the commit. The cause comes from keyword rules
  on the commit message. The matching CHANGELOG bullet is linked when one is found.
  Records are stored under `~/.anti-hall/defects/history/`, so they never show up in
  `list`, `list --open` or the defect nudge.
- **`recurring`** groups all records by component and by cause, with counts, versions
  and dates. It flags **hotspots**: a component fixed 3 or more times, or the same
  component and cause fixed 2 or more times. It flags **likely regressions**: the same
  component and cause fixed again within 5 releases, or a record with an explicit
  `regressionOf`.
- **`similar`** lists up to 10 past fixes for a new bug. Records score for a matching
  `--component` and for words they share with your text. Each row shows the commit,
  version, component, cause and a one-line summary.

Before fixing an anti-hall bug, run `similar` and read the past fixes for that component.
If the component is a hotspot, fix the class of bug, not just this instance.

Optional fields on `report` and `rule`: `--component <path or module>` (normalized to a short
module name), `--cause <class>` and
`--regression-of <fp>`. Records without these fields still load. `--cause` must be one of:
`archived-or-held-state`, `id-mismatch`, `home-or-state-leak`, `lock-or-race`,
`timing-or-load-flake`, `transcript-parse`, `blocking-hook-loop`, `fail-open-missing`,
`stale-path-or-version`, `platform-compat`, `wrong-default`, `other`.

## Safe input — never build a shell string for the body

Report bodies can legitimately contain backticks, `$(...)`, newlines, or quotes
describing exactly what broke — do not interpolate them into a shell command line. Two
safe paths:

- Call the CLI with each field as its own argv element (an array, if you're driving it
  programmatically via `execFileSync`/`spawnSync` rather than a shell) — never a
  concatenated shell string.
- For long or tricky bodies, write the text to a file and pass `--sym-file <path>` /
  `--repro-file <path>` instead of `--sym`/`--repro`. The CLI reads the file's raw bytes
  directly, so backticks/`$(`/embedded newlines round-trip byte-exact with zero shell
  interpretation. `--sym`/`--repro`, if also given, win over the `-file` variant.

## Regression: just re-report the same symptom

No separate "reopen" verb — file a normal `report` with the same class/symptom text.
The engine derives `regressed` vs `staleBuild` automatically by comparing your report's
`v` (defaults to the locally installed plugin version) against the ruling's `--fixed-in`:
at/past the fix → `regressed`; predates the fix → status stays `fixed`,
`staleBuild: true`. Both are printed back on a successful `report` — check them.

## When to file — and when not to

File a reproducible anti-hall behavior — a guard false-positive/miss, a hook crash,
leaked/desynced state, a broken doc pointer, an install/update problem — **one symptom
per report**. Do NOT file bugs in your own project, speculation, or duplicates — dedup is
automatic (same class + normalized symptom text hashes to the same fingerprint and
appends an occurrence instead of a new file); just report normally.

## Outcome handling

`report`/`rule` exit 0 **only** on `recorded`/`occurrence-appended`/`ruled`. Any other
outcome (`registry-full`, `occurrence-capped`, `defect-full`, `too-large`,
`write-unverified`, `invalid-class`, `invalid-severity`) means the write did **NOT**
happen — report that plainly, don't retry blindly against a real, meaningful cap.

### Truncation is a SUCCESS that lost text — check `truncated`

Field length caps still apply (`sym` 200, `repro` 1200, `claimed`/`observed` 600, `note`
1200 chars). Over-cap content is cut, but never silently: the write still succeeds and
exits 0, AND the printed result carries a `truncated` map naming each cut field with its
`originalLength` and the `cap` it hit (the CLI also warns on stderr). Narrative fields
(`repro`, `claimed`, `observed`, `note`) additionally carry a `[truncated from N chars]`
marker inside the persisted value. If you see `truncated`, say so and re-file the missing
detail as a follow-up — do NOT report the record as complete.

## Reading rulings back

`list --mine` matches a union of identities so already-filed reports keep matching:
`--proj` flag → `ANTIHALL_DEFECT_PROJ` env → a derived git-repo key → the cwd basename
(back-compat) → `no-repo` outside git.
