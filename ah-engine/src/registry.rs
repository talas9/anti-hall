//! The list of upward registry slots of the engine and which of them `init()` filled (#848, design v2 §2.4.3). Once the engine
//! is a workspace, a lower crate reaches code of a higher one only through a slot the facade's `init()` fills at start-up; this
//! list is what the `every_registry_is_installed` / `init_is_complete` tests compare against, so a slot nothing fills cannot go
//! unnoticed. A new slot is added here in the same change that adds its `install()` call to `init()`.
use std::sync::Mutex;

/// Every registry slot, by name. `schema`: the settings keys this build reads (`defaults::install_schema`). `settings`: the switch resolvers (`procwatch::shared::install_settings`).
pub const SLOTS: &[&str] = &["schema", "settings"];

static FILLED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Record that `slot` was filled (called by the installer that filled it).
pub fn filled(slot: &'static str) {
    let mut f = FILLED.lock().unwrap_or_else(|e| e.into_inner());
    if !f.contains(&slot) {
        f.push(slot);
    }
}

/// The slots of [`SLOTS`] nothing has filled yet in this process.
pub fn missing() -> Vec<&'static str> {
    let f = FILLED.lock().unwrap_or_else(|e| e.into_inner());
    SLOTS.iter().copied().filter(|s| !f.contains(s)).collect()
}

/// The slots filled so far, in fill order (including any not on [`SLOTS`], which `init_is_complete` reports).
pub fn filled_slots() -> Vec<&'static str> {
    FILLED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
