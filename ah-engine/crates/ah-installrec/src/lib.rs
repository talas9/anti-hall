//! The engine's install record (in the engine state directory): the ONE writer every install path calls (#1282).
//!
//! The engine's install routine (install and rollback), the thin client's install and update verbs, the engine's Codex installer and
//! the thin client's start all write the record here. The plugin root it names has ONE source of truth, [`live_root`]: the root the
//! host's own hook configuration runs hooks from, never a variable, flag, checkout or record field (#1282). The command line's role
//! gate and the daemon's Primary proof trust the record only while it still equals that root. Shared by the engine and the thin client (which carries no engine crate), so it
//! depends on `serde_json` only.
//!
//! This crate names nothing itself: the record's file name, its plugin-root field and the temporary-file suffix come from the
//! caller ([`Names`]), each from its own configuration source (the engine's shipped settings or bootstrap layout, the thin client's
//! settings or built-in copy), so no name is compiled in twice.
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// The names the record lives under, supplied by the caller.
#[derive(Debug, Clone, Copy)]
pub struct Names<'a> {
    /// The record's file name inside the engine state directory.
    pub file: &'a str,
    /// The field naming the installed plugin root.
    pub root_field: &'a str,
    /// The suffix of the temporary file an atomic write renames into place (`<file><suffix>.<pid>`).
    pub tmp_suffix: &'a str,
}

impl Names<'_> {
    fn check(&self) -> std::io::Result<()> {
        if self.file.is_empty() || self.root_field.is_empty() || self.tmp_suffix.is_empty() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }
}

/// How [`write`] treats a record already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The fields are the whole record (the engine's routine: what is installed now, nothing left from before).
    Replace,
    /// The fields are set over the record already there (an installer that knows only some of them keeps the rest).
    Merge,
}

/// The record's path in the state directory `state`.
pub fn path(state: &Path, n: &Names) -> PathBuf {
    state.join(n.file)
}

/// What [`load`] found where the record lives.
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    /// No record file (or the names are empty).
    Missing,
    /// A file is there but could not be read (a permission or I/O error): nothing replaces it.
    Unreadable,
    /// A file is there and was read, but it is not a JSON object: broken, and the next installer or migration replaces it (#1282).
    Unparseable,
    /// The record.
    Found(Map<String, Value>),
}

/// The record in `state`, telling a missing file from one that cannot be read and from one that is not a record.
pub fn load(state: &Path, n: &Names) -> Record {
    if n.check().is_err() {
        return Record::Missing;
    }
    let text = match std::fs::read_to_string(path(state, n)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Record::Missing,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Record::Unparseable, // not text: as broken as bad JSON
        Err(_) => return Record::Unreadable,
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(m)) => Record::Found(m),
        _ => Record::Unparseable,
    }
}

/// The record in `state` as a JSON object, `None` when it is missing, unreadable, not a record or the names are empty.
pub fn read(state: &Path, n: &Names) -> Option<Map<String, Value>> {
    match load(state, n) {
        Record::Found(m) => Some(m),
        _ => None,
    }
}

/// The plugin root the record in `state` names (as written; empty counts as none).
pub fn root(state: &Path, n: &Names) -> Option<PathBuf> {
    let r = read(state, n)?.get(n.root_field)?.as_str()?.to_string();
    (!r.is_empty()).then(|| PathBuf::from(r))
}

/// Write `fields` as the record in `state` (see [`Mode`]), atomically: a temporary file in the same directory renamed over it, so a
/// reader never sees half a record. The state directory is created when missing. Empty names are refused (nothing is written).
pub fn write(state: &Path, n: &Names, fields: Map<String, Value>, mode: Mode) -> std::io::Result<()> {
    n.check()?;
    let mut record = match mode {
        Mode::Replace => Map::new(),
        Mode::Merge => read(state, n).unwrap_or_default(),
    };
    record.extend(fields);
    std::fs::create_dir_all(state)?;
    let text = serde_json::to_string_pretty(&Value::Object(record)).map_err(std::io::Error::other)?;
    let target = path(state, n);
    let tmp = state.join(format!("{}{}.{}", n.file, n.tmp_suffix, std::process::id()));
    let written = write_new(&tmp, text.as_bytes()).and_then(|()| std::fs::rename(&tmp, &target));
    written.inspect_err(|_| {
        std::fs::remove_file(&tmp).ok(); // keep: the write or the rename failed, the temporary file is all that is left to clean
    })
}

