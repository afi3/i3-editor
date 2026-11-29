//! Append-only JSONL session storage for the AI conversation.
//!
//! Every entry carries an id and parent id. The active path is rebuilt from the
//! last entry, so a branch is just a later entry whose parent points at an
//! earlier one. Compaction entries clear the messages before them and replay
//! the stored summary as user context.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const VERSION: u8 = 1;
const FILE: &str = "ai_session.jsonl";

pub struct Session {
    path: PathBuf,
    last_id: Option<String>,
    next_id: u64,
}

pub struct Loaded {
    pub session: Session,
    pub messages: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub source: String,
    pub role: String,
    pub snippet: String,
}

pub struct SessionInfo {
    pub path: PathBuf,
    pub entries: usize,
    pub messages: usize,
    pub labels: usize,
    pub compactions: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ForkPlan {
    pub messages: Vec<Value>,
    pub abandoned: Vec<Value>,
}

#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchEntry {
    pub id: String,
    pub role: String,
    pub preview: String,
    pub label: Option<String>,
    /// Number of parent entries above this message, for tree indentation.
    pub depth: usize,
}

struct RawEntry {
    id: String,
    parent: Option<String>,
    kind: String,
    message: Option<Value>,
    summary: Option<String>,
    messages: Option<Vec<Value>>,
    target: Option<String>,
    text: Option<String>,
}

fn session_path(root: &Path) -> Option<PathBuf> {
    crate::config::ai_workspace_dir(root).map(|dir| dir.join(FILE))
}

fn legacy_path() -> Option<PathBuf> {
    Some(crate::config::config_dir()?.join(FILE))
}

/// Move the old global session file into the workspace bucket on first use.
fn migrate_legacy(dest: &Path) {
    if dest.is_file() {
        return;
    }
    let Some(legacy) = legacy_path() else {
        return;
    };
    if !legacy.is_file() {
        return;
    }
    if let Some(parent) = dest.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::rename(&legacy, dest).is_err() && fs::copy(&legacy, dest).is_ok() {
        let _ = fs::remove_file(&legacy);
    }
}

pub fn load(root: &Path) -> Result<Option<Loaded>, String> {
    let Some(path) = session_path(root) else {
        return Ok(None);
    };
    migrate_legacy(&path);
    if !path.is_file() {
        return Ok(None);
    }
    load_at(&path, root)
}

/// Open the existing session or create a new header at the workspace path.
pub fn open(root: &Path) -> Result<Session, String> {
    let path = session_path(root).ok_or_else(|| "config directory is unavailable".to_string())?;
    migrate_legacy(&path);
    open_at(&path, root)
}

pub fn search(root: &Path, query: &str) -> Result<Vec<SearchHit>, String> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Err("search query is empty".to_string());
    }
    let mut paths = Vec::new();
    if let Some(path) = session_path(root).filter(|path| path.is_file()) {
        paths.push(path);
    }
    for archive in archives(root)? {
        paths.push(archive.path);
    }
    let mut hits = Vec::new();
    for path in paths {
        let source = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        for mut hit in search_file(&path, &query)? {
            hit.source = source.clone();
            hits.push(hit);
            if hits.len() >= 100 {
                return Ok(hits);
            }
        }
    }
    Ok(hits)
}

pub(crate) fn search_file(path: &Path, query: &str) -> Result<Vec<SearchHit>, String> {
    let entries = read_entries(path)?;
    let mut hits = Vec::new();
    for entry in entries {
        let (role, text) = match entry.kind.as_str() {
            "message" => {
                let Some(message) = entry.message.as_ref() else {
                    continue;
                };
                (
                    message
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("message")
                        .to_string(),
                    message_text(message),
                )
            }
            "compaction" => ("compaction".to_string(), entry.summary.unwrap_or_default()),
            "snapshot" => {
                for message in entry.messages.unwrap_or_default() {
                    let role = message
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("message")
                        .to_string();
                    let text = message_text(&message);
                    if text.to_lowercase().contains(query) {
                        hits.push(SearchHit {
                            source: String::new(),
                            role,
                            snippet: snippet_text(&text),
                        });
                        if hits.len() >= 100 {
                            return Ok(hits);
                        }
                    }
                }
                continue;
            }
            _ => continue,
        };
        if text.to_lowercase().contains(query) {
            hits.push(SearchHit {
                source: String::new(),
                role,
                snippet: snippet_text(&text),
            });
            if hits.len() >= 100 {
                return Ok(hits);
            }
        }
    }
    Ok(hits)
}

