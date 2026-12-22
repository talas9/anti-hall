//! Digest store coverage, refresh, byte budgets, single flight and restart snapshots.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report, and E2 exempts tests

use crate::transcript_support::*;
use ah_engine::transcript::store::{Cfg, Store, Unsure};
use ah_engine::transcript::{Cut, agent_state::Part};
use serde_json::json;
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

const W: u64 = u64::MAX;

fn cfg() -> Cfg {
    let mut c = Cfg::from_defaults();
    c.wait = Duration::from_millis(500);
    c
}

fn store(c: Cfg) -> Store {
    Store::with_cfg(c, None)
}

fn file_len(p: &std::path::Path) -> u64 {
    std::fs::metadata(p).unwrap().len()
}

/// A real task-status digest with a unique id and a retained description.
fn status_line(i: usize, pad: usize) -> String {
    jsonl(&[json!({"type":"attachment","attachment":{"type":"task_status","taskId":format!("id-{i:05}"),"status":"running","description":"x".repeat(pad)}})])
}

fn ids(st: &Store, p: &std::path::Path) -> Vec<String> {
    st.with(p, 0, |v| {
        let a = v.agent_digests();
        a.lines
            .iter()
            .chain(a.pending.iter())
            .flat_map(|l| &l.parts)
            .filter_map(|p| match p {
                Part::Att(a) => Some(a.task_id.clone()),
                _ => None,
            })
            .collect()
    })
    .unwrap()
}

#[test]
fn each_byte_is_parsed_once_and_an_unchanged_file_is_not_read() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &status_line(0, 100));
    let st = store(cfg());
    st.with(&f, 0, |_| ()).unwrap();
    let after_cold = st.stats();
    assert_eq!((after_cold.cold_builds, after_cold.refresh_bytes), (1, 0), "a cold build is not an incremental parse");
    st.with(&f, 0, |_| ()).unwrap();
    assert_eq!(st.stats().refresh_bytes, 0, "an unchanged file reads nothing");
    let more: String = (1..=5).map(|i| status_line(i, 100)).collect();
    append(&f, &more);
    st.with(&f, 0, |_| ()).unwrap();
    let s = st.stats();
    assert_eq!((s.refresh_bytes, s.appended_bytes, s.cold_builds), (more.len() as u64, more.len() as u64, 1));
    assert_eq!(ids(&st, &f).len(), 6);
}

#[test]
fn the_buffer_is_fixed_and_no_reader_holds_more_than_buffer_plus_line() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    // lines far longer than the buffer, a few of them longer than a tenth of the cap
    let big = status_line(99, 40_000);
    let body: String = (0..30).map(|i| if i % 5 == 0 { big.clone() } else { status_line(i, 300) }).collect();
    write(&f, &body);
    let mut c = cfg();
    c.read.buf = 4096;
    c.read.max_line = 64 * 1024;
    let bound = (c.read.buf + c.read.max_line) as u64;
    let st = store(c);
    assert_eq!(ids(&st, &f).len(), 30, "lines longer than the buffer are still parsed whole");
    let s = st.stats();
    assert!(s.read_buf_max_bytes >= 4096, "the buffer is counted: {}", s.read_buf_max_bytes);
    assert!(s.read_buf_max_bytes <= bound, "largest reader {} over buffer+line {bound}", s.read_buf_max_bytes);
}

#[test]
fn a_line_over_the_cap_is_skipped_counted_and_makes_its_window_unsure() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let huge = jsonl(&[user_text(&format!("huge {}", "z".repeat(20_000)))]);
    let first: String = (0..3).map(|i| status_line(i, 20)).collect();
    let after: String = (3..6).map(|i| status_line(i, 20)).collect();
    write(&f, &format!("{first}{huge}{after}"));
    let mut c = cfg();
    c.read.max_line = 1000;
    c.read.head = 32;
    let bound = (c.read.buf + c.read.max_line) as u64;
    let st = store(c);
    let r = st.with(&f, 0, |v| (v.unsure_in(W, Cut::Exact), v.check(W, Cut::Exact), v.unsure_in(after.len() as u64, Cut::Exact)));
    let (all_unsure, check, after_unsure) = r.unwrap();
    assert!(all_unsure, "the whole file covers the skipped line");
    assert!(matches!(check, Err(Unsure::Partial { .. })));
    assert!(!after_unsure, "a window that starts after it is answered");
    assert_eq!(ids(&st, &f).len(), 6, "the skipped line gave no digest");
    let s = st.stats();
    assert_eq!(s.oversize_lines, 1);
    assert!(s.partial >= 1);
    assert!(s.read_buf_max_bytes <= bound, "the skipped line never grew a buffer past the cap: {}", s.read_buf_max_bytes);
}

