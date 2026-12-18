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

# Exercise the actual Git comparison independently of Actions and the owner's checkout.
selector="$PWD/quick-select.sh"
repo=$(mktemp -d)
trap 'rm -rf "$repo"' EXIT
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
git init -q "$repo"
cd "$repo"
git config user.email fixture@example.invalid
git config user.name fixture
snapshot() {
  git add -A
  git commit -qm fixture --allow-empty
  [ "$(bash "$selector" --merge)" = "run=$1" ] || { echo "unexpected diff for $2" >&2; exit 1; }
}
git commit -qm base --allow-empty
mkdir docs
echo text > docs/example.md
snapshot false docs
snapshot true empty
git mv docs/example.md docs/renamed.md
snapshot true rename
mv docs/renamed.md .git/saved
snapshot true deletion
echo text > $'docs/odd\nname.md'
snapshot true quoted
