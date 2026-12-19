#!/usr/bin/env bash
# Behavioral smoke. Run with the normal test toolchain and a warm target.
set -euo pipefail
cd "$(dirname "$0")/../.."
for m in budget backup funnel maintain; do
  ./dev test ah-store "$m"
done
# Intentionally outside lane. Execute the real timed module separately.
./dev test ah-daemon schedule
must_be_empty() {
  local rc=0
  "$@" || rc=$?
  # nextest's NO_TESTS_RUN exit code. A compile error must not satisfy the test.
  [ "$rc" = 4 ] || { echo "expected no tests (4), got $rc for $*" >&2; exit 1; }
}
must_be_empty ./dev test ah-store unknown_module_1441
# All selectors run independently. Check each result, including policy, so two
# empty selections cannot pass as a positive member test followed by a typo.
result=$(must_be_empty ./dev lane budget unknown_module_1441 schedule 2>&1) || { echo "$result" >&2; exit 1; }
echo "$result"
for expected in 'pack result: lane/budget 0' 'pack result: lane/unknown_module_1441 4' 'pack result: lane/schedule 4' 'pack result: policy 0'; do
  grep -Fqx "$expected" <<< "$result"
done
