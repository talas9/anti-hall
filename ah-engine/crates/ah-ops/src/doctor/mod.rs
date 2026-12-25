//! `ah-engine doctor [--check] [--repair|--fix] [--dry-run] [--migrations-only] [--quiet] [--json]` (D81): the health check and
//! repair of anti-hall, as the Node doctor (`hooks/doctor.js`) does it, from the engine.
//! `--install-check` verifies only release inventory, loadable defaults, libraries and scripted guards, with a guard handler probe and no network probes.
//!
//! Plain `doctor` and `--check` are read-only. `--repair` (alias `--fix`) runs the safe repairs after the diagnostics and
//! `--dry-run` previews them (see [`crate::migrate`]); `--migrations-only` with either prints only the machine-readable report
//! of the stamped migrations and sweeps, the form the repair-on-reload pass uses. The report has the Node doctor's layout and,
//! for every check the engine also makes, its exact finding text, so the two read side by side.
//!
//! What it checks: the platform and versions, that the hook scripts the registry names are on disk, the live behaviour of the
//! guards (each built-in check is run in-process on a crafted payload and must block or allow as the Node guard does; a payload
//! the engine does not decide is reported as a deferral, never as a pass), the statusline configuration and its render, the
//! saved Workflow templates, oh-my-claudecode and the Codex port when present, other plugins' competing hooks and skills, the
//! DevSwarm supervisor section (its files, the four mechanical hooks, the installed unit), orphaned ingest registrations and
//! leaked test-fixture stores, and the repair pass. The explicit `--repair-ingest-orphans`, `--repair-test-stores` and
//! `--repair-resurrected` flags (preview, `--apply` to act) run after the diagnostics, as in the Node doctor.
//!
//! `--logs` lists the recent warn/error entries of the central log (see [`logs`]).
//!
//! The doctor never starts Node: a check the engine does not decide is reported as a warning (a deferral), never a pass.
//!
//! What it does not do yet: the context-footprint measurement, the DevSwarm runtime checks of an active session (liveness
//! verdicts, app-database view, delivery log, wake monitor; the report says so), the default repair rows that install or reap
//! scheduler units, the leaked-unit and other store reports, and the flags `--prune-cache` and `--reclaim-ingest-lock` (each is
//! reported when given; the Node doctor stays in place for them).
mod codex_dead;
mod ctxpct;
mod detect;
mod devswarm;
pub(crate) mod facts;
mod install;
mod install_check;
mod jev;
mod logs;
mod orphans;
mod plugin;
mod render;
mod rotate;
mod runtime;
mod selftest;
mod stores;
mod system;

use crate::checks::jsport::json::{self, J};
use crate::checks::jsport::text::slice16_lossy;
use crate::clidata::Parsed;
use crate::defaults;
use crate::migrate;
use std::path::{Path, PathBuf};

pub use facts::Host;

/// How serious a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// A passing check.
    Ok,
    /// A failing check; drives the exit code.
    Bad,
    /// A warning.
    Warn,
    /// A neutral note that touches no count.
    Info,
}

/// A safe, idempotent repair (never a delete) that `--repair` may apply for a finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// Link an installed command into an existing user bin directory.
    PathLink(PathBuf, PathBuf),
    /// Set the owner execute bit on the engine binary.
    MakeExecutable(PathBuf),
    /// Remove the macOS quarantine attribute from the verified engine binary.
    Unquarantine(PathBuf),
    /// Create the engine state directory (private).
    Mkdir(PathBuf),
    /// Make the state directory private (mode 0700).
    Private(PathBuf),
    /// Add the settings the edited defaults files lack (from the pristine copy, with a backup).
    Heal,
    /// Remove the dead anti-hall entries of a project's Codex hook file (with a backup): the file, then the home directory.
    CodexDead(PathBuf, String),
}

/// The findings of a run, in report order.
#[derive(Debug, Default)]
pub struct Doc {
    sections: Vec<(String, Vec<(Level, String)>)>,
    /// Passing checks.
    pub pass: u64,
    /// Failing checks.
    pub fail: u64,
    /// Warnings.
    pub warn: u64,
}

impl Doc {
    fn head(&mut self, title: &str) {
        self.sections.push((title.to_string(), Vec::new()));
    }

    fn push(&mut self, level: Level, msg: String) {
        if self.sections.is_empty() {
            self.sections.push((String::new(), Vec::new()));
        }
        match level {
            Level::Ok => self.pass += 1,
            Level::Bad => self.fail += 1,
            Level::Warn => self.warn += 1,
            Level::Info => {}
        }
        if let Some(s) = self.sections.last_mut() {
            s.1.push((level, msg));
        }
    }