pub(crate) fn message_text(message: &Value) -> String {
    let mut text = match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let arguments = call
                .pointer("/function/arguments")
                .and_then(Value::as_str)
                .unwrap_or_default();
            text.push_str(&format!(" {name} {arguments}"));
        }
    }
    text
}

pub(crate) fn snippet_text(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
        .chars()
        .take(160)
        .collect()
}

pub fn archives(root: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let Some(dir) = crate::config::ai_workspace_dir(root) else {
        return Err("workspace directory is unavailable".to_string());
    };
    Ok(archives_in(&dir))
}

pub(crate) fn archives_in(dir: &Path) -> Vec<ArchiveEntry> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut archives = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".jsonl.archive"))
        {
            continue;
        }
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        archives.push(ArchiveEntry {
            path,
            modified: metadata.modified().unwrap_or(UNIX_EPOCH),
            bytes: metadata.len(),
        });
    }
    archives.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| right.path.cmp(&left.path))
    });
    archives.truncate(100);
    archives
}

/// Read the active branch of an external JSONL session for import.
pub fn import_messages(path: &Path) -> Result<Vec<Value>, String> {
    let metadata = fs::metadata(path).map_err(|error| format!("session read: {error}"))?;
    if metadata.len() > 8 << 20 {
        return Err("session file is larger than 8 MiB".to_string());
    }
    let entries = read_entries(path)?;
    let Some(leaf) = entries.last().map(|entry| entry.id.clone()) else {
        return Err("session has no entries".to_string());
    };
    let messages = replay(&path_entries(&entries, &leaf));
    if messages.is_empty() {
        return Err("session has no messages".to_string());
    }
    if messages.len() > 2_000 {
        return Err("session has more than 2000 messages".to_string());
    }
    let chars: usize = messages
        .iter()
        .map(|message| message.to_string().chars().count())
        .sum();
    if chars > 1_000_000 {
        return Err("session messages exceed 1 MB of text".to_string());
    }
    Ok(messages)
}

pub fn remove(root: &Path) {
    if let Some(path) = session_path(root) {
        remove_at(&path);
    }
}

fn remove_at(path: &Path) {
    let _ = fs::remove_file(path);
}

fn open_at(path: &Path, root: &Path) -> Result<Session, String> {
    if path.is_file() {
        match load_at(path, root) {
            Ok(Some(loaded)) => return Ok(loaded.session),
            Ok(None) => {}
            Err(_) => {
                // Keep the damaged file for inspection and start a clean one.
                let corrupt = path.with_extension("jsonl.corrupt");
                let _ = fs::rename(path, corrupt);
            }
        }
    }
    create_header(path, root)?;
    Ok(Session {
        path: path.to_path_buf(),
        last_id: None,
        next_id: 1,
    })
}

fn create_header(path: &Path, root: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("session dir: {error}"))?;
    }
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("session header: {error}"))?;
    let header = header_value(root);
    let line = serde_json::to_string(&header).map_err(|error| error.to_string())?;
    file.write_all(line.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_data())
        .map_err(|error| format!("session header: {error}"))
}

fn header_value(root: &Path) -> Value {
    json!({
        "type": "session",
        "version": VERSION,
        "id": unique_id(),
        "timestamp": unix_seconds(),
        "cwd": root.display().to_string()
    })
}

