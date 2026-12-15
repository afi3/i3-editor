//! Minimal OpenAI-compatible chat client.
//!
//! Network I/O runs through `curl`, matching the updater/installer policy and
//! avoiding a second TLS stack. The panel uses SSE streaming by default and
//! falls back to a single JSON response when the provider does not stream.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::config::AiConfig;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiFormat {
    OpenAi,
    Responses,
    Anthropic,
}

impl ApiFormat {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "anthropic" => Self::Anthropic,
            "responses" | "openai-responses" => Self::Responses,
            _ => Self::OpenAi,
        }
    }
}

pub(crate) fn messages_have_images(messages: &[Value]) -> bool {
    messages.iter().any(|message| {
        message
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part.get("type").and_then(Value::as_str) == Some("image"))
            })
    })
}

fn api_format(config: &AiConfig) -> ApiFormat {
    ApiFormat::parse(&config.api_format)
}

mod stream;
pub use stream::{StreamEvent, StreamTask, spawn_stream};
pub mod approval;
pub mod approval_cache;
pub mod codemode;
pub mod export;
pub mod rules;
pub mod session;
pub mod skills;
pub mod storage;
pub mod subagent;
pub mod tool_args;

#[derive(Clone, Debug)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub message: Value,
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

pub struct Task {
    rx: Receiver<Result<Reply, String>>,
    cancel: Arc<AtomicBool>,
}

impl Task {
    pub fn try_recv(&self) -> Result<Result<Reply, String>, mpsc::TryRecvError> {
        self.rx.try_recv()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn poll_task(task: &Task) -> Option<Result<Reply, String>> {
    match task.try_recv() {
        Ok(result) => Some(result),
        Err(std::sync::mpsc::TryRecvError::Empty) => None,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            Some(Err("AI worker stopped".to_string()))
        }
    }
}

pub fn spawn_chat(config: AiConfig, messages: Vec<Value>, tools: Vec<Value>) -> Task {
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    thread::spawn(move || {
        let result = chat_with_cancel(&config, &messages, &tools, &worker_cancel);
        let _ = tx.send(result);
    });
    Task { rx, cancel }
}

/// Keep the one-shot helper for tests.
#[cfg(test)]
pub fn ask(config: &AiConfig, prompt: &str) -> Result<String, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("AI prompt is empty".to_string());
    }
    let reply = chat_with_cancel(
        config,
        &[json!({"role": "user", "content": prompt})],
        &[],
        &AtomicBool::new(false),
    )?;
    reply
        .content
        .ok_or_else(|| "AI response has no message content".to_string())
}

pub(crate) struct PreparedRequest {
    pub curl_config: String,
    pub body_file: tempfile::NamedTempFile,
}

fn resolve_api_key(config: &AiConfig) -> Result<String, String> {
    let service = config.keyring_service.trim();
    let account = config.keyring_account.trim();
    if !service.is_empty() || !account.is_empty() {
        if service.is_empty() || account.is_empty() {
            return Err("AI keyring_service and keyring_account must both be set".to_string());
        }
        return keyring_lookup(service, account);
    }
    if !config.api_key.trim().is_empty() {
        return Ok(config.api_key.trim().to_string());
    }
    Ok(std::env::var(&config.api_key_env).unwrap_or_default())
}

fn keyring_lookup(service: &str, account: &str) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("security");
        command.args(["find-generic-password", "-s", service, "-a", account, "-w"]);
        keyring_command(command)
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = Command::new("secret-tool");
        command.args(["lookup", "service", service, "account", account]);
        keyring_command(command)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (service, account);
        Err("OS keyring lookup is unsupported on this platform".to_string())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn keyring_command(mut command: Command) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|error| format!("keyring lookup: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "keyring lookup failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let key = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if key.is_empty() {
        return Err("keyring returned an empty key".to_string());
    }
    Ok(key)
}

pub(crate) fn prepare_request(
    config: &AiConfig,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
) -> Result<PreparedRequest, String> {
    if config.base_url.trim().is_empty() || config.model.trim().is_empty() {
        return Err("AI base_url and model must be configured".to_string());
    }
    let format = api_format(config);
    let url = match format {
        ApiFormat::OpenAi => completions_url(&config.base_url),
        ApiFormat::Responses => responses_url(&config.base_url),
        ApiFormat::Anthropic => messages_url(&config.base_url),
    };
    let body = request_body(config, messages, tools, stream, format);
    let body_text = serde_json::to_vec(&body).map_err(|error| error.to_string())?;
    let mut body_file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    body_file
        .write_all(&body_text)
        .map_err(|error| error.to_string())?;
    let key = resolve_api_key(config)?;
    let mut curl_config = String::new();
    curl_config.push_str(&format!("url = {}\n", quote(&url)));
    curl_config.push_str("request = \"POST\"\n");
    match format {
        ApiFormat::OpenAi | ApiFormat::Responses => {
            curl_config.push_str("header = \"Content-Type: application/json\"\n");
            if !key.is_empty() {
                curl_config.push_str(&format!(
                    "header = {}\n",
                    quote(&format!("Authorization: Bearer {key}"))
                ));
            }
        }
        ApiFormat::Anthropic => {
            curl_config.push_str("header = \"content-type: application/json\"\n");
            curl_config.push_str("header = \"anthropic-version: 2023-06-01\"\n");
            if !key.is_empty() {
                curl_config.push_str(&format!(
                    "header = {}\n",
                    quote(&format!("x-api-key: {key}"))
                ));
            }
        }
    }
    curl_config.push_str(&format!(
        "data-binary = {}\n",
        quote(&format!("@{}", body_file.path().to_string_lossy()))
    ));
    curl_config.push_str(&format!("max-time = {}\n", config.timeout_secs.max(1)));
    Ok(PreparedRequest {
        curl_config,
        body_file,
    })
}

/// The dialect-specific request body, without transport details. Tests use
/// this to assert message/tool conversion.
pub(crate) fn request_body(
    config: &AiConfig,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
    format: ApiFormat,
) -> Value {
    let messages = trim_messages(messages, tools, config);
    let mut body = match format {
        ApiFormat::OpenAi => {
            let mut body = json!({
                "model": config.model,
                "messages": openai_messages(messages),
                "temperature": 0.2
            });
            if !tools.is_empty() {
                body["tools"] = Value::Array(tools.to_vec());
            }
            if stream {
                body["stream"] = Value::Bool(true);
                body["stream_options"] = json!({"include_usage": true});
            }
            body
        }
        ApiFormat::Responses => {
            let (instructions, input) = responses_messages(&messages);
            let mut body = json!({
                "model": config.model,
                "input": input,
                "temperature": 0.2
            });
            if !instructions.is_empty() {
                body["instructions"] = Value::String(instructions);
            }
            let max_output = config.model_output_limit();
            if max_output > 0 {
                body["max_output_tokens"] = json!(max_output);
            }
            if !tools.is_empty() {
                body["tools"] = Value::Array(responses_tools(tools));
            }
            if stream {
                body["stream"] = Value::Bool(true);
            }
            body
        }
        ApiFormat::Anthropic => {
            let (system, messages) = anthropic_messages(&messages);
            let mut body = json!({
                "model": config.model,
                "max_tokens": config.model_output_limit().max(1),
                "messages": messages,
                "temperature": 0.2
            });
            if !system.is_empty() {
                body["system"] = Value::String(system);
            }
            if !tools.is_empty() {
                body["tools"] = Value::Array(anthropic_tools(tools));
            }
            if stream {
                body["stream"] = Value::Bool(true);
            }
            body
        }
    };
    apply_reasoning(&mut body, format, config, !tools.is_empty());
    body
}

