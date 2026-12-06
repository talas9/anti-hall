//! The semantic checks of one harness file (the serde types already refused unknown fields and values outside the closed
//! vocabularies). Every check is scoped to the one file: name = file name, a supported schema version, a CLI name, argv of
//! literals and WHOLE-element placeholders only, required (never optional) target slots on targeted ops, compiling regular
//! expressions, declared sources and derive ops, well-formed error rules, quote-free SQLite identifiers and derive scripts
//! under `logic/harness/`. Also: a plain CLI name that is no shell or interpreter, known locations that are absolute paths to
//! that name, scalar non-empty defaults and none (nor `allow_dash`) for the target slot, acyclic derives whose base is no
//! more destructive than the derived op, and identity / role lookups that name `read` ops only.
use super::render::scalar;
use super::safety::{Class, Table};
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
    let matchers = usize::from(r.exit.is_some()) + usize::from(r.exit_nonzero) + usize::from(r.stderr_re.is_some()) + usize::from(r.json_path.is_some());
    let mapped = r.kind.is_some() || (r.json_path.is_some() && !r.map.is_empty());
    // exactly one outcome: a kind (or map), or success
    if matchers != 1 || mapped == r.ok {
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
    if let Some(d) = &op.derive {
        let mut seen = vec![name];
        let mut at_op = d.op.as_str();
        loop {
            if seen.contains(&at_op) {
                return Err(defaults::render("harness.err_derive_cycle", &[("file", &file), ("op", &name), ("from", &at_op)]));
            }
            seen.push(at_op);
            match f.ops.get(at_op).and_then(|o| o.derive.as_ref()) {
                Some(next) => at_op = next.op.as_str(),
                None => break,
            }
        }
        let (base, derived) = (table.row(&d.op).map(|r| r.class_for(&f.harness.name)), table.row(name).map(|r| r.class_for(&f.harness.name)));
        if derived.is_some() && base.is_none_or(|b| Some(b) > derived) {
            return Err(defaults::render("harness.err_derive_class", &[("file", &file), ("op", &name), ("from", &d.op)]));
        }
    }
    if let Some(r) = &op.retire
        && (!f.ops.contains_key(&r.info_op) || table.row(&r.info_op).is_none_or(|row| row.class_for(&f.harness.name) != Class::Read))
    {
        return Err(defaults::render("harness.err_lookup_op", &[("file", &file), ("at", &name), ("op", &r.info_op)]));
    }
    for r in op.resolve.values() {
        if !f.ops.contains_key(&r.op) || table.row(&r.op).is_none_or(|row| row.class_for(&f.harness.name) != Class::Read) {
            return Err(defaults::render("harness.err_lookup_op", &[("file", &file), ("at", &name), ("op", &r.op)]));
        }
    }
    for (k, v) in &op.defaults {
        if scalar(v).is_none_or(|t| t.is_empty()) {
            return Err(defaults::render("harness.err_default_value", &[("file", &file), ("op", &name), ("name", k)]));
        }
    }
    if let Some((t, _)) = op.target.as_deref().and_then(placeholder) {
        if op.defaults.contains_key(t) {
            return Err(defaults::render("harness.err_target_default", &[("file", &file), ("op", &name), ("name", &t)]));
        }
        if op.allow_dash.iter().any(|a| a == t) {
            return Err(defaults::render("harness.err_target_dash", &[("file", &file), ("op", &name), ("name", &t)]));
        }
    }
    if op.unavailable || op.derive.is_some() {
        return Ok(());
    }
    if table.row(name).is_some_and(|r| r.wait) && op.wait.is_none() && op.timeout_ms.is_none() {
        return Err(defaults::render("harness.err_wait_missing", &[("file", &file), ("op", &name)]));
    }
    if let Some(w) = &op.wait
        && (w.unit_ms == 0 || !op.argv.iter().any(|e| placeholder(e).is_some_and(|(n, _)| n == w.arg)))
    {
        return Err(defaults::render("harness.err_wait_arg", &[("file", &file), ("op", &name), ("arg", &w.arg)]));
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
            if !op.argv.iter().any(|e| e == t) && !op.resolve.values().any(|r| r.args.values().any(|v| v == t)) {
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

/// Whether `name` is one of the configured shells / interpreters (never a harness CLI: it would run its arguments as code).
pub fn shell_bin(name: &str) -> bool {
    defaults::list("harness.shell_bins").iter().any(|s| s.eq_ignore_ascii_case(name))
}

fn bin_ok(file: &str, b: &super::schema::Bin) -> Result<(), String> {
    let name = b.name.trim();
    if name.is_empty() {
        return Err(defaults::render("harness.err_bin", &[("file", &file)]));
    }
    if name != b.name || name.contains('/') || name.contains('\\') {
        return Err(defaults::render("harness.err_bin_name", &[("file", &file), ("name", &b.name)]));
    }
    if shell_bin(name) {
        return Err(defaults::render("harness.err_bin_shell", &[("file", &file), ("name", &name)]));
    }
    let home = defaults::text("harness.home_prefix");
    for loc in &b.known_locations {
        let p = std::path::Path::new(loc);
        let absolute = p.is_absolute() || loc.starts_with(home);
        if !absolute || p.file_name().and_then(|n| n.to_str()) != Some(name) || loc.contains("..") {
            return Err(defaults::render("harness.err_bin_location", &[("file", &file), ("path", loc), ("name", &name)]));
        }
    }
    Ok(())
}

fn ident_ok(file: &str, source: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('"') || name.contains('\0') {
        return Err(defaults::render("harness.err_ident", &[("file", &file), ("source", &source), ("name", &name)]));
    }
    Ok(())
}

/// A guard entry is plain words (letters, digits, `-`, `_`, `.`, `:`, `=`) separated by single spaces: it is matched against argv words.
fn guard_words_ok(entry: &str) -> bool {
    !entry.is_empty() && entry.split(' ').all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '=')))
}

