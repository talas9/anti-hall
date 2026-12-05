//! The process environment as a map and the plugin root (the core of `ops`): lower layers read both without depending
//! on the ops layer.
use crate::defaults;
use std::collections::BTreeMap;

/// This process's environment, read once at the command line (a command-line process reads its own environment, D76).
pub fn env_snapshot() -> BTreeMap<String, String> {
    process_vars().collect()
}

/// This process's environment as pairs, WITHOUT `request_env.peer_pid_key`. That key is the daemon's own stamp on a request (the
/// socket peer), so a process must never read it from its own environment: a caller could set it and pick whose ancestry the
/// reader walk starts at. Every environment built from the process goes through here.
pub fn process_vars() -> impl Iterator<Item = (String, String)> {
    without_peer_key(std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))))
}

/// `pairs` minus `request_env.peer_pid_key` (what [`process_vars`] applies to the process environment).
pub fn without_peer_key(pairs: impl Iterator<Item = (String, String)>) -> impl Iterator<Item = (String, String)> {
    let key = defaults::text("request_env.peer_pid_key");
    pairs.filter(move |(k, _)| k != key)
}

/// The plugin root: the host's variable, else the root the engine's defaults were read from.
pub fn plugin_root(env: &BTreeMap<String, String>) -> Option<String> {
    env.get(defaults::env_name("plugin_root")).filter(|r| !r.is_empty()).cloned().or_else(|| defaults::root().map(|p| p.to_string_lossy().into_owned()))
}
