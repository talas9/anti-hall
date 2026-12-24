//! The plugin and its configuration: how the defaults loaded (edited copy, last-known-good, pristine), settings the edited files
//! lack, unknown settings, the user's own config and settings files, the pristine copy, the plugin registry and its enablement
//! (disabled, doubled, an older Node build also on, a moved cache), and whether `hooks.json` is the thin form for each host.
//! Reads only; the one repair here (healing missing settings) is applied by [`super::apply`].
use super::{Doc, Fix};
use crate::defaults;
use crate::migrate::Ctx;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn read_json(p: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// The `[key]` table headers of a defaults file.
fn headers(text: &str) -> BTreeSet<String> {
    let re = crate::checks::lit_re(defaults::text("doctor.header_re"));
    text.lines().filter_map(|l| re.captures(l).and_then(|c| c.get(1)).map(|m| m.as_str().trim().to_string())).collect()
}

/// CF-01..07: the configuration.
pub fn config_section(doc: &mut Doc, fixes: &mut Vec<Fix>, ctx: &Ctx) {
    doc.head(defaults::text("doctor_msg.head_config"));
    let Some(root) = defaults::root() else { return };
    let report = defaults::load_report();
    let mut clean = true;
    if let Some(r) = &report {
        for n in &r.notes {
            clean = false;
            let layer = n.layer.code();
            let flat = n.detail.split_whitespace().collect::<Vec<_>>().join(" ");
            let detail = if n.key.is_empty() { flat } else { format!("{flat} ({})", n.key) };
            doc.warnl(defaults::render("doctor_msg.config_fell_back", &[("file", &n.file), ("detail", &detail), ("layer", &layer), ("code", &n.code)]));
        }
        for (file, keys) in &r.missing {
            clean = false;
            doc.warnl(defaults::render("doctor_msg.config_missing_keys", &[("file", file), ("n", &keys.len()), ("keys", &keys.join(", "))]));
        }
        if !r.missing.is_empty() {
            fixes.push(Fix::Heal);
        }
    }
    let pristine = root.join(crate::bootstrap::PRISTINE_DIR);
    let edited = root.join(crate::bootstrap::DEFAULTS_DIR);
    let manifest = defaults::Manifest::load(&root);
    if manifest.as_ref().and_then(|m| m.verified_twin(crate::bootstrap::INDEX_FILE)).is_none() {
        clean = false;
        doc.warnl(defaults::render("doctor_msg.config_no_pristine", &[("dir", &pristine.display())]));
    } else if let Ok(rd) = std::fs::read_dir(&edited) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.ends_with(defaults::text("doctor.toml_ext")) || defaults::list("doctor.pristine_pinned").contains(&name.as_str()) {
                continue;
            }
            let (Ok(mine), Some(theirs)) =
                (std::fs::read_to_string(e.path()), manifest.as_ref().and_then(|m| m.read_fallback(&name)).and_then(|bytes| String::from_utf8(bytes).ok()))
            else {
                continue;
            };
            let extra: Vec<String> = headers(&mine).difference(&headers(&theirs)).cloned().collect();
            if !extra.is_empty() {
                doc.infol(defaults::render("doctor_msg.config_unknown", &[("file", &name), ("keys", &extra.join(", "))]));
            }
        }
    }
    let mut paths = crate::cfgstore::Paths::from_env();
    paths.settings = None; // the settings.json diagnostic below has its own advice
    let (_, errors) = crate::cfgstore::load_layers_cold(&paths);
    clean &= errors.is_empty();
    for e in errors.iter().filter(|e| e.file_error()) {
        doc.warnl(defaults::render("doctor_msg.config_user_broken", &[("path", &paths.user.display()), ("err", &e.to_string().lines().next().unwrap_or(""))]));
    }
    for row in crate::cfgstore::Skipped::from_errors(&errors).rows {
        doc.warnl(crate::cfgstore::skipped_message(&row));
    }
    let settings = Path::new(&ctx.home).join(defaults::text("paths.base_dir")).join(defaults::text("config.settings_file"));
    match std::fs::read_to_string(&settings) {
        Ok(text) => {
            if let Err(e) = serde_json::from_str::<Value>(&text) {
                clean = false;
                doc.warnl(defaults::render("doctor_msg.config_settings_bad", &[("path", &settings.display()), ("err", &e)]));
            }
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            clean = false;
            doc.warnl(defaults::render("doctor_msg.config_settings_bad", &[("path", &settings.display()), ("err", &e)]));
        }
        Err(_) => {}
    }
    advise_attribution(doc, ctx);
    if clean {
        doc.ok(defaults::render("doctor_msg.config_ok", &[("n", &defaults::all().len())]));
    }
}

