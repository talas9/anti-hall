#!/usr/bin/env bash
# The full ah-engine test suite, plus the suite-level proof that no daemon survives it (D7): any `ah-engine serve`
# process started from this build tree during the run and still alive afterwards fails the run, even when every test
# passed. Extra arguments go to the runner: `cargo nextest run` when cargo-nextest is installed (per-test timeouts from
# .config/nextest.toml, one process per test), else plain `cargo test` (print how to install nextest). Doctests always run
# through `cargo test --doc` (nextest cannot run them).
# Environment the suite needs: the thin client binary (`ah-hook`, crate ../ah-launcher) for crashloop_drill, engine_update, flip_parity and
# tests/common: build it first (`cargo build --release` in ../ah-launcher) or point AH_HOOK_BIN at one; without it those tests panic with that
# instruction. Unit tests keep their scratch state under this checkout's target/ (bootstrap::state_dir), whatever CARGO_TARGET_DIR is.
set -u
cd "$(dirname "$0")" || exit 1
tree="$PWD/target"
daemons() { ps -Ao pid,command | grep -F "$tree" | grep -F "ah-engine serve" | grep -v grep | awk '{print $1}' | sort; }
before="$(daemons)"
# Plugin directory limits (file count, non-image size): needs no build, so it runs first and every other check still reports.
checks_rc=0
sh tests/plugin-dir-limits.sh || checks_rc=1
# Lint gate: clippy with the `[lints]` table of Cargo.toml (unwrap/expect, discarded results, unsafe comments, dbg/todo) and
# every warning an error. --release shares its build products with the test run below.
cargo clippy --workspace --release --all-targets -- -D warnings || exit 1
if cargo nextest --version >/dev/null 2>&1; then
  # CI (GitHub Actions sets CI=true) runs the `ci` profile of .config/nextest.toml; anywhere else the default one
  profile=default
  [ "${CI:-}" = true ] && profile=ci
  # AH_TEST_PROFILE names another profile (the nightly run: `nightly`, the whole suite)
  profile="${AH_TEST_PROFILE:-$profile}"
  # Which profile when (docs/DEVELOPMENT.md, "Test packs"): lane / policy / dev are run with `cargo nextest` directly (scripts/lane-tests.sh);
  # this script is the full gate: release and nightly (everything), ci, soak, record.
  # The wall-clock budget tests (a p95 in microseconds) measure the machine when the suite's own Node sweeps load every
  # core, so they run after the suite, one at a time, and nothing of the suite runs beside them. The memory soak is one of
  # them: its daemon's watchdog (daemon.stuck_ms) restarts it when a single request takes 8 s, which a 4-core runner shared
  # with three Node sweeps did three times (CI run 37854799458), and the test asserts zero restarts. The reliability and spool
  # tests are timing-driven too (queue overflow, a 1.5 s client deadline, a state dir removed under a running daemon) and
  # each failed once on a loaded runner for a different reason (the schedule tests assert a 250 ms start latency), so they run alone as well.
  # The memory soak is in the `soak` test group, which the default profile leaves out (its default-filter): locally it runs
  # with `--profile soak` once per release train; CI runs it (and the benches) in the nightly profile, not the PR gate.
  timed='binary(telemetry_overhead) | binary(script_latency) | test(/^memory_soak::/) | test(/^reliability::/) | test(/^spool::/) | test(/^schedule::/) | test(/^daemon::overload_tests::(under_an_advisory_flood|every_recorder_of_a_session|advisory_work_is_not_starved)/)'
  # AH_TEST_CARGO_PROFILE=<cargo profile> (CI's full macOS pack sets `ci-test`) builds and runs the bulk of the suite on that profile
  # (Cargo.toml: release speed, no fat LTO, 16 codegen units), because LTO-linking ~36 test binaries took 106-111 min on the macOS
  # runner. The wall-clock tests (`$timed`, the benches and the DevSwarm scale budget) run alone with their budgets unchanged, on
  # the same fast profile by default: ci-test is opt-level 3 like release (only fat LTO / 1 codegen unit differ), and it reuses the
  # bulk build's artifacts, whereas a separate `--release` build of the timed targets took 65m27s on the macOS runner (7m13s on
  # Ubuntu; full pack run 40799356911). AH_TEST_TIMED_PROFILE=release runs them on the shipping profile instead (the nightly
  # may set it); any other value names a cargo profile. Only the targets that hold the timed tests are selected (the lib's unit
  # tests carry schedule:: / spool::, `it` carries reliability:: / memory_soak::). Unset, everything runs on release as before.
  fast="${AH_TEST_CARGO_PROFILE:-}"
  # --workspace on every nextest pass: Cargo.toml has no default-members, so without it only the root package's tests run and the
  # crates/* tests (ah-daemon schedule::, ah-store spool::, ...) never do. The timed passes need it too: `$timed` excludes those
  # crates' wall-clock tests from the bulk run.
  if [ -n "$fast" ]; then
    timed="$timed | binary(watch_bench) | test(the_thread_stays_inside_its_budget_at_scale)"
    cargo nextest run --cargo-profile "$fast" --profile "$profile" --workspace -E "not ($timed)" "$@"
    rc=$?
    timed_profile="${AH_TEST_TIMED_PROFILE:-$fast}"
    if [ "$timed_profile" = release ]; then timed_flag="--release"; else timed_flag="--cargo-profile $timed_profile"; fi
    # shellcheck disable=SC2086 # timed_flag is deliberately split into its two words
    cargo nextest run $timed_flag --profile "$profile" -j 1 --no-tests=pass --workspace --lib --test it --test script_latency \
      --test telemetry_overhead --test watch_bench -E "$timed" "$@" || rc=1
    # the task_stop_cost bench is #[ignore]d (it builds a 200 MB transcript): named here, so only this timed pass runs it, and not
    # under the `ci` profile (the pull-request gate; the nightly tier sets AH_TEST_PROFILE=nightly)
    # shellcheck disable=SC2086
    [ "$profile" = ci ] || cargo nextest run $timed_flag --profile "$profile" -j 1 --no-tests=pass --test it -E 'test(/^task_stop_cost::/)' --run-ignored only "$@" || rc=1
  else
    cargo nextest run --release --profile "$profile" --workspace -E "not ($timed)" "$@"
    rc=$?
    cargo nextest run --release --profile "$profile" -j 1 --no-tests=pass --workspace -E "$timed" "$@" || rc=1
    # the task_stop_cost bench is #[ignore]d (it builds a 200 MB transcript): named here, so only this timed pass runs it, and not
    # under the `ci` profile (the pull-request gate; the nightly tier sets AH_TEST_PROFILE=nightly)
    [ "$profile" = ci ] || cargo nextest run --release --profile "$profile" -j 1 --no-tests=pass --test it -E 'test(/^task_stop_cost::/)' --run-ignored only "$@" || rc=1
  fi
  if [ "$rc" -eq 0 ]; then
    cargo test --release --workspace --doc
    rc=$?
  fi
