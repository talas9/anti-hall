//! The crash note (`files.crash_breadcrumb`): what the daemon was doing last, so an abort or SIGSEGV can be reported with context at the
//! next start. It is written at every request and job, so a write must never wait on the directory (T-1212: creating and renaming a file
//! per request took over a second at times, and the request's checks were then cut for time). One file handle is held and each note is one
//! positioned write of a record of `health.crash_note_bytes`: a JSON object padded with spaces, so a shorter note leaves nothing of a
//! longer one and any JSON reader parses it. The bytes are in the page cache when the write returns and so survive the death of the
//! process, not a power cut. A torn record does not parse and reads as no context.
use crate::defaults;
use serde_json::json;
use std::fs::File;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};

/// What the process was doing when the note was written.
#[derive(Clone, Copy, Default)]
pub struct Note<'a> {
    /// Kind of the request (its first word on the wire), or `job`.
    pub request: &'a str,
    /// Hook event name.
    pub event: &'a str,
    /// Check id, or the name of the scheduled job.
    pub check: &'a str,
    /// Seconds since the daemon started.
    pub uptime_s: u64,
}

/// The daemon's last sampled footprint, KB (0 = not sampled yet).
static FOOTPRINT_KB: AtomicU64 = AtomicU64::new(0);

/// Take the footprint the next notes carry. Called at start and by the watchdog, never by a request.
pub fn sample_footprint() {
    FOOTPRINT_KB.store(crate::limits::footprint_kb().unwrap_or(0), Relaxed);
}

/// The file behind the held handle.
struct Held {
    path: PathBuf,
    file: Arc<File>,
    dev: u64,
    ino: u64,
    len: usize,
}

impl Held {
    /// Whether `path` still names the open file, and the file is one record of this length.
    fn is_current(&self, path: &Path, len: usize) -> bool {
        self.len == len && self.path == path && std::fs::symlink_metadata(path).is_ok_and(|m| (m.dev(), m.ino(), m.len()) == (self.dev, self.ino, len as u64))
    }
}

/// The one writer of a note file, shared by every thread that writes it. The last writer wins.
struct Writer(Mutex<Option<Held>>);

static WRITER: Writer = Writer::new();

/// Write `note` over the previous one.
pub(crate) fn write(path: &Path, note: &Note<'_>) {
    let kb = Some(FOOTPRINT_KB.load(Relaxed)).filter(|kb| *kb > 0);
    let rec = record(note, crate::health::now_ms(), kb, defaults::num("health.crash_note_bytes") as usize);
    crate::discard::logged("crash_breadcrumb_write", WRITER.put(path, &rec));
}

impl Writer {
    const fn new() -> Writer {
        Writer(Mutex::new(None))
    }

    fn held(&self) -> MutexGuard<'_, Option<Held>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Put `rec` in the file at `path`: over the previous record, or as a new file when there is no handle on the one `path` names.
    fn put(&self, path: &Path, rec: &str) -> io::Result<()> {
        let file = {
            let mut held = self.held();
            match held.as_ref().filter(|h| h.is_current(path, rec.len())) {
                Some(h) => h.file.clone(),
                None => {
                    *held = None;
                    *held = Some(create(path, rec)?);
                    return Ok(());
                }
            }
        };
        // outside the lock: a write that waits for the disk holds up nobody but the kernel's own order of writes to this file
        let started = std::time::Instant::now();
        let done = file.write_all_at(rec.as_bytes(), 0);
        crate::web::io::path_op(path, rec.len() as u64, done.is_ok(), true, Some(started.elapsed().as_micros() as u64));
        if done.is_err() {
            let mut held = self.held();
            if held.as_ref().is_some_and(|h| Arc::ptr_eq(&h.file, &file)) {
                *held = None; // the next note starts over with a new file
            }
        }
        done
    }
}

/// A new file holding `rec`, renamed over whatever is at `path` (an older build's longer note, a link), and the handle on it.
fn create(path: &Path, rec: &str) -> io::Result<Held> {
    let style = crate::atomic::Style { skip_sync: true, ..crate::atomic::Style::default() };
    crate::atomic::write_styled(path, rec, style)?;
    let file = File::options().write(true).open(path)?;
    let m = file.metadata()?;
    Ok(Held { path: path.to_path_buf(), file: Arc::new(file), dev: m.dev(), ino: m.ino(), len: rec.len() })
}

