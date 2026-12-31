//! `ah-hook update ...`: move the local ah-engine binary (and the thin client itself, when the archive ships it) to an offline file, the
//! latest stable release or the latest dev pre-release, in one command. The port of `hooks/ah-update.sh`, and the one updater: the
//! engine's `engine-update` verb hands off to it, so a broken engine stays fixable and the engine has no network code.
//!
//!   --from FILE [--sha256 X] [--yes]   offline: FILE is a release .tar.gz or a bare binary. Expected sha256 = --sha256, else the
//!                                      SHA256SUMS next to FILE, else the plugin's ah-engine.lock; with none of them the sha is
//!                                      printed and --yes is required (exit 3)
//!   --channel stable|dev               latest ah-engine-v* release / ah-engine-dev-<sha8> pre-release (the dev channel also syncs the
//!                                      matching plugin files when the live kit is installed)
//!   --rollback                         restore the previous binaries (bin/ah-engine.prev, bin/ah-hook.prev); run twice to toggle
//!   --auto                             honour the engine.autoUpdate setting (off|stable|dev) and the daily limit
//!   --force                            reinstall even when the installed sha equals the new one (also lifts the routine's dirty/downgrade guards)
//! options: --launcher FILE, --dry-run, --extract-to PATH, --no-restart, --no-plugin, --live-select LIST, -v, --json (ignored), --help
//!
//! Steps: verify -> smoke test (`<new> version`) -> launcher self-test -> atomic swap into bin/ (previous kept as `.prev`) -> the thin
//! client swapped too when the archive holds one (and put back at once when it fails its own self-test) -> restart the daemon.
//! Nothing is deleted; a failure at any step keeps the old binaries. Every failure says three things (what failed, what is installed
//! now, one exact next step). Exit: 0 done / already current / nothing to do, 1 failed (old binary kept), 2 usage, 3 --yes needed.
//!
//! Every URL, timeout, channel name, command line and text comes from `[updater.*]` / `msg.updater_*` in the plugin's
//! `engine/defaults`; a file that lacks one makes the command exit 1 with the missing key named.

use crate::cfg::Settings;
use crate::install::{
    Ran, make_exec, restore_binary, restore_saved_binary, run_limited, run_limited_split,
    sha256_file, subst, verify_install,
};
use crate::integrity::Integ;
use crate::launcher::child_command;
use crate::rec::{self, epoch_s};
use crate::util::{env_nonempty, fill};
use std::fs;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Why a download did not come.
#[derive(Debug, PartialEq, Eq)]
enum Why {
    /// The network is unreachable (the downloader could not resolve, connect or keep a connection).
    Offline,
    /// GitHub's API limit is used up; the epoch second it resets at, when it said.
    RateLimited(Option<u64>),
    /// The server answered an error status (and the API limit is not what is used up).
    Http,
    /// Anything else: no downloader, a timeout, a killed or capped download.
    Other,
}

/// What a downloader's exit status says ([`Uc`]'s `updater.fetch_exit_*` lists).
enum Class {
    Offline,
    Http,
    Other,
}

/// Every `[updater.*]` setting, read once.
struct Uc {
    repo: String,
    api_base: String,
    download_base: String,
    git_url: String,
    ch_stable: String,
    ch_dev: String,
    pre_stable: String,
    pre_dev: String,
    default_channel: String,
    sums_asset: String,
    commit_asset: String,
    per_page: u64,
    connect_s: u64,
    download_s: u64,
    run_s: u64,
    git_s: u64,
    live_s: u64,
    max_bytes: u64,
    auto_interval_s: u64,
    selftest_s: u64,
    stale_lock_s: u64,
    kill_grace: Duration,
    poll: Duration,
    restart_pause: Duration,
    status_tries: u64,
    log_max: u64,
    log_keep: usize,
    excerpt_chars: usize,
    lock_dir: String,
    log_file: String,
    checked_file: String,
    installed_file: String,
    tmp_prefix: String,
    prev_suffix: String,
    kit_dir: String,
    kit_state: String,
    kit_script: String,
    kit_bundle: String,
    kit_plugin: String,
    kit_shell: String,
    sums_file: String,
    lock_file: String,
    tar_list: Vec<String>,
    tar_cat: Vec<String>,
    tar_unpack: Vec<String>,
    curl_cmd: Vec<String>,
    curl_cmd_test: Vec<String>,
    wget_cmd: Vec<String>,
    attest_cmd: Vec<String>,
    attest_auth: Vec<String>,
    git_init: Vec<String>,
    git_fetch: Vec<String>,
    git_archive: Vec<String>,
    engine_stop: String,
    engine_serve: String,
    engine_serve_args: Vec<String>,
    engine_status: String,
    engine_version: String,
    member_engine: String,
    member_hook: String,
    plugin_dir_in_repo: String,
    setting_section: String,
    setting_auto: Vec<String>,
    words_on: Vec<String>,
    arg_finish_restart: String,
    engine_verb_update: String,
    flag_from_local: String,
    flag_source: String,
    flag_yes: String,
    flag_force: String,
    flag_auto: String,
    source_release: String,
    source_file: String,
    stage_dir: String,
    asset_name: String,
    routine_feature: String,
    record_file: String,
    engine_version_json: Vec<String>,
    /// `updater.heal_flag`, read outside the required set: empty on an older plugin (no heal form then).
    heal_flag: String,
    /// The settings below are read outside the required set too: a plugin that predates them keeps the old behaviour (empty / 0 / false).
    /// `updater.rate_limit_url`: the free endpoint that says whether GitHub's API limit is used up (empty: a failure is not probed).
    rate_limit_url: String,
    /// `updater.releases_page_param` / `updater.list_max_pages`: the extra pages of the release list (empty / 0 or 1: the first page only).
    page_param: String,
    max_pages: u64,
    /// `updater.wget_cmd_limited`: the wget form with the connect and https limits curl has (empty: `updater.wget_cmd`).
    wget_cmd_limited: Vec<String>,
    /// `updater.require_attestation`: a build whose attestation could not be checked is refused.
    require_attest: bool,
}

fn text(s: &Settings, k: &str) -> Result<String, String> {
    s.shipped(k)
        .and_then(|v| v.as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .ok_or_else(|| k.to_string())
}

fn num(s: &Settings, k: &str) -> Result<u64, String> {
    s.shipped(k)
        .and_then(|v| v.as_integer())
        .ok_or_else(|| k.to_string())?;
    Ok(s.num(k))
}

fn list(s: &Settings, k: &str) -> Result<Vec<String>, String> {
    let v: Vec<String> = s
        .shipped(k)
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if v.is_empty() {
        Err(k.to_string())
    } else {
        Ok(v)
    }
}

impl Uc {
    /// Every key, with the names of those the plugin lacks (each then reads as empty / 0): the caller decides which it needs.
    fn load(s: &Settings) -> (Uc, Vec<String>) {
        let missing = std::cell::RefCell::new(Vec::new());
        let miss = |r: Result<String, String>| {
            r.unwrap_or_else(|k| {
                missing.borrow_mut().push(k);
                String::new()
            })
        };
        let t = |k: &str| miss(text(s, &format!("updater.{k}")));
        let n = |k: &str| {
            num(s, &format!("updater.{k}")).unwrap_or_else(|k| {
                missing.borrow_mut().push(k);
                0
            })
        };
        let l = |k: &str| {
            list(s, &format!("updater.{k}")).unwrap_or_else(|k| {
                missing.borrow_mut().push(k);
                Vec::new()
            })
        };
        let c = Uc {
            repo: t("repo"),
            api_base: t("api_base"),
            download_base: t("download_base"),
            git_url: t("git_url"),
            ch_stable: t("channel_stable"),
            ch_dev: t("channel_dev"),
            pre_stable: t("tag_prefix_stable"),
            pre_dev: t("tag_prefix_dev"),
            default_channel: t("default_channel"),
            sums_asset: t("sums_asset"),
            commit_asset: t("commit_asset"),
            per_page: n("list_per_page"),
            connect_s: n("connect_timeout_s"),
            download_s: n("download_timeout_s"),
            run_s: n("run_timeout_s").max(1),
            git_s: n("git_timeout_s"),
            live_s: n("go_live_timeout_s"),
            max_bytes: n("max_download_bytes"),
            auto_interval_s: n("auto_interval_s"),
            selftest_s: n("launcher_selftest_timeout_s").max(1),
            stale_lock_s: n("stale_lock_s"),
            kill_grace: Duration::from_secs(n("kill_grace_s")),
            poll: Duration::from_millis(n("poll_ms").max(1)),
            restart_pause: Duration::from_millis(n("restart_pause_ms")),
            status_tries: n("status_tries"),
            log_max: n("log_max_bytes"),
            log_keep: n("log_keep_lines") as usize,
            excerpt_chars: n("excerpt_chars") as usize,
            lock_dir: t("file_lock"),
            log_file: t("file_log"),
            checked_file: t("file_checked"),
            installed_file: t("file_installed"),
            tmp_prefix: t("tmp_prefix"),
            prev_suffix: t("prev_suffix"),
            kit_dir: t("kit_dir"),
            kit_state: t("kit_state_file"),
            kit_script: t("kit_script"),
            kit_bundle: t("kit_bundle"),
            kit_plugin: t("kit_bundle_plugin"),
            kit_shell: t("kit_shell"),
            sums_file: t("sums_file"),
            lock_file: t("plugin_lock_file"),
            tar_list: l("tar_list_cmd"),
            tar_cat: l("tar_cat_cmd"),
            tar_unpack: l("tar_unpack_cmd"),
            curl_cmd: l("curl_cmd"),
            curl_cmd_test: l("curl_cmd_test"),
            wget_cmd: l("wget_cmd"),
            attest_cmd: l("attest_cmd"),
            attest_auth: l("attest_auth_cmd"),
            git_init: l("git_init_cmd"),
            git_fetch: l("git_fetch_cmd"),
            git_archive: l("git_archive_cmd"),
            engine_stop: t("engine_verb_stop"),
            engine_serve: t("engine_verb_serve"),
            engine_serve_args: l("engine_serve_args"),
            engine_status: t("engine_verb_status"),
            engine_version: t("engine_verb_version"),
            member_engine: miss(text(s, "install.member_engine")),
            member_hook: miss(text(s, "install.member_hook")),
            plugin_dir_in_repo: t("plugin_dir_in_repo"),
            setting_section: t("setting_section"),
            setting_auto: l("setting_auto_words"),
            words_on: l("words_on"),
            arg_finish_restart: t("arg_finish_restart"),
            engine_verb_update: t("engine_verb_update"),
            flag_from_local: t("engine_flag_from_local"),
            flag_source: t("engine_flag_source"),
            flag_yes: t("engine_flag_yes"),
            flag_force: t("engine_flag_force"),
            flag_auto: t("engine_flag_auto"),
            source_release: t("install_source_release"),
            source_file: t("install_source_file"),
            stage_dir: t("stage_dir"),
            asset_name: t("asset_name"),
            routine_feature: t("routine_feature"),
            record_file: t("install_record_file"),
            engine_version_json: l("engine_version_json_args"),
            heal_flag: text(s, "updater.heal_flag").unwrap_or_default(),
            rate_limit_url: text(s, "updater.rate_limit_url").unwrap_or_default(),
            page_param: text(s, "updater.releases_page_param").unwrap_or_default(),
            max_pages: num(s, "updater.list_max_pages").unwrap_or(1),
            wget_cmd_limited: list(s, "updater.wget_cmd_limited").unwrap_or_default(),
            require_attest: s
                .shipped("updater.require_attestation")
                .and_then(toml::Value::as_bool)
                .unwrap_or(false),
        };
        let missing = missing.into_inner();
        (c, missing)
    }
}

/// The first missing key a run of this kind needs (rollback: neither the network nor the install keys; `--from`: no network key).
/// The two key lists are plugin settings read outside `Uc`: a plugin without them needs every key, as before T-360.
fn first_needed(s: &Settings, missing: &[String], o: &Opt) -> Option<String> {
    let listed = |key: &str| -> Vec<String> {
        s.shipped(key)
            .and_then(toml::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (net_keys, inst_keys) = (
        listed("updater.keys_network"),
        listed("updater.keys_install"),
    );
    missing
        .iter()
        .find(|k| {
            let net = net_keys.contains(k);
            let inst = inst_keys.contains(k);
            if o.rollback || o.finish_restart {
                !net && !inst
            } else if o.from.is_some() {
                !net
            } else {
                true
            }
        })
        .cloned()
}

// ---- command line -------------------------------------------------------------------------------------------------------------

#[derive(Default)]
struct Opt {
    from: Option<PathBuf>,
    sha: Option<String>,
    channel: Option<String>,
    rollback: bool,
    auto: bool,
    yes: bool,
    dry: bool,
    extract_to: Option<PathBuf>,
    no_restart: bool,
    no_plugin: bool,
    verbose: bool,
    help: bool,
    live_select: Option<String>,
    launcher: Option<PathBuf>,
    finish_restart: bool,
    check_release: bool,
    force: bool,
    /// The session start's self-heal of a broken engine (D3): rollback to a proven previous engine, else the pinned release.
    heal: bool,
}

fn parse(c: &Uc, args: &[String]) -> Result<Opt, String> {
    let mut o = Opt::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().unwrap_or_default();
        match a.as_str() {
            "--from" => o.from = Some(PathBuf::from(val())),
            "--sha256" => o.sha = Some(val()),
            "--channel" => o.channel = Some(val()),
            "--rollback" => o.rollback = true,
            "--auto" => o.auto = true,
            "--yes" | "-y" => o.yes = true,
            "--dry-run" => o.dry = true,
            "--extract-to" => o.extract_to = Some(PathBuf::from(val())),
            "--no-restart" => o.no_restart = true,
            "--no-plugin" => o.no_plugin = true,
            "--check-release" => o.check_release = true,
            "--force" => o.force = true,
            "--live-select" => o.live_select = Some(val()),
            "--launcher" => o.launcher = Some(PathBuf::from(val())),
            "--config" => {
                val();
            }
            "-v" => o.verbose = true,
            "--json" => {}
            "-h" | "--help" => o.help = true,
            x if x == c.arg_finish_restart => o.finish_restart = true,
            x if !c.heal_flag.is_empty() && x == c.heal_flag => o.heal = true,
            other => return Err(other.to_string()),
        }
    }
    Ok(o)
}

fn is_sha(x: &str) -> bool {
    x.len() == 64 && x.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// The entry for `name` in a SHA256SUMS text (`<sha>  name` or `<sha> *name`).
fn sums_entry(t: &str, name: &str) -> Option<String> {
    t.lines().find_map(|l| {
        let mut f = l.split_whitespace();
        let (sha, file) = (f.next()?, f.next()?);
        (file == name || file.strip_prefix('*') == Some(name)).then(|| sha.to_string())
    })
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let source = fs::symlink_metadata(from)?;
    if fs::symlink_metadata(to).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    if source.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)
    } else if source.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

fn safe_parents(root: &Path, rel: &Path) -> bool {
    if fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink())
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return false;
    }
    let mut path = root.to_path_buf();
    let Some(parent) = rel.parent() else {
        return rel.as_os_str().is_empty();
    };
    for component in parent.components() {
        if !matches!(component, std::path::Component::Normal(_)) {
            return false;
        }
        path.push(component);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return false;
        }
    }
    true
}

#[derive(PartialEq, Eq)]
enum TreeEntry {
    File(String),
    Link(PathBuf),
}

fn tree_inventory(
    root: &Path,
    dir: &Path,
) -> std::io::Result<std::collections::BTreeMap<PathBuf, TreeEntry>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            files.extend(tree_inventory(root, &path)?);
        } else if let Ok(relative) = path.strip_prefix(root) {
            let entry = if metadata.file_type().is_symlink() {
                TreeEntry::Link(fs::read_link(&path)?)
            } else {
                TreeEntry::File(
                    sha256_file(&path)
                        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))?,
                )
            };
            files.insert(relative.to_path_buf(), entry);
        }
    }
    Ok(files)
}

/// Whether an exit `code` is the role gate's refusal (`refuse`, from `roles.refuse_exit`; 0 = unknown, never a match).
fn refusal_exit(code: Option<i32>, refuse: u64) -> bool {
    refuse != 0 && code.and_then(|c| u64::try_from(c).ok()) == Some(refuse)
}

fn stamp_dash(t: u64) -> String {
    let s = rec::stamp_name(t); // 20261130T005320Z
    format!("{}-{}", &s[..8], &s[9..15])
}

// ---- the run ---------------------------------------------------------------------------------------------------------------------

struct U<'a> {
    s: &'a Settings,
    c: Uc,
    o: Opt,
    test: bool,
    dir: PathBuf,
    bin: PathBuf,
    hook_bin: PathBuf,
    log: PathBuf,
    tmp: PathBuf,
    lockdir: PathBuf,
    have_lock: bool,
    proot: PathBuf,
    live: bool,
    kit: PathBuf,
    integ: Option<Integ>,
    itok: String,
    ilocked: bool,
    smoke_version: String,
    keep_scratch: bool,
    /// The installer's lock (`install.dir_lock`) while the heal holds it, so `install --auto` and the heal never swap at once.
    boot_lock: Option<PathBuf>,
    limit: Duration,
    /// Where an update is (the failure record's `phase`): target, smoke_defaults, routine, golive, rollback.
    phase: &'static str,
    /// The release this run installs (tag or file), for the failure record.
    target: String,
    /// The plugin roots the candidate was proven against (the failure record's `roots`).
    roots: Vec<PathBuf>,
    /// The failure record's settings (`None`: the plugin predates it, nothing is recorded).
    fcfg: Option<crate::upfail::FailCfg>,
    /// The candidate passed the load proof (T-360): no hand-off without it.
    proved: bool,
    /// The heal's plugin-root cap pin, when the heal's target was capped to it: the one downgrade the heal may ask the routine for.
    heal_pin: Option<String>,
    /// The `first_at` of a failed-undo record whose backoff this heal skips: written to `updater.heal_bypass_file` once the heal holds
    /// its locks, so the same record never lets a heal skip its backoff twice.
    heal_bypass: Option<u64>,
}

impl Drop for U<'_> {
    fn drop(&mut self) {
        self.install_unlock();
        if !self.keep_scratch && !self.tmp.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.tmp); // keep: the updater's own scratch directory
        }
        if self.have_lock {
            self.drop_lock();
        }
        if let Some(b) = self.boot_lock.take() {
            let _ = fs::remove_dir(b); // keep: the installer lock this heal took, empty
        }
    }
}

