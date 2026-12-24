//! Caller roles (owner feature 22): who may run which engine verb.
//!
//! The matrix, the role names, the markers and every text are plugin data (`engine/defaults/roles.toml`); this module only
//! reads them. The command line can see the process environment only, so it knows two roles: a DevSwarm workspace child
//! (`DEVSWARM_SOURCE_BRANCH` non-empty) and everything else (the main session). A subagent or a Codex session is told apart
//! from the hook payload, which the PreToolUse `engine-role-guard` check reads before the command runs. A wrapper may
//! declare a narrower role in `ANTIHALL_ROLE`; it can never widen what the environment allows.
use crate::defaults::{self, V};
use crate::reqenv::RequestEnv;
use ah_harness::harness::detect::{RequestHarness, for_request_current, for_request_current_cli, for_request_current_in};
pub use ah_harness::harness::lineage::ChainHarness;

/// One verb's row of the matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The feature area (a key of `roles.groups`).
    pub group: &'static str,
    /// The roles that may run it.
    pub roles: Vec<&'static str>,
    /// The roles limited to acting on themselves.
    pub self_only: Vec<&'static str>,
    /// Arguments that make a run owner-level.
    pub owner_args: Vec<&'static str>,
    /// Owner arguments count only as the first bare word (the verb), not anywhere in the command.
    pub owner_first_word: bool,
    /// Owner arguments a role of `self_only` may still run on itself (the self check then holds it to its own id).
    pub self_owner_args: Vec<&'static str>,
    /// Read-only forms a role outside `roles` may still run: per form (the call's one and only argument, "" for none), the extra roles.
    pub form_roles: Vec<(&'static str, Vec<&'static str>)>,
    /// Subcommands a role outside `roles` may still run: per subcommand (the call's first argument), the extra roles; never with an owner argument.
    pub sub_roles: Vec<(&'static str, Vec<&'static str>)>,
}

/// The row of `verb`, if the matrix has one.
pub fn row(verb: &str) -> Option<Row> {
    defaults::raw("roles.matrix").get(verb).map(parse_row)
}

/// The row that judges this call of `role`: the matrix's own, which always wins. A verb the matrix has no row for (an owner-edited
/// or older roles.toml) would mean allowed, so an owner-level call by a role outside `roles.owner_roles` is judged by the shipped
/// floor row (`roles.matrix_floor`). Every other call with no row stays unjudged. Twin of `roles.rowFor` in `00-core.js`.
pub fn row_for(role: &str, verb: &str, args: &[String]) -> Option<Row> {
    row(verb).or_else(|| if defaults::list("roles.owner_roles").contains(&role) { None } else { floor_row(verb, args) })
}

/// The shipped floor row (`roles.matrix_floor`) of an owner-level call, whoever makes it.
fn floor_row(verb: &str, args: &[String]) -> Option<Row> {
    // an older plugin the gate reads has no floor key
    let floor = defaults::shipped_if_present("roles.matrix_floor")?.get(verb).map(parse_row)?;
    owner_level(&floor, args).then_some(floor)
}

fn parse_row(r: &'static V) -> Row {
    let list = |k: &str| r.get(k).map(V::strings).unwrap_or_default();
    Row {
        group: r.str_field("group"),
        roles: list("roles"),
        self_only: list("self_only"),
        owner_args: list("owner_args"),
        owner_first_word: r.get("owner_first_word").and_then(V::as_bool).unwrap_or(false),
        self_owner_args: list("self_owner_args"),
        form_roles: r.get("form_roles").and_then(V::as_table).map(|t| t.iter().map(|(k, v)| (*k, v.strings())).collect()).unwrap_or_default(),
        sub_roles: r.get("sub_roles").and_then(V::as_table).map(|t| t.iter().map(|(k, v)| (*k, v.strings())).collect()).unwrap_or_default(),
    }
}

/// Every verb the matrix names, in file order.
pub fn verbs() -> Vec<&'static str> {
    defaults::raw("roles.matrix").as_table().map(|t| t.iter().map(|(k, _)| *k).collect()).unwrap_or_default()
}

/// The role names, most specific first.
pub fn names() -> Vec<&'static str> {
    defaults::list("roles.names")
}

/// What the harness serving this request says about the caller. Role and identity come from the harness file (#1106); an op-backed
/// answer runs the seam's read-only lookup, an env-only one (DevSwarm) runs no op.
fn resolve(env: &RequestEnv) -> RequestHarness {
    let mut map = env.to_map();
    match env.peer_pid() {
        // a daemon request: the ancestry walk starts at the sender (0 = unknown, an agent)
        Some(pid) => {
            map.insert(defaults::text("request_env.peer_pid_key").to_string(), pid.to_string());
            for_request_current(&map)
        }
        // the command line, in the caller's own process
        None => for_request_current_cli(&map),
    }
}

/// Restrictive worker evidence from the request's real sender or its explicit narrowing marker.
/// The marker never supplies a positive mailbox identity or owner proof.
pub fn cm_worker_restricted(env: &RequestEnv) -> bool {
    if !defaults::has("cm.env_worker") {
        return false;
    }
    let marked = defaults::shipped("cm.env_worker").as_str().is_some_and(|key| env.get(key).is_some_and(|v| !v.is_empty()));
    marked || crate::procid::cm_worker_origin_from(env.peer_pid().unwrap_or_else(std::process::id)).is_some()
}

fn cm_worker_check(worker: bool, verb: &str, args: &[String]) -> Result<(), String> {
    if !worker || help_only(args) {
        return Ok(());
    }
    let spawn = defaults::shipped("cm.verb_spawn").as_str();
    let agents = defaults::shipped("cm.agents_verb").as_str();
    // the floor too: this check holds with the role switch off, so a matrix without the row must not open it
    let restricted = defaults::shipped("cm.restricted_role").as_str().unwrap_or_default();
    if row_for(restricted, verb, args).is_some_and(|r| owner_level(&r, args)) || (agents == Some(verb) && bare_words(args).first().copied() == spawn) {
        return Err(defaults::text("cm.msg_restricted").to_string());
    }
    Ok(())
}

/// Whether the caller is inside a child workspace: the serving harness's answer, or, when no harness serves the call (none
/// detected, switched off, a tie, nothing loaded), the legacy branch variable (kept readable: a non-empty value is a child).
fn in_workspace(env: &RequestEnv, h: &RequestHarness) -> bool {
    if h.name.is_some() { h.is_child } else { env.get(defaults::text("roles.branch_env")).is_some_and(|v| !v.is_empty()) }
}

/// The caller's own workspace id: the serving harness's uniform field when one serves the call (no DevSwarm builder id is
/// invented for another harness, as `builder_id_for` in the wake watcher), else the legacy builder variable.
fn own_id(env: &RequestEnv, h: &RequestHarness) -> String {
    if h.name.is_some() {
        h.workspace_id().filter(|v| !v.trim().is_empty()).unwrap_or_default().to_string()
    } else {
        env.get(defaults::text("roles.builder_env")).map(str::to_string).unwrap_or_default()
    }
}

/// Owner force: why a prompt delivered with the daemon request environment `env` (its sender named, see [`resolve`]) from the
/// session directory `cwd` (the payload's) is not the owner's consent, as the label key of the refusal; `None` when the caller is the
/// main session or a harness's Primary, the same resolution the command-line gate makes (which runs its lookups in the caller's own
/// directory: a lookup such as Orca's `worktree current` answers for the directory it runs in, so the daemon runs it in the
/// session's). A workspace child, a harness child, an unresolved caller, an incomplete environment and a declared role narrower than
/// an owner role never give consent.
pub fn consent_refusal(env: &RequestEnv, cwd: Option<&str>) -> Option<&'static str> {
    consent_refusal_with(env, cwd, &consent_resolve)
}

/// Whether this process's settings ARE the installed plugin's (#1282): an install record names a root and the active snapshot was
/// read from it. The daemon asks this: a hook request's plugin-root variable can move its settings to another root (`cfgstore`
/// offer_root, then the watcher's reload).
pub fn daemon_on_installed_root() -> bool {
    crate::bootstrap::owner_installed_root().is_some_and(|i| defaults::root().is_some_and(|r| crate::bootstrap::same_root(&r, &i)))
}

/// The harness resolution of owner-force consent, daemon side (#1282): the INSTALLED plugin's harness files whenever the daemon's
/// settings were moved to another root, so a copy a hook request named cannot make a child's prompt count as the Primary's. The
/// running plugin's files when they are the installed ones (one cached registry), and when no install record exists (owner force
/// is the way past the fail-closed owner lock, so it is not failed closed itself: a residual, see #1282).
pub fn consent_resolve(map: &ah_harness::harness::detect::EnvMap, cwd: Option<&str>) -> RequestHarness {
    consent_resolve_in(crate::bootstrap::owner_installed_root().as_deref(), map, cwd)
}

