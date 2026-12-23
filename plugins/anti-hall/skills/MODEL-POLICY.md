# MODEL-POLICY — Debate Roster (shared by deadly-loop and ship-it)

<!-- SYNC NOTE: this file is duplicated in skills/MODEL-POLICY.md and the
     deadly-loop skill's references/ (deadly-loop/references/MODEL-POLICY.md).
     The copies are intentional — skill bundling requires the skill to carry its
     own references/ copy, and symlinks are stripped on plugin install. Update
     BOTH copies together so they stay byte-identical. -->

## Everyday agent routing (main-agent policy)

This governs the MAIN agent's everyday model choices (distinct from the TRIO debate roster below, which deadly-loop/ship-it read). Route by task SHAPE, and set `model` EXPLICITLY on every spawn — an omitted model inherits the orchestrator (a flagship), and a fan-out of omitted/Opus seats silently becomes an all-flagship swarm that exhausts the usage limit.

| Task shape | Model | Effort | Why |
|---|---|---|---|
| Main coordinator | **Opus** | — | leads, judges, decides |
| Planning — large / top-level | **Opus** | `xhigh` | judgment/coherence; leads repo-scale SWE-bench Pro |
| Planning — medium / secondary | **Sonnet** (`sonnet`) | `xhigh` | faster + cheaper for scoped planning; escalate to Opus when ambiguous |
| Implementation from a ready plan, mechanical edits | **Codex primary → Sonnet failover** | Sonnet at `high` on failover | Codex conserves the Claude bucket; see governance rules below |
| Correctness / subtle-bug review, second opinion on substantial code | **Codex** (`codex:codex-rescue`) | — | off-by-one / races / low-level bugs are Codex's strength; does NOT consume the Claude usage limit |
| Root-cause / deep debug | **Opus** | `high` | deep causal trace needs full reasoning budget |
| Trivial leaf / file-navigation / cheap lookups | **Haiku** | — | cheapest; sufficient |

- **Never pin a model version.** Always route by tier token (`opus`/`sonnet`/`haiku`/`fable`) — the harness resolves each to the newest model in that family. A version number written into a policy, prompt, or workflow goes stale the day a new model ships.
- **Codex second opinion is ALWAYS warranted on substantial code changes** (the `codex-nudge` Stop hook reminds the main agent; the deadly-loop/ship-it Critic seat already enforces it inside those skills). Keep the architecture/design lens on Opus — the two are complementary.
- **In a Workflow, distribute models across stages/lenses** — never default every `agent()` to Opus. The model-routing-guard hook does NOT police models inside a workflow review fan-out (it exempts review tasks, and workflow-spawn advisories are not surfaced to the orchestrator), so distribution is the SCRIPT AUTHOR's responsibility.
- **Route SMART, not blindly — weigh BOTH limits.** Codex has its OWN usage limit; don't treat "use Codex" as an unconditional rule. If Codex is unavailable or rate-limited, DEGRADE immediately to a cheap Claude (Sonnet) so work continues — never strand the main agent. Do NOT retry Codex every turn: re-attempt only after the reset/`retry-after` time Codex reports, or — if none is given — after a backoff (give it time), not on the next turn. (deadly-loop and ship-it both gate the Critic seat on `args.codexAvailable` — a caller-supplied flag that fail-opens to true, NOT a functional probe; the coordinator must thread codex-availability.json's PATH-only result into it, same as `args.fableAvailable`, and a null Codex spawn at runtime is still the real backstop no matter what the flag says. Both scripts also now census seats — a dead Critic sets `deadSeats>0`/`degraded:true` and blocks `converged`, so a lost seat can never pass silently.)
- **`codex-availability.json` sets the default.** When the `codex-availability` SessionStart hook's fact (`~/.anti-hall/codex-availability.json`) says `available:true`, default everyday implementation and correctness-review load to `codex:codex-rescue` rather than defaulting to Opus by habit — the Claude fallback is Opus for review, Sonnet for implementation, not the first choice, whenever Codex is on PATH.
- See `docs/KB-codex-vs-opus-coding.md` in the anti-hall source repository for the evidence base; the "Codex=apply/Opus=think" split is a routing heuristic, not a capability wall.

**Five governance rules (always apply):**