/// Reason/thinking request fields for a model that declares `reasoning = true`.
fn apply_reasoning(body: &mut Value, format: ApiFormat, config: &AiConfig, has_tools: bool) {
    if !config.reasoning_enabled() {
        return;
    }
    match format {
        ApiFormat::OpenAi => {
            body["reasoning_effort"] = json!("medium");
            if let Some(object) = body.as_object_mut() {
                object.remove("temperature");
            }
        }
        ApiFormat::Responses => {
            body["reasoning"] = json!({"effort": "medium"});
            if let Some(object) = body.as_object_mut() {
                object.remove("temperature");
            }
        }
        ApiFormat::Anthropic => {
            // Extended thinking needs a budget below max_tokens and forbids a
            // custom temperature. Tool turns would also need the thinking
            // blocks echoed back, which the harness does not keep.
            if has_tools {
                return;
            }
            let max_tokens = config.model_output_limit().max(1);
            if max_tokens > 1024 {
                let budget = (max_tokens / 2).clamp(1024, 4096).min(max_tokens - 1);
                body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
                if let Some(object) = body.as_object_mut() {
                    object.remove("temperature");
                }
            }
        }
    }
}

/// OpenAI wire messages do not accept private conversation fields such as
/// `is_error`; strip them without touching the stored transcript.
fn openai_messages(messages: Vec<Value>) -> Vec<Value> {
    messages
        .into_iter()
        .map(|mut message| {
            if message.get("role").and_then(Value::as_str) == Some("user")
                && let Some(parts) = message.get("content").and_then(Value::as_array).cloned()
            {
                message["content"] = Value::Array(openai_content_parts(&parts));
            }
            if message.get("role").and_then(Value::as_str) == Some("tool") {
                if let Some(parts) = message.get("content").and_then(Value::as_array).cloned() {
                    let mut text = String::new();
                    for part in parts {
                        match part.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(piece) = part.get("text").and_then(Value::as_str) {
                                    text.push_str(piece);
                                }
                            }
                            Some("image") => {
                                let mime = part
                                    .get("mimeType")
                                    .and_then(Value::as_str)
                                    .unwrap_or("image");
                                let bytes = part
                                    .get("data")
                                    .and_then(Value::as_str)
                                    .map(str::len)
                                    .unwrap_or(0);
                                text.push_str(&format!("[image {mime}; {bytes} base64 bytes]"));
                            }
                            _ => {}
                        }
                    }
                    message["content"] = Value::String(text);
                }
                if let Some(object) = message.as_object_mut() {
                    object.remove("is_error");
                }
            }
            message
        })
        .collect()
}

fn openai_content_parts(parts: &[Value]) -> Vec<Value> {
    parts
        .iter()
        .filter_map(|part| match part.get("type").and_then(Value::as_str) {
            Some("text") => part
                .get("text")
                .and_then(Value::as_str)
                .map(|text| json!({"type": "text", "text": text})),
            Some("image") => {
                let mime = part.get("mimeType").and_then(Value::as_str)?;
                let data = part.get("data").and_then(Value::as_str)?;
                Some(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{mime};base64,{data}")}
                }))
            }
            _ => None,
        })
        .collect()
}

fn responses_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function")?;
            Some(json!({
                "type": "function",
                "name": function.get("name").cloned().unwrap_or(Value::Null),
                "description": function.get("description").cloned().unwrap_or(Value::Null),
                "parameters": function
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"}))
            }))
        })
        .collect()
}

fn responses_content(content: Option<&Value>) -> Vec<Value> {
    match content {
        Some(Value::String(text)) => vec![json!({"type": "input_text", "text": text})],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                Some("text") => part
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|text| json!({"type": "input_text", "text": text})),
                Some("image") => {
                    let mime = part.get("mimeType").and_then(Value::as_str)?;
                    let data = part.get("data").and_then(Value::as_str)?;
                    Some(json!({
                        "type": "input_image",
                        "image_url": format!("data:{mime};base64,{data}")
                    }))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn responses_tool_output(message: &Value) -> String {
    match message.get("content") {
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(piece) = part.get("text").and_then(Value::as_str) {
                            text.push_str(piece);
                        }
                    }
                    Some("image") => {
                        let mime = part
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("image");
                        let bytes = part
                            .get("data")
                            .and_then(Value::as_str)
                            .map(str::len)
                            .unwrap_or(0);
                        text.push_str(&format!("[image {mime}; {bytes} base64 bytes]"));
                    }
                    _ => {}
                }
            }
            text
        }
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

fn responses_messages(messages: &[Value]) -> (String, Vec<Value>) {
    let mut instructions = Vec::new();
    let mut input = Vec::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match role {
            "system" | "developer" => {
                if let Some(text) = content_text(message).filter(|text| !text.is_empty()) {
                    instructions.push(text);
                }
            }
            "user" => {
                input.push(json!({
                    "role": "user",
                    "content": responses_content(message.get("content"))
                }));
            }
            "assistant" => {
                if let Some(text) = content_text(message).filter(|text| !text.is_empty()) {
                    input.push(json!({
                        "role": "assistant",
                        "content": [{"type": "input_text", "text": text}]
                    }));
                }
                if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let function = call.get("function").cloned().unwrap_or(Value::Null);
                        input.push(json!({
                            "type": "function_call",
                            "call_id": call.get("id").and_then(Value::as_str).unwrap_or_default(),
                            "name": function.get("name").and_then(Value::as_str).unwrap_or_default(),
                            "arguments": function.get("arguments").and_then(Value::as_str).unwrap_or("{}")
                        }));
                    }
                }
            }
            "tool" => {
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": message
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    "output": responses_tool_output(message)
                }));
            }
            _ => {}
        }
    }
    (instructions.join("\n\n"), input)
}

fn anthropic_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function")?;
            Some(json!({
                "name": function.get("name").cloned().unwrap_or(Value::Null),
                "description": function.get("description").cloned().unwrap_or(Value::Null),
                "input_schema": function.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object"})),
            }))
        })
        .collect()
}

fn content_text(message: &Value) -> Option<String> {
    match message.get("content") {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(blocks)) => Some(
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => None,
    }
}

fn anthropic_messages(messages: &[Value]) -> (String, Vec<Value>) {
    let mut system = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    for message in messages {
        match message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "system" => {
                if let Some(text) = content_text(message).filter(|text| !text.is_empty()) {
                    system.push(text);
                }
            }
            "user" => push_anthropic_user(&mut out, message),
            "assistant" => push_anthropic_assistant(&mut out, message),
            "tool" => push_anthropic_tool(&mut out, message),
            _ => {}
        }
    }
    (system.join("\n\n"), out)
}

fn push_anthropic_user(out: &mut Vec<Value>, message: &Value) {
    let mut blocks = anthropic_user_blocks(message.get("content"));
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": ""}));
    }
    push_anthropic_user_blocks(out, blocks);
}

fn push_anthropic_user_blocks(out: &mut Vec<Value>, blocks: Vec<Value>) {
    if let Some(last) = out
        .last_mut()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
    {
        if let Some(Value::Array(existing)) = last.get_mut("content") {
            existing.extend(blocks);
        }
        return;
    }
    out.push(json!({"role": "user", "content": blocks}));
}

