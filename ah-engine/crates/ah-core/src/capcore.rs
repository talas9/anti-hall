//! The failure-mode lookup of a no-answer path and the capacity path's two switches (the core of `dispatch`, whose capacity hold
//! rules, hold answer and pass logging stay there): lower layers ask whether a load shed lets a guard event through without
//! depending on the daemon layer.
use crate::dispatch::shellwords;
use crate::{defaults, health};
use serde_json::Value;

/// What `hook` prints and exits with.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    /// What to print on stdout.
    pub out: String,
    /// The process exit code.
    pub code: i32,
    /// Text for stderr (a built-in check that blocks the way the Node guards do: exit 2 + reason on stderr).
    pub err: String,
}

/// What the capacity path reports to the layers above (counters and telemetry live in the store layer).
pub enum Note<'a> {
    /// `obs::counters::advisory(kind, metric)`.
    Advisory(&'a str, &'a str),
    /// `obs::counters::handback_why(Abandoned, site, why)`.
    Abandoned(&'a str, &'a str),
    /// A telemetry `dispatcher-capacity` allow for the event.
    NoNodeAllow(&'a str),
}

/// Upward slot: record a [`Note`] (counter / telemetry event); filled by `init()`. Empty: the note is dropped.
static CAPACITY_NOTE: std::sync::OnceLock<fn(Note<'_>)> = std::sync::OnceLock::new();

/// Fill the capacity note sink (called by `init()`; the first call wins).
pub fn install_note(f: fn(Note<'_>)) {
    crate::discard::harmless(CAPACITY_NOTE.set(f).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("CAPACITY_NOTE");
}

fn note(n: Note<'_>) {
    match CAPACITY_NOTE.get() {
        Some(f) => f(n),
        None => {
            crate::registry::missing_slot("CAPACITY_NOTE");
        }
    }
}

/// Whether the configured failure mode of `path` (`budget`, `infra`, `panic`, `capacity`) is `open` (`dispatch.failure_mode`).
pub fn path_open(path: &str) -> bool {
    defaults::raw("dispatch.failure_mode").get(path).and_then(|v| v.as_str()).unwrap_or("closed") == "open"
}

/// Whether a no-answer caused by load lets a guard event through (`dispatch.failure_mode`, path `capacity`): the daemon shed the
/// request (BUSY), or a script's wall-clock backstop fired while its thread waited for a core. No check failed, so this path decides
/// instead of each check's failure policy.
pub fn capacity_open() -> bool {
    path_open("capacity")
}

/// The defaults key of the {why} told for a no-answer of the capacity path.
pub fn capacity_why_key() -> &'static str {
    "msg.engine_unreachable_why_busy"
}

/// What [`capacity_decide`] found: the hold rule (if any), and whether the answer came only through the shell-word normalisation
/// (#907: the raw text alone would have passed it) or whether a gh text value kept a rule from matching (counted by the caller).
pub struct Decision {
    /// The hold rule that matched, if any.
    pub rule: Option<String>,
    /// Whether the answer passed only through shell-word normalisation.
    pub normalised: bool,
    /// Whether a gh text value kept a rule from matching.
    pub text_exempt: bool,
    /// #920: the class the hold falls in beyond its rule (counted): `inline_code`, `script_read`, `script_unread`, `gh_unknown`,
    /// `unknown_command`.
    pub via: Option<&'static str>,
    /// #928: the exemptions that kept a false hold away (counted): `trusted_script` (a script whose path and content hash are on the
    /// trusted list), `local_tool` (a tool in a project-local tool directory), `wrapper_opt` (a wrapper option's value skipped).
    pub exempt: Vec<&'static str>,
}

/// #907: the word lists of the shell-word normaliser, from `dispatch.capacity_hold` (`normalise` 0 or an absent `text`/`git` table
/// switches that step off, the raw text alone is matched then).
pub fn capacity_norm_cfg(cfg: &defaults::V) -> Option<shellwords::Cfg> {
    (cfg.get("normalise").and_then(|v| v.as_integer()) != Some(0)).then(|| capacity_word_cfg(cfg))
}

/// #1305 round 3: the readers judged word by word (`parsed.readers.<name>`), as the ah-hook launcher reads them.
fn capacity_readers(cfg: &defaults::V) -> Vec<shellwords::Reader> {
    let Some(table) = cfg.get("parsed").and_then(|p| p.get("readers")).and_then(|v| v.as_table()) else { return Vec::new() };
    table
        .iter()
        .map(|(name, r)| {
            let list = |k: &str| -> Vec<String> {
                r.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect()).unwrap_or_default()
            };
            let text = |k: &str| -> String { r.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string() };
            shellwords::Reader::from_config(name, &list, &text)
        })
        .collect()
}

fn capacity_word_cfg(cfg: &defaults::V) -> shellwords::Cfg {
    let strs = |v: Option<&'static defaults::V>| -> Vec<String> {
        v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect()).unwrap_or_default()
    };
    let one = |v: Option<&'static defaults::V>| -> String { v.and_then(|v| v.as_str()).unwrap_or_default().to_string() };
    let count = |k: &str| cfg.get(k).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
    let (text, git) = (cfg.get("text"), cfg.get("git"));
    shellwords::Cfg {
        text_verb: text.and_then(|t| t.get("verb")).and_then(|v| v.as_str()).unwrap_or_default().to_string(),
        text_subs: strs(text.and_then(|t| t.get("subs"))),
        text_opts: strs(text.and_then(|t| t.get("opts"))),
        git_rule: git.and_then(|g| g.get("rule")).and_then(|v| v.as_str()).unwrap_or_default().to_string(),
        git_unreadable: one(cfg.get("unreadable")),
        git_known: strs(git.and_then(|g| g.get("known"))),
        git_holds: git
            .and_then(|g| g.get("holds"))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .map(|row| shellwords::GitHold {
                rule: one(row.get("rule")),
                sub: one(row.get("sub")),
                action: one(row.get("action")),
                any: strs(row.get("any")),
                all: strs(row.get("all")),
                unless: strs(row.get("unless")),
                value_opts: strs(row.get("value_opts")),
                exact: strs(row.get("exact")),
                unless_dest: strs(row.get("unless_dest")),
                dest_deny: strs(row.get("dest_deny")),
                dest_has: strs(row.get("dest_has")),
            })
            .collect(),
        git_config_holds: git
            .and_then(|g| g.get("config_holds"))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .map(|row| shellwords::GitConfigHold {
                rule: one(row.get("rule")),
                subs: strs(row.get("subs")),
                keys: strs(row.get("keys")),
                values: strs(row.get("values")),
                unless_values: strs(row.get("unless_values")),
                unless_dest: strs(row.get("unless_dest")),
                dest_deny: strs(row.get("dest_deny")),
                with_any: strs(row.get("with_any")),
                with_keys: strs(row.get("with_keys")),
                with_off: strs(row.get("with_off")),
                arg_refspec: row.get("arg_refspec").and_then(|v| v.as_bool()).unwrap_or(false),
            })
            .collect(),
        git_config_env_safe: strs(git.and_then(|g| g.get("config_env_safe"))),
        git_remote_shells: strs(git.and_then(|g| g.get("remote_shells"))),
        git_shell_values: strs(git.and_then(|g| g.get("shell_values"))),
        git_opts_with_arg: strs(git.and_then(|g| g.get("opts_with_arg"))),
        git_wrappers: strs(git.and_then(|g| g.get("wrappers"))),
        passes: count("passes"),
        brace_cap: count("brace_cap"),
        body_depth: count("body_depth"),
        gh_rule: one(cfg.get("gh").and_then(|g| g.get("rule"))),
        gh_known: strs(cfg.get("gh").and_then(|g| g.get("known"))),
        gh_opts_with_arg: strs(cfg.get("gh").and_then(|g| g.get("opts_with_arg"))),
        unknown_known: if one(cfg.get("unknown").and_then(|u| u.get("rule"))).is_empty() {
            Vec::new()
        } else {
            strs(cfg.get("unknown").and_then(|u| u.get("known")))
        },
        script_interps: strs(cfg.get("script").and_then(|s| s.get("interpreters"))),
        script_inline_flags: strs(cfg.get("script").and_then(|s| s.get("inline_flags"))),
        cmd_wrappers: strs(cfg.get("script").and_then(|s| s.get("wrappers"))),
        cmd_keyword_prefixes: strs(cfg.get("script").and_then(|s| s.get("keyword_prefixes"))),
        cmd_markers: strs(cfg.get("script").and_then(|s| s.get("markers"))),
        cd_cmds: strs(cfg.get("script").and_then(|s| s.get("cd_commands"))),
        local_dirs: strs(cfg.get("unknown").and_then(|u| u.get("local_dirs"))),
        repo_marker: one(cfg.get("unknown").and_then(|u| u.get("repo_marker"))),
        wrapper_grammar: Some(wrapper_grammar()),
        wrapper_split_append: strs(Some(defaults::raw("shell.wrapper_split_append"))),
        wrapper_opts: Vec::new(),
        wrapper_split_opts: Vec::new(),
        ro_seps: strs(cfg.get("parsed").and_then(|p| p.get("seps"))),
        ro_skip: strs(cfg.get("parsed").and_then(|p| p.get("skip"))),
        ro_vars: strs(cfg.get("parsed").and_then(|p| p.get("vars"))),
        ro_placeholder: one(cfg.get("parsed").and_then(|p| p.get("placeholder"))),
        ro_home: one(cfg.get("parsed").and_then(|p| p.get("home_env"))),
        ro_programs: strs(cfg.get("parsed").and_then(|p| p.get("programs"))),
        ro_verbs: strs(cfg.get("parsed").and_then(|p| p.get("verbs"))),
        ro_shells: strs(cfg.get("parsed").and_then(|p| p.get("shells"))),
        ro_assign_deny: strs(cfg.get("parsed").and_then(|p| p.get("assign_deny"))),
        ro_assigners: strs(cfg.get("parsed").and_then(|p| p.get("assigners"))),
        ro_text_opts: strs(cfg.get("parsed").and_then(|p| p.get("text_opts"))),
        ro_bin_dirs: strs(cfg.get("parsed").and_then(|p| p.get("bin_dirs"))),
        ro_inert: strs(cfg.get("parsed").and_then(|p| p.get("inert"))),
        ro_data_chars: one(cfg.get("parsed").and_then(|p| p.get("data_chars"))),
        ro_no_expand: strs(cfg.get("parsed").and_then(|p| p.get("no_expand"))),
        ro_expand_checked: strs(cfg.get("parsed").and_then(|p| p.get("expand_checked"))),
        ro_readers: capacity_readers(cfg),
    }
    .without_keyword_wrappers()
}