1. **Cross-model, no self-review.** The code implementer and its correctness reviewer MUST always be different models. Codex-impl → reviewed by Opus (flagship-only). Sonnet-impl → reviewed by Codex or Opus. An agent may never review its own implementation.
2. **Codex is the primary implementer** (conserves the Claude usage bucket). Fail over to Sonnet at effort `high` when Codex is unavailable or rate-limited — never retry-loop. Back off: wait for the reset/`retry-after` time Codex reports, or a backoff window if none is given.
3. **NEVER run Sonnet at effort `max` inside loops.** Sonnet TTFT at `max` is ~163 s and is cost-prohibitive at loop scale. The ceiling inside any loop is `xhigh`.
4. **The `sonnet` tier token resolves to the latest Sonnet** at runtime. Everywhere this policy says `sonnet`, it means the current Sonnet.
5. **Watch context size before routing to Codex.** Codex's implementer models (the **workhorse**/**frontier** categories, resolved live — never a pinned slug) may incur a confirmed cost premium (verified ~2× input / 1.5× output) once a request exceeds a large input-token threshold — Claude has no equivalent premium up to its 1M window. For large-context implementation tasks (roughly >200K input tokens fed to Codex — a big repo dump, a huge diff), prefer Sonnet over Codex, or scope the context down first. See `docs/KB-token-usage-models.md` §2/§7 and `anti-hall-model-policy` for category resolution.

---

This file defines the three-agent ("TRIO") debate roster used by the
`deadly-loop` and `ship-it` skills. Both skills MUST read this before spawning
any debate round so the model selection and spawn mechanics are correct and
consistent.

The roster is deliberately **cross-model**: a flagship (Opus, or Fable when available) Reviewer, a Claude Opus
Auditor, and an OpenAI Codex Critic. Three independent vantage points (flagship
correctness, divergent-Opus regression/coupling, non-Claude adversarial) catch
non-overlapping bugs that a single pair would miss. The floor for fallback seats
is Opus — never a weaker/cheaper model.

---

## The three roles (the TRIO)