fn push_anthropic_assistant(out: &mut Vec<Value>, message: &Value) {
    let mut blocks = Vec::new();
    if let Some(text) = content_text(message).filter(|text| !text.is_empty()) {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for call in message
        .get("tool_calls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let function = call.get("function").cloned().unwrap_or(Value::Null);
        let id = call.get("id").and_then(Value::as_str).unwrap_or_default();
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let input = function
            .get("arguments")
            .and_then(Value::as_str)
            .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
            .unwrap_or_else(|| json!({}));
        blocks.push(json!({
            "type": "tool_use",
            "id": id,
            "name": name,
            "input": input
        }));
    }
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": ""}));
    }
    out.push(json!({"role": "assistant", "content": blocks}));
}

fn push_anthropic_tool(out: &mut Vec<Value>, message: &Value) {
    let id = message
        .get("tool_call_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = content_text(message).unwrap_or_default();
    let content = anthropic_tool_content(message.get("content"), text);
    let mut block = json!({
        "type": "tool_result",
        "tool_use_id": id,
        "content": content
    });
    if message.get("is_error").and_then(Value::as_bool) == Some(true) {
        block["is_error"] = Value::Bool(true);
    }
    push_anthropic_user_blocks(out, vec![block]);
}

fn anthropic_tool_content(content: Option<&Value>, text: String) -> Value {
    let Some(parts) = content.and_then(Value::as_array) else {
        return Value::String(text);
    };
    let mut blocks = Vec::new();
    for part in parts {
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    blocks.push(json!({"type": "text", "text": text}));
                }
            }
            Some("image") => {
                if let (Some(mime), Some(data)) = (
                    part.get("mimeType").and_then(Value::as_str),
                    part.get("data").and_then(Value::as_str),
                ) {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": mime,
                            "data": data
                        }
                    }));
                }
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        Value::String(text)
    } else {
        Value::Array(blocks)
    }
}

fn anthropic_user_blocks(content: Option<&Value>) -> Vec<Value> {
    match content {
        Some(Value::String(text)) => vec![json!({"type": "text", "text": text})],
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                Some("text") => part
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|text| json!({"type": "text", "text": text})),
                Some("image") => {
                    let mime = part.get("mimeType").and_then(Value::as_str)?;
                    let data = part.get("data").and_then(Value::as_str)?;
                    Some(json!({
                        "type": "image",
                        "source": {"type": "base64", "media_type": mime, "data": data}
                    }))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// `{base_url}/embeddings`, keeping the configured API root intact.
fn embeddings_url(base_url: &str) -> String {
    format!("{}/embeddings", base_url.trim_end_matches('/'))
}

/// Embed every input with `model` in one request. Vectors come back in input
/// order even when the provider reorders `data`.
///
/// Test-gated until the semantic pipeline is wired to the app; the transport
/// itself is the same curl-config pattern as `prepare_request`.
pub fn embed(config: &AiConfig, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>, String> {
    if config.base_url.trim().is_empty() || model.trim().is_empty() {
        return Err("AI base_url and embedding model must be configured".to_string());
    }
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let body_text = serde_json::to_vec(&json!({"model": model, "input": inputs}))
        .map_err(|error| error.to_string())?;
    let mut body_file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    body_file
        .write_all(&body_text)
        .map_err(|error| error.to_string())?;
    let key = resolve_api_key(config)?;
    let mut curl_config = String::new();
    curl_config.push_str(&format!(
        "url = {}\n",
        quote(&embeddings_url(&config.base_url))
    ));
    curl_config.push_str("request = \"POST\"\n");
    curl_config.push_str("header = \"Content-Type: application/json\"\n");
    if !key.is_empty() {
        curl_config.push_str(&format!(
            "header = {}\n",
            quote(&format!("Authorization: Bearer {key}"))
        ));
    }
    curl_config.push_str(&format!(
        "data-binary = {}\n",
        quote(&format!("@{}", body_file.path().to_string_lossy()))
    ));
    curl_config.push_str(&format!("max-time = {}\n", config.timeout_secs.max(1)));

    // Same policy as chat: retry_attempts extra tries with a fixed backoff. A
    // single 5xx used to discard an entire index build.
    let attempts = config.retry_attempts.saturating_add(1).max(1);
    let mut last_error = "embeddings failed".to_string();
    for attempt in 0..attempts {
        match embed_once(&curl_config, inputs) {
            Ok(vectors) => return Ok(vectors),
            Err(error) => last_error = error,
        }
        if attempt + 1 < attempts {
            thread::sleep(Duration::from_millis(config.retry_base_ms.max(10)));
        }
    }
    Err(last_error)
}

fn embed_once(curl_config: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let mut child = Command::new("curl")
        .args(["--silent", "--show-error", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("curl: {error}"))?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(curl_config.as_bytes())
            .map_err(|error| format!("curl stdin: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("curl: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("embeddings failed: {}", stderr.trim()));
    }
    let reply: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("embeddings reply: {error}"))?;
    let data = reply
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "embeddings reply has no data".to_string())?;
    let mut vectors: Vec<Option<Vec<f32>>> = vec![None; inputs.len()];
    for (position, item) in data.iter().enumerate() {
        let index = item
            .get("index")
            .and_then(Value::as_u64)
            .map_or(position, |index| index as usize);
        let Some(values) = item.get("embedding").and_then(Value::as_array) else {
            continue;
        };
        let vector: Vec<f32> = values
            .iter()
            .filter_map(Value::as_f64)
            .map(|value| value as f32)
            .collect();
        if index < vectors.len() && !vector.is_empty() {
            vectors[index] = Some(vector);
        }
    }
    vectors
        .into_iter()
        .map(|vector| vector.ok_or_else(|| "embeddings reply is missing an input".to_string()))
        .collect()
}

fn chat_with_cancel(
    config: &AiConfig,
    messages: &[Value],
    tools: &[Value],
    cancel: &AtomicBool,
) -> Result<Reply, String> {
    let prepared = prepare_request(config, messages, tools, false)?;
    let curl_config = prepared.curl_config;
    let _body_file = prepared.body_file;
    let format = api_format(config);

    let attempts = config.retry_attempts.saturating_add(1).max(1);
    let mut last_error = "AI request failed".to_string();
    for attempt in 0..attempts {
        if cancel.load(Ordering::Relaxed) {
            return Err("AI request cancelled".to_string());
        }
        match request_once(&curl_config, cancel, format) {
            Ok(reply) => return Ok(reply),
            Err(error) => {
                last_error = error.message;
                if !error.retryable || attempt + 1 >= attempts {
                    break;
                }
                let factor = 1u64.checked_shl(attempt as u32).unwrap_or(u64::MAX);
                let delay = config
                    .retry_base_ms
                    .saturating_mul(factor)
                    .min(config.retry_max_ms);
                if !sleep_cancellable(delay, cancel) {
                    return Err("AI request cancelled".to_string());
                }
            }
        }
    }
    Err(last_error)
}

#[derive(Debug)]
pub(crate) struct AttemptError {
    pub(crate) message: String,
    pub(crate) retryable: bool,
}

impl AttemptError {
    fn new(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            retryable,
        }
    }
}

/// Read a child pipe to EOF on its own thread.
fn drain_pipe(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut out = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => out.extend_from_slice(&buffer[..read]),
            }
        }
        out
    })
}

