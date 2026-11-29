//! Engine version accessors and comparisons (#848 step 15: moved down from the facade root, core code stamps and compares versions).

/// Version this build reports and compares for handoff. The `version` env override (plugin
/// version in production, arbitrary in tests).
pub fn version() -> String {
    crate::defaults::env_var("version").unwrap_or_else(|| build_version().to_string())
}

/// The build version the binary's `main` hands over ([`set_build_version`]). The library never reads `AH_BUILD_VERSION` itself:
/// that compile-time variable changes on every commit and checkout, and a library that read it missed the compile cache on each
/// one. Now the library stays a cache hit across commits. The package's test and binary targets are still rebuilt on a commit
/// (the build script reruns, and cargo then rebuilds every target of the package; test and binary crates are not cacheable).
static BUILD_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Record the version this binary was built as (the compile-time build-version variable, read in `main`). The first call wins; a later call is ignored.
pub fn set_build_version(v: &'static str) {
    // already set by an earlier call: the first version stays (one binary, one build version)
    crate::discard::harmless(BUILD_VERSION.set(v));
}

/// The version this binary was built as: `<crate version>+<branch>.<short sha>[-dirty]`, derived by `build.rs` and set by `main`
/// ([`set_build_version`]). Without it (the library's own tests, a caller that is not the `ah-engine` binary) it is the crate's own
/// version.
pub fn build_version() -> &'static str {
    BUILD_VERSION.get().copied().or_else(|| PACKAGE_VERSION.get().copied()).unwrap_or("0.0.0")
}

/// The engine package's own version (the compile-time package-version variable of the root package, which only it may read), installed by `init()`:
/// what [`build_version`] reports when `main` set no build version.
static PACKAGE_VERSION: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// Install the engine package's own version (the first call wins).
pub fn install_package_version(v: &'static str) {
    // already installed by an earlier init in this process
    crate::discard::harmless(PACKAGE_VERSION.set(v));
}

/// The engine's release version without the build suffix (`0.3.30` of `0.3.30+branch.sha`): the one accessor for code that stamps or
/// compares the engine version (defaults cache, burst profile), so no module but this one reads the package-version variable itself.
pub fn crate_version() -> &'static str {
    let v = build_version();
    v.split('+').next().unwrap_or(v)
}

/// Numeric dotted-version compare ("0.10.0" > "0.9.0"); non-numeric parts count as 0, a pre-release
/// suffix ("1.0.0-rc1") is ignored.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(v: &str) -> Vec<u64> {
        v.trim_start_matches('v').split('+').next().unwrap_or("").split('-').next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
    }
    let (mut x, mut y) = (parts(a), parts(b));
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    x.cmp(&y)
}

/// Whether `v` is a component version (engine, hook client, web server) from the OLD numbering, where those binaries carried the
/// plugin's number: at or above `launcher.legacy_scheme_floor`. The floor comes from the plugin's TOML; an empty floor means none.
pub fn legacy_scheme(v: &str) -> bool {
    legacy_with(crate::defaults::text("launcher.legacy_scheme_floor"), v)
}

fn legacy_with(floor: &str, v: &str) -> bool {
    !floor.is_empty() && version_cmp(v, floor) != std::cmp::Ordering::Less
}

/// Compare two COMPONENT versions: like [`version_cmp`], except an old-numbering version counts as older than any version below the
/// floor. The ONE comparison for engine/hook/web versions; plugin versions use [`version_cmp`].
pub fn component_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    component_with(crate::defaults::text("launcher.legacy_scheme_floor"), a, b)
}

fn component_with(floor: &str, a: &str, b: &str) -> std::cmp::Ordering {
    match (legacy_with(floor, a), legacy_with(floor, b)) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => version_cmp(a, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;
    #[test]
    fn legacy_versions_are_older_than_per_component_ones() {
        assert_eq!(component_with("0.300.0", "0.301.1+v301-x.abc12345", "0.2.0"), Less);
        assert_eq!(component_with("0.300.0", "0.2.0", "0.300.1"), Greater);
        assert_eq!(component_with("0.300.0", "0.301.1", "0.300.1"), Greater);
        assert_eq!(component_with("0.300.0", "0.2.0", "0.1.0"), Greater);
        assert_eq!(component_with("", "0.301.1", "0.2.0"), Greater);
    }
    #[test]
    fn version_ordering() {
        assert_eq!(version_cmp("0.10.0", "0.9.0"), Greater);
        assert_eq!(version_cmp("1.0", "1.0.0"), Equal);
        assert_eq!(version_cmp("v0.1.0", "0.2.0"), Less);
        assert_eq!(version_cmp("1.0.0-rc1", "1.0.0"), Equal);
    }
}

