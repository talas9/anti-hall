//! The environment of one request (D76).
//!
//! A hook runs in its host's environment, and the Node guards read switches, the home directory and the entry point
//! from it. The daemon's own environment is a different thing (it was started once, by whichever client came first), so a
//! check evaluated with it would answer for the wrong session. The client therefore forwards the variables the checks
//! read (`request_env.allow`) with each request, and every check runs against that [`RequestEnv`], never the process's.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::defaults;

/// Upward slot: the environment names the loaded host harnesses need forwarded (their `[detect]`, `[identity]`, `[role]`,
/// `[env_forward]` and kill / override variables), filled by the harness layer. Empty: only `request_env.allow` is forwarded.
static HARNESS_NAMES: std::sync::OnceLock<fn() -> Vec<String>> = std::sync::OnceLock::new();

/// Fill the harness-names slot (called by the harness layer's `install_layer`; the first call wins).
pub fn install_harness_names(f: fn() -> Vec<String>) {
    crate::discard::harmless(HARNESS_NAMES.set(f).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("HARNESS_ENV_NAMES");
}

/// The names the harnesses add to the allowlist right now (read once per request environment, not per variable).
fn harness_names() -> Vec<String> {
    HARNESS_NAMES.get().map_or_else(Vec::new, |f| f())
}

fn allowed_with(name: &str, extra: &[String]) -> bool {
    if defaults::shipped("request_env.peer_pid_key").as_str() == Some(name) {
        return false;
    }
    (defaults::has("cm.env_worker") && defaults::shipped("cm.env_worker").as_str() == Some(name))
        || presence_only(name)
        || extra.iter().any(|n| n == name)
        || defaults::list("request_env.allow").into_iter().any(|a| a.strip_suffix('*').map_or(a == name, |prefix| name.starts_with(prefix)))
}

/// Whether `name` is on the forwarding allowlist: `request_env.allow` (a trailing `*` matches a prefix) plus the names every
/// loaded harness declares (plan §5), so the client capture and the daemon's receipt use the same union.
pub fn allowed(name: &str) -> bool {
    allowed_with(name, &harness_names())
}

/// Whether `name` is forwarded as a presence flag only (`request_env.presence_only`): a secret the checks must be able to tell is set
/// but must never see. A non-empty value travels as the presence text, an empty one is dropped.
pub fn presence_only(name: &str) -> bool {
    defaults::list("request_env.presence_only").contains(&name)
}

/// The allowlisted environment of one request.
///
/// It is *incomplete* when the checks cannot trust it to say what the Node guards would read: the client's variables
/// were dropped (over `request_env.max_bytes`), the request carried no environment line, or the client had no usable
/// `HOME`. An incomplete environment makes every check that reads the environment take its failure policy instead (see
/// `run_env_guarded` in the checks), because evaluating with no home and default switches would answer for a
/// different session (a gate that is on would read as off, and the engine would allow what Node blocks).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "BTreeMap<String, String>")]
pub struct RequestEnv {
    vars: BTreeMap<String, String>,
    incomplete: bool,
    /// The process that sent the request (the daemon's peer on the socket), never anything the client wrote.
    peer_pid: Option<u32>,
}

impl Serialize for RequestEnv {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        let mut m = self.vars.clone();
        if self.incomplete {
            m.insert(defaults::text("request_env.incomplete_key").into(), "1".into());
        }
        m.serialize(ser)
    }
}

impl From<BTreeMap<String, String>> for RequestEnv {
    /// Keep only the allowlisted names (whatever sent the map, the daemon never evaluates with more), and none at all
    /// (flagged incomplete) when the rest would exceed `request_env.max_bytes`.
    fn from(m: BTreeMap<String, String>) -> Self {
        let flagged = m.contains_key(defaults::text("request_env.incomplete_key"));
        let extra = harness_names();
        let kept: BTreeMap<String, String> = m
            .into_iter()
            .filter(|(k, _)| allowed_with(k, &extra))
            .filter_map(|(k, v)| {
                if !presence_only(&k) {
                    return Some((k, v));
                }
                (!v.is_empty()).then(|| (k, defaults::text("request_env.presence_text").to_string()))
            })
            .collect();
        let size: usize = kept.iter().map(|(k, v)| k.len() + v.len()).sum();
        if size as u64 > defaults::num("request_env.max_bytes") {
            return RequestEnv { vars: BTreeMap::new(), incomplete: true, peer_pid: None };
        }
        RequestEnv { vars: kept, incomplete: flagged, peer_pid: None }
    }
}

impl RequestEnv {
    /// The current process's allowlisted variables: what a client forwards, and what an in-process check sees.
    ///
    /// A process with no usable `HOME` (unset or empty) is incomplete too: Node falls back to the account's home
    /// directory there, which the engine does not read, so the checks must not evaluate against "no home".
    pub fn capture() -> RequestEnv {
        RequestEnv::capture_from(std::env::vars_os())
    }

