//! `scripts/devswarm-lib/core.js` argument parsing (`parseArgs`, `one`, `many`, `hasFlag`), so an `ah-engine mesh` verb
//! reads its argv exactly as `devswarm.js` does.
use crate::defaults;
use std::collections::HashMap;

/// One flag value: a string, or `true` for a bare flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagVal {
    /// `--name value` or `--name=value`.
    S(String),
    /// A bare `--name`.
    True,
}

/// Parsed argv: positionals in order and every flag's values in order.
#[derive(Debug, Clone, Default)]
pub struct Args {
    /// Words that are not flags.
    pub positionals: Vec<String>,
    /// Flag name -> values.
    pub flags: HashMap<String, Vec<FlagVal>>,
    /// The argv as given (`argv.includes('--json')` asks about the words themselves).
    pub raw: Vec<String>,
}

/// `parseArgs(argv)`: the flag split is the role check's own ([`ah_scan::roles::mesh_tokens`]), so the verb the role check judges is the
/// verb this front runs.
pub fn parse(argv: &[String]) -> Args {
    use ah_scan::roles::MeshTok;
    let mut a = Args { raw: argv.to_vec(), ..Args::default() };
    for t in ah_scan::roles::mesh_tokens(argv) {
        match t {
            MeshTok::Word(w) => a.positionals.push(w.to_string()),
            MeshTok::Flag(name, val) => a.flags.entry(name.to_string()).or_default().push(val.map_or(FlagVal::True, |v| FlagVal::S(v.to_string()))),
        }
    }
    a
}

impl Args {
    /// `one(flags, name)`: the last value, `None` when absent or when the last is a bare flag.
    pub fn one(&self, name: &str) -> Option<&str> {
        match self.flags.get(name)?.last()? {
            FlagVal::S(s) => Some(s),
            FlagVal::True => None,
        }
    }

    /// `many(flags, name)`: every string value.
    pub fn many(&self, name: &str) -> Vec<&str> {
        self.flags.get(name).map(|v| v.iter().filter_map(|x| if let FlagVal::S(s) = x { Some(s.as_str()) } else { None }).collect()).unwrap_or_default()
    }

    /// `hasFlag(flags, name)`: passed at all.
    pub fn has(&self, name: &str) -> bool {
        self.flags.get(name).is_some_and(|v| !v.is_empty())
    }

    /// `isHelpRequest(positionals, flags)`.
    pub fn is_help(&self) -> bool {
        // `flags.help || flags.h`: present at all
        self.has(defaults::text("mesh_write.flag_help"))
            || self.has(defaults::text("mesh_write.flag_h"))
            || self
                .positionals
                .iter()
                .enumerate()
                .any(|(i, p)| (i == 0 && p == defaults::text("mesh_write.verb_help")) || p == defaults::text("mesh_write.flag_dash_h"))
    }
}