fn read_entries(path: &Path) -> Result<Vec<RawEntry>, String> {
    let file = fs::File::open(path).map_err(|error| format!("session read: {error}"))?;
    let mut header = false;
    let mut entries: Vec<RawEntry> = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = match line {
            Ok(line) => line,
            // A truncated final line is the normal crash shape.
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            // Ignore a partial tail; earlier entries remain valid.
            continue;
        };
        if !header {
            if value.get("type").and_then(Value::as_str) != Some("session") {
                return Err("session file has no header".to_string());
            }
            header = true;
            continue;
        }
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            continue;
        };
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        entries.push(RawEntry {
            id: id.to_string(),
            parent: value
                .get("parentId")
                .and_then(Value::as_str)
                .map(str::to_string),
            kind: kind.to_string(),
            message: value.get("message").cloned(),
            summary: value
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_string),
            messages: value.get("messages").and_then(Value::as_array).cloned(),
            target: value
                .get("targetId")
                .and_then(Value::as_str)
                .map(str::to_string),
            text: value
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }
    if !header {
        return Err("session file has no header".to_string());
    }
    Ok(entries)
}

fn path_entries<'a>(entries: &'a [RawEntry], leaf: &str) -> Vec<&'a RawEntry> {
    let by_id: HashMap<&str, &RawEntry> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let mut path = Vec::new();
    let mut cursor = Some(leaf);
    while let Some(id) = cursor {
        let Some(entry) = by_id.get(id) else {
            break;
        };
        path.push(*entry);
        cursor = entry.parent.as_deref();
    }
    path.reverse();
    path
}

fn replay(path: &[&RawEntry]) -> Vec<Value> {
    let mut messages = Vec::new();
    for entry in path {
        match entry.kind.as_str() {
            "message" => {
                if let Some(message) = &entry.message {
                    messages.push(message.clone());
                }
            }
            "compaction" => {
                messages.clear();
                if let Some(summary) = entry.summary.as_deref().filter(|text| !text.is_empty()) {
                    messages.push(json!({
                        "role": "user",
                        "content": format!("<conversation_summary>\n{summary}\n</conversation_summary>")
                    }));
                }
            }
            "snapshot" => {
                if let Some(snapshot) = &entry.messages {
                    messages = snapshot.clone();
                }
            }
            _ => {}
        }
    }
    messages
}

fn load_at(path: &Path, _root: &Path) -> Result<Option<Loaded>, String> {
    let entries = read_entries(path)?;
    let Some(leaf) = entries.last().map(|entry| entry.id.clone()) else {
        return Ok(Some(Loaded {
            session: Session {
                path: path.to_path_buf(),
                last_id: None,
                next_id: 1,
            },
            messages: Vec::new(),
        }));
    };
    let messages = replay(&path_entries(&entries, &leaf));
    let next_id = entries.len() as u64 + 1;
    Ok(Some(Loaded {
        session: Session {
            path: path.to_path_buf(),
            last_id: Some(leaf),
            next_id,
        },
        messages,
    }))
}