/// `note` as one JSON object of exactly `size` bytes. Texts that do not fit are shortened; the numbers always fit
/// (`health.crash_note_bytes` has a minimum).
fn record(note: &Note<'_>, ts: u64, footprint_kb: Option<u64>, size: usize) -> String {
    let object = |request: &str, event: &str, check: &str| {
        json!({
            "ts": ts,
            "pid": std::process::id(),
            "request": request,
            "event": event,
            "check": check,
            "uptime_s": note.uptime_s,
            "memory": {"footprint_kb": footprint_kb},
        })
        .to_string()
    };
    let mut room = size.saturating_sub(object("", "", "").len());
    // the shortest text first, so what it leaves of its equal share goes to the longer ones
    let mut texts = [(0, note.request), (1, note.event), (2, note.check)].map(|(i, text)| (i, fit(text, room)));
    texts.sort_by_key(|(_, text)| text.len());
    let mut shares = texts.len();
    for (_, text) in &mut texts {
        *text = fit(text, room / shares);
        room -= text.len();
        shares -= 1;
    }
    texts.sort_by_key(|(i, _)| *i);
    let [(_, request), (_, event), (_, check)] = &texts;
    let mut rec = object(request, event, check);
    // a format width counts characters; the record is a number of bytes
    rec.push_str(&" ".repeat(size.saturating_sub(rec.len())));
    rec
}

