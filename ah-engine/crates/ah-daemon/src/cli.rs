//! The command line (D50, D53): one registry of commands, every one accepting `--json`.
//!
//! Why a registry: the generated reference, the usage text and the future command-guard allowlist all need the list of
//! commands and whether each one changes state. The data (summary, arguments, `read_only`, status) is in
//! `defaults/commands.toml`; the handlers are here. A test keeps the two in step, so a command cannot exist without
//! documentation or be documented without existing.
pub use crate::clidata::{Parsed, human};
use crate::{client, daemon, defaults, docs, health};
use serde_json::{Value, json};

/// A command's shipped metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandInfo {
    /// The command word.
    pub name: String,
    /// Argument synopsis.
    pub args: String,
    /// True when the command never changes state.
    pub read_only: bool,
    /// For a command that changes state only in some forms: the first arguments (`""` = none) whose runs are read-only.
    pub read_only_args: Vec<String>,
    /// For a command that changes state only in some forms: the flags whose presence makes a run read-only (`mesh ... --db`).
    pub read_only_flags: Vec<String>,
    /// `implemented` or `planned (D-n)`.
    pub status: String,
    /// What it does.
    pub doc: String,
}

type Handler = fn(&Parsed) -> i32;

/// The handlers, by command word. Planned commands are not listed here: they are in the defaults only.
fn handlers() -> &'static [(&'static str, Handler)] {
    &[
        ("serve", cmd_serve),
        ("hook", cmd_hook),
        ("status", cmd_status),
        ("metrics", cmd_metrics),
        ("impact", cmd_impact),
        ("telemetry", cmd_telemetry),
        ("docs", cmd_docs),
        ("check", cmd_check),
        ("gen-hooks", cmd_gen_hooks),
        ("version", cmd_version),
        ("capacity-hashes", crate::dispatch::cmd_capacity_hashes),
        ("ctl", cmd_ctl),
        ("diag", cmd_diag),
        ("stop", cmd_stop),
        ("reset", cmd_reset),
        ("proj", cmd_proj),
        ("maintain", cmd_maintain),
        ("backup", cmd_backup),
        ("restore", cmd_restore),
        ("config", cmd_config),
        ("schedule", cmd_schedule),
        ("agents", cmd_agents),
        ("agent_tick", cmd_agent_tick),
        ("jev", crate::jev::cli::run_cmd),
        ("jev_sweep", cmd_jev_sweep),
        ("gh", crate::ghrt::run_cmd),
        ("gh_poll", crate::ghrt::run_poll),
        ("migrate", crate::migrate::cli::run_migrate),
        ("doctor", crate::doctor::run_doctor),
        ("jev-setup", crate::setup::cmd_jev_setup),
        ("capability-scan", crate::setup::cmd_capability_scan),
        ("harvest", crate::setup::cmd_harvest),
        ("briefing", crate::setup::cmd_briefing),
        ("mesh", crate::mesh::run_cmd),
        ("settings", crate::ops::cmd_settings),
        ("defect", crate::ops::cmd_defect),
        ("jev-report", crate::ops::jevreport::run_cmd),
        ("auto-handover-config", crate::ops::cmd_auto_handover_config),
        ("dispatch-report", crate::ops::cmd_dispatch_report),
        ("finding-dedup", crate::ops::cmd_finding_dedup),
        ("coordinator-work-baseline", crate::ops::cmd_coordinator_work_baseline),
        ("statusline", crate::ops::cmd_statusline),
        ("phase", crate::ops::cmd_phase),
        ("afk", crate::ops::afk::cmd_afk),
        ("back", crate::ops::afk::cmd_back),
        ("shadow-run", crate::nodeback::cmd_shadow_run),
        ("shadow-compare", crate::nodeback::report::run),
        ("fallback", crate::nodeback::fallback::run),
        ("install-statusline", crate::ops::cmd_install_statusline),
        ("uninstall-statusline", crate::ops::cmd_uninstall_statusline),
        ("update", crate::operator::update::run),
        ("engine-update", crate::operator::engine_update::run),
        ("post-update-check", crate::operator::post_update::run),
        ("install-codex", crate::operator::install_codex::run),
        ("codex-limit-status", crate::ops::cmd_codex_limit_status),
        ("codex-activate", crate::ops::cmd_codex_activate),
        ("handovers", crate::handovers::run_cmd),
        ("devswarm", cmd_devswarm),
        ("web", crate::webcli::run_cmd),
        ("refresh", crate::refresh::run_cmd),
        ("auto-rotate", crate::autorotate::run_cmd),
        ("units", crate::setup::units::cmd_units),
        ("mcp-reaper", crate::checks::mcp_reaper::run_cmd),
        ("account-usage", crate::checks::account_usage::run_cmd),
        ("folder-size", crate::checks::folder_size::run_cmd),
        ("describe", crate::web::cmd_describe),
        ("query", crate::web::cmd_query),
        ("proc", crate::web::actions::run_proc),
        ("audit", crate::audit::run_cmd),
        ("harness", cmd_harness),
        ("workspace", cmd_workspace),
    ]
}

/// `agents ...`: a stop that is about an Orca chat (T-1174) is answered here, because the agents crate cannot call the ops crate; every
/// other call goes to the agents command unchanged.
fn cmd_agents(p: &Parsed) -> i32 {
    crate::autorotate::force_stop::routed(p).unwrap_or_else(|| crate::agents::run_cmd(p))
}

/// `workspace <list|info|archive|unarchive|ps>`: the harness-neutral workspace ops (crate ah-harness).
fn cmd_workspace(p: &Parsed) -> i32 {
    // the generic mesh verbs of the old `devswarm` command (data: workspace.forward_verbs) run the same code under this name
    if p.rest.first().is_some_and(|v| defaults::list("workspace.forward_verbs").contains(&v.as_str())) {
        return crate::dswire::cli::run(p);
    }
    if p.rest.first().map(String::as_str) == Some(defaults::text("workspace.orders_verb")) {
        return crate::agents::closing::run_cmd(p.json);
    }
    let func = defaults::text("harness.record_derive_fn");
    crate::harness::wscli::run(&p.rest, p.json, &|script, input| crate::scriptrun::call_fn(script, func, input), &crate::agents::closing::at_work)
}