/// [`consent_resolve`] with the installed root given (`None`: no install record).
pub fn consent_resolve_in(installed: Option<&std::path::Path>, map: &ah_harness::harness::detect::EnvMap, cwd: Option<&str>) -> RequestHarness {
    match installed {
        Some(root) if !defaults::root().is_some_and(|r| crate::bootstrap::same_root(&r, root)) => {
            crate::metrics::bump("owner_force_installed_root", &[]);
            let reg = ah_harness::harness::load::current_readonly_for(root, crate::bootstrap::owner_lkg_dir().as_deref());
            ah_harness::harness::detect::for_request_with_cwd(
                &reg,
                map,
                cwd,
                &ah_harness::harness::runner::System::configured(),
                &ah_harness::harness::tele::FileSink,
            )
        }
        _ => for_request_current_in(map, cwd),
    }
}

/// [`consent_refusal`] with the harness resolution given (`resolve(request environment map, session directory)`): the daemon passes
/// the running plugin's harnesses ([`for_request_current_in`]); a test passes the shipped harness files with a stub host CLI.
pub fn consent_refusal_with(
    env: &RequestEnv,
    cwd: Option<&str>,
    resolve: &dyn Fn(&ah_harness::harness::detect::EnvMap, Option<&str>) -> RequestHarness,
) -> Option<&'static str> {
    if env.is_incomplete() {
        return Some("owner_force.reason_unresolved");
    }
    let mut map = env.to_map();
    map.insert(defaults::text("request_env.peer_pid_key").to_string(), env.peer_pid().unwrap_or(0).to_string());
    consent_refusal_for(env, &resolve(&map, cwd.filter(|c| !c.is_empty())))
}

/// [`consent_refusal`] for an already resolved harness (the pure core; tests drive it with a scripted lookup).
pub fn consent_refusal_for(env: &RequestEnv, h: &RequestHarness) -> Option<&'static str> {
    if cm_worker_restricted(env) {
        return Some("owner_force.reason_child");
    }
    if env.is_incomplete() {
        return Some("owner_force.reason_unresolved");
    }
    // a detection tie (several harnesses matched, none named) is no failed lookup: its own label, which the role-lookup fallback
    // never reuses (owner_force.primary_reuse_ms covers a lookup that gave no answer, not an ambiguous harness)
    if h.role_unresolved && h.name.is_none() && !h.tie.is_empty() {
        return Some("owner_force.reason_tie");
    }
    if h.role_unresolved {
        return Some("owner_force.reason_unresolved");
    }
    if h.is_child || in_workspace(env, h) {
        return Some("owner_force.reason_child");
    }
    if !defaults::list("roles.owner_roles").contains(&resolved_role(env, h, false)) {
        return Some("owner_force.reason_not_primary");
    }
    None
}

/// The role of a command-line caller, from its environment.
pub fn role_from_env(env: &RequestEnv) -> &'static str {
    role_for(env, &resolve(env))
}

/// [`role_from_env`] for an already resolved harness (the pure core; tests drive it with a scripted lookup).
pub fn role_for(env: &RequestEnv, h: &RequestHarness) -> &'static str {
    resolved_role(env, h, cm_worker_restricted(env))
}

fn resolved_role(env: &RequestEnv, h: &RequestHarness, worker: bool) -> &'static str {
    if worker {
        return defaults::shipped("cm.restricted_role").as_str().unwrap_or_else(|| defaults::text("harness.role_unresolved"));
    }
    if h.role_unresolved {
        return h.role();
    }
    let names = names();
    let floor = if in_workspace(env, h) { "workspace" } else { "main" };
    // a declared role may only narrow: it counts when it is at least as specific as what the environment proves
    match env.get(defaults::text("roles.declared_env")).and_then(|d| names.iter().copied().find(|n| *n == d)) {
        Some(d) if names.iter().position(|n| *n == d) <= names.iter().position(|n| *n == floor) => d,
        _ => names.iter().copied().find(|n| *n == floor).unwrap_or(floor),
    }
}

/// A call whose only arguments are help requests (`roles.help_args`): the engine prints usage and nothing else, so no role and no
/// owner-verb lock refuses it. This is the command-line twin of `roles.helpOnly` in `engine/logic/lib/00-core.js` (the hook judge):
/// both read the same list and must change together.
pub fn help_only(args: &[String]) -> bool {
    let help = defaults::list("roles.help_args");
    !args.is_empty() && args.iter().all(|a| help.contains(&a.as_str()))
}

/// The words an `owner_first_word` row judges as the verb. Two executors read the line: the store reader (`mesh dump`) and the
/// workspace front take the first word once the JSON flag is set aside (`clidata` strips it), and the mesh front takes the first word
/// of [`bare_words`] (a flag there takes the next word as its value). A bare `--` is set aside too. Each reading's first word counts,
/// and so does the word after a help verb (`help skip`), so no flag and no help word in front can hide the verb from either executor.
pub fn verb_candidates(args: &[String]) -> Vec<&str> {
    let json = defaults::text("mesh_write.roles_json_flag");
    let help = defaults::text("mesh_write.verb_help");
    let stripped: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != json && *a != "--").collect();
    let mut out = Vec::new();
    for words in [stripped, bare_words(args)] {
        let n = if words.first() == Some(&help) { 2 } else { 1 };
        out.extend(words.into_iter().take(n));
    }
    out
}

/// The owner arguments the call carries, read as the row reads them (only the verb for an `owner_first_word` row).
fn owner_words<'a>(r: &Row, args: &'a [String]) -> Vec<&'a str> {
    let words: Vec<&str> = if r.owner_first_word { verb_candidates(args) } else { args.iter().map(String::as_str).collect() };
    words.into_iter().filter(|a| r.owner_args.contains(a)).collect()
}

fn has_owner_argument(r: &Row, args: &[String]) -> bool {
    !owner_words(r, args).is_empty()
}

/// Whether a `self_only` role runs an owner-level call that the row lets it run on itself (`self_owner_args`): every owner argument
/// it carries is listed there. The self check that follows holds it to its own id.
fn self_owner_form(r: &Row, role: &str, args: &[String]) -> bool {
    let words = owner_words(r, args);
    r.self_only.contains(&role) && !words.is_empty() && words.iter().all(|w| r.self_owner_args.contains(w))
}

fn owner_level(r: &Row, args: &[String]) -> bool {
    let owner_roles = defaults::list("roles.owner_roles");
    has_owner_argument(r, args) || r.roles.iter().all(|role| owner_roles.contains(role))
}

