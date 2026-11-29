//! Rules format v1 (JSON). Evaluated in file order against a parsed hook payload.
//!
//! ```json
//! {"version":1,"rules":[{
//!   "id":"git-force-push",              // optional, for logs/tests
//!   "events":["PreToolUse"],            // optional; omitted or "*" = any event
//!   "tools":["Bash"],                   // optional; omitted or "*" = any tool (events without a tool never match a tools-scoped rule)
//!   "field":"command",                  // optional; dot path into tool_input (or "prompt"); default = the tool's natural subject
//!   "pattern":"git\\s+push\\b.*--force", // regex (regex crate syntax), unanchored
//!   "action":"deny",                    // deny | warn | context
//!   "message":"...",
//!   "paths":["/Users/me/proj"]          // optional; rule applies only when payload cwd is at/under one of these
//! }]}
//! ```
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

use crate::error::RulesError;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct RawFile {
    version: u32,
    rules: Vec<Value>,
}

#[derive(Deserialize)]
struct RawRule {
    #[serde(default)]
    id: String,
    #[serde(default)]
    events: Vec<String>,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    pattern: String,
    action: String,
    #[serde(default)]
    check: Option<String>,
    #[serde(default)]
    options: Value,
    #[serde(default)]
    message: String,
    /// A defaults key whose what/why/instead texts make the message (one source with the skill and the digest).
    #[serde(default)]
    message_ref: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default = "enabled_by_default")]
    enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

/// Upward slot: the text a rule shows, composed from its defaults entries by action and source key (filled by `init()`).
static RULES_COMPOSE: std::sync::OnceLock<fn(&str, &str) -> String> = std::sync::OnceLock::new();

/// Fill [`RULES_COMPOSE`] (called by `init()`; the first call wins).
pub fn install_compose(f: fn(&str, &str) -> String) {
    crate::discard::harmless(RULES_COMPOSE.set(f).map_err(|_| ())); // keep: already installed by an earlier init in this process
    crate::registry::filled("RULES_COMPOSE");
}

/// The composed text of a rule whose message lives in the defaults; empty when the slot is empty (the rule still acts).
fn compose_message(action: &str, source: &str) -> String {
    match RULES_COMPOSE.get() {
        Some(f) => f(action, source),
        None => {
            crate::registry::missing_slot("RULES_COMPOSE");
            String::new()
        }
    }
}

impl crate::telemetry::RuleAction for Action {
    fn is_deny(&self) -> bool {
        *self == Action::Deny
    }
    fn labels(&self) -> (&'static str, &'static str) {
        match self {
            Action::Deny => ("deny", "block"),
            Action::Warn => ("warn", "warning"),
            Action::Context => ("context", "context"),
        }
    }
}

/// What a matching rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Block the call.
    Deny,
    /// Let it through with a warning for the agent.
    Warn,
    /// Let it through and add the message as context.
    Context,
}

/// One compiled rule.
#[derive(Debug)]
pub struct Rule {
    /// Stable id for logs and tests.
    pub id: String,
    events: Vec<String>,
    tools: Vec<String>,
    field: Option<String>,
    re: Regex,
    /// What happens on a match.
    pub action: Action,
    /// Text shown to the agent.
    pub message: String,
    paths: Vec<String>,
    /// Built-in check (`"git"`): real logic instead of a regex; `pattern`/`message` are ignored.
    pub check: Option<String>,
    /// Free-form options handed to a built-in check.
    pub options: Value,
}

/// An ordered, validated list of rules.
#[derive(Debug, Default)]
pub struct RuleSet {
    /// The rules in file order.
    pub rules: Vec<Rule>,
    /// The file's `version` field.
    pub version: u32,
    /// The rules as data, disabled ones included: what the layers merge (`layers.rs`), so a project's rules can be laid over this set.
    pub sources: Vec<Value>,
}

/// Evaluation was abandoned because the request's budget ran out.
#[derive(Debug, PartialEq, Eq)]
pub struct Budget;

/// What a rule is matched against; built from the hook payload by `hookio`.
pub struct Subject<'a> {
    /// Hook event name, e.g. `PreToolUse`.
    pub event: &'a str,
    /// Tool name for tool events.
    pub tool: Option<&'a str>,
    /// Working directory of the session.
    pub cwd: Option<&'a str>,
    /// The tool's input object.
    pub tool_input: &'a Value,
    /// The user prompt, for prompt events.
    pub prompt: Option<&'a str>,
}

impl RuleSet {
    /// Parse and validate a rules file; the first problem is returned and nothing is half-loaded.
    pub fn parse(json: &str) -> Result<RuleSet, RulesError> {
        let f: RawFile = serde_json::from_str(json).map_err(RulesError::Json)?;
        if f.version != 1 {
            return Err(RulesError::Version(f.version));
        }
        RuleSet::from_values(f.version, f.rules, None)
    }

