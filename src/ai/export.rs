//! Markdown export for the active AI transcript and conversation.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub fn render(workspace: &Path, model: &str, entries: &[String], conversation: &[Value]) -> String {
    let mut text = String::new();
    text.push_str("# i3-editor AI export\n\n");
    text.push_str(&format!("workspace: {}\n", workspace.display()));
    text.push_str(&format!("model: {model}\n"));
    text.push_str(&format!("exported: {}\n\n", unix_millis()));

    text.push_str("## Transcript\n\n");
    if entries.is_empty() {
        text.push_str("(empty)\n");
    } else {
        for line in entries {
            text.push_str(line);
            text.push('\n');
        }
    }

    text.push_str("\n## Conversation\n\n");
    if conversation.is_empty() {
        text.push_str("(empty)\n");
        return text;
    }
    for message in conversation {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("message");
        text.push_str(&format!("### {role}\n\n"));
        if let Some(content) = message.get("content").and_then(Value::as_str)
            && !content.is_empty()
        {
            text.push_str(content);
            text.push_str("\n\n");
        }
        if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
                let arguments = call
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or("{}");
                text.push_str(&format!("- tool call `{name}` ({id}): `{arguments}`\n"));
            }
            text.push('\n');
        }
        if let Some(id) = message.get("tool_call_id").and_then(Value::as_str) {
            text.push_str(&format!("- call id: `{id}`\n"));
        }
        if message.get("is_error").and_then(Value::as_bool) == Some(true) {
            text.push_str("- status: error\n");
        }
        if message.get("tool_call_id").is_some() {
            text.push('\n');
        }
    }
    text
}

pub fn write(
    workspace: &Path,
    model: &str,
    entries: &[String],
    conversation: &[Value],
) -> Result<PathBuf, String> {
    let dir = crate::config::config_dir()
        .ok_or_else(|| "config directory is unavailable".to_string())?
        .join("exports");
    write_to(&dir, workspace, model, entries, conversation)
}

pub(crate) fn write_to(
    dir: &Path,
    workspace: &Path,
    model: &str,
    entries: &[String],
    conversation: &[Value],
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("export dir: {error}"))?;
    let mut path = dir.join(format!("export-{}.md", unix_millis()));
    let mut suffix = 1u32;
    while path.exists() {
        path = dir.join(format!("export-{}-{suffix}.md", unix_millis()));
        suffix = suffix.saturating_add(1);
    }
    let text = render(workspace, model, entries, conversation);
    crate::editor::document::write_atomic(&path, text.as_bytes())
        .map_err(|error| format!("write export: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn markdown_contains_roles_tools_and_errors() {
        let conversation = vec![
            json!({"role": "user", "content": "fix it"}),
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "id": "1",
                "type": "function",
                "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}
            }]}),
            json!({"role": "tool", "tool_call_id": "1", "content": "failed", "is_error": true}),
        ];
        let text = render(
            Path::new("/work"),
            "mock-model",
            &["> fix it".to_string(), "[tool] read".to_string()],
            &conversation,
        );
        assert!(text.contains("workspace: /work"), "{text}");
        assert!(text.contains("### user"), "{text}");
        assert!(text.contains("tool call `read` (1)"), "{text}");
        assert!(text.contains("call id: `1`"), "{text}");
        assert!(text.contains("status: error"), "{text}");
        assert!(text.contains("> fix it"), "{text}");
    }

    #[test]
    fn writes_a_private_markdown_file() {
        let dir = std::env::temp_dir().join(format!("i3-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = write_to(
            &dir,
            Path::new("/work"),
            "model",
            &[],
            &[json!({"role": "user", "content": "hi"})],
        )
        .expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("### user"), "{text}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