#[test]
fn a_gap_rebuilds_only_the_agent_horizon() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let mut c = cfg();
    c.agent_horizon = 8192;
    let st = store(c);
    write(&f, &status_line(0, 20));
    assert_eq!(ids(&st, &f), ["id-00000"]);
    let before = st.stats().cold_bytes;
    append(&f, &(1..100).map(|i| status_line(i, 500)).collect::<String>());
    st.with(&f, 1, |v| {
        assert_eq!(v.covered_from(), v.size() - 8192);
        assert!(v.unsure_in(W, Cut::Exact));
        assert!(!v.unsure_in(4096, Cut::Exact));
    })
    .unwrap();
    assert_eq!(st.stats().cold_bytes - before, 8192);
    assert_eq!(ids(&st, &f).last().unwrap(), "id-00099");
}

#[test]
fn forgotten_oversize_lines_advance_agent_coverage() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let mut c = cfg();
    c.read.max_line = 1000;
    c.oversize_kept = 1;
    let st = store(c);
    let huge = status_line(1, 2000);
    write(&f, &format!("{huge}{huge}{}", status_line(2, 10)));
    st.with(&f, 0, |v| {
        assert_eq!(v.agent_digests().covered_from, 1);
        assert_eq!(v.oversize(), [huge.len() as u64]);
        assert!(v.bytes() >= v.agent_digests().bytes() + size_of::<u64>());
    })
    .unwrap();
}

#[test]
fn over_the_session_budget_the_oldest_digests_go_and_covered_from_rises() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &(0..100).map(|i| status_line(i, 500)).collect::<String>());
    let mut c = cfg();
    c.agent_budget = 16 * 1024;
    let st = store(c);
    st.with(&f, 0, |v| {
        assert!(v.agent_digests().bytes() <= 16 * 1024, "the session holds {} over its budget", v.bytes());
        assert!(v.covered_from() > 0);
        assert!(v.check(W, Cut::Exact).is_err(), "the whole file is no longer covered");
        let near = file_len(&f) - v.covered_from();
        assert!(v.check(near.saturating_sub(1), Cut::Exact).is_ok(), "the newest part is");
        assert!(!v.agent_digests().lines.is_empty());
    })
    .unwrap();
    assert!(st.stats().partial >= 1);
}

#[test]
fn a_large_append_stays_within_the_session_budget() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &status_line(0, 100));
    let mut c = cfg();
    c.agent_budget = 16 * 1024;
    let st = store(c);
    st.with(&f, 0, |_| ()).unwrap();
    // one refresh now has far more new digests than the budget holds (a long gap, or a snapshot load)
    let more: String = (1..=200).map(|i| status_line(i, 500)).collect();
    std::fs::OpenOptions::new().append(true).open(&f).unwrap().write_all(more.as_bytes()).unwrap();
    st.with(&f, 1, |v| {
        assert!(v.agent_digests().bytes() <= 16 * 1024, "the session holds {} over its budget after one big append", v.bytes());
        assert!(v.covered_from() > 0);
    })
    .unwrap();
    assert_eq!(st.stats().bytes, st.with(&f, 2, |v| v.bytes() as u64).unwrap());
}

#[test]
fn eviction_during_a_waiting_or_refreshing_request_neither_leaks_bytes_nor_splits_the_flight() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &(0..30).map(|j| status_line(j, 400)).collect::<String>());
    let mut c = cfg();
    c.wait = Duration::from_secs(5);
    let st = Arc::new(store(c));
    let (s2, f2) = (st.clone(), f.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        s2.with(&f2, 0, |_| {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        })
        .unwrap();
    });
    rx.recv().unwrap();
    let (s3, f3) = (st.clone(), f.clone());
    let waiter = std::thread::spawn(move || s3.with(&f3, 1, |_| ()).unwrap());
    std::thread::sleep(Duration::from_millis(80));
    st.shrink(0); // the memory registry's recycle, with one request in flight and one waiting
    holder.join().unwrap();
    waiter.join().unwrap();
    assert_eq!(st.stats().cold_builds, 1, "one flight per path: the eviction never opened a second session");
    st.shrink(0);
    let s = st.stats();
    assert_eq!((s.sessions, s.bytes), (0, 0), "the byte count must follow the map: {s:?}");
}