    fn ok(&mut self, msg: String) {
        self.push(Level::Ok, msg);
    }

    fn bad(&mut self, msg: String) {
        self.push(Level::Bad, msg);
    }

    fn warnl(&mut self, msg: String) {
        self.push(Level::Warn, msg);
    }

    fn infol(&mut self, msg: String) {
        self.push(Level::Info, msg);
    }

    /// The report text between the title and the verdict: each section is a blank line and its heading, then its findings.
    fn body(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        for (title, items) in &self.sections {
            lines.push(format!("\n{title}"));
            for (level, msg) in items {
                let mark = match level {
                    Level::Ok => defaults::text("doctor_msg.row_ok"),
                    Level::Bad => defaults::text("doctor_msg.row_bad"),
                    Level::Warn => defaults::text("doctor_msg.row_warn"),
                    Level::Info => defaults::text("doctor_msg.row_prefix_info"),
                };
                lines.push(format!("  {mark} {msg}"));
            }
        }
        lines.join("\n")
    }

    /// The message of every failing finding.
    fn failures(&self) -> Vec<&str> {
        self.sections.iter().flat_map(|(_, items)| items.iter()).filter(|(l, _)| *l == Level::Bad).map(|(_, m)| m.as_str()).collect()
    }

    /// The one-line verdict.
    fn verdict(&self) -> String {
        if self.fail == 0 {
            let mut v = defaults::render("doctor_msg.verdict_ok", &[("pass", &self.pass)]);
            if self.warn > 0 {
                v.push_str(&defaults::render("doctor_msg.verdict_warn", &[("warn", &self.warn)]));
            }
            v
        } else {
            defaults::render("doctor_msg.verdict_fail", &[("fail", &self.fail), ("pass", &self.pass), ("warn", &self.warn)])
        }
    }

    /// The report as JSON: `{ok, version, pass, fail, warn, sections: [{title, findings: [{level, msg}]}]}`.
    fn to_json(&self, version: &str) -> J {
        let level = |l: &Level| match l {
            Level::Ok => "ok",
            Level::Bad => "bad",
            Level::Warn => "warn",
            Level::Info => "info",
        };
        let sections = self
            .sections
            .iter()
            .map(|(t, items)| {
                let findings = items.iter().map(|(l, m)| J::Obj(vec![("level".into(), J::Str(level(l).into())), ("msg".into(), J::Str(m.clone()))])).collect();
                J::Obj(vec![("title".into(), J::Str(t.clone())), ("findings".into(), J::Arr(findings))])
            })
            .collect();
        J::Obj(vec![
            ("ok".into(), J::Bool(self.fail == 0)),
            ("version".into(), J::Str(version.into())),
            ("pass".into(), J::Num(self.pass as f64)),
            ("fail".into(), J::Num(self.fail as f64)),
            ("warn".into(), J::Num(self.warn as f64)),
            ("sections".into(), J::Arr(sections)),
        ])
    }
}

/// What a run was asked to do.
struct Flags {
    check: bool,
    dry_run: bool,
    repair: bool,
    migrations_only: bool,
    quiet: bool,
    /// The explicit repair flags given, in the order their sections run.
    explicit: Vec<&'static str>,
    /// `--apply`: the explicit repairs act instead of only previewing.
    apply: bool,
    /// `--only <id>`: run just this one repair step (the units heal, or one fix).
    only: Option<String>,
}

fn flags(p: &Parsed) -> Flags {
    let has = |n: &str| p.rest.iter().any(|a| a == n);
    Flags {
        check: has("--check") || has(defaults::text("doctor.install_check_flag")),
        dry_run: has("--dry-run"),
        repair: has("--repair") || has("--fix"),
        migrations_only: has("--migrations-only"),
        quiet: has("--quiet"),
        explicit: defaults::list("doctor.explicit_flags").into_iter().filter(|f| has(f)).collect(),
        apply: has(defaults::text("doctor.apply_flag")),
        only: p.rest.iter().position(|a| a == defaults::text("doctor.repair_only_flag")).and_then(|i| p.rest.get(i + 1)).cloned(),
    }
}

/// The engine the thin client falls back to: `ah-engine` on PATH, used only when the home install is not executable. True (and an info line naming it) when that engine exists, so a PATH-installed engine is not "no engine".
fn path_engine(doc: &mut Doc, ctx: &migrate::Ctx) -> bool {
    let name = defaults::text("doctor.bin_name");
    let home_bin = install::engine_dir(&ctx.home).join(defaults::text("doctor.bin_dir")).join(name);
    if system::which(name, home_bin.parent().map(|p| p.to_string_lossy().into_owned()).as_deref().unwrap_or("")).is_some() {
        return false; // the thin client runs the home install, executable but unusable: nothing else is tried
    }
    let Some(found) = system::which(name, ctx.env.get("PATH").map(String::as_str).unwrap_or("")) else { return false };
    doc.infol(defaults::render("doctor_msg.engine_on_path", &[("path", &found.display())]));
    true
}

