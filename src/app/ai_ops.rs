//! AI panel input, bounded MCP tool loop, and transcript.

use nucleo::pattern::{CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher};
use ratatui::crossterm::event::KeyCode;
use serde_json::{Value, json};

use crate::command::Command;
use crate::error::Result;
use crate::input::{KeyCombo, PromptKind, PromptState};
use crate::mcp::ToolContent;
use crate::state::{AiToolCall, AiWaiting, HelpView, InputMode, MentionPopup};

use super::App;

/// Events from a code-mode worker thread.
pub(crate) enum CodeEvent {
    Log(String),
    Policy {
        server: String,
        tool: String,
        capability: String,
        target: String,
        arguments: Value,
        reply: std::sync::mpsc::SyncSender<crate::ai::codemode::Permission>,
    },
    /// A host-answered tool call; the worker blocks until the reply lands.
    Host {
        tool: String,
        arguments: Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    },
    /// An MCP tool call; answered when the server replies.
    Mcp {
        call_id: String,
        server: String,
        tool: String,
        arguments: Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    },
    Finished(Box<FinishedCode>),
}

pub(crate) struct FinishedCode {
    pub(crate) execution: crate::ai::codemode::Execution,
    pub(crate) outcome: crate::ai::codemode::Outcome,
    pub(crate) effects: crate::ai::codemode::Effects,
}

pub(crate) struct CodeTask {
    pub(crate) receiver: std::sync::mpsc::Receiver<CodeEvent>,
    pub(crate) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) origin: crate::ai::codemode::Origin,
    pub(crate) cancelled: bool,
}

const CODE_PAUSE_TTL_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_MENTIONS: usize = 8;
const MAX_MENTION_SUGGESTIONS: usize = 8;
const IDLE_COMPACT_PERCENT: usize = 75;

/// Fixed harness instructions; workspace rules are appended when enabled.
const BASE_SYSTEM_PROMPT: &str = "\
You are a coding assistant inside i3-editor, a terminal editor.
Use the provided tools to inspect the workspace; read before writing and keep
edits scoped to the user's request. For questions about the project, inspect
it first: native__list_dir shows the tree, native__search finds text, and
native__read_file reads a file. Tool calls can be denied: never claim a
tool ran unless its result is present. Writes and destructive tools require
explicit user approval. Stay inside the workspace root.
For multi-step work, keep the pinned TODO list current with native__todo; send the full list on every update.";

fn append_instruction_block(
    prompt: &mut String,
    tag: &str,
    rules: &crate::ai::rules::WorkspaceRules,
) {
    let source = rules
        .source
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().replace('"', ""))
        .unwrap_or_else(|| "workspace".to_string());
    append_named_block(prompt, tag, &source, &rules.text);
}

fn append_named_block(prompt: &mut String, tag: &str, source: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let source = source.replace('"', "");
    prompt.push_str(&format!(
        "\n\n<{tag} source=\"{source}\">\n{text}\n</{tag}>"
    ));
}

impl App {
    pub(crate) fn open_ai(&mut self) {
        self.state.ai.visible = true;
        self.state.ai.focused = true;
        if self.state.ai.entries.is_empty() {
            self.state
                .ai
                .entries
                .push("AI assistant. Type a question below.".to_string());
        }
        self.prime_ai_tools();
        self.dirty = true;
    }

    /// Offer only `native__code` among native tools so a script composes them.
    pub(crate) fn toggle_ai_code_only(&mut self) {
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        let enabled = !self.state.config.ai.code_only;
        self.state.config.ai.code_only = enabled;
        let saved = self.state.config_path.clone().map_or(Ok(()), |path| {
            crate::config::persist_ai_bool_at(&path, "code_only", enabled)
        });
        self.state.ai.entries.push(format!(
            "[tools] native tools: {}",
            if enabled { "code only" } else { "all offered" }
        ));
        let state = if enabled { "code only" } else { "all offered" };
        match saved {
            Ok(()) => self.notify(format!("native tools: {state}")),
            Err(error) => self.notify(format!(
                "native tools: {state} (applied in memory; config.toml not saved: {error})"
            )),
        }
        self.dirty = true;
    }

    pub(crate) fn toggle_ai_plan(&mut self) {
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        self.state.ai.plan_mode = !self.state.ai.plan_mode;
        let state = if self.state.ai.plan_mode { "on" } else { "off" };
        self.state
            .ai
            .entries
            .push(format!("[plan] read-only planning mode {state}"));
        self.notify(format!("read-only planning mode {state}"));
        self.dirty = true;
    }

    pub(crate) fn toggle_ai_panel(&mut self) {
        if self.state.ai.visible {
            self.state.ai.visible = false;
            self.state.ai.focused = false;
            self.state.ai.fullscreen = false;
            self.state.ai.mention = None;
        } else {
            self.open_ai();
        }
        self.dirty = true;
    }

    /// Stop every model, verification, subagent, and objective task.
    fn cancel_running_tasks(&mut self) {
        if let Some(task) = self.ai_task.take() {
            task.cancel();
        }
        if let Some(task) = self.ai_stream.take() {
            task.cancel();
        }
        self.ai_streamed = false;
        if let Some(task) = self.native_check.take() {
            task.cancel();
        }
        if let Some(task) = self.native_verify.take() {
            task.cancel();
        }
        if let Some(task) = self.native_git_commit.take() {
            task.cancel();
        }
        self.code_git_commit_reply = None;
        self.code_verify_reply = None;
        if let Some(task) = self.native_subagent.take() {
            task.cancel();
        }
        self.code_subagent_reply = None;
        if let Some(batch) = self.native_tasks.take() {
            for task in batch.tasks {
                task.cancel();
            }
        }
        self.code_tasks_reply = None;
        self.code_mcp_wait = None;
        if let Some(batch) = self.objective_batch.take() {
            for (_, task) in batch.tasks {
                task.cancel();
            }
            self.objectives.reset_running();
            self.save_objectives();
        }
    }