/// `devswarm <verb>`: the DevSwarm realtime state and the hivecontrol verbs; a generic verb under this spelling still runs, with a
/// one-line notice on stderr that it is now `workspace <verb>`.
fn cmd_devswarm(p: &Parsed) -> i32 {
    if let Some(verb) = p.rest.first().filter(|v| defaults::list("workspace.forward_verbs").contains(&v.as_str())) {
        eprintln!("{}", defaults::render("workspace.msg_devswarm_deprecated", &[("verb", verb)]));
    }
    crate::dswire::cli::run(p)
}

/// `harness <status|ops|trust <name>>`: the host-orchestrator seam (crate ah-harness).
fn cmd_harness(p: &Parsed) -> i32 {
    crate::harness::cli::run(&p.rest, p.json)
}

/// Every command in the shipped registry data, in file order.
pub fn commands() -> Vec<CommandInfo> {
    defaults::with_prefix("cmd.")
        .iter()
        .map(|e| CommandInfo {
            name: e.key["cmd.".len()..].to_string(),
            args: e.value.str_field("args").to_string(),
            read_only: e.value.get("read_only").and_then(defaults::V::as_bool).unwrap_or(false),
            read_only_args: e.value.get("read_only_args").map(|v| v.strings().into_iter().map(str::to_string).collect()).unwrap_or_default(),
            read_only_flags: e.value.get("read_only_flags").map(|v| v.strings().into_iter().map(str::to_string).collect()).unwrap_or_default(),
            status: e.value.str_field("status").to_string(),
            doc: e.doc.to_string(),
        })
        .collect()
}

/// Split `--json` out of the arguments (after the program name).
pub fn parse(args: &[String]) -> Parsed {
    let json = args.iter().any(|a| a == "--json");
    let mut rest: Vec<String> = args.iter().filter(|a| *a != "--json").cloned().collect();
    let command = if rest.is_empty() { String::new() } else { rest.remove(0) };
    let raw = args.iter().position(|a| a != "--json").map(|i| args[i + 1..].to_vec()).unwrap_or_default();
    Parsed { command, json, rest, raw }
}