/// Write `bytes` to a NEW file at `tmp` and flush it to disk. The open never follows a link (`create_new` is `O_CREAT|O_EXCL`,
/// which fails on any existing name, a symbolic link included), so a link planted at the temporary name cannot redirect the write;
/// a name left by an earlier crash (the same process id) is removed (the name itself, never what a link points at) and the open
/// tried once more.
fn write_new(tmp: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let open = || std::fs::OpenOptions::new().write(true).create_new(true).open(tmp);
    let mut f = match open() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(tmp)?;
            open()?
        }
        r => r?,
    };
    f.write_all(bytes)?;
    f.sync_all()
}

/// Record `root` as the installed plugin root in `state`, keeping the record's other fields (an installer that installed a plugin
/// root but builds no version record of its own).
pub fn write_root(state: &Path, n: &Names, root: &Path) -> std::io::Result<()> {
    write(state, n, Map::from_iter([(n.root_field.to_string(), Value::String(root.display().to_string()))]), Mode::Merge)
}

/// Whether `a` and `b` name the same directory (canonical paths; one that cannot be resolved is compared as given).
pub fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
}

/// Bring the record's plugin root in step with `live` (the ONE source of truth, [`live_root`]), keeping the other fields (#1282):
/// a record that names another root, none, or is broken (not a JSON object) gets `live`; one that already names it, and one that
/// cannot be read at all (a permission error), are left as they are. `None` (nothing resolves) writes nothing. `Ok(true)` when it
/// wrote. `live` is taken as a hook file's answer ([`Source::Hook`]); see [`sync_root_from`] for a root of either source.
pub fn sync_root(state: &Path, n: &Names, live: Option<&Path>) -> std::io::Result<bool> {
    sync_root_from(state, n, live.map(|l| (l, Source::Hook)))
}

/// [`sync_root`] for a live root with its [`Source`] ([`live_root_source`]). A root the Claude plugin registry chose never REPLACES
/// a root the record already names (#1282 R9): which registry entry is on is a switch in `settings.json` (`enabledPlugins`) that an
/// agent edits for other reasons, so flipping entries must not move the record onto a second registry root at the next installer
/// or thin-client start. Such a root is written only into a record that names none (a first install, or a broken record); a
/// record left on another root stays stale, which the role gate fails closed on, until an owner's installer run records the new
/// plugin. A hook file's root replaces as before.
pub fn sync_root_from(state: &Path, n: &Names, live: Option<(&Path, Source)>) -> std::io::Result<bool> {
    let Some((live, source)) = live else { return Ok(false) };
    n.check()?;
    let current = match load(state, n) {
        Record::Unreadable => return Ok(false),
        Record::Found(m) => m.get(n.root_field).and_then(Value::as_str).filter(|r| !r.is_empty()).map(PathBuf::from),
        Record::Missing | Record::Unparseable => None,
    };
    match current {
        Some(c) if same_dir(&c, live) => return Ok(false),
        Some(_) if source == Source::Registry => return Ok(false),
        _ => {}
    }
    write_root(state, n, live).map(|()| true)
}

// ---- the live hook root: the one source of truth for the recorded plugin root (#1282) ----------------------------------------

