//! Pinned TODO list maintained by the native `todo` tool.

use serde_json::Value;

pub const MAX_ITEMS: usize = 100;
pub const MAX_TEXT_CHARS: usize = 200;
pub const MAX_PHASE_CHARS: usize = 60;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TodoItem {
    pub text: String,
    pub done: bool,
    /// Empty means the item is not grouped under a phase.
    pub phase: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TodoList {
    pub items: Vec<TodoItem>,
}

impl TodoList {
    /// Validate and replace-all payload from `native__todo`.
    pub fn parse(arguments: &Value) -> Result<Self, String> {
        let items = arguments
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| "items must be an array".to_string())?;
        if items.len() > MAX_ITEMS {
            return Err(format!("items is limited to {MAX_ITEMS}"));
        }
        let mut out = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let object = item
                .as_object()
                .ok_or_else(|| format!("items[{index}] must be an object"))?;
            let text = object
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| format!("items[{index}].text must be a non-empty string"))?;
            let phase = object
                .get("phase")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .chars()
                .take(MAX_PHASE_CHARS)
                .collect();
            out.push(TodoItem {
                text: text.chars().take(MAX_TEXT_CHARS).collect(),
                done: object.get("done").and_then(Value::as_bool).unwrap_or(false),
                phase,
            });
        }
        Ok(Self { items: out })
    }

    pub fn done(&self) -> usize {
        self.items.iter().filter(|item| item.done).count()
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_items_phases_and_done_flags() {
        let todo = TodoList::parse(&json!({
            "items": [
                {"text": "Inspect", "phase": "Inspect"},
                {"text": "Implement", "done": true, "phase": "Implement"},
                {"text": "Unphased"}
            ]
        }))
        .expect("valid");
        assert_eq!(todo.total(), 3);
        assert_eq!(todo.done(), 1);
        assert_eq!(todo.items[0].phase, "Inspect");
        assert!(!todo.items[0].done);
        assert!(todo.items[1].done);
        assert_eq!(todo.items[2].phase, "");
    }

    #[test]
    fn rejects_bad_payloads() {
        assert!(TodoList::parse(&json!({})).is_err());
        assert!(TodoList::parse(&json!({"items": "x"})).is_err());
        assert!(TodoList::parse(&json!({"items": [{}]})).is_err());
        assert!(TodoList::parse(&json!({"items": [{"text": "  "}]})).is_err());
        assert!(TodoList::parse(&json!({"items": [1]})).is_err());
    }

    #[test]
    fn caps_item_count_and_field_lengths() {
        let items: Vec<Value> = (0..=MAX_ITEMS)
            .map(|index| json!({"text": format!("item {index}")}))
            .collect();
        assert!(TodoList::parse(&json!({"items": items})).is_err());

        let long = "x".repeat(MAX_TEXT_CHARS + 50);
        let todo = TodoList::parse(&json!({
            "items": [{"text": long, "phase": "y".repeat(MAX_PHASE_CHARS + 10)}]
        }))
        .expect("valid");
        assert_eq!(todo.items[0].text.chars().count(), MAX_TEXT_CHARS);
        assert_eq!(todo.items[0].phase.chars().count(), MAX_PHASE_CHARS);
    }
}
