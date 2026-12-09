//! T-326: a rule row with `enforced = false` (guard_rules.rules) is an instruction that no check blocks, and the generated
//! engine-rules skill of both hosts says so beside its tier (guard_rules.skill_unenforced); no enforced row carries that label.
//! `write.no_heredoc` is such a row: no guard refuses a heredoc file write, idle or under load, so the skill must not claim it is
//! enforced. Reads the committed plugin files only (ah-regen --check keeps the skills in step with the registry).
#![allow(clippy::unwrap_used, clippy::expect_used)] // a test crate: a panic is the failure report

use std::path::PathBuf;

fn plugin() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../plugins/anti-hall")
}

#[test]
fn instruction_only_rules_are_labeled_in_both_rules_skills_and_enforced_ones_are_not() {
    let toml: toml::Value = toml::from_str(&std::fs::read_to_string(plugin().join("engine/defaults/guard_rules.toml")).unwrap()).unwrap();
    let label = toml["guard_rules"]["skill_unenforced"]["value"].as_str().unwrap().trim_start_matches(", ").to_string();
    let rows = toml["guard_rules"]["rules"]["value"].as_array().unwrap();
    let unenforced: Vec<&str> = rows
        .iter()
        .filter(|r| r.get("enforced").and_then(toml::Value::as_bool) == Some(false))
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert!(unenforced.contains(&"write.no_heredoc"), "write.no_heredoc has no enforcing guard and must be marked enforced = false");
    for skill in ["skills/engine-rules/SKILL.md", "codex/skills/anti-hall-engine-rules/SKILL.md"] {
        let text = std::fs::read_to_string(plugin().join(skill)).unwrap();
        for line in text.lines().filter(|l| l.starts_with("- `")) {
            let id = line.trim_start_matches("- `").split('`').next().unwrap();
            assert_eq!(line.contains(&label), unenforced.contains(&id), "{skill}: {line}");
        }
        assert!(text.lines().any(|l| l.starts_with("- `write.no_heredoc`") && l.contains(&label)), "{skill} labels write.no_heredoc");
    }
}
