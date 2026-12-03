//! Mapping a host call's result onto the closed error kinds (plan §2.1). Order: a missing CLI is `unavailable`; a timeout is
//! `timeout` on a read and `in_doubt` on anything that writes (the host may have acted: verify, never re-run blindly); then the
//! op's own rules, then the file's (`exit`, `stderr_re`, `json_path` -> map); a failed call no rule matches is `failed`.
//! `held` is never an error: it is an ok outcome with a flag ([`super::parse::Parsed::held`]).
use super::parse;
use super::runner::RunResult;
use super::safety::Class;
use super::schema::{ErrorKind, ErrorRule};
use serde_json::Value;

/// What a matching rule decides: an error kind, or success (`ok = true`).
#[derive(Clone, Copy)]
enum Ruled {
    Kind(ErrorKind),
    Ok,
}

fn rule_kind(r: &ErrorRule, res: &RunResult, doc: Option<&Value>) -> Option<Ruled> {
    let decide = |hit: bool| hit.then(|| if r.ok { Some(Ruled::Ok) } else { r.kind.map(Ruled::Kind) }).flatten();
    if let Some(code) = r.exit {
        return decide(res.status == Some(code));
    }
    if r.exit_nonzero {
        // a process that ended on its own without exit 0: a non-zero exit, or a signal the engine did not send (its own kill is
        // `timed_out`, decided above)
        return decide(res.status.is_some_and(|s| s != 0) || (res.status.is_none() && res.signal.is_some()));
    }
    if let Some(re) = &r.stderr_re {
        return decide(regex::Regex::new(re).ok().is_some_and(|re| re.is_match(&res.stderr)));
    }
    let path = r.json_path.as_deref()?;
    let v = parse::first(doc?, path)?;
    let key = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
    r.map.get(&key).copied().map(Ruled::Kind).or_else(|| decide(true))
}

/// The kind of a finished call, or `None` when it succeeded. `doc` is the parsed JSON output, when there is one.
pub fn classify(class: Class, op_rules: &[ErrorRule], file_rules: &[ErrorRule], res: &RunResult, doc: Option<&Value>) -> Option<ErrorKind> {
    if res.missing {
        return Some(ErrorKind::Unavailable);
    }
    if res.timed_out {
        return Some(if class == Class::Read { ErrorKind::Timeout } else { ErrorKind::InDoubt });
    }
    // a missing CLI and a kill are decided above: no rule can turn them into a success
    let ruled = op_rules.iter().chain(file_rules).find_map(|r| rule_kind(r, res, doc));
    match (res.ok, ruled) {
        (_, Some(Ruled::Kind(k))) => Some(k),
        (_, Some(Ruled::Ok)) | (true, None) => None,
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

    #[test]
    fn a_non_zero_exit_rule_can_mean_success_but_never_for_a_kill_or_a_missing_cli() {
        let ok_nonzero = vec![ErrorRule { exit_nonzero: true, ok: true, ..ErrorRule::default() }];
        assert_eq!(classify(Class::DestructiveRead, &ok_nonzero, &[], &res(false, 2, "boom"), None), None, "a non-zero exit is an answer");
        assert_eq!(classify(Class::DestructiveRead, &ok_nonzero, &[], &res(true, 0, ""), None), None);
        let killed = RunResult { timed_out: true, signal: Some(9), ..RunResult::default() };
        assert_eq!(classify(Class::DestructiveRead, &ok_nonzero, &[], &killed, None), Some(ErrorKind::InDoubt));
        let missing = RunResult { missing: true, ..RunResult::default() };
        assert_eq!(classify(Class::DestructiveRead, &ok_nonzero, &[], &missing, None), Some(ErrorKind::Unavailable));
        let signalled = RunResult { signal: Some(15), ..RunResult::default() };
        assert_eq!(classify(Class::DestructiveRead, &ok_nonzero, &[], &signalled, None), None, "a signal the engine did not send");
        // a spawn that failed without a status is not an exit: the rule does not match
        let spawn = RunResult { error: Some("Not a directory".into()), ..RunResult::default() };
        assert_eq!(classify(Class::DestructiveRead, &ok_nonzero, &[], &spawn, None), Some(ErrorKind::Failed));
        // an earlier specific rule still wins over the success rule
        let both = vec![ErrorRule { exit: Some(4), kind: Some(ErrorKind::NotFound), ..ErrorRule::default() }, ok_nonzero[0].clone()];
        assert_eq!(classify(Class::Read, &both, &[], &res(false, 4, ""), None), Some(ErrorKind::NotFound));
    }
}
