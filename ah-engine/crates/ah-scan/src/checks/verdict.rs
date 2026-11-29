//! What a built-in check is and answers (scan layer, #848): the [`Check`] trait, its [`Verdict`] and the exact-output / route
//! types. The registry of checks and the checks themselves live in the parent module (host layer).
// Discard triage (E3): every `.ok()` / `unwrap_or_default()` in this file is a deliberate keep, for these reasons:
// - an absent field is the empty value
// A failure that must be seen goes through `crate::discard` instead.

use crate::reqenv::RequestEnv;
use crate::rules::Subject;
use serde_json::Value;

/// What a check decided about one payload.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Verdict {
    /// Nothing to say.
    Allow,
    /// Refuse: exit code 2 with this reason on stderr (the way the Node guards block).
    Block(String),
    /// Exit 0 with this stdout JSON line, no decision.
    Advisory(String),
    /// Exact exit code, stdout and stderr bytes, for a Node guard whose output is not one of the shapes above
    /// (for example the JSON block of `io.blockDecision`).
    Exact(Exact),
    /// The Node guard may decide differently (for example a Jev consult would run): the engine answers with a
    /// deferral and the client runs the Node hook, so a deferral is never a silent allow (D11).
    Defer,
    /// A verdict plus rich telemetry events the daemon should record before handling the verdict.
    Routed(Box<Verdict>, Vec<RouteMeta>),
}

impl crate::telemetry::Observed for Verdict {
    fn decision(&self) -> &'static str {
        match self {
            Verdict::Routed(inner, _) => crate::telemetry::Observed::decision(&**inner),
            Verdict::Allow => "allow",
            Verdict::Block(_) => "block",
            Verdict::Advisory(_) => "advisory",
            Verdict::Exact(x) if x.code == 2 => "block",
            // any other non-zero exit is the host's non-blocking error, not an allow
            Verdict::Exact(x) if x.code != 0 => "error",
            Verdict::Exact(x) if !x.out.is_empty() => "advisory",
            Verdict::Exact(_) => "allow",
            Verdict::Defer => "defer",
        }
    }

    fn seen(&self) -> crate::telemetry::Seen {
        use crate::telemetry::{Impact, Seen, event::Outcome};
        let decision = self.decision();
        let effective = match self {
            Verdict::Routed(inner, _) => &**inner,
            _ => self,
        };
        let (outcome, injected) = match effective {
            Verdict::Allow => (Outcome::Allow, 0),
            Verdict::Block(_) => (Outcome::Block, 0),
            Verdict::Advisory(j) => (Outcome::Advise, j.len() as u64),
            Verdict::Exact(x) if x.code == 2 => (Outcome::Block, 0),
            Verdict::Exact(x) if x.code != 0 => (Outcome::Error, 0),
            Verdict::Exact(x) if !x.out.is_empty() => (Outcome::Advise, x.out.len() as u64),
            Verdict::Exact(_) => (Outcome::Allow, 0),
            Verdict::Defer => (Outcome::Defer, 0),
            Verdict::Routed(_, _) => (Outcome::Allow, 0),
        };
        let impact = match effective {
            Verdict::Block(_) => Impact::Kind("block"),
            Verdict::Advisory(_) => Impact::Kind("advisory"),
            Verdict::Exact(_) if decision == "block" || decision == "advisory" => Impact::Kind(decision),
            Verdict::Defer => Impact::Fallback,
            Verdict::Allow | Verdict::Exact(_) | Verdict::Routed(_, _) => Impact::None,
        };
        Seen { decision, outcome, injected, block_text: block_text(effective), impact }
    }
}