/// Whether a hook payload is a subagent's, read as the role guard reads it (`coordinator.subagentByPayload` in `00-core.js`): a
/// Codex payload (every `coordinator_work.codex_markers` field a non-empty string) is one when an agent marker is present and not
/// null, any other when a marker is truthy.
pub fn subagent_payload(p: &serde_json::Value) -> bool {
    use serde_json::Value;
    let codex = defaults::list("coordinator_work.codex_markers").iter().all(|k| p.get(k).and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
    defaults::list("coordinator_work.agent_markers").iter().any(|k| match p.get(k) {
        None | Some(Value::Null) => false,
        Some(_) if codex => true,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(_) => true,
    })
}

/// The refusal for a subagent's Bash command whose role guard could not answer: the first owner-level engine call, or call of a
/// form closed to a subagent (`roles.session_forms`), among `calls`
/// (the words of each command the shell would run, `script::shell_runs::calls`); `None` when there is none, or the guard is switched
/// off or skipped. Text that only names a call (a commit message, a search pattern) is no call. A program, verb or owner argument
/// the shell builds from a variable is not seen.
pub fn unanswered_refusal(calls: &[Vec<String>], env: &RequestEnv) -> Option<String> {
    let settings = crate::checks::git::util::Settings::from_env(env);
    if !crate::checks::guardkit::settings::get_bool(&settings, defaults::shipped("roles.sw_guard"))
        || crate::checks::guardkit::settings::is_skipped(&settings, defaults::text("roles.guard_name"))
    {
        return None;
    }
    calls.iter().find_map(|words| owner_call_refusal(words, env))
}

/// [`unanswered_refusal`] for one command, its first word the program: the engine, a script that wraps one of its verbs, or a shell
/// (`git.shell_verbs`) running such a script.
fn owner_call_refusal(words: &[String], env: &RequestEnv) -> Option<String> {
    let programs = defaults::list("owner_force.engine_programs");
    let value_flags = defaults::list("owner_force.value_flags");
    let scripts = defaults::raw("roles.engine_scripts");
    let base = |w: &str| w.rsplit('/').next().unwrap_or(w).to_string();
    let mut rest = words.iter().map(String::as_str);
    let mut name = base(rest.next()?);
    let shell = defaults::list("git.shell_verbs").contains(&name.as_str());
    if shell {
        name = base(rest.find(|w| !w.starts_with('-'))?);
    }
    let verb = match scripts.get(&name) {
        Some(script) => script.str_field("verb"),
        None if !shell && programs.contains(&name.as_str()) => loop {
            let w = rest.next()?;
            if !w.starts_with('-') {
                break w;
            }
            if value_flags.contains(&w) {
                rest.next();
            }
        },
        None => return None,
    };
    let args = crate::ownerforce::strip_flag(&rest.map(str::to_string).collect::<Vec<_>>());
    // a form closed to a subagent (roles.session_forms) needs no row and no owner argument: the command line cannot refuse it
    let forbidden = match session_form_refusal("subagent", verb, &args) {
        Some(refusal) => refusal,
        None => {
            if !owner_level(&row_for("subagent", verb, &args)?, &args) {
                return None;
            }
            check_role("subagent", verb, &args, env, &RequestHarness::default()).err()?
        }
    };
    // the guard did not judge this call, so say that and ask for a retry; an older plugin has no such text
    Some(defaults::text_if_shipped("roles.msg_guard_unavailable").map_or(forbidden, |t| defaults::fill(t, &[("verb", &verb)])))
}

/// The refusal of a `roles.session_forms` call by `role` (twin of `roles.sessionForm` in `00-core.js`): a one-word form is the first
/// argument, a form of several words has each among the arguments, a `--flag` word also as `--flag=value`. An older plugin has no
/// such keys.
fn session_form_refusal(role: &str, verb: &str, args: &[String]) -> Option<String> {
    let denied = defaults::shipped_if_present("roles.session_forms_deny")?.strings();
    if !denied.contains(&role) || help_only(args) {
        return None;
    }
    let has = |w: &str| args.iter().any(|a| a == w || (w.starts_with('-') && a.strip_prefix(w).is_some_and(|r| r.starts_with('='))));
    let forms = defaults::shipped_if_present("roles.session_forms")?.get(verb)?.strings();
    let form = forms.into_iter().find(|f| if f.contains(' ') { f.split(' ').all(has) } else { args.first().is_some_and(|a| a == f) })?;
    let own = defaults::shipped_if_present("roles.session_forms_msg").and_then(|t| t.get(verb)).and_then(V::as_str);
    let text = own.or_else(|| defaults::text_if_shipped("roles.msg_session_form"))?;
    Some(defaults::fill(text, &[("verb", &verb), ("form", &form)]))
}

fn owner_hint(verb: &str, mut refusal: String) -> String {
    if defaults::list("mesh_write.roles_afk_hint_verbs").contains(&verb) {
        refusal.push(' ');
        refusal.push_str(defaults::text("mesh_write.roles_msg_afk_hint"));
    }
    refusal
}

/// Whether `role` may run `verb` with `args`, and the refusal text when not. A verb with no row is not this module's to
/// judge (an unknown verb fails elsewhere); the switch `context.roleGuard` is read by the caller.
pub fn check(role: &str, verb: &str, args: &[String], env: &RequestEnv) -> Result<(), String> {
    check_for(role, verb, args, env, &resolve(env))
}

/// [`check`] for an already resolved harness (the gate resolves once and passes it to both the role and the check).
pub fn check_for(role: &str, verb: &str, args: &[String], env: &RequestEnv, h: &RequestHarness) -> Result<(), String> {
    let worker = cm_worker_restricted(env);
    cm_worker_check(worker, verb, args)?;
    let role = if worker { resolved_role(env, h, worker) } else { role };
    check_role(role, verb, args, env, h)
}

fn check_role(role: &str, verb: &str, args: &[String], env: &RequestEnv, h: &RequestHarness) -> Result<(), String> {
    let Some(r) = row_for(role, verb, args) else { return Ok(()) };
    if help_only(args) {
        return Ok(());
    }
    // a self form (`self_owner_args`) is not owner-level for its self-only role: the self check below confines it to the caller's id
    let self_form = self_owner_form(&r, role, args);
    let owner = has_owner_argument(&r, args) && !self_form;
    let owner_roles = defaults::list("roles.owner_roles");
    let allowed_list = |owner_level: bool| {
        let pool: Vec<&str> = if owner_level { r.roles.iter().copied().filter(|x| owner_roles.contains(x)).collect() } else { r.roles.clone() };
        pool.join(", ")
    };
    let owner_level = owner_level(&r, args) && !self_form;
    // a listed read-only form (`form_roles`) is the call's one argument ("" when it has none): it admits its extra roles and nothing else
    let form = args.first().map_or("", String::as_str);
    let form_ok = args.len() <= 1 && r.form_roles.iter().any(|(f, rs)| *f == form && rs.contains(&role));
    // a listed subcommand (`sub_roles`) is the call's first argument: it admits its extra roles for that subcommand only, never owner-level
    let sub_ok = !owner && args.first().is_some_and(|a| r.sub_roles.iter().any(|(f, rs)| f == a && rs.contains(&role)));
    if !(r.roles.contains(&role) || form_ok || sub_ok)
        || (owner && !owner_roles.contains(&role))
        || (owner_level && h.require_resolved_lookup && !h.is_primary())
    {
        let why = if owner { defaults::text("roles.msg_why_owner") } else { defaults::text("roles.msg_why_other") };
        return Err(owner_hint(
            verb,
            defaults::render("roles.msg_refuse", &[("verb", &verb), ("role", &role), ("allowed", &allowed_list(owner)), ("why", &why)]),
        ));
    }
    if r.self_only.contains(&role) {
        let me = own_id(env, h);
        let me = me.as_str();
        let flags = defaults::list("roles.self_flags");
        for (i, a) in args.iter().enumerate() {
            // `--id ws-2` and `--id=ws-2`
            let named = match a.split_once('=') {
                Some((k, v)) if flags.contains(&k) => Some(v),
                _ if flags.contains(&a.as_str()) => args.get(i + 1).map(String::as_str),
                _ => None,
            };
            if let Some(t) = named
                && t != me
            {
                return Err(defaults::render("roles.msg_refuse_self", &[("verb", &verb), ("target", &t), ("self", &me)]));
            }
        }
        // the same check for a workspace id given as a bare word (`mesh read ws-2`)
        if let Some(t) = positional_targets(verb, args).into_iter().find(|t| t != me) {
            return Err(defaults::render("roles.msg_refuse_self", &[("verb", &verb), ("target", &t), ("self", &me)]));
        }
    }
    Ok(())
}

/// One word of a mesh command line as the mesh front reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshTok<'a> {
    /// A word that is not a flag (a positional).
    Word(&'a str),
    /// `--name`, `--name value` or `--name=value`: the name and its value (`None` for a bare flag).
    Flag(&'a str, Option<&'a str>),
}

/// `args` split the way the mesh front splits them (`mesh_write.value_required_flags` always take the next word,
/// `mesh_write.boolean_only_flags` never do, any other flag takes the next word unless that one is itself a flag). The one splitter
/// both the mesh front's parser (`meshw::args::parse`) and this module's role check use, so the two never disagree on the verb.
pub fn mesh_tokens(args: &[String]) -> Vec<MeshTok<'_>> {
    let required = defaults::list("mesh_write.value_required_flags");
    let boolean = defaults::list("mesh_write.boolean_only_flags");
    let (mut out, mut rest) = (Vec::new(), args.iter());
    while let Some(arg) = rest.next() {
        match arg.strip_prefix("--") {
            Some(name) => match name.split_once('=') {
                Some((k, v)) => out.push(MeshTok::Flag(k, Some(v))),
                None if boolean.contains(&name) => out.push(MeshTok::Flag(name, None)),
                None => {
                    let takes = rest.as_slice().first().filter(|next| required.contains(&name) || !next.starts_with("--"));
                    if takes.is_some() {
                        rest.next();
                    }
                    out.push(MeshTok::Flag(name, takes.map(String::as_str)));
                }
            },
            None => out.push(MeshTok::Word(arg.as_str())),
        }
    }
    out
}

/// The words of `args` that are not flags, split as the mesh front splits them ([`mesh_tokens`]).
pub fn bare_words(args: &[String]) -> Vec<&str> {
    mesh_tokens(args).into_iter().filter_map(|t| if let MeshTok::Word(w) = t { Some(w) } else { None }).collect()
}