/// The wrapper-option grammar (`shell.wrapper_grammar`, cap `shell.wrapper_grammar_max_cands`), built from the effective values
/// (the owner's overlay included) once per defaults generation; a malformed row is skipped (the loader's shape check rejects one
/// earlier).
pub fn wrapper_grammar() -> std::sync::Arc<shellwords::Grammar> {
    static CACHE: std::sync::Mutex<Option<(u64, std::sync::Arc<shellwords::Grammar>)>> = std::sync::Mutex::new(None);
    let gen_now = defaults::generation();
    let mut held = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, built)) = held.as_ref().filter(|(g, _)| *g == gen_now) {
        return built.clone();
    }
    let built = std::sync::Arc::new(build_wrapper_grammar());
    *held = Some((gen_now, built.clone()));
    built
}

fn build_wrapper_grammar() -> shellwords::Grammar {
    let strs = |v: Option<&'static defaults::V>| -> Vec<String> {
        v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect()).unwrap_or_default()
    };
    let rows = defaults::raw("shell.wrapper_grammar")
        .as_table()
        .map(|t| {
            t.iter()
                .map(|(name, r)| {
                    let one = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
                    let count = |k: &str| r.get(k).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
                    let flag = |k: &str| r.get(k).and_then(|v| v.as_bool()).unwrap_or_default();
                    let row = shellwords::WrapperRow {
                        privileged: flag("privileged"),
                        short_flag: one("short_flag"),
                        short_req: one("short_req"),
                        short_opt: one("short_opt"),
                        short_split: one("short_split"),
                        short_amb: one("short_amb"),
                        long_flag: strs(r.get("long_flag")),
                        long_req: strs(r.get("long_req")),
                        long_opt: strs(r.get("long_opt")),
                        long_split: strs(r.get("long_split")),
                        long_amb: strs(r.get("long_amb")),
                        positional: count("positional"),
                        assign: flag("assign"),
                        num_opt: flag("num_opt"),
                        abbrev: flag("abbrev"),
                        abbrev_min: count("abbrev_min"),
                        post_split: strs(r.get("post_split")),
                        repl: strs(r.get("repl")),
                        repl_optional: one("repl_optional"),
                        repl_default: one("repl_default"),
                        dash_alone: one("dash_alone"),
                        operand: one("operand"),
                    };
                    (name.to_ascii_lowercase(), row)
                })
                .collect()
        })
        .unwrap_or_default();
    let cap = |key: &str| usize::try_from(defaults::num(key)).unwrap_or(usize::MAX);
    shellwords::Grammar { rows, max_cands: cap("shell.wrapper_grammar_max_cands"), max_depth: cap("shell.wrapper_grammar_max_depth") }
}

/// The risk class a guard call falls in when no check could decide it for lack of capacity (`dispatch.capacity_hold`): `Some(rule)`
/// when its shell command matches a hold rule (an irreversible or shared-remote action: a push, a merge, a recursive delete, a deploy,
/// a publish), which is held with a reason and a retry hint; `None` for anything else (read-only or a reversible local change), which
/// passes with the capacity notice. The classes are config, never code; a rule that does not compile is skipped and logged.
pub fn capacity_hold(payload: &Value, env: &crate::reqenv::RequestEnv) -> Option<String> {
    capacity_decide_in(payload, env).rule
}

/// Log only the configured family. A command and its operands never become telemetry labels.
pub fn command_class(payload: &Value, env: &crate::reqenv::RequestEnv) -> String {
    capacity_hold(payload, env).unwrap_or_else(|| defaults::text("fail_open.class_none").into())
}