    /// [`RequestEnv::capture`] over explicit entries. A variable that is not UTF-8 and is not on the allowlist is skipped (no check reads
    /// it). One that IS on the allowlist cannot be forwarded, and reading it as unset would answer as if a switch were off, so the
    /// capture is incomplete (every check takes its failure policy) and `request_env_non_utf8` counts it.
    pub fn capture_from(entries: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>) -> RequestEnv {
        let extra = harness_names();
        let mut lost = 0u64;
        let vars: BTreeMap<String, String> = entries
            .into_iter()
            .filter_map(|(k, v)| match (k.into_string(), v.into_string()) {
                (Ok(k), Ok(v)) => Some((k, v)),
                (Ok(k), Err(_)) => {
                    lost += u64::from(allowed_with(&k, &extra));
                    None
                }
                (Err(_), _) => None, // a name that is not UTF-8 cannot be on the allowlist
            })
            .collect();
        crate::metrics::bump_by("request_env_non_utf8", &[], lost);
        let mut e = RequestEnv::from_process_vars(vars);
        e.incomplete |= lost > 0;
        e
    }

    /// Whether this process's own environment sets `name`, unfiltered: the command line gate asks the markers of its own caller, which
    /// the allowlisted request environment drops. Only that gate calls it (no request the daemon answers).
    pub fn process_has(name: &str) -> bool {
        std::env::var_os(name).is_some()
    }

    fn from_process_vars(vars: BTreeMap<String, String>) -> RequestEnv {
        let no_home = vars.get("HOME").is_none_or(|h| h.is_empty());
        let mut e = RequestEnv::from(vars);
        e.incomplete |= no_home;
        e
    }

    /// An environment the checks must not evaluate with (see the type's docs): each takes its failure policy instead.
    pub fn incomplete() -> RequestEnv {
        RequestEnv { vars: BTreeMap::new(), incomplete: true, peer_pid: None }
    }

    /// True when the checks that read the environment must take their failure policy.
    pub fn is_incomplete(&self) -> bool {
        self.incomplete
    }

    /// An environment from explicit pairs (tests, `ah-engine check`); filtered like any other.
    pub fn from_pairs<K: Into<String>, V: Into<String>>(pairs: impl IntoIterator<Item = (K, V)>) -> RequestEnv {
        RequestEnv::from(pairs.into_iter().map(|(k, v)| (k.into(), v.into())).collect::<BTreeMap<_, _>>())
    }

    /// This environment as sent by the process `pid` (the daemon's socket peer).
    pub fn with_peer_pid(mut self, pid: Option<u32>) -> RequestEnv {
        self.peer_pid = pid;
        self
    }

    /// The process that sent the request, when the daemon could tell.
    pub fn peer_pid(&self) -> Option<u32> {
        self.peer_pid
    }