/// Print `text`, or `value` as one JSON line when `--json` was given.
fn emit(p: &Parsed, text: String, value: Value) {
    if p.json {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

/// A flag's value: the word after `--<name>`.
fn flag(p: &Parsed, name: &str) -> String {
    let f = format!("--{name}");
    p.rest.iter().position(|a| *a == f).and_then(|i| p.rest.get(i + 1)).cloned().unwrap_or_default()
}

/// Whether `args` ask for the usage: one of `cli.help_flags` before a bare `--` (what follows `--` belongs to the command).
fn asks_for_help(args: &[String]) -> bool {
    let flags = defaults::list("cli.help_flags");
    args.iter().take_while(|a| *a != "--").any(|a| flags.contains(&a.as_str()))
}

fn read_only_form(info: &CommandInfo, args: &[String]) -> bool {
    // Some commands list reporting options as read-only forms. Their values are not subcommands.
    let first = args.first().filter(|a| info.read_only_args.contains(a)).or_else(|| args.iter().find(|a| !a.starts_with("--"))).map_or("", String::as_str);
    info.read_only || info.read_only_args.iter().any(|a| a == first) || info.read_only_flags.iter().any(|f| args.contains(f))
}

/// Run the command line (arguments after the program name); returns the process exit code.
pub fn run(args: &[String]) -> i32 {
    let mut p = parse(args);
    if p.command == "--version" {
        p.command = "version".into();
    }
    // the registry itself is a shipped table, so the defaults are loaded first. The thin hook client reads the daemon's snapshot
    // cache (parsing the plugin's files per call would double its start-up, D17); everything else reads the files.
    let hook = p.command == "hook";
    // the version is a build fact, not a setting: it answers before (and without) any defaults, so a smoke test needs no plugin root
    if p.command == "version" {
        defaults::use_cache();
        let v = if defaults::init().is_ok() { crate::version() } else { crate::build_version().to_string() };
        emit(
            &p,
            v.clone(),
            json!({"version": v, "features": crate::FEATURES, "compat": {"plugin_min": crate::compat::PLUGIN_MIN, "hook_min": crate::compat::HOOK_MIN, "web_min": crate::compat::WEB_MIN}}),
        );
        return 0;
    }
    // an explicit `--plugin-root <dir>` decides which plugin's files are read, before anything is loaded
    if let Some(root) = p.rest.iter().position(|a| a == "--plugin-root").and_then(|i| p.rest.get(i + 1)).filter(|r| !r.is_empty()) {
        crate::bootstrap::set_root_flag(std::path::PathBuf::from(root));
    }
    // T-360: an updater's rollback of an install that never saved its copy has nothing to undo; answered before (and without) the
    // settings, so an engine that cannot load this plugin's defaults does not turn it into a false restore failure
    if ah_ops::operator::routine::nothing_to_undo(&p) {
        let dir = p.rest.iter().position(|a| a == ah_ops::operator::routine::undo_words().deploy).and_then(|i| p.rest.get(i + 1)).cloned().unwrap_or_default();
        // the settings' line when they load and still ship it (an older plugin may not); else the words alone
        let line = if defaults::init().is_ok() && defaults::has("routine.msg_nothing_to_undo") {
            defaults::render("routine.msg_nothing_to_undo", &[("dir", &dir)])
        } else {
            format!("{}: {dir}", ah_ops::operator::routine::undo_line_words())
        };
        println!("{line}");
        return 0;
    }
    // T-360: a hand-off's lock and stage, from the words alone: given back if the settings cannot load (below) or a later lookup of
    // a missing key aborts (an abort skips every Drop); the routine's own run replaces this with its exact release
    let handoff = ah_ops::operator::routine::handoff_release(&p);
    ah_ops::handoff::arm(handoff.clone());
    // commands that only talk to the daemon or print a version need a few settings, not the docs of all of them
    // the status line runs after every turn: like the hook client it reads the snapshot cache instead of parsing every file
    let statusline = p.command == "statusline";
    // the wake watcher runs for a whole session, once per session: it reads the cache too, keeping one key at a time
    // in memory instead of the parsed 2 MB of every file (about 40 MB resident for as long as the session lives)
    let wake_watch = (p.command == "devswarm" || p.command == "agents") && p.rest.first().is_some_and(|v| v == "wake-watch");
    if hook || statusline || wake_watch || ["version", "status", "ping", "ctl", "stop"].contains(&p.command.as_str()) {
        defaults::use_cache();
    }
    if hook || statusline || wake_watch || p.command == "serve" {
        defaults::write_cache_on_load();
    }
    if p.command == "serve" {
        defaults::after_load_in_background();
    }
    if hook {
        defaults::leave_after_load_to_daemon();
    }
    let loaded = match defaults::init() {
        // a new engine deploying a release that adds settings meets the installed plugin's older files first: the call starts on them
        // (the role gate reads nothing else) and the install switches to the tree it installs, so it is not stopped here
        Err(e) if e.code == "missing_key" && ah_ops::operator::routine::installs_a_local_tree(&p) => defaults::init_older().or(Err(e)),
        other => other,
    };
    if let Err(e) = loaded {
        if p.command == "doctor" {
            // the doctor must still diagnose a plugin whose defaults cannot load; it writes nothing and hands over to the shell doctor
            return crate::doctor::degraded(&p, &e.to_string());
        }
        defaults::report_unavailable(&e);
        // no run starts: what an updater handed over is given back here, or its next update finds them held
        if let Some(r) = &handoff {
            ah_ops::handoff::arm(None);
            ah_ops::handoff::release(r);
        }
        if p.command == "serve" {
            defaults::log_start_failure(&e);
        }
        // nothing can be answered without settings: a hook defers to Node through the wrapper, anything else is a plain failure
        return if hook { crate::bootstrap::UNAVAILABLE_EXIT } else { 70 };
    }
    // debug mode for this process (the environment variable or the flag); the daemon also follows the config setting
    crate::debug::init(&p.rest);
    let infos = commands();
    let Some(info) = infos.iter().find(|c| c.name == p.command) else {
        let names: Vec<String> = infos.iter().map(|c| c.name.clone()).collect();
        let usage = defaults::render("msg.cli_usage", &[("commands", &names.join("|"))]);
        // `ah-engine --help` is a request for the usage, not an unknown command
        if asks_for_help(std::slice::from_ref(&p.command)) {
            emit(&p, usage.clone(), json!({"usage": usage}));
            return 0;
        }
        if p.json && !p.command.is_empty() {
            println!("{}", json!({"error": defaults::render("msg.cli_unknown", &[("command", &p.command)]), "usage": usage}));
        } else {
            // what was typed and why it failed, then the usage line as the hint (a bare `ah-engine` just prints the usage)
            if !p.command.is_empty() {
                eprintln!("{}", defaults::render("msg.cli_unknown", &[("command", &p.command)]));
            }
            eprintln!("{usage}");
        }
        return 64;
    };
    // #160: `<command> --help` (or -h) prints the usage and nothing else, for every command, before anything is dispatched
    // a command in `cli.help_delegate` answers `<command> <subcommand> --help` itself (it lists values the registry cannot know)
    let delegated = defaults::list("cli.help_delegate").contains(&p.command.as_str()) && p.rest.iter().any(|a| !a.starts_with('-'));
    if !hook && !delegated && asks_for_help(&p.rest) {
        let text = defaults::render("msg.cli_help", &[("command", &info.name), ("args", &info.args), ("doc", &info.doc)]);
        emit(&p, text.clone(), json!({"command": info.name, "args": info.args, "doc": info.doc, "usage": text}));
        return 0;
    }
    if info.status != "implemented" {
        let decision = info.status.trim_start_matches("planned (").trim_end_matches(')').to_string();
        let msg = defaults::render("msg.cli_planned", &[("command", &p.command), ("decision", &decision)]);
        emit(&p, msg.clone(), json!({"error": msg, "status": info.status}));
        return 64;
    }
    // role gate (owner feature 22), on the words as typed (`--json` in place: mesh parses the whole line); the hook path is every role's plumbing and stays out of it
    // owner force: a refused call that carries the flag runs only with the one-shot grant the daemon minted for it; the verb then
    // runs with the flag removed (no daemon, no grant: the refusal stands)
    if !hook {
        // the ask goes to the daemon of the account's own state directory only (an override cannot point it at another daemon), with
        // the session the caller's environment names (a grant of another session is not used)
        let consume = |verb: &str, args: &[String]| {
            let cwd = std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            let session = crate::ownerforce::session_from(&|n| std::env::var(n).ok());
            client::ctl_owner(&crate::ownerforce::ctl_request(verb, args, &session, &cwd)).is_some_and(|r| r.trim() == defaults::text("owner_force.reply_ok"))
        };
        // the lineage Primary proof (#1141): the daemon proves this process from the socket peer; no daemon, no proof
        // with a workspace and id named, whether this process is that workspace's own agent and the id is its own (a child's self form)
        let proven = |harness: &str, own: Option<(&str, &str)>| {
            let ask = match own {
                None => crate::primproof::ctl_request(harness),
                Some((w, id)) => crate::primproof::ctl_request_self(harness, w, id),
            };
            let reply = client::ctl_owner_within(&ask, defaults::millis("primary_proof.ctl_timeout_ms"));
            // kept for the role gate, which says why a refused standing yes did not apply
            crate::primproof::note_ask(reply.as_deref());
            reply.is_some_and(|r| r.trim() == defaults::text("primary_proof.reply_ok"))
        };
        if let Err((code, msg)) = crate::roles::gate(&p.command, &p.raw, &consume, &proven) {
            if p.json {
                println!("{}", json!({"error": msg}));
            } else {
                eprintln!("{msg}");
            }
            return code;
        }
        p.raw = crate::ownerforce::strip_flag(&p.raw);
        p.rest = crate::ownerforce::strip_flag(&p.rest);
    }
    // #195: every `defaults::*` read answers the owner's settings.json and config.toml, not only the shipped value (a daemon's
    // config store takes this over with its own snapshots, see `cfgstore::ConfigStore::load`). Installed only AFTER the role gate
    // (#1282): those files' paths come from the environment (the config variable, HOME, the state directory override), and their
    // user layer can set any key that is not locked, the role matrix included, so the gate judges on the installed plugin alone
    crate::cfgstore::install_process_overlay();
    // a read-only command (or form) writes nothing, not even the telemetry its in-process checks would leave in the state directory
    if read_only_form(info, &p.rest) {
        crate::telemetry::emit::set_read_only();
    }
    match handlers().iter().find(|(n, _)| *n == p.command) {
        Some((_, h)) => run_recorded(&p, *h),
        None => 70, // registered as implemented but has no handler: the registry test prevents this
    }
}

/// True when `telemetry.cmd_record` lists this run: the command word alone, or `command:arg|arg` when one of those arguments is present.
fn recorded(p: &Parsed) -> bool {
    defaults::list("telemetry.cmd_record").iter().any(|rule| match rule.split_once(':') {
        None => *rule == p.command,
        Some((cmd, args)) => cmd == p.command && args.split('|').any(|a| p.rest.iter().any(|r| r == a)),
    })
}

/// Run a handler; a state-writing command listed in `telemetry.cmd_record` leaves one `cmd` event: command, duration,
/// outcome and the items it reported changing.
fn run_recorded(p: &Parsed, h: Handler) -> i32 {
    if !recorded(p) {
        return h(p);
    }
    crate::telemetry::emit::take_items();
    let started = std::time::Instant::now();
    let code = h(p);
    let sub = p.rest.first().filter(|a| !a.starts_with("--")).map_or("", String::as_str);
    let items = crate::telemetry::emit::take_items();
    crate::telemetry::emit::event(crate::telemetry::emit::command_run(&p.command, sub, code, started.elapsed().as_micros() as u64, items));
    code
}

fn cmd_serve(p: &Parsed) -> i32 {
    let reason = health::starts::requested(&p.rest);
    if let Err(error) = crate::daemonenv::sanitize() {
        return report_result(p, Err(error.to_string()));
    }
    daemon::serve(&reason)
}

fn cmd_hook(p: &Parsed) -> i32 {
    let code = if crate::dispatch::requested(&p.rest) { crate::dispatch::hook_main(&p.rest) } else { client::hook_main(&p.rest) };
    client::finish_ack(); // the verdict is printed and flushed: tell the daemon it arrived (ack protocol, `crate::wire`)
    code
}

fn cmd_status(p: &Parsed) -> i32 {
    // `--threads`: the live daemon's per-thread CPU % and work counters per second, over `diagnostics.threads_window_ms`
    if p.rest.iter().any(|a| a == defaults::text("diagnostics.threads_flag")) {
        let ctl = defaults::text("diagnostics.threads_ctl");
        let first = client::ctl_json(ctl);
        let t0 = std::time::Instant::now();
        std::thread::sleep(defaults::millis("diagnostics.threads_window_ms"));
        let v = match (first, client::ctl_json(ctl)) {
            (Some(a), Some(b)) => crate::threads::report(&a, &b, t0.elapsed().as_micros() as u64),
            _ => json!({"running": false, "note": defaults::text("msg.cli_not_running")}),
        };
        emit(p, human(&v), v);
        return 0;
    }
    // `--migration`: the Node-to-engine migration report, generated from the registries (no daemon needed)
    if p.rest.iter().any(|a| a == defaults::text("opcli.migration_flag")) {
        let v = crate::migration::report();
        emit(p, crate::migration::human(&v), v);
        return 0;
    }
    let mut v = client::status_value();
    // the v1.0 gate of D88, from this binary's own registry (the daemon may be an older build)
    if let Some(m) = v.as_object_mut() {
        // the hand-back and accounting counters: the daemon's reply carries them; with no daemon (or an older one) the journal does
        if !m.contains_key("node_handback")
            && let Some(o) = crate::obs::counters::snapshot().as_object()
        {
            m.extend(o.clone());
        }
        m.insert("compiled_logic_checks_remaining".to_string(), json!(crate::checks::compiled_logic_checks_remaining()));
    }
    // `--memory`: just the memory breakdown (live heap against RSS, and the size of every long-lived in-memory structure)
    let v = if p.rest.iter().any(|a| a == "--memory") {
        json!({"running": v["running"], "rss_peak_kb": v["rss_peak_kb"], "rss_cap_kb": v["rss_cap_kb"], "memory": v["memory"],
            "latest_snapshot": crate::memdiag::latest_snapshot(), "mem_log": crate::memdiag::summary()})
    } else {
        v
    };
    emit(p, human(&v), v);
    0
}

/// A report that comes from the daemon; with none running, say so (and `running: false` in JSON).
fn report(p: &Parsed, verb: &str) -> i32 {
    match client::ctl_json(verb) {
        Some(v) => emit(p, human(&v), v),
        // no usable reply is not the same as no daemon: a daemon that answers a ping is running, its reply was unreadable
        None if client::ping(&crate::paths::socket()).is_some() => emit(
            p,
            defaults::text("msg.cli_reply_failed").to_string(),
            json!({"running": true, "reply": false, "note": defaults::text("msg.cli_reply_failed")}),
        ),
        None => emit(p, defaults::text("msg.cli_not_running").to_string(), json!({"running": false, "note": defaults::text("msg.cli_not_running")})),
    }
    0
}

fn cmd_metrics(p: &Parsed) -> i32 {
    let mut verb = "metrics".to_string();
    for name in ["check", "rollup", "since"] {
        let v = flag(p, name);
        if !v.is_empty() {
            verb.push_str(&format!(" {name}={v}"));
        }
    }
    report(p, &verb)
}

fn cmd_impact(p: &Parsed) -> i32 {
    let mut verb = "impact".to_string();
    for name in ["kind", "project", "recent", "window"] {
        let v = flag(p, name);
        if !v.is_empty() {
            verb.push_str(&format!(" {name}={v}"));
        }
    }
    report(p, &verb)
}

fn cmd_telemetry(p: &Parsed) -> i32 {
    let (v, code) = crate::telemetry::cli::run(&p.rest);
    emit(p, human(&v), v);
    code
}

fn cmd_docs(p: &Parsed) -> i32 {
    let fmt = flag(p, "format");
    let out = flag(p, "out");
    let text = if p.json {
        format!("{}\n", docs::json())
    } else if fmt.is_empty() || fmt == "md" {
        docs::markdown()
    } else if fmt == "skill" || fmt == "skill-list" {
        // the generated engine skill family (owner feature 22): `skill-list` prints `<path>` per file, `skill --name <n>` one file
        let host = Some(flag(p, "host")).filter(|h| !h.is_empty()).unwrap_or_else(|| defaults::text("dispatch.default_host").to_string());
        let family = crate::skillgen::family(&host);
        if fmt == "skill-list" {
            family.iter().map(|s| format!("{}\n", s.path)).collect()
        } else if let Some(s) = crate::skillgen::find(&host, &flag(p, "name")) {
            s.text.clone()
        } else {
            eprintln!("{}", defaults::render("msg.cli_unknown", &[("command", &format!("--name {}", flag(p, "name")))]));
            return 64;
        }
    } else {
        eprintln!("{}", defaults::render("msg.cli_unknown", &[("command", &format!("--format {fmt}"))]));
        return 64;
    };
    // a generator never hands back an empty document: `docs > REFERENCE.md` would already have truncated the file, so
    // `--out <file>` writes only a document that exists, in one atomic step, and leaves the file alone otherwise
    if text.trim().is_empty() {
        eprintln!("{}", defaults::render("msg.docs_empty", &[("what", &fmt), ("out", &out)]));
        return 70;
    }
    if out.is_empty() {
        print!("{text}");
        return 0;
    }
    match crate::atomic::write(std::path::Path::new(&out), &text) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", defaults::render("msg.docs_write_failed", &[("out", &out), ("err", &e)]));
            70
        }
    }
}