#[test]
fn every_waiter_on_a_retired_flight_moves_on_at_once() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &(0..30).map(|j| status_line(j, 400)).collect::<String>());
    let mut c = cfg();
    c.wait = Duration::from_millis(1500);
    let st = Arc::new(store(c));
    let (s2, f2) = (st.clone(), f.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        s2.with(&f2, 0, |_| {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        })
        .unwrap();
    });
    rx.recv().unwrap();
    let waiters: Vec<_> = (0..2)
        .map(|_| {
            let (s, f) = (st.clone(), f.clone());
            std::thread::spawn(move || {
                let t0 = std::time::Instant::now();
                s.with(&f, 1, |_| ()).unwrap();
                t0.elapsed()
            })
        })
        .collect();
    std::thread::sleep(Duration::from_millis(100));
    st.drop_session(&f); // the holder's slot leaves the map with both waiters asleep on it
    holder.join().unwrap();
    for w in waiters {
        let took = w.join().unwrap();
        assert!(took < Duration::from_millis(1000), "a waiter slept {took:?} on a retired slot (wait is 1500 ms)");
    }
}

#[test]
fn ending_a_session_during_its_refresh_releases_its_bytes() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &(0..30).map(|j| status_line(j, 400)).collect::<String>());
    let st = Arc::new(store(cfg()));
    let (s2, f2) = (st.clone(), f.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        s2.with(&f2, 0, |_| {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(200));
        })
        .unwrap();
    });
    rx.recv().unwrap();
    st.drop_session(&f);
    holder.join().unwrap();
    let s = st.stats();
    assert_eq!((s.sessions, s.bytes), (0, 0), "{s:?}");
}

#[test]
fn over_the_global_budget_the_least_recently_used_session_is_evicted() {
    let t = Tmp::new("ts");
    let mut c = cfg();
    c.global_budget = 40 * 1024;
    let st = store(c);
    let files: Vec<_> = (0..4)
        .map(|i| {
            let f = t.path(&format!("s{i}.jsonl"));
            write(&f, &(0..30).map(|j| status_line(j, 400)).collect::<String>());
            f
        })
        .collect();
    for (i, f) in files.iter().enumerate() {
        st.with(f, i as u64, |_| ()).unwrap();
    }
    let s = st.stats();
    assert!(s.bytes as usize <= 40 * 1024, "all sessions hold {} over the global budget", s.bytes);
    assert!(s.evictions >= 1 && s.sessions < 4, "{s:?}");
    // the newest session is the one kept
    let before = st.stats().cold_builds;
    st.with(&files[3], 9, |_| ()).unwrap();
    assert_eq!(st.stats().cold_builds, before, "the most recently used session was not evicted");
}

#[test]
fn the_session_cap_and_the_idle_ttl_drop_sessions() {
    let t = Tmp::new("ts");
    let mut c = cfg();
    c.max_sessions = 2;
    c.idle_ttl_ms = 1000;
    let st = store(c);
    let files: Vec<_> = (0..3)
        .map(|i| {
            let f = t.path(&format!("s{i}.jsonl"));
            write(&f, &status_line(i, 10));
            f
        })
        .collect();
    st.with(&files[0], 1, |_| ()).unwrap();
    st.with(&files[1], 2, |_| ()).unwrap();
    st.with(&files[2], 3, |_| ()).unwrap();
    assert_eq!(st.stats().sessions, 2, "the cap holds");
    st.with(&files[2], 5000, |_| ()).unwrap();
    assert_eq!(st.stats().sessions, 1, "idle sessions went after the TTL");
}

