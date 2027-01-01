//! D17: every tunable, table, message text, path, env-var name, limit and timeout lives in `defaults/*.toml`.
//!
//! This test scans the non-test source for the shapes those things take in Rust and fails on any it finds that is
//! not on the allowlist below. The allowlist is for STRUCTURAL constants only (wire protocol, host protocol field
//! names, shell and regex grammar, security modes, status words); every entry says why it is structural. A new
//! tunable therefore cannot land in code without either moving to the defaults or being justified here in review.
//!
//! What it checks (comments and `#[cfg(test)]` modules are ignored):
//!  1. `Duration::from_*(<number>)`: a timeout or interval.
//!  2. `env::var*("<literal>")`: an environment variable name.
//!  3. `const`/`static` items holding a number, a string or a list of strings.
//!  4. message-like string literals: 30+ characters and 4+ words, not a raw regex pattern.
//!  5. `matches!(.., "a" | "b" | "c" ..)`: a table written as a pattern.
//!  6. array literals of three or more strings: a table.
//!  7. a size, cap or threshold written as a number in a call that bounds something (`.take(n)`, `.truncate(n)`, a buffer
//!     `[0u8; n]`, `with_capacity(n)`, a shift `1 << n`, a `len()`/`count()`/depth compared with a number of 7 or more),
//!     and a default written into a settings read (`int(.., default, min)`).
//!  8. short message text: two or more words and 12 or more characters, not a format string, pattern or SQL.
//!  9. a file or directory name (`.anti-hall`, `x.json`, ...).
//!
//! The ratchet (`no_new_hardcoded_literals`, owner rule: no hardcoding): three broader shapes that the checks above let
//! through, held against `tests/it/hardcoded_baseline.txt`. A line in the baseline is known debt waiting to move to
//! the plugin's `engine/defaults/*.toml`; a NEW line is a failure, and a baseline line that no longer occurs is a failure too, so the list only
//! shrinks. Regenerate it with `AH_BLESS_BASELINE=1 cargo test --test it -- no_hardcoded_tunables::` (review the diff).
//! 10. a number of 10 or more in a limit or comparison context (`.take(N)`, `[..N]`, `.min(N)`, `> N`, `with_capacity(N)`...);
//! 11. a short message: a string literal of 3+ words and 15+ characters that is not a developer diagnostic;
//! 12. a duration built from arithmetic on literals (`Duration::from_secs(5 * 60)`, `sleep(Duration::...)`).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use std::fs;
use std::path::{Path, PathBuf};

