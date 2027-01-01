//! `ah-engine install-codex [--global] [--dry-run] [--root <plugin dir>]`: the Codex port installer, ported from
//! `codex/install-codex.js`.
//!
//! It merges the current dispatch table's generated hook registration (one thin client call per event, with the
//! plugin directory filled in) into `<.codex>/hooks.json`: anti-hall's own hooks are replaced, while other hooks and their
//! group metadata stay in place; and it makes sure `<.codex>/config.toml` enables the hooks feature. A file that changes is first copied to
//! `<file>.bak-<time>`; nothing is deleted. `--dry-run` writes nothing. Running it twice changes nothing the second time.
//! Engine-only: no Node script is started (v1.0 lane L16); the Node installer stays only as the witness of the parity test.
use super::{out, t, warn};
use crate::checks::guardkit::text::js_trim;
use crate::checks::jsport::date::{now_ms, to_iso};
use crate::checks::jsport::json::{self, J};
use crate::clidata::Parsed;
use crate::defaults;
use crate::jev::settings::Env;
use crate::setup::jsfmt::pretty;
use regex::Regex;
use std::path::{Path, PathBuf};

fn rx(key: &str) -> Result<Regex, String> {
    Regex::new(defaults::text(key)).map_err(|e| format!("{key}: {e}"))
}

/// An anti-hall hook command (backslashes read as slashes) names its hooks directory or thin client.
fn is_anti_hall_hook(re: &Regex, h: &J) -> bool {
    matches!(h.get("command"), Some(J::Str(c)) if re.is_match(&c.replace('\\', "/")))
}

fn keys(v: &J) -> Vec<String> {
    match v {
        J::Obj(o) => o.iter().map(|(k, _)| k.clone()).collect(),
        _ => Vec::new(),
    }
}

/// The existing registration with anti-hall's hooks replaced by the current ones; foreign hooks and group metadata stay in place.
fn merge_hooks(re: &Regex, existing: &J, ours: &J) -> J {
    let old = match existing.get("hooks") {
        Some(h @ J::Obj(_)) => h.clone(),
        _ => J::Obj(Vec::new()),
    };
    let mut events = keys(&old);
    for k in keys(ours) {
        if !events.contains(&k) {
            events.push(k);
        }
    }
    let merged: Vec<(String, J)> = events
        .into_iter()
        .map(|event| {
            let mut groups: Vec<J> = match old.get(&event) {
                Some(J::Arr(a)) => a
                    .iter()
                    .filter_map(|g| {
                        let Some(J::Arr(hooks)) = g.get("hooks") else { return Some(g.clone()) };
                        let kept: Vec<J> = hooks.iter().filter(|h| !is_anti_hall_hook(re, h)).cloned().collect();
                        if !hooks.is_empty() && kept.is_empty() {
                            return None;
                        }
                        let mut group = g.clone();
                        group.set("hooks", J::Arr(kept));
                        Some(group)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(J::Arr(add)) = ours.get(&event) {
                groups.extend(add.iter().cloned());
            }
            (event, J::Arr(groups))
        })
        .collect();
    let mut result = existing.clone();
    if !matches!(result, J::Obj(_)) {
        result = J::Obj(Vec::new());
    }
    result.set("hooks", J::Obj(merged));
    result
}

/// The config text with `hooks = true` under `[features]`, added only when the table has no `hooks` setting yet.
fn ensure_hooks_feature(toml: &str) -> Result<String, String> {
    if rx("codex_install.features_with_hooks_re")?.is_match(toml) {
        return Ok(toml.to_string());
    }
    if toml.contains(t("codex_install.features_heading")) {
        return Ok(toml.replacen(t("codex_install.features_nl"), t("codex_install.features_nl_hooks"), 1));
    }
    let prefix =
        if js_trim(toml).is_empty() { String::new() } else { rx("codex_install.trailing_ws_re")?.replace(toml, t("codex_install.separator")).into_owned() };
    Ok(format!("{prefix}{}", t("codex_install.features_new")))
}

/// Write `content` to `file` when it differs (a copy of the old file first); `true` when it differs.
pub fn write_changed(file: &Path, content: &str, dry_run: bool) -> Result<bool, String> {
    let old = match std::fs::read(file) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(write_err(file, &e)),
    };
    if old.as_deref() == Some(content.as_bytes()) {
        return Ok(false);
    }
    if !dry_run {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| write_err(file, &e))?;
        }
        let mode = std::fs::metadata(file).ok().map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()));
        if let Some(old) = old {
            let stamp = to_iso(now_ms()).unwrap_or_default().replace([':', '.'], "-");
            let name = defaults::render("codex_install.backup_fmt", &[("file", &file.display()), ("stamp", &stamp)]);
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            if let Some(mode) = mode {
                std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
            }
            let mut backup = options.open(name).map_err(|e| write_err(file, &e))?;
            std::io::Write::write_all(&mut backup, &old).and_then(|_| backup.sync_all()).map_err(|e| write_err(file, &e))?;
        }
        crate::atomic::write_styled(file, content, crate::atomic::Style { mode, ..Default::default() }).map_err(|e| write_err(file, &e))?;
    }
    Ok(true)
}