fn join_pipe(handle: Option<thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}

fn request_once(
    curl_config: &str,
    cancel: &AtomicBool,
    format: ApiFormat,
) -> Result<Reply, AttemptError> {
    let mut child = Command::new("curl")
        .args([
            "--config",
            "-",
            "--silent",
            "--show-error",
            "--write-out",
            "\n__I3_AI_STATUS__%{http_code}",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| AttemptError::new(format!("curl: {error}"), false))?;
    if let Some(mut stdin) = child.stdin.take()
        && let Err(error) = stdin.write_all(curl_config.as_bytes())
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(AttemptError::new(format!("curl config: {error}"), false));
    }
    // A reply larger than the pipe buffer would block curl on write while the
    // loop only polls `try_wait`, so both pipes are drained on their own
    // threads until the child exits.
    let stdout = child.stdout.take().map(drain_pipe);
    let stderr = child.stderr.take().map(drain_pipe);
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(AttemptError::new("AI request cancelled", false));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(AttemptError::new(format!("curl: {error}"), true));
            }
        }
    };
    let output = std::process::Output {
        status,
        stdout: join_pipe(stdout),
        stderr: join_pipe(stderr),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let retryable = transient_curl_error(&stderr);
        return Err(AttemptError::new(
            format!("AI request failed: {}", stderr.trim()),
            retryable,
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some((body, status)) = stdout.rsplit_once("__I3_AI_STATUS__") else {
        return Err(AttemptError::new("AI response has no HTTP status", false));
    };
    let status = status.trim().parse::<u16>().unwrap_or(0);
    if !(200..300).contains(&status) {
        let message = serde_json::from_str::<Value>(body.trim())
            .ok()
            .and_then(|value| {
                value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| body.trim().to_string());
        let retryable =
            status == 408 || status == 425 || status == 429 || (500..600).contains(&status);
        return Err(AttemptError::new(
            format!("AI request failed ({status}): {message}"),
            retryable,
        ));
    }
    match format {
        ApiFormat::OpenAi => parse_reply(body.trim()),
        ApiFormat::Responses => parse_responses_reply(body.trim()),
        ApiFormat::Anthropic => parse_anthropic_reply(body.trim()),
    }
}

pub(crate) fn parse_reply(body: &str) -> Result<Reply, AttemptError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| AttemptError::new(format!("AI response: {error}"), false))?;
    let message = value
        .pointer("/choices/0/message")
        .cloned()
        .ok_or_else(|| AttemptError::new("AI response has no message", false))?;
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut tool_calls = Vec::new();
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let function = call
                .get("function")
                .ok_or_else(|| AttemptError::new("tool call has no function", false))?;
            let name = function
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let raw_arguments = function
                .get("arguments")
                .and_then(Value::as_str)
                .unwrap_or("{}")
                .to_string();
            let arguments = serde_json::from_str::<Value>(&raw_arguments).map_err(|error| {
                AttemptError::new(format!("tool arguments for {name}: {error}"), false)
            })?;
            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
            });
        }
    }
    if content.is_none() && tool_calls.is_empty() {
        return Err(AttemptError::new(
            "AI response has neither content nor tool calls",
            false,
        ));
    }
    let prompt_tokens = value
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64);
    let completion_tokens = value
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64);
    Ok(Reply {
        message,
        content,
        tool_calls,
        prompt_tokens,
        completion_tokens,
    })
}

pub(crate) fn parse_responses_reply(body: &str) -> Result<Reply, AttemptError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| AttemptError::new(format!("AI response: {error}"), false))?;
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(items) = value.get("output").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str).unwrap_or_default() {
                "message" => {
                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                        for part in parts {
                            if let Some(piece) = part.get("text").and_then(Value::as_str) {
                                text.push_str(piece);
                            }
                        }
                    }
                }
                "function_call" => {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("responses-call-{}", tool_calls.len()));
                    let arguments = match item.get("arguments") {
                        Some(Value::String(raw)) if raw.trim().is_empty() => json!({}),
                        Some(Value::String(raw)) => {
                            serde_json::from_str::<Value>(raw).map_err(|error| {
                                AttemptError::new(
                                    format!("tool arguments for {name}: {error}"),
                                    false,
                                )
                            })?
                        }
                        Some(value) => value.clone(),
                        None => json!({}),
                    };
                    tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                    });
                }
                _ => {}
            }
        }
    }
    if text.is_empty()
        && let Some(output) = value.get("output_text").and_then(Value::as_str)
    {
        text.push_str(output);
    }
    let content = (!text.is_empty()).then_some(text);
    if content.is_none() && tool_calls.is_empty() {
        return Err(AttemptError::new(
            "AI response has neither content nor tool calls",
            false,
        ));
    }
    let message = json!({
        "role": "assistant",
        "content": content.clone(),
        "tool_calls": tool_calls.iter().map(|call| {
            json!({
                "id": call.id,
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": call.arguments.to_string()
                }
            })
        }).collect::<Vec<_>>()
    });
    let prompt_tokens = value.pointer("/usage/input_tokens").and_then(Value::as_u64);
    let completion_tokens = value
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64);
    Ok(Reply {
        message,
        content,
        tool_calls,
        prompt_tokens,
        completion_tokens,
    })
}

pub(crate) fn parse_anthropic_reply(body: &str) -> Result<Reply, AttemptError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|error| AttemptError::new(format!("AI response: {error}"), false))?;
    let blocks = value
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| AttemptError::new("AI response has no content", false))?;
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(piece) = block.get("text").and_then(Value::as_str) {
                    text.push_str(piece);
                }
            }
            Some("tool_use") => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("anthropic-tool-{index}"));
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let arguments = block.get("input").cloned().unwrap_or_else(|| json!({}));
                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                });
            }
            _ => {}
        }
    }
    let content = (!text.is_empty()).then_some(text);
    if content.is_none() && tool_calls.is_empty() {
        return Err(AttemptError::new(
            "AI response has neither content nor tool calls",
            false,
        ));
    }
    let message = json!({
        "role": "assistant",
        "content": content.clone(),
        "tool_calls": tool_calls.iter().map(|call| {
            json!({
                "id": call.id,
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": call.arguments.to_string()
                }
            })
        }).collect::<Vec<_>>()
    });
    let prompt_tokens = value.pointer("/usage/input_tokens").and_then(Value::as_u64);
    let completion_tokens = value
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64);
    Ok(Reply {
        message,
        content,
        tool_calls,
        prompt_tokens,
        completion_tokens,
    })
}