/// `process.platform` and `process.arch` as Node names them.
fn node_platform() -> (&'static str, &'static str) {
    let names = defaults::raw("doctor.platform_names");
    let pick = |rust: &'static str| match names.str_field(rust) {
        "" => rust,
        node => node,
    };
    (pick(std::env::consts::OS), pick(std::env::consts::ARCH))
}

/// The plugin root: the flag, else the engine's variable, else the host's.
fn plugin_root(p: &Parsed, env: &std::collections::BTreeMap<String, String>) -> Option<String> {
    let flag = p.rest.iter().position(|a| a == "--plugin-root").and_then(|i| p.rest.get(i + 1)).cloned();
    flag.or_else(|| env.get(defaults::env_name("plugin_root")).cloned())
        .or_else(|| defaults::list("doctor.plugin_root_envs").iter().find_map(|k| env.get(*k).cloned()))
        .filter(|r| !r.is_empty())
        .or_else(rootless_root)
}

/// The root the engine's own defaults load finds with no flag or variable (snapshot-cache root, install record, dev checkout).
fn rootless_root() -> Option<String> {
    let cached = crate::bootstrap::cache_path().as_deref().and_then(crate::defaults::cache_root);
    crate::bootstrap::locate_root(cached.as_deref()).map(|r| r.to_string_lossy().into_owned())
}

fn hooks_section(doc: &mut Doc, root: &Path) {
    doc.head(defaults::text("doctor_msg.head_hooks"));
    let hooks = root.join(defaults::text("doctor.hooks_dir"));
    let read = |name: &str| -> Result<J, String> {
        let path = hooks.join(name);
        let text = migrate::read_text(&path).map_err(|e| migrate::node_err(&e, "open", &path))?;
        migrate::parse_json(&text).ok_or_else(|| defaults::render("doctor_msg.not_json", &[("file", &name)]))
    };
    let parsed = read(defaults::text("doctor.hooks_json")).and_then(|_| read(defaults::text("doctor.hooks_registry")));
    let registry = match parsed {
        Ok(r) => r,
        Err(e) => {
            doc.bad(defaults::render("doctor_msg.hooks_invalid", &[("error", &e)]));
            return;
        }
    };
    let re = crate::checks::lit_re(defaults::text("doctor.script_re"));
    let text = json::stringify(&registry);
    let mut scripts: Vec<String> = Vec::new();
    for m in re.find_iter(&text) {
        if !scripts.iter().any(|s| s == m.as_str()) {
            scripts.push(m.as_str().to_string());
        }
    }
    doc.ok(defaults::render("doctor_msg.hooks_valid", &[("n", &scripts.len())]));
    // the registry's commands run the scripts from the Node tree beside the plugin (`nodeback.node_dir`), so a script counts as present there too
    let node_hooks = root.join(defaults::text("nodeback.node_dir")).join(defaults::text("doctor.hooks_dir"));
    for f in scripts {
        if hooks.join(&f).exists() || node_hooks.join(&f).exists() {
            doc.ok(defaults::render("doctor_msg.hook_present", &[("file", &f)]));
        } else {
            doc.bad(defaults::render("doctor_msg.hook_missing", &[("file", &f)]));
        }
    }
}

/// The Statusline section. Whether a statusLine that is not the retired Node form is configured (the render check follows only then).
fn statusline_section(doc: &mut Doc, ctx: &migrate::Ctx, home: &str, cwd: &str) -> bool {
    doc.head(defaults::text("doctor_msg.head_statusline"));
    for scope in defaults::raw("doctor.statusline_scopes").as_array().unwrap_or_default() {
        let base = if scope.get("home").and_then(defaults::V::as_bool).unwrap_or(false) { home } else { cwd };
        let file = Path::new(base).join(scope.str_field("file"));
        let Some(settings) = migrate::read_json_note(ctx, &file) else { continue };
        let Some(J::Str(cmd)) = settings.get("statusLine").and_then(|s| s.get("command")).filter(|c| migrate::j_truthy(Some(c))) else { continue };
        let label = scope.str_field("label");
        if cmd.contains(defaults::text("doctor.statusline_marker")) {
            doc.warnl(defaults::render("doctor_msg.statusline_installed", &[("label", &label)]));
            return false;
        }
        let shown = slice16_lossy(cmd, defaults::num("doctor.statusline_shown") as usize);
        doc.ok(defaults::render("doctor_msg.statusline_set", &[("label", &label), ("command", &shown)]));
        return true;
    }
    doc.infol(defaults::text("doctor_msg.statusline_none").to_string());
    false
}

