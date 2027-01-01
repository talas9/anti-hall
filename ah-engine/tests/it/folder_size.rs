//! The size of a project's `.anti-hall` folder (T-1233): the measurement (`procwatch::folder`), the warning, and the refusal of copies
//! into a folder that is too big. Every test builds its own small project and lowers the limits, so nothing here is ever large.

use ah_engine::checks::Verdict;
use ah_engine::procwatch::folder;
use ah_engine::reqenv::RequestEnv;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 1 KB in GB: the unit of the lowered limits.
const KB: f64 = 1.0 / (1024.0 * 1024.0);

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

struct Lab {
    base: PathBuf,
    home: PathBuf,
    proj: PathBuf,
}

impl Lab {
    /// A scratch home and one project with an `.anti-hall` folder, limits: warn over 100 KB, one folder over 40 KB, refuse over 200 KB.
    fn new(tag: &str) -> Lab {
        ah_engine::testkit::isolate();
        ah_engine::init();
        let base = crate::common::testtmp::path(format!("ah-folder-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok(); // harmless: the scratch dir of this test process
        std::fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let (home, proj) = (base.join("home"), base.join("proj"));
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        std::fs::create_dir_all(proj.join(".anti-hall")).unwrap();
        let lab = Lab { base, home, proj };
        lab.settings(json!({}));
        lab
    }

    fn settings(&self, extra: Value) {
        let mut d = json!({"folderWarnGb": 100.0 * KB, "folderPartWarnGb": 40.0 * KB, "folderBlockGb": 200.0 * KB});
        for (k, v) in extra.as_object().unwrap() {
            d[k] = v.clone();
        }
        std::fs::write(self.home.join(".anti-hall/settings.json"), json!({"diskWatch": d}).to_string()).unwrap();
    }

    fn put(&self, rel: &str, kb: usize) {
        let p = self.proj.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![7u8; kb * 1024]).unwrap();
    }

    fn state(&self) -> PathBuf {
        self.home.join(".anti-hall/ah-engine")
    }

    fn hook(&self, event: &str, session: &str, cwd: &Path, command: Option<&str>) -> Verdict {
        let mut p = json!({"session_id": session, "cwd": cwd, "hook_event_name": event});
        if let Some(c) = command {
            p["tool_name"] = json!("Bash");
            p["tool_input"] = json!({"command": c});
        }
        let env = RequestEnv::from_pairs([("HOME", self.home.to_string_lossy().to_string())]);
        let v = ah_engine::script::run_forced("procwatch-advisory", &p, &Value::Null, event, &env).expect("the script exists").expect("an answer");
        assert_ne!(v, Verdict::Defer, "the script failed: {:?}", ah_engine::discard::captured());
        v
    }

    fn prompt(&self, session: &str) -> Verdict {
        self.hook("UserPromptSubmit", session, &self.proj, None)
    }

    fn bash(&self, command: &str) -> Verdict {
        self.hook("PreToolUse", "s1", &self.proj, Some(command))
    }

    /// One run of the job at `now`.
    fn measure(&self, now: u64) -> Value {
        folder::run(&self.state(), &self.home, now, None).expect("a run")
    }

    fn sizes(&self) -> Value {
        std::fs::read_to_string(self.state().join("folder-sizes.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
    }

    fn entry(&self) -> Value {
        self.sizes()["projects"][self.proj.to_str().unwrap()].clone()
    }

    fn set_entry(&self, field: &str, v: Value) {
        let mut s = self.sizes();
        s["projects"][self.proj.to_str().unwrap()][field] = v;
        std::fs::write(self.state().join("folder-sizes.json"), s.to_string()).unwrap();
    }

    /// Every file under the project, to prove nothing is deleted.
    fn files(&self) -> usize {
        fn count(d: &Path) -> usize {
            std::fs::read_dir(d).unwrap().flatten().map(|e| if e.path().is_dir() { count(&e.path()) } else { 1 }).sum()
        }
        count(&self.proj)
    }

    fn all_text(&self, v: &Verdict) -> String {
        let mut t = match v {
            Verdict::Advisory(t) | Verdict::Block(t) => t.clone(),
            other => panic!("expected words, got {other:?}"),
        };
        for f in std::fs::read_dir(self.home.join(".anti-hall/block-details")).into_iter().flatten().flatten() {
            t.push_str(&std::fs::read_to_string(f.path()).unwrap_or_default());
        }
        t
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.base).ok(); // harmless: the scratch dir of this test
    }
}

fn blocked(v: &Verdict) -> bool {
    matches!(v, Verdict::Block(_))
}

#[test]
fn a_project_in_use_is_measured_once_a_day_and_its_folders_are_named_largest_first() {
    let l = Lab::new("measure");
    l.put(".anti-hall/tasks/T-7/app.bin", 60);
    l.put(".anti-hall/progress/2027-01-01/deep/er/x.bin", 50);
    l.put(".anti-hall/notes.md", 4);
    l.put("src/big.bin", 400); // outside the folder: not counted
    std::os::unix::fs::symlink(l.proj.join("src"), l.proj.join(".anti-hall/link")).unwrap();
    std::fs::hard_link(l.proj.join(".anti-hall/tasks/T-7/app.bin"), l.proj.join(".anti-hall/tasks/T-7/again.bin")).unwrap();
    let before = l.files();
    let now = now_s();
    assert_eq!(l.measure(now)["measured"], 0, "no session was seen in it yet");
    assert_eq!(l.prompt("s0"), Verdict::Allow, "nothing is measured yet");
    assert!(folder::due(&l.state(), &l.home, now));
    assert_eq!(l.measure(now)["measured"], 1);
    let e = l.entry();
    let kb = e["bytes"].as_u64().unwrap() / 1024;
    assert!((114..140).contains(&kb), "a link and a second name of one file add nothing: {e}");
    assert_eq!(e["complete"], true);
    assert_eq!(e["folders"][0]["name"], "tasks/T-7");
    assert_eq!(e["folders"][1]["name"], "progress/2027-01-01");
    assert_eq!(l.files(), before, "nothing is deleted");
    // under the warn size the next one is a day away; above it an hour
    assert!(!folder::due(&l.state(), &l.home, now + 3000));
    assert!(folder::due(&l.state(), &l.home, now + 3700), "too big: measured again after an hour");
    l.settings(json!({"folderWarnGb": 9.0, "folderBlockGb": 9.0}));
    assert!(!folder::due(&l.state(), &l.home, now + 3700));
    assert!(folder::due(&l.state(), &l.home, now + 86_500));
    assert!(!folder::due(&l.state(), &l.home, now + 8 * 86_400), "no session for a week: not in use");
    l.settings(json!({"folderWatch": false}));
    assert!(!folder::due(&l.state(), &l.home, now + 86_500));
}

#[test]
fn the_engines_own_home_folder_is_never_a_project_but_a_clone_under_it_is() {
    let l = Lab::new("home");
    l.hook("SessionStart", "s1", &l.home, None);
    assert_eq!(l.measure(now_s())["measured"], 0);
    let clone = l.home.join(".anti-hall/work/c1");
    std::fs::create_dir_all(clone.join(".anti-hall")).unwrap();
    l.hook("SessionStart", "s1", &clone, None);
    assert_eq!(l.measure(now_s())["measured"], 1);
}

#[test]
fn a_measurement_out_of_time_says_at_least_and_there_is_no_entry_cap() {
    let l = Lab::new("budget");
    for i in 0..300 {
        l.put(&format!(".anti-hall/tasks/T-1/{i}.bin"), 1);
    }
    let whole = folder::measure(&l.proj.join(".anti-hall"), std::time::Duration::from_secs(30));
    assert!(whole.complete && whole.bytes >= 300 * 1024);
    let cut = folder::measure(&l.proj.join(".anti-hall"), std::time::Duration::ZERO);
    assert!(!cut.complete && cut.bytes < whole.bytes);
    l.prompt("s0");
    l.measure(now_s());
    l.set_entry("complete", json!(false));
    let t = l.all_text(&l.prompt("s1"));
    assert!(t.contains("at least"), "{t}");
}

#[test]
fn a_big_folder_is_warned_about_once_per_session_with_names_sizes_and_who_cleans() {
    let l = Lab::new("warn");
    l.put(".anti-hall/tasks/T-7/app.bin", 60);
    l.prompt("s0");
    l.measure(now_s());
    let t = l.all_text(&l.prompt("s1"));
    assert!(t.contains("tasks/T-7 (") && t.contains("Whoever put a folder there removes it") && t.contains("Nothing was deleted"), "{t}");
    assert_eq!(l.prompt("s1"), Verdict::Allow, "not repeated");
    assert!(matches!(l.hook("SessionStart", "s2", &l.proj, None), Verdict::Advisory(_)), "another session is told");
    // a session of another project hears nothing
    let other = l.base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert_eq!(l.hook("UserPromptSubmit", "s3", &other, None), Verdict::Allow);
    l.settings(json!({"folderWatch": false}));
    assert_eq!(l.prompt("s4"), Verdict::Allow);
    l.settings(json!({"folderPartWarnGb": 0}));
    assert_eq!(l.prompt("s5"), Verdict::Allow, "60 KB is under the total of 100 KB");
}

/// A project whose folder is over the refuse size, measured just now.
fn over(tag: &str) -> Lab {
    let l = Lab::new(tag);
    l.put(".anti-hall/tasks/T-7/app.bin", 260);
    l.put(".anti-hall/tasks/T-7/n.md", 1);
    l.put("src/a.txt", 1);
    l.put("notes.md", 1);
    l.prompt("s1");
    l.measure(now_s());
    l
}

#[test]
fn above_the_limit_copies_into_the_folder_are_refused_with_what_to_do_instead() {
    let l = over("block");
    let abs = l.proj.join(".anti-hall/tasks/T-8");
    let abs = abs.to_str().unwrap();
    for c in [
        "cp -R src .anti-hall/tasks/T-8".to_string(),
        format!("cp -R src {abs}"),
        format!("mkdir -p {abs} && /bin/cp -a src/. {abs}/"),
        "cp -t .anti-hall/tasks src/a.txt".into(),
        "mv src .anti-hall/tasks/T-8".into(),
        "rsync -a src/ .anti-hall/tasks/T-8/".into(),
        "ditto src .anti-hall/tasks/T-8".into(),
        "tar -czf .anti-hall/tasks/src.tgz src".into(),
        "tar -xf a.tar -C .anti-hall/tasks/T-7".into(),
        "tar -cf - src | tar -xf - -C .anti-hall/tasks".into(),
        "tar -cf - src > .anti-hall/tasks/src.tar".into(),
        "cd .anti-hall/tasks && cp -R ../../src T-8".into(),
        "cd .anti-hall/tasks && tar xf ../../a.tar".into(),
        "sh -c 'cp -R src .anti-hall/tasks/T-8'".into(),
        "nice -n 19 rsync -a src .anti-hall/".into(),
        "D=.anti-hall/tasks/T-8; cp -R src \"$D\"".into(),
        "for f in src/*; do cp \"$f\" .anti-hall/tasks/; done".into(),
        "find src -name '*.txt' -exec cp {} .anti-hall/tasks/ \\;".into(),
        "cp -R notes.md src .anti-hall/tasks/".into(),
        "cp -R .anti-hall/tasks/T-7 .anti-hall/tasks/T-9".into(),
        "cd .anti-hall && tar xzf \"$A\"".into(),
        "cd .anti-hall && tar --extract --file \"$A\"".into(),
        "rsync -a --exclude node_modules src .anti-hall/tasks/".into(),
        "rsync -a src --delete .anti-hall/tasks/".into(),
        "cp -R src/fix.patch src .anti-hall/tasks/".into(),
    ] {
        let v = l.bash(&c);
        assert!(blocked(&v), "{c}: {v:?}");
    }
    let t = l.all_text(&l.bash("cp -R src .anti-hall/tasks/T-8"));
    assert!(t.contains("tasks/T-7 (") && t.contains("outside .anti-hall") && t.contains("folder-size run --project"), "{t}");
    // from another project too
    let other = l.base.join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert!(blocked(&l.hook("PreToolUse", "s9", &other, Some(&format!("cp -R x {abs}")))));
}

#[test]
fn moving_out_deleting_notes_and_other_commands_always_pass() {
    let l = over("pass");
    let mut refused = Vec::new();
    for c in [
        "mv .anti-hall/tasks/T-7 /tmp/elsewhere",
        "mv -t /tmp/elsewhere .anti-hall/tasks/T-7",
        "mv .anti-hall/tasks/T-7 .anti-hall/tasks/T-9",
        "cp -R .anti-hall/tasks/T-7 ../elsewhere",
        "rsync -a --remove-source-files .anti-hall/tasks/ /tmp/elsewhere/",
        "rsync -a .anti-hall/tasks/ host:/srv/x",
        "rsync -an src .anti-hall/tasks/",
        "tar -czf /tmp/old.tgz .anti-hall/tasks/T-7",
        "tar -czf /tmp/old.tgz -C .anti-hall tasks",
        "tar -tf a.tar > .anti-hall/tasks/list.txt",
        "cd .anti-hall/tasks && tar -xf a.tar --directory=/tmp/elsewhere",
        "rm -rf .anti-hall/tasks/T-7",
        "rm -rf .anti-hall/tasks/T-7 && cp -R src ../elsewhere",
        "cp notes.md .anti-hall/tasks/T-7/",
        "cp notes.md .anti-hall/tasks/T-7/n2.md",
        "cp -t .anti-hall/tasks/T-7 notes.md",
        "mv notes.md .anti-hall/tasks/T-7/",
        "cp src/a.txt ../elsewhere > .anti-hall/tasks/log.txt",
        "echo x > .anti-hall/tasks/T-7/x.txt",
        "mkdir -p .anti-hall/tasks/T-8",
        "echo 'cp -R src .anti-hall/tasks/T-8'",
        "cat <<'E' > /tmp/x\ncp -R src .anti-hall/tasks/T-8\nE",
        "cp -R src \"$UNKNOWN/T-8\"",
        "cp -R src .anti-hall-other/T-8",
        // copying out after a `cd` into the folder: an unknown target never refuses
        "cd .anti-hall && tar -czf \"$OUT/x.tgz\" tasks",
        "cd .anti-hall && tar -c tasks | ssh h \"cat > x\"",
        "cd .anti-hall && for d in tasks/*; do tar -czf \"/tmp/$(basename $d).tgz\" \"$d\"; done",
        "cd .anti-hall && tar czf \"$OUT\" tasks",
        "cd .anti-hall && tar --create --file \"$OUT\" tasks",
        "cd .anti-hall && tar -tzf tasks/a.tgz",
        "cd .anti-hall && tar -xf tasks/a.tar --one-top-level=/tmp/x",
        "cd .anti-hall && rsync -a tasks /tmp/x/ --exclude node_modules",
        "cd .anti-hall && rsync -a tasks h:/srv/x/ --exclude node_modules -e ssh",
        "cd .anti-hall && cp -R tasks \"$OUT\"",
        "cd .anti-hall && cp -Rt \"$OUT\" tasks",
        "cd .anti-hall && cp -t/tmp/x tasks",
        "cd .anti-hall && cp -R tasks /tmp/x -S old",
        "cd .anti-hall && cp --target-directory \"$OUT\" tasks/T-7",
        "cd .anti-hall && for d in tasks/*; do cp -R \"$d\" \"/tmp/$(basename $d)\"; done",
        "cd .anti-hall && find tasks -type f -exec cp {} \"$OUT\" \\;",
        "cd .anti-hall && ls tasks | xargs -I{} cp -R tasks/{} \"$OUT\"",
        "cd .anti-hall && ls tasks | xargs cp -t \"$OUT\"",
        "cd .anti-hall && mv tasks \"$OUT\"",
        "cd .anti-hall && mv tasks/T-7 \"/tmp/$(date +%s)\"",
        "cd .anti-hall && ditto tasks \"$OUT\"",
        "cd .anti-hall && ditto -c -k tasks \"$OUT/x.zip\"",
        // patches belong in the folder
        "cp src/fix.patch .anti-hall/tasks/T-7/",
        "cp src/fix.diff notes.md .anti-hall/tasks/T-7/",
        "mv src/fix.patch .anti-hall/tasks/T-7/fix.patch",
    ] {
        if blocked(&l.bash(c)) {
            refused.push(c);
        }
    }
    assert!(refused.is_empty(), "refused: {refused:#?}");
}

#[test]
fn a_clone_inside_the_folder_is_named_as_the_reason() {
    let l = over("inner");
    let clone = l.proj.join(".anti-hall/tasks/T-7/clone");
    std::fs::create_dir_all(clone.join("src")).unwrap();
    let git = std::process::Command::new("git").args(["init", "-q"]).current_dir(&clone).status().unwrap();
    assert!(git.success());
    let v = l.hook("PreToolUse", "s1", &clone, Some("cp -R src copy"));
    assert!(blocked(&v), "{v:?}");
    let t = l.all_text(&v);
    assert!(t.contains(&format!("{} lies in that folder", clone.display())), "{t}");
    let o = over("outer");
    assert!(!o.all_text(&o.bash("cp -R src .anti-hall/tasks/T-8")).contains("lies in that folder"), "the project itself is no such clone");
}

#[test]
fn an_unknown_old_or_small_size_never_refuses() {
    let copy = "cp -R src .anti-hall/tasks/T-8";
    let l = over("unknown");
    assert!(blocked(&l.bash(copy)));
    l.settings(json!({"folderBlock": false}));
    assert!(!blocked(&l.bash(copy)));
    l.settings(json!({"folderBlockGb": 0}));
    assert!(!blocked(&l.bash(copy)));
    l.settings(json!({"folderWatch": false}));
    assert!(!blocked(&l.bash(copy)));
    l.settings(json!({}));
    // the refusal needs neither the process report nor its switch
    assert!(!l.state().join("procwatch-report.json").exists());
    assert!(blocked(&l.bash(copy)));
    // a floor over the limit is over the limit; one under it is unknown
    l.set_entry("complete", json!(false));
    assert!(blocked(&l.bash(copy)));
    l.set_entry("bytes", json!(1024));
    assert!(!blocked(&l.bash(copy)));
    l.set_entry("bytes", json!(260 * 1024));
    l.set_entry("ts_s", json!(now_s() - 4 * 3600));
    assert!(!blocked(&l.bash(copy)), "older than diskWatch.folderMaxAgeSeconds");
    l.set_entry("ts_s", json!(now_s() + 9000));
    assert!(!blocked(&l.bash(copy)), "from the future: not to be trusted");
    std::fs::write(l.state().join("folder-sizes.json"), "{broken").unwrap();
    assert!(!blocked(&l.bash(copy)));
    std::fs::remove_file(l.state().join("folder-sizes.json")).unwrap();
    assert!(!blocked(&l.bash(copy)));
}

#[test]
fn a_scan_out_of_time_keeps_the_larger_known_size_and_is_due_again_soon() {
    let l = Lab::new("floor");
    l.put(".anti-hall/tasks/T-7/app.bin", 60);
    l.prompt("s0");
    let now = now_s();
    l.measure(now);
    l.set_entry("bytes", json!(75u64 << 30));
    // a budget too short for the scan: a floor far below the known size
    let cut = folder::Measured { bytes: 3 << 30, complete: false, folders: vec![("tasks/T-7".into(), 3 << 30)] };
    folder::record(&l.state(), &l.home, &l.proj, &cut, now + 3600).unwrap();
    assert_eq!((l.entry()["bytes"].clone(), l.entry()["ts_s"].clone()), (json!(75u64 << 30), json!(now)), "nothing shrank: {}", l.entry());
    // small, but not known to be small: again after folderRecheckSeconds, not a day later
    l.set_entry("bytes", json!(1024));
    folder::record(&l.state(), &l.home, &l.proj, &folder::Measured { bytes: 2048, complete: false, folders: Vec::new() }, now + 3600).unwrap();
    assert_eq!((l.entry()["bytes"].clone(), l.entry()["complete"].clone()), (json!(2048), json!(false)), "a larger floor is news");
    assert!(!folder::due(&l.state(), &l.home, now + 3600 + 3000));
    assert!(folder::due(&l.state(), &l.home, now + 3600 + 3700));
    // a size too old to be used is replaced by what is known now
    l.set_entry("bytes", json!(75u64 << 30));
    folder::record(&l.state(), &l.home, &l.proj, &cut, now + 4 * 86_400).unwrap();
    assert_eq!(l.entry()["bytes"], json!(3u64 << 30));
    // a complete scan always counts
    folder::record(&l.state(), &l.home, &l.proj, &folder::Measured { bytes: 5, complete: true, folders: Vec::new() }, now + 4 * 86_400 + 1).unwrap();
    assert_eq!(l.entry()["bytes"], 5);
}

#[test]
fn a_scan_that_never_ends_does_not_starve_the_projects_behind_it() {
    let l = Lab::new("starve");
    l.put(".anti-hall/a.bin", 1);
    l.prompt("s0");
    let now = now_s();
    folder::attempt(&l.state(), &l.proj, now).unwrap(); // and then the process is killed
    assert!(!folder::due(&l.state(), &l.home, now + 600), "not first again in the next run");
    assert!(folder::due(&l.state(), &l.home, now + 3700));
    assert_eq!(l.prompt("s1"), Verdict::Allow, "an attempt is no size");
    let other = l.base.join("other");
    std::fs::create_dir_all(other.join(".anti-hall")).unwrap();
    l.hook("SessionStart", "s2", &other, None);
    let v = folder::run(&l.state(), &l.home, now + 600, None).unwrap();
    assert_eq!((v["measured"].clone(), v["projects"][0]["project"].clone()), (json!(1), json!(other)));
    let run = folder::run(&l.state(), &l.home, now + 3700, None).unwrap();
    assert_eq!(run["measured"], 1);
    assert!(l.entry()["bytes"].as_u64().unwrap() > 0);
}

#[test]
fn a_repeat_time_above_a_day_is_kept() {
    let l = Lab::new("repeat");
    l.settings(json!({"folderRepeatSeconds": 3 * 86_400}));
    l.put(".anti-hall/tasks/T-7/app.bin", 60);
    l.prompt("s0");
    l.measure(now_s());
    assert!(matches!(l.prompt("s1"), Verdict::Advisory(_)));
    let state = l.state().join(ah_engine::defaults::text("procwatch.state_rel"));
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    for t in v["last"].as_object_mut().unwrap().values_mut() {
        *t = json!(now_s() - 2 * 86_400);
    }
    std::fs::write(&state, v.to_string()).unwrap();
    assert!(matches!(l.prompt("s2"), Verdict::Advisory(_)), "another session: this write drops old records");
    assert_eq!(l.prompt("s1"), Verdict::Allow, "warned two days ago, the setting says three");
}

#[test]
fn after_a_clean_up_one_command_lifts_the_refusal() {
    let l = over("clean");
    let copy = "cp -R src .anti-hall/tasks/T-8";
    assert!(blocked(&l.bash(copy)));
    std::fs::remove_file(l.proj.join(".anti-hall/tasks/T-7/app.bin")).unwrap();
    folder::run(&l.state(), &l.home, now_s(), Some(&l.proj)).expect("measured now");
    assert!(!blocked(&l.bash(copy)));
    assert!(folder::run(&l.state(), &l.home, now_s(), Some(&l.base)).is_err(), "no .anti-hall there");
    // the home folder's own .anti-hall is the engine's: measured by hand it would refuse copies in every clone below it
    let e = folder::run(&l.state(), &l.home, now_s(), Some(&l.home)).expect_err("the home folder is no project");
    assert!(e.contains("home folder"), "{e}");
    assert!(l.sizes()["projects"].get(l.home.to_str().unwrap()).is_none());
}

#[test]
fn the_command_measures_a_project_and_the_job_is_scheduled() {
    let l = Lab::new("cli");
    l.put(".anti-hall/tasks/T-7/app.bin", 60);
    let out = crate::common::engine_command(env!("CARGO_BIN_EXE_ah-engine"))
        .args(["folder-size", "run", "--project"])
        .arg(&l.proj)
        .env("HOME", &l.home)
        .env("AH_ENGINE_DIR", l.state())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).expect("one JSON line");
    assert_eq!(v["measured"], 1);
    assert_eq!(l.entry()["folders"][0]["name"], "tasks/T-7");
    let job = ah_engine::defaults::raw("job.folder_size");
    let seconds = ah_engine::defaults::raw("disk_watch.num_folder_budget_s").get("default").and_then(ah_engine::defaults::V::as_integer).unwrap() as u64;
    let budget = seconds * 1000 * ah_engine::defaults::num("disk_watch.folder_max_per_run");
    assert!(job.get("timeout_ms").and_then(ah_engine::defaults::V::as_integer).unwrap() as u64 > budget, "the job outlives its measurements");
    assert!(ah_engine::defaults::list("schedule.subprocess_actions").contains(&"folder_size"));
}