impl U<'_> {
    fn m(&self, key: &str, subs: &[(&str, &str)]) -> String {
        self.s.msg(key, subs)
    }

    /// One line to stdout (a closed pipe is ignored) and to the update log.
    fn say(&self, line: &str) {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        rec::append_line(&self.log, self.c.log_max, self.c.log_keep, line);
    }

    fn vsay(&self, line: &str) {
        if self.o.verbose {
            self.say(line);
        }
    }

    fn run_in(
        &self,
        argv: &[String],
        envs: &[(&str, &Path)],
        out: Option<&Path>,
        limit: Duration,
    ) -> Ran {
        run_limited(argv, envs, out, limit, self.c.kill_grace, self.c.poll)
    }

    /// The installed engine's version line (`<bin> version` in a scratch state), empty when it does not answer one.
    fn installed_version(&self) -> String {
        if !self.tmp.is_dir() {
            return String::new();
        }
        let ub = self.bin.clone();
        let out = self.tmp.join("installed.out");
        let st = self.tmp.join("state");
        let (root, dirk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
        let envs = [
            (root.as_str(), self.proot.as_path()),
            (dirk.as_str(), st.as_path()),
        ];
        let argv = vec![ub.display().to_string(), self.c.engine_version.clone()];
        if !ub.exists()
            || !matches!(
                self.run_in(&argv, &envs, Some(&out), self.limit),
                Ran::Done(0)
            )
        {
            return String::new();
        }
        fs::read_to_string(&out)
            .ok()
            .and_then(|t| t.lines().next().map(str::to_string))
            .filter(|v| v.starts_with(|ch: char| ch.is_ascii_digit()))
            .unwrap_or_default()
    }

    /// Record a failed automatic run (T-360 item 5): only an automatic run, only while this run holds the update lock. `wait` false
    /// for a hold that is no failure (the plugin pin): the next automatic run may try at once.
    fn record_failure(&self, reason_code: &str, detail: &str, state: &str, wait: bool) {
        if !self.o.auto || !self.have_lock || self.o.dry {
            return;
        }
        let Some(fc) = &self.fcfg else { return };
        let mut f = serde_json::Map::new();
        let channel = self.o.channel.clone().unwrap_or_default();
        f.insert("channel".into(), channel.into());
        f.insert("target".into(), self.target.clone().into());
        f.insert("running".into(), self.installed_version().into());
        f.insert("phase".into(), self.phase.into());
        f.insert("reason_code".into(), reason_code.into());
        f.insert("detail".into(), detail.into());
        f.insert(
            "roots".into(),
            self.roots
                .iter()
                .map(|r| serde_json::Value::from(r.display().to_string()))
                .collect::<Vec<_>>()
                .into(),
        );
        f.insert("state".into(), state.into());
        f.insert("log".into(), self.log.display().to_string().into());
        let origin = self.s.text("updater.record_heal_origin");
        if self.o.heal && !origin.is_empty() {
            f.insert("origin".into(), origin.into());
        }
        fc.write(&self.dir, epoch_s(), f, wait);
    }

    /// A successful update: the failure record goes. A heal clears only a record it can speak for: one the heal wrote, one whose
    /// phase is in `updater.heal_clear_phases`, or one that says the undo failed (the heal just put a loading engine in place). A
    /// failed update of some other kind (its backoff, its notice) stays.
    fn clear_failure(&self) {
        let Some(fc) = self.fcfg.as_ref().filter(|_| !self.o.dry) else {
            return;
        };
        if self.o.heal
            && let Some(rec) = fc.read(&self.dir)
            && !self.heal_owns(&rec)
            && !self.undo_failed(&rec)
        {
            return;
        }
        fc.clear(&self.dir);
        if let Some(f) = self.heal_bypass_file() {
            let _ = fs::remove_file(f); // keep: the bypass mark of a record that is gone
        }
    }

    /// A record the heal speaks for: one a heal wrote (origin `updater.record_heal_origin`) or of a phase in
    /// `updater.heal_clear_phases`. Only such a record's backoff makes the heal wait; any other failed update's stays its own.
    fn heal_owns(&self, rec: &serde_json::Map<String, serde_json::Value>) -> bool {
        let field = |k: &str| rec.get(k).and_then(|v| v.as_str()).unwrap_or_default();
        let origin = self.s.text("updater.record_heal_origin");
        (!origin.is_empty() && field("origin") == origin)
            || self
                .s
                .list("updater.heal_clear_phases")
                .iter()
                .any(|p| p == field("phase"))
    }

    /// A record that says the undo failed (`updater.record_state_restore_failed`).
    fn undo_failed(&self, rec: &serde_json::Map<String, serde_json::Value>) -> bool {
        let undo = self.s.text("updater.record_state_restore_failed");
        !undo.is_empty() && rec.get("state").and_then(|v| v.as_str()) == Some(undo.as_str())
    }

    /// The file that keeps the `first_at` of the failed-undo record whose backoff a heal skipped (`updater.heal_bypass_file`).
    /// `None`: the plugin names none, and no heal skips a backoff.
    fn heal_bypass_file(&self) -> Option<PathBuf> {
        let name = self.s.text("updater.heal_bypass_file");
        (!name.is_empty()).then(|| self.dir.join(name))
    }

    /// The `first_at` of `rec` when the heal may skip its backoff now: the record says the undo failed and no heal has skipped it
    /// before (its `first_at` is not the one in [`Self::heal_bypass_file`]).
    fn heal_may_skip(&self, rec: &serde_json::Map<String, serde_json::Value>) -> Option<u64> {
        let file = self.heal_bypass_file()?;
        let first = rec.get("first_at").and_then(serde_json::Value::as_u64)?;
        let done = fs::read_to_string(file)
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok());
        (self.undo_failed(rec) && done != Some(first)).then_some(first)
    }

    /// The state line of a failure that touched nothing.
    fn unchanged(&self) -> String {
        let kit_engine = self
            .kit
            .join(&self.c.kit_bundle)
            .join(&self.c.member_engine);
        let ub = if self.live && kit_engine.exists() {
            kit_engine
        } else {
            self.bin.clone()
        };
        let mut ver = String::new();
        if ub.exists() && self.tmp.is_dir() {
            let out = self.tmp.join("cur.out");
            let st = self.tmp.join("state");
            let root = self.s.text("env.plugin_root");
            let dirk = self.s.text("env.dir");
            let envs = [
                (root.as_str(), self.proot.as_path()),
                (dirk.as_str(), st.as_path()),
            ];
            let argv = vec![ub.display().to_string(), self.c.engine_version.clone()];
            if matches!(
                self.run_in(&argv, &envs, Some(&out), self.limit),
                Ran::Done(0)
            ) {
                ver = fs::read_to_string(&out)
                    .ok()
                    .and_then(|t| t.lines().next().map(str::to_string))
                    .unwrap_or_default();
            }
        }
        if ver.starts_with(|ch: char| ch.is_ascii_digit()) {
            self.m("msg.updater_unchanged_known", &[("version", &ver)])
        } else {
            self.m("msg.updater_unchanged_unknown", &[])
        }
    }

    /// A failure: what failed, what is installed now, one next step. Returns the exit code.
    fn fail(&mut self, key: &str, subs: &[(&str, &str)]) -> i32 {
        if key == "msg.updater_restore_failed" {
            self.keep_scratch = true;
        }
        let body = self.m(key, subs);
        let mut parts = body.splitn(3, '\n').map(str::to_string);
        let (what, state, next) = (
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        );
        let un = if state.contains("{unchanged}") {
            self.unchanged()
        } else {
            String::new()
        };
        let state = fill(&state, &[("unchanged", &un)]);
        let line = self.m(
            "msg.updater_fail_frame",
            &[("what", &what), ("state", &state), ("next", &next)],
        );
        for l in line.lines() {
            self.say(l);
        }
        let state = if key == "msg.updater_restore_failed" {
            "restore_failed"
        } else if self
            .s
            .list("updater.failure_restored_msgs")
            .iter()
            .any(|k| k == key)
        {
            "restored"
        } else {
            "unchanged"
        };
        // the reason code is the message key's own name, without its section and the updater's name prefix
        let name = key.rsplit('.').next().unwrap_or(key);
        let reason = name.strip_prefix("updater_").unwrap_or(name);
        self.record_failure(reason, &what, state, true);
        self.install_unlock();
        1
    }

    fn usage_err(&self, key: &str, subs: &[(&str, &str)]) -> i32 {
        let what = self.m(key, subs);
        let usage = self.m(
            "msg.updater_usage_hint",
            &[("stable", &self.c.ch_stable), ("dev", &self.c.ch_dev)],
        );
        crate::util::say(&self.m(
            "msg.updater_usage_frame",
            &[("what", &what), ("usage", &usage)],
        ));
        2
    }

    fn install_unlock(&mut self) {
        if self.ilocked {
            if let Some(i) = &self.integ {
                i.lock_give(&self.itok);
            }
            self.ilocked = false;
        }
    }

    /// Hold the shared install lock before bin/ is touched; a held lock fails the update with the old binary kept.
    fn install_lock(&mut self) -> bool {
        let Some(i) = &self.integ else { return true };
        if !i.lock_take(&self.itok, i.lock_wait) {
            let holder = fs::read_to_string(&i.owner_f).unwrap_or_default();
            let log = self.dir.join(self.s.text("files.integrity_log"));
            self.fail(
                "msg.updater_install_lock_held",
                &[
                    ("holder", holder.trim()),
                    ("log", &log.display().to_string()),
                ],
            );
            return false;
        }
        self.ilocked = true;
        true
    }

    fn record(&self) {
        if let Some(i) = &self.integ {
            i.record(); // under this update's hold: no check can run between the swap and the record
        }
    }

    /// `<binary> version` must answer within the limit with a version (and the expected one, if known).
    fn smoke(&mut self, binary: &Path, expected: &str) -> bool {
        let out = self.tmp.join("version.out");
        let st = self.tmp.join("state");
        let (root, dirk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
        let envs = [
            (root.as_str(), self.proot.as_path()),
            (dirk.as_str(), st.as_path()),
        ];
        let b = binary.display().to_string();
        let argv = vec![b.clone(), self.c.engine_version.clone()];
        let r = self.run_in(&argv, &envs, Some(&out), self.limit);
        let first = fs::read_to_string(&out).unwrap_or_default();
        let head: String = first
            .chars()
            .take(self.c.excerpt_chars)
            .collect::<String>()
            .replace('\n', " ");
        match r {
            Ran::TimedOut => {
                self.say(&self.m(
                    "msg.updater_smoke_timeout",
                    &[
                        ("binary", &b),
                        ("seconds", &self.limit.as_secs().to_string()),
                    ],
                ));
                return false;
            }
            Ran::CannotStart => {
                self.say(&self.m(
                    "msg.updater_smoke_failed",
                    &[("binary", &b), ("code", "-1"), ("output", &head)],
                ));
                return false;
            }
            Ran::Done(code) if code != 0 => {
                self.say(&self.m(
                    "msg.updater_smoke_failed",
                    &[
                        ("binary", &b),
                        ("code", &code.to_string()),
                        ("output", &head),
                    ],
                ));
                return false;
            }
            Ran::Done(_) => {}
        }
        let reported = first.lines().next().unwrap_or("").to_string();
        if !reported.starts_with(|ch: char| ch.is_ascii_digit()) {
            self.say(&self.m(
                "msg.updater_smoke_not_version",
                &[("binary", &b), ("reported", &reported)],
            ));
            return false;
        }
        if !expected.is_empty() && !reported.contains(expected) {
            self.say(&self.m(
                "msg.updater_smoke_wrong_version",
                &[("reported", &reported), ("expected", expected)],
            ));
            return false;
        }
        self.smoke_version = reported;
        true
    }

    fn fetch(&self, url: &str, out: &Path) -> bool {
        self.fetch_why(url, out).is_ok()
    }

    /// One download under the configured limits. A failure says why: the network is unreachable, the server answered an error
    /// (then GitHub's rate-limit endpoint tells a used-up API limit apart from any other error), or anything else.
    fn fetch_why(&self, url: &str, out: &Path) -> Result<(), Why> {
        let (kind, ran) = self.download(url, out);
        match ran {
            Ran::Done(0) => Ok(()),
            Ran::Done(code) => match self.exit_class(&kind, code) {
                Class::Offline => Err(Why::Offline),
                Class::Http => Err(self.http_failure()),
                Class::Other => Err(Why::Other),
            },
            Ran::TimedOut | Ran::CannotStart => Err(Why::Other),
        }
    }

    /// Run the downloader for `url` into `out`: curl, else wget. The files it may write are capped at `updater.max_download_bytes`
    /// whichever program runs (the kernel's file-size limit: curl's `--max-filesize` does not bound a body of unknown length and wget
    /// has no such option), so a program with no size flag of its own is held to the same limit.
    fn download(&self, url: &str, out: &Path) -> (String, Ran) {
        let (conn, dl, max) = (
            self.c.connect_s.to_string(),
            self.c.download_s.to_string(),
            self.c.max_bytes.to_string(),
        );
        let o = out.display().to_string();
        let subs = [
            ("connect", conn.as_str()),
            ("max_time", dl.as_str()),
            ("max_size", max.as_str()),
            ("out", o.as_str()),
            ("url", url),
        ];
        let have = crate::install::on_path;
        let cmd = if self.test {
            &self.c.curl_cmd_test
        } else {
            &self.c.curl_cmd
        };
        // the program's name keys its exit statuses (`updater.fetch_exit_offline`); the test form is curl's
        let (kind, argv) = if cmd.first().is_some_and(|p| have(p)) {
            (
                self.c.curl_cmd.first().cloned().unwrap_or_default(),
                subst(cmd, &subs),
            )
        } else if self.c.wget_cmd.first().is_some_and(|p| have(p)) {
            let wget = if self.c.wget_cmd_limited.is_empty() {
                &self.c.wget_cmd
            } else {
                &self.c.wget_cmd_limited
            };
            (
                self.c.wget_cmd.first().cloned().unwrap_or_default(),
                subst(wget, &subs),
            )
        } else {
            return (String::new(), Ran::CannotStart);
        };
        let run = |argv: &[String]| {
            crate::install::run_limited_capped(
                argv,
                &[],
                None,
                Duration::from_secs(self.c.download_s + self.c.connect_s),
                self.c.kill_grace,
                self.c.poll,
                (self.c.max_bytes > 0).then_some(self.c.max_bytes),
            )
        };
        let mut ran = run(&argv);
        // the limited wget form uses options an older or BusyBox wget may not know: a usage error runs the plain form instead
        if let Ran::Done(code) = ran
            && argv != subst(&self.c.wget_cmd, &subs)
            && kind == self.c.wget_cmd.first().cloned().unwrap_or_default()
            && self.in_list("updater.fetch_exit_usage", &kind, code)
        {
            ran = run(&subst(&self.c.wget_cmd, &subs));
        }
        (kind, ran)
    }

    /// Whether `code` is in the list the shipped table `key` holds for the download program `kind`.
    fn in_list(&self, key: &str, kind: &str, code: i32) -> bool {
        self.s
            .shipped(key)
            .and_then(|v| v.get(kind))
            .and_then(toml::Value::as_array)
            .is_some_and(|a| a.iter().any(|c| c.as_integer() == Some(i64::from(code))))
    }

    /// Which class a downloader's exit status belongs to: `updater.fetch_exit_offline` lists, per program, the statuses that mean the
    /// network is unreachable, `updater.fetch_exit_http` the ones that mean the server answered an error status.
    fn exit_class(&self, kind: &str, code: i32) -> Class {
        let listed = |key: &str| self.in_list(key, kind, code);
        if listed("updater.fetch_exit_offline") {
            Class::Offline
        } else if listed("updater.fetch_exit_http") {
            Class::Http
        } else {
            Class::Other
        }
    }

    /// The downloader got an HTTP error status: ask GitHub's rate-limit endpoint (free, never counted) whether the API limit is used
    /// up. Unreachable now: offline. No endpoint configured, or an answer that says some budget is left: just an HTTP error.
    fn http_failure(&self) -> Why {
        if self.c.rate_limit_url.is_empty() {
            return Why::Http;
        }
        let url = fill(&self.c.rate_limit_url, &[("api", &self.c.api_base)]);
        let probe = self.tmp.join("rate-limit.out");
        let (kind, ran) = self.download(&url, &probe);
        match ran {
            Ran::Done(0) => {}
            Ran::Done(code) if matches!(self.exit_class(&kind, code), Class::Offline) => {
                return Why::Offline;
            }
            _ => return Why::Other,
        }
        let reading = fs::read_to_string(&probe)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        let core = reading.as_ref().and_then(|v| {
            let path = self.s.text("updater.rate_limit_core_path");
            path.split('.').try_fold(v, |v, k| v.get(k))
        });
        let left = core.and_then(|c| c.get(self.s.text("updater.rate_limit_remaining_field")));
        if left.and_then(serde_json::Value::as_u64) == Some(0) {
            let reset = core
                .and_then(|c| c.get(self.s.text("updater.rate_limit_reset_field")))
                .and_then(serde_json::Value::as_u64);
            return Why::RateLimited(reset);
        }
        Why::Http
    }

    /// Fail a run for a download that did not come: a used-up GitHub API limit and an unreachable network say so; anything else
    /// says the step's own message.
    fn fail_fetch(&mut self, why: &Why, key: &str, subs: &[(&str, &str)]) -> i32 {
        match why {
            Why::Offline => self.fail("msg.updater_offline", &[]),
            Why::RateLimited(reset) => {
                let when = reset.map_or_else(String::new, |r| {
                    let now = epoch_s();
                    let mins = r.saturating_sub(now).div_ceil(60);
                    self.m(
                        "msg.updater_rate_limit_reset",
                        &[("minutes", &mins.to_string())],
                    )
                });
                self.fail("msg.updater_rate_limited", &[("reset", &when)])
            }
            Why::Http | Why::Other => self.fail(key, subs),
        }
    }

    /// Fetch the release list into `list`, reading further pages while no release with the tag prefix `prefix` is on the pages read
    /// and the last page was full (`updater.list_max_pages` at most). The pages are merged into one array in `list`.
    fn fetch_releases(&self, url: &str, list: &Path, prefix: &str) -> Result<(), Why> {
        self.fetch_why(url, list)?;
        let tags = |v: &serde_json::Value| -> bool {
            v.as_array().into_iter().flatten().any(|r| {
                r.get("tag_name").and_then(|t| t.as_str()).is_some_and(|t| {
                    t.starts_with(prefix)
                        && t.len() > prefix.len()
                        && t[prefix.len()..]
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
                })
            })
        };
        let read = |p: &Path| {
            fs::read_to_string(p)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        };
        let Some(mut all) = read(list) else {
            return Ok(());
        };
        let mut page = 1;
        // the length of the page read last: a short last page is the end of the list, however many pages came before it
        let mut last = all.as_array().map_or(0, |a| a.len() as u64);
        while page < self.c.max_pages
            && !self.c.page_param.is_empty()
            && !tags(&all)
            && last >= self.c.per_page
        {
            page += 1;
            let more = self.tmp.join(format!("releases-page-{page}.out"));
            let next = format!(
                "{url}{}",
                fill(&self.c.page_param, &[("page", &page.to_string())])
            );
            self.fetch_why(&next, &more)?;
            let Some(serde_json::Value::Array(rest)) = read(&more) else {
                break;
            };
            if rest.is_empty() {
                break;
            }
            last = rest.len() as u64;
            if let Some(a) = all.as_array_mut() {
                a.extend(rest);
            }
        }
        if page > 1 {
            let _ = fs::write(list, all.to_string());
        }
        Ok(())
    }

    fn have_downloader(&self) -> bool {
        let have = crate::install::on_path;
        self.c.curl_cmd.first().is_some_and(|p| have(p))
            || self.c.wget_cmd.first().is_some_and(|p| have(p))
    }

    /// The plugin root the daemon should load while the kit is live (the installed live plugin), else this plugin.
    fn kit_plugin_root(&self) -> PathBuf {
        let p = self.kit.join(&self.c.kit_bundle).join(&self.c.kit_plugin);
        if self.live && p.join("engine/defaults").is_dir() {
            p
        } else {
            self.proot.clone()
        }
    }

    fn engine_cmd(&self, verb: &str) -> Command {
        let mut cmd = child_command(&self.bin);
        cmd.arg(verb)
            .env(self.s.text("env.plugin_root"), self.kit_plugin_root())
            .env(
                self.s.text("env.dir"),
                std::env::var(self.s.text("env.dir"))
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| self.dir.clone()),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    /// The engine's own verbs: `stop` tells a running daemon to exit (no daemon is fine), `serve` starts the new one.
    fn restart_daemon(&self) {
        if self.o.no_restart {
            return self.say(&self.m("msg.updater_restart_skipped", &[]));
        }
        if self.o.auto {
            // the job runs under the daemon being replaced: finish the restart detached
            if let Ok(me) = std::env::current_exe() {
                let _ = child_command(me)
                    .arg("--plugin-root")
                    .arg(self.kit_plugin_root())
                    .arg(self.s.text("launcher.cli_update_verb"))
                    .arg(&self.c.arg_finish_restart)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn();
            }
            return self.say(&self.m("msg.updater_restart_scheduled", &[]));
        }
        let stop = self.tmp.join("stop.out");
        let (root, dirk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
        let edir = std::env::var(&dirk)
            .map(PathBuf::from)
            .unwrap_or_else(|_| self.dir.clone());
        let kpr = self.kit_plugin_root();
        let envs = [
            (root.as_str(), kpr.as_path()),
            (dirk.as_str(), edir.as_path()),
        ];
        let b = self.bin.display().to_string();
        if !matches!(
            self.run_in(
                &[b.clone(), self.c.engine_stop.clone()],
                &envs,
                Some(&stop),
                self.limit
            ),
            Ran::Done(0)
        ) {
            self.vsay(&self.m("msg.updater_stop_nothing", &[]));
        }
        std::thread::sleep(self.c.restart_pause);
        let mut child = self.start_daemon();
        for _ in 0..self.c.status_tries {
            if self.refused(&mut child) {
                return self.say(&self.m("msg.updater_restart_refused", &[]));
            }
            let st = self.tmp.join("status.out");
            if matches!(
                self.run_in(
                    &[b.clone(), self.c.engine_status.clone()],
                    &envs,
                    Some(&st),
                    self.limit
                ),
                Ran::Done(0)
            ) {
                return self.say(&self.m("msg.updater_restarted", &[("binary", &b)]));
            }
            std::thread::sleep(self.c.restart_pause);
        }
        let key = if self.refused(&mut child) {
            "msg.updater_restart_refused"
        } else {
            "msg.updater_restart_unconfirmed"
        };
        self.say(&self.m(key, &[]));
    }

    /// Start the new daemon. The service manager is asked first when its unit runs the engine this update installed (the way
    /// production starts the daemon: it is then the manager's child). A `serve` this process spawns is its child instead, and when an
    /// agent session ran the update, the engine's role gate judges that ancestry and refuses it (`roles.refuse_exit`). `None` when the
    /// manager accepted (nothing is spawned after that) or the spawn failed; else the spawned child.
    fn start_daemon(&self) -> Option<std::process::Child> {
        if let Some(argv) = self.unit_start_argv()
            && matches!(self.run_in(&argv, &[], None, self.limit), Ran::Done(0))
        {
            self.vsay(&self.m("msg.updater_unit_started", &[("command", &argv.join(" "))]));
            return None;
        }
        self.engine_cmd(&self.c.engine_serve)
            .args(&self.c.engine_serve_args)
            .process_group(0)
            .spawn()
            .ok()
    }

    /// The command that starts the engine's service unit now, when the unit is installed and runs `self.bin` (the binary at
    /// `units.engine_bin_rel` under the home directory) on this system's service manager (launchd on macOS, systemd elsewhere).
    /// `None` otherwise: the update then spawns the daemon itself.
    fn unit_start_argv(&self) -> Option<Vec<String>> {
        let home = PathBuf::from(env_nonempty(&self.s.text("env.home"))?);
        let unit_bin = home.join(self.s.text("units.engine_bin_rel"));
        let same = matches!((fs::canonicalize(&self.bin), fs::canonicalize(&unit_bin)), (Ok(a), Ok(b)) if a == b);
        if !same {
            return None;
        }
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() }.to_string();
        let label = self.s.text("units.label");
        let unit = format!(
            "{}{}",
            self.s.text("units.unit_name"),
            self.s.text("units.service_suffix")
        );
        let (file, key) = if cfg!(target_os = "macos") {
            (
                home.join(self.s.text("units.launchd_dir"))
                    .join(format!("{label}{}", self.s.text("units.plist_suffix"))),
                "units.kickstart_launchd",
            )
        } else {
            (
                home.join(self.s.text("units.systemd_dir")).join(&unit),
                "units.kickstart_systemd",
            )
        };
        let subs = [
            ("uid", uid.as_str()),
            ("label", label.as_str()),
            ("unit", unit.as_str()),
        ];
        let argv: Vec<String> = self.s.list(key).iter().map(|a| fill(a, &subs)).collect();
        (!label.is_empty() && file.is_file() && !argv.is_empty()).then_some(argv)
    }

    /// Whether the daemon this update spawned has exited with the role gate's refusal code (`roles.refuse_exit`): it was refused for
    /// the update's spawn context (an agent session ran it), not for a fault of the binary.
    fn refused(&self, child: &mut Option<std::process::Child>) -> bool {
        refusal_exit(
            child
                .as_mut()
                .and_then(|c| c.try_wait().ok().flatten())
                .and_then(|st| st.code()),
            self.s.num("roles.refuse_exit"),
        )
    }

    /// The detached tail of an automatic update: stop the old daemon, start the new one.
    fn finish_restart(&self) -> i32 {
        std::thread::sleep(self.c.restart_pause);
        let _ = self.engine_cmd(&self.c.engine_stop).status();
        std::thread::sleep(self.c.restart_pause);
        drop(self.start_daemon());
        0
    }

    fn lock_field(&self, key: &str) -> String {
        let lock = self.proot.join(&self.c.lock_file);
        let v: Option<serde_json::Value> = fs::read_to_string(lock)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        let Some(v) = v else { return String::new() };
        v.get(key)
            .or_else(|| v.get("assets").and_then(|a| a.get(key)))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    }

    /// The engine.autoUpdate setting: the environment first, then the settings file.
    fn auto_setting(&self, base: &Path) -> String {
        if let Some(v) = env_nonempty(&self.s.text("env.auto_update"))
            .filter(|v| v.chars().all(|c| c.is_ascii_alphanumeric()))
        {
            return v;
        }
        let Ok(t) = fs::read_to_string(base.join(self.s.text("install.settings_file"))) else {
            return String::new();
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else {
            return String::new();
        };
        let sec = v.get(&self.c.setting_section);
        self.c
            .setting_auto
            .iter()
            .find_map(|k| sec.and_then(|s| s.get(k)))
            .map(|x| match x {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    }
}

// ---- the plugin roots a swapped-in engine reads, their pins, and the load proof (T-360 items 1-3) --------------------------------

/// The `version` an `ah-engine.lock` names.
fn lock_version(lock: &Path) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(lock).ok()?).ok()?;
    v.get("version")?
        .as_str()
        .filter(|x| x.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_string)
}

impl U<'_> {
    fn home(&self) -> String {
        std::env::var(self.s.text("env.home")).unwrap_or_default()
    }

    fn fill_home(&self, p: &str) -> String {
        p.replace(&self.s.text("routine.home_token"), &self.home())
    }

    /// The plugin roots the engine's install routine keeps in step (its `resolve_roots`): `routine.env_roots` when set, else the
    /// live hook commands' roots, the primary root, the registry entries and `routine.default_roots`.
    fn routine_roots(&self, primary: &Path) -> Vec<PathBuf> {
        let s = self.s;
        if let Some(explicit) = env_nonempty(&s.text("routine.env_roots")) {
            return explicit
                .split(':')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect();
        }
        let home = self.home();
        let mut roots = Vec::new();
        if let Ok(re) = regex::Regex::new(&s.text("routine.live_hook_root_rx")) {
            let vars = s.list("routine.live_hook_home_vars");
            let vars: Vec<&str> = vars.iter().map(String::as_str).collect();
            let root_of = |w: &str| {
                re.captures(w)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_string())
            };
            let tilde = s.text("routine.live_hook_tilde");
            let marker = s.text("routine.live_hook_marker");
            let words = ah_installrec::Words {
                home_vars: &vars,
                tilde: &tilde,
                root_of: &root_of,
                marker: &marker,
            };
            let key = s.text("routine.live_hook_command_key");
            let depth = u8::try_from(s.num("routine.live_hook_depth")).unwrap_or(0);
            for f in s.list("routine.live_hook_files") {
                let Some(v) = fs::read_to_string(self.fill_home(&f))
                    .ok()
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                else {
                    continue;
                };
                let mut stack = vec![&v];
                while let Some(n) = stack.pop() {
                    match n {
                        serde_json::Value::Object(o) => {
                            for (k, c) in o {
                                match c.as_str() {
                                    Some(cmd) if *k == key => {
                                        let mut bad = Vec::new();
                                        ah_installrec::command_roots(
                                            cmd, &home, &words, depth, &mut roots, &mut bad,
                                        );
                                    }
                                    _ => stack.push(c),
                                }
                            }
                        }
                        serde_json::Value::Array(a) => stack.extend(a),
                        _ => {}
                    }
                }
            }
        }
        let primary = env_nonempty(&s.text("routine.env_primary_root"))
            .map_or_else(|| primary.to_path_buf(), PathBuf::from);
        roots.push(primary);
        if let Some(v) = fs::read_to_string(self.fill_home(&s.text("routine.installed_json")))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        {
            let reg = v.get("plugins").unwrap_or(&v);
            roots.extend(
                reg.get(s.text("routine.plugin_key"))
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.get("installPath").and_then(|p| p.as_str()))
                    .map(PathBuf::from),
            );
        }
        roots.extend(
            s.list("routine.default_roots")
                .iter()
                .map(|r| PathBuf::from(self.fill_home(r))),
        );
        roots
    }

    /// The root the install record names (it moves only on an owner's update, #1272).
    fn record_root(&self) -> Option<PathBuf> {
        let rec =
            fs::read_to_string(crate::install::record_dir(&self.dir).join(&self.c.record_file))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())?;
        rec.get(crate::builtin::INSTALL_RECORD_ROOT_FIELD)?
            .as_str()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    }

    /// The root the running daemon's defaults snapshot cache was written for.
    fn cache_root(&self) -> Option<PathBuf> {
        let name = self.s.text("updater.cache_file");
        if name.is_empty() {
            return None;
        }
        let head = fs::read_to_string(self.dir.join(name)).ok()?;
        let field = usize::try_from(self.s.num("updater.cache_root_field")).ok()?;
        head.lines()
            .next()?
            .split('\t')
            .nth(field)
            .filter(|p| p.starts_with('/'))
            .map(PathBuf::from)
    }

    /// Every plugin root the engine may read its defaults from after the swap, usable (holding a defaults index), each once.
    /// `newplug`: the tree a live-kit install puts into the live roots; it replaces them, so only roots outside them stay.
    fn defaults_roots(&self, newplug: Option<&Path>) -> Vec<PathBuf> {
        let kit_root = self.kit_plugin_root();
        let routine = self.routine_roots(&kit_root);
        let others = [
            Some(self.proot.clone()),
            self.record_root(),
            self.cache_root(),
        ];
        let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let mut all: Vec<PathBuf> = Vec::new();
        match newplug {
            Some(np) => {
                all.push(np.to_path_buf());
                let replaced: Vec<PathBuf> = routine
                    .iter()
                    .chain(std::iter::once(&kit_root))
                    .map(|p| canon(p))
                    .collect();
                all.extend(
                    others
                        .into_iter()
                        .flatten()
                        .filter(|p| !replaced.contains(&canon(p))),
                );
            }
            None => {
                all.push(kit_root);
                all.extend(others.into_iter().flatten());
                all.extend(routine);
            }
        }
        let mut seen = Vec::new();
        all.retain(|r| {
            let k = canon(r);
            let fresh = !seen.contains(&k);
            seen.push(k);
            fresh && crate::install::has_defaults_index(r)
        });
        all
    }

    /// The engine version `root` pins: its `ah-engine.lock`; else the lock a live install set aside beside it
    /// (`<bundle>/updater.lock_not_shipped`, the bundle's plugin tree ships without one); else, on a live kit, the live bundle's set-aside
    /// lock (the live roots are deployed from that tree and carry no lock). `None`: nothing readable.
    fn root_pin(&self, root: &Path) -> Option<String> {
        let aside = self.s.text("updater.lock_not_shipped");
        lock_version(&root.join(&self.c.lock_file))
            .or_else(|| {
                (!aside.is_empty())
                    .then(|| root.parent().and_then(|b| lock_version(&b.join(&aside))))
                    .flatten()
            })
            .or_else(|| {
                (self.live && !aside.is_empty())
                    .then(|| lock_version(&self.kit.join(&self.c.kit_bundle).join(&aside)))
                    .flatten()
            })
    }

    /// The lowest engine version the given roots pin (`Ok(None)`: no roots). A root whose `ah-engine.lock` is missing or unreadable
    /// is `Err(root)`: what it loads cannot be told, so the cap fails closed rather than dropping it.
    fn cap(&self, roots: &[PathBuf]) -> Result<Option<String>, PathBuf> {
        let floor = self.s.text("launcher.legacy_scheme_floor");
        let mut low: Option<String> = None;
        for r in roots {
            let Some(v) = self.root_pin(r) else {
                return Err(r.clone());
            };
            low = Some(match low {
                Some(a)
                    if crate::compat::component_cmp(&floor, &v, &a)
                        != Some(std::cmp::Ordering::Less) =>
                {
                    a
                }
                _ => v,
            });
        }
        Ok(low)
    }

    /// Run `engine`'s scoped install check against each root, in a scratch state directory: the candidate must load every root's
    /// defaults before anything is swapped (`version` answers without defaults, so the smoke test cannot tell). `Err((root, why))`.
    /// A root that predates the release-owned check (no install-check file, no release inventory) is never passed unchecked: the
    /// candidate runs this updater's own `install.doctor_args` against it, and when that does not pass, the root is accepted only
    /// when the candidate is no newer than the engine version the root pins (a root without a readable pin fails).
    fn prove(&self, engine: &Path, roots: &[PathBuf]) -> Result<(), (PathBuf, String)> {
        for (i, root) in roots.iter().enumerate() {
            let st = self.tmp.join(format!("proof-state-{i}"));
            let out = self.tmp.join(format!("proof-{i}.out"));
            let _ = fs::create_dir_all(&st);
            let passed = match crate::cfg::Settings::install_check_args(root) {
                Ok(None) => self.prove_pre_contract(engine, root, &st, &out),
                _ => crate::install::verify_install(self.s, engine, root, &st, &out),
            };
            if !passed {
                let text = fs::read_to_string(&out).unwrap_or_default();
                let why: String = text
                    .lines()
                    .rfind(|l| !l.trim().is_empty())
                    .unwrap_or_default()
                    .chars()
                    .take(self.c.excerpt_chars)
                    .collect();
                return Err((root.clone(), why));
            }
        }
        Ok(())
    }

    /// The load proof for a root without the release-owned install check (see `prove`). On a refusal `out` says why.
    fn prove_pre_contract(&self, engine: &Path, root: &Path, st: &Path, out: &Path) -> bool {
        let args = self.s.list("install.doctor_args");
        if !args.is_empty() {
            let mut argv = vec![engine.display().to_string()];
            argv.extend(args);
            let (rk, dk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
            if matches!(
                self.run_in(
                    &argv,
                    &[(rk.as_str(), root), (dk.as_str(), st)],
                    Some(out),
                    self.limit
                ),
                Ran::Done(0)
            ) {
                return true;
            }
        }
        let floor = self.s.text("launcher.legacy_scheme_floor");
        let pin = lock_version(&root.join(&self.c.lock_file));
        let version = self.engine_version(engine);
        let fits = pin.as_deref().is_some_and(|p| {
            !version.is_empty()
                && crate::compat::component_cmp(&floor, &version, p)
                    .is_some_and(|o| o != std::cmp::Ordering::Greater)
        });
        if !fits {
            let why = self.m(
                "msg.updater_proof_pre_contract",
                &[
                    ("version", &version),
                    ("pinned", pin.as_deref().unwrap_or_default()),
                ],
            );
            let prior = fs::read_to_string(out).unwrap_or_default();
            let _ = fs::write(out, format!("{prior}\n{why}\n"));
        }
        fits
    }

    /// `<engine> version` in a scratch state (empty when it does not answer one).
    fn engine_version(&self, engine: &Path) -> String {
        let out = self.tmp.join("candidate-version.out");
        let st = self.tmp.join("state");
        let (rk, dk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
        let argv = vec![engine.display().to_string(), self.c.engine_version.clone()];
        if !matches!(
            self.run_in(
                &argv,
                &[
                    (rk.as_str(), self.proot.as_path()),
                    (dk.as_str(), st.as_path())
                ],
                Some(&out),
                self.limit
            ),
            Ran::Done(0)
        ) {
            return String::new();
        }
        fs::read_to_string(&out)
            .ok()
            .and_then(|t| t.lines().next().map(|l| l.trim().to_string()))
            .filter(|v| v.starts_with(|ch: char| ch.is_ascii_digit()))
            .unwrap_or_default()
    }

    /// Does this engine binary list `feature` in `version --json`?
    fn has_feature(&self, engine: &Path, feature: &str) -> bool {
        if feature.is_empty() || !engine.is_file() {
            return false;
        }
        let out = self.tmp.join("features.out");
        let st = self.tmp.join("state");
        let (root, dirk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
        let envs = [
            (root.as_str(), self.proot.as_path()),
            (dirk.as_str(), st.as_path()),
        ];
        let mut argv = vec![engine.display().to_string()];
        argv.extend(self.c.engine_version_json.iter().cloned());
        matches!(
            self.run_in(&argv, &envs, Some(&out), self.limit),
            Ran::Done(0)
        ) && fs::read_to_string(&out)
            .ok()
            .and_then(|t| {
                serde_json::from_str::<serde_json::Value>(t.lines().next().unwrap_or_default()).ok()
            })
            .is_some_and(|v| {
                v["features"]
                    .as_array()
                    .is_some_and(|f| f.iter().any(|x| x.as_str() == Some(feature)))
            })
    }

    /// The update lock's holder token file (`routine.lock_token_file`), when the plugin names one.
    fn lock_token(&self) -> Option<PathBuf> {
        let name = self.s.text("routine.lock_token_file");
        (!name.is_empty()).then(|| self.lockdir.join(name))
    }

    /// Create the update lock, marked as this run's: `<pid> <nonce>`, which a routine handed the lock checks before it releases it.
    /// False: someone has it. The mark is in the lock from the start where the filesystem can do that (T-1231).
    fn make_lock(&self) -> bool {
        if let Some(t) = self.lock_token() {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let text = format!("{} {nonce}\n", std::process::id());
            let name = t.file_name().unwrap_or_default();
            match crate::integrity::create_owned_dir(&self.lockdir, name, &text, || ()) {
                Ok(()) => return true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return false,
                Err(_) => {}
            }
            let made = fs::create_dir(&self.lockdir).is_ok();
            if made {
                let _ = fs::write(t, text);
            }
            return made;
        }
        fs::create_dir(&self.lockdir).is_ok()
    }

    /// May a lock someone else holds be taken over? The routine's rule (routine.toml): a holder token (`<pid> <nonce>`) whose pid is
    /// gone frees it at once; a living holder's lock only after `routine.lock_live_holder_max_s` (a reused pid; missing key: never);
    /// no holder file (an older holder): after `updater.stale_lock_s`.
    /// The holder text it judged is returned with the answer, for [`Self::drop_stale_lock`].
    fn lock_is_stale(&self) -> (bool, Option<String>) {
        let age = fs::metadata(&self.lockdir)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .map(|a| a.as_secs());
        let seen = self.lock_holder();
        let holder = seen
            .as_deref()
            .and_then(|t| t.split_whitespace().next()?.parse::<u32>().ok());
        let stale = match holder {
            Some(pid) if !crate::integrity::alive(pid) => true,
            Some(_) => self
                .s
                .shipped("routine.lock_live_holder_max_s")
                .and_then(toml::Value::as_integer)
                .and_then(|v| u64::try_from(v).ok())
                .is_some_and(|max| age.is_some_and(|a| a > max)),
            None => age.is_some_and(|a| a > self.c.stale_lock_s),
        };
        (stale, seen)
    }

    /// Remove the scratch directories (`updater.tmp_prefix<pid>`) earlier runs left behind: one whose run is gone and that is older
    /// than `updater.scratch_sweep_s`. A run kept its scratch for a detached routine without the hand-off (which reads its stage
    /// there and outlives the run) or as the evidence of a failed undo; past that age neither needs it. Under the update lock only;
    /// missing key: nothing is swept.
    fn sweep_scratch(&self) {
        let Some(max) = self
            .s
            .shipped("updater.scratch_sweep_s")
            .and_then(toml::Value::as_integer)
            .and_then(|v| u64::try_from(v).ok())
        else {
            return;
        };
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(pid) = name
                .strip_prefix(self.c.tmp_prefix.as_str())
                .and_then(|p| p.parse::<u32>().ok())
            else {
                continue;
            };
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|a| a.as_secs() > max);
            if pid != std::process::id()
                && old
                && !crate::integrity::alive(pid)
                && e.path().is_dir()
            {
                let _ = fs::remove_dir_all(e.path()); // keep: a dead run's own scratch directory, past its age
            }
        }
    }

    /// The update lock's holder text, when it has one.
    fn lock_holder(&self) -> Option<String> {
        self.lock_token().and_then(|t| fs::read_to_string(t).ok())
    }

    /// Clear a lock judged stale while its holder text is still `seen` (the routine's `break_stale` rule): a holder that took the
    /// lock over or rewrote it on a hand-off since then keeps it.
    fn drop_stale_lock(&self, seen: &Option<String>) -> bool {
        &self.lock_holder() == seen && self.drop_lock()
    }

    /// Release (or clear a stale) update lock: its holder token, then the directory.
    fn drop_lock(&self) -> bool {
        if let Some(t) = self.lock_token() {
            let _ = fs::remove_file(t);
        }
        fs::remove_dir(&self.lockdir).is_ok()
    }

    /// The routine's caller-held lock flags, when `engine` takes them (`routine_handoff`) and the plugin names them.
    fn lock_held_args(&self, engine: &Path) -> Vec<String> {
        if !self.has_feature(engine, &self.s.text("updater.routine_handoff_feature")) {
            return Vec::new();
        }
        self.lock_held_flag()
    }

    /// The caller-held lock flags, for a routine already known to take them.
    fn lock_held_flag(&self) -> Vec<String> {
        let flag = self.s.text("routine.flag_lock_held");
        if flag.is_empty() || !self.have_lock {
            return Vec::new();
        }
        vec![flag, self.lockdir.display().to_string()]
    }

    /// Fetch the plugin directory of `refname` (a dev commit or a plugin release tag) from the repository into the scratch directory.
    fn fetch_plugin(&mut self, refname: &str, channel: &str) -> Result<PathBuf, i32> {
        let dir = self.dir.clone();
        let commit = refname.to_string();
        let channel = channel.to_string();
        let have = crate::install::on_path;
        if !self.c.git_init.first().is_some_and(|p| have(p)) {
            return Err(self.fail("msg.updater_no_git", &[("channel", &channel)]));
        }
        if !self.c.tar_unpack.first().is_some_and(|p| have(p)) {
            return Err(self.fail("msg.updater_no_tar", &[]));
        }
        let g = self.tmp.join("git");
        let srcdir = self.tmp.join("src");
        let _ = fs::create_dir_all(&g);
        let _ = fs::create_dir_all(&srcdir);
        let gs = g.display().to_string();
        if !matches!(
            self.run_in(
                &subst(&self.c.git_init, &[("dir", &gs)]),
                &[],
                None,
                self.limit
            ),
            Ran::Done(0)
        ) {
            return Err(self.fail(
                "msg.updater_git_init",
                &[("dir", &gs), ("state", &dir.display().to_string())],
            ));
        }
        let out = self.tmp.join("git.out");
        let prompt = self.s.text("updater.git_noprompt_env");
        let envs = [(prompt.as_str(), Path::new("0"))];
        if !matches!(
            self.run_in(
                &subst(
                    &self.c.git_fetch,
                    &[("dir", &gs), ("url", &self.c.git_url), ("commit", &commit)]
                ),
                &envs,
                Some(&out),
                Duration::from_secs(self.c.git_s)
            ),
            Ran::Done(0)
        ) {
            self.tail_to_stderr(&out, 3);
            return Err(self.fail(
                "msg.updater_git_fetch",
                &[
                    ("commit", &commit),
                    ("url", &self.c.git_url.clone()),
                    ("channel", &channel),
                ],
            ));
        }
        let tarf = self.tmp.join("plugin.tar");
        let (ts, ss) = (tarf.display().to_string(), srcdir.display().to_string());
        let ok = matches!(
            self.run_in(
                &subst(
                    &self.c.git_archive,
                    &[
                        ("dir", &gs),
                        ("out", &ts),
                        ("path", &self.c.plugin_dir_in_repo)
                    ]
                ),
                &[],
                None,
                self.limit
            ),
            Ran::Done(0)
        ) && matches!(
            self.run_in(
                &subst(&self.c.tar_unpack, &[("archive", &ts), ("dest", &ss)]),
                &[],
                None,
                self.limit
            ),
            Ran::Done(0)
        );
        if !ok {
            return Err(self.fail(
                "msg.updater_git_archive",
                &[
                    ("path", &self.c.plugin_dir_in_repo.clone()),
                    ("commit", &commit),
                    ("channel", &channel),
                ],
            ));
        }
        let np = srcdir.join(&self.c.plugin_dir_in_repo);
        if !np.join("engine/defaults/index.toml").is_file() {
            return Err(self.fail(
                "msg.updater_plugin_incomplete",
                &[("commit", &commit), ("channel", &channel)],
            ));
        }
        self.say(&self.m(
            "msg.updater_plugin_fetched",
            &[
                ("commit", &commit),
                ("path", &self.c.plugin_dir_in_repo.clone()),
            ],
        ));
        Ok(np)
    }
}