/// (file suffix, substring of the offending line, reason it is structural).
const ALLOW: &[(&str, &str, &str)] = &[
    (
        "crates/ah-store/src/maintain.rs",
        "const LIMIT_SECTIONS",
        "the sections whose owner keys can hold removal in list mode: a setting for it could drop one and let a mistyped limit remove data, so it is fixed in code",
    ),
    (
        "crates/ah-store/src/maintain.rs",
        "const MODE_APPLY",
        "the word that turns removal on: a setting for it could turn the shipped list mode into removal, so it is fixed in code",
    ),
    (
        "crates/ah-ops/src/retention.rs",
        "const ALWAYS_PROTECTED",
        "the one name no file rule may remove: a safety floor under retention.protected_names, kept in code so no setting can switch it off",
    ),
    (
        "crates/ah-ops/src/retention.rs",
        "const VCS_MARK",
        "the name that marks version-controlled work, which file retention never removes: a safety floor, not a setting",
    ),
    (
        "crates/ah-core/src/error.rs",
        "pub(crate) const fn all() -> [Self; 7]",
        "the DbKind variants define the length and order of the per-kind I/O counters, independent of the configurable SQLite code capacity",
    ),
    (
        "crates/ah-mesh/src/dswire/watching.rs",
        "static ACTION_WAIT: std::cell::Cell<Option<std::time::Duration>> = const { std::cell::Cell::new(None) };",
        "the test-only observation of the watcher thread's last selected wait starts empty and supplies no timeout",
    ),
    (
        "dsact/runner.rs",
        "static TEST_REGISTRY",
        "a test build's per-thread harness registry override (an edited, untrusted harness file cannot otherwise be reached): test plumbing, absent from the release binary, not a tunable",
    ),
    (
        "src/lib.rs",
        "static ENGINE_INIT_BEFORE_MAIN",
        "the pre-main hook of the lib unit-test processes (a function pointer in the init section): test plumbing, not a tunable",
    ),
    (
        "src/lib.rs",
        "static CORE_INIT_BEFORE_MAIN",
        "the pre-main hook of the core crate unit-test processes (a function pointer in the init section): test plumbing, not a tunable",
    ),
    (
        "crates/ah-core/src/testkit.rs",
        "static CRATE_TEST_INIT_BEFORE_MAIN",
        "the pre-main hook every member crate's unit-test processes install through `test_init_before_main!` (a function pointer in the init section): test plumbing, not a tunable",
    ),
    (
        "crates/ah-agents/src/agents/repo.rs",
        "static GIT_OVERRIDE",
        "the thread-local test override of the git program and its timeout, empty at start: test state, not a tunable",
    ),
    (
        "crates/ah-scan/src/roles.rs",
        "const HOOK_WRITER_VERB",
        "the engine's own command-line verb that rewrites the host's global hook file: a structural name, kept in code because the config that lists the owner-only forms is the one a caller can choose when the install record is stale or missing (#1282 R9), so no config can name it then (the refusal text still comes from the config: the engine will not start on a plugin that lacks it)",
    ),
    (
        "crates/ah-scan/src/ownerforce.rs",
        "static PEER",
        "the socket peer of the request this daemon thread serves, empty at start: per-request plumbing, not a tunable",
    ),
    (
        "crates/ah-scan/src/ownerforce.rs",
        "static ANCHOR_OVERRIDE",
        "a test's stand-in for the request's harness process, empty at start: test plumbing, not a tunable",
    ),
    (
        "crates/ah-scan/src/ownerforce.rs",
        "static NESTED_OVERRIDE",
        "a test's stand-in for whether the request's harness process runs under another agent harness, empty at start: test plumbing, not a tunable",
    ),
    (
        "crates/ah-scan/src/primproof.rs",
        "static LAST_ASK",
        "a thread-local slot for the daemon's last primary-proof reply, empty (None) at start, so the role gate can say why a standing form did not apply: per-request state, not a tunable",
    ),
    ("src/discard.rs", "static CAPTURED", "the thread-local list of logged discards a test process captures, empty at start: test state, not a tunable"),
    (
        "src/meshw/stages.rs",
        "static STAGES",
        "the thread-local record of one mesh send's stage times (GH #845), off (None) until the CLI front arms it: an initial empty state, not a tunable",
    ),
    (
        "src/meshw/send.rs",
        "static LAST_ACK",
        "a thread-local flag that the append just stored an explicit ack, so the native wake after it is skipped (GH #845): an initial false, not a tunable",
    ),
    (
        "crates/ah-daemon/src/dispatch/stopmemo.rs",
        "static KEYS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };",
        "a cfg(test) count of the keys a thread computed, starting at zero: test state that no shipped build holds",
    ),
    (
        "crates/ah-loadscale/src/loadscale.rs",
        "static TEST_LOAD",
        "the test-only stand-in for the load average (cfg(test) or the test-hooks feature, none = no load) so a loaded test machine moves no deadline: test state, not a tunable",
    ),
    (
        "crates/ah-harness/src/harness/retire/save.rs",
        "const OWNER_DIR: u32 = 0o700;",
        "the POSIX permission mode of the save folder, owner only: a security mode fixed by the file-system convention, not a tunable",
    ),
    (
        "crates/ah-harness/src/harness/retire/save.rs",
        "const OWNER_FILE: u32 = 0o600;",
        "the POSIX permission mode of a saved file, owner only: a security mode fixed by the file-system convention, not a tunable",
    ),
    (
        "crates/ah-scan/src/checks/guardkit/settings.rs",
        "static FILE_CACHE",
        "the thread-local per-call settings-file cache, None (off) until a script call arms it and cleared on every exit, a panic included: an initial empty state, not a tunable",
    ),
    (
        "src/transcript/scan.rs",
        "static FREED",
        "the condition variable that wakes a request waiting for its turn at reading a transcript window: synchronisation state, not a tunable",
    ),
    (
        "src/transcript/scan.rs",
        "static DEPTH",
        "an empty thread-local count of the windows this thread is reading (so a nested read does not wait for itself): an initial zero, not a tunable",
    ),
    (
        "src/transcript/scan.rs",
        "static PEAK",
        "an empty thread-local high-water mark of the bytes this thread held for transcript reads until the check's cost is observed: an initial zero, not a tunable",
    ),
    (
        "src/overload.rs",
        "static SHED",
        "a thread-local flag: whether the request this worker serves runs in shed mode (#969), set per request; an initial false, not a tunable",
    ),
    (
        "src/transcript/scan.rs",
        "static TEST_MAX",
        "a test-only thread-local that keeps the concurrency bound off for the lib's unit tests unless one sets it: an initial zero, not a tunable",
    ),
    (
        "src/transcript/scan.rs",
        "static TEST_BLOCK",
        "a test-only thread-local whose initial zero leaves the block size to the TOML value; a test sets its own thread's block to cut lines at small edges: not a tunable",
    ),
    (
        "src/budget.rs",
        "static LAST_DROP",
        "an empty thread-local slot that holds the reason of the last dropped answer until its observer takes it: an initial None, not a tunable",
    ),
    (
        "src/funnel.rs",
        "static REQUEST",
        "an empty thread-local slot naming the session and project of the request this thread serves, cleared when the request guard drops: state, not a tunable",
    ),
    (
        "src/registry.rs",
        "pub const SLOTS",
        "the names of the engine's compiled registry slots (#848): identifiers of code extension points that init() fills, not a setting, threshold or text",
    ),
    ("src/delivery.rs", "static DECIDED", "an empty thread-local list of the answers one request produced until its end settles them: state, not a tunable"),
    ("src/learn.rs", "static LAST_REPEAT", "a thread-local counter slot that starts at zero and is set per block: an initial value, not a tunable"),
    (
        "crates/ah-ops/src/operator/routine.rs",
        r#"lock_name: "update.lock","#,
        "the hand-off words (handoff_words: the update lock's file name is the one the scan reads as a file name) matched BEFORE any settings load (T-360: an engine that cannot load the plugin's defaults, or aborts on a missing key, still gives back the update lock and the stage an updater handed it); the command-line and file contract with every shipped updater, held equal to routine.flag_handoff / flag_lock_held / flag_from_local / handoff_stage_prefix / lock_token_file, env.dir and updater.file_lock by routine_handoff::the_early_undo_words_are_the_shipped_flags",
    ),
    (
        "src/lib.rs",
        "pub const FEATURES",
        "the capability names of this build that an updater reads from `version --json`: a build fact versioned with the binary, not a setting",
    ),
    (
        "src/mesh.rs",
        "vec![\"?\"; senders.len()]",
        "SQL bind placeholders sized to the sender list (the query syntax, not a tunable); the empty list yields an empty quoted literal",
    ),
    (
        "src/operator/routine.rs",
        "std::env::var_os(\"PATH\")",
        "the name of the standard PATH environment variable that a cleared-environment child inherits: an OS interface name, not a setting",
    ),
    ("src/operator/sweep.rs", "take(2)", "the label of a plugin root is its last two path components: the shape of the label, not a limit anyone tunes"),
    // ---- wire and host protocols: part of the interface, versioned with it, not tunables --------------------
    (
        "src/checks/taskstate/mod.rs",
        "NON_STRING_STATUS: char",
        "the in-band mark of the task reconstruction for a status that is not a string (an internal sentinel character of the scan, never shown, never configured, and a string status that starts with it is treated as unsure)",
    ),
    (
        "src/checks/taskstate/store.rs",
        "take(8)",
        "`{sid8}` of `taskstate.store_dir_names` is by its name the first 8 characters of the session id, the list-id naming convention of Claude Code's task store that task-guard's script applies too: the placeholder's meaning, not a limit anyone tunes",
    ),
    (
        "src/diag.rs",
        "",
        "the `diag heap` developer report (`--features diag`, absent from every release build): its table layout and usage text are the tool's own output format, not engine messages or tunables",
    ),
    (
        "src/main.rs",
        "static ALLOC",
        "the dhat allocator hook of the `diag` feature (developer diagnostics only, not compiled into a release build): a global-allocator declaration, not a tunable",
    ),
    (
        "src/compat.rs",
        "pub const PLUGIN_MIN",
        "the lowest plugin version this build runs: a protocol/format compatibility constant of the build, not a tunable",
    ),
    (
        "src/compat.rs",
        "pub const HOOK_MIN",
        "the lowest hook client version this build serves: a protocol/format compatibility constant of the build, not a tunable",
    ),
    (
        "src/compat.rs",
        "pub const WEB_MIN",
        "the lowest dashboard version this build serves: a protocol/format compatibility constant of the build, not a tunable",
    ),
    ("src/frame.rs", "const MAGIC", "reply frame magic: the wire format identifier"),
    ("src/frame.rs", "const END", "reply frame trailer: the wire format identifier"),
    ("src/spool.rs", "const MAGIC", "spool record magic: the on-disk spool format identifier, versioned with the format"),
    (
        "src/hooksgen.rs",
        "",
        "layout of the generated JSON files (indentation and punctuation of hooks.json and its registry): a file format the plugin ships byte for byte, not a tunable and not a message the engine shows",
    ),
    ("src/hookio.rs", "pub const EXIT2", "reply-body marker for an exit-2 block: internal wire contract between daemon and client"),
    ("src/hookio.rs", "pub const EXACT", "reply-body marker for a check's exact exit code and bytes: internal wire contract between daemon and client"),
    ("src/hookio.rs", "pub const FALLBACK", "reply-body marker for a deferral: internal wire contract between daemon and client"),
    (
        "src/docs.rs",
        "writeln!",
        "layout of the generated Markdown reference (headings, table headers): the generator's own format, not a tunable and not a message the engine shows at run time",
    ),
    ("src/docs.rs", "\"| `{}` |", "row layout of the generated Markdown reference"),
    ("src/docs.rs", "\\n## ", "section headings and intro lines of the generated Markdown reference: the generator's own format"),
    (
        "src/sqlalloc.rs",
        "const HEADER",
        "bytes in front of every SQLite block that hold its size: 16 keeps the block 16-byte aligned like the system allocator's, an alignment constant, not a tunable",
    ),
    (
        "src/burst.rs",
        "const FRAME_CAP",
        "size of the on-stack frame buffer the allocator hook captures into (it cannot allocate); diagnostics.burst_frames_max is the tunable, clamped to it",
    ),
    (
        "src/burst.rs",
        "static SINCE",
        "per-thread byte counter initialised to zero (the allocator hook cannot allocate or read the config): state, not a tunable",
    ),
    (
        "src/burst.rs",
        "const CLAIMING",
        "the sentinel epoch of a table slot that one thread is filling in (u64::MAX can never equal a window epoch): a protocol marker of the lock-free table, not a tunable",
    ),
    (
        "src/buildid.rs",
        "const MACHO_MAGIC_64",
        "the Mach-O 64-bit little-endian file magic, defined by the file format: read to take a binary's build id, not a setting (how much of a file is read is `diagnostics.symbols_read_cap_bytes`)",
    ),
    (
        "src/buildid.rs",
        "const LC_UUID",
        "the Mach-O load-command type of the UUID, defined by the file format: read to take a binary's build id, not a setting (how much of a file is read is `diagnostics.symbols_read_cap_bytes`)",
    ),
    (
        "src/buildid.rs",
        "const ELF_MAGIC",
        "the four-byte ELF file magic, defined by the file format: read to take a binary's build id, not a setting (how much of a file is read is `diagnostics.symbols_read_cap_bytes`)",
    ),
    (
        "src/buildid.rs",
        "const PT_NOTE",
        "the ELF program-header type of a note segment, defined by the file format: read to take a binary's build id, not a setting (how much of a file is read is `diagnostics.symbols_read_cap_bytes`)",
    ),
    (
        "src/buildid.rs",
        "if n >= 32 && u32::from_le_bytes(head[0..4]",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "if n >= 64 && head[0..4] == ELF_MAGIC",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "if phentsize < 56",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "u64_at(&ph, 8)?, u64_at(&ph, 32)?",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "u64::from(u32_at(head, 20)?)",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "while at + 12 <= notes.len()",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "let mut head = [0u8; 64]",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "let mut ph = [0u8; 56]",
        "a field offset or header size of the Mach-O / ELF file format (Mach-O header 32 bytes, ELF header 64, program header 56, note header 12): defined by the format, not a setting",
    ),
    (
        "src/buildid.rs",
        "const NT_GNU_BUILD_ID",
        "the ELF note type of the GNU build id, defined by the file format: read to take a binary's build id, not a setting (how much of a file is read is `diagnostics.symbols_read_cap_bytes`)",
    ),
    ("src/burst.rs", "static BUSY", "per-thread re-entrancy flag initialised to false: state, not a tunable"),
    ("src/burst.rs", "static NOTE", "per-thread list of the checks of the request in progress, empty at start: state, not a tunable"),
    ("src/memstat.rs", "static JEMALLOC", "the allocator the counters may wrap: a target-gated allocator value, not configuration"),
    ("src/memstat.rs", "static SYSTEM", "the allocator the counters may wrap: the platform allocator value, not configuration"),
    (
        "src/memstat.rs",
        "AH_ENGINE_ALLOCATOR",
        "the allocator selector env name must be read with libc getenv before defaults can be loaded, because loading defaults allocates",
    ),
    ("src/memstat.rs", "static TL_", "per-thread byte counters initialised to zero (the allocator cannot allocate or read the config): state, not tunables"),
    ("src/main.rs", "static ALLOC", "the global allocator item: a language construct, not a value"),
    ("src/memstat.rs", "static ON", "a thread-local flag initialised off: state, not a tunable"),
    (
        "src/memstat.rs",
        "static NOTE",
        "a thread-local slot initialised empty (the checks and transcript path of the request in progress): state, not a tunable",
    ),
    ("src/memdiag.rs", "static ARRIVED", "a condition variable the snapshot waits on: a language construct, not a value"),
    ("src/memdiag.rs", "static REPORTED", "a thread-local marker initialised to zero (which snapshot this worker already answered): state, not a tunable"),
    ("src/script/tasks_cache.rs", "let mut b = [0u8; 1]", "a one-byte read buffer for the byte before a window start: structural, not a tunable"),
    (
        "src/transcript/jsonl.rs",
        "static DIGEST_READ",
        "a test-only thread-local byte counter initialised to zero (the verification reads a measurement test counts): state, not a tunable",
    ),
    ("src/script/evidence_walk.rs", "static MINE", "a thread-local handle initialised to zero (the walk this worker made last): state, not a tunable"),
    ("src/load.rs", "static SCAN_BYTES", "a thread-local counter initialised to zero: state, not a tunable"),
    ("src/load.rs", "static CHECK_SCAN_BYTES", "a thread-local counter initialised to zero: state, not a tunable"),
    ("src/load.rs", "static CHECK_CPU_US", "a thread-local counter initialised to zero: state, not a tunable"),
    ("src/load.rs", "static CHECK_MEM", "a thread-local note initialised to none: state, not a tunable"),
    ("src/load.rs", "static NOTES", "a thread-local list initialised empty: state, not a tunable"),
    ("src/load.rs", "static TRANSCRIPT_SIZE", "a thread-local slot initialised empty: state, not a tunable"),
    ("src/script/host_d.rs", "static REQUEST:", "per-request matching tail state on the dispatch thread, no tunable"),
    ("src/load.rs", "static REQUEST", "a thread-local slot initialised empty: state, not a tunable"),
    ("src/client.rs", "static LAST_TRACE:", "empty per-thread hook outcome slot filled only by a tagged exchange"),
    ("src/client.rs", "static LAST_NON_OK_REPLY", "a thread-local boolean marker initialised false: state, not a tunable"),
    ("src/client.rs", "static LAST_UNAVAILABLE", "a thread-local boolean marker initialised false: state, not a tunable"),
    ("src/client.rs", "static LAST_BUSY_REPLY", "a thread-local boolean marker initialised false: state, not a tunable"),
    ("src/client.rs", "static LAST_SLOW", "a thread-local boolean marker initialised false: state, not a tunable"),
    ("src/dispatch/mod.rs", "static OWED_NOTICE", "a thread-local slot initialised empty (None): state, the notice text comes from defaults"),
    (
        "src/deadline.rs",
        "static CUT_GRACE",
        "a thread-local slot initialised to not armed (None): state, the grace itself comes from diagnostics.deadline_grace_ms",
    ),
    (
        "src/deadline.rs",
        "static LOOKUP_GRACE",
        "a thread-local slot initialised to no grace (zero): state, the grace itself comes from diagnostics.deadline_grace_ms",
    ),
    ("src/script/host.rs", "static EXEC_UNANSWERED", "a thread-local flag initialised false (whether the last exec gave no answer): state, not a tunable"),
    ("src/client.rs", "static RISKY_CALL", "a thread-local boolean marker initialised false: state, not a tunable"),
    ("src/client.rs", "static GUARD_CALL", "a thread-local boolean marker initialised false: state, not a tunable"),
    ("src/client.rs", "static GATE_OFF", "a unit-test-only thread-local boolean initialised false: state, not a tunable"),
    ("src/client.rs", "static CALL_EVENT", "a thread-local holding the hook event of the call in flight, initialised empty: state, not a tunable"),
    ("src/crash.rs", "static BREADCRUMB", "a thread-local breadcrumb slot initialised empty: state, not a tunable"),
    (
        "src/checks/scripted.rs",
        "Scripted::new(",
        "the registry identity of a scripted check: its name and the defaults key of its summary, which is how the registry is addressed, not a tunable",
    ),
    ("src/checks/scripted.rs", "const fn new(", "the constructor signature of the registry identity above"),
    ("src/script/mod.rs", "static POOL", "a thread-local slot for the worker's interpreter, initialised empty: state, not a tunable"),
    ("src/script/mod.rs", "static CALL", "a thread-local slot for the tool call being decided, initialised empty: state, not a tunable"),
    ("src/script/mod.rs", "static POLLS", "a thread-local count of the interpreter's interrupt polls, starting at the type's default: state, not a tunable"),
    (
        "src/script/host.rs",
        "static INSTALLERS",
        "the host-function installer registry (the HOST_INSTALLERS slot), initialised empty and filled once by init(): state, not a tunable",
    ),
    ("src/script/host.rs", "static CLOCK", "a thread-local clock override slot initialised empty (tests inject time): state, not a tunable"),
    (
        "src/script/host.rs",
        "static DEADLINE",
        "a thread-local slot for the interrupt limits of the script call in progress, initialised empty (the limits are script.time_limit_ms and script.wall_limit_factor): state, not a tunable",
    ),
    ("src/script/host.rs", "static HELD", "a thread-local list of the locks the script call holds, initialised empty: state, not a tunable"),
    (
        "src/script/host.rs",
        "static EXECS",
        "a thread-local counter of the processes the script call started, initialised to zero (its bound is script.exec_max_calls): state, not a tunable",
    ),
    (
        "src/script/host_spawn.rs",
        "static RUNS",
        "a thread-local counter of the programs this script call has started, zero at the start (its bound is host_spawn.max_calls): state, not a tunable",
    ),
    (
        "src/script/host_proc.rs",
        "static SEEN",
        "a thread-local list of the pids this script call has listed, empty at the start (the safety bound of the signal primitive): state, not a tunable",
    ),
    (
        "src/script/host_proc.rs",
        "static TERMED",
        "a thread-local list of the pids this script call has signalled politely, empty at the start: state, not a tunable",
    ),
    (
        "src/script/host_proc.rs",
        "static SENT",
        "a thread-local counter of the signals this script call has sent, zero at the start (its bound is hostproc.signal_max_per_call): state, not a tunable",
    ),
    (
        "src/script/host_proc.rs",
        "static SLEPT",
        "a thread-local counter of the milliseconds this script call has slept, zero at the start (its bound is hostproc.sleep_total_max_ms): state, not a tunable",
    ),
    (
        "src/script/host_b3.rs",
        "static HEREDOC",
        "a thread-local slot for the heredoc scan of the command being walked, initialised empty: state, not a tunable",
    ),
    ("src/script/host_mesh.rs", "static OWED", "a thread-local list of the app-cache writes the call's lookups owe, initialised empty: state, not a tunable"),
    ("src/script/host_mesh.rs", "static IDENT", "a thread-local cache of the resolved mesh identity of this call, initialised empty: state, not a tunable"),
    ("src/script/host_mesh.rs", "static APP", "a thread-local slot initialised empty (the app database read this call made): state, not a tunable"),
    (
        "src/script/host_mesh.rs",
        "static STORES",
        "a thread-local map of the store handles this call opened, initialised empty and cleared per call: state, not a tunable",
    ),
    (
        "src/script/host_mesh.rs",
        "static ROSTERS",
        "a thread-local map of the roster rows this call read, initialised empty and cleared per call: state, not a tunable",
    ),
    (
        "src/script/host_parentinbox.rs",
        "static APP_STATES",
        "a thread-local slot for the app-database states read this call, initialised empty (None): state, not a tunable",
    ),
    (
        "src/script/host_parentinbox.rs",
        "static MARKERS",
        "a thread-local slot for the archived-marker index listed this call, initialised empty (None): state, not a tunable",
    ),
    ("src/harness/lookup_cache.rs", "static HOOK:", "thread-local state of the current daemon dispatch, cleared on return or unwind"),
    (
        "src/script/host_seat.rs",
        "static INFO",
        "a thread-local slot for the harness answer of this call, initialised empty (None) and cleared per call: state, not a tunable",
    ),
    ("src/script/host_childturn.rs", "static PLANNED", "a thread-local slot for the registration the call planned, initialised empty: state, not a tunable"),
    (
        "src/script/host_parentinbox.rs",
        "static SNAP",
        "a thread-local slot for the app database snapshot the call read, initialised empty: state, not a tunable",
    ),
    ("src/script/host.rs", "static CALL", "a thread-local slot for the request state of one script call, initialised empty: state, not a tunable"),
    ("src/daemon.rs", "static REQUEST_PEER", "a thread-local slot for the socket peer of the request being served, initialised empty: state, not a tunable"),
    ("src/mem/registry.rs", "pub const fn new(", "the constructor signature of a holder's identity (its config keys are the arguments)"),
    ("src/mem/registry.rs", "pub const fn with_entries(", "the constructor signature of a holder's identity"),
    (
        "src/mem/registry.rs",
        "const GLOBAL_NAME",
        "the label the process total is reported under in events and in `status --memory`: an identifier, not a message",
    ),
    ("src/mem/registry.rs", "/ 100", "percent arithmetic: 100 is the definition of a percent, the percentages themselves are mem.*_low_water_pct"),
    ("src/mem/registry.rs", ".min(100)", "a percentage is clamped to 100: the definition of a percent"),
    ("src/mem/mod.rs", "static ANCHOR", "the owner of the defaults-leak holder, initialised once: state, not a tunable"),
    ("src/mem/mod.rs", "static GLOBAL", "the process-wide registry, initialised once: state, not a tunable"),
    ("src/mem/mod.rs", "static LEAKED", "a byte counter initialised to zero: state, not a tunable"),
    ("src/watch/kq.rs", "const FFLAGS", "the kqueue vnode event flags the backend subscribes to: a kernel protocol constant, not a tunable"),
    ("src/watch/kq.rs", "const GONE", "the kqueue vnode event flags that mean the file went away: a kernel protocol constant, not a tunable"),
    (
        "src/devswarm_rt/sources.rs",
        "static WHERE",
        "a thread-local slot initialised empty (which code path and cause the probe reads of this thread are attributed to): state, not a tunable",
    ),
    (
        "src/capcore.rs",
        "static CRASHLOOP_LEFT",
        "a thread-local slot initialised empty (the time left of the crash-loop pause the client's last call was skipped under): state, not a tunable",
    ),
    (
        "src/db.rs",
        "static READ_SCOPE",
        "a thread-local slot initialised empty (the database whose one-wait read scope is open on this thread): state, not a tunable",
    ),
    ("src/deadline.rs", "static REQ", "a thread-local slot initialised empty (the request being served): state, not a tunable"),
    ("src/deadline.rs", "static LOAD", "a thread-local slot initialised empty (#969: the load factor the request carries): state, not a tunable"),
    ("src/deadline.rs", "static EVENT", "a thread-local slot initialised empty (the hook event of the request being served): state, not a tunable"),
    ("src/deadline.rs", "static STAGED", "a thread-local list initialised empty (the state writes a request staged): state, not a tunable"),
    ("src/dispatch/recorders.rs", "static BARRIER", "a thread-local flag initialised off (#857 R7: the request holds a session barrier): state, not a tunable"),
    (
        "src/dispatch/recorders.rs",
        "static PENDING",
        "a thread-local list initialised empty (#857 R7: the recorder runs a request left behind its reply): state, not a tunable",
    ),
    (
        "src/dispatch/recorders.rs",
        "static READY",
        "a thread-local list initialised empty (#857 R7: the recorder runs of a delivered reply): state, not a tunable",
    ),
    ("src/deadline.rs", "static PEER", "a thread-local slot initialised empty (the connection of the request being served): state, not a tunable"),
    ("src/deadline.rs", "static CHECK_CAP", "a thread-local slot initialised empty (when the running check must end): state, not a tunable"),
    ("src/deadline.rs", "static CAP_CUT", "a thread-local flag initialised false (whether the running check was cut at its cap): state, not a tunable"),
    ("src/script/mod.rs", "static HELD", "test-only thread-local list initialised empty (the held calls of the #763 tests): state, not a tunable"),
    ("src/script/mod.rs", "std::thread::sleep(Duration::from_millis(2))", "test-only poll step of the #763 held scan: not shipped"),
    ("src/deadline.rs", "static GONE_SKIPS", "a thread-local counter initialised to zero (checks skipped for a client that had gone): state, not a tunable"),
    ("src/telemetry/mod.rs", "static STAGE", "a thread-local slot initialised empty (what a request staged): state, not a tunable"),
    ("src/checks/mod.rs", "static ALL", "the check registry: the list of compiled-in checks is code, not configuration"),
    ("src/cli.rs", "for name in [\"kind\"", "the impact command's filter flag names: part of the command line itself"),
    ("src/cli.rs", "for name in [\"check\"", "the metrics command's flag names: part of the command line itself"),
    ("src/cli.rs", "for name in [\"job\"", "the schedule history command's flag names: part of the command line itself"),
    ("src/rules.rs", "for k in [\"command\"", "tool_input field names a rule can match by default: the host hook payload schema, an adapter concern (D30)"),
    (
        "src/hookcfg/combine.rs",
        "const ",
        "field names of the host's hook output JSON (hookSpecificOutput, additionalContext, ...): the host protocol schema the merge reads, an adapter concern (D30)",
    ),
    (
        "src/dispatch/mod.rs",
        "dispatch-stdin-",
        "temporary stdin spool filename prefix: an internal file naming pattern under the private state dir, not a tunable",
    ),
    (
        "src/dispatch/mod.rs",
        "could not create unique dispatch stdin file",
        "internal I/O error text for exhausting unique temp names; not user-facing configuration",
    ),
    ("src/health.rs", "for key in [\"breaker_until\"", "keys of the files.* settings the operator reset clears: names of settings, not values"),
    // ---- telemetry: the event schema and the recorder's memory layout ------------------------------------------------
    (
        "src/telemetry/event.rs",
        "",
        "the telemetry event schema: the field names of the line format shared with the Node route log, and the length of a UTC day; versioned with the format, not tunables",
    ),
    (
        "src/telemetry/recorder.rs",
        "const F_",
        "offsets of a counter slot's fields (count, latency sum, injected bytes, first bucket): the in-memory layout of the recorder, not a tunable",
    ),
    ("src/telemetry/recorder.rs", "static THREAD_ID", "a thread-local cell holding the thread's shard number: structural"),
    (
        "src/telemetry/emit.rs",
        "static BATCH",
        "a thread-local buffer that starts empty and holds the current call's events until they are written: state, not a tunable",
    ),
    (
        "src/nodeback/shadow.rs",
        "static CAPTURE",
        "a thread-local buffer that starts empty and holds the current call's engine verdicts until the shadow job is written: state, not a tunable",
    ),
    (
        "src/telemetry/emit.rs",
        "static ITEMS",
        "a thread-local counter initialised to zero: the items the running command reports as changed: state, not a tunable",
    ),
    (
        "src/checks/jsport/date.rs",
        "static ZONE_OK",
        "a thread-local cell holding whether the local time zone matches the request's: per-check scratch state, structural",
    ),
    // ---- bootstrap: what must be known to find the configuration (D17 amended) -------------------------------------
    (
        "src/bootstrap.rs",
        "",
        "the fixed layout the engine needs to find the plugin's files, which no file can say about itself: the plugin-relative index path, the root environment variables, the cache and error file names, the wrapper's fallback exit code, the dev-checkout search depth, the passwd buffer sizes of the lookup that finds the install record (it runs before any setting can be read)",
    ),
    (
        "src/defaults.rs",
        "",
        "the loader's own diagnostics and storage: they report on the very files that supply every other text, so they cannot come from them",
    ),
    (
        "src/defaults/load.rs",
        "",
        "the loader's validation diagnostics and the snapshot-cache format identifiers (magic and trailer): they describe the files that would supply every other text, and the cache layout is a file format versioned with the binary",
    ),
    (
        "src/doctor/mod.rs",
        "defaults unavailable",
        "the one line `doctor` prints when the defaults cannot load: by definition no text can come from the defaults then; the diagnosis itself is the shell doctor's (its texts are plugin files)",
    ),
    (
        "src/cli.rs",
        "[\"version\", \"status\"",
        "the commands that start with the daemon's snapshot cache instead of parsing the files: decided before any defaults are loaded, so it cannot be a shipped setting",
    ),
    ("src/cli.rs", "schedule history", "control-verb grammar of the daemon socket (like CTL ping): a protocol word, not a message"),
    ("src/cli.rs", "schedule list", "control-verb grammar of the daemon socket (like CTL ping): a protocol word, not a message"),
    // ---- JavaScript parity: formats and error names that mirror V8, compared with Node ------------------------------
    ("src/checks/agent_scan/mod.rs", ".take(3)", "the three-letter zone abbreviation of a JavaScript Date string (a format)"),
    ("src/isotime.rs", ".take(3)", "milliseconds are three digits of an ISO timestamp (a format)"),
    ("src/transcript/record.rs", ".take(3)", "milliseconds are three digits of an ISO timestamp (a format)"),
    ("src/transcript/record.rs", "b.len() < 20", "the shortest ISO-8601 timestamp is 20 characters (a format)"),
    ("src/jev/keep.rs", "b.len() < 20", "the shortest ISO-8601 timestamp is 20 characters (a format)"),
    ("src/transcript/jsonl.rs", "b.len() >= 20", "the shortest ISO-8601 timestamp is 20 characters (a format)"),
    (
        "src/migrate/mod.rs",
        "out.len() < 11",
        "the length of `Math.random().toString(36).slice(2)` that the Node migration writes: a JavaScript format, compared byte for byte",
    ),
    ("src/checks/jsport/json.rs", "[0u8; 4]", "the encoding buffer of one UTF-8 character (at most 4 bytes)"),
    ("src/checks/guardkit/filelock.rs", "[0u8; 256]", "the hostname buffer of gethostname (HOST_NAME_MAX is 255 on every supported system)"),
    ("src/checks/guardkit/nodelock.rs", "[0u8; 256]", "the hostname buffer of gethostname (HOST_NAME_MAX is 255 on every supported system)"),
    ("src/checks/guardkit/nodelock.rs", "out.len() < 11", "a base-36 u32 is at most 7 digits plus the separators of Node's lock name (a format)"),
    ("src/checks/jsport/home.rs", "16384", "the buffer of getpwuid_r, sized by the C library's recommendation"),
    ("src/checks/guardkit/jsval/mod.rs", "b.len() > 10", "a JavaScript array index is at most 10 digits (4294967294): the language's own limit"),
    ("src/checks/guardkit/ojson.rs", "k.len() > 10", "a JavaScript array index is at most 10 digits (4294967294): the language's own limit"),
    (
        "src/checks/guardkit/jsdiff.rs",
        "m.contains(",
        "the names serde_json uses for the errors JavaScript's JSON.parse does not give: the parity boundary, compared with Node",
    ),
    (
        "src/checks/session/jval.rs",
        "m.contains(",
        "the names serde_json uses for the errors JavaScript's JSON.parse does not give: the parity boundary, compared with Node",
    ),
    (
        "src/checks/guardkit/jsdiff_sites.rs",
        "",
        "the corpus of inputs JavaScript reads differently, run through every local classifier: test data in a shared helper file",
    ),
    ("src/checks/guardkit/jsval/mod.rs", "f.write_str(", "a serde visitor's type description (a developer diagnostic)"),
    ("src/checks/jsport/num.rs", "point <= 21", "ECMAScript's Number::toString switches to exponent form above 10^21: the language's own rule"),
    ("src/checks/guardkit/ojson.rs", "f.write_str(", "a serde visitor's type description (a developer diagnostic)"),
    ("src/checks/session/jval.rs", "f.write_str(", "a serde visitor's type description (a developer diagnostic)"),
    ("src/jev/question.rs", "f.write_str(", "a serde visitor's type description (a developer diagnostic)"),
    ("src/script/host.rs", "f.write_str(", "a serde visitor's type description (a developer diagnostic)"),
    // ---- git output and flag layouts ------------------------------------------------------------------------------
    // ---- layouts of generated output and the wire --------------------------------------------------------------------
    ("src/docs.rs", "chars().count() > 80", "the width a value is cut to in the generated Markdown reference (the generator's format)"),
    ("src/frame.rs", ".take(64)", "the longest reply-frame header scanned: a bound of the wire format"),
    (
        "src/jev/assist.rs",
        "static ASKING_CHECK",
        "a per-thread cell that starts empty and holds the name of the check now running (runtime state); it carries no configured value, so there is nothing to move to the defaults",
    ),
    // ---- the database schema: code, versioned by its migrations; every tunable value is a bound parameter ---------
    (
        "src/sql.rs",
        "",
        "the SQL schema migrations and statements: the schema is code, versioned with the binary, and every tunable value is bound as a parameter at run time",
    ),
];

