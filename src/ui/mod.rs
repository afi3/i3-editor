//! Rendering. Every function here takes `&AppState` and never mutates it.

pub mod ai;
pub mod overlay;
pub mod pane;
pub mod shell;

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::state::{AppState, InputMode, PaneId};

#[derive(Debug, Clone)]
pub struct TabHit {
    pub label: String,
    pub start: u16,
    pub end: u16,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct WorkspaceHit {
    pub start: u16,
    pub end: u16,
    pub index: usize,
}

#[derive(Debug, Clone)]
pub struct TabBar {
    pub path: Vec<usize>,
    pub rect: Rect,
    pub tabs: Vec<TabHit>,
}

#[derive(Debug, Default)]
pub struct UiState {
    pub area: Rect,
    pub pane_rects: HashMap<PaneId, Rect>,
    pub workspace_bar: Rect,
    pub explorer: Rect,
    pub ai: Rect,
    pub panes: Rect,
    pub shell: Rect,
    pub status: Rect,
    pub message: String,
    pub tab_bars: Vec<TabBar>,
    pub workspace_hits: Vec<WorkspaceHit>,
}

/// Pane rectangles for the current layout. A fullscreen pane replaces the whole
/// area, so rendering, mouse hits, and scrolling all agree on what is visible.
pub fn layout_rects(state: &AppState, area: Rect) -> HashMap<PaneId, Rect> {
    if let Some(id) = state.fullscreen
        && state.workspaces.active().layout.contains(id)
    {
        return HashMap::from([(id, area)]);
    }
    let mut rects = HashMap::new();
    state.workspaces.active().layout.layout(area, &mut rects);
    rects
}

fn tab_bars(state: &AppState, area: Rect) -> Vec<TabBar> {
    let mut strips = Vec::new();
    state
        .workspaces
        .active()
        .layout
        .tab_strips(area, &mut Vec::new(), &mut strips);
    let mut out = Vec::with_capacity(strips.len());
    for strip in strips {
        if strip.rect.width == 0 || strip.rect.height == 0 {
            continue;
        }
        let right = strip.rect.x.saturating_add(strip.rect.width);
        let mut start = strip.rect.x;
        let mut tabs = Vec::with_capacity(strip.leaves.len());
        for (index, leaf) in strip.leaves.iter().enumerate() {
            if start >= right {
                break;
            }
            let leaves = strip.counts.get(index).copied().unwrap_or(1);
            let label = tab_label(state, *leaf, leaves);
            let width = crate::editor::text::cells(&label, 4, 0).saturating_add(4);
            let end = start.saturating_add(width).min(right);
            tabs.push(TabHit {
                label,
                start,
                end,
                active: index == strip.active,
            });
            start = end;
        }
        out.push(TabBar {
            path: strip.path,
            rect: strip.rect,
            tabs,
        });
    }
    out
}

fn tab_label(state: &AppState, leaf: PaneId, leaves: usize) -> String {
    let name = state
        .panes
        .get(&leaf)
        .and_then(|pane| pane.active)
        .and_then(|id| state.documents.get(&id))
        .map(|document| {
            format!(
                "{}{}",
                document.display_name(),
                if document.dirty { "*" } else { "" }
            )
        })
        .unwrap_or_else(|| format!("pane {leaf}"));
    if leaves > 1 {
        format!("{name} +{}", leaves - 1)
    } else {
        name
    }
}

/// Recompute everything that depends on the pane area: rectangles and tab strips.
pub fn refresh_panes(state: &mut AppState) {
    let area = state.ui.panes;
    let rects = layout_rects(state, area);
    let bars = if state.fullscreen.is_some() {
        Vec::new()
    } else {
        tab_bars(state, area)
    };
    state.ui.pane_rects = rects;
    state.ui.tab_bars = bars;
}

/// Recompute the region map once per frame, before drawing.
pub fn compute_layout(state: &mut AppState, area: Rect) {
    let workspace_height = if state.config.appearance.show_workspace_tabs && area.height > 3 {
        1
    } else {
        0
    };
    let status_height = if state.config.appearance.show_status_bar && area.height > 2 {
        1
    } else {
        0
    };
    let main_height = area.height.saturating_sub(workspace_height + status_height);
    let ai_fullscreen = state.ai.visible && state.ai.fullscreen;
    let shell_height = if !ai_fullscreen && !state.terminals.is_empty() {
        let maximum = main_height.saturating_sub(crate::workspace::MIN_PANE_ROWS + 1);
        state.config.terminal.height.min(maximum)
    } else {
        0
    };
    let body_height = main_height.saturating_sub(shell_height);

    let workspace_bar = Rect::new(area.x, area.y, area.width, workspace_height);
    let main = Rect::new(
        area.x,
        area.y.saturating_add(workspace_height),
        area.width,
        body_height,
    );
    let shell = Rect::new(
        area.x,
        area.y.saturating_add(workspace_height + body_height),
        area.width,
        shell_height,
    );
    let status = Rect::new(
        area.x,
        area.y.saturating_add(workspace_height + main_height),
        area.width,
        status_height,
    );

    let explorer_width = if ai_fullscreen {
        0
    } else if state.explorer.visible {
        (u32::from(area.width) * u32::from(state.config.explorer.width) / 100) as u16
    } else {
        0
    };
    let explorer = Rect::new(main.x, main.y, explorer_width.min(main.width), main.height);
    let ai_width = if ai_fullscreen {
        main.width
    } else if state.ai.visible {
        let desired = (u32::from(main.width) * u32::from(state.config.ai.panel_width) / 100) as u16;
        let available = main.width.saturating_sub(
            explorer
                .width
                .saturating_add(crate::workspace::MIN_PANE_COLS),
        );
        desired.max(24).min(available)
    } else {
        0
    };
    let panes_width = if ai_fullscreen {
        0
    } else {
        main.width
            .saturating_sub(explorer.width)
            .saturating_sub(ai_width)
    };
    let panes = Rect::new(
        main.x.saturating_add(explorer.width),
        main.y,
        panes_width,
        main.height,
    );
    let ai = Rect::new(
        main.x
            .saturating_add(explorer.width)
            .saturating_add(panes_width),
        main.y,
        ai_width,
        main.height,
    );

    state.ui.area = area;
    state.ui.panes = panes;
    state.ui.shell = shell;
    refresh_panes(state);
    state.ui.workspace_bar = workspace_bar;
    state.ui.workspace_hits.clear();
    if workspace_bar.height > 0 {
        let right = workspace_bar.x.saturating_add(workspace_bar.width);
        let mut start = workspace_bar.x;
        for (index, workspace) in state.workspaces.workspaces.iter().enumerate() {
            if start >= right {
                break;
            }
            let label = format!(" {}:{} ", index + 1, workspace.name);
            let width = crate::editor::text::cells(&label, 4, 0);
            let end = start.saturating_add(width).min(right);
            state
                .ui
                .workspace_hits
                .push(WorkspaceHit { start, end, index });
            start = end;
        }
    }
    state.ui.explorer = explorer;
    state.ui.ai = ai;
    state.ui.status = status;
}

pub fn render(frame: &mut Frame, state: &AppState) {
    let area = frame.area();
    frame.buffer_mut().set_style(area, state.theme.base());

    if state.ui.workspace_bar.height > 0 {
        render_workspace_bar(frame, state);
    }

    if state.explorer.visible && state.ui.explorer.width > 0 {
        overlay::render_explorer(frame, state);
    }

    let mut panes: Vec<(PaneId, Rect)> = state
        .ui
        .pane_rects
        .iter()
        .map(|(id, rect)| (*id, *rect))
        .collect();
    panes.sort_by_key(|(id, rect)| (rect.y, rect.x, id.0));
    for (pane_id, rect) in panes {
        let Some(pane) = state.panes.get(&pane_id) else {
            continue;
        };
        let document = pane.active.and_then(|id| state.documents.get(&id));
        pane::render(frame, state, pane, document, rect);
    }

    render_tab_bars(frame, state);
    if state.ai.visible {
        ai::render(frame, state);
    }

    if state.ui.shell.height > 0 {
        shell::render(frame, state);
    }

    if state.ui.status.height > 0 {
        render_status(frame, state);
    }
    overlay::render_diff(frame, state);
    overlay::render_popups(frame, state);
    overlay::render_help(frame, state);
    overlay::render_mcp(frame, state);
    overlay::render_rules(frame, state);
    overlay::render_skills(frame, state);
    overlay::render_trace(frame, state);
    overlay::render_hunks(frame, state);
    if let InputMode::Prompt(prompt) = &state.mode {
        overlay::render_prompt(frame, state, prompt);
    }
}

fn render_tab_bars(frame: &mut Frame, state: &AppState) {
    for bar in &state.ui.tab_bars {
        frame.buffer_mut().set_style(bar.rect, state.theme.base());
        for tab in &bar.tabs {
            if tab.end <= tab.start {
                continue;
            }
            let width = tab.end - tab.start;
            let style = if tab.active {
                state.theme.tab_active_style()
            } else {
                state.theme.tab_inactive_style()
            };
            let avail = width.saturating_sub(2);
            let body = crate::editor::text::clip(&tab.label, 0, avail, 4);
            let buffer = frame.buffer_mut();
            buffer.set_stringn(
                tab.start,
                bar.rect.y,
                format!(" {body} "),
                width as usize,
                style,
            );
        }
    }
}

fn render_workspace_bar(frame: &mut Frame, state: &AppState) {
    let mut spans = Vec::new();
    for (index, workspace) in state.workspaces.workspaces.iter().enumerate() {
        let style = if index == state.workspaces.active {
            state.theme.tab_active_style()
        } else {
            state.theme.tab_inactive_style()
        };
        spans.push(Span::styled(
            format!(" {}:{} ", index + 1, workspace.name),
            style,
        ));
    }
    spans.push(Span::styled(
        format!(
            "  F7 new  F8 close  ({} panes)",
            state.workspaces.active().layout.leaves().len()
        ),
        Style::default()
            .bg(state.theme.background)
            .fg(state.theme.gutter),
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), state.ui.workspace_bar);
}

fn render_status(frame: &mut Frame, state: &AppState) {
    let document = state.active_document();
    let pane = state.focused_pane();

    let name = match document {
        Some(document) => {
            let flag = if document.dirty {
                " [+]"
            } else if document.read_only {
                " [RO]"
            } else {
                ""
            };
            format!("{}{flag}", document.display_name())
        }
        None => "-".to_string(),
    };

    let (line, column, total) = match (pane, document) {
        (Some(pane), Some(document)) => {
            let line = document.line_of_char(pane.cursor) + 1;
            let line_start = document.char_of_line(line - 1);
            let column = pane.cursor.saturating_sub(line_start) + 1;
            (line, column, document.line_count())
        }
        _ => (0, 0, 0),
    };

    let surface = match state.focus {
        crate::state::Focus::Explorer => "EXPLORER".to_string(),
        crate::state::Focus::Pane(id) => format!("PANE {id}"),
        crate::state::Focus::Shell => "SHELL".to_string(),
    };
    let focus = if state.ai.focused {
        "AI".to_string()
    } else if state.focus_mode == crate::state::FocusMode::Select
        && !matches!(state.focus, crate::state::Focus::Shell)
    {
        format!("NAV {surface}")
    } else {
        surface
    };
    let encoding = document
        .map(|document| document.eol.as_str())
        .unwrap_or("-");
    let problems = document
        .and_then(|document| state.lsp_diagnostics.get(&document.id))
        .filter(|diagnostics| !diagnostics.is_empty())
        .map(|diagnostics| {
            let errors = diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity == crate::lsp::Severity::Error)
                .count();
            let warnings = diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity == crate::lsp::Severity::Warning)
                .count();
            format!(" | LSP {errors}E {warnings}W")
        })
        .unwrap_or_default();

    let plugins = if state.plugin_status.is_empty() {
        String::new()
    } else {
        format!(" | {}", state.plugin_status.join(" | "))
    };

    let left = format!(
        " {name} | {line}:{column} | {total} lines | UTF-8 {encoding} | {focus}{problems}{plugins} "
    );
    let left = if state.moving {
        format!("{left} | MOVE: arrows move the pane, Esc exits ")
    } else {
        left
    };

    let message = if state.ui.message.is_empty() {
        String::new()
    } else {
        format!("  {}", state.ui.message)
    };

    let line = Line::from(vec![
        Span::styled(left, state.theme.status_style()),
        Span::styled(message, state.theme.status_style()),
    ]);
    frame.render_widget(Paragraph::new(line), state.ui.status);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::editor::document::Document;
    use crate::explorer::ExplorerState;
    use crate::input::{KeyMap, PromptKind, PromptState};
    use crate::state::{DocumentId, Focus, Ids, InputMode, Pane, Search, WorkspaceId};
    use crate::workspace::{SplitAxis, Workspace, WorkspaceManager};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn state(text: &str) -> (AppState, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "i3-render-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let pane_id = PaneId(1);
        let document_id = DocumentId(1);
        let mut panes = HashMap::new();
        let mut pane = Pane::new(pane_id);
        pane.tabs.push(document_id);
        pane.active = Some(document_id);
        panes.insert(pane_id, pane);

        let mut documents = HashMap::new();
        let document = Document::from_text(document_id, text, Some(dir.join("main.rs")));
        documents.insert(document_id, document);

        let mut workspaces = WorkspaceManager::default();
        workspaces.push(Workspace::new(WorkspaceId(1), "test", pane_id, dir.clone()));

        let state = AppState {
            should_quit: false,
            explorer: ExplorerState::new(dir.clone(), false).expect("explorer"),
            documents,
            panes,
            workspaces,
            focus: Focus::Pane(pane_id),
            focus_mode: crate::state::FocusMode::Entered,
            mode: InputMode::Normal,
            keymap: KeyMap::default(),
            ui: UiState::default(),
            config: AppConfig::default(),
            theme: crate::theme::Theme::default(),
            ids: Ids::default(),
            warnings: Vec::new(),
            clipboard: String::new(),
            search: None,
            search_options: crate::search_options::Options::default(),
            project_search: None,
            lsp_diagnostics: HashMap::new(),
            completions: None,
            hover: None,
            git_marks: HashMap::new(),
            git_diff: None,
            help: None,
            mcp_view: None,
            rules_view: None,
            skills_view: None,
            trace_view: None,
            ai: crate::state::AiPanel::default(),
            hunks: None,
            plugin_status: Vec::new(),
            fullscreen: None,
            moving: false,
            terminals: Default::default(),
            themes_dir: std::path::PathBuf::new(),
            config_path: None,
        };
        (state, dir)
    }

    fn draw(state: &mut AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| {
                compute_layout(state, frame.area());
                render(frame, state);
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..height {
            for x in 0..width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_status_bar_and_document() {
        let (mut state, dir) = state("hello\nworld\n");
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("main.rs"), "{screen}");
        assert!(screen.contains("1:1"), "{screen}");
        assert!(screen.contains("3 lines"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn document_tabs_render_close_buttons_and_scroll_arrows() {
        let (mut state, dir) = state("x\n");
        let pane_id = PaneId(1);
        for index in 0..10 {
            let id = DocumentId(100 + index);
            let document = Document::from_text(
                id,
                "x\n",
                Some(dir.join(format!("long-document-name-{index}.txt"))),
            );
            state.documents.insert(id, document);
            state.panes.get_mut(&pane_id).expect("pane").tabs.push(id);
        }
        let screen = draw(&mut state, 40, 10);
        assert!(screen.contains('×'), "{screen}");
        assert!(screen.contains('‹'), "{screen}");
        assert!(screen.contains('›'), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_vertical_scrollbar_for_long_documents() {
        let text = (0..200).map(|n| format!("line {n}\n")).collect::<String>();
        let (mut state, dir) = state(&text);
        let pane_id = PaneId(1);
        state.focus = Focus::Pane(pane_id);
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains('█'), "{screen}");
        assert!(screen.contains('│'), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_every_pane_in_a_nested_split() {
        let (mut state, dir) = state("alpha\nbeta\n");
        let second = PaneId(2);
        let mut pane = Pane::new(second);
        pane.tabs.push(DocumentId(1));
        pane.active = Some(DocumentId(1));
        state.panes.insert(second, pane);
        state.workspaces.active_mut().layout.split_pane(
            PaneId(1),
            crate::workspace::SplitAxis::LeftRight,
            second,
        );

        let screen = draw(&mut state, 80, 24);
        assert_eq!(state.ui.pane_rects.len(), 2);
        for rect in state.ui.pane_rects.values() {
            assert!(rect.width >= crate::workspace::MIN_PANE_COLS);
            assert!(rect.height >= crate::workspace::MIN_PANE_ROWS);
        }
        assert!(screen.matches("main.rs").count() >= 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn terminal_title_marks_the_active_tab() {
        let (mut state, dir) = state("x\n");
        let first =
            crate::shell::ShellPanel::spawn_shell(&dir, 4, 60, "/bin/sh", 50).expect("first shell");
        let second = crate::shell::ShellPanel::spawn_shell(&dir, 4, 60, "/bin/sh", 50)
            .expect("second shell");
        state.terminals.push(first);
        state.terminals.push(second);
        state.focus = Focus::Shell;

        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Terminal"), "{screen}");
        assert!(screen.contains("[1 /bin/sh]"), "{screen}");
        assert!(screen.contains("[2* /bin/sh]"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn terminal_selection_is_highlighted() {
        use ratatui::style::Modifier;

        let (mut state, dir) = state("x\n");
        let mut panel =
            crate::shell::ShellPanel::spawn_shell(&dir, 4, 60, "/bin/sh", 50).expect("shell");
        panel.start_selection(0, 0);
        panel.update_selection(0, 2);
        state.terminals.push(panel);
        state.focus = Focus::Shell;

        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal
            .draw(|frame| {
                compute_layout(&mut state, frame.area());
                render(frame, &state);
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let x = state.ui.shell.x + 1;
        let y = state.ui.shell.y + 1;
        assert!(buffer[(x, y)].modifier.contains(Modifier::REVERSED));
        assert!(buffer[(x + 2, y)].modifier.contains(Modifier::REVERSED));
        assert!(!buffer[(x + 3, y)].modifier.contains(Modifier::REVERSED));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_ai_panel_with_transcript_and_input() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.focused = true;
        state.ai.entries.push("> hello".to_string());
        state.ai.entries.push("answer".to_string());
        state.ai.input = "next".to_string();
        state
            .ai
            .conversation
            .push(serde_json::json!({"role": "user", "content": "hello"}));
        let screen = draw(&mut state, 100, 24);
        assert!(state.ui.ai.width >= 24, "AI panel must reserve width");
        assert!(screen.contains("hello"), "{screen}");
        assert!(screen.contains("answer"), "{screen}");
        assert!(screen.contains("next"), "{screen}");
        assert!(screen.contains("16.0k"), "{screen}");
        assert!(screen.contains("gpt-4o-mini"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_mention_file_suggestions() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.focused = true;
        state.ai.input = "@sug".to_string();
        state.ai.cursor = 4;
        state.ai.mention = Some(crate::state::MentionPopup {
            start: 1,
            end: 4,
            query: "sug".to_string(),
            selected: 0,
            candidates: vec!["suggested-file.rs".to_string()],
            files: Vec::new(),
        });
        let screen = draw(&mut state, 100, 24);
        assert!(screen.contains("suggested-file.rs"), "{screen}");
        assert!(screen.contains(" files "), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn fenced_code_uses_syntax_colors() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.entries = vec!["```toml\n[ai]\napproval_mode = \"write\"\n```".to_string()];
        let _ = draw(&mut state, 100, 24);
        let rows = crate::ui::ai::build_rows(&state);
        let line = rows
            .iter()
            .find(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
                    .contains("approval_mode")
            })
            .expect("toml line");
        let colors: Vec<_> = line.spans.iter().map(|span| span.style.fg).collect();
        assert!(
            colors.contains(&Some(state.theme.syntax.type_name)),
            "key color: {colors:?}"
        );
        assert!(
            colors.contains(&Some(state.theme.syntax.string)),
            "string color: {colors:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn headings_and_bold_use_the_accent_color() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.entries = vec!["## Title".to_string(), "**bold**".to_string()];
        let _ = draw(&mut state, 100, 24);
        let rows = crate::ui::ai::build_rows(&state);
        for needle in ["Title", "bold"] {
            let line = rows
                .iter()
                .find(|line| {
                    line.spans
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect::<String>()
                        .contains(needle)
                })
                .expect(needle);
            assert!(
                line.spans.iter().any(|span| {
                    span.style.fg == Some(state.theme.syntax.constant)
                        && span
                            .style
                            .add_modifier
                            .contains(ratatui::style::Modifier::BOLD)
                }),
                "{needle}: {:?}",
                line.spans
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn max_scroll_matches_the_visible_transcript_height() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.entries = (0..100).map(|index| format!("line {index}")).collect();
        state.ai.input = "one\ntwo\nthree".to_string();
        state.ai.cursor = state.ai.input.chars().count();
        let _ = draw(&mut state, 100, 24);
        let inner = state.ui.ai.height.saturating_sub(2) as usize;
        let input_rows = crate::ui::ai::input_rows(&state) as usize;
        let transcript = inner.saturating_sub(input_rows);
        let expected = crate::ui::ai::build_rows(&state)
            .len()
            .saturating_sub(transcript);
        assert!(input_rows > 1, "multiline input must shrink the transcript");
        assert_eq!(crate::ui::ai::max_scroll(&state), expected);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn todo_panel_renders_phases_and_shrinks_the_transcript() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.entries = (0..50).map(|index| format!("line {index}")).collect();
        let before = crate::ui::ai::max_scroll(&state);
        state.ai.todo = crate::todo::TodoList {
            items: vec![
                crate::todo::TodoItem {
                    text: "Peta config".to_string(),
                    done: false,
                    phase: "Inspect".to_string(),
                },
                crate::todo::TodoItem {
                    text: "Implement".to_string(),
                    done: true,
                    phase: "Implement".to_string(),
                },
                crate::todo::TodoItem {
                    text: "Docs".to_string(),
                    done: false,
                    phase: String::new(),
                },
            ],
        };
        let screen = draw(&mut state, 100, 30);
        assert!(screen.contains("TODO 1/3"), "{screen}");
        assert!(screen.contains("Inspect · 0/1"), "{screen}");
        assert!(screen.contains("Peta config"), "{screen}");
        assert!(screen.contains("☑"), "{screen}");
        assert!(screen.contains("☐"), "{screen}");
        assert!(
            crate::ui::ai::max_scroll(&state) > before,
            "the pinned block must leave fewer transcript rows"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ai_fullscreen_uses_the_whole_body() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.fullscreen = true;
        state.ai.entries.push("fullscreen answer".to_string());
        let screen = draw(&mut state, 100, 30);
        let status = state.ui.status.height;
        assert_eq!(state.ui.explorer.width, 0);
        assert_eq!(state.ui.panes.width, 0);
        assert_eq!(state.ui.shell.height, 0);
        assert_eq!(state.ui.ai.width, 100);
        assert_eq!(
            state.ui.ai.height,
            30 - state.ui.workspace_bar.height - status
        );
        assert!(screen.contains("fullscreen answer"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_markdown_blocks_and_inline_styles() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.focused = true;
        state.ai.entries = vec![
            "# Heading".to_string(),
            "- **bold** and `code` [link](https://example.test)".to_string(),
            "> quoted".to_string(),
            "1. ordered".to_string(),
            "| name | value |".to_string(),
            "| --- | --- |".to_string(),
            "| alpha | 1 |".to_string(),
            "- [x] done task".to_string(),
            "  - nested item".to_string(),
            "~~struck~~".to_string(),
            "> outer quote".to_string(),
            "> > inner quote".to_string(),
            "A note[^1] here".to_string(),
            "[^1]: footnote body".to_string(),
        ];
        let screen = draw(&mut state, 100, 24);
        assert!(screen.contains("Heading"), "{screen}");
        assert!(screen.contains("bold"), "{screen}");
        assert!(screen.contains("code"), "{screen}");
        assert!(screen.contains("link"), "{screen}");
        assert!(screen.contains("quoted"), "{screen}");
        assert!(screen.contains("ordered"), "{screen}");
        assert!(screen.contains("alpha"), "{screen}");
        assert!(screen.contains("done task"), "{screen}");
        assert!(screen.contains("nested item"), "{screen}");
        assert!(screen.contains("struck"), "{screen}");
        assert!(screen.contains("outer quote"), "{screen}");
        assert!(screen.contains("inner quote"), "{screen}");
        assert!(screen.contains("footnote body"), "{screen}");
        assert!(screen.contains("[1]"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_multiline_ai_input() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.focused = true;
        state.ai.input = "first line\nsecond line".to_string();
        state.ai.cursor = state.ai.input.chars().count();
        let screen = draw(&mut state, 100, 24);
        assert!(screen.contains("first line"), "{screen}");
        assert!(screen.contains("second line"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn wraps_long_ai_transcript_lines_without_hiding_text() {
        let (mut state, dir) = state("x\n");
        state.ai.visible = true;
        state.ai.focused = true;
        state.ai.entries.push("w".repeat(200));
        let screen = draw(&mut state, 100, 24);
        let count = screen.matches('w').count();
        assert!(count >= 200, "count {count}\n{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn stays_inside_a_tiny_terminal() {
        let (mut state, dir) = state("x\n");
        let screen = draw(&mut state, 20, 6);
        assert_eq!(state.ui.pane_rects.len(), 1, "the pane must survive");
        for rect in state.ui.pane_rects.values() {
            assert!(rect.width > 0 && rect.height > 0, "{rect:?}");
            assert!(rect.x + rect.width <= 20);
            assert!(rect.y + rect.height <= 6);
        }
        assert!(screen.contains('x'), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn draw_buffer(state: &mut AppState, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| {
                compute_layout(state, frame.area());
                render(frame, state);
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    #[test]
    fn workspace_bar_uses_theme_colors() {
        use crate::theme::Theme;
        let (mut state, dir) = state("abc\n");
        let theme = Theme::preset("dark");
        state.theme = theme;
        let buffer = draw_buffer(&mut state, 80, 24);
        let cell = &buffer[(1, state.ui.workspace_bar.y)];
        assert_eq!(cell.bg, theme.tab_active, "active workspace tab bg");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn applies_theme_colors_to_text_and_current_line() {
        use crate::theme::Theme;

        let (mut state, dir) = state("alpha\nbeta\n");
        let theme = Theme::preset("dark");
        state.theme = theme;
        let pane_id = PaneId(1);
        state.focus = Focus::Pane(pane_id);
        state.panes.get_mut(&pane_id).expect("pane").cursor = 0;

        let buffer = draw_buffer(&mut state, 80, 24);
        let rect = state.ui.pane_rects[&pane_id];
        let geometry = {
            let pane = state.panes.get(&pane_id).expect("pane");
            let document = state.documents.get(&DocumentId(1)).expect("document");
            crate::ui::pane::text_geometry(&state, pane, document, rect).expect("geometry")
        };

        let current = &buffer[(geometry.area.x + geometry.gutter, geometry.area.y)];
        assert_eq!(current.bg, theme.current_line, "cursor line background");
        assert_eq!(current.fg, theme.foreground, "cursor line text");

        let second = &buffer[(geometry.area.x + geometry.gutter, geometry.area.y + 1)];
        assert_eq!(
            second.bg, theme.background,
            "other lines use the theme background"
        );

        let border = &buffer[(rect.x, rect.y)];
        assert_eq!(border.fg, theme.border_active, "focused pane border");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_secondary_carets() {
        use crate::state::Cursor;
        use ratatui::style::Modifier;

        let (mut state, dir) = state("abc\ndef\n");
        let pane_id = PaneId(1);
        state.focus = Focus::Pane(pane_id);
        {
            let pane = state.panes.get_mut(&pane_id).expect("pane");
            pane.cursor = 1;
            pane.extra.push(Cursor {
                cursor: 5,
                anchor: None,
            });
        }

        let buffer = draw_buffer(&mut state, 80, 24);
        let rect = state.ui.pane_rects[&pane_id];
        let geometry = {
            let pane = state.panes.get(&pane_id).expect("pane");
            let document = state.documents.get(&DocumentId(1)).expect("document");
            crate::ui::pane::text_geometry(&state, pane, document, rect).expect("geometry")
        };
        let secondary = &buffer[(geometry.area.x + geometry.gutter + 1, geometry.area.y + 1)];
        assert!(
            secondary.modifier.contains(Modifier::REVERSED),
            "secondary caret uses reverse video"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn palette_renders_active_binding_hints() {
        use crate::input::{KeyMap, PromptKind, PromptState};

        let (mut state, dir) = state("x\n");
        state.keymap = KeyMap::preset(false);
        state.mode = InputMode::Prompt(PromptState::new(PromptKind::CommandPalette));
        if let InputMode::Prompt(prompt) = &mut state.mode {
            prompt.set_candidates(vec!["save".to_string(), "rename_file".to_string()]);
        }
        let screen = draw(&mut state, 100, 24);
        assert!(screen.contains("[Ctrl+S]"), "{screen}");
        assert!(screen.contains("rename_file"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn model_picker_renders_providers_left_and_models_right() {
        use crate::input::{ModelPickerProvider, PromptKind, PromptState};

        let (mut state, dir) = state("x\n");
        state.config.ai.active_provider = "alpha".to_string();
        let mut prompt = PromptState::new(PromptKind::AiModel);
        prompt.set_model_providers(
            vec![
                ModelPickerProvider {
                    name: "alpha".to_string(),
                    model: "a-1".to_string(),
                    models: vec!["a-1".to_string(), "a-2".to_string()],
                },
                ModelPickerProvider {
                    name: "beta".to_string(),
                    model: "b-1".to_string(),
                    models: vec!["b-1".to_string()],
                },
            ],
            0,
        );
        state.mode = InputMode::Prompt(prompt);
        let screen = draw(&mut state, 100, 24);
        assert!(screen.contains("alpha"), "{screen}");
        assert!(
            screen.contains("beta"),
            "providers fill the left column: {screen}"
        );
        assert!(screen.contains("a-1"), "{screen}");
        assert!(screen.contains("a-2"), "{screen}");
        assert!(
            screen.contains("> a-1"),
            "the highlighted model is marked: {screen}"
        );
        assert!(
            !screen.contains("b-1"),
            "the unselected provider's models stay hidden: {screen}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn hunk_picker_renders_the_selected_hunk() {
        use crate::git::Hunk;
        use crate::state::HunkPicker;

        let (mut state, dir) = state("x\n");
        state.hunks = Some(HunkPicker {
            title: " Stage hunk: main.rs ".to_string(),
            relative: "main.rs".to_string(),
            stage: true,
            hunks: vec![Hunk {
                header: "@@ -1 +1 @@".to_string(),
                lines: vec![
                    "@@ -1 +1 @@".to_string(),
                    "-old".to_string(),
                    "+new".to_string(),
                ],
                patch: String::new(),
            }],
            selected: 0,
            scroll: 0,
        });
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Stage hunk"), "{screen}");
        assert!(screen.contains("+new"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn help_overlay_renders_keybindings() {
        use crate::state::HelpView;

        let (mut state, dir) = state("x\n");
        state.help = Some(HelpView {
            lines: vec!["Global".to_string(), "Ctrl+Q quit".to_string()],
            scroll: 0,
        });
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Keybindings"), "{screen}");
        assert!(screen.contains("Ctrl+Q"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prompt_uses_theme_colors() {
        use crate::theme::Theme;

        let (mut state, dir) = state("abc\n");
        let theme = Theme::preset("light");
        state.theme = theme;
        state.mode = InputMode::Prompt(PromptState::new(PromptKind::Find));

        let buffer = draw_buffer(&mut state, 80, 24);
        let found = (0..24)
            .flat_map(|row| (0..80).map(move |column| (column, row)))
            .find(|(column, row)| buffer[(*column, *row)].fg == theme.prompt_border);
        assert!(found.is_some(), "prompt border color not found");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn syntax_colors_tokens_in_the_pane() {
        use crate::theme::Theme;

        let (mut state, dir) = state("let answer = 42;\n");
        let theme = Theme::preset("dark");
        state.theme = theme;
        state.focus = Focus::Pane(PaneId(1));

        let buffer = draw_buffer(&mut state, 80, 24);
        let rect = state.ui.pane_rects[&PaneId(1)];
        let geometry = {
            let pane = state.panes.get(&PaneId(1)).expect("pane");
            let document = state.documents.get(&DocumentId(1)).expect("document");
            crate::ui::pane::text_geometry(&state, pane, document, rect).expect("geometry")
        };
        let x = geometry.area.x + geometry.gutter;
        let y = geometry.area.y;

        assert_eq!(buffer[(x, y)].symbol(), "l");
        assert_eq!(buffer[(x, y)].fg, theme.syntax.keyword, "keyword");
        assert_eq!(buffer[(x + 4, y)].fg, theme.foreground, "identifier");
        assert_eq!(buffer[(x + 13, y)].fg, theme.syntax.number, "number");
        assert_eq!(
            buffer[(x + 15, y)].fg,
            theme.syntax.punctuation,
            "punctuation"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn multiline_comments_stay_colored_on_later_lines() {
        use crate::theme::Theme;

        let (mut state, dir) = state("/* start\nstill comment */ let x = 1;\n");
        let theme = Theme::preset("dark");
        state.theme = theme;

        let buffer = draw_buffer(&mut state, 80, 24);
        let rect = state.ui.pane_rects[&PaneId(1)];
        let geometry = {
            let pane = state.panes.get(&PaneId(1)).expect("pane");
            let document = state.documents.get(&DocumentId(1)).expect("document");
            crate::ui::pane::text_geometry(&state, pane, document, rect).expect("geometry")
        };
        let x = geometry.area.x + geometry.gutter;
        let y = geometry.area.y;

        assert_eq!(buffer[(x, y + 1)].symbol(), "s");
        assert_eq!(
            buffer[(x, y + 1)].fg,
            theme.syntax.comment,
            "continuation line stays a comment"
        );
        assert_eq!(buffer[(x + 17, y + 1)].symbol(), "l");
        assert_eq!(
            buffer[(x + 17, y + 1)].fg,
            theme.syntax.keyword,
            "text after the closing marker is highlighted again"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn matching_brackets_are_emphasized() {
        use ratatui::style::Modifier;

        let (mut state, dir) = state("f(a)\n");
        state.panes.get_mut(&PaneId(1)).expect("pane").cursor = 1;
        let buffer = draw_buffer(&mut state, 80, 24);
        let rect = state.ui.pane_rects[&PaneId(1)];
        let geometry = {
            let pane = state.panes.get(&PaneId(1)).expect("pane");
            let document = state.documents.get(&DocumentId(1)).expect("document");
            crate::ui::pane::text_geometry(&state, pane, document, rect).expect("geometry")
        };
        let x = geometry.area.x + geometry.gutter;
        let y = geometry.area.y;
        assert!(
            buffer[(x + 1, y)]
                .modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED),
            "opening bracket: {:?}",
            buffer[(x + 1, y)]
        );
        assert!(
            buffer[(x + 3, y)]
                .modifier
                .contains(Modifier::BOLD | Modifier::UNDERLINED),
            "closing bracket: {:?}",
            buffer[(x + 3, y)]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_container_tab_strip() {
        let (mut state, dir) = state("abc\n");
        let second = PaneId(2);
        let mut pane = Pane::new(second);
        pane.tabs.push(DocumentId(1));
        pane.active = Some(DocumentId(1));
        state.panes.insert(second, pane);
        state
            .workspaces
            .active_mut()
            .layout
            .split_pane(PaneId(1), SplitAxis::LeftRight, second);
        assert!(
            state
                .workspaces
                .active_mut()
                .layout
                .toggle_tabbed(PaneId(1))
        );

        let screen = draw(&mut state, 80, 24);
        assert_eq!(state.ui.tab_bars.len(), 1);
        assert_eq!(state.ui.tab_bars[0].tabs.len(), 2);
        assert!(screen.contains("main.rs"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn overwrite_prompt_names_the_target_path() {
        let (mut state, dir) = state("abc\n");
        let mut prompt = PromptState::new(PromptKind::Overwrite);
        prompt.target = Some(dir.join("other.txt"));
        state.mode = InputMode::Prompt(prompt);
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Overwrite"), "{screen}");
        assert!(screen.contains("other.txt"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn delete_prompt_names_the_target_path() {
        let (mut state, dir) = state("abc\n");
        let mut prompt = PromptState::new(PromptKind::Delete);
        prompt.target = Some(dir.join("other.txt"));
        state.mode = InputMode::Prompt(prompt);
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Delete? [y/n]"), "{screen}");
        assert!(screen.contains("other.txt"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_the_workspace_skills_overlay() {
        let (mut state, dir) = state("abc\n");
        state.skills_view = Some(crate::state::HelpView {
            lines: vec!["review — Review changes".to_string()],
            scroll: 0,
        });
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Workspace skills"), "{screen}");
        assert!(screen.contains("review — Review changes"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn skill_uninstall_prompt_names_the_target_path() {
        let (mut state, dir) = state("abc\n");
        let mut prompt = PromptState::new(PromptKind::SkillUninstallConfirm);
        prompt.target = Some(dir.join("skills/review"));
        state.mode = InputMode::Prompt(prompt);
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Uninstall skill? [y/n]"), "{screen}");
        assert!(screen.contains("review"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_quit_prompt_options() {
        let (mut state, dir) = state("abc\n");
        let mut prompt = PromptState::new(PromptKind::QuitDirty);
        prompt.set_candidates(vec![
            "Save all and quit".to_string(),
            "Discard all and quit".to_string(),
        ]);
        state.mode = InputMode::Prompt(prompt);
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Save all and quit"), "{screen}");
        assert!(screen.contains("Discard all and quit"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_move_mode_hint() {
        let (mut state, dir) = state("abc\n");
        state.moving = true;
        let screen = draw(&mut state, 100, 24);
        assert!(screen.contains("MOVE"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn renders_prompt_overlay() {
        let (mut state, dir) = state("abc\n");
        state.mode = InputMode::Prompt(PromptState::new(PromptKind::Find));
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Find"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn replace_in_files_prompt_shows_files_and_counts() {
        let (mut state, dir) = state("needle\n");
        let mut search = crate::state::ProjectSearch {
            query: "needle".to_string(),
            ..Default::default()
        };
        search.results = vec![
            crate::project_search::Match {
                path: dir.join("a.txt"),
                relative: "a.txt".to_string(),
                line: 0,
                column: 0,
                preview: "needle one".to_string(),
            },
            crate::project_search::Match {
                path: dir.join("a.txt"),
                relative: "a.txt".to_string(),
                line: 2,
                column: 0,
                preview: "needle two".to_string(),
            },
        ];
        state.project_search = Some(search);
        let mut prompt = PromptState::new(PromptKind::ReplaceInFiles);
        prompt.set_input("needle");
        prompt.fields[1] = "done".to_string();
        prompt.candidates = vec!["a.txt  (2 matches)".to_string()];
        prompt.refilter();
        state.mode = InputMode::Prompt(prompt);

        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Replace in Files 2 in 1 files"), "{screen}");
        assert!(screen.contains("a.txt  (2 matches)"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn find_prompt_lists_matches_and_highlights_all_of_them() {
        use ratatui::style::Modifier;

        let (mut state, dir) = state("alpha\nbeta alpha\n");
        let theme = crate::theme::Theme::default();
        state.theme = theme;
        state.search = Some(Search {
            revision: state
                .documents
                .values()
                .next()
                .map(|document| document.revision)
                .unwrap_or(0),
            document: DocumentId(1),
            query: "alpha".to_string(),
            options: crate::search_options::Options::default(),
            matches: vec![0..5, 11..16],
            truncated: false,
            index: 1,
        });
        let mut prompt = PromptState::new(PromptKind::Find);
        prompt.set_input("alpha");
        state.mode = InputMode::Prompt(prompt);

        let buffer = draw_buffer(&mut state, 80, 24);
        {
            let pane = state.panes.get(&PaneId(1)).expect("pane");
            let document = state.documents.get(&DocumentId(1)).expect("document");
            let rect = state.ui.pane_rects[&PaneId(1)];
            let geometry =
                super::pane::text_geometry(&state, pane, document, rect).expect("geometry");
            let cell = &buffer[(geometry.area.x + geometry.gutter, geometry.area.y)];
            assert_eq!(cell.symbol(), "a");
            assert_eq!(cell.bg, theme.selection);
            assert!(cell.modifier.contains(Modifier::UNDERLINED));
        }

        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Find 2/2"), "{screen}");
        assert!(screen.contains("    2  beta alpha"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lsp_diagnostics_and_popups_render() {
        use crate::lsp::{CompletionItem, Diagnostic, Severity};
        use crate::state::CompletionPopup;

        let (mut state, dir) = state("fn main() {}\n");
        state.lsp_diagnostics.insert(
            DocumentId(1),
            vec![Diagnostic {
                line: 0,
                column: 3,
                severity: Severity::Error,
                message: "unknown name".to_string(),
            }],
        );
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("LSP 1E 0W"), "{screen}");
        assert!(screen.contains('•'), "{screen}");

        state.completions = Some(CompletionPopup {
            document: DocumentId(1),
            revision: 0,
            items: vec![CompletionItem {
                label: "answer".to_string(),
                insert: "answer".to_string(),
                detail: "u32".to_string(),
                range: None,
            }],
            selected: 0,
        });
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Completion"), "{screen}");
        assert!(screen.contains("answer"), "{screen}");
        assert!(screen.contains("u32"), "{screen}");

        state.completions = None;
        state.hover = Some("u32 value".to_string());
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Hover"), "{screen}");
        assert!(screen.contains("u32 value"), "{screen}");

        state.hover = None;
        state.plugin_status = vec!["LUA:on".to_string(), "2 sel".to_string()];
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("LUA:on | 2 sel"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn git_markers_and_diff_overlay_render() {
        use crate::state::DiffView;

        let (mut state, dir) = state("one\ntwo\n");
        state.git_marks.insert(
            DocumentId(1),
            vec![
                Some(crate::git::Change::Modified),
                Some(crate::git::Change::Added),
            ],
        );
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains('~'), "{screen}");
        assert!(screen.contains('+'), "{screen}");

        state.git_diff = Some(DiffView {
            title: " Diff: note.txt ".to_string(),
            lines: vec![
                "@@ -1 +1 @@".to_string(),
                "-one".to_string(),
                "+two".to_string(),
            ],
            scroll: 0,
        });
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("Diff: note.txt"), "{screen}");
        assert!(screen.contains("@@ -1 +1 @@"), "{screen}");
        assert!(screen.contains("-one"), "{screen}");
        assert!(screen.contains("+two"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn wrapped_lines_render_on_multiple_rows() {
        let source = format!("{}\n", "word ".repeat(30));
        let (mut state, dir) = state(&source);
        state.config.editor.word_wrap = true;
        let buffer = draw_buffer(&mut state, 40, 14);
        let rows: Vec<String> = (0..14)
            .map(|y| {
                (0..40)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        let wrapped = rows.iter().filter(|row| row.contains("word")).count();
        assert!(wrapped >= 2, "wrapped rows: {rows:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn folded_lines_are_not_rendered() {
        let (mut state, dir) = state("fn alpha() {\n    one();\n    two();\n}\n\nafter\n");
        let id = DocumentId(1);
        {
            let document = state.documents.get_mut(&id).expect("document");
            document.path = Some(dir.join("note.rs"));
            document.folded.push(0..3);
        }
        let screen = draw(&mut state, 80, 24);
        assert!(screen.contains("fn alpha"), "{screen}");
        assert!(screen.contains("after"), "{screen}");
        assert!(!screen.contains("one()"), "{screen}");
        assert!(!screen.contains("two()"), "{screen}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
