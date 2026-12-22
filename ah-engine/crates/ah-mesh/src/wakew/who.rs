//! Who the watcher is and whether it may arm: the settings it reads, the DevSwarm gate, the identity (child, Primary) and the
//! summary buckets of the project. Port of `isDevswarmActiveGate`, `resolveIdentity`, `realFormsOf`, `resolvePrimaryHashes`,
//! `resolveChildHashes` and `pollMsFromEnv` of `companion/lib/devswarm-wake-watch.js`, plus `readDescriptors` of
//! `companion/devswarm-supervisor.js`.
//!
//! Where the engine asks git (a checkout nested in another one) and git does not answer, the identity functions return the
//! upstream resolver's error and the verb ends before anything is written.
use super::read::Hashes;
use crate::checks::git::util::Settings;
use crate::checks::guardkit::settings::{get_num, get_setting};
use crate::checks::guardkit::text::js_trim;
use crate::checks::jsport::json::J;
use crate::defaults;
use crate::meshw::ident::{self, Defer, Env, R};
use crate::meshw::idlock::{devswarm_root, is_safe_id};
use crate::migrate::{j_string, j_truthy};
use ah_harness::harness::detect::{RequestHarness, for_request_current_in};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The process the watcher runs in: its home, directory, environment and settings.
pub struct Proc {
    /// The home directory.
    pub home: PathBuf,
    /// The working directory.
    pub cwd: String,
    /// The environment.
    pub env: Env,
    /// The settings reader's view of both.
    pub st: Settings,
    /// The plugin root (the settings chain may depend on it).
    pub root: String,
}

impl Proc {
    /// The value of an environment variable named by the shipped key, trimmed; `None` when blank.
    pub fn env_nonblank(&self, key: &str) -> Option<String> {
        self.env.get(defaults::text(key)).map(|v| js_trim(v).to_string()).filter(|v| !v.is_empty())
    }

    /// `settings.getWithEnv(...) === false` for the boolean setting entry `key`; an undecidable read counts as "not false"
    /// (Node: any error arms as before).
    pub fn switched_off(&self, key: &str) -> bool {
        matches!(get_setting(&self.st, defaults::raw(key), None, &self.root), Ok(Some(Value::Bool(false))))
    }

    /// [`Proc::switched_off`] whose unset switch follows the serving host: `agent_tracker.wake_host_default` names the value per harness
    /// (`default` for any other), the same table the session tracker's reminders read. A value the owner set wins. The host is the
    /// watcher's own environment's.
    pub fn switched_off_by_host(&self, key: &str) -> bool {
        self.switched_off_for_host(key, None)
    }

    /// [`Proc::switched_off_by_host`] with the host of the watched session given when it was resolved for both halves (`Some(None)`: no
    /// harness serves it); `None` reads it from this process's environment.
    pub fn switched_off_for_host(&self, key: &str, host: Option<Option<&str>>) -> bool {
        let own;
        let host = match host {
            Some(h) => h,
            None => {
                own = harness_of(self).name;
                own.as_deref()
            }
        };
        let entry = defaults::raw(key);
        let fallback = crate::checks::guardkit::settings::host_switch_default(defaults::raw("agent_tracker.wake_host_default"), entry, host);
        matches!(get_setting(&self.st, entry, Some(Value::Bool(fallback)), &self.root), Ok(Some(Value::Bool(false))))
    }

    /// Wake coalescing for a watcher of `role` (GH #884): `Some(rewake ms)` when `devswarm.wakeWatchCoalesce` is on and the role is
    /// one of `wake_watch.coalesce_roles`, else `None`.
    pub fn coalesce_ms(&self, role: &str) -> Option<f64> {
        if self.switched_off("wake_watch.set_coalesce") || !defaults::list("wake_watch.coalesce_roles").contains(&role) {
            return None;
        }
        Some(get_num(&self.st, defaults::raw("wake_watch.set_rewake_ms")).max(0.0))
    }

    /// The coalesce window of a watcher of `role` (GH #845 phase 2): `Some(ms)` when `devswarm.wakeWatchWindowMs` is above 0 and the
    /// role is one of `wake_watch.window_roles`, else `None` (every wake edge prints at once, as in phase 1).
    pub fn window_ms(&self, role: &str) -> Option<f64> {
        if !defaults::list("wake_watch.window_roles").contains(&role) {
            return None;
        }
        Some(get_num(&self.st, defaults::raw("wake_watch.set_window_ms"))).filter(|ms| *ms > 0.0)
    }

