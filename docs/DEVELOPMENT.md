# Development guide

How to build, test, run and release anti-hall from a fresh checkout on macOS on Apple silicon (Linux, Apple Intel and native Windows are coming soon, not supported yet). It covers the plugin (skills, TOML defaults, engine rule logic) and the `ah-engine/` Rust engine. Anything not built yet is marked **planned (D-n)**, where `D-n` is an entry in [`ah-engine/DECISIONS.md`](../ah-engine/DECISIONS.md).

The fenced shell examples in this guide are exercised by `ah-engine/scripts/doc-check.sh` in a fresh clone (see [Keeping this guide true](#keeping-this-guide-true)). A command that needs credentials, installs something globally or writes outside the clone is marked as skipped there.

## Prerequisites

| Tool | Version | Used for |
|---|---|---|
| Rust | `1.99.0`, pinned in [`ah-engine/rust-toolchain.toml`](../ah-engine/rust-toolchain.toml) with `rustfmt` and `clippy` | building and testing `ah-engine/` |
| cargo-nextest | 0.9.146 in quick CI | process isolation for the full and focused test gates |
| Node.js | 22 or newer | repository tools and live parity against the Node backup in `plugins/anti-hall-node` |
| git | any recent | everything |
| `actionlint` | tested with 1.7.12 | linting `.github/workflows/*.yml` |
| `shellcheck` | tested with 0.11.0 | linting the shell scripts |
| `gh` | tested with 2.102.0 | pull requests and CI results |
| `claude` | tested with 2.1.288 | trying the plugin in Claude Code |

Install Rust with [rustup](https://rustup.rs); inside `ah-engine/` it then fetches the pinned toolchain on first use. Only the Rust and Node rows are enforced; the versions of the other tools are the ones this guide was checked with, not a requirement.

<!-- doc-check: skip (installs a toolchain globally) -->
```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Check the toolchain and Node:

```sh
(cd ah-engine && rustc --version && cargo --version)
grep channel ah-engine/rust-toolchain.toml
node -e 'process.exit(Number(process.versions.node.split(".")[0]) >= 22 ? 0 : 1)' && node --version
```

<!-- doc-check: needs actionlint shellcheck gh -->
```sh
actionlint --version && shellcheck --version && gh --version
```

<!-- doc-check: skip (the claude launcher resolves its install from the real HOME) -->
```sh
claude --version
```

## Get the code

<!-- doc-check: skip (doc-check already runs in a fresh clone) -->
```sh
git clone https://github.com/talas9/anti-hall.git
cd anti-hall
git switch dev
```

Use a work branch based on `dev` ([Branches and pull requests](#branches-and-pull-requests)). Run everything below from the repository root unless a block says otherwise.

## Choose the smallest useful check

Use the pinned Rust toolchain and cargo-nextest. Affected verification also needs Python 3.9 or later. The repository-root `./dev` entry point
keeps Cargo caches, uses a temporary HOME, removes inherited agent profile paths and
sets two build jobs by default. Keep the worktree target warm. On a shared Mac
also use the host build lock and `nice -n 19` outside the command. Run one suite at a time.
For integration and policy checks build the launcher from `ah-launcher/` with
`cargo build --release --locked` and export AH_HOOK_BIN and AH_LAUNCHER_BIN
as the absolute path to its target/release/ah-hook. For parity use the repository Node version.

| Tier | Scope and proof |
|---|---|
| 0 · Inspect | Find the owning Cargo.toml, callers and tests. Documentation prose alone needs link and command checks. |
| 1 · Compile | `./dev check ah-store` checks one package. `./dev check --changed` uses the merge base with origin/dev (override AH_DEV_BASE), including local and untracked paths. Only existing member Rust sources can narrow it. Missing merge bases, foundations (ah-core, ah-loadscale, ah-shellwords, ah-installrec), empty, deleted, shared and unknown changes check the workspace. This is a compile hint only. |
| 2 · Focus | `./dev test ah-store budget` selects that library module. Omit the module for the library. `./dev test ah-daemon schedule` runs the timed module alone. `./dev it reference` selects an integration module. The default profile excludes soak. Ignored tests need an explicit run. |
| 3 · Integrate | `./dev verify --changed` chooses the affected tests and policy. For a known library use `./dev lane -p ah-store budget` for the module and policy. `./dev lane budget` retains cross-package discovery. For core, shared configuration, cross-package or selection changes include `./dev verify` for workspace quick coverage plus relevant excluded tests. This builds the optimized test-fast profile on first use. It keeps debug assertions in ah-harness and ah-scan so the host CLI guard stays active and test commands use the fixture’s identity. Explicit chain detection still exercises process ancestry. Budget for a separate build when switching from debug. Check separate launcher and web consumers when their inputs change. |
| 4 · Dev PR | Review the diff, run formatting, lint and applicable local gates. See CI below. |
| 5 · Main and release | Follow the full test, production smoke, packaging, install and rollback checks in `RELEASING.md`. Keep shipping release profiles intact. |
| 6 · Extended | Run soak, memory, stress, performance, parity and extended property tests on a quiet host on an authorized train or dispatch. No automatic engine schedule. |

### Iteration and production behavior

Use one accountable developer for a localized change. Inspect the owner and
a failing case, edit, compile the owner and run its regression. After a small
correction repeat only the affected step. At completion run affected verification
once against the whole diff. A workspace fallback already covers quick, including
modules run separately. Reuse that evidence for the same tree and inputs.
For cross-component work plan dependencies, failure modes and rollback first.
Include independent review for high-risk changes and the integration gate at
completion. Release-sensitive work also needs production-equivalent qualification.

| Cargo profile | Host CLI guard in auto mode | Process-chain detection |
|---|---|---|
| dev and test-fast | Active in ah-harness | Opt in via primary_proof.chain_detect in ah-scan |
| ci-test and release | Inactive | Active |

An isolated test fixture can suppress the chain walk. The explicit host CLI
guard setting still applies. Cargo also raises script budgets in this checkout.
Use isolated shipping binaries outside Cargo for startup and role checks.
Check behavior with a real verdict, including the reason for refusal.

### Affected verification

Use `./dev verify --changed` from the repository root. It prints the paths,
packages and integration modules before executing. The base is the merge base
of HEAD and origin/dev. To review only edits since a known revision, set
`AH_DEV_BASE` to that revision. This includes staged, unstaged and untracked
files. A local base omits earlier committed changes, so leave it unset for PRs.

- Member Rust sources select that package and transitive workspace consumers
  from Cargo metadata, including optional, build and test dependencies.
  The engine package includes its integration binaries. A widely used crate
  can still select almost the entire suite.
- A registered `tests/it/<module>.rs` with test cases selects that entire
  module, including cases normally excluded by quick. Each module runs
  separately, even with shared edits. Quick omits these already selected
  modules. An explicitly selected module runs under the default 180-second
  per-test timeout, including cases that otherwise use the 300-second policy
  timeout. Helpers without direct cases and modules with public items or
  exported macros also select workspace quick to cover fixture consumers.
- Shared inputs, manifests, plugin and workflow edits, deletions, renames,
  an empty diff or a missing base select workspace quick. Git and metadata
  errors fail the command. Check independent web consumers too.
- Every workspace fallback above runs the launcher suite, including documentation,
  plugin, TOML and workflow edits. Launcher changes and edits to its path
  dependencies also run it. A launcher failure leaves the gate red while engine
  tests continue. The unfiltered `./dev verify` and quick CI run the same
  `ah-launcher/test.sh`. Unit tests run with default threads. Start any unit test
  that launches a child with `let _guard = crate::spawn_guard();`. The gate tests
  share the read lock while checking that the last descriptor closed (#1487).
  Integration binaries retain serial execution because several fixtures depend
  on real subprocess deadlines under load.
- Quick launcher runs keep archive-only rollback coverage. The full launcher CI job
  uses `ah-launcher/test.sh --full` to include the real operator rollback test,
  which builds a historical engine in a fresh target. Both modes require the
  v0.308.0 tag in shallow checkouts.
- Each path includes policy. Narrow runs use `it` and `no_node`. Keep these
  targets aligned with the workspace policy profile. Python 3.11+ reads the
  policy filter from nextest.toml to run overlapping quick cases only in policy.
  Older Python keeps both passes. Explicit integration modules take precedence.
  Keep package invocations separate when combining their dependency graphs
  changes test features or can hide an empty package. An empty selection fails.
  The full workspace quick command remains `./dev verify`. Both commands
  disable retries. To vary test concurrency independently of compilation,
  set `NEXTEST_TEST_THREADS` (two by default).
- From ah-engine run `python3 -B scripts/test_affected.py` for the Git and
  metadata cases. Run the full gate after changing selection itself.

Read the nextest binary and executed count. An unknown module, a missing member and a
profile selecting zero tests must fail. Run `ah-engine/scripts/test-selection.sh` to test
selection itself. Preserve stderr and exit status. A Cargo failure before the test banner
is a build or discovery failure. For machine-readable discovery use
`cargo nextest list --workspace --lib --message-format json` in ah-engine.
Inspect the first error. If it recurs, compare the base with the same toolchain, HOME,
profile, load and fixtures. Minimize after two failed corrections. Record new instability
with a reproducer and responsible component. Keep critical cases blocking.

For a low-cost comparison, sample ordinary changes with the same scope, model,
effort and cache state. Use per-turn usage deltas and separate cached input,
uncached input, output and reported CU. Exclude inherited history records from
child call counts. Record tool calls, launches, corrections, compiler attempts
and elapsed time to acceptance if known. Keep hook latency and emitted text
separate. Do not infer billed cost from context size or compiler time.

For the dependency map, current measurements, CI evidence and incident procedure see
[the engineering audit](ENGINEERING-AUDIT.md). For agent workflow use the project
engine-lane and engine-debug skills under `.claude/skills` and `.agents/skills`.

## Build the shipping engine

```sh
cd ah-engine
cargo build --release --locked
./target/release/ah-engine version
```

`--locked` makes the build fail instead of changing `Cargo.lock`. SQLite is compiled in, so nothing else is installed. Run cargo niced on a shared machine: `nice -n 19` with `CARGO_BUILD_JOBS=2`.

`scripts/build.sh` is the release build the CI uses (the host target, or `--target <triple>`). With `--checks` it first runs `cargo fmt --check`, clippy, the docs and the tests, then builds with the release flags, checks that the binary embeds no checkout path, and prints the artifact path and its sha256.

<!-- doc-check: long -->
```sh
ah-engine/scripts/build.sh --checks
```

### Faster local builds

Historical measurements recorded 2026-10-25 (0a03cb37b) on one Apple-silicon machine (16 cores, `-j4`, single runs, so read differences under about 5 s as noise). Build times of the `ah-engine` crate with its 36 test executables:

| Build | Wall-clock |
|---|---|
| `cargo test --no-run`, dev profile, empty target dir | 57-68 s |
| the same after a one-line edit | 26-30 s |
| `cargo test --profile ci-test --no-run`, empty target dir | 104 s |
| `cargo test --release --no-run`, empty target dir | 388 s |

- **Use the dev profile while you iterate.** It already sets `debug = "line-tables-only"`; setting `debug = false` or full debuginfo instead measured the same (57 s each, cold). Do not expect a gain from tuning it further.
- **`CARGO_INCREMENTAL=0`** did not make the local dev build faster or slower here (53 s cold and 26 s after an edit, against 57 s and 26-30 s with incremental on). It matters for a compiler cache: the sccache documentation says incrementally compiled crates cannot be cached, so set it when you use sccache. I did not measure sccache.
- **One target directory per clone.** Cargo locks the whole build directory: two builds in one `CARGO_TARGET_DIR` run one after the other (the second prints `Blocking waiting for file lock on build directory`), while two builds in separate target dirs ran in parallel (6.4 s each against 6.5 s plus 4.5 s of waiting, in a small test crate). So do not point several clones or agents at one shared `CARGO_TARGET_DIR`; keep the default `ah-engine/target` in each clone. Give it room: a dev test build is about 3 GB.
- **`SCCACHE_BASEDIRS`** (sccache documentation, not measured here): sccache keys include absolute paths, so clones in different directories only share cache hits when `SCCACHE_BASEDIRS` names their common parent. Set `RUSTC_WRAPPER=sccache` and `SCCACHE_BASEDIRS=<parent of your clones>` in your shell, never in a committed `.cargo/config.toml`. The crate you are editing is rebuilt either way; the cache saves the dependencies.
- **Release builds are the slow ones.** In the historical sample the release test build took 3.7 times as long as `ci-test`. The reload memory guard still requires release. The timed profile is configurable.
- **Regenerate the generated files with one command**, `cargo run -q --bin ah-regen` (from `ah-engine/`): it rewrites `REFERENCE.md`, the hook files and the engine skills, and lists what changed. `--check` only lists them and exits 1 when a file is stale.

## Run the tests

| Suite | Command | Where |
|---|---|---|
| Engine, full local gate | `./test.sh` | `ah-engine/` |
| Engine, one former file (now a module of the single `it` test binary) | `./dev it <name>` | Repository root, for `ah-engine/tests/it/<name>.rs` |
| Engine, lint and docs | `cargo fmt --check`, clippy, `cargo doc` | `ah-engine/` |

All engine integration tests are ONE binary (`ah-engine/tests/it/main.rs`, one `mod` per former `tests/<name>.rs`), so the
crate compiles and links once instead of once per file. Only two kinds of test keep their own binary under `ah-engine/tests/`:
a test that installs its own `#[global_allocator]` (the allocation and memory budgets: `burst_profile`, `check_mem`,
`logic_alloc_budget`, `mem_measure*`, `regex_scratch`, `regex_trim`, `regex_unmeasured`, `scan_kept_no_clone`, `scan_line_bound`,
`sqlite_alloc`, `transcript_scan_blocks`) and the three wall-clock benches (`script_latency`, `telemetry_overhead`, `watch_bench`),
plus the `no_node` harness (`tests/no_node/`). Some modules `set_var` process-global variables (`HOME`, the proxy variables:
`config_hotswap`, `runtime_config`, `jev_http` and others); nextest runs every test in its own process, so that is safe there.
Under plain `cargo test`, run such a module on its own (`cargo test --test it -- <name>::`), never the whole `it` binary at
once. Add a new test as a module of `tests/it/` (declare it in `main.rs`), not as a new file in `tests/`.

**Engine.** `./test.sh` runs the selected full profile, then fails if any `ah-engine serve` daemon from this build tree is still alive (tests reap their own daemons and use their own `HOME`). Run one test runner at a time.

<!-- doc-check: long -->
```sh
cd ah-engine
./test.sh
```

```sh
cd ah-engine
cargo nextest run --locked --test it --no-tests=fail -E 'test(/^no_hardcoded_tunables::/)'
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
```

**Engine test runner.** Install [cargo-nextest](https://nexte.st) with
`cargo install --locked cargo-nextest --version 0.9.146`. Both `./test.sh` and
`scripts/build.sh --checks` require process isolation and stop if nextest is missing.
The latter uses the all-tests nextest filter with the debug Cargo profile for its checks.
Both run doctests separately through Cargo. The full runner accepts nextest flags
such as `--no-fail-fast`. Keep the full gate unfiltered for integration.

**Test packs.** The filters live in `ah-engine/.config/nextest.toml`. From ah-engine use
`scripts/lane-tests.sh <module>...` for policy and module checks, and
`cargo nextest run --workspace -j 2 --profile dev` before a live deploy.
The lane excludes parity, benches, soak and wall-clock drills. Use a module path
such as `schedule` with the explicit focused command above for excluded unit tests.
For an authorized full train use `AH_LIVE_NODE=1 AH_TEST_PROFILE=release ./test.sh`.
The standalone default excludes soak. The ci profile excludes heavy sweeps and
some performance tests. The nightly profile is available for dispatch and tags.
`./test.sh` remains a deliberate release-cost gate, including release memory validation.
For the bulk suite `AH_TEST_CARGO_PROFILE=ci-test` avoids fat LTO. The timed pass
inherits that profile unless AH_TEST_TIMED_PROFILE is explicitly set.
Use nextest for isolation. Plain cargo test runs a binary's tests in one process and
can leak environment mutations between cases.

**Engine-vs-Node replays start the daemon first.** A replay that compares the engine with the Node hooks event by event (the frozen-sample replay of a release train) starts the engine daemon and waits until `ah-engine ctl ping` answers before it sends the first event. Events sent while no daemon listens measure the daemon's start-up window, not the engine's verdicts: before the cold-start fix every such call answered nothing, which showed up as the engine being weaker than Node on the first rows of a run, at a different row each run.

**Wall-clock assertions.** `common::scaled` in `ah-engine/tests/common/scale.rs`
scales upper bounds only. `AH_TEST_TIME_SCALE` overrides the load factor. Debug
builds still multiply by `time_scale.debug_factor` (5 in `tests/budgets.toml`).
For strict timing use an optimized build without debug assertions and
`AH_TEST_TIME_SCALE=1`. Never scale a lower bound.

**Mutation testing.** `ah-engine/scripts/mutants.sh <module>` runs [cargo-mutants](https://mutants.rs) on one member’s `src/checks/` module (`cargo install --locked cargo-mutants`): it changes the code (flips a comparison, replaces a function body) and expects a test to fail; a surviving mutant is behaviour no test pins, or an equivalent mutant (a change with no observable effect, to be ignored). It is not part of the default gate: a run builds once per mutant, so scope it to one module. The `git` target covers Rust helpers in ah-scan. The guard decision also depends on plugin logic. The `emit_dedupe` target belongs to ah-checks. Configuration lives in `ah-engine/.cargo/mutants.toml`; survivors are listed in `target/mutants.out/missed.txt`.

<!-- doc-check: skip (a mutation run takes minutes; install cargo-mutants first) -->
```sh
cd ah-engine
scripts/mutants.sh git --list
scripts/mutants.sh emit_dedupe --list
```

**Heap diagnostics.** `ah-engine diag heap <payloads>` replays hook payloads (a JSON file, a JSON-lines file, or a directory of them) through every built-in check in one process and prints, per check, the heap peak, the bytes still allocated afterwards and the total allocated, measured with [dhat](https://docs.rs/dhat). It exists only in a build with `--features diag` (the release binary does not contain it), and it runs against a scratch `HOME`, never the real one. Use it to find which check holds memory on real payloads; RSS cannot, because macOS keeps freed pages. Read `current` with care: the first evaluation of a check includes one-time lazy state (compiled regexes), so a non-zero `current` is often a cache, not a leak; compare `peak` and `total` across checks.

<!-- doc-check: long -->
```sh
cd ah-engine
payloads=$(mktemp /tmp/ah-payloads.XXXXXX)
printf '%s\n' '{"hook_event_name":"PreToolUse","tool_name":"Bash","cwd":"/tmp","tool_input":{"command":"git status"}}' > "$payloads"
cargo run -q --locked --features diag -- diag heap "$payloads"
```

`diagnostics.allocator` is the configured daemon allocator value (`jemalloc` by default, or `system`). The runtime switch is `AH_ENGINE_ALLOCATOR`: the engine reads that variable once with `getenv` before the first allocation; exactly `system` selects the system allocator, and unset or any other value selects jemalloc. The client passes the key through at daemon spawn: if `AH_ENGINE_ALLOCATOR` is not already set it reads `diagnostics.allocator` and sets the variable on the daemon (an invalid value is logged as `alloc_invalid` and falls back to jemalloc); set `AH_ENGINE_ALLOCATOR=system` directly to override for profiler runs. On macOS run the scratch daemon with `MallocStackLogging=1`, reproduce the hook, then inspect it with `malloc_history <pid> <address>`; on Linux run the same workload under `heaptrack -- ah-engine serve` (or start a scratch daemon through `heaptrack`) and open the resulting trace with `heaptrack_gui`. Under `system`, `status --memory` still reports the active allocator and counted Rust heap, while jemalloc stats are shown as `n/a`.

**Heap profiling.** To see what the daemon holds, not just how much, which is the part `diag mem` reports as `other`, build with the opt-in `jemalloc-prof` feature. It is never a default feature and never part of a release build. Run a scratch daemon (own `HOME` and `AH_ENGINE_DIR`) with jemalloc's sampling profiler switched on. The engine's jemalloc is prefixed, so the variable is `_RJEM_MALLOC_CONF`, not `MALLOC_CONF`. With `lg_prof_interval` set it writes a dump every 2^N allocated bytes, and `prof_final` writes one more when the daemon exits on SIGTERM, after it goes idle. Compare two dumps with `jeprof --base`. Do not attach a debugger to call `prof.dump`: attaching stops the daemon.

<!-- doc-check: long -->
```sh
cd ah-engine
cargo build --locked --profile profiling --features jemalloc-prof --bin ah-engine
```

For a manual profile, use the scratch daemon example below with the profiling
binary, set `_RJEM_MALLOC_CONF` to include a unique `prof_prefix` inside the
scratch directory, and supply the input that reproduced the incident. Compare
two actual dumps with `jeprof --text --base "$FIRST" "$E" "$LAST"`.

After you change a command, setting, metric, impact kind or check, regenerate the reference. A test fails when `REFERENCE.md` differs from the generated text.

```sh
cd ah-engine
cargo run -q --locked -- docs --format md --out REFERENCE.md
git diff --stat -- REFERENCE.md
```

**Property tests, fuzzing and benchmarks.** The hand-written parsers (the heredoc parsers, the JavaScript-semantics JSON readers and the `when` glob matcher) have three layers of correctness tooling. None of it is linked into the release binary: `proptest` and `criterion` are dev-dependencies, and the fuzz crate is a separate workspace.

| Layer | What it checks | Where | Cost |
|---|---|---|---|
| Property tests | no panic, bounded time per input, structural invariants (a heredoc opener parses totally, JSON round-trips, `glob_match` equals a regex-compiled oracle) | `ah-engine/tests/it/prop_parsers.rs`, part of `./test.sh` | about 1,000 cases per property by default; `PROPTEST_CASES=100000` for a soak run |
| Fuzzing | no panic, no hang (`-timeout`), no OOM (`-rss_limit_mb`) on arbitrary bytes | `ah-engine/fuzz/` (three targets: `heredoc`, `json`, `glob`), run by hand (manual dispatch of `.github/workflows/ah-engine-fuzz.yml`; the nightly schedule is paused, #708) | needs the nightly toolchain and `cargo install cargo-fuzz` |
| Benchmarks | `glob_match` (including the `*a` and `**a` worst cases for a backtracking matcher) | `ah-engine/benches/parsers.rs` | a few minutes |

A property or fuzz failure is a real bug: fix it at the root, check what the Node original does for the same input (D74: never weaker than Node), and keep the minimal input as a regression test. The proptest run prints the shrunk input; a fuzz crash leaves a reproducer under `ah-engine/fuzz/artifacts/<target>/`.

```sh
cd ah-engine
PROPTEST_CASES=20000 cargo nextest run --locked --test it --no-tests=fail -E 'test(/^prop_parsers::/)'
```

<!-- doc-check: skip (needs the nightly toolchain and cargo-fuzz, and runs for a bounded time) -->
```sh
cd ah-engine
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz
cargo +nightly fuzz run heredoc -- -max_total_time=60 -timeout=10 -rss_limit_mb=2048 -max_len=4096
cargo +nightly fuzz list
```

<!-- doc-check: skip (runs for minutes; the numbers depend on the machine) -->
```sh
cd ah-engine
cargo bench --locked --bench parsers
```

**Plugin.** There is no install step and no Node test suite. A plugin change (TOML defaults, skills, docs) is checked by loading it into the engine and reading the result:

<!-- doc-check: skip (needs an installed engine) -->
```sh
~/.anti-hall/ah-engine/bin/ah-hook doctor --check
```

Check the hosted result separately. The engine workflow is currently disabled.
When active it runs on macOS Apple silicon with a real `HOME` and a detached
`HEAD` (Linux is paused until release, #708). Use a scratch home for local
tests as described in [CONTRIBUTING.md](../CONTRIBUTING.md).

## Run the plugin against a local engine

The plugin's hooks run the thin client `~/.anti-hall/ah-engine/bin/ah-hook`, which calls the engine installed at `~/.anti-hall/ah-engine/bin/ah-engine` (the installer installs the release pinned by `ah-engine.lock` and never overwrites a binary it did not install, so a local build copied there stays). To keep a test run off your real home, exercise the engine directly, in a throwaway state directory (keep its path short, because the daemon's socket lives there):

```sh
(
set -e
E="$PWD/ah-engine/target/release/ah-engine"
scratch=$(mktemp -d /tmp/ah-dev.XXXXXX)
mkdir "$scratch/home" "$scratch/state"
unset CLAUDE_CONFIG_DIR CODEX_HOME
export HOME="$scratch/home" AH_ENGINE_DIR="$scratch/state"
export CLAUDE_PLUGIN_ROOT="$PWD/plugins/anti-hall" AH_ENGINE_PLUGIN_ROOT="$PWD/plugins/anti-hall"
export AH_ENGINE_RULES="$AH_ENGINE_PLUGIN_ROOT/engine/rules.json"
PAYLOAD='{"session_id":"dev","cwd":"/tmp","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git push --force origin main"}}'

# Remain in the worktree for caller resolution. Only the daemon moves to HOME.
# The command string is input data only. Check both the verdict and the reason.
rc=0
echo "$PAYLOAD" | "$E" check git 2>"$scratch/direct" || rc=$?
test "$rc" -eq 2
grep -i 'force push' "$scratch/direct"

AH_ENGINE_IDLE_EXIT_S=12 "$E" serve >"$AH_ENGINE_DIR/serve.out" 2>&1 &
DAEMON=$!
trap 'kill "$DAEMON" 2>/dev/null || true; wait "$DAEMON" || true' EXIT
# Workspace callers can read status. Control verbs require a different role.
for _ in 1 2 3 4 5 6 7 8 9 10; do
  test -s "$AH_ENGINE_DIR/daemon.run" && break
  sleep 0.5
done
"$E" status --json | python3 -c 'import json,sys; s=json.load(sys.stdin); sys.exit(0 if s.get("running") and s.get("pid")==int(sys.argv[1]) else 1)' "$DAEMON"
rc=0
echo "$PAYLOAD" | "$E" hook --event PreToolUse --tool Bash --host claude 2>"$scratch/hook" || rc=$?
test "$rc" -eq 2
cmp "$scratch/direct" "$scratch/hook"
wait "$DAEMON"  # scratch daemon drains on idle
trap - EXIT
)
```

## Install for development

**Claude Code.** Load the working copy for one session, without installing it:

<!-- doc-check: skip (starts an interactive Claude Code session) -->
```sh
claude --plugin-dir "$PWD/plugins/anti-hall"
```

Inside the session, `/reload-plugins` picks up edits. To use the marketplace build instead, run `/plugin marketplace add talas9/anti-hall` then `/plugin install anti-hall@anti-hall`.

**Codex.** The installer writes hook files; preview first, then install into a project or globally:

<!-- doc-check: skip (needs an installed engine under the real home) -->
```sh
~/.anti-hall/ah-engine/bin/ah-engine install-codex --dry-run
```

<!-- doc-check: skip (writes .codex/ in the clone, or ~/.codex with --global) -->
```sh
~/.anti-hall/ah-engine/bin/ah-engine install-codex
~/.anti-hall/ah-engine/bin/ah-engine install-codex --global
```

Check an install with `~/.anti-hall/ah-engine/bin/ah-engine doctor --check`, or ask "is anti-hall working" inside a session.

## Debug the engine

State lives in `~/.anti-hall/ah-engine/`, or in `AH_ENGINE_DIR` when set. The event log there is `ah-engine.log`: one line per start, crash, breaker change and failure, with secrets scrubbed. Every command accepts `--json`.

```sh
(
set -e
E="$PWD/ah-engine/target/release/ah-engine"
scratch=$(mktemp -d /tmp/ah-dev.XXXXXX)
mkdir "$scratch/home" "$scratch/state"
unset CLAUDE_CONFIG_DIR CODEX_HOME
export HOME="$scratch/home" AH_ENGINE_DIR="$scratch/state"
export CLAUDE_PLUGIN_ROOT="$PWD/plugins/anti-hall" AH_ENGINE_PLUGIN_ROOT="$PWD/plugins/anti-hall"
export AH_ENGINE_RULES="$AH_ENGINE_PLUGIN_ROOT/engine/rules.json"
"$E" serve >"$AH_ENGINE_DIR/serve.out" 2>&1 &
DAEMON=$!
trap 'kill "$DAEMON" 2>/dev/null || true; wait "$DAEMON" || true' EXIT
for _ in 1 2 3 4 5 6 7 8 9 10; do "$E" ctl ping >/dev/null 2>&1 && break; sleep 0.5; done
"$E" ctl ping                  # liveness: pong <version> <pid>
"$E" status --json             # running, breaker, crashloop, rss, rules, counters
"$E" metrics --json            # counters, gauges, latency percentiles
"$E" config                    # effective config and where each value came from
cat "$AH_ENGINE_DIR/ah-engine.log"
"$E" ctl stop
wait "$DAEMON"
trap - EXIT
)
```

If hooks seem slow or the engine seems absent, read `running`, `breaker` and `crashloop` in `status --json`; `ah-engine reset` clears a breaker or crash-loop stop. The troubleshooting table in [AH-ENGINE.md](AH-ENGINE.md) lists the rest. Run a daemon in the foreground with `ah-engine serve` to see it directly. To debug a check without a daemon, pipe a payload to `ah-engine check <name>`. Plugin hooks write under `~/.anti-hall/` and `<project>/.anti-hall/`; `~/.anti-hall/ah-engine/bin/ah-engine doctor` explains what is wrong.

## A debugging session

A walkthrough for "the engine misbehaves on my machine", from a switch you can flip on a running install to a stack of a frozen
daemon. Every step names the setting behind it; the generated [reference](../ah-engine/REFERENCE.md) lists every flag, environment
variable and key. The same steps apply to the Codex port: the engine is one binary for both hosts, and a Codex hook payload goes
through `ah-engine hook --event <Event> --host codex` exactly like a Claude one.

**The rules of an experiment.** Never touch the live daemon's state: reproduce in a scratch home (step 7), read the live logs
only. Stop a process by its PID (`kill <pid>`), never by name (`pkill` also stops the daemons of your other sessions). Do not
roll back the engine on a hunch: roll back only when hooks exceed their timeout or the guards stop blocking.

1. **Debug mode on, and off again.** Debug mode is a run-time switch of the one release build; nothing is rebuilt. Turn it on for one
   command with `--debug`, for one process tree with `AH_ENGINE_DEBUG=1`, or for the daemon with the setting
   `diagnostics.debug_mode` (a plugin defaults file or your config file; the reference entry says whether a daemon restart is needed).
   Turn it off by dropping the flag, unsetting the variable or setting the key back to its default. Leave it off in normal use.
2. **Where the logs are.** The state directory is `~/.anti-hall/ah-engine/`, or `AH_ENGINE_DIR`. In it: `ah-engine.log` (the event
   log: starts, crashes, breaker changes, failures), `last-crash.json` (the daemon's last panic or abnormal exit, with its
   breadcrumb), `cli-crash.json` (the last panic of a command-line run or hook client; it is not a daemon crash and never counts
   as a restart), `mem.ndjson` (one memory line per request) and `mem-snapshot.json` (written when the memory cap trips).
   `ah-engine status --json` reads them for you: `health.degraded`, `health.restarts`, `health.last_crash`.
3. **Which thread is busy.** `ah-engine status --threads` prints the CPU % of every daemon thread over a short window, with the work
   counters per second behind it. `ah-engine status --memory` prints the heap against RSS, the budget of each cache and the
   sizes of the in-memory structures. Both are described in [CPU and memory profiling](AH-ENGINE.md#cpu-and-memory-profiling).
4. **A profile.** [samply](https://github.com/mstange/samply) works on both platforms: `samply record -p <pid>` samples the
   daemon until you stop it and opens the Firefox Profiler; on macOS the `ah-engine.dSYM` beside a local build (or the release's
   `symbols-v<version>-<triple>` artifact for the same build, or `<state>/symbols/<build id>/`) names the frames. Without samply, macOS has `sample <pid> 5 -file s.txt`,
   symbolised with `atos -o ah-engine.dSYM/Contents/Resources/DWARF/ah-engine -arch arm64 -l <load address> <address>`; Linux
   has `perf record -g -p <pid>`.
5. **A frozen daemon.** If `ah-engine ctl ping` does not answer, do not restart it first: take its stacks. With the debugger
   attached for only as long as the command runs:

   ```text
   rust-lldb -p <pid> --batch -o 'thread backtrace all' -o detach -o quit
   ```

   On Linux, `eu-stack -p <pid>` or `gdb -p <pid> -batch -ex 'thread apply all bt'`. Save the output next to
   `last-crash.json`, then restart the daemon (`ah-engine ctl stop`, or `kill <pid>`; the next hook call starts a fresh one).
6. **Memory.** `status --memory` first. If a number grows, `mem.ndjson` shows which request kind and event it grew on, and
   `mem-snapshot.json` is the picture at the moment the cap tripped. For allocation sites switch the allocator: set
   `diagnostics.allocator` to `system` (or run one daemon with `AH_ENGINE_ALLOCATOR=system`) and attach the platform's tools
   (`MallocStackLogging` and `leaks` on macOS, `heaptrack` on Linux); the details are under "Heap diagnostics" above. Switch back
   to the default afterwards; the daemon must restart for either change.
7. **Reproduce in a scratch home.** Run the isolated server block above in a subshell.
   Start from empty state. For a state-dependent failure, use only an approved,
   sanitized fixture with a documented restore path. Check `ctl ping` before replay.
   Record the exact executable, configuration and fixture. Stop only the scratch daemon.

**Worked example: a daemon at 55 to 60 % CPU with nothing to do.** `status` showed a healthy daemon (no restarts, no breaker). `status
--threads` named one thread: `ah-dswire`, the DevSwarm wire, at 55 to 60 % of a core while every hook worker was idle. The work
counters showed about 10 `dswire_reconciles` per second although no workspace changed: the thread was waking itself. Reading the
reconcile showed why. It opens each active workspace's SQLite store to count unread mail, and opening a store touches its `-shm`
index file; the store's directory was watched, so the touch became the next reconcile's trigger a tenth of a second later, forever.
The fix ignores file names ending in `realtime.ignore_suffixes` (default `-shm`) in the watcher, allows at most one event-driven
reconcile per `devswarm_wire.reconcile_min_gap_ms`, and reads the workspace descriptors once per reconcile instead of once per
open store. The proof is the same counters: a failing-first test saw 20 idle reconciles in 3 seconds before and none after, and a
benchmark with live-like data went from 22.0 % to 1.23 % of a core. The lesson for your own session: name the thread first
(`status --threads`), read the counters behind it, and only then read code.

## Changing a guard

The historical Node port is complete. For new behavior start with the owning
member in `ah-engine/crates/` and the matching logic and defaults under
`plugins/anti-hall/engine/`. For example, the Git parser helpers live in ah-scan
and the decision scripts live under `engine/logic/`. Add an isolated regression
for both the risky and permitted cases. Verify the launcher and dispatcher
when changing failure handling. Run the relevant golden replays and both host
variants, regenerate the references, then follow the integration and release
gates. Keep the backup in `plugins/anti-hall-node` separate from shipped hooks.
See [AH-ENGINE.md](AH-ENGINE.md) for the historical design.

## Branches and pull requests

- Use the local checks above. The engine workflow has no push trigger for dev.
- `main` is what users and the plugin directory install from. It changes only through a pull request from `dev`; a ruleset blocks direct pushes. A pull request to `main` from any other branch fails the required `dev-only` check.
- **Contributors open pull requests against `dev`.**
- Never force-push. Commit messages are conventional (`fix(area): ...`, `feat(area): ...`, `docs: ...`) with no AI-credit lines ([CONTRIBUTING.md](../CONTRIBUTING.md)).

<!-- doc-check: skip (pushes and opens a pull request; needs gh auth) -->
```sh
git push -u origin HEAD
gh pr create --base dev --fill
gh pr checks
```

## Working method for features and fixes

How parallel contributors or agents work on `dev` without blocking each other. Later changes add their own subsections here.

### Merge model and CI

At the 2026-12-19 audit the dev ruleset required privacy-scan. Main required
dev-only, privacy-scan and a PR with a merge commit. Verify the current rules
before integration. No squash or force push. Owner review precedes merge.

The engine workflow was manually disabled at inspection. A green privacy scan
does not establish an engine result. When enabled, the workflow checks the actual
PR merge diff against its first parent. A narrow docs allowlist skips Rust.
All other changes select the whole workspace. The quick path tests the launcher and builds one
ci-test archive and launcher per run attempt. Three hash partitions consume
the same artifact on matching hosts. All expected jobs must succeed for
tests-passed. A PR into main, main push, tag, manual dispatch or dev PR with
`full-ci` uses the full path. Rerun the workflow after adding that label. It overrides the documentation shortcut. No cross-run artifact reuse. See
`.github/workflows/ah-engine.yml` and `.github/scripts/quick-select-test.sh`.

### Local pre-push gate

Use the tiers above. From ah-engine run `cargo fmt --all --check`,
`cargo check --workspace --tests --locked` and
`cargo clippy --workspace --all-targets --locked -- -D warnings` for integration.
For generated plugin changes run `cargo run --locked --bin ah-regen`, inspect
the diff, then run it with `-- --check`. Include the reference, hooks_files,
roles, defaults_failover and docs_coverage modules as appropriate. The repository
entry index has a separate check, `node tools/gen-agents-catalog.js --check`
from the root. See the audit for the local validation limits.

## Releases

The plugin and the engine have separate versions and separate release procedures. A release is a maintainer task.

- **Plugin:** [RELEASING.md](../RELEASING.md). Bump `plugins/anti-hall/.claude-plugin/plugin.json` (the version authority; the Codex manifest, `package.json` and `package-lock.json` track it), add a `CHANGELOG.md` section, sweep the docs, run the engine-native tests (there is no Node test suite), then a pull request `dev` to `main` and a tag after the merge. Check the GitHub Actions result before calling a release done. Before tagging, also run `claude plugin validate plugins/anti-hall` (Claude Code 2.1.290+; offline, no login). CI runs it in the non-required `plugin-validate` job of `.github/workflows/ah-engine.yml` with a pinned CLI version; it is not part of the required `tests-passed` check, so a CLI release that tightens validation cannot block unrelated merges. Re-run it locally after bumping the pin.
- **Engine:** [`ah-engine/RELEASING.md`](../ah-engine/RELEASING.md). Bump `version` in `ah-engine/Cargo.toml`, run the prepare workflow, merge the pull request that updates `ah-engine.lock`, then push the tag `ah-engine-vX.Y.Z`.

## Repository layout

| Path | What |
|---|---|
| `plugins/anti-hall/hooks/` | Claude hook manifest, registry and install script |
| `plugins/anti-hall/codex/` | Codex hook manifest and skills. The engine provides `install-codex` |
| `plugins/anti-hall/skills/` | shipped Claude skills |
| `ah-engine/` | the Rust engine: its own Cargo workspace, docs, tests and CI. Layout in [`ah-engine/README.md`](../ah-engine/README.md) |
| `ah-engine/src/`, `crates/`, `tests/`, `scripts/` | root engine, member crates, tests, build and release scripts |
| `plugins/anti-hall/engine/` | the engine's configuration, which ships with the plugin: `defaults/*.toml` (every setting, table, message and the dispatch table, listed by `defaults/index.toml`) and `rules.json`. **Tune in these files; the engine only runs them.** It reads them at run time (start-up, plugin update, file change), never from `ah-engine/` and never from the binary |
| `tests/` | hook and installation fixtures |
| `tools/` | repository generators and site tooling |
| `docs/` | the guide, the engine overview and the knowledge-base files |

## Coding standards

- **Plugin:** keep the shipped hooks independent of Node. Preserve each guard’s failure policy and verify its behavior with an actual payload.
- **Both ports:** a change to a hook, skill or model-routing doc lands on the Claude side and the Codex mirror, or the pull request says why one side does not apply ([AGENTS.md](../AGENTS.md)).
- **Settings:** every feature has a key in `plugins/anti-hall/engine/defaults/settings_cli.toml`; change settings through `/anti-hall:settings`, never by hand.
- **Engine:** no hardcoded tunables, tables or messages (D17): they live in the plugin's `engine/defaults/*.toml` with a `doc`, read at run time, never compiled in. Every public item has `//!` or `///` docs, errors are typed, and `rustfmt.toml` sets the width. Clippy and `cargo doc` run with warnings denied. Tests take no timing dependence (CI runners are slower), never touch the real home, and reap every daemon they start.
- **Dependencies:** a Rust crate you add is at its latest released version, and an old pin needs a written reason in `ah-engine/DECISIONS.md` (D84).
- **Docs:** a new hook, skill or setting is documented in `docs/GUIDE.md`, `llms.txt` and the briefing skill; the hygiene tests name what is missing. Mark unbuilt work "planned (D-n)".
- **Public repo:** shipped files stay project- and user-agnostic: no private names, paths or emails, other than the author credit.

## Keeping this guide true

`ah-engine/scripts/doc-check.sh` clones this checkout into a scratch directory, isolates `HOME`, runs `nice -n 19` with `CARGO_BUILD_JOBS=2`, and runs every fenced `sh` block of this file in order, stopping at the first failure. Only fences opened with exactly `` ```sh `` are run. Place one of these comments directly above a block to control it:

| Comment | Effect |
|---|---|
| `<!-- doc-check: skip (reason) -->` | not run: needs credentials, installs globally or writes outside the clone |
| `<!-- doc-check: needs tool ... -->` | run only when every tool is installed, otherwise skipped and reported |
| `<!-- doc-check: long -->` | a full test suite; skipped with `--fast` |

The CI job `doc-check` in `.github/workflows/ah-engine.yml` runs it on macOS Apple silicon (the Linux leg runs on a manual dispatch or a tag only).

<!-- doc-check: skip (it would run itself) -->
```sh
ah-engine/scripts/doc-check.sh --fast
```
