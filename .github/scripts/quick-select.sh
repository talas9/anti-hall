#!/usr/bin/env bash
# Decides what the pull-request quick tier (ah-engine.yml, jobs `select` and `quick`) must run, from the list of changed files.
#
# Usage: quick-select.sh <changed-files>   (one path per line, repo-relative; renames list both names; "-" reads stdin)
# Output (key=value lines, appended to $GITHUB_OUTPUT when it is set, always printed):
#   crates=true|false   run the unit / lib / per-crate integration tests of the selected packages
#   filter=<expr>       the nextest filterset for those packages (empty when crates=false)
#   it=true|false       run the `it` integration binary (split over three partitions by the workflow)
#   reason=<text>       one line saying why
#
# Package names come from `cargo metadata`, never from a list kept here. The filterset is ANDed by nextest with the profile's
# own default-filter, so the quick profile's exclusions still apply. The workflow runs it with `--workspace`: without it nextest
# sees only the root package, and package(<crate>) would select nothing.
#
# What a change selects:
#   ah-engine/crates/<dir>/**            the package living in that dir (its own tests); a crate's Cargo.toml also runs `it`
#   ah-engine/Cargo.toml|Cargo.lock, rust-toolchain*, .cargo/**, .config/**
#                                        the root package's tests and `it` (the whole graph or the profile itself changed)
#   everything else under ah-engine/     the root package's non-`it` tests and `it`
#   this workflow and this script       the same (the root package's tests and `it`)
#   more than MAX_CRATES crates, or a crate change together with anything that needs `it`: the same (never more than the root set) (a change to the gate is tested by the gate)
#   plugins/**, ah-launcher/**, docs/AH-ENGINE.md, docs/DEVELOPMENT.md
#                                        `it` (its tests read the shipped plugin files, the thin client and these two docs)
#   anything else (docs, workflows, ...) nothing beyond fmt and clippy
set -eu

# The cap: a pull request that changes more than this many workspace crates, or that needs `it` at all, runs the root package's set
# (what quick ran before, 2257 tests) and no per-crate tests, so no pull request ever runs more than that set.
MAX_CRATES="${AH_QS_MAX_CRATES:-3}"

in="${1:--}"
manifest="${AH_QS_MANIFEST:-ah-engine/Cargo.toml}"
files=$(mktemp); trap 'rm -f "$files"' EXIT
if [ "$in" = "-" ]; then cat > "$files"; else cat "$in" > "$files"; fi

# run inside the engine directory so rustup picks the toolchain pinned there
mdir=$(cd "$(dirname "$manifest")" && pwd)
meta=$(cd "$mdir" && cargo metadata --no-deps --format-version 1)
repo=$(cd "$mdir/.." && pwd)
# "<package name>\t<dir relative to the repo root>" for every workspace package
pkgs=$(printf '%s' "$meta" | jq -r --arg repo "$repo/" '.packages[] | [.name, (.manifest_path | sub("/Cargo.toml$"; "") | sub("^" + $repo; ""))] | @tsv')
root_pkg=$(printf '%s\n' "$pkgs" | awk -F'\t' '$2 == "ah-engine" { print $1 }')

all=false; it=false; root=false; sel=""
note=""
add() { case " $sel " in *" $1 "*) ;; *) sel="$sel $1" ;; esac; }

while IFS= read -r f; do
  [ -n "$f" ] || continue
  case "$f" in
    .github/workflows/ah-engine.yml|.github/scripts/quick-select.sh) all=true; it=true ;;
    ah-engine/crates/*/Cargo.toml)
      d=${f%/Cargo.toml}; p=$(printf '%s\n' "$pkgs" | awk -F'\t' -v d="$d" '$2 == d { print $1 }')
      it=true; if [ -n "$p" ]; then add "$p"; else root=true; fi ;;
    ah-engine/crates/*)
      d=$(printf '%s' "$f" | cut -d/ -f1-3); p=$(printf '%s\n' "$pkgs" | awk -F'\t' -v d="$d" '$2 == d { print $1 }')
      if [ -n "$p" ]; then add "$p"; else root=true; it=true; fi ;;
    ah-engine/Cargo.toml|ah-engine/Cargo.lock|ah-engine/rust-toolchain*|ah-engine/.cargo/*|ah-engine/.config/*)
      all=true; it=true ;;
    ah-engine/*) root=true; it=true ;;
    plugins/*|ah-launcher/*|docs/AH-ENGINE.md|docs/DEVELOPMENT.md) it=true ;;
  esac
done < "$files"

nsel=$(printf '%s\n' $sel | grep -c . || true)
filter=""
if [ "$all" = true ] || [ "$nsel" -gt "$MAX_CRATES" ] || { [ "$it" = true ] && [ -n "$sel" ]; }; then
  # what the quick tier ran before: the root package (its lib, its stand-alone test binaries and `it`), not every crate's own tests
  filter="package($root_pkg)"; note="the root package's tests (workspace-wide change, more than $MAX_CRATES crates, or a crate change that also needs it)"; it=true
else
  for p in $sel; do filter="${filter:+$filter | }package($p)"; done
  if [ "$root" = true ]; then
    # the root package's unit tests and its stand-alone test binaries; its `it` binary is the partitioned job
    filter="${filter:+$filter | }(package($root_pkg) & not binary(it))"
  fi
fi
crates=false; [ -n "$filter" ] && crates=true
if [ "$crates" = false ] && [ "$it" = false ]; then note="nothing that tests read changed: fmt and clippy only"; fi
[ -n "$note" ] || note="selected by changed paths"

out() { printf '%s=%s\n' "$1" "$2"; [ -z "${GITHUB_OUTPUT:-}" ] || printf '%s=%s\n' "$1" "$2" >> "$GITHUB_OUTPUT"; }
out crates "$crates"
out filter "$filter"
out it "$it"
out reason "$note"
