//! Opt-in wire form where `id`, `*Id`, and `*Ids` values index a shared `ids` table.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use serde_json::{Map, Value};

/// Where a snapshot's records live: at the top level, under one key, or nowhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordContainer {
    /// The value has no records.
    None,
    /// Records sit at the top level.
    TopLevel,
    /// Records sit under this key.
    Key(String),
}

/// Raised when an index does not resolve inside the `ids` table.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdTableError {
    /// The index is fractional, negative, or out of range.
    #[error("id table index {0} does not resolve")]
    UnresolvedIndex(String),
}

/// Encodes `encoded` into the wire form, interning record ids into an `ids` table.
pub fn encode_id_table(encoded: Value, container: &RecordContainer) -> Value {
    let Some(map) = encoded.as_object() else {
        return encoded;
    };
    if map.get("idTable") != Some(&Value::Bool(true)) {
        return encoded;
    }
    let mut rest = map.clone();
    rest.shift_remove("idTable");
    match container {
        RecordContainer::None => Value::Object(rest),
        RecordContainer::TopLevel => {
            let mut ids = Vec::new();
            let mut index = HashMap::new();
            let mut out = intern_record_ids(&rest, &mut ids, &mut index);
            out.insert("ids".to_string(), Value::Array(ids));
            Value::Object(out)
        }
        RecordContainer::Key(key) => {
            let target = rest.get(key).and_then(Value::as_object).cloned();
            match target {
                Some(target) => {
                    let mut ids = Vec::new();
                    let mut index = HashMap::new();
                    let interned = intern_record_ids(&target, &mut ids, &mut index);
                    let mut out = rest;
                    out.insert(key.clone(), Value::Object(interned));
                    out.insert("ids".to_string(), Value::Array(ids));
                    Value::Object(out)
                }
                None => Value::Object(rest),
            }
        }
    }
}

/// Decodes a wire form, expanding `ids` table indexes back into record values.
pub fn decode_id_table(raw: Value, container: &RecordContainer) -> Result<Value, IdTableError> {
    let Some(map) = raw.as_object() else {
        return Ok(raw);
    };
    let Some(ids) = map.get("ids").and_then(Value::as_array) else {
        return Ok(raw);
    };
    let mut out = map.clone();
    out.shift_remove("ids");
    let ids = ids.clone();
    match container {
        RecordContainer::None => {}
        RecordContainer::TopLevel => expand_record_ids(&mut out, &ids)?,
        RecordContainer::Key(key) => {
            if let Some(target) = out.get_mut(key).and_then(Value::as_object_mut) {
                expand_record_ids(target, &ids)?;
            }
        }
    }
    Ok(Value::Object(out))
}

/// A string or number id, where `"42"` and `42` are different entries.
#[derive(Clone)]
enum InternKey {
    Str(String),
    Num(f64),
}

impl PartialEq for InternKey {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Str(left), Self::Str(right)) => left == right,
            (Self::Num(left), Self::Num(right)) => left == right,
            _ => false,
        }
    }
}

impl Eq for InternKey {}

impl Hash for InternKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Str(value) => {
                state.write_u8(0);
                value.hash(state);
            }
            Self::Num(value) => {
                state.write_u8(1);
                // Normalize -0.0 so it hashes identically to 0.0, matching `PartialEq`.
                if *value == 0.0 {
                    0f64.to_bits()
                } else {
                    value.to_bits()
                }
                .hash(state);
            }
        }
    }
}

fn intern_key(value: &Value) -> Option<InternKey> {
    match value {
        Value::String(value) => Some(InternKey::Str(value.clone())),
        // Normalize -0.0 to 0.0 so both compare and hash identically.
        Value::Number(value) => Some(InternKey::Num({
            let n = value.as_f64()?;
            if n == 0.0 { 0.0 } else { n }
        })),
        _ => None,
    }
}

fn ref_id(value: &Value, ids: &mut Vec<Value>, index: &mut HashMap<InternKey, usize>) -> Value {
    let Some(key) = intern_key(value) else {
        return value.clone();
    };
    let position = if let Some(position) = index.get(&key) {
        *position
    } else {
        let position = ids.len();
        ids.push(value.clone());
        index.insert(key, position);
        position
    };
    Value::from(position)
}

fn is_id_key(key: &str) -> bool {
    key == "id" || key.ends_with("Id")
}