/// Decode the submitted call only on the fail-open path, including requests shed before any check ran.
pub fn request_command_class(req: &[u8]) -> String {
    #[derive(serde::Deserialize)]
    struct RequestMeta {
        #[serde(default = "crate::reqenv::RequestEnv::incomplete")]
        env: crate::reqenv::RequestEnv,
    }
    let call = std::str::from_utf8(req).ok().and_then(|text| {
        let (head, body) = text.split_once('\n')?;
        let (env, raw) = if head.starts_with("D ") {
            let (meta, raw) = body.split_once('\n')?;
            (serde_json::from_str::<RequestMeta>(meta).ok()?.env, raw)
        } else if head.starts_with("V ") {
            crate::reqenv::split_request(body)
        } else {
            return None;
        };
        Some((env, serde_json::from_str(raw).ok()?))
    });
    call.map_or_else(|| defaults::text("fail_open.class_none").into(), |(env, payload)| crate::capcore::command_class(&payload, &env))
}

/// [`capacity_decide_in`] with the environment of this process, for tests only: the engine answers a request with the request's own
/// environment (D76), never the process's.
#[cfg(any(test, feature = "test-hooks"))]
pub fn capacity_decide(payload: &Value) -> Decision {
    capacity_decide_in(payload, &crate::reqenv::RequestEnv::capture())
}

/// The environment variable `name` of `env` as an OS string: the home and PATH lookups of the hold reader read the request's.
fn env_os<'a>(env: &'a crate::reqenv::RequestEnv, name: &str) -> Option<&'a std::ffi::OsStr> {
    Some(name).filter(|n| !n.is_empty()).and_then(|n| env.get(n)).map(std::ffi::OsStr::new)
}

/// The payload field the plugin ships as the call's working directory (`dispatch.capacity_hold` `script.cwd_field`), whatever the owner
/// set: the field a kept copy of a call carries its directory in.
pub fn shipped_cwd_field() -> &'static str {
    cwd_field(defaults::shipped("dispatch.capacity_hold"))
}

fn cwd_field(cfg: &defaults::V) -> &'static str {
    cfg.get("script").map(|s| s.str_field("cwd_field")).unwrap_or_default()
}

/// The directory a script named by a relative path is read from: the configured `script.cwd_field` of `payload`. T-1207: an owner's
/// field that is empty, missing from the payload or holds no directory falls back to the shipped one, so a wrong name can not make a
/// deploy script read as harmless. `None` when neither holds an absolute path.
pub fn call_dir<'a>(cfg: &defaults::V, payload: &'a Value) -> Option<&'a str> {
    let at = |field: &str| payload.get(field).and_then(Value::as_str).filter(|d| std::path::Path::new(d).is_absolute());
    let (own, shipped) = (cwd_field(cfg), shipped_cwd_field());
    let own_dir = if own == shipped { None } else { at(own).filter(|d| std::path::Path::new(d).is_dir()) };
    own_dir.or_else(|| at(shipped))
}

/// [`capacity_hold`] with how it was decided. The rules match the raw command and the command read the way the shell reads it
/// (#907: in-word quotes and backslashes gone, only an unquoted separator splits, the free text of a gh pr/issue/release command
/// blanked); a git subcommand that is no known one (an alias, an external command) is held under its own rule.
pub fn capacity_decide_in(payload: &Value, env: &crate::reqenv::RequestEnv) -> Decision {
    let none = Decision { rule: None, normalised: false, text_exempt: false, via: None, exempt: Vec::new() };
    let cfg = defaults::raw("dispatch.capacity_hold");
    let Some(tool) = payload.get("tool_name").and_then(Value::as_str) else { return none };
    let tools = cfg.get("tools").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|t| t.as_str()).collect::<Vec<_>>()).unwrap_or_default();
    if !tools.contains(&tool) {
        return none;
    }
    let field = cfg.get("field").and_then(|v| v.as_str()).unwrap_or_default();
    let Some(command) = payload.get("tool_input").and_then(|i| i.get(field)).and_then(Value::as_str) else { return none };
    let Some(rules) = cfg.get("rules").and_then(|v| v.as_table()) else { return none };
    // an environment that cannot be trusted (no HOME, dropped over the cap) cannot say what the reader's home and PATH lookups
    // would find, so the call is held as one that can not be read, never passed unchecked
    if env.is_incomplete() {
        let rule = cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default();
        if !rule.is_empty() {
            return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: None, exempt: Vec::new() };
        }
    }
    let words = capacity_word_cfg(cfg);
    let mut exempt: Vec<&'static str> = Vec::new();
    let mut norm = shellwords::normalise(command, &words);
    // Raw-text mode disables the general normaliser. Git classes still require argv boundaries.
    let ncfg = (cfg.get("normalise").and_then(|v| v.as_integer()) != Some(0)).then_some(words);
    let raw_mode_git = if ncfg.is_none() { norm.take().and_then(|n| n.git_hold) } else { None };
    if norm.as_ref().is_some_and(|n| n.opt_skips > 0) {
        exempt.push("wrapper_opt");
    }
    let wrappers_read = norm.as_ref().is_none_or(|n| !n.wrapper_unsure && n.wrapper_reads.iter().all(|text| capacity_read_only(cfg, text)));
    let wrappers_exempt = wrappers_read && norm.as_ref().is_none_or(|n| n.wrapper_scripts.is_empty());
    if norm.as_ref().is_some_and(|n| n.wrapper_unsure) {
        let rule = cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default();
        return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: Some("wrapper_unsure"), exempt };
    }
    if wrappers_exempt && capacity_read_only(cfg, norm.as_ref().map_or(command, |n| n.text.as_str())) {
        return Decision { exempt, ..none };
    }
    // the parsed read exemption: a list of plain reads and engine-local verbs, read word by word (a `cd` in front, an allowed
    // variable in an argument, `E=<the engine binary>; "$E" <local verb>`), each pipeline matched by the same read pattern
    if wrappers_exempt && ncfg.as_ref().is_some_and(|c| capacity_parsed_read(cfg, command, c, env)) {
        exempt.push("parsed_read");
        return Decision { exempt, ..none };
    }
    // #971: a list the exemption could not pass as a whole has its engine-local calls masked out (`parsed.mask`), so the rest of
    // it is decided as it would be without them: an engine-local call is no reason to hold what passes on its own
    let masked = ncfg.as_ref().filter(|_| wrappers_exempt).and_then(|c| capacity_mask(cfg, command, c, env));
    let command = masked.as_deref().unwrap_or(command);
    if masked.is_some() {
        exempt.push("parsed_mask");
        norm = ncfg.as_ref().and_then(|c| shellwords::normalise(command, c));
        if capacity_read_only(cfg, norm.as_ref().map_or(command, |n| n.text.as_str()))
            || ncfg.as_ref().is_some_and(|c| capacity_parsed_read(cfg, command, c, env))
        {
            return Decision { exempt, ..none };
        }
    }
    // #918 review: a command the reading can not balance (a quote or a substitution left open) is matched quote-blind otherwise,
    // so any such tail would switch the reading off: it is held under `unreadable` (empty = off)
    if ncfg.is_some() && norm.is_none() {
        let rule = cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default();
        if !rule.is_empty() {
            return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: None, exempt };
        }
    }
    // a blanked gh text value leaves only the normalised text to match: the raw text still holds the words that were data
    let mut texts: Vec<&str> = match &norm {
        Some(n) if n.stripped => vec![n.text.as_str()],
        Some(n) => vec![command, n.text.as_str()],
        None => vec![command],
    };
    texts.extend(norm.iter().flat_map(|n| n.extra.iter().map(String::as_str)));
    if let Some(rule) = norm.as_ref().and_then(|n| n.git_hold.clone()).or(raw_mode_git) {
        return Decision { rule: Some(rule), normalised: true, text_exempt: false, via: None, exempt };
    }
    let mut raw_only_hit = false;
    for (name, pat) in rules {
        let Some(pat) = pat.as_str() else { continue };
        match regex::RegexBuilder::new(pat).case_insensitive(true).build() {
            Ok(re) => {
                let hit = texts.iter().position(|t| re.is_match(t));
                if let Some(at) = hit {
                    let inline = cfg.get("inline_rules").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|r| r.as_str() == Some(*name)));
                    return Decision {
                        rule: Some(name.to_string()),
                        normalised: at > 0 && !re.is_match(command),
                        text_exempt: false,
                        via: inline.then_some("inline_code"),
                        exempt,
                    };
                }
                raw_only_hit |= norm.as_ref().is_some_and(|n| n.stripped) && re.is_match(command);
            }
            Err(e) => crate::discard::note("capacity_hold_rule", &format!("{name}: {e}")),
        }
    }
    if let (Some(n), Some(ncfg)) = (&norm, &ncfg) {
        // #969: an engine call the parsed exemption did not pass (a verb off the local list, or a list it can not read); only a
        // command word counts, never an argument that names the engine
        let unlisted = cfg.get("parsed").and_then(|p| p.get("unlisted_rule")).and_then(|v| v.as_str()).unwrap_or_default();
        let home = env_os(env, &ncfg.ro_home);
        if !unlisted.is_empty() && n.cmds.iter().any(|c| shellwords::is_engine_program(c, ncfg, home)) {
            return Decision { rule: Some(unlisted.to_string()), normalised: false, text_exempt: false, via: Some("engine_unlisted"), exempt };
        }
        if n.git_unknown.is_some() {
            let rule = cfg.get("git").and_then(|g| g.get("rule")).and_then(|v| v.as_str()).unwrap_or_default();
            if !rule.is_empty() {
                return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: None, exempt };
            }
        }
        // #920: a gh subcommand no list knows is a gh alias (or an extension); held as an unknown git subcommand is
        if n.gh_unknown.is_some() && !ncfg.gh_rule.is_empty() {
            return Decision { rule: Some(ncfg.gh_rule.clone()), normalised: true, text_exempt: false, via: Some("gh_unknown"), exempt };
        }
        // #920: a command name no list knows that is no binary on PATH: a shell alias or function defined earlier in the session.
        // #928: a tool only in a project-local tool directory (.venv/bin, node_modules/.bin, target/debug) inside the repo is known, and
        // (#929 review) its file is read as a script run by path is, so a planted tool that pushes is held for what it does
        let unknown = cfg.get("unknown");
        let rule = unknown.and_then(|u| u.get("rule")).and_then(|v| v.as_str()).unwrap_or_default();
        let lookup = unknown.and_then(|u| u.get("path_lookup")).and_then(|v| v.as_integer()) != Some(0);
        let path = env_os(env, unknown.and_then(|u| u.get("path_env")).and_then(|v| v.as_str()).unwrap_or_default());
        let dirs = shellwords::dirs(call_dir(cfg, payload), &n.cds, None);
        let mut local: Vec<String> = Vec::new();
        let mut unresolved = false;
        for c in &n.unknown_cmds {
            if lookup && shellwords::on_path(c, path) {
                continue;
            }
            match shellwords::local_tool(c, &dirs, &ncfg.local_dirs, &ncfg.repo_marker).filter(|_| lookup) {
                Some(p) => local.push(p.to_string_lossy().into_owned()),
                None => unresolved = true,
            }
        }
        if !local.is_empty() {
            exempt.push("local_tool");
        }
        if let Some(mut d) = capacity_script(cfg, payload, n, ncfg, rules, &local, &mut exempt, env) {
            exempt.append(&mut d.exempt);
            d.exempt = exempt;
            return d;
        }
        // #969: with `unknown.risky_only` 1 an unknown name is held only when the command also names something risky (`script.risky`)
        let risky_only = unknown.and_then(|u| u.get("risky_only")).and_then(|v| v.as_integer()) == Some(1);
        let risky = || {
            let pat = cfg.get("script").and_then(|s| s.get("risky")).and_then(|v| v.as_str()).unwrap_or_default();
            !pat.is_empty() && regex::RegexBuilder::new(pat).case_insensitive(true).build().is_ok_and(|re| re.is_match(&n.text))
        };
        if !rule.is_empty() && unresolved && (!risky_only || risky()) {
            return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: Some("unknown_command"), exempt };
        }
    }
    if !wrappers_read {
        let rule = cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default();
        return Decision { rule: Some(rule.to_string()), normalised: true, text_exempt: false, via: Some("wrapper_unsure"), exempt };
    }
    Decision { rule: None, normalised: false, text_exempt: raw_only_hit, via: None, exempt }
}

