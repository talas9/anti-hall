//! Mapping a host call's result onto the closed error kinds (plan §2.1). Order: a missing CLI is `unavailable`; a timeout is
//! `timeout` on a read and `in_doubt` on anything that writes (the host may have acted: verify, never re-run blindly); then the
//! op's own rules, then the file's (`exit`, `stderr_re`, `json_path` -> map); a failed call no rule matches is `failed`.
//! `held` is never an error: it is an ok outcome with a flag ([`super::parse::Parsed::held`]).
use super::parse;
use super::runner::RunResult;
use super::safety::Class;
use super::schema::{ErrorKind, ErrorRule};
use serde_json::Value;

fn rule_kind(r: &ErrorRule, res: &RunResult, doc: Option<&Value>) -> Option<ErrorKind> {
    if let Some(code) = r.exit {
        return (res.status == Some(code)).then_some(r.kind).flatten();
    }
    if let Some(re) = &r.stderr_re {
        return regex::Regex::new(re).ok().filter(|re| re.is_match(&res.stderr)).and(r.kind);
    }
    let path = r.json_path.as_deref()?;
    let v = parse::first(doc?, path)?;
    let key = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
    r.map.get(&key).copied().or(r.kind)
}

/// The kind of a finished call, or `None` when it succeeded. `doc` is the parsed JSON output, when there is one.
pub fn classify(class: Class, op_rules: &[ErrorRule], file_rules: &[ErrorRule], res: &RunResult, doc: Option<&Value>) -> Option<ErrorKind> {
    if res.missing {
        return Some(ErrorKind::Unavailable);
    }
    if res.timed_out {
        return Some(if class == Class::Read { ErrorKind::Timeout } else { ErrorKind::InDoubt });
    }
    let ruled = op_rules.iter().chain(file_rules).find_map(|r| rule_kind(r, res, doc));
    match (res.ok, ruled) {
        (_, Some(k)) => Some(k),
        (true, None) => None,
        (false, None) => Some(ErrorKind::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn res(ok: bool, status: i32, stderr: &str) -> RunResult {
        RunResult { ok, status: Some(status), stderr: stderr.into(), ..RunResult::default() }
    }

    #[test]
    fn missing_timeout_rules_and_the_failed_fallback_map_onto_the_closed_kinds() {
        let rules = vec![
            ErrorRule { json_path: Some("error.code".into()), map: BTreeMap::from([("consumer_fenced".into(), ErrorKind::Refused)]), ..ErrorRule::default() },
            ErrorRule { stderr_re: Some("Unknown command".into()), kind: Some(ErrorKind::Unsupported), ..ErrorRule::default() },
            ErrorRule { exit: Some(4), kind: Some(ErrorKind::NotFound), ..ErrorRule::default() },
        ];
        let missing = RunResult { missing: true, ..RunResult::default() };
        assert_eq!(classify(Class::Read, &[], &rules, &missing, None), Some(ErrorKind::Unavailable));
        let late = RunResult { timed_out: true, ..RunResult::default() };
        assert_eq!(classify(Class::Read, &[], &rules, &late, None), Some(ErrorKind::Timeout));
        assert_eq!(classify(Class::SoftWrite, &[], &rules, &late, None), Some(ErrorKind::InDoubt), "a write that timed out is in doubt");
        let doc = json!({"ok": false, "error": {"code": "consumer_fenced"}});
        assert_eq!(classify(Class::Read, &[], &rules, &res(false, 1, ""), Some(&doc)), Some(ErrorKind::Refused));
        assert_eq!(classify(Class::Read, &[], &rules, &res(false, 1, "Unknown command: x"), None), Some(ErrorKind::Unsupported));
        assert_eq!(classify(Class::Read, &[], &rules, &res(false, 4, ""), None), Some(ErrorKind::NotFound));
        assert_eq!(classify(Class::Read, &[], &rules, &res(false, 9, "boom"), None), Some(ErrorKind::Failed));
        assert_eq!(classify(Class::Read, &[], &rules, &res(true, 0, ""), None), None);
        // the op's own rule wins over the file's
        let own = vec![ErrorRule { exit: Some(4), kind: Some(ErrorKind::Transient), ..ErrorRule::default() }];
        assert_eq!(classify(Class::Read, &own, &rules, &res(false, 4, ""), None), Some(ErrorKind::Transient));
    }
}