/// The action audit: what the acting features did, their failure and mistake rates, and ledger keys left in doubt. Shown only
/// when there is something to show; read-only.
fn audit_section(doc: &mut Doc) {
    if !defaults::raw("devswarm_act.audit_enabled").as_bool().unwrap_or(false) {
        return;
    }
    let days = defaults::num("devswarm_act.audit_default_days");
    let a = crate::dsact::audit::collect(&crate::paths::dir(), crate::health::now_ms() as i64, days);
    if !crate::dsact::audit::has_data(&a) {
        return;
    }
    doc.head(defaults::text("doctor_msg.head_audit"));
    for (level, text) in crate::dsact::audit::findings(&a) {
        if level == "warn" { doc.warnl(text) } else { doc.ok(text) }
    }
}

/// The install record against the host (#1282 R10, #1272): a Claude plugin update moves the versioned plugin folder, so the record goes
/// stale and the role gate fails closed (`role_gate_installed_root{outcome=stale_record}`); a missing record, an old record with no
/// manifest pin and a pin that no longer matches fail closed the same way. Each warning tells the owner to run the update in a
/// terminal; nothing is repaired here.
fn install_record_line(doc: &mut Doc) {
    use crate::bootstrap::{Installed, StaleWhy};
    let key = match crate::bootstrap::owner_installed_why() {
        (Installed::Trusted(_), _) => return,
        (Installed::NoRecord, _) => "doctor_msg.install_record_missing",
        (Installed::Stale, Some(StaleWhy::NoPin)) => "doctor_msg.install_record_nopin",
        (Installed::Stale, Some(StaleWhy::Manifest)) => "doctor_msg.install_record_manifest",
        (Installed::Stale, _) => "doctor_msg.install_record_stale",
    };
    doc.warnl(defaults::text(key).to_string());
}

/// The entry-path audit's summary line (`ah-engine audit entry-paths` has the table): a warning when the plugin tree or the machine has a
/// js/sh/wrong-entry leftover, an ok line otherwise.
fn entry_paths_section(doc: &mut Doc, root: Option<&Path>, home: &str) {
    let Some(root) = root else { return };
    doc.head(defaults::text("entry_audit_msg.doctor_head"));
    match crate::audit::doctor_line(root, Path::new(home)) {
        Some(line) => doc.warnl(line),
        None => doc.ok(defaults::text("entry_audit_msg.doctor_clean").to_string()),
    }
}

fn workflows_section(doc: &mut Doc, ctx: &migrate::Ctx, home: &str, cwd: &str) {
    doc.head(defaults::text("doctor_msg.head_workflows"));
    let patterns: Vec<regex::Regex> = defaults::list("doctor.workflow_patterns").iter().map(|p| crate::checks::lit_re(p)).collect();
    let rel = defaults::text("doctor.workflow_dir");
    let mut found: Vec<String> = Vec::new();
    for base in [home, cwd] {
        let dir: PathBuf = Path::new(base).join(rel);
        let names = match migrate::read_dir_sorted(&dir) {
            Ok(n) => n,
            Err(e) => {
                ctx.io_note("scandir", &dir, &e);
                Vec::new()
            }
        };
        for name in names {
            if patterns.iter().any(|re| re.is_match(&name)) {
                found.push(dir.join(&name).to_string_lossy().into_owned());
            }
        }
    }
    if found.is_empty() {
        doc.warnl(defaults::text("doctor_msg.workflow_missing").to_string());
    } else {
        doc.ok(defaults::render("doctor_msg.workflow_found", &[("files", &found.join(", "))]));
    }
}