/// Advise (never edit) when the user's Claude Code settings do not switch off the AI credit line on commits and pull requests.
fn advise_attribution(doc: &mut Doc, ctx: &Ctx) {
    let path = Path::new(&ctx.home).join(defaults::text("doctor.user_settings_rel"));
    let key = defaults::text("doctor.attribution_key");
    let Ok(v) = std::fs::read_to_string(&path).map_err(drop).and_then(|t| serde_json::from_str::<Value>(&t).map_err(drop)) else { return };
    let fields = defaults::list("doctor.attribution_fields");
    let off = match v.get(key) {
        Some(Value::Bool(false)) => true,
        Some(o @ Value::Object(_)) => !fields.is_empty() && fields.iter().all(|f| o.get(*f).and_then(Value::as_str) == Some("")),
        _ => false,
    };
    if !off {
        let form = format!("\"{key}\": {{{}}}", fields.iter().map(|f| format!("\"{f}\": \"\"")).collect::<Vec<_>>().join(", "));
        doc.infol(defaults::render("doctor_msg.attribution_advice", &[("path", &path.display()), ("key", &key), ("form", &form)]));
    }
}

/// The merged `enabledPlugins` of the settings scopes (later scopes override earlier ones), noting files that do not parse.
fn enabled_plugins(doc: &mut Doc, ctx: &Ctx) -> BTreeMap<String, (bool, String)> {
    let mut out = BTreeMap::new();
    for scope in defaults::raw("doctor.settings_scopes").as_array().unwrap_or_default() {
        let base = if scope.get("home").and_then(defaults::V::as_bool).unwrap_or(false) { &ctx.home } else { &ctx.cwd };
        let file = Path::new(base).join(scope.str_field("file"));
        match std::fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(v) => {
                    for (k, on) in v.get("enabledPlugins").and_then(Value::as_object).into_iter().flatten() {
                        if let Some(b) = on.as_bool() {
                            out.insert(k.clone(), (b, file.display().to_string()));
                        }
                    }
                }
                Err(e) => doc.warnl(defaults::render("doctor_msg.plugin_json_bad", &[("file", &file.display()), ("err", &e)])),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => doc.warnl(defaults::render("doctor_msg.plugin_json_bad", &[("file", &file.display()), ("err", &e)])),
        }
    }
    out
}

/// The commands of a `hooks.json`, per event.
fn commands(v: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (event, groups) in v.get("hooks").and_then(Value::as_object).into_iter().flatten() {
        for g in groups.as_array().into_iter().flatten() {
            for h in g.get("hooks").and_then(Value::as_array).into_iter().flatten() {
                if let Some(c) = h.get("command").and_then(Value::as_str) {
                    out.entry(event.clone()).or_default().insert(c.to_string());
                }
            }
        }
    }
    out
}