/// `ah-hook update ...`. Exit 0 done / current / nothing to do, 1 failed, 2 usage, 3 --yes needed.
pub fn run(
    s: &Settings,
    state: &Path,
    base: &Path,
    plugin_root: Option<&Path>,
    args: &[String],
) -> i32 {
    crate::limits::restore_cpu_limit(); // a maintenance verb, not a hook call
    let (c, missing) = Uc::load(s);
    let test = env_nonempty(&s.text("launcher.test_flag_env")).is_some_and(|v| v == "1");
    let o = match parse(&c, args) {
        Ok(o) => o,
        Err(bad) => {
            let u = s.msg(
                "msg.updater_usage_hint",
                &[("stable", &c.ch_stable), ("dev", &c.ch_dev)],
            );
            let w = s.msg("msg.updater_unknown_arg", &[("arg", &bad)]);
            crate::util::say(&s.msg("msg.updater_usage_frame", &[("what", &w), ("usage", &u)]));
            return 2;
        }
    };
    if o.help {
        let _ = writeln!(std::io::stdout(), "{}", s.text("msg.updater_help"));
        return 0;
    }
    if let Some(key) = first_needed(s, &missing, &o) {
        crate::util::say(&s.msg("msg.launcher_update_no_settings", &[("key", &key)]));
        return 1;
    }
    let knob = |k: &str| -> Option<String> {
        if test {
            env_nonempty(&s.text(&format!("launcher.knob_{k}")))
        } else {
            None
        }
    };
    let mut c = c;
    if let Some(v) = knob("update_api_base") {
        c.api_base = v;
    }
    if let Some(v) = knob("update_download_base") {
        c.download_base = v;
    }
    if let Some(v) = knob("update_git_url") {
        c.git_url = v;
    }
    let kit = env_nonempty(&s.text("env.live_kit"))
        .map(PathBuf::from)
        .unwrap_or_else(|| base.join(&c.kit_dir));
    let proot = plugin_root.map(Path::to_path_buf).unwrap_or_default();
    let limit = Duration::from_secs(c.run_s);
    let mut u = U {
        s,
        test,
        dir: state.to_path_buf(),
        bin: state.join("bin").join(&c.member_engine),
        hook_bin: state.join("bin").join(&c.member_hook),
        log: state.join(&c.log_file),
        tmp: PathBuf::new(),
        lockdir: state.join(&c.lock_dir),
        have_lock: false,
        proot,
        live: false,
        kit,
        integ: Integ::new(s, state),
        itok: format!("{} {}", std::process::id(), epoch_s()),
        ilocked: false,
        smoke_version: String::new(),
        keep_scratch: false,
        boot_lock: None,
        limit,
        phase: "target",
        target: String::new(),
        roots: Vec::new(),
        fcfg: crate::upfail::FailCfg::load(s),
        proved: false,
        heal_pin: None,
        heal_bypass: None,
        c,
        o,
    };
    if u.o.finish_restart {
        return u.finish_restart();
    }
    if state.as_os_str().is_empty() {
        crate::util::say(&u.m("msg.updater_no_home", &[]));
        return 1;
    }
    if fs::create_dir_all(state.join("bin")).is_err() {
        crate::util::say(&u.m(
            "msg.updater_cannot_create_bin",
            &[("path", &state.join("bin").display().to_string())],
        ));
        return 1;
    }
    u.main(base)
}

