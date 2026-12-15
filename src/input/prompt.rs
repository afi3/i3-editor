//! The prompt behind every dialog.

use std::path::PathBuf;

use nucleo::pattern::{CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher};

use crate::state::DocumentId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    CommandPalette,
    Messages,
    OpenPath,
    QuickOpen,
    Find,
    FindInFiles,
    Replace,
    ReplaceInFiles,
    SaveAs,
    Overwrite,
    ExternalChange,
    LargeFile,
    NewFile,
    NewDir,
    Rename,
    CopyFileTo,
    Delete,
    Discard,
    QuitDirty,
    QuitConfirm,
    GoToLine,
    Symbols,
    WorkspaceRoot,
    WorkspaceTerminalDir,
    RenameWorkspace,
    TerminalRename,
    Recovery,
    GitStatus,
    Conflicts,
    CommitMessage,
    Theme,
    SelectWorkspace,
    AiProvider,
    McpSubscriptions,
    Mcp,
    McpTrust,
    McpTools,
    McpArgs,
    McpConfirm,
    McpAdd,
    McpAddPath,
    McpResources,
    McpResourceTemplates,
    McpResourceList,
    McpPrompts,
    McpPromptList,
    McpPromptArgs,
    McpSampling,
    AiBackground,
    AiObjectiveAdd,
    AiObjectives,
    AiObjectiveLink,
    AiContextFiles,
    AiAttachImage,
    AiBranches,
    AiArchive,
    AiImport,
    AiExport,
    AiFind,
    AiFindSessions,
    AiNote,
    AiCodeSnippet,
    AiLabel,
    AiRewind,
    AiApproval,
    AiProviderAdd,
    AiModel,
    AiKey,
    SkillInstall,
    SkillInvoke,
    SkillUninstall,
    SkillUninstallConfirm,
    SkillUpdate,
}

/// Grouping used by the prompt setup and submit code, so neither needs one
/// giant match over every kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptGroup {
    Query,
    File,
    Session,
}

impl PromptKind {
    pub fn group(self) -> PromptGroup {
        if self.is_query() {
            PromptGroup::Query
        } else if self.is_file() {
            PromptGroup::File
        } else {
            PromptGroup::Session
        }
    }

    pub fn is_mcp(self) -> bool {
        matches!(
            self,
            PromptKind::Mcp
                | PromptKind::McpTrust
                | PromptKind::McpTools
                | PromptKind::McpArgs
                | PromptKind::McpConfirm
                | PromptKind::McpAdd
                | PromptKind::McpAddPath
                | PromptKind::McpResources
                | PromptKind::McpResourceTemplates
                | PromptKind::McpResourceList
                | PromptKind::McpPrompts
                | PromptKind::McpPromptList
                | PromptKind::McpPromptArgs
                | PromptKind::McpSampling
        )
    }

    fn is_query(self) -> bool {
        if self.is_mcp() {
            return true;
        }
        matches!(
            self,
            PromptKind::CommandPalette
                | PromptKind::Messages
                | PromptKind::Find
                | PromptKind::FindInFiles
                | PromptKind::Replace
                | PromptKind::ReplaceInFiles
                | PromptKind::GoToLine
                | PromptKind::Symbols
                | PromptKind::GitStatus
                | PromptKind::Conflicts
                | PromptKind::CommitMessage
                | PromptKind::SelectWorkspace
                | PromptKind::AiProvider
                | PromptKind::McpSubscriptions
                | PromptKind::AiBackground
                | PromptKind::AiObjectiveAdd
                | PromptKind::AiObjectives
                | PromptKind::AiObjectiveLink
                | PromptKind::CopyFileTo
                | PromptKind::AiContextFiles
                | PromptKind::AiAttachImage
                | PromptKind::AiBranches
                | PromptKind::AiArchive
                | PromptKind::AiImport
                | PromptKind::AiExport
                | PromptKind::AiFind
                | PromptKind::AiFindSessions
                | PromptKind::AiNote
                | PromptKind::AiCodeSnippet
                | PromptKind::AiLabel
                | PromptKind::AiRewind
                | PromptKind::AiApproval
                | PromptKind::AiProviderAdd
                | PromptKind::AiModel
                | PromptKind::AiKey
                | PromptKind::SkillInstall
                | PromptKind::SkillInvoke
                | PromptKind::SkillUninstall
                | PromptKind::SkillUpdate
        )
    }