    /// The value of `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    /// The variables as an owned map.
    pub fn to_map(&self) -> std::collections::HashMap<String, String> {
        self.vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// The request line that carries this environment (without the trailing newline).
    pub fn to_line(&self) -> String {
        format!("{}{}", defaults::text("request_env.line_prefix"), serde_json::to_string(self).unwrap_or_else(|_| "{}".into()))
    }
}

/// Split a hook request body into its environment and the payload. A body without the environment line (or with one
/// that does not parse) has an incomplete, empty environment: the daemon never fills the gap from its own, and its
/// checks take their failure policy.
pub fn split_request(body: &str) -> (RequestEnv, &str) {
    let Some(rest) = body.strip_prefix(defaults::text("request_env.line_prefix")) else { return (RequestEnv::incomplete(), body) };
    let (line, payload) = rest.split_once('\n').unwrap_or((rest, ""));
    (serde_json::from_str(line).unwrap_or_else(|_| RequestEnv::incomplete()), payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_cannot_forward_a_socket_peer_pid_even_via_extra_names() {
        defaults::init().unwrap();
        let key = defaults::shipped("request_env.peer_pid_key").as_str().unwrap();
        assert!(!allowed_with(key, &[key.to_string()]));
        assert_eq!(RequestEnv::from_pairs([(key, "1234")]).get(key), None);
        let marker = defaults::shipped("cm.env_worker").as_str().unwrap();
        assert_eq!(RequestEnv::from_pairs([(marker, "restricted")]).get(marker), Some("restricted"));
    }

    #[test]
    fn only_allowlisted_names_survive() {
        let e = RequestEnv::from_pairs([("HOME", "/h"), ("ANTIHALL_X", "1"), ("CLAUDE_PLUGIN_OPTION_A", "b"), ("SECRET_TOKEN", "no"), ("AWS_KEY", "no")]);
        assert_eq!(e.get("HOME"), Some("/h"));
        assert_eq!(e.get("ANTIHALL_X"), Some("1"));
        assert_eq!(e.get("CLAUDE_PLUGIN_OPTION_A"), Some("b"));
        assert_eq!(e.get("SECRET_TOKEN"), None);
        assert_eq!(e.get("AWS_KEY"), None);
    }

    #[test]
    fn a_presence_only_secret_travels_as_a_flag_and_never_as_its_value() {
        let secret = "sk-very-secret";
        for name in defaults::list("request_env.presence_only") {
            let e = RequestEnv::from_pairs([(name, secret)]);
            assert_eq!(e.get(name), Some(defaults::text("request_env.presence_text")), "{name} must read as set");
            assert!(!e.to_line().contains(secret), "{name}: the value must not reach the wire");
            assert_eq!(RequestEnv::from_pairs([(name, "")]).get(name), None, "{name}: an empty value reads as unset");
            // the daemon filters again whatever the wire carried: the flag survives, nothing is added
            let (back, _) = split_request(&format!("{}\n{{}}", e.to_line()));
            assert_eq!(back.get(name), Some(defaults::text("request_env.presence_text")));
        }
    }

    #[test]
    fn the_git_object_store_variables_are_forwarded() {
        for name in ["GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NO_REPLACE_OBJECTS"] {
            assert!(allowed(name), "{name} changes what git reads, so the git check must see the client's value");
            assert_eq!(RequestEnv::from_pairs([(name, "v")]).get(name), Some("v"));
        }
        assert!(!allowed("GIT_AUTHOR_NAME") && !allowed("GIT_TRACE"), "and nothing else under GIT_ rides along");
    }

    #[test]
    fn the_request_line_round_trips_and_a_bare_body_has_no_environment() {
        let e = RequestEnv::from_pairs([("HOME", "/h\nx"), ("ANTIHALL_X", "é\"")]);
        let body = format!("{}\n{{\"a\":1}}", e.to_line());
        let (back, payload) = split_request(&body);
        assert_eq!((back, payload), (e, "{\"a\":1}"));
        let (none, payload) = split_request("{\"a\":1}");
        assert_eq!((none, payload), (RequestEnv::incomplete(), "{\"a\":1}"));
    }

    #[test]
    fn an_oversized_environment_is_dropped_whole() {
        let big = "x".repeat(defaults::num("request_env.max_bytes") as usize);
        let e = RequestEnv::from_pairs([("HOME", big)]);
        assert_eq!((e.get("HOME"), e.is_incomplete()), (None, true), "dropped whole, and flagged so the checks take their failure policy");
    }

    #[test]
    fn the_incomplete_flag_survives_the_wire() {
        let big = "x".repeat(defaults::num("request_env.max_bytes") as usize);
        let dropped = RequestEnv::from_pairs([("HOME", big)]);
        let (back, _) = split_request(&format!("{}\n{{}}", dropped.to_line()));
        assert!(back.is_incomplete(), "the daemon must see that the client's environment was dropped");
        let (ok, _) = split_request(&format!("{}\n{{}}", RequestEnv::from_pairs([("HOME", "/h")]).to_line()));
        assert!(!ok.is_incomplete());
        assert!(!allowed(defaults::text("request_env.incomplete_key")), "the flag is not a forwardable variable");
    }

    #[test]
    fn a_bare_or_garbled_request_line_is_incomplete() {
        assert!(split_request("{}").0.is_incomplete());
        assert!(split_request("E not-json\n{}").0.is_incomplete());
    }

    #[test]
    fn a_missing_or_empty_home_makes_the_captured_environment_incomplete() {
        let vars = |h: Option<&str>| h.map(|h| ("HOME".to_string(), h.to_string())).into_iter().collect::<BTreeMap<_, _>>();
        assert!(RequestEnv::from_process_vars(vars(None)).is_incomplete());
        assert!(RequestEnv::from_process_vars(vars(Some(""))).is_incomplete());
        assert!(!RequestEnv::from_process_vars(vars(Some("/h"))).is_incomplete());
    }

    #[test]
    fn a_non_utf8_allowlisted_variable_makes_the_capture_incomplete_and_is_counted() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let os = |s: &str| OsString::from(s);
        let bad = || OsString::from_vec(vec![0x66, 0xff, 0x6f]);
        crate::metrics::reset_this_thread();
        let e = RequestEnv::capture_from([(os("HOME"), os("/h")), (os("DISABLE_ANTIHALL_DEVSWARM"), bad())]);
        assert!(e.is_incomplete(), "an allowlisted variable was lost: never read as unset");
        assert_eq!(e.get("DISABLE_ANTIHALL_DEVSWARM"), None);
        assert_eq!(crate::metrics::bumped_on_this_thread("request_env_non_utf8", &[]), 1);
    }

    #[test]
    fn a_non_utf8_variable_off_the_allowlist_is_skipped_quietly() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        crate::metrics::reset_this_thread();
        let e = RequestEnv::capture_from([
            (OsString::from("HOME"), OsString::from("/h")),
            (OsString::from("AH_NOT_ON_ANY_ALLOWLIST_X"), OsString::from_vec(vec![0xff])),
        ]);
        assert!(!e.is_incomplete());
        assert_eq!(e.get("HOME"), Some("/h"));
        assert_eq!(crate::metrics::bumped_on_this_thread("request_env_non_utf8", &[]), 0);
    }

    #[test]
    fn a_daemon_side_filter_applies_to_whatever_the_wire_carried() {
        let (e, _) = split_request("E {\"HOME\":\"/h\",\"LD_PRELOAD\":\"/evil\"}\n{}");
        assert_eq!((e.get("HOME"), e.get("LD_PRELOAD")), (Some("/h"), None));
    }
}