fn write_err(path: &Path, e: &dyn std::fmt::Display) -> String {
    defaults::render("codex_install.err_write", &[("path", &path.display()), ("error", &e)])
}

fn state(changed: bool) -> &'static str {
    if changed { t("codex_install.changed") } else { t("codex_install.unchanged") }
}

/// `install-codex [--global] [--dry-run] [--uninstall] [--root <plugin dir>]`.
pub fn run(p: &Parsed) -> i32 {
    match go(p) {
        Ok(()) => 0,
        Err(e) => {
            warn(&e);
            1
        }
    }
}

fn go(p: &Parsed) -> Result<(), String> {
    let env = Env::process();
    let (root, rest) = crate::setup::take_root(&p.rest, &env);
    let root: PathBuf = root.map(PathBuf::from).or_else(|| crate::bootstrap::locate_root(None)).ok_or_else(|| t("codex_install.err_no_root").to_string())?;
    let global = rest.iter().any(|a| a == "--global");
    let dry_run = rest.iter().any(|a| a == "--dry-run");
    let target = if global {
        let home = crate::setup::home_dir(&env).ok_or_else(|| t("codex_install.err_home").to_string())?;
        home.join(t("codex_install.dir"))
    } else {
        std::env::current_dir().map_err(|e| e.to_string())?.join(t("codex_install.dir"))
    };
    let (hooks_path, config_path) = (target.join(t("codex_install.hooks_file")), target.join(t("codex_install.config_file")));
    if rest.iter().any(|a| a == "--uninstall") {
        return uninstall(&root, &target, &config_path, dry_run);
    }

    let thin = root.join(t("codex_install.thin_hooks_rel"));
    let src = crate::hooksgen::hooks_json(t("hooks_form.host_codex"));
    let plugin_dir = root.to_string_lossy().replace('\\', "/");
    let parsed = json::parse(&src, defaults::num("update.json_max_depth") as usize)
        .map_err(|e| defaults::render("codex_install.err_hooks", &[("path", &thin.display()), ("error", &format!("{e:?}"))]))?;
    let mut ours = match parsed.get("hooks") {
        Some(h @ J::Obj(_)) => h.clone(),
        _ => return Err(defaults::render("codex_install.err_hooks", &[("path", &thin.display()), ("error", &t("update_msg.remote_json_bad"))])),
    };
    if let J::Obj(events) = &mut ours {
        for (_, groups) in events {
            if let J::Arr(groups) = groups {
                for group in groups {
                    if let Some(J::Arr(mut hooks)) = group.get("hooks").cloned() {
                        for hook in &mut hooks {
                            if let Some(J::Str(command)) = hook.get("command") {
                                let command = command.replace(t("codex_install.root_token"), &plugin_dir);
                                hook.set("command", J::Str(command));
                            }
                        }
                        group.set("hooks", J::Arr(hooks));
                    }
                }
            }
        }
    }

    let existing = match std::fs::read_to_string(&hooks_path) {
        Ok(text) => json::parse(&text, defaults::num("update.json_max_depth") as usize)
            .map_err(|e| defaults::render("codex_install.err_hooks", &[("path", &hooks_path.display()), ("error", &format!("{e:?}"))]))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => J::Obj(Vec::new()),
        Err(e) => return Err(write_err(&hooks_path, &e)),
    };
    let valid = matches!(&existing, J::Obj(_))
        && match existing.get("hooks") {
            None => true,
            Some(J::Obj(events)) => events.iter().all(|(_, groups)| matches!(groups, J::Arr(_))),
            _ => false,
        };
    if !valid {
        return Err(defaults::render("codex_install.err_hooks", &[("path", &hooks_path.display()), ("error", &t("update_msg.remote_json_bad"))]));
    }
    let merged = merge_hooks(&rx("codex_install.hook_group_re")?, &existing, &ours);

    let old_toml = match std::fs::read(&config_path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(write_err(&config_path, &e)),
    };
    let with_hooks = ensure_hooks_feature(&old_toml)?;
    // the catalogue is Codex's own, in its home; a project install reads it there too
    let codex_home = crate::setup::home_dir(&env).map_or_else(|| target.clone(), |h| h.join(t("codex_install.dir")));
    let (agent_count, agent_files_changed, with_agents) = install_agents(&root, &target, &codex_home, &config_path, &with_hooks, dry_run)?;
    // Everything that can fail on its content (hooks JSON, config markers, duplicate tables) has been checked by now: write last.
    let hooks_changed = write_changed(&hooks_path, &format!("{}\n", pretty(&merged)), dry_run)?;
    let config_changed = write_changed(&config_path, &with_agents, dry_run)?;
    // the install record (#1272): only the owner's `--global` form records the host's live hook root (which this call just rewrote) and
    // pins its manifest; a project-scope install never touches it. Never the `--root` this call named.
    let mut root_line = None;
    if global && !dry_run {
        match super::routine::record_live_root_for_owner() {
            Ok(line) => root_line = line,
            Err(e) => warn(&defaults::render("routine.msg_record_failed", &[("why", &e)])),
        }
    }

    let scope = t(if global { "codex_install.scope_global" } else { "codex_install.scope_project" });
    let status = t(if dry_run { "codex_install.status_dry" } else { "codex_install.status_done" });
    let mut text = defaults::render("codex_install.heading", &[("scope", &scope), ("status", &status)]);
    text.push_str(&defaults::render("codex_install.line_hooks", &[("path", &hooks_path.display()), ("state", &state(hooks_changed))]));
    text.push_str(&defaults::render("codex_install.line_config", &[("path", &config_path.display()), ("state", &state(config_changed))]));
    if agent_count > 0 {
        let dir = target.join(t("codex_install.agents_dir"));
        text.push_str(&defaults::render(
            "codex_install.line_agents",
            &[("dir", &dir.display()), ("count", &agent_count), ("state", &state(agent_files_changed))],
        ));
    }
    for n in defaults::list("codex_install.notes") {
        text.push_str(n);
    }
    if let Some(line) = root_line {
        text.push_str(&line);
        text.push('\n');
    }
    out(&text)?;
    Ok(())
}

