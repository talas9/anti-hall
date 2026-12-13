//! Loading the harness files (plan §3 "Loading"): the same per-file chain as the defaults (edited -> last-known-good ->
//! pristine), each layer through the same full validation, with every check scoped to ONE harness. A broken edited file falls
//! back to its last-known-good copy, then to its manifest-verified pristine twin (so DevSwarm keeps working); a broken file with no copy to fall
//! back to disables only that harness, with a notice. A user-added harness has no twin: it loads, but the trust gate
//! ([`super::safety`]) holds its automatically reachable ops until the owner trusts it.
use super::schema::File;
use super::{safety, validate};
use crate::{bootstrap, defaults};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The layer a harness file was taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// The plugin's editable `engine/defaults/harness/`.
    Edited,
    /// The last edited copy that validated in full.
    Lkg,
    /// The plugin's `engine/defaults.pristine/harness/`.
    Pristine,
}

impl Layer {
    /// The layer's word (`harness.layer_*`).
    pub fn code(self) -> &'static str {
        match self {
            Layer::Edited => defaults::text("harness.layer_edited"),
            Layer::Lkg => defaults::text("harness.layer_lkg"),
            Layer::Pristine => defaults::text("harness.layer_pristine"),
        }
    }
}

/// One loaded, validated harness.
#[derive(Debug, Clone)]
pub struct Harness {
    /// The harness name (= the file name without its extension).
    pub name: String,
    /// The parsed file.
    pub file: File,
    /// Where it was taken from.
    pub layer: Layer,
    /// What the owner trusts ([`trust_hash`]): sha256 (hex) of the bytes of the copy used, or, when the pristine fill added keys,
    /// of those bytes together with the filled values, so the hash covers everything that was loaded.
    pub sha256: String,
    /// The canonical form of the values the pristine fill added (empty: nothing was filled).
    pub fill: String,
    /// Whether the SHA-256 of the loaded bytes matches the shipped manifest entry.
    pub pristine_identical: bool,
    /// Why the edited file was rejected, when another layer answered (`None`: the edited file loaded, or there is none).
    pub rejected: Option<String>,
}

/// Every harness file of one plugin root.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    /// The harnesses that loaded, by name.
    pub harnesses: Vec<Harness>,
    /// The harnesses that are off: (name, why).
    pub off: Vec<(String, String)>,
    /// One line per fallback, pristine fill, or disabled file.
    pub notices: Vec<String>,
}

impl Registry {
    /// The loaded harness `name`.
    pub fn get(&self, name: &str) -> Option<&Harness> {
        self.harnesses.iter().find(|h| h.name == name)
    }
}

/// sha256 of `bytes`, as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    crate::hex::sha256_hex(bytes)
}

/// The trust hash of a harness file's `owner` bytes plus the canonical `fill` the pristine twin added to it on load. With no
/// fill it is the plain sha256 of the bytes, so existing trust records stay valid. With a fill it is the sha256 of the owner
/// bytes' hash and the fill: a plugin update that changes a filled value changes the hash and re-arms the hold, while a twin
/// change outside the filled values (never loaded from the twin) does not.
pub fn trust_hash(owner: &[u8], fill: &str) -> String {
    let plain = sha256_hex(owner);
    if fill.is_empty() { plain } else { sha256_hex(format!("{plain}\n{fill}").as_bytes()) }
}

/// The edited and the pristine harness directories of the plugin at `root`.
pub fn dirs(root: &Path) -> (PathBuf, PathBuf) {
    let sub = defaults::text("harness.dir");
    (root.join(bootstrap::DEFAULTS_DIR).join(sub), root.join(bootstrap::PRISTINE_DIR).join(sub))
}

fn names_in(dir: &Path) -> BTreeSet<String> {
    let ext = defaults::text("harness.file_ext");
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(ext)).map(str::to_string)).collect())
        .unwrap_or_default()
}

/// The last-known-good directory of the harness files of `root` (one per plugin root).
fn lkg_dir(lkg_base: &Path, root: &Path) -> PathBuf {
    let tag = sha256_hex(root.display().to_string().as_bytes());
    lkg_base.join(defaults::text("harness.lkg_subdir")).join(tag.get(..16).unwrap_or(&tag))
}