fn cmd_check(p: &Parsed) -> i32 {
    crate::checks::cli_main(p.rest.first().map(String::as_str).unwrap_or(""))
}

fn cmd_gen_hooks(p: &Parsed) -> i32 {
    let host = Some(flag(p, "host")).filter(|h| !h.is_empty()).unwrap_or_else(|| defaults::text("dispatch.default_host").to_string());
    let kind = Some(flag(p, "kind")).filter(|k| !k.is_empty()).unwrap_or_else(|| defaults::text("dispatch.gen_default_kind").to_string());
    if !crate::dispatch::table::hosts().contains(&host.as_str()) {
        let msg = defaults::render("dispatch.msg_unknown_host", &[("host", &host), ("hosts", &crate::dispatch::table::hosts().join(", "))]);
        emit(p, msg.clone(), json!({"error": msg}));
        return 64;
    }
    match crate::hooksgen::render(&host, &kind) {
        Some(text) => {
            print!("{text}");
            0
        }
        None => {
            let msg = defaults::render("dispatch.msg_unknown_kind", &[("kind", &kind)]);
            emit(p, msg.clone(), json!({"error": msg}));
            64
        }
    }
}

fn cmd_version(p: &Parsed) -> i32 {
    emit(p, crate::version(), json!({"version": crate::version()}));
    0
}

