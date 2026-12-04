//! Subagent used by the `native/task` tool.
//!
//! The subagent has its own conversation, its own tool list, and its own
//! round/token budget. It never touches the editor UI; the parent receives one
//! text result when it finishes. The default tool list is read-only; the parent
//! may explicitly approve `allow_write` for file creation and edits.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::config::AiConfig;

const MAX_ROUNDS: usize = 32;

const SUBAGENT_PROMPT: &str = "\
You are a read-only research subagent. Inspect the workspace with the provided
read-only tools and return a concise report for the parent agent. Do not edit
files, run commands, or claim that a tool ran unless its result is present.
Prefer reading exact paths and searching with focused regexes.";

const WRITE_SUBAGENT_PROMPT: &str = "\
You are a coding subagent with write access. Inspect first, keep changes scoped
to the parent's request, and use native__write_file or native__edit_file only
when the task requires it. Return a concise report of the files changed and
anything the parent must verify. Never claim a tool ran without its result.";

pub struct SubagentTask {
    receiver: Receiver<SubagentEvent>,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

#[derive(Debug)]
pub enum SubagentEvent {
    Round { round: usize, rounds: usize },
    Tool { round: usize, name: String },
    Done(SubagentResult),
}

#[derive(Debug)]
pub struct SubagentResult {
    pub success: bool,
    pub output: String,
}

impl SubagentTask {
    pub fn spawn(
        root: PathBuf,
        config: AiConfig,
        context: String,
        prompt: String,
        git_binary: String,
        allow_write: bool,
    ) -> Self {
        let (sender, receiver) = mpsc::channel::<SubagentEvent>();
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let fallback = sender.clone();
        if let Err(error) = thread::Builder::new()
            .name("i3-ai-subagent".to_string())
            .spawn(move || {
                let progress = sender.clone();
                let result = run(
                    &root,
                    &config,
                    &context,
                    &prompt,
                    &flag,
                    &git_binary,
                    allow_write,
                    &progress,
                );
                let done = match result {
                    Ok(output) => SubagentResult {
                        success: true,
                        output,
                    },
                    Err(error) => SubagentResult {
                        success: false,
                        output: error,
                    },
                };
                let _ = sender.send(SubagentEvent::Done(done));
            })
        {
            let _ = fallback.send(SubagentEvent::Done(SubagentResult {
                success: false,
                output: format!("subagent worker could not start: {error}"),
            }));
        }
        Self {
            receiver,
            cancel,
            finished,
        }
    }

    pub fn try_recv(&self) -> Option<SubagentEvent> {
        if self.finished.load(Ordering::Relaxed) {
            return None;
        }
        match self.receiver.try_recv() {
            Ok(event) => {
                if matches!(event, SubagentEvent::Done(_)) {
                    self.finished.store(true, Ordering::Relaxed);
                }
                Some(event)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.finished.store(true, Ordering::Relaxed);
                Some(SubagentEvent::Done(SubagentResult {
                    success: false,
                    output: "subagent worker stopped".to_string(),
                }))
            }
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for SubagentTask {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    root: &Path,
    config: &AiConfig,
    context: &str,
    prompt: &str,
    cancel: &AtomicBool,
    git_binary: &str,
    allow_write: bool,
    progress: &mpsc::Sender<SubagentEvent>,
) -> Result<String, String> {
    let tools = tool_definitions(allow_write);
    let mut system = if allow_write {
        WRITE_SUBAGENT_PROMPT.to_string()
    } else {
        SUBAGENT_PROMPT.to_string()
    };
    if !context.trim().is_empty() {
        system.push_str("\n\n");
        system.push_str(context);
    }
    let mut messages = vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": prompt}),
    ];
    let rounds = config.subagent_max_rounds.clamp(1, MAX_ROUNDS);
    let max_tokens = config.subagent_max_tokens;
    let mut tokens = 0u64;
    let mut last_text = String::new();

    for round in 1..=rounds {
        if cancel.load(Ordering::Relaxed) {
            return Err("subagent cancelled".to_string());
        }
        let _ = progress.send(SubagentEvent::Round { round, rounds });
        let task = crate::ai::spawn_chat(config.clone(), messages.clone(), tools.clone());
        let reply = loop {
            if cancel.load(Ordering::Relaxed) {
                task.cancel();
                return Err("subagent cancelled".to_string());
            }
            if let Some(result) = crate::ai::poll_task(&task) {
                break result?;
            }
            thread::sleep(Duration::from_millis(20));
        };
        tokens = tokens
            .saturating_add(reply.prompt_tokens.unwrap_or(0))
            .saturating_add(reply.completion_tokens.unwrap_or(0));
        if let Some(content) = reply.content.as_deref().filter(|text| !text.is_empty()) {
            last_text = content.to_string();
        }
        messages.push(reply.message.clone());
        if reply.tool_calls.is_empty() {
            return Ok(finish_text(&last_text, "subagent finished"));
        }
        if max_tokens > 0 && tokens >= max_tokens as u64 {
            return Ok(format!(
                "{}\n\n[subagent token budget reached: {tokens}/{max_tokens}]",
                finish_text(&last_text, "subagent stopped")
            ));
        }
        for call in reply.tool_calls {
            let _ = progress.send(SubagentEvent::Tool {
                round,
                name: call.name.clone(),
            });
            let content = execute(
                root,
                config.max_tool_output_chars,
                git_binary,
                allow_write,
                &call.name,
                &call.arguments,
            );
            messages.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": content
            }));
        }
    }
    Ok(format!(
        "{}\n\n[subagent stopped after {rounds} rounds]",
        finish_text(&last_text, "subagent stopped")
    ))
}

