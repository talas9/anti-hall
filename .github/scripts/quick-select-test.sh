#!/usr/bin/env bash
# Exercise the same classifier used on the merge diff.
set -eu
cd "$(dirname "$0")"
expect() {
  local want=$1 actual
  shift
  actual=$(printf '%s\n' "$@" | bash quick-select.sh -)
  [ "$actual" = "run=$want" ] || { echo "unexpected $actual for $*" >&2; exit 1; }
}
expect false README.md docs/ENGINEERING-AUDIT.md
expect true ''
expect true docs/AH-ENGINE.md
expect true docs/DEVELOPMENT.md
expect true docs/fixture.json
expect true docs/ordinary.md ah-engine/crates/ah-store/src/budget.rs
expect true plugins/anti-hall/README.md
expect true ah-engine/.cargo/config.toml
expect true .github/scripts/quick-select.sh
expect true .github/workflows/ah-engine.yml
expect true unknown
[ "$(bash quick-select.sh </dev/null)" = run=true ]