    /// `pollMsFromEnv`: the poll interval in milliseconds, clamped to the schema's bounds.
    pub fn poll_ms(&self) -> u64 {
        let entry = defaults::raw("wake_watch.set_poll_ms");
        let n = get_num(&self.st, entry);
        let (lo, hi) = (defaults::num("wake_watch.poll_min_ms") as f64, defaults::num("wake_watch.poll_max_ms") as f64);
        n.clamp(lo, hi) as u64
    }
}

/// What the harness serving this watcher's process says about it (#1106): role and identity from the harness file, not from
/// DevSwarm variables. An env-only harness (DevSwarm) runs no op; an op-backed one (Orca) runs the seam's read-only lookup.
fn harness_of(p: &Proc) -> RequestHarness {
    for_request_current_in(&p.env, Some(&p.cwd))
}

/// `isChildWorkspace(env)`: the serving harness's child answer.
pub fn is_child_workspace(p: &Proc) -> bool {
    child_workspace_for(p, &harness_of(p))
}

/// [`is_child_workspace`] for an already resolved harness (the pure core). When no harness serves the call the legacy variable
/// decides (non-blank after trimming). A served harness decides, a whitespace-only source branch included: it is a child, as the
/// role matrix, the harness file's own rule and the other sites count it (the stricter reading).
pub fn child_workspace_for(p: &Proc, h: &RequestHarness) -> bool {
    if h.name.is_some() { h.is_child } else { p.env_nonblank("wake_watch.env_source_branch").is_some() }
}

/// The caller's own workspace id (trimmed, non-blank): the serving harness's uniform field, or the legacy builder variable when
/// no harness serves the call.
pub fn builder_id_for(p: &Proc, h: &RequestHarness) -> Option<String> {
    if h.name.is_some() {
        h.identity.get(defaults::text("harness.field_workspace_id")).and_then(|v| v.as_deref()).map(|v| js_trim(v).to_string()).filter(|v| !v.is_empty())
    } else {
        p.env_nonblank("mesh_write.env_builder_id")
    }
}

/// The caller's mesh identity selected by its harness policy, or its legacy builder id.
fn workspace_id_for(p: &Proc, h: &RequestHarness) -> Option<String> {
    if h.child_identity_field.is_some() { h.workspace_id().map(js_trim).filter(|id| is_safe_id(id)).map(str::to_string) } else { builder_id_for(p, h) }
}

/// The registered descriptors (`readDescriptors`): the `*.json` files of `workspaces/` that parse and carry a worktree path, a
/// session id and a safe id, in file-name order.
pub fn read_descriptors(home: &Path) -> Vec<J> {
    read_rows(home, true)
}

/// Every descriptor with a worktree path and a safe id, session or not: the DevSwarm app's own row for a Primary's checkout has
/// `sessionId: null`, and a watcher armed under either row covers the checkout.
pub fn read_checkout_rows(home: &Path) -> Vec<J> {
    read_rows(home, false)
}

fn read_rows(home: &Path, need_session: bool) -> Vec<J> {
    let dir = devswarm_root(home).join(defaults::text("mesh_write.dir_workspaces"));
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut names: Vec<String> =
        rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(defaults::text("mesh_write.json_suffix"))).collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut out = Vec::new();
    for n in names {
        let Some(d) = super::read::read_text(&dir.join(&n)).and_then(|t| super::read::parse_json(&t)) else { continue };
        let safe_id = matches!(d.get("id"), Some(J::Str(s)) if is_safe_id(s));
        if matches!(d, J::Obj(_)) && j_truthy(d.get("worktreePath")) && (!need_session || j_truthy(d.get("sessionId"))) && safe_id {
            out.push(d);
        }
    }
    out
}

/// A string member that is JavaScript-truthy.
pub fn str_member(d: &J, key: &str) -> Option<String> {
    match d.get(key) {
        Some(J::Str(s)) if !s.is_empty() => Some(s.clone()),
        Some(v) if j_truthy(Some(v)) => Some(j_string(v)),
        _ => None,
    }
}

/// `realFormsOf(p)`: the resolved path and its real path.
pub fn real_forms(p: &str, cwd: &str) -> HashSet<String> {
    let mut forms = HashSet::new();
    if p.is_empty() {
        return forms;
    }
    let resolved = ident::resolve(cwd, p);
    if let Some(real) = ident::realpath(&resolved) {
        forms.insert(real);
    }
    forms.insert(resolved);
    forms
}