impl U<'_> {
    fn main(&mut self, base: &Path) -> i32 {
        // an automatic run never forces: the scheduler must not reinstall or lift the install routine's refusals on its own
        if self.o.auto && self.o.force {
            return self.usage_err("msg.updater_usage_auto_force", &[]);
        }
        // the heal is an automatic form: it honours the setting and the failure backoff, never the daily limit
        if self.o.heal {
            self.o.auto = true;
        }
        // ---- auto mode: setting + daily limit
        if self.o.auto {
            let setting = self.auto_setting(base);
            if setting == self.c.ch_stable || setting == self.c.ch_dev {
                self.o.channel = Some(setting);
            } else if self.c.words_on.contains(&setting.to_lowercase()) {
                self.o.channel = Some(self.c.default_channel.clone());
            } else {
                // a real automatic run stays silent (the session start runs it); a dry run says what it decided
                if self.o.dry {
                    let shown = if setting.is_empty() {
                        "unset".to_string()
                    } else {
                        setting.clone()
                    };
                    self.say(&self.m("msg.updater_dry_auto_off", &[("setting", &shown)]));
                }
                return 0;
            }
            let now = epoch_s();
            // a failed automatic update waits out its backoff (update_failure.*); an owner's run ignores it
            // the heal waits only for a record it speaks for (an unrelated failed update must not leave a broken engine unhealed for
            // its whole backoff), and skips even that once when the last undo failed: a broken engine is exactly what it is for
            let rec = self.fcfg.as_ref().and_then(|fc| fc.read(&self.dir));
            let waits = match rec.as_ref() {
                Some(r) if self.o.heal => {
                    self.heal_bypass = self.heal_may_skip(r);
                    self.heal_owns(r) && self.heal_bypass.is_none()
                }
                _ => true,
            };
            if let Some(next) = self
                .fcfg
                .as_ref()
                .filter(|_| waits)
                .and_then(|fc| fc.wait_until(&self.dir, now))
            {
                if self.o.dry {
                    self.say(&self.m(
                        "msg.updater_dry_auto_backoff",
                        &[("seconds", &next.saturating_sub(now).to_string())],
                    ));
                }
                return 0;
            }
            let last: u64 = fs::read_to_string(self.dir.join(&self.c.checked_file))
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0);
            if self.o.heal {
                // the heal runs when the engine is down, whenever that is
            } else if now > 0 && now.saturating_sub(last) < self.c.auto_interval_s {
                if !self.o.dry {
                    return 0;
                }
                // a dry run checks anyway (it changes nothing, and it must show the decision), and leaves the timestamp alone
                let age = now.saturating_sub(last).to_string();
                self.say(&self.m(
                    "msg.updater_dry_auto_interval",
                    &[
                        ("age", &age),
                        ("limit", &self.c.auto_interval_s.to_string()),
                    ],
                ));
            } else if !self.o.dry {
                let _ = fs::write(self.dir.join(&self.c.checked_file), format!("{now}\n"));
            }
            self.o.yes = true;
        }
        // ---- argument sanity
        let n = usize::from(self.o.from.is_some())
            + usize::from(self.o.channel.is_some())
            + usize::from(self.o.rollback);
        if n == 0 && !self.o.check_release {
            return self.usage_err("msg.updater_usage_nothing", &[]);
        }
        if n > 1 {
            return self.usage_err("msg.updater_usage_several", &[]);
        }
        if let Some(ch) = &self.o.channel
            && *ch != self.c.ch_stable
            && *ch != self.c.ch_dev
        {
            let ch = ch.clone();
            return self.usage_err(
                "msg.updater_usage_channel",
                &[
                    ("channel", &ch),
                    ("stable", &self.c.ch_stable.clone()),
                    ("dev", &self.c.ch_dev.clone()),
                ],
            );
        }
        if let Some(sh) = &self.o.sha
            && !is_sha(sh)
        {
            return self.usage_err("msg.updater_usage_sha", &[]);
        }
        if let Some(f) = &self.o.from
            && !f.is_file()
        {
            let f = f.display().to_string();
            return self.usage_err("msg.updater_usage_nofile", &[("path", &f)]);
        }
        // ---- one update at a time; a lock is stale by the routine's holder rule (lock_is_stale)
        if !self.make_lock() {
            let (old, seen) = self.lock_is_stale();
            if !(old && self.drop_stale_lock(&seen) && self.make_lock()) {
                let l = self.lockdir.display().to_string();
                return self.fail("msg.updater_another_running", &[("lock", &l)]);
            }
        }
        self.have_lock = true;
        self.sweep_scratch();
        self.tmp = self
            .dir
            .join(format!("{}{}", self.c.tmp_prefix, std::process::id()));
        let _ = fs::remove_dir_all(&self.tmp);
        if fs::create_dir_all(&self.tmp).is_err() {
            let (t, d) = (
                self.tmp.display().to_string(),
                self.dir.display().to_string(),
            );
            return self.fail("msg.updater_cannot_create_tmp", &[("tmp", &t), ("dir", &d)]);
        }
        // ---- environment
        self.live = self.kit.join(&self.c.kit_state).is_file()
            && self.kit.join(&self.c.kit_script).is_file();
        if self.o.check_release {
            return self.check_release();
        }
        if self.o.heal {
            return self.heal(base);
        }
        if self.o.rollback {
            return self.rollback();
        }
        let status = self.update();
        if status == 0 && !self.o.dry && self.o.extract_to.is_none() {
            crate::install::link_installed(self.s, &self.dir, &[&self.bin, &self.hook_bin]);
        }
        status
    }

    /// T-360 item 8: the session start found the engine missing, down or unable to load its defaults. An engine that proves every
    /// root stays; else the kept previous engine comes back when it proves them; else the newest stable release the roots allow goes in.
    fn heal(&mut self, _base: &Path) -> i32 {
        self.phase = "heal";
        // the session start may have started `install --auto` too: whichever takes the installer's lock first acts, the other skips
        if !self.take_boot_lock() {
            return 0;
        }
        // this heal acts on a failed-undo record: the same record never lets a later heal skip its backoff again
        if let (Some(first), Some(file)) = (self.heal_bypass, self.heal_bypass_file())
            && !self.o.dry
        {
            let _ = fs::write(file, format!("{first}\n"));
        }
        self.roots = self.defaults_roots(None);
        let roots = self.roots.clone();
        let bin = self.bin.clone();
        if bin.is_file() && self.prove(&bin, &roots).is_ok() {
            self.clear_failure();
            return 0;
        }
        let prev = self.prev_of(&bin);
        if !self.live && prev.is_file() && self.prove(&prev, &roots).is_ok() {
            self.phase = "rollback";
            let status = self.rollback();
            if status == 0 {
                self.clear_failure();
            }
            return status;
        }
        // a dev-channel install is never moved to stable: with nothing kept that loads the settings, it says so and waits
        if self.o.channel.as_deref() == Some(self.c.ch_dev.as_str()) {
            let ch = self.c.ch_dev.clone();
            return self.fail("msg.updater_heal_dev_none", &[("channel", &ch)]);
        }
        // the release goes in even below the running version (what runs is broken), but only down to the plugin roots' pin and
        // only through the routine's narrow downgrade permission: its dirty and mismatch refusals stay (never --force)
        self.o.channel = Some(self.c.ch_stable.clone());
        self.update()
    }

    /// Take the installer's lock (`install.dir_lock`, stale after `install.stale_lock_s`, as the installer itself treats it).
    /// False: an installer holds it. A plugin that names no such lock: true (nothing to sequence with).
    fn take_boot_lock(&mut self) -> bool {
        let name = self.s.text("install.dir_lock");
        if name.is_empty() {
            return true;
        }
        let dir = self.dir.join(name);
        if fs::create_dir(&dir).is_err() {
            let stale = fs::metadata(&dir)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|a| a.as_secs() > self.s.num("install.stale_lock_s"));
            if !(stale && fs::remove_dir(&dir).is_ok() && fs::create_dir(&dir).is_ok()) {
                return false;
            }
        }
        self.boot_lock = Some(dir);
        true
    }

    fn live_select(&self) -> String {
        self.o
            .live_select
            .clone()
            .unwrap_or_else(|| self.s.text("updater.live_select_default"))
    }

    /// The argv of a live-kit routine command (`key`): its placeholders filled, and `{auto}` the `--auto` flag of an automatic run (a
    /// scheduled or session-start update) or nothing for an owner's run, whose empty element is dropped. The routine never moves the
    /// install record's plugin root for an `--auto` run (#1272), so the live-kit path must pass it exactly as the routine path does.
    fn live_argv(&self, key: &str, subs: &[(&str, &str)]) -> Vec<String> {
        let auto = if self.o.auto {
            self.c.flag_auto.as_str()
        } else {
            ""
        };
        let mut all = subs.to_vec();
        all.push(("auto", auto));
        subst(&self.s.list(key), &all)
            .into_iter()
            .filter(|a| !a.is_empty())
            .collect()
    }

    fn install_live_roots(
        &self,
        engine: &Path,
        bundle: &Path,
        runtime_root: &Path,
        out: &Path,
        restoring: bool,
    ) -> Result<PathBuf, PathBuf> {
        let deploy = loop {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let path = self
                .dir
                .join(self.s.text("routine.deploys_dir"))
                .join(format!(
                    "{}{}-{}",
                    self.s.text("updater.live_deploy_prefix"),
                    nonce,
                    std::process::id()
                ));
            if fs::symlink_metadata(&path).is_err() {
                break path;
            }
        };
        if let Some(parent) = deploy.parent()
            && fs::create_dir_all(parent).is_err()
        {
            return Err(deploy);
        }
        let tree = bundle.join(&self.c.kit_plugin);
        let mut argv = self.live_argv(
            if restoring {
                "updater.live_restore_cmd"
            } else {
                "updater.live_install_cmd"
            },
            &[
                ("engine", &engine.display().to_string()),
                ("stage", &bundle.display().to_string()),
                ("tree", &tree.display().to_string()),
                ("deploy", &deploy.display().to_string()),
            ],
        );
        // this run holds the update lock: a routine that takes the update lock itself is told so
        argv.extend(self.lock_held_args(engine));
        let root_env = self.s.text("env.plugin_root");
        let state_env = self.s.text("env.dir");
        let primary_env = self.s.text("routine.env_primary_root");
        let stderr = out.with_extension("stderr");
        let result = run_limited_split(
            &argv,
            &[
                (root_env.as_str(), runtime_root),
                (primary_env.as_str(), tree.as_path()),
                (state_env.as_str(), self.dir.as_path()),
            ],
            (out, &stderr),
            Duration::from_secs(self.c.live_s),
            self.c.kill_grace,
            self.c.poll,
        );
        self.tail_to_stderr(&stderr, self.c.excerpt_chars);
        if !matches!(result, Ran::Done(0)) {
            return Err(deploy);
        }
        let reported = fs::read_to_string(out)
            .ok()
            .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
            .and_then(|report| {
                report
                    .get("installed")?
                    .get("deploy")?
                    .as_str()
                    .map(PathBuf::from)
            });
        let expected = fs::canonicalize(&deploy).ok();
        let actual = reported
            .as_ref()
            .and_then(|path| fs::canonicalize(path).ok());
        if expected.is_some() && actual == expected {
            Ok(deploy)
        } else {
            Err(deploy)
        }
    }

    fn rollback_live_roots(
        &self,
        engine: &Path,
        runtime_root: &Path,
        deploy: &Path,
        out: &Path,
    ) -> bool {
        // T-360 item 4: no deploy directory or journal means the transaction never deployed anything: nothing to undo
        if deploy.as_os_str().is_empty() || fs::symlink_metadata(deploy).is_err() {
            return true;
        }
        let mut argv = self.live_argv(
            "updater.live_rollback_cmd",
            &[
                ("engine", &engine.display().to_string()),
                ("deploy", &deploy.display().to_string()),
            ],
        );
        argv.extend(self.lock_held_args(engine));
        let root_env = self.s.text("env.plugin_root");
        let state_env = self.s.text("env.dir");
        let tree = self.kit_plugin_root();
        let primary_env = self.s.text("routine.env_primary_root");
        matches!(
            self.run_in(
                &argv,
                &[
                    (root_env.as_str(), runtime_root),
                    (primary_env.as_str(), tree.as_path()),
                    (state_env.as_str(), self.dir.as_path())
                ],
                Some(out),
                Duration::from_secs(self.c.live_s)
            ),
            Ran::Done(0)
        )
    }

    fn preserve_owner_paths(
        &self,
        installed: &Path,
        candidate: &Path,
        displaced: &Path,
    ) -> std::io::Result<()> {
        let manifest = fs::read_to_string(installed.join(self.s.text("updater.defaults_manifest")))
            .unwrap_or_default();
        for rel in self.s.list("updater.owner_paths") {
            self.preserve_owner_entry(installed, candidate, displaced, Path::new(&rel), &manifest)?;
        }
        let retired = self.dir.join(self.s.text("routine.retired_dir")).join(fill(
            &self.s.text("routine.retired_name"),
            &[
                ("ts", &epoch_s().to_string()),
                ("label", &self.s.text("updater.retired_label")),
            ],
        ));
        self.preserve_unowned(installed, candidate, displaced, &retired, Path::new(""))
    }

    fn preserve_unowned(
        &self,
        installed: &Path,
        candidate: &Path,
        displaced: &Path,
        retired: &Path,
        rel: &Path,
    ) -> std::io::Result<()> {
        if !safe_parents(installed, rel) || !safe_parents(candidate, rel) {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        if self
            .s
            .list("updater.owner_paths")
            .iter()
            .any(|p| rel.starts_with(p))
        {
            return Ok(());
        }
        let old = installed.join(rel);
        let meta = fs::symlink_metadata(&old)?;
        let excluded = self
            .s
            .list("routine.tree_skip_substrings")
            .iter()
            .any(|s| rel.to_string_lossy().contains(s))
            || self
                .s
                .list("routine.sweep_keep")
                .iter()
                .any(|p| rel.starts_with(p))
            || rel.components().any(|c| {
                self.s
                    .list("routine.tree_skip_dirs")
                    .iter()
                    .any(|p| c.as_os_str() == p.as_str())
            });
        let owned = !excluded
            && self
                .s
                .list("routine.release_owned_trees")
                .iter()
                .any(|p| rel.starts_with(p));
        let new = candidate.join(rel);
        let destination_meta = match fs::symlink_metadata(&new) {
            Ok(meta) => Some(meta),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if owned
            && (destination_meta.is_none()
                || destination_meta
                    .as_ref()
                    .is_some_and(|entry| meta.is_dir() != entry.is_dir()))
        {
            let retired = retired.join(rel);
            // The old tree remains available for rollback until activation succeeds.
            // A unique retired copy also survives later bundle retention cleanup.
            let mut destination = retired.clone();
            let mut suffix = 1;
            while fs::symlink_metadata(&destination).is_ok() {
                destination = retired.with_file_name(format!(
                    "{}.{}",
                    retired.file_name().unwrap_or_default().to_string_lossy(),
                    suffix
                ));
                suffix += 1;
            }
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            return copy_tree(&old, &destination);
        }
        if !owned && (!meta.is_dir() || fs::symlink_metadata(&new).is_err()) {
            return self.preserve_owner_entry(installed, candidate, displaced, rel, "");
        }
        if meta.is_dir() && fs::symlink_metadata(&new).is_ok_and(|m| m.is_dir()) {
            for entry in fs::read_dir(old)? {
                self.preserve_unowned(
                    installed,
                    candidate,
                    displaced,
                    retired,
                    &rel.join(entry?.file_name()),
                )?;
            }
        }
        Ok(())
    }

    fn preserve_owner_entry(
        &self,
        installed: &Path,
        candidate: &Path,
        displaced: &Path,
        rel: &Path,
        manifest: &str,
    ) -> std::io::Result<()> {
        if !safe_parents(installed, rel) || !safe_parents(candidate, rel) {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        let old = installed.join(rel);
        let source = match fs::symlink_metadata(&old) {
            Ok(source) => source,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let new = candidate.join(rel);
        if source.is_file()
            && let Ok(relative) = rel.strip_prefix(self.s.text("updater.defaults_path"))
        {
            let expected = sums_entry(manifest, &relative.to_string_lossy()).or_else(|| {
                if !manifest.is_empty() {
                    return None;
                }
                let twin = installed
                    .join(self.s.text("updater.pristine_path"))
                    .join(relative);
                fs::symlink_metadata(&twin)
                    .ok()
                    .filter(|m| m.is_file())
                    .and_then(|_| sha256_file(&twin))
            });
            if expected.is_some() && expected == sha256_file(&old) {
                return Ok(());
            }
        }
        let destination = fs::symlink_metadata(&new).ok();
        if source.is_dir() && destination.as_ref().is_none_or(|m| m.is_dir()) {
            fs::create_dir_all(&new)?;
            for entry in fs::read_dir(&old)? {
                self.preserve_owner_entry(
                    installed,
                    candidate,
                    displaced,
                    &rel.join(entry?.file_name()),
                    manifest,
                )?;
            }
            return Ok(());
        }
        if destination.is_some() {
            let saved = displaced.join(rel);
            if let Some(parent) = saved.parent() {
                fs::create_dir_all(parent)?
            }
            fs::rename(&new, saved)?;
        }
        if let Some(parent) = new.parent() {
            fs::create_dir_all(parent)?
        }
        copy_tree(&old, &new)
    }

    fn verify_live_tree(&self, expected: &std::collections::BTreeMap<PathBuf, TreeEntry>) -> bool {
        let installed = self.kit.join(&self.c.kit_bundle).join(&self.c.kit_plugin);
        let Ok(actual) = tree_inventory(&installed, &installed) else {
            return false;
        };
        for extra in actual.keys().filter(|path| !expected.contains_key(*path)) {
            self.say(&self.m(
                "msg.updater_extra_installed",
                &[("path", &extra.display().to_string())],
            ));
        }
        for (path, wanted) in expected {
            if actual.get(path) != Some(wanted) {
                self.say(&self.m(
                    "msg.updater_changed_installed",
                    &[("path", &path.display().to_string())],
                ));
            }
        }
        actual == *expected
    }

    fn save_live_binaries(&self) -> bool {
        [&self.bin, &self.hook_bin].into_iter().all(|bin| {
            !bin.exists()
                || fs::copy(
                    bin,
                    self.tmp
                        .join(self.prev_of(bin).file_name().unwrap_or_default()),
                )
                .is_ok()
        })
    }

    fn restore_live_binaries(&self, engine_existed: bool, hook_existed: bool) -> bool {
        let mut restored = true;
        for (bin, existed) in [(&self.bin, engine_existed), (&self.hook_bin, hook_existed)] {
            let backup = self
                .tmp
                .join(self.prev_of(bin).file_name().unwrap_or_default());
            let failed = self.tmp.join(bin.file_name().unwrap_or_default());
            restored = restore_saved_binary(bin, existed, &backup, &failed).is_ok() && restored;
        }
        restored
    }

    /// Run the kit's go-live script.
    fn go_live(&self, out: &Path) -> bool {
        let script = self.kit.join(&self.c.kit_script).display().to_string();
        let argv = vec![self.c.kit_shell.clone(), script, self.live_select()];
        let root_env = self.s.text("env.plugin_root");
        let root = self.kit_plugin_root();
        matches!(
            self.run_in(
                &argv,
                &[(root_env.as_str(), root.as_path())],
                Some(out),
                Duration::from_secs(self.c.live_s)
            ),
            Ran::Done(0)
        )
    }

    fn tail_to_stderr(&self, p: &Path, n: usize) {
        if let Ok(t) = fs::read_to_string(p) {
            let lines: Vec<&str> = t.lines().collect();
            for l in &lines[lines.len().saturating_sub(n)..] {
                crate::util::say(l);
            }
        }
    }

    fn rollback(&mut self) -> i32 {
        let bin = self.bin.clone();
        let (kit, log) = (
            self.kit.display().to_string(),
            self.log.display().to_string(),
        );
        if self.live {
            let pre = format!(
                "{}{}",
                self.c.kit_bundle,
                self.s.text("updater.kit_pre_update")
            );
            let mut prevs: Vec<PathBuf> = fs::read_dir(&self.kit)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.file_name()
                                .is_some_and(|n| n.to_string_lossy().starts_with(&pre))
                        })
                        .collect()
                })
                .unwrap_or_default();
            prevs.sort();
            let Some(prev) = prevs
                .pop()
                .filter(|p| p.join(&self.c.member_engine).exists())
            else {
                return self.fail("msg.updater_rb_live_none", &[("kit", &kit)]);
            };
            let pe = prev.join(&self.c.member_engine);
            if !self.smoke(&pe, "") {
                return self.fail(
                    "msg.updater_rb_live_prev_broken",
                    &[("path", &pe.display().to_string())],
                );
            }
            if self.o.dry {
                return {
                    self.say(&self.m(
                        "msg.updater_dry_rb_live",
                        &[
                            ("prev", &prev.display().to_string()),
                            ("version", &self.smoke_version.clone()),
                        ],
                    ));
                    0
                };
            }
            let ts = format!("{}-{}", stamp_dash(epoch_s()), std::process::id());
            let engine_existed = bin.exists();
            let hook_existed = self.hook_bin.exists();
            if !self.install_lock() {
                return 1;
            }
            if !self.keep_prev(&bin)
                || !self.keep_prev(&self.hook_bin)
                || !self.save_live_binaries()
            {
                return self.fail(
                    "msg.updater_cannot_keep_prev",
                    &[
                        ("bin", &bin.display().to_string()),
                        ("bindir", &self.dir.display().to_string()),
                    ],
                );
            }
            let bundle = self.kit.join(&self.c.kit_bundle);
            if self
                .preserve_owner_paths(
                    &bundle.join(&self.c.kit_plugin),
                    &prev.join(&self.c.kit_plugin),
                    &self.tmp.join(self.s.text("updater.owner_displaced_dir")),
                )
                .is_err()
            {
                return self.fail(
                    "msg.updater_live_cannot_copy_cur_plugin",
                    &[("stage", &prev.display().to_string())],
                );
            }
            let candidate = prev.join(&self.c.kit_plugin);
            let Ok(expected_files) = tree_inventory(&candidate, &candidate) else {
                return self.fail(
                    "msg.updater_live_cannot_copy_plugin",
                    &[("stage", &prev.display().to_string())],
                );
            };
            // Read the departing release directly. Built-in settings cannot prove an
            // older operator supports primary-root exclusion and explicit journals.
            let operator_root = bundle.join(&self.c.kit_plugin);
            let operator_contract = fs::read_to_string(
                operator_root
                    .join(self.s.text("updater.defaults_path"))
                    .join(crate::builtin::CFG_ROUTINE_FILE),
            )
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|release| {
                release
                    .get("routine")?
                    .get("env_primary_root")?
                    .get("value")?
                    .as_str()
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            });
            let runner = self
                .tmp
                .join(self.prev_of(&bin).file_name().unwrap_or_default());
            let operator_out = self.tmp.join("operator-version.out");
            let root_env = self.s.text("env.plugin_root");
            let state_env = self.s.text("env.dir");
            let probe_state = self.tmp.join("operator-state");
            let native_enabled = operator_contract.is_some()
                && matches!(
                    self.run_in(
                        &[runner.display().to_string(), self.c.engine_version.clone()],
                        &[
                            (root_env.as_str(), operator_root.as_path()),
                            (state_env.as_str(), probe_state.as_path())
                        ],
                        Some(&operator_out),
                        self.limit,
                    ),
                    Ran::Done(0)
                )
                && fs::read_to_string(&operator_out)
                    .is_ok_and(|output| output.starts_with(|ch: char| ch.is_ascii_digit()));
            if !native_enabled {
                self.say(&self.s.text("updater.rollback_native_skipped"));
            }
            let aside = self.kit.join(format!(
                "{}{}{ts}",
                self.c.kit_bundle,
                self.s.text("updater.kit_pre_rollback")
            ));
            if fs::rename(&bundle, &aside).is_err() {
                return self.fail(
                    "msg.updater_rb_live_cannot_aside",
                    &[("bundle", &bundle.display().to_string()), ("kit", &kit)],
                );
            }
            if fs::rename(&prev, &bundle).is_err() {
                if fs::rename(&aside, &bundle).is_err() {
                    return self.fail("msg.updater_restore_failed", &[]);
                }
                return self.fail(
                    "msg.updater_rb_live_cannot_restore",
                    &[
                        ("prev", &prev.display().to_string()),
                        ("bundle", &bundle.display().to_string()),
                        ("kit", &kit),
                    ],
                );
            }
            let out = self.tmp.join("golive.out");
            let routine_out = self.tmp.join("transaction.out");
            let runtime_root = if native_enabled {
                aside.join(&self.c.kit_plugin)
            } else {
                bundle.join(&self.c.kit_plugin)
            };
            let deploy = if native_enabled {
                self.install_live_roots(&runner, &bundle, &runtime_root, &routine_out, true)
            } else {
                Ok(PathBuf::new())
            };
            if deploy.is_err() {
                self.tail_to_stderr(&routine_out, self.c.excerpt_chars);
            }
            let applied = deploy.is_ok() && self.go_live(&out);

            let doctor_out = self.tmp.join("doctor.out");
            if !applied
                || !self.verify_live_tree(&expected_files)
                || !verify_install(
                    self.s,
                    &bin,
                    &self.kit_plugin_root(),
                    &self.dir,
                    &doctor_out,
                )
            {
                self.tail_to_stderr(&out, self.c.excerpt_chars);
                self.tail_to_stderr(&doctor_out, self.c.excerpt_chars);
                let rollback_out = self.tmp.join("undo.out");
                let mut roots_restored = !native_enabled
                    || self.rollback_live_roots(
                        &runner,
                        &runtime_root,
                        deploy.as_ref().unwrap_or_else(|journal| journal),
                        &rollback_out,
                    );
                if !roots_restored {
                    self.tail_to_stderr(&rollback_out, self.c.excerpt_chars);
                }
                let failed = self.kit.join(format!(
                    "{}{}{ts}",
                    self.c.kit_bundle,
                    self.s.text("updater.kit_failed")
                ));
                let tree_restored = fs::rename(&bundle, &failed)
                    .and_then(|()| fs::rename(&aside, &bundle))
                    .is_ok();
                if !native_enabled && tree_restored {
                    roots_restored = self.go_live(&rollback_out);
                }
                if !self.restore_live_binaries(engine_existed, hook_existed)
                    || !tree_restored
                    || !roots_restored
                {
                    return self.fail("msg.updater_restore_failed", &[]);
                }
                return self.fail(
                    "msg.updater_rb_live_golive",
                    &[
                        ("bundle", &bundle.display().to_string()),
                        ("failed", &failed.display().to_string()),
                        ("log", &log),
                        ("kit", &kit),
                        ("select", &self.live_select()),
                    ],
                );
            }
            self.record();
            self.install_unlock();
            self.say(&self.m(
                "msg.updater_rolled_back_live",
                &[
                    ("version", &self.smoke_version.clone()),
                    ("aside", &aside.display().to_string()),
                ],
            ));
            return 0;
        }
        let prev = self.prev_of(&bin);
        if !prev.exists() {
            return self.fail(
                "msg.updater_rb_none",
                &[("prev", &prev.display().to_string())],
            );
        }
        if !self.smoke(&prev, "") {
            return self.fail(
                "msg.updater_rb_prev_broken",
                &[("prev", &prev.display().to_string())],
            );
        }
        if self.o.dry {
            self.say(&self.m(
                "msg.updater_dry_rb",
                &[
                    ("prev", &prev.display().to_string()),
                    ("version", &self.smoke_version.clone()),
                ],
            ));
            return 0;
        }
        if !self.install_lock() {
            return 1;
        }
        let swap = bin.with_extension(format!("swap.{}", std::process::id()));
        if bin.is_file() && fs::copy(&bin, &swap).is_err() {
            return self.fail(
                "msg.updater_rb_cannot_copy",
                &[
                    ("bin", &bin.display().to_string()),
                    ("bindir", &self.dir.join("bin").display().to_string()),
                ],
            );
        }
        if fs::rename(&prev, &bin).is_err() {
            return self.fail(
                "msg.updater_rb_cannot_move",
                &[
                    ("prev", &prev.display().to_string()),
                    ("bin", &bin.display().to_string()),
                    ("bindir", &self.dir.join("bin").display().to_string()),
                ],
            );
        }
        if swap.is_file() {
            let _ = fs::rename(&swap, &prev);
        }
        self.rollback_hook();
        self.record();
        self.install_unlock();
        self.say(&self.m(
            "msg.updater_rolled_back",
            &[
                ("bin", &bin.display().to_string()),
                ("version", &self.smoke_version.clone()),
            ],
        ));
        self.restart_daemon();
        0
    }

    fn prev_of(&self, p: &Path) -> PathBuf {
        let mut o = p.as_os_str().to_os_string();
        o.push(&self.c.prev_suffix);
        PathBuf::from(o)
    }

    /// The thin client goes back with the engine when an update left a `.prev` of it and that one passes its own self-test.
    fn rollback_hook(&mut self) {
        let prev = self.prev_of(&self.hook_bin);
        if !prev.is_file() {
            return;
        }
        if !self.selftest(&prev, &self.bin.clone()) {
            return self.say(&self.m(
                "msg.updater_hook_rb_skipped",
                &[("prev", &prev.display().to_string())],
            ));
        }
        let swap = self
            .hook_bin
            .with_extension(format!("swap.{}", std::process::id()));
        if self.hook_bin.is_file() && fs::copy(&self.hook_bin, &swap).is_err() {
            return;
        }
        if fs::rename(&prev, &self.hook_bin).is_ok() && swap.is_file() {
            let _ = fs::rename(&swap, &prev);
            self.say(&self.m(
                "msg.updater_hook_rolled_back",
                &[("path", &self.hook_bin.display().to_string())],
            ));
        }
    }

    /// `<launcher> --selftest --engine <engine>`: the launcher must accept the engine.
    fn selftest(&self, launcher: &Path, engine: &Path) -> bool {
        let out = self.tmp.join("selftest.out");
        let st = self.tmp.join("state");
        let (root, dirk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
        let envs = [
            (root.as_str(), self.proot.as_path()),
            (dirk.as_str(), st.as_path()),
        ];
        let argv = vec![
            launcher.display().to_string(),
            self.s.text("updater.selftest_flag"),
            self.s.text("updater.selftest_engine_flag"),
            engine.display().to_string(),
        ];
        let r = self.run_in(
            &argv,
            &envs,
            Some(&out),
            Duration::from_secs(self.c.selftest_s),
        );
        matches!(r, Ran::Done(0))
    }

    fn update(&mut self) -> i32 {
        let (bin, dir) = (self.bin.clone(), self.dir.clone());
        let bindir = dir.join("bin");
        // ---- target
        let triple = if let Some(t) = if self.test {
            env_nonempty(&self.s.text("launcher.knob_update_triple"))
        } else {
            None
        } {
            t
        } else {
            crate::install::platform_triple(self.s, self.test)
        };
        if (triple.is_empty() || triple == self.s.text("msg.install_unsupported"))
            && self.o.from.is_none()
        {
            return self.fail("msg.updater_unsupported", &[]);
        }
        // ---- obtain the candidate: tmp/asset (the file whose sha256 is verified)
        let asset_path = self.tmp.join("asset");
        let mut want_version = String::new();
        let mut commit = String::new();
        let mut tag = String::new();
        let src_label;
        let channel = self.o.channel.clone();
        let mut early_plug: Option<PathBuf> = None;
        if let Some(from) = self.o.from.clone() {
            self.target = from.display().to_string();
            let base = from
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if fs::copy(&from, &asset_path).is_err() {
                return self.fail(
                    "msg.updater_cannot_read",
                    &[("path", &from.display().to_string())],
                );
            }
            let got = sha256_file(&asset_path).unwrap_or_default();
            let (mut expected, mut expect_src) = (String::new(), String::new());
            if let Some(x) = self.o.sha.clone() {
                expected = x;
                expect_src = self.s.text("updater.src_sha_arg");
            } else {
                let sums = from
                    .parent()
                    .map(|p| p.join(&self.c.sums_file))
                    .unwrap_or_default();
                if let Some(e) = fs::read_to_string(&sums)
                    .ok()
                    .and_then(|t| sums_entry(&t, &base))
                    .filter(|e| is_sha(e))
                {
                    expected = e;
                    expect_src = sums.display().to_string();
                }
                if expected.is_empty() {
                    let e = self.lock_field(&base);
                    if is_sha(&e) {
                        expected = e;
                        expect_src = self.proot.join(&self.c.lock_file).display().to_string();
                    }
                }
            }
            if !expected.is_empty() {
                if got != expected {
                    return self.fail(
                        "msg.updater_sha_mismatch_file",
                        &[
                            ("name", &base),
                            ("expected", &expected),
                            ("src", &expect_src),
                            ("got", &got),
                        ],
                    );
                }
                self.say(&self.m(
                    "msg.updater_verified_file",
                    &[("name", &base), ("src", &expect_src)],
                ));
            } else {
                self.say(&self.m("msg.updater_no_expected", &[("name", &base)]));
                self.say(&self.m("msg.updater_sha_is", &[("name", &base), ("sha", &got)]));
                if !self.o.yes {
                    self.say(&self.m("msg.updater_unverifiable_what", &[("name", &base)]));
                    let un = self.unchanged();
                    self.say(&self.m("msg.updater_unverifiable_state", &[("unchanged", &un)]));
                    self.say(&self.m("msg.updater_unverifiable_next", &[("sha", &got)]));
                    return 3;
                }
                self.say(&self.m("msg.updater_accepted_yes", &[]));
            }
            src_label = self.m(
                "msg.updater_label_file",
                &[("path", &from.display().to_string())],
            );
        } else {
            let channel = channel.unwrap_or_default();
            let prefix = if channel == self.c.ch_dev {
                self.c.pre_dev.clone()
            } else {
                self.c.pre_stable.clone()
            };
            if !self.have_downloader() {
                return self.fail("msg.updater_no_downloader", &[]);
            }
            let list = self.tmp.join("releases.out");
            let url = fill(
                &self.s.text("updater.releases_url"),
                &[
                    ("api", &self.c.api_base),
                    ("repo", &self.c.repo),
                    ("per_page", &self.c.per_page.to_string()),
                ],
            );
            if let Err(why) = self.fetch_releases(&url, &list, &prefix) {
                return self.fail_fetch(
                    &why,
                    "msg.updater_cannot_reach",
                    &[
                        ("api", &self.c.api_base.clone()),
                        ("repo", &self.c.repo.clone()),
                        ("channel", &channel),
                    ],
                );
            }
            let found = fs::read_to_string(&list)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|v| {
                    v.as_array()?
                        .iter()
                        .filter_map(|r| r.get("tag_name").and_then(|t| t.as_str()))
                        .find(|t| {
                            t.starts_with(&prefix)
                                && t.len() > prefix.len()
                                && t[prefix.len()..].chars().all(|ch| {
                                    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')
                                })
                        })
                        .map(str::to_string)
                });
            let Some(t) = found else {
                let other = if channel == self.c.ch_dev {
                    self.c.ch_stable.clone()
                } else {
                    self.c.ch_dev.clone()
                };
                return self.fail(
                    "msg.updater_no_build",
                    &[
                        ("channel", &channel),
                        ("prefix", &prefix),
                        ("per_page", &self.c.per_page.to_string()),
                        ("repo", &self.c.repo.clone()),
                        ("other", &other),
                    ],
                );
            };
            tag = t;
            if channel == self.c.ch_stable {
                want_version = tag[self.c.pre_stable.len()..].to_string();
                // a live kit puts the newest plugin release live with the engine: that tree's pin sets the target (T-360 item 2)
                if self.live && !self.o.no_plugin {
                    // the plugin release is fetched only for a run that can go on: when even the newest engine release is not
                    // newer than a local build that runs, the capped target (never above it) is not either
                    if self.o.auto
                        && !self.o.heal
                        && self.auto_not_newer(&channel, &want_version, &tag)
                    {
                        return 0;
                    }
                    let pprefix = self.s.text("updater.tag_prefix_plugin");
                    let ptag = (!pprefix.is_empty())
                        .then(|| {
                            fs::read_to_string(&list)
                                .ok()
                                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                        })
                        .flatten()
                        .and_then(|v| {
                            v.as_array()?
                                .iter()
                                .filter_map(|r| r.get("tag_name").and_then(|t| t.as_str()))
                                .find(|t| {
                                    t.strip_prefix(pprefix.as_str()).is_some_and(|rest| {
                                        rest.starts_with(|ch: char| ch.is_ascii_digit())
                                            && rest.chars().all(|ch| {
                                                ch.is_ascii_alphanumeric()
                                                    || matches!(ch, '.' | '_' | '-')
                                            })
                                    })
                                })
                                .map(str::to_string)
                        });
                    let Some(ptag) = ptag else {
                        return self.fail(
                            "msg.updater_no_plugin_tag",
                            &[("prefix", &pprefix), ("repo", &self.c.repo.clone())],
                        );
                    };
                    match self.fetch_plugin(&ptag, &channel) {
                        Ok(np) => early_plug = Some(np),
                        Err(code) => return code,
                    }
                }
                // the target is no newer than the lowest engine version any plugin root it will read pins (T-360 item 1)
                self.roots = self.defaults_roots(early_plug.as_deref());
                let cap_on = self
                    .s
                    .shipped("updater.cap_on")
                    .and_then(toml::Value::as_integer)
                    .is_some_and(|v| v != 0);
                let floor = self.s.text("launcher.legacy_scheme_floor");
                let cap = if cap_on {
                    match self.cap(&self.roots.clone()) {
                        Ok(c) => c,
                        Err(root) => {
                            let root = root.display().to_string();
                            return self.fail("msg.updater_root_no_pin", &[("root", &root)]);
                        }
                    }
                } else {
                    None
                };
                // the heal may go down to the pin, whether the cap lowered the target or the newest release is the pin itself
                if self.o.heal {
                    self.heal_pin = cap.clone();
                }
                if let Some(cap) = cap
                    && crate::compat::component_cmp(&floor, &want_version, &cap)
                        == Some(std::cmp::Ordering::Greater)
                {
                    let pin = self.m(
                        "msg.updater_skip_plugin_pin",
                        &[("latest", &want_version), ("pinned", &cap)],
                    );
                    for l in pin.lines() {
                        self.say(l);
                    }
                    let running = self.installed_version();
                    if !self.o.heal
                        && !running.is_empty()
                        && crate::compat::component_cmp(&floor, &running, &cap)
                            != Some(std::cmp::Ordering::Less)
                    {
                        // already at the pin: a hold, not a failure; the session start says it until the plugin moves
                        self.target = tag.clone();
                        self.record_failure(
                            "skip_plugin_pin",
                            &pin.replace('\n', "; "),
                            "unchanged",
                            false,
                        );
                        return 0;
                    }
                    tag = format!("{}{cap}", self.c.pre_stable);
                    want_version = cap;
                }
                // only the pin itself, never a release below it
                if self.heal_pin.as_deref() != Some(want_version.as_str()) {
                    self.heal_pin = None;
                }
            }
            self.target = tag.clone();
            // an automatic update never replaces a local or hand-installed build with a release that is not strictly newer
            if self.o.auto && !self.o.heal && self.auto_not_newer(&channel, &want_version, &tag) {
                return 0;
            }
            let asset = fill(
                &self.s.text("updater.asset_name"),
                &[("tag", &tag), ("triple", &triple)],
            );
            self.say(&self.m(
                "msg.updater_channel_latest",
                &[("channel", &channel), ("tag", &tag), ("asset", &asset)],
            ));
            let dl = |name: &str| {
                fill(
                    &self.s.text("updater.download_url"),
                    &[
                        ("base", &self.c.download_base),
                        ("tag", &tag),
                        ("name", name),
                    ],
                )
            };
            if let Err(why) = self.fetch_why(&dl(&self.c.sums_asset), &self.tmp.join("SUMS")) {
                return self.fail_fetch(
                    &why,
                    "msg.updater_no_sums",
                    &[
                        ("sums", &self.c.sums_asset.clone()),
                        ("tag", &tag),
                        ("channel", &channel),
                    ],
                );
            }
            if let Err(why) = self.fetch_why(&dl(&asset), &asset_path) {
                return self.fail_fetch(
                    &why,
                    "msg.updater_no_asset",
                    &[
                        ("asset", &asset),
                        ("tag", &tag),
                        ("triple", &triple),
                        ("channel", &channel),
                    ],
                );
            }
            let expected = fs::read_to_string(self.tmp.join("SUMS"))
                .ok()
                .and_then(|t| sums_entry(&t, &asset))
                .unwrap_or_default();
            if !is_sha(&expected) {
                return self.fail(
                    "msg.updater_sums_no_entry",
                    &[
                        ("sums", &self.c.sums_asset.clone()),
                        ("tag", &tag),
                        ("asset", &asset),
                        ("channel", &channel),
                    ],
                );
            }
            let got = sha256_file(&asset_path).unwrap_or_default();
            if got != expected {
                return self.fail(
                    "msg.updater_sha_mismatch_dl",
                    &[
                        ("asset", &asset),
                        ("sums", &self.c.sums_asset.clone()),
                        ("expected", &expected),
                        ("got", &got),
                        ("repo", &self.c.repo.clone()),
                    ],
                );
            }
            self.say(&self.m(
                "msg.updater_verified_dl",
                &[("asset", &asset), ("sums", &self.c.sums_asset.clone())],
            ));
            if channel == self.c.ch_stable && self.lock_field("version") == want_version {
                let lk = self.lock_field(&asset);
                if is_sha(&lk) {
                    if lk != got {
                        return self.fail(
                            "msg.updater_differs_from_lock",
                            &[("asset", &asset), ("lock", &lk)],
                        );
                    }
                    self.say(&self.m("msg.updater_verified_lock", &[]));
                }
            }
            // build attestation: the one check that ties the build to this repository's CI. The sha256 above (the release's SHA256SUMS,
            // then the plugin's lock when it pins this version) is checked either way and is not optional; without gh the attestation
            // cannot be, and then the run says so out loud (stderr too, and the log) instead of one quiet line.
            let a_asset = asset_path.display().to_string();
            let asub = [("asset", a_asset.as_str()), ("repo", self.c.repo.as_str())];
            let have = crate::install::on_path;
            let mut unchecked = None;
            if self.test
                && env_nonempty(&self.s.text("launcher.knob_update_no_attest"))
                    .is_some_and(|v| v == "1")
            {
                self.say(&self.m("msg.updater_attest_test", &[]));
            } else if self.c.attest_cmd.first().is_some_and(|p| have(p)) {
                let out = self.tmp.join("attest.out");
                if matches!(
                    self.run_in(
                        &subst(&self.c.attest_cmd, &asub),
                        &[],
                        Some(&out),
                        Duration::from_secs(self.c.download_s)
                    ),
                    Ran::Done(0)
                ) {
                    self.say(&self.m(
                        "msg.updater_verified_attest",
                        &[("asset", &asset), ("repo", &self.c.repo.clone())],
                    ));
                } else if !matches!(
                    self.run_in(&self.c.attest_auth, &[], None, self.limit),
                    Ran::Done(0)
                ) {
                    unchecked = Some((
                        "msg.updater_attest_unchecked_not_logged_in",
                        "msg.updater_attest_not_logged_in",
                    ));
                } else {
                    self.tail_to_stderr(&out, 3);
                    return self.fail(
                        "msg.updater_attest_failed",
                        &[("asset", &asset), ("repo", &self.c.repo.clone())],
                    );
                }
            } else {
                unchecked = Some((
                    "msg.updater_attest_unchecked_no_gh",
                    "msg.updater_attest_no_gh",
                ));
            }
            if let Some((key, old_key)) = unchecked {
                if self.c.require_attest {
                    return self.fail(
                        "msg.updater_attest_required",
                        &[("asset", &asset), ("repo", &self.c.repo.clone())],
                    );
                }
                // a plugin older than the key has no text for it: say the older key's text rather than an empty line
                let mut line = self.m(key, &[("asset", &asset)]);
                if line.is_empty() {
                    line = self.m(old_key, &[("asset", &asset)]);
                }
                self.say(&line);
                crate::util::say(&line);
            }
            if channel == self.c.ch_dev
                && self.fetch(&dl(&self.c.commit_asset), &self.tmp.join("COMMIT"))
            {
                let c: String = fs::read_to_string(self.tmp.join("COMMIT"))
                    .unwrap_or_default()
                    .chars()
                    .filter(|ch| !ch.is_whitespace())
                    .collect();
                if c.len() == 40 && c.chars().all(|ch| matches!(ch, '0'..='9' | 'a'..='f')) {
                    commit = c;
                }
            }
            src_label = self.m(
                "msg.updater_label_channel",
                &[("channel", &channel), ("tag", &tag)],
            );
        }
        let channel = self.o.channel.clone().unwrap_or_default();

        // ---- extract the binaries: <top>/ah-engine (and <top>/ah-hook) of a release archive, or the file itself when it is not one
        let new_engine = self.tmp.join("new");
        let new_hook = self.tmp.join("new-hook");
        let a = asset_path.display().to_string();
        let list_out = self.tmp.join("members.out");
        let is_archive = matches!(
            self.run_in(
                &subst(&self.c.tar_list, &[("archive", &a)]),
                &[],
                Some(&list_out),
                self.limit
            ),
            Ran::Done(0)
        );
        let mut have_hook = false;
        if is_archive {
            let members = fs::read_to_string(&list_out).unwrap_or_default();
            let find = |name: &str| {
                members
                    .lines()
                    .find(|l| {
                        l.split('/').count() == 2
                            && l.ends_with(&format!("/{name}"))
                            && !l.starts_with('/')
                    })
                    .map(str::to_string)
            };
            let Some(me) = find(&self.c.member_engine) else {
                return self.fail("msg.updater_no_member", &[]);
            };
            let ex = |member: &str, dest: &Path| {
                matches!(
                    self.run_in(
                        &subst(&self.c.tar_cat, &[("archive", &a), ("member", member)]),
                        &[],
                        Some(dest),
                        self.limit
                    ),
                    Ran::Done(0)
                )
            };
            if !ex(&me, &new_engine) {
                return self.fail("msg.updater_cannot_extract", &[("member", &me)]);
            }
            if let Some(mh) = find(&self.c.member_hook)
                && ex(&mh, &new_hook)
                && fs::metadata(&new_hook).is_ok_and(|m| m.len() > 0)
            {
                have_hook = true;
                make_exec(&new_hook);
            }
        } else if fs::copy(&asset_path, &new_engine).is_err() {
            return self.fail(
                "msg.updater_cannot_stage",
                &[
                    ("tmp", &self.tmp.display().to_string()),
                    ("dir", &dir.display().to_string()),
                ],
            );
        }
        if fs::metadata(&new_engine).map_or(true, |m| m.len() == 0) {
            return self.fail("msg.updater_empty", &[]);
        }
        make_exec(&new_engine);

        // ---- smoke test
        if !self.smoke(&new_engine, &want_version) {
            return self.fail(
                "msg.updater_smoke_rejected",
                &[
                    ("bin", &bin.display().to_string()),
                    ("stable", &self.c.ch_stable.clone()),
                    ("repo", &self.c.repo.clone()),
                ],
            );
        }
        self.say(&self.m(
            "msg.updater_smoke_ok",
            &[("version", &self.smoke_version.clone())],
        ));

        // ---- launcher self-test: the launcher (the candidate's own when the archive ships one) must accept the candidate engine
        let launcher = self
            .o
            .launcher
            .clone()
            .or_else(|| have_hook.then(|| new_hook.clone()))
            .or_else(|| std::env::current_exe().ok());
        match &launcher {
            Some(l) if l.is_file() => {
                let out = self.tmp.join("selftest.out");
                let st = self.tmp.join("state");
                let (root, dirk) = (self.s.text("env.plugin_root"), self.s.text("env.dir"));
                let envs = [
                    (root.as_str(), self.proot.as_path()),
                    (dirk.as_str(), st.as_path()),
                ];
                let argv = vec![
                    l.display().to_string(),
                    self.s.text("updater.selftest_flag"),
                    self.s.text("updater.selftest_engine_flag"),
                    new_engine.display().to_string(),
                ];
                let r = self.run_in(
                    &argv,
                    &envs,
                    Some(&out),
                    Duration::from_secs(self.c.selftest_s),
                );
                if !matches!(r, Ran::Done(0)) {
                    let code = match r {
                        Ran::Done(c) => c.to_string(),
                        Ran::TimedOut => self.m(
                            "msg.updater_selftest_timeout",
                            &[("seconds", &self.c.selftest_s.to_string())],
                        ),
                        Ran::CannotStart => "-1".into(),
                    };
                    let head: String = fs::read_to_string(&out)
                        .unwrap_or_default()
                        .chars()
                        .take(self.c.excerpt_chars)
                        .collect::<String>()
                        .replace('\n', " ");
                    self.say(&self.m("msg.updater_selftest_line", &[("output", &head)]));
                    return self.fail(
                        "msg.updater_selftest_rejected",
                        &[
                            ("code", &code),
                            ("bin", &bin.display().to_string()),
                            ("launcher", &l.display().to_string()),
                            ("stable", &self.c.ch_stable.clone()),
                        ],
                    );
                }
                self.say(&self.m(
                    "msg.updater_selftest_ok",
                    &[("launcher", &l.display().to_string())],
                ));
            }
            Some(l) if self.o.launcher.is_some() => {
                return self.fail(
                    "msg.updater_launcher_not_exec",
                    &[
                        ("launcher", &l.display().to_string()),
                        ("bin", &bin.display().to_string()),
                    ],
                );
            }
            _ => self.say(&self.m("msg.updater_selftest_skipped", &[])),
        }
        let newsha = sha256_file(&new_engine).unwrap_or_default();
        let cursha = if bin.is_file() {
            sha256_file(&bin).unwrap_or_default()
        } else {
            String::new()
        };

        if let Some(to) = self.o.extract_to.clone() {
            if fs::copy(&new_engine, &to).is_err() {
                return self.fail(
                    "msg.updater_cannot_extract_to",
                    &[("path", &to.display().to_string())],
                );
            }
            make_exec(&to);
            if !commit.is_empty() {
                let mut c = to.as_os_str().to_os_string();
                c.push(self.s.text("updater.commit_suffix"));
                let _ = fs::write(PathBuf::from(c), format!("{commit}\n"));
            }
            let c_note = if commit.is_empty() {
                String::new()
            } else {
                self.m("msg.updater_commit_note", &[("commit", &commit)])
            };
            self.say(&self.m(
                "msg.updater_extracted",
                &[
                    ("version", &self.smoke_version.clone()),
                    ("label", &src_label),
                    ("sha", &newsha),
                    ("path", &to.display().to_string()),
                    ("commit_note", &c_note),
                ],
            ));
            return 0;
        }

        // ---- dev channel on a live kit: the matching plugin files (the commit recorded in the pre-release)
        let mut newplug: Option<PathBuf> = None;
        if channel == self.c.ch_dev && !self.o.no_plugin {
            if self.live {
                if commit.is_empty() {
                    return self.fail(
                        "msg.updater_no_commit",
                        &[
                            ("tag", &tag),
                            ("commit_asset", &self.c.commit_asset.clone()),
                            ("channel", &channel),
                        ],
                    );
                }
                match self.fetch_plugin(&commit, &channel) {
                    Ok(np) => newplug = Some(np),
                    Err(code) => return code,
                }
            } else {
                self.say(&self.m("msg.updater_plugin_not_synced", &[]));
            }
        }
        if early_plug.is_some() {
            newplug = early_plug;
        }

        // ---- load proof: the candidate must load the defaults of every plugin root it will read, before anything is swapped
        // (T-360 item 3; `version` answers without defaults, so the smoke test above cannot tell)
        self.phase = "smoke_defaults";
        if self.roots.is_empty() {
            self.roots = self.defaults_roots(newplug.as_deref());
        }
        let proof_roots = if self.roots.is_empty() {
            vec![self.kit_plugin_root()]
        } else {
            self.roots.clone()
        };
        if let Err((root, why)) = self.prove(&new_engine, &proof_roots) {
            let why = format!("{}: {why}", root.display());
            return self.fail(
                "msg.updater_defaults_proof_failed",
                &[("version", &self.smoke_version.clone()), ("why", &why)],
            );
        }
        self.proved = true;

        if self.o.dry {
            self.say(&self.m(
                "msg.updater_dry_run",
                &[
                    ("version", &self.smoke_version.clone()),
                    ("label", &src_label),
                    ("sha", &newsha),
                ],
            ));
            return 0;
        }

        // ---- install
        if self.live {
            return self.install_live(&new_engine, &newsha, &src_label, newplug, &commit);
        }
        if !self.o.force
            && !cursha.is_empty()
            && cursha == newsha
            && !(have_hook && self.hook_differs(&new_hook))
        {
            self.clear_failure();
            self.say(&self.m(
                "msg.updater_already_current",
                &[("bin", &bin.display().to_string()), ("sha", &newsha)],
            ));
            return 0;
        }
        // the ONE install routine (the engine's `update --from-local`): it keeps a rollback copy, validates the running result and rolls
        // back by itself. This client only fetched and verified; it installs by itself only when the routine cannot be started.
        let source = if channel.is_empty() {
            self.c.source_file.clone()
        } else {
            self.c.source_release.clone()
        };
        if let Some(code) = self.delegate_install(
            &new_engine,
            have_hook.then_some(new_hook.as_path()),
            &source,
        ) {
            return code;
        }
        let engine_existed = bin.exists();
        let hook_existed = self.hook_bin.exists();
        let staged = bin.with_extension(format!("new.{}", std::process::id()));
        if fs::copy(&new_engine, &staged).is_err() {
            return self.fail(
                "msg.updater_cannot_copy_new",
                &[
                    ("bin", &bin.display().to_string()),
                    ("bindir", &bindir.display().to_string()),
                ],
            );
        }
        make_exec(&staged);
        if !self.install_lock() {
            let _ = fs::remove_file(&staged);
            return 1;
        }
        if !self.keep_prev(&bin) {
            let _ = fs::remove_file(&staged);
            return self.fail(
                "msg.updater_cannot_keep_prev",
                &[
                    ("bin", &bin.display().to_string()),
                    ("bindir", &bindir.display().to_string()),
                ],
            );
        }
        if fs::rename(&staged, &bin).is_err() {
            let _ = fs::remove_file(&staged);
            return self.fail(
                "msg.updater_cannot_move_new",
                &[
                    ("bin", &bin.display().to_string()),
                    ("bindir", &bindir.display().to_string()),
                ],
            );
        }
        // the thin client, when the archive ships one: swapped atomically, kept as .prev, put back at once if it fails its self-test
        if have_hook {
            self.swap_hook(&new_hook, &bin);
        }
        let out = self.tmp.join("doctor.out");
        if !verify_install(self.s, &bin, &self.kit_plugin_root(), &dir, &out) {
            self.tail_to_stderr(&out, self.c.excerpt_chars);
            let engine_failed = self.tmp.join(&self.c.member_engine);
            let mut restored =
                restore_binary(&bin, engine_existed, &self.c.prev_suffix, &engine_failed).is_ok();
            if have_hook {
                let hook_failed = self.tmp.join(&self.c.member_hook);
                restored = restore_binary(
                    &self.hook_bin,
                    hook_existed,
                    &self.c.prev_suffix,
                    &hook_failed,
                )
                .is_ok()
                    && restored;
            }
            if !restored {
                return self.fail("msg.updater_restore_failed", &[]);
            }
            return self.fail("msg.updater_verification_failed", &[]);
        }
        let _ = fs::write(
            dir.join(&self.c.installed_file),
            format!("{} {} {}\n", epoch_s(), src_label, newsha),
        );
        self.record(); // under this update's hold: no check can run between the swap and the record
        self.clear_failure();
        self.say(&crate::util::retained_summary(self.s, &self.dir));
        self.install_unlock();
        let prev_note = if cursha.is_empty() {
            String::new()
        } else {
            self.m(
                "msg.updater_prev_note",
                &[("bin", &bin.display().to_string())],
            )
        };
        self.say(&self.m(
            "msg.updater_updated",
            &[
                ("bin", &bin.display().to_string()),
                ("version", &self.smoke_version.clone()),
                ("label", &src_label),
                ("sha", &newsha),
                ("prev_note", &prev_note),
            ],
        ));
        self.restart_daemon();
        0
    }

    /// Hand the verified binaries to the NEW engine's install routine in a staging directory. `None`: the routine could not be started
    /// (the caller then installs the old way); `Some(code)`: it ran, and its exit code is the update's.
    fn delegate_install(
        &mut self,
        engine: &Path,
        hook: Option<&Path>,
        source: &str,
    ) -> Option<i32> {
        // no routine is handed a build the load proof has not passed
        if !self.proved {
            return Some(self.fail(
                "msg.updater_defaults_proof_failed",
                &[("version", &self.smoke_version.clone()), ("why", "")],
            ));
        }
        let stage = self.tmp.join(&self.c.stage_dir);
        fs::create_dir_all(&stage).ok()?;
        let staged_engine = stage.join(&self.c.member_engine);
        fs::copy(engine, &staged_engine).ok()?;
        make_exec(&staged_engine);
        if let Some(h) = hook {
            let sh = stage.join(&self.c.member_hook);
            fs::copy(h, &sh).ok()?;
            make_exec(&sh);
        }
        // the engine that runs the routine: the new one when it has it, else the installed one; with neither, the caller installs itself
        let mut runner = [staged_engine.clone(), self.bin.clone()]
            .into_iter()
            .find(|e| self.has_routine(e))?;
        self.phase = "routine";
        let mut stage = stage;
        // T-360 item 6: a detached routine outlives this process, whose scratch directory (and lock) go when it returns. A routine that
        // advertises the hand-off (updater.routine_handoff_feature) gets the stage moved out of the scratch directory, the update lock
        // and the channel, and removes the stage and the lock itself. The feature is checked BEFORE anything moves; only a stage that
        // really moved is handed off. An older routine is passed none of these flags (it would refuse them).
        // the heal may go below what runs, down to the plugin roots' pin only, with a routine that takes that narrow permission;
        // a routine without it would refuse the downgrade (or need --force, which also lifts its dirty and mismatch refusals)
        let downgrade = match self.heal_downgrade(&mut runner) {
            Ok(d) => d,
            Err(code) => return Some(code),
        };
        let handoff_ok = self.has_feature(&runner, &self.s.text("updater.routine_handoff_feature"));
        // the heal's routine runs attached: the heal is already a background process with no live daemon to keep up, and it keeps the
        // installer's lock and the update lock until the routine is done, so `install --auto` cannot swap the engine under it
        let detach = self.o.auto && !self.o.heal;
        let prefix = self.s.text("routine.handoff_stage_prefix");
        let handoff_flag = self.s.text("routine.flag_handoff");
        let mut handoff = false;
        if detach && handoff_ok && !prefix.is_empty() && !handoff_flag.is_empty() {
            let kept = self.dir.join(format!("{prefix}{}", std::process::id()));
            let _ = fs::remove_dir_all(&kept); // keep: a stage this pid left in an earlier life, never another run's
            if fs::rename(&stage, &kept).is_ok() {
                if runner.starts_with(&stage) {
                    runner = kept.join(&self.c.member_engine);
                }
                stage = kept;
                handoff = true;
            }
        }
        if detach && !handoff {
            // no hand-off: the detached routine still reads the stage inside the scratch directory, which therefore stays
            self.keep_scratch = true;
        }
        let mut cmd = child_command(&runner);
        cmd.arg(&self.c.engine_verb_update)
            .arg(&self.c.flag_from_local)
            .arg(&stage)
            .arg(&self.c.flag_source)
            .arg(source)
            .arg(&self.c.flag_yes)
            .env(self.s.text("env.dir"), &self.dir)
            .env(self.s.text("env.plugin_root"), self.kit_plugin_root());
        if self.o.force {
            cmd.arg(&self.c.flag_force);
        } else if let Some(args) = downgrade {
            cmd.args(args);
        }
        if handoff_ok {
            // the routine takes the update lock itself unless told this run holds it: an attached run (it waits) or a real hand-off
            if handoff || !detach {
                cmd.args(self.lock_held_flag());
            }
            // the routine's failure record names the real channel (stable|dev)
            let channel_flag = self.s.text("routine.flag_channel");
            if let Some(ch) = self.o.channel.clone().filter(|c| !c.is_empty())
                && !channel_flag.is_empty()
            {
                cmd.arg(&channel_flag).arg(ch);
            }
        }
        if self.o.auto {
            // an automatic run never moves the install record's plugin root (#1272), whoever started it
            cmd.arg(&self.c.flag_auto);
            if handoff {
                cmd.arg(&handoff_flag);
            }
            // the routine's output goes to the update log: a detached job outlives this run, and the heal's own output goes nowhere
            let log = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.log)
                .ok();
            match log.and_then(|f| f.try_clone().ok().map(|g| (f, g))) {
                Some((out, err)) => cmd.stdout(out).stderr(err),
                None => cmd.stdout(Stdio::null()).stderr(Stdio::null()),
            };
        }
        // its own process group, attached too: a Ctrl-C at the terminal ends this client, never the routine between two of the files it
        // replaces. It still writes to the terminal; it must not read from it (a read from the background would stop it)
        cmd.process_group(0).stdin(Stdio::null());
        if detach {
            // the job runs under the daemon being replaced: the routine finishes detached
            if cmd.spawn().is_err() {
                let _ = fs::remove_dir_all(&stage); // keep: the stage this run moved out, which no routine was started on
                return None;
            }
            if handoff {
                // the routine owns the lock and the stage now, and releases both when it is done
                self.have_lock = false;
            }
            self.say(&self.m(
                "msg.updater_routine_scheduled",
                &[("log", &self.log.display().to_string())],
            ));
            return Some(0);
        }
        // the routine's own lines are the report; the update lock and scratch stay ours until it is done
        let started = epoch_s();
        let status = cmd.status().ok()?;
        let code = status.code().unwrap_or(1);
        if code == 0 {
            self.clear_failure();
        } else if self.o.heal {
            self.heal_routine_failed(started, code);
        }
        Some(code)
    }

    /// The heal's attached routine failed: the record must be one the heal speaks for, or the next session start would ignore its
    /// backoff and fetch, install and fail again. A record the routine wrote during this run keeps its count and backoff and gets
    /// the heal's origin; with none, the heal records the failure itself (`msg.updater_heal_routine_failed`).
    fn heal_routine_failed(&mut self, started: u64, code: i32) {
        let Some(fc) = self.fcfg.clone().filter(|_| !self.o.dry) else {
            return;
        };
        let origin = self.s.text("updater.record_heal_origin");
        let fresh = fc.read(&self.dir).filter(|r| {
            r.get("last_at")
                .and_then(serde_json::Value::as_u64)
                .is_some_and(|t| t >= started)
        });
        match fresh {
            Some(mut rec) if !origin.is_empty() => {
                rec.insert("origin".into(), origin.into());
                fc.replace(&self.dir, &rec);
            }
            Some(_) => {}
            None => {
                let _ = self.fail(
                    "msg.updater_heal_routine_failed",
                    &[("code", &code.to_string())],
                );
            }
        }
    }

    /// The heal's downgrade permission for `runner`: `Ok(Some(args))` (`routine.flag_allow_downgrade <pin>`) when the heal installs
    /// the cap pin below the running version and the runner advertises `updater.routine_allow_downgrade_feature`; `Ok(None)` when no
    /// downgrade is asked for; `Err(code)` when one is needed and the runner cannot take it (the heal then records and stops).
    fn heal_downgrade(&mut self, runner: &mut PathBuf) -> Result<Option<Vec<String>>, i32> {
        let Some(pin) = self
            .heal_pin
            .clone()
            .filter(|_| self.o.heal && !self.o.force)
        else {
            return Ok(None);
        };
        let running = self.installed_version();
        let floor = self.s.text("launcher.legacy_scheme_floor");
        let below = !running.is_empty()
            && crate::compat::component_cmp(&floor, &pin, &running)
                == Some(std::cmp::Ordering::Less);
        if !below {
            return Ok(None);
        }
        let flag = self.s.text("routine.flag_allow_downgrade");
        let feature = self.s.text("updater.routine_allow_downgrade_feature");
        if !flag.is_empty() && self.has_feature(runner, &feature) {
            return Ok(Some(vec![flag, pin]));
        }
        // the release's routine predates the permission (every release before it ships does): the installed engine runs the routine
        // when it takes it, installing the staged release all the same
        let installed = self.bin.clone();
        if !flag.is_empty()
            && *runner != installed
            && self.has_routine(&installed)
            && self.has_feature(&installed, &feature)
        {
            *runner = installed;
            return Ok(Some(vec![flag, pin]));
        }
        Err(self.fail(
            "msg.updater_heal_no_downgrade",
            &[("running", &running), ("pinned", &pin)],
        ))
    }

    /// Automatic updates only: true (after saying why) when the release is not strictly newer than what runs, and what runs is a
    /// local/manual build (the install record says so, or its version carries `+branch.sha` build metadata).
    fn auto_not_newer(&mut self, channel: &str, want: &str, tag: &str) -> bool {
        let rec =
            fs::read_to_string(crate::install::record_dir(&self.dir).join(&self.c.record_file))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .unwrap_or_default();
        let out = self.tmp.join("running.out");
        let argv = vec![
            self.bin.display().to_string(),
            self.c.engine_version.clone(),
        ];
        let envs = [
            (self.s.text("env.plugin_root"), self.proot.clone()),
            (self.s.text("env.dir"), self.tmp.join("state")),
        ];
        let envs: Vec<(&str, &Path)> = envs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_path()))
            .collect();
        let _ = self.run_in(&argv, &envs, Some(&out), self.limit);
        let running = fs::read_to_string(&out)
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or_default()
            .trim()
            .to_string();
        let src = rec["source"].as_str().unwrap_or_default();
        let local = running.contains('+') || src == self.c.source_file || src == "local";
        if !local {
            return false;
        }
        // a stable release must have a strictly higher component version; a dev pre-release carries none, so it cannot be newer
        let floor = self.s.text("launcher.legacy_scheme_floor");
        if channel == self.c.ch_stable
            && crate::compat::component_cmp(&floor, want, &running)
                == Some(std::cmp::Ordering::Greater)
        {
            return false;
        }
        self.say(&self.m(
            "msg.updater_auto_not_newer",
            &[
                ("running", &running),
                ("release", if want.is_empty() { tag } else { want }),
            ],
        ));
        true
    }

    /// Does this engine binary advertise the install routine (`version --json` lists `routine_feature`)? An older build does not, and
    /// its `update` verb is a different command that must never be handed these arguments.
    fn has_routine(&self, engine: &Path) -> bool {
        self.has_feature(engine, &self.c.routine_feature)
    }

    /// `--check-release`: one JSON line about the latest release of the channel (the engine has no network code, so `update --check
    /// --json` asks this). Changes nothing.
    fn check_release(&mut self) -> i32 {
        let channel = self
            .o
            .channel
            .clone()
            .unwrap_or_else(|| self.c.default_channel.clone());
        let prefix = if channel == self.c.ch_dev {
            self.c.pre_dev.clone()
        } else {
            self.c.pre_stable.clone()
        };
        let out = |v: serde_json::Value| {
            let _ = writeln!(std::io::stdout(), "{v}");
        };
        if !self.have_downloader() {
            out(
                serde_json::json!({"channel": channel, "error": self.m("msg.updater_no_downloader", &[]).lines().next().unwrap_or_default()}),
            );
            return 1;
        }
        let list = self.tmp.join("releases.out");
        let url = fill(
            &self.s.text("updater.releases_url"),
            &[
                ("api", &self.c.api_base),
                ("repo", &self.c.repo),
                ("per_page", &self.c.per_page.to_string()),
            ],
        );
        if let Err(why) = self.fetch_releases(&url, &list, &prefix) {
            let key = match why {
                Why::Offline => "msg.updater_offline",
                Why::RateLimited(_) => "msg.updater_rate_limited",
                Why::Http | Why::Other => "msg.updater_cannot_reach",
            };
            let what = self.m(
                key,
                &[
                    ("api", &self.c.api_base.clone()),
                    ("repo", &self.c.repo.clone()),
                    ("channel", &channel),
                    ("unchanged", ""),
                    ("reset", ""),
                ],
            );
            out(
                serde_json::json!({"channel": channel, "error": what.lines().next().unwrap_or_default()}),
            );
            return 1;
        }
        let triple = crate::install::platform_triple(self.s, self.test);
        let releases = fs::read_to_string(&list)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .unwrap_or_default();
        let found = releases.as_array().into_iter().flatten().find(|r| {
            r.get("tag_name").and_then(|t| t.as_str()).is_some_and(|t| {
                t.starts_with(&prefix)
                    && t.len() > prefix.len()
                    && t[prefix.len()..]
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
            })
        });
        let Some(r) = found else {
            out(serde_json::json!({"channel": channel, "tag": null, "asset_available": false}));
            return 0;
        };
        let tag = r
            .get("tag_name")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .to_string();
        let asset = fill(&self.c.asset_name, &[("tag", &tag), ("triple", &triple)]);
        let assets: Vec<&str> = r
            .get("assets")
            .and_then(|a| a.as_array())
            .into_iter()
            .flatten()
            .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
            .collect();
        out(serde_json::json!({
            "channel": channel, "tag": tag,
            "version": (channel == self.c.ch_stable).then(|| tag[self.c.pre_stable.len()..].to_string()),
            "published": r.get("published_at"), "prerelease": r.get("prerelease"),
            "asset": asset, "asset_available": assets.contains(&asset.as_str()),
            "sums_available": assets.contains(&self.c.sums_asset.as_str()), "assets": assets,
        }));
        0
    }

    fn hook_differs(&self, new_hook: &Path) -> bool {
        sha256_file(new_hook) != sha256_file(&self.hook_bin)
    }

    /// Keep the current `bin` as `bin.prev` (copy, then rename); false when that is not possible.
    fn keep_prev(&self, bin: &Path) -> bool {
        if !bin.is_file() {
            return true;
        }
        let prev = self.prev_of(bin);
        let tmp = bin.with_extension(format!("prev.{}", std::process::id()));
        if fs::copy(bin, &tmp).is_ok() && fs::rename(&tmp, prev).is_ok() {
            return true;
        }
        let _ = fs::remove_file(&tmp);
        false
    }

    fn swap_hook(&mut self, new_hook: &Path, engine: &Path) {
        let hb = self.hook_bin.clone();
        if sha256_file(new_hook) == sha256_file(&hb) && hb.is_file() {
            return;
        }
        let staged = hb.with_extension(format!("new.{}", std::process::id()));
        if fs::copy(new_hook, &staged).is_err() {
            return self.say(&self.m(
                "msg.updater_hook_skipped",
                &[("path", &hb.display().to_string())],
            ));
        }
        make_exec(&staged);
        if !self.keep_prev(&hb) || fs::rename(&staged, &hb).is_err() {
            let _ = fs::remove_file(&staged);
            return self.say(&self.m(
                "msg.updater_hook_skipped",
                &[("path", &hb.display().to_string())],
            ));
        }
        if self.selftest(&hb, engine) {
            return self.say(&self.m(
                "msg.updater_hook_updated",
                &[("path", &hb.display().to_string())],
            ));
        }
        let prev = self.prev_of(&hb);
        if prev.is_file() && fs::rename(&prev, &hb).is_ok() {
            self.say(&self.m(
                "msg.updater_hook_auto_rolled_back",
                &[("path", &hb.display().to_string())],
            ));
        }
    }

    fn install_live(
        &mut self,
        new_engine: &Path,
        newsha: &str,
        src_label: &str,
        newplug: Option<PathBuf>,
        commit: &str,
    ) -> i32 {
        let (kit, bundle, bin, dir) = (
            self.kit.clone(),
            self.kit.join(&self.c.kit_bundle),
            self.bin.clone(),
            self.dir.clone(),
        );
        let kit_s = kit.display().to_string();
        let log_s = self.log.display().to_string();
        // An unchanged bundle does not prove the registered live roots match it.
        // Reconcile and verify them through the same transaction on every live update.
        let ts = format!("{}-{}", stamp_dash(epoch_s()), std::process::id());
        let stage = kit.join(format!(
            "{}{}{ts}",
            self.c.kit_bundle,
            self.s.text("updater.kit_new")
        ));
        if fs::create_dir(&stage).is_err() {
            return self.fail(
                "msg.updater_live_cannot_stage",
                &[("stage", &stage.display().to_string()), ("kit", &kit_s)],
            );
        }
        if fs::copy(new_engine, stage.join(&self.c.member_engine)).is_err() {
            return self.fail(
                "msg.updater_live_cannot_copy_engine",
                &[("stage", &stage.display().to_string())],
            );
        }
        let plugin_src = newplug
            .clone()
            .unwrap_or_else(|| bundle.join(&self.c.kit_plugin));
        if copy_tree(&plugin_src, &stage.join(&self.c.kit_plugin)).is_err() {
            let key = if newplug.is_some() {
                "msg.updater_live_cannot_copy_plugin"
            } else {
                "msg.updater_live_cannot_copy_cur_plugin"
            };
            return self.fail(key, &[("stage", &stage.display().to_string())]);
        }
        if newplug.is_some()
            && self
                .preserve_owner_paths(
                    &bundle.join(&self.c.kit_plugin),
                    &stage.join(&self.c.kit_plugin),
                    &stage.join(self.s.text("updater.owner_displaced_dir")),
                )
                .is_err()
        {
            return self.fail(
                "msg.updater_live_cannot_copy_cur_plugin",
                &[("stage", &stage.display().to_string())],
            );
        }
        // a plugin-shipped lock would make the installer replace the bundled engine (go-live refuses it)
        let shipped = stage.join(&self.c.kit_plugin).join(&self.c.lock_file);
        if shipped.exists() {
            let _ = fs::rename(
                &shipped,
                stage.join(self.s.text("updater.lock_not_shipped")),
            );
        }
        let c_note = if commit.is_empty() {
            String::new()
        } else {
            self.m("msg.updater_commit_paren", &[("commit", commit)])
        };
        let _ = fs::write(
            stage.join(self.s.text("updater.provenance_file")),
            self.m(
                "msg.updater_provenance",
                &[
                    ("label", src_label),
                    ("commit_note", &c_note),
                    ("version", &self.smoke_version.clone()),
                    ("sha", newsha),
                    ("when", &rec::stamp_log(epoch_s())),
                ],
            ),
        );
        let candidate = stage.join(&self.c.kit_plugin);
        let Ok(expected_files) = tree_inventory(&candidate, &candidate) else {
            return self.fail(
                "msg.updater_live_cannot_copy_plugin",
                &[("stage", &stage.display().to_string())],
            );
        };
        if !self.install_lock() {
            return 1;
        }
        if !self.keep_prev(&bin) {
            return self.fail(
                "msg.updater_cannot_keep_prev",
                &[
                    ("bin", &bin.display().to_string()),
                    ("bindir", &dir.join("bin").display().to_string()),
                ],
            );
        }
        let engine_existed = bin.exists();
        let hook_existed = self.hook_bin.exists();
        if !self.keep_prev(&self.hook_bin) || !self.save_live_binaries() {
            return self.fail(
                "msg.updater_cannot_keep_prev",
                &[
                    ("bin", &self.hook_bin.display().to_string()),
                    ("bindir", &dir.display().to_string()),
                ],
            );
        }
        let aside = kit.join(format!(
            "{}{}{ts}",
            self.c.kit_bundle,
            self.s.text("updater.kit_pre_update")
        ));
        if fs::rename(&bundle, &aside).is_err() {
            return self.fail(
                "msg.updater_live_cannot_aside",
                &[("bundle", &bundle.display().to_string()), ("kit", &kit_s)],
            );
        }
        if fs::rename(&stage, &bundle).is_err() {
            if fs::rename(&aside, &bundle).is_err() {
                return self.fail("msg.updater_restore_failed", &[]);
            }
            return self.fail(
                "msg.updater_live_cannot_put",
                &[
                    ("stage", &stage.display().to_string()),
                    ("bundle", &bundle.display().to_string()),
                    ("kit", &kit_s),
                ],
            );
        }
        let out = self.tmp.join("golive.out");
        let routine_out = self.tmp.join("transaction.out");
        let runtime_root = bundle.join(&self.c.kit_plugin);
        let deploy =
            self.install_live_roots(new_engine, &bundle, &runtime_root, &routine_out, false);
        if deploy.is_err() {
            self.tail_to_stderr(&routine_out, self.c.excerpt_chars);
        }
        let applied = deploy.is_ok() && self.go_live(&out);

        let exact_files = self.verify_live_tree(&expected_files);
        let doctor_out = self.tmp.join("doctor.out");
        let doctor_ok =
            applied && verify_install(self.s, &bin, &self.kit_plugin_root(), &dir, &doctor_out);
        let verified = exact_files && doctor_ok;
        if !verified {
            self.tail_to_stderr(&out, self.c.excerpt_chars);
            self.tail_to_stderr(&doctor_out, self.c.excerpt_chars);
            let rollback_out = self.tmp.join("undo.out");
            // T-360 item 4: the undo runs on the engine that was installed, against the set-aside tree it loads (the new engine may
            // be the one that cannot load the settings); with no saved engine the new one tries
            let saved = self
                .tmp
                .join(self.prev_of(&bin).file_name().unwrap_or_default());
            let (undo_engine, undo_root) = if engine_existed && saved.is_file() {
                (saved, aside.join(&self.c.kit_plugin))
            } else {
                (new_engine.to_path_buf(), runtime_root.clone())
            };
            self.phase = "golive";
            let roots_restored = self.rollback_live_roots(
                &undo_engine,
                &undo_root,
                deploy.as_ref().unwrap_or_else(|journal| journal),
                &rollback_out,
            );
            if !roots_restored {
                self.tail_to_stderr(&rollback_out, self.c.excerpt_chars);
            }
            let failed = kit.join(format!(
                "{}{}{ts}",
                self.c.kit_bundle,
                self.s.text("updater.kit_failed")
            ));
            let tree_restored = fs::rename(&bundle, &failed)
                .and_then(|()| fs::rename(&aside, &bundle))
                .is_ok();
            if !self.restore_live_binaries(engine_existed, hook_existed)
                || !roots_restored
                || !tree_restored
            {
                return self.fail("msg.updater_restore_failed", &[]);
            }
            return self.fail(
                "msg.updater_live_golive",
                &[
                    ("bundle", &bundle.display().to_string()),
                    ("failed", &failed.display().to_string()),
                    ("log", &log_s),
                    ("kit", &kit_s),
                    ("select", &self.live_select()),
                ],
            );
        }
        let _ = fs::write(
            dir.join(&self.c.installed_file),
            format!(
                "{} {} {} {}\n",
                epoch_s(),
                self.s.text("updater.installed_live"),
                src_label,
                newsha
            ),
        );
        self.record();
        self.clear_failure();
        self.install_unlock();
        let plug_note = if commit.is_empty() {
            String::new()
        } else {
            self.m("msg.updater_plugin_note", &[("commit", commit)])
        };
        self.say(&self.m(
            "msg.updater_live_updated",
            &[
                ("version", &self.smoke_version.clone()),
                ("plugin_note", &plug_note),
                ("aside", &aside.display().to_string()),
            ],
        ));
        self.say(&crate::util::retained_summary(self.s, &self.dir));
        self.restart_daemon();
        0
    }
}