else
  echo "note: cargo-nextest not found, falling back to cargo test (install: cargo install --locked cargo-nextest, or taiki-e/install-action in CI)" >&2
  cargo test --release --workspace "$@"
  rc=$?
fi
# The reload-memory guard (tests/it/mem_reload.rs) has a release-build heap cap and is ignored in debug builds: run it here, in
# release, with --include-ignored, print its figure, and fail the gate when it did not run, so it cannot drop out silently.
if [ "$rc" -eq 0 ]; then
  mem_out="$(cargo test --release --test it -- mem_reload:: --include-ignored --nocapture 2>&1)"
  mem_rc=$?
  printf '%s\n' "$mem_out" | grep -E 'RELOAD x|test result' >&2
  if [ "$mem_rc" -ne 0 ] || ! printf '%s\n' "$mem_out" | grep -q '1 passed'; then
    echo "FAIL: tests/it/mem_reload.rs did not pass in release" >&2
    rc=1
  fi
fi
# The shell checks run whatever the cargo steps said, each on its own, so none is skipped and the exit code stays honest.
sh tests/wrapper.sh || rc=1
sh tests/bootstrap.sh || rc=1
[ "$checks_rc" -eq 0 ] || rc=1
sleep 0.3
survivors="$(comm -13 <(printf '%s\n' "$before") <(daemons))"
if [ -n "$survivors" ]; then
  echo "FAIL: daemons survived the test run: $(echo "$survivors" | tr '\n' ' ')" >&2
  # which daemons, from which test (their state directory is in the command line or the environment of the test that made it)
  ps -Ao pid,ppid,etime,command | grep -F "ah-engine serve" | grep -v grep >&2 || true
  for p in $survivors; do
    if [ -r "/proc/$p/environ" ]; then tr '\0' '\n' <"/proc/$p/environ" | grep -E '^(AH_ENGINE_DIR|HOME|CARGO_PKG_NAME|NEXTEST_TEST_NAME)=' | sed "s/^/  $p: /" >&2
    else ps eww -p "$p" 2>/dev/null | tr ' ' '\n' | grep -E '^(AH_ENGINE_DIR|NEXTEST_TEST_NAME)=' | sed "s/^/  $p: /" >&2; fi
  done || true
  exit 1
fi
exit $rc
