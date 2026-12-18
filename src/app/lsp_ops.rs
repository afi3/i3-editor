//! LSP integration: snapping server events into UI state and dispatching the
//! completion, hover, and definition commands.

use crate::error::Result;
use crate::lsp::{Event, Location};
use crate::state::{CompletionPopup, DocumentId, Focus};

use super::{App, same_path};

impl App {
    /// Drop LSP state and start servers again for the current root/config.
    pub(crate) fn restart_lsp(&mut self) {
        if let Some(manager) = self.lsp.as_mut() {
            manager.restart(&self.state.config.lsp, self.state.explorer.root.clone());
        }
        self.state.lsp_diagnostics.clear();
        self.state.completions = None;
        self.state.hover = None;
    }

    /// Drain server messages and update diagnostics and popups.
    pub(crate) fn pump_lsp(&mut self) {
        let Some(manager) = self.lsp.as_mut() else {
            return;
        };
        let events = manager.pump(&self.state.documents);
        if !events.is_empty() {
            self.dirty = true;
        }
        let open: std::collections::HashSet<DocumentId> =
            self.state.documents.keys().copied().collect();
        self.state.lsp_diagnostics.retain(|id, _| open.contains(id));
        let mut pending_definition = None;
        let mut diagnostic_updates = Vec::new();
        for event in events {
            match event {
                Event::Diagnostics {
                    path,
                    mut diagnostics,
                } => {
                    if let Some(id) = self.document_for_path(&path) {
                        if let Some(document) = self.state.documents.get(&id) {
                            convert_diagnostic_columns(document, &mut diagnostics);
                        }
                        self.state.lsp_diagnostics.insert(id, diagnostics.clone());
                    }
                    diagnostic_updates.push((path, diagnostics));
                }
                Event::Completion {
                    document,
                    revision,
                    items,
                } => {
                    let current = self.state.documents.get(&document).map(|doc| doc.revision);
                    if current != Some(revision)
                        || self.state.active_document_id() != Some(document)
                    {
                        continue;
                    }
                    let count = items.len();
                    self.state.hover = None;
                    self.state.completions = Some(CompletionPopup {
                        document,
                        revision,
                        items,
                        selected: 0,
                    });
                    if count == 0 {
                        self.notify("no completions");
                    }
                }
                Event::Hover {
                    document,
                    revision,
                    text,
                } => {
                    if self.finish_native_lsp_hover(document, revision, &text) {
                        continue;
                    }
                    let current = self.state.documents.get(&document).map(|doc| doc.revision);
                    if current != Some(revision)
                        || self.state.active_document_id() != Some(document)
                    {
                        continue;
                    }
                    self.state.completions = None;
                    self.state.hover = (!text.is_empty()).then_some(text);
                }
                Event::Definition {
                    document,
                    revision,
                    location,
                } => {
                    if self.finish_native_lsp_definition(document, revision, location.as_ref()) {
                        continue;
                    }
                    let current = self.state.documents.get(&document).map(|doc| doc.revision);
                    if current != Some(revision)
                        || self.state.active_document_id() != Some(document)
                    {
                        continue;
                    }
                    pending_definition = Some(location);
                }
                Event::References {
                    document,
                    revision,
                    locations,
                } => {
                    self.finish_native_lsp_references(document, revision, &locations);
                }
                Event::Declaration {
                    document,
                    revision,
                    location,
                } => {
                    self.finish_native_lsp_location(document, revision, location.as_ref());
                }
                Event::TypeDefinition {
                    document,
                    revision,
                    location,
                } => {
                    self.finish_native_lsp_location(document, revision, location.as_ref());
                }
                Event::Implementation {
                    document,
                    revision,
                    locations,
                } => {
                    self.finish_native_lsp_references(document, revision, &locations);
                }
                Event::Symbols {
                    document,
                    revision,
                    symbols,
                } => {
                    self.finish_native_lsp_symbols(document, revision, &symbols);
                }
                Event::WorkspaceSymbols { symbols } => {
                    self.finish_native_lsp_workspace_symbols(&symbols);
                }
                Event::CodeActions {
                    document,
                    revision,
                    actions,
                } => {
                    if self.finish_native_lsp_apply_code_action(document, revision, &actions) {
                        continue;
                    }
                    self.finish_native_lsp_code_actions(document, revision, &actions);
                }
                Event::WorkspaceDiagnostics { reports } => {
                    self.finish_native_lsp_workspace_diagnostics(&reports);
                }
                Event::Warning(message) => self.notify(message),
            }
        }
        for (path, diagnostics) in diagnostic_updates {
            self.finish_native_diagnostics(path, diagnostics);
        }
        self.expire_native_diagnostics();
        self.expire_native_lsp();
        if let Some(location) = pending_definition {
            let result = match location {
                Some(location) => self.goto_lsp_location(location),
                None => {
                    self.notify("no definition found");
                    Ok(())
                }
            };
            self.finish(result);
        }
    }