    fn is_file(self) -> bool {
        matches!(
            self,
            PromptKind::OpenPath
                | PromptKind::QuickOpen
                | PromptKind::SaveAs
                | PromptKind::Overwrite
                | PromptKind::ExternalChange
                | PromptKind::NewFile
                | PromptKind::NewDir
                | PromptKind::Rename
                | PromptKind::SkillUninstallConfirm
                | PromptKind::Delete
                | PromptKind::WorkspaceRoot
                | PromptKind::WorkspaceTerminalDir
        )
    }

    pub fn title(self) -> &'static str {
        match self.group() {
            PromptGroup::Query => self.query_title(),
            PromptGroup::File => self.file_title(),
            PromptGroup::Session => self.session_title(),
        }
    }

    fn query_title(self) -> &'static str {
        self.core_query_title()
            .or_else(|| self.workspace_query_title())
            .or_else(|| self.mcp_query_title())
            .or_else(|| self.mcp_resource_query_title())
            .or_else(|| self.ai_query_title())
            .unwrap_or("")
    }

    fn core_query_title(self) -> Option<&'static str> {
        Some(match self {
            PromptKind::CommandPalette => "Command Palette",
            PromptKind::Messages => "Messages",
            PromptKind::Find => "Find",
            PromptKind::FindInFiles => "Find in Files",
            PromptKind::Replace => "Replace",
            PromptKind::ReplaceInFiles => "Replace in Files",
            PromptKind::GoToLine => "Go to Line",
            PromptKind::Symbols => "Go to Symbol",
            PromptKind::GitStatus => "Git Status",
            PromptKind::Conflicts => "Merge Conflicts",
            PromptKind::CommitMessage => "Commit Message",
            _ => return None,
        })
    }

    fn workspace_query_title(self) -> Option<&'static str> {
        match self {
            PromptKind::SelectWorkspace => Some("Workspace"),
            PromptKind::AiProvider => Some("AI provider"),
            PromptKind::McpSubscriptions => Some("MCP subscriptions"),
            _ => None,
        }
    }

    fn mcp_resource_query_title(self) -> Option<&'static str> {
        Some(match self {
            PromptKind::McpResources => "MCP Resource Servers",
            PromptKind::McpResourceTemplates => "MCP Resource Template Servers",
            PromptKind::McpResourceList => "MCP Resources",
            PromptKind::McpPrompts => "MCP Prompt Servers",
            PromptKind::McpPromptList => "MCP Prompts",
            PromptKind::McpPromptArgs => "MCP Prompt Arguments",
            _ => return None,
        })
    }

    fn ai_query_title(self) -> Option<&'static str> {
        self.ai_query_title_context()
            .or_else(|| self.ai_query_title_session())
    }

    fn ai_query_title_context(self) -> Option<&'static str> {
        if let Some(title) = self.ai_skill_title() {
            return Some(title);
        }
        Some(match self {
            PromptKind::AiProviderAdd => "Add AI Provider",
            PromptKind::AiModel => "AI Model",
            PromptKind::AiKey => "AI API Key Environment",
            PromptKind::AiBackground => "Background Agent Task",
            PromptKind::AiObjectiveAdd => "Add Agent Objective",
            PromptKind::AiObjectives => "Agent Objectives",
            PromptKind::AiObjectiveLink => "Link Objective Dependencies",
            PromptKind::AiContextFiles => "Indexed Context Files",
            PromptKind::AiAttachImage => "Attach Image",
            PromptKind::AiBranches => "Conversation Branches",
            _ => return None,
        })
    }

    fn ai_skill_title(self) -> Option<&'static str> {
        Some(match self {
            PromptKind::SkillInstall => "Install Skill",
            PromptKind::SkillInvoke => "Invoke Skill",
            PromptKind::SkillUninstall => "Uninstall Skill",
            PromptKind::SkillUpdate => "Update Skill",
            _ => return None,
        })
    }

    fn ai_query_title_session(self) -> Option<&'static str> {
        Some(match self {
            PromptKind::AiArchive => "Archived Sessions",
            PromptKind::AiImport => "Import AI Session",
            PromptKind::AiExport => "Export AI Session",
            PromptKind::AiFind => "Search AI Conversation",
            PromptKind::AiFindSessions => "Search Saved Sessions",
            PromptKind::AiNote => "Workspace Memory Note",
            PromptKind::AiCodeSnippet => "Save Code Snippet",
            PromptKind::AiLabel => "Conversation Label",
            PromptKind::AiRewind => "Checkpoint Report",
            PromptKind::AiApproval => "Remembered Approvals",
            _ => return None,
        })
    }

    fn mcp_query_title(self) -> Option<&'static str> {
        Some(match self {
            PromptKind::Mcp => "MCP Servers",
            PromptKind::McpTrust => "Trust MCP Server",
            PromptKind::McpTools => "MCP Tools",
            PromptKind::McpArgs => "MCP Tool Arguments",
            PromptKind::McpConfirm => "Call MCP Tool",
            PromptKind::McpAdd => "Add MCP Server",
            PromptKind::McpAddPath => "MCP Server Directory",
            PromptKind::McpSampling => "MCP Sampling Request",
            _ => return None,
        })
    }

    fn file_title(self) -> &'static str {
        match self {
            PromptKind::OpenPath => "Open File",
            PromptKind::QuickOpen => "Quick Open",
            PromptKind::SaveAs => "Save As",
            PromptKind::Overwrite => "Overwrite file",
            PromptKind::ExternalChange => "File changed on disk",
            PromptKind::NewFile => "New File",
            PromptKind::NewDir => "New Directory",
            PromptKind::Rename => "Rename",
            PromptKind::CopyFileTo => "Copy File To Folder",
            PromptKind::Delete => "Delete? [y/n]",
            PromptKind::SkillUninstallConfirm => "Uninstall skill? [y/n]",
            PromptKind::WorkspaceRoot => "Workspace Root",
            PromptKind::WorkspaceTerminalDir => "Terminal Directory",
            _ => "",
        }
    }

    fn session_title(self) -> &'static str {
        match self {
            PromptKind::Discard => "Unsaved changes: Enter discards, Esc cancels",
            PromptKind::QuitDirty => "Unsaved changes",
            PromptKind::QuitConfirm => "Quit i3-editor?",
            PromptKind::Theme => "Theme",
            PromptKind::RenameWorkspace => "Rename Workspace",
            PromptKind::TerminalRename => "Rename Terminal",
            PromptKind::Recovery => "Recover unsaved changes",
            PromptKind::LargeFile => "Large file: open read-only?",
            _ => "",
        }
    }

    /// Number of text fields. Replace has two: pattern and replacement.
    pub fn fields(self) -> usize {
        match self {
            PromptKind::Replace | PromptKind::ReplaceInFiles => 2,
            PromptKind::Delete
            | PromptKind::SkillUninstallConfirm
            | PromptKind::Messages
            | PromptKind::Discard
            | PromptKind::QuitDirty
            | PromptKind::QuitConfirm
            | PromptKind::Overwrite
            | PromptKind::ExternalChange
            | PromptKind::Recovery
            | PromptKind::LargeFile
            | PromptKind::McpTrust
            | PromptKind::McpConfirm => 0,
            _ => 1,
        }
    }

    pub fn lists_candidates(self) -> bool {
        if self.is_mcp() {
            return true;
        }
        matches!(
            self,
            PromptKind::CommandPalette
                | PromptKind::Messages
                | PromptKind::QuickOpen
                | PromptKind::FindInFiles
                | PromptKind::ReplaceInFiles
                | PromptKind::Theme
                | PromptKind::Symbols
                | PromptKind::GitStatus
                | PromptKind::Conflicts
                | PromptKind::Recovery
                | PromptKind::QuitDirty
                | PromptKind::QuitConfirm
                | PromptKind::ExternalChange
                | PromptKind::LargeFile
                | PromptKind::SelectWorkspace
                | PromptKind::AiProvider
                | PromptKind::AiModel
                | PromptKind::SkillInvoke
                | PromptKind::SkillUninstall
                | PromptKind::SkillUpdate
                | PromptKind::McpSubscriptions
                | PromptKind::McpTrust
                | PromptKind::McpTools
                | PromptKind::McpConfirm
                | PromptKind::McpAdd
                | PromptKind::McpResources
                | PromptKind::McpResourceList
                | PromptKind::McpPrompts
                | PromptKind::McpPromptList
        )
    }
}