/// The workspace ids `args` name as a bare word for `verb` (`mesh_write.roles_self_positional`). The store reader's words
/// (`mesh.store_reader_verbs`) read their id as the second word whatever flags precede it, so both readings are returned.
fn positional_targets(verb: &str, args: &[String]) -> Vec<String> {
    let Some(place) = defaults::raw("mesh_write.roles_self_positional").get(verb) else { return Vec::new() };
    let words = bare_words(args);
    let Some(word) = words.first().copied() else { return Vec::new() };
    let Some(at) = place.get(word).and_then(V::as_integer) else { return Vec::new() };
    let mut found: Vec<String> = words.get(at as usize).map(|w| w.to_string()).into_iter().collect();
    // the reader sees the command line with the JSON flag removed (`mesh read --json ws-2`)
    let json = defaults::text("mesh_write.roles_json_flag");
    if defaults::list("mesh.store_reader_verbs").contains(&word)
        && let Some(w) = args.iter().filter(|a| *a != json).nth(1).filter(|w| !w.starts_with('-'))
    {
        found.push(w.clone());
    }
    found
}

/// Whether the caller is an agent: an environment marker (`mesh_identity.agent_env_markers`, asked of `has`) or an agent harness among
/// its ancestor processes (`mesh_identity.agent_ancestor_names`), the checks a declared mesh sender is held to. A human at a plain
/// terminal is neither.
pub fn caller_is_agent_with(has: &dyn Fn(&str) -> bool) -> bool {
    defaults::list("mesh_identity.agent_env_markers").iter().any(|k| has(k)) || crate::procid::agent_ancestor()
}

/// [`caller_is_agent_with`] over a request environment (which carries only the allowlisted names: the command line asks the process
/// environment itself, see [`gate`]).
pub fn caller_is_agent(env: &RequestEnv) -> bool {
    caller_is_agent_with(&|k| env.get(k).is_some())
}

/// Whether `verb` with `args` is owner-level and the serving harness refuses owner-level verbs to agents (`[role] owner_agent_lock`).
/// `proven` asks the daemon's lineage Primary proof (asked only for a listed form while the harness's proof is active).
fn agent_owner_locked(verb: &str, args: &[String], h: &RequestHarness, agent: bool, proven: &dyn Fn() -> bool) -> bool {
    lock_applies(verb, args, h, agent).is_some_and(|r| !agent_owner_allowed(&r, verb, args, h, proven))
}

/// The row of `verb` when the owner-verb lock applies to this call (`[role] owner_agent_lock`, an agent caller, an owner-level call).
fn lock_applies(verb: &str, args: &[String], h: &RequestHarness, agent: bool) -> Option<Row> {
    if !(h.owner_agent_lock && agent) || help_only(args) {
        return None;
    }
    row(verb).filter(|r| owner_level(r, args))
}

/// Whether the owner-verb lock would refuse this call and the harness's allow list alone lifts it (`[role] agent_owner_allow` for a
/// Primary resolved by `require_resolved_lookup`; under an active lineage proof `[role] proven_primary_verbs`, see below). The
/// PreToolUse guard's twin is `roles.judge(...).viaAllow`, the same condition. This function has no runtime caller (the hook is a
/// script and decides in JS); it is the tested twin that pins the condition the script mirrors. Such a forced call gets a one-shot
/// grant at the hook ([`crate::ownerforce`]): the command line re-judges it and refuses it when the role lookup fails
/// (`require_resolved_lookup`, a timeout under load) or the proof does, and the grant lets it run.
///
/// Under an active lineage proof the hook cannot run the daemon's process proof, so this twin takes it as given (`proven` true): any
/// caller that is neither a child nor unresolved and names a listed form passes the hook, and the command line asks the daemon and
/// refuses an unproven one. An unresolved caller's forced call is a plain refusal that needs the owner's grant. A lift at the hook mints a grant only for a forced call backed by a typed owner prompt, so it opens nothing by itself.
pub fn allowed_via_owner_allowlist(verb: &str, args: &[String], h: &RequestHarness, agent: bool) -> bool {
    allowed_via_owner_allowlist_proven(verb, args, h, agent, &|| true)
}

/// [`allowed_via_owner_allowlist`] with the lineage Primary proof's answer (`proven`, asked only while the harness's proof is active).
pub fn allowed_via_owner_allowlist_proven(verb: &str, args: &[String], h: &RequestHarness, agent: bool, proven: &dyn Fn() -> bool) -> bool {
    lock_applies(verb, args, h, agent).is_some_and(|r| agent_owner_allowed(&r, verb, args, h, proven))
}

/// Whether the harness lets a Primary agent run this owner-level call despite the lock. The call is owner-level only through owner
/// arguments, and every owner argument it carries is listed as `"verb arg"`. While the harness's lineage proof is active on this
/// system (`[role] primary_proof`, #1141) the list is `[role] proven_primary_verbs` and the Primary must be PROVEN by the daemon's
/// process proof (`proven`; a lookup child stays refused); the role lookup, which answers for a caller-chosen directory, is not
/// enough, and an unresolved caller is never lifted. Otherwise the list is `[role] agent_owner_allow` and the Primary is the role
/// lookup's (`require_resolved_lookup`, not child, not unresolved). Anything else stays locked.
fn agent_owner_allowed(r: &Row, verb: &str, args: &[String], h: &RequestHarness, proven: &dyn Fn() -> bool) -> bool {
    let list = if h.proof_active { &h.proven_primary_verbs } else { &h.agent_owner_allow };
    let present: Vec<&str> = r.owner_args.iter().copied().filter(|o| args.iter().any(|a| a == o)).collect();
    // an owner verb with no owner argument is owner-level by its roles alone: never covered
    let listed = has_owner_argument(r, args) && !present.is_empty() && present.iter().all(|o| list.iter().any(|e| e.split_whitespace().eq([verb, *o])));
    // the form is checked first: an unlisted form never costs a daemon round trip
    listed && if h.proof_active { !h.is_child && !h.role_unresolved && proven() } else { h.require_resolved_lookup && h.is_primary() }
}

/// The daemon's two process proofs of the calling session, each asked only when a call depends on it.
pub struct Proofs<'a> {
    /// The session is the Primary: its own checkout is the main one ([`crate::primproof::ctl_request`]).
    pub primary: &'a dyn Fn() -> bool,
    /// The session is the live agent of the workspace the role lookup placed the caller in, and the id of the self form is that
    /// workspace's ([`crate::primproof::ctl_request_self`] with [`RequestHarness::workspace_address`]). The lookup answers for the
    /// caller's directory; this proof does not read it.
    pub own_workspace: &'a dyn Fn() -> bool,
}

/// The two words of a self form (`<owner arg> <id>`, the JSON flag aside); `None` for any other shape.
fn self_form_words(args: &[String]) -> Option<(&str, &str)> {
    let json = defaults::text("mesh_write.roles_json_flag");
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != json).collect();
    match words[..] {
        [word, id] => Some((word, id)),
        _ => None,
    }
}

/// Whether the call is a harness child's self form: exactly a verb of `self_owner_args` and the caller's own id (the JSON flag aside),
/// which is what an archive request asks for. No flag, no second word and no other spelling of the id counts. The proof must be able
/// to run (active on this system, the workspace's address known). The id here is the directory lookup's word only: the daemon's
/// proof derives it again from the proven checkout ([`Proofs::own_workspace`]).
/// `roles.selfFormOfChild` in `engine/logic/lib/00-core.js` is its twin at the hook.
fn child_self_form(verb: &str, args: &[String], h: &RequestHarness) -> bool {
    let Some((word, id)) = self_form_words(args) else { return false };
    h.is_child
        && !h.role_unresolved
        && h.proof_active
        && h.workspace_address().is_some()
        && !id.trim().is_empty()
        && h.workspace_id() == Some(id)
        && row(verb).is_some_and(|r| r.self_owner_args.contains(&word))
}

/// Whether `args` carry `flag` (`--flag` or `--flag=value`).
fn carries(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag || a.strip_prefix(flag).is_some_and(|rest| rest.starts_with('=')))
}

/// Whether `verb` with `args` is a form of `roles.standing_forms` (every `require` argument present, no `refuse` one) and the owner's
/// standing yes is on (`roles.sw_standing`, the owner's settings in the account's own home). Read as the judging plugin ships it: an older installed
/// plugin without these keys grants nothing, and no owner settings file can widen the forms.
pub fn standing_form(verb: &str, args: &[String], env: &RequestEnv) -> bool {
    let (Some(sw), Some(forms)) = (defaults::shipped_if_present("roles.sw_standing"), defaults::shipped_if_present("roles.standing_forms")) else {
        return false;
    };
    let Some(form) = forms.get(verb) else { return false };
    let list = |k: &str| form.get(k).map(V::strings).unwrap_or_default();
    let require = list("require");
    let listed = !require.is_empty() && require.iter().all(|f| carries(args, f)) && !list("refuse").iter().any(|f| carries(args, f));
    if !listed {
        return false;
    }
    // the owner's settings in the account's own home (the user database's, never the caller's HOME: `engine-deploy.sh` sets HOME
    // from AH_DEPLOY_HOME, and a call with another HOME must not read a file the owner never switched)
    let mut st = crate::checks::git::util::Settings::from_env(env);
    if let Some(home) = crate::bootstrap::owner_home() {
        st.home = home.display().to_string();
    }
    crate::checks::guardkit::settings::get_bool(&st, sw)
}

