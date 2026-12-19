# Engineering audit and stabilization plan · 2026-12-19

**Review scope and release status.** [PR 1478](https://github.com/talas9/anti-hall/pull/1478)
fixes silent selection, pause recovery, exit recording and test isolation.
The final local quick run completed with 5,149 passes and 15 failures.
All 15 also failed on the pinned dev revision. Release remains blocked.
See [final comparison](#final-comparison) and the [development guide](DEVELOPMENT.md).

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
| 01 Testing · confirmed · P0/M | Reproduced. Every root-only lane missed member binaries. A valid union arm also concealed empty requests. See discovery below. | Require nonempty nextest runs per module in scripts/lane-tests.sh. Use the owning library for immediate feedback. With nextest run `ah-engine/scripts/test-selection.sh`. All four store modules and explicit schedule must run and all three empty requests must fail. | Verified on macOS, 37 module tests and 3 empty requests |
| 13 Runtime · partially confirmed · P0/M | Reproduced launcher shortcut in ah-launcher/src/launcher.rs with simultaneous slow and pause markers. A call never reached the engine. #1441 also describes an unwritable pause stamp. No unexplained process death reproduced. | Test edge_cases and reliability independently with scratch state. Verify the client decides on pause and holds a retry after a failed write. Keep normal slow and down behavior. See incident record. | Implemented, see incident record |
| 05 CI · confirmed · P1/M | High confidence from workflow and nine successful jobs. Each code PR compiled all test binaries and the launcher three times. Earlier path checks also disagreed on skips. | One archive and launcher per attempt, three test consumers. Require pinned nextest, matching identity and all partitions passing. Run `bash .github/scripts/quick-select-test.sh` and `actionlint .github/workflows/ah-engine.yml`. Compare run cost on reactivation. Roll back distribution if transfer or compatibility negates benefit. | Implemented, hosted verification blocked by disabled workflow |
| 02 Builds · confirmed · P1/S | ah-engine/test.sh selects release by default. Even the fast bulk path runs release clippy, docs and the optimized reload probe. Every full invocation can pay for multiple profiles. | Route local edits to `./dev check ah-store`, `./dev test ah-store budget`. Keep release-only memory evidence and scripts/build.sh shipping checks. Accept only if focused runs avoid compiling the root and release targets. | Implemented, see timings |
| 07 Reliability · partial · P1/M | #1386 records the same tree passing 48501427211 and failing 48514510168. Five items marked addressed, no_node UserPromptSubmit/devswarm-primary open. Frequency unknown. | Isolate no_node on matched macOS hardware with launcher and production budgets. Capture first failing event and process status. Reproduce before changing tests. Require an actual guard answer, see #1374. | Open, no current failure trace. No new retries |
| 08 Agent workflow · confirmed mechanism · P1/S | AGENTS required a worker even for a bounded operation. That adds a handoff for each such request. Cost per handoff unmeasured. | Proportional repository workflow, shared engine skills, compact generated index. Run `node tools/gen-agents-catalog.js --check`. Respect stronger host rules. | Verified catalog. CU benefit unknown |
| 09 Context · default already fixed · P1/S | #1427 historical four replacements per hour. Runtime ctxbudget.toml set_ah_ws_max_tokens defaults to zero. Legacy settings-schema.js exported 150000 into AGENTS. | Link the runtime sources directly. Inspect explicit workspace overrides only with permission. Never infer installed settings from a checkout. | Verified source. Installed behavior unobserved |
| 11 Isolation · confirmed · P1/S | .cargo/config.toml forces the checkout plugin, raises interpreter CPU budget to 500 ms and child multiplier to 5. Ambient CLAUDE_CONFIG_DIR can still select a host profile. | Preserve fixture limits. Use scratch HOME and unset inherited profile variables. Test the built binary outside Cargo with actual defaults before shipping. | Local isolation implemented. Release parity pending |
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
| 25 Legacy context contracts · reproduced · P1/M | Quick found 96/378 pause-nag and 186/518 compact-advice mismatches, including changes in decisions and files. See verification below. | Compare each changed decision, message and write to the approved behavior before updating any corpus. Require both scripts to agree with the reviewed cases. | Blocked on contract reconciliation |
| 26 GitHub rule output · reproduced · P1/S | Commit f02bee609 added head to ghPulls. All 17 non-null recorded pulls lacked the field. | Add the missing empty head to those expected objects and a separate open-vs-closed head selection. Run gh_rt_rules_script_matches_the_compiled_rules. | All 2,173 rule cases passed |
| 27 Readiness and caller identity · observed · P1/M | Fourteen daemon-related cases and three rotation tests failed in the partial optimized run. See evidence below. | Measure a single launch, status and first answer with the same profiles. Validate owner-only calls through the supported harness. Keep existing policy and deadlines. | The listed groups passed with fixture identity in the final run |
| 28 Script corpus latency · measured · P1/M | One merge-side-pick test timed out after 300 s for 4,751 cases. | Record per-case progress and setup vs execution costs. Require the same complete corpus within the existing budget. | Completed in 58.442 s in the final run, with the original time limit |
| 29 Policy suite · reproduced · P1/M | Real selection smoke surfaced failures in offline dependency discovery, manual docs, three source rules and seven no_node runs. | Fix docs, prepare the locked Linux graph and isolate readiness. Preserve error, memory and environment checks. Reproduce with ah-engine/scripts/test-selection.sh. | 67/70 on rerun. The same three source checks failed on dev |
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

## Final comparison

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

### Remaining quick failures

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

## Delivery cost and next decisions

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

Next priorities follow the register. Reconcile the remaining script contracts and baseline gates, finish macOS archive validation when the
owner enables the gate, resolve the remaining #1386 event with a matched trace,
then compare repeat edits against a matched baseline before changing crate boundaries. See
[Development](DEVELOPMENT.md) for the permanent commands and escalation rules.