fn finish_text(text: &str, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.to_string()
    } else {
        text.to_string()
    }
}

fn tool_definitions(allow_write: bool) -> Vec<Value> {
    crate::native::tools()
        .into_iter()
        .filter(|(name, _)| {
            matches!(
                *name,
                "read_file"
                    | "list_dir"
                    | "search"
                    | "read_output"
                    | "git_status"
                    | "git_diff"
                    | "git_log"
                    | "memory_read"
            ) || (allow_write && matches!(*name, "write_file" | "edit_file"))
        })
        .map(|(name, schema)| {
            json!({
                "type": "function",
                "function": {
                    "name": format!("native__{name}"),
                    "description": crate::native::description(name),
                    "parameters": schema
                }
            })
        })
        .collect()
}

fn execute(
    root: &Path,
    max_chars: usize,
    git_binary: &str,
    allow_write: bool,
    name: &str,
    arguments: &Value,
) -> String {
    let result = match name {
        "native__read_file" => crate::native::read_file(root, arguments),
        "native__list_dir" => crate::native::list_dir(root, arguments),
        "native__search" => crate::native::search(root, arguments),
        "native__read_output" => crate::native::read_output(arguments),
        "native__git_status" => crate::native::git_status(git_binary, root),
        "native__git_diff" => crate::native::git_diff(git_binary, root, arguments),
        "native__git_log" => crate::native::git_log(git_binary, root, arguments),
        "native__memory_read" => crate::native::memory_read(root),
        "native__write_file" if allow_write => {
            crate::native::write_with_undo(root, arguments).map(|(text, _)| text)
        }
        "native__edit_file" if allow_write => {
            crate::native::edit_with_undo(root, arguments).map(|(text, _)| text)
        }
        _ => Err(format!("tool '{name}' is not available to a subagent")),
    };
    match result {
        Ok(text) => limit_output(&text, max_chars, None),
        Err(error) => format!("Tool error: {error}"),
    }
}

