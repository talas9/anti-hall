#!/usr/bin/env bash
# Fail when a cargo build's JSON messages (`--message-format=json...`, the file given) show a compiled artifact that carries the
# `test-hooks` feature (test-only stand-ins such as the owner-force harness-process override must never reach a shipped binary).
#
# One awk pass reads the whole file and decides at its end: no pipeline, so no early reader exit (`grep -q`) can SIGPIPE the writer
# and turn a match into a non-zero pipeline status that reads as "no match" (fail open). An unreadable file fails too (awk exits 2).
set -euo pipefail

msgs="${1:?usage: check-test-hooks.sh <cargo-json-messages>}"

if ! names="$(
  awk '
    index($0, "\"reason\":\"compiler-artifact\"") && index($0, "\"test-hooks\"") {
      hit = 1
      name = $0
      if (sub(/.*"target":[{][^}]*"name":"/, "", name)) { sub(/".*/, "", name); seen[name] = 1 }
    }
    END {
      if (!hit) exit 0
      for (n in seen) printf "%s ", n
      exit 1
    }
  ' "$msgs"
)"; then
  echo "check-test-hooks: the build carries the test-hooks feature, or $msgs could not be read (crates: ${names:-none named})" >&2
  exit 1
fi