#[test]
fn a_truncated_rotated_or_rewritten_file_is_rebuilt() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &(0..10).map(|i| status_line(i, 50)).collect::<String>());
    let st = store(cfg());
    assert_eq!(ids(&st, &f).len(), 10);
    // truncated
    write(&f, &(0..3).map(|i| status_line(i + 100, 50)).collect::<String>());
    assert_eq!(ids(&st, &f).len(), 3);
    // rotated: a different file (inode) at the same path, longer than the old one
    let other = t.path("new.jsonl");
    write(&other, &(0..8).map(|i| status_line(i + 200, 50)).collect::<String>());
    std::fs::rename(&other, &f).unwrap();
    let p = ids(&st, &f);
    assert_eq!((p.len(), p[0].starts_with("id-00200")), (8, true));
    // rewritten in place with the same size: the head fingerprint notices
    let same_len = std::fs::read_to_string(&f).unwrap().replace("id-00200", "id-99999");
    write(&f, &same_len);
    assert!(ids(&st, &f)[0].starts_with("id-99999"));
    assert!(st.stats().rebuilds >= 3, "{:?}", st.stats());
}

#[test]
fn an_unterminated_last_line_is_seen_but_not_consumed_or_counted_twice() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let line = status_line(2, 30);
    let (a, b) = line.split_at(line.len() - 10);
    write(&f, &format!("{}{}", status_line(1, 30), a));
    let st = store(cfg());
    assert_eq!(ids(&st, &f).len(), 1, "a partial line has no task id yet");
    append(&f, b);
    assert_eq!(ids(&st, &f), ["id-00001", "id-00002"]);
    assert_eq!(st.stats().refresh_bytes, line.len() as u64, "the completed line was parsed once as a committed line");
    // a final line that is complete JSON but has no newline yet is visible at once
    append(&f, status_line(3, 30).trim_end());
    assert_eq!(ids(&st, &f).len(), 3);
}

#[test]
fn a_second_request_waits_for_the_refresh_in_flight_then_times_out_instead_of_reading() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &status_line(0, 10));
    let mut c = cfg();
    c.wait = Duration::from_millis(60);
    let st = Arc::new(store(c));
    let (s2, f2) = (st.clone(), f.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        s2.with(&f2, 0, |_| {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(400));
        })
        .unwrap();
    });
    rx.recv().unwrap();
    assert_eq!(st.with(&f, 0, |_| ()).unwrap_err(), Unsure::Busy);
    holder.join().unwrap();
    let s = st.stats();
    assert_eq!((s.waits, s.wait_timeouts, s.cold_builds), (1, 1, 1), "the waiter never started a second read");
}

#[test]
fn a_waiter_that_is_not_too_slow_shares_the_result() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &status_line(0, 10));
    let mut c = cfg();
    c.wait = Duration::from_secs(5);
    let st = Arc::new(store(c));
    let (s2, f2) = (st.clone(), f.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        s2.with(&f2, 0, |_| {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(150));
        })
        .unwrap();
    });
    rx.recv().unwrap();
    st.with(&f, 0, |v| assert_eq!(v.agent_digests().lines.len(), 1)).unwrap();
    holder.join().unwrap();
    let s = st.stats();
    assert_eq!((s.waits, s.wait_timeouts, s.cold_builds), (1, 0, 1));
}