/// The bytes of the editable harness file `name` of the running plugin, as they are on disk now.
pub fn edited_bytes(name: &str) -> Option<Vec<u8>> {
    let root = defaults::root()?;
    std::fs::read(dirs(&root).0.join(format!("{name}{}", defaults::text("harness.file_ext")))).ok()
}

/// A manifest-verified shipped source of harness `name`, parsed and validated.
pub fn pristine_twin(name: &str) -> Option<File> {
    let root = defaults::root()?;
    let rel = Path::new(defaults::text("harness.dir")).join(format!("{name}{}", defaults::text("harness.file_ext")));
    let bytes = defaults::Manifest::load(&root)?.read_fallback(rel.to_str()?)?;
    read_text(name, &String::from_utf8_lossy(&bytes)).ok()
}

/// [`pristine_twin`], cached per defaults generation and plugin root (the guarded proof and lock keys of an untrusted harness file
/// are read from it on every request).
pub fn pristine_twin_cached(name: &str) -> Option<Arc<File>> {
    type Key = (u64, Option<PathBuf>, String);
    static TWINS: Mutex<Vec<(Key, Option<Arc<File>>)>> = Mutex::new(Vec::new());
    let key: Key = (defaults::generation(), defaults::root(), name.to_string());
    if let Ok(g) = TWINS.lock()
        && let Some((_, f)) = g.iter().find(|(k, _)| *k == key)
    {
        return f.clone();
    }
    let f = pristine_twin(name).map(Arc::new);
    if let Ok(mut g) = TWINS.lock() {
        g.retain(|(k, _)| k.0 == key.0 && k.1 == key.1);
        g.push((key, f.clone()));
    }
    f
}

/// The fields a harness's retirement policy gained after the original schema. An installed plugin older than this engine (an update
/// run starts on its files) ships no such table: it has nothing to upgrade.
fn retire_upgrade(name: &str) -> Option<&'static defaults::V> {
    defaults::raw_if_shipped("harness.retire_upgrade")?.get(name)
}

/// Upgrade only an existing retirement table, never insert an op or replace an explicit setting.
fn retirement_fields(name: &str, doc: &mut toml::Value) -> Additions {
    let mut changed = Vec::new();
    let Some(fields) = retire_upgrade(name).and_then(defaults::V::as_table) else { return changed };
    let Some(ops) = doc.get_mut("ops").and_then(toml::Value::as_table_mut) else { return changed };
    for (op, val) in ops {
        let Some(retire) = val.get_mut("retire").and_then(toml::Value::as_table_mut) else { continue };
        for &(key, value) in fields {
            if !retire.contains_key(key)
                && let Some(text) = value.as_str()
            {
                let v = toml::Value::String(text.into());
                retire.insert(key.into(), v.clone());
                changed.push((format!("ops.{op}.retire.{key}"), v));
            }
        }
    }
    changed
}

fn decode(name: &str, text: &str) -> Result<(File, Additions), String> {
    let file_label = format!("{name}{}", defaults::text("harness.file_ext"));
    let parse_err = |e: toml::de::Error| defaults::render("harness.err_parse", &[("file", &file_label), ("detail", &e.message())]);
    let (f, additions) = if retire_upgrade(name).is_some() {
        let mut doc: toml::Value = toml::from_str(text).map_err(parse_err)?;
        let additions = retirement_fields(name, &mut doc);
        (doc.try_into().map_err(parse_err)?, additions)
    } else {
        (toml::from_str(text).map_err(parse_err)?, Vec::new())
    };
    validate::check(&file_label, name, &f, &safety::Table::current())?;
    Ok((f, additions))
}

/// Parse and validate one file's text as harness `name`.
pub fn read_text(name: &str, text: &str) -> Result<File, String> {
    decode(name, text).map(|(f, _)| f)
}

/// The pristine twin bytes of the harness file at `rel` (relative to the defaults directory), only while their SHA-256 matches
/// the manifest's entry for it: a twin left behind by an overlay sync from another release is `None`.
pub fn verified_twin_bytes(manifest: &defaults::Manifest, rel: &str) -> Option<Vec<u8>> {
    manifest.verified_twin(rel)
}

/// The harness names and relative paths committed by the shipped defaults manifest.
pub fn shipped_files(manifest: &defaults::Manifest) -> impl Iterator<Item = (&str, &str)> {
    let dir = Path::new(defaults::text("harness.dir"));
    let ext = defaults::text("harness.file_ext");
    manifest
        .shipped_files()
        .filter(move |rel| Path::new(rel).parent() == Some(dir))
        .filter_map(move |rel| Some((Path::new(rel).file_name()?.to_str()?.strip_suffix(ext)?, rel)))
}