#[cfg(test)]
mod spawn_context_tests {
    use super::refusal_exit;

    /// The role gate's refusal code of a spawned `serve` is told apart from any other exit; an unknown code (0) never matches.
    #[test]
    fn only_the_role_gate_refusal_code_is_a_spawn_context_refusal() {
        let _guard = crate::spawn_guard();
        let plugin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../plugins/anti-hall/engine/defaults");
        let refuse = crate::cfg::Settings::load(&plugin).num("roles.refuse_exit");
        assert_ne!(refuse, 0, "roles.refuse_exit is read from the plugin");
        assert!(refusal_exit(Some(refuse as i32), refuse));
        assert!(!refusal_exit(Some(70), refuse));
        assert!(!refusal_exit(Some(0), refuse));
        assert!(
            !refusal_exit(None, refuse),
            "still running or killed by a signal"
        );
        assert!(
            !refusal_exit(Some(0), 0),
            "no configured code matches nothing"
        );
        // the service-unit keys the update starts the daemon with are read from the plugin's units.toml
        let s = crate::cfg::Settings::load(&plugin);
        for key in [
            "units.label",
            "units.engine_bin_rel",
            "units.launchd_dir",
            "units.plist_suffix",
            "units.systemd_dir",
            "units.unit_name",
        ] {
            assert!(!s.text(key).is_empty(), "{key}");
        }
        assert!(
            !s.list("units.kickstart_launchd").is_empty()
                && !s.list("units.kickstart_systemd").is_empty()
        );
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("exit {refuse}")])
            .status()
            .unwrap();
        assert!(refusal_exit(status.code(), refuse));
    }
}
