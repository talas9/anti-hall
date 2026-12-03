//! Read-only install verification of the shared libraries and every configured scripted check.
use super::*;

/// Load the libraries and each scripted check once, without calling a handler or making external probes.
/// A failed load carries the interpreter's actual error and the name of the affected entry.
pub fn install_check(home: &str) -> Vec<(String, Result<(), String>)> {
    let mut rows = Vec::new();
    let libraries = defaults::text("script.install_lib_label").to_string();
    let Some(mut pool) = Pool::new() else {
        rows.push((libraries, Err(defaults::text("script.msg_install_runtime").to_string())));
        return rows;
    };
    let libs = lib_fingerprint_read_only(&dirs(home), defaults::text("script.ext"));
    let env = RequestEnv::from_pairs([(defaults::env_name("home"), home)]);
    let settings = Settings::from_env(&env);
    host::with_call(settings, || {
        let shipped = shipped_logic_dir()
            .map(|dir| {
                release_lib_files()
                    .into_iter()
                    .filter_map(|name| file_id(&dir.join(defaults::shipped("script.lib_dir").as_str().unwrap_or_default()).join(name)))
                    .collect()
            })
            .unwrap_or_default();
        pool.arm(defaults::num("script.install_load_limit_ms"), None);
        let shipped_result = load_libs(&pool, &shipped).map(|_| ());
        pool.disarm();
        rows.push((defaults::text("script.install_shipped_lib_label").to_string(), shipped_result));
        pool.arm(defaults::num("script.install_load_limit_ms"), None);
        let loaded = load_libs(&pool, &libs);
        pool.disarm();
        match loaded {
            Ok(ctx) => {
                pool.ctx = Some((libs.clone(), ctx));
                rows.push((libraries, Ok(())));
            }
            Err(error) => {
                rows.push((libraries, Err(error)));
                return;
            }
        }
        for name in defaults::shipped("script.engine_only_checks").strings() {
            pool.arm(defaults::num("script.install_load_limit_ms"), None);
            let result = match resolve_own(name, home) {
                Some(own) => ensure_entry(&mut pool, name, &libs, &own, defaults::text("script.entry")).map(|_| ()),
                None => Err(defaults::text("script.msg_no_script").to_string()),
            };
            pool.disarm();
            rows.push((name.to_string(), result));
        }
    });
    rows
}
