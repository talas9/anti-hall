//! `ah-engine folder-size run [--project DIR]`: measure the `.anti-hall` folder of the projects in use that are due (the scheduled job
//! `folder_size` runs it as a subprocess), or of one project now. The work is `procwatch::folder`; this process only lowers its own
//! priority first and prints one JSON line. It deletes nothing.
use crate::clidata::Parsed;
use crate::defaults;
use crate::procwatch::folder;
use std::path::{Path, PathBuf};

/// The verb's handler.
pub fn run_cmd(p: &Parsed) -> i32 {
    let flag = defaults::text("disk_watch.folder_project_flag");
    let only: Option<PathBuf> = match p.rest.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [sub] if sub == defaults::text("disk_watch.folder_sub_run") => None,
        [sub, f, dir] if sub == defaults::text("disk_watch.folder_sub_run") && f == flag => Some(PathBuf::from(dir)),
        _ => {
            eprintln!("{}", defaults::text("disk_watch.folder_msg_usage"));
            return 64;
        }
    };
    let Some(home) = defaults::env_var("home") else { return 0 };
    crate::limits::apply_nice(defaults::num("disk_watch.folder_nice") as i32);
    match folder::run(&crate::paths::dir(), Path::new(&home), crate::health::now_ms() / 1000, only.as_deref()) {
        Ok(v) => {
            println!("{v}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}
