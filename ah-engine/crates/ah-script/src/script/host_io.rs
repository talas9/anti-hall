//! More generic primitives of the host API (D88): time, process id, directory and file facts, a hash, the scoped file
//! operations of [`super::host::scoped`] with an explicit root, and the settings chain with a caller's fallback. Like the rest
//! of `ahHost` they hold no rule, text, threshold or decision: a script decides, these only do the IO it asks for.
//!
//! | raw function | what it does |
//! |---|---|
//! | `home()` | the request's home directory |
//! | `pid()` | the engine's process id |
//! | `kind(path)` | `"file"`, `"dir"`, `"link"` (not followed) or `null` |
//! | `mtimeMs(path)` | the modification time with its fraction, or `null` |
//! | `listDir(path)` | the names in a directory sorted by bytes (as `fs.readdirSync`), or `null` |
//! | `fileOp(root, rel, text, op)` | `op` `write`, `after_reply`, `append`, `mkdir`, `remove`, `rename`, `create` (only when absent), `touch`: see [`super::host::scoped`] |
//! | `settingGet(key, dfltJson, pluginRoot)` | `get(section, key, dflt)` of the settings chain: `[status, valueJson]`, status 0 = a value, 1 = nothing, 2 = undecidable (no plugin root, not even the engine's own) |
use super::host::{Op, err, scoped, with_settings};
use crate::checks::guardkit::settings;
use crate::defaults;
use crate::script::host::bind;
use rquickjs::Object;
use serde_json::Value;

fn op_of(s: &str) -> rquickjs::Result<Op> {
    Ok(match s {
        "write" => Op::Write,
        "after_reply" => Op::WriteAfterReply,
        "append" => Op::Append,
        "rename" => Op::Rename,
        "mkdir" => Op::Mkdir,
        "remove" => Op::Remove,
        "create" => Op::Create,
        "touch" => Op::Touch,
        _ => return Err(err("fileOp", defaults::render("script.msg_unknown_op", &[("op", &s)]))),
    })
}

/// Install the functions on `h`.
pub fn install<'a>(c: &rquickjs::Ctx<'a>, h: &Object<'a>) -> rquickjs::Result<()> {
    bind(c, h, "pluginRoot", || -> rquickjs::Result<String> { with_settings(|st| crate::install::running_root(&st.env)) })?;
    bind(c, h, "pluginInstall", |root: String| -> rquickjs::Result<String> {
        with_settings(|st| {
            let root = if root.is_empty() { crate::install::running_root(&st.env) } else { root };
            crate::install::owning(&st.home, &root)
                .map(|o| {
                    serde_json::json!({
                        "key": o.key, "cache": o.cache, "registry": o.registry, "marketplace": o.marketplace
                    })
                    .to_string()
                })
                .unwrap_or_else(|| "null".into())
        })
    })?;
    bind(c, h, "home", || -> rquickjs::Result<String> { with_settings(|st| st.home.clone()) })?;
    bind(c, h, "pid", || f64::from(std::process::id()))?;
    bind(c, h, "kind", |p: String| -> Option<&'static str> {
        let m = std::fs::symlink_metadata(p).ok()?;
        Some(if m.file_type().is_symlink() {
            "link"
        } else if m.is_dir() {
            "dir"
        } else {
            "file"
        })
    })?;
    bind(c, h, "mtimeMs", |p: String| crate::checks::agent_scan::mtime_ms(std::path::Path::new(&p)))?;
    bind(c, h, "listDir", |p: String| -> Option<Vec<String>> {
        let dir = crate::fsgate::read_dir(std::path::Path::new(&p)).ok()?;
        let mut names: Vec<String> = dir.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        Some(names)
    })?;
    bind(c, h, "fileOp", |root: String, rel: String, text: String, op: String| -> rquickjs::Result<bool> { scoped(&root, &rel, &text, op_of(&op)?) })?;
    bind(c, h, "settingGet", |key: String, dflt: String, root: String| -> rquickjs::Result<String> {
        let e = defaults::get(&key).ok_or_else(|| err("settingGet", defaults::render("script.msg_unknown_key", &[("key", &key)])))?;
        let dflt: Option<Value> = if dflt.is_empty() { None } else { serde_json::from_str(&dflt).ok() };
        // a request without a plugin root asks the root of the plugin this engine runs (the one the node hook would be loaded from)
        let root = if root.is_empty() { defaults::root().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default() } else { root };
        with_settings(|st| match settings::get_setting(st, &e.value, dflt, &root) {
            Ok(Some(v)) => format!("[0,{v}]"),
            Ok(None) => "[1,null]".to_string(),
            Err(settings::Undecidable) => "[2,null]".to_string(),
        })
    })?;
    Ok(())
}