fn is_id_list_key(key: &str) -> bool {
    key.ends_with("Ids")
}

fn is_object(value: &Value) -> bool {
    value.is_object()
}

fn intern_record(
    record: &Map<String, Value>,
    ids: &mut Vec<Value>,
    index: &mut HashMap<InternKey, usize>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in record {
        let next = if is_id_key(key) {
            ref_id(value, ids, index)
        } else if is_id_list_key(key) {
            match value.as_array() {
                Some(entries) => Value::Array(
                    entries
                        .iter()
                        .map(|entry| ref_id(entry, ids, index))
                        .collect(),
                ),
                None => value.clone(),
            }
        } else if key == "item" {
            match value.as_object() {
                Some(item) => Value::Object(intern_record(item, ids, index)),
                None => value.clone(),
            }
        } else {
            value.clone()
        };
        out.insert(key.clone(), next);
    }
    out
}

fn intern_record_ids(
    container: &Map<String, Value>,
    ids: &mut Vec<Value>,
    index: &mut HashMap<InternKey, usize>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in container {
        let next = if value.is_array() {
            match value.as_array() {
                Some(entries) => Value::Array(
                    entries
                        .iter()
                        .map(|entry| match entry.as_object() {
                            Some(record) => Value::Object(intern_record(record, ids, index)),
                            None => entry.clone(),
                        })
                        .collect(),
                ),
                None => value.clone(),
            }
        } else if is_object(value) {
            match value.as_object() {
                Some(record) => Value::Object(intern_record(record, ids, index)),
                None => value.clone(),
            }
        } else {
            value.clone()
        };
        out.insert(key.clone(), next);
    }
    out
}

// reason: the index is checked integral and non-negative before the cast below
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn as_index(value: &Value) -> Option<usize> {
    let number = value.as_f64()?;
    if number.is_finite() && number >= 0.0 && number.fract() == 0.0 {
        Some(number as usize)
    } else {
        None
    }
}

fn resolve_index(value: &Value, ids: &[Value]) -> Result<Value, IdTableError> {
    match as_index(value).and_then(|index| ids.get(index).cloned()) {
        Some(resolved) => Ok(resolved),
        None => Err(IdTableError::UnresolvedIndex(value.to_string())),
    }
}

fn expand_record(record: &mut Map<String, Value>, ids: &[Value]) -> Result<(), IdTableError> {
    for key in record.keys().cloned().collect::<Vec<String>>() {
        let Some(value) = record.get(&key).cloned() else {
            continue;
        };
        if value.is_number() {
            if is_id_key(&key) {
                record.insert(key, resolve_index(&value, ids)?);
            }
        } else if value.is_array() && is_id_list_key(&key) {
            if let Some(entries) = value.as_array() {
                let mut expanded = Vec::with_capacity(entries.len());
                for entry in entries {
                    if entry.is_number() {
                        expanded.push(resolve_index(entry, ids)?);
                    } else {
                        expanded.push(entry.clone());
                    }
                }
                record.insert(key, Value::Array(expanded));
            }
        } else if key == "item"
            && is_object(&value)
            && let Some(item) = record.get_mut(&key).and_then(Value::as_object_mut)
        {
            expand_record(item, ids)?;
        }
    }
    Ok(())
}

fn expand_record_ids(
    container: &mut Map<String, Value>,
    ids: &[Value],
) -> Result<(), IdTableError> {
    for key in container.keys().cloned().collect::<Vec<String>>() {
        if container.get(&key).is_some_and(Value::is_array) {
            if let Some(entries) = container.get_mut(&key).and_then(Value::as_array_mut) {
                for entry in entries {
                    if let Some(record) = entry.as_object_mut() {
                        expand_record(record, ids)?;
                    }
                }
            }
        } else if container.get(&key).is_some_and(is_object)
            && let Some(record) = container.get_mut(&key).and_then(Value::as_object_mut)
        {
            expand_record(record, ids)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn negative_zero_interns_with_zero() {
        let encoded = json!({"idTable": true, "items": [{"aId": -0.0, "bId": 0.0}]});
        let out = encode_id_table(encoded, &RecordContainer::TopLevel);
        let ids = out.get("ids").and_then(Value::as_array).expect("ids");
        assert_eq!(ids.len(), 1, "-0.0 and 0.0 must intern to one entry");
    }
}
