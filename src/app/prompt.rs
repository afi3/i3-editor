//! Prompt input and submission.

use std::path::{Path, PathBuf};

use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use crate::command::Command;
use crate::error::{Error, Result};
use crate::input::{KeyCombo, PromptGroup, PromptKind, PromptState};
use crate::state::InputMode;

use super::{App, QuickOpenIndex};

/// Paths kept in the quick-open list; the status bar reports truncation.
const QUICK_OPEN_LIMIT: usize = 50_000;

impl App {
    pub(crate) fn handle_prompt_key(&mut self, combo: KeyCombo) {
        if combo.code == KeyCode::Char('c') && combo.mods.contains(KeyModifiers::CONTROL) {
            self.cancel_prompt();
            return;
        }
        if self.handle_delete_confirmation(combo) {
            return;
        }
        if self.toggle_search_option(combo) {
            return;
        }
        if self.handle_search_history(combo) {
            return;
        }
        match combo.code {
            KeyCode::Esc => {
                self.cancel_prompt();
                return;
            }
            KeyCode::Enter => {
                let replace_file = matches!(
                    &self.state.mode,
                    InputMode::Prompt(prompt)
                        if prompt.kind == PromptKind::ReplaceInFiles
                            && (combo.mods.contains(KeyModifiers::CONTROL) || prompt.active > 0)
                );
                if replace_file {
                    let result = self.replace_selected_project_file();
                    self.finish(result);
                    return;
                }
                if let InputMode::Prompt(prompt) = &mut self.state.mode
                    && prompt.kind == PromptKind::ReplaceInFiles
                {
                    // First Enter moves from the query to the replacement; the
                    // next one is the per-file confirmation.
                    prompt.next_field();
                    return;
                }
                let result = self.submit_prompt();
                self.finish(result);
                return;
            }
            KeyCode::Tab => {
                if let InputMode::Prompt(prompt) = &mut self.state.mode {
                    prompt.next_field();
                }
                return;
            }
            _ => {}
        }
        if self.handle_find_arrow(combo) {
            return;
        }
        if self.edit_prompt(combo) {
            self.refresh_prompt_preview();
        }
    }