#[test]
fn cold_builds_share_the_permits_and_a_starved_one_answers_unsure() {
    let t = Tmp::new("ts");
    let mut c = cfg();
    c.permits = 1;
    c.wait = Duration::from_millis(80);
    let st = Arc::new(store(c));
    let files: Vec<_> = (0..2)
        .map(|i| {
            let f = t.path(&format!("s{i}.jsonl"));
            write(&f, &status_line(i, 10));
            f
        })
        .collect();
    // session 0 holds the only permit's worth of time inside its closure only after its build; so hold a permit through a build that
    // is slow: a large file read in a tiny buffer
    let big = t.path("big.jsonl");
    write(&big, &(0..4000).map(|i| status_line(i, 200)).collect::<String>());
    let mut tiny = cfg();
    tiny.read.buf = 16;
    tiny.permits = 1;
    tiny.wait = Duration::from_millis(5);
    let slow = Arc::new(store(tiny));
    let other = t.path("other.jsonl");
    write(&other, &status_line(1, 10));
    let (s2, b2) = (slow.clone(), big.clone());
    let builder = std::thread::spawn(move || s2.with(&b2, 0, |_| ()).map(|_| ()));
    let mut starved = false;
    for _ in 0..200 {
        if let Err(Unsure::Busy) = slow.with(&other, 0, |_| ()) {
            starved = true;
            break;
        }
        if builder.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let built = builder.join().unwrap();
    assert!(starved || built.is_ok(), "either the second cold build waited out its wait, or the first finished first");
    assert!(st.with(&files[0], 0, |_| ()).is_ok() && st.with(&files[1], 0, |_| ()).is_ok(), "uncontended cold builds just run");
    assert_eq!(st.stats().cold_builds, 2);
}

#[test]
fn a_restart_snapshot_is_loaded_when_it_still_matches_and_ignored_when_it_does_not() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let snap = t.path("snap");
    write(&f, &status_line(1, 30));
    let first = Store::with_cfg(cfg(), Some(snap.clone()));
    first.with(&f, 0, |_| ()).unwrap();
    assert_eq!(first.persist_all(), 1);
    assert_eq!(first.stats().snapshot_writes, 1);
    // appended after the snapshot
    let more = status_line(77, 20);
    append(&f, &more);
    let second = Store::with_cfg(cfg(), Some(snap.clone()));
    assert_eq!(ids(&second, &f), ["id-00001", "id-00077"]);
    let s = second.stats();
    assert_eq!((s.snapshot_loads, s.cold_builds, s.refresh_bytes), (1, 0, more.len() as u64), "only the appended bytes were parsed");
    // the file is rewritten: the stamps no longer match
    write(&f, &(0..3).map(|i| status_line(i, 20)).collect::<String>());
    let third = Store::with_cfg(cfg(), Some(snap));
    assert_eq!(ids(&third, &f).len(), 3);
    let s = third.stats();
    assert_eq!((s.snapshot_loads, s.snapshot_misses, s.cold_builds), (0, 1, 1));
}

#[test]
fn a_snapshot_over_its_cap_is_not_written() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &(0..50).map(|i| status_line(i, 300)).collect::<String>());
    let mut c = cfg();
    c.snapshot_max = 1024;
    let st = Store::with_cfg(c, Some(t.path("snap")));
    st.with(&f, 0, |_| ()).unwrap();
    assert_eq!(st.persist_all(), 0);
    assert_eq!(st.stats().snapshot_skipped, 1);
}

#[test]
fn a_missing_or_empty_transcript_is_unsure_not_an_error_of_the_caller() {
    let t = Tmp::new("ts");
    let st = store(cfg());
    assert_eq!(st.with(&t.path("nope.jsonl"), 0, |_| ()).unwrap_err(), Unsure::Missing);
    write(&t.path("empty.jsonl"), "");
    assert_eq!(st.with(&t.path("empty.jsonl"), 0, |_| ()).unwrap_err(), Unsure::Missing);
}

#[test]
fn a_corrupt_snapshot_is_counted_as_a_miss_and_the_sweep_caps_the_snapshot_directory() {
    let t = Tmp::new("ts");
    let snap = t.path("snap");
    let mut c = cfg();
    c.snapshot_max_files = 2;
    let files: Vec<_> = (0..4)
        .map(|i| {
            let f = t.path(&format!("s{i}.jsonl"));
            write(&f, &status_line(i, 20));
            f
        })
        .collect();
    let first = Store::with_cfg(c.clone(), Some(snap.clone()));
    for f in &files {
        first.with(f, 0, |_| ()).unwrap();
    }
    first.persist_all();
    let names = |d: &std::path::Path| std::fs::read_dir(d).unwrap().count();
    assert_eq!(names(&snap), 2, "the sweep keeps the newest snapshot_max_files");
    // corrupt what is left, then a restart: a counted miss and a cold build, not a silent one
    for e in std::fs::read_dir(&snap).unwrap().flatten() {
        std::fs::write(e.path(), b"{not json").unwrap();
    }
    let second = Store::with_cfg(c.clone(), Some(snap.clone()));
    for f in &files {
        second.with(f, 0, |_| ()).unwrap();
    }
    assert_eq!(second.stats().snapshot_misses, 2, "the two corrupt snapshots are counted");
    // The ttl removes a snapshot strictly OLDER than it (the config doc: "age after which"), so the snapshot the sweep's own
    // persist_all has just written (age ~0, possibly under 1 ms) is kept at any ttl. Backdate the two stale files by an hour so
    // the outcome does not depend on clock granularity: the stale one goes, the fresh one stays.
    c.snapshot_ttl_ms = 600_000;
    c.snapshot_max_files = 100;
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
    for e in std::fs::read_dir(&snap).unwrap().flatten() {
        std::fs::File::options().write(true).open(e.path()).unwrap().set_modified(hour_ago).unwrap();
    }
    let third = Store::with_cfg(c.clone(), Some(snap.clone()));
    third.with(&files[0], 0, |_| ()).unwrap();
    third.persist_all();
    assert_eq!(names(&snap), 1, "the stale snapshots are swept; only the one just written is left");
    let fourth = Store::with_cfg(c, Some(snap.clone()));
    fourth.with(&files[0], 0, |_| ()).unwrap();
    assert_eq!(fourth.stats().snapshot_misses, 0, "the survivor is the fresh, readable snapshot of the transcript");
}

