//! Task-transcript cache tests that need the host layer above ah-tasks (#848): run in the facade, which links every layer.
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report
#![allow(clippy::panic, clippy::unreachable)] // integration tests: a panic is the failure report; production crates deny these in Cargo.toml

use ah_engine::script::host_d::{transcript_tasks, transcript_tasks_uncached};
use ah_engine::defaults;
use serde_json::json;
use std::io::Write;

fn path(tag: &str) -> String {
    crate::common::testtmp::path(format!("ah-tkcache-{tag}-{}", std::process::id())).to_string_lossy().into_owned()
}

/// One transcript line of kind `i % 16`: task calls and their results mixed with lines that mean nothing to a reconstruction.
fn line(i: usize) -> String {
    let pad = "x".repeat(i % 97);
    let n = i / 16;
    let v = match i % 16 {
        0 => {
            json!({"type": "assistant", "timestamp": "2026-10-16T08:00:00.000Z", "message": {"id": format!("m{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("c{n}"), "name": "TaskCreate", "input": {"subject": format!("task {n} {pad}"), "priority": if n.is_multiple_of(3) { "P1" } else { "low" }}}]}})
        }
        1 => {
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("c{n}"), "content": format!("Task #{} created successfully: task", n + 1)}]}})
        }
        2 => {
            json!({"type": "assistant", "timestamp": "2026-10-16T08:01:00.000Z", "message": {"id": format!("u{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("u{n}"), "name": "TaskUpdate", "input": {"taskId": format!("{}", n + 1), "status": if n.is_multiple_of(2) { "in_progress" } else { "completed" }, "owner": "bob"}}]}})
        }
        3 => {
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("u{n}"), "content": if n % 5 == 4 { "Task #99 not found".to_string() } else { format!("Updated {pad}") }}]}})
        }
        4 => {
            json!({"type": "assistant", "message": {"id": format!("b{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("b{n}"), "name": "Bash", "input": {"command": format!("echo {n} {pad}")}}]}})
        }
        5 => {
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("b{n}"), "content": format!("out {pad}")}]}})
        }
        6 => {
            json!({"type": "assistant", "message": {"id": format!("l{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("l{n}"), "name": "TaskList", "input": {}}]}})
        }
        7 => {
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("l{n}"), "content": if n % 9 == 8 { "No tasks found".to_string() } else { format!("#1 task {pad}") }}]}})
        }
        8 => {
            json!({"type": "assistant", "message": {"id": format!("w{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("w{n}"), "name": "TodoWrite", "input": {"todos": [{"content": format!("todo {n}"), "status": "pending"}, {"content": "second", "status": "in_progress"}]}}]}})
        }
        9 => {
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("zz{n}"), "content": [{"type": "text", "text": format!("Task #{} created successfully: other", n + 40)}]}]}})
        }
        10 => {
            json!({"type": "assistant", "message": {"id": format!("g{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("g{n}"), "name": "TaskGet", "input": {"taskId": "7"}}]}})
        }
        11 => {
            json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("g{n}"), "content": "Task #7 not found"}]}})
        }
        12 => json!(null),
        13 => {
            json!({"type": "assistant", "message": {"id": format!("n{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": n, "name": "Read", "input": {"file_path": "/x"}}]}})
        }
        14 => json!({"type": "system", "content": format!("nothing to add {pad}")}),
        _ => {
            json!({"type": "assistant", "message": {"id": format!("r{n}"), "role": "assistant", "content": [{"type": "tool_use", "id": format!("c{n}"), "name": "Bash", "input": {"command": "reuses a task call id"}}]}})
        }
    };
    // a JSON null (line 412) and a numeric tool-use id (line 541) make the reconstructions give up while they are in the window: two lines, so most windows answer
    if matches!(i % 16, 12 | 13) && !matches!(i, 412 | 541) {
        return format!("{{\"type\":\"system\",\"content\":\"filler {i}\"}}\n");
    }
    let text = v.to_string();
    match i % 11 {
        3 => format!("{text}\r\n"),
        7 if i % 16 != 12 => format!("not json {i}\n"),
        9 => "\n".to_string(),
        _ => format!("{text}\n"),
    }
}

const WINDOWS: [u64; 5] = [400, 2_500, 9_000, 40_000, 1 << 20];

fn same(p: &str, ctx: &str) {
    for w in WINDOWS {
        for variant in ["guard", "state", "scan"] {
            let a = transcript_tasks(p, variant, w as f64, (w * 4) as f64);
            let b = transcript_tasks_uncached(p, variant, w as f64, (w * 4) as f64);
            assert_eq!(a, b, "{ctx}: {variant} window {w}");
        }
    }
}

