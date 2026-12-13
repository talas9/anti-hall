//! The harness seam (T-119 #1106, plan `.anti-hall/plans/harness-adapter.md` §2-§5): one uniform op layer over host
//! orchestrators, each described by one mapping file `engine/defaults/harness/<name>.toml` with a byte-identical twin in
//! `engine/defaults.pristine/harness/`. A new host is files only: no Rust, no rebuild.
//!
//! * [`load`]: the per-file chain (edited -> last-known-good -> pristine), validated per harness ([`validate`]).
//! * [`detect`]: detection, CLI resolution, identity and role, all from a REQUEST environment map (never the daemon's own).
//! * [`render`]: placeholders -> argv (whole elements only, no shell), stdin bodies, passthrough.
//! * [`safety`]: the engine-owned table (`harness_ops.toml`), the argv deny-list and the trust gate.
//! * [`runner`]: the bounded subprocess (moved from `dsact`), [`parse`]: outputs -> rows, [`errors`]: the closed error kinds.
//! * [`probe`]: the capability probe and its cache, [`tele`]: one event per op, [`op`]: the entry that ties them together.
pub mod cli;
pub mod detect;
pub mod errors;
pub mod lineage;
pub mod load;
pub mod lookup_cache;
pub mod op;
pub mod parse;
pub mod probe;
pub mod record;
pub mod render;
pub mod retire;
pub mod runner;
pub mod safety;
pub mod schema;
pub mod scriptop;
pub mod sql;
pub mod tele;
pub mod validate;
pub mod wscli;

pub use load::{Harness, Layer, Registry};
pub use schema::ErrorKind;
