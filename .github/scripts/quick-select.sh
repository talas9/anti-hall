#!/usr/bin/env bash
# One repo-relative path per line. Only a known, nonempty documentation diff
# may skip Rust. In CI use the checked-out merge against its first parent.
set -euo pipefail
if [ "${1:-}" = --merge ]; then
  # Use a file so Git errors cannot turn a partial path list into a docs skip.
  paths=$(mktemp)
  trap 'rm -f "$paths"' EXIT
  git diff --no-renames --name-only HEAD^1 HEAD > "$paths"
  if ! git diff --quiet --no-renames --diff-filter=D HEAD^1 HEAD; then
    echo run=true
    exit 0
  fi
  exec < "$paths"
elif [ "${1:--}" != - ]; then
  exec < "$1"
fi
run=true
docs=0
while IFS= read -r path || [ -n "$path" ]; do
  case "$path" in
    docs/AH-ENGINE.md|docs/DEVELOPMENT.md) docs=0; break ;;
    docs/*.md|README.md|CHANGELOG.md) docs=1 ;;
    *) docs=0; break ;;
  esac
done
if [ "$docs" = 1 ]; then run=false; fi
echo "run=$run"