fn guards_ok(file: &str, g: &std::collections::BTreeMap<String, Vec<String>>) -> Result<(), String> {
    let keys = defaults::list("harness.guard_keys");
    let rules = defaults::list("harness.guard_rule_keys");
    let (cli, flag_keys) = (defaults::text("harness.guard_cli_key"), defaults::list("harness.guard_flag_keys"));
    for (k, entries) in g {
        if !keys.iter().any(|a| a == k) {
            return Err(defaults::render("harness.err_guards_key", &[("file", &file), ("key", k)]));
        }
        for e in entries {
            if !guard_words_ok(e) {
                return Err(defaults::render("harness.err_guards_entry", &[("file", &file), ("key", k), ("entry", e)]));
            }
            if flag_keys.iter().any(|f| f == k) && !e.starts_with('-') {
                return Err(defaults::render("harness.err_guards_flag", &[("file", &file), ("key", k), ("entry", e)]));
            }
            if k == cli && (e.contains(' ') || e.starts_with('-')) {
                return Err(defaults::render("harness.err_guards_entry", &[("file", &file), ("key", k), ("entry", e)]));
            }
        }
    }
    if rules.iter().any(|r| g.get(*r).is_some_and(|v| !v.is_empty())) && g.get(cli).is_none_or(|v| v.is_empty()) {
        return Err(defaults::render("harness.err_guards_cli", &[("file", &file)]));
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
    bin_ok(file, &f.harness.bin)?;
    guards_ok(file, &f.guards)?;
    for (op_name, op) in &f.ops {
        op_ok(file, op_name, op, f, table)?;
    }
    for (i, r) in f.errors.iter().enumerate() {
        rule_ok(file, &i.to_string(), r)?;
    }
    let names_op = |at: &str, op: &Option<String>, field: &Option<String>| -> Result<(), String> {
        match op {
            Some(o) if !f.ops.contains_key(o) => Err(defaults::render("harness.err_derive", &[("file", &file), ("at", &at), ("from", o)])),
            Some(o) if table.row(o).is_none_or(|r| r.class_for(&f.harness.name) != Class::Read) => {
                Err(defaults::render("harness.err_lookup_op", &[("file", &file), ("at", &at), ("op", o)]))
            }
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
        // the column keys too: each becomes the quoted `AS "<field>"` of the SELECT
        for c in s.columns.keys().chain(s.columns.values()).chain(s.where_eq.keys()).chain(s.order_by.iter()) {
            ident_ok(file, src_name, c)?;
        }
        // a length field names a mapped field (its column is what `length()` reads)
        if let Some(f) = s.length_of.iter().find(|f| !s.columns.contains_key(*f)) {
            return Err(defaults::render("harness.err_ident", &[("file", &file), ("source", src_name), ("name", f)]));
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