| Role | Model | Effort | Persona |
|---|---|---|---|
| **Reviewer** | Opus (`model: "opus"`; Fable first when available) | `xhigh` (→ `high`; never `max` in loops) | correctness / architecture auditor |
| **Auditor** | Opus (`model: "opus"`) | `high` | divergent: regression & coupling hunter |
| **Critic** | Codex pinned to the **frontier** category, resolved from the live catalog (`codex:codex-rescue`; model resolved+pinned via the brief prefix, not the spawn's `model:` option) — unless Codex implemented the diff, then Opus | `xhigh` reasoning (→ `high`) | adversarial failure-mode hunter |

*Fable routing is RE-ENABLED (2026-07-12, owner call): the earlier policy-disable
(2026-07-02, reported over-restrictive/refusal-prone by the community) is reversed now that
Fable is available. When `fable-availability` reports `args.fableAvailable === true`,
the Reviewer seat tries Fable FIRST, falling back to Opus per the availability
matrix below. KNOWN RESIDUAL RISK (accepted, not mitigated): a soft refusal can still pass
StructuredOutput validation as a "successful" verdict rather than triggering fallback — the
fallback chain only catches a null/falsy `agent()` result (spawn failure/timeout), not a
schema-conformant refusal. Revisit if that resurfaces as a real problem with Fable.*

All three are dispatched **in the SAME message** so they run truly in parallel.

### Reviewer — correctness / architecture auditor

- **Model:** Opus by default (flagship-only review rule: reviews never run on
  Sonnet/Haiku) — pass `model: "opus"` to the Agent tool (the `opus` tier token
  resolves to the latest Opus at runtime; always resolve "latest", never
  hardcode a version). Fable routing is RE-ENABLED (see
  above) — when `fableAvailable` is true, route this seat to Fable first (`model:
  "fable"`, effort `xhigh`), falling back to Opus if Fable returns
  null/falsy.
- **Fable availability (acted on):** the `fable-availability` SessionStart hook
  checks `~/.claude.json`'s `modelAccessCache`/`additionalModelOptionsCache` once
  per session and threads `args.fableAvailable=true` into ship-it/deadly-loop
  Workflow invocations when Fable is actually available. Both
  ship-it.workflow.js (`reviewerAgent`'s `tryFable` branch) and
  deadly-loop.workflow.js (`buildFormation`'s `reviewerModel` branch) route the
  Reviewer seat to Fable when the flag is true — see the re-enabled note above.
- **Effort:** `xhigh`, always set explicitly: the default differs per model (Opus 5.6
  defaults to `medium`). `xhigh` is the recommended max for agentic/review work. **NEVER use effort `max` for this seat inside
  loops** — model TTFT at `max` is ~163 s and is cost-prohibitive at loop
  scale. If the resolved model does not support `xhigh`, fall back to `high`
  (never silently degrade below `high` for review).
- **Persona:** rigorous correctness and architecture auditor. Verifies that
  changes do what they claim, that fixes resolve their parent findings without
  regression, that merge order is sound, and that every claim is backed by
  `file:line` evidence. Conservative, evidence-first, says "I can't verify X"
  rather than passing blindly.

### Auditor — divergent regression & coupling hunter

- **Model:** Opus — pass `model: "opus"`. Deliberately a
  DIFFERENT Claude generation from the Reviewer so the two Claude seats do not
  share the same flagship blind spots; the divergence is the point.
- **Thinking:** MAXIMUM. Adaptive thinking ON, effort `high`. On recent Opus
  generations manual `budget_tokens` is rejected; use adaptive mode + `effort`.
- **Persona:** divergent regression & coupling hunter. Its lens is orthogonal to
  the Reviewer's: hunt where the change broke something ELSEWHERE (regressions in
  unchanged code that depends on the change), where coupling between modules /
  PRs / contracts is now wrong, where a fix to one finding silently undid an
  earlier fix, and where merge order introduces a cross-reference break. Trace
  the blast radius outward from the diff, not just the diff itself.

### Critic — adversarial failure-mode hunter

- **Preferred model:** OpenAI Codex **pinned to the frontier category**,
  resolved from the live model catalog (`anti-hall-model-policy`; never a
  slug memorized in this doc), at MAXIMUM reasoning effort — **when
  available** (see availability check below). Spawn it via the canonical
  Codex form below (Agent tool `agentType: "codex:codex-rescue"`), pinning
  the resolved model through the brief prefix `--fresh --model <resolved-
  frontier-slug>` — NOT through the spawn's `model:` option. A resolved
  model may run with fallback metadata (e.g. "Model metadata not found") on
  an older codex CLI build — acceptable; do not fall back to a memorized
  slug over this.
- **Fallback model:** Opus at maximum thinking (`xhigh`),
  running a deliberately **divergent adversarial persona** — a "failure-mode
  hunter" instructed to find where the change BROKE something or HID a different
  bug, attack edge cases, and distrust validation claims.
- **Persona:** adversarial. Its job is to break the change, not to bless it:
  unintended side effects, subtle regressions, cross-PR reference breakage,
  unvalidated "it passed" claims, edge cases the author didn't test.

---

## Availability fallback matrix

The roster degrades gracefully by which model families are reachable. The
**floor for every seat is Opus** — never a mid-tier or cheaper model. If a
flagship seat is rate-limited, **wait and retry** rather than degrading depth.

| sonnet5 | codex | Roster |
|---|---|---|
| ✓ | ✓ | **Opus Reviewer + Opus Auditor + Codex Critic** (the canonical TRIO) |
| ✗ | ✓ | Opus Reviewer + Opus Auditor (divergent) + Codex Critic |
| ✓ | ✗ | Opus Reviewer + Opus Auditor + Opus Critic (adversarial persona) |
| ✗ | ✗ | 3× Opus, three divergent personas (verify / regression-hunt / break) |

When the Fable Reviewer is unavailable, the Reviewer seat falls back to
Opus (never silently downgrade below Opus). When Codex is unavailable, the Critic
seat becomes a 3rd Opus with the adversarial persona. In the all-Opus floor, the
three seats keep their three DISTINCT personas (verify / regression-hunt / break)
so objective diversity is preserved even without model diversity.

---

## Canonical seat-fallback pattern (copy this into every workflow script)

Dynamic Workflow scripts cannot import a shared JavaScript helper, so every new
script must copy this null-check shape instead of re-deriving it:

```js
async function reviewerSeat(brief, label, fableAvailable) {
  const primary = await agent(brief, {
    schema: VERDICT_SCHEMA,
    run_in_background: true,
    label,
    model: fableAvailable ? 'fable' : 'opus', // flagship-only: never sonnet/haiku
    effort: 'xhigh',
  });
  if (primary) return primary;
  log('Reviewer unavailable for "' + label + '" - falling back to Opus Reviewer.');
  return agent(brief, {
    schema: VERDICT_SCHEMA,
    run_in_background: true,
    label: label + '(opus-fallback)',
    model: 'opus',
  });
}

async function criticSeat(brief, label) {
  const primary = await agent(brief, {
    schema: VERDICT_SCHEMA,
    run_in_background: true,
    label,
    agentType: 'codex:codex-rescue',
  });
  if (primary) return primary;
  log('Critic unavailable for "' + label + '" - falling back to Opus Critic.');
  return agent(brief, {
    schema: VERDICT_SCHEMA,
    run_in_background: true,
    label: label + '(opus-fallback)',
    model: 'opus',
  });
}

async function codexImplementerSeat(brief, label) {
  const primary = await agent(brief, {
    schema: RESULT_SCHEMA,
    run_in_background: true,
    label,
    agentType: 'codex:codex-rescue',
  });
  if (primary) return primary;
  log('Codex implementer unavailable for "' + label + '" - falling back to Sonnet @high.');
  return agent(brief, {
    schema: RESULT_SCHEMA,
    run_in_background: true,
    label: label + '(sonnet-fallback)',
    model: 'sonnet',
    effort: 'high',
  });
}
```

Always retry the SAME brief after a null/falsy `agent()` result, and label the
fallback attempt distinctly. Reviewer/Auditor/Critic-shaped seats fall back to
Opus; Codex-as-implementer seats fall back to Sonnet at `high`.

ship-it.workflow.js and deadly-loop.workflow.js both follow this pattern for
their Reviewer and Critic seats as of this fix -- any NEW Dynamic Workflow script
with a Reviewer/Auditor/Critic-shaped seat should copy this same shape rather
than re-deriving it.

---

## Round governance

The debate is a bounded set of ROUNDS, each round dispatching the full TRIO in
parallel. These rules keep rounds honest and bounded:

- **Flaky seat — one retry per seat per round.** If a seat dies / times out /
  returns malformed output, retry that ONE seat once. RETRY ARITHMETIC: a retry
  fires inside the same 60-second window as the round dispatch. At multiplier ≥
  triple (deadly-loop-multi), retries are **SEQUENTIAL after the wave settles**
  to stay under the swarm-guard spawn cap, or accept the documented +1-entry
  blocked-retry cost (see deadly-loop-multi). At the base 1×-trio there is
  ample headroom (3 + up-to-3 retries) — retries may fire in-window.
- **DEGRADED round** (a seat still dead after its retry): the round may proceed
  with 2 verdicts for ITERATION purposes (so a fix wave can be dispatched), but
  a **DEGRADED round can NEVER grant a final GO**. The missing seat must sit in a
  full, non-degraded follow-up round before GO is valid.
- **GO requires zero un-adjudicated HOLD blockers** AND a non-degraded round.
  **≥2-of-3 agreement on a finding = confirmed-real** (highest priority). A
  finding only one seat raises is either a deeper bug the other two missed OR a
  false positive — adjudicate it against the actual code.
- **Dissent adjudication.** A **single-seat re-run** is allowed ONLY for
  evidence-adjudication with **NO code/plan change in between** (re-run the one
  dissenting seat to confirm/refute its finding against the current state).
  **ANY fix wave ⇒ the FULL TRIO re-runs next round** — never a single-seat
  re-audit after code changed. Evidence-refuted dissent may be overridden, with
  the override documented in the handoff. (This preserves the deadly-loop
  anti-pattern: never send fewer than the full roster after a fix wave.)

---

## Codex availability check

**Read the fact before probing.** Read `~/.anti-hall/codex-availability.json` first
(written once per session by the `codex-availability` SessionStart hook — a pure
PATH probe, run at session start automatically). Only run the live probe below if
that fact is missing or stale (e.g. long-running session, PATH changed mid-session).
`available:true` => default the Critic seat and everyday correctness-review load to
`codex:codex-rescue`; Opus is the FALLBACK, taken only when a spawn actually returns
null — never skip straight to Opus just because you haven't re-checked.

**A shared `quota` field short-circuits a known outage.** When a `codex:codex-rescue`
Agent call comes back with a quota/rate-limit exhaustion message, the PostToolUse
`codex-quota-detect` hook (`guards.codexQuotaDetect`, default on) records it into
the SAME file as `quota: {available:false, until, reason, recordedAt}` (merged, never
overwriting the PATH-probe fields) via the Codex quota reader. `readQuota()` treats an
expired `until` as absent (fail-open toward "assume available"). If `quota.available`
is `false` and `until` is still in the future, do NOT spawn `codex:codex-rescue` again
before then — route correctness review to Opus instead; the next SessionStart also
surfaces this automatically ("Codex unavailable until X; route correctness review to
Opus"). `guards.injectionRepeatEvery` (see settings) is unrelated to this — it
throttles unconditional per-turn reminder text, not the quota gate.

Resolve the Critic path at runtime with this branch logic:

Prefer this pure-Node probe — it is OS-agnostic (Windows, macOS, Linux), uses no
`command -v` / `/dev/null` / POSIX-only paths, and walks `PATH` honoring Windows
`PATHEXT` (`.cmd`/`.exe`) so it resolves a real on-`PATH` `codex` binary, not a shell
alias. Exit 0 = available, 1 = unavailable:

```js
// codex-available.js — exit 0 if a real `codex` executable is on PATH, else 1.
'use strict';
const fs = require('fs');
const path = require('path');
const isWin = process.platform === 'win32';
const exts = isWin ? (process.env.PATHEXT || '.COM;.EXE;.BAT;.CMD').split(';') : [''];
const dirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
// isFile() first -- rejects a DIRECTORY named "codex" on PATH, which otherwise
// passes X_OK/F_OK on POSIX and would falsely report as a runnable binary.
function isRealExecutable(p) {
  let st;
  try { st = fs.statSync(p); } catch (_) { return false; } // follows symlinks
  if (!st.isFile()) return false;
  if (isWin) return true;
  try { fs.accessSync(p, fs.constants.X_OK); return true; } catch (_) { return false; }
}
const found = dirs.some(d => exts.some(e => (
  isRealExecutable(path.join(d, 'codex' + e.toLowerCase())) ||
  isRealExecutable(path.join(d, 'codex' + e))
)));
process.exit(found ? 0 : 1);
```

OS-specific one-liners, if a Node probe is inconvenient:
- POSIX (Linux/macOS): `command -v codex >/dev/null 2>&1 && echo yes || echo no`
- Windows PowerShell: `if (Get-Command codex -ErrorAction SilentlyContinue) { 'yes' } else { 'no' }`
- Windows cmd: `where codex >NUL 2>&1 && echo yes || echo no`

> **CLI-alias-in-subprocess caveat:** `codex` may be a shell **alias/function**
> defined only in an interactive profile. Aliases do NOT resolve in a
> non-interactive hook or a spawned subprocess, so a bare `command -v codex` can
> pass in your interactive shell yet fail in the child that actually runs
> `codex exec`. The Node probe above only matches a real on-`PATH` executable
> (never an alias), so it is the most reliable check. If you fall back to a shell
> check, detect in the SAME shell that will invoke it, and if the alias path
> fails, try a resolved absolute path (e.g. a known install location like
> `~/.codex/bin/codex` / `/usr/local/bin/codex`, or on Windows
> `%USERPROFILE%\.codex\bin\codex.exe`). If none resolves in the executing shell,
> treat Codex as UNAVAILABLE and take the Opus-adversarial Critic fallback.
>
> **Never** set `OPENAI_API_KEY` as a per-job env var (Codex issue #5038: the
> extension can ignore `approval_policy: never` and prompt).

Also confirm the Codex plugin / skill layer is ready before relying on it:

- The `codex` plugin should be installed, exposing the `codex:rescue` skill
  (delegate investigation / review to the Codex subagent) and the `codex:setup`
  skill (checks whether the local Codex CLI is ready, toggles the review gate).
- Run the readiness check via the `codex:setup` skill (or the Node probe
  above). If `codex:setup` reports the CLI is not ready / not authenticated,
  treat Codex as UNAVAILABLE and take the fallback.

**Branch logic:**

```
if Codex CLI present (codex-available.js exits 0) AND codex:setup reports ready:
    → Critic = OpenAI Codex (latest, xhigh reasoning)  [cross-model debate]
else:
    → Critic = Opus (latest, full reasoning depth — effort high, divergent adversarial persona)
```

Never silently downgrade to a cheaper/weaker model (e.g. a mid-tier model) for
any seat. The fallback floor is Opus. If a flagship seat is rate-limited, wait
and retry rather than degrading the debate depth.

---

## Canonical Codex spawn form (stated ONCE here, referenced everywhere)

The Critic seat (and any Codex auditor in deadly-loop-multi / the deadly swarm
workflow) is spawned ONE canonical way. Other skills reference THIS section
rather than restating it:

**Primary — Agent tool / Workflow `agent()` with `agentType`:**

```
Agent({
  description: "Round N Critic (Codex, adversarial failure-mode hunter)",
  subagent_type: "codex:codex-rescue",
  run_in_background: true,
  prompt: "--background --fresh --model <resolved-frontier-slug> <CRITIC_PROMPT: adversarial failure-mode hunt over the round delta>",
})
```

- `subagent_type` (Agent tool) / `agentType` (Workflow `agent()`) is
  `"codex:codex-rescue"` — this is what preserves the cross-model Codex critic;
  spawning a plain Claude agent here silently collapses the TRIO to the
  all-Claude fallback.
- The brief is **prefixed `--background --fresh --model <resolved-frontier-slug>`** —
  `--fresh` avoids a Codex resume prompt (resume-avoidance per deadly-loop-multi);
  `--background` keeps the main thread non-blocking; `--model <resolved-frontier-slug>`
  pins the Critic seat to the flagship reasoning category, resolved from the
  live catalog at call time (`anti-hall-model-policy` / `resolveCodexModel('frontier')`).
- Do NOT add a `model: ...` OPTION to a `codex:codex-rescue` spawn (the Agent-tool
  `model:` field is for Claude tiers only). The Codex CRITIC seat IS deliberately
  pinned — but to the resolved **frontier**-category slug via the **brief prefix**
  `--fresh --model <resolved-frontier-slug>` (which the Codex CLI reads), never
  via the spawn's `model:` option. This is the ONE deliberately-pinned Codex
  seat; the Codex IMPLEMENTER seat (ship-it `buildAgent`) stays UNPINNED so it
  picks its own **workhorse**-category backend.

**Inline alternative — the `codex:rescue` Skill** (handles runtime + result
formatting; use when not fanning out via the Agent tool / Workflow):

```
Skill({ skill: "codex:rescue",
        args: "<CRITIC_PROMPT: adversarial failure-mode hunt over the round delta>" })
```

**Scripted CLI alternative** (when neither plugin path is available), at maximum
reasoning:

```bash
codex exec --model <resolved-frontier-slug> --config model_reasoning_effort=xhigh \
  "<CRITIC_PROMPT: adversarial failure-mode hunt over the round delta>"
```

(The Critic seat is pinned to the resolved **frontier**-category slug — the
one deliberate Codex pin; do not swap it for a **fast**-category variant for
debate. Request the highest reasoning effort, but note `xhigh` is NOT
available on every backend — some compact Codex variants have no `xhigh` and
some Bedrock deployments cap at `high`. If the resolved model/backend
rejects `xhigh`, fall back to `high`; never let an unsupported `xhigh`
silently degrade the run.)

---

## How to spawn each role

Dispatch **all three seats in the SAME message** so they run truly in parallel.
Every shipped spawn carries an explicit `model` (Reviewer/Auditor) or
`subagent_type` (Critic) AND an explicit role-word `description` — never rely on
model inheritance (an omitted `model` inherits the orchestrator's model; on a
flagship orchestrator that produces an all-flagship swarm).

### Reviewer (Opus) — via the `Agent` tool

```
Agent({
  description: "Round N Reviewer (Opus, effort xhigh)",
  subagent_type: "general-purpose",
  model: "opus",            // resolves to the latest Opus at runtime
  run_in_background: true,
  prompt: <REVIEWER_PROMPT with effort xhigh — NEVER max inside loops (TTFT ~163s)>
})
```

In the prompt, instruct the agent to use effort `xhigh` and to cite `file:line`
for every claim. Never pass effort `max` inside a loop context.

### Auditor (Opus) — via the `Agent` tool

```
Agent({
  description: "Round N Auditor (Opus, divergent regression/coupling hunter)",
  subagent_type: "general-purpose",
  model: "opus",            // resolves to the latest Opus available
  run_in_background: true,
  prompt: <AUDITOR_PROMPT — divergent lens: hunt regressions in unchanged code,
           wrong cross-module/cross-PR coupling, fixes that undid earlier fixes,
           merge-order cross-reference breaks. Trace blast radius outward.>
})
```

### Critic — Codex path (preferred)

Use the **canonical Codex spawn form** above (Agent tool
`subagent_type: "codex:codex-rescue"`, brief prefixed `--background --fresh`; or
the `codex:rescue` Skill as the inline alternative).

### Critic — fallback path (Opus, divergent adversarial persona)

When Codex is unavailable (per the availability check), the Critic seat becomes a
latest Opus with the adversarial persona:

```
Agent({
  description: "Round N Critic (Opus fallback, divergent failure-mode hunter)",
  subagent_type: "general-purpose",
  model: "opus",
  run_in_background: true,
  prompt: <CRITIC_PROMPT — explicitly framed as ADVERSARIAL: 'Your job is to
           BREAK this change, not bless it. Hunt regressions, side effects,
           unvalidated claims, edge cases. Distrust every "it passed" line.'>
})
```

The divergent persona is what makes the all-Opus fallback worthwhile: same model
weights, but opposed objectives (verify vs. regression-hunt vs. break) surface
different issues.

---

## Why cross-model beats same-model

- **Diverse failure modes.** Claude (Fable/Opus) and Codex are trained on different
  data with different objectives and architectures. They are wrong about *different*
  things, so a bug invisible to one is often obvious to another.
- **Independent training → fewer shared blind spots.** Two instances of the same
  model share systematic blind spots (the same tokenizer quirks, the same
  reasoning shortcuts, the same training-data gaps). The TRIO
  mixes distinct personas (and distinct Claude tiers when Fable is available: Fable Reviewer, Opus Auditor) AND a non-Claude model (Codex) — a
  genuinely independent set of second opinions is the whole point of a debate.
- **Reduced correlated confidence.** Same-model agents tend to agree confidently
  on the same wrong answer. A cross-model disagreement is a high-signal flag that
  something needs human adjudication.

**Why the fallback still uses divergent personas:** when fewer model families are
available, you cannot get full architectural diversity — so you manufacture
*objective* diversity instead. One seat is told to verify (find evidence it
works); one to regression-hunt (find what broke elsewhere); one to break it (find
evidence it fails). Opposing incentives over the same evidence reliably surface
more issues than three agents with the same "review this" prompt, even though it
is weaker than true cross-model debate. The all-Opus configuration is strictly a
fallback, not the preferred TRIO.

---

## "Latest" resolution reminder

"Latest" means the newest available model at runtime, not a hardcoded version:
- Reviewer: Opus (`model: "opus"`, resolves to the latest Opus at runtime).
- Auditor / Opus-fallback seats: newest Claude Opus available at runtime.
- Codex Critic: **pinned to the resolved frontier-category slug** (re-resolved
  from the live catalog at call time) via the brief prefix — the ONE
  deliberate Codex pin. The Codex IMPLEMENTER seat (ship-it `buildAgent`)
  stays unpinned and picks its own **workhorse**-category backend.

Always prefer the newest model and treat the Claude tier tokens + version names in
this doc as examples that will age, not as pins — with the ONE carved-out exception
of the pinned Codex Critic seat above, which is pinned to a CATEGORY
(**frontier**) re-resolved from the live catalog each time, never to a
hardcoded slug.

---

## Anti-sycophancy clause (applies to ALL THREE roles)

User agreement is not correctness. RLHF optimizes models to agree, so the
Reviewer, the Auditor, and the Critic must each explicitly outrank user/author
agreement with evidence. A debate agent that blesses a change because the author
said it works, or because another agent agreed, adds nothing. Each role must back
every verdict with `file:line` evidence, respectfully challenge wrong premises,
and say "I can't verify X" rather than passing blindly. A cross-model
disagreement is a high-signal flag for human adjudication, not noise to smooth
over.
