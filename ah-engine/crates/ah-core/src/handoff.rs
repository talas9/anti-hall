//! T-360: what an update run gives back when it ends, however it ends: the shared update lock (a directory holding one holder file
//! whose text is the holder's token) and the updater's stage. A normal end releases it from the routine's `Drop`; a process that
//! aborts on a defaults fault (`defaults::fatal_defaults`) skips every `Drop`, so the run registers its release here and the abort
//! runs it first. Nothing here reads a setting: it must work when the settings are what failed.
use std::path::PathBuf;
use std::sync::Mutex;

/// One run's release: precomputed paths and the token, no setting lookups.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Release {
    /// The lock directory to remove, when the run holds it.
    pub lock: Option<PathBuf>,
    /// The holder file's name inside the lock directory.
    pub holder: String,
    /// The holder text the lock is released against: the run's own token, or the one it was handed. `None`: no holder file.
    pub token: Option<String>,
    /// The stage directory to remove (already checked to be the updater's stage).
    pub stage: Option<PathBuf>,
}

static ARMED: Mutex<Option<Release>> = Mutex::new(None);

/// The holder text of the lock directory `lock` (`<pid> <nonce>`), trimmed; `None` when there is none.
pub fn token_of(lock: &std::path::Path, holder: &str) -> Option<String> {
    std::fs::read_to_string(lock.join(holder)).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// The pid a holder text names.
pub fn token_pid(token: &str) -> Option<u32> {
    token.split_whitespace().next().and_then(|p| p.parse().ok())
}

/// Give back what `r` names: the stage, then the lock, but the lock only while its holder text is still `r.token` (another run that
/// took over a stale lock has written its own); the holder file goes first, since a directory that is not empty cannot be removed.
pub fn release(r: &Release) {
    if let Some(stage) = &r.stage {
        crate::discard::harmless(std::fs::remove_dir_all(stage)); // keep: the updater's own stage, checked by the caller
    }
    let Some(lock) = &r.lock else { return };
    let ours = match (&r.token, token_of(lock, &r.holder)) {
        (None, None) => true,
        (Some(want), Some(have)) => *want == have,
        _ => false,
    };
    if ours {
        if r.token.is_some() {
            crate::discard::harmless(std::fs::remove_file(lock.join(&r.holder))); // keep: the holder file of our own lock
        }
        crate::discard::harmless(std::fs::remove_dir(lock)); // keep: our own (now empty) lock directory; a stale one expires
    }
}

/// Register `r` as what an abort gives back (`None` clears it).
pub fn arm(r: Option<Release>) {
    if let Ok(mut slot) = ARMED.lock() {
        *slot = r;
    }
}

/// Run the registered release, once: called on the way to an abort. Never blocks (a slot held by a panicking thread is skipped).
pub fn release_armed() {
    let taken = ARMED.try_lock().ok().and_then(|mut slot| slot.take());
    if let Some(r) = taken {
        release(&r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lab(tag: &str) -> PathBuf {
        let d = crate::testtmp::path(format!("ah-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&d)); // keep: a leftover of an earlier run of this test
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_lock_is_released_only_against_its_own_holder_text() {
        let d = lab("handoff-release");
        let lock = d.join("lock");
        std::fs::create_dir(&lock).unwrap();
        std::fs::write(lock.join("holder"), "1 2\n").unwrap();
        let other = Release { lock: Some(lock.clone()), holder: "holder".into(), token: Some("1 3".into()), stage: None };
        release(&other);
        assert!(lock.join("holder").is_file(), "another holder's lock stays");
        let stage = d.join("stage.9");
        std::fs::create_dir_all(stage.join("x")).unwrap();
        arm(Some(Release { token: Some("1 2".into()), stage: Some(stage.clone()), ..other }));
        release_armed();
        assert!(!lock.exists() && !stage.exists());
        release_armed(); // runs once: nothing left armed
        std::fs::remove_dir_all(&d).unwrap();
    }
}