/// The model of `category` (`codex_install.model_categories`) in the catalogue Codex keeps in `codex_dir`: the visible model whose
/// description matches one of the category's patterns, the lowest priority number first. None when there is no catalogue or no match:
/// the agent then runs on the CLI's own default, and no slug is ever guessed.
fn catalogue_model(codex_dir: &Path, category: &str) -> Option<String> {
    let text = std::fs::read_to_string(codex_dir.join(t("codex_install.model_catalogue"))).ok()?;
    let doc: serde_json::Value = serde_json::from_str(&text).ok()?;
    let patterns: Vec<Regex> =
        defaults::raw("codex_install.model_categories").get(category)?.strings().iter().filter_map(|p| Regex::new(&format!("(?i){p}")).ok()).collect();
    let field = |m: &serde_json::Value, k: &str| m.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let mut found: Vec<(i64, String)> = doc
        .get("models")?
        .as_array()?
        .iter()
        .filter(|m| field(m, "visibility") == t("codex_install.model_visible") && !field(m, "slug").is_empty())
        .filter(|m| patterns.iter().any(|p| p.is_match(&field(m, "description"))))
        .map(|m| (m.get("priority").and_then(|v| v.as_i64()).unwrap_or(i64::MAX), field(m, "slug")))
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, slug)| slug)
}

