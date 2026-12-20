//! The host layer's part of `script` (#848 split; the rest is in ah-script).
pub use ah_checks::script::*;
#[cfg(test)]
#[allow(unused_imports)]
use {
    crate::checks::git::util::Settings,
    crate::checks::verdict::{Exact, RouteMeta, Verdict},
    crate::defaults,
    crate::reqenv::RequestEnv,
    rquickjs::{CatchResultExt, Context, Function, Runtime, Value as JsValue},
    serde_json::Value,
    std::cell::RefCell,
    std::collections::HashMap,
    std::path::{Path, PathBuf},
    std::sync::Arc,
    std::sync::atomic::{AtomicU64, Ordering},
    std::time::{Instant, UNIX_EPOCH},
};

#[cfg(test)]
#[path = "fresh_burst/tests.rs"]
mod fresh_burst;
#[cfg(test)]
#[path = "ladder_kinds/tests.rs"]
mod ladder_kinds;
#[cfg(test)]
mod tests;
#[cfg(test)]
#[path = "golden_d6/tests.rs"]
mod tests_golden_d6;
#[cfg(test)]
#[path = "golden_e/tests.rs"]
mod tests_golden_e;
#[cfg(test)]
#[path = "golden_f/tests.rs"]
mod tests_golden_f;
#[cfg(test)]
#[path = "host_tests/tests.rs"]
mod tests_host;
#[cfg(test)]
#[path = "host_tests_d/tests.rs"]
mod tests_host_d;
#[cfg(test)]
#[path = "host_tests_e/tests.rs"]
mod tests_host_e;
#[cfg(test)]
#[path = "host_tests_f/tests.rs"]
mod tests_host_f;
#[cfg(test)]
#[path = "tests_limit_account/tests.rs"]
mod tests_limit_account;
#[cfg(test)]
#[path = "omc_coexist/tests.rs"]
mod tests_omc_coexist;
#[cfg(test)]
#[path = "tests_scan_turn/tests.rs"]
mod tests_scan_turn;
