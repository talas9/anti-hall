# #848 crate split: chunk plan for steps 12-26

Branch `chore/848-crate-split`, worktree `~/.anti-hall/work/split-1`. Base for this plan: merge `226c97b19` (steps 6-11).
Design: `engine-crate-split-v2.md` (§2 target, §4 recipe, §5 gate, §6 step list). Layer map: `ah-engine/tests/crate_layers.toml`.
Ratchet: `ah-engine/tests/layering_baseline.txt`, **131 lines = 150 refs** at `226c97b19`.

## 0. State at this plan

| Item | State |
|---|---|
| Steps 6-10 | ✅ on the branch (`68ad8f85f..5f3632cbc`) |
| Step 11 (test fold) | ✅ merged as `226c97b19`; `nextest list` selected set + ignored flags equal to step 10 in all 10 profiles |
| WIP `86533640b` "step 12 cuts" | ⚠️ **not step 12.** It touches no `src/` file: it is an earlier partial draft of step 11 (44 of 47 folds, no doc/script updates). Superseded by the merge. **Step 12 progress: 0 of 131 lines cut.** |

## 1. Rules for every chunk agent

- Build only via `AH_CARGO_PRIO=1 CARGO_TARGET_DIR=~/.anti-hall/work/split1-target ~/.anti-hall/work/bin/cargo-q.sh …` (or a per-chunk
  target dir the lead names). No bare cargo, stash, push, pkill, AI credit. Own branch `chore/848-s12-<chunk>` off the wave base.
- **Edit only the files your chunk owns** (table §2) plus the four *shared append-only* files:
  `src/lib.rs` (one `install` line per new slot inside `init()`), `src/registry.rs` (one name in `SLOTS`),
  `tests/crate_layers.toml` (`[registry].slots`, a `layers` entry for a relayered or new module, `[moves]` removals),
  `tests/layering_baseline.txt` (re-bless with `AH_LAYERING_BLESS=1`; it may only shrink). The integrator unions these four.
- Need a change in a file another chunk owns? Do **not** edit it: use a registry slot (filled from `init()`), or record the
  dependency in your commit message and stop that line.
- Techniques: the **v1 cut table** (`engine-crate-split.md` §4 0e: Move down / Move up / Invert / Accept) is authoritative;
  each row below names its v1 technique, and a row v1 does not cover says so.
  1. **Move up**: a "low" file part that is really a feature moves (as code) into a new module under an existing higher
     prefix (e.g. `ops/…`): no `crate_layers.toml` change. **Relayering an existing path** (editing a `layers` list) changes
     the m6a map the design calls final, and the §2.2 sizes / rebuild figures depend on it: **needs the lead's OK first**.
  2. **Move down**: a small helper/type moves to a module in the lower layer; the old path keeps `pub use new::path::item;`
     so other callers need no edit (a downward re-export is legal).
  3. **Registry slot** (upward call): `OnceLock<fn …>` in the lower file, filled in `init()`, name added to `registry::SLOTS`
     and `[registry].slots`. Empty-slot policy per design §2.4.3: validators/schema fail closed; sinks/probes log one
     `registry_missing` event-log line per slot per process (stable kind, slot in details) and bump a counter.
- **HARD RULE (no hardcoding):** no new tunable, text or threshold in Rust source; the `no_hardcoded_tunables` /
  `no_compiled_config` gates must stay green.
- `missing_docs = "deny"`: every `pub(crate)` → `pub` promotion gets a doc line.

### Verify (every chunk, before its commit)

