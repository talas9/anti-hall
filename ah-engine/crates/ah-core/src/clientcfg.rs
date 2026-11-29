//! The client-side limits (`client.*` settings), in the core layer: the health module's crash-loop and breaker rules take them.
use std::time::Duration;

/// Client-side limits.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Overall deadline for one engine exchange (connect + write + read).
    pub deadline: Duration,
    /// Breaker: `n` engine failures within `window` skip the engine for `cooldown`.
    pub breaker_n: usize,
    /// Window in which failures are counted toward the breaker.
    pub breaker_window: Duration,
    /// How long the breaker stays open once tripped.
    pub breaker_cooldown: Duration,
    /// Crash-loop: `n` daemon deaths within `window` stop respawning for `cooldown`.
    pub crash_n: usize,
    /// Window in which daemon deaths are counted.
    pub crash_window: Duration,
    /// How long respawning stays stopped after a crash loop.
    pub crash_cooldown: Duration,
    /// Spawn storm: `spawn_n` daemon starts within `spawn_window` count as a crash loop even when no crash was reported.
    pub spawn_n: usize,
    /// Window in which daemon starts are counted.
    pub spawn_window: Duration,
}

impl ClientConfig {
    /// Read the client limits from the shipped defaults, applying any `AH_ENGINE_*` overrides.
    pub fn from_env() -> ClientConfig {
        use crate::defaults::{millis, num, secs};
        ClientConfig {
            deadline: millis("client.deadline_ms"),
            breaker_n: num("client.breaker_n") as usize,
            breaker_window: secs("client.breaker_window_s"),
            breaker_cooldown: secs("client.breaker_cooldown_s"),
            crash_n: num("client.crash_n") as usize,
            crash_window: secs("client.crash_window_s"),
            crash_cooldown: secs("client.crash_cooldown_s"),
            spawn_n: num("client.spawn_n") as usize,
            spawn_window: secs("client.spawn_window_s"),
        }
    }
}
