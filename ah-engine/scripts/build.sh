#!/usr/bin/env bash
# Local release build of ah-engine (D56): host target by default, or --target <triple>.
# --checks first runs the full local checks: fmt --check, clippy -D warnings, doc -D warnings and the tests.
# Prints the artifact path and its sha256. The release flags live here and are covered by fingerprint.sh (D68).
set -euo pipefail

usage() { echo "usage: build.sh [--target <triple>] [--checks]" >&2; exit 2; }

target=""
checks=0
while [ $# -gt 0 ]; do
  case "$1" in
    --target) [ $# -ge 2 ] || usage; target="$2"; shift 2 ;;
    --checks) checks=1; shift ;;
    *) usage ;;
  esac
done

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
# shellcheck source=lib-target.sh
. "$root/scripts/lib-target.sh"

if [ -z "$target" ]; then
  target="$(rustc -vV | sed -n 's/^host: //p')"
fi

if [ "$checks" = 1 ]; then
  cargo nextest --version >/dev/null || { echo "install cargo-nextest before --checks" >&2; exit 2; }
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --locked -- -D warnings
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  # The tests build their own binary: keep it out of the release target directory.
  # Several integration modules change process-global state. Select all non-ignored
  # tests with nextest's release filter, keeping the original debug Cargo profile.
  checks_dir=$(cargo_target_dir "$root")
  (
    export CARGO_TARGET_DIR="$checks_dir/checks"
    cargo nextest run --workspace --locked --profile release --no-tests=fail -j 1
    cargo test --workspace --locked --doc
  )
fi

# Build-path independence: strip the checkout and cargo home from embedded paths.
# The logical and the physical checkout path can differ (symlinks), so both are remapped.
root_phys="$(pwd -P)"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
flags="--remap-path-prefix=${root}=. --remap-path-prefix=${cargo_home}=/cargo"
[ "$root_phys" = "$root" ] || flags="$flags --remap-path-prefix=${root_phys}=."
export RUSTFLAGS="$flags"
# C code compiled by build scripts (quickjs asserts, __FILE__) embeds absolute paths of the build directory; rustc's remap does not reach it.
cflags="-ffile-prefix-map=${root}=. -ffile-prefix-map=${cargo_home}=/cargo"
[ "$root_phys" = "$root" ] || cflags="$cflags -ffile-prefix-map=${root_phys}=."
export CFLAGS="${CFLAGS:+$CFLAGS }$cflags"

# The artifact path is cargo's own answer: the compiler-artifact line for the ah-engine bin, emitted even when the build is fresh.
msgs="$(mktemp "${TMPDIR:-/tmp}/ah-build-msgs.XXXXXX")"
trap 'rm -f "$msgs"' EXIT
# Linux targets are built UNSTRIPPED with their debug info in the binary; split-symbols.sh below keeps that build as ah-engine.debug and
# strips the shipped binary (a packed .dwp cannot name frames on its own). The code is the same; only the strip moves out of the linker.
extra=()
case "$target" in
  *-linux-*) extra=(--config 'profile.release.strip=false' --config 'profile.release.split-debuginfo="off"') ;;
esac
cargo build --release --locked --target "$target" ${extra[@]+"${extra[@]}"} --message-format=json-render-diagnostics >"$msgs"

# Test-only stand-ins (the `test-hooks` feature: e.g. the owner-force harness-process override) must never reach a shipped binary. Tests
# enable it through dev-dependencies only; a shipped build that carries it (a normal dependency or a default feature naming it) fails here.
"$root/scripts/check-test-hooks.sh" "$msgs" || { echo "build.sh: the release build carries the test-hooks feature" >&2; exit 1; }

bin="$(artifact_from_messages "$msgs" ah-engine)" || { echo "build.sh: cargo reported no ah-engine bin artifact" >&2; exit 1; }
tdir="$(cargo_target_dir "$root")" || { echo "build.sh: cannot resolve the cargo target directory" >&2; exit 1; }
[ "$bin" = "$tdir/$target/release/ah-engine" ] || { echo "build.sh: cargo reports $bin but the target directory implies $tdir/$target/release/ah-engine" >&2; exit 1; }
[ -f "$bin" ] || { echo "build.sh: missing artifact $bin" >&2; exit 1; }

case "$target" in
  *-linux-*) "$root/scripts/split-symbols.sh" "$bin" ;;
esac

# The binary must not contain the checkout or cargo home path. Each is matched as a path prefix ("$p/"),
# so a short root such as /src cannot match unrelated strings; a root under 8 characters is not checked.
for p in "$root" "$root_phys" "$cargo_home"; do
  p="${p%/}"
  if [ "${#p}" -lt 8 ]; then
    echo "build.sh: skipping the embedded-path check for '$p' (shorter than 8 characters)"
    continue
  fi
  if grep -aqF -- "$p/" "$bin"; then
    echo "build.sh: $bin embeds the path $p/" >&2
    exit 1
  fi
done

echo "artifact: $bin"
echo "sha256:   $(shasum -a 256 "$bin" | cut -d' ' -f1)"
# Keep this build's separate symbols next to the engine's state (a burst dump of the installed binary is named from them); not in CI,
# where package.sh uploads them as the release's symbols artifact. A failure is loud but does not fail the build.
if [ -z "${CI:-}" ] && [ "${AH_KEEP_SYMBOLS:-1}" != 0 ] && [ "$target" = "$(rustc -vV | sed -n 's/^host: //p')" ]; then
  "$root/scripts/keep-symbols.sh" "$bin" || echo "build.sh: WARNING: symbols of this build were not kept; a burst dump of it cannot be named" >&2
fi
