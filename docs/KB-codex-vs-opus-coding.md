# KB — Codex (GPT-5.5) vs Claude Opus 4.8 for coding

> Reference knowledge base for **dividing coding work between OpenAI Codex (GPT-5.5) and
> Claude Opus 4.8** — which to route where, and whether the "Codex = apply, Opus = think"
> framing holds. Compiled from 13 recent sources (Feb–Jun 2026), 2 official.
>
> **Provenance caveat:** these are *sourced web claims*, not benchmarks re-run in-repo.
> OpenAI's GPT-5.5 page 403'd on fetch (numbers corroborated by secondary sources);
> several scores are ranges; no Reddit/HN thread signal surfaced (blog/dev.to only).
> Treat the numbers as directional and harness-dependent, not exact.
>
> **Scope note (2026-07-01):** this KB was compiled 2026-06-29, one day before Claude
> Sonnet 5's release (2026-06-30), and frames routing as a two-way Opus-4.8-vs-Codex-GPT-5.5
> choice — Sonnet 5 was not in scope. It is now the anti-hall **primary implementer failover**
> and handles most multi-file/arch-aware work (`docs/KB-sonnet-5.md` §5); Opus is current
> guidance's escalation tier, reserved for multi-repo refactors with subtle invariants
> (§6), not general multi-file refactors as the "Keep on Opus 4.8" section below might
> suggest read in isolation. See `docs/KB-sonnet-5.md` §5–§7 for current routing.
>
> **Scope note (2026-08-22):** this KB is now one full generation stale on BOTH sides of its
> title comparison. Claude side: **Opus 4.8 is DEPRECATED / legacy**, superseded by **Opus 5**
> (`claude-opus-5`, same $5/$25 price/context class) — and the true current Claude flagship is
> **Fable 5** (`claude-fable-5`, $10/$50, 1M/128k), not covered by this KB at all (see
> `docs/KB-fable-5.md`). Codex side: **the repo migrated to GPT-5.6 (Sol/Terra/Luna) tiers on
> 2026-07-09**, superseding gpt-5.5/gpt-5.4 as the recommended tiers (see `KB-gpt-5.6.md` and
> `docs/KB-sonnet-5.md` §8) — this KB's GPT-5.5 benchmark numbers are the *prior* generation's,
> not GPT-5.6's. All 13 Opus-4.8 references and the GPT-5.5 framing below are left as-is per this
> KB's own dated-annotation convention (see the 2026-07-01 note above) — read the whole doc as a
> **snapshot of the Opus-4.8-vs-GPT-5.5 era**, not current routing guidance. For current routing,
> see `docs/KB-sonnet-5.md` §7–§8 and `KB-model-modes.md`.
>
> **[UPDATE 2026-09-03]** The "true current Claude flagship" note above (`claude-fable-5`) is
> itself now one point release stale: `claude-fable-5-1` (released 2026-09-01) supersedes
> `claude-fable-5`. See `docs/KB-fable-5.md`'s 2026-09-03 update. Not re-stated in full here per
> this KB's own out-of-scope framing above.