/// Whether the owner's standing yes lifts this owner-level call of an agent caller (`agent`: the harness locks owner verbs and the
/// walk names an agent) before any other role gate judges it: a standing form ([`standing_form`]) of a caller that is the Primary.
/// Under an active lineage proof that is the daemon's process proof of the CALLING session (`proven`), which answers for the
/// session's own checkout whatever directory the call runs in: the role lookup answers for the working directory (Orca's
/// `worktree current` refuses a scratch clone outside any workspace) and would leave the Primary unresolved. Without the proof the
/// role lookup must have resolved the Primary (`require_resolved_lookup`). A resolved child, a workspace child, a Code Mode worker
/// (`worker`) and a declared role narrower than the owner roles are never lifted; a subagent is refused by the PreToolUse guard.
pub fn standing_lift(verb: &str, args: &[String], env: &RequestEnv, h: &RequestHarness, agent: bool, worker: bool, proven: &dyn Fn() -> bool) -> bool {
    standing_check(verb, args, env, h, agent, worker, proven).is_ok()
}

/// [`standing_lift`] with its answer: `Ok` = lifted; `Err(None)` = not a standing form of an agent (nothing to explain);
/// `Err(Some(reason))` = a standing form of an agent that was NOT lifted, `reason` the first failing check: `roles.standing_reason_worker`,
/// `_child`, `_declared_role`, `_proof_refused` (with the daemon's label), `_no_daemon` or `_unresolved`.
pub fn standing_check(
    verb: &str,
    args: &[String],
    env: &RequestEnv,
    h: &RequestHarness,
    agent: bool,
    worker: bool,
    proven: &dyn Fn() -> bool,
) -> Result<(), Option<String>> {
    if !agent || help_only(args) {
        return Err(None);
    }
    // the floor too, whatever the caller's role resolves to: this asks whether the call is owner-level, and a proven Primary of
    // any placement must be lifted (and recorded as an owner call) on a matrix without the row as on one with it
    let Some(r) = row(verb).or_else(|| floor_row(verb, args)) else { return Err(None) };
    if !owner_level(&r, args) || !standing_form(verb, args, env) {
        return Err(None);
    }
    // the reason texts are newer than the gate: an older installed plugin lacks them, and the refusal then says nothing extra
    let why = |key: &str| Err(defaults::text_if_shipped(key).map(str::to_string));
    if worker {
        return why("roles.standing_reason_worker");
    }
    if h.is_child || in_resolved_child(env, h) {
        return why("roles.standing_reason_child");
    }
    let owner_roles = defaults::list("roles.owner_roles");
    let names = names();
    // a declared role may only narrow (roles.declared_env): a narrower one than the owner roles is never the Primary
    let declared = env.get(defaults::text("roles.declared_env")).and_then(|d| names.iter().copied().find(|n| *n == d));
    if declared.is_some_and(|d| !owner_roles.contains(&d) || !r.roles.contains(&d)) {
        return why("roles.standing_reason_declared_role");
    }
    if h.proof_active {
        if proven() {
            return Ok(());
        }
        return match crate::primproof::last_ask() {
            Some(Some(reply)) => Err(defaults::text_if_shipped("roles.standing_reason_proof_refused")
                .map(|t| defaults::fill(t, &[("reason", &crate::primproof::refusal_label(&reply))]))),
            Some(None) => why("roles.standing_reason_no_daemon"),
            None => why("roles.standing_reason_unresolved"),
        };
    }
    if h.require_resolved_lookup && h.is_primary() && r.roles.contains(&resolved_role(env, h, false)) {
        Ok(())
    } else {
        why("roles.standing_reason_unresolved")
    }
}

/// Refuses an owner-level verb to an agent caller of a harness that locks them (only the hardened process proof lifts a listed form).
/// A human operator (`agent` false) keeps them.
pub fn check_agent_owner_lock(verb: &str, args: &[String], h: &RequestHarness, agent: bool) -> Result<(), String> {
    check_agent_owner_lock_proven(verb, args, h, agent, &|| false)
}

/// [`check_agent_owner_lock`] with the lineage Primary proof's answer (`proven`).
pub fn check_agent_owner_lock_proven(verb: &str, args: &[String], h: &RequestHarness, agent: bool, proven: &dyn Fn() -> bool) -> Result<(), String> {
    if agent_owner_locked(verb, args, h, agent, proven) {
        Err(owner_hint(verb, defaults::render("mesh_write.roles_msg_agent_owner_lock", &[("verb", &verb)])))
    } else {
        Ok(())
    }
}

/// Whether `verb` with `args` is an owner-only form for every agent caller under every harness (`roles.agent_owner_forms`, #1282
/// R7): one of the verb's listed arguments is present (`--flag` or `--flag=value`), or `roles.agent_owner_home_verbs` names the
/// folder the verb writes under the working directory and `at_home(folder)` (asked only then) says that write lands in the
/// account's home.
pub fn agent_owner_form(verb: &str, args: &[String], at_home: &dyn Fn(&str) -> bool) -> bool {
    let Some(listed) = defaults::raw("roles.agent_owner_forms").get(verb).and_then(V::as_array) else { return false };
    let flags: Vec<&str> = listed.iter().filter_map(V::as_str).collect();
    let named = args.iter().any(|a| flags.iter().any(|f| a == f || a.strip_prefix(f).is_some_and(|rest| rest.starts_with('='))));
    named || defaults::raw("roles.agent_owner_home_verbs").get(verb).and_then(V::as_str).is_some_and(at_home)
}

/// Refuses an [`agent_owner_form`] call to an agent caller (`agent`: the ancestry walk or an agent marker, whatever the harness); a
/// human operator keeps it. The refusal goes through owner force like every other ([`forced_gate`]). Judged on the active config,
/// so only for a gate that runs on the installed plugin; see [`check_agent_owner_form_in`].
pub fn check_agent_owner_form(verb: &str, args: &[String], agent: bool, at_home: &dyn Fn(&str) -> bool) -> Result<(), String> {
    check_agent_owner_form_in(verb, args, agent, at_home, true)
}

/// The verb that rewrites the host's own global hook file, the source of the installed plugin root the role gate trusts. A
/// structural name of the engine's command line (never a tunable): when the gate has no trusted plugin config it cannot read which
/// forms are owner-only, so every call of this verb is (see [`check_agent_owner_form_in`]).
const HOOK_WRITER_VERB: &str = "install-codex";

/// [`check_agent_owner_form`] for a gate that may not trust the config it reads (`trusted` false: the install record is stale, or
/// there is none and the gate runs on a root a flag, a variable or the cache chose rather than the host's live hook root, #1282 R9). `roles.agent_owner_forms` is read from
/// whatever plugin root the call runs on, and a key an old plugin lacks (or an empty table) reads as "no owner form", so a caller
/// who chose that root would pass `install-codex --global --root /evil`. With such a gate the config is therefore not asked:
/// an agent caller is refused every form of the hook-writing verb ([`HOOK_WRITER_VERB`]), whatever any config lists.
pub fn check_agent_owner_form_in(verb: &str, args: &[String], agent: bool, at_home: &dyn Fn(&str) -> bool, trusted: bool) -> Result<(), String> {
    if !agent {
        return Ok(());
    }
    let refused = if trusted { agent_owner_form(verb, args, at_home) } else { verb == HOOK_WRITER_VERB };
    if !refused {
        return Ok(());
    }
    // a gate that cannot trust its config names no form (`--global` would be wrong advice: every form is refused until the record is refreshed)
    Err(defaults::render(if trusted { "roles.msg_agent_owner_form" } else { "roles.msg_agent_owner_form_untrusted" }, &[("verb", &verb)]))
}