fn limit_output(text: &str, max_chars: usize, spill_dir: Option<&Path>) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let spill = match spill_dir {
        Some(dir) => crate::native::spill_to(dir, text),
        None => crate::native::spill(text),
    };
    match spill {
        Ok(spill) => {
            let preview_chars = max_chars.saturating_sub(240).max(200);
            let preview: String = text.chars().take(preview_chars).collect();
            format!(
                "{preview}\n[output truncated: {} chars total; full text is output id \"{}\". \
                 Read it with native__read_output.]",
                spill.chars, spill.id
            )
        }
        Err(_) => crate::ai::truncate_text(text, max_chars),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-subagent-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn only_read_only_native_tools_are_offered() {
        let names: Vec<String> = tool_definitions(false)
            .iter()
            .filter_map(|tool| tool.pointer("/function/name").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        assert!(
            names.contains(&"native__read_file".to_string()),
            "{names:?}"
        );
        assert!(names.contains(&"native__search".to_string()), "{names:?}");
        assert!(names.contains(&"native__list_dir".to_string()), "{names:?}");
        assert!(
            names.contains(&"native__read_output".to_string()),
            "{names:?}"
        );
        assert!(
            !names.contains(&"native__edit_file".to_string()),
            "{names:?}"
        );
        assert!(!names.contains(&"native__task".to_string()), "{names:?}");
    }

    #[test]
    fn write_mode_offers_and_executes_file_writes() {
        let dir = temp_dir("write");
        let read_only: Vec<String> = tool_definitions(false)
            .iter()
            .filter_map(|tool| tool.pointer("/function/name").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        let writable: Vec<String> = tool_definitions(true)
            .iter()
            .filter_map(|tool| tool.pointer("/function/name").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        assert!(!read_only.contains(&"native__write_file".to_string()));
        assert!(writable.contains(&"native__write_file".to_string()));
        assert!(writable.contains(&"native__edit_file".to_string()));

        let blocked = execute(
            &dir,
            10_000,
            "git",
            false,
            "native__write_file",
            &json!({"path": "blocked.rs", "content": "blocked\n"}),
        );
        assert!(blocked.contains("not available"), "{blocked}");
        assert!(!dir.join("blocked.rs").exists());

        let written = execute(
            &dir,
            10_000,
            "git",
            true,
            "native__write_file",
            &json!({"path": "new.rs", "content": "fn main() {}\n"}),
        );
        assert!(written.contains("created"), "{written}");
        assert_eq!(
            std::fs::read_to_string(dir.join("new.rs")).expect("file"),
            "fn main() {}\n"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn read_file_is_bounded_to_the_workspace_root() {
        let dir = temp_dir("read");
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").expect("file");
        let text = execute(
            &dir,
            10_000,
            "git",
            false,
            "native__read_file",
            &json!({"path": "a.rs"}),
        );
        assert!(text.contains("fn main"), "{text}");
        let outside = execute(
            &dir,
            10_000,
            "git",
            false,
            "native__read_file",
            &json!({"path": "../escape"}),
        );
        assert!(outside.contains("Tool error"), "{outside}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn subagent_executes_a_read_tool_and_returns_the_report() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let dir = temp_dir("loop");
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").expect("file");
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let server = std::thread::spawn(move || {
            let bodies = [
                r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"native__read_file","arguments":"{\"path\":\"a.rs\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"found main"}}]}"#,
            ];
            for body in bodies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut request = [0u8; 16384];
                let read = stream.read(&mut request).unwrap_or(0);
                captured
                    .lock()
                    .expect("requests")
                    .push(String::from_utf8_lossy(&request[..read]).into_owned());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let config = crate::ai::test_config(format!("http://{address}/v1"));
        let (progress, events) = mpsc::channel();
        let output = run(
            &dir,
            &config,
            "rules",
            "inspect",
            &AtomicBool::new(false),
            "git",
            false,
            &progress,
        )
        .expect("run");
        drop(progress);
        let events: Vec<SubagentEvent> = events.try_iter().collect();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SubagentEvent::Round { round: 1, .. })),
            "{events:?}"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, SubagentEvent::Round { round: 2, .. })),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(event, SubagentEvent::Tool { name, .. } if name == "native__read_file")),
            "{events:?}"
        );
        server.join().expect("server");
        assert!(output.contains("found main"), "{output}");
        let requests = requests.lock().expect("requests");
        assert!(
            requests[1].contains("fn main"),
            "second request must contain the tool result: {}",
            requests[1]
        );
        assert!(
            requests[0].contains("rules"),
            "system context must reach the subagent: {}",
            requests[0]
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn oversized_output_points_at_a_readable_spill() {
        let dir = temp_dir("spill");
        let text = limit_output(&"x".repeat(5_000), 500, Some(&dir));
        assert!(text.contains("output truncated"), "{text}");
        let id = text
            .split("output id \"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("id");
        let read = crate::native::read_output_from(&dir, &json!({"id": id})).expect("read output");
        assert!(read.contains(&"x".repeat(100)), "{read}");
        std::fs::remove_dir_all(dir).ok();
    }
}