/// The shapes of rule 7: a bound or threshold written as a literal number.
fn bound_literal(line: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    let res = RES.get_or_init(|| {
        [
            r"\.(take|truncate|skip)\(\s*(?:[2-9]|\d{2,})\b",
            r"with_capacity\([^)]*\d",
            r"\[\s*0u8\s*;\s*[^\]]*\d",
            r"\b1\s*<<\s*\d{2}\b",
            r"(?:len\(\)|count\(\)|\.rec|\.depth)\s*(?:>=|<=|>|<)\s*(?:[7-9]|\d{2,})\b",
            r"\bint\([^;]*\),\s*\d+\s*,\s*\d+\)",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    });
    res.iter().any(|r| r.is_match(line))
}

/// Rule 8: a short message (two or more words, 12 or more characters) that is not a format string, a pattern or SQL.
fn short_message(s: &str) -> bool {
    s.chars().count() >= 12
        && s.split_whitespace().count() >= 2
        && s.chars().filter(|c| c.is_alphabetic()).count() >= 6
        && !s.contains(['{', '}', '\\', '^', '$', '|', '[', ']', '(', ')', '+', '*', '?', '<', '>', '=', ';', ':'])
        && !s.contains("PRAGMA")
}

/// Rule 9: a file or directory name.
fn file_name_literal(s: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;
    static RE: OnceLock<Regex> = OnceLock::new();
    s == ".anti-hall" || RE.get_or_init(|| Regex::new(r"^[\w.-]+\.(json|toml|md|log|lock|db|sock|txt|jsonl|ndjson|sh)$").unwrap()).is_match(s)
}

/// Files that are not engine code paths (test helpers).
const SKIP_FILES: &[&str] = &["tests.rs", "golden.rs", "shipped_key_tests.rs"]; // golden.rs: the cfg(test) corpus harness of the scripted checks; shipped_key_tests.rs: a cfg(test) test module of ah-mesh

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") && !SKIP_FILES.iter().any(|s| p.ends_with(s)) {
            out.push(p);
        }
    }
}

