---
name: engine-lane
description: Develop, test and integrate a change to this repository's Rust engine or its verification pipeline.
---

# Engine change

Use the assigned worktree, base and build limits. Identify the owning package,
expected behavior, affected consumers and proof of failure before editing.
For incidents start with engine-debug. For board work see gh-work.

1. Keep one owner for local changes. Investigate directly and use focused checks.
   After a correction repeat only the invalidated step. Reuse unchanged evidence.
   For changes across components plan dependencies, failure modes and rollback.
   Start from the repository root. Run `./dev check --changed` or name a package.
   For a leaf fix use `./dev test ah-store budget` with the actual crate and module.
   Use `./dev it reference` for a module in the integration binary. Check the selected
   binary and nonzero counts. A profile exclusion needs a separate explicit run.
2. At completion run `./dev verify --changed` once for affected tests and policy.
   Its workspace fallback already includes quick. Use `ah-launcher/test.sh` for
   focused launcher checks. For one library module use `./dev lane -p ah-store budget`. For shared contracts,
   infrastructure or uncertain consumers use `./dev verify` and the affected
   integration or timed tests. Avoid repeating equivalent workspace coverage. Run one suite at a time. Use an isolated HOME,
   a warm target per worktree and the host's build queue when configured.
3. Keep rules, messages and tunables in plugin sources. Update both hosts.
   From ah-engine run `cargo run --locked --bin ah-regen` for generated changes,
   inspect the diff, then repeat with `-- --check`. For Node parity consult
   `ah-engine/tests/goldens/README.md`. Review changes to recorded answers.
4. For a CI failure identify the first failing step, revision, toolchain,
   profile, partition and environment. Distinguish a compile error, empty
   selection, timeout, test failure and runner cancellation. Compare with the
   base before assigning blame. On recurrence reduce the case and inspect
   state or timing. Never change a budget to make a failure disappear.
5. Report revision, scope, test counts, failures, omissions and risk. Require
   independent review of safety, IPC, persistence or release changes. Follow
   `docs/DEVELOPMENT.md` for integration and `RELEASING.md` for a release.
   Qualify release-sensitive changes with shipping binaries outside Cargo.
   Keep local checks separate from merge, deploy and publish authority.