fn cmd_ctl(p: &Parsed) -> i32 {
    // the whole request goes to the daemon (`ctl profile on --for 10m`); `--for <dur>` travels as `for=<dur>`
    let mut words: Vec<String> = Vec::new();
    let mut args = p.rest.iter();
    while let Some(a) = args.next() {
        match (a.as_str(), args.as_slice().first()) {
            ("--for", Some(v)) => {
                words.push(format!("for={v}"));
                args.next();
            }
            _ => words.push(a.clone()),
        }
    }
    let verb = if words.is_empty() { "ping".to_string() } else { words.join(" ") };
    match client::ctl(&verb) {
        Some(r) => emit(p, r.clone(), json!({"reply": r})),
        None => return no_daemon(p),
    }
    0
}

/// `ah-engine diag <topic>`: a read-only report over state the engine already keeps. `fs` and `locks` read the state directory
/// here; the others come from the daemon, except `trace`, which falls back to the last dump on disk.
fn cmd_diag(p: &Parsed) -> i32 {
    let topics = crate::obs::diagverbs::topics();
    let topic = p.rest.first().map(String::as_str).unwrap_or("");
    if !topics.contains(&topic) {
        let msg = if topic.is_empty() {
            defaults::render("msg.obs_diag_usage", &[("topics", &topics.join("|"))])
        } else {
            defaults::render("msg.obs_diag_unknown", &[("topic", &topic)])
        };
        emit(p, msg.clone(), json!({"error": msg}));
        return 64;
    }
    if topic == defaults::text("diagnostics.errors_topic") {
        use crate::obs::diagverbs::errors;
        let Some(window) = errors::window(p.rest.get(1..).unwrap_or_default()) else {
            let usage = defaults::text("diagnostics.errors_usage");
            emit(p, usage.into(), json!({"error": usage}));
            return 64;
        };
        return match errors::run(&crate::paths::dir(), window, health::now_ms()) {
            Ok(report) => {
                if p.json {
                    println!("{}", json!(report));
                } else {
                    println!("{}", report.human());
                }
                0
            }
            Err(e) => report_result(p, Err(e)),
        };
    }
    if topic == defaults::text("diagnostics.burst_dump_topic") {
        let v = crate::burstsym::run(&p.rest[1..]);
        let failed = v.get("error").is_some();
        emit(p, human(&v), v);
        return i32::from(failed);
    }
    let report = crate::obs::diagverbs::local(topic, p.rest.get(1).map_or("", String::as_str)).or_else(|| client::ctl_json(&format!("diag {topic}")));
    match report {
        Some(v) => emit(p, human(&v), v),
        None if topic == "trace" => {
            let v = crate::obs::diagverbs::last_trace_dump();
            emit(p, human(&v), v);
        }
        None => return no_daemon(p),
    }
    0
}

