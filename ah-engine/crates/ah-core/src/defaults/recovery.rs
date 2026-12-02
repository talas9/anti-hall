//! Release-bound recovery policy, readable even when the editable defaults cannot load.
use crate::bootstrap;
use std::io::Read;
use std::path::Path;

/// Read only the policy whose byte digest is bound to this engine release.
pub fn recovery_policy(root: &Path) -> Option<toml::Table> {
    let file = std::fs::File::open(root.join(bootstrap::RELEASE_REPAIR_CONFIG)).ok()?;
    let mut bytes = Vec::new();
    file.take(bootstrap::RELEASE_REPAIR_CONFIG_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if crate::hex::sha256_hex(&bytes) != bootstrap::RELEASE_REPAIR_CONFIG_SHA256 {
        return None;
    }
    std::str::from_utf8(&bytes).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_recovery_policy_keeps_the_configured_event_log_bound() {
        let root = bootstrap::locate_root(None).unwrap();
        let policy = recovery_policy(&root).expect("the release recovery policy must match its compiled commitment");
        assert_eq!(policy.get("event_log_cap").and_then(toml::Value::as_integer), Some(crate::defaults::num("health.log_cap") as i64));
    }
}