/// Apply (or, in a dry run, only describe) one safe repair; the row says what was done.
fn apply_fix(fix: &Fix, dry: bool, root: Option<&Path>) -> (&'static str, Result<String, String>) {
    use std::os::unix::fs::PermissionsExt;
    let add_mode = |p: &Path, add: u32| -> std::io::Result<()> {
        let cur = std::fs::metadata(p)?.permissions().mode();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(cur | add))
    };
    match fix {
        Fix::PathLink(source, link) => {
            let msg = link.display().to_string();
            let result = if dry { Ok(msg) } else { std::os::unix::fs::symlink(source, link).map(|()| msg).map_err(|e| e.to_string()) };
            (defaults::raw("doctor.fix_ids").str_field("link"), result)
        }
        Fix::MakeExecutable(p) => {
            let id = defaults::raw("doctor.fix_ids").str_field("exec");
            let msg = defaults::render("doctor_msg.fix_exec", &[("path", &p.display())]);
            (id, if dry { Ok(msg) } else { add_mode(p, defaults::num("doctor.owner_exec_bit") as u32).map(|()| msg).map_err(|e| e.to_string()) })
        }
        Fix::Unquarantine(p) => {
            let msg = defaults::render("doctor_msg.fix_quarantine", &[("path", &p.display())]);
            (
                defaults::raw("doctor.fix_ids").str_field("quarantine"),
                if dry { Ok(msg) } else { facts::clear_quarantine(p).map(|()| msg).map_err(|e| e.to_string()) },
            )
        }
        Fix::Mkdir(p) => {
            let msg = defaults::render("doctor_msg.fix_mkdir", &[("dir", &p.display())]);
            (
                defaults::raw("doctor.fix_ids").str_field("mkdir"),
                if dry { Ok(msg) } else { crate::limits::ensure_private_dir(p).map(|()| msg).map_err(|e| e.to_string()) },
            )
        }
        Fix::Private(p) => {
            let msg = defaults::render("doctor_msg.fix_private", &[("dir", &p.display())]);
            (
                defaults::raw("doctor.fix_ids").str_field("private"),
                if dry { Ok(msg) } else { crate::limits::ensure_private_dir(p).map(|()| msg).map_err(|e| e.to_string()) },
            )
        }
        Fix::CodexDead(file, home) => {
            let id = defaults::raw("doctor.fix_ids").str_field("codex_dead");
            let done = codex_dead::clean(file, home, dry);
            (id, done.map(|n| defaults::render("doctor_msg.fix_codex_dead", &[("n", &n), ("file", &file.display())])))
        }
        Fix::Heal => {
            let id = defaults::raw("doctor.fix_ids").str_field("heal");
            let (Some(r), Some(report)) = (root.map(Path::to_path_buf).or_else(defaults::root), defaults::load_report()) else {
                return (id, Err(defaults::text("doctor_msg.fix_heal_nothing").to_string()));
            };
            if dry {
                return (id, Ok(defaults::render("doctor_msg.fix_heal_dry", &[("n", &report.missing.len())])));
            }
            let done = defaults::heal(&r, &report, false);
            let lines: Vec<String> = done.iter().map(|h| defaults::heal_line(h).2).collect();
            let failed = done.iter().any(|h| matches!(h, defaults::Healed::Failed { .. }));
            (id, if failed { Err(lines.join("; ")) } else { Ok(lines.join("; ")) })
        }
    }
}

/// The ids of every repair step `--only` accepts: the fixes and the units heal.
fn repair_ids() -> Vec<&'static str> {
    let fixes = defaults::raw("doctor.fix_ids").as_table().unwrap_or_default().iter().filter_map(|(_, v)| v.as_str());
    fixes.chain([defaults::text("units.doctor_id")]).collect()
}

