//! The host layer's part of `ghrt` (#848 split; the rest is in ah-mesh): its unit tests, which need the checks and scripts of the layers above.
pub use ah_mesh::ghrt::*;
#[cfg(test)]
mod tests;
