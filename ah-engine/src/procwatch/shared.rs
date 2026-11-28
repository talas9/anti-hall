//! Items the process watcher shares with higher layers, homed in core so the watcher needs no upward reference (#848 step 12-3):
//! the request environment snapshot ([`Settings`]), the one-pass message renderer, the session of the request a thread is
//! answering, and the switch accessors, which resolve through code of a higher layer and so reach it through a registry slot.
//! The old paths (`checks::git::util::Settings`, `checks::guardkit::msg::{render, render_with}`, `script::{set_session, session}`)
//! re-export these.

use crate::defaults::{self, V};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Process environment plus home, read once per request; every switch the Node guard consults resolves through it.
#[derive(Clone)]
pub struct Settings {
    /// The home directory (`HOME`, else `USERPROFILE`).
    pub home: String,
    /// Snapshot of the environment.
    pub env: HashMap<String, String>,
}

impl Settings {
    /// The environment of one request (D76): never the daemon's own.
    pub fn from_env(request_env: &crate::reqenv::RequestEnv) -> Settings {
        let mut env: HashMap<String, String> = request_env.to_map();
        // the request's sender, under a name the allowlist never forwards (a client cannot set it); host functions that
        // walk the process ancestry start there
        if let Some(pid) = request_env.peer_pid() {
            env.insert(crate::defaults::text("request_env.peer_pid_key").to_string(), pid.to_string());
        }
        let home = env.get(crate::defaults::env_name("home")).cloned().or_else(|| env.get(crate::defaults::env_name("home_alt")).cloned()).unwrap_or_default();
        Settings { home, env }
    }
}

/// The message `key` with each `{name}` replaced by its value in one pass, so a value that itself contains `{other}`
/// is never expanded again (`defaults::render` replaces name by name and would).
pub fn render(key: &str, args: &[(&str, &str)]) -> String {
    render_with(defaults::text(key), args)
}

/// [`render`] for a template that did not come from the shipped defaults (one resolved from the user's config layers).
pub fn render_with(t: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(t.len() + defaults::num("guardkit.render_reserve") as usize);
    let mut rest = t;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        match args.iter().find(|(n, _)| tail[1..].starts_with(n) && tail[1 + n.len()..].starts_with('}')) {
            Some((n, v)) => {
                out.push_str(v);
                rest = &tail[n.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The session of the request being answered on each serving thread (set by [`set_session`]), by thread; bounded by `script.notice_max`.
static SESSIONS: std::sync::Mutex<std::collections::BTreeMap<String, String>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

fn thread_key() -> String {
    format!("{:?}", std::thread::current().id())
}

/// Names the session of the request this thread is answering, so a guard that is not guarding is told to the user once per session.
pub fn set_session(id: &str) {
    let mut m = SESSIONS.lock().unwrap_or_else(|e| e.into_inner());
    if m.len() >= defaults::num("script.notice_max") as usize {
        m.clear();
    }
    m.insert(thread_key(), id.to_string());
}

/// The session [`set_session`] named on this thread (empty when none).
pub fn session() -> String {
    SESSIONS.lock().unwrap_or_else(|e| e.into_inner()).get(&thread_key()).cloned().unwrap_or_default()
}

/// The registry slot `settings`: the three switch resolvers `init()` installs (the chain env, settings file, plugin option lives in
/// the scan layer).
static SETTINGS_BOOL: OnceLock<fn(&Settings, &V) -> bool> = OnceLock::new();
static SETTINGS_NUMBER: OnceLock<fn(&Settings, &V) -> f64> = OnceLock::new();
static SETTINGS_ENUM: OnceLock<fn(&Settings, &V) -> String> = OnceLock::new();

/// Fill the `settings` slot (called by `init()`; the first call wins).
pub fn install_settings(get_bool: fn(&Settings, &V) -> bool, get_number: fn(&Settings, &V) -> f64, get_enum: fn(&Settings, &V) -> String) {
    crate::discard::harmless(SETTINGS_BOOL.set(get_bool).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::discard::harmless(SETTINGS_NUMBER.set(get_number).map_err(|_| ())); // keep: same
    crate::discard::harmless(SETTINGS_ENUM.set(get_enum).map_err(|_| ())); // keep: same
    crate::registry::filled("settings");
}

/// An empty slot answers with the entry's own default (the last link of the resolution chain) and says so once per process.
fn settings_missing() {
    static NOTED: AtomicBool = AtomicBool::new(false);
    if !NOTED.swap(true, Ordering::Relaxed) {
        crate::health::log_event("registry_missing", "slot", "settings");
    }
}

/// The effective value of a boolean switch (`entry` is the switch table from the defaults).
pub fn get_bool(st: &Settings, entry: &V) -> bool {
    match SETTINGS_BOOL.get() {
        Some(f) => f(st, entry),
        None => {
            settings_missing();
            entry.get("default").and_then(V::as_bool).unwrap_or(false)
        }
    }
}

/// The effective value of a numeric setting.
pub fn get_number(st: &Settings, entry: &V) -> f64 {
    match SETTINGS_NUMBER.get() {
        Some(f) => f(st, entry),
        None => {
            settings_missing();
            entry.get("default").and_then(V::as_integer).unwrap_or(0) as f64
        }
    }
}

/// The effective value of an enum setting.
pub fn get_enum(st: &Settings, entry: &V) -> String {
    match SETTINGS_ENUM.get() {
        Some(f) => f(st, entry),
        None => {
            settings_missing();
            entry.str_field("default").to_string()
        }
    }
}
