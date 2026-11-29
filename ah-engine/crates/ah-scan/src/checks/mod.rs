//! Part of `checks` that lives in ah-scan (#848 split; the rest is in ah-checks).
pub mod compact_decl;
pub mod devswarm_role;
pub mod git;
pub mod guardkit;
pub mod jsport;
pub mod replykit;
pub mod runner;
pub mod session;
pub mod spawnctx;
pub mod taskkit;
pub mod verdict;
pub use runner::{CheckHost, get, run_env_guarded};
pub use verdict::{Check, Exact, RouteMeta, Verdict};
