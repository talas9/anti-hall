#!/usr/bin/env bash
# Deterministic build fingerprint of ah-engine (D68). Prints one sha256 hex string.
#
# Inputs covered (paths relative to ah-engine/; a missing input is skipped, not an error):
#   src/**            Rust sources
#   crates/**         the workspace member crates of the split (#848)
#   Cargo.toml        manifest and release profile
#   Cargo.lock        resolved dependencies
#   rust-toolchain.toml  pinned toolchain
#   targets.json      the target set
#   scripts/build.sh, scripts/lib-target.sh, scripts/package.sh, scripts/package-src.sh   build flags and archive layout
#   README.md, ../LICENSE   packed into the archives
#   ../ah-launcher: src, Cargo.toml, Cargo.lock, rust-toolchain.toml   the thin client (ah-hook) packed into the same archives
# Not covered: tests/, other docs, CI workflows (they do not change the release assets), and the engine's settings, tables,
# messages and rules: those live in the plugin (plugins/anti-hall/engine/) and are read at run time, so editing them never
# changes the binary (D17, amended).
# Symlinks inside covered paths are rejected: they would hide content from the listing.
#
# Method: sha256 of each covered file, listed as "<hash>  <path>" in byte-wise path order,
# then sha256 of that listing. Independent of mtimes, checkout location and OS.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

inputs=(src crates build.rs build_support Cargo.toml Cargo.lock rust-toolchain.toml targets.json scripts/build.sh scripts/lib-target.sh scripts/package.sh scripts/package-src.sh README.md ../LICENSE ../ah-launcher/src ../ah-launcher/build.rs ../ah-launcher/Cargo.toml ../ah-launcher/Cargo.lock ../ah-launcher/rust-toolchain.toml)
present=()
for p in "${inputs[@]}"; do [ -e "$p" ] && present+=("$p"); done

if [ -n "$(find "${present[@]}" -type l)" ]; then
  echo "fingerprint.sh: symlinks are not allowed in covered paths" >&2
  exit 1
fi

find "${present[@]}" -type f | LC_ALL=C sort | while IFS= read -r f; do
  printf '%s  %s\n' "$(shasum -a 256 "$f" | cut -d' ' -f1)" "$f"
done | shasum -a 256 | cut -d' ' -f1
