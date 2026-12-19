# Engineering audit and stabilization plan · 2026-12-19

**Review scope and release status.** [PR 1478](https://github.com/talas9/anti-hall/pull/1478)
fixes silent selection, pause recovery, exit recording and test isolation.
All 15 original failures passed final integration. The final run passed
5,340 executions (5,285 distinct tests). Hosted validation remains blocked.
See [Phase 2 evidence](#phase-2-decisions-and-verification) for the current
results and [development guide](DEVELOPMENT.md) for the commands.

## Independent observations

The clean launch tree and remote dev were `2409d1fcc816913bdc1907d5a3c969c2e43e3e8b`.
The local origin/main reference was `ea0d2eee71a605babe4b98cd8d07a169a6d6d103`.
Their tree diff covered 142 files (+4,581/−584). The five latest open PRs inspected
were dependency changes into dev. #1469 merged the weekly stop change. No updates
to running installations, settings, branch protections or workflow activation were made.

The four initial investigations covered Cargo, Actions, runtime health and agent
instructions. The local runner was inspected separately. Preliminary observations
were recorded before consolidating the prior findings. Cargo selected the root
alone. The lane combined every request into a single optional filter. The Actions
matrix split execution after three builds. A failed cooldown write and a successful
trip log could disagree about whether a pause existed. The entry catalog attempted
to reconstruct current settings from legacy JavaScript. These observations led to
the following tests and decisions. No live crash dump or customer trace was available.

## Findings register and roadmap

IDs 01–13 match the previous audit. Higher IDs are independent findings,
including regressions caught during this work. P0 means correctness or protection, P1 affects daily
delivery and P2 requires a measured case before more investment. Effort is a relative
estimate (S localized, M cross-file, L cross-system). Frequency describes the trigger,
not an estimated failure rate. Build and workflow findings have no demonstrated
production runtime impact. Unless specified, roll back one focused commit, retain the
reproducer and rerun the indicated check. Never roll back a guard correction without
an equivalent protection. Commands run from the root unless marked engine. Run all Cargo measurements below from ah-engine.
Confidence is high for the reproduced behavior, source paths and recorded timings.
The magnitude of future savings, recurrence rates and causes of untraced failures
remain unknown. The status column distinguishes the local evidence from release
and hosted validation.

| ID · verdict · priority/effort | Evidence, cause and impact | Decision, dependency and acceptance check | Status |
|---|---|---|---|
| 01 Testing · confirmed · P0/M | Reproduced. Every root-only lane missed member binaries. A valid union arm also concealed empty requests. See discovery below. | Require nonempty nextest runs per module in scripts/lane-tests.sh. Use the owning library for immediate feedback. With nextest run `ah-engine/scripts/test-selection.sh`. All four store modules and explicit schedule must run and all three empty requests must fail. | Original 37 module tests and 3 empty requests verified on macOS. Added affected verification and explicit package lanes below |
| 13 Runtime · partially confirmed · P0/M | Reproduced launcher shortcut in ah-launcher/src/launcher.rs with simultaneous slow and pause markers. A call never reached the engine. #1441 also describes an unwritable pause stamp. No unexplained process death reproduced. | Test edge_cases and reliability independently with scratch state. Verify the client decides on pause and holds a retry after a failed write. Keep normal slow and down behavior. See incident record. | Implemented, see incident record |
| 05 CI · confirmed · P1/M | High confidence from workflow and nine successful jobs. Each code PR compiled all test binaries and the launcher three times. Earlier path checks also disagreed on skips. | One archive and launcher per attempt, three test consumers. Require pinned nextest, matching identity and all partitions passing. Run `bash .github/scripts/quick-select-test.sh` and `actionlint .github/workflows/ah-engine.yml`. Compare run cost on reactivation. Roll back distribution if transfer or compatibility negates benefit. | Implemented. Dispatch forces full and enabling all PR and push events is outside the authorized scope |
| 02 Builds · confirmed · P1/S | ah-engine/test.sh selects release by default. Even the fast bulk path runs release clippy, docs and the optimized reload probe. Every full invocation can pay for multiple profiles. | Route local edits to `./dev check ah-store`, `./dev test ah-store budget`. Keep release-only memory evidence and scripts/build.sh shipping checks. Accept only if focused runs avoid compiling the root and release targets. | Implemented, see timings |
| 07 Reliability · partial · P1/M | #1386 records the same tree passing 48501427211 and failing 48514510168. Five items marked addressed, no_node UserPromptSubmit/devswarm-primary open. Frequency unknown. | Isolate no_node on matched macOS hardware with launcher and production budgets. Capture first failing event and process status. Reproduce before changing tests. Require an actual guard answer, see #1374. | The two hook surfaces passed locally. Intermittent cause still open. See the separate supervisor result below |
| 08 Agent workflow · confirmed mechanism · P1/S | AGENTS required a worker even for a bounded operation. That adds a handoff for each such request. Cost per handoff unmeasured. | Proportional repository workflow, shared engine skills, compact generated index. Run `node tools/gen-agents-catalog.js --check`. Respect stronger host rules. | Verified catalog. CU benefit unknown |
| 09 Context · default already fixed · P1/S | #1427 historical four replacements per hour. Runtime ctxbudget.toml set_ah_ws_max_tokens defaults to zero. Legacy settings-schema.js exported 150000 into AGENTS. | Link the runtime sources directly. Inspect explicit workspace overrides only with permission. Never infer installed settings from a checkout. | Verified source. Installed behavior unobserved |
| 11 Isolation · confirmed · P1/S | .cargo/config.toml forces the checkout plugin, raises interpreter CPU budget to 500 ms and child multiplier to 5. Ambient CLAUDE_CONFIG_DIR can still select a host profile. | Preserve fixture limits. Use scratch HOME and unset inherited profile variables. Test the built binary outside Cargo with actual defaults before shipping. | Verified release scratch hooks with no Cargo timing overrides. Installed parity pending |
| 03 Generation · confirmed mechanism · P2/S | build.rs watches src roots, crates and build_support. keyscan derives global typed keys. buildver watches HEAD/ref and incorporates dirty state. required_keys.rs is rewritten. | Keep global compatibility checks. Compare fingerprint reasons and elapsed recompilation before narrowing watches. A content comparison alone cannot prevent Cargo invalidation. Require a new or removed key to change the schema. | Deferred, no isolated downstream saving demonstrated |
| 04 Coupling · partially confirmed · P2/L | Metadata gives 17 packages including root, 15 direct internal root dependencies. Shared test-hooks and facade make broad invalidation possible. | Keep the split. Use `cargo tree --workspace -e features` and `cargo tree -i ah-store --workspace` in engine before moving APIs. Require faster repeated edits with identical coverage. | Graph verified. Further split optional |
| 06 CI events · confirmed · P2/L | ah-engine.yml selects full on main PR and push. A matching source tree can still have a different toolchain, event, fixture or trust context. | Retain independent main validation. Reconsider only with trusted tree and environment attestation plus post-merge smoke. Verify both aggregate results on a real merge. | Deferred for integrity and disabled CI |
| 10 Scheduling · refuted as defect · P2/S | Workflow header records owner disabling schedules 2026-12-03. Dormant conditions do not create a schedule. | Preserve owner choice. Verify via `gh workflow list --all`. Require explicit authorization to activate. | No change needed |
| 12 Measurement · confirmed historical, current evidence partial · P1/S | The 2026-10-25 guide measured a different build and parallelism. Current cold-path native cost dominates the first check. | Compare repeated same-command medians with scripts/measure.sh. Never extrapolate local timings to hosted CI. | Partial measurements below |
| 14 Defaults · confirmed · P1/S | The bootstrap index test compared a release-pinned copy to a newer editable file on every run. See the incident record. | Match the release digest and retain four doctor pins. Run `./dev it defaults_failover`. | 12/12 passed |
| 15 Recovery · reproduced · P0/S | While testing 13, a failed launch left the digest in rollback.request. A matching digest alone stopped later trip retries, even after fixing the launcher. | Bound duplicate suppression by the restart marker interval. Check retry, immediate duplicate and replacement in reliability. Keep the independent SessionStart recovery path. | Three recovery tests passed including a restored launcher |
| 16 Isolation · confirmed · P1/S | Without nextest, test.sh ran global environment mutations in one process. scripts/build.sh --checks took that path even with nextest. | Require nextest, retain doctests and release memory gate, provision guide and lock-update workflows. Verify missing-tool exit 2 and all-tests filter in checks. | Shell fixtures passed. Full shipping build pending |
| 17 Mutation discovery · confirmed · P2/S | scripts/mutants.sh hardcoded the former src/checks directory. Both documented examples failed discovery after the split. | Select one owning member or fail. Run scripts/mutants.sh with git or emit_dedupe and --list from ah-engine. | Both real lists nonempty. Unknown module returned 2. No mutation score measured |
| 18 CI contract · confirmed · P1/S | A late-page full-ci label or docs skip could bypass an explicit full request. Skipping doc-check could satisfy the aggregate. | Paginate labels, prioritize full-ci, require expected guide checks. Exercise selection and the tests-passed shell with mocked needs. | Five result combinations verified locally. Hosted run pending |
| 19 Workspace reminders · confirmed · P1/S | dsact/tests.rs expected a destructive-checkout host’s command on an ordinary workspace. The action script checks removesCheckout. | Exercise mesh and workspace command suffixes separately, preserving cadence and no action. Run `./dev test ah-engine dsact::tests::dsx`. | Both branches passed |
| 20 Timing and metrics · confirmed · P1/S | Unoptimized quick failed on grace, AFK lock time, the handover metric and Stop latency. See below for evidence and uncertainty. | Keep original budgets. Measure the request separately from setup. Assert the earliest configured handover threshold. | Four isolated cases passed |
| 21 Exit history · reproduced · P1/M | A contended writer can lose diagnostic rows when a sync exceeds health.exit_lock_wait_ms. No evidence of an unlocked overwrite. | Keep the blocking 16-PID test. Reproduce with `./dev test ah-core health::exits` and inspect elapsed append times and captured diagnostics. Individual sync timings require instrumentation. See below. | Sync moved outside the lock, guarded publication and conflict tests passed. See final comparison |
| 22 Host CLI isolation · confirmed · P0/S | Selecting the original test-fast profile for local quick tests disabled ah-harness/src/hcguard.rs auto mode and omitted its four Unix tests. The profile inherits release. | Keep debug assertions in ah-harness and ah-scan in test-fast. From ah-engine run `cargo nextest run --locked --cargo-profile test-fast -p ah-harness --lib -E 'test(/^hcguard::/)' --no-tests=fail`. Require all four cases. Verify fixture identity with advisor_mode and agent_cli too. | Four tests passed in test-fast (0.695 s test time) |
| 23 Seeded test script · reproduced · P0/S | Changing ah-engine/test.sh left its old digest in defaults/dispatch.toml. The script lost its trusted classification in the optimized run. | Review the runner, refresh only its exact pin and regenerate. Require capacity_hold_trusts_a_script_by_path_and_content_hash_only to accept the original and reject an edit or another path. Keep the script and pin together on rollback. | Pin restored in 75a569a71. Original path and edit regression passed. Regen check passed. |
| 24 Context fixtures · reproduced · P1/S | The base expected an ordinary Read to pass at 190k in a 200k window. The script already limited late reads. Case 37 in the precompact corpus expected an automatic compact to pass despite the independent auto_rotate_e2e contract. | Check the Read both between the 147,000 hard stop and 156,500 latest rotation and beyond it. Require refusal code 2 and retain the 41-sample timing budget. Change only the automatic golden verdict. Run fresh_pretool_call_path_cost, handover_and_budget_scripts_match_their_compiled_ports and the auto-compact integration test. | Pretool passed. Precompact 90/90. Limit samples corrected. Group still red on auto-handover, see below |
| 25 Legacy context contracts · reproduced · P1/M | Quick found 96/378 pause-nag and 186/518 compact-advice mismatches, including changes in decisions and files. See verification below. | Compare each changed decision, message and write to the approved behavior before updating any corpus. Require both scripts to agree with the reviewed cases. | Reconciled against approved policy. All three groups passed with four dedicated regressions |
| 26 GitHub rule output · reproduced · P1/S | Commit f02bee609 added head to ghPulls. All 17 non-null recorded pulls lacked the field. | Add the missing empty head to those expected objects and a separate open-vs-closed head selection. Run gh_rt_rules_script_matches_the_compiled_rules. | All 2,173 rule cases passed |
| 27 Readiness and caller identity · observed · P1/M | Fourteen daemon-related cases and three rotation tests failed in the partial optimized run. See evidence below. | Measure a single launch, status and first answer with the same profiles. Validate owner-only calls through the supported harness. Keep existing policy and deadlines. | Resolved one release cold-start failure. Workspace starts and unresolved refusals verified, see Phase 2 |
| 28 Script corpus latency · measured · P1/M | One merge-side-pick test timed out after 300 s for 4,751 cases. | Record per-case progress and setup vs execution costs. Require the same complete corpus within the existing budget. | Completed in 58.442s and 152.237s in the two phases, original time limit |
| 29 Policy suite · reproduced · P1/M | Real selection smoke surfaced failures in offline dependency discovery, manual docs, three source rules and seven no_node runs. | Fix docs, prepare the locked Linux graph and isolate readiness. Preserve error, memory and environment checks. Reproduce with ah-engine/scripts/test-selection.sh. | All three fixed with no cap increases. Optimized policy passed 70/70 |
| 30 Window notice · reproduced · P1/S | 73-state.js marked all estimated token usage as a guessed 200k window except inferred 1M. An explicit 1M window got the wrong explanation. | Label only guessed or inferred windows. Keep thresholds untouched. Test the same 900k input with and without an explicit window. | Explicit and inferred notice regression passed |

### Dependency boundaries and build paths

Internal normal edges at baseline from `cargo metadata --locked --no-deps --format-version 1`
in ah-engine. The last column counts direct internal consumers. For complete resolved
external and platform-specific edges omit `--no-deps`, then inspect `cargo tree -d`.
The lockfiles remain authoritative for versions.

| Package | Direct workspace dependencies | Consumers |
|---|---|---:|
|ah-agents|ah-core, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-scan, ah-script, ah-shellwords, ah-store, ah-tasks|4|
|ah-checks|ah-agents, ah-core, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-scan, ah-script, ah-shellwords, ah-store, ah-tasks|3|
|ah-core|ah-installrec, ah-loadscale, ah-shellwords|13|
|ah-daemon|ah-agents, ah-checks, ah-core, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-ops, ah-scan, ah-script, ah-shellwords, ah-store, ah-tasks|1|
|ah-engine|ah-agents, ah-checks, ah-core, ah-daemon, ah-harness, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-ops, ah-scan, ah-script, ah-shellwords, ah-store, ah-tasks|0|
|ah-harness|ah-core, ah-loadscale, ah-shellwords|3|
|ah-installrec||2|
|ah-ipc|ah-core, ah-loadscale, ah-scan, ah-shellwords, ah-store|8|
|ah-jev|ah-core, ah-loadscale, ah-scan, ah-shellwords, ah-store|8|
|ah-loadscale||14|
|ah-mesh|ah-core, ah-harness, ah-ipc, ah-jev, ah-loadscale, ah-scan, ah-shellwords, ah-store|7|
|ah-ops|ah-agents, ah-checks, ah-core, ah-installrec, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-scan, ah-script, ah-shellwords, ah-store, ah-tasks|2|
|ah-scan|ah-core, ah-harness, ah-loadscale, ah-shellwords, ah-store|10|
|ah-script|ah-core, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-scan, ah-shellwords, ah-store, ah-tasks|5|
|ah-shellwords||14|
|ah-store|ah-core, ah-loadscale, ah-shellwords|11|
|ah-tasks|ah-core, ah-ipc, ah-jev, ah-loadscale, ah-mesh, ah-scan, ah-shellwords, ah-store|6|

The root combines dispatch, CLI, schema generation and the integration harness.
Dev dependencies enable member test-hooks. Building a member alone can require a
different feature graph and a first compile even after the workspace is warm.
The split allows a small library check. It cannot isolate changes to shared
foundations or eliminate the global schema check. Keep new integration cases in
tests/it unless they need a separate allocator or process. No evidence here
attributes a material cost to a specific glob export, generic, proc macro or
duplicate transitive version. No crate, dependency or linker change is justified.

ah-launcher builds ah-hook separately with ah-shellwords, ah-loadscale and
ah-installrec. ah-web has a separate manifest with ah-web-proto, axum and Tokio.
An engine workspace check alone covers neither product. Preserve the shared
build_support/buildver.rs version contract. Local edits use Cargo dev/test.
test-fast adds incremental compilation to the optimized non-LTO test configuration.
It retains debug assertions in ah-harness for the host CLI guard and in
ah-scan for the fixture identity specified in primary_proof.chain_detect.
The intermediate profile protected the CLI but still asked the real agent’s
harness for its workspace, which the guard refused. A failing advisor fixture
recorded an unavailable lookup and exit 77. In a focused rerun with the ah-scan assertion
override, both advisor cases, agent CLI metrics, the Git block and
all four host guard tests passed (8/8). Explicit chain detection remains
available. The release and ci-test profiles are unchanged. Do not infer guard activation from an optimized
profile's name. Use isolated homes and stub CLIs for tests.
ci-test uses 16 codegen units without LTO. release-fast uses thin LTO for local
integration. Profiling retains symbols. Shipping release uses fat LTO and one
codegen unit. scripts/build.sh handles target selection, remapping Rust and C
paths, test-hook checks and symbols. Keep build directories separate by worktree.
Do not switch targets or RUSTFLAGS between samples. Keep install, update,
distribution and rollback tests on isolated fixtures with the actual launcher.

## Measurement record

Apple M4 Max arm64, Darwin 27.2.0, rustc 1.99.0 b940084d7, cargo-nextest
0.9.146. One worktree target, scratch HOME, explicit Cargo home, two build jobs,
shared lock, nice 19. Other host load was uncontrolled. No Linux comparison.
Initial timings are single observations, without a deliberate clean. Repeat
measurements exclude queue time when the lock wraps the measuring script.

| Observation | Wall or test time | Evidence and limits |
|---|---:|---|
| Baseline workspace check, then no change | 87.27 s / 0.46 s | `cargo check --workspace --timings`, 125 units initially, peak RSS 851,836,928 / 60,604,416 B. Native jemalloc build script 60.24 s, ah-mesh 7.12 s, ah-ops 3.82 s, SQLite 3.29 s, QuickJS 2.94 s. Unit times overlap. |
| Baseline workspace lib discovery | 159.62 s | `cargo nextest list --workspace --lib --message-format json`, 3,238 tests in 17 binaries. Omitting --workspace gave 776 in one. Difference 2,462 undiscovered by that root-only command, before profile filtering. |
| Explicit baseline library lane | 11.39 s total / 11.127 s tests | 17 passed. The schedule module's 20 tests were deliberately excluded. |
| New selection smoke, first pass | 210.18 s | 4 budget, 3 backup, 7 funnel, 3 maintain, 20 schedule passed. Mixed request ran 4 budget tests then rejected unknown. Unknown unit and excluded schedule lane also returned 4. This exercises multiple feature graphs and negative cases. |
| First mixed check / first store check | 8.90 s / 22.45 s | New commands. A package switch incurred compilation. No speedup inferred. |
| Store check | 0.070 s (0.060–1.480) | `./dev check ah-store` |
| Focused unit | 2.270 s (2.260–5.130) | `./dev test ah-store budget`, 4 passed per sample, 152 skipped. Median test time 2.038 s. |
| Focused integration | 2.850 s (2.520–10.580) | `./dev it reference`, 3 passed per sample, 2,249 skipped. Median test time 2.289 s. |
| Workspace check | 0.150 s (0.070–4.700) | `cargo check --locked --workspace` in ah-engine. |

The last four rows are medians with full ranges from three sequential runs each
at `a6f467dd99ae79f6d5e235b2c698ca3ee2f09ebd` with the bootstrap test change and
documentation drafts present. The target had already been used. The first run
in each series included 1.42, 2.34, 6.64 and 4.67 seconds of Cargo work respectively.
Subsequent Cargo steps took 0.03–0.12 seconds. The first budget command on the
original root-only path could report success without executing those four tests.
A zero-test result supplies no valid baseline for test latency.

The second selection smoke at `b611acc7b` with the client lint correction ran
37 tests across five modules, ran four budget cases again in the mixed request
and rejected all three empty selections (nextest exit 4). The mixed case reached
the second selector. The script itself exited 0.

**Current policy results (29).** After lane aggregation, the five module checks
passed again (37/37), the unknown unit selector failed with 4, and the mixed
lane recorded budget 0, unknown 4, excluded schedule 4, then policy 100. The
policy run passed 58/70 in 397.946 s. The outer smoke therefore exited 1.
This was the intended precedence for a real test failure over an empty filter.
It does not establish a passing policy suite.

* Offline Linux dependency counting lacked inotify 0.11.5. For a new cache
  first run `cargo fetch --locked --target x86_64-unknown-linux-gnu` in ah-engine.
  The fetch succeeded. All three dependency checks then passed.
* The manual guide omitted the chain-of-command guard, its defaults file and
  three counters. Added them from the registry and generated reference. All four guide checks passed.
* The indexing count was 2,163 vs a cap of 2,108. The memory check flagged
  LAST_ASK in primproof.rs. The process-environment check flagged src/agents/live.rs.
  Inspect the access sites and bounds with the respective maintainers. Preserve
  the ceilings and require an explicit justification for any exception.
  The two flagged files, checks and allowlist match origin/dev. Applying the
  existing indexing scanner to every changed non-test Rust source it visits
  gave the same counts on both revisions (health 6, dispatch/native 6,
  client 0, binguard 0). The 55-site excess was already present by this
  comparison. No threshold or allowlist was relaxed.
* Seven no_node cases timed out waiting for a socket **and** a parseable
  daemon.run marker. They never reached dispatch. This differs from the
  historical #1386 missing answer. In a single-test diagnostic run the marker
  was the live child PID, the expected socket was absent under /tmp, and a
  socket with the same basename existed under the macOS user temp directory.
  paths::socket_in uses raw TMPDIR or /tmp for long paths. The fixture had
  provided the child with temp_dir() even when TMPDIR was absent. Pass the
  original value only when set, including fallback cleanup. Preserve the
  90-second budget and both host dispatch probes. The corrected policy run
  passed 67/70 in 145.219 s including every no_node test with TMPDIR unset.
  The daemon case passed again with an explicit TMPDIR (26.977 s). The three
  remaining failures were the source checks above. The outer launcher used
  env -i without TMPDIR for the first pass. The explicit control used a private
  TMPDIR and did not record whether the short socket path was necessary.
  The combined smoke will
  continue to return a failure until policy passes.

Use `ah-engine/scripts/measure.sh 3 ./dev test ah-store budget` with the pinned
compiler on PATH. Each invocation writes git state, command, platform, rustc,
per-run logs and wall/CPU times to a new temporary directory. It stops on failure.
For a true clean sample start with an empty disposable target on a suitable host.
Use one initial invocation, then three warm samples. In a disposable checkout
measure a single comment edit separately in ah-daemon, ah-core, src/lib.rs and
tests/it/reference.rs, rerunning the same check or integration command after
each edit. Repeat with just a defaults TOML, plugin logic or documentation change.
Collect the Cargo timing report and fingerprint reasons for each case. Compare a
shared queue's wait separately from build time. Do not manufacture contention on
a shared development machine or install into the active profile.

**Warm edit measurements.** Three single-comment edits per row at
`b9d3170f1a44303b3b8bfdca61346dfccd6c8035` with the pending harness,
script and fixture changes. One prime, then timed
`cargo check --locked --workspace --tests --message-format=json` runs.
Each iteration changed the comment, then each group restored and checked
the exact original bytes before the next group. Counts are non-fresh Cargo
compiler artifacts (targets, including test targets), not unique crates.
These checks did not link or run the tests.

| Changed input | Median wall seconds | Range | Rebuilt targets |
|---|---:|---:|---:|
| No change | 0.100 | 0.095–0.104 | 0 |
| docs/DEVELOPMENT.md | 0.097 | 0.096–0.097 | 0 |
| Plugin afk-mode.js | 0.097 | 0.095–0.099 | 0 |
| Plugin defaults/engine.toml | 1.865 | 1.701–2.012 | 11 |
| tests/it/reference.rs | 1.499 | 1.486–1.553 | 1 |
| ah-daemon/src/lib.rs | 2.599 | 2.598–3.024 | 25 |
| Engine src/lib.rs | 3.062 | 2.551–3.080 | 23 |
| ah-core/src/lib.rs | 5.889 | 5.657–6.710 | 49 |

The broad rebuild on a core change is measurable. A comment in plugin logic
rebuilds nothing here, so a Rust check cannot verify its behavior. Run the
relevant script fixtures. These measurements do not isolate the contribution
of key scanning or version embedding from ordinary Cargo dependency edges.

Concurrent lanes, clean release, full deterministic suite,
installation/restart and hosted after-times remain unmeasured here. The launch
limits excluded additional clones, concurrent heavyweight builds and live installs.
The single initial sample, package changes and warm measurements are different
workloads. These results establish which tests ran and where time went. They cannot establish a general speedup.

## CI economics and test placement

Actions job step timestamps from `gh api "repos/talas9/anti-hall/actions/runs/RUN_ID/jobs?per_page=100"`.
Three successful historical quick runs, totals across three macOS partitions each.

| Run | Compile tests | Execute tests | Aggregate job time |
|---|---:|---:|---:|
| 48997793833 | 39m58s | 37m19s | 82m16s |
| 48992338666 | 38m19s | 37m54s | 80m18s |
| 48987871916 | 26m46s | 26m11s | 56m42s |

Median aggregate compile 38m19s. Eliminating two equal builds would remove about
25m33s of that median **before** compression, transfer, extraction and extra job
startup. This is an estimate. No dollar, billing, cache hit or net time claim.
Summed execution alone exceeded 30 minutes in two samples. All three exceeded that budget with one representative compile added.
In 48997793833 compile took 12m48s–14m14s per worker and execution 12m16s–12m43s.
The new critical path adds archive transfer. Keep it only if the first hosted
comparison preserves coverage, stays inside each job budget and lowers runner time.
The same-run artifact is bound to commit, host, architecture, absolute checkout
path and compiler/nextest versions. Keep permissions read-only. Never use an
untrusted PR bundle for a release. On a rerun after artifact expiry rerun the producer too.

The local archive probe used the test profile, ah-store and ah-engine libraries
and the it target. It archived 78 files in 0.74 s, extracted them into a new
directory in 3.15 s and passed both selected tests in hash partition 1/3.
The extracted engine returned success for `version`. The original target was
still present. This verifies archive handling on one host only. A hosted run
must also prove the embedded absolute paths work on a fresh consumer.

In a 40-run engine sample 22 were cancelled, 11 failed and seven succeeded.
These are outcomes, not a flake rate. Cache restore steps took 1–3 s in the
sampled successes. Actual hit rates and cost per successful merge are unknown.
The failed main run 48514510168 spent 88m14s in its Rust job and 5m27s in no-node.
Issue #1386 lists cold starts, review memory, CPU progress, heartbeat classification,
command timeout and no-node response. A checked issue item does not prove current
determinism. The ci/quick profiles still contain targeted retry overrides. Keep
first failures visible and remove an override only after cause-specific evidence.

| Verification owner | When and why |
|---|---|
| Member crates | Unit, property and component behavior on edits. Extend with regression cases for confirmed failures. |
| Root tests/it, no_node and policy | Integration, launcher contracts, documentation, generated artifacts, configuration, dependency and layering ratchets. Run affected modules on a lane. Source scans catch forbidden inputs but cannot prove behavior. |
| Launcher, daemon and IPC | End-to-end startup, response, fallback, cancellation, compatibility and crash holds on related changes. Isolate sockets, HOME and PIDs. |
| Integration and release owner | Full profiles, shell/bootstrap, installation, update, rollback, parity and distribution. Recheck optimized runtime constraints outside Cargo. |
| Engineering maintenance | On authorized quiet runs isolate benchmarks, memory, soak, stress, fuzz, extended property and compatibility work. No new quarantine or scheduling. |

At inspection Actions listed the engine, bins, dependency, fuzz and nightly
workflows as manually disabled. Release, privacy scan, PR source and Pages were
active. Release automation cannot rely on a disabled engine gate. Require explicit
suite evidence before release. No release or ruleset change belongs to this PR.

## Runtime diagnostics

#1441 concerns the behavior during a pause. It does not explain the original
daemon deaths. With both slow and pause markers, the original launcher skipped
the engine and passed the fixture unchecked. The launcher now delegates to the
client whenever the pause marker is fresh. In a separate scratch test an
unwritable crashloop.until path produced halt_write_failed, a crashloop judgement,
then client_down with reason no_process. The judgement removed the three seeded
deaths from count_recent_after_trip. The down marker let subsequent clients
skip that check. A wrapper test also returned a generic hold twice. That result
alone did not demonstrate the client retry. The direct regression therefore
checks both calls, the actual pause reason and marker state.

In health.rs only a persisted trip consumes evidence. In client.rs a failed
stamp must not leave an unconditional down shortcut. The replacement check
uses the binary fingerprint before acting on retained deaths. binguard.rs
compares both digest and age when the cooldown is inactive after the write
attempt. A recent request for the same binary suppresses a sequential retry
for client.down_marker_ttl_ms while the pause remains unwritable. A repaired
pause write can still launch a check inside that interval.
That is the existing restart interval, three seconds by default. A missing,
expired or unreadable request timestamp permits another attempt. The guard is best
effort and does not serialize simultaneous clients.

To reproduce 15, make crashloop.until a directory, seed three deaths and
make the scratch bin/ah-hook non-executable. The initial dispatch recorded
spawn_fail. Restore its execute bit, backdate rollback.request to the epoch
and repeat twice. Before correction, all three calls were held but there
was only one request and zero checker launches. The engine retry path was
suppressed for the lifetime of the matching file. The launcher has a
separate SessionStart integrity path.
The protections are bounded by available evidence. If neither logs nor stamps
can be written, there is no guarantee of persistent state between processes.

At `a6f467dd9`, the failed-exchange and confirmed-hang regressions passed,
including the replacement check. The focused ah-core health run passed 36/36.
The launcher edge_cases filter `crash_loop` passed both marker cases. To repeat
the client cases in ah-engine use
`cargo nextest run --locked -j 1 --test it -E 'test(a_failed_crash_loop_stamp)'`.
The first wider integration pass was 19/20. Its single failure was the separate
defaults invariant below. All five hooks_files cases and the reference check passed.

**14 · Bootstrap regression.** The original defaults test
expected every file outside the four doctor pins to match its editable twin.
The base manifest already records a separate pristine/index.toml digest.
`Manifest::render` in crates/ah-core/src/defaults/manifest.rs explicitly adds
`bootstrap::INDEX_FILE`. This made the test fail on every run with those divergent
indexes. The corrected test independently checks the released SHA-256 and retains
the exact four-file doctor comparison. No fallback content was changed for this
fix. `./dev it defaults_failover` passed 12/12 in 19.729 seconds of test time.

Start with a short scratch HOME, private AH_ENGINE_DIR and absolute checkout
AH_ENGINE_PLUGIN_ROOT. Preserve the binary and matching symbols, defaults, revision,
signal, exit code, failure.json, last-crash.json, cli-crash.json, ah-engine.log,
pause and breaker timestamps and lock owner before any reset. Use the scratch
binary's `status --json` and `status --threads` for liveness and queue observations.
Distinguish a client panic, a daemon exit, launcher timeout, process starvation,
script fallback and installer version mismatch. Under #22 compare CPU time and
wall time at matched load, including subprocess waits and scheduler delay.
Run a built binary outside Cargo with AH_ENGINE_SCRIPT_TIME_MS,
AH_ENGINE_SCRIPT_EXEC_SCALE and AH_TEST_TIME_SCALE unset. Bound the request
count, track RSS and outstanding children, and stop only scratch processes.
Capture the first bad payload with secrets removed. Without such a trace the
cause of a reported crash, memory slope or intermittent timeout remains unknown.

### Runtime verification follow-up

The unoptimized workspace quick run selected 5,158 cases. After 1,102 seconds
1,157 had passed and five failed. I interrupted two still executing and replaced
the run with the same quick filter using test-fast. That left 3,994 unstarted
on debug. One script comparison had taken 159.49 seconds. This does not predict
a complete debug wall time.

The first optimized run used the pre-correction test-fast profile, with
the ah-harness automatic CLI guard inactive. With a private HOME and a restricted
PATH the build took 10m43s and selected 5,155 cases across 31 binaries.
This run preceded the guard correction in 5d60211d7 and the script pin update.
It cannot establish the final branch result. All five cases that failed in
the interrupted debug run passed here. Individual optimized cases still
took substantial wall time. The command script comparison took 171.073 s,
the pair-rule oracle 113.009 s and the Git comparison 87.528 s. Isolate
fixture setup, per-case I/O and script CPU before selecting an optimization.
These are test costs, not deployed hook latencies.

The five failures included the command mismatch in 19. For 20, a 50 ms held
check ran past its grace on one pass. A contended AFK call took 752 ms against
a two-budget ceiling of 600 ms. Both passed in isolation before any correction.
The first failure logs cannot distinguish scheduling from initialization cost.
Initialize the interpreter before timing these checks. Preserve the backdated
request and explicitly assert no cap, zero hard time remaining and the exact
grace endpoint. The Stop case took 404.77 ms and 400.83 ms across two failures.
Its timer included creation of a new scratch home and transcript. The revised
case uses a warm home with independent sessions and transcripts, checks both
answers and retains the 20 ms limit for the measured call. For the AFK fixture,
200,000 tokens less 33,500 reserved and a 20,000 gap gives 146,500. This precedes
85% (170,000), so the one expected firing is via tokens. Keep the checks for
one refresh and no duplicate order. No production time budget changed.

**Optimized run and triage.** At 44a9f4cec with the new verify command and the
extra capacity assertion pending, the pre-correction run took 2,432.21 s
including compilation, 1,785.323 s in nextest, peak RSS 1,984,561,152 B
as reported by macOS time. After repeated startup failures I interrupted
this run to isolate the failing modules. Nextest reported 1,567 passed,
26 failed (including the two interrupted cases), one timed out and 3,561
unstarted, with another 362 skipped at selection. Exit 100. These partial
runs cannot establish suite speedup or a green verification result.

The 24 failures before interruption were the exit ring, seeded script,
two context fixtures in 24, three additional script corpora (25 and 26),
ten agent_cli cases, four allocator_and_orphans cases and three auto_rotate_e2e
cases. The merge-side-pick timeout is separate. For a subset covering daemon, rotation and selected script failures with the
current local profile in ah-engine, use `cargo nextest run --locked --workspace --cargo-profile test-fast --profile quick --no-fail-fast --no-tests=fail -j 1 -E 'test(/^agent_cli::|^allocator_and_orphans::|^auto_rotate_e2e::|^(script::tests_golden_e::|script::tests::merge_side_pick_script)/)'`.
Use a private HOME, scratch state and the host's build queue.

A serial test-fast rerun during fixture and harness edits passed the exact script pin, four host guard tests,
pretool cost and GitHub rules. In the grouped handover test emit-dedupe-reset
passed 45/45 and precompact passed 90/90 before limit-conserve-inject showed
7 mismatches in 94 compared cases. The old summary counted 102 input rows,
including eight skipped legacy account seeds. The later corpora in that test did not run.

In 923a9984c the reporter counts actual comparisons and rejects zero. Corrected
seven explicit limit fixtures for an expired five-hour reset, invalid cache
timestamps and a Codex case without a Codex sample. The focused debug run
then compared 94/102 limit cases with zero mismatches. All eight dedicated
account tests passed. The same group failed on 114/231 auto-handover
comparisons, including watched file differences. Leave the discrepancies
visible until verified against the intended context policy. The independent
three-case check of declared and inferred windows, pretool timing and GitHub
rule responses passed. The estimate label correction changes no firing threshold.
The automatic compaction integration test reached a role refusal at
auto_rotate_e2e.rs:338. Both serial readiness controls (short idle exit
and the live memory ledger) failed again. Changing parallelism alone was
insufficient.

For 25, compare tests/golden/auto-handover-pause-nag.jsonl and
compact-advice-guard.jsonl with ctxbudget.toml and the shipped scripts.
The initial comparison examined source only. For the final matched runs and
the effect of the window-label change see below. Case 8 changed from
allow to block. Case 9 supplied a million-token window but the diagnostic
estimated 200k. The expression in cb.fire confused estimating usage with
guessing the window (30). This explains the label only. Case 53 retained a latch despite the matching allow verdict.
Do not regenerate all expected answers from the implementation. First
confirm the window source, then check thresholds, text, latch
state and watched writes independently. For 28, the timeout alone does not
prove a hang or a verdict difference. No zero-match, skip or retry accepted
as a substitute for finishing these cases.

For 27, short_idle_exit_stops_scratch_daemon logged start about 2.42 s after
the spawn attempt, following a 2 s cold-start mark, then late replies.
A readiness timeout does not prove process death. Four allocator tests
reported missing readiness. Three auto-rotate calls failed with exit 77
(owner request or unresolved caller). The optimized profile now uses the documented fixture identity and keeps
the host CLI guard enabled. See the final comparison for the rerun.

**Exit-history diagnosis before 3a6cc29d0 (21).** The first 36/36 health result did not generalize.
A later debug run retained only 3 of 16 exit rows. Per-thread diagnostics
captured a WouldBlock on daemon_exit_ring_lock. Preloading defaults removed
concurrent configuration initialization from the test but did not fix the loss.
With temporary instrumentation around the actual locked append and atomic write,
a single sync_all took 783.787 ms of a 785.035 ms write, longer than the
500 ms wait. Only two rows survived that run. A separate optimized run logged
daemon_exit_ring_lock and retained 9/16. The single slow sync was measured
only in the earlier instrumented run. Consecutive writes can together exhaust
the wait too. The bound limits waiting, not the number of lost records. Capture is rate-limited, so
an empty per-thread error list cannot prove a write succeeded. The trace
identifies the immediate cause of those missed records. It cannot attribute
slow syncs to a specific disk or competing process, or explain daemon deaths.

In `3a6cc29d0`, each writer stages and syncs a complete candidate outside
the flock. It holds the original sibling lock while comparing the prior
snapshot and renaming the candidate. A changed snapshot forces a fresh
candidate containing the winning append. A failed stage leaves existing
history intact. Retention and the status tail follow publication order.
An event timestamp is captured before staging and can precede an earlier
publication. The 500 ms default bounds cumulative lock waiting only. Each
conflict costs another sync, with up to 129 attempts at the default capacity.
A stuck holder, sustained conflicts or filesystem errors can still lose a
record with a diagnostic. No upper bound on disk latency was established.

The 19 atomic and exit tests passed, including an interleaved winning append,
an injected interruption after staging, a stuck lock and the 16-thread race.
An independent scratch probe linked the debug ah-core library with test-hooks,
initialized the test defaults, then released 16 separate processes together via
their stdin pipes. All three trials retained exactly the 16 process IDs and
left no candidate files. The slowest append per trial took 378.646, 366.542
and 402.359 ms. The single-process control took 5.675 ms. These are observed
latencies on one host. The probe did not simulate power loss.

## Verification boundary

The first source checks covered 65341237a. The follow-up preserved the
inferred label on stored hook readings. The new regression failed without
the change, then both direct and stored window tests passed. Clippy, check
and regeneration passed again on that change. Workspace Clippy with all targets
and warnings denied passed. The regeneration check passed. Workspace testing
was deliberately serialized through one build lock. During optimized builds
the selected toolchain also warned that rust-objcopy could not load
libLLVM.dylib for stripping. The tests executed, but those artifacts cannot
be used as shipping evidence. The initial formatting pass
covered 12 changed Rust files. See below for the final set.

## Phase 1 comparison

The last code revision was `367cb1c5b`. On the same Mac, with the shared
lock, Rust 1.99, two jobs, an isolated HOME, TMPDIR=/tmp and a launcher built
from the corresponding revision, `./dev verify` ran all 5,164 selected tests
across 31 binaries. The run took 2,145.46 s including 48.47 s of build time.
Nextest reported 5,149 passed, 15 failed, one slow, zero timeouts and zero
leak warnings. It skipped 362 under the existing selection. No selected test
remained unstarted. The command exited 100.

For the control, use a detached worktree at `2409d1fcc` and separate artifact
paths for each checkout. A discarded attempt reused a compiled ah-core whose
manifest path still pointed at the other tree. The checkout-root tests exposed
it. After clearing affected package artifacts the branch built in the native
target tree and the base used the explicit aarch64-apple-darwin target subdirectory.
Both checkout tests and the new exit regressions ran and passed on the branch.

The first complete run at `7b7aa7ca8` reported 16 failures and two leaky
passes. On the clean base the same 18 test names plus four host guard controls
ran with nextest quick, test-fast, two jobs and command-local Cargo overrides
`profile.test-fast.package.ah-harness.debug-assertions=true` and
`profile.test-fast.package.ah-scan.debug-assertions=true` to match the branch.
The base reproduced both leak warnings and all 16 failing names, with two
different first assertions. A second replay of those 22 selectors from an
unmodified base using Cargo's standard test profile, without the two profile
overrides, also returned 16 failures and six passes including two leak warnings.
All 15 final failing names appear in both replays. The base comparison was
targeted. A complete baseline quick suite was not run.

- The handover group stopped at the stale PreCompact expectation on dev.
  After that unmodified run, selecting only auto-handover in the base test's
  corpus loop reproduced all 114 mismatching IDs out of 231. The temporary
  selection was restored. The branch compared PreCompact 90/90 and limit
  conservation 94/102 without mismatches, then reached that same failure.
- The channel test on dev lacked a chain-of-command case. The branch first
  flagged an automatic refusal in the corrected PreCompact fixture.
  [Claude's PreCompact contract](https://code.claude.com/docs/en/hooks#precompact)
  uses exit 2 for control. It does not promise model delivery of that text.
  `367cb1c5b` distinguishes the exact automatic refusal after combination,
  keeps arbitrary stderr under the ratchet, and exercises the live lead's
  block in a scratch workspace. No offender or unexercised entry was added.
  All four channel tests and eight chain-of-command tests passed.
- Both leaky passes came from fixture child processes. `f3ddbf39e` reaps the
  IPC starter and uses pipe-owned shell readers in the doctor test. Both
  passed without leaks in focused and complete runs.
- The two local profile settings in `5d60211d7` and `7b7aa7ca8` work together.
  A focused base run with only the host guard override passed four guard
  checks but failed both advisor cases, CLI metrics and the Git block. Normal
  base debug passed 8/8. Final branch counts were advisor 97/97, agent CLI
  11/11, allocator 4/4, auto-rotate 83/83, Git checks 68/68 and host guard 4/4.
  The earlier green advisor run with the guard inactive had logged a real
  host workspace lookup. It is unsuitable as evidence of test isolation.

### Original quick failures

Each row below reproduces on dev. The three policy failures are included
in the 15, and the corresponding checks remain enforced. To repeat from
ah-engine, run `cargo nextest run --locked --workspace --profile policy --no-tests=fail --no-fail-fast -j2`
and use the quick command above. Use `AH_GOLDEN_ALL=1` for all mismatch IDs.

| Count | Test group | Evidence |
|---:|---|---|
| 3 | Handover and context scripts | Auto-handover 114/231, pause-nag 96/378, compact advice 186/518. All three failing ID sets match. In 26 pause-nag outputs the reason changed with the window label. All 26 retained the block decision, empty stderr and exit 0. Existing parsing accepts numeric prefixes. |
| 3 | Policy | Indexing 2,163 above 2,108, unregistered LAST_ASK in primproof.rs, environment read in src/agents/live.rs. Both full branch policy runs passed 67/70. The three exact policy selectors also failed together in the base debug run. |
| 1 | daemon_leak_guard | No daemon started before the ceiling in the slash/home temporary-root case. The log does not establish a bind failure. |
| 1 | home_isolation | Cleared environments omit the plugin root in orca_cm_worker.rs and workspace_close.rs. |
| 1 | logic_charwise_concat | Per-character string concatenation in fresh-pretool.js. |
| 2 | task_window | Expected task numbering guidance and owner requirement disagree with output. |
| 1 | workspace_reuse | Worktree-removal fixture returned Allow. |
| 1 | hookcfg | Bash hook order expectation lacks swarm-guard-create. |
| 1 | primproof | Received `refused:not_installed_root` where the fixture expected `refused`. |
| 1 | tests_home_unset | The passwd-home refusal test reported an abandoned script. |

Workspace Clippy with warnings denied passed. Scoped rustfmt passed all 16
changed Rust files. Workspace formatting failed on 27 unchanged files.
All 66 diff locations and contents matched dev after normalizing checkout
paths. No unrelated mass formatting was applied.

Review can proceed with this baseline comparison. Keep release blocked until
the failing contracts, policy, formatting, hosted archive compatibility and
shipping checks are resolved. No deploy, merge, live restart or production
installation test was performed.

## Phase 1 delivery cost

The checked-in entry shrank from 31,876 to 4,311 bytes (86.5%). The former
protocol and orchestration references measured 21,340 bytes and 36,936/10,706
bytes respectively. These documents are separate inputs, not a measured
per-turn total.

For scale, the initial 22 min 6 s audit session through the first handover
reported 24,692,114 cumulative input tokens, including 24,500,035 cached,
and 42,035 output tokens. This leaves 192,079 uncached input tokens by subtraction.
The session recorded 191 tool calls, including 19 agent spawn requests. These
are cumulative session counters, including repeated context. They do not measure
unique prompt size, accepted agent starts, all child usage or billing. There is
no paired token or CU baseline. The goal is fewer repeated reads and handoffs. Measure future changes by task type using prompt, cached and
output token deltas, tool calls, agent launches, correction rounds, queue time and
wall time to accepted change. Count compiler time separately. A one-library change
now goes from ownership check to focused module and payload-level regression.
A daemon change additionally requires caller, launcher and failure-path evidence.

The repository's two authoring skills, engine-lane and engine-debug, share
one source each via the Codex directory links. Claude/OMC and Codex/OMX use
the same commands and evidence. No shipped end-user skill or runtime setting
was changed to alter agent behavior. The short instructions cannot override
a host that still requires delegation or injects a longer global prompt.

## Phase 2 decisions and verification

The baseline above is historical. Follow the current entries below for #1478.
Independent read-only review covered the 53 files from `2409d1fcc` through
`482177534`, split between CI/tooling and runtime/tests/instructions. No
additional confirmed regression in pause handling, rollback suppression,
bounded exit publication, fixture identity, hook order or threshold assertions
was found in that diff. The independent follow-up caught two context issues
during development. Prompt and Stop must agree about stale handovers, and
PreToolUse must normalize a stored window too. Both have sequence regressions.

### Failure disposition

The original list comes from the completed 5,164-test log, cross-checked
against the two dev replays. The first Phase 2 replay overlapped edits to
three source scanners' inputs, so its pass count is unsuitable as a baseline.
Use the focused runs below for post-change evidence.

| Original failure | Classification and correction |
|---|---|
| Indexing | Product debt. Replaying the lexical scanner over the diff from `1e35a032e` reproduced +55. Account usage contributed 14, Codex wait tracking 11 and retirement 12. Check ranges before moving or restoring data, require a JSON object before inserting the reset and use typed optional reads. The unchanged 2,108 cap now passes. |
| Memory registry | Missing policy metadata. LAST_ASK is one optional daemon reply per CLI thread, overwritten on each ask. Registered that precise bound. |
| Process environment | Product defect. Resolve profile registries from the captured request settings. A daemon's ambient profile must not influence a fixture or another request. |
| Daemon leak guard | Product defect exposed by a long checkout. An overlong socket with TMPDIR=/ attempted /anti-hall-501 and failed with OS error 30. Engine and launcher now agree on fallback. Exercise a forced long socket and use a short scratch alias for the passwd-home case. |
| Home isolation | Fixture defect. The workspace already supplied the root indirectly. Make it explicit in the shared command builder and root the fake terminal too. |
| Character concatenation | Product defect. Build decoded literal fragments in an array and join once. |
| Task window (2) | Outdated expectations. Check both the priority grammar and the concrete T-10 P1 example. An ownerless update gets actionable advice. A named owner passes without it. |
| Workspace reuse | Fixture defect. Install the runtime layers before testing harness command guards. Retain the archive instruction and test generic refusal with orchestration reset. Tab closing has its own conditional policy. |
| Hook order and proof (2) | Outdated expectations. Include the shipped Bash swarm guard in sequence. Check the precise refusal reason on an uninstalled root. |
| HOME unset | Product defect. The clearing check read latch state before passwd-home adoption or refusal. Instrumentation captured a writeAtomic error on both task guards. Require the original positive refusal trace for all three guards. |
| Three context groups | Mixed behavior and expectation defects. See the decision table. |

The 85-test run included all 12 non-context failures, retirement, command
fixtures, release routine and profile tests. All passed. The two launcher
socket tests passed. The scanner delta across six changed production files
was −66. This metric counts safe JSON reads too and truncates at the first
test attribute. Treat it as a coarse source ratchet, not a proof of panic
freedom. Keep the cap. An AST-based replacement needs a separately measured
baseline and a review of previously invisible production code.

### Context policy (#25)

Use the [child-window decision](https://github.com/talas9/anti-hall/issues/1427),
[rotation decision](https://github.com/talas9/anti-hall/issues/1442),
`ctxbudget.toml` and the host's actual capabilities. The old recorded 93%
messages and historical 270K ceiling predate those decisions.

| Input or transition | Decision and observable effects |
|---|---|
| Explicit positive decimal Claude window | Use it for stored and transcript readings across prompt, tool and Stop. Recompute the fraction from used tokens. Discard a contradictory percentage without a numerator. Never parse only the numeric prefix of a malformed capacity. |
| Codex rollout | Use the live token count and reported window. Respect its own compact limit and supported rotation surface. |
| Estimated usage | Keep window confidence separate. An explicit 1M is known. Label inferred 1M only when inferred. A guessed 200K percentage alone gives one soft offer, no forced Stop. |
| Crossing | Earliest applicable percentage, configured token cap, explicit child cap and host reserve wins. Defaults are 70%, 400K and no extra child cap. Before host constraints, 200K gives 140K and 1M gives 400K. Keep the configurable gap because a percentage alone cannot guarantee handover room. A large single event can still overshoot. |
| Working or busy | Preserve tasks for continuation. Allow investigation until the late reserve, then keep handover reads and save operations available. A threshold alone never proves a handover exists. |
| Same chat state | One prompt/Stop notice for the same action and urgency. Recompute stale vs current consistently. A changed action or urgency can notify again. Falling below the point re-arms the latch. |
| Saved work | Require a complete handover for this session. Request refresh after subsequent work while space permits. Only a supported chat can rotate automatically. Respect child finish and owner-clear paths. |
| Compact advice | Block premature advice with the configured threshold. Honor compact boundaries, active token triggers, duplicate suppression and OMC deferral. |

The report now compares watched files even if the message differs. Reviewed
changes covered 115 prompt cases (77 file differences), 95 pause cases (55
file differences), and 186 advice cases (one file difference). In the latter
group 185 were only the 93% to 70% substitution. Case 501 is at 70% and no
longer writes a refusal hash. The ten pause blocks removed in the final
comparison all supplied malformed capacity strings. Changes were restricted
to reviewed answer and watched-state fields. The three groups and four
explicit window/chat tests passed together (7/7). The three target corpora
contain 231, 378 and 518 records. The separate limit-conservation corpus
still skips eight legacy account seeds.

### Where the time goes

The 5,164 original nextest results sum to 4,190.57 test seconds over 2,096.05
wall seconds, nearly two continuously occupied slots. The top 10, 50, 100
and 500 tests contribute 9.8%, 24.1%, 33.6% and 66.5% respectively.
The integration binary contributes 2,778.2 seconds, engine 792.4, mesh
168.3, daemon 110.4, harness 93.7 and core 68.9. These are cumulative
process durations, including setup and waiting.

| Group | Seconds | Interpretation |
|---|---:|---|
| Engine script | 695.0 | Replay includes per-case scratch setup. Merge-side-pick took 58.4s and three shared-tree negation tests totaled 150.9s. Retain the real corpus and its deadline. |
| Task hooks | 310.6 | Repeated CLI launches and an unconditional two-second search for a late daemon even for in-process dispatch. Keep that wait for the cold race and reaping for any marker or lock. |
| Git checks | 242.1 | Includes real shell segmentation, 27.6s for one comparison. |
| Doctor | 223.0 | Process and daemon scenarios. |
| Deploy/install | 194.7 | Includes a 27.6s registry-root case. |
| Pairing, rotation, Codex handover | 394.2 | Real end-to-end paths. |

The longest single result was a 60.55s ingest cap drop. The worker queue
has one locked receiver and a stop can reach another worker. The shutdown
wait is 60 seconds. This is a diagnostic lead, not a confirmed trace of
that occurrence. Keep the test blocking. No cases were retiered or deadlines
increased. A debug crossover with five task hook cases, build jobs fixed
at two, measured 18.959/11.167/11.580/20.661s at 2/4/4/2 test workers.
This sample favors four for those cases only. Other host load was not
controlled. Both verification commands accept NEXTEST_TEST_THREADS, default
two. They run without retries.

### AI and host overhead

Through the first handover's reported token counter, the original rollout
has 147 exec calls and 44 coordination calls (19 spawn requests, 15 messages,
six waits, two follow-ups, one interrupt and one list). Recorded exec output
totals 380,327 UTF-8 bytes. The 55 agent-message payloads serialize to about
75,570 bytes including metadata. Instruction-bearing user text totals 42,042
bytes and developer text 29,803. This is a size breakdown, not per-source
token attribution. Cached input was 99.22% of cumulative input. The rollout
does not isolate host injection, review model usage, handover cost or billed
compute. No installed hook was changed. Account-level delegation and the
host prompt still apply. Keep ordinary edits with one owner, retain focused
review for independent risks, summarize logs locally and use one shared
authoring skill across both ports.

### Hosted gate

Workflow 374795336 was disabled manually, with no running or queued jobs at
inspection. PR #1478 had no labels. At initial inspection the merge candidate
was `930fe52ee`, already superseded by these fixes. A dispatch always selects
full. Activation affects all eligible PRs, main pushes and tags, including
other revisions. No schedule or isolated quick-only dispatch exists. Do not
enable it for this validation. A dedicated dispatch-only workflow on the
default branch, or a separately authorized isolated repository, is needed.
The [old run](https://github.com/talas9/anti-hall/actions/runs/48997793833)
used 82m16s aggregate quick runner time and 61m11s workflow wall time. An
estimated 55–60 quick runner minutes would use standard public-repository
runners with [no expected compute charge](https://docs.github.com/en/actions/concepts/billing-and-usage).
Storage charges are unassessed. New hosted duration, cache outcomes,
artifact transfer, cross-runner compatibility and required-result propagation
remain unmeasured. Leave release and repository protections unchanged.

### Affected verification (#01)

`./dev verify --changed` considers both the index relative to the merge
base and worktree changes, including untracked files. A registered
`it` module selects that module even if normally outside quick. Member
sources select the package and all local consumers from Cargo metadata.
Root, generated, shared, deleted, renamed-away, unknown and missing-base
inputs take the workspace path. Every run adds policy. For example, changes
to the operator routine reach ah-ops, ah-daemon and ah-engine. The health
exit changes also reach ah-store. A private integration test edit avoids compiling
unrelated test binaries. Each command must select tests. The 5 selector
tests cover Git staging, reversal, untracked modules, renaming, missing
bases and broad fallbacks. A mixed edit retains its direct modules and removes them from the
subsequent quick run to avoid overlap. A shared fixture such as
fake_orca_runtime triggers broad selection. Independent review identified
three modules that contain tests and export sibling fixtures (spawn_budget,
archived_children and lane_waste). Exports now trigger workspace coverage
as well as direct module selection. The conservative text match can broaden
a run for a comment or literal too. A missing merge base still
retains identifiable local edits. The full PR exercises broad selection. A package
lane selects the library explicitly. The existing unqualified lane retains
cross-package discovery. Keep launcher, web, generated output, nightly and
shipping checks separate as described in [Development](DEVELOPMENT.md).

### Comprehensive run

`NEXTEST_TEST_THREADS=4 ./dev verify --changed` selected workspace quick
and policy over 103 paths. Tested sources were `ed05a481d` plus the three
instruction edits committed as `2d630563f`. With two compiler jobs, the
initial test-fast rebuild took 9m53s. Nextest quick took 2,189.969s for
5,165 passes and one failure across 31 binaries without retries. All 15
original failures passed. Comparing binary and test names to the 5,164
baseline results found one renamed task-window test and two additions.
The profile excluded 324 tests and seven binaries. Another 38 cases
were skipped. See the quick filter in `ah-engine/.config/nextest.toml`
for parity, no-Node, dependency, soak, timing, reliability, full release
rollback and other exclusions. Policy exercises the no-Node harness and
dependency check separately.

Four slots consumed 8,735.6 cumulative test seconds. The top costs were
integration 5,876.2s (Git 758.1, doctor 521.2, deploy 392.2), engine 1,950.0s
(script 1,677.7), mesh 215.7 and daemon 181.7. Shell segmentation led at
161.6s. The 72 task-hook cases took 301.4s vs 310.6s. One-minute host load
sampled each minute over the last 30 minutes of quick ranged from 19.11
to 114.96 (31 readings, median 46.84). Quick wall time grew by 4.5% vs
the earlier two-slot run. Different host load prevents attribution. Keep
two slots and the existing timeouts. Do not extrapolate the five-case
speedup or count the fixture change as a measured suite saving.

The broad command then spent 62s rebuilding a different target selection
and 58.238s executing policy, 70/70 passed. Both no-Node hook surfaces and
the supervisor passed in test-fast. The total including compilation and
policy was 2,912.85s and the command correctly returned 100 for the quick
failure. Subsequent selection changes keep one workspace graph for broad
runs. A debug lane had passed all four store budget tests but failed one
of 70 policy cases. That separate supervisor tick returned “no daemon”
after readiness. This is a different observation from the Claude hook
in [#1386](https://github.com/talas9/anti-hall/issues/1386).

### Local archive and failure isolation

With the workflow’s nextest 0.9.146, a local test-fast archive contained
107 files (272 MiB compressed). Three separate extractions took 1.63,
1.57 and 1.60s. Comparing runnable binary/test-name pairs from archived
hash partitions 1/3, 2/3 and 3/3 against unarchived discovery yielded
1,759 + 1,676 + 1,731 = 5,166, zero duplicates, misses or extras. This
checks discovery only. It uses local test-fast and does not qualify
ci-test, GitHub artifact transfer, launcher restoration or a second host.

The single quick failure was the file watcher storm. The counter advances
at the beginning of the startup reconcile, before directory subscriptions.
Writing after 1.5s can race that setup. In a controlled four-second
startup delay using the metrics sink, the original fixture saw no event
(6.062s) and the revised one passed (9.142s). Wait for the first completed
watcher loop before starting the 60 writes. Keep the original positive
delivery check, observation interval and upper bound per gap. This
reproduces the failure mechanism. The loaded run itself lacked a startup
trace. The two-test debug supervisor diagnostic also captured a valid
402.6ms control exchange and a running daemon. The earlier “no daemon”
report alone cannot distinguish an unavailable process from a failed
or late control reply. No deadline or expected failure was changed.

Discovery at `2a7c76dc7` compared the 17 selected integration modules
plus remaining quick against the unfiltered quick list. No cases were
lost or duplicated. Reliability contributed 103 additional cases, all
103 passed serially in 633.834s. Policy overlapped that union by 55
cases. Keep an independent policy result even when cases overlap. The
later watcher edit also selects devswarm_wire, which includes the timed
scale check. It passed separately in 35.878s (0.45% of one CPU,
46.2 MB RSS). A reversible bad section expectation with `AH_DEV_BASE=HEAD`
selected only four character-concatenation tests (one failed) and policy
(70 passed). The wrapper returned 100. The original file was restored
byte for byte. Supervisor failures now report duration, CLI timeout,
marker PID and socket presence before fixture teardown.

### Real edit trials

Each arm used the same reversible source edit, scratch HOME, debug profile,
two compiler jobs, one test worker, no retries and the same exact test.
Only target scope differed. The workspace arm discovered 38 binaries and
the scoped arm requested the owning library or integration binary. The first arm
alternated between tasks. Each time includes nextest startup, compilation,
discovery and execution after the edit, excluding the prime. The regression
times include seeding a wrong refusal, observing the failed assertion,
restoring the correct code and verifying it. All other edits passed on the
first attempt. Times in seconds, workspace / scoped.

| Edit | Start from workspace cache | Warm each target first | Cargo build portion of warm pair |
|---|---:|---:|---:|
| Local operator assertion in ah-ops | 14.951 / 34.340 | 22.700 / 3.410 | 14.91 / 1.50 |
| Shared ah-core empty exit input | 40.446 / 10.259 | 40.425 / 2.629 | 27.77 / 1.10 |
| Fresh PreToolUse plugin input | 1.363 / 1.153 | 1.662 / 1.056 | 0.13 / 0.07 |
| Integration assertion on fixture HOME | 5.805 / 19.638 | 6.111 / 8.617 | 4.37 / 6.77 |
| Wrong ah-scan refusal and correction | 59.609 / 13.519 | 79.047 / 5.800 | 52.20 / 2.34 |
| Five edits | 122.174 / 78.909 | 149.945 / 21.512 | |

The first comparison shows target-switch costs. The second shows repeat
edits after warming each target. The first useful regression diagnostic
arrived by 28.696 / 10.870s and 39.980 / 2.877s respectively. Each arm
used six nextest commands and executed six tests across the five tasks,
with one planned correction and no failed corrections. Across this sample
the elapsed reductions were 35.4% and 85.7%. The integration pair regressed
in both trials. The JavaScript edit loads from disk. Its Cargo time is
a cache check. The core owner test omits consumers, and the operator crate
has both daemon and root consumers. These measurements cover focused
iteration only. Always include affected verification before integration.
The two series ran on either side of the startup change. Compare within
pairs only. One script drove both arms of each series, with no model calls
or agent launches inside a trial. No per-arm model token or compute-unit
savings were measured.

For a separate leaf check, Cargo metadata shows ah-installrec has no
internal dependencies. Add an invalid root-field assertion to its empty
names test after warming each arm. The workspace took 46.596s (30.22s
build) and the library took 1.372s (0.37s build). Both ran one case
successfully on the first attempt. This pair is outside the five-edit
totals. As with ah-core, consumers still need verification.

### Release startup and caller identity (#27)

An isolated `cargo build --release --locked --bin ah-engine` (version
0.3.60+engineering-optimization-stabilization.2d630563) exposed a startup
failure invisible to test-fast. Four concurrent hooks returned zero with
an unreachable daemon. The scratch log showed one spawn and four cold
failures after about two seconds. The same release `serve --start-reason
hook-client` exited 77 from scratch HOME but started normally from the
Orca worktree. A hook from that worktree still failed open. A separate
configuration validation also distinguished the two directories.

The IPC spawner changed directory to HOME before the release CLI resolved
the invoking workspace. Orca finds the workspace using its working
directory. An unresolved caller cannot start a daemon. The original
isolation change in `a47917bdd` protects later sessions from inheriting
the starter’s environment and worktree. Retain the environment allowlist
at spawn and the normal role gate. Resolve the caller in its actual
directory and require the authorized daemon to move to HOME or its
configured fallback before serving. A failed directory change must fail
startup. This distinction received an independent review. This explains
one cold-start failure under Orca. It does not establish the cause of an
unobserved process death or the intermittent #1386 event.

### Final targeted evidence

At `d7ac5e522`, 53/53 targeted tests passed in 44.294s. This includes
the watcher storm (5.003s), the four restored character-concatenation
cases, pre-authorization working directory, daemon isolation, socket
recovery, concurrent startup, rollback holds and the supervisor. These
are focused checks following the first comprehensive run. The final
integration result is recorded below.

The rebuilt shipping profile in a private scratch HOME and state
directory refused the same unresolved `serve` request with exit 77.
From this Orca worktree four cold hooks took 722–725ms, with one spawn
attempt, one start and no client warnings. The daemon reported its
configured 12s idle period and active configuration. Its cwd was the
scratch home at each start. A synthetic force-push string supplied to
the hook via stdin received the guard’s exit 2 and refusal reason. It
was never executed. The next 60 ordinary hook calls took 12.96ms median,
15.84ms p95 and 16.79ms maximum. RSS after each 20 calls was 68,400,
68,432 and 68,400 KiB. This short sample cannot rule out leaks.

The daemon drained on idle. A new guard call started another daemon and
blocked in 933ms. After deliberate SIGKILL of that verified scratch PID,
the next call recovered and blocked in 1,402ms. The log recorded the
unclean exit, followed by one start. The final idle exit left no running
scratch daemon, marker or socket. The workspace role lacks control verbs,
so the smoke used status and idle drain. No role override was used.
The test used checkout plugin files, no script timing overrides, disabled
host process watching and reaping, and dry-run ingestion. This validates
engine/plugin behavior in isolation, without installing a bundle or
qualifying a live upgrade, soak, platform matrix or release.

### Verification gates

Workspace check with tests, pinned formatting, Clippy with warnings denied,
regeneration (0/69 stale), selector regressions (5/5), catalog check, CI
classifier and actionlint passed. The selection smoke ran 37/37 module
tests, rejected all three empty requests and passed debug policy 70/70
in 107.454s. All 65 additional role tests passed. The documented scratch
example returned the same guard decision and message directly and through
the daemon and drained on idle. Some local test builds reported a nonfatal
rust-objcopy warning locating libLLVM. The release build used the pinned
toolchain library directory and completed without that warning.

### Final integration at `e65b0de36`

`./dev verify --changed` on the clean PR diff against `2409d1fcc` returned
0 in 3,082s (51m22s), two compiler jobs and two test workers, no retries.
All 20 selections passed. Comparing the actual binary and test names
against quick confirmed full coverage of the 5,166 cases, including all
15 original failures and the watcher. All 241 launcher tests also passed
separately, including the historical operator bundle rollback (194.610s).

| Selection | Executions passed | Test wall time |
|---|---:|---:|
| 18 changed integration modules | 725 | 1,073.420s |
| Remaining workspace quick | 4,545 | 1,852.726s |
| Workspace policy | 70 | 56.156s |
| Total | 5,340 | 2,982.302s |

The first two rows had no duplicate names. The independent policy pack
repeated 55 cases, leaving 5,285 distinct tests. The 119 extras over
quick were 103 reliability, one scale and 15 additional policy cases.
Compilation, discovery and other command overhead added 99.7s. The
comparison with Phase 1’s 2,145s quick run includes broader coverage
and different load. The reliability module alone took 613.509s. Keep
the short commands for iteration. The comprehensive path did not get
faster. The remaining non-quick groups are listed in the nextest profile.
This result does not include all ignored, parity, soak or release cases.

### Roadmap and decision

- **Merge to dev — hold.** Local integration is green. Verify the
  isolated hosted archive path before recommending merge. Do not enable
  unrelated triggers. Compare aggregate runner time and end-to-end latency.
- **Local deployment — hold.** Keep using the scratch procedure in
  [Development](DEVELOPMENT.md). Run the pre-deploy dev pack and installed
  bundle compatibility checks under the Primary’s release process.
- **Release — hold.** Complete the full release, platform, parity, soak
  and rollback gates. Collect a first-failure trace for the open #1386
  surface or the supervisor if it recurs. Preserve the original payload
  with secrets removed, control latency, status, marker, socket and log
  evidence before teardown. Keep existing timeouts and ratchets.
- **Optimization.** Prefer the scoped commands for repeat edits. Revisit
  compilation for shared changes and repeated corpus setup before changing
  concurrency. Measure a matched integrated run at similar load before
  claiming a suite improvement. Retain mandatory review and owner limits.