#[test]
fn kept_task_lines_answer_as_a_whole_read_does_across_appends_windows_and_a_line_still_being_written() {
    let p = path("grow");
    std::fs::write(&p, "").unwrap();
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    let mut i = 0;
    for step in 0..70 {
        for _ in 0..(1 + step % 9) {
            f.write_all(line(i).as_bytes()).unwrap();
            i += 1;
        }
        if step % 5 == 0 {
            f.write_all(b"{\"type\":\"assistant\",\"message\":{\"id\":\"half\",\"content\":[{\"type\":\"tool_use\",\"id\":\"hh\",\"name\":\"TaskCreate\",\"input\":{\"subject\":\"half a").unwrap();
            same(&p, &format!("step {step} partial"));
            f.write_all(b" line\"}}]}}\n").unwrap();
        }
        same(&p, &format!("step {step}"));
    }
    same(&p, "idle");
    // the generator must leave most windows answerable, or the comparisons above prove little
    let a = transcript_tasks(&p, "guard", (1 << 20) as f64, 0.0);
    assert!(a.contains("\"tasks\":[{"), "the largest window holds tasks: {a}");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
}

/// The reconstruction is reused while the kept lines stand still: a repeat call, an appended line that means nothing to it and a
/// finished line that was pending must each answer as a whole read does; a task line appended, a front line dropped by the
/// window, a truncation and a rewrite must each drop the reuse.
#[test]
fn a_reused_reconstruction_answers_as_a_whole_read_does_across_append_truncate_and_rewrite() {
    let p = path("memo");
    std::fs::write(&p, "").unwrap();
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    for step in 0..40usize {
        // lines of kind 4, 5, 14, 15 are irrelevant to a reconstruction: the kept lines stand still across them
        let kind = if step % 4 == 0 { step } else { step - step % 16 + [4, 5, 14, 15][step % 4] };
        f.write_all(line(kind).as_bytes()).unwrap();
        same(&p, &format!("step {step} first call"));
        same(&p, &format!("step {step} repeat call (reused)"));
    }
    let before = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, &before[..before.len() / 2]).unwrap();
    same(&p, "truncated");
    same(&p, "truncated, repeated");
    let rewritten: String = before.replace("task ", "work ");
    std::fs::write(&p, &rewritten).unwrap();
    same(&p, "rewritten");
    same(&p, "rewritten, repeated");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
}

#[test]
fn a_replaced_truncated_or_rewritten_file_is_read_afresh() {
    let p = path("swap");
    let build = |from: usize, n: usize| -> String { (from..from + n).map(line).collect() };
    std::fs::write(&p, build(0, 160)).unwrap();
    same(&p, "first");
    std::fs::write(&p, build(0, 40)).unwrap();
    same(&p, "truncated");
    let a = build(300, 90);
    std::fs::write(&p, &a).unwrap();
    same(&p, "other file");
    let b: String = a.chars().map(|c| if c == 'x' { 'y' } else { c }).collect();
    std::fs::write(&p, &b).unwrap();
    same(&p, "rewritten in place");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: the next write recreates it
    std::fs::write(&p, build(500, 200)).unwrap();
    same(&p, "recreated");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
    same(&p, "missing");
}

#[test]
fn every_tool_the_reconstructions_act_on_is_a_kept_task_tool() {
    // a name a reconstruction matches on that the list lacks would make the kept answer differ from a fresh read
    let tools = defaults::list("taskstate.task_tools");
    for name in ["TodoWrite", "TaskCreate", "TaskUpdate", "TaskList", "TaskGet"] {
        assert!(tools.contains(&name), "{name} is acted on by the reconstructions");
    }
}

#[test]
fn edge_files_and_windows_answer_as_the_whole_read_does() {
    let p = path("edge");
    let create = format!(
        "{}\n",
        json!({"type": "assistant", "message": {"id": "m", "content": [{"type": "tool_use", "id": "c", "name": "TaskCreate", "input": {"subject": "q".repeat(3000)}}]}})
    );
    let bodies: Vec<Vec<u8>> = vec![
        b"".to_vec(),
        b"\n".to_vec(),
        b"\n\n\r\n".to_vec(),
        create.clone().into_bytes(),
        [create.as_bytes(), b"\xff\xfe not utf8\n", create.as_bytes()].concat(),
        format!("{}{}", create.trim_end(), "").into_bytes(),
    ];
    for (i, body) in bodies.iter().enumerate() {
        std::fs::write(&p, body).unwrap();
        for w in [1u64, 100, 2_999, 3_000, 3_100, 10_000, 1 << 20] {
            for variant in ["guard", "state", "scan"] {
                assert_eq!(
                    transcript_tasks(&p, variant, w as f64, (w * 2) as f64),
                    transcript_tasks_uncached(&p, variant, w as f64, (w * 2) as f64),
                    "body {i}: {variant} window {w}"
                );
            }
        }
    }
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
}

