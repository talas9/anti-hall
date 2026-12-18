#!/usr/bin/env bash
# Policy gates plus each requested module. Profile definitions live in .config/nextest.toml.
set -eu
cd "$(dirname "$0")/.."
[ "$#" -ge 1 ] || { echo "usage: $0 <module>..." >&2; exit 2; }
for m in "$@"; do
  [[ $m =~ ^[[:alnum:]_]+(::[[:alnum:]_]+)*$ ]] || { echo "invalid Rust module: $m" >&2; exit 2; }
done
echo "Lane excludes parity, benches, soak and timing drills (including schedule and spool)." >&2
echo "For excluded unit tests use ./dev test <package> <module> from the repository root." >&2
# Separate selections so a typo or excluded module cannot hide behind a real match.
# Keep collecting module and policy diagnostics. A real failure takes precedence
# over an empty selection (4), so a failed build can never prove a negative case.
rc=0
run_pack() {
  local name=$1 result=0
  shift
  nice -n 10 cargo nextest run --locked --workspace -j 2 --no-tests=fail --no-fail-fast "$@" || result=$?
  echo "pack result: $name $result" >&2
  if [ "$result" != 0 ] && { [ "$rc" = 0 ] || [ "$rc" = 4 ]; }; then rc=$result; fi
}
for m in "$@"; do
  echo "lane: $m" >&2
  run_pack "lane/$m" --profile lane -E "test(/(^|::)$m::/)"
done
run_pack policy --profile policy
exit "$rc"