/// Load every harness of the plugin at `root`. `lkg_base` is the engine's last-known-good directory (none: no such layer).
pub fn load_from(root: &Path, lkg_base: Option<&Path>) -> Registry {
    load_impl(root, lkg_base, true)
}

/// The same load for a read-only caller: the last-known-good copies are read but never refreshed, so it writes nothing.
pub fn load_readonly(root: &Path, lkg_base: Option<&Path>) -> Registry {
    load_impl(root, lkg_base, false)
}

/// The (path, value) pairs a pristine fill added.
type Additions = Vec<(String, toml::Value)>;

/// Fill missing table keys recursively, recording each added (path, value). Explicit owner values (including arrays) remain
/// authoritative.
fn fill_tables(owner: &mut toml::Value, pristine: &toml::Value, path: &str, filled: &mut Additions) {
    let (Some(owner), Some(pristine)) = (owner.as_table_mut(), pristine.as_table()) else { return };
    for (key, value) in pristine {
        let name = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
        if let Some(existing) = owner.get_mut(key) {
            fill_tables(existing, value, &name, filled);
        } else {
            owner.insert(key.clone(), value.clone());
            filled.push((name, value.clone()));
        }
    }
}

/// Fill only the additive data `sections` (`harness.fill_sections`) of `owner` from `pristine`: every other section is the
/// owner's as written, so a key deleted there on purpose (an op, a guard list, `unavailable`) never comes back.
fn fill_sections(owner: &mut toml::Value, pristine: &toml::Value, sections: &[&str]) -> Additions {
    let mut filled = Vec::new();
    let (Some(owner), Some(pristine)) = (owner.as_table_mut(), pristine.as_table()) else { return filled };
    for &section in sections {
        let Some(value) = pristine.get(section) else { continue };
        match owner.get_mut(section) {
            Some(existing) => fill_tables(existing, value, section, &mut filled),
            None => {
                owner.insert(section.to_string(), value.clone());
                filled.push((section.to_string(), value.clone()));
            }
        }
    }
    filled
}

fn load_impl(root: &Path, lkg_base: Option<&Path>, keep_lkg: bool) -> Registry {
    load_with(root, lkg_base, keep_lkg, &defaults::list("harness.fill_sections"))
}