/// Where the hosts keep the hook configuration that names the plugin root their hooks really run from, supplied by the caller
/// (every path is relative to the account's home directory). Only files the host owns are named: an agent cannot change what they
/// say without editing the host's settings. Codex: the global hooks file, whose hook commands name the plugin's hook wrapper by its
/// absolute path. Claude: the plugin registry entry of the enabled plugin (Claude's hook commands name the root only through a
/// variable the host fills in from that entry).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveHooks<'a> {
    /// Hook registration files, read in order.
    pub hook_files: &'a [&'a str],
    /// The key of a hook registration entry that holds its shell command.
    pub command_key: &'a str,
    /// The tail of the shell word that runs the plugin's hook wrapper: the root is the text before it.
    pub marker: &'a str,
    /// Spellings of the home directory expanded in a hook command (longest first).
    pub home_vars: &'a [&'a str],
    /// A leading tilde in a hook path stands for the home directory.
    pub tilde: &'a str,
    /// How many levels of nested command string (`sh -c '...'`) are searched.
    pub depth: u8,
    /// The host's plugin registry, read after the hook files.
    pub registry: &'a str,
    /// The registry's table of installed plugins (the whole file when it is missing).
    pub registry_plugins: &'a str,
    /// The field of a registry entry naming the installed plugin directory.
    pub registry_path: &'a str,
    /// The plugin's name: a registry key `<name>@<marketplace>`.
    pub plugin_name: &'a str,
    /// The host's settings file holding which plugins are enabled, and its table of them.
    pub enabled_file: &'a str,
    /// The settings table of enabled plugins (`<key>: true`).
    pub enabled_key: &'a str,
}

/// How a hook command's shell words are read: home spellings, the tilde, and how a word yields a plugin root.
#[derive(Clone, Copy)]
pub struct Words<'a> {
    /// Spellings of the home directory expanded in a word (longest first).
    pub home_vars: &'a [&'a str],
    /// A leading tilde in a word stands for the home directory.
    pub tilde: &'a str,
    /// The plugin root a decoded word names (`None`: the word names none).
    pub root_of: &'a dyn Fn(&str) -> Option<String>,
    /// Text that marks a command as running the hook wrapper: one that holds it but cannot be split is reported as unresolved.
    pub marker: &'a str,
}

/// `w` with each home spelling replaced by `home`, whole words only: `$HOME_OLD` is another variable and stays as written (it then
/// fails to resolve and is reported).
fn expand_home(w: &str, home: &str, vars: &[&str]) -> String {
    let (mut out, mut i) = (String::new(), 0);
    while i < w.len() {
        let rest = w.get(i..).unwrap_or_default();
        let hit = vars
            .iter()
            .find(|v| rest.strip_prefix(**v).is_some_and(|after| v.ends_with('}') || !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')));
        match hit {
            Some(v) => {
                out.push_str(home);
                i += v.len();
            }
            None => {
                let c = rest.chars().next().unwrap_or_default();
                out.push(c);
                i += c.len_utf8().max(1);
            }
        }
    }
    out
}

/// Split a command into shell words: whitespace separates, single and double quotes group, a backslash escapes the next
/// character outside single quotes. `None` for an unclosed quote or a trailing backslash. Not a shell: no expansion.
pub fn split_words(cmd: &str) -> Option<Vec<String>> {
    let (mut words, mut cur, mut open) = (Vec::new(), String::new(), false);
    let (mut quote, mut chars) = (None::<char>, cmd.chars());
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('\''), _) => cur.push(c),
            (_, '\\') => cur.push(chars.next()?),
            (Some(_), _) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                open = true;
            }
            (None, _) if c.is_whitespace() => {
                if open || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    open = false;
                }
            }
            (None, _) => cur.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if open || !cur.is_empty() {
        words.push(cur);
    }
    Some(words)
}

/// The plugin roots a hook command runs from: the command is split into shell words (quotes and escapes decoded), the home
/// spellings and a leading tilde expanded, and each word asked for a root ([`Words::root_of`]). A word that holds a whole nested
/// command (`sh -c '...'`) is searched too, `depth` levels deep. A root that is not an absolute path free of expansions goes to
/// `unresolved`.
pub fn command_roots(cmd: &str, home: &str, w: &Words, depth: u8, roots: &mut Vec<PathBuf>, unresolved: &mut Vec<String>) {
    let Some(words) = split_words(cmd) else {
        if cmd.contains(w.marker) {
            unresolved.push(cmd.to_string());
        }
        return;
    };
    for word in words {
        let mut word = expand_home(&word, home, w.home_vars);
        if let Some(tail) = word.strip_prefix(w.tilde).filter(|t| t.is_empty() || t.starts_with('/')) {
            word = format!("{home}{tail}");
        }
        if let Some(root) = (w.root_of)(&word) {
            if root.starts_with('/') && !root.contains(['$', '`']) {
                roots.push(PathBuf::from(root));
            } else {
                unresolved.push(root);
            }
        } else if depth > 0 && word.contains(char::is_whitespace) {
            command_roots(&word, home, w, depth - 1, roots, unresolved);
        }
    }
}