    /// Stop a running or paused script and close its tool call.
    fn cancel_code_run(&mut self) {
        let task_origin = self.code_task.as_ref().map(|task| task.origin);
        if let Some(task) = self.code_task.as_mut() {
            task.cancelled = true;
            task.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.code_mcp.clear();
        self.code_mcp_wait = None;
        if task_origin == Some(crate::ai::codemode::Origin::User) {
            self.state.ai.entries.push("[code] cancelled".to_string());
        }
        if let Some(execution) = self.state.ai.code_run.take() {
            self.clear_stored_code();
            self.record_code_rollback(&execution);
            self.record_code_history(&execution, "cancelled");
            let waiting = AiWaiting {
                id: execution.id.clone(),
                server: crate::native::SERVER.to_string(),
                tool: "code".to_string(),
                capability: "read-only".to_string(),
            };
            super::audit::result(&self.state, &waiting, "cancelled", None);
            let content = "Tool call cancelled.";
            if execution.origin == crate::ai::codemode::Origin::Model {
                self.state.ai.conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": execution.id.clone(),
                    "content": content,
                    "is_error": true
                }));
                self.plugin_tool_result(
                    &execution.id,
                    crate::native::SERVER,
                    "code",
                    true,
                    content.chars().count(),
                );
            } else {
                self.state.ai.entries.push("[code] cancelled".to_string());
            }
        }
    }

    pub(crate) fn clear_ai(&mut self) {
        if self.ai_task.is_some()
            || self.ai_stream.is_some()
            || self.state.ai.waiting.is_some()
            || self.state.ai.queued_question.is_some()
            || !self.state.ai.pending.is_empty()
            || self.state.ai.code_run.is_some()
            || self.code_task.is_some()
        {
            self.notify("cancel the active AI turn before clearing");
            return;
        }
        self.state.ai.entries.clear();
        self.state
            .ai
            .entries
            .push("AI conversation cleared.".to_string());
        self.clear_ai_tool_previews();
        self.state.ai.conversation.clear();
        self.state.ai.session_grants.clear();
        self.clear_stored_code();
        self.state.ai.checkpoint = None;
        self.state.ai.input.clear();
        self.state.ai.cursor = 0;
        self.state.ai.scroll = 0;
        self.state.ai.scroll_x = 0;
        self.state.ai.follow = true;
        self.state.ai.last_prompt_tokens = 0;
        self.state.ai.rounds = 0;
        self.ai_compacted = false;
        self.ai_compact_dropped = None;
        self.ai_compact_manual = false;
        self.state.ai.tool_map.clear();
        self.state.ai.attachments.clear();
        self.state.ai.todo = crate::todo::TodoList::default();
        self.remove_ai_history();
        self.dirty = true;
    }

    pub(crate) fn new_ai_context(&mut self) {
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        if self.state.config.ai.persist_history {
            self.sync_ai_session();
            let root = self.state.explorer.root.clone();
            let has_entries = self
                .ai_session
                .as_ref()
                .and_then(|session| session.last_id())
                .is_some();
            if has_entries {
                let archived = match self.ai_session.as_mut() {
                    Some(session) => session.rotate(&root),
                    None => Err("AI session is unavailable".to_string()),
                };
                if let Err(error) = archived {
                    self.notify(format!("AI context not archived: {error}"));
                    return;
                }
            }
        }
        self.clear_ai();
        self.state
            .ai
            .entries
            .push("[session] new context".to_string());
        self.notify("new AI context ready");
        self.dirty = true;
    }

    pub(crate) fn copy_ai_transcript(&mut self) {
        let text = self.state.ai.entries.join("\n");
        if text.is_empty() {
            self.notify("AI transcript is empty");
            return;
        }
        self.copy_to_clipboard(&text, "AI transcript");
    }

    /// Copy the newest assistant reply text, skipping tool-call-only replies.
    pub(crate) fn copy_ai_response(&mut self) {
        let text = self.state.ai.conversation.iter().rev().find_map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            let content = message.get("content").and_then(Value::as_str)?;
            (!content.trim().is_empty()).then(|| content.to_string())
        });
        let Some(text) = text else {
            self.notify("no AI response to copy");
            return;
        };
        self.copy_to_clipboard(&text, "AI response");
    }

    fn copy_to_clipboard(&mut self, text: &str, label: &str) {
        self.state.clipboard = text.to_string();
        match crate::clipboard::copy_osc52(text) {
            Some(reason) => self.notify(format!("{label} copied internally ({reason})")),
            None => self.notify(format!("{label} copied")),
        }
    }

    pub(crate) fn resize_ai(&mut self, delta: i16) {
        let width = self.state.config.ai.panel_width as i16 + delta;
        self.state.config.ai.panel_width = width.clamp(15, 40) as u16;
        self.notify(format!(
            "AI panel width: {}%",
            self.state.config.ai.panel_width
        ));
        self.dirty = true;
    }

    pub(crate) fn toggle_ai_fullscreen(&mut self) {
        if !self.state.ai.visible {
            self.open_ai();
        }
        self.state.ai.fullscreen = !self.state.ai.fullscreen;
        if self.state.ai.fullscreen {
            self.state.ai.focused = true;
            self.state.ai.follow = true;
        }
        self.notify(if self.state.ai.fullscreen {
            "AI chat fullscreen"
        } else {
            "AI chat panel restored"
        });
        self.dirty = true;
    }

    /// Keep the newest line visible while output arrives, unless the user has
    /// scrolled away. Runs once per loop iteration, before drawing.
    fn follow_ai_transcript(&mut self) {
        if self.state.ai.visible && self.state.ai.follow {
            let target = crate::ui::ai::max_scroll(&self.state);
            if self.state.ai.scroll != target {
                self.state.ai.scroll = target;
                self.dirty = true;
            }
        }
    }

    pub(crate) fn scroll_ai_horizontal(&mut self, delta: i16) {
        if delta < 0 {
            self.state.ai.scroll_x = self.state.ai.scroll_x.saturating_sub((-delta) as usize);
        } else {
            self.state.ai.scroll_x = self.state.ai.scroll_x.saturating_add(delta as usize);
        }
        self.dirty = true;
    }

    pub(crate) fn handle_ai_key(&mut self, combo: KeyCombo) -> bool {
        if !self.state.ai.visible || !self.state.ai.focused {
            return false;
        }
        if self.handle_ai_global(combo) || self.handle_ai_interrupt(combo) {
            return true;
        }
        if self.state.ai.code_run.is_some() {
            self.handle_code_pause_key(combo);
            return true;
        }
        if self.code_task.is_some() {
            return true;
        }
        if self.state.ai.waiting.is_some() {
            return true;
        }
        if !self.state.ai.pending.is_empty() {
            self.handle_ai_confirmation(combo);
            return true;
        }
        self.handle_ai_edit(combo);
        self.dirty = true;
        true
    }

    fn handle_ai_global(&mut self, combo: KeyCombo) -> bool {
        let Some(command) = self.state.keymap.global.get(&combo).cloned() else {
            return false;
        };
        if !matches!(
            command,
            Command::Palette | Command::AiPanel | Command::AiChat | Command::Quit
        ) {
            return false;
        }
        let result = self.dispatch(command);
        self.finish(result);
        true
    }

    fn handle_ai_interrupt(&mut self, combo: KeyCombo) -> bool {
        if combo.code != KeyCode::Esc
            || (self.ai_task.is_none()
                && self.ai_stream.is_none()
                && self.state.ai.waiting.is_none()
                && self.code_task.is_none())
        {
            return false;
        }
        self.cancel_ai_turn();
        true
    }

    fn handle_ai_confirmation(&mut self, combo: KeyCombo) {
        self.state.ai.follow = true;
        match combo.code {
            KeyCode::Char('y') | KeyCode::Enter => self.allow_ai_tool(),
            KeyCode::Char('A') => self.allow_ai_tool_persistent(),
            KeyCode::Char('a')
                if combo
                    .mods
                    .contains(ratatui::crossterm::event::KeyModifiers::SHIFT) =>
            {
                self.allow_ai_tool_persistent()
            }
            KeyCode::Char('a') => self.allow_ai_tool_for_session(),
            KeyCode::Char('D') => self.allow_ai_folder_persistent(),
            KeyCode::Char('d')
                if combo
                    .mods
                    .contains(ratatui::crossterm::event::KeyModifiers::SHIFT) =>
            {
                self.allow_ai_folder_persistent()
            }
            KeyCode::Char('d') => self.allow_ai_folder_session(),
            KeyCode::Char('n') | KeyCode::Esc => self.deny_ai_tool(),
            _ => {}
        }
    }

    fn handle_ai_edit(&mut self, combo: KeyCombo) {
        if combo
            .mods
            .contains(ratatui::crossterm::event::KeyModifiers::CONTROL)
        {
            match combo.code {
                KeyCode::Left => {
                    self.scroll_ai_horizontal(-4);
                    return;
                }
                KeyCode::Right => {
                    self.scroll_ai_horizontal(4);
                    return;
                }
                KeyCode::Char('c') => {
                    self.copy_ai_response();
                    return;
                }
                _ => {}
            }
        }
        if self.handle_mention_key(combo) {
            return;
        }
        let last = crate::ui::ai::max_scroll(&self.state);
        match combo.code {
            KeyCode::Up => {
                self.state.ai.follow = false;
                self.state.ai.scroll = self.state.ai.scroll.saturating_sub(1);
            }
            KeyCode::Down => {
                self.state.ai.follow = false;
                self.state.ai.scroll = (self.state.ai.scroll + 1).min(last);
            }
            KeyCode::PageUp => {
                self.state.ai.follow = false;
                self.state.ai.scroll = self.state.ai.scroll.saturating_sub(10);
            }
            KeyCode::PageDown => {
                self.state.ai.follow = false;
                self.state.ai.scroll = (self.state.ai.scroll + 10).min(last);
            }
            KeyCode::Home => {
                self.state.ai.follow = false;
                self.state.ai.scroll = 0;
            }
            KeyCode::End => {
                self.state.ai.follow = true;
                self.state.ai.scroll = last;
            }
            _ => self.handle_ai_input(combo),
        }
    }

    fn handle_ai_input(&mut self, combo: KeyCombo) {
        let mut edited = false;
        match combo.code {
            KeyCode::Esc => {
                self.state.ai.mention = None;
                if self.state.ai.fullscreen {
                    self.state.ai.fullscreen = false;
                } else {
                    self.state.ai.focused = false;
                }
            }
            KeyCode::Enter
                if combo.mods.intersects(
                    ratatui::crossterm::event::KeyModifiers::SHIFT
                        | ratatui::crossterm::event::KeyModifiers::ALT,
                ) =>
            {
                insert_ai_char(self, '\n');
                edited = true;
            }
            KeyCode::Char('j')
                if combo
                    .mods
                    .contains(ratatui::crossterm::event::KeyModifiers::CONTROL) =>
            {
                insert_ai_char(self, '\n');
                edited = true;
            }
            KeyCode::Enter => self.submit_panel_input(),
            KeyCode::Backspace => {
                if self.state.ai.cursor > 0 {
                    let byte = char_byte(&self.state.ai.input, self.state.ai.cursor - 1);
                    let next = char_byte(&self.state.ai.input, self.state.ai.cursor);
                    self.state.ai.input.replace_range(byte..next, "");
                    self.state.ai.cursor -= 1;
                    edited = true;
                }
            }
            KeyCode::Delete => {
                let byte = char_byte(&self.state.ai.input, self.state.ai.cursor);
                let next = char_byte(&self.state.ai.input, self.state.ai.cursor + 1);
                if byte < next {
                    self.state.ai.input.replace_range(byte..next, "");
                    edited = true;
                }
            }
            KeyCode::Left => {
                self.state.ai.cursor = self.state.ai.cursor.saturating_sub(1);
                edited = true;
            }
            KeyCode::Right => {
                self.state.ai.cursor =
                    (self.state.ai.cursor + 1).min(self.state.ai.input.chars().count());
                edited = true;
            }
            KeyCode::Char(ch)
                if !combo.mods.intersects(
                    ratatui::crossterm::event::KeyModifiers::CONTROL
                        | ratatui::crossterm::event::KeyModifiers::ALT,
                ) =>
            {
                let byte = char_byte(&self.state.ai.input, self.state.ai.cursor);
                self.state.ai.input.insert(byte, ch);
                self.state.ai.cursor += 1;
                edited = true;
            }
            _ => {}
        }
        if edited {
            self.refresh_mention_popup();
        }
    }

    /// Insert pasted text at the composer cursor.
    pub(crate) fn paste_ai(&mut self, text: &str) {
        let byte = char_byte(&self.state.ai.input, self.state.ai.cursor);
        self.state.ai.input.insert_str(byte, text);
        self.state.ai.cursor += text.chars().count();
        self.refresh_mention_popup();
        self.dirty = true;
    }

    /// Recompute the `@path` token under the composer cursor and its file
    /// suggestions. An active token keeps the popup open even with no matches.
    pub(crate) fn refresh_mention_popup(&mut self) {
        let Some((start, end, query)) = self.mention_token() else {
            self.state.ai.mention = None;
            return;
        };
        if self.state.ai.mention.is_none() {
            let files = self.quick_open_candidates();
            self.state.ai.mention = Some(MentionPopup {
                start,
                end,
                query: String::new(),
                selected: 0,
                candidates: Vec::new(),
                files,
            });
        }
        let Some(popup) = self.state.ai.mention.as_mut() else {
            return;
        };
        popup.start = start;
        popup.end = end;
        if popup.query != query {
            popup.query = query;
            popup.selected = 0;
        }
        popup.refilter();
    }

    fn mention_token(&self) -> Option<(usize, usize, String)> {
        let chars: Vec<char> = self.state.ai.input.chars().collect();
        let cursor = self.state.ai.cursor.min(chars.len());
        let mut index = cursor;
        let mut start = None;
        while index > 0 {
            let ch = chars[index - 1];
            if ch == '@' {
                let before = index.checked_sub(2).map(|before| chars[before]);
                if before.is_none_or(|before| {
                    before.is_whitespace() || matches!(before, '(' | '[' | '{' | '"' | '\'')
                }) {
                    start = Some(index - 1);
                }
                break;
            }
            if mention_delimiter(ch) {
                break;
            }
            index -= 1;
        }
        let at = start?;
        let mut end = at + 1;
        while end < chars.len() && !mention_delimiter(chars[end]) {
            end += 1;
        }
        let mut path_end = end;
        let token: String = chars[at + 1..end].iter().collect();
        if let Some((base, suffix)) = token.rsplit_once(':')
            && parse_mention_range(suffix).is_some()
        {
            path_end = at + 1 + base.chars().count();
        }
        if cursor < at + 1 || cursor > path_end {
            return None;
        }
        let query = chars[at + 1..cursor].iter().collect();
        Some((at + 1, path_end, query))
    }

    fn handle_mention_key(&mut self, combo: KeyCombo) -> bool {
        if self.state.ai.mention.is_none() {
            return false;
        }
        match combo.code {
            KeyCode::Esc => {
                self.state.ai.mention = None;
                true
            }
            KeyCode::Up => {
                if let Some(popup) = self.state.ai.mention.as_mut() {
                    popup.selected = popup.selected.saturating_sub(1);
                }
                true
            }
            KeyCode::Down => {
                if let Some(popup) = self.state.ai.mention.as_mut() {
                    popup.selected =
                        (popup.selected + 1).min(popup.candidates.len().saturating_sub(1));
                }
                true
            }
            KeyCode::Tab if self.mention_has_candidate() => {
                self.accept_mention();
                true
            }
            KeyCode::Tab => false,
            KeyCode::Enter
                if !combo.mods.intersects(
                    ratatui::crossterm::event::KeyModifiers::SHIFT
                        | ratatui::crossterm::event::KeyModifiers::ALT,
                ) && self.mention_has_candidate() =>
            {
                self.accept_mention();
                true
            }
            _ => false,
        }
    }

    fn mention_has_candidate(&self) -> bool {
        self.state
            .ai
            .mention
            .as_ref()
            .is_some_and(|popup| !popup.candidates.is_empty())
    }

    fn accept_mention(&mut self) {
        let Some(popup) = self.state.ai.mention.take() else {
            return;
        };
        let Some(path) = popup.candidates.get(popup.selected).cloned() else {
            return;
        };
        let chars = self.state.ai.input.chars().count();
        let start = popup.start.min(chars);
        let end = popup.end.min(chars);
        if start > end {
            return;
        }
        let start_byte = char_byte(&self.state.ai.input, start);
        let end_byte = char_byte(&self.state.ai.input, end);
        self.state
            .ai
            .input
            .replace_range(start_byte..end_byte, &path);
        self.state.ai.cursor = start + path.chars().count();
        self.dirty = true;
    }

    pub(crate) fn cancel_ai_turn(&mut self) {
        self.record_ai_trace("cancelled", None, None, 0);
        self.ai_branch_pending = None;
        if self
            .state
            .ai
            .entries
            .last()
            .is_some_and(|line| line.starts_with("[branch] summarizing "))
        {
            self.state.ai.entries.pop();
        }
        self.clear_ai_tool_previews();
        self.ai_compact_dropped = None;
        self.ai_compact_manual = false;
        self.ai_compacted = false;
        self.remove_compacting_entry();
        self.cancel_running_tasks();
        self.native_check_output = None;
        self.native_diagnostics = None;
        self.native_lsp = None;
        self.native_mcp = None;
        self.cancel_code_run();
        if let Some(waiting) = self.state.ai.waiting.take() {
            if let Some(mcp) = self.mcp.as_mut() {
                mcp.cancel_tool_call(&waiting.server);
            }
            self.mcp_subscriptions
                .retain(|(server, _)| server != &waiting.server);
            super::audit::result(&self.state, &waiting, "cancelled", None);
            let content = "Tool call cancelled.";
            self.state.ai.conversation.push(json!({
                "role": "tool",
                "tool_call_id": waiting.id.clone(),
                "content": content,
                "is_error": true
            }));
            self.plugin_tool_result(
                &waiting.id,
                &waiting.server,
                &waiting.tool,
                true,
                content.chars().count(),
            );
        }
        let pending: Vec<AiToolCall> = self.state.ai.pending.drain(..).collect();
        for call in pending {
            super::audit::blocked(
                &self.state,
                &call.id,
                &call.server,
                &call.tool,
                &call.arguments,
                "cancelled before execution",
            );
            let content = "Tool call cancelled.";
            self.state.ai.conversation.push(json!({
                "role": "tool",
                "tool_call_id": call.id.clone(),
                "content": content,
                "is_error": true
            }));
            self.plugin_tool_result(
                &call.id,
                &call.server,
                &call.tool,
                true,
                content.chars().count(),
            );
        }
        self.state.ai.busy = false;
        if self.background_agent {
            self.objective_queue = false;
            self.objectives.queue_active = false;
            self.save_objectives();
            self.finish_objective("blocked");
        }
        self.background_agent = false;
        self.state.ai.entries.push("[cancelled]".to_string());
        self.plugin_turn_end("cancelled", 0);
        self.save_ai_history();
        self.dirty = true;
    }

    pub(crate) fn open_ai_background(&mut self) {
        if !self.state.config.ai.background_agents {
            self.notify("enable [ai] background_agents first");
            return;
        }
        if self.background_agent
            || self.state.ai.busy
            || self.ai_task.is_some()
            || self.ai_stream.is_some()
        {
            self.notify("an AI turn is already running");
            return;
        }
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiBackground));
        self.notify("background agent: read-only tools only");
        self.dirty = true;
    }

    pub(crate) fn submit_ai_background(&mut self, prompt: PromptState) {
        let task = prompt.fields.first().cloned().unwrap_or_default();
        self.start_background_task(task);
    }

    fn start_background_task(&mut self, task: String) {
        if task.trim().is_empty() {
            self.notify("background task is empty");
            return;
        }
        self.state.mode = InputMode::Normal;
        self.background_agent = true;
        self.state.ai.visible = false;
        self.state.ai.focused = false;
        self.state
            .ai
            .entries
            .push("[background] started; only read-only tools run automatically".to_string());
        self.start_ai_question(json!(task));
    }

    pub(crate) fn index_ai_context(&mut self) {
        let index = crate::context_index::build(&self.state.explorer.root);
        let count = index.files.len();
        if let Err(error) = crate::context_index::save(&index) {
            self.notify(format!("context index not saved: {error}"));
            return;
        }
        self.notify(format!("context index: {count} files"));
        self.dirty = true;
    }

    pub(crate) fn open_ai_context_files(&mut self) {
        let Some(index) = crate::context_index::load() else {
            self.notify("build the context index first with ai_index_project");
            return;
        };
        let mut prompt = PromptState::new(PromptKind::AiContextFiles);
        prompt.set_candidates(index.files.iter().map(|entry| entry.path.clone()).collect());
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn open_ai_branches(&mut self) {
        if !self.state.config.ai.persist_history {
            self.notify("enable persist_history to fork a conversation");
            return;
        }
        if self.ai_task.is_some()
            || self.ai_stream.is_some()
            || self.state.ai.busy
            || self.state.ai.waiting.is_some()
            || !self.state.ai.pending.is_empty()
        {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        self.ensure_ai_session();
        let branches = match self.ai_session.as_ref() {
            Some(session) => session.branches(),
            None => Err("AI session is unavailable".to_string()),
        };
        match branches {
            Ok(branches) if branches.is_empty() => {
                self.notify("no persisted conversation entries to fork");
            }
            Ok(branches) => {
                let mut prompt = PromptState::new(PromptKind::AiBranches);
                prompt.set_candidates(
                    branches
                        .iter()
                        .map(|entry| {
                            let label = entry
                                .label
                                .as_deref()
                                .map(|label| format!(" [{label}]"))
                                .unwrap_or_default();
                            format!(
                                "{} {}[{}]{}: {}",
                                entry.id,
                                "  ".repeat(entry.depth.min(20)),
                                entry.role,
                                label,
                                entry.preview
                            )
                        })
                        .collect(),
                );
                self.state.mode = InputMode::Prompt(prompt);
                self.dirty = true;
            }
            Err(error) => self.notify(format!("AI branches unavailable: {error}")),
        }
    }

    pub(crate) fn open_ai_archives(&mut self) {
        if !self.state.config.ai.persist_history {
            self.notify("enable persist_history to restore a session archive");
            return;
        }
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        let root = self.state.explorer.root.clone();
        let archives = crate::ai::session::archives(&root);
        match archives {
            Ok(archives) if archives.is_empty() => {
                self.notify("no archived AI sessions");
            }
            Ok(archives) => {
                let candidates = archives
                    .iter()
                    .filter_map(|entry| {
                        let name = entry.path.file_name()?.to_string_lossy();
                        Some(format!("{name}  {} KiB", entry.bytes / 1024))
                    })
                    .collect();
                let mut prompt = PromptState::new(PromptKind::AiArchive);
                prompt.set_candidates(candidates);
                self.state.mode = InputMode::Prompt(prompt);
                self.dirty = true;
            }
            Err(error) => self.notify(format!("AI archives unavailable: {error}")),
        }
    }

    pub(crate) fn submit_ai_archive(&mut self, prompt: PromptState) {
        let Some(selected) = prompt.selected_candidate().map(str::to_string) else {
            return;
        };
        let Some(name) = selected.split_whitespace().next().map(str::to_string) else {
            return;
        };
        let root = self.state.explorer.root.clone();
        let path = match crate::ai::session::archives(&root) {
            Ok(archives) => archives
                .into_iter()
                .find(|entry| {
                    entry
                        .path
                        .file_name()
                        .is_some_and(|file| file.to_string_lossy() == name)
                })
                .map(|entry| entry.path),
            Err(error) => {
                self.notify(format!("AI archives unavailable: {error}"));
                return;
            }
        };
        let Some(path) = path else {
            self.notify("session archive not found");
            return;
        };
        self.ensure_ai_session();
        self.sync_ai_session();
        let result = match self.ai_session.as_mut() {
            Some(session) => session.restore_archive(&root, &path),
            None => Err("AI session is unavailable".to_string()),
        };
        match result {
            Ok(messages) => {
                self.clear_ai_tool_previews();
                self.state.ai.pending.clear();
                self.state.ai.waiting = None;
                self.state.ai.checkpoint = None;
                self.state.ai.attachments.clear();
                self.state.ai.todo = crate::todo::TodoList::default();
                self.state.ai.busy = false;
                self.state.ai.rounds = 0;
                self.state.ai.last_prompt_tokens = 0;
                self.ai_compacted = false;
                self.ai_compact_dropped = None;
                self.ai_compact_manual = false;
                self.state.ai.conversation = messages;
                self.ai_session_appended = self.state.ai.conversation.len();
                self.state.mode = InputMode::Normal;
                self.state
                    .ai
                    .entries
                    .push(format!("[session] restored {name}"));
                self.save_ai_history();
                self.notify("AI session restored");
            }
            Err(error) => self.notify(format!("AI session not restored: {error}")),
        }
        self.dirty = true;
    }

    pub(crate) fn open_ai_export(&mut self) {
        let mut prompt = PromptState::new(PromptKind::AiExport);
        prompt.set_input("ai-session-export.jsonl");
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn submit_ai_export(&mut self, prompt: PromptState) {
        let raw = prompt.fields.first().cloned().unwrap_or_default();
        if raw.trim().is_empty() {
            self.notify("export path is empty");
            return;
        }
        let root = self.state.explorer.root.clone();
        let path = match crate::native::resolve_path(&root, raw.trim()) {
            Ok(path) => path,
            Err(error) => {
                self.notify(error);
                return;
            }
        };
        if path.exists() {
            self.notify(format!("{} already exists", raw.trim()));
            return;
        }
        self.ensure_ai_session();
        self.sync_ai_session();
        let result = match self.ai_session.as_ref() {
            Some(session) if session.last_id().is_some() => session.export(&path),
            Some(_) => Err("no session entries to export".to_string()),
            None => Err("AI session is unavailable".to_string()),
        };
        match result {
            Ok(()) => {
                self.state
                    .ai
                    .entries
                    .push(format!("[session] exported {}", raw.trim()));
                self.notify(format!("AI session exported to {}", raw.trim()));
            }
            Err(error) => self.notify(format!("AI session not exported: {error}")),
        }
        self.state.mode = InputMode::Normal;
        self.dirty = true;
    }

    pub(crate) fn open_ai_import(&mut self) {
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiImport));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_import(&mut self, prompt: PromptState) {
        let raw = prompt.fields.first().cloned().unwrap_or_default();
        if raw.trim().is_empty() {
            self.notify("session path is empty");
            return;
        }
        let root = self.state.explorer.root.clone();
        let path = match crate::native::resolve_path(&root, raw.trim()) {
            Ok(path) => path,
            Err(error) => {
                self.notify(error);
                return;
            }
        };
        let messages = match crate::ai::session::import_messages(&path) {
            Ok(messages) => messages,
            Err(error) => {
                self.notify(format!("AI session not imported: {error}"));
                return;
            }
        };
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        self.new_ai_context();
        self.state.ai.conversation = messages;
        Self::repair_dangling_tool_calls(&mut self.state.ai.conversation);
        self.state.ai.pending.clear();
        self.state.ai.waiting = None;
        self.state.ai.code_run = None;
        self.state.ai.code_rollback = None;
        self.clear_stored_code();
        self.state.ai.checkpoint = None;
        self.ai_session_appended = 0;
        self.state.ai.rounds = 0;
        self.state.ai.last_prompt_tokens = 0;
        self.state.ai.busy = false;
        self.state.mode = InputMode::Normal;
        self.state
            .ai
            .entries
            .push(format!("[session] imported {}", raw.trim()));
        self.save_ai_history();
        self.notify("AI session imported");
        self.dirty = true;
    }

    pub(crate) fn open_ai_roles(&mut self) {
        let config = &self.state.config.ai;
        let chat = if config.active_provider.is_empty() {
            "top-level"
        } else {
            config.active_provider.as_str()
        };
        let role = |label: &str, provider: &str, model: &str| {
            if provider.is_empty() {
                format!("{label}: same as chat ({model})")
            } else {
                format!("{label}: {provider} ({model})")
            }
        };
        let summary = config.summary_config();
        let subagent = config.subagent_config();
        let vision = config.vision_config();
        let mut lines = vec![
            format!("chat: {chat}"),
            format!("  model: {}", config.model),
            format!("  api_format: {}", config.api_format),
            format!("  base_url: {}", config.base_url),
            role("compaction", &config.compaction_provider, &summary.model),
            role("subagent", &config.subagent_provider, &subagent.model),
            role("vision", &config.vision_provider, &vision.model),
            format!(
                "fallbacks: {}",
                if config.fallback_providers.is_empty() {
                    "none".to_string()
                } else {
                    config.fallback_providers.join(", ")
                }
            ),
            format!(
                "providers: {}",
                if config.providers.is_empty() {
                    "none".to_string()
                } else {
                    config
                        .providers
                        .keys()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
        ];
        lines.push(String::new());
        lines.push("Esc or q closes this overlay".to_string());
        self.state.help = None;
        self.state.trace_view = None;
        self.state.rules_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn open_ai_session_info(&mut self) {
        let root = self.state.explorer.root.clone();
        let mut lines = Vec::new();
        lines.push(format!(
            "persistence: {}",
            if self.state.config.ai.persist_history {
                "enabled"
            } else {
                "disabled (persist_history = false)"
            }
        ));
        if self.state.config.ai.persist_history {
            self.ensure_ai_session();
            match self.ai_session.as_ref().map(|session| session.info()) {
                Some(Ok(info)) => {
                    lines.push(format!("session: {}", info.path.display()));
                    lines.push(format!("entries: {}", info.entries));
                    lines.push(format!("active messages: {}", info.messages));
                    lines.push(format!("labels: {}", info.labels));
                    lines.push(format!("compactions: {}", info.compactions));
                    lines.push(format!("file size: {} bytes", info.bytes));
                }
                Some(Err(error)) => lines.push(format!("session: {error}")),
                None => lines.push("session: unavailable".to_string()),
            }
        }
        let archives = crate::ai::session::archives(&root).unwrap_or_default();
        let bytes = archives.iter().map(|entry| entry.bytes).sum::<u64>();
        lines.push(format!("archives: {} ({} bytes)", archives.len(), bytes));
        lines.push(format!(
            "conversation messages: {}",
            self.state.ai.conversation.len()
        ));
        lines.push(String::new());
        lines.push("Esc or q closes this overlay".to_string());
        self.state.help = None;
        self.state.trace_view = None;
        self.state.rules_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn open_ai_find(&mut self) {
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiFind));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_find(&mut self, prompt: PromptState) {
        let query = prompt.fields.first().cloned().unwrap_or_default();
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            self.notify("search query is empty");
            return;
        }
        let mut lines = vec![format!("query: {query}")];
        let mut matches = 0;
        for (index, message) in self.state.ai.conversation.iter().enumerate() {
            let text = crate::ai::session::message_text(message);
            if !text.to_lowercase().contains(&query) {
                continue;
            }
            matches += 1;
            let role = message
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("message");
            let snippet = crate::ai::session::snippet_text(&text);
            lines.push(format!("#{index} [{role}] {snippet}"));
            if matches >= 100 {
                lines.push("[truncated at 100 matches]".to_string());
                break;
            }
        }
        lines.insert(1, format!("matches: {matches}"));
        lines.push(String::new());
        lines.push("Esc or q closes this overlay".to_string());
        self.state.help = None;
        self.state.trace_view = None;
        self.state.rules_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn open_ai_find_sessions(&mut self) {
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiFindSessions));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_find_sessions(&mut self, prompt: PromptState) {
        let query = prompt.fields.first().cloned().unwrap_or_default();
        if query.trim().is_empty() {
            self.notify("search query is empty");
            return;
        }
        self.sync_ai_session();
        let root = self.state.explorer.root.clone();
        let hits = match crate::ai::session::search(&root, query.trim()) {
            Ok(hits) => hits,
            Err(error) => {
                self.notify(format!("AI sessions not searched: {error}"));
                return;
            }
        };
        let mut lines = vec![format!("query: {}", query.trim())];
        lines.push(format!("matches: {}", hits.len()));
        if hits.is_empty() {
            lines.push("no matches in saved sessions".to_string());
        }
        for hit in hits {
            lines.push(format!("[{}] [{}] {}", hit.source, hit.role, hit.snippet));
        }
        lines.push(String::new());
        lines.push("Esc or q closes this overlay".to_string());
        self.state.help = None;
        self.state.trace_view = None;
        self.state.rules_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn open_ai_note(&mut self) {
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiNote));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_note(&mut self, prompt: PromptState) {
        let text = prompt.fields.first().cloned().unwrap_or_default();
        if text.trim().is_empty() {
            self.notify("memory note is empty");
            return;
        }
        let root = self.state.explorer.root.clone();
        match crate::native::memory_write(&root, &json!({"text": text})) {
            Ok(message) => {
                self.state.ai.entries.push(format!("[memory] {message}"));
                self.notify(message);
            }
            Err(error) => self.notify(format!("memory note not added: {error}")),
        }
        self.dirty = true;
    }

    pub(crate) fn open_ai_code_snippet(&mut self) {
        if self.state.ai.last_code.is_none() {
            self.notify("no code execution to save");
            return;
        }
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiCodeSnippet));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_code_snippet(&mut self, prompt: PromptState) {
        let name = prompt
            .fields
            .first()
            .cloned()
            .unwrap_or_default()
            .trim()
            .to_string();
        if !crate::ai::codemode::valid_snippet_name(&name) {
            self.notify("snippet name must use letters, digits, - or _ (max 40)");
            return;
        }
        let Some(code) = self.state.ai.last_code.clone() else {
            self.notify("no code execution to save");
            return;
        };
        let root = self.state.explorer.root.clone();
        let dir = root.join(".i3-editor").join("codemode");
        if let Err(error) = std::fs::create_dir_all(&dir) {
            self.notify(format!("snippet directory: {error}"));
            return;
        }
        let path = dir.join(format!("{name}.lua"));
        if !path.starts_with(&root) {
            self.notify("snippet path escapes the workspace");
            return;
        }
        let source =
            format!("-- saved from a native/code run\nreturn function(input)\n{code}\nend\n");
        match std::fs::write(&path, source) {
            Ok(()) => {
                let shown = path.strip_prefix(&root).unwrap_or(&path);
                self.state
                    .ai
                    .entries
                    .push(format!("[snippet] saved {}", shown.display()));
                self.notify(format!("snippet {name} saved"));
                self.dirty = true;
            }
            Err(error) => self.notify(format!("snippet not saved: {error}")),
        }
    }

    pub(crate) fn open_ai_label(&mut self) {
        if !self.state.config.ai.persist_history {
            self.notify("enable persist_history to label a conversation");
            return;
        }
        self.ensure_ai_session();
        if self
            .ai_session
            .as_ref()
            .and_then(|session| session.last_id())
            .is_none()
        {
            self.notify("no conversation entry to label");
            return;
        }
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiLabel));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_label(&mut self, prompt: PromptState) {
        let text = prompt.fields.first().cloned().unwrap_or_default();
        self.ensure_ai_session();
        let result = match self.ai_session.as_mut() {
            Some(session) => session.label_current(&text),
            None => Err("AI session is unavailable".to_string()),
        };
        match result {
            Ok(()) => {
                if text.trim().is_empty() {
                    self.notify("AI conversation label cleared");
                } else {
                    self.state
                        .ai
                        .entries
                        .push(format!("[label] {}", text.trim()));
                    self.notify("AI conversation labeled");
                }
                self.save_ai_history();
                self.dirty = true;
            }
            Err(error) => self.notify(format!("AI label not saved: {error}")),
        }
    }

    pub(crate) fn submit_ai_branch(&mut self, prompt: PromptState) {
        let Some(selected) = prompt.selected_candidate().map(str::to_string) else {
            return;
        };
        let Some(id) = selected.split_whitespace().next().map(str::to_string) else {
            return;
        };
        self.ensure_ai_session();
        let plan = match self.ai_session.as_ref() {
            Some(session) => session.fork_plan(&id),
            None => Err("AI session is unavailable".to_string()),
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                self.notify(format!("AI branch not changed: {error}"));
                return;
            }
        };
        if plan.abandoned.is_empty() {
            let result = match self.ai_session.as_mut() {
                Some(session) => session.fork(&id),
                None => Err("AI session is unavailable".to_string()),
            };
            match result {
                Ok(messages) => {
                    self.apply_ai_fork(&id, &selected, messages, true, None);
                }
                Err(error) => self.notify(format!("AI branch not changed: {error}")),
            }
            return;
        }
        let abandoned = plan.abandoned.len();
        let summary = crate::ai::compaction_messages(
            &plan.abandoned,
            self.state.config.ai.max_tool_output_chars.max(2_000),
        );
        self.ai_branch_pending = Some(super::BranchPending {
            entry_id: id.clone(),
            label: selected,
            messages: plan.messages,
        });
        self.ai_task = Some(crate::ai::spawn_chat(
            self.state.config.ai.summary_config(),
            summary,
            Vec::new(),
        ));
        self.ai_stream = None;
        self.state.ai.busy = true;
        self.state.ai.entries.push(format!(
            "[branch] summarizing {abandoned} abandoned message(s)..."
        ));
        self.dirty = true;
    }

    pub(crate) fn apply_ai_fork(
        &mut self,
        entry_id: &str,
        label: &str,
        mut messages: Vec<Value>,
        forked: bool,
        summary: Option<&str>,
    ) {
        let original_len = messages.len();
        Self::repair_dangling_tool_calls(&mut messages);
        self.clear_ai_tool_previews();
        self.state.ai.conversation = messages;
        self.state.ai.pending.clear();
        self.state.ai.waiting = None;
        self.state.ai.code_run = None;
        self.state.ai.code_rollback = None;
        self.clear_stored_code();
        self.state.ai.checkpoint = None;
        self.state.ai.last_prompt_tokens = 0;
        self.state.ai.rounds = 0;
        self.ai_compacted = false;
        self.ai_compact_dropped = None;
        self.ai_compact_manual = false;
        self.state.ai.busy = false;
        // A successful fork appends after the selected entry; a fallback
        // truncation forces one snapshot entry on the next save.
        self.ai_session_appended = if forked {
            original_len
        } else {
            self.state.ai.conversation.len().saturating_add(1)
        };
        if let Some(summary) = summary.map(str::trim).filter(|text| !text.is_empty()) {
            self.state.ai.conversation.push(json!({
                "role": "user",
                "content": format!("<branch_summary>\n{summary}\n</branch_summary>")
            }));
        }
        self.state
            .ai
            .entries
            .push(format!("[branch] forked at {label}"));
        self.save_ai_history();
        self.notify(format!("AI conversation forked at {entry_id}"));
        self.dirty = true;
    }

    pub(crate) fn finish_ai_branch_summary(&mut self, result: Result<crate::ai::Reply, String>) {
        let Some(pending) = self.ai_branch_pending.take() else {
            return;
        };
        self.state.ai.busy = false;
        self.remove_thinking_entry();
        let summary = match result {
            Ok(reply) => reply.content.unwrap_or_default(),
            Err(error) => {
                self.state
                    .ai
                    .entries
                    .push(format!("[branch] summary failed: {error}"));
                String::new()
            }
        };
        let (messages, forked) = match self.ai_session.as_mut() {
            Some(session) => match session.fork(&pending.entry_id) {
                Ok(messages) => (messages, true),
                Err(error) => {
                    self.state
                        .ai
                        .entries
                        .push(format!("[branch] fork failed: {error}"));
                    (pending.messages, false)
                }
            },
            None => (pending.messages, false),
        };
        self.apply_ai_fork(
            &pending.entry_id,
            &pending.label,
            messages,
            forked,
            if summary.trim().is_empty() {
                None
            } else {
                Some(&summary)
            },
        );
    }

    pub(crate) fn ai_turn_active(&self) -> bool {
        self.ai_task.is_some()
            || self.ai_stream.is_some()
            || self.state.ai.busy
            || self.state.ai.waiting.is_some()
            || !self.state.ai.pending.is_empty()
            || self.state.ai.code_run.is_some()
            || self.code_task.is_some()
    }

    pub(crate) fn reset_ai_for_workspace(&mut self) {
        self.clear_ai_tool_previews();
        self.ai_task = None;
        self.ai_stream = None;
        self.ai_streamed = false;
        self.native_check = None;
        self.native_check_output = None;
        self.native_verify = None;
        self.native_git_commit = None;
        self.code_git_commit_reply = None;
        self.code_verify_reply = None;
        self.code_subagent_reply = None;
        self.code_tasks_reply = None;
        self.native_subagent = None;
        self.native_tasks = None;
        self.objective_batch = None;
        self.native_diagnostics = None;
        self.native_lsp = None;
        self.native_mcp = None;
        self.code_mcp_wait = None;
        self.state.ai.entries.clear();
        self.state.ai.conversation.clear();
        self.state.ai.input.clear();
        self.state.ai.cursor = 0;
        self.state.ai.scroll = 0;
        self.state.ai.scroll_x = 0;
        self.state.ai.follow = true;
        self.state.ai.last_prompt_tokens = 0;
        self.state.ai.pending.clear();
        self.state.ai.waiting = None;
        self.state.ai.code_run = None;
        self.state.ai.code_rollback = None;
        if let Some(task) = self.code_task.take() {
            task.cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.code_mcp.clear();
        self.state.ai.code_history.clear();
        self.state.ai.last_code = None;
        self.state.ai.checkpoint = None;
        self.state.ai.rounds = 0;
        self.state.ai.queued_question = None;
        self.state.ai.session_grants.clear();
        self.state.ai.tool_map.clear();
        self.state.ai.attachments.clear();
        self.state.ai.todo = crate::todo::TodoList::default();
        self.state.ai.tool_preview.clear();
        self.state.ai.busy = false;
        self.ai_branch_pending = None;
        self.ai_session = None;
        self.ai_session_appended = 0;
        self.ai_compacted = false;
        self.ai_compact_dropped = None;
        self.ai_compact_manual = false;
        self.load_ai_history();
        self.dirty = true;
    }

    pub(crate) fn set_ai_checkpoint(&mut self) {
        if self.state.ai.checkpoint.is_some() {
            self.notify("a checkpoint is already active; rewind or clear it first");
            return;
        }
        if self.ai_task.is_some()
            || self.ai_stream.is_some()
            || self.state.ai.busy
            || self.state.ai.waiting.is_some()
            || !self.state.ai.pending.is_empty()
        {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        let conversation_len = self.state.ai.conversation.len();
        if self.state.config.ai.persist_history {
            self.sync_ai_session();
        }
        let entry_id = self
            .ai_session
            .as_ref()
            .and_then(|session| session.last_id().map(str::to_string));
        self.state.ai.checkpoint = Some(crate::state::AiCheckpoint {
            conversation_len,
            entry_id,
        });
        self.state
            .ai
            .entries
            .push(format!("[checkpoint] {conversation_len} message(s)"));
        self.notify("AI checkpoint set");
        self.dirty = true;
    }

    pub(crate) fn open_ai_rewind(&mut self) {
        if self.state.ai.checkpoint.is_none() {
            self.notify("no active AI checkpoint");
            return;
        }
        if self.ai_task.is_some()
            || self.ai_stream.is_some()
            || self.state.ai.busy
            || self.state.ai.waiting.is_some()
            || !self.state.ai.pending.is_empty()
        {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiRewind));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_rewind(&mut self, prompt: PromptState) {
        let report = prompt.fields.first().cloned().unwrap_or_default();
        self.apply_ai_rewind(&report);
    }

    pub(crate) fn apply_ai_rewind(&mut self, report: &str) {
        let Some(checkpoint) = self.state.ai.checkpoint.take() else {
            self.notify("no active AI checkpoint");
            return;
        };
        let fallback_len = checkpoint
            .conversation_len
            .min(self.state.ai.conversation.len());
        let mut forked = false;
        let mut messages = if let Some(entry_id) = checkpoint.entry_id.as_deref() {
            self.ensure_ai_session();
            match self
                .ai_session
                .as_mut()
                .map(|session| session.fork(entry_id))
            {
                Some(Ok(messages)) => {
                    forked = true;
                    messages
                }
                _ => self.state.ai.conversation[..fallback_len].to_vec(),
            }
        } else {
            self.state.ai.conversation[..fallback_len].to_vec()
        };
        let appended = messages.len();
        let report = report.trim();
        let report = if report.is_empty() {
            "No findings were recorded before rewind."
        } else {
            report
        };
        messages.push(json!({
            "role": "user",
            "content": format!(
                "<checkpoint_report>\n{report}\n</checkpoint_report>\n\
                 Continue from this checkpoint; do not repeat the discarded exploration."
            )
        }));
        self.clear_ai_tool_previews();
        self.state.ai.conversation = messages;
        self.state.ai.pending.clear();
        self.state.ai.waiting = None;
        self.state.ai.code_run = None;
        self.state.ai.code_rollback = None;
        self.clear_stored_code();
        self.state.ai.rounds = 0;
        self.ai_compacted = false;
        self.ai_compact_dropped = None;
        self.ai_compact_manual = false;
        self.state.ai.busy = false;
        self.state.ai.last_prompt_tokens = 0;
        // A successful fork appends the report after the checkpoint entry. A
        // fallback truncation cannot describe the session tree, so force one
        // snapshot entry on the next save.
        self.ai_session_appended = if forked {
            appended
        } else {
            self.state.ai.conversation.len().saturating_add(1)
        };
        self.state
            .ai
            .entries
            .push(format!("[rewind] to {fallback_len} message(s)"));
        self.save_ai_history();
        self.notify("AI conversation rewound");
        self.dirty = true;
    }

    pub(crate) fn ai_request_messages(&self) -> Vec<Value> {
        let mut messages = Vec::with_capacity(self.state.ai.conversation.len() + 2);
        // Keep the instruction block first and stable; project text follows in
        // its own block so an edited AGENTS.md only invalidates the tail.
        messages.push(json!({"role": "system", "content": self.ai_static_system_prompt()}));
        let context = self.ai_workspace_context();
        if !context.is_empty() {
            messages.push(json!({"role": "system", "content": context}));
        }
        messages.extend(self.state.ai.conversation.iter().cloned());
        messages
    }

    pub(crate) fn ai_workspace_context(&self) -> String {
        let mut prompt = String::new();
        let root = self
            .state
            .explorer
            .root
            .display()
            .to_string()
            .replace('"', "");
        prompt.push_str(&format!(
            "<workspace_root path=\"{root}\">Tool paths are relative to this directory. Use native__list_dir to inspect it before answering questions about the project.</workspace_root>"
        ));
        if self.state.config.ai.workspace_rules {
            let root = &self.state.explorer.root;
            let rules = crate::ai::rules::load_with_user(root, self.user_context);
            append_instruction_block(&mut prompt, "workspace_rules", &rules);
            if let Some(active) = self
                .state
                .active_document()
                .and_then(|document| document.path.as_deref())
            {
                let canonical_root = root.canonicalize().unwrap_or_else(|_| root.clone());
                for nested in crate::ai::rules::load_nested(root, active) {
                    let source = nested
                        .source
                        .as_ref()
                        .and_then(|path| path.strip_prefix(&canonical_root).ok())
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| "directory".to_string());
                    append_named_block(&mut prompt, "directory_rules", &source, &nested.text);
                }
            }
        }
        if self.state.config.ai.workspace_memory {
            let memory = crate::ai::rules::load_memory_with_user(
                &self.state.explorer.root,
                self.user_context,
            );
            append_instruction_block(&mut prompt, "workspace_memory", &memory);
        }
        let skills = crate::ai::skills::discover_block(&self.state.explorer.root);
        if !skills.is_empty() {
            if !prompt.is_empty() {
                prompt.push_str("\n\n");
            }
            prompt.push_str(&skills);
        }
        prompt
    }

    pub(crate) fn ai_static_system_prompt(&self) -> String {
        let root = &self.state.explorer.root;
        let system = crate::ai::rules::load_system_prompt_with_user(root, self.user_context);
        let append = crate::ai::rules::load_append_with_user(root, self.user_context);
        let mut prompt = if system.text.trim().is_empty() {
            BASE_SYSTEM_PROMPT.to_string()
        } else {
            system.text
        };
        if !append.text.trim().is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&append.text);
        }
        if self.state.ai.plan_mode {
            prompt.push_str(
                "\n\n<plan_mode>\nRead-only planning mode is active. Inspect the workspace and produce a concrete implementation plan. Do not modify files, git state, or workspace memory; mutating tools are unavailable.\n</plan_mode>",
            );
        }
        prompt
    }

    /// Combined prompt for the read-only rules overlay and prompt tests.
    #[cfg(test)]
    pub(crate) fn ai_system_prompt(&self) -> String {
        let mut prompt = self.ai_static_system_prompt();
        let context = self.ai_workspace_context();
        if !context.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&context);
        }
        prompt
    }

    pub(crate) fn open_ai_rules(&mut self) {
        let root = &self.state.explorer.root;
        let system = crate::ai::rules::load_system_prompt_with_user(root, self.user_context);
        let append = crate::ai::rules::load_append_with_user(root, self.user_context);
        let rules = crate::ai::rules::load_with_user(root, self.user_context);
        let memory = crate::ai::rules::load_memory_with_user(root, self.user_context);
        let mut lines = Vec::new();
        append_prompt_view(
            &mut lines,
            "system prompt",
            &system,
            "system prompt: built-in",
        );
        append_prompt_view(
            &mut lines,
            "append prompt",
            &append,
            "no APPEND_SYSTEM.md in the workspace or config directory",
        );
        lines.push(String::new());
        match &rules.source {
            Some(path) => {
                lines.push(format!("rules: {}", path.display()));
                lines.push(format!(
                    "rules size: {} bytes{}",
                    rules.text.len(),
                    if rules.truncated {
                        " (truncated at 16 KiB)"
                    } else {
                        ""
                    }
                ));
            }
            None => lines.push("no AGENTS.md or CLAUDE.md in the workspace root".to_string()),
        }
        if let Some(warning) = &rules.warning {
            lines.push(format!("rules warning: {warning}"));
        }
        lines.push(format!(
            "rules prompt: {}",
            if self.state.config.ai.workspace_rules {
                "enabled"
            } else {
                "disabled (workspace_rules = false)"
            }
        ));
        if !rules.text.is_empty() {
            lines.push(String::new());
            lines.extend(rules.text.lines().map(str::to_string));
        }
        if self.state.config.ai.workspace_rules
            && let Some(active) = self
                .state
                .active_document()
                .and_then(|document| document.path.as_deref())
        {
            let canonical_root = root.canonicalize().unwrap_or_else(|_| root.clone());
            for nested in crate::ai::rules::load_nested(root, active) {
                let source = nested
                    .source
                    .as_ref()
                    .and_then(|path| path.strip_prefix(&canonical_root).ok())
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "directory".to_string());
                lines.push(String::new());
                append_prompt_view(
                    &mut lines,
                    &format!("directory rules ({source})"),
                    &nested,
                    "directory rules: none",
                );
            }
        }

        lines.push(String::new());
        match &memory.source {
            Some(path) => {
                lines.push(format!("memory: {}", path.display()));
                lines.push(format!(
                    "memory size: {} bytes{}",
                    memory.text.len(),
                    if memory.truncated {
                        " (truncated at 16 KiB)"
                    } else {
                        ""
                    }
                ));
            }
            None => lines.push("no MEMORY.md in the workspace root".to_string()),
        }
        if let Some(warning) = &memory.warning {
            lines.push(format!("memory warning: {warning}"));
        }
        lines.push(format!(
            "memory prompt: {}",
            if self.state.config.ai.workspace_memory {
                "enabled"
            } else {
                "disabled (workspace_memory = false)"
            }
        ));
        if !memory.text.is_empty() {
            lines.push(String::new());
            lines.extend(memory.text.lines().map(str::to_string));
        }
        lines.push(String::new());
        lines.push(format!(
            "plan mode: {}",
            if self.state.ai.plan_mode { "on" } else { "off" }
        ));
        self.state.help = None;
        self.state.trace_view = None;
        self.state.completions = None;
        self.state.hover = None;
        self.state.rules_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn open_ai_trace(&mut self) {
        let lines = super::audit::recent_model_traces(&self.state, 20);
        let lines = if lines.is_empty() {
            vec!["no model requests recorded".to_string()]
        } else {
            lines
        };
        self.state.help = None;
        self.state.rules_view = None;
        self.state.completions = None;
        self.state.hover = None;
        self.state.trace_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn submit_ai_context_file(&mut self, prompt: PromptState) {
        let Some(path) = prompt.selected_candidate() else {
            return;
        };
        let text = match crate::native::read_source(&self.state.explorer.root, path) {
            Ok(text) => text,
            Err(error) => {
                self.notify(error);
                return;
            }
        };
        let text = crate::ai::truncate_text(&text, self.state.config.ai.max_tool_output_chars);
        self.state.mode = InputMode::Normal;
        self.attach_ai_context(format!("{path} (indexed file)"), text);
    }

    pub(crate) fn open_skill_install(&mut self) {
        self.open_prompt(PromptKind::SkillInstall);
    }

    pub(crate) fn open_skill_invoke(&mut self) {
        self.open_prompt(PromptKind::SkillInvoke);
    }

    pub(crate) fn open_skill_uninstall(&mut self) {
        self.open_prompt(PromptKind::SkillUninstall);
    }

    pub(crate) fn open_skill_list(&mut self) {
        let root = self.state.explorer.root.clone();
        let skills = crate::ai::skills::load(&root);
        if skills.is_empty() {
            self.notify("no workspace skills installed");
            return;
        }
        let mut lines = vec![
            "Esc or q closes this overlay".to_string(),
            format!("{} skill(s)", skills.len()),
            String::new(),
        ];
        for skill in skills {
            lines.push(format!("{} — {}", skill.name, skill.description));
            lines.push(format!("  path: {}", skill.path.display()));
            match crate::ai::skills::source(&root, &skill.name) {
                Some(source) => lines.push(format!("  source: {source}")),
                None => lines.push("  source: manually installed (no recorded source)".to_string()),
            }
            lines.push(String::new());
        }
        self.state.help = None;
        self.state.mcp_view = None;
        self.state.rules_view = None;
        self.state.trace_view = None;
        self.state.skills_view = Some(HelpView { lines, scroll: 0 });
        self.dirty = true;
    }

    pub(crate) fn open_skill_update(&mut self) {
        self.open_prompt(PromptKind::SkillUpdate);
    }

    pub(crate) fn update_skill(&mut self, name: Option<&str>) -> Result<()> {
        let Some(name) = name else {
            return Ok(());
        };
        let skill = crate::ai::skills::load(&self.state.explorer.root)
            .into_iter()
            .find(|skill| skill.name == name);
        let Some(directory) = skill.as_ref().and_then(|skill| skill.path.parent()) else {
            self.notify(format!("skill {name} not found"));
            return Ok(());
        };
        if let Some(dirty) = self.dirty_document_under(directory) {
            self.notify(format!("save {dirty} before updating"));
            return Ok(());
        }
        match crate::ai::skills::update(&self.state.explorer.root, name) {
            Ok(updated) => self.notify(format!("updated skill {updated}")),
            Err(error) => self.notify(error),
        }
        Ok(())
    }

    pub(crate) fn confirm_skill_uninstall(&mut self, name: Option<&str>) -> Result<()> {
        let Some(name) = name else {
            return Ok(());
        };
        let Some(skill) = crate::ai::skills::load(&self.state.explorer.root)
            .into_iter()
            .find(|skill| skill.name == name)
        else {
            self.notify(format!("skill {name} not found"));
            return Ok(());
        };
        let Some(directory) = skill.path.parent() else {
            return Ok(());
        };
        let mut prompt = PromptState::new(PromptKind::SkillUninstallConfirm);
        prompt.target = Some(directory.to_path_buf());
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn uninstall_skill(&mut self, path: &std::path::Path) -> Result<()> {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "skill".to_string());
        self.delete_target(path)?;
        if !path.exists() {
            self.notify(format!("uninstalled skill {name}"));
        }
        Ok(())
    }

    pub(crate) fn install_skill(&mut self, raw: &str) -> Result<()> {
        match crate::ai::skills::install(&self.state.explorer.root, raw) {
            Ok(name) => self.notify(format!("installed skill {name}")),
            Err(error) => self.notify(error),
        }
        Ok(())
    }

    pub(crate) fn invoke_skill(&mut self, name: Option<&str>) -> Result<()> {
        let Some(name) = name else {
            return Ok(());
        };
        let root = &self.state.explorer.root;
        let Some(skill) = crate::ai::skills::load(root)
            .into_iter()
            .find(|skill| skill.name == name)
        else {
            self.notify(format!("skill {name} not found"));
            return Ok(());
        };
        let body = match std::fs::read_to_string(&skill.path) {
            Ok(body) => body,
            Err(error) => {
                self.notify(format!("skill {} not read: {error}", skill.name));
                return Ok(());
            }
        };
        let body = crate::ai::truncate_text(&body, self.state.config.ai.max_tool_output_chars);
        self.open_ai();
        self.attach_ai_context(
            format!("skill {} ({})", skill.name, skill.path.display()),
            body,
        );
        self.notify(format!(
            "skill {} attached; type a task and press Enter",
            skill.name
        ));
        Ok(())
    }

    pub(crate) fn open_ai_objective_add(&mut self) {
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiObjectiveAdd));
        self.dirty = true;
    }

    pub(crate) fn submit_ai_objective_add(&mut self, prompt: PromptState) {
        let text = prompt.fields.first().cloned().unwrap_or_default();
        if text.trim().is_empty() {
            self.notify("objective is empty");
            return;
        }
        self.objectives.add(text.trim().to_string());
        self.save_objectives();
        self.state.mode = InputMode::Normal;
        self.notify("agent objective saved");
        self.dirty = true;
    }

    pub(crate) fn resume_objective_queue(&mut self) {
        if !self.state.config.ai.background_agents
            || !self.state.config.ai.agent_auto_queue
            || !self.objectives.queue_active
        {
            return;
        }
        let changed = self.objectives.reset_running();
        if changed {
            self.save_objectives();
        }
        if self
            .objectives
            .objectives
            .iter()
            .any(|objective| objective.status == "pending")
        {
            self.notify("resuming objective queue");
            self.start_objective_queue();
        } else {
            self.objectives.queue_active = false;
            self.save_objectives();
        }
    }

    pub(crate) fn start_objective_queue(&mut self) {
        if !self.state.config.ai.background_agents || !self.state.config.ai.agent_auto_queue {
            self.notify("enable background_agents and agent_auto_queue first");
            return;
        }
        if self.background_agent || self.state.ai.busy {
            self.notify("an AI turn is already running");
            return;
        }
        self.objective_queue = true;
        self.objectives.queue_active = true;
        self.save_objectives();
        self.run_next_objective();
    }

    pub(crate) fn run_parallel_objectives(&mut self) {
        if self.objective_batch.is_some() || self.background_agent || self.ai_turn_active() {
            self.notify("finish or cancel the active AI work first");
            return;
        }
        let ready = self.objectives.ready(4);
        if ready.is_empty() {
            self.notify("no ready objectives");
            return;
        }
        for objective in &ready {
            self.objectives.set_status(objective.id, "running");
        }
        self.save_objectives();
        let root = self.state.explorer.root.clone();
        let context = self.ai_workspace_context();
        let config = self.state.config.ai.subagent_config();
        let git = self.state.config.git.binary.clone();
        let tasks = ready
            .iter()
            .map(|objective| {
                (
                    objective.id,
                    crate::ai::subagent::SubagentTask::spawn(
                        root.clone(),
                        config.clone(),
                        context.clone(),
                        objective.text.clone(),
                        git.clone(),
                        false,
                    ),
                )
            })
            .collect::<Vec<_>>();
        let count = tasks.len();
        self.objective_batch = Some(super::ObjectiveBatch {
            tasks,
            reports: (0..count).map(|_| None).collect(),
        });
        self.state.ai.entries.push(format!(
            "[objectives] running {count} parallel subagents..."
        ));
        self.dirty = true;
    }

    pub(crate) fn pump_objective_batch(&mut self) {
        let mut progress = Vec::new();
        let done;
        {
            let Some(batch) = self.objective_batch.as_mut() else {
                return;
            };
            for (index, (id, task)) in batch.tasks.iter().enumerate() {
                while let Some(event) = task.try_recv() {
                    match event {
                        crate::ai::subagent::SubagentEvent::Round { round, rounds } => {
                            progress.push(format!("[objectives {id}] round {round}/{rounds}"));
                        }
                        crate::ai::subagent::SubagentEvent::Tool { round, name } => {
                            progress.push(format!("[objectives {id}] round {round}: {name}"));
                        }
                        crate::ai::subagent::SubagentEvent::Done(result) => {
                            batch.reports[index] = Some((*id, result));
                            progress.push(format!("[objectives {id}] done"));
                        }
                    }
                }
            }
            done = batch.reports.iter().all(Option::is_some);
        }
        for line in progress {
            self.state.ai.entries.push(line);
        }
        if !done {
            self.dirty = true;
            return;
        }
        let Some(batch) = self.objective_batch.take() else {
            return;
        };
        let reports = batch
            .reports
            .into_iter()
            .map(|report| report.expect("all objective reports are present"))
            .collect::<Vec<_>>();
        for (id, report) in &reports {
            self.objectives
                .set_status(*id, if report.success { "done" } else { "blocked" });
        }
        self.save_objectives();
        let text = format_objective_reports(&reports);
        self.state.ai.conversation.push(json!({
            "role": "user",
            "content": text
        }));
        self.state.ai.last_prompt_tokens = 0;
        self.state.ai.entries.push(format!(
            "[objectives] {} report(s) added to context",
            reports.len()
        ));
        self.save_ai_history();
        self.notify("parallel objectives finished");
        self.dirty = true;
    }

    fn run_next_objective(&mut self) {
        let next = self
            .objectives
            .objectives
            .iter()
            .find(|objective| {
                objective.status == "pending"
                    && objective.depends_on.iter().all(|dep| {
                        self.objectives
                            .get(*dep)
                            .is_some_and(|dependency| dependency.status == "done")
                    })
            })
            .cloned();
        let Some(objective) = next else {
            self.objective_queue = false;
            self.objectives.queue_active = false;
            self.save_objectives();
            let waiting = self
                .objectives
                .objectives
                .iter()
                .any(|objective| objective.status == "pending");
            self.notify(if waiting {
                "objective queue is waiting for dependencies"
            } else {
                "objective queue finished"
            });
            return;
        };
        self.active_objective = Some(objective.id);
        self.objectives.set_status(objective.id, "running");
        self.save_objectives();
        self.start_background_task(objective.text);
    }

    pub(crate) fn open_ai_objective_link(&mut self) {
        self.state.mode = InputMode::Prompt(PromptState::new(PromptKind::AiObjectiveLink));
        self.notify("enter: objective-id dependency-id,dependency-id");
        self.dirty = true;
    }

    pub(crate) fn submit_ai_objective_link(&mut self, prompt: PromptState) {
        let raw = prompt.fields.first().cloned().unwrap_or_default();
        let Some((id, deps)) = raw.split_once(':') else {
            self.notify("use objective-id: dependency-id,dependency-id");
            return;
        };
        let Ok(id) = id.trim().parse::<u64>() else {
            self.notify("objective id must be a number");
            return;
        };
        let deps: Result<Vec<u64>, _> = deps
            .split(',')
            .filter(|part| !part.trim().is_empty())
            .map(|part| part.trim().parse::<u64>())
            .collect();
        let Ok(deps) = deps else {
            self.notify("dependency ids must be numbers");
            return;
        };
        if self.objectives.has_cycle(id, &deps) {
            self.notify("objective dependency cycle");
            return;
        }
        if let Some(objective) = self
            .objectives
            .objectives
            .iter_mut()
            .find(|objective| objective.id == id)
        {
            objective.depends_on = deps;
            self.save_objectives();
            self.state.mode = InputMode::Normal;
            self.notify("objective dependencies saved");
        } else {
            self.notify("objective not found");
        }
    }

    pub(crate) fn open_ai_objectives(&mut self) {
        let candidates = self
            .objectives
            .objectives
            .iter()
            .map(|objective| {
                let deps = if objective.depends_on.is_empty() {
                    String::new()
                } else {
                    format!(" deps:{:?}", objective.depends_on)
                };
                format!(
                    "{} [{}] {}{}",
                    objective.id, objective.status, objective.text, deps
                )
            })
            .collect();
        let mut prompt = PromptState::new(PromptKind::AiObjectives);
        prompt.candidates = candidates;
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn submit_ai_objective(&mut self, prompt: PromptState) {
        let Some(candidate) = prompt.selected_candidate() else {
            return;
        };
        let Some(id) = candidate
            .split_whitespace()
            .next()
            .and_then(|id| id.parse::<u64>().ok())
        else {
            return;
        };
        let Some(objective) = self.objectives.get(id).cloned() else {
            return;
        };
        if !self.state.config.ai.background_agents {
            self.notify("enable [ai] background_agents first");
            return;
        }
        if self.background_agent || self.state.ai.busy || self.objective_queue {
            self.notify("an AI turn is already running");
            return;
        }
        self.state.mode = InputMode::Normal;
        self.active_objective = Some(id);
        self.objectives.set_status(id, "running");
        self.save_objectives();
        self.start_background_task(objective.text);
    }

    fn finish_objective(&mut self, status: &str) {
        if let Some(id) = self.active_objective.take() {
            self.objectives.set_status(id, status);
            self.save_objectives();
        }
    }

    fn auto_allow_background_tool(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            self.finish_background();
            return;
        };
        if !tool_allowed(&self.state.config.ai, &call.server, &call.tool) {
            self.stop_background_with_error("background agent tool policy blocked the request");
            return;
        }
        if call.capability != "read-only"
            && !self
                .state
                .config
                .ai
                .background_auto_tools
                .iter()
                .any(|pattern| {
                    tool_pattern_matches(pattern, &format!("{}/{}", call.server, call.tool))
                })
        {
            self.state.ai.busy = false;
            self.state.ai.entries.push(format!(
                "Approve background {}/{} [{}]? [y] yes [n] no",
                call.server, call.tool, call.capability
            ));
            self.notify("background agent waiting for tool approval");
            self.dirty = true;
            return;
        }
        self.allow_ai_tool();
    }

    fn stop_background_with_error(&mut self, message: &str) {
        let pending_calls: Vec<AiToolCall> = self.state.ai.pending.drain(..).collect();
        for pending in pending_calls {
            super::audit::blocked(
                &self.state,
                &pending.id,
                &pending.server,
                &pending.tool,
                &pending.arguments,
                "background agent policy",
            );
            self.state.ai.conversation.push(json!({
                "role": "tool",
                "tool_call_id": pending.id,
                "content": message,
                "is_error": true
            }));
        }
        self.background_agent = false;
        self.objective_queue = false;
        self.objectives.queue_active = false;
        self.save_objectives();
        self.finish_objective("blocked");
        self.state.ai.busy = false;
        self.state
            .ai
            .entries
            .push(format!("[background] stopped: {message}"));
        self.notify(message);
        self.save_ai_history();
    }

    fn finish_background(&mut self) {
        if !self.background_agent {
            return;
        }
        self.background_agent = false;
        self.finish_objective("done");
        self.state
            .ai
            .entries
            .push("[background] finished".to_string());
        self.notify("background agent finished");
        self.save_ai_history();
        if self.objective_queue {
            self.run_next_objective();
        } else {
            self.objectives.queue_active = false;
            self.save_objectives();
        }
    }

    pub(crate) fn attach_ai_file(&mut self) {
        let Some(document) = self.state.active_document() else {
            self.notify("no active document to attach");
            return;
        };
        let path = document
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<untitled>".to_string());
        let text = crate::ai::truncate_text(
            &document.rope().to_string(),
            self.state.config.ai.max_tool_output_chars,
        );
        let label = format!("{path} (file)");
        self.attach_ai_context(label, text);
    }

    pub(crate) fn attach_ai_selection(&mut self) {
        let Some(pane) = self.state.focused_pane() else {
            self.notify("focus an editor pane before attaching a selection");
            return;
        };
        let Some(document) = self.state.active_document() else {
            self.notify("no active document to attach");
            return;
        };
        let ranges = pane.selected_ranges();
        if ranges.is_empty() {
            self.notify("select text before attaching a selection");
            return;
        }
        let path = document
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<untitled>".to_string());
        let text = ranges
            .iter()
            .map(|range| document.rope().slice(range.clone()).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let text = crate::ai::truncate_text(&text, self.state.config.ai.max_tool_output_chars);
        let start = document.line_of_char(ranges[0].start) + 1;
        let end = document.line_of_char(ranges[ranges.len() - 1].end.saturating_sub(1)) + 1;
        let label = format!("{path} (selection lines {start}-{end})");
        self.attach_ai_context(label, text);
    }

    pub(crate) fn attach_ai_image(&mut self) {
        self.open_prompt(PromptKind::AiAttachImage);
    }

    pub(crate) fn submit_ai_attach_image(&mut self, prompt: PromptState) {
        let raw = prompt.fields.first().map_or("", String::as_str).trim();
        if raw.is_empty() {
            return;
        }
        let path = match crate::native::resolve_path(&self.state.explorer.root, raw) {
            Ok(path) => path,
            Err(error) => {
                self.notify(error);
                return;
            }
        };
        let Some(mime) = image_mime(&path) else {
            self.notify("image must be PNG, JPEG, GIF, or WebP");
            return;
        };
        // Keep the base64 payload under the same cap as MCP image content.
        let max_bytes = crate::mcp::MAX_IMAGE_BASE64 / 4 * 3;
        match std::fs::metadata(&path) {
            Ok(metadata) if metadata.len() > max_bytes as u64 => {
                self.notify(format!(
                    "image is larger than {} MiB",
                    max_bytes / (1024 * 1024)
                ));
                return;
            }
            Ok(_) => {}
            Err(error) => {
                self.notify(format!("image not read: {error}"));
                return;
            }
        }
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.notify(format!("image not read: {error}"));
                return;
            }
        };
        let label = path.display().to_string();
        self.state.ai.attachments.push(crate::state::AiAttachment {
            path: label.clone(),
            text: String::new(),
            image: Some(crate::state::AiImage {
                mime: mime.to_string(),
                data: crate::clipboard::base64(&bytes),
            }),
        });
        self.state
            .ai
            .entries
            .push(format!("[context] attached image {label}"));
        self.notify(format!("attached image {label}"));
        self.dirty = true;
    }

    fn attach_ai_context(&mut self, label: String, text: String) {
        self.state.ai.attachments.push(crate::state::AiAttachment {
            path: label.clone(),
            text,
            image: None,
        });
        self.state
            .ai
            .entries
            .push(format!("[context] attached {label}"));
        self.notify(format!("attached {label}"));
        self.dirty = true;
    }

    pub(crate) fn clear_ai_context(&mut self) {
        if self.state.ai.attachments.is_empty() {
            self.notify("no AI context attached");
            return;
        }
        self.state.ai.attachments.clear();
        self.state.ai.entries.push("[context] cleared".to_string());
        self.dirty = true;
    }

    pub(crate) fn mention_attachments(
        &mut self,
        question: &str,
        existing: &[crate::state::AiAttachment],
    ) -> Vec<crate::state::AiAttachment> {
        let mut attached = Vec::new();
        let mut seen: std::collections::BTreeSet<String> = existing
            .iter()
            .map(|attachment| attachment_path(&attachment.path).to_string())
            .collect();
        for spec in extract_mentions(question) {
            let path = spec.path;
            let label = match spec.lines {
                Some((start, end)) => format!("{path}:{start}-{end}"),
                None => path.clone(),
            };
            if !seen.insert(label.clone()) {
                continue;
            }
            match crate::native::read_source(&self.state.explorer.root, &path) {
                Ok(text) => {
                    let selected = if let Some((start, end)) = spec.lines {
                        let lines = text.lines().collect::<Vec<_>>();
                        if start > lines.len() {
                            self.state.ai.entries.push(format!(
                                "[mention] {label}: start line {start} exceeds {}",
                                lines.len()
                            ));
                            continue;
                        }
                        let end = end.min(lines.len());
                        lines[start - 1..end].join("\n")
                    } else {
                        text
                    };
                    let text = crate::ai::truncate_text(
                        &selected,
                        self.state.config.ai.max_tool_output_chars,
                    );
                    if text.is_empty() {
                        self.state
                            .ai
                            .entries
                            .push(format!("[mention] {label}: empty selection"));
                        continue;
                    }
                    self.state
                        .ai
                        .entries
                        .push(format!("[context] mentioned {label}"));
                    attached.push(crate::state::AiAttachment {
                        path: format!("{label} (mention)"),
                        text,
                        image: None,
                    });
                }
                Err(error) => self
                    .state
                    .ai
                    .entries
                    .push(format!("[mention] {label}: {error}")),
            }
        }

        attached
    }

    fn auto_ai_context(&mut self, query: &str) -> Vec<crate::state::AiAttachment> {
        let mut attached = Vec::new();
        let mut used = 0usize;
        let selected = crate::context_index::load().map(|index| {
            crate::context_index::select(&index, query, self.state.config.ai.auto_context_files)
        });
        for entry in selected.into_iter().flatten() {
            let remaining = self.state.config.ai.auto_context_chars.saturating_sub(used);
            if remaining == 0 {
                break;
            }
            let Ok(text) = crate::native::read_source(&self.state.explorer.root, &entry.path)
            else {
                continue;
            };
            let text = crate::ai::truncate_text(
                &text,
                remaining.min(self.state.config.ai.max_tool_output_chars),
            );
            let chars = text.chars().count();
            if chars == 0 {
                continue;
            }
            used += chars;
            self.state
                .ai
                .entries
                .push(format!("[context] auto attached {}", entry.path));
            attached.push(crate::state::AiAttachment {
                path: format!("{} (auto)", entry.path),
                text,
                image: None,
            });
        }
        attached
    }

    pub(crate) fn submit_panel_input(&mut self) {
        if self.background_agent {
            self.notify("background agent is active; approve or deny its pending tool");
            return;
        }
        if self.state.ai.busy {
            self.notify("AI request is still running");
            return;
        }
        if self.state.ai.queued_question.is_some() {
            self.notify("waiting for MCP tools");
            return;
        }
        if self.semantic_task.is_some() {
            self.notify("still preparing semantic context; wait for it to finish");
            return;
        }
        let question = self.state.ai.input.trim().to_string();
        let has_images = self
            .state
            .ai
            .attachments
            .iter()
            .any(|attachment| attachment.image.is_some());
        if has_images {
            let config = self.state.config.ai.vision_config();
            if !config.accepts_image_input() {
                self.notify(format!("model {} accepts no image input", config.model));
                return;
            }
        }
        let mut attachments = std::mem::take(&mut self.state.ai.attachments);
        let mentions = self.mention_attachments(&question, &attachments);
        attachments.extend(mentions);
        if question.is_empty() && attachments.is_empty() {
            return;
        }
        if attachments.is_empty()
            && self.state.config.ai.semantic_memory
            && !self.state.config.ai.embedding_model.trim().is_empty()
            && let Some(index_path) = crate::semantic::default_path()
        {
            let lexical = if self.state.config.ai.auto_context {
                self.auto_ai_context(&question)
            } else {
                Vec::new()
            };
            let used = lexical
                .iter()
                .map(|attachment| attachment.text.chars().count())
                .sum();
            let model = self.state.config.ai.embedding_model.trim().to_string();
            self.state
                .ai
                .entries
                .push(format!("[context] embedding the question for {model}"));
            self.semantic_task = Some(crate::app::semantic_ops::QueryTask::spawn(
                self.state.config.ai.clone(),
                model,
                index_path,
                question.clone(),
                lexical,
                used,
            ));
            self.consume_ai_input(&question);
            self.dirty = true;
            return;
        }
        let auto = if attachments.is_empty() && self.state.config.ai.auto_context {
            self.auto_ai_context(&question)
        } else {
            Vec::new()
        };
        let mut all = attachments;
        all.extend(auto);
        self.consume_ai_input(&question);
        self.finish_ai_question(question, all);
    }

    /// Clear the input row after the question was taken.
    fn consume_ai_input(&mut self, question: &str) {
        self.state.ai.input.clear();
        self.state.ai.cursor = 0;
        self.state.ai.mention = None;
        self.state.ai.scroll = 0;
        self.state.ai.scroll_x = 0;
        self.state.ai.follow = true;
        if !question.is_empty() {
            self.state.ai.entries.push(format!("> {question}"));
        }
    }

    /// Turn a finished question plus its context into a request, or queue it
    /// while the tool list is still loading.
    pub(crate) fn finish_ai_question(
        &mut self,
        question: String,
        attachments: Vec<crate::state::AiAttachment>,
    ) {
        let mut text_attachments = Vec::new();
        let mut images = Vec::new();
        for attachment in attachments {
            match attachment.image {
                Some(image) => images.push(image),
                None => text_attachments.push(attachment),
            }
        }
        let context = text_attachments
            .iter()
            .map(|attachment| {
                format!(
                    "<context path=\"{}\">\n{}\n</context>",
                    attachment.path, attachment.text
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        let text = if context.is_empty() {
            question.clone()
        } else if question.is_empty() {
            context
        } else {
            format!("{context}\n\n{question}")
        };
        let content = if images.is_empty() {
            json!(text)
        } else {
            let mut parts = Vec::new();
            if !text.is_empty() {
                parts.push(json!({"type": "text", "text": text}));
            }
            for image in images {
                parts.push(json!({
                    "type": "image",
                    "mimeType": image.mime,
                    "data": image.data
                }));
            }
            json!(parts)
        };
        self.prime_ai_tools();
        if self.ai_tools_pending() {
            self.state.ai.entries.push("[tools] loading...".to_string());
            self.state.ai.queued_question = Some(content);
            return;
        }
        self.start_ai_question(content);
    }

    fn start_ai_question(&mut self, content: Value) {
        self.state.ai.rounds = 0;
        self.ai_fallback_next = None;
        self.ai_compacted = false;
        self.ai_compact_dropped = None;
        self.ai_compact_manual = false;
        self.state
            .ai
            .conversation
            .push(json!({"role": "user", "content": content}));
        self.save_ai_history();
        self.start_ai_request();
    }

    pub(crate) fn try_start_queued_ai_turn(&mut self) {
        let Some(question) = self.state.ai.queued_question.clone() else {
            return;
        };
        if self.ai_tools_pending() {
            return;
        }
        self.state.ai.queued_question = None;
        self.state.ai.entries.push("[tools] ready".to_string());
        self.start_ai_question(question);
    }

    pub(crate) fn ai_context_pressure(&self, config: &crate::config::AiConfig) -> bool {
        let max = config.context_limit() as u64;
        max > 0
            && self.state.ai.last_prompt_tokens > 0
            && self.state.ai.last_prompt_tokens.saturating_mul(10) >= max.saturating_mul(9)
    }

    fn ai_budget_reason(&self) -> Option<String> {
        let tokens = self
            .state
            .ai
            .prompt_tokens
            .saturating_add(self.state.ai.completion_tokens);
        let max_tokens = self.state.config.ai.max_session_tokens;
        if max_tokens > 0 && tokens >= max_tokens as u64 {
            return Some(format!(
                "session token budget reached ({tokens}/{max_tokens})"
            ));
        }
        let input_price = self.state.config.ai.input_cost_per_million;
        let output_price = self.state.config.ai.output_cost_per_million;
        let cost = (self.state.ai.prompt_tokens as f64 * input_price
            + self.state.ai.completion_tokens as f64 * output_price)
            / 1_000_000.0;
        let max_cost = self.state.config.ai.max_session_cost_usd;
        if max_cost > 0.0 && cost >= max_cost {
            return Some(format!(
                "session cost budget reached (${cost:.4}/${max_cost:.4})"
            ));
        }
        None
    }

    fn stop_for_budget(&mut self, reason: &str) {
        self.close_pending_ai_tools(&format!("Tool not run: {reason}"), "budget");
        self.state.ai.entries.push(format!("[limit] {reason}"));
        self.notify(reason);
        if self.background_agent {
            self.stop_background_with_error(reason);
        } else {
            self.state.ai.busy = false;
        }
        self.save_ai_history();
        self.dirty = true;
    }

    pub(crate) fn start_ai_request(&mut self) {
        // A live task must never be replaced: dropping it cancels the request.
        if self.ai_task.is_some() {
            return;
        }
        if self.ai_compact_dropped.is_some() {
            return;
        }
        if let Some(reason) = self.ai_budget_reason() {
            self.stop_for_budget(&reason);
            return;
        }

        let base_config = self.state.config.ai.clone();
        let tools = self.ai_tool_definitions();
        let messages = self.ai_request_messages();
        let config = if crate::ai::messages_have_images(&messages) {
            base_config.vision_config()
        } else {
            base_config
        };
        if crate::ai::messages_have_images(&messages) && !config.accepts_image_input() {
            let message = format!("model {} accepts no image input", config.model);
            self.state.ai.entries.push(format!("[limit] {message}"));
            self.notify(message);
            self.state.ai.busy = false;
            return;
        }
        let mut trim_config = config.clone();
        if self.ai_context_pressure(&config) {
            trim_config.clear_model_configs();
            trim_config.max_context_tokens =
                (config.context_limit().saturating_mul(3) / 4).max(512);
        }
        let plan = crate::ai::trim_plan(&messages, &tools, &trim_config);
        if config.compact_history && !self.ai_compacted && !plan.dropped.is_empty() {
            self.ai_compacted = true;
            self.ai_compact_dropped = Some(plan.dropped.len());
            let summary = crate::ai::compaction_messages(
                &plan.dropped,
                config.max_tool_output_chars.max(2_000),
            );
            let summary_config = config.summary_config();
            let stats = crate::ai::trim_stats(&summary, &[], &summary_config);
            self.ai_request_trace = Some(super::AiRequestTrace {
                round: self.state.ai.rounds,
                model: summary_config.model.clone(),
                started: std::time::Instant::now(),
                original_messages: stats.original,
                sent_messages: stats.sent,
                estimated_tokens: stats.estimated_tokens,
            });
            self.ai_task = Some(crate::ai::spawn_chat(summary_config, summary, Vec::new()));
            self.ai_stream = None;
            self.state.ai.busy = true;
            self.state
                .ai
                .entries
                .push("[assistant] compacting...".to_string());
            self.dirty = true;
            return;
        }
        self.ai_compacted = false;
        self.state.ai.rounds += 1;
        let turn = json!({
            "round": self.state.ai.rounds,
            "model": config.model.clone(),
        });
        self.plugin_event_data("turn_start", turn);
        let stats = crate::ai::trim_stats(&messages, &tools, &trim_config);
        self.ai_request_trace = Some(super::AiRequestTrace {
            round: self.state.ai.rounds,
            model: config.model.clone(),
            started: std::time::Instant::now(),
            original_messages: stats.original,
            sent_messages: stats.sent,
            estimated_tokens: stats.estimated_tokens,
        });
        self.ai_task = None;
        self.ai_stream = None;
        self.ai_streamed = false;
        if config.stream {
            self.ai_stream = Some(crate::ai::spawn_stream(config, messages, tools));
        } else {
            self.ai_task = Some(crate::ai::spawn_chat(config, messages, tools));
        }
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push("[assistant] thinking...".to_string());
        self.dirty = true;
    }

    fn prime_ai_tools(&mut self) {
        let names: Vec<String> = self
            .mcp
            .as_ref()
            .map(|mcp| mcp.names().into_iter().map(str::to_string).collect())
            .unwrap_or_default();
        let mut failures = Vec::new();
        for name in names {
            if self.mcp_trusted(&name)
                && self
                    .mcp
                    .as_ref()
                    .is_some_and(|mcp| !mcp.failed(&name) && !mcp.tools_loaded(&name))
                && let Some(mcp) = self.mcp.as_mut()
                && let Err(error) = mcp.list_tools(&name)
            {
                failures.push(error);
            }
        }
        for failure in failures {
            self.notify(failure);
        }
    }

    fn ai_tools_pending(&self) -> bool {
        let Some(mcp) = self.mcp.as_ref() else {
            return false;
        };
        mcp.names()
            .into_iter()
            .any(|name| self.mcp_trusted(name) && !mcp.failed(name) && !mcp.tools_loaded(name))
    }

    fn ai_tool_capability(&self, server: &str, tool: &str) -> String {
        if server == crate::native::SERVER {
            return crate::native::capability(tool).to_string();
        }
        if server == crate::plugins::SERVER {
            return self
                .plugins
                .as_ref()
                .and_then(|plugins| plugins.tool_capability(tool))
                .unwrap_or("write")
                .to_string();
        }
        self.mcp
            .as_ref()
            .and_then(|mcp| mcp.tools(server))
            .and_then(|tools| tools.iter().find(|candidate| candidate.name == tool))
            .map(|tool| tool.capability().to_string())
            .unwrap_or_else(|| "unknown".to_string())
    }

    pub(crate) fn ai_tool_schema(&self, server: &str, tool: &str) -> Option<Value> {
        if server == crate::plugins::SERVER {
            return self.plugins.as_ref().and_then(|plugins| {
                plugins
                    .tool_definitions()
                    .into_iter()
                    .find(|(name, _, _)| name == tool)
                    .map(|(_, _, schema)| schema)
            });
        }
        if server == crate::native::SERVER {
            return crate::native::tools()
                .into_iter()
                .find(|(name, _)| *name == tool)
                .map(|(_, schema)| schema);
        }
        self.mcp
            .as_ref()
            .and_then(|mcp| mcp.tools(server))
            .and_then(|tools| tools.iter().find(|candidate| candidate.name == tool))
            .map(|tool| tool.input_schema.clone())
    }

    pub(crate) fn ai_tool_definitions(&mut self) -> Vec<Value> {
        let mut tools = Vec::new();
        let mut map = std::collections::BTreeMap::new();
        let plan_mode = self.state.ai.plan_mode;
        if let Some(mcp) = self.mcp.as_ref() {
            for server in mcp.names() {
                if let Some(server_tools) = mcp.tools(server) {
                    add_tool_definitions(
                        server,
                        server_tools,
                        &self.state.config.ai,
                        plan_mode,
                        &mut map,
                        &mut tools,
                    );
                }
            }
        }
        let script_verify = self.verify_names_for_script();
        for (name, schema) in crate::native::tools() {
            if !tool_allowed(&self.state.config.ai, crate::native::SERVER, name)
                || (plan_mode && crate::native::capability(name) != "read-only")
            {
                continue;
            }
            let api = format!("{}__{name}", crate::native::SERVER);
            map.insert(
                api.clone(),
                (crate::native::SERVER.to_string(), name.to_string()),
            );
            let description = if name == "code" {
                crate::ai::codemode::description(&self.state.explorer.root, &script_verify)
            } else {
                crate::native::description(name).to_string()
            };
            tools.push(json!({
                "type": "function",
                "function": {
                    "name": api,
                    "description": description,
                    "parameters": schema
                }
            }));
        }
        if let Some(plugins) = self.plugins.as_ref() {
            for (name, description, schema) in plugins.tool_definitions() {
                if !tool_allowed(&self.state.config.ai, crate::plugins::SERVER, &name)
                    || (plan_mode && plugins.tool_capability(&name) != Some("read-only"))
                {
                    continue;
                }
                let api = format!("{}__{name}", crate::plugins::SERVER);
                map.insert(
                    api.clone(),
                    (crate::plugins::SERVER.to_string(), name.clone()),
                );
                tools.push(json!({
                    "type": "function",
                    "function": {
                        "name": api,
                        "description": description,
                        "parameters": schema
                    }
                }));
            }
        }
        let verify_names: Vec<String> = self.state.config.ai.verify.keys().cloned().collect();
        if !plan_mode
            && !verify_names.is_empty()
            && tool_allowed(&self.state.config.ai, crate::native::SERVER, "verify")
        {
            let api = format!("{}__verify", crate::native::SERVER);
            map.insert(
                api.clone(),
                (crate::native::SERVER.to_string(), "verify".to_string()),
            );
            tools.push(json!({
                "type": "function",
                "function": {
                    "name": api,
                    "description": crate::native::description("verify"),
                    "parameters": crate::native::verify_schema(&verify_names)
                }
            }));
        }
        self.state.ai.tool_map = map;
        tools
    }

    pub(crate) fn pump_ai(&mut self) {
        self.pump_code();
        self.pump_ai_step();
        self.follow_ai_transcript();
    }

    fn pump_ai_step(&mut self) {
        if self.ai_stream.is_some() {
            self.pump_ai_stream();
            return;
        }
        let Some(task) = self.ai_task.as_ref() else {
            return;
        };
        let Some(result) = crate::ai::poll_task(task) else {
            return;
        };
        self.ai_task = None;
        if self.ai_branch_pending.is_some() {
            self.finish_ai_branch_summary(result);
            self.dirty = true;
            return;
        }
        if self.ai_compact_dropped.is_some() {
            self.finish_ai_compaction(result);
            self.dirty = true;
            return;
        }
        self.state.ai.busy = false;
        self.remove_thinking_entry();
        match result {
            Ok(reply) => self.finish_ai_reply(reply, false),
            Err(error) => {
                self.record_ai_trace("error", None, None, 0);
                if self.try_ai_fallback(&error) {
                    self.dirty = true;
                    return;
                }
                self.plugin_turn_end("error", 0);
                if self.background_agent {
                    self.objective_queue = false;
                    self.finish_objective("blocked");
                }
                self.background_agent = false;
                self.state.ai.entries.push(format!("[error] {error}"));
            }
        }
        self.dirty = true;
    }

    fn pump_ai_stream(&mut self) {
        let Some(task) = self.ai_stream.as_ref() else {
            return;
        };
        let mut events = Vec::new();
        while let Some(event) = task.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                crate::ai::StreamEvent::Delta(delta) => self.push_stream_delta(&delta),
                crate::ai::StreamEvent::ToolCallDelta {
                    index,
                    name,
                    arguments,
                } => self.push_stream_tool(index, &name, &arguments),
                crate::ai::StreamEvent::Done(reply) => {
                    self.ai_stream = None;
                    self.state.ai.busy = false;
                    self.remove_thinking_entry();
                    self.clear_ai_tool_previews();
                    let streamed = self.ai_streamed;
                    self.ai_streamed = false;
                    self.finish_ai_reply(reply, streamed);
                    break;
                }
                crate::ai::StreamEvent::Error(error) => {
                    let was_streamed = self.ai_streamed;
                    self.ai_stream = None;
                    self.clear_ai_tool_previews();
                    self.ai_streamed = false;
                    self.state.ai.busy = false;
                    self.remove_thinking_entry();
                    self.record_ai_trace("error", None, None, 0);
                    if !was_streamed && self.try_ai_fallback(&error) {
                        break;
                    }
                    self.plugin_turn_end("error", 0);
                    if self.background_agent {
                        self.objective_queue = false;
                        self.finish_objective("blocked");
                    }
                    self.background_agent = false;
                    self.state.ai.busy = false;
                    self.remove_thinking_entry();
                    if was_streamed {
                        self.state
                            .ai
                            .entries
                            .push("[stream interrupted]".to_string());
                    }
                    self.state.ai.entries.push(format!("[error] {error}"));
                    break;
                }
            }
        }
        self.dirty = true;
    }

    fn try_ai_fallback(&mut self, error: &str) -> bool {
        if error.to_ascii_lowercase().contains("cancelled") {
            return false;
        }
        let names = self.state.config.ai.fallback_providers.clone();
        if names.is_empty() {
            return false;
        }
        let mut next = self.ai_fallback_next.unwrap_or(0);
        while next < names.len() {
            let name = names[next].clone();
            next = next.saturating_add(1);
            if name == self.state.config.ai.active_provider
                || !self.state.config.ai.providers.contains_key(&name)
            {
                continue;
            }
            self.ai_fallback_next = Some(next);
            if self.state.config.ai.activate(&name) {
                let model = self.state.config.ai.model.clone();
                self.state
                    .ai
                    .entries
                    .push(format!("[fallback] {name} ({model})"));
                self.notify(format!("AI fallback: {name}"));
                self.start_ai_request();
                return true;
            }
        }
        self.ai_fallback_next = Some(next);
        false
    }

    fn push_stream_delta(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.remove_thinking_entry();
        if self.ai_streamed
            && let Some(last) = self.state.ai.entries.last_mut()
            && last.starts_with("[assistant] ")
        {
            last.push_str(delta);
            return;
        }
        self.ai_streamed = true;
        self.state.ai.entries.push(format!("[assistant] {delta}"));
    }

    fn push_stream_tool(&mut self, index: usize, name: &str, arguments: &str) {
        if name.is_empty() {
            return;
        }
        self.remove_thinking_entry();
        let preview = format!("[tool] {name} {}", crate::ai::truncate_text(arguments, 300));
        if let Some(position) = self.state.ai.tool_preview.get(&index).copied() {
            if let Some(line) = self.state.ai.entries.get_mut(position) {
                *line = preview;
                self.dirty = true;
                return;
            }
            self.state.ai.tool_preview.remove(&index);
        }
        self.state.ai.entries.push(preview);
        let position = self.state.ai.entries.len() - 1;
        self.state.ai.tool_preview.insert(index, position);
        self.dirty = true;
    }

    fn clear_ai_tool_previews(&mut self) {
        let mut positions: Vec<usize> = self.state.ai.tool_preview.values().copied().collect();
        positions.sort_unstable();
        positions.dedup();
        for position in positions.into_iter().rev() {
            if position < self.state.ai.entries.len() {
                self.state.ai.entries.remove(position);
            }
        }
        self.state.ai.tool_preview.clear();
    }

    fn remove_thinking_entry(&mut self) {
        if self
            .state
            .ai
            .entries
            .last()
            .is_some_and(|line| line == "[assistant] thinking...")
        {
            self.state.ai.entries.pop();
        }
    }

    fn record_ai_trace(
        &mut self,
        stop: &str,
        prompt_tokens: Option<u64>,
        completion_tokens: Option<u64>,
        tool_calls: usize,
    ) {
        let Some(trace) = self.ai_request_trace.take() else {
            return;
        };
        let call = super::audit::ModelRequest {
            round: trace.round,
            model: &trace.model,
            original_messages: trace.original_messages,
            sent_messages: trace.sent_messages,
            estimated_tokens: trace.estimated_tokens,
            latency: trace.started.elapsed(),
            stop,
            prompt_tokens,
            completion_tokens,
            tool_calls,
        };
        super::audit::model_request(&self.state, &call);
    }

    fn plugin_turn_end(&mut self, stop: &str, tool_calls: usize) {
        let data = json!({
            "round": self.state.ai.rounds,
            "stop": stop,
            "tool_calls": tool_calls,
        });
        self.plugin_event_data("turn_end", data);
    }

    pub(crate) fn plugin_tool_result(
        &mut self,
        id: &str,
        server: &str,
        tool: &str,
        is_error: bool,
        chars: usize,
    ) {
        let data = json!({
            "id": id,
            "server": server,
            "tool": tool,
            "error": is_error,
            "chars": chars,
        });
        self.plugin_event_data("tool_result", data);
    }

    fn record_reply_trace(&mut self, reply: &crate::ai::Reply) {
        let stop = if self.ai_budget_reason().is_some() {
            "budget"
        } else {
            "reply"
        };
        self.record_ai_trace(
            stop,
            reply.prompt_tokens,
            reply.completion_tokens,
            reply.tool_calls.len(),
        );
    }

    fn remove_compacting_entry(&mut self) {
        if self
            .state
            .ai
            .entries
            .last()
            .is_some_and(|line| line == "[assistant] compacting...")
        {
            self.state.ai.entries.pop();
        }
    }

    pub(crate) fn finish_ai_compaction(&mut self, result: Result<crate::ai::Reply, String>) {
        self.remove_compacting_entry();
        let manual = self.ai_compact_manual;
        self.ai_compact_manual = false;
        let dropped = self.ai_compact_dropped.take().unwrap_or(0);
        let mut compacted = false;
        match result {
            Ok(reply) => {
                compacted = true;
                self.state.ai.prompt_tokens = self
                    .state
                    .ai
                    .prompt_tokens
                    .saturating_add(reply.prompt_tokens.unwrap_or(0));
                self.state.ai.completion_tokens = self
                    .state
                    .ai
                    .completion_tokens
                    .saturating_add(reply.completion_tokens.unwrap_or(0));
                self.record_ai_trace("compact", reply.prompt_tokens, reply.completion_tokens, 0);
                self.replace_compacted(dropped, reply.content.unwrap_or_default().trim());
                if let Some(reason) = self.ai_budget_reason() {
                    self.stop_for_budget(&reason);
                    self.dirty = true;
                    return;
                }
            }
            Err(error) => {
                self.record_ai_trace("error", None, None, 0);
                self.state
                    .ai
                    .entries
                    .push(format!("[compact] {error}; continuing without summary"));
            }
        }
        if manual {
            self.state.ai.busy = false;
            self.save_ai_history();
            self.notify(if compacted {
                "AI context compacted"
            } else {
                "AI context not compacted"
            });
            self.dirty = true;
            return;
        }
        self.state.ai.busy = false;
        self.start_ai_request();
        self.dirty = true;
    }

    pub(crate) fn replace_compacted(&mut self, dropped: usize, summary: &str) {
        self.state.ai.checkpoint = None;
        self.state.ai.last_prompt_tokens = 0;
        let mut removed = 0;
        let mut index = 0;
        while removed < dropped && index < self.state.ai.conversation.len() {
            if self.state.ai.conversation[index]
                .get("role")
                .and_then(Value::as_str)
                == Some("system")
            {
                index += 1;
                continue;
            }
            self.state.ai.conversation.remove(index);
            removed += 1;
        }
        let summary = crate::ai::truncate_text(summary, 4_000);
        if !summary.is_empty() {
            let position = self
                .state
                .ai
                .conversation
                .iter()
                .take_while(|message| message.get("role").and_then(Value::as_str) == Some("system"))
                .count();
            // A summary is context, not a new instruction block: keeping it out
            // of the system prefix preserves prompt-cache stability and turn
            // ordering.
            self.state.ai.conversation.insert(
                position,
                json!({
                    "role": "user",
                    "content": format!("<conversation_summary>\n{summary}\n</conversation_summary>")
                }),
            );
        }
        if self.state.config.ai.persist_history {
            self.ensure_ai_session();
            if let Some(session) = self.ai_session.as_mut() {
                match session.compact(&summary, dropped) {
                    Ok(()) => {
                        self.ai_session_appended = self.state.ai.conversation.len();
                    }
                    Err(error) => {
                        self.ai_session_appended = 0;
                        self.notify(format!("AI session not compacted: {error}"));
                    }
                }
            }
            self.save_ai_history();
        }
    }

    fn rewrite_tool_call_arguments(&mut self, id: &str, arguments: &Value) {
        let Some(message) = self.state.ai.conversation.last_mut() else {
            return;
        };
        let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) else {
            return;
        };
        for call in calls {
            if call.get("id").and_then(Value::as_str) == Some(id)
                && let Some(function) = call.get_mut("function")
            {
                function["arguments"] = Value::String(arguments.to_string());
            }
        }
    }

    pub(crate) fn finish_ai_reply(&mut self, reply: crate::ai::Reply, streamed: bool) {
        self.state.ai.prompt_tokens = self
            .state
            .ai
            .prompt_tokens
            .saturating_add(reply.prompt_tokens.unwrap_or(0));
        self.state.ai.completion_tokens = self
            .state
            .ai
            .completion_tokens
            .saturating_add(reply.completion_tokens.unwrap_or(0));
        if let Some(prompt) = reply.prompt_tokens {
            self.state.ai.last_prompt_tokens = prompt;
        }
        self.record_reply_trace(&reply);
        let tool_calls = reply.tool_calls.len();
        self.state.ai.conversation.push(reply.message);
        if !streamed && let Some(content) = reply.content.filter(|text| !text.is_empty()) {
            self.state
                .ai
                .entries
                .extend(content.lines().map(str::to_string));
        }
        if let Some(reason) = self.ai_budget_reason() {
            for call in &reply.tool_calls {
                let content = format!("Tool not run: {reason}");
                self.state.ai.conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id.clone(),
                    "content": content,
                    "is_error": true
                }));
                self.state
                    .ai
                    .entries
                    .push(format!("[blocked] {}/{}: {reason}", call.name, call.id));
                self.plugin_tool_result(
                    &call.id,
                    "model",
                    &call.name,
                    true,
                    content.chars().count(),
                );
            }
            self.close_pending_ai_tools(&format!("Tool not run: {reason}"), "budget");
            self.plugin_turn_end("budget", tool_calls);
            self.stop_for_budget(&reason);
            return;
        }
        let mut handled_results = 0usize;
        for call in reply.tool_calls {
            let Some((server, tool)) = self.state.ai.tool_map.get(&call.name).cloned() else {
                super::audit::blocked(
                    &self.state,
                    &call.id,
                    "unknown",
                    &call.name,
                    &call.arguments,
                    "tool not offered",
                );
                self.state
                    .ai
                    .entries
                    .push(format!("[error] unknown tool {}", call.name));
                self.state.ai.conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": format!("Unknown tool {}", call.name),
                    "is_error": true
                }));
                handled_results += 1;
                continue;
            };
            let capability = self.ai_tool_capability(&server, &tool);
            let mut queued = AiToolCall {
                id: call.id.clone(),
                server: server.clone(),
                tool: tool.clone(),
                capability: capability.clone(),
                arguments: call.arguments.clone(),
            };
            let hook = self.plugin_tool_call(&queued);
            if let Some(reason) = hook.veto.filter(|reason| !reason.trim().is_empty()) {
                super::audit::blocked(
                    &self.state,
                    &queued.id,
                    &queued.server,
                    &queued.tool,
                    &queued.arguments,
                    &format!("plugin: {reason}"),
                );
                let content = format!("Tool call blocked by plugin: {reason}");
                self.state
                    .ai
                    .entries
                    .push(format!("[blocked] {server}/{tool} by plugin: {reason}"));
                self.state.ai.conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": queued.id.clone(),
                    "content": content,
                    "is_error": true
                }));
                self.plugin_tool_result(
                    &queued.id,
                    &queued.server,
                    &queued.tool,
                    true,
                    content.chars().count(),
                );
                handled_results += 1;
                continue;
            }
            if let Some(arguments) = hook.arguments {
                queued.arguments = arguments;
                self.rewrite_tool_call_arguments(&queued.id, &queued.arguments);
            }
            if let Some(schema) = self.ai_tool_schema(&queued.server, &queued.tool)
                && let Err(error) = crate::ai::tool_args::validate(&schema, &queued.arguments)
            {
                let content = format!("Invalid tool arguments: {error}");
                super::audit::blocked(
                    &self.state,
                    &queued.id,
                    &queued.server,
                    &queued.tool,
                    &queued.arguments,
                    "invalid arguments",
                );
                self.state
                    .ai
                    .entries
                    .push(format!("[error] {server}/{tool}: {content}"));
                self.state.ai.conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": queued.id.clone(),
                    "content": content,
                    "is_error": true
                }));
                self.plugin_tool_result(
                    &queued.id,
                    &queued.server,
                    &queued.tool,
                    true,
                    content.chars().count(),
                );
                handled_results += 1;
                continue;
            }
            self.state.ai.entries.push(format!(
                "[tool] {server}/{tool} [{capability}] {}",
                serde_json::to_string(&queued.arguments).unwrap_or_default()
            ));
            if server == crate::native::SERVER && (tool == "edit_file" || tool == "write_file") {
                let preview = if tool == "edit_file" {
                    crate::native::preview_edit(&self.state.explorer.root, &queued.arguments)
                } else {
                    crate::native::preview_write(&self.state.explorer.root, &queued.arguments)
                };
                match preview {
                    Ok(diff) => {
                        let diff = crate::ai::truncate_text(
                            &diff,
                            self.state.config.ai.max_tool_output_chars,
                        );
                        self.state
                            .ai
                            .entries
                            .extend(diff.lines().map(str::to_string));
                    }
                    Err(error) => self.state.ai.entries.push(format!("[diff] {error}")),
                }
            }
            if server == crate::native::SERVER && tool == "verify" {
                let name = queued.arguments.get("name").and_then(Value::as_str);
                match name.and_then(|name| self.state.config.ai.verify.get(name)) {
                    Some(spec) => self.state.ai.entries.push(format!(
                        "[verify] {} {}",
                        spec.command,
                        spec.args.join(" ")
                    )),
                    None => self
                        .state
                        .ai
                        .entries
                        .push("[verify] unknown command name".to_string()),
                }
            }
            self.state.ai.pending.push_back(queued);
        }
        self.plugin_turn_end("reply", tool_calls);
        if self.state.ai.pending.is_empty() {
            if handled_results > 0 {
                // The model received tool results and must be allowed to react
                // to them, even when every call was unknown.
                self.start_ai_request();
            } else {
                self.finish_background();
                self.maybe_idle_compact();
            }
        } else if self.background_agent {
            self.auto_allow_background_tool();
        } else {
            self.prompt_or_auto_allow();
        }
        self.save_ai_history();
    }

    fn prompt_or_auto_allow(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            return;
        };
        if self.ai_approval_decision(&call) == crate::ai::approval::Decision::Auto {
            self.allow_ai_tool();
            return;
        }
        let tier = crate::ai::approval::Tier::from_capability(&call.capability);
        let mut line = format!(
            "Allow {}/{} [{}]? [y] yes  [n] no  [a] session  [A] always  [d] folder  [D] always folder",
            call.server,
            call.tool,
            tier.label()
        );
        if let Some(folder) = self.ai_restricted_target(&call.arguments) {
            line.push_str(&format!("  [restricted: {folder}]"));
        }
        self.state.ai.follow = true;
        self.state.ai.entries.push(line);
        self.state.ai.busy = false;
        self.dirty = true;
    }

    fn verify_names_for_script(&self) -> Vec<String> {
        if self.state.ai.plan_mode
            || !tool_policy_allows(&self.state.config.ai, crate::native::SERVER, "verify")
        {
            return Vec::new();
        }
        self.state.config.ai.verify.keys().cloned().collect()
    }

    pub(crate) fn ai_approval_decision(&self, call: &AiToolCall) -> crate::ai::approval::Decision {
        let config = &self.state.config.ai;
        let mode = crate::ai::approval::Mode::parse(&config.approval_mode)
            .unwrap_or(crate::ai::approval::Mode::AlwaysAsk);
        let target = self.ai_call_target(&call.arguments);
        let granted = self.ai_granted(&call.server, &call.tool, target.as_deref());
        let restricted = self.ai_restricted_target(&call.arguments).is_some();
        crate::ai::approval::decide(
            mode,
            crate::ai::approval::Tier::from_capability(&call.capability),
            granted,
            restricted,
        )
    }

    fn ai_granted(&self, server: &str, tool: &str, target: Option<&str>) -> bool {
        let key = crate::ai::approval::grant_key(server, tool, target);
        if self.state.ai.session_grants.contains(&key) || self.approval_grants.contains(&key) {
            return true;
        }
        let Some(target) = target else {
            return false;
        };
        let mut dir = Some(std::path::Path::new(target));
        while let Some(path) = dir {
            let folder =
                crate::ai::approval::folder_grant_key(server, tool, &path.display().to_string());
            if self.state.ai.session_grants.contains(&folder)
                || self.approval_grants.contains(&folder)
            {
                return true;
            }
            dir = path.parent();
        }
        false
    }

    /// A script writes only where the normal per-target decision already allows
    /// it; plan mode and background agents never write from a script.
    fn ai_code_write_allowed(
        &self,
        server: &str,
        tool: &str,
        capability: &str,
        target: &str,
        arguments: &Value,
    ) -> crate::ai::codemode::Permission {
        use crate::ai::codemode::Permission;
        if self.state.ai.plan_mode {
            return Permission::Deny("plan mode is read-only".to_string());
        }
        if self.background_agent {
            return Permission::Deny("background agents cannot write from a script".to_string());
        }
        if server == crate::native::SERVER
            && tool == "verify"
            && arguments
                .get("name")
                .and_then(Value::as_str)
                .and_then(|name| self.state.config.ai.verify.get(name))
                .is_none()
        {
            return Permission::Deny("unknown verification command name".to_string());
        }
        if server == crate::native::SERVER && tool == "task" {
            if arguments
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .is_empty()
            {
                return Permission::Deny("prompt must be a non-empty string".to_string());
            }
            if arguments
                .get("allow_write")
                .is_some_and(|value| !value.is_boolean())
            {
                return Permission::Deny("allow_write must be a boolean".to_string());
            }
        }
        if server == crate::native::SERVER
            && tool == "tasks"
            && let Err(error) = batch_prompts(arguments)
        {
            return Permission::Deny(error);
        }
        let arguments = if server == crate::native::SERVER && tool == "verify" {
            arguments.clone()
        } else {
            let mut arguments = arguments.clone();
            if let (Some(object), false) = (arguments.as_object_mut(), target.is_empty()) {
                object
                    .entry("path")
                    .or_insert_with(|| Value::String(target.to_string()));
            }
            arguments
        };
        let call = AiToolCall {
            id: "code".to_string(),
            server: server.to_string(),
            tool: tool.to_string(),
            capability: capability.to_string(),
            arguments,
        };
        if self.ai_approval_decision(&call) == crate::ai::approval::Decision::Auto {
            return Permission::Allow;
        }
        Permission::Ask
    }

    /// Start a fresh `native/code` call. A write that needs approval pauses the
    /// execution and keeps it in state instead of finishing the tool call.
    fn start_code_tool(&mut self, call: &AiToolCall) {
        let code = call
            .arguments
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.state.ai.last_code = Some(code.to_string());
        self.spawn_code_pass(crate::ai::codemode::Execution::new(&call.id, code), false);
    }

    /// Run one pass on a worker thread and stream its logs and policy requests.
    fn spawn_code_pass(&mut self, mut execution: crate::ai::codemode::Execution, approved: bool) {
        if self.code_task.is_some() {
            self.notify("a code script is already running");
            return;
        }
        let root = self.state.explorer.root.clone();
        let git = self.state.config.git.binary.clone();
        let preview_chars = self.state.config.ai.max_tool_output_chars;
        let dirty: Vec<std::path::PathBuf> = self
            .state
            .documents
            .values()
            .filter(|document| document.dirty)
            .filter_map(|document| document.path.clone())
            .collect();
        let (sender, receiver) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = std::sync::Arc::clone(&cancel);
        let events = sender.clone();
        let policy_events = sender.clone();
        let log_events = sender.clone();
        let mcp_catalog = self.code_mcp_catalog();
        let verify_names = self.verify_names_for_script();
        let origin = execution.origin;
        let id = execution.id.clone();
        let audit_path = super::audit::path(&self.state);
        let audit_id = execution.id.clone();
        std::thread::spawn(move || {
            let wait_cancel = std::sync::Arc::clone(&worker_cancel);
            let policy = |request: &crate::ai::codemode::WriteRequest| {
                let (reply, wait) = std::sync::mpsc::sync_channel(1);
                let event = CodeEvent::Policy {
                    server: request.server.to_string(),
                    tool: request.tool.to_string(),
                    capability: request.capability.to_string(),
                    target: request.target.to_string(),
                    arguments: request.arguments.clone(),
                    reply,
                };
                if policy_events.send(event).is_err() {
                    return crate::ai::codemode::Permission::Deny(
                        "the editor stopped this script".to_string(),
                    );
                }
                wait.recv().unwrap_or_else(|_| {
                    crate::ai::codemode::Permission::Deny(
                        "the editor stopped this script".to_string(),
                    )
                })
            };
            let host_events = sender.clone();
            let host = |tool: &str, arguments: &Value| {
                let (reply, wait) = std::sync::mpsc::sync_channel(1);
                let event = CodeEvent::Host {
                    tool: tool.to_string(),
                    arguments: arguments.clone(),
                    reply,
                };
                if host_events.send(event).is_err() {
                    return Err("the editor stopped this script".to_string());
                }
                wait.recv()
                    .unwrap_or_else(|_| Err("the editor stopped this script".to_string()))
            };
            let mcp_events = sender.clone();
            let mcp_seq = std::sync::atomic::AtomicU64::new(0);
            let mcp_call = |server: &str, tool: &str, arguments: &Value| {
                let call_id = format!(
                    "code-mcp-{}",
                    mcp_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                );
                let (reply, wait) = std::sync::mpsc::sync_channel(1);
                let event = CodeEvent::Mcp {
                    call_id,
                    server: server.to_string(),
                    tool: tool.to_string(),
                    arguments: arguments.clone(),
                    reply,
                };
                if mcp_events.send(event).is_err() {
                    return Err("the editor stopped this script".to_string());
                }
                recv_mcp_reply(&wait, &wait_cancel)
            };
            let batch_events = sender.clone();
            let mcp_batch = |calls: &[(String, String, Value)]| {
                let mut replies = Vec::with_capacity(calls.len());
                for (server, tool, arguments) in calls {
                    let call_id = format!(
                        "code-mcp-{}",
                        mcp_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    );
                    let (reply, wait) = std::sync::mpsc::sync_channel(1);
                    let event = CodeEvent::Mcp {
                        call_id,
                        server: server.clone(),
                        tool: tool.clone(),
                        arguments: arguments.clone(),
                        reply,
                    };
                    replies.push(batch_events.send(event).ok().map(|()| wait));
                }
                replies
                    .into_iter()
                    .map(|wait| {
                        if wait_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                            return Err("script cancelled".to_string());
                        }
                        match wait {
                            Some(wait) => recv_mcp_reply(&wait, &wait_cancel),
                            None => Err("the editor stopped this script".to_string()),
                        }
                    })
                    .collect()
            };
            let stream = |line: &str| {
                let _ = log_events.send(CodeEvent::Log(line.to_string()));
            };
            let audit = |record: &crate::ai::codemode::CallRecord| {
                if let Some(path) = audit_path.as_deref() {
                    super::audit::code_call(
                        path,
                        &audit_id,
                        record.tool,
                        record.target,
                        record.ok,
                        record.detail,
                    );
                }
            };
            let frontend = crate::ai::codemode::Frontend {
                policy: &policy,
                host: Some(&host),
                mcp: &mcp_catalog,
                verify: &verify_names,
                mcp_call: Some(&mcp_call),
                mcp_batch: Some(&mcp_batch),
                log: Some(&stream),
                audit: Some(&audit),
                cancel: worker_cancel,
            };
            let (outcome, effects) = crate::ai::codemode::run_with(
                &mut execution,
                &root,
                &git,
                &dirty,
                preview_chars,
                &frontend,
                approved,
            );
            let _ = events.send(CodeEvent::Finished(Box::new(FinishedCode {
                execution,
                outcome,
                effects,
            })));
        });
        self.state.ai.busy = true;
        if origin == crate::ai::codemode::Origin::Model {
            self.state.ai.waiting = Some(AiWaiting {
                id,
                server: crate::native::SERVER.to_string(),
                tool: "code".to_string(),
                capability: "read-only".to_string(),
            });
        }
        self.code_task = Some(CodeTask {
            receiver,
            cancel,
            origin,
            cancelled: false,
        });
        self.dirty = true;
    }

    pub(crate) fn pump_code(&mut self) {
        enum Poll {
            Event(CodeEvent),
            Empty,
            Closed,
        }
        loop {
            let poll = match self.code_task.as_ref() {
                Some(task) => match task.receiver.try_recv() {
                    Ok(event) => Poll::Event(event),
                    Err(std::sync::mpsc::TryRecvError::Empty) => Poll::Empty,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Poll::Closed,
                },
                None => return,
            };
            match poll {
                Poll::Empty => return,
                Poll::Closed => {
                    self.code_task = None;
                    self.code_mcp.clear();
                    self.state.ai.busy = false;
                    self.dirty = true;
                    return;
                }
                Poll::Event(CodeEvent::Log(line)) => {
                    self.state.ai.entries.push(line);
                    self.state.ai.follow = true;
                    self.dirty = true;
                }
                Poll::Event(CodeEvent::Policy {
                    server,
                    tool,
                    capability,
                    target,
                    arguments,
                    reply,
                }) => {
                    let decision = self.ai_code_write_allowed(
                        &server,
                        &tool,
                        &capability,
                        &target,
                        &arguments,
                    );
                    let _ = reply.send(decision);
                }
                Poll::Event(CodeEvent::Host {
                    tool,
                    arguments,
                    reply,
                }) => {
                    self.handle_code_host(&tool, &arguments, reply);
                    self.dirty = true;
                }
                Poll::Event(CodeEvent::Mcp {
                    call_id,
                    server,
                    tool,
                    arguments,
                    reply,
                }) => {
                    self.start_code_mcp_call(&call_id, &server, &tool, &arguments, reply);
                    self.dirty = true;
                }
                Poll::Event(CodeEvent::Finished(finished)) => {
                    let cancelled = self
                        .code_task
                        .take()
                        .map(|task| task.cancelled)
                        .unwrap_or(false);
                    let FinishedCode {
                        execution,
                        outcome,
                        effects,
                    } = *finished;
                    self.finish_code_pass(execution, outcome, effects, cancelled);
                    return;
                }
            }
        }
    }

    fn handle_code_host(
        &mut self,
        tool: &str,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        if tool == "git_commit" {
            self.start_code_git_commit(arguments, reply);
        } else if tool == "verify" {
            self.start_code_verify(arguments, reply);
        } else if tool == "task" {
            self.start_code_task(arguments, reply);
        } else if tool == "tasks" {
            self.start_code_tasks(arguments, reply);
        } else if crate::ai::codemode::is_mcp_resource(tool) {
            self.start_code_mcp_resource(tool, arguments, reply);
        } else if crate::ai::codemode::is_lsp_tool(tool) {
            self.start_code_lsp(tool, arguments, reply);
        } else {
            let result = self.run_code_host_tool(tool, arguments);
            let _ = reply.send(result);
        }
    }

    fn finish_code_pass(
        &mut self,
        mut execution: crate::ai::codemode::Execution,
        outcome: crate::ai::codemode::Outcome,
        effects: crate::ai::codemode::Effects,
        cancelled: bool,
    ) {
        self.code_mcp.clear();
        let (failure, applied) = self.apply_code_effects(effects);
        execution.applied.extend(applied);
        if cancelled {
            self.state.ai.busy = false;
            self.record_code_history(&execution, "cancelled");
            self.record_code_rollback(&execution);
            self.save_ai_history();
            self.dirty = true;
            return;
        }
        match outcome {
            crate::ai::codemode::Outcome::Done(text) => {
                let result = match failure {
                    Some(error) => Err(error),
                    None => Ok(text),
                };
                self.record_code_rollback(&execution);
                self.finish_code(&execution, result);
            }
            crate::ai::codemode::Outcome::Failed(error) => {
                self.record_code_rollback(&execution);
                self.finish_code(&execution, Err(failure.unwrap_or(error)));
            }
            crate::ai::codemode::Outcome::Paused(pending) => {
                if let Some(error) = failure {
                    self.state.ai.entries.push(format!("[error] {error}"));
                }
                self.state.ai.waiting = None;
                self.state.ai.code_run = Some(execution);
                self.persist_code_run();
                self.save_ai_history();
                self.prompt_code_pause(&pending);
            }
        }
    }

    /// Resume the paused script. `grant` is `(persistent, folder)`; `None`
    /// approves this call only.
    pub(crate) fn approve_code_pause(&mut self, grant: Option<(bool, bool)>) {
        let Some(pending) = self
            .state
            .ai
            .code_run
            .as_ref()
            .and_then(|execution| execution.paused.clone())
        else {
            return;
        };
        if let Some((persistent, folder)) = grant {
            let call = Self::code_pause_call(&pending);
            if folder {
                self.remember_folder_grant(&call, persistent);
            } else {
                self.remember_grant(&call, persistent);
            }
        }
        super::audit::decision(&self.state, &Self::code_pause_call(&pending), "allowed");
        self.state
            .ai
            .entries
            .push(format!("[approved] {}/{}", pending.server, pending.tool));
        let Some(execution) = self.state.ai.code_run.take() else {
            return;
        };
        self.clear_stored_code();
        self.spawn_code_pass(execution, true);
    }

    pub(crate) fn deny_code_pause(&mut self) {
        self.clear_stored_code();
        let Some(execution) = self.state.ai.code_run.take() else {
            return;
        };
        self.record_code_rollback(&execution);
        self.record_code_history(&execution, "denied");
        let Some(pending) = execution.paused.clone() else {
            self.finish_code(&execution, Err("code: no pending action".to_string()));
            return;
        };
        super::audit::decision(&self.state, &Self::code_pause_call(&pending), "denied");
        let content = format!("{}/{} denied by user.", pending.server, pending.tool);
        self.state
            .ai
            .entries
            .push(format!("[denied] {}/{}", pending.server, pending.tool));
        if execution.origin == crate::ai::codemode::Origin::Model {
            self.state.ai.conversation.push(json!({
                "role": "tool",
                "tool_call_id": execution.id.clone(),
                "content": content,
                "is_error": true
            }));
            self.plugin_tool_result(
                &execution.id,
                crate::native::SERVER,
                "code",
                true,
                content.chars().count(),
            );
        } else {
            self.state.ai.entries.push(content);
        }
        self.state.ai.busy = false;
        self.save_ai_history();
        self.dirty = true;
    }

    fn finish_code(
        &mut self,
        execution: &crate::ai::codemode::Execution,
        result: Result<String, String>,
    ) {
        self.clear_stored_code();
        self.record_code_history(
            execution,
            if result.is_ok() {
                "completed"
            } else {
                "failed"
            },
        );
        if execution.origin == crate::ai::codemode::Origin::User {
            let line = match &result {
                Ok(text) => format!("[code] done: {text}"),
                Err(error) => format!("[code] failed: {error}"),
            };
            self.state
                .ai
                .entries
                .extend(line.lines().map(str::to_string));
            self.state.ai.entries.push(format!(
                "[code] {} call(s) ({} MCP), {} ms",
                execution.calls(),
                execution.mcp_calls(),
                execution.millis()
            ));
            self.state.ai.busy = false;
            self.save_ai_history();
            self.dirty = true;
            return;
        }
        let id = execution.id.clone();
        self.state.ai.waiting = Some(AiWaiting {
            id: id.clone(),
            server: crate::native::SERVER.to_string(),
            tool: "code".to_string(),
            capability: "read-only".to_string(),
        });
        match result {
            Ok(text) => self.finish_ai_tool(
                &id,
                crate::native::SERVER,
                "code",
                &[ToolContent::Text(text)],
                false,
            ),
            Err(error) => self.finish_ai_tool(
                &id,
                crate::native::SERVER,
                "code",
                &[ToolContent::Text(error)],
                true,
            ),
        }
    }

    fn record_code_history(&mut self, execution: &crate::ai::codemode::Execution, status: &str) {
        self.state.ai.code_history.insert(
            0,
            crate::ai::codemode::CodeHistoryEntry {
                status: status.to_string(),
                writes: execution.writes(),
                calls: execution.calls(),
                mcp_calls: execution.mcp_calls(),
                millis: execution.millis(),
                at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|age| age.as_secs())
                    .unwrap_or_default(),
                code: execution.code.clone(),
                origin: execution.origin,
            },
        );
        self.state.ai.code_history.truncate(20);
        self.save_code_history();
    }

    /// Persist code-mode history so `ai_code_history` and `ai_code_rerun`
    /// still work after a restart.
    fn save_code_history(&mut self) {
        if !self.state.config.ai.persist_history {
            return;
        }
        let root = self.state.explorer.root.clone();
        if let Err(error) = crate::ai::codemode::save_history(&root, &self.state.ai.code_history) {
            self.notify(format!("code history not saved: {error}"));
        }
    }

    /// Restore code-mode history saved before quitting.
    pub(crate) fn restore_code_history(&mut self) {
        if !self.state.config.ai.persist_history {
            return;
        }
        match crate::ai::codemode::load_history(&self.state.explorer.root) {
            Ok(entries) if !entries.is_empty() => self.state.ai.code_history = entries,
            Ok(_) => {}
            Err(error) => self
                .state
                .ai
                .entries
                .push(format!("[code] history not loaded: {error}")),
        }
    }

    /// Run a script from a user command instead of a model tool call.
    pub(crate) fn start_user_code(&mut self, code: String) {
        if self.state.ai.code_run.is_some() || self.code_task.is_some() {
            self.notify("a code script is already running");
            return;
        }
        let id = format!(
            "code-user-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|age| age.as_nanos())
                .unwrap_or_default()
        );
        self.state.ai.last_code = Some(code.clone());
        let preview = code.lines().next().unwrap_or_default().trim().to_string();
        self.state
            .ai
            .entries
            .push(format!("[code] running {preview}"));
        self.spawn_code_pass(crate::ai::codemode::Execution::user(id, code), false);
    }

    pub(crate) fn rerun_last_code(&mut self) {
        let Some(entry) = self.state.ai.code_history.first().cloned() else {
            self.notify("no code execution to re-run");
            return;
        };
        self.start_user_code(entry.code);
    }

    pub(crate) fn print_code_history(&mut self) {
        if self.state.ai.code_history.is_empty() {
            self.notify("no code execution history");
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|age| age.as_secs())
            .unwrap_or_default();
        for (index, entry) in self.state.ai.code_history.iter().enumerate() {
            let preview = entry.code.lines().next().unwrap_or_default().trim();
            let origin = match entry.origin {
                crate::ai::codemode::Origin::Model => "model",
                crate::ai::codemode::Origin::User => "user",
            };
            self.state.ai.entries.push(format!(
                "[code] #{} {} {} write(s), {} call(s) ({} MCP), {} ms, {} ago ({origin}): {}",
                index + 1,
                entry.status,
                entry.writes,
                entry.calls,
                entry.mcp_calls,
                entry.millis,
                human_age(now.saturating_sub(entry.at)),
                preview
            ));
        }
        self.state.ai.follow = true;
        self.dirty = true;
    }

    fn conversation_has_unanswered_call(conversation: &[Value], id: &str) -> bool {
        let called = conversation.iter().any(|message| {
            message
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|calls| {
                    calls
                        .iter()
                        .any(|call| call.get("id").and_then(Value::as_str) == Some(id))
                })
        });
        let answered = conversation.iter().any(|message| {
            message.get("role").and_then(Value::as_str) == Some("tool")
                && message.get("tool_call_id").and_then(Value::as_str) == Some(id)
        });
        called && !answered
    }

    fn persist_code_run(&mut self) {
        if !self.state.config.ai.persist_history {
            return;
        }
        let root = self.state.explorer.root.clone();
        let result = {
            let Some(execution) = self.state.ai.code_run.as_ref() else {
                return;
            };
            crate::ai::codemode::store(&root, execution)
        };
        if let Err(error) = result {
            self.state
                .ai
                .entries
                .push(format!("[code] paused script not saved: {error}"));
            self.notify("paused script will not survive a restart");
        }
    }

    fn clear_stored_code(&self) {
        crate::ai::codemode::clear(&self.state.explorer.root);
    }

    /// Restore a paused execution saved before quitting. Returns the tool call
    /// id that must stay unanswered so the dangling-call repair skips it.
    pub(crate) fn restore_code_run(&mut self) -> Option<String> {
        if !self.state.config.ai.persist_history {
            return None;
        }
        let root = self.state.explorer.root.clone();
        if let Some(path) = crate::ai::codemode::stored_path(&root)
            && let Ok(modified) = std::fs::metadata(&path).and_then(|metadata| metadata.modified())
            && pause_expired(modified, std::time::SystemTime::now())
        {
            crate::ai::codemode::clear(&root);
            self.state
                .ai
                .entries
                .push("[code] paused script expired".to_string());
            return None;
        }
        let execution = match crate::ai::codemode::load(&root) {
            Ok(Some(execution)) => execution,
            Ok(None) => return None,
            Err(error) => {
                self.state
                    .ai
                    .entries
                    .push(format!("[code] paused script not loaded: {error}"));
                return None;
            }
        };
        let id = execution.id.clone();
        let pending = execution.paused.clone()?;
        if execution.origin == crate::ai::codemode::Origin::Model
            && !Self::conversation_has_unanswered_call(&self.state.ai.conversation, &id)
        {
            crate::ai::codemode::clear(&root);
            return None;
        }
        let keep = execution.origin == crate::ai::codemode::Origin::Model;
        let mut execution = execution;
        execution.applied.clear();
        self.state.ai.code_run = Some(execution);
        self.state.ai.busy = false;
        self.prompt_code_pause(&pending);
        self.state
            .ai
            .entries
            .push("[code] restored a paused script".to_string());
        self.dirty = true;
        keep.then_some(id)
    }

    fn prompt_code_pause(&mut self, pending: &crate::ai::codemode::Pending) {
        let tier = crate::ai::approval::Tier::from_capability(pending.capability());
        if pending.server == crate::native::SERVER && pending.tool == "verify" {
            let name = pending.arguments.get("name").and_then(Value::as_str);
            match name.and_then(|name| self.state.config.ai.verify.get(name)) {
                Some(spec) => self.state.ai.entries.push(format!(
                    "[verify] {} {}",
                    spec.command,
                    spec.args.join(" ")
                )),
                None => self
                    .state
                    .ai
                    .entries
                    .push("[verify] unknown command name".to_string()),
            }
        }
        let mut line = format!(
            "Allow {}/{} [{}]? [y] yes  [n] no  [a] session  [A] always  [d] folder  [D] always folder",
            pending.server,
            pending.tool,
            tier.label()
        );
        if let Some(folder) = self.ai_restricted_target(&pending.arguments) {
            line.push_str(&format!("  [restricted: {folder}]"));
        }
        self.state.ai.follow = true;
        self.state.ai.entries.push(line);
        self.state.ai.busy = false;
        self.dirty = true;
    }

    fn record_code_rollback(&mut self, execution: &crate::ai::codemode::Execution) {
        if execution.applied.is_empty() {
            return;
        }
        self.state.ai.code_rollback = Some(crate::state::CodeRollback {
            id: execution.id.clone(),
            writes: execution.applied.clone(),
        });
    }

    fn apply_code_effects(
        &mut self,
        effects: crate::ai::codemode::Effects,
    ) -> (Option<String>, Vec<(String, String)>) {
        let applied = effects.applied;
        for undo in effects.undo {
            self.native_undo.push(undo);
        }
        for preview in effects.previews {
            self.state
                .ai
                .entries
                .extend(preview.lines().map(str::to_string));
        }
        for write in effects.writes {
            crate::logging::event("code_write", json!({"write": &write}));
            self.state.ai.entries.push(format!("[write] {write}"));
        }
        let reload: Vec<_> = self
            .state
            .documents
            .values()
            .filter_map(|document| {
                let path = document.path.as_deref()?;
                effects
                    .reload
                    .iter()
                    .any(|target| super::same_path(path, target))
                    .then_some(document.id)
            })
            .collect();
        let mut failure = None;
        for id in reload {
            if let Err(error) = self.reload_document(id) {
                failure.get_or_insert(format!("reload after write: {error}"));
            }
        }
        (failure, applied)
    }

    fn code_pause_call(pending: &crate::ai::codemode::Pending) -> AiToolCall {
        AiToolCall {
            id: "code".to_string(),
            server: pending.server.clone(),
            tool: pending.tool.clone(),
            capability: pending.capability().to_string(),
            arguments: pending.arguments.clone(),
        }
    }

    fn handle_code_pause_key(&mut self, combo: KeyCombo) {
        self.state.ai.follow = true;
        match combo.code {
            KeyCode::Char('y') | KeyCode::Enter => self.approve_code_pause(None),
            KeyCode::Char('A') => self.approve_code_pause(Some((true, false))),
            KeyCode::Char('a')
                if combo
                    .mods
                    .contains(ratatui::crossterm::event::KeyModifiers::SHIFT) =>
            {
                self.approve_code_pause(Some((true, false)))
            }
            KeyCode::Char('a') => self.approve_code_pause(Some((false, false))),
            KeyCode::Char('D') => self.approve_code_pause(Some((true, true))),
            KeyCode::Char('d')
                if combo
                    .mods
                    .contains(ratatui::crossterm::event::KeyModifiers::SHIFT) =>
            {
                self.approve_code_pause(Some((true, true)))
            }
            KeyCode::Char('d') => self.approve_code_pause(Some((false, true))),
            KeyCode::Char('n') | KeyCode::Esc => self.deny_code_pause(),
            _ => {}
        }
    }

    pub(crate) fn ai_call_target(&self, arguments: &Value) -> Option<String> {
        let raw = arguments
            .get("path")
            .and_then(Value::as_str)
            .or_else(|| arguments.get("cwd").and_then(Value::as_str))?;
        let root = &self.state.explorer.root;
        let candidate = if std::path::Path::new(raw).is_absolute() {
            std::path::PathBuf::from(raw)
        } else {
            root.join(raw)
        };
        Some(canonicalish(&candidate).display().to_string())
    }

    pub(crate) fn ai_restricted_target(&self, arguments: &Value) -> Option<String> {
        let target = std::path::PathBuf::from(self.ai_call_target(arguments)?);
        let root = &self.state.explorer.root;
        for folder in &self.state.config.ai.restricted_folders {
            let folder = expand_home(folder);
            let folder = if folder.is_absolute() {
                folder
            } else {
                root.join(folder)
            };
            let folder = canonicalish(&folder);
            if target.starts_with(&folder) {
                return Some(folder.display().to_string());
            }
        }
        None
    }

    fn allow_ai_tool_for_session(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            return;
        };
        self.remember_grant(&call, false);
        self.allow_ai_tool();
    }

    fn allow_ai_tool_persistent(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            return;
        };
        self.remember_grant(&call, true);
        self.allow_ai_tool();
    }

    fn remember_grant(&mut self, call: &AiToolCall, persistent: bool) {
        if self.ai_restricted_target(&call.arguments).is_some() {
            self.notify(if persistent {
                "restricted folder: approval is not remembered"
            } else {
                "restricted folder: approval applies to this call only"
            });
            return;
        }
        let target = self.ai_call_target(&call.arguments);
        let root = canonicalish(&self.state.explorer.root);
        let key = match target.as_deref() {
            Some(target) if std::path::Path::new(target).starts_with(&root) => {
                // A grant for a path inside the workspace covers the whole
                // project for that tool, not just that one file.
                crate::ai::approval::folder_grant_key(
                    &call.server,
                    &call.tool,
                    &root.display().to_string(),
                )
            }
            target => crate::ai::approval::grant_key(&call.server, &call.tool, target),
        };
        if persistent {
            let added = self.approval_grants.insert(key.clone());
            if let Err(error) = crate::ai::approval_cache::save(&self.approval_grants) {
                if added {
                    self.approval_grants.remove(&key);
                }
                self.notify(format!("approval not remembered: {error}"));
            }
        } else {
            self.state.ai.session_grants.insert(key);
        }
    }

    pub(crate) fn export_ai_session(&mut self) {
        if self.state.ai.entries.is_empty() && self.state.ai.conversation.is_empty() {
            self.notify("nothing to export");
            return;
        }
        let result = crate::ai::export::write(
            &self.state.explorer.root,
            &self.state.config.ai.model,
            &self.state.ai.entries,
            &self.state.ai.conversation,
        );
        match result {
            Ok(path) => self.notify(format!("AI session exported to {}", path.display())),
            Err(error) => self.notify(format!("AI session not exported: {error}")),
        }
        self.dirty = true;
    }

    pub(crate) fn cleanup_ai_storage(&mut self) {
        match crate::ai::storage::cleanup_now() {
            Ok(report) => self.notify(format!(
                "AI cleanup: {} spill file(s), {} corrupt session(s), {} archive(s), {} KiB freed",
                report.spill_files,
                report.corrupt_files,
                report.archive_files,
                report.bytes / 1024
            )),
            Err(error) => self.notify(format!("AI cleanup failed: {error}")),
        }
        self.dirty = true;
    }

    fn allow_ai_folder_session(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            return;
        };
        self.remember_folder_grant(&call, false);
        self.allow_ai_tool();
    }

    fn allow_ai_folder_persistent(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            return;
        };
        self.remember_folder_grant(&call, true);
        self.allow_ai_tool();
    }

    fn remember_folder_grant(&mut self, call: &AiToolCall, persistent: bool) {
        if self.ai_restricted_target(&call.arguments).is_some() {
            self.notify("restricted folder: approval applies to this call only");
            return;
        }
        let Some(target) = self.ai_call_target(&call.arguments) else {
            self.notify("this tool call has no path target; approving once");
            return;
        };
        let path = std::path::PathBuf::from(target);
        let folder = if path.is_dir() {
            path
        } else {
            path.parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or(path)
        };
        let key = crate::ai::approval::folder_grant_key(
            &call.server,
            &call.tool,
            &folder.display().to_string(),
        );
        if persistent {
            let added = self.approval_grants.insert(key.clone());
            if let Err(error) = crate::ai::approval_cache::save(&self.approval_grants) {
                if added {
                    self.approval_grants.remove(&key);
                }
                self.notify(format!("folder approval not remembered: {error}"));
            }
        } else {
            self.state.ai.session_grants.insert(key);
        }
    }

    fn maybe_idle_compact(&mut self) {
        let config = self.state.config.ai.clone();
        if !config.idle_compact
            || self.ai_turn_active()
            || self.ai_compacted
            || self.ai_compact_dropped.is_some()
        {
            return;
        }
        let messages = self.ai_request_messages();
        if !idle_compact_due(&messages, &config)
            || manual_compaction_dropped(&messages, &config).is_empty()
        {
            return;
        }
        self.ai_compacted = true;
        self.state
            .ai
            .entries
            .push("[compact] context pressure; compacting...".to_string());
        self.compact_ai_history();
    }

    pub(crate) fn compact_ai_history(&mut self) {
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        let config = self.state.config.ai.clone();
        let messages = self.ai_request_messages();
        let dropped = manual_compaction_dropped(&messages, &config);
        if dropped.is_empty() {
            self.notify("nothing to compact");
            return;
        }
        let summary =
            crate::ai::compaction_messages(&dropped, config.max_tool_output_chars.max(2_000));
        let summary_config = config.summary_config();
        let stats = crate::ai::trim_stats(&summary, &[], &summary_config);
        self.ai_request_trace = Some(super::AiRequestTrace {
            round: self.state.ai.rounds,
            model: summary_config.model.clone(),
            started: std::time::Instant::now(),
            original_messages: stats.original,
            sent_messages: stats.sent,
            estimated_tokens: stats.estimated_tokens,
        });
        self.ai_compact_dropped = Some(dropped.len());
        self.ai_compact_manual = true;
        self.ai_task = Some(crate::ai::spawn_chat(summary_config, summary, Vec::new()));
        self.ai_stream = None;
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push("[assistant] compacting...".to_string());
        self.dirty = true;
    }

    pub(crate) fn rotate_ai_session(&mut self) {
        if !self.state.config.ai.persist_history {
            self.notify("enable persist_history to rotate the AI session");
            return;
        }
        if self.ai_turn_active() {
            self.notify("finish or cancel the active AI turn first");
            return;
        }
        self.sync_ai_session();
        let root = self.state.explorer.root.clone();
        let result = match self.ai_session.as_mut() {
            Some(session) => session.rotate(&root),
            None => Err("AI session is unavailable".to_string()),
        };
        match result {
            Ok(archive) => {
                self.ai_session_appended = self.state.ai.conversation.len();
                self.state
                    .ai
                    .entries
                    .push(format!("[session] archived to {}", archive.display()));
                self.save_ai_history();
                self.notify("AI session archived and compacted");
            }
            Err(error) => self.notify(format!("AI session not rotated: {error}")),
        }
        self.dirty = true;
    }

    pub(crate) fn list_ai_approvals(&mut self) {
        if self.approval_grants.is_empty() {
            self.notify("no remembered AI approvals");
            return;
        }
        self.open_ai();
        let mut keys: Vec<&String> = self.approval_grants.iter().collect();
        keys.sort();
        self.state
            .ai
            .entries
            .push(format!("[approvals] {} remembered", keys.len()));
        for key in keys {
            let label = crate::ai::approval::parse_grant(key)
                .map(|view| view.label())
                .unwrap_or_else(|| key.clone());
            self.state.ai.entries.push(format!("  {label}"));
        }
        self.notify("remembered AI approvals are in the panel");
        self.dirty = true;
    }

    pub(crate) fn open_ai_forget_approval(&mut self) {
        let mut keys: Vec<String> = self.approval_grants.iter().cloned().collect();
        if keys.is_empty() {
            self.notify("no remembered AI approvals");
            return;
        }
        keys.sort();
        let candidates: Vec<String> = keys
            .iter()
            .map(|key| {
                crate::ai::approval::parse_grant(key)
                    .map(|view| view.label())
                    .unwrap_or_else(|| key.clone())
            })
            .collect();
        self.state.ai.approval_picks = keys;
        let mut prompt = PromptState::new(PromptKind::AiApproval);
        prompt.set_candidates(candidates);
        self.state.mode = InputMode::Prompt(prompt);
        self.dirty = true;
    }

    pub(crate) fn submit_ai_forget_approval(&mut self, prompt: PromptState) {
        let Some(key) = self.state.ai.approval_picks.get(prompt.selected).cloned() else {
            self.state.ai.approval_picks.clear();
            return;
        };
        if self.approval_grants.remove(&key) {
            if let Err(error) = crate::ai::approval_cache::save(&self.approval_grants) {
                self.approval_grants.insert(key);
                self.notify(format!("approval not removed: {error}"));
            } else {
                self.notify("remembered approval removed");
            }
        }
        self.state.ai.approval_picks.clear();
        self.dirty = true;
    }

    pub(crate) fn forget_ai_approvals(&mut self) {
        match crate::ai::approval_cache::clear() {
            Ok(()) => {
                self.approval_grants.clear();
                self.notify("remembered AI approvals cleared");
            }
            Err(error) => self.notify(format!("AI approvals not cleared: {error}")),
        }
        self.dirty = true;
    }

    fn close_pending_ai_tools(&mut self, content: &str, reason: &str) {
        let pending: Vec<AiToolCall> = self.state.ai.pending.drain(..).collect();
        for call in pending {
            super::audit::blocked(
                &self.state,
                &call.id,
                &call.server,
                &call.tool,
                &call.arguments,
                reason,
            );
            self.state.ai.conversation.push(json!({
                "role": "tool",
                "tool_call_id": call.id.clone(),
                "content": content,
                "is_error": true
            }));
            self.plugin_tool_result(
                &call.id,
                &call.server,
                &call.tool,
                true,
                content.chars().count(),
            );
        }
    }

    pub(crate) fn allow_ai_tool(&mut self) {
        let Some(call) = self.state.ai.pending.front().cloned() else {
            return;
        };
        if !tool_allowed(&self.state.config.ai, &call.server, &call.tool) {
            self.close_pending_ai_tools("Tool call blocked by tool policy.", "tool policy");
            self.state
                .ai
                .entries
                .push("[blocked] tool call(s) by tool policy".to_string());
            if self.background_agent {
                self.stop_background_with_error("background agent tool policy blocked the request");
            } else {
                self.state.ai.busy = false;
            }
            self.save_ai_history();
            return;
        }
        if self.state.ai.plan_mode && call.capability != "read-only" {
            let content = format!(
                "Tool call blocked by plan mode: {}/{} is {}.",
                call.server, call.tool, call.capability
            );
            super::audit::blocked(
                &self.state,
                &call.id,
                &call.server,
                &call.tool,
                &call.arguments,
                "plan mode",
            );
            self.close_pending_ai_tools(&content, "plan mode");
            self.state.ai.entries.push(format!(
                "[blocked] {}/{} by plan mode",
                call.server, call.tool
            ));
            if self.background_agent {
                self.stop_background_with_error("background agent tool call blocked by plan mode");
            } else {
                self.state.ai.busy = false;
            }
            self.save_ai_history();
            return;
        }
        if call.server == crate::native::SERVER {
            self.state.ai.pending.pop_front();
            self.allow_native_tool(call);
            return;
        }
        if call.server == crate::plugins::SERVER {
            self.state.ai.pending.pop_front();
            let waiting = AiWaiting {
                id: call.id.clone(),
                server: call.server.clone(),
                tool: call.tool.clone(),
                capability: call.capability.clone(),
            };
            self.state.ai.waiting = Some(waiting);
            let result = match self.plugins.as_mut() {
                Some(plugins) => plugins.invoke_tool(&call.tool, &call.arguments),
                None => Err("Lua plugins are unavailable".to_string()),
            };
            match result {
                Ok(outcome) => self.finish_ai_tool(
                    &call.id,
                    crate::plugins::SERVER,
                    &call.tool,
                    &[ToolContent::Text(outcome.text)],
                    outcome.is_error,
                ),
                Err(error) => self.finish_ai_tool(
                    &call.id,
                    crate::plugins::SERVER,
                    &call.tool,
                    &[ToolContent::Text(error)],
                    true,
                ),
            }
            return;
        }
        if self.mcp.is_none() {
            self.close_pending_ai_tools(
                "Tool call not run: MCP manager unavailable.",
                "MCP manager unavailable",
            );
            self.state
                .ai
                .entries
                .push("[error] MCP manager unavailable".to_string());
            if self.background_agent {
                self.stop_background_with_error("background agent cannot reach MCP");
            } else {
                self.state.ai.busy = false;
            }
            return;
        }
        self.state.ai.pending.pop_front();
        let result = self.mcp.as_mut().expect("checked").call_tool_tagged(
            &call.server,
            &call.tool,
            call.arguments.clone(),
            &call.id,
        );
        match result {
            Ok(()) => {
                super::audit::decision(&self.state, &call, "allowed");
                self.state.ai.waiting = Some(AiWaiting {
                    id: call.id,
                    server: call.server,
                    tool: call.tool,
                    capability: call.capability,
                });
                self.state.ai.busy = true;
                self.state.ai.entries.push("[tool] running...".to_string());
            }
            Err(error) => {
                super::audit::blocked(
                    &self.state,
                    &call.id,
                    &call.server,
                    &call.tool,
                    &call.arguments,
                    &error,
                );
                self.state.ai.entries.push(format!("[error] {error}"));
                self.state.ai.conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id,
                    "content": format!("Tool call failed: {error}"),
                    "is_error": true
                }));
                self.close_pending_ai_tools(
                    "Tool call was not run.",
                    "not run after previous failure",
                );
                self.state.ai.busy = false;
            }
        }
    }

    fn start_special_native_tool(&mut self, call: &AiToolCall) -> bool {
        if call.tool == "lsp_apply_code_action" {
            self.start_native_lsp_apply_code_action(call);
            return true;
        }
        if call.tool == "lsp_workspace_diagnostics" {
            self.start_native_lsp_workspace_diagnostics(call);
            return true;
        }
        if call.tool == "lsp_workspace_symbols" {
            self.start_native_lsp_workspace_symbols(call);
            return true;
        }
        if call.tool == "lsp_symbols" {
            self.start_native_lsp_symbols(call);
            return true;
        }
        if call.tool == "tasks" {
            self.start_native_tasks(call);
            return true;
        }
        if matches!(
            call.tool.as_str(),
            "mcp_resources"
                | "mcp_resource"
                | "mcp_resource_templates"
                | "mcp_prompts"
                | "mcp_prompt"
        ) {
            self.start_native_mcp(call);
            return true;
        }
        if matches!(
            call.tool.as_str(),
            "lsp_hover"
                | "lsp_definition"
                | "lsp_references"
                | "lsp_declaration"
                | "lsp_type_definition"
                | "lsp_implementation"
                | "lsp_code_actions"
        ) {
            self.start_native_lsp(call);
            return true;
        }
        false
    }

    fn start_native_git_commit(&mut self, call: &AiToolCall, root: &std::path::Path) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let binary = self.state.config.git.binary.clone();
        match crate::native::git_commit_target(&binary, root, &call.arguments) {
            Ok((repo, message)) => {
                self.native_git_commit =
                    Some(crate::git::CommandTask::commit(binary, repo, message));
                self.state.ai.busy = true;
                self.state
                    .ai
                    .entries
                    .push("[git] committing staged changes...".to_string());
            }
            Err(error) => {
                self.finish_ai_tool(
                    &call.id,
                    crate::native::SERVER,
                    "git_commit",
                    &[ToolContent::Text(error)],
                    true,
                );
            }
        }
        self.dirty = true;
    }

    fn start_native_task(&mut self, call: &AiToolCall, root: std::path::PathBuf) {
        let prompt = call
            .arguments
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let allow_write = call
            .arguments
            .get("allow_write")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if prompt.is_empty() {
            self.finish_ai_tool(
                &call.id,
                crate::native::SERVER,
                "task",
                &[ToolContent::Text(
                    "prompt must be a non-empty string".to_string(),
                )],
                true,
            );
            return;
        }
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let context = self.ai_workspace_context();
        self.native_subagent = Some(crate::ai::subagent::SubagentTask::spawn(
            root,
            self.state.config.ai.subagent_config(),
            context,
            prompt,
            self.state.config.git.binary.clone(),
            allow_write,
        ));
        self.state.ai.busy = true;
        self.state.ai.entries.push(if allow_write {
            "[task] running write-enabled subagent...".to_string()
        } else {
            "[task] running read-only subagent...".to_string()
        });
        self.dirty = true;
    }

    fn start_native_verify(&mut self, call: &AiToolCall, root: std::path::PathBuf) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let name = call
            .arguments
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let spec = name
            .as_ref()
            .and_then(|name| self.state.config.ai.verify.get(name))
            .cloned();
        match (name, spec) {
            (Some(name), Some(spec)) => {
                let max_chars = self.state.config.ai.max_tool_output_chars;
                self.native_verify = Some(crate::native::VerifyTask::spawn(
                    root, name, spec, max_chars,
                ));
                self.state.ai.busy = true;
                self.state
                    .ai
                    .entries
                    .push("[verify] running configured command...".to_string());
            }
            _ => {
                self.finish_ai_tool(
                    &call.id,
                    crate::native::SERVER,
                    "verify",
                    &[ToolContent::Text(
                        "unknown verification command name".to_string(),
                    )],
                    true,
                );
            }
        }
        self.dirty = true;
    }

    fn allow_native_tool(&mut self, call: AiToolCall) {
        super::audit::decision(&self.state, &call, "allowed");
        if call.tool == "code" {
            self.start_code_tool(&call);
            return;
        }
        if call.tool == "todo" {
            self.state.ai.waiting = Some(AiWaiting {
                id: call.id.clone(),
                server: call.server.clone(),
                tool: call.tool.clone(),
                capability: call.capability.clone(),
            });
            match self.apply_todo(&call.arguments) {
                Ok(text) => self.finish_ai_tool(
                    &call.id,
                    crate::native::SERVER,
                    "todo",
                    &[ToolContent::Text(text)],
                    false,
                ),
                Err(error) => self.finish_ai_tool(
                    &call.id,
                    crate::native::SERVER,
                    "todo",
                    &[ToolContent::Text(error)],
                    true,
                ),
            }
            return;
        }
        if self.start_special_native_tool(&call) {
            return;
        }
        let root = self.state.explorer.root.clone();
        if call.tool == "git_commit" {
            self.start_native_git_commit(&call, &root);
            return;
        }
        if call.tool == "task" {
            self.start_native_task(&call, root);
            return;
        }
        if call.tool == "verify" {
            self.start_native_verify(&call, root);
            return;
        }
        let result = self.run_native_tool(&root, &call);
        let waiting = AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        };
        self.state.ai.waiting = Some(waiting);
        match result {
            Ok(text) => {
                if call.tool == "edit_file" && crate::native::check_eligible(&root, &call.arguments)
                {
                    self.native_check_output = Some(text);
                    self.native_check = Some(crate::native::CheckTask::spawn(
                        root,
                        crate::native::CHECK_TIMEOUT,
                    ));
                    self.state
                        .ai
                        .entries
                        .push("[check] cargo check...".to_string());
                    return;
                }
                if (call.tool == "edit_file" || call.tool == "write_file")
                    && self.state.config.ai.verify_after_edit
                    && self.native_verify.is_none()
                {
                    let name = self.state.config.ai.verify_after_edit_command.clone();
                    if let Some(spec) = self.state.config.ai.verify.get(&name).cloned() {
                        let max_chars = self.state.config.ai.max_tool_output_chars;
                        self.native_verify = Some(crate::native::VerifyTask::spawn(
                            root.clone(),
                            name.clone(),
                            spec,
                            max_chars,
                        ));
                        self.state.ai.busy = true;
                        self.state
                            .ai
                            .entries
                            .push(format!("[verify] {name} after edit"));
                        return;
                    }
                }
                if (call.tool == "edit_file" || call.tool == "write_file")
                    && let Some(raw) = call.arguments.get("path").and_then(Value::as_str)
                    && let Ok(path) = crate::native::resolve_path(&root, raw)
                    && self.state.documents.values().any(|document| {
                        document
                            .path
                            .as_deref()
                            .is_some_and(|open| super::same_path(open, &path))
                    })
                    && self.lsp.as_ref().is_some_and(|lsp| lsp.supports(&path))
                {
                    self.native_diagnostics = Some(super::DiagnosticWait {
                        path,
                        prefix: text,
                        started: std::time::Instant::now(),
                    });
                    self.state
                        .ai
                        .entries
                        .push("[check] LSP diagnostics...".to_string());
                    return;
                }
                self.finish_ai_tool(
                    &call.id,
                    crate::native::SERVER,
                    &call.tool,
                    &[ToolContent::Text(text)],
                    false,
                );
            }
            Err(error) => {
                self.finish_ai_tool(
                    &call.id,
                    crate::native::SERVER,
                    &call.tool,
                    &[ToolContent::Text(error)],
                    true,
                );
            }
        }
    }

    pub(crate) fn start_native_lsp_apply_code_action(&mut self, call: &AiToolCall) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let Some(raw_path) = call.arguments.get("path").and_then(Value::as_str) else {
            self.fail_native_lsp(call, "path must be a non-empty string".to_string());
            return;
        };
        let Some(title) = call.arguments.get("title").and_then(Value::as_str) else {
            self.fail_native_lsp(call, "title must be a non-empty string".to_string());
            return;
        };
        let Some(line) = call.arguments.get("line").and_then(Value::as_u64) else {
            self.fail_native_lsp(call, "line must be a positive integer".to_string());
            return;
        };
        let Some(column) = call.arguments.get("column").and_then(Value::as_u64) else {
            self.fail_native_lsp(call, "column must be a positive integer".to_string());
            return;
        };
        let root = self.state.explorer.root.clone();
        let path = match crate::native::resolve_path(&root, raw_path) {
            Ok(path) => path,
            Err(error) => {
                self.fail_native_lsp(call, error);
                return;
            }
        };
        let Some(document_id) = self
            .state
            .documents
            .values()
            .find(|document| {
                !document.read_only
                    && document
                        .path
                        .as_deref()
                        .is_some_and(|open| super::same_path(open, &path))
            })
            .map(|document| document.id)
        else {
            self.fail_native_lsp(
                call,
                format!(
                    "{} is not open in a tab; open it before requesting LSP",
                    raw_path
                ),
            );
            return;
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            self.fail_native_lsp(call, "open document disappeared".to_string());
            return;
        };
        let line_index = line.saturating_sub(1) as usize;
        if line == 0 || line_index >= document.line_count() {
            self.fail_native_lsp(call, format!("line {line} is outside the open document"));
            return;
        }
        let line_len = document.line_len(line_index);
        if column == 0 || (column as usize) > line_len.saturating_add(1) {
            self.fail_native_lsp(call, format!("column {column} is outside line {line}"));
            return;
        }
        let cursor = document
            .char_of_line(line_index)
            .saturating_add((column as usize).saturating_sub(1));
        let revision = document.revision;
        let Some(manager) = self.lsp.as_mut() else {
            self.fail_native_lsp(call, "language server is unavailable".to_string());
            return;
        };
        if !manager.supports(&path) {
            self.fail_native_lsp(
                call,
                format!("no language server is configured for {}", raw_path),
            );
            return;
        }
        self.native_lsp = Some(super::LspToolWait {
            document: document_id,
            revision,
            kind: super::LspToolKind::ApplyCodeAction,
            path: path.clone(),
            action_title: Some(title.to_string()),
            started: std::time::Instant::now(),
            code_reply: None,
        });
        if let Err(error) = manager.code_actions(document, cursor) {
            self.native_lsp = None;
            self.fail_native_lsp(call, error);
            return;
        }
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push(format!("[lsp] apply code action {title}"));
        self.dirty = true;
    }

    pub(crate) fn start_native_lsp_workspace_diagnostics(&mut self, call: &AiToolCall) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let document_id = if let Some(raw_path) = call.arguments.get("path").and_then(Value::as_str)
        {
            let root = self.state.explorer.root.clone();
            let path = match crate::native::resolve_path(&root, raw_path) {
                Ok(path) => path,
                Err(error) => {
                    self.fail_native_lsp(call, error);
                    return;
                }
            };
            let Some(id) = self
                .state
                .documents
                .values()
                .find(|document| {
                    !document.read_only
                        && document
                            .path
                            .as_deref()
                            .is_some_and(|open| super::same_path(open, &path))
                })
                .map(|document| document.id)
            else {
                self.fail_native_lsp(
                    call,
                    format!(
                        "{} is not open in a tab; open it before requesting LSP",
                        raw_path
                    ),
                );
                return;
            };
            id
        } else {
            let Some(id) = self.state.active_document_id() else {
                self.fail_native_lsp(
                    call,
                    "no active document to choose a language server".to_string(),
                );
                return;
            };
            id
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            self.fail_native_lsp(call, "open document disappeared".to_string());
            return;
        };
        let revision = document.revision;
        let path = document.path.clone().unwrap_or_default();
        let Some(manager) = self.lsp.as_mut() else {
            self.fail_native_lsp(call, "language server is unavailable".to_string());
            return;
        };
        if !manager.supports(&path) {
            self.fail_native_lsp(
                call,
                format!("no language server is configured for {}", path.display()),
            );
            return;
        }
        self.native_lsp = Some(super::LspToolWait {
            document: document_id,
            revision,
            kind: super::LspToolKind::WorkspaceDiagnostics,
            path,
            action_title: None,
            started: std::time::Instant::now(),
            code_reply: None,
        });
        if let Err(error) = manager.workspace_diagnostics(document) {
            self.native_lsp = None;
            self.fail_native_lsp(call, error);
            return;
        }
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push("[lsp] workspace diagnostics".to_string());
        self.dirty = true;
    }

    pub(crate) fn start_native_lsp_workspace_symbols(&mut self, call: &AiToolCall) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let Some(query) = call.arguments.get("query").and_then(Value::as_str) else {
            self.fail_native_lsp(call, "query must be a non-empty string".to_string());
            return;
        };
        if query.trim().is_empty() {
            self.fail_native_lsp(call, "query must be a non-empty string".to_string());
            return;
        }
        let document_id = if let Some(raw_path) = call.arguments.get("path").and_then(Value::as_str)
        {
            let root = self.state.explorer.root.clone();
            let path = match crate::native::resolve_path(&root, raw_path) {
                Ok(path) => path,
                Err(error) => {
                    self.fail_native_lsp(call, error);
                    return;
                }
            };
            let Some(id) = self
                .state
                .documents
                .values()
                .find(|document| {
                    !document.read_only
                        && document
                            .path
                            .as_deref()
                            .is_some_and(|open| super::same_path(open, &path))
                })
                .map(|document| document.id)
            else {
                self.fail_native_lsp(
                    call,
                    format!(
                        "{} is not open in a tab; open it before requesting LSP",
                        raw_path
                    ),
                );
                return;
            };
            id
        } else {
            let Some(id) = self.state.active_document_id() else {
                self.fail_native_lsp(
                    call,
                    "no active document to choose a language server".to_string(),
                );
                return;
            };
            id
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            self.fail_native_lsp(call, "open document disappeared".to_string());
            return;
        };
        let revision = document.revision;
        let path = document.path.clone().unwrap_or_default();
        let Some(manager) = self.lsp.as_mut() else {
            self.fail_native_lsp(call, "language server is unavailable".to_string());
            return;
        };
        if !manager.supports(&path) {
            self.fail_native_lsp(
                call,
                format!("no language server is configured for {}", path.display()),
            );
            return;
        }
        self.native_lsp = Some(super::LspToolWait {
            document: document_id,
            revision,
            kind: super::LspToolKind::WorkspaceSymbols,
            path,
            action_title: None,
            started: std::time::Instant::now(),
            code_reply: None,
        });
        if let Err(error) = manager.workspace_symbols(document, query.trim()) {
            self.native_lsp = None;
            self.fail_native_lsp(call, error);
            return;
        }
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push(format!("[lsp] workspace symbols {}", query.trim()));
        self.dirty = true;
    }

    pub(crate) fn start_native_lsp_symbols(&mut self, call: &AiToolCall) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let Some(raw_path) = call.arguments.get("path").and_then(Value::as_str) else {
            self.fail_native_lsp(call, "path must be a non-empty string".to_string());
            return;
        };
        let root = self.state.explorer.root.clone();
        let path = match crate::native::resolve_path(&root, raw_path) {
            Ok(path) => path,
            Err(error) => {
                self.fail_native_lsp(call, error);
                return;
            }
        };
        let Some(document_id) = self
            .state
            .documents
            .values()
            .find(|document| {
                !document.read_only
                    && document
                        .path
                        .as_deref()
                        .is_some_and(|open| super::same_path(open, &path))
            })
            .map(|document| document.id)
        else {
            self.fail_native_lsp(
                call,
                format!(
                    "{} is not open in a tab; open it before requesting LSP",
                    raw_path
                ),
            );
            return;
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            self.fail_native_lsp(call, "open document disappeared".to_string());
            return;
        };
        let revision = document.revision;
        let Some(manager) = self.lsp.as_mut() else {
            self.fail_native_lsp(call, "language server is unavailable".to_string());
            return;
        };
        if !manager.supports(&path) {
            self.fail_native_lsp(
                call,
                format!("no language server is configured for {}", raw_path),
            );
            return;
        }
        self.native_lsp = Some(super::LspToolWait {
            document: document_id,
            revision,
            kind: super::LspToolKind::Symbols,
            path: path.clone(),
            action_title: None,
            started: std::time::Instant::now(),
            code_reply: None,
        });
        if let Err(error) = manager.symbols(document) {
            self.native_lsp = None;
            self.fail_native_lsp(call, error);
            return;
        }
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push(format!("[lsp] symbols {raw_path}"));
        self.dirty = true;
    }

    pub(crate) fn start_native_lsp(&mut self, call: &AiToolCall) {
        let kind = lsp_tool_kind(&call.tool).unwrap_or(super::LspToolKind::References);
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        let Some(raw_path) = call.arguments.get("path").and_then(Value::as_str) else {
            self.fail_native_lsp(call, "path must be a non-empty string".to_string());
            return;
        };
        let Some(line) = call.arguments.get("line").and_then(Value::as_u64) else {
            self.fail_native_lsp(call, "line must be a positive integer".to_string());
            return;
        };
        let Some(column) = call.arguments.get("column").and_then(Value::as_u64) else {
            self.fail_native_lsp(call, "column must be a positive integer".to_string());
            return;
        };
        let root = self.state.explorer.root.clone();
        let path = match crate::native::resolve_path(&root, raw_path) {
            Ok(path) => path,
            Err(error) => {
                self.fail_native_lsp(call, error);
                return;
            }
        };
        let Some(document_id) = self
            .state
            .documents
            .values()
            .find(|document| {
                !document.read_only
                    && document
                        .path
                        .as_deref()
                        .is_some_and(|open| super::same_path(open, &path))
            })
            .map(|document| document.id)
        else {
            self.fail_native_lsp(
                call,
                format!(
                    "{} is not open in a tab; open it before requesting LSP",
                    raw_path
                ),
            );
            return;
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            self.fail_native_lsp(call, "open document disappeared".to_string());
            return;
        };
        let line_index = line.saturating_sub(1) as usize;
        if line == 0 || line_index >= document.line_count() {
            self.fail_native_lsp(call, format!("line {line} is outside the open document"));
            return;
        }
        let line_len = document.line_len(line_index);
        if column == 0 || (column as usize) > line_len.saturating_add(1) {
            self.fail_native_lsp(call, format!("column {column} is outside line {line}"));
            return;
        }
        let cursor = document
            .char_of_line(line_index)
            .saturating_add((column as usize).saturating_sub(1));
        let revision = document.revision;
        let Some(manager) = self.lsp.as_mut() else {
            self.fail_native_lsp(call, "language server is unavailable".to_string());
            return;
        };
        if !manager.supports(&path) {
            self.fail_native_lsp(
                call,
                format!("no language server is configured for {}", raw_path),
            );
            return;
        }
        self.native_lsp = Some(super::LspToolWait {
            document: document_id,
            revision,
            kind,
            path: path.clone(),
            action_title: None,
            started: std::time::Instant::now(),
            code_reply: None,
        });
        let sent = send_lsp_request(manager, kind, document, cursor, "");
        if let Err(error) = sent {
            self.native_lsp = None;
            self.native_mcp = None;
            self.fail_native_lsp(call, error);
            return;
        }
        self.state.ai.busy = true;
        self.state.ai.entries.push(format!(
            "[lsp] {} {}:{}:{}",
            match kind {
                super::LspToolKind::Hover => "hover",
                super::LspToolKind::Definition => "definition",
                super::LspToolKind::References => "references",
                super::LspToolKind::Declaration => "declaration",
                super::LspToolKind::TypeDefinition => "type-definition",
                super::LspToolKind::Implementation => "implementation",
                super::LspToolKind::Symbols => "symbols",
                super::LspToolKind::WorkspaceSymbols => "workspace-symbols",
                super::LspToolKind::CodeActions => "code-actions",
                super::LspToolKind::WorkspaceDiagnostics => "workspace-diagnostics",
                super::LspToolKind::ApplyCodeAction => "apply-code-action",
            },
            raw_path,
            line,
            column
        ));
        self.dirty = true;
    }

    fn fail_native_lsp(&mut self, call: &AiToolCall, message: String) {
        self.finish_ai_tool(
            &call.id,
            &call.server,
            &call.tool,
            &[ToolContent::Text(message)],
            true,
        );
    }

    pub(crate) fn finish_native_diagnostics(
        &mut self,
        path: std::path::PathBuf,
        diagnostics: Vec<crate::lsp::Diagnostic>,
    ) {
        let Some(wait) = self.native_diagnostics.as_ref() else {
            return;
        };
        if !super::same_path(&wait.path, &path) {
            return;
        }
        let wait = self.native_diagnostics.take().expect("checked");
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        let id = waiting.id.clone();
        let tool = waiting.tool.clone();
        let errors = diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == crate::lsp::Severity::Error);
        let text = format!(
            "{}\n\nLSP diagnostics:\n{}",
            wait.prefix,
            format_diagnostics(&diagnostics)
        );
        self.state.ai.waiting = Some(waiting);
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            &tool,
            &[ToolContent::Text(text)],
            errors,
        );
        self.dirty = true;
    }

    pub(crate) fn expire_native_diagnostics(&mut self) {
        let Some(wait) = self.native_diagnostics.as_ref() else {
            return;
        };
        if wait.started.elapsed() < std::time::Duration::from_secs(5) {
            return;
        }
        let wait = self.native_diagnostics.take().expect("checked");
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        let id = waiting.id.clone();
        let tool = waiting.tool.clone();
        self.state.ai.waiting = Some(waiting);
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            &tool,
            &[ToolContent::Text(format!(
                "{}\n\nLSP diagnostics: timed out",
                wait.prefix
            ))],
            false,
        );
        self.dirty = true;
    }

    pub(crate) fn pump_native_verify(&mut self) {
        let Some(task) = self.native_verify.as_ref() else {
            return;
        };
        let Some(result) = task.try_recv() else {
            return;
        };
        self.native_verify = None;
        if let Some(reply) = self.code_verify_reply.take() {
            let _ = reply.send(if result.success {
                Ok(result.output)
            } else {
                Err(result.output)
            });
            self.dirty = true;
            return;
        }
        // The result belongs to whichever tool was awaiting it: an explicit
        // `verify` call, or the edit whose automatic pass just ran.
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        let id = waiting.id.clone();
        let tool = waiting.tool.clone();
        self.state.ai.waiting = Some(waiting);
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            &tool,
            &[ToolContent::Text(result.output)],
            !result.success,
        );
        self.dirty = true;
    }

    pub(crate) fn pump_native_check(&mut self) {
        let Some(task) = self.native_check.as_ref() else {
            return;
        };
        let Some(result) = task.try_recv() else {
            return;
        };
        self.native_check = None;
        let Some(prefix) = self.native_check_output.take() else {
            return;
        };
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        let id = waiting.id.clone();
        let tool = waiting.tool.clone();
        let text = format!("{prefix}\n\ncargo check:\n{}", result.output);
        self.state.ai.waiting = Some(waiting);
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            &tool,
            &[ToolContent::Text(text)],
            !result.success,
        );
        self.dirty = true;
    }

    pub(crate) fn pump_native_git_commit(&mut self) {
        let Some(task) = self.native_git_commit.as_ref() else {
            return;
        };
        let Some(result) = task.try_recv() else {
            return;
        };
        self.native_git_commit = None;
        if let Some(reply) = self.code_git_commit_reply.take() {
            let _ = reply.send(result);
            self.dirty = true;
            return;
        }
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        if waiting.tool != "git_commit" {
            self.state.ai.waiting = Some(waiting);
            return;
        }
        let id = waiting.id.clone();
        self.state.ai.waiting = Some(waiting);
        let (output, is_error) = match result {
            Ok(output) => (output, false),
            Err(error) => (error, true),
        };
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            "git_commit",
            &[ToolContent::Text(output)],
            is_error,
        );
        self.dirty = true;
    }

    pub(crate) fn start_native_tasks(&mut self, call: &AiToolCall) {
        self.state.ai.waiting = Some(AiWaiting {
            id: call.id.clone(),
            server: call.server.clone(),
            tool: call.tool.clone(),
            capability: call.capability.clone(),
        });
        if self.native_tasks.is_some() {
            self.fail_native_tasks(call, "another task batch is already running".to_string());
            return;
        }
        let prompts = match batch_prompts(&call.arguments) {
            Ok(prompts) => prompts,
            Err(error) => {
                self.fail_native_tasks(call, error);
                return;
            }
        };
        let root = self.state.explorer.root.clone();
        let context = self.ai_workspace_context();
        let config = self.state.config.ai.subagent_config();
        let git = self.state.config.git.binary.clone();
        let tasks = prompts
            .iter()
            .map(|prompt| {
                crate::ai::subagent::SubagentTask::spawn(
                    root.clone(),
                    config.clone(),
                    context.clone(),
                    prompt.clone(),
                    git.clone(),
                    false,
                )
            })
            .collect::<Vec<_>>();
        let count = tasks.len();
        self.native_tasks = Some(super::NativeTaskBatch {
            tasks,
            reports: (0..count).map(|_| None).collect(),
        });
        self.state.ai.busy = true;
        self.state
            .ai
            .entries
            .push(format!("[tasks] running {count} read-only subagents..."));
        self.dirty = true;
    }

    fn fail_native_tasks(&mut self, call: &AiToolCall, message: String) {
        self.finish_ai_tool(
            &call.id,
            &call.server,
            &call.tool,
            &[ToolContent::Text(message)],
            true,
        );
    }

    pub(crate) fn pump_native_tasks(&mut self) {
        let mut progress = Vec::new();
        let done;
        {
            let Some(batch) = self.native_tasks.as_mut() else {
                return;
            };
            for (index, task) in batch.tasks.iter().enumerate() {
                while let Some(event) = task.try_recv() {
                    match event {
                        crate::ai::subagent::SubagentEvent::Round { round, rounds } => {
                            progress.push(format!(
                                "[tasks {}/{}] round {round}/{rounds}",
                                index + 1,
                                batch.tasks.len()
                            ));
                        }
                        crate::ai::subagent::SubagentEvent::Tool { round, name } => {
                            progress.push(format!(
                                "[tasks {}/{}] round {round}: {name}",
                                index + 1,
                                batch.tasks.len()
                            ));
                        }
                        crate::ai::subagent::SubagentEvent::Done(result) => {
                            batch.reports[index] = Some(result);
                            progress.push(format!(
                                "[tasks {}/{}] done",
                                index + 1,
                                batch.tasks.len()
                            ));
                        }
                    }
                }
            }
            done = batch.reports.iter().all(Option::is_some);
        }
        for line in progress {
            self.state.ai.entries.push(line);
        }
        if !done {
            self.dirty = true;
            return;
        }
        let Some(batch) = self.native_tasks.take() else {
            return;
        };
        let reports = batch
            .reports
            .into_iter()
            .map(|report| report.expect("all reports are present"))
            .collect::<Vec<_>>();
        let all_failed = reports.iter().all(|report| !report.success);
        let text = format_batch_reports(&reports);
        if let Some(reply) = self.code_tasks_reply.take() {
            let _ = reply.send(if all_failed { Err(text) } else { Ok(text) });
            self.dirty = true;
            return;
        }
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        if waiting.tool != "tasks" {
            self.state.ai.waiting = Some(waiting);
            return;
        }
        let id = waiting.id.clone();
        self.state.ai.waiting = Some(waiting);
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            "tasks",
            &[ToolContent::Text(text)],
            all_failed,
        );
        self.dirty = true;
    }

    pub(crate) fn pump_native_subagent(&mut self) {
        let Some(task) = self.native_subagent.as_ref() else {
            return;
        };
        let mut events = Vec::new();
        while let Some(event) = task.try_recv() {
            events.push(event);
        }
        if events.is_empty() {
            return;
        }
        let mut done = None;
        for event in events {
            match event {
                crate::ai::subagent::SubagentEvent::Round { round, rounds } => {
                    self.state
                        .ai
                        .entries
                        .push(format!("[task] round {round}/{rounds}"));
                }
                crate::ai::subagent::SubagentEvent::Tool { round, name } => {
                    self.state
                        .ai
                        .entries
                        .push(format!("[task] round {round}: {name}"));
                }
                crate::ai::subagent::SubagentEvent::Done(result) => done = Some(result),
            }
        }
        self.dirty = true;
        let Some(result) = done else {
            return;
        };
        self.native_subagent = None;
        if let Some(reply) = self.code_subagent_reply.take() {
            let _ = reply.send(if result.success {
                Ok(result.output)
            } else {
                Err(result.output)
            });
            self.dirty = true;
            return;
        }
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        if waiting.tool != "task" {
            self.state.ai.waiting = Some(waiting);
            return;
        }
        let id = waiting.id.clone();
        self.state.ai.waiting = Some(waiting);
        self.finish_ai_tool(
            &id,
            crate::native::SERVER,
            "task",
            &[ToolContent::Text(result.output)],
            !result.success,
        );
    }

    pub(crate) fn apply_todo(&mut self, arguments: &Value) -> Result<String, String> {
        let todo = crate::todo::TodoList::parse(arguments)?;
        let summary = format!("todo: {}/{} done", todo.done(), todo.total());
        self.state.ai.todo = todo;
        self.dirty = true;
        Ok(summary)
    }

    pub(crate) fn run_native_tool(
        &mut self,
        root: &std::path::Path,
        call: &AiToolCall,
    ) -> Result<String, String> {
        // `search` takes a query and an optional glob; it has no path argument.
        if call.tool == "search" {
            return crate::native::search(root, &call.arguments);
        }
        if call.tool == "list_dir" {
            return crate::native::list_dir(root, &call.arguments);
        }
        if call.tool == "read_output" {
            return crate::native::read_output(&call.arguments);
        }
        let git = self.state.config.git.binary.clone();
        if call.tool == "git_status" {
            return crate::native::git_status(&git, root);
        }
        if call.tool == "git_diff" {
            return crate::native::git_diff(&git, root, &call.arguments);
        }
        if call.tool == "git_log" {
            return crate::native::git_log(&git, root, &call.arguments);
        }
        if call.tool == "git_stage" {
            return crate::native::git_stage(&git, root, &call.arguments);
        }
        if call.tool == "git_unstage" {
            return crate::native::git_unstage(&git, root, &call.arguments);
        }
        if call.tool == "lsp_diagnostics" {
            return self.lsp_diagnostics_text(root, &call.arguments);
        }
        if call.tool == "memory_read" {
            return crate::native::memory_read(root);
        }
        if call.tool == "memory_write" {
            return crate::native::memory_write(root, &call.arguments);
        }
        let raw = call
            .arguments
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "path must be a non-empty string".to_string())?;
        if call.tool == "write_file" {
            return self.run_native_write(root, call, raw);
        }
        let path = crate::native::resolve_path(root, raw)?;
        let document = self
            .state
            .documents
            .values()
            .find(|document| {
                document
                    .path
                    .as_deref()
                    .is_some_and(|open| super::same_path(open, &path))
            })
            .map(|document| (document.id, document.dirty));
        if let Some((_, true)) = document {
            return Err("file has unsaved changes; save or reload it first".to_string());
        }
        if call.tool == "read_file" {
            return crate::native::read_file(root, &call.arguments);
        }
        if call.tool == "search" {
            return crate::native::search(root, &call.arguments);
        }
        if call.tool != "edit_file" {
            return Err(format!("unknown native tool {}", call.tool));
        }
        match crate::native::edit_with_undo(root, &call.arguments) {
            Ok((text, undo)) => {
                self.native_undo.push(undo);
                if let Some((id, _)) = document {
                    self.reload_document(id)
                        .map_err(|error| format!("reload after edit: {error}"))?;
                }
                Ok(text)
            }
            Err(error) => Err(error),
        }
    }

    /// MCP tools a script may call, named `server__tool`. Loaded once per pass
    /// so the catalog cannot change under a running script.
    fn code_mcp_catalog(&self) -> Vec<crate::ai::codemode::McpTool> {
        let Some(mcp) = self.mcp.as_ref() else {
            return Vec::new();
        };
        let pairs: Vec<(&str, &crate::mcp::Tool)> = mcp
            .names()
            .into_iter()
            .filter(|server| self.mcp_trusted(server) && !mcp.failed(server))
            .flat_map(|server| {
                mcp.tools(server)
                    .unwrap_or_default()
                    .iter()
                    .map(move |tool| (server, tool))
            })
            .collect();
        pairs
            .into_iter()
            .filter(|(server, tool)| tool_allowed(&self.state.config.ai, server, &tool.name))
            .map(|(server, tool)| crate::ai::codemode::McpTool {
                server: server.to_string(),
                tool: tool.name.clone(),
                description: tool.description.clone(),
                schema: tool.input_schema.clone(),
                capability: tool.capability().to_string(),
            })
            .collect()
    }

    /// Start one MCP call a sandbox pass is waiting on. The reply lands from
    /// the MCP pump when the server answers.
    fn start_code_mcp_call(
        &mut self,
        call_id: &str,
        server: &str,
        tool: &str,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        let started = self
            .mcp
            .as_mut()
            .ok_or_else(|| "MCP is not running".to_string())
            .and_then(|mcp| mcp.call_tool_tagged(server, tool, arguments.clone(), call_id));
        match started {
            Ok(()) => {
                self.code_mcp
                    .insert(call_id.to_string(), (server.to_string(), reply));
            }
            Err(error) => {
                let _ = reply.send(Err(format!("{server}/{tool}: {error}")));
            }
        }
    }

    /// Fail every sandbox call waiting on `server`; a timeout or crash would
    /// otherwise leave the worker blocked until the pass is cancelled.
    pub(crate) fn fail_code_mcp(&mut self, server: &str, message: &str) {
        let ids: Vec<String> = self
            .code_mcp
            .iter()
            .filter(|(_, (pending, _))| pending == server)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Some((_, reply)) = self.code_mcp.remove(&id) {
                let _ = reply.send(Err(message.to_string()));
            }
        }
        if self
            .code_mcp_wait
            .as_ref()
            .is_some_and(|wait| wait.server == server)
            && let Some(wait) = self.code_mcp_wait.take()
        {
            let _ = wait.reply.send(Err(message.to_string()));
        }
    }

    /// Answer a sandbox MCP call. Returns false when the id belongs to another
    /// caller, so the normal tool-result path still runs.
    pub(crate) fn answer_code_mcp(
        &mut self,
        call_id: &str,
        content: &[ToolContent],
        is_error: bool,
    ) -> bool {
        let Some((_, reply)) = self.code_mcp.remove(call_id) else {
            return false;
        };
        let text = self.limit_tool_text(tool_content_text(content));
        let _ = reply.send(if is_error { Err(text) } else { Ok(text) });
        true
    }

    /// Start one subagent task for a sandbox pass and answer the worker when
    /// the subagent finishes or the turn is cancelled.
    fn start_code_task(
        &mut self,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        let prompt = arguments
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if prompt.is_empty() {
            let _ = reply.send(Err("prompt must be a non-empty string".to_string()));
            return;
        }
        let allow_write = match arguments.get("allow_write") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                let _ = reply.send(Err("allow_write must be a boolean".to_string()));
                return;
            }
        };
        if self.native_subagent.is_some() {
            let _ = reply.send(Err("another subagent is already running".to_string()));
            return;
        }
        let root = self.state.explorer.root.clone();
        let context = self.ai_workspace_context();
        self.native_subagent = Some(crate::ai::subagent::SubagentTask::spawn(
            root,
            self.state.config.ai.subagent_config(),
            context,
            prompt,
            self.state.config.git.binary.clone(),
            allow_write,
        ));
        self.code_subagent_reply = Some(reply);
        self.state.ai.entries.push(if allow_write {
            "[task] running write-enabled subagent...".to_string()
        } else {
            "[task] running read-only subagent...".to_string()
        });
        self.dirty = true;
    }

    /// Start a batch of read-only subagent tasks for a sandbox pass and answer
    /// the worker when every report is ready or the turn is cancelled.
    fn start_code_tasks(
        &mut self,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        if self.native_tasks.is_some() {
            let _ = reply.send(Err("another task batch is already running".to_string()));
            return;
        }
        let prompts = match batch_prompts(arguments) {
            Ok(prompts) => prompts,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let root = self.state.explorer.root.clone();
        let context = self.ai_workspace_context();
        let config = self.state.config.ai.subagent_config();
        let git = self.state.config.git.binary.clone();
        let tasks = prompts
            .iter()
            .map(|prompt| {
                crate::ai::subagent::SubagentTask::spawn(
                    root.clone(),
                    config.clone(),
                    context.clone(),
                    prompt.clone(),
                    git.clone(),
                    false,
                )
            })
            .collect::<Vec<_>>();
        let count = tasks.len();
        self.native_tasks = Some(super::NativeTaskBatch {
            tasks,
            reports: (0..count).map(|_| None).collect(),
        });
        self.code_tasks_reply = Some(reply);
        self.state
            .ai
            .entries
            .push(format!("[tasks] running {count} read-only subagents..."));
        self.dirty = true;
    }

    /// Start a configured verification command for a sandbox pass and answer
    /// the worker when the task finishes or is cancelled.
    fn start_code_verify(
        &mut self,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        if self.native_verify.is_some() {
            let _ = reply.send(Err("another verify command is running".to_string()));
            return;
        }
        let name = arguments
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let spec = name
            .as_ref()
            .and_then(|name| self.state.config.ai.verify.get(name))
            .cloned();
        match (name, spec) {
            (Some(name), Some(spec)) => {
                let root = self.state.explorer.root.clone();
                let max_chars = self.state.config.ai.max_tool_output_chars;
                self.native_verify = Some(crate::native::VerifyTask::spawn(
                    root, name, spec, max_chars,
                ));
                self.code_verify_reply = Some(reply);
                self.state
                    .ai
                    .entries
                    .push("[verify] running configured command...".to_string());
                self.dirty = true;
            }
            _ => {
                let _ = reply.send(Err("unknown verification command name".to_string()));
            }
        }
    }

    /// Start a `git_commit` request for a sandbox pass and answer the worker
    /// when the git task finishes or the turn is cancelled.
    fn start_code_git_commit(
        &mut self,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        if self.native_git_commit.is_some() {
            let _ = reply.send(Err("another git commit is running".to_string()));
            return;
        }
        let root = self.state.explorer.root.clone();
        let binary = self.state.config.git.binary.clone();
        match crate::native::git_commit_target(&binary, &root, arguments) {
            Ok((repo, message)) => {
                self.native_git_commit =
                    Some(crate::git::CommandTask::commit(binary, repo, message));
                self.code_git_commit_reply = Some(reply);
                self.state
                    .ai
                    .entries
                    .push("[git] committing staged changes...".to_string());
                self.dirty = true;
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// Start a read-only LSP request for a sandbox pass. The reply lands when
    /// the language server answers, the request times out, or the pass stops.
    fn start_code_lsp(
        &mut self,
        tool: &str,
        arguments: &Value,
        reply: std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) {
        if let Err(error) = self.begin_code_lsp(tool, arguments, &reply) {
            let _ = reply.send(Err(error));
        }
    }

    fn begin_code_lsp(
        &mut self,
        tool: &str,
        arguments: &Value,
        reply: &std::sync::mpsc::SyncSender<std::result::Result<String, String>>,
    ) -> Result<(), String> {
        let kind = lsp_tool_kind(tool).ok_or_else(|| format!("unknown LSP tool {tool}"))?;
        let (document_id, path, cursor, query) = self.code_lsp_target(kind, arguments)?;
        let action_title = if kind == super::LspToolKind::ApplyCodeAction {
            let title = arguments
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| "title must be a non-empty string".to_string())?;
            if title.is_empty() {
                return Err("title must be a non-empty string".to_string());
            }
            Some(title.to_string())
        } else {
            None
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            return Err("open document disappeared".to_string());
        };
        let revision = document.revision;
        let Some(manager) = self.lsp.as_mut() else {
            return Err("language server is unavailable".to_string());
        };
        if !manager.supports(&path) {
            return Err(format!(
                "no language server is configured for {}",
                path.display()
            ));
        }
        self.native_lsp = Some(super::LspToolWait {
            document: document_id,
            revision,
            kind,
            path: path.clone(),
            action_title,
            started: std::time::Instant::now(),
            code_reply: Some(reply.clone()),
        });
        if let Err(error) = send_lsp_request(manager, kind, document, cursor, query.trim()) {
            self.native_lsp = None;
            return Err(error);
        }
        self.dirty = true;
        Ok(())
    }

    fn code_lsp_target(
        &self,
        kind: super::LspToolKind,
        arguments: &Value,
    ) -> Result<(crate::state::DocumentId, std::path::PathBuf, usize, String), String> {
        let position = matches!(
            kind,
            super::LspToolKind::Hover
                | super::LspToolKind::Definition
                | super::LspToolKind::References
                | super::LspToolKind::Declaration
                | super::LspToolKind::TypeDefinition
                | super::LspToolKind::Implementation
                | super::LspToolKind::CodeActions
                | super::LspToolKind::ApplyCodeAction
        );
        let needs_path = position || matches!(kind, super::LspToolKind::Symbols);
        let query = if matches!(kind, super::LspToolKind::WorkspaceSymbols) {
            let query = arguments
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if query.is_empty() {
                return Err("query must be a non-empty string".to_string());
            }
            query
        } else {
            String::new()
        };
        let raw_path = arguments.get("path").and_then(Value::as_str);
        if needs_path && raw_path.is_none() {
            return Err("path must be a non-empty string".to_string());
        }
        let root = &self.state.explorer.root;
        let path = match raw_path {
            Some(raw) => Some(crate::native::resolve_path(root, raw)?),
            None => None,
        };
        let document_id = match &path {
            Some(path) => self
                .state
                .documents
                .values()
                .find(|document| {
                    !document.read_only
                        && document
                            .path
                            .as_deref()
                            .is_some_and(|open| super::same_path(open, path))
                })
                .map(|document| document.id)
                .ok_or_else(|| {
                    format!(
                        "{} is not open in a tab; open it before requesting LSP",
                        raw_path.unwrap_or_default()
                    )
                })?,
            None => self
                .state
                .active_document_id()
                .ok_or_else(|| "no active document to choose a language server".to_string())?,
        };
        let Some(document) = self.state.documents.get(&document_id) else {
            return Err("open document disappeared".to_string());
        };
        let path = document.path.clone().unwrap_or_default();
        let cursor = if position {
            let line = arguments
                .get("line")
                .and_then(Value::as_u64)
                .ok_or_else(|| "line must be a positive integer".to_string())?;
            let column = arguments
                .get("column")
                .and_then(Value::as_u64)
                .ok_or_else(|| "column must be a positive integer".to_string())?;
            let line_index = line.saturating_sub(1) as usize;
            if line == 0 || line_index >= document.line_count() {
                return Err(format!("line {line} is outside the open document"));
            }
            let line_len = document.line_len(line_index);
            if column == 0 || (column as usize) > line_len.saturating_add(1) {
                return Err(format!("column {column} is outside line {line}"));
            }
            document
                .char_of_line(line_index)
                .saturating_add((column as usize).saturating_sub(1))
        } else {
            0
        };
        Ok((document_id, path, cursor, query))
    }

    /// Answer one host tool call from a sandbox pass. These tools run on the UI
    /// thread, so a pass never touches editor state from the worker.
    fn run_code_host_tool(&mut self, tool: &str, arguments: &Value) -> Result<String, String> {
        let root = self.state.explorer.root.clone();
        let git = self.state.config.git.binary.clone();
        match tool {
            "todo" => self.apply_todo(arguments),
            "lsp_diagnostics" => self.lsp_diagnostics_text(&root, arguments),
            "git_stage" => crate::native::git_stage(&git, &root, arguments),
            "git_unstage" => crate::native::git_unstage(&git, &root, arguments),
            "memory_write" => crate::native::memory_write(&root, arguments),
            other => Err(format!("unknown host tool {other}")),
        }
    }

    fn lsp_diagnostics_text(
        &self,
        root: &std::path::Path,
        arguments: &Value,
    ) -> Result<String, String> {
        let filter = arguments.get("path").and_then(Value::as_str);
        let filter = match filter {
            Some(raw) => Some(crate::native::resolve_path(root, raw)?),
            None => None,
        };
        let mut entries: Vec<(String, &[crate::lsp::Diagnostic])> = self
            .state
            .documents
            .values()
            .filter_map(|document| {
                let path = document.path.as_ref()?;
                if filter
                    .as_ref()
                    .is_some_and(|filter| !super::same_path(path, filter))
                {
                    return None;
                }
                let diagnostics = self.state.lsp_diagnostics.get(&document.id)?;
                Some((path.display().to_string(), diagnostics.as_slice()))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        if entries.is_empty() {
            return Ok(match filter {
                Some(path) => format!("no diagnostics for {}", path.display()),
                None => "no diagnostics for open documents".to_string(),
            });
        }
        let mut output = String::new();
        for (path, diagnostics) in entries {
            output.push_str(&format!("path: {path}\n"));
            output.push_str(&format_diagnostics(diagnostics));
            output.push('\n');
        }
        Ok(output)
    }

    fn run_native_write(
        &mut self,
        root: &std::path::Path,
        call: &AiToolCall,
        raw: &str,
    ) -> Result<String, String> {
        let existing = if std::path::Path::new(raw).is_absolute() {
            std::path::Path::new(raw).exists()
        } else {
            root.join(raw).exists()
        };
        let document = if existing {
            let path = crate::native::resolve_path(root, raw)?;
            self.state
                .documents
                .values()
                .find(|document| {
                    document
                        .path
                        .as_deref()
                        .is_some_and(|open| super::same_path(open, &path))
                })
                .map(|document| (document.id, document.dirty))
        } else {
            None
        };
        if let Some((_, true)) = document {
            return Err("file has unsaved changes; save or reload it first".to_string());
        }
        match crate::native::write_with_undo(root, &call.arguments) {
            Ok((text, undo)) => {
                self.native_undo.push(undo);
                if let Some((id, _)) = document {
                    self.reload_document(id)
                        .map_err(|error| format!("reload after write: {error}"))?;
                }
                Ok(text)
            }
            Err(error) => Err(error),
        }
    }

    /// Revert the writes of the last code-mode execution in reverse order. The
    /// native undo stack must still end with exactly those writes.
    pub(crate) fn rollback_code_writes(&mut self) {
        let Some(record) = self.state.ai.code_rollback.clone() else {
            self.notify("no code execution to roll back");
            return;
        };
        let count = record.writes.len();
        let matching = self.native_undo.len() >= count
            && self.native_undo[self.native_undo.len() - count..]
                .iter()
                .zip(record.writes.iter())
                .all(|(undo, (raw, after))| {
                    undo.raw == *raw && crate::native::snapshot(&undo.after) == *after
                });
        if !matching {
            self.state
                .ai
                .entries
                .push("[rollback] refused: undo stack changed".to_string());
            self.notify("native undo stack changed; rollback refused");
            self.dirty = true;
            return;
        }

        let root = self.state.explorer.root.clone();
        let mut reverted = 0;
        let mut failure = None;
        let mut paths = Vec::new();
        for index in (0..count).rev() {
            let Some(undo) = self.native_undo.pop() else {
                break;
            };
            match crate::native::undo_edit(&root, &undo) {
                Ok(path) => {
                    paths.push(path);
                    reverted += 1;
                }
                Err(error) => {
                    self.native_undo.push(undo);
                    failure = Some(format!("stopped at write {}: {error}", index + 1));
                    break;
                }
            }
        }

        let remaining = count - reverted;
        if remaining == 0 {
            self.state.ai.code_rollback = None;
        } else if let Some(record) = self.state.ai.code_rollback.as_mut() {
            record.writes.truncate(remaining);
        }

        let reload: Vec<_> = self
            .state
            .documents
            .values()
            .filter_map(|document| {
                let path = document.path.as_deref()?;
                paths
                    .iter()
                    .any(|target| super::same_path(path, target))
                    .then_some(document.id)
            })
            .collect();
        for id in reload {
            if let Err(error) = self.reload_document(id) {
                failure.get_or_insert(format!("reload after rollback: {error}"));
            }
        }

        let message = match failure {
            Some(error) => format!("[rollback] {reverted}/{count} write(s) reverted; {error}"),
            None => format!("[rollback] {reverted} write(s) reverted"),
        };
        crate::logging::event(
            "code_rollback",
            json!({"execution": &record.id, "reverted": reverted, "total": count}),
        );
        self.state.ai.entries.push(message);
        self.notify(if reverted == count {
            format!("rolled back {count} write(s)")
        } else {
            format!("rolled back {reverted}/{count} write(s); see the transcript")
        });
        self.dirty = true;
    }

    pub(crate) fn undo_ai_edit(&mut self) {
        let Some(undo) = self.native_undo.pop() else {
            self.notify("no native edit to undo");
            return;
        };
        let path = match crate::native::undo_edit(&self.state.explorer.root, &undo) {
            Ok(path) => path,
            Err(error) => {
                self.native_undo.push(undo);
                self.notify(format!("native undo refused: {error}"));
                return;
            }
        };
        if let Some(id) = self.state.documents.values().find_map(|document| {
            document
                .path
                .as_deref()
                .is_some_and(|open| super::same_path(open, &path))
                .then_some(document.id)
        }) {
            let _ = self.reload_document(id);
        }
        self.state
            .ai
            .entries
            .push(format!("[undo] restored {}", path.display()));
        self.notify("native edit undone");
        self.dirty = true;
    }

    fn deny_ai_tool(&mut self) {
        let calls: Vec<AiToolCall> = self.state.ai.pending.drain(..).collect();
        for call in calls {
            super::audit::decision(&self.state, &call, "denied");
            let content = "Tool call denied by user.";
            self.state.ai.conversation.push(json!({
                "role": "tool",
                "tool_call_id": call.id.clone(),
                "content": content,
                "is_error": true
            }));
            self.plugin_tool_result(
                &call.id,
                &call.server,
                &call.tool,
                true,
                content.chars().count(),
            );
        }
        self.state
            .ai
            .entries
            .push("[tool] denied by user".to_string());
        if self.background_agent {
            self.background_agent = false;
            self.objective_queue = false;
            self.objectives.queue_active = false;
            self.save_objectives();
            self.finish_objective("blocked");
            self.state
                .ai
                .entries
                .push("[background] stopped after denial".to_string());
        }
        self.state.ai.busy = false;
        self.save_ai_history();
    }

    pub(crate) fn finish_ai_tool(
        &mut self,
        call_id: &str,
        server: &str,
        tool: &str,
        content: &[ToolContent],
        is_error: bool,
    ) {
        let Some(waiting) = self.state.ai.waiting.take() else {
            return;
        };
        if waiting.id != call_id || waiting.server != server || waiting.tool != tool {
            // A late result from a cancelled call must never satisfy the new
            // call that happens to use the same server and tool.
            self.state.ai.waiting = Some(waiting);
            return;
        }
        let text = self.limit_tool_text(tool_content_text(content));
        super::audit::result(
            &self.state,
            &waiting,
            if is_error { "error" } else { "ok" },
            Some(&format!("{} chars", text.chars().count())),
        );
        crate::logging::event(
            "tool_result",
            serde_json::json!({
                "server": server,
                "tool": tool,
                "error": is_error,
                "chars": text.chars().count(),
            }),
        );
        self.plugin_tool_result(&waiting.id, server, tool, is_error, text.chars().count());
        let mut message = json!({
            "role": "tool",
            "tool_call_id": waiting.id,
            "content": tool_content_value(content, &text)
        });
        if is_error {
            message["is_error"] = Value::Bool(true);
        }
        self.state.ai.conversation.push(message);
        self.state.ai.entries.push(format!(
            "[result] {server}/{tool}{}: {}",
            if is_error { " error" } else { "" },
            text
        ));
        if self.state.ai.pending.is_empty() {
            self.start_ai_request();
        } else if self.background_agent {
            self.state.ai.busy = true;
            self.auto_allow_background_tool();
        } else {
            self.prompt_or_auto_allow();
        }
        self.save_ai_history();
        self.dirty = true;
    }

    fn limit_tool_text(&self, text: String) -> String {
        self.limit_tool_text_in(text, None)
    }

    pub(crate) fn limit_tool_text_in(
        &self,
        text: String,
        spill_dir: Option<&std::path::Path>,
    ) -> String {
        let max_chars = self.state.config.ai.max_tool_output_chars;
        if text.chars().count() <= max_chars {
            return text;
        }
        let spill = match spill_dir {
            Some(dir) => crate::native::spill_to(dir, &text),
            None => crate::native::spill(&text),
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
            Err(_) => truncate_tool_text(text, max_chars),
        }
    }

    pub(crate) fn load_ai_history(&mut self) {
        if !self.state.config.ai.persist_history {
            return;
        }
        let history = crate::ai_history::load(&self.state.explorer.root);
        if let Some(history) = &history {
            self.state.ai.entries = history.entries.clone();
        }
        match crate::ai::session::load(&self.state.explorer.root) {
            Ok(Some(loaded)) => {
                self.state.ai.conversation = loaded.messages;
                self.ai_session = Some(loaded.session);
                self.ai_session_appended = self.state.ai.conversation.len();
            }
            Ok(None) | Err(_) => {
                // No session log yet (or it is unreadable): keep the legacy
                // snapshot as the fallback source for the conversation.
                if let Some(history) = history {
                    self.state.ai.conversation = history.conversation;
                }
            }
        }
        self.restore_code_history();
        let keep = self.restore_code_run();
        Self::repair_dangling_tool_calls_except(&mut self.state.ai.conversation, keep.as_deref());
    }

    /// Quitting at an approval prompt saves an assistant `tool_calls` message
    /// whose results were never recorded; providers reject that history, so the
    /// missing calls are closed out on load.
    pub(crate) fn repair_dangling_tool_calls(conversation: &mut Vec<Value>) {
        Self::repair_dangling_tool_calls_except(conversation, None);
    }

    pub(crate) fn repair_dangling_tool_calls_except(
        conversation: &mut Vec<Value>,
        keep: Option<&str>,
    ) {
        let mut index = 0;
        while index < conversation.len() {
            let ids: Vec<String> = conversation[index]
                .get("tool_calls")
                .and_then(Value::as_array)
                .map(|calls| {
                    calls
                        .iter()
                        .filter_map(|call| call.get("id").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if ids.is_empty() {
                index += 1;
                continue;
            }
            // Results for this assistant message end at the next assistant
            // message. Insert missing results immediately after the contiguous
            // tool block so the provider sees call/result pairs in order.
            let mut end = index + 1;
            while end < conversation.len()
                && conversation[end].get("role").and_then(Value::as_str) == Some("tool")
            {
                end += 1;
            }
            let answered: Vec<String> = conversation[index + 1..]
                .iter()
                .take_while(|message| {
                    message.get("role").and_then(Value::as_str) != Some("assistant")
                })
                .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
                .filter_map(|message| message.get("tool_call_id").and_then(Value::as_str))
                .map(str::to_string)
                .collect();
            let missing: Vec<String> = ids
                .into_iter()
                .filter(|id| !answered.contains(id) && keep != Some(id.as_str()))
                .collect();
            let inserted = missing.len();
            for (offset, id) in missing.into_iter().enumerate() {
                conversation.insert(
                    end + offset,
                    json!({
                        "role": "tool",
                        "tool_call_id": id,
                        "content": "Tool call was interrupted before a result was recorded.",
                        "is_error": true
                    }),
                );
            }
            index = end + inserted;
        }
    }

    /// Persist goals, reporting a failure instead of claiming success.
    fn save_objectives(&mut self) {
        if let Err(error) = crate::objectives::save(&self.objectives) {
            self.notify(format!("objectives not saved: {error}"));
        }
    }

    fn save_ai_history(&mut self) {
        if !self.state.config.ai.persist_history {
            return;
        }
        let history = crate::ai_history::History {
            version: crate::ai_history::VERSION,
            entries: self.state.ai.entries.clone(),
            conversation: self.state.ai.conversation.clone(),
        };
        if let Err(error) = crate::ai_history::save(&self.state.explorer.root, &history) {
            self.notify(format!("AI history not saved: {error}"));
        }
        self.sync_ai_session();
    }

    fn ensure_ai_session(&mut self) {
        if !self.state.config.ai.persist_history || self.ai_session.is_some() {
            return;
        }
        match crate::ai::session::open(&self.state.explorer.root) {
            Ok(session) => self.ai_session = Some(session),
            Err(error) => self.notify(format!("AI session not opened: {error}")),
        }
    }

    fn sync_ai_session(&mut self) {
        self.ensure_ai_session();
        let Some(session) = self.ai_session.as_mut() else {
            return;
        };
        if let Err(error) = session.sync(&self.state.ai.conversation, &mut self.ai_session_appended)
        {
            self.notify(format!("AI session not saved: {error}"));
        }
    }

    fn remove_ai_history(&mut self) {
        let root = self.state.explorer.root.clone();
        crate::ai_history::remove(&root);
        crate::ai::session::remove(&root);
        crate::ai::codemode::clear_history(&root);
        self.state.ai.code_history.clear();
        self.ai_session = None;
        self.ai_session_appended = 0;
    }
}

fn append_prompt_view(
    lines: &mut Vec<String>,
    label: &str,
    rules: &crate::ai::rules::WorkspaceRules,
    missing: &str,
) {
    match &rules.source {
        Some(path) => {
            lines.push(format!("{label}: {}", path.display()));
            lines.push(format!(
                "{label} size: {} bytes{}",
                rules.text.len(),
                if rules.truncated {
                    " (truncated at 16 KiB)"
                } else {
                    ""
                }
            ));
        }
        None => lines.push(missing.to_string()),
    }
    if let Some(warning) = &rules.warning {
        lines.push(format!("{label} warning: {warning}"));
    }
    if !rules.text.is_empty() {
        lines.push(String::new());
        lines.extend(rules.text.lines().map(str::to_string));
    }
}

fn expand_home(value: &str) -> std::path::PathBuf {
    if value == "~" {
        return std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(value));
    }
    if let Some(rest) = value.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return std::path::PathBuf::from(home).join(rest);
    }
    std::path::PathBuf::from(value)
}

fn normalize_lexical(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn lsp_tool_kind(tool: &str) -> Option<super::LspToolKind> {
    Some(match tool {
        "lsp_hover" => super::LspToolKind::Hover,
        "lsp_definition" => super::LspToolKind::Definition,
        "lsp_references" => super::LspToolKind::References,
        "lsp_declaration" => super::LspToolKind::Declaration,
        "lsp_type_definition" => super::LspToolKind::TypeDefinition,
        "lsp_implementation" => super::LspToolKind::Implementation,
        "lsp_symbols" => super::LspToolKind::Symbols,
        "lsp_workspace_symbols" => super::LspToolKind::WorkspaceSymbols,
        "lsp_code_actions" => super::LspToolKind::CodeActions,
        "lsp_workspace_diagnostics" => super::LspToolKind::WorkspaceDiagnostics,
        "lsp_apply_code_action" => super::LspToolKind::ApplyCodeAction,
        _ => return None,
    })
}

fn send_lsp_request(
    manager: &mut crate::lsp::LspManager,
    kind: super::LspToolKind,
    document: &crate::editor::document::Document,
    cursor: usize,
    query: &str,
) -> Result<(), String> {
    match kind {
        super::LspToolKind::Hover => manager.hover(document, cursor),
        super::LspToolKind::Definition => manager.definition(document, cursor),
        super::LspToolKind::References => manager.references(document, cursor),
        super::LspToolKind::Declaration => manager.declaration(document, cursor),
        super::LspToolKind::TypeDefinition => manager.type_definition(document, cursor),
        super::LspToolKind::Implementation => manager.implementation(document, cursor),
        super::LspToolKind::Symbols => manager.symbols(document),
        super::LspToolKind::WorkspaceSymbols => manager.workspace_symbols(document, query),
        super::LspToolKind::CodeActions => manager.code_actions(document, cursor),
        super::LspToolKind::WorkspaceDiagnostics => manager.workspace_diagnostics(document),
        super::LspToolKind::ApplyCodeAction => manager.code_actions(document, cursor),
    }
}

fn canonicalish(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(path) = std::fs::canonicalize(path) {
        return path;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(parent) = std::fs::canonicalize(parent)
    {
        return parent.join(name);
    }
    normalize_lexical(path)
}

fn format_diagnostics(diagnostics: &[crate::lsp::Diagnostic]) -> String {
    if diagnostics.is_empty() {
        return "(none)".to_string();
    }
    diagnostics
        .iter()
        .map(|diagnostic| {
            let severity = match diagnostic.severity {
                crate::lsp::Severity::Error => "error",
                crate::lsp::Severity::Warning => "warning",
                crate::lsp::Severity::Info => "info",
            };
            format!(
                "{}:{}: {severity}: {}",
                diagnostic.line + 1,
                diagnostic.column + 1,
                diagnostic.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn idle_compact_due(messages: &[Value], config: &crate::config::AiConfig) -> bool {
    if !config.idle_compact {
        return false;
    }
    crate::ai::context_tokens(messages).saturating_mul(100)
        >= config.context_limit().saturating_mul(IDLE_COMPACT_PERCENT)
}

pub(crate) fn format_objective_reports(
    reports: &[(u64, crate::ai::subagent::SubagentResult)],
) -> String {
    let mut text = String::from("<objective_reports>\n");
    for (index, (id, report)) in reports.iter().enumerate() {
        text.push_str(&format!(
            "\n## Objective {} (id {id})\nstatus: {}\n{}\n",
            index + 1,
            if report.success { "done" } else { "blocked" },
            report.output.trim()
        ));
    }
    text.push_str("</objective_reports>");
    text
}

pub(crate) fn batch_prompts(arguments: &Value) -> Result<Vec<String>, String> {
    let Some(prompts) = arguments.get("prompts").and_then(Value::as_array) else {
        return Err("prompts must be a non-empty array".to_string());
    };
    if prompts.is_empty() || prompts.len() > 4 {
        return Err("tasks needs between 1 and 4 prompts".to_string());
    }
    let mut result = Vec::new();
    for prompt in prompts {
        let Some(prompt) = prompt
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            return Err("each task prompt must be a non-empty string".to_string());
        };
        result.push(prompt.to_string());
    }
    Ok(result)
}

pub(crate) fn format_batch_reports(reports: &[crate::ai::subagent::SubagentResult]) -> String {
    let mut text = String::new();
    for (index, report) in reports.iter().enumerate() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&format!(
            "## Task {}\nstatus: {}\n{}",
            index + 1,
            if report.success { "ok" } else { "error" },
            report.output.trim()
        ));
    }
    text
}

pub(crate) fn manual_compaction_dropped(
    messages: &[Value],
    config: &crate::config::AiConfig,
) -> Vec<Value> {
    let mut compact = config.clone();
    compact.max_history_turns = compact.max_history_turns.clamp(1, 2);
    compact.max_context_tokens = 1;
    compact.clear_model_configs();
    crate::ai::trim_plan(messages, &[], &compact).dropped
}

fn mention_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            ')' | ']' | '}' | ',' | ';' | '!' | '?' | '"' | '\'' | '<' | '>'
        )
}

struct MentionCandidate<'a> {
    index: usize,
    text: &'a str,
}

impl AsRef<str> for MentionCandidate<'_> {
    fn as_ref(&self) -> &str {
        self.text
    }
}

impl MentionPopup {
    fn refilter(&mut self) {
        if self.query.is_empty() {
            self.candidates = self
                .files
                .iter()
                .take(MAX_MENTION_SUGGESTIONS)
                .cloned()
                .collect();
        } else {
            let pattern = Pattern::parse(&self.query, CaseMatching::Smart, Normalization::Smart);
            let mut matcher = Matcher::new(Config::DEFAULT);
            let scored = pattern.match_list(
                self.files
                    .iter()
                    .enumerate()
                    .map(|(index, text)| MentionCandidate { index, text }),
                &mut matcher,
            );
            let indices: Vec<usize> = scored
                .into_iter()
                .take(MAX_MENTION_SUGGESTIONS)
                .map(|(candidate, _score)| candidate.index)
                .collect();
            self.candidates = indices
                .into_iter()
                .map(|index| self.files[index].clone())
                .collect();
        }
        if self.selected >= self.candidates.len() {
            self.selected = self.candidates.len().saturating_sub(1);
        }
    }
}

fn parse_mention_range(suffix: &str) -> Option<(usize, usize)> {
    let (start, end) = match suffix.split_once('-') {
        Some((start, end)) => (start, end),
        None => (suffix, suffix),
    };
    let start = start.parse::<usize>().ok()?;
    let end = end.parse::<usize>().ok()?;
    (start >= 1 && end >= start).then_some((start, end))
}

fn image_mime(path: &std::path::Path) -> Option<&'static str> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn attachment_path(label: &str) -> &str {
    label.split(" (").next().unwrap_or(label)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MentionSpec {
    pub path: String,
    pub lines: Option<(usize, usize)>,
}

pub(crate) fn extract_mentions(text: &str) -> Vec<MentionSpec> {
    let mut mentions = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (index, _) in text.match_indices('@') {
        if mentions.len() >= MAX_MENTIONS {
            break;
        }
        let before = text[..index].chars().next_back();
        if before
            .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '(' | '[' | '{' | '"' | '\''))
        {
            continue;
        }
        let rest = &text[index + 1..];
        let end = rest
            .find(|ch: char| {
                ch.is_whitespace()
                    || matches!(
                        ch,
                        ')' | ']' | '}' | ',' | ';' | '!' | '?' | '"' | '\'' | '<' | '>'
                    )
            })
            .unwrap_or(rest.len());
        let path = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}']);
        if path.is_empty() || path == "@" {
            continue;
        }
        let (path, lines) = match path.rsplit_once(':') {
            Some((base, suffix)) if !base.is_empty() => match parse_mention_range(suffix) {
                Some((start, end)) => (base.to_string(), Some((start, end))),
                None => (path.to_string(), None),
            },
            _ => (path.to_string(), None),
        };
        let key = match lines {
            Some((start, end)) => format!("{path}:{start}-{end}"),
            None => path.clone(),
        };
        if seen.insert(key) {
            mentions.push(MentionSpec { path, lines });
        }
    }
    mentions
}

fn add_tool_definitions(
    server: &str,
    server_tools: &[crate::mcp::Tool],
    config: &crate::config::AiConfig,
    read_only_only: bool,
    map: &mut std::collections::BTreeMap<String, (String, String)>,
    tools: &mut Vec<Value>,
) {
    for tool in server_tools {
        if !tool_allowed(config, server, &tool.name)
            || (read_only_only && tool.capability() != "read-only")
        {
            continue;
        }
        let api = format!("{server}__{}", tool.name);
        map.insert(api.clone(), (server.to_string(), tool.name.clone()));
        tools.push(json!({
            "type": "function",
            "function": {
                "name": api,
                "description": tool.description,
                "parameters": tool.input_schema
            }
        }));
    }
}

fn tool_allowed(config: &crate::config::AiConfig, server: &str, tool: &str) -> bool {
    if config.code_only && server == crate::native::SERVER && tool != "code" {
        return false;
    }
    tool_policy_allows(config, server, tool)
}

fn tool_policy_allows(config: &crate::config::AiConfig, server: &str, tool: &str) -> bool {
    let id = format!("{server}/{tool}");
    if config
        .denied_tools
        .iter()
        .any(|pattern| tool_pattern_matches(pattern, &id))
    {
        return false;
    }
    config.allowed_tools.is_empty()
        || config
            .allowed_tools
            .iter()
            .any(|pattern| tool_pattern_matches(pattern, &id))
}

fn tool_pattern_matches(pattern: &str, id: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return id.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return id.ends_with(suffix);
    }
    pattern == id
}