/// The load with the sections the pristine fill may add to (`harness.fill_sections`).
fn load_with(root: &Path, lkg_base: Option<&Path>, keep_lkg: bool, sections: &[&str]) -> Registry {
    let edited = dirs(root).0;
    let ext = defaults::text("harness.file_ext");
    let lkg = lkg_base.map(|b| lkg_dir(b, root));
    let manifest = defaults::Manifest::load(root);
    let mut reg = Registry::default();
    let shipped_names: BTreeSet<String> = manifest.as_ref().into_iter().flat_map(shipped_files).map(|(name, _)| name.to_string()).collect();
    for name in names_in(&edited).union(&shipped_names) {
        let file = format!("{name}{ext}");
        let rel = Path::new(defaults::text("harness.dir")).join(&file);
        let rel = rel.to_string_lossy();
        let edited_bytes = std::fs::read(edited.join(&file)).ok();
        // Unpinned shipped bytes are already the exact fill source. Reuse them without decoding every bundle on a healthy
        // load. Pinned fallbacks retain their independently committed bytes; every edited file still needs a verified twin.
        let twin_bytes = manifest.as_ref().and_then(|m| {
            edited_bytes
                .as_ref()
                .filter(|bytes| !m.pinned_files().any(|path| path == rel.as_ref()) && m.matches(&rel, bytes))
                .cloned()
                .or_else(|| verified_twin_bytes(m, &rel))
        });
        let twin_text = twin_bytes.as_ref().map(|b| String::from_utf8_lossy(b));
        let valid_twin = twin_text.as_deref().filter(|text| read_text(name, text).is_ok());
        let label = format!("{name}{ext}");
        let parse_err = |e: toml::de::Error| defaults::render("harness.err_parse", &[("file", &label), ("detail", &e.message())]);
        // the merged file: (the filled file, the added (path, value) pairs); Ok(None) when the fill adds nothing
        let merge = |text: &str, twin: &str| -> Result<Option<(File, Additions)>, String> {
            let mut owner: toml::Value = toml::from_str(text).map_err(parse_err)?;
            let pristine: toml::Value = toml::from_str(twin).map_err(parse_err)?;
            let additions = fill_sections(&mut owner, &pristine, sections);
            if additions.is_empty() {
                return Ok(None);
            }
            retirement_fields(name, &mut owner);
            let file: File = owner.try_into().map_err(parse_err)?;
            validate::check(&label, name, &file, &safety::Table::current())?;
            Ok(Some((file, additions)))
        };
        let mut filled: Additions = Vec::new();
        let mut fill_err: Option<String> = None;
        let mut first_err: Option<String> = None;
        let mut tried = |layer: Layer, bytes: Option<Vec<u8>>| -> Option<(Layer, File, Vec<u8>)> {
            let b = bytes?;
            let text = String::from_utf8_lossy(&b);
            let result = decode(name, &text).map(|(original, migration)| {
                filled = migration;
                let Some(twin) = valid_twin.filter(|_| layer != Layer::Pristine) else { return original };
                match merge(&text, twin) {
                    Ok(Some((file, additions))) => {
                        filled.extend(additions);
                        file
                    }
                    Ok(None) => original,
                    // the owner's file is valid alone: keep it as written rather than drop every edit for a fallback layer
                    Err(e) => {
                        fill_err = Some(e);
                        original
                    }
                }
            });
            match result {
                Ok(f) => Some((layer, f, b)),
                Err(e) => {
                    first_err.get_or_insert(e);
                    None
                }
            }
        };
        let legacy = lkg.as_ref().map(|d| d.join(&file));
        let versioned = lkg
            .as_ref()
            .filter(|_| retire_upgrade(name).is_some())
            .map(|d| d.join(defaults::text("harness.retire_lkg_version")).join(&file));
        let picked = tried(Layer::Edited, edited_bytes)
            .or_else(|| tried(Layer::Lkg, versioned.as_ref().and_then(|p| std::fs::read(p).ok())))
            .or_else(|| tried(Layer::Lkg, legacy.as_ref().and_then(|p| std::fs::read(p).ok())))
            .or_else(|| tried(Layer::Pristine, twin_bytes.clone()));
        match picked {
            Some((layer, f, bytes)) => {
                if let Some(e) = &first_err {
                    reg.notices.push(defaults::render("harness.notice_fallback", &[("name", name), ("layer", &layer.code()), ("detail", e)]));
                }
                // a shipped harness whose twin is missing or stale: the owner's file loads as written, never filled from unverified bytes
                if layer != Layer::Pristine
                    && !sections.is_empty()
                    && twin_bytes.is_none()
                    && shipped_names.contains(name.as_str())
                    && !manifest.as_ref().is_some_and(|m| m.matches(&rel, &bytes))
                {
                    reg.notices.push(defaults::render("harness.notice_no_verified_twin", &[("name", name)]));
                }
                if let Some(e) = &fill_err {
                    reg.notices.push(defaults::render("harness.notice_fill_failed", &[("name", name), ("detail", e)]));
                }
                let paths: Vec<&str> = filled.iter().map(|(p, _)| p.as_str()).collect();
                if !paths.is_empty() {
                    reg.notices.push(defaults::render("harness.notice_filled", &[("name", name), ("sections", &paths.join(", "))]));
                }
                // the filled values in a canonical form (paths in table order, tables key-sorted), covered by the trust hash
                let fill = if filled.is_empty() { String::new() } else { serde_json::to_string(&filled).unwrap_or_default() };
                // Keep raw edited bytes in the current schema's own slot. A rollback can still
                // read the previous slot without encountering unknown retirement fields.
                if keep_lkg
                    && layer == Layer::Edited
                    && let Some(path) = versioned.or(legacy)
                    && std::fs::read(&path).ok().as_deref() != Some(bytes.as_slice())
                    && let Some(dir) = path.parent()
                {
                    crate::discard::harmless(std::fs::create_dir_all(dir).and_then(|_| crate::atomic::write(&path, &bytes)));
                }
                // The manifest vouches for the loaded bytes independently of any surviving overlay twin.
                let pristine_identical = manifest.as_ref().is_some_and(|m| m.matches(&rel, &bytes));
                reg.harnesses.push(Harness {
                    name: name.clone(),
                    file: f,
                    layer,
                    sha256: trust_hash(&bytes, &fill),
                    fill,
                    pristine_identical,
                    rejected: first_err,
                });
            }
            None => {
                let why = first_err.unwrap_or_default();
                reg.notices.push(defaults::render("harness.notice_disabled", &[("name", name), ("detail", &why)]));
                reg.off.push((name.clone(), why));
            }
        }
    }
    reg
}

