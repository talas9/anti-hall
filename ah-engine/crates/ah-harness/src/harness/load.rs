//! Loading the harness files (plan §3 "Loading"): the same per-file chain as the defaults (edited -> last-known-good ->
//! pristine), each layer through the same full validation, with every check scoped to ONE harness. A broken edited file falls
//! back to its last-known-good copy, then to its pristine twin (so DevSwarm keeps working); a broken file with no copy to fall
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
    /// sha256 (hex) of the bytes of the copy used (what the owner trusts).
    pub sha256: String,
    /// Whether the copy used is the pristine twin or byte-identical to it (no twin: false).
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

/// The pristine twin of harness `name` of the running plugin, parsed and validated (none: no twin, or it does not load).
pub fn pristine_twin(name: &str) -> Option<File> {
    let root = defaults::root()?;
    let bytes = std::fs::read(dirs(&root).1.join(format!("{name}{}", defaults::text("harness.file_ext")))).ok()?;
    read_text(name, &String::from_utf8_lossy(&bytes)).ok()
}

/// Parse and validate one file's text as harness `name`.
pub fn read_text(name: &str, text: &str) -> Result<File, String> {
    let file_label = format!("{name}{}", defaults::text("harness.file_ext"));
    let f: File = toml::from_str(text).map_err(|e| defaults::render("harness.err_parse", &[("file", &file_label), ("detail", &e.message())]))?;
    validate::check(&file_label, name, &f, &safety::Table::current())?;
    Ok(f)
}

/// Load every harness of the plugin at `root`. `lkg_base` is the engine's last-known-good directory (none: no such layer).
pub fn load_from(root: &Path, lkg_base: Option<&Path>) -> Registry {
    load_impl(root, lkg_base, true)
}

/// The same load for a read-only caller: the last-known-good copies are read but never refreshed, so it writes nothing.
pub fn load_readonly(root: &Path, lkg_base: Option<&Path>) -> Registry {
    load_impl(root, lkg_base, false)
}

/// Fill missing table keys recursively. Explicit owner values (including arrays) remain authoritative.
fn fill_tables(owner: &mut toml::Value, pristine: &toml::Value, path: &str, filled: &mut Vec<String>) {
    let (Some(owner), Some(pristine)) = (owner.as_table_mut(), pristine.as_table()) else { return };
    for (key, value) in pristine {
        let name = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
        if let Some(existing) = owner.get_mut(key) {
            fill_tables(existing, value, &name, filled);
        } else {
            owner.insert(key.clone(), value.clone());
            filled.push(name);
        }
    }
}

fn load_impl(root: &Path, lkg_base: Option<&Path>, keep_lkg: bool) -> Registry {
    let (edited, pristine) = dirs(root);
    let ext = defaults::text("harness.file_ext");
    let lkg = lkg_base.map(|b| lkg_dir(b, root));
    let mut reg = Registry::default();
    for name in names_in(&edited).union(&names_in(&pristine)) {
        let file = format!("{name}{ext}");
        let edited_bytes = std::fs::read(edited.join(&file)).ok();
        let twin_bytes = std::fs::read(pristine.join(&file)).ok();
        let twin_text = twin_bytes.as_ref().map(|b| String::from_utf8_lossy(b));
        let valid_twin = twin_text.as_deref().filter(|text| read_text(name, text).is_ok());
        let mut filled = Vec::new();
        let mut first_err: Option<String> = None;
        let mut tried = |layer: Layer, bytes: Option<Vec<u8>>| -> Option<(Layer, File, Vec<u8>)> {
            let b = bytes?;
            let text = String::from_utf8_lossy(&b);
            let result = read_text(name, &text).and_then(|original| {
                let Some(twin) = valid_twin.filter(|_| layer != Layer::Pristine) else { return Ok(original) };
                let mut owner: toml::Value = toml::from_str(&text).map_err(|e| e.to_string())?;
                let pristine: toml::Value = toml::from_str(twin).map_err(|e| e.to_string())?;
                let mut additions = Vec::new();
                fill_tables(&mut owner, &pristine, "", &mut additions);
                if additions.is_empty() {
                    return Ok(original);
                }
                let file: File = owner.try_into().map_err(|e: toml::de::Error| e.to_string())?;
                let label = format!("{name}{ext}");
                validate::check(&label, name, &file, &safety::Table::current())?;
                filled = additions;
                Ok(file)
            });
            match result {
                Ok(f) => Some((layer, f, b)),
                Err(e) => {
                    first_err.get_or_insert(e);
                    None
                }
            }
        };
        let lkg_bytes = lkg.as_ref().and_then(|d| std::fs::read(d.join(&file)).ok());
        let picked = tried(Layer::Edited, edited_bytes)
            .or_else(|| tried(Layer::Lkg, lkg_bytes))
            .or_else(|| tried(Layer::Pristine, twin_bytes.clone()));
        match picked {
            Some((layer, f, bytes)) => {
                if let Some(e) = &first_err {
                    reg.notices.push(defaults::render("harness.notice_fallback", &[("name", name), ("layer", &layer.code()), ("detail", e)]));
                }
                if !filled.is_empty() {
                    reg.notices.push(defaults::render("harness.notice_filled", &[("name", name), ("sections", &filled.join(", "))]));
                }
                // the edited copy validated: keep it as the last-known-good one (only when it changed)
                if keep_lkg
                    && layer == Layer::Edited
                    && let Some(d) = &lkg
                    && std::fs::read(d.join(&file)).ok().as_deref() != Some(bytes.as_slice())
                {
                    crate::discard::harmless(std::fs::create_dir_all(d).and_then(|_| std::fs::write(d.join(&file), &bytes))); // keep: a copy that cannot be kept only loses the fallback
                }
                // trust is judged on the bytes actually used: a broken edited file that fell back to its twin is the twin
                let pristine_identical = layer == Layer::Pristine || twin_bytes.as_deref() == Some(bytes.as_slice());
                reg.harnesses.push(Harness { name: name.clone(), file: f, layer, sha256: sha256_hex(&bytes), pristine_identical, rejected: first_err });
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
    let (edited, pristine) = dirs(root);
    let mut out = Vec::new();
    let both = [edited, pristine];
    for (i, d) in both.iter().enumerate() {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            out.push((i as u8, e.file_name().to_string_lossy().into_owned(), t, m.len()));
        }
    }
    out.sort();
    out
}

static CACHE: Mutex<Option<(Key, Arc<Registry>)>> = Mutex::new(None);

/// The harnesses of the plugin at `root`, cached until the defaults reload or a harness file changes.
pub fn current_for(root: &Path, lkg_base: Option<&Path>) -> Arc<Registry> {
    let key: Key = (defaults::generation(), root.to_path_buf(), lkg_base.map(Path::to_path_buf), fingerprint(root));
    if let Ok(g) = CACHE.lock()
        && let Some((k, reg)) = g.as_ref()
        && *k == key
    {
        return reg.clone();
    }
    let reg = Arc::new(load_from(root, lkg_base));
    for n in &reg.notices {
        crate::health::log_event(defaults::text("harness.notice_event"), defaults::text("harness.notice_code"), n);
    }
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((key, reg.clone()));
    }
    reg
}

/// The harnesses of the running plugin. Empty before the defaults are loaded.
pub fn current() -> Arc<Registry> {
    match defaults::root() {
        Some(root) => current_for(&root, bootstrap::lkg_dir().as_deref()),
        None => Arc::new(Registry::default()),
    }
}

#[cfg(test)]
mod tests;
