//! The "script was not checked" advisory of the git check: silent for words read out of text and for a clean script the same call
//! writes and runs, still said for a script that could commit or push.
use crate::testtmp;
use ah_engine::reqenv::RequestEnv;
use serde_json::json;

fn verdict(home: &str, command: &str) -> String {
    let env = RequestEnv::from_pairs(vec![("HOME".to_string(), home.to_string())]);
    let payload = json!({"cwd": home, "hook_event_name": "PreToolUse", "session_id": "unchecked", "tool_name": "Bash", "tool_input": {"command": command}});
    format!("{:?}", ah_engine::script::run_forced("git", &payload, &json!({}), "PreToolUse", &env).expect("git script").expect("a verdict"))
}

const NOT_CHECKED: &str = "was not checked for AI credit lines";

fn written(body: &str, run: &str) -> String {
    format!("cat > s.sh <<'E'\n{body}\nE\n{run}")
}

#[test]
fn an_unchecked_script_is_named_only_when_it_could_matter() {
    let home = testtmp::path(format!("ah-gitscript-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let home = std::fs::canonicalize(&home).unwrap().to_string_lossy().into_owned();
    let silent = [
        written("echo hi", "bash s.sh"),
        written("ls", "chmod +x s.sh && ./s.sh 2>&1 | tail -3"),
        "B='landed and pushed. It is live now'; echo \"$B\"".to_string(),
        "python3 - <<'E'\nrep(\"\"\"a\n  x = c.replace(/\\\\\\n/g, ' '); v.push(x); r = /&>\\/dev\\/null/g, 1\n\"\"\")\nE\n".to_string(),
        // a `((` in a quoted string opens no arithmetic: the heredoc after it is still one, its words are no scripts
        "echo \"((\"\ncat >> f.md <<'E'\nsaid (no). NEW LEAD\nE\n".to_string(),
        "python3 -c \"\nprint(a, int((t - 1) / 9))\"\ncat >> f.md <<'E'\nsaid (no). NEW LEAD\nE\n".to_string(),
    ];
    let said = [
        "y=\"$( (( 1<<n )) )\"\nbash /nonexistent/x.sh\nn".to_string(),
        "y=\"$((1<<n))\"\nbash /nonexistent/x.sh\nn".to_string(),
        "bash /nonexistent/x.sh".to_string(),
        "python3 -c 'os.system(\"bash bin/release && echo push\")'".to_string(),
        written("git push --force", "bash s.sh"),
        written("g=git; $g push", "bash s.sh"),
        written("echo hi", "echo ls >> s.sh; bash s.sh"),
        written("echo hi", "sed -i '' s/hi/ho/ s.sh; bash s.sh"),
        written("echo hi", "bash -c 'echo ls >> s.sh'; bash s.sh"),
        "cat > s.sh <<E\necho $X\nE\nbash s.sh".to_string(),
    ];
    let quiet: Vec<String> = silent.iter().map(|c| verdict(&home, c)).collect();
    let loud: Vec<String> = said.iter().map(|c| verdict(&home, c)).collect();
    let credit = format!("git commit -m \"x\n\n{}\"", ["Co-Authored", "By: Claude <noreply@anthropic.com>"].join("-"));
    let blocked = verdict(&home, &written(&credit, "bash s.sh"));
    ah_engine::discard::harmless(std::fs::remove_dir_all(&home)); // keep: scratch cleanup
    for (c, v) in silent.iter().zip(&quiet) {
        assert!(!v.contains(NOT_CHECKED), "{c}: {v}");
    }
    for (c, v) in said.iter().zip(&loud) {
        assert!(v.contains(NOT_CHECKED), "{c}: {v}");
    }
    assert!(blocked.contains("Block"), "a credit line in a script written and run by one call blocks: {blocked}");
}