/// Every `key` string in `v`, in document order.
fn commands<'v>(v: &'v Value, key: &str, out: &mut Vec<&'v str>) {
    match v {
        Value::Object(o) => {
            for (k, c) in o {
                match c.as_str() {
                    Some(cmd) if k == key => out.push(cmd),
                    _ => commands(c, key, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|c| commands(c, key, out)),
        _ => {}
    }
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// THE recorded plugin root (#1282): the plugin root the host's own hook configuration under `home` runs hooks from, canonical, and
/// only one `usable` accepts (it holds the plugin's defaults). The hook files come first (the first usable root a hook command names),
/// then the registry entry of the ONE enabled plugin (two enabled entries naming two roots name none: [`registry_roots`]). Nothing else counts: no variable, flag,
/// development checkout or record field chooses it. `None` when nothing resolves.
pub fn live_root(spec: &LiveHooks, home: &Path, usable: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    live_root_source(spec, home, usable).map(|(r, _)| r)
}

/// Where a live root came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A hook command in one of the host's hook files named it.
    Hook,
    /// The Claude plugin registry entry of an enabled plugin named it (which entry counts depends on `enabledPlugins`).
    Registry,
}

/// [`live_root`] with the [`Source`] that resolved it.
pub fn live_root_source(spec: &LiveHooks, home: &Path, usable: &dyn Fn(&Path) -> bool) -> Option<(PathBuf, Source)> {
    let found = |r: &Path| usable(r).then(|| std::fs::canonicalize(r).ok()).flatten();
    let home_s = home.to_str()?;
    let root_of = |w: &str| w.strip_suffix(spec.marker).filter(|r| !r.is_empty()).map(str::to_string);
    let words = Words { home_vars: spec.home_vars, tilde: spec.tilde, root_of: &root_of, marker: spec.marker };
    for f in spec.hook_files {
        let Some(v) = read_json(&home.join(f)) else { continue };
        let mut cmds = Vec::new();
        commands(&v, spec.command_key, &mut cmds);
        for cmd in cmds {
            let (mut roots, mut unresolved) = (Vec::new(), Vec::new());
            command_roots(cmd, home_s, &words, spec.depth, &mut roots, &mut unresolved);
            if let Some(r) = roots.iter().find_map(|r| found(r)) {
                return Some((r, Source::Hook));
            }
        }
    }
    let mut roots = registry_roots(spec, home, usable);
    // two enabled plugins naming two roots: which one runs is not settled by anything the engine can read, so none is chosen
    if roots.len() == 1 { roots.pop().map(|r| (r, Source::Registry)) } else { None }
}

/// The usable roots of the ENABLED registry entries of the plugin (one per enabled key, keys in sorted order, the first usable entry of
/// a key; canonical, distinct). More than one means the registry cannot say which plugin runs: [`live_root_source`] then names none
/// (#1282 R10), and a writer that must tell the owner prints these.
pub fn registry_roots(spec: &LiveHooks, home: &Path, usable: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let found = |r: &Path| usable(r).then(|| std::fs::canonicalize(r).ok()).flatten();
    let Some(reg) = read_json(&home.join(spec.registry)) else { return Vec::new() };
    let Some(plugins) = reg.get(spec.registry_plugins).unwrap_or(&reg).as_object() else { return Vec::new() };
    let mut keys: Vec<&String> = plugins.keys().filter(|k| k.split_once('@').is_some_and(|(name, _)| name == spec.plugin_name)).collect();
    keys.sort();
    let Some(enabled) = read_json(&home.join(spec.enabled_file)).and_then(|s| s.get(spec.enabled_key).cloned()) else { return Vec::new() };
    let mut out: Vec<PathBuf> = Vec::new();
    for k in keys.into_iter().filter(|k| enabled.get(k.as_str()).and_then(Value::as_bool) == Some(true)) {
        let root = plugins
            .get(k.as_str())
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|e| e.get(spec.registry_path).and_then(Value::as_str))
            .filter(|p| p.starts_with('/'))
            .find_map(|p| found(Path::new(p)));
        if let Some(r) = root
            && !out.contains(&r)
        {
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: Names = Names { file: "rec.json", root_field: "root", tmp_suffix: ".part" };

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ah-installrec-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        d
    }

    #[test]
    fn replace_merge_and_the_sync() {
        let state = scratch("modes");
        let (a, b) = (state.join("a"), state.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // nothing resolves: nothing is written
        assert!(!sync_root(&state, &N, None).unwrap());
        assert!(read(&state, &N).is_none());
        // no record: the sync writes one; the same root again writes nothing
        assert!(sync_root(&state, &N, Some(&a)).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        assert!(!sync_root(&state, &N, Some(&a)).unwrap());
        // another recorded root is REPLACED by the live one (a root planted earlier heals), the other fields kept
        write(&state, &N, Map::from_iter([("version".to_string(), Value::from("1"))]), Mode::Merge).unwrap();
        assert!(sync_root(&state, &N, Some(&b)).unwrap());
        let rec = read(&state, &N).unwrap();
        assert_eq!((rec.get("version"), root(&state, &N)), (Some(&Value::from("1")), Some(b.clone())));
        // replace drops the other fields
        write(&state, &N, Map::from_iter([("sha".to_string(), Value::from("x"))]), Mode::Replace).unwrap();
        assert!(read(&state, &N).unwrap().get("version").is_none() && root(&state, &N).is_none());
        // a record file that is not a record is broken: the sync replaces it
        for broken in ["not json", "[1]"] {
            std::fs::write(path(&state, &N), broken).unwrap();
            assert!(sync_root(&state, &N, Some(&a)).unwrap());
            assert_eq!(root(&state, &N), Some(a.clone()));
        }
        // a link planted at the temporary name is never followed: the write replaces the name, the link's target is untouched
        #[cfg(unix)]
        {
            let decoy = state.join("decoy");
            std::fs::write(&decoy, "keep").unwrap();
            let tmp = state.join(format!("{}{}.{}", N.file, N.tmp_suffix, std::process::id()));
            std::os::unix::fs::symlink(&decoy, &tmp).unwrap();
            write_root(&state, &N, &b).unwrap();
            assert_eq!((std::fs::read_to_string(&decoy).unwrap(), root(&state, &N)), ("keep".to_string(), Some(b.clone())));
            std::fs::remove_file(&decoy).unwrap();
        }
        // no temporary file is left behind
        assert_eq!(std::fs::read_dir(&state).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(N.tmp_suffix)).count(), 0);
        std::fs::remove_dir_all(&state).ok();
    }

    #[test]
    fn a_registry_chosen_root_never_replaces_a_recorded_root() {
        let state = scratch("registry");
        let (a, b) = (state.join("a"), state.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        // a record naming none takes a registry root (a first install)
        assert!(sync_root_from(&state, &N, Some((&a, Source::Registry))).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        // a second registry root (an `enabledPlugins` flip) leaves the record alone; the same root writes nothing
        assert!(!sync_root_from(&state, &N, Some((&b, Source::Registry))).unwrap());
        assert!(!sync_root_from(&state, &N, Some((&a, Source::Registry))).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        // a hook file's root still replaces
        assert!(sync_root_from(&state, &N, Some((&b, Source::Hook))).unwrap());
        assert_eq!(root(&state, &N), Some(b.clone()));
        // a broken record is healed from the registry
        std::fs::write(path(&state, &N), "not json").unwrap();
        assert!(sync_root_from(&state, &N, Some((&a, Source::Registry))).unwrap());
        assert_eq!(root(&state, &N), Some(a.clone()));
        std::fs::remove_dir_all(&state).ok();
    }

    const L: LiveHooks = LiveHooks {
        hook_files: &["h/hooks.json"],
        command_key: "command",
        marker: "/hooks/run.sh",
        home_vars: &["${HOME}", "$HOME"],
        tilde: "~",
        depth: 2,
        registry: "r/registry.json",
        registry_plugins: "plugins",
        registry_path: "installPath",
        plugin_name: "p",
        enabled_file: "r/settings.json",
        enabled_key: "enabled",
    };

    fn put(path: &Path, v: &Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, v.to_string()).unwrap();
    }

    #[test]
    fn the_live_root_comes_from_the_host_hook_files_then_the_enabled_registry_entry_only() {
        let home = scratch("live");
        let (hooked, registered, unusable) = (home.join("hooked"), home.join("registered"), home.join("unusable"));
        for d in [&hooked, &registered, &unusable] {
            std::fs::create_dir_all(d).unwrap();
        }
        let usable = |p: &Path| p.is_dir() && !p.ends_with("unusable");
        let canon = |p: &Path| std::fs::canonicalize(p).ok();
        assert_eq!(live_root(&L, &home, &usable), None, "nothing configured");
        // the registry entry counts only while the plugin is enabled
        put(&home.join(L.registry), &serde_json::json!({"plugins": {"other@m": [{"installPath": unusable}], "p@m": [{"installPath": registered}]}}));
        assert_eq!(live_root(&L, &home, &usable), None, "not enabled");
        put(&home.join(L.enabled_file), &serde_json::json!({"enabled": {"p@m": true}}));
        assert_eq!(live_root(&L, &home, &usable), canon(&registered));
        assert_eq!(live_root_source(&L, &home, &usable), canon(&registered).map(|r| (r, Source::Registry)));
        // two enabled entries naming two roots: none is chosen (#1282 R10); both are listed for the owner
        put(&home.join(L.registry), &serde_json::json!({"plugins": {"p@m": [{"installPath": registered}], "p@n": [{"installPath": hooked}]}}));
        put(&home.join(L.enabled_file), &serde_json::json!({"enabled": {"p@m": true, "p@n": true}}));
        assert_eq!(live_root(&L, &home, &usable), None, "two enabled");
        assert_eq!(registry_roots(&L, &home, &usable).len(), 2);
        // one of the two off: that one counts; two enabled entries naming the SAME root are one root
        put(&home.join(L.enabled_file), &serde_json::json!({"enabled": {"p@m": true, "p@n": false}}));
        assert_eq!(live_root(&L, &home, &usable), canon(&registered));
        put(&home.join(L.registry), &serde_json::json!({"plugins": {"p@m": [{"installPath": registered}], "p@n": [{"installPath": registered}]}}));
        put(&home.join(L.enabled_file), &serde_json::json!({"enabled": {"p@m": true, "p@n": true}}));
        assert_eq!(live_root(&L, &home, &usable), canon(&registered), "one distinct root");
        put(&home.join(L.registry), &serde_json::json!({"plugins": {"other@m": [{"installPath": unusable}], "p@m": [{"installPath": registered}]}}));
        put(&home.join(L.enabled_file), &serde_json::json!({"enabled": {"p@m": false}}));
        assert_eq!(live_root(&L, &home, &usable), None, "disabled");
        // a hook command naming the wrapper wins over the registry: home spellings and quotes decoded, an unusable root skipped
        let cmd =
            |r: &str| serde_json::json!({"hooks": {"Stop": [{"hooks": [{"command": format!("[ -x x ] && exec x || exec sh \"{r}/hooks/run.sh\" Stop")}]}]}});
        put(&home.join(L.hook_files[0]), &serde_json::json!([cmd(&unusable.display().to_string()), cmd("$HOME/hooked"), cmd("$UNKNOWN/x")]));
        assert_eq!(live_root(&L, &home, &usable), canon(&hooked));
        // a relative or variable root never counts
        put(&home.join(L.hook_files[0]), &cmd("relative/dir"));
        assert_eq!(live_root(&L, &home, &usable), None);
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn empty_names_write_nothing() {
        let state = scratch("empty");
        let bad = Names { file: "", ..N };
        assert!(write_root(&state, &bad, &state).is_err());
        assert!(read(&state, &bad).is_none());
        assert!(!state.exists());
    }
}