/// How a `hooks.json` differs from the thin form of `host`: the number of differing events and the first example.
pub fn thin_diff(actual: &Value, host: &str) -> (usize, String) {
    let expected = serde_json::from_str::<Value>(&crate::hooksgen::hooks_json(host)).map(|v| commands(&v)).unwrap_or_default();
    let got = commands(actual);
    let mut n = 0;
    let mut first = String::new();
    for event in expected.keys().chain(got.keys()).collect::<BTreeSet<_>>() {
        if expected.get(event) != got.get(event) {
            n += 1;
            if first.is_empty() {
                let shown = got.get(event).and_then(|c| c.iter().next().cloned()).unwrap_or_else(|| defaults::text("doctor_msg.no_entry").to_string());
                first = format!("{event}: {shown}");
            }
        }
    }
    (n, first)
}

/// HK-01..03: the wrapper is there and each host's hooks file is the thin form.
pub fn thin_section(doc: &mut Doc, root: &Path) {
    doc.head(defaults::text("doctor_msg.head_thin"));
    let wrapper = root.join(defaults::text("doctor.wrapper_file"));
    if !wrapper.is_file() {
        doc.bad(defaults::render("doctor_msg.wrapper_missing", &[("file", &wrapper.display())]));
    }
    for entry in defaults::raw("doctor.hooks_files").as_array().unwrap_or_default() {
        let (host, rel) = (entry.str_field("host"), entry.str_field("file"));
        let file = root.join(rel);
        if !file.exists() {
            if host == defaults::text("dispatch.default_host") {
                doc.bad(defaults::render("doctor_msg.thin_missing", &[("file", &file.display())]));
            }
            continue;
        }
        match read_json(&file) {
            Err(e) => doc.bad(defaults::render("doctor_msg.hooks_invalid", &[("error", &e)])),
            Ok(v) => match thin_diff(&v, host) {
                (0, _) => doc.ok(defaults::render("doctor_msg.thin_ok", &[("file", &rel)])),
                (n, first) => doc.bad(defaults::render("doctor_msg.thin_not", &[("file", &rel), ("n", &n), ("first", &first), ("host", &host)])),
            },
        }
    }
}

/// PL-10: an enabled plugin under another registry key whose manifest names it `anti-hall`. Claude Code 2.1.296 skips the hooks
/// of a plugin when another enabled plugin shares its name, so such a clash silently silences anti-hall (or the other plugin).
/// Keys that carry the anti-hall prefix are PL-04's business and are not repeated here.
fn name_clash(doc: &mut Doc, plugins: &Value, enabled: &BTreeMap<String, (bool, String)>, prefix: &str) {
    let name = defaults::text("doctor.plugin_name");
    let manifest = defaults::text("doctor.plugin_manifest_file");
    for (key, entries) in plugins.as_object().into_iter().flatten().filter(|(k, _)| !k.starts_with(prefix)) {
        if !enabled.get(key).is_some_and(|e| e.0) {
            continue;
        }
        for e in entries.as_array().into_iter().flatten() {
            let path = e.get("installPath").and_then(Value::as_str).unwrap_or("");
            if path.is_empty() {
                continue;
            }
            if read_json(&Path::new(path).join(manifest)).ok().and_then(|m| m.get("name").and_then(Value::as_str).map(str::to_string)).as_deref() == Some(name)
            {
                doc.warnl(defaults::render("doctor_msg.plugin_name_clash", &[("key", key), ("name", &name), ("path", &path)]));
                break;
            }
        }
    }
}