fn preview(message: &Value) -> String {
    let mut text = match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    if text.trim().is_empty()
        && let Some(calls) = message.get("tool_calls").and_then(Value::as_array)
    {
        text = calls
            .iter()
            .filter_map(|call| call.pointer("/function/name").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(", ");
    }
    let text = text.replace(['\n', '\r'], " ");
    text.chars().take(80).collect()
}

impl Session {
    pub fn info(&self) -> Result<SessionInfo, String> {
        let entries = read_entries(&self.path)?;
        let messages = entries
            .last()
            .map(|leaf| replay(&path_entries(&entries, &leaf.id)).len())
            .unwrap_or(0);
        Ok(SessionInfo {
            path: self.path.clone(),
            entries: entries.len(),
            messages,
            labels: entries.iter().filter(|entry| entry.kind == "label").count(),
            compactions: entries
                .iter()
                .filter(|entry| entry.kind == "compaction")
                .count(),
            bytes: fs::metadata(&self.path).map(|meta| meta.len()).unwrap_or(0),
        })
    }

    pub fn last_id(&self) -> Option<&str> {
        self.last_id.as_deref()
    }

    pub fn append_message(&mut self, message: &Value) -> Result<(), String> {
        self.append("message", json!({"message": message}))
    }

    pub fn branches(&self) -> Result<Vec<BranchEntry>, String> {
        let entries = read_entries(&self.path)?;
        let mut labels = HashMap::new();
        for entry in &entries {
            if entry.kind != "label" {
                continue;
            }
            let Some(target) = entry.target.as_deref() else {
                continue;
            };
            match entry.text.as_deref().map(str::trim) {
                Some("") | None => {
                    labels.remove(target);
                }
                Some(text) => {
                    labels.insert(target.to_string(), text.to_string());
                }
            }
        }
        let parents: HashMap<&str, &RawEntry> = entries
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        Ok(entries
            .iter()
            .filter_map(|entry| {
                if entry.kind != "message" {
                    return None;
                }
                let message = entry.message.as_ref()?;
                let mut depth = 0;
                let mut parent = entry.parent.as_deref();
                while let Some(id) = parent {
                    let Some(next) = parents.get(id) else {
                        break;
                    };
                    if next.kind == "message" {
                        depth += 1;
                    }
                    parent = next.parent.as_deref();
                }
                Some(BranchEntry {
                    id: entry.id.clone(),
                    role: message
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("message")
                        .to_string(),
                    preview: preview(message),
                    label: labels.get(&entry.id).cloned(),
                    depth,
                })
            })
            .take(200)
            .collect())
    }

    /// Copy the active JSONL log to a workspace path for sharing.
    pub fn export(&self, dest: &Path) -> Result<(), String> {
        let bytes = fs::read(&self.path).map_err(|error| format!("session read: {error}"))?;
        crate::editor::document::write_atomic(dest, &bytes)
            .map_err(|error| format!("session export: {error}"))
    }

    /// Replace the active log with an archive, preserving the current log as
    /// another archive. The returned messages are the restored active branch.
    pub fn restore_archive(&mut self, root: &Path, source: &Path) -> Result<Vec<Value>, String> {
        let Some(parent) = self.path.parent() else {
            return Err("session path has no parent".to_string());
        };
        if source.parent() != Some(parent)
            || !source
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".jsonl.archive"))
        {
            return Err("archive must be in the workspace session directory".to_string());
        }
        let entries = read_entries(source)?;
        if entries.is_empty() {
            return Err("archive has no entries".to_string());
        }
        let bytes = fs::read(source).map_err(|error| format!("read archive: {error}"))?;
        let temp = self.path.with_extension("jsonl.restore");
        crate::editor::document::write_atomic(&temp, &bytes)
            .map_err(|error| format!("stage archive: {error}"))?;
        let current = next_archive_path(&self.path);
        if let Err(error) = fs::rename(&self.path, &current) {
            let _ = fs::remove_file(&temp);
            return Err(format!("archive current session: {error}"));
        }
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::rename(&current, &self.path);
            let _ = fs::remove_file(&temp);
            return Err(format!("install archive: {error}"));
        }
        let loaded =
            load_at(&self.path, root)?.ok_or_else(|| "archive did not load".to_string())?;
        let messages = loaded.messages;
        *self = loaded.session;
        Ok(messages)
    }

    /// Rotate the active session into a one-snapshot file and archive the old
    /// append-only log, including branches and labels. The active conversation
    /// is preserved.
    pub fn rotate(&mut self, root: &Path) -> Result<PathBuf, String> {
        let entries = read_entries(&self.path)?;
        let Some(leaf) = entries.last().map(|entry| entry.id.clone()) else {
            return Err("no session entries to rotate".to_string());
        };
        let messages = replay(&path_entries(&entries, &leaf));
        let archive = next_archive_path(&self.path);
        let temp = self.path.with_extension("jsonl.rotate");
        let snapshot = json!({
            "type": "snapshot",
            "id": "00000001",
            "parentId": null,
            "messages": messages
        });
        let content = format!(
            "{}
{}
",
            serde_json::to_string(&header_value(root)).map_err(|error| error.to_string())?,
            serde_json::to_string(&snapshot).map_err(|error| error.to_string())?
        );
        crate::editor::document::write_atomic(&temp, content.as_bytes())
            .map_err(|error| format!("write rotated session: {error}"))?;
        if let Err(error) = fs::rename(&self.path, &archive) {
            let _ = fs::remove_file(&temp);
            return Err(format!("archive session: {error}"));
        }
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::rename(&archive, &self.path);
            let _ = fs::remove_file(&temp);
            return Err(format!("install rotated session: {error}"));
        }
        self.last_id = Some("00000001".to_string());
        self.next_id = 2;
        Ok(archive)
    }

    pub fn label_current(&mut self, text: &str) -> Result<(), String> {
        let entries = read_entries(&self.path)?;
        let Some(target) = entries
            .iter()
            .rev()
            .find(|entry| entry.kind != "label")
            .map(|entry| entry.id.clone())
        else {
            return Err("no conversation entry to label".to_string());
        };
        let text: String = text
            .replace(['\n', '\r'], " ")
            .trim()
            .chars()
            .take(80)
            .collect();
        self.append("label", json!({"targetId": target, "text": text}))?;
        Ok(())
    }

    /// Messages before the fork plus the current branch's messages after it.
    /// This does not mutate the active leaf.
    pub fn fork_plan(&self, entry_id: &str) -> Result<ForkPlan, String> {
        let entries = read_entries(&self.path)?;
        if !entries.iter().any(|entry| entry.id == entry_id) {
            return Err(format!("session entry {entry_id} not found"));
        }
        let messages = replay(&path_entries(&entries, entry_id));
        let abandoned = match entries.last() {
            Some(leaf) => {
                let current = path_entries(&entries, &leaf.id);
                match current.iter().position(|entry| entry.id == entry_id) {
                    Some(position) => replay(&current[position + 1..]),
                    // Selected entry belongs to another branch: the whole
                    // current path is abandoned.
                    None => replay(&current),
                }
            }
            None => Vec::new(),
        };
        Ok(ForkPlan {
            messages,
            abandoned,
        })
    }

    /// Move the active leaf to an existing entry and return the path up to it.
    /// New messages append after that entry, so the old continuation remains in
    /// the file but stops being the active branch.
    pub fn fork(&mut self, entry_id: &str) -> Result<Vec<Value>, String> {
        let plan = self.fork_plan(entry_id)?;
        self.last_id = Some(entry_id.to_string());
        Ok(plan.messages)
    }

    /// Append a message whose parent is an older entry; used to branch without
    /// rewriting the file.
    #[cfg(test)]
    pub fn append_message_to(
        &mut self,
        parent: Option<&str>,
        message: &Value,
    ) -> Result<(), String> {
        self.append_with_parent(
            "message",
            json!({"message": message}),
            parent.map(str::to_string),
        )
    }

    pub fn compact(&mut self, summary: &str, dropped: usize) -> Result<(), String> {
        self.append(
            "compaction",
            json!({"summary": summary, "dropped": dropped}),
        )
    }

    /// Append messages that grew at the end. A conversation that shrank without
    /// a compaction entry is stored as one snapshot entry.
    pub fn sync(&mut self, conversation: &[Value], appended: &mut usize) -> Result<(), String> {
        if *appended <= conversation.len() {
            for message in &conversation[*appended..] {
                self.append_message(message)?;
                *appended += 1;
            }
            return Ok(());
        }
        self.append("snapshot", json!({"messages": conversation}))?;
        *appended = conversation.len();
        Ok(())
    }

    fn append(&mut self, kind: &str, payload: Value) -> Result<(), String> {
        self.append_with_parent(kind, payload, self.last_id.clone())
    }

    fn append_with_parent(
        &mut self,
        kind: &str,
        mut payload: Value,
        parent: Option<String>,
    ) -> Result<(), String> {
        let id = format!("{:08x}", self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        payload["type"] = Value::String(kind.to_string());
        payload["id"] = Value::String(id.clone());
        payload["parentId"] = parent.map(Value::String).unwrap_or(Value::Null);
        append_line(&self.path, &payload)?;
        self.last_id = Some(id);
        Ok(())
    }
}