/// The descriptor (if any) whose worktree is the working directory.
fn descriptor_at(descriptors: &[J], cwd: &str) -> Option<J> {
    let cwd_forms = real_forms(cwd, cwd);
    descriptors.iter().find(|d| str_member(d, "worktreePath").is_some_and(|wt| !real_forms(&wt, cwd).is_disjoint(&cwd_forms))).cloned()
}

/// `isDevswarmActiveGate`: arms on positive evidence of DevSwarm and on nothing else.
pub fn gate(p: &Proc) -> R<bool> {
    // the harness is resolved once for the whole gate
    let h = harness_of(p);
    // an unresolved role (a harness that requires role evidence it could not read) never arms: no Primary evidence, no watcher
    if h.role_unresolved {
        return Ok(false);
    }
    // (a) the explicit opt-in / feature-detect
    if crate::checks::spawnctx::devswarm_active_for(&p.st, &h) {
        return Ok(true);
    }
    // (b) tier 1 of the identity: a child workspace with a builder id
    if child_workspace_for(p, &h) && workspace_id_for(p, &h).is_some() {
        return Ok(true);
    }
    // (c) tier 2: a registered descriptor for this directory
    if descriptor_at(&read_descriptors(&p.home), &p.cwd).is_some() {
        return Ok(true);
    }
    // (d) DevSwarm state on disk for this repo's own key
    if let Some(key) = ident::repo_key_for_worktree(&p.cwd)?
        && super::read::summary_path(&p.home, &key).exists()
    {
        return Ok(true);
    }
    Ok(false)
}

/// The resolved identity of a watcher.
#[derive(Clone, Debug)]
pub struct Identity {
    /// Watching as the Primary (otherwise as a child).
    pub primary: bool,
    /// The workspace id.
    pub id: String,
    /// The descriptor the identity was matched by (a child resolved by directory).
    pub descriptor: Option<J>,
}

impl Identity {
    /// The role word of the lines.
    pub fn role(&self) -> &'static str {
        if self.primary { defaults::text("wake_watch.role_primary") } else { defaults::text("wake_watch.role_child") }
    }
}

fn main_worktree(cwd: &str) -> R<Option<String>> {
    Ok(ident::resolve_context(cwd, false)?.main_worktree)
}

/// `resolveIdentity`: env first, then a descriptor matched by directory, then the Primary of the project.
pub fn resolve_identity(p: &Proc) -> R<Option<Identity>> {
    resolve_identity_for(p, &harness_of(p))
}

fn resolve_identity_for(p: &Proc, h: &RequestHarness) -> R<Option<Identity>> {
    // `main` only on positive evidence: an unresolved role resolves to no identity, never to a Primary or a descriptor's child
    if h.role_unresolved {
        return Ok(None);
    }
    if child_workspace_for(p, h)
        && let Some(bid) = workspace_id_for(p, h)
    {
        return Ok(Some(Identity { primary: false, id: bid, descriptor: None }));
    }
    if child_workspace_for(p, h) && h.child_identity_field.is_some() {
        return Ok(None);
    }
    if let Some(d) = descriptor_at(&read_descriptors(&p.home), &p.cwd) {
        let id = str_member(&d, "id").unwrap_or_default();
        if id.starts_with(defaults::text("mesh_write.primary_prefix")) {
            // a Primary's own record: confirm it against the registered id of this repo before relabelling it
            let registered = match main_worktree(&p.cwd)? {
                Some(main) => Some(ident::primary_workspace_id(&main)?),
                None => None,
            };
            if registered.as_deref() == Some(id.as_str()) {
                return Ok(Some(Identity { primary: true, id, descriptor: None }));
            }
        }
        return Ok(Some(Identity { primary: false, id, descriptor: Some(d) }));
    }
    let Some(main) = main_worktree(&p.cwd)? else { return Ok(None) };
    let id = ident::primary_workspace_id(&main)?;
    Ok(if id.is_empty() { None } else { Some(Identity { primary: true, id, descriptor: None }) })
}

fn legacy_hash(id: &str) -> String {
    crate::meshw::send::hash_from_workspace_id(id)
}

