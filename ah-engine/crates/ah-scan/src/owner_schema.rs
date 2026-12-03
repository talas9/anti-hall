//! Portable validation of the owner's TOML setting values, shared with the capacity fallback.
use std::collections::BTreeMap;

pub(super) struct Schema {
    pub(super) value: toml::Value,
    pub(super) min: Option<i64>,
    pub(super) max: Option<i64>,
    pub(super) locked: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Integer,
    Boolean,
    String,
    List,
    Table,
    Other,
}

impl Kind {
    pub(super) fn message_key(self) -> &'static str {
        match self {
            Self::Integer => "msg.cfg_type_integer",
            Self::Boolean => "msg.cfg_type_boolean",
            Self::String => "msg.cfg_type_string",
            Self::List => "msg.cfg_type_list",
            Self::Table => "msg.cfg_type_table",
            Self::Other => "msg.cfg_type_other",
        }
    }
}

pub(super) enum Error {
    Unknown(String),
    Locked(String),
    Type { key: String, expected: Kind, found: Kind },
    Range { key: String, value: i64, min: i64, max: i64 },
    Unsupported(String),
    Schema(String),
}

fn kind(value: &toml::Value) -> Kind {
    match value {
        toml::Value::Integer(_) => Kind::Integer,
        toml::Value::Boolean(_) => Kind::Boolean,
        toml::Value::String(_) => Kind::String,
        toml::Value::Array(_) => Kind::List,
        toml::Value::Table(_) => Kind::Table,
        _ => Kind::Other,
    }
}

fn supported(key: &str, value: &toml::Value, retired: &[&str]) -> Result<(), Error> {
    if retired.contains(&key) {
        return Ok(());
    }
    match value {
        toml::Value::Datetime(_) => Err(Error::Unsupported(key.to_string())),
        toml::Value::Float(n) if !n.is_finite() => Err(Error::Unsupported(key.to_string())),
        toml::Value::Array(a) => a.iter().try_for_each(|v| supported(key, v, retired)),
        toml::Value::Table(t) => t.iter().try_for_each(|(name, v)| supported(&format!("{key}.{name}"), v, retired)),
        _ => Ok(()),
    }
}

pub(super) fn shape(key: &str, default: &toml::Value, value: &toml::Value, retired: &[&str]) -> Result<(), Error> {
    let bad = || Error::Type { key: key.to_string(), expected: kind(default), found: kind(value) };
    match (default, value) {
        (toml::Value::Table(d), toml::Value::Table(v)) => {
            for (name, value) in v {
                let path = format!("{key}.{name}");
                if retired.contains(&path.as_str()) {
                    continue;
                }
                let base = d.get(name).ok_or_else(|| Error::Unknown(path.clone()))?;
                shape(&path, base, value, retired)?;
            }
            Ok(())
        }
        (toml::Value::Array(d), toml::Value::Array(v)) => {
            for value in v {
                match d.first() {
                    Some(base) => shape(key, base, value, retired)?,
                    None if value.is_str() => {}
                    None => {
                        return Err(Error::Type { key: key.to_string(), expected: Kind::String, found: kind(value) });
                    }
                }
            }
            Ok(())
        }
        (toml::Value::Integer(_), toml::Value::Integer(_))
        | (toml::Value::Boolean(_), toml::Value::Boolean(_))
        | (toml::Value::String(_), toml::Value::String(_)) => Ok(()),
        _ => Err(bad()),
    }
}

/// The whole file is validated before any values become effective. `schema` supplies the shipped setting metadata.
pub(super) fn flatten(
    prefix: &str,
    table: &toml::Table,
    out: &mut BTreeMap<String, toml::Value>,
    schema: &mut impl FnMut(&str) -> Result<Option<Schema>, String>,
    retired: &[&str],
) -> Result<(), Error> {
    for (name, value) in table {
        let key = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
        if retired.contains(&key.as_str()) {
            continue;
        }
        if let Some(entry) = schema(&key).map_err(Error::Schema)? {
            if entry.locked {
                return Err(Error::Locked(key));
            }
            supported(&key, value, retired)?;
            shape(&key, &entry.value, value, retired)?;
            if let Some(value) = value.as_integer() {
                let min = entry.min.unwrap_or(i64::MIN);
                let max = entry.max.unwrap_or(i64::MAX);
                if value < min || value > max {
                    return Err(Error::Range { key, value, min, max });
                }
            }
            out.insert(key.clone(), without_retired(&key, value, retired));
        } else if let Some(nested) = value.as_table() {
            flatten(&key, nested, out, schema, retired)?;
        } else if !retired.contains(&key.as_str()) {
            return Err(Error::Unknown(key));
        }
    }
    Ok(())
}

/// Keep retired sub-paths out of the effective owner table after shape validation.
fn without_retired(key: &str, value: &toml::Value, retired: &[&str]) -> toml::Value {
    match value {
        toml::Value::Table(table) => toml::Value::Table(
            table
                .iter()
                .filter(|(name, _)| !retired.contains(&format!("{key}.{name}").as_str()))
                .map(|(name, value)| (name.clone(), without_retired(&format!("{key}.{name}"), value, retired)))
                .collect(),
        ),
        toml::Value::Array(values) => toml::Value::Array(values.iter().map(|value| without_retired(key, value, retired)).collect()),
        _ => value.clone(),
    }
}