/// #920: the scripts a command runs by path (`./x.sh`, `bash x.sh`, `node x.js`; at most `script.max_refs` read in all), read when at
/// most `script.max_bytes` and matched by the same `rules` the command is (read the way the shell does, comments gone), and the
/// scripts each one runs in turn (`script.depth` levels); a relative path is read from the payload's cwd and each directory the
/// command `cd`s to, a leading `~` from `script.home_env`; the rules in `script.body_skip` are not matched in a script. Held under `script.rule_prefix` + the rule. A text script over
/// `max_bytes` but within `script.scan_bytes` is matched as written by the `script.scan_rules`. A script that is still bigger, binary or
/// unreadable is held under `script.rule_unread` only when the command is otherwise risky-looking (it matches `script.risky`), and
/// so is a relative one of the command itself that is not found from the call's directories (T-1207: the directory is missing or
/// wrong). An absolute path that is no file, a script another one names, or reading off (`max_bytes` 0) holds nothing.
#[allow(clippy::too_many_arguments)] // the request's environment joins the call, the config and the parsed command
pub fn capacity_script(
    cfg: &defaults::V,
    payload: &Value,
    n: &shellwords::Normalised,
    ncfg: &shellwords::Cfg,
    rules: &[(&str, defaults::V)],
    local: &[String],
    exempt: &mut Vec<&'static str>,
    env: &crate::reqenv::RequestEnv,
) -> Option<Decision> {
    let sc = cfg.get("script")?;
    let int = |k: &str| sc.get(k).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
    let text = |k: &str| sc.get(k).and_then(|v| v.as_str()).unwrap_or_default();
    let skip: Vec<&str> = sc.get("body_skip").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let raw_rules: Vec<&str> = sc.get("raw_rules").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let scan_rules: Vec<&str> = sc.get("scan_rules").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    let home = env_os(env, text("home_env"));
    let dirs = shellwords::dirs(call_dir(cfg, payload), &n.cds, home);
    let ro_home = env_os(env, &ncfg.ro_home);
    let compile = |pat: &str| regex::RegexBuilder::new(pat).case_insensitive(true).build().ok();
    let trusted: Vec<(&str, &str)> = sc
        .get("trusted")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|e| Some((e.get("path")?.as_str()?, e.get("sha256")?.as_str()?))).collect())
        .unwrap_or_default();
    let held = |name: &str| {
        Some(Decision {
            rule: Some(format!("{}{name}", text("rule_prefix"))),
            normalised: true,
            text_exempt: false,
            via: Some("script_read"),
            exempt: Vec::new(),
        })
    };
    let (mut unread, mut seen, mut queue) =
        (false, Vec::new(), n.scripts.iter().chain(local).map(|p| (p.clone(), 0, n.wrapper_scripts.contains(p))).collect::<std::collections::VecDeque<_>>());
    let mut inspected = Vec::new();
    while let Some((path, depth, required)) = queue.pop_front() {
        if seen.contains(&path) {
            if required && !inspected.contains(&path) {
                return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
            }
            continue;
        }
        if seen.len() >= int("max_refs") {
            if required || queue.iter().any(|(_, _, required)| *required) {
                return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
            }
            break;
        }
        seen.push(path.clone());
        // #969: the engine's own binary is no script (far over the read cap: it would be held as unread)
        if shellwords::is_engine_program(&path, ncfg, home) {
            if !exempt.contains(&"engine_program") {
                exempt.push("engine_program");
            }
            inspected.push(path.clone());
            continue;
        }
        // T-1181: a script in a place macOS guards (or on a volume) is opened off this thread; one that cannot be read there is
        // held under its own rule, whatever else the command names, so the call never counts as read-only
        let file = shellwords::script_file(&path, &dirs, home).map(|(full, _)| full);
        unread |= depth == 0 && int("max_bytes") > 0 && shellwords::unresolved(&path, file.as_deref(), home);
        let guarded = file
            .filter(|_| int("max_bytes") > 0)
            .map(|full| std::fs::canonicalize(&full).unwrap_or(full))
            .filter(|real| crate::fsgate::place_of(real).is_some());
        let blocked = || {
            Some(Decision {
                rule: Some(text("rule_blocked").to_string()),
                normalised: true,
                text_exempt: false,
                via: Some("script_blocked"),
                exempt: Vec::new(),
            })
        };
        if guarded.as_deref().is_some_and(|real| crate::fsgate::blocked(real).is_some()) {
            return blocked();
        }
        // #928: a script on the trusted list (its repo-relative path matches an entry's glob AND its content hash is the entry's) is
        // not matched; any edit changes the hash and the script is checked like any other
        if !trusted.is_empty() {
            let max = int("trusted_max_bytes");
            let id = match &guarded {
                None => shellwords::script_identity(&path, &dirs, home, max, &ncfg.repo_marker),
                Some(real) => {
                    let (p, d, h, marker) = (path.clone(), dirs.clone(), home.map(std::ffi::OsStr::to_os_string), ncfg.repo_marker.clone());
                    match crate::fsgate::run(real, move || shellwords::script_identity(&p, &d, h.as_deref(), max, &marker)) {
                        Ok(id) => id,
                        Err(_) => return blocked(),
                    }
                }
            };
            if let Some((rel, bytes)) = id {
                let sha = crate::hex::sha256_hex(&bytes);
                if trusted.iter().any(|(g, h)| shellwords::glob_match(g, &rel) && h.eq_ignore_ascii_case(&sha)) {
                    if !exempt.contains(&"trusted_script") {
                        exempt.push("trusted_script");
                    }
                    inspected.push(path.clone());
                    continue;
                }
            }
        }
        let (cap, scan) = (int("max_bytes"), int("scan_bytes"));
        let script = match &guarded {
            None => shellwords::read_script(&path, &dirs, home, cap, scan),
            Some(real) => {
                let (p, d, h) = (path.clone(), dirs.clone(), home.map(std::ffi::OsStr::to_os_string));
                match crate::fsgate::run(real, move || shellwords::read_script(&p, &d, h.as_deref(), cap, scan)) {
                    Ok(script) => script,
                    Err(_) => return blocked(),
                }
            }
        };
        match script {
            shellwords::Script::Text(body) => {
                let norm = shellwords::normalise(&body, ncfg);
                if required && norm.is_none() {
                    return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
                }
                if let Some(rule) = norm.as_ref().and_then(|n| n.git_hold.as_deref()).filter(|r| !skip.contains(r)) {
                    return held(rule);
                }
                let texts: Vec<&str> = match &norm {
                    Some(nb) => std::iter::once(nb.text.as_str()).chain(nb.extra.iter().map(String::as_str)).collect(),
                    None => vec![body.as_str()],
                };
                // a rule for what no reading can tell (`$cmd`) holds nearly every real script: `script.body_skip`
                for (name, pat) in rules.iter().filter(|(name, _)| !skip.contains(name)) {
                    if pat.as_str().and_then(compile).is_some_and(|re| texts.iter().any(|t| re.is_match(t))) {
                        return held(name);
                    }
                }
                // #928: a rule that reads quotes (an argv list: `['git', op]` against `['git', 'status']`) is matched on the script as written
                // too, since the shell reading drops the quotes that tell a name from a variable
                for (name, pat) in rules.iter().filter(|(name, _)| raw_rules.contains(name)) {
                    if pat.as_str().and_then(compile).is_some_and(|re| re.is_match(&body)) {
                        return held(name);
                    }
                }
                // #969 review: an engine call in the script is held as one at the top level is (engine-unlisted): unless the whole body
                // is a list the parsed read exemption passes (`ah-engine status` and plain reads); only a command word counts
                let unlisted = cfg.get("parsed").and_then(|p| p.get("unlisted_rule")).and_then(|v| v.as_str()).unwrap_or_default();
                if !unlisted.is_empty()
                    && !skip.contains(&unlisted)
                    && norm.as_ref().is_some_and(|nb| nb.cmds.iter().any(|c| shellwords::is_engine_program(c, ncfg, ro_home)))
                    && !capacity_parsed_read(cfg, &body, ncfg, env)
                {
                    return held(unlisted);
                }
                if norm.as_ref().is_some_and(|nb| nb.wrapper_unsure || nb.wrapper_reads.iter().any(|command| !capacity_read_only(cfg, command))) {
                    return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
                }
                // the scripts this one runs (`source ./lib.sh`, `sh other.sh`), read from the same directories the shell reads them from
                if depth < int("depth") {
                    queue.extend(norm.iter().flat_map(|nb| nb.scripts.iter().map(|p| (p.clone(), depth + 1, required || nb.wrapper_scripts.contains(p)))));
                } else if norm.as_ref().is_some_and(|nb| (required && !nb.scripts.is_empty()) || !nb.wrapper_scripts.is_empty()) {
                    return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
                }
                inspected.push(path.clone());
            }
            shellwords::Script::Large(body) => {
                if required {
                    return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
                }
                if let Some(rule) = shellwords::normalise(&body, ncfg).and_then(|n| n.git_hold).filter(|r| scan_rules.contains(&r.as_str())) {
                    return held(&rule);
                }
                for (name, pat) in rules.iter().filter(|(name, _)| scan_rules.contains(name)) {
                    if pat.as_str().and_then(compile).is_some_and(|re| re.is_match(&body)) {
                        return held(name);
                    }
                }
            }
            shellwords::Script::Unread | shellwords::Script::Skip if required => {
                return held(cfg.get("unreadable").and_then(|v| v.as_str()).unwrap_or_default());
            }
            shellwords::Script::Unread => unread = true,
            shellwords::Script::Skip => {}
        }
    }
    let risky = compile(text("risky")).filter(|_| !text("risky").is_empty());
    let rule = text("rule_unread");
    (unread && !rule.is_empty() && risky.is_some_and(|re| re.is_match(&n.text))).then(|| Decision {
        rule: Some(rule.to_string()),
        normalised: true,
        text_exempt: false,
        via: Some("script_unread"),
        exempt: Vec::new(),
    })
}

