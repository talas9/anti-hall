//! Every way a close could lose work, in real temporary git repositories, with a scripted Orca whose `worktree rm` is the real
//! `git worktree remove` (never `--force`), so git's own refusals are part of each case.
use super::*;
use crate::harness::load::Layer;
use crate::harness::op::{Outcome, run};
use crate::harness::runner::{RunResult, RunSpec, System};
use crate::harness::tele::MemSink;
use std::cell::{Cell, RefCell};
use std::os::unix::fs::PermissionsExt;

type Hook = Box<dyn Fn(usize)>;

/// A scratch home with a bare remote, the main checkout `main` and the workspace `ws` on the pushed branch `work`.
struct Lab {
    home: PathBuf,
    env: EnvMap,
    h: Harness,
    agents: RefCell<Value>,
    /// Runs at the n-th agent list read (1 = before the checks, 2 = after them).
    on_agents: RefCell<Option<Hook>>,
    reads: Cell<usize>,
    on_merge: RefCell<Option<Hook>>,
    on_remove: RefCell<Option<Hook>>,
    calls: RefCell<Vec<Vec<String>>>,
    /// The code host does not know the branch as merged.
    unmerged: Cell<bool>,
    /// The host refuses the removal.
    host_refuses: Cell<bool>,
}

fn sh(env: &EnvMap, cwd: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git").current_dir(cwd).env_clear().envs(env).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?} in {}: {}", cwd.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

impl Lab {
    fn new(tag: &str, submodule: bool) -> Lab {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("retire-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let home = std::fs::canonicalize(home).unwrap();
        let env = EnvMap::from(
            [
                ("HOME", home.to_str().unwrap()),
                ("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_AUTHOR_NAME", "Fixture"),
                ("GIT_AUTHOR_EMAIL", "fixture@example.invalid"),
                ("GIT_COMMITTER_NAME", "Fixture"),
                ("GIT_COMMITTER_EMAIL", "fixture@example.invalid"),
                ("GIT_CONFIG_COUNT", "2"),
                ("GIT_CONFIG_KEY_0", "protocol.file.allow"),
                ("GIT_CONFIG_VALUE_0", "always"),
                ("GIT_CONFIG_KEY_1", "init.defaultBranch"),
                ("GIT_CONFIG_VALUE_1", "main"),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string())),
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/anti-hall/engine/defaults/harness/orca.toml");
        let mut file = crate::harness::load::read_text("orca", &std::fs::read_to_string(root).unwrap()).unwrap();
        file.harness.bin.known_locations = vec!["/bin/ls".into()];
        file.harness.bin.name = "ls".into();
        let h =
            Harness { name: "orca".into(), file, layer: Layer::Pristine, sha256: String::new(), fill: String::new(), pristine_identical: true, rejected: None };
        let l = Lab {
            home,
            env,
            h,
            agents: RefCell::new(json!([{"orcaSessionId":"s1","kind":"chat","state":"done","worktreeId":"w"}])),
            on_agents: RefCell::new(None),
            reads: Cell::new(0),
            on_merge: RefCell::new(None),
            on_remove: RefCell::new(None),
            calls: RefCell::new(Vec::new()),
            unmerged: Cell::new(false),
            host_refuses: Cell::new(false),
        };
        l.git("", &["init", "-q", "--bare", "remote.git"]);
        l.git("", &["init", "-q", "main"]);
        write(&l.at("main/.gitignore"), "*.local\n.env\nbuild/\nnotes/\nlink\n");
        write(&l.at("main/app.txt"), "base\n");
        if submodule {
            l.git("", &["init", "-q", "--bare", "sub.git"]);
            l.git("", &["init", "-q", "seed"]);
            write(&l.at("seed/.gitignore"), "*.local\n");
            write(&l.at("seed/lib.txt"), "lib\n");
            l.git("seed", &["add", "."]);
            l.git("seed", &["commit", "-qm", "lib"]);
            l.git("seed", &["push", "-q", "../sub.git", "HEAD:main"]);
            l.git("main", &["submodule", "add", "-q", l.at("sub.git").to_str().unwrap(), "nested/module"]);
        }
        l.git("main", &["add", "."]);
        l.git("main", &["commit", "-qm", "base"]);
        l.git("main", &["remote", "add", "origin", l.at("remote.git").to_str().unwrap()]);
        l.git("main", &["push", "-q", "-u", "origin", "main"]);
        l.git("main", &["remote", "set-head", "origin", "main"]);
        l.git("main", &["worktree", "add", "-q", "../ws", "-b", "work"]);
        if submodule {
            l.git("ws", &["submodule", "update", "--init", "-q"]);
        }
        write(&l.at("ws/app.txt"), "work\n");
        l.git("ws", &["commit", "-qam", "work"]);
        l.git("ws", &["push", "-q", "-u", "origin", "work"]);
        l
    }

    fn at(&self, p: &str) -> PathBuf {
        self.home.join(p)
    }

    fn git(&self, cwd: &str, args: &[&str]) -> String {
        sh(&self.env, &self.at(cwd), args)
    }

    fn close_from(&self, cwd: Option<&str>, caller: Caller) -> Outcome {
        self.reads.set(0);
        let req = Request {
            op: "workspace.archive",
            args: BTreeMap::from([("id".to_string(), "w".to_string())]),
            passthrough: Vec::new(),
            caller,
            env: &self.env,
            cwd: cwd.map(|c| self.at(c).display().to_string()),
            own_bin: false,
            known_bin_only: true,
        };
        run(&self.h, &Table::current(), &req, self, &MemSink::default())
    }

    fn close(&self) -> Outcome {
        self.close_from(Some("main"), Caller::Owner)
    }

    fn folders(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.at(".anti-hall/orca/saved")).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
    }

    fn asked_to_remove(&self) -> bool {
        self.calls.borrow().iter().any(|a| a.get(1).map(String::as_str) == Some("rm"))
    }

    /// The close is refused with every word of `words`, before the host was asked, and nothing is left behind.
    fn refuses(&self, words: &[&str]) {
        let out = self.close();
        assert!(!out.ok, "{words:?}: {out:?}");
        for w in words {
            assert!(out.detail.contains(w), "`{w}` missing from `{}`", out.detail);
        }
        assert!(out.detail.contains("Do now:") && !out.detail.contains("ask the owner"), "{}", out.detail);
        assert!(!self.asked_to_remove() && self.at("ws/.git").exists(), "{words:?}");
        assert_eq!(self.folders(), Vec::<PathBuf>::new(), "{words:?}: no leftover copy");
    }

    fn closes(&self) -> Outcome {
        let out = self.close();
        assert!(out.ok, "{out:?}");
        assert!(!self.at("ws").exists());
        assert_eq!(self.git("main", &["rev-parse", "--verify", "-q", "refs/heads/work"]).len(), 40, "the branch stays");
        assert!(!self.calls.borrow().iter().flatten().any(|a| a == "--force"));
        out
    }
}

impl Runner for Lab {
    fn run(&self, _: &RunSpec) -> RunResult {
        panic!("a close gives every call its environment")
    }
    fn run_env(&self, spec: &RunSpec, env: &EnvMap) -> RunResult {
        if spec.bin.as_deref() == Some("git") {
            return System::configured().run_env(spec, env);
        }
        if spec.bin.as_deref() == Some("gh") {
            if let Some(hook) = self.on_merge.borrow().as_ref() {
                hook(self.reads.get());
            }
            let head = if self.unmerged.get() { String::new() } else { sh(env, Path::new(spec.cwd.as_deref().unwrap()), &["rev-parse", "HEAD"]) };
            return RunResult { ok: true, status: Some(0), stdout: head, ..RunResult::default() };
        }
        self.calls.borrow_mut().push(spec.args.clone());
        let word = |i: usize| spec.args.get(i).map(String::as_str).unwrap_or_default();
        let answer = match (word(0), word(1)) {
            ("worktree", "show") => {
                json!({"ok":true,"result":{"worktree":{"id":"w","path":self.at("ws"),"isMainWorktree":false,"identity":{"key":"wt2:one"}}}})
            }
            ("agent", "list") => {
                self.reads.set(self.reads.get() + 1);
                if let Some(hook) = self.on_agents.borrow().as_ref() {
                    hook(self.reads.get());
                }
                json!({"ok":true,"result":{"agents":*self.agents.borrow()}})
            }
            ("worktree", "rm") if !self.host_refuses.get() => {
                assert_eq!(spec.args, ["worktree", "rm", "--worktree", "identity:wt2:one", "--json"]);
                if let Some(hook) = self.on_remove.borrow().as_ref() {
                    hook(self.reads.get());
                }
                self.git("main", &["worktree", "remove", "../ws"]);
                json!({"ok":true})
            }
            _ => json!({"ok":false,"error":{"message":"the host said no"}}),
        };
        let ok = answer["ok"] == json!(true);
        RunResult { ok, status: Some(i32::from(!ok)), stdout: answer.to_string(), ..RunResult::default() }
    }
}

#[test]
fn a_clean_workspace_closes_in_one_step_and_its_ignored_files_are_saved_for_the_owner_alone() {
    let l = Lab::new("saved", false);
    write(&l.at("ws/.env"), "TOKEN=do-not-print\n");
    write(&l.at("ws/notes/deep/a b.md"), "note\n");
    write(&l.at("ws/web/build/out.js"), "rebuilt");
    std::os::unix::fs::symlink("notes/deep/a b.md", l.at("ws/link")).unwrap();
    std::fs::set_permissions(l.at("ws/.env"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let out = l.closes();
    let folders = l.folders();
    let [folder] = folders.as_slice() else { panic!("{folders:?}") };
    assert_eq!(std::fs::read_to_string(folder.join("files/.env")).unwrap(), "TOKEN=do-not-print\n");
    assert_eq!(std::fs::read_to_string(folder.join("files/notes/deep/a b.md")).unwrap(), "note\n");
    assert_eq!(std::fs::read_link(folder.join("files/link")).unwrap(), Path::new("notes/deep/a b.md"));
    assert!(!folder.join("files/web").exists(), "build output is not saved");
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(folder), mode(&folder.join("files")), mode(&folder.join("files/.env"))), (0o700, 0o700, 0o600));
    assert_eq!(mode(folder.parent().unwrap()), 0o700);
    assert!(out.warnings.iter().any(|w| w.contains("saved 3") && w.contains(folder.to_str().unwrap())), "{:?}", out.warnings);
    let marker = std::fs::read_to_string(l.at(".anti-hall/orca/archives").join(format!("{}.jsonl", crate::harness::load::sha256_hex(b"wt2:one")))).unwrap();
    assert!(marker.lines().count() == 2 && marker.contains("pending") && marker.contains("removed"), "{marker}");
    assert!(!format!("{out:?}{marker}").contains("do-not-print"), "a secret is never printed or logged");
}

#[test]
fn unsaved_hidden_and_unpushed_work_refuses_and_stays() {
    let l = Lab::new("refuse", false);
    write(&l.at("ws/app.txt"), "edited\n");
    l.refuses(&["uncommitted", "app.txt"]);
    for (on, off) in [("--skip-worktree", "--no-skip-worktree"), ("--assume-unchanged", "--no-assume-unchanged")] {
        l.git("ws", &["update-index", on, "app.txt"]);
        assert_eq!(l.git("ws", &["status", "--porcelain"]), "", "git itself hides the edit");
        l.refuses(&["git hides", "app.txt", "update-index"]);
        l.git("ws", &["update-index", off, "app.txt"]);
    }
    l.git("ws", &["checkout", "-q", "app.txt"]);
    write(&l.at("ws/new.txt"), "new\n");
    l.refuses(&["untracked", "new.txt"]);
    l.git("ws", &["add", "."]);
    l.git("ws", &["commit", "-qm", "local only"]);
    l.refuses(&["not on a remote", "push its branch"]);
    l.git("ws", &["checkout", "-q", "--detach"]);
    l.refuses(&["on no branch", "create a branch"]);
    l.git("ws", &["checkout", "-q", "work"]);
    l.git("ws", &["push", "-q"]);
    // a force-pushed remote no longer holds the commit, whatever the local mirror says
    l.git("main", &["push", "-q", "--force", "origin", "main:work"]);
    l.refuses(&["not on a remote"]);
    l.git("ws", &["push", "-q", "--force", "origin", "work"]);
    // a sparse checkout flags the files it leaves out: nothing is hidden there
    l.git("ws", &["sparse-checkout", "set", "--no-cone", "/app.txt", "/.gitignore"]);
    assert!(!l.at("ws/new.txt").exists());
    l.closes();
}

#[test]
fn only_the_same_project_an_idle_agent_and_the_owner_close_it() {
    let l = Lab::new("who", false);
    for state in ["working", "blocked", "waiting"] {
        *l.agents.borrow_mut() = json!([{"kind":"chat","state":state,"worktreeId":"w"}]);
        l.refuses(&["working"]);
    }
    *l.agents.borrow_mut() = json!([{"kind":"chat","state":"done","worktreeId":"other"}]);
    l.refuses(&["could not read whether its agent is working"]);
    *l.agents.borrow_mut() = json!([{"kind":"chat","state":"unknown","worktreeId":"w"}]);
    l.refuses(&["could not read whether its agent is working"]);
    *l.agents.borrow_mut() = json!([{"kind":"chat","worktreeId":"w"}]);
    l.refuses(&["could not read whether its agent is working"]);
    *l.agents.borrow_mut() = json!([]);
    l.git("", &["init", "-q", "other"]);
    for (cwd, word) in [(None, "which project"), (Some("gone"), "which project"), (Some("other"), "another project")] {
        let out = l.close_from(cwd, Caller::Owner);
        assert!(!out.ok && out.detail.contains(word), "{cwd:?}: {}", out.detail);
    }
    for caller in [Caller::Agent, Caller::Automatic("auto-archive".into())] {
        assert!(!l.close_from(Some("main"), caller).ok);
    }
    assert!(!l.asked_to_remove());
    l.closes();
}

#[test]
fn a_merged_branch_whose_remote_branch_is_gone_closes() {
    // squash-merged: only the pull request head keeps the commit
    let l = Lab::new("squash", false);
    let head = l.git("ws", &["rev-parse", "HEAD"]);
    l.git("remote.git", &["update-ref", "refs/pull/7/head", &head]);
    l.git("remote.git", &["update-ref", "-d", "refs/heads/work"]);
    l.unmerged.set(true);
    assert!(finished(&l.env, &l, l.at("ws").to_str().unwrap()).is_none(), "not in the default branch, and no host knows its request");
    l.unmerged.set(false);
    l.closes();
    assert!(closed_checkouts(&l.home).contains(&l.at("ws")));
    // merged into the default branch by someone else: the mirror here is stale and the branch is pruned
    let l = Lab::new("merged", false);
    l.git("", &["clone", "-q", "remote.git", "peer"]);
    l.git("peer", &["merge", "-q", "--no-ff", "-m", "merge", "origin/work"]);
    l.git("peer", &["push", "-q", "origin", "main", ":work"]);
    l.git("main", &["update-ref", "-d", "refs/remotes/origin/work"]);
    l.git("main", &["config", "--unset", "branch.work.merge"]);
    l.git("ws", &["checkout", "-q", "--detach"]);
    l.closes();
    // the remote does not answer: unknown, never "push its branch"
    let l = Lab::new("offline", false);
    std::fs::rename(l.at("remote.git"), l.at("away.git")).unwrap();
    l.refuses(&["could not read the remote branch"]);
}

#[test]
fn a_fresh_checkout_is_never_finished_and_a_merged_one_is() {
    let l = Lab::new("finished", false);
    l.unmerged.set(true);
    let runner = &l;
    let done = |p: &str| finished(&l.env, runner, l.at(p).to_str().unwrap());
    l.git("main", &["worktree", "add", "-q", "../fresh", "-b", "fresh"]);
    assert_eq!(done("fresh"), None, "at the tip of the default branch, with no commit of its own");
    assert_eq!(done("ws"), None, "pushed, not merged");
    l.git("main", &["merge", "-q", "--ff-only", "work"]);
    l.git("main", &["push", "-q"]);
    assert_eq!(done("ws").map(|d| d.1), Some("default branch"));
    l.git("ws", &["checkout", "-q", "-b", "new-task"]);
    assert_eq!(done("ws"), None);
    l.refuses(&["no commit of its own"]);
    assert_eq!(project_of(&l.env, runner, l.at("ws").to_str().unwrap()), project_of(&l.env, runner, l.at("main").to_str().unwrap()));
}

#[test]
fn clean_pushed_work_that_is_not_merged_or_never_started_stays_open() {
    let l = Lab::new("open", true);
    l.unmerged.set(true);
    l.refuses(&["not finished", "not merged"]);
    l.unmerged.set(false);
    // the checkout is merged, its submodule's pull request is not
    let sub = "ws/nested/module";
    let recorded = l.git(sub, &["rev-parse", "HEAD"]);
    l.git(sub, &["checkout", "-q", "-b", "side"]);
    l.refuses(&["no commit of its own", "nested/module"]);
    write(&l.at("ws/nested/module/lib.txt"), "side\n");
    l.git(sub, &["commit", "-qam", "side"]);
    l.git(sub, &["push", "-q", "origin", "side"]);
    l.git("ws", &["commit", "-qam", "use side"]);
    l.git("ws", &["push", "-q", "origin", "work", "work:main"]);
    l.git("main", &["fetch", "-q", "--no-recurse-submodules"]);
    l.unmerged.set(true);
    l.refuses(&["not finished", "nested/module"]);
    assert_ne!(l.git(sub, &["rev-parse", "HEAD"]), recorded);
    l.unmerged.set(false);
    l.closes();
    // a checkout nobody committed in
    let l = Lab::new("new", false);
    l.git("main", &["worktree", "remove", "--force", "../ws"]);
    l.git("main", &["worktree", "add", "-q", "../ws", "-b", "fresh"]);
    l.refuses(&["no commit of its own"]);
}

#[test]
fn work_that_starts_during_the_checks_stops_the_close() {
    let l = Lab::new("race", false);
    write(&l.at("ws/.env"), "A=1\n");
    let note = l.at("ws/notes/late.md");
    // between the first look and the copy an agent wrote an ignored note and finished
    *l.on_agents.borrow_mut() = Some(Box::new({
        let note = note.clone();
        move |n| {
            if n == 2 {
                write(&note, "late\n");
            }
        }
    }));
    l.refuses(&["changed while it was checked"]);
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "late\n");
    // the host refuses: the copies are dropped, every original is still there
    *l.on_agents.borrow_mut() = None;
    l.host_refuses.set(true);
    let out = l.close();
    assert!(!out.ok && out.detail.contains("the host said no"), "{out:?}");
    assert_eq!(std::fs::read_to_string(l.at("ws/.env")).unwrap(), "A=1\n");
    assert_eq!(l.folders(), Vec::<PathBuf>::new());
}

