//! Test support shared by the handover and Codex checks: a throw-away sandbox with its own home directory.
#![allow(clippy::unwrap_used, clippy::expect_used)] // test support: a panic is the failure report
use crate::reqenv::RequestEnv;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A temporary sandbox directory for tests.
pub struct Sandbox {
    /// Root directory of the sandbox.
    pub root: PathBuf,
}

impl Sandbox {
    /// Creates a sandbox with a directory name built from `tag`.
    pub fn new(tag: &str) -> Sandbox {
        let root = crate::testtmp::path(format!("ah-codex-{tag}-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(root.join("home/.anti-hall")).unwrap();
        Sandbox { root }
    }

    /// The sandbox home directory as text.
    pub fn home(&self) -> String {
        self.root.join("home").to_string_lossy().into_owned()
    }

    /// A request environment rooted in the sandbox, with extra variables.
    pub fn env(&self, extra: &[(&str, &str)]) -> RequestEnv {
        let mut pairs: Vec<(String, String)> = vec![("HOME".into(), self.home()), ("TMPDIR".into(), self.root.join("tmp").to_string_lossy().into_owned())];
        if let Some(tz) = crate::checks::jsport::date::process_zone() {
            pairs.push(("TZ".into(), tz)); // the request carries the zone this test process runs in
        }
        pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        RequestEnv::from_pairs(pairs)
    }

    /// Writes `text` to the relative path `rel` in the sandbox; returns the path.
    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    /// Backdates the file at `rel` by `secs` seconds.
    pub fn age(&self, rel: &str, secs: u64) {
        let f = std::fs::OpenOptions::new().write(true).open(self.root.join(rel)).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(secs)).unwrap();
    }
}

/// Runs git with `args` in `dir` for test setup.
pub fn git(dir: &Path, args: &[&str]) {
    let st = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
}