/// Source lines worth checking: no comments, no inline `#[cfg(test)] mod <name> { .. }` body.
/// The module is skipped up to its matching `}` and scanning resumes after it.
fn code_lines(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim_start();
        if t.starts_with("#[cfg(test)]") {
            if lines.get(i + 1).is_some_and(|n| {
                let n = n.trim();
                n.starts_with("mod ") && n.ends_with('{')
            }) {
                i = test_mod_end(&lines, i + 1) + 1; // inline test module (any name): skip to its closing brace
                continue;
            }
            i += 1; // `#[cfg(test)] mod tests;` points at tests.rs
            continue;
        }
        if !t.starts_with("//") {
            out.push((i + 1, strip_trailing_comment(l)));
        }
        i += 1;
    }
    out
}

/// Index of the line holding the `}` that closes the block opened on line `start`.
/// Braces inside "..." strings, raw strings, char literals, `//` and `/* */` comments do not count.
/// An unbalanced module returns the last line (fail-safe: nothing after it is scanned as before).
fn test_mod_end(lines: &[&str], start: usize) -> usize {
    #[derive(PartialEq)]
    enum St {
        Code,
        Str,
        Raw(usize),
        Block(usize),
    }
    let (mut st, mut depth) = (St::Code, 0usize);
    for (li, l) in lines.iter().enumerate().skip(start) {
        let b: Vec<char> = l.chars().collect();
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            match st {
                St::Str => match c {
                    '\\' => i += 1,
                    '"' => st = St::Code,
                    _ => {}
                },
                St::Raw(h) => {
                    if c == '"' && b.len() >= i + 1 + h && b[i + 1..i + 1 + h].iter().all(|x| *x == '#') {
                        i += h;
                        st = St::Code;
                    }
                }
                St::Block(d) => {
                    if c == '/' && b.get(i + 1) == Some(&'*') {
                        st = St::Block(d + 1);
                        i += 1;
                    } else if c == '*' && b.get(i + 1) == Some(&'/') {
                        st = if d == 1 { St::Code } else { St::Block(d - 1) };
                        i += 1;
                    }
                }
                St::Code => match c {
                    '/' if b.get(i + 1) == Some(&'/') => break,
                    '/' if b.get(i + 1) == Some(&'*') => {
                        st = St::Block(1);
                        i += 1;
                    }
                    '"' => st = St::Str,
                    'r' if !(i > 0 && (b[i - 1].is_alphanumeric() || b[i - 1] == '_')) && {
                        let mut j = i + 1;
                        while b.get(j) == Some(&'#') {
                            j += 1;
                        }
                        b.get(j) == Some(&'"')
                    } =>
                    {
                        let mut j = i + 1;
                        while b[j] == '#' {
                            j += 1;
                        }
                        st = St::Raw(j - i - 1);
                        i = j;
                    }
                    '\'' => {
                        // char literal ('{', '\n', '\'') vs lifetime ('a)
                        if b.get(i + 1) == Some(&'\\') {
                            let mut j = i + 2;
                            while j < b.len() && b[j] != '\'' {
                                j += 1;
                            }
                            i = j;
                        } else if b.get(i + 2) == Some(&'\'') {
                            i += 2;
                        }
                    }
                    '{' => depth += 1,
                    '}' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return li;
                        }
                    }
                    _ => {}
                },
            }
            i += 1;
        }
    }
    lines.len().saturating_sub(1)
}