/// Whether `folder` under the process's working directory is the same directory as `folder` under the account's home
/// ([`crate::bootstrap::owner_home`]), judged on canonical paths, so a link to the home's folder counts; or, when the working
/// directory has no such folder yet, whether the working directory is the home itself.
pub fn writes_owner_home(cwd: &std::path::Path, home: &std::path::Path, folder: &str) -> bool {
    let here = cwd.join(folder);
    if std::fs::symlink_metadata(&here).is_ok() {
        // a link whose target is missing still writes there: compare the link's target too
        let target = std::fs::read_link(&here).ok().map(|t| if t.is_absolute() { t } else { cwd.join(t) });
        return crate::bootstrap::same_root(&here, &home.join(folder)) || target.is_some_and(|t| crate::bootstrap::same_root(&t, &home.join(folder)));
    }
    crate::bootstrap::same_root(cwd, home)
}

/// [`writes_owner_home`] for this process.
fn cwd_writes_owner_home(folder: &str) -> bool {
    let cwd = std::env::current_dir().ok();
    cwd.zip(crate::bootstrap::owner_home()).is_some_and(|(c, h)| writes_owner_home(&c, &h, folder))
}

/// The command-line gate: `Ok` to run, or the exit status and message to refuse with. The owner-force flag (`owner_force.flag`) is
/// removed before anything is judged (`mesh --owner-force dump` is the owner-level `dump`, never a verb word of its own); when a role
/// gate refuses a call that carried it, `consume` asks the daemon for the one-shot grant the PreToolUse guard minted for this exact
/// call ([`crate::ownerforce`]), and the call runs only with one. `proven(harness, None)` asks the daemon's lineage Primary proof of
/// this process, `proven(harness, Some((workspace, id)))` whether it is that host workspace's agent and `id` is that workspace's mesh
/// id ([`crate::primproof`]; no daemon = not proven). The caller runs the verb with the flag removed.
///
/// Who is an agent never depends on the environment (#1141): the ancestry walk always runs, and when this process's real chain runs
/// under a harness's signed lineage chain ([`ah_harness::harness::lineage::harness_of_chain`]) that harness's role rules apply even
/// when the environment detects another one, none (`env -i`) or switches it off (its kill variable).
///
/// Which plugin's files judge the call never depends on the caller either (#1282): the gate runs on the INSTALLED plugin root (the
/// engine's own install record in the account's state directory, [`crate::bootstrap::owner_installed_root`]), never on the root a
/// `--plugin-root` flag, a plugin-root variable or a state directory override chose; the verb itself still runs on that root
/// afterwards. The harness files, the matrix, the lock and proof keys, the owner-force and proof reply texts and the pristine twins
/// are all read from it. The record is trusted only while it still names the host's live hook root ([`crate::bootstrap::recorded_root`],
/// read at every gate call); a record naming any other root fails closed. With no install record (missing or broken; a broken one is
/// warned about on every read) the gate fails closed too ([`fail_closed`]: the served harness's lock on, its proof off): a record is
/// only ever written by an owner-run install or update (#1272), and a record with no manifest pin (an older one) or a pin that no
/// longer matches the root's manifest is stale, so it fails closed as well. An install record whose plugin cannot
/// be loaded fails closed too.
pub fn gate(verb: &str, args: &[String], consume: &dyn Fn(&str, &[String]) -> bool, proven: Ask<'_>) -> Result<(), (i32, String)> {
    let root = match crate::bootstrap::owner_installed() {
        crate::bootstrap::Installed::Trusted(root) => root,
        // a record naming a root that is no longer the host's live hook root, or whose manifest pin does not match (planted, edited,
        // or out of date until the owner's next update): never trusted, the served harness fails closed
        crate::bootstrap::Installed::Stale => {
            crate::metrics::bump("role_gate_installed_root", &[("outcome", "stale_record")]);
            return gate_on(verb, args, consume, proven, Trust::Untrusted);
        }
        // no record names the installed plugin (missing, unreadable or broken; a broken one is warned about on every read): untrusted for
        // agents, never the pre-proof gate. Only an owner-run engine update writes the record (#1272), so a host that has none fails
        // closed until the owner runs it.
        crate::bootstrap::Installed::NoRecord => {
            if crate::bootstrap::owner_record_unparseable() {
                warn_record_broken();
            }
            crate::metrics::bump("role_gate_installed_root", &[("outcome", "no_record")]);
            return gate_on(verb, args, consume, proven, Trust::Untrusted);
        }
    };
    if on_installed_root(&root) {
        return gate_on(verb, args, consume, proven, Trust::Installed);
    }
    match defaults::with_root(&root, crate::bootstrap::owner_lkg_dir().as_deref(), || gate_on(verb, args, consume, proven, Trust::Installed)) {
        Ok(judged) => {
            crate::metrics::bump("role_gate_installed_root", &[("outcome", "swapped")]);
            judged
        }
        // the installed plugin is older than this build (a release that adds a setting is being deployed): it is read as the older
        // release it is, never judged on whatever the active settings are (a plugin-root flag or variable can point those at a tree the
        // caller chose); when even that read fails the call is refused
        Err(e) if e.code == "missing_key" => {
            match defaults::with_root_older(&root, crate::bootstrap::owner_lkg_dir().as_deref(), || gate_on(verb, args, consume, proven, Trust::Installed)) {
                Ok(judged) => {
                    crate::metrics::bump("role_gate_installed_root", &[("outcome", "swapped_older")]);
                    judged
                }
                Err(_) => {
                    crate::metrics::bump("role_gate_installed_root", &[("outcome", "older_load_failed")]);
                    Err(((defaults::num("roles.refuse_exit") as i32).max(1), defaults::text("msg.role_gate_installed_unreadable").to_string()))
                }
            }
        }
        Err(_) => {
            crate::metrics::bump("role_gate_installed_root", &[("outcome", "load_failed")]);
            gate_on(verb, args, consume, proven, Trust::Untrusted)
        }
    }
}

/// The loud warning of a broken install record (#1282): the engine log (its code from the settings) and stderr, on every gate read.
fn warn_record_broken() {
    crate::metrics::bump("role_gate_installed_root", &[("outcome", "record_broken")]);
    let path = crate::bootstrap::owner_state_dir().map(|d| d.join(crate::bootstrap::INSTALL_FILE)).unwrap_or_default();
    let msg = defaults::render("primary_proof.msg_record_broken", &[("path", &path.display())]);
    crate::health::log_event(defaults::text("primary_proof.log_kind"), defaults::text("primary_proof.code_record_broken"), &msg);
    eprintln!("{msg}");
}

/// Whether the active snapshot already IS the installed plugin's: read from the installed root's own files, or (the thin client's
/// cache view) from the snapshot cache in the account's own state directory, whose recorded root is the installed one. A cache in a
/// state directory an override chose is never taken as the installed plugin's.
fn on_installed_root(installed: &std::path::Path) -> bool {
    let root_matches = defaults::root().is_some_and(|r| crate::bootstrap::same_root(&r, installed));
    let from_owner_cache = || {
        let owner = crate::bootstrap::owner_state_dir().map(|d| d.join(crate::bootstrap::CACHE_FILE));
        crate::bootstrap::cache_path().zip(owner).is_some_and(|(a, b)| crate::bootstrap::same_root(&a, &b))
    };
    root_matches && (!defaults::is_cache_snapshot() || from_owner_cache())
}

/// The served harness of a gate that could not read the installed plugin (#1282, fail closed): owner verbs locked against agents,
/// no lineage proof and no allow list (nothing lifts the lock). A call no harness serves keeps its answer.
pub fn fail_closed(mut h: RequestHarness) -> RequestHarness {
    if h.name.is_some() {
        h.owner_agent_lock = true;
        h.proof_active = false;
        h.proven_primary_verbs.clear();
        h.agent_owner_allow.clear();
    }
    h
}

/// Asks the daemon to prove the calling process under a harness: the Primary (`None`), or the live agent of a host workspace whose
/// mesh id is the named one (`(workspace, id)`).
pub type Ask<'a> = &'a dyn Fn(&str, Option<(&str, &str)>) -> bool;

/// Which files [`gate`] judges a call with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Trust {
    /// The installed plugin's.
    Installed,
    /// A record names a plugin that could not be loaded ([`fail_closed`]).
    Untrusted,
}

/// The gate's [`Proofs::own_workspace`]: asks `ask` about the workspace the role lookup placed the caller in and the id the self form
/// names, under harness `name`. Nothing is asked without a harness, an address or the two words of a self form.
fn own_workspace_ask(h: &RequestHarness, name: &str, args: &[String], ask: Ask<'_>) -> bool {
    h.workspace_address().zip(self_form_words(args)).is_some_and(|(w, (_, id))| !name.is_empty() && ask(name, Some((w, id))))
}

