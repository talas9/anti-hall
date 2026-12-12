//! The save folder of a closed checkout: ignored files copied at their own paths and compared byte for byte, and the submodules moved out
//! while the host removes the checkout. Folders and files are readable by the owner alone. No file content is ever printed or logged.
use crate::defaults;
use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

const OWNER_DIR: u32 = 0o700;
const OWNER_FILE: u32 = 0o600;

/// Create `dir` and its missing parents for the owner alone.
pub(super) fn private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(OWNER_DIR).create(dir)
}

fn entries(dir: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut names = fs::read_dir(dir)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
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
        fs::copy(from, to)?;
        fs::set_permissions(to, fs::Permissions::from_mode((m.permissions().mode() & OWNER_DIR) | OWNER_FILE))?;
    }
    // a socket or a pipe holds no data
    Ok(())
}

fn same(a: &Path, b: &Path) -> io::Result<bool> {
    let (ma, mb) = (fs::symlink_metadata(a)?, fs::symlink_metadata(b));
    if !(ma.is_dir() || ma.is_file() || ma.file_type().is_symlink()) {
        return Ok(true);
    }
    let mb = mb?;
    if ma.is_dir() && mb.is_dir() {
        for n in entries(a)? {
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
    let (mut x, mut y) = (BufReader::new(File::open(a)?), BufReader::new(File::open(b)?));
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

/// Submodules moved out of a checkout: `(where it was, where it is)`. A checked-out one leaves an empty folder, as before its first checkout.
#[derive(Debug, Default)]
pub(super) struct Aside(Vec<(PathBuf, PathBuf)>);

impl Aside {
    /// Move the submodules `subs` of `root` and their git data `modules` into `to`. On a failure everything is moved back.
    pub fn take(root: &Path, to: &Path, subs: &[String], modules: Option<&Path>) -> io::Result<Aside> {
        let mut aside = Aside::default();
        let moved = (|| {
            private_dir(to)?;
            if let Some(m) = modules {
                let dest = to.join(defaults::text("harness.retire_modules_dir"));
                fs::rename(m, &dest)?;
                aside.0.push((m.to_path_buf(), dest));
            }
            for (n, s) in subs.iter().enumerate() {
                let (from, dest) = (root.join(s), to.join(n.to_string()));
                fs::rename(&from, &dest)?;
                aside.0.push((from.clone(), dest));
                fs::create_dir(&from)?;
            }
            Ok(())
        })();
        match moved {
            Ok(()) => Ok(aside),
            Err(e) => {
                aside.back()?;
                Err(e)
            }
        }
    }

    /// Move everything back to where it was.
    pub fn back(&mut self) -> io::Result<()> {
        while let Some((was, is)) = self.0.last() {
            if was.is_dir() {
                fs::remove_dir(was)?; // only the empty folder left in its place: a folder that holds anything fails here
            }
            fs::rename(is, was)?;
            self.0.pop();
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The checkout is gone: delete the moved submodules (each was clean, saved and on its remote), but keep the git data when `keep_data`.
    pub fn drop_moved(&mut self, keep_data: bool) -> io::Result<Option<PathBuf>> {
        let mut kept = None;
        for (_, is) in std::mem::take(&mut self.0) {
            if keep_data && is.file_name().is_some_and(|n| n == defaults::text("harness.retire_modules_dir")) {
                kept = Some(is);
            } else {
                fs::remove_dir_all(is)?;
            }
        }
        Ok(kept)
    }
}