#[test]
fn code_lines_resumes_after_test_module() {
    let src = [
        "fn a() { let x = \"PROD_BEFORE\"; }",
        "#[cfg(test)]",
        "mod demo_tests {",
        "    const T: &str = \"TEST_LIT } {\";",
        "    const R: &str = r#\"}} \" {\"#;",
        "    const C: char = '}';",
        "    const D: char = '{';",
        "    const E: char = '\\'';",
        "    fn f<'a>(x: &'a str) {} // } stray",
        "    /* } { */",
        "    /* multi",
        "       } */",
        "    mod inner { fn g() { let _ = \"INNER_LIT\"; } }",
        "}",
        "pub fn create() { let y = \"PROD_AFTER\"; }",
    ]
    .join("\n");
    let got: Vec<String> = code_lines(&src).into_iter().map(|(_, l)| l).collect();
    let all = got.join("\n");
    assert!(all.contains("PROD_BEFORE"), "{all}");
    assert!(all.contains("PROD_AFTER"), "production code after a test module must be scanned: {all}");
    assert!(!all.contains("TEST_LIT") && !all.contains("INNER_LIT"), "test module body must be skipped: {all}");
    // `#[cfg(test)] mod x;` (out-of-line) skips nothing
    let ool = code_lines("#[cfg(test)]\nmod tests;\nfn p() { let _ = \"KEEP\"; }");
    assert!(ool.iter().any(|(_, l)| l.contains("KEEP")));
}