fn transient_curl_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    [
        "timed out",
        "could not resolve",
        "connection",
        "tls",
        "empty reply",
        "recv failure",
        "send failure",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn sleep_cancellable(ms: u64, cancel: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
    !cancel.load(Ordering::Relaxed)
}

#[derive(Clone, Debug)]
pub(crate) struct TrimPlan {
    pub(crate) system: Vec<Value>,
    pub(crate) kept: Vec<Value>,
    pub(crate) dropped: Vec<Value>,
    pub(crate) estimated_tokens: usize,
}

pub(crate) fn trim_plan(messages: &[Value], tools: &[Value], config: &AiConfig) -> TrimPlan {
    let system_count = messages
        .iter()
        .take_while(|message| message.get("role").and_then(Value::as_str) == Some("system"))
        .count();
    let (system, rest) = messages.split_at(system_count);
    let system_tokens = estimate_messages(system);
    let tool_tokens = tools.iter().map(estimate_tokens).sum::<usize>() + tools.len();
    let budget = config
        .context_limit()
        .saturating_sub(tool_tokens)
        .saturating_sub(system_tokens)
        .saturating_sub(128)
        .max(1);
    let mut groups = split_turns(rest);
    let keep = config.max_history_turns.clamp(1, 500);
    let mut dropped = Vec::new();
    if groups.len() > keep {
        dropped.extend(
            groups
                .drain(..groups.len() - keep)
                .flatten()
                .collect::<Vec<Value>>(),
        );
    }
    let mut selected_start = groups.len();
    let mut used = 0;
    for index in (0..groups.len()).rev() {
        let cost = estimate_messages(&groups[index]);
        if index + 1 == groups.len() || used + cost <= budget {
            used += cost;
            selected_start = index;
        } else {
            break;
        }
    }
    dropped.extend(
        groups[..selected_start]
            .iter()
            .flatten()
            .cloned()
            .collect::<Vec<Value>>(),
    );
    let mut kept: Vec<Value> = groups[selected_start..].iter().flatten().cloned().collect();
    if estimate_messages(&kept) > budget {
        trim_large_contents(&mut kept, budget, config.max_tool_output_chars);
    }
    TrimPlan {
        estimated_tokens: estimate_messages(system) + estimate_messages(&kept),
        system: system.to_vec(),
        kept,
        dropped,
    }
}

fn trim_messages(messages: &[Value], tools: &[Value], config: &AiConfig) -> Vec<Value> {
    let plan = trim_plan(messages, tools, config);
    let mut out = plan.system;
    out.extend(plan.kept);
    out
}

fn split_turns(messages: &[Value]) -> Vec<Vec<Value>> {
    let mut groups = Vec::new();
    let mut current = Vec::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) == Some("user") && !current.is_empty() {
            groups.push(std::mem::take(&mut current));
        }
        current.push(message.clone());
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

pub(crate) fn context_tokens(messages: &[Value]) -> usize {
    estimate_messages(messages)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrimStats {
    pub original: usize,
    pub sent: usize,
    pub estimated_tokens: usize,
}

/// Stats for one prepared request. Deterministic and side-effect free, so the
/// caller can record context drops without changing the request path.
pub(crate) fn trim_stats(messages: &[Value], tools: &[Value], config: &AiConfig) -> TrimStats {
    let plan = trim_plan(messages, tools, config);
    TrimStats {
        original: messages.len(),
        sent: plan.system.len() + plan.kept.len(),
        estimated_tokens: plan.estimated_tokens,
    }
}

/// Build the one-shot summarization request for turns that trimming would drop.
/// Message content is flattened to text so tool-call ids cannot make the
/// request invalid; the whole transcript is capped by `max_chars`.
pub(crate) fn compaction_messages(dropped: &[Value], max_chars: usize) -> Vec<Value> {
    let lines: Vec<String> = dropped
        .iter()
        .flat_map(|message| {
            let role = message
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("message");
            let mut lines = vec![format!("[{role}]")];
            if let Some(content) = message.get("content").and_then(Value::as_str) {
                lines.push(content.to_string());
            } else if let Some(parts) = message.get("content").and_then(Value::as_array) {
                for part in parts {
                    match part.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = part.get("text").and_then(Value::as_str) {
                                lines.push(text.to_string());
                            }
                        }
                        Some("image") => {
                            let mime = part
                                .get("mimeType")
                                .and_then(Value::as_str)
                                .unwrap_or("image");
                            lines.push(format!("[image {mime}]"));
                        }
                        _ => {}
                    }
                }
            }
            lines.extend(
                message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|call| {
                        let name = call
                            .pointer("/function/name")
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let arguments = call
                            .pointer("/function/arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}");
                        format!("tool call {name}: {arguments}")
                    }),
            );
            lines
        })
        .collect();
    let transcript = truncate_text(&lines.join("\n"), max_chars);
    vec![
        json!({
            "role": "system",
            "content": "You summarize an earlier conversation for context. Preserve user goals, decisions, file paths, tool outcomes, and unresolved work. Do not add new plans or invent facts. Reply with plain text only."
        }),
        json!({
            "role": "user",
            "content": format!("Summarize this earlier conversation:\n{transcript}")
        }),
    ]
}

fn estimate_messages(messages: &[Value]) -> usize {
    messages
        .iter()
        .map(|message| estimate_tokens(message) + 4)
        .sum()
}

fn estimate_tokens(value: &Value) -> usize {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 1,
        Value::String(text) => estimate_text_tokens(text),
        Value::Array(items) => items.iter().map(estimate_tokens).sum::<usize>() + items.len(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| estimate_text_tokens(key) + estimate_tokens(value))
            .sum(),
    }
}

fn estimate_text_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4) + 4
}

fn trim_large_contents(messages: &mut [Value], budget: usize, max_tool_chars: usize) {
    let non_user = messages
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) != Some("user"))
        .count()
        .max(1);
    let per_message = (budget.saturating_mul(4) / non_user).clamp(200, max_tool_chars.max(200));
    for message in messages.iter_mut() {
        if message.get("role").and_then(Value::as_str) == Some("user") {
            continue;
        }
        if let Some(content) = message.get("content").and_then(Value::as_str) {
            let trimmed = truncate_text(content, per_message);
            message["content"] = Value::String(trimmed);
        }
        if let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) {
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("image") {
                    *part = json!({"type": "text", "text": "[image omitted to fit context]"});
                }
            }
        }
        // A tool call carries its payload in `function.arguments`, not in
        // `content`; a `write_file` body would otherwise ride along at full
        // size in every later request.
        if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for call in calls {
                let Some(function) = call.get_mut("function") else {
                    continue;
                };
                let Some(arguments) = function.get_mut("arguments") else {
                    continue;
                };
                let Some(text) = arguments.as_str() else {
                    continue;
                };
                if text.chars().count() > per_message {
                    // Keep the history parseable: a cut JSON string would be
                    // rejected as invalid tool arguments.
                    *arguments = Value::String(
                        json!({"truncated": true, "note": "arguments omitted to fit the context budget"})
                            .to_string(),
                    );
                }
            }
        }
    }
    if estimate_messages(messages) > budget {
        let user_cap = budget.saturating_mul(4).max(200);
        for message in messages.iter_mut() {
            if message.get("role").and_then(Value::as_str) != Some("user") {
                continue;
            }
            if let Some(content) = message.get("content").and_then(Value::as_str) {
                message["content"] = Value::String(truncate_text(content, user_cap));
            }
        }
    }
}

pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n[truncated]");
    out
}

fn completions_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

fn responses_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/responses") {
        base.to_string()
    } else {
        format!("{base}/responses")
    }
}

fn messages_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/messages") {
        base.to_string()
    } else {
        format!("{base}/messages")
    }
}

fn quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

#[cfg(test)]
pub(crate) fn test_config(base_url: String) -> AiConfig {
    AiConfig {
        base_url,
        model: "mock-model".to_string(),
        api_key_env: "I3_EDITOR_TEST_AI_KEY".to_string(),
        timeout_secs: 5,
        retry_attempts: 0,
        stream: false,
        ..AiConfig::default()
    }
}

