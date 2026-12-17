//! Command dispatch. Every state mutation enters here.

use crate::command::Command;
use crate::error::{Error, Result};
use crate::input::PromptKind;
use crate::workspace::SplitAxis;

use super::App;

impl App {
    /// Route a command to its category. Each category takes ownership and hands
    /// the command back when it does not recognize it, so payloads never clone.
    pub fn dispatch(&mut self, command: Command) -> Result<()> {
        if command.edits_document() && self.refuse_read_only() {
            return Ok(());
        }
        let Some(command) = self.dispatch_document(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_prompt(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_navigation(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_code(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_conflicts(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_git(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_text(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_file_ops(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_explorer(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_layout(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_terminal(command)? else {
            return Ok(());
        };
        let Some(command) = self.dispatch_workspace(command)? else {
            return Ok(());
        };
        Err(Error::UnhandledCommand(command.name()))
    }

    fn dispatch_document(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::Quit => self.request_quit()?,
            Command::Save => self.save()?,
            Command::NewScratch => self.new_scratch()?,
            Command::CloseDocument => self.close_document()?,
            Command::ToggleExplorer => self.toggle_explorer(),
            Command::Help => self.open_help(),
            Command::Mcp => self.open_mcp(),
            Command::McpAdd => self.open_mcp_add(),
            Command::McpResources => self.open_mcp_resources(),
            Command::McpResourceTemplates => self.open_mcp_resource_templates(),
            Command::McpPrompts => self.open_mcp_prompts(),
            Command::AiChat
            | Command::AiPanel
            | Command::AiClear
            | Command::AiNewContext
            | Command::AiCopy
            | Command::AiCopyResponse
            | Command::AiWider
            | Command::AiNarrower
            | Command::AiFullscreen
            | Command::AiScrollLeft
            | Command::AiScrollRight
            | Command::AiAttachFile
            | Command::AiAttachSelection
            | Command::AiAttachImage
            | Command::AiClearContext
            | Command::AiUndoEdit
            | Command::AiCodeRollback
            | Command::AiCodeHistory
            | Command::AiCodeRerun
            | Command::AiBackground
            | Command::AiObjectiveAdd
            | Command::AiObjectives
            | Command::AiQueueObjectives
            | Command::AiParallelObjectives
            | Command::AiObjectiveLink
            | Command::AiIndexProject
            | Command::AiContextFiles
            | Command::AiBranches
            | Command::AiRestoreSession
            | Command::AiImportSession
            | Command::AiExportSession
            | Command::AiNote
            | Command::AiCodeSnippet
            | Command::AiRoles
            | Command::AiSessionInfo
            | Command::AiFind
            | Command::AiFindSessions
            | Command::AiLabel
            | Command::AiCheckpoint
            | Command::AiRewind
            | Command::AiForgetApprovals
            | Command::AiCompactSession
            | Command::AiCompactHistory
            | Command::AiPlan
            | Command::AiCodeOnly
            | Command::AiApprovals
            | Command::AiForgetApproval
            | Command::AiExport
            | Command::AiCleanup
            | Command::AiRules
            | Command::AiTrace
            | Command::AiAddProvider
            | Command::AiSetModel
            | Command::AiSetKey
            | Command::SkillInstall
            | Command::SkillInvoke
            | Command::SkillUninstall
            | Command::SkillUpdate
            | Command::SkillList => {
                self.dispatch_ai(command);
                return Ok(None);
            }
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_ai(&mut self, command: Command) {
        if self.dispatch_ai_panel(command.clone()) {
            return;
        }
        self.dispatch_ai_workflow(command);
    }

    fn dispatch_ai_panel(&mut self, command: Command) -> bool {
        match command {
            Command::AiChat => self.open_ai(),
            Command::AiPanel => self.toggle_ai_panel(),
            Command::AiClear => self.clear_ai(),
            Command::AiNewContext => self.new_ai_context(),
            Command::AiCopy => self.copy_ai_transcript(),
            Command::AiCopyResponse => self.copy_ai_response(),
            Command::AiWider => self.resize_ai(5),
            Command::AiNarrower => self.resize_ai(-5),
            Command::AiFullscreen => self.toggle_ai_fullscreen(),
            Command::AiScrollLeft => self.scroll_ai_horizontal(-4),
            Command::AiScrollRight => self.scroll_ai_horizontal(4),
            _ => return false,
        }
        true
    }

    fn dispatch_ai_workflow(&mut self, command: Command) {
        if self.dispatch_ai_context(&command)
            || self.dispatch_ai_objectives(&command)
            || self.dispatch_ai_session(&command)
            || self.dispatch_ai_storage(&command)
        {
            return;
        }
        self.dispatch_ai_settings(&command);
    }

    fn dispatch_ai_context(&mut self, command: &Command) -> bool {
        match command {
            Command::AiAttachFile => self.attach_ai_file(),
            Command::AiAttachSelection => self.attach_ai_selection(),
            Command::AiAttachImage => self.attach_ai_image(),
            Command::AiClearContext => self.clear_ai_context(),
            Command::AiUndoEdit => self.undo_ai_edit(),
            Command::AiCodeRollback => self.rollback_code_writes(),
            Command::AiCodeHistory => self.print_code_history(),
            Command::AiCodeRerun => self.rerun_last_code(),
            Command::AiIndexProject => self.index_ai_context(),
            Command::AiContextFiles => self.open_ai_context_files(),
            Command::SkillInstall => self.open_skill_install(),
            Command::SkillInvoke => self.open_skill_invoke(),
            Command::SkillUninstall => self.open_skill_uninstall(),
            Command::SkillUpdate => self.open_skill_update(),
            Command::SkillList => self.open_skill_list(),
            _ => return false,
        }
        true
    }

    fn dispatch_ai_objectives(&mut self, command: &Command) -> bool {
        match command {
            Command::AiBackground => self.open_ai_background(),
            Command::AiObjectiveAdd => self.open_ai_objective_add(),
            Command::AiObjectives => self.open_ai_objectives(),
            Command::AiQueueObjectives => self.start_objective_queue(),
            Command::AiParallelObjectives => self.run_parallel_objectives(),
            Command::AiObjectiveLink => self.open_ai_objective_link(),
            Command::AiPlan => self.toggle_ai_plan(),
            _ => return false,
        }
        true
    }

    fn dispatch_ai_session(&mut self, command: &Command) -> bool {
        match command {
            Command::AiBranches => self.open_ai_branches(),
            Command::AiRestoreSession => self.open_ai_archives(),
            Command::AiImportSession => self.open_ai_import(),
            Command::AiExportSession => self.open_ai_export(),
            Command::AiNote => self.open_ai_note(),
            Command::AiCodeSnippet => self.open_ai_code_snippet(),
            Command::AiSessionInfo => self.open_ai_session_info(),
            Command::AiFind => self.open_ai_find(),
            Command::AiFindSessions => self.open_ai_find_sessions(),
            Command::AiLabel => self.open_ai_label(),
            Command::AiCheckpoint => self.set_ai_checkpoint(),
            Command::AiRewind => self.open_ai_rewind(),
            _ => return false,
        }
        true
    }

    fn dispatch_ai_storage(&mut self, command: &Command) -> bool {
        match command {
            Command::AiCompactSession => self.rotate_ai_session(),
            Command::AiCompactHistory => self.compact_ai_history(),
            Command::AiExport => self.export_ai_session(),
            Command::AiCleanup => self.cleanup_ai_storage(),
            Command::AiRules => self.open_ai_rules(),
            _ => return false,
        }
        true
    }

    fn dispatch_ai_settings(&mut self, command: &Command) {
        match command {
            Command::AiRoles => self.open_ai_roles(),
            Command::AiForgetApprovals => self.forget_ai_approvals(),
            Command::AiApprovals => self.list_ai_approvals(),
            Command::AiForgetApproval => self.open_ai_forget_approval(),
            Command::AiAddProvider => self.open_ai_provider_add(),
            Command::AiSetModel => self.open_ai_model_prompt(),
            Command::AiSetKey => self.open_ai_key_prompt(),
            Command::AiCodeOnly => self.toggle_ai_code_only(),
            Command::AiTrace => self.open_ai_trace(),
            _ => {}
        }
    }

    fn dispatch_prompt(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::SavePrompt => self.open_prompt(PromptKind::SaveAs),
            Command::OpenPrompt => self.open_prompt(PromptKind::OpenPath),
            Command::QuickOpen => self.open_prompt(PromptKind::QuickOpen),
            Command::NewPrompt => self.open_prompt(PromptKind::NewFile),
            Command::Palette => self.open_prompt(PromptKind::CommandPalette),
            Command::Messages => self.open_prompt(PromptKind::Messages),
            Command::GoToLinePrompt => self.open_prompt(PromptKind::GoToLine),
            Command::FindPrompt => self.open_prompt(PromptKind::Find),
            Command::FindInFiles => self.open_prompt(PromptKind::FindInFiles),
            Command::ReplacePrompt => self.open_prompt(PromptKind::Replace),
            Command::ReplaceInFiles => self.open_prompt(PromptKind::ReplaceInFiles),
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_navigation(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::NextDocument => self.cycle_document(1)?,
            Command::PrevDocument => self.cycle_document(-1)?,
            Command::NextMatch => self.next_match()?,
            Command::Undo => self.undo()?,
            Command::Redo => self.redo()?,
            Command::SelectAll => self.select_all()?,
            Command::Copy => self.copy_selection(false)?,
            Command::Cut => self.copy_selection(true)?,
            Command::Paste => {
                let text = self.state.clipboard.clone();
                if !text.is_empty() {
                    self.insert_text(&text)?;
                }
            }
            Command::DuplicateLine => self.duplicate_line()?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_code(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::AddCursorBelow => self.add_cursor(1)?,
            Command::AddCursorAbove => self.add_cursor(-1)?,
            Command::ClearCursors => self.clear_cursors(),
            Command::ToggleWordWrap => self.toggle_word_wrap(),
            Command::LineEndingsLf => {
                self.convert_line_endings(crate::editor::document::Eol::Lf)?
            }
            Command::LineEndingsCrlf => {
                self.convert_line_endings(crate::editor::document::Eol::Crlf)?
            }
            Command::GoToSymbol => {
                if self.refuse_read_only() {
                    return Ok(None);
                }
                self.open_prompt(PromptKind::Symbols)
            }
            Command::LspCompletion => self.lsp_completion()?,
            Command::LspHover => self.lsp_hover()?,
            Command::LspDefinition => self.lsp_definition()?,
            Command::LspInstall => self.lsp_install()?,
            Command::LspUninstall => self.lsp_uninstall()?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_git(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::GitStatus => self.git_status()?,
            Command::GitDiff => self.git_diff()?,
            Command::GitLog => self.git_log()?,
            Command::GitPull => self.git_pull()?,
            Command::GitPush => self.git_push()?,
            Command::GitConflicts => self.git_conflicts()?,
            Command::GitStage => self.git_stage()?,
            Command::GitUnstage => self.git_unstage()?,
            Command::GitStageHunk => self.git_hunk_picker(true)?,
            Command::GitUnstageHunk => self.git_hunk_picker(false)?,
            Command::GitCommit => self.git_commit_prompt()?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_conflicts(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::ResolveConflictOurs => self.resolve_conflict(crate::conflict::Choice::Ours)?,
            Command::ResolveConflictTheirs => {
                self.resolve_conflict(crate::conflict::Choice::Theirs)?
            }
            Command::ResolveConflictBoth => self.resolve_conflict(crate::conflict::Choice::Both)?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_text(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::InsertText(text) => self.insert_text(&text)?,
            Command::InsertTab => self.insert_tab()?,
            Command::InsertNewline => self.insert_newline()?,
            Command::Backspace => self.delete_backward()?,
            Command::DeleteForward => self.delete_forward()?,
            Command::MoveCursor(movement) => self.move_cursor(movement, false)?,
            Command::ExtendSelection(movement) => self.move_cursor(movement, true)?,
            Command::MoveLinesUp => self.move_lines(-1)?,
            Command::MoveLinesDown => self.move_lines(1)?,
            Command::DeleteLine => self.delete_line()?,
            Command::ToggleComment => self.toggle_comment()?,
            Command::ToggleFold => self.toggle_fold()?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_file_ops(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::DuplicateFile => self.duplicate_file()?,
            Command::CopyFileTo => self.open_copy_file_to(),
            Command::CopyPath => self.copy_path()?,
            Command::RevealInTerminal => self.reveal_in_terminal()?,
            Command::UndoDelete => self.undo_delete()?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_explorer(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::ExplorerUp => self.state.explorer.move_selection(-1),
            Command::ExplorerDown => self.state.explorer.move_selection(1),
            Command::ExplorerSelect => self.explorer_open()?,
            Command::ExplorerExpand => self.state.explorer.expand_selected(),
            Command::ExplorerCollapse => self.state.explorer.collapse_selected(),
            Command::ExplorerNewDir => self.open_prompt(PromptKind::NewDir),
            Command::ExplorerRename => self.open_prompt(PromptKind::Rename),
            Command::ExplorerDelete => self.open_prompt(PromptKind::Delete),
            Command::ExplorerRefresh => self.state.explorer.refresh(),
            Command::ExplorerToggleHidden => {
                self.state.explorer.toggle_hidden();
                self.quick_open_files = None;
            }
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_layout(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::SplitLeftRight => self.split_pane(SplitAxis::LeftRight)?,
            Command::SplitTopBottom => self.split_pane(SplitAxis::TopBottom)?,
            Command::ClosePane => self.close_pane()?,
            Command::ToggleFullscreen => self.toggle_fullscreen(),
            Command::ToggleTabbed => self.toggle_tabbed(),
            Command::NextPaneTab => self.cycle_container_tab(1),
            Command::PrevPaneTab => self.cycle_container_tab(-1),
            Command::FocusPane(direction) => self.focus_direction(direction)?,
            Command::EnterPanel => self.enter_panel(),
            Command::LeavePanel => self.leave_panel(),
            Command::MovePane(direction) => self.move_pane(direction)?,
            Command::ToggleMoveMode => self.toggle_move_mode(),
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_terminal(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::ToggleTerminal => self.toggle_shell(),
            Command::TerminalNew => self.open_terminal(),
            Command::TerminalClose => self.close_terminal(),
            Command::NextTerminal => self.cycle_terminal(1),
            Command::PrevTerminal => self.cycle_terminal(-1),
            Command::TerminalRename => self.rename_terminal_prompt(),
            Command::SelectTheme => self.open_prompt(PromptKind::Theme),
            Command::SelectAiProvider => self.open_prompt(PromptKind::AiProvider),
            Command::McpUnsubscribe => self.open_prompt(PromptKind::McpSubscriptions),
            Command::AiSemanticIndex => self.ai_semantic_index()?,
            Command::AiSemanticStatus => self.ai_semantic_status(),
            Command::SelectWorkspace => self.open_prompt(PromptKind::SelectWorkspace),
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn dispatch_workspace(&mut self, command: Command) -> Result<Option<Command>> {
        match command {
            Command::NewWorkspace => self.new_workspace()?,
            Command::SetWorkspaceRoot => self.open_prompt(PromptKind::WorkspaceRoot),
            Command::SetWorkspaceTerminalDir => self.open_prompt(PromptKind::WorkspaceTerminalDir),
            Command::RenameWorkspace => self.open_prompt(PromptKind::RenameWorkspace),
            Command::CloseWorkspace => self.close_workspace()?,
            Command::SwitchWorkspace(index) => self.switch_workspace(index)?,
            Command::NextWorkspace => self.cycle_workspace(1)?,
            Command::PrevWorkspace => self.cycle_workspace(-1)?,
            Command::SaveTo(path) => self.save_to(path)?,
            Command::CreateFile(path) => {
                let created = self.state.explorer.create(&path, false)?;
                self.open_document(created)?;
            }
            Command::CreateDir(path) => {
                self.state.explorer.create(&path, true)?;
            }
            Command::RenameTo(name) => self.rename_selected_to(&name)?,
            Command::DeleteTarget(path) => self.delete_target(&path)?,
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    fn rename_selected_to(&mut self, name: &std::path::Path) -> Result<()> {
        let before = self
            .state
            .explorer
            .selected_row()
            .map(|row| row.path.clone());
        let display = name.to_string_lossy();
        let path = self.state.explorer.rename(&display)?;
        if let Some(before) = before {
            self.retarget_documents(&before, &path);
            self.retarget_workspaces(&before, &path);
        }
        self.notify(format!("renamed to {}", path.display()));
        Ok(())
    }

    /// Tab cycling follows the focus: shell tabs in the panel, document tabs in
    /// a tabbed container.
    fn cycle_container_tab(&mut self, delta: isize) {
        if matches!(self.state.focus, crate::state::Focus::Shell) {
            self.cycle_terminal(delta);
        } else {
            self.cycle_pane_tab(delta);
        }
    }
}
