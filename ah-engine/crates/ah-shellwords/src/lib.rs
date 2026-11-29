//! ah-shellwords: layer `shellwords` of ah-engine (#848). Lower crates are glob re-exported so `crate::<mod>` paths resolve.
#![deny(missing_docs)]
#![cfg_attr(not(test), deny(clippy::panic, clippy::unreachable))]
#![cfg_attr(test, allow(clippy::panic, clippy::unreachable))]
#![allow(clippy::indexing_slicing)]
#![recursion_limit = "256"]
#![allow(rustdoc::broken_intra_doc_links, rustdoc::private_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::redundant_explicit_links)]
pub mod dispatch;

#[cfg(test)]
#[path = "../../../tests/common/testtmp.rs"]
pub(crate) mod testtmp;

/// The engine's `discard::harmless`, for the moved tests only.
#[cfg(test)]
pub(crate) mod discard {
    /// Drop a result whose failure is harmless.
    pub fn harmless<T, E>(_result: Result<T, E>) {}
}
