#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# The real operator rollback fixture builds v0.308.0 in a new target.
# Keep the archive-only fixtures in quick. They still require the tag.
case "$#:${1:-}" in
  0:) set -- --skip live_rollback_preserves_the_real_old_operator_bundle ;;
  1:--full) set -- ;;
  *) echo "usage: ah-launcher/test.sh [--full]" >&2; exit 2 ;;
esac
# Exercise the gate tests with default threads. The process-heavy integration
# fixtures share wall-clock budgets with concurrent builds and need isolation.
run_launcher_tests() {
  cargo test --locked --quiet "$@" | awk '
  { print }
  /^test result: ok\. [1-9][0-9]* passed/ { ran = 1 }
  END { if (!ran) { print "No passing launcher tests" > "/dev/stderr"; exit 1 } }
'
}
run_launcher_tests --bin ah-hook
run_launcher_tests --test '*' -- --test-threads=1 "$@"