/// [`gate`] on the active snapshot, judged as `trust` says.
fn gate_on(verb: &str, args: &[String], consume: &dyn Fn(&str, &[String]) -> bool, ask: Ask<'_>, trust: Trust) -> Result<(), (i32, String)> {
    let forced = crate::ownerforce::has_flag(args);
    let args = crate::ownerforce::strip_flag(args);
    let env = RequestEnv::capture();
    // the process's own environment: the request one drops most markers; the ancestry walk is the kernel's answer
    let marked = defaults::list("mesh_identity.agent_env_markers").iter().any(|k| RequestEnv::process_has(k));
    let ancestry = crate::procid::agent_ancestry();
    let worker = cm_worker_restricted(&env);
    let walked = marked || worker || ancestry.is_agent();
    let h = chain_harness(
        walked,
        resolve(&env),
        &|| {
            if crate::testkit::isolated() || !chain_detect_active() {
                return None;
            }
            let reg = ah_harness::harness::load::current_readonly();
            Some(ah_harness::harness::lineage::harness_of_chain(&reg, &ah_harness::harness::lineage::Live, std::process::id()))
        },
        &|name| ah_harness::harness::detect::for_named_current_cli(name, &env.to_map()),
    );
    let h = match trust {
        Trust::Installed => h,
        Trust::Untrusted => fail_closed(h),
    };
    let agent = h.owner_agent_lock && walked;
    let name = h.name.clone().unwrap_or_default();
    // one daemon round trip at most per call (the switch path and the lock both ask)
    let asked = std::cell::OnceCell::new();
    let proven = || *asked.get_or_init(|| !name.is_empty() && ask(&name, None));
    let own_workspace = || own_workspace_ask(&h, &name, &args, ask);
    let proofs = Proofs { primary: &proven, own_workspace: &own_workspace };
    // the every-harness owner forms (#1282 R7): judged on the walk alone (never `agent`, which also needs the harness lock) and
    // after the role guard's switch, which never lifts them
    // the owner's standing yes (roles.standing_forms): only on the installed plugin's files, never on a gate that failed closed
    let checked = if trust == Trust::Installed { standing_check(verb, &args, &env, &h, agent, worker, &proven) } else { Err(None) };
    let standing = checked.is_ok();
    let unlifted = checked.err().flatten();
    if standing {
        crate::metrics::bump(defaults::text("roles.event_standing"), &[("verb", verb)]);
    }
    let judged = if standing { Ok(()) } else { gate_resolved(verb, &args, &env, &h, agent, &proofs, worker) }.and_then(|()| {
        check_agent_owner_form_in(verb, &args, walked, &cwd_writes_owner_home, trust != Trust::Untrusted)
            .map_err(|m| (defaults::num("roles.refuse_exit") as i32, m))
    });
    let judged = depth_hint(verb, judged, ancestry, marked);
    // who is the owner for the install record (#1272): a caller no agent ancestry or marker names (a human terminal), or one whose
    // forced call consumed the owner-force grant. Nothing else may move the record's plugin root.
    let granted = std::cell::Cell::new(false);
    let consume_noting = |v: &str, a: &[String]| {
        let ok = consume(v, a);
        granted.set(ok);
        ok
    };
    let verdict = forced_gate(verb, &args, forced, worker || in_resolved_child(&env, &h), judged, &consume_noting);
    let verdict = say_not_lifted(verb, unlifted, verdict);
    // a standing-yes call is the owner's own (their standing order): the deploy it runs re-pins the record onto the host's live root,
    // else the record would go stale and the next gate fail closed
    crate::bootstrap::set_owner_call(is_owner_call(verdict.is_ok(), walked, granted.get() || standing, has_terminal()));
    verdict
}

/// A refusal of a standing-form call whose standing yes did not apply (`unlifted`: the first failing check, [`standing_check`]): the
/// reason is appended to the message (`roles.msg_standing_not_lifted`) and written to the engine log (`roles.standing_log_kind`), so it
/// can be read after the daemon's counters are gone. Anything else is returned as it is.
fn say_not_lifted(verb: &str, unlifted: Option<String>, verdict: Result<(), (i32, String)>) -> Result<(), (i32, String)> {
    match (verdict, unlifted) {
        (Err((code, msg)), Some(reason)) => {
            // each text is newer than the gate: an older installed plugin lacks it, and that part is then left out
            if let (Some(msg_t), Some(kind), Some(code_t)) = (
                defaults::text_if_shipped("roles.standing_log_msg"),
                defaults::text_if_shipped("roles.standing_log_kind"),
                defaults::text_if_shipped("roles.standing_log_code"),
            ) {
                crate::health::log_event(kind, code_t, &defaults::fill(msg_t, &[("verb", &verb), ("reason", &reason)]));
            }
            let said = defaults::text_if_shipped("roles.msg_standing_not_lifted").map(|t| defaults::fill(t, &[("reason", &reason)]));
            Err((code, said.map_or(msg.clone(), |s| format!("{msg} {s}"))))
        }
        (other, _) => other,
    }
}

/// Whether a call the gate judged is an OWNER call for the install record (#1272): it ran (`ok`), and a POSITIVE signal says so: its
/// forced call consumed the owner-force grant (`granted`), or no agent evidence names the caller (`walked` false) AND it holds a
/// controlling terminal (`terminal`: a human at a terminal). Absence of agent evidence alone never grants it: a daemon or a scheduled
/// job has none either, and (started in its own session) it has no terminal.
pub fn is_owner_call(ok: bool, walked: bool, granted: bool, terminal: bool) -> bool {
    ok && (granted || (!walked && terminal))
}

/// Whether this process holds a controlling terminal (`roles.tty_device` opens): a human's shell has one; the daemon and what it
/// spawns have none only because the engine starts the daemon in its own session (`setsid`), not as a rule of the platform. A test build (the `test-hooks` feature) reads `env.test_terminal` instead, so a test is the same on a machine with
/// or without a terminal.
fn has_terminal() -> bool {
    if cfg!(any(test, feature = "test-hooks")) {
        return defaults::env_var("test_terminal").is_some();
    }
    std::fs::OpenOptions::new().read(true).open(defaults::text("roles.tty_device")).is_ok()
}

/// A refusal of a caller whose ONLY agent evidence is an ancestry walk that ran out of depth (more than
/// `mesh_identity.agent_ancestor_depth` parents, no agent among them, no environment marker): it stays refused (fail closed: an
/// agent can nest itself that deep), and is logged, counted (`role_ancestry_depth_refused`) and told how to run it
/// (`mesh_write.roles_msg_depth_unknown`). Anything else is returned as it is.
pub fn depth_hint(verb: &str, judged: Result<(), (i32, String)>, ancestry: crate::procid::Classification, marked: bool) -> Result<(), (i32, String)> {
    use crate::procid::{Classification, UnknownReason};
    match judged {
        Err((code, msg)) if !marked && ancestry == Classification::Unknown(UnknownReason::Depth) => {
            let depth = defaults::num("mesh_identity.agent_ancestor_depth");
            crate::metrics::bump("role_ancestry_depth_refused", &[]);
            let detail = defaults::render("mesh_write.roles_depth_log_msg", &[("verb", &verb), ("depth", &depth)]);
            crate::health::log_event(defaults::text("mesh_write.roles_depth_log_kind"), defaults::text("mesh_write.roles_depth_log_code"), &detail);
            Err((code, format!("{msg} {}", defaults::render("mesh_write.roles_msg_depth_unknown", &[("depth", &depth)]))))
        }
        other => other,
    }
}

/// Whether the command line applies the chain harness (`primary_proof.chain_detect`): always in a release build, in a debug build
/// only when set to `primary_proof.chain_detect_on`.
fn chain_detect_active() -> bool {
    defaults::text("primary_proof.chain_detect") == defaults::text("primary_proof.chain_detect_on") || !cfg!(debug_assertions)
}

/// The harness whose role rules judge an agent caller (`chain` is asked only for an agent; `None` = not asked, see
/// `primary_proof.chain_detect`): the one its real process chain runs under when that differs from what the environment resolved
/// (`env_h`), built by `named`. When the chain could not be read to the end, the environment's answer stands but with the owner lock
/// held (fail closed: a chain an agent made unreadable, or deeper than the walk, never lifts the lock). A chain under no harness, and
/// a human (no agent ancestor), keep the environment's answer.
pub fn chain_harness(
    agent: bool,
    env_h: RequestHarness,
    chain: &dyn Fn() -> Option<ChainHarness>,
    named: &dyn Fn(&str) -> Option<RequestHarness>,
) -> RequestHarness {
    if !agent {
        return env_h;
    }
    let locked = |mut h: RequestHarness| {
        h.owner_agent_lock = true;
        h
    };
    match chain() {
        Some(ChainHarness::Hosted(name)) if env_h.name.as_deref() != Some(name.as_str()) => {
            crate::metrics::bump("role_chain_harness", &[("harness", &name)]);
            named(&name).unwrap_or_else(|| locked(env_h))
        }
        Some(ChainHarness::Unknown(name)) => {
            crate::metrics::bump("role_chain_harness", &[("harness", &name)]);
            locked(env_h)
        }
        _ => env_h,
    }
}