/// Candidate wrapper so a scored list can still report the original index.
struct Candidate<'a> {
    index: usize,
    text: &'a str,
}

impl AsRef<str> for Candidate<'_> {
    fn as_ref(&self) -> &str {
        self.text
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptHistory {
    /// Previous queries for this search surface, newest first.
    pub entries: Vec<String>,
    /// Position while cycling `entries`; cleared by a manual edit.
    pub index: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelPickerProvider {
    /// Registry key under `[ai.providers.<name>]`; empty means the top-level
    /// `[ai]` settings.
    pub name: String,
    /// The provider's configured model, marked in the right column.
    pub model: String,
    /// Models the provider offers in the right column.
    pub models: Vec<String>,
}

impl ModelPickerProvider {
    pub fn label(&self) -> &str {
        if self.name.is_empty() {
            "(default)"
        } else {
            &self.name
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptState {
    pub kind: PromptKind,
    pub fields: Vec<String>,
    pub active: usize,
    pub cursor: usize,
    pub candidates: Vec<String>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    /// Left column of the `PromptKind::AiModel` picker.
    pub model_providers: Vec<ModelPickerProvider>,
    /// Provider row selected in the left column.
    pub provider_selected: usize,
    pub target: Option<PathBuf>,
    pub document: Option<DocumentId>,
    pub history: Box<PromptHistory>,
    /// Set when the user moves the selection with arrows, so typing keeps that
    /// candidate instead of jumping back to the best match.
    keep_selection: bool,
    /// Definitions backing the candidate rows for `PromptKind::Symbols`.
    pub symbols: Vec<crate::structure::Symbol>,
    pub mcp_server: Option<String>,
    pub mcp_tool: Option<String>,
    pub mcp_arguments: Option<String>,
    pub mcp_fields: Vec<crate::mcp::ToolArg>,
    pub mcp_prompt_args: Vec<String>,
    pub mcp_template: Option<String>,
}

impl PromptState {
    pub fn new(kind: PromptKind) -> Self {
        Self {
            kind,
            fields: vec![String::new(); kind.fields()],
            active: 0,
            cursor: 0,
            candidates: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            model_providers: Vec::new(),
            provider_selected: 0,
            target: None,
            document: None,
            history: Box::default(),
            keep_selection: false,
            symbols: Vec::new(),
            mcp_server: None,
            mcp_tool: None,
            mcp_arguments: None,
            mcp_fields: Vec::new(),
            mcp_prompt_args: Vec::new(),
            mcp_template: None,
        }
    }

    /// Replace the active field and place the cursor at its end.
    pub fn set_input(&mut self, value: impl Into<String>) {
        if let Some(field) = self.fields.get_mut(self.active) {
            *field = value.into();
            self.cursor = field.chars().count();
        }
    }

    pub fn input(&self) -> &str {
        self.fields
            .get(self.active)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn visible(&self) -> Vec<&str> {
        self.filtered
            .iter()
            .filter_map(|index| self.candidates.get(*index).map(String::as_str))
            .collect()
    }

    pub fn set_candidates(&mut self, candidates: Vec<String>) {
        self.candidates = candidates;
        self.selected = 0;
        self.keep_selection = false;
        self.refilter();
    }

    pub fn refilter(&mut self) {
        // Project-search candidates are matches for the query, not fuzzy
        // candidates; filtering them again would hide results.
        if matches!(
            self.kind,
            PromptKind::FindInFiles | PromptKind::ReplaceInFiles
        ) {
            self.filtered = (0..self.candidates.len()).collect();
            self.selected = self.selected.min(self.candidates.len().saturating_sub(1));
            return;
        }
        let selected = self.selected_candidate().map(str::to_string);
        let needle = self.input();
        if needle.is_empty() {
            self.filtered = (0..self.candidates.len()).collect();
        } else {
            let pattern = Pattern::parse(needle, CaseMatching::Smart, Normalization::Smart);
            let mut matcher = Matcher::new(Config::DEFAULT);
            let scored = pattern.match_list(
                self.candidates
                    .iter()
                    .enumerate()
                    .map(|(index, text)| Candidate { index, text }),
                &mut matcher,
            );
            self.filtered = scored
                .into_iter()
                .map(|(candidate, _score)| candidate.index)
                .collect();
        }
        // Arrow-key selections follow their candidate through the new ranking;
        // otherwise the best match wins, so Enter opens what the ranking shows.
        let kept = self
            .keep_selection
            .then_some(selected)
            .flatten()
            .and_then(|name| {
                self.filtered
                    .iter()
                    .position(|index| self.candidates[*index] == name)
            });
        self.selected = kept.unwrap_or(0);
        self.keep_selection = kept.is_some();
        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len().saturating_sub(1);
        }
    }

    /// Preselect `needle` in the filtered candidate list.
    pub fn select_candidate(&mut self, needle: &str) {
        self.refilter();
        if let Some(index) = self
            .filtered
            .iter()
            .position(|index| self.candidates[*index].eq_ignore_ascii_case(needle))
        {
            self.selected = index;
            self.keep_selection = true;
        }
    }

    pub fn selected_candidate(&self) -> Option<&str> {
        let index = self.filtered.get(self.selected)?;
        self.candidates.get(*index).map(String::as_str)
    }

    /// Fill the two-column AI model picker. `active` is the provider row shown
    /// first; the model column starts at that provider's configured model.
    pub fn set_model_providers(&mut self, providers: Vec<ModelPickerProvider>, active: usize) {
        self.model_providers = providers;
        self.provider_selected = active.min(self.model_providers.len().saturating_sub(1));
        self.load_provider_models();
    }

    /// Point the right column at the selected provider and preselect its
    /// configured model, keeping any filter the user typed.
    fn load_provider_models(&mut self) {
        let provider = self.model_providers.get(self.provider_selected).cloned();
        self.candidates = provider
            .as_ref()
            .map(|provider| provider.models.clone())
            .unwrap_or_default();
        self.selected = 0;
        self.keep_selection = false;
        self.refilter();
        if let Some(model) = provider
            .map(|provider| provider.model)
            .filter(|model| !model.trim().is_empty())
        {
            self.select_candidate(&model);
        }
    }

    /// Switch the provider column, loading that provider's models.
    pub fn move_model_provider(&mut self, delta: isize) {
        if self.model_providers.len() < 2 {
            return;
        }
        let last = (self.model_providers.len() - 1) as isize;
        let next = (self.provider_selected as isize + delta).clamp(0, last) as usize;
        if next == self.provider_selected {
            return;
        }
        self.provider_selected = next;
        self.load_provider_models();
    }

    pub fn selected_model_provider(&self) -> Option<&ModelPickerProvider> {
        self.model_providers.get(self.provider_selected)
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.filtered.is_empty() {
            return;
        }
        let last = self.filtered.len() - 1;
        let next = (self.selected as isize + delta).clamp(0, last as isize) as usize;
        self.selected = next;
        self.keep_selection = true;
    }

    pub fn next_field(&mut self) {
        if self.fields.len() <= 1 {
            return;
        }
        self.active = (self.active + 1) % self.fields.len();
        self.cursor = self.input().chars().count();
    }

    /// Insert pasted text at the cursor; prompts stay single-line so callers
    /// decide whether newlines are meaningful for the field.
    pub fn insert_text(&mut self, text: &str) {
        let byte = byte_index(self.input(), self.cursor);
        if let Some(field) = self.fields.get_mut(self.active) {
            field.insert_str(byte, text);
        }
        self.cursor += text.chars().count();
        self.refilter();
    }

    pub fn insert_char(&mut self, ch: char) {
        let byte = byte_index(self.input(), self.cursor);
        if let Some(field) = self.fields.get_mut(self.active) {
            field.insert(byte, ch);
        }
        self.cursor += 1;
        self.refilter();
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let byte = byte_index(self.input(), self.cursor - 1);
        let next = byte_index(self.input(), self.cursor);
        if let Some(field) = self.fields.get_mut(self.active) {
            field.replace_range(byte..next, "");
        }
        self.cursor -= 1;
        self.refilter();
    }

    pub fn delete(&mut self) {
        let byte = byte_index(self.input(), self.cursor);
        let next = byte_index(self.input(), self.cursor + 1);
        if byte == next {
            return;
        }
        if let Some(field) = self.fields.get_mut(self.active) {
            field.replace_range(byte..next, "");
        }
        self.refilter();
    }

    pub fn cursor_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn cursor_right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.input().chars().count());
    }
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_respects_multibyte_input() {
        let mut prompt = PromptState::new(PromptKind::QuickOpen);
        prompt.insert_char('a');
        prompt.insert_char('\u{4f60}');
        prompt.cursor_left();
        prompt.insert_char('b');
        assert_eq!(prompt.input(), "ab\u{4f60}");
        prompt.backspace();
        assert_eq!(prompt.input(), "a\u{4f60}");
    }

    #[test]
    fn candidates_filter_case_insensitively() {
        let mut prompt = PromptState::new(PromptKind::CommandPalette);
        prompt.set_candidates(vec![
            "Save".to_string(),
            "Save As".to_string(),
            "Quit".to_string(),
        ]);
        prompt.insert_char('s');
        prompt.insert_char('a');
        assert_eq!(prompt.visible(), vec!["Save", "Save As"]);
        prompt.move_selection(1);
        assert_eq!(prompt.selected_candidate(), Some("Save As"));
    }

    #[test]
    fn fuzzy_matching_accepts_scattered_initials() {
        let mut prompt = PromptState::new(PromptKind::QuickOpen);
        prompt.set_candidates(vec![
            "docs/domain_main.md".to_string(),
            "src/app.rs".to_string(),
            "src/main.rs".to_string(),
        ]);
        prompt.insert_char('s');
        prompt.insert_char('m');
        assert_eq!(prompt.selected_candidate(), Some("src/main.rs"));
        assert_eq!(prompt.visible(), vec!["src/main.rs", "docs/domain_main.md"]);
    }

    #[test]
    fn fuzzy_matching_ranks_boundaries_first() {
        let mut prompt = PromptState::new(PromptKind::CommandPalette);
        prompt.set_candidates(vec![
            "split_top_bottom".to_string(),
            "select_theme".to_string(),
            "terminal".to_string(),
        ]);
        prompt.insert_char('t');
        prompt.insert_char('e');
        prompt.insert_char('r');
        assert_eq!(prompt.selected_candidate(), Some("terminal"));
    }

    #[test]
    fn fuzzy_matching_is_smart_about_case() {
        let mut prompt = PromptState::new(PromptKind::QuickOpen);
        prompt.set_candidates(vec!["src/main.rs".to_string(), "SRC/MAIN.RS".to_string()]);
        prompt.insert_char('S');
        prompt.insert_char('M');
        assert_eq!(prompt.selected_candidate(), Some("SRC/MAIN.RS"));
    }

    #[test]
    fn empty_query_keeps_order_and_selection() {
        let mut prompt = PromptState::new(PromptKind::Theme);
        prompt.set_candidates(vec!["b".to_string(), "a".to_string(), "c".to_string()]);
        prompt.move_selection(2);
        prompt.refilter();
        assert_eq!(prompt.visible(), vec!["b", "a", "c"]);
        assert_eq!(prompt.selected_candidate(), Some("c"));
    }

    #[test]
    fn selection_survives_a_narrowing_filter() {
        let mut prompt = PromptState::new(PromptKind::QuickOpen);
        prompt.set_candidates(vec![
            "src/main.rs".to_string(),
            "src/mode.rs".to_string(),
            "README.md".to_string(),
        ]);
        prompt.move_selection(1);
        prompt.insert_char('m');
        assert_eq!(prompt.selected_candidate(), Some("src/mode.rs"));
    }

    #[test]
    fn selection_falls_back_to_the_best_match() {
        let mut prompt = PromptState::new(PromptKind::QuickOpen);
        prompt.set_candidates(vec![
            "src/main.rs".to_string(),
            "src/mode.rs".to_string(),
            "README.md".to_string(),
        ]);
        prompt.move_selection(2);
        for ch in "src".chars() {
            prompt.insert_char(ch);
        }
        assert_eq!(prompt.selected_candidate(), Some("src/main.rs"));
    }

    #[test]
    fn fuzzy_matching_reports_no_matches() {
        let mut prompt = PromptState::new(PromptKind::QuickOpen);
        prompt.set_candidates(vec!["src/main.rs".to_string()]);
        for ch in "zzz".chars() {
            prompt.insert_char(ch);
        }
        assert!(prompt.visible().is_empty());
        assert_eq!(prompt.selected_candidate(), None);
    }

    #[test]
    fn project_search_results_are_not_filtered_again() {
        let mut prompt = PromptState::new(PromptKind::FindInFiles);
        prompt.insert_char('z');
        prompt.set_candidates(vec!["a.txt:1:6  first needle".to_string()]);
        assert_eq!(prompt.visible(), vec!["a.txt:1:6  first needle"]);
        prompt.move_selection(1);
        assert_eq!(prompt.selected_candidate(), Some("a.txt:1:6  first needle"));
    }

    #[test]
    fn every_prompt_has_a_title() {
        for kind in [
            PromptKind::CommandPalette,
            PromptKind::Messages,
            PromptKind::OpenPath,
            PromptKind::QuickOpen,
            PromptKind::Find,
            PromptKind::FindInFiles,
            PromptKind::Replace,
            PromptKind::SaveAs,
            PromptKind::Overwrite,
            PromptKind::ExternalChange,
            PromptKind::NewFile,
            PromptKind::NewDir,
            PromptKind::Rename,
            PromptKind::Delete,
            PromptKind::Discard,
            PromptKind::QuitDirty,
            PromptKind::QuitConfirm,
            PromptKind::GoToLine,
            PromptKind::Theme,
            PromptKind::RenameWorkspace,
            PromptKind::TerminalRename,
        ] {
            assert!(!kind.title().is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn replace_has_two_fields() {
        let mut prompt = PromptState::new(PromptKind::Replace);
        prompt.insert_char('a');
        prompt.next_field();
        prompt.insert_char('b');
        assert_eq!(prompt.fields, vec!["a".to_string(), "b".to_string()]);
    }
}
