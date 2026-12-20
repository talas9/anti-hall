#!/usr/bin/env bash
# Gate tests need the last socket/lock descriptor to close immediately.
# Keep concurrent child launches in other unit tests out of that interval (#1487).
set -euo pipefail
cd "$(dirname "$0")"
cargo test --locked --quiet -- --test-threads=1 | awk '
  { print }
  /^test result: ok\. [1-9][0-9]* passed/ { ran = 1 }
  END { if (!ran) { print "No passing launcher tests" > "/dev/stderr"; exit 1 } }
'
