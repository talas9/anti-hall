#!/usr/bin/env bash
# Repeat a single command without mixing cold/warm samples. Run the whole script
# inside any host-specific resource lock and from an isolated test environment.
set -euo pipefail
[ "$#" -ge 2 ] && [[ $1 =~ ^[1-9][0-9]*$ ]] || { echo "usage: $0 samples command [args...]" >&2; exit 2; }
n=$1
shift
logs=$(mktemp -d "${TMPDIR:-/tmp}/ah-measure.XXXXXXXX")
echo "logs=$logs"
{
  git rev-parse HEAD
  git status --short
  uname -srm
  rustc -Vv
  printf '%q ' "$@"
  printf '\n'
} > "$logs/context"
for ((i=1; i<=n; i++)); do
  rc=0
  { time -p "$@" > "$logs/$i.log" 2>&1; } 2>"$logs/$i.time" || rc=$?
  if [ "$rc" != 0 ]; then
    tail -20 "$logs/$i.log" >&2
    exit "$rc"
  fi
  awk '$1=="real" {print $2}' "$logs/$i.time" >> "$logs/wall"
  grep -E 'Summary \[|Finished .*profile|test result:' "$logs/$i.log" || :
done
LC_ALL=C sort -n "$logs/wall" | awk '{s[NR]=$1} END {
  if (NR != expected) exit 1
  printf "n=%d wall seconds min=%.3f median=%.3f max=%.3f\n", NR,s[1],(s[int((NR+1)/2)]+s[int((NR+2)/2)])/2,s[NR]
}' expected="$n"