/// `text` cut between characters to at most `room` bytes. A character JSON would escape becomes a space, so the text is as long in the
/// record as it is here.
fn fit(text: &str, room: usize) -> String {
    let mut out = String::new();
    for c in text.chars().map(|c| if c.is_control() || c == '"' || c == '\\' { ' ' } else { c }) {
        if out.len() + c.len_utf8() > room {
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const SIZE: usize = 512;

    fn read(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn rec(request: &str, event: &str, check: &str) -> String {
        record(&Note { request, event, check, uptime_s: 7 }, 1, Some(2048), SIZE)
    }

    #[test]
    fn a_note_holds_the_fields_the_crash_report_reads_and_is_padded_with_spaces() {
        let r = rec("D", "Stop", "task-guard");
        let want = json!({"ts": 1, "pid": std::process::id(), "request": "D", "event": "Stop", "check": "task-guard", "uptime_s": 7, "memory": {"footprint_kb": 2048}});
        assert_eq!(serde_json::from_str::<Value>(&r).unwrap(), want);
        assert_eq!(r.len(), SIZE);
        assert!(r.ends_with(' ') && r.trim_end_matches(' ').ends_with('}'), "{r:?}");
        let unknown: Value = serde_json::from_str(&record(&Note::default(), 1, None, SIZE)).unwrap();
        assert!(unknown["memory"]["footprint_kb"].is_null(), "a footprint not sampled yet is unknown, not 0");
    }

    #[test]
    fn a_shorter_note_after_a_longer_one_leaves_nothing_behind_and_keeps_the_file() {
        let d = crate::testkit::TempDir::new("note-shorter");
        let (path, w) = (d.0.join("note.json"), Writer::new());
        w.put(&path, &rec("D", "PreToolUse", &"long-check-name-".repeat(10))).unwrap();
        let ino = std::fs::metadata(&path).unwrap().ino();
        w.put(&path, &rec("S", "", "")).unwrap();
        assert_eq!((read(&path)["request"].as_str(), read(&path)["check"].as_str()), (Some("S"), Some("")));
        let m = std::fs::metadata(&path).unwrap();
        assert_eq!((m.ino(), m.len()), (ino, SIZE as u64), "written in place, no new file");
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 1, "no temporary file is left");
    }

    #[test]
    fn a_longer_note_of_an_older_build_is_replaced_whole() {
        let d = crate::testkit::TempDir::new("note-old");
        let path = d.0.join("note.json");
        std::fs::write(&path, json!({"request": "D", "memory": {"budgets": "x".repeat(SIZE * 4)}}).to_string()).unwrap();
        Writer::new().put(&path, &rec("V", "Stop", "")).unwrap();
        assert_eq!(read(&path)["request"], "V");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), SIZE as u64);
    }

    #[test]
    fn a_replaced_or_removed_file_and_a_new_record_size_are_followed() {
        let d = crate::testkit::TempDir::new("note-replaced");
        let (path, w) = (d.0.join("note.json"), Writer::new());
        w.put(&path, &rec("one", "", "")).unwrap();
        let other = d.0.join("other.json");
        std::fs::write(&other, "{}").unwrap();
        std::fs::rename(&other, &path).unwrap();
        w.put(&path, &rec("two", "", "")).unwrap();
        assert_eq!(read(&path)["request"], "two", "the note is in the file the name points to now");
        std::fs::write(&path, "x".repeat(SIZE * 2)).unwrap();
        w.put(&path, &rec("two again", "", "")).unwrap();
        assert_eq!(read(&path)["request"], "two again", "a file somebody else made longer is replaced");
        std::fs::remove_file(&path).unwrap();
        w.put(&path, &rec("three", "", "")).unwrap();
        assert_eq!(read(&path)["request"], "three");
        w.put(&path, &record(&Note { request: "four", ..Note::default() }, 1, None, SIZE / 2)).unwrap();
        assert_eq!(read(&path)["request"], "four", "nothing of the longer record is left");
    }

    #[test]
    fn two_writers_share_the_file_and_leave_one_whole_note() {
        let d = crate::testkit::TempDir::new("note-two");
        let (path, w) = (d.0.join("note.json"), Writer::new());
        w.put(&path, &rec("first", "", "")).unwrap();
        let ino = std::fs::metadata(&path).unwrap().ino();
        std::thread::scope(|s| {
            for (request, check) in [("D", "a".repeat(200)), ("job", "b".to_string())] {
                let (w, path) = (&w, &path);
                s.spawn(move || {
                    for _ in 0..500 {
                        w.put(path, &rec(request, "", &check)).unwrap();
                    }
                });
            }
        });
        let got = read(&path);
        let pair = (got["request"].as_str().unwrap(), got["check"].as_str().unwrap().chars().next().unwrap());
        assert!([("D", 'a'), ("job", 'b')].contains(&pair), "one writer's whole note: {got}");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), ino, "both wrote through the shared handle");
        w.put(&path, &rec("last", "", "")).unwrap();
        assert_eq!(read(&path)["request"], "last", "the last writer wins");
    }

    #[test]
    fn very_long_fields_are_shortened_and_the_record_stays_valid_json() {
        let long = "x".repeat(100_000);
        let v: Value = serde_json::from_str(&rec(&long, "Stop", &long)).unwrap();
        assert_eq!(v["event"], "Stop", "a short field keeps its text");
        let kept = |k: &str| v[k].as_str().unwrap().len();
        assert!(kept("request") > 100 && kept("request").abs_diff(kept("check")) <= 1, "the long ones share the rest: {v}");
        for text in [long, "\"\\\n\u{1}".repeat(1000)] {
            let r = rec(&text, &text, &text);
            assert_eq!(r.len(), SIZE);
            serde_json::from_str::<Value>(&r).unwrap();
        }
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        // one more leading byte each time, so the cut falls on every byte of the 2, 3 and 4 byte characters
        for pad in 0..12 {
            for c in ["\u{e9}", "\u{20ac}", "\u{1f98a}"] {
                let text = format!("{}{}", "a".repeat(pad), c.repeat(SIZE));
                let r = rec(&text, "", "");
                assert_eq!(r.len(), SIZE);
                let v: Value = serde_json::from_str(&r).unwrap();
                assert!(text.starts_with(v["request"].as_str().unwrap()), "{pad} {c}");
            }
        }
    }

    #[test]
    fn the_smallest_allowed_size_holds_the_largest_numbers() {
        defaults::init().unwrap();
        let min = defaults::get("health.crash_note_bytes").unwrap().min.unwrap() as usize;
        let long = "y".repeat(min);
        let r = record(&Note { request: &long, event: &long, check: &long, uptime_s: u64::MAX }, u64::MAX, Some(u64::MAX), min);
        assert_eq!(r.len(), min);
        assert_eq!(serde_json::from_str::<Value>(&r).unwrap()["uptime_s"], u64::MAX);
    }
}