fn repair_section(doc: &mut Doc, ctx: &migrate::Ctx, f: &Flags, fixes: &[Fix], root: Option<&Path>) {
    doc.head(defaults::text(if f.dry_run { "doctor_msg.repair_heading_dry" } else { "doctor_msg.repair_heading" }));
    // `--only <id>`: one step, so no migration rows and no sweep run
    let only = f.only.as_deref();
    let rows = if only.is_some() { Vec::new() } else { migrate::run(ctx) };
    crate::telemetry::emit::add_items(rows.iter().filter(|r| r.status == "fixed").count() as u64);
    let mut done = 0u64;
    let mut seen: Vec<&Fix> = Vec::new();
    let mut matched = false;
    for fix in fixes {
        if seen.contains(&fix) || only.is_some_and(|id| apply_fix(fix, true, root).0 != id) {
            continue;
        }
        matched = true;
        seen.push(fix);
        let (id, outcome) = apply_fix(fix, f.dry_run, root);
        match outcome {
            Ok(msg) if f.dry_run => doc.infol(defaults::render("doctor_msg.repair_would", &[("id", &id), ("msg", &msg)])),
            Ok(msg) => {
                done += 1;
                doc.ok(defaults::render("doctor_msg.repair_fixed", &[("id", &id), ("msg", &msg)]));
            }
            Err(e) => doc.bad(defaults::render("doctor_msg.repair_failed", &[("id", &id), ("msg", &e)])),
        }
    }
    // the legacy sweep (old install files and artefacts moved aside, state migrations): fail-open, idempotent, never deletes
    let swept = if only.is_some() { Default::default() } else { crate::operator::sweep::for_doctor(f.dry_run, &mut |l| doc.infol(l)) };
    done += (swept.files + swept.legacy + swept.migrated) as u64;
    crate::telemetry::emit::add_items(done);
    let units = if only.is_none_or(|id| id == defaults::text("units.doctor_id")) { crate::setup::units::heal_changes(f.dry_run) } else { None };
    if let Some(id) = only
        && !matched
        && units.is_none()
    {
        doc.infol(defaults::render("doctor_msg.repair_only_none", &[("id", &id), ("ids", &repair_ids().join(", "))]));
    } else if rows.is_empty() && fixes.is_empty() && units.is_none() && swept.files + swept.legacy + swept.migrated == 0 && doc.fail == 0 {
        doc.infol(defaults::text("doctor_msg.repair_none").to_string());
    }
    for r in &rows {
        let args: &[(&str, &dyn std::fmt::Display)] = &[("id", &r.id), ("msg", &r.msg)];
        match r.status.as_str() {
            "fixed" => doc.ok(defaults::render("doctor_msg.repair_fixed", args)),
            "failed" => doc.bad(defaults::render("doctor_msg.repair_failed", args)),
            "gated" => doc.warnl(defaults::render("doctor_msg.repair_gated", args)),
            _ => doc.infol(defaults::render("doctor_msg.repair_skipped", args)),
        }
    }
    if let Some(u) = units {
        let (id, msg) = (defaults::text("units.doctor_id"), u.to_text());
        let args: &[(&str, &dyn std::fmt::Display)] = &[("id", &id), ("msg", &msg)];
        if u.failed {
            doc.bad(defaults::render("doctor_msg.repair_failed", args));
        } else if f.dry_run {
            doc.infol(defaults::render("doctor_msg.repair_would", args));
        } else {
            doc.ok(defaults::render("doctor_msg.repair_fixed", args));
        }
    }
}

/// The sections of the explicit repair flags (`--repair-ingest-orphans`, `--repair-test-stores`, `--repair-resurrected`), each a
/// preview unless `--apply` is given. They run after the diagnostics and end the report, as the Node doctor's do.
fn explicit_sections(doc: &mut Doc, ctx: &migrate::Ctx, f: &Flags) {
    for flag in &f.explicit {
        let (title, rows, retire) = match *flag {
            "--repair-ingest-orphans" => ("doctor_msg.repair_title_orphans", orphans::repair(ctx, f.apply), "doctor_msg.explicit_unloaded"),
            "--repair-test-stores" => ("doctor_msg.repair_title_stores", stores::repair_test_stores(ctx, f.apply), "doctor_msg.explicit_moved"),
            _ => ("doctor_msg.repair_title_resurrected", stores::repair_resurrected(ctx), "doctor_msg.explicit_retired"),
        };
        let mode = defaults::text(if f.apply { "doctor_msg.repair_mode_apply" } else { "doctor_msg.repair_mode_dry" });
        doc.head(&defaults::render("doctor_msg.repair_head_explicit", &[("title", &defaults::text(title)), ("mode", &mode), ("flag", flag)]));
        if rows.is_empty() && doc.fail == 0 {
            doc.infol(defaults::text("doctor_msg.explicit_nothing").to_string());
        }
        for (id, status, msg) in rows {
            let label = format!("[{id}] {msg}");
            match status {
                "fixed" => doc.ok(format!("{}{label}", defaults::text(retire))),
                "failed" => doc.bad(format!("{}{label}", defaults::text("doctor_msg.explicit_failed"))),
                "gated" => doc.warnl(format!("{}{label}", defaults::text("doctor_msg.explicit_gated"))),
                _ => doc.infol(format!("{}{label}", defaults::text("doctor_msg.explicit_skipped"))),
            }
        }
    }
}

