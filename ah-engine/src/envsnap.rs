//! The process environment as a map and the plugin root (the core of `ops`): lower layers read both without depending
//! on the ops layer.
use crate::defaults;
use std::collections::BTreeMap;

/// This process's environment, read once at the command line (a command-line process reads its own environment, D76).
pub(crate) fn env_snapshot() -> BTreeMap<String, String> {
    std::env::vars().collect()
}

/// The plugin root: the host's variable, else the root the engine's defaults were read from.
pub(crate) fn plugin_root(env: &BTreeMap<String, String>) -> Option<String> {
    env.get(defaults::env_name("plugin_root")).filter(|r| !r.is_empty()).cloned().or_else(|| defaults::root().map(|p| p.to_string_lossy().into_owned()))
}