fn append_line(path: &Path, value: &Value) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("session append: {error}"))?;
    let line = serde_json::to_string(value).map_err(|error| error.to_string())?;
    file.write_all(line.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_data())
        .map_err(|error| format!("session append: {error}"))
}

fn unique_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    format!("{nanos:032x}")
}

fn next_archive_path(path: &Path) -> PathBuf {
    let millis = unix_millis();
    let mut archive = path.with_file_name(format!("session-{millis}.jsonl.archive"));
    let mut suffix = 1u32;
    while archive.exists() {
        archive = path.with_file_name(format!("session-{millis}-{suffix}.jsonl.archive"));
        suffix = suffix.saturating_add(1);
    }
    archive
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default()
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("i3-session-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn compaction_replays_as_user_context() {
        let dir = temp_dir("compaction");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"old"}))
            .expect("message");
        session
            .append_message(&json!({"role":"assistant","content":"answer"}))
            .expect("message");
        session
            .compact("The user asked about old.", 2)
            .expect("compact");
        session
            .append_message(&json!({"role":"user","content":"new"}))
            .expect("message");

        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[0]["role"], "user");
        assert!(
            loaded.messages[0]["content"]
                .as_str()
                .is_some_and(|text| text.contains("<conversation_summary>")),
            "{:?}",
            loaded.messages
        );
        assert_eq!(loaded.messages[1]["content"], "new");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_last_branch_wins() {
        let dir = temp_dir("branch");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        let root = session.last_id.clone().expect("root id");
        session
            .append_message(&json!({"role":"assistant","content":"main"}))
            .expect("main");
        session
            .append_message_to(Some(&root), &json!({"role":"assistant","content":"branch"}))
            .expect("branch");

        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[0]["content"], "root");
        assert_eq!(loaded.messages[1]["content"], "branch");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn sync_appends_new_messages_and_snapshots_a_shrink() {
        let dir = temp_dir("sync");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        let mut appended = 0;
        let first = vec![
            json!({"role":"user","content":"one"}),
            json!({"role":"assistant","content":"two"}),
        ];
        session.sync(&first, &mut appended).expect("sync");
        assert_eq!(appended, 2);

        let grown = vec![
            first[0].clone(),
            first[1].clone(),
            json!({"role":"user","content":"three"}),
        ];
        session.sync(&grown, &mut appended).expect("sync");
        assert_eq!(appended, 3);
        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 3);

        // A rewrite that bypassed compaction falls back to one snapshot entry.
        let shrunk = vec![json!({"role":"user","content":"replacement"})];
        let mut stale = 3;
        session.sync(&shrunk, &mut stale).expect("snapshot");
        assert_eq!(stale, 1);
        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0]["content"], "replacement");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn fork_moves_the_leaf_and_new_messages_continue_from_it() {
        let dir = temp_dir("fork");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        let root = session.last_id.clone().expect("root id");
        session
            .append_message(&json!({"role":"assistant","content":"main"}))
            .expect("main");

        let messages = session.fork(&root).expect("fork");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"], "root");
        session
            .append_message(&json!({"role":"assistant","content":"new branch"}))
            .expect("branch");

        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[0]["content"], "root");
        assert_eq!(loaded.messages[1]["content"], "new branch");
        let branches = session.branches().expect("branches");
        assert!(
            branches.iter().any(|entry| entry.id == root),
            "{branches:?}"
        );
        assert!(
            branches.iter().any(|entry| entry.preview == "main"),
            "{branches:?}"
        );
        assert!(
            branches.iter().any(|entry| entry.preview == "new branch"),
            "{branches:?}"
        );
        let root_entry = branches
            .iter()
            .find(|entry| entry.id == root)
            .expect("root entry");
        assert_eq!(root_entry.depth, 0);
        assert_eq!(
            branches
                .iter()
                .find(|entry| entry.preview == "main")
                .expect("main entry")
                .depth,
            1
        );
        assert_eq!(
            branches
                .iter()
                .find(|entry| entry.preview == "new branch")
                .expect("branch entry")
                .depth,
            1
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn labels_attach_to_entries_and_the_latest_wins() {
        let dir = temp_dir("labels");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        let root = session.last_id.clone().expect("root id");
        session.label_current("first label\n").expect("label");
        session.label_current("latest label").expect("label");
        let branches = session.branches().expect("branches");
        let entry = branches
            .iter()
            .find(|entry| entry.id == root)
            .expect("root entry");
        assert_eq!(entry.label.as_deref(), Some("latest label"));
        session.label_current("").expect("clear");
        let branches = session.branches().expect("branches");
        let entry = branches
            .iter()
            .find(|entry| entry.id == root)
            .expect("root");
        assert!(entry.label.is_none());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn rotation_archives_the_old_log_and_keeps_the_active_conversation() {
        let dir = temp_dir("rotate");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        session
            .append_message(&json!({"role":"assistant","content":"answer"}))
            .expect("answer");
        let archive = session.rotate(&dir).expect("rotate");
        assert!(archive.is_file(), "{}", archive.display());
        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[0]["content"], "root");
        assert_eq!(loaded.messages[1]["content"], "answer");

        let mut session = loaded.session;
        session
            .append_message(&json!({"role":"user","content":"after"}))
            .expect("after");
        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 3);
        assert_eq!(loaded.messages[2]["content"], "after");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn search_file_finds_message_text_and_tool_arguments() {
        let dir = temp_dir("search");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"find the needle"}))
            .expect("message");
        session
            .append_message(&json!({"role":"assistant","content":null,"tool_calls":[{"id":"1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"needle.rs\"}"}}]}))
            .expect("call");
        let hits = search_file(&path, "needle").expect("search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].role, "user");
        assert!(hits[0].snippet.contains("needle"));
        assert_eq!(hits[1].role, "assistant");
        assert!(hits[1].snippet.contains("needle.rs"));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn info_counts_entries_messages_labels_and_compactions() {
        let dir = temp_dir("info");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        session.label_current("first").expect("label");
        session.compact("summary", 1).expect("compact");
        let info = session.info().expect("info");
        assert_eq!(info.entries, 3);
        assert_eq!(info.messages, 1);
        assert_eq!(info.labels, 1);
        assert_eq!(info.compactions, 1);
        assert!(info.bytes > 0);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn export_and_import_round_trip_the_active_branch() {
        let dir = temp_dir("export");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        session
            .append_message(&json!({"role":"assistant","content":"answer"}))
            .expect("answer");
        let exported = dir.join("shared.jsonl");
        session.export(&exported).expect("export");
        let messages = import_messages(&exported).expect("import");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"], "root");
        assert_eq!(messages[1]["content"], "answer");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn restore_archive_replaces_the_active_branch_and_keeps_both_logs() {
        let dir = temp_dir("restore");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        session
            .append_message(&json!({"role":"assistant","content":"answer"}))
            .expect("answer");
        let archive = session.rotate(&dir).expect("rotate");
        session
            .append_message(&json!({"role":"user","content":"after"}))
            .expect("after");
        assert_eq!(archives_in(&dir).len(), 1);

        let messages = session.restore_archive(&dir, &archive).expect("restore");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"], "root");
        assert_eq!(messages[1]["content"], "answer");
        assert_eq!(archives_in(&dir).len(), 2, "current log is archived");
        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 2);

        let mut session = loaded.session;
        session
            .append_message(&json!({"role":"user","content":"new"}))
            .expect("new");
        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 3);
        assert_eq!(loaded.messages[2]["content"], "new");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn fork_plan_reports_the_abandoned_branch() {
        let dir = temp_dir("fork-plan");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"root"}))
            .expect("root");
        let root = session.last_id.clone().expect("root id");
        session
            .append_message(&json!({"role":"assistant","content":"main"}))
            .expect("main");
        let main = session.last_id.clone().expect("main id");
        let plan = session.fork_plan(&root).expect("plan");
        assert_eq!(plan.messages.len(), 1);
        assert_eq!(plan.messages[0]["content"], "root");
        assert_eq!(plan.abandoned.len(), 1);
        assert_eq!(plan.abandoned[0]["content"], "main");
        assert_eq!(
            session.last_id(),
            Some(main.as_str()),
            "plan must not move the leaf"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_truncated_tail_does_not_lose_earlier_entries() {
        let dir = temp_dir("truncated");
        let path = dir.join(FILE);
        let mut session = open_at(&path, &dir).expect("open");
        session
            .append_message(&json!({"role":"user","content":"kept"}))
            .expect("message");
        let mut file = OpenOptions::new().append(true).open(&path).expect("append");
        file.write_all(b"{\"type\":\"message\",\"id\":")
            .expect("tail");
        drop(file);

        let loaded = load_at(&path, &dir).expect("load").expect("session");
        assert_eq!(loaded.messages.len(), 1);
        assert_eq!(loaded.messages[0]["content"], "kept");
        fs::remove_dir_all(dir).ok();
    }
}
