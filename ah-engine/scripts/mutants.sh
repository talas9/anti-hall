#!/usr/bin/env bash
# Mutation testing for one member crate checks module (cargo-mutants; install: cargo install --locked cargo-mutants).
# Not part of ./test.sh or CI: a run builds once per mutant, so scope it. Config: .cargo/mutants.toml.
#
#   scripts/mutants.sh git                # mutate ah-scan Git helpers, run only the lib tests under checks::git
#   scripts/mutants.sh emit_dedupe --list # extra arguments go to cargo-mutants (here: list mutants, run nothing)
#
# Output: target/mutants.out/ (missed.txt lists the surviving mutants: each one is a behaviour no test pins, or an equivalent mutant).
set -u
cd "$(dirname "$0")/.." || exit 1
if ! cargo mutants --version >/dev/null 2>&1; then
  echo "cargo-mutants not found: cargo install --locked cargo-mutants" >&2
  exit 2
fi
mod="${1:?usage: scripts/mutants.sh <checks-module> [cargo-mutants args]}"
shift
[[ $mod =~ ^[[:alnum:]_]+$ ]] || { echo "invalid checks module: $mod" >&2; exit 2; }
owner=
for dir in crates/*/src/checks; do
  if [ -d "$dir/$mod" ] || [ -f "$dir/$mod.rs" ]; then
    [ -z "$owner" ] || { echo "ambiguous checks module: $mod" >&2; exit 2; }
    owner=${dir#crates/}
    owner=${owner%%/*}
  fi
done
[ -n "$owner" ] || { echo "no such checks module: $mod" >&2; exit 2; }
path="crates/$owner/src/checks/$mod"
exec cargo mutants --package "$owner" --output target --file "$path/**/*.rs" --file "$path.rs" "$@" -- --lib "checks::$mod::"