/// #928: `capacity-hashes [<path>...]`: the current sha256 of each file on the trusted-scripts list (`dispatch.capacity_hold` `script.trusted`),
/// found from the repo root of the current directory (the nearest parent holding `unknown.repo_marker`), with its state against the list,
/// and the hash of every path given with the entry to paste. Read-only: the list is only ever refreshed by an owner's edit.
pub fn cmd_capacity_hashes(p: &crate::clidata::Parsed) -> i32 {
    let cfg = defaults::raw("dispatch.capacity_hold");
    let marker = cfg.get("unknown").and_then(|u| u.get("repo_marker")).and_then(|v| v.as_str()).unwrap_or_default();
    let max = cfg.get("script").and_then(|s| s.get("trusted_max_bytes")).and_then(|v| v.as_integer()).and_then(|v| usize::try_from(v).ok()).unwrap_or_default();
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = cwd.ancestors().find(|a| !marker.is_empty() && a.join(marker).exists()).map(std::path::Path::to_path_buf);
    let mut rows: Vec<(&'static str, String, String)> = Vec::new();
    let (w_match, w_changed, w_missing, w_current) = (
        defaults::text("dispatch.msg_capacity_hash_match"),
        defaults::text("dispatch.msg_capacity_hash_changed"),
        defaults::text("dispatch.msg_capacity_hash_missing"),
        defaults::text("dispatch.msg_capacity_hash_current"),
    );
    let sha = |bytes: &[u8]| crate::hex::sha256_hex(bytes);
    for e in cfg.get("script").and_then(|s| s.get("trusted")).and_then(|v| v.as_array()).into_iter().flatten() {
        let (Some(path), Some(want)) = (e.get("path").and_then(|v| v.as_str()), e.get("sha256").and_then(|v| v.as_str())) else { continue };
        let found =
            root.as_ref().and_then(|r| shellwords::script_identity(&r.join(path).to_string_lossy(), &[], None, max, marker)).filter(|(rel, _)| rel == path);
        match found {
            Some((_, bytes)) => {
                let now = sha(&bytes);
                let state = if now.eq_ignore_ascii_case(want) { w_match } else { w_changed };
                rows.push((state, path.to_string(), now));
            }
            None => rows.push((w_missing, path.to_string(), String::new())),
        }
    }
    for a in p.rest.iter().filter(|a| !a.starts_with("--")) {
        match shellwords::script_identity(a, std::slice::from_ref(&cwd), None, max, marker) {
            Some((rel, bytes)) => rows.push((w_current, rel, sha(&bytes))),
            None => rows.push((w_missing, a.clone(), String::new())),
        }
    }
    let mut out = Vec::new();
    for (state, path, hash) in &rows {
        let word = *state;
        if p.json {
            out.push(serde_json::json!({"state": word, "path": path, "sha256": hash}).to_string());
        } else {
            out.push(defaults::render("dispatch.msg_capacity_hash_line", &[("state", &word), ("path", path), ("sha256", hash)]));
        }
    }
    println!("{}", out.join("\n"));
    0
}

/// #901: whether `command` is a plain read that passes `dispatch.capacity_hold` whatever words it names: the whole command matches
/// `read_only` (a read-only reader first, nothing chained, substituted or redirected) and does not match `read_only_unless` (a reader
/// flag that runs a command). Fails closed: an empty or uncompilable `read_only`, or an uncompilable `read_only_unless`, exempts
/// nothing, so the rules decide. The ah-hook launcher applies the same keys.
pub fn capacity_read_only(cfg: &defaults::V, command: &str) -> bool {
    let compile = |key: &str| -> Option<Result<regex::Regex, ()>> {
        let pat = cfg.get(key).and_then(|v| v.as_str()).filter(|p| !p.is_empty())?;
        Some(regex::RegexBuilder::new(pat).case_insensitive(true).build().map_err(|e| crate::discard::note("capacity_hold_rule", &format!("{key}: {e}"))))
    };
    let Some(Ok(read_only)) = compile("read_only") else { return false };
    if !read_only.is_match(command) {
        return false;
    }
    match compile("read_only_unless") {
        None => true,
        Some(Ok(unless)) => !unless.is_match(command),
        Some(Err(())) => false,
    }
}

/// #1305: whether one element of a plain read, as read (its punctuation kept), matches `read_only_unless` or `read_only_unless_elem` (a flag or program text that
/// writes or runs something: `find -delete`, `awk '{system(..)}'`, `sed -n 'w f'`). Fails closed: an uncompilable one denies.
pub fn capacity_read_denied(cfg: &defaults::V, elem: &str) -> bool {
    ["read_only_unless", "read_only_unless_elem"].iter().any(|key| {
        let Some(pat) = cfg.get(key).and_then(|v| v.as_str()).filter(|p| !p.is_empty()) else { return false };
        regex::RegexBuilder::new(pat).case_insensitive(true).build().map_or(true, |re| re.is_match(elem))
    })
}

/// #1305 round 3: whether an element of a plain read is a reader `parsed.readers` lists (sed, awk): then its argv is judged word
/// by word ([`shellwords::reader_words_ok`]) and no deny pattern matches it as read; its joined text is never judged (a space in a
/// quoted script reads there as a word boundary). `None` when the config lists no such reader: the text decides. A pattern that
/// does not compile refuses.
pub fn capacity_read_words(cfg: &defaults::V, words: &[String], elem: &str) -> Option<bool> {
    let name = words.first()?;
    let list = capacity_readers(cfg);
    list.iter().find(|r| &r.name == name)?;
    let is_match = |pat: &str, word: &str| regex::RegexBuilder::new(pat).case_insensitive(true).build().is_ok_and(|re| re.is_match(word));
    Some(shellwords::reader_words_ok(words, &list, &is_match) && !capacity_read_denied(cfg, elem))
}

/// The parsed read exemption (`dispatch.capacity_hold` `parsed`): `command` read as a list of pipelines ([`shellwords::read_only_parts`])
/// each of which is a plain read the whole of which matches the read pattern, or an engine-local verb whose pipe tail does or is a
/// `parsed.tail_ok` filter (`| jq ..`) and each of whose redirections matches `parsed.redirs` and not `parsed.redirs_unless` (#971).
/// Fails closed: a list that can not be read, or no pipeline at all, exempts nothing.
pub fn capacity_parsed_read(cfg: &defaults::V, command: &str, ncfg: &shellwords::Cfg, env: &crate::reqenv::RequestEnv) -> bool {
    let home = env_os(env, &ncfg.ro_home);
    let Some(parts) = shellwords::read_only_parts(command, ncfg, home) else { return false };
    if parts.is_empty() || !parts.iter().all(|p| capacity_part_ok(cfg, p)) {
        return false;
    }
    // #971 review: an engine call that writes a file passes only beside parts that can not run or load what it wrote: another
    // engine-local call that writes nothing, or a read matching `parsed.after_write` (no git: a repo's config can run a pager)
    let writers = parts.iter().filter(|p| capacity_writes(cfg, p)).count();
    writers == 0
        || writers == 1
            && parts.iter().filter(|p| !capacity_writes(cfg, p)).all(|p| match p {
                shellwords::Part::Read { texts, redirs, .. } => redirs.is_empty() && texts.iter().all(|t| capacity_parsed_regex(cfg, "after_write", t)),
                shellwords::Part::Local(..) => true,
            })
}

/// #971 review: whether `text` matches the `parsed.<key>` regular expression, read the way the ah-hook launcher reads it (ASCII,
/// case-insensitive, on bytes). An empty or uncompilable one matches nothing.
pub fn capacity_parsed_regex(cfg: &defaults::V, key: &str, text: &str) -> bool {
    let pat = cfg.get("parsed").and_then(|p| p.get(key)).and_then(|v| v.as_str()).unwrap_or_default();
    !pat.is_empty() && regex::bytes::RegexBuilder::new(pat).unicode(false).case_insensitive(true).build().is_ok_and(|re| re.is_match(text.as_bytes()))
}

/// #971 review: whether a redirection of an engine-local verb writes a file: it does not match `parsed.redirs_inert` (fd
/// duplication, /dev/null, an input from /dev/null). Fails closed: an empty or uncompilable `redirs_inert` makes every one a write.
pub fn capacity_redir_writes(cfg: &defaults::V, redir: &str) -> bool {
    !capacity_parsed_regex(cfg, "redirs_inert", redir)
}

/// Whether one part of the parsed read exemption passes: a read the whole of which matches the read pattern, or an engine-local
/// verb whose pipe tail does or is a `parsed.tail_ok` filter and whose redirections are harmless ([`capacity_redir_ok`]).
pub fn capacity_part_ok(cfg: &defaults::V, part: &shellwords::Part) -> bool {
    match part {
        // #1305: each element on its own: a listed reader that no deny pattern matches as read, or a program reader (`parsed.readers`) whose argv
        // passes word by word
        shellwords::Part::Read { texts, elems, redirs, words } => {
            texts.len() == elems.len()
                && words.len() == elems.len()
                && texts.iter().zip(elems).zip(words).all(|((t, e), w)| match capacity_read_words(cfg, w, e) {
                    Some(ok) => ok,
                    None => capacity_read_only(cfg, t) && !capacity_read_denied(cfg, e),
                })
                && redirs.iter().all(|r| capacity_parsed_regex(cfg, "redirs_inert", r) && capacity_redir_ok(cfg, r))
        }
        shellwords::Part::Local(tail, redirs) => {
            (tail.is_empty() || capacity_read_only(cfg, tail) || capacity_tail_ok(cfg, tail)) && redirs.iter().all(|r| capacity_redir_ok(cfg, r))
        }
    }
}

/// #971: `command` with each engine-local call that passes ([`shellwords::local_spans`], [`capacity_part_ok`]) replaced by
/// `parsed.mask` (a no-op command), `None` when there is none (or `mask` is empty: off). A call that writes a file
/// ([`capacity_writes`]) is never masked: what it writes may run. The ah-hook launcher applies the same keys.
pub fn capacity_mask(cfg: &defaults::V, command: &str, ncfg: &shellwords::Cfg, env: &crate::reqenv::RequestEnv) -> Option<String> {
    let mask = cfg.get("parsed").and_then(|p| p.get("mask")).and_then(|v| v.as_str()).filter(|m| !m.is_empty())?;
    let home = env_os(env, &ncfg.ro_home);
    let spans: Vec<_> =
        shellwords::local_spans(command, ncfg, home)?.into_iter().filter(|(_, p)| capacity_part_ok(cfg, p) && !capacity_writes(cfg, p)).collect();
    if spans.is_empty() {
        return None;
    }
    let mut out = command.to_string();
    for (range, _) in spans.iter().rev() {
        out.replace_range(range.clone(), mask);
    }
    Some(out)
}

/// #971: whether a redirection of an engine-local verb (operator and target joined: `2>&1`, `>/dev/null`, `>>/tmp/x`) is harmless:
/// it matches `parsed.redirs` and not `parsed.redirs_unless`. Fails closed: an empty or uncompilable `redirs`, or an uncompilable
/// `redirs_unless`, passes none.
pub fn capacity_redir_ok(cfg: &defaults::V, redir: &str) -> bool {
    // #971 review: ASCII on bytes, as the ah-hook launcher reads it, so both sides pass the same redirections
    let pat = |k: &str| cfg.get("parsed").and_then(|p| p.get(k)).and_then(|v| v.as_str()).unwrap_or_default();
    let re = |p: &str| regex::bytes::RegexBuilder::new(p).unicode(false).case_insensitive(true).build();
    let (ok, unless) = (pat("redirs"), pat("redirs_unless"));
    !ok.is_empty() && re(ok).is_ok_and(|r| r.is_match(redir.as_bytes())) && (unless.is_empty() || re(unless).is_ok_and(|r| !r.is_match(redir.as_bytes())))
}

/// #971 review: whether an engine-local call writes a file ([`capacity_redir_writes`]): it is never masked, since what it wrote
/// may be run or loaded by the rest of the list (`> /tmp/x/r.sh; cd /tmp/x; sh < r.sh`), however that is spelled.
pub fn capacity_writes(cfg: &defaults::V, part: &shellwords::Part) -> bool {
    matches!(part, shellwords::Part::Local(_, redirs) if redirs.iter().any(|r| capacity_redir_writes(cfg, r)))
}

/// Whether the pipe tail of an engine-local verb is one of the filters `parsed.tail_ok` names (`jq`, `python3 -m json.tool`), the
/// whole of it; empty or uncompilable = none (only `read_only` passes a tail then). Code a tail would run (`python3 -c`) is no filter.
pub fn capacity_tail_ok(cfg: &defaults::V, tail: &str) -> bool {
    let pat = cfg.get("parsed").and_then(|p| p.get("tail_ok")).and_then(|v| v.as_str()).unwrap_or_default();
    !pat.is_empty() && regex::RegexBuilder::new(pat).case_insensitive(true).build().is_ok_and(|re| re.is_match(tail))
}

thread_local! {
    /// Set by the client while its last call was skipped because the daemon is paused by the crash-loop latch: (how long until the
    /// cooldown ends and the engine is tried again, how long until the hold itself lifts). A hold made then says so
    /// ([`capacity_held`]) instead of blaming load. None otherwise.
    static CRASHLOOP_LEFT: std::cell::Cell<Option<(std::time::Duration, std::time::Duration)>> = const { std::cell::Cell::new(None) };
}

/// The client's last call was (`Some((cooldown left, hold left))`) or was not (`None`) skipped under the crash-loop latch: the next
/// [`capacity_held`] on this thread words its hold accordingly.
pub fn set_crashloop_hold(left: Option<(std::time::Duration, std::time::Duration)>) {
    CRASHLOOP_LEFT.with(|c| c.set(left));
}

/// Whether the client's last call was skipped under the crash-loop latch ([`set_crashloop_hold`]). The pause holds risky calls whatever
/// `dispatch.failure_mode` says for `capacity`: that setting is for load, and `closed` there must not let more through.
pub fn crashloop_paused() -> bool {
    CRASHLOOP_LEFT.with(|c| c.get().is_some())
}

/// The answer for a guard call no check could decide for lack of capacity: held (exit 2, `dispatch.msg_capacity_hold`, a reason and a
/// retry hint) when [`capacity_hold`] puts it in a hold class, else `None` (it passes).
pub fn capacity_held(event: &str, payload: &Value) -> Option<Outcome> {
    // the hook client's own call: its process environment IS the host's
    let d = capacity_decide_in(payload, &crate::reqenv::RequestEnv::capture());
    for e in &d.exempt {
        note(Note::Advisory("capacity_hold", e));
    }
    if d.text_exempt {
        note(Note::Advisory("capacity_hold", "text_exempt"));
    }
    let rule = d.rule?;
    if d.normalised {
        note(Note::Advisory("capacity_hold", "normalised"));
    }
    if let Some(via) = d.via {
        note(Note::Advisory("capacity_hold", via));
    }
    let tool = payload.get("tool_name").and_then(Value::as_str).unwrap_or_default();
    note(Note::Abandoned("dispatch:capacity_hold", &format!("{event}: {rule}")));
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_capacity_hold", event, &rule);
    let paused = CRASHLOOP_LEFT.with(std::cell::Cell::get);
    let key = match (paused, d.via == Some("engine_unlisted")) {
        (Some(_), true) => "dispatch.msg_capacity_hold_crashloop_engine",
        (Some(_), false) => "dispatch.msg_capacity_hold_crashloop",
        (None, true) => "dispatch.msg_capacity_hold_engine",
        (None, false) => "dispatch.msg_capacity_hold",
    };
    let minutes = |d: std::time::Duration| d.as_secs().div_ceil(defaults::num("dispatch.crashloop_minute_secs")).max(1);
    let (resume, lifts) = paused.map_or((0, 0), |(cooldown, hold)| (minutes(cooldown), minutes(hold)));
    let msg = defaults::render(key, &[("tool", &tool), ("rule", &rule), ("minutes", &resume), ("lifts", &lifts)]);
    Some(Outcome { out: String::new(), code: 2, err: format!("{msg}\n") })
}

/// A guard event let through on the capacity path: counted (`dispatch:capacity`, a telemetry `dispatcher-capacity` allow) and
/// logged (`dispatch_no_node_open`), as any path the engine could not decide; the caller tells the session once.
pub fn capacity_pass(event: &str, why: &str) {
    note(Note::Abandoned("dispatch:capacity", &format!("{event}: {why}")));
    note(Note::NoNodeAllow(event));
    crate::discard::harmless(crate::limits::ensure_private_dir(&crate::paths::dir())); // keep: a failure surfaces at the next create in that directory
    health::log_event("dispatch_no_node_open", event, &defaults::render("dispatch.msg_no_node_event", &[("path", &"capacity"), ("why", &why)]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn push(extra: Value) -> Value {
        let mut p = serde_json::json!({"session_id": "s1", "cwd": "/tmp", "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "git push --force origin main"}});
        if let (Some(m), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        p
    }

    /// A hold made while the crash-loop latch pauses the engine says so and when it resumes, not "too busy" (Claude and Codex payloads).
    #[test]
    fn a_crash_loop_hold_says_the_engine_is_paused_and_when_it_resumes() {
        let busy_lead = defaults::text("dispatch.msg_capacity_hold").split('{').next().unwrap_or("").trim().to_string();
        for (host, payload) in [("claude", push(serde_json::json!({}))), ("codex", push(serde_json::json!({"turn_id": "t1", "model": "gpt"})))] {
            set_crashloop_hold(None);
            let load = capacity_held("PreToolUse", &payload).unwrap_or_else(|| panic!("{host}: a force push is held"));
            assert!(load.err.contains(&busy_lead), "{host}: load keeps its own text: {}", load.err);
            set_crashloop_hold(Some((Duration::from_secs(14 * 60 + 1), Duration::from_secs(5 * 60))));
            let held = capacity_held("PreToolUse", &payload).unwrap_or_else(|| panic!("{host}: held under the latch"));
            set_crashloop_hold(None);
            assert_eq!(held.code, 2, "{host}");
            assert!(held.err.contains("paused after repeated restarts"), "{host}: names the cause: {}", held.err);
            assert!(held.err.contains("resumes in about 15 min") && held.err.contains("(about 5 min)"), "{host}: says when: {}", held.err);
            assert!(!held.err.contains("too busy"), "{host}: no longer blames load: {}", held.err);
            assert!(
                held.err.contains("checks are off") && held.err.contains("Retry once the engine resumes"),
                "{host}: says plainly that checks are off meanwhile: {}",
                held.err
            );
        }
    }

    /// The pause is told apart from load whatever the capacity failure mode is: the hold does not read `dispatch.failure_mode`.
    #[test]
    fn the_crash_loop_pause_is_known_to_the_hold_path() {
        set_crashloop_hold(None);
        assert!(!crashloop_paused());
        set_crashloop_hold(Some((Duration::from_secs(60), Duration::from_secs(60))));
        assert!(crashloop_paused());
        set_crashloop_hold(None);
    }

    /// An engine call held under the latch keeps the engine hold's list of verbs that still work, says the pause and that checks are off,
    /// and is not called irreversible.
    #[test]
    fn a_crash_loop_hold_of_an_engine_call_keeps_the_list_of_verbs_that_still_work() {
        let payload = push(serde_json::json!({"tool_input": {"command": "ah-engine config set some.key value"}}));
        set_crashloop_hold(Some((Duration::from_secs(14 * 60 + 1), Duration::from_secs(5 * 60))));
        let held = capacity_held("PreToolUse", &payload);
        set_crashloop_hold(None);
        let held = held.expect("an unlisted engine verb is held");
        assert!(held.err.contains("paused after repeated restarts") && held.err.contains("resumes in about 15 min"), "{}", held.err);
        assert!(held.err.contains("read-only and local verbs") && held.err.contains("checks are off"), "{}", held.err);
        assert!(!held.err.contains("irreversible") && !held.err.contains("too busy"), "{}", held.err);
    }

    /// T-1181: a script run by path in a guarded place that does not open holds the call under its own rule, so it is never read
    /// as a read-only call, and the worker is not left waiting.
    #[test]
    fn a_script_that_cannot_be_opened_is_held_as_blocked() {
        let _one = crate::fsgate::TEST_SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = crate::testtmp::path(format!("ah-capfs-{}", std::process::id()));
        crate::discard::harmless(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("guarded")).unwrap();
        let root = std::fs::canonicalize(dir.join("guarded")).unwrap();
        std::fs::write(root.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        let pipe = dir.join("answer");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        crate::fsgate::test_place(&root, &pipe);
        let payload = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "./run.sh"}, "cwd": root});
        let started = std::time::Instant::now();
        assert_eq!(capacity_decide(&payload).rule.as_deref(), Some("script-blocked"));
        assert!(started.elapsed() < Duration::from_secs(5));
        // the answer: every held open returns, and the script is read again
        // read and write: a write-only open would wait for a reader, and hang the test when no helper is held
        let writer = std::fs::OpenOptions::new().read(true).write(true).open(&pipe).unwrap();
        let limit = std::time::Instant::now() + Duration::from_secs(10);
        while crate::fsgate::is_marked(&root.join("run.sh")) {
            assert!(std::time::Instant::now() < limit, "the mark never cleared");
            std::thread::sleep(Duration::from_millis(5));
        }
        // a loaded machine may take longer than one wait, which holds the call again until that helper returns
        let limit = std::time::Instant::now() + Duration::from_secs(30);
        while capacity_decide(&payload).rule.as_deref() == Some("script-blocked") {
            assert!(std::time::Instant::now() < limit, "the script is still held after the answer");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(writer);
    }
}