/// Drop a `// ...` tail that is not inside a string literal.
fn strip_trailing_comment(l: &str) -> String {
    let b = l.as_bytes();
    let (mut in_str, mut i) = (false, 0);
    while i < b.len() {
        match b[i] {
            b'\\' if in_str => i += 1,
            b'"' => in_str = !in_str,
            b'/' if !in_str && b.get(i + 1) == Some(&b'/') => return l[..i].to_string(),
            _ => {}
        }
        i += 1;
    }
    l.to_string()
}

fn string_literals(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '"' && !(i > 0 && b[i - 1] == '\'' && b.get(i + 1) == Some(&'\'')) {
            let raw = i > 0 && (b[i - 1] == 'r' || b[i - 1] == '#');
            let mut j = i + 1;
            let mut s = String::new();
            while j < b.len() && b[j] != '"' {
                if b[j] == '\\' && !raw {
                    j += 1;
                }
                if j < b.len() {
                    s.push(b[j]);
                }
                j += 1;
            }
            if !raw {
                out.push(s);
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

/// True when the line has `["..."` that starts an array literal (not an index such as `v["key"]`, and not a
/// `[` that is itself inside a string).
fn has_array_literal(line: &str) -> bool {
    let b: Vec<char> = line.chars().collect();
    let mut in_str = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == '\\' {
                i += 1;
            } else if c == '"' {
                in_str = false;
            }
        } else if c == '"' && !(i > 0 && b[i - 1] == '\'' && b.get(i + 1) == Some(&'\'')) {
            in_str = true;
        } else if c == '[' && b.get(i + 1) == Some(&'"') {
            let prev = b[..i].iter().rev().find(|c| !c.is_whitespace());
            if !prev.is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == ']' || *c == ')') {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Items allowed as a WHOLE by an entry of their own: (file suffix, the item's first line, reason). Every line from that first line
/// to the item's closing `};` is judged ONLY against this entry: a blanket entry of the same file (an empty substring) never covers
/// it, so the item cannot ride one, and `trust_anchor_items_are_their_own_entries` fails when an entry is dropped.
const ITEM_ALLOW: &[(&str, &str, &str)] = &[(
    "src/bootstrap.rs",
    "pub const LIVE_HOOKS",
    "trust anchor: the hook-config locations cannot come from config the anchor validates (#1282: they decide which plugin's settings are trusted, so no plugin's settings may name them; a test keeps them equal to the shipped settings)",
)];

/// The 1-based line numbers of `text` inside an [`ITEM_ALLOW`] item of the file `name`.
fn item_lines(name: &str, text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for (suffix, head, _) in ITEM_ALLOW {
        if !name.ends_with(suffix) {
            continue;
        }
        let mut inside = false;
        for (i, l) in text.lines().enumerate() {
            if l.trim_start().starts_with(head) {
                inside = true;
            }
            if inside {
                out.push(i + 1);
                if l.trim() == "};" {
                    inside = false;
                }
            }
        }
    }
    out
}

/// The text of the [`ITEM_ALLOW`] item `head` in `text` (empty when absent).
fn item_text(text: &str, head: &str) -> String {
    let mut out = Vec::new();
    for l in text.lines().skip_while(|l| !l.trim_start().starts_with(head)) {
        out.push(l);
        if l.trim() == "};" {
            break;
        }
    }
    out.join("\n")
}

fn violations(file: &Path, text: &str) -> Vec<String> {
    let mut v = Vec::new();
    let name = file.to_string_lossy().replace('\\', "/");
    let items = item_lines(&name, text);
    for (n, line) in code_lines(text) {
        let t = line.trim();
        let in_item = items.contains(&n);
        let mut hit = |rule: &str| {
            if !in_item && !ALLOW.iter().any(|(f, sub, _)| name.ends_with(f) && line.contains(sub)) {
                v.push(format!("{name}:{n}: [{rule}] {}", t.chars().take(150).collect::<String>()));
            }
        };
        let re_dur = ["from_millis(", "from_secs(", "from_micros(", "from_nanos("];
        for d in re_dur {
            if let Some(p) = line.find(&format!("Duration::{d}")) {
                let rest = &line[p + "Duration::".len() + d.len()..];
                if rest.trim_start().starts_with(|c: char| c.is_ascii_digit()) {
                    hit("timeout literal");
                }
            }
        }
        for f in ["env::var(\"", "env::var_os(\""] {
            if line.contains(f) {
                hit("env var literal");
            }
        }
        let is_item = ["const ", "static "].iter().any(|k| t.starts_with(k) || t.starts_with(&format!("pub {k}")) || t.starts_with(&format!("pub(crate) {k}")));
        if is_item && !t.contains("defaults::Cache") && !t.contains("OnceLock") && !t.contains("Atomic") && !t.contains("Mutex") {
            hit("const/static literal");
        }
        let lits = string_literals(&line);
        // developer-facing diagnostics of a bug (never shown to a user or agent) are not message text
        let dev_diag = ["panic!(", ".expect(", "unreachable!("].iter().any(|k| line.contains(k));
        if !is_item && !dev_diag && lits.iter().any(|s| s.chars().count() >= 30 && s.split_whitespace().count() >= 4) {
            hit("message text");
        }
        if let Some(p) = line.find("matches!(") {
            let alts = line[p..].matches("\" | \"").count();
            if alts >= 2 {
                hit("matches! table");
            }
        }
        if !is_item && !line.contains("assert") && bound_literal(&line) {
            hit("bound literal");
        }
        if !is_item && !dev_diag && lits.iter().any(|s| short_message(s)) {
            hit("short message");
        }
        if !is_item && !line.contains("defaults::") && lits.iter().any(|s| file_name_literal(s)) {
            hit("file name");
        }
        if !is_item && lits.len() >= 3 && !line.contains("format!") && !line.contains("assert") && has_array_literal(&line) {
            hit("string array");
        }
    }
    v
}

#[test]
fn no_hardcoded_tunables() {
    let mut files = Vec::new();
    crate::common::srcroots::walk_roots(&mut files, 450, rust_files);
    files.sort();
    let mut all = Vec::new();
    for f in &files {
        all.extend(violations(f, &fs::read_to_string(f).unwrap()));
    }
    assert!(all.is_empty(), "{} hard-coded tunables (move them to defaults/*.toml or justify them in the allowlist):\n{}", all.len(), all.join("\n"));
}

#[test]
fn allowlist_entries_are_justified_and_still_needed() {
    let mut files = Vec::new();
    crate::common::srcroots::walk_roots(&mut files, 450, rust_files);
    for (suffix, sub, reason) in ALLOW {
        assert!(reason.split_whitespace().count() >= 3, "allowlist entry for {suffix} {sub:?} needs a reason");
        let used = files.iter().filter(|f| f.to_string_lossy().ends_with(suffix)).any(|f| fs::read_to_string(f).unwrap().contains(sub));
        assert!(used, "stale allowlist entry: {suffix} no longer contains {sub:?}");
    }
}

/// Owner rule: model values are family aliases (`haiku`, `sonnet`, `opus`, `fable`), never a versioned id, so a request always
/// routes to the latest. Doc text (comments, `doc = ` lines) is exempt.
#[test]
fn no_versioned_model_ids_in_source_or_plugin_config() {
    let re = regex::Regex::new(r"claude-(haiku|sonnet|opus|fable)-\d|claude-\d|gpt-\d+(\.\d+)?(-\w+)?").unwrap();
    // Price tables key on exact model names without the vendor prefix, so they are not matched at all.
    let mut hits = Vec::new();
    let mut files = Vec::new();
    crate::common::srcroots::walk_roots(&mut files, 450, rust_files);
    for f in &files {
        for (n, line) in code_lines(&fs::read_to_string(f).unwrap()) {
            if re.is_match(&line) {
                hits.push(format!("{}:{n}: {}", f.display(), line.trim()));
            }
        }
    }
    let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall/engine");
    let mut stack = vec![engine];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "toml" || x == "json") {
                for (i, l) in fs::read_to_string(&p).unwrap().lines().enumerate() {
                    if re.is_match(l) && !l.trim_start().starts_with("doc") && !l.trim_start().starts_with('#') {
                        hits.push(format!("{}:{}: {}", p.display(), i + 1, l.trim().chars().take(120).collect::<String>()));
                    }
                }
            }
        }
    }
    assert!(hits.is_empty(), "versioned model ids (use the alias haiku/sonnet/opus/fable, or a tier word):\n{}", hits.join("\n"));
}

// ---- the ratchet ---------------------------------------------------------------------------------------------------

/// Numbers that are unit conversions or format widths, not tunables.
const STRUCTURAL_NUMBERS: &[&str] = &["1000", "1_000", "1_000_000", "1000000", "1024", "60", "3600", "24", "255", "256"];

fn numeric_literals(line: &str) -> Vec<String> {
    // strip string literals first so digits inside text are not counted
    let mut code = String::new();
    let mut in_str = false;
    let b: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            '\\' if in_str => i += 1,
            '"' => in_str = !in_str,
            c if !in_str => code.push(c),
            _ => {}
        }
        i += 1;
    }
    let mut out = Vec::new();
    let cs: Vec<char> = code.chars().collect();
    let mut j = 0;
    while j < cs.len() {
        if cs[j].is_ascii_digit() && !(j > 0 && (cs[j - 1].is_alphanumeric() || cs[j - 1] == '_' || cs[j - 1] == '.' || cs[j - 1] == '\'')) {
            let mut k = j;
            while k < cs.len() && (cs[k].is_ascii_digit() || cs[k] == '_') {
                k += 1;
            }
            // hex, floats and suffixed forms are left to the other rules
            if !(k < cs.len() && (cs[k] == 'x' || cs[k] == '.' && cs.get(k + 1).is_some_and(|c| c.is_ascii_digit()))) {
                out.push(cs[j..k].iter().collect::<String>());
            }
            j = k;
        } else {
            j += 1;
        }
    }
    out
}