#[cfg(test)]
fn read_http_request(stream: &mut std::net::TcpStream) {
    use std::io::Read;

    let mut request = Vec::new();
    let mut buffer = [0u8; 8192];
    let header_end = loop {
        if let Some(index) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
        let read = stream.read(&mut buffer).expect("read");
        if read == 0 {
            return;
        }
        request.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8_lossy(&request[..header_end]);
    let length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    });
    if let Some(length) = length {
        let total = header_end.saturating_add(length);
        while request.len() < total {
            let read = stream.read(&mut buffer).expect("read");
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
        }
    }
}

#[cfg(test)]
pub(crate) fn sse_responses_server() -> (String, std::thread::JoinHandle<()>) {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        read_http_request(&mut stream);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .expect("headers");
        for chunk in [
            r#"data: {"type":"response.output_text.delta","delta":"ok"}"#,
            r#"data: {"type":"response.completed","response":{"usage":{"input_tokens":2,"output_tokens":1}}}"#,
        ] {
            stream
                .write_all(format!("{chunk}\n\n").as_bytes())
                .expect("chunk");
            stream.flush().expect("flush");
        }
    });
    (format!("http://{address}/v1"), server)
}

#[cfg(test)]
pub(crate) fn sse_hello_server() -> (String, std::thread::JoinHandle<()>) {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        read_http_request(&mut stream);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .expect("headers");
        for chunk in [
            r#"data: {"choices":[{"delta":{"content":"hel"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"lo"}}]}"#,
            "data: [DONE]",
        ] {
            stream
                .write_all(format!("{chunk}\n\n").as_bytes())
                .expect("chunk");
            stream.flush().expect("flush");
        }
    });
    (format!("http://{address}/v1"), server)
}

