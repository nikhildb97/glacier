//! Built-in dataset schemas used by `rlhf data ingest --validate`.
//!
//! A schema declares the *required* fields one JSONL row must have. Unknown
//! schema names are allowed (validate returns `Outcome::Unknown`) — that keeps
//! existing ingests of arbitrary JSONL working. To opt into strict checking,
//! pass `--validate strict` and the ingest will reject rows that don't conform.

use serde::Serialize;

/// One row from the registered JSONL must contain these keys at the top level.
/// Nested-array shapes (e.g. `candidates`) get a follow-up rule.
#[derive(Debug, Clone, Serialize)]
pub struct Schema {
    pub name: &'static str,
    pub version: &'static str,
    pub required: &'static [&'static str],
    /// For schemas where one field is itself an array of objects (candidates,
    /// messages), describes the shape each element must have.
    pub array_field: Option<ArrayField>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArrayField {
    pub field: &'static str,
    pub min_len: usize,
    pub element_required: &'static [&'static str],
}

pub const SCHEMAS: &[Schema] = &[
    Schema {
        name: "prompt",
        version: "1.0",
        required: &["prompt"],
        array_field: None,
    },
    Schema {
        name: "prompt-response",
        version: "1.0",
        required: &["prompt"],
        array_field: None,
    },
    Schema {
        name: "candidates",
        version: "1.0",
        required: &["prompt_id", "prompt", "candidates"],
        array_field: Some(ArrayField {
            field: "candidates",
            min_len: 2,
            element_required: &["id", "text"],
        }),
    },
    Schema {
        name: "pairwise",
        version: "1.0",
        required: &["prompt", "chosen", "rejected"],
        array_field: None,
    },
    Schema {
        name: "sft",
        version: "1.0",
        required: &["messages"],
        array_field: Some(ArrayField {
            field: "messages",
            min_len: 2,
            element_required: &["role", "content"],
        }),
    },
    Schema {
        name: "eval",
        version: "1.0",
        required: &["prompt"],
        array_field: None,
    },
    Schema {
        name: "outputs",
        version: "1.0",
        required: &["prompt_id", "model_id", "output"],
        array_field: None,
    },
];

pub fn lookup(name: &str) -> Option<&'static Schema> {
    SCHEMAS.iter().find(|s| s.name == name)
}

/// Outcome of validating a row.
#[derive(Debug)]
pub enum Outcome {
    Ok,
    Unknown,
    Invalid(String),
}

pub fn validate_row(schema_name: &str, row: &serde_json::Value) -> Outcome {
    let Some(schema) = lookup(schema_name) else {
        return Outcome::Unknown;
    };
    let Some(map) = row.as_object() else {
        return Outcome::Invalid(format!("row is not a JSON object"));
    };
    for key in schema.required {
        if !map.contains_key(*key) {
            return Outcome::Invalid(format!(
                "missing required field '{key}' for schema '{}'",
                schema.name
            ));
        }
        // Disallow null/empty for required fields — most callers expect non-empty.
        match map.get(*key) {
            Some(serde_json::Value::Null) => {
                return Outcome::Invalid(format!("field '{key}' is null"))
            }
            Some(serde_json::Value::String(s)) if s.is_empty() => {
                return Outcome::Invalid(format!("field '{key}' is empty string"))
            }
            _ => {}
        }
    }
    if let Some(arr) = &schema.array_field {
        let Some(items) = map.get(arr.field).and_then(|v| v.as_array()) else {
            return Outcome::Invalid(format!("field '{}' is not an array", arr.field));
        };
        if items.len() < arr.min_len {
            return Outcome::Invalid(format!(
                "field '{}' has {} items, need at least {}",
                arr.field,
                items.len(),
                arr.min_len
            ));
        }
        for (i, item) in items.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return Outcome::Invalid(format!("{}[{}] is not a JSON object", arr.field, i));
            };
            for key in arr.element_required {
                if !obj.contains_key(*key) {
                    return Outcome::Invalid(format!(
                        "{}[{}] missing required '{}'",
                        arr.field, i, key
                    ));
                }
            }
        }
    }
    Outcome::Ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sft_requires_messages_with_role_and_content() {
        let row = json!({"messages": [{"role": "user", "content": "hi"}, {"role": "assistant", "content": "hello"}]});
        assert!(matches!(validate_row("sft", &row), Outcome::Ok));
        let bad = json!({"messages": [{"role": "user"}]});
        assert!(matches!(validate_row("sft", &bad), Outcome::Invalid(_)));
    }

    #[test]
    fn pairwise_requires_three_strings() {
        let ok = json!({"prompt": "a", "chosen": "b", "rejected": "c"});
        assert!(matches!(validate_row("pairwise", &ok), Outcome::Ok));
        let missing = json!({"prompt": "a", "chosen": "b"});
        assert!(matches!(
            validate_row("pairwise", &missing),
            Outcome::Invalid(_)
        ));
        let empty = json!({"prompt": "", "chosen": "b", "rejected": "c"});
        assert!(matches!(
            validate_row("pairwise", &empty),
            Outcome::Invalid(_)
        ));
    }

    #[test]
    fn unknown_schema_is_not_an_error() {
        let row = json!({"anything": 1});
        assert!(matches!(
            validate_row("custom-thing", &row),
            Outcome::Unknown
        ));
    }

    #[test]
    fn candidates_requires_at_least_two() {
        let row =
            json!({"prompt_id": "p", "prompt": "p", "candidates": [{"id": "a", "text": "x"}]});
        assert!(matches!(
            validate_row("candidates", &row),
            Outcome::Invalid(_)
        ));
    }
}