fn no_daemon(p: &Parsed) -> i32 {
    let msg = defaults::text("msg.cli_no_daemon");
    if p.json {
        println!("{}", json!({"error": msg, "running": false}));
    } else {
        eprintln!("{msg}");
    }
    1
}

fn cmd_stop(p: &Parsed) -> i32 {
    match client::ctl("stop") {
        Some(r) => emit(p, r.clone(), json!({"reply": r})),
        None => return no_daemon(p),
    }
    0
}

fn cmd_reset(p: &Parsed) -> i32 {
    health::reset();
    emit(p, "ok".into(), json!({"reset": true}));
    0
}

fn cmd_maintain(p: &Parsed) -> i32 {
    let dir = crate::paths::dir();
    if let Some(home) = defaults::env_var("home").filter(|h| !h.is_empty()) {
        crate::autorotate::recap::sweep(std::path::Path::new(&home)); // copied conversation text does not stay
    }
    let made = crate::limits::ensure_private_dir(&dir).map_err(|e| e.to_string());
    let res = crate::retention::run(&dir, || made.and_then(|_| crate::maintain::run(&dir).map_err(|e| e.to_string())));
    report_result(p, res)
}

fn cmd_schedule(p: &Parsed) -> i32 {
    let sub = p.rest.first().map(String::as_str).unwrap_or("list");
    let verb = match sub {
        "run" => match p.rest.get(1).filter(|j| !j.starts_with("--")) {
            Some(job) => format!("schedule run job={job}"),
            None => return report_result(p, Err(defaults::render("msg.cli_usage", &[("commands", &defaults::text("msg.cli_usage_schedule_run"))]))),
        },
        "history" => {
            let mut v = "schedule history".to_string();
            for name in ["job", "limit"] {
                let x = flag(p, name);
                if !x.is_empty() {
                    v.push_str(&format!(" {name}={x}"));
                }
            }
            v
        }
        "list" => "schedule list".to_string(),
        other => return report_result(p, Err(defaults::render("msg.cli_unknown", &[("command", &format!("schedule {other}"))]))),
    };
    if let Some(v) = client::ctl_json(&verb) {
        return report_result(p, Ok(v));
    }
    // no daemon: list and history come straight from the files; a run needs the daemon
    match sub {
        "run" => no_daemon(p),
        "history" => {
            let limit = flag(p, "limit").parse().unwrap_or(defaults::num("schedule.history_default") as usize);
            let hot = crate::paths::dir().join(defaults::text("storage.hot_file"));
            let runs = rusqlite::Connection::open_with_flags(&hot, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
                .and_then(|c| crate::schedule::history(&c, &flag(p, "job"), limit).ok())
                .unwrap_or_default();
            report_result(p, Ok(json!({"running": false, "runs": runs})))
        }
        _ => {
            use crate::schedule::ScheduleSource;
            let jobs: Vec<Value> = crate::schedule::FileSource::standard(false)
                .jobs()
                .iter()
                .map(|j| json!({"name": j.name, "kind": j.kind, "action": j.action, "every_ms": j.every_ms, "persist": j.persist}))
                .collect();
            report_result(p, Ok(json!({"running": false, "jobs": jobs})))
        }
    }
}

fn cmd_backup(p: &Parsed) -> i32 {
    let to = flag(p, "to");
    let to = (!to.is_empty()).then(|| std::path::PathBuf::from(to));
    report_result(p, crate::backup::backup(&crate::paths::dir(), to.as_deref()).map_err(|e| e.to_string()))
}

fn cmd_restore(p: &Parsed) -> i32 {
    let Some(from) = p.rest.first() else {
        return report_result(p, Err(defaults::render("msg.cli_usage", &[("commands", &defaults::text("msg.cli_usage_restore"))])));
    };
    report_result(p, crate::backup::restore(&crate::paths::dir(), std::path::Path::new(from)).map_err(|e| e.to_string()))
}

/// Print a command's JSON report (or human text), or its error; exit 0 or 1.
fn report_result(p: &Parsed, res: Result<Value, String>) -> i32 {
    match res {
        Ok(v) => {
            emit(p, human(&v), v);
            0
        }
        Err(e) => {
            if p.json {
                println!("{}", json!({"error": e}));
            } else {
                eprintln!("{e}");
            }
            1
        }
    }
}

fn cmd_proj(p: &Parsed) -> i32 {
    let arg = |i: usize| p.rest.get(i).map(String::as_str).unwrap_or("");
    let session = defaults::env_var("session").unwrap_or_else(|| "-".to_string());
    match crate::spool::write(arg(0), arg(1), &p.rest[2.min(p.rest.len())..].join(" "), &session) {
        crate::spool::Outcome::Answered(r) => {
            emit(p, r.clone(), json!({"reply": r}));
            0
        }
        crate::spool::Outcome::Spooled(id) => {
            emit(p, defaults::render("msg.spool_spooled", &[("id", &id)]), json!({"spooled": true, "write_id": id}));
            0
        }
        crate::spool::Outcome::Refused(why) | crate::spool::Outcome::Failed(why) => {
            if p.json {
                println!("{}", json!({"error": why}));
            } else {
                eprintln!("{why}");
            }
            1
        }
    }
}

/// `config [--json]`: the effective config and where each value comes from (the running daemon's active version when
/// one is up, else what a fresh start would load from the files); `config validate <file>`: check a user TOML file.
fn cmd_config(p: &Parsed) -> i32 {
    if let Some(code) = crate::web::cmd_config_write(p) {
        return code;
    }
    match p.rest.first().map(String::as_str) {
        None => {
            let mut v = client::ctl_json("config").map(|mut v| {
                v["from"] = json!("daemon");
                v
            });
            if v.is_none() {
                let mut f = crate::cfgstore::report_from_files();
                f["from"] = json!("files");
                v = Some(f);
            }
            let v = v.unwrap_or(Value::Null);
            emit(p, config_text(&v), v);
            0
        }
        Some("validate") => match p.rest.get(1) {
            None => {
                let msg = defaults::text("msg.cfg_validate_usage");
                emit(p, msg.to_string(), json!({"error": msg}));
                64
            }
            Some(file) => match crate::cfgstore::validate_file(std::path::Path::new(file)) {
                Ok(n) => {
                    let msg = defaults::render("msg.cfg_valid", &[("path", file), ("count", &n)]);
                    emit(p, msg.clone(), json!({"valid": true, "path": file, "settings": n}));
                    0
                }
                Err(errors) => {
                    let msg = errors.iter().map(|e| defaults::render("msg.cfg_invalid_cli", &[("err", e)])).collect::<Vec<_>>().join("\n");
                    let details: Vec<_> = errors.iter().map(|e| json!({"code": e.code(), "error": e.to_string()})).collect();
                    // Keep the first error fields for existing consumers.
                    let code = details.first().and_then(|d| d.get("code"));
                    let error = details.first().and_then(|d| d.get("error"));
                    emit(p, msg, json!({"valid": false, "path": file, "code": code, "error": error, "errors": details}));
                    1
                }
            },
        },
        Some("explain") => cmd_config_explain(p),
        Some("heal") => {
            // explicit: writes the missing settings even into a version-controlled checkout (the automatic heal never does)
            let Some(root) = defaults::root() else { return 70 };
            let report = match defaults::load_from(&root, crate::bootstrap::lkg_dir().as_deref(), None) {
                Ok(d) => d.report().clone(),
                Err(e) => {
                    let msg = e.to_string();
                    emit(p, msg.clone(), json!({"error": msg}));
                    return 1;
                }
            };
            let done = defaults::heal(&root, &report, true);
            crate::telemetry::emit::add_items(done.len() as u64);
            if done.is_empty() {
                let msg = defaults::text("defaults_load.msg_heal_none");
                emit(p, msg.to_string(), json!({"healed": []}));
                return 0;
            }
            let mut lines = Vec::new();
            let mut failed = false;
            for h in &done {
                let (kind, code, detail) = defaults::heal_line(h);
                crate::health::log_event(kind, code, &detail);
                failed |= matches!(h, defaults::Healed::Failed { .. });
                lines.push(detail);
            }
            emit(p, lines.join("\n"), json!({"healed": lines, "failed": failed}));
            i32::from(failed)
        }
        Some(other) => {
            // versions, rollback, export: planned with the config database
            let decision = defaults::raw("cmd.config").str_field("planned_decision");
            let msg = defaults::render("msg.cli_planned", &[("command", &format!("{} {other}", p.command)), ("decision", &decision)]);
            emit(p, msg.clone(), json!({"error": msg, "planned": decision}));
            64
        }
    }
}

/// `config explain <key | rule:<id>> [--cwd <dir>]`: the effective value and what each layer (env, project, settings.json, user
/// config.toml, shipped) holds for it, read from the files (the project layer of `--cwd`, default the current directory).
fn cmd_config_explain(p: &Parsed) -> i32 {
    let Some(key) = p.rest.get(1).filter(|k| !k.starts_with("--")) else {
        let msg = defaults::text("msg.layer_explain_usage");
        emit(p, msg.to_string(), json!({"error": msg}));
        return 64;
    };
    let cwd =
        Some(flag(p, "cwd")).filter(|c| !c.is_empty()).or_else(|| std::env::current_dir().ok().map(|d| d.to_string_lossy().into_owned())).unwrap_or_default();
    let found = match key.strip_prefix(defaults::text("layers.explain_rule_prefix")) {
        Some(id) => crate::layers::explain_rule(id, &cwd),
        None => {
            let (layers, _) = crate::cfgstore::load_layers_cold(&crate::cfgstore::Paths::from_env());
            let project = crate::layers::project(&cwd).map(|p| p.settings.clone()).unwrap_or_default();
            crate::cfgstore::explain_setting_here(key, &layers, &project)
                .or_else(|| crate::cfgstore::explain_descriptor(key, &crate::reqenv::RequestEnv::capture()))
        }
    };
    let Some(v) = found else {
        let msg = defaults::render("msg.layer_explain_unknown", &[("key", key)]);
        emit(p, msg.clone(), json!({"error": msg}));
        return 1;
    };
    let mut lines = vec![defaults::render(
        "msg.layer_explain_header",
        &[
            ("key", key),
            ("value", &v["value"].as_str().map(str::to_string).unwrap_or_else(|| v["value"].to_string())),
            ("source", &v["source"].as_str().unwrap_or("")),
        ],
    )];
    for l in v["layers"].as_array().into_iter().flatten() {
        let state = l["state"].as_str().unwrap_or("");
        lines.push(defaults::render(
            "msg.layer_explain_line",
            &[("layer", &l["layer"].as_str().unwrap_or("")), ("state", &state), ("value", &l["value"].to_string())],
        ));
    }
    match &v["refused"] {
        Value::Array(a) => lines.extend(a.iter().filter_map(Value::as_str).map(String::from)),
        Value::String(why) => lines.push(why.clone()),
        _ => {}
    }
    emit(p, lines.join("\n"), v);
    0
}

/// Human rendering of a config report: where it came from, the files, then one line per setting with its source.
fn config_text(v: &Value) -> String {
    let mut out = vec![defaults::render("msg.cfg_show_header", &[("version", &v["version"]), ("from", &v["from"].as_str().unwrap_or(""))])];
    for f in v["files"].as_array().into_iter().flatten() {
        let state = defaults::text(if f["present"].as_bool().unwrap_or(false) { "msg.cfg_state_present" } else { "msg.cfg_state_absent" });
        out.push(defaults::render(
            "msg.cfg_show_file",
            &[("kind", &f["kind"].as_str().unwrap_or("")), ("path", &f["path"].as_str().unwrap_or("")), ("state", &state)],
        ));
    }
    if let Some(e) = v.get("last_error").and_then(Value::as_str) {
        out.push(defaults::render("msg.cfg_show_error", &[("err", &e)]));
    }
    for skipped in v.get("skipped").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        out.push(crate::cfgstore::skipped_message(skipped));
    }
    if let Some(p) = v["pending_restart"].as_array().filter(|p| !p.is_empty()) {
        out.push(defaults::render("msg.cfg_show_pending", &[("keys", &p.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))]));
    }
    for (k, s) in v["settings"].as_object().into_iter().flatten() {
        out.push(defaults::render("msg.cfg_show_setting", &[("key", k), ("value", &s["value"]), ("source", &s["source"].as_str().unwrap_or(""))]));
    }
    out.join("\n")
}