/// Whether the command-line caller is positively a child (a DevSwarm workspace child or a harness's resolved child): owner force
/// never covers it, it asks its Primary. An unresolved caller is not a child here: its grant still needs a typed prompt of a
/// resolved Primary under the same harness process.
pub fn child_caller(env: &RequestEnv, h: &RequestHarness) -> bool {
    cm_worker_restricted(env) || in_resolved_child(env, h)
}

fn in_resolved_child(env: &RequestEnv, h: &RequestHarness) -> bool {
    !h.role_unresolved && (h.is_child || in_workspace(env, h))
}

/// What the gate answers once the role gates answered `judged` for `args` (the flag already removed): a forced call that is allowed
/// anyway still consumes its grant (the owner signal); a refusal of a forced call
/// stands aside only for a grant `consume` finds, and never for a `child` caller (it is told to ask its Primary); every refusal
/// names the path that works.
pub fn forced_gate(
    verb: &str,
    args: &[String],
    forced: bool,
    child: bool,
    judged: Result<(), (i32, String)>,
    consume: &dyn Fn(&str, &[String]) -> bool,
) -> Result<(), (i32, String)> {
    match judged {
        // a forced call the role gates already allow (the proven Primary running a listed form) still consumes its grant: the
        // consumed grant is the owner signal for the install record, and a grant left standing would let the call fall back to
        // not-owner (the record then goes stale right after the owner's own deploy). No valid grant: it runs, with no owner status.
        Ok(()) => {
            if forced && !child && crate::ownerforce::verb_covered(verb) {
                consume(verb, args);
            }
            Ok(())
        }
        Err(_) if forced && !child && crate::ownerforce::verb_covered(verb) && consume(verb, args) => Ok(()),
        Err((code, msg)) => {
            let key = if child {
                "owner_force.msg_child"
            } else if forced {
                "owner_force.msg_no_grant"
            } else {
                "owner_force.msg_hint"
            };
            Err((code, format!("{msg} {}", force_text(key))))
        }
    }
}

/// An owner-force text with the flag and the window filled in.
pub fn force_text(key: &str) -> String {
    let minutes = defaults::num("owner_force.prompt_window_ms") / defaults::num("owner_force.ms_per_minute").max(1);
    defaults::render(key, &[("flag", &crate::ownerforce::flag()), ("minutes", &minutes)])
}

/// The role gates for an already resolved caller (the pure core of [`gate`]; tests drive it with a scripted harness).
pub fn gate_for(verb: &str, args: &[String], env: &RequestEnv, h: &RequestHarness, agent: bool) -> Result<(), (i32, String)> {
    gate_for_proven(verb, args, env, h, agent, &|| false)
}

/// [`gate_for`] with the lineage Primary proof's answer (`proven`, asked only for a listed form under an active proof).
pub fn gate_for_proven(verb: &str, args: &[String], env: &RequestEnv, h: &RequestHarness, agent: bool, proven: &dyn Fn() -> bool) -> Result<(), (i32, String)> {
    gate_for_proofs(verb, args, env, h, agent, &Proofs { primary: proven, own_workspace: &|| false })
}

/// [`gate_for`] with both process proofs' answers.
pub fn gate_for_proofs(verb: &str, args: &[String], env: &RequestEnv, h: &RequestHarness, agent: bool, proofs: &Proofs<'_>) -> Result<(), (i32, String)> {
    gate_resolved(verb, args, env, h, agent, proofs, cm_worker_restricted(env))
}

fn gate_resolved(
    verb: &str,
    args: &[String],
    env: &RequestEnv,
    h: &RequestHarness,
    agent: bool,
    proofs: &Proofs<'_>,
    worker: bool,
) -> Result<(), (i32, String)> {
    let proven = proofs.primary;
    let refuse = |m: String| (defaults::num("roles.refuse_exit") as i32, m);
    cm_worker_check(worker, verb, args).map_err(refuse)?;
    // the switch is the setting context.roleGuard; the command line reads it from the environment override only
    if let Some(sw) = defaults::get("roles.sw_guard")
        && let Some(name) = sw.value.get("env").and_then(V::as_str)
        && env.get(name) == Some("0")
        // the floor too (a matrix without the row); it never judges a resolved Primary, excluded just before
        && !(h.require_resolved_lookup && !h.is_primary() && row_for(resolved_role(env, h, worker), verb, args).is_some_and(|r| owner_level(&r, args)))
        && !agent_owner_locked(verb, args, h, agent, proven)
    {
        return Ok(());
    }
    check_role(resolved_role(env, h, worker), verb, args, env, h).map_err(refuse)?;
    // the role check above held the call to the caller's own id; the lock steps aside only for a session proven to be that workspace's
    if child_self_form(verb, args, h) && (proofs.own_workspace)() {
        return Ok(());
    }
    check_agent_owner_lock_proven(verb, args, h, agent, proven).map_err(refuse)
}

#[cfg(test)]
mod cm_worker_tests {
    use super::*;

    fn worker() -> RequestEnv {
        defaults::init().unwrap();
        RequestEnv::from_pairs([("HOME", "/isolated-worker"), ("AH_CM_WORKER", "forged-marker"), ("ANTIHALL_ROLE_GUARD", "0")])
    }

    #[test]
    fn worker_marker_is_only_restrictive_even_when_role_guard_is_disabled() {
        let env = worker();
        let h = RequestHarness::default();
        assert_eq!(role_for(&env, &h), "workspace");
        assert!(child_caller(&env, &h));
        assert_eq!(consent_refusal_for(&env, &h), Some("owner_force.reason_child"));
        for (verb, args) in [("agents", vec!["spawn", "--code-mode"]), ("settings", vec!["set", "context.roleGuard", "false"])] {
            let args: Vec<String> = args.into_iter().map(str::to_string).collect();
            assert!(gate_for_proven(verb, &args, &env, &h, false, &|| true).is_err());
        }
        assert!(check_for("main", "settings", &["set".into()], &env, &h).is_err());
    }

    #[test]
    fn worker_never_consumes_owner_force_grant() {
        let env = worker();
        let h = RequestHarness::default();
        let consumed = std::cell::Cell::new(false);
        let judged = gate_for_proven("settings", &["set".into()], &env, &h, false, &|| true);
        let result = forced_gate("settings", &["set".into()], true, child_caller(&env, &h), judged, &|_, _| {
            consumed.set(true);
            true
        });
        assert!(result.is_err());
        assert!(!consumed.get());
    }
}

#[cfg(test)]
mod self_form_ask_tests {
    use super::*;

    /// What the gate asks the daemon for a child's self form: the harness, that workspace's address AND the id the call names (the
    /// two differ here, so a swap shows). Any other id asks nothing.
    #[test]
    fn a_childs_self_archive_asks_with_the_workspace_address_and_the_call_id() {
        defaults::init().unwrap();
        let env = RequestEnv::from_pairs([("HOME", "/nonexistent")]);
        let mut h = RequestHarness::default();
        h.name = Some("orca".to_string());
        (h.is_child, h.owner_agent_lock, h.require_resolved_lookup, h.proof_active) = (true, true, true, true);
        h.child_identity_field = Some("mesh_workspace_id".to_string());
        h.workspace_address_field = Some("worktree_id".to_string());
        h.identity.insert("mesh_workspace_id".to_string(), Some("own-id".to_string()));
        h.identity.insert("worktree_id".to_string(), Some("repo::/child".to_string()));
        let run = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            let seen = std::cell::RefCell::new(Vec::new());
            let ask = |name: &str, own: Option<(&str, &str)>| {
                seen.borrow_mut().push((name.to_string(), own.map(|(w, id)| (w.to_string(), id.to_string()))));
                true
            };
            let own_workspace = || own_workspace_ask(&h, "orca", &args, &ask);
            let proofs = Proofs { primary: &|| panic!("a child is never asked for the Primary proof"), own_workspace: &own_workspace };
            let allowed = gate_for_proofs("mesh", &args, &env, &h, true, &proofs).is_ok();
            (allowed, seen.into_inner())
        };
        let asked = vec![("orca".to_string(), Some(("repo::/child".to_string(), "own-id".to_string())))];
        for args in [&["archive", "own-id"][..], &["--json", "archive", "own-id"]] {
            assert_eq!(run(args), (true, asked.clone()), "{args:?}");
        }
        assert_eq!(run(&["archive", "sibling"]), (false, Vec::new()));
    }
}