fn truncate_tool_text(text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push_str("\n[truncated]");
    out
}

fn tool_content_value(content: &[ToolContent], text: &str) -> Value {
    if !content
        .iter()
        .any(|item| matches!(item, ToolContent::Image { .. }))
    {
        return Value::String(text.to_string());
    }
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(json!({"type": "text", "text": text}));
    }
    for item in content {
        if let ToolContent::Image { mime_type, data } = item {
            parts.push(json!({
                "type": "image",
                "mimeType": mime_type,
                "data": data
            }));
        }
    }
    Value::Array(parts)
}

fn tool_content_text(content: &[ToolContent]) -> String {
    let mut text = String::new();
    for item in content {
        let piece = match item {
            ToolContent::Text(text) => text.clone(),
            ToolContent::Image { mime_type, data } => {
                format!("[image {mime_type}; {} base64 bytes]", data.len())
            }
            ToolContent::Other(value) => {
                serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
            }
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&piece);
    }
    text
}

fn insert_ai_char(app: &mut App, ch: char) {
    let byte = char_byte(&app.state.ai.input, app.state.ai.cursor);
    app.state.ai.input.insert(byte, ch);
    app.state.ai.cursor += 1;
}

fn char_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn human_age(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

fn pause_expired(modified: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    now.duration_since(modified)
        .map(|age| age.as_secs() > CODE_PAUSE_TTL_SECS)
        .unwrap_or(false)
}

/// Wait for a sandbox MCP reply while honoring cancellation, so Esc does not
/// wait for a slow or dead server.
fn recv_mcp_reply(
    wait: &std::sync::mpsc::Receiver<Result<String, String>>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    loop {
        match wait.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(reply) => return reply,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("script cancelled".to_string());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("the editor stopped this script".to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_mcp_reply_stops_on_cancel() {
        let (sender, wait) = std::sync::mpsc::channel::<Result<String, String>>();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(60));
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let result = recv_mcp_reply(&wait, &cancel);
        assert_eq!(result, Err("script cancelled".to_string()));
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        drop(sender);
    }

    #[test]
    fn diagnostics_format_with_one_based_positions() {
        let diagnostics = vec![crate::lsp::Diagnostic {
            line: 2,
            column: 4,
            severity: crate::lsp::Severity::Error,
            message: "unknown name".to_string(),
        }];
        assert_eq!(format_diagnostics(&diagnostics), "3:5: error: unknown name");
        assert_eq!(format_diagnostics(&[]), "(none)");
    }

    #[test]
    fn paused_scripts_expire_after_a_week() {
        let now = std::time::SystemTime::now();
        assert!(!pause_expired(
            now - std::time::Duration::from_secs(6 * 24 * 60 * 60),
            now
        ));
        assert!(pause_expired(
            now - std::time::Duration::from_secs(8 * 24 * 60 * 60),
            now
        ));
    }

    #[test]
    fn ages_round_to_compact_units() {
        assert_eq!(human_age(5), "5s");
        assert_eq!(human_age(65), "1m");
        assert_eq!(human_age(3_700), "1h");
        assert_eq!(human_age(90_000), "1d");
    }
}