    fn finish_native_lsp_hover(&mut self, document: DocumentId, revision: u64, text: &str) -> bool {
        let Some(wait) = self.native_lsp.as_ref() else {
            return false;
        };
        if wait.kind != super::LspToolKind::Hover
            || wait.document != document
            || wait.revision != revision
        {
            return false;
        }
        let output = if text.trim().is_empty() {
            "no hover information".to_string()
        } else {
            text.to_string()
        };
        self.finish_native_lsp(output, false);
        true
    }

    fn finish_native_lsp_definition(
        &mut self,
        document: DocumentId,
        revision: u64,
        location: Option<&Location>,
    ) -> bool {
        let Some(wait) = self.native_lsp.as_ref() else {
            return false;
        };
        if wait.kind != super::LspToolKind::Definition
            || wait.document != document
            || wait.revision != revision
        {
            return false;
        }
        let output = match location {
            Some(location) => format!(
                "{}:{}:{}",
                location.path.display(),
                location.line + 1,
                location.character + 1
            ),
            None if wait.kind == super::LspToolKind::Declaration => {
                "no declaration found".to_string()
            }
            None if wait.kind == super::LspToolKind::TypeDefinition => {
                "no type definition found".to_string()
            }
            None => "no definition found".to_string(),
        };
        self.finish_native_lsp(output, false);
        true
    }

