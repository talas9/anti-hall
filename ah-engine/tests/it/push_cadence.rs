//! push-cadence (GH #1297 part B): a push to a branch with an open PR is counted and warned past a threshold, a push to a branch with no
//! open PR is never PR churn, a per-branch rate rule and a push denylist come from the repo's own project file, and a large PR is
//! flagged at `gh pr create` without counting test files. Real git repositories under a scratch home; no network.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unreachable)]

use crate::common::testtmp;

use ah_engine::reqenv::RequestEnv;
use serde_json::json;

fn home(tag: &str) -> String {
    let d = testtmp::path(format!("ah-pc-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(d.join(".anti-hall")).unwrap();
    std::fs::canonicalize(&d).unwrap().to_string_lossy().into_owned()
}

fn git(dir: &str, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", "-C", dir])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// A repository with one commit on `main` (also its `origin/main`), checked out on `branch`; `project` is the text of its
/// `.anti-hall/engine.toml` when given.
fn repo(h: &str, branch: &str, project: Option<&str>) -> String {
    let r = format!("{h}/repo");
    std::fs::create_dir_all(&r).unwrap();
    assert!(git(&r, &["init", "-q"]));
    std::fs::write(format!("{r}/f.txt"), "base\n").unwrap();
    assert!(git(&r, &["add", "."]) && git(&r, &["commit", "-qm", "base"]));
    assert!(git(&r, &["update-ref", "refs/remotes/origin/main", "HEAD"]));
    if branch != "main" {
        assert!(git(&r, &["checkout", "-qb", branch]));
    }
    if let Some(p) = project {
        std::fs::create_dir_all(format!("{r}/.anti-hall")).unwrap();
        std::fs::write(format!("{r}/.anti-hall/engine.toml"), p).unwrap();
    }
    r
}

fn run(h: &str, cwd: &str, cmd: &str) -> String {
    let env = RequestEnv::from_pairs(vec![("HOME".to_string(), h.to_string())]);
    let p = json!({"tool_name": "Bash", "tool_input": {"command": cmd}, "cwd": cwd, "session_id": "s1", "hook_event_name": "PreToolUse"});
    format!("{:?}", ah_engine::script::run_forced("push-cadence", &p, &json!({}), "PreToolUse", &env))
}

fn count_warned(v: &str, n: u32) -> bool {
    v.contains(&format!("push #{n} to open-PR branch"))
}

#[test]
fn pushes_past_the_threshold_on_an_open_pr_warn_with_the_order() {
    let h = home("count");
    let r = repo(&h, "feat", None);
    run(&h, &r, "gh pr create --fill");
    for n in 1..=5 {
        let v = run(&h, &r, "git push origin feat");
        assert!(!v.contains("push #"), "push {n} is inside the default limit of 5: {v}");
    }
    let v = run(&h, &r, "git push origin feat");
    assert!(count_warned(&v, 6), "the 6th push to an open PR draws no warning: {v}");
    assert!(v.contains("Do now: batch commits locally; push when the PR is ready, to fix CI, or for review comments."), "{v}");
    assert!(!v.contains("block"), "the push cadence warns, it never blocks: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_quick_second_push_to_an_open_pr_warns_about_the_gap() {
    let h = home("gap");
    let r = repo(&h, "feat", None);
    run(&h, &r, "gh pr create --fill");
    let first = run(&h, &r, "git push origin feat");
    assert!(!first.contains("after the last push"), "the first push has no previous one: {first}");
    let second = run(&h, &r, "git push origin feat");
    assert!(second.contains("after the last push (min 120s)"), "a push seconds after the last one is not flagged: {second}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn pushes_to_a_branch_with_no_open_pr_are_not_pr_churn() {
    let h = home("nopr");
    let r = repo(&h, "main", None);
    for n in 1..=10 {
        let v = run(&h, &r, "git push origin main");
        assert!(!v.contains("push #") && !v.contains("after the last push"), "push {n} to a branch with no PR was counted: {v}");
    }
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn merging_the_pr_ends_the_count() {
    let h = home("ended");
    let r = repo(&h, "feat", None);
    run(&h, &r, "gh pr create --fill");
    for _ in 0..6 {
        run(&h, &r, "git push origin feat");
    }
    run(&h, &r, "gh pr merge --squash");
    let v = run(&h, &r, "git push origin feat");
    assert!(!v.contains("push #"), "a push after the PR ended still counts: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_project_file_can_tighten_the_threshold() {
    let h = home("tight");
    let r = repo(&h, "feat", Some("[push_cadence]\nmax_pushes_per_pr = 2\n"));
    run(&h, &r, "gh pr create --fill");
    run(&h, &r, "git push origin feat");
    run(&h, &r, "git push origin feat");
    let v = run(&h, &r, "git push origin feat");
    assert!(v.contains("push #3 to open-PR branch feat (limit 2)"), "the project limit of 2 is not in effect: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_project_file_cannot_loosen_the_threshold() {
    let h = home("loose");
    let r = repo(&h, "feat", Some("[push_cadence]\nmax_pushes_per_pr = 50\n"));
    run(&h, &r, "gh pr create --fill");
    for _ in 0..5 {
        run(&h, &r, "git push origin feat");
    }
    let v = run(&h, &r, "git push origin feat");
    assert!(count_warned(&v, 6), "a project raised the limit above the shipped one: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_branch_rate_rule_warns_once_exceeded_with_no_pr_involved() {
    let h = home("rate");
    let rules = "[push_cadence]\nbranch_rules = [\"release 1 3600\"]\n";
    let r = repo(&h, "release", Some(rules));
    let first = run(&h, &r, "git push origin release");
    assert!(!first.contains("per 60 min"), "the first push is inside the rate: {first}");
    let second = run(&h, &r, "git push origin release");
    assert!(second.contains("release: push beyond 1 per 60 min (1 already)"), "the second push inside the hour is not flagged: {second}");
    // a branch the glob does not match is never rate limited
    let other = repo(&home("rate2"), "feat", Some(rules));
    run(&h, &other, "git push origin feat");
    let v = run(&h, &other, "git push origin feat");
    assert!(!v.contains("per 60 min"), "a rule leaked onto a branch its glob does not match: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_denylisted_branch_push_is_held_for_every_way_to_name_it() {
    let h = home("deny");
    let deny = "[push_cadence]\ndeny_branches = [\"release/**\"]\n";
    let r = repo(&h, "feat", Some(deny));
    let held = |v: &str| v.contains("a push to release/1 is held") || v.contains("agents never push");
    assert!(held(&run(&h, &r, "git push origin release/1")), "an explicit push to a denylisted branch passed");
    assert!(held(&run(&h, &r, "git push origin HEAD:release/1")), "a refspec to a denylisted branch passed");
    assert!(held(&run(&h, &r, "git push origin +feat:refs/heads/release/1")), "a full-ref destination passed");
    assert!(held(&run(&h, &r, "git push --mirror origin")), "a mirror push could update a denylisted branch and passed");
    let ok = run(&h, &r, "git push origin feat");
    assert!(!ok.contains("agents never push") && !ok.contains("held"), "a push to an allowed branch was held: {ok}");
    // a bare push from a denylisted branch
    let on = repo(&home("deny2"), "release/2", Some(deny));
    assert!(held(&run(&h, &on, "git push")), "a bare push from a denylisted branch passed");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_line_continuation_does_not_hide_a_push() {
    let h = home("cont");
    let deny = "[push_cadence]\ndeny_branches = [\"release/**\"]\n";
    let r = repo(&h, "feat", Some(deny));
    let held = |v: &str| v.contains("a push to release/1 is held") || v.contains("agents never push");
    assert!(held(&run(&h, &r, "git \\\npush origin release/1")), "a continuation between git and push hid the push");
    assert!(held(&run(&h, &r, "git pu\\\nsh origin release/1")), "a continuation inside the verb hid the push");
    assert!(held(&run(&h, &r, "git push origin \"release/\\\n1\"")), "a continuation inside a quoted branch hid the push");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_union_of_readings_hides_no_push() {
    let h = home("union");
    let deny = "[push_cadence]\ndeny_branches = [\"release/**\"]\n";
    let r = repo(&h, "feat", Some(deny));
    let held = |v: &str| v.contains("a push to release/1 is held") || v.contains("agents never push");
    for cmd in [
        "echo `# '`; git pu\\\nsh origin release/1 #'",
        "\"`echo \"'\"`\"; git pu\\\nsh origin release/1 #'",
        "echo \"$(case a in a) echo \"'$(git pu\\\nsh origin release/1)'\";; esac)\"",
        "cat <<E\nx\nE\\\n\ngit push origin release/1\nE",
        "cat <<E\nfoo\\\nE\ncat <<F\nE\ngit push origin release/1\nF",
        "cat <<E\n$\\\n(git push origin release/1)\nE",
        "sh <<'S'\ncat <<E \\\n; git push origin release/1\nx\nE\nS",
        "cat <<E \"a\nb\"; git push origin release/1\nbody\nE",
    ] {
        assert!(held(&run(&h, &r, cmd)), "{cmd}");
    }
    // ordinary commands with no continuation are not held
    for cmd in [
        "git commit -F- <<EOF\nfix: stop pushing to release\nEOF",
        "cat <<EOF\nnever git push origin release/1 by hand\nEOF",
        "git commit -m \"$(cat <<'EOF'\nwhy we push late\nEOF\n)\"",
    ] {
        assert!(!held(&run(&h, &r, cmd)), "{cmd}");
    }
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn with_no_denylist_nothing_is_held() {
    let h = home("nodeny");
    let r = repo(&h, "release/1", None);
    let v = run(&h, &r, "git push --mirror origin");
    assert!(!v.contains("held"), "an empty denylist held a push: {v}");
    std::fs::remove_dir_all(&h).ok();
}

/// `n` lines of text in a new file of the repository, committed.
fn add_lines(r: &str, path: &str, n: usize) {
    let full = format!("{r}/{path}");
    std::fs::create_dir_all(std::path::Path::new(&full).parent().unwrap()).unwrap();
    std::fs::write(&full, "x\n".repeat(n)).unwrap();
    assert!(git(r, &["add", "."]) && git(r, &["commit", "-qm", "add"]));
}

#[test]
fn a_large_pr_is_flagged_at_create_and_test_files_do_not_count() {
    let h = home("size");
    let r = repo(&h, "feat", None);
    add_lines(&r, "src/big.rs", 400);
    add_lines(&r, "tests/it/big.rs", 5000);
    let ok = run(&h, &r, "gh pr create --base main --fill");
    assert!(!ok.contains("changed non-test lines"), "400 source lines plus 5000 test lines drew the size warning: {ok}");
    add_lines(&r, "src/more.rs", 400);
    let v = run(&h, &r, "gh pr create --base main --fill");
    assert!(v.contains("PR has 800 changed non-test lines (limit 700)"), "800 source lines drew no size warning: {v}");
    assert!(v.contains("Do now: split it into smaller PRs"), "{v}");
    let ready = run(&h, &r, "gh pr ready");
    assert!(ready.contains("PR has 800 changed non-test lines"), "gh pr ready is not checked: {ready}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_fresh_exempt_marker_silences_and_stops_counting() {
    let h = home("exempt");
    // an exemption loosens, so it comes from the owner's settings file, never from a project file
    std::fs::write(format!("{h}/.anti-hall/settings.json"), r#"{"push_cadence":{"exempt_markers":["order-{session}.flag 600"]}}"#).unwrap();
    let r = repo(&h, "feat", None);
    run(&h, &r, "gh pr create --fill");
    std::fs::write(format!("{h}/order-s1.flag"), "x").unwrap();
    for _ in 0..8 {
        let v = run(&h, &r, "git push origin feat");
        assert!(!v.contains("push #") && !v.contains("after the last push"), "a push under an active order was warned: {v}");
    }
    std::fs::remove_file(format!("{h}/order-s1.flag")).unwrap();
    // the exempt pushes were not counted: the first counted push is #1 and draws nothing
    let v = run(&h, &r, "git push origin feat");
    assert!(!v.contains("push #"), "exempt pushes were counted: {v}");
    std::fs::remove_dir_all(&h).ok();
}

fn held(v: &str) -> bool {
    v.contains("is held") || v.contains("agents never push")
}

#[test]
fn a_denied_branch_push_is_held_in_compound_quoted_and_wrapped_forms() {
    let h = home("denyforms");
    let deny = "[push_cadence]\ndeny_branches = [\"release\"]\n";
    let r = repo(&h, "release", Some(deny));
    for cmd in [
        "git commit -m \"wip\" && git push",
        "git commit -m 'a && b' ; git push origin HEAD",
        "git push origin \"release\"",
        "git push origin 'release'",
        "git push origin 'refs/heads/*:refs/heads/*'",
        "/usr/bin/git push origin release",
        "bash -c 'git push origin release'",
        "git -C . push",
        "echo hi\ngit push",
    ] {
        assert!(held(&run(&h, &r, cmd)), "a push to a denied branch passed: {cmd}");
    }
    // the same command from the parent directory: the cd names the repository the push runs in
    assert!(held(&run(&h, &h, "cd repo && git push origin HEAD")), "cd into the denied branch's repository passed");
    for cmd in ["git push origin feat", "git commit -m \"release\" && git push origin feat", "git push --dry-run origin release"] {
        assert!(!held(&run(&h, &r, cmd)), "a push to an allowed branch was held: {cmd}");
    }
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn compound_pushes_are_counted_for_the_cadence_warning() {
    let h = home("compound");
    let r = repo(&h, "feat", None);
    run(&h, &r, "gh pr create --fill");
    for _ in 0..5 {
        let v = run(&h, &r, "git commit -qm \"wip\" --allow-empty && git push origin feat");
        assert!(!v.contains("push #"), "{v}");
    }
    let v = run(&h, &r, "git commit -qm \"wip\" --allow-empty && git push origin feat");
    assert!(count_warned(&v, 6), "compound pushes were not counted: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_push_inside_a_shell_script_is_counted_once() {
    let h = home("wrapcount");
    let r = repo(&h, "feat", None);
    run(&h, &r, "gh pr create --fill");
    for n in 1..=5 {
        let v = run(&h, &r, "bash -c 'git push origin feat'");
        assert!(!v.contains("push #"), "push {n} inside bash -c was counted twice: {v}");
    }
    let v = run(&h, &r, "bash -c 'git push origin feat'");
    assert!(count_warned(&v, 6), "the 6th push inside bash -c is not push #6: {v}");
    // two real pushes in one line still count twice
    let two = run(&h, &r, "git push origin feat; git push origin feat");
    assert!(count_warned(&two, 8), "two pushes on one line are not both counted: {two}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn an_exempt_push_is_neither_rate_warned_nor_counted() {
    let h = home("exemptrate");
    std::fs::write(format!("{h}/.anti-hall/settings.json"), r#"{"push_cadence":{"exempt_markers":["order-{session}.flag 600"]}}"#).unwrap();
    let r = repo(&h, "release", Some("[push_cadence]\nbranch_rules = [\"release 1 3600\"]\n"));
    std::fs::write(format!("{h}/order-s1.flag"), "x").unwrap();
    for _ in 0..4 {
        let v = run(&h, &r, "git push origin release");
        assert!(!v.contains("per 60 min"), "an exempt push was rate-warned: {v}");
    }
    std::fs::remove_file(format!("{h}/order-s1.flag")).unwrap();
    // the exempt pushes were not counted: the first counted push is inside the rate, the second is not
    let first = run(&h, &r, "git push origin release");
    assert!(!first.contains("per 60 min"), "exempt pushes were counted toward the rate: {first}");
    let second = run(&h, &r, "git push origin release");
    assert!(second.contains("per 60 min"), "a counted push past the rate drew no warning: {second}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn two_worktrees_pushing_one_branch_share_one_count() {
    let h = home("wt");
    let r = repo(&h, "feat", None);
    let wt = format!("{h}/wt");
    assert!(git(&r, &["worktree", "add", "--detach", &wt]));
    run(&h, &r, "gh pr create --fill");
    for n in 0..5 {
        let at = if n % 2 == 0 { &r } else { &wt };
        let v = run(&h, at, "git push origin feat");
        assert!(!v.contains("push #"), "{v}");
    }
    let v = run(&h, &wt, "git push origin feat");
    assert!(count_warned(&v, 6), "the worktrees kept separate counts: {v}");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn the_limits_come_from_the_directory_the_push_runs_in() {
    let h = home("limdir");
    let other = home("limdir2");
    let deny = "[push_cadence]\ndeny_branches = [\"release\"]\n";
    let o = repo(&other, "feat", Some(deny));
    let r = repo(&h, "feat", None);
    assert!(held(&run(&h, &r, &format!("git -C {o} push origin release"))), "the other project's denylist was not applied");
    assert!(held(&run(&h, &r, &format!("cd {o} && git push origin release"))), "the cd'd project's denylist was not applied");
    assert!(!held(&run(&h, &r, "git push origin release")), "this project has no denylist");
    std::fs::remove_dir_all(&h).ok();
    std::fs::remove_dir_all(&other).ok();
}

#[test]
fn heredoc_bodies_and_unclosed_quotes_cannot_hide_a_denied_push() {
    let h = home("heredoc");
    let deny = "[push_cadence]\ndeny_branches = [\"release\"]\n";
    let r = repo(&h, "feat", Some(deny));
    let msg = "git commit -F - <<'EOF'\nDon't push this\nEOF\ngit push origin release";
    assert!(held(&run(&h, &r, msg)), "a heredoc with an apostrophe hid a denied push");
    let sub = "x=$(cat <<'EOF'\nsay don't\nEOF\n) && git push origin release";
    assert!(held(&run(&h, &r, sub)), "a heredoc in a substitution hid a denied push");
    assert!(held(&run(&h, &r, "echo 'oops; git push origin feat")), "an unclosed quote was not held");
    // text in a heredoc body is neither a push nor a cd
    let body = "cat > notes <<EOF\ncd /tmp\ngit push origin release\nEOF\ngit push origin feat";
    assert!(!held(&run(&h, &r, body)), "a heredoc body was read as a push");
    assert!(!held(&run(&h, &r, "git push origin feat")), "a plain push was held");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_denied_push_is_held_after_a_cd_that_may_not_take_effect() {
    let h = home("cdfail");
    let deny = "[push_cadence]\ndeny_branches = [\"release\"]\n";
    let r = repo(&h, "feat", Some(deny));
    for cmd in [
        "bash -c 'cd /tmp'; git push origin release",
        "cd /tmp | cat; git push origin release",
        "cd /nonexistent; git push origin release",
        "(cd /tmp); git push origin release",
        "cd /nonexistent || git push origin release",
        "bash -c 'cd /tmp && :'; git push origin release",
        "cd /tmp && : & git push origin release",
        "cd /nope && : || git push origin release",
        "echo | cd /tmp && git push origin release",
        "bash <<EOF\ncd /tmp\nEOF\ngit push origin release",
        "git push origin release <<EOF\ncd /tmp\nEOF",
    ] {
        assert!(held(&run(&h, &r, cmd)), "a denied push passed after a cd: {cmd}");
    }
    // no cd model: an explicit refspec is judged against every candidate directory, the original one included, even after cd &&
    assert!(held(&run(&h, &r, "cd /tmp && git push origin release")), "cd && hid a denied explicit push");
    assert!(!held(&run(&h, &r, "cd /tmp; git push origin feat")), "an allowed push was held after a cd");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn cd_and_chain_keeps_the_old_directory_as_a_candidate() {
    let h = home("cdand");
    let r = repo(&h, "main", Some("[push_cadence]\ndeny_branches = [\"main\"]\n"));
    let wt = format!("{h}/wt-feat");
    std::fs::create_dir_all(&wt).unwrap();
    assert!(git(&wt, &["init", "-q"]));
    std::fs::write(format!("{wt}/f.txt"), "x\n").unwrap();
    assert!(git(&wt, &["add", "."]) && git(&wt, &["commit", "-qm", "x"]));
    assert!(git(&wt, &["checkout", "-qb", "feat"]));
    // fail-closed by design: the original checkout is on a denied branch, so a HEAD push is held wherever the cd points
    assert!(held(&run(&h, &r, "cd ../wt-feat && git push origin HEAD")), "cd && HEAD push was not held from a denied-branch checkout");
    assert!(held(&run(&h, &r, "cd ../wt-feat; git push origin HEAD")), "cd ; must keep the old directory as a candidate");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn quote_aware_heredocs_hide_nothing_and_shell_heredocs_run() {
    let h = home("hdq");
    let r = repo(&h, "feat", Some("[push_cadence]\ndeny_branches = [\"release\"]\n"));
    for cmd in [
        "echo '<<EOF'\ngit push origin release",
        "# <<X\ngit push origin release",
        "echo $((1<<X))\ngit push origin release",
        "cat <<A-B\nhi\nA-B\ngit push origin release",
        "cat <<\"E\"OF\nhi\nEOF\ngit push origin release",
        "bash <<EOF\ngit push origin release\nEOF",
        "# fix ((x\ngit commit -F- <<EOF\ndon't\nEOF\ngit push origin release",
        "git log --format=%h\\ #%s <<EOF\nhi\nEOF\ngit push origin release",
    ] {
        assert!(held(&run(&h, &r, cmd)), "a denied push passed: {cmd}");
    }
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn a_denied_push_behind_xargs_or_find_exec_is_held() {
    let h = home("xargs");
    let deny = "[push_cadence]\ndeny_branches = [\"release\"]\n";
    let r = repo(&h, "feat", Some(deny));
    for cmd in [
        "echo x | xargs git push origin release",
        "echo x | xargs -n 1 git push origin release",
        "find . -maxdepth 0 -exec git push origin release \\;",
        "find . -maxdepth 0 -execdir git push origin release +",
        "echo x | xargs sudo git push origin release",
    ] {
        assert!(held(&run(&h, &r, cmd)), "a denied push passed behind a runner: {cmd}");
    }
    assert!(!held(&run(&h, &r, "echo x | xargs git push origin feat")), "an allowed push behind xargs was held");
    std::fs::remove_dir_all(&h).ok();
}

#[test]
fn follow_tags_and_push_options_do_not_hide_the_branch() {
    let h = home("opts");
    let deny = "[push_cadence]\ndeny_branches = [\"release\"]\n";
    let r = repo(&h, "feat", Some(deny));
    for cmd in ["git push --follow-tags origin feat", "git push -o ci.skip origin feat", "git push --push-option ci.skip origin feat"] {
        assert!(!held(&run(&h, &r, cmd)), "an allowed push was held: {cmd}");
    }
    assert!(held(&run(&h, &r, "git push -o ci.skip origin release")), "a denied push with an option passed");
    assert!(held(&run(&h, &r, "git push --follow-tags origin release")), "a denied push with --follow-tags passed");
    std::fs::remove_dir_all(&h).ok();
}