#[test]
fn a_project_with_submodules_closes_without_force() {
    let l = Lab::new("sub", true);
    write(&l.at("ws/nested/module/keep.local"), "keep\n");
    l.host_refuses.set(true);
    assert!(!l.close().ok);
    assert_eq!(l.git("ws", &["submodule", "status"]).chars().next(), Some(l.git("ws/nested/module", &["rev-parse", "HEAD"]).chars().next().unwrap()));
    assert_eq!(std::fs::read_to_string(l.at("ws/nested/module/keep.local")).unwrap(), "keep\n", "the host refused: the submodule is back");
    assert_eq!(l.folders(), Vec::<PathBuf>::new());
    l.host_refuses.set(false);
    l.closes();
    let folders = l.folders();
    assert_eq!(std::fs::read_to_string(folders[0].join("files/nested/module/keep.local")).unwrap(), "keep\n");
    assert!(!folders[0].join("submodules").exists(), "a checked submodule is not kept");
    assert!(l.git("main", &["submodule", "status"]).contains("nested/module"), "the main checkout keeps its submodule");
}

#[test]
fn unsaved_and_unpushed_work_in_a_submodule_refuses() {
    let l = Lab::new("subwork", true);
    let sub = "ws/nested/module";
    write(&l.at("ws/nested/module/lib.txt"), "edited\n");
    l.refuses(&["uncommitted", "nested/module"]);
    l.git("ws", &["update-index", "--assume-unchanged", "nested/module"]);
    l.refuses(&["nested/module/lib.txt"]);
    l.git("ws", &["update-index", "--no-assume-unchanged", "nested/module"]);
    l.git(sub, &["update-index", "--skip-worktree", "lib.txt"]);
    l.refuses(&["git hides", "nested/module/lib.txt"]);
    l.git(sub, &["update-index", "--no-skip-worktree", "lib.txt"]);
    l.git(sub, &["stash", "-q"]);
    l.refuses(&["stashed work", "nested/module"]);
    l.git(sub, &["stash", "drop", "-q"]);
    // a commit on a side branch: the submodule itself is back at the recorded, clean commit
    let recorded = l.git(sub, &["rev-parse", "HEAD"]);
    l.git(sub, &["checkout", "-q", "-b", "side"]);
    write(&l.at("ws/nested/module/lib.txt"), "side\n");
    l.git(sub, &["commit", "-qam", "side"]);
    l.git(sub, &["checkout", "-q", &recorded]);
    assert_eq!(l.git("ws", &["status", "--porcelain"]), "");
    l.refuses(&["submodule", "not on a remote"]);
    // also when the submodule is no longer checked out: its git data would still go
    l.git("ws", &["submodule", "deinit", "-q", "--all"]);
    l.refuses(&["submodule", "not on a remote"]);
    l.git("main", &["submodule", "init", "-q"]);
    l.git("ws", &["submodule", "update", "-q"]);
    l.git(sub, &["push", "-q", "origin", "side"]);
    // an abandoned commit only the reflog names: the close works and keeps the git data
    write(&l.at("ws/nested/module/lib.txt"), "abandoned\n");
    l.git(sub, &["commit", "-qam", "abandoned"]);
    let lost = l.git(sub, &["rev-parse", "HEAD"]);
    l.git(sub, &["checkout", "-q", &recorded]);
    let out = l.closes();
    assert!(out.warnings.iter().any(|w| w.contains("kept the git data")), "{:?}", out.warnings);
    let data = l.folders()[0].join("submodules/modules/nested/module");
    let dir = format!("--git-dir={}", data.display());
    let tree = format!("--work-tree={}", data.display());
    assert_eq!(l.git("", &[&dir, &tree, "cat-file", "-t", &lost]), "commit");
}

