//! Raw bytes shared only while one worker evaluates one event. Different
//! checks retain their own clipping, row filters and JSON semantics. Cache
//! only ranges actually requested within the configured suffix, so a reverse
//! scan that stops early never pulls in a whole transcript window.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};

thread_local! {
    static EVENT: RefCell<Option<Tail>> = const { RefCell::new(None) };
}

struct Tail {
    file: Metadata,
    start: u64,
    // Disjoint intervals indexed by absolute offset. A hit can span several
    // blocks when callers use different buffers or scan in opposite directions.
    blocks: BTreeMap<u64, Box<[u8]>>,
}

struct Restore(Option<Tail>);

impl Drop for Restore {
    fn drop(&mut self) {
        EVENT.set(self.0.take());
    }
}

/// Run the dispatch loop with a fresh byte cache. Restore the outer context
/// on return or unwind. Older plugins without the setting use plain reads.
pub fn during<T>(path: Option<&str>, run: impl FnOnce() -> T) -> T {
    let tail = path.and_then(|p| {
        if !crate::defaults::has("transcript.request_cache_bytes") {
            return None;
        }
        let cap = crate::defaults::num("transcript.request_cache_bytes");
        if cap == 0 {
            return None;
        }
        let file = std::fs::metadata(p).ok().filter(Metadata::is_file)?;
        Some(Tail { start: file.len().saturating_sub(cap), file, blocks: BTreeMap::new() })
    });
    let _restore = Restore(EVENT.replace(tail));
    run()
}

impl Tail {
    fn matches(&self, m: &Metadata) -> bool {
        let a = &self.file;
        a.dev() == m.dev()
            && a.ino() == m.ino()
            && a.len() == m.len()
            && (a.mtime(), a.mtime_nsec(), a.ctime(), a.ctime_nsec()) == (m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
    }

    fn fill(&mut self, f: &File, mut at: u64, mut out: &mut [u8]) -> io::Result<u64> {
        let mut fetched = 0;
        if at < self.start {
            let n = (self.start - at).min(out.len() as u64) as usize;
            let (prefix, rest) = out.split_at_mut(n);
            f.read_exact_at(prefix, at)?;
            at += n as u64;
            fetched += n as u64;
            out = rest;
        }
        while !out.is_empty() {
            if let Some((&start, block)) = self.blocks.range(..=at).next_back()
                && let Some(bytes) = block.get((at - start) as usize..).filter(|v| !v.is_empty())
            {
                let n = bytes.len().min(out.len());
                let (dest, rest) = out.split_at_mut(n);
                dest.copy_from_slice(bytes.split_at(n).0);
                at += n as u64;
                out = rest;
            } else {
                let next = self.blocks.range(at..).next().map_or(self.file.len(), |(&k, _)| k);
                let n = (next - at).min(out.len() as u64) as usize;
                let (missing, rest) = out.split_at_mut(n);
                f.read_exact_at(missing, at)?;
                self.blocks.insert(at, Box::from(&*missing));
                fetched += n as u64;
                at += n as u64;
                out = rest;
            }
        }
        Ok(fetched)
    }
}

/// Fill a reader's buffer and return only the bytes fetched from the file.
/// A replacement, append, truncate or changed timestamp bypasses the snapshot.
pub fn read_at(f: &File, at: u64, out: &mut [u8]) -> io::Result<u64> {
    EVENT.with_borrow_mut(|slot| {
        if let Some(tail) = slot
            && at.saturating_add(out.len() as u64) <= tail.file.len()
            && tail.matches(&f.metadata()?)
        {
            return tail.fill(f, at, out);
        }
        f.read_exact_at(out, at)?;
        Ok(out.len() as u64)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // a failed fixture is a test failure
    use super::*;
    use std::io::Write;

    #[test]
    fn digest_then_content_fetches_each_byte_once() {
        let path = crate::testtmp::path(format!("digest-shared-{}", std::process::id()));
        std::fs::write(&path, b"abcdef").unwrap();
        let file = File::open(&path).unwrap();
        during(path.to_str(), || {
            let _ = crate::transcript::jsonl::take_digest_read();
            let hash = crate::transcript::jsonl::digest_at(&file, 1, 3).unwrap();
            let mut full = [0; 6];
            assert_eq!(read_at(&file, 0, &mut full).unwrap(), 3);
            assert_eq!(&full, b"abcdef");
            assert_eq!(crate::transcript::jsonl::digest_at(&file, 1, 3), Some(hash));
            assert_eq!(crate::transcript::jsonl::take_digest_read(), 3);
        });
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_share_only_unchanged_bytes_of_one_event() {
        let path = crate::testtmp::path(format!("shared-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        let f = File::open(&path).unwrap();
        let read = |offset, expected: &[u8]| {
            let mut out = vec![0; expected.len()];
            let fetched = read_at(&f, offset, &mut out).unwrap();
            assert_eq!(out, expected);
            fetched
        };
        during(path.to_str(), || {
            assert_eq!(read(6, b"678"), 3);
            assert_eq!(read(2, b"234"), 3);
            assert_eq!(read(0, b"0123456789"), 4);
            during(None, || assert_eq!(read(1, b"12"), 2));
            assert_eq!(read(0, b"0123456789"), 0);
            std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"x").unwrap();
            assert_eq!(read(9, b"9x"), 2);
            std::fs::write(&path, b"abc").unwrap();
            assert_eq!(read(0, b"abc"), 3);
        });
        during(path.to_str(), || assert_eq!(read(0, b"abc"), 3));
        assert_eq!(read(0, b"abc"), 3);
        std::fs::remove_file(path).unwrap();
    }
}
