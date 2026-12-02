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
    /// sha256 (hex) of the EDITED file's bytes when it exists (what the owner trusts), else of the copy used.
    pub sha256: String,
    /// Whether the edited file is byte-identical to its pristine twin (no twin: false).
    pub pristine_identical: bool,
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

/// Parse and validate one file's text as harness `name`.
pub fn read_text(name: &str, text: &str) -> Result<File, String> {
    let file_label = format!("{name}{}", defaults::text("harness.file_ext"));
    let f: File = toml::from_str(text).map_err(|e| defaults::render("harness.err_parse", &[("file", &file_label), ("detail", &e.message())]))?;
    validate::check(&file_label, name, &f, &safety::Table::current())?;
    Ok(f)
}

/// Load every harness of the plugin at `root`. `lkg_base` is the engine's last-known-good directory (none: no such layer).
pub fn load_from(root: &Path, lkg_base: Option<&Path>) -> Registry {
    let (edited, pristine) = dirs(root);
    let ext = defaults::text("harness.file_ext");
    let lkg = lkg_base.map(|b| lkg_dir(b, root));
    let mut reg = Registry::default();
    for name in names_in(&edited).union(&names_in(&pristine)) {
        let file = format!("{name}{ext}");
        let edited_bytes = std::fs::read(edited.join(&file)).ok();
        let twin_bytes = std::fs::read(pristine.join(&file)).ok();
        let pristine_identical = matches!((&edited_bytes, &twin_bytes), (Some(a), Some(b)) if a == b);
        let trust_hash = sha256_hex(edited_bytes.as_deref().or(twin_bytes.as_deref()).unwrap_or_default());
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
        let picked = tried(Layer::Edited, edited_bytes.clone())
            .or_else(|| tried(Layer::Lkg, lkg_bytes))
            .or_else(|| tried(Layer::Pristine, twin_bytes.clone()));
        match picked {
            Some((layer, f, bytes)) => {
                if let Some(e) = first_err {
                    reg.notices.push(defaults::render("harness.notice_fallback", &[("name", name), ("layer", &layer.code()), ("detail", &e)]));
                }
                // the edited copy validated: keep it as the last-known-good one (only when it changed)
                if layer == Layer::Edited
                    && let Some(d) = &lkg
                    && std::fs::read(d.join(&file)).ok().as_deref() != Some(bytes.as_slice())
                {
                    crate::discard::harmless(std::fs::create_dir_all(d).and_then(|_| std::fs::write(d.join(&file), &bytes))); // keep: a copy that cannot be kept only loses the fallback
                }
                reg.harnesses.push(Harness { name: name.clone(), file: f, layer, sha256: trust_hash, pristine_identical });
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

static CACHE: Mutex<Option<(u64, PathBuf, Arc<Registry>)>> = Mutex::new(None);

/// The harnesses of the running plugin (reloaded when the defaults reload). Empty before the defaults are loaded.
pub fn current() -> Arc<Registry> {
    let Some(root) = defaults::root() else { return Arc::new(Registry::default()) };
    let generation = defaults::generation();
    if let Ok(g) = CACHE.lock()
        && let Some((gen_seen, r, reg)) = g.as_ref()
        && *gen_seen == generation
        && *r == root
    {
        return reg.clone();
    }
    let reg = Arc::new(load_from(&root, bootstrap::lkg_dir().as_deref()));
    for n in &reg.notices {
        crate::health::log_event("harness_notice", "harness", n);
    }
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((generation, root, reg.clone()));
    }
    reg
}

#[cfg(test)]
mod tests;
