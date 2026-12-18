#!/usr/bin/env bash
# One repo-relative path per line. Only a known, nonempty documentation diff
# may skip Rust. The caller validates completeness and handles deletes/renames.
set -euo pipefail
if [ "${1:--}" != - ]; then exec < "$1"; fi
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
