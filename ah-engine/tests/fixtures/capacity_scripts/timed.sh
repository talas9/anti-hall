#!/bin/sh
set -e
timeout 600 cargo test --workspace
nice -n 10 cargo build