/// The text of an agent file with the model of its category set (`codex_install.agent_models`, by agent name), right after its reasoning
/// effort line. An agent without a category, or a category this machine cannot resolve, keeps the shipped text.
fn with_model(a: &Agent, codex_dir: &Path) -> String {
    let Some(category) = defaults::raw("codex_install.agent_models").get(&a.key).and_then(|v| v.as_str()) else { return a.text.clone() };
    let Some(slug) = catalogue_model(codex_dir, category) else { return a.text.clone() };
    let anchor = t("codex_install.model_anchor");
    let Some(at) = a.text.find(anchor) else { return a.text.clone() };
    let (head, tail) = a.text.split_at(at);
    format!("{head}model = {}\n{tail}", quoted(&slug))
}

/// One shipped agent, ready to install: the key Codex registers it under (its own `name`, e.g. `AH-critic`: Codex 0.171
/// lists a capitalised role as is), the file text (copied, with the model of its category added: `with_model`) and its description.
struct Agent {
    key: String,
    file_name: String,
    text: String,
    description: String,
}

/// The shipped `ah-*.toml` agent files under `<root>/codex/agents`, sorted by name; none when the directory is missing.
fn load_agents(root: &Path) -> Result<Vec<Agent>, String> {
    let dir = root.join(t("codex_install.agents_src_rel"));
    let file_re = rx("codex_install.agent_file_re")?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(agents_err(&dir, &e)),
    };
    let mut names: Vec<String> = entries.filter_map(|e| e.ok()).filter_map(|e| e.file_name().into_string().ok()).filter(|n| file_re.is_match(n)).collect();
    names.sort();
    let mut agents = Vec::new();
    for file_name in names {
        let path = dir.join(&file_name);
        let src = std::fs::read_to_string(&path).map_err(|e| agents_err(&path, &e))?;
        let doc: toml::Table = toml::from_str(&src).map_err(|e| agents_err(&path, &e))?;
        let field = |k: &str| doc.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let key = field("name");
        if key.is_empty() {
            return Err(agents_err(&path, &"no name"));
        }
        agents.push(Agent { key, file_name, text: src, description: field("description") });
    }
    Ok(agents)
}

fn agents_err(path: &Path, e: &dyn std::fmt::Display) -> String {
    defaults::render("codex_install.err_agents", &[("path", &path.display()), ("error", &e)])
}

/// A TOML bare key when `key` is one, else a quoted key.
fn key_form(key: &str) -> String {
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') { key.to_string() } else { quoted(key) }
}

/// A TOML basic string (the JSON string escapes are valid TOML ones).
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// The managed registration region: begin line, one block per agent, end line (`\n` line ends; `set_region` adapts them).
fn region(agents: &[Agent]) -> String {
    let mut out = format!("{}\n", t("codex_install.agents_begin"));
    for a in agents {
        let config_file = format!("{}/{}", t("codex_install.agents_dir"), a.file_name);
        out.push_str(&defaults::render(
            "codex_install.agent_block_fmt",
            &[("key", &key_form(&a.key)), ("description", &quoted(&a.description)), ("config_file", &quoted(&config_file))],
        ));
    }
    out.push_str(t("codex_install.agents_end"));
    out.push('\n');
    out
}

/// Byte range of the managed region (begin line through end line, with its line end); `None` when there is no marker at all.
/// Anything else (a lone marker, a repeated one, the end before the begin) is an error: guessing a pairing could wipe the
/// user's own text between two markers.
fn find_region(toml: &str) -> Result<Option<(usize, usize)>, String> {
    let (begin, end) = (t("codex_install.agents_begin"), t("codex_install.agents_end"));
    let (mut begins, mut ends) = (Vec::new(), Vec::new());
    let mut pos = 0;
    for line in toml.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if bare == begin {
            begins.push(pos);
        } else if bare == end {
            ends.push(pos + line.len());
        }
        pos += line.len();
    }
    match (begins.as_slice(), ends.as_slice()) {
        ([], []) => Ok(None),
        ([b], [e]) if b < e => Ok(Some((*b, *e))),
        _ => Err(defaults::render("codex_install.err_region_broken", &[("begin", &begins.len()), ("end", &ends.len())])),
    }
}