#[cfg(test)]
/// Sends one delta, then closes without `[DONE]`: a stream that was cut short.
pub(crate) fn sse_truncated_server() -> (String, std::thread::JoinHandle<()>) {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("address");
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        read_http_request(&mut stream);
        stream
            .write_all(
                b"HTTP/1.1 200 OK
Content-Type: text/event-stream
Connection: close

",
            )
            .expect("headers");
        stream
            .write_all(br#"data: {"choices":[{"delta":{"content":"partial"}}]}"#)
            .expect("chunk");
        stream.write_all(b"\n\n").expect("terminator");
        stream.flush().expect("flush");
    });
    (format!("http://{address}/v1"), server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn model_capabilities_set_reasoning_and_output_limits() {
        let mut config = AiConfig {
            model: "reasoner".to_string(),
            max_output_tokens: 2048,
            ..AiConfig::default()
        };
        config.model_configs.insert(
            "reasoner".to_string(),
            crate::config::ModelConfig {
                context_window: 1_048_576,
                max_output_tokens: 65_536,
                reasoning: true,
                input: vec!["text".to_string(), "image".to_string()],
            },
        );
        assert_eq!(config.context_limit(), 1_048_576);
        let messages = vec![json!({"role": "user", "content": "hi"})];
        let openai = request_body(&config, &messages, &[], false, ApiFormat::OpenAi);
        assert_eq!(openai["reasoning_effort"], "medium");
        assert!(
            openai.get("max_tokens").is_none(),
            "the OpenAI dialect does not carry a max_tokens field"
        );
        let responses = request_body(&config, &messages, &[], false, ApiFormat::Responses);
        assert_eq!(responses["max_output_tokens"], 65_536);
        assert_eq!(responses["reasoning"]["effort"], "medium");
        let anthropic = request_body(&config, &messages, &[], false, ApiFormat::Anthropic);
        assert_eq!(anthropic["max_tokens"], 65_536);
        assert_eq!(anthropic["thinking"]["type"], "enabled");
        assert_eq!(anthropic["thinking"]["budget_tokens"], 4096);
        assert!(
            anthropic.get("temperature").is_none(),
            "extended thinking forbids a custom temperature"
        );
        let tools = vec![
            json!({"type": "function", "function": {"name": "t", "parameters": {"type": "object"}}}),
        ];
        let anthropic_with_tools =
            request_body(&config, &messages, &tools, false, ApiFormat::Anthropic);
        assert!(
            anthropic_with_tools.get("thinking").is_none(),
            "tool turns cannot round-trip thinking blocks"
        );
        assert_eq!(anthropic_with_tools["temperature"], 0.2);
    }

    #[test]
    fn user_images_use_each_dialects_shape() {
        let config = AiConfig::default();
        let messages = vec![json!({"role": "user", "content": [
            {"type": "text", "text": "look"},
            {"type": "image", "mimeType": "image/png", "data": "YWJj"}
        ]})];
        let openai = request_body(&config, &messages, &[], false, ApiFormat::OpenAi);
        assert_eq!(openai["messages"][0]["content"][1]["type"], "image_url");
        assert_eq!(
            openai["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/png;base64,YWJj"
        );
        let responses = request_body(&config, &messages, &[], false, ApiFormat::Responses);
        assert_eq!(responses["input"][0]["content"][1]["type"], "input_image");
        assert_eq!(
            responses["input"][0]["content"][1]["image_url"],
            "data:image/png;base64,YWJj"
        );
        let anthropic = request_body(&config, &messages, &[], false, ApiFormat::Anthropic);
        assert_eq!(anthropic["messages"][0]["content"][0]["text"], "look");
        assert_eq!(anthropic["messages"][0]["content"][1]["type"], "image");
        assert_eq!(
            anthropic["messages"][0]["content"][1]["source"]["data"],
            "YWJj"
        );
    }

    #[test]
    fn asks_an_openai_compatible_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).expect("read");
            let body = r#"{"choices":[{"message":{"content":"hello from mock"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        });
        let config = test_config(format!("http://{address}/v1"));
        let reply = ask(&config, "hello").expect("reply");
        assert_eq!(reply, "hello from mock");
        server.join().expect("server");
    }

    #[test]
    fn a_large_reply_is_read_without_deadlocking() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).expect("read");
            // Larger than any pipe buffer: without draining this blocks curl.
            let content = "x".repeat(300_000);
            let body = format!("{{\"choices\":[{{\"message\":{{\"content\":\"{content}\"}}}}]}}");
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        });
        let config = test_config(format!("http://{address}/v1"));
        let reply = ask(&config, "hello").expect("reply");
        assert_eq!(reply.len(), 300_000);
        server.join().expect("server");
    }

    #[test]
    fn trimming_bounds_tool_call_arguments_too() {
        let big = format!("{{\"content\":\"{}\"}}", "x".repeat(400_000));
        let mut messages = vec![
            json!({"role": "user", "content": "go"}),
            json!({"role": "assistant", "content": null, "tool_calls": [
                {"id": "c1", "type": "function",
                 "function": {"name": "native/write_file", "arguments": big}}
            ]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "done"}),
        ];
        trim_large_contents(&mut messages, 2_000, 8_000);
        let arguments = messages[1]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("arguments");
        assert!(
            arguments.len() < 1_000,
            "{} bytes left in the history",
            arguments.len()
        );
        assert!(
            serde_json::from_str::<Value>(arguments).is_ok(),
            "a bounded argument list must stay valid JSON: {arguments}"
        );
    }

    #[test]
    fn reports_the_rate_limit_response_body() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).expect("read");
            let body = r#"{"error":{"code":429,"message":"quota exceeded","status":"RESOURCE_EXHAUSTED"}}"#;
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        });
        let config = test_config(format!("http://{address}/v1"));
        let error = ask(&config, "hello").expect_err("429");
        assert!(error.contains("429"), "{error}");
        assert!(error.contains("quota exceeded"), "{error}");
        server.join().expect("server");
    }

    #[test]
    fn reports_malformed_tool_arguments() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = [0u8; 8192];
            let _ = stream.read(&mut request).expect("read");
            let body = r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"bad","type":"function","function":{"name":"bad","arguments":"{"}}]}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        });
        let config = test_config(format!("http://{address}/v1"));
        let task = spawn_chat(
            config,
            vec![json!({"role": "user", "content": "hello"})],
            Vec::new(),
        );
        let error = loop {
            match task.try_recv() {
                Ok(result) => break result.expect_err("malformed arguments"),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("worker disconnected")
                }
            }
        };
        assert!(error.contains("tool arguments for bad"), "{error}");
        server.join().expect("server");
    }

    #[test]
    fn retries_a_rate_limited_request_with_backoff() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let address = listener.local_addr().expect("address");
        let server = std::thread::spawn(move || {
            for count in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut request = [0u8; 8192];
                let _ = stream.read(&mut request).expect("read");
                let (status, body) = if count == 0 {
                    (
                        "429 Too Many Requests",
                        r#"{"error":{"message":"slow down"}}"#,
                    )
                } else {
                    (
                        "200 OK",
                        r#"{"choices":[{"message":{"content":"after retry"}}]}"#,
                    )
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).expect("write");
            }
        });
        let mut config = test_config(format!("http://{address}/v1"));
        config.retry_attempts = 1;
        config.retry_base_ms = 1;
        config.retry_max_ms = 1;
        let reply = ask(&config, "hello").expect("retry reply");
        assert_eq!(reply, "after retry");
        server.join().expect("server");
    }

    #[test]
    fn streams_sse_content_and_finishes_with_a_reply() {
        let (base_url, server) = sse_hello_server();
        let mut config = test_config(base_url);
        config.stream = true;
        let task = spawn_stream(
            config,
            vec![json!({"role": "user", "content": "hello"})],
            Vec::new(),
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut deltas = String::new();
        let mut done = None;
        for _ in 0..1_000 {
            if let Some(event) = task.try_recv() {
                match event {
                    StreamEvent::Delta(delta) => deltas.push_str(&delta),
                    StreamEvent::ToolCallDelta { .. } => {}
                    StreamEvent::Done(reply) => {
                        done = Some(reply);
                        break;
                    }
                    StreamEvent::Error(error) => panic!("{error}"),
                }
            } else if Instant::now() >= deadline {
                break;
            } else {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert_eq!(deltas, "hello");
        assert_eq!(done.expect("done").content.as_deref(), Some("hello"));
        server.join().expect("server");
    }

    #[test]
    fn streams_responses_events_without_a_done_sentinel() {
        let (base_url, server) = sse_responses_server();
        let mut config = test_config(base_url);
        config.api_format = "responses".to_string();
        config.stream = true;
        let task = spawn_stream(
            config,
            vec![json!({"role": "user", "content": "hello"})],
            Vec::new(),
        );
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let mut deltas = String::new();
        let mut done = None;
        for _ in 0..1_000 {
            if let Some(event) = task.try_recv() {
                match event {
                    StreamEvent::Delta(delta) => deltas.push_str(&delta),
                    StreamEvent::ToolCallDelta { .. } => {}
                    StreamEvent::Done(reply) => {
                        done = Some(reply);
                        break;
                    }
                    StreamEvent::Error(error) => panic!("{error}"),
                }
            } else if Instant::now() >= deadline {
                break;
            } else {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        assert_eq!(deltas, "ok");
        let reply = done.expect("done");
        assert_eq!(reply.content.as_deref(), Some("ok"));
        assert_eq!(reply.prompt_tokens, Some(2));
        server.join().expect("server");
    }

    #[test]
    fn keeps_only_the_requested_history_turns() {
        let config = AiConfig {
            max_history_turns: 1,
            max_context_tokens: 16_000,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "user", "content": "old"}),
            json!({"role": "assistant", "content": "old answer"}),
            json!({"role": "user", "content": "new"}),
            json!({"role": "assistant", "content": "new answer"}),
        ];
        let trimmed = trim_messages(&messages, &[], &config);
        assert_eq!(trimmed.len(), 2);
        assert_eq!(trimmed[0]["content"], "new");
        assert_eq!(trimmed[1]["content"], "new answer");
    }

    #[test]
    fn keeps_the_system_prompt_while_trimming_history() {
        let config = AiConfig {
            max_history_turns: 1,
            max_context_tokens: 16_000,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "rules stay"}),
            json!({"role": "user", "content": "old"}),
            json!({"role": "assistant", "content": "old answer"}),
            json!({"role": "user", "content": "new"}),
        ];
        let trimmed = trim_messages(&messages, &[], &config);
        assert_eq!(trimmed.len(), 2);
        assert_eq!(trimmed[0]["role"], "system");
        assert_eq!(trimmed[0]["content"], "rules stay");
        assert_eq!(trimmed[1]["content"], "new");
    }

    #[test]
    fn trim_stats_report_context_drops() {
        let config = AiConfig {
            max_history_turns: 1,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "rules"}),
            json!({"role": "user", "content": "old"}),
            json!({"role": "assistant", "content": "old answer"}),
            json!({"role": "user", "content": "new"}),
        ];
        let stats = trim_stats(&messages, &[], &config);
        assert_eq!(stats.original, 4);
        assert_eq!(stats.sent, 2);
        assert!(stats.estimated_tokens > 0);
    }

    #[test]
    fn trim_plan_reports_dropped_messages() {
        let config = AiConfig {
            max_history_turns: 1,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "rules"}),
            json!({"role": "user", "content": "old"}),
            json!({"role": "assistant", "content": "old answer"}),
            json!({"role": "user", "content": "new"}),
        ];
        let plan = trim_plan(&messages, &[], &config);
        assert_eq!(plan.system.len(), 1);
        assert_eq!(plan.kept.len(), 1);
        assert_eq!(plan.kept[0]["content"], "new");
        assert_eq!(plan.dropped.len(), 2);
        assert_eq!(plan.dropped[0]["content"], "old");
        assert!(plan.estimated_tokens > 0);
    }

    #[test]
    fn trim_plan_drops_whole_turns_with_their_tool_results() {
        let config = AiConfig {
            max_history_turns: 1,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "rules"}),
            json!({"role": "user", "content": "old"}),
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "type": "function", "function": {"name": "read", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "1", "content": "old result"}),
            json!({"role": "assistant", "content": "old answer"}),
            json!({"role": "user", "content": "new"}),
            json!({"role": "assistant", "content": "new answer"}),
        ];
        let plan = trim_plan(&messages, &[], &config);
        assert_eq!(plan.kept[0]["content"], "new");
        assert_eq!(plan.kept.len(), 2);
        assert!(
            plan.dropped
                .iter()
                .any(|message| message["tool_call_id"] == "1"),
            "the tool result must be dropped with its call"
        );
        assert!(
            plan.dropped
                .iter()
                .any(|message| message["tool_calls"].is_array()),
            "the assistant tool call must be dropped with its result"
        );
        assert!(
            !plan
                .kept
                .iter()
                .any(|message| message["tool_call_id"] == "1"),
            "a kept turn must not reference a dropped tool call"
        );
    }

    #[test]
    fn compaction_messages_flatten_tool_calls() {
        let dropped = vec![
            json!({"role": "user", "content": "fix it"}),
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"a.rs\"}"}}]}),
            json!({"role": "tool", "tool_call_id": "1", "content": "file body"}),
        ];
        let messages = compaction_messages(&dropped, 4_000);
        assert_eq!(messages[0]["role"], "system");
        let text = messages[1]["content"].as_str().expect("content");
        assert!(text.contains("[user]"), "{text}");
        assert!(text.contains("fix it"), "{text}");
        assert!(text.contains("tool call read_file"), "{text}");
        assert!(text.contains("file body"), "{text}");
    }

    #[test]
    fn trims_tool_content_to_the_context_budget() {
        let config = AiConfig {
            max_context_tokens: 512,
            max_tool_output_chars: 20_000,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "user", "content": "read it"}),
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "type": "function", "function": {"name": "read", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "1", "content": "x".repeat(50_000)}),
        ];
        let trimmed = trim_messages(&messages, &[], &config);
        let text = trimmed
            .last()
            .and_then(|message| message["content"].as_str())
            .expect("tool text");
        assert!(text.ends_with("[truncated]"), "{text}");
        assert!(text.chars().count() < 50_000);
    }

    #[test]
    fn anthropic_request_converts_system_tools_and_tool_results() {
        let config = AiConfig {
            api_format: "anthropic".to_string(),
            max_output_tokens: 2_048,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "rules"}),
            json!({"role": "user", "content": "fix it"}),
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}}]}),
            json!({"role": "tool", "tool_call_id": "1", "content": [
                {"type": "text", "text": "file body"},
                {"type": "image", "mimeType": "image/png", "data": "YWJj"}
            ], "is_error": true}),
        ];
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "native__read_file",
                "description": "read",
                "parameters": {"type": "object", "properties": {}}
            }
        })];
        let body = request_body(&config, &messages, &tools, true, ApiFormat::Anthropic);
        assert_eq!(body["max_tokens"], 2_048);
        assert_eq!(body["stream"], true);
        assert_eq!(body["system"], "rules");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(body["messages"][1]["content"][0]["input"]["path"], "a.rs");
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "1");
        assert_eq!(body["messages"][2]["content"][0]["is_error"], true);
        assert_eq!(
            body["messages"][2]["content"][0]["content"][0]["text"],
            "file body"
        );
        assert_eq!(
            body["messages"][2]["content"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(
            messages_url("https://api.anthropic.com/v1"),
            "https://api.anthropic.com/v1/messages"
        );
    }

    #[test]
    fn image_parts_are_detected_for_vision_routing() {
        assert!(!messages_have_images(&[
            json!({"role": "user", "content": "text"})
        ]));
        assert!(!messages_have_images(&[
            json!({"role": "user", "content": [{"type": "text", "text": "x"}]})
        ]));
        assert!(messages_have_images(&[json!({
            "role": "user",
            "content": [{"type": "image", "mimeType": "image/png", "data": "YWJj"}]
        })]));
    }

    #[test]
    fn responses_request_uses_instructions_flat_tools_and_function_items() {
        let config = AiConfig {
            api_format: "responses".to_string(),
            max_output_tokens: 512,
            ..AiConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "rules"}),
            json!({"role": "user", "content": "read it"}),
            json!({"role": "assistant", "content": "checking", "tool_calls": [{"id": "1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}}]}),
            json!({"role": "tool", "tool_call_id": "1", "content": [
                {"type": "text", "text": "file body"},
                {"type": "image", "mimeType": "image/png", "data": "YWJj"}
            ]}),
        ];
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "native__read_file",
                "description": "read",
                "parameters": {"type": "object", "properties": {}}
            }
        })];
        let body = request_body(&config, &messages, &tools, true, ApiFormat::Responses);
        assert_eq!(body["instructions"], "rules");
        assert_eq!(body["input"][0]["role"], "user");
        assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(body["input"][1]["role"], "assistant");
        assert_eq!(body["input"][1]["content"][0]["text"], "checking");
        assert_eq!(body["input"][2]["type"], "function_call");
        assert_eq!(body["input"][2]["call_id"], "1");
        assert_eq!(body["input"][2]["name"], "read");
        assert_eq!(body["input"][3]["type"], "function_call_output");
        assert_eq!(body["input"][3]["call_id"], "1");
        assert!(
            body["input"][3]["output"]
                .as_str()
                .is_some_and(|text| text.contains("file body") && text.contains("image/png")),
            "{}",
            body["input"][3]["output"]
        );
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "native__read_file");
        assert!(body["tools"][0].get("function").is_none());
        assert_eq!(body["max_output_tokens"], 512);
        assert_eq!(body["stream"], true);
        assert_eq!(
            responses_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(ApiFormat::parse("openai-responses"), ApiFormat::Responses);
    }

    #[test]
    fn responses_reply_maps_messages_and_function_calls() {
        let body = json!({
            "output": [
                {"type": "message", "content": [{"type": "output_text", "text": "done"}]},
                {"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{\"path\":\"a.rs\"}"}
            ],
            "usage": {"input_tokens": 7, "output_tokens": 3}
        });
        let reply = parse_responses_reply(&body.to_string()).expect("reply");
        assert_eq!(reply.content.as_deref(), Some("done"));
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "call_1");
        assert_eq!(reply.tool_calls[0].name, "read");
        assert_eq!(reply.tool_calls[0].arguments["path"], "a.rs");
        assert_eq!(reply.prompt_tokens, Some(7));
        assert_eq!(reply.completion_tokens, Some(3));
    }

    #[test]
    fn openai_request_strips_private_tool_fields() {
        let config = AiConfig::default();
        let messages = vec![
            json!({"role": "user", "content": "read"}),
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": "1", "type": "function", "function": {"name": "read", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "1", "content": [
                {"type": "text", "text": "failed"},
                {"type": "image", "mimeType": "image/png", "data": "YWJj"}
            ], "is_error": true}),
        ];
        let body = request_body(&config, &messages, &[], false, ApiFormat::OpenAi);
        assert_eq!(body["messages"][2]["role"], "tool");
        assert!(body["messages"][2].get("is_error").is_none());
        let content = body["messages"][2]["content"]
            .as_str()
            .expect("text content");
        assert!(content.contains("failed"), "{content}");
        assert!(
            content.contains("[image image/png; 4 base64 bytes]"),
            "{content}"
        );
        assert!(!content.contains("YWJj"), "{content}");
    }

    #[test]
    fn anthropic_reply_parses_text_tool_use_and_usage() {
        let reply = parse_anthropic_reply(
            r#"{
                "content": [
                    {"type": "text", "text": "looking"},
                    {"type": "tool_use", "id": "t1", "name": "read", "input": {"path": "a.rs"}}
                ],
                "usage": {"input_tokens": 11, "output_tokens": 4}
            }"#,
        )
        .map_err(|error| error.message)
        .expect("reply");
        assert_eq!(reply.content.as_deref(), Some("looking"));
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].id, "t1");
        assert_eq!(reply.tool_calls[0].arguments["path"], "a.rs");
        assert_eq!(reply.prompt_tokens, Some(11));
        assert_eq!(reply.completion_tokens, Some(4));
        assert!(reply.message["tool_calls"].is_array());
    }

    #[test]
    fn rejects_an_empty_prompt() {
        let config = AiConfig::default();
        assert!(ask(&config, "  ").is_err());
    }
}