/// The message of a block verdict (a block, or an exit-2 answer, or an exit-0 answer whose JSON blocks), `None` for anything else.
fn block_text(v: &Verdict) -> Option<String> {
    match v {
        Verdict::Block(t) => Some(t.clone()),
        Verdict::Exact(x) if x.code == 2 || (x.code == 0 && crate::hookcfg::combine::json_blocks(&x.out)) => {
            let r = crate::hookcfg::combine::HookResult { id: String::new(), code: Some(x.code), out: x.out.clone(), err: x.err.clone() };
            Some(crate::hookcfg::combine::block_text_of(&r))
        }
        Verdict::Routed(inner, _) => block_text(inner),
        _ => None,
    }
}

/// The exact output of a Node guard: exit code, stdout and stderr, byte for byte.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Exact {
    /// The exit code.
    pub code: i32,
    /// What goes to stdout.
    pub out: String,
    /// What goes to stderr.
    pub err: String,
}

/// Rich route telemetry emitted by a routing check.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct RouteMeta {
    /// The model named in the spawn, or the inherited marker for omitted models.
    pub requested_model: String,
    /// The selected or inherited model known to the guard.
    pub parent_model: String,
    /// The classified task class.
    pub task_class: String,
    /// Recommended model tier.
    pub recommended_tier: String,
    /// Model selected by the decision, or the inherited parent model when no child model was named.
    pub selected_model: String,
    /// Route decision outcome (`allow`, `advise`, or `deny`).
    pub outcome: String,
    /// Opaque key for linking with spawn telemetry.
    pub spawn_key: String,
    /// Whether this deny forces delegation to another model.
    pub delegate: bool,
    /// Whether the verdict this route rides on blocks the spawn (exit 2), forced delegation or not.
    pub blocked: bool,
}

impl Exact {
    /// The block `io.blockDecision(reason)` produces: the JSON decision and a newline on
    /// stdout, the reason and a newline on stderr, exit 2. The JSON is written by hand so the key order is the Node
    /// object's (`decision`, then `reason`), whatever the JSON library's map order is.
    pub fn json_block(reason: &str) -> Exact {
        let quoted = serde_json::to_string(reason).unwrap_or_else(|_| String::from("\"\""));
        Exact { code: 2, out: format!("{{\"decision\":\"block\",\"reason\":{quoted}}}\n"), err: format!("{reason}\n") }
    }
}

/// A built-in check.
pub trait Check: Send + Sync {
    /// Stable name used in rules (`"check": "<name>"`) and in `docs`.
    fn name(&self) -> &'static str;
    /// One line for the generated reference.
    fn summary(&self) -> &'static str;
    /// Run on a payload. `None` means the check does not apply to this event or tool; `opts` is the rule's
    /// free-form `options` object.
    fn run(&self, subject: &Subject<'_>, opts: &Value) -> Option<Verdict>;
    /// Like [`Check::run`] but also given the whole hook payload, for checks that need fields a [`Subject`] does not
    /// carry (`session_id`, `transcript_path`, `agent_id`, `tool_use_id`, the exact event name). The dispatcher calls
    /// this one; a check that needs only the subject keeps this default.
    fn run_payload(&self, subject: &Subject<'_>, _payload: &Value, opts: &Value) -> Option<Verdict> {
        self.run(subject, opts)
    }
    /// Like [`Check::run_payload`] but also given the environment of the request (D76): the variables the host's
    /// hook process had, never the daemon's own. Every caller that evaluates a check goes through this one; a check that
    /// reads no environment keeps this default.
    fn run_env(&self, subject: &Subject<'_>, payload: &Value, opts: &Value, _env: &RequestEnv) -> Option<Verdict> {
        self.run_payload(subject, payload, opts)
    }
    /// True when the decision logic of this check is a plugin script (D88): the registered struct is a name plus a
    /// summary and holds no decision of its own. The v1.0 gate counts the checks for which this is false.
    fn scripted(&self) -> bool {
        false
    }
    /// True when this check's script of the same name is a helper the check itself calls with facts the engine read (the
    /// DevSwarm realtime advisory), so the dispatcher must not run it on the raw hook payload.
    fn script_is_helper(&self) -> bool {
        false
    }
}