/// The config text with the managed region replaced by `new` (or removed when `None`); the rest stays byte for byte.
/// The region is written with the file's own line ending. A region that is not there yet is appended after one blank
/// line; when the file did not end in a newline the region's last line has none either, so removing it (blank line and
/// all) gives the original bytes back.
fn set_region(toml: &str, new: Option<&str>) -> Result<String, String> {
    let eol = if toml.contains("\r\n") { "\r\n" } else { "\n" };
    let body = |ends_with_eol: bool| -> Option<String> {
        let b = new?.replace('\n', eol);
        Some(if ends_with_eol { b } else { b.strip_suffix(eol).unwrap_or(&b).to_string() })
    };
    // the offsets come from find_region, so they are char boundaries inside `toml`; `get` keeps a bad one from panicking
    let (before, after) = (|n: usize| toml.get(..n).unwrap_or_default(), |n: usize| toml.get(n..).unwrap_or_default());
    Ok(match (find_region(toml)?, new) {
        (Some((s, e)), Some(_)) => format!("{}{}{}", before(s), body(before(e).ends_with('\n')).unwrap_or_default(), after(e)),
        (Some((s, e)), None) => {
            let strip = if before(e).ends_with('\n') { eol.to_string() } else { format!("{eol}{eol}") };
            let head = before(s);
            format!("{}{}", head.strip_suffix(strip.as_str()).unwrap_or(head), after(e))
        }
        (None, None) => toml.to_string(),
        (None, Some(_)) if toml.is_empty() => body(true).unwrap_or_default(),
        (None, Some(_)) if toml.ends_with('\n') => format!("{toml}{eol}{}", body(true).unwrap_or_default()),
        (None, Some(_)) => format!("{toml}{eol}{eol}{}", body(false).unwrap_or_default()),
    })
}

/// `true` when `text` is TOML a registration may be added to (it parses, or was already unparsable and is left to its owner).
fn registers_cleanly(before: &str, after: &str) -> bool {
    toml::from_str::<toml::Table>(before).is_err() || toml::from_str::<toml::Table>(after).is_ok()
}

/// Register the agents (checked first, nothing written), then copy the files; the new config text is returned for the caller to write.
fn install_agents(root: &Path, target: &Path, catalogue: &Path, config_path: &Path, toml: &str, dry_run: bool) -> Result<(usize, bool, String), String> {
    let agents = load_agents(root)?;
    if agents.is_empty() {
        return Ok((0, false, toml.to_string()));
    }
    let next = set_region(toml, Some(&region(&agents))).map_err(|e| agents_err(config_path, &e))?;
    if !registers_cleanly(toml, &next) {
        return Err(agents_err(config_path, &defaults::text("codex_install.err_agents_foreign")));
    }
    let dir = target.join(t("codex_install.agents_dir"));
    let mut changed = false;
    for a in &agents {
        changed |= write_changed(&dir.join(&a.file_name), &with_model(a, catalogue), dry_run)?;
    }
    Ok((agents.len(), changed, next))
}

/// `install-codex --uninstall`: remove only the managed region and the agent files anti-hall shipped and wrote (by exact name,
/// and only when the file still starts with anti-hall's header).
fn uninstall(root: &Path, target: &Path, config_path: &Path, dry_run: bool) -> Result<(), String> {
    let header_re = rx("codex_install.agent_header_re")?;
    let dir = target.join(t("codex_install.agents_dir"));
    let old = match std::fs::read(config_path) {
        Ok(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(write_err(config_path, &e)),
    };
    let next = match &old {
        Some(o) => Some(set_region(o, None).map_err(|e| agents_err(config_path, &e))?),
        None => None,
    };
    let mut removed = 0;
    for a in load_agents(root)? {
        let path = dir.join(&a.file_name);
        if std::fs::read_to_string(&path).map(|s| header_re.is_match(&s)).unwrap_or(false) {
            if !dry_run {
                std::fs::remove_file(&path).map_err(|er| agents_err(&path, &er))?;
            }
            removed += 1;
        }
    }
    let changed = match next {
        Some(n) => write_changed(config_path, &n, dry_run)?,
        None => false,
    };
    let status = t(if dry_run { "codex_install.status_dry" } else { "codex_install.status_done" });
    let mut text = defaults::render("codex_install.heading", &[("scope", &target.display()), ("status", &status)]);
    text.push_str(&defaults::render("codex_install.line_uninstall", &[("count", &removed), ("state", &state(changed))]));
    out(&text)?;
    Ok(())
}
