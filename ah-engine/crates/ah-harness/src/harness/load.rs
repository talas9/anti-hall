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
    /// sha256 (hex) of the bytes of the copy used (what the owner trusts).
    pub sha256: String,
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
    /// One line per fallback or disabled file.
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

/// A manifest-verified shipped source of harness `name`, parsed and validated.
pub fn pristine_twin(name: &str) -> Option<File> {
    let root = defaults::root()?;
    let rel = Path::new(defaults::text("harness.dir")).join(format!("{name}{}", defaults::text("harness.file_ext")));
    let bytes = defaults::Manifest::load(&root)?.read_fallback(rel.to_str()?)?;
    read_text(name, &String::from_utf8_lossy(&bytes)).ok()
}

/// Parse and validate one file's text as harness `name`.
pub fn read_text(name: &str, text: &str) -> Result<File, String> {
    let file_label = format!("{name}{}", defaults::text("harness.file_ext"));
    let f: File = toml::from_str(text).map_err(|e| defaults::render("harness.err_parse", &[("file", &file_label), ("detail", &e.message())]))?;
    validate::check(&file_label, name, &f, &safety::Table::current())?;
    Ok(f)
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

fn load_impl(root: &Path, lkg_base: Option<&Path>, keep_lkg: bool) -> Registry {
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
        let twin_bytes = manifest.as_ref().and_then(|m| verified_twin_bytes(m, &rel));
        let mut first_err: Option<String> = None;
        let mut tried = |layer: Layer, bytes: Option<Vec<u8>>| -> Option<(Layer, File, Vec<u8>)> {
            let b = bytes?;
            match read_text(name, &String::from_utf8_lossy(&b)) {
                Ok(f) => Some((layer, f, b)),
                Err(e) => {
                    first_err.get_or_insert(e);
                    None
                }
            }
        };
        let lkg_bytes = lkg.as_ref().and_then(|d| std::fs::read(d.join(&file)).ok());
        let picked = tried(Layer::Edited, edited_bytes).or_else(|| tried(Layer::Lkg, lkg_bytes)).or_else(|| tried(Layer::Pristine, twin_bytes));
        match picked {
            Some((layer, f, bytes)) => {
                if let Some(e) = &first_err {
                    reg.notices.push(defaults::render("harness.notice_fallback", &[("name", name), ("layer", &layer.code()), ("detail", e)]));
                }
                // the edited copy validated: keep it as the last-known-good one (only when it changed)
                if keep_lkg
                    && layer == Layer::Edited
                    && let Some(d) = &lkg
                    && std::fs::read(d.join(&file)).ok().as_deref() != Some(bytes.as_slice())
                {
                    crate::discard::harmless(std::fs::create_dir_all(d).and_then(|_| std::fs::write(d.join(&file), &bytes))); // keep: a copy that cannot be kept only loses the fallback
                }
                // The manifest vouches for the loaded bytes independently of any surviving overlay twin.
                let pristine_identical = manifest.as_ref().is_some_and(|m| m.matches(&rel, &bytes));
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
    let edited = dirs(root).0;
    let mut paths: Vec<(u8, PathBuf)> = std::fs::read_dir(&edited).into_iter().flatten().flatten().map(|e| (0, e.path())).collect();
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
