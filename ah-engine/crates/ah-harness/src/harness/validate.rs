//! The semantic checks of one harness file (the serde types already refused unknown fields and values outside the closed
//! vocabularies). Every check is scoped to the one file: name = file name, a supported schema version, a CLI name, argv of
//! literals and WHOLE-element placeholders only, required (never optional) target slots on targeted ops, compiling regular
//! expressions, declared sources and derive ops, well-formed error rules, quote-free SQLite identifiers and derive scripts
//! under `logic/harness/`.
use super::safety::Table;
use super::schema::{ErrorRule, File, Format, Op};
use crate::defaults;

/// A whole-element placeholder: `{x}` -> (`x`, false), `{x?}` -> (`x`, true). `None` for a literal.
pub fn placeholder(elem: &str) -> Option<(&str, bool)> {
    let inner = elem.strip_prefix('{')?.strip_suffix('}')?;
    let (name, optional) = match inner.strip_suffix('?') {
        Some(n) => (n, true),
        None => (inner, false),
    };
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some((name, optional))
}

fn regex_ok(file: &str, at: &str, re: &str) -> Result<(), String> {
    regex::Regex::new(re).map(|_| ()).map_err(|e| defaults::render("harness.err_regex", &[("file", &file), ("at", &at), ("detail", &e)]))
}

fn rule_ok(file: &str, at: &str, r: &ErrorRule) -> Result<(), String> {
    let matchers = usize::from(r.exit.is_some()) + usize::from(r.stderr_re.is_some()) + usize::from(r.json_path.is_some());
    let mapped = r.kind.is_some() || (r.json_path.is_some() && !r.map.is_empty());
    if matchers != 1 || !mapped {
        return Err(defaults::render("harness.err_error_rule", &[("file", &file), ("at", &at)]));
    }
    if let Some(re) = &r.stderr_re {
        regex_ok(file, at, re)?;
    }
    Ok(())
}

fn op_ok(file: &str, name: &str, op: &Op, f: &File, table: &Table) -> Result<(), String> {
    let at = |s: &str| format!("{name}.{s}");
    if let Some(d) = &op.derive
        && !f.ops.contains_key(&d.op)
    {
        return Err(defaults::render("harness.err_derive", &[("file", &file), ("at", &name), ("from", &d.op)]));
    }
    if op.unavailable || op.derive.is_some() {
        return Ok(());
    }
    if op.argv.is_empty() {
        return Err(defaults::render("harness.err_argv_empty", &[("file", &file), ("op", &name)]));
    }
    for e in &op.argv {
        if placeholder(e).is_none() && (e.contains('{') || e.contains('}')) {
            return Err(defaults::render("harness.err_placeholder", &[("file", &file), ("op", &name), ("elem", e)]));
        }
    }
    let body = defaults::text("harness.body_arg");
    if op.body_via.is_some() && op.argv.iter().any(|e| placeholder(e).is_some_and(|(n, _)| n == body)) {
        return Err(defaults::render("harness.err_body", &[("file", &file), ("op", &name)]));
    }
    match &op.target {
        Some(t) => {
            if placeholder(t).is_some_and(|(_, opt)| opt) || t.ends_with("?}") {
                return Err(defaults::render("harness.err_target_optional", &[("file", &file), ("op", &name), ("target", t)]));
            }
            if !op.argv.iter().any(|e| e == t) {
                return Err(defaults::render("harness.err_target_absent", &[("file", &file), ("op", &name), ("target", t)]));
            }
        }
        None if table.targeted(name) => return Err(defaults::render("harness.err_target_missing", &[("file", &file), ("op", &name)])),
        None => {}
    }
    if let Some(p) = &op.parse {
        if p.format == Format::Sqlite {
            let src = p.source.clone().unwrap_or_default();
            if !f.sources.contains_key(&src) {
                return Err(defaults::render("harness.err_source", &[("file", &file), ("op", &name), ("source", &src)]));
            }
        }
        if let Some(re) = &p.pattern {
            regex_ok(file, &at("parse"), re)?;
        }
    }
    for (i, r) in op.errors.iter().enumerate() {
        rule_ok(file, &at(&i.to_string()), r)?;
    }
    Ok(())
}

fn ident_ok(file: &str, source: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('"') || name.contains('\0') {
        return Err(defaults::render("harness.err_ident", &[("file", &file), ("source", &source), ("name", &name)]));
    }
    Ok(())
}

/// Check `f`, read from `file`, as harness `name`.
pub fn check(file: &str, name: &str, f: &File, table: &Table) -> Result<(), String> {
    if f.harness.name != name {
        return Err(defaults::render("harness.err_name", &[("file", &file), ("name", &f.harness.name)]));
    }
    let want = defaults::num("harness.schema_version");
    if u64::from(f.harness.schema_version) != want {
        return Err(defaults::render("harness.err_version", &[("file", &file), ("have", &f.harness.schema_version), ("want", &want)]));
    }
    if f.harness.bin.name.trim().is_empty() {
        return Err(defaults::render("harness.err_bin", &[("file", &file)]));
    }
    for (op_name, op) in &f.ops {
        op_ok(file, op_name, op, f, table)?;
    }
    for (i, r) in f.errors.iter().enumerate() {
        rule_ok(file, &i.to_string(), r)?;
    }
    let names_op = |at: &str, op: &Option<String>, field: &Option<String>| -> Result<(), String> {
        match op {
            Some(o) if !f.ops.contains_key(o) => Err(defaults::render("harness.err_derive", &[("file", &file), ("at", &at), ("from", o)])),
            Some(_) if field.is_none() => Err(defaults::render("harness.err_identity", &[("file", &file), ("at", &at)])),
            _ => Ok(()),
        }
    };
    for (field, s) in &f.identity {
        if s.env.is_none() && s.op.is_none() {
            return Err(defaults::render("harness.err_identity", &[("file", &file), ("at", field)]));
        }
        names_op(field, &s.op, &s.field)?;
        names_op(field, &s.fallback_op, &s.fallback_field)?;
    }
    for (i, c) in f.role.child_when_any.iter().enumerate() {
        let at = i.to_string();
        if c.env.is_none() && c.op.is_none() {
            return Err(defaults::render("harness.err_identity", &[("file", &file), ("at", &at)]));
        }
        names_op(&at, &c.op, &c.field)?;
        if let Some(re) = &c.matches {
            regex_ok(file, &at, re)?;
        }
    }
    for re in &f.paths.workspace_root_regex {
        regex_ok(file, re, re)?;
    }
    for (src_name, s) in &f.sources {
        ident_ok(file, src_name, &s.table)?;
        for c in s.columns.values().chain(s.where_eq.keys()).chain(s.order_by.iter()) {
            ident_ok(file, src_name, c)?;
        }
    }
    let prefix = defaults::text("harness.logic_prefix");
    let derive_key = defaults::text("harness.record_derive_key");
    for path in f.logic.values().chain(f.record.get(derive_key)) {
        if !path.starts_with(prefix) || path.contains("..") {
            return Err(defaults::render("harness.err_logic", &[("file", &file), ("path", path), ("prefix", &prefix)]));
        }
    }
    Ok(())
}