    /// Compile rules given as data (the merged result of the layers). A rule with `enabled = false` is kept in `sources` but not
    /// compiled. `regex_limit` caps a pattern's compiled size (untrusted layers); `None` is the regex crate's default.
    pub fn from_values(version: u32, values: Vec<Value>, regex_limit: Option<usize>) -> Result<RuleSet, RulesError> {
        let mut rules = Vec::new();
        for (i, v) in values.iter().enumerate() {
            let r: RawRule = serde_json::from_value(v.clone()).map_err(RulesError::Json)?;
            let action = match r.action.as_str() {
                "deny" => Action::Deny,
                "warn" => Action::Warn,
                "context" => Action::Context,
                a => return Err(RulesError::Action { index: i, action: a.to_string() }),
            };
            if let Some(c) = &r.check
                && crate::checks::runner::get(c).is_none()
            {
                return Err(RulesError::Check { index: i, name: c.clone() });
            }
            let mut b = regex::RegexBuilder::new(&r.pattern);
            if let Some(n) = regex_limit {
                b.size_limit(n);
            }
            let re = b.build().map_err(|source| RulesError::Pattern { index: i, id: r.id.clone(), source })?;
            if !r.enabled {
                continue;
            }
            rules.push(Rule {
                id: r.id,
                events: r.events,
                tools: r.tools,
                field: r.field,
                re,
                action,
                message: match r.message_ref.as_deref() {
                    Some(k) if !k.is_empty() => compose_message(&r.action, k),
                    _ => r.message,
                },
                paths: r.paths,
                check: r.check,
                options: r.options,
            });
        }
        Ok(RuleSet { rules, version, sources: values })
    }

    /// Read and parse a rules file.
    pub fn load(path: &std::path::Path) -> Result<RuleSet, RulesError> {
        let txt = std::fs::read_to_string(path).map_err(|source| RulesError::Io { path: path.to_path_buf(), source })?;
        RuleSet::parse(&txt)
    }

    /// All rules that match, in file order.
    pub fn matching<'a>(&'a self, s: &Subject) -> Vec<&'a Rule> {
        self.rules.iter().filter(|r| r.matches(s)).collect()
    }

    /// Like `matching`, but `over()` is consulted before each rule; when it returns true the evaluation is
    /// abandoned (`Err(Budget)`), so one request can never run past its CPU/time budget by more than one rule.
    pub fn matching_budget<'a>(&'a self, s: &Subject, over: &dyn Fn() -> bool) -> Result<Vec<&'a Rule>, Budget> {
        let mut hits = Vec::new();
        for r in &self.rules {
            if over() {
                return Err(Budget);
            }
            if r.matches(s) {
                hits.push(r);
            }
        }
        Ok(hits)
    }

    /// Stable fingerprint of the loaded rules (FNV over id+pattern+action+message), for `status`.
    pub fn fingerprint(&self) -> u64 {
        let mut all = String::new();
        for r in &self.rules {
            all.push_str(&format!("{}|{}|{:?}|{}|{}\n", r.id, r.re.as_str(), r.action, r.message, r.check.as_deref().unwrap_or("")));
        }
        crate::health::fnv(&all)
    }
}

fn listed(list: &[String], v: Option<&str>) -> bool {
    list.is_empty() || list.iter().any(|x| x == "*") || v.is_some_and(|v| list.iter().any(|x| x == v))
}

fn under(cwd: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    cwd == root || cwd.strip_prefix(root).is_some_and(|r| r.starts_with('/'))
}

fn lookup<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |cur, k| cur.get(k))
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Natural subject of a tool call: shell command, edited path, pattern, url, else the whole input.
fn natural(ti: &Value) -> String {
    for k in ["command", "file_path", "path", "pattern", "url"] {
        if let Some(Value::String(s)) = ti.get(k) {
            return s.clone();
        }
    }
    if ti.is_null() { String::new() } else { ti.to_string() }
}

impl Rule {
    /// Event / tool / project-path scope only (shared by regex rules and built-in checks).
    pub fn in_scope(&self, s: &Subject) -> bool {
        if !listed(&self.events, Some(s.event)) || !listed(&self.tools, s.tool) {
            return false;
        }
        !(!self.paths.is_empty() && !s.cwd.is_some_and(|c| self.paths.iter().any(|p| under(c, p))))
    }

    fn matches(&self, s: &Subject) -> bool {
        if self.check.is_some() || !self.in_scope(s) {
            return false;
        }
        let text = match self.field.as_deref() {
            Some("prompt") => s.prompt.unwrap_or("").to_string(),
            Some(f) => lookup(s.tool_input, f).map(as_text).unwrap_or_default(),
            None if s.event == "UserPromptSubmit" => s.prompt.unwrap_or("").to_string(),
            None => natural(s.tool_input),
        };
        self.re.is_match(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn subj<'a>(event: &'a str, tool: Option<&'a str>, cwd: Option<&'a str>, ti: &'a Value, prompt: Option<&'a str>) -> Subject<'a> {
        Subject { event, tool, cwd, tool_input: ti, prompt }
    }