#[test]
fn a_shallow_submodule_at_an_older_commit_closes() {
    let l = Lab::new("shallow", true);
    let sub = "ws/nested/module";
    let recorded = l.git(sub, &["rev-parse", "HEAD"]);
    write(&l.at("seed/lib.txt"), "newer\n");
    l.git("seed", &["commit", "-qam", "newer"]);
    l.git("seed", &["push", "-q", "../sub.git", "HEAD:main"]);
    l.git("sub.git", &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    l.git("ws", &["submodule", "deinit", "-q", "--all"]);
    std::fs::remove_dir_all(l.at("main/.git/worktrees/ws/modules")).unwrap();
    l.git("main", &["config", "submodule.nested/module.url", &format!("file://{}", l.at("sub.git").display())]);
    l.git("ws", &["submodule", "update", "-q", "--depth", "1"]);
    assert_eq!(l.git(sub, &["rev-parse", "--is-shallow-repository"]), "true");
    assert_eq!(l.git(sub, &["rev-parse", "HEAD"]), recorded);
    l.closes();
}

#[test]
fn a_malformed_host_record_or_an_unwritable_audit_marker_removes_nothing() {
    let mut l = Lab::new("marker", false);
    let blocked = l.at("blocked");
    std::fs::write(&blocked, "existing data").unwrap();
    l.h.file.ops.get_mut("workspace.archive").unwrap().retire.as_mut().unwrap().marker_dir = blocked.display().to_string();
    assert!(!l.close().ok && !l.asked_to_remove());
    assert_eq!(std::fs::read_to_string(blocked).unwrap(), "existing data");
    for field in ["id_field", "path_field", "identity_field", "main_field"] {
        let mut l = Lab::new(&format!("bad-{field}"), false);
        let p = l.h.file.ops.get_mut("workspace.archive").unwrap().retire.as_mut().unwrap();
        *match field {
            "id_field" => &mut p.id_field,
            "path_field" => &mut p.path_field,
            "identity_field" => &mut p.identity_field,
            _ => &mut p.main_field,
        } = "absent".into();
        assert!(!l.close().ok && !l.asked_to_remove(), "{field}");
    }
}

#[test]
fn partial_move_and_failed_restore_leave_every_copy_and_name_the_folder() {
    let l = Lab::new("partial", true);
    write(&l.at("ws/.env"), "saved");
    let req = Request {
        op: "workspace.archive",
        args: BTreeMap::from([("id".into(), "w".into())]),
        passthrough: vec![],
        caller: Caller::Owner,
        env: &l.env,
        cwd: Some(l.at("main").display().to_string()),
        own_bin: false,
        known_bin_only: true,
    };
    let mut r = prepare(&l.h, &Table::current(), &req, &l, 0, l.h.file.ops[req.op].retire.as_ref().unwrap()).unwrap();
    let to = r.folder.join("submodules");
    let modules = r.found.modules.clone().unwrap();
    r.aside = save::Aside::plan(&r.root, &to, &r.found.subs, Some(&modules)).unwrap();
    write(&to.join("0"), "collision");
    let err = r.aside.take(&to, true).unwrap_err();
    write(&modules.join("new"), "concurrent");
    let why = r.abort_move(err.to_string());
    assert!(why.contains(r.folder.to_str().unwrap()));
    drop(r);
    assert!(to.join("modules/nested/module/HEAD").is_file());
    assert_eq!(std::fs::read_to_string(to.parent().unwrap().join("files/.env")).unwrap(), "saved");
    assert_eq!(std::fs::read_to_string(modules.join("new")).unwrap(), "concurrent");
}

#[test]
fn edits_during_remote_checks_refuse_and_after_the_move_survive() {
    let l = Lab::new("late", true);
    let file = l.at("ws/nested/module/lib.txt");
    let late = file.clone();
    let count = Cell::new(0);
    *l.on_merge.borrow_mut() = Some(Box::new(move |_| {
        count.set(count.get() + 1);
        if count.get() == 2 {
            write(&late, "late");
        }
    }));
    l.refuses(&["uncommitted", "nested/module"]);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "late");
    let l = Lab::new("open-file", true);
    let file = std::fs::OpenOptions::new().append(true).open(l.at("ws/nested/module/lib.txt")).unwrap();
    *l.on_remove.borrow_mut() = Some(Box::new(move |_| (&file).write_all(b"late").unwrap()));
    let out = l.closes();
    let folder = &l.folders()[0];
    assert!(out.warnings.iter().any(|w| w.contains(folder.to_str().unwrap())));
    assert_eq!(std::fs::read_to_string(folder.join("submodules/0/lib.txt")).unwrap(), "lib\nlate");
}

#[test]
fn ignored_keys_and_configuration_in_build_folders_are_saved() {
    let l = Lab::new("keys", true);
    l.git("ws/nested/module", &["config", "core.excludesFile", l.at("excludes").to_str().unwrap()]);
    write(&l.at("excludes"), "build/\n");
    for name in ["nested/module/build/signing.jks", "build/.env", "build/local.config.js", "build/unknown"] {
        write(&l.at("ws").join(name), "private");
    }
    l.closes();
    for name in ["nested/module/build/signing.jks", "build/.env", "build/local.config.js", "build/unknown"] {
        assert_eq!(std::fs::read_to_string(l.folders()[0].join("files").join(name)).unwrap(), "private");
    }
}
