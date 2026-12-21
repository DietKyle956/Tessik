//! Canonical JSON serialization and host-tool schema hashing (ADR 0004).

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::Value;

use crate::omp::sha256_hex;

struct Canonical<'a>(&'a Value);

impl Serialize for Canonical<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_unstable();
                let mut object = serializer.serialize_map(Some(map.len()))?;
                for key in keys {
                    object.serialize_entry(key, &Canonical(&map[key]))?;
                }
                object.end()
            }
            Value::Array(items) => {
                let mut sequence = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    sequence.serialize_element(&Canonical(item))?;
                }
                sequence.end()
            }
            Value::Null => serializer.serialize_unit(),
            Value::Bool(value) => serializer.serialize_bool(*value),
            Value::Number(number) => number.serialize(serializer),
            Value::String(value) => serializer.serialize_str(value),
        }
    }
}

/// Serialize `value` as compact JSON with object keys sorted recursively.
pub fn canonical_json(value: &Value) -> String {
    serde_json::to_string(&Canonical(value)).expect("canonical JSON serialization cannot fail")
}

/// Compute the canonical schema hash for a host tool definition.
///
/// The hash is lowercase hex SHA-256 over the canonical JSON of the
/// definition's `parameters` value. Callers must validate definitions first
/// (see `Session::open` and `Session::set_host_tools`); a missing `parameters`
/// field only hashes the empty JSON object `{}` and can never verify against
/// an accepted host tool surface.
pub fn canonical_schema_hash(definition: &Value) -> String {
    let empty = Value::Object(serde_json::Map::new());
    let parameters = definition.get("parameters").unwrap_or(&empty);
    sha256_hex(canonical_json(parameters).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Known-good vector hashed independently:
    /// `printf '%s' '{"properties":{"a":{"type":"string"},"b":{"type":"number"}},"required":["a"],"type":"object"}' | sha256sum`
    const KNOWN_SCHEMA_HASH: &str =
        "1cf75516b677eefe1ab699c96fb740529bd502126c613f674ad162c7ab0caa8d";
    /// Known-good SHA-256 of `{}`.
    const EMPTY_SCHEMA_HASH: &str =
        "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";

    #[test]
    fn canonical_json_sorts_keys_recursively_and_stays_compact() {
        let value = json!({
            "b": 1,
            "a": {
                "z": 2,
                "y": [3, {"d": 4, "c": 5}],
            },
        });
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"y":[3,{"c":5,"d":4}],"z":2},"b":1}"#
        );
    }

    #[test]
    fn canonical_schema_hash_matches_independent_vector_and_is_key_order_invariant() {
        let definition = json!({
            "name": "search",
            "description": "Search things",
            "parameters": {
                "type": "object",
                "required": ["a"],
                "properties": {
                    "a": {"type": "string"},
                    "b": {"type": "number"},
                },
            },
        });
        let reordered = json!({
            "parameters": {
                "properties": {
                    "b": {"type": "number"},
                    "a": {"type": "string"},
                },
                "type": "object",
                "required": ["a"],
            },
            "description": "Search things",
            "name": "search",
        });
        assert_eq!(canonical_schema_hash(&definition), KNOWN_SCHEMA_HASH);
        assert_eq!(canonical_schema_hash(&reordered), KNOWN_SCHEMA_HASH);
    }

    #[test]
    fn canonical_schema_hash_defaults_missing_parameters_to_empty_object() {
        let definition = json!({"name": "tool", "description": "No parameters"});
        assert_eq!(canonical_schema_hash(&definition), EMPTY_SCHEMA_HASH);
        let explicit = json!({"name": "tool", "parameters": {}});
        assert_eq!(canonical_schema_hash(&explicit), EMPTY_SCHEMA_HASH);
    }
}