/// PL-02..09: the plugin registry and its enablement.
pub fn registry_section(doc: &mut Doc, ctx: &Ctx, root: Option<&Path>, version: &str) {
    doc.head(defaults::text("doctor_msg.head_plugin"));
    let enabled = enabled_plugins(doc, ctx);
    let reg_file = Path::new(&ctx.home).join(defaults::text("doctor.registry_file"));
    let registry = match read_json(&reg_file) {
        Ok(v) => Some(v),
        Err(_) if !reg_file.exists() => None,
        Err(e) => {
            doc.warnl(defaults::render("doctor_msg.plugin_json_bad", &[("file", &reg_file.display()), ("err", &e)]));
            return;
        }
    };
    let Some(registry) = registry else {
        doc.infol(defaults::render("doctor_msg.plugin_no_registry", &[("file", &reg_file.display())]));
        return;
    };
    let prefix = defaults::text("doctor.plugin_prefix");
    let plugins = registry.get("plugins").unwrap_or(&registry);
    let mut installs: Vec<(String, PathBuf, String)> = Vec::new();
    for (key, entries) in plugins.as_object().into_iter().flatten().filter(|(k, _)| k.starts_with(prefix)) {
        for e in entries.as_array().into_iter().flatten() {
            let path = e.get("installPath").and_then(Value::as_str).unwrap_or("");
            installs.push((key.clone(), PathBuf::from(path), e.get("version").and_then(Value::as_str).unwrap_or("").to_string()));
        }
    }
    // two records of one key at one path (two scopes) are one install: each line about it is printed once
    installs.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    name_clash(doc, plugins, &enabled, prefix);
    let file = reg_file.display().to_string();
    if installs.is_empty() {
        doc.warnl(defaults::render("doctor_msg.plugin_not_registered", &[("file", &file)]));
        return;
    }
    let here = root.and_then(|r| r.canonicalize().ok());
    let is_here = |p: &Path| here.as_deref().is_some_and(|h| p.canonicalize().ok().is_some_and(|c| h.starts_with(&c)));
    let on: Vec<&(String, PathBuf, String)> = installs.iter().filter(|i| enabled.get(&i.0).is_some_and(|e| e.0)).collect();
    for (key, path, _) in &installs {
        let off = enabled.get(key).is_some_and(|e| !e.0);
        if !path.exists() && !off {
            doc.bad(defaults::render("doctor_msg.plugin_moved", &[("key", key), ("path", &path.display())]));
        }
    }
    let mut problem = false;
    // one plugin key may hold several install records (one per scope): the host runs its hooks once per enabled key, not per record
    let keys: BTreeSet<&str> = on.iter().map(|i| i.0.as_str()).collect();
    if keys.len() > 1 {
        problem = true;
        let named: Vec<&str> = keys.iter().copied().collect();
        doc.bad(defaults::render("doctor_msg.plugin_double", &[("n", &keys.len()), ("keys", &named.join(", "))]));
        for (key, path, ver) in &on {
            if is_here(path) {
                continue;
            }
            let file = path.join(defaults::text("doctor.claude_hooks_file"));
            if let Ok(v) = read_json(&file)
                && thin_diff(&v, defaults::text("dispatch.default_host")).0 > 0
            {
                doc.bad(defaults::render("doctor_msg.plugin_old_node", &[("key", key), ("version", ver)]));
            }
        }
    }
    let ours = installs.iter().find(|i| is_here(&i.1)).or(if installs.len() == 1 { installs.first() } else { None });
    if let Some((key, _, reg_ver)) = ours {
        if let Some((false, f)) = enabled.get(key) {
            problem = true;
            doc.bad(defaults::render("doctor_msg.plugin_disabled", &[("key", key), ("file", f)]));
        }
        if !reg_ver.is_empty() && !version.is_empty() && crate::version_cmp(version, reg_ver) == std::cmp::Ordering::Less {
            doc.warnl(defaults::render("doctor_msg.plugin_reload", &[("registered", reg_ver), ("running", &version)]));
        } else if !reg_ver.is_empty() && !version.is_empty() && crate::version_cmp(version, reg_ver) == std::cmp::Ordering::Greater {
            doc.warnl(defaults::render("doctor_msg.plugin_registry_behind", &[("registered", reg_ver), ("running", &version)]));
        } else if !problem && enabled.get(key).is_some_and(|e| e.0) {
            doc.ok(defaults::render("doctor_msg.plugin_ok", &[("key", key), ("version", reg_ver)]));
        }
    } else if on.is_empty() && installs.iter().all(|i| enabled.get(&i.0).is_some_and(|e| !e.0)) {
        let (key, _, _) = &installs[0];
        doc.bad(defaults::render("doctor_msg.plugin_disabled", &[("key", key), ("file", &enabled.get(key).map(|e| e.1.clone()).unwrap_or_default())]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generated_hooks_file_is_thin_and_a_legacy_one_is_not() {
        crate::defaults::init().unwrap();
        let thin: Value = serde_json::from_str(&crate::hooksgen::hooks_json("claude")).unwrap();
        assert_eq!(thin_diff(&thin, "claude").0, 0);
        let mut legacy = thin.clone();
        legacy["hooks"]["PreToolUse"] = serde_json::json!([{"hooks":[{"type":"command","command":"node /x/hooks/git-guard.js"}]}]);
        let (n, first) = thin_diff(&legacy, "claude");
        assert!(n == 1 && first.contains("PreToolUse") && first.contains("git-guard.js"), "{n} {first}");
        assert!(thin_diff(&serde_json::json!({}), "claude").0 >= 1);
    }

    fn fixture(tag: &str, reg: &str, settings: &str, manifests: &[(&str, &str)]) -> (Doc, std::path::PathBuf) {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-plugin-clash-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: a test scratch directory
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        for (dir, name) in manifests {
            std::fs::create_dir_all(home.join(dir).join(".claude-plugin")).unwrap();
            std::fs::write(home.join(dir).join(".claude-plugin/plugin.json"), format!("{{\"name\":\"{name}\"}}")).unwrap();
        }
        let reg = reg.replace("{H}", &home.display().to_string());
        std::fs::write(home.join(".claude/plugins/installed_plugins.json"), reg).unwrap();
        std::fs::write(home.join(".claude/settings.json"), settings).unwrap();
        let ctx = Ctx::new(home.display().to_string(), home.display().to_string(), Default::default(), true, None, None);
        let mut doc = Doc::default();
        registry_section(&mut doc, &ctx, None, "1.0.0");
        (doc, home)
    }

    const REG: &str = r#"{"plugins":{"anti-hall@anti-hall":[{"installPath":"{H}/a","version":"1.0.0"}],"other@mkt":[{"installPath":"{H}/o","version":"1"}]}}"#;

    #[test]
    fn an_enabled_plugin_whose_manifest_name_is_anti_hall_is_a_name_clash() {
        let on = r#"{"enabledPlugins":{"anti-hall@anti-hall":true,"other@mkt":true}}"#;
        let (doc, home) = fixture("on", REG, on, &[("a", "anti-hall"), ("o", "anti-hall")]);
        let body = doc.body();
        assert!(body.contains("other@mkt") && body.contains("shares the plugin name"), "{body}");
        crate::discard::harmless(std::fs::remove_dir_all(home)); // keep: a test scratch directory
    }

    #[test]
    fn a_disabled_or_differently_named_plugin_is_no_name_clash() {
        let off = r#"{"enabledPlugins":{"anti-hall@anti-hall":true,"other@mkt":false}}"#;
        let (doc, home) = fixture("off", REG, off, &[("a", "anti-hall"), ("o", "anti-hall")]);
        assert!(!doc.body().contains("shares the plugin name"), "{}", doc.body());
        crate::discard::harmless(std::fs::remove_dir_all(home)); // keep: a test scratch directory
        let on = r#"{"enabledPlugins":{"anti-hall@anti-hall":true,"other@mkt":true}}"#;
        let (doc, home) = fixture("diff", REG, on, &[("a", "anti-hall"), ("o", "other")]);
        assert!(!doc.body().contains("shares the plugin name"), "{}", doc.body());
        crate::discard::harmless(std::fs::remove_dir_all(home)); // keep: a test scratch directory
    }

    #[test]
    fn headers_are_read_from_a_defaults_file() {
        crate::defaults::init().unwrap();
        let h = headers("# c\n[a.b]\ndoc = \"x\"\n[c]\n");
        assert_eq!(h.into_iter().collect::<Vec<_>>(), vec!["a.b", "c"]);
    }
}