/// The `jev_sweep` scheduled job (`ah-engine jev_sweep --json`): one evidence sweep of the supervisor's Jev questions.
fn cmd_jev_sweep(_p: &Parsed) -> i32 {
    match defaults::env_var("home") {
        Some(h) => crate::jev::sweep::run(std::path::Path::new(&h)),
        None => 64,
    }
}

/// The `agent_tick` scheduled job (`ah-engine agent_tick --json`): one tracker tick.
fn cmd_agent_tick(p: &Parsed) -> i32 {
    let verb = defaults::text("agent_tracker.tick_verb").to_string();
    crate::agents::run_cmd(&Parsed { command: p.command.clone(), json: p.json, rest: vec![verb.clone()], raw: vec![verb] })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn json_flag_is_accepted_anywhere() {
        for line in ["status --json", "--json status", "metrics --json --check git"] {
            assert!(parse(&a(line)).json, "{line}");
        }
        let p = parse(&a("metrics --json --check git"));
        assert_eq!((p.command.as_str(), p.rest.clone()), ("metrics", a("--check git")));
        assert_eq!(flag(&p, "check"), "git");
    }

    #[test]
    fn only_state_writing_runs_listed_in_the_settings_are_recorded() {
        for (line, want) in [
            ("migrate --dry-run", true),
            ("mesh roster --db x", true),
            ("jev-setup enable", true),
            ("doctor --repair", true),
            ("doctor --fix", true),
            ("doctor --check", false),
            ("doctor", false),
            ("config heal", true),
            ("config", false),
            ("config validate f.toml", false),
            ("status", false),
        ] {
            assert_eq!(recorded(&parse(&a(line))), want, "{line}");
        }
    }

    #[test]
    fn a_recorded_command_leaves_one_cmd_event_with_its_exit_duration_and_items() {
        use crate::telemetry::{
            emit,
            event::{Extras, Kind, Outcome},
        };
        emit::take_queued();
        let ok = run_recorded(&parse(&a("migrate --dry-run")), |_| {
            emit::add_items(3);
            0
        });
        let bad = run_recorded(&parse(&a("config heal")), |_| 1);
        let quiet = run_recorded(&parse(&a("status")), |_| 0);
        assert_eq!((ok, bad, quiet), (0, 1, 0));
        let evs = emit::take_queued();
        assert_eq!(evs.len(), 2, "status is not recorded: {evs:?}");
        assert_eq!((evs[0].kind, evs[0].h.as_str(), evs[0].e.as_str(), evs[0].o), (Kind::Cmd, "migrate", "-", Outcome::Allow));
        let Extras::Fields(f) = &evs[0].extras else { panic!("fields") };
        assert_eq!((f.get_num("items"), f.get_num("exit")), (Some(3), Some(0)));
        assert_eq!((evs[1].h.as_str(), evs[1].e.as_str(), evs[1].o), ("config", "heal", Outcome::Error));
        let Extras::Fields(f) = &evs[1].extras else { panic!("fields") };
        assert_eq!((f.get_num("items"), f.get_num("exit")), (Some(0), Some(1)), "items do not leak between runs");
    }

    #[test]
    fn every_registered_handler_has_shipped_metadata_and_every_implemented_command_has_a_handler() {
        let infos = commands();
        for (name, _) in handlers() {
            let i = infos.iter().find(|c| c.name == *name).unwrap_or_else(|| panic!("handler {name} has no cmd.{name} entry"));
            assert_eq!(i.status, "implemented", "{name}");
        }
        for i in &infos {
            let has = handlers().iter().any(|(n, _)| *n == i.name);
            assert_eq!(has, i.status == "implemented", "{} is {} but handler presence is {has}", i.name, i.status);
            assert!(!i.doc.is_empty());
        }
    }

    #[test]
    fn read_only_commands_are_exactly_the_ones_that_never_change_state() {
        let ro: Vec<String> = commands().into_iter().filter(|c| c.read_only).map(|c| c.name).collect();
        for n in ["status", "metrics", "impact", "docs", "version"] {
            assert!(ro.contains(&n.to_string()), "{n} must be read-only");
        }
        for n in ["check", "serve", "hook", "stop", "reset", "proj", "ctl", "maintain", "backup", "restore", "schedule"] {
            assert!(!ro.contains(&n.to_string()), "{n} changes state");
        }
    }

    #[test]
    fn read_only_options_do_not_turn_write_subcommands_or_their_values_into_readers() {
        let infos = commands();
        for (line, expected) in [
            ("jev-report --days 7", true),
            ("jev-report --window 7d", true),
            ("jev-report --by label", true),
            ("jev-report label example tp --days 7", false),
            ("jev-report label --days tp", false),
            ("jev-report prune-audit --days 7", false),
            ("config set key --days", false),
            ("mesh roster --db state.db", true),
        ] {
            let p = parse(&a(line));
            let info = infos.iter().find(|info| info.name == p.command).unwrap();
            assert_eq!(read_only_form(info, &p.rest), expected, "{line}");
        }
    }

    #[test]
    fn human_rendering_indents_nested_objects() {
        let v = json!({"a": 1, "b": {"c": "x", "d": [1, 2]}});
        let h = human(&v);
        assert!(h.contains("a: 1") && h.contains("b:\n  c: x") && h.contains("d: 1, 2"), "{h}");
    }
}