#[test]
fn the_second_call_reads_only_what_was_appended() {
    let p = path("bytes");
    let body: String = (0..4000).map(line).collect();
    std::fs::write(&p, &body).unwrap();
    let w = 200_000u64;
    // the cache is shared with the tests running beside this one, which can evict the entry between the two calls: ask again
    let mut last = String::new();
    let mut ok = false;
    for round in 0..5 {
        ah_engine::load::take_scan();
        let _ = transcript_tasks(&p, "guard", w as f64, 0.0);
        let first = ah_engine::load::take_scan();
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        let more: String = (4000 + round * 12..4012 + round * 12).map(line).collect();
        f.write_all(more.as_bytes()).unwrap();
        let _ = transcript_tasks(&p, "guard", w as f64, 0.0);
        let second = ah_engine::load::take_scan();
        // the boundary search and the digests read a little; the window is not read again
        if second < more.len() as u64 + 20_000 {
            ok = true;
            break;
        }
        last = format!("round {round}: first {first}, second {second} for {} appended", more.len());
    }
    assert!(ok, "the second call kept reading its window: {last}");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
}

/// Mostly lines that name no task tool; a few that do, one that only mentions one, and some JSON a parser may read oddly.
fn wide_line(i: usize) -> String {
    let pad = "y".repeat(i % 131);
    match i {
        _ if i % 97 == 41 => format!(
            "{}\n",
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": format!("t{i}"), "name": "TaskUpdate", "input": {"taskId": "1"}}]}})
        ),
        _ if i % 53 == 7 => format!("{}\n", json!({"type": "user", "message": {"content": format!("please run TaskCreate later {pad}")}})),
        _ if i % 61 == 5 => format!("TaskCreate but not json {pad}\r\n"),
        _ if i % 23 == 3 => "\n".to_string(),
        _ => format!("{}\n", json!({"type": "assistant", "message": {"content": [{"type": "text", "text": format!("filler {i} {pad}")}]}})),
    }
}

fn wide_same(p: &str, ctx: &str) {
    for w in [60u64, 300, 2_000, 9_000, 40_000, 1 << 20] {
        let a = ah_engine::script::tasks_cache::wide_activity(p, w);
        let b = ah_engine::checks::taskstate::scanview::has_task_activity_in_file_uncached(p, w);
        assert_eq!(a.map(|r| r.ok()), b.map(|r| r.ok()), "{ctx}: wide window {w}");
    }
}

#[test]
fn the_widened_search_answers_as_a_whole_read_does_across_appends_and_a_line_still_being_written() {
    let p = path("wide");
    std::fs::write(&p, "").unwrap();
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    let mut i = 0;
    let mut seen = std::collections::BTreeSet::new();
    for step in 0..120 {
        for _ in 0..(1 + step % 13) {
            f.write_all(wide_line(i).as_bytes()).unwrap();
            i += 1;
        }
        if step % 4 == 0 {
            f.write_all(b"{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"h\",\"name\":\"TaskCr").unwrap();
            wide_same(&p, &format!("step {step} partial"));
            f.write_all(b"eate\",\"input\":{}}]}}\n").unwrap();
        }
        wide_same(&p, &format!("step {step}"));
        for w in [60u64, 300, 2_000, 9_000, 40_000, 1 << 20] {
            seen.insert(ah_engine::script::tasks_cache::wide_activity(&p, w).map(|r| r.ok()));
        }
    }
    assert!(seen.contains(&Some(Some(true))) && seen.contains(&Some(Some(false))), "both answers occur: {seen:?}");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
}

#[test]
fn the_widened_search_after_a_replaced_or_shorter_file() {
    let p = path("wideswap");
    let build = |from: usize, n: usize| -> String { (from..from + n).map(wide_line).collect() };
    std::fs::write(&p, build(0, 600)).unwrap();
    wide_same(&p, "first");
    std::fs::write(&p, build(0, 90)).unwrap();
    wide_same(&p, "truncated");
    let a = build(1000, 300);
    std::fs::write(&p, &a).unwrap();
    wide_same(&p, "other file");
    std::fs::write(&p, a.replace('y', "z")).unwrap();
    wide_same(&p, "rewritten in place");
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
    wide_same(&p, "missing");
}

#[test]
fn concurrent_calls_on_one_transcript_agree() {
    let p = path("conc");
    let body: String = (0..2500).map(line).collect();
    std::fs::write(&p, &body).unwrap();
    let want = transcript_tasks_uncached(&p, "guard", 120_000.0, 0.0);
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let p = p.clone();
            std::thread::spawn(move || (0..20).map(|_| transcript_tasks(&p, "guard", 120_000.0, 0.0)).collect::<Vec<_>>())
        })
        .collect();
    for h in handles {
        for got in h.join().unwrap() {
            assert_eq!(got, want);
        }
    }
    ah_engine::discard::harmless(std::fs::remove_file(&p)); // keep: cleanup; an absent file is the goal state
}
