//! Portable validation of the owner's setting values: used by the settings loader and by the retention mode check.
use std::collections::BTreeMap;

/// What a shipped setting accepts.
pub struct Schema {
    /// The shipped value, which gives the shape.
    pub value: toml::Value,
    /// Least integer accepted.
    pub min: Option<i64>,
    /// Largest integer accepted.
    pub max: Option<i64>,
    /// True when owner files may not change it.
    pub locked: bool,
}

/// The type of a TOML value, as the messages name it.
#[derive(Clone, Copy)]
#[allow(missing_docs)]
pub enum Kind {
    Integer,
    Boolean,
    String,
    List,
    Table,
    Other,
}

impl Kind {
    /// The defaults key of the type's name.
    pub fn message_key(self) -> &'static str {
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

/// Why an owner setting was not accepted.
#[allow(missing_docs)]
pub enum Error {
    Unknown(String, Kind),
    UnknownField(String),
    Locked(String),
    Type { key: String, expected: Kind, found: Kind },
    Range { key: String, value: i64, min: i64, max: i64 },
    Unsupported(String),
    Schema(String),
}

impl Error {
    /// The setting at fault (empty for a schema that could not be looked up).
    pub fn key(&self) -> &str {
        match self {
            Self::Unknown(key, _) | Self::UnknownField(key) | Self::Locked(key) | Self::Unsupported(key) => key,
            Self::Type { key, .. } | Self::Range { key, .. } => key,
            Self::Schema(_) => "",
        }
    }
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

fn supported(key: &str, value: &toml::Value) -> Result<(), Error> {
    match value {
        toml::Value::Datetime(_) => Err(Error::Unsupported(key.to_string())),
        toml::Value::Float(n) if !n.is_finite() => Err(Error::Unsupported(key.to_string())),
        toml::Value::Array(a) => a.iter().try_for_each(|v| supported(key, v)),
        toml::Value::Table(t) => t.iter().try_for_each(|(name, v)| supported(&format!("{key}.{name}"), v)),
        _ => Ok(()),
    }
}

/// Check that `value` has the shape of `default`: the same type, and in a table only fields the default has.
pub fn shape(key: &str, default: &toml::Value, value: &toml::Value) -> Result<(), Error> {
    let bad = || Error::Type { key: key.to_string(), expected: kind(default), found: kind(value) };
    match (default, value) {
        (toml::Value::Table(d), toml::Value::Table(v)) => {
            for (name, value) in v {
                let path = format!("{key}.{name}");
                let base = d.get(name).ok_or_else(|| Error::UnknownField(path.clone()))?;
                shape(&path, base, value)?;
            }
            Ok(())
        }
        (toml::Value::Array(d), toml::Value::Array(v)) => {
            for value in v {
                match d.first() {
                    Some(base) => shape(key, base, value)?,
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

/// Validate a whole shipped setting. A partial table is still one setting.
pub fn check(key: &str, entry: &Schema, value: &toml::Value) -> Result<(), Error> {
    if entry.locked {
        return Err(Error::Locked(key.into()));
    }
    supported(key, value)?;
    shape(key, &entry.value, value)?;
    if let Some(value) = value.as_integer() {
        let min = entry.min.unwrap_or(i64::MIN);
        let max = entry.max.unwrap_or(i64::MAX);
        if value < min || value > max {
            return Err(Error::Range { key: key.into(), value, min, max });
        }
    }
    Ok(())
}

/// Validate independent settings before insertion. The caller decides whether
/// rejected settings invalidate an edit. Schema lookup failures are fatal.
pub fn flatten(
    prefix: &str,
    table: &toml::Table,
    out: &mut BTreeMap<String, toml::Value>,
    schema: &mut impl FnMut(&str) -> Result<Option<Schema>, String>,
    retired: &[&str],
    rejected: &mut Vec<Error>,
) -> Result<(), Error> {
    for (name, value) in table {
        let key = if prefix.is_empty() { name.clone() } else { format!("{prefix}.{name}") };
        if let Some(entry) = schema(&key).map_err(Error::Schema)? {
            match check(&key, &entry, value) {
                Ok(()) => {
                    out.insert(key, value.clone());
                }
                Err(error) => rejected.push(error),
            }
        } else if retired.contains(&key.as_str()) {
            continue;
        } else if let Some(nested) = value.as_table() {
            flatten(&key, nested, out, schema, retired, rejected)?;
        } else {
            rejected.push(Error::Unknown(key, kind(value)));
        }
    }
    Ok(())
}
