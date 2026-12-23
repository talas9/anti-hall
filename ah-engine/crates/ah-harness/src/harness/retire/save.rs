//! The save folder of a closed checkout: ignored files copied at their own paths and compared byte for byte, and the submodules moved out
//! while the host removes the checkout. Folders and files are readable by the owner alone. No file content is ever printed or logged.
use crate::defaults;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const OWNER_DIR: u32 = 0o700;
const OWNER_FILE: u32 = 0o600;

/// Create `dir` and its missing parents for the owner alone.
pub(super) fn private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(OWNER_DIR).create(dir)
}

/// Claim a new folder exclusively. A concurrent close must never own the same cleanup path.
pub(super) fn claim(dir: &Path, folder: &Path) -> io::Result<()> {
    private_dir(dir)?;
    DirBuilder::new().mode(OWNER_DIR).create(folder)
}

fn entries(dir: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut names = crate::fsgate::read_dir(dir)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

/// Files and bytes under the listed paths.
pub(super) fn measure(root: &Path, rels: &[String]) -> io::Result<(u64, u64)> {
    fn add(p: &Path, sum: &mut (u64, u64)) -> io::Result<()> {
        let m = fs::symlink_metadata(p)?;
        if m.is_dir() {
            for n in entries(p)? {
                add(&p.join(n), sum)?;
            }
        } else {
            *sum = (sum.0 + 1, sum.1 + m.len());
        }
        Ok(())
    }
    let mut sum = (0, 0);
    for r in rels {
        add(&root.join(r), &mut sum)?;
    }
    Ok(sum)
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(from)?;
    if m.is_dir() {
        private_dir(to)?;
        for n in entries(from)? {
            copy(&from.join(&n), &to.join(&n))?;
        }
    } else if m.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else if m.is_file() {
        // T-1181: the copy opens its source; a blocked one is refused before it is opened
        if let Some(b) = crate::fsgate::blocked(from) {
            return Err(b.into());
        }
        fs::copy(from, to)?;
        fs::set_permissions(to, fs::Permissions::from_mode((m.permissions().mode() & OWNER_DIR) | OWNER_FILE))?;
    } else {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn same(a: &Path, b: &Path) -> io::Result<bool> {
    let (ma, mb) = (fs::symlink_metadata(a)?, fs::symlink_metadata(b));
    if !(ma.is_dir() || ma.is_file() || ma.file_type().is_symlink()) {
        return Ok(false);
    }
    let mb = mb?;
    if ma.is_dir() && mb.is_dir() {
        let names = entries(a)?;
        if names != entries(b)? {
            return Ok(false);
        }
        for n in names {
            if !same(&a.join(&n), &b.join(&n))? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if ma.file_type().is_symlink() && mb.file_type().is_symlink() {
        return Ok(fs::read_link(a)? == fs::read_link(b)?);
    }
    if !(ma.is_file() && mb.is_file() && ma.len() == mb.len()) {
        return Ok(false);
    }
    let (mut x, mut y) = (BufReader::new(crate::fsgate::open(a)?), BufReader::new(crate::fsgate::open(b)?));
    loop {
        let (p, q) = (x.fill_buf()?, y.fill_buf()?);
        let n = p.len().min(q.len());
        if n == 0 {
            return Ok(p.is_empty() && q.is_empty());
        }
        if !p.iter().zip(q).all(|(a, b)| a == b) {
            return Ok(false);
        }
        x.consume(n);
        y.consume(n);
    }
}

/// Whether every listed path has an identical copy in `to`.
pub(super) fn verified(root: &Path, to: &Path, rels: &[String]) -> io::Result<bool> {
    for r in rels {
        if !same(&root.join(r), &to.join(r))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Copy the listed paths of `root` to the same places under `to`.
pub(super) fn copy_all(root: &Path, to: &Path, rels: &[String]) -> io::Result<()> {
    for r in rels {
        let dest = to.join(r.trim_end_matches('/'));
        if let Some(parent) = dest.parent() {
            private_dir(parent)?;
        }
        copy(&root.join(r.trim_end_matches('/')), &dest)?;
    }
    Ok(())
}

/// Capture a tree before the last local checks. Renaming its root changes that directory's ctime,
/// but not the identity, contents or change times of its entries (including open files written after the move).
fn stamp(root: &Path) -> io::Result<ring::digest::Digest> {
    fn visit(p: &Path, hash: &mut ring::digest::Context) -> io::Result<()> {
        for name in entries(p)? {
            let path = p.join(&name);
            let m = fs::symlink_metadata(&path)?;
            hash.update(name.as_encoded_bytes());
            hash.update(&[0]);
            for n in [m.dev(), m.ino(), m.mode() as u64, m.len(), m.ctime() as u64, m.ctime_nsec() as u64, m.mtime() as u64, m.mtime_nsec() as u64] {
                hash.update(&n.to_le_bytes());
            }
            if m.is_dir() {
                visit(&path, hash)?;
            }
        }
        hash.update(&[0]);
        Ok(())
    }
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let m = fs::symlink_metadata(root)?;
    if !m.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    hash.update(&m.dev().to_le_bytes());
    hash.update(&m.ino().to_le_bytes());
    visit(root, &mut hash)?;
    Ok(hash.finish())
}

/// The journal belongs to the retirement even if a later rename or restore fails.
#[derive(Debug, Default)]
pub(super) struct Aside {
    moves: Vec<(PathBuf, PathBuf, ring::digest::Digest)>,
    moved: usize,
}

impl Aside {
    pub fn plan(root: &Path, to: &Path, subs: &[String], modules: Option<&Path>) -> io::Result<Self> {
        let mut moves = Vec::new();
        if let Some(m) = modules {
            moves.push((m.to_owned(), to.join(defaults::text("harness.retire_modules_dir")), stamp(m)?));
        }
        for (n, s) in subs.iter().enumerate() {
            let from = root.join(s);
            moves.push((from.clone(), to.join(n.to_string()), stamp(&from)?));
        }
        Ok(Self { moves, moved: 0 })
    }

    pub fn take(&mut self, to: &Path, has_modules: bool) -> io::Result<()> {
        private_dir(to)?;
        for (from, dest, before) in &self.moves {
            if stamp(from)?.as_ref() != before.as_ref() || dest.try_exists()? {
                return Err(io::ErrorKind::InvalidData.into());
            }
            // T-1181: a write never runs on a helper: a blocked source is refused first
            if let Some(b) = crate::fsgate::blocked(from) {
                return Err(b.into());
            }
            fs::rename(from, dest)?;
            self.moved += 1;
            if !has_modules || self.moved > 1 {
                fs::create_dir(from)?;
            }
        }
        self.unchanged()
    }

    fn unchanged(&self) -> io::Result<()> {
        for (_, path, before) in self.moves.get(..self.moved).ok_or(io::ErrorKind::InvalidData)? {
            if stamp(path)?.as_ref() != before.as_ref() {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Ok(())
    }

    pub fn back(&mut self) -> io::Result<()> {
        while self.moved > 0 {
            let (was, is, _) = self.moves.get(self.moved - 1).ok_or(io::ErrorKind::InvalidData)?;
            // T-1181: as in `take`: where it goes back to is asked first, before its placeholder is touched
            if let Some(b) = was.parent().and_then(crate::fsgate::blocked) {
                return Err(b.into());
            }
            match fs::symlink_metadata(was) {
                Ok(m) if m.is_dir() => fs::remove_dir(was)?, // only an empty placeholder
                Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            fs::rename(is, was)?;
            self.moved -= 1;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.moved == 0
    }

    /// Check the entire group before deleting anything. An edit or unreadable tree keeps the group together.
    pub fn drop_moved(&mut self, keep_data: bool) -> io::Result<Option<PathBuf>> {
        self.unchanged()?;
        let mut kept = None;
        for (_, is, _) in self.moves.get(..self.moved).ok_or(io::ErrorKind::InvalidData)? {
            if keep_data && is.file_name().is_some_and(|n| n == defaults::text("harness.retire_modules_dir")) {
                kept = Some(is.clone());
            } else {
                fs::remove_dir_all(is)?;
            }
        }
        Ok(kept)
    }
}
