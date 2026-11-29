//! Small JSON-Schema subset used to reject malformed tool arguments before a
//! call reaches a native or MCP executor. Unsupported keywords are ignored;
//! this is a contract check, not a full validator.

use serde_json::Value;

pub fn validate(schema: &Value, arguments: &Value) -> Result<(), String> {
    match schema {
        Value::Bool(true) | Value::Null => Ok(()),
        Value::Bool(false) => Err("arguments are not accepted".to_string()),
        Value::Object(_) => check(arguments, schema, "arguments", 0),
        _ => Ok(()),
    }
}

fn check(value: &Value, schema: &Value, path: &str, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err(format!("{path} schema is too deep"));
    }
    match schema {
        Value::Bool(true) | Value::Null => return Ok(()),
        Value::Bool(false) => return Err(format!("{path} is not accepted")),
        Value::Object(_) => {}
        _ => return Ok(()),
    }
    if let Some(expected) = schema.get("const")
        && value != expected
    {
        return Err(format!("{path} is not the allowed value"));
    }
    if let Some(options) = schema.get("oneOf").and_then(Value::as_array) {
        let matched = options
            .iter()
            .filter(|schema| check(value, schema, path, depth + 1).is_ok())
            .count();
        if matched != 1 {
            return Err(format!("{path} must match exactly one schema"));
        }
    }
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array)
        && !options
            .iter()
            .any(|schema| check(value, schema, path, depth + 1).is_ok())
    {
        return Err(format!("{path} must match at least one schema"));
    }
    if let Some(options) = schema.get("allOf").and_then(Value::as_array) {
        for schema in options {
            check(value, schema, path, depth + 1)?;
        }
    }
    if let Some(schema) = schema.get("not")
        && check(value, schema, path, depth + 1).is_ok()
    {
        return Err(format!("{path} must not match the disallowed schema"));
    }
    if let Some(enum_values) = schema.get("enum").and_then(Value::as_array)
        && !enum_values.contains(value)
    {
        return Err(format!("{path} is not one of the allowed values"));
    }
    if let Some(expected) = schema.get("type") {
        let allowed: Vec<&str> = match expected {
            Value::String(expected) => vec![expected.as_str()],
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !allowed.is_empty() && !allowed.iter().any(|name| type_matches(name, value)) {
            return Err(format!("{path} must be {}", allowed.join(" or ")));
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64)
            && text.chars().count() < minimum as usize
        {
            return Err(format!("{path} must be at least {minimum} characters"));
        }
        if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64)
            && text.chars().count() > maximum as usize
        {
            return Err(format!("{path} must be at most {maximum} characters"));
        }
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
            let regex = regex::Regex::new(pattern)
                .map_err(|error| format!("{path}.pattern is invalid: {error}"))?;
            if !regex.is_match(text) {
                return Err(format!("{path} does not match pattern {pattern}"));
            }
        }
    }
    if let Some(number) = value.as_f64() {
        if let Some(minimum) = schema.get("minimum").and_then(Value::as_f64)
            && number < minimum
        {
            return Err(format!("{path} must be at least {minimum}"));
        }
        if let Some(maximum) = schema.get("maximum").and_then(Value::as_f64)
            && number > maximum
        {
            return Err(format!("{path} must be at most {maximum}"));
        }
    }
    if let Some(array) = value.as_array() {
        if let Some(minimum) = schema.get("minItems").and_then(Value::as_u64)
            && array.len() < minimum as usize
        {
            return Err(format!("{path} must have at least {minimum} items"));
        }
        if let Some(maximum) = schema.get("maxItems").and_then(Value::as_u64)
            && array.len() > maximum as usize
        {
            return Err(format!("{path} must have at most {maximum} items"));
        }
        if schema.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
            for (index, item) in array.iter().enumerate() {
                if array[..index].contains(item) {
                    return Err(format!("{path} must not contain duplicate items"));
                }
            }
        }
        if let Some(items) = schema.get("items") {
            for (index, item) in array.iter().enumerate() {
                check(item, items, &format!("{path}[{index}]"), depth + 1)?;
            }
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(minimum) = schema.get("minProperties").and_then(Value::as_u64)
            && object.len() < minimum as usize
        {
            return Err(format!("{path} must have at least {minimum} properties"));
        }
        if let Some(maximum) = schema.get("maxProperties").and_then(Value::as_u64)
            && object.len() > maximum as usize
        {
            return Err(format!("{path} must have at most {maximum} properties"));
        }
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    return Err(format!("{path}.{name} is required"));
                }
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        if let Some(properties) = properties {
            for (name, property) in properties {
                if let Some(value) = object.get(name) {
                    check(value, property, &format!("{path}.{name}"), depth + 1)?;
                }
            }
        }
        match schema.get("additionalProperties") {
            Some(Value::Bool(false)) => {
                for name in object.keys() {
                    if !properties.is_some_and(|properties| properties.contains_key(name)) {
                        return Err(format!("{path}.{name} is not allowed"));
                    }
                }
            }
            Some(Value::Bool(true)) | None => {}
            Some(additional) => {
                for (name, value) in object {
                    if !properties.is_some_and(|properties| properties.contains_key(name)) {
                        check(value, additional, &format!("{path}.{name}"), depth + 1)?;
                    }
                }
            }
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
    fn composition_keywords_require_the_declared_shape() {
        let schema = json!({
            "oneOf": [
                {"type": "string", "minLength": 2},
                {"type": "integer", "minimum": 10}
            ]
        });
        assert!(validate(&schema, &json!("ab")).is_ok());
        assert!(validate(&schema, &json!(11)).is_ok());
        assert!(validate(&schema, &json!("a")).is_err());
        assert!(validate(&schema, &json!(3)).is_err());
        assert!(validate(&schema, &json!(true)).is_err());

        let any = json!({"anyOf": [{"type": "string"}, {"type": "null"}]});
        assert!(validate(&any, &json!(null)).is_ok());
        assert!(validate(&any, &json!(1)).is_err());

        let all = json!({
            "allOf": [
                {"type": "string", "minLength": 3},
                {"pattern": "^[a-z]+$"}
            ],
            "not": {"const": "bad"}
        });
        assert!(validate(&all, &json!("good")).is_ok());
        assert!(validate(&all, &json!("no")).is_err());
        assert!(validate(&all, &json!("bad")).is_err());
        assert!(validate(&all, &json!("GOOD")).is_err());
    }

    #[test]
    fn string_number_array_and_object_bounds_are_checked() {
        let schema = json!({
            "type": "object",
            "minProperties": 1,
            "maxProperties": 3,
            "additionalProperties": false,
            "properties": {
                "code": {"type": "string", "pattern": "^[a-z]+$", "maxLength": 4},
                "count": {"type": ["integer", "null"], "minimum": 2, "maximum": 8},
                "tags": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 2,
                    "uniqueItems": true,
                    "items": {"type": "string"}
                }
            }
        });
        assert!(
            validate(
                &schema,
                &json!({"code": "main", "count": 4, "tags": ["a", "b"]})
            )
            .is_ok()
        );
        assert!(validate(&schema, &json!({"count": 9})).is_err());
        assert!(validate(&schema, &json!({"count": 1})).is_err());
        assert!(validate(&schema, &json!({"code": "Main"})).is_err());
        assert!(validate(&schema, &json!({"code": "main", "extra": 1})).is_err());
        assert!(validate(&schema, &json!({"tags": ["a", "a"]})).is_err());
        assert!(validate(&schema, &json!({"tags": []})).is_err());
        assert!(validate(&schema, &json!({})).is_err());
        assert!(validate(&schema, &json!({"code": "main", "count": null})).is_ok());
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
