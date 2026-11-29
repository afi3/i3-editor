//! Small JSON-Schema subset used to reject malformed tool arguments before a
//! call reaches a native or MCP executor. Unsupported keywords are ignored;
//! this is a contract check, not a full validator.

use serde_json::Value;

pub fn validate(schema: &Value, arguments: &Value) -> Result<(), String> {
    match schema {
        Value::Bool(true) | Value::Null => Ok(()),
        Value::Bool(false) => Err("arguments are not accepted".to_string()),
        Value::Object(_) => check(arguments, schema, "arguments"),
        _ => Ok(()),
    }
}

fn check(value: &Value, schema: &Value, path: &str) -> Result<(), String> {
    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array)
        && !enum_values.contains(value)
    {
        return Err(format!("{path} is not one of the allowed values"));
    }
    if let Some(expected) = schema.get("type").and_then(Value::as_str)
        && !type_matches(expected, value)
    {
        return Err(format!("{path} must be {expected}"));
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err(format!("{path}.{name} is required"));
                }
            }
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (name, property) in properties {
                if let Some(value) = object.get(name) {
                    check(value, property, &format!("{path}.{name}"))?;
                }
            }
        }
    }
    if let Some(items) = schema.get("items")
        && let Some(array) = value.as_array()
    {
        for (index, item) in array.iter().enumerate() {
            check(item, items, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        // Unknown or composite types are left to the executor.
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn required_and_nested_types_are_checked() {
        let schema = json!({
            "type": "object",
            "required": ["path", "edits"],
            "properties": {
                "path": {"type": "string"},
                "edits": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["line", "hash"],
                        "properties": {
                            "line": {"type": "integer"},
                            "hash": {"type": "string"}
                        }
                    }
                }
            }
        });
        assert!(validate(&schema, &json!({"path": "a.rs", "edits": []})).is_ok());
        let missing = validate(&schema, &json!({"path": "a.rs"})).expect_err("missing edits");
        assert!(missing.contains("edits"), "{missing}");
        let bad_type = validate(
            &schema,
            &json!({"path": 1, "edits": [{"line": 1, "hash": "x"}]}),
        )
        .expect_err("path type");
        assert!(bad_type.contains("path must be string"), "{bad_type}");
        let bad_item = validate(
            &schema,
            &json!({"path": "a.rs", "edits": [{"line": "x", "hash": "y"}]}),
        )
        .expect_err("line type");
        assert!(bad_item.contains("edits[0].line"), "{bad_item}");
    }

    #[test]
    fn enums_and_unknown_types_are_handled() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "enum": ["a", "b"]},
                "anything": {"type": "mystery"}
            }
        });
        assert!(validate(&schema, &json!({"name": "a", "anything": 1})).is_ok());
        let bad = validate(&schema, &json!({"name": "c"})).expect_err("enum");
        assert!(bad.contains("allowed"), "{bad}");
        assert!(validate(&json!(true), &json!({"x": 1})).is_ok());
        assert!(validate(&json!(false), &json!({})).is_err());
    }
}