1. `cargo-q.sh check --tests` clean.
2. `cargo-q.sh nextest run --profile policy` (layering + source gates) green, and
   `AH_LAYERING_BLESS=1 cargo-q.sh nextest run -E 'test(/^layering::/)'` then `grep -c '^edge ' tests/layering_baseline.txt`
   = **previous count − N** (N = the chunk's "lines" column; the commit message states old → new).
3. The chunk's targeted tests (column "tests"): `cargo-q.sh nextest run -E '<filter>'`.
4. `every_registry_is_installed` and `init_is_complete` (`-E 'test(/^registry::/)'`) green when a slot was added.
5. Commit: `refactor(engine): #848 step 12 <chunk>: cut N back-edges (<old> -> <new>)`.

## 2. Step 12: the 131 back-edges in 13 chunks, disjoint file sets

"Lines/refs" = baseline lines (`xN` counted once) / refs. Every one of the 131 lines is owned by exactly one chunk
(checked with a script over `layering_baseline.txt`: 0 unassigned). Owned files = the source files of those lines plus the
listed origin files of a move-down.

| Chunk | Owned files (all under `ah-engine/src/`) | Cuts (baseline lines) | Lines/refs | Suggested technique | Tests |
|---|---|---|---|---|---|
| **12-1** core sinks/probes | `threads.rs`, `metrics.rs`, `burst.rs`, `memstat.rs`, `memdiag.rs` (origin) | core→mesh 7 probes (`devswarm_rt::sources::PROBE_*`, `dswire::facts::GIT_*`, `dswire::global`, `dswire::watching::work`); core→store `telemetry::emit::{counter,in_daemon x2,queue,write_child_counts}`; core→ops `memdiag::allocator_stats`; core→script `script::recache::refresh_estimate` | 13/14 | v1 Invert: `metrics` → telemetry sink, `threads` probe counters; v1 Move down: `memdiag::{allocator_stats, note_check_mem}` → core (both fns, so 12-4 only re-points); `recache::refresh_estimate`: not in v1, slot | `threads`, `metrics`, `burst`, `memstat`, `telemetry` |
| **12-2** core validators + health split | `health.rs`, `error.rs`, `defaults/load.rs`, `checks/taskkit/` (origin of `time`), `config.rs` (origin of `ClientConfig`), new `ops/health_policy.rs` | core→daemon `stopchan::health_to_context`; core→ipc `client::daemon_down_marked`; core→scan `dispatch::table` (load, error `hosts`), `hookcfg::check_shipped`, `binguard::{cooldown_binary_replaced,last_rollback,on_crashloop_trip}`, `taskkit::time`, `config::ClientConfig` | 10/10 | v1 Invert: `defaults` post-load validators (fail closed); v1 Move up: the `health` policy (crash loop, rollback, stop context) → an ops module, `evlog` (`log_event`, `now_ms`, `fnv`) stays in core (also moves the 0d evlog capture slot); `error.rs dispatch::table::hosts`: v1 Move down of `dispatch::table` is 12-11b, so a slot or wait |  `defaults`, `health`, `error`, `config`, `fail_closed_matrix`, `crashloop_drill` |
| **12-3** procwatch helpers | `procwatch/{broker,disk,mod,orphan,resource}.rs`, `checks/git/util.rs`, `checks/guardkit/settings.rs`, `checks/guardkit/msg.rs`, `script/session.rs` (origin) | core→scan `checks::git::util` x5, `checks::guardkit::settings` x6 (7 refs), `guardkit::msg`; scan→script `guardkit/settings.rs script::session` | 12/13 | move the used `git::util` fns and the `settings::get_*` accessors down to core (old paths re-export): **not in v1** (v2-added refs); v1 Move down: `script::session` → core | `procwatch`, `guardkit`, `git`, `settings` |
| **12-4** store CLI + scan types | `telemetry/mod.rs`, `telemetry/cli.rs`, `obs/diagverbs.rs`, `backup.rs`, `spool.rs`, `funnel.rs`, `checks/mod.rs`, `rules.rs`, `reqenv.rs`, `dispatch/combine.rs` | store→agents `cost_report` x2, `transcript_path`; store→ipc `client` (spool, telemetry/cli), `client::exchange`; store→jev `drain_stats x2`; store→scan `Verdict`, `rules::Action`, `combine::{HookResult x2,json_blocks,channel_keys}`; store→script `script::host::tail_entries`; host→ops `checks/mod.rs memdiag::note_check_mem`; scan→daemon `rules.rs skillgen::compose`; core→scan `reqenv.rs checks::run_env_guarded` | 17/18 | v1 Move up: telemetry report/CLI (`cost_report`, `drain_stats`, `funnel::report`) and `obs/diagverbs` → new ops modules; v1 Move up `spool` → ipc and `funnel` → daemon are **relayers (map change, needs lead OK)**, else slots; v1 Move down: `checks::run_env_guarded` → `reqenv`; `Verdict`/`rules::Action`/`dispatch::combine` → scan per v1, but store still needs them: put the types in a store-layer module (**deviation, needs lead OK**) or slot; `note_check_mem`: re-point to 12-1's core path; `tail_entries`, `skillgen::compose`, `client::exchange`: not in v1, slots | `telemetry`, `funnel`, `spool`, `backup`, `rules`, `checks::`, `reqenv`, goldens |
| **12-5** store learn/actlog | `learn.rs`, `actlog.rs`, `dsact/exec.rs` (origin) | store→scan `git::util`, `guardkit::settings`, `dispatch::combine`; store→daemon `dispatch::native{,::evaluate}`; store→mesh `dsact::exec::{append_line,write_atomic}` | 7/7 | v1 Move up: `learn` → daemon (**relayer, needs lead OK**; otherwise re-point to 12-3/12-4 paths + slot for `dispatch::native`); v1 Move down: `dsact::exec::{append_line, write_atomic}` → core `atomic` | `learn`, `actlog`, `dsact` |
| **12-6** tasks helpers | `checks/agent_scan/mod.rs` (origin), `script/tasks_cache.rs` (origin), `checks/guardkit/{jsdiff_sites,tail}.rs`, `transcript/{persist,store,view}.rs`, `dssup/retention/apply.rs`, `meshw/{archiveverb,dsbverbs,plan}.rs`, `devswarm_rt/sources.rs`, `script/host_seat.rs` (origin of `seat_verdict`) | scan→tasks `agent_scan::{parse_json x2,read_line_bounded,lines x4}`, `tasks_cache::{digest_at x4,first_line_start}`; mesh→tasks `agent_scan::iso_utc` x5 refs, `taskstate::tail`; mesh→host `dsbverbs script::host_seat::seat_verdict` | 12/19 | design §2.2: move `parse_json, read_line_bounded, lines, hhmm, iso_utc, mtime_ms, digest_at, first_line_start` to one scan module (e.g. `transcript/jsonl.rs`), old paths re-export; v1 Move down: `seat_verdict` → mesh (12-8 then re-points `actverbs`; one home, no second slot); `taskstate::tail`: not in v1, slot | `agent_scan`, `taskstate`, `transcript`, `tasks_cache`, `dssup`, `meshw` |
| **12-7** jev sweep | `jev/arrival.rs`, `jev/sweep.rs`, `jev/sweep/act.rs`, `jev/cli.rs` (the only jev-layer user of `jev::sweep`; the others are `dswire/mod.rs:134` and `cli.rs:835`, both higher), `meshw/common.rs`, `meshw/store.rs` | jev→mesh `meshw::common::{rotate_if_over,Inv}`, `meshw::store::hex`, `devswarm_rt::{Cfg::from_defaults,Snapshot x2,state}`, `mesh::MeshReader`, `meshw::plan::{log_needs_rotation,record,update_with}` | 10/11 | v1 Invert: `jev/sweep` → `devswarm_rt::Snapshot` (the caller passes the snapshot in); v1 Move down: `rotate_if_over`, `hex` → core; `Inv`, `MeshReader`, `meshw::plan::*`, `Cfg::from_defaults`: not in v1 (v2-added) → same inversion (pass in) or slot; relayering `jev/sweep*` to mesh = map change, needs lead OK; **do not edit `meshw/plan.rs`** (12-6) | `jev`, `sweep`, `meshw` |
| **12-8** mesh up-calls | `dswire/{cli,consume}.rs`, `meshw/{send,actverbs,tickarm}.rs`, `migrate/mod.rs`, `wakew/stale.rs`, `dsact/decide.rs`, `ghrt/parse.rs`, `ghrt/tests.rs`, `jev/report.rs` | mesh→agents `wake::run_merged`, `native_wake::wake`; mesh→host `actverbs seat_verdict`; mesh→ops `devswarm_compat::cached`, `codex::conserving_active`, `hooksgen::upgrade_hooks`, `install_codex::write_changed`, `slcfg::upgrade_commands`, `operator::update{,::marketplace_dir}`; mesh→script `run_forced` x2, `call_fn` x2; jev→ops `ops`, jev→script `call_fn` | 15/16 | the **`ScriptRunner`** slot (design v2 §2.2, replaces `call_fn`/`run_forced`, also serves `jev/report`); v1 Invert: mesh → agents wake, `meshw/tickarm` auto-upgrade fn; v1 Move down: `operator::update::marketplace_dir` → core; `actverbs seat_verdict`: re-point to 12-6's mesh home; v1 Move up: `jev/report.rs` (CLI) → an ops module; `devswarm_compat::cached`, `install_codex`, `slcfg`, `hooksgen::upgrade_hooks`: same upgrade-fn slot; move `ghrt/tests.rs:724` to `tests/it` (§2.5) | `dsact`, `dswire`, `ghrt`, `migrate`, `wakew`, `meshw`, goldens |
| **12-9a** script host.rs | `script/host.rs` | script→host `host_{b3,childturn,d,mesh,parentinbox,port,seat}::install`, `reset_call` x3, `end_call`, `drop_store_cache`, `rec_json x2`, `checks::compact_decl`; script→agents `Env`, `guard_rows`, `owner_named x2` | 17/19 | `register_host(installer)` + a reset-hook list (design §2.4.4); `init()` registers the 7 installers; agents refs = slot or move-down of the small types | `script::`, `host_tests*`, all goldens + Node parity |
| **12-9b** script rest | `script/{golden,host_transcript,host_ts,mod,tool_use_scan,host_port}.rs`, `checks/taskstate/store.rs`, `hookio.rs`, `setup/jev_setup.rs` (origin of `review`) | script→host `host_b3::local_time x2`, `emit_dedupe::scan_tail`, `idle_agent_sweep::{codex,scan x4}`, `script/mod.rs checks`, `host_b3::read_tail`; host→ops `host_port setup::jev_setup::review x2`; tasks→host `host_d::guard_open_tasks`; scan→host `hookio.rs checks` | 9/14 | v1 Invert: script domain host bindings; v1 Move down: `setup::jev_setup::review` → jev; `local_time`/`read_tail`: not in v1, move down into script or slot; **do not edit `script/host.rs`** (12-9a) | `script::`, `taskstate`, `hookio`, goldens |
| **12-10** ops/ipc/agents | `migration.rs`, `nodeback/shadow.rs`, `web/describe.rs`, `web/mod.rs`, `web/actions.rs` (origin), `client.rs`, `agents/ctl.rs`, `agents/wake.rs`, `binguard.rs`, `dispatch/mod.rs` (`no_node_answer` only) | ops→daemon `cli::commands`, `dispatch`, `docs`, `cli`; ipc→daemon `no_node_answer`; ipc→ops `supervise::kickstart`; agents→ops `web::actions::{finish,register}`; scan→ops `binguard ops::env_snapshot` | 9/9 | v1 Move up: `migration.rs`, `docs.rs` → daemon (**relayer, needs lead OK**); v1 Move down: `web::actions` → store, `no_node_answer` → ipc; v1 Invert: `client` kickstart; `nodeback/shadow dispatch`, `web/mod cli`, `binguard env_snapshot`: not in v1, slot or move up | `web`, `client`, `agents`, `binguard`, `migration` |
| **12-11a** physical item moves (core) | `cli.rs`, `debug.rs`, `dispatch/mod.rs`, `dispatch/inject.rs`, `hooksgen.rs`, `operator/update.rs`, `ops/mod.rs`, `setup/jsfmt.rs`, `web/io.rs` | none (0 baseline lines): moves `[moves].core` items (`cli::{Parsed,human}`, `debug::{enabled,log,violated}`, `dispatch::capacity_*`, `inject::iso_ms`, `hooksgen::{event_timeout,events}`, `update::{compare_versions,semver_ok}`, `ops::plugin_root`, `setup::jsfmt`, `threads::report`, `web::io`) into modules under core prefixes; old paths re-export; empty `[moves].core` | 0/0 | move down | full `policy` + the touched modules |
| **12-11b** physical item moves (scan/store) | `checks/compact_decl/`, `daemon.rs`, `dispatch/table.rs` + whatever of `checks/mod.rs`, `client.rs`, `dispatch/combine.rs` is left after 12-4/12-10 | none: moves `[moves].scan` (`checks::{Check,Exact,Verdict,get,lit_re,run_env_guarded}`, `compact_decl::turn_texts`, `client::Outcome`, `dispatch::{combine,table}`) and `[moves].store` (`daemon::block_text_of`); empty `[moves]` | 0/0 | move down | `policy`, `checks::`, `dispatch`, goldens |

Why 12-11 exists: the step-13+ move is per *file*; an item counted in a lower layer while its file sits higher would be
torn. After 12-11, `[moves]` is empty and every file maps to exactly one layer, which `split-move.py` checks.

### Dependencies → waves (≤2 chunk agents + 1 integrator; the 92% usage bucket caps the engine at 3 agents)

```
W1: 12-1  ‖ 12-3        (independent)
W2: 12-2  ‖ 12-4        (independent)
W3: 12-5  ‖ 12-6        (12-5 needs 12-3 + 12-4 paths)
W4: 12-7  ‖ 12-8        (independent of each other)
W5: 12-9a ‖ 12-9b       (disjoint: host.rs vs the rest)
W6: 12-10               (alone: shares dispatch/mod.rs with 12-11a, client.rs/checks with 12-11b)
W7: 12-11a ‖ 12-11b     (disjoint; need 12-4 and 12-10 done)
```

Per wave the integrator: merges the two branches into the wave base, unions the 4 shared files, re-blesses the baseline,
runs the **wave gate** (§4). Disjointness is per wave (a later wave may edit a file an earlier wave owned). Expected `edge` line count after
W1..W7: 131 → 106 → 79 → 60 → 35 → 9 → 0 → 0. Chunks per wave: 2, 2, 2, 2, 2, 1, 2 (13 in total).

## 3. Steps 13-26: scripted move, then per-crate compile-fix chunks

### Step 13 (integrator, manual, one commit)
Workspace without moves, as design §4 step 1: root `[workspace]` with `members = ["crates/*"]`, `[workspace.package]`,
`[workspace.dependencies]` (every root dependency, the root then uses `workspace = true`), `[workspace.lints]`, profiles in
the root manifest, `dep_budget` excludes members, `crates` in `scripts/fingerprint.sh` + `package-src.sh`, fingerprint test.

### Steps 14-26: `ah-engine/scripts/split-move.py` (written, **not run**)
One run per layer, bottom-up, one commit/PR each: `python3 -I scripts/split-move.py --layer <l> [--apply]`.
It refuses to apply unless the baseline has no `edge` line, `[moves]` is empty, step 13 is in, the tree is clean and every
lower layer is already moved. Per layer it: `git mv`s each module file (same relative path), writes stub parent modules for
partial modules (`checks/*`, `script/*`, `dispatch/shellwords`, `web/io`), turns the parent's `mod child;` into
`pub use ah_x::…::child;` (or drops it when the parent is lower), writes `lib.rs` with `pub use <every lower crate>::*;`
(so `crate::<mod>` paths of moved code resolve without a bulk `use` rewrite; see the shared-name rule below), writes `Cargo.toml` (lower path deps +
all root deps as `workspace = true`), adds `pub use ah_x::*;` to the facade, and prints the fix list.

Dry run (`--all --skip-preflight`) on `226c97b19`: 550 module files over 14 crates (shellwords 1, loadscale 1, core 55,
store 29, scan 72, ipc 1, jev 34, mesh 163, tasks 13, script 27, agents 21, checks 17, ops 88, daemon 28), 0 unmapped.
Fix-list sizes (`pub(crate)` in moved files, each is a potential E0603 + doc line): mesh 366, agents 102, ops 90, core 32,
daemon 30, jev 29, scan 29, ipc 22, tasks 12, script 7, checks 6, store 5; plus 19 `super::super::` chains and 1
`include!` that reaches outside its dir (`deadline`).

Shared module names (`checks` in scan/tasks/checks, `script` in tasks/script/checks, `dispatch` in shellwords/daemon, `web` in
core/ops): every stub chain-re-exports the nearest lower crate holding that module, and each `lib.rs` (and the facade) adds an
explicit `pub use <highest holder>::<name>;` where 2+ lower crates export the name (dry run: ah-script, ah-agents, ah-ops,
ah-daemon, facade), so globs are never ambiguous. **Not compile-tested** (it cannot run before step 12 + 13): the first
`--layer` run is the test. Known limits (fix chunk handles): `pub(crate)` → `pub` + docs only where the compiler asks;
root `build.rs` keyscan must walk `crates/*/src` (design §2.4.1); trait-impl / macro edge cases the ratchet did not see;
`use` rewrites are needed only where a glob is shadowed by a same-named local item.

### Per-crate fix chunks (after each `--layer` run)

The chain is linear (a crate can only be checked once every lower crate compiles), so **parallelism is 2 only where the
graph allows it**: `ipc ‖ jev` (both sit on scan), and **inside the big crates** by disjoint directories, both agents
reading the same `cargo-q.sh check -p <crate> --tests` error list and fixing only their files:

| Step | Layer(s) → crate | Fix chunks |
|---|---|---|
| 14 | shellwords + loadscale | 1 (+ `ah-launcher` path deps, drop `dispatch/mod.rs` byte test) |
| 15 | core | 1 |
| 16 | store | 1 |
| 17 | scan | 1 |
| 18+19 | ipc ‖ jev | 2 in parallel (separate `--layer` runs on two branches; the facade/Cargo.toml lines union) |
| 20 | mesh (163 files, 366 `pub(crate)`) | 2: A = `mesh/ meshw/ wakew/ migrate/`, B = `dssup/ dsact/ dswire/ devswarm_rt/ hcguard/ ghrt/` |
| 21 | tasks | 1 |
| 22 | script | 1 |
| 23 | agents | 1 |
| 24 | checks (host) | 1 |
| 25 | ops (88 files) | 2: A = `ops/ setup/ operator/ doctor/ audit/ refresh/`, B = `nodeback/ hooksgen web webcli diag migration currency memdiag` |
| 26 | daemon | 1, then delete `tests/it/layering.rs` + `crate_layers.toml` + baseline (manifests now enforce layering) |

Each fix chunk: `cargo-q.sh check --workspace --tests` clean → targeted tests of the moved modules → commit
`refactor(engine): #848 step <n>: extract <crate>`. Then the integrator runs the §4 gate before the next layer moves.

## 4. Merge order and integration gate (once per wave / per extraction step)

Order: W1 → … → W7 (step 12) → step 13 → steps 14 … 26 strictly bottom-up (18 ‖ 19 the only parallel pair).

Gate = design §5, run by the integrator on the merged wave head vs the wave base:
1. **Schema equality**: the `(key, kind)` dump is byte-identical.
2. **Byte-diff** (step 7 harness, `tests/it/bytediff.rs` + `tests/bytediff_events.jsonl`): base and head built at
   `release-fast`; all `tests/golden/*.jsonl` rows, all 589 `parity/corpus.jsonl` rows, the 19 event fixtures; hook stdout,
   normalized event log and counter dump: **empty diff**.
3. Goldens + Node parity (`test.sh`).
4. Latency replay (180-event Stop/UPS) p95 within +10% of the §3.6 baseline; daemon CPU / idle RSS +10%.
5. `no_compiled_config`, `no_hardcoded_tunables`, CLI surface, `dep_budget` (policy profile).
6. `every_registry_is_installed`, `init_is_complete`.
7. Read-only-HOME full run + the shipped-binary state-dir positive check.
8. `git diff -M90% <base>` shows moved files as renames (steps 14-26).
Plus: `grep -c '^edge ' tests/layering_baseline.txt` equals the expected count for the wave.
Every merge gets a flagship review (Opus/Fable or Codex) before it lands.

## 5. Maximum useful parallelism

- Step 12: **≤2 chunk agents + 1 integrator per wave, 7 waves** (2,2,2,2,2,1,2 = 13 chunks). More would not help: the 4 shared files make a
  third concurrent branch a union-conflict cost, and the usage bucket allows 3 agents total.
- Steps 14-26: mostly **1** (linear crate chain); **2** at ipc ‖ jev and inside mesh and ops. Total ≈ 13 extraction steps,
  16 fix chunks.
- Big-bang alternative (`--all` at once, then fix everything) was rejected: the tree stays red until all 14 crates compile,
  one PR loses the per-step revert point (design §4 precondition), and the fixes would still serialize on the crate chain.