    /// Delete is a modal yes/no prompt: `y` submits, `n` or Escape cancels,
    /// and Enter does nothing so the old one-key deletion cannot recur.
    fn handle_delete_confirmation(&mut self, combo: KeyCombo) -> bool {
        if !matches!(
            &self.state.mode,
            InputMode::Prompt(prompt)
                if matches!(
                    prompt.kind,
                    PromptKind::Delete | PromptKind::SkillUninstallConfirm
                )
        ) {
            return false;
        }
        if combo.code == KeyCode::Esc {
            self.cancel_prompt();
            return true;
        }
        if combo
            .mods
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return true;
        }
        match combo.code {
            KeyCode::Char('y' | 'Y') => {
                let result = self.submit_prompt();
                self.finish(result);
            }
            KeyCode::Char('n' | 'N') => self.cancel_prompt(),
            _ => {}
        }
        true
    }

    /// Find uses Up/Down for its match list instead of prompt candidates.
    fn handle_find_arrow(&mut self, combo: KeyCombo) -> bool {
        let InputMode::Prompt(prompt) = &self.state.mode else {
            return false;
        };
        if prompt.kind != PromptKind::Find {
            return false;
        }
        match combo.code {
            KeyCode::Up => {
                self.move_search_selection(-1);
                true
            }
            KeyCode::Down => {
                self.move_search_selection(1);
                true
            }
            _ => false,
        }
    }

    /// Apply an editing key to the prompt field. Returns whether the query
    /// changed, so live searches can refresh.
    fn edit_prompt(&mut self, combo: KeyCombo) -> bool {
        let InputMode::Prompt(prompt) = &mut self.state.mode else {
            return false;
        };
        let lists = prompt.kind.lists_candidates();
        let model_picker = prompt.kind == PromptKind::AiModel;
        let mut edited = false;
        match combo.code {
            KeyCode::Up if lists => prompt.move_selection(-1),
            KeyCode::Down if lists => prompt.move_selection(1),
            KeyCode::Left if model_picker => prompt.move_model_provider(-1),
            KeyCode::Right if model_picker => prompt.move_model_provider(1),
            KeyCode::Left => prompt.cursor_left(),
            KeyCode::Right => prompt.cursor_right(),
            KeyCode::Home => prompt.cursor = 0,
            KeyCode::End => prompt.cursor = prompt.input().chars().count(),
            KeyCode::Backspace => {
                prompt.backspace();
                edited = true;
            }
            KeyCode::Delete => {
                prompt.delete();
                edited = true;
            }
            KeyCode::Char(ch)
                if !combo
                    .mods
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                // The keymap folds an uppercase letter into lowercase plus
                // SHIFT for binding lookup; prompts must keep the typed case.
                let ch = if combo.mods.contains(KeyModifiers::SHIFT) {
                    ch.to_ascii_uppercase()
                } else {
                    ch
                };
                prompt.insert_char(ch);
                edited = true;
            }
            _ => {}
        }
        if edited {
            prompt.history.index = None;
        }
        edited
    }

    pub(crate) fn refresh_prompt_preview(&mut self) {
        let InputMode::Prompt(prompt) = &self.state.mode else {
            return;
        };
        let query_changed = prompt.active == 0;
        match prompt.kind {
            PromptKind::Find => {
                let query = prompt.fields.first().cloned().unwrap_or_default();
                self.preview_search(query);
            }
            PromptKind::Replace if query_changed => {
                let query = prompt.fields.first().cloned().unwrap_or_default();
                self.preview_search(query);
            }
            PromptKind::FindInFiles | PromptKind::ReplaceInFiles if query_changed => {
                let query = prompt.fields.first().cloned().unwrap_or_default();
                self.start_project_search(query);
            }
            _ => {}
        }
    }

    /// Alt+R/Alt+W/Alt+C toggle search options while a search prompt is open.
    fn toggle_search_option(&mut self, combo: KeyCombo) -> bool {
        if !combo.mods.contains(KeyModifiers::ALT)
            || !matches!(
                &self.state.mode,
                InputMode::Prompt(prompt)
                    if matches!(
                        prompt.kind,
                        PromptKind::Find
                            | PromptKind::Replace
                            | PromptKind::FindInFiles
                            | PromptKind::ReplaceInFiles
                    )
            )
        {
            return false;
        }
        let mut options = self.state.search_options;
        match combo.code {
            KeyCode::Char('r') => options.regex = !options.regex,
            KeyCode::Char('w') => options.whole_word = !options.whole_word,
            KeyCode::Char('c') => options.case_sensitive = !options.case_sensitive,
            _ => return false,
        }
        let (kind, query) = {
            let InputMode::Prompt(prompt) = &self.state.mode else {
                return false;
            };
            (
                prompt.kind,
                prompt.fields.first().cloned().unwrap_or_default(),
            )
        };
        self.state.search_options = options;
        self.search_history.options = options;
        self.save_search_history();
        self.notify(options.summary());
        match kind {
            PromptKind::Find | PromptKind::Replace => self.preview_search(query),
            PromptKind::FindInFiles | PromptKind::ReplaceInFiles => {
                self.start_project_search(query)
            }
            _ => {}
        }
        true
    }

    /// Close the prompt without submitting. A running project scan is stopped.
    pub(crate) fn cancel_prompt(&mut self) {
        self.pending_large_open = None;
        if matches!(
            &self.state.mode,
            InputMode::Prompt(prompt) if prompt.kind == PromptKind::McpSampling
        ) {
            self.state.mode = InputMode::Normal;
            if let Some((server, id, _)) = self.sampling_request.take()
                && let Some(manager) = self.mcp.as_mut()
            {
                let _ = manager.respond_error(&server, id, "sampling denied by user");
            }
            return;
        }
        if let InputMode::Prompt(prompt) = &self.state.mode
            && prompt.kind == PromptKind::ExternalChange
        {
            // The recovery prompt handed over to this one; cancelling must move
            // on to the next recovered buffer instead of stranding the queue.
            let id = prompt.document;
            self.state.mode = InputMode::Normal;
            if let Some(id) = id
                && self.recoveries.contains(&id)
            {
                self.recoveries.retain(|recovered| *recovered != id);
                self.begin_recovery_prompt();
            }
            return;
        }
        if let InputMode::Prompt(prompt) = &self.state.mode
            && prompt.kind == PromptKind::Recovery
        {
            let id = prompt.document;
            self.state.mode = InputMode::Normal;
            if let Some(id) = id {
                let result = self.resolve_recovery(id, "Keep unsaved buffer");
                self.finish(result);
            }
            return;
        }
        if matches!(
            &self.state.mode,
            InputMode::Prompt(prompt)
                if matches!(
                    prompt.kind,
                    PromptKind::FindInFiles | PromptKind::ReplaceInFiles
                )
        ) {
            self.stop_project_search();
        }
        self.state.mode = InputMode::Normal;
    }

    pub(crate) fn submit_prompt(&mut self) -> Result<()> {
        let InputMode::Prompt(prompt) = std::mem::replace(&mut self.state.mode, InputMode::Normal)
        else {
            return Ok(());
        };
        if prompt.kind == PromptKind::LargeFile {
            return self.submit_large_file_prompt(prompt);
        }
        match prompt.kind.group() {
            PromptGroup::Query => self.submit_query_prompt(prompt),
            PromptGroup::File => self.submit_file_prompt(prompt),
            PromptGroup::Session => self.submit_session_prompt(prompt),
        }
    }

    /// Apply the two-column model picker: the provider row on the left and the
    /// highlighted model (or the typed filter, when nothing matches) on the
    /// right become the active provider and model.
    fn submit_ai_model_picker(&mut self, prompt: PromptState) -> Result<()> {
        let Some(provider) = prompt.selected_model_provider().cloned() else {
            return Ok(());
        };
        let typed = prompt
            .fields
            .first()
            .map(|value| value.trim())
            .unwrap_or("");
        let model = match prompt.selected_candidate() {
            Some(model) => model.to_string(),
            None if !typed.is_empty() => typed.to_string(),
            None => {
                self.notify("model cannot be empty");
                return Ok(());
            }
        };
        self.select_ai_model(&provider.name, &model);
        Ok(())
    }

    fn submit_workspace_choice(&mut self, candidate: Option<&str>) -> Result<()> {
        let index = candidate
            .and_then(|candidate| candidate.split_whitespace().next())
            .and_then(|index| index.parse::<usize>().ok())
            .map(|index| index.saturating_sub(1));
        match index {
            Some(index) => self.switch_workspace(index),
            None => Ok(()),
        }
    }

    fn submit_query_prompt(&mut self, prompt: PromptState) -> Result<()> {
        if matches!(
            prompt.kind,
            PromptKind::GitStatus | PromptKind::Conflicts | PromptKind::CommitMessage
        ) {
            return self.submit_git_prompt(prompt);
        }
        if prompt.kind.is_mcp() {
            self.submit_mcp_prompt(prompt);
            return Ok(());
        }
        let Some(prompt) = self.submit_ai_query_prompt(prompt)? else {
            return Ok(());
        };
        self.submit_regular_query(prompt)
    }

    fn submit_ai_query_prompt(&mut self, prompt: PromptState) -> Result<Option<PromptState>> {
        let Some(prompt) = self.submit_ai_context_prompt(prompt)? else {
            return Ok(None);
        };
        self.submit_ai_session_prompt(prompt)
    }

    fn submit_ai_context_prompt(&mut self, prompt: PromptState) -> Result<Option<PromptState>> {
        match prompt.kind {
            PromptKind::AiBackground => self.submit_ai_background(prompt),
            PromptKind::AiObjectiveAdd => self.submit_ai_objective_add(prompt),
            PromptKind::AiObjectives => self.submit_ai_objective(prompt),
            PromptKind::AiObjectiveLink => self.submit_ai_objective_link(prompt),
            PromptKind::AiContextFiles => self.submit_ai_context_file(prompt),
            PromptKind::AiAttachImage => self.submit_ai_attach_image(prompt),
            PromptKind::AiBranches => self.submit_ai_branch(prompt),
            _ => return Ok(Some(prompt)),
        }
        Ok(None)
    }

    fn submit_ai_session_prompt(&mut self, prompt: PromptState) -> Result<Option<PromptState>> {
        match prompt.kind {
            PromptKind::AiArchive => self.submit_ai_archive(prompt),
            PromptKind::AiNote => self.submit_ai_note(prompt),
            PromptKind::AiCodeSnippet => self.submit_ai_code_snippet(prompt),
            PromptKind::AiImport => self.submit_ai_import(prompt),
            PromptKind::AiExport => self.submit_ai_export(prompt),
            PromptKind::AiFind => self.submit_ai_find(prompt),
            PromptKind::AiFindSessions => self.submit_ai_find_sessions(prompt),
            PromptKind::AiLabel => self.submit_ai_label(prompt),
            PromptKind::AiRewind => self.submit_ai_rewind(prompt),
            PromptKind::AiApproval => self.submit_ai_forget_approval(prompt),
            PromptKind::AiProviderAdd => return self.submit_ai_provider_add(prompt).map(|()| None),
            PromptKind::AiModel => return self.submit_ai_model_picker(prompt).map(|()| None),
            PromptKind::AiKey => return self.submit_ai_key(prompt).map(|()| None),
            _ => return Ok(Some(prompt)),
        }
        Ok(None)
    }

    fn submit_regular_query(&mut self, prompt: PromptState) -> Result<()> {
        let history = matches!(
            prompt.kind,
            PromptKind::Find
                | PromptKind::FindInFiles
                | PromptKind::Replace
                | PromptKind::ReplaceInFiles
        )
        .then(|| (prompt.kind, prompt.fields[0].clone()));
        let result = match prompt.kind {
            PromptKind::CommandPalette => {
                let Some(name) = prompt.selected_candidate() else {
                    return Ok(());
                };
                self.submit_palette(name)
            }
            PromptKind::SelectWorkspace => {
                self.submit_workspace_choice(prompt.selected_candidate())
            }
            PromptKind::AiProvider => {
                if let Some(name) = prompt.selected_candidate() {
                    self.select_ai_provider(name);
                }
                Ok(())
            }
            PromptKind::McpSubscriptions => {
                if let Some(index) = prompt.filtered.get(prompt.selected).copied() {
                    self.unsubscribe_mcp_subscription(index);
                }
                Ok(())
            }
            PromptKind::Messages => Ok(()),
            PromptKind::Find => self.commit_search(prompt.fields[0].clone()),
            PromptKind::FindInFiles => self.submit_find_in_files(prompt),
            PromptKind::Replace => self.replace_all(&prompt.fields[0], &prompt.fields[1]),
            PromptKind::Symbols => {
                let selected = prompt.filtered.get(prompt.selected).copied();
                let Some(symbol) = selected
                    .and_then(|index| prompt.symbols.get(index))
                    .cloned()
                else {
                    return Ok(());
                };
                self.goto_symbol(symbol)
            }
            PromptKind::GoToLine
            | PromptKind::CopyFileTo
            | PromptKind::SkillInstall
            | PromptKind::SkillInvoke
            | PromptKind::SkillUninstall
            | PromptKind::SkillUpdate => self.submit_line_or_copy_query(prompt),
            _ => Ok(()),
        };
        if result.is_ok()
            && let Some((kind, query)) = history
        {
            self.remember_search(kind, &query);
        }
        result
    }

    fn submit_line_or_copy_query(&mut self, prompt: PromptState) -> Result<()> {
        match prompt.kind {
            PromptKind::GoToLine => {
                let line: usize = prompt.fields[0]
                    .trim()
                    .parse()
                    .map_err(|_| Error::InvalidPath(PathBuf::from(&prompt.fields[0])))?;
                self.goto_line(line.saturating_sub(1))
            }
            PromptKind::CopyFileTo => self.copy_file_to(&prompt.fields[0]),
            PromptKind::SkillInstall => self.install_skill(&prompt.fields[0]),
            PromptKind::SkillInvoke => self.invoke_skill(prompt.selected_candidate()),
            PromptKind::SkillUninstall => self.confirm_skill_uninstall(prompt.selected_candidate()),
            PromptKind::SkillUpdate => self.update_skill(prompt.selected_candidate()),
            _ => Ok(()),
        }
    }

    fn submit_find_in_files(&mut self, prompt: PromptState) -> Result<()> {
        let selected = prompt.filtered.get(prompt.selected).copied();
        let found = selected.and_then(|index| {
            self.state
                .project_search
                .as_ref()
                .and_then(|search| search.results.get(index))
                .cloned()
        });
        self.stop_project_search();
        match found {
            Some(found) => self.jump_to_project_match(found),
            None if prompt.fields[0].is_empty() => {
                self.notify("nothing to search");
                Ok(())
            }
            None => {
                self.notify(format!("no matches for {}", prompt.fields[0]));
                Ok(())
            }
        }
    }

    fn submit_palette(&mut self, name: &str) -> Result<()> {
        match Command::from_name(name) {
            Some(command) => self.dispatch(command),
            None if self.run_plugin_command(name) => Ok(()),
            None => {
                self.notify(format!("unknown command {name}"));
                Ok(())
            }
        }
    }

    fn palette_candidates(&self) -> Vec<String> {
        let mut candidates: Vec<String> = Command::palette()
            .iter()
            .map(|command| command.name().to_string())
            .collect();
        for name in self.plugin_command_names() {
            if !candidates.contains(&name) {
                candidates.push(name);
            }
        }
        candidates
    }

    fn submit_file_prompt(&mut self, prompt: PromptState) -> Result<()> {
        match prompt.kind {
            PromptKind::OpenPath
            | PromptKind::QuickOpen
            | PromptKind::SaveAs
            | PromptKind::NewFile
            | PromptKind::NewDir
            | PromptKind::WorkspaceRoot
            | PromptKind::WorkspaceTerminalDir
            | PromptKind::Rename => self.submit_path_prompt(prompt),
            _ => self.submit_dialog_prompt(prompt),
        }
    }

    fn submit_path_prompt(&mut self, prompt: PromptState) -> Result<()> {
        let root = self.state.explorer.root.clone();
        match prompt.kind {
            PromptKind::OpenPath => {
                let path = resolve(&root, &prompt.fields[0])?;
                self.open_document(path)
            }
            PromptKind::QuickOpen => {
                let Some(relative) = prompt.selected_candidate() else {
                    return Ok(());
                };
                self.open_document(root.join(relative))
            }
            PromptKind::SaveAs => self.submit_save_as(&root, &prompt.fields[0]),
            PromptKind::NewFile => {
                let path = resolve(&self.state.explorer.target_dir(), &prompt.fields[0])?;
                self.dispatch(Command::CreateFile(path))
            }
            PromptKind::NewDir => {
                let path = resolve(&self.state.explorer.target_dir(), &prompt.fields[0])?;
                self.dispatch(Command::CreateDir(path))
            }
            PromptKind::WorkspaceRoot => self.submit_workspace_root(&prompt.fields[0]),
            PromptKind::WorkspaceTerminalDir => {
                let path = resolve(&self.state.explorer.root, &prompt.fields[0])?;
                self.set_workspace_terminal_dir(path)
            }
            PromptKind::Rename => {
                let name = prompt.fields[0].clone();
                self.dispatch(Command::RenameTo(PathBuf::from(name)))
            }
            _ => Ok(()),
        }
    }

    fn submit_dialog_prompt(&mut self, prompt: PromptState) -> Result<()> {
        match prompt.kind {
            PromptKind::Overwrite => match prompt.target.clone() {
                Some(path) => self.dispatch(Command::SaveTo(path)),
                None => Ok(()),
            },
            PromptKind::ExternalChange => self.submit_external_change(&prompt),
            PromptKind::Delete => match prompt.target.clone() {
                Some(path) => self.dispatch(Command::DeleteTarget(path)),
                None => Ok(()),
            },
            PromptKind::SkillUninstallConfirm => match prompt.target.clone() {
                Some(path) => self.uninstall_skill(&path),
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }

    fn submit_git_prompt(&mut self, prompt: PromptState) -> Result<()> {
        match prompt.kind {
            PromptKind::CommitMessage => self.submit_commit(&prompt.fields[0]),
            PromptKind::GitStatus => {
                let selected = prompt.filtered.get(prompt.selected).copied();
                let Some(entry) = selected
                    .and_then(|index| self.git_status_entries.get(index))
                    .cloned()
                else {
                    return Ok(());
                };
                self.open_git_entry(entry)
            }
            PromptKind::Conflicts => {
                let selected = prompt.filtered.get(prompt.selected).copied();
                let Some(entry) = selected
                    .and_then(|index| self.git_status_entries.get(index))
                    .cloned()
                else {
                    return Ok(());
                };
                self.open_conflict_entry(entry)
            }
            _ => Ok(()),
        }
    }

    fn submit_workspace_root(&mut self, field: &str) -> Result<()> {
        let path = resolve(&self.state.explorer.root, field)?;
        self.set_workspace_root(path)
    }

    fn submit_save_as(&mut self, root: &Path, field: &str) -> Result<()> {
        let path = resolve(root, field)?;
        let current = self
            .state
            .active_document()
            .and_then(|document| document.path.clone());
        if path.exists() && current.as_deref() != Some(path.as_path()) {
            self.open_prompt(PromptKind::Overwrite);
            if let InputMode::Prompt(prompt) = &mut self.state.mode {
                prompt.target = Some(path);
            }
            Ok(())
        } else {
            self.dispatch(Command::SaveTo(path))
        }
    }

    fn submit_external_change(&mut self, prompt: &PromptState) -> Result<()> {
        let id = prompt.document;
        let result = match prompt.selected_candidate() {
            Some("Overwrite with the buffer") => match (id, prompt.target.clone()) {
                (Some(id), Some(path)) => self.force_save_document(id, path),
                _ => Ok(()),
            },
            Some("Reload from disk") => match id {
                Some(id) => self.reload_document(id),
                None => Ok(()),
            },
            _ => Ok(()),
        };
        result?;
        // A recovery prompt hands over to this one; resume with the next file.
        if let Some(id) = id {
            self.recoveries.retain(|recovered| *recovered != id);
        }
        self.begin_recovery_prompt();
        Ok(())
    }

    fn submit_session_prompt(&mut self, prompt: PromptState) -> Result<()> {
        match prompt.kind {
            PromptKind::Discard => {
                if let Some(id) = prompt.document {
                    self.force_close_document(id);
                }
                Ok(())
            }
            PromptKind::Theme => {
                let Some(name) = prompt.selected_candidate().map(str::to_string) else {
                    return Ok(());
                };
                self.apply_theme(&name);
                Ok(())
            }
            PromptKind::RenameWorkspace => self.rename_workspace(&prompt.fields[0]),
            PromptKind::TerminalRename => self.rename_terminal(&prompt.fields[0]),
            PromptKind::QuitConfirm => {
                if prompt.selected_candidate() == Some("Quit") {
                    self.state.should_quit = true;
                }
                Ok(())
            }
            PromptKind::QuitDirty => {
                match prompt.selected_candidate() {
                    Some("Save all and quit") => {
                        if self.save_all()? {
                            self.state.should_quit = true;
                        }
                    }
                    Some("Discard all and quit") => self.state.should_quit = true,
                    _ => {}
                }
                Ok(())
            }
            PromptKind::Recovery => {
                let choice = prompt
                    .selected_candidate()
                    .unwrap_or("Keep unsaved buffer")
                    .to_string();
                if let Some(id) = prompt.document {
                    self.resolve_recovery(id, &choice)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn submit_large_file_prompt(&mut self, prompt: PromptState) -> Result<()> {
        let open = prompt
            .selected_candidate()
            .is_some_and(|candidate| candidate.starts_with("Open read-only"));
        let path = self.pending_large_open.take();
        if open && let Some(path) = path {
            self.open_document_from_disk(path, true)?;
        }
        Ok(())
    }

    pub(crate) fn open_prompt(&mut self, kind: PromptKind) {
        let mut prompt = PromptState::new(kind);
        let filled = match kind.group() {
            PromptGroup::Query => self.fill_query_prompt(kind, &mut prompt),
            PromptGroup::File => self.fill_file_prompt(kind, &mut prompt),
            PromptGroup::Session => self.fill_session_prompt(kind, &mut prompt),
        };
        if !filled {
            return;
        }
        let project_query = matches!(kind, PromptKind::FindInFiles | PromptKind::ReplaceInFiles)
            .then(|| prompt.fields.first().cloned().unwrap_or_default());
        self.state.mode = InputMode::Prompt(prompt);
        if let Some(query) = project_query {
            self.start_project_search(query);
        }
    }

    fn fill_workspace_candidates(&self, prompt: &mut PromptState) {
        prompt.set_candidates(
            self.state
                .workspaces
                .workspaces
                .iter()
                .enumerate()
                .map(|(index, workspace)| {
                    format!(
                        "{}  {}{}",
                        index + 1,
                        workspace.name,
                        if index == self.state.workspaces.active {
                            " *"
                        } else {
                            ""
                        }
                    )
                })
                .collect(),
        );
    }

    /// Providers on the left, their models on the right. Without named
    /// providers the top-level `[ai]` settings become one `(default)` row, so
    /// `ai_set_model` still works on a legacy config.
    fn fill_model_picker(&mut self, prompt: &mut PromptState) -> bool {
        let mut providers: Vec<crate::input::ModelPickerProvider> = {
            let ai = &self.state.config.ai;
            ai.providers
                .iter()
                .map(|(name, provider)| {
                    let mut models = provider.models.clone();
                    let current = provider.model.trim();
                    if !current.is_empty() && !models.iter().any(|model| model == current) {
                        models.insert(0, current.to_string());
                    }
                    crate::input::ModelPickerProvider {
                        name: name.clone(),
                        model: current.to_string(),
                        models,
                    }
                })
                .collect()
        };
        if providers.is_empty() {
            let model = self.state.config.ai.model.trim().to_string();
            if model.is_empty() {
                self.notify("no [ai.providers.*] entries in config.toml");
                return false;
            }
            providers.push(crate::input::ModelPickerProvider {
                name: String::new(),
                model: model.clone(),
                models: vec![model],
            });
        }
        let active = providers
            .iter()
            .position(|provider| provider.name == self.state.config.ai.active_provider)
            .unwrap_or(0);
        prompt.set_model_providers(providers, active);
        true
    }

    fn fill_search_prompt(&self, kind: PromptKind, prompt: &mut PromptState) {
        prompt.history.entries = self.search_history.list(kind).to_vec();
        let query = if matches!(kind, PromptKind::FindInFiles | PromptKind::ReplaceInFiles) {
            self.state
                .project_search
                .as_ref()
                .map(|search| search.query.clone())
        } else {
            self.state
                .search
                .as_ref()
                .map(|search| search.query.clone())
        };
        if let Some(query) = query {
            prompt.set_input(query);
        }
    }

    fn fill_query_prompt(&mut self, kind: PromptKind, prompt: &mut PromptState) -> bool {
        if kind == PromptKind::GitStatus {
            return self.fill_git_status(prompt);
        }
        if kind == PromptKind::Conflicts {
            return self.fill_conflicts(prompt);
        }
        match kind {
            PromptKind::CommandPalette => {
                prompt.set_candidates(self.palette_candidates());
            }
            PromptKind::SelectWorkspace => self.fill_workspace_candidates(prompt),
            PromptKind::AiProvider
            | PromptKind::AiProviderAdd
            | PromptKind::AiModel
            | PromptKind::AiKey
            | PromptKind::SkillInvoke
            | PromptKind::SkillUninstall
            | PromptKind::SkillUpdate => return self.fill_ai_query_prompt(kind, prompt),
            PromptKind::McpSubscriptions => self.fill_subscription_candidates(prompt),
            PromptKind::Messages => return self.fill_messages_prompt(prompt),
            PromptKind::Find
            | PromptKind::Replace
            | PromptKind::FindInFiles
            | PromptKind::ReplaceInFiles => self.fill_search_prompt(kind, prompt),
            PromptKind::GoToLine => self.fill_goto_line(prompt),
            PromptKind::Symbols => return self.fill_symbols_prompt(prompt),
            _ => {}
        }
        true
    }

    fn fill_ai_query_prompt(&mut self, kind: PromptKind, prompt: &mut PromptState) -> bool {
        match kind {
            PromptKind::AiProvider => {
                self.fill_provider_candidates(prompt);
                true
            }
            PromptKind::AiProviderAdd => {
                self.fill_provider_add(prompt);
                true
            }
            PromptKind::AiModel => self.fill_model_picker(prompt),
            PromptKind::AiKey => {
                prompt.set_input(self.state.config.ai.api_key_env.clone());
                true
            }
            PromptKind::SkillInvoke | PromptKind::SkillUninstall => self.fill_skill_invoke(prompt),
            PromptKind::SkillUpdate => self.fill_skill_update(prompt),
            _ => true,
        }
    }

    fn fill_provider_add(&mut self, prompt: &mut PromptState) {
        prompt.fields = vec![
            String::new(),
            self.state.config.ai.base_url.clone(),
            self.state.config.ai.model.clone(),
            self.state.config.ai.api_key_env.clone(),
            String::new(),
        ];
        prompt.active = 0;
    }

    fn fill_messages_prompt(&mut self, prompt: &mut PromptState) -> bool {
        if self.state.warnings.is_empty() {
            self.notify("no messages");
            return false;
        }
        prompt.set_candidates(self.state.warnings.clone());
        true
    }

    fn fill_goto_line(&mut self, prompt: &mut PromptState) {
        if let (Some(pane), Some(document)) =
            (self.state.focused_pane(), self.state.active_document())
        {
            prompt.set_input((document.line_of_char(pane.cursor) + 1).to_string());
        }
    }

    fn fill_symbols_prompt(&mut self, prompt: &mut PromptState) -> bool {
        let Some(document) = self.state.active_document() else {
            self.notify("no active document");
            return false;
        };
        let language = crate::syntax::Language::from_path(document.path.as_deref());
        let symbols = crate::structure::symbols(document.rope(), language);
        if symbols.is_empty() {
            self.notify("no symbols in this document");
            return false;
        }
        prompt.set_candidates(
            symbols
                .iter()
                .map(|symbol| format!("{:>5}  {:<8} {}", symbol.line + 1, symbol.kind, symbol.name))
                .collect(),
        );
        prompt.symbols = symbols;
        true
    }

    fn fill_skill_invoke(&mut self, prompt: &mut PromptState) -> bool {
        let skills = crate::ai::skills::load(&self.state.explorer.root);
        if skills.is_empty() {
            self.notify("no workspace skills installed");
            return false;
        }
        prompt.set_candidates(skills.into_iter().map(|skill| skill.name).collect());
        true
    }

    fn fill_skill_update(&mut self, prompt: &mut PromptState) -> bool {
        let root = &self.state.explorer.root;
        let names: Vec<String> = crate::ai::skills::load(root)
            .into_iter()
            .filter(|skill| crate::ai::skills::source(root, &skill.name).is_some())
            .map(|skill| skill.name)
            .collect();
        if names.is_empty() {
            self.notify("no skills have a recorded install source");
            return false;
        }
        prompt.set_candidates(names);
        true
    }

    fn fill_git_status(&mut self, prompt: &mut PromptState) -> bool {
        let binary = self.state.config.git.binary.clone();
        let Some(repo) = crate::git::discover(&binary, &self.state.explorer.root) else {
            self.notify("not a git repository");
            return false;
        };
        match crate::git::status(&binary, &repo) {
            Ok(entries) if entries.is_empty() => {
                self.notify("working tree clean");
                false
            }
            Ok(entries) => {
                prompt.set_candidates(
                    entries
                        .iter()
                        .map(|entry| format!("{}  {}", entry.code, entry.relative))
                        .collect(),
                );
                self.git_status_entries = entries;
                true
            }
            Err(error) => {
                self.notify(error);
                false
            }
        }
    }

    fn fill_conflicts(&mut self, prompt: &mut PromptState) -> bool {
        let binary = self.state.config.git.binary.clone();
        let Some(repo) = crate::git::discover(&binary, &self.state.explorer.root) else {
            self.notify("not a git repository");
            return false;
        };
        match crate::git::status(&binary, &repo) {
            Ok(entries) => {
                let conflicts: Vec<_> = entries
                    .into_iter()
                    .filter(crate::git::StatusEntry::is_conflict)
                    .collect();
                if conflicts.is_empty() {
                    self.notify("no merge conflicts");
                    return false;
                }
                prompt.set_candidates(
                    conflicts
                        .iter()
                        .map(|entry| format!("{}  {}", entry.code, entry.relative))
                        .collect(),
                );
                self.git_status_entries = conflicts;
                true
            }
            Err(error) => {
                self.notify(error);
                false
            }
        }
    }

    fn fill_file_prompt(&mut self, kind: PromptKind, prompt: &mut PromptState) -> bool {
        match kind {
            PromptKind::QuickOpen => prompt.set_candidates(self.quick_open_candidates()),
            PromptKind::SaveAs => {
                if let Some(document) = self.state.active_document() {
                    if let Some(path) = &document.path {
                        prompt.set_input(path.to_string_lossy().into_owned());
                    } else {
                        let name = document.display_name();
                        let name = if name == "[No Name]" {
                            "untitled.txt".to_string()
                        } else {
                            name
                        };
                        prompt.set_input(
                            self.state
                                .explorer
                                .target_dir()
                                .join(name)
                                .to_string_lossy()
                                .into_owned(),
                        );
                    }
                }
            }
            PromptKind::NewFile | PromptKind::NewDir => prompt.set_input(""),
            PromptKind::WorkspaceRoot => {
                prompt.set_input(self.state.explorer.root.to_string_lossy().into_owned())
            }
            PromptKind::WorkspaceTerminalDir => prompt.set_input(
                self.state
                    .workspaces
                    .active()
                    .terminal_dir
                    .to_string_lossy()
                    .into_owned(),
            ),
            PromptKind::Rename => {
                if let Some(row) = self.state.explorer.selected_row() {
                    prompt.set_input(row.name.clone());
                }
            }
            PromptKind::Delete => {
                prompt.target = self
                    .state
                    .explorer
                    .selected_row()
                    .map(|row| row.path.clone());
            }
            _ => {}
        }
        true
    }

    fn fill_session_prompt(&mut self, kind: PromptKind, prompt: &mut PromptState) -> bool {
        match kind {
            PromptKind::Theme => {
                prompt.set_candidates(crate::theme::Theme::names(&self.state.themes_dir));
                prompt.select_candidate(&self.state.config.appearance.theme);
            }
            PromptKind::RenameWorkspace => {
                prompt.set_input(self.state.workspaces.active().name.clone());
            }
            PromptKind::TerminalRename => {
                let Some(shell) = self.state.terminals.active() else {
                    self.notify("no terminal open");
                    return false;
                };
                prompt.set_input(shell.title().to_string());
            }
            _ => {}
        }
        true
    }

    pub(crate) fn quick_open_candidates(&mut self) -> Vec<String> {
        // Without a watcher the list cannot be updated, so keep rescanning.
        if self.watchers.is_empty() {
            let (files, truncated) = self.scan_quick_open();
            self.report_quick_open_truncation(truncated);
            return files;
        }
        if self.quick_open_files.is_none() {
            let (files, truncated) = self.scan_quick_open();
            self.report_quick_open_truncation(truncated);
            self.quick_open_files = Some(QuickOpenIndex { files, truncated });
        }
        self.quick_open_files
            .as_ref()
            .map(|index| index.files.clone())
            .unwrap_or_default()
    }

    fn report_quick_open_truncation(&mut self, truncated: bool) {
        if truncated {
            self.notify(format!(
                "quick open stops at {QUICK_OPEN_LIMIT} files; narrow the workspace"
            ));
        }
    }

    fn scan_quick_open(&self) -> (Vec<String>, bool) {
        self.scan_quick_open_limit(QUICK_OPEN_LIMIT)
    }

    pub(crate) fn scan_quick_open_limit(&self, limit: usize) -> (Vec<String>, bool) {
        let root = self.state.explorer.root.clone();
        let mut out = Vec::new();
        let show_all = self.state.explorer.show_hidden;
        let walker = ignore::WalkBuilder::new(&root)
            .hidden(!show_all)
            .git_ignore(!show_all)
            .git_global(!show_all)
            .git_exclude(!show_all)
            .ignore(!show_all)
            .build();
        let mut truncated = false;
        for entry in walker.flatten() {
            let path = entry.path();
            if crate::explorer::is_delete_backup(path) || !path.is_file() {
                continue;
            }
            if let Ok(relative) = path.strip_prefix(&root) {
                out.push(relative.to_string_lossy().into_owned());
            }
            if out.len() >= limit {
                truncated = true;
                break;
            }
        }
        out.sort();
        (out, truncated)
    }
}

fn resolve(base: &Path, text: &str) -> Result<PathBuf> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::InvalidPath(PathBuf::new()));
    }
    let path = PathBuf::from(text);
    Ok(if path.is_absolute() {
        path
    } else {
        base.join(path)
    })
}