    fn finish_native_lsp_location(
        &mut self,
        document: DocumentId,
        revision: u64,
        location: Option<&Location>,
    ) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if !matches!(
            wait.kind,
            super::LspToolKind::Definition
                | super::LspToolKind::Declaration
                | super::LspToolKind::TypeDefinition
        ) || wait.document != document
            || wait.revision != revision
        {
            return;
        }
        let output = match location {
            Some(location) => format!(
                "{}:{}:{}",
                location.path.display(),
                location.line + 1,
                location.character + 1
            ),
            None if wait.kind == super::LspToolKind::Declaration => {
                "no declaration found".to_string()
            }
            None if wait.kind == super::LspToolKind::TypeDefinition => {
                "no type definition found".to_string()
            }
            None => "no definition found".to_string(),
        };
        self.finish_native_lsp(output, false);
    }

    fn finish_native_lsp_apply_code_action(
        &mut self,
        document: DocumentId,
        revision: u64,
        actions: &[crate::lsp::CodeActionInfo],
    ) -> bool {
        let (title, allowed) = {
            let Some(wait) = self.native_lsp.as_ref() else {
                return false;
            };
            if wait.kind != super::LspToolKind::ApplyCodeAction
                || wait.document != document
                || wait.revision != revision
            {
                return false;
            }
            let Some(title) = wait.action_title.clone() else {
                self.finish_native_lsp("code action title is missing".to_string(), true);
                return true;
            };
            (title, wait.path.clone())
        };
        let Some(action) = actions.iter().find(|action| action.title == title) else {
            self.finish_native_lsp(format!("code action '{title}' is no longer offered"), true);
            return true;
        };
        let Some(edit) = action.edit_json.as_deref() else {
            self.finish_native_lsp(format!("code action '{title}' has no inline edit"), true);
            return true;
        };
        if self
            .state
            .documents
            .get(&document)
            .is_some_and(|document| document.dirty)
        {
            self.finish_native_lsp(
                "file has unsaved changes; save or reload it first".to_string(),
                true,
            );
            return true;
        }
        let root = self.state.explorer.root.clone();
        match apply_workspace_edit(&root, &allowed, edit) {
            Ok(output) => match self.reload_document(document) {
                Ok(()) => self.finish_native_lsp(output, false),
                Err(error) => self.finish_native_lsp(format!("{output}\nreload: {error}"), true),
            },
            Err(error) => self.finish_native_lsp(error, true),
        }
        true
    }

    fn finish_native_lsp_workspace_diagnostics(
        &mut self,
        reports: &[(std::path::PathBuf, Vec<crate::lsp::Diagnostic>)],
    ) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if wait.kind != super::LspToolKind::WorkspaceDiagnostics {
            return;
        }
        let mut lines = Vec::new();
        for (path, diagnostics) in reports {
            for diagnostic in diagnostics {
                lines.push(format!(
                    "{}:{}:{} {}: {}",
                    path.display(),
                    diagnostic.line + 1,
                    diagnostic.column + 1,
                    match diagnostic.severity {
                        crate::lsp::Severity::Error => "error",
                        crate::lsp::Severity::Warning => "warning",
                        crate::lsp::Severity::Info => "info",
                    },
                    diagnostic.message
                ));
                if lines.len() >= 500 {
                    lines.push("[truncated]".to_string());
                    break;
                }
            }
            if lines.len() >= 500 {
                break;
            }
        }
        let output = if lines.is_empty() {
            "no workspace diagnostics".to_string()
        } else {
            lines.join("\n")
        };
        self.finish_native_lsp(output, false);
    }

    fn finish_native_lsp_code_actions(
        &mut self,
        document: DocumentId,
        revision: u64,
        actions: &[crate::lsp::CodeActionInfo],
    ) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if wait.kind != super::LspToolKind::CodeActions
            || wait.document != document
            || wait.revision != revision
        {
            return;
        }
        let output = if actions.is_empty() {
            "no code actions found".to_string()
        } else {
            actions
                .iter()
                .map(|action| format!("{} [{}]", action.title, action.kind))
                .collect::<Vec<_>>()
                .join("\n")
        };
        self.finish_native_lsp(output, false);
    }

    fn finish_native_lsp_workspace_symbols(&mut self, symbols: &[crate::lsp::SymbolNode]) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if wait.kind != super::LspToolKind::WorkspaceSymbols {
            return;
        }
        let mut lines = Vec::new();
        collect_symbols(symbols, 0, &mut lines);
        if lines.len() > 500 {
            lines.truncate(500);
            lines.push("[truncated]".to_string());
        }
        let output = if lines.is_empty() {
            "no workspace symbols found".to_string()
        } else {
            lines.join("\n")
        };
        self.finish_native_lsp(output, false);
    }

    fn finish_native_lsp_symbols(
        &mut self,
        document: DocumentId,
        revision: u64,
        symbols: &[crate::lsp::SymbolNode],
    ) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if wait.kind != super::LspToolKind::Symbols
            || wait.document != document
            || wait.revision != revision
        {
            return;
        }
        let mut lines = Vec::new();
        collect_symbols(symbols, 0, &mut lines);
        if lines.len() > 500 {
            lines.truncate(500);
            lines.push("[truncated]".to_string());
        }
        let output = if lines.is_empty() {
            "no symbols found".to_string()
        } else {
            lines.join("\n")
        };
        self.finish_native_lsp(output, false);
    }

    fn finish_native_lsp_references(
        &mut self,
        document: DocumentId,
        revision: u64,
        locations: &[Location],
    ) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if !matches!(
            wait.kind,
            super::LspToolKind::References | super::LspToolKind::Implementation
        ) || wait.document != document
            || wait.revision != revision
        {
            return;
        }
        let output = if locations.is_empty() {
            "no references found".to_string()
        } else {
            let mut text = locations
                .iter()
                .take(100)
                .map(|location| {
                    format!(
                        "{}:{}:{}",
                        location.path.display(),
                        location.line + 1,
                        location.character + 1
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            if locations.len() > 100 {
                text.push_str("\n[truncated]");
            }
            text
        };
        self.finish_native_lsp(output, false);
    }

    fn finish_native_lsp(&mut self, output: String, is_error: bool) {
        if let Some(reply) = self.native_lsp.take().and_then(|wait| wait.code_reply) {
            let _ = reply.send(if is_error { Err(output) } else { Ok(output) });
            self.dirty = true;
            return;
        }
        let Some(waiting) = self.state.ai.waiting.as_ref().cloned() else {
            return;
        };
        self.finish_ai_tool(
            &waiting.id,
            &waiting.server,
            &waiting.tool,
            &[crate::mcp::ToolContent::Text(output)],
            is_error,
        );
        self.dirty = true;
    }

    pub(crate) fn expire_native_lsp(&mut self) {
        let Some(wait) = self.native_lsp.as_ref() else {
            return;
        };
        if wait.started.elapsed() < std::time::Duration::from_secs(5) {
            return;
        }
        let message = format!("LSP request for {} timed out", wait.path.display());
        self.finish_native_lsp(message, true);
    }

    fn require_lsp(&mut self) -> bool {
        if self
            .lsp
            .as_ref()
            .is_some_and(|manager| manager.is_configured())
        {
            return true;
        }
        self.notify("no language servers configured; F1 > lsp_install");
        false
    }

    pub(crate) fn lsp_install(&mut self) -> Result<()> {
        if self.lsp_install.is_some() {
            self.notify("a language server install is already running");
            return Ok(());
        }
        let Some(document) = self.state.active_document() else {
            self.notify("open a file before installing its language server");
            return Ok(());
        };
        let Some(path) = document.path.as_deref() else {
            self.notify("save the document before installing its language server");
            return Ok(());
        };
        let Some(provider) = crate::lsp_install::provider_for_path(path) else {
            self.notify(format!(
                "no installable language server for {}",
                document.display_name()
            ));
            return Ok(());
        };
        if self.state.config.lsp.servers.contains_key(provider.id) {
            self.notify(format!(
                "{} language server is already configured",
                provider.label
            ));
            return Ok(());
        }
        let Some(directory) = crate::config::lsp_dir() else {
            self.notify("no config directory for language servers");
            return Ok(());
        };
        self.lsp_install = Some(crate::lsp_install::spawn(provider, directory));
        self.notify(format!(
            "installing {} language server in the background",
            provider.label
        ));
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn lsp_uninstall(&mut self) -> Result<()> {
        if self.lsp_install.is_some() {
            self.notify("a language server install is already running");
            return Ok(());
        }
        let Some(document) = self.state.active_document() else {
            self.notify("open a file before removing its language server");
            return Ok(());
        };
        let Some(path) = document.path.as_deref() else {
            self.notify("save the document before removing its language server");
            return Ok(());
        };
        let Some(provider) = crate::lsp_install::provider_for_path(path) else {
            self.notify(format!(
                "no installable language server for {}",
                document.display_name()
            ));
            return Ok(());
        };
        match crate::config::take_managed_lsp_server(provider.id) {
            Ok(Some(_)) => {}
            Ok(None) => {
                self.notify(format!(
                    "{} was not installed by i3-editor; edit config.toml instead",
                    provider.label
                ));
                return Ok(());
            }
            Err(error) => {
                self.notify(format!("cannot remove managed LSP config: {error}"));
                return Ok(());
            }
        };
        self.reload_config();
        if self.state.config_path.is_none() {
            self.state.config.lsp.servers.remove(provider.id);
            self.restart_lsp();
        }
        if self.state.config.lsp.servers.contains_key(provider.id) {
            self.notify(format!(
                "{} managed entry removed; explicit config still active",
                provider.label
            ));
            return Ok(());
        }
        self.notify(format!(
            "{} language server unregistered; local files under lsp/ are kept",
            provider.label
        ));
        Ok(())
    }

    pub(crate) fn pump_lsp_install(&mut self) {
        let Some(task) = self.lsp_install.as_ref() else {
            return;
        };
        let mut events = Vec::new();
        while let Ok(event) = task.rx.try_recv() {
            events.push(event);
        }
        let label = task.label;
        let mut finished = false;
        for event in events {
            match event {
                crate::lsp_install::Event::Status(message) => {
                    self.notify(message);
                    self.dirty = true;
                }
                crate::lsp_install::Event::Done { key, server } => {
                    self.state
                        .config
                        .lsp
                        .servers
                        .insert(key.clone(), server.clone());
                    let persistence = crate::config::persist_lsp_server(&key, &server);
                    self.restart_lsp();
                    match persistence {
                        Ok(()) => self.notify(format!(
                            "{label} language server installed; diagnostics will follow"
                        )),
                        Err(error) => self.notify(format!(
                            "{label} language server active, but lsp.toml was not saved: {error}"
                        )),
                    }
                    finished = true;
                    self.dirty = true;
                }
                crate::lsp_install::Event::Failed { key, message } => {
                    self.notify(format!("{key} language server install failed: {message}"));
                    finished = true;
                    self.dirty = true;
                }
            }
        }
        if finished {
            self.lsp_install = None;
        }
    }

    fn document_for_path(&self, path: &std::path::Path) -> Option<DocumentId> {
        self.state
            .documents
            .iter()
            .find(|(_, document)| {
                document
                    .path
                    .as_deref()
                    .is_some_and(|open| same_path(open, path))
            })
            .map(|(id, _)| *id)
    }

    pub(crate) fn lsp_completion(&mut self) -> Result<()> {
        if !self.require_lsp() {
            return Ok(());
        }
        let Some(document) = self.state.active_document() else {
            self.notify("no active document");
            return Ok(());
        };
        let Some(cursor) = self.state.focused_pane().map(|pane| pane.cursor) else {
            return Ok(());
        };
        let Some(manager) = self.lsp.as_mut() else {
            self.notify("language server unavailable");
            return Ok(());
        };
        match manager.completion(document, cursor) {
            Ok(()) => self.notify("completion requested"),
            Err(error) => self.notify(error),
        }
        Ok(())
    }

    pub(crate) fn lsp_hover(&mut self) -> Result<()> {
        if !self.require_lsp() {
            return Ok(());
        }
        let Some(document) = self.state.active_document() else {
            self.notify("no active document");
            return Ok(());
        };
        let Some(cursor) = self.state.focused_pane().map(|pane| pane.cursor) else {
            return Ok(());
        };
        let Some(manager) = self.lsp.as_mut() else {
            self.notify("language server unavailable");
            return Ok(());
        };
        match manager.hover(document, cursor) {
            Ok(()) => self.notify("hover requested"),
            Err(error) => self.notify(error),
        }
        Ok(())
    }

    pub(crate) fn lsp_definition(&mut self) -> Result<()> {
        if !self.require_lsp() {
            return Ok(());
        }
        let Some(document) = self.state.active_document() else {
            self.notify("no active document");
            return Ok(());
        };
        let Some(cursor) = self.state.focused_pane().map(|pane| pane.cursor) else {
            return Ok(());
        };
        let Some(manager) = self.lsp.as_mut() else {
            self.notify("language server unavailable");
            return Ok(());
        };
        match manager.definition(document, cursor) {
            Ok(()) => self.notify("definition requested"),
            Err(error) => self.notify(error),
        }
        Ok(())
    }

    fn goto_lsp_location(&mut self, location: Location) -> Result<()> {
        self.open_document(location.path.clone())?;
        let Some(id) = self.state.active_document_id() else {
            return Ok(());
        };
        let (line, cursor) = {
            let Some(document) = self.state.documents.get(&id) else {
                return Ok(());
            };
            let line = location.line.min(document.line_count().saturating_sub(1));
            let text = document.line_text(line);
            let chars = crate::lsp::utf16_to_char(&text, location.character);
            (line, document.char_of_line(line) + chars)
        };
        if let Some(document) = self.state.documents.get_mut(&id) {
            document.unfold_line(line);
        }
        if let Some(pane) = self
            .state
            .focused_pane_mut()
            .filter(|pane| pane.active == Some(id))
        {
            pane.cursor = cursor;
            pane.anchor = None;
            pane.target_col = None;
        }
        self.state.completions = None;
        self.state.hover = None;
        self.ensure_cursor_visible();
        let name = self
            .state
            .documents
            .get(&id)
            .map(|document| document.display_name())
            .unwrap_or_default();
        self.notify(format!("{name}:{}", line + 1));
        Ok(())
    }

    /// Handle a key while the completion popup is open. Returns whether the key
    /// was consumed; other keys close the popup and reach the editor.
    pub(crate) fn handle_completion_key(&mut self, combo: crate::input::KeyCombo) -> bool {
        use ratatui::crossterm::event::KeyCode;

        let Some(popup) = &mut self.state.completions else {
            return false;
        };
        match combo.code {
            KeyCode::Up => {
                popup.selected = popup.selected.saturating_sub(1);
            }
            KeyCode::Down => {
                popup.selected = (popup.selected + 1).min(popup.items.len().saturating_sub(1));
            }
            KeyCode::Esc => self.state.completions = None,
            KeyCode::Enter => {
                let Some(item) = popup.items.get(popup.selected).cloned() else {
                    self.state.completions = None;
                    return true;
                };
                let document = popup.document;
                let revision = popup.revision;
                self.state.completions = None;
                let current = self
                    .state
                    .documents
                    .get(&document)
                    .map(|document| document.revision);
                if current != Some(revision) || self.state.active_document_id() != Some(document) {
                    return true;
                }
                let result = match item.range {
                    Some(range)
                        if self
                            .state
                            .focused_pane()
                            .is_some_and(|pane| pane.extra.is_empty()) =>
                    {
                        self.apply_completion_range(document, range, &item.insert)
                    }
                    _ => self.insert_text(&item.insert),
                };
                self.finish(result);
            }
            _ => {
                self.state.completions = None;
                return false;
            }
        }
        true
    }

    /// Replace the range the server asked for. The caller checked the document
    /// and revision, so these offsets still describe this text.
    fn apply_completion_range(
        &mut self,
        id: DocumentId,
        range: crate::lsp::CompletionRange,
        text: &str,
    ) -> Result<()> {
        let (start, end) = {
            let Some(document) = self.state.documents.get(&id) else {
                return Ok(());
            };
            let last = document.line_count().saturating_sub(1);
            let start = char_offset(document, range.start_line.min(last), range.start_character);
            let end = char_offset(document, range.end_line.min(last), range.end_character);
            (start, end)
        };
        if end < start {
            return Ok(());
        }
        let cursor_after = start + text.chars().count();
        {
            let crate::state::AppState {
                documents,
                panes,
                focus,
                ..
            } = &mut self.state;
            let Focus::Pane(pane_id) = *focus else {
                return Ok(());
            };
            let Some(pane) = panes.get_mut(&pane_id) else {
                return Ok(());
            };
            if pane.active != Some(id) {
                return Ok(());
            }
            let Some(document) = documents.get_mut(&id) else {
                return Ok(());
            };
            let scroll_before = (pane.scroll_top, pane.scroll_left);
            document.replace(start..end, text, pane.cursor, cursor_after, scroll_before);
            pane.cursor = cursor_after;
            pane.anchor = None;
            pane.target_col = None;
        }
        self.ensure_cursor_visible();
        self.plugin_event("change");
        Ok(())
    }

    /// Close a hover popup; any non-Esc key also closes it and continues.
    pub(crate) fn handle_hover_key(&mut self, combo: crate::input::KeyCombo) -> bool {
        if self.state.hover.is_none() {
            return false;
        }
        if combo.code == ratatui::crossterm::event::KeyCode::Esc {
            self.state.hover = None;
            return true;
        }
        self.state.hover = None;
        false
    }
}

/// Char offset of a UTF-16 column within `line`.
fn char_offset(
    document: &crate::editor::document::Document,
    line: usize,
    character: usize,
) -> usize {
    document.char_of_line(line) + crate::lsp::utf16_to_char(&document.line_text(line), character)
}

fn convert_diagnostic_columns(
    document: &crate::editor::document::Document,
    diagnostics: &mut [crate::lsp::Diagnostic],
) {
    for diagnostic in diagnostics {
        if diagnostic.line >= document.line_count() {
            continue;
        }
        let text = document.line_text(diagnostic.line);
        diagnostic.column = crate::lsp::utf16_to_char(&text, diagnostic.column);
    }
}

fn collect_symbols(symbols: &[crate::lsp::SymbolNode], depth: usize, lines: &mut Vec<String>) {
    for symbol in symbols {
        if lines.len() >= 500 {
            return;
        }
        lines.push(format!(
            "{}{} [{}] {}:{}",
            "  ".repeat(depth.min(16)),
            symbol.name,
            symbol.kind,
            symbol.line + 1,
            symbol.character + 1
        ));
        collect_symbols(&symbol.children, depth + 1, lines);
    }
}

fn apply_workspace_edit(
    root: &std::path::Path,
    allowed: &std::path::Path,
    raw: &str,
) -> Result<String, String> {
    let edit: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| format!("code action edit: {error}"))?;
    if edit.get("documentChanges").is_some() {
        return Err("code action documentChanges are not supported".to_string());
    }
    let changes = edit
        .get("changes")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "code action edit has no changes".to_string())?;
    let root_canonical = root
        .canonicalize()
        .map_err(|error| format!("workspace root: {error}"))?;
    let allowed = allowed
        .canonicalize()
        .map_err(|error| format!("code action path: {error}"))?;
    if !allowed.starts_with(&root_canonical) {
        return Err("code action path is outside the workspace".to_string());
    }
    let mut writes = Vec::new();
    for (uri, edits) in changes {
        let Some(path) = crate::lsp::path_from_uri(uri) else {
            return Err(format!("invalid code action URI {uri}"));
        };
        let path = path
            .canonicalize()
            .map_err(|error| format!("code action path: {error}"))?;
        if path != allowed {
            return Err("code action edits a file outside the approved target".to_string());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let Some(edits) = edits.as_array() else {
            return Err("code action edits must be an array".to_string());
        };
        let mut replacements = Vec::new();
        for edit in edits {
            let start = edit.get("range").and_then(|range| range.get("start"));
            let end = edit.get("range").and_then(|range| range.get("end"));
            let Some(new_text) = edit.get("newText").and_then(serde_json::Value::as_str) else {
                return Err("code action edit has no newText".to_string());
            };
            let Some(start) = start.and_then(|position| edit_offset(&text, position)) else {
                return Err("code action edit has an invalid start position".to_string());
            };
            let Some(end) = end.and_then(|position| edit_offset(&text, position)) else {
                return Err("code action edit has an invalid end position".to_string());
            };
            if start > end {
                return Err("code action edit range is reversed".to_string());
            }
            replacements.push((start, end, new_text.to_string()));
        }
        replacements.sort_by_key(|left| std::cmp::Reverse(left.0));
        let mut limit = text.len();
        let mut result = text.clone();
        for (start, end, new_text) in replacements {
            if end > limit {
                return Err("code action edits overlap".to_string());
            }
            result.replace_range(start..end, &new_text);
            limit = start;
        }
        writes.push((path, result));
    }
    if writes.is_empty() {
        return Err("code action edit has no changes".to_string());
    }
    let mut files = Vec::new();
    for (path, text) in writes {
        crate::editor::document::write_atomic(&path, text.as_bytes())
            .map_err(|error| format!("write {}: {error}", path.display()))?;
        files.push(
            path.strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string(),
        );
    }
    Ok(format!("applied code action to {}", files.join(", ")))
}

fn edit_offset(text: &str, position: &serde_json::Value) -> Option<usize> {
    let line = position.get("line")?.as_u64()? as usize;
    let character = position.get("character")?.as_u64()? as usize;
    let mut line_start = 0;
    let mut current = 0;
    for (index, ch) in text.char_indices() {
        if current == line {
            break;
        }
        if ch == '\n' {
            current += 1;
            line_start = index + 1;
        }
    }
    if current != line {
        return None;
    }
    let line_end = text[line_start..]
        .find('\n')
        .map(|offset| line_start + offset)
        .unwrap_or(text.len());
    let line_text = &text[line_start..line_end];
    let char_index = crate::lsp::utf16_to_char(line_text, character);
    let byte = line_text
        .char_indices()
        .nth(char_index)
        .map(|(index, _)| index)
        .unwrap_or(line_text.len());
    Some(line_start + byte)
}
