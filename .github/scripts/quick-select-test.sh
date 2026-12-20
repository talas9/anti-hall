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
expect true ah-launcher/src/gate.rs
expect true .github/scripts/quick-select.sh
expect true .github/workflows/ah-engine.yml
expect true unknown
[ "$(bash quick-select.sh </dev/null)" = run=true ]

# Exercise the actual Git comparison independently of Actions and the owner's checkout.
selector="$PWD/quick-select.sh"
entry="$PWD/../../dev"
launcher="$PWD/../../ah-launcher/test.sh"
lane="$PWD/../../ah-engine/scripts/lane-tests.sh"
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

# Exercise the local compile hint with real Git paths and a recording Cargo.
# None of these calls compiles or executes product code.
mkdir -p .git/bin ah-engine/scripts
cp "$entry" dev
cp "$lane" ah-engine/scripts/lane-tests.sh
for member in ah-store ah-core ah-daemon; do
  mkdir -p "ah-engine/crates/$member/src"
  touch "ah-engine/crates/$member/Cargo.toml" "ah-engine/crates/$member/src/lib.rs"
done
cat > .git/bin/cargo <<'SH'
#!/bin/sh
echo "$*"
if [ "$1" = test ]; then
  echo "test result: ok. 1 passed"
  exit "${LAUNCHER_STATUS:-0}"
fi
case "$*" in
  *missing*) exit 4 ;;
  *broken*) exit 101 ;;
esac
SH
chmod +x .git/bin/cargo
export PATH="$PWD/.git/bin:$PATH" AH_DEV_BASE=HEAD
checkpoint() {
  git add -A
  git commit -qm checkpoint
}
check_hint() {
  local got
  got=$(bash dev check --changed)
  [ "$got" = "check --locked $1" ] || { echo "unexpected hint $got, expected $1" >&2; exit 1; }
}
checkpoint
check_hint --workspace
echo a > ah-engine/crates/ah-store/src/a.rs
check_hint '-p ah-store'
echo b > ah-engine/crates/ah-store/src/lib.rs
git add ah-engine
check_hint '-p ah-store'
AH_DEV_BASE=missing-ref check_hint --workspace
echo c > ah-engine/crates/ah-daemon/src/lib.rs
check_hint '-p ah-daemon -p ah-store'
echo d > ah-engine/crates/ah-core/src/lib.rs
check_hint --workspace
checkpoint
mv ah-engine/crates/ah-store/src/lib.rs .git/lib.saved
check_hint --workspace
checkpoint
echo config > ah-engine/Cargo.toml
check_hint --workspace
# One empty selector must not mask a broken build or skip policy.
rc=0
calls=$(bash dev lane missing broken budget) || rc=$?
[ "$rc" = 101 ] && [ "$(echo "$calls" | wc -l)" -eq 4 ] && [[ $calls == *"--profile policy" ]] || exit 1

# Quick skips only the fresh historical build. Launcher errors still run quick.
mkdir ah-launcher
cp "$launcher" ah-launcher/test.sh
quick=$(ah-launcher/test.sh)
full=$(ah-launcher/test.sh --full)
[[ $quick == *"--skip live_rollback_preserves_the_real_old_operator_bundle"* ]] || exit 1
[[ $full == *"--test-threads=1"* && $full != *--skip* ]] || exit 1
rc=0
calls=$(LAUNCHER_STATUS=101 bash dev verify) || rc=$?
[ "$rc" = 101 ] && [[ $calls == *"--profile quick"* ]] || exit 1
