#!/usr/bin/env bash
# Decides whether the pull-request quick tier (ah-engine.yml, jobs `select` and `quick`) runs its tests, from the changed files.
#
# Usage: quick-select.sh <changed-files>   (one path per line, repo-relative; renames list both names; "-" reads stdin)
# Output (key=value lines, appended to $GITHUB_OUTPUT when it is set, always printed):
#   run=true|false   run the quick tests at all
#   filter=<expr>    the nextest filterset: every workspace package (lib, test binaries, `it`), from `cargo metadata`; empty when run=false
#   reason=<text>    one line saying why
#
# Rule: a pull request that changes only docs or workflow files runs no test job (fmt and clippy still run). Anything else runs the
# quick set of every workspace package, which the workflow splits over three hash partitions. "Docs or workflow" means:
#   *.md outside plugins/, ah-engine/ and ah-launcher/ (tests read those), docs/** except docs/AH-ENGINE.md and docs/DEVELOPMENT.md
#   (tests read those two), and .github/** except .github/workflows/ah-engine.yml and this script (the gate is tested by the gate).
# Any failure (unreadable input, cargo or jq failing, no root package, an empty filter with run=true) exits non-zero.
set -euo pipefail

in="${1:--}"
manifest="${AH_QS_MANIFEST:-ah-engine/Cargo.toml}"
files=$(mktemp); trap 'rm -f "$files"' EXIT
if [ "$in" = "-" ]; then cat > "$files"; else cat "$in" > "$files"; fi

run=false; n=0
while IFS= read -r f; do
  [ -n "$f" ] || continue
  n=$((n + 1))
  case "$f" in
    .github/workflows/ah-engine.yml|.github/scripts/quick-select.sh) run=true ;;
    .github/*) ;;
    docs/AH-ENGINE.md|docs/DEVELOPMENT.md) run=true ;;
    docs/*) ;;
    plugins/*|ah-engine/*|ah-launcher/*) run=true ;;
    *.md) ;;
    *) run=true ;;
  esac
done < "$files"
# no changed files listed: nothing proves the change is harmless, so run
[ "$n" -gt 0 ] || run=true

filter=""
if [ "$run" = true ]; then
  # package name from `cargo metadata`, never a list kept here; run inside the engine directory so rustup picks the pinned toolchain
  mdir=$(cd "$(dirname "$manifest")" && pwd)
  meta=$(cd "$mdir" && cargo metadata --no-deps --format-version 1)
  root_pkg=$(printf '%s' "$meta" | jq -er --arg m "$mdir/Cargo.toml" '.packages[] | select(.manifest_path == $m) | .name')
  [ -n "$root_pkg" ] || { echo "quick-select: no root package in $manifest" >&2; exit 1; }
  # every workspace package, not only the root: the crates under crates/* hold their own tests (ah-engine/Cargo.toml has no
  # default-members). `--no-deps` lists exactly the workspace members; the workflow passes `--workspace` so nextest builds them.
  filter=$(printf '%s' "$meta" | jq -er '[.packages[].name | "package(" + . + ")"] | join(" | ")')
  note="the quick set of every workspace package (something tests read, or code, changed)"
else
  note="only docs or workflow files changed: fmt and clippy only"
fi
if [ "$run" = true ] && [ -z "$filter" ]; then echo "quick-select: run=true with an empty filter" >&2; exit 1; fi

out() { printf '%s=%s\n' "$1" "$2"; [ -z "${GITHUB_OUTPUT:-}" ] || printf '%s=%s\n' "$1" "$2" >> "$GITHUB_OUTPUT"; }
out run "$run"
out filter "$filter"
out reason "$note"
