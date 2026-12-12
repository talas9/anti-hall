//! The record of finished checkouts: a checkout whose branch's pull request is merged at the checkout's own head commit.
//!
//! The poller forgets a directory after `cwd_ttl_ms`, so the fact is saved here (`finished.json` in the realtime directory:
//! root -> `{branch, head, number, ts}`) until the checkout is gone, or until a later poll no longer sees the merge at its head
//! (a new commit, a new open pull request). The workspace-reuse-guard reads it; it only trusts a record whose `head` is still the
//! checkout's HEAD. A write that fails leaves the old file, which the guard reads as "not finished": the fail-open direction.
use super::{cfg::Cfg, poll::Repo, repos};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn read(cfg: &Cfg) -> BTreeMap<String, Value> {
    std::fs::read_to_string(repos::file(cfg, "finished")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Bring the record in step with one polled repo (its pull request summary and head commit are fresh).
pub(super) fn track(cfg: &Cfg, repo: &Repo, now: u64) {
    let merged = repo.pr.get("state").and_then(Value::as_str) == Some("merged");
    let head = repo.pr.get("head").and_then(Value::as_str).unwrap_or("");
    let done = merged && !head.is_empty() && head == repo.sha;
    let before = read(cfg);
    let mut all = before.clone();
    if done {
        let number = repo.pr.get("number").cloned().unwrap_or(Value::Null);
        let ts = all.get(&repo.root).filter(|v| v.get("head").and_then(Value::as_str) == Some(head)).and_then(|v| v.get("ts").cloned()).unwrap_or(json!(now));
        all.insert(repo.root.clone(), json!({"branch": repo.branch, "head": head, "number": number, "ts": ts}));
    } else {
        all.remove(&repo.root);
    }
    all.retain(|root, _| std::path::Path::new(root).exists());
    let cap = cfg.int("github_rt.finished_max") as usize;
    while all.len() > cap {
        let Some(old) = all.iter().min_by_key(|(_, v)| v.get("ts").and_then(Value::as_u64).unwrap_or(0)).map(|(k, _)| k.clone()) else { break };
        all.remove(&old);
    }
    if all == before {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(repos::dir(cfg)) {
        crate::discard::note("ghrt_finished_dir", &e.to_string());
        return;
    }
    crate::discard::logged("ghrt_finished_write", crate::atomic::write(repos::file(cfg, "finished"), json!(all).to_string()));
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn repo(root: &str, state: &str, head: &str, sha: &str) -> Repo {
        Repo { root: root.into(), branch: "b".into(), sha: sha.into(), pr: json!({"state": state, "number": 7, "head": head}), ..Repo::default() }
    }

    #[test]
    fn a_merged_pull_request_at_the_checkouts_head_is_recorded_until_it_moves_or_the_checkout_is_gone() {
        let d = crate::testtmp::path(format!("ghrt-finished-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        let root = d.join("ws");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.to_string_lossy().into_owned();
        let cfg = Cfg::shipped().in_dir(&d);
        let sha = "a".repeat(40);
        track(&cfg, &repo(&root, "merged", &sha, &sha), 10);
        // merged at the checkout's head: recorded
        assert_eq!(read(&cfg)[&root]["head"], json!(sha));
        track(&cfg, &repo(&root, "merged", &sha, &sha), 20);
        // the first time it was seen is kept
        assert_eq!(read(&cfg)[&root]["ts"], json!(10));
        track(&cfg, &repo(&root, "merged", &sha, &"b".repeat(40)), 30);
        // the checkout moved past the merged head: dropped
        assert!(read(&cfg).is_empty());
        track(&cfg, &repo(&root, "merged", &sha, &sha), 40);
        track(&cfg, &repo(&root, "open", &sha, &sha), 50);
        // a new open pull request: dropped
        assert!(read(&cfg).is_empty());
        track(&cfg, &repo(&root, "merged", &sha, &sha), 60);
        std::fs::remove_dir_all(&root).unwrap();
        track(&cfg, &repo("/nonexistent-ws", "merged", &sha, &sha), 70);
        // a checkout that is gone is forgotten
        assert!(read(&cfg).is_empty());
        std::fs::remove_dir_all(&d).ok();
    }
}