/// The `doctor` command.
pub fn run_doctor(p: &Parsed) -> i32 {
    let f = flags(p);
    let do_repair = (f.repair || f.dry_run) && !f.check && f.explicit.is_empty();
    if f.migrations_only && do_repair {
        let forwarded = Parsed { command: "migrate".into(), json: true, rest: p.rest.clone(), raw: p.rest.clone() };
        return migrate::cli::run_migrate(&forwarded);
    }
    if !do_repair {
        // a check reads and reports; the guards it exercises in-process must not leave telemetry (that would create the state directory)
        crate::telemetry::emit::set_read_only();
    }
    let (ctx, _) = match migrate::cli::context(p) {
        Ok(c) => c,
        Err(e) => return no_context(p, &e),
    };
    let root = plugin_root(p, &ctx.env);
    let root_path = root.as_deref().map(Path::new);
    // the flag/variable root fed `ctx`; the root the doctor resolved itself (install record, snapshot cache) names the plugin version too
    let mut ctx = ctx;
    if ctx.version.is_none() {
        ctx.version = root.as_deref().and_then(|r| migrate::plugin_version(&ctx, r));
    }
    let version = ctx.version.clone().unwrap_or_else(|| defaults::text("doctor_msg.unknown_version").to_string());
    let mut doc = Doc::default();
    if p.rest.iter().any(|a| a == defaults::text("doctor.install_check_flag")) {
        install_check::run(&mut doc, &ctx, root_path);
        return print_doc(p, &f, &doc, &version);
    }
    let mut fixes: Vec<Fix> = Vec::new();
    let host = Host::detect();
    let uid = crate::limits::uid();

    doc.head(defaults::text("doctor_msg.head_environment"));
    let (platform, arch) = node_platform();
    doc.ok(defaults::render("doctor_msg.platform", &[("platform", &platform), ("arch", &arch)]));
    if root.is_some() {
        doc.ok(defaults::render("doctor_msg.plugin_version", &[("version", &version)]));
        if let Some(v) = ctx.version.as_deref() {
            // only the pairs this process can see (plugin and engine): the hook client and dashboard versions are in `status --json` compat
            let report = crate::compat::report(v, "", "", "");
            let bad = crate::compat::mismatches(&report);
            if bad.is_empty() {
                let checked = report["pairs"].as_array().map_or(0, |a| a.iter().filter(|r| r["state"] != defaults::text("compat.state_unknown")).count());
                doc.ok(defaults::render("compat.msg_ok", &[("count", &checked)]));
            }
            for line in bad {
                doc.warnl(line);
            }
        }
    } else {
        doc.warnl(defaults::text("doctor_msg.no_plugin_root").to_string());
    }
    runtime::daemon_section(&mut doc, &ctx.home, root_path);
    let engine_usable = install::section(&mut doc, &mut fixes, &ctx, root_path, &host) || path_engine(&mut doc, &ctx);
    runtime::state_section(&mut doc, &mut fixes, uid);
    let state = ctx
        .env
        .get(defaults::env_name("dir"))
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(&ctx.home).join(defaults::text("paths.base_dir")).join(defaults::text("paths.state_dir")));
    doc.head(defaults::text("doctor_msg.head_retired"));
    doc.infol(crate::operator::sweep::retained_summary(&state));
    plugin::config_section(&mut doc, &mut fixes, &ctx);
    detect::stray_submodule_state(&mut doc, &ctx);
    plugin::registry_section(&mut doc, &ctx, root_path, &version);
    install_record_line(&mut doc);
    for flag in defaults::list("doctor.unhandled_flags") {
        if p.rest.iter().any(|a| a == flag) {
            if doc.sections.last().is_none_or(|s| s.0 != defaults::text("doctor_msg.head_unhandled")) {
                doc.head(defaults::text("doctor_msg.head_unhandled"));
            }
            doc.warnl(defaults::render("doctor_msg.unhandled_flag", &[("flag", &flag)]));
        }
    }
    if let Some(r) = root_path {
        hooks_section(&mut doc, r);
        plugin::thin_section(&mut doc, r);
    }
    system::environment_section(&mut doc, &ctx, engine_usable, uid);
    system::claude_section(&mut doc, &ctx);
    system::logs_section(&mut doc);
    system::witness_section(&mut doc, &ctx);
    doc.head(defaults::text("doctor_msg.head_guards"));
    selftest::run(&mut doc, &ctx, root.as_deref(), &version);
    // the render check needs a statusLine that runs `ah-hook statusline`; the installer is retired, so none configured is the normal state
    if statusline_section(&mut doc, &ctx, &ctx.home, &ctx.cwd) {
        render::statusline_render(&mut doc, &ctx, root_path);
    } else {
        crate::metrics::bump_shared("doctor_statusline_skipped", &[]);
    }
    ctxpct::check(&mut doc, &ctx.home);
    rotate::section(&mut doc, &ctx);
    devswarm::section(&mut doc, &ctx, root_path);
    system::harness_section(&mut doc);
    let omc = detect::omc_section(&mut doc, &ctx);
    let absent: Vec<&str> = [omc, detect::codex_section(&mut doc, &mut fixes, &ctx, root_path)].into_iter().flatten().collect();
    if !absent.is_empty() {
        doc.head(defaults::text("doctor_msg.head_integrations"));
        for note in absent {
            doc.infol(note.to_string());
        }
    }
    detect::omc_text_section(&mut doc, &ctx);
    detect::usage_section(&mut doc, &ctx);
    detect::stale_lib_overrides_section(&mut doc, &ctx);
    workflows_section(&mut doc, &ctx, &ctx.home, &ctx.cwd);
    detect::foreign_section(&mut doc, &ctx, root_path);
    if p.rest.iter().any(|a| a == defaults::text("doctor.logs_flag")) {
        logs::section(&mut doc, &ctx);
    }
    audit_section(&mut doc);
    entry_paths_section(&mut doc, root_path, &ctx.home);
    jev::section(&mut doc, Path::new(&ctx.home), &ctx.env);
    if do_repair {
        repair_section(&mut doc, &ctx, &f, &fixes, root_path);
    } else if !f.check && f.explicit.is_empty() {
        doc.head(defaults::text("doctor_msg.repair_heading"));
        doc.infol(defaults::text("doctor_msg.repair_read_only").to_string());
    }
    orphans::detect_section(&mut doc, &ctx);
    stores::detect_section(&mut doc, &ctx);
    explicit_sections(&mut doc, &ctx, &f);

    for n in ctx.take_notes() {
        eprintln!("{}", defaults::render("migrate_msg.note_line", &[("note", &n)]));
    }
    print_doc(p, &f, &doc, &version)
}