fn ratchet_violations(file: &Path, text: &str) -> Vec<String> {
    let name = file.to_string_lossy().replace('\\', "/");
    let rel = name.split("/src/").last().map(|s| format!("src/{s}")).unwrap_or(name.clone());
    let mut v = Vec::new();
    for (_, line) in code_lines(text) {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("#[")
            || t.starts_with("use ")
            || t.contains("assert")
            || ALLOW.iter().any(|(f, sub, _)| name.ends_with(f) && line.contains(sub))
        {
            continue;
        }
        let limit_ctx = [".take(", ".truncate(", "with_capacity(", "[..", ".min(", ".max(", ".saturating_sub(", ".clamp("].iter().any(|k| line.contains(k))
            || line.contains(" > ")
            || line.contains(" >= ")
            || line.contains(" < ")
            || line.contains(" <= ");
        let is_item = t.starts_with("const ") || t.starts_with("static ") || t.starts_with("pub const ") || t.starts_with("pub static ");
        if limit_ctx
            && !is_item
            && numeric_literals(&line).iter().any(|n| n.replace('_', "").parse::<u64>().is_ok_and(|x| x >= 10) && !STRUCTURAL_NUMBERS.contains(&n.as_str()))
        {
            v.push(format!("[number] {rel}: {t}"));
        }
        let dev_diag = ["panic!(", ".expect(", "unreachable!(", "debug_assert"].iter().any(|k| line.contains(k));
        if !is_item
            && !dev_diag
            && string_literals(&line)
                .iter()
                .any(|s| s.chars().count() >= 15 && s.split_whitespace().filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2).count() >= 3)
        {
            v.push(format!("[message] {rel}: {t}"));
        }
        if line.contains("Duration::from_") && line.contains(" * ") && numeric_literals(&line).len() >= 2 {
            v.push(format!("[duration] {rel}: {t}"));
        }
    }
    v
}

