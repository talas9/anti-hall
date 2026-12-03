//! Scoped install verification of the shared libraries, scripted checks and a guard decision.
use super::*;
use std::os::unix::fs::DirBuilderExt;

/// Load the libraries and each scripted check once, then exercise the configured guard handler.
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
    let loaded = host::with_call(settings, || {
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
                return false;
            }
        }
        for name in defaults::shipped("script.engine_only_checks").strings() {
            pool.arm(defaults::num("script.install_load_limit_ms"), None);
            let result = match resolve_own(name, home) {
                Some(own) => ensure_entry(&mut pool, name, &libs, &own, defaults::text("script.entry")).map(|_| ()).map_err(|e| e.why),
                None => Err(defaults::text("script.msg_no_script").to_string()),
            };
            pool.disarm();
            rows.push((name.to_string(), result));
        }
        true
    });
    if loaded {
        let name = defaults::text("script.install_probe_check");
        pool.arm(defaults::num("script.install_load_limit_ms"), None);
        let result = probe(&mut pool, name, &libs, home);
        pool.disarm();
        rows.push((defaults::text("script.install_probe_label").to_string(), result));
    }
    rows
}

/// Only synthetic probe output belongs here. The installed and owner sources are still resolved from their real roots.
struct ProbeHome(PathBuf);

impl Drop for ProbeHome {
    fn drop(&mut self) {
        crate::discard::logged("script_install_probe_home", std::fs::remove_dir_all(&self.0));
    }
}

fn probe(pool: &mut Pool, name: &str, libs: &Fingerprint, home: &str) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "{}{}-{}-{}",
        defaults::text("script.install_probe_home_prefix"),
        std::process::id(),
        crate::health::now_ms(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::DirBuilder::new().mode(0o700).create(&path).map_err(|e| e.to_string())?;
    let scratch = ProbeHome(path);
    let scratch_home = scratch.0.to_string_lossy();
    let env = RequestEnv::from_pairs([(defaults::env_name("home"), scratch_home.as_ref())]);
    let settings = Settings::from_env(&env);
    host::with_call(settings, || {
        let own = resolve_own(name, home).ok_or_else(|| defaults::text("script.msg_no_script").to_string())?;
        let ctx = ensure_entry(pool, name, libs, &own, defaults::text("script.entry")).map_err(|e| e.why)?;
        let mut payload: serde_json::Map<String, Value> = serde_json::from_str(defaults::text("routine.probe_payload")).map_err(|e| e.to_string())?;
        payload.insert("cwd".to_string(), Value::String(home.to_string()));
        let payload = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        ctx.with(|c| {
            let registry: rquickjs::Object = c.globals().get(defaults::text("script.registry_global")).catch(&c).map_err(|e| e.to_string())?;
            let handler: Function = registry.get(name).catch(&c).map_err(|e| e.to_string())?;
            let payload: JsValue = c.json_parse(payload).catch(&c).map_err(|e| e.to_string())?;
            let opts: JsValue = c.json_parse(serde_json::json!({"plugin_root": defaults::root()}).to_string()).catch(&c).map_err(|e| e.to_string())?;
            let api: rquickjs::Object = c.globals().get("ah").catch(&c).map_err(|e| e.to_string())?;
            api.set("request", opts.clone()).catch(&c).map_err(|e| e.to_string())?;
            let value: JsValue = handler.call((payload, opts, defaults::text("routine.probe_event"))).catch(&c).map_err(|e| e.to_string())?;
            let text = c.json_stringify(value).catch(&c).map_err(|e| e.to_string())?.ok_or_else(|| defaults::text("script.msg_install_probe").to_string())?;
            let value: Value = serde_json::from_str(&text.to_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
            let verdict = verdict_of(&value)?;
            match verdict {
                Some(Verdict::Block(_)) => Ok(()),
                Some(Verdict::Exact(exact)) if i32::try_from(defaults::num("routine.probe_block_code")).ok() == Some(exact.code) => Ok(()),
                _ => Err(defaults::text("script.msg_install_probe").to_string()),
            }
        })
    })
}