fn print_doc(p: &Parsed, f: &Flags, doc: &Doc, version: &str) -> i32 {
    let verdict = doc.verdict();
    if p.json {
        println!("{}", json::stringify(&doc.to_json(version)));
    } else {
        if !f.quiet {
            println!("{}", defaults::render("doctor_msg.title", &[("version", &version)]));
            println!("{}\n", doc.body());
        }
        if f.quiet {
            // the verdict alone would say "N failure(s)" and not which: name each failing check
            for m in doc.failures() {
                println!("  {} {m}", defaults::text("doctor_msg.row_bad"));
            }
        }
        println!("{verdict}");
    }
    i32::from(doc.fail != 0)
}

/// The run cannot even build its context (HOME unset, no working directory): report that as a diagnosis, not a bare error.
fn no_context(p: &Parsed, why: &str) -> i32 {
    let mut doc = Doc::default();
    doc.head(defaults::text("doctor_msg.head_environment"));
    doc.bad(if why == defaults::text("migrate_msg.no_home") { defaults::text("doctor_msg.home_unset").to_string() } else { why.to_string() });
    if p.json {
        println!("{}", json::stringify(&doc.to_json(&crate::version())));
    } else {
        println!("{}", defaults::render("doctor_msg.title", &[("version", &crate::version())]));
        println!("{}\n", doc.body());
        println!("{}", doc.verdict());
    }
    1
}

/// `doctor` when the engine's defaults cannot be loaded at all: nothing the engine can say comes from settings, so the thin client's
/// built-in diagnosis (`ah-hook doctor --builtin`, its own texts) gives the diagnosis. `err` is why the load failed.
pub fn degraded(p: &Parsed, err: &str) -> i32 {
    let root = p
        .rest
        .iter()
        .position(|a| a == "--plugin-root")
        .and_then(|i| p.rest.get(i + 1))
        .map(PathBuf::from)
        .or_else(crate::bootstrap::env_root)
        .filter(|r| r.is_dir());
    let client = std::env::var_os(crate::bootstrap::HOME_ENV).map(|h| PathBuf::from(h).join(crate::bootstrap::CLIENT_REL)).filter(|c| c.is_file());
    eprintln!("ah-engine: defaults unavailable: {err}");
    let (Some(c), Some(root)) = (client, root) else { return 70 };
    let mut cmd = std::process::Command::new(c);
    cmd.arg(crate::bootstrap::CLIENT_ROOT_ARG).arg(&root).args(crate::bootstrap::CLIENT_DOCTOR_ARGS);
    // the flags of the call (not the plugin root and its value, which the client already got)
    let mut rest = p.rest.iter();
    while let Some(a) = rest.next() {
        if a == crate::bootstrap::CLIENT_ROOT_ARG {
            rest.next();
        } else if a.starts_with("--") {
            cmd.arg(a);
        }
    }
    cmd.env(crate::bootstrap::ROOT_ENVS[0], &root);
    cmd.env(crate::bootstrap::DEFAULTS_ERROR_ENV, err.split_whitespace().collect::<Vec<_>>().join(" "));
    // Successful fallback diagnostics cannot turn unavailable defaults into a passing integrity check.
    cmd.status().map_or(70, |s| s.code().filter(|_| !s.success()).unwrap_or(70))
}