fn baseline_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it/hardcoded_baseline.txt")
}

#[test]
fn no_new_hardcoded_literals() {
    let mut files = Vec::new();
    crate::common::srcroots::walk_roots(&mut files, 450, rust_files);
    files.sort();
    let mut now: Vec<String> = Vec::new();
    for f in &files {
        now.extend(ratchet_violations(f, &fs::read_to_string(f).unwrap()));
    }
    now.sort();
    now.dedup();
    if std::env::var("AH_BLESS_BASELINE").is_ok() {
        fs::write(baseline_path(), now.join("\n") + "\n").unwrap();
        return;
    }
    let known: std::collections::BTreeSet<String> = fs::read_to_string(baseline_path()).unwrap_or_default().lines().map(str::to_string).collect();
    let current: std::collections::BTreeSet<String> = now.into_iter().collect();
    let new: Vec<&String> = current.difference(&known).collect();
    let gone: Vec<&String> = known.difference(&current).collect();
    assert!(
        new.is_empty(),
        "{} NEW hard-coded literals (move them to the plugin's engine/defaults/*.toml; the baseline only shrinks):\n{}",
        new.len(),
        new.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")
    );
    assert!(
        gone.is_empty(),
        "{} baseline lines no longer occur (good: delete them from tests/it/hardcoded_baseline.txt, or re-bless):\n{}",
        gone.len(),
        gone.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")
    );
}

// ---- harness seam ratchets (T-119 #1106, plan §2.4) ------------------------------------------------------------------------
// Two counts that may only go down until P2 exit takes them to zero: string literals naming a host orchestrator in engine code
// (outside `#[cfg(test)]` modules, test files and comments), and process spawns that are not git. Each is held per file
// against a baseline (`<file>\t<count>`); a file over its count fails, and so does a count that went down without the
// baseline being lowered (keep it tight). Re-bless with `AH_BLESS_BASELINE=1` (review the diff: it must only shrink).

/// Literal markers of a host orchestrator in engine code (the harness files are where these belong).
const HOST_MARKERS: &[&str] = &["hivecontrol", "DEVSWARM_", "orca"];

fn per_file_counts(count: impl Fn(&str) -> usize) -> std::collections::BTreeMap<String, usize> {
    let mut files = Vec::new();
    crate::common::srcroots::walk_roots(&mut files, 450, rust_files);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = std::collections::BTreeMap::new();
    for f in &files {
        let text = fs::read_to_string(f).unwrap();
        let n: usize = code_lines(&text).iter().map(|(_, l)| count(l)).sum();
        if n > 0 {
            out.insert(f.strip_prefix(root).unwrap_or(f).to_string_lossy().into_owned(), n);
        }
    }
    out
}

fn ratchet_per_file(baseline: &str, now: std::collections::BTreeMap<String, usize>, what: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/it").join(baseline);
    if std::env::var("AH_BLESS_BASELINE").is_ok() {
        fs::write(&path, now.iter().map(|(f, n)| format!("{f}\t{n}\n")).collect::<String>()).unwrap();
        return;
    }
    let known: std::collections::BTreeMap<String, usize> =
        fs::read_to_string(&path).unwrap_or_default().lines().filter_map(|l| l.split_once('\t').map(|(f, n)| (f.to_string(), n.parse().unwrap()))).collect();
    let grew: Vec<String> = now
        .iter()
        .filter(|(f, n)| known.get(*f).is_none_or(|k| *n > k))
        .map(|(f, n)| format!("{f}: {n} (baseline {})", known.get(f).copied().unwrap_or(0)))
        .collect();
    assert!(grew.is_empty(), "{what} grew (route it through the harness seam instead):\n{}", grew.join("\n"));
    let shrank: Vec<String> = known
        .iter()
        .filter(|(f, k)| now.get(*f).copied().unwrap_or(0) < **k)
        .map(|(f, k)| format!("{f}: {} (baseline {k})", now.get(f).copied().unwrap_or(0)))
        .collect();
    assert!(shrank.is_empty(), "{what} went down: lower tests/it/{baseline} (good):\n{}", shrank.join("\n"));
}

#[test]
fn host_literal_ratchet() {
    let now = per_file_counts(|l| string_literals(l).iter().filter(|s| HOST_MARKERS.iter().any(|m| s.contains(m))).count());
    ratchet_per_file("host_literal_baseline.txt", now, "host-orchestrator string literals in engine code");
}

/// The whole argument expression of every `Command::new(..)` that runs ONLY git: the literal `"git"`, the gitcache limit field, or a
/// setting read by NAME (`GIT_ONLY_SPAWN_KEYS`, each of whose shipped values is checked to be the literal `git` by
/// `git_only_spawn_keys_all_default_to_git`). Matched exactly on the whole expression (the balanced text up to the call's closing
/// paren), never by a prefix or a substring: a generic spawn that merely mentions git (a script's program resolved through the git shim
/// swap) is a non-git spawn and is counted.
const GIT_ONLY_SPAWN_EXPRS: &[&str] = &["\"git\"", "&self.lim.git_binary"]; // the latter is filled from `gitcache.git_binary` (listed below)

/// The settings whose default is the literal `git`, named (not copied): read through `defaults::text(..)` or the `t(..)` helper.
const GIT_ONLY_SPAWN_KEYS: &[&str] = &[
    "devswarm_recon.git_bin",
    "setup.git_binary",
    "engine_currency.git_program",
    "defect.git_bin",
    "statusline.git_bin",
    "slcfg.git_program",
    "codex_handover.git_binary",
    "gitcache.git_binary", // spawned as `self.lim.git_binary`, a field loaded from this key (ah-daemon gitcache/mod.rs)
];

/// The balanced argument text after `Command::new(` starting at byte `at`: up to the paren that closes the call (None: unbalanced line).
fn spawn_arg(rest: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (i, c) in rest.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(rest[..i].trim()),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn is_git_only_arg(arg: &str) -> bool {
    GIT_ONLY_SPAWN_EXPRS.contains(&arg) || GIT_ONLY_SPAWN_KEYS.iter().any(|k| arg == format!("defaults::text(\"{k}\")") || arg == format!("t(\"{k}\")"))
}

#[test]
fn git_only_spawn_keys_all_default_to_git() {
    ah_engine::defaults::init().unwrap();
    for k in GIT_ONLY_SPAWN_KEYS {
        assert_eq!(ah_engine::defaults::text(k), "git", "{k} is allowlisted as a git-only spawn, so its shipped value must be the literal git");
    }
}

#[test]
fn non_git_spawn_ratchet() {
    let now =
        per_file_counts(|l| l.match_indices("Command::new(").filter(|(i, _)| !spawn_arg(&l[i + "Command::new(".len()..]).is_some_and(is_git_only_arg)).count());
    ratchet_per_file("command_new_baseline.txt", now, "non-git Command::new sites in engine code");
}

#[test]
fn trust_anchor_items_are_their_own_entries() {
    let files = {
        let mut f = Vec::new();
        crate::common::srcroots::walk_roots(&mut f, 450, rust_files);
        f
    };
    for (suffix, head, reason) in ITEM_ALLOW {
        assert!(reason.split_whitespace().count() >= 3, "item entry {suffix} {head:?} needs a reason");
        let text = files.iter().filter(|f| f.to_string_lossy().ends_with(suffix)).map(|f| fs::read_to_string(f).unwrap()).find(|t| t.contains(head));
        let text = text.unwrap_or_else(|| panic!("stale item entry: no {suffix} holds {head:?}"));
        // the item would fail the scan without its own entry (a file no entry names), so the entry is load-bearing
        let seeded = item_text(&text, head);
        assert!(!violations(Path::new("src/seeded_anchor.rs"), &seeded).is_empty(), "{head}: nothing in it needs the entry:\n{seeded}");
    }
    // the trust anchor itself is listed (a dropped entry fails here, not silently under a blanket one)
    assert!(ITEM_ALLOW.iter().any(|(f, h, _)| *f == "src/bootstrap.rs" && *h == "pub const LIVE_HOOKS"));
}