/// `resolvePrimaryHashes`: the repo-key bucket and the legacy per-id bucket of the Primary.
pub fn primary_hashes(cwd: &str) -> R<Option<Hashes>> {
    let repo_key = ident::repo_key_for_worktree(cwd)?;
    let fallback = match main_worktree(cwd)? {
        Some(main) => Some(legacy_hash(&ident::primary_workspace_id(&main)?)),
        None => None,
    };
    if repo_key.is_none() && fallback.is_none() {
        return Ok(None);
    }
    let fallback = fallback.filter(|f| Some(f) != repo_key.as_ref());
    Ok(Some(Hashes { repo_key, fallback }))
}

/// `resolveChildHashes`: the repo-key bucket and the child's own legacy bucket.
pub fn child_hashes(cwd: &str, id: &str) -> R<Option<Hashes>> {
    let repo_key = ident::repo_key_for_worktree(cwd)?;
    let fallback = (!id.is_empty()).then(|| legacy_hash(id));
    if repo_key.is_none() && fallback.is_none() {
        return Ok(None);
    }
    let fallback = fallback.filter(|f| Some(f) != repo_key.as_ref());
    Ok(Some(Hashes { repo_key, fallback }))
}

/// A deferral reason for a caller that wants the code only.
pub fn defer_reason(d: &Defer) -> &str {
    &d.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orca_child_without_a_descriptor_never_resolves_as_primary() {
        if !crate::harness_fixture::activate_orca_with_workspace_lookup() {
            return;
        }
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-who-orca-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let env = [("ORCA_TERMINAL_HANDLE".into(), "term".into()), ("ORCA_WORKTREE_ID".into(), "forged".into())].into_iter().collect::<Env>();
        let p = Proc {
            home: home.clone(),
            cwd: crate::repo::root().display().to_string(),
            env: env.clone(),
            st: Settings { home: home.display().to_string(), env },
            root: String::new(),
        };
        assert!(read_descriptors(&home).is_empty());
        let mut h = RequestHarness::default();
        h.name = Some("orca".into());
        h.is_child = true;
        h.child_identity_field = Some("mesh_workspace_id".into());
        assert!(resolve_identity_for(&p, &h).unwrap().is_none());
        let mut h = harness_of(&p);
        let raw = format!("repo::{}", std::fs::canonicalize(&p.cwd).unwrap().display());
        assert_eq!(h.workspace_id(), Some(crate::harness::load::sha256_hex(raw.as_bytes()).as_str()));
        assert!(builder_id_for(&p, &h).is_none(), "an Orca mesh identity does not invent a DevSwarm builder id");
        assert!(h.workspace_id().is_some());
        let identity = resolve_identity_for(&p, &h).unwrap().unwrap();
        assert_eq!(Some(identity.id.as_str()), h.workspace_id());
        assert!(!identity.primary);
        assert!(is_safe_id(&identity.id));
        assert_eq!(identity.id.len(), 64);
        h.identity.insert("mesh_workspace_id".into(), Some("unsafe::/id".into()));
        assert!(resolve_identity_for(&p, &h).unwrap().is_none());
    }

    /// The mesh half's arming gate follows the serving host like the session watcher's: on Orca the unset switch is off, a stored
    /// `devswarm_wake_watch=true` option (the entry's own default value, but the owner's choice) turns it on, and off stays off.
    #[test]
    fn on_orca_the_mesh_half_is_off_until_the_owner_sets_devswarm_wake_watch() {
        if !crate::harness_fixture::activate_orca() {
            return; // ran in a child with orca active and trusted through the owner's override
        }
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-who-orca-switch-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let key = format!("{}{}", defaults::text("guardkit.plugin_option_prefix"), "devswarm_wake_watch".to_ascii_uppercase());
        let proc_of = |markers: &[(&str, &str)], extra: &[(&str, &str)]| {
            let mut env: Env = markers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let st_env: Env = env.iter().map(|(k, v)| (k.clone(), v.clone())).chain(extra.iter().map(|(k, v)| (k.to_string(), v.to_string()))).collect();
            env.extend(st_env.clone());
            Proc {
                home: home.clone(),
                cwd: crate::repo::root().display().to_string(),
                env,
                st: Settings { home: home.display().to_string(), env: st_env },
                root: String::new(),
            }
        };
        let orca = [("ORCA_AGENT_SESSION_ID", "orca-s")];
        assert!(proc_of(&orca, &[]).switched_off_by_host("wake_watch.set_enabled"), "unset on Orca is off");
        assert!(!proc_of(&orca, &[(key.as_str(), "true")]).switched_off_by_host("wake_watch.set_enabled"), "an explicit true enables Orca");
        assert!(proc_of(&orca, &[(key.as_str(), "false")]).switched_off_by_host("wake_watch.set_enabled"), "an explicit false stays off");
        assert!(!proc_of(&[], &[]).switched_off_by_host("wake_watch.set_enabled"), "unset elsewhere is on");
        // the merged runner hands the watched session's host: it decides, not this process's own markers (review2 P1 2)
        assert!(proc_of(&[], &[]).switched_off_for_host("wake_watch.set_enabled", Some(Some("orca"))), "a watched Orca session, a marker-free watcher: off");
        assert!(!proc_of(&orca, &[]).switched_off_for_host("wake_watch.set_enabled", Some(None)), "a watched plain session, an Orca-marked watcher: on");
        assert!(!proc_of(&orca, &[(key.as_str(), "true")]).switched_off_for_host("wake_watch.set_enabled", Some(Some("orca"))), "the owner's value still wins");
    }

    #[test]
    fn an_orca_child_with_no_mapped_id_ignores_a_matching_primary_descriptor() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-who-orca-primary-{}", std::process::id()));
        let cwd = crate::repo::root().display().to_string();
        let dir = devswarm_root(&home).join(defaults::text("mesh_write.dir_workspaces"));
        std::fs::create_dir_all(&dir).unwrap();
        let primary_id = ident::primary_workspace_id(&cwd).unwrap();
        std::fs::write(
            dir.join(format!("{primary_id}.json")),
            serde_json::json!({
                "id": primary_id, "worktreePath": cwd, "sessionId": "primary-session"
            })
            .to_string(),
        )
        .unwrap();
        let p = Proc { home: home.clone(), cwd, env: Env::new(), st: Settings { home: home.display().to_string(), env: Env::new() }, root: String::new() };
        let reg = ah_harness::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let mut h = RequestHarness::default();
        h.name = Some("orca".into());
        h.is_child = true;
        h.child_identity_field = reg.get("orca").unwrap().file.role.child_identity_field.clone();
        assert!(descriptor_at(&read_descriptors(&home), &p.cwd).is_some());
        assert!(h.child_identity_field.is_some());
        assert!(resolve_identity_for(&p, &h).unwrap().is_none());
        h.child_identity_field = None;
        assert!(resolve_identity_for(&p, &h).unwrap().is_some(), "legacy descriptor recovery remains available");
    }

    #[test]
    fn an_unresolved_orca_role_arms_no_watcher_and_resolves_no_primary_even_beside_a_primary_descriptor() {
        if !crate::harness_fixture::activate_orca() {
            return; // ran in a child with orca active and trusted through the owner's override
        }
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-who-orca-unresolved-{}", std::process::id()));
        let cwd = crate::repo::root().display().to_string();
        let dir = devswarm_root(&home).join(defaults::text("mesh_write.dir_workspaces"));
        std::fs::create_dir_all(&dir).unwrap();
        let primary_id = ident::primary_workspace_id(&main_worktree(&cwd).unwrap().unwrap()).unwrap();
        std::fs::write(
            dir.join(format!("{primary_id}.json")),
            serde_json::json!({
                "id": primary_id, "worktreePath": cwd, "sessionId": "primary-session"
            })
            .to_string(),
        )
        .unwrap();
        let proc_of = |pairs: &[(&str, &str)]| {
            let env: Env = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            Proc { home: home.clone(), cwd: cwd.clone(), env: env.clone(), st: Settings { home: home.display().to_string(), env }, root: String::new() }
        };
        // a test build never reaches the real Orca host: the lookup cannot answer, so the role is unresolved
        let orca = proc_of(&[("ORCA_AGENT_SESSION_ID", "chat-1")]);
        assert!(harness_of(&orca).role_unresolved);
        assert!(!gate(&orca).unwrap(), "no Primary evidence: no watcher arms");
        assert!(resolve_identity(&orca).unwrap().is_none(), "no Primary identity from a descriptor or the project");
        let tied = proc_of(&[("ORCA_TERMINAL_HANDLE", "t-1"), ("DEVSWARM_REPO_ID", "r1")]);
        assert!(!gate(&tied).unwrap() && resolve_identity(&tied).unwrap().is_none(), "a detection tie stays unresolved");
        // DevSwarm over the very same descriptor: armed and the Primary, as before
        let ds = proc_of(&[("DEVSWARM_REPO_ID", "r"), ("DEVSWARM_BUILDER_ID", "b"), ("DEVSWARM_SOURCE_BRANCH", "")]);
        assert!(gate(&ds).unwrap());
        let identity = resolve_identity(&ds).unwrap().unwrap();
        assert!(identity.primary && identity.id == primary_id);
    }

    #[test]
    fn devswarm_child_without_builder_keeps_primary_descriptor_and_fallback() {
        crate::defaults::init().unwrap();
        let home = crate::testtmp::path(format!("ah-who-devswarm-primary-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let cwd = crate::repo::root().display().to_string();
        let env: Env = [("DEVSWARM_SOURCE_BRANCH".into(), "feat/child".into())].into();
        let p = Proc { home: home.clone(), cwd, env: env.clone(), st: Settings { home: home.display().to_string(), env }, root: String::new() };
        let reg = ah_harness::harness::load::load_from(&crate::repo::root().join("../plugins/anti-hall"), None);
        let h = ah_harness::harness::detect::for_request(&reg, &p.env);
        assert!(child_workspace_for(&p, &h));
        assert!(builder_id_for(&p, &h).is_none());
        assert!(read_descriptors(&home).is_empty());
        let primary = resolve_identity_for(&p, &h).unwrap().unwrap();
        assert!(primary.primary);
        let main = main_worktree(&p.cwd).unwrap().unwrap();
        assert_eq!(primary.id, ident::primary_workspace_id(&main).unwrap());
        let dir = devswarm_root(&home).join(defaults::text("mesh_write.dir_workspaces"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{}.json", primary.id)),
            serde_json::json!({
                "id": primary.id, "worktreePath": p.cwd, "sessionId": "primary-session"
            })
            .to_string(),
        )
        .unwrap();
        let matched = resolve_identity_for(&p, &h).unwrap().unwrap();
        assert!(matched.primary);
        assert_eq!(matched.id, primary.id);
        assert!(matched.descriptor.is_none());
    }

    /// `isDevswarmActive`: the kill switch, the supervisor mode, then the session's repository id (the same rule as the compiled
    /// spawn-context helpers, which this calls).
    fn devswarm_active(st: &Settings) -> bool {
        crate::checks::spawnctx::devswarm_active(st)
    }

    fn st(env: &[(&str, &str)]) -> Settings {
        Settings { home: "/nonexistent-home".into(), env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    /// The mode read never depends on the plugin root (the entry has no legacy file): the variable decides, then the repository variable.
    #[test]
    fn the_supervisor_mode_is_decided_from_the_environment_alone() {
        assert!(devswarm_active(&st(&[("ANTIHALL_DEVSWARM_SUPERVISOR", "on")])));
        assert!(!devswarm_active(&st(&[("ANTIHALL_DEVSWARM_SUPERVISOR", " OFF "), ("DEVSWARM_REPO_ID", "r")])));
        assert!(devswarm_active(&st(&[("DEVSWARM_REPO_ID", "r")])), "auto follows the repository variable");
        assert!(!devswarm_active(&st(&[])), "auto without it is dormant");
    }
    /// An unreadable `settings.json` inside the DevSwarm gate does not end the gate as "not DevSwarm": the remaining tiers still
    /// run, as `isDevswarmActiveGate` runs them (devswarm-wake-watch.js:1567-1613).
    #[test]
    fn an_unreadable_settings_file_still_lets_the_later_tiers_arm_the_gate() {
        let home = crate::testtmp::path(format!("ah-who-gate-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".anti-hall")).unwrap();
        std::fs::write(home.join(".anti-hall/settings.json"), "{not json").unwrap();
        let env: Env = [(defaults::text("wake_watch.env_source_branch"), "b"), (defaults::text("mesh_write.env_builder_id"), "id1")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let st = Settings { home: home.to_string_lossy().into(), env: env.clone() };
        let p = Proc { home: home.clone(), cwd: home.to_string_lossy().into(), env, st, root: String::new() };
        assert!(gate(&p).unwrap(), "tier 1 (child workspace with a builder id) arms it");
        let bare = Proc { env: Env::new(), st: Settings { home: p.st.home.clone(), env: Default::default() }, ..p };
        assert!(!gate(&bare).unwrap(), "no evidence at any tier: not DevSwarm");
        crate::discard::harmless(std::fs::remove_dir_all(&home)); // keep: cleanup
    }
}