> **[UPDATE 2026-11-04 - model-KB re-audit; supersedes the lineup above.]** Verified against
> Anthropic's docs (platform.claude.com/docs/en/models/{opus-5-5,sonnet-5-5,haiku-5-5}/overview, via
> search extract; and platform.claude.com/docs/en/about-claude/model-deprecations):
> **Fable 5.1** `claude-fable-5-1` $10/$50, 1M ctx / 128k out, cache reads $0.25 (this resolves the
> "pricing not verified" notes of 2026-09-03: unchanged from Fable 5); **Mythos 5.1** `claude-mythos-5-1`
> (limited availability: organizations verified through Anthropic's verification programs, e.g. the Cyber Verification Program; same specs/pricing as Fable 5.1); **Opus 5.5** `claude-opus-5-5` (released 2026-09-22) $4/$20, 1M/128k,
> thinking cannot be disabled, effort default `medium`; **Sonnet 5.5** `claude-sonnet-5-5` (released
> 2026-09-28) $2/$10, 1M/128k; **Haiku 5.5** `claude-haiku-5-5` (released 2026-10-07) 1M/128k, $0.10/$0.50
> for prompts up to 100K tokens ($0.50/$2.50 beyond). Opus 5 (`claude-opus-5`, $5/$25), Sonnet 5, Opus 4.8
> and Haiku 4.5 (200k ctx, $1/$5) are still listed Active; the 2026-08-22 note that Opus 4.8 is "DEPRECATED" is WRONG: the deprecations page lists claude-opus-4-8 Active, retirement not sooner than 2027-05-28. Sonnet 4.5 retires 2026-11-30. Cache reads: Sonnet 5.5 $0.10 (5% of input), Haiku 5.5 $0.01 (<=100K) / $0.05 (over). UNVERIFIED: 5.5-family rate limits. Routing is unchanged: tier tokens
> (`fable`/`opus`/`sonnet`/`haiku`) resolve to the newest in-family model; never pin an id.
> Any "Opus 5 / Sonnet 5 / Haiku 4.5 is current" line above is historical.

> **[UPDATE 2026-12-22 - Claude lineup moved to 5.6; supersedes the 2026-11-04 block above for Opus, Sonnet and Fable.]**
> Verified against platform.claude.com/docs/en/about-claude/models/overview and
> platform.claude.com/docs/en/about-claude/pricing (read 2026-12-22): **Opus 5.6** `claude-opus-5-6`
> $4/$20 (5-minute cache write $5, cache read $0.20), 1M ctx / 128K out; **Sonnet 5.6**
> `claude-sonnet-5-6` $2/$10 (cache write $2.50, read $0.10), 1M / 128K; **Fable 5.2** `claude-fable-5-2`
> $8/$40 (cache write $10, read $0.20), 1M / 128K; **Haiku 5.5** `claude-haiku-5-5` unchanged. Opus 5.5
> and Sonnet 5.5 are previous generation, same prices as their 5.6 successors. Only the Claude lineup was
> re-checked here: the Codex lineup and `session.model_kb_audit_date` were not, so the date is unchanged.
> Routing is unchanged: tier tokens (`fable`/`opus`/`sonnet`/`haiku`) resolve to the newest in-family model.

## TL;DR (verdict)

- On **repo-scale real-world engineering** (SWE-bench Pro), **Opus 4.8 leads by ~10.6 pts**
  (69.2% vs 58.6%) — a meaningful gap. On **terminal/CLI agent loops** (Terminal-Bench),
  **GPT-5.5 edges Opus by 3–5 pts**. SWE-bench Verified is ~tied (~88%).
- **Opus 4.8** = cleaner/more idiomatic code, architecture, multi-file coherence,
  self-correction, convention-following, long-context. **Slow + verbose (≈3.35× tokens).**
- **GPT-5.5 (Codex)** = terminal/DevOps, token efficiency, ~50% faster, long autonomous
  parallel runs, catching subtle low-level bugs (off-by-one, races). **Stateless, drifts
  from project conventions.**
- The **"Codex = apply / Opus = think" framing is PARTIAL** — a good *routing heuristic*,
  not a *capability boundary*. GPT-5.5 plans fine autonomously (73.1% Expert-SWE, 25-hr
  runs); Opus can apply. The real split is **quality/architecture/self-correction (Opus)
  vs speed/efficiency/parallelism/terminal (Codex)**.

## Benchmark table (sourced; harness-dependent)

| Model | SWE-bench Verified | SWE-bench Pro | Terminal-Bench 2.1 | LiveBench | Expert-SWE |
|---|---|---|---|---|---|
| Claude Opus 4.8 | ~88.6% | **69.2%** | 74.6–78.9%* | 77.2% | — |
| GPT-5.5 (Codex) | 87.6–88.7%* | 58.6% | **78.2–83.4%*** | **80.7%** | **73.1%** |

\*Terminal-Bench varies by harness: raw model GPT-5.5 78.2% / Opus 74.6%; with Codex-CLI
harness GPT-5.5 = 83.4%, with Claude-Code harness Opus = 78.9%. Per source [12], harness
engineering explains most of the gap — "harness matters more than model for CLI work."

## Codex (GPT-5.5) is best at

- Terminal / shell / DevOps loops — Terminal-Bench lead [1][5][12]
- Token efficiency (≈3.35× fewer output tokens/task) and ~50% faster runtime [4]
- Long-horizon autonomous parallel runs (demonstrated 25 hr, ~13M tokens, ~30K LOC) [1][13]
- Mechanical, well-specified tasks: bug fixes, migrations, overnight batch, PR-from-issue [6][7]
- Catching subtle low-level bugs — "fewer off-by-one errors and race conditions" [9]
- Multi-agent cloud orchestration with native worktrees / sandbox [8]
- Cost-per-completed-task (lower token volume offsets the $30/M vs $25/M output price) [4][5]

## Claude Opus 4.8 is best at

- Real-world GitHub issue resolution — SWE-bench Pro +10.6 pts [3][5][10]
- Repository-scale understanding + multi-file refactors / migrations [2][5]
- Frontend/app code *quality* — wins blind code-quality reviews even though 65% of devs
  prefer Codex for daily *convenience* [3]
- Self-correction / code honesty — "4× less likely to let flawed code pass"; pushes back
  on unsound plans [2][4]
- Planning & orchestration — routed to the "Planning/Coordination" slot in multi-model
  guides [8][9]
- Long-context (GraphWalks 1M: 68.1% vs 45.4%) [4]
- Convention adherence (honors CLAUDE.md / project standards; doesn't restart cold) [6]

## "Codex = apply / Opus = think": PARTIAL

**For:** practitioner hybrids consistently put Opus on planning and Codex on execution —
"Claude plans → Codex executes → Claude reviews" [6][9]; Augment routes Opus to
Planning/Coordination [8]; Composio splits "Codex = terminal/CLI, Opus = complex app/
frontend" [4]; Anthropic's own language for Opus is planner-shaped [2].

**Against (why it oversimplifies):** GPT-5.5 scores 73.1% on Expert-SWE (≈20-hr human
tasks needing sustained planning) [1]; Codex has its own Plan Mode / PLANS.md and multi-hour
autonomous runs [1][13]; "Codex code straight up has fewer bugs" = real cognitive work, not
diff-application [9]; some guides put *Sonnet* (a cheaper Claude) — not Codex — in the
implement slot, suggesting "apply" really means "cheaper model," not "Codex specifically" [8].

**Synthesis:** keep it as a routing heuristic; don't mistake it for a ceiling. Route by
*what matters for the task* (quality/architecture → Opus; speed/efficiency/terminal/parallel
→ Codex), not by a hard think-vs-apply wall.

## Cost / speed / context

| Dimension | Opus 4.8 | GPT-5.5 |
|---|---|---|
| Input / output price | $5/M · **$25/M** | $5/M · $30/M |
| Output verbosity | ≈3.35× more/task | baseline |
| Runtime (same task) | ~2× wall-clock | **~50% faster** |
| Effective cost/task | higher (verbosity; one build cited $28 [10]) | **lower** (fewer tokens) |
| Context | ~1M in / 128K out | ~1M in / 128K out (effective sometimes lower) |

## Failure modes

- **Codex:** foreign-to-project style, no learning across stateless sessions [6][9];
  context staleness when main moves [6]; long-run stalls / terminal hangs; occasional
  hallucinated library args [research]; some TypeScript errors [4].
- **Opus:** verbosity → expensive/slow, drains usage 5–10× faster than Sonnet [3][4];
  can freeze on some algorithmic tasks (regex 58+ min [10]); sometimes edits code unprompted
  when it reads a question as disagreement [3]; can add components but miss the wiring
  (e.g. not mounting a React component into `<App>`) [9].

## Recommended division of labor

**Route to Codex (GPT-5.5):** terminal/shell/DevOps; parallel background batch (multi-PR,
multi-issue overnight); well-specified independently-testable mechanical tasks (migrations,
scaffolding, boilerplate); CLI-heavy git/build work; cost-sensitive high-volume execution;
**second-opinion review for subtle correctness bugs** (off-by-one, races).

**Keep on Opus 4.8:** architecture & planning; ambiguous-requirement decomposition;
multi-file refactors / codebase-scale migrations; frontend/UI quality; self-review &
auditing; convention-aware work; unclear-root-cause debugging; multi-agent orchestration
(Opus as coordinator spawning Sonnet/Haiku).

**Cross-check (high value):** Opus plans → Codex executes → Opus reviews for style/architecture
[6][9]; and/or Codex reviews Opus output for low-level bugs while Opus reviews for design [9].
This is exactly the anti-hall TRIO Critic seat (Codex) + Reviewer/Auditor (Claude) pattern.

## Uncertain / not found

- Aider Polyglot for Opus **4.8** (only 4.5 = 89.4% found); LiveCodeBench for this exact pair;
  a single authoritative GPT-5.5 SWE-bench Verified number (OpenAI page 403'd, range 87.6–88.7%);
  algorithmic/competitive-programming head-to-head; Reddit/HN consensus (no thread signal).

## Sources

1. [OFFICIAL] Introducing GPT-5.5 — OpenAI — https://openai.com/index/introducing-gpt-5-5/
2. [OFFICIAL] Introducing Claude Opus 4.8 — Anthropic — https://www.anthropic.com/news/claude-opus-4-8
3. Claude Code vs Codex: 100+ Hours — Composio — https://composio.dev/content/claude-code-vs-openai-codex
4. Opus 4.8 vs GPT-5.5 Agentic Coding — Composio — https://composio.dev/content/opus-vs-gpt
5. Best AI Model for Coding (Jun 2026) — MorphLLM — https://www.morphllm.com/best-ai-model-for-coding
6. Codex vs Claude Code: The Honest Comparison — dev.to — https://dev.to/pockit_tools/openai-codex-vs-claude-code-in-2026-the-honest-comparison-nobodys-making-22c1
7. The Code Agent Orchestra — Addy Osmani — https://addyosmani.com/blog/code-agent-orchestra/
8. AI Model Routing Guide — Augment Code — https://www.augmentcode.com/guides/ai-model-routing-guide
9. Coding Agents in Feb 2026 — calv.info — https://calv.info/agents-feb-2026
10. Opus 4.8 vs GPT-5.5 — DataCamp — https://www.datacamp.com/blog/claude-opus-4-8-vs-gpt-5-5
11. Opus 4.8 vs GPT-5.5 compare — llm-stats — https://llm-stats.com/models/compare/claude-opus-4-8-vs-gpt-5.5
12. Terminal-Bench 2.1 June 2026 Landscape — codex.danielvaughan.com — https://codex.danielvaughan.com/2026/06/11/terminal-bench-2-1-june-2026-benchmark-landscape-codex-cli-harness-engineering-model-scores/
13. GPT-5.5 masters agentic coding 82.7% — Interesting Engineering — https://interestingengineering.com/ai-robotics/opanai-gpt-5-5-agentic-coding-gains

_Compiled 2026-06-29 from a background research sweep; numbers are sourced, not re-run in-repo._