/// What a cached registry is valid for: the defaults generation, the plugin root and every harness file's (layer, name,
/// mtime, size), so an edit of a harness file reloads it (and re-arms its trust) even when the defaults did not reload.
type Key = (u64, PathBuf, Option<PathBuf>, Vec<(u8, String, u128, u64)>);

fn fingerprint(root: &Path) -> Vec<(u8, String, u128, u64)> {
    let edited = dirs(root).0;
    let mut paths: Vec<(u8, PathBuf)> = std::fs::read_dir(&edited).into_iter().flatten().flatten().map(|e| (0, e.path())).collect();
    paths.extend(defaults::bundle::paths(root).into_iter().map(|path| (1, path)));
    if let Some(manifest) = defaults::Manifest::load(root) {
        let sub = Path::new(defaults::text("harness.dir"));
        // every verifiable twin can answer a broken edit, so a changed twin changes what a load may return
        let twins = manifest.shipped_files().chain(manifest.pinned_files()).filter(|rel| Path::new(rel).parent() == Some(sub));
        paths.extend(twins.map(|rel| (1, root.join(bootstrap::PRISTINE_DIR).join(rel))));
    }
    paths.push((2, defaults::Manifest::path(root)));
    let mut out = Vec::new();
    for (layer, path) in paths {
        let Ok(m) = std::fs::metadata(&path) else { continue };
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        out.push((layer, path.to_string_lossy().into_owned(), t, m.len()));
    }
    out.sort();
    out
}

/// The cached registry, and whether the load that made it refreshed the last-known-good copies.
static CACHE: Mutex<Option<(Key, Arc<Registry>, bool)>> = Mutex::new(None);

/// The harnesses of the plugin at `root`, cached until the defaults reload or a harness file changes. This one refreshes the
/// last-known-good copies of an edited file that validated; [`current_readonly_for`] never writes.
pub fn current_for(root: &Path, lkg_base: Option<&Path>) -> Arc<Registry> {
    cached(root, lkg_base, true)
}

/// [`current_for`] for a reader that must leave the state directory alone (a request-time lookup, the env-name slot, `doctor`): the
/// last-known-good copies are read, never refreshed. A registry already cached by a refreshing load serves it too.
pub fn current_readonly_for(root: &Path, lkg_base: Option<&Path>) -> Arc<Registry> {
    cached(root, lkg_base, false)
}

fn cached(root: &Path, lkg_base: Option<&Path>, keep_lkg: bool) -> Arc<Registry> {
    let key: Key = (defaults::generation(), root.to_path_buf(), lkg_base.map(Path::to_path_buf), fingerprint(root));
    if let Ok(g) = CACHE.lock()
        && let Some((k, reg, kept)) = g.as_ref()
        && *k == key
        && (*kept || !keep_lkg)
    {
        return reg.clone();
    }
    let reg = Arc::new(load_impl(root, lkg_base, keep_lkg));
    if keep_lkg {
        for n in &reg.notices {
            crate::health::log_event(defaults::text("harness.notice_event"), defaults::text("harness.notice_code"), n);
        }
    }
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((key, reg.clone(), keep_lkg));
    }
    reg
}

/// The harnesses of the running plugin. Empty before the defaults are loaded. Refreshes the last-known-good copies.
pub fn current() -> Arc<Registry> {
    match defaults::root() {
        Some(root) => current_for(&root, bootstrap::lkg_dir().as_deref()),
        None => Arc::new(Registry::default()),
    }
}

/// [`current`] without refreshing the last-known-good copies: for every request-time and read-only path. Telemetry and probe-cache
/// writes made later through the op lookup remain by design.
pub fn current_readonly() -> Arc<Registry> {
    match defaults::root() {
        Some(root) => current_readonly_for(&root, bootstrap::lkg_dir().as_deref()),
        None => Arc::new(Registry::default()),
    }
}

#[cfg(test)]
mod tests;