    #[test]
    fn rejects_bad_files() {
        assert!(RuleSet::parse("not json").is_err());
        assert!(RuleSet::parse(r#"{"version":2,"rules":[]}"#).is_err());
        assert!(RuleSet::parse(r#"{"version":1,"rules":[{"pattern":"(","action":"deny"}]}"#).is_err());
        assert!(RuleSet::parse(r#"{"version":1,"rules":[{"pattern":"x","action":"nuke"}]}"#).is_err());
    }

    #[test]
    fn tool_and_event_scoping() {
        let rs = RuleSet::parse(r#"{"version":1,"rules":[{"events":["PreToolUse"],"tools":["Bash"],"pattern":"rm","action":"deny"}]}"#).unwrap();
        let ti = json!({"command":"rm x"});
        assert_eq!(rs.matching(&subj("PreToolUse", Some("Bash"), None, &ti, None)).len(), 1);
        assert_eq!(rs.matching(&subj("PreToolUse", Some("Edit"), None, &ti, None)).len(), 0);
        assert_eq!(rs.matching(&subj("PostToolUse", Some("Bash"), None, &ti, None)).len(), 0);
        assert_eq!(rs.matching(&subj("PreToolUse", None, None, &ti, None)).len(), 0);
    }

    #[test]
    fn project_path_scoping_is_component_aware() {
        let rs = RuleSet::parse(r#"{"version":1,"rules":[{"pattern":".","action":"warn","paths":["/p/proj"]}]}"#).unwrap();
        let ti = json!({"command":"x"});
        let m = |cwd| rs.matching(&subj("PreToolUse", Some("Bash"), cwd, &ti, None)).len();
        assert_eq!(m(Some("/p/proj")), 1);
        assert_eq!(m(Some("/p/proj/sub")), 1);
        assert_eq!(m(Some("/p/proj-other")), 0);
        assert_eq!(m(None), 0);
    }

    #[test]
    fn field_and_prompt_matching() {
        let rs = RuleSet::parse(
            r#"{"version":1,"rules":[
              {"tools":["Edit"],"field":"new_string","pattern":"TODO","action":"warn"},
              {"events":["UserPromptSubmit"],"pattern":"(?i)afk","action":"context"}]}"#,
        )
        .unwrap();
        let ti = json!({"file_path":"a","new_string":"// TODO x"});
        assert_eq!(rs.matching(&subj("PreToolUse", Some("Edit"), None, &ti, None)).len(), 1);
        let null = Value::Null;
        assert_eq!(rs.matching(&subj("UserPromptSubmit", None, None, &null, Some("I'm AFK now"))).len(), 1);
    }
}

#[cfg(test)]
mod shipped_rules {
    use super::*;
    use serde_json::json;

    fn hit(rs: &RuleSet, cmd: &str) -> Vec<String> {
        let ti = json!({ "command": cmd });
        let s = Subject { event: "PreToolUse", tool: Some("Bash"), cwd: None, tool_input: &ti, prompt: None };
        rs.matching(&s).iter().map(|r| r.id.clone()).collect()
    }

    #[test]
    fn example_rules_json_behaves() {
        let rs = RuleSet::parse(&std::fs::read_to_string(crate::repo::plugin().join("engine/rules.json")).unwrap()).unwrap();
        assert_eq!(rs.rules.len(), 3);
        for c in ["git push --force origin main", "git push -f", "git push origin +main", "git push origin main --force-with-lease"] {
            assert_eq!(hit(&rs, c), ["git-no-force-push"], "{c}");
        }
        for c in ["git push origin main", "git push -u origin feat", "git status", "echo force"] {
            assert!(hit(&rs, c).is_empty(), "{c}");
        }
        assert_eq!(hit(&rs, "git commit -m \"x\n\nCo-Authored-By: Claude <noreply@anthropic.com>\""), ["git-no-ai-self-credit"]);
        assert!(hit(&rs, "git commit -m \"fix: thing\"").is_empty());
        // a message that discusses the policy is prose, not a trailer: the session-trailer decision is the git script's alone (PR #469)
        assert!(hit(&rs, "git commit -m 'docs: reject Claude-Session: trailers'").is_empty());
        assert_eq!(hit(&rs, "rm -rf ~/"), ["rm-rf-root-or-home"]);
        assert_eq!(hit(&rs, "rm -rf /"), ["rm-rf-root-or-home"]);
        assert!(hit(&rs, "rm -rf ./build").is_empty());
        assert!(hit(&rs, "rm -rf /tmp/x").is_empty());
    }
}