#[test]
fn legacy_snapshots_miss_even_if_the_configured_version_matches() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let snap = t.path("snap");
    write(&f, &status_line(1, 10));
    let open = || Store::with_cfg(cfg(), Some(snap.clone()));
    let first = open();
    assert_eq!(ids(&first, &f), ["id-00001"]);
    assert_eq!(first.persist_all(), 1);
    let file = std::fs::read_dir(&snap).unwrap().next().unwrap().unwrap().path();
    let current: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(current["v"], 2);
    for key in ["facts", "tasks", "agents", "task_ids", "seq"] {
        assert!(current.get(key).is_none(), "{key}");
    }
    let mut old_version = current.clone();
    old_version["v"] = json!(1);
    let mut old_shape = current.clone();
    old_shape["facts"] = json!([]);
    let mut other_settings = current.clone();
    other_settings["agent"]["stamp"] = json!(current["agent"]["stamp"].as_u64().unwrap() ^ 1);
    for old in [old_version, old_shape, other_settings] {
        write(&file, &old.to_string());
        let fresh = open();
        assert_eq!(ids(&fresh, &f), ["id-00001"]);
        let s = fresh.stats();
        assert_eq!((s.snapshot_misses, s.snapshot_loads, s.cold_builds), (1, 0, 1));
        assert_eq!(fresh.persist_all(), 1);
    }
    let warm = open();
    assert_eq!(ids(&warm, &f), ["id-00001"]);
    assert_eq!(warm.stats().snapshot_loads, 1);
}

#[test]
fn a_restart_redigests_the_unterminated_tail_only() {
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    let tail = status_line(2, 10);
    write(&f, &format!("{}{}", status_line(1, 10), tail.trim_end()));
    let open = || Store::with_cfg(cfg(), Some(t.path("snap")));
    let first = open();
    assert_eq!(ids(&first, &f), ["id-00001", "id-00002"]);
    assert_eq!(first.persist_all(), 1);
    let next = open();
    assert_eq!(ids(&next, &f), ["id-00001", "id-00002"]);
    assert_eq!(next.stats().snapshot_loads, 1);
    append(&f, "\n");
    assert_eq!(ids(&next, &f), ["id-00001", "id-00002"]);
    assert_eq!(next.stats().refresh_bytes, tail.len() as u64);
}

#[test]
fn owner_edited_transcript_settings_with_retired_tables_still_load() {
    let lab = super::deploy_defaults_gate::lab("old-transcript");
    let file = lab.root.join("engine/defaults/transcript.toml");
    let mut settings = std::fs::read_to_string(&file).unwrap();
    let version = settings.find("[transcript.snapshot_version]").unwrap();
    let value = version + settings[version..].find("value = 2").unwrap();
    settings.replace_range(value..value + "value = 2".len(), "value = 1");
    for (key, value) in [
        ("session_budget_bytes", 2097152),
        ("horizon_bytes", 67108864),
        ("task_map_max", 1024),
        ("agent_map_max", 256),
        ("task_ids_max", 2048),
        ("fact_text_max_bytes", 32768),
    ] {
        settings.push_str(&format!("\n[transcript.{key}]\ndoc = 'Preserved owner setting.'\nvalue = {value}\n"));
    }
    write(&file, &settings);
    let t = Tmp::new("ts");
    let f = t.path("s.jsonl");
    write(&f, &status_line(1, 20));
    ah_engine::defaults::with_root(&lab.root, None, || {
        assert_eq!(ah_engine::defaults::num("transcript.snapshot_version"), 1);
        assert_eq!(ids(&store(cfg()), &f), ["id-00001"]);
    })
    .unwrap();
}
